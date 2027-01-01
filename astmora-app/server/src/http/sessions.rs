use std::convert::Infallible;

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::sse::{Event, KeepAlive, Sse},
    Json,
};
use futures::Stream;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::domain::{SessionEngine, MAIN_SESSION_ID};

use super::{
    annotate_sessions_with_live_status, normalize_session_id, ApiError, AppState,
};

#[derive(Debug, Default, Deserialize)]
pub(super) struct CreateSessionBody {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    from_session_id: Option<String>,
    #[serde(default)]
    through_seq: Option<i64>,
    #[serde(default)]
    worktree: bool,
}


#[derive(Debug, Default, Deserialize)]
pub(super) struct UpdateSessionEngineBody {
    #[serde(default)]
    engine: Option<String>,
    #[serde(default, alias = "agent")]
    acp_agent: Option<String>,
    #[serde(default, alias = "acp_device_id")]
    acp_device: Option<String>,
    #[serde(default, alias = "acp_mode")]
    mode: Option<String>,
    #[serde(default, alias = "acp_model")]
    model: Option<String>,
}


pub(super) async fn list_sessions(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let sessions = state.runtime.sessions().list(&id)?;
    Ok(Json(json!({
        "sessions": annotate_sessions_with_live_status(&state.runtime, &id, &sessions)
    })))
}

pub(super) async fn create_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<CreateSessionBody>>,
) -> Result<Json<Value>, ApiError> {
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (session, worktree_rec) = match req
        .from_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw_source) => {
            let source_sid = normalize_session_id(Some(raw_source), &id);
            let forked = state
                .runtime
                .fork_chat_session(&id, &source_sid, req.through_seq, title)
                .await?;
            (forked, None)
        }
        None => {
            state
                .runtime
                .create_chat_session_with_options(&id, title, req.worktree)
                .await?
        }
    };
    let sessions = state.runtime.sessions().list(&id)?;
    Ok(Json(json!({
        "ok": true,
        "session": session.summary_view(),
        "sessions": sessions,
        "worktree": worktree_rec,
    })))
}

pub(super) async fn update_session_engine(
    State(state): State<AppState>,
    Path((id, raw_session_id)): Path<(String, String)>,
    Json(body): Json<UpdateSessionEngineBody>,
) -> Result<Json<Value>, ApiError> {
    let session_id = normalize_session_id(Some(&raw_session_id), &id);
    let engine = if let Some(raw_engine) = body
        .engine
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if raw_engine.eq_ignore_ascii_case("acp") {
            if let Some(raw_acp) = body
                .acp_agent
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let spec = if raw_acp.len() > 4 && raw_acp[..4].eq_ignore_ascii_case("acp:") {
                    raw_acp.to_owned()
                } else {
                    format!("acp:{raw_acp}")
                };
                SessionEngine::parse(&spec)?
            } else {
                SessionEngine::parse(raw_engine)?
            }
        } else {
            SessionEngine::parse(raw_engine)?
        }
    } else if let Some(raw_acp) = body
        .acp_agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let spec = if raw_acp.len() > 4 && raw_acp[..4].eq_ignore_ascii_case("acp:") {
            raw_acp.to_owned()
        } else {
            format!("acp:{raw_acp}")
        };
        SessionEngine::parse(&spec)?
    } else {
        SessionEngine::Api
    };
    let acp_mode = body.mode.map(Some);
    let acp_model = body.model.map(Some);
    let acp_device = body
        .acp_device
        .as_deref()
        .map(|raw| astmora_core::domain::normalize_acp_device_field(Some(raw)));
    let updated = state
        .runtime
        .set_session_acp_config(&id, &session_id, engine, acp_mode, acp_model, acp_device)
        .await?;
    let sessions = state.runtime.sessions().list(&id)?;
    Ok(Json(json!({
        "ok": true,
        "session": updated.summary_view(),
        "sessions": sessions,
    })))
}

#[derive(Debug, Deserialize)]
pub(super) struct UpdateSessionTargetBody {
    #[serde(default)]
    target_device: Option<String>,
}

pub(super) async fn update_session_target(
    State(state): State<AppState>,
    Path((id, raw_session_id)): Path<(String, String)>,
    Json(body): Json<UpdateSessionTargetBody>,
) -> Result<Json<Value>, ApiError> {
    let session_id = normalize_session_id(Some(&raw_session_id), &id);
    let target = body
        .target_device
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("server"))
        .map(ToOwned::to_owned);
    let updated = state
        .runtime
        .set_session_target_device(&id, &session_id, target.clone())
        .await?;
    let sessions = state.runtime.sessions().list(&id)?;
    let acp_agents = state
        .runtime
        .list_acp_agents_for_device(updated.target_device.as_deref());
    Ok(Json(json!({
        "ok": true,
        "session": updated.summary_view(),
        "sessions": sessions,
        "acp_agents": acp_agents,
    })))
}

