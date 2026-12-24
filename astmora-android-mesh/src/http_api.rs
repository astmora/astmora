use std::{net::SocketAddr, sync::Arc};

use astmora_mesh::PairInviteMode;
use axum::{
    extract::{Path, Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::watch;
use uuid::Uuid;

use crate::engine::{AndroidMeshEngine, EmbeddedServerHandle, ExitNetworkPatch};

type ApiResult = Result<Json<Value>, ApiErr>;

struct ApiErr(StatusCode, String);

impl ApiErr {
    fn bad_request(msg: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, msg.into())
    }

    fn forbidden(msg: impl Into<String>) -> Self {
        Self(StatusCode::FORBIDDEN, msg.into())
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
    #[serde(default)]
    handle: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    code: Option<String>,
    password: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    device_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SendEmailCodeBody {
    #[serde(default)]
    hub_url: Option<String>,
    email: String,
    #[serde(default)]
    purpose: Option<String>,
}

#[derive(Debug, Deserialize)]
struct EmailLoginBody {
    #[serde(default)]
    hub_url: Option<String>,
    email: String,
    code: String,
    #[serde(default)]
    handle: Option<String>,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    device_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OAuthStartBody {
    #[serde(default)]
    hub_url: Option<String>,
    provider: String,
    #[serde(default)]
    client_kind: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OAuthPollBody {
    #[serde(default)]
    hub_url: Option<String>,
    poll_id: String,
    poll_secret: String,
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

fn generate_auth_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= usize::from(x ^ y);
    }
    std::hint::black_box(diff) == 0
}

async fn bearer_auth_middleware(
    State(expected_token): State<Arc<str>>,
    req: Request,
    next: Next,
) -> Response {
    if req.uri().path() == "/health" {
        return next.run(req).await;
    }
    let provided = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| {
            let (scheme, tok) = raw.split_once(' ')?;
            if scheme.eq_ignore_ascii_case("bearer") {
                Some(tok.trim())
            } else {
                None
            }
        });
    if provided.is_some_and(|tok| constant_time_eq(tok.as_bytes(), expected_token.as_bytes())) {
        return next.run(req).await;
    }
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": "unauthorized" })),
    )
        .into_response()
}

pub fn build_router(engine: Arc<AndroidMeshEngine>, auth_token: Arc<str>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/api/auth/status", get(get_auth_status))
        .route("/api/auth/providers", get(get_auth_providers))
        .route("/api/mesh/status", get(get_status))
        .route("/api/mesh/hub/connect", post(hub_connect))
        .route("/api/mesh/hub/register", post(hub_register))
        .route("/api/mesh/hub/login", post(hub_login))
        .route("/api/mesh/hub/email/send-code", post(hub_send_email_code))
        .route("/api/mesh/hub/email/login", post(hub_email_login))
        .route("/api/mesh/hub/oauth/start", post(hub_oauth_start))
        .route("/api/mesh/hub/oauth/poll", post(hub_oauth_poll))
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
        .layer(middleware::from_fn_with_state(
            auth_token,
            bearer_auth_middleware,
        ))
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
    astmora_mesh::forward::register_blocked_local_jump_port(bound_addr.port());

    let auth_token = generate_auth_token();
    let (stop_tx, mut stop_rx) = watch::channel(false);
    engine.spawn_background_loops(stop_rx.clone());

    let app = build_router(Arc::clone(&engine), Arc::from(auth_token.as_str()));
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
        auth_token,
        stop_tx,
    })
}

async fn health() -> Json<Value> {
    Json(json!({ "ok": true, "mode": "android_embedded" }))
}

async fn get_auth_status(State(e): State<Arc<AndroidMeshEngine>>) -> Json<Value> {
    Json(e.auth_status_json().await)
}

async fn get_auth_providers(
    State(e): State<Arc<AndroidMeshEngine>>,
    uri: axum::http::Uri,
) -> Json<Value> {
    let hub_url = uri.query().and_then(|q| {
        url::form_urlencoded::parse(q.as_bytes())
            .find(|(k, _)| k == "hub_url")
            .map(|(_, v)| v.into_owned())
            .filter(|s| !s.trim().is_empty())
    });
    Json(e.auth_providers_json(hub_url).await)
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
        .map_err(ApiErr::forbidden)?;
    Ok(Json(v))
}

async fn hub_register(
    State(e): State<Arc<AndroidMeshEngine>>,
    Json(b): Json<AuthBody>,
) -> ApiResult {
    let v = if b.email.is_some() || b.code.is_some() || b.display_name.is_some() {
        let handle = Some(b.handle).filter(|h| !h.trim().is_empty());
        e.register_account_ex(
            b.hub_url,
            handle,
            b.email,
            b.code,
            b.password,
            b.display_name,
            b.device_name,
        )
        .await
    } else {
        e.auth_account(true, b.hub_url, b.handle, b.password, b.device_name)
            .await
    }
    .map_err(ApiErr::bad_request)?;
    Ok(Json(v))
}

async fn hub_send_email_code(
    State(e): State<Arc<AndroidMeshEngine>>,
    Json(b): Json<SendEmailCodeBody>,
) -> ApiResult {
    let v = e
        .send_email_code(b.hub_url, b.email, b.purpose)
        .await
        .map_err(ApiErr::bad_request)?;
    Ok(Json(v))
}

async fn hub_email_login(
    State(e): State<Arc<AndroidMeshEngine>>,
    Json(b): Json<EmailLoginBody>,
) -> ApiResult {
    let v = e
        .login_with_email_code(b.hub_url, b.email, b.code, b.handle, b.password, b.device_name)
        .await
        .map_err(ApiErr::bad_request)?;
    Ok(Json(v))
}

