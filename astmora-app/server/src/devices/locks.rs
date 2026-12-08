use std::sync::Arc;

use chrono::Utc;
use rusqlite::{params, Connection};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use crate::domain::{open_shared_in_memory, DomainError, SharedSqlite};

/// Default lease TTL before an abandoned device lock is considered stale (seconds).
pub const DEFAULT_DEVICE_LOCK_TTL_SECS: i64 = 300;
const MAX_DEVICE_LOCK_TOKEN_LEN: usize = 128;

/// Snapshot of a device-exclusive window lock.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct DeviceLockInfo {
    pub device_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub owner_token: String,
    pub acquired_at: String,
    pub expires_at: String,
}

impl DeviceLockInfo {
    fn is_expired(&self, now: &str) -> bool {
        self.expires_at.as_str() < now
    }
}

/// Errors produced by device window lock operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceLockError {
    Conflict { holder: DeviceLockInfo },
    NotHeld,
    Storage(String),
}

impl std::fmt::Display for DeviceLockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict { holder } => write!(
                f,
                "device_locked by session {} (agent {}) until {}",
                holder.session_id, holder.agent_id, holder.expires_at
            ),
            Self::NotHeld => write!(f, "device_lock_not_held"),
            Self::Storage(msg) => write!(f, "storage error: {msg}"),
        }
    }
}

impl std::error::Error for DeviceLockError {}

impl From<rusqlite::Error> for DeviceLockError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Storage(err.to_string())
    }
}

impl From<DomainError> for DeviceLockError {
    fn from(err: DomainError) -> Self {
        Self::Storage(err.to_string())
    }
}

/// Window-level device mutual exclusion:
/// one device is operated by at most one session window at a time.
/// Lock state is persisted in the shared SQLite database so restarts do not lose leases,
/// and stale leases expire by `expires_at` (TTL).
#[derive(Clone)]
pub struct DeviceLockRegistry {
    db: SharedSqlite,
    /// Serializes read-modify-write cycles; SQLite `Mutex` guards short critical sections.
    write: Arc<Mutex<()>>,
}

impl DeviceLockRegistry {
    pub fn from_shared(db: SharedSqlite) -> Result<Self, DeviceLockError> {
        let registry = Self {
            db,
            write: Arc::new(Mutex::new(())),
        };
        registry.init_schema()?;
        Ok(registry)
    }

    pub fn in_memory() -> Result<Self, DeviceLockError> {
        let db = open_shared_in_memory()?;
        Self::from_shared(db)
    }

