use super::*;

/// Streams a Mesh RPC response body into memory with a strict byte budget, rejecting oversized
/// bodies both by declared `Content-Length` and by actual accumulated bytes.
pub(super) async fn read_bounded_response_text(
    resp: reqwest::Response,
    max_bytes: usize,
) -> Result<String, String> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(format!(
                "Mesh RPC 响应体过大（{len} 字节，超过 {max_bytes} 字节上限）"
            ));
        }
    }
    let mut buf: Vec<u8> = Vec::new();
    let mut stream = Box::pin(resp.bytes_stream());
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("读取 Mesh RPC 响应失败：{e}"))?;
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("Mesh RPC 响应体超过 {max_bytes} 字节上限"));
        }
        buf.extend_from_slice(&chunk);
    }
    String::from_utf8(buf).map_err(|e| format!("Mesh RPC 响应不是合法 UTF-8：{e}"))
}

/// Sends one ACP control frame over the remote Mesh WebSocket under a strict timeout so a
/// half-open remote peer can never block cancellation. Returns whether the frame was flushed.
pub(super) async fn send_control_frame<S>(tx: &mut S, msg: WsMessage) -> bool
where
    S: Sink<WsMessage> + Unpin,
{
    matches!(
        tokio::time::timeout(MESH_ACP_WS_CONTROL_TIMEOUT, tx.send(msg)).await,
        Ok(Ok(()))
    )
}

/// Closes the remote ACP WebSocket under the same control-frame timeout budget.
pub(super) async fn close_control_stream<S>(tx: &mut S)
where
    S: Sink<WsMessage> + Unpin,
{
    let _ = tokio::time::timeout(MESH_ACP_WS_CONTROL_TIMEOUT, tx.close()).await;
}


