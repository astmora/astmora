use std::{net::SocketAddr, sync::Arc};

use astmora_mesh::PairInviteMode;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::watch;

use crate::engine::{AndroidMeshEngine, EmbeddedServerHandle, ExitNetworkPatch};

type ApiResult = Result<Json<Value>, ApiErr>;

struct ApiErr(StatusCode, String);

impl ApiErr {
    fn bad_request(msg: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, msg.into())
    }
}

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

#[derive(Debug, Default, Deserialize)]
struct ConnectBody {
    #[serde(default)]
    hub_url: Option<String>,
    #[serde(default)]
    device_name: Option<String>,
    #[serde(default)]
    access_key: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AuthBody {
    #[serde(default)]
    hub_url: Option<String>,
    handle: String,
    password: String,
    #[serde(default)]
    device_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct JoinGroupBody {
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    code_or_uri: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RotateInviteBody {
    #[serde(default = "default_true")]
    revoke_existing: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Default, Deserialize)]
struct PairCreateBody {
    #[serde(default)]
    scopes: Vec<String>,
    #[serde(default)]
    ttl_secs: Option<u64>,
    #[serde(default)]
    mode: PairInviteMode,
}

#[derive(Debug, Deserialize)]
struct PairRedeemBody {
    code_or_uri: String,
}

#[derive(Debug, Deserialize)]
struct OpenTunnelBody {
    node_id: String,
}

#[derive(Debug, Deserialize)]
struct TunToggleBody {
    enabled: bool,
}

#[derive(Debug, Deserialize)]
struct CreateJumpBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    kind: String,
    jump_node_id: String,
    #[serde(default)]
    jump_node_name: Option<String>,
    #[serde(default)]
    local_bind: Option<String>,
    #[serde(default)]
    local_port: u16,
    #[serde(default)]
    remote_host: Option<String>,
    #[serde(default)]
    remote_port: Option<u16>,
    #[serde(default)]
    enabled: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct UpdateJumpBody {
    #[serde(default)]
    enabled: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct ProbeBody {
    jump_node_id: String,
    host: String,
    port: u16,
    #[serde(default)]
    purpose: Option<String>,
}

pub fn build_router(engine: Arc<AndroidMeshEngine>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/api/mesh/status", get(get_status))
        .route("/api/mesh/hub/connect", post(hub_connect))
        .route("/api/mesh/hub/register", post(hub_register))
        .route("/api/mesh/hub/login", post(hub_login))
        .route("/api/mesh/hub/logout", post(hub_logout))
        .route("/api/mesh/hub/unbind", post(hub_unbind))
        .route("/api/mesh/nodes", get(list_nodes))
        .route("/api/mesh/groups", get(list_groups))
        .route("/api/mesh/groups/join", post(join_group))
        .route("/api/mesh/groups/{group_id}/invites", post(rotate_invite))
        .route(
            "/api/mesh/groups/{group_id}/members/{node_id}",
            delete(remove_member),
        )
        .route("/api/mesh/ping/{node_id}", post(ping_node))
        .route("/api/mesh/pair/create", post(pair_create))
        .route("/api/mesh/pair/redeem", post(pair_redeem))
        .route("/api/mesh/tunnels/open", post(open_tunnel))
        .route("/api/mesh/tun", get(get_tun).post(post_tun))
        .route("/api/mesh/network/status", get(get_network_status))
        .route("/api/mesh/network/exit", post(post_network_exit))
        .route("/api/mesh/network/jump", post(post_network_jump))
        .route(
            "/api/mesh/network/jump/{id}",
            patch(patch_network_jump).delete(delete_network_jump),
        )
        .route("/api/mesh/network/probe", post(post_network_probe))
        .with_state(engine)
}

pub async fn start_embedded_server(
    engine: Arc<AndroidMeshEngine>,
    preferred_port: u16,
) -> Result<EmbeddedServerHandle, String> {
    let listener = match tokio::net::TcpListener::bind(SocketAddr::from((
        [127, 0, 0, 1],
        preferred_port,
    )))
    .await
    {
        Ok(l) => l,
        Err(_) => tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .map_err(|e| format!("绑定本地 Mesh API 端口失败：{e}"))?,
    };
    let bound_addr = listener
        .local_addr()
        .map_err(|e| format!("读取本地监听地址失败：{e}"))?;

    let (stop_tx, mut stop_rx) = watch::channel(false);
    engine.spawn_background_loops(stop_rx.clone());

    let app = build_router(Arc::clone(&engine));
    tokio::spawn(async move {
        let server = axum::serve(listener, app).with_graceful_shutdown(async move {
            while stop_rx.changed().await.is_ok() {
                if *stop_rx.borrow() {
                    break;
                }
            }
        });
        let _ = server.await;
    });

    Ok(EmbeddedServerHandle {
        engine,
        bound_addr,
        stop_tx,
    })
}

async fn health() -> Json<Value> {
    Json(json!({ "ok": true, "mode": "android_embedded" }))
}

async fn get_status(State(e): State<Arc<AndroidMeshEngine>>) -> Json<Value> {
    Json(e.status_json().await)
}

async fn hub_connect(
    State(e): State<Arc<AndroidMeshEngine>>,
    body: Option<Json<ConnectBody>>,
) -> ApiResult {
    let b = body.map(|Json(v)| v).unwrap_or_default();
    let v = e
        .connect_anonymous(b.hub_url, b.device_name, b.access_key)
        .await
        .map_err(ApiErr::bad_request)?;
    Ok(Json(v))
}

async fn hub_register(
    State(e): State<Arc<AndroidMeshEngine>>,
    Json(b): Json<AuthBody>,
) -> ApiResult {
    let v = e
        .auth_account(true, b.hub_url, b.handle, b.password, b.device_name)
        .await
        .map_err(ApiErr::bad_request)?;
    Ok(Json(v))
}

async fn hub_login(
    State(e): State<Arc<AndroidMeshEngine>>,
    Json(b): Json<AuthBody>,
) -> ApiResult {
    let v = e
        .auth_account(false, b.hub_url, b.handle, b.password, b.device_name)
        .await
        .map_err(ApiErr::bad_request)?;
    Ok(Json(v))
}

async fn hub_logout(State(e): State<Arc<AndroidMeshEngine>>) -> ApiResult {
    let v = e.logout().await.map_err(ApiErr::bad_request)?;
    Ok(Json(v))
}

async fn hub_unbind(State(e): State<Arc<AndroidMeshEngine>>) -> ApiResult {
    let v = e.unbind_account().await.map_err(ApiErr::bad_request)?;
    Ok(Json(v))
}

async fn list_nodes(State(e): State<Arc<AndroidMeshEngine>>) -> ApiResult {
    let nodes = e.list_nodes().await.map_err(ApiErr::bad_request)?;
    Ok(Json(json!({ "nodes": nodes })))
}

async fn list_groups(State(e): State<Arc<AndroidMeshEngine>>) -> ApiResult {
    let groups = e.list_mesh_groups().await.map_err(ApiErr::bad_request)?;
    Ok(Json(json!({ "groups": groups })))
}

async fn join_group(
    State(e): State<Arc<AndroidMeshEngine>>,
    Json(b): Json<JoinGroupBody>,
) -> ApiResult {
    let raw = b
        .code
        .filter(|s| !s.trim().is_empty())
        .or(b.code_or_uri)
        .unwrap_or_default();
    let group = e
        .join_mesh_group(&raw)
        .await
        .map_err(ApiErr::bad_request)?;
    Ok(Json(serde_json::to_value(group).unwrap_or(json!({}))))
}

async fn rotate_invite(
    State(e): State<Arc<AndroidMeshEngine>>,
    Path(group_id): Path<String>,
    body: Option<Json<RotateInviteBody>>,
) -> ApiResult {
    let revoke = body.map(|Json(v)| v.revoke_existing).unwrap_or(true);
    let invite = e
        .rotate_group_invite(&group_id, revoke)
        .await
        .map_err(ApiErr::bad_request)?;
    Ok(Json(serde_json::to_value(invite).unwrap_or(json!({}))))
}

async fn remove_member(
    State(e): State<Arc<AndroidMeshEngine>>,
    Path((group_id, node_id)): Path<(String, String)>,
) -> ApiResult {
    e.remove_group_member(&group_id, &node_id)
        .await
        .map_err(ApiErr::bad_request)?;
    Ok(Json(json!({ "ok": true })))
}

async fn ping_node(
    State(e): State<Arc<AndroidMeshEngine>>,
    Path(node_id): Path<String>,
) -> ApiResult {
    let report = e.ping_node(&node_id).await.map_err(ApiErr::bad_request)?;
    Ok(Json(json!({
        "rtt_ms": report.rtt_ms,
        "path_kind": report.path_kind,
    })))
}

async fn pair_create(
    State(e): State<Arc<AndroidMeshEngine>>,
    body: Option<Json<PairCreateBody>>,
) -> ApiResult {
    let b = body.map(|Json(v)| v).unwrap_or_default();
    let v = e
        .create_pair_invite(b.scopes, b.ttl_secs, b.mode)
        .await
        .map_err(ApiErr::bad_request)?;
    Ok(Json(v))
}

async fn pair_redeem(
    State(e): State<Arc<AndroidMeshEngine>>,
    Json(b): Json<PairRedeemBody>,
) -> ApiResult {
    let v = e
        .redeem_pair_invite(&b.code_or_uri)
        .await
        .map_err(ApiErr::bad_request)?;
    Ok(Json(v))
}

async fn open_tunnel(
    State(e): State<Arc<AndroidMeshEngine>>,
    Json(b): Json<OpenTunnelBody>,
) -> ApiResult {
    let v = e
        .open_workbench_tunnel(&b.node_id)
        .await
        .map_err(ApiErr::bad_request)?;
    Ok(Json(v))
}

async fn get_tun(State(e): State<Arc<AndroidMeshEngine>>) -> Json<Value> {
    let snap = e.tun_status_snapshot().await;
    Json(serde_json::to_value(snap).unwrap_or(json!({})))
}

async fn post_tun(
    State(e): State<Arc<AndroidMeshEngine>>,
    Json(b): Json<TunToggleBody>,
) -> ApiResult {
    if !b.enabled {
        let snap = e.detach_tun().await;
        return Ok(Json(serde_json::to_value(snap).unwrap_or(json!({}))));
    }
    let cur = e.tun_status_snapshot().await;
    if cur.running {
        return Ok(Json(serde_json::to_value(cur).unwrap_or(json!({}))));
    }
    Err(ApiErr::bad_request(
        "免 Root 模式需通过 Android VPN 授权开启虚拟网卡",
    ))
}

async fn get_network_status(State(e): State<Arc<AndroidMeshEngine>>) -> Json<Value> {
    Json(e.network_status_json().await)
}

async fn post_network_exit(
    State(e): State<Arc<AndroidMeshEngine>>,
    Json(patch): Json<ExitNetworkPatch>,
) -> ApiResult {
    let v = e
        .patch_exit_network(patch)
        .await
        .map_err(ApiErr::bad_request)?;
    Ok(Json(v))
}

async fn post_network_jump(
    State(e): State<Arc<AndroidMeshEngine>>,
    Json(b): Json<CreateJumpBody>,
) -> ApiResult {
    let v = e
        .create_jump_rule(
            b.name,
            b.kind,
            b.jump_node_id,
            b.jump_node_name,
            b.local_bind,
            b.local_port,
            b.remote_host,
            b.remote_port,
            b.enabled,
        )
        .await
        .map_err(ApiErr::bad_request)?;
    Ok(Json(v))
}

async fn patch_network_jump(
    State(e): State<Arc<AndroidMeshEngine>>,
    Path(id): Path<String>,
    Json(b): Json<UpdateJumpBody>,
) -> ApiResult {
    let v = e
        .update_jump_rule(&id, b.enabled)
        .await
        .map_err(ApiErr::bad_request)?;
    Ok(Json(v))
}

async fn delete_network_jump(
    State(e): State<Arc<AndroidMeshEngine>>,
    Path(id): Path<String>,
) -> ApiResult {
    let v = e.delete_jump_rule(&id).await.map_err(ApiErr::bad_request)?;
    Ok(Json(v))
}

async fn post_network_probe(
    State(e): State<Arc<AndroidMeshEngine>>,
    Json(b): Json<ProbeBody>,
) -> ApiResult {
    let v = e
        .probe_target(&b.jump_node_id, b.host, b.port, b.purpose)
        .await
        .map_err(ApiErr::bad_request)?;
    Ok(Json(v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn embedded_server_boots_and_serves_status_and_network() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let dir = tempdir().unwrap();
        let engine = AndroidMeshEngine::open(dir.path().to_path_buf(), "TestPhone").unwrap();
        let handle = start_embedded_server(engine, 0).await.unwrap();
        let port = handle.port();
        assert!(port > 0);

        let status = handle.engine.status_json().await;
        assert_eq!(status["device_name"], "TestPhone");
        assert_eq!(status["status"], "disabled");
        assert_eq!(status["embedded_android"], true);

        let net = handle.engine.network_status_json().await;
        assert_eq!(net["ok"], true);
        assert_eq!(net["mesh_ready"], false);

        handle.stop();
    }
}
