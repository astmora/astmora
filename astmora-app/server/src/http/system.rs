use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Extension, Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    mesh::MeshManager,
    web_access::ServerWebAccess,
};

use super::{devices, AppState};

pub(super) async fn health(State(state): State<AppState>) -> Json<Value> {
    let st = state.runtime.runtime_status();
    Json(json!({
        "ok": true,
        "service": "astmora-next-server",
        "env": crate::launcher::resolve_runtime_env(),
        "version": st.version,
        "git_sha": st.git_sha,
        "pid": st.pid,
    }))
}

pub(super) async fn ready(State(state): State<AppState>) -> Response {
    let st = state.runtime.runtime_status();
    let db_ok = state
        .shared_db
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .query_row("SELECT 1", [], |r| r.get::<_, i64>(0))
        .map(|v| v == 1)
        .unwrap_or(false);
    let is_ready = db_ok && !st.draining;
    let status = if is_ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        status,
        Json(json!({
            "ok": is_ready,
            "service": "astmora-next-server",
            "db": if db_ok { "ok" } else { "error" },
            "draining": st.draining,
            "active_turns": st.active_turns,
        })),
    )
        .into_response()
}

pub(super) async fn prometheus_metrics(State(state): State<AppState>) -> Response {
    let st = state.runtime.runtime_status();
    let db_ready = if state
        .shared_db
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .query_row("SELECT 1", [], |r| r.get::<_, i64>(0))
        .map(|v| v == 1)
        .unwrap_or(false)
    {
        1
    } else {
        0
    };
    let draining = if st.draining { 1 } else { 0 };
    let body = format!(
        "# HELP astmora_server_up Whether astmora-server is running.\n\
         # TYPE astmora_server_up gauge\n\
         astmora_server_up 1\n\
         # HELP astmora_server_db_ready Whether shared SQLite DB passed health check.\n\
         # TYPE astmora_server_db_ready gauge\n\
         astmora_server_db_ready {db_ready}\n\
         # HELP astmora_server_draining Whether server is draining for upgrade/shutdown.\n\
         # TYPE astmora_server_draining gauge\n\
         astmora_server_draining {draining}\n\
         # HELP astmora_server_active_turns Number of in-flight agent turns.\n\
         # TYPE astmora_server_active_turns gauge\n\
         astmora_server_active_turns {}\n\
         # HELP astmora_server_active_forks Number of active fork sub-windows.\n\
         # TYPE astmora_server_active_forks gauge\n\
         astmora_server_active_forks {}\n\
         # HELP astmora_server_active_background_jobs Number of active background jobs.\n\
         # TYPE astmora_server_active_background_jobs gauge\n\
         astmora_server_active_background_jobs {}\n\
         # HELP astmora_server_process_panics_total Observed process panics since start.\n\
         # TYPE astmora_server_process_panics_total counter\n\
         astmora_server_process_panics_total {}\n",
        st.active_turns, st.active_forks, st.active_background_jobs, st.panic_count
    );
    (
        StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        body,
    )
        .into_response()
}

/// `GET /` on the main API listener. The Web UI is served by the dedicated Web
/// Access listener (default :3000); browsers opening the API port get this
/// friendly JSON pointer instead of a bare 404.
pub(super) async fn api_root_hint(Extension(web_access): Extension<ServerWebAccess>) -> Json<Value> {
    let view = web_access.state_view(false).await;
    Json(json!({
        "service": "astmora-next-server",
        "message": "这是 Astmora 的 API 端口；Web 工作台由独立的 Web Access 监听器伺服。",
        "web": {
            "enabled": view.enabled,
            "running": view.running,
            "port": view.port,
            "url": format!("http://127.0.0.1:{}", view.port),
            "urls": view.urls,
        },
        "health": "/health",
        "hint": if view.running {
            "在浏览器打开 http://127.0.0.1:{port} 即可进入 Web 工作台".replace("{port}", &view.port.to_string())
        } else if crate::web_access::web_access_env_disabled() {
            "Web 工作台已被 ASTMORA_WEB_ACCESS=0 关闭；移除该环境变量或设为 1 后重启即可开启".to_owned()
        } else {
            "Web 工作台未运行；可在本机执行 `astmora web on` 开启（或检查启动日志中的端口占用告警）".to_owned()
        },
    }))
}

