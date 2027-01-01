use std::{io::SeekFrom, path::PathBuf, sync::Arc, time::Duration};

use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;
use uuid::Uuid;

use astmora_core::{
    domain::{default_vault_dir, read_vault_path_config, write_vault_path_config, VaultPathConfig},
    memory::{
        MemoryEmbedder, MemoryKind, MemoryScope, MemoryStore, MemoryTier, MemoryWriteOptions,
    },
    runtime::{
        KnowledgeCapabilities, KnowledgeSearchRequest, KnowledgeSectionRequest,
        KnowledgeTreeRequest, MemoryScopeContext, PreTurnRecallRequest,
    },
};

use super::{
    agents::{MindAgentTeam, MindChatRequest},
    doc_vault,
    evals::run_eval_suite,
    schema::{
        EpisodeIngestPayload, MemoryCapabilities, MemoryRecallRequest, MemoryWriteRequest,
    },
    experiences::{
        ExperienceFilter, ExperienceRecallQuery, ExperienceService, UpsertExperienceReq,
    },
    maintenance::EnduranceService,
    media::{
        BatchTriageReq, CreateExternalLibraryReq, MediaListFilter, OrganizeAssetReq,
        UpdateAssetReq, UpdateLibraryReq,
    },
    media_ai::{analyze_media_asset, analyze_pending_media},
    media_vault,
    session_sync::SessionSyncService,
    store::MindStore,
    vault_layout,
    watcher::MediaVaultWatcher,
};

#[derive(Clone)]
pub struct MemoryServerState {
    pub store: MindStore,
    pub team: Arc<MindAgentTeam>,
    pub core_memory: MemoryStore,
    pub core_embedder: MemoryEmbedder,
    pub auth_token: Option<String>,
    pub data_dir: PathBuf,
    pub workspace_root: PathBuf,
    pub vault_root: PathBuf,
    pub watcher: Option<MediaVaultWatcher>,
    pub session_sync: Option<SessionSyncService>,
    pub experiences: ExperienceService,
    pub endurance: Option<EnduranceService>,
}

fn check_auth(
    state: &MemoryServerState,
    headers: &HeaderMap,
) -> Result<(), (StatusCode, Json<Value>)> {
    let Some(expected) = state.auth_token.as_deref().filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    if bearer_token_matches(headers, expected) {
        Ok(())
    } else {
        Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "unauthorized" })),
        ))
    }
}

/// Constant-time bearer token check (no early-exit string comparison => no timing side channel).
fn bearer_token_matches(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(str::trim)
        .map(|token| crate::files_ext::store::constant_time_str_eq(token, expected))
        .unwrap_or(false)
}

/// Constant-time `?token=` check for media streaming endpoints.
fn media_query_token_matches(query_token: Option<&str>, expected: &str) -> bool {
    query_token
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|qt| crate::files_ext::store::constant_time_str_eq(qt, expected))
        .unwrap_or(false)
}

fn api_err(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "ok": false, "error": msg.into() })))
}

const MAX_MEDIA_UPLOAD_FILE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_MEDIA_UPLOAD_FILES: usize = 200;
const MAX_MULTIPART_TEXT_FIELD_BYTES: usize = 64 * 1024;
const MEDIA_IMAGE_CACHE_CONTROL: &str = "private, max-age=86400";

/// Overflow-safe byte budget check for streamed uploads.
fn upload_bytes_exceed_cap(current: u64, add: u64, cap: u64) -> bool {
    current.saturating_add(add) > cap
}

/// RAII guard that removes a staged temp file unless explicitly defused after a successful commit.
struct StagedTempGuard {
    path: PathBuf,
    armed: bool,
}

impl StagedTempGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn path(&self) -> &std::path::Path {
        &self.path
    }

    fn defuse(&mut self) {
        self.armed = false;
    }
}

impl Drop for StagedTempGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Bounded read for non-file multipart fields (never buffers an unbounded `field.text()`).
async fn read_bounded_text_field(
    field: &mut axum::extract::multipart::Field<'_>,
    cap: usize,
) -> Result<String, (StatusCode, Json<Value>)> {
    let mut buf = Vec::new();
    while let Some(chunk) = field.chunk().await.map_err(|e| {
        api_err(
            StatusCode::BAD_REQUEST,
            format!("multipart read error: {e}"),
        )
    })? {
        if buf.len().saturating_add(chunk.len()) > cap {
            return Err(api_err(
                StatusCode::PAYLOAD_TOO_LARGE,
                "multipart text field exceeds size limit",
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    String::from_utf8(buf).map_err(|_| {
        api_err(
            StatusCode::BAD_REQUEST,
            "multipart text field is not valid UTF-8",
        )
    })
}

struct StagedUpload {
    guard: StagedTempGuard,
    filename: String,
    sha256: String,
    size_bytes: u64,
}

struct StagedMultipartForm {
    staged: Vec<StagedUpload>,
    library_id: Option<String>,
    album_id: Option<String>,
    title: Option<String>,
    caption: Option<String>,
}

/// Streams every multipart file part straight to a guarded temp file (hash + size caps enforced),
/// so any later error path leaves zero temp files behind.
async fn stage_multipart_uploads(
    multipart: &mut Multipart,
    tmp_dir: &std::path::Path,
) -> Result<StagedMultipartForm, (StatusCode, Json<Value>)> {
    let _ = std::fs::create_dir_all(tmp_dir);
    let mut form = StagedMultipartForm {
        staged: Vec::new(),
        library_id: None,
        album_id: None,
        title: None,
        caption: None,
    };

    while let Some(mut field) = multipart.next_field().await.map_err(|e| {
        api_err(
            StatusCode::BAD_REQUEST,
            format!("multipart read error: {e}"),
        )
    })? {
        let field_name = field.name().unwrap_or("").to_owned();
        let file_name_opt = field.file_name().map(str::to_owned);

        if let Some(orig_name) = file_name_opt {
            if form.staged.len() >= MAX_MEDIA_UPLOAD_FILES {
                return Err(api_err(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "too many files in a single upload",
                ));
            }
            let tmp_path = tmp_dir.join(format!("up_{}.tmp", Uuid::new_v4().simple()));
            let guard = StagedTempGuard::new(tmp_path);
            let mut out_file = tokio::fs::File::create(guard.path()).await.map_err(|e| {
                api_err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("create tmp upload: {e}"),
                )
            })?;
            let mut hasher = Sha256::new();
            let mut size_bytes = 0u64;

            while let Some(chunk) = field.chunk().await.map_err(|e| {
                api_err(
                    StatusCode::BAD_REQUEST,
                    format!("upload stream interrupted: {e}"),
                )
            })? {
                if upload_bytes_exceed_cap(
                    size_bytes,
                    chunk.len() as u64,
                    MAX_MEDIA_UPLOAD_FILE_BYTES,
                ) {
                    drop(out_file);
                    return Err(api_err(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "uploaded file exceeds the 4GB limit",
                    ));
                }
                hasher.update(&chunk);
                size_bytes += chunk.len() as u64;
                out_file.write_all(&chunk).await.map_err(|e| {
                    api_err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("write tmp upload: {e}"),
                    )
                })?;
            }
            out_file.flush().await.map_err(|e| {
                api_err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("flush tmp upload: {e}"),
                )
            })?;
            drop(out_file);

            if size_bytes == 0 {
                continue;
            }
            let digest = hasher.finalize();
            let mut sha256 = String::with_capacity(digest.len() * 2);
            for b in digest {
                use std::fmt::Write;
                let _ = write!(&mut sha256, "{b:02x}");
            }
            form.staged.push(StagedUpload {
                guard,
                filename: orig_name,
                sha256,
                size_bytes,
            });
        } else {
            let val = read_bounded_text_field(&mut field, MAX_MULTIPART_TEXT_FIELD_BYTES).await?;
            let trimmed = val.trim();
            if trimmed.is_empty() {
                continue;
            }
            match field_name.as_str() {
                "library_id" => form.library_id = Some(trimmed.to_owned()),
                "album_id" => form.album_id = Some(trimmed.to_owned()),
                "title" => form.title = Some(trimmed.to_owned()),
                "caption" => form.caption = Some(trimmed.to_owned()),
                _ => {}
            }
        }
    }

    Ok(form)
}

pub fn library_router(state: MemoryServerState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/capabilities", get(capabilities))
        .route("/mcp", post(super::mcp_server::handle_library_mcp))
        .route("/reindex-vectors", post(reindex_vectors))
        .route("/rebuild-from-disk", post(rebuild_all_from_disk))
        .route("/vault/templates", get(list_vault_templates_handler))
        .route("/vault/projects", post(create_vault_project_handler))
        .route(
            "/vault/config",
            get(get_vault_config_handler).put(update_vault_config_handler),
        )
        .route("/maintenance/status", get(maintenance_status))
        .route("/maintenance/run-now", post(maintenance_run_now))
        .route("/ingest-workspace-file", post(ingest_workspace_file))
        .route("/sessions/status", get(sessions_sync_status))
        .route("/sessions/sync", post(sessions_sync_trigger))
        // Multi-Dimensional Experiences (MD SSOT + Problem-Side Vector + Specificity Recall)
        .route(
            "/experiences",
            get(list_experiences).post(upsert_experience),
        )
        .route("/experiences/recall", post(recall_experiences))
        .route("/experiences/rebuild", post(rebuild_experiences))
        .route(
            "/experiences/{id}",
            get(get_experience)
                .put(put_experience)
                .delete(delete_experience),
        )
        // Unified Core Agent Memory (Markdown SSOT: .data/memory-vault/scopes/*.md + SQLite/2560d Vector Index)
        .route(
            "/core-memory/items",
            get(core_list_memories).post(core_write_memory),
        )
        .route("/core-memory/items/{id}", delete(core_forget_memory))
        .route("/core-memory/items/{id}/pin", post(core_pin_memory))
        .route(
            "/core-memory/items/{id}/tags",
            patch(core_update_memory_tags),
        )
        .route(
            "/core-memory/items/{id}/promote-experience",
            post(core_promote_memory_to_experience),
        )
        .route("/core-memory/recall", post(core_recall_memories))
        .route("/core-memory/stats", get(core_memory_stats))
        .route("/core-memory/vault", get(core_memory_vault_list))
        .route(
            "/core-memory/vault/rebuild",
            post(core_memory_vault_rebuild),
        )
        .route(
            "/core-memory/vault/sync-from-disk",
            post(core_memory_vault_sync_from_disk),
        )
        .route(
            "/core-memory/vault/{*path}",
            get(core_memory_vault_read).put(core_memory_vault_write),
        )
        // Legacy internal Memory / Graph / Loop endpoints
        .route("/memory/core-block", post(memory_core_block))
        .route("/memory/pre-turn", post(memory_pre_turn))
        .route("/memory/recall", post(memory_recall))
        .route("/memory/deep-recall", post(memory_deep_recall))
        .route("/memory/write", post(memory_write))
        .route("/memory/ingest", post(memory_ingest))
        .route("/memory/items", get(list_memories))
        .route("/memory/items/{id}", get(get_memory))
        .route("/memory/items/{id}", delete(delete_memory))
        .route("/memory/items/{id}/pin", post(pin_memory))
        .route(
            "/memory/items/{id}/promote-scope",
            post(promote_memory_scope),
        )
        .route("/memory/core-blocks", get(list_core_blocks))
        .route("/memory/recall-debug", post(memory_recall_debug))
        .route("/memory/snapshots", get(list_snapshots))
        .route("/memory/snapshots/{id}/undo", post(undo_snapshot))
        .route("/memory/episodes", get(list_episodes))
        .route("/memory/graph", get(graph_neighbors))
        // Interactive Knowledge Graph, Topology, Impact Ripple, Story & Backlinks
        .route("/graph/overview", get(graph_overview))
        .route("/graph/report", get(graph_report))
        .route("/graph/impact", post(graph_impact))
        .route("/graph/story", get(graph_story))
        .route("/graph/backlinks", get(graph_backlinks))
        // Interactive Multi-Turn AI Chat Panel (Grounded + Cited + Closed Loop)
        .route("/chat", post(mind_chat))
        .route("/tags", get(list_unified_tags))
        // Knowledge Base Management
        .route(
            "/kb/collections",
            get(list_collections).post(create_collection),
        )
        .route("/kb/collections-summary", post(kb_collections_summary))
        .route("/kb/documents", get(list_documents).post(ingest_document))
        .route(
            "/kb/documents/{id}",
            get(get_document)
                .patch(patch_document)
                .delete(delete_document),
        )
        .route("/kb/documents/{id}/raw", get(get_document_raw))
        .route(
            "/kb/documents/{id}/mark-reviewed",
            post(mark_document_reviewed),
        )
        .route("/kb/wikilink/convert", post(kb_convert_wikilink))
        .route("/kb/upload", post(kb_upload_files))
        .route("/kb/sync-dir", post(sync_directory))
        .route("/kb/tree", post(kb_tree))
        .route("/kb/search", post(kb_search))
        .route("/kb/pre-turn", post(kb_pre_turn))
        .route("/kb/section", post(kb_read_section))
        .route("/kb/deep-research", post(kb_deep_research))
        .route("/kb/gaps", get(list_kb_gaps))
        // Knowledge Loop & Governance
        .route("/loop/status", get(loop_status))
        .route("/loop/suggestions", get(loop_suggestions))
        .route("/loop/run", post(loop_run))
        .route("/loop/promote", post(loop_promote))
        .route("/loop/conflicts", get(list_conflicts))
        .route("/loop/conflicts/{id}/resolve", post(resolve_conflict))
        .route("/loop/export-wiki", post(export_wiki))
        .route("/evals/run", post(run_evals_endpoint))
        // Media Vault, Unified Inbox, Albums, External Mounts & HTTP 206 MP4 Range Streaming
        .route("/media/vault", get(media_vault_summary))
        .route(
            "/media/libraries",
            get(media_list_libraries).post(media_create_library),
        )
        .route(
            "/media/libraries/{id}",
            patch(media_update_library).delete(media_delete_library),
        )
        .route("/media/libraries/{id}/scan", post(media_scan_library))
        .route(
            "/media/upload",
            post(media_upload).layer(DefaultBodyLimit::max(
                std::env::var("ASTMORA_MEDIA_UPLOAD_MAX_BYTES")
                    .ok()
                    .and_then(|s| s.trim().parse::<usize>().ok())
                    .filter(|&n| n >= 1024 * 1024)
                    .unwrap_or(512 * 1024 * 1024),
            )),
        )
        .route("/media/assets", get(media_list_assets))
        .route("/media/search", get(media_hybrid_search))
        .route("/media/analyze-pending", post(media_analyze_pending))
        .route("/media/watcher/sync-all", post(media_watcher_sync_all))
        .route("/media/resolve", get(media_resolve_ref))
        .route(
            "/media/assets/{id}",
            get(media_get_asset)
                .patch(media_update_asset)
                .delete(media_trash_asset),
        )
        .route("/media/assets/{id}/analyze", post(media_analyze_single))
        .route(
            "/media/assets/{id}/keyframes/{kf_id}",
            get(media_serve_keyframe),
        )
        .route("/media/assets/{id}/organize", post(media_organize_asset))
        .route("/media/assets/{id}/restore", post(media_restore_asset))
        .route("/media/assets/{id}/purge", post(media_purge_asset))
        .route("/media/assets/{id}/to-note", post(media_convert_to_note))
        .route("/media/assets/{id}/file", get(media_stream_file))
        .route("/media/assets/{id}/thumb", get(media_serve_thumb))
        .route("/media/triage/batch", post(media_batch_triage))
        .route(
            "/media/albums",
            get(media_list_albums).post(media_create_album),
        )
        .route("/media/albums/{id}", delete(media_delete_album))
        .route("/media/albums/{id}/items", post(media_album_items))
        .with_state(state)
}

async fn health(State(state): State<MemoryServerState>) -> impl IntoResponse {
    let stats = state.store.stats().ok();
    let core_stats = state.core_memory.stats().ok();
    let reranker = state.store.reranker();
    Json(json!({
        "ok": true,
        "service": "astmora-library",
        "version": env!("CARGO_PKG_VERSION"),
        "embedder": state.store.embedder().mode_label(),
        "core_embedder_enabled": state.core_embedder.is_enabled(),
        "reranker_enabled": reranker.is_enabled(),
        "reranker_model": reranker.model(),
        "llm_configured": state.team.llm_configured(),
        "llm_model": state.team.llm_model(),
        "stats": stats,
        "core_memory_stats": core_stats,
    }))
}

async fn capabilities(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    Ok(Json(json!({
        "memory": MemoryCapabilities {
            supports_vector: true,
            supports_graph: true,
            supports_temporal: true,
            supports_deep_recall: true,
            supports_kb_loop: true,
            supports_manage: true,
            supports_export: true,
        },
        "knowledge": KnowledgeCapabilities {
            supports_vector: true,
            supports_toc: true,
            supports_deep_research: true,
            supports_sync_dir: true,
            supports_memory_loop: true,
        },
        "agents": state.team.roster(),
    })))
}

async fn memory_core_block(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(ctx): Json<MemoryScopeContext>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let block = state
        .store
        .render_core_block_for_context(&ctx)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "core_block": block })))
}

