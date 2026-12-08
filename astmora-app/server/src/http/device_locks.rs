use std::time::Duration;

use axum::{
    extract::{Extension, Path, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::moralink::{
    is_cli_missing_error, parse_moralink_asset_id, MoraLinkBridge, MORALINK_CLI_MISSING_MSG,
};

use super::{ApiError, AppState};

/// Body for acquiring or refreshing a window-level device lock.
#[derive(Debug, Default, Deserialize)]
pub struct DeviceLockBody {
    /// Session window requesting the lock (defaults to `main`).
    #[serde(default)]
    pub session_id: String,
    /// Agent operating the device (defaults to empty).
    #[serde(default)]
    pub agent_id: String,
    /// Lease TTL in seconds (defaults to 300; values <= 0 fall back to default).
    #[serde(default)]
    pub ttl_secs: Option<i64>,
}

/// Body for releasing a window-level device lock.
#[derive(Debug, Default, Deserialize)]
pub struct DeviceUnlockBody {
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub agent_id: String,
}

fn lock_ttl(body: &DeviceLockBody) -> i64 {
    body.ttl_secs
        .unwrap_or(crate::devices::DEFAULT_DEVICE_LOCK_TTL_SECS)
        .clamp(1, 3600)
}

/// GET /api/devices/{id}/lock — active device lock or null.
pub async fn get_device_lock(
    Path(id): Path<String>,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let info = state
        .devices
        .lock_registry()
        .status(&id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "lock": info })))
}

/// POST /api/devices/{id}/lock — acquire or refresh the exclusive window lock.
pub async fn acquire_device_lock(
    Path(id): Path<String>,
    State(state): State<AppState>,
    Json(body): Json<DeviceLockBody>,
) -> Result<impl IntoResponse, ApiError> {
    let registry = state.devices.lock_registry();
    match registry
        .try_acquire(&id, &body.session_id, &body.agent_id, lock_ttl(&body))
        .await
    {
        Ok(info) => Ok((StatusCode::OK, Json(json!(info))).into_response()),
        Err(err @ crate::devices::DeviceLockError::Conflict { .. }) => {
            if let crate::devices::DeviceLockError::Conflict { holder } = err {
                let payload = json!({ "error": "device_locked", "holder": holder });
                Ok((StatusCode::CONFLICT, Json(payload)).into_response())
            } else {
                unreachable!()
            }
        }
        Err(err) => Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            err.to_string(),
        )),
    }
}

/// DELETE /api/devices/{id}/lock — release the lock held by the requesting session.
pub async fn release_device_lock(
    Path(id): Path<String>,
    State(state): State<AppState>,
    body: Option<Json<DeviceUnlockBody>>,
) -> Result<Json<Value>, ApiError> {
    let (session_id, agent_id) = body
        .map(|Json(b)| (b.session_id, b.agent_id))
        .unwrap_or_default();
    let released = state
        .devices
        .lock_registry()
        .release(&id, &session_id, &agent_id)
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "ok": released, "device": id })))
}

/// GET /api/devices/{id}/status — device presence & live capability snapshot.
///
/// For native WebSocket clients this returns the registry summary (online, connections,
/// last_seen, kind/os/workspace, acp_agents). For MoraLink asset IDs it proxies the remote
/// `device.status` / `node.status` action payload (legacy remote-control bridge).
pub async fn get_device_status(
    Path(id): Path<String>,
    State(state): State<AppState>,
    Extension(moralink): Extension<MoraLinkBridge>,
) -> Result<Json<Value>, ApiError> {
    // 1. Native WebSocket device (non-MoraLink ID): summary snapshot.
    if parse_moralink_asset_id(&id).is_none() {
        if let Some(summary) = state.devices.get(&id)? {
            return Ok(Json(json!({
                "id": summary.id,
                "online": summary.online,
                "connections": summary.connections,
                "kind": summary.kind,
                "client_type": summary.client_type,
                "name": summary.name,
                "device_address": summary.device_address,
                "hands": summary.hands,
                "full_disk": summary.full_disk,
                "os": summary.os,
                "workspace": summary.workspace,
                "acp_agents": summary.acp_agents,
                "last_seen": summary.last_seen,
                "lastSeen": summary.last_seen,
                "created_at": summary.created_at,
            })));
        }
        return Err(ApiError::new(StatusCode::NOT_FOUND, "device_not_found"));
    }

    // 2. MoraLink asset: proxy remote status payload.
    let Some(asset_id) = parse_moralink_asset_id(&id) else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "device_status_unsupported",
        ));
    };
    if !moralink.is_cli_available() {
        return Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            MORALINK_CLI_MISSING_MSG,
        ));
    }
    if !moralink.is_enabled() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "moralink_disabled"));
    }
    let asset = moralink
        .get_asset(asset_id)
        .await
        .map_err(|e| {
            if is_cli_missing_error(&e) {
                ApiError::new(StatusCode::NOT_IMPLEMENTED, MORALINK_CLI_MISSING_MSG)
            } else {
                ApiError::new(StatusCode::BAD_GATEWAY, e)
            }
        })?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "device_not_found"))?;
    if !asset.online {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "device_offline",
        ));
    }
    let action = if asset.is_phone_or_tablet() {
        "device.status"
    } else {
        "node.status"
    };
    let result = moralink
        .invoke_action(asset_id, action, json!({}), false, Duration::from_secs(10))
        .await
        .map_err(|e| {
            if is_cli_missing_error(&e) {
                ApiError::new(StatusCode::NOT_IMPLEMENTED, MORALINK_CLI_MISSING_MSG)
            } else {
                ApiError::new(StatusCode::BAD_GATEWAY, e)
            }
        })?;
    let payload = decorate_moralink_status(&result, &id);
    Ok(Json(payload))
}

fn decorate_moralink_status(result: &Value, device_id: &str) -> Value {
    let mut payload = result.clone();
    if let Some(obj) = payload.as_object_mut() {
        let now = Utc::now().to_rfc3339();
        obj.entry("id".to_owned())
            .or_insert_with(|| json!(device_id));
        obj.entry("online".to_owned())
            .or_insert_with(|| json!(true));
        let last_seen = obj
            .get("lastSeen")
            .and_then(Value::as_str)
            .or_else(|| obj.get("last_seen").and_then(Value::as_str))
            .map(ToOwned::to_owned);
        obj.entry("lastSeen".to_owned())
            .or_insert_with(|| json!(last_seen.clone().unwrap_or_else(|| now.clone())));
        obj.entry("last_seen".to_owned())
            .or_insert_with(|| json!(last_seen.unwrap_or(now)));
    }
    payload
}
