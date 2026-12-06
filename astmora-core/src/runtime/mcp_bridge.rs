use serde_json::{json, Value};

use crate::domain::MAIN_SESSION_ID;

use super::{
    engine::Runtime,
    tool_defs::{bridge_hands_tool_definitions, bridge_tool_definitions},
};

pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// Target Hands execution scope attached to an ACP MCP bridge URL (`?session=...&hands=...`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum McpHandsMode {
    /// Same-machine ACP: expose only Astmora core tools (`memory_recall`, `memory_write`, `schedule`).
    #[default]
    None,
    /// Brain/Hands split where Hands is the Center Host (`hands=local`).
    LocalHost,
    /// Brain/Hands split where Hands is a paired remote device (`hands=<device_id>`).
    RemoteDevice(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpBridgeContext {
    pub session_id: Option<String>,
    pub hands_mode: McpHandsMode,
}

impl McpBridgeContext {
    pub fn from_query(session: Option<&str>, hands: Option<&str>) -> Self {
        let session_id = session
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let hands_mode = match hands.map(str::trim).filter(|s| !s.is_empty()) {
            None => McpHandsMode::None,
            Some(raw) if raw.eq_ignore_ascii_case("local") || raw.eq_ignore_ascii_case("server") => {
                McpHandsMode::LocalHost
            }
            Some(raw) => McpHandsMode::RemoteDevice(raw.to_owned()),
        };
        Self {
            session_id,
            hands_mode,
        }
    }
}

/// Transport-agnostic response produced by the pure-logic MCP Bridge handler.
/// Web/HTTP or local IPC hosts map this enum directly onto their transport layer.
#[derive(Clone, Debug, PartialEq)]
pub enum McpBridgeResponse {
    /// Bearer token mismatch (maps to HTTP 401).
    Unauthorized(Value),
    /// Target `agent_id` does not exist (maps to HTTP 404).
    NotFound(Value),
    /// JSON-RPC notification processed with no response body (maps to HTTP 202).
    Accepted,
    /// JSON-RPC 2.0 response payload (maps to HTTP 200).
    Ok(Value),
}

impl Runtime {
    /// Transport-agnostic Streamable MCP JSON-RPC 2.0 handler exposing core Astmora tools
    /// (`memory_recall`, `memory_write`, `schedule`) to external ACP subprocesses.
    /// Zero dependency on Axum or any HTTP server framework.
    pub async fn handle_mcp_bridge_request(
        &self,
        agent_id: &str,
        provided_bearer_token: Option<&str>,
        payload: &Value,
    ) -> McpBridgeResponse {
        self.handle_mcp_bridge_request_with_context(
            agent_id,
            provided_bearer_token,
            payload,
            &McpBridgeContext::default(),
        )
        .await
    }

    pub async fn handle_mcp_bridge_request_with_context(
        &self,
        agent_id: &str,
        provided_bearer_token: Option<&str>,
        payload: &Value,
        ctx: &McpBridgeContext,
    ) -> McpBridgeResponse {
        if let Some(expected_token) = self.mcp_bridge_token() {
            let provided = provided_bearer_token.map(str::trim);
            if provided != Some(expected_token.as_str()) {
                return McpBridgeResponse::Unauthorized(json!({
                    "jsonrpc": "2.0",
                    "id": payload.get("id").cloned().unwrap_or(Value::Null),
                    "error": { "code": -32001, "message": "unauthorized MCP bridge token" }
                }));
            }
        }

        let id = payload.get("id").cloned();
        let method = payload
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();

        // JSON-RPC notifications carry no `id` and expect 202 Accepted with empty body.
        if id.is_none() || method.starts_with("notifications/") {
            return McpBridgeResponse::Accepted;
        }
        let req_id = id.unwrap_or(Value::Null);

        let agent = match self.agents().get(agent_id) {
            Ok(agent) => agent,
            Err(err) => {
                return McpBridgeResponse::NotFound(json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": { "code": -32004, "message": err.to_string() }
                }));
            }
        };

        let response = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "astmora-core-bridge",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }
            }),
            "ping" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {}
            }),
            "tools/list" => {
                let mut defs = bridge_tool_definitions();
                match &ctx.hands_mode {
                    McpHandsMode::None => {}
                    McpHandsMode::RemoteDevice(device_id) => {
                        let dev_ctx = self
                            .extensions()
                            .remote_workspace_executor()
                            .and_then(|exec| exec.device_context(device_id));
                        let (label, os, default_cwd) = match dev_ctx {
                            Some(dc) => {
                                let label = if dc.name.trim().is_empty() {
                                    dc.device_id
                                } else {
                                    dc.name
                                };
                                (label, dc.os, dc.default_cwd)
                            }
                            None => (device_id.clone(), None, None),
                        };
                        defs.extend(bridge_hands_tool_definitions(
                            &label,
                            os.as_deref(),
                            default_cwd.as_deref(),
                        ));
                    }
                    McpHandsMode::LocalHost => {
                        let session_id = ctx.session_id.as_deref().unwrap_or(MAIN_SESSION_ID);
                        let session = self
                            .sessions()
                            .get(&agent.id, session_id)
                            .await
                            .ok()
                            .unwrap_or_else(|| crate::domain::HotSession::new_main(&agent.id));
                        let cwd = self.resolve_session_cwd(&agent, &session);
                        let cwd_str = cwd.to_string_lossy().into_owned();
                        defs.extend(bridge_hands_tool_definitions(
                            "center-host",
                            Some(std::env::consts::OS),
                            Some(&cwd_str),
                        ));
                    }
                }
                let tools: Vec<Value> = defs
                    .into_iter()
                    .map(|def| {
                        json!({
                            "name": def.name,
                            "description": def.description,
                            "inputSchema": def.parameters,
                        })
                    })
                    .collect();
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": { "tools": tools }
                })
            }
            "tools/call" => {
                let params = payload.get("params").cloned().unwrap_or_else(|| json!({}));
                let tool_name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let arguments = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));

                if tool_name.is_empty() {
                    json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": { "code": -32602, "message": "missing required params.name" }
                    })
                } else {
                    match self
                        .invoke_bridge_tool_with_context(agent_id, tool_name, &arguments, ctx)
                        .await
                    {
                        Ok(out) => json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": {
                                "content": [{ "type": "text", "text": out.content }],
                                "isError": !out.ok,
                            }
                        }),
                        Err(err) => json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": { "code": -32000, "message": err.to_string() }
                        }),
                    }
                }
            }
            other => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": { "code": -32601, "message": format!("method not found: {other}") }
            }),
        };

        McpBridgeResponse::Ok(response)
    }
}
