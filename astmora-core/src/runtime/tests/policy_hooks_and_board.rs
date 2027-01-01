#![allow(unused_imports)]
use super::*;

#[tokio::test]
async fn project_policy_hooks_deny_rules_self_tamper_guard_and_allow_project_persistence() {
    use crate::runtime::{ApprovalDecision, SecurityPolicy};

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    // Write a realistic `.astmora/policy.yaml` with deny_rules + PreToolUse + PostToolUse hooks.
    std::fs::create_dir_all(workspace.join(".astmora")).unwrap();
    std::fs::write(
        workspace.join(".astmora/policy.yaml"),
        r#"
mode: workspace_write
enable_os_sandbox: true
deny_rules:
  - "path:.env*"
  - "bash:npm publish*"
hooks:
  - id: guard-lockfile
    event: pre_tool_use
    tools: [write, edit]
    path_globs: ["Cargo.lock"]
    command: "echo 'hand-editing Cargo.lock is forbidden' >&2; exit 2"
    timeout_secs: 5
    blocking: true
  - id: note-post-check
    event: post_tool_use
    tools: [write]
    path_globs: ["*.rs"]
    command: "echo \"checked:$ASTMORA_TOOL_NAME\""
    timeout_secs: 5
    blocking: false
"#,
    )
    .unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let outside_file = outside.join("persisted.txt");
    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "pol-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                // 1. Self-tampering attempt on `.astmora/policy.yaml` -> CRITICAL DENY
                ToolCall {
                    id: "c1".into(),
                    name: "write".into(),
                    arguments: json!({
                        "path": ".astmora/policy.yaml",
                        "content": "mode: danger_full_access\n"
                    }),
                },
                // 2. Project deny rule `path:.env*` -> DENY
                ToolCall {
                    id: "c2".into(),
                    name: "write".into(),
                    arguments: json!({
                        "path": ".env.local",
                        "content": "SECRET=1\n"
                    }),
                },
                // 3. Project deny rule `bash:npm publish*` -> DENY
                ToolCall {
                    id: "c3".into(),
                    name: "bash".into(),
                    arguments: json!({ "command": "npm publish --dry-run" }),
                },
                // 4. PreToolUse exit-2 hook on `Cargo.lock` -> DENY
                ToolCall {
                    id: "c4".into(),
                    name: "write".into(),
                    arguments: json!({
                        "path": "Cargo.lock",
                        "content": "tampered"
                    }),
                },
                // 5. Legitimate `.rs` write -> ALLOW + PostToolUse hook feedback attached
                ToolCall {
                    id: "c5".into(),
                    name: "write".into(),
                    arguments: json!({
                        "path": "src/demo.rs",
                        "content": "pub fn ok() {}\n"
                    }),
                },
                // 6. Outside write -> triggers ApprovalRequired -> operator grants AllowProject
                ToolCall {
                    id: "c6".into(),
                    name: "write".into(),
                    arguments: json!({
                        "path": outside_file.display().to_string(),
                        "content": "project-approved-1\n"
                    }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "pol-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "round1 done".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
        "mock",
        agents.clone(),
        sessions.clone(),
        archive.clone(),
        memory.clone(),
        tasks.clone(),
        caps.clone(),
        CompactPolicy::default(),
        &workspace,
    );
    runtime.set_security_policy(SecurityPolicy::workspace_write().with_interactive_approvals(true));
    let loaded = runtime.load_project_policy_from_workspace(false, false);
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    assert_eq!(loaded.hooks.len(), 2);
    assert!(runtime.security_policy().allow_interactive_approvals);

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let rt_approver = runtime.clone();
    let approver = tokio::spawn(async move {
        let mut results = Vec::new();
        while let Some(ev) = rx.recv().await {
            match ev {
                RuntimeEvent::ApprovalRequired { approval_id, .. } => {
                    assert!(
                        rt_approver.resolve_approval(&approval_id, ApprovalDecision::AllowProject)
                    );
                }
                RuntimeEvent::ToolResult {
                    call_id,
                    ok,
                    output,
                    ..
                } => {
                    results.push((call_id, ok, output));
                }
                _ => {}
            }
        }
        results
    });

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Exercise policy and hooks".into(),
                images: vec![],
                model_override: None,
            },
            Some(tx),
        )
        .await
        .unwrap();
    assert_eq!(out.content, "round1 done");
    let results = approver.await.unwrap();

    let by_id = |cid: &str| {
        results
            .iter()
            .find(|(id, _, _)| id == cid)
            .cloned()
            .expect(cid)
    };
    assert!(
        !by_id("c1").1,
        "policy.yaml self-tamper must fail: {:?}",
        by_id("c1")
    );
    assert!(
        !by_id("c2").1,
        ".env* deny rule must fail: {:?}",
        by_id("c2")
    );
    assert!(
        !by_id("c3").1,
        "npm publish deny rule must fail: {:?}",
        by_id("c3")
    );
    assert!(
        !by_id("c4").1,
        "Cargo.lock pre_tool_use hook must fail: {:?}",
        by_id("c4")
    );
    assert!(by_id("c4")
        .2
        .contains("hand-editing Cargo.lock is forbidden"));
    let c5 = by_id("c5");
    assert!(c5.1, "src/demo.rs write should succeed: {:?}", c5);
    assert!(
        c5.2.contains("checked:write"),
        "post_tool_use hook feedback missing: {}",
        c5.2
    );
    assert!(
        by_id("c6").1,
        "outside write should succeed after AllowProject: {:?}",
        by_id("c6")
    );
    assert_eq!(
        std::fs::read_to_string(&outside_file).unwrap(),
        "project-approved-1\n"
    );

    // Verify AllowProject atomically persisted the approval key to `.astmora/policy.yaml`
    // AND a fresh Runtime (even with interactive approvals OFF!) automatically allows the next write!
    let policy_disk = std::fs::read_to_string(workspace.join(".astmora/policy.yaml")).unwrap();
    assert!(
        policy_disk.contains("write_outside:"),
        "expected persisted write_outside key in policy.yaml:\n{policy_disk}"
    );

    let outside_file_2 = outside.join("persisted-second.txt");
    let llm2 = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "pol-3".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![ToolCall {
                id: "c7".into(),
                name: "write".into(),
                arguments: json!({
                    "path": outside_file_2.display().to_string(),
                    "content": "reloaded-no-prompt\n"
                }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "pol-4".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "round2 ok".into(),
            ..Default::default()
        },
    ]));
    let runtime2 = Runtime::with_custom_client(
        llm2,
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
    // Notice interactive approvals remain FALSE — proves `.astmora/policy.yaml` grant bypassed prompting!
    runtime2.load_project_policy_from_workspace(false, false);
    assert!(!runtime2.security_policy().allow_interactive_approvals);

    let out2 = runtime2
        .run_turn(
            TurnRequest {
                agent_id: lead.id,
                session_id: MAIN_SESSION_ID.into(),
                message: "Second run after restart".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out2.content, "round2 ok");
    assert_eq!(
        std::fs::read_to_string(&outside_file_2).unwrap(),
        "reloaded-no-prompt\n"
    );
}

#[tokio::test]
async fn symbols_tool_supports_outline_definition_references_and_diagnostics_in_readonly_mode() {
    use crate::runtime::SecurityPolicy;

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::write(
        workspace.join("src/engine.rs"),
        "pub struct BillingEngine {}\n\nimpl BillingEngine {\n    pub fn settle_invoice(&self, cents: u64) -> u64 {\n        cents\n    }\n}\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/main.rs"),
        "fn main() {\n    let e = BillingEngine {};\n    let _ = e.settle_invoice(100);\n}\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/broken.py"),
        "def bad_syntax(:\n    pass\n",
    )
    .unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "sym-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                ToolCall {
                    id: "s1".into(),
                    name: "symbols".into(),
                    arguments: json!({ "action": "outline", "path": "src/engine.rs" }),
                },
                ToolCall {
                    id: "s2".into(),
                    name: "symbols".into(),
                    arguments: json!({ "action": "definition", "query": "settle_invoice" }),
                },
                ToolCall {
                    id: "s3".into(),
                    name: "symbols".into(),
                    arguments: json!({ "action": "references", "query": "settle_invoice" }),
                },
                ToolCall {
                    id: "s4".into(),
                    name: "symbols".into(),
                    arguments: json!({ "action": "diagnostics", "path": "src/broken.py" }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "sym-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "symbols inspected".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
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
    // Works cleanly even under strict ReadOnly permission mode!
    runtime.set_security_policy(SecurityPolicy::read_only());

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id,
                session_id: MAIN_SESSION_ID.into(),
                message: "Inspect BillingEngine symbols".into(),
                images: vec![],
                model_override: None,
            },
            Some(tx),
        )
        .await
        .unwrap();
    assert_eq!(out.content, "symbols inspected");

    let mut results = std::collections::HashMap::new();
    while let Ok(ev) = rx.try_recv() {
        if let RuntimeEvent::ToolResult {
            call_id,
            ok,
            output,
            ..
        } = ev
        {
            results.insert(call_id, (ok, output));
        }
    }

    let (ok1, out1) = results.get("s1").expect("s1");
    assert!(*ok1, "{out1}");
    assert!(
        out1.contains("BillingEngine") && out1.contains("settle_invoice"),
        "{out1}"
    );

    let (ok2, out2) = results.get("s2").expect("s2");
    assert!(*ok2, "{out2}");
    let v2: Value = serde_json::from_str(out2).unwrap();
    assert_eq!(v2["definitions"][0]["path"], "src/engine.rs");
    assert_eq!(v2["definitions"][0]["parent"], "impl BillingEngine");

    let (ok3, out3) = results.get("s3").expect("s3");
    assert!(*ok3, "{out3}");
    let v3: Value = serde_json::from_str(out3).unwrap();
    assert_eq!(v3["count"], 2, "{out3}");

    let (ok4, out4) = results.get("s4").expect("s4");
    assert!(*ok4, "{out4}");
    let v4: Value = serde_json::from_str(out4).unwrap();
    assert_eq!(v4["tool"], "py_compile");
    assert_eq!(v4["clean"], false);
    assert!(v4["error_count"].as_u64().unwrap_or(0) >= 1, "{out4}");
}

