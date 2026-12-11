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
    http::{device_to_view, parse_json, path_and_query_from_req, ApiError, AppState},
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
            if q.len() >= INVITE_RATE_LIMIT_MAX_FAILURES {
                return Err(ApiError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "邀请码尝试次数过多，请稍后再试",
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

fn require_hub_admin_key(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    let Some(expected) = state.admin_key.as_deref().or(state.access_key.as_deref()) else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "hub admin api requires admin_key or access_key to be configured on server",
        ));
    };
    let provided = headers
        .get(HEADER_HUB_KEY)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("");
    if provided.is_empty() || !constant_time_eq_secret(provided, expected) {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "missing or invalid X-Astmora-Hub-Key",
        ));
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

    Ok(Json(device_to_view(updated)))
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
    let invite = state
        .store
        .create_mesh_group_invite(&group_id, &dev, &body, Utc::now())
        .await?;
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
    headers: HeaderMap,
) -> Result<Json<MeshGroupListResponse>, ApiError> {
    require_hub_admin_key(&state, &headers)?;
    let groups = state.store.admin_list_mesh_groups(Utc::now()).await?;
    Ok(Json(MeshGroupListResponse { groups }))
}

pub async fn admin_create_mesh_group(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<AdminCreateMeshGroupRequest>,
) -> Result<Json<MeshGroupView>, ApiError> {
    require_hub_admin_key(&state, &headers)?;
    let group = state
        .store
        .admin_create_mesh_group(&body, Utc::now())
        .await?;
    Ok(Json(group))
}

pub async fn admin_add_mesh_group_member(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<AdminAddMeshGroupMemberRequest>,
) -> Result<Json<MeshGroupView>, ApiError> {
    require_hub_admin_key(&state, &headers)?;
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
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_hub_admin_key(&state, &headers)?;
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
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_hub_admin_key(&state, &headers)?;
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

    for (session_id, controller_node_id) in res.revoked_sessions {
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
        require_hub_admin_key(&state, &headers)?;
    }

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

    require_hub_admin_key(&state, &headers)?;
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
