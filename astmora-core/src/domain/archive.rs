use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::llm::{MessageRole, ToolCall};

use super::{
    error::DomainError,
    fts::{build_fts_query, tokenize_for_fts},
    session::SessionKind,
    trace::{
        build_sanitized_replay_bundle, build_session_trace_summary, ErrorCodeCount,
        FrictionKindSummary, NewTraceSpan, SanitizedReplayBundle, SessionTraceSummary,
        TraceDiagnoseReport, TracePainSession, TraceSpanRow,
    },
};

const ARCHIVE_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS chat_history (
    seq              INTEGER PRIMARY KEY AUTOINCREMENT,
    agent_id         TEXT NOT NULL,
    session_id       TEXT NOT NULL,
    session_kind     TEXT NOT NULL,
    role             TEXT NOT NULL,
    content          TEXT NOT NULL DEFAULT '',
    thinking         TEXT,
    tool_calls_json  TEXT,
    tool_call_id     TEXT,
    tool_name        TEXT,
    tool_path        TEXT,
    created_at       TEXT NOT NULL,
    origin           TEXT
);

CREATE INDEX IF NOT EXISTS idx_chat_history_session
    ON chat_history (agent_id, session_id, seq);

CREATE VIRTUAL TABLE IF NOT EXISTS chat_history_fts USING fts5(
    seq UNINDEXED,
    agent_id UNINDEXED,
    session_id UNINDEXED,
    role UNINDEXED,
    content_tokens
);