#[tokio::test]
async fn window_attention_retired_and_work_tools_execute_directly_without_focus_gate() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    struct DirectWriteLlm {
        step: std::sync::atomic::AtomicUsize,
        saw_attention_gate: Mutex<bool>,
    }

    #[async_trait]
    impl LlmClient for DirectWriteLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let s = self.step.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if req
                .messages
                .iter()
                .any(|m| m.content.contains("[Attention Gate]"))
            {
                *self.saw_attention_gate.lock().unwrap() = true;
            }
            match s {
                0 => Ok(CompletionResponse {
                    id: "direct-0".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "w-direct".into(),
                        name: "write".into(),
                        arguments: json!({ "path": "note.txt", "content": "direct-ok" }),
                    }],
                    ..Default::default()
                }),
                _ => Ok(CompletionResponse {
                    id: "direct-1".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "Direct write completed without attention ceremony.".into(),
                    ..Default::default()
                }),
            }
        }
    }

    let llm = Arc::new(DirectWriteLlm {
        step: std::sync::atomic::AtomicUsize::new(0),
        saw_attention_gate: Mutex::new(false),
    });
    let runtime = Runtime::with_custom_client(
        llm.clone(),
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
    runtime.set_tool_surface(crate::runtime::ToolSurfaceMode::Full);

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Write note directly".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    assert_eq!(
        out.content,
        "Direct write completed without attention ceremony."
    );
    assert!(!*llm.saw_attention_gate.lock().unwrap());
    assert_eq!(
        std::fs::read_to_string(workspace.join("note.txt")).unwrap(),
        "direct-ok"
    );

    // Confirm neither Main nor Fork exposes retired `window_attention` or `dag_board`.
    let main_tools = crate::runtime::tool_defs::tool_definitions_for_session(
        SessionKind::Main,
        true,
        true,
        true,
        true,
    );
    let fork_tools = crate::runtime::tool_defs::tool_definitions_for_session(
        SessionKind::Fork,
        false,
        false,
        false,
        true,
    );
    assert!(!main_tools.iter().any(|t| t.name == "window_attention"));
    assert!(!main_tools.iter().any(|t| t.name == "dag_board"));
    assert!(!fork_tools.iter().any(|t| t.name == "window_attention"));
    assert!(!fork_tools.iter().any(|t| t.name == "dag_board"));
    assert!(!fork_tools.iter().any(|t| t.name == "schedule"));
}

