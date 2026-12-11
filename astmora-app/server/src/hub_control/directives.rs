use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

#[cfg(test)]
use crate::domain::open_shared_in_memory;
use crate::domain::{DomainError, HubBrainRole, SharedSqlite};

const DIRECTIVES_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS hub_directives (
    id              TEXT PRIMARY KEY,
    target_brain    TEXT NOT NULL,
    title           TEXT NOT NULL,
    goal            TEXT NOT NULL,
    context_json    TEXT NOT NULL DEFAULT '{}',
    priority        INTEGER NOT NULL DEFAULT 50,
    source          TEXT NOT NULL DEFAULT 'main',
    status          TEXT NOT NULL DEFAULT 'queued',
    result_summary  TEXT NOT NULL DEFAULT '',
    artifacts_json  TEXT NOT NULL DEFAULT '[]',
    last_error      TEXT NOT NULL DEFAULT '',
    created_at      TEXT NOT NULL,
    started_at      TEXT,
    finished_at     TEXT,
    updated_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_hub_directives_claim
    ON hub_directives (target_brain, status, priority DESC, created_at ASC);

CREATE INDEX IF NOT EXISTS idx_hub_directives_status
    ON hub_directives (status, updated_at DESC);

CREATE TABLE IF NOT EXISTS hub_main_events (
    id              TEXT PRIMARY KEY,
    kind            TEXT NOT NULL,
    source_brain    TEXT NOT NULL DEFAULT '',
    directive_id    TEXT NOT NULL DEFAULT '',
    title           TEXT NOT NULL,
    summary         TEXT NOT NULL,
    payload_json    TEXT NOT NULL DEFAULT '{}',
    severity        TEXT NOT NULL DEFAULT 'normal',
    status          TEXT NOT NULL DEFAULT 'pending',
    created_at      TEXT NOT NULL,
    digested_at     TEXT
);

CREATE INDEX IF NOT EXISTS idx_hub_main_events_status
    ON hub_main_events (status, created_at ASC);
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectiveStatus {
    Queued,
    Running,
    WaitingDecision,
    Done,
    Failed,
    Cancelled,
}

impl DirectiveStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::WaitingDecision => "waiting_decision",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "queued" => Ok(Self::Queued),
            "running" => Ok(Self::Running),
            "waiting_decision" | "waiting" => Ok(Self::WaitingDecision),
            "done" | "completed" => Ok(Self::Done),
            "failed" | "error" => Ok(Self::Failed),
            "cancelled" | "canceled" => Ok(Self::Cancelled),
            other => Err(format!("unknown directive status `{other}`")),
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }

    pub fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::WaitingDecision)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MainEventKind {
    DirectiveDone,
    DirectiveFailed,
    DecisionNeeded,
    UserBrainChat,
    SystemAlert,
}

impl MainEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DirectiveDone => "directive_done",
            Self::DirectiveFailed => "directive_failed",
            Self::DecisionNeeded => "decision_needed",
            Self::UserBrainChat => "user_brain_chat",
            Self::SystemAlert => "system_alert",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "directive_failed" => Self::DirectiveFailed,
            "decision_needed" => Self::DecisionNeeded,
            "user_brain_chat" => Self::UserBrainChat,
            "system_alert" => Self::SystemAlert,
            _ => Self::DirectiveDone,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MainEventSeverity {
    Normal,
    Urgent,
    Silent,
}

impl MainEventSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Urgent => "urgent",
            Self::Silent => "silent",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "urgent" => Self::Urgent,
            "silent" => Self::Silent,
            _ => Self::Normal,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MainEventStatus {
    Pending,
    Digesting,
    Digested,
    Dismissed,
}

