#![allow(unused_imports)]
use super::*;

#[tokio::test]
async fn pluggable_memory_and_knowledge_providers_preserve_kv_prefix_and_route_tools() {
    use crate::runtime::extensions::{
        KnowledgeCapabilities, KnowledgeHit, KnowledgeProvider, KnowledgeSearchRequest,
        KnowledgeSectionContent, KnowledgeSectionRequest, MemoryScopeContext, PreTurnRecallRequest,
    };

    struct StubMindProvider;

    #[async_trait]
    impl KnowledgeProvider for StubMindProvider {
        fn id(&self) -> &str {
            "stub-kb"
        }
        fn capabilities(&self) -> KnowledgeCapabilities {
            KnowledgeCapabilities {
                supports_vector: true,
                supports_toc: true,
                supports_deep_research: true,
                supports_sync_dir: true,
                supports_memory_loop: true,
            }
        }
        async fn mounted_collections_summary(
            &self,
            _scope: &MemoryScopeContext,
        ) -> Result<String, String> {
            Ok("- `arch-docs` (架构规范): 3 docs".to_owned())
        }
        async fn pre_turn_hints(
            &self,
            _req: &PreTurnRecallRequest,
        ) -> Result<Vec<KnowledgeHit>, String> {
            Ok(vec![KnowledgeHit {
                doc_id: "doc_stub_1".to_owned(),
                collection_id: "arch-docs".to_owned(),
                collection_name: "架构规范".to_owned(),
                title: "部署规范".to_owned(),
                authority: "imported".to_owned(),
                section_id: "sec_1".to_owned(),
                heading_path: "部署规范 > 端口".to_owned(),
                line_start: 10,
                line_end: 20,
                l0_summary: "生产端口规范".to_owned(),
                snippet: "服务默认端口 8200".to_owned(),
                score: 0.88,
                memory_caveats: vec!["最新实测：8200 已启用".to_owned()],
            }])
        }
        async fn search(&self, _req: &KnowledgeSearchRequest) -> Result<Vec<KnowledgeHit>, String> {
            Ok(Vec::new())
        }
        async fn read_section(
            &self,
            req: &KnowledgeSectionRequest,
        ) -> Result<KnowledgeSectionContent, String> {
            Ok(KnowledgeSectionContent {
                doc_id: req.doc_id.clone(),
                title: "部署规范".to_owned(),
                authority: "imported".to_owned(),
                section_id: "sec_1".to_owned(),
                heading_path: "部署规范 > 端口".to_owned(),
                line_start: 10,
                line_end: 20,
                content: "服务默认端口 8200".to_owned(),
                toc: Vec::new(),
                memory_caveats: Vec::new(),
            })
        }
        async fn deep_research(&self, req: &KnowledgeSearchRequest) -> Result<String, String> {
            Ok(format!("kb-deep: {}", req.query))
        }
    }

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/test.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    // Locality principle: hot memory lives locally in `astmora-core`!
    memory
        .write_memory(
            &MemoryScope::Agent(HUB_AGENT_ID.to_owned()),
            crate::memory::MemoryKind::Rule,
            "始终使用中文回复",
            crate::memory::MemoryTier::Hot,
        )
        .unwrap();
    // Seed an archived Core memory that matches Turn 1 (`"端口"`), verifying pre-turn recall
    // serves local archived Core hits without hitting any remote MemoryProvider.
    memory
        .write_memory(
            &MemoryScope::User,
            crate::memory::MemoryKind::Fact,
            "历史归档端口结论：8200",
            crate::memory::MemoryTier::Archive,
        )
        .unwrap();
    let tasks = HubTaskStore::open_in_memory(paths).unwrap();
    let caps = dev_fixture_capabilities();

    struct RecordingLlm {
        responses: Mutex<VecDeque<CompletionResponse>>,
        recorded: Arc<Mutex<Vec<CompletionRequest>>>,
    }

    #[async_trait]
    impl LlmClient for RecordingLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            self.recorded.lock().unwrap().push(req.clone());
            let resp = self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| CompletionResponse {
                    id: "fallback".into(),
                    model: req.model.clone(),
                    provider_id: "mock".into(),
                    content: "done".into(),
                    ..Default::default()
                });
            if let Some(tx) = events {
                if !resp.content.is_empty() {
                    let _ = tx.send(LlmStreamEvent::ContentDelta(resp.content.clone()));
                }
            }
            Ok(resp)
        }
    }

    let recorded = Arc::new(Mutex::new(Vec::<CompletionRequest>::new()));
    let llm = Arc::new(RecordingLlm {
        responses: Mutex::new(VecDeque::from([
            CompletionResponse {
                id: "t1".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "第一轮回复".into(),
                ..Default::default()
            },
            CompletionResponse {
                id: "t2".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "第二轮回复".into(),
                ..Default::default()
            },
            CompletionResponse {
                id: "t3".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "卸载后回复".into(),
                ..Default::default()
            },
        ])),
        recorded: recorded.clone(),
    });

    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::new(Default::default()),
        "mock-model",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        workspace,
    );
    let provider = Arc::new(StubMindProvider);
    runtime.set_knowledge_provider(Some(provider));

    // Turn 1
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "端口是多少".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Turn 2 (different query)
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "帮我查一下部署规范".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Detach provider and run Turn 3
    runtime.set_knowledge_provider(None);
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "热卸载测试".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    tokio::time::sleep(Duration::from_millis(80)).await;

    let reqs = recorded.lock().unwrap();
    assert_eq!(reqs.len(), 3);
    // 1. KnowledgeProvider tools mounted on Turn 1 & 2, removed on Turn 3; `memory_deep_recall` NEVER mounted!
    assert!(reqs[0].tools.iter().any(|t| t.name == "kb_search"));
    assert!(reqs[0].tools.iter().any(|t| t.name == "kb_read_section"));
    assert!(reqs[0].tools.iter().any(|t| t.name == "kb_deep_research"));
    assert!(!reqs[0].tools.iter().any(|t| t.name == "memory_deep_recall"));
    assert!(!reqs[2].tools.iter().any(|t| t.name == "kb_search"));
    // 2. System prompt AND Turn 1 prefix (including `<memory-recall>` & `<kb-hints>`) remain 100% BYTE-IDENTICAL in Turn 2!
    assert_eq!(reqs[0].messages[0].content, reqs[1].messages[0].content);
    assert_eq!(
        reqs[1].messages[..reqs[0].messages.len()],
        reqs[0].messages[..],
        "Turn 1 tail notes (<memory-recall>/<kb-hints>) drifted on Turn 2 and would break KV cache!"
    );
    assert!(reqs[0].messages[0].content.contains("始终使用中文回复"));
    assert!(reqs[0].messages[0].content.contains("arch-docs"));
    assert!(!reqs[0].messages[0].content.contains("mem_stub_1"));
    // 3. Per-turn Core archived recall & KB hints were appended to Turn 1 user tail.
    let turn1_user = reqs[0].messages.last().unwrap().content.as_str();
    assert!(turn1_user.contains("<memory-recall>"));
    assert!(turn1_user.contains("历史归档端口结论：8200"));
    assert!(!turn1_user.contains("最新实测结论：端口 8200"));
    assert!(turn1_user.contains("<kb-hints>"));
    assert!(turn1_user.contains("doc_stub_1"));
    assert!(turn1_user.contains("memory caveat"));
}

