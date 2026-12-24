//! Structured State Sync v1 (`ui_state`, `session_meta`, `plugin_kv:<id>`, `plugin_session:<id>`).

use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::broadcast;

use crate::domain::SharedSqlite;

const MAX_NAMESPACE_LEN: usize = 128;
const MAX_KEY_LEN: usize = 256;
const MAX_VALUE_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_PUSH_OPS_PER_EXCHANGE: usize = 512;
const MAX_PULL_OPS_PER_EXCHANGE: usize = 1024;
/// Deleted tombstones survive 30 days so offline devices never resurrect deleted entries.
const TOMBSTONE_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;

const STATE_SYNC_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS sync_state_meta (
    k TEXT PRIMARY KEY,
    v INTEGER NOT NULL DEFAULT 0
);
INSERT OR IGNORE INTO sync_state_meta (k, v) VALUES ('state_seq', 0);

CREATE TABLE IF NOT EXISTS sync_state_records (
    namespace       TEXT NOT NULL,
    key             TEXT NOT NULL,
    seq             INTEGER NOT NULL,
    rev             INTEGER NOT NULL DEFAULT 1,
    updated_at_ms   INTEGER NOT NULL,
    origin_node_id  TEXT NOT NULL DEFAULT '',
    deleted         INTEGER NOT NULL DEFAULT 0,
    value_json      TEXT NOT NULL DEFAULT 'null',
    PRIMARY KEY (namespace, key)
);

CREATE INDEX IF NOT EXISTS idx_sync_state_ns_seq
    ON sync_state_records (namespace, seq ASC);

CREATE INDEX IF NOT EXISTS idx_sync_state_seq
    ON sync_state_records (seq ASC);
"#;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StateSyncRecord {
    pub namespace: String,
    pub key: String,
    #[serde(default)]
    pub seq: i64,
    #[serde(default = "default_rev")]
    pub rev: i64,
    #[serde(default)]
    pub updated_at_ms: i64,
    #[serde(default)]
    pub origin_node_id: String,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub value: Value,
}