async fn memory_pre_turn(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(req): Json<PreTurnRecallRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let items = state
        .store
        .pre_turn_recall(&req)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "items": items })))
}

async fn memory_recall(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(req): Json<MemoryRecallRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let items = state
        .store
        .recall_memories(&req)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "items": items })))
}

#[derive(Deserialize)]
struct DeepRecallBody {
    #[serde(flatten)]
    req: MemoryRecallRequest,
    #[serde(default = "default_true")]
    use_llm: bool,
}

fn default_true() -> bool {
    true
}

async fn memory_deep_recall(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<DeepRecallBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let synthesis = state
        .team
        .deep_recall(&body.req, body.use_llm)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "synthesis": synthesis })))
}

async fn memory_write(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(req): Json<MemoryWriteRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let actor = if req.scope.agent_id.trim().is_empty() {
        "api"
    } else {
        req.scope.agent_id.as_str()
    };
    let result = state
        .store
        .write_memory_reconciled(&req, None, actor, None)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!(result)))
}

async fn memory_ingest(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(payload): Json<EpisodeIngestPayload>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let ep = state
        .store
        .ingest_episode(&payload)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true, "episode": ep })))
}

#[derive(Deserialize)]
struct ListMemoriesQuery {
    scope: Option<String>,
    #[serde(default)]
    include_historical: bool,
    #[serde(default = "default_list_limit")]
    limit: usize,
}

fn default_list_limit() -> usize {
    100
}

async fn list_memories(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Query(q): Query<ListMemoriesQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let items = state
        .store
        .list_memories(q.scope.as_deref(), q.include_historical, q.limit)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "items": items })))
}

async fn get_memory(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let item = state
        .store
        .get_memory(&id)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .ok_or_else(|| api_err(StatusCode::NOT_FOUND, format!("memory `{id}` not found")))?;
    Ok(Json(json!({ "item": item })))
}

async fn delete_memory(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let cascaded = state
        .store
        .forget_memory(&id, "user-ui")
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "memory_id": id,
        "cascaded_kb_docs_marked_review": cascaded
    })))
}

#[derive(Deserialize)]
struct PinBody {
    pinned: bool,
}

async fn pin_memory(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<PinBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let item = state
        .store
        .set_memory_pinned(&id, body.pinned)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "item": item })))
}

#[derive(Deserialize)]
struct PromoteScopeBody {
    target_scope: String,
}

async fn promote_memory_scope(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<PromoteScopeBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let item = state
        .store
        .promote_memory_scope(&id, &body.target_scope, "user-ui")
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "item": item })))
}

#[derive(Deserialize)]
struct LimitQuery {
    #[serde(default = "default_snap_limit")]
    limit: usize,
    status: Option<String>,
}

fn default_snap_limit() -> usize {
    50
}

async fn list_snapshots(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Query(q): Query<LimitQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let snapshots = state
        .store
        .list_snapshots(q.limit)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "snapshots": snapshots })))
}

async fn undo_snapshot(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let out = state
        .store
        .undo_snapshot(&id)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(out))
}

async fn list_episodes(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Query(q): Query<LimitQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let episodes = state
        .store
        .list_episodes(q.status.as_deref(), q.limit)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "episodes": episodes })))
}

#[derive(Deserialize)]
struct GraphQuery {
    entity: String,
    #[serde(default = "default_graph_limit")]
    limit: usize,
}

fn default_graph_limit() -> usize {
    20
}

async fn graph_neighbors(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Query(q): Query<GraphQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let out = state
        .store
        .graph_neighbors(&q.entity, q.limit)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(out))
}

async fn list_collections(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let collections = state
        .store
        .list_collections(None)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "collections": collections })))
}

#[derive(Deserialize)]
struct CreateCollectionBody {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default = "default_user_scope")]
    scope: String,
    #[serde(default)]
    source_dir: String,
    #[serde(default)]
    readonly_imported: bool,
}

fn default_user_scope() -> String {
    "user".to_owned()
}

async fn create_collection(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<CreateCollectionBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let col = state
        .store
        .ensure_collection(
            &body.id,
            &body.name,
            &body.description,
            &body.scope,
            &body.source_dir,
            body.readonly_imported,
        )
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "collection": col })))
}

async fn kb_collections_summary(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(ctx): Json<MemoryScopeContext>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let summary = state
        .store
        .mounted_collections_summary(&ctx)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "summary": summary })))
}

#[derive(Deserialize)]
struct ListDocsQuery {
    collection_id: Option<String>,
    exclude_collections: Option<String>,
    status: Option<String>,
    authority: Option<String>,
    starred: Option<bool>,
    pinned: Option<bool>,
    tags: Option<String>,
    tag_mode: Option<String>,
    q: Option<String>,
    sort: Option<String>,
    #[serde(default = "default_list_limit")]
    limit: usize,
}

async fn list_documents(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Query(q): Query<ListDocsQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let include_superseded = q
        .status
        .as_deref()
        .is_some_and(|s| s == "superseded" || s == "all");
    let excluded: Vec<String> = q
        .exclude_collections
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw| {
            raw.split(',')
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let has_post_filters = q
        .status
        .as_deref()
        .is_some_and(|s| !s.is_empty() && s != "all")
        || q.authority
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty() && s.trim() != "all")
        || q.starred == Some(true)
        || q.pinned == Some(true)
        || q.tags.as_deref().is_some_and(|s| !s.trim().is_empty())
        || q.q.as_deref().is_some_and(|s| !s.trim().is_empty())
        || matches!(q.sort.as_deref(), Some("created" | "title"));
    let sql_limit = if has_post_filters {
        q.limit.max(2000).min(5000)
    } else {
        q.limit.clamp(1, 5000)
    };
    let mut documents = state
        .store
        .list_documents_filtered(
            q.collection_id.as_deref(),
            &excluded,
            include_superseded,
            sql_limit,
        )
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if let Some(st) = q.status.as_deref().filter(|s| !s.is_empty() && *s != "all") {
        documents.retain(|d| d.status == st);
    }
    if let Some(auth) = q
        .authority
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all")
    {
        documents.retain(|d| d.authority == auth);
    }
    if q.starred == Some(true) {
        documents.retain(|d| d.starred);
    }
    if q.pinned == Some(true) {
        documents.retain(|d| d.pinned);
    }
    if let Some(raw_tags) = q.tags.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let req_tags: Vec<String> = raw_tags
            .split(',')
            .map(|s| s.trim().trim_start_matches('#').trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        if !req_tags.is_empty() {
            let mode_or = q
                .tag_mode
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case("or"));
            documents.retain(|d| {
                let lower_tags: Vec<String> =
                    d.tags.iter().map(|t| t.trim().to_lowercase()).collect();
                if mode_or {
                    req_tags.iter().any(|rt| lower_tags.iter().any(|t| t == rt))
                } else {
                    req_tags.iter().all(|rt| lower_tags.iter().any(|t| t == rt))
                }
            });
        }
    }
    if let Some(kw) = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let needle = kw.to_lowercase();
        documents.retain(|d| {
            d.title.to_lowercase().contains(&needle)
                || d.l0_abstract.to_lowercase().contains(&needle)
                || d.source_path.to_lowercase().contains(&needle)
                || d.tags.iter().any(|t| t.to_lowercase().contains(&needle))
        });
    }
    match q.sort.as_deref().unwrap_or("updated") {
        "created" => documents.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.created_at.cmp(&a.created_at))
        }),
        "title" => documents.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
        }),
        _ => documents.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        }),
    }
    documents.truncate(q.limit);
    Ok(Json(json!({ "documents": documents })))
}

#[derive(Deserialize)]
struct IngestDocBody {
    collection_id: String,
    #[serde(default)]
    source_path: String,
    title: String,
    content: String,
    #[serde(default = "default_imported")]
    authority: String,
    #[serde(default)]
    derived_from: Vec<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    starred: Option<bool>,
    #[serde(default)]
    pinned: Option<bool>,
}

fn default_imported() -> String {
    "imported".to_owned()
}

