#![allow(unused_imports)]
use super::*;

#[tokio::test]
async fn apply_patch_multi_file_atomic_and_full_rewind_roundtrip() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::create_dir_all(workspace.join("scripts")).unwrap();
    std::fs::write(
        workspace.join("src/main.rs"),
        "fn main() {\n    println!(\"v1\");\n}\n",
    )
    .unwrap();
    std::fs::write(workspace.join("scripts/run.sh"), "#!/bin/sh\necho old\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            workspace.join("scripts/run.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    std::fs::write(workspace.join("legacy.txt"), "delete me\n").unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let patch_text = r#"*** Begin Patch
*** Add File: src/util.rs
+pub fn greet() -> &'static str {
+    "v2"
+}
*** Update File: src/main.rs
@@ fn main()
 fn main() {
-    println!("v1");
+    println!("{}", util::greet());
 }
*** Update File: scripts/run.sh
*** Move to: scripts/start.sh
@@
 #!/bin/sh
-echo old
+echo new
*** Delete File: legacy.txt
*** End Patch"#;

    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "ap-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![ToolCall {
                id: "call-ap".into(),
                name: "apply_patch".into(),
                arguments: json!({ "patch": patch_text }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "ap-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "multi-file patch applied".into(),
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

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Refactor main, rename script, drop legacy".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "multi-file patch applied");

    // Verify all 4 file ops succeeded atomically.
    assert_eq!(
        std::fs::read_to_string(workspace.join("src/util.rs")).unwrap(),
        "pub fn greet() -> &'static str {\n    \"v2\"\n}\n"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("src/main.rs")).unwrap(),
        "fn main() {\n    println!(\"{}\", util::greet());\n}\n"
    );
    assert!(!workspace.join("scripts/run.sh").exists());
    assert_eq!(
        std::fs::read_to_string(workspace.join("scripts/start.sh")).unwrap(),
        "#!/bin/sh\necho new\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(workspace.join("scripts/start.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o755);
    }
    assert!(!workspace.join("legacy.txt").exists());

    // Verify checkpoint captured every touched path and `/rewind` fully unwinds Add/Update/Move/Delete.
    let cps = runtime.list_checkpoints(&lead.id, MAIN_SESSION_ID);
    assert_eq!(
        cps.len(),
        1,
        "expected 1 turn checkpoint for apply_patch turn"
    );
    assert_eq!(
        cps[0].file_paths.len(),
        5,
        "checkpoint should cover util.rs + main.rs + run.sh + start.sh + legacy.txt"
    );

    let report = runtime
        .rewind_to_checkpoint(&lead.id, MAIN_SESSION_ID, None, false)
        .await
        .unwrap();
    assert_eq!(report.rolled_back_checkpoints, 1);

    assert!(
        !workspace.join("src/util.rs").exists(),
        "rewind must delete newly added file"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("src/main.rs")).unwrap(),
        "fn main() {\n    println!(\"v1\");\n}\n",
        "rewind must restore updated file"
    );
    assert!(
        !workspace.join("scripts/start.sh").exists(),
        "rewind must delete moved destination"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("scripts/run.sh")).unwrap(),
        "#!/bin/sh\necho old\n",
        "rewind must restore moved source"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("legacy.txt")).unwrap(),
        "delete me\n",
        "rewind must restore deleted file"
    );
}

