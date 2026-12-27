//! WeCom AI Bot multi-bot registry & per-bot chat routing table (SQLite).
//!
//! Persists:
//! - `wecom_bots`: secondary/named WeCom AI Bot instances (secrets live in Astmora Vault!)
//! - `wecom_bot_bindings`: `(bot_key, chat_key)` ↔ `(agent_id, session_id)` mappings
//!   (auto-migrates legacy `wecom_bindings` rows under `bot_key = 'default'`).

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

const MAX_FIELD_LEN: usize = 160;
const MAX_WELCOME_LEN: usize = 2000;
pub const DEFAULT_BOT_KEY: &str = "default";

/// One registered WeCom AI Bot metadata record (non-secret fields; Secret stays in Vault).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WeComBotRecord {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub bot_id: String,
    pub ws_url: String,
    pub default_agent_id: String,
    pub welcome_text: String,
    pub credential_id: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

/// One WeCom chat → agent/session binding row.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WeComBinding {
    #[serde(default)]
    pub bot_key: String,
    pub chat_key: String,
    pub agent_id: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub user_alias: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

/// Errors for the WeCom binding & bot store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WeComStoreError {
    InvalidInput(String),
    Storage(String),
}

impl std::fmt::Display for WeComStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::Storage(msg) => write!(f, "storage error: {msg}"),
        }
    }
}

impl std::error::Error for WeComStoreError {}

impl From<rusqlite::Error> for WeComStoreError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Storage(err.to_string())
    }
}

/// SQLite-backed WeCom bot registry and per-bot chat binding store.
pub struct WeComStore {
    conn: Connection,
}

