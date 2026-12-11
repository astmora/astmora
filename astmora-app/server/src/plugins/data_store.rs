use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::domain::{validate_id, SharedSqlite};

const MAX_KV_KEY_LEN: usize = 128;
const MAX_KV_VALUE_BYTES: usize = 2 * 1024 * 1024;
const MAX_KEYS_PER_PLUGIN: i64 = 500;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginKvEntry {
    pub plugin_id: String,
    pub key: String,
    pub value: Value,
    pub version: i64,
    pub updated_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginDataError {
    InvalidInput(String),
    Conflict { current_version: i64 },
    Storage(String),
}

impl std::fmt::Display for PluginDataError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "{msg}"),
            Self::Conflict { current_version } => {
                write!(f, "数据版本冲突，当前最新版本为 v{current_version}")
            }
            Self::Storage(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for PluginDataError {}

pub fn validate_kv_key(raw: &str) -> Result<String, PluginDataError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(PluginDataError::InvalidInput("存储键名不能为空".to_owned()));
    }
    if trimmed.len() > MAX_KV_KEY_LEN {
        return Err(PluginDataError::InvalidInput(format!(
            "存储键名长度超过 {MAX_KV_KEY_LEN} 字符上限"
        )));
    }
    if trimmed.starts_with('/') || trimmed.ends_with('/') || trimmed.contains("//") || trimmed.contains("..") {
        return Err(PluginDataError::InvalidInput(format!(
            "存储键名 `{trimmed}` 含非法路径片段"
        )));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':' | b'/'))
    {
        return Err(PluginDataError::InvalidInput(format!(
            "存储键名 `{trimmed}` 仅允许字母、数字及 _ - . : /"
        )));
    }
    Ok(trimmed.to_owned())
}

#[derive(Clone)]
pub struct PluginDataStore {
    db: SharedSqlite,
}

impl PluginDataStore {
    pub fn new(db: SharedSqlite) -> Result<Self, String> {
        {
            let conn = db
                .lock()
                .map_err(|_| "plugin_kv sqlite mutex poisoned".to_owned())?;
            conn.execute_batch(
                "
                CREATE TABLE IF NOT EXISTS plugin_kv (
                    plugin_id   TEXT NOT NULL,
                    key         TEXT NOT NULL,
                    value_json  TEXT NOT NULL,
                    version     INTEGER NOT NULL DEFAULT 1,
                    updated_at  TEXT NOT NULL,
                    PRIMARY KEY (plugin_id, key)
                );
                CREATE INDEX IF NOT EXISTS idx_plugin_kv_plugin
                    ON plugin_kv (plugin_id, updated_at DESC);
                ",
            )
            .map_err(|e| format!("初始化 plugin_kv 表失败: {e}"))?;
        }
        Ok(Self { db })
    }

    pub fn list(
        &self,
        plugin_id: &str,
        prefix: Option<&str>,
    ) -> Result<Vec<PluginKvEntry>, PluginDataError> {
        validate_id(plugin_id).map_err(|e| PluginDataError::InvalidInput(e.to_string()))?;
        let clean_prefix = prefix.map(str::trim).filter(|s| !s.is_empty());
        if let Some(p) = clean_prefix {
            if p.len() > MAX_KV_KEY_LEN || p.contains("..") || p.chars().any(char::is_control) {
                return Err(PluginDataError::InvalidInput("无效键名前缀".to_owned()));
            }
        }

        let conn = self
            .db
            .lock()
            .map_err(|_| PluginDataError::Storage("plugin_kv sqlite mutex poisoned".to_owned()))?;

        let mut stmt = conn
            .prepare(
                "SELECT key, value_json, version, updated_at
                 FROM plugin_kv
                 WHERE plugin_id = ?1
                 ORDER BY key ASC",
            )
            .map_err(|e| PluginDataError::Storage(format!("查询 plugin_kv 失败: {e}")))?;

        let rows = stmt
            .query_map(params![plugin_id], |row| {
                let key: String = row.get(0)?;
                let raw_json: String = row.get(1)?;
                let version: i64 = row.get(2)?;
                let updated_at: String = row.get(3)?;
                Ok((key, raw_json, version, updated_at))
            })
            .map_err(|e| PluginDataError::Storage(format!("读取 plugin_kv 行失败: {e}")))?;

        let mut out = Vec::new();
        for item in rows {
            let (key, raw_json, version, updated_at) =
                item.map_err(|e| PluginDataError::Storage(format!("解析 plugin_kv 失败: {e}")))?;
            if let Some(p) = clean_prefix {
                if !key.starts_with(p) {
                    continue;
                }
            }
            let value = serde_json::from_str(&raw_json).unwrap_or(Value::Null);
            out.push(PluginKvEntry {
                plugin_id: plugin_id.to_owned(),
                key,
                value,
                version,
                updated_at,
            });
        }
        Ok(out)
    }

