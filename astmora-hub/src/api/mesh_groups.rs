use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration as StdDuration, Instant},
};

use astmora_mesh::proto::{
    sign_control_ticket, AdminAddMeshGroupMemberRequest, AdminCreateMeshGroupRequest,
    ControlInviteKind, ControlInviteView, ControlInvitesResponse, ControlSessionView,
    ControlSessionsResponse, ControlTicketPayload, CreateMeshGroupInviteRequest,
    CreateMeshGroupRequest, DeviceView, HubBellEvent, JoinMeshGroupRequest, MeshGroupInviteView,
    MeshGroupListResponse, MeshGroupMemberView, MeshGroupRole, MeshGroupView, NodeAddrResponse,
    PublishRelayRequest, RedeemControlInviteRequest, RedeemControlInviteResponse,
    RefreshControlInviteRequest, RelayEndpointView, RelayListResponse, RelayPeerAuthorizeResponse,
    RelayScope, UpdateControlInviteRequest, UpdateMeshGroupMemberRequest, UpdateMeshGroupRequest,
    HEADER_HUB_KEY,
};
use axum::{
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use chrono::{Duration, Utc};
use serde_json::{json, Value};

use crate::{
    auth::{
        authenticate_device_signature, constant_time_eq_secret, extract_bearer_token, sha256_hex,
    },
    http::{
        client_ip_from_extensions, device_to_view_with_account, parse_json,
        path_and_query_from_req, ApiError, AppState, ClientIp,
    },
};

const INVITE_RATE_LIMIT_WINDOW: StdDuration = StdDuration::from_secs(60);
const INVITE_RATE_LIMIT_MAX_FAILURES: usize = 10;
const CONTROL_TICKET_HANDSHAKE_TTL_SECS: i64 = 180;

/// Sliding-window failed-attempt rate limiter protecting invite code redemption endpoints
/// against brute-force guessing (max 10 failed attempts per `(scope, node_id)` per 60s).
#[derive(Clone, Default)]
pub struct InviteRateLimiter {
    failures: Arc<Mutex<HashMap<(String, String), VecDeque<Instant>>>>,
}

impl InviteRateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check(&self, scope: &str, actor_node_id: &str) -> Result<(), ApiError> {
        self.check_limit(scope, actor_node_id, INVITE_RATE_LIMIT_MAX_FAILURES)
    }

    pub fn check_limit(
        &self,
        scope: &str,
        actor_node_id: &str,
        max_attempts: usize,
    ) -> Result<(), ApiError> {
        let now = Instant::now();
        let key = (scope.to_owned(), actor_node_id.to_owned());
        let mut guard = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(q) = guard.get_mut(&key) {
            while let Some(&ts) = q.front() {
                if now.duration_since(ts) > INVITE_RATE_LIMIT_WINDOW {
                    q.pop_front();
                } else {
                    break;
                }
            }
            if q.len() >= max_attempts {
                return Err(ApiError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "请求过于频繁，请稍后再试",
                ));
            }
            if q.is_empty() {
                guard.remove(&key);
            }
        }
        Ok(())
    }

    pub fn record_failure(&self, scope: &str, actor_node_id: &str) {
        let now = Instant::now();
        let key = (scope.to_owned(), actor_node_id.to_owned());
        let mut guard = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() > 2048 {
            guard.retain(|_, q| {
                while let Some(&ts) = q.front() {
                    if now.duration_since(ts) > INVITE_RATE_LIMIT_WINDOW {
                        q.pop_front();
                    } else {
                        break;
                    }
                }
                !q.is_empty()
            });
        }
        let q = guard.entry(key).or_default();
        while let Some(&ts) = q.front() {
            if now.duration_since(ts) > INVITE_RATE_LIMIT_WINDOW {
                q.pop_front();
            } else {
                break;
            }
        }
        q.push_back(now);
    }

    pub fn clear(&self, scope: &str, actor_node_id: &str) {
        let key = (scope.to_owned(), actor_node_id.to_owned());
        let mut guard = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(&key);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdminAuthKind {
    StaticKey,
    SessionToken,
}

pub(crate) fn verify_hub_admin_auth(
    state: &AppState,
    headers: &HeaderMap,
    client_ip: &str,
) -> Result<AdminAuthKind, ApiError> {
    state.invite_rate_limiter.check("hub_admin", client_ip)?;

    let bearer = extract_bearer_token(headers);
    let provided = headers
        .get(HEADER_HUB_KEY)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| bearer.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("");

    if !provided.is_empty() {
        // 1. Accept static ASTMORA_HUB_ADMIN_KEY / ASTMORA_HUB_ACCESS_KEY (backward-compatible).
        if let Some(expected) = state.admin_key.as_deref().or(state.access_key.as_deref()) {
            if constant_time_eq_secret(provided, expected) {
                state.invite_rate_limiter.clear("hub_admin", client_ip);
                return Ok(AdminAuthKind::StaticKey);
            }
        }
        // 2. Accept Ed25519-signed Hub Admin Console session token (`admsess.*`).
        if crate::api::admin::verify_admin_session_token(state, provided) {
            state.invite_rate_limiter.clear("hub_admin", client_ip);
            return Ok(AdminAuthKind::SessionToken);
        }
    }

    state
        .invite_rate_limiter
        .record_failure("hub_admin", client_ip);
    Err(ApiError::new(
        StatusCode::UNAUTHORIZED,
        "管理员凭据无效或已过期，请重新登录",
    ))
}

pub(crate) fn verify_hub_admin_key(
    state: &AppState,
    headers: &HeaderMap,
    client_ip: &str,
) -> Result<(), ApiError> {
    verify_hub_admin_auth(state, headers, client_ip).map(|_| ())
}

fn is_loopback_hub_url(public_hub_url: &str) -> bool {
    url::Url::parse(public_hub_url)
        .ok()
        .and_then(|u| {
            u.host().map(|h| match h {
                url::Host::Domain(d) => {
                    let low = d.trim_end_matches('.').to_ascii_lowercase();
                    low == "localhost" || low.ends_with(".localhost")
                }
                url::Host::Ipv4(v4) => v4.is_loopback(),
                url::Host::Ipv6(v6) => v6.is_loopback(),
            })
        })
        .unwrap_or(false)
}

fn validate_relay_url_for_hub(raw_url: &str, allow_loopback: bool) -> Result<(), ApiError> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "relay_url must be 1..=512 characters",
        ));
    }
    let parsed = url::Url::parse(trimmed)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid relay_url: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "relay_url must use http:// or https://",
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "relay_url must not contain userinfo credentials",
        ));
    }
    let Some(host) = parsed.host() else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "relay_url missing host",
        ));
    };
    match host {
        url::Host::Domain(d) => {
            let low = d.trim_end_matches('.').to_ascii_lowercase();
            if matches!(
                low.as_str(),
                "metadata.google.internal"
                    | "metadata.goog"
                    | "metadata"
                    | "instance-data"
                    | "0.0.0.0"
                    | "169.254.169.254"
            ) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "relay_url points to a restricted metadata/unspecified host",
                ));
            }
            if !allow_loopback && (low == "localhost" || low.ends_with(".localhost")) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "relay_url cannot point to localhost",
                ));
            }
        }
        url::Host::Ipv4(v4) => {
            if v4.is_unspecified()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
            {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "relay_url points to a restricted IPv4 address",
                ));
            }
            if !allow_loopback && v4.is_loopback() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "relay_url cannot point to a loopback address",
                ));
            }
        }
        url::Host::Ipv6(v6) => {
            let is_link_local = (v6.segments()[0] & 0xffc0) == 0xfe80;
            let mapped = v6.to_ipv4_mapped();
            let mapped_bad = mapped.is_some_and(|v4| {
                v4.is_unspecified()
                    || v4.is_link_local()
                    || v4.is_multicast()
                    || v4.is_broadcast()
                    || (!allow_loopback && v4.is_loopback())
            });
            if v6.is_unspecified() || v6.is_multicast() || is_link_local || mapped_bad {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "relay_url points to a restricted IPv6 address",
                ));
            }
            if !allow_loopback && v6.is_loopback() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "relay_url cannot point to a loopback address",
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn notify_mesh_group_changed(
    state: &AppState,
    group_id: &str,
    action: &str,
    targets: &[String],
) {
    let mut seen = HashSet::new();
    for nid in targets {
        if seen.insert(nid.as_str()) {
            state.bell_hub.notify_node(
                nid,
                HubBellEvent::MeshGroupChanged {
                    group_id: group_id.to_owned(),
                    reason: action.to_owned(),
                },
            );
        }
    }
}

