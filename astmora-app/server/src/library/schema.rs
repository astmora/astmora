use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MEMORY_ENGINE_SCHEMA_SQL: &str = r#"
-- ============================================================================
-- 1. MEMORY POOL (Isolated from KB Pool)
-- ============================================================================

CREATE TABLE IF NOT EXISTS mem_episodes (
    id                  TEXT PRIMARY KEY,
    agent_id            TEXT NOT NULL,
    session_id          TEXT NOT NULL,
    workspace           TEXT NOT NULL DEFAULT '',
    owned_projects_json TEXT NOT NULL DEFAULT '[]',
    device_id           TEXT NOT NULL DEFAULT '',
    user_text           TEXT NOT NULL,
    assistant_text      TEXT NOT NULL,
    tool_obs_json       TEXT NOT NULL DEFAULT '[]',
    status              TEXT NOT NULL DEFAULT 'pending', -- pending | extracted | consolidated
    created_at          TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_mem_episodes_status
    ON mem_episodes (status, created_at ASC);

CREATE TABLE IF NOT EXISTS mem_items (
    id                TEXT PRIMARY KEY,
    kind              TEXT NOT NULL, -- episodic | semantic | procedural
    scope             TEXT NOT NULL, -- user | workspace:<slug> | agent:<id>
    origin            TEXT NOT NULL, -- tool_verified | user_explicit | observed | inferred
    authority         INTEGER NOT NULL DEFAULT 50,
    confidence        REAL NOT NULL DEFAULT 0.75,
    pinned            INTEGER NOT NULL DEFAULT 0,
    hit_count         INTEGER NOT NULL DEFAULT 0,
    valid_from        TEXT NOT NULL,
    valid_to          TEXT,          -- NULL = active; RFC3339 = superseded/expired
    superseded_by     TEXT,
    evidence_quote    TEXT,
    source_episode_id TEXT,
    l0_summary        TEXT NOT NULL DEFAULT '',
    content           TEXT NOT NULL,
    folded_into_doc   TEXT,          -- non-NULL when promoted & folded into a Distilled KB doc
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL,
    last_confirmed_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_mem_items_active
    ON mem_items (scope, valid_to, pinned DESC, updated_at DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS mem_items_fts USING fts5(
    id UNINDEXED,
    scope UNINDEXED,
    kind UNINDEXED,
    content_tokens
);

CREATE TABLE IF NOT EXISTS mem_vectors (
    item_id     TEXT PRIMARY KEY,
    model_key   TEXT NOT NULL DEFAULT '',
    dim         INTEGER NOT NULL,
    vec_blob    BLOB NOT NULL,
    updated_at  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS mem_core_blocks (
    scope          TEXT PRIMARY KEY,
    markdown       TEXT NOT NULL,
    token_estimate INTEGER NOT NULL DEFAULT 0,
    compiled_at    TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS mem_snapshots (
    id          TEXT PRIMARY KEY,
    actor       TEXT NOT NULL,
    op_summary  TEXT NOT NULL,
    before_json TEXT NOT NULL,
    after_json  TEXT NOT NULL,
    reverted    INTEGER NOT NULL DEFAULT 0,
    created_at  TEXT NOT NULL
);

-- ============================================================================
-- 2. SHARED BI-TEMPORAL ENTITY GRAPH (Bridges Memory <-> Knowledge Base)
-- ============================================================================

CREATE TABLE IF NOT EXISTS entities (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    norm_name   TEXT NOT NULL,
    entity_type TEXT NOT NULL DEFAULT 'concept',
    scope       TEXT NOT NULL DEFAULT 'user',
    updated_at  TEXT NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_entities_norm_scope
    ON entities (norm_name, scope);

CREATE TABLE IF NOT EXISTS entity_edges (
    id             TEXT PRIMARY KEY,
    src_entity     TEXT NOT NULL,
    relation       TEXT NOT NULL,
    dst_entity     TEXT NOT NULL,
    source_type    TEXT NOT NULL, -- memory | kb
    source_id      TEXT NOT NULL,
    confidence_tag TEXT NOT NULL DEFAULT 'EXTRACTED', -- EXTRACTED | INFERRED | AMBIGUOUS
    valid_from     TEXT NOT NULL,
    valid_to       TEXT,
    created_at     TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_entity_edges_src
    ON entity_edges (src_entity, valid_to);
CREATE INDEX IF NOT EXISTS idx_entity_edges_dst
    ON entity_edges (dst_entity, valid_to);
CREATE INDEX IF NOT EXISTS idx_entity_edges_source
    ON entity_edges (source_type, source_id);

-- ============================================================================
-- 3. KNOWLEDGE BASE POOL (Strictly Isolated from Memory Pool)
-- ============================================================================

CREATE TABLE IF NOT EXISTS kb_collections (
    id                TEXT PRIMARY KEY,
    name              TEXT NOT NULL,
    description       TEXT NOT NULL DEFAULT '',
    scope             TEXT NOT NULL DEFAULT 'user',
    source_dir        TEXT NOT NULL DEFAULT '',
    readonly_imported INTEGER NOT NULL DEFAULT 1,
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS kb_documents (
    id                TEXT PRIMARY KEY,
    collection_id     TEXT NOT NULL,
    title             TEXT NOT NULL,
    source_path       TEXT NOT NULL DEFAULT '',
    authority         TEXT NOT NULL DEFAULT 'imported', -- imported | distilled
    version           INTEGER NOT NULL DEFAULT 1,
    content_hash      TEXT NOT NULL,
    status            TEXT NOT NULL DEFAULT 'active',   -- active | superseded | needs_review
    superseded_by     TEXT,
    l0_abstract       TEXT NOT NULL DEFAULT '',
    l1_overview       TEXT NOT NULL DEFAULT '',
    toc_json          TEXT NOT NULL DEFAULT '[]',
    derived_from_json TEXT NOT NULL DEFAULT '[]',
    tags_json         TEXT NOT NULL DEFAULT '[]',
    starred           INTEGER NOT NULL DEFAULT 0,
    pinned            INTEGER NOT NULL DEFAULT 0,
    raw_content       TEXT NOT NULL,
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_kb_documents_col
    ON kb_documents (collection_id, status, updated_at DESC);

CREATE TABLE IF NOT EXISTS kb_sections (
    id                TEXT PRIMARY KEY,
    doc_id            TEXT NOT NULL,
    parent_section_id TEXT,
    heading_path      TEXT NOT NULL,
    level             INTEGER NOT NULL DEFAULT 1,
    ord               INTEGER NOT NULL DEFAULT 0,
    l0_summary        TEXT NOT NULL DEFAULT '',
    content           TEXT NOT NULL,
    line_start        INTEGER NOT NULL DEFAULT 1,
    line_end          INTEGER NOT NULL DEFAULT 1
);

CREATE INDEX IF NOT EXISTS idx_kb_sections_doc
    ON kb_sections (doc_id, ord ASC);

CREATE VIRTUAL TABLE IF NOT EXISTS kb_sections_fts USING fts5(
    section_id UNINDEXED,
    doc_id UNINDEXED,
    collection_id UNINDEXED,
    content_tokens
);

CREATE TABLE IF NOT EXISTS kb_vectors (
    section_id  TEXT PRIMARY KEY,
    doc_id      TEXT NOT NULL,
    model_key   TEXT NOT NULL DEFAULT '',
    dim         INTEGER NOT NULL,
    vec_blob    BLOB NOT NULL,
    updated_at  TEXT NOT NULL
);

-- ============================================================================
-- 4. MEMORY <-> KB LOOP GOVERNANCE (Lineage, Conflicts, Knowledge Gaps)
-- ============================================================================

CREATE TABLE IF NOT EXISTS kb_lineage (
    id                TEXT PRIMARY KEY,
    doc_id            TEXT NOT NULL,
    section_id        TEXT,
    source_mem_id     TEXT NOT NULL,
    source_episode_id TEXT,
    created_at        TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_kb_lineage_mem
    ON kb_lineage (source_mem_id);
CREATE INDEX IF NOT EXISTS idx_kb_lineage_doc
    ON kb_lineage (doc_id);

CREATE TABLE IF NOT EXISTS loop_conflicts (
    id            TEXT PRIMARY KEY,
    kind          TEXT NOT NULL, -- kb_vs_memory | memory_vs_memory
    memory_id     TEXT NOT NULL,
    other_mem_id  TEXT,
    doc_id        TEXT,
    summary       TEXT NOT NULL,
    status        TEXT NOT NULL DEFAULT 'open', -- open | resolved_superseded | resolved_kept | dismissed
    created_at    TEXT NOT NULL,
    resolved_at   TEXT
);

CREATE INDEX IF NOT EXISTS idx_loop_conflicts_status
    ON loop_conflicts (status, created_at DESC);

CREATE TABLE IF NOT EXISTS kb_gaps (
    id            TEXT PRIMARY KEY,
    scope         TEXT NOT NULL DEFAULT 'user',
    query         TEXT NOT NULL,
    miss_count    INTEGER NOT NULL DEFAULT 1,
    status        TEXT NOT NULL DEFAULT 'open', -- open | filled
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL
);

-- ============================================================================
-- 5. PERSONAL + WORK MEDIA VAULT, INBOX, ALBUMS & NOTE EMBEDS
-- ============================================================================

CREATE TABLE IF NOT EXISTS media_libraries (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL,
    space           TEXT NOT NULL DEFAULT 'personal', -- inbox | work | personal | archive
    storage_mode    TEXT NOT NULL DEFAULT 'managed',  -- managed | external
    root_path       TEXT NOT NULL,
    agent_visible   INTEGER NOT NULL DEFAULT 0,       -- 0 = private, 1 = visible to work agents
    ai_index_policy TEXT NOT NULL DEFAULT 'off',      -- off | local_only | cloud_allowed
    is_system       INTEGER NOT NULL DEFAULT 0,
    last_scanned_at TEXT,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS media_assets (
    id                     TEXT PRIMARY KEY,
    library_id             TEXT NOT NULL,
    space                  TEXT NOT NULL DEFAULT 'inbox',
    rel_path               TEXT NOT NULL,
    abs_path               TEXT NOT NULL,
    filename               TEXT NOT NULL,
    ext                    TEXT NOT NULL DEFAULT '',
    mime_type              TEXT NOT NULL DEFAULT 'application/octet-stream',
    media_kind             TEXT NOT NULL DEFAULT 'other', -- image | video | audio | document | other
    size_bytes             INTEGER NOT NULL DEFAULT 0,
    sha256                 TEXT NOT NULL DEFAULT '',
    width                  INTEGER,
    height                 INTEGER,
    duration_ms            INTEGER,
    fps                    REAL,
    video_codec            TEXT,
    audio_codec            TEXT,
    taken_at               TEXT,
    camera_make            TEXT,
    camera_model           TEXT,
    gps_lat                REAL,
    gps_lon                REAL,
    thumb_rel_path         TEXT,
    preview_rel_path       TEXT,
    poster_rel_path        TEXT,
    title                  TEXT NOT NULL DEFAULT '',
    caption                TEXT NOT NULL DEFAULT '',
    ocr_text               TEXT NOT NULL DEFAULT '',
    tags_json              TEXT NOT NULL DEFAULT '[]',
    starred                INTEGER NOT NULL DEFAULT 0,
    triage_status          TEXT NOT NULL DEFAULT 'inbox', -- inbox | organized | trashed
    agent_visible_override INTEGER,                       -- NULL = inherit library, 0 = hidden, 1 = visible
    exif_json              TEXT NOT NULL DEFAULT '{}',
    original_abs_path      TEXT,
    trashed_at             TEXT,
    created_at             TEXT NOT NULL,
    updated_at             TEXT NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_media_assets_abs_path
    ON media_assets (abs_path);
CREATE INDEX IF NOT EXISTS idx_media_assets_lib_status
    ON media_assets (library_id, triage_status, taken_at DESC, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_media_assets_space_status
    ON media_assets (space, triage_status, taken_at DESC, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_media_assets_sha256
    ON media_assets (sha256);

CREATE VIRTUAL TABLE IF NOT EXISTS media_assets_fts USING fts5(
    asset_id UNINDEXED,
    space UNINDEXED,
    content_tokens
);

CREATE TABLE IF NOT EXISTS media_albums (
    id             TEXT PRIMARY KEY,
    name           TEXT NOT NULL,
    space          TEXT NOT NULL DEFAULT 'personal',
    description    TEXT NOT NULL DEFAULT '',
    cover_asset_id TEXT,
    created_at     TEXT NOT NULL,
    updated_at     TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS media_album_items (
    album_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    added_at TEXT NOT NULL,
    PRIMARY KEY (album_id, asset_id)
);

CREATE INDEX IF NOT EXISTS idx_media_album_items_asset
    ON media_album_items (asset_id);

CREATE TABLE IF NOT EXISTS media_note_links (
    doc_id     TEXT NOT NULL,
    asset_id   TEXT NOT NULL,
    raw_ref    TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    PRIMARY KEY (doc_id, asset_id)
);

CREATE INDEX IF NOT EXISTS idx_media_note_links_asset
    ON media_note_links (asset_id);

CREATE TABLE IF NOT EXISTS media_vectors (
    asset_id    TEXT PRIMARY KEY,
    model_key   TEXT NOT NULL DEFAULT '',
    dim         INTEGER NOT NULL,
    vec_blob    BLOB NOT NULL,
    updated_at  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS media_keyframes (
    id           TEXT PRIMARY KEY,
    asset_id     TEXT NOT NULL,
    timestamp_ms INTEGER NOT NULL,
    rel_path     TEXT NOT NULL,
    ocr_text     TEXT NOT NULL DEFAULT '',
    caption      TEXT NOT NULL DEFAULT '',
    created_at   TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_media_keyframes_asset
    ON media_keyframes (asset_id, timestamp_ms ASC);

CREATE TABLE IF NOT EXISTS media_ai_state (
    asset_id             TEXT PRIMARY KEY,
    status               TEXT NOT NULL DEFAULT 'pending', -- pending | indexed_local | indexed_vlm | skipped_off | error
    policy_used          TEXT NOT NULL DEFAULT 'off',
    suggested_library_id TEXT,
    suggested_reason     TEXT,
    indexed_at           TEXT,
    last_error           TEXT
);
"#;

/// Canonical memory kinds (legacy aliases `fact`/`rule`/`todo` normalize cleanly).
pub fn normalize_memory_kind(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "episodic" | "episode" | "event" => "episodic",
        "procedural" | "rule" | "procedure" | "sop" | "lesson" => "procedural",
        "semantic" | "fact" | "todo" | "preference" | "entity" => "semantic",
        _ => "semantic",
    }
}

/// Truth Priority hierarchy (higher = more authoritative):
/// tool_verified (95) > user_explicit (90) > imported_kb (85) > observed (70) > distilled_kb (65) > inferred (45)
pub fn normalize_origin_and_authority(raw: &str) -> (&'static str, i64) {
    match raw.trim().to_ascii_lowercase().as_str() {
        "tool_verified" | "verified" | "tool" => ("tool_verified", 95),
        "user_explicit" | "user" | "explicit" => ("user_explicit", 90),
        "observed" | "observation" => ("observed", 70),
        "inferred" | "model" | "hypothesis" => ("inferred", 45),
        _ => ("observed", 70),
    }
}

/// Normalize memory scope across 3 canonical layers:
/// - `user`
/// - `workspace:<slug>` (aliases `domain:<slug>` -> `workspace:<slug>`)
/// - `agent:<id>`
pub fn normalize_scope(raw: Option<&str>, fallback_agent_id: &str) -> String {
    let trimmed = raw.unwrap_or("").trim();
    if trimmed.is_empty() {
        return if fallback_agent_id.is_empty() {
            "user".to_owned()
        } else {
            format!("agent:{fallback_agent_id}")
        };
    }
    if trimmed.eq_ignore_ascii_case("user") || trimmed.eq_ignore_ascii_case("global") {
        return "user".to_owned();
    }
    if let Some(rest) = trimmed
        .strip_prefix("workspace:")
        .or_else(|| trimmed.strip_prefix("domain:"))
        .or_else(|| trimmed.strip_prefix("project:"))
    {
        let slug = rest.trim().trim_matches('/').replace('\\', "/");
        if !slug.is_empty() {
            return format!("workspace:{slug}");
        }
    }
    if let Some(rest) = trimmed.strip_prefix("agent:") {
        let id = rest.trim();
        if !id.is_empty() {
            return format!("agent:{id}");
        }
    }
    if fallback_agent_id.is_empty() {
        "user".to_owned()
    } else {
        format!("agent:{fallback_agent_id}")
    }
}

/// Build the ordered list of readable scopes for a caller context.
pub fn readable_scopes_for_context(ctx: &astmora_core::runtime::MemoryScopeContext) -> Vec<String> {
    let mut scopes = vec!["user".to_owned()];
    if let Some(ws) = ctx
        .workspace
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let norm = ws.replace('\\', "/");
        let slug = norm
            .rsplit('/')
            .find(|seg| !seg.is_empty())
            .unwrap_or(ws)
            .to_owned();
        let ws_scope = format!("workspace:{slug}");
        if !scopes.contains(&ws_scope) {
            scopes.push(ws_scope);
        }
    }
    for proj in &ctx.owned_projects {
        let clean = proj.trim().trim_matches('/').replace('\\', "/");
        if !clean.is_empty() {
            let s = format!("workspace:{clean}");
            if !scopes.contains(&s) {
                scopes.push(s);
            }
            if let Some(tail) = clean.rsplit('/').next().filter(|t| !t.is_empty()) {
                let s2 = format!("workspace:{tail}");
                if !scopes.contains(&s2) {
                    scopes.push(s2);
                }
            }
        }
    }
    if !ctx.agent_id.trim().is_empty() {
        let a = format!("agent:{}", ctx.agent_id.trim());
        if !scopes.contains(&a) {
            scopes.push(a);
        }
    }
    scopes
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MemoryCapabilities {
    #[serde(default)]
    pub supports_vector: bool,
    #[serde(default)]
    pub supports_graph: bool,
    #[serde(default)]
    pub supports_temporal: bool,
    #[serde(default)]
    pub supports_deep_recall: bool,
    #[serde(default)]
    pub supports_kb_loop: bool,
    #[serde(default)]
    pub supports_manage: bool,
    #[serde(default)]
    pub supports_export: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RecalledMemoryItem {
    pub id: String,
    pub kind: String,
    pub scope: String,
    #[serde(default)]
    pub origin: String,
    #[serde(default)]
    pub confidence: f32,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub l0_summary: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_quote: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<String>,
    #[serde(default)]
    pub score: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryRecallRequest {
    pub scope: astmora_core::runtime::MemoryScopeContext,
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_scope: Option<String>,
    #[serde(default)]
    pub include_historical: bool,
    #[serde(default = "default_recall_limit")]
    pub limit: usize,
}

fn default_recall_limit() -> usize {
    8
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryWriteRequest {
    pub scope: astmora_core::runtime::MemoryScopeContext,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_scope: Option<String>,
    #[serde(default = "default_memory_kind")]
    pub kind: String,
    pub content: String,
    #[serde(default = "default_memory_origin")]
    pub origin: String,
    #[serde(default = "default_memory_tier")]
    pub tier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_quote: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
}

fn default_memory_kind() -> String {
    "semantic".to_owned()
}

fn default_memory_origin() -> String {
    "user_explicit".to_owned()
}

fn default_memory_tier() -> String {
    "hot".to_owned()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MemoryWriteResult {
    /// Reconciliation verdict: `ADD` | `MERGE` | `SUPERSEDE` | `NOOP`.
    pub action: String,
    pub item_id: String,
    pub scope: String,
    pub kind: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EpisodeToolObservation {
    pub tool_name: String,
    pub ok: bool,
    pub summary: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EpisodeIngestPayload {
    pub agent_id: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default)]
    pub owned_projects: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    pub user_text: String,
    pub assistant_text: String,
    #[serde(default)]
    pub tool_observations: Vec<EpisodeToolObservation>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EpisodeRecord {
    pub id: String,
    pub agent_id: String,
    pub session_id: String,
    pub workspace: String,
    pub owned_projects: Vec<String>,
    pub device_id: String,
    pub user_text: String,
    pub assistant_text: String,
    pub tool_observations: Vec<EpisodeToolObservation>,
    pub status: String,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryItem {
    pub id: String,
    pub kind: String,
    pub scope: String,
    pub origin: String,
    pub authority: i64,
    pub confidence: f32,
    pub pinned: bool,
    pub hit_count: i64,
    pub valid_from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_quote: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_episode_id: Option<String>,
    pub l0_summary: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folded_into_doc: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub last_confirmed_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemorySnapshot {
    pub id: String,
    pub actor: String,
    pub op_summary: String,
    pub before_json: Value,
    pub after_json: Value,
    pub reverted: bool,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EntityNode {
    pub id: String,
    pub name: String,
    pub entity_type: String,
    pub scope: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EntityEdge {
    pub id: String,
    pub src_entity: String,
    pub relation: String,
    pub dst_entity: String,
    pub source_type: String,
    pub source_id: String,
    #[serde(default = "default_confidence_tag")]
    pub confidence_tag: String,
    pub valid_from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<String>,
}

fn default_confidence_tag() -> String {
    "EXTRACTED".to_owned()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KbCollection {
    pub id: String,
    pub name: String,
    pub description: String,
    pub scope: String,
    pub source_dir: String,
    pub readonly_imported: bool,
    pub doc_count: usize,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KbTocEntry {
    pub section_id: String,
    pub heading_path: String,
    pub level: usize,
    pub line_start: usize,
    pub line_end: usize,
    pub l0_summary: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KbDocument {
    pub id: String,
    pub collection_id: String,
    pub title: String,
    pub source_path: String,
    pub authority: String,
    pub version: i64,
    pub content_hash: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    pub l0_abstract: String,
    pub l1_overview: String,
    pub toc: Vec<KbTocEntry>,
    pub derived_from: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub starred: bool,
    #[serde(default)]
    pub pinned: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KbSection {
    pub id: String,
    pub doc_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_section_id: Option<String>,
    pub heading_path: String,
    pub level: usize,
    pub ord: usize,
    pub l0_summary: String,
    pub content: String,
    pub line_start: usize,
    pub line_end: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LoopConflict {
    pub id: String,
    pub kind: String,
    pub memory_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_mem_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_id: Option<String>,
    pub summary: String,
    pub status: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KbGap {
    pub id: String,
    pub scope: String,
    pub query: String,
    pub miss_count: i64,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EngineStats {
    pub active_memories: usize,
    pub historical_memories: usize,
    pub pinned_memories: usize,
    pub pending_episodes: usize,
    pub total_episodes: usize,
    pub entity_count: usize,
    pub active_edges: usize,
    pub kb_collections: usize,
    pub kb_active_docs: usize,
    pub kb_distilled_docs: usize,
    pub kb_needs_review_docs: usize,
    pub kb_sections: usize,
    pub open_conflicts: usize,
    pub open_gaps: usize,
    pub media_inbox_count: usize,
    pub media_total_assets: usize,
    pub media_albums: usize,
    pub media_libraries: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UnifiedTagStat {
    pub tag: String,
    pub doc_count: usize,
    pub media_count: usize,
    pub total: usize,
}
