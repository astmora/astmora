//! WeCom AI Bot routing binding table (SQLite).
//!
//! Persists `chat_key` (`user:<userid>` or `group:<chatid>`) ↔ `(agent_id, session_id)`
//! mappings at `<data_dir>/wecom.db`.

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

const MAX_FIELD_LEN: usize = 160;

/// One WeCom chat → agent/session binding row.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WeComBinding {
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

/// Errors for the WeCom binding store.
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

/// SQLite-backed WeCom chat binding store.
pub struct WeComStore {
    conn: Connection,
}

impl WeComStore {
    pub fn from_path(path: &std::path::Path) -> Result<Self, WeComStoreError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| WeComStoreError::Storage(e.to_string()))?;
        }
        let conn = Connection::open(path).map_err(WeComStoreError::from)?;
        let _ = conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA busy_timeout=5000;");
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
                    ON wecom_bindings(agent_id);",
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

    fn row_to_binding(row: &rusqlite::Row<'_>) -> rusqlite::Result<WeComBinding> {
        Ok(WeComBinding {
            chat_key: row.get(0)?,
            agent_id: row.get(1)?,
            session_id: row.get(2)?,
            user_alias: row.get(3)?,
            created_at: row.get(4)?,
            updated_at: row.get(5)?,
        })
    }

    /// Insert or update a binding keyed by `chat_key`.
    pub fn upsert(&self, binding: WeComBinding) -> Result<WeComBinding, WeComStoreError> {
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
                "INSERT INTO wecom_bindings
                    (chat_key, agent_id, session_id, user_alias, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                 ON CONFLICT(chat_key) DO UPDATE SET
                    agent_id = excluded.agent_id,
                    session_id = excluded.session_id,
                    user_alias = excluded.user_alias,
                    updated_at = excluded.updated_at",
                params![chat_key, agent_id, session_id, user_alias, now],
            )
            .map_err(WeComStoreError::from)?;
        self.get(&chat_key)?
            .ok_or_else(|| WeComStoreError::Storage("upsert readback failed".into()))
    }

    /// Look up a binding by `chat_key`.
    pub fn get(&self, chat_key: &str) -> Result<Option<WeComBinding>, WeComStoreError> {
        let trimmed = chat_key.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        self.conn
            .query_row(
                "SELECT chat_key, agent_id, session_id, user_alias, created_at, updated_at
                 FROM wecom_bindings WHERE chat_key = ?1",
                params![trimmed],
                Self::row_to_binding,
            )
            .optional()
            .map_err(WeComStoreError::from)
    }

    /// List all bindings ordered by `agent_id` then `chat_key`.
    pub fn list(&self) -> Result<Vec<WeComBinding>, WeComStoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT chat_key, agent_id, session_id, user_alias, created_at, updated_at
                 FROM wecom_bindings ORDER BY agent_id, chat_key",
            )
            .map_err(WeComStoreError::from)?;
        let rows = stmt
            .query_map([], Self::row_to_binding)
            .map_err(WeComStoreError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(WeComStoreError::from)?);
        }
        Ok(out)
    }

    /// Remove a binding by `chat_key`; returns whether a row was deleted.
    pub fn remove(&self, chat_key: &str) -> Result<bool, WeComStoreError> {
        let trimmed = chat_key.trim();
        if trimmed.is_empty() {
            return Err(WeComStoreError::InvalidInput("chat_key is required".into()));
        }
        let deleted = self
            .conn
            .execute(
                "DELETE FROM wecom_bindings WHERE chat_key = ?1",
                params![trimmed],
            )
            .map_err(WeComStoreError::from)?;
        Ok(deleted > 0)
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