fn default_rev() -> i64 {
    1
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StateExchangeRequest {
    #[serde(default)]
    pub namespaces: Vec<String>,
    #[serde(default)]
    pub since_cursor: i64,
    #[serde(default)]
    pub push_ops: Vec<StateSyncRecord>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StateExchangeResponse {
    pub ok: bool,
    pub server_cursor: i64,
    pub applied: usize,
    pub skipped: usize,
    pub deleted: usize,
    pub pull_ops: Vec<StateSyncRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncDeltaEvent {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub cursor: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_node_id: Option<String>,
}

pub fn validate_namespace(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_NAMESPACE_LEN
        || trimmed.contains("..")
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':' | b'.'))
    {
        return Err(format!("无效的同步命名空间 `{raw}`"));
    }
    Ok(trimmed.to_owned())
}

pub fn validate_state_key(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_KEY_LEN
        || trimmed.contains("..")
        || trimmed.chars().any(char::is_control)
    {
        return Err(format!("无效的状态键名 `{raw}`"));
    }
    Ok(trimmed.to_owned())
}

/// Deterministic LWW ordering: `(rev, updated_at_ms, origin_node_id)`.
fn incoming_wins(
    in_rev: i64,
    in_ts: i64,
    in_origin: &str,
    cur_rev: i64,
    cur_ts: i64,
    cur_origin: &str,
) -> bool {
    (in_rev, in_ts, in_origin) > (cur_rev, cur_ts, cur_origin)
}

#[derive(Clone)]
pub struct StateSyncStore {
    db: SharedSqlite,
    delta_tx: broadcast::Sender<SyncDeltaEvent>,
}

impl StateSyncStore {
    pub fn open(db: SharedSqlite) -> Result<Self, String> {
        {
            let conn = db
                .lock()
                .map_err(|_| "sync_state sqlite mutex poisoned".to_owned())?;
            conn.execute_batch(STATE_SYNC_SCHEMA_SQL)
                .map_err(|e| format!("初始化 sync_state 表失败：{e}"))?;
        }
        let (delta_tx, _) = broadcast::channel(512);
        Ok(Self { db, delta_tx })
    }

    pub fn delta_sender(&self) -> broadcast::Sender<SyncDeltaEvent> {
        self.delta_tx.clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<SyncDeltaEvent> {
        self.delta_tx.subscribe()
    }

    pub fn list_namespace(&self, namespace: &str) -> Result<(i64, Vec<StateSyncRecord>), String> {
        let ns = validate_namespace(namespace)?;
        let conn = self
            .db
            .lock()
            .map_err(|_| "sync_state sqlite mutex poisoned".to_owned())?;
        let cursor: i64 = conn
            .query_row(
                "SELECT v FROM sync_state_meta WHERE k = 'state_seq'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let mut stmt = conn
            .prepare(
                "SELECT namespace, key, seq, rev, updated_at_ms, origin_node_id, deleted, value_json
                 FROM sync_state_records
                 WHERE namespace = ?1 AND deleted = 0
                 ORDER BY key ASC",
            )
            .map_err(|e| format!("查询状态命名空间失败：{e}"))?;
        let rows = stmt
            .query_map(params![ns], |row| {
                let raw_val: String = row.get(7)?;
                let value = serde_json::from_str(&raw_val).unwrap_or(Value::Null);
                Ok(StateSyncRecord {
                    namespace: row.get(0)?,
                    key: row.get(1)?,
                    seq: row.get(2)?,
                    rev: row.get(3)?,
                    updated_at_ms: row.get(4)?,
                    origin_node_id: row.get(5)?,
                    deleted: row.get::<_, i64>(6)? != 0,
                    value,
                })
            })
            .map_err(|e| format!("读取状态记录失败：{e}"))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok((cursor, out))
    }

    /// Performs a bidirectional incremental state exchange for the requested namespaces.
    pub fn exchange(&self, req: StateExchangeRequest) -> Result<StateExchangeResponse, String> {
        if req.push_ops.len() > MAX_PUSH_OPS_PER_EXCHANGE {
            return Err(format!(
                "单次状态同步写入条数超过 {MAX_PUSH_OPS_PER_EXCHANGE} 上限"
            ));
        }
        let mut filter_namespaces = Vec::new();
        for ns in &req.namespaces {
            filter_namespaces.push(validate_namespace(ns)?);
        }

        let now_ms = Utc::now().timestamp_millis();
        let mut applied = 0usize;
        let mut skipped = 0usize;
        let mut deleted = 0usize;
        let mut changed_namespaces: Vec<(String, String)> = Vec::new();

        let (server_cursor, pull_ops) = {
            let mut conn = self
                .db
                .lock()
                .map_err(|_| "sync_state sqlite mutex poisoned".to_owned())?;
            let tx = conn
                .transaction()
                .map_err(|e| format!("开启状态同步事务失败：{e}"))?;

            let mut cur_seq: i64 = tx
                .query_row(
                    "SELECT v FROM sync_state_meta WHERE k = 'state_seq'",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0);

            for op in &req.push_ops {
                let ns = validate_namespace(&op.namespace)?;
                let key = validate_state_key(&op.key)?;
                let val_json = serde_json::to_string(&op.value)
                    .map_err(|e| format!("序列化状态值失败：{e}"))?;
                if val_json.len() > MAX_VALUE_JSON_BYTES {
                    return Err(format!("状态键 `{ns}/{key}` 值超过 2 MB 上限"));
                }
                let in_ts = if op.updated_at_ms > 0 {
                    op.updated_at_ms
                } else {
                    now_ms
                };
                let in_rev = op.rev.max(1);
                let in_origin = op.origin_node_id.trim().to_owned();

                let existing: Option<(i64, i64, String, i64)> = tx
                    .query_row(
                        "SELECT rev, updated_at_ms, origin_node_id, deleted
                         FROM sync_state_records
                         WHERE namespace = ?1 AND key = ?2",
                        params![&ns, &key],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .optional()
                    .map_err(|e| format!("查询已有状态失败：{e}"))?;

                let should_apply = match existing {
                    None => true,
                    Some((cur_rev, cur_ts, cur_origin, _)) => {
                        incoming_wins(in_rev, in_ts, &in_origin, cur_rev, cur_ts, &cur_origin)
                    }
                };

                if should_apply {
                    cur_seq += 1;
                    tx.execute(
                        "INSERT INTO sync_state_records
                            (namespace, key, seq, rev, updated_at_ms, origin_node_id, deleted, value_json)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                         ON CONFLICT(namespace, key) DO UPDATE SET
                            seq = excluded.seq,
                            rev = excluded.rev,
                            updated_at_ms = excluded.updated_at_ms,
                            origin_node_id = excluded.origin_node_id,
                            deleted = excluded.deleted,
                            value_json = excluded.value_json",
                        params![
                            &ns,
                            &key,
                            cur_seq,
                            in_rev,
                            in_ts,
                            &in_origin,
                            if op.deleted { 1i64 } else { 0i64 },
                            if op.deleted { "null" } else { val_json.as_str() }
                        ],
                    )
                    .map_err(|e| format!("写入状态记录失败：{e}"))?;
                    if op.deleted {
                        deleted += 1;
                    } else {
                        applied += 1;
                    }
                    changed_namespaces.push((ns, in_origin));
                } else {
                    skipped += 1;
                }
            }

            tx.execute(
                "UPDATE sync_state_meta SET v = ?1 WHERE k = 'state_seq'",
                params![cur_seq],
            )
            .map_err(|e| format!("更新状态同步游标失败：{e}"))?;

            // Prune expired tombstones (> 30 days) opportunistically.
            let expiry_cutoff = now_ms.saturating_sub(TOMBSTONE_TTL_MS);
            let _ = tx.execute(
                "DELETE FROM sync_state_records WHERE deleted = 1 AND updated_at_ms < ?1",
                params![expiry_cutoff],
            );

            // Pull delta records newer than `since_cursor`.
            let mut pull_ops = Vec::new();
            let mut stmt = tx
                .prepare(
                    "SELECT namespace, key, seq, rev, updated_at_ms, origin_node_id, deleted, value_json
                     FROM sync_state_records
                     WHERE seq > ?1
                     ORDER BY seq ASC
                     LIMIT ?2",
                )
                .map_err(|e| format!("拉取增量状态失败：{e}"))?;
            let rows = stmt
                .query_map(
                    params![req.since_cursor.max(0), MAX_PULL_OPS_PER_EXCHANGE as i64],
                    |row| {
                        let raw_val: String = row.get(7)?;
                        let value = serde_json::from_str(&raw_val).unwrap_or(Value::Null);
                        Ok(StateSyncRecord {
                            namespace: row.get(0)?,
                            key: row.get(1)?,
                            seq: row.get(2)?,
                            rev: row.get(3)?,
                            updated_at_ms: row.get(4)?,
                            origin_node_id: row.get(5)?,
                            deleted: row.get::<_, i64>(6)? != 0,
                            value,
                        })
                    },
                )
                .map_err(|e| format!("读取增量状态失败：{e}"))?;
            for r in rows {
                let rec = r.map_err(|e| e.to_string())?;
                if filter_namespaces.is_empty()
                    || filter_namespaces.iter().any(|f| f == &rec.namespace)
                {
                    pull_ops.push(rec);
                }
            }
            drop(stmt);
            tx.commit()
                .map_err(|e| format!("提交状态同步事务失败：{e}"))?;
            (cur_seq, pull_ops)
        };

        for (ns, origin) in changed_namespaces {
            let _ = self.delta_tx.send(SyncDeltaEvent {
                kind: "state.changed".to_owned(),
                namespace: Some(ns),
                scope: None,
                cursor: server_cursor,
                origin_node_id: if origin.is_empty() {
                    None
                } else {
                    Some(origin)
                },
            });
        }

        Ok(StateExchangeResponse {
            ok: true,
            server_cursor,
            applied,
            skipped,
            deleted,
            pull_ops,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::open_shared_in_memory;
    use serde_json::json;

    #[test]
    fn state_sync_lww_tombstone_and_incremental_cursor() {
        let db = open_shared_in_memory().unwrap();
        let store = StateSyncStore::open(db).unwrap();

        let now = Utc::now().timestamp_millis();
        let r1 = store
            .exchange(StateExchangeRequest {
                namespaces: vec!["ui_state".into()],
                since_cursor: 0,
                push_ops: vec![StateSyncRecord {
                    namespace: "ui_state".into(),
                    key: "tabs".into(),
                    seq: 0,
                    rev: 1,
                    updated_at_ms: now - 2_000,
                    origin_node_id: "nodeA".into(),
                    deleted: false,
                    value: json!(["main", "files"]),
                }],
            })
            .unwrap();
        assert_eq!(r1.applied, 1);
        assert_eq!(r1.server_cursor, 1);

        // Older rev/ts must be skipped (never overwrite newer state).
        let r2 = store
            .exchange(StateExchangeRequest {
                namespaces: vec!["ui_state".into()],
                since_cursor: 0,
                push_ops: vec![StateSyncRecord {
                    namespace: "ui_state".into(),
                    key: "tabs".into(),
                    seq: 0,
                    rev: 1,
                    updated_at_ms: now - 3_000,
                    origin_node_id: "nodeB".into(),
                    deleted: false,
                    value: json!(["stale"]),
                }],
            })
            .unwrap();
        assert_eq!(r2.applied, 0);
        assert_eq!(r2.skipped, 1);
        assert_eq!(r2.pull_ops.len(), 1);
        assert_eq!(r2.pull_ops[0].value, json!(["main", "files"]));

        // Delete with higher rev creates tombstone; stale non-deleted write cannot resurrect it.
        let r3 = store
            .exchange(StateExchangeRequest {
                namespaces: vec!["ui_state".into()],
                since_cursor: 1,
                push_ops: vec![StateSyncRecord {
                    namespace: "ui_state".into(),
                    key: "tabs".into(),
                    seq: 0,
                    rev: 2,
                    updated_at_ms: now,
                    origin_node_id: "nodeA".into(),
                    deleted: true,
                    value: Value::Null,
                }],
            })
            .unwrap();
        assert_eq!(r3.deleted, 1);
        assert_eq!(r3.server_cursor, 2);
        assert_eq!(r3.pull_ops.len(), 1);
        assert!(r3.pull_ops[0].deleted);

        let (_, active) = store.list_namespace("ui_state").unwrap();
        assert!(active.is_empty());
    }
}
