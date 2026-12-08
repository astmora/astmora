use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    domain::{tokenize_for_fts, DomainError},
    memory::{dot_f32_unrolled, MemoryEmbedder, VectorSlab},
};

use super::CapabilityRegistry;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilitySearchKind {
    #[default]
    All,
    Plugin,
    Skill,
    Blueprint,
}

impl CapabilitySearchKind {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw
            .map(str::trim)
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "plugin" | "plugins" => Self::Plugin,
            "skill" | "skills" | "global_skill" => Self::Skill,
            "blueprint" | "blueprints" => Self::Blueprint,
            _ => Self::All,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CapabilitySearchRequest {
    pub query: String,
    pub kind: CapabilitySearchKind,
    pub category: Option<String>,
    pub limit: usize,
    pub disabled_plugins: HashSet<String>,
}

impl Default for CapabilitySearchRequest {
    fn default() -> Self {
        Self {
            query: String::new(),
            kind: CapabilitySearchKind::All,
            category: None,
            limit: 6,
            disabled_plugins: HashSet::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CapabilitySearchHit {
    /// `"plugin"` | `"global_skill"` | `"blueprint"`
    pub kind: String,
    pub id: String,
    pub name: String,
    pub category: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_count: Option<usize>,
    pub score: f32,
    pub match_reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CapabilitySearchReport {
    pub query: String,
    /// `"hybrid_vec_lexical"` | `"lexical_only"`
    pub retrieval_mode: String,
    pub total_indexed: usize,
    pub hits: Vec<CapabilitySearchHit>,
}

#[derive(Clone, Debug)]
struct CapabilityEntry {
    key: String,
    kind: &'static str,
    id: String,
    name: String,
    category: String,
    tags: Vec<String>,
    description: String,
    skill_count: Option<usize>,
    embed_text: String,
    fingerprint: String,
}

struct CachedCapabilityVecState {
    model_key: String,
    dim: usize,
    fingerprints: HashMap<String, String>,
    exact_vecs: HashMap<String, Vec<f32>>,
    slab: VectorSlab<String>,
}

/// Read-only, zero-DB, strictly separated hybrid discovery index for Astmora capabilities
/// (Plugins, Global Skills, and Expert Blueprints).
///
/// Design invariants:
/// - **Hard Trust Boundary Separation**: never mixes privileged executable capabilities into
///   `astmora.db` or `library.db` (data plane). Only indexes public L0 metadata
///   (`id / name / category / tags / description`) from `CapabilityRegistry`.
/// - **Zero Disk Bloat & Self-Coherent**: fingerprint-diffed in-memory `VectorSlab` cache;
///   automatically detects newly forged/installed/edited plugins with zero manual invalidation.
/// - **Fail-Open**: works in < 0.5 ms completely offline via weighted CJK+ASCII lexical matching,
///   and seamlessly upgrades to Hybrid RRF + calibrated abstention when `MemoryEmbedder` is live.
#[derive(Clone, Default)]
pub struct CapabilitySearchIndex {
    cache: Arc<Mutex<Option<CachedCapabilityVecState>>>,
}

impl CapabilitySearchIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn invalidate(&self) {
        if let Ok(mut guard) = self.cache.lock() {
            *guard = None;
        }
    }

    /// Search installed plugins, global skills, and blueprints without dumping full registries.
    pub async fn search(
        &self,
        registry: &CapabilityRegistry,
        embedder: Option<&MemoryEmbedder>,
        req: &CapabilitySearchRequest,
    ) -> Result<CapabilitySearchReport, DomainError> {
        let limit = req.limit.clamp(1, 20);
        let query = req.query.trim();
        let cat_filter = req
            .category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);

        let entries = collect_entries(registry, &req.disabled_plugins)?;
        let total_indexed = entries.len();
        if entries.is_empty() {
            return Ok(CapabilitySearchReport {
                query: query.to_owned(),
                retrieval_mode: "lexical_only".to_owned(),
                total_indexed: 0,
                hits: Vec::new(),
            });
        }

        let filtered: Vec<&CapabilityEntry> = entries
            .iter()
            .filter(|e| {
                let kind_ok = match req.kind {
                    CapabilitySearchKind::All => true,
                    CapabilitySearchKind::Plugin => e.kind == "plugin",
                    CapabilitySearchKind::Skill => e.kind == "global_skill",
                    CapabilitySearchKind::Blueprint => e.kind == "blueprint",
                };
                if !kind_ok {
                    return false;
                }
                if let Some(ref cf) = cat_filter {
                    if e.category.to_ascii_lowercase() != *cf {
                        return false;
                    }
                }
                true
            })
            .collect();

        if filtered.is_empty() {
            return Ok(CapabilitySearchReport {
                query: query.to_owned(),
                retrieval_mode: "lexical_only".to_owned(),
                total_indexed,
                hits: Vec::new(),
            });
        }

        // Empty query with category/kind filter: return top matching summaries cleanly.
        if query.is_empty() {
            let hits = filtered
                .into_iter()
                .take(limit)
                .map(|e| CapabilitySearchHit {
                    kind: e.kind.to_owned(),
                    id: e.id.clone(),
                    name: e.name.clone(),
                    category: e.category.clone(),
                    tags: e.tags.clone(),
                    description: e.description.clone(),
                    skill_count: e.skill_count,
                    score: 1.0,
                    match_reason: "filter_match".to_owned(),
                })
                .collect();
            return Ok(CapabilitySearchReport {
                query: String::new(),
                retrieval_mode: "lexical_only".to_owned(),
                total_indexed,
                hits,
            });
        }

        // Signal 1: Weighted CJK+ASCII lexical scoring across id/name/tags/category/description.
        let query_lower = query.to_lowercase();
        let query_terms = extract_query_terms(query);

        let mut lex_scores: HashMap<&str, (f32, f32, bool)> = HashMap::new();
        let mut lex_ranked: Vec<(&str, f32)> = Vec::new();
        for e in &filtered {
            let (raw_lex, cov, exact_id) = score_entry_lexical(e, &query_lower, &query_terms);
            if raw_lex > 0.0 || exact_id {
                lex_scores.insert(e.key.as_str(), (raw_lex, cov, exact_id));
                lex_ranked.push((e.key.as_str(), raw_lex));
            }
        }
        lex_ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        let lex_rank_map: HashMap<&str, usize> = lex_ranked
            .iter()
            .enumerate()
            .map(|(idx, (k, _))| (*k, idx + 1))
            .collect();

        // Signal 2: Optional cached semantic vector search via `MemoryEmbedder` + `VectorSlab`.
        let mut vec_sims: HashMap<String, f32> = HashMap::new();
        let mut vec_rank_map: HashMap<String, usize> = HashMap::new();
        let mut used_vec = false;

        if let Some(emb) = embedder.filter(|e| e.is_enabled()) {
            if let Some(qvec) = emb
                .embed_query_with_timeout(query, Duration::from_millis(800))
                .await
            {
                if !qvec.is_empty() {
                    self.sync_embed_cache(emb, &entries, qvec.len()).await;
                    let allowed_keys: HashSet<&str> =
                        filtered.iter().map(|e| e.key.as_str()).collect();
                    let guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(state) = guard.as_ref() {
                        if state.model_key == emb.model_key() && state.dim == qvec.len() {
                            let oversample = (limit * 6).clamp(24, 96);
                            let coarse = state.slab.search_filtered(
                                &qvec,
                                oversample,
                                0.25,
                                |key| allowed_keys.contains(key.as_str()),
                            );
                            let mut exact_list: Vec<(String, f32)> = coarse
                                .into_iter()
                                .filter_map(|(k, approx)| {
                                    let sim = state
                                        .exact_vecs
                                        .get(&k)
                                        .map(|v| dot_f32_unrolled(&qvec, v))
                                        .unwrap_or(approx);
                                    Some((k, sim))
                                })
                                .collect();
                            exact_list.sort_by(|a, b| b.1.total_cmp(&a.1));
                            for (idx, (k, sim)) in exact_list.into_iter().enumerate() {
                                vec_rank_map.insert(k.clone(), idx + 1);
                                vec_sims.insert(k, sim);
                            }
                            used_vec = true;
                        }
                    }
                }
            }
        }

        // Fuse signals with calibrated abstention gate.
        let vec_min_cos: f32 = 0.42;
        let mut scored: Vec<(f32, CapabilitySearchHit)> = Vec::new();

        for e in filtered {
            let (raw_lex, cov, exact_id) = lex_scores
                .get(e.key.as_str())
                .copied()
                .unwrap_or((0.0, 0.0, false));
            let lex_r = lex_rank_map.get(e.key.as_str()).copied();
            let vec_sim = vec_sims.get(&e.key).copied().unwrap_or(0.0);
            let vec_r = vec_rank_map.get(&e.key).copied();

            // Evidence-calibrated abstention guard (prevents recommending unrelated plugins!).
            let strong_vec = used_vec && vec_sim >= vec_min_cos;
            let strong_lex = exact_id
                || cov >= 0.45
                || (query_terms.len() <= 2 && raw_lex >= 2.0);
            let passes = if used_vec {
                strong_vec || exact_id || (cov >= 0.45 && vec_sim >= 0.30)
            } else {
                strong_lex || (cov >= 0.30 && raw_lex >= 1.5)
            };
            if !passes {
                continue;
            }

            let lex_component = if exact_id {
                0.08 + raw_lex.min(6.0) * 0.005
            } else if let Some(r) = lex_r {
                let weight = if used_vec {
                    0.55 * cov.max(0.15)
                } else {
                    1.0 * cov.max(0.20)
                };
                weight / (25.0 + r as f32) + cov * 0.025 + raw_lex.min(8.0) * 0.002
            } else {
                0.0
            };

            let vec_component = if strong_vec {
                let rrf_v = vec_r.map(|r| 1.25 / (25.0 + r as f32)).unwrap_or(0.0);
                rrf_v + vec_sim * 0.14
            } else if used_vec && vec_sim > 0.0 {
                vec_sim * 0.03
            } else {
                0.0
            };

            let total = lex_component + vec_component;
            if total < 0.015 {
                continue;
            }

            let reason = match (exact_id, lex_r.is_some() && cov >= 0.25, strong_vec) {
                (true, _, true) => format!("exact+semantic(cos={vec_sim:.2})"),
                (true, _, false) => "exact_id".to_owned(),
                (false, true, true) => format!("hybrid(cov={cov:.2},cos={vec_sim:.2})"),
                (false, false, true) => format!("semantic(cos={vec_sim:.2})"),
                (false, true, false) => format!("lexical(cov={cov:.2})"),
                _ => "match".to_owned(),
            };

            scored.push((
                total,
                CapabilitySearchHit {
                    kind: e.kind.to_owned(),
                    id: e.id.clone(),
                    name: e.name.clone(),
                    category: e.category.clone(),
                    tags: e.tags.clone(),
                    description: e.description.clone(),
                    skill_count: e.skill_count,
                    score: (total * 10_000.0).round() / 10_000.0,
                    match_reason: reason,
                },
            ));
        }

        scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
        scored.truncate(limit);

        Ok(CapabilitySearchReport {
            query: query.to_owned(),
            retrieval_mode: if used_vec {
                "hybrid_vec_lexical".to_owned()
            } else {
                "lexical_only".to_owned()
            },
            total_indexed,
            hits: scored.into_iter().map(|(_, h)| h).collect(),
        })
    }

    async fn sync_embed_cache(
        &self,
        embedder: &MemoryEmbedder,
        entries: &[CapabilityEntry],
        target_dim: usize,
    ) {
        let model_key = embedder.model_key().to_owned();
        let live_keys: HashSet<&str> = entries.iter().map(|e| e.key.as_str()).collect();

        // Determine which entries are missing or changed under short lock.
        let missing: Vec<(String, String, String)> = {
            let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            let reset = guard
                .as_ref()
                .is_none_or(|s| s.model_key != model_key || s.dim != target_dim);
            if reset {
                *guard = Some(CachedCapabilityVecState {
                    model_key: model_key.clone(),
                    dim: target_dim,
                    fingerprints: HashMap::new(),
                    exact_vecs: HashMap::new(),
                    slab: VectorSlab::with_capacity(target_dim, entries.len()),
                });
            }
            let state = guard.as_mut().expect("state initialized");
            // Prune removed capabilities
            let stale_keys: Vec<String> = state
                .fingerprints
                .keys()
                .filter(|k| !live_keys.contains(k.as_str()))
                .cloned()
                .collect();
            for sk in stale_keys {
                state.fingerprints.remove(&sk);
                state.exact_vecs.remove(&sk);
                state.slab.remove(&sk);
            }
            entries
                .iter()
                .filter(|e| state.fingerprints.get(&e.key) != Some(&e.fingerprint))
                .map(|e| (e.key.clone(), e.fingerprint.clone(), e.embed_text.clone()))
                .collect()
        };

        if missing.is_empty() {
            return;
        }

        // Batch-embed missing/changed entries outside the mutex lock (16 per batch).
        let mut computed: Vec<(String, String, Vec<f32>)> = Vec::with_capacity(missing.len());
        for chunk in missing.chunks(16) {
            let texts: Vec<String> = chunk.iter().map(|(_, _, t)| t.clone()).collect();
            if let Some(vecs) = embedder
                .embed_batch_with_timeout(&texts, Duration::from_secs(6))
                .await
            {
                if vecs.len() == chunk.len() {
                    for ((key, fp, _), v) in chunk.iter().zip(vecs.into_iter()) {
                        if v.len() == target_dim {
                            computed.push((key.clone(), fp.clone(), v));
                        }
                    }
                    continue;
                }
            }
            // Partial fallback: embed individually if batch fails
            for (key, fp, text) in chunk {
                if let Some(v) = embedder
                    .embed_text_with_timeout(text, Duration::from_secs(3))
                    .await
                {
                    if v.len() == target_dim {
                        computed.push((key.clone(), fp.clone(), v));
                    }
                }
            }
        }

        if computed.is_empty() {
            return;
        }
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.as_mut() {
            if state.model_key == model_key && state.dim == target_dim {
                for (key, fp, vec) in computed {
                    state.slab.upsert_f32(key.clone(), key.clone(), &vec);
                    state.fingerprints.insert(key.clone(), fp);
                    state.exact_vecs.insert(key, vec);
                }
            }
        }
    }
}

fn collect_entries(
    registry: &CapabilityRegistry,
    disabled_plugins: &HashSet<String>,
) -> Result<Vec<CapabilityEntry>, DomainError> {
    let is_disabled = |id: &str| {
        disabled_plugins.contains(id) || disabled_plugins.contains(&id.to_ascii_lowercase())
    };
    let mut out = Vec::new();

    for p in registry.list_plugins()? {
        if is_disabled(&p.id) {
            continue;
        }
        let embed_text = format!(
            "plugin {} | {} | category: {} | tags: {} | {}",
            p.id,
            p.name,
            p.category,
            p.tags.join(", "),
            p.description
        );
        let fp = sha256_short(&embed_text);
        out.push(CapabilityEntry {
            key: format!("plugin:{}", p.id),
            kind: "plugin",
            id: p.id,
            name: p.name,
            category: p.category,
            tags: p.tags,
            description: p.description,
            skill_count: Some(p.skill_count),
            embed_text,
            fingerprint: fp,
        });
    }

    for s in registry.list_global_skills()? {
        if is_disabled(&s.id) {
            continue;
        }
        let cat = super::infer_capability_category(&s.id, &s.name, &s.description);
        let embed_text = format!(
            "skill {} | {} | category: {} | tools: {} | {}",
            s.id,
            s.name,
            cat,
            s.tools.join(", "),
            s.description
        );
        let fp = sha256_short(&embed_text);
        out.push(CapabilityEntry {
            key: format!("skill:{}", s.id),
            kind: "global_skill",
            id: s.id,
            name: s.name,
            category: cat,
            tags: s.tools,
            description: s.description,
            skill_count: None,
            embed_text,
            fingerprint: fp,
        });
    }

    for bp in registry.list_blueprints()? {
        let cat = if bp.category.trim().is_empty() {
            super::infer_capability_category(&bp.id, &bp.name, &bp.description)
        } else {
            bp.category.clone()
        };
        let embed_text = format!(
            "blueprint {} | {} | category: {} | plugins: {} | {}",
            bp.id,
            bp.name,
            cat,
            bp.plugins.join(", "),
            bp.description
        );
        let fp = sha256_short(&embed_text);
        out.push(CapabilityEntry {
            key: format!("blueprint:{}", bp.id),
            kind: "blueprint",
            id: bp.id,
            name: bp.name,
            category: cat,
            tags: bp.plugins,
            description: bp.description,
            skill_count: None,
            embed_text,
            fingerprint: fp,
        });
    }

    Ok(out)
}

fn sha256_short(text: &str) -> String {
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    let digest = h.finalize();
    let mut out = String::with_capacity(32);
    for b in &digest[..16] {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn extract_query_terms(query: &str) -> Vec<String> {
    const ASCII_STOPS: &[&str] = &[
        "a", "an", "the", "is", "are", "to", "of", "in", "on", "at", "for", "by", "or", "and",
        "with", "from", "that", "this", "it", "how", "does", "do", "can", "should", "what", "when",
        "where", "which", "who", "why", "we", "you", "my", "our", "me", "help", "use", "plugin",
        "skill",
    ];
    const CJK_STOPS: &[&str] = &[
        "什么", "怎么", "怎样", "如何", "可以", "是否", "需要", "应该", "哪些", "帮我", "帮忙",
        "一下", "一个", "我们", "插件", "技能", "工具", "使用", "进行", "处理",
    ];
    let lower = query.to_lowercase();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for tok in tokenize_for_fts(&lower).split_whitespace() {
        if tok.chars().count() < 2 {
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
        if out.len() >= 18 {
            break;
        }
    }
    out
}

fn score_entry_lexical(
    e: &CapabilityEntry,
    query_lower: &str,
    query_terms: &[String],
) -> (f32, f32, bool) {
    let id_low = e.id.to_ascii_lowercase();
    let name_low = e.name.to_lowercase();
    let cat_low = e.category.to_ascii_lowercase();
    let tags_low = e.tags.join(" ").to_lowercase();
    let desc_low = e.description.to_lowercase();

    let exact_id = query_lower == id_low
        || query_lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
            .any(|tok| tok == id_low);

    if query_terms.is_empty() {
        return (if exact_id { 5.0 } else { 0.0 }, if exact_id { 1.0 } else { 0.0 }, exact_id);
    }

    let mut weighted = if exact_id { 4.0 } else { 0.0 };
    let mut matched_terms = 0usize;

    for term in query_terms {
        let mut hit = false;
        if id_low.contains(term.as_str()) {
            weighted += 3.0;
            hit = true;
        }
        if name_low.contains(term.as_str()) {
            weighted += 2.4;
            hit = true;
        }
        if tags_low.contains(term.as_str()) {
            weighted += 2.0;
            hit = true;
        }
        if cat_low == *term {
            weighted += 1.4;
            hit = true;
        }
        if desc_low.contains(term.as_str()) {
            weighted += 1.2;
            hit = true;
        }
        if hit {
            matched_terms += 1;
        }
    }

    let cov = (matched_terms as f32) / (query_terms.len() as f32);
    (weighted, cov, exact_id)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Instant;

    use super::*;

    fn real_plugins_root() -> Option<PathBuf> {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()?
            .join("astmora-plugins");
        p.join("plugins").is_dir().then_some(p)
    }

    #[tokio::test]
    async fn offline_lexical_search_against_real_42_plugins_and_disabled_exclusion() {
        let Some(root) = real_plugins_root() else {
            return;
        };
        let registry = CapabilityRegistry::new(&root);
        let index = CapabilitySearchIndex::new();

        let all_plugins = registry.list_plugins().unwrap();
        let full_list_bytes = serde_json::to_string(&all_plugins).unwrap().len();
        assert!(all_plugins.len() >= 30, "expected real astmora-plugins repo");

        let cases: &[(&str, &[&str])] = &[
            ("SRT 字幕 打轴", &["subtitle-sync"]),
            ("phone-autopilot android 手机", &["phone-autopilot"]),
            ("zentao 禅道", &["zentao"]),
            ("ffmpeg 视频 剪辑", &["ffmpeg-assemble"]),
            ("diff-auditor 代码审查", &["diff-auditor"]),
            ("postmortem 事故复盘", &["postmortem-writer"]),
            ("python bug 修复", &["python-bugfixer", "fix-bug"]),
            ("ui 原型设计", &["ui-prototype", "ui-craft"]),
        ];

        let mut r1 = 0usize;
        let mut r3 = 0usize;
        let mut search_bytes_sum = 0usize;
        let t0 = Instant::now();
        for (q, expected) in cases {
            let rep = index
                .search(
                    &registry,
                    None,
                    &CapabilitySearchRequest {
                        query: (*q).to_owned(),
                        kind: CapabilitySearchKind::Plugin,
                        limit: 5,
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            search_bytes_sum += serde_json::to_string(&rep.hits).unwrap().len();
            let pos = rep
                .hits
                .iter()
                .position(|h| expected.contains(&h.id.as_str()));
            if pos == Some(0) {
                r1 += 1;
            }
            if pos.is_some_and(|p| p < 3) {
                r3 += 1;
            }
        }
        let avg_ms = t0.elapsed().as_secs_f64() * 1000.0 / (cases.len() as f64);
        let avg_search_bytes = search_bytes_sum / cases.len();

        // Disabled plugin must never surface in search results.
        let mut disabled = HashSet::new();
        disabled.insert("zentao".to_owned());
        let rep_disabled = index
            .search(
                &registry,
                None,
                &CapabilitySearchRequest {
                    query: "zentao".to_owned(),
                    kind: CapabilitySearchKind::Plugin,
                    disabled_plugins: disabled,
                    limit: 5,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(rep_disabled.hits.iter().all(|h| h.id != "zentao"));

        // Category filter isolates cleanly.
        let rep_media = index
            .search(
                &registry,
                None,
                &CapabilitySearchRequest {
                    query: String::new(),
                    kind: CapabilitySearchKind::Plugin,
                    category: Some("media".to_owned()),
                    limit: 10,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(!rep_media.hits.is_empty());
        assert!(rep_media.hits.iter().all(|h| h.category == "media"));

        // Abstention check offline
        let mut fps = 0usize;
        for aq in [
            "法式可颂黄油起酥发酵湿度",
            "火星探测器降落伞开伞海拔",
            "宋代青瓷窑变釉料还原反应",
        ] {
            let rep = index
                .search(
                    &registry,
                    None,
                    &CapabilitySearchRequest {
                        query: aq.to_owned(),
                        kind: CapabilitySearchKind::Plugin,
                        limit: 3,
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            if !rep.hits.is_empty() {
                fps += 1;
            }
        }

        println!(
            "CAP_SEARCH_OFFLINE: plugins={} full_list_bytes={} avg_top5_bytes={} bytes_saved_pct={:.1}% r1={}/{} r3={}/{} fp={} avg_ms={:.2}",
            all_plugins.len(),
            full_list_bytes,
            avg_search_bytes,
            (1.0 - (avg_search_bytes as f64 / full_list_bytes as f64)) * 100.0,
            r1,
            cases.len(),
            r3,
            cases.len(),
            fps,
            avg_ms,
        );

        assert_eq!(r3, cases.len(), "offline lexical Recall@3 must be 100%");
        assert!(r1 >= cases.len() - 1, "offline lexical Recall@1 too low: {r1}");
        assert_eq!(fps, 0, "offline unrelated queries must abstain cleanly");
    }

    #[tokio::test]
    #[ignore]
    async fn live_qwen3_hybrid_search_against_real_42_plugins() {
        let root = real_plugins_root().expect("astmora-plugins directory must exist");
        let endpoint = std::env::var("ASTMORA_EMBED_ENDPOINT")
            .unwrap_or_else(|_| "http://192.168.31.104:11435/v1".to_owned());
        let model = std::env::var("ASTMORA_EMBED_MODEL")
            .unwrap_or_else(|_| "qwen3-embedding-4b".to_owned());
        let embedder = MemoryEmbedder::new(endpoint, model, None);
        let registry = CapabilityRegistry::new(&root);
        let index = CapabilitySearchIndex::new();

        // Hard natural-language paraphrase & cross-lingual task queries against real 42 plugins!
        let cases: &[(&str, &[&str])] = &[
            ("帮我给配音视频对齐字幕时间轴导出SRT", &["subtitle-sync"]),
            ("control an Android smartphone inside an isolated virtual display", &["phone-autopilot"]),
            ("线上服务突然告警，帮我做故障根因排查", &["incident-diagnostician"]),
            ("整理这次生产事故的复盘报告和改进项", &["postmortem-writer"]),
            ("去公司缺陷管理系统查一下指派给我的禅道工单", &["zentao"]),
            ("把几段素材和背景音乐合成剪辑成一个完整成片", &["ffmpeg-assemble", "bgm-music"]),
            ("deeply research and compare multiple technical solutions on the web", &["web-search-deep", "brief-compare"]),
            ("review this pull request code diff for regressions and risks", &["diff-auditor"]),
            ("设计一个可点击预览的界面交互原型", &["ui-prototype", "ui-craft"]),
            ("把扫描件和文档里的关键表格字段抽取出来", &["doc-extract", "office-toolkit"]),
            ("排查并修复一个 Python 仓库里的测试报错", &["python-bugfixer", "fix-bug"]),
            ("对 Web 应用做一轮端到端页面功能和交互验收测试", &["webapp-qa", "visual-qa"]),
        ];

        // Cold first query populates the 42-plugin VectorSlab cache once!
        let t_cold = Instant::now();
        let first = index
            .search(
                &registry,
                Some(&embedder),
                &CapabilitySearchRequest {
                    query: cases[0].0.to_owned(),
                    kind: CapabilitySearchKind::Plugin,
                    limit: 5,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let cold_ms = t_cold.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(first.retrieval_mode, "hybrid_vec_lexical");

        let mut r1 = 0usize;
        let mut r3 = 0usize;
        let mut rr = 0.0_f64;
        let mut misses = Vec::new();
        let mut warm_lat = Vec::new();

        for (q, expected) in cases {
            let t0 = Instant::now();
            let rep = index
                .search(
                    &registry,
                    Some(&embedder),
                    &CapabilitySearchRequest {
                        query: (*q).to_owned(),
                        kind: CapabilitySearchKind::Plugin,
                        limit: 5,
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            warm_lat.push(t0.elapsed().as_secs_f64() * 1000.0);
            let pos = rep
                .hits
                .iter()
                .position(|h| expected.contains(&h.id.as_str()));
            if let Some(p) = pos {
                if p == 0 {
                    r1 += 1;
                }
                if p < 3 {
                    r3 += 1;
                }
                rr += 1.0 / ((p + 1) as f64);
            }
            if pos != Some(0) {
                let top3: Vec<String> = rep
                    .hits
                    .iter()
                    .take(3)
                    .map(|h| format!("{}({:.3},{})", h.id, h.score, h.match_reason))
                    .collect();
                misses.push(format!("q='{q}' expected={expected:?} rank={pos:?} top3={top3:?}"));
            }
        }

        let abstentions = [
            "烤法式可颂面团黄油折叠温度与发酵湿度",
            "火星探测器着陆降落伞开伞海拔是多少",
            "宋代青瓷窑变釉料中的铁元素氧化还原反应",
            "NBA 工资帽奢侈税第二土豪线的交易冻结条款",
            "量子纠错表面码的物理比特阈值是多少",
        ];
        let mut fps = 0usize;
        let mut fp_details = Vec::new();
        for aq in abstentions {
            let rep = index
                .search(
                    &registry,
                    Some(&embedder),
                    &CapabilitySearchRequest {
                        query: aq.to_owned(),
                        kind: CapabilitySearchKind::Plugin,
                        limit: 3,
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            if !rep.hits.is_empty() {
                fps += 1;
                fp_details.push(format!(
                    "q='{aq}' -> {}({:.3},{})",
                    rep.hits[0].id, rep.hits[0].score, rep.hits[0].match_reason
                ));
            }
        }

        warm_lat.sort_by(|a, b| a.total_cmp(b));
        let p50 = warm_lat[warm_lat.len() / 2];
        println!(
            "CAP_SEARCH_LIVE: indexed={} cold_ms={:.1} warm_p50_ms={:.1} r1={}/{} ({:.3}) r3={}/{} ({:.3}) mrr={:.3} fp={}/{} misses={:?} fps={:?}",
            first.total_indexed,
            cold_ms,
            p50,
            r1,
            cases.len(),
            r1 as f64 / cases.len() as f64,
            r3,
            cases.len(),
            r3 as f64 / cases.len() as f64,
            rr / cases.len() as f64,
            fps,
            abstentions.len(),
            misses,
            fp_details,
        );

        assert_eq!(r3, cases.len(), "live Recall@3 must be 100%: {misses:?}");
        assert!(r1 as f64 / cases.len() as f64 >= 0.90, "live Recall@1 >= 90%: {misses:?}");
        assert_eq!(fps, 0, "live abstention FP must be 0: {fp_details:?}");
    }
}
