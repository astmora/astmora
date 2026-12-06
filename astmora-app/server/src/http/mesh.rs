use astmora_mesh::PairInviteMode;
use std::{net::IpAddr, time::Duration};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Extension, Path, Query, Request, State,
    },
    http::StatusCode,
    response::Response,
    Json,
};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};

use crate::{
    llm::{AcpEvent, AcpTurnRequest},
    mesh::{is_authorized_mesh_rpc_peer, is_true_local_request, MeshManager},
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

const HUB_URL_METADATA_HOSTS: [&str; 2] = ["metadata.google.internal", "metadata.goog"];

#[derive(Debug, Deserialize)]
pub struct MeshAuthBody {
    #[serde(default)]
    pub hub_url: Option<String>,
    pub handle: String,
    pub password: String,
    #[serde(default)]
    pub device_name: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct MeshConnectBody {
    #[serde(default)]
    pub hub_url: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub access_key: Option<String>,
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

// ============================================================================
// Input validation helpers (SSRF / parameter bounds)
// ============================================================================

fn bad_request(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}

fn is_reserved_hub_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_unspecified() || v4.is_link_local() || v4.is_broadcast() || v4.is_multicast()
        }
        IpAddr::V6(v6) => {
            if v6.is_unspecified() || v6.is_multicast() {
                return true;
            }
            if v6.segments()[0] & 0xffc0 == 0xfe80 {
                return true;
            }
            match v6.to_ipv4_mapped() {
                Some(v4) => is_reserved_hub_ip(IpAddr::V4(v4)),
                None => false,
            }
        }
    }
}

/// Validate an Astmora Hub base URL. Loopback and private LAN hosts stay allowed so local /
/// intranet Hubs keep working; cloud metadata endpoints and unspecified/link-local targets are
/// rejected to prevent SSRF against host-internal services.
pub fn validate_hub_url(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(bad_request("hub_url 不能为空"));
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || (c as u32) < 0x20 || c == '\u{7f}')
    {
        return Err(bad_request("hub_url 含有控制字符或空白"));
    }
    let url = reqwest::Url::parse(trimmed)
        .map_err(|e| bad_request(format!("hub_url 无法解析: {e}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(bad_request("hub_url 仅支持 http/https 协议"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(bad_request("hub_url 不允许内嵌用户名或密码"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(bad_request("hub_url 不允许携带 query 或 fragment"));
    }
    let host = url
        .host_str()
        .ok_or_else(|| bad_request("hub_url 缺少主机名"))?;
    let lowered = host.trim_end_matches('.').to_ascii_lowercase();
    if HUB_URL_METADATA_HOSTS.contains(&lowered.as_str()) {
        return Err(bad_request("hub_url 不允许指向云元数据服务"));
    }
    let host_for_ip = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host_for_ip.parse::<IpAddr>() {
        if is_reserved_hub_ip(ip) {
            return Err(bad_request("hub_url 不允许指向保留地址"));
        }
    }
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
        return Err(bad_request(format!("{field} 长度不能超过 {max_len} 个字符")));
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

pub async fn get_mesh_status(Extension(mesh): Extension<MeshManager>) -> Json<Value> {
    let view = mesh.status_view().await;
    Json(serde_json::to_value(view).unwrap_or_else(|_| json!({})))
}

pub async fn hub_connect(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端免账号接入 Astmora Hub",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: MeshConnectBody = if bytes.is_empty() {
        MeshConnectBody::default()
    } else {
        serde_json::from_slice(&bytes)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?
    };
    let view = mesh
        .connect_anonymous(
            validate_optional_hub_url(body.hub_url)?,
            validate_optional_device_name(body.device_name)?,
            body.access_key,
        )
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(serde_json::to_value(view).unwrap_or_else(|_| json!({}))))
}

pub async fn hub_register(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端绑定 Astmora Hub 账号",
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
        .hub_auth(true, hub_url, handle, password, device_name)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(serde_json::to_value(view).unwrap_or_else(|_| json!({}))))
}

pub async fn hub_login(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端登录 Astmora Hub 账号",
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
    Ok(Json(serde_json::to_value(view).unwrap_or_else(|_| json!({}))))
}

