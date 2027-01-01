#![allow(unused_imports)]
use super::*;

#[tokio::test]
async fn concurrent_background_forks_coalesce_without_cancelling_active_user_turn() {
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

    struct CoalesceMockLlm {
        forks_entered_count: Arc<Mutex<usize>>,
        both_forks_entered: Arc<Notify>,
        allow_forks_finish: Arc<Notify>,
        user_turn2_entered: Arc<Notify>,
        allow_user_turn2_finish: Arc<Notify>,
        callback_prompts: Arc<Mutex<Vec<String>>>,
        callback_done: Arc<Notify>,
    }

    #[async_trait]
    impl LlmClient for CoalesceMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            if sid.starts_with("fork-") {
                let is_a = req
                    .messages
                    .iter()
                    .any(|m| m.role == MessageRole::User && m.content.contains("Task Alpha"));
                {
                    let mut c = self.forks_entered_count.lock().unwrap();
                    *c += 1;
                    if *c == 2 {
                        self.both_forks_entered.notify_one();
                    }
                }
                self.allow_forks_finish.notified().await;
                let summary = if is_a {
                    "Alpha finished cleanly"
                } else {
                    "Beta finished cleanly"
                };
                return Ok(CompletionResponse {
                    id: format!("done-{sid}"),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: format!("tc-{sid}"),
                        name: "session_done".into(),
                        arguments: json!({ "summary": summary }),
                    }],
                    ..Default::default()
                });
            }

            let last = req.messages.last().unwrap();
            if last.role == MessageRole::Tool {
                return Ok(CompletionResponse {
                    id: "spawn-ack".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已并发派发 Alpha 和 Beta 两个后台任务。".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("并发跑两个任务") {
                return Ok(CompletionResponse {
                    id: "spawn-two".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "f-alpha".into(),
                            name: "session_open".into(),
                            arguments: json!({
                                "goal": "Task Alpha",
                                "background": true
                            }),
                        },
                        ToolCall {
                            id: "f-beta".into(),
                            name: "session_open".into(),
                            arguments: json!({
                                "goal": "Task Beta",
                                "background": true
                            }),
                        },
                    ],
                    ..Default::default()
                });
            }
            if last.content.contains("不要打断我当前的聊天") {
                self.user_turn2_entered.notify_one();
                if let Some(rx) = cancel {
                    tokio::select! {
                        () = self.allow_user_turn2_finish.notified() => {}
                        _ = rx.changed() => {
                            if *rx.borrow() {
                                return Err(LlmError::Cancelled);
                            }
                        }
                    }
                } else {
                    self.allow_user_turn2_finish.notified().await;
                }
                return Ok(CompletionResponse {
                    id: "user2-ok".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "放心，当前聊天全程未被后台回流打断！".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("[Background Fork Completed]") {
                self.callback_prompts
                    .lock()
                    .unwrap()
                    .push(last.content.clone());
                self.callback_done.notify_one();
                return Ok(CompletionResponse {
                    id: "cb-batch".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "两个后台任务 Alpha 和 Beta 已合并汇报完毕。".into(),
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

    let forks_entered_count = Arc::new(Mutex::new(0));
    let both_forks_entered = Arc::new(Notify::new());
    let allow_forks_finish = Arc::new(Notify::new());
    let user_turn2_entered = Arc::new(Notify::new());
    let allow_user_turn2_finish = Arc::new(Notify::new());
    let callback_prompts = Arc::new(Mutex::new(Vec::new()));
    let callback_done = Arc::new(Notify::new());

    let runtime = Runtime::with_custom_client(
        Arc::new(CoalesceMockLlm {
            forks_entered_count,
            both_forks_entered: both_forks_entered.clone(),
            allow_forks_finish: allow_forks_finish.clone(),
            user_turn2_entered: user_turn2_entered.clone(),
            allow_user_turn2_finish: allow_user_turn2_finish.clone(),
            callback_prompts: callback_prompts.clone(),
            callback_done: callback_done.clone(),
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

    // 1. Spawn two parallel background forks.
    let t1 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "请并发跑两个任务".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(t1.content.contains("并发派发"));

    tokio::time::timeout(Duration::from_secs(2), both_forks_entered.notified())
        .await
        .expect("both background forks should start in parallel");

    // 2. Start an in-flight user turn on Main.
    let rt_user2 = runtime.clone();
    let user2_handle = tokio::spawn(async move {
        rt_user2
            .run_turn(
                TurnRequest {
                    agent_id: HUB_AGENT_ID.into(),
                    session_id: MAIN_SESSION_ID.into(),
                    message: "我正在聊别的，不要打断我当前的聊天".into(),
                    images: vec![],
                    model_override: None,
                },
                None,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), user_turn2_entered.notified())
        .await
        .expect("user turn 2 should enter LLM call");

    // 3. Let BOTH background forks finish WHILE user turn 2 is still in progress!
    allow_forks_finish.notify_waiters();
    for _ in 0..40 {
        let done_count = runtime
            .list_forks(Some(HUB_AGENT_ID))
            .into_iter()
            .filter(|f| f.status == ForkRunStatus::Completed)
            .count();
        if done_count == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        runtime
            .list_forks(Some(HUB_AGENT_ID))
            .into_iter()
            .filter(|f| f.status == ForkRunStatus::Completed)
            .count(),
        2
    );

    // Give callback worker a moment to hit `turn_lock` and verify it did NOT cancel user turn 2!
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(callback_prompts.lock().unwrap().is_empty());

    // 4. Finish user turn 2 cleanly, then verify BOTH forks coalesce into ONE callback turn!
    allow_user_turn2_finish.notify_one();
    let user2_res = tokio::time::timeout(Duration::from_secs(2), user2_handle)
        .await
        .expect("user turn 2 should finish")
        .unwrap()
        .expect("user turn 2 must NOT be cancelled by background callbacks");
    assert!(user2_res.content.contains("未被后台回流打断"));

    tokio::time::timeout(Duration::from_secs(2), callback_done.notified())
        .await
        .expect("coalesced callback turn should run right after user turn 2");
    tokio::time::sleep(Duration::from_millis(60)).await;

    let prompts = callback_prompts.lock().unwrap();
    assert_eq!(
        prompts.len(),
        1,
        "expected 2 completed forks coalesced into 1 callback turn: {prompts:?}"
    );
    assert!(
        prompts[0].contains("Alpha finished cleanly"),
        "prompts[0] = {}",
        prompts[0]
    );
    assert!(
        prompts[0].contains("Beta finished cleanly"),
        "prompts[0] = {}",
        prompts[0]
    );
}

#[tokio::test]
async fn stopping_running_background_fork_cancels_cleanly_without_waking_parent() {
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

    struct CancelForkMockLlm {
        fork_entered: Arc<Notify>,
        callback_woke_parent: Arc<Mutex<bool>>,
    }

    #[async_trait]
    impl LlmClient for CancelForkMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            if sid.starts_with("fork-") {
                self.fork_entered.notify_one();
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
                return Ok(CompletionResponse::default());
            }

            let last = req.messages.last().unwrap();
            if last.role == MessageRole::Tool {
                return Ok(CompletionResponse {
                    id: "ack".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已放后台跑".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("[Background Fork Completed]") {
                *self.callback_woke_parent.lock().unwrap() = true;
            }
            Ok(CompletionResponse {
                id: "spawn".into(),
                model: req.model,
                provider_id: "mock".into(),
                tool_calls: vec![ToolCall {
                    id: "c-bg".into(),
                    name: "session_open".into(),
                    arguments: json!({
                        "goal": "Long running cancellable job",
                        "background": true
                    }),
                }],
                ..Default::default()
            })
        }
    }

    let fork_entered = Arc::new(Notify::new());
    let callback_woke_parent = Arc::new(Mutex::new(false));
    let runtime = Runtime::with_custom_client(
        Arc::new(CancelForkMockLlm {
            fork_entered: fork_entered.clone(),
            callback_woke_parent: callback_woke_parent.clone(),
        }),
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

    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "启动一个后台任务".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(2), fork_entered.notified())
        .await
        .expect("background fork should start");

    let fork_sid = runtime.list_forks(Some(HUB_AGENT_ID))[0].session_id.clone();
    assert!(runtime.stop(HUB_AGENT_ID, &fork_sid));

    for _ in 0..40 {
        if runtime
            .get_fork(&fork_sid)
            .is_some_and(|r| r.status == ForkRunStatus::Cancelled)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        runtime.get_fork(&fork_sid).unwrap().status,
        ForkRunStatus::Cancelled
    );
    assert!(sessions.get(HUB_AGENT_ID, &fork_sid).await.is_err());

    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !*callback_woke_parent.lock().unwrap(),
        "cancelled background fork must not wake parent main session"
    );
}

#[tokio::test]
async fn single_capability_windows_isolate_prompts_and_chain_serially_via_main() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let cap_root = tmp.path().join("capabilities");

    // Create two distinct capabilities: `research` and `writing`.
    let res_dir = cap_root.join("plugins/research");
    std::fs::create_dir_all(&res_dir).unwrap();
    std::fs::write(
        res_dir.join("PLUGIN.yaml"),
        "id: research\nname: Research\nversion: \"1.0.0\"\n",
    )
    .unwrap();
    std::fs::write(res_dir.join("PROMPT.md"), "RESEARCH_PROMPT_TOKEN").unwrap();
    std::fs::write(
        res_dir.join("SKILL.md"),
        "---\nname: research\ndescription: Verify primary facts\n---\nRESEARCH_SKILL_SOP\n",
    )
    .unwrap();

    let wrt_dir = cap_root.join("plugins/writing");
    std::fs::create_dir_all(&wrt_dir).unwrap();
    std::fs::write(
        wrt_dir.join("PLUGIN.yaml"),
        "id: writing\nname: Writing\nversion: \"1.0.0\"\n",
    )
    .unwrap();
    std::fs::write(wrt_dir.join("PROMPT.md"), "WRITING_PROMPT_TOKEN").unwrap();
    std::fs::write(
        wrt_dir.join("SKILL.md"),
        "---\nname: writing\ndescription: Turn notes into clean article\n---\nWRITING_SKILL_SOP\n",
    )
    .unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    let mut hub = agents.ensure_hub_bootstrapped().unwrap();
    hub.plugins = vec!["research".into(), "writing".into()];
    agents.save(&hub).unwrap();

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(&cap_root);

    struct ChainMockLlm {
        seen_research_sys: Arc<Mutex<String>>,
        seen_writing_sys: Arc<Mutex<String>>,
        chain_finished: Arc<Notify>,
    }

    #[async_trait]
    impl LlmClient for ChainMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            let sys = req
                .messages
                .first()
                .map(|m| m.content.clone())
                .unwrap_or_default();

            if sid.starts_with("fork-") {
                if sys.contains("mounted_capability: `research`") {
                    *self.seen_research_sys.lock().unwrap() = sys;
                    return Ok(CompletionResponse {
                        id: "res-done".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "d1".into(),
                            name: "session_done".into(),
                            arguments: json!({
                                "summary": "Research finished. Saved notes to artifacts/facts.md."
                            }),
                        }],
                        ..Default::default()
                    });
                }
                if sys.contains("mounted_capability: `writing`") {
                    *self.seen_writing_sys.lock().unwrap() = sys;
                    return Ok(CompletionResponse {
                        id: "wrt-done".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "d2".into(),
                            name: "session_done".into(),
                            arguments: json!({
                                "summary": "Article drafted at artifacts/post.md using facts.md."
                            }),
                        }],
                        ..Default::default()
                    });
                }
            }

            let last = req.messages.last().unwrap();
            if last.role == MessageRole::Tool {
                return Ok(CompletionResponse {
                    id: "main-ack".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已派发对应能力窗在后台执行。".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("先调研再写稿") {
                // Step 1: open `research` capability window in background.
                return Ok(CompletionResponse {
                    id: "open-research".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "o1".into(),
                        name: "session_open".into(),
                        arguments: json!({
                            "capability": "research",
                            "goal": "Research topic and save artifacts/facts.md",
                            "background": true
                        }),
                    }],
                    ..Default::default()
                });
            }
            if last.content.contains("[Background Fork Completed]")
                && last.content.contains("artifacts/post.md")
            {
                self.chain_finished.notify_one();
                return Ok(CompletionResponse {
                    id: "final-report".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "调研与写作两棒能力窗已串线完成，成稿位于 artifacts/post.md。".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("[Background Fork Completed]")
                && last.content.contains("artifacts/facts.md")
            {
                // Step 2 (serial chain via Main!): open `writing` capability window with upstream artifact!
                return Ok(CompletionResponse {
                    id: "open-writing".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "o2".into(),
                        name: "session_open".into(),
                        arguments: json!({
                            "capability": "writing",
                            "goal": "Draft article based on artifacts/facts.md",
                            "background": true
                        }),
                    }],
                    ..Default::default()
                });
            }

            Ok(CompletionResponse {
                id: "fallback".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let seen_research_sys = Arc::new(Mutex::new(String::new()));
    let seen_writing_sys = Arc::new(Mutex::new(String::new()));
    let chain_finished = Arc::new(Notify::new());

    let runtime = Runtime::with_custom_client(
        Arc::new(ChainMockLlm {
            seen_research_sys: seen_research_sys.clone(),
            seen_writing_sys: seen_writing_sys.clone(),
            chain_finished: chain_finished.clone(),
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

    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "帮我先调研再写稿".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(3), chain_finished.notified())
        .await
        .expect("research -> main callback -> writing -> main final report should complete");

    // Verify strict 1-capability-per-window prompt isolation!
    let r_sys = seen_research_sys.lock().unwrap().clone();
    let w_sys = seen_writing_sys.lock().unwrap().clone();
    assert!(r_sys.contains("RESEARCH_PROMPT_TOKEN"));
    assert!(r_sys.contains("RESEARCH_SKILL_SOP"));
    assert!(
        !r_sys.contains("WRITING_PROMPT_TOKEN"),
        "research window must NOT receive writing prompt"
    );

    assert!(w_sys.contains("WRITING_PROMPT_TOKEN"));
    assert!(w_sys.contains("WRITING_SKILL_SOP"));
    assert!(
        !w_sys.contains("RESEARCH_PROMPT_TOKEN"),
        "writing window must NOT receive research prompt"
    );

    let forks = runtime.list_forks(Some(HUB_AGENT_ID));
    assert_eq!(forks.len(), 2);
    assert!(forks.iter().any(
        |f| f.capability.as_deref() == Some("research") && f.status == ForkRunStatus::Completed
    ));
    assert!(forks.iter().any(
        |f| f.capability.as_deref() == Some("writing") && f.status == ForkRunStatus::Completed
    ));
}

#[tokio::test]
async fn agent_autonomously_schedules_10min_wakeup_and_host_delivers_on_main() {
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

    let llm = Arc::new(ScriptedLlm::new(vec![
        // Turn 1, round 1: agent autonomously decides to set a 10-minute wake-up alarm.
        CompletionResponse {
            id: "s1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "tc-sched".into(),
                name: "schedule".into(),
                arguments: json!({
                    "action": "add",
                    "delay": { "amount": 10, "unit": "minute" },
                    "target": "main",
                    "content": "提醒用户检查生产构建是否通过"
                }),
            }],
            ..Default::default()
        },
        // Turn 1, round 2: confirm to user.
        CompletionResponse {
            id: "s2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "好的，已设定 10 分钟后提醒你检查生产构建。".into(),
            ..Default::default()
        },
        // Turn 2 (woken by host scheduler 10 minutes later): deliver reminder.
        CompletionResponse {
            id: "s3".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "十分钟到了，请检查生产构建是否已通过。".into(),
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
    let mut bus_rx = runtime.subscribe_events();

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "十分钟后提醒我检查生产构建".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(out.content.contains("10 分钟后"));

    let active = runtime
        .schedules()
        .list(Some(HUB_AGENT_ID), false, 10)
        .unwrap();
    assert_eq!(active.len(), 1);
    let sched = &active[0];
    assert_eq!(sched.status, ScheduleStatus::Active);
    assert_eq!(sched.target, ScheduleTarget::Main);

    // Host clock ticks 10 minutes later and wakes main session automatically.
    let fired = runtime
        .deliver_due_schedules_at(sched.next_fire_at + chrono::Duration::seconds(1))
        .await
        .unwrap();
    assert_eq!(fired.len(), 1);

    let mut saw_schedule_fired = false;
    let mut saw_wake_done = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !(saw_schedule_fired && saw_wake_done) {
        if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(200), bus_rx.recv()).await {
            match ev.event {
                RuntimeEvent::ScheduleFired {
                    schedule_id,
                    triggered_turn,
                    ..
                } if schedule_id == sched.id => {
                    assert!(triggered_turn);
                    saw_schedule_fired = true;
                }
                RuntimeEvent::Done { content, .. } if content.contains("十分钟到了") => {
                    saw_wake_done = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_schedule_fired, "expected ScheduleFired event on bus");
    assert!(
        saw_wake_done,
        "expected woken main session Done event on bus"
    );

    let stored = runtime.schedules().get(&sched.id).unwrap().unwrap();
    assert_eq!(stored.status, ScheduleStatus::Completed);
    assert_eq!(stored.fire_count, 1);
    assert!(stored.last_error.is_none());

    let main_hot = sessions.get(HUB_AGENT_ID, MAIN_SESSION_ID).await.unwrap();
    assert!(main_hot
        .entries
        .iter()
        .any(|e| e.content.contains("十分钟到了")));
}

#[tokio::test]
async fn background_schedule_runs_isolated_session_and_cleans_hot_file() {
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

    let llm = Arc::new(ScriptedLlm::new(vec![CompletionResponse {
        id: "bg1".into(),
        model: "mock".into(),
        provider_id: "mock".into(),
        content: "后台巡检完成，一切正常。".into(),
        ..Default::default()
    }]));

    let runtime = Runtime::with_custom_client(
        llm,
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

    let sched = runtime
        .create_schedule(
            CreateScheduleRequest {
                agent_id: HUB_AGENT_ID.into(),
                target: ScheduleTarget::Background,
                content: "静默检查磁盘与日志".into(),
                capability: None,
                delay: Some(ScheduleDelay {
                    amount: 5,
                    unit: DelayUnit::Second,
                }),
                run_at: None,
                cron: None,
                created_by: "agent".into(),
            },
            None,
        )
        .unwrap();

    let fired = runtime
        .deliver_due_schedules_at(sched.next_fire_at + chrono::Duration::seconds(1))
        .await
        .unwrap();
    assert_eq!(fired.len(), 1);

    let mut bg_sid = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && bg_sid.is_none() {
        if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(200), bus_rx.recv()).await {
            if let RuntimeEvent::Done {
                session_id,
                content,
                ..
            } = ev.event
            {
                if session_id.starts_with("bg-") && content.contains("后台巡检完成") {
                    bg_sid = Some(session_id);
                }
            }
        }
    }
    let bg_sid = bg_sid.expect("expected isolated bg-* session Done event");

    // Hot bg-*.json file is auto-cleaned after finishing, while SQLite archive preserves history.
    for _ in 0..30 {
        if sessions.get(HUB_AGENT_ID, &bg_sid).await.is_err() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(sessions.get(HUB_AGENT_ID, &bg_sid).await.is_err());

    let hist = archive
        .list_session_history(HUB_AGENT_ID, Some(&bg_sid), 10, None)
        .unwrap();
    assert!(hist.iter().any(|row| row.content.contains("后台巡检完成")));
}

#[tokio::test]
async fn schedule_add_warns_when_host_disables_agent_scheduler() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    let hub = agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));

    let runtime = Runtime::with_custom_client(
        Arc::new(ScriptedLlm::new(vec![])),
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

    assert!(runtime.is_agent_scheduler_running());
    assert!(!runtime.is_standby());

    runtime.set_scheduler_disabled_by_host(true);
    assert!(!runtime.is_agent_scheduler_running());
    // Must not perturb standby / blue-green takeover state.
    assert!(!runtime.is_standby());

    let out = runtime.exec_schedule(
        &hub,
        &json!({
            "action": "add",
            "target": "background",
            "cron": "0 * * * *",
            "content": "小时播报测试"
        }),
        None,
    );
    assert!(out.ok);
    let parsed: serde_json::Value = serde_json::from_str(&out.content).unwrap();
    assert_eq!(parsed["ok"], json!(true));
    assert_eq!(parsed["scheduler_active"], json!(false));
    assert!(
        parsed["warning"]
            .as_str()
            .unwrap_or_default()
            .contains("ASTMORA_DEV_SCHEDULER=1"),
        "expected scheduler-disabled warning, got: {parsed}"
    );
}

#[tokio::test]
async fn trigger_modes_respect_event_only_condition_probe_and_proactive_pulse() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    let mut hub = agents.ensure_hub_bootstrapped().unwrap();
    hub.trigger = TriggerMode::ConditionProbe;
    agents.save(&hub).unwrap();

    let mut pulse_agent = crate::domain::AgentConfig::default_hub();
    pulse_agent.id = "companion".into();
    pulse_agent.name = "主动搭档".into();
    pulse_agent.is_hub = false;
    pulse_agent.trigger = TriggerMode::ProactivePulse;
    agents.create(pulse_agent).unwrap();

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = CapabilityRegistry::new(tmp.path().join("caps"));

    let llm = Arc::new(ScriptedLlm::new(vec![CompletionResponse {
        id: "pulse-1".into(),
        model: "mock".into(),
        provider_id: "mock".into(),
        content: "周期脉冲检查完毕，暂无打扰必要。".into(),
        ..Default::default()
    }]));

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
    let mut bus_rx = runtime.subscribe_events();

    let future = Utc::now() + chrono::Duration::minutes(35);

    // ConditionProbe on healthy sessions does 0-Token check and triggers 0 tasks.
    let probe_hits = runtime
        .run_condition_probes_at(future, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(probe_hits, 0);

    // ProactivePulse fires ONLY for `companion` (not for ConditionProbe `intelligence-hub`).
    let pulse_hits = runtime
        .run_proactive_pulses_at(future, Duration::from_secs(1800))
        .await
        .unwrap();
    assert_eq!(pulse_hits, 1);

    let mut saw_trigger_fired = false;
    let mut saw_pulse_done = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !(saw_trigger_fired && saw_pulse_done) {
        if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(200), bus_rx.recv()).await {
            if ev.agent_id == "companion" {
                match ev.event {
                    RuntimeEvent::TriggerFired { trigger, .. } if trigger == "proactive_pulse" => {
                        saw_trigger_fired = true;
                    }
                    RuntimeEvent::Done { content, .. } if content.contains("周期脉冲检查完毕") =>
                    {
                        saw_pulse_done = true;
                    }
                    _ => {}
                }
            }
        }
    }
    assert!(saw_trigger_fired, "expected proactive_pulse TriggerFired");
    assert!(saw_pulse_done, "expected proactive_pulse Done");
}

