use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Extension, Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    domain::MAIN_SESSION_ID,
    memory::{MemoryKind, MemoryScope, MemoryTier, MemoryWriteOptions},
};

use super::{default_limit, default_search_limit, normalize_session_id, ApiError, AppState};

#[derive(Debug, Default, Deserialize)]
pub(super) struct WorktreesQuery {
    #[serde(default)]
    agent_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct WorktreeMergeBody {
    #[serde(default)]
    squash: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct WorktreeDiscardBody {
    #[serde(default)]
    force: bool,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct SessionScopedQuery {
    #[serde(default, alias = "session")]
    session_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct RewindBody {
    #[serde(default, alias = "session")]
    session_id: Option<String>,
    #[serde(default)]
    checkpoint_id: Option<String>,
    #[serde(default, alias = "rewind_chat")]
    rewind_conversation: bool,
}


#[derive(Debug, Deserialize)]
pub(super) struct HistoryQuery {
    #[serde(default, alias = "session")]
    session_id: Option<String>,
    before_seq: Option<i64>,
    #[serde(default = "default_limit")]
    limit: usize,
}

#[derive(Debug, Deserialize)]
pub(super) struct SearchHistoryQuery {
    q: String,
    agent_id: Option<String>,
    session_id: Option<String>,
    #[serde(default = "default_search_limit")]
    limit: usize,
}

#[derive(Debug, Deserialize)]
pub(super) struct RecallMemoryQuery {
    #[serde(default)]
    q: String,
    scope: Option<String>,
    #[serde(default)]
    include_historical: bool,
    #[serde(default = "default_search_limit")]
    limit: usize,
}

#[derive(Debug, Deserialize)]
pub(super) struct HotMemoryQuery {
    scope: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct PutHotMemoryBody {
    scope: String,
    content: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct CreateCoreMemoryBody {
    scope: String,
    #[serde(default = "default_core_memory_kind")]
    kind: String,
    content: String,
    #[serde(default = "default_core_memory_tier")]
    tier: String,
    pinned: Option<bool>,
    supersede_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct DistillMemoryBody {
    agent_id: String,
    session_id: Option<String>,
    force: Option<bool>,
}

fn default_core_memory_kind() -> String {
    "fact".to_owned()
}

fn default_core_memory_tier() -> String {
    "hot".to_owned()
}


pub(super) async fn list_agent_history(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<HistoryQuery>,
) -> Result<Json<Value>, ApiError> {
    let norm_sid = query
        .session_id
        .as_deref()
        .map(|s| normalize_session_id(Some(s), &id));
    let rows = state.runtime.archive().list_session_history(
        &id,
        norm_sid.as_deref(),
        query.limit,
        query.before_seq,
    )?;
    Ok(Json(json!({ "history": rows })))
}

pub(super) async fn search_history(
    State(state): State<AppState>,
    Query(query): Query<SearchHistoryQuery>,
) -> Result<Json<Value>, ApiError> {
    let rows = state.runtime.archive().search_history(
        &query.q,
        query.agent_id.as_deref(),
        query.session_id.as_deref(),
        query.limit,
    )?;
    Ok(Json(json!({ "results": rows })))
}

pub(super) async fn recall_memories(
    State(state): State<AppState>,
    Query(query): Query<RecallMemoryQuery>,
) -> Result<Json<Value>, ApiError> {
    let scopes = match query
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(vec![MemoryScope::parse(raw)?.as_key()]),
        None => None,
    };
    let embedder = state.runtime.memory_embedder();
    let model_key = embedder.model_key().to_owned();
    let qvec = if embedder.is_enabled() && !query.q.trim().is_empty() {
        embedder
            .embed_query_with_timeout(&query.q, std::time::Duration::from_millis(1_200))
            .await
    } else {
        None
    };
    let qvec_ref = qvec.as_deref().map(|v| (model_key.as_str(), v));
    let retrieval_mode = if qvec_ref.is_some() {
        "hybrid_rrf"
    } else {
        "fts5"
    };
    let records = state.runtime.memory().recall_hybrid(
        &query.q,
        qvec_ref,
        scopes.as_deref(),
        query.include_historical,
        query.limit,
    )?;
    Ok(Json(json!({
        "records": records,
        "retrieval_mode": retrieval_mode,
    })))
}

pub(super) async fn create_or_supersede_memory(
    State(state): State<AppState>,
    Json(body): Json<CreateCoreMemoryBody>,
) -> Result<Json<Value>, ApiError> {
    let scope = MemoryScope::parse(&body.scope)?;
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
        ..Default::default()
    };
    let had_no_supersede = opts.supersede_id.is_none();
    let (record, action, superseded_id) = state.runtime.memory().write_memory_with_options(
        &scope,
        kind,
        &body.content,
        tier,
        opts,
    )?;

    let mut similar_existing = Vec::new();
    if action == "ADD" && had_no_supersede {
        let embedder = state.runtime.memory_embedder();
        let model_key = embedder.model_key().to_owned();
        let qvec = if embedder.is_enabled() {
            embedder
                .embed_text_with_timeout(&record.content, std::time::Duration::from_millis(350))
                .await
        } else {
            None
        };
        let qvec_ref = qvec.as_deref().map(|v| (model_key.as_str(), v));
        similar_existing = state
            .runtime
            .memory()
            .find_similar_active(&scope, &record.content, qvec_ref, Some(&record.id), 3)
            .unwrap_or_default();
        if let Some(vec) = qvec {
            let _ = state
                .runtime
                .memory()
                .upsert_vector(&record.id, &model_key, &vec);
        } else {
            state
                .runtime
                .embed_memory_record_async(record.id.clone(), record.content.clone());
        }
    } else if action == "ADD" || action == "SUPERSEDE" {
        state
            .runtime
            .embed_memory_record_async(record.id.clone(), record.content.clone());
    }

    Ok(Json(json!({
        "ok": true,
        "action": action,
        "record": record,
        "superseded_id": superseded_id,
        "similar_existing": similar_existing,
    })))
}

pub(super) async fn forget_core_memory(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let Some(record) = state.runtime.memory().forget_memory(&id, None)? else {
        return Err(ApiError {
            status: StatusCode::NOT_FOUND,
            message: format!("memory record '{id}' not found"),
        });
    };
    Ok(Json(json!({
        "ok": true,
        "action": "FORGET",
        "record": record,
    })))
}

pub(super) async fn memory_stats(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let stats = state.runtime.memory().stats()?;
    let embedder = state.runtime.memory_embedder();
    let reranker = state.runtime.memory_reranker();
    let distill_cfg = state.runtime.memory_distill_config();
    let last_maintenance = state.runtime.last_maintenance_report();
    Ok(Json(json!({
        "ok": true,
        "stats": stats,
        "embedder": {
            "enabled": embedder.is_enabled(),
            "model_key": embedder.model_key(),
            "cache_size": embedder.cache_len(),
        },
        "reranker": {
            "enabled": reranker.is_enabled(),
            "model": reranker.model(),
        },
        "distiller": distill_cfg,
        "last_maintenance": last_maintenance,
    })))
}

pub(super) async fn run_memory_maintenance(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let report = state.runtime.run_endurance_maintenance().await?;
    Ok(Json(json!({
        "ok": true,
        "report": report,
    })))
}

pub(super) async fn distill_memory_now(
    State(state): State<AppState>,
    Json(body): Json<DistillMemoryBody>,
) -> Result<Json<Value>, ApiError> {
    let session_id = body
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(MAIN_SESSION_ID);
    let force = body.force.unwrap_or(true);
    let report = state
        .runtime
        .distill_session_memory(&body.agent_id, session_id, force)
        .await?;
    Ok(Json(json!({
        "ok": true,
        "report": report,
    })))
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct ConsolidateMemoryBody {
    #[serde(default)]
    use_llm: Option<bool>,
}

pub(super) async fn consolidate_memory_now(
    State(state): State<AppState>,
    body: Option<Json<ConsolidateMemoryBody>>,
) -> Result<Json<Value>, ApiError> {
    let use_llm = body.and_then(|Json(b)| b.use_llm).unwrap_or(true);
    let report = state
        .runtime
        .run_sleep_time_consolidation(use_llm)
        .await?;
    Ok(Json(json!({
        "ok": true,
        "report": report,
    })))
}

pub(super) async fn get_hot_memory(
    State(state): State<AppState>,
    Query(query): Query<HotMemoryQuery>,
) -> Result<Json<Value>, ApiError> {
    let scope = MemoryScope::parse(&query.scope)?;
    let content = state.runtime.memory().read_hot(&scope)?;
    let path = state.runtime.memory().hot_file_path(&scope)?;
    Ok(Json(json!({
        "scope": scope.as_key(),
        "path": path.display().to_string(),
        "content": content,
    })))
}

pub(super) async fn put_hot_memory(
    State(state): State<AppState>,
    Json(body): Json<PutHotMemoryBody>,
) -> Result<Json<Value>, ApiError> {
    let scope = MemoryScope::parse(&body.scope)?;
    let path = state
        .runtime
        .memory()
        .replace_hot_markdown(&scope, &body.content)?;
    Ok(Json(json!({
        "ok": true,
        "scope": scope.as_key(),
        "path": path.display().to_string(),
    })))
}

fn map_git_op_error(message: String) -> ApiError {
    let status = if message.starts_with("未找到") {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::BAD_REQUEST
    };
    ApiError { status, message }
}

pub(super) async fn list_worktrees(
    State(state): State<AppState>,
    Query(query): Query<WorktreesQuery>,
) -> Json<Value> {
    let agent_filter = query
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut worktrees = state.runtime.worktrees().list();
    if let Some(aid) = agent_filter {
        worktrees.retain(|w| w.agent_id == aid);
    }
    Json(json!({ "worktrees": worktrees }))
}

pub(super) async fn get_worktree_diff(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (worktree, files) = state
        .runtime
        .worktrees()
        .diff_worktree(&id)
        .map_err(map_git_op_error)?;
    Ok(Json(json!({
        "worktree": worktree,
        "files": files,
    })))
}

pub(super) async fn merge_worktree(
    State(state): State<AppState>,
    Extension(task_center): Extension<crate::tasks::TaskCenterService>,
    Path(id): Path<String>,
    body: Option<Json<WorktreeMergeBody>>,
) -> Result<Json<Value>, ApiError> {
    let squash = body.and_then(|Json(b)| b.squash).unwrap_or(true);
    if let Ok(Some(step)) = task_center.store().find_step_by_worktree(&id) {
        let merged = task_center
            .merge_task_worktree(&step.task_id, &id, squash)
            .map_err(map_git_op_error)?;
        return Ok(Json(json!({
            "ok": true,
            "result": merged.get("merge").cloned().unwrap_or_else(|| json!({})),
            "task": merged.get("task").cloned(),
        })));
    }
    let result = state
        .runtime
        .worktrees()
        .merge_into_main(&id, squash)
        .map_err(map_git_op_error)?;
    Ok(Json(json!({
        "ok": true,
        "result": result,
    })))
}

pub(super) async fn discard_worktree(
    State(state): State<AppState>,
    Extension(task_center): Extension<crate::tasks::TaskCenterService>,
    Path(id): Path<String>,
    body: Option<Json<WorktreeDiscardBody>>,
) -> Result<Json<Value>, ApiError> {
    let force = body.map(|Json(b)| b.force).unwrap_or(false);
    if let Ok(Some(step)) = task_center.store().find_step_by_worktree(&id) {
        let discarded = task_center
            .discard_task_worktree(&step.task_id, &id, force, None, None)
            .map_err(map_git_op_error)?;
        return Ok(Json(json!({
            "ok": true,
            "result": discarded.get("discard").cloned().unwrap_or_else(|| json!({})),
            "task": discarded.get("task").cloned(),
        })));
    }
    let result = state
        .runtime
        .worktrees()
        .discard(&id, force)
        .map_err(map_git_op_error)?;
    Ok(Json(json!({
        "ok": true,
        "result": result,
    })))
}

pub(super) async fn list_agent_checkpoints(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<SessionScopedQuery>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let session_id = normalize_session_id(query.session_id.as_deref(), &id);
    let checkpoints = state.runtime.list_checkpoints(&id, &session_id);
    let rewind_undo = state.runtime.rewind_undo_summary(&id, &session_id);
    Ok(Json(json!({
        "agent_id": id,
        "session_id": session_id,
        "checkpoints": checkpoints,
        "rewind_undo": rewind_undo,
    })))
}

pub(super) async fn get_agent_checkpoint_diff(
    State(state): State<AppState>,
    Path((id, checkpoint_id)): Path<(String, String)>,
    Query(query): Query<SessionScopedQuery>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let session_id = normalize_session_id(query.session_id.as_deref(), &id);
    let (checkpoint, files) = state
        .runtime
        .diff_checkpoint(&id, &session_id, Some(&checkpoint_id))
        .map_err(map_git_op_error)?;
    Ok(Json(json!({
        "checkpoint": checkpoint,
        "files": files,
    })))
}

pub(super) async fn rewind_agent_checkpoint(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<RewindBody>>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let session_id = normalize_session_id(req.session_id.as_deref(), &id);
    let report = state
        .runtime
        .rewind_to_checkpoint(
            &id,
            &session_id,
            req.checkpoint_id.as_deref(),
            req.rewind_conversation,
        )
        .await?;
    Ok(Json(json!({
        "ok": true,
        "report": report,
    })))
}

pub(super) async fn undo_agent_rewind(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<SessionScopedQuery>>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let session_id = normalize_session_id(req.session_id.as_deref(), &id);
    let report = state.runtime.undo_last_rewind(&id, &session_id)?;
    Ok(Json(json!({
        "ok": true,
        "report": report,
    })))
}
