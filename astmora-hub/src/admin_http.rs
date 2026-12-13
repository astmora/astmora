use std::collections::HashSet;

use astmora_mesh::proto::{HubBellEvent, HEADER_HUB_KEY};
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    Json,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    auth::{constant_time_eq_secret, extract_bearer_token},
    http::{ApiError, AppState},
    mesh_groups_http::notify_mesh_group_changed,
    store::AdminRelayView,
};

const ADMIN_UI_HTML: &str = include_str!("admin_ui.html");

/// Serves the embedded single-file Astmora Hub Admin Console (`/admin`).
/// The HTML shell contains zero secrets; all data APIs require `X-Astmora-Hub-Key`.
pub async fn serve_admin_ui() -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        Html(ADMIN_UI_HTML),
    )
        .into_response()
}

fn verify_admin_access(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    state.invite_rate_limiter.check("hub_admin", "admin_api")?;

    let Some(expected) = state.admin_key.as_deref().or(state.access_key.as_deref()) else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Hub 尚未配置 ASTMORA_HUB_ADMIN_KEY 或 ASTMORA_HUB_KEY，管理接口已禁用",
        ));
    };

    let bearer = extract_bearer_token(headers);
    let provided = headers
        .get(HEADER_HUB_KEY)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| bearer.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("");

    if provided.is_empty() || !constant_time_eq_secret(provided, expected) {
        state
            .invite_rate_limiter
            .record_failure("hub_admin", "admin_api");
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "管理密钥无效（请检查 ASTMORA_HUB_ADMIN_KEY）",
        ));
    }

    state.invite_rate_limiter.clear("hub_admin", "admin_api");
    Ok(())
}

fn notify_relays_changed_nodes(state: &AppState, reason: &str, targets: &[String]) {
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

pub async fn admin_overview(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers)?;
    let now = Utc::now();
    let (accounts, devices, edge_relays, groups, control_sessions) = tokio::try_join!(
        state.store.admin_list_accounts(now),
        state.store.admin_list_devices(now),
        state.store.admin_list_relays(now),
        state.store.admin_list_mesh_groups(now),
        state.store.admin_list_control_sessions(now),
    )?;

    let registered_accounts = accounts.iter().filter(|a| a.auth_kind == "password").count();
    let disabled_accounts = accounts.iter().filter(|a| a.disabled_at.is_some()).count();
    let online_devices = devices.iter().filter(|d| d.online).count();
    let revoked_devices = devices.iter().filter(|d| d.revoked_at.is_some()).count();
    let exit_nodes_online = devices.iter().filter(|d| d.online && d.advertise_exit).count();
    let exit_nodes_total = devices
        .iter()
        .filter(|d| d.revoked_at.is_none() && d.advertise_exit)
        .count();
    let edge_relays_online = edge_relays.iter().filter(|r| r.online).count();
    let active_control_sessions = control_sessions
        .iter()
        .filter(|s| s.status == "active")
        .count();

    Ok(Json(json!({
        "server_time": now.to_rfc3339(),
        "hub": {
            "public_hub_url": state.public_hub_url,
            "relay_url": state.relay_url,
            "relay_quic_port": state.relay_quic_port,
            "allow_register": state.allow_register,
            "allow_anonymous_enroll": state.allow_anonymous_enroll,
            "addr_ttl_secs": state.addr_ttl_secs,
        },
        "stats": {
            "total_accounts": accounts.len(),
            "registered_accounts": registered_accounts,
            "disabled_accounts": disabled_accounts,
            "total_devices": devices.len(),
            "online_devices": online_devices,
            "revoked_devices": revoked_devices,
            "exit_nodes_online": exit_nodes_online,
            "exit_nodes_total": exit_nodes_total,
            "total_groups": groups.len(),
            "edge_relays_online": edge_relays_online,
            "edge_relays_total": edge_relays.len(),
            "total_relays_online": edge_relays_online + 1,
            "active_control_sessions": active_control_sessions,
        }
    })))
}

pub async fn admin_list_accounts(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers)?;
    let accounts = state.store.admin_list_accounts(Utc::now()).await?;
    Ok(Json(json!({ "accounts": accounts })))
}