async fn ingest_document(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<IngestDocBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let canonical_source =
        doc_vault::canonical_doc_source_path(&body.collection_id, &body.title, &body.source_path);
    let mut outcome = state
        .store
        .ingest_document(
            &body.collection_id,
            &body.title,
            &body.content,
            &canonical_source,
            &body.authority,
            &body.derived_from,
        )
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    if body.tags.is_some() || body.starred.is_some() || body.pinned.is_some() {
        let updated = state
            .store
            .update_document_meta(
                &outcome.document.id,
                None,
                None,
                body.tags,
                body.starred,
                body.pinned,
            )
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
        outcome.document = updated;
    }
    let _ = doc_vault::write_doc_to_disk(&state.data_dir, &outcome.document, &body.content);
    Ok(Json(json!({ "ok": true, "outcome": outcome })))
}

#[derive(Deserialize)]
struct PatchDocBody {
    title: Option<String>,
    collection_id: Option<String>,
    tags: Option<Vec<String>>,
    starred: Option<bool>,
    pinned: Option<bool>,
}

async fn patch_document(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<PatchDocBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let doc = state
        .store
        .update_document_meta(
            &id,
            body.title.as_deref(),
            body.collection_id.as_deref(),
            body.tags,
            body.starred,
            body.pinned,
        )
        .map_err(|e| {
            let status = if e.contains("not found") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            api_err(status, e)
        })?;
    if let Ok(Some((_, raw))) = state.store.get_document_raw(&doc.id) {
        let _ = doc_vault::write_doc_to_disk(&state.data_dir, &doc, &raw);
    }
    Ok(Json(json!({ "ok": true, "document": doc })))
}

async fn delete_document(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let prev_doc = state.store.get_document(&id).ok().flatten();
    state.store.delete_document(&id).map_err(|e| {
        let status = if e.contains("not found") {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::BAD_REQUEST
        };
        api_err(status, e)
    })?;
    if let Some(doc) = prev_doc {
        doc_vault::remove_doc_from_disk(&state.data_dir, &doc);
    }
    Ok(Json(json!({ "ok": true })))
}

async fn list_unified_tags(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let kb_media_tags = state
        .store
        .list_unified_tags()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let mem_tags = state.core_memory.list_tag_counts().unwrap_or_default();

    let mut merged: std::collections::BTreeMap<String, (String, usize, usize, usize)> =
        std::collections::BTreeMap::new();
    let is_system_tag = |tag: &str| -> bool {
        let low = tag.trim().to_lowercase();
        low.starts_with("agent:")
            || low.starts_with("project:")
            || low.starts_with("skill:")
            || low.starts_with("kind:")
            || matches!(
                tag.trim(),
                "智能体会话" | "实战经验" | "子任务" | "对话窗口" | "主会话"
            )
    };
    for t in kb_media_tags {
        if is_system_tag(&t.tag) {
            continue;
        }
        let key = t.tag.to_lowercase();
        merged.insert(key, (t.tag, t.doc_count, t.media_count, 0));
    }
    for (tag, count) in mem_tags {
        if is_system_tag(&tag) {
            continue;
        }
        let key = tag.to_lowercase();
        merged
            .entry(key)
            .and_modify(|e| e.3 += count)
            .or_insert((tag, 0, 0, count));
    }
    let mut tags: Vec<Value> = merged
        .into_values()
        .map(|(tag, doc_count, media_count, memory_count)| {
            json!({
                "tag": tag,
                "doc_count": doc_count,
                "media_count": media_count,
                "memory_count": memory_count,
                "total": doc_count + media_count + memory_count,
            })
        })
        .collect();
    tags.sort_by(|a, b| {
        b["total"]
            .as_u64()
            .cmp(&a["total"].as_u64())
            .then_with(|| a["tag"].as_str().cmp(&b["tag"].as_str()))
    });
    Ok(Json(json!({ "tags": tags })))
}

async fn get_document(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let doc = state
        .store
        .get_document(&id)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .ok_or_else(|| api_err(StatusCode::NOT_FOUND, format!("document `{id}` not found")))?;
    let sec = state
        .store
        .read_kb_section(&KnowledgeSectionRequest {
            doc_id: id,
            section_id: None,
            heading_query: None,
        })
        .ok();
    Ok(Json(json!({ "document": doc, "initial_section": sec })))
}

#[derive(Deserialize)]
struct SyncDirBody {
    collection_id: String,
    dir: String,
}

async fn sync_directory(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<SyncDirBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let report = state
        .store
        .sync_directory(&body.collection_id, std::path::Path::new(&body.dir))
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "report": report })))
}

async fn kb_tree(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(req): Json<KnowledgeTreeRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let tree = state
        .store
        .browse_kb_tree(&req)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true, "tree": tree })))
}

async fn kb_search(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(req): Json<KnowledgeSearchRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let mut hits = state
        .store
        .search_kb(&req)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    // Blend native `experience_cards` semantic/FTS hits when searching globally or `experiences`
    // (experiences are no longer duplicated as mirror rows inside `kb_documents`).
    let want_exp = req.collection_id.is_none()
        || req
            .collection_id
            .as_deref()
            .is_some_and(|c| c.eq_ignore_ascii_case(super::experiences::EXPERIENCES_COLLECTION_ID));
    if want_exp && !req.query.trim().is_empty() {
        let exp_limit = req.limit.clamp(1, 6);
        let project_hint = req
            .collection_id
            .as_deref()
            .and_then(|c| c.strip_prefix("project:"))
            .map(ToOwned::to_owned);
        if let Ok(exp_hits) = state
            .experiences
            .recall(&super::experiences::ExperienceRecallQuery {
                query: req.query.clone(),
                project: project_hint,
                limit: exp_limit,
                record_hits: false,
                ..Default::default()
            })
            .await
        {
            for eh in exp_hits {
                hits.push(astmora_core::runtime::KnowledgeHit {
                    doc_id: eh.card.id.clone(),
                    collection_id: super::experiences::EXPERIENCES_COLLECTION_ID.to_owned(),
                    collection_name: format!("实战经验 · {}", eh.specificity_label),
                    title: eh.card.title.clone(),
                    authority: eh.card.status.clone(),
                    section_id: eh.card.id.clone(),
                    heading_path: eh.card.rel_path.clone(),
                    line_start: 1,
                    line_end: 1,
                    l0_summary: eh.card.solution_brief.clone(),
                    snippet: eh.card.trigger_text.clone(),
                    score: eh.score,
                    memory_caveats: Vec::new(),
                });
            }
            hits.sort_by(|a, b| b.score.total_cmp(&a.score));
            hits.truncate(req.limit.clamp(1, 40));
        }
    }
    Ok(Json(json!({ "hits": hits })))
}

async fn kb_pre_turn(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(req): Json<PreTurnRecallRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let hits = state
        .store
        .search_kb_with_options(
            &KnowledgeSearchRequest {
                scope: req.scope,
                query: req.query,
                collection_id: None,
                path_prefix: None,
                limit: req.kb_limit.clamp(1, 3),
            },
            None,
            Some(std::time::Duration::from_millis(180)),
            &[
                super::session_sync::AGENT_SESSIONS_COLLECTION_ID,
                super::experiences::EXPERIENCES_COLLECTION_ID,
            ],
        )
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "hits": hits })))
}

async fn kb_read_section(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(req): Json<KnowledgeSectionRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let content = state
        .store
        .read_kb_section(&req)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!(content)))
}

#[derive(Deserialize)]
struct DeepResearchBody {
    #[serde(flatten)]
    req: KnowledgeSearchRequest,
    #[serde(default = "default_true")]
    use_llm: bool,
}

async fn kb_deep_research(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<DeepResearchBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let report = state
        .team
        .kb_deep_research(&body.req, body.use_llm)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "report": report })))
}

async fn list_kb_gaps(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Query(q): Query<LimitQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let gaps = state
        .store
        .list_kb_gaps(q.limit)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "gaps": gaps })))
}

async fn loop_status(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let stats = state
        .store
        .stats()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({
        "ok": true,
        "embedder": state.store.embedder().mode_label(),
        "llm_configured": state.team.llm_configured(),
        "llm_model": state.team.llm_model(),
        "stats": stats,
        "agents": state.team.roster(),
    })))
}

#[derive(Deserialize, Default)]
struct LoopRunBody {
    #[serde(default = "default_true")]
    use_llm: bool,
}

async fn loop_run(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    _body: Option<Json<LoopRunBody>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let report = state
        .team
        .recompile_core_blocks_report()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true, "report": report })))
}

#[derive(Deserialize)]
struct PromoteBody {
    title: String,
    markdown: String,
    source_memory_ids: Vec<String>,
    #[serde(default = "default_true")]
    fold_source_memories: bool,
}

async fn loop_promote(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<PromoteBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let outcome = state
        .store
        .promote_memories_to_kb(
            &body.title,
            &body.source_memory_ids,
            &body.markdown,
            body.fold_source_memories,
            "user-ui",
        )
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "outcome": outcome })))
}

async fn list_conflicts(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Query(q): Query<LimitQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let conflicts = state
        .store
        .list_conflicts(q.status.as_deref())
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "conflicts": conflicts })))
}

#[derive(Deserialize)]
struct ResolveConflictBody {
    action: String,
}

async fn resolve_conflict(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<ResolveConflictBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let out = state
        .store
        .resolve_conflict(&id, &body.action, "user-ui")
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(out))
}

#[derive(Deserialize, Default)]
struct ExportWikiBody {
    out_dir: Option<String>,
}

async fn export_wiki(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    body: Option<Json<ExportWikiBody>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let out_dir = body
        .and_then(|b| b.out_dir.clone())
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| state.data_dir.join("wiki-export"));
    let report = state
        .store
        .export_llm_wiki(&out_dir)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true, "report": report })))
}

async fn run_evals_endpoint(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let report = run_eval_suite().await;
    Ok(Json(json!(report)))
}

async fn list_core_blocks(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let blocks = state
        .store
        .list_core_blocks()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "blocks": blocks })))
}

async fn memory_recall_debug(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(req): Json<MemoryRecallRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let out = state
        .store
        .recall_memories_debug(&req)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct GraphOverviewQuery {
    scope: Option<String>,
    #[serde(default)]
    include_historical: bool,
    #[serde(default = "default_overview_limit")]
    limit: usize,
}

fn default_overview_limit() -> usize {
    120
}

async fn graph_overview(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Query(q): Query<GraphOverviewQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let core_records = state
        .core_memory
        .list_records(q.scope.as_deref(), q.include_historical, q.limit)
        .unwrap_or_default();
    let mut exp_cards = state
        .experiences
        .list(&ExperienceFilter::default())
        .unwrap_or_default();
    exp_cards.truncate(q.limit.clamp(10, 200));
    let overview = state
        .store
        .graph_overview_with_core(
            q.scope.as_deref(),
            q.include_historical,
            q.limit,
            &core_records,
            &exp_cards,
        )
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!(overview)))
}

async fn graph_report(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let report = state
        .store
        .generate_mind_report()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!(report)))
}

#[derive(Deserialize)]
struct GraphImpactBody {
    target_type: String,
    target_id: String,
}

async fn graph_impact(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<GraphImpactBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let report = state
        .store
        .impact_ripple(&body.target_type, &body.target_id)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!(report)))
}

#[derive(Deserialize)]
struct StoryQuery {
    entity: String,
}

async fn graph_story(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Query(q): Query<StoryQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let story = state
        .store
        .topic_story(&q.entity)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!(story)))
}

fn default_backlink_depth() -> usize {
    2
}

#[derive(Deserialize)]
struct BacklinksQuery {
    node_type: String,
    node_id: String,
    #[serde(default = "default_backlink_depth")]
    depth: usize,
}

async fn graph_backlinks(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Query(q): Query<BacklinksQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let report = state
        .store
        .backlinks_for_node(&q.node_type, &q.node_id, q.depth)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!(report)))
}

#[derive(Deserialize)]
struct ConvertWikilinkBody {
    source_doc_id: String,
    mention_title: String,
}

async fn kb_convert_wikilink(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<ConvertWikilinkBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let doc = state
        .store
        .convert_unlinked_mention_to_wikilink(&body.source_doc_id, &body.mention_title)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "document": doc })))
}

async fn loop_suggestions(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let suggestions = state
        .store
        .list_organize_suggestions()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "suggestions": suggestions })))
}

async fn mind_chat(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<MindChatRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let resp = state
        .team
        .chat_with_mind(&body)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!(resp)))
}

async fn get_document_raw(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let (doc, raw) = state
        .store
        .get_document_raw(&id)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .ok_or_else(|| api_err(StatusCode::NOT_FOUND, format!("document `{id}` not found")))?;
    let sec = state
        .store
        .read_kb_section(&KnowledgeSectionRequest {
            doc_id: id,
            section_id: None,
            heading_query: None,
        })
        .ok();
    Ok(Json(json!({
        "document": doc,
        "raw_content": raw,
        "memory_caveats": sec.map(|s| s.memory_caveats).unwrap_or_default(),
    })))
}

