#![allow(unused_imports)]
use super::*;

#[tokio::test]
async fn intelligence_hub_forks_session_executes_python_writes_memory_and_archives_history() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(real_capabilities_dir());

    let mock = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "r1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                name: "session_open".into(),
                arguments: json!({
                    "goal": "Create calc.txt and verify with python",
                    "engine": "api"
                }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "r2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![
                ToolCall {
                    id: "c2".into(),
                    name: "write".into(),
                    arguments: json!({ "path": "calc.txt", "content": "21" }),
                },
                ToolCall {
                    id: "c3".into(),
                    name: "bash".into(),
                    arguments: json!({
                        "command": "python3 -c \"print(int(open('calc.txt').read()) * 2)\""
                    }),
                },
            ],
            ..Default::default()
        },
        CompletionResponse {
            id: "r3".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "c4".into(),
                name: "session_done".into(),
                arguments: json!({ "summary": "Wrote calc.txt and python verified result=42." }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "r4".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "c5".into(),
                name: "memory_write".into(),
                arguments: json!({
                    "scope": "agent:intelligence-hub",
                    "kind": "fact",
                    "content": "calc.txt 经过 Python 实测计算结果为 42",
                    "tier": "hot"
                }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "r5".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "已完成文件写入与 Python 实测，结果为 42，并已记入热记忆。".into(),
            ..Default::default()
        },
    ]));

    let runtime = Runtime::with_custom_client(
        mock,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive.clone(),
        memory.clone(),
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    let (tx, mut rx) = mpsc::unbounded_channel();
    let outcome = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "帮我写个 calc.txt 并用 Python 算两倍".into(),
                images: Vec::new(),
                model_override: None,
            },
            Some(tx),
        )
        .await
        .unwrap();

    assert!(outcome.content.contains("42"));
    assert_eq!(
        std::fs::read_to_string(workspace.join("calc.txt")).unwrap(),
        "21"
    );

    let active_sessions = sessions.list(HUB_AGENT_ID).unwrap();
    assert_eq!(active_sessions.len(), 1);
    assert_eq!(active_sessions[0].id, MAIN_SESSION_ID);

    let hot_md = memory
        .read_hot(&MemoryScope::Agent(HUB_AGENT_ID.into()))
        .unwrap();
    assert!(hot_md.contains("42"));
    let recalled = memory.recall("实测 计算 42", None, 5).unwrap();
    assert_eq!(recalled.len(), 1);

    let history_hits = archive
        .search_history("calc", Some(HUB_AGENT_ID), None, 20)
        .unwrap();
    assert!(history_hits.len() >= 2);

    let mut saw_forked = false;
    let mut saw_finished = false;
    let mut saw_done = false;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            RuntimeEvent::SessionForked { .. } => saw_forked = true,
            RuntimeEvent::SessionFinished { ok: true, .. } => saw_finished = true,
            RuntimeEvent::Done { .. } => saw_done = true,
            _ => {}
        }
    }
    assert!(saw_forked && saw_finished && saw_done);
}

