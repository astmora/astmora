//! Unified File Sync Protocol v1 (`FS Sync v1`).
//!
//! Features:
//! - Three-way Manifest diff (`local_sha256` vs `base_sha256` vs `server_sha256`)
//! - `< 256 KB` inline batch pull/push (`8 MB` batch cap)
//! - `>= 256 KB` resumable binary transfer tickets (`Range` / `X-Resume-Offset` + `.astmora-part-*` + SHA-256)
//! - Tombstones (`sync_fs_tombstones`) preventing deleted files from resurrecting
//! - Conflict preservation (`<stem>.conflict-<short_node>-<YYYYMMDD-HHMMSS><ext>`)
//! - Cross-platform safety: rejects traversal, symlinks, Windows reserved names, case collisions,
//!   ignored build/VCS artifacts, and raw `.db`/`.sqlite` files in `plugin_data:*` scopes.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, UNIX_EPOCH},
};

use base64::Engine as _;
use chrono::Utc;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::{domain::SharedSqlite, plugins::PluginRegistry};

use super::state::SyncDeltaEvent;

pub const INLINE_FILE_THRESHOLD_BYTES: u64 = 256 * 1024;
pub const MAX_BATCH_TOTAL_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_SCOPE_FILES: usize = 4_000;
const XFER_TICKET_TTL: Duration = Duration::from_secs(15 * 60);
const TOMBSTONE_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;

const IGNORED_SEGMENTS: &[&str] = &[
    ".git",
    ".data",
    ".astmora",
    "node_modules",
    "target",
    "__pycache__",
    ".DS_Store",
    "Thumbs.db",
];

