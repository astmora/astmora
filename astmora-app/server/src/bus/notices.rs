use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::{open_shared_in_memory, DomainError, SharedSqlite};

const MAX_RETAINED_NOTICES: i64 = 500;

/// Four-tier attention hierarchy (`L0`–`L3`) for cross-client notification routing:
/// - `L0`: Silent audit log (persisted for inspection, auto-marked read, never lights badge).
/// - `L1`: Ambient informational update (inbox record, low urgency).
/// - `L2`: Important warning / action suggested (cross-client unread sync).
/// - `L3`: Critical / blocking user input or runtime failure (high-priority alert).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AttentionLevel {
    L0,
    L1,
    L2,
    L3,
}

impl AttentionLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::L0 => "L0",
            Self::L1 => "L1",
            Self::L2 => "L2",
            Self::L3 => "L3",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "L0" => Some(Self::L0),
            "L1" => Some(Self::L1),
            "L2" => Some(Self::L2),
            "L3" => Some(Self::L3),
            _ => None,
        }
    }

    pub fn default_notice_level(self) -> ServiceNoticeLevel {
        match self {
            Self::L0 | Self::L1 => ServiceNoticeLevel::Info,
            Self::L2 => ServiceNoticeLevel::Warning,
            Self::L3 => ServiceNoticeLevel::Error,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceNoticeLevel {
    Info,
    Warning,
    Error,
}

impl ServiceNoticeLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "info" => Some(Self::Info),
            "warning" | "warn" => Some(Self::Warning),
            "error" | "err" => Some(Self::Error),
            _ => None,
        }
    }
}

/// Wire-compatible Service Notice payload matching `clients/app/src/api.ts` (`asServiceNotice`)
/// extended with `attention_level` (`L0`–`L3`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServiceNotice {
    pub id: String,
    pub level: ServiceNoticeLevel,
    pub attention_level: AttentionLevel,
    pub category: String,
    pub title: String,
    pub detail: String,
    pub agent_id: String,
    pub agent_name: String,
    pub session_id: String,
    pub count: u64,
    pub created_at: String,
    pub updated_at: String,
    pub read: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServiceNoticeList {
    pub items: Vec<ServiceNotice>,
    pub unread_count: usize,
    pub total: usize,
}

#[derive(Clone, Debug)]
pub struct NewNotice {
    pub level: ServiceNoticeLevel,
    pub attention_level: AttentionLevel,
    pub category: String,
    pub title: String,
    pub detail: String,
    pub agent_id: String,
    pub agent_name: String,
    pub session_id: String,
    pub deduplicate: bool,
}

#[derive(Clone)]
pub struct ServiceNoticeStore {
    db: SharedSqlite,
}