pub(super) async fn runtime_status(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "status": state.runtime.runtime_status(),
    }))
}

fn default_drain_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub(super) struct RuntimeDrainBody {
    #[serde(default = "default_drain_true")]
    draining: bool,
}

pub(super) async fn set_runtime_drain(
    State(state): State<AppState>,
    body: Option<Json<RuntimeDrainBody>>,
) -> Json<Value> {
    let draining = body.map(|Json(b)| b.draining).unwrap_or(true);
    let status = state.runtime.set_draining(draining);
    tracing::info!(
        draining,
        idle_for_upgrade = status.idle_for_upgrade,
        active_turns = status.active_turns,
        "updated runtime drain state"
    );
    Json(json!({
        "ok": true,
        "status": status,
    }))
}

fn normalize_client_device_name(raw: &str) -> String {
    let mut s = raw.trim().to_owned();
    loop {
        let trimmed = s.trim_end();
        let next = if let Some(v) = trimmed.strip_suffix("桌面端") {
            v
        } else if trimmed.to_ascii_lowercase().ends_with("(mesh)") {
            &trimmed[..trimmed.len() - 6]
        } else if trimmed.ends_with("（Mesh）") || trimmed.ends_with("（mesh）") {
            &trimmed[..trimmed.len() - "（Mesh）".len()]
        } else {
            break;
        };
        s = next.trim_end().to_owned();
    }
    s.to_ascii_lowercase()
}

fn row_available_acp_count(row: &Value) -> usize {
    row.get("acp_agents")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|item| item.get("available").and_then(Value::as_bool) == Some(true))
                .count()
        })
        .unwrap_or(0)
}