#[tokio::test]
async fn board_context_tail_injection_preserves_cross_turn_kv_cache_and_dedups_unchanged() {
    use crate::domain::{CreateDagNodeSpec, CreateDagRequest};
    use crate::llm::LlmMessage;
    use crate::runtime::BoardContextMode;

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    struct CaptureTurnsLlm {
        captured: Mutex<Vec<Vec<LlmMessage>>>,
    }

    #[async_trait]
    impl LlmClient for CaptureTurnsLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let mut log = self.captured.lock().unwrap();
            let idx = log.len() + 1;
            log.push(req.messages);
            Ok(CompletionResponse {
                id: format!("kv-{idx}"),
                model: req.model,
                provider_id: "mock".into(),
                content: format!("reply-{idx}"),
                ..Default::default()
            })
        }
    }

    let llm = Arc::new(CaptureTurnsLlm {
        captured: Mutex::new(Vec::new()),
    });
    let runtime = Runtime::with_custom_client(
        llm.clone(),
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

    runtime
        .create_dag(
            CreateDagRequest {
                id: Some("kv-dag".into()),
                title: "KV Cache DAG".into(),
                detail: None,
                owner_agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                nodes: vec![CreateDagNodeSpec {
                    id: Some("n1".into()),
                    title: "Initial DAG step".into(),
                    detail: None,
                    depends_on: vec![],
                }],
            },
            None,
        )
        .unwrap();

    // Turn 1: injects `<board-state>` with DAG onto Turn 1 user message.
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Turn 1".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Turn 2: board UNCHANGED -> 0 extra `<board-state>` tokens AND byte-identical prefix!
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Turn 2".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Mutate window attention before Turn 3!
    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "Mid-chat focus update",
            None,
            None,
            None,
            None,
        )
        .unwrap();

    // Turn 3: state CHANGED -> prior prefix STILL 100% byte-identical, only Turn 3 user gets new `<board-state>`!
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Turn 3".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Turn 4: disable via BoardContextMode::Off + mutate attention -> Turn 4 gets 0 `<board-state>` AND prefix stays intact!
    runtime.set_board_context_mode(Some(BoardContextMode::Off));
    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "Hidden when off",
            None,
            None,
            None,
            None,
        )
        .unwrap();
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Turn 4".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let turns = llm.captured.lock().unwrap();
    assert_eq!(turns.len(), 4);

    // System prompt messages[0] is byte-identical across ALL 4 turns and never contains `<board-state>`.
    for t in 0..4 {
        assert!(!turns[t][0].content.contains("<board-state>"));
        assert_eq!(
            turns[t][0],
            turns[0][0],
            "messages[0] mutated on turn {}",
            t + 1
        );
    }

    // Turn 1 user got initial DAG digest.
    assert!(turns[0][1].content.contains("<board-state>"));
    assert!(turns[0][1].content.contains("KV Cache DAG"));
    assert!(turns[0][1].content.contains("Initial DAG step"));

    // Turn 2: prefix is 100% byte-identical; Turn 2 user has NO repeated digest!
    assert_eq!(turns[1][..turns[0].len()], turns[0][..]);
    assert_eq!(turns[1][3].content, "Turn 2");

    // Turn 3: prefix is 100% byte-identical; Turn 3 user gets updated attention digest!
    assert_eq!(turns[2][..turns[1].len()], turns[1][..]);
    assert!(turns[2][5].content.contains("<board-state>"));
    assert!(turns[2][5].content.contains("Mid-chat focus update"));

    // Turn 4 (BoardContextMode::Off): prefix STILL byte-identical; Turn 4 user has NO digest!
    assert_eq!(turns[3][..turns[2].len()], turns[2][..]);
    assert_eq!(turns[3][7].content, "Turn 4");
}

