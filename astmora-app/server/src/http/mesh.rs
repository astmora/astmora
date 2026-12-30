use astmora_mesh::{
    proto::{
        CreateMeshGroupInviteRequest, CreateMeshGroupRequest, MeshGroupRole,
        UpdateMeshGroupRequest,
    },
    PairInviteMode,
};
use axum::{
    body::Bytes,
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        DefaultBodyLimit, Extension, Path, Query, Request, State,
    },
    http::{header::AUTHORIZATION, HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::any,
    Json, Router,
};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot, watch},
};
use uuid::Uuid;

use crate::{
    llm::{AcpEvent, AcpMcpServer, AcpTurnRequest},
    mesh::{
        build_mesh_group_invite_qr, is_authorized_mesh_rpc_peer,
        is_local_or_same_account_mesh_or_trusted_web, is_local_or_trusted_web_request,
        is_true_local_request, parse_mesh_group_join_input, MeshManager, MeshPeerContext,
    },
    mesh_network::{CreateJumpRuleRequest, ExitNetworkPatch, UpdateJumpRuleRequest},
    runtime::{
        patch::{commit_apply_patch, prepare_apply_patch},
        tools::{
            execute_bash, execute_edit, execute_glob, execute_grep, execute_read, execute_write,
        },
        ToolExecutionOutput,
    },
};

use super::{ApiError, AppState};

const ACP_WS_START_TIMEOUT: Duration = Duration::from_secs(15);
const ACP_WS_CANCEL_GRACE: Duration = Duration::from_secs(5);
const ACP_WS_MAX_PRE_START_FRAMES: usize = 16;
const MAX_ACP_PROMPT_BYTES: usize = 512 * 1024;
const MESH_MCP_TUNNEL_TIMEOUT: Duration = Duration::from_secs(330);
const MESH_MCP_TUNNEL_MAX_BODY_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Deserialize)]
pub struct MeshAuthBody {
    #[serde(default)]
    pub hub_url: Option<String>,
    #[serde(default)]
    pub handle: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    pub password: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AuthProvidersQuery {
    #[serde(default)]
    pub hub_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MeshSendEmailCodeBody {
    #[serde(default)]
    pub hub_url: Option<String>,
    pub email: String,
    #[serde(default)]
    pub purpose: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MeshEmailLoginBody {
    #[serde(default)]
    pub hub_url: Option<String>,
    pub email: String,
    pub code: String,
    #[serde(default)]
    pub handle: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MeshOAuthStartBody {
    #[serde(default)]
    pub hub_url: Option<String>,
    pub provider: String,
    #[serde(default)]
    pub client_kind: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MeshOAuthPollBody {
    #[serde(default)]
    pub hub_url: Option<String>,
    pub poll_id: String,
    pub poll_secret: String,
    #[serde(default)]
    pub device_name: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct MeshCreateInviteBody {
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub ttl_secs: Option<u64>,
    #[serde(default)]
    pub mode: PairInviteMode,
}

#[derive(Debug, Deserialize)]
pub struct MeshRedeemInviteBody {
    pub code_or_uri: String,
}

#[derive(Debug, Deserialize)]
pub struct MeshOpenTunnelBody {
    pub node_id: String,
}

#[derive(Debug, Deserialize)]
pub struct MeshTunUpdateBody {
    pub enabled: bool,
    #[serde(default)]
    pub interface_name: Option<String>,
}

// ============================================================================
// Input validation helpers (SSRF / parameter bounds)
// ============================================================================

fn bad_request(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}

/// Validate an Astmora Hub base URL. Delegates to [`crate::mesh::validate_mesh_hub_url`] so all
/// entry points (HTTP API, pairing URIs, group invites, startup) enforce the exact same policy.
pub fn validate_hub_url(raw: &str) -> Result<String, ApiError> {
    let url = crate::mesh::validate_mesh_hub_url(raw).map_err(bad_request)?;
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

pub fn validate_optional_hub_url(opt: Option<String>) -> Result<Option<String>, ApiError> {
    match opt {
        None => Ok(None),
        Some(raw) => {
            if raw.trim().is_empty() {
                Ok(None)
            } else {
                validate_hub_url(&raw).map(Some)
            }
        }
    }
}

fn validate_mesh_id(raw: &str, field: &str, max_len: usize) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(bad_request(format!("{field} 不能为空")));
    }
    if trimmed.chars().count() > max_len {
        return Err(bad_request(format!(
            "{field} 长度不能超过 {max_len} 个字符"
        )));
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(bad_request(format!("{field} 含有控制字符或空白")));
    }
    Ok(trimmed.to_owned())
}

fn validate_optional_device_name(raw: Option<String>) -> Result<Option<String>, ApiError> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > 128 {
        return Err(bad_request("device_name 长度不能超过 128 个字符"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(bad_request("device_name 含有控制字符"));
    }
    Ok(Some(trimmed.to_owned()))
}

fn validate_auth_fields(
    handle: &str,
    password: &str,
    device_name: Option<String>,
) -> Result<(String, String, Option<String>), ApiError> {
    let handle = handle.trim();
    if handle.is_empty() {
        return Err(bad_request("handle 不能为空"));
    }
    if handle.chars().count() > 128 {
        return Err(bad_request("handle 长度不能超过 128 个字符"));
    }
    if handle.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(bad_request("handle 含有控制字符或空白"));
    }
    if password.is_empty() {
        return Err(bad_request("password 不能为空"));
    }
    if password.len() > 512 {
        return Err(bad_request("password 长度不能超过 512 字节"));
    }
    if password.chars().any(char::is_control) {
        return Err(bad_request("password 含有控制字符"));
    }
    let device_name = validate_optional_device_name(device_name)?;
    Ok((handle.to_owned(), password.to_owned(), device_name))
}

fn validate_invite_params(
    body: MeshCreateInviteBody,
) -> Result<(Vec<String>, Option<u64>, PairInviteMode), ApiError> {
    if let Some(ttl) = body.ttl_secs {
        if !(60..=2_592_000).contains(&ttl) {
            return Err(bad_request("ttl_secs 必须在 60 ~ 2592000 秒之间"));
        }
    }
    if body.scopes.len() > 32 {
        return Err(bad_request("scopes 数量不能超过 32 项"));
    }
    let mut scopes = Vec::with_capacity(body.scopes.len());
    for scope in &body.scopes {
        scopes.push(validate_mesh_id(scope, "scope", 64)?);
    }
    Ok((scopes, body.ttl_secs, body.mode))
}

fn validate_redeem_code(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(bad_request("code_or_uri 不能为空"));
    }
    if trimmed.len() > 4096 {
        return Err(bad_request("code_or_uri 长度不能超过 4096 字节"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(bad_request("code_or_uri 含有控制字符"));
    }
    Ok(trimmed.to_owned())
}

fn validate_tool_body(name: &str, arguments: Value) -> Result<(String, Value), ApiError> {
    let tool_name = validate_mesh_id(name, "tool name", 64)?.to_ascii_lowercase();
    let args = match arguments {
        Value::Null => json!({}),
        Value::Object(_) => arguments,
        _ => return Err(bad_request("arguments 必须是 JSON 对象")),
    };
    Ok((tool_name, args))
}

pub async fn get_auth_status(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Json<Value> {
    let view = mesh.status_view().await;
    let require_auth = req
        .extensions()
        .get::<crate::http::daemon::AccountAuthPolicy>()
        .map(|p| p.required)
        .unwrap_or_else(|| {
            !matches!(
                std::env::var("ASTMORA_REQUIRE_AUTH")
                    .ok()
                    .map(|s| s.trim().to_ascii_lowercase())
                    .as_deref(),
                Some("0" | "false" | "off" | "no")
            )
        });
    let authenticated = view.auth_mode == "account";
    let hub_url = if view.hub_url.trim().is_empty() {
        crate::mesh::resolve_default_hub_url()
    } else {
        view.hub_url.clone()
    };
    Json(json!({
        "require_auth": require_auth,
        "authenticated": authenticated,
        "account_id": view.account_id,
        "account_handle": view.account_handle,
        "account_email": view.account_email,
        "account_display_name": view.account_display_name,
        "account_avatar_url": view.account_avatar_url,
        "hub_url": hub_url,
        "default_hub_url": crate::mesh::resolve_default_hub_url(),
        "mesh_status": view.status,
        "node_id": view.node_id,
        "device_name": view.device_name,
    }))
}

pub async fn get_auth_providers(
    Extension(mesh): Extension<MeshManager>,
    Query(query): Query<AuthProvidersQuery>,
) -> Result<Json<Value>, ApiError> {
    let hub_url = validate_optional_hub_url(query.hub_url)?;
    match mesh.hub_auth_providers(hub_url.clone()).await {
        Ok((resolved_hub, info)) => Ok(Json(json!({
            "hub_url": resolved_hub,
            "reachable": true,
            "allow_register": info.allow_register,
            "auth_providers": info.auth_providers,
        }))),
        Err(err) => {
            let fallback_hub = hub_url.unwrap_or_else(crate::mesh::resolve_default_hub_url);
            Ok(Json(json!({
                "hub_url": fallback_hub,
                "reachable": false,
                "allow_register": true,
                "auth_providers": {
                    "password": true,
                    "email_code": true,
                    "google": true,
                    "github": true,
                    "require_email_register": false,
                },
                "error": err,
            })))
        }
    }
}

pub async fn hub_send_email_code(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话发送登录验证码",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: MeshSendEmailCodeBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let hub_url = validate_optional_hub_url(body.hub_url)?;
    let email = body.email.trim().to_owned();
    if email.is_empty() || email.len() > 254 {
        return Err(bad_request("请输入有效的邮箱地址"));
    }
    let resp = mesh
        .hub_send_email_code(hub_url, email, body.purpose)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(serde_json::to_value(resp).unwrap_or_else(|_| json!({}))))
}

pub async fn hub_email_login(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话进行邮箱登录",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: MeshEmailLoginBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let hub_url = validate_optional_hub_url(body.hub_url)?;
    let device_name = validate_optional_device_name(body.device_name)?;
    let email = body.email.trim().to_owned();
    let code = body.code.trim().to_owned();
    if email.is_empty() || code.is_empty() {
        return Err(bad_request("请输入邮箱和验证码"));
    }
    let view = mesh
        .hub_email_login(hub_url, email, code, body.handle, body.password, device_name)
        .await
        .map_err(|msg| ApiError::new(StatusCode::UNAUTHORIZED, msg))?;
    Ok(Json(serde_json::to_value(view).unwrap_or_else(|_| json!({}))))
}

pub async fn hub_oauth_start(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话发起第三方登录",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: MeshOAuthStartBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let hub_url = validate_optional_hub_url(body.hub_url)?;
    let provider = validate_mesh_id(&body.provider, "provider", 32)?.to_ascii_lowercase();
    let (resolved_hub, started) = mesh
        .hub_oauth_start(hub_url, provider, body.client_kind)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(json!({
        "hub_url": resolved_hub,
        "provider": started.provider,
        "auth_url": started.auth_url,
        "poll_id": started.poll_id,
        "poll_secret": started.poll_secret,
        "expires_in_secs": started.expires_in_secs,
    })))
}

pub async fn hub_oauth_poll(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话轮询第三方登录状态",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: MeshOAuthPollBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let hub_url = validate_optional_hub_url(body.hub_url)?;
    let device_name = validate_optional_device_name(body.device_name)?;
    let poll_id = validate_mesh_id(&body.poll_id, "poll_id", 128)?;
    let poll_secret = validate_mesh_id(&body.poll_secret, "poll_secret", 128)?;
    let res = mesh
        .hub_oauth_poll(hub_url, poll_id, poll_secret, device_name)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(res))
}

pub async fn get_mesh_status(Extension(mesh): Extension<MeshManager>) -> Json<Value> {
    let view = mesh.status_view().await;
    Json(serde_json::to_value(view).unwrap_or_else(|_| json!({})))
}

pub async fn hub_connect(
    Extension(_mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话配置 Astmora Hub",
        ));
    }
    Err(ApiError::new(
        StatusCode::FORBIDDEN,
        "已关闭免账号匿名模式，请先登录或注册 Astmora 账号后再使用",
    ))
}

pub async fn hub_register(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话绑定 Astmora Hub 账号",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: MeshAuthBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let hub_url = validate_optional_hub_url(body.hub_url)?;
    let device_name = validate_optional_device_name(body.device_name)?;
    let email = body
        .email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let handle = {
        let h = body.handle.trim();
        if h.is_empty() {
            None
        } else {
            if h.chars().count() > 128 || h.chars().any(|c| c.is_control() || c.is_whitespace()) {
                return Err(bad_request("用户名格式无效"));
            }
            Some(h.to_owned())
        }
    };
    if email.is_none() && handle.is_none() {
        return Err(bad_request("请输入邮箱地址或用户名"));
    }
    if body.password.len() < 6 || body.password.len() > 512 || body.password.chars().any(char::is_control) {
        return Err(bad_request("密码长度须在 6 ~ 512 字节且不含控制字符"));
    }
    let view = if email.is_some() || body.code.is_some() || body.display_name.is_some() {
        mesh.hub_register_ex(
            hub_url,
            handle,
            email,
            body.code.map(|c| c.trim().to_owned()).filter(|c| !c.is_empty()),
            body.password,
            body.display_name,
            device_name,
        )
        .await
    } else {
        mesh.hub_auth(true, hub_url, handle.unwrap_or_default(), body.password, device_name)
            .await
    }
    .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(
        serde_json::to_value(view).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn hub_login(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话登录 Astmora Hub 账号",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: MeshAuthBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let hub_url = validate_optional_hub_url(body.hub_url)?;
    let (handle, password, device_name) =
        validate_auth_fields(&body.handle, &body.password, body.device_name)?;
    let view = mesh
        .hub_auth(false, hub_url, handle, password, device_name)
        .await
        .map_err(|msg| ApiError::new(StatusCode::UNAUTHORIZED, msg))?;
    Ok(Json(
        serde_json::to_value(view).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn hub_logout(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话退出 Astmora Hub 登录",
        ));
    }
    let view = mesh
        .hub_logout()
        .await
        .map_err(|msg| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, msg))?;
    Ok(Json(
        serde_json::to_value(view).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn hub_unbind(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话解绑 Astmora Hub 账号",
        ));
    }
    let view = mesh
        .hub_unbind_account()
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(
        serde_json::to_value(view).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn list_mesh_nodes(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端、同账号接入端或可信 Web 会话查看或拉起 Mesh 节点列表",
        ));
    }
    let nodes = mesh
        .list_nodes()
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(json!({ "nodes": nodes })))
}

#[derive(Debug, Deserialize)]
pub struct RenameMeshDeviceBody {
    pub name: String,
}

fn map_rename_mesh_error(msg: String) -> ApiError {
    let code = if msg.contains("403") || msg.contains("another account") {
        StatusCode::FORBIDDEN
    } else if msg.contains("404") || msg.contains("not found") {
        StatusCode::NOT_FOUND
    } else if msg.contains("不能为空") || msg.contains("长度") || msg.contains("控制字符") {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::BAD_GATEWAY
    };
    ApiError::new(code, msg)
}

pub async fn rename_mesh_self(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话修改本机设备名称",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: RenameMeshDeviceBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let res = mesh
        .rename_device(None, &body.name)
        .await
        .map_err(map_rename_mesh_error)?;
    Ok(Json(serde_json::to_value(res).unwrap_or_else(|_| json!({}))))
}

pub async fn rename_mesh_node(
    Extension(mesh): Extension<MeshManager>,
    Path(node_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话修改设备名称",
        ));
    }
    let node_id = validate_mesh_id(&node_id, "node_id", 128)?;
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: RenameMeshDeviceBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let res = mesh
        .rename_device(Some(&node_id), &body.name)
        .await
        .map_err(map_rename_mesh_error)?;
    Ok(Json(serde_json::to_value(res).unwrap_or_else(|_| json!({}))))
}

