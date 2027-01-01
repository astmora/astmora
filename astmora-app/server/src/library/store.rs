use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use uuid::Uuid;

use astmora_core::{
    domain::{build_fts_and_query, build_fts_or_query, tokenize_for_fts},
    memory::{
        apply_rerank_scores, cosine_similarity_f32_le_bytes, parse_temporal_query,
        sqlite_data_version, MemoryReranker, MemoryStore, VectorSlab,
    },
    runtime::{
        KnowledgeHit, KnowledgeSearchRequest, KnowledgeSectionContent, KnowledgeSectionRequest,
        KnowledgeTreeRequest, MemoryScopeContext, PreTurnRecallRequest,
    },
};

use super::{
    embedding::{encode_vec_bytes, Embedder},
    kb_ingest::{
        build_toc_entries, collect_syncable_files, extract_entities_from_text,
        parse_hierarchical_document, summarize_l0,
    },
    schema::{
        normalize_memory_kind, normalize_origin_and_authority, normalize_scope,
        readable_scopes_for_context, EngineStats, EntityEdge, EntityNode, EpisodeIngestPayload,
        EpisodeRecord, KbCollection, KbDocument, KbGap, KbSection, KbTocEntry, LoopConflict,
        MemoryItem, MemoryRecallRequest, MemoryWriteRequest, MemoryWriteResult,
        RecalledMemoryItem,
        MemorySnapshot, UnifiedTagStat, MEMORY_ENGINE_SCHEMA_SQL,
    },
};

#[derive(Clone, Debug)]
struct KbVecMeta {
    doc_id: String,
    collection_id: String,
    col_scope: String,
    source_path: String,
}

#[derive(Clone, Debug)]
struct MemVecMeta {
    scope: String,
    active: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct MediaVecMeta {
    pub space: String,
    pub agent_visible: bool,
    pub trashed: bool,
}

struct CachedKbSlab {
    data_version: i64,
    slab: VectorSlab<KbVecMeta>,
}

struct CachedMemSlab {
    data_version: i64,
    slab: VectorSlab<MemVecMeta>,
}

struct CachedMediaSlab {
    data_version: i64,
    slab: VectorSlab<MediaVecMeta>,
}

#[derive(Default)]
struct MindVecCache {
    kb_slabs: HashMap<(String, usize), CachedKbSlab>,
    mem_slabs: HashMap<(String, usize), CachedMemSlab>,
    media_slabs: HashMap<(String, usize), CachedMediaSlab>,
}

/// 0-Token deterministic persistence, hybrid retrieval, bi-temporal reconciliation,
/// entity graph, and Memory <-> Knowledge Base loop store.
#[derive(Clone)]
pub struct MindStore {
    conn: Arc<Mutex<Connection>>,
    embedder: Embedder,
    reranker: Arc<RwLock<MemoryReranker>>,
    db_path: PathBuf,
    vec_cache: Arc<Mutex<MindVecCache>>,
    core_memory: Arc<RwLock<Option<MemoryStore>>>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct IngestDocOutcome {
    pub document: KbDocument,
    pub unchanged: bool,
    pub superseded_doc_id: Option<String>,
    pub conflicts_opened: usize,
    pub auto_superseded_memories: usize,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct PromoteOutcome {
    pub document: KbDocument,
    pub source_memory_ids: Vec<String>,
    pub folded_count: usize,
    pub pointer_memory_id: String,
}

impl MindStore {
    pub fn open(db_path: impl AsRef<Path>, embedder: Embedder) -> Result<Self, String> {
        let path = db_path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| format!("create data dir: {e}"))?;
            }
        }
        let conn = Connection::open(&path).map_err(|e| format!("open sqlite: {e}"))?;
        Self::init(conn, path, embedder)
    }

    pub fn open_in_memory(embedder: Embedder) -> Result<Self, String> {
        let conn =
            Connection::open_in_memory().map_err(|e| format!("open in-memory sqlite: {e}"))?;
        Self::init(conn, PathBuf::from(":memory:"), embedder)
    }