pub async fn hub_logout(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端退出 Astmora Hub 登录",
        ));
    }
    let view = mesh
        .hub_logout()
        .await
        .map_err(|msg| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, msg))?;
    Ok(Json(serde_json::to_value(view).unwrap_or_else(|_| json!({}))))
}

pub async fn list_mesh_nodes(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端查看或拉起 Mesh 节点列表",
        ));
    }
    let nodes = mesh
        .list_nodes()
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(json!({ "nodes": nodes })))
}

pub async fn ping_mesh_node(
    Extension(mesh): Extension<MeshManager>,
    Path(node_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端发起 Mesh Ping 探测",
        ));
    }
    let node_id = validate_mesh_id(&node_id, "node_id", 128)?;
    let report = mesh
        .ping_node(&node_id)
        .await
        .map_err(|msg| ApiError::new(StatusCode::BAD_GATEWAY, msg))?;
    Ok(Json(serde_json::to_value(report).unwrap_or_else(|_| json!({}))))
}

pub async fn create_mesh_pair_invite(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端生成 Mesh 跨账号配对码",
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
    Ok(Json(serde_json::to_value(invite).unwrap_or_else(|_| json!({}))))
}

pub async fn redeem_mesh_pair_invite(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端兑换 Mesh 配对码",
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
    Ok(Json(serde_json::to_value(grant).unwrap_or_else(|_| json!({}))))
}

pub async fn list_mesh_grants(
    Extension(mesh): Extension<MeshManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端查看 Mesh 跨账号授权",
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
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端吊销 Mesh 跨账号授权",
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
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端开启 Mesh 回环隧道",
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
    Ok(Json(serde_json::to_value(tunnel).unwrap_or_else(|_| json!({}))))
}

pub async fn close_mesh_tunnel(
    Extension(mesh): Extension<MeshManager>,
    Path(node_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !is_true_local_request(req.extensions()) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机原生客户端关闭 Mesh 回环隧道",
        ));
    }
    let node_id = validate_mesh_id(&node_id, "node_id", 128)?;
    let closed = mesh.close_tunnel(&node_id).await;
    Ok(Json(json!({ "ok": true, "closed": closed, "node_id": node_id })))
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
        "os": std::env::consts::OS,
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

pub async fn rpc_list_acp_agents(
    State(state): State<AppState>,
    Query(query): Query<MeshRpcRefreshQuery>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if is_authorized_mesh_rpc_peer(req.extensions()).is_none() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许已授权的 Astmora Mesh 节点查询远端 ACP 列表",
        ));
    }
    if query.refresh {
        state.llm.acp().refresh_catalog();
    }
    let agents = state.llm.acp().list_agents();
    Ok(Json(json!({ "agents": agents })))
}

pub async fn rpc_probe_acp_agent(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<MeshRpcRefreshQuery>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if is_authorized_mesh_rpc_peer(req.extensions()).is_none() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许已授权的 Astmora Mesh 节点探测远端 ACP",
        ));
    }
    if query.refresh {
        state.llm.acp().clear_probe_cooldown();
    }
    let id = validate_mesh_id(&id, "agent_id", 128)?;
    match state
        .llm
        .acp()
        .probe_agent(&id, &state.workspace_root)
        .await
    {
        Some(info) => Ok(Json(serde_json::to_value(info).unwrap_or_else(|_| json!({})))),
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
    if is_authorized_mesh_rpc_peer(req.extensions()).is_none() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许已授权的 Astmora Mesh 节点关闭远端 ACP 窗口",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    let body: MeshRpcCloseAcpBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))?;
    let agent_id = validate_mesh_id(&body.agent_id, "agent_id", 128)?;
    let window_id = validate_mesh_id(&body.window_id, "window_id", 128)?;
    state
        .llm
        .acp()
        .close_window(&agent_id, &window_id)
        .await;
    Ok(Json(json!({ "ok": true })))
}