// ============================================================================
// Optional Account Unbind (Logout device back to isolated anonymous identity)
// ============================================================================

pub async fn unbind_self_device(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<DeviceView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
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

    if let Some(tok) = extract_bearer_token(&headers) {
        let _ = state.store.delete_session(&sha256_hex(&tok)).await;
    }

    let (updated, mut peers) = state.store.unbind_device_from_account(&dev.node_id).await?;
    peers.push(dev.node_id.clone());
    notify_mesh_group_changed(&state, "", "account_unbound", &peers);

    Ok(Json(
        device_to_view_with_account(state.store.as_ref(), updated).await,
    ))
}

// ============================================================================
// Device Mesh Groups (Client API — Ed25519 device signed)
// ============================================================================

pub async fn list_mesh_groups(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<MeshGroupListResponse>, ApiError> {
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

    let groups = state
        .store
        .list_mesh_groups_for_node(&dev, Utc::now())
        .await?;
    Ok(Json(MeshGroupListResponse { groups }))
}

pub async fn create_mesh_group(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<MeshGroupView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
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
    let body: CreateMeshGroupRequest = parse_json(&bytes)?;
    crate::api::billing::enforce_account_quota(
        &state,
        &dev.account_id,
        crate::api::billing::QuotaKind::MeshGroups,
    )
    .await?;
    let group = state.store.create_mesh_group(&dev, &body).await?;

    notify_mesh_group_changed(&state, &group.id, "created", &[dev.node_id]);
    Ok(Json(group))
}

pub async fn get_mesh_group(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<MeshGroupView>, ApiError> {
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

    let group = state
        .store
        .get_mesh_group(&group_id, &dev, Utc::now())
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "mesh group not found"))?;
    Ok(Json(group))
}

