#![allow(unused_imports)]
use super::*;

#[tokio::test]
async fn multi_file_apply_patch_populates_tool_paths_and_prunes_all_stale_reads() {
    use crate::runtime::prune::{prune_entries_with_stats, PruneOptions};

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::write(
        workspace.join("src/a.rs"),
        "pub const A: &str = \"old_a\";\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/b.rs"),
        "pub const B: &str = \"old_b\";\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/c.rs"),
        "pub const C: &str = \"delete_me\";\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/keep.rs"),
        "pub const KEEP: &str = \"stay\";\n",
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

    let patch = "\
*** Begin Patch
*** Update File: src/a.rs
@@
-pub const A: &str = \"old_a\";
+pub const A: &str = \"new_a\";
*** Update File: src/b.rs
@@
-pub const B: &str = \"old_b\";
+pub const B: &str = \"new_b\";
*** Delete File: src/c.rs
*** End Patch";

    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "mp-1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                ToolCall {
                    id: "r1".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/a.rs" }),
                },
                ToolCall {
                    id: "r2".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/b.rs" }),
                },
                ToolCall {
                    id: "r3".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/c.rs" }),
                },
                ToolCall {
                    id: "r4".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "src/keep.rs" }),
                },
                ToolCall {
                    id: "p1".into(),
                    name: "apply_patch".into(),
                    arguments: json!({ "patch": patch }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "mp-2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "multi-file patch pruned".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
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
    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: lead.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Read all files and patch 3 of them".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "multi-file patch pruned");

    let hot = sessions.get(&lead.id, MAIN_SESSION_ID).await.unwrap();
    let patch_entry = hot
        .entries
        .iter()
        .find(|e| e.tool_name.as_deref() == Some("apply_patch"))
        .expect("apply_patch session entry");
    assert_eq!(
        patch_entry.tool_paths.len(),
        3,
        "{:?}",
        patch_entry.tool_paths
    );

    let pruned = prune_entries_with_stats(&hot.entries, PruneOptions::default());
    assert_eq!(
        pruned.stale_file_snapshots, 3,
        "all 3 pre-patch reads (a.rs, b.rs, deleted c.rs) must be evicted"
    );
    let keep_msg = pruned
        .messages
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("r4"))
        .expect("r4 message");
    assert!(
        keep_msg.content.contains("stay"),
        "untouched keep.rs must NOT be evicted"
    );
}

#[tokio::test]
async fn session_bound_target_device_routes_workspace_tools_remotely_and_keeps_meta_tools_on_server(
) {
    struct MockRemoteWorkspace {
        calls: Mutex<Vec<(String, String, Value)>>,
    }

    #[async_trait::async_trait]
    impl RemoteWorkspaceExecutor for MockRemoteWorkspace {
        async fn execute(
            &self,
            device_id: &str,
            _ctx: &ToolContext,
            tool_name: &str,
            arguments: &Value,
        ) -> ToolExecutionOutput {
            self.calls.lock().unwrap().push((
                device_id.to_owned(),
                tool_name.to_owned(),
                arguments.clone(),
            ));
            ToolExecutionOutput::ok_json(
                json!({ "text": format!("remote[{device_id}]:{tool_name}:ok") }),
            )
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/astmora.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace);

    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "r1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                ToolCall {
                    id: "c1".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "README.md" }),
                },
                ToolCall {
                    id: "c2".into(),
                    name: "memory_recall".into(),
                    arguments: json!({ "query": "test" }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "r2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "done remote".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        &workspace,
    );
    let mock_ws = Arc::new(MockRemoteWorkspace {
        calls: Mutex::new(Vec::new()),
    });
    runtime.set_remote_workspace_executor(Some(mock_ws.clone()));

    let updated = runtime
        .set_session_target_device(HUB_AGENT_ID, MAIN_SESSION_ID, Some("dev-mac-1".into()))
        .await
        .unwrap();
    assert_eq!(updated.target_device.as_deref(), Some("dev-mac-1"));

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "check readme and memory".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "done remote");

    let recorded = mock_ws.calls.lock().unwrap().clone();
    assert_eq!(
        recorded.len(),
        1,
        "only workspace tool should route remotely"
    );
    assert_eq!(recorded[0].0, "dev-mac-1");
    assert_eq!(recorded[0].1, "read");
}

