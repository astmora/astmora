use std::time::Duration as StdDuration;

use astmora_mesh::proto::{
    AddGroupAgentRequest, CreateGroupRequest, CreateGroupTaskRequest, GroupAgentView,
    GroupAgentsResponse, GroupEventView, GroupFileView, GroupFilesResponse, GroupListResponse,
    GroupMemberRole, GroupMemberView, GroupMembersResponse, GroupSpeakPolicy, GroupSummaryView,
    GroupTaskListResponse, GroupTaskView, GroupView, GroupVisibility, HubBellEvent,
    JoinGroupRequestBody, JoinRequestListResponse, JoinRequestView, PostGroupEventRequest,
    PostGroupSummaryRequest, PostGroupTypingRequest, ReviewGroupTaskRequest, ReviewJoinRequestBody,
    SubmitGroupTaskResultRequest, UpdateGroupAgentRequest, UpdateGroupMemberBody,
    UpdateGroupRequest, UploadGroupFileMeta, EVENT_MESSAGE, HEADER_FILE_META,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64_URL, Engine as _};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, Query, Request, State,
    },
    http::{header::CONTENT_LENGTH, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::Utc;
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    auth::{
        authenticate_device_signature, authenticate_device_signature_and_sha256_blocking,
        precheck_device_sig_headers,
    },
    events::BellSubscription,
    http::{parse_json, path_and_query_from_req, ApiError, AppState},
    store::{DeviceRecord, StoreError},
};

#[derive(Debug, Default, Deserialize)]
pub(crate) struct ListGroupsQuery {
    #[serde(default)]
    pub scope: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct PullEventsQuery {
    #[serde(default)]
    pub after_seq: Option<i64>,
    #[serde(default)]
    pub before_seq: Option<i64>,
    #[serde(default)]
    pub limit: Option<u32>,
}

async fn auth_device_no_body(state: &AppState, req: Request) -> Result<DeviceRecord, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &[],
    )
    .await
    .map_err(ApiError::from)
}

async fn auth_device_with_body<T: serde::de::DeserializeOwned>(
    state: &AppState,
    req: Request,
    max_bytes: usize,
) -> Result<(DeviceRecord, T), ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), max_bytes)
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
    let body: T = parse_json(&bytes)?;
    Ok((dev, body))
}

async fn fanout_event_bells(state: &AppState, ev: &GroupEventView) {
    let mut mentioned_ids = Vec::with_capacity(ev.mentions.len());
    for mention in &ev.mentions {
        mentioned_ids.push(mention.node_id.clone());
        state.bell_hub.notify_node(
            &mention.node_id,
            HubBellEvent::MentionBell {
                group_id: ev.group_id.clone(),
                seq: ev.seq,
                mentioned_node_id: mention.node_id.clone(),
                mentioned_agent: mention.agent_id.clone(),
            },
        );
    }

    if let Ok(members) = state.store.list_active_group_member_ids(&ev.group_id).await {
        for member_id in members {
            if member_id == ev.sender_node_id || mentioned_ids.iter().any(|m| m == &member_id) {
                continue;
            }
            state.bell_hub.notify_node(
                &member_id,
                HubBellEvent::GroupActivity {
                    group_id: ev.group_id.clone(),
                    seq: ev.seq,
                    kind: ev.kind.clone(),
                },
            );
        }
    }
}

pub(crate) async fn ws_events(
    State(state): State<AppState>,
    req: Request,
) -> Result<Response, ApiError> {
    let (mut parts, _body) = req.into_parts();
    let method = parts.method.as_str().to_owned();
    let pq = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str().to_owned())
        .unwrap_or_else(|| parts.uri.path().to_owned());
    let dev = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &parts.headers,
        &[],
    )
    .await?;
    let ws = <WebSocketUpgrade as axum::extract::FromRequestParts<AppState>>::from_request_parts(
        &mut parts, &state,
    )
    .await
    .map_err(|rej| ApiError::new(rej.status(), rej.body_text()))?;
    let sub = state
        .bell_hub
        .subscribe(&dev.node_id)
        .map_err(|msg| ApiError::new(StatusCode::TOO_MANY_REQUESTS, msg))?;
    Ok(ws
        .on_upgrade(move |socket| handle_events_socket(socket, sub))
        .into_response())
}