    pub fn get(&self, plugin_id: &str, key: &str) -> Result<Option<PluginKvEntry>, PluginDataError> {
        validate_id(plugin_id).map_err(|e| PluginDataError::InvalidInput(e.to_string()))?;
        let clean_key = validate_kv_key(key)?;
        let conn = self
            .db
            .lock()
            .map_err(|_| PluginDataError::Storage("plugin_kv sqlite mutex poisoned".to_owned()))?;
        let row = conn
            .query_row(
                "SELECT value_json, version, updated_at
                 FROM plugin_kv
                 WHERE plugin_id = ?1 AND key = ?2",
                params![plugin_id, clean_key],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| PluginDataError::Storage(format!("读取插件键值失败: {e}")))?;

        Ok(row.map(|(raw_json, version, updated_at)| PluginKvEntry {
            plugin_id: plugin_id.to_owned(),
            key: clean_key,
            value: serde_json::from_str(&raw_json).unwrap_or(Value::Null),
            version,
            updated_at,
        }))
    }

    pub fn put(
        &self,
        plugin_id: &str,
        key: &str,
        value: Value,
        expected_version: Option<i64>,
    ) -> Result<PluginKvEntry, PluginDataError> {
        validate_id(plugin_id).map_err(|e| PluginDataError::InvalidInput(e.to_string()))?;
        let clean_key = validate_kv_key(key)?;
        let raw_json = serde_json::to_string(&value)
            .map_err(|e| PluginDataError::InvalidInput(format!("序列化存储值失败: {e}")))?;
        if raw_json.len() > MAX_KV_VALUE_BYTES {
            return Err(PluginDataError::InvalidInput(format!(
                "单条数据体积超过 {MAX_KV_VALUE_BYTES} 字节上限"
            )));
        }

        let mut conn = self
            .db
            .lock()
            .map_err(|_| PluginDataError::Storage("plugin_kv sqlite mutex poisoned".to_owned()))?;
        let tx = conn
            .transaction()
            .map_err(|e| PluginDataError::Storage(format!("开启事务失败: {e}")))?;

        let existing_ver: Option<i64> = tx
            .query_row(
                "SELECT version FROM plugin_kv WHERE plugin_id = ?1 AND key = ?2",
                params![plugin_id, clean_key],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| PluginDataError::Storage(format!("读取版本失败: {e}")))?;

        let now = Utc::now().to_rfc3339();
        let next_ver = match existing_ver {
            Some(cur) => {
                if let Some(exp) = expected_version {
                    if exp != cur {
                        return Err(PluginDataError::Conflict {
                            current_version: cur,
                        });
                    }
                }
                let next = cur + 1;
                tx.execute(
                    "UPDATE plugin_kv SET value_json = ?1, version = ?2, updated_at = ?3
                     WHERE plugin_id = ?4 AND key = ?5",
                    params![raw_json, next, now, plugin_id, clean_key],
                )
                .map_err(|e| PluginDataError::Storage(format!("更新插件数据失败: {e}")))?;
                next
            }
            None => {
                if let Some(exp) = expected_version {
                    if exp != 0 {
                        return Err(PluginDataError::Conflict { current_version: 0 });
                    }
                }
                let count: i64 = tx
                    .query_row(
                        "SELECT COUNT(*) FROM plugin_kv WHERE plugin_id = ?1",
                        params![plugin_id],
                        |r| r.get(0),
                    )
                    .map_err(|e| PluginDataError::Storage(format!("统计插件键数量失败: {e}")))?;
                if count >= MAX_KEYS_PER_PLUGIN {
                    return Err(PluginDataError::InvalidInput(format!(
                        "插件 `{plugin_id}` 的存储键数量已达 {MAX_KEYS_PER_PLUGIN} 上限"
                    )));
                }
                tx.execute(
                    "INSERT INTO plugin_kv (plugin_id, key, value_json, version, updated_at)
                     VALUES (?1, ?2, ?3, 1, ?4)",
                    params![plugin_id, clean_key, raw_json, now],
                )
                .map_err(|e| PluginDataError::Storage(format!("写入插件数据失败: {e}")))?;
                1
            }
        };

        tx.commit()
            .map_err(|e| PluginDataError::Storage(format!("提交插件数据事务失败: {e}")))?;

        Ok(PluginKvEntry {
            plugin_id: plugin_id.to_owned(),
            key: clean_key,
            value,
            version: next_ver,
            updated_at: now,
        })
    }