pub(super) async fn get_session(
    State(state): State<AppState>,
    Path((id, session_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let session = if session_id == MAIN_SESSION_ID {
        let _ = state.runtime.agents().get(&id)?;
        state.runtime.sessions().load_or_create_main(&id).await?
    } else if astmora_core::domain::is_hub_mind_session_id(&session_id) {
        let _ = state.runtime.agents().get(&id)?;
        state
            .runtime
            .sessions()
            .load_or_create_hub_mind(&id, &session_id)
            .await?
    } else {
        state.runtime.sessions().get(&id, &session_id).await?
    };
    Ok(Json(json!({ "session": session })))
}

#[derive(Debug, Deserialize)]
pub(super) struct ContextInspectQuery {
    #[serde(default)]
    include_messages: bool,
}

pub(super) async fn get_session_context(
    State(state): State<AppState>,
    Path((id, session_id)): Path<(String, String)>,
    Query(query): Query<ContextInspectQuery>,
) -> Result<Json<Value>, ApiError> {
    let assembled = state
        .runtime
        .inspect_session_context(&id, &session_id)
        .await?;
    let tool_names: Vec<&str> = assembled.tools.iter().map(|t| t.name.as_str()).collect();
    let mut payload = json!({
        "agent_id": id,
        "session_id": session_id,
        "budget": assembled.budget,
        "tool_names": tool_names,
        "message_count": assembled.messages.len(),
    });
    if query.include_messages {
        payload["system_prompt"] = json!(assembled.system_prompt);
        payload["messages"] = serde_json::to_value(&assembled.messages).unwrap_or(json!([]));
    } else {
        let preview: String = assembled.system_prompt.chars().take(400).collect();
        payload["system_preview"] = json!(preview);
    }
    Ok(Json(payload))
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct TraceQuery {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    trace_id: Option<String>,
}

pub(super) async fn get_session_trace(
    State(state): State<AppState>,
    Path((id, raw_session_id)): Path<(String, String)>,
    Query(query): Query<TraceQuery>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let session_id = normalize_session_id(Some(&raw_session_id), &id);
    let lim = query.limit.unwrap_or(200).clamp(1, 2000);
    let summary = state
        .runtime
        .archive()
        .summarize_session_trace(&id, &session_id, lim)?;
    let spans = if let Some(tid) = query
        .trace_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        state.runtime.archive().list_trace_spans_by_trace(tid)?
    } else {
        state
            .runtime
            .archive()
            .list_trace_spans(&id, &session_id, lim)?
    };
    Ok(Json(json!({
        "agent_id": id,
        "session_id": session_id,
        "summary": summary,
        "spans": spans,
    })))
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct ExportReplayBody {
    #[serde(default)]
    limit: Option<usize>,
}

pub(super) async fn export_session_replay(
    State(state): State<AppState>,
    Path((id, raw_session_id)): Path<(String, String)>,
    body: Option<Json<ExportReplayBody>>,
) -> Result<Json<Value>, ApiError> {
    let agent = state.runtime.agents().get(&id)?;
    let session_id = normalize_session_id(Some(&raw_session_id), &id);
    let lim = body
        .and_then(|Json(b)| b.limit)
        .unwrap_or(400)
        .clamp(1, 2000);
    let archive = state.runtime.archive().clone();
    let model = agent.model.clone();
    let bundle = tokio::task::spawn_blocking(move || {
        archive.export_sanitized_replay(&id, &session_id, model.as_deref(), lim)
    })
    .await
    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("export replay task failed: {e}")))??;
    Ok(Json(serde_json::to_value(bundle).unwrap_or_default()))
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct TraceDiagnoseQuery {
    days: Option<i64>,
    limit: Option<usize>,
}

pub(super) async fn get_trace_diagnose(
    State(state): State<AppState>,
    Query(query): Query<TraceDiagnoseQuery>,
) -> Result<Json<Value>, ApiError> {
    let days = query.days.unwrap_or(7).clamp(1, 90);
    let limit = query.limit.unwrap_or(20).clamp(1, 50);
    let report = state
        .runtime
        .archive()
        .diagnose_trace_pain_points(days, limit)?;
    Ok(Json(json!({
        "ok": true,
        "diagnose": report,
    })))
}

#[derive(Debug, Deserialize)]
pub(super) struct EventsStreamQuery {
    agent_id: Option<String>,
    session_id: Option<String>,
}

pub(super) async fn stream_events_sse(
    State(state): State<AppState>,
    Query(query): Query<EventsStreamQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = state.runtime.subscribe_events();
    let agent_filter = query
        .agent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let session_filter = query
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let stream = futures::stream::unfold(rx, move |mut rx| {
        let agent_filter = agent_filter.clone();
        let session_filter = session_filter.clone();
        async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        if let Some(ref aid) = agent_filter {
                            if ev.agent_id != *aid {
                                continue;
                            }
                        }
                        if let Some(ref sid) = session_filter {
                            let matched = ev.event.session_id() == Some(sid.as_str())
                                || ev.event.parent_session_id() == Some(sid.as_str());
                            if !matched {
                                continue;
                            }
                        }
                        let payload = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".into());
                        return Some((Ok::<Event, Infallible>(Event::default().data(payload)), rx));
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                }
            }
        }
    });

    Sse::new(stream).keep_alive(KeepAlive::default())
}

pub(super) async fn list_agent_forks(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let forks = state.runtime.list_forks(Some(&id));
    Ok(Json(json!({ "forks": forks })))
}

pub(super) async fn close_session(
    State(state): State<AppState>,
    Path((id, session_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let cancelled_running = state.runtime.close_session(&id, &session_id).await?;
    Ok(Json(json!({
        "ok": true,
        "agent_id": id,
        "session_id": session_id,
        "cancelled_running": cancelled_running,
    })))
}

/// `POST /api/agent/{id}/sessions/{session_id}/retire`: mark a migrated-away session as
/// `retired` (terminal for scheduling; patrol/auto-compact/issue window reuse all skip it).
/// Optional JSON body: `{ "note": "business moved to chat-xxx" }`.
pub(super) async fn retire_session(
    State(state): State<AppState>,
    Path((id, session_id)): Path<(String, String)>,
    body: Option<Json<Value>>,
) -> Result<Json<Value>, ApiError> {
    let _ = state.runtime.agents().get(&id)?;
    let note = body
        .as_ref()
        .and_then(|Json(v)| v.get("note"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let session = state
        .runtime
        .retire_session(&id, &session_id, note)
        .await?;
    Ok(Json(json!({
        "ok": true,
        "agent_id": id,
        "session_id": session_id,
        "status": session.status,
    })))
}