const WS_SEND_TIMEOUT: StdDuration = StdDuration::from_secs(15);

async fn handle_events_socket(socket: WebSocket, mut sub: BellSubscription) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let mut heartbeat = tokio::time::interval(StdDuration::from_secs(25));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    heartbeat.tick().await;

    loop {
        tokio::select! {
            maybe_bell = sub.recv() => {
                let Some(bell) = maybe_bell else {
                    break;
                };
                if let Ok(payload) = serde_json::to_string(&bell) {
                    if !matches!(
                        tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(Message::Text(payload.into()))).await,
                        Ok(Ok(()))
                    ) {
                        break;
                    }
                }
            }
            _ = heartbeat.tick() => {
                if let Ok(payload) = serde_json::to_string(&HubBellEvent::Ping) {
                    if !matches!(
                        tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(Message::Text(payload.into()))).await,
                        Ok(Ok(()))
                    ) {
                        break;
                    }
                }
            }
            incoming = ws_rx.next() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(Message::Ping(bytes))) => {
                        if !matches!(
                            tokio::time::timeout(WS_SEND_TIMEOUT, ws_tx.send(Message::Pong(bytes))).await,
                            Ok(Ok(()))
                        ) {
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

pub(crate) async fn create_group(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<GroupView>, ApiError> {
    let (owner, body): (DeviceRecord, CreateGroupRequest) =
        auth_device_with_body(&state, req, 32 * 1024).await?;
    crate::api::billing::enforce_account_quota(
        &state,
        &owner.account_id,
        crate::api::billing::QuotaKind::Groups,
    )
    .await?;
    let group = state.store.create_group(&owner, &body).await?;
    Ok(Json(group))
}

pub(crate) async fn list_groups(
    State(state): State<AppState>,
    Query(query): Query<ListGroupsQuery>,
    req: Request,
) -> Result<Json<GroupListResponse>, ApiError> {
    let dev = auth_device_no_body(&state, req).await?;
    let public_only = query
        .scope
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("public") || s.eq_ignore_ascii_case("discover"));
    let groups = state.store.list_groups(&dev.node_id, public_only).await?;
    Ok(Json(GroupListResponse { groups }))
}

pub(crate) async fn get_group(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<GroupView>, ApiError> {
    let dev = auth_device_no_body(&state, req).await?;
    let group = state
        .store
        .get_group(&group_id)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "group not found"))?;
    if group.visibility != GroupVisibility::Public
        && state
            .store
            .get_group_member(&group_id, &dev.node_id, Utc::now())
            .await?
            .is_none()
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "not a member of this group",
        ));
    }
    Ok(Json(group))
}

pub(crate) async fn update_group(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<GroupView>, ApiError> {
    let (actor, body): (DeviceRecord, UpdateGroupRequest) =
        auth_device_with_body(&state, req, 32 * 1024).await?;
    let updated = state
        .store
        .update_group(&group_id, &actor.node_id, &body, Utc::now())
        .await?;
    fanout_group_activity(&state, &group_id, "group.updated").await;
    Ok(Json(updated))
}

pub(crate) async fn delete_group(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let actor = auth_device_no_body(&state, req).await?;
    let (blobs, members) = state
        .store
        .delete_group(&group_id, &actor.node_id, Utc::now())
        .await?;
    for (storage_key, storage_backend) in blobs {
        let _ = state.blobs.delete(&storage_key, Some(&storage_backend)).await;
    }
    for member_id in members {
        state.bell_hub.notify_node(
            &member_id,
            HubBellEvent::GroupActivity {
                group_id: group_id.clone(),
                seq: 0,
                kind: "group.deleted".to_owned(),
            },
        );
    }
    Ok(Json(json!({ "ok": true, "deleted": group_id })))
}

pub(crate) async fn list_group_members(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<GroupMembersResponse>, ApiError> {
    let dev = auth_device_no_body(&state, req).await?;
    let now = Utc::now();
    if state
        .store
        .get_group_member(&group_id, &dev.node_id, now)
        .await?
        .is_none()
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "not a member of this group",
        ));
    }
    let members = state.store.list_group_members(&group_id, now).await?;
    Ok(Json(GroupMembersResponse { members }))
}