async fn mark_document_reviewed(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let doc = state
        .store
        .mark_document_reviewed(&id)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "document": doc })))
}

#[derive(Deserialize)]
struct UploadFileItem {
    filename: String,
    content: String,
    #[serde(default = "default_imported")]
    authority: String,
}

#[derive(Deserialize)]
struct UploadFilesBody {
    collection_id: String,
    files: Vec<UploadFileItem>,
}

async fn kb_upload_files(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<UploadFilesBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    if body.files.is_empty() {
        return Err(api_err(StatusCode::BAD_REQUEST, "no files provided"));
    }
    let col_id = if body.collection_id.trim().is_empty() {
        "imported-docs"
    } else {
        body.collection_id.trim()
    };
    let _ = state.store.ensure_collection(
        col_id,
        if col_id == "imported-docs" {
            "导入文档库"
        } else {
            col_id
        },
        "拖拽或批量上传的权威文档集合",
        "user",
        "",
        true,
    );
    let mut imported = Vec::new();
    let mut auto_superseded = 0usize;
    let mut conflicts_opened = 0usize;
    for f in &body.files {
        let title = std::path::Path::new(&f.filename)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| f.filename.clone());
        match state
            .store
            .ingest_document(col_id, &title, &f.content, &f.filename, &f.authority, &[])
            .await
        {
            Ok(out) => {
                auto_superseded += out.auto_superseded_memories;
                conflicts_opened += out.conflicts_opened;
                imported.push(json!({
                    "id": out.document.id,
                    "title": out.document.title,
                    "unchanged": out.unchanged,
                    "version": out.document.version,
                }));
            }
            Err(e) => {
                imported.push(json!({
                    "filename": f.filename,
                    "error": e,
                }));
            }
        }
    }
    Ok(Json(json!({
        "ok": true,
        "collection_id": col_id,
        "count": imported.len(),
        "auto_superseded_memories": auto_superseded,
        "conflicts_opened": conflicts_opened,
        "results": imported,
    })))
}

// ============================================================================
// PERSONAL + WORK MEDIA VAULT, UNIFIED INBOX, ALBUMS & HTTP 206 MP4 STREAMING
// ============================================================================

fn check_media_auth(
    state: &MemoryServerState,
    headers: &HeaderMap,
    query_token: Option<&str>,
) -> Result<(), (StatusCode, Json<Value>)> {
    let Some(expected) = state.auth_token.as_deref().filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    if media_query_token_matches(query_token, expected) {
        return Ok(());
    }
    check_auth(state, headers)
}

async fn media_vault_summary(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let mut summary = state
        .store
        .media_vault_summary(&state.vault_root)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    summary.vlm_configured = state.team.llm_configured();
    summary.vlm_model = state.team.vlm_model().to_owned();
    if let Some(ref w) = state.watcher {
        let ws = w.status();
        summary.watcher_active = ws.active;
        summary.watched_dirs = ws.watched_dirs;
        summary.last_auto_sync_at = ws.last_auto_sync_at;
        summary.auto_synced_count = ws.auto_synced_count;
    }
    Ok(Json(json!(summary)))
}

async fn media_list_libraries(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let libraries = state
        .store
        .list_media_libraries()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "libraries": libraries })))
}

async fn media_create_library(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<CreateExternalLibraryReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let lib = state
        .store
        .create_external_media_library(&body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    let scan = state
        .store
        .scan_media_library(&lib.id, &state.vault_root)
        .await
        .ok();
    if let Some(ref w) = state.watcher {
        w.notify_libraries_changed();
    }
    let refreshed = state
        .store
        .get_media_library(&lib.id)
        .ok()
        .flatten()
        .unwrap_or(lib);
    Ok(Json(json!({
        "ok": true,
        "library": refreshed,
        "scan": scan,
    })))
}

async fn media_update_library(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<UpdateLibraryReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let lib = state
        .store
        .update_media_library(&id, &body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "library": lib })))
}

async fn media_delete_library(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let unmounted_assets = state
        .store
        .delete_external_media_library(&id, &state.vault_root)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    if let Some(ref w) = state.watcher {
        w.notify_libraries_changed();
    }
    Ok(Json(
        json!({ "ok": true, "unmounted_assets": unmounted_assets }),
    ))
}

async fn media_scan_library(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let report = state
        .store
        .scan_media_library(&id, &state.vault_root)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "report": report })))
}

#[derive(Deserialize, Default)]
struct MediaUploadQuery {
    library_id: Option<String>,
    album_id: Option<String>,
    title: Option<String>,
    caption: Option<String>,
}

/// Streaming multipart upload — streams chunks straight to disk while hashing SHA-256 incrementally,
/// supporting multi-GB MP4 videos and batch photo drops without buffering files in RAM!
async fn media_upload(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Query(q): Query<MediaUploadQuery>,
    mut multipart: Multipart,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;

    let mut library_id = q
        .library_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("inbox")
        .to_owned();
    let mut album_id = q.album_id.clone();
    let mut title_override = q.title.clone();
    let mut caption_override = q.caption.clone();

    let tmp_dir = super::media::media_cache_dir(&state.vault_root).join("uploads");
    let StagedMultipartForm {
        staged,
        library_id: field_library_id,
        album_id: field_album_id,
        title: field_title,
        caption: field_caption,
    } = stage_multipart_uploads(&mut multipart, &tmp_dir).await?;
    if let Some(v) = field_library_id {
        library_id = v;
    }
    if let Some(v) = field_album_id {
        album_id = Some(v);
    }
    if let Some(v) = field_title {
        title_override = Some(v);
    }
    if let Some(v) = field_caption {
        caption_override = Some(v);
    }

    if staged.is_empty() {
        return Err(api_err(StatusCode::BAD_REQUEST, "no media files uploaded"));
    }

    let mut uploaded = Vec::new();
    let mut duplicates = 0usize;
    for mut item in staged {
        match state
            .store
            .ingest_streamed_upload(
                &state.vault_root,
                item.guard.path(),
                &item.filename,
                &item.sha256,
                item.size_bytes,
                &library_id,
                album_id.as_deref(),
                title_override.as_deref(),
                caption_override.as_deref(),
            )
            .await
        {
            Ok(outcome) => {
                item.guard.defuse();
                let _ = media_vault::write_asset_sidecar(&state.data_dir, &outcome.asset);
                if outcome.duplicate_of.is_some() {
                    duplicates += 1;
                }
                uploaded.push(outcome);
            }
            Err(e) => {
                return Err(api_err(StatusCode::BAD_REQUEST, e));
            }
        }
    }

    // Fire-and-forget privacy-gated background AI/local-OCR indexing (respects library `ai_index_policy` strictly!)
    let bg_ids: Vec<String> = uploaded.iter().map(|u| u.asset.id.clone()).collect();
    if !bg_ids.is_empty() {
        let store_bg = state.store.clone();
        let team_bg = state.team.clone();
        let vault_bg = state.vault_root.clone();
        tokio::spawn(async move {
            for aid in bg_ids {
                let _ =
                    analyze_media_asset(&store_bg, &team_bg, &vault_bg, &aid, "auto", false).await;
            }
        });
    }

    Ok(Json(json!({
        "ok": true,
        "count": uploaded.len(),
        "duplicates": duplicates,
        "library_id": library_id,
        "items": uploaded,
    })))
}

async fn media_list_assets(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Query(filter): Query<MediaListFilter>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let items = state
        .store
        .list_media_assets(&filter)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "count": items.len(), "items": items })))
}

#[derive(Deserialize)]
struct ResolveMediaQuery {
    #[serde(rename = "ref")]
    raw_ref: String,
}

async fn media_resolve_ref(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Query(q): Query<ResolveMediaQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let asset = state
        .store
        .resolve_media_ref(&q.raw_ref)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "found": asset.is_some(), "asset": asset })))
}

async fn media_get_asset(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let asset = state
        .store
        .get_media_asset(&id)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .ok_or_else(|| {
            api_err(
                StatusCode::NOT_FOUND,
                format!("media asset `{id}` not found"),
            )
        })?;
    Ok(Json(json!({ "asset": asset })))
}

async fn media_update_asset(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<UpdateAssetReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let asset = state
        .store
        .update_media_asset(&id, &body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    let _ = media_vault::write_asset_sidecar(&state.data_dir, &asset);
    Ok(Json(json!({ "ok": true, "asset": asset })))
}

async fn media_organize_asset(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<OrganizeAssetReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let asset = state
        .store
        .organize_media_asset(&id, &body)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    let _ = media_vault::write_asset_sidecar(&state.data_dir, &asset);
    Ok(Json(json!({ "ok": true, "asset": asset })))
}

async fn media_trash_asset(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let asset = state
        .store
        .trash_media_asset(&id, &state.vault_root)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "asset": asset })))
}

async fn media_restore_asset(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let asset = state
        .store
        .restore_media_asset(&id)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    let _ = media_vault::write_asset_sidecar(&state.data_dir, &asset);
    Ok(Json(json!({ "ok": true, "asset": asset })))
}

async fn media_purge_asset(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    state
        .store
        .purge_media_asset(&id, &state.vault_root)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    media_vault::remove_asset_sidecar(&state.data_dir, &id);
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize, Default)]
struct MediaToNoteBody {
    collection_id: Option<String>,
    title: Option<String>,
}

async fn media_convert_to_note(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Option<Json<MediaToNoteBody>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let b = body.map(|j| j.0).unwrap_or_default();
    let doc = state
        .store
        .convert_media_to_note(&id, b.collection_id.as_deref(), b.title.as_deref())
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "document": doc })))
}

async fn media_batch_triage(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<BatchTriageReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let affected = state
        .store
        .batch_triage_media(&body, &state.vault_root)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    for aid in &body.asset_ids {
        if let Ok(Some(asset)) = state.store.get_media_asset(aid) {
            let _ = media_vault::write_asset_sidecar(&state.data_dir, &asset);
        }
    }
    Ok(Json(json!({ "ok": true, "affected": affected })))
}

#[derive(Deserialize, Default)]
struct MediaStreamQuery {
    token: Option<String>,
    download: Option<bool>,
}

