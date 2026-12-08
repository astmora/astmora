use std::{collections::HashMap, sync::Arc};

use astmora_mesh::proto::{
    AuthRequest, AuthResponse, CreatePairInviteRequest, CreatePairInviteResponse, DeviceView,
    HubInfoResponse, MeshPairUri, NodeAddrResponse, NodeListResponse, NodeSummary,
    PairInviteMode, PatchDeviceRequest, PeerGrantView, PeerGrantsResponse, PeerRelation,
    RedeemPairInviteRequest, RegisterDeviceRequest, RevokeDeviceResponse,
    UpdateEndpointAddrRequest, HEADER_HUB_KEY, SCOPE_COMPUTE, SCOPE_GROUP, SCOPE_WORKBENCH,
    SCOPE_XFER,
};
use axum::{
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post, put},
    Json, Router,
};
use chrono::{Duration, Utc};
use rand::RngCore;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use tower_http::cors::CorsLayer;
use uuid::Uuid;

use crate::{
    auth::{
        authenticate_device_signature, authenticate_session, constant_time_eq_secret,
        extract_bearer_token, hash_password, sha256_hex, verify_password,
        verify_unregistered_device_signature, AuthError, NonceReplayCache,
    },
    blob_store::BlobStore,
    events::EventBellHub,
    groups_http,
    store::{
        DeviceRecord, EnrollDeviceInput, HubStore, PeerGrantRecord, StoreError, UpsertDeviceInput,
    },
};

const SESSION_TTL_DAYS: i64 = 30;
const ALLOWED_SCOPES: &[&str] = &[SCOPE_WORKBENCH, SCOPE_XFER, SCOPE_GROUP, SCOPE_COMPUTE];

#[derive(Clone)]
pub struct AppState {
    pub store: Arc<dyn HubStore>,
    pub blobs: Arc<dyn BlobStore>,
    pub max_file_bytes: usize,
    pub replay_cache: NonceReplayCache,
    pub bell_hub: EventBellHub,
    pub relay_url: String,
    pub public_hub_url: String,
    pub allow_register: bool,
    pub allow_anonymous_enroll: bool,
    pub access_key: Option<String>,
    pub addr_ttl_secs: i64,
}

#[derive(Debug)]
pub(crate) struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl From<AuthError> for ApiError {
    fn from(err: AuthError) -> Self {
        match err {
            AuthError::Unauthorized(m) => Self::new(StatusCode::UNAUTHORIZED, m),
            AuthError::Forbidden(m) => Self::new(StatusCode::FORBIDDEN, m),
            AuthError::Internal(m) => Self::new(StatusCode::INTERNAL_SERVER_ERROR, m),
        }
    }
}