pub async fn update_mesh_group(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<MeshGroupView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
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
    let body: UpdateMeshGroupRequest = parse_json(&bytes)?;
    let (group, members) = state
        .store
        .update_mesh_group(&group_id, &dev, &body, Utc::now())
        .await?;

    notify_mesh_group_changed(&state, &group.id, "updated", &members);
    Ok(Json(group))
}

pub async fn delete_mesh_group(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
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

    let former_members = state
        .store
        .delete_mesh_group(&group_id, &dev, Utc::now())
        .await?;
    notify_mesh_group_changed(&state, &group_id, "dissolved", &former_members);
    Ok(Json(json!({ "ok": true, "group_id": group_id })))
}

pub async fn create_mesh_group_invite(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<MeshGroupInviteView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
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
    let body: CreateMeshGroupInviteRequest = if bytes.is_empty() {
        CreateMeshGroupInviteRequest::default()
    } else {
        parse_json(&bytes)?
    };
    let has_custom_code = body
        .custom_code
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    if has_custom_code {
        state
            .invite_rate_limiter
            .check("mesh_group_custom_invite", &dev.node_id)?;
    }
    let invite = match state
        .store
        .create_mesh_group_invite(&group_id, &dev, &body, Utc::now())
        .await
    {
        Ok(inv) => {
            if has_custom_code {
                state
                    .invite_rate_limiter
                    .clear("mesh_group_custom_invite", &dev.node_id);
            }
            inv
        }
        Err(err) => {
            if has_custom_code {
                state
                    .invite_rate_limiter
                    .record_failure("mesh_group_custom_invite", &dev.node_id);
            }
            return Err(err.into());
        }
    };
    if let Ok(Some(group)) = state.store.get_mesh_group(&group_id, &dev, Utc::now()).await {
        let member_ids: Vec<String> = group.members.into_iter().map(|m| m.node_id).collect();
        notify_mesh_group_changed(&state, &group_id, "invite_updated", &member_ids);
    }
    Ok(Json(invite))
}