fn parse_byte_range(range_hdr: &str, file_len: u64) -> Option<(u64, u64)> {
    if file_len == 0 {
        return None;
    }
    let spec = range_hdr.trim().strip_prefix("bytes=")?;
    let first_part = spec.split(',').next()?.trim();
    let (start_s, end_s) = first_part.split_once('-')?;
    if start_s.is_empty() {
        // Suffix range: bytes=-N
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = file_len.saturating_sub(suffix);
        return Some((start, file_len - 1));
    }
    let start: u64 = start_s.parse().ok()?;
    if start >= file_len {
        return None;
    }
    let end = if end_s.is_empty() {
        file_len - 1
    } else {
        end_s.parse::<u64>().ok()?.min(file_len - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

/// Injects XSS sandboxing headers on every binary media response.
fn attach_media_sandbox_headers(mut resp: Response) -> Response {
    let headers = resp.headers_mut();
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static("sandbox; default-src 'none'"),
    );
    resp
}

/// Builds a header-injection-safe `Content-Disposition` with an ASCII fallback plus RFC 5987 UTF-8 form.
fn build_content_disposition(download: bool, filename: &str) -> String {
    let cleaned: String = filename
        .chars()
        .filter(|c| !c.is_control() && *c != '/' && *c != '\\')
        .collect();
    let cleaned = cleaned.trim();
    let base = if cleaned.is_empty() { "file" } else { cleaned };
    let ascii: String = base
        .chars()
        .map(|c| {
            if c == '"' || (!c.is_ascii_graphic() && c != ' ') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let mut encoded = String::with_capacity(base.len());
    for b in base.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric()
            || matches!(
                c,
                '!' | '#' | '$' | '&' | '+' | '-' | '.' | '^' | '_' | '`' | '|' | '~'
            )
        {
            encoded.push(c);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut encoded, "%{b:02X}");
        }
    }
    let kind = if download { "attachment" } else { "inline" };
    format!("{kind}; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

fn build_media_stream_response(
    status: StatusCode,
    content_type: HeaderValue,
    disposition: &str,
    content_len: u64,
    content_range: Option<&str>,
    body: Body,
) -> Response {
    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, content_len.to_string())
        .header(header::CACHE_CONTROL, "private, max-age=3600");
    if let Some(cr) = content_range {
        builder = builder.header(header::CONTENT_RANGE, cr);
    }
    if let Ok(dv) = HeaderValue::from_str(disposition) {
        builder = builder.header(header::CONTENT_DISPOSITION, dv);
    }
    match builder.body(body) {
        Ok(resp) => attach_media_sandbox_headers(resp),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

fn build_media_image_response(bytes: Vec<u8>, content_type: HeaderValue) -> Response {
    match Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, MEDIA_IMAGE_CACHE_CONTROL)
        .body(Body::from(bytes))
    {
        Ok(resp) => attach_media_sandbox_headers(resp),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Zero-copy HTTP `206 Partial Content` Range streaming endpoint for images, PDFs, audio, and multi-GB MP4 videos.
async fn media_stream_file(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<MediaStreamQuery>,
) -> Response {
    if let Err(e) = check_media_auth(&state, &headers, q.token.as_deref()) {
        return e.into_response();
    }
    let Ok(Some((path, mime, filename))) = state.store.get_media_file_path(&id) else {
        return api_err(
            StatusCode::NOT_FOUND,
            format!("media asset `{id}` not found"),
        )
        .into_response();
    };
    let Ok(mut file) = tokio::fs::File::open(&path).await else {
        return api_err(StatusCode::NOT_FOUND, "media file missing on disk").into_response();
    };
    let Ok(meta) = file.metadata().await else {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, "cannot stat media file")
            .into_response();
    };
    if !meta.is_file() {
        return api_err(StatusCode::NOT_FOUND, "media file missing on disk").into_response();
    }
    let file_len = meta.len();

    let content_type = HeaderValue::from_str(&mime)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    let disposition = build_content_disposition(q.download.unwrap_or(false), &filename);

    if let Some(range_val) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        let Some((start, end)) = parse_byte_range(range_val, file_len) else {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{file_len}"))
                .header(header::ACCEPT_RANGES, "bytes")
                .body(Body::empty())
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
        };
        if file.seek(SeekFrom::Start(start)).await.is_err() {
            return api_err(StatusCode::INTERNAL_SERVER_ERROR, "seek failed").into_response();
        }
        let chunk_len = end - start + 1;
        let stream = ReaderStream::with_capacity(file.take(chunk_len), 64 * 1024);
        return build_media_stream_response(
            StatusCode::PARTIAL_CONTENT,
            content_type,
            &disposition,
            chunk_len,
            Some(&format!("bytes {start}-{end}/{file_len}")),
            Body::from_stream(stream),
        );
    }

    let stream = ReaderStream::with_capacity(file, 64 * 1024);
    build_media_stream_response(
        StatusCode::OK,
        content_type,
        &disposition,
        file_len,
        None,
        Body::from_stream(stream),
    )
}

#[derive(Deserialize, Default)]
struct MediaThumbQuery {
    size: Option<String>,
    token: Option<String>,
}

async fn media_serve_thumb(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<MediaThumbQuery>,
) -> Response {
    if let Err(e) = check_media_auth(&state, &headers, q.token.as_deref()) {
        return e.into_response();
    }
    let size = q.size.as_deref().unwrap_or("sm");
    let Ok(Some((path, mime))) = state
        .store
        .get_media_thumb_path(&id, size, &state.vault_root)
    else {
        return api_err(StatusCode::NOT_FOUND, "thumbnail not available").into_response();
    };
    let Ok(bytes) = tokio::fs::read(&path).await else {
        return api_err(StatusCode::NOT_FOUND, "thumbnail missing on disk").into_response();
    };
    let content_type =
        HeaderValue::from_str(&mime).unwrap_or_else(|_| HeaderValue::from_static("image/webp"));
    build_media_image_response(bytes, content_type)
}

async fn media_list_albums(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let albums = state
        .store
        .list_media_albums()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "albums": albums })))
}

#[derive(Deserialize)]
struct CreateAlbumBody {
    name: String,
    #[serde(default = "default_album_space")]
    space: String,
    #[serde(default)]
    description: String,
}

fn default_album_space() -> String {
    "personal".to_owned()
}

async fn media_create_album(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<CreateAlbumBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let album = state
        .store
        .create_media_album(&body.name, &body.space, &body.description)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "album": album })))
}

async fn media_delete_album(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    state
        .store
        .delete_media_album(&id)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct AlbumItemsBody {
    #[serde(default = "default_add_op")]
    action: String, // add | remove
    asset_ids: Vec<String>,
}

fn default_add_op() -> String {
    "add".to_owned()
}

async fn media_album_items(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<AlbumItemsBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let count = if body.action == "remove" {
        state
            .store
            .remove_assets_from_album(&id, &body.asset_ids)
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?
    } else {
        state
            .store
            .add_assets_to_album(&id, &body.asset_ids)
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?
    };
    for aid in &body.asset_ids {
        if let Ok(Some(asset)) = state.store.get_media_asset(aid) {
            let _ = media_vault::write_asset_sidecar(&state.data_dir, &asset);
        }
    }
    Ok(Json(json!({ "ok": true, "affected": count })))
}

#[derive(Deserialize, Default)]
struct MediaHybridSearchQuery {
    q: String,
    #[serde(default)]
    agent_only: Option<bool>,
    #[serde(default)]
    include_private: Option<bool>,
    #[serde(default)]
    limit: Option<usize>,
}

async fn media_hybrid_search(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Query(q): Query<MediaHybridSearchQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    // If `agent_only=true`, strictly forbid private media; otherwise respect `include_private` (default true for user UI search).
    let include_private = if q.agent_only.unwrap_or(false) {
        false
    } else {
        q.include_private.unwrap_or(true)
    };
    let hits = state
        .store
        .search_media_hybrid(&q.q, include_private, q.limit.unwrap_or(12))
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "count": hits.len(), "hits": hits })))
}

#[derive(Deserialize, Default)]
struct AnalyzeMediaBody {
    /// `"auto"` | `"local_only"` | `"cloud_vlm"`
    #[serde(default = "default_analyze_mode")]
    mode: String,
    #[serde(default)]
    allow_cloud_once: bool,
}

fn default_analyze_mode() -> String {
    "auto".to_owned()
}

async fn media_analyze_single(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Option<Json<AnalyzeMediaBody>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let b = body.map(|j| j.0).unwrap_or_default();
    let outcome = analyze_media_asset(
        &state.store,
        &state.team,
        &state.vault_root,
        &id,
        &b.mode,
        b.allow_cloud_once,
    )
    .await
    .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    if let Ok(Some(asset)) = state.store.get_media_asset(&id) {
        let _ = media_vault::write_asset_sidecar(&state.data_dir, &asset);
    }
    Ok(Json(json!({ "ok": true, "outcome": outcome })))
}

#[derive(Deserialize, Default)]
struct AnalyzePendingBody {
    limit: Option<usize>,
}

async fn media_analyze_pending(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    body: Option<Json<AnalyzePendingBody>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let limit = body.and_then(|j| j.0.limit).unwrap_or(15);
    let report = analyze_pending_media(&state.store, &state.team, &state.vault_root, limit)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let _ = media_vault::materialize_all_sidecars(&state.store, &state.data_dir);
    Ok(Json(json!({ "ok": true, "report": report })))
}

async fn media_serve_keyframe(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path((id, kf_id)): Path<(String, String)>,
    Query(q): Query<MediaThumbQuery>,
) -> Response {
    if let Err(e) = check_media_auth(&state, &headers, q.token.as_deref()) {
        return e.into_response();
    }
    let Ok(Some(path)) = state
        .store
        .get_media_keyframe_path(&id, &kf_id, &state.vault_root)
    else {
        return api_err(StatusCode::NOT_FOUND, "keyframe not found").into_response();
    };
    let Ok(bytes) = tokio::fs::read(&path).await else {
        return api_err(StatusCode::NOT_FOUND, "keyframe missing on disk").into_response();
    };
    build_media_image_response(bytes, HeaderValue::from_static("image/jpeg"))
}

async fn media_watcher_sync_all(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    if let Some(ref w) = state.watcher {
        w.notify_libraries_changed();
        let (added, updated) = w
            .sync_all_now()
            .await
            .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        return Ok(Json(json!({
            "ok": true,
            "added": added,
            "updated": updated,
            "watcher": w.status(),
        })));
    }
    // Fallback when running without spawned watcher (e.g. unit test router)
    let libs = state
        .store
        .list_media_libraries()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let mut added = 0usize;
    let mut updated = 0usize;
    for lib in libs {
        if std::path::Path::new(&lib.root_path).is_dir() {
            if let Ok(rep) = state
                .store
                .scan_media_library(&lib.id, &state.vault_root)
                .await
            {
                added += rep.added;
                updated += rep.updated;
            }
        }
    }
    Ok(Json(
        json!({ "ok": true, "added": added, "updated": updated }),
    ))
}

#[derive(Debug, Default, Deserialize)]
struct ReindexVectorsReq {
    #[serde(default)]
    force: bool,
}

async fn reindex_vectors(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    body: Option<Json<ReindexVectorsReq>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let force = body.map(|b| b.force).unwrap_or(false);
    let mut report = state
        .store
        .reindex_vectors(force)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let experiences_reindexed = state.experiences.reindex_vectors(force).await.unwrap_or(0);
    let mut core_memories_reindexed = 0usize;
    if state.core_embedder.is_enabled() {
        if let Some(probe) = state
            .core_embedder
            .embed_text_with_timeout("vector dimension probe", Duration::from_secs(6))
            .await
        {
            if !probe.is_empty() {
                let target_dim = probe.len();
                let model_key = state.core_embedder.model_key().to_owned();
                if force {
                    if let Ok(records) = state.core_memory.list_records(None, false, 5000) {
                        for rec in records {
                            if let Some(vec) = state
                                .core_embedder
                                .embed_text_with_timeout(&rec.content, Duration::from_secs(6))
                                .await
                            {
                                if state
                                    .core_memory
                                    .upsert_vector(&rec.id, &model_key, &vec)
                                    .is_ok()
                                {
                                    core_memories_reindexed += 1;
                                }
                            }
                        }
                    }
                } else {
                    for _ in 0..25 {
                        let batch = state
                            .core_memory
                            .list_active_records_needing_vector(&model_key, target_dim, 200)
                            .unwrap_or_default();
                        if batch.is_empty() {
                            break;
                        }
                        let mut progressed = 0usize;
                        for (id, content) in batch {
                            if let Some(vec) = state
                                .core_embedder
                                .embed_text_with_timeout(&content, Duration::from_secs(6))
                                .await
                            {
                                if state
                                    .core_memory
                                    .upsert_vector(&id, &model_key, &vec)
                                    .is_ok()
                                {
                                    core_memories_reindexed += 1;
                                    progressed += 1;
                                }
                            }
                        }
                        if progressed == 0 {
                            break;
                        }
                    }
                }
            }
        }
    }
    if let Some(obj) = report.as_object_mut() {
        obj.insert(
            "experiences_reindexed".to_owned(),
            json!(experiences_reindexed),
        );
        obj.insert(
            "core_memories_reindexed".to_owned(),
            json!(core_memories_reindexed),
        );
    }
    Ok(Json(report))
}

#[derive(Debug, Default, Deserialize)]
struct CoreMemoryListQuery {
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    include_historical: bool,
    #[serde(default = "default_core_mem_limit")]
    limit: usize,
}

fn default_core_mem_limit() -> usize {
    200
}

async fn core_list_memories(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Query(q): Query<CoreMemoryListQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let records = state
        .core_memory
        .list_records(q.scope.as_deref(), q.include_historical, q.limit)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let stats = state.core_memory.stats().ok();
    Ok(Json(json!({
        "ok": true,
        "records": records,
        "stats": stats,
    })))
}

#[derive(Debug, Deserialize)]
struct CoreWriteMemoryReq {
    #[serde(default = "default_core_scope")]
    scope: String,
    #[serde(default = "default_core_kind")]
    kind: String,
    #[serde(default = "default_core_tier")]
    tier: String,
    content: String,
    #[serde(default)]
    pinned: Option<bool>,
    #[serde(default)]
    supersede_id: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
}

fn default_core_scope() -> String {
    "user".to_owned()
}
fn default_core_kind() -> String {
    "fact".to_owned()
}
fn default_core_tier() -> String {
    "hot".to_owned()
}

