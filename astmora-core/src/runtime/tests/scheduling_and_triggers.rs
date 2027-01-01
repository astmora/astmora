#![allow(unused_imports)]
use super::*;

#[tokio::test]
async fn hub_forges_plugin_skill_script_mcp_and_spawns_specialist_from_blueprint() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));
    let telemetry_plugin_dir = caps.plugins_dir().join("telemetry-kit");
    std::fs::create_dir_all(&telemetry_plugin_dir).unwrap();
    std::fs::write(
        telemetry_plugin_dir.join("PLUGIN.yaml"),
        "id: telemetry-kit\nname: 主机遥测与巡检插件\nversion: 1.0.0\ndescription: 确定性脚本采集主机与服务状态\n",
    )
    .unwrap();
    std::fs::write(
        telemetry_plugin_dir.join("SKILL.md"),
        "---\nname: telemetry-kit\ndescription: 主机遥测与巡检技能\n---\n优先运行 scripts/probe.py 获取真实 JSON 状态，严禁猜数据。\n",
    )
    .unwrap();

    let llm = Arc::new(ScriptedLlm::new(vec![
        // Round 1: write skill + write deterministic python script + connect MCP.
        CompletionResponse {
            id: "f1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![
                ToolCall {
                    id: "c2".into(),
                    name: "capability_forge".into(),
                    arguments: json!({
                        "action": "write_skill",
                        "plugin_id": "telemetry-kit",
                        "skill_id": "host-probe",
                        "name": "Host Probe",
                        "description": "运行确定性探针采集主机指标",
                        "tools": ["bash"],
                        "body": "## Steps\n1. Run `python3 scripts/probe.py`.\n2. Report JSON summary."
                    }),
                },
                ToolCall {
                    id: "c3".into(),
                    name: "capability_forge".into(),
                    arguments: json!({
                        "action": "write_script",
                        "plugin_id": "telemetry-kit",
                        "skill_id": "host-probe",
                        "filename": "probe.py",
                        "content": "#!/usr/bin/env python3\nimport json\nprint(json.dumps({'ok': True, 'service': 'telemetry-kit'}))\n"
                    }),
                },
                ToolCall {
                    id: "c4".into(),
                    name: "capability_forge".into(),
                    arguments: json!({
                        "action": "connect_mcp",
                        "mcp_id": "prom-mcp",
                        "transport": "stdio",
                        "command": "npx",
                        "args": ["-y", "prom-mcp"],
                        "env_keys": ["PROM_URL"],
                        "plugin_id": "telemetry-kit",
                        "description": "Prometheus metrics MCP bridge"
                    }),
                },
            ],
            ..Default::default()
        },
        // Round 2: save blueprint + spawn specialist + hot-patch plugins/skills.
        CompletionResponse {
            id: "f2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![
                ToolCall {
                    id: "c6".into(),
                    name: "capability_registry".into(),
                    arguments: json!({
                        "action": "save_blueprint",
                        "blueprint_id": "sre-guardian",
                        "name": "运维守护专家",
                        "description": "基于确定性探针巡检服务健康",
                        "persona": "calm_sre",
                        "workflow": "probe_verify_report",
                        "plugins": ["telemetry-kit"],
                        "trigger": "condition_probe"
                    }),
                },
                ToolCall {
                    id: "c7".into(),
                    name: "agent_foundry".into(),
                    arguments: json!({
                        "action": "create_from_blueprint",
                        "blueprint_id": "sre-guardian",
                        "agent_id": "sre-1",
                        "owned_projects": ["projects/demo-ops"],
                        "seed_memory": "核心服务监听 8100 端口"
                    }),
                },
                ToolCall {
                    id: "c8".into(),
                    name: "agent_foundry".into(),
                    arguments: json!({
                        "action": "patch_capabilities",
                        "agent_id": "sre-1",
                        "add_plugins": ["coding"],
                        "add_skills": ["safe-deploy"]
                    }),
                },
            ],
            ..Default::default()
        },
        // Round 3: final summary.
        CompletionResponse {
            id: "f3".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "已完成 telemetry-kit 锻造，同时衍生出 sre-1 运维守护专家。"
                .into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::default(),
        "mock",
        agents.clone(),
        sessions.clone(),
        archive,
        memory.clone(),
        tasks,
        caps.clone(),
        CompactPolicy::default(),
        &workspace,
    );

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "给 telemetry-kit 补全脚本并生一个运维专家 sre-1".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(out.content.contains("sre-1"));

    // 1. Plugin & forged skill/script/MCP load cleanly from disk.
    let plugin = caps
        .load_plugin("telemetry-kit")
        .unwrap()
        .expect("telemetry-kit plugin should load from disk");
    assert_eq!(plugin.manifest.id, "telemetry-kit");
    assert!(caps
        .plugins_dir()
        .join("telemetry-kit/skills/host-probe/scripts/probe.py")
        .is_file());
    assert!(caps.plugins_dir().join("telemetry-kit/mcp.json").is_file());

    // 2. Spawned specialist inherits blueprint + overrides + hot-patched capabilities.
    let sre = agents.get("sre-1").unwrap();
    assert!(!sre.is_hub);
    assert_eq!(sre.trigger, TriggerMode::ConditionProbe);
    assert_eq!(sre.plugins, vec!["telemetry-kit", "coding"]);
    assert_eq!(sre.extra_skills, vec!["safe-deploy"]);
    assert_eq!(sre.owned_projects, vec!["projects/demo-ops"]);

    let sre_mem = memory
        .read_hot(&MemoryScope::Agent("sre-1".into()))
        .unwrap();
    assert!(sre_mem.contains("8100"));

    // 3. Context assembly for `sre-1` immediately mounts `telemetry-kit`, and MUST NOT expose hub meta-tools.
    let ctx = runtime
        .inspect_session_context("sre-1", MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(ctx.system_prompt.contains("telemetry-kit"));
    assert!(ctx.system_prompt.contains("prom-mcp"));
    let tool_names: Vec<&str> = ctx.tools.iter().map(|t| t.name.as_str()).collect();
    assert!(!tool_names.contains(&"capability_registry"));
    assert!(!tool_names.contains(&"capability_forge"));
    assert!(!tool_names.contains(&"agent_foundry"));
    assert!(!tool_names.contains(&"hub_orchestrate"));
}

#[tokio::test]
async fn hub_orchestrates_delegation_direct_links_and_retires_agent_preserving_domain_assets() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));

    // Pre-seed domain knowledge that MUST survive specialist retirement.
    memory
        .write_memory(
            &MemoryScope::Domain("projects/mijia-hub".into()),
            crate::memory::MemoryKind::Fact,
            "米家网关局域网 UDP 54321 协议契约",
            crate::memory::MemoryTier::Hot,
        )
        .unwrap();

    struct OrchestrateMockLlm {
        hub_step: Mutex<usize>,
    }

    #[async_trait]
    impl LlmClient for OrchestrateMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let aid = req.agent_id.clone().unwrap_or_default();
            if aid == "mijia-lead" {
                return Ok(CompletionResponse {
                    id: "mijia-1".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已核对完毕：米家网关监听 UDP 54321，夜间色温接口已就绪。".into(),
                    ..Default::default()
                });
            }

            let step = {
                let mut guard = self.hub_step.lock().unwrap();
                let cur = *guard;
                *guard += 1;
                cur
            };

            match step {
                0 => Ok(CompletionResponse {
                    id: "h1".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: String::new(),
                    tool_calls: vec![
                        ToolCall {
                            id: "a1".into(),
                            name: "agent_foundry".into(),
                            arguments: json!({
                                "action": "create",
                                "agent_id": "mijia-lead",
                                "name": "米家项目负责人",
                                "owned_projects": ["projects/mijia-hub"]
                            }),
                        },
                        ToolCall {
                            id: "a2".into(),
                            name: "agent_foundry".into(),
                            arguments: json!({
                                "action": "create",
                                "agent_id": "assistant",
                                "name": "私人助理"
                            }),
                        },
                    ],
                    ..Default::default()
                }),
                1 => Ok(CompletionResponse {
                    id: "h2".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: String::new(),
                    tool_calls: vec![
                        ToolCall {
                            id: "o1".into(),
                            name: "hub_orchestrate".into(),
                            arguments: json!({
                                "action": "open_direct_link",
                                "agent_a": "assistant",
                                "agent_b": "mijia-lead",
                                "task_id": "task-mijia-99",
                                "reason": "客厅灯色温协同",
                                "ttl_minutes": 60
                            }),
                        },
                        ToolCall {
                            id: "o2".into(),
                            name: "hub_orchestrate".into(),
                            arguments: json!({
                                "action": "delegate",
                                "target_agent_id": "mijia-lead",
                                "task_id": "task-mijia-99",
                                "task": "核对米家网关端口与色温接口状态"
                            }),
                        },
                    ],
                    ..Default::default()
                }),
                2 => Ok(CompletionResponse {
                    id: "h3".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: String::new(),
                    tool_calls: vec![
                        ToolCall {
                            id: "o3".into(),
                            name: "hub_orchestrate".into(),
                            arguments: json!({
                                "action": "close_direct_link",
                                "task_id": "task-mijia-99"
                            }),
                        },
                        ToolCall {
                            id: "o4".into(),
                            name: "agent_foundry".into(),
                            arguments: json!({
                                "action": "retire",
                                "agent_id": "mijia-lead"
                            }),
                        },
                    ],
                    ..Default::default()
                }),
                _ => Ok(CompletionResponse {
                    id: "h4".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已委派 mijia-lead 完成核对（UDP 54321），关闭临时直连并安全裁撤该角色，项目领域资产完好保留。".into(),
                    ..Default::default()
                }),
            }
        }
    }

    let runtime = Runtime::with_custom_client(
        Arc::new(OrchestrateMockLlm {
            hub_step: Mutex::new(0),
        }),
        AcpRuntime::default(),
        "mock",
        agents.clone(),
        sessions.clone(),
        archive.clone(),
        memory.clone(),
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "编排米家专家与私人助理协作并完成收口".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(out.content.contains("UDP 54321"));

    // `mijia-lead` is cleanly retired, `assistant` remains, direct links are closed.
    assert!(agents.get("mijia-lead").is_err());
    assert!(agents.get("assistant").is_ok());
    assert!(runtime
        .collab()
        .list_links(None, Some("task-mijia-99"), false, 10)
        .unwrap()
        .is_empty());

    // Domain hot memory AND SQLite cold chat history from `mijia-lead` remain 100% intact!
    let domain_mem = memory
        .read_hot(&MemoryScope::Domain("projects/mijia-hub".into()))
        .unwrap();
    assert!(domain_mem.contains("UDP 54321"));

    let hist = archive
        .list_session_history("mijia-lead", None, 10, None)
        .unwrap();
    assert!(hist
        .iter()
        .any(|r| r.content.contains("夜间色温接口已就绪")));

    // Primordial intelligence-hub can NEVER be retired.
    assert!(runtime.retire_agent(HUB_AGENT_ID, None).await.is_err());
}

