use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};

use async_trait::async_trait;
use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use astmora_core::{
    domain::{atomic_write_bytes, build_fts_or_query, tokenize_for_fts, AgentConfig, SessionKind},
    llm::{LlmClient, ToolDefinition},
    memory::{
        cosine_similarity_f32_le_bytes, encode_vec_f32_le, ensure_git_info_exclude_astmora,
        sqlite_data_version, MemoryRecord, VectorSlab,
    },
    runtime::{RuntimeHook, ToolContext, ToolExecutionOutput, ToolProvider, ToolSafetyClass},
};

use super::{
    doc_vault::{parse_yaml_inline_list, unquote, yaml_scalar},
    store::MindStore,
};

pub const EXPERIENCES_COLLECTION_ID: &str = "experiences";
pub const EXPERIENCES_COLLECTION_NAME: &str = "实战经验";

const EXPERIENCE_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS experience_cards (
    id              TEXT PRIMARY KEY,
    rel_path        TEXT NOT NULL,
    title           TEXT NOT NULL,
    kind            TEXT NOT NULL DEFAULT 'pitfall',
    status          TEXT NOT NULL DEFAULT 'verified',
    load_policy     TEXT NOT NULL DEFAULT 'auto',
    projects_json   TEXT NOT NULL DEFAULT '[]',
    skills_json     TEXT NOT NULL DEFAULT '[]',
    agents_json     TEXT NOT NULL DEFAULT '[]',
    devices_json    TEXT NOT NULL DEFAULT '[]',
    tags_json       TEXT NOT NULL DEFAULT '[]',
    priority        INTEGER NOT NULL DEFAULT 50,
    hits            INTEGER NOT NULL DEFAULT 0,
    source_session  TEXT NOT NULL DEFAULT '',
    trigger_text    TEXT NOT NULL DEFAULT '',
    solution_brief  TEXT NOT NULL DEFAULT '',
    body_markdown   TEXT NOT NULL DEFAULT '',
    updated_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_experience_cards_status
    ON experience_cards (status, load_policy, priority DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS experience_cards_fts USING fts5(
    id UNINDEXED,
    title_tokens,
    trigger_tokens,
    body_tokens,
    tags_tokens
);

CREATE TABLE IF NOT EXISTS experience_vectors (
    exp_id      TEXT PRIMARY KEY,
    model_key   TEXT NOT NULL DEFAULT '',
    dim         INTEGER NOT NULL,
    vec_blob    BLOB NOT NULL,
    updated_at  TEXT NOT NULL
);
"#;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExperienceCard {
    pub id: String,
    pub rel_path: String,
    pub title: String,
    /// `pitfall` | `debug` | `playbook` | `tuning`
    pub kind: String,
    /// `verified` | `draft` | `deprecated`
    pub status: String,
    /// `always` | `auto` | `on_demand`
    pub load: String,
    #[serde(default)]
    pub projects: Vec<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub agents: Vec<String>,
    #[serde(default)]
    pub devices: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_priority")]
    pub priority: i64,
    #[serde(default)]
    pub hits: i64,
    #[serde(default)]
    pub source_session: String,
    #[serde(default)]
    pub trigger_text: String,
    #[serde(default)]
    pub solution_brief: String,
    #[serde(default)]
    pub body_markdown: String,
    pub updated_at: String,
}

fn default_priority() -> i64 {
    50
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpsertExperienceReq {
    #[serde(default)]
    pub id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub load: Option<String>,
    #[serde(default)]
    pub projects: Vec<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub agents: Vec<String>,
    #[serde(default)]
    pub devices: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub priority: Option<i64>,
    #[serde(default)]
    pub source_session: Option<String>,
    pub body_markdown: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ExperienceFilter {
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub skill: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ExperienceRecallQuery {
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub kinds: Vec<String>,
    /// When `Some("always")`, deterministically returns `load=always` guardrails matching dimensions.
    #[serde(default)]
    pub load_mode: Option<String>,
    #[serde(default = "default_exp_limit")]
    pub limit: usize,
    #[serde(default)]
    pub record_hits: bool,
    /// Optional fail-open embedding timeout for fast pre-turn / post-tool recall hooks.
    #[serde(default)]
    pub embed_timeout_ms: Option<u64>,
    /// When true (e.g. Channel 4 tool-error recall), do not hard-drop domain-skill cards when
    /// the project or error text matches even if `skills` only names the generic execution tool.
    #[serde(default)]
    pub relaxed_skill_gate: bool,
}

fn default_exp_limit() -> usize {
    3
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExperienceHit {
    pub card: ExperienceCard,
    pub score: f32,
    pub specificity_label: String,
    pub match_reason: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ExperienceRebuildReport {
    pub experiences_dir: String,
    pub scanned: usize,
    pub indexed: usize,
    pub errors: Vec<String>,
}

#[derive(Default)]
struct ExpVecCache {
    loaded: bool,
    data_version: i64,
    model_key: String,
    slab: Option<VectorSlab<String>>,
}

#[derive(Clone)]
pub struct ExperienceService {
    store: MindStore,
    exp_dir: PathBuf,
    workspace_root: PathBuf,
    dirty_hits: Arc<StdMutex<HashSet<String>>>,
    vec_cache: Arc<StdMutex<ExpVecCache>>,
}

impl ExperienceService {
    pub fn new(store: MindStore, data_dir: &Path, workspace_root: PathBuf) -> Result<Self, String> {
        let exp_dir = super::vault_layout::resolve_vault_root(data_dir);
        std::fs::create_dir_all(&exp_dir)
            .map_err(|e| format!("create vault dir '{}': {e}", exp_dir.display()))?;
        {
            let conn = store.conn().lock().expect("mind sqlite poisoned");
            conn.execute_batch(EXPERIENCE_SCHEMA_SQL)
                .map_err(|e| format!("init experience_cards schema: {e}"))?;
            let _ = conn.execute(
                "ALTER TABLE experience_vectors ADD COLUMN model_key TEXT NOT NULL DEFAULT ''",
                [],
            );
        }
        let _ = store.ensure_collection(
            EXPERIENCES_COLLECTION_ID,
            EXPERIENCES_COLLECTION_NAME,
            "实战避坑指南、排障套路与 Skill×项目 交叉经验卡（Markdown 真源，按问题侧建向量索引并支持多维精准召回）。",
            "user",
            &exp_dir.display().to_string(),
            false,
        );
        Ok(Self {
            store,
            exp_dir,
            workspace_root,
            dirty_hits: Arc::new(StdMutex::new(HashSet::new())),
            vec_cache: Arc::new(StdMutex::new(ExpVecCache::default())),
        })
    }

    pub fn exp_dir(&self) -> &Path {
        &self.exp_dir
    }

    pub fn runtime_hook(&self) -> Arc<dyn RuntimeHook> {
        Arc::new(ExperienceRuntimeHook {
            service: self.clone(),
        })
    }

    pub fn runtime_hook_with_llm(
        &self,
        _llm: Option<(Arc<dyn LlmClient>, String)>,
    ) -> Arc<dyn RuntimeHook> {
        self.runtime_hook()
    }

    pub async fn promote_from_memory_record(
        &self,
        rec: &MemoryRecord,
        override_title: Option<&str>,
        override_kind: Option<&str>,
        extra_projects: &[String],
        extra_skills: &[String],
    ) -> Result<(ExperienceCard, bool), String> {
        let mut projects: Vec<String> = rec
            .scope
            .strip_prefix("domain:")
            .and_then(normalize_project_slug)
            .into_iter()
            .collect();
        for p in extra_projects {
            if let Some(slug) = normalize_project_slug(p) {
                projects.push(slug);
            }
        }
        let projects = normalize_list(&projects);
        let skills = normalize_list(extra_skills);

        let title = override_title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| derive_title_from_text(&rec.content, 72));
        let kind = override_kind
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                if rec.kind.eq_ignore_ascii_case("rule") {
                    "playbook".to_owned()
                } else {
                    "pitfall".to_owned()
                }
            });
        let load = if rec.pinned && !projects.is_empty() && !skills.is_empty() {
            "always".to_owned()
        } else {
            "auto".to_owned()
        };
        let mut tags = rec.tags.clone();
        tags.push("from-memory".to_owned());
        tags.push(format!("mem:{}", rec.id));
        let body_markdown = format!(
            "## 触发场景 / 症状\n适用于范围 `{}`（由核心记忆 `{}` 晋升）。\n\n## 解决做法 / 避坑要点\n{}\n",
            rec.scope,
            rec.id,
            rec.content.trim()
        );
        self.upsert_dedup(UpsertExperienceReq {
            id: None,
            title,
            kind: Some(kind),
            status: Some("verified".to_owned()),
            load: Some(load),
            projects,
            skills,
            agents: Vec::new(),
            devices: Vec::new(),
            tags,
            priority: Some(if rec.pinned { 80 } else { 65 }),
            source_session: Some(format!("memory:{}", rec.id)),
            body_markdown,
        })
        .await
    }

    pub fn tool_provider(&self) -> Arc<dyn ToolProvider> {
        Arc::new(ExperienceToolProvider {
            service: self.clone(),
        })
    }

    /// Upsert an experience card: writes canonical YAML-frontmatter Markdown to `vault/`
    /// FIRST (SSOT), then indexes into `experience_cards`, FTS5, problem-side vector, and KB.
    pub async fn upsert(&self, req: UpsertExperienceReq) -> Result<ExperienceCard, String> {
        self.upsert_inner(req).await.map(|(card, _)| card)
    }

    pub async fn upsert_dedup(
        &self,
        req: UpsertExperienceReq,
    ) -> Result<(ExperienceCard, bool), String> {
        self.upsert_inner(req).await
    }

    async fn upsert_inner(
        &self,
        req: UpsertExperienceReq,
    ) -> Result<(ExperienceCard, bool), String> {
        let title = req.title.trim();
        if title.is_empty() {
            return Err("experience title cannot be empty".to_owned());
        }
        let explicit_id = req
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(sanitize_id);

        let req_projects = normalize_project_list(&req.projects);
        let body_trimmed = req.body_markdown.trim();
        let (req_trigger_preview, _) = extract_trigger_and_solution(body_trimmed);
        let (existing, deduped) = if let Some(ref eid) = explicit_id {
            (self.get(eid).ok().flatten(), false)
        } else {
            let active_cards: Vec<ExperienceCard> = self
                .list_all_raw()
                .unwrap_or_default()
                .into_iter()
                .filter(|c| {
                    c.status != "deprecated"
                        && c.status != "archived"
                        && projects_overlap(&c.projects, &req_projects)
                })
                .collect();
            let exact = active_cards
                .iter()
                .find(|c| c.title.trim().eq_ignore_ascii_case(title))
                .cloned();
            if exact.is_some() {
                (exact, true)
            } else if !active_cards.is_empty() && !self.store.embedder().is_local_hash() {
                // Semantic near-duplicate guard: avoid spawning near-identical cards under slightly
                // reworded titles within the same project scope (cosine >= 0.92).
                let probe_text = if req_trigger_preview.trim().is_empty() {
                    title.to_owned()
                } else {
                    format!("{title}\n{req_trigger_preview}")
                };
                let qvec = self
                    .store
                    .embedder()
                    .embed_query_with_timeout(&probe_text, Duration::from_millis(900))
                    .await
                    .unwrap_or_default();
                let sem_match = if !qvec.is_empty() {
                    let eligible_ids: HashSet<&str> =
                        active_cards.iter().map(|c| c.id.as_str()).collect();
                    let best_id = {
                        let conn = self.store.conn().lock().expect("mind sqlite poisoned");
                        self.search_exp_vec_slab_locked(&conn, &qvec, &eligible_ids, 0.92, 3)
                            .ok()
                            .and_then(|sims| {
                                sims.into_iter()
                                    .max_by(|a, b| a.1.total_cmp(&b.1))
                                    .map(|(id, _)| id)
                            })
                    };
                    best_id.and_then(|bid| active_cards.into_iter().find(|c| c.id == bid))
                } else {
                    None
                };
                let is_dedup = sem_match.is_some();
                (sem_match, is_dedup)
            } else {
                (None, false)
            }
        };

        let id = explicit_id
            .or_else(|| existing.as_ref().map(|c| c.id.clone()))
            .unwrap_or_else(|| format!("exp_{}", &Uuid::new_v4().simple().to_string()[..10]));

        let kind = normalize_kind(req.kind.as_deref().unwrap_or("pitfall"));
        let req_status = normalize_status(req.status.as_deref().unwrap_or("verified"));
        let status = if deduped {
            if let Some(prev) = existing.as_ref() {
                if status_rank(&prev.status) > status_rank(&req_status)
                    && req.status.as_deref() != Some("deprecated")
                {
                    prev.status.clone()
                } else {
                    req_status
                }
            } else {
                req_status
            }
        } else {
            req_status
        };
        let load = normalize_load(req.load.as_deref().unwrap_or("auto"));
        let merge_lists = |prev_items: &[String], next_items: &[String]| -> Vec<String> {
            let mut combined = prev_items.to_vec();
            combined.extend_from_slice(next_items);
            normalize_list(&combined)
        };
        let (projects, skills, agents, devices, tags) = if deduped {
            if let Some(prev) = existing.as_ref() {
                let mut combined_projects = prev.projects.clone();
                combined_projects.extend_from_slice(&req_projects);
                (
                    normalize_project_list(&combined_projects),
                    merge_lists(&prev.skills, &req.skills),
                    merge_lists(&prev.agents, &req.agents),
                    merge_lists(&prev.devices, &req.devices),
                    merge_lists(&prev.tags, &req.tags),
                )
            } else {
                (
                    req_projects,
                    normalize_list(&req.skills),
                    normalize_list(&req.agents),
                    normalize_list(&req.devices),
                    normalize_list(&req.tags),
                )
            }
        } else {
            (
                req_projects,
                normalize_list(&req.skills),
                normalize_list(&req.agents),
                normalize_list(&req.devices),
                normalize_list(&req.tags),
            )
        };
        let priority = req
            .priority
            .or_else(|| {
                if deduped {
                    existing.as_ref().map(|e| e.priority)
                } else {
                    None
                }
            })
            .unwrap_or(50)
            .clamp(0, 100);
        let hits = existing.as_ref().map(|e| e.hits).unwrap_or(0);
        let source_session = req
            .source_session
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                if deduped {
                    existing.as_ref().map(|e| e.source_session.clone())
                } else {
                    None
                }
            })
            .unwrap_or_default();
        let body_markdown = req.body_markdown.trim().to_owned();
        let now = Utc::now().to_rfc3339();

        let rel_path = compute_experience_rel_path_in(&self.exp_dir, &id, &projects, &skills);
        let (trigger_text, solution_brief) = extract_trigger_and_solution(&body_markdown);

        let card = ExperienceCard {
            id: id.clone(),
            rel_path: rel_path.clone(),
            title: title.to_owned(),
            kind,
            status,
            load,
            projects,
            skills,
            agents,
            devices,
            tags,
            priority,
            hits,
            source_session,
            trigger_text,
            solution_brief,
            body_markdown,
            updated_at: now,
        };

        // Remove old file if path changed due to re-binding project/skill.
        if let Some(prev) = existing.as_ref() {
            if prev.rel_path != card.rel_path {
                let _ = std::fs::remove_file(self.exp_dir.join(&prev.rel_path));
            }
        }

        // Write Markdown SSOT atomically (and auto-exclude `/.astmora/` in `.git/info/exclude`).
        if let Some(rest) = card.rel_path.strip_prefix("projects/") {
            if let Some((slug, _)) = rest.split_once('/') {
                ensure_git_info_exclude_astmora(&self.exp_dir.join("projects").join(slug));
            }
        }
        let abs_path = self.exp_dir.join(&card.rel_path);
        if let Some(parent) = abs_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create experience parent dir: {e}"))?;
        }
        let encoded = encode_experience_markdown(&card);
        atomic_write_bytes(&abs_path, encoded.as_bytes())
            .map_err(|e| format!("write experience markdown '{}': {e}", abs_path.display()))?;

        self.index_card(&card).await?;
        Ok((card, deduped))
    }

    pub fn get(&self, id: &str) -> Result<Option<ExperienceCard>, String> {
        let conn = self.store.conn().lock().expect("mind sqlite poisoned");
        conn.query_row(
            "SELECT id, rel_path, title, kind, status, load_policy,
                    projects_json, skills_json, agents_json, devices_json, tags_json,
                    priority, hits, source_session, trigger_text, solution_brief,
                    body_markdown, updated_at
             FROM experience_cards WHERE id = ?1 LIMIT 1",
            params![id.trim()],
            row_to_experience,
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn list(&self, filter: &ExperienceFilter) -> Result<Vec<ExperienceCard>, String> {
        let all = self.list_all_raw()?;
        let proj = filter
            .project
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let skill = filter
            .skill
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let agent = filter
            .agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let kind = filter
            .kind
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let status = filter
            .status
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let tag = filter
            .tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_start_matches('#').to_lowercase());
        let needle = filter
            .q
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);

        let mut out: Vec<ExperienceCard> = all
            .into_iter()
            .filter(|c| {
                if let Some(ref p) = proj {
                    if !c.projects.iter().any(|x| x.to_lowercase() == *p) {
                        return false;
                    }
                }
                if let Some(ref s) = skill {
                    if !c.skills.iter().any(|x| x.to_lowercase() == *s) {
                        return false;
                    }
                }
                if let Some(ref a) = agent {
                    if !c.agents.iter().any(|x| x.to_lowercase() == *a) {
                        return false;
                    }
                }
                if let Some(ref k) = kind {
                    if c.kind.to_lowercase() != *k {
                        return false;
                    }
                }
                if let Some(ref st) = status {
                    if st != "all" && c.status.to_lowercase() != *st {
                        return false;
                    }
                }
                if let Some(ref tg) = tag {
                    if !c.tags.iter().any(|x| x.to_lowercase() == *tg) {
                        return false;
                    }
                }
                if let Some(ref q) = needle {
                    let hay = format!(
                        "{} {} {} {} {} {}",
                        c.title,
                        c.trigger_text,
                        c.solution_brief,
                        c.projects.join(" "),
                        c.skills.join(" "),
                        c.tags.join(" ")
                    )
                    .to_lowercase();
                    if !hay.contains(q) {
                        return false;
                    }
                }
                true
            })
            .collect();

        out.sort_by(|a, b| {
            status_rank(&b.status)
                .cmp(&status_rank(&a.status))
                .then_with(|| b.priority.cmp(&a.priority))
                .then_with(|| b.hits.cmp(&a.hits))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        Ok(out)
    }

    pub fn delete(&self, id: &str) -> Result<bool, String> {
        let Some(card) = self.get(id)? else {
            return Ok(false);
        };
        let _ = std::fs::remove_file(self.exp_dir.join(&card.rel_path));
        {
            let conn = self.store.conn().lock().expect("mind sqlite poisoned");
            conn.execute(
                "DELETE FROM experience_cards WHERE id = ?1",
                params![card.id],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "DELETE FROM experience_cards_fts WHERE id = ?1",
                params![card.id],
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "DELETE FROM experience_vectors WHERE exp_id = ?1",
                params![card.id],
            )
            .map_err(|e| e.to_string())?;
        }
        self.vec_cache_remove(&card.id);
        // Also remove mirrored KB document if present.
        let source_path = format!("experiences/{}", card.rel_path);
        if let Ok(docs) = self
            .store
            .list_documents(Some(EXPERIENCES_COLLECTION_ID), false)
        {
            for d in docs {
                if d.source_path == source_path {
                    let _ = self.store.delete_document(&d.id);
                }
            }
        }
        Ok(true)
    }

    pub fn list_tag_counts(&self) -> Vec<(String, usize)> {
        let Ok(cards) = self.list_all_raw() else {
            return Vec::new();
        };
        let mut map: HashMap<String, (String, usize)> = HashMap::new();
        for c in cards {
            if c.status == "deprecated" {
                continue;
            }
            for t in c.tags {
                let key = t.to_lowercase();
                map.entry(key)
                    .and_modify(|(_, cnt)| *cnt += 1)
                    .or_insert((t, 1));
            }
        }
        map.into_values().collect()
    }

    pub fn increment_hits(&self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        {
            let conn = self.store.conn().lock().expect("mind sqlite poisoned");
            for id in ids {
                let _ = conn.execute(
                    "UPDATE experience_cards SET hits = hits + 1 WHERE id = ?1",
                    params![id],
                );
            }
        }
        if let Ok(mut dirty) = self.dirty_hits.lock() {
            for id in ids {
                dirty.insert(id.clone());
            }
        }
    }

    /// Auto-graduate `draft` experience cards whose verified recall `hits >= min_hits`
    /// to `verified`, persisting updated frontmatter atomically to Markdown SSOT.
    pub fn promote_proven_drafts(&self, min_hits: i64) -> usize {
        let threshold = min_hits.max(1);
        let candidate_ids: Vec<String> = {
            let conn = self.store.conn().lock().expect("mind sqlite poisoned");
            let Ok(mut stmt) = conn
                .prepare("SELECT id FROM experience_cards WHERE status = 'draft' AND hits >= ?1")
            else {
                return 0;
            };
            stmt.query_map(params![threshold], |r| r.get::<_, String>(0))
                .ok()
                .map(|iter| iter.flatten().collect())
                .unwrap_or_default()
        };
        if candidate_ids.is_empty() {
            return 0;
        }
        let now = Utc::now().to_rfc3339();
        let mut graduated_ids = Vec::new();
        for id in candidate_ids {
            let changed = {
                let conn = self.store.conn().lock().expect("mind sqlite poisoned");
                conn.execute(
                    "UPDATE experience_cards SET status = 'verified', updated_at = ?2 WHERE id = ?1 AND status = 'draft'",
                    params![id, now],
                )
                .unwrap_or(0)
            };
            if changed == 0 {
                continue;
            }
            let Ok(Some(card)) = self.get(&id) else {
                continue;
            };
            let abs = self.exp_dir.join(&card.rel_path);
            if let Some(parent) = abs.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let encoded = encode_experience_markdown(&card);
            if atomic_write_bytes(&abs, encoded.as_bytes()).is_ok() {
                graduated_ids.push(id);
            }
        }
        if !graduated_ids.is_empty() {
            if let Ok(mut dirty) = self.dirty_hits.lock() {
                for id in &graduated_ids {
                    dirty.remove(id);
                }
            }
        }
        graduated_ids.len()
    }

    /// Enforce hard cap (`max_always`, default 3) on active `load: always` cards per project so
    /// Round-0 `<kb-hints>` injection stays bounded and high-signal forever.
    /// Excess lowest-(priority, hits, updated_at) cards are demoted to `load: auto`.
    pub fn enforce_project_always_cap(&self, project_slug: &str, max_always: usize) -> usize {
        let slug = project_slug.trim().to_ascii_lowercase();
        if slug.is_empty() || max_always == 0 {
            return 0;
        }
        let Ok(all) = self.list_all_raw() else {
            return 0;
        };
        let mut matching: Vec<ExperienceCard> = all
            .into_iter()
            .filter(|c| {
                c.status != "deprecated"
                    && c.load.eq_ignore_ascii_case("always")
                    && c.projects.iter().any(|p| p.eq_ignore_ascii_case(&slug))
            })
            .collect();
        if matching.len() <= max_always {
            return 0;
        }
        matching.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| b.hits.cmp(&a.hits))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        let now = Utc::now().to_rfc3339();
        let mut demoted = 0usize;
        for card in matching.into_iter().skip(max_always) {
            let changed = {
                let conn = self.store.conn().lock().expect("mind sqlite poisoned");
                conn.execute(
                    "UPDATE experience_cards SET load_policy = 'auto', updated_at = ?2 WHERE id = ?1",
                    params![card.id, now],
                )
                .unwrap_or(0)
            };
            if changed == 0 {
                continue;
            }
            if let Ok(Some(updated)) = self.get(&card.id) {
                let abs = self.exp_dir.join(&updated.rel_path);
                if let Some(parent) = abs.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = atomic_write_bytes(&abs, encode_experience_markdown(&updated).as_bytes());
                demoted += 1;
            }
        }
        demoted
    }

    /// Archive (`status = 'deprecated'`) experience cards that have sat unused (`hits == 0`)
    /// for at least `stale_days` days (default 30) and are not pinned as `load: always`.
    pub fn archive_stale_zero_hit_cards(&self, stale_days: i64) -> usize {
        let cutoff = (Utc::now() - chrono::Duration::days(stale_days.max(1))).to_rfc3339();
        let candidate_ids: Vec<String> = {
            let conn = self.store.conn().lock().expect("mind sqlite poisoned");
            let Ok(mut stmt) = conn.prepare(
                "SELECT id FROM experience_cards
                 WHERE status IN ('draft', 'verified')
                   AND hits = 0
                   AND load_policy != 'always'
                   AND updated_at < ?1",
            ) else {
                return 0;
            };
            stmt.query_map(params![cutoff], |r| r.get::<_, String>(0))
                .ok()
                .map(|iter| iter.flatten().collect())
                .unwrap_or_default()
        };
        if candidate_ids.is_empty() {
            return 0;
        }
        let now = Utc::now().to_rfc3339();
        let mut archived = 0usize;
        for id in candidate_ids {
            let changed = {
                let conn = self.store.conn().lock().expect("mind sqlite poisoned");
                conn.execute(
                    "UPDATE experience_cards SET status = 'deprecated', updated_at = ?2 WHERE id = ?1",
                    params![id, now],
                )
                .unwrap_or(0)
            };
            if changed == 0 {
                continue;
            }
            if let Ok(Some(card)) = self.get(&id) {
                let abs = self.exp_dir.join(&card.rel_path);
                if let Some(parent) = abs.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = atomic_write_bytes(&abs, encode_experience_markdown(&card).as_bytes());
                archived += 1;
            }
        }
        archived
    }

    /// Run full lifecycle metabolism sweep:
    /// 1. Graduate proven drafts (`hits >= 2` -> `verified`)
    /// 2. Enforce `load: always` hard cap (`<= 3` per project)
    /// 3. Archive 30-day 0-hit stale cards (`deprecated`)
    pub fn run_metabolism_cycle(&self) -> (usize, usize, usize) {
        let graduated = self.promote_proven_drafts(2);
        let mut projects: HashSet<String> = HashSet::new();
        if let Ok(all) = self.list_all_raw() {
            for c in all {
                if c.load.eq_ignore_ascii_case("always") && c.status != "deprecated" {
                    for p in c.projects {
                        projects.insert(p);
                    }
                }
            }
        }
        let mut demoted = 0usize;
        for slug in projects {
            demoted += self.enforce_project_always_cap(&slug, 3);
        }
        let archived = self.archive_stale_zero_hit_cards(30);
        (graduated, demoted, archived)
    }

    /// Persist accumulated `hits` counters back to `.data/experiences/**/*.md` YAML frontmatter
    /// so experience reuse history survives a full SQLite rebuild.
    pub fn flush_hits_to_disk(&self) -> usize {
        let pending: Vec<String> = {
            let Ok(mut dirty) = self.dirty_hits.lock() else {
                return 0;
            };
            if dirty.is_empty() {
                return 0;
            }
            dirty.drain().collect()
        };
        let mut flushed = 0usize;
        for id in pending {
            let Ok(Some(card)) = self.get(&id) else {
                continue;
            };
            let abs = self.exp_dir.join(&card.rel_path);
            let encoded = encode_experience_markdown(&card);
            if atomic_write_bytes(&abs, encoded.as_bytes()).is_ok() {
                flushed += 1;
            }
        }
        flushed
    }

    /// Re-embed active experience cards whose vector is missing or dimension mismatches active embedder.
    pub async fn reindex_vectors(&self, force: bool) -> Result<usize, String> {
        let probe = self.store.embedder().embed("vector dimension probe").await;
        if probe.is_empty() {
            return Err("active embedder returned empty vector".to_owned());
        }
        let target_dim = probe.len() as i64;
        let model_key = self.store.embedder().model_key().to_owned();
        let targets: Vec<ExperienceCard> = {
            let existing_meta: HashMap<String, (i64, String)> = {
                let conn = self.store.conn().lock().expect("mind sqlite poisoned");
                conn.prepare("SELECT exp_id, dim, model_key FROM experience_vectors")
                    .and_then(|mut s| {
                        let rows = s.query_map([], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                (r.get::<_, i64>(1)?, r.get::<_, String>(2)?),
                            ))
                        })?;
                        Ok(rows.filter_map(Result::ok).collect::<HashMap<_, _>>())
                    })
                    .unwrap_or_default()
            };
            self.list_all_raw()?
                .into_iter()
                .filter(|c| {
                    c.status != "deprecated"
                        && (force
                            || !existing_meta.get(&c.id).is_some_and(|(d, mk)| {
                                *d == target_dim && (mk.is_empty() || mk == &model_key)
                            }))
                })
                .collect()
        };
        let now = Utc::now().to_rfc3339();
        let mut reindexed = 0usize;
        for chunk in targets.chunks(32) {
            let inputs: Vec<String> = chunk
                .iter()
                .map(|card| {
                    format!(
                        "{} | 触发场景: {} | 项目: {} | Skill: {} | 标签: {}",
                        card.title,
                        if card.trigger_text.is_empty() {
                            &card.solution_brief
                        } else {
                            &card.trigger_text
                        },
                        card.projects.join(" "),
                        card.skills.join(" "),
                        card.tags.join(" "),
                    )
                })
                .collect();
            let vecs = self.store.embedder().embed_batch(&inputs).await;
            let mut conn = self.store.conn().lock().expect("mind sqlite poisoned");
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            for (card, vec) in chunk.iter().zip(vecs.iter()) {
                if vec.is_empty() {
                    continue;
                }
                let blob = encode_vec_f32_le(vec);
                tx.execute(
                    "INSERT OR REPLACE INTO experience_vectors (exp_id, model_key, dim, vec_blob, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![card.id, model_key, vec.len() as i64, blob, now],
                )
                .map_err(|e| format!("upsert experience_vectors: {e}"))?;
                reindexed += 1;
            }
            tx.commit().map_err(|e| e.to_string())?;
        }
        if reindexed > 0 {
            self.vec_cache_invalidate();
        }
        Ok(reindexed)
    }

    /// Re-embed experience cards that are missing vectors or stuck on a degraded dimension / stale model_key.
    pub async fn heal_degraded_vectors(&self, target_dim: usize, max_batch: usize) -> usize {
        if target_dim == 0 || max_batch == 0 {
            return 0;
        }
        let model_key = self.store.embedder().model_key().to_owned();
        let stale_ids: Vec<String> = {
            let conn = self.store.conn().lock().expect("mind sqlite poisoned");
            let Ok(mut stmt) = conn.prepare(
                "SELECT c.id FROM experience_cards c
                 LEFT JOIN experience_vectors v ON v.exp_id = c.id
                 WHERE c.status != 'deprecated'
                   AND (v.exp_id IS NULL OR v.dim != ?1 OR (v.model_key != '' AND v.model_key != ?2))
                 LIMIT ?3",
            ) else {
                return 0;
            };
            stmt.query_map(
                params![target_dim as i64, model_key, max_batch as i64],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .map(|iter| iter.flatten().collect())
            .unwrap_or_default()
        };
        let mut healed = 0usize;
        for id in stale_ids {
            let Ok(Some(card)) = self.get(&id) else {
                continue;
            };
            let problem_embed_input = format!(
                "{} | 触发场景: {} | 项目: {} | Skill: {} | 标签: {}",
                card.title,
                if card.trigger_text.is_empty() {
                    &card.solution_brief
                } else {
                    &card.trigger_text
                },
                card.projects.join(" "),
                card.skills.join(" "),
                card.tags.join(" "),
            );
            let vec = self.store.embedder().embed(&problem_embed_input).await;
            if vec.len() == target_dim {
                let blob = encode_vec_f32_le(&vec);
                let now = Utc::now().to_rfc3339();
                let conn = self.store.conn().lock().expect("mind sqlite poisoned");
                if conn
                    .execute(
                        "INSERT OR REPLACE INTO experience_vectors (exp_id, model_key, dim, vec_blob, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![card.id, model_key, vec.len() as i64, blob, now],
                    )
                    .is_ok()
                {
                    healed += 1;
                }
            }
        }
        if healed > 0 {
            self.vec_cache_invalidate();
        }
        healed
    }

    /// Rebuild `experience_cards`, FTS5, problem-side 2560d vectors, and KB mirrors from
    /// every `.md` file under `.data/experiences/`.
    pub async fn rebuild_from_disk(&self) -> ExperienceRebuildReport {
        let _ = std::fs::create_dir_all(&self.exp_dir);
        let mut report = ExperienceRebuildReport {
            experiences_dir: self.exp_dir.display().to_string(),
            ..Default::default()
        };

        let mut files = Vec::new();
        collect_experience_md_files(&self.exp_dir, &mut files);
        files.sort();

        // Clear stale rows before re-indexing disk SSOT.
        {
            let conn = self.store.conn().lock().expect("mind sqlite poisoned");
            let _ = conn.execute("DELETE FROM experience_cards", []);
            let _ = conn.execute("DELETE FROM experience_cards_fts", []);
            let _ = conn.execute("DELETE FROM experience_vectors", []);
        }
        self.vec_cache_invalidate();

        for path in files {
            report.scanned += 1;
            let Ok(raw) = std::fs::read_to_string(&path) else {
                report
                    .errors
                    .push(format!("read failed: {}", path.display()));
                continue;
            };
            let rel_path = path
                .strip_prefix(&self.exp_dir)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| {
                    path.file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("exp.md")
                        .to_owned()
                });
            let Some(card) = parse_experience_markdown(&rel_path, &raw) else {
                report.errors.push(format!("parse skipped: {rel_path}"));
                continue;
            };
            match self.index_card(&card).await {
                Ok(()) => report.indexed += 1,
                Err(e) => report.errors.push(format!("{rel_path}: {e}")),
            }
        }
        // Purge any legacy `experiences` mirror rows previously duplicated into `kb_documents`.
        self.purge_legacy_experience_kb_mirrors();
        report
    }

    /// Content-idempotent incremental reconciliation from `.data/experiences/**/*.md`.
    /// Safe to run at server boot and from the live filesystem watcher: skips unchanged cards
    /// (zero re-embedding cost, no feedback loop with `flush_hits_to_disk`), indexes new/edited
    /// cards, and removes deleted cards from SQLite.
    pub async fn sync_from_disk_incremental(&self) -> ExperienceRebuildReport {
        let _ = std::fs::create_dir_all(&self.exp_dir);
        let mut report = ExperienceRebuildReport {
            experiences_dir: self.exp_dir.display().to_string(),
            ..Default::default()
        };

        let mut files = Vec::new();
        collect_experience_md_files(&self.exp_dir, &mut files);
        files.sort();

        let existing_cards: HashMap<String, ExperienceCard> = self
            .list_all_raw()
            .unwrap_or_default()
            .into_iter()
            .map(|c| (c.id.clone(), c))
            .collect();
        let existing_vecs: HashSet<String> = {
            let conn = self.store.conn().lock().expect("mind sqlite poisoned");
            conn.prepare("SELECT exp_id FROM experience_vectors")
                .and_then(|mut s| {
                    let rows = s.query_map([], |r| r.get::<_, String>(0))?;
                    Ok(rows.filter_map(Result::ok).collect::<HashSet<_>>())
                })
                .unwrap_or_default()
        };

        let mut disk_ids: HashSet<String> = HashSet::new();
        for path in files {
            report.scanned += 1;
            let Ok(raw) = std::fs::read_to_string(&path) else {
                report
                    .errors
                    .push(format!("read failed: {}", path.display()));
                continue;
            };
            let rel_path = path
                .strip_prefix(&self.exp_dir)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| {
                    path.file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("exp.md")
                        .to_owned()
                });
            let Some(mut card) = parse_experience_markdown(&rel_path, &raw) else {
                report.errors.push(format!("parse skipped: {rel_path}"));
                continue;
            };
            disk_ids.insert(card.id.clone());

            let unchanged = existing_cards.get(&card.id).is_some_and(|prev| {
                prev.rel_path == card.rel_path
                    && prev.title == card.title
                    && prev.kind == card.kind
                    && prev.status == card.status
                    && prev.load == card.load
                    && prev.projects == card.projects
                    && prev.skills == card.skills
                    && prev.agents == card.agents
                    && prev.devices == card.devices
                    && prev.tags == card.tags
                    && prev.priority == card.priority
                    && prev.body_markdown.trim() == card.body_markdown.trim()
                    && existing_vecs.contains(&card.id)
            });
            if unchanged {
                continue;
            }
            // Preserve higher in-DB hits count when disk was edited externally without updating hits.
            if let Some(prev) = existing_cards.get(&card.id) {
                card.hits = card.hits.max(prev.hits);
            }
            match self.index_card(&card).await {
                Ok(()) => report.indexed += 1,
                Err(e) => report.errors.push(format!("{rel_path}: {e}")),
            }
        }

        // Remove cards deleted on disk AND their mirrored KB documents.
        let stale_entries: Vec<(String, String)> = existing_cards
            .iter()
            .filter(|(id, _)| !disk_ids.contains(*id))
            .map(|(id, card)| (id.clone(), format!("experiences/{}", card.rel_path)))
            .collect();
        if !stale_entries.is_empty() {
            {
                let conn = self.store.conn().lock().expect("mind sqlite poisoned");
                for (id, _) in &stale_entries {
                    let _ = conn.execute("DELETE FROM experience_cards WHERE id = ?1", params![id]);
                    let _ = conn.execute(
                        "DELETE FROM experience_cards_fts WHERE id = ?1",
                        params![id],
                    );
                    let _ = conn.execute(
                        "DELETE FROM experience_vectors WHERE exp_id = ?1",
                        params![id],
                    );
                }
            }
            for (id, _) in &stale_entries {
                self.vec_cache_remove(id);
            }
        }
        // Ensure legacy `experiences` mirror rows in `kb_documents` stay cleaned up.
        self.purge_legacy_experience_kb_mirrors();
        report
    }

    /// Multi-dimensional, specificity-boosted, abstention-gated precision recall engine.
    pub async fn recall(&self, req: &ExperienceRecallQuery) -> Result<Vec<ExperienceHit>, String> {
        let limit = req.limit.clamp(1, 12);
        let all = self.list_all_raw()?;
        if all.is_empty() {
            return Ok(Vec::new());
        }

        let ctx_project = req
            .project
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let ctx_skills: HashSet<String> = req
            .skills
            .iter()
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let ctx_agent = req
            .agent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let ctx_device = req
            .device_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let kind_filter: HashSet<String> = req
            .kinds
            .iter()
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let query_lower = req.query.trim().to_lowercase();
        let always_only = req
            .load_mode
            .as_deref()
            .map(|s| s.eq_ignore_ascii_case("always"))
            .unwrap_or(false);

        // Step 1: Hard Scope Gate (zero cross-project / deprecated leakage!)
        struct Eligible {
            card: ExperienceCard,
            matched_project: bool,
            matched_skill: bool,
            matched_agent: bool,
            matched_device: bool,
        }

        let mut eligible: Vec<Eligible> = Vec::new();
        for card in all {
            if card.status == "deprecated" {
                continue;
            }
            if !kind_filter.is_empty() && !kind_filter.contains(&card.kind.to_lowercase()) {
                continue;
            }
            if always_only && card.load != "always" {
                continue;
            }
            if !always_only && card.load == "on_demand" && query_lower.is_empty() {
                continue;
            }

            let matched_project = if card.projects.is_empty() {
                false
            } else if let Some(ref p) = ctx_project {
                if card.projects.iter().any(|cp| cp.to_lowercase() == *p) {
                    true
                } else {
                    continue; // Hard gate: wrong project!
                }
            } else if !query_lower.is_empty()
                && card
                    .projects
                    .iter()
                    .any(|cp| query_lower.contains(&cp.to_lowercase()))
            {
                true
            } else {
                continue; // Hard gate: project-bound card cannot leak when project not active/mentioned.
            };

            let matched_skill = if card.skills.is_empty() {
                false
            } else if !ctx_skills.is_empty() {
                let skill_hit = card
                    .skills
                    .iter()
                    .any(|cs| ctx_skills.contains(&cs.to_lowercase()))
                    || (!always_only
                        && !query_lower.is_empty()
                        && card
                            .skills
                            .iter()
                            .any(|cs| query_lower.contains(&cs.to_lowercase())));
                if skill_hit {
                    true
                } else if req.relaxed_skill_gate && !always_only && !query_lower.is_empty() {
                    false
                } else {
                    continue; // Hard gate: wrong skill!
                }
            } else if !always_only
                && !query_lower.is_empty()
                && card
                    .skills
                    .iter()
                    .any(|cs| query_lower.contains(&cs.to_lowercase()))
            {
                true
            } else if req.relaxed_skill_gate && !always_only && !query_lower.is_empty() {
                false
            } else {
                continue; // Skill-bound card only fires when that skill is active or explicitly mentioned.
            };

            let matched_agent = if card.agents.is_empty() {
                false
            } else if let Some(ref a) = ctx_agent {
                if card.agents.iter().any(|ca| ca.to_lowercase() == *a) {
                    true
                } else {
                    continue;
                }
            } else {
                continue;
            };

            let matched_device = if card.devices.is_empty() {
                false
            } else if let Some(ref d) = ctx_device {
                if card.devices.iter().any(|cd| cd.to_lowercase() == *d) {
                    true
                } else {
                    continue;
                }
            } else {
                continue;
            };

            eligible.push(Eligible {
                card,
                matched_project,
                matched_skill,
                matched_agent,
                matched_device,
            });
        }

        if eligible.is_empty() {
            return Ok(Vec::new());
        }

        // Mode A: Deterministic On-Skill-Load / Project-Entry guardrails (`load_mode == "always"`).
        if always_only || query_lower.is_empty() {
            let mut hits: Vec<ExperienceHit> = eligible
                .into_iter()
                .map(|e| {
                    let (spec_mult, spec_label) = specificity_boost(
                        e.matched_project,
                        e.matched_skill,
                        e.matched_agent,
                        e.matched_device,
                    );
                    let status_mult = if e.card.status == "verified" {
                        1.15
                    } else {
                        0.9
                    };
                    let score = spec_mult * status_mult * (0.5 + (e.card.priority as f32 / 100.0));
                    ExperienceHit {
                        card: e.card,
                        score,
                        specificity_label: spec_label.to_owned(),
                        match_reason: "deterministic_always".to_owned(),
                    }
                })
                .collect();
            hits.sort_by(|a, b| b.score.total_cmp(&a.score));
            hits.truncate(limit);
            if req.record_hits {
                let ids: Vec<String> = hits.iter().map(|h| h.card.id.clone()).collect();
                self.increment_hits(&ids);
            }
            return Ok(hits);
        }

        // Mode B: Hybrid BM25 + Problem-Side Vector RRF + Specificity Boost + Abstention Gate.
        let query_vec = if let Some(ms) = req.embed_timeout_ms {
            self.store
                .embedder()
                .embed_query_with_timeout(&req.query, Duration::from_millis(ms.max(1)))
                .await
                .unwrap_or_default()
        } else {
            self.store.embedder().embed_query(&req.query).await
        };
        let fts_query = build_fts_or_query(&req.query);

        let is_remote_embed = !self.store.embedder().is_local_hash();
        let cos_threshold: f32 = if is_remote_embed { 0.44 } else { 0.32 };

        let (fts_ranks, vec_sims): (HashMap<String, usize>, HashMap<String, f32>) = {
            let conn = self.store.conn().lock().expect("mind sqlite poisoned");
            let mut fts_map = HashMap::new();
            if let Some(ref fq) = fts_query {
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT id FROM experience_cards_fts WHERE experience_cards_fts MATCH ?1 ORDER BY bm25(experience_cards_fts) LIMIT 60",
                ) {
                    if let Ok(rows) = stmt.query_map(params![fq], |r| r.get::<_, String>(0)) {
                        for (idx, id) in rows.flatten().enumerate() {
                            fts_map.insert(id, idx);
                        }
                    }
                }
            }

            let eligible_ids: HashSet<&str> = eligible.iter().map(|e| e.card.id.as_str()).collect();
            let slab_min = (cos_threshold - 0.12).max(0.15);
            let sim_map = self.search_exp_vec_slab_locked(
                &conn,
                &query_vec,
                &eligible_ids,
                slab_min,
                (limit * 6).clamp(24, 64),
            )?;
            (fts_map, sim_map)
        };

        // Rank eligible items by vector cosine for RRF.
        let mut vec_ranked: Vec<(String, f32)> = eligible
            .iter()
            .filter_map(|e| vec_sims.get(&e.card.id).map(|s| (e.card.id.clone(), *s)))
            .collect();
        vec_ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        let vec_rank_map: HashMap<String, usize> = vec_ranked
            .into_iter()
            .enumerate()
            .map(|(i, (id, _))| (id, i))
            .collect();

        let mut scored: Vec<ExperienceHit> = Vec::new();
        for e in eligible {
            let fts_r = fts_ranks.get(&e.card.id).copied();
            let cos = vec_sims.get(&e.card.id).copied().unwrap_or(0.0);
            let vec_r = vec_rank_map.get(&e.card.id).copied();

            if req.relaxed_skill_gate
                && !e.card.skills.is_empty()
                && !e.matched_skill
                && !e.matched_project
                && fts_r.is_none()
            {
                continue;
            }

            // Abstention Gate: reject unrelated noise!
            if fts_r.is_none() && cos < cos_threshold {
                continue;
            }

            let mut rrf = 0.0f32;
            if let Some(r) = fts_r {
                rrf += 1.0 / (40.0 + r as f32);
            }
            if cos >= cos_threshold {
                if let Some(r) = vec_r {
                    rrf += 1.2 / (40.0 + r as f32);
                }
                rrf += cos * 0.04;
            }

            let (spec_mult, spec_label) = specificity_boost(
                e.matched_project,
                e.matched_skill,
                e.matched_agent,
                e.matched_device,
            );
            let status_mult = if e.card.status == "verified" {
                1.15
            } else {
                0.90
            };
            let hits_mult = 1.0 + (0.08 * ((1.0 + e.card.hits.max(0) as f32).ln())).min(0.25);
            let final_score = rrf * spec_mult * status_mult * hits_mult;

            let reason = match (fts_r.is_some(), cos >= cos_threshold) {
                (true, true) => format!("hybrid(fts+vec={cos:.2})"),
                (false, true) => format!("semantic(cos={cos:.2})"),
                (true, false) => "lexical(bm25)".to_owned(),
                _ => "match".to_owned(),
            };

            scored.push(ExperienceHit {
                card: e.card,
                score: final_score,
                specificity_label: spec_label.to_owned(),
                match_reason: reason,
            });
        }

        scored.sort_by(|a, b| b.score.total_cmp(&a.score));
        scored.truncate(limit);
        if req.record_hits && !scored.is_empty() {
            let ids: Vec<String> = scored.iter().map(|h| h.card.id.clone()).collect();
            self.increment_hits(&ids);
        }
        Ok(scored)
    }

    async fn index_card(&self, card: &ExperienceCard) -> Result<(), String> {
        // Problem-side primary vector input (Title + Trigger/Symptoms + Bindings + Tags)!
        let problem_embed_input = format!(
            "{} | 触发场景: {} | 项目: {} | Skill: {} | 标签: {}",
            card.title,
            if card.trigger_text.is_empty() {
                &card.solution_brief
            } else {
                &card.trigger_text
            },
            card.projects.join(" "),
            card.skills.join(" "),
            card.tags.join(" "),
        );
        let vec = self.store.embedder().embed(&problem_embed_input).await;
        let vec_blob = encode_vec_f32_le(&vec);

        let projects_json = serde_json::to_string(&card.projects).unwrap_or_else(|_| "[]".into());
        let skills_json = serde_json::to_string(&card.skills).unwrap_or_else(|_| "[]".into());
        let agents_json = serde_json::to_string(&card.agents).unwrap_or_else(|_| "[]".into());
        let devices_json = serde_json::to_string(&card.devices).unwrap_or_else(|_| "[]".into());
        let tags_json = serde_json::to_string(&card.tags).unwrap_or_else(|_| "[]".into());

        let title_tokens = tokenize_for_fts(&card.title);
        let trigger_tokens = tokenize_for_fts(&card.trigger_text);
        let body_tokens = tokenize_for_fts(&card.body_markdown);
        let tags_tokens = tokenize_for_fts(&format!(
            "{} {} {} {}",
            card.tags.join(" "),
            card.projects.join(" "),
            card.skills.join(" "),
            card.kind
        ));

        {
            let mut conn = self.store.conn().lock().expect("mind sqlite poisoned");
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT OR REPLACE INTO experience_cards
                 (id, rel_path, title, kind, status, load_policy,
                  projects_json, skills_json, agents_json, devices_json, tags_json,
                  priority, hits, source_session, trigger_text, solution_brief,
                  body_markdown, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
                params![
                    card.id,
                    card.rel_path,
                    card.title,
                    card.kind,
                    card.status,
                    card.load,
                    projects_json,
                    skills_json,
                    agents_json,
                    devices_json,
                    tags_json,
                    card.priority,
                    card.hits,
                    card.source_session,
                    card.trigger_text,
                    card.solution_brief,
                    card.body_markdown,
                    card.updated_at,
                ],
            )
            .map_err(|e| format!("upsert experience_cards: {e}"))?;

            tx.execute(
                "DELETE FROM experience_cards_fts WHERE id = ?1",
                params![card.id],
            )
            .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO experience_cards_fts (id, title_tokens, trigger_tokens, body_tokens, tags_tokens)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![card.id, title_tokens, trigger_tokens, body_tokens, tags_tokens],
            )
            .map_err(|e| format!("insert experience_cards_fts: {e}"))?;

            if !vec.is_empty() {
                let model_key = self.store.embedder().model_key();
                tx.execute(
                    "INSERT OR REPLACE INTO experience_vectors (exp_id, model_key, dim, vec_blob, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![card.id, model_key, vec.len() as i64, vec_blob, card.updated_at],
                )
                .map_err(|e| format!("upsert experience_vectors: {e}"))?;
            }
            tx.commit().map_err(|e| e.to_string())?;
        }
        if !vec.is_empty() {
            self.vec_cache_upsert(&card.id, &vec);
        }

        Ok(())
    }

    /// Remove legacy mirrored rows in `kb_documents(collection_id='experiences')`.
    /// Experiences have their own canonical `experience_cards` + FTS5 + 2560d vector index
    /// and are blended directly into `/api/library/kb/search` & pre-turn recall without
    /// duplicating rows into `kb_documents`.
    fn purge_legacy_experience_kb_mirrors(&self) {
        if let Ok(docs) =
            self.store
                .list_documents_filtered(Some(EXPERIENCES_COLLECTION_ID), &[], true, 5000)
        {
            for doc in docs {
                let _ = self.store.delete_document(&doc.id);
            }
        }
    }

    fn vec_cache_invalidate(&self) {
        if let Ok(mut cache) = self.vec_cache.lock() {
            cache.loaded = false;
            cache.slab = None;
        }
    }

    fn vec_cache_upsert(&self, exp_id: &str, vec: &[f32]) {
        if vec.is_empty() {
            return;
        }
        if let Ok(mut cache) = self.vec_cache.lock() {
            if let Some(ref mut slab) = cache.slab {
                if slab.dim() == vec.len() {
                    slab.upsert_f32(exp_id.to_owned(), exp_id.to_owned(), vec);
                } else {
                    cache.loaded = false;
                    cache.slab = None;
                }
            }
        }
    }

    fn vec_cache_remove(&self, exp_id: &str) {
        if let Ok(mut cache) = self.vec_cache.lock() {
            if let Some(ref mut slab) = cache.slab {
                slab.remove(exp_id);
            }
        }
    }

    /// In-memory contiguous SQ8/F32 slab search over `experience_vectors`, pre-filtered by
    /// `eligible_ids` and exact-reranked via batched SQLite PK lookup when SQ8-compressed (>512d).
    /// Lock invariant: caller holds `conn`; `vec_cache` is acquired strictly inside and released
    /// before any follow-up SQLite queries.
    fn search_exp_vec_slab_locked(
        &self,
        conn: &rusqlite::Connection,
        query_vec: &[f32],
        eligible_ids: &HashSet<&str>,
        min_cos: f32,
        top_k: usize,
    ) -> Result<HashMap<String, f32>, String> {
        if query_vec.is_empty() || eligible_ids.is_empty() || top_k == 0 {
            return Ok(HashMap::new());
        }
        let dim = query_vec.len();
        let model_key = self.store.embedder().model_key();
        let dv = sqlite_data_version(conn);
        let needs_reload = {
            let cache = self.vec_cache.lock().expect("exp vec_cache poisoned");
            !cache.loaded
                || cache.data_version != dv
                || cache.model_key != model_key
                || cache.slab.as_ref().map(|s| s.dim()) != Some(dim)
        };
        if needs_reload {
            let mut slab = VectorSlab::new(dim);
            if let Ok(mut stmt) = conn.prepare(
                "SELECT exp_id, vec_blob FROM experience_vectors
                 WHERE dim = ?1 AND (model_key = ?2 OR model_key = '')",
            ) {
                if let Ok(rows) = stmt.query_map(params![dim as i64, model_key], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
                }) {
                    for (id, blob) in rows.flatten() {
                        slab.upsert_le_bytes(id.clone(), id, &blob);
                    }
                }
            }
            let mut cache = self.vec_cache.lock().expect("exp vec_cache poisoned");
            cache.loaded = true;
            cache.data_version = dv;
            cache.model_key = model_key.to_owned();
            cache.slab = Some(slab);
        }

        let (use_sq8, coarse): (bool, Vec<(String, f32)>) = {
            let cache = self.vec_cache.lock().expect("exp vec_cache poisoned");
            let Some(ref slab) = cache.slab else {
                return Ok(HashMap::new());
            };
            let sq8 = slab.is_sq8();
            let coarse_k = if sq8 {
                (top_k * 4).clamp(24, 96)
            } else {
                top_k
            };
            let coarse_min = if sq8 {
                (min_cos - 0.06).max(-1.0)
            } else {
                min_cos
            };
            let hits = slab.search_filtered(query_vec, coarse_k, coarse_min, |id| {
                eligible_ids.contains(id.as_str())
            });
            (sq8, hits)
        };

        if coarse.is_empty() {
            return Ok(HashMap::new());
        }
        if !use_sq8 {
            return Ok(coarse.into_iter().collect());
        }

        // Exact f32 rerank via batched SQLite PK lookup on ONLY the top coarse candidates.
        let mut bound: Vec<rusqlite::types::Value> = Vec::with_capacity(coarse.len());
        let ph: Vec<String> = coarse
            .iter()
            .map(|(id, _)| {
                bound.push(id.clone().into());
                format!("?{}", bound.len())
            })
            .collect();
        let sql = format!(
            "SELECT exp_id, vec_blob FROM experience_vectors WHERE exp_id IN ({})",
            ph.join(", ")
        );
        let mut exact: HashMap<String, f32> = HashMap::with_capacity(coarse.len());
        if let Ok(mut stmt) = conn.prepare(&sql) {
            if let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(bound), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
            }) {
                for (id, blob) in rows.flatten() {
                    if blob.len() == dim * 4 {
                        let sim = cosine_similarity_f32_le_bytes(query_vec, &blob);
                        if sim >= min_cos {
                            exact.insert(id, sim);
                        }
                    }
                }
            }
        }
        Ok(exact)
    }

    fn list_all_raw(&self) -> Result<Vec<ExperienceCard>, String> {
        let conn = self.store.conn().lock().expect("mind sqlite poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, rel_path, title, kind, status, load_policy,
                        projects_json, skills_json, agents_json, devices_json, tags_json,
                        priority, hits, source_session, trigger_text, solution_brief,
                        body_markdown, updated_at
                 FROM experience_cards",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], row_to_experience)
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    fn infer_project_name(&self, ctx: &ToolContext) -> Option<String> {
        let cwd = &ctx.base_cwd;
        let name = cwd
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .or_else(|| self.workspace_root.file_name().and_then(|s| s.to_str()))?;
        // Normalize `astmora-app` -> `astmora` when inside a repo subdirectory.
        if name.eq_ignore_ascii_case("astmora-app") {
            Some("astmora".to_owned())
        } else {
            Some(name.to_owned())
        }
    }
}

/// Runtime hook powering **Channel 2 (On-Skill-Load)** and **Channel 4 (On-Tool-Error)**
/// without bloating System Prompt or breaking KV-Cache.
/// Post-turn experience synthesis & SOP extraction is owned by the Companion Coach window.
struct ExperienceRuntimeHook {
    service: ExperienceService,
}

#[async_trait]
impl RuntimeHook for ExperienceRuntimeHook {
    fn id(&self) -> &str {
        "astmora-library-experience-recall"
    }

    fn extra_system_prompt(&self, agent: &AgentConfig, kind: SessionKind) -> Option<String> {
        if kind != SessionKind::Main {
            return None;
        }
        if agent.is_hub {
            return Some(
                "## 记忆与经验协作分工\n\
                 - `memory_write`: 长期用户偏好、项目事实、架构决策与规则（Core Memory）。\n\
                 - 若前置召回 `<kb-hints>` 中出现 `doc:exp_*` / `doc:sop-*` 且附带路径（`_ai/experiences/...`），可直接用 `read` 查看原文，或直接调用 `kb_read_section` / `kb_search` / `experience_recall` 检索。"
                    .to_owned(),
            );
        }
        Some(
            "## 记忆与经验协作分工\n\
             - `memory_write`: 长期用户偏好、项目事实、架构决策与规则（Core Memory）。\n\
             - `experience_write`: 可复用的踩坑、根因与修复、环境/工具故障避坑及实操清单（Experience 卡）。\n\
             - 若前置召回 `<kb-hints>` 中出现 `doc:exp_*` / `doc:sop-*` 且附带路径（`_ai/experiences/...`），可直接用 `read` 查看原文；若需深入检索资料库/经验库，可先 `activate_tools(groups=[\"memory\"])` 再调用 `kb_read_section` / `kb_search` / `experience_recall`。"
                .to_owned(),
        )
    }

    async fn after_tool_call(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
        mut output: ToolExecutionOutput,
    ) -> ToolExecutionOutput {
        let project =
            resolve_project_from_scope(&ctx.agent.owned_projects, ctx.agent.workspace.as_deref())
                .or_else(|| self.service.infer_project_name(ctx));
        let device_id = ctx.agent.device_id.clone();
        let active_skills: Vec<String> = {
            let mut s = Vec::new();
            for item in ctx.agent.plugins.iter().chain(ctx.agent.extra_skills.iter()) {
                let trimmed = item.trim();
                if !trimmed.is_empty() && !s.iter().any(|existing| existing == trimmed) {
                    s.push(trimmed.to_owned());
                }
            }
            s
        };

        // Channel 2: On-Skill-Load — when agent reads a `SKILL.md`, attach matching `load: always`
        // project×skill guardrails right onto the skill text (0 tokens when skill isn't used!).
        if output.ok && name == "read" {
            let path_arg = arguments
                .get("path")
                .or_else(|| arguments.get("file_path"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if path_arg.ends_with("SKILL.md") || path_arg.ends_with("skill.md") {
                if let Some(skill_name) = Path::new(path_arg)
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|s| s.to_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let req = ExperienceRecallQuery {
                        query: String::new(),
                        project: project.clone(),
                        skills: vec![skill_name.to_owned()],
                        agent_id: Some(ctx.agent.id.clone()),
                        device_id: device_id.clone(),
                        kinds: Vec::new(),
                        load_mode: Some("always".to_owned()),
                        limit: 3,
                        record_hits: true,
                        embed_timeout_ms: Some(180),
                        relaxed_skill_gate: false,
                    };
                    if let Ok(Ok(hits)) =
                        tokio::time::timeout(Duration::from_millis(240), self.service.recall(&req))
                            .await
                    {
                        if !hits.is_empty() {
                            output.content.push_str(&format!(
                                "\n\n<experience-hints trigger=\"skill:{skill_name}\">\n"
                            ));
                            for h in hits {
                                output.content.push_str(&format!(
                                    "- [{} · {}] **{}**: {}\n",
                                    h.specificity_label,
                                    h.card.kind,
                                    h.card.title,
                                    h.card.solution_brief
                                ));
                            }
                            output.content.push_str("</experience-hints>");
                        }
                    }
                }
            }
            return output;
        }

        // Channel 4: On-Tool-Error — instant pitfall/debug/playbook recall when a tool fails!
        if !output.ok && !output.content.trim().is_empty() {
            let err_excerpt: String = output.content.chars().take(400).collect();
            let mut skills = active_skills;
            if !skills.iter().any(|existing| existing == name) {
                skills.push(name.to_owned());
            }
            let req = ExperienceRecallQuery {
                query: format!("{name} {err_excerpt}"),
                project,
                skills,
                agent_id: Some(ctx.agent.id.clone()),
                device_id,
                kinds: vec![
                    "pitfall".to_owned(),
                    "debug".to_owned(),
                    "playbook".to_owned(),
                ],
                limit: 2,
                record_hits: true,
                embed_timeout_ms: Some(180),
                relaxed_skill_gate: true,
                ..Default::default()
            };
            if let Ok(Ok(hits)) =
                tokio::time::timeout(Duration::from_millis(240), self.service.recall(&req)).await
            {
                if !hits.is_empty() {
                    output
                        .content
                        .push_str("\n\n<experience-hints trigger=\"tool-error\">\n");
                    for h in hits {
                        output.content.push_str(&format!(
                            "- [{} · {}] **{}**: {}\n",
                            h.specificity_label, h.card.kind, h.card.title, h.card.solution_brief
                        ));
                    }
                    output.content.push_str("</experience-hints>");
                }
            }
        }

        output
    }
}

pub fn check_one_off_ticket_summary(title: &str, body: &str) -> Option<&'static str> {
    let t = title.trim().to_ascii_lowercase();
    let combined = format!("{t} {}", body.trim().to_ascii_lowercase());
    const ONE_OFF_TITLE_MARKERS: &[&str] = &[
        "工单 #",
        "工单#",
        "issue #",
        "issue#",
        "已完成修复",
        "已修复完成",
        "本次排查结论",
        "此次查库结果",
        "客户问题总结",
    ];
    if ONE_OFF_TITLE_MARKERS.iter().any(|m| t.contains(m)) {
        return Some("title looks like a one-off ticket/customer resolution summary rather than a reusable rule");
    }
    // Reject ultra-short logs that mention a ticket/customer without actionable steps or commands.
    let has_actionable = combined.contains("命令")
        || combined.contains("不要")
        || combined.contains("必须")
        || combined.contains("避免")
        || combined.contains("规则")
        || combined.contains("步骤")
        || combined.contains("```")
        || combined.contains("always")
        || combined.contains("never")
        || combined.contains("must ")
        || combined.contains("use ");
    if !has_actionable
        && (combined.contains("customer_id")
            || combined.contains("已结单")
            || combined.contains("ticket #"))
    {
        return Some("content records a specific customer/ticket lookup without reusable SOP rules or commands");
    }
    None
}

fn derive_title_from_text(text: &str, max_chars: usize) -> String {
    let first_line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("经验沉淀")
        .trim_start_matches('#')
        .trim_start_matches('-')
        .trim();
    truncate_chars(first_line, max_chars)
}

/// Native agent tool provider allowing agents to self-record verified pitfalls/playbooks
/// (`experience_write`) and explicitly query past project×skill lessons (`experience_recall`).
struct ExperienceToolProvider {
    service: ExperienceService,
}

#[async_trait]
impl ToolProvider for ExperienceToolProvider {
    fn id(&self) -> &str {
        "astmora-library-experiences"
    }

    fn tools_for_session(&self, _agent: &AgentConfig, kind: SessionKind) -> Vec<ToolDefinition> {
        if matches!(kind, SessionKind::Compact | SessionKind::Review) {
            return Vec::new();
        }
        vec![
            ToolDefinition {
                name: "experience_write".into(),
                description: "Record or update a reusable pitfall, debug lesson, or playbook Markdown card in `_ai/experiences/projects/<project>/`, `_ai/experiences/skills/<skill>/`, or `_ai/experiences/global/` with orthogonal bindings (projects, skills, tags) so future sessions avoid repeating the same mistake.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "description": "Optional stable ID to update an existing card." },
                        "title": { "type": "string", "description": "Concise descriptive title of the pitfall or playbook." },
                        "kind": { "type": "string", "enum": ["pitfall", "debug", "playbook", "tuning"], "default": "pitfall" },
                        "status": { "type": "string", "enum": ["verified", "draft", "deprecated"], "default": "verified" },
                        "load": { "type": "string", "enum": ["auto", "always", "on_demand"], "default": "auto", "description": "Use 'always' only for critical short guardrails tied to a skill/project." },
                        "projects": { "type": "array", "items": { "type": "string" }, "description": "Bound project slugs (empty = cross-project generic)." },
                        "skills": { "type": "array", "items": { "type": "string" }, "description": "Bound skill/tool names (empty = skill-agnostic)." },
                        "tags": { "type": "array", "items": { "type": "string" } },
                        "trigger": { "type": "string", "description": "Trigger scenario / error symptom (indexed as primary problem-side vector)." },
                        "root_cause": { "type": "string", "description": "Optional concise root cause." },
                        "solution": { "type": "string", "description": "Verified fix or actionable avoidance steps." },
                        "verification": { "type": "string", "description": "Optional verification evidence." }
                    },
                    "required": ["title", "trigger", "solution"]
                }),
            },
            ToolDefinition {
                name: "experience_recall".into(),
                description: "Search past project/skill pitfalls and playbooks using problem-side semantic + BM25 recall with hard project/skill scope filtering.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Symptom, error message, or task description." },
                        "project": { "type": "string", "description": "Optional project slug filter (defaults to current workspace project)." },
                        "skills": { "type": "array", "items": { "type": "string" }, "description": "Optional active skill/tool names." },
                        "kinds": { "type": "array", "items": { "type": "string" } },
                        "limit": { "type": "integer", "default": 4 }
                    },
                    "required": ["query"]
                }),
            },
        ]
    }

    fn hub_tool_scope(&self, name: &str) -> Option<astmora_core::runtime::HubToolScope> {
        use astmora_core::runtime::HubToolScope;
        match name {
            "experience_recall" => Some(
                HubToolScope::OPS_BRAIN
                    | HubToolScope::FORK_RESEARCH
                    | HubToolScope::FORK_GENERAL,
            ),
            "experience_write" => Some(HubToolScope::OPS_BRAIN | HubToolScope::FORK_GENERAL),
            _ => None,
        }
    }

    fn tool_activation_policy(
        &self,
        name: &str,
        _agent: &AgentConfig,
        _session: &astmora_core::domain::HotSession,
    ) -> Option<astmora_core::runtime::ToolActivationPolicy> {
        if matches!(name, "experience_write" | "experience_recall") {
            Some(astmora_core::runtime::ToolActivationPolicy::DeferredGroup {
                group: "memory",
                network_gated: false,
            })
        } else {
            None
        }
    }

    fn classify_safety(&self, name: &str, _arguments: &Value) -> ToolSafetyClass {
        if name == "experience_recall" {
            ToolSafetyClass::ReadOnlySpeculative
        } else {
            ToolSafetyClass::ExclusiveSerial
        }
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
    ) -> Option<ToolExecutionOutput> {
        match name {
            "experience_write" => {
                let title = arguments
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let trigger = arguments
                    .get("trigger")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let solution = arguments
                    .get("solution")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if title.is_empty() || solution.is_empty() {
                    return Some(ToolExecutionOutput::err(
                        "experience_write requires non-empty `title` and `solution`",
                    ));
                }
                let root_cause = arguments
                    .get("root_cause")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let verification = arguments
                    .get("verification")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();

                let mut body = String::new();
                body.push_str("## 触发场景 / 症状\n");
                body.push_str(if trigger.is_empty() { title } else { trigger });
                body.push_str("\n\n");
                if !root_cause.is_empty() {
                    body.push_str("## 根因\n");
                    body.push_str(root_cause);
                    body.push_str("\n\n");
                }
                body.push_str("## 解决做法 / 避坑要点\n");
                body.push_str(solution);
                body.push('\n');
                if !verification.is_empty() {
                    body.push_str("\n## 验证记录\n");
                    body.push_str(verification);
                    body.push('\n');
                }

                let str_vec = |key: &str| -> Vec<String> {
                    arguments
                        .get(key)
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(ToOwned::to_owned)
                                .collect()
                        })
                        .unwrap_or_default()
                };

                let projects = if arguments.get("projects").is_some() {
                    str_vec("projects")
                } else {
                    resolve_project_from_scope(
                        &ctx.agent.owned_projects,
                        ctx.agent.workspace.as_deref(),
                    )
                    .or_else(|| self.service.infer_project_name(ctx))
                    .into_iter()
                    .collect()
                };

                let req = UpsertExperienceReq {
                    id: arguments
                        .get("id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    title: title.to_owned(),
                    kind: arguments
                        .get("kind")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    status: arguments
                        .get("status")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    load: arguments
                        .get("load")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    projects,
                    skills: str_vec("skills"),
                    agents: Vec::new(),
                    devices: str_vec("devices"),
                    tags: str_vec("tags"),
                    priority: arguments.get("priority").and_then(Value::as_i64),
                    source_session: Some(format!("{}/{}", ctx.agent.id, ctx.session_id)),
                    body_markdown: body,
                };

                match self.service.upsert_dedup(req).await {
                    Ok((card, deduped)) => Some(ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "id": card.id,
                        "deduped": deduped,
                        "title": card.title,
                        "rel_path": format!("vault/{}", card.rel_path),
                        "projects": card.projects,
                        "skills": card.skills,
                        "load": card.load,
                    }))),
                    Err(e) => Some(ToolExecutionOutput::err(format!(
                        "experience_write failed: {e}"
                    ))),
                }
            }
            "experience_recall" => {
                let query = arguments
                    .get("query")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                let project = arguments
                    .get("project")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .or_else(|| {
                        resolve_project_from_scope(
                            &ctx.agent.owned_projects,
                            ctx.agent.workspace.as_deref(),
                        )
                    })
                    .or_else(|| self.service.infer_project_name(ctx));
                let skills = arguments
                    .get("skills")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(ToOwned::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let kinds = arguments
                    .get("kinds")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(ToOwned::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let limit = arguments.get("limit").and_then(Value::as_u64).unwrap_or(4) as usize;
                let req = ExperienceRecallQuery {
                    query,
                    project,
                    skills,
                    agent_id: Some(ctx.agent.id.clone()),
                    device_id: ctx.agent.device_id.clone(),
                    kinds,
                    limit,
                    record_hits: true,
                    ..Default::default()
                };
                match self.service.recall(&req).await {
                    Ok(hits) => {
                        let summary: Vec<Value> = hits
                            .into_iter()
                            .map(|h| {
                                json!({
                                    "id": h.card.id,
                                    "title": h.card.title,
                                    "kind": h.card.kind,
                                    "specificity": h.specificity_label,
                                    "match_reason": h.match_reason,
                                    "projects": h.card.projects,
                                    "skills": h.card.skills,
                                    "solution_brief": h.card.solution_brief,
                                    "body_markdown": h.card.body_markdown,
                                })
                            })
                            .collect();
                        Some(ToolExecutionOutput::ok_json(json!({
                            "count": summary.len(),
                            "hits": summary,
                        })))
                    }
                    Err(e) => Some(ToolExecutionOutput::err(format!(
                        "experience_recall failed: {e}"
                    ))),
                }
            }
            _ => None,
        }
    }
}