#[tokio::test]
async fn host_triggers_nonblocking_hub_compact_when_main_session_hits_threshold() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(real_capabilities_dir());

    let compact_entered = Arc::new(Notify::new());
    let allow_compact_finish = Arc::new(Notify::new());
    let saw_compact_pack_prompt = Arc::new(Mutex::new(false));
    let mock = Arc::new(CompactAwareMockLlm {
        compact_entered: compact_entered.clone(),
        allow_compact_finish: allow_compact_finish.clone(),
        saw_compact_pack_prompt: saw_compact_pack_prompt.clone(),
        compact_step: Arc::new(Mutex::new(0)),
    });

    let policy = CompactPolicy {
        context_tokens: 240,
        soft_watermark_ratio: 0.50,
        keep_recent_entries: 2,
        min_compactable_entries: 4,
    };

    let runtime = Runtime::with_custom_client(
        mock,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive.clone(),
        memory.clone(),
        tasks.clone(),
        caps,
        policy,
        &workspace,
    );

    for msg in [
        "废弃方案：先考虑把全部状态存成七八个散落的脚本和定时轮询文件，算了直接取消这个方案！",
        "正式拍板：采用热文件存 agent.json、sessions/*.json、memory.md，SQLite 保存全量历史与 FTS5 召回，服务监听 8100 端口。",
        "接下来我们要把系统基础能力跑通，包括会话管理、中枢任务管理、上下文整理技能包与非阻塞后台压缩闭环。",
    ] {
        runtime
            .run_turn(
                TurnRequest {
                    agent_id: HUB_AGENT_ID.into(),
                    session_id: MAIN_SESSION_ID.into(),
                    message: msg.into(),
                    images: Vec::new(),
                    model_override: None,
                },
                None,
            )
            .await
            .unwrap();
    }

    tokio::time::timeout(Duration::from_secs(3), compact_entered.notified())
        .await
        .expect("host should auto-open hub compact session upon hitting threshold");

    let running_tasks = tasks
        .list(
            Some(HubTaskStatus::Running),
            Some(HubTaskKind::SessionCompact),
            None,
            10,
        )
        .unwrap();
    assert_eq!(running_tasks.len(), 1);
    let task = &running_tasks[0];
    assert_eq!(task.created_by, "host_threshold");
    assert_eq!(task.target_agent_id, HUB_AGENT_ID);
    assert_eq!(task.target_session_id, MAIN_SESSION_ID);
    assert_eq!(task.skill_pack.as_deref(), Some(SESSION_COMPACT_CAPABILITY_ID));
    let worker_sid = task
        .worker_session_id
        .clone()
        .expect("worker_session_id set while running");
    assert!(worker_sid.starts_with("compact-"));
    assert!(sessions.get(HUB_AGENT_ID, &worker_sid).await.is_ok());

    let concurrent_reply = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "后台整理期间的新热对话：请绝不要丢失我这句话！".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(concurrent_reply.content.contains("后台整理期间的新热对话"));

    allow_compact_finish.notify_one();

    let mut finished = None;
    for _ in 0..40 {
        if let Some(t) = tasks.get(&task.id).unwrap() {
            if t.status == HubTaskStatus::Completed {
                finished = Some(t);
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let finished = finished.expect("compact task should transition to Completed");
    assert!(*saw_compact_pack_prompt.lock().unwrap());

    let result_val = finished.result.expect("task result recorded");
    assert!(result_val["evicted_count"].as_u64().unwrap() >= 1);
    assert!(result_val["folded_count"].as_u64().unwrap() >= 1);

    assert!(sessions.get(HUB_AGENT_ID, &worker_sid).await.is_err());
    let active_sessions = sessions.list(HUB_AGENT_ID).unwrap();
    assert_eq!(active_sessions.len(), 1);
    assert_eq!(active_sessions[0].id, MAIN_SESSION_ID);

    let main = sessions.get(HUB_AGENT_ID, MAIN_SESSION_ID).await.unwrap();
    assert!(main.summary.as_deref().unwrap_or("").contains("8100"));
    assert!(!main.entries.iter().any(|e| e.content.contains("废弃方案")));
    assert!(main
        .entries
        .iter()
        .any(|e| e.content.contains("后台整理期间的新热对话")));

    let hot_md = memory
        .read_hot(&MemoryScope::Agent(HUB_AGENT_ID.into()))
        .unwrap();
    assert!(hot_md.contains("中枢整理沉淀"));

    let evicted_in_db = archive
        .search_history("废弃方案", Some(HUB_AGENT_ID), Some(MAIN_SESSION_ID), 10)
        .unwrap();
    assert!(!evicted_in_db.is_empty());
    let compact_in_db = archive
        .list_session_history(HUB_AGENT_ID, Some(&worker_sid), 20, None)
        .unwrap();
    assert!(!compact_in_db.is_empty());
}

#[tokio::test]
async fn intelligence_hub_patrols_sessions_and_creates_compact_task_autonomously() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(real_capabilities_dir());

    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let mut seed_entries = Vec::new();
    for i in 1..=6 {
        let content = if i <= 2 {
            format!("废弃方案第 {i} 条：旧方案已取消")
        } else {
            format!("正式架构结论第 {i} 条：保留热文件与冷库索引")
        };
        let seq = archive
            .append(&NewHistoryEntry {
                agent_id: HUB_AGENT_ID,
                session_id: MAIN_SESSION_ID,
                session_kind: SessionKind::Main,
                role: if i % 2 == 1 {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                },
                content: &content,
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: Utc::now(),
            })
            .unwrap();
        seed_entries.push(SessionEntry {
            seq,
            role: if i % 2 == 1 {
                MessageRole::User
            } else {
                MessageRole::Assistant
            },
            content,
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
    }
    sessions
        .append_entries(HUB_AGENT_ID, MAIN_SESSION_ID, seed_entries)
        .await
        .unwrap();

    struct PatrolMockLlm {
        main_step: Mutex<usize>,
        compact_step: Mutex<usize>,
    }

    #[async_trait]
    impl LlmClient for PatrolMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            if sid.starts_with("compact-") {
                let step = {
                    let mut g = self.compact_step.lock().unwrap();
                    let s = *g;
                    *g += 1;
                    s
                };
                if step == 0 {
                    return Ok(CompletionResponse {
                        id: "ps1".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "psc1".into(),
                            name: "session_compact_inspect".into(),
                            arguments: json!({}),
                        }],
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "ps2".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "psc2".into(),
                        name: "session_compact_apply".into(),
                        arguments: json!({
                            "evict_seqs": [1, 2],
                            "fold_seqs": [3, 4],
                            "summary": "巡检压缩完成：已摘除废弃方案，保留正式架构结论。",
                            "note": "hub patrol compaction"
                        }),
                    }],
                    ..Default::default()
                });
            }

            let step = {
                let mut g = self.main_step.lock().unwrap();
                let s = *g;
                *g += 1;
                s
            };
            match step {
                0 => Ok(CompletionResponse {
                    id: "pm1".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "pmc1".into(),
                        name: "hub_session_list".into(),
                        arguments: json!({}),
                    }],
                    ..Default::default()
                }),
                1 => Ok(CompletionResponse {
                    id: "pm2".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "pmc2".into(),
                        name: "hub_task_create".into(),
                        arguments: json!({
                            "target_agent_id": "intelligence-hub",
                            "target_session_id": "main",
                            "keep_recent_entries": 2,
                            "reason": "hub patrol decided to compact old entries"
                        }),
                    }],
                    ..Default::default()
                }),
                _ => Ok(CompletionResponse {
                    id: "pm3".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "巡检完成，已为主会话创建整理任务并交由后台压缩窗执行。".into(),
                    ..Default::default()
                }),
            }
        }
    }

    let runtime = Runtime::with_custom_client(
        Arc::new(PatrolMockLlm {
            main_step: Mutex::new(0),
            compact_step: Mutex::new(0),
        }),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks.clone(),
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    let reply = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "巡检一下会话，帮我把主会话压缩一下".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(reply.content.contains("巡检完成"));

    let mut completed = None;
    for _ in 0..40 {
        let list = tasks
            .list(
                Some(HubTaskStatus::Completed),
                Some(HubTaskKind::SessionCompact),
                None,
                5,
            )
            .unwrap();
        if let Some(t) = list.into_iter().next() {
            completed = Some(t);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let completed = completed.expect("hub_patrol compact task should complete");
    assert_eq!(completed.created_by, "hub_patrol");
    let worker_sid = completed.worker_session_id.unwrap();
    assert!(sessions.get(HUB_AGENT_ID, &worker_sid).await.is_err());

    let main = sessions.get(HUB_AGENT_ID, MAIN_SESSION_ID).await.unwrap();
    assert!(main
        .summary
        .as_deref()
        .unwrap_or("")
        .contains("巡检压缩完成"));
    assert!(!main.entries.iter().any(|e| e.seq == 1 || e.seq == 2));
}

#[tokio::test]
async fn startup_recovery_clears_stale_inflight_tasks_and_orphan_compact_files() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(real_capabilities_dir());

    // Simulate a server crash mid-compaction: a running task + orphan `compact-deadbeef.json` on disk.
    let created = match tasks
        .enqueue_compact(CreateCompactTaskRequest {
            created_by: "host_threshold".into(),
            target_agent_id: HUB_AGENT_ID.into(),
            target_session_id: MAIN_SESSION_ID.into(),
            watermark_seq: 10,
            skill_pack: SESSION_COMPACT_CAPABILITY_ID.into(),
            payload: json!({}),
        })
        .unwrap()
    {
        crate::domain::EnqueueTaskOutcome::Created(t) => t,
        _ => panic!("expected created task"),
    };
    tasks.mark_running(&created.id, "compact-deadbeef").unwrap();
    let now = Utc::now();
    sessions
        .create(&HotSession {
            id: "compact-deadbeef".into(),
            agent_id: HUB_AGENT_ID.into(),
            kind: SessionKind::Compact,
            engine: SessionEngine::Api,
            model: None,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: Some(MAIN_SESSION_ID.into()),
            goal: Some("stale".into()),
            cwd: None,
            capability: Some(SESSION_COMPACT_CAPABILITY_ID.into()),
            background: true,
            keep_open: false,
            status: SessionStatus::Active,
            summary: None,
            watermark_seq: 0,
            activated_tool_groups: vec![],
            entries: vec![],
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    sessions
        .create(&HotSession {
            id: "fork-deadbeef".into(),
            agent_id: HUB_AGENT_ID.into(),
            kind: SessionKind::Fork,
            engine: SessionEngine::Api,
            model: None,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: Some(MAIN_SESSION_ID.into()),
            goal: Some("stale background fork".into()),
            cwd: None,
            capability: Some(SESSION_COMPACT_CAPABILITY_ID.into()),
            background: true,
            keep_open: false,
            status: SessionStatus::Active,
            summary: None,
            watermark_seq: 0,
            activated_tool_groups: vec![],
            entries: vec![],
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    assert!(tasks
        .has_inflight_compact(HUB_AGENT_ID, MAIN_SESSION_ID)
        .unwrap());

    let runtime = Runtime::with_custom_client(
        Arc::new(ScriptedLlm::new(vec![])),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks.clone(),
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    let (recovered_tasks, cleaned_sessions) = runtime.recover_on_startup().await.unwrap();
    assert_eq!(recovered_tasks, 1);
    assert_eq!(cleaned_sessions, 2);
    assert!(!tasks
        .has_inflight_compact(HUB_AGENT_ID, MAIN_SESSION_ID)
        .unwrap());
    assert!(sessions
        .get(HUB_AGENT_ID, "compact-deadbeef")
        .await
        .is_err());
    assert!(sessions.get(HUB_AGENT_ID, "fork-deadbeef").await.is_err());

    let updated = tasks.get(&created.id).unwrap().unwrap();
    assert_eq!(updated.status, HubTaskStatus::Failed);
    assert!(updated
        .error
        .as_deref()
        .unwrap_or("")
        .contains("server restart"));
}

#[tokio::test]
async fn concurrent_same_session_turns_do_not_clobber_newer_cancel_handle() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(real_capabilities_dir());

    struct CancelAwareLlm {
        turn1_started: Arc<Notify>,
        turn2_started: Arc<Notify>,
        call_num: Mutex<usize>,
    }

    #[async_trait]
    impl LlmClient for CancelAwareLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let num = {
                let mut g = self.call_num.lock().unwrap();
                *g += 1;
                *g
            };
            if num == 1 {
                self.turn1_started.notify_one();
            } else {
                self.turn2_started.notify_one();
            }
            if let Some(rx) = cancel {
                loop {
                    if *rx.borrow() {
                        return Err(LlmError::Cancelled);
                    }
                    if rx.changed().await.is_err() {
                        break;
                    }
                }
            }
            Ok(CompletionResponse {
                id: format!("r-{num}"),
                model: req.model,
                provider_id: "mock".into(),
                content: "unexpected".into(),
                ..Default::default()
            })
        }
    }

    let turn1_started = Arc::new(Notify::new());
    let turn2_started = Arc::new(Notify::new());
    let runtime = Runtime::with_custom_client(
        Arc::new(CancelAwareLlm {
            turn1_started: turn1_started.clone(),
            turn2_started: turn2_started.clone(),
            call_num: Mutex::new(0),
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

    let rt1 = runtime.clone();
    let h1 = tokio::spawn(async move {
        rt1.run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "first slow turn".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
    });
    turn1_started.notified().await;

    let rt2 = runtime.clone();
    let h2 = tokio::spawn(async move {
        rt2.run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "second turn".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
    });

    let res1 = tokio::time::timeout(Duration::from_secs(2), h1)
        .await
        .expect("turn 1 should unwind quickly")
        .unwrap();
    assert!(res1.is_err());

    tokio::time::timeout(Duration::from_secs(2), turn2_started.notified())
        .await
        .expect("turn 2 should start after turn 1 finishes");

    assert!(runtime.stop(HUB_AGENT_ID, MAIN_SESSION_ID));
    let res2 = tokio::time::timeout(Duration::from_secs(2), h2)
        .await
        .expect("turn 2 should cancel cleanly via stop()")
        .unwrap();
    assert!(res2.is_err());
}

#[tokio::test]
async fn background_fork_runs_nonblocking_and_delivers_completion_callback() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(real_capabilities_dir());

    struct BgForkMockLlm {
        fork_entered: Arc<Notify>,
        allow_fork_finish: Arc<Notify>,
        callback_turn_done: Arc<Notify>,
    }

    #[async_trait]
    impl LlmClient for BgForkMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            if sid.starts_with("fork-") {
                self.fork_entered.notify_one();
                self.allow_fork_finish.notified().await;
                return Ok(CompletionResponse {
                    id: "fork-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "fd1".into(),
                        name: "session_done".into(),
                        arguments: json!({
                            "summary": "Audit complete: 0 critical bugs, 2 perf wins."
                        }),
                    }],
                    ..Default::default()
                });
            }

            let last_msg = req.messages.last().unwrap();
            // After tool result in main, produce final text reply.
            if last_msg.role == MessageRole::Tool {
                let reply: String = if last_msg.content.contains("\"forks\"") {
                    "查了一下，后台子窗仍在运行中。".into()
                } else if last_msg.content.contains("\"background\":true") {
                    "已派发后台子窗执行，你可以继续正常对话，完成后我会第一时间同步结果。".into()
                } else {
                    "tool handled".into()
                };
                if let Some(tx) = events {
                    let _ = tx.send(LlmStreamEvent::ContentDelta(reply.clone()));
                }
                return Ok(CompletionResponse {
                    id: "main-after-tool".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: reply,
                    ..Default::default()
                });
            }

            let text = last_msg.content.as_str();
            if text.contains("深度审计") {
                return Ok(CompletionResponse {
                    id: "main-spawn".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "open1".into(),
                        name: "session_open".into(),
                        arguments: json!({
                            "goal": "Run deep audit in background",
                            "engine": "api",
                            "background": true
                        }),
                    }],
                    ..Default::default()
                });
            }
            if text.contains("后台跑得怎么样") {
                return Ok(CompletionResponse {
                    id: "main-status".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "st1".into(),
                        name: "session_status".into(),
                        arguments: json!({}),
                    }],
                    ..Default::default()
                });
            }
            if text.contains("[Background Fork Completed]") {
                assert!(text.contains("Audit complete: 0 critical bugs, 2 perf wins."));
                let reply = "后台深度审计已完成：0 严重缺陷，发现 2 处性能优化点。".to_owned();
                if let Some(tx) = events {
                    let _ = tx.send(LlmStreamEvent::ContentDelta(reply.clone()));
                }
                self.callback_turn_done.notify_one();
                return Ok(CompletionResponse {
                    id: "main-callback-report".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: reply,
                    ..Default::default()
                });
            }

            Ok(CompletionResponse {
                id: "main-fallback".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: format!("echo: {text}"),
                ..Default::default()
            })
        }
    }

    let fork_entered = Arc::new(Notify::new());
    let allow_fork_finish = Arc::new(Notify::new());
    let callback_turn_done = Arc::new(Notify::new());

    let runtime = Runtime::with_custom_client(
        Arc::new(BgForkMockLlm {
            fork_entered: fork_entered.clone(),
            allow_fork_finish: allow_fork_finish.clone(),
            callback_turn_done: callback_turn_done.clone(),
        }),
        AcpRuntime::default(),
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

    let mut bus_rx = runtime.subscribe_events();

    // 1. User requests heavy work -> Main spawns background fork and replies IMMEDIATELY!
    let turn1 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "帮我做一次深度审计".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(turn1.content.contains("已派发后台子窗"));

    tokio::time::timeout(Duration::from_secs(2), fork_entered.notified())
        .await
        .expect("background fork should be actively running");

    // 2. While background fork is STILL blocked, verify fork status and chat concurrently on Main!
    let forks_running = runtime.list_forks(Some(HUB_AGENT_ID));
    assert_eq!(forks_running.len(), 1);
    assert_eq!(forks_running[0].status, ForkRunStatus::Running);
    assert!(forks_running[0].background);
    let fork_sid = forks_running[0].session_id.clone();

    let turn2 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "顺便问下后台跑得怎么样？".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(turn2.content.contains("仍在运行中"));

    // 3. Release background fork -> completes, cleans hot file, and wakes Main via callback!
    allow_fork_finish.notify_one();
    tokio::time::timeout(Duration::from_secs(3), callback_turn_done.notified())
        .await
        .expect("main session should automatically receive and synthesize fork callback");

    // Wait briefly for callback turn cleanup & Done broadcast.
    let mut saw_bg_forked = false;
    let mut saw_bg_finished = false;
    let mut saw_callback_delivered = false;
    let mut saw_callback_done = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), bus_rx.recv()).await {
            Ok(Ok(b)) => match b.event {
                RuntimeEvent::SessionForked {
                    background: true,
                    session_id,
                    ..
                } if session_id == fork_sid => saw_bg_forked = true,
                RuntimeEvent::SessionFinished {
                    background: true,
                    ok: true,
                    session_id,
                    ..
                } if session_id == fork_sid => saw_bg_finished = true,
                RuntimeEvent::ForkCallbackDelivered {
                    triggered_turn: true,
                    fork_session_ids,
                    ..
                } if fork_session_ids == vec![fork_sid.clone()] => saw_callback_delivered = true,
                RuntimeEvent::Done {
                    session_id,
                    content,
                    ..
                } if session_id == MAIN_SESSION_ID && content.contains("2 处性能优化点") => {
                    saw_callback_done = true;
                    break;
                }
                _ => {}
            },
            _ => {
                if saw_callback_done {
                    break;
                }
            }
        }
    }
    assert!(
        saw_bg_forked,
        "expected SessionForked(background=true) on bus"
    );
    assert!(
        saw_bg_finished,
        "expected SessionFinished(background=true, ok=true) on bus"
    );
    assert!(
        saw_callback_delivered,
        "expected ForkCallbackDelivered(triggered_turn=true) on bus"
    );
    assert!(
        saw_callback_done,
        "expected Main callback Done event on bus"
    );

    // Hot fork file cleaned up; registry shows Completed; Main hot JSON contains both user chat & callback report!
    assert!(sessions.get(HUB_AGENT_ID, &fork_sid).await.is_err());
    let rec = runtime.get_fork(&fork_sid).unwrap();
    assert_eq!(rec.status, ForkRunStatus::Completed);
    assert!(rec
        .summary
        .as_deref()
        .unwrap_or("")
        .contains("Audit complete"));

    let main_hot = sessions.get(HUB_AGENT_ID, MAIN_SESSION_ID).await.unwrap();
    assert!(main_hot
        .entries
        .iter()
        .any(|e| e.content.contains("顺便问下后台跑得怎么样")));
    assert!(main_hot
        .entries
        .iter()
        .any(|e| e.content.contains("2 处性能优化点")));

    let archived_fork = archive
        .list_session_history(HUB_AGENT_ID, Some(&fork_sid), 20, None)
        .unwrap();
    assert!(!archived_fork.is_empty());
}

