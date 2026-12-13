use axum::{
    extract::{Extension, Path, Query, Request},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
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

pub async fn list_web_access_sessions(
    Extension(web_access): Extension<ServerWebAccess>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Web 浏览器会话列表仅允许本机原生客户端 (CLI / TUI / 桌面端) 查看",
        ));
    }
    let sessions = web_access.list_sessions().await;
    Ok(Json(json!({ "sessions": sessions })))
}

pub async fn revoke_web_access_session(
    Extension(web_access): Extension<ServerWebAccess>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "下线浏览器会话仅允许本机原生客户端 (CLI / TUI / 桌面端) 操作",
        ));
    }
    let revoked = web_access.revoke_session(&id).await;
    let sessions = web_access.list_sessions().await;
    Ok(Json(json!({
        "ok": true,
        "revoked": revoked,
        "sessions": sessions,
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct RevokeAllQuery {
    #[serde(default)]
    pub include_desktop: bool,
}

pub async fn revoke_all_web_access_sessions(
    Extension(web_access): Extension<ServerWebAccess>,
    Query(query): Query<RevokeAllQuery>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "批量下线浏览器会话仅允许本机原生客户端 (CLI / TUI / 桌面端) 操作",
        ));
    }
    let revoked_count = web_access.revoke_all_sessions(query.include_desktop).await;
    let sessions = web_access.list_sessions().await;
    Ok(Json(json!({
        "ok": true,
        "revoked_count": revoked_count,
        "sessions": sessions,
    })))
}