/// Canonicalize a project slug for experience bucketing (`_ai/experiences/projects/<slug>/`):
/// - Extracts the final segment from full/relative paths (e.g. `projects/mini-shop`, `/.../projects/myo`)
/// - Strips accidental `projects_`, `project:`, `domain:` prefixes
/// - Normalizes known aliases (`astmora-app` -> `astmora`)
/// - Filters non-project meta buckets (`workspace`, `ai-generated`, `global`, `tmp`, `_ai`)
///   and ephemeral experiment workspaces (`_exp-*`, `exp-wave-demo`, `harness-pk`) so they
///   never pollute `_ai/experiences/projects/`.
pub fn normalize_project_slug(raw: &str) -> Option<String> {
    let mut clean = raw.trim().trim_start_matches('#').trim().replace('\\', "/");
    if clean.is_empty() {
        return None;
    }
    if clean.contains('/') {
        clean = clean
            .rsplit('/')
            .find(|seg| !seg.is_empty() && *seg != "." && *seg != "..")?
            .to_owned();
    }
    for prefix in ["projects_", "project_", "project:", "domain:"] {
        if let Some(rest) = clean
            .to_ascii_lowercase()
            .strip_prefix(prefix)
            .map(|_| clean[prefix.len()..].to_owned())
        {
            clean = rest;
        }
    }
    let clean = clean.trim().trim_matches(['-', '_', '/']).to_owned();
    if clean.is_empty() || clean.len() > 64 {
        return None;
    }
    let lower = clean.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "workspace"
            | "ai-generated"
            | "global"
            | "default"
            | "general"
            | "root"
            | "tmp"
            | "temp"
            | "unknown"
            | "none"
            | "null"
            | "ai"
            | "sandbox"
            | "harness-pk"
            | "exp-wave-demo"
    ) || lower.starts_with("exp-")
        || raw.trim().to_ascii_lowercase().starts_with("_exp-")
        || raw.trim().eq_ignore_ascii_case("_ai")
    {
        return None;
    }
    if lower == "astmora-app" || lower == "astmora-core" {
        Some("astmora".to_owned())
    } else {
        Some(clean)
    }
}

