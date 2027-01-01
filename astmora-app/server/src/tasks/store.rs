//! SQLite persistence, deterministic status aggregation, audit trail, retrospectives,
//! and one-shot legacy migration (`feedback_triage_records`, `evolution_proposals`,
//! and cleanup of retired `lgrp_feedback_triage`) for Astmora's unified Task Center.

use std::collections::{HashMap, HashSet};

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use astmora_core::domain::{SharedSqlite, HUB_AGENT_ID};

use crate::local_groups::BUILTIN_FEEDBACK_GROUP_ID;

pub const TASK_CENTER_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS work_task_counters (
    name  TEXT PRIMARY KEY,
    value INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS work_tasks (
    id                  TEXT PRIMARY KEY,
    code                TEXT NOT NULL,
    kind                TEXT NOT NULL DEFAULT 'delivery',
    source              TEXT NOT NULL DEFAULT 'chat',
    title               TEXT NOT NULL,
    goal                TEXT NOT NULL DEFAULT '',
    acceptance_criteria TEXT NOT NULL DEFAULT '',
    status              TEXT NOT NULL DEFAULT 'queued',
    priority            TEXT NOT NULL DEFAULT 'p2',
    risk_level          TEXT NOT NULL DEFAULT 'low',
    approval_state      TEXT NOT NULL DEFAULT 'not_required',
    owner_agent_id      TEXT NOT NULL DEFAULT 'intelligence-hub',
    origin_agent_id     TEXT NOT NULL DEFAULT '',
    origin_session_id   TEXT NOT NULL DEFAULT '',
    work_dir            TEXT NOT NULL DEFAULT '',
    parent_task_id      TEXT,
    parent_step_id      TEXT,
    blocks_parent       INTEGER NOT NULL DEFAULT 0,
    fingerprint         TEXT NOT NULL DEFAULT '',
    hit_count           INTEGER NOT NULL DEFAULT 1,
    supersedes_gene_id  TEXT,
    legacy_ref          TEXT,
    summary             TEXT NOT NULL DEFAULT '',
    metadata_json       TEXT NOT NULL DEFAULT '{}',
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL,
    completed_at        TEXT
);

CREATE INDEX IF NOT EXISTS idx_work_tasks_status_updated
    ON work_tasks (status, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_work_tasks_parent
    ON work_tasks (parent_task_id, created_at ASC);

CREATE INDEX IF NOT EXISTS idx_work_tasks_origin_session
    ON work_tasks (origin_agent_id, origin_session_id, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_work_tasks_fingerprint
    ON work_tasks (fingerprint, status, updated_at DESC);

CREATE UNIQUE INDEX IF NOT EXISTS idx_work_tasks_legacy_ref
    ON work_tasks (legacy_ref)
    WHERE legacy_ref IS NOT NULL AND legacy_ref != '';

CREATE TABLE IF NOT EXISTS work_task_steps (
    id                   TEXT PRIMARY KEY,
    task_id              TEXT NOT NULL,
    seq                  INTEGER NOT NULL DEFAULT 1,
    title                TEXT NOT NULL,
    detail               TEXT NOT NULL DEFAULT '',
    executor_kind        TEXT NOT NULL DEFAULT 'current_window',
    target_agent_id      TEXT NOT NULL DEFAULT '',
    executor_role        TEXT NOT NULL DEFAULT 'general',
    use_worktree         INTEGER NOT NULL DEFAULT 0,
    depends_on_json      TEXT NOT NULL DEFAULT '[]',
    status               TEXT NOT NULL DEFAULT 'pending',
    bound_session_id     TEXT,
    bound_directive_id   TEXT,
    bound_job_id         TEXT,
    bound_worktree_id    TEXT,
    child_task_id        TEXT,
    output_summary       TEXT NOT NULL DEFAULT '',
    verification_summary TEXT NOT NULL DEFAULT '',
    error_message        TEXT NOT NULL DEFAULT '',
    started_at           TEXT,
    finished_at          TEXT,
    created_at           TEXT NOT NULL,
    updated_at           TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_work_task_steps_task_seq
    ON work_task_steps (task_id, seq ASC);

CREATE INDEX IF NOT EXISTS idx_work_task_steps_session
    ON work_task_steps (bound_session_id)
    WHERE bound_session_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_work_task_steps_directive
    ON work_task_steps (bound_directive_id)
    WHERE bound_directive_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_work_task_steps_job
    ON work_task_steps (bound_job_id)
    WHERE bound_job_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_work_task_steps_worktree
    ON work_task_steps (bound_worktree_id)
    WHERE bound_worktree_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS work_task_events (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id      TEXT NOT NULL,
    step_id      TEXT,
    event_type   TEXT NOT NULL,
    actor_kind   TEXT NOT NULL DEFAULT 'system',
    actor_id     TEXT NOT NULL DEFAULT '',
    actor_label  TEXT NOT NULL DEFAULT '',
    message      TEXT NOT NULL,
    payload_json TEXT NOT NULL DEFAULT '{}',
    created_at   TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_work_task_events_task
    ON work_task_events (task_id, id DESC);

CREATE TABLE IF NOT EXISTS work_task_retrospectives (
    id              TEXT PRIMARY KEY,
    task_id         TEXT NOT NULL,
    step_id         TEXT,
    kind            TEXT NOT NULL DEFAULT 'optimization',
    severity        TEXT NOT NULL DEFAULT 'medium',
    title           TEXT NOT NULL,
    detail          TEXT NOT NULL DEFAULT '',
    evidence_json   TEXT NOT NULL DEFAULT '{}',
    auto_captured   INTEGER NOT NULL DEFAULT 0,
    evolved_gene_id TEXT,
    spawned_task_id TEXT,
    consumed_at     TEXT,
    created_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_work_task_retros_task
    ON work_task_retrospectives (task_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_work_task_retros_unconsumed
    ON work_task_retrospectives (consumed_at, created_at DESC);
"#;

const SELECT_TASK_COLS: &str = "
    id, code, kind, source, title, goal, acceptance_criteria, status, priority, risk_level,
    approval_state, owner_agent_id, origin_agent_id, origin_session_id, work_dir,
    parent_task_id, parent_step_id, blocks_parent, fingerprint, hit_count,
    supersedes_gene_id, legacy_ref, summary, metadata_json, created_at, updated_at, completed_at
";

const SELECT_STEP_COLS: &str = "
    id, task_id, seq, title, detail, executor_kind, target_agent_id, executor_role,
    use_worktree, depends_on_json, status, bound_session_id, bound_directive_id,
    bound_job_id, bound_worktree_id, child_task_id, output_summary,
    verification_summary, error_message, started_at, finished_at, created_at, updated_at
";

const SELECT_STEP_COLS_QUALIFIED: &str = "
    s.id, s.task_id, s.seq, s.title, s.detail, s.executor_kind, s.target_agent_id, s.executor_role,
    s.use_worktree, s.depends_on_json, s.status, s.bound_session_id, s.bound_directive_id,
    s.bound_job_id, s.bound_worktree_id, s.child_task_id, s.output_summary,
    s.verification_summary, s.error_message, s.started_at, s.finished_at, s.created_at, s.updated_at
";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkTaskRecord {
    pub id: String,
    pub code: String,
    /// `delivery` | `bugfix` | `evolution` | `ops`
    pub kind: String,
    /// `chat` | `manual` | `agent_report` | `backbrain_evolution` | `legacy_migration`
    pub source: String,
    pub title: String,
    pub goal: String,
    pub acceptance_criteria: String,
    /// `queued` | `running` | `blocked` | `review` | `done` | `cancelled`
    pub status: String,
    /// `p0` | `p1` | `p2` | `p3`
    pub priority: String,
    /// `low` | `medium` | `high`
    pub risk_level: String,
    /// `not_required` | `pending` | `approved` | `rejected`
    pub approval_state: String,
    pub owner_agent_id: String,
    pub origin_agent_id: String,
    pub origin_session_id: String,
    pub work_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_step_id: Option<String>,
    pub blocks_parent: bool,
    pub fingerprint: String,
    pub hit_count: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes_gene_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_ref: Option<String>,
    pub summary: String,
    pub metadata: Value,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkTaskStepRecord {
    pub id: String,
    pub task_id: String,
    pub seq: i64,
    pub title: String,
    pub detail: String,
    /// `current_window` | `ephemeral_window` | `delegate_agent`
    pub executor_kind: String,
    pub target_agent_id: String,
    /// `research` | `action` | `forge` | `general` | `brain_ops`
    pub executor_role: String,
    pub use_worktree: bool,
    pub depends_on: Vec<String>,
    /// `pending` | `running` | `blocked` | `review` | `done` | `failed` | `skipped`
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_directive_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_worktree_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_task_id: Option<String>,
    pub output_summary: String,
    pub verification_summary: String,
    pub error_message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkTaskEventRecord {
    pub id: i64,
    pub task_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_id: Option<String>,
    pub event_type: String,
    pub actor_kind: String,
    pub actor_id: String,
    pub actor_label: String,
    pub message: String,
    pub payload: Value,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkTaskRetrospectiveRecord {
    pub id: String,
    pub task_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_id: Option<String>,
    /// `error` | `friction` | `optimization` | `lesson`
    pub kind: String,
    /// `low` | `medium` | `high`
    pub severity: String,
    pub title: String,
    pub detail: String,
    pub evidence: Value,
    pub auto_captured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evolved_gene_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawned_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumed_at: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkTaskStepSummary {
    pub id: String,
    pub seq: i64,
    pub title: String,
    pub executor_kind: String,
    pub target_agent_id: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_worktree_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkTaskListItem {
    #[serde(flatten)]
    pub task: WorkTaskRecord,
    pub steps_total: usize,
    pub steps_done: usize,
    pub steps_running: usize,
    pub steps_review: usize,
    pub steps_failed: usize,
    pub children_count: usize,
    pub retrospectives_count: usize,
    pub worktree_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_step: Option<WorkTaskStepSummary>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorkTaskCounts {
    pub total: usize,
    pub queued: usize,
    pub running: usize,
    pub blocked: usize,
    pub review: usize,
    pub done: usize,
    pub cancelled: usize,
    pub needs_attention: usize,
    pub pending_approval: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkTaskSummaryRef {
    pub id: String,
    pub code: String,
    pub kind: String,
    pub title: String,
    pub status: String,
    pub owner_agent_id: String,
    pub blocks_parent: bool,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkTaskDetail {
    pub task: WorkTaskRecord,
    pub steps: Vec<WorkTaskStepRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<WorkTaskSummaryRef>,
    pub children: Vec<WorkTaskSummaryRef>,
    pub events: Vec<WorkTaskEventRecord>,
    pub retrospectives: Vec<WorkTaskRetrospectiveRecord>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct CreateWorkTaskStepInput {
    pub title: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub executor_kind: Option<String>,
    #[serde(default)]
    pub target_agent_id: Option<String>,
    #[serde(default)]
    pub executor_role: Option<String>,
    #[serde(default)]
    pub use_worktree: Option<bool>,
    #[serde(default)]
    pub depends_on: Option<Vec<String>>,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct CreateWorkTaskInput {
    pub title: String,
    #[serde(default)]
    pub goal: Option<String>,
    #[serde(default)]
    pub acceptance_criteria: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub risk_level: Option<String>,
    #[serde(default)]
    pub approval_state: Option<String>,
    #[serde(default)]
    pub owner_agent_id: Option<String>,
    #[serde(default)]
    pub origin_agent_id: Option<String>,
    #[serde(default)]
    pub origin_session_id: Option<String>,
    #[serde(default)]
    pub work_dir: Option<String>,
    #[serde(default)]
    pub parent_task_id: Option<String>,
    #[serde(default)]
    pub parent_step_id: Option<String>,
    #[serde(default)]
    pub blocks_parent: Option<bool>,
    #[serde(default)]
    pub fingerprint: Option<String>,
    #[serde(default)]
    pub supersedes_gene_id: Option<String>,
    #[serde(default)]
    pub legacy_ref: Option<String>,
    #[serde(default)]
    pub metadata: Option<Value>,
    #[serde(default)]
    pub steps: Vec<CreateWorkTaskStepInput>,
    #[serde(default)]
    pub actor_kind: Option<String>,
    #[serde(default)]
    pub actor_id: Option<String>,
    #[serde(default)]
    pub actor_label: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpdateWorkTaskInput {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub goal: Option<String>,
    #[serde(default)]
    pub acceptance_criteria: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub risk_level: Option<String>,
    #[serde(default)]
    pub owner_agent_id: Option<String>,
    #[serde(default)]
    pub work_dir: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpdateWorkTaskStepInput {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub executor_kind: Option<String>,
    #[serde(default)]
    pub target_agent_id: Option<String>,
    #[serde(default)]
    pub executor_role: Option<String>,
    #[serde(default)]
    pub use_worktree: Option<bool>,
    #[serde(default)]
    pub depends_on: Option<Vec<String>>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub bound_session_id: Option<String>,
    #[serde(default)]
    pub bound_directive_id: Option<String>,
    #[serde(default)]
    pub bound_job_id: Option<String>,
    #[serde(default)]
    pub bound_worktree_id: Option<String>,
    #[serde(default)]
    pub child_task_id: Option<String>,
    #[serde(default)]
    pub output_summary: Option<String>,
    #[serde(default)]
    pub verification_summary: Option<String>,
    #[serde(default)]
    pub error_message: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct AddRetrospectiveInput {
    #[serde(default)]
    pub step_id: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub severity: Option<String>,
    pub title: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub evidence: Option<Value>,
    #[serde(default)]
    pub auto_captured: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ListWorkTasksFilter {
    pub status: Option<String>,
    pub kind: Option<String>,
    pub owner_agent_id: Option<String>,
    pub origin_session_id: Option<String>,
    pub parent_task_id: Option<String>,
    pub attention_only: bool,
    pub q: Option<String>,
    pub limit: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct LegacyMigrationReport {
    pub migrated_feedback: usize,
    pub migrated_proposals: usize,
    pub feedback_group_cleaned: bool,
}

pub fn normalize_task_kind(raw: Option<&str>) -> String {
    match raw.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "bugfix" | "bug" | "friction" | "incident" | "feedback" => "bugfix".to_owned(),
        "evolution" | "improvement" | "proposal" | "self_evolution" => "evolution".to_owned(),
        "ops" | "patrol" | "maintenance" => "ops".to_owned(),
        _ => "delivery".to_owned(),
    }
}

pub fn normalize_task_source(raw: Option<&str>) -> String {
    match raw.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "manual" | "ui" | "owner" => "manual".to_owned(),
        "agent_report" | "feedback" | "report_feedback" => "agent_report".to_owned(),
        "backbrain_evolution" | "evolution" | "patrol" => "backbrain_evolution".to_owned(),
        "legacy_migration" => "legacy_migration".to_owned(),
        _ => "chat".to_owned(),
    }
}

pub fn normalize_task_status(raw: &str) -> Result<String, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "queued" | "open" | "pending" | "todo" => Ok("queued".to_owned()),
        "running" | "in_progress" | "active" => Ok("running".to_owned()),
        "blocked" | "waiting" | "paused" | "failed" => Ok("blocked".to_owned()),
        "review" | "awaiting_review" | "executed" => Ok("review".to_owned()),
        "done" | "completed" | "resolved" | "verified" => Ok("done".to_owned()),
        "cancelled" | "canceled" | "dismissed" => Ok("cancelled".to_owned()),
        other => Err(format!(
            "invalid task status `{other}` (expected queued|running|blocked|review|done|cancelled)"
        )),
    }
}

pub fn normalize_step_status(raw: &str) -> Result<String, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pending" | "queued" | "todo" => Ok("pending".to_owned()),
        "running" | "in_progress" | "active" => Ok("running".to_owned()),
        "blocked" | "waiting" => Ok("blocked".to_owned()),
        "review" | "awaiting_review" | "ready_for_review" => Ok("review".to_owned()),
        "done" | "completed" => Ok("done".to_owned()),
        "failed" | "error" => Ok("failed".to_owned()),
        "skipped" | "cancelled" => Ok("skipped".to_owned()),
        other => Err(format!(
            "invalid step status `{other}` (expected pending|running|blocked|review|done|failed|skipped)"
        )),
    }
}

pub fn normalize_executor_kind(raw: Option<&str>) -> String {
    match raw.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "ephemeral_window" | "fork" | "temp_window" | "worktree" => "ephemeral_window".to_owned(),
        "delegate_agent" | "agent" | "specialist" | "other_agent" | "brain_ops" => {
            "delegate_agent".to_owned()
        }
        _ => "current_window".to_owned(),
    }
}

pub fn normalize_executor_role(raw: Option<&str>) -> String {
    match raw.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "research" => "research".to_owned(),
        "action" => "action".to_owned(),
        "forge" => "forge".to_owned(),
        "brain_ops" | "ops" => "brain_ops".to_owned(),
        _ => "general".to_owned(),
    }
}

pub fn normalize_priority(raw: Option<&str>) -> String {
    match raw.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "p0" | "critical" | "urgent" => "p0".to_owned(),
        "p1" | "high" => "p1".to_owned(),
        "p3" | "low" => "p3".to_owned(),
        _ => "p2".to_owned(),
    }
}

pub fn normalize_risk(raw: Option<&str>) -> String {
    match raw.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "high" | "critical" => "high".to_owned(),
        "medium" | "med" => "medium".to_owned(),
        _ => "low".to_owned(),
    }
}

pub fn normalize_retro_kind(raw: Option<&str>) -> String {
    match raw.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "error" | "bug" | "failure" => "error".to_owned(),
        "friction" | "slow" => "friction".to_owned(),
        "lesson" | "experience" => "lesson".to_owned(),
        _ => "optimization".to_owned(),
    }
}

fn row_to_task(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkTaskRecord> {
    let meta_raw: String = r.get(23)?;
    Ok(WorkTaskRecord {
        id: r.get(0)?,
        code: r.get(1)?,
        kind: r.get(2)?,
        source: r.get(3)?,
        title: r.get(4)?,
        goal: r.get(5)?,
        acceptance_criteria: r.get(6)?,
        status: r.get(7)?,
        priority: r.get(8)?,
        risk_level: r.get(9)?,
        approval_state: r.get(10)?,
        owner_agent_id: r.get(11)?,
        origin_agent_id: r.get(12)?,
        origin_session_id: r.get(13)?,
        work_dir: r.get(14)?,
        parent_task_id: r.get(15)?,
        parent_step_id: r.get(16)?,
        blocks_parent: r.get::<_, i64>(17)? != 0,
        fingerprint: r.get(18)?,
        hit_count: r.get(19)?,
        supersedes_gene_id: r.get(20)?,
        legacy_ref: r.get(21)?,
        summary: r.get(22)?,
        metadata: serde_json::from_str(&meta_raw).unwrap_or_else(|_| json!({})),
        created_at: r.get(24)?,
        updated_at: r.get(25)?,
        completed_at: r.get(26)?,
    })
}

fn row_to_step(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkTaskStepRecord> {
    let deps_raw: String = r.get(9)?;
    Ok(WorkTaskStepRecord {
        id: r.get(0)?,
        task_id: r.get(1)?,
        seq: r.get(2)?,
        title: r.get(3)?,
        detail: r.get(4)?,
        executor_kind: r.get(5)?,
        target_agent_id: r.get(6)?,
        executor_role: r.get(7)?,
        use_worktree: r.get::<_, i64>(8)? != 0,
        depends_on: serde_json::from_str(&deps_raw).unwrap_or_default(),
        status: r.get(10)?,
        bound_session_id: r.get(11)?,
        bound_directive_id: r.get(12)?,
        bound_job_id: r.get(13)?,
        bound_worktree_id: r.get(14)?,
        child_task_id: r.get(15)?,
        output_summary: r.get(16)?,
        verification_summary: r.get(17)?,
        error_message: r.get(18)?,
        started_at: r.get(19)?,
        finished_at: r.get(20)?,
        created_at: r.get(21)?,
        updated_at: r.get(22)?,
    })
}

fn row_to_event(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkTaskEventRecord> {
    let payload_raw: String = r.get(8)?;
    Ok(WorkTaskEventRecord {
        id: r.get(0)?,
        task_id: r.get(1)?,
        step_id: r.get(2)?,
        event_type: r.get(3)?,
        actor_kind: r.get(4)?,
        actor_id: r.get(5)?,
        actor_label: r.get(6)?,
        message: r.get(7)?,
        payload: serde_json::from_str(&payload_raw).unwrap_or_else(|_| json!({})),
        created_at: r.get(9)?,
    })
}

fn row_to_retro(r: &rusqlite::Row<'_>) -> rusqlite::Result<WorkTaskRetrospectiveRecord> {
    let ev_raw: String = r.get(7)?;
    Ok(WorkTaskRetrospectiveRecord {
        id: r.get(0)?,
        task_id: r.get(1)?,
        step_id: r.get(2)?,
        kind: r.get(3)?,
        severity: r.get(4)?,
        title: r.get(5)?,
        detail: r.get(6)?,
        evidence: serde_json::from_str(&ev_raw).unwrap_or_else(|_| json!({})),
        auto_captured: r.get::<_, i64>(8)? != 0,
        evolved_gene_id: r.get(9)?,
        spawned_task_id: r.get(10)?,
        consumed_at: r.get(11)?,
        created_at: r.get(12)?,
    })
}

#[derive(Clone)]
pub struct WorkTaskStore {
    db: SharedSqlite,
}

impl WorkTaskStore {
    pub fn open(db: SharedSqlite) -> Result<Self, String> {
        {
            let conn = db.lock().map_err(|_| "work_tasks sqlite mutex poisoned")?;
            conn.execute_batch(TASK_CENTER_SCHEMA_SQL)
                .map_err(|e| format!("init work_tasks schema: {e}"))?;
        }
        Ok(Self { db })
    }

    fn next_task_code_locked(conn: &Connection) -> Result<String, String> {
        conn.execute(
            "INSERT INTO work_task_counters (name, value) VALUES ('task_seq', 1)
             ON CONFLICT(name) DO UPDATE SET value = value + 1",
            [],
        )
        .map_err(|e| format!("bump work_task_counters: {e}"))?;
        let seq: i64 = conn
            .query_row(
                "SELECT value FROM work_task_counters WHERE name = 'task_seq'",
                [],
                |r| r.get(0),
            )
            .map_err(|e| format!("read work_task_counters: {e}"))?;
        Ok(format!("T-{seq}"))
    }

    #[allow(clippy::too_many_arguments)]
    fn append_event_locked(
        conn: &Connection,
        task_id: &str,
        step_id: Option<&str>,
        event_type: &str,
        actor_kind: &str,
        actor_id: &str,
        actor_label: &str,
        message: &str,
        payload: Value,
    ) -> Result<(), String> {
        let now = Utc::now().to_rfc3339();
        let payload_json = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned());
        conn.execute(
            "INSERT INTO work_task_events
             (task_id, step_id, event_type, actor_kind, actor_id, actor_label, message, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                task_id,
                step_id,
                event_type,
                actor_kind,
                actor_id,
                actor_label,
                message,
                payload_json,
                now
            ],
        )
        .map_err(|e| format!("insert work_task_event: {e}"))?;
        Ok(())
    }

    fn get_task_locked(conn: &Connection, task_id: &str) -> Result<Option<WorkTaskRecord>, String> {
        let sql = format!("SELECT {SELECT_TASK_COLS} FROM work_tasks WHERE id = ?1 OR code = ?1 LIMIT 1");
        conn.query_row(&sql, params![task_id], row_to_task)
            .optional()
            .map_err(|e| format!("get work_task: {e}"))
    }

    fn list_steps_locked(conn: &Connection, task_id: &str) -> Result<Vec<WorkTaskStepRecord>, String> {
        let sql = format!("SELECT {SELECT_STEP_COLS} FROM work_task_steps WHERE task_id = ?1 ORDER BY seq ASC, created_at ASC");
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("prepare list steps: {e}"))?;
        let rows = stmt
            .query_map(params![task_id], row_to_step)
            .map_err(|e| format!("query list steps: {e}"))?
            .filter_map(|r| r.ok())
            .collect();
        Ok(rows)
    }

    fn recompute_task_status_locked(
        conn: &Connection,
        task_id: &str,
        ready_worktrees: &HashSet<String>,
    ) -> Result<Option<WorkTaskRecord>, String> {
        let Some(task) = Self::get_task_locked(conn, task_id)? else {
            return Ok(None);
        };
        if task.status == "cancelled" {
            return Ok(Some(task));
        }

        let steps = Self::list_steps_locked(conn, &task.id)?;
        let blocking_children: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT status FROM work_tasks WHERE parent_task_id = ?1 AND blocks_parent = 1")
                .map_err(|e| format!("prepare blocking children: {e}"))?;
            let rows = stmt
                .query_map(params![&task.id], |r| r.get::<_, String>(0))
                .map_err(|e| format!("query blocking children: {e}"))?
                .filter_map(|r| r.ok())
                .collect();
            rows
        };
        let running_children: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM work_tasks WHERE parent_task_id = ?1 AND status = 'running'",
                params![&task.id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let review_children: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM work_tasks WHERE parent_task_id = ?1 AND status = 'review'",
                params![&task.id],
                |r| r.get(0),
            )
            .unwrap_or(0);

        let has_blocking_child_unfinished = blocking_children
            .iter()
            .any(|st| !matches!(st.as_str(), "done" | "cancelled"));
        let has_ready_worktree = steps.iter().any(|s| {
            s.bound_worktree_id
                .as_deref()
                .is_some_and(|wid| ready_worktrees.contains(wid))
        });

        let computed = if task.approval_state == "pending" {
            "blocked"
        } else if task.approval_state == "rejected" {
            "cancelled"
        } else if steps.is_empty() {
            if has_blocking_child_unfinished {
                "blocked"
            } else if running_children > 0 {
                "running"
            } else if review_children > 0 {
                "review"
            } else {
                task.status.as_str()
            }
        } else {
            let any_failed_or_blocked = steps
                .iter()
                .any(|s| matches!(s.status.as_str(), "failed" | "blocked"));
            let any_running = steps.iter().any(|s| s.status == "running") || running_children > 0;
            let any_pending = steps.iter().any(|s| s.status == "pending");
            let any_review =
                steps.iter().any(|s| s.status == "review") || has_ready_worktree || review_children > 0;
            let all_terminal = steps
                .iter()
                .all(|s| matches!(s.status.as_str(), "done" | "skipped" | "review"));

            if any_failed_or_blocked || has_blocking_child_unfinished {
                "blocked"
            } else if any_running {
                "running"
            } else if all_terminal && any_review {
                "review"
            } else if all_terminal {
                "done"
            } else if any_pending && steps.iter().any(|s| matches!(s.status.as_str(), "done" | "review")) {
                "running"
            } else {
                "queued"
            }
        };

        let now = Utc::now().to_rfc3339();
        let completed_at = if computed == "done" {
            task.completed_at.clone().or_else(|| Some(now.clone()))
        } else {
            None
        };

        if computed != task.status || completed_at != task.completed_at {
            conn.execute(
                "UPDATE work_tasks SET status = ?2, completed_at = ?3, updated_at = ?4 WHERE id = ?1",
                params![&task.id, computed, completed_at, now],
            )
            .map_err(|e| format!("update aggregated task status: {e}"))?;
        }

        // If this task is a blocking child of a parent step and just finished, unblock parent step.
        if computed == "done" {
            if let Some(ref pstep_id) = task.parent_step_id {
                let _ = conn.execute(
                    "UPDATE work_task_steps
                     SET status = CASE WHEN status = 'blocked' THEN 'pending' ELSE status END,
                         updated_at = ?2
                     WHERE id = ?1",
                    params![pstep_id, now],
                );
            }
        }

        let updated = Self::get_task_locked(conn, &task.id)?;
        if let Some(ref parent_id) = task.parent_task_id {
            if parent_id != &task.id {
                let _ = Self::recompute_task_status_locked(conn, parent_id, ready_worktrees);
            }
        }
        Ok(updated)
    }

    pub fn create_task(&self, input: CreateWorkTaskInput) -> Result<WorkTaskDetail, String> {
        let title = input.title.trim();
        if title.is_empty() {
            return Err("task title cannot be empty".to_owned());
        }
        let kind = normalize_task_kind(input.kind.as_deref());
        let source = normalize_task_source(input.source.as_deref());
        let priority = normalize_priority(input.priority.as_deref());
        let risk_level = normalize_risk(input.risk_level.as_deref());
        let owner_agent_id = input
            .owner_agent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(HUB_AGENT_ID)
            .to_owned();
        let origin_agent_id = input
            .origin_agent_id
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let origin_session_id = input
            .origin_session_id
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let work_dir = input
            .work_dir
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let approval_state = match input
            .approval_state
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "pending" => "pending".to_owned(),
            "approved" => "approved".to_owned(),
            "rejected" => "rejected".to_owned(),
            _ => "not_required".to_owned(),
        };
        let initial_status = if approval_state == "pending" {
            "blocked"
        } else {
            "queued"
        };

        let id = format!("tsk_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let now = Utc::now().to_rfc3339();
        let meta_json = serde_json::to_string(&input.metadata.unwrap_or_else(|| json!({})))
            .unwrap_or_else(|_| "{}".to_owned());
        let actor_kind = input.actor_kind.as_deref().unwrap_or("system");
        let actor_id = input.actor_id.as_deref().unwrap_or(&origin_agent_id);
        let actor_label = input
            .actor_label
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(if actor_kind == "user" { "主人" } else { "系统" });

        {
            let conn = self
                .db
                .lock()
                .map_err(|_| "work_tasks sqlite mutex poisoned")?;
            let code = Self::next_task_code_locked(&conn)?;
            conn.execute(
                "INSERT INTO work_tasks (
                    id, code, kind, source, title, goal, acceptance_criteria, status, priority,
                    risk_level, approval_state, owner_agent_id, origin_agent_id, origin_session_id,
                    work_dir, parent_task_id, parent_step_id, blocks_parent, fingerprint, hit_count,
                    supersedes_gene_id, legacy_ref, summary, metadata_json, created_at, updated_at, completed_at
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9,
                    ?10, ?11, ?12, ?13, ?14,
                    ?15, ?16, ?17, ?18, ?19, 1,
                    ?20, ?21, '', ?22, ?23, ?23, NULL
                 )",
                params![
                    &id,
                    &code,
                    &kind,
                    &source,
                    title,
                    input.goal.as_deref().unwrap_or(title).trim(),
                    input.acceptance_criteria.as_deref().unwrap_or("").trim(),
                    initial_status,
                    &priority,
                    &risk_level,
                    &approval_state,
                    &owner_agent_id,
                    &origin_agent_id,
                    &origin_session_id,
                    &work_dir,
                    input.parent_task_id.as_deref().filter(|s| !s.trim().is_empty()),
                    input.parent_step_id.as_deref().filter(|s| !s.trim().is_empty()),
                    i64::from(input.blocks_parent.unwrap_or(false)),
                    input.fingerprint.as_deref().unwrap_or("").trim(),
                    input.supersedes_gene_id.as_deref().filter(|s| !s.trim().is_empty()),
                    input.legacy_ref.as_deref().filter(|s| !s.trim().is_empty()),
                    &meta_json,
                    &now,
                ],
            )
            .map_err(|e| format!("insert work_task: {e}"))?;

            Self::append_event_locked(
                &conn,
                &id,
                None,
                "created",
                actor_kind,
                actor_id,
                actor_label,
                &format!("创建任务卡 {code}：{title}"),
                json!({
                    "kind": kind,
                    "source": source,
                    "risk_level": risk_level,
                    "owner_agent_id": owner_agent_id,
                }),
            )?;

            for (idx, step) in input.steps.into_iter().enumerate() {
                let st_title = step.title.trim();
                if st_title.is_empty() {
                    continue;
                }
                let sid = format!("stp_{}", &Uuid::new_v4().simple().to_string()[..10]);
                let exec_kind = normalize_executor_kind(step.executor_kind.as_deref());
                let target_agent = step
                    .target_agent_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&owner_agent_id)
                    .to_owned();
                let exec_role = normalize_executor_role(step.executor_role.as_deref());
                let status = step
                    .status
                    .as_deref()
                    .and_then(|s| normalize_step_status(s).ok())
                    .unwrap_or_else(|| "pending".to_owned());
                let deps_json = serde_json::to_string(&step.depends_on.unwrap_or_default())
                    .unwrap_or_else(|_| "[]".to_owned());
                conn.execute(
                    "INSERT INTO work_task_steps (
                        id, task_id, seq, title, detail, executor_kind, target_agent_id, executor_role,
                        use_worktree, depends_on_json, status, created_at, updated_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
                    params![
                        &sid,
                        &id,
                        (idx + 1) as i64,
                        st_title,
                        step.detail.as_deref().unwrap_or("").trim(),
                        &exec_kind,
                        &target_agent,
                        &exec_role,
                        i64::from(step.use_worktree.unwrap_or(false)),
                        &deps_json,
                        &status,
                        &now,
                    ],
                )
                .map_err(|e| format!("insert initial work_task_step: {e}"))?;
            }

            if let Some(ref parent_id) = input.parent_task_id.as_deref().filter(|s| !s.trim().is_empty()) {
                let _ = Self::append_event_locked(
                    &conn,
                    parent_id,
                    input.parent_step_id.as_deref(),
                    "subtask_spawned",
                    actor_kind,
                    actor_id,
                    actor_label,
                    &format!("派生子任务 {code}：{title}"),
                    json!({ "child_task_id": id, "blocks_parent": input.blocks_parent.unwrap_or(false) }),
                );
                if input.blocks_parent.unwrap_or(false) {
                    if let Some(pstep) = input.parent_step_id.as_deref().filter(|s| !s.trim().is_empty()) {
                        let _ = conn.execute(
                            "UPDATE work_task_steps SET status = 'blocked', child_task_id = ?2, updated_at = ?3 WHERE id = ?1",
                            params![pstep, &id, &now],
                        );
                    }
                }
            }

            let _ = Self::recompute_task_status_locked(&conn, &id, &HashSet::new())?;
        }

        self.get_task_detail(&id)?
            .ok_or_else(|| "created task disappeared".to_owned())
    }

    /// Deduplicates by 24h fingerprint when creating bugfix/evolution tasks from automated sources.
    pub fn find_active_by_fingerprint(
        &self,
        fingerprint: &str,
        within_hours: i64,
    ) -> Result<Option<WorkTaskRecord>, String> {
        let fp = fingerprint.trim();
        if fp.is_empty() {
            return Ok(None);
        }
        let cutoff = (Utc::now() - chrono::Duration::hours(within_hours.max(1))).to_rfc3339();
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let sql = format!(
            "SELECT {SELECT_TASK_COLS} FROM work_tasks
             WHERE fingerprint = ?1
               AND status IN ('queued', 'running', 'blocked', 'review')
               AND updated_at >= ?2
             ORDER BY updated_at DESC LIMIT 1"
        );
        conn.query_row(&sql, params![fp, cutoff], row_to_task)
            .optional()
            .map_err(|e| format!("find active task by fingerprint: {e}"))
    }

    pub fn bump_fingerprint_hit(&self, task_id: &str, note: Option<&str>) -> Result<WorkTaskRecord, String> {
        let now = Utc::now().to_rfc3339();
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        conn.execute(
            "UPDATE work_tasks SET hit_count = hit_count + 1, updated_at = ?2 WHERE id = ?1",
            params![task_id, now],
        )
        .map_err(|e| format!("bump hit_count: {e}"))?;
        let rec = Self::get_task_locked(&conn, task_id)?
            .ok_or_else(|| format!("task not found: {task_id}"))?;
        if let Some(msg) = note.map(str::trim).filter(|s| !s.is_empty()) {
            let _ = Self::append_event_locked(
                &conn,
                &rec.id,
                None,
                "deduplicated",
                "system",
                "",
                "去重守卫",
                msg,
                json!({ "hit_count": rec.hit_count }),
            );
        }
        Ok(rec)
    }

    pub fn get_task_by_legacy_ref(&self, legacy_ref: &str) -> Result<Option<WorkTaskRecord>, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let sql = format!("SELECT {SELECT_TASK_COLS} FROM work_tasks WHERE legacy_ref = ?1 LIMIT 1");
        conn.query_row(&sql, params![legacy_ref], row_to_task)
            .optional()
            .map_err(|e| format!("get task by legacy_ref: {e}"))
    }

    pub fn get_task(&self, task_id: &str) -> Result<Option<WorkTaskRecord>, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        Self::get_task_locked(&conn, task_id)
    }

    pub fn get_task_detail(&self, task_id: &str) -> Result<Option<WorkTaskDetail>, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let Some(task) = Self::get_task_locked(&conn, task_id)? else {
            return Ok(None);
        };
        let steps = Self::list_steps_locked(&conn, &task.id)?;

        let parent = if let Some(ref pid) = task.parent_task_id {
            Self::get_task_locked(&conn, pid)?.map(|p| WorkTaskSummaryRef {
                id: p.id,
                code: p.code,
                kind: p.kind,
                title: p.title,
                status: p.status,
                owner_agent_id: p.owner_agent_id,
                blocks_parent: p.blocks_parent,
                updated_at: p.updated_at,
            })
        } else {
            None
        };

        let children: Vec<WorkTaskSummaryRef> = {
            let mut stmt = conn
                .prepare(
                    "SELECT id, code, kind, title, status, owner_agent_id, blocks_parent, updated_at
                     FROM work_tasks
                     WHERE parent_task_id = ?1
                     ORDER BY created_at ASC",
                )
                .map_err(|e| format!("prepare children: {e}"))?;
            let rows = stmt
                .query_map(params![&task.id], |r| {
                    Ok(WorkTaskSummaryRef {
                        id: r.get(0)?,
                        code: r.get(1)?,
                        kind: r.get(2)?,
                        title: r.get(3)?,
                        status: r.get(4)?,
                        owner_agent_id: r.get(5)?,
                        blocks_parent: r.get::<_, i64>(6)? != 0,
                        updated_at: r.get(7)?,
                    })
                })
                .map_err(|e| format!("query children: {e}"))?
                .filter_map(|r| r.ok())
                .collect();
            rows
        };

        let events: Vec<WorkTaskEventRecord> = {
            let mut stmt = conn
                .prepare(
                    "SELECT id, task_id, step_id, event_type, actor_kind, actor_id, actor_label,
                            message, payload_json, created_at
                     FROM work_task_events
                     WHERE task_id = ?1
                     ORDER BY id DESC LIMIT 120",
                )
                .map_err(|e| format!("prepare events: {e}"))?;
            let rows = stmt
                .query_map(params![&task.id], row_to_event)
                .map_err(|e| format!("query events: {e}"))?
                .filter_map(|r| r.ok())
                .collect();
            rows
        };

        let retrospectives: Vec<WorkTaskRetrospectiveRecord> = {
            let mut stmt = conn
                .prepare(
                    "SELECT id, task_id, step_id, kind, severity, title, detail, evidence_json,
                            auto_captured, evolved_gene_id, spawned_task_id, consumed_at, created_at
                     FROM work_task_retrospectives
                     WHERE task_id = ?1
                     ORDER BY created_at DESC LIMIT 80",
                )
                .map_err(|e| format!("prepare retros: {e}"))?;
            let rows = stmt
                .query_map(params![&task.id], row_to_retro)
                .map_err(|e| format!("query retros: {e}"))?
                .filter_map(|r| r.ok())
                .collect();
            rows
        };

        Ok(Some(WorkTaskDetail {
            task,
            steps,
            parent,
            children,
            events,
            retrospectives,
        }))
    }

    pub fn counts(&self) -> Result<WorkTaskCounts, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let mut counts = WorkTaskCounts::default();
        let mut stmt = conn
            .prepare("SELECT status, approval_state, COUNT(*) FROM work_tasks GROUP BY status, approval_state")
            .map_err(|e| format!("prepare counts: {e}"))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)? as usize,
                ))
            })
            .map_err(|e| format!("query counts: {e}"))?;
        for (st, app, cnt) in rows.filter_map(|r| r.ok()) {
            counts.total += cnt;
            match st.as_str() {
                "queued" => counts.queued += cnt,
                "running" => counts.running += cnt,
                "blocked" => counts.blocked += cnt,
                "review" => counts.review += cnt,
                "done" => counts.done += cnt,
                "cancelled" => counts.cancelled += cnt,
                _ => {}
            }
            if app == "pending" && st != "cancelled" && st != "done" {
                counts.pending_approval += cnt;
            }
        }
        counts.needs_attention = counts.review + counts.pending_approval;
        Ok(counts)
    }

    pub fn list_tasks(&self, filter: &ListWorkTasksFilter) -> Result<Vec<WorkTaskListItem>, String> {
        let limit = if filter.limit == 0 {
            80
        } else {
            filter.limit.clamp(1, 300)
        } as i64;

        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;

        let sql = format!(
            "SELECT {SELECT_TASK_COLS} FROM work_tasks ORDER BY
             CASE status
               WHEN 'review' THEN 0
               WHEN 'running' THEN 1
               WHEN 'blocked' THEN 2
               WHEN 'queued' THEN 3
               WHEN 'done' THEN 4
               ELSE 5
             END,
             updated_at DESC
             LIMIT ?1"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("prepare list_tasks: {e}"))?;
        let all_tasks: Vec<WorkTaskRecord> = stmt
            .query_map(params![(limit * 3).max(200)], row_to_task)
            .map_err(|e| format!("query list_tasks: {e}"))?
            .filter_map(|r| r.ok())
            .collect();

        let status_filter = filter
            .status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "all")
            .map(str::to_ascii_lowercase);
        let kind_filter = filter
            .kind
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "all")
            .map(str::to_ascii_lowercase);
        let owner_filter = filter
            .owner_agent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let session_filter = filter
            .origin_session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let parent_filter = filter
            .parent_task_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let q_filter = filter
            .q
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);

        let mut step_bound_task_ids: HashSet<String> = HashSet::new();
        if let Some(sid) = session_filter {
            if let Ok(mut sstmt) =
                conn.prepare("SELECT DISTINCT task_id FROM work_task_steps WHERE bound_session_id = ?1")
            {
                if let Ok(rows) = sstmt.query_map(params![sid], |r| r.get::<_, String>(0)) {
                    for tid in rows.filter_map(|r| r.ok()) {
                        step_bound_task_ids.insert(tid);
                    }
                }
            }
        }

        let filtered: Vec<WorkTaskRecord> = all_tasks
            .into_iter()
            .filter(|t| {
                if filter.attention_only
                    && t.status != "review"
                    && !(t.approval_state == "pending" && t.status != "cancelled" && t.status != "done")
                {
                    return false;
                }
                if let Some(ref st) = status_filter {
                    if st == "active" {
                        if matches!(t.status.as_str(), "done" | "cancelled") {
                            return false;
                        }
                    } else if &t.status != st {
                        return false;
                    }
                }
                if let Some(ref k) = kind_filter {
                    if &t.kind != k {
                        return false;
                    }
                }
                if let Some(o) = owner_filter {
                    if t.owner_agent_id != o {
                        return false;
                    }
                }
                if let Some(sid) = session_filter {
                    if t.origin_session_id != sid && !step_bound_task_ids.contains(&t.id) {
                        return false;
                    }
                }
                if let Some(pid) = parent_filter {
                    if t.parent_task_id.as_deref() != Some(pid) {
                        return false;
                    }
                }
                if let Some(ref q) = q_filter {
                    let hay = format!("{} {} {} {} {}", t.code, t.title, t.goal, t.summary, t.owner_agent_id)
                        .to_ascii_lowercase();
                    if !hay.contains(q) {
                        return false;
                    }
                }
                true
            })
            .take(limit as usize)
            .collect();

        let mut child_counts: HashMap<String, usize> = HashMap::new();
        if let Ok(mut cstmt) = conn.prepare(
            "SELECT parent_task_id, COUNT(*) FROM work_tasks WHERE parent_task_id IS NOT NULL GROUP BY parent_task_id",
        ) {
            if let Ok(rows) = cstmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize))) {
                for (pid, cnt) in rows.filter_map(|r| r.ok()) {
                    child_counts.insert(pid, cnt);
                }
            }
        }
        let mut retro_counts: HashMap<String, usize> = HashMap::new();
        if let Ok(mut rstmt) =
            conn.prepare("SELECT task_id, COUNT(*) FROM work_task_retrospectives GROUP BY task_id")
        {
            if let Ok(rows) = rstmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize))) {
                for (tid, cnt) in rows.filter_map(|r| r.ok()) {
                    retro_counts.insert(tid, cnt);
                }
            }
        }

        let mut items = Vec::with_capacity(filtered.len());
        for task in filtered {
            let steps = Self::list_steps_locked(&conn, &task.id)?;
            let steps_total = steps.len();
            let steps_done = steps
                .iter()
                .filter(|s| matches!(s.status.as_str(), "done" | "skipped"))
                .count();
            let steps_running = steps.iter().filter(|s| s.status == "running").count();
            let steps_review = steps.iter().filter(|s| s.status == "review").count();
            let steps_failed = steps
                .iter()
                .filter(|s| matches!(s.status.as_str(), "failed" | "blocked"))
                .count();
            let worktree_ids: Vec<String> = steps
                .iter()
                .filter_map(|s| s.bound_worktree_id.clone())
                .collect();
            let active_step = steps
                .iter()
                .find(|s| s.status == "running")
                .or_else(|| steps.iter().find(|s| s.status == "review"))
                .or_else(|| steps.iter().find(|s| matches!(s.status.as_str(), "failed" | "blocked")))
                .or_else(|| steps.iter().find(|s| s.status == "pending"))
                .map(|s| WorkTaskStepSummary {
                    id: s.id.clone(),
                    seq: s.seq,
                    title: s.title.clone(),
                    executor_kind: s.executor_kind.clone(),
                    target_agent_id: s.target_agent_id.clone(),
                    status: s.status.clone(),
                    bound_session_id: s.bound_session_id.clone(),
                    bound_worktree_id: s.bound_worktree_id.clone(),
                });
            let children_count = *child_counts.get(&task.id).unwrap_or(&0);
            let retrospectives_count = *retro_counts.get(&task.id).unwrap_or(&0);
            items.push(WorkTaskListItem {
                task,
                steps_total,
                steps_done,
                steps_running,
                steps_review,
                steps_failed,
                children_count,
                retrospectives_count,
                worktree_ids,
                active_step,
            });
        }
        Ok(items)
    }

    pub fn update_task(
        &self,
        task_id: &str,
        patch: UpdateWorkTaskInput,
        actor_kind: &str,
        actor_id: &str,
        actor_label: &str,
    ) -> Result<WorkTaskRecord, String> {
        let now = Utc::now().to_rfc3339();
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let existing = Self::get_task_locked(&conn, task_id)?
            .ok_or_else(|| format!("task not found: {task_id}"))?;
        let next_title = patch
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.title)
            .to_owned();
        let next_goal = patch
            .goal
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.goal)
            .to_owned();
        let next_acc = patch
            .acceptance_criteria
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.acceptance_criteria)
            .to_owned();
        let next_status = match patch.status.as_deref() {
            Some(s) => normalize_task_status(s)?,
            None => existing.status.clone(),
        };
        let next_priority = patch
            .priority
            .as_deref()
            .map(|p| normalize_priority(Some(p)))
            .unwrap_or_else(|| existing.priority.clone());
        let next_risk = patch
            .risk_level
            .as_deref()
            .map(|r| normalize_risk(Some(r)))
            .unwrap_or_else(|| existing.risk_level.clone());
        let next_owner = patch
            .owner_agent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.owner_agent_id)
            .to_owned();
        let next_work_dir = patch
            .work_dir
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.work_dir)
            .to_owned();
        let next_summary = patch
            .summary
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.summary)
            .to_owned();
        let completed_at = if next_status == "done" {
            existing.completed_at.clone().or_else(|| Some(now.clone()))
        } else {
            None
        };

        conn.execute(
            "UPDATE work_tasks
             SET title = ?2, goal = ?3, acceptance_criteria = ?4, status = ?5,
                 priority = ?6, risk_level = ?7, owner_agent_id = ?8, work_dir = ?9,
                 summary = ?10, completed_at = ?11, updated_at = ?12
             WHERE id = ?1",
            params![
                &existing.id,
                &next_title,
                &next_goal,
                &next_acc,
                &next_status,
                &next_priority,
                &next_risk,
                &next_owner,
                &next_work_dir,
                &next_summary,
                completed_at,
                &now,
            ],
        )
        .map_err(|e| format!("update work_task: {e}"))?;

        if next_status != existing.status {
            let ev_type = match next_status.as_str() {
                "done" => "completed",
                "cancelled" => "cancelled",
                "blocked" => "blocked",
                _ => "status_changed",
            };
            let _ = Self::append_event_locked(
                &conn,
                &existing.id,
                None,
                ev_type,
                actor_kind,
                actor_id,
                actor_label,
                &format!(
                    "任务状态变更：{} → {}{}",
                    existing.status,
                    next_status,
                    if next_summary.is_empty() {
                        String::new()
                    } else {
                        format!("（{next_summary}）")
                    }
                ),
                json!({ "from": existing.status, "to": next_status }),
            );
            if next_status == "done" {
                conn.execute(
                    "UPDATE work_task_steps
                     SET status = 'done',
                         finished_at = COALESCE(finished_at, ?2),
                         updated_at = ?2
                     WHERE task_id = ?1 AND status IN ('pending', 'running')",
                    params![&existing.id, &now],
                )
                .map_err(|e| format!("settle steps on task done: {e}"))?;
                if let Some(ref pstep_id) = existing.parent_step_id {
                    let _ = conn.execute(
                        "UPDATE work_task_steps
                         SET status = CASE WHEN status = 'blocked' THEN 'pending' ELSE status END,
                             updated_at = ?2
                         WHERE id = ?1",
                        params![pstep_id, &now],
                    );
                }
                if let Some(ref pid) = existing.parent_task_id {
                    let _ = Self::recompute_task_status_locked(&conn, pid, &HashSet::new());
                }
            } else if next_status == "cancelled" {
                conn.execute(
                    "UPDATE work_task_steps
                     SET status = 'skipped',
                         finished_at = COALESCE(finished_at, ?2),
                         updated_at = ?2
                     WHERE task_id = ?1 AND status IN ('pending', 'running')",
                    params![&existing.id, &now],
                )
                .map_err(|e| format!("settle steps on task cancel: {e}"))?;
            }
        }

        Self::get_task_locked(&conn, &existing.id)?
            .ok_or_else(|| "updated task missing".to_owned())
    }

    pub fn approve_task(
        &self,
        task_id: &str,
        note: Option<&str>,
        actor_label: &str,
    ) -> Result<WorkTaskRecord, String> {
        let now = Utc::now().to_rfc3339();
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let existing = Self::get_task_locked(&conn, task_id)?
            .ok_or_else(|| format!("task not found: {task_id}"))?;
        conn.execute(
            "UPDATE work_tasks SET approval_state = 'approved', status = CASE WHEN status = 'blocked' THEN 'queued' ELSE status END, updated_at = ?2 WHERE id = ?1",
            params![&existing.id, &now],
        )
        .map_err(|e| format!("approve task: {e}"))?;
        let _ = Self::append_event_locked(
            &conn,
            &existing.id,
            None,
            "approved",
            "user",
            "owner",
            actor_label,
            &format!(
                "主人批准执行任务{}",
                note.map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|n| format!("：{n}"))
                    .unwrap_or_default()
            ),
            json!({ "note": note.unwrap_or("") }),
        );
        Self::recompute_task_status_locked(&conn, &existing.id, &HashSet::new())?
            .ok_or_else(|| "approved task missing".to_owned())
    }

    pub fn plan_steps(
        &self,
        task_id: &str,
        steps: Vec<CreateWorkTaskStepInput>,
        replace_pending: bool,
        actor_kind: &str,
        actor_id: &str,
        actor_label: &str,
    ) -> Result<Vec<WorkTaskStepRecord>, String> {
        let now = Utc::now().to_rfc3339();
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let task = Self::get_task_locked(&conn, task_id)?
            .ok_or_else(|| format!("task not found: {task_id}"))?;
        if replace_pending {
            conn.execute(
                "DELETE FROM work_task_steps WHERE task_id = ?1 AND status = 'pending'",
                params![&task.id],
            )
            .map_err(|e| format!("clear pending steps: {e}"))?;
        }
        let max_seq: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM work_task_steps WHERE task_id = ?1",
                params![&task.id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let mut added = 0i64;
        for step in steps {
            let st_title = step.title.trim();
            if st_title.is_empty() {
                continue;
            }
            added += 1;
            let sid = format!("stp_{}", &Uuid::new_v4().simple().to_string()[..10]);
            let exec_kind = normalize_executor_kind(step.executor_kind.as_deref());
            let target_agent = step
                .target_agent_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&task.owner_agent_id)
                .to_owned();
            let exec_role = normalize_executor_role(step.executor_role.as_deref());
            let status = step
                .status
                .as_deref()
                .and_then(|s| normalize_step_status(s).ok())
                .unwrap_or_else(|| "pending".to_owned());
            let deps_json = serde_json::to_string(&step.depends_on.unwrap_or_default())
                .unwrap_or_else(|_| "[]".to_owned());
            conn.execute(
                "INSERT INTO work_task_steps (
                    id, task_id, seq, title, detail, executor_kind, target_agent_id, executor_role,
                    use_worktree, depends_on_json, status, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
                params![
                    &sid,
                    &task.id,
                    max_seq + added,
                    st_title,
                    step.detail.as_deref().unwrap_or("").trim(),
                    &exec_kind,
                    &target_agent,
                    &exec_role,
                    i64::from(step.use_worktree.unwrap_or(false)),
                    &deps_json,
                    &status,
                    &now,
                ],
            )
            .map_err(|e| format!("insert work_task_step: {e}"))?;
        }
        if added > 0 {
            let _ = Self::append_event_locked(
                &conn,
                &task.id,
                None,
                "step_planned",
                actor_kind,
                actor_id,
                actor_label,
                &format!("规划新增 {added} 个执行步骤"),
                json!({ "added": added, "replace_pending": replace_pending }),
            );
            let _ = Self::recompute_task_status_locked(&conn, &task.id, &HashSet::new());
        }
        Self::list_steps_locked(&conn, &task.id)
    }

    pub fn get_step(&self, step_id: &str) -> Result<Option<WorkTaskStepRecord>, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let sql = format!("SELECT {SELECT_STEP_COLS} FROM work_task_steps WHERE id = ?1 LIMIT 1");
        conn.query_row(&sql, params![step_id], row_to_step)
            .optional()
            .map_err(|e| format!("get step: {e}"))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_step(
        &self,
        step_id: &str,
        patch: UpdateWorkTaskStepInput,
        ready_worktrees: &HashSet<String>,
        actor_kind: &str,
        actor_id: &str,
        actor_label: &str,
        event_note: Option<&str>,
    ) -> Result<(WorkTaskStepRecord, WorkTaskRecord), String> {
        let now = Utc::now().to_rfc3339();
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let sql = format!("SELECT {SELECT_STEP_COLS} FROM work_task_steps WHERE id = ?1 LIMIT 1");
        let existing = conn
            .query_row(&sql, params![step_id], row_to_step)
            .optional()
            .map_err(|e| format!("get step: {e}"))?
            .ok_or_else(|| format!("step not found: {step_id}"))?;

        let next_title = patch
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.title)
            .to_owned();
        let next_detail = patch
            .detail
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.detail)
            .to_owned();
        let next_exec_kind = patch
            .executor_kind
            .as_deref()
            .map(|k| normalize_executor_kind(Some(k)))
            .unwrap_or_else(|| existing.executor_kind.clone());
        let next_target_agent = patch
            .target_agent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.target_agent_id)
            .to_owned();
        let next_role = patch
            .executor_role
            .as_deref()
            .map(|r| normalize_executor_role(Some(r)))
            .unwrap_or_else(|| existing.executor_role.clone());
        let next_use_wt = patch.use_worktree.unwrap_or(existing.use_worktree);
        let next_deps = patch.depends_on.unwrap_or_else(|| existing.depends_on.clone());
        let next_deps_json = serde_json::to_string(&next_deps).unwrap_or_else(|_| "[]".to_owned());
        let next_status = match patch.status.as_deref() {
            Some(s) => normalize_step_status(s)?,
            None => existing.status.clone(),
        };
        let next_session = patch
            .bound_session_id
            .filter(|s| !s.trim().is_empty())
            .or_else(|| existing.bound_session_id.clone());
        let next_directive = patch
            .bound_directive_id
            .filter(|s| !s.trim().is_empty())
            .or_else(|| existing.bound_directive_id.clone());
        let next_job = patch
            .bound_job_id
            .filter(|s| !s.trim().is_empty())
            .or_else(|| existing.bound_job_id.clone());
        let next_wt = patch
            .bound_worktree_id
            .filter(|s| !s.trim().is_empty())
            .or_else(|| existing.bound_worktree_id.clone());
        let next_child = patch
            .child_task_id
            .filter(|s| !s.trim().is_empty())
            .or_else(|| existing.child_task_id.clone());
        let next_output = patch
            .output_summary
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.output_summary)
            .to_owned();
        let next_verify = patch
            .verification_summary
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.verification_summary)
            .to_owned();
        let next_err = patch
            .error_message
            .as_deref()
            .map(str::trim)
            .unwrap_or(&existing.error_message)
            .to_owned();

        let started_at = if next_status == "running" {
            existing.started_at.clone().or_else(|| Some(now.clone()))
        } else {
            existing.started_at.clone()
        };
        let finished_at = if matches!(next_status.as_str(), "done" | "skipped" | "failed" | "review") {
            Some(now.clone())
        } else if next_status == "running" || next_status == "pending" {
            None
        } else {
            existing.finished_at.clone()
        };

        conn.execute(
            "UPDATE work_task_steps
             SET title = ?2, detail = ?3, executor_kind = ?4, target_agent_id = ?5,
                 executor_role = ?6, use_worktree = ?7, depends_on_json = ?8, status = ?9,
                 bound_session_id = ?10, bound_directive_id = ?11, bound_job_id = ?12,
                 bound_worktree_id = ?13, child_task_id = ?14, output_summary = ?15,
                 verification_summary = ?16, error_message = ?17, started_at = ?18,
                 finished_at = ?19, updated_at = ?20
             WHERE id = ?1",
            params![
                &existing.id,
                &next_title,
                &next_detail,
                &next_exec_kind,
                &next_target_agent,
                &next_role,
                i64::from(next_use_wt),
                &next_deps_json,
                &next_status,
                &next_session,
                &next_directive,
                &next_job,
                &next_wt,
                &next_child,
                &next_output,
                &next_verify,
                &next_err,
                &started_at,
                &finished_at,
                &now,
            ],
        )
        .map_err(|e| format!("update work_task_step: {e}"))?;

        if next_status != existing.status || event_note.is_some() {
            let msg = event_note
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| {
                    format!(
                        "步骤 #{}「{}」状态：{} → {}",
                        existing.seq, next_title, existing.status, next_status
                    )
                });
            let ev_type = match next_status.as_str() {
                "running" => "dispatched",
                "review" => "worktree_ready",
                "failed" | "blocked" => "blocked",
                "done" => "step_completed",
                _ => "step_updated",
            };
            let _ = Self::append_event_locked(
                &conn,
                &existing.task_id,
                Some(&existing.id),
                ev_type,
                actor_kind,
                actor_id,
                actor_label,
                &msg,
                json!({
                    "from": existing.status,
                    "to": next_status,
                    "executor_kind": next_exec_kind,
                    "target_agent_id": next_target_agent,
                    "bound_session_id": next_session,
                    "bound_worktree_id": next_wt,
                }),
            );
        }

        let updated_step = conn
            .query_row(&sql, params![&existing.id], row_to_step)
            .map_err(|e| format!("reload step: {e}"))?;
        let updated_task =
            Self::recompute_task_status_locked(&conn, &existing.task_id, ready_worktrees)?
                .ok_or_else(|| "parent task missing".to_owned())?;
        Ok((updated_step, updated_task))
    }

    pub fn find_step_by_session(&self, session_id: &str) -> Result<Option<WorkTaskStepRecord>, String> {
        let sid = session_id.trim();
        if sid.is_empty() {
            return Ok(None);
        }
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let sql = format!(
            "SELECT {SELECT_STEP_COLS} FROM work_task_steps
             WHERE bound_session_id = ?1
             ORDER BY updated_at DESC LIMIT 1"
        );
        conn.query_row(&sql, params![sid], row_to_step)
            .optional()
            .map_err(|e| format!("find step by session: {e}"))
    }

    /// Agent-scoped lookup for a step bound to `(agent_id, session_id)`.
    /// Essential because every agent shares well-known session IDs like `brain-ops` and `main`;
    /// matching by `bound_session_id` alone leaks one agent's active task card (e.g. `proj-astmora`)
    /// into every other agent's `brain-ops` prompt and hooks.
    pub fn find_step_by_agent_and_session(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<Option<WorkTaskStepRecord>, String> {
        let aid = agent_id.trim();
        let sid = session_id.trim();
        if aid.is_empty() || sid.is_empty() {
            return Ok(None);
        }
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let sql = format!(
            "SELECT {SELECT_STEP_COLS_QUALIFIED}
             FROM work_task_steps s
             INNER JOIN work_tasks t ON t.id = s.task_id
             WHERE s.bound_session_id = ?1
               AND (
                 (COALESCE(s.target_agent_id, '') != '' AND s.target_agent_id = ?2)
                 OR (COALESCE(s.target_agent_id, '') = '' AND (t.owner_agent_id = ?2 OR t.origin_agent_id = ?2))
               )
             ORDER BY s.updated_at DESC LIMIT 1"
        );
        conn.query_row(&sql, params![sid, aid], row_to_step)
            .optional()
            .map_err(|e| format!("find step by agent and session: {e}"))
    }

    pub fn find_step_by_directive(
        &self,
        directive_id: &str,
    ) -> Result<Option<WorkTaskStepRecord>, String> {
        let did = directive_id.trim();
        if did.is_empty() {
            return Ok(None);
        }
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let sql = format!(
            "SELECT {SELECT_STEP_COLS} FROM work_task_steps
             WHERE bound_directive_id = ?1
             ORDER BY updated_at DESC LIMIT 1"
        );
        conn.query_row(&sql, params![did], row_to_step)
            .optional()
            .map_err(|e| format!("find step by directive: {e}"))
    }

    pub fn find_step_by_job(&self, job_id: &str) -> Result<Option<WorkTaskStepRecord>, String> {
        let jid = job_id.trim();
        if jid.is_empty() {
            return Ok(None);
        }
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let sql = format!(
            "SELECT {SELECT_STEP_COLS} FROM work_task_steps
             WHERE bound_job_id = ?1
             ORDER BY updated_at DESC LIMIT 1"
        );
        conn.query_row(&sql, params![jid], row_to_step)
            .optional()
            .map_err(|e| format!("find step by job: {e}"))
    }

    pub fn find_step_by_worktree(
        &self,
        worktree_id: &str,
    ) -> Result<Option<WorkTaskStepRecord>, String> {
        let wid = worktree_id.trim();
        if wid.is_empty() {
            return Ok(None);
        }
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let sql = format!(
            "SELECT {SELECT_STEP_COLS} FROM work_task_steps
             WHERE bound_worktree_id = ?1
             ORDER BY updated_at DESC LIMIT 1"
        );
        conn.query_row(&sql, params![wid], row_to_step)
            .optional()
            .map_err(|e| format!("find step by worktree: {e}"))
    }

    /// Fallback lookup when a `delegate_agent` step (e.g. `proj-astmora` fixing an evolution/bugfix
    /// ticket) spawned a background fork worktree and reported `directive_report(done)` before the
    /// fork finished: finds the most recent unbound `delegate_agent` step for that agent within
    /// the last 2 hours so the completed `ReadyForReview` worktree still enters Hub review -> `dev`.
    pub fn find_recent_unbound_delegate_step_for_agent(
        &self,
        agent_id: &str,
    ) -> Result<Option<WorkTaskStepRecord>, String> {
        let aid = agent_id.trim();
        if aid.is_empty() {
            return Ok(None);
        }
        let cutoff = (Utc::now() - chrono::Duration::hours(2)).to_rfc3339();
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let sql = format!(
            "SELECT {SELECT_STEP_COLS}
             FROM work_task_steps s
             WHERE s.executor_kind = 'delegate_agent'
               AND s.target_agent_id = ?1
               AND (s.bound_worktree_id IS NULL OR s.bound_worktree_id = '')
               AND s.status IN ('running', 'pending', 'done')
               AND s.updated_at >= ?2
               AND EXISTS (
                   SELECT 1 FROM work_tasks t
                   WHERE t.id = s.task_id
                     AND t.kind IN ('evolution', 'bugfix')
                     AND t.status != 'cancelled'
               )
             ORDER BY s.updated_at DESC
             LIMIT 1"
        );
        conn.query_row(&sql, params![aid, cutoff], row_to_step)
            .optional()
            .map_err(|e| format!("find recent unbound delegate step: {e}"))
    }

    /// Finds the most recent active task originated from or bound to `session_id` (used to auto-link
    /// bug reports or newly opened background forks back to their parent task).
    pub fn find_active_task_for_session(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<Option<(WorkTaskRecord, Option<WorkTaskStepRecord>)>, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let step_sql = format!(
            "SELECT {SELECT_STEP_COLS_QUALIFIED}
             FROM work_task_steps s
             INNER JOIN work_tasks t ON t.id = s.task_id
             WHERE s.bound_session_id = ?1
               AND s.status IN ('running', 'pending', 'blocked')
               AND (
                 (COALESCE(s.target_agent_id, '') != '' AND s.target_agent_id = ?2)
                 OR (COALESCE(s.target_agent_id, '') = '' AND (t.owner_agent_id = ?2 OR t.origin_agent_id = ?2))
               )
             ORDER BY s.updated_at DESC LIMIT 1"
        );
        if let Some(step) = conn
            .query_row(&step_sql, params![session_id, agent_id], row_to_step)
            .optional()
            .map_err(|e| format!("find active step for session: {e}"))?
        {
            if let Some(task) = Self::get_task_locked(&conn, &step.task_id)? {
                if !matches!(task.status.as_str(), "done" | "cancelled") {
                    return Ok(Some((task, Some(step))));
                }
            }
        }
        let task_sql = format!(
            "SELECT {SELECT_TASK_COLS} FROM work_tasks
             WHERE origin_agent_id = ?1 AND origin_session_id = ?2
               AND status IN ('queued', 'running', 'blocked')
             ORDER BY updated_at DESC LIMIT 1"
        );
        if let Some(task) = conn
            .query_row(&task_sql, params![agent_id, session_id], row_to_task)
            .optional()
            .map_err(|e| format!("find active task for origin session: {e}"))?
        {
            return Ok(Some((task, None)));
        }
        Ok(None)
    }

    pub fn add_retrospective(
        &self,
        task_id: &str,
        input: AddRetrospectiveInput,
        actor_kind: &str,
        actor_id: &str,
        actor_label: &str,
    ) -> Result<WorkTaskRetrospectiveRecord, String> {
        let title = input.title.trim();
        if title.is_empty() {
            return Err("retrospective title cannot be empty".to_owned());
        }
        let id = format!("ret_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let kind = normalize_retro_kind(input.kind.as_deref());
        let severity = normalize_risk(input.severity.as_deref());
        let detail = input.detail.as_deref().unwrap_or("").trim().to_owned();
        let evidence = input.evidence.unwrap_or_else(|| json!({}));
        let ev_json = serde_json::to_string(&evidence).unwrap_or_else(|_| "{}".to_owned());
        let now = Utc::now().to_rfc3339();

        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let task = Self::get_task_locked(&conn, task_id)?
            .ok_or_else(|| format!("task not found: {task_id}"))?;
        conn.execute(
            "INSERT INTO work_task_retrospectives
             (id, task_id, step_id, kind, severity, title, detail, evidence_json, auto_captured, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                &id,
                &task.id,
                input.step_id.as_deref().filter(|s| !s.trim().is_empty()),
                &kind,
                &severity,
                title,
                &detail,
                &ev_json,
                i64::from(input.auto_captured),
                &now,
            ],
        )
        .map_err(|e| format!("insert retrospective: {e}"))?;

        let _ = Self::append_event_locked(
            &conn,
            &task.id,
            input.step_id.as_deref(),
            "retro_added",
            actor_kind,
            actor_id,
            actor_label,
            &format!("记录问题复盘 [{kind}]：{title}"),
            json!({ "retro_id": id, "kind": kind, "severity": severity }),
        );

        Ok(WorkTaskRetrospectiveRecord {
            id,
            task_id: task.id,
            step_id: input.step_id.filter(|s| !s.trim().is_empty()),
            kind,
            severity,
            title: title.to_owned(),
            detail,
            evidence,
            auto_captured: input.auto_captured,
            evolved_gene_id: None,
            spawned_task_id: None,
            consumed_at: None,
            created_at: now,
        })
    }

    pub fn link_retrospective_spawned_task(
        &self,
        retro_id: &str,
        spawned_task_id: &str,
    ) -> Result<(), String> {
        let now = Utc::now().to_rfc3339();
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        conn.execute(
            "UPDATE work_task_retrospectives SET spawned_task_id = ?2, consumed_at = ?3 WHERE id = ?1",
            params![retro_id, spawned_task_id, now],
        )
        .map_err(|e| format!("link retrospective spawned_task_id: {e}"))?;
        Ok(())
    }

    pub fn list_unconsumed_retrospectives(
        &self,
        limit: usize,
    ) -> Result<Vec<WorkTaskRetrospectiveRecord>, String> {
        let cap = limit.clamp(1, 50) as i64;
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        let mut stmt = conn
            .prepare(
                "SELECT id, task_id, step_id, kind, severity, title, detail, evidence_json,
                        auto_captured, evolved_gene_id, spawned_task_id, consumed_at, created_at
                 FROM work_task_retrospectives
                 WHERE consumed_at IS NULL
                 ORDER BY created_at DESC LIMIT ?1",
            )
            .map_err(|e| format!("prepare unconsumed retros: {e}"))?;
        let rows = stmt
            .query_map(params![cap], row_to_retro)
            .map_err(|e| format!("query unconsumed retros: {e}"))?
            .filter_map(|r| r.ok())
            .collect();
        Ok(rows)
    }

    pub fn append_event(
        &self,
        task_id: &str,
        step_id: Option<&str>,
        event_type: &str,
        actor_kind: &str,
        actor_id: &str,
        actor_label: &str,
        message: &str,
        payload: Value,
    ) -> Result<(), String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        Self::append_event_locked(
            &conn,
            task_id,
            step_id,
            event_type,
            actor_kind,
            actor_id,
            actor_label,
            message,
            payload,
        )
    }

    /// Idempotently migrates legacy `feedback_triage_records` and active `evolution_proposals`
    /// into `work_tasks`, then cleans up the retired `lgrp_feedback_triage` built-in group.
    pub fn migrate_legacy_and_cleanup_feedback_group(&self) -> Result<LegacyMigrationReport, String> {
        let mut report = LegacyMigrationReport::default();
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;

        let has_table = |name: &str| -> bool {
            conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                params![name],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
                != 0
        };

        // 1. Migrate legacy `feedback_triage_records` -> `work_tasks` (kind = 'bugfix')
        if has_table("feedback_triage_records") {
            let mut stmt = conn
                .prepare(
                    "SELECT id, fingerprint, category, severity, title, detail, reporter_agent_id,
                            reporter_name, project, hit_count, status, triage_level, assigned_agent_id,
                            resolution_summary, created_at, last_seen_at, resolved_at
                     FROM feedback_triage_records
                     ORDER BY created_at ASC",
                )
                .map_err(|e| format!("prepare migrate feedback: {e}"))?;
            let rows: Vec<_> = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, i64>(9)?,
                        r.get::<_, String>(10)?,
                        r.get::<_, String>(11)?,
                        r.get::<_, String>(12)?,
                        r.get::<_, String>(13)?,
                        r.get::<_, String>(14)?,
                        r.get::<_, String>(15)?,
                        r.get::<_, Option<String>>(16)?,
                    ))
                })
                .map_err(|e| format!("query migrate feedback: {e}"))?
                .filter_map(|r| r.ok())
                .collect();

            for (
                fb_id,
                fp,
                category,
                severity,
                title,
                detail,
                reporter_id,
                reporter_name,
                project,
                hit_count,
                fb_status,
                triage_level,
                assigned_agent_id,
                resolution_summary,
                created_at,
                last_seen_at,
                resolved_at,
            ) in rows
            {
                let legacy_ref = format!("fb:{fb_id}");
                let exists: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM work_tasks WHERE legacy_ref = ?1)",
                        params![&legacy_ref],
                        |r| r.get::<_, i64>(0),
                    )
                    .unwrap_or(0)
                    != 0;
                if exists {
                    continue;
                }
                let mapped_status = match fb_status.as_str() {
                    "resolved" => "done",
                    "dismissed" => "cancelled",
                    "in_progress" => "running",
                    "triaged" => "queued",
                    _ => "queued",
                };
                let owner = if assigned_agent_id.trim().is_empty() {
                    HUB_AGENT_ID.to_owned()
                } else {
                    assigned_agent_id.trim().to_owned()
                };
                let priority = normalize_priority(Some(&severity));
                let task_id = format!("tsk_{}", &Uuid::new_v4().simple().to_string()[..12]);
                let code = Self::next_task_code_locked(&conn)?;
                let meta = json!({
                    "legacy_feedback_id": fb_id,
                    "legacy_category": category,
                    "triage_level": triage_level,
                    "project": project,
                    "reporter_name": reporter_name,
                })
                .to_string();
                conn.execute(
                    "INSERT INTO work_tasks (
                        id, code, kind, source, title, goal, acceptance_criteria, status, priority,
                        risk_level, approval_state, owner_agent_id, origin_agent_id, origin_session_id,
                        work_dir, parent_task_id, parent_step_id, blocks_parent, fingerprint, hit_count,
                        supersedes_gene_id, legacy_ref, summary, metadata_json, created_at, updated_at, completed_at
                     ) VALUES (
                        ?1, ?2, 'bugfix', 'legacy_migration', ?3, ?4, '', ?5, ?6,
                        'low', 'not_required', ?7, ?8, '',
                        ?9, NULL, NULL, 0, ?10, ?11,
                        NULL, ?12, ?13, ?14, ?15, ?16, ?17
                     )",
                    params![
                        &task_id,
                        &code,
                        &title,
                        &detail,
                        mapped_status,
                        &priority,
                        &owner,
                        &reporter_id,
                        &project,
                        &fp,
                        hit_count,
                        &legacy_ref,
                        &resolution_summary,
                        &meta,
                        &created_at,
                        &last_seen_at,
                        &resolved_at,
                    ],
                )
                .map_err(|e| format!("insert migrated feedback task: {e}"))?;

                let step_id = format!("stp_{}", &Uuid::new_v4().simple().to_string()[..10]);
                let step_status = match mapped_status {
                    "done" => "done",
                    "cancelled" => "skipped",
                    "running" => "running",
                    _ => "pending",
                };
                conn.execute(
                    "INSERT INTO work_task_steps (
                        id, task_id, seq, title, detail, executor_kind, target_agent_id, executor_role,
                        use_worktree, depends_on_json, status, output_summary, created_at, updated_at
                     ) VALUES (?1, ?2, 1, '排查与修复验证', ?3, 'delegate_agent', ?4, 'brain_ops', 1, '[]', ?5, ?6, ?7, ?8)",
                    params![
                        &step_id,
                        &task_id,
                        &detail,
                        &owner,
                        step_status,
                        &resolution_summary,
                        &created_at,
                        &last_seen_at,
                    ],
                )
                .map_err(|e| format!("insert migrated feedback step: {e}"))?;

                report.migrated_feedback += 1;
            }
        }

        // 2. Migrate legacy `evolution_proposals` -> `work_tasks` (kind = 'evolution')
        if has_table("evolution_proposals") {
            let mut stmt = conn
                .prepare(
                    "SELECT id, category, title, summary, evidence_markdown, action_plan,
                            target_agent_id, work_dir, expected_benefit, risk_level, status,
                            linked_job_id, supersedes_gene_id, outcome_summary, created_at,
                            updated_at, completed_at
                     FROM evolution_proposals
                     ORDER BY created_at ASC",
                )
                .map_err(|e| format!("prepare migrate proposals: {e}"))?;
            let rows: Vec<_> = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, String>(9)?,
                        r.get::<_, String>(10)?,
                        r.get::<_, Option<String>>(11)?,
                        r.get::<_, Option<String>>(12)?,
                        r.get::<_, String>(13)?,
                        r.get::<_, String>(14)?,
                        r.get::<_, String>(15)?,
                        r.get::<_, Option<String>>(16)?,
                    ))
                })
                .map_err(|e| format!("query migrate proposals: {e}"))?
                .filter_map(|r| r.ok())
                .collect();

            for (
                prop_id,
                category,
                title,
                summary,
                evidence_md,
                action_plan,
                target_agent_id,
                work_dir,
                expected_benefit,
                risk_level,
                prop_status,
                linked_job_id,
                supersedes_gene_id,
                outcome_summary,
                created_at,
                updated_at,
                completed_at,
            ) in rows
            {
                let legacy_ref = format!("prop:{prop_id}");
                let exists: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM work_tasks WHERE legacy_ref = ?1)",
                        params![&legacy_ref],
                        |r| r.get::<_, i64>(0),
                    )
                    .unwrap_or(0)
                    != 0;
                if exists {
                    continue;
                }
                let (mapped_status, approval_state) = match prop_status.as_str() {
                    "pending" | "deferred" => ("blocked", "pending"),
                    "approved" => ("running", "approved"),
                    "executed" => ("review", "approved"),
                    "verified" => ("done", "approved"),
                    "dismissed" => ("cancelled", "rejected"),
                    "failed" | "verification_failed" => ("blocked", "approved"),
                    _ => ("queued", "not_required"),
                };
                let task_id = format!("tsk_{}", &Uuid::new_v4().simple().to_string()[..12]);
                let code = Self::next_task_code_locked(&conn)?;
                let owner = if target_agent_id.trim().is_empty() {
                    HUB_AGENT_ID.to_owned()
                } else {
                    target_agent_id.trim().to_owned()
                };
                let goal = if action_plan.trim().is_empty() {
                    summary.clone()
                } else {
                    format!("{}\n\n## 执行方案\n{}", summary.trim(), action_plan.trim())
                };
                let meta = json!({
                    "legacy_proposal_id": prop_id,
                    "proposal_category": category,
                    "expected_benefit": expected_benefit,
                    "evidence_markdown": evidence_md,
                })
                .to_string();
                conn.execute(
                    "INSERT INTO work_tasks (
                        id, code, kind, source, title, goal, acceptance_criteria, status, priority,
                        risk_level, approval_state, owner_agent_id, origin_agent_id, origin_session_id,
                        work_dir, parent_task_id, parent_step_id, blocks_parent, fingerprint, hit_count,
                        supersedes_gene_id, legacy_ref, summary, metadata_json, created_at, updated_at, completed_at
                     ) VALUES (
                        ?1, ?2, 'evolution', 'backbrain_evolution', ?3, ?4, ?5, ?6, 'p2',
                        ?7, ?8, ?9, 'intelligence-hub', 'brain-ops',
                        ?10, NULL, NULL, 0, '', 1,
                        ?11, ?12, ?13, ?14, ?15, ?16, ?17
                     )",
                    params![
                        &task_id,
                        &code,
                        &title,
                        &goal,
                        &expected_benefit,
                        mapped_status,
                        normalize_risk(Some(&risk_level)),
                        approval_state,
                        &owner,
                        &work_dir,
                        &supersedes_gene_id,
                        &legacy_ref,
                        &outcome_summary,
                        &meta,
                        &created_at,
                        &updated_at,
                        &completed_at,
                    ],
                )
                .map_err(|e| format!("insert migrated proposal task: {e}"))?;

                let step_id = format!("stp_{}", &Uuid::new_v4().simple().to_string()[..10]);
                let step_status = match mapped_status {
                    "done" => "done",
                    "cancelled" => "skipped",
                    "review" => "review",
                    "running" => "running",
                    _ => "pending",
                };
                conn.execute(
                    "INSERT INTO work_task_steps (
                        id, task_id, seq, title, detail, executor_kind, target_agent_id, executor_role,
                        use_worktree, depends_on_json, status, bound_job_id, output_summary, created_at, updated_at
                     ) VALUES (?1, ?2, 1, '落实进化优化并验证', ?3, 'delegate_agent', ?4, 'forge', 1, '[]', ?5, ?6, ?7, ?8, ?9)",
                    params![
                        &step_id,
                        &task_id,
                        &action_plan,
                        &owner,
                        step_status,
                        &linked_job_id,
                        &outcome_summary,
                        &created_at,
                        &updated_at,
                    ],
                )
                .map_err(|e| format!("insert migrated proposal step: {e}"))?;

                if !evidence_md.trim().is_empty() {
                    let ret_id = format!("ret_{}", &Uuid::new_v4().simple().to_string()[..12]);
                    let _ = conn.execute(
                        "INSERT INTO work_task_retrospectives
                         (id, task_id, step_id, kind, severity, title, detail, evidence_json, auto_captured, created_at)
                         VALUES (?1, ?2, ?3, 'optimization', ?4, '后脑巡检证据', ?5, '{}', 1, ?6)",
                        params![
                            &ret_id,
                            &task_id,
                            &step_id,
                            normalize_risk(Some(&risk_level)),
                            &evidence_md,
                            &created_at,
                        ],
                    );
                }

                report.migrated_proposals += 1;
            }
        }

        // 3. Clean up retired built-in group `lgrp_feedback_triage` after records are safely migrated.
        if has_table("local_groups") {
            let deleted = conn
                .execute(
                    "DELETE FROM local_groups WHERE id = ?1",
                    params![BUILTIN_FEEDBACK_GROUP_ID],
                )
                .unwrap_or(0);
            if deleted > 0 {
                report.feedback_group_cleaned = true;
            }
            for tbl in [
                "local_group_agents",
                "local_group_events",
                "local_group_files",
                "group_agent_settings",
                "group_agent_cursors",
                "group_agent_memberships",
            ] {
                if has_table(tbl) {
                    let sql = format!("DELETE FROM {tbl} WHERE group_id = ?1");
                    let _ = conn.execute(&sql, params![BUILTIN_FEEDBACK_GROUP_ID]);
                }
            }
        }

        // Purge legacy `window_attention` orphan rows now that Window Attention is retired.
        if has_table("window_attention") {
            let _ = conn.execute("DELETE FROM window_attention", []);
        }

        Ok(report)
    }

    fn complete_preceding_triage_steps_locked(
        conn: &Connection,
        task_id: &str,
        before_seq: i64,
        summary: Option<&str>,
        now: &str,
    ) -> Result<usize, String> {
        let note = summary
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("中枢已完成分诊并转交后续执行步骤");
        let changed = conn
            .execute(
                "UPDATE work_task_steps
                 SET status = 'done',
                     output_summary = CASE WHEN TRIM(output_summary) = '' THEN ?3 ELSE output_summary END,
                     finished_at = COALESCE(finished_at, ?4),
                     updated_at = ?4
                 WHERE task_id = ?1
                   AND seq < ?2
                   AND status = 'pending'
                   AND target_agent_id = ?5
                   AND use_worktree = 0",
                params![task_id, before_seq, note, now, HUB_AGENT_ID],
            )
            .map_err(|e| format!("complete preceding triage steps: {e}"))?;
        Ok(changed)
    }

    /// Auto-completes any preceding Hub triage step (`seq < before_seq`, `status == 'pending'`,
    /// `target_agent_id == intelligence-hub`, `use_worktree == 0`) so downstream fix/merge steps
    /// do not leave the task permanently stuck in `running`.
    pub fn complete_preceding_triage_steps(
        &self,
        task_id: &str,
        before_seq: i64,
        summary: Option<&str>,
    ) -> Result<usize, String> {
        let now = Utc::now().to_rfc3339();
        let conn = self
            .db
            .lock()
            .map_err(|_| "work_tasks sqlite mutex poisoned")?;
        Self::complete_preceding_triage_steps_locked(&conn, task_id, before_seq, summary, &now)
    }

    /// Startup / maintenance recovery for orphaned `running` task steps and tasks whose backing
    /// session, directive, or autonomy job is no longer active (e.g. after a server restart or
    /// worker timeout) so finished/crashed items never linger indefinitely in `running`.
    pub fn recover_stale_running_tasks(
        &self,
        stale_after_mins: i64,
        ready_worktrees: &HashSet<String>,
    ) -> Result<usize, String> {
        let conn = self.db.lock().map_err(|_| "db mutex poisoned".to_owned())?;
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let cutoff = (now - chrono::Duration::minutes(stale_after_mins.max(1))).to_rfc3339();

        let has_table = |name: &str| -> bool {
            conn.query_row(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
                params![name],
                |r| r.get::<_, i64>(0),
            )
            .is_ok()
        };
        let has_directives = has_table("hub_directives");
        let has_jobs = has_table("jobs");

        let directive_is_live = |dir_id: &str| -> bool {
            if !has_directives || dir_id.trim().is_empty() {
                return false;
            }
            conn.query_row(
                "SELECT status FROM hub_directives WHERE id = ?1",
                params![dir_id],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .is_some_and(|st| matches!(st.as_str(), "queued" | "running"))
        };
        let job_is_live = |job_id: &str| -> bool {
            if !has_jobs || job_id.trim().is_empty() {
                return false;
            }
            conn.query_row(
                "SELECT status FROM jobs WHERE id = ?1",
                params![job_id],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .is_some_and(|st| matches!(st.as_str(), "queued" | "running" | "verifying"))
        };

        // Never touch steps belonging to already-terminal (`done`/`cancelled`) tasks.
        let stale_steps: Vec<(String, String, Option<String>, Option<String>, Option<String>)> = {
            let mut stmt = conn
                .prepare(
                    "SELECT s.id, s.task_id, s.bound_directive_id, s.bound_job_id, s.bound_worktree_id
                     FROM work_task_steps s
                     JOIN work_tasks t ON t.id = s.task_id
                     WHERE s.status = 'running'
                       AND s.updated_at < ?1
                       AND t.status NOT IN ('done', 'cancelled')",
                )
                .map_err(|e| format!("query stale running steps: {e}"))?;
            let rows = stmt
                .query_map(params![cutoff], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                    ))
                })
                .map_err(|e| format!("map stale running steps: {e}"))?;
            rows.filter_map(Result::ok).collect()
        };

        let mut touched_tasks: HashSet<String> = HashSet::new();
        let mut recovered = 0usize;
        for (step_id, task_id, dir_id, job_id, wt_id) in stale_steps {
            if dir_id.as_deref().is_some_and(&directive_is_live)
                || job_id.as_deref().is_some_and(&job_is_live)
            {
                continue;
            }
            if wt_id.as_deref().is_some_and(|w| ready_worktrees.contains(w)) {
                let _ = conn.execute(
                    "UPDATE work_task_steps
                     SET status = 'review',
                         updated_at = ?2
                     WHERE id = ?1",
                    params![step_id, now_str],
                );
                let _ = Self::append_event_locked(
                    &conn,
                    &task_id,
                    Some(&step_id),
                    "step_recovered_to_review",
                    "system",
                    "task-center",
                    "任务中心",
                    "检测到隔离分支改动已就绪，自动恢复为待验收",
                    json!({ "recovered_at": now_str, "worktree_id": wt_id }),
                );
                touched_tasks.insert(task_id);
                recovered += 1;
                continue;
            }
            let _ = conn.execute(
                "UPDATE work_task_steps
                 SET status = 'blocked',
                     error_message = CASE
                         WHEN TRIM(error_message) = '' THEN '执行窗口已中断或失联，服务重启后自动回收，可重新派发或关闭'
                         ELSE error_message
                     END,
                     updated_at = ?2
                 WHERE id = ?1",
                params![step_id, now_str],
            );
            let _ = Self::append_event_locked(
                &conn,
                &task_id,
                Some(&step_id),
                "step_stale_recovered",
                "system",
                "task-center",
                "任务中心",
                "检测到运行中步骤已失联/超时，已自动回收为阻塞态以便重新派发或收口",
                json!({ "recovered_at": now_str }),
            );
            touched_tasks.insert(task_id);
            recovered += 1;
        }

        for task_id in &touched_tasks {
            let _ = Self::recompute_task_status_locked(&conn, task_id, ready_worktrees);
        }

        // Also recover top-level tasks stuck in `running` that have no live running steps.
        let orphan_tasks: Vec<String> = {
            let mut stmt = conn
                .prepare(
                    "SELECT t.id FROM work_tasks t
                     WHERE t.status = 'running'
                       AND t.updated_at < ?1
                       AND NOT EXISTS (
                           SELECT 1 FROM work_task_steps s
                           WHERE s.task_id = t.id AND s.status = 'running'
                       )",
                )
                .map_err(|e| format!("query stale running tasks: {e}"))?;
            let rows = stmt
                .query_map(params![cutoff], |r| r.get::<_, String>(0))
                .map_err(|e| format!("map stale running tasks: {e}"))?;
            rows.filter_map(Result::ok).collect()
        };

        for task_id in orphan_tasks {
            if touched_tasks.contains(&task_id) {
                continue;
            }
            let steps = Self::list_steps_locked(&conn, &task_id).unwrap_or_default();
            // 1) If a ready-for-review worktree exists on any non-done step, promote to review.
            let mut promoted_ready = false;
            for step in &steps {
                if step.status != "done"
                    && step
                        .bound_worktree_id
                        .as_deref()
                        .is_some_and(|w| ready_worktrees.contains(w))
                {
                    let _ = conn.execute(
                        "UPDATE work_task_steps SET status = 'review', updated_at = ?2 WHERE id = ?1",
                        params![&step.id, &now_str],
                    );
                    promoted_ready = true;
                }
            }
            if promoted_ready {
                let _ = Self::recompute_task_status_locked(&conn, &task_id, ready_worktrees);
                recovered += 1;
                continue;
            }

            // 2) If all downstream work is already done and only a preceding Hub triage step was
            //    left `pending`, auto-close the triage step so the task settles to `done` cleanly.
            let max_done_seq = steps
                .iter()
                .filter(|s| s.status == "done")
                .map(|s| s.seq)
                .max();
            let pending_steps: Vec<&WorkTaskStepRecord> =
                steps.iter().filter(|s| s.status == "pending").collect();
            if let Some(done_seq) = max_done_seq {
                if !pending_steps.is_empty()
                    && pending_steps.iter().all(|s| {
                        s.seq < done_seq && s.target_agent_id == HUB_AGENT_ID && !s.use_worktree
                    })
                {
                    let _ = Self::complete_preceding_triage_steps_locked(
                        &conn,
                        &task_id,
                        done_seq,
                        None,
                        &now_str,
                    );
                    let _ = Self::recompute_task_status_locked(&conn, &task_id, ready_worktrees);
                    recovered += 1;
                    continue;
                }
            }

            let _ = conn.execute(
                "UPDATE work_tasks
                 SET status = 'blocked',
                     summary = CASE
                         WHEN TRIM(summary) = '' THEN '原后台执行进程已结束或失联，已自动回收以便复核或重派'
                         ELSE summary
                     END,
                     updated_at = ?2
                 WHERE id = ?1",
                params![task_id, now_str],
            );
            let _ = Self::append_event_locked(
                &conn,
                &task_id,
                None,
                "task_stale_recovered",
                "system",
                "task-center",
                "任务中心",
                "检测到任务长时间滞留进行中且无活跃执行步骤，已自动回收为待处理/阻塞态",
                json!({ "recovered_at": now_str }),
            );
            recovered += 1;
        }

        Ok(recovered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use astmora_core::domain::open_shared_in_memory;

    #[test]
    fn task_steps_aggregate_status_and_child_unblocks_parent() {
        let db = open_shared_in_memory().unwrap();
        let store = WorkTaskStore::open(db).unwrap();

        let parent = store
            .create_task(CreateWorkTaskInput {
                title: "做一个手机商城".into(),
                goal: Some("完成商品浏览、购物车与下单".into()),
                kind: Some("delivery".into()),
                steps: vec![
                    CreateWorkTaskStepInput {
                        title: "需求梳理".into(),
                        executor_kind: Some("current_window".into()),
                        ..Default::default()
                    },
                    CreateWorkTaskStepInput {
                        title: "后端 API".into(),
                        executor_kind: Some("delegate_agent".into()),
                        target_agent_id: Some("software-lead".into()),
                        use_worktree: Some(true),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(parent.task.code, "T-1");
        assert_eq!(parent.task.status, "queued");
        assert_eq!(parent.steps.len(), 2);

        // Step 1 finishes -> parent moves to running (step 2 still pending)
        let (_, t) = store
            .update_step(
                &parent.steps[0].id,
                UpdateWorkTaskStepInput {
                    status: Some("done".into()),
                    ..Default::default()
                },
                &HashSet::new(),
                "agent",
                "intelligence-hub",
                "智能中枢",
                None,
            )
            .unwrap();
        assert_eq!(t.status, "running");

        // Spawn blocking bugfix child on step 2 -> parent becomes blocked
        let child = store
            .create_task(CreateWorkTaskInput {
                title: "修复编译报错".into(),
                kind: Some("bugfix".into()),
                parent_task_id: Some(parent.task.id.clone()),
                parent_step_id: Some(parent.steps[1].id.clone()),
                blocks_parent: Some(true),
                steps: vec![CreateWorkTaskStepInput {
                    title: "修复并跑测".into(),
                    executor_kind: Some("ephemeral_window".into()),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(store.get_task(&parent.task.id).unwrap().unwrap().status, "blocked");

        // Finish child -> parent step 2 unblocks back to pending, parent resumes running
        let (_, child_done) = store
            .update_step(
                &child.steps[0].id,
                UpdateWorkTaskStepInput {
                    status: Some("done".into()),
                    ..Default::default()
                },
                &HashSet::new(),
                "agent",
                "proj-astmora",
                "Astmora 专家",
                None,
            )
            .unwrap();
        assert_eq!(child_done.status, "done");
        assert_eq!(store.get_task(&parent.task.id).unwrap().unwrap().status, "running");

        // Step 2 produces worktree -> review
        let mut ready = HashSet::new();
        ready.insert("wt-mall-1".to_owned());
        let (_, t_rev) = store
            .update_step(
                &parent.steps[1].id,
                UpdateWorkTaskStepInput {
                    status: Some("review".into()),
                    bound_worktree_id: Some("wt-mall-1".into()),
                    ..Default::default()
                },
                &ready,
                "system",
                "",
                "系统",
                None,
            )
            .unwrap();
        assert_eq!(t_rev.status, "review");

        // Merge clears review -> done
        let (_, t_done) = store
            .update_step(
                &parent.steps[1].id,
                UpdateWorkTaskStepInput {
                    status: Some("done".into()),
                    ..Default::default()
                },
                &HashSet::new(),
                "user",
                "owner",
                "主人",
                Some("已一键合入分支"),
            )
            .unwrap();
        assert_eq!(t_done.status, "done");
        assert!(t_done.completed_at.is_some());
    }

    #[test]
    fn recover_stale_running_tasks_unblocks_orphans_and_keeps_fresh_ones() {
        let db = open_shared_in_memory().unwrap();
        let store = WorkTaskStore::open(db.clone()).unwrap();

        let stale = store
            .create_task(CreateWorkTaskInput {
                title: "历史卡死任务".into(),
                steps: vec![CreateWorkTaskStepInput {
                    title: "后台步骤".into(),
                    status: Some("running".into()),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
        let fresh = store
            .create_task(CreateWorkTaskInput {
                title: "刚刚启动的新任务".into(),
                steps: vec![CreateWorkTaskStepInput {
                    title: "新步骤".into(),
                    status: Some("running".into()),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();

        // Backdate `stale` to 2 hours ago while keeping `fresh` at now.
        let old_ts = (Utc::now() - chrono::Duration::hours(2)).to_rfc3339();
        {
            let conn = db.lock().unwrap();
            conn.execute(
                "UPDATE work_task_steps SET updated_at = ?2 WHERE task_id = ?1",
                params![stale.task.id, old_ts],
            )
            .unwrap();
            conn.execute(
                "UPDATE work_tasks SET status = 'running', updated_at = ?2 WHERE id = ?1",
                params![stale.task.id, old_ts],
            )
            .unwrap();
        }

        let recovered = store
            .recover_stale_running_tasks(15, &HashSet::new())
            .unwrap();
        assert_eq!(recovered, 1);

        let stale_after = store.get_task_detail(&stale.task.id).unwrap().unwrap();
        assert_eq!(stale_after.task.status, "blocked");
        assert_eq!(stale_after.steps[0].status, "blocked");
        assert!(stale_after
            .events
            .iter()
            .any(|e| e.event_type == "step_stale_recovered"));

        let fresh_after = store.get_task_detail(&fresh.task.id).unwrap().unwrap();
        assert_eq!(fresh_after.task.status, "running");
        assert_eq!(fresh_after.steps[0].status, "running");
    }

    #[test]
    fn discard_cleanup_note_keeps_done_step_while_rework_reopens_it() {
        let db = open_shared_in_memory().unwrap();
        let store = WorkTaskStore::open(db).unwrap();
        let created = store
            .create_task(CreateWorkTaskInput {
                title: "已合入后清理分支".into(),
                steps: vec![CreateWorkTaskStepInput {
                    title: "实现并合入".into(),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
        let (_, done_task) = store
            .update_step(
                &created.steps[0].id,
                UpdateWorkTaskStepInput {
                    status: Some("done".into()),
                    ..Default::default()
                },
                &HashSet::new(),
                "agent",
                "proj-astmora",
                "Astmora 专家",
                None,
            )
            .unwrap();
        assert_eq!(done_task.status, "done");
        assert_eq!(
            store
                .get_task_detail(&created.task.id)
                .unwrap()
                .unwrap()
                .steps[0]
                .status,
            "done"
        );

        // Cleanup audit only: a non-empty discard note must not reopen the step.
        store
            .append_event(
                &created.task.id,
                Some(&created.steps[0].id),
                "worktree_discarded",
                "user",
                "owner",
                "主人",
                "已丢弃隔离分支 `wt-merged`：清理已合入分支",
                serde_json::json!({ "worktree_id": "wt-merged", "intent": "cleanup" }),
            )
            .unwrap();
        let after_cleanup = store.get_task_detail(&created.task.id).unwrap().unwrap();
        assert_eq!(after_cleanup.steps[0].status, "done");
        assert_eq!(after_cleanup.task.status, "done");
        assert!(after_cleanup
            .events
            .iter()
            .any(|e| e.event_type == "worktree_discarded"));

        let (_, reopened) = store
            .update_step(
                &created.steps[0].id,
                UpdateWorkTaskStepInput {
                    status: Some("pending".into()),
                    error_message: Some("审查不通过".into()),
                    ..Default::default()
                },
                &HashSet::new(),
                "user",
                "owner",
                "主人",
                Some("已丢弃分支并打回重修"),
            )
            .unwrap();
        let after_rework = store.get_task_detail(&created.task.id).unwrap().unwrap();
        // A single pending step (nothing else done/running) aggregates to queued,
        // which is still an open rework — not the previous done status.
        assert_eq!(after_rework.steps[0].status, "pending");
        assert_eq!(after_rework.steps[0].error_message, "审查不通过");
        assert_eq!(reopened.status, "queued");
        assert_eq!(after_rework.task.status, "queued");
        assert_ne!(after_rework.task.status, "done");
    }

    #[test]
    fn stale_recovery_preserves_done_tasks_promotes_ready_worktrees_and_closes_triage_steps() {
        let db = open_shared_in_memory().unwrap();
        let store = WorkTaskStore::open(db.clone()).unwrap();

        // 1) Closing a task as `done` settles dangling `running` / `pending` steps and
        //    stale recovery must NEVER revert a `done` task back into `blocked`.
        let t_done = store
            .create_task(CreateWorkTaskInput {
                title: "已完结任务不可回滚".into(),
                steps: vec![
                    CreateWorkTaskStepInput {
                        title: "中枢分诊与根因排查".into(),
                        target_agent_id: Some(HUB_AGENT_ID.into()),
                        use_worktree: Some(false),
                        ..Default::default()
                    },
                    CreateWorkTaskStepInput {
                        title: "专家修复".into(),
                        target_agent_id: Some("proj-astmora".into()),
                        use_worktree: Some(true),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            })
            .unwrap();
        store
            .update_step(
                &t_done.steps[1].id,
                UpdateWorkTaskStepInput {
                    status: Some("running".into()),
                    ..Default::default()
                },
                &HashSet::new(),
                "agent",
                "proj-astmora",
                "专家",
                None,
            )
            .unwrap();
        store
            .update_task(
                &t_done.task.id,
                UpdateWorkTaskInput {
                    status: Some("done".into()),
                    ..Default::default()
                },
                "agent",
                HUB_AGENT_ID,
                "中枢",
            )
            .unwrap();

        // 2) Stale running step with a ReadyForReview worktree recovers to `review`, not `blocked`.
        let t_ready = store
            .create_task(CreateWorkTaskInput {
                title: "分支已就绪应恢复待验收".into(),
                steps: vec![CreateWorkTaskStepInput {
                    title: "隔离修复".into(),
                    target_agent_id: Some("proj-astmora".into()),
                    use_worktree: Some(true),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
        store
            .update_step(
                &t_ready.steps[0].id,
                UpdateWorkTaskStepInput {
                    status: Some("running".into()),
                    bound_worktree_id: Some("fork-ready-1".into()),
                    ..Default::default()
                },
                &HashSet::new(),
                "agent",
                "proj-astmora",
                "专家",
                None,
            )
            .unwrap();

        // 3) Legacy card stuck in `running` because Step #1 Hub triage stayed `pending` while
        //    Step #2 fix is already `done` recovers cleanly to `done` (not `blocked`).
        let t_triage = store
            .create_task(CreateWorkTaskInput {
                title: "前置分诊遗留未关".into(),
                steps: vec![
                    CreateWorkTaskStepInput {
                        title: "中枢分诊与根因排查".into(),
                        target_agent_id: Some(HUB_AGENT_ID.into()),
                        use_worktree: Some(false),
                        ..Default::default()
                    },
                    CreateWorkTaskStepInput {
                        title: "专家修复".into(),
                        target_agent_id: Some("proj-astmora".into()),
                        use_worktree: Some(true),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            })
            .unwrap();
        store
            .update_step(
                &t_triage.steps[1].id,
                UpdateWorkTaskStepInput {
                    status: Some("done".into()),
                    ..Default::default()
                },
                &HashSet::new(),
                "agent",
                HUB_AGENT_ID,
                "中枢",
                None,
            )
            .unwrap();
        assert_eq!(
            store.get_task(&t_triage.task.id).unwrap().unwrap().status,
            "running"
        );

        // Age timestamps so recovery considers all of them stale.
        {
            let old = (Utc::now() - chrono::Duration::hours(2)).to_rfc3339();
            let conn = db.lock().unwrap();
            conn.execute("UPDATE work_tasks SET updated_at = ?1", params![&old])
                .unwrap();
            conn.execute("UPDATE work_task_steps SET updated_at = ?1", params![&old])
                .unwrap();
        }

        let mut ready_wts = HashSet::new();
        ready_wts.insert("fork-ready-1".to_owned());
        let recovered = store.recover_stale_running_tasks(20, &ready_wts).unwrap();
        assert!(recovered >= 2);

        let d_done = store.get_task_detail(&t_done.task.id).unwrap().unwrap();
        assert_eq!(d_done.task.status, "done");
        assert!(d_done.steps.iter().all(|s| s.status == "done"));

        let d_ready = store.get_task_detail(&t_ready.task.id).unwrap().unwrap();
        assert_eq!(d_ready.task.status, "review");
        assert_eq!(d_ready.steps[0].status, "review");

        let d_triage = store.get_task_detail(&t_triage.task.id).unwrap().unwrap();
        assert_eq!(d_triage.task.status, "done");
        assert!(d_triage.steps.iter().all(|s| s.status == "done"));
    }

    #[test]
    fn find_step_by_agent_and_session_isolates_shared_brain_ops_across_agents() {
        let db = open_shared_in_memory().unwrap();
        let store = WorkTaskStore::open(db).unwrap();
        let created = store
            .create_task(CreateWorkTaskInput {
                title: "修复 plugin_restart".into(),
                origin_agent_id: Some(HUB_AGENT_ID.into()),
                owner_agent_id: Some("proj-astmora".into()),
                steps: vec![CreateWorkTaskStepInput {
                    title: "专家修复".into(),
                    executor_kind: Some("delegate_agent".into()),
                    target_agent_id: Some("proj-astmora".into()),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
        let step_id = created.steps[0].id.clone();
        store
            .update_step(
                &step_id,
                UpdateWorkTaskStepInput {
                    status: Some("running".into()),
                    bound_session_id: Some("brain-ops".into()),
                    ..Default::default()
                },
                &HashSet::new(),
                "system",
                HUB_AGENT_ID,
                "中枢",
                None,
            )
            .unwrap();

        // Bound agent (`proj-astmora`) sees its active step on `brain-ops`.
        let matched = store
            .find_step_by_agent_and_session("proj-astmora", "brain-ops")
            .unwrap();
        assert_eq!(matched.as_ref().map(|s| s.id.as_str()), Some(step_id.as_str()));

        // Unrelated agent (`miyi-aio-lead`) with the same `brain-ops` session ID must NOT see it!
        assert!(store
            .find_step_by_agent_and_session("miyi-aio-lead", "brain-ops")
            .unwrap()
            .is_none());
        assert!(store
            .find_active_task_for_session("miyi-aio-lead", "brain-ops")
            .unwrap()
            .is_none());

        // `proj-astmora` still resolves via `find_active_task_for_session`.
        let active_for_owner = store
            .find_active_task_for_session("proj-astmora", "brain-ops")
            .unwrap();
        assert_eq!(
            active_for_owner.as_ref().map(|(t, _)| t.id.as_str()),
            Some(created.task.id.as_str())
        );
    }
}