#[tokio::test]
async fn session_bound_target_device_routes_acp_remotely_and_rehydrates_on_host_switch() {
    struct MockRemoteAcp {
        turns: Mutex<Vec<(String, Option<String>, Option<String>)>>,
        closed: Mutex<Vec<(String, String, String)>>,
    }

    #[async_trait::async_trait]
    impl RemoteAcpExecutor for MockRemoteAcp {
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
            events: Option<tokio::sync::mpsc::UnboundedSender<crate::llm::AcpEvent>>,
            _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
        ) -> Result<crate::llm::AcpTurnOutcome, crate::llm::AcpError> {
            self.turns.lock().unwrap().push((
                device_id.to_owned(),
                request.existing_session_id.clone(),
                request.bootstrap_prompt.clone(),
            ));
            if let Some(tx) = events {
                let _ = tx.send(crate::llm::AcpEvent::AnswerDelta(format!(
                    "from {device_id}"
                )));
            }
            Ok(crate::llm::AcpTurnOutcome {
                session_id: format!("sid-{device_id}"),
                content: format!("from {device_id}"),
                thinking: String::new(),
                stop_reason: "end_turn".into(),
                reused_session: request.existing_session_id.is_some(),
                usage: None,
                current_mode: None,
                current_model: None,
            })
        }

        async fn close_window(&self, device_id: &str, agent_id: &str, window_id: &str) {
            self.closed.lock().unwrap().push((
                device_id.to_owned(),
                agent_id.to_owned(),
                window_id.to_owned(),
            ));
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/astmora.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace);

    let runtime = Runtime::with_custom_client(
        Arc::new(ScriptedLlm::new(vec![])),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        &workspace,
    );
    let mock_acp = Arc::new(MockRemoteAcp {
        turns: Mutex::new(Vec::new()),
        closed: Mutex::new(Vec::new()),
    });
    runtime.set_remote_acp_executor(Some(mock_acp.clone()));

    runtime
        .set_session_engine(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "claude".into(),
            },
        )
        .await
        .unwrap();
    runtime
        .set_session_target_device(HUB_AGENT_ID, MAIN_SESSION_ID, Some("dev-a".into()))
        .await
        .unwrap();

    // Turn 1 on dev-a -> new session
    let t1 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "hello dev a".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(t1.content, "from dev-a");

    // Turn 2 on dev-a -> reuses sid-dev-a
    let _t2 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "second turn on dev a".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Switch target to dev-b -> must close window on dev-a and reset existing_session_id so dev-b rehydrates
    runtime
        .set_session_target_device(HUB_AGENT_ID, MAIN_SESSION_ID, Some("dev-b".into()))
        .await
        .unwrap();
    let t3 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "continue on dev b".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(t3.content, "from dev-b");

    let turns = mock_acp.turns.lock().unwrap().clone();
    assert_eq!(turns.len(), 3);
    assert_eq!(turns[0].0, "dev-a");
    assert_eq!(turns[0].1, None);
    assert_eq!(turns[1].0, "dev-a");
    assert_eq!(turns[1].1.as_deref(), Some("sid-dev-a"));
    assert_eq!(turns[2].0, "dev-b");
    assert_eq!(
        turns[2].1, None,
        "switching device must clear previous host acp_session_id"
    );
    assert!(
        turns[2].2.as_deref().unwrap_or("").contains("hello dev a"),
        "bootstrap_prompt on dev-b should rehydrate prior cloud conversation"
    );

    let closed = mock_acp.closed.lock().unwrap().clone();
    assert!(closed.iter().any(|(d, _, _)| d == "dev-a"));
}