    fn init_schema(&self) -> Result<(), DeviceLockError> {
        let conn = self
            .db
            .lock()
            .map_err(|_| DeviceLockError::Storage("device lock sqlite lock poisoned".into()))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS device_window_locks (
                device_id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                agent_id TEXT NOT NULL DEFAULT '',
                owner_token TEXT NOT NULL,
                acquired_at TEXT NOT NULL,
                expires_at TEXT NOT NULL
            );",
        )
        .map_err(|e| DeviceLockError::Storage(format!("init device_window_locks schema: {e}")))?;
        Ok(())
    }

    fn parse_row(
        device_id: &str,
        session_id: String,
        agent_id: String,
        owner_token: String,
        acquired_at: String,
        expires_at: String,
    ) -> DeviceLockInfo {
        DeviceLockInfo {
            device_id: device_id.to_owned(),
            session_id,
            agent_id,
            owner_token,
            acquired_at,
            expires_at,
        }
    }

    fn load_active(
        conn: &Connection,
        device_id: &str,
        now: &str,
    ) -> Result<Option<DeviceLockInfo>, DeviceLockError> {
        let row: Option<(String, String, String, String, String)> = conn
            .query_row(
                "SELECT session_id, agent_id, owner_token, acquired_at, expires_at
                 FROM device_window_locks WHERE device_id = ?1",
                params![device_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .map_err(DeviceLockError::from)
            .map(|v| Some(v))
            .or_else(|err| match err {
                DeviceLockError::Storage(msg) if msg.contains("Query returned no rows") => Ok(None),
                other => Err(other),
            })?;
        Ok(row.and_then(
            |(session_id, agent_id, owner_token, acquired_at, expires_at)| {
                let info = Self::parse_row(
                    device_id,
                    session_id,
                    agent_id,
                    owner_token,
                    acquired_at,
                    expires_at,
                );
                if info.is_expired(now) {
                    None
                } else {
                    Some(info)
                }
            },
        ))
    }

    fn upsert_row(conn: &Connection, info: &DeviceLockInfo) -> Result<(), DeviceLockError> {
        conn.execute(
            "INSERT INTO device_window_locks
                (device_id, session_id, agent_id, owner_token, acquired_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(device_id) DO UPDATE SET
                session_id = excluded.session_id,
                agent_id = excluded.agent_id,
                owner_token = excluded.owner_token,
                acquired_at = excluded.acquired_at,
                expires_at = excluded.expires_at",
            params![
                info.device_id,
                info.session_id,
                info.agent_id,
                info.owner_token,
                info.acquired_at,
                info.expires_at
            ],
        )?;
        Ok(())
    }

    fn normalize_session(raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            "main".to_owned()
        } else {
            trimmed.to_owned()
        }
    }

    /// Try to acquire the exclusive window lock for a device.
    /// Re-acquiring with the same owner token refreshes the lease (returns the existing token).
    pub async fn try_acquire(
        &self,
        device_id: &str,
        session_id: &str,
        agent_id: &str,
        ttl_secs: i64,
    ) -> Result<DeviceLockInfo, DeviceLockError> {
        let device = device_id.trim();
        if device.is_empty() {
            return Err(DeviceLockError::Storage("device_id_empty".into()));
        }
        let session = Self::normalize_session(session_id);
        let agent = agent_id.trim();
        let ttl = if ttl_secs <= 0 {
            DEFAULT_DEVICE_LOCK_TTL_SECS
        } else {
            ttl_secs
        };
        let owner_token = Self::compute_owner_token(&session, agent);
        let _guard = self.write.lock().await;
        let conn = self
            .db
            .lock()
            .map_err(|_| DeviceLockError::Storage("device lock sqlite lock poisoned".into()))?;
        let now = Utc::now().to_rfc3339();
        if let Some(holder) = Self::load_active(&conn, device, &now)? {
            if holder.owner_token == owner_token {
                let refreshed = DeviceLockInfo {
                    expires_at: Utc::now()
                        .checked_add_signed(chrono::Duration::seconds(ttl))
                        .unwrap_or_else(Utc::now)
                        .to_rfc3339(),
                    ..holder.clone()
                };
                Self::upsert_row(&conn, &refreshed)?;
                return Ok(refreshed);
            }
            return Err(DeviceLockError::Conflict { holder });
        }
        let expires_at = Utc::now()
            .checked_add_signed(chrono::Duration::seconds(ttl))
            .unwrap_or_else(Utc::now)
            .to_rfc3339();
        let info = DeviceLockInfo {
            device_id: device.to_owned(),
            session_id: session,
            agent_id: agent.to_owned(),
            owner_token,
            acquired_at: now,
            expires_at,
        };
        Self::upsert_row(&conn, &info)?;
        Ok(info)
    }

    fn compute_owner_token(session_id: &str, agent_id: &str) -> String {
        let digest = Sha256::digest(format!("{session_id}\u{1f}{agent_id}").as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        hex.chars().take(MAX_DEVICE_LOCK_TOKEN_LEN).collect()
    }

    /// Release the lock if (and only if) currently held by `session_id` / `agent_id`.
    pub async fn release(
        &self,
        device_id: &str,
        session_id: &str,
        agent_id: &str,
    ) -> Result<bool, DeviceLockError> {
        let device = device_id.trim();
        let session = Self::normalize_session(session_id);
        let agent = agent_id.trim();
        let owner_token = Self::compute_owner_token(&session, agent);
        let _guard = self.write.lock().await;
        let conn = self
            .db
            .lock()
            .map_err(|_| DeviceLockError::Storage("device lock sqlite lock poisoned".into()))?;
        let now = Utc::now().to_rfc3339();
        match Self::load_active(&conn, device, &now)? {
            Some(holder) if holder.owner_token == owner_token => {
                conn.execute(
                    "DELETE FROM device_window_locks WHERE device_id = ?1",
                    params![device],
                )?;
                Ok(true)
            }
            Some(_) => Ok(false),
            None => Ok(false),
        }
    }

    /// Peek at the active (non-expired) lock without acquiring it.
    pub fn status(&self, device_id: &str) -> Result<Option<DeviceLockInfo>, DeviceLockError> {
        let conn = self
            .db
            .lock()
            .map_err(|_| DeviceLockError::Storage("device lock sqlite lock poisoned".into()))?;
        let now = Utc::now().to_rfc3339();
        Self::load_active(&conn, device_id.trim(), &now)
    }

    /// Remove every active lock held by the given session (used when a session closes).
    pub fn purge_session_locks(&self, session_id: &str) -> Result<usize, DeviceLockError> {
        let conn = self
            .db
            .lock()
            .map_err(|_| DeviceLockError::Storage("device lock sqlite lock poisoned".into()))?;
        let changed = conn.execute(
            "DELETE FROM device_window_locks WHERE session_id = ?1",
            params![session_id.trim()],
        )?;
        Ok(changed)
    }
}