    pub fn delete(&self, plugin_id: &str, key: &str) -> Result<bool, PluginDataError> {
        validate_id(plugin_id).map_err(|e| PluginDataError::InvalidInput(e.to_string()))?;
        let clean_key = validate_kv_key(key)?;
        let conn = self
            .db
            .lock()
            .map_err(|_| PluginDataError::Storage("plugin_kv sqlite mutex poisoned".to_owned()))?;
        let deleted = conn
            .execute(
                "DELETE FROM plugin_kv WHERE plugin_id = ?1 AND key = ?2",
                params![plugin_id, clean_key],
            )
            .map_err(|e| PluginDataError::Storage(format!("删除插件数据失败: {e}")))?;
        Ok(deleted > 0)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::domain::open_shared_in_memory;

    #[test]
    fn crud_prefix_optimistic_concurrency_and_plugin_isolation() {
        let db = open_shared_in_memory().unwrap();
        let store = PluginDataStore::new(db).unwrap();

        // Insert with expected_version = Some(0)
        let e1 = store
            .put("alpha", "board/state", json!({ "cards": 1 }), Some(0))
            .unwrap();
        assert_eq!(e1.version, 1);

        // Reject stale insert-only expected_version = Some(0)
        assert_eq!(
            store
                .put("alpha", "board/state", json!({ "cards": 2 }), Some(0))
                .unwrap_err(),
            PluginDataError::Conflict { current_version: 1 }
        );

        // Update with matching version succeeds
        let e2 = store
            .put("alpha", "board/state", json!({ "cards": 3 }), Some(1))
            .unwrap();
        assert_eq!(e2.version, 2);

        // Reject missing expected_version mismatch on nonexistent key
        assert_eq!(
            store
                .put("alpha", "missing", json!(true), Some(2))
                .unwrap_err(),
            PluginDataError::Conflict { current_version: 0 }
        );

        // Plugin isolation: beta cannot see alpha's keys
        store.put("beta", "board/state", json!({ "cards": 99 }), None).unwrap();
        store.put("alpha", "prefs/theme", json!("dark"), None).unwrap();

        let alpha_board = store.list("alpha", Some("board/")).unwrap();
        assert_eq!(alpha_board.len(), 1);
        assert_eq!(alpha_board[0].value, json!({ "cards": 3 }));

        let beta_all = store.list("beta", None).unwrap();
        assert_eq!(beta_all.len(), 1);
        assert_eq!(beta_all[0].value, json!({ "cards": 99 }));

        assert!(store.delete("alpha", "board/state").unwrap());
        assert!(!store.delete("alpha", "board/state").unwrap());
        assert!(store.get("beta", "board/state").unwrap().is_some());
    }

    #[test]
    fn rejects_bad_keys_and_oversized_payloads() {
        let db = open_shared_in_memory().unwrap();
        let store = PluginDataStore::new(db).unwrap();

        for bad_key in ["", "/leading", "trailing/", "a//b", "../secret", "bad key", "k?1"] {
            assert!(
                matches!(
                    store.put("demo", bad_key, json!(1), None),
                    Err(PluginDataError::InvalidInput(_))
                ),
                "expected invalid key error for {bad_key:?}"
            );
        }

        let big = Value::String("x".repeat(MAX_KV_VALUE_BYTES + 10));
        assert!(matches!(
            store.put("demo", "big", big, None),
            Err(PluginDataError::InvalidInput(_))
        ));
    }
}
