use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

const MAX_FIELD_LEN: usize = 200;
const DEDUP_TTL_SECS: i64 = 24 * 60 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    WechatIlink,
    Wecom,
    Feishu,
    Telegram,
    Webhook,
}

impl ChannelKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WechatIlink => "wechat_ilink",
            Self::Wecom => "wecom",
            Self::Feishu => "feishu",
            Self::Telegram => "telegram",
            Self::Webhook => "webhook",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "wechat_ilink" | "openilink" | "wechat" | "weixin" => Some(Self::WechatIlink),
            "wecom" | "wework" => Some(Self::Wecom),
            "feishu" | "lark" => Some(Self::Feishu),
            "telegram" | "tg" => Some(Self::Telegram),
            "webhook" | "custom" => Some(Self::Webhook),
            _ => None,
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            Self::WechatIlink => "个人微信 (OpeniLink)",
            Self::Wecom => "企业微信 (自建应用回调)",
            Self::Feishu => "飞书 / Lark",
            Self::Telegram => "Telegram Bot",
            Self::Webhook => "通用 Webhook",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    #[default]
    PerPeer,
    Main,
}

impl SessionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PerPeer => "per_peer",
            Self::Main => "main",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "main" => Self::Main,
            _ => Self::PerPeer,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChannelConfig {
    pub id: String,
    pub kind: ChannelKind,
    pub name: String,
    pub enabled: bool,
    pub default_agent_id: String,
    pub require_binding: bool,
    #[serde(default)]
    pub allowed_peers: Vec<String>,
    #[serde(default)]
    pub session_mode: SessionMode,
    #[serde(default = "empty_object")]
    pub settings: Value,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

fn empty_object() -> Value {
    Value::Object(serde_json::Map::new())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ChannelBinding {
    #[serde(default)]
    pub id: String,
    pub channel_id: String,
    pub external_user_id: String,
    pub agent_id: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub user_alias: String,
    #[serde(default)]
    pub session_mode_override: Option<SessionMode>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChannelStoreError {
    InvalidInput(String),
    NotFound(String),
    Storage(String),
}

impl std::fmt::Display for ChannelStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::NotFound(msg) => write!(f, "not found: {msg}"),
            Self::Storage(msg) => write!(f, "storage error: {msg}"),
        }
    }
}

impl std::error::Error for ChannelStoreError {}

impl From<rusqlite::Error> for ChannelStoreError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Storage(err.to_string())
    }
}

#[derive(Clone)]
pub struct ChannelStore {
    conn: Arc<Mutex<Connection>>,
}

