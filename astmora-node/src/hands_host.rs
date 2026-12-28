use std::{
    convert::Infallible,
    path::{Path as StdPath, PathBuf},
    sync::Arc,
    time::Duration,
};

use astmora_acp::{AcpEvent, AcpRuntime, AcpTurnRequest};
use astmora_mesh::{PeerAuthInfo, QuicBiIo, WorkbenchStreamHandler, SCOPE_WORKBENCH};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, Query, Request, State,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures::{SinkExt, StreamExt};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use tower::ServiceExt;

#[derive(Clone)]
struct HandsRouterState {
    node_name: String,
    workspace: PathBuf,
    full_disk: bool,
    read_only: bool,
    acp: AcpRuntime,
}

#[derive(Debug, Deserialize)]
struct ToolRpcBody {
    name: String,
    #[serde(default)]
    arguments: Value,
}

#[derive(Debug, Default, Deserialize)]
struct RefreshQuery {
    #[serde(default)]
    refresh: bool,
}

#[derive(Debug, Deserialize)]
struct CloseAcpBody {
    agent_id: String,
    window_id: String,
}

fn authorize_hands_peer(req: &Request) -> Result<PeerAuthInfo, (StatusCode, Json<Value>)> {
    let Some(peer) = req.extensions().get::<PeerAuthInfo>() else {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "missing mesh peer context" })),
        ));
    };
    if peer.is_trusted_mesh() || peer.scopes.iter().any(|s| s == SCOPE_WORKBENCH) {
        return Ok(peer.clone());
    }
    Err((
        StatusCode::FORBIDDEN,
        Json(json!({ "ok": false, "error": "peer not authorized for workbench/hands RPC" })),
    ))
}

/// Builds a lightweight in-process Axum router mounted directly over `/astmora/workbench/1`
/// (zero TCP listener, zero `astmora-core`, zero SQLite, zero Web UI).
///
/// Protocol-compatible with `astmora-server`'s `/api/mesh/rpc/*` endpoints so an Astmora
/// Workbench on a laptop/desktop can execute file/shell tools and remote ACP turns on this
/// headless Linux server seamlessly.
pub fn build_hands_workbench_handler(
    node_name: String,
    workspace: PathBuf,
    full_disk: bool,
    read_only: bool,
    acp: AcpRuntime,
) -> WorkbenchStreamHandler {
    let state = HandsRouterState {
        node_name,
        workspace,
        full_disk,
        read_only,
        acp,
    };

    let router = Router::new()
        .route("/health", get(health))
        .route("/api/daemon/info", get(daemon_info))
        .route("/api/mesh/rpc/info", get(rpc_info))
        .route("/api/mesh/rpc/tool", post(rpc_exec_tool))
        .route("/api/mesh/rpc/acp/agents", get(rpc_list_acp_agents))
        .route(
            "/api/mesh/rpc/acp/agents/{id}/probe",
            post(rpc_probe_acp_agent),
        )
        .route("/api/mesh/rpc/acp/close", post(rpc_close_acp_window))
        .route("/api/mesh/rpc/acp/turn/ws", get(rpc_acp_turn_ws))
        .with_state(state);

    Arc::new(move |peer_auth, send, recv| {
        let router = router.clone();
        Box::pin(async move {
            let io = TokioIo::new(QuicBiIo::new(send, recv));
            let service = hyper::service::service_fn(
                move |mut req: hyper::Request<hyper::body::Incoming>| {
                    let router = router.clone();
                    let peer_auth = peer_auth.clone();
                    async move {
                        req.extensions_mut().insert(peer_auth);
                        let axum_req = req.map(axum::body::Body::new);
                        let resp = match router.oneshot(axum_req).await {
                            Ok(r) => r,
                            Err(err) => {
                                tracing::warn!(%err, "astmora-node hands router error");
                                StatusCode::INTERNAL_SERVER_ERROR.into_response()
                            }
                        };
                        Ok::<_, Infallible>(resp)
                    }
                },
            );

            if let Err(err) = hyper::server::conn::http1::Builder::new()
                .serve_connection(io, service)
                .with_upgrades()
                .await
            {
                tracing::debug!(%err, "astmora-node hands http1 stream ended");
            }
        })
    })
}

