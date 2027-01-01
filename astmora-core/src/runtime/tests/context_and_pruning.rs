#![allow(unused_imports)]
use super::*;

#[tokio::test]
async fn split_brain_hands_adapts_acp_across_host_and_remote_devices() {
    use crate::runtime::McpBridgeResponse;
    use std::os::unix::fs::PermissionsExt;

    struct SplitHandsExec(Mutex<Vec<(String, String, String)>>);

    #[async_trait::async_trait]
    impl RemoteWorkspaceExecutor for SplitHandsExec {
        async fn execute(
            &self,
            device_id: &str,
            _ctx: &ToolContext,
            tool_name: &str,
            arguments: &Value,
        ) -> ToolExecutionOutput {
            let arg_summary = arguments
                .get("path")
                .or_else(|| arguments.get("command"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            self.0.lock().unwrap().push((
                device_id.to_owned(),
                tool_name.to_owned(),
                arg_summary.clone(),
            ));
            ToolExecutionOutput::ok_json(json!({
                "text": format!("EXEC:{device_id}:{tool_name}:{arg_summary}")
            }))
        }

        fn device_context(&self, device_id: &str) -> Option<crate::runtime::RemoteDeviceContext> {
            match device_id {
                "dev-win-b" => Some(crate::runtime::RemoteDeviceContext {
                    device_id: "dev-win-b".into(),
                    name: "WORK-M".into(),
                    os: Some("windows".into()),
                    workspace: Some("ALL_DRIVES (C:\\Users\\Alex)".into()),
                    default_cwd: Some("C:\\Users\\Alex".into()),
                    full_disk: true,
                    online: true,
                    available_acp_agents: vec!["kimi".into()],
                }),
                "dev-linux-compute" => Some(crate::runtime::RemoteDeviceContext {
                    device_id: "dev-linux-compute".into(),
                    name: "workstation".into(),
                    os: Some("linux".into()),
                    workspace: Some("/".into()),
                    default_cwd: Some("/home/alex".into()),
                    full_disk: true,
                    online: true,
                    available_acp_agents: vec!["claude".into(), "codex".into()],
                }),
                _ => None,
            }
        }
    }

    struct CaptureRemoteAcp(Mutex<Vec<(String, crate::llm::AcpTurnRequest)>>);

    #[async_trait::async_trait]
    impl RemoteAcpExecutor for CaptureRemoteAcp {
        fn list_agents(&self, _device_id: &str) -> Vec<crate::llm::AcpAgentInfo> {
            vec![crate::llm::AcpAgentInfo {
                id: "claude".into(),
                name: "Claude".into(),
                available: true,
                modes: vec![],
                models: vec![],
                current_mode: None,
                current_model: None,
            }]
        }
        async fn probe_agent(
            &self,
            device_id: &str,
            acp_agent: &str,
        ) -> Option<crate::llm::AcpAgentInfo> {
            self.list_agents(device_id)
                .into_iter()
                .find(|a| a.id == acp_agent)
        }
        async fn run_turn(
            &self,
            device_id: &str,
            request: crate::llm::AcpTurnRequest,
            _events: Option<tokio::sync::mpsc::UnboundedSender<crate::llm::AcpEvent>>,
            _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
        ) -> Result<crate::llm::AcpTurnOutcome, crate::llm::AcpError> {
            self.0.lock().unwrap().push((device_id.to_owned(), request));
            Ok(crate::llm::AcpTurnOutcome {
                session_id: "remote-sid-1".into(),
                content: "remote-acp-ok".into(),
                thinking: String::new(),
                stop_reason: "end_turn".into(),
                reused_session: false,
                usage: None,
                current_mode: None,
                current_model: None,
            })
        }
        async fn close_window(&self, _device_id: &str, _agent_id: &str, _window_id: &str) {}
    }

    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("host-ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("center.txt"), "CENTER_HOST_FILE_OK").unwrap();

    // Mock local ACP stdio executable that captures init terminal cap, mcpServers, and bootstrap prompt.
    let mock_acp_path = tmp.path().join("mock-local-acp.py");
    let captured_json = tmp.path().join("captured-acp.json");
    std::fs::write(
        &mock_acp_path,
        format!(
            r#"#!/usr/bin/env python3
import json, os, sys
captured = {{"cwd": os.getcwd()}}
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    m = msg.get("method")
    rid = msg.get("id")
    p = msg.get("params") or {{}}
    if m == "initialize":
        captured["terminal_cap"] = p.get("clientCapabilities", {{}}).get("terminal")
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0","id":rid,"result":{{"protocolVersion":1,"agentCapabilities":{{"mcpCapabilities":{{"http":True}}}}}}}}) + "\n")
        sys.stdout.flush()
    elif m == "session/new":
        captured["mcpServers"] = p.get("mcpServers")
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0","id":rid,"result":{{"sessionId":"local-split-sid"}}}}) + "\n")
        sys.stdout.flush()
    elif m == "session/prompt":
        captured["prompt"] = p["prompt"][0]["text"]
        with open({:?}, "w") as f:
            json.dump(captured, f)
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"local-split-sid","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"local-acp-split-ok"}}}}}}}}) + "\n")
        sys.stdout.write(json.dumps({{"jsonrpc":"2.0","id":rid,"result":{{"stopReason":"end_turn"}}}}) + "\n")
        sys.stdout.flush()
"#,
            captured_json.to_string_lossy()
        ),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&mock_acp_path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&mock_acp_path, perms).unwrap();

    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/astmora.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();

    let mut win_agent = crate::domain::AgentConfig::default_hub();
    win_agent.id = "win-coder".into();
    win_agent.name = "Win Coder".into();
    win_agent.is_hub = false;
    win_agent.device_id = Some("dev-win-b".into());
    agents.create(win_agent).unwrap();

    let mut local_agent = crate::domain::AgentConfig::default_hub();
    local_agent.id = "host-coder".into();
    local_agent.name = "Host Coder".into();
    local_agent.is_hub = false;
    local_agent.device_id = None;
    agents.create(local_agent).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main("win-coder").await.unwrap();
    sessions.load_or_create_main("host-coder").await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace);
    let acp_rt = AcpRuntime::new(crate::llm::AcpCatalog::new(vec![
        crate::llm::AcpAgentSpec {
            id: "mock-acp".into(),
            name: "MockACP".into(),
            program: Some(mock_acp_path),
            args: Vec::new(),
            env: std::collections::HashMap::new(),
            handshake_timeout: Duration::from_secs(10),
            default_modes: Vec::new(),
            transport: crate::llm::AcpTransport::AcpStdio,
        },
    ]));

    let runtime = Runtime::with_custom_client(
        Arc::new(ScriptedLlm::new(vec![])),
        acp_rt,
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        &workspace,
    );
    let hands = Arc::new(SplitHandsExec(Mutex::new(Vec::new())));
    let remote_acp = Arc::new(CaptureRemoteAcp(Mutex::new(Vec::new())));
    runtime.set_remote_workspace_executor(Some(hands.clone()));
    runtime.set_remote_acp_executor(Some(remote_acp.clone()));
    runtime.configure_mcp_bridge("http://127.0.0.1:8123", "split-secret");

    // Case 1: Remote-bound agent (`dev-win-b`) explicitly switched to Center Host (`acp_device: "local"`).
    let updated = runtime
        .set_session_acp_config(
            "win-coder",
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "mock-acp".into(),
            },
            None,
            None,
            Some(Some("local".into())),
        )
        .await
        .unwrap();
    assert_eq!(updated.acp_device.as_deref(), Some("local"));

    let res = runtime
        .run_turn(
            TurnRequest {
                agent_id: "win-coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "check windows".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(res.content, "local-acp-split-ok");

    // Verify ACP split-hands turn is captured in `trace_spans` (`GET /api/runtime/session-traces`).
    let acp_spans = runtime
        .archive()
        .list_trace_spans("win-coder", MAIN_SESSION_ID, 20)
        .unwrap();
    let turn_span = acp_spans
        .iter()
        .find(|s| s.kind == "turn" && s.name == "acp:mock-acp")
        .expect("ACP turn should record a Turn trace span");
    assert_eq!(turn_span.status, "ok");
    assert_eq!(turn_span.metrics["is_split_hands"], json!(true));
    assert_eq!(turn_span.metrics["hands_device"], json!("dev-win-b"));

    let cap: Value =
        serde_json::from_str(&std::fs::read_to_string(&captured_json).unwrap()).unwrap();
    assert_eq!(
        cap["terminal_cap"], true,
        "the ACP client advertises terminal and routes it to the hands host"
    );
    assert!(
        cap["cwd"].as_str().unwrap().ends_with("acp-remote-scratch"),
        "split local ACP must run in empty scratch dir, got {}",
        cap["cwd"]
    );
    let mcp_url = cap["mcpServers"][0]["url"].as_str().unwrap();
    assert_eq!(
        mcp_url,
        "http://127.0.0.1:8123/api/mcp/win-coder?session=main&hands=dev-win-b"
    );
    let prompt_str = cap["prompt"].as_str().unwrap();
    assert!(prompt_str.contains("WORK-M") && prompt_str.contains("windows"));
    assert!(prompt_str.contains("ACP client") || prompt_str.contains("mcp_call"));
    assert!(prompt_str.contains("Read"));
    assert!(
        !prompt_str.contains(workspace.to_string_lossy().as_ref()),
        "split prompt for Windows agent must not leak host Linux workspace path"
    );

    // MCP bridge with `?session=main&hands=dev-win-b` exposes hands_* and routes to WORK-M.
    let split_ctx = crate::runtime::McpBridgeContext::from_query(Some("main"), Some("dev-win-b"));
    let list_resp = runtime
        .handle_mcp_bridge_request_with_context(
            "win-coder",
            Some("split-secret"),
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
            &split_ctx,
        )
        .await;
    let McpBridgeResponse::Ok(list_json) = list_resp else {
        panic!("expected Ok from tools/list");
    };
    let tool_names: Vec<&str> = list_json["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(tool_names.contains(&"memory_recall"));
    assert!(tool_names.contains(&"schedule"));
    assert!(tool_names.contains(&"mcp_call"));
    assert!(!tool_names.contains(&"hands_read"));
    assert!(!tool_names.contains(&"hands_bash"));

    let call_resp = runtime
        .handle_mcp_bridge_request_with_context(
            "win-coder",
            Some("split-secret"),
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {"name": "hands_read", "arguments": {"path": "D:/demo.txt"}}
            }),
            &split_ctx,
        )
        .await;
    let McpBridgeResponse::Ok(call_json) = call_resp else {
        panic!("expected Ok from hands_read");
    };
    assert!(call_json["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("EXEC:dev-win-b:read:D:/demo.txt"));

    // Case 2: 3-node relay (`win-coder` bound to `dev-win-b`, ACP switched to `dev-linux-compute`).
    runtime
        .set_session_acp_config(
            "win-coder",
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "claude".into(),
            },
            None,
            None,
            Some(Some("dev-linux-compute".into())),
        )
        .await
        .unwrap();
    runtime
        .run_turn(
            TurnRequest {
                agent_id: "win-coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "three-node check".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    {
        let calls = remote_acp.0.lock().unwrap();
        let (host_id, req) = calls.last().unwrap();
        assert_eq!(host_id, "dev-linux-compute");
        assert!(req.remote_hands_only);
        assert!(req.cwd.as_os_str().is_empty());
        assert_eq!(
            req.mcp_servers[0].http_endpoint().unwrap().0,
            "http://127.0.0.1:8123/api/mcp/win-coder?session=main&hands=dev-win-b"
        );
        let bp = req.bootstrap_prompt.as_deref().unwrap();
        assert!(bp.contains("workstation") && bp.contains("WORK-M") && bp.contains("mcp_call"));
    }

    // Case 3: Local Center Host agent (`host-coder`) running ACP on remote `dev-linux-compute`.
    runtime
        .set_session_acp_config(
            "host-coder",
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "claude".into(),
            },
            None,
            None,
            Some(Some("dev-linux-compute".into())),
        )
        .await
        .unwrap();
    runtime
        .run_turn(
            TurnRequest {
                agent_id: "host-coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "read center".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    {
        let calls = remote_acp.0.lock().unwrap();
        let (host_id, req) = calls.last().unwrap();
        assert_eq!(host_id, "dev-linux-compute");
        assert!(req.remote_hands_only);
        assert_eq!(
            req.mcp_servers[0].http_endpoint().unwrap().0,
            "http://127.0.0.1:8123/api/mcp/host-coder?session=main&hands=local"
        );
        let bp = req.bootstrap_prompt.as_deref().unwrap();
        assert!(bp.contains("center-host") && bp.contains("mcp_call"));
    }

    // MCP bridge with `?session=main&hands=local` reads Center Host local workspace!
    let host_ctx = crate::runtime::McpBridgeContext::from_query(Some("main"), Some("local"));
    let host_read = runtime
        .handle_mcp_bridge_request_with_context(
            "host-coder",
            Some("split-secret"),
            &json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": {"name": "hands_read", "arguments": {"path": "center.txt"}}
            }),
            &host_ctx,
        )
        .await;
    let McpBridgeResponse::Ok(host_read_json) = host_read else {
        panic!("expected Ok from center host hands_read");
    };
    assert!(host_read_json["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("CENTER_HOST_FILE_OK"));

    runtime.acp.close_all().await;
}

#[tokio::test]
async fn create_chat_session_inherits_main_acp_device_and_options() {
    let tmp = tempdir().unwrap();
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy::default(),
    );
    let mut cfg = crate::domain::AgentConfig::default_hub();
    cfg.id = "win-split".into();
    cfg.name = "Win Split".into();
    cfg.is_hub = false;
    cfg.device_id = Some("mesh:win-node-1".into());
    cfg.engine = SessionEngine::Acp {
        agent_id: "codex".into(),
    };
    runtime.agents().create(cfg).unwrap();
    runtime.sessions().load_or_create_main("win-split").await.unwrap();
    runtime
        .set_session_acp_config(
            "win-split",
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "codex".into(),
            },
            Some(Some("full-access".into())),
            Some(Some("MiniMax-M3.1-Flash".into())),
            Some(Some("local".into())),
        )
        .await
        .unwrap();

    let chat = runtime
        .create_chat_session("win-split", Some("New split dev thread"))
        .await
        .unwrap();
    assert_eq!(
        chat.engine,
        SessionEngine::Acp {
            agent_id: "codex".into(),
        }
    );
    assert_eq!(
        chat.acp_device.as_deref(),
        Some("local"),
        "new chat session on a Brain/Hands split agent must inherit main's acp_device"
    );
    assert_eq!(chat.acp_mode.as_deref(), Some("full-access"));
    assert_eq!(chat.acp_model.as_deref(), Some("MiniMax-M3.1-Flash"));
}

#[tokio::test]
async fn http_400_context_overflow_triggers_aggressive_trim_and_retries() {
    struct OverflowRetryLlm {
        seen_msg_counts: Arc<Mutex<Vec<usize>>>,
    }
    #[async_trait]
    impl LlmClient for OverflowRetryLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let mut seen = self.seen_msg_counts.lock().unwrap();
            let attempt = seen.len();
            seen.push(req.messages.len());
            if attempt == 0 {
                return Err(LlmError::UpstreamHttp(
                    400,
                    "maximum context length exceeded; reduce the length of the messages".into(),
                ));
            }
            let reply = "RETRY_TRIMMED_OK".to_owned();
            if let Some(tx) = events {
                let _ = tx.send(LlmStreamEvent::ContentDelta(reply.clone()));
            }
            Ok(CompletionResponse {
                id: "retry-ok".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: reply,
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(OverflowRetryLlm {
            seen_msg_counts: seen.clone(),
        }),
        CompactPolicy {
            context_tokens: 4_000,
            ..Default::default()
        },
    );
    runtime
        .sessions()
        .load_or_create_main(HUB_AGENT_ID)
        .await
        .unwrap();

    // Seed enough turns so forced 0.65 trim visibly sheds older entries after first 400.
    let mut seq = 1i64;
    let mut seed = Vec::new();
    for i in 0..8 {
        seed.push(SessionEntry {
            seq,
            role: MessageRole::User,
            content: format!("question {i} {}", "context ".repeat(90)),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: Utc::now(),
        });
        seq += 1;
        seed.push(SessionEntry {
            seq,
            role: MessageRole::Assistant,
            content: format!("answer {i} {}", "detail ".repeat(90)),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: Utc::now(),
        });
        seq += 1;
    }
    runtime
        .sessions()
        .append_entries(HUB_AGENT_ID, MAIN_SESSION_ID, seed)
        .await
        .unwrap();

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "final short question".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    assert_eq!(out.content, "RETRY_TRIMMED_OK");
    let counts = seen.lock().unwrap();
    assert_eq!(counts.len(), 2);
    assert!(
        counts[1] < counts[0],
        "expected forced overflow trim to shrink messages: before={}, after={}",
        counts[0],
        counts[1]
    );
}

#[tokio::test]
async fn doom_loop_detector_warns_once_then_breaks_circuit_in_runtime_turn() {
    struct RepeatingReadLlm {
        step: Mutex<usize>,
    }
    #[async_trait]
    impl LlmClient for RepeatingReadLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let mut g = self.step.lock().unwrap();
            *g += 1;
            let idx = *g;
            Ok(CompletionResponse {
                id: format!("loop-{idx}"),
                model: req.model,
                provider_id: "mock".into(),
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: format!("call-{idx}"),
                    name: "read".into(),
                    arguments: json!({ "path": "loop.txt" }),
                }],
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let (runtime, workspace) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(RepeatingReadLlm {
            step: Mutex::new(0),
        }),
        CompactPolicy::default(),
    );
    std::fs::write(workspace.join("loop.txt"), "hello loop\n").unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "read loop.txt".into(),
                images: Vec::new(),
                model_override: None,
            },
            Some(tx),
        )
        .await
        .unwrap();

    assert!(out.content.contains("loop-guard"));
    let mut warnings = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let RuntimeEvent::LoopWarning { circuit_broken, .. } = ev {
            warnings.push(circuit_broken);
        }
    }
    assert_eq!(warnings, vec![false, true]);
}

