//! HTTP + SSE routes for `Astmora Sync Protocol v1` (`/api/sync/v1/*`).

use std::{convert::Infallible, time::Duration};

use axum::{
    body::Body,
    extract::{Extension, Path, Request},
    http::{header, HeaderValue, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        Response,
    },
    Json,
};
use futures::stream::Stream;
use serde_json::{json, Value};
use tokio_stream::{wrappers::BroadcastStream, StreamExt as _};

use crate::{
    http::ApiError,
    mesh::is_local_or_same_account_mesh_or_trusted_web,
};

use super::{
    fs::{FsAckRequest, FsBatchPullRequest, FsBatchPushRequest, FsDiffRequest},
    state::StateExchangeRequest,
    SyncService,
};

const MAX_SYNC_HTTP_BODY_BYTES: usize = 16 * 1024 * 1024;

fn ensure_sync_authorized(req: &Request) -> Result<(), ApiError> {
    if is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        Ok(())
    } else {
        Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机、同账号接入端或可信 Web 会话访问同步协议接口",
        ))
    }
}

/// `POST /api/sync/v1/state/exchange`
pub async fn state_exchange(
    Extension(sync): Extension<SyncService>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    ensure_sync_authorized(&req)?;
    let bytes = axum::body::to_bytes(req.into_body(), MAX_SYNC_HTTP_BODY_BYTES)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败：{e}")))?;
    let body: StateExchangeRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("JSON 格式错误：{e}")))?;
    let resp = sync
        .state
        .exchange(body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::to_value(resp).unwrap_or_else(|_| json!({}))))
}

/// `GET /api/sync/v1/state/{namespace}`
pub async fn state_list_namespace(
    Extension(sync): Extension<SyncService>,
    Path(namespace): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    ensure_sync_authorized(&req)?;
    let (cursor, records) = sync
        .state
        .list_namespace(&namespace)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "namespace": namespace,
        "server_cursor": cursor,
        "records": records,
    })))
}

/// `GET /api/sync/v1/events` — real-time SSE push notifications for state/FS delta changes.
pub async fn stream_sync_events(
    Extension(sync): Extension<SyncService>,
    req: Request,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    ensure_sync_authorized(&req)?;
    let rx = sync.state.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|item| match item {
        Ok(ev) => {
            let payload = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_owned());
            Some(Ok(Event::default().event(ev.kind).data(payload)))
        }
        Err(_) => None,
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(20))))
}

/// `POST /api/sync/v1/fs/{scope}/diff`
pub async fn fs_diff(
    Extension(sync): Extension<SyncService>,
    Path(scope): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    ensure_sync_authorized(&req)?;
    let bytes = axum::body::to_bytes(req.into_body(), MAX_SYNC_HTTP_BODY_BYTES)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取 diff 请求失败：{e}")))?;
    let body: FsDiffRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("JSON 格式错误：{e}")))?;
    let plan = sync
        .fs
        .diff(&scope, body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::to_value(plan).unwrap_or_else(|_| json!({}))))
}

/// `POST /api/sync/v1/fs/{scope}/batch-pull`
pub async fn fs_batch_pull(
    Extension(sync): Extension<SyncService>,
    Path(scope): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    ensure_sync_authorized(&req)?;
    let bytes = axum::body::to_bytes(req.into_body(), 2 * 1024 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求失败：{e}")))?;
    let body: FsBatchPullRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("JSON 格式错误：{e}")))?;
    let resp = sync
        .fs
        .batch_pull(&scope, body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::to_value(resp).unwrap_or_else(|_| json!({}))))
}

/// `POST /api/sync/v1/fs/{scope}/batch-push`
pub async fn fs_batch_push(
    Extension(sync): Extension<SyncService>,
    Path(scope): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    ensure_sync_authorized(&req)?;
    let bytes = axum::body::to_bytes(req.into_body(), MAX_SYNC_HTTP_BODY_BYTES)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取推送请求失败：{e}")))?;
    let body: FsBatchPushRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("JSON 格式错误：{e}")))?;
    let resp = sync
        .fs
        .batch_push(&scope, body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::to_value(resp).unwrap_or_else(|_| json!({}))))
}

/// `POST /api/sync/v1/fs/{scope}/ack`
pub async fn fs_ack(
    Extension(sync): Extension<SyncService>,
    Path(scope): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    ensure_sync_authorized(&req)?;
    let bytes = axum::body::to_bytes(req.into_body(), 4 * 1024 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取 ack 请求失败：{e}")))?;
    let body: FsAckRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("JSON 格式错误：{e}")))?;
    sync.fs
        .ack(&scope, body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true })))
}

fn parse_range_start(headers: &axum::http::HeaderMap) -> u64 {
    headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.trim().strip_prefix("bytes="))
        .and_then(|rest| rest.split('-').next())
        .and_then(|n| n.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

/// `GET /api/sync/v1/fs/xfer/{ticket_id}` — resumable large-file download (`Range: bytes=<offset>-`).
pub async fn fs_xfer_download(
    Extension(sync): Extension<SyncService>,
    Path(ticket_id): Path<String>,
    req: Request,
) -> Result<Response, ApiError> {
    ensure_sync_authorized(&req)?;
    let offset = parse_range_start(req.headers());
    let (bytes, total, sha) = sync
        .fs
        .read_xfer_slice(&ticket_id, offset)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = if offset > 0 {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if let Ok(hv) = HeaderValue::from_str(&sha) {
        resp.headers_mut()
            .insert(header::HeaderName::from_static("x-astmora-sha256"), hv);
    }
    if let Ok(hv) = HeaderValue::from_str(&total.to_string()) {
        resp.headers_mut()
            .insert(header::HeaderName::from_static("x-astmora-total-size"), hv);
    }
    Ok(resp)
}

/// `PUT /api/sync/v1/fs/xfer/{ticket_id}` — resumable chunked large-file upload.
pub async fn fs_xfer_upload(
    Extension(sync): Extension<SyncService>,
    Path(ticket_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    ensure_sync_authorized(&req)?;
    let resume_offset = req
        .headers()
        .get("x-resume-offset")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let is_final = req
        .headers()
        .get("x-final-chunk")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim() != "0" && !s.trim().eq_ignore_ascii_case("false"))
        .unwrap_or(true);
    let chunk = axum::body::to_bytes(req.into_body(), MAX_SYNC_HTTP_BODY_BYTES)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取分块失败：{e}")))?;
    let (bytes_received, finalized, cursor) = sync
        .fs
        .write_xfer_chunk(&ticket_id, resume_offset, &chunk, is_final)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({
        "ok": true,
        "bytes_received": bytes_received,
        "finalized": finalized,
        "server_cursor": cursor,
    })))
}
