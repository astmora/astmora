use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{error::DomainError, paths::validate_id};

const COLLAB_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS direct_links (
    id          TEXT PRIMARY KEY,
    task_id     TEXT NOT NULL,
    agent_a     TEXT NOT NULL,
    agent_b     TEXT NOT NULL,
    reason      TEXT NOT NULL DEFAULT '',
    status      TEXT NOT NULL,
    created_by  TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    expires_at  TEXT,
    closed_at   TEXT
);

CREATE INDEX IF NOT EXISTS idx_direct_links_active
    ON direct_links (status, agent_a, agent_b);

CREATE INDEX IF NOT EXISTS idx_direct_links_task
    ON direct_links (task_id, status);
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectLinkStatus {
    Active,
    Closed,
}

impl DirectLinkStatus {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "closed" => Self::Closed,
            _ => Self::Active,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Closed => "closed",
        }
    }
}

/// Task-scoped temporary direct collaboration link authorized by `intelligence-hub`.
/// Prevents hub bottlenecks during multi-round handoffs while keeping default star-topology routing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectLink {
    pub id: String,
    pub task_id: String,
    pub agent_a: String,
    pub agent_b: String,
    pub reason: String,
    pub status: DirectLinkStatus,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<DateTime<Utc>>,
}

#[derive(Clone)]
pub struct CollabStore {
    conn: Arc<Mutex<Connection>>,
}