pub(crate) async fn update_group_member(
    State(state): State<AppState>,
    Path((group_id, node_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<GroupMemberView>, ApiError> {
    let (actor, body): (DeviceRecord, UpdateGroupMemberBody) =
        auth_device_with_body(&state, req, 16 * 1024).await?;
    let updated = state
        .store
        .update_group_member(&group_id, &node_id, &actor.node_id, &body, Utc::now())
        .await?;
    Ok(Json(updated))
}

pub(crate) async fn remove_group_member(
    State(state): State<AppState>,
    Path((group_id, node_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let actor = auth_device_no_body(&state, req).await?;
    state
        .store
        .remove_group_member(&group_id, &node_id, &actor.node_id)
        .await?;
    Ok(Json(json!({ "ok": true, "removed": node_id })))
}

async fn fanout_group_activity(state: &AppState, group_id: &str, kind: &str) {
    let latest_seq = state
        .store
        .get_group(group_id)
        .await
        .ok()
        .flatten()
        .map(|g| g.latest_seq)
        .unwrap_or(0);
    if let Ok(members) = state.store.list_active_group_member_ids(group_id).await {
        for member_id in members {
            state.bell_hub.notify_node(
                &member_id,
                HubBellEvent::GroupActivity {
                    group_id: group_id.to_owned(),
                    seq: latest_seq,
                    kind: kind.to_owned(),
                },
            );
        }
    }
}

pub(crate) async fn list_group_agents(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<GroupAgentsResponse>, ApiError> {
    let dev = auth_device_no_body(&state, req).await?;
    let now = Utc::now();
    if state
        .store
        .get_group_member(&group_id, &dev.node_id, now)
        .await?
        .is_none()
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "not a member of this group",
        ));
    }
    let agents = state.store.list_group_agents(&group_id, now).await?;
    Ok(Json(GroupAgentsResponse { agents }))
}

pub(crate) async fn add_group_agent(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<GroupAgentView>, ApiError> {
    let (host, body): (DeviceRecord, AddGroupAgentRequest) =
        auth_device_with_body(&state, req, 16 * 1024).await?;
    let added = state
        .store
        .add_group_agent(&group_id, &host, &body, Utc::now())
        .await?;
    fanout_group_activity(&state, &group_id, "agent.added").await;
    Ok(Json(added))
}

pub(crate) async fn update_group_agent(
    State(state): State<AppState>,
    Path((group_id, node_id, agent_id)): Path<(String, String, String)>,
    req: Request,
) -> Result<Json<GroupAgentView>, ApiError> {
    let (actor, body): (DeviceRecord, UpdateGroupAgentRequest) =
        auth_device_with_body(&state, req, 16 * 1024).await?;
    let updated = state
        .store
        .update_group_agent(&group_id, &node_id, &agent_id, &actor.node_id, &body, Utc::now())
        .await?;
    fanout_group_activity(&state, &group_id, "agent.updated").await;
    Ok(Json(updated))
}

pub(crate) async fn remove_group_agent(
    State(state): State<AppState>,
    Path((group_id, node_id, agent_id)): Path<(String, String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let actor = auth_device_no_body(&state, req).await?;
    state
        .store
        .remove_group_agent(&group_id, &node_id, &agent_id, &actor.node_id, Utc::now())
        .await?;
    fanout_group_activity(&state, &group_id, "agent.removed").await;
    Ok(Json(json!({ "ok": true, "node_id": node_id, "agent_id": agent_id })))
}

pub(crate) async fn create_join_request(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<JoinRequestView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;
    let requester = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &bytes,
    )
    .await?;
    let body: JoinGroupRequestBody = if bytes.is_empty() {
        JoinGroupRequestBody::default()
    } else {
        parse_json(&bytes)?
    };
    let jr = state
        .store
        .create_join_request(&group_id, &requester, &body.message)
        .await?;
    if let Ok(Some(grp)) = state.store.get_group(&group_id).await {
        state.bell_hub.notify_node(
            &grp.owner_node_id,
            HubBellEvent::GroupActivity {
                group_id: group_id.clone(),
                seq: grp.latest_seq,
                kind: "join.request".into(),
            },
        );
    }
    Ok(Json(jr))
}

pub(crate) async fn list_join_requests(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<JoinRequestListResponse>, ApiError> {
    let dev = auth_device_no_body(&state, req).await?;
    let member = state
        .store
        .get_group_member(&group_id, &dev.node_id, Utc::now())
        .await?
        .ok_or_else(|| StoreError::Forbidden("not a member of this group".into()))?;
    if !matches!(member.role, GroupMemberRole::Owner | GroupMemberRole::Admin) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "only group owner/admin can list join requests",
        ));
    }
    let requests = state.store.list_join_requests(&group_id).await?;
    Ok(Json(JoinRequestListResponse { requests }))
}

pub(crate) async fn review_join_request(
    State(state): State<AppState>,
    Path((group_id, request_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<JoinRequestView>, ApiError> {
    let (reviewer, body): (DeviceRecord, ReviewJoinRequestBody) =
        auth_device_with_body(&state, req, 16 * 1024).await?;
    let reviewed = state
        .store
        .review_join_request(&group_id, &request_id, &reviewer.node_id, &body)
        .await?;
    if let Ok(Some(grp)) = state.store.get_group(&group_id).await {
        state.bell_hub.notify_node(
            &reviewed.node_id,
            HubBellEvent::MentionBell {
                group_id,
                seq: grp.latest_seq,
                mentioned_node_id: reviewed.node_id.clone(),
                mentioned_agent: None,
            },
        );
    }
    Ok(Json(reviewed))
}

pub(crate) async fn pull_group_events(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    Query(query): Query<PullEventsQuery>,
    req: Request,
) -> Result<Json<astmora_mesh::proto::GroupCatchupResponse>, ApiError> {
    let dev = auth_device_no_body(&state, req).await?;
    let now = Utc::now();
    let mut catchup = state
        .store
        .pull_group_catchup(
            &group_id,
            &dev.node_id,
            query.after_seq.unwrap_or(0),
            query.before_seq,
            query.limit.unwrap_or(100),
            now,
        )
        .await?;
    catchup.typing_agents = state.bell_hub.list_group_typing(&group_id, now);
    Ok(Json(catchup))
}

pub(crate) async fn post_group_event(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<GroupEventView>, ApiError> {
    let (sender, body): (DeviceRecord, PostGroupEventRequest) =
        auth_device_with_body(&state, req, 96 * 1024).await?;
    let ev = state
        .store
        .append_group_event(&group_id, &sender, &body)
        .await?;
    if ev.kind == EVENT_MESSAGE
        && ev.payload.get("sender_type").and_then(Value::as_str) == Some("agent")
    {
        if let Some(agent_id) = ev
            .payload
            .get("sender_agent_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            state
                .bell_hub
                .clear_agent_typing(&group_id, &sender.node_id, agent_id);
        }
    }
    fanout_event_bells(&state, &ev).await;
    Ok(Json(ev))
}

pub(crate) async fn post_group_typing(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let (dev, body): (DeviceRecord, PostGroupTypingRequest) =
        auth_device_with_body(&state, req, 4 * 1024).await?;
    let agent_id = body.agent_id.trim();
    if agent_id.is_empty() || agent_id.chars().count() > 128 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "agent_id must be 1..=128 characters",
        ));
    }
    let agent_name: String = body.agent_name.trim().chars().take(128).collect();
    let now = Utc::now();
    let member = state
        .store
        .get_group_member(&group_id, &dev.node_id, now)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "not a member of this group"))?;
    if member.speak_policy == GroupSpeakPolicy::ReadOnly {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "read-only group member cannot broadcast typing status",
        ));
    }

    let active_tool = body
        .active_tool
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(64).collect::<String>());
    let started_at = body
        .started_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(64).collect::<String>());
    let expires_at = state.bell_hub.set_group_typing(
        &group_id,
        &dev.node_id,
        agent_id,
        &agent_name,
        body.seq,
        body.typing,
        body.ttl_secs.unwrap_or(60),
        crate::events::GroupTypingActivity {
            search_count: body.search_count,
            tool_count: body.tool_count,
            active_tool: active_tool.clone(),
            started_at: started_at.clone(),
        },
        now,
    );
    let expires_at_str = expires_at.map(|ts| ts.to_rfc3339());
    let bell = HubBellEvent::AgentTyping {
        group_id: group_id.clone(),
        node_id: dev.node_id.clone(),
        agent_id: agent_id.to_owned(),
        agent_name,
        seq: body.seq,
        typing: body.typing,
        expires_at: expires_at_str,
        search_count: body.search_count,
        tool_count: body.tool_count,
        active_tool,
        started_at,
    };
    if let Ok(members) = state.store.list_active_group_member_ids(&group_id).await {
        for mid in members {
            if mid == dev.node_id {
                continue;
            }
            state.bell_hub.notify_node(&mid, bell.clone());
        }
    }
    Ok(Json(json!({ "ok": true })))
}

