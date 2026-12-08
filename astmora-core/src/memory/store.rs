use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::{
    atomic_write_bytes, build_fts_and_query, build_fts_or_query, normalize_domain_slug,
    tokenize_for_fts, validate_id, AgentConfig, DataPaths, DomainError,
};

use super::embed::encode_vec_f32_le;
use super::vault::{
    extract_hot_markdown, infer_scope_from_rel_path, list_existing_vault_files,
    materialize_memory_vault, memory_vault_dir, normalize_memory_tags, parse_scope_markdown,
    render_scope_markdown, resolve_vault_markdown_path, MemoryVaultFile, MemoryVaultSyncReport,
};
use super::vec_index::{cosine_similarity_f32_le_bytes, sqlite_data_version, VectorSlab};

const MEMORY_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS memory_records (
    id               TEXT PRIMARY KEY,
    scope            TEXT NOT NULL,
    kind             TEXT NOT NULL DEFAULT 'fact',
    tier             TEXT NOT NULL DEFAULT 'hot',
    status           TEXT NOT NULL DEFAULT 'active',
    content          TEXT NOT NULL,
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL,
    pinned           INTEGER NOT NULL DEFAULT 0,
    superseded_by    TEXT,
    hit_count        INTEGER NOT NULL DEFAULT 0,
    last_accessed_at TEXT,
    origin           TEXT NOT NULL DEFAULT 'agent',
    confidence       REAL NOT NULL DEFAULT 0.85,
    tags_json        TEXT NOT NULL DEFAULT '[]'
);

