use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::domain::{
    CreateDagNodeSpec, CreateDagRequest, DagNodeStatus, HUB_AGENT_ID, MAIN_SESSION_ID,
};

use super::{ApiError, AppState};

#[derive(Debug, Default, Deserialize)]
pub struct BoardQuery {
    #[serde(default)]
    pub agent: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct AttentionActionBody {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    /// `focus` (or `switch`) | `complete` | `clear_all`
    pub action: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub dag_id: Option<String>,
    #[serde(default)]
    pub dag_node_id: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct CreateDagBody {
    #[serde(default)]
    pub id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub owner_agent_id: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub nodes: Vec<CreateDagNodeSpec>,
}

#[derive(Debug, Default, Deserialize)]
pub struct AddDagNodeBody {
    #[serde(default)]
    pub id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct StartDagNodeBody {
    #[serde(default)]
    pub window_agent_id: Option<String>,
    #[serde(default)]
    pub window_session_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct FinishDagNodeBody {
    /// `completed` (default) | `failed` | `cancelled`
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub failed: bool,
    #[serde(default)]
    pub result_summary: Option<String>,
}

/// `GET /api/board?agent=...`
/// Clean, focused snapshot containing ONLY:
/// 1. `windows` — per-window Attention (`current_focus` + LIFO `deferred_stack`)
/// 2. `active_dags` + `archived_dags` — Main-Session DAG execution graphs (window binding + start/end + auto-archive)
/// 3. `schedules` — Main-Session chronological schedule timeline
pub async fn get_board(
    State(state): State<AppState>,
    Query(query): Query<BoardQuery>,
) -> Result<Json<Value>, ApiError> {
    let agent_filter = query
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let snap = state.runtime.board_snapshot(agent_filter)?;
    Ok(Json(
        serde_json::to_value(snap).unwrap_or_else(|_| json!({})),
    ))
}

/// `POST /api/board/attention`
/// Mutate any window's Attention state (`focus`/`switch`, `complete`, or `clear_all`).
pub async fn mutate_attention(
    State(state): State<AppState>,
    Json(body): Json<AttentionActionBody>,
) -> Result<Json<Value>, ApiError> {
    let agent_id = body
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(HUB_AGENT_ID);
    let session_id = body
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(MAIN_SESSION_ID);

    match body.action.trim().to_ascii_lowercase().as_str() {
        "focus" | "set" | "switch" => {
            let title = body
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "attention action `focus` requires non-empty `title`",
                    )
                })?;
            let mutation = state.runtime.set_window_focus(
                agent_id,
                session_id,
                title,
                body.detail.as_deref(),
                body.dag_id.as_deref(),
                body.dag_node_id.as_deref(),
                None,
            )?;
            Ok(Json(json!({
                "ok": true,
                "action": if mutation.pushed_previous.is_some() { "switched" } else { "focused" },
                "attention": mutation.state,
                "pushed_previous": mutation.pushed_previous,
            })))
        }
        "complete" | "done" | "clear" => {
            let (mutation, dag_update) = state.runtime.complete_window_focus(
                agent_id,
                session_id,
                body.summary.as_deref(),
                None,
            )?;
            Ok(Json(json!({
                "ok": true,
                "action": "complete",
                "attention": mutation.state,
                "completed": mutation.completed,
                "resumed_next": mutation.popped_next,
                "dag_update": dag_update,
            })))
        }
        "clear_all" => {
            let att = state
                .runtime
                .clear_window_attention(agent_id, session_id, None)?;
            Ok(Json(json!({
                "ok": true,
                "action": "clear_all",
                "attention": att,
            })))
        }
        other => Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!(
                "invalid attention action '{other}' (expected focus|switch|complete|clear_all)"
            ),
        )),
    }
}

