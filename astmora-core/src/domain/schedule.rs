use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use chrono::{DateTime, Duration, NaiveDateTime, TimeZone, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    cron::{default_tz, next_after, normalize_cron, parse_cron},
    error::DomainError,
    paths::validate_id,
};

pub const MAX_ACTIVE_SCHEDULES_PER_AGENT: usize = 32;
pub const MAX_SCHEDULE_CONTENT_CHARS: usize = 2_000;
pub const MAX_DELAY_SECONDS: u64 = 366 * 24 * 60 * 60;

const SCHEDULE_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS schedules (
    id              TEXT PRIMARY KEY,
    agent_id        TEXT NOT NULL,
    target          TEXT NOT NULL,
    kind            TEXT NOT NULL,
    status          TEXT NOT NULL,
    cron            TEXT,
    delay_json      TEXT,
    run_at          TEXT,
    content         TEXT NOT NULL,
    capability      TEXT,
    created_by      TEXT NOT NULL,
    next_fire_at    TEXT NOT NULL,
    next_fire_at_ms INTEGER NOT NULL,
    last_fired_at   TEXT,
    fire_count      INTEGER NOT NULL DEFAULT 0,
    last_error      TEXT,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_schedules_due
    ON schedules (status, next_fire_at_ms ASC);

CREATE INDEX IF NOT EXISTS idx_schedules_agent
    ON schedules (agent_id, status, next_fire_at_ms ASC);
"#;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleTarget {
    /// Deliver wake to the agent's main session (cooperative, never cancels active user turns).
    #[default]
    Main,
    /// Execute silently in an isolated ephemeral `bg-*` background session.
    Background,
}

impl ScheduleTarget {
    pub fn parse(raw: &str) -> Result<Self, DomainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "main" => Ok(Self::Main),
            "background" | "bg" => Ok(Self::Background),
            other => Err(DomainError::InvalidInput(format!(
                "invalid schedule target '{other}' (expected 'main' or 'background')"
            ))),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Background => "background",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleKind {
    Once,
    Cron,
}

impl ScheduleKind {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cron" => Self::Cron,
            _ => Self::Once,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Cron => "cron",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleStatus {
    Active,
    Completed,
    Cancelled,
}

impl ScheduleStatus {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "completed" => Self::Completed,
            "cancelled" | "canceled" => Self::Cancelled,
            _ => Self::Active,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelayUnit {
    #[serde(alias = "sec", alias = "secs", alias = "seconds")]
    Second,
    #[serde(alias = "min", alias = "mins", alias = "minutes")]
    Minute,
    #[serde(alias = "hr", alias = "hrs", alias = "hours")]
    Hour,
    #[serde(alias = "days")]
    Day,
}

impl DelayUnit {
    pub fn parse(raw: &str) -> Result<Self, DomainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "s" | "sec" | "secs" | "second" | "seconds" => Ok(Self::Second),
            "m" | "min" | "mins" | "minute" | "minutes" => Ok(Self::Minute),
            "h" | "hr" | "hrs" | "hour" | "hours" => Ok(Self::Hour),
            "d" | "day" | "days" => Ok(Self::Day),
            other => Err(DomainError::InvalidInput(format!(
                "invalid delay unit '{other}' (expected second|minute|hour|day)"
            ))),
        }
    }