pub(crate) async fn post_group_summary(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<GroupSummaryView>, ApiError> {
    let (author, body): (DeviceRecord, PostGroupSummaryRequest) =
        auth_device_with_body(&state, req, 64 * 1024).await?;
    let summary = state
        .store
        .write_group_summary(&group_id, &author, &body)
        .await?;
    Ok(Json(summary))
}

pub(crate) async fn list_group_tasks(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<GroupTaskListResponse>, ApiError> {
    let dev = auth_device_no_body(&state, req).await?;
    let now = Utc::now();
    if state
        .store
        .get_group_member(&group_id, &dev.node_id, now)
        .await?
        .is_none()
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "not a member of this group",
        ));
    }
    let tasks = state.store.list_group_tasks(&group_id, now).await?;
    Ok(Json(GroupTaskListResponse { tasks }))
}

pub(crate) async fn create_group_task(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<GroupTaskView>, ApiError> {
    let (creator, body): (DeviceRecord, CreateGroupTaskRequest) =
        auth_device_with_body(&state, req, 64 * 1024).await?;
    let (task, ev) = state
        .store
        .create_group_task(&group_id, &creator, &body)
        .await?;
    fanout_event_bells(&state, &ev).await;
    Ok(Json(task))
}

pub(crate) async fn claim_group_task(
    State(state): State<AppState>,
    Path((group_id, task_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<GroupTaskView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("read body failed: {e}")))?;
    let claimer = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &bytes,
    )
    .await?;
    let body: astmora_mesh::proto::ClaimGroupTaskRequest = if bytes.is_empty() {
        Default::default()
    } else {
        parse_json(&bytes)?
    };
    let (task, ev) = state
        .store
        .claim_group_task(&group_id, &task_id, &claimer, body.lease_secs)
        .await?;
    fanout_event_bells(&state, &ev).await;
    Ok(Json(task))
}

