use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use uuid::Uuid;

use astmora_core::{
    domain::{build_fts_query, tokenize_for_fts},
    runtime::{
        EpisodeIngestPayload, KnowledgeHit, KnowledgeSearchRequest, KnowledgeSectionContent,
        KnowledgeSectionRequest, MemoryRecallRequest, MemoryScopeContext, MemoryWriteRequest,
        MemoryWriteResult, PreTurnRecallRequest, RecalledMemoryItem,
    },
};

use super::{
    embedding::{cosine_similarity, decode_vec_bytes, encode_vec_bytes, Embedder},
    kb_ingest::{
        build_toc_entries, collect_syncable_files, extract_entities_from_text,
        parse_hierarchical_document, summarize_l0,
    },
    schema::{
        normalize_memory_kind, normalize_origin_and_authority, normalize_scope,
        readable_scopes_for_context, EngineStats, EntityEdge, EntityNode, EpisodeRecord,
        KbCollection, KbDocument, KbGap, KbSection, KbTocEntry, LoopConflict, MemoryItem,
        MemorySnapshot, UnifiedTagStat, MEMORY_ENGINE_SCHEMA_SQL,
    },
};

/// 0-Token deterministic persistence, hybrid retrieval, bi-temporal reconciliation,
/// entity graph, and Memory <-> Knowledge Base loop store.
#[derive(Clone)]
pub struct MindStore {
    conn: Arc<Mutex<Connection>>,
    embedder: Embedder,
    db_path: PathBuf,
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
        let conn = Connection::open_in_memory().map_err(|e| format!("open in-memory sqlite: {e}"))?;
        Self::init(conn, PathBuf::from(":memory:"), embedder)
    }

    fn init(conn: Connection, db_path: PathBuf, embedder: Embedder) -> Result<Self, String> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(|e| format!("pragma sqlite: {e}"))?;
        conn.execute_batch(MEMORY_ENGINE_SCHEMA_SQL)
            .map_err(|e| format!("init memory schema: {e}"))?;
        // Safe idempotent migrations for existing SQLite databases created before tags/starred/pinned.
        for ddl in [
            "ALTER TABLE kb_documents ADD COLUMN tags_json TEXT NOT NULL DEFAULT '[]'",
            "ALTER TABLE kb_documents ADD COLUMN starred INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE kb_documents ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0",
        ] {
            let _ = conn.execute(ddl, []);
        }
        let store = Self {
            conn: Arc::new(Mutex::new(conn)),
            embedder,
            db_path,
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
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        let count = |sql: &str| -> usize {
            conn.query_row(sql, [], |r| r.get::<_, i64>(0))
                .unwrap_or(0)
                .max(0) as usize
        };
        Ok(EngineStats {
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
        })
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

    pub fn list_episodes(&self, status: Option<&str>, limit: usize) -> Result<Vec<EpisodeRecord>, String> {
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
            for item in &existing_in_scope {
                if item.content.trim().eq_ignore_ascii_case(clean) {
                    exact_dup = Some(item.clone());
                    break;
                }
                let sim = Self::cosine_against_mem_locked(&conn, &item.id, &vec);
                // Detect likely value mutation conflict (same topic/entity + different concrete numbers/ports/paths).
                if sim >= 0.72 && item.kind == kind && looks_like_factual_update(&item.content, clean) {
                    if authority >= item.authority || origin == "user_explicit" || origin == "tool_verified" {
                        supersede_candidate = Some(item.clone());
                        break;
                    }
                }
                if sim >= 0.90 && item.kind == kind {
                    if merge_candidate.as_ref().is_none_or(|(_, s)| sim > *s) {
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
                    Self::reindex_mem_fts_and_vec_locked(
                        &conn,
                        &target.id,
                        &target.scope,
                        &target.kind,
                        &merged_content,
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
                }
                self.link_entities_for_source("memory", &target.id, &target.scope, &merged_content)?;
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
            Self::reindex_mem_fts_and_vec_locked(&tx, &new_id, &scope, kind, clean, &vec, &now)?;
            Self::record_snapshot_locked(
                &tx,
                actor,
                &format!("{action} {new_id}"),
                &json!({"superseded": supersede_candidate}),
                &json!({"id": new_id, "scope": scope, "kind": kind, "content": clean}),
                &now,
            )?;
            tx.commit().map_err(|e| e.to_string())?;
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
            count
        };
        let _ = self.recompile_core_block(&before.scope);
        Ok(invalidated_docs)
    }

    /// Promote a verified memory's scope (e.g. `agent:software-lead` -> `workspace:astmora` -> `user`).
    pub fn promote_memory_scope(&self, id: &str, target_scope: &str, actor: &str) -> Result<MemoryItem, String> {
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
                let pinned = before.get("pinned").and_then(Value::as_bool).unwrap_or(false);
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
        Ok(json!({"ok": true, "reverted": true, "snapshot_id": snapshot_id, "op_summary": op_summary}))
    }

    // ========================================================================
    // 3. HYBRID MEMORY RETRIEVAL (FTS5 BM25 + Cosine Vector + Entity Graph RRF)
    // ========================================================================

    pub async fn recall_memories(
        &self,
        req: &MemoryRecallRequest,
    ) -> Result<Vec<RecalledMemoryItem>, String> {
        let limit = req.limit.clamp(1, 30);
        let allowed_scopes: Option<Vec<String>> =
            if let Some(raw_sc) = req.requested_scope.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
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
        let fts_q = build_fts_query(&req.query);

        let ranked = {
            let conn = self.conn.lock().expect("mind sqlite poisoned");
            // Signal 1: FTS5 BM25 rank map
            let mut fts_rank: HashMap<String, usize> = HashMap::new();
            if let Some(ref fq) = fts_q {
                let mut stmt = conn
                    .prepare(
                        "SELECT id FROM mem_items_fts WHERE mem_items_fts MATCH ?1 ORDER BY bm25(mem_items_fts) LIMIT 60",
                    )
                    .map_err(|e| e.to_string())?;
                if let Ok(rows) = stmt.query_map(params![fq], |r| r.get::<_, String>(0)) {
                    for (rank, id) in rows.flatten().enumerate() {
                        fts_rank.insert(id, rank + 1);
                    }
                };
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

            // Load candidate memory rows filtered by scope & temporal status:
            // union of (FTS5/Graph hits) + (pinned memories) + (400 most recent) so older matches are never truncated.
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

            let mut priority_ids: Vec<String> = Vec::new();
            for id in fts_rank.keys().chain(graph_mem_ids.iter()) {
                if !priority_ids.contains(id) {
                    priority_ids.push(id.clone());
                }
                if priority_ids.len() >= 300 {
                    break;
                }
            }
            if !priority_ids.is_empty() {
                let mut prio_bound = base_bound.clone();
                let ph: Vec<String> = priority_ids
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

            {
                let pin_sql = format!("{base_sql} AND pinned = 1 ORDER BY updated_at DESC LIMIT 200");
                let mut stmt = conn.prepare(&pin_sql).map_err(|e| e.to_string())?;
                let pinned_rows: Vec<MemoryItem> = stmt
                    .query_map(rusqlite::params_from_iter(base_bound.clone()), row_to_mem_item)
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                for item in pinned_rows {
                    if seen_ids.insert(item.id.clone()) {
                        candidates.push(item);
                    }
                }
            }

            {
                let recent_sql = format!("{base_sql} ORDER BY updated_at DESC LIMIT 400");
                let mut stmt = conn.prepare(&recent_sql).map_err(|e| e.to_string())?;
                let recent_rows: Vec<MemoryItem> = stmt
                    .query_map(rusqlite::params_from_iter(base_bound), row_to_mem_item)
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                for item in recent_rows {
                    if seen_ids.insert(item.id.clone()) {
                        candidates.push(item);
                    }
                }
            }

            // Signal 3: Cosine vector similarity ranks
            let mut vec_scores: Vec<(String, f32)> = candidates
                .iter()
                .map(|m| (m.id.clone(), Self::cosine_against_mem_locked(&conn, &m.id, &query_vec)))
                .collect();
            vec_scores.sort_by(|a, b| b.1.total_cmp(&a.1));
            let mut vec_rank: HashMap<String, (usize, f32)> = HashMap::new();
            for (idx, (id, sim)) in vec_scores.into_iter().enumerate() {
                if sim > 0.12 {
                    vec_rank.insert(id, (idx + 1, sim));
                }
            }

            // Cognitive multi-factor RRF fusion
            let now = Utc::now();
            let scope_prefs = readable_scopes_for_context(&req.scope);
            let mut scored: Vec<(MemoryItem, f32)> = Vec::new();
            let query_blank = req.query.trim().is_empty();
            for item in candidates {
                let rrf_fts = fts_rank
                    .get(&item.id)
                    .map(|&r| 1.0 / (40.0 + r as f32))
                    .unwrap_or(0.0);
                let (rrf_vec, raw_sim) = vec_rank
                    .get(&item.id)
                    .map(|&(r, sim)| (1.0 / (40.0 + r as f32), sim))
                    .unwrap_or((0.0, 0.0));
                let graph_bonus = if graph_mem_ids.contains(&item.id) { 0.025 } else { 0.0 };
                let base_rel = if query_blank {
                    0.02
                } else {
                    rrf_fts * 1.4 + rrf_vec * 1.0 + raw_sim * 0.04 + graph_bonus
                };
                if !query_blank && base_rel < 0.008 {
                    continue;
                }
                let auth_factor = (item.authority as f32 / 100.0).clamp(0.4, 1.1);
                let conf_factor = item.confidence.clamp(0.3, 1.0);
                let pin_factor = if item.pinned { 1.25 } else { 1.0 };
                let scope_factor = if scope_prefs.iter().any(|s| s == &item.scope) {
                    1.15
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
                let folded_penalty = if item.folded_into_doc.is_some() { 0.45 } else { 1.0 };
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

    /// 5-signal hybrid retrieval debugger exposing exact BM25 / Vector / Graph / Authority / Recency scores.
    pub async fn recall_memories_debug(&self, req: &MemoryRecallRequest) -> Result<Value, String> {
        let limit = req.limit.clamp(1, 25);
        let query_vec = self.embedder.embed_query(&req.query).await;
        let fts_q = build_fts_query(&req.query);
        let query_entities: Vec<String> = extract_entities_from_text(&req.query)
            .into_iter()
            .map(|(n, _)| n.to_ascii_lowercase())
            .collect();

        let conn = self.conn.lock().expect("mind sqlite poisoned");
        let mut fts_rank: HashMap<String, usize> = HashMap::new();
        if let Some(ref fq) = fts_q {
            let mut stmt = conn
                .prepare("SELECT id FROM mem_items_fts WHERE mem_items_fts MATCH ?1 ORDER BY bm25(mem_items_fts) LIMIT 60")
                .map_err(|e| e.to_string())?;
            if let Ok(rows) = stmt.query_map(params![fq], |r| r.get::<_, String>(0)) {
                for (rank, id) in rows.flatten().enumerate() {
                    fts_rank.insert(id, rank + 1);
                }
            };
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

        let mut sql = String::from(
            "SELECT id, kind, scope, origin, authority, confidence, pinned, hit_count, valid_from, valid_to, superseded_by, evidence_quote, source_episode_id, l0_summary, content, folded_into_doc, created_at, updated_at, last_confirmed_at
             FROM mem_items WHERE 1=1",
        );
        if !req.include_historical {
            sql.push_str(" AND valid_to IS NULL");
        }
        sql.push_str(" ORDER BY updated_at DESC LIMIT 300");
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let candidates: Vec<MemoryItem> = stmt
            .query_map([], row_to_mem_item)
            .map_err(|e| e.to_string())?
            .flatten()
            .collect();

        let mut vec_scores: Vec<(String, f32)> = candidates
            .iter()
            .map(|m| (m.id.clone(), Self::cosine_against_mem_locked(&conn, &m.id, &query_vec)))
            .collect();
        vec_scores.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut vec_rank: HashMap<String, (usize, f32)> = HashMap::new();
        for (idx, (id, sim)) in vec_scores.into_iter().enumerate() {
            vec_rank.insert(id, (idx + 1, sim));
        }

        let now = Utc::now();
        let mut rows_out: Vec<(f32, Value)> = Vec::new();
        for item in candidates {
            let fts_r = fts_rank.get(&item.id).copied();
            let fts_rrf = fts_r.map(|r| 1.0 / (40.0 + r as f32)).unwrap_or(0.0);
            let (v_r, raw_sim) = vec_rank.get(&item.id).copied().unwrap_or((999, 0.0));
            let vec_rrf = if raw_sim > 0.12 { 1.0 / (40.0 + v_r as f32) } else { 0.0 };
            let graph_hit = graph_mem_ids.contains(&item.id);
            let graph_bonus = if graph_hit { 0.025 } else { 0.0 };
            let base_rel = fts_rrf * 1.4 + vec_rrf * 1.0 + raw_sim.max(0.0) * 0.04 + graph_bonus;
            if !req.query.trim().is_empty() && base_rel < 0.008 {
                continue;
            }
            let auth_factor = (item.authority as f32 / 100.0).clamp(0.4, 1.1);
            let age_days = DateTime::parse_from_rfc3339(&item.last_confirmed_at)
                .map(|dt| (now - dt.with_timezone(&Utc)).num_hours().max(0) as f32 / 24.0)
                .unwrap_or(0.0);
            let recency_factor = if item.pinned || item.kind == "procedural" {
                1.0
            } else {
                1.0 / (1.0 + age_days / 45.0)
            };
            let final_score = base_rel
                * auth_factor
                * item.confidence.clamp(0.3, 1.0)
                * if item.pinned { 1.25 } else { 1.0 }
                * recency_factor
                * if item.valid_to.is_some() { 0.65 } else { 1.0 }
                * if item.folded_into_doc.is_some() { 0.45 } else { 1.0 };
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
                        "fts_rank": fts_r,
                        "fts_score": (fts_rrf * 1.4 * 1000.0).round() / 1000.0,
                        "vec_sim": (raw_sim * 1000.0).round() / 1000.0,
                        "graph_hit": graph_hit,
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
            "fts_query": fts_q,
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
            .filter(|m| m.folded_into_doc.is_none() && (m.pinned || m.authority >= 85 || m.kind == "procedural"))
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

    pub fn render_core_block_for_context(&self, ctx: &MemoryScopeContext) -> Result<String, String> {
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

    pub fn list_collections(&self, scope_filter: Option<&[String]>) -> Result<Vec<KbCollection>, String> {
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
        let mut lines = vec!["### Mounted Knowledge Base Collections (use `kb_search` / `kb_read_section`)".to_owned()];
        for c in cols.into_iter().take(10) {
            lines.push(format!(
                "- `{}` ({}, {} docs): {}",
                c.id, c.name, c.doc_count, c.description
            ));
        }
        Ok(lines.join("\n"))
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
        let authority = if authority == "distilled" {
            "distilled"
        } else {
            "imported"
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
        let version = existing.as_ref().map(|(_, _, v, _, _, _, _)| v + 1).unwrap_or(1);
        let superseded_doc_id = existing.as_ref().map(|(id, _, _, _, _, _, _)| id.clone());
        let inherited_tags_json = existing
            .as_ref()
            .map(|(_, _, _, _, t, _, _)| t.clone())
            .unwrap_or_else(|| "[]".to_owned());
        let inherited_starred = existing.as_ref().map(|(_, _, _, _, _, s, _)| *s).unwrap_or(0);
        let inherited_pinned = existing.as_ref().map(|(_, _, _, _, _, _, p)| *p).unwrap_or(0);

        // Precompute embeddings outside SQLite lock.
        let mut section_ids: Vec<String> = Vec::with_capacity(parsed.sections.len());
        let mut section_vecs: Vec<Vec<f32>> = Vec::with_capacity(parsed.sections.len());
        for s in &parsed.sections {
            section_ids.push(format!("sec_{}", Uuid::new_v4().simple()));
            let embed_input = format!("{} | {} | {}", parsed.title, s.heading_path, s.content);
            section_vecs.push(self.embedder.embed(&embed_input).await);
        }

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

        {
            let mut conn = self.conn.lock().expect("mind sqlite poisoned");
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            if let Some(ref old_id) = superseded_doc_id {
                tx.execute(
                    "UPDATE kb_documents SET status = 'superseded', superseded_by = ?1, updated_at = ?2 WHERE id = ?3",
                    params![doc_id, now, old_id],
                )
                .map_err(|e| e.to_string())?;
                tx.execute("DELETE FROM kb_sections_fts WHERE doc_id = ?1", params![old_id])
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
                let tokens = tokenize_for_fts(&format!("{} {} {}", parsed.title, sec.heading_path, sec.content));
                if !tokens.is_empty() {
                    tx.execute(
                        "INSERT INTO kb_sections_fts (section_id, doc_id, collection_id, content_tokens)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![sec.id, doc_id, collection_id, tokens],
                    )
                    .map_err(|e| format!("insert kb_sections_fts: {e}"))?;
                }
                tx.execute(
                    "INSERT INTO kb_vectors (section_id, doc_id, dim, vec_blob, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![sec.id, doc_id, vec.len() as i64, encode_vec_bytes(vec), now],
                )
                .map_err(|e| format!("insert kb_vectors: {e}"))?;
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
        }

        // Link shared entities for cross-layer Memory <-> KB bridge.
        self.link_entities_for_source("kb", &doc_id, &col_scope, &format!("{}\n{}", parsed.title, raw_content))?;

        // Sync WikiLink `![[media]]` embed backlinks.
        let _ = self.sync_media_note_links(&doc_id, raw_content);

        // REVERSE LOOP: Authoritative `imported` KB document calibrates active memories!
        let (conflicts_opened, auto_superseded_memories) = if authority == "imported" {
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

    pub async fn sync_directory(
        &self,
        collection_id: &str,
        dir: &Path,
    ) -> Result<Value, String> {
        if !dir.is_dir() {
            return Err(format!("directory does not exist: {}", dir.display()));
        }
        let files = collect_syncable_files(dir, 120);
        let mut added_or_updated = 0usize;
        let mut unchanged = 0usize;
        let mut conflicts_opened = 0usize;
        for file in files {
            let Ok(raw) = std::fs::read_to_string(&file) else {
                continue;
            };
            let rel = file
                .strip_prefix(dir)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            let title = file
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| rel.clone());
            match self
                .ingest_document(collection_id, &title, &raw, &rel, "imported", &[])
                .await
            {
                Ok(out) => {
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
        Ok(json!({
            "ok": true,
            "collection_id": collection_id,
            "dir": dir.display().to_string(),
            "added_or_updated": added_or_updated,
            "unchanged": unchanged,
            "conflicts_opened": conflicts_opened,
        }))
    }

    pub fn list_documents(
        &self,
        collection_id: Option<&str>,
        include_superseded: bool,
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
        if !include_superseded {
            sql.push_str(" AND status != 'superseded'");
        }
        sql.push_str(" ORDER BY pinned DESC, updated_at DESC LIMIT 300");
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
                Some(t) => serde_json::to_string(&normalize_tags(&t)).unwrap_or_else(|_| "[]".to_owned()),
                None => cur_tags_json,
            };
            let next_starred = starred.map(|b| if b { 1i64 } else { 0i64 }).unwrap_or(cur_starred);
            let next_pinned = pinned.map(|b| if b { 1i64 } else { 0i64 }).unwrap_or(cur_pinned);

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
        }
        self.get_document(doc_id)?
            .ok_or_else(|| format!("updated document disappeared: {doc_id}"))
    }

    pub fn delete_document(&self, doc_id: &str) -> Result<(), String> {
        let mut conn = self.conn.lock().expect("mind sqlite poisoned");
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        let _ = tx.execute("DELETE FROM kb_sections_fts WHERE doc_id = ?1", params![doc_id]);
        let _ = tx.execute("DELETE FROM kb_vectors WHERE doc_id = ?1", params![doc_id]);
        let _ = tx.execute("DELETE FROM kb_sections WHERE doc_id = ?1", params![doc_id]);
        let _ = tx.execute("DELETE FROM kb_lineage WHERE doc_id = ?1", params![doc_id]);
        let _ = tx.execute("DELETE FROM media_note_links WHERE doc_id = ?1", params![doc_id]);
        let affected = tx
            .execute("DELETE FROM kb_documents WHERE id = ?1", params![doc_id])
            .map_err(|e| format!("delete kb_document: {e}"))?;
        if affected == 0 {
            return Err(format!("document `{doc_id}` not found"));
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Atomically remove a mounted KB collection and all of its documents, sections, FTS rows,
    /// vectors, lineage edges, and media note links (used when recycling/deleting a project).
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
            let _ = tx.execute("DELETE FROM kb_sections_fts WHERE doc_id = ?1", params![doc_id]);
            let _ = tx.execute("DELETE FROM kb_vectors WHERE doc_id = ?1", params![doc_id]);
            let _ = tx.execute("DELETE FROM kb_sections WHERE doc_id = ?1", params![doc_id]);
            let _ = tx.execute("DELETE FROM kb_lineage WHERE doc_id = ?1", params![doc_id]);
            let _ = tx.execute("DELETE FROM media_note_links WHERE doc_id = ?1", params![doc_id]);
        }
        let _ = tx.execute("DELETE FROM kb_documents WHERE collection_id = ?1", params![clean]);
        let _ = tx.execute("DELETE FROM kb_collections WHERE id = ?1", params![clean]);
        tx.commit().map_err(|e| e.to_string())?;
        Ok(doc_ids.len())
    }

    pub fn list_unified_tags(&self) -> Result<Vec<UnifiedTagStat>, String> {
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        // Map lowercase key -> (display_label, doc_count, media_count)
        let mut map: HashMap<String, (String, usize, usize)> = HashMap::new();

        {
            let mut stmt = conn
                .prepare("SELECT tags_json FROM kb_documents WHERE status != 'superseded'")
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
        stats.sort_by(|a, b| b.total.cmp(&a.total).then_with(|| a.tag.to_lowercase().cmp(&b.tag.to_lowercase())));
        Ok(stats)
    }

    pub async fn search_kb(&self, req: &KnowledgeSearchRequest) -> Result<Vec<KnowledgeHit>, String> {
        self.search_kb_with_embed_timeout(req, None).await
    }

    pub async fn search_kb_with_embed_timeout(
        &self,
        req: &KnowledgeSearchRequest,
        embed_timeout: Option<Duration>,
    ) -> Result<Vec<KnowledgeHit>, String> {
        let limit = req.limit.clamp(1, 20);
        let query_vec = if let Some(timeout) = embed_timeout {
            self.embedder
                .embed_query_with_timeout(&req.query, timeout)
                .await
                .unwrap_or_default()
        } else {
            self.embedder.embed_query(&req.query).await
        };
        let fts_q = build_fts_query(&req.query);

        let hits = {
            let conn = self.conn.lock().expect("mind sqlite poisoned");
            let mut fts_rank: HashMap<String, usize> = HashMap::new();
            if let Some(ref fq) = fts_q {
                let mut stmt = conn
                    .prepare(
                        "SELECT section_id FROM kb_sections_fts WHERE kb_sections_fts MATCH ?1 ORDER BY bm25(kb_sections_fts) LIMIT 60",
                    )
                    .map_err(|e| e.to_string())?;
                if let Ok(rows) = stmt.query_map(params![fq], |r| r.get::<_, String>(0)) {
                    for (rank, sid) in rows.flatten().enumerate() {
                        fts_rank.insert(sid, rank + 1);
                    }
                };
            }

            let mut base_sql = String::from(
                "SELECT s.id, s.doc_id, d.collection_id, c.name, d.title, d.authority, s.heading_path, s.line_start, s.line_end, s.l0_summary, s.content
                 FROM kb_sections s
                 JOIN kb_documents d ON d.id = s.doc_id
                 JOIN kb_collections c ON c.id = d.collection_id
                 WHERE d.status = 'active'",
            );
            let mut base_bound: Vec<rusqlite::types::Value> = Vec::new();
            if let Some(ref cid) = req.collection_id {
                base_bound.push(cid.clone().into());
                base_sql.push_str(&format!(" AND d.collection_id = ?{}", base_bound.len()));
            }

            type KbSectionRow = (String, String, String, String, String, String, String, i64, i64, String, String);
            let mut rows: Vec<KbSectionRow> = Vec::new();
            let mut seen_sids: HashSet<String> = HashSet::new();

            if !fts_rank.is_empty() {
                let mut fts_bound = base_bound.clone();
                let fts_ids: Vec<&String> = fts_rank.keys().take(300).collect();
                let ph: Vec<String> = fts_ids
                    .into_iter()
                    .map(|sid| {
                        fts_bound.push(sid.clone().into());
                        format!("?{}", fts_bound.len())
                    })
                    .collect();
                let fts_sql = format!("{base_sql} AND s.id IN ({})", ph.join(", "));
                let mut stmt = conn.prepare(&fts_sql).map_err(|e| e.to_string())?;
                let matched: Vec<KbSectionRow> = stmt
                    .query_map(rusqlite::params_from_iter(fts_bound), |r| {
                        Ok((
                            r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?,
                            r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?,
                        ))
                    })
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                for row in matched {
                    if seen_sids.insert(row.0.clone()) {
                        rows.push(row);
                    }
                }
            }

            let recent_sql = format!("{base_sql} ORDER BY d.updated_at DESC, s.ord ASC LIMIT 500");
            let mut stmt = conn.prepare(&recent_sql).map_err(|e| e.to_string())?;
            let recent_rows: Vec<KbSectionRow> = stmt
                .query_map(rusqlite::params_from_iter(base_bound), |r| {
                    Ok((
                        r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?,
                        r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            for row in recent_rows {
                if seen_sids.insert(row.0.clone()) {
                    rows.push(row);
                }
            }

            let mut vec_scores: Vec<(String, f32)> = rows
                .iter()
                .map(|r| (r.0.clone(), Self::cosine_against_kb_locked(&conn, &r.0, &query_vec)))
                .collect();
            vec_scores.sort_by(|a, b| b.1.total_cmp(&a.1));
            let mut vec_rank: HashMap<String, (usize, f32)> = HashMap::new();
            for (idx, (sid, sim)) in vec_scores.into_iter().enumerate() {
                if sim > 0.14 {
                    vec_rank.insert(sid, (idx + 1, sim));
                }
            }

            let mut scored: Vec<KnowledgeHit> = Vec::new();
            for (sid, doc_id, col_id, col_name, title, authority, heading_path, ls, le, l0, content) in rows {
                let rrf_fts = fts_rank
                    .get(&sid)
                    .map(|&r| 1.0 / (40.0 + r as f32))
                    .unwrap_or(0.0);
                let (rrf_vec, raw_sim) = vec_rank
                    .get(&sid)
                    .map(|&(r, sim)| (1.0 / (40.0 + r as f32), sim))
                    .unwrap_or((0.0, 0.0));
                let score = rrf_fts * 1.4 + rrf_vec * 1.0 + raw_sim * 0.04;
                if score < 0.012 {
                    continue;
                }
                let auth_boost = if authority == "imported" { 1.1 } else { 1.0 };
                let caveats = Self::memory_caveats_for_doc_locked(&conn, &doc_id);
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
                    memory_caveats: caveats,
                });
            }
            scored.sort_by(|a, b| b.score.total_cmp(&a.score));
            scored.truncate(limit);
            scored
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

    pub fn read_kb_section(&self, req: &KnowledgeSectionRequest) -> Result<KnowledgeSectionContent, String> {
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

        let caveats = Self::memory_caveats_for_doc_locked(&conn, &doc.id);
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
        let doc_vec = self.embedder.embed(&format!("{title}\n{raw_content}")).await;
        let doc_entities: HashSet<String> = extract_entities_from_text(&format!("{title}\n{raw_content}"))
            .into_iter()
            .map(|(n, _)| n.to_ascii_lowercase())
            .collect();
        let active_mems = self.list_memories(None, false, 300)?;
        let now = Utc::now().to_rfc3339();

        let mut conflicts_opened = 0usize;
        let mut auto_superseded = 0usize;

        let conn = self.conn.lock().expect("mind sqlite poisoned");
        for mem in active_mems {
            if mem.folded_into_doc.is_some() {
                continue;
            }
            let mem_entities: HashSet<String> = extract_entities_from_text(&mem.content)
                .into_iter()
                .map(|(n, _)| n.to_ascii_lowercase())
                .collect();
            let shares_entity = !doc_entities.is_disjoint(&mem_entities);
            let sim = Self::cosine_against_mem_locked(&conn, &mem.id, &doc_vec);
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

    pub fn resolve_conflict(&self, conflict_id: &str, action: &str, actor: &str) -> Result<Value, String> {
        let now = Utc::now().to_rfc3339();
        let conflict = self
            .list_conflicts(None)?
            .into_iter()
            .find(|c| c.id == conflict_id)
            .ok_or_else(|| format!("conflict not found: {conflict_id}"))?;
        let next_status = match action {
            "supersede_memory" => {
                let _ = self.forget_memory(&conflict.memory_id, actor)?;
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
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().expect("mind sqlite poisoned");
        let existing: Option<String> = conn
            .query_row(
                "SELECT id FROM kb_gaps WHERE scope = ?1 AND lower(query) = lower(?2) AND status = 'open' LIMIT 1",
                params![scope, query],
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
                params![id, scope, query, now],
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
        let mut node_map: HashMap<String, EntityNode> = nodes
            .into_iter()
            .map(|n| (n.id.clone(), n))
            .collect();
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
                .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
                .take(48)
                .collect();
            let header = format!(
                "---\nid: {}\ncollection: {}\nauthority: {}\nversion: {}\nstatus: {}\n---\n\n",
                doc.id, doc.collection_id, doc.authority, doc.version, doc.status
            );
            std::fs::write(
                out_dir.join(sub).join(format!("{safe_title}_{}.md", &doc.id[..8.min(doc.id.len())])),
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
    pub async fn reindex_vectors(&self, force: bool) -> Result<Value, String> {
        let probe = self.embedder.embed("vector dimension probe").await;
        if probe.is_empty() {
            return Err("active embedder returned empty vector".to_owned());
        }
        let target_dim = probe.len() as i64;
        let now = Utc::now().to_rfc3339();

        // 1. Collect KB sections needing reindex.
        let kb_targets: Vec<(String, String, String)> = {
            let conn = self.conn.lock().expect("library sqlite poisoned");
            let sql = if force {
                "SELECT s.id, s.doc_id, COALESCE(d.title, '') || '\n' || COALESCE(s.heading_path, '') || '\n' || COALESCE(s.content, '')
                 FROM kb_sections s
                 JOIN kb_documents d ON d.id = s.doc_id
                 WHERE d.status != 'archived'"
            } else {
                "SELECT s.id, s.doc_id, COALESCE(d.title, '') || '\n' || COALESCE(s.heading_path, '') || '\n' || COALESCE(s.content, '')
                 FROM kb_sections s
                 JOIN kb_documents d ON d.id = s.doc_id
                 LEFT JOIN kb_vectors v ON v.section_id = s.id
                 WHERE d.status != 'archived' AND (v.dim IS NULL OR v.dim != ?1)"
            };
            let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
            let mut rows_out = Vec::new();
            if force {
                let iter = stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .map_err(|e| e.to_string())?;
                for row in iter.flatten() {
                    rows_out.push(row);
                }
            } else {
                let iter = stmt
                    .query_map(params![target_dim], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .map_err(|e| e.to_string())?;
                for row in iter.flatten() {
                    rows_out.push(row);
                }
            }
            rows_out
        };

        let mut kb_reindexed = 0usize;
        for (sec_id, doc_id, text) in kb_targets {
            let clean = text.trim();
            if clean.is_empty() {
                continue;
            }
            let vec = self.embedder.embed(clean).await;
            if vec.is_empty() {
                continue;
            }
            let conn = self.conn.lock().expect("library sqlite poisoned");
            conn.execute(
                "INSERT INTO kb_vectors (section_id, doc_id, dim, vec_blob, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(section_id) DO UPDATE SET doc_id = excluded.doc_id, dim = excluded.dim, vec_blob = excluded.vec_blob, updated_at = excluded.updated_at",
                params![sec_id, doc_id, vec.len() as i64, encode_vec_bytes(&vec), now],
            )
            .map_err(|e| e.to_string())?;
            kb_reindexed += 1;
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
                 WHERE a.trashed_at IS NULL AND (v.dim IS NULL OR v.dim != ?1)"
            };
            let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
            let mut rows_out = Vec::new();
            if force {
                let iter = stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(|e| e.to_string())?;
                for row in iter.flatten() {
                    rows_out.push(row);
                }
            } else {
                let iter = stmt
                    .query_map(params![target_dim], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(|e| e.to_string())?;
                for row in iter.flatten() {
                    rows_out.push(row);
                }
            }
            rows_out
        };

        let mut media_reindexed = 0usize;
        for (asset_id, text) in media_targets {
            let clean = text.trim();
            if clean.is_empty() {
                continue;
            }
            let vec = self.embedder.embed(clean).await;
            if vec.is_empty() {
                continue;
            }
            let conn = self.conn.lock().expect("library sqlite poisoned");
            conn.execute(
                "INSERT INTO media_vectors (asset_id, dim, vec_blob, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(asset_id) DO UPDATE SET dim = excluded.dim, vec_blob = excluded.vec_blob, updated_at = excluded.updated_at",
                params![asset_id, vec.len() as i64, encode_vec_bytes(&vec), now],
            )
            .map_err(|e| e.to_string())?;
            media_reindexed += 1;
        }

        // 3. Collect internal mind memories if any exist.
        let mem_targets: Vec<(String, String)> = {
            let conn = self.conn.lock().expect("library sqlite poisoned");
            let sql = if force {
                "SELECT m.id, m.content FROM mem_items m WHERE m.valid_to IS NULL"
            } else {
                "SELECT m.id, m.content FROM mem_items m LEFT JOIN mem_vectors v ON v.item_id = m.id WHERE m.valid_to IS NULL AND (v.dim IS NULL OR v.dim != ?1)"
            };
            let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
            let mut rows_out = Vec::new();
            if force {
                let iter = stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(|e| e.to_string())?;
                for row in iter.flatten() {
                    rows_out.push(row);
                }
            } else {
                let iter = stmt
                    .query_map(params![target_dim], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(|e| e.to_string())?;
                for row in iter.flatten() {
                    rows_out.push(row);
                }
            }
            rows_out
        };

        let mut mem_reindexed = 0usize;
        for (item_id, content) in mem_targets {
            let clean = content.trim();
            if clean.is_empty() {
                continue;
            }
            let vec = self.embedder.embed(clean).await;
            if vec.is_empty() {
                continue;
            }
            let conn = self.conn.lock().expect("library sqlite poisoned");
            conn.execute(
                "INSERT INTO mem_vectors (item_id, dim, vec_blob, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(item_id) DO UPDATE SET dim = excluded.dim, vec_blob = excluded.vec_blob, updated_at = excluded.updated_at",
                params![item_id, vec.len() as i64, encode_vec_bytes(&vec), now],
            )
            .map_err(|e| e.to_string())?;
            mem_reindexed += 1;
        }

        Ok(json!({
            "ok": true,
            "embedder": self.embedder.mode_label(),
            "target_dim": target_dim,
            "kb_sections_reindexed": kb_reindexed,
            "media_assets_reindexed": media_reindexed,
            "memories_reindexed": mem_reindexed,
        }))
    }

    // ========================================================================
    // Internal SQLite Helpers
    // ========================================================================

    fn reindex_mem_fts_and_vec_locked(
        conn: &Connection,
        id: &str,
        scope: &str,
        kind: &str,
        content: &str,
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
        conn.execute(
            "INSERT INTO mem_vectors (item_id, dim, vec_blob, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(item_id) DO UPDATE SET dim = excluded.dim, vec_blob = excluded.vec_blob, updated_at = excluded.updated_at",
            params![id, vec.len() as i64, encode_vec_bytes(vec), now],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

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
            Some(b) => cosine_similarity(query_vec, &decode_vec_bytes(&b)),
            None => 0.0,
        }
    }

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
            Some(b) => cosine_similarity(query_vec, &decode_vec_bytes(&b)),
            None => 0.0,
        }
    }

    /// Cross-layer bridge: when reading a KB document, surface high-confidence active memories
    /// sharing any entity with that document (e.g. deployment caveats learned in production).
    fn memory_caveats_for_doc_locked(conn: &Connection, doc_id: &str) -> Vec<String> {
        let mut stmt = match conn.prepare(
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
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map(params![doc_id], |r| r.get::<_, String>(0))
            .map(|iter| iter.flatten().collect())
            .unwrap_or_default()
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
        "改为", "改成", "迁移到", "换成", "不再", "取消", "switched to", "migrated to", "changed to", "no longer",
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