impl ServiceNoticeStore {
    pub fn from_shared(db: SharedSqlite) -> Result<Self, DomainError> {
        let store = Self { db };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self, DomainError> {
        let db = open_shared_in_memory()?;
        Self::from_shared(db)
    }

    fn init_schema(&self) -> Result<(), DomainError> {
        let conn = self
            .db
            .lock()
            .map_err(|_| DomainError::Storage("service_notices sqlite lock poisoned".into()))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS service_notices (
                id TEXT PRIMARY KEY,
                level TEXT NOT NULL,
                attention_level TEXT NOT NULL DEFAULT 'L2',
                category TEXT NOT NULL,
                title TEXT NOT NULL,
                detail TEXT NOT NULL,
                agent_id TEXT NOT NULL DEFAULT '',
                agent_name TEXT NOT NULL DEFAULT '',
                session_id TEXT NOT NULL DEFAULT '',
                count INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                read INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_service_notices_updated
                ON service_notices(updated_at DESC);
            CREATE INDEX IF NOT EXISTS idx_service_notices_unread_dedup
                ON service_notices(read, category, title, agent_id, session_id);",
        )
        .map_err(|e| DomainError::Storage(format!("init service_notices schema: {e}")))?;
        Ok(())
    }

    pub fn publish(&self, req: NewNotice) -> Result<(ServiceNotice, usize), DomainError> {
        let conn = self
            .db
            .lock()
            .map_err(|_| DomainError::Storage("service_notices sqlite lock poisoned".into()))?;
        let now = Utc::now().to_rfc3339();
        let category = normalize_field(&req.category, "system");
        let title = normalize_field(&req.title, "服务通知");
        let detail = req.detail.trim().to_owned();
        let agent_id = req.agent_id.trim().to_owned();
        let agent_name = req.agent_name.trim().to_owned();
        let session_id = req.session_id.trim().to_owned();
        let initial_read = req.attention_level == AttentionLevel::L0;

        if req.deduplicate && !initial_read {
            let existing: Option<ServiceNotice> = conn
                .query_row(
                    "SELECT id, level, attention_level, category, title, detail,
                            agent_id, agent_name, session_id, count, created_at, updated_at, read
                     FROM service_notices
                     WHERE read = 0
                       AND category = ?1
                       AND title = ?2
                       AND agent_id = ?3
                       AND session_id = ?4
                     ORDER BY updated_at DESC, rowid DESC
                     LIMIT 1",
                    params![category, title, agent_id, session_id],
                    row_to_notice,
                )
                .optional()
                .map_err(|e| DomainError::Storage(format!("query dedup notice: {e}")))?;

            if let Some(mut existing) = existing {
                let next_level = existing.level.max(req.level);
                let next_attn = existing.attention_level.max(req.attention_level);
                let next_detail = if detail.is_empty() {
                    existing.detail.clone()
                } else {
                    detail
                };
                let next_agent_name = if agent_name.is_empty() {
                    existing.agent_name.clone()
                } else {
                    agent_name
                };
                let next_count = existing.count.saturating_add(1);
                conn.execute(
                    "UPDATE service_notices
                     SET level = ?1,
                         attention_level = ?2,
                         detail = ?3,
                         agent_name = ?4,
                         count = ?5,
                         updated_at = ?6
                     WHERE id = ?7",
                    params![
                        next_level.as_str(),
                        next_attn.as_str(),
                        next_detail,
                        next_agent_name,
                        next_count as i64,
                        now,
                        existing.id
                    ],
                )
                .map_err(|e| DomainError::Storage(format!("update dedup notice: {e}")))?;
                existing.level = next_level;
                existing.attention_level = next_attn;
                existing.detail = next_detail;
                existing.agent_name = next_agent_name;
                existing.count = next_count;
                existing.updated_at = now;
                let unread = count_unread(&conn)?;
                return Ok((existing, unread));
            }
        }

        let id = format!("notice_{}", Uuid::new_v4().simple());
        conn.execute(
            "INSERT INTO service_notices (
                id, level, attention_level, category, title, detail,
                agent_id, agent_name, session_id, count, created_at, updated_at, read
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10, ?11, ?12)",
            params![
                id,
                req.level.as_str(),
                req.attention_level.as_str(),
                category,
                title,
                detail,
                agent_id,
                agent_name,
                session_id,
                now,
                now,
                if initial_read { 1i64 } else { 0i64 }
            ],
        )
        .map_err(|e| DomainError::Storage(format!("insert service notice: {e}")))?;

        // Keep notice table bounded so long-lived servers do not grow indefinitely.
        let _ = conn.execute(
            "DELETE FROM service_notices
             WHERE id NOT IN (
                 SELECT id FROM service_notices
                 ORDER BY updated_at DESC, rowid DESC
                 LIMIT ?1
             )",
            params![MAX_RETAINED_NOTICES],
        );

        let notice = ServiceNotice {
            id,
            level: req.level,
            attention_level: req.attention_level,
            category,
            title,
            detail,
            agent_id,
            agent_name,
            session_id,
            count: 1,
            created_at: now.clone(),
            updated_at: now,
            read: initial_read,
        };
        let unread = count_unread(&conn)?;
        Ok((notice, unread))
    }

