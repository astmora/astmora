use axum::{
    extract::{Path, Query, Request, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    capability::{
        connect_mcp_server, list_mcp_servers, remove_mcp_server, McpServerSpec, McpTransport,
    },
    domain::{HubTaskKind, HubTaskStatus, MAIN_SESSION_ID},
};

use super::{
    annotate_session_values_with_live_status, default_limit, workbench_apps, ApiError, AppState,
};

#[derive(Debug, Deserialize)]
pub(super) struct HubSessionsQuery {
    agent_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct HubTasksQuery {
    status: Option<String>,
    kind: Option<String>,
    target_agent_id: Option<String>,
    #[serde(default = "default_limit")]
    limit: usize,
}

#[derive(Debug, Deserialize)]
pub(super) struct CreateHubTaskBody {
    target_agent_id: String,
    #[serde(default)]
    target_session_id: Option<String>,
    #[serde(default)]
    keep_recent_entries: Option<usize>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    created_by: Option<String>,
}


#[derive(Debug, Deserialize)]
pub(super) struct DirectLinksQuery {
    agent_id: Option<String>,
    task_id: Option<String>,
    #[serde(default)]
    include_closed: bool,
    #[serde(default = "default_limit")]
    limit: usize,
}


pub(super) async fn hub_list_sessions(
    State(state): State<AppState>,
    Query(query): Query<HubSessionsQuery>,
) -> Result<Json<Value>, ApiError> {
    let sessions = state
        .runtime
        .inspect_sessions(query.agent_id.as_deref())
        .await?;
    let values: Vec<Value> = sessions
        .into_iter()
        .map(|s| serde_json::to_value(s).unwrap_or_else(|_| json!({})))
        .collect();
    Ok(Json(json!({
        "sessions": annotate_session_values_with_live_status(&state.runtime, None, values)
    })))
}

pub(super) async fn hub_list_tasks(
    State(state): State<AppState>,
    Query(query): Query<HubTasksQuery>,
) -> Result<Json<Value>, ApiError> {
    let status = query.status.as_deref().map(HubTaskStatus::parse);
    let kind = query.kind.as_deref().map(HubTaskKind::parse);
    let tasks =
        state
            .runtime
            .tasks()
            .list(status, kind, query.target_agent_id.as_deref(), query.limit)?;
    Ok(Json(json!({ "tasks": tasks })))
}

pub(super) async fn hub_get_task(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    match state.runtime.tasks().get(&task_id)? {
        Some(task) => Ok(Json(json!({ "task": task }))),
        None => Err(ApiError {
            status: StatusCode::NOT_FOUND,
            message: format!("task not found: {task_id}"),
        }),
    }
}

pub(super) async fn hub_create_task(
    State(state): State<AppState>,
    Json(body): Json<CreateHubTaskBody>,
) -> Result<Json<Value>, ApiError> {
    let target_sid = body
        .target_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(MAIN_SESSION_ID);
    let created_by = body
        .created_by
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("manual");
    let (task, created) = state
        .runtime
        .schedule_compact_task(
            &body.target_agent_id,
            target_sid,
            created_by,
            body.keep_recent_entries,
            body.reason.as_deref(),
            None,
        )
        .await?;
    Ok(Json(json!({
        "ok": true,
        "created": created,
        "task": task,
    })))
}

pub(super) async fn hub_patrol(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let tasks = state
        .runtime
        .patrol_and_schedule_compacts("hub_patrol", None)
        .await?;
    Ok(Json(json!({
        "ok": true,
        "scheduled_count": tasks.len(),
        "tasks": tasks,
    })))
}

pub(super) async fn hub_list_direct_links(
    State(state): State<AppState>,
    Query(query): Query<DirectLinksQuery>,
) -> Result<Json<Value>, ApiError> {
    let links = state.runtime.collab().list_links(
        query.agent_id.as_deref(),
        query.task_id.as_deref(),
        query.include_closed,
        query.limit,
    )?;
    Ok(Json(json!({ "links": links })))
}

pub(super) async fn list_capability_blueprints(
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let blueprints = state.runtime.capabilities().list_blueprints()?;
    Ok(Json(json!({ "blueprints": blueprints })))
}

pub(super) async fn get_capability_blueprint(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    match state.runtime.capabilities().load_blueprint(&id)? {
        Some(blueprint) => Ok(Json(json!({ "blueprint": blueprint }))),
        None => Err(ApiError {
            status: StatusCode::NOT_FOUND,
            message: format!("blueprint not found: {id}"),
        }),
    }
}

pub(super) async fn list_capability_mcp(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let mcp_servers = list_mcp_servers(state.runtime.agents().paths())?;
    Ok(Json(json!({ "mcp_servers": mcp_servers })))
}

#[derive(Debug, Deserialize)]
pub(super) struct UpsertCapabilityMcpBody {
    id: String,
    #[serde(default)]
    transport: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    env_keys: Vec<String>,
    #[serde(default)]
    enabled: Option<bool>,
}

pub(super) async fn upsert_capability_mcp(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !workbench_apps::is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端添加或修改 MCP 服务",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 128 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let body: UpsertCapabilityMcpBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("请求体 JSON 格式错误: {e}")))?;
    let id = body.id.trim().to_owned();
    let existing_list = list_mcp_servers(state.runtime.agents().paths())?;
    if let Some(existing) = existing_list.iter().find(|s| s.id == id) {
        if let Some(ref owner) = existing.plugin_id {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                format!("MCP 服务 `{id}` 由应用或技能 `{owner}` 自动托管，请勿手工覆盖"),
            ));
        }
    }
    let transport_raw = body
        .transport
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if body.url.as_deref().is_some_and(|u| !u.trim().is_empty()) {
                "http"
            } else {
                "stdio"
            }
        });
    let transport = McpTransport::parse(transport_raw)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let spec = McpServerSpec {
        id,
        transport,
        description: body.description.unwrap_or_default().trim().to_owned(),
        command: body
            .command
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        args: body.args,
        url: body
            .url
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        env_keys: body.env_keys,
        plugin_id: None,
        enabled: body.enabled.unwrap_or(true),
        updated_at: chrono::Utc::now(),
    };
    let (saved, _) = connect_mcp_server(
        state.runtime.agents().paths(),
        state.runtime.capabilities(),
        spec,
    )?;
    Ok(Json(json!({
        "ok": true,
        "mcp_server": saved,
    })))
}