async fn hub_oauth_start(
    State(e): State<Arc<AndroidMeshEngine>>,
    Json(b): Json<OAuthStartBody>,
) -> ApiResult {
    let v = e
        .oauth_start(
            b.hub_url,
            b.provider,
            b.client_kind.or_else(|| Some("android".to_owned())),
        )
        .await
        .map_err(ApiErr::bad_request)?;
    Ok(Json(v))
}

async fn hub_oauth_poll(
    State(e): State<Arc<AndroidMeshEngine>>,
    Json(b): Json<OAuthPollBody>,
) -> ApiResult {
    let v = e
        .oauth_poll(b.hub_url, b.poll_id, b.poll_secret, b.device_name)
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

fn build_mesh_group_invite_uri(hub_url: &str, code: &str) -> Option<String> {
    let clean_code = code.trim().to_ascii_uppercase();
    if clean_code.is_empty() {
        return None;
    }
    let mut uri = url::Url::parse("astmora://mesh-group").ok()?;
    {
        let mut pairs = uri.query_pairs_mut();
        pairs.append_pair("code", &clean_code);
        let clean_hub = hub_url.trim().trim_end_matches('/');
        if !clean_hub.is_empty() {
            pairs.append_pair("hub", clean_hub);
        }
    }
    Some(uri.to_string())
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
    if let Some(invite_uri) = build_mesh_group_invite_uri(hub_url, &code) {
        obj.insert("invite_uri".to_owned(), Value::String(invite_uri));
    }
}

fn enrich_mesh_group_value(val: &mut Value, hub_url: &str) {
    if let Some(inv) = val.get_mut("active_invite") {
        enrich_mesh_group_invite_value(inv, hub_url);
    }
}

async fn list_groups(State(e): State<Arc<AndroidMeshEngine>>) -> ApiResult {
    let groups = e.list_mesh_groups().await.map_err(ApiErr::bad_request)?;
    let hub_url = e.active_hub_url().await;
    let enriched: Vec<Value> = groups
        .into_iter()
        .map(|g| {
            let mut v = serde_json::to_value(g).unwrap_or_else(|_| json!({}));
            enrich_mesh_group_value(&mut v, &hub_url);
            v
        })
        .collect();
    Ok(Json(json!({ "groups": enriched })))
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
    let hub_url = e.active_hub_url().await;
    let mut val = serde_json::to_value(group).unwrap_or(json!({}));
    enrich_mesh_group_value(&mut val, &hub_url);
    Ok(Json(val))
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
    let hub_url = e.active_hub_url().await;
    let mut val = serde_json::to_value(invite).unwrap_or(json!({}));
    enrich_mesh_group_invite_value(&mut val, &hub_url);
    Ok(Json(val))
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
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn http_get(port: u16, path: &str, bearer: Option<&str>) -> (u16, String) {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let auth_line = match bearer {
            Some(tok) => format!("Authorization: Bearer {tok}\r\n"),
            None => String::new(),
        };
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{auth_line}Connection: close\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        let raw = String::from_utf8_lossy(&buf).into_owned();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
        let status_code = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        (status_code, body.to_owned())
    }

    #[tokio::test]
    async fn embedded_server_boots_and_serves_status_and_network() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let dir = tempdir().unwrap();
        let engine = AndroidMeshEngine::open(dir.path().to_path_buf(), "TestPhone").unwrap();
        let handle = start_embedded_server(engine, 0).await.unwrap();
        let port = handle.port();
        let token = handle.auth_token().to_owned();
        assert!(port > 0);
        assert_eq!(token.len(), 64);

        // `/health` stays accessible without auth.
        let (health_code, _) = http_get(port, "/health", None).await;
        assert_eq!(health_code, 200);

        // Unauthenticated or wrong-token `/api/mesh/*` requests MUST be rejected with 401.
        let (unauth_code, _) = http_get(port, "/api/mesh/status", None).await;
        assert_eq!(unauth_code, 401);
        let (wrong_code, _) = http_get(port, "/api/mesh/status", Some("wrong-token")).await;
        assert_eq!(wrong_code, 401);
        let (unauth_net_code, _) = http_get(port, "/api/mesh/network/status", None).await;
        assert_eq!(unauth_net_code, 401);

        // Authenticated requests succeed.
        let (status_code, status_body) = http_get(port, "/api/mesh/status", Some(&token)).await;
        assert_eq!(status_code, 200);
        let status: Value = serde_json::from_str(&status_body).unwrap();
        assert_eq!(status["device_name"], "TestPhone");
        assert_eq!(status["status"], "disabled");
        assert_eq!(status["embedded_android"], true);
        assert_eq!(status["tun_active"], false);

        let (net_code, net_body) =
            http_get(port, "/api/mesh/network/status", Some(&token)).await;
        assert_eq!(net_code, 200);
        let net: Value = serde_json::from_str(&net_body).unwrap();
        assert_eq!(net["ok"], true);
        assert_eq!(net["mesh_ready"], false);

        handle.stop();
    }

    #[test]
    fn enrich_mesh_group_value_appends_encoded_hub_query_param() {
        let mut group = json!({
            "id": "grp_1",
            "active_invite": {
                "id": "inv_1",
                "code": "mg-abcd-1234",
                "invite_uri": "astmora://mesh-group?code=MG-ABCD-1234"
            }
        });
        enrich_mesh_group_value(&mut group, "http://144.225.124.184:16990/");
        assert_eq!(
            group["active_invite"]["invite_uri"],
            "astmora://mesh-group?code=MG-ABCD-1234&hub=http%3A%2F%2F144.225.124.184%3A16990"
        );
    }
}
