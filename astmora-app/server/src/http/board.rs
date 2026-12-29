use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{ApiError, AppState};

#[derive(Debug, Default, Deserialize)]
pub struct BoardQuery {
    #[serde(default)]
    pub agent: Option<String>,
}

/// `GET /api/board?agent=...`
/// Read-only live snapshot containing:
/// 1. `windows` — real-time in-memory running windows & active forks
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
            "upcoming_schedules": snap.counts.upcoming_schedules,
        },
        "generated_at": snap.generated_at,
    })))
}