    const fn seconds_per_unit(self) -> u64 {
        match self {
            Self::Second => 1,
            Self::Minute => 60,
            Self::Hour => 3_600,
            Self::Day => 86_400,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleDelay {
    pub amount: u64,
    pub unit: DelayUnit,
}

impl ScheduleDelay {
    pub fn to_seconds(&self) -> Result<u64, DomainError> {
        if self.amount == 0 {
            return Err(DomainError::InvalidInput(
                "delay amount must be at least 1".into(),
            ));
        }
        let secs = self
            .amount
            .checked_mul(self.unit.seconds_per_unit())
            .ok_or_else(|| DomainError::InvalidInput("delay overflow".into()))?;
        if secs > MAX_DELAY_SECONDS {
            return Err(DomainError::InvalidInput(format!(
                "delay exceeds maximum of {MAX_DELAY_SECONDS} seconds (366 days)"
            )));
        }
        Ok(secs)
    }
}

/// First-class persistent wake-up schedule stored in SQLite (`schedules`).
/// Supports autonomous one-shot delays ("in 10 minutes do xxx"), absolute timestamps,
/// and 5-field recurring cron expressions evaluated in Asia/Shanghai (+08:00).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub id: String,
    pub agent_id: String,
    pub target: ScheduleTarget,
    pub kind: ScheduleKind,
    pub status: ScheduleStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay: Option<ScheduleDelay>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_at: Option<DateTime<Utc>>,
    pub content: String,
    /// Optional single capability pack to mount when `target == Background` (1 capability per window).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,
    pub created_by: String,
    pub next_fire_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_fired_at: Option<DateTime<Utc>>,
    pub fire_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug)]
pub struct CreateScheduleRequest {
    pub agent_id: String,
    pub target: ScheduleTarget,
    pub content: String,
    pub capability: Option<String>,
    pub delay: Option<ScheduleDelay>,
    pub run_at: Option<DateTime<Utc>>,
    pub cron: Option<String>,
    pub created_by: String,
}

/// SQLite-backed persistent schedule store with atomic due-claiming.
#[derive(Clone)]
pub struct ScheduleStore {
    conn: Arc<Mutex<Connection>>,
}

impl ScheduleStore {
    pub fn open(path: &Path) -> Result<Self, DomainError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)
            .map_err(|e| DomainError::Storage(format!("open schedules sqlite: {e}")))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, DomainError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| DomainError::Storage(format!("open in-memory schedules sqlite: {e}")))?;
        Self::init(conn)
    }

    pub fn from_shared(conn: Arc<Mutex<Connection>>) -> Result<Self, DomainError> {
        {
            let guard = conn.lock().expect("schedules sqlite mutex poisoned");
            guard
                .execute_batch(SCHEDULE_SCHEMA_SQL)
                .map_err(|e| DomainError::Storage(format!("init schedules schema: {e}")))?;
            let _ = guard.execute("ALTER TABLE schedules ADD COLUMN capability TEXT", []);
        }
        Ok(Self { conn })
    }

    fn init(conn: Connection) -> Result<Self, DomainError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(|e| DomainError::Storage(format!("pragma schedules sqlite: {e}")))?;
        conn.execute_batch(SCHEDULE_SCHEMA_SQL)
            .map_err(|e| DomainError::Storage(format!("init schedules schema: {e}")))?;
        // Forward-compatible migration for existing SQLite databases created before `capability`.
        let _ = conn.execute("ALTER TABLE schedules ADD COLUMN capability TEXT", []);
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn create(&self, req: CreateScheduleRequest) -> Result<Schedule, DomainError> {
        self.create_at(req, Utc::now())
    }

    pub fn create_at(
        &self,
        req: CreateScheduleRequest,
        now: DateTime<Utc>,
    ) -> Result<Schedule, DomainError> {
        validate_id(&req.agent_id)?;

        let content = req.content.trim().to_owned();
        if content.is_empty() {
            return Err(DomainError::InvalidInput(
                "schedule content cannot be empty".into(),
            ));
        }
        if content.chars().count() > MAX_SCHEDULE_CONTENT_CHARS {
            return Err(DomainError::InvalidInput(format!(
                "schedule content exceeds {MAX_SCHEDULE_CONTENT_CHARS} characters"
            )));
        }

        let cron_clean = req
            .cron
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let specified = usize::from(req.delay.is_some())
            + usize::from(req.run_at.is_some())
            + usize::from(cron_clean.is_some());
        if specified != 1 {
            return Err(DomainError::InvalidInput(
                "specify exactly one of `delay`, `run_at`, or `cron`".into(),
            ));
        }

        let (kind, normalized_cron, delay, run_at, next_fire_at) = if let Some(d) = req.delay {
            let secs = d.to_seconds()?;
            let fire = now + Duration::seconds(secs as i64);
            (ScheduleKind::Once, None, Some(d), None, fire)
        } else if let Some(at) = req.run_at {
            if at <= now {
                return Err(DomainError::InvalidInput(format!(
                    "run_at ({}) must be in the future (now is {} / {})",
                    format_local_time(at),
                    format_local_time(now),
                    now.to_rfc3339()
                )));
            }
            (ScheduleKind::Once, None, None, Some(at), at)
        } else {
            let raw_cron = cron_clean.expect("cron checked above");
            let norm = normalize_cron(&raw_cron)?;
            let parsed = parse_cron(&norm)?;
            let fire = next_after(&parsed, now).ok_or_else(|| {
                DomainError::InvalidInput(
                    "cron expression does not match any date within the next 2 years".into(),
                )
            })?;
            (ScheduleKind::Cron, Some(norm), None, None, fire)
        };

        let conn = self.conn.lock().expect("schedules sqlite mutex poisoned");

        let active_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM schedules WHERE agent_id = ?1 AND status = 'active'",
                params![req.agent_id],
                |r| r.get(0),
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        if active_count as usize >= MAX_ACTIVE_SCHEDULES_PER_AGENT {
            return Err(DomainError::InvalidInput(format!(
                "agent '{}' reached maximum of {MAX_ACTIVE_SCHEDULES_PER_AGENT} active schedules",
                req.agent_id
            )));
        }

        let delay_json = delay
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(DomainError::Json)?;
        let run_at_str = run_at.map(|t| t.to_rfc3339());

        let dup_id: Option<String> = conn
            .query_row(
                "SELECT id FROM schedules
                 WHERE agent_id = ?1
                   AND target = ?2
                   AND status = 'active'
                   AND kind = ?3
                   AND content = ?4
                   AND COALESCE(cron, '') = COALESCE(?5, '')
                   AND COALESCE(delay_json, '') = COALESCE(?6, '')
                   AND COALESCE(run_at, '') = COALESCE(?7, '')
                 LIMIT 1",
                params![
                    req.agent_id,
                    req.target.as_str(),
                    kind.as_str(),
                    content,
                    normalized_cron,
                    delay_json,
                    run_at_str,
                ],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        if let Some(existing_id) = dup_id {
            return Err(DomainError::InvalidInput(format!(
                "duplicate active schedule already exists (id: {existing_id})"
            )));
        }

        let created_by = {
            let trimmed = req.created_by.trim();
            if trimmed.is_empty() {
                "agent".to_owned()
            } else {
                trimmed.to_owned()
            }
        };

        let capability = req
            .capability
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let schedule = Schedule {
            id: format!("sched_{}", &Uuid::new_v4().simple().to_string()[..10]),
            agent_id: req.agent_id,
            target: req.target,
            kind,
            status: ScheduleStatus::Active,
            cron: normalized_cron,
            delay,
            run_at,
            content,
            capability,
            created_by,
            next_fire_at,
            last_fired_at: None,
            fire_count: 0,
            last_error: None,
            created_at: now,
            updated_at: now,
        };

        conn.execute(
            "INSERT INTO schedules (
                id, agent_id, target, kind, status, cron, delay_json, run_at,
                content, capability, created_by, next_fire_at, next_fire_at_ms, last_fired_at,
                fire_count, last_error, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            params![
                schedule.id,
                schedule.agent_id,
                schedule.target.as_str(),
                schedule.kind.as_str(),
                schedule.status.as_str(),
                schedule.cron,
                delay_json,
                run_at_str,
                schedule.content,
                schedule.capability,
                schedule.created_by,
                schedule.next_fire_at.to_rfc3339(),
                schedule.next_fire_at.timestamp_millis(),
                schedule.last_fired_at.map(|t| t.to_rfc3339()),
                schedule.fire_count as i64,
                schedule.last_error,
                schedule.created_at.to_rfc3339(),
                schedule.updated_at.to_rfc3339(),
            ],
        )
        .map_err(|e| DomainError::Storage(format!("insert schedule: {e}")))?;

        Ok(schedule)
    }

    pub fn get(&self, id: &str) -> Result<Option<Schedule>, DomainError> {
        let conn = self.conn.lock().expect("schedules sqlite mutex poisoned");
        conn.query_row(
            "SELECT id, agent_id, target, kind, status, cron, delay_json, run_at,
                    content, created_by, next_fire_at, last_fired_at, fire_count,
                    last_error, created_at, updated_at, capability
             FROM schedules WHERE id = ?1",
            params![id],
            row_to_schedule,
        )
        .optional()
        .map_err(|e| DomainError::Storage(e.to_string()))
    }

    pub fn list(
        &self,
        agent_id: Option<&str>,
        include_inactive: bool,
        limit: usize,
    ) -> Result<Vec<Schedule>, DomainError> {
        let limit = limit.clamp(1, 200) as i64;
        let conn = self.conn.lock().expect("schedules sqlite mutex poisoned");
        let mut sql = String::from(
            "SELECT id, agent_id, target, kind, status, cron, delay_json, run_at,
                    content, created_by, next_fire_at, last_fired_at, fire_count,
                    last_error, created_at, updated_at, capability
             FROM schedules WHERE 1=1",
        );
        let mut bound: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(aid) = agent_id.map(str::trim).filter(|s| !s.is_empty()) {
            bound.push(aid.to_owned().into());
            sql.push_str(&format!(" AND agent_id = ?{}", bound.len()));
        }
        if !include_inactive {
            sql.push_str(" AND status = 'active'");
        }
        bound.push(limit.into());
        sql.push_str(&format!(
            " ORDER BY CASE WHEN status = 'active' THEN 0 ELSE 1 END, next_fire_at_ms ASC LIMIT ?{}",
            bound.len()
        ));

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let iter = stmt
            .query_map(rusqlite::params_from_iter(bound), row_to_schedule)
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for row in iter {
            out.push(row.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    /// Cancel an active schedule. If `owner_agent_id` is `Some`, enforces agent ownership.
    pub fn cancel(&self, id: &str, owner_agent_id: Option<&str>) -> Result<Schedule, DomainError> {
        let conn = self.conn.lock().expect("schedules sqlite mutex poisoned");
        let mut sched: Schedule = conn
            .query_row(
                "SELECT id, agent_id, target, kind, status, cron, delay_json, run_at,
                        content, created_by, next_fire_at, last_fired_at, fire_count,
                        last_error, created_at, updated_at, capability
                 FROM schedules WHERE id = ?1",
                params![id],
                row_to_schedule,
            )
            .optional()
            .map_err(|e| DomainError::Storage(e.to_string()))?
            .ok_or_else(|| DomainError::ScheduleNotFound(id.to_owned()))?;

        if let Some(expected) = owner_agent_id {
            if sched.agent_id != expected {
                return Err(DomainError::InvalidInput(format!(
                    "schedule '{id}' does not belong to agent '{expected}'"
                )));
            }
        }

        if sched.status != ScheduleStatus::Cancelled {
            let now = Utc::now();
            sched.status = ScheduleStatus::Cancelled;
            sched.updated_at = now;
            conn.execute(
                "UPDATE schedules SET status = 'cancelled', updated_at = ?2 WHERE id = ?1",
                params![id, now.to_rfc3339()],
            )
            .map_err(|e| DomainError::Storage(format!("cancel schedule: {e}")))?;
        }

        Ok(sched)
    }

    /// Atomically claim all active schedules due at or before `now`.
    /// One-shot schedules are marked `completed` and recurring cron schedules are advanced to
    /// their next future occurrence inside the same SQLite transaction so a wake never double-fires.
    pub fn claim_due(&self, now: DateTime<Utc>) -> Result<Vec<Schedule>, DomainError> {
        let mut conn = self.conn.lock().expect("schedules sqlite mutex poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| DomainError::Storage(format!("begin claim_due tx: {e}")))?;

        let now_ms = now.timestamp_millis();
        let mut due = {
            let mut stmt = tx
                .prepare(
                    "SELECT id, agent_id, target, kind, status, cron, delay_json, run_at,
                            content, created_by, next_fire_at, last_fired_at, fire_count,
                            last_error, created_at, updated_at, capability
                     FROM schedules
                     WHERE status = 'active' AND next_fire_at_ms <= ?1
                     ORDER BY next_fire_at_ms ASC",
                )
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            let iter = stmt
                .query_map(params![now_ms], row_to_schedule)
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            let mut rows = Vec::new();
            for row in iter {
                rows.push(row.map_err(|e| DomainError::Storage(e.to_string()))?);
            }
            rows
        };

        if due.is_empty() {
            return Ok(Vec::new());
        }

        for sched in &mut due {
            sched.last_fired_at = Some(now);
            sched.fire_count = sched.fire_count.saturating_add(1);
            sched.updated_at = now;

            match sched.kind {
                ScheduleKind::Once => {
                    sched.status = ScheduleStatus::Completed;
                    tx.execute(
                        "UPDATE schedules
                         SET status = 'completed',
                             last_fired_at = ?2,
                             fire_count = ?3,
                             updated_at = ?2
                         WHERE id = ?1",
                        params![sched.id, now.to_rfc3339(), sched.fire_count as i64],
                    )
                    .map_err(|e| DomainError::Storage(format!("complete once schedule: {e}")))?;
                }
                ScheduleKind::Cron => {
                    let next_opt = sched
                        .cron
                        .as_deref()
                        .and_then(|c| parse_cron(c).ok())
                        .and_then(|parsed| next_after(&parsed, now));
                    match next_opt {
                        Some(next_at) => {
                            sched.next_fire_at = next_at;
                            tx.execute(
                                "UPDATE schedules
                                 SET next_fire_at = ?2,
                                     next_fire_at_ms = ?3,
                                     last_fired_at = ?4,
                                     fire_count = ?5,
                                     updated_at = ?4
                                 WHERE id = ?1",
                                params![
                                    sched.id,
                                    next_at.to_rfc3339(),
                                    next_at.timestamp_millis(),
                                    now.to_rfc3339(),
                                    sched.fire_count as i64,
                                ],
                            )
                            .map_err(|e| {
                                DomainError::Storage(format!("advance cron schedule: {e}"))
                            })?;
                        }
                        None => {
                            sched.status = ScheduleStatus::Completed;
                            tx.execute(
                                "UPDATE schedules
                                 SET status = 'completed',
                                     last_fired_at = ?2,
                                     fire_count = ?3,
                                     updated_at = ?2
                                 WHERE id = ?1",
                                params![sched.id, now.to_rfc3339(), sched.fire_count as i64],
                            )
                            .map_err(|e| {
                                DomainError::Storage(format!("exhaust cron schedule: {e}"))
                            })?;
                        }
                    }
                }
            }
        }

        tx.commit()
            .map_err(|e| DomainError::Storage(format!("commit claim_due tx: {e}")))?;
        Ok(due)
    }

    pub fn record_outcome(&self, id: &str, error: Option<&str>) -> Result<(), DomainError> {
        let conn = self.conn.lock().expect("schedules sqlite mutex poisoned");
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "UPDATE schedules SET last_error = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, error, now],
        )
        .map_err(|e| DomainError::Storage(format!("update schedule outcome: {e}")))?;
        Ok(())
    }

    pub fn next_due_at(&self) -> Result<Option<DateTime<Utc>>, DomainError> {
        let conn = self.conn.lock().expect("schedules sqlite mutex poisoned");
        let raw: Option<String> = conn
            .query_row(
                "SELECT next_fire_at FROM schedules
                 WHERE status = 'active'
                 ORDER BY next_fire_at_ms ASC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(raw.and_then(|s| {
            DateTime::parse_from_rfc3339(&s)
                .ok()
                .map(|dt| dt.with_timezone(&Utc))
        }))
    }
}

/// Format a UTC timestamp in Asia/Shanghai (+08:00) for clear model & user display.
pub fn format_local_time(dt: DateTime<Utc>) -> String {
    let tz = default_tz();
    dt.with_timezone(&tz)
        .format("%Y-%m-%d %H:%M:%S +08:00")
        .to_string()
}

/// Parse an absolute `run_at` timestamp (RFC3339 or local `YYYY-MM-DD HH:MM[:SS]` in +08:00).
pub fn parse_run_at(raw: &str) -> Result<DateTime<Utc>, DomainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DomainError::InvalidInput("run_at cannot be empty".into()));
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.with_timezone(&Utc));
    }
    let tz = default_tz();
    for fmt in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            if let Some(local) = tz.from_local_datetime(&naive).single() {
                return Ok(local.with_timezone(&Utc));
            }
        }
    }
    Err(DomainError::InvalidInput(format!(
        "invalid run_at '{trimmed}' (expected RFC3339 like '2026-11-25T18:30:00+08:00' or 'YYYY-MM-DD HH:MM')"
    )))
}