#[tokio::test]
async fn api_turn_records_kernel_metrics_including_doom_loop_and_tokens() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/test.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut coder = crate::domain::AgentConfig::default_hub();
    coder.id = "coder".into();
    coder.name = "Coder".into();
    coder.is_hub = false;
    coder.category = "engineering".into();
    coder.plugins = vec!["coding".into()];
    agents.create(coder).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main("coder").await.unwrap();
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    let tasks = HubTaskStore::open_in_memory(paths).unwrap();
    let caps = dev_fixture_capabilities();

    // First turn: 1 ok round with cached_tokens; Second turn: repeated failing edit triggers doom_loop.
    let repeated_edit = ToolCall {
        id: "call_edit".into(),
        name: "edit".into(),
        arguments: json!({
            "path": "missing.rs",
            "old_text": "foo",
            "new_text": "bar",
        }),
    };
    let mut responses = vec![CompletionResponse {
        id: "ok1".into(),
        model: "minimax-m3.1-flash".into(),
        provider_id: "mock".into(),
        content: "all good".into(),
        usage: Some(crate::llm::TokenUsage {
            prompt_tokens: 5000,
            completion_tokens: 100,
            total_tokens: 5100,
            cached_tokens: Some(4500),
            reasoning_tokens: None,
        }),
        ..Default::default()
    }];
    for i in 0..8 {
        responses.push(CompletionResponse {
            id: format!("loop_{i}"),
            model: "minimax-m3.1-flash".into(),
            provider_id: "mock".into(),
            tool_calls: vec![ToolCall {
                id: format!("c_{i}"),
                name: repeated_edit.name.clone(),
                arguments: repeated_edit.arguments.clone(),
            }],
            usage: Some(crate::llm::TokenUsage {
                prompt_tokens: 1000,
                completion_tokens: 50,
                total_tokens: 1050,
                cached_tokens: Some(500),
                reasoning_tokens: None,
            }),
            ..Default::default()
        });
    }
    let llm = Arc::new(ScriptedLlm::new(responses));
    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::new(Default::default()),
        "minimax-m3.1-flash",
        agents,
        sessions,
        archive.clone(),
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    runtime
        .run_turn(
            TurnRequest {
                agent_id: "coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "hello".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let out2 = runtime
        .run_turn(
            TurnRequest {
                agent_id: "coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "edit missing file".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(out2
        .content
        .contains("Stopped turn after repeated tool loop"));

    let rows = archive.recent_kernel_metrics(10).unwrap();
    assert_eq!(rows.len(), 2);
    // Newest first (turn 2 = doom_loop, turn 1 = ok)
    assert_eq!(rows[0].outcome, "doom_loop");
    assert!(rows[0].doom_loop_hits >= 2);
    assert!(rows[0].edit_mismatches >= 3);
    assert!(rows[0].tool_errors >= 3);
    assert_eq!(rows[0].engine, "api");

    assert_eq!(rows[1].outcome, "ok");
    assert_eq!(rows[1].prompt_tokens, 5000);
    assert_eq!(rows[1].cached_tokens, 4500);
    assert!((rows[1].cache_hit_ratio - 0.90).abs() < 1e-6);
}

#[tokio::test]
async fn acp_turn_wires_mind_recall_core_memory_ingest_episode_and_kernel_metrics() {
    use crate::runtime::extensions::{
        KnowledgeCapabilities, KnowledgeHit, KnowledgeProvider, KnowledgeSearchRequest,
        KnowledgeSectionContent, KnowledgeSectionRequest, MemoryScopeContext, PreTurnRecallRequest,
    };

    struct StubMind;

    #[async_trait]
    impl KnowledgeProvider for StubMind {
        fn id(&self) -> &str {
            "stub-kb-acp"
        }
        fn capabilities(&self) -> KnowledgeCapabilities {
            KnowledgeCapabilities::default()
        }
        async fn mounted_collections_summary(
            &self,
            _scope: &MemoryScopeContext,
        ) -> Result<String, String> {
            Ok("- `docs` (Docs): 2 docs".to_owned())
        }
        async fn pre_turn_hints(
            &self,
            _req: &PreTurnRecallRequest,
        ) -> Result<Vec<KnowledgeHit>, String> {
            Ok(vec![KnowledgeHit {
                doc_id: "doc_acp_1".into(),
                collection_id: "docs".into(),
                collection_name: "Docs".into(),
                title: "KB Hint".into(),
                authority: "imported".into(),
                section_id: "s1".into(),
                heading_path: "Sec".into(),
                line_start: 1,
                line_end: 5,
                l0_summary: "ACP 知识提示".into(),
                snippet: "KB 8200".into(),
                score: 0.9,
                memory_caveats: vec![],
            }])
        }
        async fn search(&self, _req: &KnowledgeSearchRequest) -> Result<Vec<KnowledgeHit>, String> {
            Ok(vec![])
        }
        async fn read_section(
            &self,
            _req: &KnowledgeSectionRequest,
        ) -> Result<KnowledgeSectionContent, String> {
            Err("unused".into())
        }
        async fn deep_research(&self, _req: &KnowledgeSearchRequest) -> Result<String, String> {
            Ok(String::new())
        }
    }

    struct CaptureAcp(Arc<Mutex<Vec<crate::llm::AcpTurnRequest>>>);

    #[async_trait]
    impl RemoteAcpExecutor for CaptureAcp {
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
            _device_id: &str,
            request: crate::llm::AcpTurnRequest,
            events: Option<tokio::sync::mpsc::UnboundedSender<crate::llm::AcpEvent>>,
            _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
        ) -> Result<crate::llm::AcpTurnOutcome, crate::llm::AcpError> {
            self.0.lock().unwrap().push(request);
            if let Some(tx) = events {
                let _ = tx.send(crate::llm::AcpEvent::ToolFinished {
                    call_id: "tc1".into(),
                    name: "edit".into(),
                    detail: String::new(),
                    output: "target snippet not found".into(),
                    ok: false,
                });
            }
            Ok(crate::llm::AcpTurnOutcome {
                session_id: "acp-sid-1".into(),
                content: "ACP 执行完成".into(),
                thinking: String::new(),
                stop_reason: "end_turn".into(),
                reused_session: false,
                usage: Some(crate::llm::AcpUsage {
                    used_tokens: Some(4200),
                    context_size: Some(200_000),
                }),
                current_mode: None,
                current_model: Some("claude-sonnet-4".into()),
            })
        }
        async fn close_window(&self, _device_id: &str, _agent_id: &str, _window_id: &str) {}
    }

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::new(tmp.path().join("data"), tmp.path().join("data/test.db"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut acp_agent_cfg = crate::domain::AgentConfig::default_hub();
    acp_agent_cfg.id = "acp-lead".into();
    acp_agent_cfg.name = "ACP Lead".into();
    acp_agent_cfg.is_hub = false;
    acp_agent_cfg.engine = SessionEngine::Acp {
        agent_id: "claude".into(),
    };
    acp_agent_cfg.device_id = Some("dev-local-mock".into());
    agents.create(acp_agent_cfg).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main("acp-lead").await.unwrap();
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    memory
        .write_memory(
            &MemoryScope::Agent("acp-lead".to_owned()),
            crate::memory::MemoryKind::Rule,
            "ACP 必须接入本地 Core 热记忆。",
            crate::memory::MemoryTier::Hot,
        )
        .unwrap();
    memory
        .write_memory(
            &MemoryScope::User,
            crate::memory::MemoryKind::Fact,
            "CORE_ACP_ARCHIVE_MARKER: 本地记忆注入",
            crate::memory::MemoryTier::Archive,
        )
        .unwrap();
    let tasks = HubTaskStore::open_in_memory(paths).unwrap();
    let caps = dev_fixture_capabilities();
    let runtime = Runtime::with_custom_client(
        Arc::new(ScriptedLlm::new(vec![])),
        AcpRuntime::new(Default::default()),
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

    let captured_reqs = Arc::new(Mutex::new(Vec::new()));
    runtime.set_remote_acp_executor(Some(Arc::new(CaptureAcp(captured_reqs.clone()))));
    let mind = Arc::new(StubMind);
    runtime.set_knowledge_provider(Some(mind));

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: "acp-lead".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "检查 ACP 记忆注入".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "ACP 执行完成");
    tokio::time::sleep(Duration::from_millis(80)).await;

    let reqs = captured_reqs.lock().unwrap();
    assert_eq!(reqs.len(), 1);
    let boot = reqs[0].bootstrap_prompt.as_deref().unwrap();
    assert!(
        boot.contains("ACP 必须接入本地 Core 热记忆"),
        "missing local core hot memory: {boot}"
    );
    assert!(
        boot.contains("Mounted Knowledge Bases"),
        "missing mounted KB section: {boot}"
    );
    assert!(!boot.contains("Persistent Core Memory"));
    assert!(boot.contains("<memory-recall>"));
    assert!(boot.contains("CORE_ACP_ARCHIVE_MARKER"));
    assert!(!boot.contains("ACP 记忆命中内容：8200"));
    assert!(boot.contains("<kb-hints>"));
    assert!(reqs[0].prompt.contains("<memory-recall>"));
    assert!(reqs[0].prompt.contains("<kb-hints>"));

    let metrics = archive.recent_kernel_metrics(5).unwrap();
    assert_eq!(metrics.len(), 1);
    assert_eq!(metrics[0].engine, "acp:claude");
    assert_eq!(metrics[0].model, "claude-sonnet-4");
    assert_eq!(metrics[0].prompt_tokens, 4200);
    assert_eq!(metrics[0].tool_calls, 1);
    assert_eq!(metrics[0].tool_errors, 1);
    assert_eq!(metrics[0].edit_mismatches, 1);
    assert_eq!(metrics[0].mind_hits, 2);
    assert_eq!(metrics[0].outcome, "ok");
}

#[tokio::test]
async fn lean_task_window_skips_attention_friction_and_activate_tools_unlocks_next_round() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut coder = crate::domain::AgentConfig::default_hub();
    coder.id = "coder".into();
    coder.name = "Coder".into();
    coder.is_hub = false;
    coder.category = "engineering".into();
    agents.save(&coder).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(&coder.id).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    struct CaptureToolsLlm {
        step: std::sync::atomic::AtomicUsize,
        round_tools: Mutex<Vec<Vec<String>>>,
        saw_attention_error: Mutex<bool>,
    }

    #[async_trait]
    impl LlmClient for CaptureToolsLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let names: Vec<String> = req.tools.iter().map(|t| t.name.clone()).collect();
            self.round_tools.lock().unwrap().push(names);
            for m in &req.messages {
                if m.content.contains("[Attention Gate]") {
                    *self.saw_attention_error.lock().unwrap() = true;
                }
            }
            let s = self.step.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match s {
                0 => Ok(CompletionResponse {
                    id: "lean-0".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "tc-write".into(),
                            name: "write".into(),
                            arguments: json!({ "path": "hello.txt", "content": "hi\n" }),
                        },
                        ToolCall {
                            id: "tc-act".into(),
                            name: "activate_tools".into(),
                            arguments: json!({ "groups": ["web"] }),
                        },
                    ],
                    ..Default::default()
                }),
                _ => Ok(CompletionResponse {
                    id: "lean-1".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "done cleanly".into(),
                    ..Default::default()
                }),
            }
        }
    }

    let llm = Arc::new(CaptureToolsLlm {
        step: std::sync::atomic::AtomicUsize::new(0),
        round_tools: Mutex::new(Vec::new()),
        saw_attention_error: Mutex::new(false),
    });
    let runtime = Runtime::with_custom_client(
        llm.clone(),
        AcpRuntime::new(Default::default()),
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

    let chat_sess = runtime
        .create_chat_session(&coder.id, Some("write hello file"))
        .await
        .unwrap();

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: coder.id.clone(),
                session_id: chat_sess.id.clone(),
                message: "write hello.txt".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    assert_eq!(out.content, "done cleanly");
    assert_eq!(
        std::fs::read_to_string(workspace.join("hello.txt")).unwrap(),
        "hi\n"
    );
    assert!(
        !*llm.saw_attention_error.lock().unwrap(),
        "lean window must NOT trigger [Attention Gate]"
    );

    let rounds = llm.round_tools.lock().unwrap();
    assert_eq!(rounds.len(), 2);
    assert!(!rounds[0].iter().any(|t| t == "web_search"));
    assert!(rounds[0].iter().any(|t| t == "activate_tools"));
    assert!(
        rounds[1].iter().any(|t| t == "web_search"),
        "round 2 must unlock web_search: {:?}",
        rounds[1]
    );
    assert!(rounds[1].iter().any(|t| t == "web_fetch"));

    let att = runtime
        .board
        .get_attention(&coder.id, &chat_sess.id)
        .unwrap();
    assert!(
        att.is_idle(),
        "auto-focus must auto-clear cleanly at end of turn: {att:?}"
    );
}