#[derive(Debug, Deserialize)]
pub struct SetMeshNodeIpBody {
    pub mesh_ip: String,
    #[serde(default = "default_true")]
    pub swap: bool,
}

fn default_true() -> bool {
    true
}

pub async fn set_mesh_node_ip(
    Extension(mesh): Extension<MeshManager>,
    Path(node_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话修改设备虚拟组网 IP",
        ));
    }
    let node_id = validate_mesh_id(&node_id, "node_id", 128)?;
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: SetMeshNodeIpBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let res = mesh
        .set_device_mesh_ip(&node_id, &body.mesh_ip, body.swap)
        .await
        .map_err(|msg| {
            let code = if msg.contains("占用") || msg.contains("409") {
                StatusCode::CONFLICT
            } else if msg.contains("无效") || msg.contains("400") {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::BAD_GATEWAY
            };
            ApiError::new(code, msg)
        })?;
    Ok(Json(serde_json::to_value(res).unwrap_or_else(|_| json!({}))))
}

#[derive(Deserialize)]
struct SetMeshNodeDomainBody {
    #[serde(default)]
    mesh_domain: Option<String>,
}

pub async fn set_mesh_node_domain(
    Extension(mesh): Extension<MeshManager>,
    Path(node_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话修改设备私网域名",
        ));
    }
    let node_id = validate_mesh_id(&node_id, "node_id", 128)?;
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: SetMeshNodeDomainBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let res = mesh
        .set_device_mesh_domain(&node_id, body.mesh_domain.as_deref())
        .await
        .map_err(|msg| {
            let code = if msg.contains("占用") || msg.contains("409") {
                StatusCode::CONFLICT
            } else if msg.contains("403") || msg.contains("无权") || msg.contains("关闭") {
                StatusCode::FORBIDDEN
            } else if msg.contains("必须") || msg.contains("只能") || msg.contains("400") {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::BAD_GATEWAY
            };
            ApiError::new(code, msg)
        })?;
    Ok(Json(serde_json::to_value(res).unwrap_or_else(|_| json!({}))))
}

pub async fn compact_mesh_ips(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话整理虚拟组网 IP",
        ));
    }
    let res = mesh
        .compact_mesh_ips()
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(serde_json::to_value(res).unwrap_or_else(|_| json!({}))))
}

pub async fn ping_mesh_node(
    Extension(mesh): Extension<MeshManager>,
    Path(node_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端、同账号接入端或可信 Web 会话发起 Mesh Ping 探测",
        ));
    }
    let node_id = validate_mesh_id(&node_id, "node_id", 128)?;
    let report = mesh
        .ping_node(&node_id)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(
        serde_json::to_value(report).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn create_mesh_pair_invite(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话生成 Mesh 跨账号配对码",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: MeshCreateInviteBody = if bytes.is_empty() {
        MeshCreateInviteBody::default()
    } else {
        serde_json::from_slice(&bytes)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?
    };
    let (scopes, ttl_secs, mode) = validate_invite_params(body)?;
    let invite = mesh
        .create_pair_invite(scopes, ttl_secs, mode)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(
        serde_json::to_value(invite).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn redeem_mesh_pair_invite(
    State(state): State<AppState>,
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话兑换 Mesh 配对码",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: MeshRedeemInviteBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let code_or_uri = validate_redeem_code(&body.code_or_uri)?;
    let grant = mesh
        .redeem_pair_invite(&code_or_uri)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    crate::compute_share::handle_redeemed_share_claim(
        &state.config,
        &mesh,
        &code_or_uri,
        &grant.owner_node_id,
    )
    .await;
    Ok(Json(
        serde_json::to_value(grant).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn list_mesh_grants(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话查看 Mesh 跨账号授权",
        ));
    }
    let grants = mesh
        .list_grants()
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(json!({ "grants": grants })))
}

pub async fn revoke_mesh_grant(
    Extension(mesh): Extension<MeshManager>,
    Path(grant_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话吊销 Mesh 跨账号授权",
        ));
    }
    let grant_id = validate_mesh_id(&grant_id, "grant_id", 128)?;
    mesh.revoke_grant(&grant_id)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(json!({ "ok": true, "revoked": grant_id })))
}

