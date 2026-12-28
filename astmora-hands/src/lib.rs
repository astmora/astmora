pub mod hands;
pub mod mcp_proxy;
pub mod tool_work;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use astmora_acp::{
    AcpAgentInfo, AcpCatalog, AcpEvent, AcpMcpServer, AcpMcpTransport, AcpRuntime, AcpTurnRequest,
};
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;

use mcp_proxy::McpTunnelProxy;

pub use astmora_acp;

/// Shared device-node host embedded in both `astmora` CLI and `astmora-desktop` Tauri app.
/// Handles both:
/// - Source 1 (Server-dispatched Hands): `device_command` (`tool.exec` / `fs.*`)
/// - Source 2 (Remote ACP compute): `acp_probe` / `acp_turn_start` / `acp_turn_cancel` / `acp_session_close`
/// plus the local loopback HTTP->WS MCP bridge tunnel (`acp_mcp_request` / `acp_mcp_response`).
#[derive(Clone)]
pub struct NodeHost {
    workspace: Arc<Mutex<Option<PathBuf>>>,
    full_disk: Arc<Mutex<bool>>,
    read_only: Arc<Mutex<bool>>,
    acp: AcpRuntime,
    active_turns: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
    mcp_proxy: McpTunnelProxy,
}

impl NodeHost {
    pub fn new(workspace: Option<PathBuf>, read_only: bool) -> Self {
        Self::with_runtime_and_scope(workspace, false, read_only, AcpRuntime::from_env())
    }

    pub fn new_full_disk(default_cwd: Option<PathBuf>, read_only: bool) -> Self {
        let effective = Some(hands::resolve_default_full_disk_cwd(default_cwd.as_deref()));
        Self::with_runtime_and_scope(effective, true, read_only, AcpRuntime::from_env())
    }

    pub fn with_catalog(workspace: Option<PathBuf>, read_only: bool, catalog: AcpCatalog) -> Self {
        Self::with_catalog_and_scope(workspace, false, read_only, catalog)
    }

    pub fn with_catalog_and_scope(
        workspace: Option<PathBuf>,
        full_disk: bool,
        read_only: bool,
        catalog: AcpCatalog,
    ) -> Self {
        Self::with_runtime_and_scope(workspace, full_disk, read_only, AcpRuntime::new(catalog))
    }

    fn with_runtime_and_scope(
        workspace: Option<PathBuf>,
        full_disk: bool,
        read_only: bool,
        acp: AcpRuntime,
    ) -> Self {
        Self {
            workspace: Arc::new(Mutex::new(workspace)),
            full_disk: Arc::new(Mutex::new(full_disk)),
            read_only: Arc::new(Mutex::new(read_only)),
            acp,
            active_turns: Arc::new(Mutex::new(HashMap::new())),
            mcp_proxy: McpTunnelProxy::new(),
        }
    }