    pub fn list(&self, limit: usize) -> Result<ServiceNoticeList, DomainError> {
        let conn = self
            .db
            .lock()
            .map_err(|_| DomainError::Storage("service_notices sqlite lock poisoned".into()))?;
        let capped = limit.clamp(1, 500) as i64;
        let mut stmt = conn
            .prepare(
                "SELECT id, level, attention_level, category, title, detail,
                        agent_id, agent_name, session_id, count, created_at, updated_at, read
                 FROM service_notices
                 ORDER BY updated_at DESC, rowid DESC
                 LIMIT ?1",
            )
            .map_err(|e| DomainError::Storage(format!("prepare list notices: {e}")))?;
        let rows = stmt
            .query_map(params![capped], row_to_notice)
            .map_err(|e| DomainError::Storage(format!("query notices: {e}")))?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row.map_err(|e| DomainError::Storage(format!("decode notice: {e}")))?);
        }
        let unread_count = count_unread(&conn)?;
        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM service_notices", [], |r| r.get(0))
            .map_err(|e| DomainError::Storage(format!("count notices: {e}")))?;
        Ok(ServiceNoticeList {
            items,
            unread_count,
            total: total.max(0) as usize,
        })
    }

    pub fn mark_read(&self, ids: &[String], all: bool) -> Result<(usize, usize), DomainError> {
        let conn = self
            .db
            .lock()
            .map_err(|_| DomainError::Storage("service_notices sqlite lock poisoned".into()))?;
        let updated = if all || ids.is_empty() {
            conn.execute("UPDATE service_notices SET read = 1 WHERE read = 0", [])
                .map_err(|e| DomainError::Storage(format!("mark all notices read: {e}")))?
        } else {
            let mut total = 0usize;
            for id in ids {
                let trimmed = id.trim();
                if trimmed.is_empty() {
                    continue;
                }
                total += conn
                    .execute(
                        "UPDATE service_notices SET read = 1 WHERE id = ?1 AND read = 0",
                        params![trimmed],
                    )
                    .map_err(|e| DomainError::Storage(format!("mark notice read: {e}")))?;
            }
            total
        };
        let unread = count_unread(&conn)?;
        Ok((updated, unread))
    }

    pub fn delete(&self, id: &str) -> Result<(bool, usize), DomainError> {
        let conn = self
            .db
            .lock()
            .map_err(|_| DomainError::Storage("service_notices sqlite lock poisoned".into()))?;
        let removed = conn
            .execute(
                "DELETE FROM service_notices WHERE id = ?1",
                params![id.trim()],
            )
            .map_err(|e| DomainError::Storage(format!("delete service notice: {e}")))?;
        let unread = count_unread(&conn)?;
        Ok((removed > 0, unread))
    }

    pub fn clear(&self, only_read: bool) -> Result<(usize, usize), DomainError> {
        let conn = self
            .db
            .lock()
            .map_err(|_| DomainError::Storage("service_notices sqlite lock poisoned".into()))?;
        let removed = if only_read {
            conn.execute("DELETE FROM service_notices WHERE read = 1", [])
                .map_err(|e| DomainError::Storage(format!("clear read notices: {e}")))?
        } else {
            conn.execute("DELETE FROM service_notices", [])
                .map_err(|e| DomainError::Storage(format!("clear all notices: {e}")))?
        };
        let unread = count_unread(&conn)?;
        Ok((removed, unread))
    }

    pub fn unread_count(&self) -> Result<usize, DomainError> {
        let conn = self
            .db
            .lock()
            .map_err(|_| DomainError::Storage("service_notices sqlite lock poisoned".into()))?;
        count_unread(&conn)
    }
}

fn count_unread(conn: &rusqlite::Connection) -> Result<usize, DomainError> {
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM service_notices WHERE read = 0",
            [],
            |r| r.get(0),
        )
        .map_err(|e| DomainError::Storage(format!("count unread notices: {e}")))?;
    Ok(n.max(0) as usize)
}

fn row_to_notice(row: &rusqlite::Row<'_>) -> rusqlite::Result<ServiceNotice> {
    let level_raw: String = row.get(1)?;
    let attn_raw: String = row.get(2)?;
    let count_raw: i64 = row.get(9)?;
    let read_raw: i64 = row.get(12)?;
    Ok(ServiceNotice {
        id: row.get(0)?,
        level: ServiceNoticeLevel::parse(&level_raw).unwrap_or(ServiceNoticeLevel::Info),
        attention_level: AttentionLevel::parse(&attn_raw).unwrap_or(AttentionLevel::L2),
        category: row.get(3)?,
        title: row.get(4)?,
        detail: row.get(5)?,
        agent_id: row.get(6)?,
        agent_name: row.get(7)?,
        session_id: row.get(8)?,
        count: count_raw.max(1) as u64,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
        read: read_raw != 0,
    })
}

fn normalize_field(value: &str, fallback: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}