impl CollabStore {
    pub fn open(path: &Path) -> Result<Self, DomainError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)
            .map_err(|e| DomainError::Storage(format!("open collab sqlite: {e}")))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, DomainError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| DomainError::Storage(format!("open in-memory collab sqlite: {e}")))?;
        Self::init(conn)
    }

    pub fn from_shared(conn: Arc<Mutex<Connection>>) -> Result<Self, DomainError> {
        {
            let guard = conn.lock().expect("collab sqlite mutex poisoned");
            guard
                .execute_batch(COLLAB_SCHEMA_SQL)
                .map_err(|e| DomainError::Storage(format!("init collab schema: {e}")))?;
        }
        Ok(Self { conn })
    }

    fn init(conn: Connection) -> Result<Self, DomainError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(|e| DomainError::Storage(format!("pragma collab sqlite: {e}")))?;
        conn.execute_batch(COLLAB_SCHEMA_SQL)
            .map_err(|e| DomainError::Storage(format!("init collab schema: {e}")))?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Open (or reuse if already active) a task-scoped direct link between two distinct agents.
    pub fn open_link(
        &self,
        agent_1: &str,
        agent_2: &str,
        task_id: &str,
        reason: &str,
        ttl_minutes: Option<u64>,
        created_by: &str,
    ) -> Result<(DirectLink, bool), DomainError> {
        validate_id(agent_1)?;
        validate_id(agent_2)?;
        if agent_1 == agent_2 {
            return Err(DomainError::InvalidInput(
                "direct link requires two distinct agents".into(),
            ));
        }
        let task_id = task_id.trim();
        if task_id.is_empty() || task_id.len() > 128 {
            return Err(DomainError::InvalidInput(
                "task_id must be 1..=128 characters".into(),
            ));
        }
        let (agent_a, agent_b) = if agent_1 <= agent_2 {
            (agent_1, agent_2)
        } else {
            (agent_2, agent_1)
        };

        let conn = self.conn.lock().expect("collab sqlite mutex poisoned");
        let existing: Option<DirectLink> = conn
            .query_row(
                "SELECT id, task_id, agent_a, agent_b, reason, status, created_by,
                        created_at, expires_at, closed_at
                 FROM direct_links
                 WHERE task_id = ?1 AND agent_a = ?2 AND agent_b = ?3 AND status = 'active'
                 LIMIT 1",
                params![task_id, agent_a, agent_b],
                row_to_link,
            )
            .optional()
            .map_err(|e| DomainError::Storage(e.to_string()))?;

        if let Some(link) = existing {
            return Ok((link, false));
        }

        let now = Utc::now();
        let expires_at = ttl_minutes.map(|mins| {
            let clamped = mins.clamp(1, 60 * 24 * 30) as i64;
            now + Duration::minutes(clamped)
        });
        let link = DirectLink {
            id: format!("link_{}", &Uuid::new_v4().simple().to_string()[..10]),
            task_id: task_id.to_owned(),
            agent_a: agent_a.to_owned(),
            agent_b: agent_b.to_owned(),
            reason: reason.trim().to_owned(),
            status: DirectLinkStatus::Active,
            created_by: created_by.trim().to_owned(),
            created_at: now,
            expires_at,
            closed_at: None,
        };

        conn.execute(
            "INSERT INTO direct_links (
                id, task_id, agent_a, agent_b, reason, status, created_by,
                created_at, expires_at, closed_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                link.id,
                link.task_id,
                link.agent_a,
                link.agent_b,
                link.reason,
                link.status.as_str(),
                link.created_by,
                link.created_at.to_rfc3339(),
                link.expires_at.map(|t| t.to_rfc3339()),
                link.closed_at.map(|t| t.to_rfc3339()),
            ],
        )
        .map_err(|e| DomainError::Storage(format!("insert direct_link: {e}")))?;

        Ok((link, true))
    }

    /// Close a direct link by its `link_id` OR close all active links associated with `task_id`.
    pub fn close_link(
        &self,
        link_id: Option<&str>,
        task_id: Option<&str>,
    ) -> Result<Vec<DirectLink>, DomainError> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let conn = self.conn.lock().expect("collab sqlite mutex poisoned");

        let affected: Vec<DirectLink> =
            if let Some(lid) = link_id.map(str::trim).filter(|s| !s.is_empty()) {
                let existing: Option<DirectLink> = conn
                    .query_row(
                        "SELECT id, task_id, agent_a, agent_b, reason, status, created_by,
                            created_at, expires_at, closed_at
                     FROM direct_links WHERE id = ?1",
                        params![lid],
                        row_to_link,
                    )
                    .optional()
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                let Some(mut link) = existing else {
                    return Err(DomainError::InvalidInput(format!(
                        "direct link not found: {lid}"
                    )));
                };
                if link.status != DirectLinkStatus::Closed {
                    conn.execute(
                        "UPDATE direct_links SET status = 'closed', closed_at = ?2 WHERE id = ?1",
                        params![lid, now_str],
                    )
                    .map_err(|e| DomainError::Storage(format!("close direct_link: {e}")))?;
                    link.status = DirectLinkStatus::Closed;
                    link.closed_at = Some(now);
                }
                vec![link]
            } else if let Some(tid) = task_id.map(str::trim).filter(|s| !s.is_empty()) {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, task_id, agent_a, agent_b, reason, status, created_by,
                            created_at, expires_at, closed_at
                     FROM direct_links WHERE task_id = ?1 AND status = 'active'",
                    )
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                let mut rows = Vec::new();
                for r in stmt
                    .query_map(params![tid], row_to_link)
                    .map_err(|e| DomainError::Storage(e.to_string()))?
                {
                    let mut link = r.map_err(|e| DomainError::Storage(e.to_string()))?;
                    link.status = DirectLinkStatus::Closed;
                    link.closed_at = Some(now);
                    rows.push(link);
                }
                conn.execute(
                    "UPDATE direct_links SET status = 'closed', closed_at = ?2
                 WHERE task_id = ?1 AND status = 'active'",
                    params![tid, now_str],
                )
                .map_err(|e| DomainError::Storage(format!("close direct_links by task: {e}")))?;
                rows
            } else {
                return Err(DomainError::InvalidInput(
                    "close_direct_link requires `link_id` or `task_id`".into(),
                ));
            };

        Ok(affected)
    }

    /// Close every active direct link referencing a retiring agent.
    pub fn close_links_for_agent(&self, agent_id: &str) -> Result<usize, DomainError> {
        let now_str = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("collab sqlite mutex poisoned");
        let count = conn
            .execute(
                "UPDATE direct_links SET status = 'closed', closed_at = ?2
                 WHERE status = 'active' AND (agent_a = ?1 OR agent_b = ?1)",
                params![agent_id, now_str],
            )
            .map_err(|e| DomainError::Storage(format!("close links for agent: {e}")))?;
        Ok(count)
    }

    pub fn list_links(
        &self,
        agent_id: Option<&str>,
        task_id: Option<&str>,
        include_closed: bool,
        limit: usize,
    ) -> Result<Vec<DirectLink>, DomainError> {
        let limit = limit.clamp(1, 200) as i64;
        let conn = self.conn.lock().expect("collab sqlite mutex poisoned");
        let mut sql = String::from(
            "SELECT id, task_id, agent_a, agent_b, reason, status, created_by,
                    created_at, expires_at, closed_at
             FROM direct_links WHERE 1=1",
        );
        let mut bound: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(aid) = agent_id.map(str::trim).filter(|s| !s.is_empty()) {
            bound.push(aid.to_owned().into());
            let idx = bound.len();
            sql.push_str(&format!(" AND (agent_a = ?{idx} OR agent_b = ?{idx})"));
        }
        if let Some(tid) = task_id.map(str::trim).filter(|s| !s.is_empty()) {
            bound.push(tid.to_owned().into());
            sql.push_str(&format!(" AND task_id = ?{}", bound.len()));
        }
        if !include_closed {
            sql.push_str(" AND status = 'active'");
        }
        bound.push(limit.into());
        sql.push_str(&format!(" ORDER BY created_at DESC LIMIT ?{}", bound.len()));

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let iter = stmt
            .query_map(rusqlite::params_from_iter(bound), row_to_link)
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let now = Utc::now();
        let mut out = Vec::new();
        for r in iter {
            let link = r.map_err(|e| DomainError::Storage(e.to_string()))?;
            if !include_closed && link.expires_at.is_some_and(|exp| exp <= now) {
                continue;
            }
            out.push(link);
        }
        Ok(out)
    }

    pub fn has_active_link(
        &self,
        agent_1: &str,
        agent_2: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        Ok(self.find_active_link(agent_1, agent_2, now)?.is_some())
    }

    pub fn find_active_link(
        &self,
        agent_1: &str,
        agent_2: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<DirectLink>, DomainError> {
        let (agent_a, agent_b) = if agent_1 <= agent_2 {
            (agent_1, agent_2)
        } else {
            (agent_2, agent_1)
        };
        let conn = self.conn.lock().expect("collab sqlite mutex poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, task_id, agent_a, agent_b, reason, status, created_by,
                        created_at, expires_at, closed_at
                 FROM direct_links
                 WHERE status = 'active' AND agent_a = ?1 AND agent_b = ?2
                 ORDER BY created_at DESC",
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![agent_a, agent_b], row_to_link)
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        for r in rows {
            let link = r.map_err(|e| DomainError::Storage(e.to_string()))?;
            let not_expired = link.expires_at.map(|dt| dt > now).unwrap_or(true);
            if not_expired {
                return Ok(Some(link));
            }
        }
        Ok(None)
    }
}

