use axum::{
    extract::{Extension, Path, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

use crate::{
    config::{ConfigStore, UpsertConfigItem},
    devices::DeviceError,
    mesh::{parse_mesh_node_id, MeshManager, MESH_DEVICE_PREFIX},
    moralink::{
        is_cli_missing_error, parse_moralink_asset_id, MoraLinkBridge, MORALINK_CLI_MISSING_MSG,
    },
};

use super::{ApiError, AppState};

pub const CONFIG_KEY_WORK_CLIENT_ID: &str = "ASTMORA_WORK_CLIENT_ID";

impl From<DeviceError> for ApiError {
    fn from(err: DeviceError) -> Self {
        let status = match &err {
            DeviceError::NotFound => StatusCode::NOT_FOUND,
            DeviceError::Online => StatusCode::CONFLICT,
            DeviceError::InvalidName => StatusCode::BAD_REQUEST,
            DeviceError::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self::new(status, err.to_string())
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct RenameDeviceBody {
    #[serde(default)]
    pub name: String,
}

pub fn active_work_client_id(config: &ConfigStore) -> Option<String> {
    let (items, _) = config.list_views(None).ok()?;
    items
        .into_iter()
        .find(|i| i.key == CONFIG_KEY_WORK_CLIENT_ID && i.enabled)
        .map(|i| i.value.trim().to_owned())
        .filter(|s| !s.is_empty())
}

pub async fn list_devices(
    State(state): State<AppState>,
    Extension(mesh): Extension<MeshManager>,
) -> Result<Json<Value>, ApiError> {
    let native = state.devices.list()?;
    let mut devices: Vec<Value> = native
        .into_iter()
        .filter_map(|d| serde_json::to_value(d).ok())
        .collect();

    for node in mesh.cached_remote_workbench_nodes() {
        let workspace = mesh.cached_workspace(&node.node_id);
        let acp_agents = mesh.cached_acp_agents(&node.node_id);
        devices.push(json!({
            "id": format!("{MESH_DEVICE_PREFIX}{}", node.node_id),
            "client_type": "mesh",
            "kind": "mesh",
            "name": if node.name.trim().is_empty() { node.node_id.clone() } else { node.name.clone() },
            "device_address": format!("mesh://{}", &node.node_id[..node.node_id.len().min(12)]),
            "online": node.online,
            "connections": if node.online { 1 } else { 0 },
            "hands": true,
            "full_disk": true,
            "os": (!node.os.trim().is_empty()).then_some(node.os),
            "workspace": workspace,
            "acp_agents": acp_agents,
            "mesh_node_id": node.node_id,
            "last_seen": node.last_seen_at,
            "created_at": node.last_seen_at,
            "source": "mesh",
        }));
    }

    Ok(Json(json!({ "devices": devices })))
}

pub async fn get_device_status(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Extension(moralink): Extension<MoraLinkBridge>,
    Extension(mesh): Extension<MeshManager>,
) -> Result<Json<Value>, ApiError> {
    if let Some(node_id) = parse_mesh_node_id(&id) {
        let node = mesh.cached_node(node_id);
        let live_info = mesh.fetch_remote_info(node_id).await.ok();
        if node.is_none() && live_info.is_none() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "device_not_found"));
        }
        let online = live_info.is_some() || node.as_ref().is_some_and(|n| n.online);
        let name = node
            .as_ref()
            .map(|n| n.name.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| node_id.to_owned());
        let os = live_info
            .as_ref()
            .and_then(|v| v.get("os").and_then(Value::as_str).map(ToOwned::to_owned))
            .or_else(|| {
                node.as_ref()
                    .map(|n| n.os.clone())
                    .filter(|s| !s.is_empty())
            });
        let workspace = live_info
            .as_ref()
            .and_then(|v| {
                v.get("workspace")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            })
            .or_else(|| mesh.cached_workspace(node_id));
        let acp_agents = mesh.cached_acp_agents(node_id);
        let last_seen = node
            .as_ref()
            .map(|n| n.last_seen_at.clone())
            .unwrap_or_default();
        return Ok(Json(json!({
            "id": id,
            "online": online,
            "connections": if online { 1 } else { 0 },
            "kind": "mesh",
            "client_type": "mesh",
            "source": "mesh",
            "name": name,
            "device_address": format!("mesh://{}", &node_id[..node_id.len().min(12)]),
            "hands": true,
            "full_disk": true,
            "os": os,
            "workspace": workspace,
            "acp_agents": acp_agents,
            "mesh_node_id": node_id,
            "last_seen": last_seen,
            "lastSeen": last_seen,
        })));
    }
    // Native WebSocket clients: return presence & capability summary from the registry.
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
                "mesh_node_id": summary.mesh_node_id,
                "last_seen": summary.last_seen,
                "lastSeen": summary.last_seen,
                "created_at": summary.created_at,
            })));
        }
        return Err(ApiError::new(StatusCode::NOT_FOUND, "device_not_found"));
    }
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
    Ok(Json(result))
}