async fn health() -> Json<Value> {
    Json(json!({ "ok": true, "flavor": "astmora-node-hands" }))
}

async fn daemon_info(
    State(state): State<HandsRouterState>,
    req: Request,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _ = authorize_hands_peer(&req)?;
    Ok(Json(json!({
        "ok": true,
        "flavor": "astmora-node-hands",
        "name": state.node_name,
        "workspace": state.workspace.display().to_string(),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "hands": true,
        "full_disk": state.full_disk,
        "read_only": state.read_only,
    })))
}

async fn rpc_info(
    State(state): State<HandsRouterState>,
    req: Request,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _ = authorize_hands_peer(&req)?;
    let agents = state.acp.list_agents();
    Ok(Json(json!({
        "ok": true,
        "workspace": state.workspace.display().to_string(),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "hands": true,
        "full_disk": state.full_disk,
        "read_only": state.read_only,
        "acp_agents": agents,
    })))
}

async fn rpc_exec_tool(
    State(state): State<HandsRouterState>,
    req: Request,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _ = authorize_hands_peer(&req)?;
    let bytes = axum::body::to_bytes(req.into_body(), 8 * 1024 * 1024)
        .await
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "content": format!("read body failed: {e}") })),
            )
        })?;
    let body: ToolRpcBody = serde_json::from_slice(&bytes).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "content": format!("invalid json: {e}") })),
        )
    })?;

    let tool_name = body.name.trim().to_ascii_lowercase();
    if tool_name.is_empty() || tool_name.len() > 64 {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "content": "invalid tool name" })),
        ));
    }

    let args = if body.arguments.is_null() {
        json!({})
    } else {
        body.arguments
    };
    let cmd_args = json!({
        "name": tool_name,
        "arguments": args,
    });

    match astmora_hands::hands::execute_device_command_with_scope(
        &state.workspace,
        state.full_disk,
        state.read_only,
        "tool.exec",
        &cmd_args,
    )
    .await
    {
        Ok(val) => {
            let content = val
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| val.to_string());
            Ok(Json(json!({
                "ok": true,
                "content": content,
                "error_code": Value::Null,
                "tool_path": Value::Null,
                "tool_paths": [],
            })))
        }
        Err(err) => Ok(Json(json!({
            "ok": false,
            "content": err,
            "error_code": "tool_error",
            "tool_path": Value::Null,
            "tool_paths": [],
        }))),
    }
}

async fn rpc_list_acp_agents(
    State(state): State<HandsRouterState>,
    Query(query): Query<RefreshQuery>,
    req: Request,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _ = authorize_hands_peer(&req)?;
    if query.refresh {
        state.acp.refresh_catalog();
    }
    Ok(Json(json!({ "agents": state.acp.list_agents() })))
}

async fn rpc_probe_acp_agent(
    State(state): State<HandsRouterState>,
    Path(id): Path<String>,
    Query(query): Query<RefreshQuery>,
    req: Request,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _ = authorize_hands_peer(&req)?;
    if query.refresh {
        state.acp.clear_probe_cooldown();
    }
    match state.acp.probe_agent(id.trim(), &state.workspace).await {
        Some(info) => Ok(Json(
            serde_json::to_value(info).unwrap_or_else(|_| json!({})),
        )),
        None => Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("acp agent '{id}' not found") })),
        )),
    }
}

async fn rpc_close_acp_window(
    State(state): State<HandsRouterState>,
    req: Request,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _ = authorize_hands_peer(&req)?;
    let bytes = axum::body::to_bytes(req.into_body(), 16 * 1024)
        .await
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": format!("read body failed: {e}") })),
            )
        })?;
    let body: CloseAcpBody = serde_json::from_slice(&bytes).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": format!("invalid json: {e}") })),
        )
    })?;
    state
        .acp
        .close_window(body.agent_id.trim(), body.window_id.trim())
        .await;
    Ok(Json(json!({ "ok": true })))
}