    fn init(conn: Connection, db_path: PathBuf, embedder: Embedder) -> Result<Self, String> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(|e| format!("pragma sqlite: {e}"))?;
        conn.execute_batch(MEMORY_ENGINE_SCHEMA_SQL)
            .map_err(|e| format!("init memory schema: {e}"))?;
        // Safe idempotent migrations for existing SQLite databases.
        for ddl in [
            "ALTER TABLE kb_documents ADD COLUMN tags_json TEXT NOT NULL DEFAULT '[]'",
            "ALTER TABLE kb_documents ADD COLUMN starred INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE kb_documents ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE kb_vectors ADD COLUMN model_key TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE mem_vectors ADD COLUMN model_key TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE media_vectors ADD COLUMN model_key TEXT NOT NULL DEFAULT ''",
        ] {
            if let Err(err) = conn.execute(ddl, []) {
                let msg = err.to_string().to_ascii_lowercase();
                if !msg.contains("duplicate column name") {
                    tracing::warn!(%err, ddl, "library sqlite migration warning");
                }
            }
        }
        let ver: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap_or(0);
        if ver < 1 {
            let _ = conn.pragma_update(None, "user_version", 1i64);
        }
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
            embedder,
            reranker: Arc::new(RwLock::new(MemoryReranker::from_env())),
            db_path,
            vec_cache: Arc::new(Mutex::new(MindVecCache::default())),
            core_memory: Arc::new(RwLock::new(None)),
        };
        // Ensure the built-in Distilled KB collection exists for the Memory -> KB forward loop.
        let _ = store.ensure_collection(
            "distilled-kb",
            "记忆沉淀知识库 (Distilled KB)",
            "由高可信、经工具实测或用户确认的记忆自动提纯整理而成的演化知识文档，带完整血缘溯源。",
            "user",
            "",
            false,
        );
        Ok(store)
    }

    pub fn attach_core_memory(&self, core_memory: MemoryStore) {
        if let Ok(mut guard) = self.core_memory.write() {
            *guard = Some(core_memory);
        }
    }

    pub fn set_reranker(&self, reranker: MemoryReranker) {
        if let Ok(mut guard) = self.reranker.write() {
            *guard = reranker;
        }
    }

    pub fn reranker(&self) -> MemoryReranker {
        self.reranker
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| MemoryReranker::disabled())
    }

    pub fn core_memory(&self) -> Option<MemoryStore> {
        self.core_memory.read().ok().and_then(|g| g.clone())
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn embedder(&self) -> &Embedder {
        &self.embedder
    }

    pub(crate) fn conn(&self) -> &Arc<Mutex<Connection>> {
        &self.conn
    }

    pub fn stats(&self) -> Result<EngineStats, String> {
        let mut st = {
            let conn = self.conn.lock().expect("mind sqlite poisoned");
            let count = |sql: &str| -> usize {
                conn.query_row(sql, [], |r| r.get::<_, i64>(0))
                    .unwrap_or(0)
                    .max(0) as usize
            };
            EngineStats {
                active_memories: count("SELECT COUNT(*) FROM mem_items WHERE valid_to IS NULL"),
                historical_memories: count("SELECT COUNT(*) FROM mem_items WHERE valid_to IS NOT NULL"),
                pinned_memories: count("SELECT COUNT(*) FROM mem_items WHERE valid_to IS NULL AND pinned = 1"),
                pending_episodes: count("SELECT COUNT(*) FROM mem_episodes WHERE status = 'pending'"),
                total_episodes: count("SELECT COUNT(*) FROM mem_episodes"),
                entity_count: count("SELECT COUNT(*) FROM entities"),
                active_edges: count("SELECT COUNT(*) FROM entity_edges WHERE valid_to IS NULL"),
                kb_collections: count("SELECT COUNT(*) FROM kb_collections"),
                kb_active_docs: count("SELECT COUNT(*) FROM kb_documents WHERE status = 'active'"),
                kb_distilled_docs: count(
                    "SELECT COUNT(*) FROM kb_documents WHERE status = 'active' AND authority = 'distilled'",
                ),
                kb_needs_review_docs: count("SELECT COUNT(*) FROM kb_documents WHERE status = 'needs_review'"),
                kb_sections: count("SELECT COUNT(*) FROM kb_sections"),
                open_conflicts: count("SELECT COUNT(*) FROM loop_conflicts WHERE status = 'open'"),
                open_gaps: count("SELECT COUNT(*) FROM kb_gaps WHERE status = 'open'"),
                media_inbox_count: count("SELECT COUNT(*) FROM media_assets WHERE triage_status = 'inbox'"),
                media_total_assets: count("SELECT COUNT(*) FROM media_assets WHERE triage_status != 'trashed'"),
                media_albums: count("SELECT COUNT(*) FROM media_albums"),
                media_libraries: count("SELECT COUNT(*) FROM media_libraries"),
            }
        };
        // Bridge real Core Memory counts when attached so mind reports & health reflect live truth.
        if let Some(core_mem) = self.core_memory() {
            if let Ok(cs) = core_mem.stats() {
                st.active_memories += cs.active_hot + cs.active_archive;
                st.historical_memories += cs.obsolete + cs.archived_status;
                st.pinned_memories += cs.pinned;
            }
        }
        Ok(st)
    }

    // ========================================================================
    // 1. EPISODES (Append-only timeline)
    // ========================================================================

    pub fn ingest_episode(&self, payload: &EpisodeIngestPayload) -> Result<EpisodeRecord, String> {
        let now = Utc::now().to_rfc3339();
        let id = format!("ep_{}", Uuid::new_v4().simple());
        let workspace = payload.workspace.clone().unwrap_or_default();
        let device_id = payload.device_id.clone().unwrap_or_default();
        let owned_json =
            serde_json::to_string(&payload.owned_projects).unwrap_or_else(|_| "[]".to_owned());
        let obs_json =
            serde_json::to_string(&payload.tool_observations).unwrap_or_else(|_| "[]".to_owned());
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        conn.execute(
            "INSERT INTO mem_episodes
             (id, agent_id, session_id, workspace, owned_projects_json, device_id, user_text, assistant_text, tool_obs_json, status, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'pending', ?10)",
            params![
                id,
                payload.agent_id,
                payload.session_id,
                workspace,
                owned_json,
                device_id,
                payload.user_text,
                payload.assistant_text,
                obs_json,
                now
            ],
        )
        .map_err(|e| format!("insert episode: {e}"))?;
        Ok(EpisodeRecord {
            id,
            agent_id: payload.agent_id.clone(),
            session_id: payload.session_id.clone(),
            workspace,
            owned_projects: payload.owned_projects.clone(),
            device_id,
            user_text: payload.user_text.clone(),
            assistant_text: payload.assistant_text.clone(),
            tool_observations: payload.tool_observations.clone(),
            status: "pending".to_owned(),
            created_at: now,
        })
    }

    pub fn list_episodes(
        &self,
        status: Option<&str>,
        limit: usize,
    ) -> Result<Vec<EpisodeRecord>, String> {
        let limit = limit.clamp(1, 100) as i64;
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        let (sql, bound): (String, Vec<rusqlite::types::Value>) = if let Some(st) = status {
            (
                "SELECT id, agent_id, session_id, workspace, owned_projects_json, device_id, user_text, assistant_text, tool_obs_json, status, created_at
                 FROM mem_episodes WHERE status = ?1 ORDER BY created_at ASC LIMIT ?2".to_owned(),
                vec![st.to_owned().into(), limit.into()],
            )
        } else {
            (
                "SELECT id, agent_id, session_id, workspace, owned_projects_json, device_id, user_text, assistant_text, tool_obs_json, status, created_at
                 FROM mem_episodes ORDER BY created_at DESC LIMIT ?1".to_owned(),
                vec![limit.into()],
            )
        };
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(bound), |r| {
                let owned_raw: String = r.get(4)?;
                let obs_raw: String = r.get(8)?;
                Ok(EpisodeRecord {
                    id: r.get(0)?,
                    agent_id: r.get(1)?,
                    session_id: r.get(2)?,
                    workspace: r.get(3)?,
                    owned_projects: serde_json::from_str(&owned_raw).unwrap_or_default(),
                    device_id: r.get(5)?,
                    user_text: r.get(6)?,
                    assistant_text: r.get(7)?,
                    tool_observations: serde_json::from_str(&obs_raw).unwrap_or_default(),
                    status: r.get(9)?,
                    created_at: r.get(10)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn mark_episode_status(&self, episode_id: &str, status: &str) -> Result<(), String> {
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        conn.execute(
            "UPDATE mem_episodes SET status = ?1 WHERE id = ?2",
            params![status, episode_id],
        )
        .map_err(|e| format!("mark episode status: {e}"))?;
        Ok(())
    }

    // ========================================================================
    // 2. MEMORY CRUD + BI-TEMPORAL RECONCILER (ADD / MERGE / SUPERSEDE / NOOP)
    // ========================================================================

    /// Reconciled write implementing ADD / MERGE / SUPERSEDE / NOOP with bi-temporal tracking,
    /// entity graph linking, vector embedding, and snapshot auditing.
    pub async fn write_memory_reconciled(
        &self,
        req: &MemoryWriteRequest,
        source_episode_id: Option<&str>,
        actor: &str,
        explicit_supersede_id: Option<&str>,
    ) -> Result<MemoryWriteResult, String> {
        let clean = req.content.trim();
        if clean.is_empty() {
            return Err("memory content cannot be empty".to_owned());
        }
        let scope = normalize_scope(req.target_scope.as_deref(), &req.scope.agent_id);
        let kind = normalize_memory_kind(&req.kind);
        let (origin, authority) = normalize_origin_and_authority(&req.origin);
        let pinned = req.pinned.unwrap_or(false);
        let confidence: f32 = match origin {
            "tool_verified" => 0.96,
            "user_explicit" => 0.94,
            "observed" => 0.78,
            _ => 0.55,
        };
        let vec = self.embedder.embed(clean).await;
        let now = Utc::now().to_rfc3339();

        // 1. Check explicit supersede target or similarity against active items in same scope.
        let existing_in_scope = self.list_memories(Some(&scope), false, 200)?;
        let mut exact_dup: Option<MemoryItem> = None;
        let mut merge_candidate: Option<(MemoryItem, f32)> = None;
        let mut supersede_candidate: Option<MemoryItem> = None;

        if let Some(sup_id) = explicit_supersede_id {
            supersede_candidate = existing_in_scope.iter().find(|m| m.id == sup_id).cloned();
        }

        if supersede_candidate.is_none() {
            let conn = self.conn.lock().expect("mind sqlite poisoned");
            // Check exact text duplicates first in memory (zero SQLite round trips)
            for item in &existing_in_scope {
                if item.content.trim().eq_ignore_ascii_case(clean) {
                    exact_dup = Some(item.clone());
                    break;
                }
            }
            if exact_dup.is_none() && !vec.is_empty() {
                // Full-scope vector similarity scan via in-memory slab (zero N+1 queries, no 200-item blind spot).
                let scope_vec = [scope.clone()];
                let sim_hits = self
                    .search_mem_vec_slab_locked(&conn, &vec, Some(&scope_vec), false, 0.70, 24)
                    .unwrap_or_default();
                let by_id: HashMap<&str, &MemoryItem> = existing_in_scope
                    .iter()
                    .map(|m| (m.id.as_str(), m))
                    .collect();
                for (cand_id, sim) in sim_hits {
                    let owned_item;
                    let item = if let Some(found) = by_id.get(cand_id.as_str()) {
                        *found
                    } else if let Ok(Some(fetched)) = conn
                        .query_row(
                            "SELECT id, kind, scope, origin, authority, confidence, pinned, hit_count, valid_from, valid_to, superseded_by, evidence_quote, source_episode_id, l0_summary, content, folded_into_doc, created_at, updated_at, last_confirmed_at
                             FROM mem_items WHERE id = ?1",
                            params![cand_id],
                            row_to_mem_item,
                        )
                        .optional()
                    {
                        owned_item = fetched;
                        &owned_item
                    } else {
                        continue;
                    };
                    if sim >= 0.72
                        && item.kind == kind
                        && looks_like_factual_update(&item.content, clean)
                        && (authority >= item.authority
                            || origin == "user_explicit"
                            || origin == "tool_verified")
                    {
                        supersede_candidate = Some(item.clone());
                        break;
                    }
                    if sim >= 0.90
                        && item.kind == kind
                        && merge_candidate.as_ref().is_none_or(|(_, s)| sim > *s)
                    {
                        merge_candidate = Some((item.clone(), sim));
                    }
                }
            }
        }

        // NOOP: exact duplicate -> refresh confirmation timestamp & hit count.
        if let Some(dup) = exact_dup {
            let conn = self.conn.lock().expect("mind sqlite poisoned");
            let next_pinned = dup.pinned || pinned;
            let next_auth = dup.authority.max(authority);
            let next_conf = dup.confidence.max(confidence);
            conn.execute(
                "UPDATE mem_items SET last_confirmed_at = ?1, updated_at = ?1, pinned = ?2, authority = ?3, confidence = ?4 WHERE id = ?5",
                params![now, i64::from(next_pinned), next_auth, next_conf, dup.id],
            )
            .map_err(|e| format!("noop update mem: {e}"))?;
            return Ok(MemoryWriteResult {
                action: "NOOP".to_owned(),
                item_id: dup.id,
                scope: dup.scope,
                kind: dup.kind,
                content: dup.content,
                superseded_id: None,
            });
        }

        // MERGE: very high semantic overlap without contradiction -> enrich in place + snapshot.
        if supersede_candidate.is_none() {
            if let Some((target, _)) = merge_candidate {
                let merged_content = if target.content.contains(clean) {
                    target.content.clone()
                } else if clean.contains(&target.content) {
                    clean.to_owned()
                } else {
                    format!("{}；{}", target.content.trim_end_matches('。'), clean)
                };
                let merged_vec = self.embedder.embed(&merged_content).await;
                let before = json!(target);
                let l0 = summarize_l0(&merged_content, 160);
                let next_pinned = target.pinned || pinned;
                let next_auth = target.authority.max(authority);
                let next_conf = target.confidence.max(confidence);
                {
                    let conn = self.conn.lock().expect("mind sqlite poisoned");
                    conn.execute(
                        "UPDATE mem_items
                         SET content = ?1, l0_summary = ?2, pinned = ?3, authority = ?4, confidence = ?5, updated_at = ?6, last_confirmed_at = ?6
                         WHERE id = ?7",
                        params![
                            merged_content,
                            l0,
                            i64::from(next_pinned),
                            next_auth,
                            next_conf,
                            now,
                            target.id
                        ],
                    )
                    .map_err(|e| format!("merge mem: {e}"))?;
                    let model_key = self.embedder.model_key().to_owned();
                    Self::reindex_mem_fts_and_vec_locked(
                        &conn,
                        &target.id,
                        &target.scope,
                        &target.kind,
                        &merged_content,
                        &model_key,
                        &merged_vec,
                        &now,
                    )?;
                    Self::record_snapshot_locked(
                        &conn,
                        actor,
                        &format!("MERGE {}", target.id),
                        &before,
                        &json!({"id": target.id, "content": merged_content}),
                        &now,
                    )?;
                    self.vec_cache_upsert_mem(&model_key, &target.id, &target.scope, true, &merged_vec);
                }
                self.link_entities_for_source(
                    "memory",
                    &target.id,
                    &target.scope,
                    &merged_content,
                )?;
                let _ = self.recompile_core_block(&target.scope);
                return Ok(MemoryWriteResult {
                    action: "MERGE".to_owned(),
                    item_id: target.id,
                    scope: target.scope,
                    kind: target.kind,
                    content: merged_content,
                    superseded_id: None,
                });
            }
        }

        // ADD or SUPERSEDE
        let new_id = format!("mem_{}", Uuid::new_v4().simple());
        let l0 = summarize_l0(clean, 160);
        let superseded_id = supersede_candidate.as_ref().map(|m| m.id.clone());
        let action = if superseded_id.is_some() {
            "SUPERSEDE"
        } else {
            "ADD"
        };
        let next_pinned = pinned || supersede_candidate.as_ref().is_some_and(|m| m.pinned);

        {
            let mut conn = self.conn.lock().expect("mind sqlite poisoned");
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            if let Some(ref old) = supersede_candidate {
                tx.execute(
                    "UPDATE mem_items SET valid_to = ?1, superseded_by = ?2, updated_at = ?1 WHERE id = ?3",
                    params![now, new_id, old.id],
                )
                .map_err(|e| format!("supersede old mem: {e}"))?;
                // Cascade-mark any distilled KB doc derived from the superseded memory.
                Self::cascade_invalidate_kb_locked(&tx, &old.id, &now)?;
            }
            tx.execute(
                "INSERT INTO mem_items
                 (id, kind, scope, origin, authority, confidence, pinned, hit_count, valid_from, valid_to, superseded_by, evidence_quote, source_episode_id, l0_summary, content, folded_into_doc, created_at, updated_at, last_confirmed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, NULL, NULL, ?9, ?10, ?11, ?12, NULL, ?8, ?8, ?8)",
                params![
                    new_id,
                    kind,
                    scope,
                    origin,
                    authority,
                    confidence,
                    i64::from(next_pinned),
                    now,
                    req.evidence_quote,
                    source_episode_id,
                    l0,
                    clean,
                ],
            )
            .map_err(|e| format!("insert mem_item: {e}"))?;
            let model_key = self.embedder.model_key().to_owned();
            Self::reindex_mem_fts_and_vec_locked(&tx, &new_id, &scope, kind, clean, &model_key, &vec, &now)?;
            Self::record_snapshot_locked(
                &tx,
                actor,
                &format!("{action} {new_id}"),
                &json!({"superseded": supersede_candidate}),
                &json!({"id": new_id, "scope": scope, "kind": kind, "content": clean}),
                &now,
            )?;
            tx.commit().map_err(|e| e.to_string())?;
            if let Some(ref old) = supersede_candidate {
                self.vec_cache_mark_mem_inactive(&old.id);
            }
            self.vec_cache_upsert_mem(&model_key, &new_id, &scope, true, &vec);
        }

        self.link_entities_for_source("memory", &new_id, &scope, clean)?;
        let _ = self.recompile_core_block(&scope);

        Ok(MemoryWriteResult {
            action: action.to_owned(),
            item_id: new_id,
            scope,
            kind: kind.to_owned(),
            content: clean.to_owned(),
            superseded_id,
        })
    }

    pub fn list_memories(
        &self,
        scope: Option<&str>,
        include_historical: bool,
        limit: usize,
    ) -> Result<Vec<MemoryItem>, String> {
        let limit = limit.clamp(1, 500) as i64;
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        let mut sql = String::from(
            "SELECT id, kind, scope, origin, authority, confidence, pinned, hit_count, valid_from, valid_to, superseded_by, evidence_quote, source_episode_id, l0_summary, content, folded_into_doc, created_at, updated_at, last_confirmed_at
             FROM mem_items WHERE 1=1",
        );
        let mut bound: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(sc) = scope.map(str::trim).filter(|s| !s.is_empty()) {
            bound.push(sc.to_owned().into());
            sql.push_str(&format!(" AND scope = ?{}", bound.len()));
        }
        if !include_historical {
            sql.push_str(" AND valid_to IS NULL");
        }
        bound.push(limit.into());
        sql.push_str(&format!(
            " ORDER BY pinned DESC, updated_at DESC LIMIT ?{}",
            bound.len()
        ));
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(bound), row_to_mem_item)
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn get_memory(&self, id: &str) -> Result<Option<MemoryItem>, String> {
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        conn.query_row(
            "SELECT id, kind, scope, origin, authority, confidence, pinned, hit_count, valid_from, valid_to, superseded_by, evidence_quote, source_episode_id, l0_summary, content, folded_into_doc, created_at, updated_at, last_confirmed_at
             FROM mem_items WHERE id = ?1",
            params![id],
            row_to_mem_item,
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn set_memory_pinned(&self, id: &str, pinned: bool) -> Result<MemoryItem, String> {
        let now = Utc::now().to_rfc3339();
        let Some(before) = self.get_memory(id)? else {
            return Err(format!("memory not found: {id}"));
        };
        {
            let conn = self.conn.lock().expect("mind sqlite poisoned");
            conn.execute(
                "UPDATE mem_items SET pinned = ?1, updated_at = ?2 WHERE id = ?3",
                params![i64::from(pinned), now, id],
            )
            .map_err(|e| e.to_string())?;
        }
        let _ = self.recompile_core_block(&before.scope);
        self.get_memory(id)?
            .ok_or_else(|| format!("memory disappeared: {id}"))
    }

    /// Forget / invalidate a memory (bi-temporal expire + Cascade Invalidation on derived KB docs).
    pub fn forget_memory(&self, id: &str, actor: &str) -> Result<usize, String> {
        let now = Utc::now().to_rfc3339();
        let Some(before) = self.get_memory(id)? else {
            return Err(format!("memory not found: {id}"));
        };
        let invalidated_docs = {
            let mut conn = self.conn.lock().expect("mind sqlite poisoned");
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            tx.execute(
                "UPDATE mem_items SET valid_to = ?1, pinned = 0, updated_at = ?1 WHERE id = ?2",
                params![now, id],
            )
            .map_err(|e| e.to_string())?;
            tx.execute(
                "UPDATE entity_edges SET valid_to = ?1 WHERE source_type = 'memory' AND source_id = ?2 AND valid_to IS NULL",
                params![now, id],
            )
            .map_err(|e| e.to_string())?;
            let count = Self::cascade_invalidate_kb_locked(&tx, id, &now)?;
            Self::record_snapshot_locked(
                &tx,
                actor,
                &format!("FORGET {id}"),
                &json!(before),
                &json!({"id": id, "valid_to": now, "cascade_invalidated_kb_docs": count}),
                &now,
            )?;
            tx.commit().map_err(|e| e.to_string())?;
            self.vec_cache_mark_mem_inactive(id);
            count
        };
        let _ = self.recompile_core_block(&before.scope);
        Ok(invalidated_docs)
    }

    /// Promote a verified memory's scope (e.g. `agent:software-lead` -> `workspace:astmora` -> `user`).
    pub fn promote_memory_scope(
        &self,
        id: &str,
        target_scope: &str,
        actor: &str,
    ) -> Result<MemoryItem, String> {
        let now = Utc::now().to_rfc3339();
        let clean_scope = normalize_scope(Some(target_scope), "");
        let Some(before) = self.get_memory(id)? else {
            return Err(format!("memory not found: {id}"));
        };
        {
            let conn = self.conn.lock().expect("mind sqlite poisoned");
            conn.execute(
                "UPDATE mem_items SET scope = ?1, updated_at = ?2 WHERE id = ?3",
                params![clean_scope, now, id],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "UPDATE mem_items_fts SET scope = ?1 WHERE id = ?2",
                params![clean_scope, id],
            )
            .map_err(|e| e.to_string())?;
            Self::record_snapshot_locked(
                &conn,
                actor,
                &format!("PROMOTE_SCOPE {id} -> {clean_scope}"),
                &json!({"id": id, "scope": before.scope}),
                &json!({"id": id, "scope": clean_scope}),
                &now,
            )?;
            self.vec_cache_update_mem_scope(id, &clean_scope);
        }
        let _ = self.recompile_core_block(&before.scope);
        let _ = self.recompile_core_block(&clean_scope);
        self.get_memory(id)?
            .ok_or_else(|| format!("memory disappeared: {id}"))
    }

    pub fn list_snapshots(&self, limit: usize) -> Result<Vec<MemorySnapshot>, String> {
        let limit = limit.clamp(1, 100) as i64;
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, actor, op_summary, before_json, after_json, reverted, created_at
                 FROM mem_snapshots ORDER BY created_at DESC LIMIT ?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![limit], |r| {
                let b: String = r.get(3)?;
                let a: String = r.get(4)?;
                Ok(MemorySnapshot {
                    id: r.get(0)?,
                    actor: r.get(1)?,
                    op_summary: r.get(2)?,
                    before_json: serde_json::from_str(&b).unwrap_or(Value::Null),
                    after_json: serde_json::from_str(&a).unwrap_or(Value::Null),
                    reverted: r.get::<_, i64>(5)? != 0,
                    created_at: r.get(6)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    /// Undo a recorded memory snapshot (restores superseded/forgotten items or expires added items).
    pub fn undo_snapshot(&self, snapshot_id: &str) -> Result<Value, String> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        let row: Option<(String, String, String, i64)> = conn
            .query_row(
                "SELECT op_summary, before_json, after_json, reverted FROM mem_snapshots WHERE id = ?1",
                params![snapshot_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((op_summary, before_raw, after_raw, reverted)) = row else {
            return Err(format!("snapshot not found: {snapshot_id}"));
        };
        if reverted != 0 {
            return Ok(json!({"ok": true, "already_reverted": true, "snapshot_id": snapshot_id}));
        }
        let before: Value = serde_json::from_str(&before_raw).unwrap_or(Value::Null);
        let after: Value = serde_json::from_str(&after_raw).unwrap_or(Value::Null);

        if op_summary.starts_with("FORGET ") {
            if let Some(id) = before.get("id").and_then(Value::as_str) {
                let pinned = before
                    .get("pinned")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                conn.execute(
                    "UPDATE mem_items SET valid_to = NULL, pinned = ?1, updated_at = ?2 WHERE id = ?3",
                    params![i64::from(pinned), now, id],
                )
                .map_err(|e| e.to_string())?;
            }
        } else if op_summary.starts_with("SUPERSEDE ") {
            if let Some(new_id) = after.get("id").and_then(Value::as_str) {
                conn.execute(
                    "UPDATE mem_items SET valid_to = ?1, updated_at = ?1 WHERE id = ?2",
                    params![now, new_id],
                )
                .map_err(|e| e.to_string())?;
            }
            if let Some(old_id) = before
                .get("superseded")
                .and_then(|s| s.get("id"))
                .and_then(Value::as_str)
            {
                conn.execute(
                    "UPDATE mem_items SET valid_to = NULL, superseded_by = NULL, updated_at = ?1 WHERE id = ?2",
                    params![now, old_id],
                )
                .map_err(|e| e.to_string())?;
            }
        } else if op_summary.starts_with("ADD ") {
            if let Some(new_id) = after.get("id").and_then(Value::as_str) {
                conn.execute(
                    "UPDATE mem_items SET valid_to = ?1, updated_at = ?1 WHERE id = ?2",
                    params![now, new_id],
                )
                .map_err(|e| e.to_string())?;
            }
        } else if op_summary.starts_with("MERGE ") {
            if let (Some(id), Some(old_content)) = (
                before.get("id").and_then(Value::as_str),
                before.get("content").and_then(Value::as_str),
            ) {
                conn.execute(
                    "UPDATE mem_items SET content = ?1, updated_at = ?2 WHERE id = ?3",
                    params![old_content, now, id],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        conn.execute(
            "UPDATE mem_snapshots SET reverted = 1 WHERE id = ?1",
            params![snapshot_id],
        )
        .map_err(|e| e.to_string())?;
        self.vec_cache_invalidate_mem();
        Ok(
            json!({"ok": true, "reverted": true, "snapshot_id": snapshot_id, "op_summary": op_summary}),
        )
    }

    // ========================================================================
    // 3. HYBRID MEMORY RETRIEVAL (FTS5 BM25 + Cosine Vector + Entity Graph RRF)
    // ========================================================================

    pub async fn recall_memories(
        &self,
        req: &MemoryRecallRequest,
    ) -> Result<Vec<RecalledMemoryItem>, String> {
        let limit = req.limit.clamp(1, 30);
        let allowed_scopes: Option<Vec<String>> = if let Some(raw_sc) = req
            .requested_scope
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let normalized = normalize_scope(Some(raw_sc), &req.scope.agent_id);
            if !req.scope.is_hub && !req.scope.agent_id.trim().is_empty() {
                let readable = readable_scopes_for_context(&req.scope);
                if !readable.iter().any(|s| s == &normalized) {
                    return Err(format!(
                        "permission denied: agent '{}' cannot access memory scope '{normalized}'",
                        req.scope.agent_id
                    ));
                }
            }
            Some(vec![normalized])
        } else if req.scope.is_hub {
            None
        } else {
            Some(readable_scopes_for_context(&req.scope))
        };

        let query_vec = self.embedder.embed_query(&req.query).await;
        let query_entities: Vec<String> = extract_entities_from_text(&req.query)
            .into_iter()
            .map(|(n, _)| n.to_ascii_lowercase())
            .collect();
        let strict_fts = build_fts_and_query(&req.query);
        let or_fts = build_fts_or_query(&req.query);
        let query_terms = extract_coverage_terms(&req.query);
        let query_blank = req.query.trim().is_empty();
        let is_remote_embed = self.embedder.is_remote_enabled();
        let vec_min_cos: f32 = if is_remote_embed { 0.40 } else { 0.20 };
        let has_vec = !query_blank && !query_vec.is_empty();

        let ranked = {
            let conn = self.conn.lock().expect("mind sqlite poisoned");
            // Signal 1: Dual-tier FTS5 BM25 rank maps (keep strict AND separate from partial OR!)
            let mut strict_fts_rank: HashMap<String, usize> = HashMap::new();
            if let Some(ref fq) = strict_fts {
                let mut stmt = conn
                    .prepare(
                        "SELECT id FROM mem_items_fts WHERE mem_items_fts MATCH ?1 ORDER BY bm25(mem_items_fts) LIMIT 60",
                    )
                    .map_err(|e| e.to_string())?;
                if let Ok(rows) = stmt.query_map(params![fq], |r| r.get::<_, String>(0)) {
                    for (rank, id) in rows.flatten().enumerate() {
                        strict_fts_rank.insert(id, rank + 1);
                    }
                };
            }
            let mut or_fts_rank: HashMap<String, usize> = HashMap::new();
            if strict_fts_rank.len() < limit * 2 {
                if let Some(ref fq_or) = or_fts {
                    if strict_fts.as_deref() != Some(fq_or.as_str()) {
                        let mut stmt = conn
                            .prepare(
                                "SELECT id FROM mem_items_fts WHERE mem_items_fts MATCH ?1 ORDER BY bm25(mem_items_fts) LIMIT 60",
                            )
                            .map_err(|e| e.to_string())?;
                        if let Ok(rows) = stmt.query_map(params![fq_or], |r| r.get::<_, String>(0))
                        {
                            for (rank, id) in rows.flatten().enumerate() {
                                or_fts_rank.insert(id, rank + 1);
                            }
                        };
                    }
                }
            }

            // Signal 2: Entity Graph 1-hop memory IDs
            let mut graph_mem_ids: HashSet<String> = HashSet::new();
            if !query_entities.is_empty() {
                for ent in &query_entities {
                    let mut stmt = conn
                        .prepare(
                            "SELECT DISTINCT e.source_id
                             FROM entity_edges e
                             JOIN entities n ON (n.id = e.src_entity OR n.id = e.dst_entity)
                             WHERE n.norm_name = ?1 AND e.source_type = 'memory' AND e.valid_to IS NULL",
                        )
                        .map_err(|e| e.to_string())?;
                    if let Ok(rows) = stmt.query_map(params![ent], |r| r.get::<_, String>(0)) {
                        for id in rows.flatten() {
                            graph_mem_ids.insert(id);
                        }
                    };
                }
            }

            // Signal 3: Full-corpus in-memory contiguous vector slab search (ZERO LIMIT 400 truncation, ZERO N+1!)
            // Use slightly relaxed slab floor (vec_min_cos - 0.10) so borderline lexical+vector hybrids can be scored accurately.
            let slab_min = (vec_min_cos - 0.10).max(0.12);
            let vec_hits: Vec<(String, f32)> = if has_vec {
                self.search_mem_vec_slab_locked(
                    &conn,
                    &query_vec,
                    allowed_scopes.as_deref(),
                    req.include_historical,
                    slab_min,
                    (limit * 8).clamp(48, 120),
                )?
            } else {
                Vec::new()
            };
            let mut vec_rank: HashMap<String, (usize, f32)> = HashMap::with_capacity(vec_hits.len());
            for (idx, (id, sim)) in vec_hits.iter().enumerate() {
                vec_rank.insert(id.clone(), (idx + 1, *sim));
            }

            // Hydrate ONLY the matched candidate IDs (Vector ∪ Strict FTS ∪ OR FTS ∪ Graph), or pinned+recent if query is blank.
            let mut base_sql = String::from(
                "SELECT id, kind, scope, origin, authority, confidence, pinned, hit_count, valid_from, valid_to, superseded_by, evidence_quote, source_episode_id, l0_summary, content, folded_into_doc, created_at, updated_at, last_confirmed_at
                 FROM mem_items WHERE 1=1",
            );
            let mut base_bound: Vec<rusqlite::types::Value> = Vec::new();
            if !req.include_historical {
                base_sql.push_str(" AND valid_to IS NULL");
            }
            if let Some(ref scopes) = allowed_scopes {
                if !scopes.is_empty() {
                    let ph: Vec<String> = scopes
                        .iter()
                        .map(|s| {
                            base_bound.push(s.clone().into());
                            format!("?{}", base_bound.len())
                        })
                        .collect();
                    base_sql.push_str(&format!(" AND scope IN ({})", ph.join(", ")));
                }
            }

            let mut candidates: Vec<MemoryItem> = Vec::new();
            let mut seen_ids: HashSet<String> = HashSet::new();

            if query_blank {
                let blank_sql = format!(
                    "{base_sql} ORDER BY pinned DESC, updated_at DESC LIMIT {}",
                    (limit * 3).max(30)
                );
                let mut stmt = conn.prepare(&blank_sql).map_err(|e| e.to_string())?;
                let rows: Vec<MemoryItem> = stmt
                    .query_map(rusqlite::params_from_iter(base_bound), row_to_mem_item)
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                for item in rows {
                    if seen_ids.insert(item.id.clone()) {
                        candidates.push(item);
                    }
                }
            } else {
                let mut candidate_ids: Vec<String> = Vec::new();
                let mut added_id: HashSet<&str> = HashSet::new();
                for id in vec_hits
                    .iter()
                    .map(|(id, _)| id.as_str())
                    .chain(strict_fts_rank.keys().map(String::as_str))
                    .chain(or_fts_rank.keys().map(String::as_str))
                    .chain(graph_mem_ids.iter().map(String::as_str))
                {
                    if added_id.insert(id) {
                        candidate_ids.push(id.to_owned());
                    }
                    if candidate_ids.len() >= 250 {
                        break;
                    }
                }
                if !candidate_ids.is_empty() {
                    let mut prio_bound = base_bound.clone();
                    let ph: Vec<String> = candidate_ids
                        .iter()
                        .map(|id| {
                            prio_bound.push(id.clone().into());
                            format!("?{}", prio_bound.len())
                        })
                        .collect();
                    let prio_sql = format!("{base_sql} AND id IN ({})", ph.join(", "));
                    let mut stmt = conn.prepare(&prio_sql).map_err(|e| e.to_string())?;
                    let matched: Vec<MemoryItem> = stmt
                        .query_map(rusqlite::params_from_iter(prio_bound), row_to_mem_item)
                        .map_err(|e| e.to_string())?
                        .flatten()
                        .collect();
                    for item in matched {
                        if seen_ids.insert(item.id.clone()) {
                            candidates.push(item);
                        }
                    }
                }
            }

            // Calibrated Cognitive Multi-Factor RRF Fusion + Abstention Guard
            let now = Utc::now();
            let scope_prefs = readable_scopes_for_context(&req.scope);
            let mut scored: Vec<(MemoryItem, f32)> = Vec::new();
            for item in candidates {
                let strict_r = strict_fts_rank.get(&item.id).copied();
                let or_r = or_fts_rank.get(&item.id).copied();
                let (v_rank_opt, raw_sim) = vec_rank
                    .get(&item.id)
                    .map(|&(r, sim)| (Some(r), sim))
                    .unwrap_or((None, 0.0));
                let graph_hit = graph_mem_ids.contains(&item.id);
                let lex_cov = if query_blank {
                    0.0
                } else {
                    compute_term_coverage(&query_terms, &item.content)
                };

                // Evidence-calibrated Abstention Guard (prevents noisy OR-only or low-cosine leaks!)
                if !query_blank {
                    let strong_vec = raw_sim >= vec_min_cos;
                    let passes_evidence = if has_vec && is_remote_embed {
                        strong_vec
                            || strict_r.is_some()
                            || (lex_cov >= 0.45 && raw_sim >= (vec_min_cos - 0.08))
                            || (graph_hit && (raw_sim >= (vec_min_cos - 0.08) || lex_cov >= 0.35))
                    } else if has_vec {
                        strong_vec
                            || strict_r.is_some()
                            || lex_cov >= 0.45
                            || graph_hit
                    } else {
                        strict_r.is_some() || lex_cov >= 0.40 || graph_hit
                    };
                    if !passes_evidence {
                        continue;
                    }
                }

                let fts_score = if let Some(r) = strict_r {
                    1.15 / (30.0 + r as f32)
                } else if let Some(r) = or_r {
                    // Weight partial OR matches strictly by query-term coverage so single-token accidents cannot drown semantic winners.
                    let cov_scale = if has_vec && is_remote_embed {
                        0.45 * lex_cov
                    } else {
                        0.85 * lex_cov.max(0.25)
                    };
                    cov_scale / (30.0 + r as f32)
                } else {
                    0.0
                };
                let vec_score = if raw_sim >= vec_min_cos {
                    let rrf_v = v_rank_opt.map(|r| 1.25 / (30.0 + r as f32)).unwrap_or(0.0);
                    rrf_v + raw_sim * 0.14
                } else if raw_sim > 0.0 {
                    raw_sim * 0.04
                } else {
                    0.0
                };
                let graph_bonus = if graph_hit { 0.018 } else { 0.0 };
                let base_rel = if query_blank {
                    0.02
                } else {
                    fts_score + vec_score + graph_bonus
                };
                if !query_blank && base_rel < 0.010 {
                    continue;
                }
                let auth_factor = (item.authority as f32 / 100.0).clamp(0.4, 1.1);
                let conf_factor = item.confidence.clamp(0.3, 1.0);
                let pin_factor = if item.pinned { 1.18 } else { 1.0 };
                // Hub queries across all workspaces must not unfairly handicap workspace:* memories vs user scope.
                let scope_factor = if req.scope.is_hub {
                    1.0
                } else if scope_prefs.iter().any(|s| s == &item.scope) {
                    1.10
                } else {
                    0.95
                };
                let age_days = DateTime::parse_from_rfc3339(&item.last_confirmed_at)
                    .map(|dt| (now - dt.with_timezone(&Utc)).num_hours().max(0) as f32 / 24.0)
                    .unwrap_or(0.0);
                // Procedural & pinned memories barely decay; episodic events gently decay over weeks.
                let recency_factor = if item.pinned || item.kind == "procedural" {
                    1.0
                } else {
                    1.0 / (1.0 + age_days / 45.0)
                };
                let hist_penalty = if item.valid_to.is_some() { 0.65 } else { 1.0 };
                let folded_penalty = if item.folded_into_doc.is_some() {
                    0.45
                } else {
                    1.0
                };
                let final_score = base_rel
                    * auth_factor
                    * conf_factor
                    * pin_factor
                    * scope_factor
                    * recency_factor
                    * hist_penalty
                    * folded_penalty;
                scored.push((item, final_score));
            }
            scored.sort_by(|a, b| b.1.total_cmp(&a.1));
            scored.truncate(limit);

            // Bump hit_count for recalled active memories.
            for (item, _) in &scored {
                let _ = conn.execute(
                    "UPDATE mem_items SET hit_count = hit_count + 1 WHERE id = ?1",
                    params![item.id],
                );
            }
            scored
        };

        Ok(ranked
            .into_iter()
            .map(|(m, score)| RecalledMemoryItem {
                id: m.id,
                kind: m.kind,
                scope: m.scope,
                origin: m.origin,
                confidence: m.confidence,
                pinned: m.pinned,
                l0_summary: m.l0_summary,
                content: m.content,
                evidence_quote: m.evidence_quote,
                valid_from: Some(m.valid_from),
                valid_to: m.valid_to,
                score,
            })
            .collect())
    }

    pub async fn pre_turn_recall(
        &self,
        req: &PreTurnRecallRequest,
    ) -> Result<Vec<RecalledMemoryItem>, String> {
        let recall_req = MemoryRecallRequest {
            scope: req.scope.clone(),
            query: req.query.clone(),
            requested_scope: None,
            include_historical: false,
            limit: req.memory_limit.clamp(1, 8),
        };
        let hits = self.recall_memories(&recall_req).await?;
        // Only surface confident matches in pre-turn tail injection to avoid noise.
        Ok(hits.into_iter().filter(|h| h.score >= 0.012).collect())
    }

    /// 5-signal hybrid retrieval debugger exposing exact Round-2 Dual-Tier BM25 / Vector / Graph /
    /// Lexical Coverage / Abstention / Authority / Recency scores matching `recall_memories`.
    pub async fn recall_memories_debug(&self, req: &MemoryRecallRequest) -> Result<Value, String> {
        let limit = req.limit.clamp(1, 25);
        let allowed_scopes: Option<Vec<String>> = if let Some(ref requested) = req.requested_scope {
            let normalized = normalize_scope(Some(requested), "");
            Some(vec![normalized])
        } else if req.scope.is_hub {
            None
        } else {
            Some(readable_scopes_for_context(&req.scope))
        };

        let query_vec = self.embedder.embed_query(&req.query).await;
        let strict_fts = build_fts_and_query(&req.query);
        let or_fts = build_fts_or_query(&req.query);
        let query_terms = extract_coverage_terms(&req.query);
        let query_blank = req.query.trim().is_empty();
        let is_remote_embed = self.embedder.is_remote_enabled();
        let vec_min_cos: f32 = if is_remote_embed { 0.40 } else { 0.20 };
        let has_vec = !query_blank && !query_vec.is_empty();
        let query_entities: Vec<String> = extract_entities_from_text(&req.query)
            .into_iter()
            .map(|(n, _)| n.to_ascii_lowercase())
            .collect();

        let conn = self.conn.lock().expect("mind sqlite poisoned");
        let mut strict_fts_rank: HashMap<String, usize> = HashMap::new();
        if let Some(ref fq) = strict_fts {
            let mut stmt = conn
                .prepare("SELECT id FROM mem_items_fts WHERE mem_items_fts MATCH ?1 ORDER BY bm25(mem_items_fts) LIMIT 60")
                .map_err(|e| e.to_string())?;
            if let Ok(rows) = stmt.query_map(params![fq], |r| r.get::<_, String>(0)) {
                for (rank, id) in rows.flatten().enumerate() {
                    strict_fts_rank.insert(id, rank + 1);
                }
            };
        }
        let mut or_fts_rank: HashMap<String, usize> = HashMap::new();
        if strict_fts_rank.len() < limit * 2 {
            if let Some(ref fq_or) = or_fts {
                if strict_fts.as_deref() != Some(fq_or.as_str()) {
                    let mut stmt = conn
                        .prepare("SELECT id FROM mem_items_fts WHERE mem_items_fts MATCH ?1 ORDER BY bm25(mem_items_fts) LIMIT 60")
                        .map_err(|e| e.to_string())?;
                    if let Ok(rows) = stmt.query_map(params![fq_or], |r| r.get::<_, String>(0)) {
                        for (rank, id) in rows.flatten().enumerate() {
                            or_fts_rank.insert(id, rank + 1);
                        }
                    };
                }
            }
        }
        let mut graph_mem_ids: HashSet<String> = HashSet::new();
        for ent in &query_entities {
            let mut stmt = conn
                .prepare(
                    "SELECT DISTINCT e.source_id FROM entity_edges e
                     JOIN entities n ON (n.id = e.src_entity OR n.id = e.dst_entity)
                     WHERE n.norm_name = ?1 AND e.source_type = 'memory' AND e.valid_to IS NULL",
                )
                .map_err(|e| e.to_string())?;
            if let Ok(rows) = stmt.query_map(params![ent], |r| r.get::<_, String>(0)) {
                for id in rows.flatten() {
                    graph_mem_ids.insert(id);
                }
            };
        }

        let slab_min = (vec_min_cos - 0.10).max(0.12);
        let vec_hits = if has_vec {
            self.search_mem_vec_slab_locked(
                &conn,
                &query_vec,
                allowed_scopes.as_deref(),
                req.include_historical,
                slab_min,
                (limit * 8).clamp(48, 120),
            )?
        } else {
            Vec::new()
        };
        let mut vec_rank: HashMap<String, (usize, f32)> = HashMap::with_capacity(vec_hits.len());
        for (idx, (id, sim)) in vec_hits.iter().enumerate() {
            vec_rank.insert(id.clone(), (idx + 1, *sim));
        }

        let mut cand_ids: Vec<String> = Vec::new();
        let mut seen_cand: HashSet<&str> = HashSet::new();
        for id in vec_hits
            .iter()
            .map(|(id, _)| id.as_str())
            .chain(strict_fts_rank.keys().map(String::as_str))
            .chain(or_fts_rank.keys().map(String::as_str))
            .chain(graph_mem_ids.iter().map(String::as_str))
        {
            if seen_cand.insert(id) {
                cand_ids.push(id.to_owned());
            }
            if cand_ids.len() >= 250 {
                break;
            }
        }
        let candidates: Vec<MemoryItem> = if cand_ids.is_empty() {
            Vec::new()
        } else {
            let mut sql = String::from(
                "SELECT id, kind, scope, origin, authority, confidence, pinned, hit_count, valid_from, valid_to, superseded_by, evidence_quote, source_episode_id, l0_summary, content, folded_into_doc, created_at, updated_at, last_confirmed_at
                 FROM mem_items WHERE 1=1",
            );
            let mut bound: Vec<rusqlite::types::Value> = Vec::with_capacity(cand_ids.len() + 8);
            if !req.include_historical {
                sql.push_str(" AND valid_to IS NULL");
            }
            if let Some(ref scopes) = allowed_scopes {
                if !scopes.is_empty() {
                    let ph_sc: Vec<String> = scopes
                        .iter()
                        .map(|s| {
                            bound.push(s.clone().into());
                            format!("?{}", bound.len())
                        })
                        .collect();
                    sql.push_str(&format!(" AND scope IN ({})", ph_sc.join(", ")));
                }
            }
            let ph: Vec<String> = cand_ids
                .iter()
                .map(|id| {
                    bound.push(id.clone().into());
                    format!("?{}", bound.len())
                })
                .collect();
            sql.push_str(&format!(" AND id IN ({})", ph.join(", ")));
            let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
            let out: Vec<MemoryItem> = stmt
                .query_map(rusqlite::params_from_iter(bound), row_to_mem_item)
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            out
        };

        let now = Utc::now();
        let scope_prefs = readable_scopes_for_context(&req.scope);
        let mut rows_out: Vec<(f32, Value)> = Vec::new();
        for item in candidates {
            let strict_r = strict_fts_rank.get(&item.id).copied();
            let or_r = or_fts_rank.get(&item.id).copied();
            let (v_rank_opt, raw_sim) = vec_rank
                .get(&item.id)
                .map(|&(r, sim)| (Some(r), sim))
                .unwrap_or((None, 0.0));
            let graph_hit = graph_mem_ids.contains(&item.id);
            let lex_cov = if query_blank {
                0.0
            } else {
                compute_term_coverage(&query_terms, &item.content)
            };

            if !query_blank {
                let strong_vec = raw_sim >= vec_min_cos;
                let passes_evidence = if has_vec && is_remote_embed {
                    strong_vec
                        || strict_r.is_some()
                        || (lex_cov >= 0.45 && raw_sim >= (vec_min_cos - 0.08))
                        || (graph_hit && (raw_sim >= (vec_min_cos - 0.08) || lex_cov >= 0.35))
                } else if has_vec {
                    strong_vec || strict_r.is_some() || lex_cov >= 0.45 || graph_hit
                } else {
                    strict_r.is_some() || lex_cov >= 0.40 || graph_hit
                };
                if !passes_evidence {
                    continue;
                }
            }

            let fts_score = if let Some(r) = strict_r {
                1.15 / (30.0 + r as f32)
            } else if let Some(r) = or_r {
                let cov_scale = if has_vec && is_remote_embed {
                    0.45 * lex_cov
                } else {
                    0.85 * lex_cov.max(0.25)
                };
                cov_scale / (30.0 + r as f32)
            } else {
                0.0
            };
            let vec_score = if raw_sim >= vec_min_cos {
                let rrf_v = v_rank_opt.map(|r| 1.25 / (30.0 + r as f32)).unwrap_or(0.0);
                rrf_v + raw_sim * 0.14
            } else if raw_sim > 0.0 {
                raw_sim * 0.04
            } else {
                0.0
            };
            let graph_bonus = if graph_hit { 0.018 } else { 0.0 };
            let base_rel = if query_blank {
                0.02
            } else {
                fts_score + vec_score + graph_bonus
            };
            if !query_blank && base_rel < 0.010 {
                continue;
            }
            let auth_factor = (item.authority as f32 / 100.0).clamp(0.4, 1.1);
            let conf_factor = item.confidence.clamp(0.3, 1.0);
            let pin_factor = if item.pinned { 1.18 } else { 1.0 };
            let scope_factor = if req.scope.is_hub {
                1.0
            } else if scope_prefs.iter().any(|s| s == &item.scope) {
                1.10
            } else {
                0.95
            };
            let age_days = DateTime::parse_from_rfc3339(&item.last_confirmed_at)
                .map(|dt| (now - dt.with_timezone(&Utc)).num_hours().max(0) as f32 / 24.0)
                .unwrap_or(0.0);
            let recency_factor = if item.pinned || item.kind == "procedural" {
                1.0
            } else {
                1.0 / (1.0 + age_days / 45.0)
            };
            let hist_penalty = if item.valid_to.is_some() { 0.65 } else { 1.0 };
            let folded_penalty = if item.folded_into_doc.is_some() {
                0.45
            } else {
                1.0
            };
            let final_score = base_rel
                * auth_factor
                * conf_factor
                * pin_factor
                * scope_factor
                * recency_factor
                * hist_penalty
                * folded_penalty;
            rows_out.push((
                final_score,
                json!({
                    "id": item.id,
                    "scope": item.scope,
                    "kind": item.kind,
                    "origin": item.origin,
                    "pinned": item.pinned,
                    "content": item.content,
                    "valid_to": item.valid_to,
                    "breakdown": {
                        "fts_rank": strict_r.or(or_r),
                        "strict_fts_rank": strict_r,
                        "or_fts_rank": or_r,
                        "lex_coverage": (lex_cov * 1000.0).round() / 1000.0,
                        "fts_score": (fts_score * 1000.0).round() / 1000.0,
                        "vec_rank": v_rank_opt,
                        "vec_sim": (raw_sim * 1000.0).round() / 1000.0,
                        "vec_score": (vec_score * 1000.0).round() / 1000.0,
                        "graph_hit": graph_hit,
                        "scope_factor": (scope_factor * 100.0).round() / 100.0,
                        "authority_factor": (auth_factor * 100.0).round() / 100.0,
                        "recency_factor": (recency_factor * 100.0).round() / 100.0,
                        "final_score": (final_score * 10000.0).round() / 10000.0
                    }
                }),
            ));
        }
        rows_out.sort_by(|a, b| b.0.total_cmp(&a.0));
        rows_out.truncate(limit);
        Ok(json!({
            "query": req.query,
            "fts_query": strict_fts.as_deref().or(or_fts.as_deref()),
            "strict_fts_query": strict_fts,
            "or_fts_query": or_fts,
            "vec_min_cos": vec_min_cos,
            "query_entities": query_entities,
            "results": rows_out.into_iter().map(|(_, v)| v).collect::<Vec<_>>()
        }))
    }

    /// List compiled Pinned Core Blocks across all active scopes with full transparency.
    pub fn list_core_blocks(&self) -> Result<Vec<Value>, String> {
        let active = self.list_memories(None, false, 300)?;
        let mut scopes: Vec<String> = vec!["user".to_owned()];
        for m in &active {
            if !scopes.contains(&m.scope) {
                scopes.push(m.scope.clone());
            }
        }
        let mut out = Vec::new();
        for sc in scopes {
            let md = self.recompile_core_block(&sc)?;
            let pinned_count = active
                .iter()
                .filter(|m| m.scope == sc && m.pinned && m.folded_into_doc.is_none())
                .count();
            let token_estimate = md.chars().count() / 3;
            out.push(json!({
                "scope": sc,
                "markdown": md,
                "token_estimate": token_estimate,
                "pinned_count": pinned_count,
            }));
        }
        Ok(out)
    }

    // ========================================================================
    // 4. PINNED CORE BLOCK COMPILER (KV-Cache Friendly System Prompt Prefix)
    // ========================================================================

    pub fn recompile_core_block(&self, scope: &str) -> Result<String, String> {
        let items = self.list_memories(Some(scope), false, 80)?;
        let active: Vec<&MemoryItem> = items
            .iter()
            .filter(|m| {
                m.folded_into_doc.is_none()
                    && (m.pinned || m.authority >= 85 || m.kind == "procedural")
            })
            .take(18)
            .collect();
        let mut lines = Vec::new();
        if !active.is_empty() {
            lines.push(format!("### Core Memory [{scope}]"));
            for m in active {
                let pin_mark = if m.pinned { "★ " } else { "" };
                let text = if m.content.chars().count() > 220 {
                    m.l0_summary.as_str()
                } else {
                    m.content.as_str()
                };
                lines.push(format!("- {pin_mark}[{}] {}", m.kind, text));
            }
        }
        let markdown = lines.join("\n");
        let token_est = (markdown.chars().count() / 3) as i64;
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        conn.execute(
            "INSERT INTO mem_core_blocks (scope, markdown, token_estimate, compiled_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(scope) DO UPDATE SET markdown = excluded.markdown, token_estimate = excluded.token_estimate, compiled_at = excluded.compiled_at",
            params![scope, markdown, token_est, now],
        )
        .map_err(|e| format!("upsert core block: {e}"))?;
        Ok(markdown)
    }

    pub fn render_core_block_for_context(
        &self,
        ctx: &MemoryScopeContext,
    ) -> Result<String, String> {
        let scopes = readable_scopes_for_context(ctx);
        let mut sections = Vec::new();
        let mut total_chars = 0usize;
        const MAX_CORE_CHARS: usize = 4500; // ~1.5K tokens ceiling
        for sc in scopes {
            let block = {
                let conn = self.conn.lock().expect("mind sqlite poisoned");
                conn.query_row(
                    "SELECT markdown FROM mem_core_blocks WHERE scope = ?1",
                    params![sc],
                    |r| r.get::<_, String>(0),
                )
                .optional()
                .map_err(|e| e.to_string())?
            };
            let text = match block {
                Some(b) => b,
                None => self.recompile_core_block(&sc)?,
            };
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            if total_chars + trimmed.chars().count() > MAX_CORE_CHARS {
                let remain = MAX_CORE_CHARS.saturating_sub(total_chars);
                if remain > 120 {
                    let cut: String = trimmed.chars().take(remain).collect();
                    sections.push(format!("{cut}\n…"));
                }
                break;
            }
            total_chars += trimmed.chars().count();
            sections.push(trimmed.to_owned());
        }
        Ok(sections.join("\n\n"))
    }

    // ========================================================================
    // 5. KNOWLEDGE BASE POOL (Collections, Hierarchical Docs, Reverse Loop)
    // ========================================================================

    pub fn ensure_collection(
        &self,
        id: &str,
        name: &str,
        description: &str,
        scope: &str,
        source_dir: &str,
        readonly_imported: bool,
    ) -> Result<KbCollection, String> {
        let clean_id = id.trim();
        if clean_id.is_empty() {
            return Err("collection id cannot be empty".to_owned());
        }
        let clean_scope = normalize_scope(Some(scope), "");
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        conn.execute(
            "INSERT INTO kb_collections (id, name, description, scope, source_dir, readonly_imported, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               description = excluded.description,
               scope = excluded.scope,
               source_dir = CASE WHEN excluded.source_dir != '' THEN excluded.source_dir ELSE kb_collections.source_dir END,
               updated_at = excluded.updated_at",
            params![
                clean_id,
                name.trim(),
                description.trim(),
                clean_scope,
                source_dir.trim(),
                i64::from(readonly_imported),
                now
            ],
        )
        .map_err(|e| format!("upsert collection: {e}"))?;
        drop(conn);
        self.list_collections(None)?
            .into_iter()
            .find(|c| c.id == clean_id)
            .ok_or_else(|| format!("collection disappeared: {clean_id}"))
    }

    pub fn list_collections(
        &self,
        scope_filter: Option<&[String]>,
    ) -> Result<Vec<KbCollection>, String> {
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT c.id, c.name, c.description, c.scope, c.source_dir, c.readonly_imported,
                        (SELECT COUNT(*) FROM kb_documents d WHERE d.collection_id = c.id AND d.status = 'active') AS doc_count,
                        c.created_at, c.updated_at
                 FROM kb_collections c
                 ORDER BY c.updated_at DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok(KbCollection {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    description: r.get(2)?,
                    scope: r.get(3)?,
                    source_dir: r.get(4)?,
                    readonly_imported: r.get::<_, i64>(5)? != 0,
                    doc_count: r.get::<_, i64>(6)?.max(0) as usize,
                    created_at: r.get(7)?,
                    updated_at: r.get(8)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            let col = row.map_err(|e| e.to_string())?;
            if let Some(allowed) = scope_filter {
                if !allowed.iter().any(|s| s == &col.scope) {
                    continue;
                }
            }
            out.push(col);
        }
        Ok(out)
    }

    pub fn mounted_collections_summary(&self, ctx: &MemoryScopeContext) -> Result<String, String> {
        let filter = if ctx.is_hub {
            None
        } else {
            Some(readable_scopes_for_context(ctx))
        };
        let cols: Vec<KbCollection> = self
            .list_collections(filter.as_deref())?
            .into_iter()
            .filter(|c| c.doc_count > 0)
            .collect();
        if cols.is_empty() {
            return Ok(String::new());
        }
        let mut lines = vec![
            "### Mounted Knowledge Base Collections (use `kb_tree` / `kb_search` / `kb_read_section`)"
                .to_owned(),
        ];
        for c in cols.into_iter().take(10) {
            lines.push(format!(
                "- `{}` ({}, {} docs): {}",
                c.id, c.name, c.doc_count, c.description
            ));
        }
        Ok(lines.join("\n"))
    }

    /// Zero-token hierarchical Knowledge Base directory explorer with synthesized directory-level
    /// L0 abstracts and document L0/L1 summaries (progressive L0 -> L1 -> L2 navigation).
    pub fn browse_kb_tree(&self, req: &KnowledgeTreeRequest) -> Result<Value, String> {
        let max_depth = req.depth.clamp(1, 6);
        let (effective_col, effective_prefix) = resolve_collection_and_prefix(
            req.collection_id.as_deref(),
            req.path_prefix.as_deref(),
        );
        let prefix_norm = effective_prefix
            .as_deref()
            .map(normalize_kb_rel_path)
            .filter(|s| !s.is_empty());

        let scope_filter = if req.scope.is_hub {
            None
        } else {
            Some(readable_scopes_for_context(&req.scope))
        };
        let collections: Vec<KbCollection> = self
            .list_collections(scope_filter.as_deref())?
            .into_iter()
            .filter(|c| {
                effective_col
                    .as_deref()
                    .map(|cid| c.id == cid)
                    .unwrap_or(true)
            })
            .collect();
        if collections.is_empty() {
            return Ok(json!({
                "collection_filter": effective_col,
                "path_prefix": prefix_norm,
                "depth": max_depth,
                "total_collections": 0,
                "total_docs": 0,
                "total_sections": 0,
                "collections": []
            }));
        }

        let allowed_col_ids: HashSet<String> = collections.iter().map(|c| c.id.clone()).collect();
        struct TreeDocRow {
            id: String,
            collection_id: String,
            title: String,
            source_path: String,
            authority: String,
            l0_abstract: String,
            l1_overview: String,
            section_count: usize,
        }

        let all_docs: Vec<TreeDocRow> = {
            let conn = self.conn.lock().expect("mind sqlite poisoned");
            let mut stmt = conn
                .prepare(
                    "SELECT d.id, d.collection_id, d.title, d.source_path, d.authority,
                            d.l0_abstract, d.l1_overview,
                            (SELECT COUNT(*) FROM kb_sections s WHERE s.doc_id = d.id) AS sec_cnt
                     FROM kb_documents d
                     WHERE d.status = 'active'
                     ORDER BY d.collection_id ASC, d.source_path ASC, d.title ASC",
                )
                .map_err(|e| e.to_string())?;
            let rows: Vec<TreeDocRow> = stmt
                .query_map([], |r| {
                    Ok(TreeDocRow {
                        id: r.get(0)?,
                        collection_id: r.get(1)?,
                        title: r.get(2)?,
                        source_path: r.get(3)?,
                        authority: r.get(4)?,
                        l0_abstract: r.get(5)?,
                        l1_overview: r.get(6)?,
                        section_count: r.get::<_, i64>(7)?.max(0) as usize,
                    })
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            rows
        };

        let mut docs_by_col: HashMap<String, Vec<TreeDocRow>> = HashMap::new();
        let mut total_docs = 0usize;
        let mut total_sections = 0usize;
        for doc in all_docs {
            if !allowed_col_ids.contains(&doc.collection_id) {
                continue;
            }
            let norm_path = normalize_kb_rel_path(&doc.source_path);
            if let Some(ref pfx) = prefix_norm {
                if !kb_path_matches_prefix(&norm_path, pfx) {
                    continue;
                }
            }
            total_docs += 1;
            total_sections += doc.section_count;
            docs_by_col.entry(doc.collection_id.clone()).or_default().push(doc);
        }

        // Include compact L1 overview automatically when caller narrowed scope and matched docs <= 15.
        let include_l1 = (effective_col.is_some() || prefix_norm.is_some()) && total_docs <= 15;
        let mut rendered_cols: Vec<Value> = Vec::new();
        for col in collections {
            let docs = docs_by_col.remove(&col.id).unwrap_or_default();
            if docs.is_empty() && (effective_col.is_none() || prefix_norm.is_some()) {
                continue;
            }
            let mut root = KbTreeDirNode::new(String::new(), String::new());
            for doc in docs {
                let norm_path = normalize_kb_rel_path(&doc.source_path);
                let rel_for_tree = if let Some(ref pfx) = prefix_norm {
                    strip_kb_prefix(&norm_path, pfx)
                } else {
                    norm_path.clone()
                };
                let dir_segments: Vec<&str> = match rel_for_tree.rsplit_once('/') {
                    Some((dir_part, _file)) if !dir_part.is_empty() => {
                        dir_part.split('/').filter(|s| !s.is_empty()).collect()
                    }
                    _ => Vec::new(),
                };
                root.insert_doc(
                    &dir_segments,
                    prefix_norm.as_deref().unwrap_or(""),
                    KbTreeDocSummary {
                        doc_id: doc.id,
                        title: doc.title,
                        source_path: norm_path,
                        authority: doc.authority,
                        section_count: doc.section_count,
                        l0_abstract: doc.l0_abstract,
                        l1_overview: doc.l1_overview,
                    },
                );
            }
            root.compact();
            let col_l0 = if !col.description.trim().is_empty() {
                truncate_chars(col.description.trim(), 100)
            } else {
                root.synthesize_l0()
            };
            rendered_cols.push(json!({
                "collection_id": col.id,
                "name": col.name,
                "scope": col.scope,
                "doc_count": root.doc_count,
                "section_count": root.section_count,
                "l0_abstract": col_l0,
                "tree": root.render(0, max_depth, req.include_docs, include_l1),
            }));
        }

        Ok(json!({
            "collection_filter": effective_col,
            "path_prefix": prefix_norm,
            "depth": max_depth,
            "include_l1": include_l1,
            "total_collections": rendered_cols.len(),
            "total_docs": total_docs,
            "total_sections": total_sections,
            "collections": rendered_cols,
        }))
    }

    /// Ingest or update a document into a KB collection:
    /// - Idempotent by SHA-256 `content_hash`.
    /// - Supersedes prior version of same `(collection_id, title/source_path)`.
    /// - Enforces authority separation (`imported` vs `distilled`): AI can NEVER overwrite an `imported` doc with `distilled`!
    /// - Runs Reverse Loop (`KB Update -> Memory Calibration`): checks shared entities against active memories,
    ///   opens `loop_conflicts`, and auto-supersedes conflicting low-authority (`inferred`) memories!
    pub async fn ingest_document(
        &self,
        collection_id: &str,
        title: &str,
        raw_content: &str,
        source_path: &str,
        authority: &str,
        derived_from: &[String],
    ) -> Result<IngestDocOutcome, String> {
        let is_session = collection_id.eq_ignore_ascii_case("agent-sessions");
        self.ingest_document_with_options(
            collection_id,
            title,
            raw_content,
            source_path,
            authority,
            derived_from,
            !is_session,
            !is_session,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn ingest_document_with_options(
        &self,
        collection_id: &str,
        title: &str,
        raw_content: &str,
        source_path: &str,
        authority: &str,
        derived_from: &[String],
        embed_vectors: bool,
        calibrate_memories: bool,
    ) -> Result<IngestDocOutcome, String> {
        let authority = match authority.trim().to_ascii_lowercase().as_str() {
            "distilled" => "distilled",
            "session" => "session",
            _ => "imported",
        };
        let parsed = parse_hierarchical_document(title, raw_content);
        let now = Utc::now().to_rfc3339();

        // Check existing active doc with same title or source_path in this collection.
        let existing: Option<(String, String, i64, String, String, i64, i64)> = {
            let conn = self.conn.lock().expect("mind sqlite poisoned");
            if !source_path.trim().is_empty() {
                conn.query_row(
                    "SELECT id, content_hash, version, authority, tags_json, starred, pinned FROM kb_documents
                     WHERE collection_id = ?1 AND source_path = ?2 AND status = 'active' LIMIT 1",
                    params![collection_id, source_path.trim()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?
            } else {
                conn.query_row(
                    "SELECT id, content_hash, version, authority, tags_json, starred, pinned FROM kb_documents
                     WHERE collection_id = ?1 AND title = ?2 AND status = 'active' LIMIT 1",
                    params![collection_id, parsed.title],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?
            }
        };

        if let Some((old_id, old_hash, _, old_auth, _, _, _)) = existing.as_ref() {
            if old_auth == "imported" && authority == "distilled" {
                return Err(format!(
                    "authority guard: distilled memory document cannot overwrite user-imported document '{old_id}'"
                ));
            }
            if *old_hash == parsed.content_hash {
                let doc = self
                    .get_document(old_id)?
                    .ok_or_else(|| format!("doc not found: {old_id}"))?;
                return Ok(IngestDocOutcome {
                    document: doc,
                    unchanged: true,
                    superseded_doc_id: None,
                    conflicts_opened: 0,
                    auto_superseded_memories: 0,
                });
            }
        }

        let doc_id = format!("doc_{}", Uuid::new_v4().simple());
        let version = existing
            .as_ref()
            .map(|(_, _, v, _, _, _, _)| v + 1)
            .unwrap_or(1);
        let superseded_doc_id = existing.as_ref().map(|(id, _, _, _, _, _, _)| id.clone());
        let inherited_tags_json = existing
            .as_ref()
            .map(|(_, _, _, _, t, _, _)| t.clone())
            .unwrap_or_else(|| "[]".to_owned());
        let inherited_starred = existing
            .as_ref()
            .map(|(_, _, _, _, _, s, _)| *s)
            .unwrap_or(0);
        let inherited_pinned = existing
            .as_ref()
            .map(|(_, _, _, _, _, _, p)| *p)
            .unwrap_or(0);

        // Precompute embeddings outside SQLite lock (batched HTTP for remote embedders).
        // Inject Contextual Retrieval prefix (collection/path + doc title + L0 abstract + heading)
        // so deep subsections inherit document-level context without extra LLM cost!
        let path_ctx = format_kb_path_context(collection_id, source_path.trim());
        let doc_ctx = truncate_chars(&parsed.l0_abstract, 160);
        let mut section_ids: Vec<String> = Vec::with_capacity(parsed.sections.len());
        let mut embed_inputs: Vec<String> = Vec::with_capacity(parsed.sections.len());
        for s in &parsed.sections {
            section_ids.push(format!("sec_{}", Uuid::new_v4().simple()));
            embed_inputs.push(format!(
                "[{path_ctx}] {} ({doc_ctx}) | {} | {}",
                parsed.title, s.heading_path, s.content
            ));
        }
        let section_vecs: Vec<Vec<f32>> = if embed_vectors {
            self.embedder.embed_batch(&embed_inputs).await
        } else {
            vec![Vec::new(); parsed.sections.len()]
        };

        let mut built_sections: Vec<KbSection> = Vec::with_capacity(parsed.sections.len());
        for (i, s) in parsed.sections.iter().enumerate() {
            let parent_id = s
                .parent_local_idx
                .and_then(|pi| section_ids.get(pi))
                .cloned();
            built_sections.push(KbSection {
                id: section_ids[i].clone(),
                doc_id: doc_id.clone(),
                parent_section_id: parent_id,
                heading_path: s.heading_path.clone(),
                level: s.level,
                ord: i,
                l0_summary: s.l0_summary.clone(),
                content: s.content.clone(),
                line_start: s.line_start,
                line_end: s.line_end,
            });
        }
        let toc = build_toc_entries(&built_sections);
        let toc_json = serde_json::to_string(&toc).unwrap_or_else(|_| "[]".to_owned());
        let derived_json = serde_json::to_string(derived_from).unwrap_or_else(|_| "[]".to_owned());

        let col_scope = {
            let conn = self.conn.lock().expect("mind sqlite poisoned");
            conn.query_row(
                "SELECT scope FROM kb_collections WHERE id = ?1",
                params![collection_id],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or_else(|| "user".to_owned())
        };

        let model_key = self.embedder.model_key().to_owned();
        {
            let mut conn = self.conn.lock().expect("mind sqlite poisoned");
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            if let Some(ref old_id) = superseded_doc_id {
                tx.execute(
                    "UPDATE kb_documents SET status = 'superseded', superseded_by = ?1, updated_at = ?2 WHERE id = ?3",
                    params![doc_id, now, old_id],
                )
                .map_err(|e| e.to_string())?;
                // Purge superseded version's FTS, vectors, sections, and expire old entity edges
                // so frequent updates & per-turn session sync never bloat library.db indefinitely.
                tx.execute(
                    "DELETE FROM kb_sections_fts WHERE doc_id = ?1",
                    params![old_id],
                )
                .map_err(|e| e.to_string())?;
                tx.execute("DELETE FROM kb_vectors WHERE doc_id = ?1", params![old_id])
                    .map_err(|e| e.to_string())?;
                tx.execute("DELETE FROM kb_sections WHERE doc_id = ?1", params![old_id])
                    .map_err(|e| e.to_string())?;
                tx.execute(
                    "UPDATE entity_edges SET valid_to = ?1 WHERE source_type = 'kb' AND source_id = ?2 AND valid_to IS NULL",
                    params![now, old_id],
                )
                .map_err(|e| e.to_string())?;
            }
            tx.execute(
                "INSERT INTO kb_documents
                 (id, collection_id, title, source_path, authority, version, content_hash, status, superseded_by, l0_abstract, l1_overview, toc_json, derived_from_json, tags_json, starred, pinned, raw_content, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'active', NULL, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?16)",
                params![
                    doc_id,
                    collection_id,
                    parsed.title,
                    source_path.trim(),
                    authority,
                    version,
                    parsed.content_hash,
                    parsed.l0_abstract,
                    parsed.l1_overview,
                    toc_json,
                    derived_json,
                    inherited_tags_json,
                    inherited_starred,
                    inherited_pinned,
                    raw_content,
                    now
                ],
            )
            .map_err(|e| format!("insert kb_document: {e}"))?;

            for (sec, vec) in built_sections.iter().zip(section_vecs.iter()) {
                tx.execute(
                    "INSERT INTO kb_sections (id, doc_id, parent_section_id, heading_path, level, ord, l0_summary, content, line_start, line_end)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        sec.id,
                        sec.doc_id,
                        sec.parent_section_id,
                        sec.heading_path,
                        sec.level as i64,
                        sec.ord as i64,
                        sec.l0_summary,
                        sec.content,
                        sec.line_start as i64,
                        sec.line_end as i64
                    ],
                )
                .map_err(|e| format!("insert kb_section: {e}"))?;
                let tokens = tokenize_for_fts(&format!(
                    "{path_ctx} {} {} {}",
                    parsed.title, sec.heading_path, sec.content
                ));
                if !tokens.is_empty() {
                    tx.execute(
                        "INSERT INTO kb_sections_fts (section_id, doc_id, collection_id, content_tokens)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![sec.id, doc_id, collection_id, tokens],
                    )
                    .map_err(|e| format!("insert kb_sections_fts: {e}"))?;
                }
                // Only write non-empty vectors (remote fail-open returns empty Vec instead of 256d poison).
                if !vec.is_empty() {
                    tx.execute(
                        "INSERT INTO kb_vectors (section_id, doc_id, model_key, dim, vec_blob, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            sec.id,
                            doc_id,
                            model_key,
                            vec.len() as i64,
                            encode_vec_bytes(vec),
                            now
                        ],
                    )
                    .map_err(|e| format!("insert kb_vectors: {e}"))?;
                }
            }

            // Record causal lineage for distilled KB documents.
            for mem_id in derived_from {
                let lin_id = format!("lin_{}", Uuid::new_v4().simple());
                let ep_id: Option<String> = tx
                    .query_row(
                        "SELECT source_episode_id FROM mem_items WHERE id = ?1",
                        params![mem_id],
                        |r| r.get(0),
                    )
                    .optional()
                    .unwrap_or(None)
                    .flatten();
                tx.execute(
                    "INSERT INTO kb_lineage (id, doc_id, section_id, source_mem_id, source_episode_id, created_at)
                     VALUES (?1, ?2, NULL, ?3, ?4, ?5)",
                    params![lin_id, doc_id, mem_id, ep_id, now],
                )
                .map_err(|e| format!("insert kb_lineage: {e}"))?;
            }
            tx.commit().map_err(|e| e.to_string())?;
            if let Some(ref old_id) = superseded_doc_id {
                self.vec_cache_remove_kb_doc(old_id);
            }
            self.vec_cache_upsert_kb_sections(
                &model_key,
                &doc_id,
                collection_id,
                &col_scope,
                source_path.trim(),
                &built_sections,
                &section_vecs,
            );
        }

        // Link shared entities for cross-layer Memory <-> KB bridge.
        self.link_entities_for_source(
            "kb",
            &doc_id,
            &col_scope,
            &format!("{}\n{}", parsed.title, raw_content),
        )?;

        // Sync WikiLink `![[media]]` embed backlinks.
        let _ = self.sync_media_note_links(&doc_id, raw_content);

        // REVERSE LOOP: Authoritative `imported` KB document calibrates active memories!
        let (conflicts_opened, auto_superseded_memories) =
            if calibrate_memories && authority == "imported" {
                self.calibrate_memories_against_kb_doc(&doc_id, &parsed.title, raw_content)
                    .await?
            } else {
                (0, 0)
            };

        let doc = self
            .get_document(&doc_id)?
            .ok_or_else(|| format!("doc disappeared: {doc_id}"))?;
        Ok(IngestDocOutcome {
            document: doc,
            unchanged: false,
            superseded_doc_id,
            conflicts_opened,
            auto_superseded_memories,
        })
    }

    pub async fn sync_directory(&self, collection_id: &str, dir: &Path) -> Result<Value, String> {
        if !dir.is_dir() {
            return Err(format!("directory does not exist: {}", dir.display()));
        }
        const MAX_SYNC_FILES: usize = 2000;
        let files = collect_syncable_files(dir, MAX_SYNC_FILES);
        let mut live_rels: HashSet<String> = HashSet::with_capacity(files.len());
        let mut added_or_updated = 0usize;
        let mut unchanged = 0usize;
        let mut removed = 0usize;
        let mut conflicts_opened = 0usize;
        for file in files {
            let rel = file
                .strip_prefix(dir)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            live_rels.insert(rel.clone());
            let fallback_title = file
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| rel.clone());
            let ext_lower = file
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            let is_md = matches!(ext_lower.as_str(), "md" | "markdown");
            // Rich Office/PDF/HTML/CSV extraction -> structured Markdown heading tree
            let (title, body, authority, parsed_tags, parsed_starred, parsed_pinned) =
                if super::doc_extract::is_rich_extractable_ext(&ext_lower) {
                    match super::doc_extract::extract_file_to_markdown(&file).await {
                        Ok(ext_doc) => (
                            ext_doc.title,
                            ext_doc.markdown,
                            "imported".to_owned(),
                            vec![ext_doc.format],
                            false,
                            false,
                        ),
                        Err(err) => {
                            tracing::warn!(file = %rel, %err, "kb sync skipped rich doc");
                            continue;
                        }
                    }
                } else {
                    let Ok(raw) = std::fs::read_to_string(&file) else {
                        continue;
                    };
                    // Strictly read-only in-memory parsing: extract optional YAML frontmatter metadata
                    // without ever modifying or injecting frontmatter into source files on disk.
                    if is_md {
                        let parsed =
                            super::doc_vault::parse_doc_markdown(&raw, collection_id, &fallback_title);
                        if parsed.body.trim().is_empty() {
                            continue;
                        }
                        (
                            parsed.title,
                            parsed.body,
                            parsed.authority,
                            parsed.tags,
                            parsed.starred,
                            parsed.pinned,
                        )
                    } else {
                        (
                            fallback_title,
                            raw,
                            "imported".to_owned(),
                            Vec::new(),
                            false,
                            false,
                        )
                    }
                };
            match self
                .ingest_document(collection_id, &title, &body, &rel, &authority, &[])
                .await
            {
                Ok(out) => {
                    let needs_meta = (!parsed_tags.is_empty() && out.document.tags != parsed_tags)
                        || (parsed_starred && !out.document.starred)
                        || (parsed_pinned && !out.document.pinned);
                    if needs_meta {
                        let _ = self.update_document_meta(
                            &out.document.id,
                            None,
                            None,
                            if parsed_tags.is_empty() {
                                None
                            } else {
                                Some(parsed_tags)
                            },
                            if parsed_starred { Some(true) } else { None },
                            if parsed_pinned { Some(true) } else { None },
                        );
                    }
                    if out.unchanged {
                        unchanged += 1;
                    } else {
                        added_or_updated += 1;
                        conflicts_opened += out.conflicts_opened;
                    }
                }
                Err(err) => {
                    tracing::warn!(file = %rel, %err, "kb sync skipped file");
                }
            }
        }
        // Remove stale docs whose backing file was deleted/renamed inside this synced directory.
        if let Ok(existing_docs) = self.list_documents(Some(collection_id), false) {
            for doc in existing_docs {
                let sp = doc.source_path.trim();
                if sp.is_empty() || doc.authority == "distilled" {
                    continue;
                }
                if !live_rels.contains(sp)
                    && !dir.join(sp).is_file()
                    && self.delete_document(&doc.id).is_ok()
                {
                    removed += 1;
                }
            }
        }
        Ok(json!({
            "ok": true,
            "collection_id": collection_id,
            "dir": dir.display().to_string(),
            "added_or_updated": added_or_updated,
            "unchanged": unchanged,
            "removed": removed,
            "conflicts_opened": conflicts_opened,
        }))
    }

    pub fn list_documents(
        &self,
        collection_id: Option<&str>,
        include_superseded: bool,
    ) -> Result<Vec<KbDocument>, String> {
        self.list_documents_filtered(collection_id, &[], include_superseded, 300)
    }

    pub fn list_documents_filtered(
        &self,
        collection_id: Option<&str>,
        exclude_collections: &[String],
        include_superseded: bool,
        limit: usize,
    ) -> Result<Vec<KbDocument>, String> {
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        let mut sql = String::from(
            "SELECT id, collection_id, title, source_path, authority, version, content_hash, status, superseded_by, l0_abstract, l1_overview, toc_json, derived_from_json, created_at, updated_at, tags_json, starred, pinned
             FROM kb_documents WHERE 1=1",
        );
        let mut bound: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(cid) = collection_id.map(str::trim).filter(|s| !s.is_empty()) {
            bound.push(cid.to_owned().into());
            sql.push_str(&format!(" AND collection_id = ?{}", bound.len()));
        }
        let cleaned_ex: Vec<String> = exclude_collections
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        if !cleaned_ex.is_empty() {
            let mut placeholders = Vec::with_capacity(cleaned_ex.len());
            for ex in cleaned_ex {
                bound.push(ex.into());
                placeholders.push(format!("?{}", bound.len()));
            }
            sql.push_str(&format!(
                " AND LOWER(collection_id) NOT IN ({})",
                placeholders.join(", ")
            ));
        }
        if !include_superseded {
            sql.push_str(" AND status != 'superseded'");
        }
        let cap = limit.clamp(1, 5000) as i64;
        bound.push(cap.into());
        sql.push_str(&format!(
            " ORDER BY pinned DESC, updated_at DESC LIMIT ?{}",
            bound.len()
        ));
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(bound), row_to_kb_doc)
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn get_document(&self, doc_id: &str) -> Result<Option<KbDocument>, String> {
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        conn.query_row(
            "SELECT id, collection_id, title, source_path, authority, version, content_hash, status, superseded_by, l0_abstract, l1_overview, toc_json, derived_from_json, created_at, updated_at, tags_json, starred, pinned
             FROM kb_documents WHERE id = ?1",
            params![doc_id],
            row_to_kb_doc,
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn update_document_meta(
        &self,
        doc_id: &str,
        title: Option<&str>,
        collection_id: Option<&str>,
        tags: Option<Vec<String>>,
        starred: Option<bool>,
        pinned: Option<bool>,
    ) -> Result<KbDocument, String> {
        let now = Utc::now().to_rfc3339();
        {
            let mut conn = self.conn.lock().expect("mind sqlite poisoned");
            let cur: Option<(String, String, String, i64, i64)> = conn
                .query_row(
                    "SELECT title, collection_id, tags_json, starred, pinned FROM kb_documents WHERE id = ?1",
                    params![doc_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some((cur_title, cur_col, cur_tags_json, cur_starred, cur_pinned)) = cur else {
                return Err(format!("document `{doc_id}` not found"));
            };
            let next_title = title
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&cur_title)
                .to_owned();
            let next_col = collection_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&cur_col)
                .to_owned();
            let next_tags_json = match tags {
                Some(t) => {
                    serde_json::to_string(&normalize_tags(&t)).unwrap_or_else(|_| "[]".to_owned())
                }
                None => cur_tags_json,
            };
            let next_starred = starred
                .map(|b| if b { 1i64 } else { 0i64 })
                .unwrap_or(cur_starred);
            let next_pinned = pinned
                .map(|b| if b { 1i64 } else { 0i64 })
                .unwrap_or(cur_pinned);

            let tx = conn.transaction().map_err(|e| e.to_string())?;
            tx.execute(
                "UPDATE kb_documents
                 SET title = ?1, collection_id = ?2, tags_json = ?3, starred = ?4, pinned = ?5, updated_at = ?6
                 WHERE id = ?7",
                params![
                    next_title,
                    next_col,
                    next_tags_json,
                    next_starred,
                    next_pinned,
                    now,
                    doc_id
                ],
            )
            .map_err(|e| format!("update kb_document meta: {e}"))?;
            if next_col != cur_col {
                tx.execute(
                    "UPDATE kb_sections_fts SET collection_id = ?1 WHERE doc_id = ?2",
                    params![next_col, doc_id],
                )
                .map_err(|e| format!("sync kb_sections_fts collection_id: {e}"))?;
            }
            tx.commit().map_err(|e| e.to_string())?;
            if next_col != cur_col {
                self.vec_cache_invalidate_kb();
            }
        }
        self.get_document(doc_id)?
            .ok_or_else(|| format!("updated document disappeared: {doc_id}"))
    }

    pub fn delete_document(&self, doc_id: &str) -> Result<(), String> {
        let mut conn = self.conn.lock().expect("mind sqlite poisoned");
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let _ = tx.execute(
            "DELETE FROM kb_sections_fts WHERE doc_id = ?1",
            params![doc_id],
        );
        let _ = tx.execute("DELETE FROM kb_vectors WHERE doc_id = ?1", params![doc_id]);
        let _ = tx.execute("DELETE FROM kb_sections WHERE doc_id = ?1", params![doc_id]);
        let _ = tx.execute("DELETE FROM kb_lineage WHERE doc_id = ?1", params![doc_id]);
        let _ = tx.execute(
            "DELETE FROM entity_edges WHERE source_type = 'kb' AND source_id = ?1",
            params![doc_id],
        );
        let _ = tx.execute(
            "DELETE FROM media_note_links WHERE doc_id = ?1",
            params![doc_id],
        );
        let affected = tx
            .execute("DELETE FROM kb_documents WHERE id = ?1", params![doc_id])
            .map_err(|e| format!("delete kb_document: {e}"))?;
        if affected == 0 {
            return Err(format!("document `{doc_id}` not found"));
        }
        tx.commit().map_err(|e| e.to_string())?;
        self.vec_cache_remove_kb_doc(doc_id);
        Ok(())
    }

    /// Atomically remove a mounted KB collection and all of its documents, sections, FTS rows,
    /// vectors, lineage edges, entity edges, and media note links (used when recycling/deleting a project).
    pub fn delete_collection_cascade(&self, collection_id: &str) -> Result<usize, String> {
        let clean = collection_id.trim();
        if clean.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock().expect("mind sqlite poisoned");
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let doc_ids: Vec<String> = {
            let mut stmt = tx
                .prepare("SELECT id FROM kb_documents WHERE collection_id = ?1")
                .map_err(|e| e.to_string())?;
            let rows: Vec<String> = stmt
                .query_map(params![clean], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?
                .filter_map(Result::ok)
                .collect();
            rows
        };
        for doc_id in &doc_ids {
            let _ = tx.execute(
                "DELETE FROM kb_sections_fts WHERE doc_id = ?1",
                params![doc_id],
            );
            let _ = tx.execute("DELETE FROM kb_vectors WHERE doc_id = ?1", params![doc_id]);
            let _ = tx.execute("DELETE FROM kb_sections WHERE doc_id = ?1", params![doc_id]);
            let _ = tx.execute("DELETE FROM kb_lineage WHERE doc_id = ?1", params![doc_id]);
            let _ = tx.execute(
                "DELETE FROM entity_edges WHERE source_type = 'kb' AND source_id = ?1",
                params![doc_id],
            );
            let _ = tx.execute(
                "DELETE FROM media_note_links WHERE doc_id = ?1",
                params![doc_id],
            );
        }
        let _ = tx.execute(
            "DELETE FROM kb_documents WHERE collection_id = ?1",
            params![clean],
        );
        let _ = tx.execute("DELETE FROM kb_collections WHERE id = ?1", params![clean]);
        tx.commit().map_err(|e| e.to_string())?;
        self.vec_cache_invalidate_kb();
        Ok(doc_ids.len())
    }

    pub fn list_unified_tags(&self) -> Result<Vec<UnifiedTagStat>, String> {
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        // Map lowercase key -> (display_label, doc_count, media_count)
        let mut map: HashMap<String, (String, usize, usize)> = HashMap::new();

        {
            let mut stmt = conn
                .prepare(
                    "SELECT tags_json FROM kb_documents
                     WHERE status != 'superseded'
                       AND LOWER(collection_id) NOT IN ('agent-sessions', 'experiences')",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            for row in rows.flatten() {
                let parsed: Vec<String> = serde_json::from_str(&row).unwrap_or_default();
                for t in normalize_tags(&parsed) {
                    let key = t.to_lowercase();
                    let entry = map.entry(key).or_insert_with(|| (t.clone(), 0, 0));
                    entry.1 += 1;
                }
            }
        }

        {
            let mut stmt = conn
                .prepare("SELECT tags_json FROM media_assets WHERE triage_status != 'trashed'")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            for row in rows.flatten() {
                let parsed: Vec<String> = serde_json::from_str(&row).unwrap_or_default();
                for t in normalize_tags(&parsed) {
                    let key = t.to_lowercase();
                    let entry = map.entry(key).or_insert_with(|| (t.clone(), 0, 0));
                    entry.2 += 1;
                }
            }
        }

        let mut stats: Vec<UnifiedTagStat> = map
            .into_values()
            .map(|(tag, doc_count, media_count)| UnifiedTagStat {
                tag,
                doc_count,
                media_count,
                total: doc_count + media_count,
            })
            .collect();
        stats.sort_by(|a, b| {
            b.total
                .cmp(&a.total)
                .then_with(|| a.tag.to_lowercase().cmp(&b.tag.to_lowercase()))
        });
        Ok(stats)
    }

    pub async fn search_kb(
        &self,
        req: &KnowledgeSearchRequest,
    ) -> Result<Vec<KnowledgeHit>, String> {
        self.search_kb_with_options(req, None, None, &[]).await
    }

    pub async fn search_kb_with_embed_timeout(
        &self,
        req: &KnowledgeSearchRequest,
        embed_timeout: Option<Duration>,
    ) -> Result<Vec<KnowledgeHit>, String> {
        self.search_kb_with_options(req, None, embed_timeout, &[])
            .await
    }

    /// Directory-aware hybrid KB search supporting explicit `path_prefix` scoping (as well as
    /// `"path:<prefix>"` syntax inside `req.collection_id`), dual-tier AND/OR FTS5, full-corpus
    /// SQ8/F32 vector slab retrieval, calibrated abstention gating, heading/title coverage boost,
    /// and per-document diversity capping so giant docs cannot monopolize Top-K.
    pub async fn search_kb_scoped(
        &self,
        req: &KnowledgeSearchRequest,
        explicit_path_prefix: Option<&str>,
        embed_timeout: Option<Duration>,
    ) -> Result<Vec<KnowledgeHit>, String> {
        self.search_kb_with_options(req, explicit_path_prefix, embed_timeout, &[])
            .await
    }

    pub async fn search_kb_with_options(
        &self,
        req: &KnowledgeSearchRequest,
        explicit_path_prefix: Option<&str>,
        embed_timeout: Option<Duration>,
        exclude_collections: &[&str],
    ) -> Result<Vec<KnowledgeHit>, String> {
        let limit = req.limit.clamp(1, 20);
        // Support directory scoping via explicit arg, `req.path_prefix`, OR `collection_id: "path:<prefix>"`.
        let merged_prefix = explicit_path_prefix.or(req.path_prefix.as_deref());
        let (effective_collection_id, effective_path_prefix): (Option<String>, Option<String>) =
            resolve_collection_and_prefix(req.collection_id.as_deref(), merged_prefix);

        // Enforce KB collection scope isolation for non-hub agents (empty agent_id = local user UI).
        let caller_agent_id = req.scope.agent_id.trim();
        let allowed_col_scopes: Option<Vec<String>> =
            if req.scope.is_hub || caller_agent_id.is_empty() {
                None
            } else {
                Some(readable_scopes_for_context(&req.scope))
            };
        let own_session_prefix: Option<String> =
            if req.scope.is_hub || caller_agent_id.is_empty() {
                None
            } else {
                Some(format!("sessions/{}/", caller_agent_id.to_ascii_lowercase()))
            };

        let temporal = parse_temporal_query(&req.query, Utc::now());
        let search_text = if temporal.has_temporal_cue {
            temporal.cleaned_query.as_str()
        } else {
            req.query.as_str()
        };
        let query_vec = if let Some(timeout) = embed_timeout {
            self.embedder
                .embed_query_with_timeout(search_text, timeout)
                .await
                .unwrap_or_default()
        } else {
            self.embedder.embed_query(search_text).await
        };
        let strict_fts = build_fts_and_query(search_text);
        let or_fts = build_fts_or_query(search_text);
        let query_terms = extract_coverage_terms(search_text);
        let is_remote_embed = self.embedder.is_remote_enabled();
        let vec_min_cos: f32 = if is_remote_embed { 0.40 } else { 0.22 };
        let has_vec = !query_vec.is_empty();
        let reranker = self.reranker();
        let stage1_limit = if reranker.is_enabled() {
            (limit * 3).clamp(6, 20)
        } else {
            limit
        };
        let core_mem_opt = self.core_memory();

        let hits = {
            let conn = self.conn.lock().expect("mind sqlite poisoned");
            // Signal 1: Separate strict AND FTS5 ranks vs partial OR FTS5 ranks!
            let mut strict_fts_rank: HashMap<String, usize> = HashMap::new();
            if let Some(ref fq) = strict_fts {
                let mut stmt = conn
                    .prepare(
                        "SELECT section_id FROM kb_sections_fts WHERE kb_sections_fts MATCH ?1 ORDER BY bm25(kb_sections_fts) LIMIT 60",
                    )
                    .map_err(|e| e.to_string())?;
                if let Ok(rows) = stmt.query_map(params![fq], |r| r.get::<_, String>(0)) {
                    for (rank, sid) in rows.flatten().enumerate() {
                        strict_fts_rank.insert(sid, rank + 1);
                    }
                };
            }
            let mut or_fts_rank: HashMap<String, usize> = HashMap::new();
            if strict_fts_rank.len() < limit * 2 {
                if let Some(ref fq_or) = or_fts {
                    if strict_fts.as_deref() != Some(fq_or.as_str()) {
                        let mut stmt = conn
                            .prepare(
                                "SELECT section_id FROM kb_sections_fts WHERE kb_sections_fts MATCH ?1 ORDER BY bm25(kb_sections_fts) LIMIT 60",
                            )
                            .map_err(|e| e.to_string())?;
                        if let Ok(rows) =
                            stmt.query_map(params![fq_or], |r| r.get::<_, String>(0))
                        {
                            for (rank, sid) in rows.flatten().enumerate() {
                                or_fts_rank.insert(sid, rank + 1);
                            }
                        };
                    }
                }
            }

            // Signal 2: Full-corpus directory- and scope-filtered in-memory vector slab search.
            let slab_min = (vec_min_cos - 0.10).max(0.14);
            let vec_hits: Vec<(String, f32)> = if has_vec {
                self.search_kb_vec_slab_locked(
                    &conn,
                    &query_vec,
                    effective_collection_id.as_deref(),
                    effective_path_prefix.as_deref(),
                    allowed_col_scopes.as_deref(),
                    exclude_collections,
                    own_session_prefix.as_deref(),
                    slab_min,
                    (limit * 8).clamp(48, 120),
                )?
            } else {
                Vec::new()
            };
            let mut vec_rank: HashMap<String, (usize, f32)> = HashMap::with_capacity(vec_hits.len());
            for (idx, (sid, sim)) in vec_hits.iter().enumerate() {
                vec_rank.insert(sid.clone(), (idx + 1, *sim));
            }

            let mut candidate_sids: Vec<String> = Vec::new();
            let mut seen_cand: HashSet<&str> = HashSet::new();
            for sid in vec_hits
                .iter()
                .map(|(s, _)| s.as_str())
                .chain(strict_fts_rank.keys().map(String::as_str))
                .chain(or_fts_rank.keys().map(String::as_str))
            {
                if seen_cand.insert(sid) {
                    candidate_sids.push(sid.to_owned());
                }
                if candidate_sids.len() >= 250 {
                    break;
                }
            }

            type KbSectionRow = (
                String,
                String,
                String,
                String,
                String,
                String,
                String,
                String,
                i64,
                i64,
                String,
                String,
            );
            let rows: Vec<KbSectionRow> = if candidate_sids.is_empty() {
                Vec::new()
            } else {
                let mut base_sql = String::from(
                    "SELECT s.id, s.doc_id, d.collection_id, c.name, d.title, d.source_path, d.authority, s.heading_path, s.line_start, s.line_end, s.l0_summary, s.content
                     FROM kb_sections s
                     JOIN kb_documents d ON d.id = s.doc_id
                     JOIN kb_collections c ON c.id = d.collection_id
                     WHERE d.status = 'active'",
                );
                let mut bound: Vec<rusqlite::types::Value> =
                    Vec::with_capacity(candidate_sids.len() + 16);
                if let Some(ref cid) = effective_collection_id {
                    bound.push(cid.clone().into());
                    base_sql.push_str(&format!(" AND d.collection_id = ?{}", bound.len()));
                }
                if !exclude_collections.is_empty() {
                    let ph: Vec<String> = exclude_collections
                        .iter()
                        .map(|ex| {
                            bound.push((*ex).to_owned().into());
                            format!("?{}", bound.len())
                        })
                        .collect();
                    base_sql.push_str(&format!(" AND d.collection_id NOT IN ({})", ph.join(", ")));
                }
                if let Some(ref scopes) = allowed_col_scopes {
                    if !scopes.is_empty() {
                        let ph: Vec<String> = scopes
                            .iter()
                            .map(|s| {
                                bound.push(s.clone().into());
                                format!("?{}", bound.len())
                            })
                            .collect();
                        base_sql.push_str(&format!(" AND c.scope IN ({})", ph.join(", ")));
                    }
                }
                if let Some(ref sess_pfx) = own_session_prefix {
                    let like_pat = format!("{sess_pfx}%");
                    bound.push(like_pat.into());
                    base_sql.push_str(&format!(
                        " AND (d.collection_id != 'agent-sessions' OR LOWER(d.source_path) LIKE ?{})",
                        bound.len()
                    ));
                }
                if let Some(ref pfx) = effective_path_prefix {
                    let like_pat = format!("{}%", pfx.replace('%', "\\%").replace('_', "\\_"));
                    bound.push(like_pat.into());
                    base_sql.push_str(&format!(
                        " AND LOWER(d.source_path) LIKE LOWER(?{}) ESCAPE '\\'",
                        bound.len()
                    ));
                }
                let ph: Vec<String> = candidate_sids
                    .iter()
                    .map(|sid| {
                        bound.push(sid.clone().into());
                        format!("?{}", bound.len())
                    })
                    .collect();
                base_sql.push_str(&format!(" AND s.id IN ({})", ph.join(", ")));
                let mut stmt = conn.prepare(&base_sql).map_err(|e| e.to_string())?;
                let out: Vec<KbSectionRow> = stmt
                    .query_map(rusqlite::params_from_iter(bound), |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                            r.get(6)?,
                            r.get(7)?,
                            r.get(8)?,
                            r.get(9)?,
                            r.get(10)?,
                            r.get(11)?,
                        ))
                    })
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                out
            };

            let mut scored: Vec<KnowledgeHit> = Vec::new();
            for (
                sid,
                doc_id,
                col_id,
                col_name,
                title,
                source_path,
                authority,
                heading_path,
                ls,
                le,
                l0,
                content,
            ) in rows
            {
                let strict_r = strict_fts_rank.get(&sid).copied();
                let or_r = or_fts_rank.get(&sid).copied();
                let (v_rank_opt, raw_sim) = vec_rank
                    .get(&sid)
                    .map(|&(r, sim)| (Some(r), sim))
                    .unwrap_or((None, 0.0));

                let path_ctx = format_kb_path_context(&col_id, &source_path);
                let heading_hay = format!("{path_ctx} {title} {heading_path}");
                let full_hay = format!("{heading_hay} {content}");
                let lex_cov = compute_term_coverage(&query_terms, &full_hay);
                let heading_cov = compute_term_coverage(&query_terms, &heading_hay);

                // Evidence-calibrated Abstention Guard (eliminates false positives on out-of-domain & near-miss queries)
                let strong_vec = raw_sim >= vec_min_cos;
                let passes_evidence = if has_vec && is_remote_embed {
                    strong_vec
                        || strict_r.is_some()
                        || (lex_cov >= 0.45 && raw_sim >= (vec_min_cos - 0.08))
                } else if has_vec {
                    strong_vec || strict_r.is_some() || lex_cov >= 0.45
                } else {
                    strict_r.is_some() || lex_cov >= 0.40
                };
                if !passes_evidence {
                    continue;
                }

                let fts_score = if let Some(r) = strict_r {
                    1.15 / (30.0 + r as f32)
                } else if let Some(r) = or_r {
                    let cov_scale = if has_vec && is_remote_embed {
                        0.45 * lex_cov
                    } else {
                        0.85 * lex_cov.max(0.25)
                    };
                    cov_scale / (30.0 + r as f32)
                } else {
                    0.0
                };
                let vec_score = if raw_sim >= vec_min_cos {
                    let rrf_v = v_rank_opt.map(|r| 1.25 / (30.0 + r as f32)).unwrap_or(0.0);
                    rrf_v + raw_sim * 0.14
                } else if raw_sim > 0.0 {
                    raw_sim * 0.04
                } else {
                    0.0
                };
                let heading_boost = heading_cov * 0.022;
                let score = fts_score + vec_score + heading_boost;
                if score < 0.012 {
                    continue;
                }
                let auth_boost = match authority.as_str() {
                    "imported" => 1.06,
                    "session" => 0.85,
                    _ => 1.0,
                };
                let snippet: String = content.chars().take(360).collect();
                scored.push(KnowledgeHit {
                    doc_id,
                    collection_id: col_id,
                    collection_name: col_name,
                    title,
                    authority,
                    section_id: sid,
                    heading_path,
                    line_start: ls.max(1) as usize,
                    line_end: le.max(1) as usize,
                    l0_summary: l0,
                    snippet,
                    score: score * auth_boost,
                    memory_caveats: Vec::new(),
                });
            }
            scored.sort_by(|a, b| b.score.total_cmp(&a.score));

            // Per-Document Diversity Cap: prevent a single multi-section mega-doc from monopolizing Top-K!
            let mut selected = apply_kb_doc_diversity_cap(scored, stage1_limit, limit);
            // Hydrate cross-layer memory caveats ONLY for final candidates (bridging Core Memory + legacy).
            for hit in &mut selected {
                hit.memory_caveats =
                    Self::memory_caveats_for_doc_locked(&conn, &hit.doc_id, core_mem_opt.as_ref());
            }
            selected
        };

        // Optional Stage-2 Cross-Encoder Reranking (fail-open, strict latency budget),
        // followed by per-document diversity capping so one mega-document can never monopolize Top-K.
        let hits = if reranker.is_enabled() && hits.len() > 1 {
            let rerank_budget = if embed_timeout.is_some() {
                Duration::from_millis(120)
            } else {
                Duration::from_millis(500)
            };
            let docs: Vec<String> = hits
                .iter()
                .map(|h| {
                    format!(
                        "[{}] {} | {} | {}",
                        h.collection_id, h.title, h.heading_path, h.snippet
                    )
                })
                .collect();
            let min_score = if embed_timeout.is_some() { 0.005 } else { 0.002 };
            if let Some(scores) = reranker
                .rerank_with_timeout(search_text, &docs, docs.len(), rerank_budget)
                .await
            {
                let reranked = apply_rerank_scores(hits, &scores, min_score, docs.len());
                apply_kb_doc_diversity_cap(reranked, limit, limit)
            } else {
                apply_kb_doc_diversity_cap(hits, limit, limit)
            }
        } else {
            apply_kb_doc_diversity_cap(hits, limit, limit)
        };

        // Track repeated Knowledge Gaps when query finds zero KB hits.
        if hits.is_empty() && req.query.trim().chars().count() >= 4 {
            let scope = readable_scopes_for_context(&req.scope)
                .last()
                .cloned()
                .unwrap_or_else(|| "user".to_owned());
            let _ = self.record_kb_gap(&scope, req.query.trim());
        }
        Ok(hits)
    }

    pub fn read_kb_section(
        &self,
        req: &KnowledgeSectionRequest,
    ) -> Result<KnowledgeSectionContent, String> {
        let doc = self
            .get_document(&req.doc_id)?
            .ok_or_else(|| format!("document not found: {}", req.doc_id))?;
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, doc_id, parent_section_id, heading_path, level, ord, l0_summary, content, line_start, line_end
                 FROM kb_sections WHERE doc_id = ?1 ORDER BY ord ASC",
            )
            .map_err(|e| e.to_string())?;
        let sections: Vec<KbSection> = stmt
            .query_map(params![req.doc_id], |r| {
                Ok(KbSection {
                    id: r.get(0)?,
                    doc_id: r.get(1)?,
                    parent_section_id: r.get(2)?,
                    heading_path: r.get(3)?,
                    level: r.get::<_, i64>(4)?.max(1) as usize,
                    ord: r.get::<_, i64>(5)?.max(0) as usize,
                    l0_summary: r.get(6)?,
                    content: r.get(7)?,
                    line_start: r.get::<_, i64>(8)?.max(1) as usize,
                    line_end: r.get::<_, i64>(9)?.max(1) as usize,
                })
            })
            .map_err(|e| e.to_string())?
            .flatten()
            .collect();

        let target = if let Some(ref sid) = req.section_id {
            sections.iter().find(|s| s.id == *sid)
        } else if let Some(ref hq) = req.heading_query {
            let low = hq.to_lowercase();
            sections
                .iter()
                .find(|s| s.heading_path.to_lowercase().contains(&low))
        } else {
            sections.first()
        };

        let core_mem_opt = self.core_memory();
        let caveats = Self::memory_caveats_for_doc_locked(&conn, &doc.id, core_mem_opt.as_ref());
        let toc_val: Vec<Value> = doc
            .toc
            .iter()
            .map(|e| serde_json::to_value(e).unwrap_or(Value::Null))
            .collect();

        let Some(sec) = target else {
            return Ok(KnowledgeSectionContent {
                doc_id: doc.id,
                title: doc.title,
                authority: doc.authority,
                section_id: String::new(),
                heading_path: "TOC".to_owned(),
                line_start: 1,
                line_end: 1,
                content: doc.l1_overview,
                toc: toc_val,
                memory_caveats: caveats,
            });
        };

        Ok(KnowledgeSectionContent {
            doc_id: doc.id,
            title: doc.title,
            authority: doc.authority,
            section_id: sec.id.clone(),
            heading_path: sec.heading_path.clone(),
            line_start: sec.line_start,
            line_end: sec.line_end,
            content: sec.content.clone(),
            toc: toc_val,
            memory_caveats: caveats,
        })
    }

    // ========================================================================
    // 6. MEMORY <-> KB BIDIRECTIONAL LOOP ENGINE
    // ========================================================================

    /// FORWARD LOOP (`Memory -> Distilled KB + Memory Folding`):
    /// Strict Promotion Gate: ONLY memories with `tool_verified` or `user_explicit` origin
    /// (never raw unverified `inferred` guesses!) are eligible for promotion into `distilled-kb`.
    pub async fn promote_memories_to_kb(
        &self,
        title: &str,
        memory_ids: &[String],
        distilled_markdown: &str,
        fold_source_memories: bool,
        actor: &str,
    ) -> Result<PromoteOutcome, String> {
        if memory_ids.is_empty() {
            return Err("promotion requires at least one verified source memory_id".to_owned());
        }
        let mut verified_items = Vec::new();
        for mid in memory_ids {
            let Some(m) = self.get_memory(mid)? else {
                return Err(format!("source memory not found: {mid}"));
            };
            if m.valid_to.is_some() {
                return Err(format!("cannot promote expired/superseded memory: {mid}"));
            }
            if !matches!(m.origin.as_str(), "tool_verified" | "user_explicit") {
                return Err(format!(
                    "promotion gate blocked: memory '{mid}' has origin '{}' (must be tool_verified or user_explicit)",
                    m.origin
                ));
            }
            verified_items.push(m);
        }

        let scope = verified_items
            .first()
            .map(|m| m.scope.clone())
            .unwrap_or_else(|| "user".to_owned());

        let outcome = self
            .ingest_document(
                "distilled-kb",
                title,
                distilled_markdown,
                "",
                "distilled",
                memory_ids,
            )
            .await?;

        let mut folded_count = 0usize;
        if fold_source_memories {
            let now = Utc::now().to_rfc3339();
            let conn = self.conn.lock().expect("mind sqlite poisoned");
            for m in &verified_items {
                conn.execute(
                    "UPDATE mem_items SET folded_into_doc = ?1, updated_at = ?2 WHERE id = ?3",
                    params![outcome.document.id, now, m.id],
                )
                .map_err(|e| e.to_string())?;
                folded_count += 1;
            }
        }

        // Write a lean pointer memory so hot memory stays compact while preserving instant recall.
        let pointer_res = self
            .write_memory_reconciled(
                &MemoryWriteRequest {
                    scope: MemoryScopeContext {
                        agent_id: actor.to_owned(),
                        is_hub: true,
                        ..Default::default()
                    },
                    target_scope: Some(scope),
                    kind: "procedural".to_owned(),
                    content: format!(
                        "关于《{}》的完整实操与踩坑总结已沉淀至知识库文档 `{}`（由 {} 条实证记忆汇总）。",
                        outcome.document.title,
                        outcome.document.id,
                        verified_items.len()
                    ),
                    origin: "tool_verified".to_owned(),
                    tier: "hot".to_owned(),
                    evidence_quote: Some(format!("kb_doc:{}", outcome.document.id)),
                    pinned: Some(false),
                },
                None,
                actor,
                None,
            )
            .await?;

        Ok(PromoteOutcome {
            document: outcome.document,
            source_memory_ids: memory_ids.to_vec(),
            folded_count,
            pointer_memory_id: pointer_res.item_id,
        })
    }

    /// REVERSE LOOP (`Authoritative Imported KB -> Calibrate Active Memories`):
    /// Finds active memories sharing entities or high similarity with the new authoritative KB doc.
    /// - If a factual mutation/contradiction is detected:
    ///   - Low-authority `inferred` memories are automatically superseded (Truth Priority: imported_kb(85) > inferred(45)).
    ///   - Higher-authority memories open a `kb_vs_memory` entry in `loop_conflicts` for curator/user review!
    async fn calibrate_memories_against_kb_doc(
        &self,
        doc_id: &str,
        title: &str,
        raw_content: &str,
    ) -> Result<(usize, usize), String> {
        let doc_vec = self
            .embedder
            .embed(&format!("{title}\n{raw_content}"))
            .await;
        let doc_entities: HashSet<String> =
            extract_entities_from_text(&format!("{title}\n{raw_content}"))
                .into_iter()
                .map(|(n, _)| n.to_ascii_lowercase())
                .collect();
        let active_mems = self.list_memories(None, false, 300)?;
        let now = Utc::now().to_rfc3339();

        let mut conflicts_opened = 0usize;
        let mut auto_superseded = 0usize;

        let core_active_mems = self
            .core_memory()
            .and_then(|cm| cm.list_records(None, false, 1000).ok())
            .unwrap_or_default();
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        let vec_sim_map: HashMap<String, f32> = if !doc_vec.is_empty() {
            self.search_mem_vec_slab_locked(&conn, &doc_vec, None, false, 0.45, 64)
                .unwrap_or_default()
                .into_iter()
                .collect()
        } else {
            HashMap::new()
        };
        for mem in active_mems {
            if mem.folded_into_doc.is_some() {
                continue;
            }
            let mem_entities: HashSet<String> = extract_entities_from_text(&mem.content)
                .into_iter()
                .map(|(n, _)| n.to_ascii_lowercase())
                .collect();
            let shares_entity = !doc_entities.is_disjoint(&mem_entities);
            let sim = vec_sim_map.get(&mem.id).copied().unwrap_or(0.0);
            if !shares_entity && sim < 0.48 {
                continue;
            }
            if !looks_like_factual_update(&mem.content, raw_content) {
                continue;
            }

            if mem.authority < 85 && !mem.pinned {
                // Imported KB (authority 85) automatically supersedes inferred/observed memory!
                conn.execute(
                    "UPDATE mem_items SET valid_to = ?1, superseded_by = ?2, updated_at = ?1 WHERE id = ?3",
                    params![now, format!("kb:{doc_id}"), mem.id],
                )
                .map_err(|e| e.to_string())?;
                self.vec_cache_mark_mem_inactive(&mem.id);
                auto_superseded += 1;
            } else {
                // High-authority / pinned memory -> open explicit conflict for review (never silently overwrite).
                let cid = format!("conf_{}", Uuid::new_v4().simple());
                let summary = format!(
                    "新导入权威文档《{title}》与现有记忆 [{}] 可能存在事实冲突，请核验。",
                    mem.l0_summary
                );
                conn.execute(
                    "INSERT INTO loop_conflicts (id, kind, memory_id, other_mem_id, doc_id, summary, status, created_at)
                     VALUES (?1, 'kb_vs_memory', ?2, NULL, ?3, ?4, 'open', ?5)",
                    params![cid, mem.id, doc_id, summary, now],
                )
                .map_err(|e| e.to_string())?;
                conflicts_opened += 1;
            }
        }

        // Bridge real Core Memory (`astmora.db`) into the Reverse Loop so imported authoritative
        // KB documents surface factual conflicts against live agent memories.
        for rec in core_active_mems {
            let mem_entities: HashSet<String> = extract_entities_from_text(&rec.content)
                .into_iter()
                .map(|(n, _)| n.to_ascii_lowercase())
                .collect();
            if doc_entities.is_disjoint(&mem_entities) {
                continue;
            }
            if !looks_like_factual_update(&rec.content, raw_content) {
                continue;
            }
            let already_open: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM loop_conflicts WHERE memory_id = ?1 AND doc_id = ?2 AND status = 'open')",
                    params![rec.id, doc_id],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0)
                != 0;
            if already_open {
                continue;
            }
            let cid = format!("conf_{}", Uuid::new_v4().simple());
            let summary = format!(
                "新导入权威文档《{title}》与核心记忆 [{}] 可能存在事实冲突，请核验。",
                summarize_l0(&rec.content, 80)
            );
            conn.execute(
                "INSERT INTO loop_conflicts (id, kind, memory_id, other_mem_id, doc_id, summary, status, created_at)
                 VALUES (?1, 'kb_vs_core_memory', ?2, NULL, ?3, ?4, 'open', ?5)",
                params![cid, rec.id, doc_id, summary, now],
            )
            .map_err(|e| e.to_string())?;
            conflicts_opened += 1;
        }
        Ok((conflicts_opened, auto_superseded))
    }

    pub fn list_conflicts(&self, status: Option<&str>) -> Result<Vec<LoopConflict>, String> {
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        let (sql, bound): (String, Vec<rusqlite::types::Value>) = if let Some(st) = status {
            (
                "SELECT id, kind, memory_id, other_mem_id, doc_id, summary, status, created_at, resolved_at
                 FROM loop_conflicts WHERE status = ?1 ORDER BY created_at DESC LIMIT 100"
                    .to_owned(),
                vec![st.to_owned().into()],
            )
        } else {
            (
                "SELECT id, kind, memory_id, other_mem_id, doc_id, summary, status, created_at, resolved_at
                 FROM loop_conflicts ORDER BY created_at DESC LIMIT 100"
                    .to_owned(),
                Vec::new(),
            )
        };
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(bound), |r| {
                Ok(LoopConflict {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    memory_id: r.get(2)?,
                    other_mem_id: r.get(3)?,
                    doc_id: r.get(4)?,
                    summary: r.get(5)?,
                    status: r.get(6)?,
                    created_at: r.get(7)?,
                    resolved_at: r.get(8)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn resolve_conflict(
        &self,
        conflict_id: &str,
        action: &str,
        actor: &str,
    ) -> Result<Value, String> {
        let now = Utc::now().to_rfc3339();
        let conflict = self
            .list_conflicts(None)?
            .into_iter()
            .find(|c| c.id == conflict_id)
            .ok_or_else(|| format!("conflict not found: {conflict_id}"))?;
        let next_status = match action {
            "supersede_memory" => {
                if conflict.kind == "kb_vs_core_memory"
                    || self.forget_memory(&conflict.memory_id, actor).is_err()
                {
                    if let Some(core_mem) = self.core_memory() {
                        let _ = core_mem.forget_memory(&conflict.memory_id, None);
                    }
                }
                "resolved_superseded"
            }
            "keep_memory" => "resolved_kept",
            _ => "dismissed",
        };
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        conn.execute(
            "UPDATE loop_conflicts SET status = ?1, resolved_at = ?2 WHERE id = ?3",
            params![next_status, now, conflict_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(json!({"ok": true, "conflict_id": conflict_id, "status": next_status}))
    }

    pub fn record_kb_gap(&self, scope: &str, query: &str) -> Result<(), String> {
        let trimmed = query.trim();
        if is_noise_kb_gap_query(trimmed) {
            return Ok(());
        }
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        let existing: Option<String> = conn
            .query_row(
                "SELECT id FROM kb_gaps WHERE scope = ?1 AND lower(query) = lower(?2) AND status = 'open' LIMIT 1",
                params![scope, trimmed],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some(id) = existing {
            conn.execute(
                "UPDATE kb_gaps SET miss_count = miss_count + 1, updated_at = ?1 WHERE id = ?2",
                params![now, id],
            )
            .map_err(|e| e.to_string())?;
        } else {
            let id = format!("gap_{}", Uuid::new_v4().simple());
            conn.execute(
                "INSERT INTO kb_gaps (id, scope, query, miss_count, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 1, 'open', ?4, ?4)",
                params![id, scope, trimmed, now],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn list_kb_gaps(&self, limit: usize) -> Result<Vec<KbGap>, String> {
        let limit = limit.clamp(1, 100) as i64;
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, scope, query, miss_count, status, created_at, updated_at
                 FROM kb_gaps WHERE status = 'open' ORDER BY miss_count DESC, updated_at DESC LIMIT ?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![limit], |r| {
                Ok(KbGap {
                    id: r.get(0)?,
                    scope: r.get(1)?,
                    query: r.get(2)?,
                    miss_count: r.get(3)?,
                    status: r.get(4)?,
                    created_at: r.get(5)?,
                    updated_at: r.get(6)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    // ========================================================================
    // 7. SHARED ENTITY GRAPH & KARPATHY LLM-WIKI EXPORT
    // ========================================================================

    pub fn link_entities_for_source(
        &self,
        source_type: &str,
        source_id: &str,
        scope: &str,
        text: &str,
    ) -> Result<usize, String> {
        let extracted = extract_entities_from_text(text);
        if extracted.is_empty() {
            return Ok(0);
        }
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        let mut entity_ids = Vec::new();
        for (name, etype) in &extracted {
            let norm = name.to_ascii_lowercase();
            let eid: Option<String> = conn
                .query_row(
                    "SELECT id FROM entities WHERE norm_name = ?1 AND scope = ?2",
                    params![norm, scope],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let eid = if let Some(id) = eid {
                conn.execute(
                    "UPDATE entities SET updated_at = ?1 WHERE id = ?2",
                    params![now, id],
                )
                .map_err(|e| e.to_string())?;
                id
            } else {
                let id = format!("ent_{}", Uuid::new_v4().simple());
                conn.execute(
                    "INSERT INTO entities (id, name, norm_name, entity_type, scope, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![id, name, norm, etype, scope, now],
                )
                .map_err(|e| e.to_string())?;
                id
            };
            entity_ids.push(eid);
        }
        let mut links = 0usize;
        if entity_ids.len() == 1 {
            let edge_id = format!("edge_{}", Uuid::new_v4().simple());
            conn.execute(
                "INSERT INTO entity_edges (id, src_entity, relation, dst_entity, source_type, source_id, confidence_tag, valid_from, valid_to, created_at)
                 VALUES (?1, ?2, 'mentioned_in', ?2, ?3, ?4, 'EXTRACTED', ?5, NULL, ?5)",
                params![edge_id, entity_ids[0], source_type, source_id, now],
            )
            .map_err(|e| e.to_string())?;
            links += 1;
        } else {
            let conf_tag = if source_type == "kb" {
                "EXTRACTED"
            } else {
                "INFERRED"
            };
            for i in 0..entity_ids.len().min(6) {
                for j in (i + 1)..entity_ids.len().min(6) {
                    let edge_id = format!("edge_{}", Uuid::new_v4().simple());
                    conn.execute(
                        "INSERT INTO entity_edges (id, src_entity, relation, dst_entity, source_type, source_id, confidence_tag, valid_from, valid_to, created_at)
                         VALUES (?1, ?2, 'co_occurs', ?3, ?4, ?5, ?6, ?7, NULL, ?7)",
                        params![edge_id, entity_ids[i], entity_ids[j], source_type, source_id, conf_tag, now],
                    )
                    .map_err(|e| e.to_string())?;
                    links += 1;
                }
            }
        }
        Ok(links)
    }

    pub fn graph_neighbors(&self, entity_query: &str, limit: usize) -> Result<Value, String> {
        let norm = entity_query.trim().to_ascii_lowercase();
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, name, entity_type, scope FROM entities
                 WHERE norm_name LIKE ?1 ORDER BY updated_at DESC LIMIT 10",
            )
            .map_err(|e| e.to_string())?;
        let nodes: Vec<EntityNode> = stmt
            .query_map(params![format!("%{norm}%")], |r| {
                Ok(EntityNode {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    entity_type: r.get(2)?,
                    scope: r.get(3)?,
                })
            })
            .map_err(|e| e.to_string())?
            .flatten()
            .collect();
        let mut node_map: HashMap<String, EntityNode> =
            nodes.into_iter().map(|n| (n.id.clone(), n)).collect();
        let seed_ids: Vec<String> = node_map.keys().cloned().collect();
        let mut edges = Vec::new();
        let mut seen_edges: HashSet<String> = HashSet::new();
        for nid in &seed_ids {
            let mut estmt = conn
                .prepare(
                    "SELECT id, src_entity, relation, dst_entity, source_type, source_id, confidence_tag, valid_from, valid_to
                     FROM entity_edges WHERE (src_entity = ?1 OR dst_entity = ?1) AND valid_to IS NULL LIMIT ?2",
                )
                .map_err(|e| e.to_string())?;
            let found = estmt
                .query_map(params![nid, limit.clamp(1, 30) as i64], |r| {
                    Ok(EntityEdge {
                        id: r.get(0)?,
                        src_entity: r.get(1)?,
                        relation: r.get(2)?,
                        dst_entity: r.get(3)?,
                        source_type: r.get(4)?,
                        source_id: r.get(5)?,
                        confidence_tag: r.get(6)?,
                        valid_from: r.get(7)?,
                        valid_to: r.get(8)?,
                    })
                })
                .map_err(|e| e.to_string())?;
            for e in found.flatten() {
                if seen_edges.insert(e.id.clone()) {
                    edges.push(e);
                }
            }
        }
        // Hydrate any endpoint entity nodes referenced by edges so graph UI has labels for every node
        let missing_ids: Vec<String> = edges
            .iter()
            .flat_map(|e| [e.src_entity.clone(), e.dst_entity.clone()])
            .filter(|id| !node_map.contains_key(id))
            .collect();
        for mid in missing_ids {
            if let Ok(Some(node)) = conn
                .query_row(
                    "SELECT id, name, entity_type, scope FROM entities WHERE id = ?1",
                    params![mid],
                    |r| {
                        Ok(EntityNode {
                            id: r.get(0)?,
                            name: r.get(1)?,
                            entity_type: r.get(2)?,
                            scope: r.get(3)?,
                        })
                    },
                )
                .optional()
            {
                node_map.insert(node.id.clone(), node);
            }
        }
        let all_nodes: Vec<EntityNode> = node_map.into_values().collect();
        Ok(json!({"entities": all_nodes, "edges": edges}))
    }

    /// Export the structured SQLite truth into a human-readable Karpathy-style LLM Wiki directory
    /// (`README.md`, `memory/`, `kb/imported/`, `kb/distilled/`, `entities/` with `[[wikilinks]]`).
    pub fn export_llm_wiki(&self, out_dir: &Path) -> Result<Value, String> {
        std::fs::create_dir_all(out_dir.join("memory")).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(out_dir.join("kb/imported")).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(out_dir.join("kb/distilled")).map_err(|e| e.to_string())?;

        let memories = self.list_memories(None, false, 500)?;
        let mut by_scope: HashMap<String, Vec<&MemoryItem>> = HashMap::new();
        for m in &memories {
            by_scope.entry(m.scope.clone()).or_default().push(m);
        }
        let mut exported_files = 0usize;
        for (scope, items) in &by_scope {
            let safe = scope.replace([':', '/', '\\'], "_");
            let mut md = format!("# Memory ({scope})\n\n");
            for m in items {
                let pin = if m.pinned { "★ " } else { "" };
                md.push_str(&format!(
                    "- {pin}**[{} · {}]** {} _(id: `{}`)_\n",
                    m.kind, m.origin, m.content, m.id
                ));
            }
            std::fs::write(out_dir.join("memory").join(format!("{safe}.md")), md)
                .map_err(|e| e.to_string())?;
            exported_files += 1;
        }

        let docs = self.list_documents(None, false)?;
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        for doc in &docs {
            let raw: String = conn
                .query_row(
                    "SELECT raw_content FROM kb_documents WHERE id = ?1",
                    params![doc.id],
                    |r| r.get(0),
                )
                .unwrap_or_default();
            let sub = if doc.authority == "distilled" {
                "kb/distilled"
            } else {
                "kb/imported"
            };
            let safe_title: String = doc
                .title
                .chars()
                .map(|c| {
                    if c.is_alphanumeric() || c == '-' || c == '_' {
                        c
                    } else {
                        '_'
                    }
                })
                .take(48)
                .collect();
            let header = format!(
                "---\nid: {}\ncollection: {}\nauthority: {}\nversion: {}\nstatus: {}\n---\n\n",
                doc.id, doc.collection_id, doc.authority, doc.version, doc.status
            );
            std::fs::write(
                out_dir.join(sub).join(format!(
                    "{safe_title}_{}.md",
                    &doc.id[..8.min(doc.id.len())]
                )),
                format!("{header}{raw}"),
            )
            .map_err(|e| e.to_string())?;
            exported_files += 1;
        }
        drop(conn);

        let stats = self.stats()?;
        let index = format!(
            "# Astmora Mind Wiki Export\n\n- Active Memories: {}\n- Active KB Docs: {} (Distilled: {})\n- Open Conflicts: {}\n",
            stats.active_memories, stats.kb_active_docs, stats.kb_distilled_docs, stats.open_conflicts
        );
        std::fs::write(out_dir.join("README.md"), index).map_err(|e| e.to_string())?;
        if let Ok(report) = self.generate_mind_report() {
            let _ = std::fs::write(out_dir.join("MIND_REPORT.md"), report.markdown);
            exported_files += 1;
        }
        Ok(json!({
            "ok": true,
            "out_dir": out_dir.display().to_string(),
            "exported_files": exported_files + 1,
        }))
    }

    /// Re-embed stored KB sections, media assets, and legacy mind memories whose vector dimension
    /// differs from the active embedder (e.g. upgrading 256d local vectors to 2560d Qwen3-Embedding-4B).
    /// Preserves `[collection_id · source_path]` path-context parity with `ingest_document` and uses
    /// chunked `embed_batch` + batched SQLite transactions for 5-10x faster reindexing.
    pub async fn reindex_vectors(&self, force: bool) -> Result<Value, String> {
        let probe = self.embedder.embed("vector dimension probe").await;
        if probe.is_empty() {
            return Err("active embedder returned empty vector".to_owned());
        }
        let target_dim = probe.len() as i64;
        let model_key = self.embedder.model_key().to_owned();
        let now = Utc::now().to_rfc3339();

        // 1. Collect active KB sections needing reindex (skip superseded docs; check both dim & model_key).
        let kb_targets: Vec<(String, String, String)> = {
            let conn = self.conn.lock().expect("library sqlite poisoned");
            let sql = if force {
                "SELECT s.id, s.doc_id, COALESCE(d.collection_id, ''), COALESCE(d.source_path, ''), COALESCE(d.title, ''), COALESCE(s.heading_path, ''), COALESCE(s.content, '')
                 FROM kb_sections s
                 JOIN kb_documents d ON d.id = s.doc_id
                 WHERE d.status = 'active' AND LOWER(d.collection_id) != 'agent-sessions'"
            } else {
                "SELECT s.id, s.doc_id, COALESCE(d.collection_id, ''), COALESCE(d.source_path, ''), COALESCE(d.title, ''), COALESCE(s.heading_path, ''), COALESCE(s.content, '')
                 FROM kb_sections s
                 JOIN kb_documents d ON d.id = s.doc_id
                 LEFT JOIN kb_vectors v ON v.section_id = s.id
                 WHERE d.status = 'active' AND LOWER(d.collection_id) != 'agent-sessions' AND (v.dim IS NULL OR v.dim != ?1 OR (v.model_key != '' AND v.model_key != ?2))"
            };
            let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
            let mapper = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(String, String, String)> {
                let sec_id: String = r.get(0)?;
                let doc_id: String = r.get(1)?;
                let col_id: String = r.get(2)?;
                let src_path: String = r.get(3)?;
                let title: String = r.get(4)?;
                let heading: String = r.get(5)?;
                let content: String = r.get(6)?;
                let path_ctx = format_kb_path_context(&col_id, src_path.trim());
                let text = format!("[{path_ctx}] {title} | {heading} | {content}");
                Ok((sec_id, doc_id, text))
            };
            let mut rows_out = Vec::new();
            if force {
                let iter = stmt.query_map([], mapper).map_err(|e| e.to_string())?;
                for row in iter.flatten() {
                    if !row.2.trim().is_empty() {
                        rows_out.push(row);
                    }
                }
            } else {
                let iter = stmt
                    .query_map(params![target_dim, model_key], mapper)
                    .map_err(|e| e.to_string())?;
                for row in iter.flatten() {
                    if !row.2.trim().is_empty() {
                        rows_out.push(row);
                    }
                }
            }
            rows_out
        };

        let mut kb_reindexed = 0usize;
        for chunk in kb_targets.chunks(32) {
            let texts: Vec<String> = chunk.iter().map(|(_, _, t)| t.clone()).collect();
            let vecs = self.embedder.embed_batch(&texts).await;
            let mut conn = self.conn.lock().expect("library sqlite poisoned");
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            for ((sec_id, doc_id, _), vec) in chunk.iter().zip(vecs.iter()) {
                if vec.is_empty() {
                    continue;
                }
                tx.execute(
                    "INSERT INTO kb_vectors (section_id, doc_id, model_key, dim, vec_blob, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(section_id) DO UPDATE SET doc_id = excluded.doc_id, model_key = excluded.model_key, dim = excluded.dim, vec_blob = excluded.vec_blob, updated_at = excluded.updated_at",
                    params![sec_id, doc_id, model_key, vec.len() as i64, encode_vec_bytes(vec), now],
                )
                .map_err(|e| e.to_string())?;
                kb_reindexed += 1;
            }
            tx.commit().map_err(|e| e.to_string())?;
        }

        // 2. Collect media assets needing reindex.
        let media_targets: Vec<(String, String)> = {
            let conn = self.conn.lock().expect("library sqlite poisoned");
            let sql = if force {
                "SELECT a.id, COALESCE(a.title, '') || ' ' || COALESCE(a.filename, '') || ' ' || COALESCE(a.caption, '') || ' ' || COALESCE(a.ocr_text, '') || ' ' || COALESCE(a.tags_json, '')
                 FROM media_assets a
                 WHERE a.trashed_at IS NULL"
            } else {
                "SELECT a.id, COALESCE(a.title, '') || ' ' || COALESCE(a.filename, '') || ' ' || COALESCE(a.caption, '') || ' ' || COALESCE(a.ocr_text, '') || ' ' || COALESCE(a.tags_json, '')
                 FROM media_assets a
                 LEFT JOIN media_vectors v ON v.asset_id = a.id
                 WHERE a.trashed_at IS NULL AND (v.dim IS NULL OR v.dim != ?1 OR (v.model_key != '' AND v.model_key != ?2))"
            };
            let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
            let mut rows_out = Vec::new();
            if force {
                let iter = stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .map_err(|e| e.to_string())?;
                for row in iter.flatten() {
                    if !row.1.trim().is_empty() {
                        rows_out.push(row);
                    }
                }
            } else {
                let iter = stmt
                    .query_map(params![target_dim, model_key], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })
                    .map_err(|e| e.to_string())?;
                for row in iter.flatten() {
                    if !row.1.trim().is_empty() {
                        rows_out.push(row);
                    }
                }
            }
            rows_out
        };

        let mut media_reindexed = 0usize;
        for chunk in media_targets.chunks(32) {
            let texts: Vec<String> = chunk.iter().map(|(_, t)| t.trim().to_owned()).collect();
            let vecs = self.embedder.embed_batch(&texts).await;
            let mut conn = self.conn.lock().expect("library sqlite poisoned");
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            for ((asset_id, _), vec) in chunk.iter().zip(vecs.iter()) {
                if vec.is_empty() {
                    continue;
                }
                tx.execute(
                    "INSERT INTO media_vectors (asset_id, model_key, dim, vec_blob, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(asset_id) DO UPDATE SET model_key = excluded.model_key, dim = excluded.dim, vec_blob = excluded.vec_blob, updated_at = excluded.updated_at",
                    params![asset_id, model_key, vec.len() as i64, encode_vec_bytes(vec), now],
                )
                .map_err(|e| e.to_string())?;
                media_reindexed += 1;
            }
            tx.commit().map_err(|e| e.to_string())?;
        }

        // 3. Collect internal mind memories if any exist.
        let mem_targets: Vec<(String, String)> = {
            let conn = self.conn.lock().expect("library sqlite poisoned");
            let sql = if force {
                "SELECT m.id, m.content FROM mem_items m WHERE m.valid_to IS NULL"
            } else {
                "SELECT m.id, m.content FROM mem_items m LEFT JOIN mem_vectors v ON v.item_id = m.id WHERE m.valid_to IS NULL AND (v.dim IS NULL OR v.dim != ?1 OR (v.model_key != '' AND v.model_key != ?2))"
            };
            let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
            let mut rows_out = Vec::new();
            if force {
                let iter = stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .map_err(|e| e.to_string())?;
                for row in iter.flatten() {
                    if !row.1.trim().is_empty() {
                        rows_out.push(row);
                    }
                }
            } else {
                let iter = stmt
                    .query_map(params![target_dim, model_key], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })
                    .map_err(|e| e.to_string())?;
                for row in iter.flatten() {
                    if !row.1.trim().is_empty() {
                        rows_out.push(row);
                    }
                }
            }
            rows_out
        };

        let mut mem_reindexed = 0usize;
        for chunk in mem_targets.chunks(32) {
            let texts: Vec<String> = chunk.iter().map(|(_, c)| c.trim().to_owned()).collect();
            let vecs = self.embedder.embed_batch(&texts).await;
            let mut conn = self.conn.lock().expect("library sqlite poisoned");
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            for ((item_id, _), vec) in chunk.iter().zip(vecs.iter()) {
                if vec.is_empty() {
                    continue;
                }
                tx.execute(
                    "INSERT INTO mem_vectors (item_id, model_key, dim, vec_blob, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(item_id) DO UPDATE SET model_key = excluded.model_key, dim = excluded.dim, vec_blob = excluded.vec_blob, updated_at = excluded.updated_at",
                    params![item_id, model_key, vec.len() as i64, encode_vec_bytes(vec), now],
                )
                .map_err(|e| e.to_string())?;
                mem_reindexed += 1;
            }
            tx.commit().map_err(|e| e.to_string())?;
        }

        if kb_reindexed > 0 {
            self.vec_cache_invalidate_kb();
        }
        if media_reindexed > 0 {
            self.vec_cache_invalidate_media();
        }
        if mem_reindexed > 0 {
            self.vec_cache_invalidate_mem();
        }

        Ok(json!({
            "ok": true,
            "embedder": self.embedder.mode_label(),
            "model_key": model_key,
            "target_dim": target_dim,
            "kb_sections_reindexed": kb_reindexed,
            "media_assets_reindexed": media_reindexed,
            "memories_reindexed": mem_reindexed,
        }))
    }

    // ========================================================================
    // In-Memory Contiguous SQ8 / F32 Vector Slab Index Helpers
    // ========================================================================

    fn vec_cache_invalidate_kb(&self) {
        if let Ok(mut cache) = self.vec_cache.lock() {
            cache.kb_slabs.clear();
        }
    }

    fn vec_cache_invalidate_mem(&self) {
        if let Ok(mut cache) = self.vec_cache.lock() {
            cache.mem_slabs.clear();
        }
    }

    pub(crate) fn vec_cache_invalidate_media(&self) {
        if let Ok(mut cache) = self.vec_cache.lock() {
            cache.media_slabs.clear();
        }
    }

    pub(crate) fn vec_cache_upsert_media(
        &self,
        model_key: &str,
        asset_id: &str,
        meta: MediaVecMeta,
        vec: &[f32],
    ) {
        if vec.is_empty() {
            return;
        }
        if let Ok(mut cache) = self.vec_cache.lock() {
            for ((mk, dim), entry) in cache.media_slabs.iter_mut() {
                if mk == model_key && *dim == vec.len() {
                    entry.slab.upsert_f32(asset_id.to_owned(), meta.clone(), vec);
                } else {
                    entry.slab.remove(asset_id);
                }
            }
        }
    }

    fn vec_cache_remove_kb_doc(&self, doc_id: &str) {
        if let Ok(mut cache) = self.vec_cache.lock() {
            for entry in cache.kb_slabs.values_mut() {
                entry.slab.retain(|_, meta| meta.doc_id != doc_id);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn vec_cache_upsert_kb_sections(
        &self,
        model_key: &str,
        doc_id: &str,
        collection_id: &str,
        col_scope: &str,
        source_path: &str,
        sections: &[KbSection],
        vecs: &[Vec<f32>],
    ) {
        if let Ok(mut cache) = self.vec_cache.lock() {
            for (sec, vec) in sections.iter().zip(vecs.iter()) {
                if vec.is_empty() {
                    continue;
                }
                let key = (model_key.to_owned(), vec.len());
                if let Some(entry) = cache.kb_slabs.get_mut(&key) {
                    entry.slab.upsert_f32(
                        sec.id.clone(),
                        KbVecMeta {
                            doc_id: doc_id.to_owned(),
                            collection_id: collection_id.to_owned(),
                            col_scope: col_scope.to_owned(),
                            source_path: source_path.to_owned(),
                        },
                        vec,
                    );
                }
            }
        }
    }

    fn vec_cache_upsert_mem(
        &self,
        model_key: &str,
        id: &str,
        scope: &str,
        active: bool,
        vec: &[f32],
    ) {
        if vec.is_empty() {
            return;
        }
        if let Ok(mut cache) = self.vec_cache.lock() {
            for ((mk, dim), entry) in cache.mem_slabs.iter_mut() {
                if mk == model_key && *dim == vec.len() {
                    entry.slab.upsert_f32(
                        id.to_owned(),
                        MemVecMeta {
                            scope: scope.to_owned(),
                            active,
                        },
                        vec,
                    );
                } else {
                    entry.slab.remove(id);
                }
            }
        }
    }

    fn vec_cache_mark_mem_inactive(&self, id: &str) {
        if let Ok(mut cache) = self.vec_cache.lock() {
            for entry in cache.mem_slabs.values_mut() {
                entry.slab.update_meta(id, |m| {
                    m.active = false;
                });
            }
        }
    }

    fn vec_cache_update_mem_scope(&self, id: &str, new_scope: &str) {
        if let Ok(mut cache) = self.vec_cache.lock() {
            for entry in cache.mem_slabs.values_mut() {
                entry.slab.update_meta(id, |m| {
                    m.scope = new_scope.to_owned();
                });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn search_kb_vec_slab_locked(
        &self,
        conn: &Connection,
        query_vec: &[f32],
        collection_id: Option<&str>,
        path_prefix: Option<&str>,
        allowed_col_scopes: Option<&[String]>,
        exclude_collections: &[&str],
        own_session_prefix: Option<&str>,
        min_cos: f32,
        limit: usize,
    ) -> Result<Vec<(String, f32)>, String> {
        let dim = query_vec.len();
        if dim == 0 || limit == 0 {
            return Ok(Vec::new());
        }
        let model_key = self.embedder.model_key().to_owned();
        let cache_key = (model_key.clone(), dim);
        let data_ver = sqlite_data_version(conn);
        let needs_load = {
            let cache = self.vec_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache
                .kb_slabs
                .get(&cache_key)
                .is_none_or(|c| c.data_version != data_ver)
        };
        if needs_load {
            let mut stmt = conn
                .prepare(
                    "SELECT v.section_id, v.doc_id, d.collection_id, c.scope, d.source_path, v.vec_blob
                     FROM kb_vectors v
                     JOIN kb_documents d ON d.id = v.doc_id
                     JOIN kb_collections c ON c.id = d.collection_id
                     WHERE d.status = 'active'
                       AND v.dim = ?1
                       AND (v.model_key = ?2 OR v.model_key = '')",
                )
                .map_err(|e| format!("prepare kb vec slab load: {e}"))?;
            let rows = stmt
                .query_map(params![dim as i64, model_key], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, Vec<u8>>(5)?,
                    ))
                })
                .map_err(|e| format!("exec kb vec slab load: {e}"))?;
            let mut slab = VectorSlab::new(dim);
            for item in rows.flatten() {
                let (sid, doc_id, col_id, col_scope, src_path, blob) = item;
                slab.upsert_le_bytes(
                    sid,
                    KbVecMeta {
                        doc_id,
                        collection_id: col_id,
                        col_scope,
                        source_path: src_path,
                    },
                    &blob,
                );
            }
            let mut cache = self.vec_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.kb_slabs.insert(
                cache_key.clone(),
                CachedKbSlab {
                    data_version: data_ver,
                    slab,
                },
            );
        }

        let norm_prefix = path_prefix
            .map(|p| p.trim().trim_start_matches('/').to_ascii_lowercase())
            .filter(|p| !p.is_empty());

        let (coarse_hits, is_sq8) = {
            let cache = self.vec_cache.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = cache.kb_slabs.get(&cache_key) else {
                return Ok(Vec::new());
            };
            let is_sq8 = entry.slab.is_sq8();
            let oversample = if is_sq8 {
                (limit * 4).clamp(48, 128)
            } else {
                limit
            };
            let coarse_min = if is_sq8 {
                (min_cos - 0.04).max(0.0)
            } else {
                min_cos
            };
            let hits = entry
                .slab
                .search_filtered(query_vec, oversample, coarse_min, |meta| {
                    if let Some(cid) = collection_id {
                        if meta.collection_id != cid {
                            return false;
                        }
                    }
                    if exclude_collections
                        .iter()
                        .any(|ex| *ex == meta.collection_id)
                    {
                        return false;
                    }
                    if let Some(scopes) = allowed_col_scopes {
                        if !scopes.is_empty() && !scopes.iter().any(|s| s == &meta.col_scope) {
                            return false;
                        }
                    }
                    if let Some(sess_pfx) = own_session_prefix {
                        if meta.collection_id == "agent-sessions"
                            && !meta.source_path.to_ascii_lowercase().starts_with(sess_pfx)
                        {
                            return false;
                        }
                    }
                    if let Some(ref pfx) = norm_prefix {
                        if !meta.source_path.to_ascii_lowercase().starts_with(pfx) {
                            return false;
                        }
                    }
                    true
                });
            (hits, is_sq8)
        };

        if coarse_hits.is_empty() || !is_sq8 {
            return Ok(coarse_hits);
        }

        // Exact f32 rerank over coarse top-K in ONE batched SQLite PK lookup (zero Vec<f32> alloc).
        let mut bound: Vec<rusqlite::types::Value> = Vec::with_capacity(coarse_hits.len());
        let ph: Vec<String> = coarse_hits
            .iter()
            .map(|(sid, _)| {
                bound.push(sid.clone().into());
                format!("?{}", bound.len())
            })
            .collect();
        let sql = format!(
            "SELECT section_id, vec_blob FROM kb_vectors WHERE section_id IN ({})",
            ph.join(", ")
        );
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let mut exact: Vec<(String, f32)> = stmt
            .query_map(rusqlite::params_from_iter(bound), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
            })
            .map_err(|e| e.to_string())?
            .flatten()
            .filter_map(|(sid, blob)| {
                let cos = cosine_similarity_f32_le_bytes(query_vec, &blob);
                (cos >= min_cos).then_some((sid, cos))
            })
            .collect();
        exact.sort_by(|a, b| b.1.total_cmp(&a.1));
        exact.truncate(limit);
        Ok(exact)
    }

    fn search_mem_vec_slab_locked(
        &self,
        conn: &Connection,
        query_vec: &[f32],
        allowed_scopes: Option<&[String]>,
        include_historical: bool,
        min_cos: f32,
        limit: usize,
    ) -> Result<Vec<(String, f32)>, String> {
        let dim = query_vec.len();
        if dim == 0 || limit == 0 {
            return Ok(Vec::new());
        }
        let model_key = self.embedder.model_key().to_owned();
        let cache_key = (model_key.clone(), dim);
        let data_ver = sqlite_data_version(conn);
        let needs_load = {
            let cache = self.vec_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache
                .mem_slabs
                .get(&cache_key)
                .is_none_or(|c| c.data_version != data_ver)
        };
        if needs_load {
            let mut stmt = conn
                .prepare(
                    "SELECT v.item_id, m.scope, m.valid_to IS NULL, v.vec_blob
                     FROM mem_vectors v
                     JOIN mem_items m ON m.id = v.item_id
                     WHERE v.dim = ?1 AND (v.model_key = ?2 OR v.model_key = '')",
                )
                .map_err(|e| format!("prepare mem vec slab load: {e}"))?;
            let rows = stmt
                .query_map(params![dim as i64, model_key], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)? != 0,
                        r.get::<_, Vec<u8>>(3)?,
                    ))
                })
                .map_err(|e| format!("exec mem vec slab load: {e}"))?;
            let mut slab = VectorSlab::new(dim);
            for item in rows.flatten() {
                let (id, scope, active, blob) = item;
                slab.upsert_le_bytes(id, MemVecMeta { scope, active }, &blob);
            }
            let mut cache = self.vec_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.mem_slabs.insert(
                cache_key.clone(),
                CachedMemSlab {
                    data_version: data_ver,
                    slab,
                },
            );
        }

        let (coarse_hits, is_sq8) = {
            let cache = self.vec_cache.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = cache.mem_slabs.get(&cache_key) else {
                return Ok(Vec::new());
            };
            let is_sq8 = entry.slab.is_sq8();
            let oversample = if is_sq8 {
                (limit * 4).clamp(48, 128)
            } else {
                limit
            };
            let coarse_min = if is_sq8 {
                (min_cos - 0.04).max(0.0)
            } else {
                min_cos
            };
            let hits = entry
                .slab
                .search_filtered(query_vec, oversample, coarse_min, |meta| {
                    if !include_historical && !meta.active {
                        return false;
                    }
                    if let Some(scopes) = allowed_scopes {
                        if !scopes.is_empty() && !scopes.iter().any(|s| s == &meta.scope) {
                            return false;
                        }
                    }
                    true
                });
            (hits, is_sq8)
        };

        if coarse_hits.is_empty() || !is_sq8 {
            return Ok(coarse_hits);
        }

        let mut bound: Vec<rusqlite::types::Value> = Vec::with_capacity(coarse_hits.len());
        let ph: Vec<String> = coarse_hits
            .iter()
            .map(|(id, _)| {
                bound.push(id.clone().into());
                format!("?{}", bound.len())
            })
            .collect();
        let sql = format!(
            "SELECT item_id, vec_blob FROM mem_vectors WHERE item_id IN ({})",
            ph.join(", ")
        );
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let mut exact: Vec<(String, f32)> = stmt
            .query_map(rusqlite::params_from_iter(bound), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
            })
            .map_err(|e| e.to_string())?
            .flatten()
            .filter_map(|(id, blob)| {
                let cos = cosine_similarity_f32_le_bytes(query_vec, &blob);
                (cos >= min_cos).then_some((id, cos))
            })
            .collect();
        exact.sort_by(|a, b| b.1.total_cmp(&a.1));
        exact.truncate(limit);
        Ok(exact)
    }

    /// Contiguous in-memory SQ8/F32 slab search for `media_vectors` (eliminates full-table BLOB scans).
    pub(crate) fn search_media_vec_slab_locked(
        &self,
        conn: &Connection,
        query_vec: &[f32],
        include_private: bool,
        min_cos: f32,
        limit: usize,
    ) -> Result<Vec<(String, f32)>, String> {
        let dim = query_vec.len();
        if dim == 0 || limit == 0 {
            return Ok(Vec::new());
        }
        let model_key = self.embedder.model_key().to_owned();
        let cache_key = (model_key.clone(), dim);
        let data_ver = sqlite_data_version(conn);
        let needs_load = {
            let cache = self.vec_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache
                .media_slabs
                .get(&cache_key)
                .is_none_or(|c| c.data_version != data_ver)
        };
        if needs_load {
            let mut stmt = conn
                .prepare(
                    "SELECT v.asset_id, a.space,
                            COALESCE(a.agent_visible_override, l.agent_visible, 0),
                            a.triage_status = 'trashed',
                            v.vec_blob
                     FROM media_vectors v
                     JOIN media_assets a ON a.id = v.asset_id
                     JOIN media_libraries l ON l.id = a.library_id
                     WHERE v.dim = ?1 AND (v.model_key = ?2 OR v.model_key = '')",
                )
                .map_err(|e| format!("prepare media vec slab load: {e}"))?;
            let rows = stmt
                .query_map(params![dim as i64, model_key], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)? != 0,
                        r.get::<_, i64>(3)? != 0,
                        r.get::<_, Vec<u8>>(4)?,
                    ))
                })
                .map_err(|e| format!("exec media vec slab load: {e}"))?;
            let mut slab = VectorSlab::new(dim);
            for (aid, space, agent_visible, trashed, blob) in rows.flatten() {
                slab.upsert_le_bytes(
                    aid,
                    MediaVecMeta {
                        space,
                        agent_visible,
                        trashed,
                    },
                    &blob,
                );
            }
            let mut cache = self.vec_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.media_slabs.insert(
                cache_key.clone(),
                CachedMediaSlab {
                    data_version: data_ver,
                    slab,
                },
            );
        }

        let (coarse_hits, is_sq8) = {
            let cache = self.vec_cache.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = cache.media_slabs.get(&cache_key) else {
                return Ok(Vec::new());
            };
            let is_sq8 = entry.slab.is_sq8();
            let oversample = if is_sq8 {
                (limit * 4).clamp(32, 96)
            } else {
                limit
            };
            let coarse_min = if is_sq8 {
                (min_cos - 0.04).max(0.0)
            } else {
                min_cos
            };
            let hits = entry
                .slab
                .search_filtered(query_vec, oversample, coarse_min, |meta| {
                    if meta.trashed {
                        return false;
                    }
                    if !include_private && !(meta.agent_visible || meta.space == "work") {
                        return false;
                    }
                    true
                });
            (hits, is_sq8)
        };

        if coarse_hits.is_empty() || !is_sq8 {
            return Ok(coarse_hits);
        }

        let mut bound: Vec<rusqlite::types::Value> = Vec::with_capacity(coarse_hits.len());
        let ph: Vec<String> = coarse_hits
            .iter()
            .map(|(id, _)| {
                bound.push(id.clone().into());
                format!("?{}", bound.len())
            })
            .collect();
        let sql = format!(
            "SELECT asset_id, vec_blob FROM media_vectors WHERE asset_id IN ({})",
            ph.join(", ")
        );
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let mut exact: Vec<(String, f32)> = stmt
            .query_map(rusqlite::params_from_iter(bound), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
            })
            .map_err(|e| e.to_string())?
            .flatten()
            .filter_map(|(id, blob)| {
                let cos = cosine_similarity_f32_le_bytes(query_vec, &blob);
                (cos >= min_cos).then_some((id, cos))
            })
            .collect();
        exact.sort_by(|a, b| b.1.total_cmp(&a.1));
        exact.truncate(limit);
        Ok(exact)
    }

    // ========================================================================
    // Internal SQLite Helpers
    // ========================================================================

    #[allow(clippy::too_many_arguments)]
    fn reindex_mem_fts_and_vec_locked(
        conn: &Connection,
        id: &str,
        scope: &str,
        kind: &str,
        content: &str,
        model_key: &str,
        vec: &[f32],
        now: &str,
    ) -> Result<(), String> {
        conn.execute("DELETE FROM mem_items_fts WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        let tokens = tokenize_for_fts(content);
        if !tokens.is_empty() {
            conn.execute(
                "INSERT INTO mem_items_fts (id, scope, kind, content_tokens) VALUES (?1, ?2, ?3, ?4)",
                params![id, scope, kind, tokens],
            )
            .map_err(|e| e.to_string())?;
        }
        if !vec.is_empty() {
            conn.execute(
                "INSERT INTO mem_vectors (item_id, model_key, dim, vec_blob, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(item_id) DO UPDATE SET model_key = excluded.model_key, dim = excluded.dim, vec_blob = excluded.vec_blob, updated_at = excluded.updated_at",
                params![id, model_key, vec.len() as i64, encode_vec_bytes(vec), now],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    #[allow(dead_code)]
    fn cosine_against_mem_locked(conn: &Connection, mem_id: &str, query_vec: &[f32]) -> f32 {
        let blob: Option<Vec<u8>> = conn
            .query_row(
                "SELECT vec_blob FROM mem_vectors WHERE item_id = ?1",
                params![mem_id],
                |r| r.get(0),
            )
            .optional()
            .unwrap_or(None);
        match blob {
            Some(b) => cosine_similarity_f32_le_bytes(query_vec, &b),
            None => 0.0,
        }
    }

    #[allow(dead_code)]
    fn cosine_against_kb_locked(conn: &Connection, section_id: &str, query_vec: &[f32]) -> f32 {
        let blob: Option<Vec<u8>> = conn
            .query_row(
                "SELECT vec_blob FROM kb_vectors WHERE section_id = ?1",
                params![section_id],
                |r| r.get(0),
            )
            .optional()
            .unwrap_or(None);
        match blob {
            Some(b) => cosine_similarity_f32_le_bytes(query_vec, &b),
            None => 0.0,
        }
    }

    /// Cross-layer bridge: when reading a KB document, surface high-confidence active memories
    /// sharing any entity with that document (bridging both Core Memory `astmora.db` and legacy `mem_items`).
    fn memory_caveats_for_doc_locked(
        conn: &Connection,
        doc_id: &str,
        core_memory: Option<&MemoryStore>,
    ) -> Vec<String> {
        let mut out: Vec<String> = conn
            .prepare(
                "SELECT DISTINCT m.l0_summary
                 FROM entity_edges kb_e
                 JOIN entity_edges mem_e
                   ON (
                        mem_e.src_entity IN (kb_e.src_entity, kb_e.dst_entity)
                     OR mem_e.dst_entity IN (kb_e.src_entity, kb_e.dst_entity)
                   )
                 JOIN mem_items m ON m.id = mem_e.source_id
                 WHERE kb_e.source_type = 'kb' AND kb_e.source_id = ?1 AND kb_e.valid_to IS NULL
                   AND mem_e.source_type = 'memory' AND mem_e.valid_to IS NULL
                   AND m.valid_to IS NULL AND m.folded_into_doc IS NULL
                   AND m.authority >= 85
                 ORDER BY m.pinned DESC, m.updated_at DESC
                 LIMIT 3",
            )
            .ok()
            .and_then(|mut stmt| {
                stmt.query_map(params![doc_id], |r| r.get::<_, String>(0))
                    .ok()
                    .map(|iter| iter.flatten().collect())
            })
            .unwrap_or_default();

        if out.len() >= 3 {
            return out;
        }
        let Some(cm) = core_memory else {
            return out;
        };
        let doc_entity_names: Vec<String> = conn
            .prepare(
                "SELECT DISTINCT n.norm_name
                 FROM entity_edges e
                 JOIN entities n ON (n.id = e.src_entity OR n.id = e.dst_entity)
                 WHERE e.source_type = 'kb' AND e.source_id = ?1 AND e.valid_to IS NULL
                 LIMIT 16",
            )
            .ok()
            .and_then(|mut stmt| {
                stmt.query_map(params![doc_id], |r| r.get::<_, String>(0))
                    .ok()
                    .map(|iter| iter.flatten().collect())
            })
            .unwrap_or_default();
        if doc_entity_names.is_empty() {
            return out;
        }
        if let Ok(core_recs) = cm.list_records(None, false, 300) {
            for rec in core_recs {
                if out.len() >= 3 {
                    break;
                }
                if !rec.pinned && rec.kind != "rule" && rec.confidence < 0.85 {
                    continue;
                }
                let hay = format!("{} {}", rec.content, rec.tags.join(" ")).to_ascii_lowercase();
                if doc_entity_names
                    .iter()
                    .any(|ent| ent.len() >= 3 && hay.contains(ent.as_str()))
                {
                    let summary = summarize_l0(&rec.content, 160);
                    if !summary.is_empty() && !out.contains(&summary) {
                        out.push(summary);
                    }
                }
            }
        }
        out
    }

    fn cascade_invalidate_kb_locked(
        conn: &Connection,
        source_mem_id: &str,
        now: &str,
    ) -> Result<usize, String> {
        let affected = conn
            .execute(
                "UPDATE kb_documents SET status = 'needs_review', updated_at = ?1
                 WHERE authority = 'distilled' AND status = 'active'
                   AND id IN (SELECT doc_id FROM kb_lineage WHERE source_mem_id = ?2)",
                params![now, source_mem_id],
            )
            .map_err(|e| format!("cascade invalidate kb: {e}"))?;
        Ok(affected)
    }

    fn record_snapshot_locked(
        conn: &Connection,
        actor: &str,
        op_summary: &str,
        before: &Value,
        after: &Value,
        now: &str,
    ) -> Result<(), String> {
        let sid = format!("snap_{}", Uuid::new_v4().simple());
        conn.execute(
            "INSERT INTO mem_snapshots (id, actor, op_summary, before_json, after_json, reverted, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)",
            params![
                sid,
                actor,
                op_summary,
                before.to_string(),
                after.to_string(),
                now
            ],
        )
        .map_err(|e| format!("record snapshot: {e}"))?;
        Ok(())
    }
}

/// Format directory & collection path context prepended into KB embeddings and FTS tokens
/// so project/directory-qualified queries naturally associate documents with their subtree.
fn format_kb_path_context(collection_id: &str, source_path: &str) -> String {
    let col = collection_id.trim();
    let path = source_path.trim().trim_start_matches('/');
    match (col.is_empty(), path.is_empty()) {
        (false, false) => format!("{col} · {path}"),
        (false, true) => col.to_owned(),
        (true, false) => path.to_owned(),
        (true, true) => String::new(),
    }
}

fn apply_kb_doc_diversity_cap(
    hits: Vec<KnowledgeHit>,
    target_len: usize,
    final_limit: usize,
) -> Vec<KnowledgeHit> {
    let max_per_doc = if final_limit <= 2 {
        1
    } else if final_limit <= 6 {
        2
    } else {
        3
    };
    let mut selected: Vec<KnowledgeHit> = Vec::with_capacity(target_len);
    let mut overflow: Vec<KnowledgeHit> = Vec::new();
    let mut doc_counts: HashMap<String, usize> = HashMap::new();
    for hit in hits {
        let cnt = doc_counts.entry(hit.doc_id.clone()).or_insert(0);
        if *cnt < max_per_doc {
            *cnt += 1;
            selected.push(hit);
            if selected.len() >= target_len {
                break;
            }
        } else {
            overflow.push(hit);
        }
    }
    if selected.len() < target_len {
        for hit in overflow {
            selected.push(hit);
            if selected.len() >= target_len {
                break;
            }
        }
    }
    selected
}

fn normalize_kb_rel_path(path: &str) -> String {
    path.trim()
        .replace('\\', "/")
        .trim_matches('/')
        .to_owned()
}

fn resolve_collection_and_prefix(
    raw_collection_id: Option<&str>,
    raw_path_prefix: Option<&str>,
) -> (Option<String>, Option<String>) {
    let clean_explicit = raw_path_prefix
        .map(normalize_kb_rel_path)
        .filter(|s| !s.is_empty());
    if let Some(raw_cid) = raw_collection_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(p) = raw_cid.strip_prefix("path:") {
            let clean_p = normalize_kb_rel_path(p);
            let pfx = clean_explicit.or_else(|| (!clean_p.is_empty()).then_some(clean_p));
            (None, pfx)
        } else {
            (Some(raw_cid.to_owned()), clean_explicit)
        }
    } else {
        (None, clean_explicit)
    }
}

fn kb_path_matches_prefix(norm_path: &str, norm_prefix: &str) -> bool {
    let p_lower = norm_path.to_ascii_lowercase();
    let pfx_lower = norm_prefix.to_ascii_lowercase();
    p_lower == pfx_lower
        || p_lower.starts_with(&format!("{pfx_lower}/"))
        || p_lower.starts_with(&pfx_lower)
}

fn strip_kb_prefix(norm_path: &str, norm_prefix: &str) -> String {
    let p_lower = norm_path.to_ascii_lowercase();
    let pfx_lower = norm_prefix.to_ascii_lowercase();
    let prefix_slash = format!("{pfx_lower}/");
    if p_lower.starts_with(&prefix_slash) {
        norm_path[norm_prefix.len() + 1..].to_owned()
    } else if p_lower == pfx_lower {
        norm_path
            .rsplit_once('/')
            .map(|(_, f)| f.to_owned())
            .unwrap_or_else(|| norm_path.to_owned())
    } else {
        norm_path.to_owned()
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        let cut: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

struct KbTreeDocSummary {
    doc_id: String,
    title: String,
    source_path: String,
    authority: String,
    section_count: usize,
    l0_abstract: String,
    l1_overview: String,
}

struct KbTreeDirNode {
    name: String,
    path: String,
    doc_count: usize,
    section_count: usize,
    sample_highlights: Vec<(String, String)>,
    direct_docs: Vec<KbTreeDocSummary>,
    children: BTreeMap<String, KbTreeDirNode>,
}

impl KbTreeDirNode {
    fn new(name: String, path: String) -> Self {
        Self {
            name,
            path,
            doc_count: 0,
            section_count: 0,
            sample_highlights: Vec::new(),
            direct_docs: Vec::new(),
            children: BTreeMap::new(),
        }
    }

    fn insert_doc(&mut self, dir_segments: &[&str], root_prefix: &str, doc: KbTreeDocSummary) {
        self.doc_count += 1;
        self.section_count += doc.section_count;
        if self.sample_highlights.len() < 4 {
            let l0 = if doc.l0_abstract.trim().is_empty() {
                String::new()
            } else {
                truncate_chars(&doc.l0_abstract, 75)
            };
            self.sample_highlights.push((doc.title.clone(), l0));
        }
        if let Some((head, tail)) = dir_segments.split_first() {
            let child_path = if self.path.is_empty() {
                if root_prefix.is_empty() {
                    (*head).to_owned()
                } else {
                    format!("{root_prefix}/{head}")
                }
            } else {
                format!("{}/{head}", self.path)
            };
            let child = self
                .children
                .entry((*head).to_owned())
                .or_insert_with(|| KbTreeDirNode::new((*head).to_owned(), child_path));
            child.insert_doc(tail, root_prefix, doc);
        } else {
            self.direct_docs.push(doc);
        }
    }

    /// Collapse single-child pass-through directory chains (e.g. `projects -> alpha -> ops`
    /// becomes `projects/alpha/ops`) so hierarchical L0 trees minimize depth and token overhead.
    fn compact(&mut self) {
        let old_children = std::mem::take(&mut self.children);
        for (_, mut child) in old_children {
            child.compact();
            self.children.insert(child.name.clone(), child);
        }
        while !self.name.is_empty() && self.direct_docs.is_empty() && self.children.len() == 1 {
            let only_key = self.children.keys().next().cloned().unwrap();
            let child = self.children.remove(&only_key).unwrap();
            self.name = format!("{}/{}", self.name, child.name);
            self.path = child.path;
            self.direct_docs = child.direct_docs;
            self.children = child.children;
        }
    }

    fn synthesize_l0(&self) -> String {
        if self.doc_count == 0 {
            return "empty".to_owned();
        }
        let mut titles: Vec<String> = Vec::new();
        for (title, _) in self.sample_highlights.iter().take(3) {
            titles.push(truncate_chars(title, 32));
        }
        let extra = self.doc_count.saturating_sub(titles.len());
        let mut summary = format!(
            "{} docs ({} secs): {}",
            self.doc_count,
            self.section_count,
            titles.join(", ")
        );
        if extra > 0 {
            summary.push_str(&format!(" (+{extra})"));
        }
        truncate_chars(&summary, 140)
    }

    fn render(
        &self,
        depth: usize,
        max_depth: usize,
        include_docs: bool,
        include_l1: bool,
    ) -> Value {
        let mut obj = serde_json::Map::new();
        if !self.name.is_empty() {
            obj.insert("name".into(), json!(self.name));
        }
        if !self.path.is_empty() {
            obj.insert("path".into(), json!(self.path));
        }
        obj.insert("doc_count".into(), json!(self.doc_count));
        obj.insert("section_count".into(), json!(self.section_count));
        // Emit synthesized directory L0 at leaf/collapsed boundaries or nodes with direct docs,
        // avoiding redundant repetition across expanded empty ancestor containers.
        let is_expanded_container = !self.children.is_empty() && depth < max_depth;
        if !is_expanded_container || (!self.direct_docs.is_empty() && !include_docs) {
            obj.insert("l0_abstract".into(), json!(self.synthesize_l0()));
        }

        if include_docs && !self.direct_docs.is_empty() {
            const MAX_DOCS_PER_DIR: usize = 20;
            let docs_json: Vec<Value> = self
                .direct_docs
                .iter()
                .take(MAX_DOCS_PER_DIR)
                .map(|d| {
                    let mut m = serde_json::Map::new();
                    m.insert("doc_id".into(), json!(d.doc_id));
                    m.insert("title".into(), json!(d.title));
                    if !d.source_path.is_empty() {
                        m.insert("source_path".into(), json!(d.source_path));
                    }
                    m.insert("authority".into(), json!(d.authority));
                    m.insert("section_count".into(), json!(d.section_count));
                    m.insert(
                        "l0_abstract".into(),
                        json!(truncate_chars(&d.l0_abstract, 160)),
                    );
                    if include_l1 && !d.l1_overview.trim().is_empty() {
                        m.insert(
                            "l1_overview".into(),
                            json!(truncate_chars(&d.l1_overview, 320)),
                        );
                    }
                    Value::Object(m)
                })
                .collect();
            obj.insert("docs".into(), Value::Array(docs_json));
            if self.direct_docs.len() > MAX_DOCS_PER_DIR {
                obj.insert(
                    "truncated_docs".into(),
                    json!(self.direct_docs.len() - MAX_DOCS_PER_DIR),
                );
            }
        }

        if !self.children.is_empty() {
            const MAX_SUBDIRS: usize = 24;
            if depth < max_depth {
                let subdirs: Vec<Value> = self
                    .children
                    .values()
                    .take(MAX_SUBDIRS)
                    .map(|child| child.render(depth + 1, max_depth, include_docs, include_l1))
                    .collect();
                obj.insert("subdirs".into(), Value::Array(subdirs));
                if self.children.len() > MAX_SUBDIRS {
                    obj.insert(
                        "truncated_subdirs".into(),
                        json!(self.children.len() - MAX_SUBDIRS),
                    );
                }
            } else {
                let collapsed: Vec<Value> = self
                    .children
                    .values()
                    .take(MAX_SUBDIRS)
                    .map(|child| {
                        json!({
                            "name": child.name,
                            "path": child.path,
                            "doc_count": child.doc_count,
                            "l0_abstract": child.synthesize_l0(),
                        })
                    })
                    .collect();
                obj.insert("subdirs_collapsed".into(), Value::Array(collapsed));
            }
        }
        Value::Object(obj)
    }
}

/// Extract distinctive non-stopword query terms (ASCII words >= 2 chars + CJK 2-grams) for
/// lexical coverage gating and heading/title relevance boosting.
fn extract_coverage_terms(query: &str) -> Vec<String> {
    const ASCII_STOPS: &[&str] = &[
        "a", "an", "the", "is", "are", "was", "were", "be", "been", "to", "of", "in", "on", "at",
        "for", "by", "as", "or", "and", "with", "from", "that", "this", "it", "how", "does", "do",
        "did", "can", "could", "should", "would", "what", "when", "where", "which", "who", "why",
        "we", "you", "my", "our", "their", "not", "no", "if", "into", "about", "there", "use",
    ];
    const CJK_STOPS: &[&str] = &[
        "什么", "怎么", "怎样", "如何", "可以", "是否", "需要", "应该", "哪些", "多少", "注意",
        "问题", "为什么", "一下", "一个", "我们", "你们", "他们", "这个", "那个", "现在", "当时",
    ];
    let lower = query.to_lowercase();
    let tokenized = tokenize_for_fts(&lower);
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for tok in tokenized.split_whitespace() {
        let char_len = tok.chars().count();
        if char_len < 2 {
            continue;
        }
        if tok.is_ascii() && ASCII_STOPS.contains(&tok) {
            continue;
        }
        if !tok.is_ascii() && CJK_STOPS.contains(&tok) {
            continue;
        }
        if seen.insert(tok.to_owned()) {
            out.push(tok.to_owned());
        }
        if out.len() >= 20 {
            break;
        }
    }
    out
}

/// Fraction of distinctive query terms matched in `haystack` (0.0..=1.0).
fn compute_term_coverage(query_terms: &[String], haystack: &str) -> f32 {
    if query_terms.is_empty() {
        return 0.0;
    }
    let hay_lower = haystack.to_lowercase();
    let matched = query_terms
        .iter()
        .filter(|t| hay_lower.contains(t.as_str()))
        .count();
    (matched as f32) / (query_terms.len() as f32)
}

/// Detect whether `candidate` mutates a concrete fact (port/number/path/key setting) in `existing`.
pub fn looks_like_factual_update(existing: &str, candidate: &str) -> bool {
    let old_nums = extract_significant_tokens(existing);
    let new_nums = extract_significant_tokens(candidate);
    if !old_nums.is_empty() && !new_nums.is_empty() && old_nums != new_nums {
        // Also require topical overlap (at least 1 shared entity or CJK bigram)
        let old_toks: HashSet<String> = tokenize_for_fts(&existing.to_lowercase())
            .split_whitespace()
            .filter(|t| t.chars().count() >= 2)
            .map(ToOwned::to_owned)
            .collect();
        let new_toks: HashSet<String> = tokenize_for_fts(&candidate.to_lowercase())
            .split_whitespace()
            .filter(|t| t.chars().count() >= 2)
            .map(ToOwned::to_owned)
            .collect();
        if old_toks.intersection(&new_toks).count() >= 2 {
            return true;
        }
    }
    // Explicit Chinese/English change markers
    let low = candidate.to_lowercase();
    let has_update_cue = [
        "改为",
        "改成",
        "迁移到",
        "换成",
        "不再",
        "取消",
        "switched to",
        "migrated to",
        "changed to",
        "no longer",
    ]
    .iter()
    .any(|cue| low.contains(cue));
    if has_update_cue {
        let old_toks: HashSet<String> = tokenize_for_fts(&existing.to_lowercase())
            .split_whitespace()
            .filter(|t| t.chars().count() >= 2)
            .map(ToOwned::to_owned)
            .collect();
        let new_toks: HashSet<String> = tokenize_for_fts(&low)
            .split_whitespace()
            .filter(|t| t.chars().count() >= 2)
            .map(ToOwned::to_owned)
            .collect();
        return old_toks.intersection(&new_toks).count() >= 2;
    }
    false
}

fn extract_significant_tokens(text: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for tok in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != ':') {
        if tok.len() >= 2 && tok.bytes().all(|b| b.is_ascii_digit()) {
            out.insert(tok.to_owned());
        }
    }
    out
}

fn row_to_mem_item(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryItem> {
    Ok(MemoryItem {
        id: r.get(0)?,
        kind: r.get(1)?,
        scope: r.get(2)?,
        origin: r.get(3)?,
        authority: r.get(4)?,
        confidence: r.get(5)?,
        pinned: r.get::<_, i64>(6)? != 0,
        hit_count: r.get(7)?,
        valid_from: r.get(8)?,
        valid_to: r.get(9)?,
        superseded_by: r.get(10)?,
        evidence_quote: r.get(11)?,
        source_episode_id: r.get(12)?,
        l0_summary: r.get(13)?,
        content: r.get(14)?,
        folded_into_doc: r.get(15)?,
        created_at: r.get(16)?,
        updated_at: r.get(17)?,
        last_confirmed_at: r.get(18)?,
    })
}

pub(crate) fn normalize_tags(raw: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in raw {
        let cleaned = item.trim().trim_start_matches('#').trim();
        if cleaned.is_empty() {
            continue;
        }
        let key = cleaned.to_lowercase();
        if seen.insert(key) {
            out.push(cleaned.to_owned());
        }
    }
    out
}

fn row_to_kb_doc(r: &rusqlite::Row<'_>) -> rusqlite::Result<KbDocument> {
    let toc_raw: String = r.get(11)?;
    let derived_raw: String = r.get(12)?;
    let tags_raw: String = r.get(15).unwrap_or_else(|_| "[]".to_owned());
    let starred_i: i64 = r.get(16).unwrap_or(0);
    let pinned_i: i64 = r.get(17).unwrap_or(0);
    let toc: Vec<KbTocEntry> = serde_json::from_str(&toc_raw).unwrap_or_default();
    let derived_from: Vec<String> = serde_json::from_str(&derived_raw).unwrap_or_default();
    let tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();
    Ok(KbDocument {
        id: r.get(0)?,
        collection_id: r.get(1)?,
        title: r.get(2)?,
        source_path: r.get(3)?,
        authority: r.get(4)?,
        version: r.get(5)?,
        content_hash: r.get(6)?,
        status: r.get(7)?,
        superseded_by: r.get(8)?,
        l0_abstract: r.get(9)?,
        l1_overview: r.get(10)?,
        toc,
        derived_from,
        tags,
        starred: starred_i != 0,
        pinned: pinned_i != 0,
        created_at: r.get(13)?,
        updated_at: r.get(14)?,
    })
}

/// Filter out automated wakeup prompts, system directives, and long multi-line task prompts
/// so `kb_gaps` only captures genuine, concise knowledge lookup misses.
pub(crate) fn is_noise_kb_gap_query(query: &str) -> bool {
    let trimmed = query.trim();
    let char_len = trimmed.chars().count();
    if char_len < 2 || char_len > 160 || trimmed.contains('\n') || trimmed.contains('\r') {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    const NOISE_PREFIXES: &[&str] = &[
        "[scheduled wake",
        "[proactive pulse",
        "[heartbeat",
        "[cron",
        "[autonomy",
        "[system",
        "[后脑行动指令",
        "[中枢",
        "[定时",
        "【跨会话",
        "【系统",
        "【演练",
        "这是一次自动化",
        "这是一次周期性",
    ];
    NOISE_PREFIXES.iter().any(|p| lower.starts_with(p))
}

#[cfg(test)]
mod kb_gap_filter_tests {
    use super::is_noise_kb_gap_query;

    #[test]
    fn filters_system_wakeups_and_multiline_prompts_but_keeps_real_queries() {
        assert!(is_noise_kb_gap_query(
            "[Scheduled Wake · 周期定时唤醒 · 2027-01-01 22:00:01]"
        ));
        assert!(is_noise_kb_gap_query(
            "[Proactive Pulse · 2027-01-01 22:22:26]"
        ));
        assert!(is_noise_kb_gap_query(
            "[后脑行动指令 · dir_123] 局部复盘"
        ));
        assert!(is_noise_kb_gap_query("第一行\n第二行任务列表"));
        assert!(is_noise_kb_gap_query(&"长".repeat(161)));
        assert!(is_noise_kb_gap_query("a"));

        assert!(!is_noise_kb_gap_query("Myo 生产部署 端口"));
        assert!(!is_noise_kb_gap_query("Flyway migration rollback"));
    }
}
