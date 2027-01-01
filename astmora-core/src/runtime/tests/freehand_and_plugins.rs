#![allow(unused_imports)]
use super::*;

#[tokio::test]
async fn memory_write_returns_similar_existing_hints_and_hybrid_pre_turn_recall_works_with_mock_embedder(
) {
    use crate::{domain::AgentConfig, llm::AcpCatalog};
    use axum::{routing::post, Json, Router};

    async fn mock_embeddings(Json(body): Json<Value>) -> Json<Value> {
        let embed_one = |s: &str| -> Vec<f32> {
            let low = s.to_ascii_lowercase();
            if low.contains("pg_bouncer") || low.contains("concurrency") {
                vec![0.0, 1.0, 0.0]
            } else if low.contains("redis") || low.contains("caching") {
                vec![0.0, 0.0, 1.0]
            } else {
                vec![1.0, 0.0, 0.0]
            }
        };
        if let Some(arr) = body["input"].as_array() {
            let items: Vec<Value> = arr
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    json!({
                        "index": i,
                        "embedding": embed_one(v.as_str().unwrap_or("")),
                    })
                })
                .collect();
            Json(json!({ "data": items }))
        } else {
            Json(json!({
                "data": [{
                    "index": 0,
                    "embedding": embed_one(body["input"].as_str().unwrap_or("")),
                }]
            }))
        }
    }

    let app = Router::new().route("/v1/embeddings", post(mock_embeddings));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(dir.path());
    let caps = CapabilityRegistry::new(dir.path().join("caps"));
    let agents = AgentStore::new(paths.clone());
    agents
        .create(AgentConfig {
            id: HUB_AGENT_ID.into(),
            name: "Hub".into(),
            nickname: None,
            description: "hub".into(),
            is_hub: true,
            model: Some("mock".into()),
            reasoning_effort: None,
            engine: SessionEngine::Api,
            device_id: None,
            workspace: Some(workspace.display().to_string()),
            category: "meta".into(),
            blueprint_id: None,
            blueprint_version: None,
            permission_mode: None,
            persona: String::new(),
            workflow: String::new(),
            system_prompt: Some("You are helpful.".into()),
            extra_skills: Vec::new(),
            plugins: Vec::new(),
            owned_projects: Vec::new(),
            collab_peers: Vec::new(),
            trigger: TriggerMode::EventOnly,
            archived: false,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::open_in_memory().unwrap();
    let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
    let tasks = HubTaskStore::open_in_memory(paths.clone()).unwrap();

    // Seed two archive memories with ZERO lexical overlap with later query.
    let sem_target = memory
        .write_memory(
            &MemoryScope::User,
            crate::memory::MemoryKind::Fact,
            "pg_bouncer pool ceiling sits at forty connections",
            crate::memory::MemoryTier::Archive,
        )
        .unwrap();
    memory
        .write_memory(
            &MemoryScope::User,
            crate::memory::MemoryKind::Fact,
            "frontend webpack chunks split vendor modules",
            crate::memory::MemoryTier::Archive,
        )
        .unwrap();

    struct HybridCaptureLlm {
        responses: Mutex<VecDeque<CompletionResponse>>,
        requests: Mutex<Vec<CompletionRequest>>,
    }

    #[async_trait]
    impl LlmClient for HybridCaptureLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            self.requests.lock().unwrap().push(req);
            Ok(self
                .responses
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_default())
        }
    }

    let llm = Arc::new(HybridCaptureLlm {
        responses: Mutex::new(
            vec![
                // Turn 1: reply directly after seeing semantic pre-turn recall
                CompletionResponse {
                    id: "t1".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: "Checked.".into(),
                    ..Default::default()
                },
                // Turn 2: call memory_write twice (overlapping semantic + lexical entry)
                CompletionResponse {
                    id: "t2-write1".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "tc-mw-1".into(),
                        name: "memory_write".into(),
                        arguments: json!({
                            "scope": "user",
                            "kind": "fact",
                            "tier": "hot",
                            "content": "redis cluster handles session caching on 6379"
                        }),
                    }],
                    ..Default::default()
                },
                CompletionResponse {
                    id: "t2-write2".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "tc-mw-2".into(),
                        name: "memory_write".into(),
                        arguments: json!({
                            "scope": "user",
                            "kind": "fact",
                            "tier": "hot",
                            "content": "primary response caching cluster moved to sentinel"
                        }),
                    }],
                    ..Default::default()
                },
                CompletionResponse {
                    id: "t2-done".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: "Stored.".into(),
                    ..Default::default()
                },
            ]
            .into(),
        ),
        requests: Mutex::new(Vec::new()),
    });

    let runtime = Runtime::with_custom_client(
        llm.clone(),
        AcpRuntime::new(AcpCatalog::default()),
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
    runtime.set_memory_embedder(crate::memory::MemoryEmbedder::new(
        format!("http://{addr}/v1"),
        "bge-m3",
        None,
    ));

    let embedded_count = runtime.backfill_memory_embeddings(16).await;
    assert_eq!(embedded_count, 2);

    // Turn 1: Query shares zero lexical words with `sem_target`, but shares semantic vector!
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "how should concurrency limits work".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // Activate memory tools for Turn 2 and test similar_existing conflict detection.
    runtime
        .sessions()
        .activate_tool_groups(HUB_AGENT_ID, MAIN_SESSION_ID, &["memory".into()])
        .await
        .unwrap();
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "record redis caching policy".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let captured = llm.requests.lock().unwrap();
    let t1_user_text = captured[0]
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        t1_user_text.contains("<memory-recall>") && t1_user_text.contains(&sem_target.content),
        "expected semantic pre-turn recall of '{}', got:\n{}",
        sem_target.content,
        t1_user_text
    );
    assert!(
        !t1_user_text.contains("webpack"),
        "unrelated archive entry should not match semantic recall: {t1_user_text}"
    );

    let last_req = captured.last().unwrap();
    let mw2_tool_result = last_req
        .messages
        .iter()
        .rev()
        .find(|m| m.role == MessageRole::Tool && m.tool_call_id.as_deref() == Some("tc-mw-2"))
        .expect("second memory_write tool output");
    assert!(
        mw2_tool_result.content.contains("similar_existing")
            && mw2_tool_result.content.contains("6379"),
        "expected similar_existing semantic hint on second write, got: {}",
        mw2_tool_result.content
    );
}