pub fn normalize_project_list(raw: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in raw {
        if let Some(slug) = normalize_project_slug(item) {
            if seen.insert(slug.to_ascii_lowercase()) {
                out.push(slug);
            }
        }
    }
    out
}

pub fn resolve_project_from_scope(
    owned_projects: &[String],
    workspace: Option<&str>,
) -> Option<String> {
    for p in owned_projects {
        if let Some(slug) = normalize_project_slug(p) {
            return Some(slug);
        }
    }
    let ws = workspace?.trim();
    if ws.is_empty() {
        return None;
    }
    let norm = ws.replace('\\', "/");
    let base = norm.rsplit('/').find(|seg| !seg.is_empty())?;
    normalize_project_slug(base)
}

fn projects_overlap(a: &[String], b: &[String]) -> bool {
    if a.is_empty() && b.is_empty() {
        return true;
    }
    a.iter()
        .any(|ap| b.iter().any(|bp| ap.eq_ignore_ascii_case(bp)))
}

fn specificity_boost(
    matched_project: bool,
    matched_skill: bool,
    matched_agent: bool,
    matched_device: bool,
) -> (f32, &'static str) {
    if matched_project && matched_skill {
        (1.50, "项目×Skill 交叉")
    } else if matched_project {
        (1.22, "项目专属")
    } else if matched_skill {
        (1.20, "Skill 专属")
    } else if matched_agent || matched_device {
        (1.15, "环境专属")
    } else {
        (1.00, "通用经验")
    }
}