async fn core_write_memory(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<CoreWriteMemoryReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let scope = MemoryScope::parse(&body.scope)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e.to_string()))?;
    let kind = MemoryKind::parse(&body.kind);
    let tier = MemoryTier::parse(&body.tier);
    let opts = MemoryWriteOptions {
        pinned: body.pinned,
        supersede_id: body
            .supersede_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        origin: Some("manual".to_owned()),
        tags: body.tags.clone(),
        ..Default::default()
    };
    let had_no_supersede = opts.supersede_id.is_none();
    let (record, action, superseded_id) = state
        .core_memory
        .write_memory_with_options(&scope, kind, &body.content, tier, opts)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e.to_string()))?;

    let mut similar_existing = Vec::new();
    if (action == "ADD" || action == "SUPERSEDE") && state.core_embedder.is_enabled() {
        let model_key = state.core_embedder.model_key().to_owned();
        if let Some(vec) = state
            .core_embedder
            .embed_text_with_timeout(&record.content, Duration::from_millis(600))
            .await
        {
            if action == "ADD" && had_no_supersede {
                similar_existing = state
                    .core_memory
                    .find_similar_active(
                        &scope,
                        &record.content,
                        Some((&model_key, &vec)),
                        Some(&record.id),
                        3,
                    )
                    .unwrap_or_default();
            }
            let _ = state
                .core_memory
                .upsert_vector(&record.id, &model_key, &vec);
        }
    }
    let _ = state.core_memory.materialize_vault();
    Ok(Json(json!({
        "ok": true,
        "action": action,
        "superseded_id": superseded_id,
        "record": record,
        "similar_existing": similar_existing,
    })))
}

async fn core_forget_memory(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let forgotten = state
        .core_memory
        .forget_memory(&id, None)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let _ = state.core_memory.materialize_vault();
    Ok(Json(json!({
        "ok": true,
        "forgotten": forgotten.is_some(),
        "record": forgotten,
    })))
}

#[derive(Debug, Deserialize)]
struct CorePinReq {
    pinned: bool,
}

async fn core_pin_memory(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<CorePinReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let updated = state
        .core_memory
        .set_record_pinned(&id, body.pinned)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| api_err(StatusCode::NOT_FOUND, format!("memory '{id}' not found")))?;
    let _ = state.core_memory.materialize_vault();
    Ok(Json(json!({
        "ok": true,
        "record": updated,
    })))
}

#[derive(Debug, Deserialize)]
struct CoreRecallReq {
    query: String,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    include_historical: bool,
    #[serde(default = "default_recall_limit")]
    limit: usize,
}

fn default_recall_limit() -> usize {
    12
}

async fn core_recall_memories(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<CoreRecallReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let scopes = body
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| vec![s.to_owned()]);
    let qvec = if state.core_embedder.is_enabled() && !body.query.trim().is_empty() {
        state
            .core_embedder
            .embed_query_with_timeout(&body.query, Duration::from_millis(1200))
            .await
    } else {
        None
    };
    let model_key = state.core_embedder.model_key().to_owned();
    let qvec_ref = qvec.as_deref().map(|v| (model_key.as_str(), v));
    let retrieval_mode = if qvec_ref.is_some() {
        "hybrid_rrf"
    } else {
        "fts5"
    };
    let records = state
        .core_memory
        .recall_hybrid(
            &body.query,
            qvec_ref,
            scopes.as_deref(),
            body.include_historical,
            body.limit,
        )
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({
        "ok": true,
        "retrieval_mode": retrieval_mode,
        "records": records,
    })))
}

async fn core_memory_stats(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let stats = state
        .core_memory
        .stats()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({
        "ok": true,
        "embedder_enabled": state.core_embedder.is_enabled(),
        "embedder_model_key": state.core_embedder.model_key(),
        "stats": stats,
    })))
}

#[derive(Debug, Deserialize)]
struct CoreTagsReq {
    tags: Vec<String>,
}

async fn core_update_memory_tags(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<CoreTagsReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let updated = state
        .core_memory
        .update_record_tags(&id, body.tags)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| api_err(StatusCode::NOT_FOUND, format!("memory '{id}' not found")))?;
    let _ = state.core_memory.materialize_vault();
    Ok(Json(json!({
        "ok": true,
        "record": updated,
    })))
}

#[derive(Debug, Default, Deserialize)]
struct PromoteMemoryToExperienceReq {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    projects: Vec<String>,
    #[serde(default)]
    skills: Vec<String>,
}

async fn core_promote_memory_to_experience(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Option<Json<PromoteMemoryToExperienceReq>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let rec = state
        .core_memory
        .get_record(&id)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| api_err(StatusCode::NOT_FOUND, format!("memory '{id}' not found")))?;
    if rec.status != "active" {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            format!("memory '{id}' is '{}' and cannot be promoted", rec.status),
        ));
    }
    let req = body.map(|b| b.0).unwrap_or_default();
    let (card, deduped) = state
        .experiences
        .promote_from_memory_record(
            &rec,
            req.title.as_deref(),
            req.kind.as_deref(),
            &req.projects,
            &req.skills,
        )
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    // Tag the promoted core memory so UI & distillation recognize it already graduated to an Experience card.
    if !rec
        .tags
        .iter()
        .any(|t| t.eq_ignore_ascii_case("promoted:experience"))
    {
        let mut next_tags = rec.tags.clone();
        next_tags.push("promoted:experience".to_owned());
        let _ = state.core_memory.update_record_tags(&rec.id, next_tags);
    }
    Ok(Json(json!({
        "ok": true,
        "deduped": deduped,
        "memory_id": rec.id,
        "card": card,
    })))
}

async fn embed_changed_memory_ids(state: &MemoryServerState, ids: &[String]) -> usize {
    if !state.core_embedder.is_enabled() || ids.is_empty() {
        return 0;
    }
    let model_key = state.core_embedder.model_key().to_owned();
    let mut embedded = 0usize;
    for id in ids {
        let Ok(Some(rec)) = state.core_memory.get_record(id) else {
            continue;
        };
        if rec.status != "active" {
            continue;
        }
        let embed_input = if rec.tags.is_empty() {
            rec.content.clone()
        } else {
            format!("{} | tags: {}", rec.content, rec.tags.join(" "))
        };
        if let Some(vec) = state
            .core_embedder
            .embed_text_with_timeout(&embed_input, Duration::from_millis(800))
            .await
        {
            if state
                .core_memory
                .upsert_vector(&rec.id, &model_key, &vec)
                .is_ok()
            {
                embedded += 1;
            }
        }
    }
    embedded
}

async fn core_memory_vault_list(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let files = state
        .core_memory
        .list_vault_files()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({
        "ok": true,
        "vault_dir": astmora_core::memory::memory_vault_dir(state.core_memory.paths())
            .display()
            .to_string(),
        "files": files,
    })))
}

async fn core_memory_vault_rebuild(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let files = state
        .core_memory
        .materialize_vault()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({
        "ok": true,
        "files": files,
    })))
}

async fn core_memory_vault_sync_from_disk(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let report = state
        .core_memory
        .rebuild_index_from_vault()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let embedded = embed_changed_memory_ids(&state, &report.changed_ids).await;
    Ok(Json(json!({
        "ok": true,
        "report": report,
        "reembedded": embedded,
    })))
}

async fn core_memory_vault_read(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(rel_path): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let markdown = state
        .core_memory
        .read_vault_markdown(&rel_path)
        .map_err(|e| api_err(StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(json!({
        "ok": true,
        "path": rel_path,
        "markdown": markdown,
    })))
}

#[derive(Debug, Deserialize)]
struct CoreVaultWriteReq {
    markdown: String,
}

async fn core_memory_vault_write(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(rel_path): Path<String>,
    Json(body): Json<CoreVaultWriteReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let report = state
        .core_memory
        .sync_scope_markdown(&rel_path, &body.markdown)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e.to_string()))?;
    let embedded = embed_changed_memory_ids(&state, &report.changed_ids).await;
    let canonical = state
        .core_memory
        .read_vault_markdown(&rel_path)
        .unwrap_or(body.markdown);
    Ok(Json(json!({
        "ok": true,
        "path": rel_path,
        "report": report,
        "reembedded": embedded,
        "markdown": canonical,
    })))
}

#[derive(Debug, Deserialize)]
struct IngestWorkspaceFileReq {
    path: String,
    #[serde(default)]
    collection_id: Option<String>,
    #[serde(default)]
    library_id: Option<String>,
}

fn is_media_ingest_ext(ext: &str) -> bool {
    matches!(
        ext,
        "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "gif"
            | "bmp"
            | "avif"
            | "heic"
            | "svg"
            | "mp4"
            | "m4v"
            | "mov"
            | "webm"
            | "mkv"
            | "avi"
            | "mp3"
            | "m4a"
            | "wav"
            | "flac"
            | "ogg"
            | "opus"
            | "pdf"
    )
}

/// Blocks `.git` / `.trash` / `.data` directory segments without hitting `.gitignore` & friends.
fn has_forbidden_workspace_segment(rel: &str) -> bool {
    rel.split('/').any(|seg| {
        matches!(
            seg.to_ascii_lowercase().as_str(),
            ".git" | ".trash" | ".data"
        )
    })
}

fn validate_workspace_rel_path(rel: &str) -> Result<(), (StatusCode, Json<Value>)> {
    if rel.is_empty() || rel.contains("..") || rel.contains('\0') || rel.contains('\\') {
        return Err(api_err(
            StatusCode::BAD_REQUEST,
            "invalid workspace file path",
        ));
    }
    if has_forbidden_workspace_segment(rel) {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "cannot ingest files from protected workspace directories",
        ));
    }
    let lower_rel = rel.to_ascii_lowercase();
    if lower_rel.ends_with(".db")
        || lower_rel.ends_with(".db-wal")
        || lower_rel.ends_with(".db-shm")
        || lower_rel.ends_with(".vault.key")
    {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "cannot ingest internal runtime database or key files",
        ));
    }
    Ok(())
}

/// Streams a workspace media file into a random-named guarded temp file while hashing SHA-256
/// (never buffers the whole file in RAM).
async fn stage_workspace_media(
    target: &std::path::Path,
    tmp_dir: &std::path::Path,
) -> Result<(StagedTempGuard, String, u64), (StatusCode, Json<Value>)> {
    let meta = tokio::fs::metadata(target)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if meta.len() > MAX_MEDIA_UPLOAD_FILE_BYTES {
        return Err(api_err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "media file exceeds the 4GB upload limit",
        ));
    }
    let _ = std::fs::create_dir_all(tmp_dir);
    let guard = StagedTempGuard::new(tmp_dir.join(format!("ws_{}.tmp", Uuid::new_v4().simple())));
    let mut src = tokio::fs::File::open(target).await.map_err(|e| {
        api_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("read media: {e}"),
        )
    })?;
    let mut out = tokio::fs::File::create(guard.path()).await.map_err(|e| {
        api_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("stage media: {e}"),
        )
    })?;
    let mut hasher = Sha256::new();
    let mut size_bytes = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = src.read(&mut buf).await.map_err(|e| {
            api_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("read media: {e}"),
            )
        })?;
        if n == 0 {
            break;
        }
        if upload_bytes_exceed_cap(size_bytes, n as u64, MAX_MEDIA_UPLOAD_FILE_BYTES) {
            return Err(api_err(
                StatusCode::PAYLOAD_TOO_LARGE,
                "media file exceeds the 4GB upload limit",
            ));
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n]).await.map_err(|e| {
            api_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("stage media: {e}"),
            )
        })?;
        size_bytes += n as u64;
    }
    out.flush().await.map_err(|e| {
        api_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("stage media: {e}"),
        )
    })?;
    drop(out);
    Ok((guard, format!("{:x}", hasher.finalize()), size_bytes))
}