pub async fn rename_device(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<RenameDeviceBody>,
) -> Result<Json<Value>, ApiError> {
    if parse_mesh_node_id(&id).is_some() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Mesh 节点名称由对端设备自身维护，请在对端节点设置设备名",
        ));
    }
    if parse_moralink_asset_id(&id).is_some() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "MoraLink 设备请在 MoraLink 控制台改名",
        ));
    }
    let updated = state.devices.rename(&id, &body.name)?;
    Ok(Json(
        serde_json::to_value(updated).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn forget_device(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if parse_mesh_node_id(&id).is_some() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Mesh 节点由 Astmora Mesh 信任环统一管理，请在 Mesh 设置中管理授权",
        ));
    }
    if parse_moralink_asset_id(&id).is_some() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "MoraLink 设备由 MoraLink 服务端统一管理",
        ));
    }
    state.devices.forget(&id)?;
    Ok(Json(json!({ "ok": true, "deleted": true })))
}

pub async fn set_work_client(
    State(state): State<AppState>,
    Extension(moralink): Extension<MoraLinkBridge>,
    Extension(mesh): Extension<MeshManager>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "client_id_empty"));
    }
    if let Some(node_id) = parse_mesh_node_id(trimmed) {
        let found = if mesh.cached_node(node_id).is_some() {
            true
        } else {
            mesh.list_nodes()
                .await
                .map(|list| list.iter().any(|n| n.node_id.eq_ignore_ascii_case(node_id)))
                .unwrap_or(false)
        };
        if !found {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "client_not_found"));
        }
    } else if let Some(asset_id) = parse_moralink_asset_id(trimmed) {
        if !moralink.is_cli_available() {
            return Err(ApiError::new(
                StatusCode::NOT_IMPLEMENTED,
                MORALINK_CLI_MISSING_MSG,
            ));
        }
        if !moralink.is_enabled() {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, "moralink_disabled"));
        }
        let exists = moralink
            .get_asset(asset_id)
            .await
            .map_err(|e| {
                if is_cli_missing_error(&e) {
                    ApiError::new(StatusCode::NOT_IMPLEMENTED, MORALINK_CLI_MISSING_MSG)
                } else {
                    ApiError::new(StatusCode::BAD_GATEWAY, e)
                }
            })?
            .is_some();
        if !exists {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "client_not_found"));
        }
    } else if state.devices.get(trimmed)?.is_none() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "client_not_found"));
    }

    state
        .config
        .upsert_item(UpsertConfigItem {
            key: CONFIG_KEY_WORK_CLIENT_ID.to_owned(),
            value: trimmed.to_owned(),
            category: Some("plugins".to_owned()),
            description: Some("当前默认工作客户端（本地节点或 MoraLink 设备 ID）".to_owned()),
            is_secret: Some(false),
            inject_env: Some(false),
            enabled: Some(true),
            preserve_secret_if_empty: true,
        })
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(json!({ "ok": true, "work_client": trimmed })))
}

pub async fn clear_work_client(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let _ = state.config.delete_item(CONFIG_KEY_WORK_CLIENT_ID);
    Ok(Json(json!({ "ok": true, "work_client": Value::Null })))
}

pub async fn forget_client(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if parse_mesh_node_id(&id).is_some() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Mesh 节点由 Astmora Mesh 信任环统一管理",
        ));
    }
    if parse_moralink_asset_id(&id).is_some() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "MoraLink 设备由 MoraLink 服务端管理",
        ));
    }
    match state.devices.forget(&id) {
        Ok(()) => Ok(Json(json!({ "ok": true, "deleted": true }))),
        Err(DeviceError::Online) => Err(ApiError::new(StatusCode::CONFLICT, "client_online")),
        Err(DeviceError::NotFound) => Err(ApiError::new(StatusCode::NOT_FOUND, "client_not_found")),
        Err(err) => Err(err.into()),
    }
}