fn status_rank(s: &str) -> u8 {
    match s {
        "verified" => 3,
        "draft" => 2,
        _ => 1,
    }
}

fn normalize_kind(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "debug" | "troubleshoot" => "debug".to_owned(),
        "playbook" | "best_practice" => "playbook".to_owned(),
        "tuning" | "pattern" => "tuning".to_owned(),
        _ => "pitfall".to_owned(),
    }
}

fn normalize_status(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "draft" => "draft".to_owned(),
        "deprecated" | "obsolete" => "deprecated".to_owned(),
        _ => "verified".to_owned(),
    }
}

fn normalize_load(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "always" => "always".to_owned(),
        "on_demand" | "manual" => "on_demand".to_owned(),
        _ => "auto".to_owned(),
    }
}

fn normalize_list(raw: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in raw {
        let clean = item.trim().trim_start_matches('#').trim();
        if clean.is_empty() || clean.len() > 64 {
            continue;
        }
        if seen.insert(clean.to_lowercase()) {
            out.push(clean.to_owned());
        }
    }
    out
}

fn sanitize_id(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(['-', '_']);
    if trimmed.is_empty() {
        format!("exp_{}", &Uuid::new_v4().simple().to_string()[..10])
    } else {
        trimmed.chars().take(64).collect()
    }
}