#[derive(Debug, Deserialize)]
pub struct AdminDisableAccountRequest {
    pub disabled: bool,
}

pub async fn admin_set_account_disabled(
    State(state): State<AppState>,
    Path(account_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<AdminDisableAccountRequest>,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers)?;
    let now = Utc::now();
    let (account, affected_nodes) = state
        .store
        .admin_set_account_disabled(&account_id, body.disabled, now)
        .await?;
    let action = if body.disabled {
        "admin_disable_account"
    } else {
        "admin_enable_account"
    };
    let _ = state
        .store
        .write_audit_log(
            None,
            action,
            &account.id,
            json!({ "handle": account.handle, "disabled": body.disabled }),
        )
        .await;
    if body.disabled {
        for nid in &affected_nodes {
            state.bell_hub.notify_node(
                nid,
                HubBellEvent::MeshGroupChanged {
                    group_id: account.default_group_id.clone().unwrap_or_default(),
                    reason: "account_disabled".into(),
                },
            );
        }
    }
    Ok(Json(json!({ "ok": true, "account": account })))
}

pub async fn admin_list_devices(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers)?;
    let devices = state.store.admin_list_devices(Utc::now()).await?;
    Ok(Json(json!({ "devices": devices })))
}

pub async fn admin_revoke_device(
    State(state): State<AppState>,
    Path(node_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers)?;
    let now = Utc::now();
    let (relay_peers, was_relay) = state.store.admin_revoke_device(&node_id, now).await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin_revoke_device",
            &node_id,
            json!({ "was_relay": was_relay }),
        )
        .await;
    if was_relay {
        notify_relays_changed_nodes(&state, "relay_removed", &relay_peers);
    }
    Ok(Json(json!({ "ok": true, "node_id": node_id, "revoked": true })))
}

pub async fn admin_restore_device(
    State(state): State<AppState>,
    Path(node_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers)?;
    state.store.admin_restore_device(&node_id).await?;
    let _ = state
        .store
        .write_audit_log(None, "admin_restore_device", &node_id, json!({}))
        .await;
    Ok(Json(json!({ "ok": true, "node_id": node_id, "revoked": false })))
}

pub async fn admin_delete_device(
    State(state): State<AppState>,
    Path(node_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers)?;
    let (affected_groups, relay_peers) = state.store.admin_delete_device(&node_id).await?;
    let _ = state
        .store
        .write_audit_log(None, "admin_delete_device", &node_id, json!({}))
        .await;
    for (gid, members) in affected_groups {
        notify_mesh_group_changed(&state, &gid, "member_removed", &members);
    }
    if !relay_peers.is_empty() {
        notify_relays_changed_nodes(&state, "relay_removed", &relay_peers);
    }
    Ok(Json(json!({ "ok": true, "node_id": node_id, "deleted": true })))
}