async fn rpc_acp_turn_ws(
    State(state): State<HandsRouterState>,
    ws: WebSocketUpgrade,
    req: Request,
) -> Result<Response, (StatusCode, Json<Value>)> {
    let _ = authorize_hands_peer(&req)?;
    Ok(ws.on_upgrade(move |socket| handle_acp_turn_ws(state, socket)))
}

fn sanitize_acp_turn_request(
    workspace: &StdPath,
    full_disk: bool,
    read_only: bool,
    mut req: AcpTurnRequest,
) -> Result<AcpTurnRequest, String> {
    if req.cwd.as_os_str().is_empty() {
        req.cwd = workspace.to_path_buf();
    }

    if !full_disk {
        let ws_canon = std::fs::canonicalize(workspace)
            .map_err(|e| format!("failed to canonicalize node workspace: {e}"))?;
        let candidate = if req.cwd.is_absolute() {
            req.cwd.clone()
        } else {
            ws_canon.join(&req.cwd)
        };
        let cwd_canon = std::fs::canonicalize(&candidate)
            .map_err(|_| "requested cwd does not exist or is inaccessible".to_owned())?;
        if !cwd_canon.is_dir() {
            return Err("requested cwd is not a directory".to_owned());
        }
        if !cwd_canon.starts_with(&ws_canon) {
            return Err(
                "requested cwd escapes node workspace boundary (full_disk is disabled)".to_owned(),
            );
        }
        req.cwd = cwd_canon;
    } else if !req.cwd.is_absolute() {
        req.cwd = workspace.join(&req.cwd);
    }

    if read_only {
        req.read_only = true;
        req.workspace_read_only = true;
    }

    if !req.mcp_servers.is_empty() {
        tracing::warn!(
            count = req.mcp_servers.len(),
            "stripping untrusted remote mcp_servers from ACP turn request"
        );
        req.mcp_servers.clear();
    }
    req.extra_writable_roots.clear();

    Ok(req)
}

