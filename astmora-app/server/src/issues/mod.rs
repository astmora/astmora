use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::domain::{open_shared_in_memory, DomainError, SharedSqlite};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkIssue {
    pub id: i64,
    pub kind: String,
    pub status: String,
    pub title: String,
    pub detail: String,
    pub project: String,
    pub source: String,
    pub window_id: String,
    pub handler: String,
    pub note: String,
    pub blocked_by: Option<i64>,
    pub duplicate_of: Option<i64>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkIssueEvent {
    pub id: i64,
    pub issue_id: i64,
    pub actor: String,
    pub verb: String,
    pub from_status: String,
    pub to_status: String,
    pub note: String,
    pub related_id: Option<i64>,
    pub created_at: String,
}

#[derive(Clone, Debug)]
pub struct NewWorkIssue {
    pub kind: String,
    pub title: String,
    pub detail: String,
    pub project: String,
    pub source: String,
    pub window_id: String,
    pub handler: String,
}

#[derive(Clone, Debug, Default)]
pub struct ReviseWorkIssue {
    pub title: Option<String>,
    pub detail: Option<String>,
    pub kind: Option<String>,
    pub status: Option<String>,
    pub project: Option<String>,
    pub handler: Option<String>,
    pub note: Option<String>,
    pub actor: Option<String>,
}

#[derive(Clone)]
pub struct WorkIssueStore {
    db: SharedSqlite,
}

impl WorkIssueStore {
    pub fn from_shared(db: SharedSqlite) -> Result<Self, DomainError> {
        let store = Self { db };
        store.init_schema()?;
        Ok(store)
    }

    pub fn in_memory() -> Result<Self, DomainError> {
        Self::from_shared(open_shared_in_memory()?)
    }

    pub fn shared_db(&self) -> SharedSqlite {
        self.db.clone()
    }

    fn init_schema(&self) -> Result<(), DomainError> {
        let conn = self.db.lock().expect("issues sqlite mutex poisoned");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS work_issues (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL DEFAULT 'bug',
                status TEXT NOT NULL DEFAULT 'open',
                title TEXT NOT NULL,
                detail TEXT NOT NULL DEFAULT '',
                project TEXT NOT NULL DEFAULT '',
                source TEXT NOT NULL DEFAULT 'user',
                window_id TEXT NOT NULL DEFAULT '',
                handler TEXT NOT NULL DEFAULT '',
                note TEXT NOT NULL DEFAULT '',
                blocked_by INTEGER,
                duplicate_of INTEGER,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS work_issue_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                issue_id INTEGER NOT NULL,
                actor TEXT NOT NULL DEFAULT 'user',
                verb TEXT NOT NULL,
                from_status TEXT NOT NULL DEFAULT '',
                to_status TEXT NOT NULL DEFAULT '',
                note TEXT NOT NULL DEFAULT '',
                related_id INTEGER,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_work_issues_updated
                ON work_issues(updated_at DESC);
            CREATE INDEX IF NOT EXISTS idx_work_issue_events_issue
                ON work_issue_events(issue_id, id ASC);",
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn list(
        &self,
        status: Option<&str>,
        kind: Option<&str>,
        limit: usize,
    ) -> Result<Vec<WorkIssue>, DomainError> {
        let status_filter = status.map(str::trim).filter(|s| !s.is_empty());
        let kind_filter = kind.map(str::trim).filter(|s| !s.is_empty());
        let lim = limit.clamp(1, 500) as i64;

        let conn = self.db.lock().expect("issues sqlite mutex poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, kind, status, title, detail, project, source, window_id, handler, note,
                        blocked_by, duplicate_of, created_at, updated_at
                 FROM work_issues
                 WHERE (?1 IS NULL OR status = ?1)
                   AND (?2 IS NULL OR kind = ?2)
                 ORDER BY id DESC
                 LIMIT ?3",
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![status_filter, kind_filter, lim], row_to_issue)
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn create(&self, input: NewWorkIssue) -> Result<WorkIssue, DomainError> {
        let title = input.title.trim();
        if title.is_empty() {
            return Err(DomainError::InvalidInput("title cannot be empty".into()));
        }
        let kind = normalize_kind(&input.kind);
        let source = if input.source.trim().is_empty() {
            "user".to_owned()
        } else {
            input.source.trim().to_owned()
        };
        let now = Utc::now().to_rfc3339();
        let conn = self.db.lock().expect("issues sqlite mutex poisoned");
        conn.execute(
            "INSERT INTO work_issues
             (kind, status, title, detail, project, source, window_id, handler, note, created_at, updated_at)
             VALUES (?1, 'open', ?2, ?3, ?4, ?5, ?6, ?7, '', ?8, ?8)",
            params![
                kind,
                title,
                input.detail.trim(),
                input.project.trim(),
                source,
                input.window_id.trim(),
                input.handler.trim(),
                now
            ],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        let id = conn.last_insert_rowid();
        let _ = conn.execute(
            "INSERT INTO work_issue_events (issue_id, actor, verb, from_status, to_status, note, related_id, created_at)
             VALUES (?1, ?2, 'opened', '', 'open', '', NULL, ?3)",
            params![id, source, now],
        );
        fetch_issue_conn(&conn, id)?.ok_or_else(|| DomainError::Storage("inserted issue missing".into()))
    }

    pub fn get(&self, id: i64) -> Result<Option<(WorkIssue, Vec<WorkIssueEvent>)>, DomainError> {
        let conn = self.db.lock().expect("issues sqlite mutex poisoned");
        let Some(item) = fetch_issue_conn(&conn, id)? else {
            return Ok(None);
        };
        let mut stmt = conn
            .prepare(
                "SELECT id, issue_id, actor, verb, from_status, to_status, note, related_id, created_at
                 FROM work_issue_events
                 WHERE issue_id = ?1
                 ORDER BY id ASC",
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![id], |row| {
                Ok(WorkIssueEvent {
                    id: row.get(0)?,
                    issue_id: row.get(1)?,
                    actor: row.get(2)?,
                    verb: row.get(3)?,
                    from_status: row.get(4)?,
                    to_status: row.get(5)?,
                    note: row.get(6)?,
                    related_id: row.get(7)?,
                    created_at: row.get(8)?,
                })
            })
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut events = Vec::new();
        for ev in rows {
            events.push(ev.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(Some((item, events)))
    }

    pub fn revise(&self, id: i64, patch: ReviseWorkIssue) -> Result<Option<WorkIssue>, DomainError> {
        let conn = self.db.lock().expect("issues sqlite mutex poisoned");
        let Some(existing) = fetch_issue_conn(&conn, id)? else {
            return Ok(None);
        };
        let title = patch
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.title)
            .to_owned();
        let detail = patch
            .detail
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.detail)
            .to_owned();
        let kind = patch
            .kind
            .as_deref()
            .map(normalize_kind)
            .unwrap_or_else(|| existing.kind.clone());
        let status = patch
            .status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.status)
            .to_owned();
        let project = patch
            .project
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.project)
            .to_owned();
        let handler = patch
            .handler
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.handler)
            .to_owned();
        let note = patch
            .note
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.note)
            .to_owned();
        let actor = patch
            .actor
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("user");
        let now = Utc::now().to_rfc3339();

        conn.execute(
            "UPDATE work_issues
             SET kind = ?2, status = ?3, title = ?4, detail = ?5, project = ?6, handler = ?7, note = ?8, updated_at = ?9
             WHERE id = ?1",
            params![id, kind, status, title, detail, project, handler, note, now],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;

        let verb = if status != existing.status {
            status.as_str()
        } else {
            "revised"
        };
        let _ = conn.execute(
            "INSERT INTO work_issue_events (issue_id, actor, verb, from_status, to_status, note, related_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7)",
            params![id, actor, verb, existing.status, status, note, now],
        );

        fetch_issue_conn(&conn, id)
    }

    pub fn relate(
        &self,
        id: i64,
        action: &str,
        related_id: Option<i64>,
        note: Option<&str>,
    ) -> Result<Option<WorkIssue>, DomainError> {
        let conn = self.db.lock().expect("issues sqlite mutex poisoned");
        let Some(existing) = fetch_issue_conn(&conn, id)? else {
            return Ok(None);
        };
        let now = Utc::now().to_rfc3339();
        let clean_note = note.map(str::trim).unwrap_or("");
        let (next_status, next_blocked, next_dup, verb) = match action.trim() {
            "duplicate" => ("duplicate", existing.blocked_by, related_id, "duplicated"),
            "block" => ("blocked", related_id, existing.duplicate_of, "blocked"),
            "unblock" => ("open", None, existing.duplicate_of, "unblocked"),
            "close" | "fixed" => ("fixed", existing.blocked_by, existing.duplicate_of, "fixed"),
            "reopen" => ("open", None, None, "reopened"),
            "comment" => (
                existing.status.as_str(),
                existing.blocked_by,
                existing.duplicate_of,
                "commented",
            ),
            other => {
                return Err(DomainError::InvalidInput(format!(
                    "unsupported issue action: {other}"
                )));
            }
        };

        conn.execute(
            "UPDATE work_issues
             SET status = ?2, blocked_by = ?3, duplicate_of = ?4, note = CASE WHEN ?5 != '' THEN ?5 ELSE note END, updated_at = ?6
             WHERE id = ?1",
            params![id, next_status, next_blocked, next_dup, clean_note, now],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;

        let _ = conn.execute(
            "INSERT INTO work_issue_events (issue_id, actor, verb, from_status, to_status, note, related_id, created_at)
             VALUES (?1, 'user', ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, verb, existing.status, next_status, clean_note, related_id, now],
        );

        fetch_issue_conn(&conn, id)
    }
}

fn normalize_kind(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "optimization" | "improve" | "enhancement" => "optimization".to_owned(),
        "feature" | "task" => "feature".to_owned(),
        _ => "bug".to_owned(),
    }
}

fn row_to_issue(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkIssue> {
    Ok(WorkIssue {
        id: row.get(0)?,
        kind: row.get(1)?,
        status: row.get(2)?,
        title: row.get(3)?,
        detail: row.get(4)?,
        project: row.get(5)?,
        source: row.get(6)?,
        window_id: row.get(7)?,
        handler: row.get(8)?,
        note: row.get(9)?,
        blocked_by: row.get(10)?,
        duplicate_of: row.get(11)?,
        created_at: row.get(12)?,
        updated_at: row.get(13)?,
    })
}

fn fetch_issue_conn(conn: &rusqlite::Connection, id: i64) -> Result<Option<WorkIssue>, DomainError> {
    conn.query_row(
        "SELECT id, kind, status, title, detail, project, source, window_id, handler, note,
                blocked_by, duplicate_of, created_at, updated_at
         FROM work_issues
         WHERE id = ?1",
        params![id],
        row_to_issue,
    )
    .optional()
    .map_err(|e| DomainError::Storage(e.to_string()))
}
