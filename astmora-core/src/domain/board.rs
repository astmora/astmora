use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::Path,
    sync::{Arc, Mutex},
};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{error::DomainError, paths::validate_id, session::MAIN_SESSION_ID};

const BOARD_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS window_attention (
    agent_id            TEXT NOT NULL,
    session_id          TEXT NOT NULL,
    current_focus_json  TEXT,
    deferred_stack_json TEXT NOT NULL DEFAULT '[]',
    updated_at          TEXT NOT NULL,
    PRIMARY KEY (agent_id, session_id)
);

CREATE TABLE IF NOT EXISTS dags (
    id              TEXT PRIMARY KEY,
    title           TEXT NOT NULL,
    detail          TEXT NOT NULL DEFAULT '',
    owner_agent_id  TEXT NOT NULL DEFAULT '',
    session_id      TEXT NOT NULL DEFAULT 'main',
    status          TEXT NOT NULL DEFAULT 'active',
    created_at      TEXT NOT NULL,
    started_at      TEXT,
    finished_at     TEXT,
    archived_at     TEXT,
    updated_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_dags_status_updated
    ON dags (status, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_dags_owner
    ON dags (owner_agent_id, session_id, status);

CREATE TABLE IF NOT EXISTS dag_nodes (
    dag_id            TEXT NOT NULL REFERENCES dags(id) ON DELETE CASCADE,
    id                TEXT NOT NULL,
    ord               INTEGER NOT NULL DEFAULT 0,
    title             TEXT NOT NULL,
    detail            TEXT NOT NULL DEFAULT '',
    depends_on_json   TEXT NOT NULL DEFAULT '[]',
    status            TEXT NOT NULL DEFAULT 'ready',
    window_agent_id   TEXT NOT NULL DEFAULT '',
    window_session_id TEXT NOT NULL DEFAULT '',
    started_at        TEXT,
    finished_at       TEXT,
    result_summary    TEXT NOT NULL DEFAULT '',
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL,
    PRIMARY KEY (dag_id, id)
);

CREATE INDEX IF NOT EXISTS idx_dag_nodes_dag_ord
    ON dag_nodes (dag_id, ord ASC);

CREATE TABLE IF NOT EXISTS session_plan_state (
    agent_id             TEXT NOT NULL,
    session_id           TEXT NOT NULL,
    phase                TEXT NOT NULL DEFAULT 'none',
    active_dag_id        TEXT,
    auto_execute         INTEGER NOT NULL DEFAULT 1,
    max_parallel_windows INTEGER NOT NULL DEFAULT 5,
    updated_at           TEXT NOT NULL,
    PRIMARY KEY (agent_id, session_id)
);
"#;

/// Idempotently add Wave-DAG planning columns onto existing `dag_nodes` tables.
fn ensure_dag_node_plan_columns(conn: &Connection) -> Result<(), DomainError> {
    let mut existing: HashSet<String> = HashSet::new();
    {
        let mut stmt = conn
            .prepare("PRAGMA table_info(dag_nodes)")
            .map_err(|e| DomainError::Storage(format!("pragma dag_nodes: {e}")))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(|e| DomainError::Storage(format!("query dag_nodes table_info: {e}")))?;
        for row in rows {
            existing.insert(row.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
    }
    let migrations: &[(&str, &str)] = &[
        (
            "exec_mode",
            "ALTER TABLE dag_nodes ADD COLUMN exec_mode TEXT NOT NULL DEFAULT 'main_write'",
        ),
        (
            "write_scope_json",
            "ALTER TABLE dag_nodes ADD COLUMN write_scope_json TEXT NOT NULL DEFAULT '[]'",
        ),
        (
            "capability",
            "ALTER TABLE dag_nodes ADD COLUMN capability TEXT NOT NULL DEFAULT ''",
        ),
        (
            "target_model",
            "ALTER TABLE dag_nodes ADD COLUMN target_model TEXT NOT NULL DEFAULT ''",
        ),
        (
            "verify_cmd",
            "ALTER TABLE dag_nodes ADD COLUMN verify_cmd TEXT NOT NULL DEFAULT ''",
        ),
        (
            "max_retries",
            "ALTER TABLE dag_nodes ADD COLUMN max_retries INTEGER NOT NULL DEFAULT 0",
        ),
        (
            "retry_count",
            "ALTER TABLE dag_nodes ADD COLUMN retry_count INTEGER NOT NULL DEFAULT 0",
        ),
    ];
    for (col, ddl) in migrations {
        if !existing.contains(*col) {
            conn.execute_batch(ddl)
                .map_err(|e| DomainError::Storage(format!("migrate dag_nodes.{col}: {e}")))?;
        }
    }
    Ok(())
}

/// One focused unit of work inside a window's Attention state (`current_focus` or `deferred_stack`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttentionItem {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dag_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dag_node_id: Option<String>,
    pub started_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switched_at: Option<DateTime<Utc>>,
}

/// Kernel-tracked Attention state for a single window `(agent_id, session_id)`.
/// - Before working, the window MUST set `current_focus`.
/// - Switching mid-work pushes the previous `current_focus` onto `deferred_stack` (LIFO).
/// - Finishing clears `current_focus` and automatically pops the top of `deferred_stack` until empty.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowAttention {
    pub agent_id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_focus: Option<AttentionItem>,
    /// LIFO stack of interrupted focus items: last element is top of stack (next to resume).
    #[serde(default)]
    pub deferred_stack: Vec<AttentionItem>,
    pub updated_at: DateTime<Utc>,
}

impl WindowAttention {
    pub fn empty(agent_id: impl Into<String>, session_id: impl Into<String>) -> Self {
        Self {
            agent_id: agent_id.into(),
            session_id: session_id.into(),
            current_focus: None,
            deferred_stack: Vec::new(),
            updated_at: Utc::now(),
        }
    }

    pub fn is_idle(&self) -> bool {
        self.current_focus.is_none() && self.deferred_stack.is_empty()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AttentionMutation {
    pub state: WindowAttention,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed: Option<AttentionItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pushed_previous: Option<AttentionItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub popped_next: Option<AttentionItem>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DagStatus {
    #[default]
    Active,
    Archived,
}

impl DagStatus {
    pub fn parse(raw: &str) -> Result<Self, DomainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "active" => Ok(Self::Active),
            "archived" | "done" | "completed" => Ok(Self::Archived),
            other => Err(DomainError::InvalidInput(format!(
                "invalid dag status `{other}` (expected active|archived)"
            ))),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Archived => "archived",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DagNodeStatus {
    /// Waiting on one or more upstream `depends_on` nodes.
    Pending,
    /// All upstream dependencies are completed; ready to start.
    #[default]
    Ready,
    /// Started and actively executing in `window_session_id`.
    Running,
    /// Finished cleanly.
    Completed,
    /// Execution failed (keeps DAG active for retry/inspection).
    Failed,
    /// Explicitly cancelled.
    Cancelled,
}

impl DagNodeStatus {
    pub fn parse(raw: &str) -> Result<Self, DomainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" | "waiting" => Ok(Self::Pending),
            "ready" | "todo" => Ok(Self::Ready),
            "running" | "in_progress" | "started" => Ok(Self::Running),
            "completed" | "done" | "finished" => Ok(Self::Completed),
            "failed" | "error" => Ok(Self::Failed),
            "cancelled" | "canceled" => Ok(Self::Cancelled),
            other => Err(DomainError::InvalidInput(format!(
                "invalid dag node status `{other}`"
            ))),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Ready => "ready",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub const fn is_terminal_success(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled)
    }
}

/// Lifecycle phase of Plan Mode for a single Main window `(agent_id, session_id)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionPlanPhase {
    /// Normal execution (no active planning session).
    #[default]
    None,
    /// Read-only main window conducting parallel scouting before submitting a Wave DAG.
    Drafting,
    /// Wave DAG submitted and paused awaiting explicit user confirmation.
    AwaitingApproval,
    /// Wave DAG approved / auto-executing across concurrent Fork windows.
    Executing,
    /// All implementation waves finished; merging isolated worktrees and running QA verification.
    Merging,
}

impl SessionPlanPhase {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "drafting" => Self::Drafting,
            "awaiting_approval" | "awaiting" => Self::AwaitingApproval,
            "executing" | "running" => Self::Executing,
            "merging" | "qa" => Self::Merging,
            _ => Self::None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Drafting => "drafting",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Executing => "executing",
            Self::Merging => "merging",
        }
    }

    /// True while direct workspace mutations on the Main session are locked (read-only scouting).
    pub const fn is_read_only_locked(self) -> bool {
        matches!(self, Self::Drafting | Self::AwaitingApproval)
    }

    pub const fn is_active(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Persisted Plan Mode state for one session window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPlanState {
    pub agent_id: String,
    pub session_id: String,
    pub phase: SessionPlanPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_dag_id: Option<String>,
    pub auto_execute: bool,
    pub max_parallel_windows: usize,
    pub updated_at: DateTime<Utc>,
}

impl SessionPlanState {
    pub fn inactive(agent_id: impl Into<String>, session_id: impl Into<String>) -> Self {
        Self {
            agent_id: agent_id.into(),
            session_id: session_id.into(),
            phase: SessionPlanPhase::None,
            active_dag_id: None,
            auto_execute: true,
            max_parallel_windows: 5,
            updated_at: Utc::now(),
        }
    }
}

/// Execution isolation mode for a single Wave DAG node.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DagNodeExecMode {
    /// Runs in main checkout (serialized against other `main_write` nodes and overlapping scopes).
    #[default]
    MainWrite,
    /// Runs in an isolated Git worktree (`session_open(worktree=true)`), auto-merged on completion.
    WorktreeWrite,
    /// Strictly read-only scouting/research fork (`session_open(read_only=true)`).
    ReadOnly,
    /// Independent QA / verification window (runs after upstream implementation & merge nodes).
    QaVerify,
}

impl DagNodeExecMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "worktree_write" | "worktree" | "parallel_write" => Self::WorktreeWrite,
            "read_only" | "readonly" | "scout" | "research" => Self::ReadOnly,
            "qa_verify" | "qa" | "verify" => Self::QaVerify,
            _ => Self::MainWrite,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MainWrite => "main_write",
            Self::WorktreeWrite => "worktree_write",
            Self::ReadOnly => "read_only",
            Self::QaVerify => "qa_verify",
        }
    }

    pub const fn is_mutating(self) -> bool {
        matches!(self, Self::MainWrite | Self::WorktreeWrite)
    }
}