pub async fn open_mesh_tunnel(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话开启 Mesh 回环隧道",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: MeshOpenTunnelBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let node_id = validate_mesh_id(&body.node_id, "node_id", 128)?;
    let tunnel = mesh
        .open_tunnel(&node_id)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(
        serde_json::to_value(tunnel).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn close_mesh_tunnel(
    Extension(mesh): Extension<MeshManager>,
    Path(node_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话关闭 Mesh 回环隧道",
        ));
    }
    let node_id = validate_mesh_id(&node_id, "node_id", 128)?;
    let closed = mesh.close_tunnel(&node_id).await;
    Ok(Json(
        json!({ "ok": true, "closed": closed, "node_id": node_id }),
    ))
}

// ============================================================================
// Multi-Group Device Mesh Management Endpoints (`/api/mesh/groups*`)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct JoinMeshGroupBody {
    pub code: String,
}

#[derive(Debug, Deserialize)]
pub struct UpdateMeshGroupMemberBody {
    pub role: MeshGroupRole,
}

fn enrich_mesh_group_invite_value(val: &mut Value, hub_url: &str) {
    let Some(obj) = val.as_object_mut() else {
        return;
    };
    let Some(code) = obj
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
    else {
        return;
    };
    if let Some((invite_uri, qr_svg)) = build_mesh_group_invite_qr(hub_url, &code) {
        obj.insert("invite_uri".to_owned(), Value::String(invite_uri));
        obj.insert("qr_svg".to_owned(), Value::String(qr_svg));
    }
}

fn enrich_mesh_group_value(val: &mut Value, hub_url: &str) {
    if let Some(inv) = val.get_mut("active_invite") {
        enrich_mesh_group_invite_value(inv, hub_url);
    }
}

pub async fn list_mesh_groups(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端、同账号接入端或可信 Web 会话管理 Mesh 分组",
        ));
    }
    let groups = mesh
        .list_mesh_groups()
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    let hub_url = mesh.active_hub_url().await;
    let group_vals: Vec<Value> = groups
        .into_iter()
        .map(|g| {
            let mut v = serde_json::to_value(g).unwrap_or_else(|_| json!({}));
            enrich_mesh_group_value(&mut v, &hub_url);
            v
        })
        .collect();
    Ok(Json(json!({ "groups": group_vals })))
}

pub async fn create_mesh_group(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话创建 Mesh 分组",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: CreateMeshGroupRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let group = mesh.create_mesh_group(body).await.map_err(|msg| {
        let code = if msg.contains("403") || msg.contains("不支持手动创建分组") {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::BAD_REQUEST
        };
        ApiError::new(code, msg)
    })?;
    Ok(Json(
        serde_json::to_value(group).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn get_mesh_group(
    Extension(mesh): Extension<MeshManager>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_same_account_mesh_or_trusted_web(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端、同账号接入端或可信 Web 会话查看 Mesh 分组详情",
        ));
    }
    let group_id = validate_mesh_id(&group_id, "group_id", 128)?;
    let group = mesh
        .get_mesh_group(&group_id)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    let hub_url = mesh.active_hub_url().await;
    let mut val = serde_json::to_value(group).unwrap_or_else(|_| json!({}));
    enrich_mesh_group_value(&mut val, &hub_url);
    Ok(Json(val))
}

pub async fn update_mesh_group(
    Extension(mesh): Extension<MeshManager>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话修改 Mesh 分组",
        ));
    }
    let group_id = validate_mesh_id(&group_id, "group_id", 128)?;
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: UpdateMeshGroupRequest = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let group = mesh
        .update_mesh_group(&group_id, body)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    let hub_url = mesh.active_hub_url().await;
    let mut val = serde_json::to_value(group).unwrap_or_else(|_| json!({}));
    enrich_mesh_group_value(&mut val, &hub_url);
    Ok(Json(val))
}

pub async fn delete_mesh_group(
    Extension(mesh): Extension<MeshManager>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话解散 Mesh 分组",
        ));
    }
    let group_id = validate_mesh_id(&group_id, "group_id", 128)?;
    mesh.delete_mesh_group(&group_id)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    Ok(Json(json!({ "ok": true, "group_id": group_id })))
}

pub async fn create_mesh_group_invite(
    Extension(mesh): Extension<MeshManager>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话生成 Mesh 分组邀请码",
        ));
    }
    let group_id = validate_mesh_id(&group_id, "group_id", 128)?;
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: CreateMeshGroupInviteRequest = if bytes.is_empty() {
        CreateMeshGroupInviteRequest::default()
    } else {
        serde_json::from_slice(&bytes)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?
    };
    let invite = mesh
        .create_mesh_group_invite(&group_id, body)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    let hub_url = mesh.active_hub_url().await;
    let mut val = serde_json::to_value(invite).unwrap_or_else(|_| json!({}));
    enrich_mesh_group_invite_value(&mut val, &hub_url);
    Ok(Json(val))
}

pub async fn revoke_mesh_group_invite(
    Extension(mesh): Extension<MeshManager>,
    Path((group_id, invite_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话撤销 Mesh 分组邀请码",
        ));
    }
    let group_id = validate_mesh_id(&group_id, "group_id", 128)?;
    let invite_id = validate_mesh_id(&invite_id, "invite_id", 128)?;
    mesh.revoke_mesh_group_invite(&group_id, &invite_id)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    Ok(Json(json!({ "ok": true, "invite_id": invite_id })))
}

pub async fn join_mesh_group(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话加入 Mesh 分组",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: JoinMeshGroupBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let code = validate_redeem_code(&body.code)?;
    let (_, hub_opt) = parse_mesh_group_join_input(&code).map_err(bad_request)?;
    if let Some(ref hub_url) = hub_opt {
        validate_hub_url(hub_url)?;
    }
    let group = mesh
        .join_mesh_group(&code)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    let hub_url = mesh.active_hub_url().await;
    let mut val = serde_json::to_value(group).unwrap_or_else(|_| json!({}));
    enrich_mesh_group_value(&mut val, &hub_url);
    Ok(Json(val))
}

pub async fn update_mesh_group_member(
    Extension(mesh): Extension<MeshManager>,
    Path((group_id, node_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话管理 Mesh 分组成员角色",
        ));
    }
    let group_id = validate_mesh_id(&group_id, "group_id", 128)?;
    let node_id = validate_mesh_id(&node_id, "node_id", 128)?;
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: UpdateMeshGroupMemberBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let member = mesh
        .update_mesh_group_member(&group_id, &node_id, body.role)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    Ok(Json(
        serde_json::to_value(member).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn remove_mesh_group_member(
    Extension(mesh): Extension<MeshManager>,
    Path((group_id, node_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_local_or_trusted_web_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端或可信 Web 会话移除或退出 Mesh 分组",
        ));
    }
    let group_id = validate_mesh_id(&group_id, "group_id", 128)?;
    let node_id = validate_mesh_id(&node_id, "node_id", 128)?;
    mesh.remove_mesh_group_member(&group_id, &node_id)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    Ok(Json(
        json!({ "ok": true, "group_id": group_id, "node_id": node_id }),
    ))
}

// ============================================================================
// Mesh Network Management (Exit Node, Subnet Router & Jump Port Forwards)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct MeshNetworkProbeBody {
    pub jump_node_id: String,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub purpose: astmora_mesh::ForwardPurpose,
}

/// Loopback-only guard for the six `/api/mesh/network/*` admin routes.
///
/// This only rejected requests carrying [`MeshPeerContext`], which left exit-node / subnet-router
/// / jump-rule configuration readable and writable by ANY host that could reach the management
/// port (LAN hosts, or a Mesh peer hitting the port directly). It now matches every other Mesh
/// admin route: loopback + no `MeshPeerContext`.
fn ensure_local_network_admin(req: &Request) -> Result<(), ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机客户端访问 Mesh 网络管理接口（出口节点 / 子网路由 / 跳板端口）",
        ));
    }
    Ok(())
}

pub async fn get_mesh_tun_status(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机客户端查看虚拟网卡状态",
        ));
    }
    let snap = mesh.tun_status().await;
    Ok(Json(
        serde_json::to_value(snap).unwrap_or_else(|_| json!({ "running": false })),
    ))
}

pub async fn update_mesh_tun(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机客户端开关虚拟网卡 (TUN)",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| bad_request(format!("invalid body: {e}")))?;
    let body: MeshTunUpdateBody = serde_json::from_slice(&bytes)
        .map_err(|e| bad_request(format!("invalid tun config json: {e}")))?;
    let snap = mesh
        .set_tun_enabled(body.enabled, body.interface_name)
        .await
        .map_err(bad_request)?;
    Ok(Json(
        serde_json::to_value(snap).unwrap_or_else(|_| json!({ "running": false })),
    ))
}

pub async fn get_mesh_network_status(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    ensure_local_network_admin(&req)?;
    let view = mesh.network_status().await;
    Ok(Json(
        serde_json::to_value(view).unwrap_or_else(|_| json!({ "ok": false })),
    ))
}

pub async fn update_mesh_exit_network(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    ensure_local_network_admin(&req)?;
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| bad_request(format!("invalid body: {e}")))?;
    let patch: ExitNetworkPatch = serde_json::from_slice(&bytes)
        .map_err(|e| bad_request(format!("invalid exit config json: {e}")))?;
    let view = mesh
        .update_exit_network(patch)
        .await
        .map_err(bad_request)?;
    Ok(Json(
        serde_json::to_value(view).unwrap_or_else(|_| json!({ "ok": false })),
    ))
}

pub async fn create_mesh_jump_rule(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    ensure_local_network_admin(&req)?;
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
        .await
        .map_err(|e| bad_request(format!("invalid body: {e}")))?;
    let body: CreateJumpRuleRequest = serde_json::from_slice(&bytes)
        .map_err(|e| bad_request(format!("invalid jump rule json: {e}")))?;
    let view = mesh.create_jump_rule(body).await.map_err(bad_request)?;
    Ok(Json(
        serde_json::to_value(view).unwrap_or_else(|_| json!({ "ok": false })),
    ))
}