impl WeComStore {
    pub fn from_path(path: &std::path::Path) -> Result<Self, WeComStoreError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| WeComStoreError::Storage(e.to_string()))?;
        }
        let conn = Connection::open(path).map_err(WeComStoreError::from)?;
        let _ = conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA foreign_keys=ON;
             PRAGMA busy_timeout=5000;
             PRAGMA user_version=1;",
        );
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self, WeComStoreError> {
        let conn = Connection::open_in_memory().map_err(WeComStoreError::from)?;
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<(), WeComStoreError> {
        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS wecom_bindings (
                    chat_key TEXT PRIMARY KEY,
                    agent_id TEXT NOT NULL,
                    session_id TEXT NOT NULL DEFAULT '',
                    user_alias TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_wecom_agent
                    ON wecom_bindings(agent_id);

                CREATE TABLE IF NOT EXISTS wecom_bot_bindings (
                    bot_key TEXT NOT NULL DEFAULT 'default',
                    chat_key TEXT NOT NULL,
                    agent_id TEXT NOT NULL,
                    session_id TEXT NOT NULL DEFAULT '',
                    user_alias TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL,
                    PRIMARY KEY (bot_key, chat_key)
                );
                CREATE INDEX IF NOT EXISTS idx_wecom_bot_bindings_agent
                    ON wecom_bot_bindings(bot_key, agent_id);

                INSERT OR IGNORE INTO wecom_bot_bindings
                    (bot_key, chat_key, agent_id, session_id, user_alias, created_at, updated_at)
                SELECT 'default', chat_key, agent_id, session_id, user_alias, created_at, updated_at
                FROM wecom_bindings;

                CREATE TABLE IF NOT EXISTS wecom_bots (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    enabled INTEGER NOT NULL DEFAULT 1,
                    bot_id TEXT NOT NULL,
                    ws_url TEXT NOT NULL,
                    default_agent_id TEXT NOT NULL,
                    welcome_text TEXT NOT NULL DEFAULT '',
                    credential_id TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );",
            )
            .map_err(|e| WeComStoreError::Storage(format!("init wecom schema: {e}")))?;
        Ok(())
    }

    fn validate_field(name: &str, raw: &str) -> Result<String, WeComStoreError> {
        let trimmed = raw.trim();
        if trimmed.chars().count() > MAX_FIELD_LEN {
            return Err(WeComStoreError::InvalidInput(format!(
                "{name} exceeds {MAX_FIELD_LEN} chars"
            )));
        }
        Ok(trimmed.to_owned())
    }

    fn normalize_bot_key(bot_key: &str) -> Result<String, WeComStoreError> {
        let trimmed = bot_key.trim();
        let key = if trimmed.is_empty() {
            DEFAULT_BOT_KEY
        } else {
            trimmed
        };
        Self::validate_field("bot_key", key)
    }

    fn row_to_binding(row: &rusqlite::Row<'_>) -> rusqlite::Result<WeComBinding> {
        Ok(WeComBinding {
            bot_key: row.get(0)?,
            chat_key: row.get(1)?,
            agent_id: row.get(2)?,
            session_id: row.get(3)?,
            user_alias: row.get(4)?,
            created_at: row.get(5)?,
            updated_at: row.get(6)?,
        })
    }

    fn row_to_bot(row: &rusqlite::Row<'_>) -> rusqlite::Result<WeComBotRecord> {
        Ok(WeComBotRecord {
            id: row.get(0)?,
            name: row.get(1)?,
            enabled: row.get::<_, i64>(2)? != 0,
            bot_id: row.get(3)?,
            ws_url: row.get(4)?,
            default_agent_id: row.get(5)?,
            welcome_text: row.get(6)?,
            credential_id: row.get(7)?,
            created_at: row.get(8)?,
            updated_at: row.get(9)?,
        })
    }

    // ---- Multi-bot metadata CRUD ----

    pub fn upsert_bot(&self, bot: WeComBotRecord) -> Result<WeComBotRecord, WeComStoreError> {
        let id = Self::validate_field("id", &bot.id)?;
        if id.is_empty() {
            return Err(WeComStoreError::InvalidInput("bot id is required".into()));
        }
        let name = Self::validate_field("name", &bot.name)?;
        if name.is_empty() {
            return Err(WeComStoreError::InvalidInput("bot name is required".into()));
        }
        let bot_id = Self::validate_field("bot_id", &bot.bot_id)?;
        let ws_url = Self::validate_field("ws_url", &bot.ws_url)?;
        let default_agent_id = Self::validate_field("default_agent_id", &bot.default_agent_id)?;
        let credential_id = Self::validate_field("credential_id", &bot.credential_id)?;
        let welcome_text = bot.welcome_text.trim().to_owned();
        if welcome_text.chars().count() > MAX_WELCOME_LEN {
            return Err(WeComStoreError::InvalidInput(format!(
                "welcome_text exceeds {MAX_WELCOME_LEN} chars"
            )));
        }
        let now = Utc::now().to_rfc3339();
        self.conn
            .execute(
                "INSERT INTO wecom_bots
                    (id, name, enabled, bot_id, ws_url, default_agent_id, welcome_text, credential_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
                 ON CONFLICT(id) DO UPDATE SET
                    name = excluded.name,
                    enabled = excluded.enabled,
                    bot_id = excluded.bot_id,
                    ws_url = excluded.ws_url,
                    default_agent_id = excluded.default_agent_id,
                    welcome_text = excluded.welcome_text,
                    credential_id = excluded.credential_id,
                    updated_at = excluded.updated_at",
                params![
                    id,
                    name,
                    if bot.enabled { 1i64 } else { 0i64 },
                    bot_id,
                    ws_url,
                    default_agent_id,
                    welcome_text,
                    credential_id,
                    now
                ],
            )
            .map_err(WeComStoreError::from)?;
        self.get_bot(&id)?
            .ok_or_else(|| WeComStoreError::Storage("upsert_bot readback failed".into()))
    }

    pub fn get_bot(&self, id: &str) -> Result<Option<WeComBotRecord>, WeComStoreError> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        self.conn
            .query_row(
                "SELECT id, name, enabled, bot_id, ws_url, default_agent_id, welcome_text, credential_id, created_at, updated_at
                 FROM wecom_bots WHERE id = ?1",
                params![trimmed],
                Self::row_to_bot,
            )
            .optional()
            .map_err(WeComStoreError::from)
    }

    pub fn list_bots(&self) -> Result<Vec<WeComBotRecord>, WeComStoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, name, enabled, bot_id, ws_url, default_agent_id, welcome_text, credential_id, created_at, updated_at
                 FROM wecom_bots ORDER BY created_at ASC, id ASC",
            )
            .map_err(WeComStoreError::from)?;
        let rows = stmt
            .query_map([], Self::row_to_bot)
            .map_err(WeComStoreError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(WeComStoreError::from)?);
        }
        Ok(out)
    }

    pub fn remove_bot(&self, id: &str) -> Result<bool, WeComStoreError> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Err(WeComStoreError::InvalidInput("bot id is required".into()));
        }
        let deleted = self
            .conn
            .execute("DELETE FROM wecom_bots WHERE id = ?1", params![trimmed])
            .map_err(WeComStoreError::from)?;
        let _ = self.conn.execute(
            "DELETE FROM wecom_bot_bindings WHERE bot_key = ?1",
            params![trimmed],
        );
        Ok(deleted > 0)
    }

    // ---- Per-bot binding CRUD ----

    pub fn upsert_for_bot(
        &self,
        bot_key: &str,
        binding: WeComBinding,
    ) -> Result<WeComBinding, WeComStoreError> {
        let bkey = Self::normalize_bot_key(bot_key)?;
        let chat_key = Self::validate_field("chat_key", &binding.chat_key)?;
        if chat_key.is_empty() {
            return Err(WeComStoreError::InvalidInput("chat_key is required".into()));
        }
        let agent_id = Self::validate_field("agent_id", &binding.agent_id)?;
        if agent_id.is_empty() {
            return Err(WeComStoreError::InvalidInput("agent_id is required".into()));
        }
        let session_id = Self::validate_field("session_id", &binding.session_id)?;
        let user_alias = Self::validate_field("user_alias", &binding.user_alias)?;
        let now = Utc::now().to_rfc3339();
        self.conn
            .execute(
                "INSERT INTO wecom_bot_bindings
                    (bot_key, chat_key, agent_id, session_id, user_alias, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
                 ON CONFLICT(bot_key, chat_key) DO UPDATE SET
                    agent_id = excluded.agent_id,
                    session_id = excluded.session_id,
                    user_alias = excluded.user_alias,
                    updated_at = excluded.updated_at",
                params![bkey, chat_key, agent_id, session_id, user_alias, now],
            )
            .map_err(WeComStoreError::from)?;
        // Keep legacy table synced for default bot backwards compatibility
        if bkey == DEFAULT_BOT_KEY {
            let _ = self.conn.execute(
                "INSERT INTO wecom_bindings
                    (chat_key, agent_id, session_id, user_alias, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                 ON CONFLICT(chat_key) DO UPDATE SET
                    agent_id = excluded.agent_id,
                    session_id = excluded.session_id,
                    user_alias = excluded.user_alias,
                    updated_at = excluded.updated_at",
                params![chat_key, agent_id, session_id, user_alias, now],
            );
        }
        self.get_for_bot(&bkey, &chat_key)?
            .ok_or_else(|| WeComStoreError::Storage("upsert readback failed".into()))
    }

    pub fn get_for_bot(
        &self,
        bot_key: &str,
        chat_key: &str,
    ) -> Result<Option<WeComBinding>, WeComStoreError> {
        let bkey = Self::normalize_bot_key(bot_key)?;
        let trimmed = chat_key.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        self.conn
            .query_row(
                "SELECT bot_key, chat_key, agent_id, session_id, user_alias, created_at, updated_at
                 FROM wecom_bot_bindings WHERE bot_key = ?1 AND chat_key = ?2",
                params![bkey, trimmed],
                Self::row_to_binding,
            )
            .optional()
            .map_err(WeComStoreError::from)
    }

    pub fn list_for_bot(&self, bot_key: &str) -> Result<Vec<WeComBinding>, WeComStoreError> {
        let bkey = Self::normalize_bot_key(bot_key)?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT bot_key, chat_key, agent_id, session_id, user_alias, created_at, updated_at
                 FROM wecom_bot_bindings WHERE bot_key = ?1 ORDER BY agent_id, chat_key",
            )
            .map_err(WeComStoreError::from)?;
        let rows = stmt
            .query_map(params![bkey], Self::row_to_binding)
            .map_err(WeComStoreError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(WeComStoreError::from)?);
        }
        Ok(out)
    }

    pub fn remove_for_bot(
        &self,
        bot_key: &str,
        chat_key: &str,
    ) -> Result<bool, WeComStoreError> {
        let bkey = Self::normalize_bot_key(bot_key)?;
        let trimmed = chat_key.trim();
        if trimmed.is_empty() {
            return Err(WeComStoreError::InvalidInput("chat_key is required".into()));
        }
        let deleted = self
            .conn
            .execute(
                "DELETE FROM wecom_bot_bindings WHERE bot_key = ?1 AND chat_key = ?2",
                params![bkey, trimmed],
            )
            .map_err(WeComStoreError::from)?;
        if bkey == DEFAULT_BOT_KEY {
            let _ = self
                .conn
                .execute("DELETE FROM wecom_bindings WHERE chat_key = ?1", params![trimmed]);
        }
        Ok(deleted > 0)
    }

    // ---- Legacy default-bot compatibility wrappers ----

    pub fn upsert(&self, binding: WeComBinding) -> Result<WeComBinding, WeComStoreError> {
        let bkey = if binding.bot_key.trim().is_empty() {
            DEFAULT_BOT_KEY.to_owned()
        } else {
            binding.bot_key.clone()
        };
        self.upsert_for_bot(&bkey, binding)
    }

    pub fn get(&self, chat_key: &str) -> Result<Option<WeComBinding>, WeComStoreError> {
        self.get_for_bot(DEFAULT_BOT_KEY, chat_key)
    }

    pub fn list(&self) -> Result<Vec<WeComBinding>, WeComStoreError> {
        self.list_for_bot(DEFAULT_BOT_KEY)
    }

    pub fn remove(&self, chat_key: &str) -> Result<bool, WeComStoreError> {
        self.remove_for_bot(DEFAULT_BOT_KEY, chat_key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_get_list_remove_roundtrip() {
        let store = WeComStore::open_in_memory().unwrap();
        let saved = store
            .upsert(WeComBinding {
                chat_key: "user:zhangsan".into(),
                agent_id: "intelligence-hub".into(),
                session_id: "wecom-user-zhangsan".into(),
                user_alias: "张三".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(saved.agent_id, "intelligence-hub");
        assert_eq!(saved.bot_key, DEFAULT_BOT_KEY);
        assert!(!saved.created_at.is_empty());

        let fetched = store.get("user:zhangsan").unwrap().unwrap();
        assert_eq!(fetched.session_id, "wecom-user-zhangsan");
        assert_eq!(fetched.user_alias, "张三");

        store
            .upsert(WeComBinding {
                chat_key: "user:zhangsan".into(),
                agent_id: "proj-astmora".into(),
                session_id: "wecom-user-zhangsan-2".into(),
                ..Default::default()
            })
            .unwrap();
        let list = store.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].agent_id, "proj-astmora");

        assert!(store.remove("user:zhangsan").unwrap());
        assert!(!store.remove("user:zhangsan").unwrap());
        assert!(store.get("user:zhangsan").unwrap().is_none());
    }

    #[test]
    fn multi_bot_registry_and_isolated_bindings() {
        let store = WeComStore::open_in_memory().unwrap();
        let bot = store
            .upsert_bot(WeComBotRecord {
                id: "selector".into(),
                name: "选品报价助手".into(),
                enabled: true,
                bot_id: "aib_selector_1".into(),
                ws_url: "wss://openws.work.weixin.qq.com".into(),
                default_agent_id: "product-selector".into(),
                welcome_text: "你好".into(),
                credential_id: "wecom-aibot-selector".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(bot.id, "selector");
        assert_eq!(store.list_bots().unwrap().len(), 1);

        // Same chat_key under default vs selector must remain isolated
        store
            .upsert_for_bot(
                DEFAULT_BOT_KEY,
                WeComBinding {
                    chat_key: "group:g1".into(),
                    agent_id: "nabe-analyst".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        store
            .upsert_for_bot(
                "selector",
                WeComBinding {
                    chat_key: "group:g1".into(),
                    agent_id: "product-selector".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            store.get_for_bot(DEFAULT_BOT_KEY, "group:g1").unwrap().unwrap().agent_id,
            "nabe-analyst"
        );
        assert_eq!(
            store.get_for_bot("selector", "group:g1").unwrap().unwrap().agent_id,
            "product-selector"
        );

        assert!(store.remove_bot("selector").unwrap());
        assert!(store.get_for_bot("selector", "group:g1").unwrap().is_none());
        assert!(store.get_for_bot(DEFAULT_BOT_KEY, "group:g1").unwrap().is_some());
    }

    #[test]
    fn rejects_invalid_inputs() {
        let store = WeComStore::open_in_memory().unwrap();
        assert!(matches!(
            store.upsert(WeComBinding {
                chat_key: "   ".into(),
                agent_id: "hub".into(),
                ..Default::default()
            }),
            Err(WeComStoreError::InvalidInput(_))
        ));
        assert!(matches!(
            store.upsert(WeComBinding {
                chat_key: "user:u1".into(),
                agent_id: " ".into(),
                ..Default::default()
            }),
            Err(WeComStoreError::InvalidInput(_))
        ));
        assert!(matches!(
            store.upsert(WeComBinding {
                chat_key: "x".repeat(200),
                agent_id: "hub".into(),
                ..Default::default()
            }),
            Err(WeComStoreError::InvalidInput(_))
        ));
    }
}