impl From<StoreError> for ApiError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::NotFound(m) => Self::new(StatusCode::NOT_FOUND, m),
            StoreError::Conflict(m) => Self::new(StatusCode::CONFLICT, m),
            StoreError::Forbidden(m) => Self::new(StatusCode::FORBIDDEN, m),
            StoreError::InvalidInput(m) => Self::new(StatusCode::BAD_REQUEST, m),
            StoreError::Storage(m) => Self::new(StatusCode::INTERNAL_SERVER_ERROR, m),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({
                "error": self.status.canonical_reason().unwrap_or("error"),
                "message": self.message,
            })),
        )
            .into_response()
    }
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/api/v1/hub/info", get(hub_info))
        .route("/api/v1/auth/register", post(register_account))
        .route("/api/v1/auth/login", post(login_account))
        .route("/api/v1/auth/logout", post(logout_account))
        .route("/api/v1/devices/register", post(register_device))
        .route("/api/v1/devices/enroll", post(enroll_device))
        .route("/api/v1/devices/{node_id}", patch(patch_device))
        .route("/api/v1/devices/{node_id}/revoke", post(revoke_device))
        .route("/api/v1/nodes", get(list_nodes))
        .route("/api/v1/nodes/self/addr", put(publish_self_addr))
        .route("/api/v1/nodes/{node_id}/addr", get(resolve_node_addr))
        .route("/api/v1/peers/invites", post(create_pair_invite))
        .route("/api/v1/peers/invites/redeem", post(redeem_pair_invite))
        .route("/api/v1/peers/grants", get(list_grants))
        .route("/api/v1/peers/grants/{grant_id}", delete(revoke_grant))
        // Phase 2: Agent Collaboration Groups & Lightweight Bell WebSocket
        .route("/api/v1/events", get(groups_http::ws_events))
        .route(
            "/api/v1/groups",
            get(groups_http::list_groups).post(groups_http::create_group),
        )
        .route(
            "/api/v1/groups/{group_id}",
            get(groups_http::get_group)
                .patch(groups_http::update_group)
                .delete(groups_http::delete_group),
        )
        .route(
            "/api/v1/groups/{group_id}/members",
            get(groups_http::list_group_members),
        )
        .route(
            "/api/v1/groups/{group_id}/members/{node_id}",
            patch(groups_http::update_group_member).delete(groups_http::remove_group_member),
        )
        .route(
            "/api/v1/groups/{group_id}/agents",
            get(groups_http::list_group_agents).post(groups_http::add_group_agent),
        )
        .route(
            "/api/v1/groups/{group_id}/agents/{node_id}/{agent_id}",
            patch(groups_http::update_group_agent).delete(groups_http::remove_group_agent),
        )
        .route(
            "/api/v1/groups/{group_id}/files",
            get(groups_http::list_group_files)
                .post(groups_http::upload_group_file)
                .layer(DefaultBodyLimit::max(state.max_file_bytes + 256 * 1024)),
        )
        .route(
            "/api/v1/groups/{group_id}/files/{file_id}",
            get(groups_http::download_group_file).delete(groups_http::delete_group_file),
        )
        .route(
            "/api/v1/groups/{group_id}/join-requests",
            get(groups_http::list_join_requests).post(groups_http::create_join_request),
        )
        .route(
            "/api/v1/groups/{group_id}/join-requests/{request_id}/review",
            post(groups_http::review_join_request),
        )
        .route(
            "/api/v1/groups/{group_id}/events",
            get(groups_http::pull_group_events).post(groups_http::post_group_event),
        )
        .route(
            "/api/v1/groups/{group_id}/typing",
            post(groups_http::post_group_typing),
        )
        .route(
            "/api/v1/groups/{group_id}/summaries",
            post(groups_http::post_group_summary),
        )
        .route(
            "/api/v1/groups/{group_id}/tasks",
            get(groups_http::list_group_tasks).post(groups_http::create_group_task),
        )
        .route(
            "/api/v1/groups/{group_id}/tasks/{task_id}/claim",
            post(groups_http::claim_group_task),
        )
        .route(
            "/api/v1/groups/{group_id}/tasks/{task_id}/submit",
            post(groups_http::submit_group_task),
        )
        .route(
            "/api/v1/groups/{group_id}/tasks/{task_id}/review",
            post(groups_http::review_group_task),
        )
        .layer(CorsLayer::permissive())
        .with_state(state)
}

async fn health() -> Json<Value> {
    Json(json!({ "ok": true, "service": "astmora-hub" }))
}

async fn hub_info(State(state): State<AppState>) -> Json<HubInfoResponse> {
    Json(HubInfoResponse {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        relay_url: state.relay_url,
        addr_ttl_secs: state.addr_ttl_secs,
        allow_register: state.allow_register,
        anonymous_enroll: state.allow_anonymous_enroll,
        requires_hub_key: state.access_key.is_some(),
        blob_backend: state.blobs.backend_name().to_owned(),
        max_file_bytes: Some(state.max_file_bytes as u64),
    })
}

fn normalize_handle(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@'))
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid account handle",
        ));
    }
    Ok(trimmed)
}

fn generate_random_token(prefix: &str) -> String {
    let mut bytes = [0u8; 24];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    format!(
        "{prefix}{}",
        astmora_mesh::proto::hex_lower(&bytes)
    )
}