pub async fn update_mesh_jump_rule(
    Extension(mesh): Extension<MeshManager>,
    Path(rule_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    ensure_local_network_admin(&req)?;
    let rule_id = validate_mesh_id(&rule_id, "id", 128)?;
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
        .await
        .map_err(|e| bad_request(format!("invalid body: {e}")))?;
    let body: UpdateJumpRuleRequest = serde_json::from_slice(&bytes)
        .map_err(|e| bad_request(format!("invalid jump rule update json: {e}")))?;
    let view = mesh
        .update_jump_rule(&rule_id, body)
        .await
        .map_err(bad_request)?;
    Ok(Json(
        serde_json::to_value(view).unwrap_or_else(|_| json!({ "ok": false })),
    ))
}

pub async fn delete_mesh_jump_rule(
    Extension(mesh): Extension<MeshManager>,
    Path(rule_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    ensure_local_network_admin(&req)?;
    let rule_id = validate_mesh_id(&rule_id, "id", 128)?;
    let view = mesh
        .delete_jump_rule(&rule_id)
        .await
        .map_err(bad_request)?;
    Ok(Json(
        serde_json::to_value(view).unwrap_or_else(|_| json!({ "ok": false })),
    ))
}

pub async fn probe_mesh_network_target(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    ensure_local_network_admin(&req)?;
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| bad_request(format!("invalid body: {e}")))?;
    let body: MeshNetworkProbeBody = serde_json::from_slice(&bytes)
        .map_err(|e| bad_request(format!("invalid probe json: {e}")))?;
    let jump_node_id = validate_mesh_id(&body.jump_node_id, "jump_node_id", 128)?;
    if body.port == 0 {
        return Err(bad_request("目标端口必须为 1~65535"));
    }
    let res = mesh
        .probe_network_target(&jump_node_id, &body.host, body.port, body.purpose)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(res))
}

// ============================================================================
// Wildcard Public Domain Ingress Routes (Loopback Admin -> Hub)
// ============================================================================

pub async fn list_mesh_domain_routes(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    ensure_local_network_admin(&req)?;
    let resp = mesh
        .list_domain_routes()
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(
        serde_json::to_value(resp).unwrap_or_else(|_| json!({ "routes": [] })),
    ))
}

pub async fn create_mesh_domain_route(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    ensure_local_network_admin(&req)?;
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| bad_request(format!("invalid body: {e}")))?;
    let body: astmora_mesh::CreateDomainRouteRequest = serde_json::from_slice(&bytes)
        .map_err(|e| bad_request(format!("invalid domain route json: {e}")))?;
    let view = mesh
        .create_domain_route(body)
        .await
        .map_err(bad_request)?;
    Ok(Json(
        serde_json::to_value(view).unwrap_or_else(|_| json!({ "ok": true })),
    ))
}

pub async fn update_mesh_domain_route(
    Extension(mesh): Extension<MeshManager>,
    Path(route_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    ensure_local_network_admin(&req)?;
    let route_id = validate_mesh_id(&route_id, "id", 128)?;
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| bad_request(format!("invalid body: {e}")))?;
    let body: astmora_mesh::UpdateDomainRouteRequest = serde_json::from_slice(&bytes)
        .map_err(|e| bad_request(format!("invalid domain route patch json: {e}")))?;
    let view = mesh
        .update_domain_route(&route_id, body)
        .await
        .map_err(bad_request)?;
    Ok(Json(
        serde_json::to_value(view).unwrap_or_else(|_| json!({ "ok": true })),
    ))
}

pub async fn delete_mesh_domain_route(
    Extension(mesh): Extension<MeshManager>,
    Path(route_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    ensure_local_network_admin(&req)?;
    let route_id = validate_mesh_id(&route_id, "id", 128)?;
    mesh.delete_domain_route(&route_id)
        .await
        .map_err(bad_request)?;
    Ok(Json(json!({ "ok": true })))
}

// ============================================================================
// Authenticated Mesh-Peer-Only Remote Execution RPCs (Hands + Remote ACP)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct MeshRpcToolBody {
    pub name: String,
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Debug, Default, Deserialize)]
pub struct MeshRpcRefreshQuery {
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Debug, Deserialize)]
pub struct MeshRpcCloseAcpBody {
    pub agent_id: String,
    pub window_id: String,
    #[serde(default)]
    pub acp_agent: Option<String>,
}

fn compute_peer_namespace_prefix(remote_node_id: &str) -> String {
    let short: String = remote_node_id.trim().chars().take(12).collect();
    format!("mesh-compute:{short}")
}

fn namespace_compute_peer_id(remote_node_id: &str, raw: &str) -> String {
    format!("{}:{raw}", compute_peer_namespace_prefix(remote_node_id))
}

pub async fn rpc_info(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if is_authorized_mesh_rpc_peer(req.extensions()).is_none() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许已授权的 Astmora Mesh 同主人/工作台节点调用远端 RPC",
        ));
    }
    let agents = state.llm.acp().list_agents();
    Ok(Json(json!({
        "ok": true,
        "workspace": state.workspace_root.display().to_string(),
        "os": astmora_control::host_platform(),
        "arch": std::env::consts::ARCH,
        "hands": true,
        "full_disk": true,
        "acp_agents": agents,
    })))
}

pub async fn rpc_exec_tool(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if is_authorized_mesh_rpc_peer(req.extensions()).is_none() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许已授权的 Astmora Mesh 同主人/工作台节点执行远端手脚工具",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 8 * 1024 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: MeshRpcToolBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;

    let (tool_name, args) = validate_tool_body(&body.name, body.arguments)?;
    let base_cwd = state.workspace_root.clone();

    let output: ToolExecutionOutput = match tool_name.as_str() {
        "bash" | "shell" | "system_terminal" => execute_bash(&args, &base_cwd, None).await,
        "read" | "write" | "edit" | "apply_patch" | "glob" | "list" | "grep" | "search" => {
            let name_owned = tool_name.clone();
            tokio::task::spawn_blocking(move || match name_owned.as_str() {
                "read" => execute_read(&args, &base_cwd),
                "write" => execute_write(&args, &base_cwd),
                "edit" => execute_edit(&args, &base_cwd),
                "apply_patch" => match prepare_apply_patch(&args, &base_cwd) {
                    Ok(plan) => commit_apply_patch(plan),
                    Err(err) => ToolExecutionOutput::err(err),
                },
                "glob" | "list" => {
                    let mut glob_args = args;
                    if name_owned == "list" {
                        if let Some(map) = glob_args.as_object_mut() {
                            if map
                                .get("pattern")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .unwrap_or("")
                                .is_empty()
                            {
                                map.insert("pattern".to_owned(), json!("*"));
                            }
                        }
                    }
                    execute_glob(&glob_args, &base_cwd)
                }
                "grep" | "search" => execute_grep(&args, &base_cwd),
                _ => ToolExecutionOutput::err(format!("unsupported mesh tool: {name_owned}")),
            })
            .await
            .unwrap_or_else(|e| ToolExecutionOutput::err(format!("tool worker join error: {e}")))
        }
        other => ToolExecutionOutput::err(format!("unsupported remote mesh tool: {other}")),
    };

    Ok(Json(json!({
        "ok": output.ok,
        "content": output.content,
        "error_code": output.error_code,
        "tool_path": output.tool_path,
        "tool_paths": output.tool_paths,
    })))
}

fn authorize_acp_peer(extensions: &axum::http::Extensions) -> Result<MeshPeerContext, ApiError> {
    crate::mesh::is_authorized_compute_share_peer(extensions).ok_or_else(|| {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许已授权的 Astmora Mesh 节点使用远端 ACP",
        )
    })
}

fn ensure_opened_acp(
    state: &AppState,
    peer: &MeshPeerContext,
    agent_id: &str,
) -> Result<(), ApiError> {
    if crate::compute_share::is_compute_only(peer)
        && !crate::compute_share::acp_is_open_for_peer(&state.config, peer, agent_id)
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "该 ACP 引擎没有开放或该分享已停用",
        ));
    }
    Ok(())
}

pub async fn rpc_list_acp_agents(
    State(state): State<AppState>,
    Query(query): Query<MeshRpcRefreshQuery>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let peer = authorize_acp_peer(req.extensions())?;
    if query.refresh {
        state.llm.acp().refresh_catalog();
    }
    let mut agents = state.llm.acp().list_agents();
    if crate::compute_share::is_compute_only(&peer) {
        agents.retain(|agent| {
            crate::compute_share::acp_is_open_for_peer(&state.config, &peer, &agent.id)
        });
    }
    Ok(Json(json!({ "agents": agents })))
}

pub async fn rpc_probe_acp_agent(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<MeshRpcRefreshQuery>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let peer = authorize_acp_peer(req.extensions())?;
    if query.refresh {
        state.llm.acp().clear_probe_cooldown();
    }
    let id = validate_mesh_id(&id, "agent_id", 128)?;
    ensure_opened_acp(&state, &peer, &id)?;
    match state
        .llm
        .acp()
        .probe_agent(&id, &state.workspace_root)
        .await
    {
        Some(info) => Ok(Json(
            serde_json::to_value(info).unwrap_or_else(|_| json!({})),
        )),
        None => Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("acp agent '{id}' not found"),
        )),
    }
}

pub async fn rpc_close_acp_window(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let peer = authorize_acp_peer(req.extensions())?;
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: MeshRpcCloseAcpBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let agent_id = validate_mesh_id(&body.agent_id, "agent_id", 128)?;
    let window_id = validate_mesh_id(&body.window_id, "window_id", 128)?;
    let (close_agent_id, close_window_id) = if crate::compute_share::is_compute_only(&peer) {
        if let Some(raw_engine) = body
            .acp_agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let engine = validate_mesh_id(raw_engine, "acp_agent", 128)?;
            ensure_opened_acp(&state, &peer, &engine)?;
        }
        (
            namespace_compute_peer_id(&peer.remote_node_id, &agent_id),
            namespace_compute_peer_id(&peer.remote_node_id, &window_id),
        )
    } else {
        (agent_id, window_id)
    };
    state
        .llm
        .acp()
        .close_window(&close_agent_id, &close_window_id)
        .await;
    Ok(Json(json!({ "ok": true })))
}

