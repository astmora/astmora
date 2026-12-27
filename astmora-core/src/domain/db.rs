use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use rusqlite::Connection;

use super::error::DomainError;

/// Process-wide shared SQLite connection guarded by a single mutex.
/// Eliminates redundant WAL connections, duplicate page caches, and cross-connection `SQLITE_BUSY`
/// write contention across `LlmStore`, `ArchiveStore`, `MemoryStore`, `HubTaskStore`,
/// `ScheduleStore`, and `CollabStore`.
pub type SharedSqlite = Arc<Mutex<Connection>>;

const SHARED_SCHEMA_USER_VERSION: i64 = 1;

const SHARED_PRAGMAS: &str = "
    PRAGMA journal_mode = WAL;
    PRAGMA synchronous = NORMAL;
    PRAGMA busy_timeout = 5000;
    PRAGMA foreign_keys = ON;
";

fn ensure_schema_version(conn: &Connection) {
    let ver: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap_or(0);
    if ver < SHARED_SCHEMA_USER_VERSION {
        let _ = conn.pragma_update(None, "user_version", SHARED_SCHEMA_USER_VERSION);
    }
}

pub fn open_shared_sqlite(path: &Path) -> Result<SharedSqlite, DomainError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let conn = Connection::open(path)
        .map_err(|e| DomainError::Storage(format!("open shared sqlite {}: {e}", path.display())))?;
    conn.execute_batch(SHARED_PRAGMAS)
        .map_err(|e| DomainError::Storage(format!("configure shared sqlite pragmas: {e}")))?;
    ensure_schema_version(&conn);
    Ok(Arc::new(Mutex::new(conn)))
}

pub fn open_shared_in_memory() -> Result<SharedSqlite, DomainError> {
    let conn = Connection::open_in_memory()
        .map_err(|e| DomainError::Storage(format!("open in-memory shared sqlite: {e}")))?;
    conn.execute_batch(SHARED_PRAGMAS)
        .map_err(|e| DomainError::Storage(format!("configure in-memory sqlite pragmas: {e}")))?;
    ensure_schema_version(&conn);
    Ok(Arc::new(Mutex::new(conn)))
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use tempfile::tempdir;

    use super::*;
    use crate::{
        domain::{
            ArchiveStore, CollabStore, CreateScheduleRequest, DataPaths, DelayUnit, HubTaskStore,
            NewHistoryEntry, ScheduleDelay, ScheduleStore, ScheduleTarget, SessionKind,
        },
        llm::{LlmStore, MessageRole},
        memory::{MemoryKind, MemoryScope, MemoryStore, MemoryTier},
    };

    #[test]
    fn all_six_stores_share_one_sqlite_connection_and_roundtrip_cleanly() {
        let dir = tempdir().unwrap();
        let paths = DataPaths::new(dir.path().to_path_buf(), dir.path().join("astmora-next.db"));
        let shared = open_shared_sqlite(paths.db_path()).unwrap();

        let llm = LlmStore::from_shared(shared.clone()).unwrap();
        let archive = ArchiveStore::from_shared(shared.clone()).unwrap();
        let memory = MemoryStore::from_shared(paths.clone(), shared.clone()).unwrap();
        let tasks = HubTaskStore::from_shared(paths.clone(), shared.clone()).unwrap();
        let schedules = ScheduleStore::from_shared(shared.clone()).unwrap();
        let collab = CollabStore::from_shared(shared.clone()).unwrap();

        // Caller + 6 stores all point at the exact same underlying SQLite Connection.
        assert_eq!(Arc::strong_count(&shared), 7);

        // Verify all 6 stores materialized their tables on the single shared connection.
        {
            let guard = shared.lock().unwrap();
            let tables: Vec<String> = guard
                .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
                .unwrap()
                .query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .filter_map(Result::ok)
                .collect();
            for required in [
                "llm_providers",
                "chat_history",
                "memory_records",
                "hub_tasks",
                "schedules",
                "direct_links",
            ] {
                assert!(
                    tables.iter().any(|t| t == required),
                    "missing table {required} on shared sqlite handle: {tables:?}"
                );
            }
        }

        // Roundtrip writes/reads across stores without contention or deadlock.
        assert!(llm.list_providers().unwrap().is_empty());
        assert!(tasks.list(None, None, None, 10).unwrap().is_empty());

        let seq = archive
            .append(&NewHistoryEntry {
                agent_id: "intelligence-hub",
                session_id: "main",
                session_kind: SessionKind::Main,
                role: MessageRole::User,
                content: "shared sqlite verification",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: Utc::now(),
            })
            .unwrap();
        assert!(seq >= 1);

        memory
            .write_memory(
                &MemoryScope::Agent("intelligence-hub".into()),
                MemoryKind::Fact,
                "single shared WAL sqlite verified",
                MemoryTier::Hot,
            )
            .unwrap();

        let sched = schedules
            .create(CreateScheduleRequest {
                agent_id: "intelligence-hub".into(),
                target: ScheduleTarget::Main,
                content: "verify shared sqlite".into(),
                capability: None,
                delay: Some(ScheduleDelay {
                    amount: 5,
                    unit: DelayUnit::Minute,
                }),
                run_at: None,
                cron: None,
                created_by: "test".into(),
            })
            .unwrap();
        assert_eq!(sched.agent_id, "intelligence-hub");

        let (link, created) = collab
            .open_link("agent-a", "agent-b", "task-1", "test link", Some(30), "hub")
            .unwrap();
        assert!(created);
        assert_eq!(link.task_id, "task-1");
    }
}
