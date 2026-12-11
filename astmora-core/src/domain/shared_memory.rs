use std::{path::Path, sync::Arc};

use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    db::{open_shared_in_memory, open_shared_sqlite, SharedSqlite},
    error::DomainError,
};

const SHARED_MEMORY_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS shared_facts (
    id                 TEXT PRIMARY KEY,
    scope              TEXT NOT NULL,
    fact_key           TEXT NOT NULL,
    value              TEXT NOT NULL,
    source_session_id  TEXT NOT NULL,
    durable            INTEGER NOT NULL DEFAULT 0,
    updated_at         TEXT NOT NULL,
    UNIQUE(scope, fact_key)
);

CREATE INDEX IF NOT EXISTS idx_shared_facts_scope
    ON shared_facts (scope, durable DESC, updated_at DESC);

CREATE TABLE IF NOT EXISTS branch_merges (
    id                   TEXT PRIMARY KEY,
    agent_id             TEXT NOT NULL,
    parent_session_id    TEXT NOT NULL,
    branch_session_id    TEXT NOT NULL,
    role                 TEXT NOT NULL,
    status               TEXT NOT NULL,
    merge_mode           TEXT NOT NULL,
    summary              TEXT NOT NULL,
    facts_json           TEXT NOT NULL,
    artifacts_json       TEXT NOT NULL,
    consolidated         INTEGER NOT NULL DEFAULT 0,
    consolidation_reason TEXT NOT NULL DEFAULT '',
    created_at           TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_branch_merges_parent
    ON branch_merges (agent_id, parent_session_id, consolidated, created_at DESC);
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchMergeStatus {
    Done,
    Failed,
    WaitingDecision,
}

impl BranchMergeStatus {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "failed" => Self::Failed,
            "waiting_decision" => Self::WaitingDecision,
            _ => Self::Done,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Failed => "failed",
            Self::WaitingDecision => "waiting_decision",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchMergeMode {
    Report,
    Silent,
}

impl BranchMergeMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "silent" => Self::Silent,
            _ => Self::Report,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Report => "report",
            Self::Silent => "silent",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedFactRecord {
    pub id: String,
    pub scope: String,
    pub fact_key: String,
    pub value: String,
    pub source_session_id: String,
    pub durable: bool,
    pub updated_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchFactInput {
    pub key: String,
    pub value: String,
    #[serde(default)]
    pub durable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchMergeRecord {
    pub id: String,
    pub agent_id: String,
    pub parent_session_id: String,
    pub branch_session_id: String,
    pub role: String,
    pub status: BranchMergeStatus,
    pub merge_mode: BranchMergeMode,
    pub summary: String,
    pub facts: Vec<BranchFactInput>,
    pub artifacts: Vec<String>,
    pub consolidated: bool,
    pub consolidation_reason: String,
    pub created_at: String,
}

#[derive(Clone, Debug)]
pub struct NewBranchMerge {
    pub agent_id: String,
    pub parent_session_id: String,
    pub branch_session_id: String,
    pub role: String,
    pub status: BranchMergeStatus,
    pub merge_mode: BranchMergeMode,
    pub summary: String,
    pub facts: Vec<BranchFactInput>,
    pub artifacts: Vec<String>,
}

/// 0-Token shared working memory (`shared_facts`) and branch merge ledger (`branch_merges`)
/// backing Context Fork + Squash Merge + Conditional Memory Consolidation across sessions.
#[derive(Clone, Debug)]
pub struct SharedMemoryStore {
    db: SharedSqlite,
}

impl SharedMemoryStore {
    pub fn open(db_path: &Path) -> Result<Self, DomainError> {
        let db = open_shared_sqlite(db_path)?;
        Self::from_shared(db)
    }

    pub fn from_shared(db: SharedSqlite) -> Result<Self, DomainError> {
        {
            let conn = db.lock().expect("shared_memory sqlite mutex poisoned");
            conn.execute_batch(SHARED_MEMORY_SCHEMA_SQL).map_err(|e| {
                DomainError::Storage(format!("init shared_memory schema: {e}"))
            })?;
        }
        Ok(Self { db })
    }

    pub fn open_in_memory() -> Result<Self, DomainError> {
        let db = open_shared_in_memory()?;
        Self::from_shared(db)
    }

    pub fn db(&self) -> SharedSqlite {
        Arc::clone(&self.db)
    }

    pub fn upsert_fact(
        &self,
        scope: &str,
        key: &str,
        value: &str,
        source_session_id: &str,
        durable: bool,
    ) -> Result<SharedFactRecord, DomainError> {
        let scope = scope.trim();
        let key = key.trim();
        let value = value.trim();
        if scope.is_empty() || key.is_empty() || value.is_empty() {
            return Err(DomainError::InvalidInput(
                "shared_facts requires non-empty scope, key, and value".into(),
            ));
        }
        let now = Utc::now().to_rfc3339();
        let id = format!("sf_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let conn = self.db.lock().expect("shared_memory sqlite mutex poisoned");
        conn.execute(
            "INSERT INTO shared_facts (id, scope, fact_key, value, source_session_id, durable, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(scope, fact_key) DO UPDATE SET
                 value = excluded.value,
                 source_session_id = excluded.source_session_id,
                 durable = CASE WHEN excluded.durable != 0 THEN 1 ELSE shared_facts.durable END,
                 updated_at = excluded.updated_at",
            params![id, scope, key, value, source_session_id.trim(), durable as i32, now],
        )
        .map_err(|e| DomainError::Storage(format!("upsert shared_fact: {e}")))?;

        conn.query_row(
            "SELECT id, scope, fact_key, value, source_session_id, durable, updated_at
             FROM shared_facts WHERE scope = ?1 AND fact_key = ?2",
            params![scope, key],
            |row| {
                Ok(SharedFactRecord {
                    id: row.get(0)?,
                    scope: row.get(1)?,
                    fact_key: row.get(2)?,
                    value: row.get(3)?,
                    source_session_id: row.get(4)?,
                    durable: row.get::<_, i64>(5)? != 0,
                    updated_at: row.get(6)?,
                })
            },
        )
        .map_err(|e| DomainError::Storage(format!("reload shared_fact: {e}")))
    }

    pub fn get_fact(&self, scope: &str, key: &str) -> Result<Option<SharedFactRecord>, DomainError> {
        let conn = self.db.lock().expect("shared_memory sqlite mutex poisoned");
        conn.query_row(
            "SELECT id, scope, fact_key, value, source_session_id, durable, updated_at
             FROM shared_facts WHERE scope = ?1 AND fact_key = ?2",
            params![scope.trim(), key.trim()],
            |row| {
                Ok(SharedFactRecord {
                    id: row.get(0)?,
                    scope: row.get(1)?,
                    fact_key: row.get(2)?,
                    value: row.get(3)?,
                    source_session_id: row.get(4)?,
                    durable: row.get::<_, i64>(5)? != 0,
                    updated_at: row.get(6)?,
                })
            },
        )
        .optional()
        .map_err(|e| DomainError::Storage(format!("get shared_fact: {e}")))
    }

    pub fn list_facts(
        &self,
        scope: &str,
        limit: usize,
    ) -> Result<Vec<SharedFactRecord>, DomainError> {
        let cap = limit.clamp(1, 200) as i64;
        let conn = self.db.lock().expect("shared_memory sqlite mutex poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, scope, fact_key, value, source_session_id, durable, updated_at
                 FROM shared_facts
                 WHERE scope = ?1
                 ORDER BY durable DESC, updated_at DESC
                 LIMIT ?2",
            )
            .map_err(|e| DomainError::Storage(format!("prepare list shared_facts: {e}")))?;
        let rows = stmt
            .query_map(params![scope.trim(), cap], |row| {
                Ok(SharedFactRecord {
                    id: row.get(0)?,
                    scope: row.get(1)?,
                    fact_key: row.get(2)?,
                    value: row.get(3)?,
                    source_session_id: row.get(4)?,
                    durable: row.get::<_, i64>(5)? != 0,
                    updated_at: row.get(6)?,
                })
            })
            .map_err(|e| DomainError::Storage(format!("query shared_facts: {e}")))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| DomainError::Storage(format!("decode shared_fact: {e}")))?);
        }
        Ok(out)
    }

    pub fn delete_fact(&self, scope: &str, key: &str) -> Result<bool, DomainError> {
        let conn = self.db.lock().expect("shared_memory sqlite mutex poisoned");
        let changed = conn
            .execute(
                "DELETE FROM shared_facts WHERE scope = ?1 AND fact_key = ?2",
                params![scope.trim(), key.trim()],
            )
            .map_err(|e| DomainError::Storage(format!("delete shared_fact: {e}")))?;
        Ok(changed > 0)
    }

    /// Prune ephemeral (`durable = 0`) working-memory facts once parent memory consolidation runs.
    /// Durable facts stay preserved on the blackboard and synced to `MemoryStore`.
    pub fn prune_ephemeral_facts(&self, scope: &str) -> Result<usize, DomainError> {
        let conn = self.db.lock().expect("shared_memory sqlite mutex poisoned");
        let deleted = conn
            .execute(
                "DELETE FROM shared_facts WHERE scope = ?1 AND durable = 0",
                params![scope.trim()],
            )
            .map_err(|e| DomainError::Storage(format!("prune ephemeral shared_facts: {e}")))?;
        Ok(deleted)
    }

    pub fn record_merge(&self, input: NewBranchMerge) -> Result<BranchMergeRecord, DomainError> {
        let now = Utc::now().to_rfc3339();
        let id = format!("bm_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let facts_json =
            serde_json::to_string(&input.facts).unwrap_or_else(|_| "[]".to_owned());
        let artifacts_json =
            serde_json::to_string(&input.artifacts).unwrap_or_else(|_| "[]".to_owned());
        let conn = self.db.lock().expect("shared_memory sqlite mutex poisoned");
        conn.execute(
            "INSERT INTO branch_merges (
                id, agent_id, parent_session_id, branch_session_id, role, status,
                merge_mode, summary, facts_json, artifacts_json, consolidated, consolidation_reason, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, '', ?11)",
            params![
                id,
                input.agent_id.trim(),
                input.parent_session_id.trim(),
                input.branch_session_id.trim(),
                input.role.trim(),
                input.status.as_str(),
                input.merge_mode.as_str(),
                input.summary.trim(),
                facts_json,
                artifacts_json,
                now
            ],
        )
        .map_err(|e| DomainError::Storage(format!("insert branch_merge: {e}")))?;

        Ok(BranchMergeRecord {
            id,
            agent_id: input.agent_id.trim().to_owned(),
            parent_session_id: input.parent_session_id.trim().to_owned(),
            branch_session_id: input.branch_session_id.trim().to_owned(),
            role: input.role.trim().to_owned(),
            status: input.status,
            merge_mode: input.merge_mode,
            summary: input.summary.trim().to_owned(),
            facts: input.facts,
            artifacts: input.artifacts,
            consolidated: false,
            consolidation_reason: String::new(),
            created_at: now,
        })
    }

    pub fn list_merges(
        &self,
        agent_id: &str,
        parent_session_id: &str,
        limit: usize,
    ) -> Result<Vec<BranchMergeRecord>, DomainError> {
        let cap = limit.clamp(1, 200) as i64;
        let conn = self.db.lock().expect("shared_memory sqlite mutex poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, agent_id, parent_session_id, branch_session_id, role, status,
                        merge_mode, summary, facts_json, artifacts_json, consolidated, consolidation_reason, created_at
                 FROM branch_merges
                 WHERE agent_id = ?1 AND parent_session_id = ?2
                 ORDER BY created_at DESC
                 LIMIT ?3",
            )
            .map_err(|e| DomainError::Storage(format!("prepare list branch_merges: {e}")))?;
        let rows = stmt
            .query_map(
                params![agent_id.trim(), parent_session_id.trim(), cap],
                |row| {
                    let status_str: String = row.get(5)?;
                    let mode_str: String = row.get(6)?;
                    let facts_json: String = row.get(8)?;
                    let artifacts_json: String = row.get(9)?;
                    Ok(BranchMergeRecord {
                        id: row.get(0)?,
                        agent_id: row.get(1)?,
                        parent_session_id: row.get(2)?,
                        branch_session_id: row.get(3)?,
                        role: row.get(4)?,
                        status: BranchMergeStatus::parse(&status_str),
                        merge_mode: BranchMergeMode::parse(&mode_str),
                        summary: row.get(7)?,
                        facts: serde_json::from_str(&facts_json).unwrap_or_default(),
                        artifacts: serde_json::from_str(&artifacts_json).unwrap_or_default(),
                        consolidated: row.get::<_, i64>(10)? != 0,
                        consolidation_reason: row.get(11)?,
                        created_at: row.get(12)?,
                    })
                },
            )
            .map_err(|e| DomainError::Storage(format!("query branch_merges: {e}")))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| DomainError::Storage(format!("decode branch_merge: {e}")))?);
        }
        Ok(out)
    }

    pub fn count_unconsolidated_merges(&self, agent_id: &str, parent_session_id: &str) -> usize {
        let Ok(conn) = self.db.lock() else {
            return 0;
        };
        conn.query_row(
            "SELECT COUNT(*) FROM branch_merges
             WHERE agent_id = ?1 AND parent_session_id = ?2 AND consolidated = 0",
            params![agent_id.trim(), parent_session_id.trim()],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as usize
    }

    pub fn mark_merges_consolidated(
        &self,
        agent_id: &str,
        parent_session_id: &str,
        reason: &str,
    ) -> Result<usize, DomainError> {
        let conn = self.db.lock().expect("shared_memory sqlite mutex poisoned");
        let updated = conn
            .execute(
                "UPDATE branch_merges
                 SET consolidated = 1, consolidation_reason = ?3
                 WHERE agent_id = ?1 AND parent_session_id = ?2 AND consolidated = 0",
                params![agent_id.trim(), parent_session_id.trim(), reason.trim()],
            )
            .map_err(|e| DomainError::Storage(format!("mark branch_merges consolidated: {e}")))?;
        Ok(updated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_facts_upsert_list_prune_and_branch_merges_consolidation_roundtrip() {
        let store = SharedMemoryStore::open_in_memory().unwrap();
        let scope = "intelligence-hub:main";

        store
            .upsert_fact(scope, "temp_anchor", "src/lib.rs:42", "fork-a1", false)
            .unwrap();
        store
            .upsert_fact(scope, "core_rule", "1-hop fork+merge", "fork-a2", true)
            .unwrap();
        // Overwriting a durable fact with durable=false preserves its durability bit.
        let updated = store
            .upsert_fact(scope, "core_rule", "1-hop fork+merge v2", "fork-a3", false)
            .unwrap();
        assert!(updated.durable);
        assert_eq!(updated.value, "1-hop fork+merge v2");

        let facts = store.list_facts(scope, 10).unwrap();
        assert_eq!(facts.len(), 2);
        assert_eq!(facts[0].fact_key, "core_rule"); // durable ranks first

        let rec1 = store
            .record_merge(NewBranchMerge {
                agent_id: "intelligence-hub".into(),
                parent_session_id: "main".into(),
                branch_session_id: "fork-a1".into(),
                role: "research".into(),
                status: BranchMergeStatus::Done,
                merge_mode: BranchMergeMode::Silent,
                summary: "located anchor".into(),
                facts: vec![BranchFactInput {
                    key: "temp_anchor".into(),
                    value: "src/lib.rs:42".into(),
                    durable: false,
                }],
                artifacts: vec!["src/lib.rs".into()],
            })
            .unwrap();
        assert!(!rec1.consolidated);
        assert_eq!(
            store.count_unconsolidated_merges("intelligence-hub", "main"),
            1
        );

        let pruned = store.prune_ephemeral_facts(scope).unwrap();
        assert_eq!(pruned, 1);
        let remaining = store.list_facts(scope, 10).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].fact_key, "core_rule");

        let marked = store
            .mark_merges_consolidated("intelligence-hub", "main", "fragment_threshold")
            .unwrap();
        assert_eq!(marked, 1);
        assert_eq!(
            store.count_unconsolidated_merges("intelligence-hub", "main"),
            0
        );
        let history = store.list_merges("intelligence-hub", "main", 10).unwrap();
        assert!(history[0].consolidated);
        assert_eq!(history[0].consolidation_reason, "fragment_threshold");
    }
}