/// Extended scheduling metadata attached to a [`DagNode`] for Wave concurrent dispatch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagNodePlanMeta {
    #[serde(default)]
    pub exec_mode: DagNodeExecMode,
    #[serde(default)]
    pub write_scope: Vec<String>,
    #[serde(default)]
    pub capability: Option<String>,
    #[serde(default)]
    pub target_model: Option<String>,
    #[serde(default)]
    pub verify_cmd: Option<String>,
    #[serde(default)]
    pub max_retries: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DagNode {
    pub dag_id: String,
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    pub status: DagNodeStatus,
    #[serde(default)]
    pub exec_mode: DagNodeExecMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write_scope: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub capability: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target_model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub verify_cmd: String,
    #[serde(default)]
    pub max_retries: u32,
    #[serde(default)]
    pub retry_count: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub window_agent_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub window_session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub result_summary: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardDag {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    pub owner_agent_id: String,
    pub session_id: String,
    pub status: DagStatus,
    #[serde(default)]
    pub nodes: Vec<DagNode>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct CreateDagNodeSpec {
    #[serde(default)]
    pub id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct CreateDagRequest {
    pub id: Option<String>,
    pub title: String,
    pub detail: Option<String>,
    pub owner_agent_id: String,
    pub session_id: String,
    pub nodes: Vec<CreateDagNodeSpec>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DagNodeMutation {
    pub dag: BoardDag,
    pub node: DagNode,
    #[serde(default)]
    pub unlocked_node_ids: Vec<String>,
    pub dag_auto_archived: bool,
}

/// Persistent SQLite store backing per-window Attention (focus + LIFO deferred stack)
/// and Main-Session DAG execution graphs with automatic completion archiving.
#[derive(Clone)]
pub struct BoardStore {
    conn: Arc<Mutex<Connection>>,
}

impl BoardStore {
    pub fn open(path: &Path) -> Result<Self, DomainError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)
            .map_err(|e| DomainError::Storage(format!("open board sqlite: {e}")))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, DomainError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| DomainError::Storage(format!("open in-memory board sqlite: {e}")))?;
        Self::init(conn)
    }

    pub fn from_shared(conn: Arc<Mutex<Connection>>) -> Result<Self, DomainError> {
        {
            let guard = conn.lock().expect("board sqlite mutex poisoned");
            guard
                .execute_batch("PRAGMA foreign_keys = ON;")
                .map_err(|e| DomainError::Storage(format!("pragma board foreign_keys: {e}")))?;
            guard
                .execute_batch(BOARD_SCHEMA_SQL)
                .map_err(|e| DomainError::Storage(format!("init board schema: {e}")))?;
            ensure_dag_node_plan_columns(&guard)?;
        }
        Ok(Self { conn })
    }

    fn init(conn: Connection) -> Result<Self, DomainError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(|e| DomainError::Storage(format!("pragma board sqlite: {e}")))?;
        conn.execute_batch(BOARD_SCHEMA_SQL)
            .map_err(|e| DomainError::Storage(format!("init board schema: {e}")))?;
        ensure_dag_node_plan_columns(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    // -------------------------------------------------------------------------
    // Per-Session Plan Mode State Machine
    // -------------------------------------------------------------------------

    pub fn get_plan_state(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<SessionPlanState, DomainError> {
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        let row = conn
            .query_row(
                "SELECT phase, active_dag_id, auto_execute, max_parallel_windows, updated_at
                 FROM session_plan_state
                 WHERE agent_id = ?1 AND session_id = ?2",
                params![agent_id, session_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| DomainError::Storage(format!("get session_plan_state: {e}")))?;
        match row {
            Some((phase_raw, active_dag_id, auto_exec, max_par, updated_raw)) => {
                Ok(SessionPlanState {
                    agent_id: agent_id.to_owned(),
                    session_id: session_id.to_owned(),
                    phase: SessionPlanPhase::parse(&phase_raw),
                    active_dag_id: active_dag_id
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty()),
                    auto_execute: auto_exec != 0,
                    max_parallel_windows: (max_par as usize).clamp(1, 12),
                    updated_at: parse_ts(&updated_raw),
                })
            }
            None => Ok(SessionPlanState::inactive(agent_id, session_id)),
        }
    }

    pub fn set_plan_state(
        &self,
        state: &SessionPlanState,
    ) -> Result<SessionPlanState, DomainError> {
        let now = Utc::now();
        let mut updated = state.clone();
        updated.max_parallel_windows = updated.max_parallel_windows.clamp(1, 12);
        updated.updated_at = now;
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        conn.execute(
            "INSERT INTO session_plan_state (
                agent_id, session_id, phase, active_dag_id,
                auto_execute, max_parallel_windows, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(agent_id, session_id) DO UPDATE SET
                phase = excluded.phase,
                active_dag_id = excluded.active_dag_id,
                auto_execute = excluded.auto_execute,
                max_parallel_windows = excluded.max_parallel_windows,
                updated_at = excluded.updated_at",
            params![
                updated.agent_id,
                updated.session_id,
                updated.phase.as_str(),
                updated.active_dag_id,
                if updated.auto_execute { 1_i64 } else { 0_i64 },
                updated.max_parallel_windows as i64,
                now.to_rfc3339(),
            ],
        )
        .map_err(|e| DomainError::Storage(format!("save session_plan_state: {e}")))?;
        Ok(updated)
    }

    pub fn clear_plan_state(&self, agent_id: &str, session_id: &str) -> Result<(), DomainError> {
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        conn.execute(
            "DELETE FROM session_plan_state WHERE agent_id = ?1 AND session_id = ?2",
            params![agent_id, session_id],
        )
        .map_err(|e| DomainError::Storage(format!("clear session_plan_state: {e}")))?;
        Ok(())
    }

    pub fn find_plan_state_by_dag(
        &self,
        dag_id: &str,
    ) -> Result<Option<SessionPlanState>, DomainError> {
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        let row = conn
            .query_row(
                "SELECT agent_id, session_id, phase, active_dag_id,
                        auto_execute, max_parallel_windows, updated_at
                 FROM session_plan_state
                 WHERE active_dag_id = ?1
                 LIMIT 1",
                params![dag_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| DomainError::Storage(format!("find session_plan_state by dag: {e}")))?;
        Ok(row.map(
            |(agent_id, session_id, phase_raw, active_dag_id, auto_exec, max_par, updated_raw)| {
                SessionPlanState {
                    agent_id,
                    session_id,
                    phase: SessionPlanPhase::parse(&phase_raw),
                    active_dag_id,
                    auto_execute: auto_exec != 0,
                    max_parallel_windows: (max_par as usize).clamp(1, 12),
                    updated_at: parse_ts(&updated_raw),
                }
            },
        ))
    }

    pub fn set_dag_node_plan_meta(
        &self,
        dag_id: &str,
        node_id: &str,
        meta: &DagNodePlanMeta,
    ) -> Result<(), DomainError> {
        let scope_json =
            serde_json::to_string(&meta.write_scope).unwrap_or_else(|_| "[]".to_owned());
        let cap = meta.capability.as_deref().unwrap_or("").trim().to_owned();
        let model = meta.target_model.as_deref().unwrap_or("").trim().to_owned();
        let verify_cmd = meta.verify_cmd.as_deref().unwrap_or("").trim().to_owned();
        let max_retries = meta.max_retries.unwrap_or(0).min(3) as i64;
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        conn.execute(
            "UPDATE dag_nodes
             SET exec_mode = ?3,
                 write_scope_json = ?4,
                 capability = ?5,
                 target_model = ?6,
                 verify_cmd = ?7,
                 max_retries = ?8
             WHERE dag_id = ?1 AND id = ?2",
            params![
                dag_id,
                node_id,
                meta.exec_mode.as_str(),
                scope_json,
                cap,
                model,
                verify_cmd,
                max_retries,
            ],
        )
        .map_err(|e| DomainError::Storage(format!("update dag_node plan meta: {e}")))?;
        Ok(())
    }

    // -------------------------------------------------------------------------
    // Per-Window Attention (Focus + LIFO Deferred Stack)
    // -------------------------------------------------------------------------

    pub fn get_attention(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<WindowAttention, DomainError> {
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        get_attention_locked(&conn, agent_id, session_id)
    }

    pub fn list_attentions(
        &self,
        agent_filter: Option<&str>,
        only_non_idle: bool,
    ) -> Result<Vec<WindowAttention>, DomainError> {
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT agent_id, session_id, current_focus_json, deferred_stack_json, updated_at
                 FROM window_attention
                 WHERE (?1 IS NULL OR agent_id = ?1)
                 ORDER BY updated_at DESC
                 LIMIT 64",
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let agent_clean = agent_filter.map(str::trim).filter(|s| !s.is_empty());
        let rows = stmt
            .query_map(params![agent_clean], |row| {
                let agent_id: String = row.get(0)?;
                let session_id: String = row.get(1)?;
                let focus_raw: Option<String> = row.get(2)?;
                let stack_raw: String = row.get(3)?;
                let updated_raw: String = row.get(4)?;
                let current_focus = focus_raw
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<AttentionItem>(s).ok());
                let deferred_stack =
                    serde_json::from_str::<Vec<AttentionItem>>(&stack_raw).unwrap_or_default();
                Ok(WindowAttention {
                    agent_id,
                    session_id,
                    current_focus,
                    deferred_stack,
                    updated_at: parse_ts(&updated_raw),
                })
            })
            .map_err(|e| DomainError::Storage(e.to_string()))?;

        let mut out = Vec::new();
        for r in rows {
            let item = r.map_err(|e| DomainError::Storage(e.to_string()))?;
            if !only_non_idle || !item.is_idle() {
                out.push(item);
            }
        }
        Ok(out)
    }

    /// Set or switch this window's active `current_focus`.
    /// If another focus item is already active, it is automatically pushed onto the LIFO
    /// `deferred_stack` so it MUST be popped and completed before the window finishes.
    pub fn set_focus(
        &self,
        agent_id: &str,
        session_id: &str,
        title: &str,
        detail: Option<&str>,
        dag_id: Option<&str>,
        dag_node_id: Option<&str>,
    ) -> Result<AttentionMutation, DomainError> {
        let title_clean = title.trim();
        if title_clean.is_empty() {
            return Err(DomainError::InvalidInput(
                "attention focus `title` must not be empty".into(),
            ));
        }
        let detail_clean = detail.unwrap_or("").trim().to_owned();
        let dag_id_clean = dag_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let dag_node_clean = dag_node_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let now = Utc::now();
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        let mut state = get_attention_locked(&conn, agent_id, session_id)?;
        let mut pushed_previous = None;

        if let Some(mut existing) = state.current_focus.take() {
            let same_task = existing.title == title_clean
                && existing.dag_id == dag_id_clean
                && existing.dag_node_id == dag_node_clean;
            if same_task {
                if !detail_clean.is_empty() {
                    existing.detail = detail_clean;
                }
                state.current_focus = Some(existing);
                state.updated_at = now;
                save_attention_locked(&conn, &state)?;
                return Ok(AttentionMutation {
                    state,
                    completed: None,
                    pushed_previous: None,
                    popped_next: None,
                });
            }
            existing.switched_at = Some(now);
            state.deferred_stack.push(existing.clone());
            pushed_previous = Some(existing);
        }

        // If the requested focus was sitting inside deferred_stack (re-prioritizing), remove duplicate.
        state.deferred_stack.retain(|item| {
            !(item.title == title_clean
                && item.dag_id == dag_id_clean
                && item.dag_node_id == dag_node_clean)
        });

        let new_item = AttentionItem {
            id: format!("att_{}", &Uuid::new_v4().simple().to_string()[..8]),
            title: title_clean.to_owned(),
            detail: detail_clean,
            dag_id: dag_id_clean,
            dag_node_id: dag_node_clean,
            started_at: now,
            switched_at: None,
        };
        state.current_focus = Some(new_item);
        state.updated_at = now;
        save_attention_locked(&conn, &state)?;

        Ok(AttentionMutation {
            state,
            completed: None,
            pushed_previous,
            popped_next: None,
        })
    }

    /// Complete & clear `current_focus`.
    /// If `deferred_stack` is non-empty, automatically pops the most recently interrupted item
    /// (LIFO) back into `current_focus` so the window seamlessly resumes interrupted work.
    pub fn complete_focus(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<AttentionMutation, DomainError> {
        let now = Utc::now();
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        let mut state = get_attention_locked(&conn, agent_id, session_id)?;
        let completed = state.current_focus.take();
        let popped_next = state.deferred_stack.pop().map(|mut item| {
            item.switched_at = None;
            item
        });
        state.current_focus = popped_next.clone();
        state.updated_at = now;
        save_attention_locked(&conn, &state)?;
        Ok(AttentionMutation {
            state,
            completed,
            pushed_previous: None,
            popped_next,
        })
    }

    /// Pop the next suspended item from `deferred_stack` into `current_focus` (used when focus is
    /// empty but suspended items remain).
    pub fn resume_next_deferred(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<AttentionMutation, DomainError> {
        let now = Utc::now();
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        let mut state = get_attention_locked(&conn, agent_id, session_id)?;
        if state.current_focus.is_some() {
            return Ok(AttentionMutation {
                state,
                completed: None,
                pushed_previous: None,
                popped_next: None,
            });
        }
        let popped_next = state.deferred_stack.pop().map(|mut item| {
            item.switched_at = None;
            item
        });
        state.current_focus = popped_next.clone();
        state.updated_at = now;
        save_attention_locked(&conn, &state)?;
        Ok(AttentionMutation {
            state,
            completed: None,
            pushed_previous: None,
            popped_next,
        })
    }

    /// Force-clear both `current_focus` and `deferred_stack` (e.g. when a fork window is closed/cancelled).
    /// Ephemeral background sessions (`bg-*`, `compact-*`) are deleted directly so they do not bloat `list_attentions`.
    pub fn clear_attention(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<WindowAttention, DomainError> {
        let now = Utc::now();
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        let state = WindowAttention {
            agent_id: agent_id.to_owned(),
            session_id: session_id.to_owned(),
            current_focus: None,
            deferred_stack: Vec::new(),
            updated_at: now,
        };
        if is_ephemeral_board_session_id(session_id) {
            conn.execute(
                "DELETE FROM window_attention WHERE agent_id = ?1 AND session_id = ?2",
                params![agent_id, session_id],
            )
            .map_err(|e| DomainError::Storage(format!("delete ephemeral attention: {e}")))?;
        } else {
            save_attention_locked(&conn, &state)?;
        }
        Ok(state)
    }

    /// Delete any leftover `window_attention` rows for ephemeral background or persistent hub-mind
    /// windows left behind after an abrupt restart or crash (session JSON files are unaffected).
    pub fn clear_ephemeral_attentions_on_startup(&self) -> Result<usize, DomainError> {
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        let deleted = conn
            .execute(
                "DELETE FROM window_attention
                 WHERE session_id LIKE 'bg-%'
                    OR session_id LIKE 'compact-%'
                    OR session_id IN (
                        'brain-ops', 'brain-research', 'brain-dispatch', 'brain-action', 'brain-forge',
                        'mind-tactical', 'mind-ops', 'mind-strategy'
                    )",
                [],
            )
            .map_err(|e| DomainError::Storage(format!("clear ephemeral attentions: {e}")))?;
        Ok(deleted)
    }

    // -------------------------------------------------------------------------
    // Main-Session DAG Orchestration (Cycle-Checked + Auto-Archive)
    // -------------------------------------------------------------------------

    pub fn create_dag(&self, req: CreateDagRequest) -> Result<BoardDag, DomainError> {
        let title = req.title.trim();
        if title.is_empty() {
            return Err(DomainError::InvalidInput(
                "DAG title must not be empty".into(),
            ));
        }
        if req.nodes.is_empty() {
            return Err(DomainError::InvalidInput(
                "DAG requires at least one node in `nodes`".into(),
            ));
        }
        let dag_id = match req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(custom) => {
                validate_id(custom)?;
                custom.to_owned()
            }
            None => format!("dag_{}", &Uuid::new_v4().simple().to_string()[..8]),
        };
        let session_id = if req.session_id.trim().is_empty() {
            MAIN_SESSION_ID.to_owned()
        } else {
            req.session_id.trim().to_owned()
        };
        let now = Utc::now();
        let now_str = now.to_rfc3339();

        // Assign unique node IDs and validate acyclic edges BEFORE writing to SQLite.
        let mut prepared_nodes: Vec<DagNode> = Vec::with_capacity(req.nodes.len());
        let mut seen_ids: HashSet<String> = HashSet::new();
        for (idx, spec) in req.nodes.into_iter().enumerate() {
            let ntitle = spec.title.trim();
            if ntitle.is_empty() {
                return Err(DomainError::InvalidInput(format!(
                    "DAG node #{idx} title must not be empty"
                )));
            }
            let nid = match spec.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(raw) => {
                    validate_id(raw)?;
                    raw.to_owned()
                }
                None => format!("n{}", idx + 1),
            };
            if !seen_ids.insert(nid.clone()) {
                return Err(DomainError::InvalidInput(format!(
                    "duplicate DAG node id `{nid}`"
                )));
            }
            let deps: Vec<String> = spec
                .depends_on
                .into_iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            let status = if deps.is_empty() {
                DagNodeStatus::Ready
            } else {
                DagNodeStatus::Pending
            };
            prepared_nodes.push(DagNode {
                dag_id: dag_id.clone(),
                id: nid,
                title: ntitle.to_owned(),
                detail: spec.detail.unwrap_or_default().trim().to_owned(),
                depends_on: deps,
                status,
                exec_mode: DagNodeExecMode::MainWrite,
                write_scope: Vec::new(),
                capability: String::new(),
                target_model: String::new(),
                verify_cmd: String::new(),
                max_retries: 0,
                retry_count: 0,
                window_agent_id: String::new(),
                window_session_id: String::new(),
                started_at: None,
                finished_at: None,
                result_summary: String::new(),
                created_at: now,
                updated_at: now,
            });
        }
        validate_acyclic_nodes(&prepared_nodes)?;

        let mut conn = self.conn.lock().expect("board sqlite mutex poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| DomainError::Storage(format!("begin create_dag tx: {e}")))?;
        tx.execute(
            "INSERT INTO dags (
                id, title, detail, owner_agent_id, session_id, status,
                created_at, started_at, finished_at, archived_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, 'active', ?6, NULL, NULL, NULL, ?6)",
            params![
                dag_id,
                title,
                req.detail.as_deref().unwrap_or("").trim(),
                req.owner_agent_id.trim(),
                session_id,
                now_str,
            ],
        )
        .map_err(|e| DomainError::Storage(format!("insert dag: {e}")))?;

        for (ord, node) in prepared_nodes.iter().enumerate() {
            let deps_json =
                serde_json::to_string(&node.depends_on).unwrap_or_else(|_| "[]".to_owned());
            tx.execute(
                "INSERT INTO dag_nodes (
                    dag_id, id, ord, title, detail, depends_on_json, status,
                    window_agent_id, window_session_id, started_at, finished_at,
                    result_summary, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '', '', NULL, NULL, '', ?8, ?8)",
                params![
                    dag_id,
                    node.id,
                    ord as i64,
                    node.title,
                    node.detail,
                    deps_json,
                    node.status.as_str(),
                    now_str,
                ],
            )
            .map_err(|e| DomainError::Storage(format!("insert dag_node: {e}")))?;
        }
        tx.commit()
            .map_err(|e| DomainError::Storage(format!("commit create_dag tx: {e}")))?;

        Ok(BoardDag {
            id: dag_id,
            title: title.to_owned(),
            detail: req.detail.unwrap_or_default().trim().to_owned(),
            owner_agent_id: req.owner_agent_id.trim().to_owned(),
            session_id,
            status: DagStatus::Active,
            nodes: prepared_nodes,
            created_at: now,
            started_at: None,
            finished_at: None,
            archived_at: None,
            updated_at: now,
        })
    }

    pub fn get_dag(&self, dag_id: &str) -> Result<Option<BoardDag>, DomainError> {
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        get_dag_locked(&conn, dag_id)
    }

    pub fn list_dags(
        &self,
        owner_agent: Option<&str>,
        status: Option<DagStatus>,
        limit: usize,
    ) -> Result<Vec<BoardDag>, DomainError> {
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        let owner_clean = owner_agent.map(str::trim).filter(|s| !s.is_empty());
        let status_str = status.map(DagStatus::as_str);
        let mut stmt = conn
            .prepare(
                "SELECT id FROM dags
                 WHERE (?1 IS NULL OR owner_agent_id = ?1)
                   AND (?2 IS NULL OR status = ?2)
                 ORDER BY updated_at DESC
                 LIMIT ?3",
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let ids: Vec<String> = stmt
            .query_map(
                params![owner_clean, status_str, limit.clamp(1, 100) as i64],
                |row| row.get(0),
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?
            .filter_map(Result::ok)
            .collect();

        let mut dags = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(dag) = get_dag_locked(&conn, &id)? {
                dags.push(dag);
            }
        }
        Ok(dags)
    }

    pub fn add_dag_node(
        &self,
        dag_id: &str,
        spec: CreateDagNodeSpec,
    ) -> Result<BoardDag, DomainError> {
        let ntitle = spec.title.trim();
        if ntitle.is_empty() {
            return Err(DomainError::InvalidInput(
                "DAG node title must not be empty".into(),
            ));
        }
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        let Some(mut dag) = get_dag_locked(&conn, dag_id)? else {
            return Err(DomainError::InvalidInput(format!(
                "DAG not found: {dag_id}"
            )));
        };
        let nid = match spec.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => {
                validate_id(raw)?;
                raw.to_owned()
            }
            None => format!("n{}", dag.nodes.len() + 1),
        };
        if dag.nodes.iter().any(|n| n.id == nid) {
            return Err(DomainError::InvalidInput(format!(
                "DAG `{dag_id}` already has node `{nid}`"
            )));
        }
        let deps: Vec<String> = spec
            .depends_on
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        let all_deps_done = deps.iter().all(|dep| {
            dag.nodes
                .iter()
                .any(|n| n.id == *dep && n.status.is_terminal_success())
        });
        let status = if deps.is_empty() || all_deps_done {
            DagNodeStatus::Ready
        } else {
            DagNodeStatus::Pending
        };
        let new_node = DagNode {
            dag_id: dag.id.clone(),
            id: nid.clone(),
            title: ntitle.to_owned(),
            detail: spec.detail.unwrap_or_default().trim().to_owned(),
            depends_on: deps,
            status,
            exec_mode: DagNodeExecMode::MainWrite,
            write_scope: Vec::new(),
            capability: String::new(),
            target_model: String::new(),
            verify_cmd: String::new(),
            max_retries: 0,
            retry_count: 0,
            window_agent_id: String::new(),
            window_session_id: String::new(),
            started_at: None,
            finished_at: None,
            result_summary: String::new(),
            created_at: now,
            updated_at: now,
        };
        dag.nodes.push(new_node.clone());
        validate_acyclic_nodes(&dag.nodes)?;

        let deps_json =
            serde_json::to_string(&new_node.depends_on).unwrap_or_else(|_| "[]".to_owned());
        conn.execute(
            "INSERT INTO dag_nodes (
                dag_id, id, ord, title, detail, depends_on_json, status,
                window_agent_id, window_session_id, started_at, finished_at,
                result_summary, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '', '', NULL, NULL, '', ?8, ?8)",
            params![
                dag_id,
                new_node.id,
                (dag.nodes.len() - 1) as i64,
                new_node.title,
                new_node.detail,
                deps_json,
                new_node.status.as_str(),
                now_str,
            ],
        )
        .map_err(|e| DomainError::Storage(format!("insert dag_node: {e}")))?;
        conn.execute(
            "UPDATE dags SET status = 'active', archived_at = NULL, finished_at = NULL, updated_at = ?2 WHERE id = ?1",
            params![dag_id, now_str],
        )
        .map_err(|e| DomainError::Storage(format!("reactivate dag: {e}")))?;

        get_dag_locked(&conn, dag_id)?
            .ok_or_else(|| DomainError::Storage("dag disappeared after insert".into()))
    }

    /// Look up the currently running DAG node bound to a given `(window_agent_id, window_session_id)`,
    /// if any. Used by runtime security to enforce `write_scope` fences on parallel `worktree_write` forks.
    pub fn find_running_dag_node_by_window(
        &self,
        agent_id: &str,
        window_session_id: &str,
    ) -> Result<Option<DagNode>, DomainError> {
        let aid = agent_id.trim();
        let sid = window_session_id.trim();
        if aid.is_empty() || sid.is_empty() {
            return Ok(None);
        }
        let conn = self.conn.lock().expect("board db mutex poisoned");
        let row = conn
            .query_row(
                "SELECT n.dag_id, n.id, n.title, n.detail, n.depends_on_json, n.status,
                        n.window_agent_id, n.window_session_id, n.started_at, n.finished_at,
                        n.result_summary, n.created_at, n.updated_at,
                        n.exec_mode, n.write_scope_json, n.capability, n.target_model,
                        n.verify_cmd, n.max_retries, n.retry_count
                 FROM dag_nodes n
                 JOIN dags d ON d.id = n.dag_id
                 WHERE d.status = 'active'
                   AND n.status = 'running'
                   AND n.window_agent_id = ?1
                   AND n.window_session_id = ?2
                 ORDER BY n.updated_at DESC
                 LIMIT 1",
                params![aid, sid],
                |r| {
                    let deps_raw: String = r.get(4)?;
                    let status_s: String = r.get(5)?;
                    let started_s: Option<String> = r.get(8)?;
                    let finished_s: Option<String> = r.get(9)?;
                    let created_s: String = r.get(11)?;
                    let updated_s: String = r.get(12)?;
                    let exec_mode_s: String = r.get(13)?;
                    let write_scope_raw: String = r.get(14)?;
                    let capability: String = r.get(15)?;
                    let target_model: String = r.get(16)?;
                    let verify_cmd: String = r.get(17)?;
                    let max_retries: i64 = r.get(18)?;
                    let retry_count: i64 = r.get(19)?;
                    Ok(DagNode {
                        dag_id: r.get(0)?,
                        id: r.get(1)?,
                        title: r.get(2)?,
                        detail: r.get(3)?,
                        depends_on: serde_json::from_str(&deps_raw).unwrap_or_default(),
                        status: DagNodeStatus::parse(&status_s).unwrap_or(DagNodeStatus::Running),
                        exec_mode: DagNodeExecMode::parse(&exec_mode_s),
                        write_scope: serde_json::from_str(&write_scope_raw).unwrap_or_default(),
                        capability,
                        target_model,
                        verify_cmd,
                        max_retries: max_retries.max(0) as u32,
                        retry_count: retry_count.max(0) as u32,
                        window_agent_id: r.get(6)?,
                        window_session_id: r.get(7)?,
                        started_at: started_s.as_deref().map(parse_ts),
                        finished_at: finished_s.as_deref().map(parse_ts),
                        result_summary: r.get(10)?,
                        created_at: parse_ts(&created_s),
                        updated_at: parse_ts(&updated_s),
                    })
                },
            )
            .optional()
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(row)
    }

    /// Re-queue a failed or running DAG node for automatic retry when `retry_count < max_retries`.
    /// Increments `retry_count`, resets status to `Ready`, clears bound window fields, and records
    /// `error_summary` so the retry prompt sees the exact previous failure diagnostic.
    pub fn retry_dag_node(
        &self,
        dag_id: &str,
        node_id: &str,
        error_summary: &str,
    ) -> Result<Option<DagNode>, DomainError> {
        let now_s = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        let Some(dag) = get_dag_locked(&conn, dag_id)? else {
            return Ok(None);
        };
        if dag.status != DagStatus::Active {
            return Ok(None);
        }
        let Some(node) = dag.nodes.iter().find(|n| n.id == node_id) else {
            return Ok(None);
        };
        if node.retry_count >= node.max_retries {
            return Ok(None);
        }
        let next_retry = (node.retry_count + 1) as i64;
        conn.execute(
            "UPDATE dag_nodes
             SET status = 'ready',
                 retry_count = ?3,
                 window_agent_id = '',
                 window_session_id = '',
                 started_at = NULL,
                 finished_at = NULL,
                 result_summary = ?4,
                 updated_at = ?5
             WHERE dag_id = ?1 AND id = ?2",
            params![dag_id, node_id, next_retry, error_summary.trim(), now_s],
        )
        .map_err(|e| DomainError::Storage(format!("retry dag_node: {e}")))?;
        conn.execute(
            "UPDATE dags SET updated_at = ?2 WHERE id = ?1",
            params![dag_id, now_s],
        )
        .map_err(|e| DomainError::Storage(format!("touch dag on retry: {e}")))?;
        let refreshed = get_dag_locked(&conn, dag_id)?
            .and_then(|d| d.nodes.into_iter().find(|n| n.id == node_id));
        Ok(refreshed)
    }

    /// Start executing a DAG node and bind it to the executing window `(window_agent_id, window_session_id)`.
    pub fn start_dag_node(
        &self,
        dag_id: &str,
        node_id: &str,
        window_agent_id: &str,
        window_session_id: &str,
    ) -> Result<Option<DagNodeMutation>, DomainError> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        let Some(dag) = get_dag_locked(&conn, dag_id)? else {
            return Ok(None);
        };
        let Some(existing) = dag.nodes.iter().find(|n| n.id == node_id) else {
            return Ok(None);
        };
        let started_at_str = existing
            .started_at
            .map(|t| t.to_rfc3339())
            .unwrap_or_else(|| now_str.clone());
        let dag_started_str = dag
            .started_at
            .map(|t| t.to_rfc3339())
            .unwrap_or_else(|| now_str.clone());

        conn.execute(
            "UPDATE dag_nodes
             SET status = 'running',
                 window_agent_id = ?3,
                 window_session_id = ?4,
                 started_at = ?5,
                 finished_at = NULL,
                 updated_at = ?6
             WHERE dag_id = ?1 AND id = ?2",
            params![
                dag_id,
                node_id,
                window_agent_id.trim(),
                window_session_id.trim(),
                started_at_str,
                now_str,
            ],
        )
        .map_err(|e| DomainError::Storage(format!("start dag_node: {e}")))?;

        conn.execute(
            "UPDATE dags
             SET status = 'active', started_at = ?2, updated_at = ?3
             WHERE id = ?1",
            params![dag_id, dag_started_str, now_str],
        )
        .map_err(|e| DomainError::Storage(format!("update dag started_at: {e}")))?;

        let updated_dag = get_dag_locked(&conn, dag_id)?
            .ok_or_else(|| DomainError::Storage("dag missing after update".into()))?;
        let updated_node = updated_dag
            .nodes
            .iter()
            .find(|n| n.id == node_id)
            .cloned()
            .ok_or_else(|| DomainError::Storage("dag node missing after update".into()))?;

        Ok(Some(DagNodeMutation {
            dag: updated_dag,
            node: updated_node,
            unlocked_node_ids: Vec::new(),
            dag_auto_archived: false,
        }))
    }

    /// Finish a DAG node (`Completed`, `Failed`, or `Cancelled`), auto-unlock downstream `Pending`
    /// nodes whose dependencies are now satisfied, and **auto-archive the DAG** once every node
    /// reaches a terminal success state (`Completed` / `Cancelled`).
    pub fn finish_dag_node(
        &self,
        dag_id: &str,
        node_id: &str,
        status: DagNodeStatus,
        result_summary: Option<&str>,
    ) -> Result<Option<DagNodeMutation>, DomainError> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        let Some(dag) = get_dag_locked(&conn, dag_id)? else {
            return Ok(None);
        };
        let Some(existing) = dag.nodes.iter().find(|n| n.id == node_id) else {
            return Ok(None);
        };
        let started_at_str = existing
            .started_at
            .map(|t| t.to_rfc3339())
            .unwrap_or_else(|| now_str.clone());
        let summary_clean = result_summary
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&existing.result_summary)
            .to_owned();

        conn.execute(
            "UPDATE dag_nodes
             SET status = ?3,
                 started_at = ?4,
                 finished_at = ?5,
                 result_summary = ?6,
                 updated_at = ?5
             WHERE dag_id = ?1 AND id = ?2",
            params![
                dag_id,
                node_id,
                status.as_str(),
                started_at_str,
                now_str,
                summary_clean,
            ],
        )
        .map_err(|e| DomainError::Storage(format!("finish dag_node: {e}")))?;

        // Re-read nodes to compute unlocked downstream nodes & auto-archive condition.
        let refreshed = get_dag_locked(&conn, dag_id)?
            .ok_or_else(|| DomainError::Storage("dag missing after finish".into()))?;
        let mut unlocked_node_ids = Vec::new();
        if status.is_terminal_success() {
            for candidate in &refreshed.nodes {
                if candidate.status != DagNodeStatus::Pending {
                    continue;
                }
                let ready = candidate.depends_on.iter().all(|dep| {
                    refreshed
                        .nodes
                        .iter()
                        .any(|n| n.id == *dep && n.status.is_terminal_success())
                });
                if ready {
                    conn.execute(
                        "UPDATE dag_nodes SET status = 'ready', updated_at = ?3
                         WHERE dag_id = ?1 AND id = ?2",
                        params![dag_id, candidate.id, now_str],
                    )
                    .map_err(|e| DomainError::Storage(format!("unlock dag_node: {e}")))?;
                    unlocked_node_ids.push(candidate.id.clone());
                }
            }
        }

        let all_completed = !refreshed.nodes.is_empty()
            && refreshed
                .nodes
                .iter()
                .all(|n| n.status.is_terminal_success());
        let mut dag_auto_archived = false;
        if all_completed {
            let dag_started = refreshed
                .started_at
                .map(|t| t.to_rfc3339())
                .unwrap_or_else(|| now_str.clone());
            conn.execute(
                "UPDATE dags
                 SET status = 'archived',
                     started_at = ?2,
                     finished_at = ?3,
                     archived_at = ?3,
                     updated_at = ?3
                 WHERE id = ?1",
                params![dag_id, dag_started, now_str],
            )
            .map_err(|e| DomainError::Storage(format!("auto-archive dag: {e}")))?;
            dag_auto_archived = true;
        } else {
            conn.execute(
                "UPDATE dags SET updated_at = ?2 WHERE id = ?1",
                params![dag_id, now_str],
            )
            .map_err(|e| DomainError::Storage(format!("touch dag updated_at: {e}")))?;
        }

        let final_dag = get_dag_locked(&conn, dag_id)?
            .ok_or_else(|| DomainError::Storage("dag missing after finalize".into()))?;
        let final_node = final_dag
            .nodes
            .iter()
            .find(|n| n.id == node_id)
            .cloned()
            .ok_or_else(|| DomainError::Storage("dag node missing after finalize".into()))?;

        Ok(Some(DagNodeMutation {
            dag: final_dag,
            node: final_node,
            unlocked_node_ids,
            dag_auto_archived,
        }))
    }

    pub fn archive_dag(&self, dag_id: &str) -> Result<Option<BoardDag>, DomainError> {
        let now_str = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        let changed = conn
            .execute(
                "UPDATE dags
                 SET status = 'archived',
                     finished_at = COALESCE(finished_at, ?2),
                     archived_at = ?2,
                     updated_at = ?2
                 WHERE id = ?1",
                params![dag_id, now_str],
            )
            .map_err(|e| DomainError::Storage(format!("archive dag: {e}")))?;
        if changed == 0 {
            return Ok(None);
        }
        get_dag_locked(&conn, dag_id)
    }

    pub fn delete_dag(&self, dag_id: &str) -> Result<bool, DomainError> {
        let conn = self.conn.lock().expect("board sqlite mutex poisoned");
        let deleted = conn
            .execute("DELETE FROM dags WHERE id = ?1", params![dag_id])
            .map_err(|e| DomainError::Storage(format!("delete dag: {e}")))?;
        Ok(deleted > 0)
    }

    /// Reset any active DAG nodes left in `status = 'running'` after a process restart back to
    /// `'ready'` (when all dependencies are satisfied) or `'pending'`, so no DAG stays wedged.
    pub fn recover_running_nodes_on_startup(&self, reason: &str) -> Result<usize, DomainError> {
        let now_str = Utc::now().to_rfc3339();
        let note = format!("[recovered] {reason}");
        let mut conn = self.conn.lock().expect("board sqlite mutex poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| DomainError::Storage(format!("begin dag recovery tx: {e}")))?;
        let active_dag_ids: Vec<String> = {
            let mut stmt = tx
                .prepare("SELECT DISTINCT dag_id FROM dag_nodes WHERE status = 'running'")
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            let iter = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            let mut ids = Vec::new();
            for row in iter {
                ids.push(row.map_err(|e| DomainError::Storage(e.to_string()))?);
            }
            ids
        };
        let mut recovered = 0usize;
        for dag_id in active_dag_ids {
            let Some(dag) = get_dag_locked(&tx, &dag_id)? else {
                continue;
            };
            if dag.status != DagStatus::Active {
                continue;
            }
            for node in &dag.nodes {
                if node.status != DagNodeStatus::Running {
                    continue;
                }
                let ready = node.depends_on.iter().all(|dep| {
                    dag.nodes
                        .iter()
                        .any(|n| n.id == *dep && n.status.is_terminal_success())
                });
                let target_status = if ready {
                    DagNodeStatus::Ready
                } else {
                    DagNodeStatus::Pending
                };
                tx.execute(
                    "UPDATE dag_nodes
                     SET status = ?3,
                         window_session_id = '',
                         result_summary = CASE WHEN trim(result_summary) = '' THEN ?4 ELSE result_summary END,
                         updated_at = ?5
                     WHERE dag_id = ?1 AND id = ?2",
                    params![dag_id, node.id, target_status.as_str(), note, now_str],
                )
                .map_err(|e| DomainError::Storage(format!("recover running dag_node: {e}")))?;
                recovered += 1;
            }
        }
        tx.commit()
            .map_err(|e| DomainError::Storage(format!("commit dag recovery tx: {e}")))?;
        Ok(recovered)
    }
}

pub fn is_ephemeral_board_session_id(session_id: &str) -> bool {
    let s = session_id.trim();
    s.starts_with("bg-")
        || s.starts_with("compact-")
        || super::session::is_hub_mind_session_id(s)
        || super::session::RETIRED_HUB_MIND_SESSION_IDS.contains(&s)
}

fn get_attention_locked(
    conn: &Connection,
    agent_id: &str,
    session_id: &str,
) -> Result<WindowAttention, DomainError> {
    let row = conn
        .query_row(
            "SELECT current_focus_json, deferred_stack_json, updated_at
             FROM window_attention
             WHERE agent_id = ?1 AND session_id = ?2",
            params![agent_id, session_id],
            |r| {
                let focus_raw: Option<String> = r.get(0)?;
                let stack_raw: String = r.get(1)?;
                let updated_raw: String = r.get(2)?;
                Ok((focus_raw, stack_raw, updated_raw))
            },
        )
        .optional()
        .map_err(|e| DomainError::Storage(e.to_string()))?;

    let Some((focus_raw, stack_raw, updated_raw)) = row else {
        return Ok(WindowAttention::empty(agent_id, session_id));
    };
    let current_focus = focus_raw
        .as_deref()
        .and_then(|s| serde_json::from_str::<AttentionItem>(s).ok());
    let deferred_stack = serde_json::from_str::<Vec<AttentionItem>>(&stack_raw).unwrap_or_default();
    Ok(WindowAttention {
        agent_id: agent_id.to_owned(),
        session_id: session_id.to_owned(),
        current_focus,
        deferred_stack,
        updated_at: parse_ts(&updated_raw),
    })
}

fn save_attention_locked(conn: &Connection, state: &WindowAttention) -> Result<(), DomainError> {
    let focus_json = state
        .current_focus
        .as_ref()
        .and_then(|f| serde_json::to_string(f).ok());
    let stack_json =
        serde_json::to_string(&state.deferred_stack).unwrap_or_else(|_| "[]".to_owned());
    conn.execute(
        "INSERT INTO window_attention (
            agent_id, session_id, current_focus_json, deferred_stack_json, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(agent_id, session_id) DO UPDATE SET
            current_focus_json = excluded.current_focus_json,
            deferred_stack_json = excluded.deferred_stack_json,
            updated_at = excluded.updated_at",
        params![
            state.agent_id,
            state.session_id,
            focus_json,
            stack_json,
            state.updated_at.to_rfc3339(),
        ],
    )
    .map_err(|e| DomainError::Storage(format!("save window_attention: {e}")))?;
    Ok(())
}

fn get_dag_locked(conn: &Connection, dag_id: &str) -> Result<Option<BoardDag>, DomainError> {
    let head = conn
        .query_row(
            "SELECT id, title, detail, owner_agent_id, session_id, status,
                    created_at, started_at, finished_at, archived_at, updated_at
             FROM dags WHERE id = ?1",
            params![dag_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, String>(10)?,
                ))
            },
        )
        .optional()
        .map_err(|e| DomainError::Storage(e.to_string()))?;

    let Some((
        id,
        title,
        detail,
        owner_agent_id,
        session_id,
        status_raw,
        created_raw,
        started_raw,
        finished_raw,
        archived_raw,
        updated_raw,
    )) = head
    else {
        return Ok(None);
    };

    let mut stmt = conn
        .prepare(
            "SELECT dag_id, id, title, detail, depends_on_json, status,
                    window_agent_id, window_session_id, started_at, finished_at,
                    result_summary, created_at, updated_at,
                    exec_mode, write_scope_json, capability, target_model,
                    verify_cmd, max_retries, retry_count
             FROM dag_nodes
             WHERE dag_id = ?1
             ORDER BY ord ASC, created_at ASC",
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
    let rows = stmt
        .query_map(params![dag_id], |r| {
            let deps_raw: String = r.get(4)?;
            let status_s: String = r.get(5)?;
            let started_s: Option<String> = r.get(8)?;
            let finished_s: Option<String> = r.get(9)?;
            let created_s: String = r.get(11)?;
            let updated_s: String = r.get(12)?;
            let exec_mode_s: String = r.get(13)?;
            let write_scope_raw: String = r.get(14)?;
            let capability: String = r.get(15)?;
            let target_model: String = r.get(16)?;
            let verify_cmd: String = r.get(17)?;
            let max_retries: i64 = r.get(18)?;
            let retry_count: i64 = r.get(19)?;
            Ok(DagNode {
                dag_id: r.get(0)?,
                id: r.get(1)?,
                title: r.get(2)?,
                detail: r.get(3)?,
                depends_on: serde_json::from_str(&deps_raw).unwrap_or_default(),
                status: DagNodeStatus::parse(&status_s).unwrap_or(DagNodeStatus::Ready),
                exec_mode: DagNodeExecMode::parse(&exec_mode_s),
                write_scope: serde_json::from_str(&write_scope_raw).unwrap_or_default(),
                capability,
                target_model,
                verify_cmd,
                max_retries: max_retries.max(0) as u32,
                retry_count: retry_count.max(0) as u32,
                window_agent_id: r.get(6)?,
                window_session_id: r.get(7)?,
                started_at: started_s.as_deref().map(parse_ts),
                finished_at: finished_s.as_deref().map(parse_ts),
                result_summary: r.get(10)?,
                created_at: parse_ts(&created_s),
                updated_at: parse_ts(&updated_s),
            })
        })
        .map_err(|e| DomainError::Storage(e.to_string()))?;
    let mut nodes = Vec::new();
    for r in rows {
        nodes.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
    }

    Ok(Some(BoardDag {
        id,
        title,
        detail,
        owner_agent_id,
        session_id,
        status: DagStatus::parse(&status_raw).unwrap_or(DagStatus::Active),
        nodes,
        created_at: parse_ts(&created_raw),
        started_at: started_raw.as_deref().map(parse_ts),
        finished_at: finished_raw.as_deref().map(parse_ts),
        archived_at: archived_raw.as_deref().map(parse_ts),
        updated_at: parse_ts(&updated_raw),
    }))
}