const FS_SYNC_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS sync_fs_meta (
    scope  TEXT PRIMARY KEY,
    cursor INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS sync_fs_baseline (
    scope          TEXT NOT NULL,
    rel_path       TEXT NOT NULL,
    synced_sha256  TEXT NOT NULL,
    synced_rev     INTEGER NOT NULL DEFAULT 1,
    synced_size    INTEGER NOT NULL DEFAULT 0,
    deleted        INTEGER NOT NULL DEFAULT 0,
    updated_at_ms  INTEGER NOT NULL,
    PRIMARY KEY (scope, rel_path)
);

CREATE TABLE IF NOT EXISTS sync_fs_tombstones (
    scope          TEXT NOT NULL,
    rel_path       TEXT NOT NULL,
    rev            INTEGER NOT NULL DEFAULT 1,
    deleted_at_ms  INTEGER NOT NULL,
    origin_node_id TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (scope, rel_path)
);
"#;

#[derive(Clone)]
pub struct FsSyncScopeRoots {
    pub plugin_registry: PluginRegistry,
    pub vault_root: PathBuf,
    pub attachments_root: PathBuf,
    pub workspace_root: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsManifestEntry {
    pub rel_path: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub mtime_ms: i64,
    #[serde(default = "default_rev")]
    pub rev: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha256: Option<String>,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub origin_node_id: String,
}

fn default_rev() -> i64 {
    1
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FsDiffRequest {
    #[serde(default)]
    pub client_cursor: i64,
    #[serde(default)]
    pub origin_node_id: String,
    #[serde(default)]
    pub entries: Vec<FsManifestEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FsXferTicketView {
    pub ticket_id: String,
    pub scope: String,
    pub rel_path: String,
    pub direction: String, // "pull" | "push"
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FsConflictItem {
    pub rel_path: String,
    pub server_sha256: String,
    pub server_size_bytes: u64,
    pub conflict_copy_rel_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_ticket: Option<FsXferTicketView>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FsDiffPlan {
    pub ok: bool,
    pub scope: String,
    pub server_cursor: i64,
    pub unchanged: usize,
    pub pull_inline: Vec<FsManifestEntry>,
    pub pull_xfer: Vec<FsXferTicketView>,
    pub need_push_inline: Vec<String>,
    pub need_push_xfer: Vec<FsXferTicketView>,
    pub apply_deletes: Vec<String>,
    pub conflicts: Vec<FsConflictItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FsInlineFileBlob {
    pub rel_path: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub mtime_ms: i64,
    pub content_b64: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FsBatchPullRequest {
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FsBatchPullResponse {
    pub ok: bool,
    pub scope: String,
    pub files: Vec<FsInlineFileBlob>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FsBatchPushRequest {
    #[serde(default)]
    pub origin_node_id: String,
    #[serde(default)]
    pub files: Vec<FsInlineFileBlob>,
    #[serde(default)]
    pub deletes: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FsBatchPushResponse {
    pub ok: bool,
    pub scope: String,
    pub server_cursor: i64,
    pub applied: usize,
    pub deleted: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FsAckRequest {
    pub applied_cursor: i64,
    #[serde(default)]
    pub synced_entries: Vec<FsManifestEntry>,
}

#[derive(Clone, Debug)]
pub struct ActiveXferTicket {
    pub ticket_id: String,
    pub scope: String,
    pub rel_path: String,
    pub direction: String,
    pub expected_sha256: String,
    pub total_size: u64,
    pub origin_node_id: String,
    pub created_at: Instant,
}

fn is_windows_reserved_name(seg: &str) -> bool {
    let base = seg.split('.').next().unwrap_or(seg).trim_end();
    matches!(
        base.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub fn is_ignored_rel_path(rel_path: &str, reject_sqlite: bool) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    for seg in rel_path.split('/') {
        if IGNORED_SEGMENTS.contains(&seg) || seg.starts_with(".astmora-part-") {
            return true;
        }
    }
    if lower.ends_with(".db-wal")
        || lower.ends_with(".db-shm")
        || lower.ends_with(".sqlite-journal")
        || lower.ends_with(".sqlite-wal")
        || lower.ends_with(".sqlite-shm")
        || lower.ends_with(".lock")
    {
        return true;
    }
    if reject_sqlite
        && (lower.ends_with(".db") || lower.ends_with(".sqlite") || lower.ends_with(".sqlite3"))
    {
        return true;
    }
    false
}

pub fn validate_sync_rel_path(raw: &str, reject_sqlite: bool) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('\\')
        || trimmed.chars().any(char::is_control)
    {
        return Err(format!("非法同步路径 `{raw}`"));
    }
    let mut parts = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || is_windows_reserved_name(seg) {
            return Err(format!("同步路径 `{raw}` 含非法或保留片段 `{seg}`"));
        }
        parts.push(seg);
    }
    let clean = parts.join("/");
    if is_ignored_rel_path(&clean, reject_sqlite) {
        return Err(format!("路径 `{clean}` 位于受保护忽略清单（不允许文件级覆盖同步）"));
    }
    Ok(clean)
}

pub fn conflict_copy_path(rel_path: &str, origin_node_id: &str) -> String {
    let short_node: String = origin_node_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(8)
        .collect();
    let tag = if short_node.is_empty() {
        "local".to_owned()
    } else {
        short_node
    };
    let ts = Utc::now().format("%Y%m%d-%H%M%S");
    let p = Path::new(rel_path);
    let parent = p
        .parent()
        .map(|d| d.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    let ext = p
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let file_name = format!("{stem}.conflict-{tag}-{ts}{ext}");
    if parent.is_empty() {
        file_name
    } else {
        format!("{parent}/{file_name}")
    }
}

pub fn sha256_file_sync(path: &Path) -> Result<(String, u64, i64), String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("读取文件元数据失败：{e}"))?;
    let size = meta.len();
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let mut f = std::fs::File::open(path).map_err(|e| format!("打开文件失败：{e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("读取文件哈希失败：{e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok((format!("{:x}", hasher.finalize()), size, mtime_ms))
}

fn sha256_bytes_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

fn encode_path_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for &b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn scan_scope_files(root: &Path, reject_sqlite: bool) -> Result<BTreeMap<String, FsManifestEntry>, String> {
    let mut out = BTreeMap::new();
    if !root.exists() {
        return Ok(out);
    }
    let mut seen_lower: HashSet<String> = HashSet::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(it) => it,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let Ok(rel_os) = path.strip_prefix(root) else {
                continue;
            };
            let rel = rel_os.to_string_lossy().replace('\\', "/");
            if is_ignored_rel_path(&rel, reject_sqlite) {
                continue;
            }
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file() {
                if out.len() >= MAX_SCOPE_FILES {
                    break;
                }
                if validate_sync_rel_path(&rel, reject_sqlite).is_err() {
                    continue;
                }
                let lower_key = rel.to_ascii_lowercase();
                if !seen_lower.insert(lower_key) {
                    // Skip secondary case-colliding path to protect cross-OS sync.
                    continue;
                }
                if let Ok((sha256, size_bytes, mtime_ms)) = sha256_file_sync(&path) {
                    out.insert(
                        rel.clone(),
                        FsManifestEntry {
                            rel_path: rel,
                            sha256,
                            size_bytes,
                            mtime_ms,
                            rev: 1,
                            base_sha256: None,
                            deleted: false,
                            origin_node_id: String::new(),
                        },
                    );
                }
            }
        }
    }
    Ok(out)
}

fn atomic_write_verified(root: &Path, rel_path: &str, bytes: &[u8], expected_sha256: &str) -> Result<(), String> {
    let actual = sha256_bytes_hex(bytes);
    if !expected_sha256.is_empty() && !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err(format!(
            "文件 `{rel_path}` SHA-256 校验失败（期望 {expected_sha256}，实际 {actual}）"
        ));
    }
    let dest = root.join(rel_path);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
    }
    let tmp = dest.with_file_name(format!(
        ".astmora-part-{}",
        &Uuid::new_v4().simple().to_string()[..12]
    ));
    std::fs::write(&tmp, bytes).map_err(|e| format!("写入临时文件失败：{e}"))?;
    std::fs::rename(&tmp, &dest).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("原子落盘失败：{e}")
    })?;
    Ok(())
}

#[derive(Clone)]
pub struct FsSyncEngine {
    db: SharedSqlite,
    roots: FsSyncScopeRoots,
    tickets: Arc<Mutex<HashMap<String, ActiveXferTicket>>>,
    delta_tx: broadcast::Sender<SyncDeltaEvent>,
}

impl FsSyncEngine {
    pub fn open(
        db: SharedSqlite,
        roots: FsSyncScopeRoots,
        delta_tx: broadcast::Sender<SyncDeltaEvent>,
    ) -> Result<Self, String> {
        {
            let conn = db
                .lock()
                .map_err(|_| "sync_fs sqlite mutex poisoned".to_owned())?;
            conn.execute_batch(FS_SYNC_SCHEMA_SQL)
                .map_err(|e| format!("初始化 sync_fs 表失败：{e}"))?;
        }
        Ok(Self {
            db,
            roots,
            tickets: Arc::new(Mutex::new(HashMap::new())),
            delta_tx,
        })
    }

    /// Resolves `(root_dir, reject_sqlite)` for a validated FS sync scope.
    pub fn resolve_scope(&self, scope: &str) -> Result<(PathBuf, bool), String> {
        let trimmed = scope.trim();
        if trimmed == "vault" {
            return Ok((self.roots.vault_root.clone(), false));
        }
        if let Some(pid) = trimmed.strip_prefix("plugin_data:") {
            crate::domain::validate_id(pid).map_err(|e| format!("无效插件 scope：{e}"))?;
            return Ok((self.roots.plugin_registry.plugin_data_dir(pid), true));
        }
        if let Some(aid) = trimmed.strip_prefix("attachments:") {
            crate::domain::validate_id(aid).map_err(|e| format!("无效附件 scope：{e}"))?;
            return Ok((self.roots.attachments_root.join(aid), false));
        }
        if let Some(sub) = trimmed.strip_prefix("workspace_mirror:") {
            let clean = validate_sync_rel_path(sub, false)?;
            return Ok((self.roots.workspace_root.join(clean), false));
        }
        Err(format!("不支持的文件同步 scope `{scope}`"))
    }

    fn issue_ticket(
        &self,
        scope: &str,
        rel_path: &str,
        direction: &str,
        sha256: &str,
        size_bytes: u64,
        origin_node_id: &str,
    ) -> FsXferTicketView {
        let ticket_id = format!("xft_{}", &Uuid::new_v4().simple().to_string()[..16]);
        let mut guard = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, t| t.created_at.elapsed() < XFER_TICKET_TTL);
        guard.insert(
            ticket_id.clone(),
            ActiveXferTicket {
                ticket_id: ticket_id.clone(),
                scope: scope.to_owned(),
                rel_path: rel_path.to_owned(),
                direction: direction.to_owned(),
                expected_sha256: sha256.to_owned(),
                total_size: size_bytes,
                origin_node_id: origin_node_id.to_owned(),
                created_at: Instant::now(),
            },
        );
        FsXferTicketView {
            ticket_id,
            scope: scope.to_owned(),
            rel_path: rel_path.to_owned(),
            direction: direction.to_owned(),
            sha256: sha256.to_owned(),
            size_bytes,
        }
    }

    pub fn lookup_ticket(&self, ticket_id: &str) -> Result<ActiveXferTicket, String> {
        let mut guard = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, t| t.created_at.elapsed() < XFER_TICKET_TTL);
        guard
            .get(ticket_id.trim())
            .cloned()
            .ok_or_else(|| "大文件传输票据无效或已过期".to_owned())
    }

    fn consume_ticket(&self, ticket_id: &str) {
        self.tickets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(ticket_id.trim());
    }

    fn load_tombstones(&self, scope: &str) -> Result<HashMap<String, (i64, i64)>, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "sync_fs sqlite mutex poisoned".to_owned())?;
        let cutoff = Utc::now().timestamp_millis().saturating_sub(TOMBSTONE_TTL_MS);
        let _ = conn.execute(
            "DELETE FROM sync_fs_tombstones WHERE deleted_at_ms < ?1",
            params![cutoff],
        );
        let mut stmt = conn
            .prepare(
                "SELECT rel_path, rev, deleted_at_ms FROM sync_fs_tombstones WHERE scope = ?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![scope], |r| {
                Ok((r.get::<_, String>(0)?, (r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))
            })
            .map_err(|e| e.to_string())?;
        let mut map = HashMap::new();
        for item in rows.flatten() {
            map.insert(item.0, item.1);
        }
        Ok(map)
    }

    fn bump_scope_cursor(&self, scope: &str) -> Result<i64, String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "sync_fs sqlite mutex poisoned".to_owned())?;
        conn.execute(
            "INSERT INTO sync_fs_meta (scope, cursor) VALUES (?1, 1)
             ON CONFLICT(scope) DO UPDATE SET cursor = cursor + 1",
            params![scope],
        )
        .map_err(|e| e.to_string())?;
        conn.query_row(
            "SELECT cursor FROM sync_fs_meta WHERE scope = ?1",
            params![scope],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())
    }

    fn current_scope_cursor(&self, scope: &str) -> i64 {
        let Ok(conn) = self.db.lock() else {
            return 0;
        };
        conn.query_row(
            "SELECT cursor FROM sync_fs_meta WHERE scope = ?1",
            params![scope],
            |r| r.get(0),
        )
        .unwrap_or(0)
    }

    fn record_tombstone(&self, scope: &str, rel_path: &str, origin_node_id: &str) -> Result<(), String> {
        let conn = self
            .db
            .lock()
            .map_err(|_| "sync_fs sqlite mutex poisoned".to_owned())?;
        let now_ms = Utc::now().timestamp_millis();
        conn.execute(
            "INSERT INTO sync_fs_tombstones (scope, rel_path, rev, deleted_at_ms, origin_node_id)
             VALUES (?1, ?2, 1, ?3, ?4)
             ON CONFLICT(scope, rel_path) DO UPDATE SET
                rev = rev + 1,
                deleted_at_ms = excluded.deleted_at_ms,
                origin_node_id = excluded.origin_node_id",
            params![scope, rel_path, now_ms, origin_node_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn clear_tombstone(&self, scope: &str, rel_path: &str) {
        if let Ok(conn) = self.db.lock() {
            let _ = conn.execute(
                "DELETE FROM sync_fs_tombstones WHERE scope = ?1 AND rel_path = ?2",
                params![scope, rel_path],
            );
        }
    }

    /// Three-way Manifest diff comparing Client B's entries against Server A's directory + tombstones.
    pub fn diff(&self, scope: &str, req: FsDiffRequest) -> Result<FsDiffPlan, String> {
        let (root, reject_sqlite) = self.resolve_scope(scope)?;
        let server_files = scan_scope_files(&root, reject_sqlite)?;
        let tombstones = self.load_tombstones(scope)?;
        let server_cursor = self.current_scope_cursor(scope);

        let mut plan = FsDiffPlan {
            ok: true,
            scope: scope.to_owned(),
            server_cursor,
            ..Default::default()
        };

        let mut client_map: BTreeMap<String, FsManifestEntry> = BTreeMap::new();
        let mut seen_lower: HashMap<String, String> = HashMap::new();
        for srv_path in server_files.keys() {
            seen_lower.insert(srv_path.to_ascii_lowercase(), srv_path.clone());
        }
        for entry in req.entries {
            let clean = validate_sync_rel_path(&entry.rel_path, reject_sqlite)?;
            let lower = clean.to_ascii_lowercase();
            if let Some(existing_case) = seen_lower.get(&lower) {
                if existing_case != &clean {
                    return Err(format!(
                        "跨平台文件名大小写冲突：`{clean}` 与 `{existing_case}`"
                    ));
                }
            }
            seen_lower.insert(lower, clean.clone());
            let mut normalized = entry;
            normalized.rel_path = clean.clone();
            client_map.insert(clean, normalized);
        }

        // 1. Evaluate all paths present on client.
        for (rel, c) in &client_map {
            match server_files.get(rel) {
                Some(s) => {
                    if c.deleted {
                        // Client deleted this file: delete on server only if server matches client's base.
                        if c.base_sha256.as_deref() == Some(s.sha256.as_str()) {
                            plan.need_push_inline.push(rel.clone());
                        } else {
                            // Server modified concurrently while client deleted: server wins, pull back.
                            if s.size_bytes < INLINE_FILE_THRESHOLD_BYTES {
                                plan.pull_inline.push(s.clone());
                            } else {
                                plan.pull_xfer.push(self.issue_ticket(
                                    scope,
                                    rel,
                                    "pull",
                                    &s.sha256,
                                    s.size_bytes,
                                    &req.origin_node_id,
                                ));
                            }
                        }
                    } else if c.sha256.eq_ignore_ascii_case(&s.sha256) {
                        plan.unchanged += 1;
                    } else if c.base_sha256.as_deref() == Some(s.sha256.as_str()) {
                        // Only client changed -> client pushes to server.
                        if c.size_bytes < INLINE_FILE_THRESHOLD_BYTES {
                            plan.need_push_inline.push(rel.clone());
                        } else {
                            plan.need_push_xfer.push(self.issue_ticket(
                                scope,
                                rel,
                                "push",
                                &c.sha256,
                                c.size_bytes,
                                &req.origin_node_id,
                            ));
                        }
                    } else if c.base_sha256.as_deref() == Some(c.sha256.as_str()) {
                        // Only server changed -> client pulls from server.
                        if s.size_bytes < INLINE_FILE_THRESHOLD_BYTES {
                            plan.pull_inline.push(s.clone());
                        } else {
                            plan.pull_xfer.push(self.issue_ticket(
                                scope,
                                rel,
                                "pull",
                                &s.sha256,
                                s.size_bytes,
                                &req.origin_node_id,
                            ));
                        }
                    } else {
                        // Concurrent modification on BOTH sides -> preserve conflict copy!
                        let pull_ticket = if s.size_bytes >= INLINE_FILE_THRESHOLD_BYTES {
                            Some(self.issue_ticket(
                                scope,
                                rel,
                                "pull",
                                &s.sha256,
                                s.size_bytes,
                                &req.origin_node_id,
                            ))
                        } else {
                            plan.pull_inline.push(s.clone());
                            None
                        };
                        plan.conflicts.push(FsConflictItem {
                            rel_path: rel.clone(),
                            server_sha256: s.sha256.clone(),
                            server_size_bytes: s.size_bytes,
                            conflict_copy_rel_path: conflict_copy_path(rel, &req.origin_node_id),
                            pull_ticket,
                        });
                    }
                }
                None => {
                    if c.deleted {
                        plan.unchanged += 1;
                        continue;
                    }
                    if let Some((_, deleted_at_ms)) = tombstones.get(rel) {
                        // Server has a tombstone for this path: delete on client unless client
                        // clearly created a brand-new edit after the tombstone.
                        if c.base_sha256.is_some() || c.mtime_ms <= *deleted_at_ms {
                            plan.apply_deletes.push(rel.clone());
                            continue;
                        }
                    }
                    // Brand-new file on client -> push to server.
                    if c.size_bytes < INLINE_FILE_THRESHOLD_BYTES {
                        plan.need_push_inline.push(rel.clone());
                    } else {
                        plan.need_push_xfer.push(self.issue_ticket(
                            scope,
                            rel,
                            "push",
                            &c.sha256,
                            c.size_bytes,
                            &req.origin_node_id,
                        ));
                    }
                }
            }
        }

        // 2. Paths present on server but absent on client -> client pulls.
        for (rel, s) in &server_files {
            if client_map.contains_key(rel) {
                continue;
            }
            if s.size_bytes < INLINE_FILE_THRESHOLD_BYTES {
                plan.pull_inline.push(s.clone());
            } else {
                plan.pull_xfer.push(self.issue_ticket(
                    scope,
                    rel,
                    "pull",
                    &s.sha256,
                    s.size_bytes,
                    &req.origin_node_id,
                ));
            }
        }

        Ok(plan)
    }

    pub fn batch_pull(&self, scope: &str, req: FsBatchPullRequest) -> Result<FsBatchPullResponse, String> {
        let (root, reject_sqlite) = self.resolve_scope(scope)?;
        let mut files = Vec::new();
        let mut total_bytes = 0usize;
        for raw_path in req.paths {
            let rel = validate_sync_rel_path(&raw_path, reject_sqlite)?;
            let full = root.join(&rel);
            if !full.is_file() {
                continue;
            }
            let bytes = std::fs::read(&full).map_err(|e| format!("读取 `{rel}` 失败：{e}"))?;
            if bytes.len() as u64 >= INLINE_FILE_THRESHOLD_BYTES {
                return Err(format!("文件 `{rel}` >= 256 KB，请使用大文件 xfer 票据拉取"));
            }
            total_bytes = total_bytes.saturating_add(bytes.len());
            if total_bytes > MAX_BATCH_TOTAL_BYTES {
                return Err("单批内联拉取总大小超过 8 MB 上限".to_owned());
            }
            let mtime_ms = std::fs::metadata(&full)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            files.push(FsInlineFileBlob {
                rel_path: rel,
                sha256: sha256_bytes_hex(&bytes),
                size_bytes: bytes.len() as u64,
                mtime_ms,
                content_b64: base64::engine::general_purpose::STANDARD.encode(&bytes),
            });
        }
        Ok(FsBatchPullResponse {
            ok: true,
            scope: scope.to_owned(),
            files,
        })
    }

    pub fn batch_push(&self, scope: &str, req: FsBatchPushRequest) -> Result<FsBatchPushResponse, String> {
        let (root, reject_sqlite) = self.resolve_scope(scope)?;
        std::fs::create_dir_all(&root).map_err(|e| format!("创建同步目录失败：{e}"))?;
        let mut applied = 0usize;
        let mut deleted = 0usize;
        let mut total_bytes = 0usize;

        for blob in req.files {
            let rel = validate_sync_rel_path(&blob.rel_path, reject_sqlite)?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(blob.content_b64.as_bytes())
                .map_err(|e| format!("解码 `{rel}` base64 失败：{e}"))?;
            if bytes.len() as u64 >= INLINE_FILE_THRESHOLD_BYTES {
                return Err(format!("文件 `{rel}` >= 256 KB，请改用大文件 xfer 通道"));
            }
            total_bytes = total_bytes.saturating_add(bytes.len());
            if total_bytes > MAX_BATCH_TOTAL_BYTES {
                return Err("单批内联推送总大小超过 8 MB 上限".to_owned());
            }
            atomic_write_verified(&root, &rel, &bytes, &blob.sha256)?;
            self.clear_tombstone(scope, &rel);
            applied += 1;
        }

        for raw_del in req.deletes {
            let rel = validate_sync_rel_path(&raw_del, reject_sqlite)?;
            let target = root.join(&rel);
            if target.is_file() {
                std::fs::remove_file(&target).map_err(|e| format!("删除 `{rel}` 失败：{e}"))?;
            }
            self.record_tombstone(scope, &rel, &req.origin_node_id)?;
            deleted += 1;
        }

        let cursor = if applied > 0 || deleted > 0 {
            let c = self.bump_scope_cursor(scope)?;
            let _ = self.delta_tx.send(SyncDeltaEvent {
                kind: "fs.changed".to_owned(),
                namespace: None,
                scope: Some(scope.to_owned()),
                cursor: c,
                origin_node_id: if req.origin_node_id.is_empty() {
                    None
                } else {
                    Some(req.origin_node_id)
                },
            });
            c
        } else {
            self.current_scope_cursor(scope)
        };

        Ok(FsBatchPushResponse {
            ok: true,
            scope: scope.to_owned(),
            server_cursor: cursor,
            applied,
            deleted,
        })
    }

    /// Reads bytes from `offset` for a pull xfer ticket (resumable large-file download).
    pub fn read_xfer_slice(&self, ticket_id: &str, offset: u64) -> Result<(Vec<u8>, u64, String), String> {
        let ticket = self.lookup_ticket(ticket_id)?;
        if ticket.direction != "pull" {
            return Err("该票据仅用于上传，不能拉取".to_owned());
        }
        let (root, reject_sqlite) = self.resolve_scope(&ticket.scope)?;
        let rel = validate_sync_rel_path(&ticket.rel_path, reject_sqlite)?;
        let full = root.join(&rel);
        let mut f = std::fs::File::open(&full).map_err(|e| format!("打开大文件失败：{e}"))?;
        let total = f.metadata().map_err(|e| e.to_string())?.len();
        if offset > total {
            return Err("Range 起始偏移超出文件长度".to_owned());
        }
        f.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
        let mut buf = Vec::with_capacity((total - offset).min(32 * 1024 * 1024) as usize);
        f.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        Ok((buf, total, ticket.expected_sha256))
    }

    /// Appends/writes a resumable chunk to `.astmora-part-<ticket_id>` and finalizes atomically
    /// when `is_final` is true and SHA-256 matches `ticket.expected_sha256`.
    pub fn write_xfer_chunk(
        &self,
        ticket_id: &str,
        resume_offset: u64,
        chunk: &[u8],
        is_final: bool,
    ) -> Result<(u64, bool, i64), String> {
        let ticket = self.lookup_ticket(ticket_id)?;
        if ticket.direction != "push" {
            return Err("该票据仅用于拉取，不能上传".to_owned());
        }
        let (root, reject_sqlite) = self.resolve_scope(&ticket.scope)?;
        let rel = validate_sync_rel_path(&ticket.rel_path, reject_sqlite)?;
        let dest = root.join(&rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目标目录失败：{e}"))?;
        }
        let part = dest.with_file_name(format!(".astmora-part-{}", ticket.ticket_id));

        let current_len = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if resume_offset > current_len {
            return Err(format!(
                "断点续传偏移非法（请求 {resume_offset}，当前已接收 {current_len}）"
            ));
        }

        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .open(&part)
            .map_err(|e| format!("打开断点续传临时文件失败：{e}"))?;
        f.seek(SeekFrom::Start(resume_offset))
            .map_err(|e| e.to_string())?;
        f.write_all(chunk).map_err(|e| e.to_string())?;
        let new_len = resume_offset.saturating_add(chunk.len() as u64);
        f.set_len(new_len).map_err(|e| e.to_string())?;
        f.flush().map_err(|e| e.to_string())?;
        drop(f);

        if !is_final {
            return Ok((new_len, false, self.current_scope_cursor(&ticket.scope)));
        }

        let (actual_sha, actual_size, _) = sha256_file_sync(&part)?;
        if !ticket.expected_sha256.is_empty()
            && !actual_sha.eq_ignore_ascii_case(&ticket.expected_sha256)
        {
            return Err(format!(
                "大文件 `{rel}` 完整性校验失败（期望 {}，实际 {}）",
                ticket.expected_sha256, actual_sha
            ));
        }
        std::fs::rename(&part, &dest).map_err(|e| format!("大文件原子落盘失败：{e}"))?;
        self.clear_tombstone(&ticket.scope, &rel);
        self.consume_ticket(&ticket.ticket_id);
        let cursor = self.bump_scope_cursor(&ticket.scope)?;
        let _ = self.delta_tx.send(SyncDeltaEvent {
            kind: "fs.changed".to_owned(),
            namespace: None,
            scope: Some(ticket.scope.clone()),
            cursor,
            origin_node_id: if ticket.origin_node_id.is_empty() {
                None
            } else {
                Some(ticket.origin_node_id.clone())
            },
        });
        Ok((actual_size, true, cursor))
    }

    pub fn ack(&self, scope: &str, req: FsAckRequest) -> Result<(), String> {
        let (_, reject_sqlite) = self.resolve_scope(scope)?;
        let now_ms = Utc::now().timestamp_millis();
        let mut conn = self
            .db
            .lock()
            .map_err(|_| "sync_fs sqlite mutex poisoned".to_owned())?;
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        for entry in req.synced_entries {
            let rel = validate_sync_rel_path(&entry.rel_path, reject_sqlite)?;
            tx.execute(
                "INSERT INTO sync_fs_baseline
                    (scope, rel_path, synced_sha256, synced_rev, synced_size, deleted, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(scope, rel_path) DO UPDATE SET
                    synced_sha256 = excluded.synced_sha256,
                    synced_rev = excluded.synced_rev,
                    synced_size = excluded.synced_size,
                    deleted = excluded.deleted,
                    updated_at_ms = excluded.updated_at_ms",
                params![
                    scope,
                    rel,
                    entry.sha256,
                    entry.rev,
                    entry.size_bytes as i64,
                    if entry.deleted { 1i64 } else { 0i64 },
                    now_ms
                ],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.execute(
            "INSERT INTO sync_fs_meta (scope, cursor) VALUES (?1, ?2)
             ON CONFLICT(scope) DO UPDATE SET cursor = MAX(cursor, excluded.cursor)",
            params![scope, req.applied_cursor],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }

    fn load_local_baselines(&self, scope: &str) -> HashMap<String, (String, bool)> {
        let Ok(conn) = self.db.lock() else {
            return HashMap::new();
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT rel_path, synced_sha256, deleted FROM sync_fs_baseline WHERE scope = ?1",
        ) else {
            return HashMap::new();
        };
        let Ok(rows) = stmt.query_map(params![scope], |r| {
            Ok((
                r.get::<_, String>(0)?,
                (r.get::<_, String>(1)?, r.get::<_, i64>(2)? != 0),
            ))
        }) else {
            return HashMap::new();
        };
        rows.flatten().collect()
    }

    /// Client-side full 5-step FS Sync v1 execution against a remote peer Host A.
    /// Used by `PluginSyncCoordinator` (replacing legacy full base64 dumps) and Vault sync.
    pub async fn sync_scope_with_peer(
        &self,
        http: &reqwest::Client,
        peer_base_url: &str,
        peer_token: Option<&str>,
        scope: &str,
        local_node_id: &str,
    ) -> Result<usize, String> {
        let (root, reject_sqlite) = self.resolve_scope(scope)?;
        std::fs::create_dir_all(&root).map_err(|e| format!("创建本地同步目录失败：{e}"))?;
        let local_files = scan_scope_files(&root, reject_sqlite)?;
        let baselines = self.load_local_baselines(scope);

        let mut entries: Vec<FsManifestEntry> = Vec::new();
        for (rel, mut entry) in local_files.clone() {
            if let Some((base_sha, was_deleted)) = baselines.get(&rel) {
                if !was_deleted {
                    entry.base_sha256 = Some(base_sha.clone());
                }
            }
            entry.origin_node_id = local_node_id.to_owned();
            entries.push(entry);
        }
        // Include locally deleted files that previously existed in baseline.
        for (rel, (base_sha, was_deleted)) in &baselines {
            if !was_deleted && !local_files.contains_key(rel) {
                entries.push(FsManifestEntry {
                    rel_path: rel.clone(),
                    sha256: String::new(),
                    size_bytes: 0,
                    mtime_ms: Utc::now().timestamp_millis(),
                    rev: 2,
                    base_sha256: Some(base_sha.clone()),
                    deleted: true,
                    origin_node_id: local_node_id.to_owned(),
                });
            }
        }

        let base = peer_base_url.trim_end_matches('/');
        let encoded_scope = encode_path_segment(scope);
        let diff_url = format!("{base}/api/sync/v1/fs/{encoded_scope}/diff");
        let mut req_b = http.post(&diff_url).json(&FsDiffRequest {
            client_cursor: self.current_scope_cursor(scope),
            origin_node_id: local_node_id.to_owned(),
            entries,
        });
        if let Some(tok) = peer_token.filter(|t| !t.trim().is_empty()) {
            req_b = req_b.header("x-astmora-device-token", tok);
        }
        let diff_resp = req_b
            .send()
            .await
            .map_err(|e| format!("FS Sync diff 请求失败：{e}"))?;
        if !diff_resp.status().is_success() {
            return Err(format!("FS Sync diff 返回 HTTP {}", diff_resp.status()));
        }
        let plan: FsDiffPlan = diff_resp
            .json()
            .await
            .map_err(|e| format!("解析 FS Sync diff 失败：{e}"))?;

        let mut touched = 0usize;

        // 1. Preserve conflict copies locally BEFORE pulling server winners.
        for conflict in &plan.conflicts {
            let src = root.join(&conflict.rel_path);
            if src.is_file() {
                let copy_dest = root.join(&conflict.conflict_copy_rel_path);
                if let Some(p) = copy_dest.parent() {
                    let _ = std::fs::create_dir_all(p);
                }
                let _ = std::fs::copy(&src, &copy_dest);
            }
        }

        // 2. Apply server tombstones locally.
        for rel in &plan.apply_deletes {
            let target = root.join(rel);
            if target.is_file() {
                let _ = std::fs::remove_file(&target);
                touched += 1;
            }
        }

        // 3. Batch-pull small files (< 256 KB).
        if !plan.pull_inline.is_empty() {
            let paths: Vec<String> = plan.pull_inline.iter().map(|e| e.rel_path.clone()).collect();
            let pull_url = format!("{base}/api/sync/v1/fs/{encoded_scope}/batch-pull");
            let mut pb = http.post(&pull_url).json(&FsBatchPullRequest { paths });
            if let Some(tok) = peer_token.filter(|t| !t.trim().is_empty()) {
                pb = pb.header("x-astmora-device-token", tok);
            }
            let resp = pb
                .send()
                .await
                .map_err(|e| format!("FS Sync batch-pull 请求失败：{e}"))?;
            if !resp.status().is_success() {
                return Err(format!("FS Sync batch-pull 返回 HTTP {}", resp.status()));
            }
            let parsed: FsBatchPullResponse = resp
                .json()
                .await
                .map_err(|e| format!("解析 FS Sync batch-pull 响应失败：{e}"))?;
            for blob in parsed.files {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(blob.content_b64.as_bytes())
                    .map_err(|e| format!("解码 `{}` 失败：{e}", blob.rel_path))?;
                atomic_write_verified(&root, &blob.rel_path, &bytes, &blob.sha256)?;
                touched += 1;
            }
        }

        // 4. Pull large files (>= 256 KB) via resumable xfer ticket.
        let mut pull_tickets = plan.pull_xfer.clone();
        for c in &plan.conflicts {
            if let Some(t) = &c.pull_ticket {
                pull_tickets.push(t.clone());
            }
        }
        for t in pull_tickets {
            let xfer_url = format!("{base}/api/sync/v1/fs/xfer/{}", t.ticket_id);
            let mut xb = http.get(&xfer_url);
            if let Some(tok) = peer_token.filter(|s| !s.trim().is_empty()) {
                xb = xb.header("x-astmora-device-token", tok);
            }
            let resp = xb
                .send()
                .await
                .map_err(|e| format!("FS Sync 大文件拉取 `{}` 失败：{e}", t.rel_path))?;
            if !resp.status().is_success() {
                return Err(format!(
                    "FS Sync 大文件拉取 `{}` 返回 HTTP {}",
                    t.rel_path,
                    resp.status()
                ));
            }
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| format!("读取大文件 `{}` 响应失败：{e}", t.rel_path))?;
            atomic_write_verified(&root, &t.rel_path, &bytes, &t.sha256)?;
            touched += 1;
        }

        // 5. Batch-push small local edits & deletes.
        if !plan.need_push_inline.is_empty() {
            let mut push_files = Vec::new();
            let mut push_deletes = Vec::new();
            for rel in &plan.need_push_inline {
                let full = root.join(rel);
                if full.is_file() {
                    if let Ok(bytes) = std::fs::read(&full) {
                        if (bytes.len() as u64) < INLINE_FILE_THRESHOLD_BYTES {
                            push_files.push(FsInlineFileBlob {
                                rel_path: rel.clone(),
                                sha256: sha256_bytes_hex(&bytes),
                                size_bytes: bytes.len() as u64,
                                mtime_ms: Utc::now().timestamp_millis(),
                                content_b64: base64::engine::general_purpose::STANDARD.encode(&bytes),
                            });
                        }
                    }
                } else {
                    push_deletes.push(rel.clone());
                }
            }
            if !push_files.is_empty() || !push_deletes.is_empty() {
                let push_url = format!("{base}/api/sync/v1/fs/{encoded_scope}/batch-push");
                let mut pb = http.post(&push_url).json(&FsBatchPushRequest {
                    origin_node_id: local_node_id.to_owned(),
                    files: push_files,
                    deletes: push_deletes,
                });
                if let Some(tok) = peer_token.filter(|s| !s.trim().is_empty()) {
                    pb = pb.header("x-astmora-device-token", tok);
                }
                let resp = pb
                    .send()
                    .await
                    .map_err(|e| format!("FS Sync batch-push 请求失败：{e}"))?;
                if !resp.status().is_success() {
                    return Err(format!("FS Sync batch-push 返回 HTTP {}", resp.status()));
                }
                let parsed: FsBatchPushResponse = resp
                    .json()
                    .await
                    .map_err(|e| format!("解析 FS Sync batch-push 响应失败：{e}"))?;
                touched += parsed.applied + parsed.deleted;
            }
        }

        // 6. Push large local files (>= 256 KB) in 256 KB chunks via resumable xfer ticket.
        for t in &plan.need_push_xfer {
            let full = root.join(&t.rel_path);
            let Ok(bytes) = std::fs::read(&full) else {
                continue;
            };
            let chunk_size = 256 * 1024;
            let total = bytes.len();
            let mut offset = 0usize;
            while offset < total || total == 0 {
                let end = (offset + chunk_size).min(total);
                let is_final = end >= total;
                let xfer_url = format!("{base}/api/sync/v1/fs/xfer/{}", t.ticket_id);
                let mut xb = http
                    .put(&xfer_url)
                    .header("x-resume-offset", offset.to_string())
                    .header("x-final-chunk", if is_final { "1" } else { "0" })
                    .body(bytes[offset..end].to_vec());
                if let Some(tok) = peer_token.filter(|s| !s.trim().is_empty()) {
                    xb = xb.header("x-astmora-device-token", tok);
                }
                let resp = xb
                    .send()
                    .await
                    .map_err(|e| format!("FS Sync 大文件上传 `{}` 失败：{e}", t.rel_path))?;
                if !resp.status().is_success() {
                    return Err(format!(
                        "FS Sync 大文件上传 `{}` 返回 HTTP {}",
                        t.rel_path,
                        resp.status()
                    ));
                }
                offset = end;
                if is_final {
                    touched += 1;
                    break;
                }
            }
        }

        // 7. Persist fresh local baseline after cycle completes.
        let post_files = scan_scope_files(&root, reject_sqlite)?;
        let synced_entries: Vec<FsManifestEntry> = post_files.into_values().collect();
        let _ = self.ack(
            scope,
            FsAckRequest {
                applied_cursor: plan.server_cursor,
                synced_entries,
            },
        );

        Ok(touched)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::ConfigStore,
        domain::{
            open_shared_in_memory, AgentStore, ArchiveStore, CollabStore, CredentialStore,
            DataPaths, HubTaskStore, ScheduleStore, SessionStore,
        },
        llm::{LlmHub, LlmStore},
        memory::MemoryStore,
        runtime::{CompactPolicy, Runtime},
        wecom::WeComBridge,
    };

    fn build_test_fs_engine() -> (FsSyncEngine, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let db = open_shared_in_memory().unwrap();
        let paths = DataPaths::new(dir.path().join(".data"), dir.path().join(".data/test.db"));
        let config = ConfigStore::from_shared(db.clone()).unwrap();
        let llm = LlmHub::from_env(LlmStore::from_shared(db.clone()).ok()).unwrap();
        let agents = AgentStore::new(paths.clone());
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::from_shared(db.clone()).unwrap();
        let memory = MemoryStore::from_shared(paths.clone(), db.clone()).unwrap();
        let tasks = HubTaskStore::from_shared(paths.clone(), db.clone()).unwrap();
        let schedules = ScheduleStore::from_shared(db.clone()).unwrap();
        let collab = CollabStore::from_shared(db.clone()).unwrap();
        let caps = crate::capability::CapabilityRegistry::discover(dir.path());
        let creds = CredentialStore::from_shared(paths.data_dir(), db.clone()).unwrap();
        let runtime = Runtime::from_llm_hub(
            &llm,
            agents,
            sessions,
            archive,
            memory,
            tasks,
            schedules,
            collab,
            caps,
            CompactPolicy::from_env(),
            dir.path(),
        )
        .with_credentials(creds.clone());
        let wecom = WeComBridge::new(runtime.clone(), config.clone(), creds.clone());
        let registry = PluginRegistry::new(creds, config, runtime, wecom);
        let (tx, _) = broadcast::channel(64);
        let engine = FsSyncEngine::open(
            db,
            FsSyncScopeRoots {
                plugin_registry: registry,
                vault_root: dir.path().join("vault"),
                attachments_root: dir.path().join("attachments"),
                workspace_root: dir.path().to_path_buf(),
            },
            tx,
        )
        .unwrap();
        (engine, dir)
    }

    #[test]
    fn fs_sync_rejects_reserved_names_sqlite_and_case_collisions() {
        assert!(validate_sync_rel_path("CON.txt", false).is_err());
        assert!(validate_sync_rel_path("../escape.md", false).is_err());
        assert!(validate_sync_rel_path("state.sqlite", true).is_err());
        assert!(validate_sync_rel_path("state.db-wal", false).is_err());
        assert_eq!(
            validate_sync_rel_path("notes/hello.md", true).unwrap(),
            "notes/hello.md"
        );
    }

    #[tokio::test]
    async fn fs_sync_three_way_diff_tombstone_conflict_and_resumable_large_file() {
        let (engine, dir) = build_test_fs_engine();
        let vault = dir.path().join("vault");
        std::fs::create_dir_all(&vault).unwrap();
        std::fs::write(vault.join("unchanged.md"), b"same-content").unwrap();
        std::fs::write(vault.join("conflict.md"), b"server-edit").unwrap();
        let same_sha = sha256_bytes_hex(b"same-content");

        // Record a tombstone for `deleted.md` on server.
        engine
            .record_tombstone("vault", "deleted.md", "nodeA")
            .unwrap();

        // Client submits: unchanged.md (matching sha), conflict.md (concurrent edit with old base),
        // deleted.md (stale copy), and big.bin (300 KB new large file).
        let big_bytes = vec![b'X'; 300 * 1024];
        let big_sha = sha256_bytes_hex(&big_bytes);
        let plan = engine
            .diff(
                "vault",
                FsDiffRequest {
                    client_cursor: 0,
                    origin_node_id: "win-laptop".into(),
                    entries: vec![
                        FsManifestEntry {
                            rel_path: "unchanged.md".into(),
                            sha256: same_sha.clone(),
                            size_bytes: 12,
                            mtime_ms: 1000,
                            rev: 1,
                            base_sha256: Some(same_sha),
                            deleted: false,
                            origin_node_id: "win-laptop".into(),
                        },
                        FsManifestEntry {
                            rel_path: "conflict.md".into(),
                            sha256: sha256_bytes_hex(b"client-edit"),
                            size_bytes: 11,
                            mtime_ms: 2000,
                            rev: 2,
                            base_sha256: Some(sha256_bytes_hex(b"original-base")),
                            deleted: false,
                            origin_node_id: "win-laptop".into(),
                        },
                        FsManifestEntry {
                            rel_path: "deleted.md".into(),
                            sha256: sha256_bytes_hex(b"old-deleted"),
                            size_bytes: 11,
                            mtime_ms: 500,
                            rev: 1,
                            base_sha256: Some(sha256_bytes_hex(b"old-deleted")),
                            deleted: false,
                            origin_node_id: "win-laptop".into(),
                        },
                        FsManifestEntry {
                            rel_path: "big.bin".into(),
                            sha256: big_sha.clone(),
                            size_bytes: big_bytes.len() as u64,
                            mtime_ms: 3000,
                            rev: 1,
                            base_sha256: None,
                            deleted: false,
                            origin_node_id: "win-laptop".into(),
                        },
                    ],
                },
            )
            .unwrap();

        assert_eq!(plan.unchanged, 1);
        assert_eq!(plan.apply_deletes, vec!["deleted.md"]);
        assert_eq!(plan.conflicts.len(), 1);
        assert!(plan.conflicts[0]
            .conflict_copy_rel_path
            .contains(".conflict-win-lapt-"));
        assert_eq!(plan.need_push_xfer.len(), 1);

        // Simulate interrupted 2-chunk resumable large-file upload with SHA-256 verification.
        let ticket_id = &plan.need_push_xfer[0].ticket_id;
        let split = 128 * 1024;
        let (len1, fin1, _) = engine
            .write_xfer_chunk(ticket_id, 0, &big_bytes[..split], false)
            .unwrap();
        assert_eq!(len1, split as u64);
        assert!(!fin1);

        let (len2, fin2, _) = engine
            .write_xfer_chunk(ticket_id, split as u64, &big_bytes[split..], true)
            .unwrap();
        assert_eq!(len2, big_bytes.len() as u64);
        assert!(fin2);
        assert_eq!(std::fs::read(vault.join("big.bin")).unwrap(), big_bytes);
    }
}