#[tokio::test]
async fn security_guardrails_block_escape_self_tampering_and_enforce_landlock_on_bash() {
    // Create tempdir under `target/` (NOT `/tmp`) because `WorkspaceWrite` Landlock intentionally
    // grants `/tmp` for compiler/pytest scratch files while locking the rest of the filesystem.
    let target_base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    std::fs::create_dir_all(&target_base).unwrap();
    let tmp = tempfile::tempdir_in(&target_base).unwrap();
    let workspace = tmp.path().join("ws");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(workspace.join("seed.txt"), "safe\n").unwrap();

    let paths = DataPaths::from_data_dir(workspace.join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let outside_py_target = outside.join("py_escape.txt");
    let bad_patch = r#"*** Begin Patch
*** Add File: atomic_leak.txt
+should not exist
*** Update File: seed.txt
*** Move to: ../outside/moved_escape.txt
@@
-safe
+escaped
*** End Patch"#;

    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "sec-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                // 1. Direct workspace escape via write
                ToolCall {
                    id: "tc-1".into(),
                    name: "write".into(),
                    arguments: json!({ "path": "../outside/write_escape.txt", "content": "pwn" }),
                },
                // 2. Multi-file apply_patch escaping workspace on file #2
                ToolCall {
                    id: "tc-2".into(),
                    name: "apply_patch".into(),
                    arguments: json!({ "patch": bad_patch }),
                },
                // 3. Direct self-privilege-escalation write into `.data/astmora.db`
                ToolCall {
                    id: "tc-3".into(),
                    name: "write".into(),
                    arguments: json!({ "path": ".data/astmora.db", "content": "corrupt" }),
                },
                // 4. Catastrophic chained shell command hidden after `ls`
                ToolCall {
                    id: "tc-4".into(),
                    name: "bash".into(),
                    arguments: json!({ "command": "ls && rm -rf /" }),
                },
                // 5. Python subprocess trying to bypass text filters and write outside workspace (stopped by Landlock!)
                ToolCall {
                    id: "tc-5".into(),
                    name: "bash".into(),
                    arguments: json!({
                        "command": format!(
                            "python3 -c \"open('{}', 'w').write('escaped')\"",
                            outside_py_target.display()
                        )
                    }),
                },
                // 6. Legitimate write inside workspace
                ToolCall {
                    id: "tc-6".into(),
                    name: "write".into(),
                    arguments: json!({ "path": "legit.txt", "content": "allowed\n" }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "sec-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "security checks observed".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive.clone(),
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

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Exercise security guardrails".into(),
                images: vec![],
                model_override: None,
            },
            Some(ev_tx),
        )
        .await
        .unwrap();
    assert_eq!(out.content, "security checks observed");

    let mut blocked_tools = Vec::new();
    while let Ok(ev) = ev_rx.try_recv() {
        if let RuntimeEvent::SecurityBlocked { tool_name, .. } = ev {
            blocked_tools.push(tool_name);
        }
    }
    assert!(
        blocked_tools.len() >= 4,
        "expected >=4 SecurityBlocked events (write escape, apply_patch escape, self-tamper, rm -rf /), got {blocked_tools:?}"
    );

    assert!(!outside.join("write_escape.txt").exists());
    assert!(!workspace.join("atomic_leak.txt").exists());
    assert!(!outside.join("moved_escape.txt").exists());
    assert_eq!(
        std::fs::read_to_string(workspace.join("seed.txt")).unwrap(),
        "safe\n"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("legit.txt")).unwrap(),
        "allowed\n"
    );

    if runtime.sandbox_status().enforced {
        assert!(
            !outside_py_target.exists(),
            "Linux Landlock must block Python write outside workspace even when command text looks benign!"
        );
    }
}

