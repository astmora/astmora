use axum::{
    extract::{Extension, Path, Request, State},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

use crate::{
    daemon::{DaemonManager, PairExchangeRequest, UpdateDaemonAuthRequest},
    mesh::{is_true_local_request, MeshManager, MeshPeerContext},
};

use super::{ApiError, AppState};

pub async fn get_daemon_info(
    State(state): State<AppState>,
    Extension(daemon): Extension<DaemonManager>,
    Extension(web_access): Extension<crate::web_access::ServerWebAccess>,
    mesh: Option<Extension<MeshManager>>,
) -> Json<Value> {
    let acp_agents = state.llm.acp().list_agents();
    let web_view = web_access.state_view(false).await;
    let mut info = daemon.info_view(&acp_agents, web_view.running, web_view.urls);
    if let Some(Extension(mesh_mgr)) = mesh {
        let mesh_view = mesh_mgr.status_view().await;
        info.apply_mesh_status(&mesh_view);
    }
    Json(serde_json::to_value(info).unwrap_or_else(|_| json!({})))
}

pub async fn create_pairing_ticket(
    Extension(daemon): Extension<DaemonManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生端 (CLI / TUI / 桌面端) 生成配对二维码",
        ));
    }
    let ttl_secs = req.uri().query().and_then(|q| {
        q.split('&').find_map(|pair| {
            let mut it = pair.splitn(2, '=');
            if it.next() == Some("ttl") {
                it.next()?.parse::<u64>().ok()
            } else {
                None
            }
        })
    });
    let ticket = daemon
        .create_pairing_ticket(ttl_secs)
        .map_err(|msg| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, msg))?;
    Ok(Json(
        serde_json::to_value(ticket).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn exchange_pairing_code(
    Extension(daemon): Extension<DaemonManager>,
    Json(body): Json<PairExchangeRequest>,
) -> Result<Json<Value>, ApiError> {
    let resp = daemon
        .exchange_pairing_code(body)
        .map_err(|msg| ApiError::new(StatusCode::UNAUTHORIZED, msg))?;
    Ok(Json(
        serde_json::to_value(resp).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn list_paired_devices(
    Extension(daemon): Extension<DaemonManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机查看已配对设备列表",
        ));
    }
    let (require_remote_auth, devices) = daemon.list_paired_devices();
    Ok(Json(json!({
        "require_remote_auth": require_remote_auth,
        "devices": devices,
    })))
}

pub async fn revoke_paired_device(
    Extension(daemon): Extension<DaemonManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机吊销配对设备",
        ));
    }
    let removed = daemon
        .revoke_device(&id)
        .map_err(|msg| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, msg))?;
    if !removed {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("device '{id}' not found"),
        ));
    }
    Ok(Json(json!({ "revoked": id })))
}

pub async fn update_daemon_auth(
    Extension(daemon): Extension<DaemonManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机修改 Daemon 鉴权与身份设置",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: UpdateDaemonAuthRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let state = daemon
        .update_settings(body)
        .map_err(|msg| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, msg))?;
    Ok(Json(json!({
        "daemon_id": state.daemon_id,
        "name": state.name,
        "public_urls": state.public_urls,
        "require_remote_auth": state.require_remote_auth,
    })))
}

fn is_compute_share_path(path: &str) -> bool {
    path == "/api/mesh/rpc/compute-share/catalog"
        || path == "/api/mesh/rpc/compute-share/claim"
        || path.starts_with("/api/mesh/rpc/compute-share/forward/")
        || path == "/api/mesh/rpc/acp/agents"
        || path.starts_with("/api/mesh/rpc/acp/agents/")
        || path == "/api/mesh/rpc/acp/close"
        || path == "/api/mesh/rpc/acp/turn/ws"
}

fn is_remote_auth_exempt(path: &str) -> bool {
    path == "/health"
        || path == "/api/daemon/info"
        || path == "/api/pair/exchange"
        || path == "/install.sh"
        || path == "/install.ps1"
        || path.starts_with("/install/")
        || path.starts_with("/s/")
        || path.starts_with("/api/public/shares/")
        || path == "/dav"
        || path.starts_with("/dav/")
        || (path.starts_with("/api/channels/wecom/") && path.ends_with("/webhook"))
        || (path.starts_with("/api/channels/feishu/") && path.ends_with("/webhook"))
        || (path.starts_with("/api/channels/webhook/") && path.ends_with("/inbound"))
}

pub async fn remote_auth_middleware(req: Request, next: Next) -> Response {
    if req.method() == axum::http::Method::OPTIONS {
        return next.run(req).await;
    }
    let path = req.uri().path();
    if is_remote_auth_exempt(path) {
        return next.run(req).await;
    }
    if let Some(mesh_peer) = req.extensions().get::<MeshPeerContext>() {
        if mesh_peer.is_trusted_mesh()
            || mesh_peer
                .scopes
                .iter()
                .any(|s| s == astmora_mesh::SCOPE_WORKBENCH)
        {
            return next.run(req).await;
        }
        if mesh_peer
            .scopes
            .iter()
            .any(|s| s == astmora_mesh::SCOPE_COMPUTE)
            && is_compute_share_path(path)
        {
            return next.run(req).await;
        }
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "mesh_scope_denied",
                "message": "当前 Mesh 授权不包含 workbench 访问权限"
            })),
        )
            .into_response();
    }
    let Some(daemon) = req.extensions().get::<DaemonManager>().cloned() else {
        return next.run(req).await;
    };
    let peer = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0);
    if !daemon.is_remote_authorized(peer, req.headers(), req.uri().query()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "error": "device_token_required",
                "message": "远端访问需要先通过 `astmora pair` 配对获取设备凭证"
            })),
        )
            .into_response();
    }
    next.run(req).await
}