CREATE TABLE IF NOT EXISTS run_events (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    agent_id     TEXT NOT NULL,
    session_id   TEXT NOT NULL,
    kind         TEXT NOT NULL,
    payload_json TEXT NOT NULL DEFAULT '{}',
    created_at   TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_run_events_agent
    ON run_events (agent_id, id DESC);

CREATE TABLE IF NOT EXISTS skill_telemetry (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    agent_id        TEXT NOT NULL,
    session_id      TEXT NOT NULL,
    pack_id         TEXT NOT NULL,
    pack_version    TEXT NOT NULL DEFAULT '',
    skill_id        TEXT NOT NULL,
    variant_kind    TEXT NOT NULL,
    variant_key     TEXT NOT NULL,
    variant_sha256  TEXT NOT NULL,
    canonical_model TEXT NOT NULL,
    outcome         TEXT NOT NULL,
    tokens_used     INTEGER NOT NULL DEFAULT 0,
    latency_ms      INTEGER NOT NULL DEFAULT 0,
    created_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_skill_telemetry_lookup
    ON skill_telemetry (pack_id, skill_id, canonical_model, id DESC);

CREATE TABLE IF NOT EXISTS pack_audit_log (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    pack_id      TEXT NOT NULL,
    version      TEXT NOT NULL DEFAULT '',
    staging_id   TEXT NOT NULL DEFAULT '',
    decision     TEXT NOT NULL,
    auditor      TEXT NOT NULL,
    risk_level   TEXT NOT NULL,
    tree_sha256  TEXT NOT NULL DEFAULT '',
    report_json  TEXT NOT NULL DEFAULT '{}',
    created_at   TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_pack_audit_log_pack
    ON pack_audit_log (pack_id, id DESC);

CREATE TABLE IF NOT EXISTS kernel_metrics (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    agent_id          TEXT NOT NULL,
    session_id        TEXT NOT NULL,
    session_kind      TEXT NOT NULL DEFAULT 'main',
    engine            TEXT NOT NULL DEFAULT 'api',
    model             TEXT NOT NULL DEFAULT '',
    prompt_tokens     INTEGER NOT NULL DEFAULT 0,
    completion_tokens INTEGER NOT NULL DEFAULT 0,
    cached_tokens     INTEGER NOT NULL DEFAULT 0,
    cache_hit_ratio   REAL NOT NULL DEFAULT 0.0,
    total_ms          INTEGER NOT NULL DEFAULT 0,
    tool_calls        INTEGER NOT NULL DEFAULT 0,
    tool_errors       INTEGER NOT NULL DEFAULT 0,
    edit_mismatches   INTEGER NOT NULL DEFAULT 0,
    doom_loop_hits    INTEGER NOT NULL DEFAULT 0,
    retries           INTEGER NOT NULL DEFAULT 0,
    mind_recall_ms    INTEGER NOT NULL DEFAULT 0,
    mind_hits         INTEGER NOT NULL DEFAULT 0,
    outcome           TEXT NOT NULL DEFAULT 'ok',
    error_summary     TEXT NOT NULL DEFAULT '',
    created_at        TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_kernel_metrics_recent
    ON kernel_metrics (id DESC);

CREATE INDEX IF NOT EXISTS idx_kernel_metrics_model
    ON kernel_metrics (engine, model, id DESC);

CREATE TABLE IF NOT EXISTS trace_spans (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    span_id             TEXT NOT NULL UNIQUE,
    trace_id            TEXT NOT NULL,
    parent_span_id      TEXT,
    agent_id            TEXT NOT NULL,
    session_id          TEXT NOT NULL,
    round               INTEGER NOT NULL DEFAULT 0,
    kind                TEXT NOT NULL,
    name                TEXT NOT NULL,
    status              TEXT NOT NULL DEFAULT 'ok',
    started_at_ms       INTEGER NOT NULL,
    duration_ms         INTEGER NOT NULL DEFAULT 0,
    error_code          TEXT NOT NULL DEFAULT '',
    input_summary_json  TEXT NOT NULL DEFAULT '{}',
    output_summary_json TEXT NOT NULL DEFAULT '{}',
    metrics_json        TEXT NOT NULL DEFAULT '{}',
    created_at          TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_trace_spans_session
    ON trace_spans (agent_id, session_id, id DESC);

CREATE INDEX IF NOT EXISTS idx_trace_spans_trace
    ON trace_spans (trace_id, id ASC);

CREATE TABLE IF NOT EXISTS review_tickets (
    id                      TEXT PRIMARY KEY,
    agent_id                TEXT NOT NULL,
    session_id              TEXT NOT NULL,
    tool_name               TEXT NOT NULL,
    source                  TEXT NOT NULL DEFAULT '',
    category                TEXT NOT NULL DEFAULT '',
    flow                    TEXT NOT NULL DEFAULT 'single-human',
    risk                    TEXT NOT NULL DEFAULT 'medium',
    title                   TEXT NOT NULL DEFAULT '',
    summary                 TEXT NOT NULL DEFAULT '',
    reason                  TEXT NOT NULL DEFAULT '',
    approval_key            TEXT NOT NULL DEFAULT '',
    stage_index             INTEGER NOT NULL DEFAULT 1,
    stage_total             INTEGER NOT NULL DEFAULT 1,
    stage_label             TEXT NOT NULL DEFAULT '',
    details_json            TEXT NOT NULL DEFAULT 'null',
    allowed_decisions_json  TEXT NOT NULL DEFAULT '[]',
    stages_history_json     TEXT NOT NULL DEFAULT '[]',
    status                  TEXT NOT NULL DEFAULT 'pending',
    final_decision          TEXT,
    decision_reason         TEXT,
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL,
    resolved_at             TEXT
);

CREATE INDEX IF NOT EXISTS idx_review_tickets_lookup
    ON review_tickets (agent_id, status, created_at DESC);

CREATE TABLE IF NOT EXISTS session_friction_events (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    agent_id        TEXT NOT NULL,
    session_id      TEXT NOT NULL,
    turn_span_id    TEXT NOT NULL DEFAULT '',
    kind            TEXT NOT NULL,
    severity        TEXT NOT NULL DEFAULT 'medium',
    count           INTEGER NOT NULL DEFAULT 1,
    detail_json     TEXT NOT NULL DEFAULT '{}',
    created_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_session_friction_lookup
    ON session_friction_events (agent_id, session_id, id DESC);

CREATE INDEX IF NOT EXISTS idx_session_friction_kind
    ON session_friction_events (kind, created_at DESC);
"#;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NewFrictionEvent {
    pub agent_id: String,
    pub session_id: String,
    pub turn_span_id: String,
    pub kind: String,
    pub severity: String,
    pub count: i64,
    pub detail: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FrictionEventRow {
    pub id: i64,
    pub agent_id: String,
    pub session_id: String,
    pub turn_span_id: String,
    pub kind: String,
    pub severity: String,
    pub count: i64,
    pub detail: Value,
    pub created_at: String,
}

#[derive(Clone, Debug)]
pub struct NewHistoryEntry<'a> {
    pub agent_id: &'a str,
    pub session_id: &'a str,
    pub session_kind: SessionKind,
    pub role: MessageRole,
    pub content: &'a str,
    pub thinking: Option<&'a str>,
    pub tool_calls: &'a [ToolCall],
    pub tool_call_id: Option<&'a str>,
    pub tool_name: Option<&'a str>,
    pub tool_path: Option<&'a str>,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryRow {
    pub seq: i64,
    pub agent_id: String,
    pub session_id: String,
    pub session_kind: String,
    pub role: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_path: Option<String>,
    pub created_at: DateTime<Utc>,
    /// Optional provenance marker distinguishing out-of-band entries (`proactive`, `fork_callback`,
    /// `voice_fast`) from normal interactive user/assistant turns (`None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ArchivedSessionSummary {
    pub agent_id: String,
    pub session_id: String,
    pub session_kind: String,
    pub message_count: usize,
    pub first_at: String,
    pub last_at: String,
    pub max_seq: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunEventRow {
    pub id: i64,
    pub agent_id: String,
    pub session_id: String,
    pub kind: String,
    pub payload: Value,
    pub created_at: DateTime<Utc>,
}

/// Cold immutable SQLite archive for full chat transcripts, tool outputs, FTS5 search,
/// and runtime audit events. Never overwritten by hot-session compaction or eviction.
#[derive(Clone)]
pub struct ArchiveStore {
    conn: Arc<Mutex<Connection>>,
}

impl ArchiveStore {
    pub fn open(path: &Path) -> Result<Self, DomainError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)
            .map_err(|e| DomainError::Storage(format!("open archive sqlite: {e}")))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, DomainError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| DomainError::Storage(format!("open memory archive sqlite: {e}")))?;
        Self::init(conn)
    }

    pub fn from_shared(conn: Arc<Mutex<Connection>>) -> Result<Self, DomainError> {
        {
            let guard = conn.lock().expect("archive sqlite mutex poisoned");
            guard
                .execute_batch(ARCHIVE_SCHEMA_SQL)
                .map_err(|e| DomainError::Storage(format!("init archive schema: {e}")))?;
            ensure_chat_history_migrations(&guard)?;
        }
        Ok(Self { conn })
    }

    fn init(conn: Connection) -> Result<Self, DomainError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(|e| DomainError::Storage(format!("pragma archive sqlite: {e}")))?;
        conn.execute_batch(ARCHIVE_SCHEMA_SQL)
            .map_err(|e| DomainError::Storage(format!("init archive schema: {e}")))?;
        ensure_chat_history_migrations(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Append one immutable chat/tool entry and return its monotonic `seq`.
    pub fn append(&self, entry: &NewHistoryEntry<'_>) -> Result<i64, DomainError> {
        self.append_with_origin(entry, None)
    }

    /// Append one immutable chat/tool entry with an explicit provenance `origin` tag (e.g.
    /// `"proactive"`, `"fork_callback"`, `"voice_fast"`) and return its monotonic `seq`.
    pub fn append_with_origin(
        &self,
        entry: &NewHistoryEntry<'_>,
        origin: Option<&str>,
    ) -> Result<i64, DomainError> {
        let mut seqs = self.append_batch_with_origin(std::slice::from_ref(entry), origin)?;
        Ok(seqs.pop().unwrap_or(0))
    }

    /// Append a batch of immutable chat/tool entries inside a single SQLite transaction
    /// (preparing statements once and committing once) and return their monotonic `seq`s in order.
    pub fn append_batch(&self, entries: &[NewHistoryEntry<'_>]) -> Result<Vec<i64>, DomainError> {
        self.append_batch_with_origin(entries, None)
    }

    pub fn append_batch_with_origin(
        &self,
        entries: &[NewHistoryEntry<'_>],
        origin: Option<&str>,
    ) -> Result<Vec<i64>, DomainError> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let clean_origin = origin.map(str::trim).filter(|s| !s.is_empty());
        // Pre-serialize JSON/timestamps and tokenize FTS outside the SQLite mutex so the write
        // lock is held strictly for the prepared INSERT statements.
        let mut prepared = Vec::with_capacity(entries.len());
        for entry in entries {
            let tool_calls_json = if entry.tool_calls.is_empty() {
                None
            } else {
                Some(serde_json::to_string(entry.tool_calls)?)
            };
            let session_kind = session_kind_str(entry.session_kind);
            let role = entry.role.as_str();
            let created_at = entry.created_at.to_rfc3339();
            let tokens = tokenize_for_fts(entry.content);
            prepared.push((
                entry,
                tool_calls_json,
                session_kind,
                role,
                created_at,
                tokens,
            ));
        }

        let mut conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| DomainError::Storage(format!("begin archive batch tx: {e}")))?;
        let mut seqs = Vec::with_capacity(prepared.len());
        {
            let mut insert_history = tx
                .prepare_cached(
                    "INSERT INTO chat_history (
                        agent_id, session_id, session_kind, role, content, thinking,
                        tool_calls_json, tool_call_id, tool_name, tool_path, created_at, origin
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                )
                .map_err(|e| DomainError::Storage(format!("prepare chat_history insert: {e}")))?;
            let mut insert_fts = tx
                .prepare_cached(
                    "INSERT INTO chat_history_fts (seq, agent_id, session_id, role, content_tokens)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )
                .map_err(|e| {
                    DomainError::Storage(format!("prepare chat_history_fts insert: {e}"))
                })?;

            for (entry, tool_calls_json, session_kind, role, created_at, tokens) in &prepared {
                insert_history
                    .execute(params![
                        entry.agent_id,
                        entry.session_id,
                        session_kind,
                        role,
                        entry.content,
                        entry.thinking,
                        tool_calls_json,
                        entry.tool_call_id,
                        entry.tool_name,
                        entry.tool_path,
                        created_at,
                        clean_origin,
                    ])
                    .map_err(|e| DomainError::Storage(format!("insert chat_history: {e}")))?;
                let seq = tx.last_insert_rowid();
                if !tokens.is_empty() {
                    insert_fts
                        .execute(params![seq, entry.agent_id, entry.session_id, role, tokens])
                        .map_err(|e| {
                            DomainError::Storage(format!("insert chat_history_fts: {e}"))
                        })?;
                }
                seqs.push(seq);
            }
        }
        tx.commit()
            .map_err(|e| DomainError::Storage(format!("commit archive batch tx: {e}")))?;
        Ok(seqs)
    }

    /// Delete specific chat_history entries (and their FTS5 index rows) strictly belonging
    /// to `(agent_id, session_id)`. Intended only for rolling back unanswered system-injected
    /// prompts (such as timed-out main-event digests) before retry so transcripts never spam.
    pub fn delete_entries_by_seq(
        &self,
        agent_id: &str,
        session_id: &str,
        seqs: &[i64],
    ) -> Result<usize, DomainError> {
        if seqs.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| DomainError::Storage(format!("begin archive delete tx: {e}")))?;
        let mut removed = 0usize;
        {
            let mut del_history = tx
                .prepare_cached(
                    "DELETE FROM chat_history WHERE seq = ?1 AND agent_id = ?2 AND session_id = ?3",
                )
                .map_err(|e| DomainError::Storage(format!("prepare chat_history delete: {e}")))?;
            let mut del_fts = tx
                .prepare_cached("DELETE FROM chat_history_fts WHERE seq = ?1")
                .map_err(|e| {
                    DomainError::Storage(format!("prepare chat_history_fts delete: {e}"))
                })?;
            for &seq in seqs {
                let n = del_history
                    .execute(params![seq, agent_id, session_id])
                    .map_err(|e| DomainError::Storage(format!("delete chat_history seq {seq}: {e}")))?;
                if n > 0 {
                    removed += n;
                    let _ = del_fts.execute(params![seq]);
                }
            }
        }
        tx.commit()
            .map_err(|e| DomainError::Storage(format!("commit archive delete tx: {e}")))?;
        Ok(removed)
    }

    pub fn get_by_seq(&self, seq: i64) -> Result<Option<HistoryRow>, DomainError> {
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        conn.query_row(
            "SELECT seq, agent_id, session_id, session_kind, role, content, thinking,
                    tool_calls_json, tool_call_id, tool_name, tool_path, created_at, origin
             FROM chat_history WHERE seq = ?1",
            params![seq],
            row_to_history,
        )
        .optional()
        .map_err(|e| DomainError::Storage(format!("get chat_history seq {seq}: {e}")))
    }

    /// Return chronological transcript rows for a session (most recent `limit`, optionally before `before_seq`).
    pub fn list_session_history(
        &self,
        agent_id: &str,
        session_id: Option<&str>,
        limit: usize,
        before_seq: Option<i64>,
    ) -> Result<Vec<HistoryRow>, DomainError> {
        let limit = limit.clamp(1, 500) as i64;
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let mut rows = Vec::new();
        match (session_id, before_seq) {
            (Some(sid), Some(before)) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT seq, agent_id, session_id, session_kind, role, content, thinking,
                                tool_calls_json, tool_call_id, tool_name, tool_path, created_at, origin
                         FROM chat_history
                         WHERE agent_id = ?1 AND session_id = ?2 AND seq < ?3
                         ORDER BY seq DESC LIMIT ?4",
                    )
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                let iter = stmt
                    .query_map(params![agent_id, sid, before, limit], row_to_history)
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                for r in iter {
                    rows.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
                }
            }
            (Some(sid), None) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT seq, agent_id, session_id, session_kind, role, content, thinking,
                                tool_calls_json, tool_call_id, tool_name, tool_path, created_at, origin
                         FROM chat_history
                         WHERE agent_id = ?1 AND session_id = ?2
                         ORDER BY seq DESC LIMIT ?3",
                    )
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                let iter = stmt
                    .query_map(params![agent_id, sid, limit], row_to_history)
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                for r in iter {
                    rows.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
                }
            }
            (None, Some(before)) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT seq, agent_id, session_id, session_kind, role, content, thinking,
                                tool_calls_json, tool_call_id, tool_name, tool_path, created_at, origin
                         FROM chat_history
                         WHERE agent_id = ?1 AND seq < ?2
                         ORDER BY seq DESC LIMIT ?3",
                    )
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                let iter = stmt
                    .query_map(params![agent_id, before, limit], row_to_history)
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                for r in iter {
                    rows.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
                }
            }
            (None, None) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT seq, agent_id, session_id, session_kind, role, content, thinking,
                                tool_calls_json, tool_call_id, tool_name, tool_path, created_at, origin
                         FROM chat_history
                         WHERE agent_id = ?1
                         ORDER BY seq DESC LIMIT ?2",
                    )
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                let iter = stmt
                    .query_map(params![agent_id, limit], row_to_history)
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                for r in iter {
                    rows.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
                }
            }
        }
        rows.reverse();
        Ok(rows)
    }

    /// Read a contiguous slice `(after_seq, upto_seq]` for asynchronous hub compaction inspection.
    pub fn get_slice(
        &self,
        agent_id: &str,
        session_id: &str,
        after_seq: i64,
        upto_seq: i64,
    ) -> Result<Vec<HistoryRow>, DomainError> {
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT seq, agent_id, session_id, session_kind, role, content, thinking,
                        tool_calls_json, tool_call_id, tool_name, tool_path, created_at, origin
                 FROM chat_history
                 WHERE agent_id = ?1 AND session_id = ?2 AND seq > ?3 AND seq <= ?4
                 ORDER BY seq ASC",
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let iter = stmt
            .query_map(
                params![agent_id, session_id, after_seq, upto_seq],
                row_to_history,
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for r in iter {
            out.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    /// Full-text search across historical chat logs via CJK-friendly FTS5.
    pub fn search_history(
        &self,
        query: &str,
        agent_id: Option<&str>,
        session_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<HistoryRow>, DomainError> {
        let limit = limit.clamp(1, 100) as i64;
        let Some(fts_query) = build_fts_query(query) else {
            return Ok(Vec::new());
        };
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let mut sql = String::from(
            "SELECT h.seq, h.agent_id, h.session_id, h.session_kind, h.role, h.content, h.thinking,
                    h.tool_calls_json, h.tool_call_id, h.tool_name, h.tool_path, h.created_at, h.origin
             FROM chat_history_fts f
             JOIN chat_history h ON h.seq = f.seq
             WHERE chat_history_fts MATCH ?1",
        );
        let mut bound: Vec<rusqlite::types::Value> = vec![fts_query.into()];
        if let Some(aid) = agent_id {
            sql.push_str(&format!(" AND h.agent_id = ?{}", bound.len() + 1));
            bound.push(aid.to_owned().into());
        }
        if let Some(sid) = session_id {
            sql.push_str(&format!(" AND h.session_id = ?{}", bound.len() + 1));
            bound.push(sid.to_owned().into());
        }
        sql.push_str(&format!(
            " ORDER BY bm25(chat_history_fts), h.seq DESC LIMIT ?{}",
            bound.len() + 1
        ));
        bound.push(limit.into());

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| DomainError::Storage(format!("prepare history search: {e}")))?;
        let iter = stmt
            .query_map(rusqlite::params_from_iter(bound), row_to_history)
            .map_err(|e| DomainError::Storage(format!("exec history search: {e}")))?;
        let mut rows = Vec::new();
        for r in iter {
            rows.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(rows)
    }

    /// List distinct `(agent_id, session_id)` threads present in `chat_history`, most recent first.
    pub fn list_archived_sessions(
        &self,
        limit: usize,
    ) -> Result<Vec<ArchivedSessionSummary>, DomainError> {
        let limit = limit.clamp(1, 2000) as i64;
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT agent_id, session_id, session_kind, COUNT(*) AS cnt,
                        MIN(created_at) AS first_at, MAX(created_at) AS last_at, MAX(seq) AS max_seq
                 FROM chat_history
                 GROUP BY agent_id, session_id
                 ORDER BY max_seq DESC
                 LIMIT ?1",
            )
            .map_err(|e| DomainError::Storage(format!("prepare list_archived_sessions: {e}")))?;
        let iter = stmt
            .query_map(params![limit], |r| {
                Ok(ArchivedSessionSummary {
                    agent_id: r.get(0)?,
                    session_id: r.get(1)?,
                    session_kind: r.get(2)?,
                    message_count: r.get::<_, i64>(3)?.max(0) as usize,
                    first_at: r.get(4)?,
                    last_at: r.get(5)?,
                    max_seq: r.get(6)?,
                })
            })
            .map_err(|e| DomainError::Storage(format!("exec list_archived_sessions: {e}")))?;
        let mut out = Vec::new();
        for row in iter {
            out.push(row.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn record_event(
        &self,
        agent_id: &str,
        session_id: &str,
        kind: &str,
        payload: &Value,
    ) -> Result<i64, DomainError> {
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        conn.execute(
            "INSERT INTO run_events (agent_id, session_id, kind, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                agent_id,
                session_id,
                kind,
                payload.to_string(),
                Utc::now().to_rfc3339(),
            ],
        )
        .map_err(|e| DomainError::Storage(format!("insert run_events: {e}")))?;
        Ok(conn.last_insert_rowid())
    }

    /// #93 同卡同缺陷活跃委派去重闸的读取口径：按 kind 前缀检索近期 run_events 行，
    /// 最新在前。读取失败时调用方应放行（fail-open，与 #87① 恢复器「宁漏不重」互补：
    /// 恢复器宁漏防重复续派，闸门放行防误拒正常派发）。
    pub fn list_events_by_kind_prefix(
        &self,
        kind_prefix: &str,
        since_rfc3339: &str,
        limit: usize,
    ) -> Result<Vec<RunEventRow>, DomainError> {
        let limit = limit.clamp(1, 500) as i64;
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, agent_id, session_id, kind, payload_json, created_at FROM run_events
                 WHERE created_at >= ?1 AND kind LIKE ?2 || '%'
                 ORDER BY id DESC LIMIT ?3",
            )
            .map_err(|e| DomainError::Storage(format!("prepare list_events_by_kind_prefix: {e}")))?;
        let iter = stmt
            .query_map(params![since_rfc3339, kind_prefix, limit], |row| {
                let created_at: String = row.get(5)?;
                Ok(RunEventRow {
                    id: row.get(0)?,
                    agent_id: row.get(1)?,
                    session_id: row.get(2)?,
                    kind: row.get(3)?,
                    payload: serde_json::from_str(&row.get::<_, String>(4)?)
                        .unwrap_or_else(|_| serde_json::Value::Null),
                    created_at: chrono::DateTime::parse_from_rfc3339(&created_at)
                        .map(|dt| dt.with_timezone(&chrono::Utc))
                        .unwrap_or_else(|_| chrono::Utc::now()),
                })
            })
            .map_err(|e| {
                DomainError::Storage(format!("exec list_events_by_kind_prefix: {e}"))
            })?;
        let mut out = Vec::new();
        for row in iter {
            out.push(row.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    /// Record one lightweight runtime skill invocation telemetry row for 0-Token degradation detection.
    #[allow(clippy::too_many_arguments)]
    pub fn record_skill_telemetry(
        &self,
        agent_id: &str,
        session_id: &str,
        pack_id: &str,
        pack_version: &str,
        skill_id: &str,
        variant_kind: &str,
        variant_key: &str,
        variant_sha256: &str,
        canonical_model: &str,
        outcome: &str,
        tokens_used: u64,
        latency_ms: u64,
    ) -> Result<i64, DomainError> {
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        conn.execute(
            "INSERT INTO skill_telemetry (
                agent_id, session_id, pack_id, pack_version, skill_id, variant_kind,
                variant_key, variant_sha256, canonical_model, outcome, tokens_used, latency_ms, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                agent_id,
                session_id,
                pack_id,
                pack_version,
                skill_id,
                variant_kind,
                variant_key,
                variant_sha256,
                canonical_model,
                outcome,
                tokens_used as i64,
                latency_ms as i64,
                Utc::now().to_rfc3339(),
            ],
        )
        .map_err(|e| DomainError::Storage(format!("insert skill_telemetry: {e}")))?;
        Ok(conn.last_insert_rowid())
    }

    /// 0-Token SQL aggregation detecting `(pack_id, skill_id, canonical_model)` tuples that are
    /// either degraded (success rate < `min_success_rate`) or running on generic fallback with
    /// enough traffic (`>= min_runs`) to justify autonomous self-training.
    pub fn detect_training_candidates(
        &self,
        min_runs: usize,
        min_success_rate: f64,
    ) -> Result<Vec<TrainingCandidateSummary>, DomainError> {
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT pack_id, skill_id, canonical_model,
                        COUNT(*) AS total_runs,
                        SUM(CASE WHEN outcome = 'ok' THEN 1 ELSE 0 END) AS ok_runs,
                        SUM(CASE WHEN variant_kind = 'generic' THEN 1 ELSE 0 END) AS generic_runs,
                        AVG(tokens_used) AS avg_tokens
                 FROM skill_telemetry
                 GROUP BY pack_id, skill_id, canonical_model
                 HAVING COUNT(*) >= ?1
                 ORDER BY (CAST(ok_runs AS REAL) / COUNT(*)) ASC, COUNT(*) DESC",
            )
            .map_err(|e| {
                DomainError::Storage(format!("prepare detect_training_candidates: {e}"))
            })?;
        let iter = stmt
            .query_map(params![min_runs as i64], |row| {
                let total_runs: i64 = row.get(3)?;
                let ok_runs: i64 = row.get(4)?;
                let generic_runs: i64 = row.get(5)?;
                let avg_tokens: f64 = row.get::<_, Option<f64>>(6)?.unwrap_or(0.0);
                let success_rate = if total_runs <= 0 {
                    1.0
                } else {
                    (ok_runs as f64) / (total_runs as f64)
                };
                let reason = if success_rate < min_success_rate {
                    "degraded_success_rate".to_owned()
                } else if generic_runs > 0 {
                    "missing_model_trained_variant".to_owned()
                } else {
                    "healthy".to_owned()
                };
                Ok(TrainingCandidateSummary {
                    pack_id: row.get(0)?,
                    skill_id: row.get(1)?,
                    canonical_model: row.get(2)?,
                    total_runs: total_runs as usize,
                    ok_runs: ok_runs as usize,
                    generic_runs: generic_runs as usize,
                    success_rate,
                    avg_tokens,
                    reason,
                })
            })
            .map_err(|e| DomainError::Storage(format!("exec detect_training_candidates: {e}")))?;
        let mut out = Vec::new();
        for item in iter {
            let row = item.map_err(|e| DomainError::Storage(e.to_string()))?;
            if row.reason != "healthy" {
                out.push(row);
            }
        }
        Ok(out)
    }

    pub fn upsert_review_ticket(&self, ticket: &ReviewTicketRecord) -> Result<(), DomainError> {
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let details_json = serde_json::to_string(&ticket.details).unwrap_or_else(|_| "null".into());
        let allowed_decisions_json =
            serde_json::to_string(&ticket.allowed_decisions).unwrap_or_else(|_| "[]".into());
        let stages_history_json =
            serde_json::to_string(&ticket.stages_history).unwrap_or_else(|_| "[]".into());
        conn.execute(
            "INSERT INTO review_tickets (
                id, agent_id, session_id, tool_name, source, category, flow, risk, title,
                summary, reason, approval_key, stage_index, stage_total, stage_label,
                details_json, allowed_decisions_json, stages_history_json,
                status, final_decision, decision_reason, created_at, updated_at, resolved_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9,
                ?10, ?11, ?12, ?13, ?14, ?15,
                ?16, ?17, ?18,
                ?19, ?20, ?21, ?22, ?23, ?24
            )
            ON CONFLICT(id) DO UPDATE SET
                stage_index = excluded.stage_index,
                stage_total = excluded.stage_total,
                stage_label = excluded.stage_label,
                allowed_decisions_json = excluded.allowed_decisions_json,
                stages_history_json = excluded.stages_history_json,
                status = excluded.status,
                final_decision = excluded.final_decision,
                decision_reason = excluded.decision_reason,
                updated_at = excluded.updated_at,
                resolved_at = excluded.resolved_at",
            params![
                ticket.id,
                ticket.agent_id,
                ticket.session_id,
                ticket.tool_name,
                ticket.source,
                ticket.category,
                ticket.flow,
                ticket.risk,
                ticket.title,
                ticket.summary,
                ticket.reason,
                ticket.approval_key,
                ticket.stage_index as i64,
                ticket.stage_total as i64,
                ticket.stage_label,
                details_json,
                allowed_decisions_json,
                stages_history_json,
                ticket.status,
                ticket.final_decision,
                ticket.decision_reason,
                ticket.created_at,
                ticket.updated_at,
                ticket.resolved_at,
            ],
        )
        .map_err(|e| DomainError::Storage(format!("upsert review_tickets: {e}")))?;
        Ok(())
    }

    pub fn list_review_tickets(
        &self,
        agent_id: Option<&str>,
        status: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ReviewTicketRecord>, DomainError> {
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let lim = limit.clamp(1, 200) as i64;
        let agent_filter = agent_id.map(str::trim).filter(|s| !s.is_empty());
        let status_filter = status.map(str::trim).filter(|s| !s.is_empty());
        let mut out = Vec::new();
        match (agent_filter, status_filter) {
            (Some(a), Some(st)) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, agent_id, session_id, tool_name, source, category, flow, risk, title,
                                summary, reason, approval_key, stage_index, stage_total, stage_label,
                                details_json, allowed_decisions_json, stages_history_json,
                                status, final_decision, decision_reason, created_at, updated_at, resolved_at
                         FROM review_tickets WHERE agent_id = ?1 AND status = ?2
                         ORDER BY created_at DESC LIMIT ?3",
                    )
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                let iter = stmt
                    .query_map(params![a, st, lim], row_to_review_ticket)
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                for r in iter {
                    out.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
                }
            }
            (Some(a), None) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, agent_id, session_id, tool_name, source, category, flow, risk, title,
                                summary, reason, approval_key, stage_index, stage_total, stage_label,
                                details_json, allowed_decisions_json, stages_history_json,
                                status, final_decision, decision_reason, created_at, updated_at, resolved_at
                         FROM review_tickets WHERE agent_id = ?1
                         ORDER BY created_at DESC LIMIT ?2",
                    )
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                let iter = stmt
                    .query_map(params![a, lim], row_to_review_ticket)
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                for r in iter {
                    out.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
                }
            }
            (None, Some(st)) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, agent_id, session_id, tool_name, source, category, flow, risk, title,
                                summary, reason, approval_key, stage_index, stage_total, stage_label,
                                details_json, allowed_decisions_json, stages_history_json,
                                status, final_decision, decision_reason, created_at, updated_at, resolved_at
                         FROM review_tickets WHERE status = ?1
                         ORDER BY created_at DESC LIMIT ?2",
                    )
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                let iter = stmt
                    .query_map(params![st, lim], row_to_review_ticket)
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                for r in iter {
                    out.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
                }
            }
            (None, None) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, agent_id, session_id, tool_name, source, category, flow, risk, title,
                                summary, reason, approval_key, stage_index, stage_total, stage_label,
                                details_json, allowed_decisions_json, stages_history_json,
                                status, final_decision, decision_reason, created_at, updated_at, resolved_at
                         FROM review_tickets
                         ORDER BY created_at DESC LIMIT ?1",
                    )
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                let iter = stmt
                    .query_map(params![lim], row_to_review_ticket)
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                for r in iter {
                    out.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
                }
            }
        }
        Ok(out)
    }

    pub fn get_review_ticket(&self, id: &str) -> Result<Option<ReviewTicketRecord>, DomainError> {
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        conn.query_row(
            "SELECT id, agent_id, session_id, tool_name, source, category, flow, risk, title,
                    summary, reason, approval_key, stage_index, stage_total, stage_label,
                    details_json, allowed_decisions_json, stages_history_json,
                    status, final_decision, decision_reason, created_at, updated_at, resolved_at
             FROM review_tickets WHERE id = ?1",
            params![id],
            row_to_review_ticket,
        )
        .optional()
        .map_err(|e| DomainError::Storage(format!("get review_ticket: {e}")))
    }
    /// session's latest user prompt & assistant/tool snippets for failure analysis.
    pub fn list_failed_trajectories(
        &self,
        pack_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<FailedTrajectorySample>, DomainError> {
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let lim = limit.clamp(1, 200) as i64;
        let sql = if pack_filter.is_some_and(|s| !s.trim().is_empty()) {
            "SELECT agent_id, session_id, pack_id, skill_id, canonical_model, variant_kind, outcome, created_at
             FROM skill_telemetry
             WHERE outcome != 'ok' AND pack_id = ?1
             ORDER BY id DESC LIMIT ?2"
        } else {
            "SELECT agent_id, session_id, pack_id, skill_id, canonical_model, variant_kind, outcome, created_at
             FROM skill_telemetry
             WHERE outcome != 'ok'
             ORDER BY id DESC LIMIT ?1"
        };
        let mut stmt = conn
            .prepare(sql)
            .map_err(|e| DomainError::Storage(format!("prepare failed trajectories: {e}")))?;

        let raw_rows: Vec<(
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
        )> = if let Some(pid) = pack_filter.map(str::trim).filter(|s| !s.is_empty()) {
            stmt.query_map(params![pid, lim], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            })
            .map_err(|e| DomainError::Storage(e.to_string()))?
            .filter_map(Result::ok)
            .collect()
        } else {
            stmt.query_map(params![lim], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            })
            .map_err(|e| DomainError::Storage(e.to_string()))?
            .filter_map(Result::ok)
            .collect()
        };

        let mut samples = Vec::with_capacity(raw_rows.len());
        for (
            agent_id,
            session_id,
            pack_id,
            skill_id,
            canonical_model,
            variant_kind,
            outcome,
            created_at,
        ) in raw_rows
        {
            let user_prompt: String = conn
                .query_row(
                    "SELECT content FROM chat_history
                     WHERE agent_id = ?1 AND session_id = ?2 AND role = 'user'
                     ORDER BY seq DESC LIMIT 1",
                    params![agent_id, session_id],
                    |r| r.get(0),
                )
                .optional()
                .unwrap_or(None)
                .unwrap_or_default();

            let assistant_excerpt: String = conn
                .query_row(
                    "SELECT content FROM chat_history
                     WHERE agent_id = ?1 AND session_id = ?2 AND role = 'assistant'
                     ORDER BY seq DESC LIMIT 1",
                    params![agent_id, session_id],
                    |r| r.get(0),
                )
                .optional()
                .unwrap_or(None)
                .unwrap_or_default();

            let mut tool_err_stmt = conn
                .prepare(
                    "SELECT COALESCE(tool_name, 'tool'), content FROM chat_history
                     WHERE agent_id = ?1 AND session_id = ?2 AND role = 'tool'
                     ORDER BY seq DESC LIMIT 6",
                )
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            let tool_snippets: Vec<String> = tool_err_stmt
                .query_map(params![agent_id, session_id], |r| {
                    let tn: String = r.get(0)?;
                    let c: String = r.get(1)?;
                    let clipped: String = c.chars().take(240).collect();
                    Ok(format!("[{tn}] {clipped}"))
                })
                .map_err(|e| DomainError::Storage(e.to_string()))?
                .filter_map(Result::ok)
                .collect();

            samples.push(FailedTrajectorySample {
                agent_id,
                session_id,
                pack_id,
                skill_id,
                canonical_model,
                variant_kind,
                outcome,
                user_prompt,
                assistant_excerpt: assistant_excerpt.chars().take(600).collect(),
                tool_snippets,
                created_at,
            });
        }
        Ok(samples)
    }

    /// Record one 0-Token per-turn kernel observability row across both API and ACP engines.
    pub fn record_kernel_metric(&self, m: &NewKernelMetric<'_>) -> Result<i64, DomainError> {
        let cache_hit_ratio = if m.prompt_tokens > 0 {
            ((m.cached_tokens as f64) / (m.prompt_tokens as f64)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let err_summary: String = m.error_summary.chars().take(400).collect();
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        conn.execute(
            "INSERT INTO kernel_metrics (
                agent_id, session_id, session_kind, engine, model,
                prompt_tokens, completion_tokens, cached_tokens, cache_hit_ratio,
                total_ms, tool_calls, tool_errors, edit_mismatches, doom_loop_hits,
                retries, mind_recall_ms, mind_hits, outcome, error_summary, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
            params![
                m.agent_id,
                m.session_id,
                session_kind_str(m.session_kind),
                m.engine,
                m.model,
                m.prompt_tokens as i64,
                m.completion_tokens as i64,
                m.cached_tokens as i64,
                cache_hit_ratio,
                m.total_ms as i64,
                m.tool_calls as i64,
                m.tool_errors as i64,
                m.edit_mismatches as i64,
                m.doom_loop_hits as i64,
                m.retries as i64,
                m.mind_recall_ms as i64,
                m.mind_hits as i64,
                m.outcome,
                err_summary,
                Utc::now().to_rfc3339(),
            ],
        )
        .map_err(|e| DomainError::Storage(format!("insert kernel_metrics: {e}")))?;
        Ok(conn.last_insert_rowid())
    }

    pub fn recent_kernel_metrics(&self, limit: usize) -> Result<Vec<KernelMetricRow>, DomainError> {
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        query_recent_kernel_metrics(&conn, limit)
    }

    /// 0-Token SQL diagnosis of kernel runtime efficiency & stability over the latest `window_size` turns.
    pub fn diagnose_kernel_health(
        &self,
        window_size: usize,
    ) -> Result<KernelHealthDiagnosis, DomainError> {
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        diagnose_kernel_from_conn(&conn, window_size, false)
    }

    /// Strictly read-only 0-Token kernel diagnosis against an external SQLite database path
    /// (e.g., live `astmora-app` `.db` inspected from CLI).
    /// Falls back to `llm_call_logs` when `kernel_metrics` has not yet accumulated rows.
    pub fn diagnose_kernel_health_readonly(
        db_path: &Path,
        window_size: usize,
    ) -> Result<KernelHealthDiagnosis, DomainError> {
        let flags =
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(db_path, flags).map_err(|e| {
            DomainError::Storage(format!("open readonly sqlite {}: {e}", db_path.display()))
        })?;
        let _ = conn.busy_timeout(std::time::Duration::from_millis(3000));
        diagnose_kernel_from_conn(&conn, window_size, true)
    }

    /// Prune unbounded operational telemetry tables (`run_events`, `llm_call_logs`,
    /// `kernel_metrics`) while NEVER touching durable `chat_history` or `memory_records`.
    pub fn prune_telemetry(
        &self,
        policy: &TelemetryRetentionPolicy,
    ) -> Result<TelemetryPruneReport, DomainError> {
        let now = Utc::now();
        let telemetry_cutoff =
            (now - chrono::Duration::days(policy.retention_days.max(1))).to_rfc3339();
        let metrics_cutoff = (now
            - chrono::Duration::days(policy.kernel_metrics_retention_days.max(1)))
        .to_rfc3339();

        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let run_events_deleted = prune_table_by_retention(
            &conn,
            "run_events",
            policy.max_run_events,
            &telemetry_cutoff,
        )?;
        let llm_call_logs_deleted = prune_table_by_retention(
            &conn,
            "llm_call_logs",
            policy.max_llm_call_logs,
            &telemetry_cutoff,
        )?;
        let kernel_metrics_deleted = prune_table_by_retention(
            &conn,
            "kernel_metrics",
            policy.max_kernel_metrics,
            &metrics_cutoff,
        )?;
        let trace_spans_deleted = prune_table_by_retention(
            &conn,
            "trace_spans",
            policy.max_trace_spans,
            &telemetry_cutoff,
        )?;

        let total_deleted = run_events_deleted
            + llm_call_logs_deleted
            + kernel_metrics_deleted
            + trace_spans_deleted;
        let wal_checkpointed = if total_deleted > 0 {
            conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);")
                .is_ok()
        } else {
            false
        };

        Ok(TelemetryPruneReport {
            run_events_deleted,
            llm_call_logs_deleted,
            kernel_metrics_deleted,
            trace_spans_deleted,
            wal_checkpointed,
        })
    }

    /// Resolve ephemeral worker `chat_history` retention days from env
    /// (`ASTMORA_EPHEMERAL_CHAT_RETENTION_DAYS`, default 14; set `0` to disable).
    pub fn ephemeral_chat_retention_days_from_env() -> i64 {
        match std::env::var("ASTMORA_EPHEMERAL_CHAT_RETENTION_DAYS")
            .ok()
            .and_then(|v| v.trim().parse::<i64>().ok())
        {
            Some(0) => 0,
            Some(n) => n.clamp(1, 3650),
            None => 14,
        }
    }

    /// Prune aged non-interactive ephemeral `chat_history` rows (`background`, `fork`,
    /// `compact`, `review`, `coach`) and their matching `chat_history_fts` entries in bounded
    /// batches while STRICTLY preserving all `main` interactive chat history and
    /// `memory_distill_watermarks`.
    pub fn prune_ephemeral_chat_history(
        &self,
        retention_days: i64,
        max_delete_per_cycle: usize,
    ) -> Result<usize, DomainError> {
        if retention_days <= 0 || max_delete_per_cycle == 0 {
            return Ok(0);
        }
        let cutoff = (Utc::now() - chrono::Duration::days(retention_days)).to_rfc3339();
        let limit = max_delete_per_cycle.clamp(1, 50_000) as i64;
        let mut conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let seqs: Vec<i64> = {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT seq FROM chat_history
                     WHERE session_kind IN ('background', 'fork', 'compact', 'review', 'coach')
                       AND created_at < ?1
                     ORDER BY seq ASC
                     LIMIT ?2",
                )
                .map_err(|e| DomainError::Storage(format!("prepare prune_ephemeral_chat_history: {e}")))?;
            let rows = stmt
                .query_map(params![cutoff, limit], |r| r.get::<_, i64>(0))
                .map_err(|e| DomainError::Storage(format!("query prune_ephemeral_chat_history: {e}")))?;
            rows.filter_map(Result::ok).collect()
        };
        if seqs.is_empty() {
            return Ok(0);
        }

        let tx = conn
            .transaction()
            .map_err(|e| DomainError::Storage(format!("begin prune_ephemeral_chat_history tx: {e}")))?;
        let mut deleted = 0usize;
        {
            let mut del_fts = tx
                .prepare_cached("DELETE FROM chat_history_fts WHERE seq = ?1")
                .map_err(|e| DomainError::Storage(format!("prepare fts delete: {e}")))?;
            let mut del_row = tx
                .prepare_cached("DELETE FROM chat_history WHERE seq = ?1")
                .map_err(|e| DomainError::Storage(format!("prepare chat_history delete: {e}")))?;
            for seq in &seqs {
                let _ = del_fts.execute(params![seq]);
                deleted += del_row
                    .execute(params![seq])
                    .map_err(|e| DomainError::Storage(format!("delete chat_history seq {seq}: {e}")))?;
            }
        }
        if deleted >= 500 {
            let _ = tx.execute(
                "INSERT INTO chat_history_fts(chat_history_fts) VALUES('optimize')",
                [],
            );
        }
        tx.commit()
            .map_err(|e| DomainError::Storage(format!("commit prune_ephemeral_chat_history: {e}")))?;
        if deleted > 0 {
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
        }
        Ok(deleted)
    }

    /// Record one structured runtime trace span (turn / context / llm_call / tool_exec / etc.).
    pub fn record_trace_span(&self, s: &NewTraceSpan<'_>) -> Result<i64, DomainError> {
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let input_json =
            serde_json::to_string(&s.input_summary).unwrap_or_else(|_| "{}".to_owned());
        let output_json =
            serde_json::to_string(&s.output_summary).unwrap_or_else(|_| "{}".to_owned());
        let metrics_json = serde_json::to_string(&s.metrics).unwrap_or_else(|_| "{}".to_owned());
        conn.execute(
            "INSERT OR REPLACE INTO trace_spans (
                span_id, trace_id, parent_span_id, agent_id, session_id, round,
                kind, name, status, started_at_ms, duration_ms, error_code,
                input_summary_json, output_summary_json, metrics_json, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                s.span_id,
                s.trace_id,
                s.parent_span_id,
                s.agent_id,
                s.session_id,
                s.round as i64,
                s.kind.as_str(),
                s.name,
                s.status.as_str(),
                s.started_at_ms,
                s.duration_ms as i64,
                s.error_code,
                input_json,
                output_json,
                metrics_json,
                Utc::now().to_rfc3339(),
            ],
        )
        .map_err(|e| DomainError::Storage(format!("insert trace_spans: {e}")))?;
        Ok(conn.last_insert_rowid())
    }

    pub fn list_trace_spans(
        &self,
        agent_id: &str,
        session_id: &str,
        limit: usize,
    ) -> Result<Vec<TraceSpanRow>, DomainError> {
        let lim = limit.clamp(1, 2000) as i64;
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, span_id, trace_id, parent_span_id, agent_id, session_id, round,
                        kind, name, status, started_at_ms, duration_ms, error_code,
                        input_summary_json, output_summary_json, metrics_json, created_at
                 FROM trace_spans
                 WHERE agent_id = ?1 AND session_id = ?2
                 ORDER BY id DESC
                 LIMIT ?3",
            )
            .map_err(|e| DomainError::Storage(format!("prepare list_trace_spans: {e}")))?;
        let iter = stmt
            .query_map(params![agent_id, session_id, lim], |row| {
                let in_raw: String = row.get(13)?;
                let out_raw: String = row.get(14)?;
                let met_raw: String = row.get(15)?;
                Ok(TraceSpanRow {
                    id: row.get(0)?,
                    span_id: row.get(1)?,
                    trace_id: row.get(2)?,
                    parent_span_id: row.get(3)?,
                    agent_id: row.get(4)?,
                    session_id: row.get(5)?,
                    round: row.get::<_, i64>(6)?.max(0) as usize,
                    kind: row.get(7)?,
                    name: row.get(8)?,
                    status: row.get(9)?,
                    started_at_ms: row.get(10)?,
                    duration_ms: row.get::<_, i64>(11)?.max(0) as u64,
                    error_code: row.get(12)?,
                    input_summary: serde_json::from_str(&in_raw).unwrap_or_default(),
                    output_summary: serde_json::from_str(&out_raw).unwrap_or_default(),
                    metrics: serde_json::from_str(&met_raw).unwrap_or_default(),
                    created_at: row.get(16)?,
                })
            })
            .map_err(|e| DomainError::Storage(format!("query list_trace_spans: {e}")))?;
        let mut out = Vec::new();
        for r in iter {
            out.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn list_trace_spans_by_trace(
        &self,
        trace_id: &str,
    ) -> Result<Vec<TraceSpanRow>, DomainError> {
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, span_id, trace_id, parent_span_id, agent_id, session_id, round,
                        kind, name, status, started_at_ms, duration_ms, error_code,
                        input_summary_json, output_summary_json, metrics_json, created_at
                 FROM trace_spans
                 WHERE trace_id = ?1
                 ORDER BY id ASC",
            )
            .map_err(|e| DomainError::Storage(format!("prepare list_trace_spans_by_trace: {e}")))?;
        let iter = stmt
            .query_map(params![trace_id], |row| {
                let in_raw: String = row.get(13)?;
                let out_raw: String = row.get(14)?;
                let met_raw: String = row.get(15)?;
                Ok(TraceSpanRow {
                    id: row.get(0)?,
                    span_id: row.get(1)?,
                    trace_id: row.get(2)?,
                    parent_span_id: row.get(3)?,
                    agent_id: row.get(4)?,
                    session_id: row.get(5)?,
                    round: row.get::<_, i64>(6)?.max(0) as usize,
                    kind: row.get(7)?,
                    name: row.get(8)?,
                    status: row.get(9)?,
                    started_at_ms: row.get(10)?,
                    duration_ms: row.get::<_, i64>(11)?.max(0) as u64,
                    error_code: row.get(12)?,
                    input_summary: serde_json::from_str(&in_raw).unwrap_or_default(),
                    output_summary: serde_json::from_str(&out_raw).unwrap_or_default(),
                    metrics: serde_json::from_str(&met_raw).unwrap_or_default(),
                    created_at: row.get(16)?,
                })
            })
            .map_err(|e| DomainError::Storage(format!("query list_trace_spans_by_trace: {e}")))?;
        let mut out = Vec::new();
        for r in iter {
            out.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn summarize_session_trace(
        &self,
        agent_id: &str,
        session_id: &str,
        limit: usize,
    ) -> Result<SessionTraceSummary, DomainError> {
        let spans = self.list_trace_spans(agent_id, session_id, limit)?;
        Ok(build_session_trace_summary(agent_id, session_id, &spans))
    }

    pub fn export_sanitized_replay(
        &self,
        agent_id: &str,
        session_id: &str,
        model_hint: Option<&str>,
        limit: usize,
    ) -> Result<SanitizedReplayBundle, DomainError> {
        let spans = self.list_trace_spans(agent_id, session_id, limit)?;
        Ok(build_sanitized_replay_bundle(
            agent_id, session_id, model_hint, spans,
        ))
    }

    pub fn top_tool_error_codes(&self, limit: usize) -> Result<Vec<ErrorCodeCount>, DomainError> {
        let lim = limit.clamp(1, 50) as i64;
        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT CASE WHEN TRIM(error_code) = '' THEN 'tool_error' ELSE error_code END AS code,
                        COUNT(*) AS cnt
                 FROM trace_spans
                 WHERE kind = 'tool_exec' AND status != 'ok'
                 GROUP BY code
                 ORDER BY cnt DESC, code ASC
                 LIMIT ?1",
            )
            .map_err(|e| DomainError::Storage(format!("prepare top_tool_error_codes: {e}")))?;
        let iter = stmt
            .query_map(params![lim], |row| {
                Ok(ErrorCodeCount {
                    error_code: row.get(0)?,
                    count: row.get::<_, i64>(1)?.max(0) as usize,
                })
            })
            .map_err(|e| DomainError::Storage(format!("query top_tool_error_codes: {e}")))?;
        let mut out = Vec::new();
        for r in iter {
            out.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn diagnose_trace_pain_points(
        &self,
        window_days: i64,
        limit: usize,
    ) -> Result<TraceDiagnoseReport, DomainError> {
        use std::collections::BTreeMap;

        let clamped_days = window_days.clamp(1, 90);
        let max_sessions = limit.clamp(1, 50);
        let cutoff_ms = Utc::now()
            .timestamp_millis()
            .saturating_sub(clamped_days.saturating_mul(86_400_000));

        #[derive(Default)]
        struct SessionAcc {
            turn_count: usize,
            tool_calls: usize,
            tool_errors: usize,
            ratio_sum: f64,
            ratio_count: usize,
            prompt_tokens: u64,
            cached_tokens: u64,
            error_counts: BTreeMap<String, usize>,
            last_seen_at: String,
        }

        let conn = self.conn.lock().expect("archive sqlite mutex poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT agent_id, session_id, kind, status, error_code, metrics_json, created_at
                 FROM trace_spans
                 WHERE started_at_ms >= ?1
                 ORDER BY id DESC",
            )
            .map_err(|e| {
                DomainError::Storage(format!("prepare diagnose_trace_pain_points: {e}"))
            })?;

        let mut total_spans = 0usize;
        let mut total_turns = 0usize;
        let mut total_tool_calls = 0usize;
        let mut total_tool_errors = 0usize;
        let mut total_ratio_sum = 0.0f64;
        let mut total_ratio_count = 0usize;
        let mut total_prompt_tokens = 0u64;
        let mut total_cached_tokens = 0u64;
        let mut global_errors: BTreeMap<String, usize> = BTreeMap::new();
        let mut sessions: BTreeMap<(String, String), SessionAcc> = BTreeMap::new();

        let rows = stmt
            .query_map(params![cutoff_ms], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                ))
            })
            .map_err(|e| DomainError::Storage(format!("query diagnose_trace_pain_points: {e}")))?;

        for item in rows {
            let (agent_id, session_id, kind, status, error_code, metrics_json, created_at) =
                item.map_err(|e| DomainError::Storage(e.to_string()))?;
            total_spans += 1;
            let acc = sessions.entry((agent_id, session_id)).or_default();
            if created_at > acc.last_seen_at {
                acc.last_seen_at = created_at;
            }
            match kind.as_str() {
                "turn" => {
                    total_turns += 1;
                    acc.turn_count += 1;
                }
                "tool_exec" => {
                    total_tool_calls += 1;
                    acc.tool_calls += 1;
                    if status != "ok" {
                        total_tool_errors += 1;
                        acc.tool_errors += 1;
                        let code = if error_code.trim().is_empty() {
                            "tool_error".to_owned()
                        } else {
                            error_code.trim().to_owned()
                        };
                        *global_errors.entry(code.clone()).or_insert(0) += 1;
                        *acc.error_counts.entry(code).or_insert(0) += 1;
                    }
                }
                "llm_call" => {
                    let metrics: Value = serde_json::from_str(&metrics_json).unwrap_or(Value::Null);
                    let pt = metrics
                        .get("prompt_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let ct = metrics
                        .get("cached_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    total_prompt_tokens = total_prompt_tokens.saturating_add(pt);
                    total_cached_tokens = total_cached_tokens.saturating_add(ct);
                    acc.prompt_tokens = acc.prompt_tokens.saturating_add(pt);
                    acc.cached_tokens = acc.cached_tokens.saturating_add(ct);
                    if let Some(ratio) = metrics.get("cache_hit_ratio").and_then(Value::as_f64) {
                        let clamped = ratio.clamp(0.0, 1.0);
                        total_ratio_sum += clamped;
                        total_ratio_count += 1;
                        acc.ratio_sum += clamped;
                        acc.ratio_count += 1;
                    } else if pt > 0 {
                        let ratio = ((ct as f64) / (pt as f64)).clamp(0.0, 1.0);
                        total_ratio_sum += ratio;
                        total_ratio_count += 1;
                        acc.ratio_sum += ratio;
                        acc.ratio_count += 1;
                    }
                }
                _ => {}
            }
        }

        let avg_cache_hit_ratio = if total_ratio_count > 0 {
            (total_ratio_sum / total_ratio_count as f64).clamp(0.0, 1.0)
        } else if total_prompt_tokens > 0 {
            ((total_cached_tokens as f64) / (total_prompt_tokens as f64)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let tool_error_rate = if total_tool_calls > 0 {
            total_tool_errors as f64 / total_tool_calls as f64
        } else {
            0.0
        };

        let mut top_error_codes: Vec<ErrorCodeCount> = global_errors
            .into_iter()
            .map(|(error_code, count)| ErrorCodeCount { error_code, count })
            .collect();
        top_error_codes.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| a.error_code.cmp(&b.error_code))
        });
        top_error_codes.truncate(15);

        let mut pain_sessions: Vec<TracePainSession> = sessions
            .into_iter()
            .map(|((agent_id, session_id), acc)| {
                let top_error_code = acc
                    .error_counts
                    .into_iter()
                    .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
                    .map(|(code, _)| code);
                let sess_error_rate = if acc.tool_calls > 0 {
                    acc.tool_errors as f64 / acc.tool_calls as f64
                } else {
                    0.0
                };
                let sess_cache_ratio = if acc.ratio_count > 0 {
                    (acc.ratio_sum / acc.ratio_count as f64).clamp(0.0, 1.0)
                } else if acc.prompt_tokens > 0 {
                    ((acc.cached_tokens as f64) / (acc.prompt_tokens as f64)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let replay_endpoint =
                    format!("/api/agent/{agent_id}/sessions/{session_id}/export-replay");
                TracePainSession {
                    agent_id,
                    session_id,
                    turn_count: acc.turn_count,
                    tool_calls: acc.tool_calls,
                    tool_errors: acc.tool_errors,
                    tool_error_rate: sess_error_rate,
                    avg_cache_hit_ratio: sess_cache_ratio,
                    top_error_code,
                    last_seen_at: acc.last_seen_at,
                    replay_endpoint,
                }
            })
            .collect();

        pain_sessions.sort_by(|a, b| {
            b.tool_errors
                .cmp(&a.tool_errors)
                .then_with(|| a.avg_cache_hit_ratio.total_cmp(&b.avg_cache_hit_ratio))
                .then_with(|| b.last_seen_at.cmp(&a.last_seen_at))
        });
        pain_sessions.truncate(max_sessions);

        let friction_summary =
            summarize_friction_events_with_conn(&conn, clamped_days).unwrap_or_default();

        Ok(TraceDiagnoseReport {
            schema_version: 2,
            window_days: clamped_days,
            total_spans,
            total_turns,
            total_tool_calls,
            total_tool_errors,
            tool_error_rate,
            avg_cache_hit_ratio,
            top_error_codes,
            pain_sessions,
            friction_summary,
            generated_at: Utc::now().to_rfc3339(),
        })
    }

    pub fn record_friction_event(&self, ev: &NewFrictionEvent) -> Result<i64, DomainError> {
        let conn = self.conn.lock().expect("archive mutex poisoned");
        let detail_json = serde_json::to_string(&ev.detail).unwrap_or_else(|_| "{}".to_owned());
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO session_friction_events
                (agent_id, session_id, turn_span_id, kind, severity, count, detail_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                ev.agent_id,
                ev.session_id,
                ev.turn_span_id,
                ev.kind,
                ev.severity,
                ev.count.max(1),
                detail_json,
                now,
            ],
        )
        .map_err(|e| DomainError::Storage(format!("insert session_friction_events: {e}")))?;
        Ok(conn.last_insert_rowid())
    }

    pub fn list_friction_events(
        &self,
        agent_id: Option<&str>,
        session_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<FrictionEventRow>, DomainError> {
        let conn = self.conn.lock().expect("archive mutex poisoned");
        let lim = limit.clamp(1, 200) as i64;
        let mut out = Vec::new();
        match (agent_id, session_id) {
            (Some(aid), Some(sid)) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, agent_id, session_id, turn_span_id, kind, severity, count, detail_json, created_at
                         FROM session_friction_events
                         WHERE agent_id = ?1 AND session_id = ?2
                         ORDER BY id DESC LIMIT ?3",
                    )
                    .map_err(|e| DomainError::Storage(format!("prepare friction list: {e}")))?;
                let rows = stmt
                    .query_map(params![aid, sid, lim], row_to_friction_event)
                    .map_err(|e| DomainError::Storage(format!("query friction list: {e}")))?;
                for r in rows.flatten() {
                    out.push(r);
                }
            }
            (Some(aid), None) => {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, agent_id, session_id, turn_span_id, kind, severity, count, detail_json, created_at
                         FROM session_friction_events
                         WHERE agent_id = ?1
                         ORDER BY id DESC LIMIT ?2",
                    )
                    .map_err(|e| DomainError::Storage(format!("prepare friction list: {e}")))?;
                let rows = stmt
                    .query_map(params![aid, lim], row_to_friction_event)
                    .map_err(|e| DomainError::Storage(format!("query friction list: {e}")))?;
                for r in rows.flatten() {
                    out.push(r);
                }
            }
            _ => {
                let mut stmt = conn
                    .prepare(
                        "SELECT id, agent_id, session_id, turn_span_id, kind, severity, count, detail_json, created_at
                         FROM session_friction_events
                         ORDER BY id DESC LIMIT ?1",
                    )
                    .map_err(|e| DomainError::Storage(format!("prepare friction list: {e}")))?;
                let rows = stmt
                    .query_map(params![lim], row_to_friction_event)
                    .map_err(|e| DomainError::Storage(format!("query friction list: {e}")))?;
                for r in rows.flatten() {
                    out.push(r);
                }
            }
        }
        Ok(out)
    }

    pub fn summarize_friction_events(
        &self,
        window_days: i64,
    ) -> Result<Vec<FrictionKindSummary>, DomainError> {
        let conn = self.conn.lock().expect("archive mutex poisoned");
        summarize_friction_events_with_conn(&conn, window_days)
    }
}

