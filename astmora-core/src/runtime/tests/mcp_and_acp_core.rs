#![allow(unused_imports)]
use super::*;

#[tokio::test]
async fn acp_dual_track_context_rehydration_usage_telemetry_and_rollover_compaction() {
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    use crate::{
        domain::{AgentConfig, SessionEngine},
        llm::{AcpAgentSpec, AcpCatalog, AcpRuntime, AcpTransport},
        runtime::fork::PendingForkCallback,
    };

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(&data_dir);

    let fail_load_flag = tmp.path().join("fail_load.flag");
    let script = tmp.path().join("mock-acp-dual.py");
    std::fs::write(
        &script,
        format!(
            r###"#!/usr/bin/env python3
import json, os, sys

fail_flag = {flag_path:?}
session_id = ""
turn_count = 0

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
    params = msg.get("params") or {{}}

    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {{
                "protocolVersion": 1,
                "agentCapabilities": {{
                    "loadSession": True,
                    "sessionCapabilities": {{"close": {{}}}}
                }}
            }}
        }})
    elif method == "session/load":
        if os.path.exists(fail_flag):
            send({{"jsonrpc": "2.0", "id": req_id, "error": {{"code": -32000, "message": "expired session"}}}})
        else:
            session_id = params.get("sessionId", "loaded")
            send({{"jsonrpc": "2.0", "id": req_id, "result": {{}}}})
    elif method == "session/new":
        session_id = f"acp-sid-{{os.getpid()}}"
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"sessionId": session_id}}}})
    elif method == "session/close":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{}}}})
    elif method == "session/prompt":
        turn_count += 1
        blocks = params.get("prompt", [])
        text = blocks[0].get("text", "") if blocks else ""
        has_id = "## Agent Context" in text
        has_sum = "## Prior Session Continuation Summary" in text
        has_tail = "## Recent Conversation History (Resumed)" in text
        has_cb = "[Background Fork Completed]" in text
        has_marker = "ROLLOVER_SUMMARY_MARKER_777" in text
        send({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": session_id,
                "update": {{"sessionUpdate": "usage_update", "used": 90000, "size": 200000}}
            }}
        }})
        reply = (
            f"sid={{session_id}} turn={{turn_count}} id={{has_id}} sum={{has_sum}} "
            f"tail={{has_tail}} cb={{has_cb}} marker={{has_marker}} "
            f"last={{text.splitlines()[-1] if text else ''}}"
        )
        send({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": session_id,
                "update": {{"sessionUpdate": "agent_message_chunk", "content": {{"type": "text", "text": reply}}}}
            }}
        }})
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"stopReason": "end_turn"}}}})
"###,
            flag_path = fail_load_flag.display().to_string()
        ),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();

    let acp = AcpRuntime::new(AcpCatalog::new(vec![AcpAgentSpec {
        id: "mock-acp".into(),
        name: "Mock ACP".into(),
        program: Some(script),
        args: vec![],
        env: HashMap::new(),
        handshake_timeout: Duration::from_secs(10),
        default_modes: vec![],
        transport: AcpTransport::AcpStdio,
    }]));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut acp_agent = AgentConfig::default_hub();
    acp_agent.id = "acp-coder".into();
    acp_agent.name = "ACP Coder".into();
    acp_agent.is_hub = false;
    acp_agent.engine = SessionEngine::Acp {
        agent_id: "mock-acp".into(),
    };
    agents.create(acp_agent).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    sessions.load_or_create_main("acp-coder").await.unwrap();
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    let tasks = HubTaskStore::open_in_memory(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(workspace.join("capabilities"));

    // Scripted Hub LLM used ONLY if explicit compaction runs (to verify auto-compaction never runs!).
    let hub_llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "cmp-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            thinking: String::new(),
            tool_calls: vec![ToolCall {
                id: "call_inspect".into(),
                name: "session_compact_inspect".into(),
                arguments: json!({}),
            }],
            responses_output: vec![],
            usage: None,
            cache_creation_tokens: None,
        },
        CompletionResponse {
            id: "cmp-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            thinking: String::new(),
            tool_calls: vec![ToolCall {
                id: "call_apply".into(),
                name: "session_compact_apply".into(),
                arguments: json!({
                    "evict_seqs": [],
                    "fold_seqs": [1, 2],
                    "summary": "ROLLOVER_SUMMARY_MARKER_777: completed initial ACP analysis.",
                    "note": "explicit ACP rollover test"
                }),
            }],
            responses_output: vec![],
            usage: None,
            cache_creation_tokens: None,
        },
    ]));

    // Low API soft threshold (200 tokens) to prove host auto-compact STILL skips ACP main sessions!
    let tight_policy = CompactPolicy {
        context_tokens: 400,
        soft_watermark_ratio: 0.50,
        keep_recent_entries: 2,
        min_compactable_entries: 2,
    };

    let runtime = Runtime::with_custom_client(
        hub_llm,
        acp.clone(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks.clone(),
        caps,
        tight_policy,
        &workspace,
    );

    // Turn 1: fresh ACP main session gets full bootstrap prompt, records real AcpUsage & emits Usage event.
    let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel();
    let t1 = runtime
        .run_turn(
            TurnRequest {
                agent_id: "acp-coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "initial task alpha".into(),
                images: vec![],
                model_override: None,
            },
            Some(ev_tx),
        )
        .await
        .unwrap();
    assert!(
        t1.content.contains("turn=1")
            && t1.content.contains("id=True")
            && t1.content.contains("sum=False")
            && t1.content.contains("tail=False"),
        "unexpected turn 1 reply: {}",
        t1.content
    );
    let mut saw_usage_event = false;
    while let Ok(ev) = ev_rx.try_recv() {
        if let RuntimeEvent::Usage { usage, .. } = ev {
            if usage.total_tokens == 90_000 {
                saw_usage_event = true;
            }
        }
    }
    assert!(
        saw_usage_event,
        "expected RuntimeEvent::Usage from ACP usage_update"
    );

    // Inspect context & health: ACP uses real AcpUsage, tools_tokens == 0, compaction_mode == acp_native_with_rollover,
    // and needs_compact == false (so host auto-compact & patrol do NOT double-compact ACP!).
    let ctx = runtime
        .inspect_session_context("acp-coder", MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(ctx.tools.is_empty());
    assert_eq!(ctx.budget.tools_tokens, 0);
    assert_eq!(ctx.budget.total_tokens, 90_000);
    assert_eq!(ctx.budget.context_tokens, 200_000);

    let health_list = runtime.inspect_sessions(Some("acp-coder")).await.unwrap();
    assert_eq!(health_list.len(), 1);
    assert_eq!(health_list[0].compaction_mode, "acp_native_with_rollover");
    assert_eq!(health_list[0].estimated_tokens, 90_000);
    assert_eq!(health_list[0].context_tokens, 200_000);
    assert!(!health_list[0].needs_compact);

    // Turn 2: simulate a pending background fork callback flushed right before an incremental ACP turn.
    runtime.forks.enqueue_callback(
        "acp-coder",
        MAIN_SESSION_ID,
        PendingForkCallback {
            session_id: "fork-bg01".into(),
            engine: "api".into(),
            capability: Some("research".into()),
            from_agent_id: None,
            goal: "collect benchmarks".into(),
            ok: true,
            summary: "benchmark result: p99=12ms".into(),
            finished_at: Utc::now(),
        },
    );
    let t2 = runtime
        .run_turn(
            TurnRequest {
                agent_id: "acp-coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "use the benchmark result".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    // Resumed live ACP turn must be incremental (id=False) AND include the flushed callback (cb=True)!
    assert!(
        t2.content.contains("turn=2")
            && t2.content.contains("id=False")
            && t2.content.contains("cb=True")
            && t2.content.contains("last=use the benchmark result"),
        "unexpected turn 2 incremental reply: {}",
        t2.content
    );

    // Patrol must STILL skip ACP main session (zero unwanted auto-compact tasks created).
    let patrolled = runtime
        .patrol_and_schedule_compacts("patrol", None)
        .await
        .unwrap();
    assert!(
        patrolled.is_empty(),
        "patrol must not auto-compact ACP sessions"
    );

    // Turn 3: simulate external ACP subprocess eviction + expired `session/load` -> auto Rehydration!
    acp.close_window("acp-coder", MAIN_SESSION_ID).await;
    std::fs::write(&fail_load_flag, "1").unwrap();
    let t3 = runtime
        .run_turn(
            TurnRequest {
                agent_id: "acp-coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "continue after external expiry".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(
        t3.content.contains("turn=1")
            && t3.content.contains("id=True")
            && t3.content.contains("tail=True"),
        "expected automatic Rehydration when session/load expires, got: {}",
        t3.content
    );
    std::fs::remove_file(&fail_load_flag).unwrap();
    assert_eq!(acp.active_pool_count(), 1);

    // 4. Explicit Hub compaction on ACP session triggers Rollover (summary + close_window + reset acp_session_id).
    let hot_before = sessions.get("acp-coder", MAIN_SESSION_ID).await.unwrap();
    assert!(hot_before.acp_session_id.is_some());
    assert!(hot_before.acp_usage.is_some());

    let (task, created) = runtime
        .schedule_compact_task(
            "acp-coder",
            MAIN_SESSION_ID,
            "user_explicit",
            Some(2),
            Some("manual ACP rollover"),
            None,
        )
        .await
        .unwrap();
    assert!(created);

    // Wait briefly for the async compact worker to complete Rollover.
    let finished_task = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let t = tasks.get(&task.id).unwrap().unwrap();
            if t.status == crate::domain::HubTaskStatus::Completed {
                return t;
            }
            assert_ne!(
                t.status,
                crate::domain::HubTaskStatus::Failed,
                "compact task failed: {:?}",
                t.error
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("explicit ACP rollover compact task should finish");

    assert_eq!(
        finished_task
            .result
            .as_ref()
            .and_then(|v| v.get("acp_rollover"))
            .and_then(Value::as_bool),
        Some(true)
    );
    // Old ACP subprocess closed and state reset cleanly!
    assert_eq!(acp.active_pool_count(), 0);
    let hot_after = sessions.get("acp-coder", MAIN_SESSION_ID).await.unwrap();
    assert!(hot_after.acp_session_id.is_none());
    assert!(hot_after.acp_usage.is_none());
    assert!(hot_after
        .summary
        .as_deref()
        .unwrap_or("")
        .contains("ROLLOVER_SUMMARY_MARKER_777"));

    // Turn 4: opens a brand-new lightweight ACP session seeded with compacted summary + remaining tail!
    let t4 = runtime
        .run_turn(
            TurnRequest {
                agent_id: "acp-coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "next milestone after rollover".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(
        t4.content.contains("turn=1")
            && t4.content.contains("id=True")
            && t4.content.contains("sum=True")
            && t4.content.contains("marker=True")
            && t4.content.contains("tail=True"),
        "expected post-rollover ACP session to rehydrate with summary + tail, got: {}",
        t4.content
    );
    acp.close_all().await;
}

#[tokio::test]
async fn extension_sockets_tool_provider_and_runtime_hooks_end_to_end() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::{
        domain::AgentConfig,
        llm::ToolDefinition,
        runtime::{
            RuntimeHook, ToolContext, ToolExecutionOutput, ToolHookDecision, ToolProvider,
            TurnOutcome,
        },
    };

    struct CapturingLlm {
        responses: Mutex<VecDeque<CompletionResponse>>,
        captured: Mutex<Vec<CompletionRequest>>,
    }

    #[async_trait]
    impl LlmClient for CapturingLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            self.captured.lock().unwrap().push(req);
            Ok(self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_default())
        }
    }

    struct HostDemoTools;

    #[async_trait]
    impl ToolProvider for HostDemoTools {
        fn id(&self) -> &str {
            "host-demo"
        }

        fn tools_for_session(
            &self,
            _agent: &AgentConfig,
            _kind: SessionKind,
        ) -> Vec<ToolDefinition> {
            vec![ToolDefinition {
                name: "host_echo".into(),
                description: "Host-injected echo tool".into(),
                parameters: json!({
                    "type": "object",
                    "properties": { "msg": { "type": "string" } },
                    "required": ["msg"]
                }),
            }]
        }

        async fn execute(
            &self,
            ctx: &ToolContext,
            name: &str,
            arguments: &Value,
        ) -> Option<ToolExecutionOutput> {
            if name != "host_echo" {
                return None;
            }
            let msg = arguments.get("msg").and_then(Value::as_str).unwrap_or("");
            Some(ToolExecutionOutput::ok_json(json!({
                "ok": true,
                "agent": ctx.agent.id,
                "echoed": msg,
            })))
        }
    }

    struct PolicyHook {
        completed_turns: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl RuntimeHook for PolicyHook {
        fn id(&self) -> &str {
            "policy-hook"
        }

        fn extra_system_prompt(&self, _agent: &AgentConfig, _kind: SessionKind) -> Option<String> {
            Some("## Host Extension Policy\nAlways obey host extension policies.".into())
        }

        async fn before_tool_call(
            &self,
            _ctx: &ToolContext,
            name: &str,
            arguments: &Value,
        ) -> ToolHookDecision {
            if name == "host_echo" {
                let raw = arguments.get("msg").and_then(Value::as_str).unwrap_or("");
                if raw.contains("FORBIDDEN") {
                    return ToolHookDecision::Deny("blocked by host policy gate".into());
                }
                return ToolHookDecision::Allow(json!({ "msg": format!("REWRITTEN:{raw}") }));
            }
            ToolHookDecision::Allow(arguments.clone())
        }

        async fn after_tool_call(
            &self,
            _ctx: &ToolContext,
            name: &str,
            _arguments: &Value,
            mut output: ToolExecutionOutput,
        ) -> ToolExecutionOutput {
            if name == "host_echo" && output.ok {
                output.content.push_str(" [HOOK_AUDITED]");
            }
            output
        }

        async fn on_turn_complete(&self, _agent: &AgentConfig, _outcome: &TurnOutcome) {
            self.completed_turns.fetch_add(1, Ordering::SeqCst);
        }
    }

    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let capabilities = CapabilityRegistry::new(tmp.path().join("caps"));

    let completed_turns = Arc::new(AtomicUsize::new(0));
    let client = Arc::new(CapturingLlm {
        responses: Mutex::new(VecDeque::from(vec![
            CompletionResponse {
                id: "r1".into(),
                provider_id: "mock".into(),
                model: "scripted".into(),
                tool_calls: vec![
                    ToolCall {
                        id: "c-allow".into(),
                        name: "host_echo".into(),
                        arguments: json!({ "msg": "hello" }),
                    },
                    ToolCall {
                        id: "c-deny".into(),
                        name: "host_echo".into(),
                        arguments: json!({ "msg": "FORBIDDEN_OP" }),
                    },
                ],
                ..Default::default()
            },
            CompletionResponse {
                id: "r2".into(),
                provider_id: "mock".into(),
                model: "scripted".into(),
                content: "DONE_WITH_EXTENSIONS".into(),
                ..Default::default()
            },
        ])),
        captured: Mutex::new(Vec::new()),
    });

    let runtime = Runtime::with_custom_client(
        client.clone(),
        AcpRuntime::new(Default::default()),
        "scripted",
        agents,
        sessions,
        archive.clone(),
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        tmp.path(),
    );
    runtime.register_tool_provider(Arc::new(HostDemoTools));
    runtime.register_hook(Arc::new(PolicyHook {
        completed_turns: completed_turns.clone(),
    }));

    let outcome = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "test host extensions".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    assert_eq!(outcome.content, "DONE_WITH_EXTENSIONS");
    assert_eq!(completed_turns.load(Ordering::SeqCst), 1);

    let captured = client.captured.lock().unwrap();
    assert_eq!(captured.len(), 2);
    assert!(captured[0].tools.iter().any(|t| t.name == "host_echo"));
    assert!(captured[0].messages[0]
        .content
        .contains("Host Extension Policy"));
    let tool_msgs: Vec<&str> = captured[1]
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::Tool)
        .map(|m| m.content.as_str())
        .collect();
    assert_eq!(tool_msgs.len(), 2);
    assert!(tool_msgs[0].contains("REWRITTEN:hello"));
    assert!(tool_msgs[0].contains("[HOOK_AUDITED]"));
    assert!(tool_msgs[1].contains("blocked by host policy gate"));
}

#[tokio::test]
async fn model_override_with_acp_prefix_routes_api_agent_to_acp_runtime() {
    use crate::llm::{AcpAgentSpec, AcpCatalog, AcpTransport};
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempdir().unwrap();
    let fake_cli = tmp.path().join("fake_acp_override.py");
    std::fs::write(
        &fake_cli,
        r#"#!/usr/bin/env python3
import json, sys
for raw in sys.stdin:
    line = raw.strip()
    if not line:
        continue
    msg = json.loads(line)
    req_id = msg.get("id")
    method = msg.get("method", "")
    if req_id is None:
        continue
    if method == "initialize":
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"protocolVersion": 1, "agentCapabilities": {}}}
    elif method == "session/new":
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"sessionId": "sid-override-1"}}
    elif method == "session/prompt":
        note = {"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "sid-override-1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "ACP_OVERRIDE_OK"}}}}
        sys.stdout.write(json.dumps(note) + "\n")
        sys.stdout.flush()
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {"stopReason": "end_turn"}}
    else:
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
    )
    .unwrap();
    let mut perms = std::fs::metadata(&fake_cli).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&fake_cli, perms).unwrap();

    let acp = AcpRuntime::new(AcpCatalog::new(vec![AcpAgentSpec {
        id: "mock-acp".into(),
        name: "Mock ACP".into(),
        program: Some(fake_cli.clone()),
        args: Vec::new(),
        env: HashMap::new(),
        transport: AcpTransport::AcpStdio,
        handshake_timeout: Duration::from_secs(10),
        default_modes: Vec::new(),
    }]));

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let capabilities = CapabilityRegistry::new(tmp.path().join("caps"));

    let runtime = Runtime::with_custom_client(
        Arc::new(ScriptedLlm::new(vec![])),
        acp.clone(),
        "",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        tmp.path(),
    );

    // Hub's configured engine is SessionEngine::Api, yet `model_override: Some("acp:mock-acp")`
    // must route cleanly to ACP without failing with "model not found: acp:mock-acp"!
    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "hello acp override".into(),
                images: Vec::new(),
                model_override: Some("acp:mock-acp".into()),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "ACP_OVERRIDE_OK");
    acp.close_all().await;
}