fn compute_experience_rel_path_in(
    vault_root: &Path,
    id: &str,
    projects: &[String],
    skills: &[String],
) -> String {
    let safe_id = sanitize_id(id);
    if let Some(p) = projects.first() {
        let safe_p = sanitize_id(p);
        if !safe_p.is_empty()
            && !safe_p.starts_with('.')
            && !safe_p.starts_with('_')
            && vault_root.join("projects").join(&safe_p).is_dir()
        {
            return format!("projects/{safe_p}/.astmora/experiences/{safe_id}.md");
        }
        format!("_ai/experiences/projects/{safe_p}/{safe_id}.md")
    } else if let Some(s) = skills.first() {
        format!("_ai/experiences/skills/{}/{safe_id}.md", sanitize_id(s))
    } else {
        format!("_ai/experiences/global/{safe_id}.md")
    }
}

pub fn encode_experience_markdown(card: &ExperienceCard) -> String {
    let mut md = String::new();
    md.push_str("---\n");
    md.push_str(&format!("id: {}\n", yaml_scalar(&card.id)));
    md.push_str(&format!("title: {}\n", yaml_scalar(&card.title)));
    md.push_str(&format!("kind: {}\n", card.kind));
    md.push_str(&format!("status: {}\n", card.status));
    md.push_str(&format!("load: {}\n", card.load));
    md.push_str(&format!(
        "projects: [{}]\n",
        format_yaml_list(&card.projects)
    ));
    md.push_str(&format!("skills: [{}]\n", format_yaml_list(&card.skills)));
    if !card.agents.is_empty() {
        md.push_str(&format!("agents: [{}]\n", format_yaml_list(&card.agents)));
    }
    if !card.devices.is_empty() {
        md.push_str(&format!("devices: [{}]\n", format_yaml_list(&card.devices)));
    }
    if !card.tags.is_empty() {
        md.push_str(&format!("tags: [{}]\n", format_yaml_list(&card.tags)));
    }
    md.push_str(&format!("priority: {}\n", card.priority));
    md.push_str(&format!("hits: {}\n", card.hits));
    if !card.source_session.is_empty() {
        md.push_str(&format!(
            "source_session: {}\n",
            yaml_scalar(&card.source_session)
        ));
    }
    md.push_str(&format!("updated_at: {}\n", card.updated_at));
    md.push_str("---\n\n");
    md.push_str(&format!("# {}\n\n", card.title));
    md.push_str(card.body_markdown.trim());
    md.push('\n');
    md
}