impl MeshManager {
    pub(super) async fn rpc_post_json(
        &self,
        node_id: &str,
        path: &str,
        body: &Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let mut last_err = String::new();
        for attempt in 0..2 {
            let tunnel = self.open_tunnel(node_id).await?;
            let url = format!("{}{}", tunnel.local_url.trim_end_matches('/'), path);
            match self
                .http
                .post(&url)
                .json(body)
                .timeout(timeout)
                .send()
                .await
            {
                Ok(resp) => {
                    let status = resp.status();
                    let text =
                        read_bounded_response_text(resp, MAX_MESH_RPC_RESPONSE_BYTES).await?;
                    if status.is_success() {
                        return serde_json::from_str::<Value>(&text)
                            .map_err(|e| format!("Mesh RPC 响应解析失败：{e}"));
                    }
                    let msg = serde_json::from_str::<Value>(&text)
                        .ok()
                        .and_then(|v| {
                            v.get("error")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned)
                        })
                        .unwrap_or_else(|| text.chars().take(240).collect());
                    return Err(format!("Mesh RPC HTTP {status}: {msg}"));
                }
                Err(err) => {
                    last_err = format!("Mesh RPC 请求失败：{err}");
                    if attempt == 0 {
                        let _ = self.close_tunnel(node_id).await;
                        continue;
                    }
                }
            }
        }
        Err(last_err)
    }

    pub(super) async fn rpc_get_json(
        &self,
        node_id: &str,
        path: &str,
        timeout: Duration,
    ) -> Result<Value, String> {
        let mut last_err = String::new();
        for attempt in 0..2 {
            let tunnel = self.open_tunnel(node_id).await?;
            let url = format!("{}{}", tunnel.local_url.trim_end_matches('/'), path);
            match self.http.get(&url).timeout(timeout).send().await {
                Ok(resp) => {
                    let status = resp.status();
                    let text =
                        read_bounded_response_text(resp, MAX_MESH_RPC_RESPONSE_BYTES).await?;
                    if status.is_success() {
                        return serde_json::from_str::<Value>(&text)
                            .map_err(|e| format!("Mesh RPC 响应解析失败：{e}"));
                    }
                    let msg = serde_json::from_str::<Value>(&text)
                        .ok()
                        .and_then(|v| {
                            v.get("error")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned)
                        })
                        .unwrap_or_else(|| text.chars().take(240).collect());
                    return Err(format!("Mesh RPC HTTP {status}: {msg}"));
                }
                Err(err) => {
                    last_err = format!("Mesh RPC 请求失败：{err}");
                    if attempt == 0 {
                        let _ = self.close_tunnel(node_id).await;
                        continue;
                    }
                }
            }
        }
        Err(last_err)
    }

    pub async fn fetch_remote_info(&self, node_id: &str) -> Result<Value, String> {
        let clean = node_id.trim();
        let val = self
            .rpc_get_json(clean, "/api/mesh/rpc/info", Duration::from_secs(10))
            .await?;
        let mut cache = self.peer_cache.write().unwrap_or_else(|e| e.into_inner());
        if let Some(ws) = val
            .get("workspace")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            cache.workspaces.insert(clean.to_owned(), ws.to_owned());
        }
        if let Some(arr) = val.get("acp_agents") {
            if let Ok(parsed) = serde_json::from_value::<Vec<AcpAgentInfo>>(arr.clone()) {
                cache.acp_agents.insert(clean.to_owned(), parsed);
            }
        }
        Ok(val)
    }

    pub async fn execute_workspace_tool(
        &self,
        node_id: &str,
        tool_name: &str,
        arguments: &Value,
    ) -> ToolExecutionOutput {
        let payload = json!({
            "name": tool_name,
            "arguments": arguments,
        });
        match self
            .rpc_post_json(
                node_id.trim(),
                "/api/mesh/rpc/tool",
                &payload,
                Duration::from_secs(315),
            )
            .await
        {
            Ok(val) => {
                let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
                let content = val
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let error_code = val
                    .get("error_code")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let tool_path = val
                    .get("tool_path")
                    .and_then(Value::as_str)
                    .map(|p| format!("mesh:{}:{p}", node_id.trim()));
                let tool_paths = val
                    .get("tool_paths")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(|p| format!("mesh:{}:{p}", node_id.trim()))
                            .collect()
                    })
                    .unwrap_or_default();
                ToolExecutionOutput {
                    ok,
                    content,
                    images: Vec::new(),
                    tool_path,
                    tool_paths,
                    fork_done_summary: None,
                    compact_applied: None,
                    error_code,
                    spilled_path: None,
                }
            }
            Err(err) => ToolExecutionOutput::err(format!(
                "Mesh 远端节点 '{}' 执行 `{tool_name}` 失败：{err}",
                node_id.trim()
            )),
        }
    }

    pub async fn fetch_remote_acp_agents(
        &self,
        node_id: &str,
        refresh: bool,
    ) -> Result<Vec<AcpAgentInfo>, String> {
        let clean = node_id.trim();
        let path = if refresh {
            "/api/mesh/rpc/acp/agents?refresh=true"
        } else {
            "/api/mesh/rpc/acp/agents"
        };
        let val = self
            .rpc_get_json(clean, path, Duration::from_secs(15))
            .await?;
        let agents_val = val.get("agents").cloned().unwrap_or_else(|| json!([]));
        let agents: Vec<AcpAgentInfo> = serde_json::from_value(agents_val)
            .map_err(|e| format!("解析远端 ACP 列表失败：{e}"))?;
        self.peer_cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .acp_agents
            .insert(clean.to_owned(), agents.clone());
        Ok(agents)
    }

    pub async fn probe_remote_acp_agent(
        &self,
        node_id: &str,
        acp_agent: &str,
        refresh: bool,
    ) -> Result<Option<AcpAgentInfo>, String> {
        let clean = node_id.trim();
        let safe_agent = validate_rpc_path_segment(acp_agent, "ACP 代理 ID")?;
        let path = format!(
            "/api/mesh/rpc/acp/agents/{}/probe?refresh={}",
            safe_agent,
            if refresh { "true" } else { "false" }
        );
        let val = self
            .rpc_post_json(clean, &path, &json!({}), Duration::from_secs(25))
            .await?;
        let info: AcpAgentInfo =
            serde_json::from_value(val).map_err(|e| format!("解析远端 ACP 探测结果失败：{e}"))?;
        let mut cache = self.peer_cache.write().unwrap_or_else(|e| e.into_inner());
        let entry = cache.acp_agents.entry(clean.to_owned()).or_default();
        if let Some(slot) = entry.iter_mut().find(|a| a.id == info.id) {
            *slot = info.clone();
        } else {
            entry.push(info.clone());
        }
        Ok(Some(info))
    }

    pub async fn run_remote_acp_turn(
        &self,
        node_id: &str,
        mut request: AcpTurnRequest,
        events: Option<mpsc::UnboundedSender<AcpEvent>>,
        mut cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<AcpTurnOutcome, AcpError> {
        if cancel.as_deref().is_some_and(|rx| *rx.borrow()) {
            return Err(AcpError::Stopped);
        }
        // Preserve the local loopback `astmora-core` HTTP MCP bridge locally so we can
        // serve reverse `mcp_request` frames over the Mesh ACP WebSocket without exposing
        // our local bearer token or loopback URL to the remote peer.
        let local_mcp_bridge: Option<(String, Option<String>)> = request
            .mcp_servers
            .iter()
            .find(|srv| srv.name == "astmora-core" && !is_remote_reachable_mcp_server(srv))
            .and_then(|srv| {
                srv.http_endpoint()
                    .map(|(url, tok)| (url.to_owned(), tok.map(ToOwned::to_owned)))
            });
        request.mcp_servers.retain(is_remote_reachable_mcp_server);

        let clean = node_id.trim();
        let mut ws_stream = None;
        let mut connect_err = String::new();
        for attempt in 0..2 {
            if cancel.as_deref().is_some_and(|rx| *rx.borrow()) {
                return Err(AcpError::Stopped);
            }
            let tunnel = self
                .open_tunnel(clean)
                .await
                .map_err(AcpError::Unavailable)?;
            let ws_url = format!(
                "{}/api/mesh/rpc/acp/turn/ws",
                tunnel
                    .local_url
                    .trim_end_matches('/')
                    .replacen("http://", "ws://", 1)
                    .replacen("https://", "wss://", 1)
            );
            let connected = match cancel.as_deref_mut() {
                Some(rx) => {
                    tokio::select! {
                        biased;
                        changed = rx.changed() => {
                            if changed.is_ok() && *rx.borrow() {
                                return Err(AcpError::Stopped);
                            }
                            tokio::time::timeout(
                                MESH_ACP_WS_CONNECT_TIMEOUT,
                                tokio_tungstenite::connect_async(&ws_url),
                            )
                            .await
                        }
                        res = tokio::time::timeout(
                            MESH_ACP_WS_CONNECT_TIMEOUT,
                            tokio_tungstenite::connect_async(&ws_url),
                        ) => res,
                    }
                }
                None => {
                    tokio::time::timeout(
                        MESH_ACP_WS_CONNECT_TIMEOUT,
                        tokio_tungstenite::connect_async(&ws_url),
                    )
                    .await
                }
            };
            match connected {
                Ok(Ok((stream, _))) => {
                    ws_stream = Some(stream);
                    break;
                }
                Ok(Err(err)) => {
                    connect_err = format!("连接远端 Mesh ACP 隧道失败：{err}");
                }
                Err(_) => {
                    connect_err = "连接远端 Mesh ACP 隧道超时".to_owned();
                }
            }
            if attempt == 0 {
                let _ = self.close_tunnel(clean).await;
            }
        }
        let Some(stream) = ws_stream else {
            return Err(AcpError::Unavailable(connect_err));
        };

        let (mut ws_tx, mut ws_rx) = stream.split();
        let start_frame = json!({
            "type": "start",
            "request": request,
            "mcp_tunnel": local_mcp_bridge.is_some(),
        })
        .to_string();
        tokio::time::timeout(
            MESH_ACP_WS_CONTROL_TIMEOUT,
            ws_tx.send(WsMessage::Text(start_frame.into())),
        )
        .await
        .map_err(|_| AcpError::Unavailable("发送 Mesh ACP 请求超时".to_owned()))?
        .map_err(|e| AcpError::Unavailable(format!("发送 Mesh ACP 请求失败：{e}")))?;

        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<WsMessage>();
        let mut mcp_tasks = tokio::task::JoinSet::new();

        loop {
            let next_msg = if let Some(rx) = cancel.as_deref_mut() {
                if *rx.borrow() {
                    mcp_tasks.abort_all();
                    let _ = send_control_frame(
                        &mut ws_tx,
                        WsMessage::Text(json!({ "type": "cancel" }).to_string().into()),
                    )
                    .await;
                    close_control_stream(&mut ws_tx).await;
                    return Err(AcpError::Stopped);
                }
                tokio::select! {
                    biased;
                    changed = rx.changed() => {
                        if changed.is_ok() && *rx.borrow() {
                            mcp_tasks.abort_all();
                            let _ = send_control_frame(
                                &mut ws_tx,
                                WsMessage::Text(json!({ "type": "cancel" }).to_string().into()),
                            )
                            .await;
                            close_control_stream(&mut ws_tx).await;
                            return Err(AcpError::Stopped);
                        }
                        continue;
                    }
                    Some(outbound) = out_rx.recv() => {
                        let _ = send_control_frame(&mut ws_tx, outbound).await;
                        continue;
                    }
                    msg = ws_rx.next() => msg,
                }
            } else {
                tokio::select! {
                    biased;
                    Some(outbound) = out_rx.recv() => {
                        let _ = send_control_frame(&mut ws_tx, outbound).await;
                        continue;
                    }
                    msg = ws_rx.next() => msg,
                }
            };

            let Some(msg) = next_msg else {
                mcp_tasks.abort_all();
                return Err(AcpError::Process("远端 Mesh ACP 流提前关闭".into()));
            };
            let msg = msg.map_err(|e| {
                mcp_tasks.abort_all();
                AcpError::Process(format!("Mesh ACP 流读取失败：{e}"))
            })?;
            match msg {
                WsMessage::Text(text) => {
                    let Ok(val) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    match val.get("type").and_then(Value::as_str).unwrap_or("") {
                        "event" => {
                            if let Some(ev_val) = val.get("event") {
                                if let Ok(ev) = serde_json::from_value::<AcpEvent>(ev_val.clone()) {
                                    if let Some(ref tx) = events {
                                        let _ = tx.send(ev);
                                    }
                                }
                            }
                        }
                        "mcp_request" => {
                            let req_id = val
                                .get("requestId")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_owned();
                            let payload = val.get("payload").cloned().unwrap_or(Value::Null);
                            let Some((bridge_url, bridge_token)) = local_mcp_bridge.clone() else {
                                let _ = out_tx.send(WsMessage::Text(
                                    json!({
                                        "type": "mcp_response",
                                        "requestId": req_id,
                                        "status": 404,
                                        "body": { "error": "no local MCP bridge attached" },
                                    })
                                    .to_string()
                                    .into(),
                                ));
                                continue;
                            };
                            let http = self.http.clone();
                            let reply_tx = out_tx.clone();
                            mcp_tasks.spawn(async move {
                                let mut req = http
                                    .post(&bridge_url)
                                    .timeout(Duration::from_secs(320))
                                    .json(&payload);
                                if let Some(tok) = bridge_token
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|t| !t.is_empty())
                                {
                                    req = req.bearer_auth(tok);
                                }
                                let (status, body) = match req.send().await {
                                    Ok(resp) => {
                                        let code = resp.status().as_u16();
                                        let text = resp.text().await.unwrap_or_default();
                                        let body = if code == 202 || text.trim().is_empty() {
                                            None
                                        } else {
                                            Some(
                                                serde_json::from_str::<Value>(&text)
                                                    .unwrap_or_else(|_| json!({ "error": text })),
                                            )
                                        };
                                        (code, body)
                                    }
                                    Err(err) => (
                                        502,
                                        Some(json!({
                                            "jsonrpc": "2.0",
                                            "id": payload.get("id").cloned().unwrap_or(Value::Null),
                                            "error": {
                                                "code": -32000,
                                                "message": format!("local MCP bridge unreachable: {err}")
                                            }
                                        })),
                                    ),
                                };
                                let _ = reply_tx.send(WsMessage::Text(
                                    json!({
                                        "type": "mcp_response",
                                        "requestId": req_id,
                                        "status": status,
                                        "body": body,
                                    })
                                    .to_string()
                                    .into(),
                                ));
                            });
                        }
                        "done" => {
                            mcp_tasks.abort_all();
                            let out_val = val.get("outcome").cloned().unwrap_or(Value::Null);
                            let outcome: AcpTurnOutcome =
                                serde_json::from_value(out_val).map_err(|e| {
                                    AcpError::Protocol(format!("解析远端 ACP 结果失败：{e}"))
                                })?;
                            close_control_stream(&mut ws_tx).await;
                            return Ok(outcome);
                        }
                        "error" => {
                            mcp_tasks.abort_all();
                            let err_msg = val
                                .get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("远端 ACP 执行失败")
                                .to_owned();
                            close_control_stream(&mut ws_tx).await;
                            if err_msg.contains("stopped") || err_msg.contains("cancelled") {
                                return Err(AcpError::Stopped);
                            }
                            return Err(AcpError::Process(err_msg));
                        }
                        _ => {}
                    }
                }
                WsMessage::Ping(payload) => {
                    let _ = send_control_frame(&mut ws_tx, WsMessage::Pong(payload)).await;
                }
                WsMessage::Close(_) => {
                    mcp_tasks.abort_all();
                    return Err(AcpError::Process("远端 Mesh ACP 连接已关闭".into()));
                }
                _ => {}
            }
        }
    }

    pub async fn close_remote_acp_window(&self, node_id: &str, agent_id: &str, window_id: &str) {
        self.close_remote_acp_window_with_agent(node_id, agent_id, window_id, None)
            .await;
    }

    pub async fn close_remote_acp_window_with_agent(
        &self,
        node_id: &str,
        agent_id: &str,
        window_id: &str,
        acp_agent: Option<&str>,
    ) {
        let mut payload = json!({
            "agent_id": agent_id,
            "window_id": window_id,
        });
        if let Some(engine) = acp_agent.map(str::trim).filter(|s| !s.is_empty()) {
            payload["acp_agent"] = json!(engine);
        }
        let _ = self
            .rpc_post_json(
                node_id.trim(),
                "/api/mesh/rpc/acp/close",
                &payload,
                Duration::from_secs(5),
            )
            .await;
    }

}