#[tokio::test]
async fn interactive_approval_broker_supports_session_allowlist_and_deny() {
    use crate::runtime::{ApprovalDecision, SecurityPolicy};

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let approved_file = outside.join("approved_dir/ok.txt");
    let second_approved_file = outside.join("approved_dir/ok2.txt");
    let denied_file = outside.join("denied_dir/nope.txt");

    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "apr-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                // 1. Triggers ApprovalRequired -> operator grants AllowSession for `approved_dir`
                ToolCall {
                    id: "a1".into(),
                    name: "write".into(),
                    arguments: json!({ "path": approved_file.display().to_string(), "content": "first\n" }),
                },
                // 2. Same parent dir -> auto-allowed via session allowlist WITHOUT second prompt!
                ToolCall {
                    id: "a2".into(),
                    name: "write".into(),
                    arguments: json!({ "path": second_approved_file.display().to_string(), "content": "second\n" }),
                },
                // 3. Different outside dir -> triggers ApprovalRequired -> operator denies!
                ToolCall {
                    id: "a3".into(),
                    name: "write".into(),
                    arguments: json!({ "path": denied_file.display().to_string(), "content": "blocked\n" }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "apr-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "approval flow complete".into(),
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
    runtime.set_security_policy(SecurityPolicy::workspace_write().with_interactive_approvals(true));

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let mut bus_rx = runtime.subscribe_events();
    let rt_approver = runtime.clone();
    let prompts_seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let prompts_ref = prompts_seen.clone();
    let approver = tokio::spawn(async move {
        while let Ok(ev) = bus_rx.recv().await {
            if let RuntimeEvent::ApprovalRequired {
                approval_id,
                summary,
                ..
            } = ev.event
            {
                prompts_ref.lock().unwrap().push(summary.clone());
                let decision = if summary.contains("approved_dir") {
                    ApprovalDecision::AllowSession
                } else {
                    ApprovalDecision::Deny {
                        reason: Some("operator rejected external write".into()),
                    }
                };
                assert!(rt_approver.resolve_approval(&approval_id, decision));
            }
        }
    });

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Write files needing approval".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    approver.abort();
    assert_eq!(out.content, "approval flow complete");

    assert_eq!(
        prompts_seen.lock().unwrap().len(),
        2,
        "expected exactly 2 prompts (2nd write in approved_dir must reuse AllowSession!)"
    );
    assert_eq!(std::fs::read_to_string(&approved_file).unwrap(), "first\n");
    assert_eq!(
        std::fs::read_to_string(&second_approved_file).unwrap(),
        "second\n"
    );
    assert!(!denied_file.exists(), "denied file must not be written");
}

#[tokio::test]
async fn readonly_permission_mode_permits_inspection_and_blocks_all_writes() {
    use crate::runtime::SecurityPolicy;

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("readme.md"), "hello readonly\n").unwrap();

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
            id: "ro-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                ToolCall {
                    id: "r1".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "readme.md" }),
                },
                ToolCall {
                    id: "r2".into(),
                    name: "bash".into(),
                    arguments: json!({ "command": "ls -la" }),
                },
                ToolCall {
                    id: "r3".into(),
                    name: "write".into(),
                    arguments: json!({ "path": "blocked.txt", "content": "nope" }),
                },
                ToolCall {
                    id: "r4".into(),
                    name: "bash".into(),
                    arguments: json!({ "command": "touch blocked2.txt" }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "ro-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "readonly ok".into(),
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
    runtime.set_security_policy(SecurityPolicy::read_only());

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Inspect only".into(),
                images: vec![],
                model_override: None,
            },
            Some(tx),
        )
        .await
        .unwrap();
    assert_eq!(out.content, "readonly ok");

    let mut tool_results = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let RuntimeEvent::ToolResult { name, ok, .. } = ev {
            tool_results.push((name, ok));
        }
    }
    assert_eq!(
        tool_results,
        vec![
            ("read".to_owned(), true),
            ("bash".to_owned(), true),
            ("write".to_owned(), false),
            ("bash".to_owned(), false),
        ]
    );
    assert!(!workspace.join("blocked.txt").exists());
    assert!(!workspace.join("blocked2.txt").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn pty_tool_interactive_repl_security_guard_and_session_cleanup() {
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

    struct PtyReplLlm {
        step: std::sync::atomic::AtomicUsize,
        pty_id: Mutex<Option<String>>,
        saw_42: std::sync::atomic::AtomicBool,
        saw_rm_blocked: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl LlmClient for PtyReplLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let s = self.step.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(last) = req.messages.last().filter(|m| m.role == MessageRole::Tool) {
                if let Ok(v) = serde_json::from_str::<Value>(&last.content) {
                    if let Some(id) = v.get("pty_id").and_then(Value::as_str) {
                        *self.pty_id.lock().unwrap() = Some(id.to_owned());
                    }
                    if v.get("output")
                        .and_then(Value::as_str)
                        .is_some_and(|o| o.contains("RESULT_42"))
                    {
                        self.saw_42.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    if v.get("ok") == Some(&Value::Bool(false))
                        && v.get("error")
                            .and_then(Value::as_str)
                            .is_some_and(|e| e.contains("security policy denied"))
                    {
                        self.saw_rm_blocked
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            }

            let pid = self.pty_id.lock().unwrap().clone().unwrap_or_default();
            let tool_calls = match s {
                0 => vec![ToolCall {
                    id: "p0".into(),
                    name: "pty".into(),
                    arguments: json!({
                        "action": "start",
                        "command": "python3 -q -i",
                        "wait_ms": 1000
                    }),
                }],
                1 => vec![ToolCall {
                    id: "p1".into(),
                    name: "pty".into(),
                    arguments: json!({
                        "action": "write",
                        "pty_id": pid,
                        "input": "val = 21 * 2\n",
                        "wait_ms": 600
                    }),
                }],
                2 => vec![ToolCall {
                    id: "p2".into(),
                    name: "pty".into(),
                    arguments: json!({
                        "action": "write",
                        "pty_id": pid,
                        "input": "print(f'RESULT_{val}')\n",
                        "wait_ms": 1000
                    }),
                }],
                3 => vec![ToolCall {
                    id: "p3".into(),
                    name: "pty".into(),
                    arguments: json!({
                        "action": "write",
                        "pty_id": pid,
                        "input": "rm -rf /\n",
                        "wait_ms": 400
                    }),
                }],
                4 => vec![ToolCall {
                    id: "p4".into(),
                    name: "pty".into(),
                    arguments: json!({
                        "action": "close",
                        "pty_id": pid
                    }),
                }],
                _ => vec![],
            };
            Ok(CompletionResponse {
                id: format!("pty-r-{s}"),
                model: req.model,
                provider_id: "mock".into(),
                content: if tool_calls.is_empty() {
                    "pty repl done".into()
                } else {
                    String::new()
                },
                tool_calls,
                ..Default::default()
            })
        }
    }

    let llm = Arc::new(PtyReplLlm {
        step: std::sync::atomic::AtomicUsize::new(0),
        pty_id: Mutex::new(None),
        saw_42: std::sync::atomic::AtomicBool::new(false),
        saw_rm_blocked: std::sync::atomic::AtomicBool::new(false),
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

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Run interactive python REPL in PTY".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "pty repl done");
    assert!(
        llm.saw_42.load(std::sync::atomic::Ordering::SeqCst),
        "persistent Python REPL must retain `val = 42` across pty write calls"
    );
    assert!(
        llm.saw_rm_blocked.load(std::sync::atomic::Ordering::SeqCst),
        "security policy must block `rm -rf /` injected into open PTY"
    );
}

#[tokio::test]
async fn set_session_engine_with_options_persists_acp_mode_model_and_preserves_session_on_same_engine(
) {
    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::discover(dir.path());
    let runtime = Runtime::with_custom_client(
        Arc::new(ScriptedLlm::new(vec![])),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        dir.path(),
    );

    // 1. Switch main session from Api -> Acp(claude) with explicit mode & model.
    let s1 = runtime
        .set_session_engine_with_options(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "claude".into(),
            },
            Some(Some("acceptEdits".into())),
            Some(Some("claude-sonnet-4".into())),
        )
        .await
        .unwrap();
    assert_eq!(s1.acp_mode.as_deref(), Some("acceptEdits"));
    assert_eq!(s1.acp_model.as_deref(), Some("claude-sonnet-4"));

    // Simulate an active external ACP session ID on the main session.
    let _ = sessions
        .set_acp_state(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            None,
            Some("acp-live-123".into()),
            None,
        )
        .await
        .unwrap();

    // 2. Updating mode/model on the SAME ACP engine preserves acp_session_id and updates options.
    let s2 = runtime
        .set_session_engine_with_options(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "claude".into(),
            },
            Some(Some("default".into())),
            None,
        )
        .await
        .unwrap();
    assert_eq!(s2.acp_session_id.as_deref(), Some("acp-live-123"));
    assert_eq!(s2.acp_mode.as_deref(), Some("default"));
    assert_eq!(s2.acp_model.as_deref(), Some("claude-sonnet-4"));

    // 3. Clearing acp_model via "default" clears only acp_model while keeping acp_mode & acp_session_id.
    let s3 = runtime
        .set_session_engine_with_options(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "claude".into(),
            },
            None,
            Some(Some("default".into())),
        )
        .await
        .unwrap();
    assert_eq!(s3.acp_session_id.as_deref(), Some("acp-live-123"));
    assert_eq!(s3.acp_mode.as_deref(), Some("default"));
    assert_eq!(s3.acp_model, None);

    // 4. Switching to Api clears acp_session_id, acp_mode, and acp_model cleanly.
    let s4 = runtime
        .set_session_engine_with_options(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            SessionEngine::Api,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(s4.engine, SessionEngine::Api);
    assert_eq!(s4.acp_session_id, None);
    assert_eq!(s4.acp_mode, None);
    assert_eq!(s4.acp_model, None);
}

