//! Hybrid-SAG2 Multi-Hop Retrieval Engine (`Search -> Judge -> Expand`).
//!
//! Inspired by *SAG2: Embedding-Free Multi-Hop Retrieval with BM25 and Decision Models*
//! (arXiv:2610.22588) and *SAG-Mem* ("Files as Memory"), adapted to Astmora's local-first
//! dual-database architecture:
//!
//! 1. **Implicit Passage-Term Hypergraph (Zero Offline Graph LLM Cost)**:
//!    Treats SQLite FTS5 (`kb_sections_fts`) + deterministic `entity_edges` as an implicit
//!    passage-term hypergraph. Bridge terms are activated dynamically at query time from
//!    Judge-approved passages and pruned by exact corpus document frequency (`2 <= df <= max_df`)
//!    with IDF weighting.
//! 2. **Hybrid Seed + Embedding-Free Resilience**:
//!    - Default Hybrid mode uses FTS5 + `Qwen3-Embedding-4B` dense vectors for Hop-1 seed recall
//!      (solving cross-lingual / synonym lexical gaps), then expands across hops via the implicit
//!      lexical/entity hypergraph.
//!    - `embedding_free` mode (and offline / GPU-down fallback) skips dense embeddings completely
//!      and achieves multi-hop recall purely over SQLite FTS5 + Judge.
//! 3. **Pluggable Local Context-Conditioned Judge (No Closed-Source External API)**:
//!    - When `MemoryReranker` is enabled (`/v1/rerank` Cross-Encoder such as `bge-reranker` or
//!      `Qwen3-Reranker`), each hop judges candidates conditioned on `(Question + Known Evidence)`.
//!    - When disabled or timed out (fail-open), falls back to a calibrated local Hybrid Judge
//!      combining residual query-term resolution, IDF-weighted bridge continuity, BM25 rank,
//!      and optional vector cosine — plus **Backward Chain Credit Propagation** so confirmed
//!      3-hop chains surface cleanly while tangential dead-end branches are strictly pruned.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use chrono::Utc;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use astmora_core::{
    domain::{build_fts_and_query, build_fts_or_query, tokenize_for_fts},
    memory::{apply_rerank_scores, parse_temporal_query},
    runtime::{KnowledgeHit, KnowledgeSearchRequest},
};

use super::{
    kb_ingest::extract_entities_from_text,
    schema::readable_scopes_for_context,
    store::{
        apply_kb_doc_diversity_cap, compute_term_coverage, extract_coverage_terms,
        format_kb_path_context, resolve_collection_and_prefix, truncate_chars, MindStore,
    },
    topology::extract_wikilinks,
};

/// Configuration for Hybrid-SAG2 multi-hop Knowledge Base retrieval.
#[derive(Clone, Debug)]
pub struct Sag2Config {
    /// Maximum retrieval hops (`1` = single-hop, `2` = default adaptive multi-hop, `3` = deep multi-hop).
    pub max_hops: usize,
    /// Number of top Judge-approved passages expanded per hop.
    pub beam_width: usize,
    /// Maximum activated bridge terms expanded per hop.
    pub max_expansion_terms: usize,
    /// Skip dense vector embeddings completely (pure SQLite FTS5 + implicit hypergraph + Judge).
    pub embedding_free: bool,
    /// When `false` (adaptive mode), skip hop > 1 if Hop-1 already completely covers a trivial query.
    pub always_expand: bool,
    /// Optional embedder latency budget for Hop-1 dense recall.
    pub embed_timeout: Option<Duration>,
    /// Optional Cross-Encoder Judge latency budget per hop.
    pub rerank_budget: Option<Duration>,
    /// Optional explicit directory/path prefix filter (strictly enforced on every hop).
    pub explicit_path_prefix: Option<String>,
    /// Collections excluded across every hop (strict isolation).
    pub exclude_collections: Vec<String>,
}

impl Default for Sag2Config {
    fn default() -> Self {
        Self::adaptive()
    }
}

impl Sag2Config {
    /// Fast single-hop configuration (used for strict-latency `pre_turn` hints).
    pub fn single_hop() -> Self {
        Self {
            max_hops: 1,
            beam_width: 0,
            max_expansion_terms: 0,
            embedding_free: false,
            always_expand: false,
            embed_timeout: None,
            rerank_budget: None,
            explicit_path_prefix: None,
            exclude_collections: Vec::new(),
        }
    }

    /// Default adaptive Hybrid-SAG2 configuration for standard `kb_search`.
    /// Runs up to 2 hops when Hop-1 has partial query coverage or strong bridge entities,
    /// with zero regression on single-hop and unrelated abstention queries.
    pub fn adaptive() -> Self {
        Self {
            max_hops: 2,
            beam_width: 3,
            max_expansion_terms: 8,
            embedding_free: false,
            always_expand: false,
            embed_timeout: None,
            rerank_budget: None,
            explicit_path_prefix: None,
            exclude_collections: Vec::new(),
        }
    }

    /// Deep multi-hop configuration (up to 3 hops, always expands bridge chains).
    /// Used by `kb_deep_research` and explicit deep SAG2 queries.
    pub fn deep() -> Self {
        Self {
            max_hops: 3,
            beam_width: 4,
            max_expansion_terms: 10,
            embedding_free: false,
            always_expand: true,
            embed_timeout: None,
            rerank_budget: Some(Duration::from_millis(600)),
            explicit_path_prefix: None,
            exclude_collections: Vec::new(),
        }
    }

