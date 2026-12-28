use std::path::PathBuf;

use astmora_mesh::proto::{
    CreateGroupRequest, CreateGroupTaskRequest, GroupKind, GroupVisibility, PostGroupEventRequest,
    PostGroupSummaryRequest, ReviewGroupTaskRequest, ReviewJoinRequestBody, UpdateGroupMemberBody,
    UpdateGroupRequest,
};
use axum::{
    extract::{Extension, Path, Query, Request},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    files_ext::archive::{list_archive_entries, preview_office_file},
    group_logic::{parse_relative_or_rfc3339, SearchGroupQuery},
    group_store::GroupAgentSettings,
    groups::{GroupManager, LocalGroupPolicy},
    local_groups::is_local_group_id,
    mesh::MeshPeerContext,
};

use super::ApiError;

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct CreateGroupBody {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub group_kind: GroupKind,
    #[serde(default)]
    pub state_machine_kind: Option<String>,
    #[serde(default)]
    pub target_agent_id: Option<String>,
    #[serde(default)]
    pub initial_agent_ids: Vec<String>,
    #[serde(default)]
    pub visibility: GroupVisibility,
    #[serde(default = "default_true")]
    pub require_approval: bool,
}

fn map_local_group_error(err: String) -> ApiError {
    if err.contains("未找到本地群聊") || err.contains("404:") {
        ApiError::new(StatusCode::NOT_FOUND, err)
    } else {
        ApiError::new(StatusCode::BAD_REQUEST, err)
    }
}

