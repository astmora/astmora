use serde_json::{json, Value};

use super::{
    engine::Runtime,
    tool_defs::bridge_advertised_tool_definitions_for_context,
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
    pub read_only: bool,
}

impl McpBridgeContext {
    pub fn from_query(session: Option<&str>, hands: Option<&str>) -> Self {
        Self::from_query_full(session, hands, false)
    }

    pub fn from_query_full(session: Option<&str>, hands: Option<&str>, read_only: bool) -> Self {
        let session_id = session
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let hands_mode = match hands.map(str::trim).filter(|s| !s.is_empty()) {
            None => McpHandsMode::None,
            Some(raw)
                if raw.eq_ignore_ascii_case("local") || raw.eq_ignore_ascii_case("server") =>
            {
                McpHandsMode::LocalHost
            }
            Some(raw) => McpHandsMode::RemoteDevice(raw.to_owned()),
        };
        Self {
            session_id,
            hands_mode,
            read_only,
        }
    }

    pub fn from_query_str(raw: Option<&str>) -> Self {
        let Some(q) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self::default();
        };
        let mut session = None;
        let mut hands = None;
        let mut read_only = false;
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                let decoded = pct_decode_query(v);
                match k.trim() {
                    "session" => session = Some(decoded),
                    "hands" => hands = Some(decoded),
                    "ro" | "read_only" => {
                        let flag = decoded.trim().to_ascii_lowercase();
                        read_only = matches!(flag.as_str(), "1" | "true" | "yes");
                    }
                    _ => {}
                }
            }
        }
        Self::from_query_full(session.as_deref(), hands.as_deref(), read_only)
    }
}

fn pct_decode_query(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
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
    /// Transport-agnostic Streamable MCP JSON-RPC 2.0 handler.
    /// `tools/list` advertises `memory_recall`, `memory_write`, `schedule`, and `mcp_call`.
    /// Other host tools stay callable by name; the catalog discloses them on demand.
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

        if let Err(err) = self.agents().get(agent_id) {
            return McpBridgeResponse::NotFound(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": { "code": -32004, "message": err.to_string() }
            }));
        }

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
                // Plugins and the rest of the host tool surface stay behind `mcp_call`.
                // File and terminal calls from an ACP client hit `read` / `bash` directly and
                // are not advertised as separate tools here.
                let is_split = ctx.hands_mode != McpHandsMode::None;
                let defs =
                    bridge_advertised_tool_definitions_for_context(is_split, ctx.read_only);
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
