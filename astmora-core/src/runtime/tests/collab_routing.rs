#![allow(unused_imports)]
use super::*;

#[tokio::test]
async fn native_mcp_stdio_and_streamable_http_end_to_end_with_capability_scoping_and_images() {
    use axum::{
        extract::State,
        http::{HeaderMap, StatusCode},
        response::{IntoResponse, Response},
        routing::post,
        Json, Router,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    // 1. Write a real Python 3 stdio MCP server supporting initialize, tools/list, tools/call (text + image + stateful counter).
    let stdio_script = tmp.path().join("mock_mcp_stdio.py");
    std::fs::write(
        &stdio_script,
        r#"#!/usr/bin/env python3
import json, sys

PNG_1X1_B64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
call_count = 0

for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    req_id = msg.get("id")
    method = msg.get("method", "")
    params = msg.get("params") or {}
    if req_id is None:
        continue
    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "mock-stdio-mcp", "version": "1.0.0"},
            },
        }
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": [
                    {
                        "name": "calc_metric",
                        "description": "Compute a deterministic metric",
                        "inputSchema": {
                            "type": "object",
                            "properties": {"a": {"type": "integer"}, "b": {"type": "integer"}},
                            "required": ["a", "b"],
                        },
                    },
                    {
                        "name": "render_badge",
                        "description": "Return a 1x1 PNG multimodal image attachment",
                        "inputSchema": {"type": "object", "properties": {}},
                    },
                ]
            },
        }
    elif method == "tools/call":
        call_count += 1
        name = params.get("name")
        args = params.get("arguments") or {}
        if name == "calc_metric":
            a = int(args.get("a", 0))
            b = int(args.get("b", 0))
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": f"sum={a+b};calls={call_count}"}],
                    "structuredContent": {"sum": a + b, "calls": call_count},
                    "isError": False,
                },
            }
        elif name == "render_badge":
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [
                        {"type": "text", "text": f"badge_ready;calls={call_count}"},
                        {"type": "image", "data": PNG_1X1_B64, "mimeType": "image/png"},
                    ],
                    "isError": False,
                },
            }
        else:
            resp = {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": f"unknown tool: {name}"}],
                    "isError": True,
                },
            }
    else:
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "error": {"code": -32601, "message": f"method not found: {method}"},
        }
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
    )
    .unwrap();

    // 2. Spawn an in-process Streamable HTTP MCP server checking Bearer token, Mcp-Session-Id,
    //    SSE `text/event-stream` framing for `tools/list`, and 404 session-expiry auto-recovery!
    #[derive(Clone)]
    struct MockHttpMcpState {
        expected_token: String,
        init_count: Arc<AtomicUsize>,
        expire_once: Arc<AtomicUsize>,
    }

    async fn mock_http_mcp_handler(
        State(st): State<MockHttpMcpState>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> Response {
        let auth = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if auth != format!("Bearer {}", st.expected_token) {
            return (StatusCode::UNAUTHORIZED, "missing bearer token").into_response();
        }
        let method = body.get("method").and_then(Value::as_str).unwrap_or("");
        let req_id = body.get("id").cloned();

        if method == "initialize" {
            let n = st.init_count.fetch_add(1, Ordering::SeqCst) + 1;
            let sid = format!("sess-http-{n}");
            let payload = json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "mock-http-mcp", "version": "2.0.0"}
                }
            });
            return (StatusCode::OK, [("mcp-session-id", sid)], Json(payload)).into_response();
        }
        if method == "notifications/initialized" {
            return StatusCode::ACCEPTED.into_response();
        }
        let sid = headers
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if sid.is_empty() {
            return (StatusCode::BAD_REQUEST, "missing Mcp-Session-Id").into_response();
        }
        if method == "tools/list" {
            // Return Streamable HTTP SSE (`text/event-stream`) to prove SSE JSON-RPC parsing!
            let sse_payload = json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "tools": [{
                        "name": "lookup_quote",
                        "description": "Fetch live quote over Streamable HTTP MCP",
                        "inputSchema": {
                            "type": "object",
                            "properties": {"symbol": {"type": "string"}},
                            "required": ["symbol"]
                        }
                    }]
                }
            });
            let sse_body = format!("event: message\ndata: {}\n\n", sse_payload);
            return (
                StatusCode::OK,
                [("content-type", "text/event-stream")],
                sse_body,
            )
                .into_response();
        }
        if method == "tools/call" {
            // Simulate a 404 expired session on the very first call to verify auto re-init & retry!
            if st.expire_once.fetch_add(1, Ordering::SeqCst) == 0 {
                return (StatusCode::NOT_FOUND, "session expired").into_response();
            }
            let sym = body
                .pointer("/params/arguments/symbol")
                .and_then(Value::as_str)
                .unwrap_or("NONE");
            return Json(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": format!("QUOTE:{sym}=420.5;sid={sid}")}],
                    "isError": false
                }
            }))
            .into_response();
        }
        (StatusCode::BAD_REQUEST, "unsupported method").into_response()
    }

    let token_env_key = "ASTMORA_TEST_MCP_HTTP_TOKEN_UNIT";
    std::env::set_var(token_env_key, "unit-secret-token-777");
    let http_state = MockHttpMcpState {
        expected_token: "unit-secret-token-777".into(),
        init_count: Arc::new(AtomicUsize::new(0)),
        expire_once: Arc::new(AtomicUsize::new(0)),
    };
    let app = Router::new()
        .route("/mcp", post(mock_http_mcp_handler))
        .with_state(http_state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let http_url = format!("http://{http_addr}/mcp");

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();

    let mut coder = crate::domain::AgentConfig::default_hub();
    coder.id = "coder-1".into();
    coder.name = "研发专家".into();
    coder.is_hub = false;
    coder.plugins = vec!["coding".into()];
    agents.create(coder).unwrap();

    let mut writer = crate::domain::AgentConfig::default_hub();
    writer.id = "writer-1".into();
    writer.name = "写作专家".into();
    writer.is_hub = false;
    writer.plugins = vec!["writing".into()];
    agents.create(writer).unwrap();

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));

    let saw_image_in_llm = Arc::new(Mutex::new(false));
    struct McpFlowMockLlm {
        stdio_script: String,
        http_url: String,
        token_env_key: String,
        hub_step: Mutex<usize>,
        writer_step: Mutex<usize>,
        saw_image_in_llm: Arc<Mutex<bool>>,
    }

    #[async_trait]
    impl LlmClient for McpFlowMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let aid = req.agent_id.clone().unwrap_or_default();
            if aid == "writer-1" {
                let step = {
                    let mut g = self.writer_step.lock().unwrap();
                    let cur = *g;
                    *g += 1;
                    cur
                };
                if step == 0 {
                    return Ok(CompletionResponse {
                        id: "w-try-unscoped".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![
                            ToolCall {
                                id: "w-ls".into(),
                                name: "mcp_call".into(),
                                arguments: json!({ "action": "list_servers" }),
                            },
                            ToolCall {
                                id: "w-denied".into(),
                                name: "mcp_call".into(),
                                arguments: json!({
                                    "action": "list_tools",
                                    "mcp_id": "calc-stdio"
                                }),
                            },
                        ],
                        ..Default::default()
                    });
                }
                let ls = req
                    .messages
                    .iter()
                    .find(|m| m.tool_call_id.as_deref() == Some("w-ls"))
                    .unwrap();
                assert!(ls.content.contains("remote-http"));
                assert!(!ls.content.contains("calc-stdio"));
                let denied = req
                    .messages
                    .iter()
                    .find(|m| m.tool_call_id.as_deref() == Some("w-denied"))
                    .unwrap();
                assert!(denied.content.contains("\"ok\":false"));
                assert!(denied
                    .content
                    .contains("outside this session's mounted capability scope"));
                return Ok(CompletionResponse {
                    id: "w-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "WRITER_SCOPE_ENFORCED".into(),
                    ..Default::default()
                });
            }

            // intelligence-hub multi-round MCP forge + list_tools + call_tool (stdio + http + image)
            let step = {
                let mut g = self.hub_step.lock().unwrap();
                let cur = *g;
                *g += 1;
                cur
            };
            match step {
                0 => Ok(CompletionResponse {
                    id: "h-connect".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "conn-stdio".into(),
                            name: "capability_forge".into(),
                            arguments: json!({
                                "action": "connect_mcp",
                                "mcp_id": "calc-stdio",
                                "transport": "stdio",
                                "command": "python3",
                                "args": [self.stdio_script],
                                "plugin_id": "coding",
                                "description": "Local stdio calculator & badge MCP"
                            }),
                        },
                        ToolCall {
                            id: "conn-http".into(),
                            name: "capability_forge".into(),
                            arguments: json!({
                                "action": "connect_mcp",
                                "mcp_id": "remote-http",
                                "transport": "http",
                                "url": self.http_url,
                                "env_keys": [self.token_env_key],
                                "description": "Global Streamable HTTP quote MCP"
                            }),
                        },
                    ],
                    ..Default::default()
                }),
                1 => {
                    // Immediately on next round, `mcp_call` MUST appear in req.tools AND prompt!
                    let tool_names: Vec<&str> = req.tools.iter().map(|t| t.name.as_str()).collect();
                    assert!(tool_names.contains(&"mcp_call"));
                    assert!(req.messages[0].content.contains("Connected MCP Servers"));
                    assert!(req.messages[0].content.contains("calc-stdio"));
                    assert!(req.messages[0].content.contains("remote-http"));

                    Ok(CompletionResponse {
                        id: "h-list".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![
                            ToolCall {
                                id: "lt-stdio".into(),
                                name: "mcp_call".into(),
                                arguments: json!({ "action": "list_tools", "mcp_id": "calc-stdio" }),
                            },
                            ToolCall {
                                id: "lt-http".into(),
                                name: "mcp_call".into(),
                                arguments: json!({ "action": "list_tools", "mcp_id": "remote-http" }),
                            },
                        ],
                        ..Default::default()
                    })
                }
                2 => {
                    let lt_stdio = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("lt-stdio"))
                        .unwrap();
                    assert!(lt_stdio.content.contains("calc_metric"));
                    assert!(lt_stdio.content.contains("render_badge"));

                    let lt_http = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("lt-http"))
                        .unwrap();
                    assert!(lt_http.content.contains("lookup_quote"));

                    // Call stdio calc_metric, stdio render_badge (same persistent child -> calls=2!), and HTTP lookup_quote!
                    Ok(CompletionResponse {
                        id: "h-call".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![
                            ToolCall {
                                id: "c-calc".into(),
                                name: "mcp_call".into(),
                                arguments: json!({
                                    "action": "call_tool",
                                    "mcp_id": "calc-stdio",
                                    "tool_name": "calc_metric",
                                    "arguments": { "a": 19, "b": 23 }
                                }),
                            },
                            ToolCall {
                                id: "c-badge".into(),
                                name: "mcp_call".into(),
                                arguments: json!({
                                    "action": "call_tool",
                                    "mcp_id": "calc-stdio",
                                    "tool_name": "render_badge",
                                    "arguments": {}
                                }),
                            },
                            ToolCall {
                                id: "c-http".into(),
                                name: "mcp_call".into(),
                                arguments: json!({
                                    "action": "call_tool",
                                    "mcp_id": "remote-http",
                                    "tool_name": "lookup_quote",
                                    "arguments": { "symbol": "ASTM" }
                                }),
                            },
                        ],
                        ..Default::default()
                    })
                }
                _ => {
                    let calc = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("c-calc"))
                        .unwrap();
                    assert!(
                        calc.content.contains("sum=42;calls=1"),
                        "got {}",
                        calc.content
                    );

                    let badge = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("c-badge"))
                        .unwrap();
                    assert!(
                        badge.content.contains("badge_ready;calls=2"),
                        "expected persistent stdio child reuse (calls=2), got {}",
                        badge.content
                    );

                    let http_res = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("c-http"))
                        .unwrap();
                    assert!(
                        http_res
                            .content
                            .contains("QUOTE:ASTM=420.5;sid=sess-http-2"),
                        "expected HTTP 404 session-expiry auto re-init (sess-http-2), got {}",
                        http_res.content
                    );

                    // Verify multimodal image attachment from MCP was injected into LLM messages!
                    let has_img = req.messages.iter().any(|m| {
                        m.images
                            .iter()
                            .any(|img| img.mime_type == "image/png" && !img.data_base64.is_empty())
                    });
                    *self.saw_image_in_llm.lock().unwrap() = has_img;

                    Ok(CompletionResponse {
                        id: "h-final".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "MCP_STDIO_42_AND_HTTP_420.5_VERIFIED".into(),
                        ..Default::default()
                    })
                }
            }
        }
    }

    let runtime = Runtime::with_custom_client(
        Arc::new(McpFlowMockLlm {
            stdio_script: stdio_script.display().to_string(),
            http_url,
            token_env_key: token_env_key.into(),
            hub_step: Mutex::new(0),
            writer_step: Mutex::new(0),
            saw_image_in_llm: saw_image_in_llm.clone(),
        }),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    // Before any MCP server is connected, `mcp_call` is NOT exposed (0 schema overhead).
    let pre_ctx = runtime
        .inspect_session_context(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(!pre_ctx.tools.iter().any(|t| t.name == "mcp_call"));

    // Hub connects both stdio & HTTP MCP servers, discovers tools, calls them, and receives PNG image!
    let hub_out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "接入并实测 stdio 与 http 两个 MCP Server".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(hub_out.content, "MCP_STDIO_42_AND_HTTP_420.5_VERIFIED");
    assert!(
        *saw_image_in_llm.lock().unwrap(),
        "expected MCP PNG image injected into vision context"
    );
    assert_eq!(
        http_state.init_count.load(Ordering::SeqCst),
        2,
        "expected initial + expired re-init"
    );

    // Verify capability scoping across derived agents:
    // - `coder-1` (has `coding`) sees BOTH `calc-stdio` and `remote-http`.
    // - `writer-1` (has `writing`) sees ONLY `remote-http` and is denied `calc-stdio`.
    let coder_ctx = runtime
        .inspect_session_context("coder-1", MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(coder_ctx.tools.iter().any(|t| t.name == "mcp_call"));
    assert!(coder_ctx.system_prompt.contains("calc-stdio"));
    assert!(coder_ctx.system_prompt.contains("remote-http"));

    let writer_out = runtime
        .run_turn(
            TurnRequest {
                agent_id: "writer-1".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "检查 MCP 权限边界".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(writer_out.content, "WRITER_SCOPE_ENFORCED");

    // Verify live probe API helper works for both transports.
    let probe_stdio = runtime.probe_mcp_server("calc-stdio").await.unwrap();
    assert_eq!(probe_stdio.tools.len(), 2);
    let probe_http = runtime.probe_mcp_server("remote-http").await.unwrap();
    assert_eq!(probe_http.tools.len(), 1);
    assert_eq!(probe_http.tools[0].name, "lookup_quote");

    runtime.mcp().shutdown().await;
    server_handle.abort();
}

#[tokio::test]
async fn acp_full_compatibility_aliases_lifecycle_stdio_mcp_multiturn_and_bridge() {
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    use crate::{
        capability::{connect_mcp_server, McpServerSpec, McpTransport},
        domain::SessionEngine,
        llm::{AcpAgentSpec, AcpCatalog, AcpOptionItem, AcpRuntime, AcpTransport, ImageAttachment},
        runtime::McpBridgeResponse,
    };

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(&data_dir);

    // Seed one plugin (`coding`) and one agent-scoped skill to verify scoped skill injection.
    let caps_dir = workspace.join("capabilities");
    std::fs::create_dir_all(caps_dir.join("plugins/coding")).unwrap();
    std::fs::write(
        caps_dir.join("plugins/coding/PLUGIN.yaml"),
        "id: coding\nname: Coding\nversion: 0.1.0\ndescription: Coding cap\nrequired_tools: [bash]\n",
    )
    .unwrap();
    std::fs::write(
        caps_dir.join("plugins/coding/PROMPT.md"),
        "ACP_CODING_PACK_MARKER",
    )
    .unwrap();
    std::fs::write(
        caps_dir.join("plugins/coding/SKILL.md"),
        "---\nname: coding\ndescription: edit code\n---\nACP_CODING_PACK_MARKER\n",
    )
    .unwrap();
    let agent_skill_dir = paths
        .agent_dir(HUB_AGENT_ID)
        .join("skills/hub-personal-sop");
    std::fs::create_dir_all(&agent_skill_dir).unwrap();
    std::fs::write(
        agent_skill_dir.join("SKILL.md"),
        "---\nname: hub-personal-sop\ndescription: Hub scoped skill\n---\nACP_SCOPED_SKILL_MARKER\n",
    )
    .unwrap();

    // Register a capability-scoped Stdio MCP server (`coding-stdio`) and an unrelated one (`writing-stdio`).
    let caps = CapabilityRegistry::new(caps_dir);
    connect_mcp_server(
        &paths,
        &caps,
        McpServerSpec {
            id: "coding-stdio".into(),
            transport: McpTransport::Stdio,
            description: "Coding stdio tool".into(),
            command: Some("python3".into()),
            args: vec!["-c".into(), "pass".into()],
            url: None,
            env_keys: vec![],
            plugin_id: Some("coding".into()),
            enabled: true,
            updated_at: Utc::now(),
        },
    )
    .unwrap();
    connect_mcp_server(
        &paths,
        &caps,
        McpServerSpec {
            id: "writing-stdio".into(),
            transport: McpTransport::Stdio,
            description: "Writing stdio tool".into(),
            command: Some("python3".into()),
            args: vec![],
            url: None,
            env_keys: vec![],
            plugin_id: Some("writing".into()),
            enabled: true,
            updated_at: Utc::now(),
        },
    )
    .unwrap();

    // Mock ACP stdio server registered under canonical id `claude` (invoked via alias `acp:claude-code`).
    let script = tmp.path().join("mock-acp-compat.py");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env python3
import json, sys

session_id = "acp-compat-1"
mode = "auto"
turn_count = 0
mcp_names = []

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}

    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": True,
                    "promptCapabilities": {"image": True},
                    "mcpCapabilities": {"http": True},
                    "sessionCapabilities": {"close": {}}
                }
            }
        })
    elif method == "session/new":
        mcp_names = [m.get("name", "") for m in params.get("mcpServers", [])]
        send({
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "sessionId": session_id,
                "modes": {
                    "currentModeId": mode,
                    "availableModes": [
                        {"id": "read-only", "name": "Read Only"},
                        {"id": "auto", "name": "Auto"},
                    ]
                }
            }
        })
    elif method == "session/set_mode":
        mode = params.get("modeId", mode)
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/close":
        send({"jsonrpc": "2.0", "id": req_id, "result": {}})
    elif method == "session/prompt":
        turn_count += 1
        blocks = params.get("prompt", [])
        text = blocks[0].get("text", "") if blocks else ""
        img_count = sum(1 for b in blocks if b.get("type") == "image")
        has_pack = "ACP_CODING_PACK_MARKER" in text
        has_scoped = "ACP_SCOPED_SKILL_MARKER" in text
        reply = (
            f"turn={turn_count} mode={mode} imgs={img_count} "
            f"pack={has_pack} scoped={has_scoped} mcps={','.join(mcp_names)} "
            f"msg_tail={text.splitlines()[-1] if text else ''}"
        )
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": reply}}
            }
        })
        send({"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}})
"#,
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();

    let acp = AcpRuntime::new(AcpCatalog::new(vec![AcpAgentSpec {
        id: "claude".into(),
        name: "Claude".into(),
        program: Some(script),
        args: vec![],
        env: HashMap::new(),
        handshake_timeout: Duration::from_secs(10),
        default_modes: vec![
            AcpOptionItem {
                id: "read-only".into(),
                name: "RO".into(),
            },
            AcpOptionItem {
                id: "auto".into(),
                name: "Auto".into(),
            },
        ],
        transport: AcpTransport::AcpStdio,
    }]));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut derived_peer = crate::domain::AgentConfig::default_hub();
    derived_peer.id = "derived-peer".into();
    derived_peer.name = "Derived Peer".into();
    derived_peer.is_hub = false;
    agents.create(derived_peer).unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    sessions.load_or_create_main("derived-peer").await.unwrap();
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    let tasks = HubTaskStore::open_in_memory(paths.clone()).unwrap();

    // Scripted main LLM:
    // Turn 1: calls `session_open` with alias `acp:claude-code`, `read_only: true`, `keep_open: false`.
    // Turn 2: calls `session_open` with alias `acp:claude-code`, `keep_open: true`, `acp_mode: "auto"`.
    let llm = ScriptedLlm::new(vec![
        CompletionResponse {
            id: "c1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            thinking: String::new(),
            tool_calls: vec![ToolCall {
                id: "call_acp_1".into(),
                name: "session_open".into(),
                arguments: json!({
                    "engine": "acp:claude-code",
                    "capability": "coding",
                    "goal": "inspect code safely",
                    "read_only": true,
                    "keep_open": false,
                }),
            }],
            responses_output: vec![],
            usage: None,
            cache_creation_tokens: None,
        },
        CompletionResponse {
            id: "c2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "ONE_SHOT_DONE".into(),
            thinking: String::new(),
            tool_calls: vec![],
            responses_output: vec![],
            usage: None,
            cache_creation_tokens: None,
        },
        CompletionResponse {
            id: "c3".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            thinking: String::new(),
            tool_calls: vec![ToolCall {
                id: "call_acp_2".into(),
                name: "session_open".into(),
                arguments: json!({
                    "engine": "acp:claude-code",
                    "capability": "coding",
                    "goal": "start kept-open acp window",
                    "acp_mode": "auto",
                    "keep_open": true,
                }),
            }],
            responses_output: vec![],
            usage: None,
            cache_creation_tokens: None,
        },
        CompletionResponse {
            id: "c4".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "KEPT_OPEN_DONE".into(),
            thinking: String::new(),
            tool_calls: vec![],
            responses_output: vec![],
            usage: None,
            cache_creation_tokens: None,
        },
    ]);

    let runtime = Runtime::with_custom_client(
        Arc::new(llm),
        acp.clone(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );
    runtime.configure_mcp_bridge("http://127.0.0.1:18100", "bridge-secret-xyz");

    // 1. One-shot ACP fork via alias `acp:claude-code`, `read_only: true`, `keep_open: false`.
    let out1 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "run read-only acp fork".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out1.content, "ONE_SHOT_DONE");
    // Subprocess must be released immediately after a non-keep_open fork finishes!
    assert_eq!(acp.active_pool_count(), 0);

    let forks1 = runtime.list_forks(Some(HUB_AGENT_ID));
    let summary1 = forks1[0].summary.as_deref().unwrap();
    assert!(summary1.contains("mode=read-only"), "got: {summary1}");
    assert!(summary1.contains("pack=True"), "got: {summary1}");
    assert!(summary1.contains("scoped=True"), "got: {summary1}");
    assert!(summary1.contains("mcps=astmora-core "), "got: {summary1}");
    assert!(
        !summary1.contains("coding-stdio"),
        "plugin servers stay behind mcp_call: {summary1}"
    );
    assert!(!summary1.contains("writing-stdio"), "got: {summary1}");

    // 2. Kept-open ACP fork -> persists `acp_session_id` -> multi-turn follow-up with image!
    let out2 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "open reusable acp fork".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out2.content, "KEPT_OPEN_DONE");
    assert_eq!(acp.active_pool_count(), 1);

    let kept_fork_id = runtime
        .list_forks(Some(HUB_AGENT_ID))
        .into_iter()
        .find(|f| f.keep_open)
        .expect("kept-open fork record")
        .session_id;
    let hot_fork = sessions.get(HUB_AGENT_ID, &kept_fork_id).await.unwrap();
    assert_eq!(hot_fork.acp_session_id.as_deref(), Some("acp-compat-1"));
    assert_eq!(
        hot_fork.engine,
        SessionEngine::Acp {
            agent_id: "claude-code".into()
        }
    );

    // Follow-up turn directly on the kept-open ACP fork reuses the live session & passes images!
    let followup = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: kept_fork_id.clone(),
                message: "second turn with screenshot".into(),
                images: vec![ImageAttachment {
                    mime_type: "image/png".into(),
                    data_base64: "iVBORw0KGgo=".into(),
                }],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(
        followup.content.contains("turn=2")
            && followup.content.contains("imgs=1")
            && followup.content.contains("pack=False")
            && followup
                .content
                .contains("msg_tail=second turn with screenshot"),
        "unexpected multi-turn ACP reply: {}",
        followup.content
    );

    // Closing the kept-open session must immediately release the pooled ACP subprocess.
    runtime
        .close_session(HUB_AGENT_ID, &kept_fork_id)
        .await
        .unwrap();
    assert_eq!(acp.active_pool_count(), 0);

    // 3. Transport-agnostic MCP Bridge handler auth + tool calls (zero HTTP dependency in core).
    let unauth_resp = runtime
        .handle_mcp_bridge_request(
            "intelligence-hub",
            Some("wrong-token"),
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
        )
        .await;
    assert!(matches!(unauth_resp, McpBridgeResponse::Unauthorized(_)));

    let list_resp = runtime
        .handle_mcp_bridge_request(
            "intelligence-hub",
            Some("bridge-secret-xyz"),
            &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        )
        .await;
    let McpBridgeResponse::Ok(list_json) = list_resp else {
        panic!("expected Ok from tools/list, got {list_resp:?}");
    };
    let tool_names: Vec<&str> = list_json["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    // Session start advertises only memory, schedule, and the on-demand catalog.
    assert_eq!(
        tool_names,
        vec![
            "memory_recall",
            "memory_write",
            "schedule",
            "mcp_call",
        ]
    );
    assert!(!tool_names.contains(&"hub_orchestrate"));
    assert!(!tool_names.contains(&"bash"));

    let collab_resp = runtime
        .handle_mcp_bridge_request(
            "intelligence-hub",
            Some("bridge-secret-xyz"),
            &json!({
                "jsonrpc": "2.0",
                "id": 99,
                "method": "tools/call",
                "params": {
                    "name": "collab_send",
                    "arguments": { "action": "list_peers" }
                }
            }),
        )
        .await;
    let McpBridgeResponse::Ok(collab_json) = collab_resp else {
        panic!("expected Ok from collab_send, got {collab_resp:?}");
    };
    assert_eq!(collab_json["result"]["isError"], true);

    let derived_collab_resp = runtime
        .handle_mcp_bridge_request(
            "derived-peer",
            Some("bridge-secret-xyz"),
            &json!({
                "jsonrpc": "2.0",
                "id": 100,
                "method": "tools/call",
                "params": {
                    "name": "collab_send",
                    "arguments": { "action": "list_peers" }
                }
            }),
        )
        .await;
    let McpBridgeResponse::Ok(derived_collab_json) = derived_collab_resp else {
        panic!("expected Ok from derived collab_send, got {derived_collab_resp:?}");
    };
    assert_eq!(derived_collab_json["result"]["isError"], false);

    let write_resp = runtime
        .handle_mcp_bridge_request(
            "intelligence-hub",
            Some("bridge-secret-xyz"),
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "memory_write",
                    "arguments": {
                        "kind": "fact",
                        "content": "ACP bridge memory verification token ALPHA_991"
                    }
                }
            }),
        )
        .await;
    assert!(matches!(write_resp, McpBridgeResponse::Ok(_)));

    let recall_resp = runtime
        .handle_mcp_bridge_request(
            "intelligence-hub",
            Some("bridge-secret-xyz"),
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "memory_recall",
                    "arguments": { "query": "ALPHA_991" }
                }
            }),
        )
        .await;
    let McpBridgeResponse::Ok(recall_json) = recall_resp else {
        panic!("expected Ok from memory_recall, got {recall_resp:?}");
    };
    assert_eq!(recall_json["result"]["isError"], false);
    assert!(recall_json["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("ALPHA_991"));
}

