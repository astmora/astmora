//! WeChat OpeniLink configurable binding table (SQLite).
//!
//! Replaces the legacy hardcoded open_id -> agent mapping with a persisted,
//! manageable binding table: `open_id` ↔ `agent_id` ↔ device / user alias.
//! Managed via HTTP routes (`/api/openilink/bindings`) and the
//! `wechat-openilink-admin` CLI bin.

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

const MAX_FIELD_LEN: usize = 120;

/// One WeChat OpeniLink binding row.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct OpeniLinkBinding {
    pub open_id: String,
    pub agent_id: String,
    /// Bound device (native WS device id or Mesh node id); empty = any device.
    #[serde(default)]
    pub device_id: String,
    /// Human-readable user alias (display only).
    #[serde(default)]
    pub user_alias: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

/// Errors for the binding store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpeniLinkError {
    InvalidInput(String),
    Storage(String),
}

impl std::fmt::Display for OpeniLinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::Storage(msg) => write!(f, "storage error: {msg}"),
        }
    }
}

impl std::error::Error for OpeniLinkError {}

impl From<rusqlite::Error> for OpeniLinkError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Storage(err.to_string())
    }
}

/// SQLite-backed binding table. Owns its connection (single-process admin usage);
/// the HTTP layer opens one store per server process.
pub struct OpeniLinkStore {
    conn: Connection,
}