async fn ingest_workspace_file(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<IngestWorkspaceFileReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let rel = body.path.trim().trim_start_matches('/');
    validate_workspace_rel_path(rel)?;

    let ws_canon = std::fs::canonicalize(&state.workspace_root).map_err(|e| {
        api_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("workspace root: {e}"),
        )
    })?;
    let target = std::fs::canonicalize(state.workspace_root.join(rel))
        .map_err(|_| api_err(StatusCode::NOT_FOUND, format!("file not found: '{rel}'")))?;
    if !target.starts_with(&ws_canon) || !target.is_file() {
        return Err(api_err(
            StatusCode::FORBIDDEN,
            "target path must be a regular file inside workspace",
        ));
    }
    // Second-pass validation on the canonicalized path: blocks in-workspace symlinks such as
    // `innocent.txt -> .git/config` or `leak.txt -> .data/secret.db` from bypassing the guards.
    let canon_rel = target
        .strip_prefix(&ws_canon)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    validate_workspace_rel_path(&canon_rel)?;

    let filename = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file")
        .to_owned();
    let ext = target
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if is_media_ingest_ext(&ext) {
        let tmp_dir = super::media::media_cache_dir(&state.vault_root).join("uploads");
        let (mut guard, sha256, size_bytes) = stage_workspace_media(&target, &tmp_dir).await?;

        let lib_id = body
            .library_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("work-assets");
        let outcome = state
            .store
            .ingest_streamed_upload(
                &state.vault_root,
                guard.path(),
                &filename,
                &sha256,
                size_bytes,
                lib_id,
                None,
                None,
                Some(&format!("收录自工作区：{rel}")),
            )
            .await
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
        guard.defuse();
        let _ = media_vault::write_asset_sidecar(&state.data_dir, &outcome.asset);
        return Ok(Json(json!({
            "ok": true,
            "kind": "media",
            "asset": outcome.asset,
            "duplicate_of": outcome.duplicate_of,
        })));
    }

    // Rich Office / HTML / CSV structured document ingestion (capped at 16 MiB)
    let meta = tokio::fs::metadata(&target)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let (title, content) = if super::doc_extract::is_rich_extractable_ext(&ext) {
        if meta.len() > 16 * 1024 * 1024 {
            return Err(api_err(
                StatusCode::BAD_REQUEST,
                "office/document file exceeds 16MB limit for direct document ingestion",
            ));
        }
        let extracted = super::doc_extract::extract_file_to_markdown(&target)
            .await
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
        (extracted.title, extracted.markdown)
    } else {
        // Text / Markdown / Code document ingestion (capped at 2 MiB)
        if meta.len() > 2 * 1024 * 1024 {
            return Err(api_err(
                StatusCode::BAD_REQUEST,
                "text file exceeds 2MB limit for direct document ingestion",
            ));
        }
        let raw_bytes = tokio::fs::read(&target)
            .await
            .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let raw_text = String::from_utf8(raw_bytes)
            .map_err(|_| api_err(StatusCode::BAD_REQUEST, "unsupported binary file type"))?;
        let title = target
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&filename)
            .to_owned();
        let content = if matches!(ext.as_str(), "md" | "markdown" | "txt") {
            raw_text
        } else {
            format!("# {filename}\n\n> 收录自工作区路径：`{rel}`\n\n```{ext}\n{raw_text}\n```\n")
        };
        (title, content)
    };

    let col_id = body
        .collection_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("workspace");
    let _ = state.store.ensure_collection(
        col_id,
        if col_id == "workspace" {
            "工作区收录"
        } else {
            col_id
        },
        "从文件管理一键收录的工作区文档",
        "user",
        "",
        false,
    );
    let canonical_source = doc_vault::canonical_doc_source_path(col_id, &title, rel);
    let outcome = state
        .store
        .ingest_document(col_id, &title, &content, &canonical_source, "imported", &[])
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    let _ = doc_vault::write_doc_to_disk(&state.data_dir, &outcome.document, &content);

    Ok(Json(json!({
        "ok": true,
        "kind": "document",
        "document": outcome.document,
    })))
}

#[derive(Debug, Default, Deserialize)]
struct SessionsSyncReq {
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    include_unregistered: bool,
}

async fn sessions_sync_status(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let Some(svc) = state.session_sync.as_ref() else {
        return Err(api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "session sync service is not attached",
        ));
    };
    Ok(Json(json!(svc.status())))
}

async fn sessions_sync_trigger(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    body: Option<Json<SessionsSyncReq>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let Some(svc) = state.session_sync.as_ref() else {
        return Err(api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "session sync service is not attached",
        ));
    };
    let req = body.map(|Json(v)| v).unwrap_or_default();
    if let (Some(aid), Some(sid)) = (
        req.agent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        req.session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        let doc = svc
            .sync_session(aid, sid)
            .await
            .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        return Ok(Json(json!({
            "ok": true,
            "collection_id": super::session_sync::AGENT_SESSIONS_COLLECTION_ID,
            "vault_dir": svc.vault_dir().display().to_string(),
            "synced": doc.as_ref().map(|d| usize::from(!d.unchanged)).unwrap_or(0),
            "unchanged": doc.as_ref().map(|d| usize::from(d.unchanged)).unwrap_or(0),
            "skipped": usize::from(doc.is_none()),
            "errors": [],
            "docs": doc.into_iter().collect::<Vec<_>>(),
        })));
    }
    let report = svc.sync_all_sessions(req.include_unregistered).await;
    Ok(Json(json!(report)))
}

async fn list_experiences(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Query(filter): Query<ExperienceFilter>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let items = state
        .experiences
        .list(&filter)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({
        "ok": true,
        "count": items.len(),
        "items": items,
    })))
}

async fn upsert_experience(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<UpsertExperienceReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let card = state
        .experiences
        .upsert(body)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "experience": card })))
}

async fn get_experience(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let card = state
        .experiences
        .get(&id)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .ok_or_else(|| {
            api_err(
                StatusCode::NOT_FOUND,
                format!("experience '{id}' not found"),
            )
        })?;
    Ok(Json(json!({ "ok": true, "experience": card })))
}

async fn put_experience(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(mut body): Json<UpsertExperienceReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    body.id = Some(id);
    let card = state
        .experiences
        .upsert(body)
        .await
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "experience": card })))
}

async fn delete_experience(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let deleted = state
        .experiences
        .delete(&id)
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if !deleted {
        return Err(api_err(
            StatusCode::NOT_FOUND,
            format!("experience '{id}' not found"),
        ));
    }
    Ok(Json(json!({ "ok": true })))
}

async fn recall_experiences(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(body): Json<ExperienceRecallQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let hits = state
        .experiences
        .recall(&body)
        .await
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({
        "ok": true,
        "count": hits.len(),
        "hits": hits,
    })))
}

async fn rebuild_experiences(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let report = state.experiences.rebuild_from_disk().await;
    Ok(Json(json!({ "ok": true, "report": report })))
}

async fn rebuild_all_from_disk(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let vault_root = vault_layout::resolve_vault_root(&state.data_dir);
    let _ = vault_layout::ensure_vault_scaffold(&vault_root);
    let docs_report = doc_vault::rebuild_docs_from_disk(&state.store, &state.data_dir).await;
    let exp_report = state.experiences.rebuild_from_disk().await;
    let media_report =
        media_vault::reconcile_media_from_disk(&state.store, &state.data_dir, &vault_root).await;
    let mem_report = state
        .core_memory
        .rebuild_index_from_vault()
        .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mem_reembedded = embed_changed_memory_ids(&state, &mem_report.changed_ids).await;
    Ok(Json(json!({
        "ok": true,
        "docs": docs_report,
        "experiences": exp_report,
        "media": media_report,
        "memory": mem_report,
        "memory_reembedded": mem_reembedded,
    })))
}

async fn list_vault_templates_handler(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let vault_root = vault_layout::resolve_vault_root(&state.data_dir);
    let _ = vault_layout::ensure_vault_scaffold(&vault_root);
    let templates = vault_layout::list_vault_templates(&vault_root);
    Ok(Json(json!({ "ok": true, "templates": templates })))
}

#[derive(Debug, Deserialize)]
struct CreateVaultProjectReq {
    slug: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

async fn create_vault_project_handler(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(req): Json<CreateVaultProjectReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let raw_slug = req.slug.trim();
    if raw_slug.is_empty() {
        return Err(api_err(StatusCode::BAD_REQUEST, "项目名称不能为空"));
    }
    let slug: String = raw_slug
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' || ('\u{4e00}'..='\u{9fff}').contains(&c)
            {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_owned();
    if slug.is_empty() || slug.contains("..") {
        return Err(api_err(StatusCode::BAD_REQUEST, "无效的项目标识"));
    }

    let vault_root = vault_layout::resolve_vault_root(&state.data_dir);
    let readme_existed = vault_root.join("projects").join(&slug).join("README.md").exists();
    let project_dir = vault_layout::ensure_project_scaffold(&vault_root, &slug)
        .map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;

    let display_title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&slug);
    let description = req
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("项目文档、架构、UI 素材与实战经验");

    // Optionally enrich a freshly scaffolded README.md (never touch pre-existing project READMEs).
    let readme_path = project_dir.join("README.md");
    if !readme_existed {
        if let Ok(content) = std::fs::read_to_string(&readme_path) {
            if let Some(desc) = req
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let enriched =
                    content.replace("## 项目目标\n\n-", &format!("## 项目目标\n\n- {desc}"));
                if enriched != content {
                    let _ = astmora_core::domain::atomic_write_bytes(
                        &readme_path,
                        enriched.as_bytes(),
                    );
                }
            }
        }
    }

    let collection_id = format!("project:{slug}");
    let collection_name = format!("项目 · {display_title}");
    let collection_scope = format!("workspace:{slug}");
    let _ = state.store.ensure_collection(
        &collection_id,
        &collection_name,
        description,
        &collection_scope,
        &project_dir.display().to_string(),
        false,
    );
    let _ = state.store.ensure_project_media_libraries(&vault_root);

    // Index the freshly created README.md immediately so it opens right away in the editor.
    let _ = doc_vault::rebuild_docs_from_disk(&state.store, &state.data_dir).await;
    let readme_source = format!("projects/{slug}/README.md");
    let readme_doc_id = state
        .store
        .list_documents(Some(&collection_id), false)
        .ok()
        .and_then(|docs| {
            docs.into_iter()
                .find(|d| {
                    d.source_path.ends_with(&readme_source) || d.title.eq_ignore_ascii_case(&slug)
                })
                .map(|d| d.id)
        });

    Ok(Json(json!({
        "ok": true,
        "slug": slug,
        "collection_id": collection_id,
        "collection_name": collection_name,
        "media_library_id": format!("project-ui:{slug}"),
        "readme_doc_id": readme_doc_id,
        "path": project_dir.display().to_string(),
    })))
}

async fn get_vault_config_handler(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let cfg = read_vault_path_config(&state.data_dir);
    let env_override = std::env::var("ASTMORA_VAULT_DIR")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let vault_root = vault_layout::resolve_vault_root(&state.data_dir);
    let default_root = default_vault_dir(&state.data_dir);
    let (is_network_fs, fs_type) = vault_layout::detect_network_filesystem(&vault_root);
    let effective_poll = vault_layout::effective_poll_interval_secs(&state.data_dir, &vault_root);

    Ok(Json(json!({
        "ok": true,
        "vault_dir": vault_root.display().to_string(),
        "workspace_root": state.workspace_root.display().to_string(),
        "default_vault_dir": default_root.display().to_string(),
        "configured_vault_dir": cfg.vault_dir,
        "env_override": env_override,
        "data_dir": state.data_dir.display().to_string(),
        "fs_type": fs_type,
        "is_network_fs": is_network_fs,
        "poll_interval_secs": cfg.poll_interval_secs,
        "effective_poll_interval_secs": effective_poll,
    })))
}

#[derive(Debug, Deserialize)]
struct UpdateVaultConfigReq {
    /// Empty string or null resets to default `<workspace>/vault`.
    #[serde(default)]
    vault_dir: Option<String>,
    /// `null` = auto (60s when FUSE/network FS detected, 0 on local SSD); `0` = off; `>=15` = explicit seconds.
    #[serde(default)]
    poll_interval_secs: Option<Option<u64>>,
}

async fn update_vault_config_handler(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    Json(req): Json<UpdateVaultConfigReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let mut cfg = read_vault_path_config(&state.data_dir);
    let prev_root = vault_layout::resolve_vault_root(&state.data_dir);

    if let Some(raw_dir) = req.vault_dir {
        let trimmed = raw_dir.trim();
        if trimmed.is_empty() {
            cfg.vault_dir = None;
        } else {
            let candidate = PathBuf::from(trimmed);
            if !candidate.is_absolute() {
                return Err(api_err(
                    StatusCode::BAD_REQUEST,
                    "Vault 路径必须为绝对路径（例如 /mnt/onedrive/astmora-vault）",
                ));
            }
            let canon_data =
                std::fs::canonicalize(&state.data_dir).unwrap_or_else(|_| state.data_dir.clone());
            if candidate == canon_data || candidate.starts_with(&canon_data) {
                return Err(api_err(
                    StatusCode::BAD_REQUEST,
                    "Vault 不能放在 .data 运行目录内部，请保持真源与数据库隔离",
                ));
            }
            std::fs::create_dir_all(&candidate).map_err(|e| {
                api_err(
                    StatusCode::BAD_REQUEST,
                    format!("无法创建或访问目录 '{}': {e}", candidate.display()),
                )
            })?;
            // Verify write permission with a tiny probe file.
            let probe = candidate.join(".astmora-write-test.tmp");
            std::fs::write(&probe, b"ok").map_err(|e| {
                api_err(
                    StatusCode::BAD_REQUEST,
                    format!("目录不可写 '{}': {e}", candidate.display()),
                )
            })?;
            let _ = std::fs::remove_file(&probe);
            cfg.vault_dir = Some(candidate.display().to_string());
        }
    }

    if let Some(poll_opt) = req.poll_interval_secs {
        cfg.poll_interval_secs = poll_opt.map(|n| if n == 0 { 0 } else { n.clamp(15, 3600) });
    }

    write_vault_path_config(
        &state.data_dir,
        &VaultPathConfig {
            vault_dir: cfg.vault_dir.clone(),
            poll_interval_secs: cfg.poll_interval_secs,
        },
    )
    .map_err(|e| api_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let new_root = vault_layout::resolve_vault_root(&state.data_dir);
    let vault_changed = new_root != prev_root;
    if vault_changed {
        let _ = vault_layout::ensure_vault_scaffold(&new_root);
        let _ = state.store.init_media_vault(&new_root);
        if let Some(svc) = state.endurance.as_ref() {
            let _ = svc.reconcile_on_startup().await;
        }
    }

    let env_override = std::env::var("ASTMORA_VAULT_DIR")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let (is_network_fs, fs_type) = vault_layout::detect_network_filesystem(&new_root);
    let effective_poll = vault_layout::effective_poll_interval_secs(&state.data_dir, &new_root);

    Ok(Json(json!({
        "ok": true,
        "vault_dir": new_root.display().to_string(),
        "workspace_root": state.workspace_root.display().to_string(),
        "default_vault_dir": default_vault_dir(&state.data_dir).display().to_string(),
        "configured_vault_dir": cfg.vault_dir,
        "env_override": env_override,
        "data_dir": state.data_dir.display().to_string(),
        "fs_type": fs_type,
        "is_network_fs": is_network_fs,
        "poll_interval_secs": cfg.poll_interval_secs,
        "effective_poll_interval_secs": effective_poll,
        "vault_changed": vault_changed,
        "restart_recommended": vault_changed,
    })))
}

#[derive(Debug, Default, Deserialize)]
struct MaintenanceRunReq {
    #[serde(default)]
    vacuum: bool,
}

async fn maintenance_status(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let Some(svc) = state.endurance.as_ref() else {
        return Err(api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "endurance maintenance service is not attached",
        ));
    };
    let status = svc.status().await;
    Ok(Json(json!({ "ok": true, "status": status })))
}