#[tokio::test]
async fn blueprint_spawn_downward_permission_cap_and_incremental_sync() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(workspace.join("_ai/blueprints")).unwrap();
    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/astmora.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace);

    // Save v1.0.0 read_only blueprint.
    let bp_v1 = crate::capability::AgentBlueprint {
        id: "audit-reader".into(),
        name: "Audit Reader".into(),
        version: "1.0.0".into(),
        category: "data".into(),
        description: "Read-only research auditor".into(),
        persona: String::new(),
        workflow: String::new(),
        plugins: vec!["research".into()],
        extra_skills: vec![],
        trigger: TriggerMode::EventOnly,
        default_engine: SessionEngine::Api,
        permission_mode: Some("read_only".into()),
        default_owned_projects: vec!["docs".into()],
        model: None,
        reasoning_effort: None,
        system_prompt: Some("Original v1 audit prompt".into()),
        source_path: String::new(),
    };
    crate::capability::save_blueprint(&capabilities.blueprints_dir(), bp_v1).unwrap();

    // Scripted LLM attempts a `write` tool call on turn 1, then replies cleanly after security block.
    let scripted = ScriptedLlm::new(vec![
        CompletionResponse {
            id: "r1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc1".into(),
                name: "write".into(),
                arguments: json!({
                    "path": "forbidden.txt",
                    "content": "should not be written"
                }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "r2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "Write was blocked as expected.".into(),
            ..Default::default()
        },
    ]);

    // Host runs in WorkspaceWrite mode; read_only specialist must still be capped downward to ReadOnly!
    let runtime = Runtime::with_custom_client(
        Arc::new(scripted),
        AcpRuntime::default(),
        "mock",
        agents.clone(),
        sessions.clone(),
        archive,
        memory,
        tasks,
        capabilities.clone(),
        CompactPolicy::default(),
        &workspace,
    );

    let mut spawned = runtime
        .spawn_agent_from_blueprint("audit-reader", Some("my-auditor"), None)
        .await
        .unwrap();
    assert_eq!(spawned.blueprint_id.as_deref(), Some("audit-reader"));
    assert_eq!(spawned.blueprint_version.as_deref(), Some("1.0.0"));
    assert_eq!(spawned.permission_mode.as_deref(), Some("read_only"));
    assert_eq!(spawned.engine, SessionEngine::Api);

    // Execute a turn: the `write` tool MUST be denied by downward permission capping!
    let turn = runtime
        .run_turn(
            TurnRequest {
                agent_id: "my-auditor".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Try writing a file".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(turn.content, "Write was blocked as expected.");
    assert!(
        !workspace.join("forbidden.txt").exists(),
        "read_only blueprint specialist must NEVER write files even under WorkspaceWrite host"
    );

    // Customize agent locally (add custom plugin, project, and prompt), then upgrade blueprint to v1.1.0!
    spawned.plugins.push("custom-local".into());
    spawned.owned_projects.push("my-repo".into());
    spawned.system_prompt = Some("My custom specialist prompt".into());
    agents.save(&spawned).unwrap();

    let bp_v2 = crate::capability::AgentBlueprint {
        id: "audit-reader".into(),
        name: "Audit Reader".into(),
        version: "1.1.0".into(),
        category: "data".into(),
        description: "Upgraded auditor".into(),
        persona: String::new(),
        workflow: String::new(),
        plugins: vec!["research".into(), "writing".into()],
        extra_skills: vec!["fact-check".into()],
        trigger: TriggerMode::ConditionProbe,
        default_engine: SessionEngine::Api,
        permission_mode: Some("read_only".into()),
        default_owned_projects: vec!["docs".into()],
        model: None,
        reasoning_effort: None,
        system_prompt: Some("Upgraded v2 blueprint prompt".into()),
        source_path: String::new(),
    };
    crate::capability::save_blueprint(&capabilities.blueprints_dir(), bp_v2).unwrap();

    // Incremental sync with sync_prompt=false: merges new plugin/skill & bumps blueprint_version,
    // while preserving custom plugin, owned_projects, and custom prompt!
    let report = runtime
        .sync_agent_from_blueprint("my-auditor", None, false, None)
        .unwrap();
    assert_eq!(report["ok"], json!(true));
    assert_eq!(report["added_plugins"], json!(["writing"]));
    assert_eq!(report["added_skills"], json!(["fact-check"]));

    let after = agents.get("my-auditor").unwrap();
    assert_eq!(after.blueprint_version.as_deref(), Some("1.1.0"));
    assert!(after.plugins.contains(&"custom-local".to_owned()));
    assert!(after.plugins.contains(&"writing".to_owned()));
    assert!(after.owned_projects.contains(&"my-repo".to_owned()));
    assert_eq!(
        after.system_prompt.as_deref(),
        Some("My custom specialist prompt")
    );

    // Explicit sync_prompt=true updates system_prompt too.
    let _ = runtime
        .sync_agent_from_blueprint("my-auditor", None, true, None)
        .unwrap();
    let after_prompt = agents.get("my-auditor").unwrap();
    assert_eq!(
        after_prompt.system_prompt.as_deref(),
        Some("Upgraded v2 blueprint prompt")
    );
}

#[tokio::test]
async fn agent_bound_device_for_hands_is_independent_from_acp_compute_sharing() {
    struct MockHands(Mutex<Vec<(String, String)>>);
    #[async_trait::async_trait]
    impl RemoteWorkspaceExecutor for MockHands {
        async fn execute(
            &self,
            device_id: &str,
            _ctx: &ToolContext,
            tool_name: &str,
            _arguments: &Value,
        ) -> ToolExecutionOutput {
            self.0
                .lock()
                .unwrap()
                .push((device_id.to_owned(), tool_name.to_owned()));
            ToolExecutionOutput::ok_json(
                json!({ "text": format!("hands:{device_id}:{tool_name}") }),
            )
        }
    }

    struct MockAcp(Mutex<Vec<String>>);
    #[async_trait::async_trait]
    impl RemoteAcpExecutor for MockAcp {
        fn list_agents(&self, _device_id: &str) -> Vec<crate::llm::AcpAgentInfo> {
            vec![crate::llm::AcpAgentInfo {
                id: "codex".into(),
                name: "Codex".into(),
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
            _request: crate::llm::AcpTurnRequest,
            _events: Option<tokio::sync::mpsc::UnboundedSender<crate::llm::AcpEvent>>,
            _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
        ) -> Result<crate::llm::AcpTurnOutcome, crate::llm::AcpError> {
            self.0.lock().unwrap().push(device_id.to_owned());
            Ok(crate::llm::AcpTurnOutcome {
                session_id: format!("sid-{device_id}"),
                content: format!("acp:{device_id}"),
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
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/astmora.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut specialist = crate::domain::AgentConfig::default_hub();
    specialist.id = "dev-specialist".into();
    specialist.name = "Dev Specialist".into();
    specialist.is_hub = false;
    specialist.device_id = Some("ml:dev-hands".into());
    agents.create(specialist).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions
        .load_or_create_main("dev-specialist")
        .await
        .unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace);
    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "r1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                name: "read".into(),
                arguments: json!({ "path": "README.md" }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "r2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "done".into(),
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
        capabilities,
        CompactPolicy::default(),
        &workspace,
    );
    let hands = Arc::new(MockHands(Mutex::new(Vec::new())));
    let acp = Arc::new(MockAcp(Mutex::new(Vec::new())));
    runtime.set_remote_workspace_executor(Some(hands.clone()));
    runtime.set_remote_acp_executor(Some(acp.clone()));

    // 1. API turn uses the agent's bound device (`ml:dev-hands`) for workspace Hands.
    let _ = runtime
        .run_turn(
            TurnRequest {
                agent_id: "dev-specialist".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "read README".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        hands.0.lock().unwrap().as_slice(),
        &[("ml:dev-hands".to_owned(), "read".to_owned())]
    );

    // 2. Switching session ACP compute sharing to `ml:dev-compute` leaves agent.device_id intact
    //    and routes ACP exclusively to `ml:dev-compute`.
    let updated = runtime
        .set_session_acp_config(
            "dev-specialist",
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "codex".into(),
            },
            None,
            None,
            Some(Some("ml:dev-compute".into())),
        )
        .await
        .unwrap();
    assert_eq!(updated.acp_device.as_deref(), Some("ml:dev-compute"));
    assert_eq!(
        runtime
            .agents()
            .get("dev-specialist")
            .unwrap()
            .device_id
            .as_deref(),
        Some("ml:dev-hands")
    );
    let acp_turn = runtime
        .run_turn(
            TurnRequest {
                agent_id: "dev-specialist".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "run on shared compute".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(acp_turn.content, "acp:ml:dev-compute");
    assert_eq!(
        acp.0.lock().unwrap().as_slice(),
        &["ml:dev-compute".to_owned()]
    );
}

#[tokio::test]
async fn remote_bound_agent_prompt_omits_host_paths_and_excludes_symbols() {
    struct MockRemoteWithCtx;

    #[async_trait::async_trait]
    impl RemoteWorkspaceExecutor for MockRemoteWithCtx {
        async fn execute(
            &self,
            device_id: &str,
            _ctx: &ToolContext,
            tool_name: &str,
            _arguments: &Value,
        ) -> ToolExecutionOutput {
            ToolExecutionOutput::ok_json(json!({ "text": format!("{device_id}:{tool_name}:ok") }))
        }

        fn device_context(&self, device_id: &str) -> Option<crate::runtime::RemoteDeviceContext> {
            (device_id == "dev-win-b").then(|| crate::runtime::RemoteDeviceContext {
                device_id: "dev-win-b".into(),
                name: "WORK-M".into(),
                os: Some("windows".into()),
                workspace: Some("ALL_DRIVES (C:\\Users\\Alex)".into()),
                default_cwd: Some("C:\\Users\\Alex".into()),
                full_disk: true,
                online: true,
                available_acp_agents: vec!["kimi".into()],
            })
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("host-linux-ws");
    let cap_root = workspace.join("_ai/plugins/coding");
    let scripts_dir = cap_root.join("scripts");
    std::fs::create_dir_all(&scripts_dir).unwrap();
    std::fs::write(
        cap_root.join("PLUGIN.yaml"),
        "id: coding\nname: Coding\nversion: 0.1.0\ndescription: Coding plugin\nrequired_tools:\n  - read\n  - bash\n",
    )
    .unwrap();
    std::fs::write(
        cap_root.join("SKILL.md"),
        "---\nname: coding\ndescription: Lookup code\n---\nBody\n",
    )
    .unwrap();
    std::fs::write(scripts_dir.join("probe.py"), "print('ok')\n").unwrap();

    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/astmora.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut lead = crate::domain::AgentConfig::default_hub();
    lead.id = "software-lead".into();
    lead.name = "软件项目负责人".into();
    lead.is_hub = false;
    lead.plugins = vec!["coding".into()];
    lead.device_id = Some("dev-win-b".into());
    agents.create(lead).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main("software-lead").await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace);
    let llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "r1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![
                ToolCall {
                    id: "c1".into(),
                    name: "symbols".into(),
                    arguments: json!({ "action": "outline", "path": "Cargo.toml" }),
                },
                ToolCall {
                    id: "c2".into(),
                    name: "pty".into(),
                    arguments: json!({ "action": "start", "command": "uname" }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "r2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "verified remote context".into(),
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
        capabilities,
        CompactPolicy::default(),
        &workspace,
    );
    runtime.set_remote_workspace_executor(Some(Arc::new(MockRemoteWithCtx)));

    let inspected = runtime
        .inspect_session_context("software-lead", MAIN_SESSION_ID)
        .await
        .unwrap();
    let host_ws_str = workspace.to_string_lossy();
    assert!(
        !inspected.system_prompt.contains(host_ws_str.as_ref()),
        "remote agent prompt must not leak host workspace path:\n{}",
        inspected.system_prompt
    );
    assert!(
        !inspected.system_prompt.contains("SKILL.md"),
        "remote agent prompt must not embed host SKILL.md paths:\n{}",
        inspected.system_prompt
    );
    assert!(inspected.system_prompt.contains("WORK-M"));
    assert!(inspected.system_prompt.contains("windows"));
    assert!(inspected
        .system_prompt
        .contains("ALL_DRIVES (C:\\Users\\Alex)"));
    assert!(inspected.system_prompt.contains("C:\\Users\\Alex"));
    assert!(inspected.system_prompt.contains("kimi"));
    assert!(
        !inspected.tools.iter().any(|t| t.name == "symbols"),
        "symbols tool must not be exposed to remote-bound agent: {:?}",
        inspected.tools.iter().map(|t| &t.name).collect::<Vec<_>>()
    );
    assert!(
        !inspected.tools.iter().any(|t| t.name == "pty"),
        "pty tool must not be exposed to remote-bound agent: {:?}",
        inspected.tools.iter().map(|t| &t.name).collect::<Vec<_>>()
    );

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: "software-lead".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "check os".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "verified remote context");
    let ctx_after = runtime
        .inspect_session_context("software-lead", MAIN_SESSION_ID)
        .await
        .unwrap();
    let tool_msgs: Vec<&str> = ctx_after
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::Tool)
        .map(|m| m.content.as_str())
        .collect();
    assert!(
        tool_msgs.iter().any(|c| c.contains("local host workspace")),
        "direct symbols call must be rejected cleanly: {:?}",
        tool_msgs
    );
    assert!(
        tool_msgs
            .iter()
            .any(|c| c.contains("only available on the local host")),
        "direct pty call must be rejected cleanly: {:?}",
        tool_msgs
    );
}

