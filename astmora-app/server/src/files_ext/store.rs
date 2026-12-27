use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use chrono::{Duration as ChronoDuration, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::domain::atomic_write_bytes;

const MAX_VERSIONS_PER_PATH: usize = 50;
const MAX_VERSION_FILE_BYTES: u64 = 16 * 1024 * 1024;
const DEFAULT_LOCK_TTL_SECS: i64 = 1200;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileMetadataRecord {
    pub path: String,
    pub tags: Vec<String>,
    pub note: String,
    pub starred: bool,
    pub custom_meta: BTreeMap<String, String>,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileLockRecord {
    pub path: String,
    pub owner: String,
    pub reason: String,
    pub locked_at: String,
    pub expires_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileVersionRecord {
    pub id: String,
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub revision: String,
    pub actor: String,
    pub note: String,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileRecentRecord {
    pub path: String,
    pub action: String,
    pub last_seen_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrashRecord {
    pub trash_name: String,
    pub original_path: String,
    pub kind: String,
    pub size: u64,
    pub trashed_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileShareRecord {
    pub token: String,
    pub path: String,
    pub mode: String,
    pub label: String,
    pub has_password: bool,
    pub allow_download: bool,
    pub allow_upload: bool,
    pub watermark: String,
    pub max_downloads: i64,
    pub download_count: i64,
    pub view_count: i64,
    pub expires_at: Option<String>,
    pub created_at: String,
    pub revoked: bool,
}

#[derive(Clone, Debug)]
pub struct FileShareInternal {
    pub record: FileShareRecord,
    pub password_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UploadSessionRecord {
    pub upload_id: String,
    pub target_dir: String,
    pub filename: String,
    pub total_size: u64,
    pub chunk_size: usize,
    pub total_chunks: usize,
    pub received_chunks: Vec<usize>,
    pub sha256: String,
    pub temp_path: String,
    pub created_at: String,
}

#[derive(Clone)]
pub struct FileMetaStore {
    conn: Arc<Mutex<Connection>>,
    versions_dir: PathBuf,
    uploads_dir: PathBuf,
}

impl FileMetaStore {
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(data_dir)
            .map_err(|e| format!("create file_workbench data_dir: {e}"))?;
        let versions_dir = data_dir.join("file_versions");
        let uploads_dir = data_dir.join("file_uploads");
        std::fs::create_dir_all(&versions_dir)
            .map_err(|e| format!("create file_versions dir: {e}"))?;
        std::fs::create_dir_all(&uploads_dir)
            .map_err(|e| format!("create file_uploads dir: {e}"))?;

        let db_path = data_dir.join("file_workbench.db");
        let conn =
            Connection::open(&db_path).map_err(|e| format!("open {}: {e}", db_path.display()))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA foreign_keys=ON;
             PRAGMA busy_timeout=5000;
             PRAGMA user_version=1;",
        )
        .map_err(|e| format!("configure sqlite pragmas: {e}"))?;

        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
            versions_dir,
            uploads_dir,
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn uploads_dir(&self) -> &Path {
        &self.uploads_dir
    }

    fn init_schema(&self) -> Result<(), String> {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS file_metadata (
                path TEXT PRIMARY KEY,
                tags_json TEXT NOT NULL DEFAULT '[]',
                note TEXT NOT NULL DEFAULT '',
                starred INTEGER NOT NULL DEFAULT 0,
                custom_meta_json TEXT NOT NULL DEFAULT '{}',
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS file_locks (
                path TEXT PRIMARY KEY,
                owner TEXT NOT NULL,
                reason TEXT NOT NULL DEFAULT '',
                locked_at TEXT NOT NULL,
                expires_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS file_versions (
                id TEXT PRIMARY KEY,
                path TEXT NOT NULL,
                size INTEGER NOT NULL,
                sha256 TEXT NOT NULL,
                revision TEXT NOT NULL,
                actor TEXT NOT NULL,
                note TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_file_versions_path_time
                ON file_versions(path, created_at DESC);
            CREATE TABLE IF NOT EXISTS file_recent (
                path TEXT PRIMARY KEY,
                action TEXT NOT NULL,
                last_seen_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS trash_records (
                trash_name TEXT PRIMARY KEY,
                original_path TEXT NOT NULL,
                kind TEXT NOT NULL,
                size INTEGER NOT NULL,
                trashed_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS file_shares (
                token TEXT PRIMARY KEY,
                path TEXT NOT NULL,
                mode TEXT NOT NULL,
                label TEXT NOT NULL DEFAULT '',
                password_hash TEXT NOT NULL DEFAULT '',
                allow_download INTEGER NOT NULL DEFAULT 1,
                allow_upload INTEGER NOT NULL DEFAULT 0,
                watermark TEXT NOT NULL DEFAULT '',
                max_downloads INTEGER NOT NULL DEFAULT 0,
                download_count INTEGER NOT NULL DEFAULT 0,
                view_count INTEGER NOT NULL DEFAULT 0,
                expires_at TEXT,
                created_at TEXT NOT NULL,
                revoked INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS upload_sessions (
                upload_id TEXT PRIMARY KEY,
                target_dir TEXT NOT NULL,
                filename TEXT NOT NULL,
                total_size INTEGER NOT NULL,
                chunk_size INTEGER NOT NULL,
                total_chunks INTEGER NOT NULL,
                received_chunks_json TEXT NOT NULL DEFAULT '[]',
                sha256 TEXT NOT NULL DEFAULT '',
                temp_path TEXT NOT NULL,
                created_at TEXT NOT NULL
            );",
        )
        .map_err(|e| format!("init file_workbench schema: {e}"))?;
        Ok(())
    }

    pub fn get_metadata(&self, path: &str) -> Result<FileMetadataRecord, String> {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let row = conn
            .query_row(
                "SELECT path, tags_json, note, starred, custom_meta_json, updated_at
                 FROM file_metadata WHERE path = ?1",
                params![path],
                |r| {
                    let tags_json: String = r.get(1)?;
                    let custom_json: String = r.get(4)?;
                    Ok(FileMetadataRecord {
                        path: r.get(0)?,
                        tags: serde_json::from_str(&tags_json).unwrap_or_default(),
                        note: r.get(2)?,
                        starred: r.get::<_, i64>(3)? != 0,
                        custom_meta: serde_json::from_str(&custom_json).unwrap_or_default(),
                        updated_at: r.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(row.unwrap_or_else(|| FileMetadataRecord {
            path: path.to_owned(),
            tags: Vec::new(),
            note: String::new(),
            starred: false,
            custom_meta: BTreeMap::new(),
            updated_at: String::new(),
        }))
    }

    pub fn batch_metadata_for_paths(
        &self,
        paths: &[String],
    ) -> Result<HashMap<String, FileMetadataRecord>, String> {
        let mut map = HashMap::new();
        if paths.is_empty() {
            return Ok(map);
        }
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT path, tags_json, note, starred, custom_meta_json, updated_at
                 FROM file_metadata WHERE path = ?1",
            )
            .map_err(|e| e.to_string())?;
        for p in paths {
            if let Some(rec) = stmt
                .query_row(params![p], |r| {
                    let tags_json: String = r.get(1)?;
                    let custom_json: String = r.get(4)?;
                    Ok(FileMetadataRecord {
                        path: r.get(0)?,
                        tags: serde_json::from_str(&tags_json).unwrap_or_default(),
                        note: r.get(2)?,
                        starred: r.get::<_, i64>(3)? != 0,
                        custom_meta: serde_json::from_str(&custom_json).unwrap_or_default(),
                        updated_at: r.get(5)?,
                    })
                })
                .optional()
                .map_err(|e| e.to_string())?
            {
                map.insert(p.clone(), rec);
            }
        }
        Ok(map)
    }

    pub fn upsert_metadata(
        &self,
        path: &str,
        tags: Option<Vec<String>>,
        note: Option<String>,
        starred: Option<bool>,
        custom_meta: Option<BTreeMap<String, String>>,
    ) -> Result<FileMetadataRecord, String> {
        let mut current = self.get_metadata(path)?;
        if let Some(t) = tags {
            let mut cleaned: Vec<String> = t
                .into_iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            cleaned.sort();
            cleaned.dedup();
            current.tags = cleaned;
        }
        if let Some(n) = note {
            current.note = n;
        }
        if let Some(s) = starred {
            current.starred = s;
        }
        if let Some(cm) = custom_meta {
            current.custom_meta = cm;
        }
        current.updated_at = Utc::now().to_rfc3339();
        let tags_json = serde_json::to_string(&current.tags).unwrap_or_else(|_| "[]".into());
        let custom_json =
            serde_json::to_string(&current.custom_meta).unwrap_or_else(|_| "{}".into());

        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        conn.execute(
            "INSERT INTO file_metadata (path, tags_json, note, starred, custom_meta_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(path) DO UPDATE SET
               tags_json = excluded.tags_json,
               note = excluded.note,
               starred = excluded.starred,
               custom_meta_json = excluded.custom_meta_json,
               updated_at = excluded.updated_at",
            params![
                current.path,
                tags_json,
                current.note,
                if current.starred { 1 } else { 0 },
                custom_json,
                current.updated_at,
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(current)
    }

    pub fn rename_path_refs(&self, from: &str, to: &str) {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let _ = conn.execute(
            "UPDATE OR REPLACE file_metadata SET path = ?2 WHERE path = ?1",
            params![from, to],
        );
        let _ = conn.execute(
            "UPDATE OR REPLACE file_locks SET path = ?2 WHERE path = ?1",
            params![from, to],
        );
        let _ = conn.execute(
            "UPDATE file_versions SET path = ?2 WHERE path = ?1",
            params![from, to],
        );
        let _ = conn.execute(
            "UPDATE OR REPLACE file_recent SET path = ?2 WHERE path = ?1",
            params![from, to],
        );
    }

    pub fn list_starred(&self, limit: usize) -> Result<Vec<FileMetadataRecord>, String> {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT path, tags_json, note, starred, custom_meta_json, updated_at
                 FROM file_metadata
                 WHERE starred = 1
                 ORDER BY updated_at DESC
                 LIMIT ?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![limit.clamp(1, 500) as i64], |r| {
                let tags_json: String = r.get(1)?;
                let custom_json: String = r.get(4)?;
                Ok(FileMetadataRecord {
                    path: r.get(0)?,
                    tags: serde_json::from_str(&tags_json).unwrap_or_default(),
                    note: r.get(2)?,
                    starred: true,
                    custom_meta: serde_json::from_str(&custom_json).unwrap_or_default(),
                    updated_at: r.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn list_by_tag(&self, tag: &str, limit: usize) -> Result<Vec<FileMetadataRecord>, String> {
        let needle = tag.trim().to_ascii_lowercase();
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT path, tags_json, note, starred, custom_meta_json, updated_at
                 FROM file_metadata
                 ORDER BY updated_at DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                let tags_json: String = r.get(1)?;
                let custom_json: String = r.get(4)?;
                let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
                Ok(FileMetadataRecord {
                    path: r.get(0)?,
                    tags,
                    note: r.get(2)?,
                    starred: r.get::<_, i64>(3)? != 0,
                    custom_meta: serde_json::from_str(&custom_json).unwrap_or_default(),
                    updated_at: r.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for rec in rows.flatten() {
            if rec.tags.iter().any(|t| t.to_ascii_lowercase() == needle) {
                out.push(rec);
                if out.len() >= limit.clamp(1, 500) {
                    break;
                }
            }
        }
        Ok(out)
    }

    pub fn list_tag_counts(&self) -> Result<Vec<(String, usize)>, String> {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let mut stmt = conn
            .prepare("SELECT tags_json FROM file_metadata WHERE tags_json != '[]'")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for json_str in rows.flatten() {
            let tags: Vec<String> = serde_json::from_str(&json_str).unwrap_or_default();
            for t in tags {
                *counts.entry(t).or_insert(0) += 1;
            }
        }
        let mut list: Vec<(String, usize)> = counts.into_iter().collect();
        list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        Ok(list)
    }

    pub fn get_active_lock(&self, path: &str) -> Result<Option<FileLockRecord>, String> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let _ = conn.execute(
            "DELETE FROM file_locks WHERE expires_at <= ?1",
            params![now],
        );
        conn.query_row(
            "SELECT path, owner, reason, locked_at, expires_at FROM file_locks WHERE path = ?1",
            params![path],
            |r| {
                Ok(FileLockRecord {
                    path: r.get(0)?,
                    owner: r.get(1)?,
                    reason: r.get(2)?,
                    locked_at: r.get(3)?,
                    expires_at: r.get(4)?,
                })
            },
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn batch_active_locks(
        &self,
        paths: &[String],
    ) -> Result<HashMap<String, FileLockRecord>, String> {
        let mut map = HashMap::new();
        if paths.is_empty() {
            return Ok(map);
        }
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let _ = conn.execute(
            "DELETE FROM file_locks WHERE expires_at <= ?1",
            params![now],
        );
        let mut stmt = conn
            .prepare(
                "SELECT path, owner, reason, locked_at, expires_at FROM file_locks WHERE path = ?1",
            )
            .map_err(|e| e.to_string())?;
        for p in paths {
            if let Some(rec) = stmt
                .query_row(params![p], |r| {
                    Ok(FileLockRecord {
                        path: r.get(0)?,
                        owner: r.get(1)?,
                        reason: r.get(2)?,
                        locked_at: r.get(3)?,
                        expires_at: r.get(4)?,
                    })
                })
                .optional()
                .map_err(|e| e.to_string())?
            {
                map.insert(p.clone(), rec);
            }
        }
        Ok(map)
    }

    pub fn acquire_lock(
        &self,
        path: &str,
        owner: &str,
        reason: &str,
        ttl_secs: Option<i64>,
    ) -> Result<FileLockRecord, String> {
        let owner_clean = owner.trim();
        let owner_val = if owner_clean.is_empty() {
            "user"
        } else {
            owner_clean
        };
        if let Some(existing) = self.get_active_lock(path)? {
            if existing.owner != owner_val {
                return Err(format!("file_locked:{}", existing.owner));
            }
        }
        let now = Utc::now();
        let ttl = ttl_secs.unwrap_or(DEFAULT_LOCK_TTL_SECS).clamp(30, 86_400);
        let locked_at = now.to_rfc3339();
        let expires_at = (now + ChronoDuration::seconds(ttl)).to_rfc3339();
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        conn.execute(
            "INSERT INTO file_locks (path, owner, reason, locked_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(path) DO UPDATE SET
               owner = excluded.owner,
               reason = excluded.reason,
               locked_at = excluded.locked_at,
               expires_at = excluded.expires_at",
            params![path, owner_val, reason.trim(), locked_at, expires_at],
        )
        .map_err(|e| e.to_string())?;
        Ok(FileLockRecord {
            path: path.to_owned(),
            owner: owner_val.to_owned(),
            reason: reason.trim().to_owned(),
            locked_at,
            expires_at,
        })
    }

    pub fn release_lock(&self, path: &str, owner: Option<&str>) -> Result<bool, String> {
        if let Some(expected) = owner.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(existing) = self.get_active_lock(path)? {
                if existing.owner != expected {
                    return Err(format!("file_locked:{}", existing.owner));
                }
            }
        }
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let n = conn
            .execute("DELETE FROM file_locks WHERE path = ?1", params![path])
            .map_err(|e| e.to_string())?;
        Ok(n > 0)
    }

    pub fn check_lock_conflict(
        &self,
        path: &str,
        actor: &str,
    ) -> Result<Option<FileLockRecord>, String> {
        let Some(lock) = self.get_active_lock(path)? else {
            return Ok(None);
        };
        let actor_clean = actor.trim();
        if !actor_clean.is_empty() && lock.owner == actor_clean {
            return Ok(None);
        }
        Ok(Some(lock))
    }

    pub fn capture_snapshot(
        &self,
        abs_file: &Path,
        rel_path: &str,
        revision: &str,
        actor: &str,
        note: &str,
    ) -> Result<Option<FileVersionRecord>, String> {
        let Ok(meta) = std::fs::metadata(abs_file) else {
            return Ok(None);
        };
        if !meta.is_file() || meta.len() > MAX_VERSION_FILE_BYTES {
            return Ok(None);
        }
        let mut f = File::open(abs_file).map_err(|e| e.to_string())?;
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        f.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        let sha256 = sha256_bytes(&bytes);

        // Skip duplicate consecutive snapshot with identical hash.
        {
            let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
            let latest_sha: Option<String> = conn
                .query_row(
                    "SELECT sha256 FROM file_versions WHERE path = ?1 ORDER BY created_at DESC LIMIT 1",
                    params![rel_path],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            if latest_sha.as_deref() == Some(sha256.as_str()) {
                return Ok(None);
            }
        }

        let blob_path = self.versions_dir.join(&sha256);
        if !blob_path.exists() {
            atomic_write_bytes(&blob_path, &bytes).map_err(|e| e.to_string())?;
        }

        let rec = FileVersionRecord {
            id: Uuid::new_v4().simple().to_string(),
            path: rel_path.to_owned(),
            size: bytes.len() as u64,
            sha256,
            revision: revision.to_owned(),
            actor: actor.to_owned(),
            note: note.to_owned(),
            created_at: Utc::now().to_rfc3339(),
        };

        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        conn.execute(
            "INSERT INTO file_versions (id, path, size, sha256, revision, actor, note, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                rec.id,
                rec.path,
                rec.size as i64,
                rec.sha256,
                rec.revision,
                rec.actor,
                rec.note,
                rec.created_at,
            ],
        )
        .map_err(|e| e.to_string())?;

        // Prune oldest snapshots beyond cap.
        let _ = conn.execute(
            "DELETE FROM file_versions
             WHERE path = ?1 AND id NOT IN (
               SELECT id FROM file_versions WHERE path = ?1 ORDER BY created_at DESC LIMIT ?2
             )",
            params![rel_path, MAX_VERSIONS_PER_PATH as i64],
        );

        Ok(Some(rec))
    }

    pub fn list_versions(&self, path: &str) -> Result<Vec<FileVersionRecord>, String> {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, path, size, sha256, revision, actor, note, created_at
                 FROM file_versions WHERE path = ?1 ORDER BY created_at DESC LIMIT 50",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![path], |r| {
                Ok(FileVersionRecord {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    size: r.get::<_, i64>(2)? as u64,
                    sha256: r.get(3)?,
                    revision: r.get(4)?,
                    actor: r.get(5)?,
                    note: r.get(6)?,
                    created_at: r.get(7)?,
                })
            })
            .map_err(|e| e.to_string())?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn get_version(&self, version_id: &str) -> Result<Option<FileVersionRecord>, String> {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        conn.query_row(
            "SELECT id, path, size, sha256, revision, actor, note, created_at
             FROM file_versions WHERE id = ?1",
            params![version_id],
            |r| {
                Ok(FileVersionRecord {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    size: r.get::<_, i64>(2)? as u64,
                    sha256: r.get(3)?,
                    revision: r.get(4)?,
                    actor: r.get(5)?,
                    note: r.get(6)?,
                    created_at: r.get(7)?,
                })
            },
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn read_version_bytes(&self, version: &FileVersionRecord) -> Result<Vec<u8>, String> {
        let blob_path = self.versions_dir.join(&version.sha256);
        std::fs::read(&blob_path).map_err(|e| format!("read version blob: {e}"))
    }

    pub fn record_recent(&self, path: &str, action: &str) {
        if path.trim().is_empty() {
            return;
        }
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let _ = conn.execute(
            "INSERT INTO file_recent (path, action, last_seen_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(path) DO UPDATE SET action = excluded.action, last_seen_at = excluded.last_seen_at",
            params![path, action, now],
        );
    }

    pub fn list_recent(&self, limit: usize) -> Result<Vec<FileRecentRecord>, String> {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT path, action, last_seen_at FROM file_recent
                 ORDER BY last_seen_at DESC LIMIT ?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![limit.clamp(1, 200) as i64], |r| {
                Ok(FileRecentRecord {
                    path: r.get(0)?,
                    action: r.get(1)?,
                    last_seen_at: r.get(2)?,
                })
            })
            .map_err(|e| e.to_string())?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    pub fn record_trash(&self, trash_name: &str, original_path: &str, kind: &str, size: u64) {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let _ = conn.execute(
            "INSERT INTO trash_records (trash_name, original_path, kind, size, trashed_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(trash_name) DO UPDATE SET
               original_path = excluded.original_path,
               kind = excluded.kind,
               size = excluded.size,
               trashed_at = excluded.trashed_at",
            params![trash_name, original_path, kind, size as i64, now],
        );
    }

    pub fn list_trash_records(&self) -> Result<HashMap<String, TrashRecord>, String> {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let mut stmt = conn
            .prepare("SELECT trash_name, original_path, kind, size, trashed_at FROM trash_records")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok(TrashRecord {
                    trash_name: r.get(0)?,
                    original_path: r.get(1)?,
                    kind: r.get(2)?,
                    size: r.get::<_, i64>(3)? as u64,
                    trashed_at: r.get(4)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut map = HashMap::new();
        for rec in rows.flatten() {
            map.insert(rec.trash_name.clone(), rec);
        }
        Ok(map)
    }

    pub fn remove_trash_record(&self, trash_name: &str) {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let _ = conn.execute(
            "DELETE FROM trash_records WHERE trash_name = ?1",
            params![trash_name],
        );
    }

    pub fn clear_trash_records(&self) {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let _ = conn.execute("DELETE FROM trash_records", []);
    }

    pub fn create_share(
        &self,
        path: &str,
        mode: &str,
        label: &str,
        password: Option<&str>,
        allow_download: bool,
        allow_upload: bool,
        watermark: &str,
        max_downloads: i64,
        expires_hours: Option<i64>,
    ) -> Result<FileShareRecord, String> {
        let token = Uuid::new_v4().simple().to_string()[..16].to_owned();
        let password_hash = password
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| hash_share_password(&token, p))
            .unwrap_or_default();
        let now = Utc::now();
        let expires_at = expires_hours
            .filter(|h| *h > 0)
            .map(|h| (now + ChronoDuration::hours(h)).to_rfc3339());
        let created_at = now.to_rfc3339();
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        conn.execute(
            "INSERT INTO file_shares (
                token, path, mode, label, password_hash, allow_download, allow_upload,
                watermark, max_downloads, download_count, view_count, expires_at, created_at, revoked
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, 0, ?10, ?11, 0)",
            params![
                token,
                path,
                mode,
                label.trim(),
                password_hash,
                if allow_download { 1 } else { 0 },
                if allow_upload { 1 } else { 0 },
                watermark.trim(),
                max_downloads.max(0),
                expires_at,
                created_at,
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(FileShareRecord {
            token,
            path: path.to_owned(),
            mode: mode.to_owned(),
            label: label.trim().to_owned(),
            has_password: !password_hash.is_empty(),
            allow_download,
            allow_upload,
            watermark: watermark.trim().to_owned(),
            max_downloads: max_downloads.max(0),
            download_count: 0,
            view_count: 0,
            expires_at,
            created_at,
            revoked: false,
        })
    }

    pub fn list_shares(&self, path_filter: Option<&str>) -> Result<Vec<FileShareRecord>, String> {
        let filter = path_filter.map(str::trim).filter(|s| !s.is_empty());
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT token, path, mode, label, password_hash, allow_download, allow_upload,
                        watermark, max_downloads, download_count, view_count, expires_at, created_at, revoked
                 FROM file_shares
                 WHERE (?1 IS NULL OR path = ?1)
                 ORDER BY created_at DESC LIMIT 200",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![filter], row_to_share_internal)
            .map_err(|e| e.to_string())?;
        Ok(rows.filter_map(Result::ok).map(|i| i.record).collect())
    }

    pub fn get_share_internal(&self, token: &str) -> Result<Option<FileShareInternal>, String> {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        conn.query_row(
            "SELECT token, path, mode, label, password_hash, allow_download, allow_upload,
                    watermark, max_downloads, download_count, view_count, expires_at, created_at, revoked
             FROM file_shares WHERE token = ?1",
            params![token],
            row_to_share_internal,
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn verify_share_password(&self, share: &FileShareInternal, password: &str) -> bool {
        if share.password_hash.is_empty() {
            return true;
        }
        let expected = hash_share_password(&share.record.token, password.trim());
        constant_time_str_eq(&expected, &share.password_hash)
    }

    pub fn increment_share_view(&self, token: &str) {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let _ = conn.execute(
            "UPDATE file_shares SET view_count = view_count + 1 WHERE token = ?1",
            params![token],
        );
    }

    pub fn increment_share_download(&self, token: &str) -> Result<(), String> {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        conn.execute(
            "UPDATE file_shares SET download_count = download_count + 1 WHERE token = ?1",
            params![token],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn revoke_share(&self, token: &str) -> Result<bool, String> {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let n = conn
            .execute(
                "UPDATE file_shares SET revoked = 1 WHERE token = ?1",
                params![token],
            )
            .map_err(|e| e.to_string())?;
        Ok(n > 0)
    }

    pub fn create_upload_session(
        &self,
        target_dir: &str,
        filename: &str,
        total_size: u64,
        chunk_size: usize,
        total_chunks: usize,
        sha256: &str,
    ) -> Result<UploadSessionRecord, String> {
        let upload_id = Uuid::new_v4().simple().to_string();
        let temp_path = self
            .uploads_dir
            .join(format!("{upload_id}.part"))
            .to_string_lossy()
            .into_owned();
        let created_at = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        conn.execute(
            "INSERT INTO upload_sessions (
                upload_id, target_dir, filename, total_size, chunk_size, total_chunks,
                received_chunks_json, sha256, temp_path, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, '[]', ?7, ?8, ?9)",
            params![
                upload_id,
                target_dir,
                filename,
                total_size as i64,
                chunk_size as i64,
                total_chunks as i64,
                sha256,
                temp_path,
                created_at,
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(UploadSessionRecord {
            upload_id,
            target_dir: target_dir.to_owned(),
            filename: filename.to_owned(),
            total_size,
            chunk_size,
            total_chunks,
            received_chunks: Vec::new(),
            sha256: sha256.to_owned(),
            temp_path,
            created_at,
        })
    }

    pub fn get_upload_session(
        &self,
        upload_id: &str,
    ) -> Result<Option<UploadSessionRecord>, String> {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        conn.query_row(
            "SELECT upload_id, target_dir, filename, total_size, chunk_size, total_chunks,
                    received_chunks_json, sha256, temp_path, created_at
             FROM upload_sessions WHERE upload_id = ?1",
            params![upload_id],
            |r| {
                let rec_json: String = r.get(6)?;
                Ok(UploadSessionRecord {
                    upload_id: r.get(0)?,
                    target_dir: r.get(1)?,
                    filename: r.get(2)?,
                    total_size: r.get::<_, i64>(3)? as u64,
                    chunk_size: r.get::<_, i64>(4)? as usize,
                    total_chunks: r.get::<_, i64>(5)? as usize,
                    received_chunks: serde_json::from_str(&rec_json).unwrap_or_default(),
                    sha256: r.get(7)?,
                    temp_path: r.get(8)?,
                    created_at: r.get(9)?,
                })
            },
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn mark_upload_chunk(
        &self,
        upload_id: &str,
        chunk_idx: usize,
    ) -> Result<Vec<usize>, String> {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let existing: String = conn
            .query_row(
                "SELECT received_chunks_json FROM upload_sessions WHERE upload_id = ?1",
                params![upload_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let mut list: Vec<usize> = serde_json::from_str(&existing).unwrap_or_default();
        if !list.contains(&chunk_idx) {
            list.push(chunk_idx);
            list.sort_unstable();
        }
        let next_json = serde_json::to_string(&list).unwrap_or_else(|_| "[]".into());
        conn.execute(
            "UPDATE upload_sessions SET received_chunks_json = ?2 WHERE upload_id = ?1",
            params![upload_id, next_json],
        )
        .map_err(|e| e.to_string())?;
        Ok(list)
    }

    pub fn delete_upload_session(&self, upload_id: &str) {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let _ = conn.execute(
            "DELETE FROM upload_sessions WHERE upload_id = ?1",
            params![upload_id],
        );
    }

    pub fn summary_json(&self) -> Value {
        let conn = self.conn.lock().expect("file_workbench sqlite poisoned");
        let starred: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM file_metadata WHERE starred = 1",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let shares: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM file_shares WHERE revoked = 0",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        json!({
            "starred_count": starred,
            "active_shares": shares,
        })
    }
}

fn row_to_share_internal(r: &rusqlite::Row<'_>) -> rusqlite::Result<FileShareInternal> {
    let password_hash: String = r.get(4)?;
    Ok(FileShareInternal {
        record: FileShareRecord {
            token: r.get(0)?,
            path: r.get(1)?,
            mode: r.get(2)?,
            label: r.get(3)?,
            has_password: !password_hash.is_empty(),
            allow_download: r.get::<_, i64>(5)? != 0,
            allow_upload: r.get::<_, i64>(6)? != 0,
            watermark: r.get(7)?,
            max_downloads: r.get(8)?,
            download_count: r.get(9)?,
            view_count: r.get(10)?,
            expires_at: r.get(11)?,
            created_at: r.get(12)?,
            revoked: r.get::<_, i64>(13)? != 0,
        },
        password_hash,
    })
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub fn sha256_file_bounded(path: &Path, max_bytes: u64) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(format!("{:x}", hasher.finalize()))
}

fn hash_share_password(token: &str, password: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    hasher.update(b":");
    hasher.update(password.as_bytes());
    format!("{:x}", hasher.finalize())
}

pub fn constant_time_str_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
