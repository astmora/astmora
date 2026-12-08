use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{
    error::DomainError,
    paths::{atomic_write_json, validate_id, DataPaths},
};

const HUB_TASK_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS hub_tasks (
    id                TEXT PRIMARY KEY,
    kind              TEXT NOT NULL,
    status            TEXT NOT NULL,
    created_by        TEXT NOT NULL,
    target_agent_id   TEXT NOT NULL,
    target_session_id TEXT NOT NULL,
    watermark_seq     INTEGER NOT NULL DEFAULT 0,
    worker_session_id TEXT,
    skill_pack        TEXT,
    payload_json      TEXT NOT NULL DEFAULT '{}',
    result_json       TEXT,
    error             TEXT,
    created_at        TEXT NOT NULL,
    started_at        TEXT,
    finished_at       TEXT,
    updated_at        TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_hub_tasks_status
    ON hub_tasks (status, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_hub_tasks_target
    ON hub_tasks (target_agent_id, target_session_id, kind, status);
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HubTaskKind {
    SessionCompact,
    General,
}

impl HubTaskKind {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "session_compact" | "compact" => Self::SessionCompact,
            _ => Self::General,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SessionCompact => "session_compact",
            Self::General => "general",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HubTaskStatus {
    Pending,
    Running,
    Completed,
    Failed,
}

impl HubTaskStatus {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "running" => Self::Running,
            "completed" | "done" => Self::Completed,
            "failed" => Self::Failed,
            _ => Self::Pending,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    pub const fn is_inflight(self) -> bool {
        matches!(self, Self::Pending | Self::Running)
    }
}

/// First-class Hub background task (e.g. non-blocking session compaction).
/// Stored as hot JSON in `.data/hub/tasks/<id>.json` AND indexed into SQLite `hub_tasks` for fast queries.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HubTask {
    pub id: String,
    pub kind: HubTaskKind,
    pub status: HubTaskStatus,
    /// Origin: `host_threshold`, `hub_patrol`, `manual`, etc.
    pub created_by: String,
    pub target_agent_id: String,
    pub target_session_id: String,
    /// Locked upper-bound `seq` for session compaction (`> watermark_seq` is never touched).
    pub watermark_seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_pack: Option<String>,
    #[serde(default)]
    pub payload: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug)]
pub struct CreateCompactTaskRequest {
    pub created_by: String,
    pub target_agent_id: String,
    pub target_session_id: String,
    pub watermark_seq: i64,
    pub skill_pack: String,
    pub payload: Value,
}

#[derive(Clone, Debug)]
pub enum EnqueueTaskOutcome {
    Created(HubTask),
    AlreadyInflight(HubTask),
}

/// Consecutive-failure circuit breaker state for one compaction target
/// `(target_agent_id, target_session_id)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompactFailureStreak {
    /// Consecutive `failed` `session_compact` tasks counting backwards from the most recent
    /// finished one for this target.
    pub consecutive_failures: i64,
    /// Total number of `failed` tasks ever recorded for this target.
    pub total_failures: i64,
}

#[derive(Clone)]
pub struct HubTaskStore {
    paths: DataPaths,
    conn: Arc<Mutex<Connection>>,
}

impl HubTaskStore {
    pub fn open(paths: DataPaths) -> Result<Self, DomainError> {
        let db_path = paths.db_path();
        if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(db_path)
            .map_err(|e| DomainError::Storage(format!("open hub_tasks sqlite: {e}")))?;
        Self::init(paths, conn)
    }