pub async fn rpc_acp_turn_ws(
    State(state): State<AppState>,
    ws: WebSocketUpgrade,
    req: Request,
) -> Result<Response, ApiError> {
    if is_authorized_mesh_rpc_peer(req.extensions()).is_none() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许已授权的 Astmora Mesh 节点执行远端 ACP 回合",
        ));
    }
    Ok(ws.on_upgrade(move |socket| handle_mesh_acp_turn_socket(state, socket)))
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
        return Err(format!(
            "prompt 长度不能超过 {MAX_ACP_PROMPT_BYTES} 字节"
        ));
    }

    if req.cwd.as_os_str().is_empty() {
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
    Start(AcpTurnRequest),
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
) -> Option<AcpTurnRequest> {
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
                    let decoded = val
                        .get("request")
                        .cloned()
                        .ok_or_else(|| "missing request".to_owned())
                        .and_then(|v| {
                            serde_json::from_value::<AcpTurnRequest>(v).map_err(|e| e.to_string())
                        });
                    return match decoded {
                        Ok(req) => match validate_acp_start_request(req, workspace_root) {
                            Ok(req) => AcpHandshake::Start(req),
                            Err(err) => AcpHandshake::Error(err),
                        },
                        Err(err) => {
                            AcpHandshake::Error(format!("invalid AcpTurnRequest: {err}"))
                        }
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
        AcpHandshake::Start(req) => Some(req),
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

async fn handle_mesh_acp_turn_socket(state: AppState, socket: WebSocket) {
    handle_mesh_acp_turn_socket_with_timeouts(
        state,
        socket,
        ACP_WS_START_TIMEOUT,
        ACP_WS_CANCEL_GRACE,
    )
    .await;
}

async fn handle_mesh_acp_turn_socket_with_timeouts(
    state: AppState,
    socket: WebSocket,
    start_timeout: Duration,
    cancel_grace: Duration,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();

    let Some(start_req) =
        read_acp_start_request(&mut ws_tx, &mut ws_rx, start_timeout, &state.workspace_root).await
    else {
        return;
    };

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AcpEvent>();
    let (cancel_tx, mut cancel_rx) = watch::channel(false);

    let cancel_tx_for_rx = cancel_tx.clone();
    let cancel_task = tokio::spawn(async move {
        while let Some(Ok(msg)) = ws_rx.next().await {
            match msg {
                Message::Text(text) => {
                    if let Ok(val) = serde_json::from_str::<Value>(&text) {
                        if val.get("type").and_then(Value::as_str) == Some("cancel") {
                            let _ = cancel_tx_for_rx.send(true);
                            break;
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
        let _ = cancel_tx_for_rx.send(true);
    });

    let acp = state.llm.acp().clone();
    let mut run_handle = tokio::spawn(async move {
        acp.run_turn(start_req, Some(ev_tx), Some(&mut cancel_rx))
            .await
    });

    let mut peer_disconnected = false;
    while let Some(ev) = ev_rx.recv().await {
        let frame = json!({ "type": "event", "event": ev }).to_string();
        if ws_tx.send(Message::Text(frame.into())).await.is_err() {
            // The peer is gone: cancel the ACP turn immediately instead of leaving an orphan
            // turn running behind a half-open socket.
            let _ = cancel_tx.send(true);
            peer_disconnected = true;
            break;
        }
    }
    drop(ev_rx);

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
    use std::path::PathBuf;

    use axum::{routing::get, Router};
    use tokio::net::TcpListener;
    use tokio_tungstenite::{connect_async, tungstenite::Message as WsMsg};

    use super::*;

    type WsClient =
        tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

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
                        let _ =
                            read_acp_start_request(&mut tx, &mut rx, start_timeout, &root).await;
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
        assert!(validate_auth_fields(
            "handle",
            "pw",
            Some("dev\u{7f}ice".to_owned())
        )
        .is_err());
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
        assert!(validate_acp_start_request(
            acp_req("/tmp\u{0}/evil", "claude", "hi"),
            &root
        )
        .is_err());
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
        ws.send(WsMsg::Text(frame.to_string().into())).await.unwrap();
        let err = next_error_frame(&mut ws).await;
        assert!(err.contains("cwd"), "unexpected error: {err}");
        expect_closed(&mut ws).await;
        server.abort();
    }
}
