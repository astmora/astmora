use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use serde::Deserialize;
use serde_json::Value;

use crate::runtime::{McpBridgeContext, McpBridgeResponse};

use super::AppState;

#[derive(Debug, Default, Deserialize)]
pub struct McpBridgeQuery {
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    hands: Option<String>,
}

/// Thin Axum adapter over `astmora_core::runtime::Runtime::handle_mcp_bridge_request_with_context`
/// (`POST /api/mcp/{agent_id}?session=...&hands=...`), keeping all MCP JSON-RPC protocol logic inside `astmora-core`.
pub async fn handle_mcp_bridge(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
    Query(query): Query<McpBridgeQuery>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> impl IntoResponse {
    let provided = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(str::trim);

    let ctx = McpBridgeContext::from_query(query.session.as_deref(), query.hands.as_deref());

    match state
        .runtime
        .handle_mcp_bridge_request_with_context(&agent_id, provided, &payload, &ctx)
        .await
    {
        McpBridgeResponse::Unauthorized(body) => {
            (StatusCode::UNAUTHORIZED, Json(body)).into_response()
        }
        McpBridgeResponse::NotFound(body) => (StatusCode::NOT_FOUND, Json(body)).into_response(),
        McpBridgeResponse::Accepted => StatusCode::ACCEPTED.into_response(),
        McpBridgeResponse::Ok(body) => (StatusCode::OK, Json(body)).into_response(),
    }
}
