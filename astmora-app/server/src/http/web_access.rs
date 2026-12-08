use axum::{
    extract::{Extension, Request},
    http::StatusCode,
    Json,
};
use serde_json::{json, Value};

use crate::{
    mesh::is_true_local_request,
    web_access::{ServerWebAccess, SetServerWebAccessInput},
};

use super::ApiError;

pub async fn get_web_access(
    Extension(web_access): Extension<ServerWebAccess>,
    req: Request,
) -> Json<Value> {
    let include_token = is_true_local_request(req.extensions());
    let view = web_access.state_view(include_token).await;
    Json(serde_json::to_value(view).unwrap_or_else(|_| json!({})))
}

pub async fn update_web_access(
    Extension(web_access): Extension<ServerWebAccess>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Web 访问开关仅允许本机原生客户端 (CLI / TUI / 桌面端) 控制",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("invalid request body: {e}"),
            )
        })?;
    let input: SetServerWebAccessInput = serde_json::from_slice(&bytes).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("invalid JSON payload: {e}"),
        )
    })?;
    let view = web_access
        .update(input)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    Ok(Json(
        serde_json::to_value(view).unwrap_or_else(|_| json!({})),
    ))
}