async fn register_account(
    State(state): State<AppState>,
    Json(body): Json<AuthRequest>,
) -> Result<Json<AuthResponse>, ApiError> {
    if !state.allow_register {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "account registration is disabled on this hub",
        ));
    }
    let handle = normalize_handle(&body.handle)?;
    if body.password.len() < 6 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "password must be at least 6 characters",
        ));
    }
    let id = format!("acc_{}", &Uuid::new_v4().simple().to_string()[..16]);
    let pw_hash = hash_password(&body.password)?;
    let acc = state.store.create_account(&id, &handle, &pw_hash).await?;

    let token = generate_random_token("ahub_");
    let exp = Utc::now() + Duration::days(SESSION_TTL_DAYS);
    state
        .store
        .create_session(&sha256_hex(&token), &acc.id, exp)
        .await?;

    Ok(Json(AuthResponse {
        account_id: acc.id,
        handle: acc.handle,
        session_token: token,
        expires_at: exp.to_rfc3339(),
    }))
}

async fn login_account(
    State(state): State<AppState>,
    Json(body): Json<AuthRequest>,
) -> Result<Json<AuthResponse>, ApiError> {
    let handle = normalize_handle(&body.handle)?;
    let acc = state
        .store
        .get_account_by_handle(&handle)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "invalid credentials"))?;
    if acc.auth_kind != "password"
        || acc.disabled_at.is_some()
        || !verify_password(&body.password, &acc.password_hash)
    {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "invalid credentials",
        ));
    }

    let token = generate_random_token("ahub_");
    let exp = Utc::now() + Duration::days(SESSION_TTL_DAYS);
    state
        .store
        .create_session(&sha256_hex(&token), &acc.id, exp)
        .await?;

    Ok(Json(AuthResponse {
        account_id: acc.id,
        handle: acc.handle,
        session_token: token,
        expires_at: exp.to_rfc3339(),
    }))
}

async fn logout_account(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    if let Some(tok) = extract_bearer_token(&headers) {
        state.store.delete_session(&sha256_hex(&tok)).await?;
    }
    Ok(Json(json!({ "ok": true })))
}

pub(crate) fn path_and_query_from_req(req: &Request) -> String {
    req.uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_owned())
        .unwrap_or_else(|| req.uri().path().to_owned())
}

pub(crate) fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ApiError> {
    serde_json::from_slice(bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json body: {e}")))
}

fn sanitize_machine_id(raw: Option<String>) -> Option<String> {
    let s = raw?;
    let trimmed = s.trim();
    if trimmed.is_empty()
        || trimmed.len() > 80
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn device_to_view(d: DeviceRecord) -> DeviceView {
    DeviceView {
        node_id: d.node_id,
        account_id: d.account_id,
        name: d.name,
        legacy_device_id: d.legacy_device_id,
        machine_id: d.machine_id,
        os: d.os,
        arch: d.arch,
        app_version: d.app_version,
        capabilities: d.capabilities,
        revoked_at: d.revoked_at.map(|t| t.to_rfc3339()),
        created_at: d.created_at.to_rfc3339(),
        last_seen_at: d.last_seen_at.to_rfc3339(),
    }
}

fn grant_to_view(g: PeerGrantRecord) -> PeerGrantView {
    PeerGrantView {
        id: g.id,
        owner_node_id: g.owner_node_id,
        owner_account_id: g.owner_account_id,
        peer_node_id: g.peer_node_id,
        peer_account_id: g.peer_account_id,
        scopes: g.scopes,
        mode: g.mode,
        created_at: g.created_at.to_rfc3339(),
        revoked_at: g.revoked_at.map(|t| t.to_rfc3339()),
    }
}

/// Dual-authenticated: Account Session Bearer + Ed25519 signature proving key ownership.
async fn register_device(State(state): State<AppState>, req: Request) -> Result<Json<DeviceView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 128 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let account = authenticate_session(state.store.as_ref(), &headers).await?;
    let node_id = verify_unregistered_device_signature(
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &bytes,
    )?;
    let body: RegisterDeviceRequest = parse_json(&bytes)?;
    let clean_name = body.name.trim();
    if clean_name.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "device name is empty"));
    }

    let device = state
        .store
        .upsert_device(UpsertDeviceInput {
            node_id: node_id.to_string(),
            account_id: account.id,
            name: clean_name.chars().take(64).collect(),
            legacy_device_id: body.legacy_device_id,
            machine_id: sanitize_machine_id(body.machine_id),
            os: body.os,
            arch: body.arch,
            app_version: body.app_version,
            capabilities: body.capabilities,
        })
        .await?;

    Ok(Json(device_to_view(device)))
}