impl MainEventStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Digesting => "digesting",
            Self::Digested => "digested",
            Self::Dismissed => "dismissed",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "digesting" => Self::Digesting,
            "digested" => Self::Digested,
            "dismissed" => Self::Dismissed,
            _ => Self::Pending,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HubDirectiveRecord {
    pub id: String,
    pub target_brain: String,
    pub title: String,
    pub goal: String,
    pub context: Value,
    pub priority: i64,
    pub source: String,
    pub status: DirectiveStatus,
    pub result_summary: String,
    pub artifacts: Vec<String>,
    pub last_error: String,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct CreateDirectiveInput {
    pub target_brain: String,
    pub title: String,
    pub goal: String,
    #[serde(default)]
    pub context: Option<Value>,
    #[serde(default)]
    pub priority: Option<i64>,
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MainEventRecord {
    pub id: String,
    pub kind: MainEventKind,
    pub source_brain: String,
    pub directive_id: String,
    pub title: String,
    pub summary: String,
    pub payload: Value,
    pub severity: MainEventSeverity,
    pub status: MainEventStatus,
    pub created_at: String,
    pub digested_at: Option<String>,
}

#[derive(Clone, Debug)]
pub struct EnqueueMainEventInput {
    pub kind: MainEventKind,
    pub source_brain: String,
    pub directive_id: String,
    pub title: String,
    pub summary: String,
    pub payload: Value,
    pub severity: MainEventSeverity,
}

#[derive(Clone)]
pub struct DirectiveStore {
    db: SharedSqlite,
}

impl DirectiveStore {
    pub fn from_shared(db: SharedSqlite) -> Result<Self, DomainError> {
        {
            let conn = db.lock().map_err(|_| DomainError::Storage("sqlite lock poisoned".into()))?;
            conn.execute_batch(DIRECTIVES_SCHEMA_SQL)
                .map_err(|e| DomainError::Storage(format!("init hub_directives schema: {e}")))?;
        }
        Ok(Self { db })
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self, DomainError> {
        Self::from_shared(open_shared_in_memory()?)
    }

    pub fn enqueue_directive(&self, input: CreateDirectiveInput) -> Result<HubDirectiveRecord, String> {
        let brain = input.target_brain.trim();
        let canonical_brain = HubBrainRole::from_session_id(brain)
            .map(HubBrainRole::session_id)
            .ok_or_else(|| {
                format!(
                    "invalid target_brain `{brain}` (expected `brain-ops`)"
                )
            })?;
        let title = input.title.trim();
        if title.is_empty() {
            return Err("directive title cannot be empty".to_owned());
        }
        let goal = input.goal.trim();
        if goal.is_empty() {
            return Err("directive goal cannot be empty".to_owned());
        }
        let context = input.context.unwrap_or_else(|| json!({}));
        let context_json = serde_json::to_string(&context).unwrap_or_else(|_| "{}".to_owned());
        let priority = input.priority.unwrap_or(50).clamp(0, 100);
        let source = input
            .source
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("main")
            .to_owned();
        let now = Utc::now().to_rfc3339();
        let id = format!("dir_{}", &Uuid::new_v4().simple().to_string()[..12]);

        let conn = self.db.lock().map_err(|_| "sqlite lock poisoned".to_owned())?;
        conn.execute(
            "INSERT INTO hub_directives (
                id, target_brain, title, goal, context_json, priority, source,
                status, result_summary, artifacts_json, last_error,
                created_at, started_at, finished_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'queued', '', '[]', '', ?8, NULL, NULL, ?8)",
            params![id, canonical_brain, title, goal, context_json, priority, source, now],
        )
        .map_err(|e| format!("insert hub directive: {e}"))?;

        get_directive_locked(&conn, &id)?
            .ok_or_else(|| "inserted directive missing".to_owned())
    }

    pub fn claim_next_for_brain(&self, brain_sid: &str) -> Result<Option<HubDirectiveRecord>, String> {
        let Some(role) = HubBrainRole::from_session_id(brain_sid) else {
            return Ok(None);
        };
        let canonical = role.session_id();
        let now = Utc::now().to_rfc3339();
        let conn = self.db.lock().map_err(|_| "sqlite lock poisoned".to_owned())?;
        let next_id: Option<String> = conn
            .query_row(
                "SELECT id FROM hub_directives
                 WHERE target_brain = ?1 AND status = 'queued'
                 ORDER BY priority DESC, created_at ASC
                 LIMIT 1",
                params![canonical],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("select next directive for {canonical}: {e}"))?;
        let Some(id) = next_id else {
            return Ok(None);
        };
        let changed = conn
            .execute(
                "UPDATE hub_directives
                 SET status = 'running', started_at = COALESCE(started_at, ?2), updated_at = ?2
                 WHERE id = ?1 AND status = 'queued'",
                params![id, now],
            )
            .map_err(|e| format!("claim directive {id}: {e}"))?;
        if changed == 0 {
            return Ok(None);
        }
        get_directive_locked(&conn, &id)
    }

    pub fn get_directive(&self, id: &str) -> Result<Option<HubDirectiveRecord>, String> {
        let conn = self.db.lock().map_err(|_| "sqlite lock poisoned".to_owned())?;
        get_directive_locked(&conn, id.trim())
    }

    pub fn list_directives(
        &self,
        target_brain: Option<&str>,
        status: Option<&str>,
        limit: usize,
    ) -> Result<Vec<HubDirectiveRecord>, String> {
        let brain = target_brain
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|b| {
                HubBrainRole::from_session_id(b)
                    .map(HubBrainRole::session_id)
                    .unwrap_or(b)
                    .to_owned()
            });
        let st = status
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(DirectiveStatus::parse)
            .transpose()?
            .map(|s| s.as_str().to_owned());
        let lim = limit.clamp(1, 200) as i64;
        let conn = self.db.lock().map_err(|_| "sqlite lock poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT id, target_brain, title, goal, context_json, priority, source,
                        status, result_summary, artifacts_json, last_error,
                        created_at, started_at, finished_at, updated_at
                 FROM hub_directives
                 WHERE (?1 IS NULL OR target_brain = ?1)
                   AND (?2 IS NULL OR status = ?2)
                 ORDER BY updated_at DESC, created_at DESC
                 LIMIT ?3",
            )
            .map_err(|e| format!("prepare list_directives: {e}"))?;
        let rows = stmt
            .query_map(params![brain, st, lim], row_to_directive)
            .map_err(|e| format!("query list_directives: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("decode directive row: {e}"))?);
        }
        Ok(out)
    }

    pub fn list_active_directives(&self) -> Result<Vec<HubDirectiveRecord>, String> {
        let conn = self.db.lock().map_err(|_| "sqlite lock poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT id, target_brain, title, goal, context_json, priority, source,
                        status, result_summary, artifacts_json, last_error,
                        created_at, started_at, finished_at, updated_at
                 FROM hub_directives
                 WHERE status IN ('queued', 'running', 'waiting_decision')
                 ORDER BY CASE status WHEN 'running' THEN 0 WHEN 'waiting_decision' THEN 1 ELSE 2 END,
                          priority DESC, created_at ASC",
            )
            .map_err(|e| format!("prepare list_active_directives: {e}"))?;
        let rows = stmt
            .query_map([], row_to_directive)
            .map_err(|e| format!("query list_active_directives: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("decode active directive row: {e}"))?);
        }
        Ok(out)
    }

    pub fn count_queued_for_brain(&self, brain_sid: &str) -> usize {
        let Some(role) = HubBrainRole::from_session_id(brain_sid) else {
            return 0;
        };
        let Ok(conn) = self.db.lock() else {
            return 0;
        };
        conn.query_row(
            "SELECT COUNT(*) FROM hub_directives WHERE target_brain = ?1 AND status = 'queued'",
            params![role.session_id()],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as usize
    }

    pub fn mark_directive_reported(
        &self,
        id: &str,
        status: DirectiveStatus,
        summary: &str,
        artifacts: Vec<String>,
        last_error: Option<&str>,
    ) -> Result<HubDirectiveRecord, String> {
        let id = id.trim();
        let conn = self.db.lock().map_err(|_| "sqlite lock poisoned".to_owned())?;
        let existing = get_directive_locked(&conn, id)?
            .ok_or_else(|| format!("directive not found: {id}"))?;
        if existing.status.is_terminal() {
            return Ok(existing);
        }
        let now = Utc::now().to_rfc3339();
        let artifacts_json = serde_json::to_string(&artifacts).unwrap_or_else(|_| "[]".to_owned());
        let err_str = last_error.map(str::trim).unwrap_or("");
        let finished_at = if status.is_terminal() {
            Some(now.clone())
        } else {
            None
        };
        conn.execute(
            "UPDATE hub_directives
             SET status = ?2,
                 result_summary = ?3,
                 artifacts_json = ?4,
                 last_error = ?5,
                 finished_at = COALESCE(?6, finished_at),
                 updated_at = ?7
             WHERE id = ?1",
            params![
                id,
                status.as_str(),
                summary.trim(),
                artifacts_json,
                err_str,
                finished_at,
                now
            ],
        )
        .map_err(|e| format!("update reported directive {id}: {e}"))?;
        get_directive_locked(&conn, id)?
            .ok_or_else(|| format!("directive missing after report: {id}"))
    }

    pub fn cancel_directive(&self, id: &str, reason: &str) -> Result<HubDirectiveRecord, String> {
        let id = id.trim();
        let conn = self.db.lock().map_err(|_| "sqlite lock poisoned".to_owned())?;
        let existing = get_directive_locked(&conn, id)?
            .ok_or_else(|| format!("directive not found: {id}"))?;
        if existing.status.is_terminal() {
            return Ok(existing);
        }
        let now = Utc::now().to_rfc3339();
        let why = if reason.trim().is_empty() {
            "cancelled by user"
        } else {
            reason.trim()
        };
        conn.execute(
            "UPDATE hub_directives
             SET status = 'cancelled', last_error = ?2, finished_at = ?3, updated_at = ?3
             WHERE id = ?1 AND status IN ('queued', 'running', 'waiting_decision')",
            params![id, why, now],
        )
        .map_err(|e| format!("cancel directive {id}: {e}"))?;
        get_directive_locked(&conn, id)?
            .ok_or_else(|| format!("directive missing after cancel: {id}"))
    }

    pub fn cancel_active_for_brain(
        &self,
        brain_sid: &str,
        reason: &str,
    ) -> Result<Vec<HubDirectiveRecord>, String> {
        let canonical = HubBrainRole::from_session_id(brain_sid)
            .map(HubBrainRole::session_id)
            .ok_or_else(|| format!("invalid hub brain session id `{brain_sid}`"))?;
        let conn = self.db.lock().map_err(|_| "sqlite lock poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT id FROM hub_directives
                 WHERE target_brain = ?1 AND status IN ('queued', 'running', 'waiting_decision')
                 ORDER BY updated_at DESC",
            )
            .map_err(|e| format!("list active for brain {canonical}: {e}"))?;
        let ids: Vec<String> = stmt
            .query_map(params![canonical], |row| row.get::<_, String>(0))
            .map_err(|e| format!("query active for brain {canonical}: {e}"))?
            .flatten()
            .collect();
        drop(stmt);
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let now = Utc::now().to_rfc3339();
        let why = if reason.trim().is_empty() {
            "stopped by user"
        } else {
            reason.trim()
        };
        conn.execute(
            "UPDATE hub_directives
             SET status = 'cancelled', last_error = ?2, finished_at = ?3, updated_at = ?3
             WHERE target_brain = ?1 AND status IN ('queued', 'running', 'waiting_decision')",
            params![canonical, why, now],
        )
        .map_err(|e| format!("cancel active for brain {canonical}: {e}"))?;
        let mut cancelled = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(rec) = get_directive_locked(&conn, &id)? {
                cancelled.push(rec);
            }
        }
        Ok(cancelled)
    }

    pub fn recover_interrupted_on_startup(&self) -> Result<usize, String> {
        let now = Utc::now().to_rfc3339();
        let conn = self.db.lock().map_err(|_| "sqlite lock poisoned".to_owned())?;
        let updated = conn
            .execute(
                "UPDATE hub_directives
                 SET status = 'failed',
                     last_error = 'interrupted_on_restart',
                     finished_at = ?1,
                     updated_at = ?1
                 WHERE status = 'running'",
                params![now],
            )
            .map_err(|e| format!("recover running directives: {e}"))?;
        Ok(updated)
    }

    pub fn enqueue_main_event(
        &self,
        input: EnqueueMainEventInput,
    ) -> Result<MainEventRecord, String> {
        let now = Utc::now().to_rfc3339();
        let id = format!("evt_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let payload_json =
            serde_json::to_string(&input.payload).unwrap_or_else(|_| "{}".to_owned());
        let conn = self.db.lock().map_err(|_| "sqlite lock poisoned".to_owned())?;
        conn.execute(
            "INSERT INTO hub_main_events (
                id, kind, source_brain, directive_id, title, summary,
                payload_json, severity, status, created_at, digested_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', ?9, NULL)",
            params![
                id,
                input.kind.as_str(),
                input.source_brain.trim(),
                input.directive_id.trim(),
                input.title.trim(),
                input.summary.trim(),
                payload_json,
                input.severity.as_str(),
                now
            ],
        )
        .map_err(|e| format!("insert hub_main_event: {e}"))?;
        get_main_event_locked(&conn, &id)?
            .ok_or_else(|| "inserted main event missing".to_owned())
    }

    pub fn list_main_events(
        &self,
        status: Option<&str>,
        include_silent: bool,
        limit: usize,
    ) -> Result<Vec<MainEventRecord>, String> {
        let st = status
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| MainEventStatus::parse(s).as_str().to_owned());
        let lim = limit.clamp(1, 200) as i64;
        let conn = self.db.lock().map_err(|_| "sqlite lock poisoned".to_owned())?;
        let mut stmt = conn
            .prepare(
                "SELECT id, kind, source_brain, directive_id, title, summary,
                        payload_json, severity, status, created_at, digested_at
                 FROM hub_main_events
                 WHERE (?1 IS NULL OR status = ?1)
                   AND (?2 = 1 OR severity != 'silent')
                 ORDER BY created_at DESC
                 LIMIT ?3",
            )
            .map_err(|e| format!("prepare list_main_events: {e}"))?;
        let rows = stmt
            .query_map(params![st, i64::from(include_silent), lim], row_to_main_event)
            .map_err(|e| format!("query list_main_events: {e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("decode main event row: {e}"))?);
        }
        Ok(out)
    }

    pub fn count_pending_main_events(&self) -> usize {
        let Ok(conn) = self.db.lock() else {
            return 0;
        };
        conn.query_row(
            "SELECT COUNT(*) FROM hub_main_events WHERE status = 'pending' AND severity != 'silent'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as usize
    }

    pub fn pending_digest_stats(
        &self,
    ) -> Result<(usize, bool, Option<DateTime<Utc>>, Option<DateTime<Utc>>), String> {
        let conn = self.db.lock().map_err(|_| "sqlite lock poisoned".to_owned())?;
        let (count, urgent_hits, oldest_raw, newest_raw): (
            i64,
            i64,
            Option<String>,
            Option<String>,
        ) = conn
            .query_row(
                "SELECT COUNT(*),
                        COALESCE(SUM(CASE WHEN severity = 'urgent' THEN 1 ELSE 0 END), 0),
                        MIN(created_at),
                        MAX(created_at)
                 FROM hub_main_events
                 WHERE status = 'pending' AND severity != 'silent'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .map_err(|e| format!("query pending_digest_stats: {e}"))?;
        let parse_dt = |raw: Option<String>| {
            raw.and_then(|s| {
                DateTime::parse_from_rfc3339(&s)
                    .ok()
                    .map(|d| d.with_timezone(&Utc))
            })
        };
        Ok((
            count.max(0) as usize,
            urgent_hits > 0,
            parse_dt(oldest_raw),
            parse_dt(newest_raw),
        ))
    }

    /// Atomically claim up to `limit` pending non-silent events (moving them to `digesting`)
    /// and sweep pending `silent` events (marking them `digested` and returning them as passive notes).
    pub fn claim_pending_main_events_for_digest(
        &self,
        limit: usize,
    ) -> Result<(Vec<MainEventRecord>, Vec<MainEventRecord>), String> {
        let lim = limit.clamp(1, 50) as i64;
        let now = Utc::now().to_rfc3339();
        let conn = self.db.lock().map_err(|_| "sqlite lock poisoned".to_owned())?;

        // 1. Collect and immediately resolve pending `silent` context notes so they don't accumulate.
        let mut silent_stmt = conn
            .prepare(
                "SELECT id, kind, source_brain, directive_id, title, summary,
                        payload_json, severity, status, created_at, digested_at
                 FROM hub_main_events
                 WHERE status = 'pending' AND severity = 'silent'
                 ORDER BY created_at ASC
                 LIMIT ?1",
            )
            .map_err(|e| format!("prepare silent events: {e}"))?;
        let silent_notes: Vec<MainEventRecord> = silent_stmt
            .query_map(params![lim], row_to_main_event)
            .map_err(|e| format!("query silent events: {e}"))?
            .filter_map(Result::ok)
            .collect();
        drop(silent_stmt);
        for note in &silent_notes {
            let _ = conn.execute(
                "UPDATE hub_main_events SET status = 'digested', digested_at = ?2 WHERE id = ?1 AND status = 'pending'",
                params![note.id, now],
            );
        }

        // 2. Claim up to `limit` non-silent pending events into `digesting`.
        let mut pending_stmt = conn
            .prepare(
                "SELECT id, kind, source_brain, directive_id, title, summary,
                        payload_json, severity, status, created_at, digested_at
                 FROM hub_main_events
                 WHERE status = 'pending' AND severity != 'silent'
                 ORDER BY CASE severity WHEN 'urgent' THEN 0 ELSE 1 END, created_at ASC
                 LIMIT ?1",
            )
            .map_err(|e| format!("prepare claim pending main events: {e}"))?;
        let mut claimed: Vec<MainEventRecord> = pending_stmt
            .query_map(params![lim], row_to_main_event)
            .map_err(|e| format!("query pending main events: {e}"))?
            .filter_map(Result::ok)
            .collect();
        drop(pending_stmt);

        for ev in &mut claimed {
            conn.execute(
                "UPDATE hub_main_events SET status = 'digesting' WHERE id = ?1 AND status = 'pending'",
                params![ev.id],
            )
            .map_err(|e| format!("claim main event {}: {e}", ev.id))?;
            ev.status = MainEventStatus::Digesting;
        }
        Ok((claimed, silent_notes))
    }

    pub fn mark_main_events_digested(&self, ids: &[String]) -> Result<(), String> {
        if ids.is_empty() {
            return Ok(());
        }
        let now = Utc::now().to_rfc3339();
        let conn = self.db.lock().map_err(|_| "sqlite lock poisoned".to_owned())?;
        for id in ids {
            conn.execute(
                "UPDATE hub_main_events SET status = 'digested', digested_at = ?2 WHERE id = ?1",
                params![id, now],
            )
            .map_err(|e| format!("mark digested {id}: {e}"))?;
        }
        Ok(())
    }

    pub fn requeue_digesting_main_events(&self, ids: &[String]) -> Result<(), String> {
        if ids.is_empty() {
            return Ok(());
        }
        let conn = self.db.lock().map_err(|_| "sqlite lock poisoned".to_owned())?;
        for id in ids {
            conn.execute(
                "UPDATE hub_main_events SET status = 'pending' WHERE id = ?1 AND status = 'digesting'",
                params![id],
            )
            .map_err(|e| format!("requeue main event {id}: {e}"))?;
        }
        Ok(())
    }

    pub fn dismiss_main_events(&self, ids: &[String]) -> Result<(), String> {
        if ids.is_empty() {
            return Ok(());
        }
        let conn = self.db.lock().map_err(|_| "sqlite lock poisoned".to_owned())?;
        for id in ids {
            conn.execute(
                "UPDATE hub_main_events SET status = 'dismissed' WHERE id = ?1",
                params![id],
            )
            .map_err(|e| format!("dismiss main event {id}: {e}"))?;
        }
        Ok(())
    }

    pub fn recover_digesting_events_on_startup(&self) -> Result<usize, String> {
        let conn = self.db.lock().map_err(|_| "sqlite lock poisoned".to_owned())?;
        let recovered = conn
            .execute(
                "UPDATE hub_main_events SET status = 'pending' WHERE status = 'digesting'",
                [],
            )
            .map_err(|e| format!("recover digesting events: {e}"))?;
        Ok(recovered)
    }
}

fn row_to_directive(row: &rusqlite::Row<'_>) -> rusqlite::Result<HubDirectiveRecord> {
    let ctx_raw: String = row.get(4)?;
    let st_raw: String = row.get(7)?;
    let art_raw: String = row.get(9)?;
    Ok(HubDirectiveRecord {
        id: row.get(0)?,
        target_brain: row.get(1)?,
        title: row.get(2)?,
        goal: row.get(3)?,
        context: serde_json::from_str(&ctx_raw).unwrap_or_else(|_| json!({})),
        priority: row.get(5)?,
        source: row.get(6)?,
        status: DirectiveStatus::parse(&st_raw).unwrap_or(DirectiveStatus::Queued),
        result_summary: row.get(8)?,
        artifacts: serde_json::from_str(&art_raw).unwrap_or_default(),
        last_error: row.get(10)?,
        created_at: row.get(11)?,
        started_at: row.get(12)?,
        finished_at: row.get(13)?,
        updated_at: row.get(14)?,
    })
}

fn row_to_main_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<MainEventRecord> {
    let kind_raw: String = row.get(1)?;
    let payload_raw: String = row.get(6)?;
    let sev_raw: String = row.get(7)?;
    let st_raw: String = row.get(8)?;
    Ok(MainEventRecord {
        id: row.get(0)?,
        kind: MainEventKind::parse(&kind_raw),
        source_brain: row.get(2)?,
        directive_id: row.get(3)?,
        title: row.get(4)?,
        summary: row.get(5)?,
        payload: serde_json::from_str(&payload_raw).unwrap_or_else(|_| json!({})),
        severity: MainEventSeverity::parse(&sev_raw),
        status: MainEventStatus::parse(&st_raw),
        created_at: row.get(9)?,
        digested_at: row.get(10)?,
    })
}

fn get_directive_locked(
    conn: &Connection,
    id: &str,
) -> Result<Option<HubDirectiveRecord>, String> {
    conn.query_row(
        "SELECT id, target_brain, title, goal, context_json, priority, source,
                status, result_summary, artifacts_json, last_error,
                created_at, started_at, finished_at, updated_at
         FROM hub_directives WHERE id = ?1",
        params![id],
        row_to_directive,
    )
    .optional()
    .map_err(|e| format!("query directive {id}: {e}"))
}

fn get_main_event_locked(
    conn: &Connection,
    id: &str,
) -> Result<Option<MainEventRecord>, String> {
    conn.query_row(
        "SELECT id, kind, source_brain, directive_id, title, summary,
                payload_json, severity, status, created_at, digested_at
         FROM hub_main_events WHERE id = ?1",
        params![id],
        row_to_main_event,
    )
    .optional()
    .map_err(|e| format!("query main event {id}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::BRAIN_OPS_SESSION_ID;

    #[test]
    fn directive_enqueue_priority_claim_report_and_restart_recovery() {
        let store = DirectiveStore::open_in_memory().unwrap();
        let err = store
            .enqueue_directive(CreateDirectiveInput {
                target_brain: "mind-tactical".into(),
                title: "legacy".into(),
                goal: "should fail".into(),
                ..Default::default()
            })
            .unwrap_err();
        assert!(err.contains("invalid target_brain"));

        let low = store
            .enqueue_directive(CreateDirectiveInput {
                target_brain: BRAIN_OPS_SESSION_ID.into(),
                title: "low priority".into(),
                goal: "search docs".into(),
                priority: Some(20),
                ..Default::default()
            })
            .unwrap();
        let high = store
            .enqueue_directive(CreateDirectiveInput {
                target_brain: BRAIN_OPS_SESSION_ID.into(),
                title: "high priority".into(),
                goal: "urgent audit".into(),
                priority: Some(90),
                ..Default::default()
            })
            .unwrap();

        assert_eq!(store.count_queued_for_brain(BRAIN_OPS_SESSION_ID), 2);
        let claimed1 = store
            .claim_next_for_brain(BRAIN_OPS_SESSION_ID)
            .unwrap()
            .unwrap();
        assert_eq!(claimed1.id, high.id);
        assert_eq!(claimed1.status, DirectiveStatus::Running);
        assert_eq!(store.count_queued_for_brain(BRAIN_OPS_SESSION_ID), 1);

        let reported = store
            .mark_directive_reported(
                &high.id,
                DirectiveStatus::Done,
                "audit ok",
                vec!["REPORT.md".into()],
                None,
            )
            .unwrap();
        assert_eq!(reported.status, DirectiveStatus::Done);
        assert_eq!(reported.artifacts, vec!["REPORT.md"]);
        // Idempotent second report leavesDone intact.
        let idempotent = store
            .mark_directive_reported(
                &high.id,
                DirectiveStatus::Failed,
                "ignored",
                vec![],
                Some("err"),
            )
            .unwrap();
        assert_eq!(idempotent.status, DirectiveStatus::Done);

        // Claim second directive and test startup restart recovery.
        let claimed2 = store
            .claim_next_for_brain(BRAIN_OPS_SESSION_ID)
            .unwrap()
            .unwrap();
        assert_eq!(claimed2.id, low.id);
        assert_eq!(store.recover_interrupted_on_startup().unwrap(), 1);
        let recovered = store.get_directive(&low.id).unwrap().unwrap();
        assert_eq!(recovered.status, DirectiveStatus::Failed);
        assert_eq!(recovered.last_error, "interrupted_on_restart");
    }

    #[test]
    fn main_event_inbox_coalescing_claim_requeue_digest_and_silent_sweep() {
        let store = DirectiveStore::open_in_memory().unwrap();
        let silent = store
            .enqueue_main_event(EnqueueMainEventInput {
                kind: MainEventKind::UserBrainChat,
                source_brain: BRAIN_OPS_SESSION_ID.into(),
                directive_id: String::new(),
                title: "direct chat".into(),
                summary: "user asked ops brain directly".into(),
                payload: json!({}),
                severity: MainEventSeverity::Silent,
            })
            .unwrap();
        assert_eq!(store.count_pending_main_events(), 0);

        let normal = store
            .enqueue_main_event(EnqueueMainEventInput {
                kind: MainEventKind::DirectiveDone,
                source_brain: BRAIN_OPS_SESSION_ID.into(),
                directive_id: "dir_1".into(),
                title: "ops check finished".into(),
                summary: "found 3 files".into(),
                payload: json!({"count": 3}),
                severity: MainEventSeverity::Normal,
            })
            .unwrap();
        let urgent = store
            .enqueue_main_event(EnqueueMainEventInput {
                kind: MainEventKind::DecisionNeeded,
                source_brain: BRAIN_OPS_SESSION_ID.into(),
                directive_id: "dir_2".into(),
                title: "need approval".into(),
                summary: "deploy script asks approval".into(),
                payload: json!({}),
                severity: MainEventSeverity::Urgent,
            })
            .unwrap();

        let (cnt, has_urgent, oldest, newest) = store.pending_digest_stats().unwrap();
        assert_eq!(cnt, 2);
        assert!(has_urgent);
        assert!(oldest.is_some() && newest.is_some());

        let (claimed, silent_notes) = store.claim_pending_main_events_for_digest(10).unwrap();
        assert_eq!(silent_notes.len(), 1);
        assert_eq!(silent_notes[0].id, silent.id);
        assert_eq!(claimed.len(), 2);
        // Urgent precedes normal
        assert_eq!(claimed[0].id, urgent.id);
        assert_eq!(claimed[1].id, normal.id);

        let ids: Vec<String> = claimed.iter().map(|e| e.id.clone()).collect();
        store.requeue_digesting_main_events(&ids).unwrap();
        assert_eq!(store.count_pending_main_events(), 2);

        let (reclaimed, silent_after) = store.claim_pending_main_events_for_digest(10).unwrap();
        assert!(silent_after.is_empty());
        let ids2: Vec<String> = reclaimed.iter().map(|e| e.id.clone()).collect();
        store.mark_main_events_digested(&ids2).unwrap();
        assert_eq!(store.count_pending_main_events(), 0);
    }
}