fn map_group_op_error(group_id: &str, err: String) -> ApiError {
    if is_local_group_id(group_id) {
        map_local_group_error(err)
    } else {
        ApiError::new(StatusCode::BAD_GATEWAY, err)
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct ListGroupsQuery {
    #[serde(default)]
    pub scope: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct JoinBody {
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct ClaimBody {
    #[serde(default)]
    pub lease_secs: Option<i64>,
    #[serde(default)]
    pub require_owner_approval: bool,
    #[serde(default)]
    pub approval_timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct SubmitTaskBody {
    pub summary: String,
    #[serde(default)]
    pub output: Value,
    #[serde(default)]
    pub artifact_path: Option<String>,
    #[serde(default)]
    pub require_owner_approval: bool,
    #[serde(default)]
    pub approval_timeout_secs: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListEventsQuery {
    #[serde(default)]
    pub after_seq: Option<i64>,
    #[serde(default)]
    pub before_seq: Option<i64>,
    #[serde(default)]
    pub around_seq: Option<i64>,
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub struct MarkReadBody {
    pub seq: i64,
}

#[derive(Debug, Deserialize)]
pub struct JoinInviteBody {
    pub uri: String,
    #[serde(default)]
    pub message: String,
}

#[derive(Debug, Deserialize)]
pub struct SetGroupKeyBody {
    pub key: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct AddGroupAgentBody {
    pub agent_id: String,
    #[serde(default)]
    pub agent_name: Option<String>,
    #[serde(default)]
    pub nickname: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateGroupAgentBody {
    #[serde(default)]
    pub nickname: Option<String>,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub agent_name: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SearchGroupMessagesQuery {
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub senders: Option<String>,
    #[serde(default)]
    pub sender_type: Option<String>,
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default)]
    pub until: Option<String>,
    #[serde(default)]
    pub since_seq: Option<i64>,
    #[serde(default)]
    pub until_seq: Option<i64>,
    #[serde(default)]
    pub has_files: Option<bool>,
    #[serde(default)]
    pub context_lines: Option<usize>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub agent_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct RetryGroupEventBody {
    #[serde(default)]
    pub agent_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct StopGroupAgentBody {
    #[serde(default)]
    pub session_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListGroupFilesQuery {
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
pub struct UploadGroupFileQuery {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub mime: Option<String>,
    #[serde(default)]
    pub message_seq: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct DownloadGroupFileQuery {
    #[serde(default)]
    pub download: Option<bool>,
}

const MAX_GROUP_FILE_UPLOAD_BYTES: usize = 104 * 1024 * 1024;

fn percent_encode_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len() * 2);
    for b in name.bytes() {
        let safe = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// Allows:
/// 1. Physical local loopback clients (本地主机模式)
/// 2. Same-owner / same-mesh-group Astmora Mesh clients (`peer.is_trusted_mesh()`, 接入主机模式 · 同组网设备)
/// 3. Authenticated paired remote clients (LAN/Public `device_token` validated by `remote_auth_middleware`)
///
/// Strictly rejects cross-account Mesh peers (including `group_peer` and cross-account `workbench` guests).
fn require_group_client(req: &Request) -> Result<(), ApiError> {
    if let Some(peer) = req.extensions().get::<MeshPeerContext>() {
        if peer.is_trusted_mesh() {
            return Ok(());
        }
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许本机或同组网设备访问群聊接口",
        ));
    }
    Ok(())
}

async fn read_local_json<T: serde::de::DeserializeOwned>(req: Request) -> Result<T, ApiError> {
    require_group_client(&req)?;
    let bytes = axum::body::to_bytes(req.into_body(), 128 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))
}

async fn read_local_json_or_default<T: serde::de::DeserializeOwned + Default>(
    req: Request,
) -> Result<T, ApiError> {
    require_group_client(&req)?;
    let bytes = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid body: {e}")))?;
    if bytes.is_empty() {
        return Ok(T::default());
    }
    serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid json: {e}")))
}

pub async fn list_groups(
    Extension(groups): Extension<GroupManager>,
    Query(query): Query<ListGroupsQuery>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let meta = groups
        .list_groups_with_meta(query.scope.as_deref())
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(
        serde_json::to_value(meta).unwrap_or_else(|_| json!({ "groups": [] })),
    ))
}

pub async fn list_events(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    Query(query): Query<ListEventsQuery>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let limit = query.limit.unwrap_or(200).clamp(1, 200);
    let (after_seq, before_seq) = if let Some(anchor) = query.around_seq.filter(|&s| s > 0) {
        let half = (limit as i64 / 2).max(1);
        let computed_after = (anchor - half - 1).max(0);
        let computed_before = anchor + half + 1;
        (
            query.after_seq.unwrap_or(computed_after),
            Some(query.before_seq.unwrap_or(computed_before)),
        )
    } else {
        (query.after_seq.unwrap_or(0), query.before_seq)
    };
    let page = groups
        .list_events_page_readonly(&id, after_seq, before_seq, limit)
        .await
        .map_err(|e| map_group_op_error(&id, e))?;
    Ok(Json(
        serde_json::to_value(page).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn mark_read(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: MarkReadBody = read_local_json(req).await?;
    let read_seq = groups.mark_read(&id, body.seq);
    Ok(Json(
        json!({ "ok": true, "group_id": id, "read_seq": read_seq }),
    ))
}

pub async fn get_invite(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let invite = groups
        .export_group_invite(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(
        serde_json::to_value(invite).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn join_invite(
    Extension(groups): Extension<GroupManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: JoinInviteBody = read_local_json(req).await?;
    let outcome = groups
        .join_by_invite(&body.uri, &body.message)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(
        serde_json::to_value(outcome).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn set_group_key(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: SetGroupKeyBody = read_local_json(req).await?;
    groups
        .set_group_key(&id, &body.key)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(json!({ "ok": true, "group_id": id })))
}

/// Same-account Mesh RPC: returns an ECDH-wrapped E2EE key envelope for the account's built-in
/// 「组网全员协作群」 (`is_account_mesh_all = true`) so newly online devices decrypt immediately.
pub async fn rpc_wrap_account_mesh_group_key(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let Some(peer) = crate::mesh::is_same_account_mesh_peer(req.extensions()) else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "仅允许同账号 Astmora Mesh 设备拉取组网全员群密钥",
        ));
    };
    let peer_node_id = peer.remote_node_id.trim().to_owned();
    if peer_node_id.is_empty() {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "缺少对端节点身份"));
    }
    let payload = groups
        .wrap_account_mesh_all_key_for_same_account_peer(&id, &peer_node_id)
        .await
        .map_err(|e| {
            let status = if e.contains("尚未持有") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::FORBIDDEN
            };
            ApiError::new(status, e)
        })?;
    Ok(Json(payload))
}

pub async fn list_agents(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let agents = groups
        .list_agents(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "agents": agents })))
}

pub async fn add_agent(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: AddGroupAgentBody = read_local_json(req).await?;
    let added = groups
        .add_agent(
            &id,
            &body.agent_id,
            body.agent_name.as_deref(),
            body.nickname.as_deref(),
            body.role.as_deref(),
        )
        .await
        .map_err(|e| map_group_op_error(&id, e))?;
    Ok(Json(
        serde_json::to_value(added).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn update_agent(
    Extension(groups): Extension<GroupManager>,
    Path((id, node_id, agent_id)): Path<(String, String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: UpdateGroupAgentBody = read_local_json(req).await?;
    let updated = groups
        .update_agent(
            &id,
            &node_id,
            &agent_id,
            body.nickname.as_deref(),
            body.role.as_deref(),
            body.agent_name.as_deref(),
        )
        .await
        .map_err(|e| map_group_op_error(&id, e))?;
    Ok(Json(
        serde_json::to_value(updated).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn list_group_agent_settings(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let items = groups
        .list_group_agent_settings_with_cursors(&id)
        .await
        .map_err(|e| map_group_op_error(&id, e))?;
    Ok(Json(json!({ "items": items })))
}

pub async fn get_agent_settings(
    Extension(groups): Extension<GroupManager>,
    Path((id, agent_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let item = groups
        .get_agent_settings_with_cursor(&id, &agent_id)
        .await
        .map_err(|e| map_group_op_error(&id, e))?;
    Ok(Json(
        serde_json::to_value(item).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn put_agent_settings(
    Extension(groups): Extension<GroupManager>,
    Path((id, agent_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: GroupAgentSettings = read_local_json(req).await?;
    let saved = groups
        .put_agent_settings(&id, &agent_id, body)
        .await
        .map_err(|e| map_group_op_error(&id, e))?;
    Ok(Json(
        serde_json::to_value(saved).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn search_messages(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    Query(query): Query<SearchGroupMessagesQuery>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let now = Utc::now();
    let since = match query
        .since
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(
            parse_relative_or_rfc3339(raw, now)
                .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?,
        ),
        None => None,
    };
    let until = match query
        .until
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(
            parse_relative_or_rfc3339(raw, now)
                .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?,
        ),
        None => None,
    };
    let senders: Vec<String> = query
        .senders
        .as_deref()
        .map(|s| {
            s.split([',', '，'])
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let query_terms: Vec<String> = query
        .q
        .as_deref()
        .map(|q| q.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default();
    let agent_id = query.agent_id.as_deref().unwrap_or("");
    let res = groups
        .search_messages(
            Some(&id),
            agent_id,
            SearchGroupQuery {
                senders,
                query_terms,
                sender_type: query.sender_type,
                since,
                until,
                since_seq: query.since_seq,
                until_seq: query.until_seq,
                has_files: query.has_files,
                mentioned_me: None,
                context_lines: query.context_lines.unwrap_or(1).min(3),
                limit: query.limit.unwrap_or(20).clamp(1, 50),
            },
        )
        .await
        .map_err(|e| map_group_op_error(&id, e))?;
    Ok(Json(res))
}

pub async fn remove_agent(
    Extension(groups): Extension<GroupManager>,
    Path((id, node_id, agent_id)): Path<(String, String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    groups
        .remove_agent(&id, &node_id, &agent_id)
        .await
        .map_err(|e| map_group_op_error(&id, e))?;
    Ok(Json(
        json!({ "ok": true, "node_id": node_id, "agent_id": agent_id }),
    ))
}

pub async fn stop_agent(
    Extension(groups): Extension<GroupManager>,
    Path((id, agent_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: StopGroupAgentBody = read_local_json_or_default(req).await?;
    let res = groups
        .stop_group_agent(&id, &agent_id, body.session_id.as_deref())
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(res))
}

pub async fn create_group(
    Extension(groups): Extension<GroupManager>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: CreateGroupBody = read_local_json(req).await?;
    let grp = match body.group_kind {
        GroupKind::StateMachine => {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "自进化已改为每个智能体内置状态机，不再支持创建状态机协作群",
            ));
        }
        GroupKind::LocalChat => groups
            .create_local_group(
                &body.name,
                &body.description,
                body.group_kind,
                None,
                None,
                &body.initial_agent_ids,
            )
            .await
            .map_err(map_local_group_error)?,
        GroupKind::MeshE2ee => {
            let remote_req = CreateGroupRequest {
                name: body.name,
                description: body.description,
                visibility: body.visibility,
                require_approval: body.require_approval,
            };
            groups
                .create_group(&remote_req)
                .await
                .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?
        }
    };
    Ok(Json(
        serde_json::to_value(grp).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn get_group(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let grp = groups
        .get_group(&id)
        .await
        .map_err(|e| map_group_op_error(&id, e))?;
    Ok(Json(
        serde_json::to_value(grp).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn list_members(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let members = groups
        .list_members(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "members": members })))
}

pub async fn update_member(
    Extension(groups): Extension<GroupManager>,
    Path((id, node_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: UpdateGroupMemberBody = read_local_json(req).await?;
    let updated = groups
        .update_member(&id, &node_id, &body)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(
        serde_json::to_value(updated).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn remove_member(
    Extension(groups): Extension<GroupManager>,
    Path((id, node_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    groups
        .remove_member(&id, &node_id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "ok": true, "removed": node_id })))
}

pub async fn request_join(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: JoinBody = read_local_json_or_default(req).await?;
    let jr = groups
        .request_join(&id, &body.message)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(serde_json::to_value(jr).unwrap_or_else(|_| json!({}))))
}

pub async fn list_join_requests(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let list = groups
        .list_join_requests(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "requests": list })))
}

pub async fn review_join_request(
    Extension(groups): Extension<GroupManager>,
    Path((id, req_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: ReviewJoinRequestBody = read_local_json(req).await?;
    let reviewed = groups
        .review_join_request(&id, &req_id, &body)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(
        serde_json::to_value(reviewed).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn sync_group(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let report = groups
        .sync_group(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(
        serde_json::to_value(report).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn post_event(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: PostGroupEventRequest = read_local_json(req).await?;
    let ev = groups
        .post_event(&id, &body)
        .await
        .map_err(|e| map_group_op_error(&id, e))?;
    Ok(Json(serde_json::to_value(ev).unwrap_or_else(|_| json!({}))))
}

pub async fn retry_event(
    Extension(groups): Extension<GroupManager>,
    Path((id, seq)): Path<(String, i64)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: RetryGroupEventBody = read_local_json_or_default(req).await?;
    let (resolved_seq, retried) = groups
        .retry_agent_mention(&id, seq, body.agent_id.as_deref())
        .await
        .map_err(|e| {
            let status = if e.contains("未找到")
                || e.contains("未提及")
                || e.contains("不在")
                || e.contains("只能对")
                || e.contains("缺少")
            {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::BAD_GATEWAY
            };
            ApiError::new(status, e)
        })?;
    Ok(Json(json!({
        "ok": true,
        "group_id": id,
        "seq": resolved_seq,
        "retried_agents": retried,
    })))
}

pub async fn post_summary(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: PostGroupSummaryRequest = read_local_json(req).await?;
    let summary = groups
        .post_summary(&id, &body)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(
        serde_json::to_value(summary).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn list_tasks(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let tasks = groups
        .list_tasks(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "tasks": tasks })))
}

pub async fn create_task(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: CreateGroupTaskRequest = read_local_json(req).await?;
    let task = groups
        .create_task(&id, &body)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(
        serde_json::to_value(task).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn claim_task(
    Extension(groups): Extension<GroupManager>,
    Path((id, task_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: ClaimBody = read_local_json_or_default(req).await?;
    let task = groups
        .claim_task(
            &id,
            &task_id,
            body.lease_secs,
            body.require_owner_approval,
            body.approval_timeout_secs,
        )
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(
        serde_json::to_value(task).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn submit_task(
    Extension(groups): Extension<GroupManager>,
    Path((id, task_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: SubmitTaskBody = read_local_json(req).await?;
    let path_buf = body.artifact_path.as_deref().map(PathBuf::from);
    let task = groups
        .submit_task_with_optional_artifact(
            &id,
            &task_id,
            &body.summary,
            body.output,
            path_buf.as_deref(),
            body.require_owner_approval,
            body.approval_timeout_secs,
        )
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(
        serde_json::to_value(task).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn review_task(
    Extension(groups): Extension<GroupManager>,
    Path((id, task_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: ReviewGroupTaskRequest = read_local_json(req).await?;
    let task = groups
        .review_task(&id, &task_id, &body)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(
        serde_json::to_value(task).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn get_policy(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let policy = groups.policy_for(&id);
    Ok(Json(
        serde_json::to_value(policy).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn put_policy(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: LocalGroupPolicy = read_local_json(req).await?;
    let updated = groups.set_policy(&id, body);
    Ok(Json(
        serde_json::to_value(updated).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn update_group(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let body: UpdateGroupRequest = read_local_json(req).await?;
    let updated = groups
        .update_group(&id, &body)
        .await
        .map_err(|e| map_group_op_error(&id, e))?;
    Ok(Json(
        serde_json::to_value(updated).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn delete_group(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    groups
        .delete_group(&id)
        .await
        .map_err(|e| map_group_op_error(&id, e))?;
    Ok(Json(json!({ "ok": true, "deleted": id })))
}

pub async fn leave_group(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    groups
        .leave_group(&id)
        .await
        .map_err(|e| map_group_op_error(&id, e))?;
    Ok(Json(json!({ "ok": true, "left": id })))
}

pub async fn get_settings(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let overview = groups
        .get_group_settings(&id)
        .await
        .map_err(|e| map_group_op_error(&id, e))?;
    Ok(Json(
        serde_json::to_value(overview).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn clear_cache(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let res = groups
        .clear_group_cache(&id)
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(
        serde_json::to_value(res).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn list_files(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    Query(query): Query<ListGroupFilesQuery>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let page = groups
        .list_group_files(&id, query.limit.unwrap_or(200))
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(
        serde_json::to_value(page).unwrap_or_else(|_| json!({ "files": [] })),
    ))
}

pub async fn upload_file(
    Extension(groups): Extension<GroupManager>,
    Path(id): Path<String>,
    Query(query): Query<UploadGroupFileQuery>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let header_mime = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(';').next().unwrap_or("").trim().to_owned())
        .filter(|s| !s.is_empty());
    let bytes = axum::body::to_bytes(req.into_body(), MAX_GROUP_FILE_UPLOAD_BYTES)
        .await
        .map_err(|e| {
            ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("文件体积超限或读取失败：{e}"),
            )
        })?;
    let name = if query.name.trim().is_empty() {
        "file.bin".to_owned()
    } else {
        query.name.trim().to_owned()
    };
    let mime = query
        .mime
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(header_mime.as_deref())
        .unwrap_or("application/octet-stream");
    let uploaded = groups
        .upload_group_file(&id, bytes.to_vec(), &name, mime, query.message_seq)
        .await
        .map_err(|e| {
            let status = if e.contains("空文件") {
                StatusCode::BAD_REQUEST
            } else if e.contains("413") || e.contains("超限") {
                StatusCode::PAYLOAD_TOO_LARGE
            } else {
                StatusCode::BAD_GATEWAY
            };
            ApiError::new(status, e)
        })?;
    Ok(Json(
        serde_json::to_value(uploaded).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn get_file_content(
    Extension(groups): Extension<GroupManager>,
    Path((id, file_id)): Path<(String, String)>,
    Query(query): Query<DownloadGroupFileQuery>,
    req: Request,
) -> Result<Response, ApiError> {
    require_group_client(&req)?;
    let (meta, _local_path, plain_bytes) = groups
        .materialize_group_file(&id, &file_id)
        .await
        .map_err(|e| {
            let status = if e.contains("404") || e.contains("not found") {
                StatusCode::NOT_FOUND
            } else if e.contains("缺少该群端到端密钥") {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::BAD_GATEWAY
            };
            ApiError::new(status, e)
        })?;

    let mut resp = plain_bytes.into_response();
    let headers = resp.headers_mut();
    let mime_val = HeaderValue::from_str(&meta.mime_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    headers.insert(header::CONTENT_TYPE, mime_val);
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    let disposition = if query.download.unwrap_or(false) {
        "attachment"
    } else {
        "inline"
    };
    let ascii_fallback: String = meta
        .file_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cd = format!(
        "{disposition}; filename=\"{ascii_fallback}\"; filename*=UTF-8''{}",
        percent_encode_filename(&meta.file_name)
    );
    if let Ok(val) = HeaderValue::from_str(&cd) {
        headers.insert(header::CONTENT_DISPOSITION, val);
    }
    Ok(resp)
}

pub async fn delete_file(
    Extension(groups): Extension<GroupManager>,
    Path((id, file_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    groups.delete_group_file(&id, &file_id).await.map_err(|e| {
        let status = if e.contains("403") {
            StatusCode::FORBIDDEN
        } else if e.contains("404") {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::BAD_GATEWAY
        };
        ApiError::new(status, e)
    })?;
    Ok(Json(json!({ "ok": true, "file_id": file_id })))
}

fn parse_delimited_table(
    text: &str,
    delim: char,
    max_rows: usize,
) -> (Vec<Vec<String>>, usize, bool) {
    let clean = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut total_rows = 0usize;
    let mut truncated = false;
    let mut cur_row: Vec<String> = Vec::new();
    let mut cur_cell = String::new();
    let mut in_quotes = false;
    let mut chars = clean.chars().peekable();

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur_cell.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur_cell.push(c);
            }
        } else if c == '"' && cur_cell.is_empty() {
            in_quotes = true;
        } else if c == delim {
            cur_row.push(std::mem::take(&mut cur_cell));
        } else if c == '\r' || c == '\n' {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            cur_row.push(std::mem::take(&mut cur_cell));
            if cur_row.iter().any(|s| !s.trim().is_empty()) {
                total_rows += 1;
                if rows.len() < max_rows {
                    rows.push(std::mem::take(&mut cur_row));
                } else {
                    truncated = true;
                    cur_row.clear();
                }
            } else {
                cur_row.clear();
            }
        } else {
            cur_cell.push(c);
        }
    }
    if !cur_cell.is_empty() || !cur_row.is_empty() {
        cur_row.push(cur_cell);
        if cur_row.iter().any(|s| !s.trim().is_empty()) {
            total_rows += 1;
            if rows.len() < max_rows {
                rows.push(cur_row);
            } else {
                truncated = true;
            }
        }
    }
    (rows, total_rows, truncated)
}

fn convert_legacy_office_to_ooxml(
    src: &std::path::Path,
    target_ext: &str,
) -> Result<PathBuf, String> {
    let parent = src
        .parent()
        .ok_or_else(|| "invalid cache path".to_owned())?;
    let stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("preview");
    let expected = parent.join(format!("{stem}.{target_ext}"));
    if expected.is_file() {
        return Ok(expected);
    }
    let out = std::process::Command::new("soffice")
        .arg("--headless")
        .arg("--convert-to")
        .arg(target_ext)
        .arg("--outdir")
        .arg(parent)
        .arg(src)
        .output()
        .map_err(|e| format!("本机未安装 LibreOffice (soffice)，暂不支持旧版格式在线转换：{e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("LibreOffice 转换失败：{}", stderr.trim()));
    }
    if expected.is_file() {
        Ok(expected)
    } else {
        Err("转换后未生成目标预览文件".to_owned())
    }
}

fn decode_utf8_bounded(bytes: &[u8], limit: usize) -> (String, bool) {
    let truncated = bytes.len() > limit;
    let slice = if truncated { &bytes[..limit] } else { bytes };
    let text = match std::str::from_utf8(slice) {
        Ok(s) => s.to_owned(),
        Err(err) => {
            if truncated && err.error_len().is_none() {
                String::from_utf8_lossy(&slice[..err.valid_up_to()]).into_owned()
            } else {
                String::from_utf8_lossy(slice).into_owned()
            }
        }
    };
    (text, truncated)
}

pub async fn get_file_preview(
    Extension(groups): Extension<GroupManager>,
    Path((id, file_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    require_group_client(&req)?;
    let (meta, local_path, plain_bytes) = groups
        .materialize_group_file(&id, &file_id)
        .await
        .map_err(|e| {
            let status = if e.contains("404") || e.contains("not found") {
                StatusCode::NOT_FOUND
            } else if e.contains("缺少该群端到端密钥") {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::BAD_GATEWAY
            };
            ApiError::new(status, e)
        })?;

    let preview = tokio::task::spawn_blocking(move || -> Value {
        let lower_name = meta.file_name.to_ascii_lowercase();
        let ext = std::path::Path::new(&lower_name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        let mime_lower = meta.mime_type.to_ascii_lowercase();

        if meta.is_image
            || mime_lower.starts_with("image/")
            || matches!(
                ext,
                "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "bmp" | "ico"
            )
        {
            return json!({
                "kind": "image",
                "file": meta,
            });
        }

        if ext == "pdf" || mime_lower == "application/pdf" {
            return json!({
                "kind": "pdf",
                "file": meta,
            });
        }

        if matches!(ext, "xlsx" | "docx" | "pptx") {
            return match preview_office_file(&local_path) {
                Ok(office) => json!({
                    "kind": "office",
                    "file": meta,
                    "office": office,
                }),
                Err(err) => json!({
                    "kind": "error",
                    "file": meta,
                    "error": err,
                }),
            };
        }

        if matches!(ext, "xls" | "doc" | "ppt") {
            let target_ext = match ext {
                "xls" => "xlsx",
                "doc" => "docx",
                _ => "pptx",
            };
            return match convert_legacy_office_to_ooxml(&local_path, target_ext)
                .and_then(|converted| preview_office_file(&converted))
            {
                Ok(office) => json!({
                    "kind": "office",
                    "file": meta,
                    "office": office,
                }),
                Err(err) => json!({
                    "kind": "error",
                    "file": meta,
                    "error": err,
                }),
            };
        }

        if matches!(ext, "csv" | "tsv") {
            let (text, text_trunc) = decode_utf8_bounded(&plain_bytes, 2 * 1024 * 1024);
            let delim = if ext == "tsv" { '\t' } else { ',' };
            let (rows, total_rows, row_trunc) = parse_delimited_table(&text, delim, 600);
            return json!({
                "kind": "office",
                "file": meta,
                "office": {
                    "kind": "xlsx",
                    "sheets": [{
                        "name": meta.file_name,
                        "rows": rows,
                        "total_rows": total_rows,
                        "truncated": text_trunc || row_trunc,
                    }]
                }
            });
        }

        if matches!(ext, "zip" | "tar" | "tgz") || lower_name.ends_with(".tar.gz") {
            return match list_archive_entries(&local_path) {
                Ok(entries) => json!({
                    "kind": "archive",
                    "file": meta,
                    "entries": entries,
                }),
                Err(err) => json!({
                    "kind": "error",
                    "file": meta,
                    "error": err,
                }),
            };
        }

        if matches!(ext, "md" | "markdown") {
            let (text, truncated) = decode_utf8_bounded(&plain_bytes, 512 * 1024);
            return json!({
                "kind": "markdown",
                "file": meta,
                "text": text,
                "truncated": truncated,
            });
        }

        if matches!(ext, "html" | "htm") {
            let (text, truncated) = decode_utf8_bounded(&plain_bytes, 512 * 1024);
            return json!({
                "kind": "html",
                "file": meta,
                "text": text,
                "truncated": truncated,
            });
        }

        let is_text_ext = matches!(
            ext,
            "txt"
                | "log"
                | "json"
                | "jsonl"
                | "yaml"
                | "yml"
                | "toml"
                | "xml"
                | "sql"
                | "py"
                | "rs"
                | "ts"
                | "tsx"
                | "js"
                | "jsx"
                | "go"
                | "java"
                | "kt"
                | "sh"
                | "css"
                | "ini"
                | "conf"
        );
        let probe = &plain_bytes[..plain_bytes.len().min(8192)];
        let looks_utf8_text = !probe.contains(&0) && std::str::from_utf8(probe).is_ok();
        if is_text_ext || mime_lower.starts_with("text/") || looks_utf8_text {
            let (text, truncated) = decode_utf8_bounded(&plain_bytes, 512 * 1024);
            return json!({
                "kind": "text",
                "file": meta,
                "language": ext,
                "text": text,
                "truncated": truncated,
            });
        }

        json!({
            "kind": "binary",
            "file": meta,
        })
    })
    .await
    .map_err(|e| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("preview task failed: {e}"),
        )
    })?;

    Ok(Json(preview))
}