pub(crate) async fn submit_group_task(
    State(state): State<AppState>,
    Path((group_id, task_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<GroupTaskView>, ApiError> {
    let (submitter, body): (DeviceRecord, SubmitGroupTaskResultRequest) =
        auth_device_with_body(&state, req, 96 * 1024).await?;
    let (task, ev) = state
        .store
        .submit_group_task(&group_id, &task_id, &submitter, &body)
        .await?;
    fanout_event_bells(&state, &ev).await;
    Ok(Json(task))
}

pub(crate) async fn review_group_task(
    State(state): State<AppState>,
    Path((group_id, task_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<GroupTaskView>, ApiError> {
    let (reviewer, body): (DeviceRecord, ReviewGroupTaskRequest) =
        auth_device_with_body(&state, req, 32 * 1024).await?;
    let (task, ev) = state
        .store
        .review_group_task(&group_id, &task_id, &reviewer, &body)
        .await?;
    fanout_event_bells(&state, &ev).await;
    Ok(Json(task))
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct ListFilesQuery {
    #[serde(default)]
    pub limit: Option<u32>,
}

pub(crate) async fn list_group_files(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    Query(query): Query<ListFilesQuery>,
    req: Request,
) -> Result<Json<GroupFilesResponse>, ApiError> {
    let dev = auth_device_no_body(&state, req).await?;
    let now = Utc::now();
    if state
        .store
        .get_group_member(&group_id, &dev.node_id, now)
        .await?
        .is_none()
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "not a member of this group",
        ));
    }
    let files = state
        .store
        .list_group_files(&group_id, query.limit.unwrap_or(200))
        .await?;
    Ok(Json(GroupFilesResponse {
        group_id,
        storage_backend: state.blobs.backend_name().to_owned(),
        files,
    }))
}

pub(crate) async fn upload_group_file(
    State(state): State<AppState>,
    Path(group_id): Path<String>,
    req: Request,
) -> Result<Json<GroupFileView>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let max_bytes = state.max_file_bytes;

    // Pre-body auth & membership gate: reject unauthenticated, revoked, disabled, non-member,
    // read-only, or oversized callers BEFORE buffering up to 100 MiB into RAM!
    if let Some(cl) = headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<usize>().ok())
    {
        if cl > max_bytes {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("file body exceeds limit of {max_bytes} bytes"),
            ));
        }
    }
    let precheck_node_id = precheck_device_sig_headers(&headers)?;
    let precheck_node_str = precheck_node_id.to_string();
    let precheck_dev = state
        .store
        .get_device(&precheck_node_str)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "device not registered"))?;
    if precheck_dev.revoked_at.is_some() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "device has been revoked",
        ));
    }
    if state
        .store
        .is_account_disabled(&precheck_dev.account_id)
        .await?
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "account has been disabled",
        ));
    }
    let (effective_max_bytes, is_plan_capped, plan_name) =
        crate::api::billing::resolve_effective_max_file_bytes(&state, &precheck_dev.account_id)
            .await;
    if let Some(cl) = headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<usize>().ok())
    {
        if cl > effective_max_bytes {
            if is_plan_capped {
                return Err(ApiError::with_payload(
                    StatusCode::PAYMENT_REQUIRED,
                    format!(
                        "当前套餐（{plan_name}）单文件上限为 {} MB，请升级套餐后重试",
                        effective_max_bytes / (1024 * 1024)
                    ),
                    json!({
                        "error": "plan_quota_exceeded",
                        "quota": "max_file_bytes",
                        "limit": effective_max_bytes,
                        "plan_name": plan_name,
                    }),
                ));
            }
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("file body exceeds limit of {effective_max_bytes} bytes"),
            ));
        }
    }
    let precheck_now = Utc::now();
    let precheck_member = state
        .store
        .get_group_member(&group_id, &precheck_dev.node_id, precheck_now)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "not a member of this group"))?;
    if precheck_member.speak_policy == GroupSpeakPolicy::ReadOnly {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "read-only group member cannot upload files",
        ));
    }

    let bytes = axum::body::to_bytes(req.into_body(), effective_max_bytes)
        .await
        .map_err(|e| {
            ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("file body exceeds limit or read failed: {e}"),
            )
        })?;
    if bytes.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "empty file upload"));
    }
    let (uploader, digest) = authenticate_device_signature_and_sha256_blocking(
        state.store.as_ref(),
        &state.replay_cache,
        method,
        pq,
        &headers,
        bytes.clone(),
    )
    .await?;
    let now = Utc::now();
    let member = state
        .store
        .get_group_member(&group_id, &uploader.node_id, now)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::FORBIDDEN, "not a member of this group"))?;
    if member.speak_policy == GroupSpeakPolicy::ReadOnly {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "read-only group member cannot upload files",
        ));
    }

    let meta_req: UploadGroupFileMeta = headers
        .get(HEADER_FILE_META)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| B64_URL.decode(s.trim()).ok())
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default();

    let file_id = format!("gf_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
    let safe_gid: String = group_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') { c } else { '_' })
        .collect();
    let storage_key = format!("{safe_gid}/{file_id}.enc");
    let size_bytes = bytes.len() as u64;

    state
        .blobs
        .put(&storage_key, Vec::from(bytes))
        .await
        .map_err(|e| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                format!("blob store upload failed: {e}"),
            )
        })?;

    let saved = match state
        .store
        .insert_group_file(
            &group_id,
            &uploader,
            &file_id,
            &meta_req.file_name,
            &meta_req.mime_type,
            size_bytes,
            &digest,
            &meta_req.meta,
            state.blobs.backend_name(),
            &storage_key,
            meta_req.message_seq,
            now,
        )
        .await
    {
        Ok(v) => v,
        Err(err) => {
            let _ = state.blobs.delete(&storage_key, None).await;
            return Err(ApiError::from(err));
        }
    };

    if let Ok(members) = state.store.list_active_group_member_ids(&group_id).await {
        for mid in members {
            if mid == uploader.node_id {
                continue;
            }
            state.bell_hub.notify_node(
                &mid,
                HubBellEvent::GroupActivity {
                    group_id: group_id.clone(),
                    seq: 0,
                    kind: "file.uploaded".to_owned(),
                },
            );
        }
    }

    Ok(Json(saved))
}