fn summarize_friction_events_with_conn(
    conn: &Connection,
    window_days: i64,
) -> Result<Vec<FrictionKindSummary>, DomainError> {
    let cutoff = (Utc::now() - chrono::Duration::days(window_days.clamp(1, 90))).to_rfc3339();
    let mut stmt = conn
        .prepare(
            "SELECT kind, MAX(severity), COUNT(*), COALESCE(SUM(count), 0), COUNT(DISTINCT agent_id || ':' || session_id)
             FROM session_friction_events
             WHERE created_at >= ?1
             GROUP BY kind
             ORDER BY COUNT(*) DESC, SUM(count) DESC",
        )
        .map_err(|e| DomainError::Storage(format!("prepare friction summary: {e}")))?;
    let rows = stmt
        .query_map(params![cutoff], |row| {
            Ok(FrictionKindSummary {
                kind: row.get(0)?,
                severity: row.get(1)?,
                event_count: row.get::<_, i64>(2)?.max(0) as usize,
                total_hits: row.get(3)?,
                affected_sessions: row.get::<_, i64>(4)?.max(0) as usize,
            })
        })
        .map_err(|e| DomainError::Storage(format!("query friction summary: {e}")))?;
    let mut out = Vec::new();
    for r in rows.flatten() {
        out.push(r);
    }
    Ok(out)
}