/// `POST /api/board/dags`
/// Create a new Main-Session DAG with topological dependency validation.
pub async fn create_dag(
    State(state): State<AppState>,
    Json(body): Json<CreateDagBody>,
) -> Result<Json<Value>, ApiError> {
    let owner = body
        .owner_agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(HUB_AGENT_ID)
        .to_owned();
    let session = body
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(MAIN_SESSION_ID)
        .to_owned();
    let dag = state.runtime.create_dag(
        CreateDagRequest {
            id: body.id,
            title: body.title,
            detail: body.detail,
            owner_agent_id: owner,
            session_id: session,
            nodes: body.nodes,
        },
        None,
    )?;
    Ok(Json(json!({
        "ok": true,
        "dag": dag,
    })))
}

/// `POST /api/board/dags/{dag_id}/nodes`
/// Append a node to an existing active DAG.
pub async fn add_dag_node(
    State(state): State<AppState>,
    Path(dag_id): Path<String>,
    Json(body): Json<AddDagNodeBody>,
) -> Result<Json<Value>, ApiError> {
    let dag = state.runtime.add_dag_node(
        &dag_id,
        CreateDagNodeSpec {
            id: body.id,
            title: body.title,
            detail: body.detail,
            depends_on: body.depends_on,
        },
        None,
    )?;
    Ok(Json(json!({
        "ok": true,
        "dag": dag,
    })))
}

/// `POST /api/board/dags/{dag_id}/nodes/{node_id}/start`
/// Mark a DAG node as running and bind it to an execution window.
pub async fn start_dag_node(
    State(state): State<AppState>,
    Path((dag_id, node_id)): Path<(String, String)>,
    body: Option<Json<StartDagNodeBody>>,
) -> Result<Json<Value>, ApiError> {
    let body = body.map(|Json(b)| b).unwrap_or_default();
    let win_agent = body
        .window_agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(HUB_AGENT_ID);
    let win_session = body
        .window_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(MAIN_SESSION_ID);
    let Some(mutation) =
        state
            .runtime
            .start_dag_node(&dag_id, &node_id, win_agent, win_session, None)?
    else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("dag node '{dag_id}/{node_id}' not found"),
        ));
    };
    Ok(Json(json!({
        "ok": true,
        "dag": mutation.dag,
        "node": mutation.node,
    })))
}

/// `POST /api/board/dags/{dag_id}/nodes/{node_id}/complete`
/// Finish a DAG node (completed/failed/cancelled), unlock downstream nodes, and auto-archive the DAG if complete.
pub async fn complete_dag_node(
    State(state): State<AppState>,
    Path((dag_id, node_id)): Path<(String, String)>,
    body: Option<Json<FinishDagNodeBody>>,
) -> Result<Json<Value>, ApiError> {
    let body = body.map(|Json(b)| b).unwrap_or_default();
    let status = if let Some(raw) = body.status.as_deref() {
        DagNodeStatus::parse(raw).map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("invalid dag node status '{raw}'"),
            )
        })?
    } else if body.failed {
        DagNodeStatus::Failed
    } else {
        DagNodeStatus::Completed
    };

    let Some(mutation) = state.runtime.finish_dag_node(
        &dag_id,
        &node_id,
        status,
        body.result_summary.as_deref(),
        None,
    )?
    else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("dag node '{dag_id}/{node_id}' not found"),
        ));
    };
    Ok(Json(json!({
        "ok": true,
        "dag": mutation.dag,
        "node": mutation.node,
        "unlocked_node_ids": mutation.unlocked_node_ids,
        "dag_auto_archived": mutation.dag_auto_archived,
    })))
}

/// `POST /api/board/dags/{dag_id}/archive`
pub async fn archive_dag(
    State(state): State<AppState>,
    Path(dag_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let Some(dag) = state.runtime.archive_dag(&dag_id, None)? else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("dag '{dag_id}' not found"),
        ));
    };
    Ok(Json(json!({
        "ok": true,
        "dag": dag,
    })))
}

/// `DELETE /api/board/dags/{dag_id}`
pub async fn delete_dag(
    State(state): State<AppState>,
    Path(dag_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let deleted = state.runtime.delete_dag(&dag_id, None)?;
    if !deleted {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("dag '{dag_id}' not found"),
        ));
    }
    Ok(Json(json!({
        "ok": true,
        "deleted": true,
        "id": dag_id,
    })))
}