/// Accountless device enrollment: authenticated purely by Ed25519 signature (+ optional Hub key).
async fn enroll_device(State(state): State<AppState>, req: Request) -> Result<Json<DeviceView>, ApiError> {
    if !state.allow_anonymous_enroll {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "anonymous device enrollment is disabled on this hub",
        ));
    }
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();

    if let Some(ref expected_key) = state.access_key {
        let provided = headers
            .get(HEADER_HUB_KEY)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .unwrap_or("");
        if provided.is_empty() || !constant_time_eq_secret(provided, expected_key) {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "missing or invalid X-Astmora-Hub-Key",
            ));
        }
    }

    let bytes = axum::body::to_bytes(req.into_body(), 128 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let node_id = verify_unregistered_device_signature(
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &bytes,
    )?;
    let body: RegisterDeviceRequest = parse_json(&bytes)?;
    let clean_name = body.name.trim();
    if clean_name.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "device name is empty"));
    }

    let device = state
        .store
        .enroll_anonymous_device(EnrollDeviceInput {
            node_id: node_id.to_string(),
            name: clean_name.chars().take(64).collect(),
            legacy_device_id: body.legacy_device_id,
            machine_id: sanitize_machine_id(body.machine_id),
            os: body.os,
            arch: body.arch,
            app_version: body.app_version,
            capabilities: body.capabilities,
        })
        .await?;

    Ok(Json(device_to_view(device)))
}

async fn list_nodes(State(state): State<AppState>, req: Request) -> Result<Json<NodeListResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let now = Utc::now();

    let (account_id, requester_node_id) = if headers.contains_key(astmora_mesh::proto::HEADER_NODE_ID) {
        let dev = authenticate_device_signature(
            state.store.as_ref(),
            &state.replay_cache,
            &method,
            &pq,
            &headers,
            &[],
        )
        .await?;
        (dev.account_id, Some(dev.node_id))
    } else {
        let acc = authenticate_session(state.store.as_ref(), &headers).await?;
        (acc.id, None)
    };

    let own = state.store.list_account_nodes(&account_id, now).await?;
    let mut by_id: HashMap<String, NodeSummary> = HashMap::new();
    for item in own {
        by_id.insert(
            item.device.node_id.clone(),
            NodeSummary {
                node_id: item.device.node_id,
                account_id: item.device.account_id,
                name: item.device.name,
                os: item.device.os,
                arch: item.device.arch,
                online: item.online,
                last_seen_at: item.device.last_seen_at.to_rfc3339(),
                capabilities: item.device.capabilities,
                relation: PeerRelation::SelfAccount,
                scopes: vec![
                    SCOPE_WORKBENCH.into(),
                    SCOPE_XFER.into(),
                    SCOPE_GROUP.into(),
                ],
            },
        );
    }

    if let Some(ref self_node_id) = requester_node_id {
        let grants = state.store.list_grants_for_node(self_node_id).await?;
        for grant in grants {
            let peer_id = if grant.owner_node_id == *self_node_id {
                grant.peer_node_id
            } else {
                grant.owner_node_id
            };
            if by_id.contains_key(&peer_id) {
                continue;
            }
            let Some(peer_dev) = state.store.get_device(&peer_id).await? else {
                continue;
            };
            if peer_dev.revoked_at.is_some() {
                continue;
            }
            let online = state
                .store
                .get_device_endpoint(&peer_id, now)
                .await?
                .is_some();
            by_id.insert(
                peer_id.clone(),
                NodeSummary {
                    node_id: peer_dev.node_id,
                    account_id: peer_dev.account_id,
                    name: peer_dev.name,
                    os: peer_dev.os,
                    arch: peer_dev.arch,
                    online,
                    last_seen_at: peer_dev.last_seen_at.to_rfc3339(),
                    capabilities: peer_dev.capabilities,
                    relation: PeerRelation::PeerGrant,
                    scopes: grant.scopes,
                },
            );
        }

        let group_peers = state.store.list_group_peer_nodes(self_node_id, now).await?;
        for item in group_peers {
            if by_id.contains_key(&item.device.node_id) {
                continue;
            }
            by_id.insert(
                item.device.node_id.clone(),
                NodeSummary {
                    node_id: item.device.node_id,
                    account_id: item.device.account_id,
                    name: item.device.name,
                    os: item.device.os,
                    arch: item.device.arch,
                    online: item.online,
                    last_seen_at: item.device.last_seen_at.to_rfc3339(),
                    capabilities: item.device.capabilities,
                    relation: PeerRelation::GroupPeer,
                    // Security invariant: group peers only get xfer & group, NEVER workbench!
                    scopes: vec![SCOPE_XFER.into(), SCOPE_GROUP.into()],
                },
            );
        }
    }

    let mut nodes: Vec<NodeSummary> = by_id.into_values().collect();
    nodes.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.node_id.cmp(&b.node_id)));
    Ok(Json(NodeListResponse { nodes }))
}