    /// Pure embedding-free SAG2 configuration (zero vector calls, pure SQLite FTS5 + Judge).
    pub fn embedding_free(max_hops: usize) -> Self {
        Self {
            max_hops: max_hops.clamp(1, 3),
            beam_width: 4,
            max_expansion_terms: 10,
            embedding_free: true,
            always_expand: max_hops > 1,
            embed_timeout: None,
            rerank_budget: Some(Duration::from_millis(500)),
            explicit_path_prefix: None,
            exclude_collections: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sag2HopTrace {
    pub hop: usize,
    pub activated_terms: Vec<String>,
    pub candidates_found: usize,
    pub accepted_count: usize,
    pub judge_backend: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sag2EvidenceChain {
    pub hop: usize,
    pub doc_id: String,
    pub section_id: String,
    pub title: String,
    pub heading_path: String,
    pub parent_section_id: Option<String>,
    pub bridge_terms: Vec<String>,
    pub judge_score: f32,
    pub residual_terms_covered: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sag2SearchResult {
    pub mode: String,
    pub hops_executed: usize,
    pub embedding_used: bool,
    pub judge_backend: String,
    pub hits: Vec<KnowledgeHit>,
    pub evidence_chains: Vec<Sag2EvidenceChain>,
    pub trace: Vec<Sag2HopTrace>,
    pub elapsed_ms: u128,
}

#[derive(Clone, Debug)]
struct KbFilterSpec {
    collection_id: Option<String>,
    path_prefix: Option<String>,
    allowed_col_scopes: Option<Vec<String>>,
    own_session_prefix: Option<String>,
    exclude_collections: Vec<String>,
}

#[derive(Clone, Debug)]
struct HydratedSection {
    section_id: String,
    doc_id: String,
    collection_id: String,
    collection_name: String,
    title: String,
    source_path: String,
    authority: String,
    heading_path: String,
    line_start: usize,
    line_end: usize,
    l0_summary: String,
    content: String,
}

impl HydratedSection {
    fn full_hay(&self) -> String {
        let path_ctx = format_kb_path_context(&self.collection_id, &self.source_path);
        format!(
            "{path_ctx} {} {} {}",
            self.title, self.heading_path, self.content
        )
    }

    fn heading_hay(&self) -> String {
        let path_ctx = format_kb_path_context(&self.collection_id, &self.source_path);
        format!("{path_ctx} {} {}", self.title, self.heading_path)
    }

    fn to_hit(&self, score: f32) -> KnowledgeHit {
        KnowledgeHit {
            doc_id: self.doc_id.clone(),
            collection_id: self.collection_id.clone(),
            collection_name: self.collection_name.clone(),
            title: self.title.clone(),
            authority: self.authority.clone(),
            section_id: self.section_id.clone(),
            heading_path: self.heading_path.clone(),
            line_start: self.line_start.max(1),
            line_end: self.line_end.max(1),
            l0_summary: self.l0_summary.clone(),
            snippet: self.content.chars().take(360).collect(),
            score,
            memory_caveats: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
struct ActivatedBridgeTerm {
    term: String,
    norm: String,
    fts_expr: String,
    weight: f32,
    idf: f32,
    parent_section_id: String,
    parent_doc_id: String,
    parent_score: f32,
}

#[derive(Clone, Debug)]
struct RawExpansionCandidate {
    section_id: String,
    parent_section_id: String,
    matched_bridges: Vec<(String, f32)>,
    targeted_rank: Option<usize>,
    bridge_rank: Option<usize>,
    entity_edge_hit: bool,
}

#[derive(Clone, Debug)]
struct ExploredNode {
    hop: usize,
    section: HydratedSection,
    parent_section_id: Option<String>,
    bridge_terms: Vec<String>,
    residual_terms_covered: Vec<String>,
    /// Uncovered query terms remaining after combining this node with its ancestor chain.
    remaining_query_terms: Vec<String>,
    /// Calibrated judge confidence (`0.0..=1.0`).
    judge_score: f32,
    /// Score mapped onto the Hop-1 retrieval scale.
    final_score: f32,
    /// True if this node is a confirmed answer/evidence passage (Hop-1 or verified multi-hop hit).
    confirmed_answer: bool,
    /// True if backward chain propagation confirmed this intermediate bridge leads to a verified answer.
    on_confirmed_chain: bool,
}

impl MindStore {
    /// Execute Hybrid-SAG2 (or Embedding-Free SAG2) multi-hop Knowledge Base search
    /// with full explainability trace and evidence chains.
    pub async fn search_kb_sag2(
        &self,
        req: &KnowledgeSearchRequest,
        cfg: &Sag2Config,
    ) -> Result<Sag2SearchResult, String> {
        let t0 = Instant::now();
        let limit = req.limit.clamp(1, 20);
        let max_hops = cfg.max_hops.clamp(1, 3);
        let merged_prefix = cfg
            .explicit_path_prefix
            .as_deref()
            .or(req.path_prefix.as_deref());
        let (effective_collection_id, effective_path_prefix) =
            resolve_collection_and_prefix(req.collection_id.as_deref(), merged_prefix);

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

        let filter = KbFilterSpec {
            collection_id: effective_collection_id,
            path_prefix: effective_path_prefix,
            allowed_col_scopes,
            own_session_prefix,
            exclude_collections: cfg.exclude_collections.clone(),
        };

        let temporal = parse_temporal_query(&req.query, Utc::now());
        let search_text = if temporal.has_temporal_cue {
            temporal.cleaned_query.as_str()
        } else {
            req.query.as_str()
        };

        let query_vec = if cfg.embedding_free {
            Vec::new()
        } else if let Some(timeout) = cfg.embed_timeout {
            self.embedder()
                .embed_query_with_timeout(search_text, timeout)
                .await
                .unwrap_or_default()
        } else {
            self.embedder().embed_query(search_text).await
        };

        let strict_fts = build_fts_and_query(search_text);
        let or_fts = build_fts_or_query(search_text);
        let query_terms = extract_coverage_terms(search_text);
        let is_remote_embed = !cfg.embedding_free && self.embedder().is_remote_enabled();
        let vec_min_cos: f32 = if is_remote_embed { 0.40 } else { 0.22 };
        let has_vec = !query_vec.is_empty();
        let reranker = self.reranker();
        let rerank_enabled = reranker.is_enabled();
        let stage1_limit = if rerank_enabled {
            (limit * 3).clamp(6, 20)
        } else if max_hops > 1 {
            (limit * 2).clamp(6, 20)
        } else {
            limit
        };

        // =====================================================================
        // HOP 1: Search (Hybrid FTS5 + Vector, or Pure FTS5 if embedding_free)
        // =====================================================================
        let (hop1_sections, hop1_raw_scores, hop1_vec_sims, total_sections) = {
            let conn = self.conn_lock();
            let total_sections: usize = conn
                .query_row("SELECT COUNT(*) FROM kb_sections", [], |r| r.get::<_, i64>(0))
                .unwrap_or(0)
                .max(0) as usize;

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
                }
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
                        if let Ok(rows) = stmt.query_map(params![fq_or], |r| r.get::<_, String>(0))
                        {
                            for (rank, sid) in rows.flatten().enumerate() {
                                or_fts_rank.insert(sid, rank + 1);
                            }
                        }
                    }
                }
            }

            let exclude_refs: Vec<&str> = filter
                .exclude_collections
                .iter()
                .map(String::as_str)
                .collect();
            let slab_min = (vec_min_cos - 0.10).max(0.14);
            let vec_hits: Vec<(String, f32)> = if has_vec {
                self.search_kb_vec_slab_locked(
                    &conn,
                    &query_vec,
                    filter.collection_id.as_deref(),
                    filter.path_prefix.as_deref(),
                    filter.allowed_col_scopes.as_deref(),
                    &exclude_refs,
                    filter.own_session_prefix.as_deref(),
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

            let hydrated = hydrate_kb_sections_locked(&conn, &candidate_sids, &filter)?;
            let mut scored_pairs: Vec<(HydratedSection, f32, f32, f32)> = Vec::new();
            for sec in hydrated {
                let strict_r = strict_fts_rank.get(&sec.section_id).copied();
                let or_r = or_fts_rank.get(&sec.section_id).copied();
                let (v_rank_opt, raw_sim) = vec_rank
                    .get(&sec.section_id)
                    .map(|&(r, sim)| (Some(r), sim))
                    .unwrap_or((None, 0.0));

                let heading_hay = sec.heading_hay();
                let full_hay = sec.full_hay();
                let lex_cov = compute_term_coverage(&query_terms, &full_hay);
                let heading_cov = compute_term_coverage(&query_terms, &heading_hay);

                // Evidence-calibrated Abstention Guard (preserves 0 false positives on unrelated queries,
                // while allowing multi-hop partial-anchor seeds when a multi-term query has an exact
                // high-IDF anchor entity or distinctive term matched in title/heading/body!).
                let strong_vec = raw_sim >= vec_min_cos;
                let partial_anchor_ok = if max_hops > 1 && query_terms.len() >= 3 {
                    // For multi-hop questions (e.g. "Project Orion alert channel" or "星辰项目 告警 通道"),
                    // Hop-1 seed typically covers only the anchor half of the query (~25%..44%).
                    // Require at least 2 distinct matched query terms so coincidental 1-word hits
                    // can never bypass the abstention guard.
                    let matched_cnt = count_matched_terms(&query_terms, &full_hay);
                    matched_cnt >= 2 && lex_cov >= 0.25
                } else {
                    false
                };

                let passes_evidence = if has_vec && is_remote_embed {
                    strong_vec
                        || strict_r.is_some()
                        || (lex_cov >= 0.45 && raw_sim >= (vec_min_cos - 0.08))
                        || (partial_anchor_ok && or_r.is_some_and(|r| r <= 12))
                } else if has_vec {
                    strong_vec
                        || strict_r.is_some()
                        || lex_cov >= 0.45
                        || (partial_anchor_ok && or_r.is_some_and(|r| r <= 12))
                } else {
                    strict_r.is_some()
                        || lex_cov >= 0.40
                        || (partial_anchor_ok && or_r.is_some_and(|r| r <= 15))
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
                let base_score = fts_score + vec_score + heading_boost;
                let min_floor = if partial_anchor_ok && or_r.is_some_and(|r| r <= 15) {
                    0.008
                } else {
                    0.012
                };
                if base_score < min_floor {
                    continue;
                }
                let auth_boost = match sec.authority.as_str() {
                    "imported" => 1.06,
                    "session" => 0.85,
                    _ => 1.0,
                };
                scored_pairs.push((sec, base_score * auth_boost, raw_sim, lex_cov));
            }
            scored_pairs.sort_by(|a, b| b.1.total_cmp(&a.1));

            // Keep diversity-capped Stage-1 pool while preserving HydratedSection metadata.
            let mut by_sid: HashMap<String, (HydratedSection, f32, f32)> =
                HashMap::with_capacity(scored_pairs.len());
            let mut hits_for_cap: Vec<KnowledgeHit> = Vec::with_capacity(scored_pairs.len());
            for (sec, sc, vsim, _cov) in scored_pairs {
                hits_for_cap.push(sec.to_hit(sc));
                by_sid.insert(sec.section_id.clone(), (sec, sc, vsim));
            }
            let capped = apply_kb_doc_diversity_cap(hits_for_cap, stage1_limit, limit);
            let mut out_secs = Vec::with_capacity(capped.len());
            let mut out_scores = HashMap::with_capacity(capped.len());
            let mut out_vsims = HashMap::with_capacity(capped.len());
            for h in capped {
                if let Some((sec, sc, vsim)) = by_sid.remove(&h.section_id) {
                    out_scores.insert(sec.section_id.clone(), sc);
                    out_vsims.insert(sec.section_id.clone(), vsim);
                    out_secs.push(sec);
                }
            }
            (out_secs, out_scores, out_vsims, total_sections)
        };

        // Abstention Preservation: if Hop-1 found nothing, stop immediately with 0 false positives!
        if hop1_sections.is_empty() {
            if req.query.trim().chars().count() >= 4 {
                let scope = readable_scopes_for_context(&req.scope)
                    .last()
                    .cloned()
                    .unwrap_or_else(|| "user".to_owned());
                let _ = self.record_kb_gap(&scope, req.query.trim());
            }
            return Ok(Sag2SearchResult {
                mode: mode_label(max_hops, cfg.embedding_free),
                hops_executed: 1,
                embedding_used: has_vec,
                judge_backend: if rerank_enabled {
                    "cross_encoder".to_owned()
                } else {
                    "hybrid_local_judge".to_owned()
                },
                hits: Vec::new(),
                evidence_chains: Vec::new(),
                trace: vec![Sag2HopTrace {
                    hop: 1,
                    activated_terms: Vec::new(),
                    candidates_found: 0,
                    accepted_count: 0,
                    judge_backend: if rerank_enabled {
                        "cross_encoder".to_owned()
                    } else {
                        "hybrid_local_judge".to_owned()
                    },
                }],
                elapsed_ms: t0.elapsed().as_millis(),
            });
        }

        // =====================================================================
        // HOP 1 JUDGE: Optional Cross-Encoder Judge (filters & ranks seeds BEFORE expanding!)
        // =====================================================================
        let mut used_cross_encoder = false;
        let hop1_judged: Vec<(HydratedSection, f32, f32)> = if rerank_enabled
            && hop1_sections.len() > 1
        {
            let rerank_budget = cfg.rerank_budget.unwrap_or_else(|| {
                if cfg.embed_timeout.is_some() {
                    Duration::from_millis(120)
                } else {
                    Duration::from_millis(500)
                }
            });
            let docs: Vec<String> = hop1_sections
                .iter()
                .map(|s| {
                    let snip: String = s.content.chars().take(360).collect();
                    format!("[{}] {} | {} | {}", s.collection_id, s.title, s.heading_path, snip)
                })
                .collect();
            let min_score = if cfg.embed_timeout.is_some() { 0.005 } else { 0.002 };
            if let Some(scores) = reranker
                .rerank_with_timeout(search_text, &docs, docs.len(), rerank_budget)
                .await
            {
                used_cross_encoder = true;
                let ce_map: HashMap<usize, f32> = scores.iter().copied().collect();
                let indexed: Vec<(usize, HydratedSection)> =
                    hop1_sections.into_iter().enumerate().collect();
                let reranked = apply_rerank_scores(indexed, &scores, min_score, docs.len());
                reranked
                    .into_iter()
                    .map(|(orig_idx, sec)| {
                        let base_sc = hop1_raw_scores.get(&sec.section_id).copied().unwrap_or(0.02);
                        let ce_sc = ce_map.get(&orig_idx).copied().unwrap_or(0.5);
                        (sec, base_sc, ce_sc)
                    })
                    .collect()
            } else {
                hop1_sections
                    .into_iter()
                    .map(|sec| {
                        let sc = hop1_raw_scores.get(&sec.section_id).copied().unwrap_or(0.02);
                        let cov = compute_term_coverage(&query_terms, &sec.full_hay());
                        (sec, sc, (0.35 + 0.65 * cov).clamp(0.0, 1.0))
                    })
                    .collect()
            }
        } else {
            hop1_sections
                .into_iter()
                .map(|sec| {
                    let sc = hop1_raw_scores.get(&sec.section_id).copied().unwrap_or(0.02);
                    let cov = compute_term_coverage(&query_terms, &sec.full_hay());
                    let vsim = hop1_vec_sims.get(&sec.section_id).copied().unwrap_or(0.0);
                    let judge_sc = (0.30 + 0.55 * cov + 0.15 * vsim).clamp(0.0, 1.0);
                    (sec, sc, judge_sc)
                })
                .collect()
        };

        let hop1_judge_backend = if used_cross_encoder {
            "cross_encoder".to_owned()
        } else {
            "hybrid_local_judge".to_owned()
        };

        // Initialize explored node graph with Hop-1 seeds.
        let mut nodes_by_sid: HashMap<String, ExploredNode> = HashMap::new();
        let mut visited_sids: HashSet<String> = HashSet::new();
        let mut hop1_ordered_sids: Vec<String> = Vec::with_capacity(hop1_judged.len());
        let mut hop1_top_score: f32 = 0.04;

        for (idx, (sec, base_sc, judge_sc)) in hop1_judged.into_iter().enumerate() {
            if idx == 0 {
                hop1_top_score = base_sc.max(0.02);
            }
            let full_hay = sec.full_hay();
            let remaining = uncovered_query_terms(&query_terms, &full_hay);
            let sid = sec.section_id.clone();
            visited_sids.insert(sid.clone());
            hop1_ordered_sids.push(sid.clone());
            nodes_by_sid.insert(
                sid,
                ExploredNode {
                    hop: 1,
                    section: sec,
                    parent_section_id: None,
                    bridge_terms: Vec::new(),
                    residual_terms_covered: Vec::new(),
                    remaining_query_terms: remaining,
                    judge_score: judge_sc,
                    final_score: base_sc,
                    confirmed_answer: true,
                    on_confirmed_chain: true,
                },
            );
        }

        let mut trace = vec![Sag2HopTrace {
            hop: 1,
            activated_terms: Vec::new(),
            candidates_found: hop1_ordered_sids.len(),
            accepted_count: hop1_ordered_sids.len(),
            judge_backend: hop1_judge_backend.clone(),
        }];

        // Adaptive early-stop check: skip Hop-2+ when single-hop is configured or query is
        // trivially single-term and already completely answered.
        let should_expand = if max_hops <= 1 || cfg.beam_width == 0 || cfg.max_expansion_terms == 0 {
            false
        } else if cfg.always_expand {
            true
        } else {
            let top1_remaining = hop1_ordered_sids
                .first()
                .and_then(|sid| nodes_by_sid.get(sid))
                .map(|n| n.remaining_query_terms.len())
                .unwrap_or(0);
            let top1_has_links = hop1_ordered_sids
                .first()
                .and_then(|sid| nodes_by_sid.get(sid))
                .is_some_and(|n| !extract_wikilinks(&n.section.content).is_empty());
            (query_terms.len() >= 2 && top1_remaining > 0)
                || (query_terms.len() >= 2 && top1_has_links)
                || (query_terms.len() >= 2 && hop1_ordered_sids.len() < limit)
        };

        // =====================================================================
        // HOPS 2..=max_hops: Expand (Implicit Hypergraph) -> Judge (Decision)
        // =====================================================================
        let mut hops_executed = 1usize;
        let mut frontier_sids: Vec<String> = hop1_ordered_sids
            .iter()
            .take(cfg.beam_width.clamp(1, 6))
            .cloned()
            .collect();
        let mut used_bridge_terms: HashSet<String> = HashSet::new();
        let query_lower = search_text.to_lowercase();

        if should_expand {
            for hop in 2..=max_hops {
                if frontier_sids.is_empty() {
                    break;
                }

                // Step A: Activate high-IDF bridge terms from frontier passages + expand via FTS5 & entity_edges.
                let (activated_terms, raw_candidates, hydrated_map, vec_sims_hop) = {
                    let conn = self.conn_lock();
                    let frontier_nodes: Vec<&ExploredNode> = frontier_sids
                        .iter()
                        .filter_map(|sid| nodes_by_sid.get(sid))
                        .collect();

                    let activated = activate_bridge_terms_locked(
                        &conn,
                        &frontier_nodes,
                        &query_lower,
                        &query_terms,
                        &used_bridge_terms,
                        total_sections,
                        cfg.max_expansion_terms.clamp(2, 16),
                    );
                    for bt in &activated {
                        used_bridge_terms.insert(bt.norm.clone());
                    }

                    let raw_cands = expand_hypergraph_locked(
                        &conn,
                        &activated,
                        &frontier_nodes,
                        &nodes_by_sid,
                        &visited_sids,
                    )?;
                    let new_sids: Vec<String> = raw_cands
                        .iter()
                        .map(|c| c.section_id.clone())
                        .collect();
                    let hydrated = hydrate_kb_sections_locked(&conn, &new_sids, &filter)?;
                    let mut h_map: HashMap<String, HydratedSection> =
                        HashMap::with_capacity(hydrated.len());
                    let mut v_map: HashMap<String, f32> = HashMap::new();
                    for sec in hydrated {
                        if has_vec && !cfg.embedding_free {
                            let sim = Self::cosine_against_kb_locked(
                                &conn,
                                &sec.section_id,
                                &query_vec,
                            );
                            v_map.insert(sec.section_id.clone(), sim);
                        }
                        h_map.insert(sec.section_id.clone(), sec);
                    }
                    (activated, raw_cands, h_map, v_map)
                };

                let activated_names: Vec<String> =
                    activated_terms.iter().map(|t| t.term.clone()).collect();
                let valid_cands: Vec<RawExpansionCandidate> = raw_candidates
                    .into_iter()
                    .filter(|c| hydrated_map.contains_key(&c.section_id))
                    .collect();

                if valid_cands.is_empty() {
                    trace.push(Sag2HopTrace {
                        hop,
                        activated_terms: activated_names,
                        candidates_found: 0,
                        accepted_count: 0,
                        judge_backend: hop1_judge_backend.clone(),
                    });
                    break;
                }
                hops_executed = hop;

                // Step B: Context-Conditioned Judge (Cross-Encoder if enabled, else Local Hybrid Judge).
                let ce_scores_by_sid: Option<HashMap<String, f32>> = if rerank_enabled {
                    let rerank_budget = cfg
                        .rerank_budget
                        .unwrap_or(Duration::from_millis(500));
                    // Build concise shared context from current frontier bridges (SAG2 context-conditioned judging).
                    let parent_context: String = frontier_sids
                        .iter()
                        .take(2)
                        .filter_map(|sid| nodes_by_sid.get(sid))
                        .map(|n| {
                            format!(
                                "{} ({}): {}",
                                n.section.title,
                                n.section.heading_path,
                                truncate_chars(&n.section.content, 160)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(" ; ");
                    let judge_query = if parent_context.is_empty() {
                        search_text.to_owned()
                    } else {
                        format!("{search_text}\n[Known context] {parent_context}")
                    };
                    let cand_docs: Vec<String> = valid_cands
                        .iter()
                        .filter_map(|c| hydrated_map.get(&c.section_id))
                        .map(|s| {
                            let snip: String = s.content.chars().take(420).collect();
                            format!(
                                "[{}] {} | {} | {}",
                                s.collection_id, s.title, s.heading_path, snip
                            )
                        })
                        .collect();
                    reranker
                        .rerank_with_timeout(&judge_query, &cand_docs, cand_docs.len(), rerank_budget)
                        .await
                        .map(|scores| {
                            used_cross_encoder = true;
                            scores
                                .into_iter()
                                .filter_map(|(idx, sc)| {
                                    valid_cands.get(idx).map(|c| (c.section_id.clone(), sc))
                                })
                                .collect()
                        })
                } else {
                    None
                };

                let hop_judge_backend = if ce_scores_by_sid.is_some() {
                    "cross_encoder".to_owned()
                } else {
                    "hybrid_local_judge".to_owned()
                };

                let hop_decay: f32 = match hop {
                    2 => 0.88,
                    3 => 0.80,
                    _ => 0.72,
                };

                let mut next_beam: Vec<(String, f32, bool)> = Vec::new();
                let mut accepted_in_hop = 0usize;

                for cand in &valid_cands {
                    let Some(sec) = hydrated_map.get(&cand.section_id).cloned() else {
                        continue;
                    };
                    let Some(parent) = nodes_by_sid.get(&cand.parent_section_id).cloned() else {
                        continue;
                    };

                    visited_sids.insert(sec.section_id.clone());
                    let full_hay = sec.full_hay();
                    let heading_hay = sec.heading_hay();

                    // Compute residual query terms resolved by this candidate passage.
                    let parent_remaining = &parent.remaining_query_terms;
                    let hay_lower = full_hay.to_lowercase();
                    let residual_covered: Vec<String> = parent_remaining
                        .iter()
                        .filter(|t| hay_lower.contains(t.as_str()))
                        .cloned()
                        .collect();
                    let residual_gain = if parent_remaining.is_empty() {
                        0.0
                    } else {
                        (residual_covered.len() as f32) / (parent_remaining.len() as f32)
                    };
                    let remaining_after: Vec<String> = parent_remaining
                        .iter()
                        .filter(|t| !hay_lower.contains(t.as_str()))
                        .cloned()
                        .collect();

                    let direct_cov = compute_term_coverage(&query_terms, &full_hay);
                    let heading_cov = compute_term_coverage(&query_terms, &heading_hay);
                    let vec_sim = vec_sims_hop.get(&sec.section_id).copied().unwrap_or(0.0);

                    // Bridge continuity strength (0.0..=1.0).
                    let raw_bridge_w: f32 = cand.matched_bridges.iter().map(|(_, w)| *w).sum();
                    let bridge_in_heading = cand
                        .matched_bridges
                        .iter()
                        .any(|(t, _)| heading_hay.to_lowercase().contains(&t.to_lowercase()));
                    let bm25_norm = cand
                        .targeted_rank
                        .map(|r| 1.0 / (1.0 + 0.12 * (r.saturating_sub(1) as f32)))
                        .or_else(|| {
                            cand.bridge_rank
                                .map(|r| 0.78 / (1.0 + 0.15 * (r.saturating_sub(1) as f32)))
                        })
                        .unwrap_or(if cand.entity_edge_hit { 0.55 } else { 0.25 });
                    let bridge_strength = (1.0 - (-raw_bridge_w * 0.45).exp()
                        + if bridge_in_heading { 0.18 } else { 0.0 }
                        + if cand.targeted_rank.is_some() { 0.15 } else { 0.0 }
                        + if cand.entity_edge_hit { 0.12 } else { 0.0 })
                        .clamp(0.0, 1.0);

                    let (judge_score, confirmed_answer, keep_in_beam) =
                        if let Some(ref ce_map) = ce_scores_by_sid {
                            let ce_p = ce_map.get(&sec.section_id).copied().unwrap_or(0.0);
                            let blended = (0.76 * ce_p
                                + 0.14 * bridge_strength
                                + 0.10 * residual_gain)
                                .clamp(0.0, 1.0);
                            let confirmed = ce_p >= 0.28
                                || (ce_p >= 0.16 && residual_gain > 0.0 && bridge_strength >= 0.25);
                            let beam_ok = confirmed
                                || (hop < max_hops && (ce_p >= 0.12 || bridge_strength >= 0.45));
                            (blended, confirmed, beam_ok)
                        } else {
                            let vec_bonus = if vec_sim >= vec_min_cos {
                                0.22 * vec_sim
                            } else {
                                0.0
                            };
                            let local_sc = (0.36 * residual_gain
                                + 0.28 * bridge_strength
                                + 0.16 * direct_cov
                                + 0.12 * bm25_norm
                                + 0.08 * heading_cov
                                + vec_bonus)
                                .clamp(0.0, 1.0);
                            // Multi-Hop Evidence Gate:
                            // Confirm ONLY if this passage resolves uncovered residual query terms
                            // through a valid bridge OR clears the semantic vector threshold.
                            let confirmed = (!residual_covered.is_empty()
                                && bridge_strength >= 0.25)
                                || (vec_sim >= vec_min_cos && bridge_strength >= 0.20);
                            // Intermediate beam admission (for 3-hop chains): allow strong bridge
                            // passages to continue expanding, subject to backward chain confirmation!
                            let beam_ok = confirmed
                                || (hop < max_hops
                                    && bridge_strength >= 0.36
                                    && (cand.bridge_rank.is_some_and(|r| r <= 8)
                                        || cand.entity_edge_hit
                                        || bridge_in_heading));
                            (local_sc, confirmed, beam_ok)
                        };

                    if !keep_in_beam {
                        continue;
                    }

                    let auth_boost = match sec.authority.as_str() {
                        "imported" => 1.06,
                        "session" => 0.85,
                        _ => 1.0,
                    };
                    // Map calibrated judge_score onto the Hop-1 score scale while respecting Hop-1 precision.
                    let mapped_score = hop1_top_score
                        * hop_decay
                        * (0.52 + 0.56 * judge_score)
                        * auth_boost;

                    let bridge_terms: Vec<String> = cand
                        .matched_bridges
                        .iter()
                        .map(|(t, _)| t.clone())
                        .collect();

                    if confirmed_answer {
                        accepted_in_hop += 1;
                    }
                    let sid = sec.section_id.clone();
                    next_beam.push((sid.clone(), judge_score, confirmed_answer));
                    nodes_by_sid.insert(
                        sid,
                        ExploredNode {
                            hop,
                            section: sec,
                            parent_section_id: Some(parent.section.section_id.clone()),
                            bridge_terms,
                            residual_terms_covered: residual_covered,
                            remaining_query_terms: remaining_after,
                            judge_score,
                            final_score: mapped_score,
                            confirmed_answer,
                            on_confirmed_chain: confirmed_answer,
                        },
                    );
                }

                trace.push(Sag2HopTrace {
                    hop,
                    activated_terms: activated_names,
                    candidates_found: valid_cands.len(),
                    accepted_count: accepted_in_hop,
                    judge_backend: hop_judge_backend,
                });

                // Prepare next hop frontier: prioritize strong unexhausted bridge passages.
                next_beam.sort_by(|a, b| b.1.total_cmp(&a.1));
                frontier_sids = next_beam
                    .into_iter()
                    .take(cfg.beam_width.clamp(1, 6))
                    .map(|(sid, _, _)| sid)
                    .collect();
            }
        }

        // =====================================================================
        // BACKWARD CHAIN CREDIT PROPAGATION
        // Every confirmed multi-hop answer validates its ancestor bridge chain!
        // Provisional intermediate hops that never reached a confirmed answer are pruned.
        // =====================================================================
        let confirmed_sids: Vec<String> = nodes_by_sid
            .values()
            .filter(|n| n.hop >= 2 && n.confirmed_answer)
            .map(|n| n.section.section_id.clone())
            .collect();
        for leaf_sid in confirmed_sids {
            let mut cur_parent = nodes_by_sid
                .get(&leaf_sid)
                .and_then(|n| n.parent_section_id.clone());
            let mut guard = 0usize;
            while let Some(pid) = cur_parent {
                guard += 1;
                if guard > 5 {
                    break;
                }
                if let Some(pnode) = nodes_by_sid.get_mut(&pid) {
                    pnode.on_confirmed_chain = true;
                    // Give confirmed intermediate bridge passages a slight chain-continuity boost
                    // so the full A -> B -> C evidence chain surfaces cleanly.
                    if pnode.hop >= 2 && !pnode.confirmed_answer {
                        pnode.final_score =
                            pnode.final_score.max(hop1_top_score * 0.68);
                    }
                    cur_parent = pnode.parent_section_id.clone();
                } else {
                    break;
                }
            }
        }

        let mut surviving_nodes: Vec<ExploredNode> = nodes_by_sid
            .into_values()
            .filter(|n| n.confirmed_answer || n.on_confirmed_chain)
            .collect();
        surviving_nodes.sort_by(|a, b| {
            b.final_score
                .total_cmp(&a.final_score)
                .then_with(|| a.hop.cmp(&b.hop))
        });

        let mut hit_by_sid: HashMap<String, ExploredNode> =
            HashMap::with_capacity(surviving_nodes.len());
        let mut raw_hits: Vec<KnowledgeHit> = Vec::with_capacity(surviving_nodes.len());
        for node in surviving_nodes {
            raw_hits.push(node.section.to_hit(node.final_score));
            hit_by_sid.insert(node.section.section_id.clone(), node);
        }

        let mut final_hits = apply_kb_doc_diversity_cap(raw_hits, limit, limit);

        // Hydrate cross-layer memory caveats for final selected hits.
        let core_mem_opt = self.core_memory();
        {
            let conn = self.conn_lock();
            for hit in &mut final_hits {
                hit.memory_caveats =
                    Self::memory_caveats_for_doc_locked(&conn, &hit.doc_id, core_mem_opt.as_ref());
            }
        }

        let evidence_chains: Vec<Sag2EvidenceChain> = final_hits
            .iter()
            .filter_map(|h| hit_by_sid.get(&h.section_id))
            .map(|n| Sag2EvidenceChain {
                hop: n.hop,
                doc_id: n.section.doc_id.clone(),
                section_id: n.section.section_id.clone(),
                title: n.section.title.clone(),
                heading_path: n.section.heading_path.clone(),
                parent_section_id: n.parent_section_id.clone(),
                bridge_terms: n.bridge_terms.clone(),
                judge_score: n.judge_score,
                residual_terms_covered: n.residual_terms_covered.clone(),
            })
            .collect();

        Ok(Sag2SearchResult {
            mode: mode_label(max_hops, cfg.embedding_free),
            hops_executed,
            embedding_used: has_vec,
            judge_backend: if used_cross_encoder {
                "cross_encoder".to_owned()
            } else {
                "hybrid_local_judge".to_owned()
            },
            hits: final_hits,
            evidence_chains,
            trace,
            elapsed_ms: t0.elapsed().as_millis(),
        })
    }
}

fn mode_label(max_hops: usize, embedding_free: bool) -> String {
    if max_hops <= 1 {
        if embedding_free {
            "embedding_free_single_hop".to_owned()
        } else {
            "single_hop".to_owned()
        }
    } else if embedding_free {
        "embedding_free_sag2".to_owned()
    } else {
        "hybrid_sag2".to_owned()
    }
}

fn count_matched_terms(query_terms: &[String], haystack: &str) -> usize {
    if query_terms.is_empty() {
        return 0;
    }
    let lower = haystack.to_lowercase();
    query_terms
        .iter()
        .filter(|t| lower.contains(t.as_str()))
        .count()
}

fn uncovered_query_terms(query_terms: &[String], haystack: &str) -> Vec<String> {
    let lower = haystack.to_lowercase();
    query_terms
        .iter()
        .filter(|t| !lower.contains(t.as_str()))
        .cloned()
        .collect()
}

/// Hydrate active KB sections by ID while strictly enforcing collection, scope,
/// private session, exclude, and path_prefix boundaries (zero cross-scope leakage across hops).
fn hydrate_kb_sections_locked(
    conn: &Connection,
    section_ids: &[String],
    filter: &KbFilterSpec,
) -> Result<Vec<HydratedSection>, String> {
    if section_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut base_sql = String::from(
        "SELECT s.id, s.doc_id, d.collection_id, c.name, d.title, d.source_path, d.authority, s.heading_path, s.line_start, s.line_end, s.l0_summary, s.content
         FROM kb_sections s
         JOIN kb_documents d ON d.id = s.doc_id
         JOIN kb_collections c ON c.id = d.collection_id
         WHERE d.status = 'active'",
    );
    let mut bound: Vec<rusqlite::types::Value> = Vec::with_capacity(section_ids.len() + 16);
    if let Some(ref cid) = filter.collection_id {
        bound.push(cid.clone().into());
        base_sql.push_str(&format!(" AND d.collection_id = ?{}", bound.len()));
    }
    if !filter.exclude_collections.is_empty() {
        let ph: Vec<String> = filter
            .exclude_collections
            .iter()
            .map(|ex| {
                bound.push(ex.clone().into());
                format!("?{}", bound.len())
            })
            .collect();
        base_sql.push_str(&format!(" AND d.collection_id NOT IN ({})", ph.join(", ")));
    }
    if let Some(ref scopes) = filter.allowed_col_scopes {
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
    if let Some(ref sess_pfx) = filter.own_session_prefix {
        let like_pat = format!("{sess_pfx}%");
        bound.push(like_pat.into());
        base_sql.push_str(&format!(
            " AND (d.collection_id != 'agent-sessions' OR LOWER(d.source_path) LIKE ?{})",
            bound.len()
        ));
    }
    if let Some(ref pfx) = filter.path_prefix {
        let like_pat = format!("{}%", pfx.replace('%', "\\%").replace('_', "\\_"));
        bound.push(like_pat.into());
        base_sql.push_str(&format!(
            " AND LOWER(d.source_path) LIKE LOWER(?{}) ESCAPE '\\'",
            bound.len()
        ));
    }
    let ph: Vec<String> = section_ids
        .iter()
        .map(|sid| {
            bound.push(sid.clone().into());
            format!("?{}", bound.len())
        })
        .collect();
    base_sql.push_str(&format!(" AND s.id IN ({})", ph.join(", ")));

    let mut stmt = conn.prepare(&base_sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(bound), |r| {
            Ok(HydratedSection {
                section_id: r.get(0)?,
                doc_id: r.get(1)?,
                collection_id: r.get(2)?,
                collection_name: r.get(3)?,
                title: r.get(4)?,
                source_path: r.get(5)?,
                authority: r.get(6)?,
                heading_path: r.get(7)?,
                line_start: r.get::<_, i64>(8)?.max(1) as usize,
                line_end: r.get::<_, i64>(9)?.max(1) as usize,
                l0_summary: r.get(10)?,
                content: r.get(11)?,
            })
        })
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    Ok(rows)
}

/// Extract salient bridge terms (entities, wikilinks, CJK noun phrases, proper ASCII tokens)
/// from a passage, ranked by tier weight. Shared by KB SAG2 and Memory SAG-Mem expansion.
pub(crate) fn extract_salient_bridge_candidates(
    title: &str,
    heading_path: &str,
    content: &str,
    extra_entities: &[String],
) -> Vec<(String, f32)> {
    let mut best_weight: HashMap<String, (String, f32)> = HashMap::new();
    let mut record = |raw: &str, weight: f32| {
        let clean = raw.trim().trim_matches(|c: char| {
            matches!(
                c,
                '`' | '"'
                    | '\''
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | ','
                    | '.'
                    | ':'
                    | ';'
                    | '「'
                    | '」'
                    | '《'
                    | '》'
                    | '【'
                    | '】'
            )
        });
        let char_len = clean.chars().count();
        if char_len < 2 || char_len > 48 {
            return;
        }
        let norm = clean.to_lowercase();
        if is_bridge_stopword(&norm) {
            return;
        }
        best_weight
            .entry(norm)
            .and_modify(|(_, w)| {
                if weight > *w {
                    *w = weight;
                }
            })
            .or_insert_with(|| (clean.to_owned(), weight));
    };

    // Tier 1: Explicit [[WikiLinks]]
    for link in extract_wikilinks(content) {
        record(&link, 1.45);
    }

    // Tier 2: Deterministic technical & quoted entities + DB entity graph nodes
    let combined = format!("{title}\n{heading_path}\n{content}");
    for (ent, _kind) in extract_entities_from_text(&combined) {
        record(&ent, 1.32);
    }
    for ent in extra_entities {
        record(ent, 1.28);
    }

    // Tier 3: Salient CJK noun/entity phrases (e.g. 鲲鹏集群, 翠峰山庄, 张明远)
    for phrase in extract_cjk_bridge_phrases(&combined) {
        record(&phrase, 1.18);
    }

    // Tier 4: Capitalized English proper phrases & distinctive ASCII identifiers
    for term in extract_ascii_bridge_terms(&combined) {
        record(&term, 1.05);
    }

    let mut out: Vec<(String, f32)> = best_weight.into_values().collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| b.0.len().cmp(&a.0.len())));
    out.truncate(32);
    out
}

/// Activate bridge terms from frontier passages and score them by exact corpus IDF
/// over `kb_sections_fts`, pruning dead-end (`df < 2`) and hub (`df > max_df`) noise.
fn activate_bridge_terms_locked(
    conn: &Connection,
    frontier: &[&ExploredNode],
    query_lower: &str,
    query_terms: &[String],
    used_terms: &HashSet<String>,
    total_sections: usize,
    max_terms: usize,
) -> Vec<ActivatedBridgeTerm> {
    let max_df = ((total_sections as f32 * 0.35).ceil() as usize).max(20);
    let df_probe_cap = (max_df + 2) as i64;
    let query_term_set: HashSet<&str> = query_terms.iter().map(String::as_str).collect();

    let mut df_cache: HashMap<String, usize> = HashMap::new();
    let mut best_by_norm: HashMap<String, ActivatedBridgeTerm> = HashMap::new();

    for node in frontier {
        let doc_entities = fetch_doc_entities_locked(conn, &node.section.doc_id);
        let raw_terms = extract_salient_bridge_candidates(
            &node.section.title,
            &node.section.heading_path,
            &node.section.content,
            &doc_entities,
        );

        let parent_factor = (0.45 + 0.55 * node.judge_score).clamp(0.35, 1.15);

        for (term, tier_weight) in raw_terms {
            let norm = term.to_lowercase();
            if used_terms.contains(&norm) || query_term_set.contains(norm.as_str()) {
                continue;
            }
            // Skip terms already literally present in the original query (we want new bridge hops).
            if query_lower.contains(&norm) && term.chars().count() <= 8 {
                continue;
            }
            let Some(fts_expr) = build_fts_and_query(&term) else {
                continue;
            };

            let df = *df_cache.entry(fts_expr.clone()).or_insert_with(|| {
                probe_kb_fts_df_locked(conn, &fts_expr, df_probe_cap)
            });

            // Dead-end pruning (`df < 2` cannot bridge to an unvisited passage) &
            // corpus-wide stopword pruning (`df > max_df`).
            if df < 2 || df > max_df {
                // For 4..=6 char CJK compound phrases with df < 2, also probe leading/trailing 2-char stems
                // (e.g. "鲲鹏集群主节点" -> "鲲鹏集群" / "鲲鹏") so partial compound bridges still connect!
                let chars: Vec<char> = term.chars().collect();
                if df < 2 && chars.len() >= 4 && chars.iter().all(|c| is_cjk_char(*c)) {
                    for sub in [
                        chars[..2].iter().collect::<String>(),
                        chars[chars.len() - 2..].iter().collect::<String>(),
                    ] {
                        let sub_norm = sub.to_lowercase();
                        if used_terms.contains(&sub_norm)
                            || query_lower.contains(&sub_norm)
                            || is_bridge_stopword(&sub_norm)
                        {
                            continue;
                        }
                        if let Some(sub_fts) = build_fts_and_query(&sub) {
                            let sub_df = *df_cache.entry(sub_fts.clone()).or_insert_with(|| {
                                probe_kb_fts_df_locked(conn, &sub_fts, df_probe_cap)
                            });
                            if (2..=max_df).contains(&sub_df) {
                                let idf = (1.0
                                    + (total_sections.max(2) as f32 + 1.0) / (sub_df as f32 + 1.0))
                                    .ln();
                                let priority = (tier_weight * 0.85) * idf * parent_factor;
                                upsert_activated_term(
                                    &mut best_by_norm,
                                    ActivatedBridgeTerm {
                                        term: sub,
                                        norm: sub_norm,
                                        fts_expr: sub_fts,
                                        weight: priority,
                                        idf,
                                        parent_section_id: node.section.section_id.clone(),
                                        parent_doc_id: node.section.doc_id.clone(),
                                        parent_score: node.judge_score,
                                    },
                                );
                            }
                        }
                    }
                }
                continue;
            }

            let idf = (1.0 + (total_sections.max(2) as f32 + 1.0) / (df as f32 + 1.0)).ln();
            let priority = tier_weight * idf * parent_factor;
            upsert_activated_term(
                &mut best_by_norm,
                ActivatedBridgeTerm {
                    term,
                    norm,
                    fts_expr,
                    weight: priority,
                    idf,
                    parent_section_id: node.section.section_id.clone(),
                    parent_doc_id: node.section.doc_id.clone(),
                    parent_score: node.judge_score,
                },
            );
        }
    }

    let mut out: Vec<ActivatedBridgeTerm> = best_by_norm.into_values().collect();
    out.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    out.truncate(max_terms);
    out
}

fn upsert_activated_term(
    map: &mut HashMap<String, ActivatedBridgeTerm>,
    item: ActivatedBridgeTerm,
) {
    map.entry(item.norm.clone())
        .and_modify(|existing| {
            if item.weight > existing.weight {
                *existing = item.clone();
            }
        })
        .or_insert(item);
}

fn probe_kb_fts_df_locked(conn: &Connection, fts_expr: &str, cap: i64) -> usize {
    conn.query_row(
        "SELECT COUNT(*) FROM (SELECT 1 FROM kb_sections_fts WHERE kb_sections_fts MATCH ?1 LIMIT ?2)",
        params![fts_expr, cap],
        |r| r.get::<_, i64>(0),
    )
    .unwrap_or(0)
    .max(0) as usize
}

fn fetch_doc_entities_locked(conn: &Connection, doc_id: &str) -> Vec<String> {
    conn.prepare(
        "SELECT DISTINCT n.name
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
    .unwrap_or_default()
}

/// Traverse the implicit passage-term hypergraph via 3 complementary SQLite channels:
/// 1. Targeted `(<bridge>) AND (<residual_query_OR>)` FTS5 query (high precision for 2nd/final hop).
/// 2. Pure `(<bridge>)` FTS5 query (high recall for intermediate 3-hop chain discovery).
/// 3. Shared `entity_edges` SQL JOIN across active KB documents.
fn expand_hypergraph_locked(
    conn: &Connection,
    activated: &[ActivatedBridgeTerm],
    frontier: &[&ExploredNode],
    nodes_by_sid: &HashMap<String, ExploredNode>,
    visited_sids: &HashSet<String>,
) -> Result<Vec<RawExpansionCandidate>, String> {
    let mut cands: HashMap<String, RawExpansionCandidate> = HashMap::new();

    for bt in activated {
        let parent_remaining = nodes_by_sid
            .get(&bt.parent_section_id)
            .map(|n| n.remaining_query_terms.as_slice())
            .unwrap_or(&[]);

        // Channel A: Targeted Bridge + Residual Query FTS5
        if !parent_remaining.is_empty() {
            let residual_parts: Vec<String> = parent_remaining
                .iter()
                .take(10)
                .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
                .collect();
            if !residual_parts.is_empty() {
                let targeted_expr = format!("({}) AND ({})", bt.fts_expr, residual_parts.join(" OR "));
                let mut stmt = conn
                    .prepare(
                        "SELECT section_id FROM kb_sections_fts WHERE kb_sections_fts MATCH ?1 ORDER BY bm25(kb_sections_fts) LIMIT 16",
                    )
                    .map_err(|e| e.to_string())?;
                if let Ok(rows) = stmt.query_map(params![targeted_expr], |r| r.get::<_, String>(0))
                {
                    for (rank, sid) in rows.flatten().enumerate() {
                        if visited_sids.contains(&sid) {
                            continue;
                        }
                        let entry = cands.entry(sid.clone()).or_insert_with(|| {
                            RawExpansionCandidate {
                                section_id: sid,
                                parent_section_id: bt.parent_section_id.clone(),
                                matched_bridges: Vec::new(),
                                targeted_rank: None,
                                bridge_rank: None,
                                entity_edge_hit: false,
                            }
                        });
                        let r1 = rank + 1;
                        entry.targeted_rank =
                            Some(entry.targeted_rank.map_or(r1, |prev| prev.min(r1)));
                        if !entry
                            .matched_bridges
                            .iter()
                            .any(|(t, _)| t.eq_ignore_ascii_case(&bt.term))
                        {
                            entry.matched_bridges.push((bt.term.clone(), bt.idf.max(0.5)));
                        }
                    }
                }
            }
        }

        // Channel B: Pure Bridge FTS5 (enables intermediate hops where final answer terms haven't appeared yet)
        {
            let mut stmt = conn
                .prepare(
                    "SELECT section_id FROM kb_sections_fts WHERE kb_sections_fts MATCH ?1 ORDER BY bm25(kb_sections_fts) LIMIT 12",
                )
                .map_err(|e| e.to_string())?;
            if let Ok(rows) = stmt.query_map(params![bt.fts_expr], |r| r.get::<_, String>(0)) {
                for (rank, sid) in rows.flatten().enumerate() {
                    if visited_sids.contains(&sid) {
                        continue;
                    }
                    let entry = cands.entry(sid.clone()).or_insert_with(|| {
                        RawExpansionCandidate {
                            section_id: sid,
                            parent_section_id: bt.parent_section_id.clone(),
                            matched_bridges: Vec::new(),
                            targeted_rank: None,
                            bridge_rank: None,
                            entity_edge_hit: false,
                        }
                    });
                    let r1 = rank + 1;
                    entry.bridge_rank = Some(entry.bridge_rank.map_or(r1, |prev| prev.min(r1)));
                    if !entry
                        .matched_bridges
                        .iter()
                        .any(|(t, _)| t.eq_ignore_ascii_case(&bt.term))
                    {
                        entry.matched_bridges.push((bt.term.clone(), bt.idf.max(0.5)));
                    }
                }
            }
        }
    }

    // Channel C: Explicit SQL Entity Graph JOIN across active KB docs
    for parent in frontier {
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT s.id, n.name
                 FROM entity_edges e1
                 JOIN entity_edges e2
                   ON (
                        e2.src_entity IN (e1.src_entity, e1.dst_entity)
                     OR e2.dst_entity IN (e1.src_entity, e1.dst_entity)
                   )
                 JOIN entities n ON n.id = e2.src_entity
                 JOIN kb_sections s ON s.doc_id = e2.source_id
                 WHERE e1.source_type = 'kb' AND e1.source_id = ?1 AND e1.valid_to IS NULL
                   AND e2.source_type = 'kb' AND e2.source_id != ?1 AND e2.valid_to IS NULL
                 LIMIT 12",
            )
            .map_err(|e| e.to_string())?;
        if let Ok(rows) = stmt.query_map(params![parent.section.doc_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        }) {
            for (sid, ent_name) in rows.flatten() {
                if visited_sids.contains(&sid) {
                    continue;
                }
                let entry = cands.entry(sid.clone()).or_insert_with(|| RawExpansionCandidate {
                    section_id: sid,
                    parent_section_id: parent.section.section_id.clone(),
                    matched_bridges: Vec::new(),
                    targeted_rank: None,
                    bridge_rank: None,
                    entity_edge_hit: false,
                });
                entry.entity_edge_hit = true;
                if !entry
                    .matched_bridges
                    .iter()
                    .any(|(t, _)| t.eq_ignore_ascii_case(&ent_name))
                {
                    entry.matched_bridges.push((ent_name, 1.0));
                }
            }
        }
    }

    let mut out: Vec<RawExpansionCandidate> = cands.into_values().collect();
    out.sort_by(|a, b| {
        let score_of = |c: &RawExpansionCandidate| -> f32 {
            let t_bonus = c.targeted_rank.map(|r| 2.0 / (r as f32 + 1.0)).unwrap_or(0.0);
            let b_bonus = c.bridge_rank.map(|r| 1.0 / (r as f32 + 1.0)).unwrap_or(0.0);
            let e_bonus = if c.entity_edge_hit { 0.45 } else { 0.0 };
            let w_sum: f32 = c.matched_bridges.iter().map(|(_, w)| *w).sum();
            t_bonus + b_bonus + e_bonus + 0.35 * w_sum
        };
        score_of(b).total_cmp(&score_of(a))
    });
    out.truncate(48);
    Ok(out)
}

/// Extract salient 2..=6 char CJK noun/entity phrases by splitting contiguous CJK runs
/// on Chinese function/stop characters and trimming common verbal/structural affixes.
fn extract_cjk_bridge_phrases(text: &str) -> Vec<String> {
    const CJK_SPLIT_CHARS: &[char] = &[
        '的', '了', '在', '是', '为', '与', '和', '及', '或', '被', '由', '从', '到', '把', '将',
        '对', '于', '着', '过', '吗', '呢', '啊', '都', '也', '就', '很', '更', '最', '这', '那',
        '其', '该', '此', '可', '能', '会', '要', '已', '未', '不', '无', '非', '上', '下', '中',
        '内', '外', '前', '后', '等', '并', '且', '但', '而', '若', '如', '以', '因', '所', '有',
        '用', '做', '成', '给', '让', '请', '须', '应', '必', '每', '各', '某', '些', '个', '条',
        '项', '次', '年', '月', '日', '时', '分', '秒', '去', '来', '走', '看', '说', '问', '查',
        '找', '我', '你', '他', '她', '它', '们', '向', '往', '按', '据', '经', '至', '自', '同',
    ];
    const CJK_AFFIX_VERBS: &[&str] = &[
        "部署", "使用", "采用", "位于", "负责", "维护", "运行", "托管", "推送", "连接", "访问",
        "调用", "升级", "迁移", "切换", "启用", "关闭", "开启", "记录", "保存", "写入", "读取",
        "同步", "监听", "绑定", "指向", "关联", "属于", "对应", "依赖", "集成", "通过", "基于",
        "需要", "必须", "建议", "注意", "进行", "提供", "支持", "包含", "约好", "计划", "安排",
        "登记", "提前", "统一", "日常", "默认", "所有", "全部", "正式", "自动", "手动", "实时",
        "发往", "发送", "通知", "采集", "汇总", "配置", "设置", "规定", "要求", "禁止", "允许",
        "位于", "停用", "紧张", "开车",
    ];

    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut buf: Vec<char> = Vec::new();

    let flush = |buf: &mut Vec<char>, out: &mut Vec<String>, seen: &mut HashSet<String>| {
        if buf.len() < 2 {
            buf.clear();
            return;
        }
        let mut seg: String = buf.iter().collect();
        buf.clear();

        // Trim leading/trailing common verbal/structural 2-char affixes so "星辰项目部署" -> "星辰项目".
        loop {
            let mut changed = false;
            for affix in CJK_AFFIX_VERBS {
                if seg.chars().count() >= 4 {
                    if let Some(rest) = seg.strip_prefix(affix) {
                        seg = rest.to_owned();
                        changed = true;
                    }
                }
                if seg.chars().count() >= 4 {
                    if let Some(rest) = seg.strip_suffix(affix) {
                        seg = rest.to_owned();
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }

        // Also split internal verbal connectors when a run glues two entities (e.g. "星辰项目使用鲲鹏集群").
        let mut pieces: Vec<String> = vec![seg];
        for affix in CJK_AFFIX_VERBS {
            let mut next = Vec::with_capacity(pieces.len());
            for p in pieces {
                if p.chars().count() >= 5 && p.contains(affix) {
                    for part in p.split(affix) {
                        if part.chars().count() >= 2 {
                            next.push(part.to_owned());
                        }
                    }
                } else {
                    next.push(p);
                }
            }
            pieces = next;
        }

        for p in pieces {
            let len = p.chars().count();
            if (2..=8).contains(&len) && !is_bridge_stopword(&p) && seen.insert(p.clone()) {
                out.push(p);
            }
        }
    };

    for ch in text.chars() {
        if is_cjk_char(ch) && !CJK_SPLIT_CHARS.contains(&ch) {
            buf.push(ch);
        } else {
            flush(&mut buf, &mut out, &mut seen);
        }
    }
    flush(&mut buf, &mut out, &mut seen);
    out
}

/// Extract capitalized English proper phrases (e.g. `Project Orion`, `Tokyo Region`)
/// and distinctive non-stopword ASCII tokens (`len >= 3`).
fn extract_ascii_bridge_terms(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    // Multi-word capitalized proper nouns (2..=3 words)
    let words: Vec<&str> = text
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
        .filter(|w| !w.is_empty())
        .collect();
    let mut i = 0usize;
    while i < words.len() {
        let w = words[i];
        let starts_upper = w.bytes().next().is_some_and(|b| b.is_ascii_uppercase());
        if starts_upper && w.len() >= 2 && !is_bridge_stopword(&w.to_ascii_lowercase()) {
            let mut phrase = vec![w];
            let mut j = i + 1;
            while j < words.len() && phrase.len() < 3 {
                let nxt = words[j];
                if nxt.bytes().next().is_some_and(|b| b.is_ascii_uppercase()) && nxt.len() >= 2 {
                    phrase.push(nxt);
                    j += 1;
                } else {
                    break;
                }
            }
            if phrase.len() >= 2 {
                let joined = phrase.join(" ");
                let key = joined.to_ascii_lowercase();
                if seen.insert(key) {
                    out.push(joined);
                }
            }
        }
        if w.len() >= 4
            && w.bytes().any(|b| b.is_ascii_alphabetic())
            && !is_bridge_stopword(&w.to_ascii_lowercase())
        {
            let key = w.to_ascii_lowercase();
            if seen.insert(key) {
                out.push(w.to_owned());
            }
        }
        i += 1;
    }

    // Also include tokenized non-stopword terms as fallback
    for tok in tokenize_for_fts(text).split_whitespace() {
        if tok.is_ascii()
            && tok.len() >= 4
            && tok.bytes().any(|b| b.is_ascii_alphabetic())
            && !is_bridge_stopword(tok)
            && seen.insert(tok.to_owned())
        {
            out.push(tok.to_owned());
        }
    }
    out
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
    )
}

fn is_bridge_stopword(norm: &str) -> bool {
    matches!(
        norm,
        "the"
            | "and"
            | "for"
            | "with"
            | "from"
            | "this"
            | "that"
            | "true"
            | "false"
            | "null"
            | "none"
            | "http"
            | "https"
            | "what"
            | "when"
            | "where"
            | "which"
            | "while"
            | "about"
            | "into"
            | "over"
            | "under"
            | "after"
            | "before"
            | "should"
            | "would"
            | "could"
            | "must"
            | "default"
            | "config"
            | "section"
            | "document"
            | "system"
            | "service"
            | "server"
            | "client"
            | "readme"
            | "notes"
            | "什么"
            | "怎么"
            | "怎样"
            | "如何"
            | "可以"
            | "是否"
            | "需要"
            | "应该"
            | "哪些"
            | "多少"
            | "注意"
            | "问题"
            | "为什么"
            | "一下"
            | "一个"
            | "我们"
            | "你们"
            | "他们"
            | "这个"
            | "那个"
            | "现在"
            | "当时"
            | "已经"
            | "通过"
            | "使用"
            | "进行"
            | "以及"
            | "或者"
            | "如果"
            | "因为"
            | "所以"
            | "但是"
            | "所有"
            | "全部"
            | "默认"
            | "文档"
            | "内容"
            | "说明"
            | "方案"
            | "配置"
            | "系统"
    )
}

/// SAG-Mem 2-Hop Bridge Expansion for `mem_items`:
/// Given Hop-1 recalled active memories and uncovered residual query terms, traverses the
/// implicit memory-term hypergraph (`mem_items_fts` + `entity_edges`) to surface 2nd-hop
/// memories linked through shared entities/venues/projects (e.g. Session 1 mentions a venue,
/// Session 2 stores the venue's parking/rule constraint).
pub(crate) fn expand_memory_sag_mem_locked(
    conn: &Connection,
    seed_memories: &[(super::schema::MemoryItem, f32)],
    query: &str,
    query_terms: &[String],
    allowed_scopes: Option<&[String]>,
    include_historical: bool,
    existing_ids: &HashSet<String>,
) -> Result<Vec<(super::schema::MemoryItem, f32)>, String> {
    if seed_memories.is_empty() || query_terms.len() < 2 {
        return Ok(Vec::new());
    }
    let query_lower = query.to_lowercase();
    let total_mems: usize = conn
        .query_row("SELECT COUNT(*) FROM mem_items", [], |r| r.get::<_, i64>(0))
        .unwrap_or(0)
        .max(0) as usize;
    if total_mems < 2 {
        return Ok(Vec::new());
    }
    let max_df = ((total_mems as f32 * 0.35).ceil() as usize).max(16);
    let df_cap = (max_df + 2) as i64;
    let query_term_set: HashSet<&str> = query_terms.iter().map(String::as_str).collect();

    // Collect candidate bridge terms + residual query terms from top 3 Hop-1 memories.
    let mut cand_map: HashMap<String, (f32, Vec<String>, f32)> = HashMap::new(); // mem_id -> (parent_score, residual_terms, bridge_weight)
    for (seed, seed_score) in seed_memories.iter().take(3) {
        let remaining = uncovered_query_terms(query_terms, &seed.content);
        if remaining.is_empty() {
            continue;
        }
        let residual_or = remaining
            .iter()
            .take(10)
            .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" OR ");
        if residual_or.is_empty() {
            continue;
        }

        let seed_entities: Vec<String> = conn
            .prepare(
                "SELECT DISTINCT n.name
                 FROM entity_edges e
                 JOIN entities n ON (n.id = e.src_entity OR n.id = e.dst_entity)
                 WHERE e.source_type = 'memory' AND e.source_id = ?1 AND e.valid_to IS NULL
                 LIMIT 10",
            )
            .ok()
            .and_then(|mut s| {
                s.query_map(params![seed.id], |r| r.get::<_, String>(0))
                    .ok()
                    .map(|it| it.flatten().collect())
            })
            .unwrap_or_default();

        let raw_terms =
            extract_salient_bridge_candidates("", "", &seed.content, &seed_entities);

        let mut expanded_for_seed = 0usize;
        for (term, tier_w) in raw_terms {
            if expanded_for_seed >= 6 {
                break;
            }
            let norm = term.to_lowercase();
            if query_term_set.contains(norm.as_str())
                || (query_lower.contains(&norm) && term.chars().count() <= 8)
            {
                continue;
            }
            let Some(bridge_fts) = build_fts_and_query(&term) else {
                continue;
            };
            let df: usize = conn
                .query_row(
                    "SELECT COUNT(*) FROM (SELECT 1 FROM mem_items_fts WHERE mem_items_fts MATCH ?1 LIMIT ?2)",
                    params![bridge_fts, df_cap],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0)
                .max(0) as usize;
            if df < 2 || df > max_df {
                continue;
            }
            expanded_for_seed += 1;
            let idf = (1.0 + (total_mems as f32 + 1.0) / (df as f32 + 1.0)).ln();
            let targeted = format!("({bridge_fts}) AND ({residual_or})");

            let mut stmt = conn
                .prepare(
                    "SELECT id FROM mem_items_fts WHERE mem_items_fts MATCH ?1 ORDER BY bm25(mem_items_fts) LIMIT 10",
                )
                .map_err(|e| e.to_string())?;
            if let Ok(rows) = stmt.query_map(params![targeted], |r| r.get::<_, String>(0)) {
                for mid in rows.flatten() {
                    if existing_ids.contains(&mid) {
                        continue;
                    }
                    let bw = tier_w * idf;
                    cand_map
                        .entry(mid)
                        .and_modify(|(ps, _, w)| {
                            if *seed_score > *ps {
                                *ps = *seed_score;
                            }
                            *w += bw;
                        })
                        .or_insert_with(|| (*seed_score, remaining.clone(), bw));
                }
            }
        }
    }

    if cand_map.is_empty() {
        return Ok(Vec::new());
    }

    let cand_ids: Vec<String> = cand_map.keys().take(24).cloned().collect();
    let mut sql = String::from(
        "SELECT id, kind, scope, origin, authority, confidence, pinned, hit_count, valid_from, valid_to, superseded_by, evidence_quote, source_episode_id, l0_summary, content, folded_into_doc, created_at, updated_at, last_confirmed_at
         FROM mem_items WHERE 1=1",
    );
    let mut bound: Vec<rusqlite::types::Value> = Vec::with_capacity(cand_ids.len() + 8);
    if !include_historical {
        sql.push_str(" AND valid_to IS NULL");
    }
    if let Some(scopes) = allowed_scopes {
        if !scopes.is_empty() {
            let ph: Vec<String> = scopes
                .iter()
                .map(|s| {
                    bound.push(s.clone().into());
                    format!("?{}", bound.len())
                })
                .collect();
            sql.push_str(&format!(" AND scope IN ({})", ph.join(", ")));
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
    let rows: Vec<super::schema::MemoryItem> = stmt
        .query_map(rusqlite::params_from_iter(bound), super::store::row_to_mem_item_pub)
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();

    let mut out = Vec::with_capacity(rows.len());
    for item in rows {
        if let Some((parent_score, residual, bridge_w)) = cand_map.get(&item.id) {
            let low = item.content.to_lowercase();
            let covered = residual
                .iter()
                .filter(|t| low.contains(t.as_str()))
                .count();
            if covered == 0 {
                continue;
            }
            let res_gain = (covered as f32) / (residual.len().max(1) as f32);
            let bridge_norm = (1.0 - (-bridge_w * 0.45).exp()).clamp(0.2, 1.0);
            let auth_factor = (item.authority as f32 / 100.0).clamp(0.4, 1.1);
            let hist_penalty = if item.valid_to.is_some() { 0.65 } else { 1.0 };
            let hop2_score =
                parent_score * 0.86 * (0.55 + 0.45 * (0.6 * res_gain + 0.4 * bridge_norm))
                    * auth_factor
                    * hist_penalty;
            out.push((item, hop2_score));
        }
    }
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out.truncate(6);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use astmora_core::{memory::MemoryReranker, runtime::MemoryScopeContext};
    use axum::{routing::post, Json, Router};
    use serde_json::{json, Value};

    use crate::library::embedding::Embedder;

    fn scope_ctx(agent: &str, is_hub: bool) -> MemoryScopeContext {
        MemoryScopeContext {
            agent_id: agent.to_owned(),
            is_hub,
            workspace: None,
            owned_projects: Vec::new(),
            device_id: None,
            session_id: "sag2-test".to_owned(),
            skills: Vec::new(),
        }
    }

    #[test]
    fn extracts_cjk_and_technical_bridge_phrases_cleanly() {
        let terms = extract_salient_bridge_candidates(
            "星辰架构",
            "存储层",
            "星辰项目部署在鲲鹏集群上，使用 `Titan-PG` 和 [[Prometheus-CN]] 监控。",
            &[],
        );
        let names: Vec<String> = terms.into_iter().map(|(t, _)| t).collect();
        assert!(
            names.iter().any(|n| n == "Prometheus-CN"),
            "missing wikilink bridge: {names:?}"
        );
        assert!(
            names.iter().any(|n| n == "Titan-PG"),
            "missing backticked technical bridge: {names:?}"
        );
        assert!(
            names.iter().any(|n| n.contains("鲲鹏集群")),
            "missing CJK bridge phrase: {names:?}"
        );
    }

    #[tokio::test]
    async fn embedding_free_sag2_solves_3hop_chain_while_single_hop_misses() {
        let store = MindStore::open_in_memory(Embedder::local_only()).unwrap();
        store
            .ensure_collection("ops", "运维知识库", "生产架构与运维手册", "user", "", true)
            .unwrap();

        // 3-hop chain: Doc A -> Doc B -> Doc C (zero shared literal terms between Query tail & Doc A,
        // and zero shared literal terms between Query head & Doc C!)
        let doc_a = store
            .ingest_document(
                "ops",
                "星辰项目架构总览",
                "# 星辰项目架构总览\n\n## 运行底座\n星辰项目的核心服务统一托管在鲲鹏集群。",
                "projects/xingchen/overview.md",
                "imported",
                &[],
            )
            .await
            .unwrap();
        let doc_b = store
            .ingest_document(
                "ops",
                "鲲鹏集群监控规范",
                "# 鲲鹏集群监控规范\n\n## 指标采集\n鲲鹏集群的全部节点指标接入 Prometheus-CN 监控中心。",
                "infra/kunpeng-monitoring.md",
                "imported",
                &[],
            )
            .await
            .unwrap();
        let doc_c = store
            .ingest_document(
                "ops",
                "Prometheus-CN 路由表",
                "# Prometheus-CN 路由表\n\n## 紧急通道\nPrometheus-CN 遇到 P0 异常时自动通知 #ops-critical-feishu 飞书群。",
                "infra/alert-routing.md",
                "imported",
                &[],
            )
            .await
            .unwrap();

        // Add distractor docs so IDF pruning is exercised realistically.
        for i in 0..12 {
            store
                .ingest_document(
                    "ops",
                    &format!("无关归档笔记 {i}"),
                    &format!("# 无关归档笔记 {i}\n\n## 说明\n这是一份普通历史说明文档，包含系统配置与日常流程记录 {i}。"),
                    &format!("archive/misc-{i}.md"),
                    "imported",
                    &[],
                )
                .await
                .unwrap();
        }

        let req = KnowledgeSearchRequest {
            scope: scope_ctx("dev", true),
            query: "星辰项目 P0 飞书群".to_owned(),
            collection_id: Some("ops".to_owned()),
            path_prefix: None,
            limit: 6,
        };

        // Single-hop embedding-free misses intermediate bridge Doc B and Doc C (only 1 term in Doc C).
        let single = store
            .search_kb_sag2(&req, &Sag2Config::embedding_free(1))
            .await
            .unwrap();
        assert!(
            !single.hits.iter().any(|h| h.doc_id == doc_b.document.id),
            "single-hop should not find unmentioned intermediate bridge Doc B"
        );
        assert!(
            !single.hits.iter().any(|h| h.doc_id == doc_c.document.id),
            "single-hop should miss 3rd-hop answer Doc C (only partial tail overlap): {:?}",
            single.hits
        );

        // 3-hop Embedding-Free SAG2 discovers A -> B -> C full chain!
        let sag2 = store
            .search_kb_sag2(&req, &Sag2Config::embedding_free(3))
            .await
            .unwrap();
        assert!(!sag2.embedding_used);
        assert!(sag2.hops_executed >= 2);
        let hit_doc_ids: Vec<&str> = sag2.hits.iter().map(|h| h.doc_id.as_str()).collect();
        assert!(
            hit_doc_ids.contains(&doc_a.document.id.as_str()),
            "missing Hop-1 seed Doc A: {hit_doc_ids:?}"
        );
        assert!(
            hit_doc_ids.contains(&doc_b.document.id.as_str()),
            "missing Hop-2 bridge Doc B: {hit_doc_ids:?} trace={:?}",
            sag2.trace
        );
        assert!(
            hit_doc_ids.contains(&doc_c.document.id.as_str()),
            "missing Hop-3 answer Doc C: {hit_doc_ids:?} trace={:?}",
            sag2.trace
        );
        assert!(
            sag2.evidence_chains
                .iter()
                .any(|c| c.doc_id == doc_c.document.id && c.hop >= 2),
            "expected multi-hop evidence chain entry for Doc C: {:?}",
            sag2.evidence_chains
        );
    }

    #[tokio::test]
    async fn sag2_uses_context_conditioned_reranker_and_enforces_path_isolation() {
        async fn mock_rerank(Json(body): Json<Value>) -> Json<Value> {
            let query = body["query"].as_str().unwrap_or("");
            let docs = body["documents"].as_array().cloned().unwrap_or_default();
            let results: Vec<Value> = docs
                .iter()
                .enumerate()
                .map(|(i, d)| {
                    let text = d.as_str().unwrap_or("");
                    // Context-conditioned check: only high-score Hop-2 answer when known context mentions Titan-PG
                    let sc = if text.contains("Orion") && text.contains("Titan-PG") {
                        0.91
                    } else if query.contains("Titan-PG") && text.contains("ZhangWei") {
                        0.95
                    } else {
                        0.04
                    };
                    json!({ "index": i, "relevance_score": sc })
                })
                .collect();
            Json(json!({ "results": results }))
        }

        let app = Router::new().route("/v1/rerank", post(mock_rerank));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let store = MindStore::open_in_memory(Embedder::local_only()).unwrap();
        store.set_reranker(MemoryReranker::new(
            format!("http://{addr}/v1"),
            "mock-sag2-judge",
            None,
        ));
        store
            .ensure_collection("work", "工作文档", "项目文档", "user", "", true)
            .unwrap();

        let _seed = store
            .ingest_document(
                "work",
                "Project Orion Storage",
                "# Project Orion Storage\n\nProject Orion persists ledger records on `Titan-PG`.",
                "projects/alpha/orion.md",
                "imported",
                &[],
            )
            .await
            .unwrap();
        let allowed_hop2 = store
            .ingest_document(
                "work",
                "Titan-PG On-Call",
                "# Titan-PG On-Call\n\n`Titan-PG` primary maintainer is ZhangWei (pager #402).",
                "projects/alpha/titan-pg.md",
                "imported",
                &[],
            )
            .await
            .unwrap();
        let forbidden_hop2 = store
            .ingest_document(
                "work",
                "Titan-PG Beta Secret",
                "# Titan-PG Beta Secret\n\n`Titan-PG` backup maintainer is ZhangWei in beta.",
                "projects/beta/titan-secret.md",
                "imported",
                &[],
            )
            .await
            .unwrap();

        let req = KnowledgeSearchRequest {
            scope: scope_ctx("dev", true),
            query: "Who maintains Project Orion storage?".to_owned(),
            collection_id: Some("work".to_owned()),
            path_prefix: Some("projects/alpha/".to_owned()),
            limit: 5,
        };
        let res = store
            .search_kb_sag2(&req, &Sag2Config::embedding_free(2))
            .await
            .unwrap();

        assert_eq!(res.judge_backend, "cross_encoder");
        assert!(
            res.hits.iter().any(|h| h.doc_id == allowed_hop2.document.id),
            "Cross-Encoder Judge should surface Hop-2 answer in allowed path_prefix: {:?}",
            res.hits
        );
        assert!(
            !res.hits.iter().any(|h| h.doc_id == forbidden_hop2.document.id),
            "SAG2 MUST NOT leak documents outside path_prefix across hops!"
        );
    }
}