#[tokio::test]
async fn session_memory_distiller_extracts_preferences_rejects_noise_and_persists_restart_safe_watermark(
) {
    use crate::{domain::AgentConfig, llm::AcpCatalog};

    struct DistillMockLlm {
        distill_calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl LlmClient for DistillMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            if req.window_id.as_deref() == Some("distill:main") {
                self.distill_calls
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let payload = json!({
                    "operations": [
                        {
                            "action": "add",
                            "scope": "user",
                            "kind": "rule",
                            "tier": "hot",
                            "pinned": true,
                            "confidence": 0.95,
                            "content": "Rust 回复请用简洁中文，前端包管理器统一用 pnpm"
                        },
                        {
                            "action": "add",
                            "scope": "agent:coder",
                            "kind": "fact",
                            "tier": "hot",
                            "confidence": 0.95,
                            "content": "test result: ok. 42 passed; 0 failed"
                        },
                        {
                            "action": "add",
                            "scope": "agent:other-secret",
                            "kind": "fact",
                            "tier": "hot",
                            "confidence": 0.95,
                            "content": "cross agent memory write must be blocked"
                        },
                        {
                            "action": "add",
                            "scope": "user",
                            "kind": "fact",
                            "tier": "hot",
                            "confidence": 0.95,
                            "content": "tiny"
                        }
                    ]
                });
                return Ok(CompletionResponse {
                    id: "distill-1".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: payload.to_string(),
                    ..Default::default()
                });
            }
            Ok(CompletionResponse {
                id: "chat".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "明白，已按偏好执行。".into(),
                ..Default::default()
            })
        }
    }

    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(dir.path());
    let shared_db = crate::domain::open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents
        .create(AgentConfig {
            id: "coder".into(),
            name: "Coder".into(),
            nickname: None,
            description: "rust coder".into(),
            is_hub: false,
            model: Some("mock".into()),
            reasoning_effort: None,
            engine: SessionEngine::Api,
            device_id: None,
            workspace: Some(workspace.display().to_string()),
            category: "engineering".into(),
            blueprint_id: None,
            blueprint_version: None,
            permission_mode: None,
            persona: String::new(),
            workflow: String::new(),
            system_prompt: Some("You code cleanly.".into()),
            extra_skills: Vec::new(),
            plugins: Vec::new(),
            owned_projects: Vec::new(),
            collab_peers: Vec::new(),
            trigger: TriggerMode::EventOnly,
            archived: false,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .unwrap();

    let build_runtime = |llm: Arc<DistillMockLlm>| {
        let caps = CapabilityRegistry::new(dir.path().join("caps"));
        let agents_s = AgentStore::new(paths.clone());
        let sessions_s = SessionStore::new(paths.clone());
        let archive_s = ArchiveStore::from_shared(shared_db.clone()).unwrap();
        let memory_s = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
        let tasks_s = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
        Runtime::with_custom_client(
            llm,
            AcpRuntime::new(AcpCatalog::default()),
            "mock",
            agents_s,
            sessions_s,
            archive_s,
            memory_s,
            tasks_s,
            caps,
            CompactPolicy::default(),
            &workspace,
        )
    };

    let llm = Arc::new(DistillMockLlm {
        distill_calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let runtime = build_runtime(llm.clone());
    runtime
        .sessions()
        .load_or_create_main("coder")
        .await
        .unwrap();

    runtime
        .run_turn(
            TurnRequest {
                agent_id: "coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "请记住：我的 Rust 回复用简洁中文，前端包管理用 pnpm".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    runtime
        .run_turn(
            TurnRequest {
                agent_id: "coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "好的，顺便跑下测试看看".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let mut cfg = crate::runtime::MemoryDistillConfig::default();
    cfg.idle_after_secs = 0;
    cfg.cooldown_secs = 0;
    runtime.set_memory_distill_config(cfg);

    let rep1 = runtime
        .distill_session_memory("coder", MAIN_SESSION_ID, true)
        .await
        .unwrap();
    assert!(rep1.executed);
    assert_eq!(rep1.added, 1);
    assert_eq!(rep1.rejected_noise, 3);
    assert_eq!(
        llm.distill_calls.load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    let saved = runtime
        .memory()
        .recall("pnpm", Some(&["user".to_owned()]), 5)
        .unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].origin, "distiller");
    assert!(saved[0].pinned);
    assert!(runtime
        .memory()
        .recall("test result", None, 5)
        .unwrap()
        .is_empty());
    assert!(runtime
        .memory()
        .recall("other-secret", None, 5)
        .unwrap()
        .is_empty());

    // Simulate process restart with a fresh `Runtime` over the exact same SQLite DB:
    // watermark persists, so calling distill again must NOT spend an LLM call!
    let restarted = build_runtime(llm.clone());
    let rep2 = restarted
        .distill_session_memory("coder", MAIN_SESSION_ID, true)
        .await
        .unwrap();
    assert!(!rep2.executed);
    assert_eq!(
        rep2.skip_reason,
        Some(crate::runtime::DistillSkipReason::NoNewHistory)
    );
    assert_eq!(
        llm.distill_calls.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
}

#[tokio::test]
async fn distill_session_memory_requests_expanded_output_budget_and_low_effort() {
    use crate::domain::AgentConfig;

    struct CaptureDistillLlm {
        distill_requests: Mutex<Vec<CompletionRequest>>,
    }

    #[async_trait]
    impl LlmClient for CaptureDistillLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            if req.window_id.as_deref() == Some("distill:main") {
                self.distill_requests.lock().unwrap().push(req);
                return Ok(CompletionResponse {
                    id: "distill-cap".into(),
                    model: "glm-5.3".into(),
                    provider_id: "mock".into(),
                    content: r#"{"operations": []}"#.into(),
                    ..Default::default()
                });
            }
            Ok(CompletionResponse {
                id: "chat".into(),
                model: "glm-5.3".into(),
                provider_id: "mock".into(),
                content: "收到。".into(),
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let llm = Arc::new(CaptureDistillLlm {
        distill_requests: Mutex::new(Vec::new()),
    });
    let (runtime, workspace) =
        build_custom_runtime_for_test(&tmp, llm.clone(), CompactPolicy::default());
    runtime
        .agents()
        .create(AgentConfig {
            id: "coder".into(),
            name: "Coder".into(),
            nickname: None,
            description: "rust coder".into(),
            is_hub: false,
            model: Some("glm-5.3".into()),
            reasoning_effort: None,
            engine: SessionEngine::Api,
            device_id: None,
            workspace: Some(workspace.display().to_string()),
            category: "engineering".into(),
            blueprint_id: None,
            blueprint_version: None,
            permission_mode: None,
            persona: String::new(),
            workflow: String::new(),
            system_prompt: Some("You code cleanly.".into()),
            extra_skills: Vec::new(),
            plugins: Vec::new(),
            owned_projects: Vec::new(),
            collab_peers: Vec::new(),
            trigger: TriggerMode::EventOnly,
            archived: false,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .unwrap();
    runtime
        .sessions()
        .load_or_create_main("coder")
        .await
        .unwrap();

    for msg in ["请记住：前端统一用 pnpm", "好的，跑一下检查"] {
        runtime
            .run_turn(
                TurnRequest {
                    agent_id: "coder".into(),
                    session_id: MAIN_SESSION_ID.into(),
                    message: msg.into(),
                    images: vec![],
                    model_override: None,
                },
                None,
            )
            .await
            .unwrap();
    }

    let mut cfg = crate::runtime::MemoryDistillConfig::default();
    cfg.idle_after_secs = 0;
    cfg.cooldown_secs = 0;
    runtime.set_memory_distill_config(cfg);

    let rep = runtime
        .distill_session_memory("coder", MAIN_SESSION_ID, true)
        .await
        .unwrap();
    assert!(rep.executed);

    let captured = llm.distill_requests.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].max_output_tokens, Some(16_384));
    assert_eq!(captured[0].reasoning_effort.as_deref(), Some("low"));
}

#[tokio::test]
async fn endurance_maintenance_sweeps_closed_session_maps_and_prunes_telemetry_without_touching_chat_history(
) {
    use crate::{domain::AgentConfig, llm::AcpCatalog};

    let dir = tempdir().unwrap();
    let workspace = dir.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(dir.path());
    let caps = CapabilityRegistry::new(dir.path().join("caps"));
    let agents = AgentStore::new(paths.clone());
    agents
        .create(AgentConfig {
            id: HUB_AGENT_ID.into(),
            name: "Hub".into(),
            nickname: None,
            description: "hub".into(),
            is_hub: true,
            model: Some("mock".into()),
            reasoning_effort: None,
            engine: SessionEngine::Api,
            device_id: None,
            workspace: Some(workspace.display().to_string()),
            category: "meta".into(),
            blueprint_id: None,
            blueprint_version: None,
            permission_mode: None,
            persona: String::new(),
            workflow: String::new(),
            system_prompt: None,
            extra_skills: Vec::new(),
            plugins: Vec::new(),
            owned_projects: Vec::new(),
            collab_peers: Vec::new(),
            trigger: TriggerMode::EventOnly,
            archived: false,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
        .unwrap();

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();

    // Seed durable history & memory that maintenance must NEVER delete.
    for i in 0..5 {
        archive
            .append(&NewHistoryEntry {
                agent_id: HUB_AGENT_ID,
                session_id: MAIN_SESSION_ID,
                session_kind: SessionKind::Main,
                role: MessageRole::User,
                content: &format!("durable chat entry {i}"),
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: Utc::now(),
            })
            .unwrap();
    }
    let durable_mem = memory
        .write_memory(
            &MemoryScope::User,
            crate::memory::MemoryKind::Fact,
            "durable release invariant must survive telemetry pruning",
            crate::memory::MemoryTier::Archive,
        )
        .unwrap();

    // Seed 10 excess run_events so telemetry retention cap=3 prunes 7 rows.
    for i in 0..10 {
        archive
            .record_event(
                HUB_AGENT_ID,
                MAIN_SESSION_ID,
                "heartbeat_trace",
                &json!({ "idx": i }),
            )
            .unwrap();
    }

    let llm = Arc::new(ScriptedLlm::new(vec![]));
    let runtime = Runtime::with_custom_client(
        llm,
        AcpRuntime::new(AcpCatalog::default()),
        "mock",
        agents,
        sessions,
        archive.clone(),
        memory.clone(),
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    // Populate ghost/closed session entries in in-memory Runtime maps & verify sweep cleans them!
    runtime.steer("ghost-agent", "ghost-sid", "stale steer", vec![]);
    runtime.store_prefix_anchor(
        "ghost-agent",
        "ghost-sid",
        Some(crate::runtime::context::EmergencyPrefixAnchor {
            session_watermark_seq: 1,
            prune_upto_seq: 1,
            drop_before_seq: None,
            preserve_first_user_seq: None,
            preserve_recent_reads: true,
        }),
    );

    let report = runtime.run_endurance_maintenance().await.unwrap();
    assert!(report.sweep.steering_queues_removed >= 1);
    assert!(report.sweep.prefix_anchors_removed >= 1);
    assert!(report.memory.wal_checkpointed);

    // Explicitly verify count-capped telemetry pruning leaves durable chat_history & memory intact!
    let prune = archive
        .prune_telemetry(&crate::domain::TelemetryRetentionPolicy {
            max_run_events: 3,
            max_llm_call_logs: 3,
            max_kernel_metrics: 3,
            max_trace_spans: 3,
            retention_days: 30,
            kernel_metrics_retention_days: 90,
        })
        .unwrap();
    assert_eq!(prune.run_events_deleted, 7);
    assert!(prune.wal_checkpointed);

    let surviving_history = archive
        .list_session_history(HUB_AGENT_ID, Some(MAIN_SESSION_ID), 20, None)
        .unwrap();
    assert_eq!(surviving_history.len(), 5);
    assert!(memory.get_record(&durable_mem.id).unwrap().is_some());
}

#[tokio::test]
async fn acp_session_turn_persists_tool_calls_and_outputs_in_archive_and_hot_session() {
    struct ToolRecordingRemoteAcp;
    #[async_trait]
    impl RemoteAcpExecutor for ToolRecordingRemoteAcp {
        fn list_agents(&self, _device_id: &str) -> Vec<crate::llm::AcpAgentInfo> {
            Vec::new()
        }

        async fn probe_agent(
            &self,
            _device_id: &str,
            _acp_agent: &str,
        ) -> Option<crate::llm::AcpAgentInfo> {
            None
        }

        async fn run_turn(
            &self,
            _device_id: &str,
            _request: crate::llm::AcpTurnRequest,
            events: Option<mpsc::UnboundedSender<crate::llm::AcpEvent>>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<crate::llm::AcpTurnOutcome, crate::llm::AcpError> {
            if let Some(tx) = events {
                let _ = tx.send(crate::llm::AcpEvent::ThinkingDelta(
                    "Checking remote system info".into(),
                ));
                let _ = tx.send(crate::llm::AcpEvent::ToolStarted {
                    call_id: "call_bash_1".into(),
                    name: "mcp__astmora-core__hands_bash".into(),
                    detail: "mcp__astmora-core__hands_bash".into(),
                    arguments: json!({ "command": "uname -a" }),
                });
                let _ = tx.send(crate::llm::AcpEvent::ToolFinished {
                    call_id: "call_bash_1".into(),
                    name: "mcp__astmora-core__hands_bash".into(),
                    detail: "mcp__astmora-core__hands_bash".into(),
                    output: "Linux workstation 6.12".into(),
                    ok: true,
                });
                let _ = tx.send(crate::llm::AcpEvent::ToolStarted {
                    call_id: "call_read_2".into(),
                    name: "mcp__astmora-core__hands_read".into(),
                    detail: "mcp__astmora-core__hands_read".into(),
                    arguments: json!({ "path": "/etc/missing-file" }),
                });
                let _ = tx.send(crate::llm::AcpEvent::ToolFinished {
                    call_id: "call_read_2".into(),
                    name: "mcp__astmora-core__hands_read".into(),
                    detail: "mcp__astmora-core__hands_read".into(),
                    output: "No such file or directory".into(),
                    ok: false,
                });
            }
            Ok(crate::llm::AcpTurnOutcome {
                session_id: "acp-trace-sess-1".into(),
                content: "Done checking.".into(),
                thinking: "Checking remote system info".into(),
                stop_reason: "end_turn".into(),
                reused_session: false,
                usage: None,
                current_mode: Some("bypassPermissions".into()),
                current_model: Some("opus".into()),
            })
        }

        async fn close_window(&self, _device_id: &str, _agent_id: &str, _window_id: &str) {}
    }

    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut coder = crate::domain::AgentConfig::default_hub();
    coder.id = "acp-trace-coder".into();
    coder.name = "ACP Trace Coder".into();
    coder.is_hub = false;
    coder.engine = SessionEngine::Acp {
        agent_id: "claude".into(),
    };
    coder.device_id = Some("dev-linux".into());
    agents.create(coder).unwrap();

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();
    let runtime = Runtime::with_custom_client(
        Arc::new(ScriptedLlm::new(vec![])),
        AcpRuntime::new(crate::llm::AcpCatalog::new(vec![])),
        "mock",
        agents,
        sessions.clone(),
        archive.clone(),
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );
    runtime.set_remote_acp_executor(Some(Arc::new(ToolRecordingRemoteAcp)));

    let outcome = runtime
        .run_turn(
            TurnRequest {
                agent_id: "acp-trace-coder".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "check os".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(outcome.content, "Done checking.");

    let rows = archive
        .list_session_history("acp-trace-coder", Some(MAIN_SESSION_ID), 20, None)
        .unwrap();
    assert_eq!(
        rows.len(),
        5,
        "expected user, assistant(tool_calls), 2x tool, assistant(final)"
    );
    assert_eq!(rows[0].role, "user");
    assert_eq!(rows[1].role, "assistant");
    assert_eq!(rows[1].tool_calls.len(), 2);
    assert_eq!(rows[1].tool_calls[0].id, "call_bash_1");
    assert_eq!(rows[1].tool_calls[0].arguments["command"], "uname -a");
    assert_eq!(rows[2].role, "tool");
    assert_eq!(rows[2].tool_call_id.as_deref(), Some("call_bash_1"));
    assert_eq!(
        rows[2].tool_name.as_deref(),
        Some("mcp__astmora-core__hands_bash")
    );
    assert_eq!(
        rows[2].tool_path, None,
        "bash command must not populate tool_path"
    );
    assert_eq!(rows[2].content, "Linux workstation 6.12");
    assert_eq!(rows[3].role, "tool");
    assert_eq!(rows[3].tool_call_id.as_deref(), Some("call_read_2"));
    assert_eq!(rows[3].tool_path.as_deref(), Some("/etc/missing-file"));
    let err_json: Value = serde_json::from_str(&rows[3].content).unwrap();
    assert_eq!(err_json["ok"], false);
    assert_eq!(err_json["error"], "No such file or directory");
    assert_eq!(rows[4].role, "assistant");
    assert_eq!(rows[4].content, "Done checking.");
    assert_eq!(
        rows[4].thinking.as_deref(),
        Some("Checking remote system info")
    );

    let hot = sessions
        .get("acp-trace-coder", MAIN_SESSION_ID)
        .await
        .unwrap();
    assert_eq!(hot.entries.len(), 5);
    assert!(hot.dangling_tail_tool_calls().is_empty());
}

#[tokio::test]
async fn lean_main_session_skips_attention_gate_and_uses_task_discipline() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("hello.txt"), "before\n").unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut coder = crate::domain::AgentConfig::default_hub();
    coder.id = "coder-lean-main".into();
    coder.name = "Lean Main Coder".into();
    coder.description = "Coding agent".into();
    coder.is_hub = false;
    coder.workspace = Some(workspace.display().to_string());
    coder.category = "engineering".into();
    agents.create(coder.clone()).unwrap();

    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(&coder.id).await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    struct LeanMainLlm {
        step: std::sync::atomic::AtomicUsize,
        system_prompts: Mutex<Vec<String>>,
        saw_attention_error: Mutex<bool>,
    }

    #[async_trait]
    impl LlmClient for LeanMainLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sys = req
                .messages
                .iter()
                .find(|m| m.role == MessageRole::System)
                .map(|m| m.content.clone())
                .unwrap_or_default();
            self.system_prompts.lock().unwrap().push(sys);
            for m in &req.messages {
                if m.content.contains("[Attention Gate]") {
                    *self.saw_attention_error.lock().unwrap() = true;
                }
            }
            let s = self.step.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match s {
                0 => Ok(CompletionResponse {
                    id: "lm-0".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "w-1".into(),
                            name: "write".into(),
                            arguments: json!({ "path": "hello.txt", "content": "lean-ok\n" }),
                        },
                        ToolCall {
                            id: "act-1".into(),
                            name: "activate_tools".into(),
                            arguments: json!({ "groups": ["orchestration"] }),
                        },
                    ],
                    ..Default::default()
                }),
                _ => Ok(CompletionResponse {
                    id: "lm-1".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "done cleanly".into(),
                    ..Default::default()
                }),
            }
        }
    }

    let llm = Arc::new(LeanMainLlm {
        step: std::sync::atomic::AtomicUsize::new(0),
        system_prompts: Mutex::new(Vec::new()),
        saw_attention_error: Mutex::new(false),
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
    runtime.set_tool_surface(crate::runtime::ToolSurfaceMode::Lean);

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: coder.id.clone(),
                session_id: MAIN_SESSION_ID.into(),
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
        "lean-ok\n"
    );
    assert!(
        !*llm.saw_attention_error.lock().unwrap(),
        "lean main session must NOT trigger [Attention Gate]"
    );

    let prompts = llm.system_prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    assert!(prompts[0].contains("## Lean Surface Execution Discipline"));
    assert!(prompts[0].contains("collab_send"));
    assert!(!prompts[0].contains("Window Attention & Main-Session DAG Discipline"));
    assert_eq!(
        prompts[0], prompts[1],
        "static system prompt must stay byte-identical across activate_tools"
    );

    let att = runtime
        .board
        .get_attention(&coder.id, MAIN_SESSION_ID)
        .unwrap();
    assert!(att.is_idle(), "auto-focus must auto-clear cleanly: {att:?}");
}