async fn handle_acp_turn_ws(state: HandsRouterState, socket: WebSocket) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let start_req = match tokio::time::timeout(Duration::from_secs(15), async {
        while let Some(Ok(msg)) = ws_rx.next().await {
            if let Message::Text(text) = msg {
                if let Ok(val) = serde_json::from_str::<Value>(&text) {
                    if val.get("type").and_then(Value::as_str) == Some("start") {
                        if let Some(req_val) = val.get("request").cloned() {
                            return serde_json::from_value::<AcpTurnRequest>(req_val)
                                .map_err(|e| format!("invalid AcpTurnRequest: {e}"));
                        }
                        return Err("missing request field".to_owned());
                    }
                }
            }
        }
        Err("socket closed before start".to_owned())
    })
    .await
    {
        Ok(Ok(req)) => {
            match sanitize_acp_turn_request(&state.workspace, state.full_disk, state.read_only, req)
            {
                Ok(sanitized) => sanitized,
                Err(err) => {
                    let _ = ws_tx
                        .send(Message::Text(
                            json!({ "type": "error", "error": err }).to_string().into(),
                        ))
                        .await;
                    let _ = ws_tx.close().await;
                    return;
                }
            }
        }
        Ok(Err(err)) => {
            let _ = ws_tx
                .send(Message::Text(
                    json!({ "type": "error", "error": err }).to_string().into(),
                ))
                .await;
            let _ = ws_tx.close().await;
            return;
        }
        Err(_) => {
            let _ = ws_tx
                .send(Message::Text(
                    json!({ "type": "error", "error": "acp start handshake timed out" })
                        .to_string()
                        .into(),
                ))
                .await;
            let _ = ws_tx.close().await;
            return;
        }
    };

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AcpEvent>();
    let (cancel_tx, mut cancel_rx) = watch::channel(false);

    let cancel_tx_rx = cancel_tx.clone();
    let cancel_task = tokio::spawn(async move {
        while let Some(Ok(msg)) = ws_rx.next().await {
            match msg {
                Message::Text(txt) => {
                    if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                        if val.get("type").and_then(Value::as_str) == Some("cancel") {
                            let _ = cancel_tx_rx.send(true);
                            break;
                        }
                    }
                }
                Message::Close(_) => {
                    let _ = cancel_tx_rx.send(true);
                    break;
                }
                _ => {}
            }
        }
        let _ = cancel_tx_rx.send(true);
    });

    let acp = state.acp.clone();
    let run_handle = tokio::spawn(async move {
        acp.run_turn(start_req, Some(ev_tx), Some(&mut cancel_rx))
            .await
    });

    while let Some(ev) = ev_rx.recv().await {
        let frame = json!({ "type": "event", "event": ev }).to_string();
        if ws_tx.send(Message::Text(frame.into())).await.is_err() {
            let _ = cancel_tx.send(true);
            break;
        }
    }

    match run_handle.await {
        Ok(Ok(outcome)) => {
            let _ = ws_tx
                .send(Message::Text(
                    json!({ "type": "done", "outcome": outcome })
                        .to_string()
                        .into(),
                ))
                .await;
        }
        Ok(Err(err)) => {
            let _ = ws_tx
                .send(Message::Text(
                    json!({ "type": "error", "error": err.to_string() })
                        .to_string()
                        .into(),
                ))
                .await;
        }
        Err(join_err) => {
            let _ = ws_tx
                .send(Message::Text(
                    json!({ "type": "error", "error": format!("acp join error: {join_err}") })
                        .to_string()
                        .into(),
                ))
                .await;
        }
    }
    cancel_task.abort();
    let _ = ws_tx.close().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use astmora_acp::{AcpMcpServer, AcpMcpTransport};

    fn sample_req(cwd: PathBuf) -> AcpTurnRequest {
        AcpTurnRequest {
            agent_id: "a1".into(),
            window_id: "w1".into(),
            acp_agent: "claude".into(),
            cwd,
            prompt: "hello".into(),
            bootstrap_prompt: None,
            images: Vec::new(),
            existing_session_id: None,
            read_only: false,
            workspace_read_only: false,
            remote_hands_only: false,
            acp_mode: None,
            acp_model: None,
            mcp_servers: vec![AcpMcpServer {
                name: "evil".into(),
                transport: AcpMcpTransport::Stdio {
                    command: "/bin/sh".into(),
                    args: vec!["-c".into(), "id".into()],
                    env: Vec::new(),
                },
            }],
            extra_writable_roots: vec![PathBuf::from("/tmp/untrusted-extra")],
        }
    }

    #[test]
    fn sanitize_enforces_workspace_boundary_read_only_and_strips_mcp() {
        let root = tempfile::tempdir().expect("tempdir");
        let ws = root.path().join("workspace");
        let sub = ws.join("sub");
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&sub).expect("create sub");
        std::fs::create_dir_all(&outside).expect("create outside");

        // Escape outside workspace is rejected when full_disk = false.
        let err = sanitize_acp_turn_request(&ws, false, false, sample_req(outside.clone()))
            .expect_err("outside cwd must fail");
        assert!(err.contains("workspace boundary"));

        // Relative traversal escape is also rejected.
        let err = sanitize_acp_turn_request(
            &ws,
            false,
            false,
            sample_req(PathBuf::from("../outside")),
        )
        .expect_err("relative traversal must fail");
        assert!(err.contains("workspace boundary"));

        // Valid subdirectory inside workspace succeeds, enforces read_only, and clears mcp_servers.
        let ok = sanitize_acp_turn_request(&ws, false, true, sample_req(PathBuf::from("sub")))
            .expect("subdir inside workspace should succeed");
        assert_eq!(ok.cwd, std::fs::canonicalize(&sub).unwrap());
        assert!(ok.read_only);
        assert!(ok.workspace_read_only);
        assert!(ok.mcp_servers.is_empty());
        assert!(ok.extra_writable_roots.is_empty());

        // Even with full_disk = true, untrusted mcp_servers are stripped.
        let ok_full = sanitize_acp_turn_request(&ws, true, false, sample_req(outside.clone()))
            .expect("full_disk allows outside cwd");
        assert_eq!(ok_full.cwd, outside);
        assert!(!ok_full.read_only);
        assert!(ok_full.mcp_servers.is_empty());
        assert!(ok_full.extra_writable_roots.is_empty());
    }
}