async fn maintenance_run_now(
    State(state): State<MemoryServerState>,
    headers: HeaderMap,
    body: Option<Json<MaintenanceRunReq>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_auth(&state, &headers)?;
    let Some(svc) = state.endurance.as_ref() else {
        return Err(api_err(
            StatusCode::SERVICE_UNAVAILABLE,
            "endurance maintenance service is not attached",
        ));
    };
    let vacuum = body.map(|Json(v)| v.vacuum).unwrap_or(false);
    let report = svc.run_maintenance_cycle(vacuum).await;
    Ok(Json(json!({ "ok": true, "report": report })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::FromRequest;
    use sha2::Digest;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("issue23-{tag}-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn count_files(dir: &std::path::Path) -> usize {
        std::fs::read_dir(dir)
            .unwrap()
            .filter(|e| e.as_ref().unwrap().file_type().unwrap().is_file())
            .count()
    }

    fn multipart_body(parts: &[(&str, Option<&str>, Vec<u8>)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, filename, data) in parts {
            out.extend_from_slice(b"--BOUND\r\n");
            match filename {
                Some(f) => out.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{name}\"; filename=\"{f}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
                    )
                    .as_bytes(),
                ),
                None => out.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
                ),
            }
            out.extend_from_slice(data);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"--BOUND--\r\n");
        out
    }

    async fn multipart_from(body: Vec<u8>) -> Multipart {
        let req = axum::http::Request::builder()
            .method("POST")
            .header(
                axum::http::header::CONTENT_TYPE,
                "multipart/form-data; boundary=BOUND",
            )
            .body(Body::from(body))
            .unwrap();
        Multipart::from_request(req, &()).await.unwrap()
    }

    #[test]
    fn constant_time_token_comparison_accepts_only_exact_tokens() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer s3cret"),
        );
        assert!(bearer_token_matches(&headers, "s3cret"));
        assert!(!bearer_token_matches(&headers, "s3cre"));
        assert!(!bearer_token_matches(&headers, "s3cretX"));
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer  s3cret "),
        );
        assert!(bearer_token_matches(&headers, "s3cret"));
        assert!(!bearer_token_matches(&HeaderMap::new(), "s3cret"));

        assert!(media_query_token_matches(Some(" s3cret "), "s3cret"));
        assert!(!media_query_token_matches(Some("nope"), "s3cret"));
        assert!(!media_query_token_matches(Some("   "), "s3cret"));
        assert!(!media_query_token_matches(None, "s3cret"));
    }

    #[test]
    fn content_disposition_sanitizes_injection_and_encodes_utf8() {
        let d = build_content_disposition(true, "报告\"v2\".pdf");
        assert!(d.starts_with("attachment; "));
        assert!(!d.contains('\r') && !d.contains('\n'));
        assert!(HeaderValue::from_str(&d).is_ok());
        assert!(d.contains("filename=\"___v2_.pdf\""));
        assert!(d.contains("filename*=UTF-8''%E6%8A%A5%E5%91%8A%22v2%22.pdf"));

        let evil = build_content_disposition(false, "a\r\nX-Evil: 1/../b.txt");
        assert!(evil.starts_with("inline; "));
        assert!(!evil.contains('\r') && !evil.contains('\n') && !evil.contains('/'));
        assert!(HeaderValue::from_str(&evil).is_ok());
        assert!(build_content_disposition(true, "///").contains("filename=\"file\""));
    }

    #[test]
    fn workspace_path_validation_blocks_traversal_backslash_and_protected_segments() {
        assert_eq!(
            validate_workspace_rel_path("a\\b.png").err().unwrap().0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            validate_workspace_rel_path("a/../../etc/passwd")
                .err()
                .unwrap()
                .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            validate_workspace_rel_path("").err().unwrap().0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            validate_workspace_rel_path(".git/config").err().unwrap().0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            validate_workspace_rel_path(".trash/x.png").err().unwrap().0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            validate_workspace_rel_path("sub/.data/x.png")
                .err()
                .unwrap()
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            validate_workspace_rel_path("db/astmora.db")
                .err()
                .unwrap()
                .0,
            StatusCode::FORBIDDEN
        );
        assert!(validate_workspace_rel_path(".gitignore").is_ok());
        assert!(validate_workspace_rel_path("notes/.gitkeep.md").is_ok());
        assert!(has_forbidden_workspace_segment("x/.Git/config"));
        assert!(!has_forbidden_workspace_segment(".gitignore"));
    }

    #[test]
    fn media_responses_carry_nosniff_csp_sandbox_and_private_cache() {
        for status in [StatusCode::OK, StatusCode::PARTIAL_CONTENT] {
            let resp = build_media_stream_response(
                status,
                HeaderValue::from_static("video/mp4"),
                "inline; filename=\"a.mp4\"",
                10,
                Some("bytes 0-9/10"),
                Body::empty(),
            );
            assert_eq!(
                resp.headers()
                    .get("x-content-type-options")
                    .unwrap()
                    .to_str()
                    .unwrap(),
                "nosniff"
            );
            assert_eq!(
                resp.headers()
                    .get("content-security-policy")
                    .unwrap()
                    .to_str()
                    .unwrap(),
                "sandbox; default-src 'none'"
            );
            assert_eq!(
                resp.headers()
                    .get(header::CACHE_CONTROL)
                    .unwrap()
                    .to_str()
                    .unwrap(),
                "private, max-age=3600"
            );
            assert!(resp.headers().contains_key(header::CONTENT_DISPOSITION));
        }

        let img = build_media_image_response(vec![1, 2, 3], HeaderValue::from_static("image/webp"));
        assert_eq!(
            img.headers()
                .get("x-content-type-options")
                .unwrap()
                .to_str()
                .unwrap(),
            "nosniff"
        );
        assert_eq!(
            img.headers()
                .get("content-security-policy")
                .unwrap()
                .to_str()
                .unwrap(),
            "sandbox; default-src 'none'"
        );
        assert_eq!(MEDIA_IMAGE_CACHE_CONTROL, "private, max-age=86400");
        assert!(!MEDIA_IMAGE_CACHE_CONTROL.contains("public"));
    }

    #[test]
    fn upload_byte_cap_check_is_overflow_safe() {
        assert!(!upload_bytes_exceed_cap(0, 10, 10));
        assert!(upload_bytes_exceed_cap(0, 11, 10));
        assert!(upload_bytes_exceed_cap(
            u64::MAX,
            1,
            MAX_MEDIA_UPLOAD_FILE_BYTES
        ));
        assert!(!upload_bytes_exceed_cap(u64::MAX, 0, u64::MAX));
    }

    #[test]
    fn staged_temp_guard_removes_file_unless_defused() {
        let dir = tmp_dir("guard");
        let p = dir.join("x.tmp");
        std::fs::write(&p, b"data").unwrap();
        {
            let mut g = StagedTempGuard::new(p.clone());
            assert!(g.path().exists());
            g.defuse();
        }
        assert!(p.exists());
        {
            let _g = StagedTempGuard::new(p.clone());
        }
        assert!(!p.exists());
    }

    #[tokio::test]
    async fn oversized_text_field_returns_413_with_zero_staged_residual() {
        let dir = tmp_dir("text413");
        let body = multipart_body(&[
            ("file", Some("a.png"), b"hello".to_vec()),
            (
                "title",
                None,
                vec![b'x'; MAX_MULTIPART_TEXT_FIELD_BYTES + 1024],
            ),
        ]);
        let mut mp = multipart_from(body).await;
        let err = stage_multipart_uploads(&mut mp, &dir).await.err().unwrap();
        assert_eq!(err.0, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(count_files(&dir), 0);
    }

    #[tokio::test]
    async fn too_many_files_returns_413_with_zero_staged_residual() {
        let dir = tmp_dir("count413");
        let parts: Vec<(&str, Option<&str>, Vec<u8>)> = (0..MAX_MEDIA_UPLOAD_FILES + 1)
            .map(|_| ("file", Some("a.png"), b"x".to_vec()))
            .collect();
        let mut mp = multipart_from(multipart_body(&parts)).await;
        let err = stage_multipart_uploads(&mut mp, &dir).await.err().unwrap();
        assert_eq!(err.0, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(count_files(&dir), 0);
    }

    #[tokio::test]
    async fn multi_file_staging_hashes_then_drops_all_temps_on_abort() {
        let dir = tmp_dir("multi");
        let body = multipart_body(&[
            ("file", Some("a.png"), b"hello".to_vec()),
            ("file", Some("b.png"), b"world!".to_vec()),
            ("title", None, b"  My Trip  ".to_vec()),
        ]);
        let mut mp = multipart_from(body).await;
        let form = stage_multipart_uploads(&mut mp, &dir).await.unwrap();
        assert_eq!(form.staged.len(), 2);
        assert_eq!(form.title.as_deref(), Some("My Trip"));
        assert_eq!(
            form.staged[0].sha256,
            format!("{:x}", Sha256::digest(b"hello"))
        );
        assert_eq!(form.staged[1].size_bytes, 6);
        assert_eq!(count_files(&dir), 2);
        drop(form); // simulates a failed ingest / early return
        assert_eq!(count_files(&dir), 0);
    }

    #[tokio::test]
    async fn workspace_media_staging_streams_hash_and_cleans_temp() {
        let dir = tmp_dir("ws");
        let src = dir.join("src.png");
        let data: Vec<u8> = (0..(200 * 1024)).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &data).unwrap();
        let stage_dir = dir.join("uploads");
        let (guard, sha256, size) = stage_workspace_media(&src, &stage_dir).await.unwrap();
        assert_eq!(size, data.len() as u64);
        assert_eq!(sha256, format!("{:x}", Sha256::digest(&data)));
        assert_eq!(count_files(&stage_dir), 1);
        drop(guard);
        assert_eq!(count_files(&stage_dir), 0);
    }

    #[test]
    fn symlink_resolved_canonical_path_is_revalidated() {
        let ws = tmp_dir("symlink");
        std::fs::create_dir_all(ws.join(".git")).unwrap();
        std::fs::write(ws.join(".git/config"), b"[core]\n").unwrap();
        std::fs::create_dir_all(ws.join(".data")).unwrap();
        std::fs::write(ws.join(".data/credentials.json"), b"{}").unwrap();
        std::os::unix::fs::symlink(ws.join(".git/config"), ws.join("innocent.txt")).unwrap();
        std::os::unix::fs::symlink(ws.join(".data/credentials.json"), ws.join("leak.txt")).unwrap();

        let ws_canon = std::fs::canonicalize(&ws).unwrap();
        for link in ["innocent.txt", "leak.txt"] {
            // The pre-canonicalization guard sees only the innocent name.
            assert!(validate_workspace_rel_path(link).is_ok());
            let target = std::fs::canonicalize(ws.join(link)).unwrap();
            assert!(target.starts_with(&ws_canon) && target.is_file());
            let canon_rel = target
                .strip_prefix(&ws_canon)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            assert_eq!(
                validate_workspace_rel_path(&canon_rel).err().unwrap().0,
                StatusCode::FORBIDDEN
            );
        }
    }
}