impl ChannelStore {
    pub fn from_path(path: &Path) -> Result<Self, ChannelStoreError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| ChannelStoreError::Storage(e.to_string()))?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA foreign_keys=ON;
             PRAGMA busy_timeout=5000;
             PRAGMA user_version=1;",
        )?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self, ChannelStoreError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA busy_timeout=5000;")?;
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        store.init_schema()?;
        Ok(store)
    }

    fn with_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, ChannelStoreError>,
    ) -> Result<T, ChannelStoreError> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| ChannelStoreError::Storage("channels store mutex poisoned".into()))?;
        f(&guard)
    }

    fn init_schema(&self) -> Result<(), ChannelStoreError> {
        self.with_conn(|conn| {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS channels (
                    id TEXT PRIMARY KEY,
                    kind TEXT NOT NULL,
                    name TEXT NOT NULL,
                    enabled INTEGER NOT NULL DEFAULT 1,
                    default_agent_id TEXT NOT NULL,
                    require_binding INTEGER NOT NULL DEFAULT 0,
                    allowed_peers_json TEXT NOT NULL DEFAULT '[]',
                    session_mode TEXT NOT NULL DEFAULT 'per_peer',
                    settings_json TEXT NOT NULL DEFAULT '{}',
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS channel_bindings (
                    id TEXT PRIMARY KEY,
                    channel_id TEXT NOT NULL,
                    external_user_id TEXT NOT NULL,
                    agent_id TEXT NOT NULL,
                    device_id TEXT NOT NULL DEFAULT '',
                    user_alias TEXT NOT NULL DEFAULT '',
                    session_mode_override TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL,
                    UNIQUE(channel_id, external_user_id)
                );
                CREATE INDEX IF NOT EXISTS idx_channel_bindings_lookup
                    ON channel_bindings(channel_id, external_user_id);
                CREATE TABLE IF NOT EXISTS channel_sessions (
                    channel_id TEXT NOT NULL,
                    peer_key TEXT NOT NULL,
                    agent_id TEXT NOT NULL,
                    session_id TEXT NOT NULL,
                    updated_at TEXT NOT NULL,
                    PRIMARY KEY(channel_id, peer_key, agent_id)
                );
                CREATE TABLE IF NOT EXISTS channel_dedup (
                    channel_id TEXT NOT NULL,
                    msg_id TEXT NOT NULL,
                    seen_at INTEGER NOT NULL,
                    PRIMARY KEY(channel_id, msg_id)
                );
                CREATE INDEX IF NOT EXISTS idx_channel_dedup_seen_at
                    ON channel_dedup(seen_at);
                CREATE TABLE IF NOT EXISTS channel_kv (
                    channel_id TEXT NOT NULL,
                    key TEXT NOT NULL,
                    value TEXT NOT NULL,
                    updated_at TEXT NOT NULL,
                    PRIMARY KEY(channel_id, key)
                );",
            )?;
            Ok(())
        })
    }

    fn validate_len(name: &str, raw: &str, required: bool) -> Result<String, ChannelStoreError> {
        let trimmed = raw.trim();
        if required && trimmed.is_empty() {
            return Err(ChannelStoreError::InvalidInput(format!(
                "{name} is required"
            )));
        }
        if trimmed.chars().count() > MAX_FIELD_LEN {
            return Err(ChannelStoreError::InvalidInput(format!(
                "{name} exceeds {MAX_FIELD_LEN} chars"
            )));
        }
        Ok(trimmed.to_owned())
    }

    fn row_to_channel(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChannelConfig> {
        let kind_str: String = row.get(1)?;
        let kind = ChannelKind::parse(&kind_str).unwrap_or(ChannelKind::Webhook);
        let enabled_int: i64 = row.get(3)?;
        let require_int: i64 = row.get(5)?;
        let peers_raw: String = row.get(6)?;
        let allowed_peers: Vec<String> = serde_json::from_str(&peers_raw).unwrap_or_default();
        let mode_str: String = row.get(7)?;
        let settings_raw: String = row.get(8)?;
        let settings: Value = serde_json::from_str(&settings_raw)
            .ok()
            .filter(|v: &Value| v.is_object())
            .unwrap_or_else(empty_object);

        Ok(ChannelConfig {
            id: row.get(0)?,
            kind,
            name: row.get(2)?,
            enabled: enabled_int != 0,
            default_agent_id: row.get(4)?,
            require_binding: require_int != 0,
            allowed_peers,
            session_mode: SessionMode::parse(&mode_str),
            settings,
            created_at: row.get(9)?,
            updated_at: row.get(10)?,
        })
    }

    fn row_to_binding(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChannelBinding> {
        let mode_opt: Option<String> = row.get(6)?;
        Ok(ChannelBinding {
            id: row.get(0)?,
            channel_id: row.get(1)?,
            external_user_id: row.get(2)?,
            agent_id: row.get(3)?,
            device_id: row.get(4)?,
            user_alias: row.get(5)?,
            session_mode_override: mode_opt.as_deref().map(SessionMode::parse),
            created_at: row.get(7)?,
            updated_at: row.get(8)?,
        })
    }

    pub fn list_channels(&self) -> Result<Vec<ChannelConfig>, ChannelStoreError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, kind, name, enabled, default_agent_id, require_binding,
                        allowed_peers_json, session_mode, settings_json, created_at, updated_at
                 FROM channels
                 ORDER BY created_at ASC, id ASC",
            )?;
            let rows = stmt.query_map([], Self::row_to_channel)?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    pub fn get_channel(&self, id: &str) -> Result<Option<ChannelConfig>, ChannelStoreError> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT id, kind, name, enabled, default_agent_id, require_binding,
                        allowed_peers_json, session_mode, settings_json, created_at, updated_at
                 FROM channels WHERE id = ?1",
                params![trimmed],
                Self::row_to_channel,
            )
            .optional()
            .map_err(ChannelStoreError::from)
        })
    }

    pub fn upsert_channel(
        &self,
        mut cfg: ChannelConfig,
    ) -> Result<ChannelConfig, ChannelStoreError> {
        cfg.id = if cfg.id.trim().is_empty() {
            format!("ch-{}", &Uuid::new_v4().simple().to_string()[..12])
        } else {
            Self::validate_len("id", &cfg.id, true)?
        };
        if !cfg
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(ChannelStoreError::InvalidInput(
                "channel id must be alphanumeric, '-' or '_'".into(),
            ));
        }
        cfg.name = Self::validate_len("name", &cfg.name, true)?;
        cfg.default_agent_id = if cfg.default_agent_id.trim().is_empty() {
            "intelligence-hub".to_owned()
        } else {
            Self::validate_len("default_agent_id", &cfg.default_agent_id, true)?
        };
        cfg.allowed_peers = cfg
            .allowed_peers
            .into_iter()
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
            .collect();
        if !cfg.settings.is_object() {
            cfg.settings = empty_object();
        }
        let peers_json = serde_json::to_string(&cfg.allowed_peers)
            .map_err(|e| ChannelStoreError::Storage(e.to_string()))?;
        let settings_json = serde_json::to_string(&cfg.settings)
            .map_err(|e| ChannelStoreError::Storage(e.to_string()))?;
        let now = Utc::now().to_rfc3339();
        let id = cfg.id.clone();

        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO channels
                    (id, kind, name, enabled, default_agent_id, require_binding,
                     allowed_peers_json, session_mode, settings_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)
                 ON CONFLICT(id) DO UPDATE SET
                    kind = excluded.kind,
                    name = excluded.name,
                    enabled = excluded.enabled,
                    default_agent_id = excluded.default_agent_id,
                    require_binding = excluded.require_binding,
                    allowed_peers_json = excluded.allowed_peers_json,
                    session_mode = excluded.session_mode,
                    settings_json = excluded.settings_json,
                    updated_at = excluded.updated_at",
                params![
                    cfg.id,
                    cfg.kind.as_str(),
                    cfg.name,
                    if cfg.enabled { 1i64 } else { 0i64 },
                    cfg.default_agent_id,
                    if cfg.require_binding { 1i64 } else { 0i64 },
                    peers_json,
                    cfg.session_mode.as_str(),
                    settings_json,
                    now
                ],
            )?;
            Ok(())
        })?;
        self.get_channel(&id)?
            .ok_or_else(|| ChannelStoreError::Storage("upsert channel readback failed".into()))
    }

    pub fn delete_channel(&self, id: &str) -> Result<bool, ChannelStoreError> {
        let trimmed = Self::validate_len("id", id, true)?;
        self.with_conn(|conn| {
            let deleted = conn.execute("DELETE FROM channels WHERE id = ?1", params![trimmed])?;
            if deleted > 0 {
                conn.execute(
                    "DELETE FROM channel_bindings WHERE channel_id = ?1",
                    params![trimmed],
                )?;
                conn.execute(
                    "DELETE FROM channel_sessions WHERE channel_id = ?1",
                    params![trimmed],
                )?;
                conn.execute(
                    "DELETE FROM channel_dedup WHERE channel_id = ?1",
                    params![trimmed],
                )?;
                conn.execute(
                    "DELETE FROM channel_kv WHERE channel_id = ?1",
                    params![trimmed],
                )?;
            }
            Ok(deleted > 0)
        })
    }

    pub fn list_bindings(
        &self,
        channel_id: Option<&str>,
    ) -> Result<Vec<ChannelBinding>, ChannelStoreError> {
        let filter = channel_id.map(str::trim).filter(|s| !s.is_empty());
        self.with_conn(|conn| {
            let mut out = Vec::new();
            if let Some(cid) = filter {
                let mut stmt = conn.prepare(
                    "SELECT id, channel_id, external_user_id, agent_id, device_id, user_alias,
                            session_mode_override, created_at, updated_at
                     FROM channel_bindings
                     WHERE channel_id = ?1
                     ORDER BY agent_id, external_user_id",
                )?;
                let rows = stmt.query_map(params![cid], Self::row_to_binding)?;
                for row in rows {
                    out.push(row?);
                }
            } else {
                let mut stmt = conn.prepare(
                    "SELECT id, channel_id, external_user_id, agent_id, device_id, user_alias,
                            session_mode_override, created_at, updated_at
                     FROM channel_bindings
                     ORDER BY channel_id, agent_id, external_user_id",
                )?;
                let rows = stmt.query_map([], Self::row_to_binding)?;
                for row in rows {
                    out.push(row?);
                }
            }
            Ok(out)
        })
    }

    pub fn upsert_binding(
        &self,
        mut binding: ChannelBinding,
    ) -> Result<ChannelBinding, ChannelStoreError> {
        binding.channel_id = if binding.channel_id.trim().is_empty() {
            "*".to_owned()
        } else {
            Self::validate_len("channel_id", &binding.channel_id, true)?
        };
        binding.external_user_id =
            Self::validate_len("external_user_id", &binding.external_user_id, true)?;
        binding.agent_id = Self::validate_len("agent_id", &binding.agent_id, true)?;
        binding.device_id = Self::validate_len("device_id", &binding.device_id, false)?;
        binding.user_alias = Self::validate_len("user_alias", &binding.user_alias, false)?;
        let generated_id = if binding.id.trim().is_empty() {
            format!("cb-{}", &Uuid::new_v4().simple().to_string()[..12])
        } else {
            Self::validate_len("id", &binding.id, true)?
        };
        let mode_str = binding.session_mode_override.map(|m| m.as_str().to_owned());
        let now = Utc::now().to_rfc3339();

        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO channel_bindings
                    (id, channel_id, external_user_id, agent_id, device_id, user_alias,
                     session_mode_override, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
                 ON CONFLICT(channel_id, external_user_id) DO UPDATE SET
                    agent_id = excluded.agent_id,
                    device_id = excluded.device_id,
                    user_alias = excluded.user_alias,
                    session_mode_override = excluded.session_mode_override,
                    updated_at = excluded.updated_at",
                params![
                    generated_id,
                    binding.channel_id,
                    binding.external_user_id,
                    binding.agent_id,
                    binding.device_id,
                    binding.user_alias,
                    mode_str,
                    now
                ],
            )?;
            conn.query_row(
                "SELECT id, channel_id, external_user_id, agent_id, device_id, user_alias,
                        session_mode_override, created_at, updated_at
                 FROM channel_bindings
                 WHERE channel_id = ?1 AND external_user_id = ?2",
                params![binding.channel_id, binding.external_user_id],
                Self::row_to_binding,
            )
            .map_err(ChannelStoreError::from)
        })
    }

    pub fn delete_binding(&self, id: &str) -> Result<bool, ChannelStoreError> {
        let trimmed = Self::validate_len("id", id, true)?;
        self.with_conn(|conn| {
            let deleted = conn.execute(
                "DELETE FROM channel_bindings WHERE id = ?1",
                params![trimmed],
            )?;
            Ok(deleted > 0)
        })
    }

    /// Resolve a binding for `(channel_id, external_user_id)`, falling back to global wildcard `"*"`.
    pub fn resolve_binding(
        &self,
        channel_id: &str,
        external_user_id: &str,
    ) -> Result<Option<ChannelBinding>, ChannelStoreError> {
        let user = external_user_id.trim();
        if user.is_empty() {
            return Ok(None);
        }
        let cid = channel_id.trim();
        self.with_conn(|conn| {
            let exact = conn
                .query_row(
                    "SELECT id, channel_id, external_user_id, agent_id, device_id, user_alias,
                            session_mode_override, created_at, updated_at
                     FROM channel_bindings
                     WHERE channel_id = ?1 AND external_user_id = ?2",
                    params![cid, user],
                    Self::row_to_binding,
                )
                .optional()?;
            if exact.is_some() {
                return Ok(exact);
            }
            conn.query_row(
                "SELECT id, channel_id, external_user_id, agent_id, device_id, user_alias,
                        session_mode_override, created_at, updated_at
                 FROM channel_bindings
                 WHERE channel_id = '*' AND external_user_id = ?1",
                params![user],
                Self::row_to_binding,
            )
            .optional()
            .map_err(ChannelStoreError::from)
        })
    }

    pub fn get_session_id(
        &self,
        channel_id: &str,
        peer_key: &str,
        agent_id: &str,
    ) -> Result<Option<String>, ChannelStoreError> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT session_id FROM channel_sessions
                 WHERE channel_id = ?1 AND peer_key = ?2 AND agent_id = ?3",
                params![channel_id.trim(), peer_key.trim(), agent_id.trim()],
                |row| row.get(0),
            )
            .optional()
            .map_err(ChannelStoreError::from)
        })
    }

    pub fn set_session_id(
        &self,
        channel_id: &str,
        peer_key: &str,
        agent_id: &str,
        session_id: &str,
    ) -> Result<(), ChannelStoreError> {
        let now = Utc::now().to_rfc3339();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO channel_sessions (channel_id, peer_key, agent_id, session_id, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(channel_id, peer_key, agent_id) DO UPDATE SET
                    session_id = excluded.session_id,
                    updated_at = excluded.updated_at",
                params![
                    channel_id.trim(),
                    peer_key.trim(),
                    agent_id.trim(),
                    session_id.trim(),
                    now
                ],
            )?;
            Ok(())
        })
    }

    pub fn clear_peer_sessions(
        &self,
        channel_id: &str,
        peer_key: &str,
    ) -> Result<usize, ChannelStoreError> {
        self.with_conn(|conn| {
            let deleted = conn.execute(
                "DELETE FROM channel_sessions WHERE channel_id = ?1 AND peer_key = ?2",
                params![channel_id.trim(), peer_key.trim()],
            )?;
            Ok(deleted)
        })
    }

    /// Record an inbound message id for deduplication.
    /// Returns `Ok(true)` if this is the first time seeing `(channel_id, msg_id)`,
    /// or `Ok(false)` if it is a duplicate.
    pub fn record_seen_message(
        &self,
        channel_id: &str,
        msg_id: &str,
    ) -> Result<bool, ChannelStoreError> {
        let trimmed = msg_id.trim();
        if trimmed.is_empty() {
            return Ok(true);
        }
        let now = Utc::now().timestamp();
        let cutoff = now - DEDUP_TTL_SECS;
        self.with_conn(|conn| {
            let _ = conn.execute(
                "DELETE FROM channel_dedup WHERE seen_at < ?1",
                params![cutoff],
            );
            let inserted = conn.execute(
                "INSERT OR IGNORE INTO channel_dedup (channel_id, msg_id, seen_at)
                 VALUES (?1, ?2, ?3)",
                params![channel_id.trim(), trimmed, now],
            )?;
            Ok(inserted > 0)
        })
    }

    pub fn get_kv(&self, channel_id: &str, key: &str) -> Result<Option<String>, ChannelStoreError> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT value FROM channel_kv WHERE channel_id = ?1 AND key = ?2",
                params![channel_id.trim(), key.trim()],
                |row| row.get(0),
            )
            .optional()
            .map_err(ChannelStoreError::from)
        })
    }

    pub fn set_kv(
        &self,
        channel_id: &str,
        key: &str,
        value: &str,
    ) -> Result<(), ChannelStoreError> {
        let now = Utc::now().to_rfc3339();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO channel_kv (channel_id, key, value, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(channel_id, key) DO UPDATE SET
                    value = excluded.value,
                    updated_at = excluded.updated_at",
                params![channel_id.trim(), key.trim(), value, now],
            )?;
            Ok(())
        })
    }

    pub fn delete_kv(&self, channel_id: &str, key: &str) -> Result<(), ChannelStoreError> {
        self.with_conn(|conn| {
            conn.execute(
                "DELETE FROM channel_kv WHERE channel_id = ?1 AND key = ?2",
                params![channel_id.trim(), key.trim()],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn channel_crud_and_cascade_cleanup() {
        let store = ChannelStore::open_in_memory().unwrap();
        let ch = store
            .upsert_channel(ChannelConfig {
                id: "wx-personal".into(),
                kind: ChannelKind::WechatIlink,
                name: "我的微信".into(),
                enabled: true,
                default_agent_id: "intelligence-hub".into(),
                require_binding: false,
                allowed_peers: vec!["u1".into()],
                session_mode: SessionMode::PerPeer,
                settings: json!({ "bot_token": "tok-1" }),
                created_at: String::new(),
                updated_at: String::new(),
            })
            .unwrap();
        assert_eq!(ch.id, "wx-personal");
        assert_eq!(store.list_channels().unwrap().len(), 1);

        store
            .upsert_binding(ChannelBinding {
                channel_id: "wx-personal".into(),
                external_user_id: "u1".into(),
                agent_id: "coder".into(),
                user_alias: "Max".into(),
                ..Default::default()
            })
            .unwrap();
        store
            .set_session_id("wx-personal", "u1", "coder", "chat-123")
            .unwrap();
        store
            .set_kv("wx-personal", "get_updates_buf", "cur-9")
            .unwrap();
        assert!(store.record_seen_message("wx-personal", "m-1").unwrap());
        assert!(!store.record_seen_message("wx-personal", "m-1").unwrap());

        assert!(store.delete_channel("wx-personal").unwrap());
        assert!(store.list_channels().unwrap().is_empty());
        assert!(store.list_bindings(Some("wx-personal")).unwrap().is_empty());
        assert!(store
            .get_session_id("wx-personal", "u1", "coder")
            .unwrap()
            .is_none());
        assert!(store
            .get_kv("wx-personal", "get_updates_buf")
            .unwrap()
            .is_none());
    }

    #[test]
    fn resolve_binding_prefers_exact_then_wildcard() {
        let store = ChannelStore::open_in_memory().unwrap();
        store
            .upsert_binding(ChannelBinding {
                channel_id: "*".into(),
                external_user_id: "user-a".into(),
                agent_id: "global-agent".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            store
                .resolve_binding("tg-1", "user-a")
                .unwrap()
                .unwrap()
                .agent_id,
            "global-agent"
        );

        store
            .upsert_binding(ChannelBinding {
                channel_id: "tg-1".into(),
                external_user_id: "user-a".into(),
                agent_id: "tg-agent".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            store
                .resolve_binding("tg-1", "user-a")
                .unwrap()
                .unwrap()
                .agent_id,
            "tg-agent"
        );
    }
}
