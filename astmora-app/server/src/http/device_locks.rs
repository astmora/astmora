use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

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
/// Returns the registry summary (online, connections, last_seen, kind/os/workspace, acp_agents)
/// for native WebSocket clients.
pub async fn get_device_status(
    Path(id): Path<String>,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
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
    Err(ApiError::new(StatusCode::NOT_FOUND, "device_not_found"))
}