/// Validate that all `depends_on` edges reference existing nodes and contain no cycle (Kahn's algo).
fn validate_acyclic_nodes(nodes: &[DagNode]) -> Result<(), DomainError> {
    let ids: HashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    let mut indegree: HashMap<&str, usize> = nodes.iter().map(|n| (n.id.as_str(), 0)).collect();
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();

    for node in nodes {
        for dep in &node.depends_on {
            if dep == &node.id {
                return Err(DomainError::InvalidInput(format!(
                    "DAG node `{}` cannot depend on itself",
                    node.id
                )));
            }
            if !ids.contains(dep.as_str()) {
                return Err(DomainError::InvalidInput(format!(
                    "DAG node `{}` depends on unknown node `{dep}`",
                    node.id
                )));
            }
            adj.entry(dep.as_str()).or_default().push(node.id.as_str());
            *indegree.entry(node.id.as_str()).or_insert(0) += 1;
        }
    }

    let mut queue: VecDeque<&str> = indegree
        .iter()
        .filter(|(_, &deg)| deg == 0)
        .map(|(&id, _)| id)
        .collect();
    let mut visited = 0usize;
    while let Some(curr) = queue.pop_front() {
        visited += 1;
        if let Some(nexts) = adj.get(curr) {
            for &next in nexts {
                if let Some(deg) = indegree.get_mut(next) {
                    *deg -= 1;
                    if *deg == 0 {
                        queue.push_back(next);
                    }
                }
            }
        }
    }

    if visited != nodes.len() {
        return Err(DomainError::InvalidInput(
            "DAG contains a dependency cycle".into(),
        ));
    }
    Ok(())
}