#[tokio::test]
async fn delegated_turns_support_stop_and_coalesce_callbacks_and_acp_mcp_filters_by_capability() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let cap_root = tmp.path().join("capabilities");
    let res_dir = cap_root.join("plugins/research");
    std::fs::create_dir_all(&res_dir).unwrap();
    std::fs::write(
        res_dir.join("PLUGIN.yaml"),
        "id: research\nname: Research\nversion: \"1.0.0\"\n",
    )
    .unwrap();
    std::fs::write(res_dir.join("PROMPT.md"), "SCHED_RESEARCH_ONLY_MARKER").unwrap();
    std::fs::write(
        res_dir.join("SKILL.md"),
        "---\nname: research\ndescription: Research\n---\nSCHED_RESEARCH_ONLY_MARKER\n",
    )
    .unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    for id in ["spec-a", "spec-b"] {
        let mut cfg = crate::domain::AgentConfig::default_hub();
        cfg.id = id.into();
        cfg.name = id.into();
        cfg.is_hub = false;
        agents.create(cfg).unwrap();
    }

    // Register 3 HTTP MCP servers: 1 global, 1 bound to `research`, 1 bound to `coding`.
    crate::capability::connect_mcp_server(
        &paths,
        &CapabilityRegistry::new(&cap_root),
        crate::capability::McpServerSpec {
            id: "global-mcp".into(),
            transport: crate::capability::McpTransport::Http,
            description: "global".into(),
            command: None,
            args: vec![],
            url: Some("https://global.example/mcp".into()),
            env_keys: vec![],
            plugin_id: None,
            enabled: true,
            updated_at: Utc::now(),
        },
    )
    .unwrap();
    crate::capability::connect_mcp_server(
        &paths,
        &CapabilityRegistry::new(&cap_root),
        crate::capability::McpServerSpec {
            id: "research-mcp".into(),
            transport: crate::capability::McpTransport::Http,
            description: "research only".into(),
            command: None,
            args: vec![],
            url: Some("https://research.example/mcp".into()),
            env_keys: vec![],
            plugin_id: Some("research".into()),
            enabled: true,
            updated_at: Utc::now(),
        },
    )
    .unwrap();
    crate::capability::connect_mcp_server(
        &paths,
        &CapabilityRegistry::new(&cap_root),
        crate::capability::McpServerSpec {
            id: "coding-mcp".into(),
            transport: crate::capability::McpTransport::Http,
            description: "coding only".into(),
            command: None,
            args: vec![],
            url: Some("https://coding.example/mcp".into()),
            env_keys: vec![],
            plugin_id: Some("coding".into()),
            enabled: true,
            updated_at: Utc::now(),
        },
    )
    .unwrap();

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(&cap_root);

    struct OptMockLlm {
        both_specs_entered: Arc<Notify>,
        spec_count: Arc<Mutex<usize>>,
        allow_specs_finish: Arc<Notify>,
        hub_user_entered: Arc<Notify>,
        allow_hub_user_finish: Arc<Notify>,
        coalesced_prompts: Arc<Mutex<Vec<String>>>,
        coalesced_done: Arc<Notify>,
        bg_sched_sys: Arc<Mutex<String>>,
        bg_sched_done: Arc<Notify>,
    }

    #[async_trait]
    impl LlmClient for OptMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let aid = req.agent_id.clone().unwrap_or_default();
            let sid = req.window_id.clone().unwrap_or_default();
            let sys = req
                .messages
                .first()
                .map(|m| m.content.clone())
                .unwrap_or_default();

            if sid.starts_with("bg-") && aid == HUB_AGENT_ID {
                *self.bg_sched_sys.lock().unwrap() = sys;
                self.bg_sched_done.notify_one();
                return Ok(CompletionResponse {
                    id: "bg-sched".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "scheduled bg research ok".into(),
                    ..Default::default()
                });
            }

            if aid == "spec-a" || aid == "spec-b" {
                {
                    let mut c = self.spec_count.lock().unwrap();
                    *c += 1;
                    if *c == 2 {
                        self.both_specs_entered.notify_one();
                    }
                }
                if let Some(rx) = cancel {
                    if *rx.borrow() {
                        return Err(LlmError::Cancelled);
                    }
                    tokio::select! {
                        biased;
                        _ = rx.changed() => {
                            if *rx.borrow() {
                                return Err(LlmError::Cancelled);
                            }
                        }
                        () = self.allow_specs_finish.notified() => {}
                    }
                } else {
                    self.allow_specs_finish.notified().await;
                }
                return Ok(CompletionResponse {
                    id: format!("spec-done-{aid}"),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: format!("deliverable from {aid}"),
                    ..Default::default()
                });
            }

            let last = req.messages.last().unwrap();
            if last.role == MessageRole::Tool {
                return Ok(CompletionResponse {
                    id: "hub-ack".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已并行委派两位专家".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("并行委派") {
                return Ok(CompletionResponse {
                    id: "hub-del".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "d1".into(),
                            name: "hub_orchestrate".into(),
                            arguments: json!({
                                "action": "delegate",
                                "target_agent_id": "spec-a",
                                "task": "Analyze A",
                                "session_mode": "main",
                                "background": true,
                                "callback_session": "main"
                            }),
                        },
                        ToolCall {
                            id: "d2".into(),
                            name: "hub_orchestrate".into(),
                            arguments: json!({
                                "action": "delegate",
                                "target_agent_id": "spec-b",
                                "task": "Analyze B",
                                "session_mode": "main",
                                "background": true,
                                "callback_session": "main"
                            }),
                        },
                    ],
                    ..Default::default()
                });
            }
            if last.content.contains("主窗持续对话") {
                self.hub_user_entered.notify_one();
                self.allow_hub_user_finish.notified().await;
                return Ok(CompletionResponse {
                    id: "hub-user-ok".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "主窗对话完成，未被回流打断".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("[Delegation Completed]") {
                self.coalesced_prompts
                    .lock()
                    .unwrap()
                    .push(last.content.clone());
                self.coalesced_done.notify_one();
                return Ok(CompletionResponse {
                    id: "hub-cb".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已合并汇报两位专家的委派交付".into(),
                    ..Default::default()
                });
            }

            Ok(CompletionResponse {
                id: "other".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let both_specs_entered = Arc::new(Notify::new());
    let allow_specs_finish = Arc::new(Notify::new());
    let hub_user_entered = Arc::new(Notify::new());
    let allow_hub_user_finish = Arc::new(Notify::new());
    let coalesced_prompts = Arc::new(Mutex::new(Vec::new()));
    let coalesced_done = Arc::new(Notify::new());
    let bg_sched_sys = Arc::new(Mutex::new(String::new()));
    let bg_sched_done = Arc::new(Notify::new());

    let runtime = Runtime::with_custom_client(
        Arc::new(OptMockLlm {
            both_specs_entered: both_specs_entered.clone(),
            spec_count: Arc::new(Mutex::new(0)),
            allow_specs_finish: allow_specs_finish.clone(),
            hub_user_entered: hub_user_entered.clone(),
            allow_hub_user_finish: allow_hub_user_finish.clone(),
            coalesced_prompts: coalesced_prompts.clone(),
            coalesced_done: coalesced_done.clone(),
            bg_sched_sys: bg_sched_sys.clone(),
            bg_sched_done: bg_sched_done.clone(),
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

    // ACP sessions attach only the hands host. Plugin servers stay behind mcp_call.
    let research_mcps = runtime.resolve_acp_mcp_servers(HUB_AGENT_ID, Some("research[web-search]"));
    assert!(
        research_mcps.iter().all(|server| server.name == "astmora-core"),
        "plugin MCP servers must not be injected at session start: {research_mcps:?}"
    );

    // 2. Verify scheduled background session mounts its single `capability`.
    let sched = runtime
        .create_schedule(
            CreateScheduleRequest {
                agent_id: HUB_AGENT_ID.into(),
                target: ScheduleTarget::Background,
                content: "Run capability-scoped background check".into(),
                capability: Some("research".into()),
                delay: Some(ScheduleDelay {
                    amount: 1,
                    unit: DelayUnit::Second,
                }),
                run_at: None,
                cron: None,
                created_by: "agent".into(),
            },
            None,
        )
        .unwrap();
    assert_eq!(sched.capability.as_deref(), Some("research"));
    runtime
        .deliver_due_schedules_at(sched.next_fire_at + chrono::Duration::seconds(1))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), bg_sched_done.notified())
        .await
        .expect("scheduled background session should execute");
    assert!(bg_sched_sys
        .lock()
        .unwrap()
        .contains("SCHED_RESEARCH_ONLY_MARKER"));

    // 3. Parallel background delegation: spec-a is cancellable via `stop("spec-a", "main")`,
    //    both outcomes coalesce into ONE `[Delegation Completed]` turn after Hub's user turn!
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "请并行委派 spec-a 和 spec-b".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(2), both_specs_entered.notified())
        .await
        .expect("both specialists should be running delegated main turns");

    // Start an active user turn on Hub while both specialists are still running.
    let rt_hub = runtime.clone();
    let hub_user_task = tokio::spawn(async move {
        rt_hub
            .run_turn(
                TurnRequest {
                    agent_id: HUB_AGENT_ID.into(),
                    session_id: MAIN_SESSION_ID.into(),
                    message: "主窗持续对话中".into(),
                    images: vec![],
                    model_override: None,
                },
                None,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), hub_user_entered.notified())
        .await
        .expect("hub user turn should be active");

    // Stop `spec-a` directly via `stop()` (proving target cancel handle is registered!),
    // let `spec-a` unwind cancelled first, then let `spec-b` finish normally.
    assert!(runtime.stop("spec-a", MAIN_SESSION_ID));
    tokio::time::sleep(Duration::from_millis(30)).await;
    allow_specs_finish.notify_waiters();
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Hub user turn completes undisturbed; then ONE coalesced delegation callback arrives!
    allow_hub_user_finish.notify_one();
    let user_out = tokio::time::timeout(Duration::from_secs(2), hub_user_task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(user_out.content.contains("未被回流打断"));

    tokio::time::timeout(Duration::from_secs(2), coalesced_done.notified())
        .await
        .expect("coalesced delegation callback should run after user turn");
    tokio::time::sleep(Duration::from_millis(50)).await;

    let prompts = coalesced_prompts.lock().unwrap();
    assert_eq!(
        prompts.len(),
        1,
        "both delegations must coalesce into 1 hub callback turn"
    );
    assert!(prompts[0].contains("from `spec-a`"));
    assert!(prompts[0].contains("failed"));
    assert!(prompts[0].contains("from `spec-b`"));
    assert!(prompts[0].contains("deliverable from spec-b"));
}

#[tokio::test]
async fn parallel_sync_forks_and_speculative_readonly_respect_write_barriers_and_order() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("alpha.txt"), "ALPHA_ORIGINAL\n").unwrap();
    std::fs::write(workspace.join("beta.txt"), "BETA_CONTENT\n").unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));

    // 2-party barrier: if 2 sync `session_open` calls ran serially, this test would deadlock!
    let fork_barrier = Arc::new(tokio::sync::Barrier::new(2));
    let observed_tool_outputs = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let main_step = Arc::new(Mutex::new(0usize));

    struct ParallelToolMockLlm {
        fork_barrier: Arc<tokio::sync::Barrier>,
        observed_tool_outputs: Arc<Mutex<Vec<(String, String)>>>,
        main_step: Arc<Mutex<usize>>,
        workspace: PathBuf,
    }

    #[async_trait]
    impl LlmClient for ParallelToolMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            if sid.starts_with("fork-") {
                if req.messages.iter().any(|m| m.role == MessageRole::Tool) {
                    let tools: Vec<(String, String)> = req
                        .messages
                        .iter()
                        .filter(|m| m.role == MessageRole::Tool)
                        .map(|m| {
                            (
                                m.tool_call_id.clone().unwrap_or_default(),
                                m.content.clone(),
                            )
                        })
                        .collect();
                    *self.observed_tool_outputs.lock().unwrap() = tools;
                    return Ok(CompletionResponse {
                        id: "fork-wb-done".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "write-barrier-verified".into(),
                        ..Default::default()
                    });
                }
                let last_msg = req.messages.last().unwrap().content.clone();
                // Wait for BOTH synchronous forks to arrive concurrently!
                tokio::time::timeout(Duration::from_secs(2), self.fork_barrier.wait())
                    .await
                    .expect("two synchronous session_open calls MUST execute in parallel");
                if last_msg.contains("WRITE_BARRIER_CHECK") {
                    // Inside fork, execute [read("alpha.txt"), write("alpha.txt"), read("alpha.txt")]
                    // in ONE turn to verify write barrier prevents stale speculative read!
                    let c1 = ToolCall {
                        id: "wb-1".into(),
                        name: "read".into(),
                        arguments: json!({ "path": "alpha.txt" }),
                    };
                    let c2 = ToolCall {
                        id: "wb-2".into(),
                        name: "write".into(),
                        arguments: json!({ "path": "alpha.txt", "content": "ALPHA_UPDATED\n" }),
                    };
                    let c3 = ToolCall {
                        id: "wb-3".into(),
                        name: "read".into(),
                        arguments: json!({ "path": "alpha.txt" }),
                    };
                    if let Some(tx) = &events {
                        // Emit c1 early mid-stream (speculative pre-exec), then c2 (write barrier), then c3!
                        let _ = tx.send(LlmStreamEvent::ToolCall(c1.clone()));
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        let _ = tx.send(LlmStreamEvent::ToolCall(c2.clone()));
                        let _ = tx.send(LlmStreamEvent::ToolCall(c3.clone()));
                    }
                    return Ok(CompletionResponse {
                        id: "fork-wb-calls".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: String::new(),
                        tool_calls: vec![c1, c2, c3],
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "fork-b-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "second-parallel-fork-ok".into(),
                    ..Default::default()
                });
            }

            let step = {
                let mut g = self.main_step.lock().unwrap();
                let cur = *g;
                *g += 1;
                cur
            };
            match step {
                0 => {
                    // Round 1 on main: emit 2 read-only `read` calls mid-stream -> speculative pre-exec!
                    let r1 = ToolCall {
                        id: "r1".into(),
                        name: "read".into(),
                        arguments: json!({ "path": "alpha.txt" }),
                    };
                    let r2 = ToolCall {
                        id: "r2".into(),
                        name: "read".into(),
                        arguments: json!({ "path": "beta.txt" }),
                    };
                    if let Some(tx) = &events {
                        let _ = tx.send(LlmStreamEvent::ToolCall(r1.clone()));
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        // Mutate alpha.txt AFTER r1 was speculatively spawned mid-stream:
                        // proving r1 truly executed speculatively BEFORE stream completion!
                        let _ = std::fs::write(
                            self.workspace.join("alpha.txt"),
                            "ALPHA_MUTATED_LATE\n",
                        );
                        let _ = tx.send(LlmStreamEvent::ToolCall(r2.clone()));
                    }
                    Ok(CompletionResponse {
                        id: "m1".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: String::new(),
                        tool_calls: vec![r1, r2],
                        ..Default::default()
                    })
                }
                1 => {
                    // Verify r1 saw ALPHA_ORIGINAL (proof of mid-stream speculative hit!) and reset alpha.txt.
                    let r1_msg = req
                        .messages
                        .iter()
                        .find(|m| m.tool_call_id.as_deref() == Some("r1"))
                        .expect("r1 tool result missing");
                    assert!(
                        r1_msg.content.contains("ALPHA_ORIGINAL"),
                        "expected r1 to hit mid-stream speculative pre-execution, got: {}",
                        r1_msg.content
                    );
                    std::fs::write(self.workspace.join("alpha.txt"), "ALPHA_ORIGINAL\n").unwrap();

                    // Round 2 on main: 2 synchronous `session_open` calls -> MUST execute concurrently!
                    Ok(CompletionResponse {
                        id: "m2".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: String::new(),
                        tool_calls: vec![
                            ToolCall {
                                id: "f-1".into(),
                                name: "session_open".into(),
                                arguments: json!({ "goal": "WRITE_BARRIER_CHECK" }),
                            },
                            ToolCall {
                                id: "f-2".into(),
                                name: "session_open".into(),
                                arguments: json!({ "goal": "PARALLEL_PEER" }),
                            },
                        ],
                        ..Default::default()
                    })
                }
                _ => {
                    // Verify tool results arrived in exact original call_id order [f-1, f-2].
                    let tail_tool_ids: Vec<&str> = req
                        .messages
                        .iter()
                        .rev()
                        .take(2)
                        .filter_map(|m| m.tool_call_id.as_deref())
                        .collect();
                    assert_eq!(tail_tool_ids, vec!["f-2", "f-1"]);
                    Ok(CompletionResponse {
                        id: "m3".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "all-parallel-and-speculative-checks-passed".into(),
                        ..Default::default()
                    })
                }
            }
        }
    }

    let runtime = Runtime::with_custom_client(
        Arc::new(ParallelToolMockLlm {
            fork_barrier,
            observed_tool_outputs: observed_tool_outputs.clone(),
            main_step,
            workspace: workspace.clone(),
        }),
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

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "验证预测只读预执行、写入屏障和并发工具调用".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "all-parallel-and-speculative-checks-passed");

    // Verify write barrier inside the fork + KV-cache append-only prefix preservation:
    // 1. wb-1 ran BEFORE wb-2 write (saw ALPHA_ORIGINAL), and wb-3 ran AFTER wb-2 write (saw ALPHA_UPDATED).
    // 2. In Round-2 LLM context, wb-1 stays verbatim (append-only for KV-cache prefix stability)
    //    and wb-3 shows ALPHA_UPDATED.
    let wb = observed_tool_outputs.lock().unwrap();
    assert_eq!(wb.len(), 3);
    assert_eq!(wb[0].0, "wb-1");
    assert!(
        wb[0].1.contains("ALPHA_ORIGINAL"),
        "wb-1 should preserve original read verbatim for KV-cache stability: {}",
        wb[0].1
    );
    assert_eq!(wb[1].0, "wb-2");
    assert_eq!(wb[2].0, "wb-3");
    assert!(
        wb[2].1.contains("ALPHA_UPDATED"),
        "wb-3 MUST see post-write content, got {}",
        wb[2].1
    );

    let hist = archive
        .list_session_history(HUB_AGENT_ID, None, 50, None)
        .unwrap();
    let wb1_raw = hist
        .iter()
        .find(|r| r.tool_call_id.as_deref() == Some("wb-1"))
        .expect("wb-1 archived in cold SQLite");
    assert!(
        wb1_raw.content.contains("ALPHA_ORIGINAL"),
        "wb-1 raw got {}",
        wb1_raw.content
    );
}