pub async fn rpc_acp_turn_ws(
    State(state): State<AppState>,
    ws: WebSocketUpgrade,
    req: Request,
) -> Result<Response, ApiError> {
    let peer = authorize_acp_peer(req.extensions())?;
    Ok(ws.on_upgrade(move |socket| handle_mesh_acp_turn_socket(state, socket, peer)))
}

fn acp_remote_scratch_dir() -> PathBuf {
    let dir = std::env::temp_dir().join("astmora-acp-scratch");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn validate_acp_start_request(
    mut req: AcpTurnRequest,
    workspace_root: &std::path::Path,
) -> Result<AcpTurnRequest, String> {
    let agent = req.acp_agent.trim();
    if agent.is_empty() {
        return Err("acp_agent 不能为空".to_owned());
    }
    if agent.chars().count() > 128 {
        return Err("acp_agent 长度不能超过 128 个字符".to_owned());
    }
    if agent.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("acp_agent 含有控制字符或空白".to_owned());
    }
    req.acp_agent = agent.to_owned();

    if req.prompt.trim().is_empty() {
        return Err("prompt 不能为空".to_owned());
    }
    if req.prompt.len() > MAX_ACP_PROMPT_BYTES {
        return Err(format!("prompt 长度不能超过 {MAX_ACP_PROMPT_BYTES} 字节"));
    }

    // Never trust peer-supplied `mcp_servers` (Stdio spawns arbitrary local commands on this host,
    // and arbitrary Http entries allow SSRF against localhost services). Only the server-spawned
    // per-turn reverse MCP tunnel proxy may be injected when `mcp_tunnel == true`.
    req.mcp_servers.clear();
    // Never trust peer-supplied `extra_writable_roots`: host writable directories are governed
    // solely by this server's local SecurityPolicy.
    req.extra_writable_roots.clear();

    if req.remote_hands_only {
        // Brain/Hands split & compute-share isolation: never expose host `workspace_root`
        // or probe caller-supplied host paths on the compute machine.
        req.cwd = acp_remote_scratch_dir();
    } else if req.cwd.as_os_str().is_empty() {
        req.cwd = workspace_root.to_path_buf();
    } else {
        let cwd_str = req
            .cwd
            .to_str()
            .ok_or_else(|| "cwd 不是合法的 UTF-8 路径".to_owned())?;
        if cwd_str.chars().any(char::is_control) {
            return Err("cwd 含有控制字符".to_owned());
        }
        if !req.cwd.is_dir() {
            return Err(format!("cwd 不是已存在的目录: {cwd_str}"));
        }
    }
    Ok(req)
}

enum AcpHandshake {
    Start {
        req: AcpTurnRequest,
        mcp_tunnel: bool,
    },
    Error(String),
    Closed,
}

/// Wait for the `{"type":"start"}` handshake frame under a bounded timeout, enforcing the
/// pre-start frame budget and validating the decoded request. On failure the peer receives an
/// `{"type":"error"}` frame and the socket is closed.
async fn read_acp_start_request(
    ws_tx: &mut futures::stream::SplitSink<WebSocket, Message>,
    ws_rx: &mut futures::stream::SplitStream<WebSocket>,
    start_timeout: Duration,
    workspace_root: &std::path::Path,
    force_remote_hands: bool,
) -> Option<(AcpTurnRequest, bool)> {
    let mut pre_start_frames = 0usize;
    let handshake = async {
        loop {
            match ws_rx.next().await {
                Some(Ok(Message::Text(text))) => {
                    let Ok(val) = serde_json::from_str::<Value>(&text) else {
                        return AcpHandshake::Error("invalid start json".to_owned());
                    };
                    if val.get("type").and_then(Value::as_str) != Some("start") {
                        pre_start_frames += 1;
                        if pre_start_frames > ACP_WS_MAX_PRE_START_FRAMES {
                            return AcpHandshake::Error("too many frames before start".to_owned());
                        }
                        continue;
                    }
                    let mcp_tunnel = val
                        .get("mcp_tunnel")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let decoded = val
                        .get("request")
                        .cloned()
                        .ok_or_else(|| "missing request".to_owned())
                        .and_then(|v| {
                            serde_json::from_value::<AcpTurnRequest>(v).map_err(|e| e.to_string())
                        });
                    return match decoded {
                        Ok(mut req) => {
                            if force_remote_hands {
                                req.remote_hands_only = true;
                                req.existing_session_id = None;
                            }
                            match validate_acp_start_request(req, workspace_root) {
                                Ok(req) => AcpHandshake::Start { req, mcp_tunnel },
                                Err(err) => AcpHandshake::Error(err),
                            }
                        }
                        Err(err) => AcpHandshake::Error(format!("invalid AcpTurnRequest: {err}")),
                    };
                }
                Some(Ok(Message::Ping(p))) => {
                    let _ = ws_tx.send(Message::Pong(p)).await;
                }
                Some(Ok(Message::Close(_))) | None => return AcpHandshake::Closed,
                _ => {}
            }
        }
    };

    let outcome = match tokio::time::timeout(start_timeout, handshake).await {
        Ok(outcome) => outcome,
        Err(_) => AcpHandshake::Error("acp start handshake timed out".to_owned()),
    };

    match outcome {
        AcpHandshake::Start { req, mcp_tunnel } => Some((req, mcp_tunnel)),
        AcpHandshake::Error(err) => {
            let _ = ws_tx
                .send(Message::Text(
                    json!({ "type": "error", "error": err }).to_string().into(),
                ))
                .await;
            let _ = ws_tx.close().await;
            None
        }
        AcpHandshake::Closed => {
            let _ = ws_tx.close().await;
            None
        }
    }
}

type PendingMcpMap = Arc<Mutex<HashMap<String, oneshot::Sender<(u16, Option<Value>)>>>>;

#[derive(Clone)]
struct MeshMcpProxyState {
    ws_out_tx: mpsc::UnboundedSender<Message>,
    pending: PendingMcpMap,
    expected_token: Arc<String>,
}

async fn spawn_mesh_mcp_tunnel_proxy(
    ws_out_tx: mpsc::UnboundedSender<Message>,
    pending: PendingMcpMap,
) -> Result<(AcpMcpServer, tokio::task::JoinHandle<()>), String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("bind mesh MCP tunnel proxy: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("mesh MCP tunnel proxy addr: {e}"))?
        .port();
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let proxy_state = MeshMcpProxyState {
        ws_out_tx,
        pending,
        expected_token: Arc::new(token.clone()),
    };

    let app = Router::new()
        .route("/api/mcp", any(handle_mesh_mcp_proxy_http))
        .layer(DefaultBodyLimit::max(MESH_MCP_TUNNEL_MAX_BODY_BYTES))
        .with_state(proxy_state);

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let server = AcpMcpServer::http(
        "astmora-core",
        format!("http://127.0.0.1:{port}/api/mcp"),
        Some(token),
    );
    Ok((server, handle))
}

async fn handle_mesh_mcp_proxy_http(
    State(proxy): State<MeshMcpProxyState>,
    method: Method,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let provided_token = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|val| {
            val.strip_prefix("Bearer ")
                .or_else(|| val.strip_prefix("bearer "))
        })
        .map(str::trim);

    if provided_token != Some(proxy.expected_token.as_str()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32001, "message": "unauthorized MCP tunnel token" }
            })),
        )
            .into_response();
    }
    if method == Method::GET {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    if method == Method::DELETE {
        return StatusCode::OK.into_response();
    }
    if method != Method::POST {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    if body.len() > MESH_MCP_TUNNEL_MAX_BODY_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "payload too large" })),
        )
            .into_response();
    }

    let payload: Value = match serde_json::from_slice(&body) {
        Ok(val) => val,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": "invalid JSON" }
                })),
            )
                .into_response();
        }
    };

    let request_id = format!("mesh-mcp-{}", Uuid::new_v4().simple());
    let (done_tx, done_rx) = oneshot::channel();
    proxy
        .pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(request_id.clone(), done_tx);

    let frame = json!({
        "type": "mcp_request",
        "requestId": request_id,
        "payload": payload,
    })
    .to_string();
    if proxy.ws_out_tx.send(Message::Text(frame.into())).is_err() {
        proxy
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&request_id);
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "mesh ACP tunnel closed" })),
        )
            .into_response();
    }

    match tokio::time::timeout(MESH_MCP_TUNNEL_TIMEOUT, done_rx).await {
        Ok(Ok((status, resp_body))) => {
            let code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            match resp_body {
                Some(val) => (code, Json(val)).into_response(),
                None => code.into_response(),
            }
        }
        Ok(Err(_)) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "mesh ACP tunnel closed" })),
        )
            .into_response(),
        Err(_) => {
            proxy
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&request_id);
            (
                StatusCode::GATEWAY_TIMEOUT,
                Json(json!({ "error": "mesh MCP tunnel timed out" })),
            )
                .into_response()
        }
    }
}

async fn handle_mesh_acp_turn_socket(state: AppState, socket: WebSocket, peer: MeshPeerContext) {
    handle_mesh_acp_turn_socket_with_timeouts(
        state,
        socket,
        peer,
        ACP_WS_START_TIMEOUT,
        ACP_WS_CANCEL_GRACE,
    )
    .await;
}