fn parse_ts(raw: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_attention_lifo_switch_and_drain_cycle() {
        let store = BoardStore::open_in_memory().unwrap();

        // 1. Focus A
        let m1 = store
            .set_focus("intelligence-hub", "main", "任务 A", None, None, None)
            .unwrap();
        assert_eq!(m1.state.current_focus.as_ref().unwrap().title, "任务 A");
        assert!(m1.state.deferred_stack.is_empty());

        // 2. Switch to B -> A pushed onto LIFO stack
        let m2 = store
            .set_focus("intelligence-hub", "main", "紧急任务 B", None, None, None)
            .unwrap();
        assert_eq!(m2.state.current_focus.as_ref().unwrap().title, "紧急任务 B");
        assert_eq!(m2.pushed_previous.as_ref().unwrap().title, "任务 A");
        assert_eq!(m2.state.deferred_stack.len(), 1);

        // 3. Switch to C -> stack is [A, B]
        let m3 = store
            .set_focus("intelligence-hub", "main", "插队任务 C", None, None, None)
            .unwrap();
        assert_eq!(m3.state.current_focus.as_ref().unwrap().title, "插队任务 C");
        assert_eq!(m3.state.deferred_stack.len(), 2);

        // 4. Complete C -> auto-pops B (LIFO)
        let c1 = store.complete_focus("intelligence-hub", "main").unwrap();
        assert_eq!(c1.completed.as_ref().unwrap().title, "插队任务 C");
        assert_eq!(c1.popped_next.as_ref().unwrap().title, "紧急任务 B");
        assert_eq!(c1.state.current_focus.as_ref().unwrap().title, "紧急任务 B");
        assert_eq!(c1.state.deferred_stack.len(), 1);

        // 5. Complete B -> auto-pops A
        let c2 = store.complete_focus("intelligence-hub", "main").unwrap();
        assert_eq!(c2.popped_next.as_ref().unwrap().title, "任务 A");
        assert!(c2.state.deferred_stack.is_empty());

        // 6. Complete A -> completely idle!
        let c3 = store.complete_focus("intelligence-hub", "main").unwrap();
        assert!(c3.state.is_idle());
        assert!(c3.popped_next.is_none());
    }

    #[test]
    fn dag_cycle_rejection_window_binding_and_auto_archive() {
        let store = BoardStore::open_in_memory().unwrap();

        // Cycle rejected cleanly
        let cyc = store.create_dag(CreateDagRequest {
            title: "Bad cyclic DAG".into(),
            owner_agent_id: "intelligence-hub".into(),
            session_id: "main".into(),
            nodes: vec![
                CreateDagNodeSpec {
                    id: Some("a".into()),
                    title: "A".into(),
                    depends_on: vec!["b".into()],
                    ..Default::default()
                },
                CreateDagNodeSpec {
                    id: Some("b".into()),
                    title: "B".into(),
                    depends_on: vec!["a".into()],
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        assert!(cyc.is_err());

        // Valid DAG: n1 -> n2
        let dag = store
            .create_dag(CreateDagRequest {
                title: "协议升级".into(),
                owner_agent_id: "intelligence-hub".into(),
                session_id: "main".into(),
                nodes: vec![
                    CreateDagNodeSpec {
                        id: Some("spec".into()),
                        title: "梳理协议".into(),
                        ..Default::default()
                    },
                    CreateDagNodeSpec {
                        id: Some("impl".into()),
                        title: "编码验证".into(),
                        depends_on: vec!["spec".into()],
                        ..Default::default()
                    },
                ],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(dag.status, DagStatus::Active);
        assert_eq!(dag.nodes[0].status, DagNodeStatus::Ready);
        assert_eq!(dag.nodes[1].status, DagNodeStatus::Pending);

        // Start n1 bound to fork-abc
        let started = store
            .start_dag_node(&dag.id, "spec", "intelligence-hub", "fork-abc")
            .unwrap()
            .unwrap();
        assert_eq!(started.node.status, DagNodeStatus::Running);
        assert_eq!(started.node.window_session_id, "fork-abc");
        assert!(started.node.started_at.is_some());
        assert!(started.dag.started_at.is_some());

        // Complete n1 -> unlocks n2
        let fin1 = store
            .finish_dag_node(&dag.id, "spec", DagNodeStatus::Completed, Some("done"))
            .unwrap()
            .unwrap();
        assert_eq!(fin1.unlocked_node_ids, vec!["impl".to_owned()]);
        assert!(!fin1.dag_auto_archived);
        assert_eq!(fin1.dag.status, DagStatus::Active);

        // Complete n2 -> whole DAG auto-archives!
        let fin2 = store
            .finish_dag_node(&dag.id, "impl", DagNodeStatus::Completed, Some("verified"))
            .unwrap()
            .unwrap();
        assert!(fin2.dag_auto_archived);
        assert_eq!(fin2.dag.status, DagStatus::Archived);
        assert!(fin2.dag.finished_at.is_some());
        assert!(fin2.dag.archived_at.is_some());
    }

    #[test]
    fn recover_running_nodes_on_startup_resets_to_ready_or_pending() {
        let store = BoardStore::open_in_memory().unwrap();
        let dag = store
            .create_dag(CreateDagRequest {
                title: "Crash recovery".into(),
                owner_agent_id: "intelligence-hub".into(),
                session_id: "main".into(),
                nodes: vec![
                    CreateDagNodeSpec {
                        id: Some("a".into()),
                        title: "Step A".into(),
                        ..Default::default()
                    },
                    CreateDagNodeSpec {
                        id: Some("b".into()),
                        title: "Step B".into(),
                        depends_on: vec!["a".into()],
                        ..Default::default()
                    },
                ],
                ..Default::default()
            })
            .unwrap();
        store
            .start_dag_node(&dag.id, "a", "intelligence-hub", "fork-1")
            .unwrap();
        // Force node b to running via SQL or simulate a running node whose dep isn't completed:
        // first start_dag_node already set "a" to Running (with all deps met -> should become Ready).
        let count = store
            .recover_running_nodes_on_startup("interrupted by restart")
            .unwrap();
        assert_eq!(count, 1);
        let refreshed = store.get_dag(&dag.id).unwrap().unwrap();
        assert_eq!(refreshed.nodes[0].status, DagNodeStatus::Ready);
        assert_eq!(refreshed.nodes[0].window_session_id, "");
        assert_eq!(refreshed.nodes[1].status, DagNodeStatus::Pending);
    }

    #[test]
    fn clear_attention_and_startup_cleanup_prune_idle_hub_mind_rows_without_touching_main() {
        assert!(is_ephemeral_board_session_id("brain-research"));
        assert!(is_ephemeral_board_session_id("brain-dispatch"));
        assert!(is_ephemeral_board_session_id("brain-action"));
        assert!(is_ephemeral_board_session_id("brain-forge"));
        assert!(is_ephemeral_board_session_id("brain-ops"));
        assert!(!is_ephemeral_board_session_id("main"));

        let store = BoardStore::open_in_memory().unwrap();
        store
            .set_focus("intelligence-hub", "main", "主控对话", None, None, None)
            .unwrap();
        store
            .set_focus(
                "intelligence-hub",
                "brain-dispatch",
                "交付调度",
                None,
                None,
                None,
            )
            .unwrap();
        store
            .set_focus("intelligence-hub", "brain-ops", "运维进化", None, None, None)
            .unwrap();
        store
            .set_focus(
                "intelligence-hub",
                "mind-strategy",
                "旧战略脑残留",
                None,
                None,
                None,
            )
            .unwrap();

        store
            .clear_attention("intelligence-hub", "brain-dispatch")
            .unwrap();
        assert!(store
            .get_attention("intelligence-hub", "brain-dispatch")
            .unwrap()
            .is_idle());

        let pruned = store.clear_ephemeral_attentions_on_startup().unwrap();
        assert_eq!(pruned, 2); // brain-ops + legacy mind-strategy
        assert!(store
            .get_attention("intelligence-hub", "brain-ops")
            .unwrap()
            .is_idle());
        assert!(store
            .get_attention("intelligence-hub", "mind-strategy")
            .unwrap()
            .is_idle());
        assert!(store
            .get_attention("intelligence-hub", "main")
            .unwrap()
            .current_focus
            .is_some());
    }
}
