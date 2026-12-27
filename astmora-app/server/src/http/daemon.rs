use axum::{
    extract::{ConnectInfo, Extension, Path, Request, State},
    http::{header, Extensions, HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

use crate::{
    daemon::{DaemonManager, PairExchangeRequest, UpdateDaemonAuthRequest},
    mesh::{
        is_local_or_same_account_mesh_or_trusted_web, is_local_or_trusted_web_request,
        ForwardedWebAccessRequest, MeshManager, MeshPeerContext,
    },
};

use super::{ApiError, AppState};

/// Shared authorization check for sensitive workbench endpoints (security policy, approval
/// resolution, credential reveal/delete, config mutation/export).
///
/// Permits local loopback, verified Web Access sessions (`TrustedWebAccessControl`), same-account
/// Mesh Attach peers, and paired LAN/WAN clients presenting a valid `device_token`/`ASTMORA_TOKEN`.
/// Strictly rejects untrusted Web Access forwards, cross-account Mesh peers, and unauthenticated
/// remote TCP callers (even if `require_remote_auth` was turned off).
pub(crate) fn is_trusted_workbench_client_parts(
    extensions: &Extensions,
    headers: &HeaderMap,
    query: Option<&str>,
) -> bool {
    if is_local_or_same_account_mesh_or_trusted_web(extensions) {
        return true;
    }
    if extensions.get::<MeshPeerContext>().is_some()
        || extensions.get::<ForwardedWebAccessRequest>().is_some()
    {
        return false;
    }
    extensions
        .get::<DaemonManager>()
        .is_some_and(|d| d.has_valid_paired_device_token(headers, query))
}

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
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生端或可信 Web 会话生成配对二维码",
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
    extensions: Extensions,
    Json(body): Json<PairExchangeRequest>,
) -> Result<Json<Value>, ApiError> {
    let client_key = extensions
        .get::<ConnectInfo<std::net::SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip().to_string())
        .unwrap_or_else(|| "local".to_owned());
    if let Err(msg) = daemon.check_pair_exchange_rate_limit(&client_key) {
        return Err(ApiError::new(StatusCode::TOO_MANY_REQUESTS, msg));
    }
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
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或可信 Web 会话查看已配对设备列表",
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
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或可信 Web 会话吊销配对设备",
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
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或可信 Web 会话修改 Daemon 鉴权与身份设置",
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
        || path == "/ready"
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
        || path.starts_with("/api/triggers/hook/")
}

/// Server-wide mandatory account login policy installed by `run_server()`.
/// When `required == true`, all workbench business APIs require a bound Astmora account
/// (offline-tolerant once signed in on this device; strictly gated before first sign-in or after logout).
#[derive(Clone, Copy, Debug)]
pub struct AccountAuthPolicy {
    pub required: bool,
}

impl AccountAuthPolicy {
    pub fn from_env_for_daemon() -> Self {
        let required = match std::env::var("ASTMORA_REQUIRE_AUTH")
            .ok()
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("0" | "false" | "off" | "no") => false,
            _ => true,
        };
        Self { required }
    }
}

fn is_account_auth_exempt(path: &str) -> bool {
    is_remote_auth_exempt(path)
        || path == "/"
        || path == "/api/auth/status"
        || path == "/api/auth/providers"
        || path.starts_with("/api/auth/")
        || path == "/api/billing/status"
        || path == "/api/mesh/status"
        || path.starts_with("/api/mesh/hub/")
        || path == "/api/web-access"
        || path.starts_with("/api/web-access/")
        || path == "/api/daemon/auth"
        || path.starts_with("/api/pair/")
}

fn is_private_lan_ip(ip: std::net::IpAddr) -> bool {
    match ip.to_canonical() {
        std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
        }
    }
}

pub async fn remote_auth_middleware(req: Request, next: Next) -> Response {
    if req.method() == axum::http::Method::OPTIONS {
        return next.run(req).await;
    }
    let path = req.uri().path();
    if is_remote_auth_exempt(path) {
        return next.run(req).await;
    }
    // Cross-site request / CSWSH guard: if a browser sends a non-trusted public `Origin`
    // directly to the loopback API port without an explicit paired token or Mesh/Web-Access
    // envelope, block it before loopback trust can be abused.
    if req.extensions().get::<MeshPeerContext>().is_none()
        && req.extensions().get::<ForwardedWebAccessRequest>().is_none()
    {
        if let Some(origin) = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let has_explicit_token = req
                .extensions()
                .get::<DaemonManager>()
                .is_some_and(|d| d.has_valid_paired_device_token(req.headers(), req.uri().query()));
            if !has_explicit_token && !crate::entitlement::is_origin_allowed_by_env(origin) {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "error": "cross_origin_forbidden",
                        "message": "拒绝来自未授权源的跨站请求"
                    })),
                )
                    .into_response();
            }
        }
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
    // Allow same-LAN direct mobile H.264 uplinks authenticated by their single-use 128-bit UUIDv4
    // `stream_id` slot (issued exclusively over the authenticated device bridge and consumed once).
    if path.starts_with("/api/control/mobile-uplink/")
        && peer.is_some_and(|addr| is_private_lan_ip(addr.ip()))
    {
        return next.run(req).await;
    }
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
    let require_account_auth = req
        .extensions()
        .get::<AccountAuthPolicy>()
        .map(|p| p.required)
        .unwrap_or_else(|| {
            matches!(
                std::env::var("ASTMORA_REQUIRE_AUTH")
                    .ok()
                    .map(|s| s.trim().to_ascii_lowercase())
                    .as_deref(),
                Some("1" | "true" | "on" | "yes")
            )
        });
    if require_account_auth && !is_account_auth_exempt(path) {
        if let Some(mesh) = req.extensions().get::<crate::mesh::MeshManager>() {
            if !mesh.has_bound_account().await {
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({
                        "error": "account_login_required",
                        "message": "请先登录 Astmora 账号后再使用本软件"
                    })),
                )
                    .into_response();
            }
        }
    }
    next.run(req).await
}

/// Propagates or mints an ASCII `X-Request-Id` correlation header on every HTTP response.
pub async fn request_id_middleware(req: Request, next: Next) -> Response {
    let req_id = req
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128 && s.is_ascii())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let mut resp = next.run(req).await;
    if let Ok(val) = axum::http::HeaderValue::from_str(&req_id) {
        resp.headers_mut().insert(
            axum::http::header::HeaderName::from_static("x-request-id"),
            val,
        );
    }
    resp
}
