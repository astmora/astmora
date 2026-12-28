use axum::{
    extract::{Query, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::domain::{HUB_AGENT_ID, MAIN_SESSION_ID};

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
    pub summary: Option<String>,
}

/// `GET /api/board?agent=...`
/// Focused snapshot containing:
/// 1. `windows` — per-window Attention (`current_focus` + LIFO `deferred_stack`)
/// 2. `schedules` — Main-Session chronological schedule timeline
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
    Ok(Json(json!({
        "windows": snap.windows,
        "schedules": snap.schedules,
        "counts": {
            "busy_windows": snap.counts.busy_windows,
            "suspended_total": snap.counts.suspended_total,
            "upcoming_schedules": snap.counts.upcoming_schedules,
        },
        "generated_at": snap.generated_at,
    })))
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
                None,
                None,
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
            let (mutation, _dag_update) = state.runtime.complete_window_focus(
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
