use std::collections::{BTreeMap, HashMap, HashSet};

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{
    kb_ingest::extract_entities_from_text,
    schema::{EntityNode, KbDocument, LoopConflict, MemoryItem},
    store::MindStore,
};

/// Unified node in the WikiLink Mind Graph across all 4 cognitive layers:
/// `core` (pinned memories) | `memory` | `entity` | `distilled_kb` | `imported_kb`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MindGraphNode {
    pub id: String,
    pub layer: String,
    pub label: String,
    pub subtitle: String,
    pub scope: String,
    pub origin_or_authority: String,
    pub community_id: usize,
    pub degree: usize,
    pub is_god_node: bool,
    pub is_orphan: bool,
    pub status: String,
    pub pinned: bool,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MindGraphEdge {
    pub id: String,
    pub source: String,
    pub target: String,
    /// `entity_link` | `co_occurs` | `lineage` | `supersedes` | `conflict`
    pub kind: String,
    /// `EXTRACTED` | `INFERRED` | `AMBIGUOUS`
    pub confidence_tag: String,
    pub label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommunitySummary {
    pub community_id: usize,
    pub label: String,
    pub size: usize,
    pub memory_count: usize,
    pub kb_count: usize,
    pub entity_count: usize,
    pub top_nodes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SurprisingBridge {
    pub edge_id: String,
    pub source_id: String,
    pub source_label: String,
    pub source_community: usize,
    pub target_id: String,
    pub target_label: String,
    pub target_community: usize,
    pub relation: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MindGraphOverview {
    pub nodes: Vec<MindGraphNode>,
    pub edges: Vec<MindGraphEdge>,
    pub communities: Vec<CommunitySummary>,
    pub god_nodes: Vec<MindGraphNode>,
    pub surprising_bridges: Vec<SurprisingBridge>,
    pub orphan_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OrganizeSuggestion {
    pub id: String,
    /// `promote_cluster` | `resolve_conflict` | `review_doc` | `fill_gap` | `extract_pending`
    pub kind: String,
    pub priority: String,
    pub title: String,
    pub description: String,
    pub payload: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BacklinkRef {
    pub node_id: String,
    pub layer: String,
    pub label: String,
    pub relation: String,
    pub snippet: String,
    pub confidence_tag: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OutgoingLinkRef {
    pub target_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_doc_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_title: Option<String>,
    pub exists: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UnlinkedMentionRef {
    pub source_doc_id: String,
    pub source_title: String,
    pub matched_text: String,
    pub snippet: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeBacklinksReport {
    pub node_id: String,
    pub node_type: String,
    pub depth: usize,
    pub entities: Vec<String>,
    pub outgoing_links: Vec<OutgoingLinkRef>,
    pub linked_mentions: Vec<BacklinkRef>,
    pub unlinked_mentions: Vec<UnlinkedMentionRef>,
    pub lineage_sources: Vec<BacklinkRef>,
    pub lineage_derived: Vec<BacklinkRef>,
    pub conflicts: Vec<LoopConflict>,
    pub local_nodes: Vec<MindGraphNode>,
    pub local_edges: Vec<MindGraphEdge>,
}

/// Normalize a note title / filename stem / `[[wikilink]]` target so `[[KV Cache Policy]]`
/// resolves seamlessly to `kv-cache-policy.md` or `KV Cache Policy`.
pub fn normalize_note_key(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    for ext in [".md", ".markdown", ".txt"] {
        if let Some(stripped) = s.strip_suffix(ext) {
            s = stripped.to_owned();
            break;
        }
    }
    s.chars()
        .map(|c| if c == '-' || c == '_' { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Extract ordered unique `[[Target]]` / `[[Target|Alias]]` targets from Markdown text.
pub fn extract_wikilinks(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut cur = text;
    while let Some(s) = cur.find("[[") {
        let after = &cur[s + 2..];
        let Some(e) = after.find("]]") else {
            break;
        };
        let raw_target = after[..e].split('|').next().unwrap_or("").trim();
        let target = raw_target.split('#').next().unwrap_or("").trim();
        if !target.is_empty() && !target.contains('\n') && target.chars().count() <= 80 {
            let key = normalize_note_key(target);
            if !key.is_empty() && seen.insert(key) {
                out.push(target.to_owned());
            }
        }
        cur = &after[e + 2..];
    }
    out
}

fn first_h1_heading(raw: &str) -> Option<String> {
    for line in raw.lines().take(12) {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("# ") {
            let clean = rest.trim().trim_end_matches('#').trim();
            if !clean.is_empty() {
                return Some(clean.to_owned());
            }
        }
    }
    None
}

/// 100% UTF-8 safe case-insensitive substring span finder returning valid byte offsets `(start, end)` in `haystack`.
fn find_case_insensitive_byte_span(haystack: &str, needle: &str) -> Option<(usize, usize)> {
    let needle_chars: Vec<char> = needle.chars().flat_map(|c| c.to_lowercase()).collect();
    if needle_chars.is_empty() {
        return None;
    }
    let hay_indexed: Vec<(usize, char)> = haystack.char_indices().collect();
    if hay_indexed.len() < needle_chars.len() {
        return None;
    }
    for i in 0..=hay_indexed.len() - needle_chars.len() {
        let mut matched = true;
        for j in 0..needle_chars.len() {
            let mut lc = hay_indexed[i + j].1.to_lowercase();
            if lc.next() != Some(needle_chars[j]) || lc.next().is_some() {
                matched = false;
                break;
            }
        }
        if matched {
            let start = hay_indexed[i].0;
            let end_idx = i + needle_chars.len();
            let end = if end_idx < hay_indexed.len() {
                hay_indexed[end_idx].0
            } else {
                haystack.len()
            };
            return Some((start, end));
        }
    }
    None
}

fn find_case_insensitive_byte_pos(haystack: &str, needle: &str) -> Option<usize> {
    find_case_insensitive_byte_span(haystack, needle).map(|(s, _)| s)
}

impl MindStore {
    /// Build the 4-layer unified Mind Graph with 0-Token Label Propagation community detection,
    /// God Nodes (hub centrality), Surprising Cross-Community Bridges, and orphan detection.
    pub fn graph_overview(
        &self,
        scope_filter: Option<&str>,
        include_historical: bool,
        limit_per_layer: usize,
    ) -> Result<MindGraphOverview, String> {
        let core_records = self
            .core_memory()
            .and_then(|cm| {
                cm.list_records(scope_filter, include_historical, limit_per_layer.clamp(10, 200))
                    .ok()
            })
            .unwrap_or_default();
        self.graph_overview_with_core(
            scope_filter,
            include_historical,
            limit_per_layer,
            &core_records,
            &[],
        )
    }

    /// Build the unified Mind Graph combining legacy `mem_items` (if any), active/historical
    /// Core `MemoryRecord` entries, Experience Cards, Knowledge Base Docs, Entities, and Media.
    pub fn graph_overview_with_core(
        &self,
        scope_filter: Option<&str>,
        include_historical: bool,
        limit_per_layer: usize,
        core_records: &[astmora_core::memory::MemoryRecord],
        experience_cards: &[super::experiences::ExperienceCard],
    ) -> Result<MindGraphOverview, String> {
        let cap = limit_per_layer.clamp(10, 200);
        let memories = self.list_memories(scope_filter, include_historical, cap)?;
        let docs = self.list_documents(None, include_historical)?;
        let conflicts = self.list_conflicts(None)?;

        let mut nodes_map: BTreeMap<String, MindGraphNode> = BTreeMap::new();
        let mut edges: Vec<MindGraphEdge> = Vec::new();
        let mut seen_edges: HashSet<String> = HashSet::new();

        // 1. Add memory nodes (`core` if pinned & active, otherwise `memory`)
        for m in &memories {
            let layer = if m.pinned && m.valid_to.is_none() {
                "core"
            } else {
                "memory"
            };
            let status = if m.valid_to.is_some() {
                "superseded"
            } else if m.folded_into_doc.is_some() {
                "folded"
            } else {
                "active"
            };
            nodes_map.insert(
                m.id.clone(),
                MindGraphNode {
                    id: m.id.clone(),
                    layer: layer.to_owned(),
                    label: short_label(&m.l0_summary, 36),
                    subtitle: format!("{} · {} · 权威 {}", m.scope, m.origin, m.authority),
                    scope: m.scope.clone(),
                    origin_or_authority: m.origin.clone(),
                    community_id: 0,
                    degree: 0,
                    is_god_node: false,
                    is_orphan: false,
                    status: status.to_owned(),
                    pinned: m.pinned,
                    updated_at: m.updated_at.clone(),
                },
            );
            if let Some(ref next_id) = m.superseded_by {
                let eid = format!("sup:{}:{}", m.id, next_id);
                if seen_edges.insert(eid.clone()) {
                    edges.push(MindGraphEdge {
                        id: eid,
                        source: m.id.clone(),
                        target: next_id.clone(),
                        kind: "supersedes".to_owned(),
                        confidence_tag: "EXTRACTED".to_owned(),
                        label: "superseded_by".to_owned(),
                    });
                }
            }
            if let Some(ref doc_id) = m.folded_into_doc {
                let eid = format!("fold:{}:{}", m.id, doc_id);
                if seen_edges.insert(eid.clone()) {
                    edges.push(MindGraphEdge {
                        id: eid,
                        source: m.id.clone(),
                        target: doc_id.clone(),
                        kind: "lineage".to_owned(),
                        confidence_tag: "EXTRACTED".to_owned(),
                        label: "沉淀折叠".to_owned(),
                    });
                }
            }
        }

        // 1b. Add real Core `MemoryRecord` nodes (from astmora-core SQLite + Markdown Vault SSOT)
        for rec in core_records.iter().take(cap) {
            let layer = if rec.pinned && rec.status == "active" {
                "core"
            } else {
                "memory"
            };
            nodes_map
                .entry(rec.id.clone())
                .or_insert_with(|| MindGraphNode {
                    id: rec.id.clone(),
                    layer: layer.to_owned(),
                    label: short_label(&rec.content, 36),
                    subtitle: format!("{} · {} · {}", rec.scope, rec.kind, rec.tier),
                    scope: rec.scope.clone(),
                    origin_or_authority: rec.origin.clone(),
                    community_id: 0,
                    degree: 0,
                    is_god_node: false,
                    is_orphan: false,
                    status: rec.status.clone(),
                    pinned: rec.pinned,
                    updated_at: rec.updated_at.to_rfc3339(),
                });
            if let Some(ref next_id) = rec.superseded_by {
                let eid = format!("csup:{}:{}", rec.id, next_id);
                if seen_edges.insert(eid.clone()) {
                    edges.push(MindGraphEdge {
                        id: eid,
                        source: rec.id.clone(),
                        target: next_id.clone(),
                        kind: "supersedes".to_owned(),
                        confidence_tag: "EXTRACTED".to_owned(),
                        label: "superseded_by".to_owned(),
                    });
                }
            }
        }

        // 1c. Add Experience Card nodes directly on `"experience"` layer
        for card in experience_cards.iter().take(cap) {
            if !include_historical && (card.status == "deprecated" || card.status == "archived") {
                continue;
            }
            let scope = card
                .projects
                .first()
                .map(|p| format!("domain:{p}"))
                .unwrap_or_else(|| "user".to_owned());
            nodes_map
                .entry(card.id.clone())
                .or_insert_with(|| MindGraphNode {
                    id: card.id.clone(),
                    layer: "experience".to_owned(),
                    label: short_label(&card.title, 36),
                    subtitle: format!(
                        "{} · {} · {}",
                        card.kind,
                        card.status,
                        if card.projects.is_empty() {
                            "通用".to_owned()
                        } else {
                            card.projects.join(",")
                        }
                    ),
                    scope,
                    origin_or_authority: card.kind.clone(),
                    community_id: 0,
                    degree: 0,
                    is_god_node: false,
                    is_orphan: false,
                    status: card.status.clone(),
                    pinned: card.load == "always",
                    updated_at: card.updated_at.clone(),
                });
        }

        // 2. Add KB document nodes (`distilled_kb` | `imported_kb`)
        for d in docs.iter().take(cap) {
            if !experience_cards.is_empty()
                && d.collection_id == super::experiences::EXPERIENCES_COLLECTION_ID
            {
                continue;
            }
            let layer = if d.authority == "distilled" {
                "distilled_kb"
            } else {
                "imported_kb"
            };
            nodes_map.insert(
                d.id.clone(),
                MindGraphNode {
                    id: d.id.clone(),
                    layer: layer.to_owned(),
                    label: short_label(&d.title, 36),
                    subtitle: format!("{} · v{} · {}", d.collection_id, d.version, d.authority),
                    scope: "user".to_owned(),
                    origin_or_authority: d.authority.clone(),
                    community_id: 0,
                    degree: 0,
                    is_god_node: false,
                    is_orphan: false,
                    status: d.status.clone(),
                    pinned: false,
                    updated_at: d.updated_at.clone(),
                },
            );
            if let Some(ref next_doc) = d.superseded_by {
                let eid = format!("dsup:{}:{}", d.id, next_doc);
                if seen_edges.insert(eid.clone()) {
                    edges.push(MindGraphEdge {
                        id: eid,
                        source: d.id.clone(),
                        target: next_doc.clone(),
                        kind: "supersedes".to_owned(),
                        confidence_tag: "EXTRACTED".to_owned(),
                        label: "新版替代".to_owned(),
                    });
                }
            }
            for src_mem in &d.derived_from {
                let eid = format!("lin:{}:{}", src_mem, d.id);
                if seen_edges.insert(eid.clone()) {
                    edges.push(MindGraphEdge {
                        id: eid,
                        source: src_mem.clone(),
                        target: d.id.clone(),
                        kind: "lineage".to_owned(),
                        confidence_tag: "EXTRACTED".to_owned(),
                        label: "血缘沉淀".to_owned(),
                    });
                }
            }
        }

        // 3. Add Entity nodes & entity <-> memory/kb + entity <-> entity edges from SQLite
        {
            let conn = self.conn().lock().expect("mind sqlite poisoned");
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, entity_type, scope, updated_at FROM entities
                     ORDER BY updated_at DESC LIMIT ?1",
                )
                .map_err(|e| e.to_string())?;
            let ent_rows: Vec<(EntityNode, String)> = stmt
                .query_map(params![cap as i64], |r| {
                    Ok((
                        EntityNode {
                            id: r.get(0)?,
                            name: r.get(1)?,
                            entity_type: r.get(2)?,
                            scope: r.get(3)?,
                        },
                        r.get::<_, String>(4)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();

            for (ent, updated_at) in ent_rows {
                nodes_map.insert(
                    ent.id.clone(),
                    MindGraphNode {
                        id: ent.id.clone(),
                        layer: "entity".to_owned(),
                        label: ent.name.clone(),
                        subtitle: format!("实体 ({}) · {}", ent.entity_type, ent.scope),
                        scope: ent.scope.clone(),
                        origin_or_authority: ent.entity_type.clone(),
                        community_id: 0,
                        degree: 0,
                        is_god_node: false,
                        is_orphan: false,
                        status: "active".to_owned(),
                        pinned: false,
                        updated_at,
                    },
                );
            }

            // Link Core Memory & Experience nodes to matching Entity nodes so they participate in communities.
            let entity_labels: Vec<(String, String)> = nodes_map
                .values()
                .filter(|n| n.layer == "entity")
                .map(|n| (n.id.clone(), n.label.trim().to_lowercase()))
                .filter(|(_, lbl)| lbl.chars().count() >= 2)
                .collect();
            if !entity_labels.is_empty() {
                for rec in core_records.iter().take(cap) {
                    if !nodes_map.contains_key(&rec.id) {
                        continue;
                    }
                    let hay = format!("{} {}", rec.content, rec.tags.join(" ")).to_lowercase();
                    for (eid, lbl) in &entity_labels {
                        if hay.contains(lbl) {
                            let link_id = format!("el:{}:{eid}", rec.id);
                            if seen_edges.insert(link_id.clone()) {
                                edges.push(MindGraphEdge {
                                    id: link_id,
                                    source: rec.id.clone(),
                                    target: eid.clone(),
                                    kind: "entity_link".to_owned(),
                                    confidence_tag: "EXTRACTED".to_owned(),
                                    label: "提及".to_owned(),
                                });
                            }
                        }
                    }
                }
                for card in experience_cards.iter().take(cap) {
                    if !nodes_map.contains_key(&card.id) {
                        continue;
                    }
                    let hay = format!(
                        "{} {} {} {}",
                        card.title,
                        card.tags.join(" "),
                        card.projects.join(" "),
                        card.skills.join(" ")
                    )
                    .to_lowercase();
                    for (eid, lbl) in &entity_labels {
                        if hay.contains(lbl) {
                            let link_id = format!("el:{}:{eid}", card.id);
                            if seen_edges.insert(link_id.clone()) {
                                edges.push(MindGraphEdge {
                                    id: link_id,
                                    source: card.id.clone(),
                                    target: eid.clone(),
                                    kind: "entity_link".to_owned(),
                                    confidence_tag: "EXTRACTED".to_owned(),
                                    label: "关联".to_owned(),
                                });
                            }
                        }
                    }
                }
            }

            // Connect entities to their source memory/doc AND co-occurring entities
            let mut estmt = conn
                .prepare(
                    "SELECT id, src_entity, relation, dst_entity, source_type, source_id, confidence_tag
                     FROM entity_edges WHERE valid_to IS NULL ORDER BY created_at DESC LIMIT 600",
                )
                .map_err(|e| e.to_string())?;
            let raw_edges: Vec<(String, String, String, String, String, String, String)> = estmt
                .query_map([], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();

            for (eid, src_ent, rel, dst_ent, _src_type, src_id, conf) in raw_edges {
                if nodes_map.contains_key(&src_id) && nodes_map.contains_key(&src_ent) {
                    let link_id = format!("el:{src_id}:{src_ent}");
                    if seen_edges.insert(link_id.clone()) {
                        edges.push(MindGraphEdge {
                            id: link_id,
                            source: src_id.clone(),
                            target: src_ent.clone(),
                            kind: "entity_link".to_owned(),
                            confidence_tag: "EXTRACTED".to_owned(),
                            label: "提及".to_owned(),
                        });
                    }
                }
                if src_ent != dst_ent
                    && nodes_map.contains_key(&src_id)
                    && nodes_map.contains_key(&dst_ent)
                {
                    let link_id = format!("el:{src_id}:{dst_ent}");
                    if seen_edges.insert(link_id.clone()) {
                        edges.push(MindGraphEdge {
                            id: link_id,
                            source: src_id.clone(),
                            target: dst_ent.clone(),
                            kind: "entity_link".to_owned(),
                            confidence_tag: "EXTRACTED".to_owned(),
                            label: "提及".to_owned(),
                        });
                    }
                }
                if src_ent != dst_ent
                    && nodes_map.contains_key(&src_ent)
                    && nodes_map.contains_key(&dst_ent)
                {
                    let (a, b) = if src_ent < dst_ent {
                        (&src_ent, &dst_ent)
                    } else {
                        (&dst_ent, &src_ent)
                    };
                    let co_id = format!("co:{a}:{b}");
                    if seen_edges.insert(co_id.clone()) {
                        edges.push(MindGraphEdge {
                            id: eid,
                            source: src_ent,
                            target: dst_ent,
                            kind: "co_occurs".to_owned(),
                            confidence_tag: conf,
                            label: rel,
                        });
                    }
                }
            }

            // Also add explicit kb_lineage edges if not already represented
            let mut lstmt = conn
                .prepare("SELECT doc_id, source_mem_id FROM kb_lineage")
                .map_err(|e| e.to_string())?;
            let lin_rows: Vec<(String, String)> = lstmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            for (doc_id, mem_id) in lin_rows {
                let eid = format!("lin:{mem_id}:{doc_id}");
                if seen_edges.insert(eid.clone()) {
                    edges.push(MindGraphEdge {
                        id: eid,
                        source: mem_id,
                        target: doc_id,
                        kind: "lineage".to_owned(),
                        confidence_tag: "EXTRACTED".to_owned(),
                        label: "血缘沉淀".to_owned(),
                    });
                }
            }

            // Direct Note-to-Note [[WikiLink]] edges so linked notes form crisp constellations!
            let mut dstmt = conn
                .prepare(
                    "SELECT id, title, source_path, raw_content
                     FROM kb_documents WHERE status IN ('active', 'needs_review') ORDER BY updated_at DESC LIMIT 300",
                )
                .map_err(|e| e.to_string())?;
            let raw_docs: Vec<(String, String, String, String)> = dstmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();

            let mut title_index: HashMap<String, String> = HashMap::new();
            for (did, title, spath, raw) in &raw_docs {
                if !nodes_map.contains_key(did) {
                    continue;
                }
                let k1 = normalize_note_key(title);
                if !k1.is_empty() {
                    title_index.entry(k1).or_insert_with(|| did.clone());
                }
                if let Some(stem) = std::path::Path::new(spath)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                {
                    let k2 = normalize_note_key(&stem);
                    if !k2.is_empty() {
                        title_index.entry(k2).or_insert_with(|| did.clone());
                    }
                }
                if let Some(h1) = first_h1_heading(raw) {
                    let k3 = normalize_note_key(&h1);
                    if !k3.is_empty() {
                        title_index.entry(k3).or_insert_with(|| did.clone());
                    }
                }
            }
            for (src_id, _title, _spath, raw) in &raw_docs {
                if !nodes_map.contains_key(src_id) {
                    continue;
                }
                for target in extract_wikilinks(raw) {
                    let key = normalize_note_key(&target);
                    if let Some(dst_id) = title_index.get(&key) {
                        if dst_id != src_id {
                            let eid = format!("wl:{src_id}:{dst_id}");
                            if seen_edges.insert(eid.clone()) {
                                edges.push(MindGraphEdge {
                                    id: eid,
                                    source: src_id.clone(),
                                    target: dst_id.clone(),
                                    kind: "wikilink".to_owned(),
                                    confidence_tag: "EXTRACTED".to_owned(),
                                    label: format!("[[{target}]]"),
                                });
                            }
                        }
                    }
                }
            }

            // Curated Media Layer: only starred or note-embedded media (capped at 24 so 10k personal photos never flood the canvas!)
            let mut mstmt = conn
                .prepare(
                    "SELECT a.id, a.title, a.filename, a.media_kind, a.space, a.starred, a.updated_at
                     FROM media_assets a
                     WHERE a.triage_status != 'trashed'
                       AND (a.starred = 1 OR EXISTS (
                            SELECT 1 FROM media_note_links l
                            JOIN kb_documents d ON d.id = l.doc_id
                            WHERE l.asset_id = a.id AND d.status IN ('active', 'needs_review')
                       ))
                     ORDER BY a.starred DESC, a.updated_at DESC
                     LIMIT 24",
                )
                .map_err(|e| e.to_string())?;
            let curated_media: Vec<(String, String, String, String, String, i64, String)> = mstmt
                .query_map([], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                })
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            for (mid, title, fname, kind, space, starred, updated_at) in curated_media {
                let label = if title.trim().is_empty() {
                    fname.clone()
                } else {
                    title
                };
                nodes_map.entry(mid.clone()).or_insert(MindGraphNode {
                    id: mid,
                    layer: "media".to_owned(),
                    label: short_label(&label, 34),
                    subtitle: format!("{kind} · {space} · {fname}"),
                    scope: space,
                    origin_or_authority: kind,
                    community_id: 0,
                    degree: 0,
                    is_god_node: false,
                    is_orphan: false,
                    status: "active".to_owned(),
                    pinned: starred != 0,
                    updated_at,
                });
            }

            let mut mlstmt = conn
                .prepare("SELECT doc_id, asset_id, raw_ref FROM media_note_links")
                .map_err(|e| e.to_string())?;
            let media_links: Vec<(String, String, String)> = mlstmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map_err(|e| e.to_string())?
                .flatten()
                .collect();
            for (did, mid, raw_ref) in media_links {
                if nodes_map.contains_key(&did) && nodes_map.contains_key(&mid) {
                    let eid = format!("medlink:{did}:{mid}");
                    if seen_edges.insert(eid.clone()) {
                        edges.push(MindGraphEdge {
                            id: eid,
                            source: did,
                            target: mid,
                            kind: "embeds_media".to_owned(),
                            confidence_tag: "EXTRACTED".to_owned(),
                            label: format!("![[{raw_ref}]]"),
                        });
                    }
                }
            }
        }

        // 4. Add conflict edges (open conflicts glow amber/red!)
        for c in &conflicts {
            if c.status != "open" {
                continue;
            }
            if let Some(ref doc_id) = c.doc_id {
                let eid = format!("conf:{}", c.id);
                if seen_edges.insert(eid.clone()) {
                    edges.push(MindGraphEdge {
                        id: eid,
                        source: c.memory_id.clone(),
                        target: doc_id.clone(),
                        kind: "conflict".to_owned(),
                        confidence_tag: "AMBIGUOUS".to_owned(),
                        label: "事实冲突".to_owned(),
                    });
                }
            }
        }

        // Filter edges so every endpoint exists in nodes_map
        edges.retain(|e| nodes_map.contains_key(&e.source) && nodes_map.contains_key(&e.target));

        // 5. Compute Degree Centrality + 0-Token Label Propagation Community Clustering
        let mut adj: HashMap<String, Vec<(String, usize)>> = HashMap::new();
        for e in &edges {
            let weight = match e.kind.as_str() {
                "lineage" | "supersedes" | "conflict" | "wikilink" => 3,
                "entity_link" => 2,
                _ => 1,
            };
            adj.entry(e.source.clone())
                .or_default()
                .push((e.target.clone(), weight));
            adj.entry(e.target.clone())
                .or_default()
                .push((e.source.clone(), weight));
        }

        let mut node_ids: Vec<String> = nodes_map.keys().cloned().collect();
        // Deterministic hub-first ordering: highest-degree hubs receive the lowest initial
        // community IDs so tie-breaking naturally gravitates toward semantic hub concepts
        // rather than shattering onto degree-1 leaf entities.
        node_ids.sort_by(|a, b| {
            let da = adj.get(a).map(|v| v.len()).unwrap_or(0);
            let db = adj.get(b).map(|v| v.len()).unwrap_or(0);
            db.cmp(&da).then_with(|| a.cmp(b))
        });
        let mut comm: HashMap<String, usize> = node_ids
            .iter()
            .enumerate()
            .map(|(i, id)| (id.clone(), i + 1))
            .collect();

        // 10 deterministic iterations of degree-weighted Label Propagation (fast O(E), converges cleanly)
        for _ in 0..10 {
            let mut changed = false;
            for id in &node_ids {
                let Some(neighbors) = adj.get(id) else {
                    continue;
                };
                if neighbors.is_empty() {
                    continue;
                }
                let mut scores: BTreeMap<usize, usize> = BTreeMap::new();
                for (nb, w) in neighbors {
                    if let Some(&c) = comm.get(nb) {
                        let nb_deg = adj.get(nb).map(|v| v.len().min(6)).unwrap_or(0);
                        *scores.entry(c).or_insert(0) += *w * (1 + nb_deg);
                    }
                }
                // Pick highest score; on tie, prefer smaller community ID (higher-degree hub)
                if let Some((best_c, _)) = scores
                    .iter()
                    .max_by(|(c1, s1), (c2, s2)| s1.cmp(s2).then_with(|| c2.cmp(c1)))
                {
                    let best_c = *best_c;
                    if comm.get(id).copied() != Some(best_c) {
                        comm.insert(id.clone(), best_c);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }

        // Renumber communities cleanly 1..=K ordered by descending community size
        let mut raw_groups: HashMap<usize, Vec<String>> = HashMap::new();
        for (id, c) in &comm {
            raw_groups.entry(*c).or_default().push(id.clone());
        }
        let mut sorted_groups: Vec<(usize, Vec<String>)> = raw_groups.into_iter().collect();
        sorted_groups.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));

        let mut remap: HashMap<usize, usize> = HashMap::new();
        for (idx, (old_c, _)) in sorted_groups.iter().enumerate() {
            remap.insert(*old_c, idx + 1);
        }

        let mut orphan_count = 0usize;
        for (id, node) in nodes_map.iter_mut() {
            let deg = adj.get(id).map(|v| v.len()).unwrap_or(0);
            node.degree = deg;
            node.is_orphan = deg == 0;
            if node.is_orphan && node.layer != "entity" {
                orphan_count += 1;
            }
            if let Some(old_c) = comm.get(id) {
                node.community_id = remap.get(old_c).copied().unwrap_or(0);
            }
        }

        // Identify Top God Nodes (highest degree hubs, degree >= 2)
        let mut by_deg: Vec<String> = nodes_map
            .values()
            .filter(|n| n.degree >= 2)
            .map(|n| n.id.clone())
            .collect();
        by_deg.sort_by(|a, b| {
            let da = nodes_map[a].degree;
            let db = nodes_map[b].degree;
            db.cmp(&da).then_with(|| a.cmp(b))
        });
        let god_set: HashSet<String> = by_deg.iter().take(6).cloned().collect();
        for gid in &god_set {
            if let Some(n) = nodes_map.get_mut(gid) {
                n.is_god_node = true;
            }
        }

        // Build Community Summaries (only multi-node communities >= 2)
        let mut comm_buckets: BTreeMap<usize, Vec<&MindGraphNode>> = BTreeMap::new();
        for n in nodes_map.values() {
            comm_buckets.entry(n.community_id).or_default().push(n);
        }
        let mut communities = Vec::new();
        for (cid, members) in &comm_buckets {
            if members.len() < 2 {
                continue;
            }
            let mut sorted_m = members.clone();
            sorted_m.sort_by_key(|m| std::cmp::Reverse(m.degree));
            let label = sorted_m
                .iter()
                .find(|m| m.layer == "entity")
                .or_else(|| sorted_m.first())
                .map(|m| m.label.clone())
                .unwrap_or_else(|| format!("社区 #{cid}"));
            let memory_count = members
                .iter()
                .filter(|m| m.layer == "memory" || m.layer == "core")
                .count();
            let kb_count = members
                .iter()
                .filter(|m| {
                    m.layer == "distilled_kb" || m.layer == "imported_kb" || m.layer == "experience"
                })
                .count();
            let entity_count = members.iter().filter(|m| m.layer == "entity").count();
            let top_nodes = sorted_m.iter().take(4).map(|m| m.label.clone()).collect();
            communities.push(CommunitySummary {
                community_id: *cid,
                label,
                size: members.len(),
                memory_count,
                kb_count,
                entity_count,
                top_nodes,
            });
        }
        communities.sort_by_key(|c| std::cmp::Reverse(c.size));

        // Identify Surprising Bridges (cross-community or cross-layer Memory<->KB links)
        let mut surprising_bridges = Vec::new();
        for e in &edges {
            let Some(sn) = nodes_map.get(&e.source) else {
                continue;
            };
            let Some(tn) = nodes_map.get(&e.target) else {
                continue;
            };
            let cross_comm = sn.community_id != tn.community_id;
            let cross_layer_interesting = e.kind == "conflict"
                || e.kind == "lineage"
                || ((sn.layer == "memory" || sn.layer == "core")
                    && (tn.layer == "imported_kb" || tn.layer == "distilled_kb"));
            if cross_comm || cross_layer_interesting {
                surprising_bridges.push(SurprisingBridge {
                    edge_id: e.id.clone(),
                    source_id: sn.id.clone(),
                    source_label: sn.label.clone(),
                    source_community: sn.community_id,
                    target_id: tn.id.clone(),
                    target_label: tn.label.clone(),
                    target_community: tn.community_id,
                    relation: e.label.clone(),
                });
            }
        }
        surprising_bridges.truncate(12);

        let god_nodes: Vec<MindGraphNode> = by_deg
            .iter()
            .take(6)
            .filter_map(|id| nodes_map.get(id).cloned())
            .collect();

        Ok(MindGraphOverview {
            nodes: nodes_map.into_values().collect(),
            edges,
            communities,
            god_nodes,
            surprising_bridges,
            orphan_count,
        })
    }

    /// Generate actionable 0-Token internal organization suggestions (community consolidation clusters,
    /// open conflicts, needs_review docs, frequent KB gaps, pending episodes).
    pub fn list_organize_suggestions(&self) -> Result<Vec<OrganizeSuggestion>, String> {
        let mut out = Vec::new();
        let stats = self.stats()?;
        let overview = self.graph_overview(None, false, 150)?;

        // 0. Unsorted Media Inbox assets
        if stats.media_inbox_count > 0 {
            out.push(OrganizeSuggestion {
                id: "sug_media_inbox".to_owned(),
                kind: "triage_media_inbox".to_owned(),
                priority: "high".to_owned(),
                title: format!(
                    "媒体收件箱有 {} 个待分拣文件（图片/MP4/素材）",
                    stats.media_inbox_count
                ),
                description:
                    "前往收件箱分诊台一键归档到个人相册、视频库或工作素材，或直接转为链式笔记。"
                        .to_owned(),
                payload: json!({ "media_inbox_count": stats.media_inbox_count }),
            });
        }

        // 1. Open conflicts
        for c in self.list_conflicts(Some("open"))?.into_iter().take(5) {
            out.push(OrganizeSuggestion {
                id: format!("sug_conflict_{}", c.id),
                kind: "resolve_conflict".to_owned(),
                priority: "high".to_owned(),
                title: format!("待裁决冲突：{}", short_label(&c.summary, 48)),
                description: format!(
                    "记忆 `{}` 与知识文档 `{}` 存在潜在事实冲突，建议确认采用权威文档或保留原记忆。",
                    c.memory_id,
                    c.doc_id.as_deref().unwrap_or("-")
                ),
                payload: json!({
                    "conflict_id": c.id,
                    "memory_id": c.memory_id,
                    "doc_id": c.doc_id
                }),
            });
        }

        // 3. Docs marked `needs_review` due to cascade invalidation
        for d in self.list_documents(None, false)? {
            if d.status == "needs_review" {
                out.push(OrganizeSuggestion {
                    id: format!("sug_review_{}", d.id),
                    kind: "review_doc".to_owned(),
                    priority: "medium".to_owned(),
                    title: format!("沉淀文档待复审：《{}》", d.title),
                    description:
                        "该 Distilled 知识文档的源记忆已被遗忘或变更，请打开复核并更新内容。"
                            .to_owned(),
                    payload: json!({ "doc_id": d.id, "title": d.title }),
                });
            }
        }

        // 4. Community-based promotable memory clusters (>=2 verified unfolded memories in same community)
        let active_mems = self.list_memories(None, false, 200)?;
        let mem_by_id: HashMap<String, MemoryItem> =
            active_mems.into_iter().map(|m| (m.id.clone(), m)).collect();
        let mut by_comm: BTreeMap<usize, Vec<&MemoryItem>> = BTreeMap::new();
        for n in &overview.nodes {
            if (n.layer == "memory" || n.layer == "core") && n.community_id > 0 {
                if let Some(m) = mem_by_id.get(&n.id) {
                    if m.valid_to.is_none()
                        && m.folded_into_doc.is_none()
                        && (m.origin == "tool_verified" || m.origin == "user_explicit")
                        && !m.content.contains("已沉淀至知识库文档")
                    {
                        by_comm.entry(n.community_id).or_default().push(m);
                    }
                }
            }
        }
        let comm_names: HashMap<usize, String> = overview
            .communities
            .iter()
            .map(|c| (c.community_id, c.label.clone()))
            .collect();
        for (cid, members) in by_comm {
            if members.len() < 2 {
                continue;
            }
            let topic = comm_names
                .get(&cid)
                .cloned()
                .unwrap_or_else(|| format!("主题社区 #{cid}"));
            let title = format!("{topic} 实战规范与经验总结");
            let mut md = format!("# {title}\n\n## 核心验证结论\n\n");
            let mut ids = Vec::new();
            for m in &members {
                ids.push(m.id.clone());
                md.push_str(&format!(
                    "- **[{} · {}]** {}\n",
                    m.scope, m.origin, m.content
                ));
            }
            out.push(OrganizeSuggestion {
                id: format!("sug_promote_comm_{cid}"),
                kind: "promote_cluster".to_owned(),
                priority: "medium".to_owned(),
                title: format!("可沉淀社区簇「{topic}」（{} 条高可信记忆）", members.len()),
                description: "拓扑社区聚类发现多条经实测/用户确认的同主题记忆，可一键提纯为结构化 Distilled 知识文档并折叠冗余记忆。".to_owned(),
                payload: json!({
                    "community_id": cid,
                    "suggested_title": title,
                    "suggested_markdown": md,
                    "source_memory_ids": ids
                }),
            });
        }

        // 5. High-frequency knowledge gaps
        for gap in self.list_kb_gaps(10)? {
            if gap.miss_count >= 2 && gap.status == "open" {
                out.push(OrganizeSuggestion {
                    id: format!("sug_gap_{}", gap.id),
                    kind: "fill_gap".to_owned(),
                    priority: "low".to_owned(),
                    title: format!("知识库缺口：「{}」（未命中 {} 次）", short_label(&gap.query, 32), gap.miss_count),
                    description: "该查询多次在知识库中未命中，建议导入相关文档或通过 AI 调研整理后沉淀入库。".to_owned(),
                    payload: json!({ "gap_id": gap.id, "query": gap.query, "miss_count": gap.miss_count }),
                });
            }
        }

        Ok(out)
    }

    /// WikiLink Backlinks + Outgoing Links + Unlinked Mentions + Lineage + N-hop Local Star-Map!
    pub fn backlinks_for_node(
        &self,
        node_type: &str,
        node_id: &str,
        depth: usize,
    ) -> Result<NodeBacklinksReport, String> {
        let depth = depth.clamp(1, 3);
        let overview = self.graph_overview(None, true, 180)?;
        let node_map: HashMap<String, &MindGraphNode> =
            overview.nodes.iter().map(|n| (n.id.clone(), n)).collect();

        // Build adjacency map for flexible 1..=3 hop Local Star-Map BFS
        let mut adj: HashMap<String, Vec<String>> = HashMap::new();
        for e in &overview.edges {
            adj.entry(e.source.clone())
                .or_default()
                .push(e.target.clone());
            adj.entry(e.target.clone())
                .or_default()
                .push(e.source.clone());
        }

        let mut local_ids: HashSet<String> = HashSet::new();
        let mut frontier: Vec<String> = vec![node_id.to_owned()];
        local_ids.insert(node_id.to_owned());
        for _ in 0..depth {
            let mut next_frontier = Vec::new();
            for cur in &frontier {
                if let Some(nbs) = adj.get(cur) {
                    for nb in nbs {
                        if local_ids.len() >= 54 {
                            break;
                        }
                        if local_ids.insert(nb.clone()) {
                            next_frontier.push(nb.clone());
                        }
                    }
                }
            }
            frontier = next_frontier;
            if frontier.is_empty() || local_ids.len() >= 54 {
                break;
            }
        }

        // Collect directly attached entities + direct [[wikilink]] backlinks first
        let mut entity_names: Vec<String> = Vec::new();
        let mut entity_ids: HashSet<String> = HashSet::new();
        let mut linked_mentions = Vec::new();
        let mut seen_mentions: HashSet<String> = HashSet::new();

        for e in &overview.edges {
            if e.kind == "wikilink" && e.target == node_id {
                if let Some(sn) = node_map.get(&e.source) {
                    if seen_mentions.insert(sn.id.clone()) {
                        linked_mentions.push(BacklinkRef {
                            node_id: sn.id.clone(),
                            layer: sn.layer.clone(),
                            label: sn.label.clone(),
                            relation: format!("[[双向链接]] · {}", e.label),
                            snippet: sn.subtitle.clone(),
                            confidence_tag: "EXTRACTED".to_owned(),
                        });
                    }
                }
            }
            if e.source == node_id {
                if let Some(tn) = node_map.get(&e.target) {
                    if tn.layer == "entity" {
                        entity_ids.insert(tn.id.clone());
                        if !entity_names.contains(&tn.label) {
                            entity_names.push(tn.label.clone());
                        }
                    }
                }
            } else if e.target == node_id {
                if let Some(sn) = node_map.get(&e.source) {
                    if sn.layer == "entity" {
                        entity_ids.insert(sn.id.clone());
                        if !entity_names.contains(&sn.label) {
                            entity_names.push(sn.label.clone());
                        }
                    }
                }
            }
        }

        // Shared-entity linked mentions
        for e in &overview.edges {
            if entity_ids.contains(&e.source) && e.target != node_id {
                if let Some(other) = node_map.get(&e.target) {
                    if other.layer != "entity" && seen_mentions.insert(other.id.clone()) {
                        linked_mentions.push(BacklinkRef {
                            node_id: other.id.clone(),
                            layer: other.layer.clone(),
                            label: other.label.clone(),
                            relation: format!(
                                "共享实体 · {}",
                                node_map
                                    .get(&e.source)
                                    .map(|n| n.label.as_str())
                                    .unwrap_or("")
                            ),
                            snippet: other.subtitle.clone(),
                            confidence_tag: e.confidence_tag.clone(),
                        });
                    }
                }
            } else if entity_ids.contains(&e.target) && e.source != node_id {
                if let Some(other) = node_map.get(&e.source) {
                    if other.layer != "entity" && seen_mentions.insert(other.id.clone()) {
                        linked_mentions.push(BacklinkRef {
                            node_id: other.id.clone(),
                            layer: other.layer.clone(),
                            label: other.label.clone(),
                            relation: format!(
                                "共享实体 · {}",
                                node_map
                                    .get(&e.target)
                                    .map(|n| n.label.as_str())
                                    .unwrap_or("")
                            ),
                            snippet: other.subtitle.clone(),
                            confidence_tag: e.confidence_tag.clone(),
                        });
                    }
                }
            }
        }

        // Outgoing [[WikiLinks]] + Unlinked Mentions (linked knowledge notes)
        let mut outgoing_links = Vec::new();
        let mut unlinked_mentions = Vec::new();
        {
            let all_docs: Vec<(String, String, String, String)> = {
                let conn = self.conn().lock().expect("mind sqlite poisoned");
                let mut stmt = conn
                    .prepare(
                        "SELECT id, title, source_path, raw_content
                         FROM kb_documents WHERE status IN ('active', 'needs_review') ORDER BY updated_at DESC LIMIT 250",
                    )
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                    .map_err(|e| e.to_string())?
                    .flatten()
                    .collect();
                rows
            };

            let mut title_map: HashMap<String, (String, String)> = HashMap::new();
            for (did, title, spath, raw) in &all_docs {
                let k1 = normalize_note_key(title);
                if !k1.is_empty() {
                    title_map
                        .entry(k1)
                        .or_insert_with(|| (did.clone(), title.clone()));
                }
                if let Some(stem) = std::path::Path::new(spath)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                {
                    let k2 = normalize_note_key(&stem);
                    if !k2.is_empty() {
                        title_map
                            .entry(k2)
                            .or_insert_with(|| (did.clone(), title.clone()));
                    }
                }
                if let Some(h1) = first_h1_heading(raw) {
                    let k3 = normalize_note_key(&h1);
                    if !k3.is_empty() {
                        title_map
                            .entry(k3)
                            .or_insert_with(|| (did.clone(), title.clone()));
                    }
                }
            }

            // Current text for Outgoing Links
            let current_text: Option<String> = if node_type == "kb" {
                all_docs
                    .iter()
                    .find(|(id, _, _, _)| id == node_id)
                    .map(|(_, _, _, raw)| raw.clone())
            } else {
                self.get_memory(node_id)?.map(|m| m.content)
            };
            if let Some(ref text) = current_text {
                for target in extract_wikilinks(text) {
                    let key = normalize_note_key(&target);
                    if let Some((rid, rtitle)) = title_map.get(&key) {
                        outgoing_links.push(OutgoingLinkRef {
                            target_text: target,
                            resolved_doc_id: Some(rid.clone()),
                            resolved_title: Some(rtitle.clone()),
                            exists: true,
                        });
                    } else {
                        outgoing_links.push(OutgoingLinkRef {
                            target_text: target,
                            resolved_doc_id: None,
                            resolved_title: None,
                            exists: false,
                        });
                    }
                }
            }

            // Unlinked Mentions for KB Notes (find other notes mentioning this note's title without [[...]])
            if node_type == "kb" {
                if let Some((_, my_title, _, my_raw)) =
                    all_docs.iter().find(|(id, _, _, _)| id == node_id)
                {
                    let mut search_names: Vec<String> = Vec::new();
                    if my_title.chars().count() >= 2 {
                        search_names.push(my_title.clone());
                    }
                    if let Some(h1) = first_h1_heading(my_raw) {
                        if h1.chars().count() >= 2 && !h1.eq_ignore_ascii_case(my_title) {
                            search_names.push(h1);
                        }
                    }
                    for (other_id, other_title, _, other_raw) in &all_docs {
                        if other_id == node_id {
                            continue;
                        }
                        let existing_links: HashSet<String> = extract_wikilinks(other_raw)
                            .into_iter()
                            .map(|w| normalize_note_key(&w))
                            .collect();
                        let my_key = normalize_note_key(my_title);
                        if existing_links.contains(&my_key) {
                            continue;
                        }
                        for cand in &search_names {
                            if cand.chars().count() < 2 {
                                continue;
                            }
                            if let Some(pos) = find_case_insensitive_byte_pos(other_raw, cand) {
                                // Extract clean UTF-8 safe context snippet around the mention
                                let char_idx = other_raw[..pos].chars().count();
                                let chars: Vec<char> = other_raw.chars().collect();
                                let start_c = char_idx.saturating_sub(28);
                                let end_c = (char_idx + cand.chars().count() + 36).min(chars.len());
                                let snippet: String = chars[start_c..end_c]
                                    .iter()
                                    .collect::<String>()
                                    .replace('\n', " ");
                                unlinked_mentions.push(UnlinkedMentionRef {
                                    source_doc_id: other_id.clone(),
                                    source_title: other_title.clone(),
                                    matched_text: cand.clone(),
                                    snippet: snippet.trim().to_owned(),
                                });
                                break;
                            }
                        }
                        if unlinked_mentions.len() >= 12 {
                            break;
                        }
                    }
                }
            }
        }

        let mut lineage_sources = Vec::new();
        let mut lineage_derived = Vec::new();
        for e in &overview.edges {
            if e.kind == "lineage" || e.kind == "supersedes" {
                if e.target == node_id {
                    if let Some(sn) = node_map.get(&e.source) {
                        lineage_sources.push(BacklinkRef {
                            node_id: sn.id.clone(),
                            layer: sn.layer.clone(),
                            label: sn.label.clone(),
                            relation: e.label.clone(),
                            snippet: sn.subtitle.clone(),
                            confidence_tag: e.confidence_tag.clone(),
                        });
                    }
                } else if e.source == node_id {
                    if let Some(tn) = node_map.get(&e.target) {
                        lineage_derived.push(BacklinkRef {
                            node_id: tn.id.clone(),
                            layer: tn.layer.clone(),
                            label: tn.label.clone(),
                            relation: e.label.clone(),
                            snippet: tn.subtitle.clone(),
                            confidence_tag: e.confidence_tag.clone(),
                        });
                    }
                }
            }
        }

        let conflicts: Vec<LoopConflict> = self
            .list_conflicts(None)?
            .into_iter()
            .filter(|c| c.memory_id == node_id || c.doc_id.as_deref() == Some(node_id))
            .collect();

        let local_nodes: Vec<MindGraphNode> = overview
            .nodes
            .into_iter()
            .filter(|n| local_ids.contains(&n.id))
            .take(54)
            .collect();
        let kept_ids: HashSet<String> = local_nodes.iter().map(|n| n.id.clone()).collect();
        let local_edges: Vec<MindGraphEdge> = overview
            .edges
            .into_iter()
            .filter(|e| kept_ids.contains(&e.source) && kept_ids.contains(&e.target))
            .collect();

        // Fallback entity scan if node wasn't in SQLite entities yet
        if entity_names.is_empty() {
            if node_type == "memory" {
                if let Ok(Some(m)) = self.get_memory(node_id) {
                    entity_names = extract_entities_from_text(&m.content)
                        .into_iter()
                        .map(|(n, _)| n)
                        .take(8)
                        .collect();
                }
            } else if let Ok(Some(d)) = self.get_document(node_id) {
                entity_names =
                    extract_entities_from_text(&format!("{} {}", d.title, d.l0_abstract))
                        .into_iter()
                        .map(|(n, _)| n)
                        .take(8)
                        .collect();
            }
        }

        Ok(NodeBacklinksReport {
            node_id: node_id.to_owned(),
            node_type: node_type.to_owned(),
            depth,
            entities: entity_names,
            outgoing_links,
            linked_mentions,
            unlinked_mentions,
            lineage_sources,
            lineage_derived,
            conflicts,
            local_nodes,
            local_edges,
        })
    }

    /// 1-click "Link unlinked mention": wrap first plain mention of `mention_title`
    /// in `source_doc_id` with `[[mention_title]]` and re-ingest cleanly.
    pub async fn convert_unlinked_mention_to_wikilink(
        &self,
        source_doc_id: &str,
        mention_title: &str,
    ) -> Result<KbDocument, String> {
        let mention = mention_title.trim();
        if mention.is_empty() {
            return Err("mention_title cannot be empty".to_owned());
        }
        let Some((doc, raw)) = self.get_document_raw(source_doc_id)? else {
            return Err(format!("document `{source_doc_id}` not found"));
        };
        let Some((pos, end)) = find_case_insensitive_byte_span(&raw, mention) else {
            return Err(format!("`{mention}` not found in document `{}`", doc.title));
        };
        // Avoid double-wrapping if already inside [[...]] (UTF-8 safe!)
        if raw[..pos].ends_with("[[") {
            return Ok(doc);
        }
        let original_slice = &raw[pos..end];
        let replacement = if original_slice.eq_ignore_ascii_case(mention) {
            format!("[[{mention}]]")
        } else {
            format!("[[{mention}|{original_slice}]]")
        };
        let updated_raw = format!("{}{}{}", &raw[..pos], replacement, &raw[end..]);
        let outcome = self
            .ingest_document(
                &doc.collection_id,
                &doc.title,
                &updated_raw,
                &doc.source_path,
                &doc.authority,
                &doc.derived_from,
            )
            .await?;
        Ok(outcome.document)
    }

    /// Inspect raw Markdown body of a KB document (for Markdown Note Reader/Editor).
    pub fn get_document_raw(&self, doc_id: &str) -> Result<Option<(KbDocument, String)>, String> {
        let Some(doc) = self.get_document(doc_id)? else {
            return Ok(None);
        };
        let raw: String = {
            let conn = self.conn().lock().expect("mind sqlite poisoned");
            conn.query_row(
                "SELECT raw_content FROM kb_documents WHERE id = ?1",
                params![doc_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or_default()
        };
        Ok(Some((doc, raw)))
    }

    /// Clear `needs_review` status back to `active` after human review.
    pub fn mark_document_reviewed(&self, doc_id: &str) -> Result<KbDocument, String> {
        let now = chrono::Utc::now().to_rfc3339();
        {
            let conn = self.conn().lock().expect("mind sqlite poisoned");
            conn.execute(
                "UPDATE kb_documents SET status = 'active', updated_at = ?1 WHERE id = ?2",
                params![now, doc_id],
            )
            .map_err(|e| e.to_string())?;
        }
        self.get_document(doc_id)?
            .ok_or_else(|| format!("document `{doc_id}` not found"))
    }
}

fn short_label(raw: &str, max_chars: usize) -> String {
    let first_line = raw.lines().next().unwrap_or(raw).trim();
    if first_line.chars().count() <= max_chars {
        first_line.to_owned()
    } else {
        let mut s: String = first_line.chars().take(max_chars).collect();
        s.push('…');
        s
    }
}