    pub fn workspace(&self) -> Option<PathBuf> {
        self.workspace.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_workspace(&self, next: Option<PathBuf>) {
        *self.workspace.lock().unwrap_or_else(|e| e.into_inner()) = next;
    }

    pub fn is_full_disk(&self) -> bool {
        *self.full_disk.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_full_disk(&self, full_disk: bool) {
        *self.full_disk.lock().unwrap_or_else(|e| e.into_inner()) = full_disk;
    }

    pub fn is_read_only(&self) -> bool {
        *self.read_only.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_read_only(&self, read_only: bool) {
        *self.read_only.lock().unwrap_or_else(|e| e.into_inner()) = read_only;
    }

    pub fn refresh_acp_catalog(&self) -> bool {
        self.acp.refresh_catalog()
    }

    pub fn acp_catalog_update_frame(&self) -> Value {
        json!({
            "type": "acp_catalog_update",
            "acpAgents": self.local_acp_agents(),
        })
    }

    pub fn local_acp_agents(&self) -> Vec<AcpAgentInfo> {
        self.acp.list_agents()
    }

    pub fn acp(&self) -> &AcpRuntime {
        &self.acp
    }

    pub fn hello_frame(&self, client_id: &str, client_type: &str, name: &str) -> Value {
        let workspace = self.workspace();
        let full_disk = self.is_full_disk();
        self.refresh_acp_catalog();
        let acp_agents = self.local_acp_agents();
        let mut hello = json!({
            "type": "hello",
            "clientId": client_id,
            "clientType": client_type,
            "protocolVersion": 1,
            "name": name,
            "os": std::env::consts::OS,
            "fullDisk": full_disk,
            "acpAgents": acp_agents,
        });
        if full_disk {
            hello["hands"] = Value::Bool(true);
            let label = if cfg!(windows) {
                workspace
                    .as_ref()
                    .map(|p| {
                        let raw = p.display().to_string();
                        let clean = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
                        format!("ALL_DRIVES ({clean})")
                    })
                    .unwrap_or_else(|| "ALL_DRIVES".to_owned())
            } else {
                workspace
                    .as_ref()
                    .filter(|p| *p != Path::new("/"))
                    .map(|p| format!("/ ({})", p.display()))
                    .unwrap_or_else(|| "/".to_owned())
            };
            hello["workspace"] = Value::String(label);
        } else if let Some(ws) = workspace {
            hello["hands"] = Value::Bool(true);
            hello["workspace"] = Value::String(ws.display().to_string());
        }
        hello
    }

    /// Inspect an incoming server WebSocket JSON frame.
    /// Returns `true` if the frame belongs to the node host (Hands / Remote ACP / MCP tunnel)
    /// and has been dispatched asynchronously without blocking the caller's WS loop.
    pub fn handle_frame(
        &self,
        frame: &Value,
        outbound_tx: mpsc::UnboundedSender<String>,
    ) -> bool {
        self.mcp_proxy.set_outbound(outbound_tx.clone());
        let kind = frame.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "device_command" => {
                let request_id = frame
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let command = frame
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let arguments = frame
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let host = self.clone();
                tokio::spawn(async move {
                    let full_disk = host.is_full_disk();
                    let effective_ws = host.workspace().or_else(|| {
                        if full_disk {
                            Some(hands::resolve_default_full_disk_cwd(None))
                        } else {
                            None
                        }
                    });
                    let (ok, result) = match effective_ws {
                        Some(ws) => match hands::execute_device_command_with_scope(
                            &ws,
                            full_disk,
                            host.is_read_only(),
                            &command,
                            &arguments,
                        )
                        .await
                        {
                            Ok(val) => (true, val),
                            Err(err) => (false, json!({ "error": err })),
                        },
                        None => (false, json!({ "error": "node has no active workspace" })),
                    };
                    let reply = json!({
                        "type": "device_result",
                        "requestId": request_id,
                        "ok": ok,
                        "result": result,
                    });
                    let _ = outbound_tx.send(reply.to_string());
                });
                true
            }
            "acp_probe" => {
                let request_id = frame
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let acp_agent = frame
                    .get("acpAgent")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let refresh = frame
                    .get("refresh")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let host = self.clone();
                tokio::spawn(async move {
                    if refresh {
                        host.acp.clear_probe_cooldown();
                        let _ = outbound_tx.send(host.acp_catalog_update_frame().to_string());
                    }
                    let cwd = host
                        .workspace()
                        .or_else(|| std::env::current_dir().ok())
                        .unwrap_or_else(|| PathBuf::from("."));
                    let agent = host.acp.probe_agent(&acp_agent, &cwd).await;
                    let reply = json!({
                        "type": "acp_probe_result",
                        "requestId": request_id,
                        "agent": agent,
                    });
                    let _ = outbound_tx.send(reply.to_string());
                });
                true
            }
            "acp_turn_start" => {
                let turn_id = frame
                    .get("turnId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let parsed = frame
                    .get("request")
                    .cloned()
                    .and_then(|v| serde_json::from_value::<AcpTurnRequest>(v).ok());
                let Some(mut request) = parsed else {
                    let _ = outbound_tx.send(
                        json!({
                            "type": "acp_turn_done",
                            "turnId": turn_id,
                            "ok": false,
                            "error": "invalid acp_turn_start request payload",
                        })
                        .to_string(),
                    );
                    return true;
                };

                let (cancel_tx, mut cancel_rx) = watch::channel(false);
                self.active_turns
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(turn_id.clone(), cancel_tx);

                let host = self.clone();
                tokio::spawn(async move {
                    // Never trust remote-origin host paths as local writable roots on this machine.
                    request.extra_writable_roots.clear();
                    if request.remote_hands_only {
                        let scratch = std::env::temp_dir().join("astmora-acp-scratch");
                        let _ = std::fs::create_dir_all(&scratch);
                        request.cwd = scratch;
                    } else {
                        // Resolve local working directory cleanly on this machine.
                        if !request.cwd.is_dir() {
                            if let Some(ws) = host.workspace() {
                                request.cwd = ws;
                            } else if let Ok(dir) = std::env::current_dir() {
                                request.cwd = dir;
                            }
                        }
                        if host.is_read_only() {
                            request.read_only = true;
                        }
                    }

                    // Rewrite any cloud `astmora-core` HTTP MCP bridge entry to point at our
                    // local loopback HTTP->WS tunnel so local Claude Code/Codex reaches cloud MCP.
                    if let Ok(proxy_base) = host.mcp_proxy.ensure_started().await {
                        rewrite_mcp_bridge_to_tunnel(&mut request.mcp_servers, &proxy_base, &request.agent_id);
                    }

                    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AcpEvent>();
                    let fwd_out = outbound_tx.clone();
                    let fwd_turn_id = turn_id.clone();
                    let fwd = tokio::spawn(async move {
                        while let Some(ev) = ev_rx.recv().await {
                            let frame = json!({
                                "type": "acp_event",
                                "turnId": fwd_turn_id,
                                "event": ev,
                            });
                            if fwd_out.send(frame.to_string()).is_err() {
                                break;
                            }
                        }
                    });

                    let result = host
                        .acp
                        .run_turn(request, Some(ev_tx), Some(&mut cancel_rx))
                        .await;
                    let _ = fwd.await;

                    host.active_turns
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&turn_id);

                    let done_frame = match result {
                        Ok(outcome) => json!({
                            "type": "acp_turn_done",
                            "turnId": turn_id,
                            "ok": true,
                            "outcome": outcome,
                        }),
                        Err(err) => json!({
                            "type": "acp_turn_done",
                            "turnId": turn_id,
                            "ok": false,
                            "error": err.to_string(),
                        }),
                    };
                    let _ = outbound_tx.send(done_frame.to_string());
                });
                true
            }
            "acp_turn_cancel" => {
                let turn_id = frame
                    .get("turnId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Some(cancel_tx) = self
                    .active_turns
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(turn_id)
                {
                    let _ = cancel_tx.send(true);
                }
                true
            }
            "acp_session_close" => {
                let agent_id = frame
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let window_id = frame
                    .get("windowId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let host = self.clone();
                tokio::spawn(async move {
                    host.acp.close_window(&agent_id, &window_id).await;
                });
                true
            }
            "acp_mcp_response" => {
                let request_id = frame
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let status = frame
                    .get("status")
                    .and_then(Value::as_u64)
                    .unwrap_or(500) as u16;
                let body = frame.get("body").cloned().filter(|v| !v.is_null());
                if !request_id.is_empty() {
                    self.mcp_proxy.resolve_response(request_id, status, body);
                }
                true
            }
            _ => false,
        }
    }

    pub async fn shutdown(&self) {
        let senders: Vec<watch::Sender<bool>> = {
            let mut guard = self.active_turns.lock().unwrap_or_else(|e| e.into_inner());
            guard.drain().map(|(_, tx)| tx).collect()
        };
        for tx in senders {
            let _ = tx.send(true);
        }
        self.acp.close_all().await;
    }
}

fn rewrite_mcp_bridge_to_tunnel(
    servers: &mut [AcpMcpServer],
    proxy_base: &str,
    agent_id: &str,
) {
    for server in servers.iter_mut() {
        if server.name == "astmora-core" {
            if let AcpMcpTransport::Http { url, bearer_token } = &mut server.transport {
                let query_suffix = url
                    .split_once('?')
                    .map(|(_, q)| format!("?{q}"))
                    .unwrap_or_default();
                *url = format!("{proxy_base}/api/mcp/{agent_id}{query_suffix}");
                *bearer_token = None;
            }
        }
    }
}

fn pct_encode_query_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{:02X}", byte)),
        }
    }
    out
}

pub fn ws_url_from_base(base: &str) -> Result<String, String> {
    let trimmed = base.trim().trim_end_matches('/');
    if let Some(rest) = trimmed.strip_prefix("https://") {
        return Ok(format!("wss://{rest}/ws"));
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        return Ok(format!("ws://{rest}/ws"));
    }
    Err(format!("invalid server base URL '{base}' (expected http:// or https://)"))
}

pub fn ws_url_from_base_with_token(
    base: &str,
    device_token: Option<&str>,
) -> Result<String, String> {
    let ws = ws_url_from_base(base)?;
    if let Some(tok) = device_token.map(str::trim).filter(|t| !t.is_empty()) {
        Ok(format!("{ws}?token={}", pct_encode_query_value(tok)))
    } else {
        Ok(ws)
    }
}

/// Persistent headless node loop used by `astmora node` and `astmora-desktop` (Tauri Join Mode).
/// Connects to `<base>/ws`, registers Hands + Remote ACP, handles frames concurrently, and auto-reconnects.
pub async fn run_headless_node(
    base_url: String,
    client_id: String,
    client_type: String,
    name: String,
    host: NodeHost,
    stop_rx: watch::Receiver<bool>,
) {
    run_headless_node_with_options(
        vec![base_url],
        None,
        client_id,
        client_type,
        name,
        host,
        stop_rx,
    )
    .await;
}

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

async fn connect_ws_with_timeout(url: &str, timeout: Duration) -> Result<WsStream, String> {
    match tokio::time::timeout(timeout, tokio_tungstenite::connect_async(url)).await {
        Ok(Ok((socket, _))) => Ok(socket),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err("connect timed out".to_owned()),
    }
}

async fn race_ws_candidates(ws_urls: &[String], timeout: Duration) -> Option<(usize, WsStream)> {
    let mut set: tokio::task::JoinSet<(usize, Result<WsStream, String>)> =
        tokio::task::JoinSet::new();
    for (idx, url) in ws_urls.iter().enumerate() {
        let owned = url.clone();
        set.spawn(async move {
            let res = connect_ws_with_timeout(&owned, timeout).await;
            (idx, res)
        });
    }
    while let Some(joined) = set.join_next().await {
        if let Ok((idx, Ok(socket))) = joined {
            set.abort_all();
            return Some((idx, socket));
        }
    }
    None
}

pub async fn run_headless_node_with_options(
    candidate_bases: Vec<String>,
    device_token: Option<String>,
    client_id: String,
    client_type: String,
    name: String,
    host: NodeHost,
    mut stop_rx: watch::Receiver<bool>,
) {
    let mut ws_urls: Vec<String> = Vec::new();
    for base in candidate_bases {
        if let Ok(url) = ws_url_from_base_with_token(&base, device_token.as_deref()) {
            if !ws_urls.contains(&url) {
                ws_urls.push(url);
            }
        }
    }
    if ws_urls.is_empty() {
        tracing::warn!("no valid server base URL for headless astmora node");
        return;
    }

    let reaper = host.acp().spawn_idle_reaper();
    let mut preferred_idx = 0usize;
    let mut try_preferred_first = true;
    loop {
        if *stop_rx.borrow() {
            break;
        }

        let connect_fut = async {
            if try_preferred_first {
                if let Ok(socket) =
                    connect_ws_with_timeout(&ws_urls[preferred_idx], WS_CONNECT_TIMEOUT).await
                {
                    return Some((preferred_idx, socket));
                }
                if ws_urls.len() > 1 {
                    return race_ws_candidates(&ws_urls, WS_CONNECT_TIMEOUT).await;
                }
                None
            } else if ws_urls.len() == 1 {
                connect_ws_with_timeout(&ws_urls[0], WS_CONNECT_TIMEOUT)
                    .await
                    .ok()
                    .map(|socket| (0, socket))
            } else {
                race_ws_candidates(&ws_urls, WS_CONNECT_TIMEOUT).await
            }
        };

        let connected = tokio::select! {
            _ = stop_rx.changed(), if !*stop_rx.borrow() => None,
            res = connect_fut => res,
        };
        if *stop_rx.borrow() {
            break;
        }

        let mut had_session = false;
        if let Some((win_idx, socket)) = connected {
            preferred_idx = win_idx;
            try_preferred_first = true;
            let (mut ws_tx, mut ws_rx) = socket.split();
            let hello = host.hello_frame(&client_id, &client_type, &name);
            if ws_tx.send(Message::Text(hello.to_string())).await.is_ok() {
                had_session = true;
                let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
                let writer = tokio::spawn(async move {
                    while let Some(text) = out_rx.recv().await {
                        if ws_tx.send(Message::Text(text)).await.is_err() {
                            break;
                        }
                    }
                });
                let mut heartbeat = tokio::time::interval(Duration::from_secs(20));
                heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tokio::select! {
                        changed = stop_rx.changed() => {
                            if changed.is_err() || *stop_rx.borrow() {
                                break;
                            }
                        }
                        _ = heartbeat.tick() => {
                            if host.refresh_acp_catalog() {
                                let _ = out_tx.send(host.acp_catalog_update_frame().to_string());
                            }
                            if out_tx.send(json!({ "type": "ping" }).to_string()).is_err() {
                                break;
                            }
                        }
                        incoming = ws_rx.next() => {
                            match incoming {
                                Some(Ok(Message::Text(text))) => {
                                    if let Ok(val) = serde_json::from_str::<Value>(&text) {
                                        host.handle_frame(&val, out_tx.clone());
                                    }
                                }
                                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                                _ => {}
                            }
                        }
                    }
                }
                drop(out_tx);
                writer.abort();
                let _ = writer.await;
            }
        } else {
            try_preferred_first = false;
        }

        if *stop_rx.borrow() {
            break;
        }
        let delay = if had_session {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(2)
        };
        tokio::select! {
            _ = stop_rx.changed() => {}
            _ = tokio::time::sleep(delay) => {}
        }
    }
    reaper.abort();
    host.shutdown().await;
}