    pub fn open_in_memory(paths: DataPaths) -> Result<Self, DomainError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| DomainError::Storage(format!("open in-memory hub_tasks sqlite: {e}")))?;
        Self::init(paths, conn)
    }

    pub fn from_shared(
        paths: DataPaths,
        conn: Arc<Mutex<Connection>>,
    ) -> Result<Self, DomainError> {
        {
            let guard = conn.lock().expect("hub_tasks sqlite mutex poisoned");
            guard
                .execute_batch(HUB_TASK_SCHEMA_SQL)
                .map_err(|e| DomainError::Storage(format!("init hub_tasks schema: {e}")))?;
        }
        Ok(Self { paths, conn })
    }

    fn init(paths: DataPaths, conn: Connection) -> Result<Self, DomainError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(|e| DomainError::Storage(format!("pragma hub_tasks sqlite: {e}")))?;
        conn.execute_batch(HUB_TASK_SCHEMA_SQL)
            .map_err(|e| DomainError::Storage(format!("init hub_tasks schema: {e}")))?;
        Ok(Self {
            paths,
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Atomically enqueue a `SessionCompact` task unless one is already `pending` or `running`
    /// for the same `(target_agent_id, target_session_id)`.
    pub fn enqueue_compact(
        &self,
        req: CreateCompactTaskRequest,
    ) -> Result<EnqueueTaskOutcome, DomainError> {
        validate_id(&req.target_agent_id)?;
        validate_id(&req.target_session_id)?;

        let conn = self.conn.lock().expect("hub_tasks sqlite mutex poisoned");
        let existing: Option<HubTask> = conn
            .query_row(
                "SELECT id, kind, status, created_by, target_agent_id, target_session_id,
                        watermark_seq, worker_session_id, skill_pack, payload_json, result_json,
                        error, created_at, started_at, finished_at, updated_at
                 FROM hub_tasks
                 WHERE target_agent_id = ?1
                   AND target_session_id = ?2
                   AND kind = 'session_compact'
                   AND status IN ('pending', 'running')
                 ORDER BY created_at DESC LIMIT 1",
                params![req.target_agent_id, req.target_session_id],
                row_to_task,
            )
            .optional()
            .map_err(|e| DomainError::Storage(e.to_string()))?;

        if let Some(inflight) = existing {
            return Ok(EnqueueTaskOutcome::AlreadyInflight(inflight));
        }

        let now = Utc::now();
        let task = HubTask {
            id: format!("task_{}", &Uuid::new_v4().simple().to_string()[..10]),
            kind: HubTaskKind::SessionCompact,
            status: HubTaskStatus::Pending,
            created_by: req.created_by,
            target_agent_id: req.target_agent_id,
            target_session_id: req.target_session_id,
            watermark_seq: req.watermark_seq,
            worker_session_id: None,
            skill_pack: Some(req.skill_pack),
            payload: req.payload,
            result: None,
            error: None,
            created_at: now,
            started_at: None,
            finished_at: None,
            updated_at: now,
        };

        upsert_task_row(&conn, &task)?;
        atomic_write_json(&self.paths.hub_task_path(&task.id), &task)?;
        Ok(EnqueueTaskOutcome::Created(task))
    }

    pub fn has_inflight_compact(
        &self,
        target_agent_id: &str,
        target_session_id: &str,
    ) -> Result<bool, DomainError> {
        let conn = self.conn.lock().expect("hub_tasks sqlite mutex poisoned");
        let found: Option<String> = conn
            .query_row(
                "SELECT id FROM hub_tasks
                 WHERE target_agent_id = ?1
                   AND target_session_id = ?2
                   AND kind = 'session_compact'
                   AND status IN ('pending', 'running')
                 LIMIT 1",
                params![target_agent_id, target_session_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(found.is_some())
    }

    /// Count the consecutive-failure streak for a compaction target: walk finished
    /// `session_compact` tasks newest-first and keep counting while they are `failed`.
    /// Any older `completed` task breaks the streak (`clear_streak_on_success`).
    /// Still in-flight (`pending`/`running`) tasks are ignored — they are not outcomes yet.
    pub fn compact_failure_streak(
        &self,
        target_agent_id: &str,
        target_session_id: &str,
    ) -> Result<CompactFailureStreak, DomainError> {
        let conn = self.conn.lock().expect("hub_tasks sqlite mutex poisoned");
        let mut consecutive = 0i64;
        let mut total_failures = 0i64;
        let mut streak_broken = false;
        let mut stmt = conn
            .prepare(
                "SELECT status FROM hub_tasks
                 WHERE target_agent_id = ?1
                   AND target_session_id = ?2
                   AND kind = 'session_compact'
                   AND status IN ('completed', 'failed')
                 ORDER BY updated_at DESC, id DESC",
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let iter = stmt
            .query_map(params![target_agent_id, target_session_id], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        for row in iter {
            let status = row.map_err(|e| DomainError::Storage(e.to_string()))?;
            if status == "failed" {
                total_failures += 1;
                if !streak_broken {
                    consecutive += 1;
                }
            } else {
                streak_broken = true;
            }
        }
        Ok(CompactFailureStreak {
            consecutive_failures: consecutive,
            total_failures,
        })
    }

    pub fn mark_running(
        &self,
        task_id: &str,
        worker_session_id: &str,
    ) -> Result<HubTask, DomainError> {
        self.update_task(task_id, |task| {
            let now = Utc::now();
            task.status = HubTaskStatus::Running;
            task.worker_session_id = Some(worker_session_id.to_owned());
            task.started_at = Some(now);
            task.updated_at = now;
        })
    }

    pub fn mark_completed(&self, task_id: &str, result: Value) -> Result<HubTask, DomainError> {
        self.update_task(task_id, |task| {
            let now = Utc::now();
            task.status = HubTaskStatus::Completed;
            task.result = Some(result);
            task.error = None;
            task.finished_at = Some(now);
            task.updated_at = now;
        })
    }

    pub fn mark_failed(
        &self,
        task_id: &str,
        error: impl Into<String>,
    ) -> Result<HubTask, DomainError> {
        let err_msg = error.into();
        self.update_task(task_id, |task| {
            let now = Utc::now();
            task.status = HubTaskStatus::Failed;
            task.error = Some(err_msg);
            task.finished_at = Some(now);
            task.updated_at = now;
        })
    }

    fn update_task<F>(&self, task_id: &str, mutate: F) -> Result<HubTask, DomainError>
    where
        F: FnOnce(&mut HubTask),
    {
        let conn = self.conn.lock().expect("hub_tasks sqlite mutex poisoned");
        let mut task: HubTask = conn
            .query_row(
                "SELECT id, kind, status, created_by, target_agent_id, target_session_id,
                        watermark_seq, worker_session_id, skill_pack, payload_json, result_json,
                        error, created_at, started_at, finished_at, updated_at
                 FROM hub_tasks WHERE id = ?1",
                params![task_id],
                row_to_task,
            )
            .optional()
            .map_err(|e| DomainError::Storage(e.to_string()))?
            .ok_or_else(|| DomainError::Storage(format!("hub task not found: {task_id}")))?;
        mutate(&mut task);
        upsert_task_row(&conn, &task)?;
        atomic_write_json(&self.paths.hub_task_path(&task.id), &task)?;
        Ok(task)
    }

    pub fn get(&self, task_id: &str) -> Result<Option<HubTask>, DomainError> {
        let conn = self.conn.lock().expect("hub_tasks sqlite mutex poisoned");
        conn.query_row(
            "SELECT id, kind, status, created_by, target_agent_id, target_session_id,
                    watermark_seq, worker_session_id, skill_pack, payload_json, result_json,
                    error, created_at, started_at, finished_at, updated_at
             FROM hub_tasks WHERE id = ?1",
            params![task_id],
            row_to_task,
        )
        .optional()
        .map_err(|e| DomainError::Storage(e.to_string()))
    }

    pub fn count_inflight_compacts(&self) -> usize {
        let conn = self.conn.lock().expect("hub_tasks sqlite mutex poisoned");
        conn.query_row(
            "SELECT COUNT(*) FROM hub_tasks
             WHERE kind = 'session_compact' AND status IN ('pending', 'running')",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as usize
    }

    /// Test-only handle to the SQLite connection (backdating timestamps etc. in tests).
    #[cfg(test)]
    pub fn conn_for_tests(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().expect("hub_tasks sqlite mutex poisoned")
    }

    pub fn list(
        &self,
        status: Option<HubTaskStatus>,
        kind: Option<HubTaskKind>,
        target_agent_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<HubTask>, DomainError> {
        let limit = limit.clamp(1, 200) as i64;
        let conn = self.conn.lock().expect("hub_tasks sqlite mutex poisoned");
        let mut sql = String::from(
            "SELECT id, kind, status, created_by, target_agent_id, target_session_id,
                    watermark_seq, worker_session_id, skill_pack, payload_json, result_json,
                    error, created_at, started_at, finished_at, updated_at
             FROM hub_tasks WHERE 1=1",
        );
        let mut bound: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(st) = status {
            bound.push(st.as_str().to_owned().into());
            sql.push_str(&format!(" AND status = ?{}", bound.len()));
        }
        if let Some(k) = kind {
            bound.push(k.as_str().to_owned().into());
            sql.push_str(&format!(" AND kind = ?{}", bound.len()));
        }
        if let Some(aid) = target_agent_id {
            bound.push(aid.to_owned().into());
            sql.push_str(&format!(" AND target_agent_id = ?{}", bound.len()));
        }
        bound.push(limit.into());
        sql.push_str(&format!(" ORDER BY created_at DESC LIMIT ?{}", bound.len()));

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let iter = stmt
            .query_map(rusqlite::params_from_iter(bound), row_to_task)
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for r in iter {
            out.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    /// Recover any `pending` or `running` tasks left behind after a crash/restart by marking them
    /// `failed`, preventing stale in-flight locks from permanently blocking future auto-compaction.
    pub fn recover_inflight_on_startup(&self) -> Result<Vec<HubTask>, DomainError> {
        let mut conn = self.conn.lock().expect("hub_tasks sqlite mutex poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| DomainError::Storage(format!("begin recover_inflight tx: {e}")))?;

        let mut stale = {
            let mut stmt = tx
                .prepare(
                    "SELECT id, kind, status, created_by, target_agent_id, target_session_id,
                            watermark_seq, worker_session_id, skill_pack, payload_json, result_json,
                            error, created_at, started_at, finished_at, updated_at
                     FROM hub_tasks
                     WHERE status IN ('pending', 'running')
                     ORDER BY created_at ASC",
                )
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            let iter = stmt
                .query_map([], row_to_task)
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            let mut rows = Vec::new();
            for r in iter {
                rows.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
            }
            rows
        };

        if stale.is_empty() {
            return Ok(Vec::new());
        }

        let now = Utc::now();
        for task in &mut stale {
            task.status = HubTaskStatus::Failed;
            task.error = Some("interrupted by server restart".to_owned());
            task.finished_at = Some(now);
            task.updated_at = now;
            upsert_task_row(&tx, task)?;
        }

        tx.commit()
            .map_err(|e| DomainError::Storage(format!("commit recover_inflight tx: {e}")))?;

        for task in &stale {
            let _ = atomic_write_json(&self.paths.hub_task_path(&task.id), task);
        }
        Ok(stale)
    }

    /// Mark any in-flight `pending`/`running` `session_compact` tasks for `(agent, session)` as
    /// `failed` (used when rewinding a session so stale background compactions cannot overwrite).
    pub fn cancel_inflight_compact(
        &self,
        target_agent_id: &str,
        target_session_id: &str,
        reason: &str,
    ) -> Result<Vec<HubTask>, DomainError> {
        let mut conn = self.conn.lock().expect("hub_tasks sqlite mutex poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| DomainError::Storage(format!("begin cancel_inflight_compact tx: {e}")))?;
        let mut inflight = {
            let mut stmt = tx
                .prepare(
                    "SELECT id, kind, status, created_by, target_agent_id, target_session_id,
                            watermark_seq, worker_session_id, skill_pack, payload_json, result_json,
                            error, created_at, started_at, finished_at, updated_at
                     FROM hub_tasks
                     WHERE target_agent_id = ?1
                       AND target_session_id = ?2
                       AND kind = 'session_compact'
                       AND status IN ('pending', 'running')",
                )
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            let iter = stmt
                .query_map(params![target_agent_id, target_session_id], row_to_task)
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            let mut rows = Vec::new();
            for r in iter {
                rows.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
            }
            rows
        };
        if inflight.is_empty() {
            return Ok(Vec::new());
        }
        let now = Utc::now();
        for task in &mut inflight {
            task.status = HubTaskStatus::Failed;
            task.error = Some(reason.to_owned());
            task.finished_at = Some(now);
            task.updated_at = now;
            upsert_task_row(&tx, task)?;
        }
        tx.commit()
            .map_err(|e| DomainError::Storage(format!("commit cancel_inflight_compact tx: {e}")))?;
        for task in &inflight {
            let _ = atomic_write_json(&self.paths.hub_task_path(&task.id), task);
        }
        Ok(inflight)
    }
}

fn upsert_task_row(conn: &Connection, task: &HubTask) -> Result<(), DomainError> {
    let result_json = task.result.as_ref().map(|v| v.to_string());
    conn.execute(
        "INSERT INTO hub_tasks (
            id, kind, status, created_by, target_agent_id, target_session_id,
            watermark_seq, worker_session_id, skill_pack, payload_json, result_json,
            error, created_at, started_at, finished_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
         ON CONFLICT(id) DO UPDATE SET
            status = excluded.status,
            worker_session_id = excluded.worker_session_id,
            result_json = excluded.result_json,
            error = excluded.error,
            started_at = excluded.started_at,
            finished_at = excluded.finished_at,
            updated_at = excluded.updated_at",
        params![
            task.id,
            task.kind.as_str(),
            task.status.as_str(),
            task.created_by,
            task.target_agent_id,
            task.target_session_id,
            task.watermark_seq,
            task.worker_session_id,
            task.skill_pack,
            task.payload.to_string(),
            result_json,
            task.error,
            task.created_at.to_rfc3339(),
            task.started_at.map(|t| t.to_rfc3339()),
            task.finished_at.map(|t| t.to_rfc3339()),
            task.updated_at.to_rfc3339(),
        ],
    )
    .map_err(|e| DomainError::Storage(format!("upsert hub_task: {e}")))?;
    Ok(())
}

fn row_to_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<HubTask> {
    let parse_dt = |s: String| {
        DateTime::parse_from_rfc3339(&s)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now())
    };
    let parse_opt_dt = |s: Option<String>| s.map(parse_dt);
    let payload_raw: String = row.get(9)?;
    let result_raw: Option<String> = row.get(10)?;
    Ok(HubTask {
        id: row.get(0)?,
        kind: HubTaskKind::parse(&row.get::<_, String>(1)?),
        status: HubTaskStatus::parse(&row.get::<_, String>(2)?),
        created_by: row.get(3)?,
        target_agent_id: row.get(4)?,
        target_session_id: row.get(5)?,
        watermark_seq: row.get(6)?,
        worker_session_id: row.get(7)?,
        skill_pack: row.get(8)?,
        payload: serde_json::from_str(&payload_raw).unwrap_or_else(|_| json!({})),
        result: result_raw.and_then(|s| serde_json::from_str(&s).ok()),
        error: row.get(11)?,
        created_at: parse_dt(row.get(12)?),
        started_at: parse_opt_dt(row.get(13)?),
        finished_at: parse_opt_dt(row.get(14)?),
        updated_at: parse_dt(row.get(15)?),
    })
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn deduplicates_inflight_compact_tasks_and_tracks_full_lifecycle() {
        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path());
        let store = HubTaskStore::open(paths.clone()).unwrap();

        let first = store
            .enqueue_compact(CreateCompactTaskRequest {
                created_by: "host_threshold".into(),
                target_agent_id: "intelligence-hub".into(),
                target_session_id: "main".into(),
                watermark_seq: 12,
                skill_pack: "session-compact".into(),
                payload: json!({ "usage_ratio": 0.72 }),
            })
            .unwrap();
        let task = match first {
            EnqueueTaskOutcome::Created(t) => t,
            EnqueueTaskOutcome::AlreadyInflight(_) => panic!("expected new task"),
        };
        assert_eq!(task.status, HubTaskStatus::Pending);
        assert!(paths.hub_task_path(&task.id).is_file());

        // Second enqueue while pending deduplicates cleanly.
        let dup = store
            .enqueue_compact(CreateCompactTaskRequest {
                created_by: "hub_patrol".into(),
                target_agent_id: "intelligence-hub".into(),
                target_session_id: "main".into(),
                watermark_seq: 14,
                skill_pack: "session-compact".into(),
                payload: json!({}),
            })
            .unwrap();
        assert!(matches!(dup, EnqueueTaskOutcome::AlreadyInflight(_)));

        let running = store.mark_running(&task.id, "compact-abc123").unwrap();
        assert_eq!(running.status, HubTaskStatus::Running);
        assert_eq!(running.worker_session_id.as_deref(), Some("compact-abc123"));

        let done = store
            .mark_completed(&task.id, json!({ "evicted_count": 3, "folded_count": 5 }))
            .unwrap();
        assert_eq!(done.status, HubTaskStatus::Completed);
        assert!(!store
            .has_inflight_compact("intelligence-hub", "main")
            .unwrap());
    }
}