pub async fn revoke_mesh_group_invite(
    State(state): State<AppState>,
    Path((group_id, invite_id)): Path<(String, String)>,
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
        .revoke_mesh_group_invite(&group_id, &invite_id, &dev, Utc::now())
        .await?;
    Ok(Json(json!({ "ok": true, "invite_id": invite_id })))
}

pub async fn join_mesh_group(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<MeshGroupView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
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
    let body: JoinMeshGroupRequest = parse_json(&bytes)?;
    if body.code.trim().is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "请输入分组邀请码"));
    }

    state
        .invite_rate_limiter
        .check("mesh_group_join", &dev.node_id)?;

    match state
        .store
        .join_mesh_group_by_code(&body.code, &dev, Utc::now())
        .await
    {
        Ok((group, members)) => {
            state
                .invite_rate_limiter
                .clear("mesh_group_join", &dev.node_id);
            notify_mesh_group_changed(&state, &group.id, "member_joined", &members);
            Ok(Json(group))
        }
        Err(err) => {
            state
                .invite_rate_limiter
                .record_failure("mesh_group_join", &dev.node_id);
            Err(err.into())
        }
    }
}

pub async fn update_mesh_group_member(
    State(state): State<AppState>,
    Path((group_id, target_node_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<MeshGroupMemberView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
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
    let body: UpdateMeshGroupMemberRequest = parse_json(&bytes)?;
    let (member, members) = state
        .store
        .update_mesh_group_member(&group_id, &target_node_id, &dev, body.role, Utc::now())
        .await?;
    notify_mesh_group_changed(&state, &group_id, "member_updated", &members);
    Ok(Json(member))
}

pub async fn remove_mesh_group_member(
    State(state): State<AppState>,
    Path((group_id, target_node_id)): Path<(String, String)>,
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

    let mut affected = state
        .store
        .remove_mesh_group_member(&group_id, &target_node_id, &dev, Utc::now())
        .await?;
    affected.push(target_node_id.clone());
    notify_mesh_group_changed(&state, &group_id, "member_removed", &affected);
    Ok(Json(json!({ "ok": true, "group_id": group_id, "node_id": target_node_id })))
}

// ============================================================================
// Server-Managed Admin Mesh Group API (X-Astmora-Hub-Key)
// ============================================================================

pub async fn admin_list_mesh_groups(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<MeshGroupListResponse>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let groups = state.store.admin_list_mesh_groups(Utc::now()).await?;
    Ok(Json(MeshGroupListResponse { groups }))
}

pub async fn admin_create_mesh_group(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(body): Json<AdminCreateMeshGroupRequest>,
) -> Result<Json<MeshGroupView>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let group = state
        .store
        .admin_create_mesh_group(&body, Utc::now())
        .await?;
    Ok(Json(group))
}

pub async fn admin_add_mesh_group_member(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(body): Json<AdminAddMeshGroupMemberRequest>,
) -> Result<Json<MeshGroupView>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let role = body.role.unwrap_or(MeshGroupRole::Member);
    let (group, members) = state
        .store
        .admin_add_mesh_group_member(&group_id, body.node_id.trim(), role, Utc::now())
        .await?;
    notify_mesh_group_changed(&state, &group.id, "member_joined", &members);
    Ok(Json(group))
}

pub async fn admin_remove_mesh_group_member(
    State(state): State<AppState>,
    Path((group_id, target_node_id)): Path<(String, String)>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let mut affected = state
        .store
        .admin_remove_mesh_group_member(&group_id, &target_node_id, Utc::now())
        .await?;
    affected.push(target_node_id.clone());
    notify_mesh_group_changed(&state, &group_id, "member_removed", &affected);
    Ok(Json(json!({ "ok": true, "group_id": group_id, "node_id": target_node_id })))
}

pub async fn admin_delete_mesh_group(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let former_members = state
        .store
        .admin_delete_mesh_group(&group_id, Utc::now())
        .await?;
    notify_mesh_group_changed(&state, &group_id, "dissolved", &former_members);
    Ok(Json(json!({ "ok": true, "group_id": group_id })))
}

// ============================================================================
// Standalone Remote Control Invites & Sessions (Zero Mesh Discovery)
// ============================================================================