pub(super) fn merge_mesh_client_into_clients(
    clients: &mut Vec<Value>,
    mesh_row: Value,
    active_work: Option<&str>,
) {
    let mesh_client_id = mesh_row.get("id").and_then(Value::as_str).unwrap_or_default();
    let mesh_node_id = mesh_row
        .get("mesh_node_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mesh_name = mesh_row.get("name").and_then(Value::as_str).unwrap_or_default();
    let mesh_os = mesh_row.get("os").and_then(Value::as_str).unwrap_or_default();
    let mesh_online = mesh_row.get("online").and_then(Value::as_bool) == Some(true);
    let mesh_acp_count = row_available_acp_count(&mesh_row);
    let norm_mesh = normalize_client_device_name(mesh_name);

    let is_active_mesh_work = !mesh_client_id.is_empty() && active_work == Some(mesh_client_id);
    if !is_active_mesh_work {
        if let Some(existing) = clients.iter_mut().find(|existing| {
            if existing.get("online").and_then(Value::as_bool) != Some(true) {
                return false;
            }
            let ex_id = existing.get("id").and_then(Value::as_str).unwrap_or_default();
            let ex_mesh_id = existing
                .get("mesh_node_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !mesh_node_id.is_empty() && (ex_mesh_id == mesh_node_id || ex_id == mesh_node_id) {
                return true;
            }
            if norm_mesh.is_empty() {
                return false;
            }
            let ex_name = existing.get("name").and_then(Value::as_str).unwrap_or_default();
            if normalize_client_device_name(ex_name) != norm_mesh {
                return false;
            }
            let ex_os = existing.get("os").and_then(Value::as_str).unwrap_or_default();
            ex_os.is_empty() || mesh_os.is_empty() || ex_os.eq_ignore_ascii_case(mesh_os)
        }) {
            let ex_id = existing.get("id").and_then(Value::as_str).unwrap_or_default();
            let ex_is_active_work = !ex_id.is_empty() && active_work == Some(ex_id);
            let ex_acp_count = row_available_acp_count(existing);
            let mesh_has_hands = mesh_row.get("hands").and_then(Value::as_bool) == Some(true);
            let ex_has_hands = existing.get("hands").and_then(Value::as_bool) == Some(true);

            // Never paste mesh `acp_agents` onto a native client row because native IDs route
            // through `DeviceHub` rather than `MeshManager`. If the online Mesh row exposes more
            // available ACP agents (and preserves hands capability when needed) and the native row
            // is not pinned as `active_work`, promote the Mesh row as the canonical entry.
            if mesh_online && mesh_acp_count > ex_acp_count && (!ex_has_hands || mesh_has_hands) {
                if !ex_is_active_work {
                    *existing = mesh_row;
                    return;
                }
                if ex_acp_count == 0 {
                    clients.push(mesh_row);
                    return;
                }
            }

            if let Some(obj) = existing.as_object_mut() {
                let missing_mesh_id = obj
                    .get("mesh_node_id")
                    .and_then(Value::as_str)
                    .map(str::is_empty)
                    .unwrap_or(true);
                if missing_mesh_id && !mesh_node_id.is_empty() {
                    obj.insert("mesh_node_id".to_owned(), Value::String(mesh_node_id.to_owned()));
                }
            }
            return;
        }
    }

    clients.push(mesh_row);
}

pub(super) async fn list_clients(
    State(state): State<AppState>,
    Extension(mesh): Extension<MeshManager>,
) -> Json<Value> {
    let active_work = devices::active_work_client_id(&state.config);
    let native_devices = state.devices.list().unwrap_or_default();
    let mut clients: Vec<Value> = native_devices
        .into_iter()
        .filter(|d| {
            d.hands
                || !d.acp_agents.is_empty()
                || matches!(d.kind.as_str(), "cli" | "desktop")
                || matches!(d.client_type.as_str(), "cli" | "desktop")
        })
        .map(|d| {
            let is_work = active_work.as_deref() == Some(d.id.as_str());
            json!({
                "id": d.id,
                "kind": d.kind,
                "role": if d.hands { "hands" } else { "acp" },
                "name": d.name,
                "workspace": d.workspace.unwrap_or_default(),
                "address": d.device_address,
                "os": d.os.unwrap_or_default(),
                "online": d.online,
                "connections": d.connections,
                "hands": d.hands,
                "acp_agents": d.acp_agents,
                "mesh_node_id": d.mesh_node_id,
                "last_seen": d.last_seen,
                "created_at": d.created_at,
                "work": is_work,
                "source": "native",
            })
        })
        .collect();

    for node in mesh.cached_remote_workbench_nodes() {
        let client_id = format!("{}{}", crate::mesh::MESH_DEVICE_PREFIX, node.node_id);
        let is_work = active_work.as_deref() == Some(client_id.as_str());
        let workspace = mesh.cached_workspace(&node.node_id).unwrap_or_default();
        let acp_agents = mesh.cached_acp_agents(&node.node_id);
        let mesh_row = json!({
            "id": client_id,
            "kind": "mesh",
            "role": "hands",
            "name": if node.name.trim().is_empty() { node.node_id.clone() } else { node.name.clone() },
            "workspace": workspace,
            "address": format!("mesh://{}", &node.node_id[..node.node_id.len().min(12)]),
            "os": node.os,
            "online": node.online,
            "connections": if node.online { 1 } else { 0 },
            "hands": true,
            "fs_hands": true,
            "shell_hands": true,
            "acp_agents": acp_agents,
            "mesh_node_id": node.node_id,
            "last_seen": node.last_seen_at,
            "created_at": node.last_seen_at,
            "work": is_work,
            "source": "mesh",
        });
        merge_mesh_client_into_clients(&mut clients, mesh_row, active_work.as_deref());
    }

    if let Some((_, peers)) = mesh.compute_catalogs() {
        for row in crate::compute_share::shared_client_rows(&peers) {
            let id = row.get("id").and_then(Value::as_str).unwrap_or_default();
            if id.is_empty() || clients.iter().any(|client| client.get("id").and_then(Value::as_str) == Some(id))
            {
                continue;
            }
            merge_mesh_client_into_clients(&mut clients, row, active_work.as_deref());
        }
    }

    Json(json!({ "clients": clients }))
}