pub async fn admin_set_device_mesh_ip(
    State(state): State<AppState>,
    Path(node_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<astmora_mesh::proto::SetDeviceMeshIpRequest>,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers)?;
    let (updated, swapped) = state
        .store
        .set_device_mesh_ip(&node_id, &body.mesh_ip, body.swap, None)
        .await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin_set_device_mesh_ip",
            &node_id,
            json!({
                "mesh_ip": updated.mesh_ip,
                "swapped_node_id": swapped.as_ref().map(|d| &d.node_id),
            }),
        )
        .await;
    let mut notify_targets = vec![updated.node_id.clone()];
    if let Some(ref s) = swapped {
        notify_targets.push(s.node_id.clone());
    }
    if let Ok(devs) = state.store.admin_list_devices(Utc::now()).await {
        for d in devs {
            if d.online && d.revoked_at.is_none() {
                notify_targets.push(d.node_id);
            }
        }
    }
    notify_relays_changed_nodes(&state, "mesh_ip_updated", &notify_targets);
    Ok(Json(json!({
        "ok": true,
        "node_id": updated.node_id,
        "mesh_ip": updated.mesh_ip,
        "swapped_node_id": swapped.as_ref().map(|d| &d.node_id),
        "swapped_mesh_ip": swapped.as_ref().and_then(|d| d.mesh_ip.as_ref()),
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct AdminCompactIpsBody {
    #[serde(default)]
    pub account_id: Option<String>,
}

pub async fn admin_compact_mesh_ips(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<AdminCompactIpsBody>>,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers)?;
    let account_id = body
        .and_then(|b| b.0.account_id)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let changes = state.store.compact_mesh_ips(account_id.as_deref()).await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin_compact_mesh_ips",
            account_id.as_deref().unwrap_or("*"),
            json!({ "updated_count": changes.len() }),
        )
        .await;
    if !changes.is_empty() {
        let mut notify_targets: Vec<String> = changes.iter().map(|c| c.node_id.clone()).collect();
        if let Ok(devs) = state.store.admin_list_devices(Utc::now()).await {
            for d in devs {
                if d.online && d.revoked_at.is_none() {
                    notify_targets.push(d.node_id);
                }
            }
        }
        notify_relays_changed_nodes(&state, "mesh_ip_compacted", &notify_targets);
    }
    Ok(Json(json!({
        "ok": true,
        "updated_count": changes.len(),
        "changes": changes,
    })))
}

pub async fn admin_list_relays(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers)?;
    let now = Utc::now();
    let mut relays = Vec::new();
    // Always show the Hub's built-in primary relay first.
    relays.push(AdminRelayView {
        node_id: "hub-builtin".into(),
        name: "Hub 内置主中继".into(),
        mesh_ip: None,
        relay_url: state.relay_url.clone(),
        quic_port: state.relay_quic_port,
        scope: "global".into(),
        region: "hub-primary".into(),
        updated_at: now.to_rfc3339(),
        expires_at: "permanent".into(),
        online: true,
        advertise_exit: false,
        is_builtin: true,
    });
    let edge = state.store.admin_list_relays(now).await?;
    relays.extend(edge);
    Ok(Json(json!({ "relays": relays })))
}

pub async fn admin_evict_relay(
    State(state): State<AppState>,
    Path(node_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers)?;
    let peers = state.store.admin_evict_relay(&node_id).await?;
    let _ = state
        .store
        .write_audit_log(None, "admin_evict_relay", &node_id, json!({}))
        .await;
    notify_relays_changed_nodes(&state, "relay_removed", &peers);
    Ok(Json(json!({ "ok": true, "node_id": node_id, "evicted": true })))
}

pub async fn admin_rotate_mesh_group_invite(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers)?;
    let now = Utc::now();
    let (invite, members) = state
        .store
        .admin_rotate_mesh_group_invite(&group_id, now)
        .await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin_rotate_group_invite",
            &group_id,
            json!({ "invite_id": invite.id }),
        )
        .await;
    notify_mesh_group_changed(&state, &group_id, "invite_rotated", &members);
    Ok(Json(json!({ "ok": true, "invite": invite })))
}

pub async fn admin_list_control_sessions(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers)?;
    let sessions = state.store.admin_list_control_sessions(Utc::now()).await?;
    Ok(Json(json!({ "sessions": sessions })))
}

pub async fn admin_revoke_control_session(
    State(state): State<AppState>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers)?;
    let now = Utc::now();
    let (host_id, ctrl_id) = state
        .store
        .admin_revoke_control_session(&session_id, now)
        .await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin_revoke_control_session",
            &session_id,
            json!({ "host_node_id": host_id, "controller_node_id": ctrl_id }),
        )
        .await;
    for target in [host_id, ctrl_id] {
        state.bell_hub.notify_node(
            &target,
            HubBellEvent::ControlSessionRevoked {
                session_id: session_id.clone(),
                reason: "admin_revoked".into(),
            },
        );
    }
    Ok(Json(json!({ "ok": true, "session_id": session_id })))
}

#[derive(Debug, Deserialize)]
pub struct AuditLogQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

pub async fn admin_list_audit_logs(
    State(state): State<AppState>,
    Query(q): Query<AuditLogQuery>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_admin_access(&state, &headers)?;
    let limit = q.limit.unwrap_or(100);
    let logs = state.store.admin_list_audit_logs(limit).await?;
    Ok(Json(json!({ "logs": logs })))
}