#[derive(Debug, Deserialize)]
pub(super) struct PatchCapabilityMcpBody {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Option<Vec<String>>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    env_keys: Option<Vec<String>>,
}

pub(super) async fn patch_capability_mcp(
    State(state): State<AppState>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !workbench_apps::is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端修改 MCP 服务",
        ));
    }
    let bytes = axum::body::to_bytes(req.into_body(), 128 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取请求体失败: {e}")))?;
    let body: PatchCapabilityMcpBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("请求体 JSON 格式错误: {e}")))?;
    let existing_list = list_mcp_servers(state.runtime.agents().paths())?;
    let mut spec = existing_list
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, format!("未找到 MCP 服务 `{id}`")))?;
    if let Some(ref owner) = spec.plugin_id {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            format!("MCP 服务 `{id}` 由应用或技能 `{owner}` 自动托管，请前往对应应用或技能修改"),
        ));
    }
    if let Some(en) = body.enabled {
        spec.enabled = en;
    }
    if let Some(desc) = body.description {
        spec.description = desc.trim().to_owned();
    }
    if let Some(cmd) = body.command {
        let trimmed = cmd.trim().to_owned();
        spec.command = (!trimmed.is_empty()).then_some(trimmed);
    }
    if let Some(args) = body.args {
        spec.args = args;
    }
    if let Some(url) = body.url {
        let trimmed = url.trim().to_owned();
        spec.url = (!trimmed.is_empty()).then_some(trimmed);
    }
    if let Some(env_keys) = body.env_keys {
        spec.env_keys = env_keys;
    }
    spec.updated_at = chrono::Utc::now();
    let (saved, _) = connect_mcp_server(
        state.runtime.agents().paths(),
        state.runtime.capabilities(),
        spec,
    )?;
    Ok(Json(json!({
        "ok": true,
        "mcp_server": saved,
    })))
}

pub(super) async fn delete_capability_mcp(
    State(state): State<AppState>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    if !workbench_apps::is_trusted_workbench_client(&req) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同账号可信终端删除 MCP 服务",
        ));
    }
    let removed = remove_mcp_server(state.runtime.agents().paths(), &id)?;
    if !removed {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("未找到 MCP 服务 `{id}`"),
        ));
    }
    Ok(Json(json!({ "ok": true, "id": id })))
}

pub(super) async fn probe_capability_mcp(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let probe = state.runtime.probe_mcp_server(&id).await?;
    Ok(Json(json!({
        "ok": true,
        "probe": probe,
    })))
}