CREATE INDEX IF NOT EXISTS idx_memory_records_scope
    ON memory_records (scope, status, updated_at DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS memory_records_fts USING fts5(
    id UNINDEXED,
    scope UNINDEXED,
    kind UNINDEXED,
    tier UNINDEXED,
    content_tokens
);

CREATE TABLE IF NOT EXISTS memory_vectors (
    record_id   TEXT PRIMARY KEY,
    model_key   TEXT NOT NULL,
    dim         INTEGER NOT NULL,
    vec_blob    BLOB NOT NULL,
    updated_at  TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_memory_vectors_model
    ON memory_vectors (model_key, dim);

CREATE TABLE IF NOT EXISTS memory_distill_watermarks (
    agent_id           TEXT NOT NULL,
    session_id         TEXT NOT NULL,
    last_distilled_seq INTEGER NOT NULL DEFAULT 0,
    last_distilled_at  TEXT NOT NULL,
    distill_runs       INTEGER NOT NULL DEFAULT 0,
    last_ops_count     INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (agent_id, session_id)
);
"#;

const MEMORY_SELECT_COLS: &str =
    "id, scope, kind, tier, status, content, created_at, updated_at, pinned, superseded_by, hit_count, last_accessed_at, origin, confidence, tags_json";
const MEMORY_SELECT_COLS_R: &str =
    "r.id, r.scope, r.kind, r.tier, r.status, r.content, r.created_at, r.updated_at, r.pinned, r.superseded_by, r.hit_count, r.last_accessed_at, r.origin, r.confidence, r.tags_json";

fn default_memory_origin() -> String {
    "agent".to_owned()
}

fn default_memory_confidence() -> f32 {
    0.85
}

fn ensure_memory_columns(conn: &Connection) -> Result<(), DomainError> {
    let mut stmt = conn
        .prepare("PRAGMA table_info(memory_records)")
        .map_err(|e| DomainError::Storage(format!("inspect memory_records columns: {e}")))?;
    let cols: HashSet<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|e| DomainError::Storage(format!("read memory_records columns: {e}")))?
        .flatten()
        .collect();
    if !cols.contains("pinned") {
        conn.execute(
            "ALTER TABLE memory_records ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .map_err(|e| DomainError::Storage(format!("migrate memory_records.pinned: {e}")))?;
    }
    if !cols.contains("superseded_by") {
        conn.execute(
            "ALTER TABLE memory_records ADD COLUMN superseded_by TEXT",
            [],
        )
        .map_err(|e| DomainError::Storage(format!("migrate memory_records.superseded_by: {e}")))?;
    }
    if !cols.contains("hit_count") {
        conn.execute(
            "ALTER TABLE memory_records ADD COLUMN hit_count INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .map_err(|e| DomainError::Storage(format!("migrate memory_records.hit_count: {e}")))?;
    }
    if !cols.contains("last_accessed_at") {
        conn.execute(
            "ALTER TABLE memory_records ADD COLUMN last_accessed_at TEXT",
            [],
        )
        .map_err(|e| {
            DomainError::Storage(format!("migrate memory_records.last_accessed_at: {e}"))
        })?;
    }
    if !cols.contains("origin") {
        conn.execute(
            "ALTER TABLE memory_records ADD COLUMN origin TEXT NOT NULL DEFAULT 'agent'",
            [],
        )
        .map_err(|e| DomainError::Storage(format!("migrate memory_records.origin: {e}")))?;
    }
    if !cols.contains("confidence") {
        conn.execute(
            "ALTER TABLE memory_records ADD COLUMN confidence REAL NOT NULL DEFAULT 0.85",
            [],
        )
        .map_err(|e| DomainError::Storage(format!("migrate memory_records.confidence: {e}")))?;
    }
    if !cols.contains("tags_json") {
        conn.execute(
            "ALTER TABLE memory_records ADD COLUMN tags_json TEXT NOT NULL DEFAULT '[]'",
            [],
        )
        .map_err(|e| DomainError::Storage(format!("migrate memory_records.tags_json: {e}")))?;
    }
    Ok(())
}

/// Three unified memory scopes (100% aligned with `astmora-mind`):
/// - `user`             -> `.data/user/memory.md` (shared across all agents)
/// - `domain:<project>` -> `.data/domains/<slug>/memory.md` (aliases `workspace:<slug>`)
/// - `agent:<id>`       -> `.data/agents/<id>/memory.md`
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryScope {
    User,
    Domain(String),
    Agent(String),
}

impl MemoryScope {
    pub fn parse(raw: &str) -> Result<Self, DomainError> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("user") || trimmed.eq_ignore_ascii_case("global") {
            return Ok(Self::User);
        }
        if let Some(rest) = trimmed
            .strip_prefix("domain:")
            .or_else(|| trimmed.strip_prefix("workspace:"))
            .or_else(|| trimmed.strip_prefix("project:"))
        {
            normalize_domain_slug(rest)?;
            Ok(Self::Domain(rest.trim().trim_matches('/').to_owned()))
        } else if let Some(rest) = trimmed.strip_prefix("agent:") {
            validate_id(rest)?;
            Ok(Self::Agent(rest.to_owned()))
        } else {
            Err(DomainError::InvalidId(format!(
                "invalid memory scope '{raw}' (expected 'user', 'agent:<id>', or 'domain:<project>')"
            )))
        }
    }

    pub fn as_key(&self) -> String {
        match self {
            Self::User => "user".to_owned(),
            Self::Domain(p) => format!("domain:{p}"),
            Self::Agent(id) => format!("agent:{id}"),
        }
    }

    pub fn hot_file_path(&self, paths: &DataPaths) -> Result<PathBuf, DomainError> {
        match self {
            Self::User => Ok(paths.user_memory_path()),
            Self::Domain(p) => paths.domain_memory_path(p),
            Self::Agent(id) => {
                validate_id(id)?;
                Ok(paths.agent_memory_path(id))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    #[default]
    Fact,
    Rule,
    Todo,
}

impl MemoryKind {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "rule" | "procedure" => Self::Rule,
            "todo" | "task" | "state" => Self::Todo,
            _ => Self::Fact,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fact => "fact",
            Self::Rule => "rule",
            Self::Todo => "todo",
        }
    }

    pub const fn section_heading(self) -> &'static str {
        match self {
            Self::Fact => "## Facts & Decisions",
            Self::Rule => "## Rules & Lessons",
            Self::Todo => "## Active Todos",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryTier {
    #[default]
    Hot,
    Archive,
}

impl MemoryTier {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "archive" | "cold" => Self::Archive,
            _ => Self::Hot,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hot => "hot",
            Self::Archive => "archive",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct MemoryWriteOptions {
    pub pinned: Option<bool>,
    pub supersede_id: Option<String>,
    pub origin: Option<String>,
    pub confidence: Option<f32>,
    pub tags: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryRecord {
    pub id: String,
    pub scope: String,
    pub kind: String,
    pub tier: String,
    pub status: String,
    pub content: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    #[serde(default)]
    pub hit_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_accessed_at: Option<DateTime<Utc>>,
    #[serde(default = "default_memory_origin")]
    pub origin: String,
    #[serde(default = "default_memory_confidence")]
    pub confidence: f32,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct MemoryHotBudget {
    pub max_hot_items_per_scope: usize,
    pub max_hot_chars_per_scope: usize,
    pub stale_demote_days: i64,
}

impl Default for MemoryHotBudget {
    fn default() -> Self {
        Self {
            max_hot_items_per_scope: 40,
            max_hot_chars_per_scope: 10_000,
            stale_demote_days: 30,
        }
    }
}

impl MemoryHotBudget {
    pub fn from_env() -> Self {
        let max_hot_items_per_scope = std::env::var("ASTMORA_MEMORY_MAX_HOT_ITEMS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map(|n| n.clamp(10, 200))
            .unwrap_or(40);
        let max_hot_chars_per_scope = std::env::var("ASTMORA_MEMORY_MAX_HOT_CHARS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map(|n| n.clamp(2_000, 64_000))
            .unwrap_or(10_000);
        let stale_demote_days = std::env::var("ASTMORA_MEMORY_STALE_DAYS")
            .ok()
            .and_then(|v| v.trim().parse::<i64>().ok())
            .map(|n| n.clamp(7, 365))
            .unwrap_or(30);
        Self {
            max_hot_items_per_scope,
            max_hot_chars_per_scope,
            stale_demote_days,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SimilarMemoryHint {
    pub id: String,
    pub scope: String,
    pub kind: String,
    pub tier: String,
    pub content: String,
    pub pinned: bool,
    pub similarity: f32,
    pub match_reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryDistillWatermark {
    pub agent_id: String,
    pub session_id: String,
    pub last_distilled_seq: i64,
    pub last_distilled_at: DateTime<Utc>,
    pub distill_runs: u64,
    pub last_ops_count: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MemoryMaintenanceReport {
    pub scopes_checked: usize,
    pub demoted_to_archive: usize,
    pub orphan_vectors_removed: usize,
    pub wal_checkpointed: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MemoryStats {
    pub active_hot: usize,
    pub active_archive: usize,
    pub obsolete: usize,
    pub archived_status: usize,
    pub pinned: usize,
    pub embedded_active: usize,
    pub embedded_ratio: f32,
    pub embed_model_keys: Vec<String>,
    pub distilled_sessions: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_distilled_at: Option<DateTime<Utc>>,
    pub hot_bytes_by_scope: BTreeMap<String, usize>,
    pub hot_items_by_scope: BTreeMap<String, usize>,
}

#[derive(Clone, Debug)]
struct CoreVecMeta {
    scope: String,
    tier: String,
}

struct CachedCoreSlab {
    data_version: i64,
    slab: VectorSlab<CoreVecMeta>,
}

#[derive(Default)]
struct CoreVecCache {
    slabs: HashMap<(String, usize), CachedCoreSlab>,
}

/// Hybrid memory layer:
/// - Hot runtime memories live in human-readable Markdown files (`domains/<slug>/memory.md`,
///   `agents/<id>/memory.md`) written atomically.
/// - Cold archive & full recall index live in SQLite (`memory_records` + CJK FTS5).
/// - In-memory contiguous SQ8/F32 vector slab cache eliminates recency truncation & SQLite BLOB scans.
#[derive(Clone)]
pub struct MemoryStore {
    paths: DataPaths,
    conn: Arc<Mutex<Connection>>,
    hot_file_lock: Arc<Mutex<()>>,
    vault_dirty: Arc<AtomicBool>,
    last_vault_sync_ms: Arc<AtomicU64>,
    vec_cache: Arc<Mutex<CoreVecCache>>,
}

impl MemoryStore {
    pub fn open(paths: DataPaths) -> Result<Self, DomainError> {
        let db_path = paths.db_path();
        if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(db_path)
            .map_err(|e| DomainError::Storage(format!("open memory sqlite: {e}")))?;
        Self::init(paths, conn)
    }

    pub fn open_in_memory(paths: DataPaths) -> Result<Self, DomainError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| DomainError::Storage(format!("open in-memory memory sqlite: {e}")))?;
        Self::init(paths, conn)
    }

    pub fn paths(&self) -> &DataPaths {
        &self.paths
    }

    pub fn from_shared(
        paths: DataPaths,
        conn: Arc<Mutex<Connection>>,
    ) -> Result<Self, DomainError> {
        {
            let guard = conn.lock().expect("memory sqlite mutex poisoned");
            guard
                .execute_batch(MEMORY_SCHEMA_SQL)
                .map_err(|e| DomainError::Storage(format!("init memory schema: {e}")))?;
            ensure_memory_columns(&guard)?;
        }
        Ok(Self {
            paths,
            conn,
            hot_file_lock: Arc::new(Mutex::new(())),
            vault_dirty: Arc::new(AtomicBool::new(true)),
            last_vault_sync_ms: Arc::new(AtomicU64::new(0)),
            vec_cache: Arc::new(Mutex::new(CoreVecCache::default())),
        })
    }

    fn init(paths: DataPaths, conn: Connection) -> Result<Self, DomainError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(|e| DomainError::Storage(format!("pragma memory sqlite: {e}")))?;
        conn.execute_batch(MEMORY_SCHEMA_SQL)
            .map_err(|e| DomainError::Storage(format!("init memory schema: {e}")))?;
        ensure_memory_columns(&conn)?;
        Ok(Self {
            paths,
            conn: Arc::new(Mutex::new(conn)),
            hot_file_lock: Arc::new(Mutex::new(())),
            vault_dirty: Arc::new(AtomicBool::new(true)),
            last_vault_sync_ms: Arc::new(AtomicU64::new(0)),
            vec_cache: Arc::new(Mutex::new(CoreVecCache::default())),
        })
    }

    fn vec_cache_remove(&self, record_id: &str) {
        if let Ok(mut cache) = self.vec_cache.lock() {
            for entry in cache.slabs.values_mut() {
                entry.slab.remove(record_id);
            }
        }
    }

    fn vec_cache_update_tier(&self, record_id: &str, new_tier: &str) {
        if let Ok(mut cache) = self.vec_cache.lock() {
            for entry in cache.slabs.values_mut() {
                entry.slab.update_meta(record_id, |m| {
                    m.tier = new_tier.to_owned();
                });
            }
        }
    }

    fn vec_cache_invalidate_all(&self) {
        if let Ok(mut cache) = self.vec_cache.lock() {
            cache.slabs.clear();
        }
    }

    fn search_vec_slab_locked(
        &self,
        conn: &Connection,
        model_key: &str,
        qvec: &[f32],
        allowed_scopes: Option<&[String]>,
        tier_filter: Option<&str>,
        vec_threshold: f32,
        limit: usize,
    ) -> Result<Vec<(f32, MemoryRecord)>, DomainError> {
        if model_key.trim().is_empty() || qvec.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let dim = qvec.len();
        let data_ver = sqlite_data_version(conn);
        let cache_key = (model_key.to_owned(), dim);

        let needs_load = {
            let cache = self.vec_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache
                .slabs
                .get(&cache_key)
                .is_none_or(|c| c.data_version != data_ver)
        };

        if needs_load {
            let mut stmt = conn
                .prepare(
                    "SELECT r.id, r.scope, r.tier, v.vec_blob
                     FROM memory_records r
                     JOIN memory_vectors v ON v.record_id = r.id
                     WHERE r.status = 'active'
                       AND v.model_key = ?1
                       AND v.dim = ?2",
                )
                .map_err(|e| DomainError::Storage(format!("prepare vec slab load: {e}")))?;
            let rows = stmt
                .query_map(params![model_key, dim as i64], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Vec<u8>>(3)?,
                    ))
                })
                .map_err(|e| DomainError::Storage(format!("exec vec slab load: {e}")))?;
            let mut slab = VectorSlab::new(dim);
            for item in rows {
                let (id, scope, tier, blob) = item.map_err(|e| DomainError::Storage(e.to_string()))?;
                slab.upsert_le_bytes(id, CoreVecMeta { scope, tier }, &blob);
            }
            let mut cache = self.vec_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.slabs.insert(
                cache_key.clone(),
                CachedCoreSlab {
                    data_version: data_ver,
                    slab,
                },
            );
        }

        // Run zero-truncation metadata-filtered vector search in contiguous RAM.
        let (coarse_hits, is_sq8) = {
            let cache = self.vec_cache.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = cache.slabs.get(&cache_key) else {
                return Ok(Vec::new());
            };
            let is_sq8 = entry.slab.is_sq8();
            let oversample = if is_sq8 {
                (limit * 6).clamp(32, 96)
            } else {
                limit
            };
            let coarse_min = if is_sq8 {
                (vec_threshold - 0.04).max(0.0)
            } else {
                vec_threshold
            };
            let hits = entry.slab.search_filtered(qvec, oversample, coarse_min, |meta| {
                if let Some(t) = tier_filter {
                    if meta.tier != t {
                        return false;
                    }
                }
                if let Some(scopes) = allowed_scopes {
                    if !scopes.iter().any(|s| s == &meta.scope) {
                        return false;
                    }
                }
                true
            });
            (hits, is_sq8)
        };

        if coarse_hits.is_empty() {
            return Ok(Vec::new());
        }

        // Hydrate ONLY the top coarse candidate records (<= 96 rows) in a single batched SQLite query,
        // and compute exact f32 cosine via zero-alloc LE byte scan when SQ8 coarse mode was used.
        let mut bound: Vec<rusqlite::types::Value> = Vec::with_capacity(coarse_hits.len() + 1);
        let mut placeholders = Vec::with_capacity(coarse_hits.len());
        let mut approx_by_id: HashMap<String, f32> = HashMap::with_capacity(coarse_hits.len());
        for (id, sim) in coarse_hits {
            bound.push(id.clone().into());
            placeholders.push(format!("?{}", bound.len()));
            approx_by_id.insert(id, sim);
        }

        let sql = if is_sq8 {
            format!(
                "SELECT {MEMORY_SELECT_COLS_R}, v.vec_blob
                 FROM memory_records r
                 JOIN memory_vectors v ON v.record_id = r.id
                 WHERE r.status = 'active' AND r.id IN ({})",
                placeholders.join(", ")
            )
        } else {
            format!(
                "SELECT {MEMORY_SELECT_COLS_R}
                 FROM memory_records r
                 WHERE r.status = 'active' AND r.id IN ({})",
                placeholders.join(", ")
            )
        };

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| DomainError::Storage(format!("prepare vec hydrate: {e}")))?;
        let mut scored: Vec<(f32, MemoryRecord)> = Vec::with_capacity(approx_by_id.len());
        if is_sq8 {
            let iter = stmt
                .query_map(rusqlite::params_from_iter(bound), |row| {
                    let rec = row_to_memory(row)?;
                    let blob: Vec<u8> = row.get(15)?;
                    Ok((rec, blob))
                })
                .map_err(|e| DomainError::Storage(format!("exec vec hydrate sq8: {e}")))?;
            for item in iter {
                let (rec, blob) = item.map_err(|e| DomainError::Storage(e.to_string()))?;
                let cos = cosine_similarity_f32_le_bytes(qvec, &blob);
                if cos >= vec_threshold {
                    scored.push((cos, rec));
                }
            }
        } else {
            let iter = stmt
                .query_map(rusqlite::params_from_iter(bound), row_to_memory)
                .map_err(|e| DomainError::Storage(format!("exec vec hydrate f32: {e}")))?;
            for item in iter {
                let rec = item.map_err(|e| DomainError::Storage(e.to_string()))?;
                if let Some(&cos) = approx_by_id.get(&rec.id) {
                    if cos >= vec_threshold {
                        scored.push((cos, rec));
                    }
                }
            }
        }

        scored.sort_by(|(ca, ra), (cb, rb)| {
            cb.total_cmp(ca)
                .then_with(|| rb.pinned.cmp(&ra.pinned))
                .then_with(|| rb.updated_at.cmp(&ra.updated_at))
        });
        scored.truncate(limit);
        Ok(scored)
    }

    pub fn read_hot(&self, scope: &MemoryScope) -> Result<String, DomainError> {
        let path = scope.hot_file_path(&self.paths)?;
        if !path.exists() {
            return Ok(String::new());
        }
        let raw = std::fs::read_to_string(path)?;
        Ok(extract_hot_markdown(&raw))
    }

    /// Assemble hot memory context for an agent from shared `user/memory.md`,
    /// its own `agent:<id>/memory.md`, each of its `owned_projects` domain `memory.md` files,
    /// and its bound `workspace` project domain (if any).
    pub fn render_agent_hot_context(&self, agent: &AgentConfig) -> Result<String, DomainError> {
        let mut sections = Vec::new();
        let mut seen_scopes = HashSet::new();

        let user_md = self.read_hot(&MemoryScope::User)?;
        seen_scopes.insert("user".to_owned());
        if !user_md.trim().is_empty() {
            sections.push(format!("### Hot Memory [user]\n{}", user_md.trim()));
        }

        let agent_scope = MemoryScope::Agent(agent.id.clone());
        seen_scopes.insert(agent_scope.as_key());
        let agent_md = self.read_hot(&agent_scope)?;
        if !agent_md.trim().is_empty() {
            sections.push(format!(
                "### Hot Memory [{}]\n{}",
                agent_scope.as_key(),
                agent_md.trim()
            ));
        }

        for project in &agent.owned_projects {
            if let Ok(domain_scope) = MemoryScope::parse(&format!("domain:{project}")) {
                if seen_scopes.insert(domain_scope.as_key()) {
                    let domain_md = self.read_hot(&domain_scope)?;
                    if !domain_md.trim().is_empty() {
                        sections.push(format!(
                            "### Hot Memory [{}]\n{}",
                            domain_scope.as_key(),
                            domain_md.trim()
                        ));
                    }
                }
            }
        }

        if let Some(ws) = agent
            .workspace
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let norm = ws.replace('\\', "/");
            if let Some(slug) = norm.rsplit('/').find(|seg| !seg.is_empty()) {
                if let Ok(ws_scope) = MemoryScope::parse(&format!("domain:{slug}")) {
                    if seen_scopes.insert(ws_scope.as_key()) {
                        let domain_md = self.read_hot(&ws_scope)?;
                        if !domain_md.trim().is_empty() {
                            sections.push(format!(
                                "### Hot Memory [{}]\n{}",
                                ws_scope.as_key(),
                                domain_md.trim()
                            ));
                        }
                    }
                }
            }
        }

        Ok(sections.join("\n\n"))
    }

    pub fn get_record(&self, id: &str) -> Result<Option<MemoryRecord>, DomainError> {
        let clean_id = id.trim();
        if clean_id.is_empty() {
            return Ok(None);
        }
        let conn = self.conn.lock().expect("memory sqlite mutex poisoned");
        let sql = format!("SELECT {MEMORY_SELECT_COLS} FROM memory_records WHERE id = ?1 LIMIT 1");
        conn.query_row(&sql, params![clean_id], row_to_memory)
            .optional()
            .map_err(|e| DomainError::Storage(format!("lookup memory record '{clean_id}': {e}")))
    }

    /// Write a memory entry:
    /// - `Hot`: appends cleanly into the corresponding hot `.md` file AND indexes into SQLite FTS5.
    /// - `Archive`: stores directly in SQLite `memory_records` + FTS5 without bloating the hot `.md`.
    pub fn write_memory(
        &self,
        scope: &MemoryScope,
        kind: MemoryKind,
        content: &str,
        tier: MemoryTier,
    ) -> Result<MemoryRecord, DomainError> {
        let (rec, _, _) = self.write_memory_with_options(
            scope,
            kind,
            content,
            tier,
            MemoryWriteOptions::default(),
        )?;
        Ok(rec)
    }

    /// Write, deduplicate (`NOOP`), or atomically `SUPERSEDE` a durable memory record while
    /// keeping hot Markdown files and SQLite + FTS5 synchronized.
    pub fn write_memory_with_options(
        &self,
        scope: &MemoryScope,
        kind: MemoryKind,
        content: &str,
        tier: MemoryTier,
        opts: MemoryWriteOptions,
    ) -> Result<(MemoryRecord, String, Option<String>), DomainError> {
        let clean = content.trim();
        if clean.is_empty() {
            return Err(DomainError::InvalidId(
                "memory content cannot be empty".into(),
            ));
        }

        let scope_key = scope.as_key();
        let tier_str = tier.as_str();
        let origin = opts
            .origin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("agent")
            .to_owned();
        let confidence = opts.confidence.unwrap_or(0.85).clamp(0.0, 1.0);
        let sup_id = opts
            .supersede_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let result: (MemoryRecord, String, Option<String>) = if let Some(ref old_id) = sup_id {
            let old = self.get_record(old_id)?.ok_or_else(|| {
                DomainError::InvalidInput(format!("memory record '{old_id}' not found"))
            })?;
            if old.scope != scope_key {
                return Err(DomainError::InvalidInput(format!(
                    "cannot supersede memory record '{old_id}' from scope '{}' into '{scope_key}'",
                    old.scope
                )));
            }
            let effective_pinned = opts.pinned.unwrap_or(old.pinned);
            let now = Utc::now();
            let now_iso = now.to_rfc3339();
            let tags = opts
                .tags
                .as_deref()
                .map(normalize_memory_tags)
                .unwrap_or_else(|| old.tags.clone());
            let record = MemoryRecord {
                id: format!("mem_{}", Uuid::new_v4().simple()),
                scope: scope_key,
                kind: kind.as_str().to_owned(),
                tier: tier_str.to_owned(),
                status: "active".to_owned(),
                content: clean.to_owned(),
                created_at: now,
                updated_at: now,
                pinned: effective_pinned,
                superseded_by: None,
                hit_count: 0,
                last_accessed_at: None,
                origin,
                confidence,
                tags,
            };

            let mut conn = self.conn.lock().expect("memory sqlite mutex poisoned");
            let tx = conn
                .transaction()
                .map_err(|e| DomainError::Storage(format!("begin supersede tx: {e}")))?;
            tx.execute(
                "UPDATE memory_records
                 SET status = 'obsolete', superseded_by = ?2, updated_at = ?3
                 WHERE id = ?1",
                params![old.id, record.id, now_iso],
            )
            .map_err(|e| DomainError::Storage(format!("mark superseded memory obsolete: {e}")))?;
            tx.execute(
                "DELETE FROM memory_records_fts WHERE id = ?1",
                params![old.id],
            )
            .map_err(|e| DomainError::Storage(format!("delete superseded fts: {e}")))?;
            tx.execute(
                "DELETE FROM memory_vectors WHERE record_id = ?1",
                params![old.id],
            )
            .map_err(|e| DomainError::Storage(format!("delete superseded vector: {e}")))?;
            Self::insert_record_on_conn(&tx, &record)?;
            tx.commit()
                .map_err(|e| DomainError::Storage(format!("commit supersede tx: {e}")))?;
            self.vec_cache_remove(&old.id);
            (record, "SUPERSEDE".to_owned(), Some(old.id))
        } else {
            if let Some((existing_rec, mutated_visible)) =
                self.touch_existing_active_record(&scope_key, tier_str, clean, opts.pinned)?
            {
                if mutated_visible {
                    self.sync_hot_file_from_db(scope)?;
                    self.mark_vault_dirty();
                }
                return Ok((existing_rec, "NOOP".to_owned(), None));
            }

            let now = Utc::now();
            let tags = opts
                .tags
                .as_deref()
                .map(normalize_memory_tags)
                .unwrap_or_default();
            let record = MemoryRecord {
                id: format!("mem_{}", Uuid::new_v4().simple()),
                scope: scope_key,
                kind: kind.as_str().to_owned(),
                tier: tier_str.to_owned(),
                status: "active".to_owned(),
                content: clean.to_owned(),
                created_at: now,
                updated_at: now,
                pinned: opts.pinned.unwrap_or(false),
                superseded_by: None,
                hit_count: 0,
                last_accessed_at: None,
                origin,
                confidence,
                tags,
            };
            self.insert_record(&record)?;
            (record, "ADD".to_owned(), None)
        };

        if result.1 == "ADD" || result.1 == "SUPERSEDE" {
            self.sync_hot_file_from_db(scope)?;
            self.mark_vault_dirty();
        }

        if tier == MemoryTier::Hot && (result.1 == "ADD" || result.1 == "SUPERSEDE") {
            let _ = self.demote_scope_hot_overflow(
                scope,
                &MemoryHotBudget::from_env(),
                Some(&result.0.id),
            );
        }

        Ok(result)
    }

    /// Permanently forget (mark `obsolete`, strip from FTS5 & vectors, and delete from hot `.md`) a record.
    pub fn forget_memory(
        &self,
        id: &str,
        allowed_scopes: Option<&[String]>,
    ) -> Result<Option<MemoryRecord>, DomainError> {
        let clean_id = id.trim();
        if clean_id.is_empty() {
            return Ok(None);
        }
        let Some(mut rec) = self.get_record(clean_id)? else {
            return Ok(None);
        };
        if let Some(scopes) = allowed_scopes {
            if !scopes.iter().any(|s| s == &rec.scope) {
                return Err(DomainError::InvalidInput(format!(
                    "permission denied: cannot forget memory record in scope '{}'",
                    rec.scope
                )));
            }
        }

        let now = Utc::now();
        let now_iso = now.to_rfc3339();
        {
            let mut conn = self.conn.lock().expect("memory sqlite mutex poisoned");
            let tx = conn
                .transaction()
                .map_err(|e| DomainError::Storage(format!("begin forget tx: {e}")))?;
            tx.execute(
                "UPDATE memory_records SET status = 'obsolete', updated_at = ?2 WHERE id = ?1",
                params![rec.id, now_iso],
            )
            .map_err(|e| DomainError::Storage(format!("forget memory record: {e}")))?;
            tx.execute(
                "DELETE FROM memory_records_fts WHERE id = ?1",
                params![rec.id],
            )
            .map_err(|e| DomainError::Storage(format!("delete forgotten memory fts: {e}")))?;
            tx.execute(
                "DELETE FROM memory_vectors WHERE record_id = ?1",
                params![rec.id],
            )
            .map_err(|e| DomainError::Storage(format!("delete forgotten memory vector: {e}")))?;
            tx.commit()
                .map_err(|e| DomainError::Storage(format!("commit forget tx: {e}")))?;
            self.vec_cache_remove(&rec.id);
        }
        if let Ok(parsed_scope) = MemoryScope::parse(&rec.scope) {
            self.sync_hot_file_from_db(&parsed_scope)?;
        }
        rec.status = "obsolete".to_owned();
        rec.updated_at = now;
        self.mark_vault_dirty();
        Ok(Some(rec))
    }

    /// Purge all memory records, FTS entries, and vectors belonging to an exact `scope`
    /// (for example `domain:<project-slug>` when hard-deleting a project) and sync the vault file.
    pub fn purge_scope_records(&self, scope: &str) -> Result<usize, DomainError> {
        let clean = scope.trim();
        if clean.is_empty() {
            return Ok(0);
        }
        let deleted = {
            let mut conn = self.conn.lock().expect("memory sqlite mutex poisoned");
            let tx = conn
                .transaction()
                .map_err(|e| DomainError::Storage(format!("begin purge scope tx: {e}")))?;
            tx.execute(
                "DELETE FROM memory_vectors
                 WHERE record_id IN (SELECT id FROM memory_records WHERE scope = ?1)",
                params![clean],
            )
            .map_err(|e| DomainError::Storage(format!("purge scope vectors: {e}")))?;
            tx.execute(
                "DELETE FROM memory_records_fts
                 WHERE id IN (SELECT id FROM memory_records WHERE scope = ?1)",
                params![clean],
            )
            .map_err(|e| DomainError::Storage(format!("purge scope fts: {e}")))?;
            let affected = tx
                .execute(
                    "DELETE FROM memory_records WHERE scope = ?1",
                    params![clean],
                )
                .map_err(|e| DomainError::Storage(format!("purge scope records: {e}")))?;
            tx.commit()
                .map_err(|e| DomainError::Storage(format!("commit purge scope tx: {e}")))?;
            self.vec_cache_invalidate_all();
            affected
        };
        if deleted > 0 {
            if let Ok(parsed_scope) = MemoryScope::parse(clean) {
                let _ = self.sync_hot_file_from_db(&parsed_scope);
            }
            self.mark_vault_dirty();
        }
        Ok(deleted)
    }

    fn touch_existing_active_record(
        &self,
        scope_key: &str,
        tier: &str,
        content: &str,
        pinned_req: Option<bool>,
    ) -> Result<Option<(MemoryRecord, bool)>, DomainError> {
        let conn = self.conn.lock().expect("memory sqlite mutex poisoned");
        let sql = format!(
            "SELECT {MEMORY_SELECT_COLS}
             FROM memory_records
             WHERE scope = ?1
               AND status = 'active'
               AND lower(trim(content)) = lower(trim(?2))
             ORDER BY CASE WHEN tier = 'hot' THEN 0 ELSE 1 END, updated_at DESC
             LIMIT 1"
        );
        let existing = conn
            .query_row(&sql, params![scope_key, content], row_to_memory)
            .optional()
            .map_err(|e| DomainError::Storage(format!("lookup duplicate memory record: {e}")))?;
        let Some(mut rec) = existing else {
            return Ok(None);
        };
        let now = Utc::now();
        let next_pinned = if pinned_req == Some(true) {
            true
        } else {
            rec.pinned
        };
        let pin_upgraded = next_pinned && !rec.pinned;
        let promote_to_hot = tier == "hot" && rec.tier != "hot";
        let next_tier = if promote_to_hot {
            "hot"
        } else {
            rec.tier.as_str()
        };
        conn.execute(
            "UPDATE memory_records SET tier = ?2, updated_at = ?3, pinned = ?4 WHERE id = ?1",
            params![rec.id, next_tier, now.to_rfc3339(), i64::from(next_pinned)],
        )
        .map_err(|e| DomainError::Storage(format!("touch memory record updated_at: {e}")))?;
        if promote_to_hot {
            conn.execute(
                "DELETE FROM memory_records_fts WHERE id = ?1",
                params![rec.id],
            )
            .map_err(|e| DomainError::Storage(format!("delete promoted fts: {e}")))?;
            let tokens = fts_tokens_for_record(&rec.content, &rec.tags);
            if !tokens.is_empty() {
                conn.execute(
                    "INSERT INTO memory_records_fts (id, scope, kind, tier, content_tokens)
                     VALUES (?1, ?2, ?3, 'hot', ?4)",
                    params![rec.id, rec.scope, rec.kind, tokens],
                )
                .map_err(|e| DomainError::Storage(format!("reinsert promoted hot fts: {e}")))?;
            }
        }
        rec.tier = next_tier.to_owned();
        rec.updated_at = now;
        rec.pinned = next_pinned;
        Ok(Some((rec, pin_upgraded || promote_to_hot)))
    }

    /// Atomically replace a hot `.md` file (used by manual UI edit or hub compaction) and re-index
    /// its contents into SQLite `memory_records` while preserving archived cold records.
    pub fn replace_hot_markdown(
        &self,
        scope: &MemoryScope,
        markdown: &str,
    ) -> Result<PathBuf, DomainError> {
        {
            let _file_guard = self
                .hot_file_lock
                .lock()
                .expect("memory hot_file_lock poisoned");
            self.reindex_hot_markdown(scope, markdown)?;
        }
        self.sync_hot_file_from_db(scope)?;
        self.vec_cache_invalidate_all();
        self.mark_vault_dirty();
        scope.hot_file_path(&self.paths)
    }

    fn reindex_hot_markdown(&self, scope: &MemoryScope, markdown: &str) -> Result<(), DomainError> {
        let scope_key = scope.as_key();
        let mut conn = self.conn.lock().expect("memory sqlite mutex poisoned");
        let tx = conn
            .transaction()
            .map_err(|e| DomainError::Storage(format!("begin reindex tx: {e}")))?;

        tx.execute(
            "DELETE FROM memory_vectors
             WHERE record_id IN (SELECT id FROM memory_records WHERE scope = ?1 AND tier = 'hot')",
            params![scope_key],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        tx.execute(
            "DELETE FROM memory_records_fts WHERE scope = ?1 AND tier = 'hot'",
            params![scope_key],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        tx.execute(
            "DELETE FROM memory_records WHERE scope = ?1 AND tier = 'hot'",
            params![scope_key],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;

        let mut current_kind = MemoryKind::Fact;
        let mut in_code_block = false;
        let now = Utc::now().to_rfc3339();
        for line in markdown.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("```") {
                in_code_block = !in_code_block;
                continue;
            }
            if in_code_block || trimmed.is_empty() {
                continue;
            }
            if trimmed.starts_with("##") {
                let lower = trimmed.to_ascii_lowercase();
                if lower.contains("rule") || lower.contains("lesson") || lower.contains("规则") {
                    current_kind = MemoryKind::Rule;
                } else if lower.contains("todo") || lower.contains("待办") {
                    current_kind = MemoryKind::Todo;
                } else {
                    current_kind = MemoryKind::Fact;
                }
                continue;
            }
            if trimmed.starts_with('#') {
                continue;
            }
            let item = extract_markdown_item_text(trimmed);
            if item.is_empty() {
                continue;
            }
            let id = format!("mem_{}", Uuid::new_v4().simple());
            let tokens = tokenize_for_fts(item);
            tx.execute(
                "INSERT INTO memory_records (id, scope, kind, tier, status, content, created_at, updated_at, pinned, superseded_by, hit_count, last_accessed_at, origin, confidence)
                 VALUES (?1, ?2, ?3, 'hot', 'active', ?4, ?5, ?5, 0, NULL, 0, NULL, 'manual', 0.90)",
                params![id, scope_key, current_kind.as_str(), item, now],
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
            if !tokens.is_empty() {
                tx.execute(
                    "INSERT INTO memory_records_fts (id, scope, kind, tier, content_tokens)
                     VALUES (?1, ?2, ?3, 'hot', ?4)",
                    params![id, scope_key, current_kind.as_str(), tokens],
                )
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            }
        }
        tx.commit()
            .map_err(|e| DomainError::Storage(format!("commit reindex tx: {e}")))?;
        Ok(())
    }

    fn insert_record_on_conn(conn: &Connection, record: &MemoryRecord) -> Result<(), DomainError> {
        let tokens = fts_tokens_for_record(&record.content, &record.tags);
        let tags_json = serde_json::to_string(&record.tags).unwrap_or_else(|_| "[]".to_owned());
        conn.execute(
            "INSERT INTO memory_records (id, scope, kind, tier, status, content, created_at, updated_at, pinned, superseded_by, hit_count, last_accessed_at, origin, confidence, tags_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                record.id,
                record.scope,
                record.kind,
                record.tier,
                record.status,
                record.content,
                record.created_at.to_rfc3339(),
                record.updated_at.to_rfc3339(),
                i64::from(record.pinned),
                record.superseded_by,
                record.hit_count as i64,
                record.last_accessed_at.map(|dt| dt.to_rfc3339()),
                record.origin,
                record.confidence,
                tags_json,
            ],
        )
        .map_err(|e| DomainError::Storage(format!("insert memory_records: {e}")))?;
        if !tokens.is_empty() {
            conn.execute(
                "INSERT INTO memory_records_fts (id, scope, kind, tier, content_tokens)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![record.id, record.scope, record.kind, record.tier, tokens],
            )
            .map_err(|e| DomainError::Storage(format!("insert memory_records_fts: {e}")))?;
        }
        Ok(())
    }

    fn insert_record(&self, record: &MemoryRecord) -> Result<(), DomainError> {
        let conn = self.conn.lock().expect("memory sqlite mutex poisoned");
        Self::insert_record_on_conn(&conn, record)
    }

    pub fn upsert_vector(
        &self,
        record_id: &str,
        model_key: &str,
        vec: &[f32],
    ) -> Result<(), DomainError> {
        if record_id.trim().is_empty() || model_key.trim().is_empty() || vec.is_empty() {
            return Ok(());
        }
        let conn = self.conn.lock().expect("memory sqlite mutex poisoned");
        let meta_row: Option<(String, String)> = conn
            .query_row(
                "SELECT scope, tier FROM memory_records WHERE id = ?1 AND status = 'active' LIMIT 1",
                params![record_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| DomainError::Storage(format!("check vector target status: {e}")))?;
        let Some((rec_scope, rec_tier)) = meta_row else {
            return Ok(());
        };
        let blob = encode_vec_f32_le(vec);
        let now_iso = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO memory_vectors (record_id, model_key, dim, vec_blob, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(record_id) DO UPDATE SET
                 model_key = excluded.model_key,
                 dim = excluded.dim,
                 vec_blob = excluded.vec_blob,
                 updated_at = excluded.updated_at",
            params![record_id, model_key, vec.len() as i64, blob, now_iso],
        )
        .map_err(|e| DomainError::Storage(format!("upsert memory vector: {e}")))?;
        // Incrementally keep any loaded slab for this (model_key, dim) in sync in O(1).
        if let Ok(mut cache) = self.vec_cache.lock() {
            for ((mk, d), entry) in cache.slabs.iter_mut() {
                if mk == model_key && *d == vec.len() {
                    entry.slab.upsert_f32(
                        record_id.to_owned(),
                        CoreVecMeta {
                            scope: rec_scope.clone(),
                            tier: rec_tier.clone(),
                        },
                        vec,
                    );
                } else {
                    entry.slab.remove(record_id);
                }
            }
        }
        Ok(())
    }

    pub fn list_unembedded_active_records(
        &self,
        model_key: &str,
        limit: usize,
    ) -> Result<Vec<(String, String)>, DomainError> {
        self.list_active_records_needing_vector(model_key, 0, limit)
    }

    /// List active memory records missing a vector for `model_key`, or whose stored vector
    /// dimension differs from `expected_dim` (when `expected_dim > 0`). Used for silent
    /// background vector self-healing when the embedding service recovers or upgrades.
    pub fn list_active_records_needing_vector(
        &self,
        model_key: &str,
        expected_dim: usize,
        limit: usize,
    ) -> Result<Vec<(String, String)>, DomainError> {
        if model_key.trim().is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, 200) as i64;
        let conn = self.conn.lock().expect("memory sqlite mutex poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT r.id, r.content
                 FROM memory_records r
                 WHERE r.status = 'active'
                   AND NOT EXISTS (
                       SELECT 1 FROM memory_vectors v
                       WHERE v.record_id = r.id
                         AND v.model_key = ?1
                         AND (?2 <= 0 OR v.dim = ?2)
                   )
                 ORDER BY r.pinned DESC, r.updated_at DESC
                 LIMIT ?3",
            )
            .map_err(|e| DomainError::Storage(format!("prepare list unembedded: {e}")))?;
        let iter = stmt
            .query_map(params![model_key, expected_dim as i64, limit], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| DomainError::Storage(format!("exec list unembedded: {e}")))?;
        let mut out = Vec::new();
        for item in iter {
            out.push(item.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn get_distill_watermark(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<Option<MemoryDistillWatermark>, DomainError> {
        let conn = self.conn.lock().expect("memory sqlite mutex poisoned");
        conn.query_row(
            "SELECT agent_id, session_id, last_distilled_seq, last_distilled_at, distill_runs, last_ops_count
             FROM memory_distill_watermarks
             WHERE agent_id = ?1 AND session_id = ?2
             LIMIT 1",
            params![agent_id, session_id],
            |row| {
                let ts_raw: String = row.get(3)?;
                let last_distilled_at = DateTime::parse_from_rfc3339(&ts_raw)
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now());
                Ok(MemoryDistillWatermark {
                    agent_id: row.get(0)?,
                    session_id: row.get(1)?,
                    last_distilled_seq: row.get(2)?,
                    last_distilled_at,
                    distill_runs: row.get::<_, i64>(4)?.max(0) as u64,
                    last_ops_count: row.get::<_, i64>(5)?.max(0) as u64,
                })
            },
        )
        .optional()
        .map_err(|e| DomainError::Storage(format!("get distill watermark: {e}")))
    }

    pub fn upsert_distill_watermark(
        &self,
        agent_id: &str,
        session_id: &str,
        last_distilled_seq: i64,
        ops_applied: u64,
    ) -> Result<(), DomainError> {
        let now_iso = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("memory sqlite mutex poisoned");
        conn.execute(
            "INSERT INTO memory_distill_watermarks (agent_id, session_id, last_distilled_seq, last_distilled_at, distill_runs, last_ops_count)
             VALUES (?1, ?2, ?3, ?4, 1, ?5)
             ON CONFLICT(agent_id, session_id) DO UPDATE SET
                 last_distilled_seq = MAX(memory_distill_watermarks.last_distilled_seq, excluded.last_distilled_seq),
                 last_distilled_at = excluded.last_distilled_at,
                 distill_runs = memory_distill_watermarks.distill_runs + 1,
                 last_ops_count = excluded.last_ops_count",
            params![agent_id, session_id, last_distilled_seq, now_iso, ops_applied as i64],
        )
        .map_err(|e| DomainError::Storage(format!("upsert distill watermark: {e}")))?;
        Ok(())
    }

    /// Detect similar/overlapping active records within `scope` (via FTS5 token Jaccard and
    /// optional dense cosine similarity) to surface supersede/conflict hints after/before writes.
    pub fn find_similar_active(
        &self,
        scope: &MemoryScope,
        content: &str,
        query_vec: Option<(&str, &[f32])>,
        exclude_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SimilarMemoryHint>, DomainError> {
        let clean = content.trim();
        if clean.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, 5);
        let scope_key = scope.as_key();
        let query_tokens: HashSet<String> = tokenize_for_fts(clean)
            .split_whitespace()
            .filter(|t| !t.is_empty())
            .map(ToOwned::to_owned)
            .collect();

        let conn = self.conn.lock().expect("memory sqlite mutex poisoned");
        let mut candidates: HashMap<String, (MemoryRecord, f32)> = HashMap::new();

        if let Some(fts_or) = build_fts_or_query(clean) {
            let sql = format!(
                "SELECT {MEMORY_SELECT_COLS_R}
                 FROM memory_records_fts f
                 JOIN memory_records r ON r.id = f.id
                 WHERE memory_records_fts MATCH ?1
                   AND r.status = 'active'
                   AND r.scope = ?2
                 ORDER BY r.pinned DESC, bm25(memory_records_fts), r.updated_at DESC
                 LIMIT 15"
            );
            let mut stmt = conn
                .prepare(&sql)
                .map_err(|e| DomainError::Storage(format!("prepare similar fts lookup: {e}")))?;
            let iter = stmt
                .query_map(params![fts_or, scope_key], row_to_memory)
                .map_err(|e| DomainError::Storage(format!("exec similar fts lookup: {e}")))?;
            for row in iter {
                let rec = row.map_err(|e| DomainError::Storage(e.to_string()))?;
                candidates.entry(rec.id.clone()).or_insert((rec, 0.0));
            }
        }

        if let Some((model_key, qvec)) = query_vec {
            if !model_key.trim().is_empty() && !qvec.is_empty() {
                let single_scope = [scope_key.clone()];
                let vec_hits = self.search_vec_slab_locked(
                    &conn,
                    model_key,
                    qvec,
                    Some(&single_scope),
                    None,
                    0.78,
                    12,
                )?;
                for (cos, rec) in vec_hits {
                    candidates
                        .entry(rec.id.clone())
                        .and_modify(|(_, prev_cos)| {
                            if cos > *prev_cos {
                                *prev_cos = cos;
                            }
                        })
                        .or_insert((rec, cos));
                }
            }
        }

        let mut hints = Vec::new();
        for (_, (rec, cos)) in candidates {
            if exclude_id == Some(rec.id.as_str()) {
                continue;
            }
            if rec.content.trim().eq_ignore_ascii_case(clean) {
                continue;
            }
            let rec_tokens: HashSet<String> = tokenize_for_fts(&rec.content)
                .split_whitespace()
                .filter(|t| !t.is_empty())
                .map(ToOwned::to_owned)
                .collect();
            let jaccard = token_jaccard(&query_tokens, &rec_tokens);
            let vec_match = cos >= 0.78;
            let lex_match = jaccard >= 0.35;
            if !vec_match && !lex_match {
                continue;
            }
            let match_reason = match (vec_match, lex_match) {
                (true, true) => "semantic+lexical",
                (true, false) => "semantic",
                (false, true) => "lexical_overlap",
                (false, false) => continue,
            }
            .to_owned();
            let similarity = if vec_match && lex_match {
                (cos * 0.65 + jaccard * 0.35).max(cos).max(jaccard).min(1.0)
            } else {
                cos.max(jaccard).min(1.0)
            };
            hints.push(SimilarMemoryHint {
                id: rec.id,
                scope: rec.scope,
                kind: rec.kind,
                tier: rec.tier,
                content: rec.content,
                pinned: rec.pinned,
                similarity,
                match_reason,
            });
        }

        hints.sort_by(|a, b| {
            b.similarity
                .total_cmp(&a.similarity)
                .then_with(|| b.pinned.cmp(&a.pinned))
                .then_with(|| a.id.cmp(&b.id))
        });
        hints.truncate(limit);
        Ok(hints)
    }

    pub fn touch_recall_hits(&self, ids: &[String]) -> Result<(), DomainError> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock().expect("memory sqlite mutex poisoned");
        Self::touch_recall_hits_on_conn(&mut conn, ids)
    }

    fn touch_recall_hits_on_conn(conn: &mut Connection, ids: &[String]) -> Result<(), DomainError> {
        if ids.is_empty() {
            return Ok(());
        }
        let now_iso = Utc::now().to_rfc3339();
        let tx = conn
            .transaction()
            .map_err(|e| DomainError::Storage(format!("begin touch_recall_hits tx: {e}")))?;
        let mut stmt = tx
            .prepare(
                "UPDATE memory_records
                 SET hit_count = hit_count + 1, last_accessed_at = ?2
                 WHERE id = ?1 AND status = 'active'",
            )
            .map_err(|e| DomainError::Storage(format!("prepare touch_recall_hits: {e}")))?;
        let mut seen = HashSet::new();
        for id in ids {
            let clean = id.trim();
            if clean.is_empty() || !seen.insert(clean.to_owned()) {
                continue;
            }
            stmt.execute(params![clean, now_iso])
                .map_err(|e| DomainError::Storage(format!("exec touch_recall_hits: {e}")))?;
        }
        drop(stmt);
        tx.commit()
            .map_err(|e| DomainError::Storage(format!("commit touch_recall_hits tx: {e}")))?;
        Ok(())
    }

    /// Recall matching active memory records via CJK-friendly FTS5 (`pinned DESC` prioritized).
    /// If `allowed_scopes` is `None`, searches globally (used by `intelligence-hub`).
    pub fn recall(
        &self,
        query: &str,
        allowed_scopes: Option<&[String]>,
        limit: usize,
    ) -> Result<Vec<MemoryRecord>, DomainError> {
        self.recall_with_options(query, allowed_scopes, false, limit)
    }

    /// Recall matching memory records, optionally including historical (`obsolete`/`archived`)
    /// records (such as superseded entries) up to `limit`.
    pub fn recall_with_options(
        &self,
        query: &str,
        allowed_scopes: Option<&[String]>,
        include_historical: bool,
        limit: usize,
    ) -> Result<Vec<MemoryRecord>, DomainError> {
        self.recall_hybrid(query, None, allowed_scopes, include_historical, limit)
    }

    /// Hybrid FTS5 + dense vector Reciprocal Rank Fusion (RRF) with cognitive pinned,
    /// access-frequency, and non-decaying rule scoring.
    pub fn recall_hybrid(
        &self,
        query: &str,
        query_vec: Option<(&str, &[f32])>,
        allowed_scopes: Option<&[String]>,
        include_historical: bool,
        limit: usize,
    ) -> Result<Vec<MemoryRecord>, DomainError> {
        let limit = limit.clamp(1, 50);
        if let Some(scopes) = allowed_scopes {
            if scopes.is_empty() {
                return Ok(Vec::new());
            }
        }

        let strict_fts = build_fts_and_query(query);
        let or_fts = build_fts_or_query(query);
        let has_vec = query_vec.is_some_and(|(mk, qv)| !mk.trim().is_empty() && !qv.is_empty());

        let mut out = if strict_fts.is_none() && or_fts.is_none() && !has_vec {
            let recents = self.list_recent(allowed_scopes, limit)?;
            let ids: Vec<String> = recents.iter().map(|r| r.id.clone()).collect();
            let _ = self.touch_recall_hits(&ids);
            recents
        } else {
            self.recall_candidates_rrf(
                strict_fts.as_deref(),
                or_fts.as_deref(),
                query_vec,
                allowed_scopes,
                None,
                0.30,
                limit,
            )?
        };

        if include_historical && out.len() < limit {
            let mut seen_ids: HashSet<String> = out.iter().map(|r| r.id.clone()).collect();
            let conn = self.conn.lock().expect("memory sqlite mutex poisoned");
            let mut sql = format!(
                "SELECT {MEMORY_SELECT_COLS}
                 FROM memory_records
                 WHERE status != 'active'"
            );
            let mut bound: Vec<rusqlite::types::Value> = Vec::new();
            if let Some(scopes) = allowed_scopes {
                let placeholders: Vec<String> = scopes
                    .iter()
                    .map(|s| {
                        bound.push(s.clone().into());
                        format!("?{}", bound.len())
                    })
                    .collect();
                sql.push_str(&format!(" AND scope IN ({})", placeholders.join(", ")));
            }
            sql.push_str(" ORDER BY updated_at DESC LIMIT 200");
            let mut stmt = conn
                .prepare(&sql)
                .map_err(|e| DomainError::Storage(format!("prepare historical recall: {e}")))?;
            let iter = stmt
                .query_map(rusqlite::params_from_iter(bound), row_to_memory)
                .map_err(|e| DomainError::Storage(format!("exec historical recall: {e}")))?;
            let raw_lower = query.trim().to_lowercase();
            let query_terms: Vec<String> = tokenize_for_fts(&raw_lower)
                .split_whitespace()
                .map(ToOwned::to_owned)
                .collect();
            for r in iter {
                let rec = r.map_err(|e| DomainError::Storage(e.to_string()))?;
                if seen_ids.contains(&rec.id) {
                    continue;
                }
                let matched = if query_terms.is_empty() {
                    raw_lower.is_empty() || rec.content.to_lowercase().contains(&raw_lower)
                } else {
                    let rec_lower = rec.content.to_lowercase();
                    let rec_toks: HashSet<String> = tokenize_for_fts(&rec_lower)
                        .split_whitespace()
                        .map(ToOwned::to_owned)
                        .collect();
                    query_terms
                        .iter()
                        .any(|t| rec_toks.contains(t) || rec_lower.contains(t))
                };
                if matched {
                    seen_ids.insert(rec.id.clone());
                    out.push(rec);
                    if out.len() >= limit {
                        break;
                    }
                }
            }
        }

        Ok(out)
    }

    /// Recall matching `archive` memories via FTS5 ONLY (returns empty when query has no indexable
    /// tokens), preventing pre-turn tail injection from duplicating `Hot` memories or noisy recents.
    pub fn recall_archived_hints(
        &self,
        query: &str,
        allowed_scopes: Option<&[String]>,
        limit: usize,
    ) -> Result<Vec<MemoryRecord>, DomainError> {
        self.recall_archived_hints_hybrid(query, None, allowed_scopes, limit)
    }

    /// Hybrid FTS5 + dense RRF pre-turn recall scoped strictly to `tier = 'archive'`.
    pub fn recall_archived_hints_hybrid(
        &self,
        query: &str,
        query_vec: Option<(&str, &[f32])>,
        allowed_scopes: Option<&[String]>,
        limit: usize,
    ) -> Result<Vec<MemoryRecord>, DomainError> {
        let limit = limit.clamp(1, 20);
        if let Some(scopes) = allowed_scopes {
            if scopes.is_empty() {
                return Ok(Vec::new());
            }
        }
        let or_fts = build_fts_or_query(query);
        let has_vec = query_vec.is_some_and(|(mk, qv)| !mk.trim().is_empty() && !qv.is_empty());
        if or_fts.is_none() && !has_vec {
            return Ok(Vec::new());
        }
        self.recall_candidates_rrf(
            None,
            or_fts.as_deref(),
            query_vec,
            allowed_scopes,
            Some("archive"),
            0.38,
            limit,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn recall_candidates_rrf(
        &self,
        strict_fts: Option<&str>,
        or_fts: Option<&str>,
        query_vec: Option<(&str, &[f32])>,
        allowed_scopes: Option<&[String]>,
        tier_filter: Option<&str>,
        vec_threshold: f32,
        limit: usize,
    ) -> Result<Vec<MemoryRecord>, DomainError> {
        let candidate_limit = (limit * 4).clamp(12, 120);
        let mut conn = self.conn.lock().expect("memory sqlite mutex poisoned");

        let strict_hits = if let Some(q) = strict_fts {
            Self::fetch_fts_candidates(&conn, q, allowed_scopes, tier_filter, candidate_limit)?
        } else {
            Vec::new()
        };

        let or_hits = if let Some(q_or) = or_fts {
            if strict_hits.len() < limit || strict_fts != Some(q_or) {
                Self::fetch_fts_candidates(
                    &conn,
                    q_or,
                    allowed_scopes,
                    tier_filter,
                    candidate_limit,
                )?
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        let vec_hits = if let Some((model_key, qvec)) = query_vec {
            self.search_vec_slab_locked(
                &conn,
                model_key,
                qvec,
                allowed_scopes,
                tier_filter,
                vec_threshold,
                candidate_limit,
            )?
        } else {
            Vec::new()
        };

        #[derive(Default)]
        struct CandidateEntry {
            record: Option<MemoryRecord>,
            strict_rank: Option<usize>,
            strict_bm25: f64,
            or_rank: Option<usize>,
            or_bm25: f64,
            vec_rank: Option<usize>,
            vec_cosine: Option<f32>,
        }

        let max_bm25 = strict_hits
            .iter()
            .chain(or_hits.iter())
            .map(|(b, _)| *b)
            .fold(0.0_f64, f64::max);

        let mut pool: HashMap<String, CandidateEntry> = HashMap::new();
        for (idx, (bm25_mag, rec)) in strict_hits.into_iter().enumerate() {
            let entry = pool.entry(rec.id.clone()).or_default();
            entry.record.get_or_insert(rec);
            entry.strict_rank = Some(entry.strict_rank.map_or(idx, |p| p.min(idx)));
            entry.strict_bm25 = entry.strict_bm25.max(bm25_mag);
        }
        for (idx, (bm25_mag, rec)) in or_hits.into_iter().enumerate() {
            let entry = pool.entry(rec.id.clone()).or_default();
            entry.record.get_or_insert(rec);
            entry.or_rank = Some(entry.or_rank.map_or(idx, |p| p.min(idx)));
            entry.or_bm25 = entry.or_bm25.max(bm25_mag);
        }
        for (idx, (cos, rec)) in vec_hits.into_iter().enumerate() {
            let entry = pool.entry(rec.id.clone()).or_default();
            entry.record.get_or_insert(rec);
            entry.vec_rank = Some(entry.vec_rank.map_or(idx, |p| p.min(idx)));
            entry.vec_cosine = Some(entry.vec_cosine.map_or(cos, |prev| prev.max(cos)));
        }

        if pool.is_empty() {
            return Ok(Vec::new());
        }

        let now = Utc::now();
        let has_vec = query_vec.is_some_and(|(mk, qv)| !mk.trim().is_empty() && !qv.is_empty());
        let mut scored: Vec<(f64, MemoryRecord)> = pool
            .into_values()
            .filter_map(|entry| {
                let rec = entry.record?;
                let bm25_norm = |raw: f64| -> f64 {
                    if max_bm25 > 1e-6 {
                        (raw / max_bm25).clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                };
                let rrf_fts = if let Some(rank) = entry.strict_rank {
                    1.15 / (30.0 + rank as f64) + 0.018 * bm25_norm(entry.strict_bm25)
                } else if let Some(rank) = entry.or_rank {
                    let or_weight = if has_vec { 0.45 } else { 0.85 };
                    or_weight / (30.0 + rank as f64) + 0.012 * bm25_norm(entry.or_bm25)
                } else {
                    0.0
                };
                let rrf_vec = entry
                    .vec_rank
                    .map_or(0.0, |rank| 1.25 / (30.0 + rank as f64))
                    + entry.vec_cosine.map_or(0.0, |c| 0.10 * (c as f64));
                let pinned_boost = if rec.pinned { 0.015 } else { 0.0 };
                let usage_boost = (0.0008 * (1.0 + rec.hit_count as f64).ln()).min(0.0025);
                let recency_boost = if rec.pinned || rec.kind == "rule" {
                    0.0012
                } else {
                    let ref_ts = rec.last_accessed_at.unwrap_or(rec.updated_at);
                    let age_days = ((now - ref_ts).num_seconds().max(0) as f64) / 86_400.0;
                    0.0015 * (-age_days / 90.0).exp()
                };
                let total = rrf_fts + rrf_vec + pinned_boost + usage_boost + recency_boost;
                Some((total, rec))
            })
            .collect();

        scored.sort_by(|(sa, ra), (sb, rb)| {
            sb.total_cmp(sa)
                .then_with(|| rb.pinned.cmp(&ra.pinned))
                .then_with(|| rb.updated_at.cmp(&ra.updated_at))
                .then_with(|| ra.id.cmp(&rb.id))
        });

        let out: Vec<MemoryRecord> = scored.into_iter().take(limit).map(|(_, r)| r).collect();
        let hit_ids: Vec<String> = out.iter().map(|r| r.id.clone()).collect();
        let _ = Self::touch_recall_hits_on_conn(&mut conn, &hit_ids);
        Ok(out)
    }

    fn fetch_fts_candidates(
        conn: &Connection,
        fts_query: &str,
        allowed_scopes: Option<&[String]>,
        tier_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(f64, MemoryRecord)>, DomainError> {
        let mut sql = format!(
            "SELECT {MEMORY_SELECT_COLS_R}, bm25(memory_records_fts)
             FROM memory_records_fts f
             JOIN memory_records r ON r.id = f.id
             WHERE memory_records_fts MATCH ?1 AND r.status = 'active'"
        );
        let mut bound: Vec<rusqlite::types::Value> = vec![fts_query.to_owned().into()];
        if let Some(tier) = tier_filter {
            bound.push(tier.to_owned().into());
            sql.push_str(&format!(" AND r.tier = ?{}", bound.len()));
        }
        if let Some(scopes) = allowed_scopes {
            let placeholders: Vec<String> = scopes
                .iter()
                .map(|s| {
                    bound.push(s.clone().into());
                    format!("?{}", bound.len())
                })
                .collect();
            sql.push_str(&format!(" AND r.scope IN ({})", placeholders.join(", ")));
        }
        sql.push_str(&format!(
            " ORDER BY r.pinned DESC, bm25(memory_records_fts), r.updated_at DESC LIMIT ?{}",
            bound.len() + 1
        ));
        bound.push((limit as i64).into());

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| DomainError::Storage(format!("prepare fts candidates: {e}")))?;
        let iter = stmt
            .query_map(rusqlite::params_from_iter(bound), |row| {
                let rec = row_to_memory(row)?;
                let raw_bm25: f64 = row.get(15)?;
                let bm25_mag = if raw_bm25.is_finite() {
                    (-raw_bm25).max(0.0)
                } else {
                    0.0
                };
                Ok((bm25_mag, rec))
            })
            .map_err(|e| DomainError::Storage(format!("exec fts candidates: {e}")))?;
        let mut rows = Vec::new();
        for r in iter {
            rows.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(rows)
    }

    pub fn list_recent(
        &self,
        allowed_scopes: Option<&[String]>,
        limit: usize,
    ) -> Result<Vec<MemoryRecord>, DomainError> {
        let limit = limit.clamp(1, 100) as i64;
        let conn = self.conn.lock().expect("memory sqlite mutex poisoned");
        let mut sql = format!(
            "SELECT {MEMORY_SELECT_COLS}
             FROM memory_records
             WHERE status = 'active'"
        );
        let mut bound: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(scopes) = allowed_scopes {
            if scopes.is_empty() {
                return Ok(Vec::new());
            }
            let placeholders: Vec<String> = scopes
                .iter()
                .map(|s| {
                    bound.push(s.clone().into());
                    format!("?{}", bound.len())
                })
                .collect();
            sql.push_str(&format!(" AND scope IN ({})", placeholders.join(", ")));
        }
        sql.push_str(&format!(
            " ORDER BY pinned DESC, updated_at DESC LIMIT ?{}",
            bound.len() + 1
        ));
        bound.push(limit.into());

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let iter = stmt
            .query_map(rusqlite::params_from_iter(bound), row_to_memory)
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for r in iter {
            out.push(r.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    /// Transition a memory record's lifecycle status (`"active"`, `"archived"`, `"obsolete"`)
    /// and synchronize both hot `.md` visibility (when `tier == "hot"`), FTS5, and vector index.
    pub fn set_record_status(&self, id: &str, status: &str) -> Result<bool, DomainError> {
        let normalized = match status.trim().to_ascii_lowercase().as_str() {
            "active" => "active",
            "archived" => "archived",
            "obsolete" => "obsolete",
            other => {
                return Err(DomainError::InvalidInput(format!(
                    "unsupported memory status '{other}' (expected active|archived|obsolete)"
                )));
            }
        };
        let Some(rec) = self.get_record(id)? else {
            return Ok(false);
        };

        {
            let mut conn = self.conn.lock().expect("memory sqlite mutex poisoned");
            let tx = conn
                .transaction()
                .map_err(|e| DomainError::Storage(format!("begin set_record_status tx: {e}")))?;
            let now = Utc::now().to_rfc3339();
            tx.execute(
                "UPDATE memory_records SET status = ?2, updated_at = ?3 WHERE id = ?1",
                params![rec.id, normalized, now],
            )
            .map_err(|e| DomainError::Storage(format!("update memory_records status: {e}")))?;
            tx.execute(
                "DELETE FROM memory_records_fts WHERE id = ?1",
                params![rec.id],
            )
            .map_err(|e| DomainError::Storage(format!("delete memory_records_fts: {e}")))?;
            if normalized == "active" {
                let tokens = fts_tokens_for_record(&rec.content, &rec.tags);
                if !tokens.is_empty() {
                    tx.execute(
                        "INSERT INTO memory_records_fts (id, scope, kind, tier, content_tokens)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![rec.id, rec.scope, rec.kind, rec.tier, tokens],
                    )
                    .map_err(|e| {
                        DomainError::Storage(format!("re-index memory_records_fts: {e}"))
                    })?;
                }
            } else {
                tx.execute(
                    "DELETE FROM memory_vectors WHERE record_id = ?1",
                    params![rec.id],
                )
                .map_err(|e| {
                    DomainError::Storage(format!("delete inactive memory_vectors: {e}"))
                })?;
            }
            tx.commit()
                .map_err(|e| DomainError::Storage(format!("commit set_record_status tx: {e}")))?;
            if normalized != "active" {
                self.vec_cache_remove(&rec.id);
            } else {
                self.vec_cache_invalidate_all();
            }
        }
        if let Ok(parsed_scope) = MemoryScope::parse(&rec.scope) {
            self.sync_hot_file_from_db(&parsed_scope)?;
        }
        self.mark_vault_dirty();
        Ok(true)
    }

    /// Automatically demote overflowing or stale unpinned `Hot` records into `Archive`:
    /// removes them from hot `.md` while preserving SQLite + FTS5 + vectors under `tier = 'archive'`.
    /// Maintains strict lock order: `hot_file_lock` BEFORE `conn`.
    pub fn demote_scope_hot_overflow(
        &self,
        scope: &MemoryScope,
        budget: &MemoryHotBudget,
        exclude_id: Option<&str>,
    ) -> Result<usize, DomainError> {
        let scope_key = scope.as_key();
        let _file_guard = self
            .hot_file_lock
            .lock()
            .expect("memory hot_file_lock poisoned");

        let mut conn = self.conn.lock().expect("memory sqlite mutex poisoned");
        let sql = format!(
            "SELECT {MEMORY_SELECT_COLS}
             FROM memory_records
             WHERE scope = ?1 AND status = 'active' AND tier = 'hot'
             ORDER BY pinned ASC,
                      CASE kind WHEN 'rule' THEN 1 ELSE 0 END ASC,
                      hit_count ASC,
                      COALESCE(last_accessed_at, updated_at) ASC,
                      created_at ASC"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| DomainError::Storage(format!("prepare hot demote scan: {e}")))?;
        let iter = stmt
            .query_map(params![scope_key], row_to_memory)
            .map_err(|e| DomainError::Storage(format!("exec hot demote scan: {e}")))?;
        let mut candidates = Vec::new();
        for item in iter {
            candidates.push(item.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        drop(stmt);

        if candidates.is_empty() {
            return Ok(0);
        }

        let mut remaining_items = candidates.len();
        let mut remaining_chars: usize =
            80 + candidates.iter().map(hot_line_char_len).sum::<usize>();
        let now = Utc::now();
        let stale_cutoff = now - ChronoDuration::days(budget.stale_demote_days.max(1));

        let mut to_demote = Vec::new();
        for rec in candidates {
            if rec.pinned || exclude_id == Some(rec.id.as_str()) {
                continue;
            }
            let over_budget = remaining_items > budget.max_hot_items_per_scope
                || remaining_chars > budget.max_hot_chars_per_scope;
            let ref_ts = rec.last_accessed_at.unwrap_or(rec.updated_at);
            let is_stale = remaining_items > (budget.max_hot_items_per_scope / 2)
                && rec.kind != "rule"
                && rec.hit_count == 0
                && ref_ts < stale_cutoff;
            if over_budget || is_stale {
                remaining_items = remaining_items.saturating_sub(1);
                remaining_chars = remaining_chars.saturating_sub(hot_line_char_len(&rec));
                to_demote.push(rec);
            }
        }

        if to_demote.is_empty() {
            return Ok(0);
        }

        let now_iso = now.to_rfc3339();
        let tx = conn
            .transaction()
            .map_err(|e| DomainError::Storage(format!("begin hot demote tx: {e}")))?;
        for rec in &to_demote {
            tx.execute(
                "UPDATE memory_records SET tier = 'archive', updated_at = ?2 WHERE id = ?1",
                params![rec.id, now_iso],
            )
            .map_err(|e| DomainError::Storage(format!("demote memory record tier: {e}")))?;
            tx.execute(
                "DELETE FROM memory_records_fts WHERE id = ?1",
                params![rec.id],
            )
            .map_err(|e| DomainError::Storage(format!("delete demoted fts: {e}")))?;
            let tokens = fts_tokens_for_record(&rec.content, &rec.tags);
            if !tokens.is_empty() {
                tx.execute(
                    "INSERT INTO memory_records_fts (id, scope, kind, tier, content_tokens)
                     VALUES (?1, ?2, ?3, 'archive', ?4)",
                    params![rec.id, rec.scope, rec.kind, tokens],
                )
                .map_err(|e| DomainError::Storage(format!("reinsert demoted archive fts: {e}")))?;
            }
        }
        tx.commit()
            .map_err(|e| DomainError::Storage(format!("commit hot demote tx: {e}")))?;
        for rec in &to_demote {
            self.vec_cache_update_tier(&rec.id, "archive");
        }
        drop(conn);
        drop(_file_guard);

        let demoted_count = to_demote.len();
        if demoted_count > 0 {
            self.sync_hot_file_from_db(scope)?;
            self.mark_vault_dirty();
        }

        Ok(demoted_count)
    }

    /// Check every scope with active `hot` entries and demote overflowing/stale unpinned items.
    pub fn demote_stale_hot_memories(
        &self,
        budget: &MemoryHotBudget,
    ) -> Result<(usize, usize), DomainError> {
        let scopes: Vec<String> = {
            let conn = self.conn.lock().expect("memory sqlite mutex poisoned");
            let mut stmt = conn
                .prepare(
                    "SELECT DISTINCT scope
                     FROM memory_records
                     WHERE status = 'active' AND tier = 'hot'",
                )
                .map_err(|e| DomainError::Storage(format!("list hot scopes: {e}")))?;
            let iter = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|e| DomainError::Storage(format!("read hot scopes: {e}")))?;
            let mut out = Vec::new();
            for item in iter {
                out.push(item.map_err(|e| DomainError::Storage(e.to_string()))?);
            }
            out
        };

        let mut total_demoted = 0usize;
        let mut checked = 0usize;
        for scope_raw in scopes {
            if let Ok(parsed) = MemoryScope::parse(&scope_raw) {
                checked += 1;
                total_demoted += self.demote_scope_hot_overflow(&parsed, budget, None)?;
            }
        }
        Ok((checked, total_demoted))
    }

    /// Run long-term memory hygiene: hot->archive demotion, orphan vector pruning, and passive WAL checkpoint.
    pub fn run_maintenance(
        &self,
        budget: &MemoryHotBudget,
    ) -> Result<MemoryMaintenanceReport, DomainError> {
        let (scopes_checked, demoted_to_archive) = self.demote_stale_hot_memories(budget)?;
        let conn = self.conn.lock().expect("memory sqlite mutex poisoned");
        let orphan_vectors_removed = conn
            .execute(
                "DELETE FROM memory_vectors
                 WHERE record_id NOT IN (
                     SELECT id FROM memory_records WHERE status = 'active'
                 )",
                [],
            )
            .map_err(|e| DomainError::Storage(format!("prune orphan memory vectors: {e}")))?;
        if orphan_vectors_removed > 0 {
            self.vec_cache_invalidate_all();
        }
        let wal_checkpointed = conn
            .execute_batch("PRAGMA wal_checkpoint(PASSIVE); PRAGMA optimize;")
            .is_ok();
        Ok(MemoryMaintenanceReport {
            scopes_checked,
            demoted_to_archive,
            orphan_vectors_removed,
            wal_checkpointed,
        })
    }

    /// Snapshot operational memory metrics for observability APIs and endurance diagnostics.
    pub fn stats(&self) -> Result<MemoryStats, DomainError> {
        let conn = self.conn.lock().expect("memory sqlite mutex poisoned");
        let mut stats = MemoryStats::default();

        {
            let mut stmt = conn
                .prepare(
                    "SELECT status, tier, pinned, COUNT(*)
                     FROM memory_records
                     GROUP BY status, tier, pinned",
                )
                .map_err(|e| DomainError::Storage(format!("query memory counts: {e}")))?;
            let iter = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                })
                .map_err(|e| DomainError::Storage(format!("read memory counts: {e}")))?;
            for item in iter {
                let (status, tier, pinned, count) =
                    item.map_err(|e| DomainError::Storage(e.to_string()))?;
                let c = count.max(0) as usize;
                match status.as_str() {
                    "active" => {
                        if tier == "archive" {
                            stats.active_archive += c;
                        } else {
                            stats.active_hot += c;
                        }
                        if pinned != 0 {
                            stats.pinned += c;
                        }
                    }
                    "obsolete" | "forgotten" => stats.obsolete += c,
                    "archived" => stats.archived_status += c,
                    _ => {}
                }
            }
        }

        let total_active = stats.active_hot + stats.active_archive;
        stats.embedded_active = conn
            .query_row(
                "SELECT COUNT(DISTINCT v.record_id)
                 FROM memory_vectors v
                 JOIN memory_records r ON r.id = v.record_id
                 WHERE r.status = 'active'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|e| DomainError::Storage(format!("count embedded active: {e}")))?
            .max(0) as usize;
        stats.embedded_ratio = if total_active == 0 {
            0.0
        } else {
            (stats.embedded_active as f32) / (total_active as f32)
        };

        {
            let mut stmt = conn
                .prepare("SELECT DISTINCT model_key FROM memory_vectors ORDER BY model_key")
                .map_err(|e| DomainError::Storage(format!("list embed model keys: {e}")))?;
            let iter = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|e| DomainError::Storage(format!("read embed model keys: {e}")))?;
            for item in iter {
                stats
                    .embed_model_keys
                    .push(item.map_err(|e| DomainError::Storage(e.to_string()))?);
            }
        }

        let (distilled_sessions, max_distilled_raw): (i64, Option<String>) = conn
            .query_row(
                "SELECT COUNT(*), MAX(last_distilled_at) FROM memory_distill_watermarks",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|e| DomainError::Storage(format!("read distill watermark stats: {e}")))?;
        stats.distilled_sessions = distilled_sessions.max(0) as usize;
        stats.last_distilled_at = max_distilled_raw.and_then(|s| {
            DateTime::parse_from_rfc3339(&s)
                .ok()
                .map(|dt| dt.with_timezone(&Utc))
        });

        let hot_scopes: Vec<(String, usize)> = {
            let mut stmt = conn
                .prepare(
                    "SELECT scope, COUNT(*)
                     FROM memory_records
                     WHERE status = 'active' AND tier = 'hot'
                     GROUP BY scope",
                )
                .map_err(|e| DomainError::Storage(format!("query hot scope stats: {e}")))?;
            let iter = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?.max(0) as usize,
                    ))
                })
                .map_err(|e| DomainError::Storage(format!("read hot scope stats: {e}")))?;
            let mut out = Vec::new();
            for item in iter {
                out.push(item.map_err(|e| DomainError::Storage(e.to_string()))?);
            }
            out
        };
        drop(conn);

        for (scope_raw, item_count) in hot_scopes {
            stats
                .hot_items_by_scope
                .insert(scope_raw.clone(), item_count);
            let bytes = MemoryScope::parse(&scope_raw)
                .ok()
                .and_then(|s| s.hot_file_path(&self.paths).ok())
                .and_then(|p| std::fs::metadata(p).ok())
                .map(|m| m.len() as usize)
                .unwrap_or(0);
            stats.hot_bytes_by_scope.insert(scope_raw, bytes);
        }

        Ok(stats)
    }

    pub fn hot_file_path(&self, scope: &MemoryScope) -> Result<PathBuf, DomainError> {
        scope.hot_file_path(&self.paths)
    }

    pub fn db_path(&self) -> &Path {
        self.paths.db_path()
    }

    /// List memory records across scopes (optionally including superseded/obsolete history).
    pub fn list_records(
        &self,
        scope: Option<&str>,
        include_historical: bool,
        limit: usize,
    ) -> Result<Vec<MemoryRecord>, DomainError> {
        let limit = limit.clamp(1, 5000) as i64;
        let conn = self.conn.lock().expect("memory sqlite mutex poisoned");
        let mut sql = format!("SELECT {MEMORY_SELECT_COLS} FROM memory_records WHERE 1 = 1");
        let mut bound: Vec<rusqlite::types::Value> = Vec::new();
        if !include_historical {
            sql.push_str(" AND status = 'active'");
        }
        if let Some(sc) = scope.map(str::trim).filter(|s| !s.is_empty()) {
            bound.push(sc.to_owned().into());
            sql.push_str(&format!(" AND scope = ?{}", bound.len()));
        }
        bound.push(limit.into());
        sql.push_str(&format!(
            " ORDER BY pinned DESC, CASE status WHEN 'active' THEN 0 ELSE 1 END ASC, updated_at DESC LIMIT ?{}",
            bound.len()
        ));
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| DomainError::Storage(format!("prepare list_records: {e}")))?;
        let iter = stmt
            .query_map(rusqlite::params_from_iter(bound), row_to_memory)
            .map_err(|e| DomainError::Storage(format!("exec list_records: {e}")))?;
        let mut out = Vec::new();
        for item in iter {
            out.push(item.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    /// Pin or unpin an existing memory record and append a `PIN`/`UNPIN` journal event.
    pub fn set_record_pinned(
        &self,
        id: &str,
        pinned: bool,
    ) -> Result<Option<MemoryRecord>, DomainError> {
        let clean_id = id.trim();
        if clean_id.is_empty() {
            return Ok(None);
        }
        let Some(mut rec) = self.get_record(clean_id)? else {
            return Ok(None);
        };
        let now = Utc::now();
        {
            let conn = self.conn.lock().expect("memory sqlite mutex poisoned");
            conn.execute(
                "UPDATE memory_records SET pinned = ?2, updated_at = ?3 WHERE id = ?1",
                params![rec.id, i64::from(pinned), now.to_rfc3339()],
            )
            .map_err(|e| DomainError::Storage(format!("set_record_pinned: {e}")))?;
        }
        rec.pinned = pinned;
        rec.updated_at = now;
        self.mark_vault_dirty();
        Ok(Some(rec))
    }

    /// Update tags on an active memory record and re-index its FTS tokens + Markdown vault.
    pub fn update_record_tags(
        &self,
        id: &str,
        raw_tags: Vec<String>,
    ) -> Result<Option<MemoryRecord>, DomainError> {
        let clean_id = id.trim();
        if clean_id.is_empty() {
            return Ok(None);
        }
        let Some(mut rec) = self.get_record(clean_id)? else {
            return Ok(None);
        };
        let tags = normalize_memory_tags(&raw_tags);
        let tags_json = serde_json::to_string(&tags).unwrap_or_else(|_| "[]".to_owned());
        let now = Utc::now();
        let fts_text = if tags.is_empty() {
            rec.content.clone()
        } else {
            format!("{} {}", rec.content, tags.join(" "))
        };
        let tokens = tokenize_for_fts(&fts_text);
        {
            let mut conn = self.conn.lock().expect("memory sqlite mutex poisoned");
            let tx = conn
                .transaction()
                .map_err(|e| DomainError::Storage(format!("begin update_record_tags tx: {e}")))?;
            tx.execute(
                "UPDATE memory_records SET tags_json = ?2, updated_at = ?3 WHERE id = ?1",
                params![rec.id, tags_json, now.to_rfc3339()],
            )
            .map_err(|e| DomainError::Storage(format!("update_record_tags: {e}")))?;
            if rec.status == "active" {
                tx.execute(
                    "DELETE FROM memory_records_fts WHERE id = ?1",
                    params![rec.id],
                )
                .map_err(|e| DomainError::Storage(e.to_string()))?;
                if !tokens.is_empty() {
                    tx.execute(
                        "INSERT INTO memory_records_fts (id, scope, kind, tier, content_tokens)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![rec.id, rec.scope, rec.kind, rec.tier, tokens],
                    )
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                }
            }
            tx.commit()
                .map_err(|e| DomainError::Storage(format!("commit update_record_tags tx: {e}")))?;
        }
        rec.tags = tags;
        rec.updated_at = now;
        self.mark_vault_dirty();
        Ok(Some(rec))
    }

    /// Aggregate active memory tag counts for the unified Library Tag Explorer.
    pub fn list_tag_counts(&self) -> Result<Vec<(String, usize)>, DomainError> {
        let records = self.list_records(None, false, 5000)?;
        let mut counts: BTreeMap<String, (String, usize)> = BTreeMap::new();
        for r in records {
            for t in r.tags {
                let key = t.to_lowercase();
                counts
                    .entry(key)
                    .and_modify(|(_, c)| *c += 1)
                    .or_insert((t, 1));
            }
        }
        let mut out: Vec<(String, usize)> = counts.into_values().collect();
        out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        Ok(out)
    }

    /// Force materialization of `<data_dir>/memory-vault/*.md` from SQLite index (zero JSONL).
    pub fn materialize_vault(&self) -> Result<Vec<MemoryVaultFile>, DomainError> {
        let records = self.list_records(None, true, 5000)?;
        let files = materialize_memory_vault(&self.paths, &records)?;
        self.vault_dirty.store(false, Ordering::Relaxed);
        let now_ms = Utc::now().timestamp_millis().max(0) as u64;
        self.last_vault_sync_ms.store(now_ms, Ordering::Relaxed);
        Ok(files)
    }

    /// List Markdown files in `<data_dir>/memory-vault/`, flushing if dirty.
    pub fn list_vault_files(&self) -> Result<Vec<MemoryVaultFile>, DomainError> {
        let index_exists = memory_vault_dir(&self.paths).join("INDEX.md").is_file();
        if self.vault_dirty.load(Ordering::Relaxed) || !index_exists {
            return self.materialize_vault();
        }
        list_existing_vault_files(&self.paths)
    }

    /// Read a Markdown file under `<data_dir>/memory-vault/`, flushing if dirty.
    pub fn read_vault_markdown(&self, rel_path: &str) -> Result<String, DomainError> {
        let target = resolve_vault_markdown_path(&self.paths, rel_path)?;
        if self.vault_dirty.load(Ordering::Relaxed) || !target.is_file() {
            let _ = self.materialize_vault();
        }
        Ok(std::fs::read_to_string(target)?)
    }

    /// Bidirectional MD-SSOT save & diff sync: accepts any editable canonical scope Markdown under
    /// `_ai/memory/` (`_ai/memory/user.md`, `_ai/memory/agents/<id>.md`, `_ai/memory/projects/<slug>.md`),
    /// parses all active items, diffs against SQLite (`memory_records` + FTS5 + stale vectors), and returns
    /// the exact `changed_ids` needing incremental embedding.
    pub fn sync_scope_markdown(
        &self,
        rel_path: &str,
        markdown: &str,
    ) -> Result<MemoryVaultSyncReport, DomainError> {
        let clean_rel = rel_path.trim().trim_start_matches('/');
        let Some(fallback_scope) = infer_scope_from_rel_path(clean_rel) else {
            return Err(DomainError::InvalidInput(format!(
                "only memory scope .md files are editable memory sources (got '{rel_path}')"
            )));
        };
        let _target = resolve_vault_markdown_path(&self.paths, clean_rel)?;
        let (resolved_scope, parsed_items) = parse_scope_markdown(&fallback_scope, markdown);
        let scope = MemoryScope::parse(&resolved_scope)?;
        let scope_key = scope.as_key();

        let existing = self.list_records(Some(scope_key.as_str()), false, 2000)?;
        let mut existing_by_id: HashMap<String, MemoryRecord> =
            existing.into_iter().map(|r| (r.id.clone(), r)).collect();

        let now = Utc::now();
        let now_iso = now.to_rfc3339();
        let mut seen_ids: HashSet<String> = HashSet::new();
        let mut report = MemoryVaultSyncReport {
            scopes_synced: 1,
            ..Default::default()
        };

        {
            let mut conn = self.conn.lock().expect("memory sqlite mutex poisoned");
            let tx = conn
                .transaction()
                .map_err(|e| DomainError::Storage(format!("begin sync_scope_markdown tx: {e}")))?;

            for item in parsed_items {
                let kind_str = item.kind.as_str().to_owned();
                let tier_str = item.tier.as_str().to_owned();
                let tags = normalize_memory_tags(&item.tags);
                let tags_json = serde_json::to_string(&tags).unwrap_or_else(|_| "[]".to_owned());
                let tokens = fts_tokens_for_record(&item.content, &tags);

                if let Some(existing_rec) =
                    item.id.as_deref().and_then(|id| existing_by_id.remove(id))
                {
                    seen_ids.insert(existing_rec.id.clone());
                    let content_or_tags_changed =
                        existing_rec.content != item.content || existing_rec.tags != tags;
                    let meta_changed = existing_rec.kind != kind_str
                        || existing_rec.tier != tier_str
                        || existing_rec.pinned != item.pinned;
                    if !content_or_tags_changed && !meta_changed {
                        report.unchanged += 1;
                        continue;
                    }
                    tx.execute(
                        "UPDATE memory_records
                         SET kind = ?2, tier = ?3, content = ?4, pinned = ?5, tags_json = ?6, updated_at = ?7
                         WHERE id = ?1",
                        params![
                            existing_rec.id,
                            kind_str,
                            tier_str,
                            item.content,
                            i64::from(item.pinned),
                            tags_json,
                            now_iso
                        ],
                    )
                    .map_err(|e| DomainError::Storage(format!("update synced memory: {e}")))?;
                    tx.execute(
                        "DELETE FROM memory_records_fts WHERE id = ?1",
                        params![existing_rec.id],
                    )
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                    if !tokens.is_empty() {
                        tx.execute(
                            "INSERT INTO memory_records_fts (id, scope, kind, tier, content_tokens)
                             VALUES (?1, ?2, ?3, ?4, ?5)",
                            params![existing_rec.id, scope_key, kind_str, tier_str, tokens],
                        )
                        .map_err(|e| DomainError::Storage(e.to_string()))?;
                    }
                    if content_or_tags_changed {
                        tx.execute(
                            "DELETE FROM memory_vectors WHERE record_id = ?1",
                            params![existing_rec.id],
                        )
                        .map_err(|e| DomainError::Storage(e.to_string()))?;
                        report.changed_ids.push(existing_rec.id.clone());
                    }
                    report.updated += 1;
                } else {
                    let new_id = item
                        .id
                        .filter(|id| !id.trim().is_empty() && !seen_ids.contains(id))
                        .unwrap_or_else(|| format!("mem_{}", Uuid::new_v4().simple()));
                    seen_ids.insert(new_id.clone());
                    let rec = MemoryRecord {
                        id: new_id.clone(),
                        scope: scope_key.clone(),
                        kind: kind_str,
                        tier: tier_str,
                        status: "active".to_owned(),
                        content: item.content,
                        created_at: now,
                        updated_at: now,
                        pinned: item.pinned,
                        superseded_by: None,
                        hit_count: 0,
                        last_accessed_at: None,
                        origin: item.origin,
                        confidence: 0.90,
                        tags,
                    };
                    // Use INSERT OR REPLACE in case an archived/historical ID is restored by user.
                    tx.execute("DELETE FROM memory_records WHERE id = ?1", params![rec.id])
                        .map_err(|e| DomainError::Storage(e.to_string()))?;
                    tx.execute(
                        "DELETE FROM memory_records_fts WHERE id = ?1",
                        params![rec.id],
                    )
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                    tx.execute(
                        "DELETE FROM memory_vectors WHERE record_id = ?1",
                        params![rec.id],
                    )
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                    Self::insert_record_on_conn(&tx, &rec)?;
                    report.changed_ids.push(new_id);
                    report.added += 1;
                }
            }

            // Any previously active records in this scope that were deleted from the Markdown
            // are cleanly marked forgotten and purged from FTS + vector index.
            for (removed_id, _) in existing_by_id {
                tx.execute(
                    "UPDATE memory_records SET status = 'forgotten', updated_at = ?2 WHERE id = ?1",
                    params![removed_id, now_iso],
                )
                .map_err(|e| DomainError::Storage(e.to_string()))?;
                tx.execute(
                    "DELETE FROM memory_records_fts WHERE id = ?1",
                    params![removed_id],
                )
                .map_err(|e| DomainError::Storage(e.to_string()))?;
                tx.execute(
                    "DELETE FROM memory_vectors WHERE record_id = ?1",
                    params![removed_id],
                )
                .map_err(|e| DomainError::Storage(e.to_string()))?;
                report.removed += 1;
            }

            tx.commit()
                .map_err(|e| DomainError::Storage(format!("commit sync_scope_markdown tx: {e}")))?;
            if report.added > 0 || report.updated > 0 || report.removed > 0 {
                self.vec_cache_invalidate_all();
            }
        }

        // Sync hot-memory legacy snapshot & canonicalize vault Markdown only when SQLite actually changed.
        if report.added > 0 || report.updated > 0 || report.removed > 0 {
            self.sync_hot_file_from_db(&scope)?;
            let _ = self.materialize_vault();
        }
        Ok(report)
    }

    /// Rebuild / reconcile SQLite memory index from every canonical scope `.md` file under `_ai/memory/`
    /// (`_ai/memory/user.md`, `_ai/memory/agents/*.md`, `_ai/memory/projects/*.md`).
    pub fn rebuild_index_from_vault(&self) -> Result<MemoryVaultSyncReport, DomainError> {
        let vault_root = self.paths.vault_dir();
        let files = list_existing_vault_files(&self.paths)?;
        let mut total = MemoryVaultSyncReport::default();
        for f in files {
            if f.category != "scope" {
                continue;
            }
            let abs = vault_root.join(&f.path);
            if !abs.is_file() {
                continue;
            }
            let md = std::fs::read_to_string(&abs)?;
            let sub = self.sync_scope_markdown(&f.path, &md)?;
            total.scopes_synced += sub.scopes_synced;
            total.added += sub.added;
            total.updated += sub.updated;
            total.unchanged += sub.unchanged;
            total.removed += sub.removed;
            total.changed_ids.extend(sub.changed_ids);
        }
        Ok(total)
    }

    fn sync_hot_file_from_db(&self, scope: &MemoryScope) -> Result<(), DomainError> {
        let _file_guard = self
            .hot_file_lock
            .lock()
            .expect("memory hot_file_lock poisoned");
        let path = scope.hot_file_path(&self.paths)?;
        let scope_key = scope.as_key();
        let all_records = self.list_records(Some(scope_key.as_str()), true, 2000)?;
        let refs: Vec<&MemoryRecord> = all_records.iter().collect();
        let md = render_scope_markdown(&scope_key, &refs, &Utc::now().to_rfc3339());
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        atomic_write_bytes(&path, md.as_bytes())?;
        Ok(())
    }

    fn mark_vault_dirty(&self) {
        self.vault_dirty.store(true, Ordering::Relaxed);
        let now_ms = Utc::now().timestamp_millis().max(0) as u64;
        let prev = self.last_vault_sync_ms.load(Ordering::Relaxed);
        if now_ms.saturating_sub(prev) >= 250
            && self
                .last_vault_sync_ms
                .compare_exchange(prev, now_ms, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            let _ = self.materialize_vault();
        }
    }
}

fn fts_tokens_for_record(content: &str, tags: &[String]) -> String {
    if tags.is_empty() {
        tokenize_for_fts(content)
    } else {
        let combined = format!("{content} {}", tags.join(" "));
        tokenize_for_fts(&combined)
    }
}

fn hot_line_char_len(rec: &MemoryRecord) -> usize {
    let tags_chars: usize = rec
        .tags
        .iter()
        .map(|t| t.chars().count().saturating_add(2))
        .sum();
    9 + rec.kind.chars().count() + rec.content.chars().count() + tags_chars + 1
}

fn token_jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let intersection = a.intersection(b).count();
    if intersection == 0 {
        return 0.0;
    }
    let union = a.len() + b.len() - intersection;
    (intersection as f32) / (union as f32)
}

fn extract_markdown_item_text(trimmed: &str) -> &str {
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
    {
        return rest.trim();
    }
    if let Some(dot_or_paren) = trimmed.find(". ").or_else(|| trimmed.find(") ")) {
        let prefix = &trimmed[..dot_or_paren];
        if !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_digit()) {
            return trimmed[dot_or_paren + 2..].trim();
        }
    }
    trimmed
}

fn row_to_memory(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryRecord> {
    let created_raw: String = row.get(6)?;
    let updated_raw: String = row.get(7)?;
    let pinned_raw: i64 = row.get(8)?;
    let superseded_by: Option<String> = row.get(9)?;
    let hit_count_raw: i64 = row.get(10)?;
    let last_accessed_raw: Option<String> = row.get(11)?;
    let origin: String = row.get(12)?;
    let confidence: f64 = row.get(13)?;
    let tags_raw: String = row.get(14).unwrap_or_else(|_| "[]".to_owned());
    let tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();
    let parse_dt = |s: String| {
        DateTime::parse_from_rfc3339(&s)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now())
    };
    let last_accessed_at = last_accessed_raw.and_then(|s| {
        DateTime::parse_from_rfc3339(&s)
            .ok()
            .map(|dt| dt.with_timezone(&Utc))
    });
    Ok(MemoryRecord {
        id: row.get(0)?,
        scope: row.get(1)?,
        kind: row.get(2)?,
        tier: row.get(3)?,
        status: row.get(4)?,
        content: row.get(5)?,
        created_at: parse_dt(created_raw),
        updated_at: parse_dt(updated_raw),
        pinned: pinned_raw != 0,
        superseded_by,
        hit_count: hit_count_raw.max(0) as u64,
        last_accessed_at,
        origin,
        confidence: confidence as f32,
        tags,
    })
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn writes_hot_markdown_and_recalls_both_hot_and_archived_records() {
        let dir = tempdir().unwrap();
        let store = MemoryStore::open_in_memory(DataPaths::from_data_dir(dir.path())).unwrap();

        let agent_scope = MemoryScope::parse("agent:intelligence-hub").unwrap();
        let domain_scope = MemoryScope::parse("domain:projects/mijia-hub").unwrap();
        assert_eq!(MemoryScope::parse("user").unwrap(), MemoryScope::User);
        assert_eq!(
            MemoryScope::parse("workspace:projects/mijia-hub").unwrap(),
            domain_scope
        );
        assert!(MemoryScope::parse("bogus").is_err());

        store
            .write_memory(
                &domain_scope,
                MemoryKind::Fact,
                "米家网关局域网探测使用 UDP 54321 端口",
                MemoryTier::Hot,
            )
            .unwrap();
        store
            .write_memory(
                &agent_scope,
                MemoryKind::Rule,
                "交付验证脚本前必须跑通真实命令并确认退出码为 0",
                MemoryTier::Archive,
            )
            .unwrap();

        let md = store.read_hot(&domain_scope).unwrap();
        assert!(md.contains("UDP 54321"));
        assert!(store.read_hot(&agent_scope).unwrap().is_empty());

        let hits = store.recall("54321 网关", None, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].scope, "domain:projects/mijia-hub");

        let archived_hits = store
            .recall(
                "验证脚本 退出码",
                Some(&["agent:intelligence-hub".to_owned()]),
                10,
            )
            .unwrap();
        assert_eq!(archived_hits.len(), 1);
        assert_eq!(archived_hits[0].tier, "archive");
    }

    #[test]
    fn memory_handles_concurrent_hot_writes_dedup_nonbullet_reindex_and_status_lifecycle() {
        let dir = tempdir().unwrap();
        let store = MemoryStore::open(DataPaths::from_data_dir(dir.path())).unwrap();
        let scope = MemoryScope::parse("agent:intelligence-hub").unwrap();

        // 1. Concurrent Hot writes across threads do not lose any line.
        std::thread::scope(|s| {
            for t in 0..4 {
                let st = store.clone();
                let sc = scope.clone();
                s.spawn(move || {
                    for i in 0..5 {
                        st.write_memory(
                            &sc,
                            MemoryKind::Fact,
                            &format!("concurrent fact t{t}-n{i}"),
                            MemoryTier::Hot,
                        )
                        .unwrap();
                    }
                });
            }
        });
        let md = store.read_hot(&scope).unwrap();
        for t in 0..4 {
            for i in 0..5 {
                assert!(md.contains(&format!("concurrent fact t{t}-n{i}")));
            }
        }

        // 2. Duplicate Hot & Archive writes return existing record without SQLite row duplication.
        let r1 = store
            .write_memory(
                &scope,
                MemoryKind::Fact,
                "unique hot rule alpha",
                MemoryTier::Hot,
            )
            .unwrap();
        let r2 = store
            .write_memory(
                &scope,
                MemoryKind::Fact,
                "unique hot rule alpha",
                MemoryTier::Hot,
            )
            .unwrap();
        assert_eq!(r1.id, r2.id);

        let a1 = store
            .write_memory(
                &scope,
                MemoryKind::Rule,
                "unique archive rule beta",
                MemoryTier::Archive,
            )
            .unwrap();
        let a2 = store
            .write_memory(
                &scope,
                MemoryKind::Rule,
                "UNIQUE ARCHIVE RULE BETA",
                MemoryTier::Archive,
            )
            .unwrap();
        assert_eq!(a1.id, a2.id);

        // 3. Reindex indexes numbered lists & plain text paragraphs while skipping code blocks.
        let custom_md = concat!(
            "# Memory\n",
            "## Rules & Lessons\n",
            "1. Numbered deployment invariant gamma\n",
            "Plain paragraph invariant delta\n",
            "```rust\n",
            "let ignore_code_omega = 42;\n",
            "```\n"
        );
        store.replace_hot_markdown(&scope, custom_md).unwrap();
        assert!(!store.recall("gamma", None, 10).unwrap().is_empty());
        assert!(!store.recall("delta", None, 10).unwrap().is_empty());
        assert!(store
            .recall("ignore_code_omega", None, 10)
            .unwrap()
            .is_empty());

        // 4. Lifecycle status transitions sync BOTH hot markdown & FTS5 visibility.
        let hot_rule = store
            .write_memory(
                &scope,
                MemoryKind::Rule,
                "hot lifecycle synchronized item zeta",
                MemoryTier::Hot,
            )
            .unwrap();
        assert!(store.read_hot(&scope).unwrap().contains("zeta"));
        assert!(store.set_record_status(&hot_rule.id, "obsolete").unwrap());
        assert!(!store.read_hot(&scope).unwrap().contains("zeta"));
        assert!(store.recall("zeta", None, 10).unwrap().is_empty());
        assert!(store.set_record_status(&hot_rule.id, "active").unwrap());
        assert!(store.read_hot(&scope).unwrap().contains("zeta"));
        assert_eq!(store.recall("zeta", None, 10).unwrap().len(), 1);

        assert!(store.set_record_status(&a1.id, "obsolete").unwrap());
        assert!(store.recall("beta", None, 10).unwrap().is_empty());
        assert!(!store
            .list_recent(None, 50)
            .unwrap()
            .iter()
            .any(|r| r.id == a1.id));
        assert!(store.set_record_status(&a1.id, "active").unwrap());
        assert_eq!(store.recall("beta", None, 10).unwrap().len(), 1);
    }

    #[test]
    fn supersede_forget_pin_and_archived_hints_behave_deterministically() {
        let dir = tempdir().unwrap();
        let store = MemoryStore::open(DataPaths::from_data_dir(dir.path())).unwrap();
        let scope = MemoryScope::parse("domain:payments").unwrap();

        // 1. Write v1 hot memory, then supersede with v2 -> hot `.md` removes v1 and keeps v2 cleanly.
        let (v1, act1, sup1) = store
            .write_memory_with_options(
                &scope,
                MemoryKind::Fact,
                "payments 网关监听 3000 端口",
                MemoryTier::Hot,
                MemoryWriteOptions {
                    pinned: Some(true),
                    supersede_id: None,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(act1, "ADD");
        assert!(sup1.is_none());
        assert!(v1.pinned);

        let (v2, act2, sup2) = store
            .write_memory_with_options(
                &scope,
                MemoryKind::Fact,
                "payments 网关迁移到 8443 端口",
                MemoryTier::Hot,
                MemoryWriteOptions {
                    pinned: None, // inherits pinned=true from v1!
                    supersede_id: Some(v1.id.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(act2, "SUPERSEDE");
        assert_eq!(sup2.as_deref(), Some(v1.id.as_str()));
        assert!(v2.pinned);

        let md_after_sup = store.read_hot(&scope).unwrap();
        assert!(
            !md_after_sup.contains("3000"),
            "old fact leaked in hot md: {md_after_sup}"
        );
        assert!(md_after_sup.contains("8443"));

        // Default recall returns only active v2; `include_historical` exposes superseded v1 too!
        let active_hits = store.recall("payments 网关 端口", None, 10).unwrap();
        assert_eq!(active_hits.len(), 1);
        assert_eq!(active_hits[0].id, v2.id);

        let hist_hits = store
            .recall_with_options("payments 网关 端口", None, true, 10)
            .unwrap();
        assert_eq!(hist_hits.len(), 2);
        let old_rec = hist_hits.iter().find(|r| r.id == v1.id).unwrap();
        assert_eq!(old_rec.status, "obsolete");
        assert_eq!(old_rec.superseded_by.as_deref(), Some(v2.id.as_str()));

        // 2. Forget rejects unauthorized scope, removes from hot `.md` and SQLite/FTS5 when allowed.
        let denied = store.forget_memory(&v2.id, Some(&["user".to_owned()]));
        assert!(denied.is_err());
        assert!(store.read_hot(&scope).unwrap().contains("8443"));

        let forgotten = store
            .forget_memory(&v2.id, Some(&["domain:payments".to_owned()]))
            .unwrap()
            .unwrap();
        assert_eq!(forgotten.status, "obsolete");
        assert!(!store.read_hot(&scope).unwrap().contains("8443"));
        assert!(store.recall("8443", None, 10).unwrap().is_empty());

        // 3. Pinned items rank ahead of unpinned; `recall_archived_hints` ignores hot & returns archive only.
        let _unpinned = store
            .write_memory_with_options(
                &scope,
                MemoryKind::Rule,
                "archive_rank_token 一般归档规则",
                MemoryTier::Archive,
                MemoryWriteOptions {
                    pinned: Some(false),
                    supersede_id: None,
                    ..Default::default()
                },
            )
            .unwrap();
        let pinned_arch = store
            .write_memory_with_options(
                &scope,
                MemoryKind::Rule,
                "archive_rank_token 核心置顶规则",
                MemoryTier::Archive,
                MemoryWriteOptions {
                    pinned: Some(true),
                    supersede_id: None,
                    ..Default::default()
                },
            )
            .unwrap()
            .0;
        let _hot_same = store
            .write_memory(
                &scope,
                MemoryKind::Rule,
                "archive_rank_token 热记忆条目",
                MemoryTier::Hot,
            )
            .unwrap();

        let arch_hints = store
            .recall_archived_hints(
                "archive_rank_token",
                Some(&["domain:payments".to_owned()]),
                5,
            )
            .unwrap();
        assert_eq!(arch_hints.len(), 2);
        assert_eq!(arch_hints[0].id, pinned_arch.id);
        assert!(arch_hints.iter().all(|r| r.tier == "archive"));
        assert!(store
            .recall_archived_hints("   ", Some(&["domain:payments".to_owned()]), 5)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn auto_demotion_preserves_pinned_and_keeps_demoted_entries_searchable_in_archive() {
        let dir = tempdir().unwrap();
        let store = MemoryStore::open(DataPaths::from_data_dir(dir.path())).unwrap();
        let scope = MemoryScope::parse("domain:billing").unwrap();

        let (pinned_item, _, _) = store
            .write_memory_with_options(
                &scope,
                MemoryKind::Rule,
                "demote_test_marker 核心置顶规范永不降冷",
                MemoryTier::Hot,
                MemoryWriteOptions {
                    pinned: Some(true),
                    origin: Some("manual".into()),
                    confidence: Some(1.0),
                    ..Default::default()
                },
            )
            .unwrap();

        let hot_liked = store
            .write_memory(
                &scope,
                MemoryKind::Fact,
                "demote_test_marker 高频热点配置端口 9001",
                MemoryTier::Hot,
            )
            .unwrap();
        // Bump hit_count for `hot_liked` so older zero-hit items get evicted first.
        store
            .touch_recall_hits(&[hot_liked.id.clone(), hot_liked.id.clone()])
            .unwrap();

        let mut cold_candidates = Vec::new();
        for i in 0..4 {
            let rec = store
                .write_memory(
                    &scope,
                    MemoryKind::Fact,
                    &format!("demote_test_marker 普通热点条目 candidate_{i}"),
                    MemoryTier::Hot,
                )
                .unwrap();
            cold_candidates.push(rec);
        }

        let tight_budget = MemoryHotBudget {
            max_hot_items_per_scope: 3,
            max_hot_chars_per_scope: 10_000,
            stale_demote_days: 30,
        };
        let demoted = store
            .demote_scope_hot_overflow(&scope, &tight_budget, None)
            .unwrap();
        assert_eq!(demoted, 3, "6 active hot -> 3 after budget=3");

        let md = store.read_hot(&scope).unwrap();
        assert!(
            md.contains(&pinned_item.content),
            "pinned record must never leave hot md"
        );
        assert!(
            md.contains(&hot_liked.content),
            "high-hit record should remain hot"
        );
        assert!(
            !md.contains("candidate_0"),
            "lowest-hit oldest unpinned candidate should move out of hot md: {md}"
        );

        // Demoted item must remain immediately searchable via archived hints!
        let arch_hits = store
            .recall_archived_hints("candidate_0", Some(&["domain:billing".to_owned()]), 5)
            .unwrap();
        assert_eq!(arch_hits.len(), 1);
        assert_eq!(arch_hits[0].tier, "archive");
        assert_eq!(arch_hits[0].id, cold_candidates[0].id);

        let stats = store.stats().unwrap();
        assert_eq!(stats.active_hot, 3);
        assert_eq!(stats.active_archive, 3);
        assert_eq!(stats.pinned, 1);
    }

    #[test]
    fn pre_write_similarity_hints_and_hit_count_cognitive_ranking() {
        let dir = tempdir().unwrap();
        let store = MemoryStore::open(DataPaths::from_data_dir(dir.path())).unwrap();
        let scope = MemoryScope::parse("domain:gateway").unwrap();

        let old_port = store
            .write_memory(
                &scope,
                MemoryKind::Fact,
                "gateway HTTP service listens on port 3000 in staging",
                MemoryTier::Hot,
            )
            .unwrap();

        let hints = store
            .find_similar_active(
                &scope,
                "gateway HTTP service now listens on port 8080 in staging",
                None,
                None,
                3,
            )
            .unwrap();
        assert!(
            !hints.is_empty(),
            "expected similarity hint on overlapping port fact"
        );
        assert_eq!(hints[0].id, old_port.id);
        assert!(hints[0].similarity >= 0.35);

        // Recall increments hit_count and updates last_accessed_at.
        let hits = store
            .recall("gateway staging", Some(&["domain:gateway".to_owned()]), 5)
            .unwrap();
        assert_eq!(hits.len(), 1);
        let refreshed = store.get_record(&old_port.id).unwrap().unwrap();
        assert_eq!(refreshed.hit_count, 1);
        assert!(refreshed.last_accessed_at.is_some());
    }

    #[test]
    fn hybrid_rrf_recalls_semantically_similar_memory_with_zero_lexical_overlap() {
        let dir = tempdir().unwrap();
        let store = MemoryStore::open(DataPaths::from_data_dir(dir.path())).unwrap();
        let scope = MemoryScope::parse("domain:storage").unwrap();

        // Zero lexical overlap between stored content and later query.
        let sem_target = store
            .write_memory(
                &scope,
                MemoryKind::Fact,
                "pg_bouncer pool ceiling sits at forty connections",
                MemoryTier::Archive,
            )
            .unwrap();
        let _unrelated = store
            .write_memory(
                &scope,
                MemoryKind::Fact,
                "frontend webpack chunks split vendor modules",
                MemoryTier::Archive,
            )
            .unwrap();

        let model_a = "mock::bge-m3";
        store
            .upsert_vector(&sem_target.id, model_a, &[0.0, 1.0, 0.0])
            .unwrap();
        store
            .upsert_vector(&_unrelated.id, model_a, &[1.0, 0.0, 0.0])
            .unwrap();

        // Query has NO shared keywords with `sem_target`, but matching dense embedding vector!
        let query_vec = [0.0_f32, 0.99, 0.14];
        let hits = store
            .recall_hybrid(
                "数据库的并发上限设置是多少",
                Some((model_a, &query_vec)),
                Some(&["domain:storage".to_owned()]),
                false,
                5,
            )
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, sem_target.id);

        let arch_hints = store
            .recall_archived_hints_hybrid(
                "数据库的并发上限设置是多少",
                Some((model_a, &query_vec)),
                Some(&["domain:storage".to_owned()]),
                3,
            )
            .unwrap();
        assert_eq!(arch_hints.len(), 1);
        assert_eq!(arch_hints[0].id, sem_target.id);

        // Mismatched dimension or model_key never mixes across models.
        let mismatched = store
            .recall_archived_hints_hybrid(
                "完全不相关查询词",
                Some(("other-model", &query_vec)),
                Some(&["domain:storage".to_owned()]),
                3,
            )
            .unwrap();
        assert!(mismatched.is_empty());

        let dim_mismatch = store
            .recall_archived_hints_hybrid(
                "完全不相关查询词",
                Some((model_a, &[0.0_f32, 1.0])),
                Some(&["domain:storage".to_owned()]),
                3,
            )
            .unwrap();
        assert!(dim_mismatch.is_empty());

        // `run_maintenance` removes orphan vectors and checkpoints WAL cleanly.
        assert!(store.forget_memory(&sem_target.id, None).unwrap().is_some());
        let maint = store.run_maintenance(&MemoryHotBudget::default()).unwrap();
        assert!(maint.wal_checkpointed);
        assert_eq!(
            maint.orphan_vectors_removed, 0,
            "forget_memory already purged vector row"
        );
    }

    #[test]
    fn memory_markdown_vault_bidirectional_ssot_and_tags_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryStore::open(DataPaths::from_data_dir(dir.path())).unwrap();
        let scope = MemoryScope::Domain("astmora".into());

        let old = store
            .write_memory(
                &scope,
                MemoryKind::Fact,
                "gateway listens on 8080",
                MemoryTier::Hot,
            )
            .unwrap();
        let (new_rec, action, sup) = store
            .write_memory_with_options(
                &scope,
                MemoryKind::Fact,
                "gateway migrated to 8000",
                MemoryTier::Hot,
                MemoryWriteOptions {
                    supersede_id: Some(old.id.clone()),
                    pinned: Some(true),
                    origin: Some("manual".into()),
                    tags: Some(vec!["#发布".into(), "网络".into()]),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(action, "SUPERSEDE");
        assert_eq!(sup.as_deref(), Some(old.id.as_str()));
        assert_eq!(new_rec.tags, vec!["发布", "网络"]);
        assert!(
            !dir.path().join("memory-journal.jsonl").exists(),
            "jsonl must not be created"
        );

        let files = store.list_vault_files().unwrap();
        assert!(files.iter().any(|f| f.path == "_ai/memory/INDEX.md"));
        assert!(files
            .iter()
            .any(|f| f.path == "_ai/memory/projects/astmora.md"));
        assert!(store
            .read_vault_markdown("_ai/memory/INDEX.md")
            .unwrap()
            .contains("Memory Vault"));
        assert!(
            store.read_vault_markdown("memory/INDEX.md").is_err(),
            "legacy non-_ai path must be rejected"
        );

        let scope_md = store
            .read_vault_markdown("_ai/memory/projects/astmora.md")
            .unwrap();
        assert!(scope_md.contains("gateway migrated to 8000"));
        assert!(scope_md.contains("#发布 #网络"));

        // Edit the Markdown directly: modify existing line + add a hand-written rule with tags.
        let edited = format!(
            "{}\n## 🔥 热记忆（Hot · 常驻上下文）\n\n- **[rule]** 发布前必须做健康检查 #发布 #ops\n",
            scope_md.replace("gateway migrated to 8000", "gateway runs on 8000 with TLS")
        );
        let sync_rep = store
            .sync_scope_markdown("_ai/memory/projects/astmora.md", &edited)
            .unwrap();
        assert_eq!(sync_rep.updated, 1);
        assert_eq!(sync_rep.added, 1);
        assert_eq!(sync_rep.changed_ids.len(), 2);

        let scope_key = scope.as_key();
        let active = store
            .list_records(Some(scope_key.as_str()), false, 20)
            .unwrap();
        assert_eq!(active.len(), 2);
        assert!(active
            .iter()
            .any(|r| r.content == "gateway runs on 8000 with TLS" && r.pinned));
        assert!(active.iter().any(|r| r.content == "发布前必须做健康检查"
            && r.kind == "rule"
            && r.tags.contains(&"ops".to_owned())));

        let tag_counts = store.list_tag_counts().unwrap();
        assert!(tag_counts.iter().any(|(t, c)| t == "发布" && *c == 2));
    }

    #[test]
    fn sync_scope_markdown_noop_does_not_rewrite_disk() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path());
        let store = MemoryStore::open(paths.clone()).unwrap();
        let scope = MemoryScope::Domain("watcher-noop".into());

        store
            .write_memory(
                &scope,
                MemoryKind::Fact,
                "stable watcher entry alpha",
                MemoryTier::Hot,
            )
            .unwrap();
        store.materialize_vault().unwrap();

        let abs_path = paths
            .vault_dir()
            .join("_ai/memory/projects/watcher-noop.md");
        let raw = std::fs::read_to_string(&abs_path).unwrap();
        let mut sentinel = String::new();
        for line in raw.lines() {
            if line.starts_with("updated_at:") {
                sentinel.push_str("updated_at: 2020-01-01T00:00:00Z\n");
            } else {
                sentinel.push_str(line);
                sentinel.push('\n');
            }
        }
        std::fs::write(&abs_path, &sentinel).unwrap();

        let rep = store
            .sync_scope_markdown("_ai/memory/projects/watcher-noop.md", &sentinel)
            .unwrap();
        assert_eq!(rep.added, 0);
        assert_eq!(rep.updated, 0);
        assert_eq!(rep.removed, 0);

        let after = std::fs::read_to_string(&abs_path).unwrap();
        assert!(
            after.contains("updated_at: 2020-01-01T00:00:00Z"),
            "clean no-op sync must not rewrite vault markdown on disk"
        );
    }

    #[test]
    fn hot_demotion_ignores_archive_bloat_and_keeps_frequent_hot_items() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryStore::open(DataPaths::from_data_dir(dir.path())).unwrap();
        let scope = MemoryScope::Domain("demote-bloat".into());

        for i in 0..10 {
            store
                .write_memory_with_options(
                    &scope,
                    MemoryKind::Rule,
                    &format!("pinned_rule_{i}: keep release invariants clean"),
                    MemoryTier::Hot,
                    MemoryWriteOptions {
                        pinned: Some(true),
                        origin: Some("manual".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        let mut freq_ids = Vec::new();
        for i in 0..25 {
            let rec = store
                .write_memory(
                    &scope,
                    MemoryKind::Fact,
                    &format!("frequent_hot_{i}: core cluster invariant"),
                    MemoryTier::Hot,
                )
                .unwrap();
            freq_ids.push(rec.id);
        }
        store.touch_recall_hits(&freq_ids).unwrap();
        store.touch_recall_hits(&freq_ids).unwrap();

        for i in 0..80 {
            store
                .write_memory(
                    &scope,
                    MemoryKind::Fact,
                    &format!("ordinary_hot_{i}: disposable detail"),
                    MemoryTier::Hot,
                )
                .unwrap();
        }
        let padding = "archive_bloat_".repeat(18);
        for i in 0..150 {
            store
                .write_memory(
                    &scope,
                    MemoryKind::Fact,
                    &format!("archive_item_{i}: {padding}"),
                    MemoryTier::Archive,
                )
                .unwrap();
        }

        let budget = MemoryHotBudget {
            max_hot_items_per_scope: 40,
            max_hot_chars_per_scope: 10_000,
            stale_demote_days: 30,
        };
        store
            .demote_scope_hot_overflow(&scope, &budget, None)
            .unwrap();

        let stats = store.stats().unwrap();
        assert_eq!(
            stats.active_hot, 40,
            "hot items must remain filled to 40 despite archive bloat"
        );
        let md = store.read_hot(&scope).unwrap();
        for i in 0..10 {
            assert!(
                md.contains(&format!("pinned_rule_{i}:")),
                "missing pinned_{i}"
            );
        }
        for i in 0..25 {
            assert!(
                md.contains(&format!("frequent_hot_{i}:")),
                "missing frequent_{i}"
            );
        }
    }

    #[test]
    fn fts_preserves_tags_across_demote_and_status_restore() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryStore::open(DataPaths::from_data_dir(dir.path())).unwrap();
        let scope = MemoryScope::Domain("fts-tags".into());

        let tagged = store
            .write_memory_with_options(
                &scope,
                MemoryKind::Fact,
                "gateway binds internal socket",
                MemoryTier::Hot,
                MemoryWriteOptions {
                    tags: Some(vec!["sockettagalpha".into()]),
                    ..Default::default()
                },
            )
            .unwrap()
            .0;
        assert_eq!(store.recall("sockettagalpha", None, 5).unwrap().len(), 1);

        let newer = store
            .write_memory(
                &scope,
                MemoryKind::Rule,
                "keep newest hot item",
                MemoryTier::Hot,
            )
            .unwrap();
        let small_budget = MemoryHotBudget {
            max_hot_items_per_scope: 1,
            max_hot_chars_per_scope: 10_000,
            stale_demote_days: 30,
        };
        let demoted = store
            .demote_scope_hot_overflow(&scope, &small_budget, Some(&newer.id))
            .unwrap();
        assert_eq!(demoted, 1);

        let arch_hits = store
            .recall_archived_hints("sockettagalpha", Some(&[scope.as_key()]), 5)
            .unwrap();
        assert_eq!(
            arch_hits.len(),
            1,
            "demoted archive record must retain tag tokens in FTS"
        );

        assert!(store.set_record_status(&tagged.id, "obsolete").unwrap());
        assert!(store.recall("sockettagalpha", None, 5).unwrap().is_empty());

        assert!(store.set_record_status(&tagged.id, "active").unwrap());
        assert_eq!(
            store.recall("sockettagalpha", None, 5).unwrap().len(),
            1,
            "restored active record must retain tag tokens in FTS"
        );
    }

    #[test]
    fn noop_pin_upgrade_and_cross_tier_promote_sync_vault() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryStore::open(DataPaths::from_data_dir(dir.path())).unwrap();
        let scope = MemoryScope::Domain("pin-promote".into());

        store
            .write_memory(
                &scope,
                MemoryKind::Fact,
                "pin upgrade candidate",
                MemoryTier::Hot,
            )
            .unwrap();
        let before_md = store
            .read_vault_markdown("_ai/memory/projects/pin-promote.md")
            .unwrap();
        assert!(!before_md.contains("核心置顶"));

        let (rec, action, _) = store
            .write_memory_with_options(
                &scope,
                MemoryKind::Fact,
                "pin upgrade candidate",
                MemoryTier::Hot,
                MemoryWriteOptions {
                    pinned: Some(true),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(action, "NOOP");
        assert!(rec.pinned);
        let after_md = store
            .read_vault_markdown("_ai/memory/projects/pin-promote.md")
            .unwrap();
        assert!(
            after_md.contains("核心置顶"),
            "NOOP pin upgrade must sync vault markdown"
        );

        let arch = store
            .write_memory(
                &scope,
                MemoryKind::Fact,
                "archive promote candidate",
                MemoryTier::Archive,
            )
            .unwrap();
        assert_eq!(arch.tier, "archive");
        let (promoted, action2, _) = store
            .write_memory_with_options(
                &scope,
                MemoryKind::Fact,
                "archive promote candidate",
                MemoryTier::Hot,
                MemoryWriteOptions::default(),
            )
            .unwrap();
        assert_eq!(action2, "NOOP");
        assert_eq!(promoted.id, arch.id);
        assert_eq!(promoted.tier, "hot");
        assert!(store
            .read_hot(&scope)
            .unwrap()
            .contains("archive promote candidate"));
        let all = store
            .list_records(Some("domain:pin-promote"), false, 20)
            .unwrap();
        assert_eq!(
            all.iter()
                .filter(|r| r.content == "archive promote candidate")
                .count(),
            1
        );
    }

    #[test]
    fn stats_counts_forgotten_records() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryStore::open(DataPaths::from_data_dir(dir.path())).unwrap();
        let scope = MemoryScope::Domain("stats-forgotten".into());

        store
            .write_memory(
                &scope,
                MemoryKind::Fact,
                "keep this record",
                MemoryTier::Hot,
            )
            .unwrap();
        store
            .write_memory(
                &scope,
                MemoryKind::Fact,
                "delete this record",
                MemoryTier::Hot,
            )
            .unwrap();
        let md = store
            .read_vault_markdown("_ai/memory/projects/stats-forgotten.md")
            .unwrap();
        let edited: String = md
            .lines()
            .filter(|l| !l.contains("delete this record"))
            .map(|l| format!("{l}\n"))
            .collect();
        let rep = store
            .sync_scope_markdown("_ai/memory/projects/stats-forgotten.md", &edited)
            .unwrap();
        assert_eq!(rep.removed, 1);
        assert!(store.stats().unwrap().obsolete >= 1);
    }
}