/// Resolve workspace path helper re-exported for callers.
pub fn resolve_workspace(explicit_cwd: Option<&Path>) -> Option<PathBuf> {
    hands::resolve_workspace(explicit_cwd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ws_url_with_token_formats_cleanly() {
        assert_eq!(
            ws_url_from_base_with_token("http://10.0.0.2:8000/", None).unwrap(),
            "ws://10.0.0.2:8000/ws"
        );
        assert_eq!(
            ws_url_from_base_with_token("https://hub.example.com", Some("tok+a/b=1")).unwrap(),
            "wss://hub.example.com/ws?token=tok%2Ba%2Fb%3D1"
        );
    }

    #[test]
    fn node_host_full_disk_sets_hello_flags() {
        let dir = tempfile::tempdir().unwrap();
        let host = NodeHost::new_full_disk(Some(dir.path().to_path_buf()), false);
        assert!(host.is_full_disk());
        let hello = host.hello_frame("dev-1", "desktop", "PC-B");
        assert_eq!(hello["hands"], true);
        assert_eq!(hello["fullDisk"], true);
        let expected = std::fs::canonicalize(dir.path()).unwrap();
        let ws = hello["workspace"].as_str().unwrap();
        assert!(
            ws.contains(expected.to_string_lossy().trim_start_matches(r"\\?\")),
            "expected workspace label to advertise default cwd: {ws}"
        );
    }

    #[tokio::test]
    async fn race_ws_candidates_skips_unreachable_routes_quickly() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let _ws = tokio_tungstenite::accept_async(stream).await;
            }
        });

        let urls = vec![
            "ws://127.0.0.1:1/ws".to_owned(),
            "ws://192.0.2.1:8000/ws".to_owned(),
            format!("ws://{addr}/ws"),
        ];
        let started = std::time::Instant::now();
        let res = race_ws_candidates(&urls, Duration::from_secs(3)).await;
        let elapsed = started.elapsed();

        let (idx, _ws) = res.expect("working WS route should win race");
        assert_eq!(idx, 2);
        assert!(
            elapsed < Duration::from_millis(1500),
            "expected fast parallel race, took {elapsed:?}"
        );
        let _ = srv.await;
    }

    #[test]
    fn rewrite_mcp_bridge_to_tunnel_preserves_hands_query_params() {
        let mut servers = vec![AcpMcpServer::http(
            "astmora-core",
            "http://127.0.0.1:8000/api/mcp/win-coder?session=main&hands=dev-win-b",
            Some("secret-token".into()),
        )];
        rewrite_mcp_bridge_to_tunnel(&mut servers, "http://127.0.0.1:41234", "win-coder");
        assert_eq!(
            servers[0].http_endpoint(),
            Some((
                "http://127.0.0.1:41234/api/mcp/win-coder?session=main&hands=dev-win-b",
                None
            ))
        );
    }

    #[tokio::test]
    async fn mcp_proxy_handles_get_405_and_forwards_query_on_post() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let proxy = McpTunnelProxy::new();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
        proxy.set_outbound(out_tx);
        let base = proxy.ensure_started().await.unwrap();
        let addr = base.trim_start_matches("http://");

        // 1. GET returns 405 Method Not Allowed immediately (needed by Claude Streamable HTTP probe).
        let mut get_stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        get_stream
            .write_all(b"GET /api/mcp/win-coder?session=main&hands=dev-win-b HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .await
            .unwrap();
        let mut get_resp = Vec::new();
        get_stream.read_to_end(&mut get_resp).await.unwrap();
        assert!(String::from_utf8_lossy(&get_resp).starts_with("HTTP/1.1 405 Method Not Allowed"));

        // 2. POST forwards `query` inside the WS `acp_mcp_request` frame and returns WS reply.
        let mut post_stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        let req = format!(
            "POST /api/mcp/win-coder?session=main&hands=dev-win-b HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        post_stream.write_all(req.as_bytes()).await.unwrap();

        let ws_raw = out_rx.recv().await.unwrap();
        let ws_val: Value = serde_json::from_str(&ws_raw).unwrap();
        assert_eq!(ws_val["type"], "acp_mcp_request");
        assert_eq!(ws_val["agentId"], "win-coder");
        assert_eq!(ws_val["query"], "session=main&hands=dev-win-b");
        proxy.resolve_response(
            ws_val["requestId"].as_str().unwrap(),
            200,
            Some(json!({"jsonrpc":"2.0","id":1,"result":{"tools":[]}})),
        );
        let mut post_resp = Vec::new();
        post_stream.read_to_end(&mut post_resp).await.unwrap();
        let post_text = String::from_utf8_lossy(&post_resp);
        assert!(post_text.starts_with("HTTP/1.1 200 OK"));
        assert!(post_text.contains("\"tools\":[]"));
    }
}