async fn publish_self_addr(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<NodeAddrResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 128 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let dev = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &bytes,
    )
    .await?;
    let body: UpdateEndpointAddrRequest = parse_json(&bytes)?;
    let relay_url = if body.relay_url.trim().is_empty() {
        state.relay_url.clone()
    } else {
        body.relay_url.trim().to_owned()
    };
    let expires_at = Utc::now() + Duration::seconds(state.addr_ttl_secs.max(30));

    let ep = state
        .store
        .upsert_device_endpoint(
            &dev.node_id,
            &relay_url,
            &body.direct_addrs,
            body.capabilities.as_ref(),
            expires_at,
        )
        .await?;

    Ok(Json(NodeAddrResponse {
        node_id: ep.node_id,
        relay_url: ep.relay_url,
        direct_addrs: ep.direct_addrs,
        updated_at: ep.updated_at.to_rfc3339(),
        expires_at: ep.expires_at.to_rfc3339(),
    }))
}

async fn resolve_node_addr(
    State(state): State<AppState>,
    Path(target_node_id): Path<String>,
    req: Request,
) -> Result<Json<NodeAddrResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();

    let requester = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &[],
    )
    .await?;

    let target = state
        .store
        .get_device(&target_node_id)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "target node not found"))?;
    if target.revoked_at.is_some() {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "target device revoked"));
    }

    let same_account = requester.account_id == target.account_id;
    let granted = if same_account {
        true
    } else if state
        .store
        .has_active_grant(&requester.node_id, &target.node_id)
        .await?
    {
        true
    } else {
        state
            .store
            .shares_active_group(&requester.node_id, &target.node_id)
            .await?
    };
    if !granted {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "not authorized to resolve target node address",
        ));
    }

    let ep = state
        .store
        .get_device_endpoint(&target.node_id, Utc::now())
        .await?
        .ok_or_else(|| {
            ApiError::new(StatusCode::NOT_FOUND, "target node address unavailable or expired")
        })?;

    Ok(Json(NodeAddrResponse {
        node_id: ep.node_id,
        relay_url: ep.relay_url,
        direct_addrs: ep.direct_addrs,
        updated_at: ep.updated_at.to_rfc3339(),
        expires_at: ep.expires_at.to_rfc3339(),
    }))
}

async fn authenticate_account_or_device(
    state: &AppState,
    method: &str,
    pq: &str,
    headers: &HeaderMap,
    bytes: &[u8],
) -> Result<(String, Option<String>), ApiError> {
    if headers.contains_key(astmora_mesh::proto::HEADER_NODE_ID) {
        let dev = authenticate_device_signature(
            state.store.as_ref(),
            &state.replay_cache,
            method,
            pq,
            headers,
            bytes,
        )
        .await?;
        Ok((dev.account_id, Some(dev.node_id)))
    } else {
        let acc = authenticate_session(state.store.as_ref(), headers).await?;
        Ok((acc.id, None))
    }
}