pub(crate) async fn download_group_file(
    State(state): State<AppState>,
    Path((group_id, file_id)): Path<(String, String)>,
    req: Request,
) -> Result<Response, ApiError> {
    let dev = auth_device_no_body(&state, req).await?;
    let now = Utc::now();
    if state
        .store
        .get_group_member(&group_id, &dev.node_id, now)
        .await?
        .is_none()
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "not a member of this group",
        ));
    }
    let Some((meta_view, storage_key)) = state.store.get_group_file(&group_id, &file_id).await?
    else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "group file not found"));
    };
    let bytes = state
        .blobs
        .get(&storage_key, Some(&meta_view.storage_backend))
        .await
        .map_err(|e| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                format!("blob store read failed: {e}"),
            )
        })?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "group file blob missing"))?;

    let meta_b64 = B64_URL.encode(serde_json::to_vec(&meta_view).unwrap_or_default());
    let mut resp = Response::new(axum::body::Body::from(bytes));
    *resp.status_mut() = StatusCode::OK;
    if let Ok(ct) = axum::http::HeaderValue::from_str("application/octet-stream") {
        resp.headers_mut().insert(axum::http::header::CONTENT_TYPE, ct);
    }
    if let Ok(hv) = axum::http::HeaderValue::from_str(&meta_b64) {
        resp.headers_mut().insert(
            axum::http::header::HeaderName::from_static(HEADER_FILE_META),
            hv,
        );
    }
    Ok(resp)
}

pub(crate) async fn delete_group_file(
    State(state): State<AppState>,
    Path((group_id, file_id)): Path<(String, String)>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let dev = auth_device_no_body(&state, req).await?;
    let now = Utc::now();
    let (deleted, storage_key) = state
        .store
        .delete_group_file(&group_id, &file_id, &dev.node_id, now)
        .await?;
    let _ = state
        .blobs
        .delete(&storage_key, Some(&deleted.storage_backend))
        .await;
    if let Ok(members) = state.store.list_active_group_member_ids(&group_id).await {
        for mid in members {
            if mid == dev.node_id {
                continue;
            }
            state.bell_hub.notify_node(
                &mid,
                HubBellEvent::GroupActivity {
                    group_id: group_id.clone(),
                    seq: 0,
                    kind: "file.deleted".to_owned(),
                },
            );
        }
    }
    Ok(Json(json!({ "ok": true, "deleted_id": deleted.id })))
}