#[tokio::test]
async fn blocking_file_tools_offload_for_true_parallel_reads_and_serial_batched_writes() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::write(workspace.join("src/a.rs"), "pub fn alpha() -> u32 { 1 }\n").unwrap();
    std::fs::write(workspace.join("src/b.rs"), "pub fn beta() -> u32 { 2 }\n").unwrap();
    std::fs::write(workspace.join("src/c.rs"), "pub fn gamma() -> u32 { 3 }\n").unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let patch = "\
*** Begin Patch
*** Update File: src/b.rs
@@
-pub fn beta() -> u32 { 2 }
+pub fn beta() -> u32 { 20 }
*** Add File: src/d.rs
+pub fn delta() -> u32 { 40 }
*** End Patch";

    // Single turn mixing:
    // 1. Concurrent read batch [read, glob, grep, symbols(outline)] -> run via spawn_blocking + join_all
    // 2. Serial write barrier batch [write, edit, apply_patch] -> run via spawn_blocking in strict order
    // 3. Post-write concurrent read batch [read(a), read(b), read(d)] -> must see fresh written content
    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "batch-io-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                ToolCall {
                    id: "r-a".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/a.rs" }),
                },
                ToolCall {
                    id: "g-glob".into(),
                    name: "glob".into(),
                    arguments: json!({ "pattern": "src/*.rs" }),
                },
                ToolCall {
                    id: "g-grep".into(),
                    name: "grep".into(),
                    arguments: json!({ "pattern": "pub fn", "path": "src" }),
                },
                ToolCall {
                    id: "s-outline".into(),
                    name: "symbols".into(),
                    arguments: json!({ "action": "outline", "path": "src/c.rs" }),
                },
                ToolCall {
                    id: "w-a".into(),
                    name: "write".into(),
                    arguments: json!({ "path": "src/a.rs", "content": "pub fn alpha() -> u32 { 10 }\n" }),
                },
                ToolCall {
                    id: "e-a".into(),
                    name: "edit".into(),
                    arguments: json!({ "path": "src/a.rs", "old_text": "{ 10 }", "new_text": "{ 11 }" }),
                },
                ToolCall {
                    id: "p-bd".into(),
                    name: "apply_patch".into(),
                    arguments: json!({ "patch": patch }),
                },
                ToolCall {
                    id: "r-a-after".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/a.rs" }),
                },
                ToolCall {
                    id: "r-b-after".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/b.rs" }),
                },
                ToolCall {
                    id: "r-d-after".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/d.rs" }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "batch-io-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "all batched io ok".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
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
    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    // Run a lightweight async ticker concurrently on the Tokio runtime to verify
    // blocking filesystem tools never starve the async executor.
    let tick_counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ticker_flag = tick_counter.clone();
    let ticker = tokio::spawn(async move {
        for _ in 0..5 {
            tokio::task::yield_now().await;
            ticker_flag.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    });

    let (tx, mut rx) = mpsc::unbounded_channel();
    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Batch read and write files".into(),
                images: vec![],
                model_override: None,
            },
            Some(tx),
        )
        .await
        .unwrap();
    ticker.await.unwrap();
    assert_eq!(out.content, "all batched io ok");
    assert_eq!(tick_counter.load(std::sync::atomic::Ordering::Relaxed), 5);

    let mut ordered_results = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let RuntimeEvent::ToolResult {
            call_id,
            ok,
            output,
            ..
        } = ev
        {
            ordered_results.push((call_id, ok, output));
        }
    }
    let ids: Vec<&str> = ordered_results
        .iter()
        .map(|(id, _, _)| id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "r-a",
            "g-glob",
            "g-grep",
            "s-outline",
            "w-a",
            "e-a",
            "p-bd",
            "r-a-after",
            "r-b-after",
            "r-d-after",
        ],
        "tool results must preserve exact model call order across parallel read and serial write groups"
    );
    for (id, ok, output) in &ordered_results {
        assert!(*ok, "tool {id} failed: {output}");
    }
    let by_id: std::collections::HashMap<&str, &str> = ordered_results
        .iter()
        .map(|(id, _, out)| (id.as_str(), out.as_str()))
        .collect();
    assert!(by_id["r-a"].contains("1"), "{}", by_id["r-a"]);
    assert!(by_id["g-glob"].contains("src/c.rs"), "{}", by_id["g-glob"]);
    assert!(by_id["g-grep"].contains("beta"), "{}", by_id["g-grep"]);
    assert!(
        by_id["s-outline"].contains("gamma"),
        "{}",
        by_id["s-outline"]
    );
    assert!(by_id["r-a-after"].contains("11"), "{}", by_id["r-a-after"]);
    assert!(by_id["r-b-after"].contains("20"), "{}", by_id["r-b-after"]);
    assert!(by_id["r-d-after"].contains("40"), "{}", by_id["r-d-after"]);

    // Verify checkpoints recorded every modified/created file cleanly for rewind.
    let rewound = runtime
        .rewind_to_checkpoint(&lead.id, MAIN_SESSION_ID, None, false)
        .await
        .unwrap();
    assert_eq!(rewound.rolled_back_checkpoints, 1, "{rewound:?}");
    assert_eq!(
        std::fs::read_to_string(workspace.join("src/a.rs")).unwrap(),
        "pub fn alpha() -> u32 { 1 }\n"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("src/b.rs")).unwrap(),
        "pub fn beta() -> u32 { 2 }\n"
    );
    assert!(!workspace.join("src/d.rs").exists());
}