#[tokio::test]
async fn lean_window_omits_board_state_credentials_schema_and_batches_contiguous_edit_lsp() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut coder = crate::domain::AgentConfig::default_hub();
    coder.id = "coder".into();
    coder.name = "Coder".into();
    coder.is_hub = false;
    coder.category = "engineering".into();
    agents.save(&coder).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(&coder.id).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    struct InspectBatchLlm {
        step: std::sync::atomic::AtomicUsize,
        saw_board_state: Mutex<bool>,
        bash_has_credentials_prop: Mutex<Option<bool>>,
        tool_results: Mutex<Vec<(String, String)>>,
    }

    #[async_trait]
    impl LlmClient for InspectBatchLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            for m in &req.messages {
                if m.content.contains("<board-state>") {
                    *self.saw_board_state.lock().unwrap() = true;
                }
                if m.role == crate::llm::MessageRole::Tool {
                    self.tool_results.lock().unwrap().push((
                        m.tool_call_id.clone().unwrap_or_default(),
                        m.content.clone(),
                    ));
                }
            }
            if let Some(bash_def) = req.tools.iter().find(|t| t.name == "bash") {
                let has_cred = bash_def
                    .parameters
                    .pointer("/properties/credentials")
                    .is_some();
                *self.bash_has_credentials_prop.lock().unwrap() = Some(has_cred);
            }
            let s = self.step.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match s {
                0 => Ok(CompletionResponse {
                    id: "batch-0".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "w1".into(),
                            name: "write".into(),
                            arguments: json!({ "path": "a.json", "content": "{bad_a\n" }),
                        },
                        ToolCall {
                            id: "w2".into(),
                            name: "write".into(),
                            arguments: json!({ "path": "b.json", "content": "{bad_b\n" }),
                        },
                    ],
                    ..Default::default()
                }),
                _ => Ok(CompletionResponse {
                    id: "batch-1".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "finished".into(),
                    ..Default::default()
                }),
            }
        }
    }

    let llm = Arc::new(InspectBatchLlm {
        step: std::sync::atomic::AtomicUsize::new(0),
        saw_board_state: Mutex::new(false),
        bash_has_credentials_prop: Mutex::new(None),
        tool_results: Mutex::new(Vec::new()),
    });
    let runtime = Runtime::with_custom_client(
        llm.clone(),
        AcpRuntime::new(Default::default()),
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
    // Attach a non-empty DAG on the board; lean chat-* windows must still omit `<board-state>`.
    runtime
        .board
        .create_dag(crate::domain::CreateDagRequest {
            id: None,
            title: "Unrelated Main DAG".into(),
            detail: None,
            owner_agent_id: coder.id.clone(),
            session_id: crate::domain::MAIN_SESSION_ID.into(),
            nodes: vec![crate::domain::CreateDagNodeSpec {
                id: Some("n1".into()),
                title: "Main node".into(),
                detail: None,
                depends_on: vec![],
            }],
        })
        .unwrap();

    let chat_sess = runtime
        .create_chat_session(&coder.id, Some("batch lsp check"))
        .await
        .unwrap();

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: coder.id.clone(),
                session_id: chat_sess.id.clone(),
                message: "write two json files".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "finished");
    assert!(
        !*llm.saw_board_state.lock().unwrap(),
        "lean chat-* window must skip <board-state> unless orchestration is activated"
    );
    assert_eq!(
        *llm.bash_has_credentials_prop.lock().unwrap(),
        Some(false),
        "bash tool schema must omit credentials property when vault is empty"
    );

    let results = llm.tool_results.lock().unwrap();
    let w1_out = &results.iter().find(|(id, _)| id == "w1").unwrap().1;
    let w2_out = &results.iter().find(|(id, _)| id == "w2").unwrap().1;
    let w1_json: Value = serde_json::from_str(w1_out).unwrap();
    let w2_json: Value = serde_json::from_str(w2_out).unwrap();
    assert!(
        w1_json.get("diagnostics").is_none(),
        "intermediate edit w1 must defer LSP: {w1_out}"
    );
    let sum2 = w2_json["diagnostics_summary"].as_str().unwrap_or("");
    assert!(
        sum2.contains("a.json") && sum2.contains("b.json"),
        "final edit w2 must receive batched diagnostics for both a.json and b.json: {w2_out}"
    );

    assert!(workspace.join("a.json").exists());
    assert!(workspace.join("b.json").exists());
    let rewind = runtime
        .rewind_to_checkpoint(&coder.id, &chat_sess.id, None, true)
        .await
        .unwrap();
    assert_eq!(rewind.deleted_files.len(), 2);
    assert!(!workspace.join("a.json").exists());
    assert!(!workspace.join("b.json").exists());
}