pub async fn get_control_invites(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<ControlInvitesResponse>, ApiError> {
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

    let resp = state.store.get_control_invites(&dev.node_id).await?;
    Ok(Json(resp))
}

pub async fn refresh_control_invite(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<ControlInviteView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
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
    let body: RefreshControlInviteRequest = parse_json(&bytes)?;
    let res = state
        .store
        .refresh_control_invite(&dev.node_id, body.kind, Utc::now())
        .await?;

    // Notify host (in case multiple UI windows/tabs are open) that the invite rotated manually.
    state.bell_hub.notify_node(
        &dev.node_id,
        HubBellEvent::ControlInviteRotated {
            kind: res.invite.kind,
            version: res.invite.version,
            reason: "manual_refresh".into(),
        },
    );

    // If permanent invite was manually refreshed, immediately notify all revoked controllers!
    for (session_id, controller_node_id) in res.revoked_sessions {
        state
            .web_remote
            .revoke_session(&session_id, "permanent_invite_refreshed");
        state.bell_hub.notify_node(
            &controller_node_id,
            HubBellEvent::ControlSessionRevoked {
                session_id,
                reason: "permanent_invite_refreshed".into(),
            },
        );
    }

    Ok(Json(res.invite))
}

pub async fn update_control_invite(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<ControlInviteView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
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
    let body: UpdateControlInviteRequest = parse_json(&bytes)?;
    let res = state
        .store
        .set_control_invite_enabled(&dev.node_id, body.kind, body.enabled, Utc::now())
        .await?;

    state.bell_hub.notify_node(
        &dev.node_id,
        HubBellEvent::ControlInviteRotated {
            kind: res.invite.kind,
            version: res.invite.version,
            reason: if body.enabled {
                "invite_enabled".into()
            } else {
                "invite_disabled".into()
            },
        },
    );

    for (session_id, controller_node_id) in res.revoked_sessions {
        state
            .web_remote
            .revoke_session(&session_id, "permanent_invite_disabled");
        state.bell_hub.notify_node(
            &controller_node_id,
            HubBellEvent::ControlSessionRevoked {
                session_id,
                reason: "permanent_invite_disabled".into(),
            },
        );
    }

    Ok(Json(res.invite))
}

pub async fn redeem_control_invite(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<RedeemControlInviteResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;

    let controller = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &bytes,
    )
    .await?;
    let body: RedeemControlInviteRequest = parse_json(&bytes)?;
    if body.code.trim().is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "请输入远控邀请码"));
    }

    state
        .invite_rate_limiter
        .check("control_invite_redeem", &controller.node_id)?;

    let now = Utc::now();
    let res = match state
        .store
        .redeem_control_invite(&body.code, &controller, now)
        .await
    {
        Ok(r) => {
            state
                .invite_rate_limiter
                .clear("control_invite_redeem", &controller.node_id);
            r
        }
        Err(err) => {
            state
                .invite_rate_limiter
                .record_failure("control_invite_redeem", &controller.node_id);
            return Err(err.into());
        }
    };

    // Push real-time rotation notification to Host A when its one-time code was consumed.
    if let Some(new_ver) = res.rotated_new_version {
        state.bell_hub.notify_node(
            &res.host_device.node_id,
            HubBellEvent::ControlInviteRotated {
                kind: ControlInviteKind::OneTime,
                version: new_ver,
                reason: "consumed".into(),
            },
        );
    }

    let payload = ControlTicketPayload {
        session_id: res.session.session_id.clone(),
        host_node_id: res.host_device.node_id.clone(),
        controller_node_id: controller.node_id.clone(),
        controller_name: controller.name.clone(),
        invite_id: res.invite_id.clone(),
        invite_kind: res.invite_kind,
        invite_version: res.invite_version,
        issued_at: now.timestamp(),
        expires_at: (now + Duration::seconds(CONTROL_TICKET_HANDSHAKE_TTL_SECS)).timestamp(),
    };
    let ticket = sign_control_ticket(&state.signing_key, payload);

    let host_addr = NodeAddrResponse {
        node_id: res.host_endpoint.node_id,
        relay_url: res.host_endpoint.relay_url,
        direct_addrs: res.host_endpoint.direct_addrs,
        updated_at: res.host_endpoint.updated_at.to_rfc3339(),
        expires_at: res.host_endpoint.expires_at.to_rfc3339(),
    };

    Ok(Json(RedeemControlInviteResponse {
        session_id: res.session.session_id,
        host_node_id: res.host_device.node_id,
        host_name: res.host_device.name,
        host_os: res.host_device.os,
        host_arch: res.host_device.arch,
        capabilities: res.host_device.capabilities,
        host_addr,
        invite_kind: res.invite_kind,
        ticket,
    }))
}