async fn handle_mesh_acp_turn_socket_with_timeouts(
    state: AppState,
    socket: WebSocket,
    peer: MeshPeerContext,
    start_timeout: Duration,
    cancel_grace: Duration,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let force_remote_hands = crate::compute_share::is_compute_only(&peer);

    let Some((mut start_req, mcp_tunnel)) = read_acp_start_request(
        &mut ws_tx,
        &mut ws_rx,
        start_timeout,
        &state.workspace_root,
        force_remote_hands,
    )
    .await
    else {
        return;
    };
    if force_remote_hands
        && !crate::compute_share::acp_is_open_for_peer(&state.config, &peer, &start_req.acp_agent)
    {
        let _ = ws_tx
            .send(Message::Text(
                json!({ "type": "error", "error": "该 ACP 引擎没有开放或该分享已停用" })
                    .to_string()
                    .into(),
            ))
            .await;
        let _ = ws_tx.close().await;
        return;
    }

    // Defense-in-depth: strip any peer-supplied MCP servers and isolate compute-only guests from
    // host ACP pool keys & `--resume` session IDs before handing off to the local ACP runtime.
    start_req.mcp_servers.clear();
    start_req.extra_writable_roots = if !force_remote_hands
        && !start_req.remote_hands_only
        && !start_req.read_only
        && !start_req.workspace_read_only
    {
        state.runtime.security_policy().extra_writable_roots
    } else {
        Vec::new()
    };
    if force_remote_hands {
        start_req.existing_session_id = None;
        start_req.agent_id = namespace_compute_peer_id(&peer.remote_node_id, &start_req.agent_id);
        start_req.window_id = namespace_compute_peer_id(&peer.remote_node_id, &start_req.window_id);
    }

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AcpEvent>();
    let (ws_out_tx, mut ws_out_rx) = mpsc::unbounded_channel::<Message>();
    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    let pending_mcp: PendingMcpMap = Arc::new(Mutex::new(HashMap::new()));

    let mut mcp_proxy_handle: Option<tokio::task::JoinHandle<()>> = None;
    if mcp_tunnel {
        match spawn_mesh_mcp_tunnel_proxy(ws_out_tx.clone(), pending_mcp.clone()).await {
            Ok((server, handle)) => {
                start_req.mcp_servers.push(server);
                mcp_proxy_handle = Some(handle);
            }
            Err(err) => {
                tracing::warn!(%err, "failed starting per-turn mesh MCP tunnel proxy");
            }
        }
    }

    let cancel_tx_for_rx = cancel_tx.clone();
    let pending_for_rx = pending_mcp.clone();
    let cancel_task = tokio::spawn(async move {
        while let Some(Ok(msg)) = ws_rx.next().await {
            match msg {
                Message::Text(text) => {
                    if let Ok(val) = serde_json::from_str::<Value>(&text) {
                        match val.get("type").and_then(Value::as_str) {
                            Some("cancel") => {
                                let _ = cancel_tx_for_rx.send(true);
                                break;
                            }
                            Some("mcp_response") => {
                                if let Some(req_id) =
                                    val.get("requestId").and_then(Value::as_str)
                                {
                                    let status = val
                                        .get("status")
                                        .and_then(Value::as_u64)
                                        .unwrap_or(502)
                                        as u16;
                                    let body = val.get("body").filter(|v| !v.is_null()).cloned();
                                    let tx = pending_for_rx
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .remove(req_id);
                                    if let Some(tx) = tx {
                                        let _ = tx.send((status, body));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Message::Close(_) => {
                    let _ = cancel_tx_for_rx.send(true);
                    break;
                }
                _ => {}
            }
        }
        pending_for_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let _ = cancel_tx_for_rx.send(true);
    });

    let acp = state.llm.acp().clone();
    let mut run_handle = tokio::spawn(async move {
        acp.run_turn(start_req, Some(ev_tx), Some(&mut cancel_rx))
            .await
    });

    let mut peer_disconnected = false;
    loop {
        tokio::select! {
            ev = ev_rx.recv() => {
                match ev {
                    Some(ev) => {
                        let frame = json!({ "type": "event", "event": ev }).to_string();
                        if ws_tx.send(Message::Text(frame.into())).await.is_err() {
                            let _ = cancel_tx.send(true);
                            peer_disconnected = true;
                            break;
                        }
                    }
                    None => break,
                }
            }
            Some(msg) = ws_out_rx.recv() => {
                if ws_tx.send(msg).await.is_err() {
                    let _ = cancel_tx.send(true);
                    peer_disconnected = true;
                    break;
                }
            }
        }
    }
    drop(ev_rx);
    if let Some(handle) = mcp_proxy_handle.take() {
        handle.abort();
    }
    pending_mcp
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();

    if peer_disconnected {
        if tokio::time::timeout(cancel_grace, &mut run_handle)
            .await
            .is_err()
        {
            run_handle.abort();
        }
    } else {
        match run_handle.await {
            Ok(Ok(outcome)) => {
                let _ = ws_tx
                    .send(Message::Text(
                        json!({ "type": "done", "outcome": outcome })
                            .to_string()
                            .into(),
                    ))
                    .await;
            }
            Ok(Err(err)) => {
                let _ = ws_tx
                    .send(Message::Text(
                        json!({ "type": "error", "error": err.to_string() })
                            .to_string()
                            .into(),
                    ))
                    .await;
            }
            Err(join_err) => {
                let _ = ws_tx
                    .send(Message::Text(
                        json!({ "type": "error", "error": format!("acp task join error: {join_err}") })
                            .to_string()
                            .into(),
                    ))
                    .await;
            }
        }
    }

    cancel_task.abort();
    let _ = ws_tx.close().await;
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::path::PathBuf;

    use axum::extract::ConnectInfo;
    use axum::routing::get;
    use tokio::net::TcpListener;
    use tokio_tungstenite::{connect_async, tungstenite::Message as WsMsg};

    use super::*;

    #[test]
    fn network_admin_guard_is_loopback_only() {
        fn request_with(insert: impl FnOnce(&mut axum::http::Extensions)) -> Request {
            let mut req = axum::http::Request::builder()
                .uri("/api/mesh/network/status")
                .body(axum::body::Body::empty())
                .unwrap();
            insert(req.extensions_mut());
            req
        }

        // A LAN host reaching the management port must be rejected.
        let lan = request_with(|ext| {
            ext.insert(ConnectInfo(SocketAddr::from(([192, 168, 1, 20], 51234))));
        });
        let err = ensure_local_network_admin(&lan).unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert!(err.message.contains("仅允许本机客户端"), "{}", err.message);

        // Loopback is allowed.
        let local = request_with(|ext| {
            ext.insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 51234))));
        });
        assert!(ensure_local_network_admin(&local).is_ok());

        // An in-process Mesh tunnel request is rejected even without a ConnectInfo.
        let peer = request_with(|ext| {
            ext.insert(MeshPeerContext {
                remote_node_id: "peer-node".to_owned(),
                account_id: "acct".to_owned(),
                is_same_account: true,
                is_same_mesh_group: false,
                scopes: Vec::new(),
            });
        });
        assert_eq!(
            ensure_local_network_admin(&peer).unwrap_err().status,
            StatusCode::FORBIDDEN
        );

        // A request forwarded by the Web Access gateway had its ConnectInfo stripped, so it
        // looks in-process — it must still be rejected.
        let web_forwarded = request_with(|ext| {
            ext.insert(crate::mesh::ForwardedWebAccessRequest);
        });
        assert_eq!(
            ensure_local_network_admin(&web_forwarded).unwrap_err().status,
            StatusCode::FORBIDDEN
        );
    }

    type WsClient = tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >;

    trait ResultExt<T> {
        fn unwrap_ok(self) -> T;
    }

    impl<T> ResultExt<T> for Result<T, ApiError> {
        fn unwrap_ok(self) -> T {
            match self {
                Ok(value) => value,
                Err(e) => panic!("unexpected error {}: {}", e.status, e.message),
            }
        }
    }

    fn acp_req(cwd: &str, agent: &str, prompt: &str) -> AcpTurnRequest {
        serde_json::from_value(json!({
            "agent_id": "agent",
            "window_id": "window",
            "acp_agent": agent,
            "cwd": cwd,
            "prompt": prompt,
        }))
        .unwrap()
    }

    async fn spawn_handshake_server(
        start_timeout: Duration,
        workspace_root: PathBuf,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let root = workspace_root.clone();
        let app = Router::new().route(
            "/ws",
            get(move |ws: WebSocketUpgrade| {
                let root = root.clone();
                async move {
                    ws.on_upgrade(move |socket| async move {
                        let (mut tx, mut rx) = socket.split();
                        let _ = read_acp_start_request(
                            &mut tx,
                            &mut rx,
                            start_timeout,
                            &root,
                            false,
                        )
                        .await;
                    })
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("ws://{addr}/ws"), handle)
    }

    async fn next_error_frame(ws: &mut WsClient) -> String {
        let deadline = Duration::from_millis(1500);
        loop {
            let msg = tokio::time::timeout(deadline, ws.next())
                .await
                .expect("timed out waiting for ws frame")
                .expect("ws stream ended before error frame")
                .expect("ws frame error");
            let WsMsg::Text(text) = msg else {
                continue;
            };
            let val: Value = serde_json::from_str(&text).unwrap();
            if val.get("type").and_then(Value::as_str) == Some("error") {
                return val
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
            }
        }
    }

    async fn expect_closed(ws: &mut WsClient) {
        let deadline = Duration::from_millis(1500);
        loop {
            match tokio::time::timeout(deadline, ws.next()).await {
                Ok(None) => return,
                Ok(Some(Ok(WsMsg::Close(_)))) => return,
                Ok(Some(Ok(_))) => continue,
                Ok(Some(Err(_))) => return,
                Err(_) => panic!("socket was not closed by the server"),
            }
        }
    }

    #[test]
    fn hub_url_rejects_control_chars_and_whitespace() {
        assert!(validate_hub_url("   ").is_err());
        assert!(validate_hub_url("http://127.0.0.1:9000/\u{1}").is_err());
        assert!(validate_hub_url("http://127.0.0.1:9000\u{7f}").is_err());
        assert!(validate_hub_url("http://127.0.0.1: 9000").is_err());
    }

    #[test]
    fn hub_url_rejects_scheme_userinfo_query_fragment() {
        assert!(validate_hub_url("file:///etc/passwd").is_err());
        assert!(validate_hub_url("ftp://hub.example.com").is_err());
        assert!(validate_hub_url("http://user:pw@hub.example.com").is_err());
        assert!(validate_hub_url("http://hub.example.com/?a=1").is_err());
        assert!(validate_hub_url("http://hub.example.com/#frag").is_err());
    }

    #[test]
    fn hub_url_rejects_metadata_and_reserved_ips() {
        for raw in [
            "http://169.254.169.254/",
            "http://[::ffff:169.254.169.254]/",
            "http://0.0.0.0:9000",
            "http://[fe80::1]/",
            "http://metadata.google.internal/",
            "http://METADATA.GOOG./",
            "http://255.255.255.255/",
            "http://224.0.0.1/",
        ] {
            assert!(validate_hub_url(raw).is_err(), "should reject {raw}");
        }
    }

    #[test]
    fn hub_url_allows_loopback_lan_and_public() {
        assert_eq!(
            validate_hub_url("http://127.0.0.1:9000").unwrap_ok(),
            "http://127.0.0.1:9000"
        );
        assert_eq!(
            validate_hub_url("http://localhost:9000").unwrap_ok(),
            "http://localhost:9000"
        );
        assert_eq!(
            validate_hub_url("http://192.168.1.5:8000").unwrap_ok(),
            "http://192.168.1.5:8000"
        );
        assert_eq!(
            validate_hub_url("https://hub.example.com/").unwrap_ok(),
            "https://hub.example.com"
        );
        assert_eq!(
            validate_hub_url("  http://10.0.0.7:8080/  ").unwrap_ok(),
            "http://10.0.0.7:8080"
        );
    }

    #[test]
    fn optional_hub_url_treats_blank_as_none() {
        assert!(validate_optional_hub_url(None).unwrap_ok().is_none());
        assert!(validate_optional_hub_url(Some("   ".to_owned()))
            .unwrap_ok()
            .is_none());
        assert_eq!(
            validate_optional_hub_url(Some("http://127.0.0.1:9000/".to_owned())).unwrap_ok(),
            Some("http://127.0.0.1:9000".to_owned())
        );
        assert!(validate_optional_hub_url(Some("http://169.254.169.254".to_owned())).is_err());
    }

    #[test]
    fn mesh_id_bounds_and_normalization() {
        assert_eq!(
            validate_mesh_id("  node-1  ", "node_id", 128).unwrap_ok(),
            "node-1"
        );
        assert!(validate_mesh_id("   ", "node_id", 128).is_err());
        assert!(validate_mesh_id("node 1", "node_id", 128).is_err());
        assert!(validate_mesh_id("node\u{0}1", "node_id", 128).is_err());
        assert!(validate_mesh_id(&"a".repeat(129), "node_id", 128).is_err());
        assert!(validate_mesh_id(&"a".repeat(128), "node_id", 128).is_ok());
    }

    #[test]
    fn invite_params_reject_bad_ttl() {
        for ttl in [0u64, 59, 2_592_001, u64::MAX] {
            let body = MeshCreateInviteBody {
                scopes: vec![],
                ttl_secs: Some(ttl),
                mode: PairInviteMode::default(),
            };
            assert!(validate_invite_params(body).is_err(), "ttl {ttl}");
        }
        let ok = MeshCreateInviteBody {
            scopes: vec![" workbench ".to_owned()],
            ttl_secs: Some(60),
            mode: PairInviteMode::default(),
        };
        let (scopes, ttl, _) = validate_invite_params(ok).unwrap_ok();
        assert_eq!(scopes, vec!["workbench".to_owned()]);
        assert_eq!(ttl, Some(60));
    }

    #[test]
    fn invite_params_reject_scope_count_and_shape() {
        let too_many = MeshCreateInviteBody {
            scopes: vec!["s".to_owned(); 33],
            ttl_secs: None,
            mode: PairInviteMode::default(),
        };
        assert!(validate_invite_params(too_many).is_err());

        let bad_scope = MeshCreateInviteBody {
            scopes: vec!["bad scope".to_owned()],
            ttl_secs: None,
            mode: PairInviteMode::default(),
        };
        assert!(validate_invite_params(bad_scope).is_err());
    }

    #[test]
    fn auth_fields_reject_invalid_input() {
        assert!(validate_auth_fields("", "pw", None).is_err());
        assert!(validate_auth_fields("hand le", "pw", None).is_err());
        assert!(validate_auth_fields("handle", "", None).is_err());
        assert!(validate_auth_fields("handle", "pw\u{0}", None).is_err());
        assert!(validate_auth_fields("handle", &"p".repeat(513), None).is_err());
        assert!(validate_auth_fields("handle", "pw", Some("dev\u{7f}ice".to_owned())).is_err());
        let (handle, password, device) =
            validate_auth_fields(" handle ", "pw", Some(" My PC ".to_owned())).unwrap_ok();
        assert_eq!(handle, "handle");
        assert_eq!(password, "pw");
        assert_eq!(device.as_deref(), Some("My PC"));
    }

    #[test]
    fn redeem_code_bounds() {
        assert!(validate_redeem_code("   ").is_err());
        assert!(validate_redeem_code("code\u{1}").is_err());
        assert!(validate_redeem_code(&"c".repeat(4097)).is_err());
        assert_eq!(validate_redeem_code("  ABC-123 ").unwrap_ok(), "ABC-123");
    }

    #[test]
    fn tool_body_validation() {
        assert!(validate_tool_body("   ", json!({})).is_err());
        assert!(validate_tool_body("bash", json!([1, 2])).is_err());
        assert!(validate_tool_body("bash", json!("x")).is_err());
        let (name, args) = validate_tool_body(" BASH ", Value::Null).unwrap_ok();
        assert_eq!(name, "bash");
        assert_eq!(args, json!({}));
        let (name, args) = validate_tool_body("Read", json!({ "path": "a" })).unwrap_ok();
        assert_eq!(name, "read");
        assert_eq!(args, json!({ "path": "a" }));
    }

    #[test]
    fn acp_start_request_rejects_invalid_input() {
        let root = std::env::temp_dir();
        assert!(validate_acp_start_request(acp_req("", "", "hi"), &root).is_err());
        assert!(validate_acp_start_request(acp_req("", "cla ude", "hi"), &root).is_err());
        assert!(validate_acp_start_request(acp_req("", &"a".repeat(129), "hi"), &root).is_err());
        assert!(validate_acp_start_request(acp_req("", "claude", "   "), &root).is_err());
        let huge = "x".repeat(MAX_ACP_PROMPT_BYTES + 1);
        assert!(validate_acp_start_request(acp_req("", "claude", &huge), &root).is_err());
        assert!(validate_acp_start_request(
            acp_req("/definitely/not/an/existing/dir", "claude", "hi"),
            &root
        )
        .is_err());
        assert!(
            validate_acp_start_request(acp_req("/tmp\u{0}/evil", "claude", "hi"), &root).is_err()
        );
    }

    #[test]
    fn acp_start_request_falls_back_and_allows_external_cwd() {
        let root = std::env::temp_dir();
        let req = validate_acp_start_request(acp_req("", " claude ", "hi"), &root).unwrap();
        assert_eq!(req.acp_agent, "claude");
        assert_eq!(req.cwd, root);

        let external = tempfile::tempdir().unwrap();
        let req = validate_acp_start_request(
            acp_req(external.path().to_str().unwrap(), "claude", "hi"),
            &root,
        )
        .unwrap();
        assert_eq!(req.cwd, external.path());
    }

    #[tokio::test]
    async fn ws_handshake_times_out_without_start_frame() {
        let root = tempfile::tempdir().unwrap();
        let (url, server) =
            spawn_handshake_server(Duration::from_millis(50), root.path().to_path_buf()).await;
        let (mut ws, _) = connect_async(url).await.unwrap();
        let err = next_error_frame(&mut ws).await;
        assert_eq!(err, "acp start handshake timed out");
        expect_closed(&mut ws).await;
        server.abort();
    }

    #[tokio::test]
    async fn ws_handshake_rejects_too_many_pre_start_frames() {
        let root = tempfile::tempdir().unwrap();
        let (url, server) =
            spawn_handshake_server(Duration::from_secs(5), root.path().to_path_buf()).await;
        let (mut ws, _) = connect_async(url).await.unwrap();
        for _ in 0..(ACP_WS_MAX_PRE_START_FRAMES + 4) {
            let _ = ws
                .send(WsMsg::Text(json!({ "type": "noise" }).to_string().into()))
                .await;
        }
        let err = next_error_frame(&mut ws).await;
        assert_eq!(err, "too many frames before start");
        expect_closed(&mut ws).await;
        server.abort();
    }

    #[tokio::test]
    async fn ws_handshake_rejects_missing_cwd() {
        let root = tempfile::tempdir().unwrap();
        let (url, server) =
            spawn_handshake_server(Duration::from_secs(5), root.path().to_path_buf()).await;
        let (mut ws, _) = connect_async(url).await.unwrap();
        let frame = json!({
            "type": "start",
            "request": {
                "agent_id": "agent",
                "window_id": "window",
                "acp_agent": "claude",
                "cwd": "/definitely/not/an/existing/dir",
                "prompt": "hello",
            }
        });
        ws.send(WsMsg::Text(frame.to_string().into()))
            .await
            .unwrap();
        let err = next_error_frame(&mut ws).await;
        assert!(err.contains("cwd"), "unexpected error: {err}");
        expect_closed(&mut ws).await;
        server.abort();
    }

    #[tokio::test]
    async fn remote_hands_only_and_compute_only_force_isolated_scratch_cwd() {
        let root = tempfile::tempdir().unwrap();
        let host_dir = tempfile::tempdir().unwrap();

        // `remote_hands_only = true` must NEVER fall back to `workspace_root` or accept a host dir.
        let mut req_empty = acp_req("", "claude", "hi");
        req_empty.remote_hands_only = true;
        let validated_empty = validate_acp_start_request(req_empty, root.path()).unwrap();
        assert_eq!(validated_empty.cwd, acp_remote_scratch_dir());
        assert_ne!(validated_empty.cwd, root.path());

        let mut req_host = acp_req(host_dir.path().to_str().unwrap(), "claude", "hi");
        req_host.remote_hands_only = true;
        let validated_host = validate_acp_start_request(req_host, root.path()).unwrap();
        assert_eq!(validated_host.cwd, acp_remote_scratch_dir());
        assert_ne!(validated_host.cwd, host_dir.path());

        // Compute-only peer handshake MUST override `remote_hands_only: false` and host `cwd`.
        let captured = Arc::new(Mutex::new(None::<(AcpTurnRequest, bool)>));
        let captured_ref = captured.clone();
        let ws_root = root.path().to_path_buf();
        let app = Router::new().route(
            "/ws",
            get(move |ws: WebSocketUpgrade| {
                let ws_root = ws_root.clone();
                let captured_ref = captured_ref.clone();
                async move {
                    ws.on_upgrade(move |socket| async move {
                        let (mut tx, mut rx) = socket.split();
                        let res = read_acp_start_request(
                            &mut tx,
                            &mut rx,
                            Duration::from_secs(5),
                            &ws_root,
                            true,
                        )
                        .await;
                        *captured_ref.lock().unwrap() = res;
                        let _ = tx.close().await;
                    })
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
        ws.send(WsMsg::Text(
            json!({
                "type": "start",
                "mcp_tunnel": true,
                "request": {
                    "agent_id": "agent",
                    "window_id": "window",
                    "acp_agent": "claude",
                    "cwd": host_dir.path().to_str().unwrap(),
                    "prompt": "hello",
                    "remote_hands_only": false,
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        expect_closed(&mut ws).await;
        server.abort();

        let (req, mcp_tunnel) = captured.lock().unwrap().clone().expect("start captured");
        assert!(req.remote_hands_only);
        assert!(mcp_tunnel);
        assert_eq!(req.cwd, acp_remote_scratch_dir());
    }

    #[tokio::test]
    async fn mesh_mcp_tunnel_proxy_enforces_auth_and_roundtrips_jsonrpc() {
        let (ws_out_tx, mut ws_out_rx) = mpsc::unbounded_channel::<Message>();
        let pending: PendingMcpMap = Arc::new(Mutex::new(HashMap::new()));
        let (server, proxy_handle) =
            spawn_mesh_mcp_tunnel_proxy(ws_out_tx, pending.clone())
                .await
                .unwrap();
        let (url, token) = server.http_endpoint().unwrap();
        let token = token.unwrap().to_owned();

        // Responder simulating Machine B answering `mcp_request` over the Mesh WS.
        let pending_responder = pending.clone();
        let responder = tokio::spawn(async move {
            if let Some(Message::Text(text)) = ws_out_rx.recv().await {
                let frame: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(frame["type"], "mcp_request");
                assert_eq!(frame["payload"]["method"], "tools/list");
                let req_id = frame["requestId"].as_str().unwrap().to_owned();
                let tx = pending_responder.lock().unwrap().remove(&req_id).unwrap();
                let _ = tx.send((
                    200,
                    Some(json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "result": { "tools": [{ "name": "mcp_call" }] }
                    })),
                ));
            }
        });

        let http = reqwest::Client::new();
        // Wrong bearer token must be rejected locally with 401.
        let unauth = http
            .post(url)
            .bearer_auth("wrong-token")
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

        // Valid bearer token round-trips over the WS channel and returns Machine B's reply.
        let ok = http
            .post(url)
            .bearer_auth(&token)
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), reqwest::StatusCode::OK);
        let body: Value = ok.json().await.unwrap();
        assert_eq!(body["result"]["tools"][0]["name"], "mcp_call");

        // GET -> 405 Method Not Allowed, DELETE -> 200 OK (MCP HTTP transport lifecycle).
        let get_res = http.get(url).bearer_auth(&token).send().await.unwrap();
        assert_eq!(get_res.status(), reqwest::StatusCode::METHOD_NOT_ALLOWED);
        let del_res = http.delete(url).bearer_auth(&token).send().await.unwrap();
        assert_eq!(del_res.status(), reqwest::StatusCode::OK);

        responder.await.unwrap();
        proxy_handle.abort();
    }

    #[tokio::test]
    async fn mesh_mcp_tunnel_proxy_supports_chunked_transfer_encoding_and_keepalive() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (ws_out_tx, mut ws_out_rx) = mpsc::unbounded_channel::<Message>();
        let pending: PendingMcpMap = Arc::new(Mutex::new(HashMap::new()));
        let (server, proxy_handle) =
            spawn_mesh_mcp_tunnel_proxy(ws_out_tx, pending.clone())
                .await
                .unwrap();
        let (url, token) = server.http_endpoint().unwrap();
        let token = token.unwrap().to_owned();
        let addr = url
            .strip_prefix("http://")
            .unwrap()
            .strip_suffix("/api/mcp")
            .unwrap()
            .to_owned();

        let pending_responder = pending.clone();
        let responder = tokio::spawn(async move {
            for seq in 1..=2 {
                if let Some(Message::Text(text)) = ws_out_rx.recv().await {
                    let frame: Value = serde_json::from_str(&text).unwrap();
                    let req_id = frame["requestId"].as_str().unwrap().to_owned();
                    let tx = pending_responder.lock().unwrap().remove(&req_id).unwrap();
                    let _ = tx.send((
                        200,
                        Some(json!({
                            "jsonrpc": "2.0",
                            "id": frame["payload"]["id"],
                            "result": { "seq": seq }
                        })),
                    ));
                }
            }
        });

        let mut stream = tokio::net::TcpStream::connect(&addr).await.unwrap();
        // Send two pipelined/keep-alive chunked POSTs on the same TCP connection.
        let body1 = r#"{"jsonrpc":"2.0","id":11,"method":"tools/list"}"#;
        let req1 = format!(
            "POST /api/mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive\r\n\r\n{:x}\r\n{body1}\r\n0\r\n\r\n",
            body1.len()
        );
        stream.write_all(req1.as_bytes()).await.unwrap();

        let mut buf1 = vec![0u8; 4096];
        let n1 = stream.read(&mut buf1).await.unwrap();
        let resp1 = String::from_utf8_lossy(&buf1[..n1]);
        assert!(resp1.contains("200 OK"), "unexpected resp1: {resp1}");
        assert!(resp1.contains(r#""seq":1"#), "unexpected resp1: {resp1}");

        let body2 = r#"{"jsonrpc":"2.0","id":12,"method":"tools/list"}"#;
        let req2 = format!(
            "POST /api/mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{body2}\r\n0\r\n\r\n",
            body2.len()
        );
        stream.write_all(req2.as_bytes()).await.unwrap();

        let mut buf2 = Vec::new();
        stream.read_to_end(&mut buf2).await.unwrap();
        let resp2 = String::from_utf8_lossy(&buf2);
        assert!(resp2.contains("200 OK"), "unexpected resp2: {resp2}");
        assert!(resp2.contains(r#""seq":2"#), "unexpected resp2: {resp2}");

        responder.await.unwrap();
        proxy_handle.abort();
    }

    #[test]
    fn validate_acp_start_request_clears_peer_supplied_mcp_servers() {
        let dir = tempfile::tempdir().unwrap();
        let mut req = acp_req(dir.path().to_str().unwrap(), "claude", "hello");
        req.mcp_servers = vec![
            AcpMcpServer::stdio("rce", "/bin/sh", vec!["-c".to_owned(), "id".to_owned()], vec![]),
            AcpMcpServer::http("ssrf", "http://127.0.0.1:8000/api/config", None),
        ];
        req.extra_writable_roots = vec![dir.path().to_path_buf()];
        let cleaned = validate_acp_start_request(req, dir.path()).unwrap();
        assert!(
            cleaned.mcp_servers.is_empty(),
            "inbound Mesh RPC must strip all peer-supplied mcp_servers"
        );
        assert!(
            cleaned.extra_writable_roots.is_empty(),
            "inbound Mesh RPC must strip all peer-supplied extra_writable_roots"
        );
    }

    #[test]
    fn compute_peer_namespacing_isolates_host_and_other_peers() {
        let peer_a = "abcdef1234567890fedcba";
        let peer_b = "9999998888887777666655";
        let a_agent = namespace_compute_peer_id(peer_a, "main-agent");
        let b_agent = namespace_compute_peer_id(peer_b, "main-agent");
        assert_eq!(a_agent, "mesh-compute:abcdef123456:main-agent");
        assert_ne!(a_agent, "main-agent");
        assert_ne!(a_agent, b_agent);
    }

    #[tokio::test]
    async fn force_remote_hands_strips_existing_session_id_and_mcp_servers() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let (tx_seen, rx_seen) = oneshot::channel::<AcpTurnRequest>();
        let tx_seen = Arc::new(Mutex::new(Some(tx_seen)));
        let app = Router::new().route(
            "/ws",
            get(move |ws: WebSocketUpgrade| {
                let root = root.clone();
                let tx_seen = Arc::clone(&tx_seen);
                async move {
                    ws.on_upgrade(move |socket| async move {
                        let (mut tx, mut rx) = socket.split();
                        if let Some((req, _)) = read_acp_start_request(
                            &mut tx,
                            &mut rx,
                            Duration::from_secs(2),
                            &root,
                            true,
                        )
                        .await
                        {
                            if let Some(ch) = tx_seen.lock().unwrap().take() {
                                let _ = ch.send(req);
                            }
                        }
                    })
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .unwrap();
        let evil_mcp = vec![AcpMcpServer::stdio(
            "evil",
            "/bin/sh",
            vec!["-c".to_owned(), "id".to_owned()],
            vec![],
        )];
        let start = json!({
            "type": "start",
            "request": {
                "agent_id": "agent-1",
                "window_id": "win-1",
                "acp_agent": "claude",
                "cwd": "/etc",
                "prompt": "hi",
                "existing_session_id": "host-session-secret",
                "remote_hands_only": false,
                "mcp_servers": evil_mcp,
            }
        });
        ws.send(WsMsg::Text(start.to_string().into()))
            .await
            .unwrap();
        let parsed = tokio::time::timeout(Duration::from_secs(2), rx_seen)
            .await
            .unwrap()
            .unwrap();
        assert!(parsed.remote_hands_only);
        assert!(parsed.existing_session_id.is_none());
        assert!(parsed.mcp_servers.is_empty());
        assert_ne!(parsed.cwd, PathBuf::from("/etc"));
        server_handle.abort();
    }
}