impl OpeniLinkStore {
    pub fn from_path(path: &std::path::Path) -> Result<Self, OpeniLinkError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| OpeniLinkError::Storage(e.to_string()))?;
        }
        let conn = Connection::open(path).map_err(OpeniLinkError::from)?;
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self, OpeniLinkError> {
        let conn = Connection::open_in_memory().map_err(OpeniLinkError::from)?;
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<(), OpeniLinkError> {
        self.conn
            .execute_batch(
                "PRAGMA journal_mode = WAL;
                 PRAGMA synchronous = NORMAL;
                 PRAGMA foreign_keys = ON;
                 PRAGMA busy_timeout = 5000;

                 CREATE TABLE IF NOT EXISTS openilink_bindings (
                    open_id TEXT PRIMARY KEY,
                    agent_id TEXT NOT NULL,
                    device_id TEXT NOT NULL DEFAULT '',
                    user_alias TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_openilink_agent
                    ON openilink_bindings(agent_id);",
            )
            .map_err(|e| OpeniLinkError::Storage(format!("init openilink schema: {e}")))?;
        let ver: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap_or(0);
        if ver < 1 {
            let _ = self.conn.pragma_update(None, "user_version", 1i64);
        }
        Ok(())
    }

    fn validate_field(name: &str, raw: &str) -> Result<String, OpeniLinkError> {
        let trimmed = raw.trim();
        if trimmed.chars().count() > MAX_FIELD_LEN {
            return Err(OpeniLinkError::InvalidInput(format!(
                "{name} exceeds {MAX_FIELD_LEN} chars"
            )));
        }
        Ok(trimmed.to_owned())
    }

    fn row_to_binding(row: &rusqlite::Row<'_>) -> rusqlite::Result<OpeniLinkBinding> {
        Ok(OpeniLinkBinding {
            open_id: row.get(0)?,
            agent_id: row.get(1)?,
            device_id: row.get(2)?,
            user_alias: row.get(3)?,
            created_at: row.get(4)?,
            updated_at: row.get(5)?,
        })
    }

    /// Insert or update a binding keyed by `open_id`.
    pub fn upsert(&self, binding: OpeniLinkBinding) -> Result<OpeniLinkBinding, OpeniLinkError> {
        let open_id = Self::validate_field("open_id", &binding.open_id)?;
        let agent_id = Self::validate_field("agent_id", &binding.agent_id)?;
        if agent_id.is_empty() {
            return Err(OpeniLinkError::InvalidInput("agent_id is required".into()));
        }
        let device_id = Self::validate_field("device_id", &binding.device_id)?;
        let user_alias = Self::validate_field("user_alias", &binding.user_alias)?;
        let now = Utc::now().to_rfc3339();
        self.conn
            .execute(
                "INSERT INTO openilink_bindings
                    (open_id, agent_id, device_id, user_alias, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                 ON CONFLICT(open_id) DO UPDATE SET
                    agent_id = excluded.agent_id,
                    device_id = excluded.device_id,
                    user_alias = excluded.user_alias,
                    updated_at = excluded.updated_at",
                params![open_id, agent_id, device_id, user_alias, now],
            )
            .map_err(OpeniLinkError::from)?;
        self.get(&open_id)?
            .ok_or_else(|| OpeniLinkError::Storage("upsert readback failed".into()))
    }

    /// Look up a binding by open_id.
    pub fn get(&self, open_id: &str) -> Result<Option<OpeniLinkBinding>, OpeniLinkError> {
        let trimmed = open_id.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        self.conn
            .query_row(
                "SELECT open_id, agent_id, device_id, user_alias, created_at, updated_at
                 FROM openilink_bindings WHERE open_id = ?1",
                params![trimmed],
                Self::row_to_binding,
            )
            .optional()
            .map_err(OpeniLinkError::from)
    }

    /// List all bindings ordered by agent_id then open_id.
    pub fn list(&self) -> Result<Vec<OpeniLinkBinding>, OpeniLinkError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT open_id, agent_id, device_id, user_alias, created_at, updated_at
                 FROM openilink_bindings ORDER BY agent_id, open_id",
            )
            .map_err(OpeniLinkError::from)?;
        let rows = stmt
            .query_map([], Self::row_to_binding)
            .map_err(OpeniLinkError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(OpeniLinkError::from)?);
        }
        Ok(out)
    }

    /// Remove a binding; returns whether a row was deleted.
    pub fn remove(&self, open_id: &str) -> Result<bool, OpeniLinkError> {
        let trimmed = open_id.trim();
        if trimmed.is_empty() {
            return Err(OpeniLinkError::InvalidInput("open_id is required".into()));
        }
        let deleted = self
            .conn
            .execute(
                "DELETE FROM openilink_bindings WHERE open_id = ?1",
                params![trimmed],
            )
            .map_err(OpeniLinkError::from)?;
        Ok(deleted > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_get_list_remove_roundtrip() {
        let store = OpeniLinkStore::open_in_memory().unwrap();
        let binding = store
            .upsert(OpeniLinkBinding {
                open_id: "oABC123".into(),
                agent_id: "software-lead".into(),
                device_id: "dev-1".into(),
                user_alias: "Max".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(binding.agent_id, "software-lead");
        assert!(!binding.created_at.is_empty());

        let fetched = store.get("oABC123").unwrap().unwrap();
        assert_eq!(fetched.user_alias, "Max");

        // Upsert updates rather than duplicating.
        store
            .upsert(OpeniLinkBinding {
                open_id: "oABC123".into(),
                agent_id: "intelligence-hub".into(),
                ..Default::default()
            })
            .unwrap();
        let listed = store.list().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].agent_id, "intelligence-hub");

        assert!(store.remove("oABC123").unwrap());
        assert!(!store.remove("oABC123").unwrap());
        assert!(store.get("oABC123").unwrap().is_none());
    }

    #[test]
    fn rejects_blank_agent_and_oversized_fields() {
        let store = OpeniLinkStore::open_in_memory().unwrap();
        let err = store
            .upsert(OpeniLinkBinding {
                open_id: "oX".into(),
                agent_id: "   ".into(),
                ..Default::default()
            })
            .unwrap_err();
        assert!(matches!(err, OpeniLinkError::InvalidInput(_)));

        let long: String = "x".repeat(200);
        let err = store
            .upsert(OpeniLinkBinding {
                open_id: long.clone(),
                agent_id: "a".into(),
                ..Default::default()
            })
            .unwrap_err();
        assert!(matches!(err, OpeniLinkError::InvalidInput(_)));
    }
}