pub async fn list_control_sessions(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<ControlSessionsResponse>, ApiError> {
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

    let sessions: Vec<ControlSessionView> = state
        .store
        .list_control_sessions_for_host(&dev.node_id)
        .await?;
    Ok(Json(ControlSessionsResponse { sessions }))
}

pub async fn revoke_control_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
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

    let (host_id, ctrl_id) = state
        .store
        .revoke_control_session(&session_id, &dev.node_id, Utc::now())
        .await?;

    state.web_remote.revoke_session(&session_id, "revoked");
    let peer_to_notify = if dev.node_id == host_id {
        ctrl_id
    } else {
        host_id
    };
    state.bell_hub.notify_node(
        &peer_to_notify,
        HubBellEvent::ControlSessionRevoked {
            session_id: session_id.clone(),
            reason: "revoked".into(),
        },
    );

    Ok(Json(json!({ "ok": true, "session_id": session_id })))
}

// ============================================================================
// Multi-Relay Registry (Peer-Contributed Server Hole-Punching & Relay)
// ============================================================================

fn notify_relays_changed(state: &AppState, reason: &str, targets: &[String]) {
    let mut seen = HashSet::new();
    for nid in targets {
        if seen.insert(nid.as_str()) {
            state.bell_hub.notify_node(
                nid,
                HubBellEvent::RelaysChanged {
                    reason: reason.to_owned(),
                },
            );
        }
    }
}

pub async fn publish_self_relay(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<RelayEndpointView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let client_ip = client_ip_from_extensions(req.extensions());
    let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024)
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
    let body: PublishRelayRequest = parse_json(&bytes)?;

    if body.scope == RelayScope::Global {
        verify_hub_admin_key(&state, &headers, &client_ip)?;
    }
    validate_relay_url_for_hub(&body.relay_url, is_loopback_hub_url(&state.public_hub_url))?;

    let (view, peers) = state
        .store
        .upsert_relay_node(&dev, &body, state.addr_ttl_secs, Utc::now())
        .await?;
    notify_relays_changed(&state, "relay_published", &peers);
    Ok(Json(view))
}

pub async fn delete_self_relay(
    State(state): State<AppState>,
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

    let peers = state.store.delete_relay_node(&dev, Utc::now()).await?;
    notify_relays_changed(&state, "relay_removed", &peers);
    Ok(Json(json!({ "ok": true })))
}

pub async fn list_relays(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<RelayListResponse>, ApiError> {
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

    let now = Utc::now();
    let now_str = now.to_rfc3339();
    let mut relays = Vec::new();
    relays.push(RelayEndpointView {
        node_id: "hub".to_owned(),
        name: "astmora-hub".to_owned(),
        relay_url: state.relay_url.clone(),
        quic_port: state.relay_quic_port,
        quic_cert_der_b64: state.relay_quic_cert_der_b64.clone(),
        scope: RelayScope::Global,
        region: "hub".to_owned(),
        updated_at: now_str.clone(),
        expires_at: now_str,
    });

    let peer_relays = state.store.list_visible_relays_for_node(&dev, now).await?;
    for r in peer_relays {
        if !relays.iter().any(|existing| existing.relay_url == r.relay_url) {
            relays.push(r);
        }
    }
    Ok(Json(RelayListResponse { relays }))
}

pub async fn authorize_relay_peer(
    State(state): State<AppState>,
    Path(target_node_id): Path<String>,
    req: Request,
) -> Result<Json<RelayPeerAuthorizeResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let client_ip = client_ip_from_extensions(req.extensions());

    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let _caller = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &[],
    )
    .await?;

    let active = state
        .store
        .is_device_active(target_node_id.trim())
        .await?;
    Ok(Json(RelayPeerAuthorizeResponse { active }))
}