fn prune_table_by_retention(
    conn: &Connection,
    table: &str,
    max_rows: usize,
    cutoff_iso: &str,
) -> Result<usize, DomainError> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
            params![table],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| DomainError::Storage(format!("check table {table}: {e}")))?;
    if exists.is_none() {
        return Ok(0);
    }
    let deleted_age = conn
        .execute(
            &format!("DELETE FROM {table} WHERE created_at < ?1"),
            params![cutoff_iso],
        )
        .map_err(|e| DomainError::Storage(format!("prune {table} by age: {e}")))?;
    let deleted_cap = conn
        .execute(
            &format!(
                "DELETE FROM {table}
                 WHERE id <= (
                     SELECT COALESCE(
                         (SELECT id FROM {table} ORDER BY id DESC LIMIT 1 OFFSET ?1),
                         -1
                     )
                 )"
            ),
            params![max_rows as i64],
        )
        .map_err(|e| DomainError::Storage(format!("prune {table} by count cap: {e}")))?;
    Ok(deleted_age + deleted_cap)
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct TelemetryRetentionPolicy {
    pub max_run_events: usize,
    pub max_llm_call_logs: usize,
    pub max_kernel_metrics: usize,
    #[serde(default = "default_max_trace_spans")]
    pub max_trace_spans: usize,
    pub retention_days: i64,
    pub kernel_metrics_retention_days: i64,
}