fn row_to_link(row: &rusqlite::Row<'_>) -> rusqlite::Result<DirectLink> {
    let parse_dt = |s: String| {
        DateTime::parse_from_rfc3339(&s)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now())
    };
    let parse_opt_dt = |s: Option<String>| s.map(parse_dt);
    Ok(DirectLink {
        id: row.get(0)?,
        task_id: row.get(1)?,
        agent_a: row.get(2)?,
        agent_b: row.get(3)?,
        reason: row.get(4)?,
        status: DirectLinkStatus::parse(&row.get::<_, String>(5)?),
        created_by: row.get(6)?,
        created_at: parse_dt(row.get(7)?),
        expires_at: parse_opt_dt(row.get(8)?),
        closed_at: parse_opt_dt(row.get(9)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_deduplicates_and_closes_task_direct_links() {
        let store = CollabStore::open_in_memory().unwrap();
        let (link, created) = store
            .open_link(
                "mijia-lead",
                "personal-assistant",
                "task-42",
                "调灯协同",
                Some(60),
                "intelligence-hub",
            )
            .unwrap();
        assert!(created);
        assert_eq!(link.agent_a, "mijia-lead");
        assert_eq!(link.agent_b, "personal-assistant");

        // Reversed pair on same task_id deduplicates cleanly.
        let (dup, created2) = store
            .open_link(
                "personal-assistant",
                "mijia-lead",
                "task-42",
                "dup",
                None,
                "intelligence-hub",
            )
            .unwrap();
        assert!(!created2);
        assert_eq!(dup.id, link.id);
        assert!(store
            .has_active_link("personal-assistant", "mijia-lead", Utc::now())
            .unwrap());

        let closed = store.close_link(None, Some("task-42")).unwrap();
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0].status, DirectLinkStatus::Closed);
        assert!(!store
            .has_active_link("personal-assistant", "mijia-lead", Utc::now())
            .unwrap());
    }
}