async fn patch_device(
    State(state): State<AppState>,
    Path(target_node_id): Path<String>,
    req: Request,
) -> Result<Json<DeviceView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let (actor_account_id, _) =
        authenticate_account_or_device(&state, &method, &pq, &headers, &bytes).await?;
    let target = state
        .store
        .get_device(&target_node_id)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "device not found"))?;
    if target.account_id != actor_account_id {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "cannot modify device owned by another account",
        ));
    }

    let body: PatchDeviceRequest = parse_json(&bytes)?;
    let updated = state
        .store
        .update_device_metadata(&target_node_id, body.name, body.capabilities)
        .await?;
    Ok(Json(device_to_view(updated)))
}

async fn revoke_device(
    State(state): State<AppState>,
    Path(target_node_id): Path<String>,
    req: Request,
) -> Result<Json<RevokeDeviceResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();

    let (actor_account_id, actor_node_id) =
        authenticate_account_or_device(&state, &method, &pq, &headers, &[]).await?;
    let target = state
        .store
        .get_device(&target_node_id)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "device not found"))?;
    if target.account_id != actor_account_id {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "cannot revoke device owned by another account",
        ));
    }

    let revoked_at = state
        .store
        .revoke_device(&target_node_id, actor_node_id.as_deref())
        .await?;
    state.bell_hub.broadcast_revocation(&target_node_id);

    Ok(Json(RevokeDeviceResponse {
        node_id: target_node_id,
        revoked_at: revoked_at.to_rfc3339(),
    }))
}

async fn create_pair_invite(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<CreatePairInviteResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let issuer = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &bytes,
    )
    .await?;
    let body: CreatePairInviteRequest = if bytes.is_empty() {
        CreatePairInviteRequest::default()
    } else {
        parse_json(&bytes)?
    };

    let mut scopes = if body.scopes.is_empty() {
        if body.mode == PairInviteMode::SameOwner {
            vec![
                SCOPE_WORKBENCH.to_owned(),
                SCOPE_XFER.to_owned(),
                SCOPE_GROUP.to_owned(),
            ]
        } else {
            vec![SCOPE_WORKBENCH.to_owned(), SCOPE_XFER.to_owned()]
        }
    } else {
        body.scopes
    };
    scopes.sort();
    scopes.dedup();
    for s in &scopes {
        if !ALLOWED_SCOPES.contains(&s.as_str()) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!("unsupported scope '{s}'"),
            ));
        }
    }

    let ttl = body.ttl_secs.unwrap_or(300).clamp(30, 3600) as i64;
    let expires_at = Utc::now() + Duration::seconds(ttl);
    let code = generate_random_token("pair_");
    let code_hash = sha256_hex(&code);

    state
        .store
        .create_pair_invite(
            &code_hash,
            &issuer.node_id,
            &issuer.account_id,
            &scopes,
            body.mode,
            expires_at,
        )
        .await?;

    let pair_uri = MeshPairUri {
        hub_url: state.public_hub_url.clone(),
        node_id: issuer.node_id,
        code: code.clone(),
        name: issuer.name,
    }
    .to_uri()
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(CreatePairInviteResponse {
        code,
        expires_at: expires_at.to_rfc3339(),
        scopes,
        pair_uri,
        mode: body.mode,
    }))
}

async fn redeem_pair_invite(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<PeerGrantView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let redeemer = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &bytes,
    )
    .await?;
    let body: RedeemPairInviteRequest = parse_json(&bytes)?;
    let code = body.code.trim();
    if code.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "missing pairing code"));
    }
    let grant = state
        .store
        .redeem_pair_invite(&sha256_hex(code), &redeemer.node_id, Utc::now())
        .await?;

    Ok(Json(grant_to_view(grant)))
}

async fn list_grants(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<PeerGrantsResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let dev = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &[],
    )
    .await?;
    let grants = state
        .store
        .list_grants_for_node(&dev.node_id)
        .await?
        .into_iter()
        .map(grant_to_view)
        .collect();
    Ok(Json(PeerGrantsResponse { grants }))
}

async fn revoke_grant(
    State(state): State<AppState>,
    Path(grant_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let dev = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &[],
    )
    .await?;
    state
        .store
        .revoke_grant(&grant_id, &dev.node_id, &dev.account_id)
        .await?;
    Ok(Json(json!({ "ok": true, "revoked": grant_id })))
}