fn default_max_trace_spans() -> usize {
    50_000
}

impl Default for TelemetryRetentionPolicy {
    fn default() -> Self {
        Self {
            max_run_events: 50_000,
            max_llm_call_logs: 20_000,
            max_kernel_metrics: 20_000,
            max_trace_spans: 50_000,
            retention_days: 30,
            kernel_metrics_retention_days: 90,
        }
    }
}

impl TelemetryRetentionPolicy {
    pub fn from_env() -> Self {
        let max_run_events = std::env::var("ASTMORA_MAX_RUN_EVENTS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map(|n| n.clamp(500, 500_000))
            .unwrap_or(50_000);
        let max_llm_call_logs = std::env::var("ASTMORA_MAX_LLM_CALL_LOGS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map(|n| n.clamp(500, 500_000))
            .unwrap_or(20_000);
        let max_trace_spans = std::env::var("ASTMORA_MAX_TRACE_SPANS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map(|n| n.clamp(500, 500_000))
            .unwrap_or(50_000);
        let retention_days = std::env::var("ASTMORA_TELEMETRY_RETENTION_DAYS")
            .ok()
            .and_then(|v| v.trim().parse::<i64>().ok())
            .map(|n| n.clamp(1, 3650))
            .unwrap_or(30);
        Self {
            max_run_events,
            max_llm_call_logs,
            max_kernel_metrics: 20_000,
            max_trace_spans,
            retention_days,
            kernel_metrics_retention_days: (retention_days * 3).clamp(30, 3650),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TelemetryPruneReport {
    pub run_events_deleted: usize,
    pub llm_call_logs_deleted: usize,
    pub kernel_metrics_deleted: usize,
    #[serde(default)]
    pub trace_spans_deleted: usize,
    pub wal_checkpointed: bool,
}

#[derive(Clone, Debug)]
pub struct NewKernelMetric<'a> {
    pub agent_id: &'a str,
    pub session_id: &'a str,
    pub session_kind: SessionKind,
    pub engine: &'a str,
    pub model: &'a str,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cached_tokens: u64,
    pub total_ms: u64,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub edit_mismatches: usize,
    pub doom_loop_hits: usize,
    pub retries: usize,
    pub mind_recall_ms: u64,
    pub mind_hits: usize,
    pub outcome: &'a str,
    pub error_summary: &'a str,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KernelMetricRow {
    pub id: i64,
    pub agent_id: String,
    pub session_id: String,
    pub session_kind: String,
    pub engine: String,
    pub model: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cached_tokens: u64,
    pub cache_hit_ratio: f64,
    pub total_ms: u64,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub edit_mismatches: usize,
    pub doom_loop_hits: usize,
    pub retries: usize,
    pub mind_recall_ms: u64,
    pub mind_hits: usize,
    pub outcome: String,
    pub error_summary: String,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KernelModelMetricSummary {
    pub engine: String,
    pub model: String,
    pub turns: usize,
    pub ok_turns: usize,
    pub error_turns: usize,
    pub avg_latency_ms: f64,
    pub avg_cache_hit_rate: f64,
    pub cache_measured_turns: usize,
    pub prompt_tokens_total: u64,
    pub cached_tokens_total: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KernelHealthIssue {
    pub code: String,
    pub severity: String,
    pub summary: String,
    pub detail: String,
    pub metric_value: f64,
    pub threshold: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KernelHealthDiagnosis {
    pub source: String,
    pub window_size: usize,
    pub total_turns: usize,
    pub api_turns: usize,
    pub acp_turns: usize,
    pub ok_rate: f64,
    pub error_rate: f64,
    pub timeout_rate: f64,
    pub doom_loop_rate: f64,
    pub tool_error_rate: f64,
    pub edit_mismatch_rate: f64,
    pub avg_latency_ms: f64,
    pub p95_latency_ms: u64,
    pub avg_cache_hit_rate: f64,
    pub mind_recall_turns: usize,
    pub models: Vec<KernelModelMetricSummary>,
    pub issues: Vec<KernelHealthIssue>,
    pub needs_kernel_evolution: bool,
}

fn sqlite_table_exists(conn: &Connection, table: &str) -> Result<bool, DomainError> {
    let exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![table],
            |r| r.get(0),
        )
        .map_err(|e| DomainError::Storage(format!("check table {table}: {e}")))?;
    Ok(exists > 0)
}

fn query_recent_kernel_metrics(
    conn: &Connection,
    limit: usize,
) -> Result<Vec<KernelMetricRow>, DomainError> {
    let lim = limit.clamp(1, 2000) as i64;
    let mut stmt = conn
        .prepare(
            "SELECT id, agent_id, session_id, session_kind, engine, model,
                    prompt_tokens, completion_tokens, cached_tokens, cache_hit_ratio,
                    total_ms, tool_calls, tool_errors, edit_mismatches, doom_loop_hits,
                    retries, mind_recall_ms, mind_hits, outcome, error_summary, created_at
             FROM kernel_metrics
             ORDER BY id DESC
             LIMIT ?1",
        )
        .map_err(|e| DomainError::Storage(format!("prepare recent_kernel_metrics: {e}")))?;
    let iter = stmt
        .query_map(params![lim], |row| {
            Ok(KernelMetricRow {
                id: row.get(0)?,
                agent_id: row.get(1)?,
                session_id: row.get(2)?,
                session_kind: row.get(3)?,
                engine: row.get(4)?,
                model: row.get(5)?,
                prompt_tokens: row.get::<_, i64>(6)?.max(0) as u64,
                completion_tokens: row.get::<_, i64>(7)?.max(0) as u64,
                cached_tokens: row.get::<_, i64>(8)?.max(0) as u64,
                cache_hit_ratio: row.get(9)?,
                total_ms: row.get::<_, i64>(10)?.max(0) as u64,
                tool_calls: row.get::<_, i64>(11)?.max(0) as usize,
                tool_errors: row.get::<_, i64>(12)?.max(0) as usize,
                edit_mismatches: row.get::<_, i64>(13)?.max(0) as usize,
                doom_loop_hits: row.get::<_, i64>(14)?.max(0) as usize,
                retries: row.get::<_, i64>(15)?.max(0) as usize,
                mind_recall_ms: row.get::<_, i64>(16)?.max(0) as u64,
                mind_hits: row.get::<_, i64>(17)?.max(0) as usize,
                outcome: row.get(18)?,
                error_summary: row.get(19)?,
                created_at: row.get(20)?,
            })
        })
        .map_err(|e| DomainError::Storage(format!("query recent_kernel_metrics: {e}")))?;
    let mut out = Vec::new();
    for r in iter {
        out.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
    }
    Ok(out)
}

fn query_llm_call_logs_as_metrics(
    conn: &Connection,
    limit: usize,
) -> Result<Vec<KernelMetricRow>, DomainError> {
    let lim = limit.clamp(1, 2000) as i64;
    let mut stmt = conn
        .prepare(
            "SELECT id, COALESCE(agent_id, ''), COALESCE(window_id, ''), COALESCE(model_id, ''),
                    COALESCE(prompt_tokens, 0), COALESCE(completion_tokens, 0),
                    COALESCE(cached_tokens, 0), COALESCE(latency_ms, 0),
                    COALESCE(status, 'ok'), COALESCE(error_message, ''), COALESCE(created_at, '')
             FROM llm_call_logs
             ORDER BY id DESC
             LIMIT ?1",
        )
        .map_err(|e| DomainError::Storage(format!("prepare fallback llm_call_logs: {e}")))?;
    let iter = stmt
        .query_map(params![lim], |row| {
            let prompt_tokens = row.get::<_, i64>(4)?.max(0) as u64;
            let completion_tokens = row.get::<_, i64>(5)?.max(0) as u64;
            let cached_tokens = row.get::<_, i64>(6)?.max(0) as u64;
            let raw_status: String = row.get(8)?;
            let err_msg: String = row.get(9)?;
            let lower_err = err_msg.to_ascii_lowercase();
            let outcome = match raw_status.as_str() {
                "ok" => "ok".to_owned(),
                "cancelled" => "cancelled".to_owned(),
                _ if lower_err.contains("timed out") || lower_err.contains("timeout") => {
                    "timeout".to_owned()
                }
                _ => "error".to_owned(),
            };
            let cache_hit_ratio = if prompt_tokens > 0 {
                ((cached_tokens as f64) / (prompt_tokens as f64)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            Ok(KernelMetricRow {
                id: row.get(0)?,
                agent_id: row.get(1)?,
                session_id: row.get(2)?,
                session_kind: "main".to_owned(),
                engine: "api".to_owned(),
                model: row.get(3)?,
                prompt_tokens,
                completion_tokens,
                cached_tokens,
                cache_hit_ratio,
                total_ms: row.get::<_, i64>(7)?.max(0) as u64,
                tool_calls: 0,
                tool_errors: 0,
                edit_mismatches: 0,
                doom_loop_hits: 0,
                retries: 0,
                mind_recall_ms: 0,
                mind_hits: 0,
                outcome,
                error_summary: err_msg,
                created_at: row.get(10)?,
            })
        })
        .map_err(|e| DomainError::Storage(format!("query fallback llm_call_logs: {e}")))?;
    let mut out = Vec::new();
    for r in iter {
        out.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
    }
    Ok(out)
}

fn diagnose_kernel_from_conn(
    conn: &Connection,
    window_size: usize,
    allow_llm_fallback: bool,
) -> Result<KernelHealthDiagnosis, DomainError> {
    let win = window_size.clamp(1, 2000);
    let mut source = "empty";
    let mut rows = Vec::new();

    if sqlite_table_exists(conn, "kernel_metrics")? {
        rows = query_recent_kernel_metrics(conn, win)?;
        if !rows.is_empty() {
            source = "kernel_metrics";
        }
    }
    if rows.is_empty() && allow_llm_fallback && sqlite_table_exists(conn, "llm_call_logs")? {
        rows = query_llm_call_logs_as_metrics(conn, win)?;
        if !rows.is_empty() {
            source = "llm_call_logs_fallback";
        }
    }

    if rows.is_empty() {
        return Ok(KernelHealthDiagnosis {
            source: source.to_owned(),
            window_size: win,
            total_turns: 0,
            api_turns: 0,
            acp_turns: 0,
            ok_rate: 1.0,
            error_rate: 0.0,
            timeout_rate: 0.0,
            doom_loop_rate: 0.0,
            tool_error_rate: 0.0,
            edit_mismatch_rate: 0.0,
            avg_latency_ms: 0.0,
            p95_latency_ms: 0,
            avg_cache_hit_rate: 0.0,
            mind_recall_turns: 0,
            models: Vec::new(),
            issues: Vec::new(),
            needs_kernel_evolution: false,
        });
    }

    let total_turns = rows.len();
    let mut api_turns = 0usize;
    let mut acp_turns = 0usize;
    let mut ok_turns = 0usize;
    let mut error_turns = 0usize;
    let mut timeout_turns = 0usize;
    let mut doom_turns = 0usize;
    let mut sum_tool_calls = 0usize;
    let mut sum_tool_errors = 0usize;
    let mut sum_edit_mismatches = 0usize;
    let mut mind_recall_turns = 0usize;
    let mut latencies: Vec<u64> = Vec::with_capacity(total_turns);
    let mut cache_ratios: Vec<f64> = Vec::new();

    #[derive(Default)]
    struct ModelAcc {
        turns: usize,
        ok_turns: usize,
        error_turns: usize,
        latency_sum: u128,
        cache_ratio_sum: f64,
        cache_measured_turns: usize,
        prompt_tokens_total: u64,
        cached_tokens_total: u64,
        large_prompt_turns: usize,
        large_cache_ratio_sum: f64,
    }
    let mut per_model: std::collections::BTreeMap<(String, String), ModelAcc> =
        std::collections::BTreeMap::new();

    for r in &rows {
        if r.engine.starts_with("acp") {
            acp_turns += 1;
        } else {
            api_turns += 1;
        }
        match r.outcome.as_str() {
            "ok" => ok_turns += 1,
            "timeout" => timeout_turns += 1,
            "error" => error_turns += 1,
            _ => {}
        }
        if r.outcome == "doom_loop" || r.doom_loop_hits > 0 {
            doom_turns += 1;
        }
        sum_tool_calls += r.tool_calls;
        sum_tool_errors += r.tool_errors;
        sum_edit_mismatches += r.edit_mismatches;
        if r.mind_hits > 0 || r.mind_recall_ms > 0 {
            mind_recall_turns += 1;
        }
        latencies.push(r.total_ms);
        if r.prompt_tokens > 0 {
            cache_ratios.push(r.cache_hit_ratio);
        }

        let acc = per_model
            .entry((r.engine.clone(), r.model.clone()))
            .or_default();
        acc.turns += 1;
        if r.outcome == "ok" {
            acc.ok_turns += 1;
        } else if matches!(r.outcome.as_str(), "error" | "timeout") {
            acc.error_turns += 1;
        }
        acc.latency_sum += r.total_ms as u128;
        acc.prompt_tokens_total = acc.prompt_tokens_total.saturating_add(r.prompt_tokens);
        acc.cached_tokens_total = acc.cached_tokens_total.saturating_add(r.cached_tokens);
        if r.prompt_tokens > 0 {
            acc.cache_measured_turns += 1;
            acc.cache_ratio_sum += r.cache_hit_ratio;
        }
        if r.prompt_tokens >= 4_000 {
            acc.large_prompt_turns += 1;
            acc.large_cache_ratio_sum += r.cache_hit_ratio;
        }
    }

    latencies.sort_unstable();
    let p95_idx = (((latencies.len() as f64) * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(latencies.len() - 1);
    let p95_latency_ms = latencies[p95_idx];
    let avg_latency_ms =
        (latencies.iter().map(|&v| v as u128).sum::<u128>() as f64) / (total_turns as f64);
    let avg_cache_hit_rate = if cache_ratios.is_empty() {
        0.0
    } else {
        cache_ratios.iter().sum::<f64>() / (cache_ratios.len() as f64)
    };

    let ok_rate = (ok_turns as f64) / (total_turns as f64);
    let error_rate = (error_turns as f64) / (total_turns as f64);
    let timeout_rate = (timeout_turns as f64) / (total_turns as f64);
    let doom_loop_rate = (doom_turns as f64) / (total_turns as f64);
    let tool_error_rate = if sum_tool_calls > 0 {
        (sum_tool_errors as f64) / (sum_tool_calls as f64)
    } else {
        0.0
    };
    let edit_mismatch_rate = if sum_tool_calls > 0 {
        (sum_edit_mismatches as f64) / (sum_tool_calls as f64)
    } else {
        0.0
    };

    let mut issues = Vec::new();
    let fail_rate = error_rate + timeout_rate;
    if total_turns >= 5 && fail_rate >= 0.10 {
        let severity = if fail_rate >= 0.25 {
            "critical"
        } else {
            "warning"
        };
        issues.push(KernelHealthIssue {
            code: "high_failure_rate".to_owned(),
            severity: severity.to_owned(),
            summary: format!(
                "Turn failure/timeout rate is {:.1}% ({}/{})",
                fail_rate * 100.0,
                error_turns + timeout_turns,
                total_turns
            ),
            detail: format!(
                "error_turns={error_turns}, timeout_turns={timeout_turns} across latest {total_turns} turns"
            ),
            metric_value: fail_rate,
            threshold: if severity == "critical" { 0.25 } else { 0.10 },
        });
    }
    if total_turns >= 5 && doom_loop_rate >= 0.10 {
        issues.push(KernelHealthIssue {
            code: "high_doom_loop_rate".to_owned(),
            severity: "warning".to_owned(),
            summary: format!(
                "Doom-loop incidence is {:.1}% ({doom_turns}/{total_turns})",
                doom_loop_rate * 100.0
            ),
            detail: "Repeated tool calls or circuit breaks exceeded 10% of recent turns".to_owned(),
            metric_value: doom_loop_rate,
            threshold: 0.10,
        });
    }
    if sum_tool_calls >= 10 && tool_error_rate >= 0.25 {
        issues.push(KernelHealthIssue {
            code: "high_tool_error_rate".to_owned(),
            severity: "warning".to_owned(),
            summary: format!(
                "Tool error rate is {:.1}% ({sum_tool_errors}/{sum_tool_calls})",
                tool_error_rate * 100.0
            ),
            detail:
                "Investigate tool schema validation, file path normalization, or sandbox errors"
                    .to_owned(),
            metric_value: tool_error_rate,
            threshold: 0.25,
        });
    }
    if sum_edit_mismatches >= 3 && sum_tool_calls > 0 && edit_mismatch_rate >= 0.20 {
        issues.push(KernelHealthIssue {
            code: "high_edit_mismatch_rate".to_owned(),
            severity: "warning".to_owned(),
            summary: format!(
                "Edit/patch mismatch rate is {:.1}% ({sum_edit_mismatches}/{sum_tool_calls} calls)",
                edit_mismatch_rate * 100.0
            ),
            detail: "Frequent edit target mismatches suggest tightening relaxed matching or read/edit guidance".to_owned(),
            metric_value: edit_mismatch_rate,
            threshold: 0.20,
        });
    }
    if total_turns >= 5 && p95_latency_ms >= 60_000 {
        issues.push(KernelHealthIssue {
            code: "high_p95_latency".to_owned(),
            severity: "warning".to_owned(),
            summary: format!("P95 turn latency is {p95_latency_ms}ms (>= 60000ms)"),
            detail: format!("avg_latency_ms={avg_latency_ms:.0}, p95_latency_ms={p95_latency_ms}"),
            metric_value: p95_latency_ms as f64,
            threshold: 60_000.0,
        });
    }

    let mut models = Vec::with_capacity(per_model.len());
    for ((engine, model), acc) in per_model {
        let model_avg_latency = (acc.latency_sum as f64) / (acc.turns as f64);
        let model_avg_cache = if acc.cache_measured_turns > 0 {
            acc.cache_ratio_sum / (acc.cache_measured_turns as f64)
        } else {
            0.0
        };
        if engine == "api" && acc.large_prompt_turns >= 5 {
            let large_avg_cache = acc.large_cache_ratio_sum / (acc.large_prompt_turns as f64);
            if large_avg_cache < 0.20 {
                issues.push(KernelHealthIssue {
                    code: "low_cache_hit_rate".to_owned(),
                    severity: "warning".to_owned(),
                    summary: format!(
                        "Low KV cache hit rate ({:.1}%) on API model `{model}` across {} large-prompt turns (>=4k tokens)",
                        large_avg_cache * 100.0,
                        acc.large_prompt_turns
                    ),
                    detail: "Check upstream cached_tokens parsing or prompt prefix stability for this provider/protocol".to_owned(),
                    metric_value: large_avg_cache,
                    threshold: 0.20,
                });
            }
        }
        models.push(KernelModelMetricSummary {
            engine,
            model,
            turns: acc.turns,
            ok_turns: acc.ok_turns,
            error_turns: acc.error_turns,
            avg_latency_ms: model_avg_latency,
            avg_cache_hit_rate: model_avg_cache,
            cache_measured_turns: acc.cache_measured_turns,
            prompt_tokens_total: acc.prompt_tokens_total,
            cached_tokens_total: acc.cached_tokens_total,
        });
    }
    models.sort_by(|a, b| b.turns.cmp(&a.turns).then_with(|| a.model.cmp(&b.model)));

    let needs_kernel_evolution = issues
        .iter()
        .any(|i| i.severity == "critical" || i.severity == "warning");

    Ok(KernelHealthDiagnosis {
        source: source.to_owned(),
        window_size: win,
        total_turns,
        api_turns,
        acp_turns,
        ok_rate,
        error_rate,
        timeout_rate,
        doom_loop_rate,
        tool_error_rate,
        edit_mismatch_rate,
        avg_latency_ms,
        p95_latency_ms,
        avg_cache_hit_rate,
        mind_recall_turns,
        models,
        issues,
        needs_kernel_evolution,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FailedTrajectorySample {
    pub agent_id: String,
    pub session_id: String,
    pub pack_id: String,
    pub skill_id: String,
    pub canonical_model: String,
    pub variant_kind: String,
    pub outcome: String,
    pub user_prompt: String,
    pub assistant_excerpt: String,
    pub tool_snippets: Vec<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrainingCandidateSummary {
    pub pack_id: String,
    pub skill_id: String,
    pub canonical_model: String,
    pub total_runs: usize,
    pub ok_runs: usize,
    pub generic_runs: usize,
    pub success_rate: f64,
    pub avg_tokens: f64,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewTicketRecord {
    pub id: String,
    pub agent_id: String,
    pub session_id: String,
    pub tool_name: String,
    pub source: String,
    pub category: String,
    pub flow: String,
    pub risk: String,
    pub title: String,
    pub summary: String,
    pub reason: String,
    pub approval_key: String,
    pub stage_index: u32,
    pub stage_total: u32,
    pub stage_label: String,
    pub details: Value,
    pub allowed_decisions: Vec<String>,
    pub stages_history: Value,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_decision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_reason: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
}

fn row_to_review_ticket(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReviewTicketRecord> {
    let details_raw: String = row.get(15)?;
    let allowed_raw: String = row.get(16)?;
    let history_raw: String = row.get(17)?;
    let details: Value = serde_json::from_str(&details_raw).unwrap_or(Value::Null);
    let allowed_decisions: Vec<String> = serde_json::from_str(&allowed_raw).unwrap_or_default();
    let stages_history: Value =
        serde_json::from_str(&history_raw).unwrap_or_else(|_| Value::Array(Vec::new()));
    Ok(ReviewTicketRecord {
        id: row.get(0)?,
        agent_id: row.get(1)?,
        session_id: row.get(2)?,
        tool_name: row.get(3)?,
        source: row.get(4)?,
        category: row.get(5)?,
        flow: row.get(6)?,
        risk: row.get(7)?,
        title: row.get(8)?,
        summary: row.get(9)?,
        reason: row.get(10)?,
        approval_key: row.get(11)?,
        stage_index: row.get::<_, i64>(12)?.max(0) as u32,
        stage_total: row.get::<_, i64>(13)?.max(1) as u32,
        stage_label: row.get(14)?,
        details,
        allowed_decisions,
        stages_history,
        status: row.get(18)?,
        final_decision: row.get(19)?,
        decision_reason: row.get(20)?,
        created_at: row.get(21)?,
        updated_at: row.get(22)?,
        resolved_at: row.get(23)?,
    })
}

fn row_to_friction_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<FrictionEventRow> {
    let detail_raw: String = row.get(7)?;
    let detail = serde_json::from_str::<Value>(&detail_raw)
        .unwrap_or_else(|_| Value::Object(Default::default()));
    Ok(FrictionEventRow {
        id: row.get(0)?,
        agent_id: row.get(1)?,
        session_id: row.get(2)?,
        turn_span_id: row.get(3)?,
        kind: row.get(4)?,
        severity: row.get(5)?,
        count: row.get(6)?,
        detail,
        created_at: row.get(8)?,
    })
}

fn session_kind_str(kind: SessionKind) -> &'static str {
    match kind {
        SessionKind::Main => "main",
        SessionKind::Fork => "fork",
        SessionKind::Compact => "compact",
        SessionKind::Background => "background",
        SessionKind::Review => "review",
    }
}

fn ensure_chat_history_migrations(conn: &Connection) -> Result<(), DomainError> {
    let mut stmt = conn
        .prepare("PRAGMA table_info(chat_history)")
        .map_err(|e| DomainError::Storage(format!("inspect chat_history columns: {e}")))?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(|e| DomainError::Storage(format!("query chat_history columns: {e}")))?
        .filter_map(|r| r.ok())
        .collect();
    if !cols.iter().any(|c| c == "origin") {
        conn.execute("ALTER TABLE chat_history ADD COLUMN origin TEXT", [])
            .map_err(|e| DomainError::Storage(format!("migrate chat_history.origin: {e}")))?;
    }
    Ok(())
}

fn row_to_history(row: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryRow> {
    let tool_calls_raw: Option<String> = row.get(7)?;
    let tool_calls = tool_calls_raw
        .and_then(|s| serde_json::from_str::<Vec<ToolCall>>(&s).ok())
        .unwrap_or_default();
    let created_raw: String = row.get(11)?;
    let created_at = DateTime::parse_from_rfc3339(&created_raw)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    let origin: Option<String> = row.get(12).ok().flatten().filter(|s: &String| !s.trim().is_empty());
    Ok(HistoryRow {
        seq: row.get(0)?,
        agent_id: row.get(1)?,
        session_id: row.get(2)?,
        session_kind: row.get(3)?,
        role: row.get(4)?,
        content: row.get(5)?,
        thinking: row.get(6)?,
        tool_calls,
        tool_call_id: row.get(8)?,
        tool_name: row.get(9)?,
        tool_path: row.get(10)?,
        created_at,
        origin,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_and_searches_chinese_and_english_history() {
        let store = ArchiveStore::open_in_memory().unwrap();
        let seq1 = store
            .append(&NewHistoryEntry {
                agent_id: "intelligence-hub",
                session_id: "main",
                session_kind: SessionKind::Main,
                role: MessageRole::User,
                content: "排查米家网关 UDP 54321 端口超时问题",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: Utc::now(),
            })
            .unwrap();
        let seq2 = store
            .append(&NewHistoryEntry {
                agent_id: "intelligence-hub",
                session_id: "main",
                session_kind: SessionKind::Main,
                role: MessageRole::Assistant,
                content: "确认是局域网网卡绑定错误导致广播超时。",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: Utc::now(),
            })
            .unwrap();

        assert!(seq2 > seq1);
        let hits = store
            .search_history("米家 54321", Some("intelligence-hub"), None, 10)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].seq, seq1);

        let slice = store
            .get_slice("intelligence-hub", "main", 0, seq2)
            .unwrap();
        assert_eq!(slice.len(), 2);
    }

    #[test]
    fn append_batch_commits_atomically_with_monotonic_seqs_and_fts() {
        let store = ArchiveStore::open_in_memory().unwrap();
        let now = Utc::now();
        let entries = vec![
            NewHistoryEntry {
                agent_id: "software-lead",
                session_id: "main",
                session_kind: SessionKind::Main,
                role: MessageRole::Tool,
                content: "batch read alpha_token_xyz",
                thinking: None,
                tool_calls: &[],
                tool_call_id: Some("c1"),
                tool_name: Some("read"),
                tool_path: Some("/repo/a.rs"),
                created_at: now,
            },
            NewHistoryEntry {
                agent_id: "software-lead",
                session_id: "main",
                session_kind: SessionKind::Main,
                role: MessageRole::Tool,
                content: "batch read beta_token_xyz",
                thinking: None,
                tool_calls: &[],
                tool_call_id: Some("c2"),
                tool_name: Some("read"),
                tool_path: Some("/repo/b.rs"),
                created_at: now,
            },
            NewHistoryEntry {
                agent_id: "software-lead",
                session_id: "main",
                session_kind: SessionKind::Main,
                role: MessageRole::Tool,
                content: "批量写入完成 gamma_token_xyz",
                thinking: None,
                tool_calls: &[],
                tool_call_id: Some("c3"),
                tool_name: Some("apply_patch"),
                tool_path: Some("/repo/a.rs"),
                created_at: now,
            },
        ];

        let seqs = store.append_batch(&entries).unwrap();
        assert_eq!(seqs.len(), 3);
        assert!(seqs[0] < seqs[1] && seqs[1] < seqs[2]);

        let hits = store
            .search_history("gamma_token_xyz", Some("software-lead"), Some("main"), 10)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].seq, seqs[2]);
        assert_eq!(
            store
                .get_slice("software-lead", "main", 0, seqs[2])
                .unwrap()
                .len(),
            3
        );
        assert!(store.append_batch(&[]).unwrap().is_empty());
    }

    #[test]
    fn kernel_metrics_record_and_diagnose_healthy_vs_degraded() {
        let store = ArchiveStore::open_in_memory().unwrap();
        for i in 0..6 {
            store
                .record_kernel_metric(&NewKernelMetric {
                    agent_id: "software-lead",
                    session_id: "main",
                    session_kind: SessionKind::Main,
                    engine: "api",
                    model: "MiniMax-M3.1-Flash",
                    prompt_tokens: 8000,
                    completion_tokens: 200,
                    cached_tokens: 7200,
                    total_ms: 2500 + i * 100,
                    tool_calls: 2,
                    tool_errors: 0,
                    edit_mismatches: 0,
                    doom_loop_hits: 0,
                    retries: 0,
                    mind_recall_ms: 12,
                    mind_hits: 2,
                    outcome: "ok",
                    error_summary: "",
                })
                .unwrap();
        }
        let recent = store.recent_kernel_metrics(10).unwrap();
        assert_eq!(recent.len(), 6);
        assert!((recent[0].cache_hit_ratio - 0.90).abs() < 1e-6);

        let healthy = store.diagnose_kernel_health(50).unwrap();
        assert_eq!(healthy.source, "kernel_metrics");
        assert_eq!(healthy.total_turns, 6);
        assert_eq!(healthy.mind_recall_turns, 6);
        assert!(!healthy.needs_kernel_evolution);
        assert!(healthy.issues.is_empty());

        // Inject degraded turns: 0% cache hit on >=4k prompts, timeouts, tool/edit errors, doom loop.
        for _ in 0..6 {
            store
                .record_kernel_metric(&NewKernelMetric {
                    agent_id: "software-lead",
                    session_id: "main",
                    session_kind: SessionKind::Main,
                    engine: "api",
                    model: "glm-5.4",
                    prompt_tokens: 10_000,
                    completion_tokens: 150,
                    cached_tokens: 0,
                    total_ms: 75_000,
                    tool_calls: 4,
                    tool_errors: 3,
                    edit_mismatches: 2,
                    doom_loop_hits: 1,
                    retries: 1,
                    mind_recall_ms: 0,
                    mind_hits: 0,
                    outcome: "timeout",
                    error_summary: "operation timed out",
                })
                .unwrap();
        }
        let degraded = store.diagnose_kernel_health(20).unwrap();
        assert!(degraded.needs_kernel_evolution);
        let codes: Vec<&str> = degraded.issues.iter().map(|i| i.code.as_str()).collect();
        for expected in [
            "high_failure_rate",
            "high_doom_loop_rate",
            "high_tool_error_rate",
            "high_edit_mismatch_rate",
            "high_p95_latency",
            "low_cache_hit_rate",
        ] {
            assert!(
                codes.contains(&expected),
                "expected issue '{expected}' in {codes:?}"
            );
        }
    }

    #[test]
    fn kernel_diagnose_readonly_falls_back_to_llm_call_logs() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("legacy.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE llm_call_logs (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    agent_id TEXT,
                    window_id TEXT,
                    model_id TEXT,
                    provider_id TEXT,
                    prompt_tokens INTEGER,
                    completion_tokens INTEGER,
                    cached_tokens INTEGER,
                    latency_ms INTEGER,
                    status TEXT,
                    error_message TEXT,
                    created_at TEXT
                );",
            )
            .unwrap();
            for _ in 0..6 {
                conn.execute(
                    "INSERT INTO llm_call_logs (agent_id, window_id, model_id, provider_id, prompt_tokens, completion_tokens, cached_tokens, latency_ms, status, error_message, created_at)
                     VALUES ('hub', 'main', 'glm-5.4', 'env', 9000, 120, 0, 5000, 'ok', '', '2026-11-30T00:00:00Z')",
                    [],
                )
                .unwrap();
            }
        }
        let diag = ArchiveStore::diagnose_kernel_health_readonly(&db_path, 50).unwrap();
        assert_eq!(diag.source, "llm_call_logs_fallback");
        assert_eq!(diag.total_turns, 6);
        assert!(diag.needs_kernel_evolution);
        assert!(diag.issues.iter().any(|i| i.code == "low_cache_hit_rate"));
    }

    #[test]
    fn trace_spans_persistence_summary_sanitized_replay_and_pruning() {
        use crate::domain::{TraceSpanKind, TraceSpanStatus};
        let store = ArchiveStore::open_in_memory().unwrap();
        let now_ms = Utc::now().timestamp_millis();

        store
            .record_trace_span(&NewTraceSpan {
                span_id: "sp_ctx",
                trace_id: "tr_demo",
                parent_span_id: Some("sp_root"),
                agent_id: "coder",
                session_id: "main",
                round: 0,
                kind: TraceSpanKind::ContextAssemble,
                name: "assemble",
                status: TraceSpanStatus::Ok,
                started_at_ms: now_ms,
                duration_ms: 8,
                error_code: "",
                input_summary: serde_json::json!({ "round": 0 }),
                output_summary: serde_json::json!({ "tool_count": 9 }),
                metrics: serde_json::json!({ "tools_tokens": 900 }),
            })
            .unwrap();

        store
            .record_trace_span(&NewTraceSpan {
                span_id: "sp_llm",
                trace_id: "tr_demo",
                parent_span_id: Some("sp_root"),
                agent_id: "coder",
                session_id: "main",
                round: 0,
                kind: TraceSpanKind::LlmCall,
                name: "glm-5.3",
                status: TraceSpanStatus::Ok,
                started_at_ms: now_ms + 10,
                duration_ms: 120,
                error_code: "",
                input_summary: serde_json::json!({ "model": "glm-5.3" }),
                output_summary: serde_json::json!({ "tool_call_count": 1 }),
                metrics: serde_json::json!({
                    "prompt_tokens": 1000,
                    "completion_tokens": 100,
                    "cached_tokens": 200,
                    "cache_hit_ratio": 0.2,
                }),
            })
            .unwrap();

        store
            .record_trace_span(&NewTraceSpan {
                span_id: "sp_tool_err",
                trace_id: "tr_demo",
                parent_span_id: Some("sp_root"),
                agent_id: "coder",
                session_id: "main",
                round: 0,
                kind: TraceSpanKind::ToolExec,
                name: "edit",
                status: TraceSpanStatus::Error,
                started_at_ms: now_ms + 135,
                duration_ms: 14,
                error_code: "edit_not_found",
                input_summary: serde_json::json!({ "path": "/home/alice/secret/main.rs" }),
                output_summary: serde_json::json!({
                    "error": "Authorization: Bearer super_secret_tok_999 sk-1234567890abcdefghijklmnop on 192.168.12.34 for alice@corp.com"
                }),
                metrics: serde_json::json!({ "output_bytes": 110 }),
            })
            .unwrap();

        store
            .record_trace_span(&NewTraceSpan {
                span_id: "sp_root",
                trace_id: "tr_demo",
                parent_span_id: None,
                agent_id: "coder",
                session_id: "main",
                round: 1,
                kind: TraceSpanKind::Turn,
                name: "glm-5.3",
                status: TraceSpanStatus::Error,
                started_at_ms: now_ms,
                duration_ms: 155,
                error_code: "max_rounds",
                input_summary: serde_json::json!({}),
                output_summary: serde_json::json!({ "outcome": "max_rounds" }),
                metrics: serde_json::json!({
                    "prompt_tokens": 1000,
                    "cached_tokens": 200,
                    "cache_hit_ratio": 0.2,
                }),
            })
            .unwrap();

        let summary = store.summarize_session_trace("coder", "main", 50).unwrap();
        assert_eq!(summary.total_spans, 4);
        assert_eq!(summary.turn_count, 1);
        assert_eq!(summary.llm_calls, 1);
        assert_eq!(summary.tool_calls, 1);
        assert_eq!(summary.tool_errors, 1);
        assert!((summary.avg_cache_hit_ratio - 0.2).abs() < 1e-6);
        assert_eq!(summary.error_codes[0].error_code, "edit_not_found");

        let replay = store
            .export_sanitized_replay("coder", "main", Some("glm-5.3"), 50)
            .unwrap();
        let replay_text = serde_json::to_string(&replay).unwrap();
        for forbidden in [
            "/home/alice/",
            "super_secret_tok_999",
            "sk-1234567890",
            "192.168.12.34",
            "alice@corp.com",
        ] {
            assert!(
                !replay_text.contains(forbidden),
                "sanitized replay leaked {forbidden}: {replay_text}"
            );
        }
        assert_eq!(replay.tool_trajectory.len(), 1);
        assert!(!replay.failure_points.is_empty());

        let top = store.top_tool_error_codes(10).unwrap();
        assert_eq!(top[0].error_code, "edit_not_found");
        assert_eq!(top[0].count, 1);

        let prune = store
            .prune_telemetry(&TelemetryRetentionPolicy {
                max_trace_spans: 2,
                ..TelemetryRetentionPolicy::default()
            })
            .unwrap();
        assert_eq!(prune.trace_spans_deleted, 2);
        assert_eq!(
            store.list_trace_spans("coder", "main", 20).unwrap().len(),
            2
        );
    }

    #[test]
    fn trace_diagnose_aggregates_pain_sessions_and_window() {
        use crate::domain::{TraceSpanKind, TraceSpanStatus};
        let store = ArchiveStore::open_in_memory().unwrap();
        let now_ms = chrono::Utc::now().timestamp_millis();

        // Failing session ("coder", "s_bad")
        store
            .record_trace_span(&NewTraceSpan {
                span_id: "sp_d1",
                trace_id: "tr_d1",
                parent_span_id: None,
                agent_id: "coder",
                session_id: "s_bad",
                round: 1,
                kind: TraceSpanKind::Turn,
                name: "glm-5.3",
                status: TraceSpanStatus::Error,
                started_at_ms: now_ms - 5_000,
                duration_ms: 50,
                error_code: "",
                input_summary: serde_json::json!({}),
                output_summary: serde_json::json!({}),
                metrics: serde_json::json!({}),
            })
            .unwrap();
        store
            .record_trace_span(&NewTraceSpan {
                span_id: "sp_d2",
                trace_id: "tr_d1",
                parent_span_id: Some("sp_d1"),
                agent_id: "coder",
                session_id: "s_bad",
                round: 0,
                kind: TraceSpanKind::LlmCall,
                name: "glm-5.3",
                status: TraceSpanStatus::Ok,
                started_at_ms: now_ms - 4_000,
                duration_ms: 20,
                error_code: "",
                input_summary: serde_json::json!({}),
                output_summary: serde_json::json!({}),
                metrics: serde_json::json!({ "prompt_tokens": 100, "cached_tokens": 20, "cache_hit_ratio": 0.2 }),
            })
            .unwrap();
        store
            .record_trace_span(&NewTraceSpan {
                span_id: "sp_d3",
                trace_id: "tr_d1",
                parent_span_id: Some("sp_d1"),
                agent_id: "coder",
                session_id: "s_bad",
                round: 0,
                kind: TraceSpanKind::ToolExec,
                name: "edit",
                status: TraceSpanStatus::Error,
                started_at_ms: now_ms - 3_000,
                duration_ms: 10,
                error_code: "edit_not_found",
                input_summary: serde_json::json!({}),
                output_summary: serde_json::json!({}),
                metrics: serde_json::json!({}),
            })
            .unwrap();

        // Healthy session ("hub", "s_ok") with higher cache hit rate
        store
            .record_trace_span(&NewTraceSpan {
                span_id: "sp_d4",
                trace_id: "tr_d2",
                parent_span_id: None,
                agent_id: "hub",
                session_id: "s_ok",
                round: 1,
                kind: TraceSpanKind::LlmCall,
                name: "glm-5.4",
                status: TraceSpanStatus::Ok,
                started_at_ms: now_ms - 2_000,
                duration_ms: 15,
                error_code: "",
                input_summary: serde_json::json!({}),
                output_summary: serde_json::json!({}),
                metrics: serde_json::json!({ "prompt_tokens": 100, "cached_tokens": 80, "cache_hit_ratio": 0.8 }),
            })
            .unwrap();
        store
            .record_trace_span(&NewTraceSpan {
                span_id: "sp_d5",
                trace_id: "tr_d2",
                parent_span_id: None,
                agent_id: "hub",
                session_id: "s_ok",
                round: 1,
                kind: TraceSpanKind::ToolExec,
                name: "read",
                status: TraceSpanStatus::Ok,
                started_at_ms: now_ms - 1_000,
                duration_ms: 5,
                error_code: "",
                input_summary: serde_json::json!({}),
                output_summary: serde_json::json!({}),
                metrics: serde_json::json!({}),
            })
            .unwrap();

        // Expired span outside 7-day window (should be excluded)
        store
            .record_trace_span(&NewTraceSpan {
                span_id: "sp_old",
                trace_id: "tr_old",
                parent_span_id: None,
                agent_id: "old",
                session_id: "s_old",
                round: 0,
                kind: TraceSpanKind::ToolExec,
                name: "bash",
                status: TraceSpanStatus::Error,
                started_at_ms: now_ms - 20 * 86_400_000,
                duration_ms: 10,
                error_code: "ancient_err",
                input_summary: serde_json::json!({}),
                output_summary: serde_json::json!({}),
                metrics: serde_json::json!({}),
            })
            .unwrap();

        let rep = store.diagnose_trace_pain_points(7, 10).unwrap();
        assert_eq!(rep.window_days, 7);
        assert_eq!(rep.total_spans, 5);
        assert_eq!(rep.total_turns, 1);
        assert_eq!(rep.total_tool_calls, 2);
        assert_eq!(rep.total_tool_errors, 1);
        assert!((rep.avg_cache_hit_ratio - 0.5).abs() < 1e-6);
        assert_eq!(rep.top_error_codes[0].error_code, "edit_not_found");
        assert_eq!(rep.pain_sessions.len(), 2);
        assert_eq!(rep.pain_sessions[0].agent_id, "coder");
        assert_eq!(rep.pain_sessions[0].session_id, "s_bad");
        assert_eq!(
            rep.pain_sessions[0].top_error_code.as_deref(),
            Some("edit_not_found")
        );
        assert_eq!(
            rep.pain_sessions[0].replay_endpoint,
            "/api/agent/coder/sessions/s_bad/export-replay"
        );
    }

    #[test]
    fn review_tickets_upsert_filter_and_get_roundtrip() {
        let store = ArchiveStore::open_in_memory().unwrap();
        let t1 = ReviewTicketRecord {
            id: "rev-0001".into(),
            agent_id: "data-analyst".into(),
            session_id: "main".into(),
            tool_name: "bash".into(),
            source: "plugin:acme-data".into(),
            category: "sensitive_data".into(),
            flow: "multi-stage".into(),
            risk: "high".into(),
            title: "Acme L3 Review".into(),
            summary: "SELECT * FROM medical_record".into(),
            reason: "L3 table".into(),
            approval_key: "plugin:acme-data:bash".into(),
            stage_index: 1,
            stage_total: 2,
            stage_label: "业务初审".into(),
            details: serde_json::json!({"env": "prod", "level": "L3"}),
            allowed_decisions: vec!["allow_once".into(), "deny".into()],
            stages_history: serde_json::json!([]),
            status: "pending".into(),
            final_decision: None,
            decision_reason: None,
            created_at: "2026-12-05T10:00:00Z".into(),
            updated_at: "2026-12-05T10:00:00Z".into(),
            resolved_at: None,
        };
        store.upsert_review_ticket(&t1).unwrap();

        let mut t1_updated = t1.clone();
        t1_updated.stage_index = 2;
        t1_updated.stage_label = "安全终审".into();
        t1_updated.status = "approved".into();
        t1_updated.final_decision = Some("allow_once".into());
        t1_updated.stages_history =
            serde_json::json!([{"stage_index": 1, "decision": "allow_once"}]);
        t1_updated.updated_at = "2026-12-05T10:01:00Z".into();
        t1_updated.resolved_at = Some("2026-12-05T10:01:00Z".into());
        store.upsert_review_ticket(&t1_updated).unwrap();

        let got = store.get_review_ticket("rev-0001").unwrap().unwrap();
        assert_eq!(got.status, "approved");
        assert_eq!(got.stage_index, 2);
        assert_eq!(got.details["level"], "L3");
        assert_eq!(got.final_decision.as_deref(), Some("allow_once"));

        let approved_list = store
            .list_review_tickets(Some("data-analyst"), Some("approved"), 10)
            .unwrap();
        assert_eq!(approved_list.len(), 1);
        assert_eq!(approved_list[0].id, "rev-0001");

        let pending_list = store
            .list_review_tickets(Some("data-analyst"), Some("pending"), 10)
            .unwrap();
        assert!(pending_list.is_empty());
    }

    #[test]
    fn delete_entries_by_seq_removes_only_matching_session_and_fts_rows() {
        let store = ArchiveStore::open_in_memory().unwrap();
        let now = Utc::now();
        let seq1 = store
            .append(&NewHistoryEntry {
                agent_id: "intelligence-hub",
                session_id: "main",
                session_kind: SessionKind::Main,
                role: MessageRole::User,
                content: "你好中枢",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: now,
            })
            .unwrap();
        let seq2 = store
            .append(&NewHistoryEntry {
                agent_id: "intelligence-hub",
                session_id: "main",
                session_kind: SessionKind::Main,
                role: MessageRole::User,
                content: "[事件 · 执行脑回报汇总]\n重复测试 token_xyz_991",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: now,
            })
            .unwrap();
        let seq_other = store
            .append(&NewHistoryEntry {
                agent_id: "other-agent",
                session_id: "main",
                session_kind: SessionKind::Main,
                role: MessageRole::User,
                content: "不要删这条",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: now,
            })
            .unwrap();

        let removed = store
            .delete_entries_by_seq("intelligence-hub", "main", &[seq2, seq_other])
            .unwrap();
        assert_eq!(removed, 1);

        let rows = store
            .list_session_history("intelligence-hub", Some("main"), 10, None)
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].seq, seq1);

        let fts_hits = store
            .search_history("token_xyz_991", Some("intelligence-hub"), Some("main"), 10)
            .unwrap();
        assert!(fts_hits.is_empty());

        assert!(store.get_by_seq(seq_other).unwrap().is_some());
    }

    #[test]
    fn prune_ephemeral_chat_history_removes_aged_worker_rows_and_fts_while_preserving_main_and_recent()
    {
        let dir = tempfile::tempdir().unwrap();
        let store = ArchiveStore::open(&dir.path().join("archive.db")).unwrap();
        let now = Utc::now();
        let aged = now - chrono::Duration::days(30);
        let recent = now - chrono::Duration::days(2);

        let aged_main = store
            .append(&NewHistoryEntry {
                agent_id: "proj-myo",
                session_id: "main",
                session_kind: SessionKind::Main,
                role: MessageRole::User,
                content: "永久保留的人工主会话 aged_main_marker_991",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: aged,
            })
            .unwrap();
        let aged_bg = store
            .append(&NewHistoryEntry {
                agent_id: "proj-myo",
                session_id: "bg-old",
                session_kind: SessionKind::Background,
                role: MessageRole::Assistant,
                content: "超期后台巡检 aged_bg_marker_992",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: aged,
            })
            .unwrap();
        let aged_fork = store
            .append(&NewHistoryEntry {
                agent_id: "proj-myo",
                session_id: "fork-old",
                session_kind: SessionKind::Fork,
                role: MessageRole::Assistant,
                content: "超期子分叉 aged_fork_marker_993",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: aged,
            })
            .unwrap();
        let recent_bg = store
            .append(&NewHistoryEntry {
                agent_id: "proj-myo",
                session_id: "bg-recent",
                session_kind: SessionKind::Background,
                role: MessageRole::Assistant,
                content: "近期后台巡检 recent_bg_marker_994",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: recent,
            })
            .unwrap();

        let pruned = store.prune_ephemeral_chat_history(14, 100).unwrap();
        assert_eq!(pruned, 2);

        assert!(store.get_by_seq(aged_main).unwrap().is_some());
        assert!(store.get_by_seq(recent_bg).unwrap().is_some());
        assert!(store.get_by_seq(aged_bg).unwrap().is_none());
        assert!(store.get_by_seq(aged_fork).unwrap().is_none());

        assert!(store
            .search_history("aged_bg_marker_992", Some("proj-myo"), None, 5)
            .unwrap()
            .is_empty());
        assert!(store
            .search_history("aged_fork_marker_993", Some("proj-myo"), None, 5)
            .unwrap()
            .is_empty());
        assert_eq!(
            store
                .search_history("aged_main_marker_991", Some("proj-myo"), None, 5)
                .unwrap()
                .len(),
            1
        );
    }
}