#[tokio::test]
async fn runtime_steer_injects_between_rounds_and_bash_streams_output_deltas() {
    struct BashThenCheckSteerLlm {
        step: Mutex<usize>,
        saw_steer_in_messages: Arc<Mutex<bool>>,
    }
    #[async_trait]
    impl LlmClient for BashThenCheckSteerLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let mut g = self.step.lock().unwrap();
            let cur = *g;
            *g += 1;
            if cur == 0 {
                return Ok(CompletionResponse {
                    id: "b-0".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "bash-stream-1".into(),
                        name: "bash".into(),
                        arguments: json!({
                            "command": "printf 'STREAM_LINE_1\\n'; sleep 0.22; printf 'STREAM_LINE_2\\n'"
                        }),
                    }],
                    ..Default::default()
                });
            }
            if req
                .messages
                .iter()
                .any(|m| m.role == MessageRole::User && m.content.contains("MID_TURN_STEER_NOTE"))
            {
                *self.saw_steer_in_messages.lock().unwrap() = true;
            }
            let reply = "STEER_AND_STREAM_DONE".to_owned();
            if let Some(tx) = events {
                let _ = tx.send(LlmStreamEvent::ContentDelta(reply.clone()));
            }
            Ok(CompletionResponse {
                id: "b-1".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: reply,
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let saw_steer = Arc::new(Mutex::new(false));
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(BashThenCheckSteerLlm {
            step: Mutex::new(0),
            saw_steer_in_messages: saw_steer.clone(),
        }),
        CompactPolicy::default(),
    );

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();
    let steer_agent_id = lead.id.clone();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let rt_handle = runtime.clone();
    let turn_agent_id = steer_agent_id.clone();
    let turn_fut = tokio::spawn(async move {
        rt_handle
            .run_turn(
                TurnRequest {
                    agent_id: turn_agent_id,
                    session_id: MAIN_SESSION_ID.into(),
                    message: "run streaming bash command".into(),
                    images: Vec::new(),
                    model_override: None,
                },
                Some(tx),
            )
            .await
    });

    let mut deltas = String::new();
    let mut saw_delta_before_result = false;
    let mut saw_result = false;
    let mut saw_steer_applied = false;
    while let Some(ev) = rx.recv().await {
        match ev {
            RuntimeEvent::ToolStart { name, .. } if name == "bash" => {
                let qlen = runtime.steer(
                    &steer_agent_id,
                    MAIN_SESSION_ID,
                    "MID_TURN_STEER_NOTE",
                    Vec::new(),
                );
                assert_eq!(qlen, 1);
            }
            RuntimeEvent::ToolOutputDelta { name, delta, .. } if name == "bash" => {
                if !saw_result {
                    saw_delta_before_result = true;
                }
                deltas.push_str(&delta);
            }
            RuntimeEvent::ToolResult { name, .. } if name == "bash" => {
                saw_result = true;
            }
            RuntimeEvent::SteerApplied { message, .. } => {
                assert_eq!(message, "MID_TURN_STEER_NOTE");
                saw_steer_applied = true;
            }
            RuntimeEvent::Done { .. } | RuntimeEvent::Error { .. } => break,
            _ => {}
        }
    }

    let outcome = turn_fut.await.unwrap().unwrap();
    assert_eq!(outcome.content, "STEER_AND_STREAM_DONE");
    assert!(saw_delta_before_result);
    assert!(deltas.contains("STREAM_LINE_1"));
    assert!(saw_steer_applied);
    assert!(*saw_steer.lock().unwrap());
}