fn row_to_schedule(row: &rusqlite::Row<'_>) -> rusqlite::Result<Schedule> {
    let parse_dt = |s: String| {
        DateTime::parse_from_rfc3339(&s)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now())
    };
    let parse_opt_dt = |s: Option<String>| s.map(parse_dt);
    let target_raw: String = row.get(2)?;
    let target = ScheduleTarget::parse(&target_raw).unwrap_or(ScheduleTarget::Main);
    let delay_raw: Option<String> = row.get(6)?;
    let delay = delay_raw.and_then(|s| serde_json::from_str::<ScheduleDelay>(&s).ok());
    Ok(Schedule {
        id: row.get(0)?,
        agent_id: row.get(1)?,
        target,
        kind: ScheduleKind::parse(&row.get::<_, String>(3)?),
        status: ScheduleStatus::parse(&row.get::<_, String>(4)?),
        cron: row.get(5)?,
        delay,
        run_at: parse_opt_dt(row.get(7)?),
        content: row.get(8)?,
        capability: row.get(16)?,
        created_by: row.get(9)?,
        next_fire_at: parse_dt(row.get(10)?),
        last_fired_at: parse_opt_dt(row.get(11)?),
        fire_count: row.get::<_, i64>(12)?.max(0) as u64,
        last_error: row.get(13)?,
        created_at: parse_dt(row.get(14)?),
        updated_at: parse_dt(row.get(15)?),
    })
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    #[test]
    fn creates_claims_and_completes_once_delay_schedule() {
        let store = ScheduleStore::open_in_memory().unwrap();
        let base = Utc.with_ymd_and_hms(2026, 11, 25, 2, 0, 0).unwrap(); // 10:00 +08:00

        let created = store
            .create_at(
                CreateScheduleRequest {
                    agent_id: "intelligence-hub".into(),
                    target: ScheduleTarget::Main,
                    content: "十分钟后检查构建结果".into(),
                    capability: None,
                    delay: Some(ScheduleDelay {
                        amount: 10,
                        unit: DelayUnit::Minute,
                    }),
                    run_at: None,
                    cron: None,
                    created_by: "agent".into(),
                },
                base,
            )
            .unwrap();

        assert_eq!(created.kind, ScheduleKind::Once);
        assert_eq!(created.status, ScheduleStatus::Active);
        assert_eq!(created.next_fire_at, base + Duration::minutes(10));

        // Duplicate active schedule is rejected cleanly.
        let dup = store.create_at(
            CreateScheduleRequest {
                agent_id: "intelligence-hub".into(),
                target: ScheduleTarget::Main,
                content: "十分钟后检查构建结果".into(),
                capability: None,
                delay: Some(ScheduleDelay {
                    amount: 10,
                    unit: DelayUnit::Minute,
                }),
                run_at: None,
                cron: None,
                created_by: "agent".into(),
            },
            base,
        );
        assert!(dup.is_err());

        // Not due before 10 minutes.
        assert!(store
            .claim_due(base + Duration::minutes(9))
            .unwrap()
            .is_empty());

        // Due at 10 minutes; claimed once and marked completed so a second claim yields empty.
        let due = store.claim_due(base + Duration::minutes(10)).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, created.id);
        assert_eq!(due[0].status, ScheduleStatus::Completed);
        assert_eq!(due[0].fire_count, 1);
        assert!(store
            .claim_due(base + Duration::minutes(11))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn cron_advances_in_asia_shanghai_timezone_and_supports_cancel() {
        let store = ScheduleStore::open_in_memory().unwrap();
        // 2026-11-25 08:50 +08:00 == 00:50 UTC (Wednesday)
        let base = Utc.with_ymd_and_hms(2026, 11, 25, 0, 50, 0).unwrap();

        let sched = store
            .create_at(
                CreateScheduleRequest {
                    agent_id: "intelligence-hub".into(),
                    target: ScheduleTarget::Background,
                    content: "工作日早 9 点汇总".into(),
                    capability: Some("research".into()),
                    delay: None,
                    run_at: None,
                    cron: Some("0 9 * * 1-5".into()),
                    created_by: "agent".into(),
                },
                base,
            )
            .unwrap();

        let expected_first = Utc.with_ymd_and_hms(2026, 11, 25, 1, 0, 0).unwrap(); // 09:00 +08
        assert_eq!(sched.next_fire_at, expected_first);

        let claimed = store.claim_due(expected_first).unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].status, ScheduleStatus::Active);
        assert_eq!(claimed[0].fire_count, 1);
        let expected_second = Utc.with_ymd_and_hms(2026, 11, 26, 1, 0, 0).unwrap(); // Thu 09:00 +08
        assert_eq!(claimed[0].next_fire_at, expected_second);

        // Wrong owner cannot cancel.
        assert!(store.cancel(&sched.id, Some("other-agent")).is_err());

        // Owner can cancel cleanly.
        let cancelled = store.cancel(&sched.id, Some("intelligence-hub")).unwrap();
        assert_eq!(cancelled.status, ScheduleStatus::Cancelled);
        assert!(store.claim_due(expected_second).unwrap().is_empty());
    }

    #[test]
    fn parses_local_and_rfc3339_run_at_timestamps() {
        let local = parse_run_at("2026-11-25 18:30").unwrap();
        assert_eq!(
            local,
            Utc.with_ymd_and_hms(2026, 11, 25, 10, 30, 0).unwrap()
        );

        let rfc = parse_run_at("2026-11-25T18:30:00+08:00").unwrap();
        assert_eq!(rfc, local);
    }
}