fn format_yaml_list(items: &[String]) -> String {
    items
        .iter()
        .map(|s| yaml_scalar(s))
        .collect::<Vec<_>>()
        .join(", ")
}

fn infer_project_from_rel_path(rel_path: &str) -> Option<String> {
    let norm = rel_path
        .trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_owned();
    if let Some(rest) = norm.strip_prefix("projects/") {
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() >= 4 && parts[1] == ".astmora" && parts[2] == "experiences" {
            return normalize_project_slug(parts[0]);
        }
        if parts.len() >= 2 && parts[1] != ".astmora" {
            return normalize_project_slug(parts[0]);
        }
        return None;
    }
    let rest = norm.strip_prefix("_ai/experiences/projects/")?;
    let (slug, _file) = rest.split_once('/')?;
    normalize_project_slug(slug)
}

pub fn parse_experience_markdown(rel_path: &str, raw: &str) -> Option<ExperienceCard> {
    let fallback_id = Path::new(rel_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(sanitize_id)
        .unwrap_or_else(|| format!("exp_{}", &Uuid::new_v4().simple().to_string()[..10]));

    let mut id = fallback_id.clone();
    let mut title = String::new();
    let mut kind = "pitfall".to_owned();
    let mut status = "verified".to_owned();
    let mut load = "auto".to_owned();
    let mut projects = Vec::new();
    let mut skills = Vec::new();
    let mut agents = Vec::new();
    let mut devices = Vec::new();
    let mut tags = Vec::new();
    let mut priority = 50i64;
    let mut hits = 0i64;
    let mut source_session = String::new();
    let mut updated_at = Utc::now().to_rfc3339();
    let mut body = raw.trim().to_owned();

    let trimmed = raw.trim_start_matches('\u{feff}');
    if let Some(after_open) = trimmed
        .strip_prefix("---\n")
        .or_else(|| trimmed.strip_prefix("---\r\n"))
    {
        if let Some(end_idx) = after_open.find("\n---") {
            let fm = &after_open[..end_idx];
            for line in fm.lines() {
                let Some((k, v)) = line.split_once(':') else {
                    continue;
                };
                let key = k.trim().to_ascii_lowercase();
                let val = v.trim();
                match key.as_str() {
                    "id" => {
                        let c = unquote(val);
                        if !c.is_empty() {
                            id = sanitize_id(&c);
                        }
                    }
                    "title" => title = unquote(val),
                    "kind" => kind = normalize_kind(&unquote(val)),
                    "status" => status = normalize_status(&unquote(val)),
                    "load" | "load_policy" => load = normalize_load(&unquote(val)),
                    "projects" | "project" => {
                        projects = normalize_project_list(&parse_yaml_inline_list(val))
                    }
                    "skills" | "skill" => skills = normalize_list(&parse_yaml_inline_list(val)),
                    "agents" | "agent" => agents = normalize_list(&parse_yaml_inline_list(val)),
                    "devices" | "device" => devices = normalize_list(&parse_yaml_inline_list(val)),
                    "tags" => tags = normalize_list(&parse_yaml_inline_list(val)),
                    "priority" => {
                        if let Ok(n) = val.parse::<i64>() {
                            priority = n.clamp(0, 100);
                        }
                    }
                    "hits" => {
                        if let Ok(n) = val.parse::<i64>() {
                            hits = n.max(0);
                        }
                    }
                    "source_session" => source_session = unquote(val),
                    "updated_at" => {
                        let c = unquote(val);
                        if !c.is_empty() {
                            updated_at = c;
                        }
                    }
                    _ => {}
                }
            }
            body = after_open[end_idx + 4..].trim().to_owned();
        }
    }

    if projects.is_empty() {
        if let Some(inferred) = infer_project_from_rel_path(rel_path) {
            projects.push(inferred);
        }
    }

    // Strip redundant leading `# title` heading into `title` if present.
    if let Some(first_line) = body.lines().next() {
        if let Some(h1) = first_line.trim().strip_prefix("# ") {
            if title.is_empty() {
                title = h1.trim().to_owned();
            }
            body = body[first_line.len()..].trim().to_owned();
        }
    }
    if title.is_empty() {
        title = fallback_id;
    }
    if body.is_empty() {
        return None;
    }

    let (trigger_text, solution_brief) = extract_trigger_and_solution(&body);

    Some(ExperienceCard {
        id,
        rel_path: rel_path.to_owned(),
        title,
        kind,
        status,
        load,
        projects,
        skills,
        agents,
        devices,
        tags,
        priority,
        hits,
        source_session,
        trigger_text,
        solution_brief,
        body_markdown: body,
        updated_at,
    })
}

fn extract_trigger_and_solution(body: &str) -> (String, String) {
    let mut current_sec = "";
    let mut trigger_lines = Vec::new();
    let mut solution_lines = Vec::new();
    let mut fallback_lines = Vec::new();
    let mut in_fence = false;

    for line in body.lines() {
        let t = line.trim();
        if t.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence && t.starts_with("## ") {
            let lower = t.to_lowercase();
            if lower.contains("触发")
                || lower.contains("症状")
                || lower.contains("场景")
                || lower.contains("适用")
                || lower.contains("背景")
                || lower.contains("问题")
                || lower.contains("trigger")
                || lower.contains("symptom")
                || lower.contains("when")
                || lower.contains("scope")
                || lower.contains("context")
            {
                current_sec = "trigger";
            } else if lower.contains("解决")
                || lower.contains("避坑")
                || lower.contains("做法")
                || lower.contains("方案")
                || lower.contains("铁律")
                || lower.contains("步骤")
                || lower.contains("清单")
                || lower.contains("命令")
                || lower.contains("注意")
                || lower.contains("规范")
                || lower.contains("要点")
                || lower.contains("构建")
                || lower.contains("测试")
                || lower.contains("验证")
                || lower.contains("solution")
                || lower.contains("fix")
                || lower.contains("playbook")
                || lower.contains("steps")
                || lower.contains("checklist")
                || lower.contains("rules")
                || lower.contains("build")
                || lower.contains("test")
                || lower.contains("command")
            {
                current_sec = "solution";
            } else {
                current_sec = "other";
            }
            continue;
        }
        if t.is_empty() || (!in_fence && t.starts_with('#')) {
            continue;
        }
        match current_sec {
            "trigger" => trigger_lines.push(t),
            "solution" => solution_lines.push(t),
            _ => {
                if !in_fence {
                    fallback_lines.push(t);
                }
            }
        }
    }

    let trigger = truncate_chars(&trigger_lines.join(" "), 500);
    let solution = if !solution_lines.is_empty() {
        truncate_chars(&solution_lines.join(" "), 480)
    } else if !fallback_lines.is_empty() {
        truncate_chars(&fallback_lines.join(" "), 480)
    } else {
        truncate_chars(body.trim(), 480)
    };
    (trigger, solution)
}

fn truncate_chars(s: &str, max: usize) -> String {
    let mut it = s.chars();
    let head: String = it.by_ref().take(max).collect();
    if it.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn row_to_experience(r: &rusqlite::Row<'_>) -> rusqlite::Result<ExperienceCard> {
    let parse_vec = |raw: String| serde_json::from_str::<Vec<String>>(&raw).unwrap_or_default();
    Ok(ExperienceCard {
        id: r.get(0)?,
        rel_path: r.get(1)?,
        title: r.get(2)?,
        kind: r.get(3)?,
        status: r.get(4)?,
        load: r.get(5)?,
        projects: parse_vec(r.get(6)?),
        skills: parse_vec(r.get(7)?),
        agents: parse_vec(r.get(8)?),
        devices: parse_vec(r.get(9)?),
        tags: parse_vec(r.get(10)?),
        priority: r.get(11)?,
        hits: r.get(12)?,
        source_session: r.get(13)?,
        trigger_text: r.get(14)?,
        solution_brief: r.get(15)?,
        body_markdown: r.get(16)?,
        updated_at: r.get(17)?,
    })
}

/// Collect experience Markdown cards from BOTH:
/// 1. Per-project `.astmora` vaults: `projects/<slug>/.astmora/experiences/**/*.md`
/// 2. Global / Skill / non-repo domains: `_ai/experiences/{global,skills,projects}/**/*.md`
fn collect_experience_md_files(vault_root: &Path, out: &mut Vec<PathBuf>) {
    let projects_root = vault_root.join("projects");
    if let Ok(entries) = std::fs::read_dir(&projects_root) {
        let mut proj_dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        proj_dirs.sort();
        for p_dir in proj_dirs {
            let name = p_dir.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if name.is_empty() || name.starts_with('.') || name.starts_with('_') {
                continue;
            }
            let exp_sub = p_dir.join(".astmora").join("experiences");
            if exp_sub.is_dir() {
                collect_md_files(&exp_sub, out);
            }
        }
    }
    let ai_exp = vault_root.join("_ai").join("experiences");
    if ai_exp.is_dir() {
        collect_md_files(&ai_exp, out);
    }
}

fn collect_md_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name.starts_with('.')
            || name.starts_with('_')
            || super::vault_layout::is_sync_conflict_filename(name)
        {
            continue;
        }
        if path.is_dir() {
            collect_md_files(&path, out);
        } else if matches!(
            path.extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .as_deref(),
            Some("md" | "markdown")
        ) {
            out.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_project_slug_strips_prefixes_paths_and_rejects_junk_buckets() {
        assert_eq!(
            normalize_project_slug("projects/mini-shop").as_deref(),
            Some("mini-shop")
        );
        assert_eq!(
            normalize_project_slug("projects_mini-shop").as_deref(),
            Some("mini-shop")
        );
        assert_eq!(
            normalize_project_slug("/home/maxen/ai-workbench/workspace/projects/myo").as_deref(),
            Some("myo")
        );
        assert_eq!(
            normalize_project_slug("astmora-app").as_deref(),
            Some("astmora")
        );
        assert_eq!(
            normalize_project_slug("astmora-core").as_deref(),
            Some("astmora")
        );
        assert_eq!(normalize_project_slug("workspace"), None);
        assert_eq!(normalize_project_slug("ai-generated"), None);
        assert_eq!(normalize_project_slug("_exp-kv-cli"), None);
        assert_eq!(normalize_project_slug("exp-wave-demo"), None);
        assert_eq!(normalize_project_slug("harness-pk"), None);
        assert_eq!(normalize_project_slug("_ai"), None);

        let cleaned = normalize_project_list(&[
            "projects_mini-shop".into(),
            "projects/mini-shop".into(),
            "workspace".into(),
            "astmora-app".into(),
        ]);
        assert_eq!(cleaned, vec!["mini-shop".to_owned(), "astmora".to_owned()]);
    }

    #[test]
    fn parse_experience_markdown_infers_project_from_rel_path_when_frontmatter_empty() {
        let raw_empty = "---\nid: exp_myo_empty\ntitle: \"MYO H5 401\"\nkind: pitfall\nstatus: verified\nload: auto\nprojects: []\nskills: []\n---\n\n## 触发场景 / 症状\nH5 401\n";
        let card = parse_experience_markdown(
            "_ai/experiences/projects/myo/exp-myo-empty.md",
            raw_empty,
        )
        .expect("should parse myo card");
        assert_eq!(card.projects, vec!["myo".to_owned()]);

        let raw_dirty = "---\nid: exp_dirty\ntitle: \"Mini Shop\"\nprojects: [projects_mini-shop, workspace]\n---\n\n## 触发场景\nshop\n";
        let dirty_card = parse_experience_markdown(
            "_ai/experiences/projects/mini-shop/exp-dirty.md",
            raw_dirty,
        )
        .expect("should parse normalized card");
        assert_eq!(dirty_card.projects, vec!["mini-shop".to_owned()]);

        let raw_global = "---\nid: exp_global\ntitle: \"Global Tip\"\nprojects: []\n---\n\n## 触发场景\nglobal\n";
        let global_card = parse_experience_markdown(
            "_ai/experiences/global/exp-global.md",
            raw_global,
        )
        .expect("should parse global card");
        assert!(global_card.projects.is_empty());

        let dot_astmora_card = parse_experience_markdown(
            "projects/myo/.astmora/experiences/exp-myo-dot.md",
            raw_empty,
        )
        .expect("should parse per-project .astmora experience");
        assert_eq!(dot_astmora_card.projects, vec!["myo".to_owned()]);
    }

    #[test]
    fn compute_experience_rel_path_in_routes_real_projects_to_dot_astmora() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("projects").join("myo")).unwrap();

        let real_path = compute_experience_rel_path_in(
            tmp.path(),
            "exp_test",
            &["myo".to_owned()],
            &[],
        );
        assert_eq!(real_path, "projects/myo/.astmora/experiences/exp_test.md");

        let virtual_path = compute_experience_rel_path_in(
            tmp.path(),
            "exp_test",
            &["news-studio".to_owned()],
            &[],
        );
        assert_eq!(
            virtual_path,
            "_ai/experiences/projects/news-studio/exp_test.md"
        );
    }
}