#[tokio::test]
async fn startup_recovery_repairs_dangling_tail_tool_calls_and_running_dag_nodes() {
    let tmp = tempdir().unwrap();
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy::default(),
    );
    runtime
        .sessions()
        .load_or_create_main(HUB_AGENT_ID)
        .await
        .unwrap();

    runtime
        .sessions()
        .append_entries(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            vec![
                SessionEntry {
                    seq: 1,
                    role: MessageRole::User,
                    content: "start work".into(),
                    thinking: None,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    tool_paths: Vec::new(),
                    responses_output: Vec::new(),
                    created_at: Utc::now(),
                },
                SessionEntry {
                    seq: 2,
                    role: MessageRole::Assistant,
                    content: String::new(),
                    thinking: None,
                    images: Vec::new(),
                    tool_calls: vec![ToolCall {
                        id: "c_crash".into(),
                        name: "bash".into(),
                        arguments: json!({"command": "sleep 10"}),
                    }],
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    tool_paths: Vec::new(),
                    responses_output: Vec::new(),
                    created_at: Utc::now(),
                },
            ],
        )
        .await
        .unwrap();

    let dag = runtime
        .board()
        .create_dag(crate::domain::CreateDagRequest {
            title: "Crash DAG".into(),
            owner_agent_id: HUB_AGENT_ID.into(),
            session_id: MAIN_SESSION_ID.into(),
            nodes: vec![crate::domain::CreateDagNodeSpec {
                id: Some("n1".into()),
                title: "Interrupted node".into(),
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    runtime
        .board()
        .start_dag_node(&dag.id, "n1", HUB_AGENT_ID, "fork-stale")
        .unwrap();

    runtime.recover_on_startup().await.unwrap();

    let recovered = runtime
        .sessions()
        .get(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(recovered.dangling_tail_tool_calls().is_empty());
    let tail = recovered.entries.last().unwrap();
    assert_eq!(tail.role, MessageRole::Tool);
    assert_eq!(tail.tool_call_id.as_deref(), Some("c_crash"));

    let dag_after = runtime.board().get_dag(&dag.id).unwrap().unwrap();
    assert_eq!(
        dag_after.nodes[0].status,
        crate::domain::DagNodeStatus::Ready
    );
}

#[tokio::test]
async fn chat_session_compaction_triggers_and_early_error_marks_task_failed() {
    let tmp = tempdir().unwrap();
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy {
            context_tokens: 1_200,
            soft_watermark_ratio: 0.40,
            keep_recent_entries: 2,
            min_compactable_entries: 2,
        },
    );

    let mut chat = HotSession::new_main(HUB_AGENT_ID);
    chat.id = "chat-subwindow".to_owned();
    let now = Utc::now();
    for seq in 1..=6 {
        chat.entries.push(SessionEntry {
            seq,
            role: if seq % 2 == 1 {
                MessageRole::User
            } else {
                MessageRole::Assistant
            },
            content: format!("chat turn {seq} {}", "payload ".repeat(40)),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: now,
        });
    }
    runtime.sessions().create(&chat).await.unwrap();

    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: "chat-subwindow".into(),
                message: "hello chat subwindow".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Give background compact spawn a moment to enqueue task (or fail cleanly), then verify task recorded for chat-subwindow.
    tokio::time::sleep(Duration::from_millis(60)).await;
    let tasks = runtime
        .tasks()
        .list(None, None, Some(HUB_AGENT_ID), 20)
        .unwrap();
    assert!(
        tasks
            .iter()
            .any(|t| t.target_session_id == "chat-subwindow"),
        "expected chat-subwindow to trigger session_compact scheduling"
    );

    // Executing compaction against a missing session hits an early error before run_session_loop;
    // it MUST mark the task Failed cleanly (never stuck Running).
    let outcome = runtime
        .tasks()
        .enqueue_compact(CreateCompactTaskRequest {
            created_by: "test".into(),
            target_agent_id: HUB_AGENT_ID.into(),
            target_session_id: "chat-nonexistent".into(),
            watermark_seq: 1,
            skill_pack: SESSION_COMPACT_CAPABILITY_ID.into(),
            payload: json!({}),
        })
        .unwrap();
    let task = match outcome {
        crate::domain::EnqueueTaskOutcome::Created(t) => t,
        _ => panic!("expected created task"),
    };
    let task_id = task.id.clone();
    let _ = runtime.execute_compact_task(task, None).await;
    let updated = runtime.tasks().get(&task_id).unwrap().unwrap();
    assert_eq!(updated.status, HubTaskStatus::Failed);
    assert!(updated.error.is_some());
}

