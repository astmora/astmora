use super::*;

#[test]
fn single_brain_v5_front_desk_router_classifies_fast_vs_single_brain_p0() {
    assert_eq!(
        classify_hub_front_desk_route("现在几点了？", false),
        HubChatRoute::FrontDeskFast
    );
    assert_eq!(
        classify_hub_front_desk_route("你好", false),
        HubChatRoute::FrontDeskFast
    );
    assert_eq!(
        classify_hub_front_desk_route("帮我做一次完整的本机运行状态体检（服务端口、GPU、Mesh、内存负载）", false),
        HubChatRoute::FrontDeskFast
    );
    assert_eq!(
        classify_hub_front_desk_route("看下 astmora 运行情况", false),
        HubChatRoute::FrontDeskFast
    );
    assert_eq!(
        classify_hub_front_desk_route("审计 gatekeeper.rs 的抢占逻辑", false),
        HubChatRoute::SingleBrainP0
    );
    assert_eq!(
        classify_hub_front_desk_route("记住核心代号是 AST-V5", false),
        HubChatRoute::SingleBrainP0
    );
    assert_eq!(
        classify_hub_front_desk_route("核心代号是什么？", false),
        HubChatRoute::SingleBrainP0
    );
    assert_eq!(
        classify_hub_front_desk_route("记一下，我们下周把 Redis 缓存 TTL 统一改成 45 秒，确认收到即可。", false),
        HubChatRoute::SingleBrainP0
    );
    assert_eq!(
        classify_hub_front_desk_route("收到", false),
        HubChatRoute::FrontDeskFast
    );
    assert_eq!(
        classify_hub_front_desk_route("你好", true),
        HubChatRoute::SingleBrainP0
    );
}

#[tokio::test]
async fn single_brain_v5_p0_passthrough_rewrites_sse_and_preserves_cross_tab_memory() {
    struct CrossTabEchoLlm;

    #[async_trait]
    impl LlmClient for CrossTabEchoLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            let saw_secret = req
                .messages
                .iter()
                .any(|m| m.content.contains("SECRET-OMEGA-99"));
            let content = format!("window={sid};saw_secret={saw_secret}");
            Ok(CompletionResponse {
                id: format!("resp-{sid}"),
                model: req.model,
                provider_id: "mock".into(),
                content,
                ..Default::default()
            })
        }
    }

    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions
        .load_or_create_main(crate::domain::HUB_AGENT_ID)
        .await
        .unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps =
        CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
    let llm = LlmHub::new(
        Arc::new(
            ApiLlmClient::new(
                Some(crate::llm::LlmStore::open_in_memory().unwrap()),
                "mock",
            )
            .unwrap(),
        ),
        AcpRuntime::default(),
    );
    let runtime = Runtime::with_custom_client(
        Arc::new(CrossTabEchoLlm),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        dir.path(),
    )
    .with_runtime_mode(crate::runtime::RuntimeMode::ConsumerApp);
    let shared_db = crate::domain::open_shared_in_memory().unwrap();
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let app = router(AppState {
        llm,
        runtime: runtime.clone(),
        workspace_root: dir.path().to_path_buf(),
        bus,
        devices: DeviceHub::in_memory().unwrap(),
        shared_db,
        config: ConfigStore::in_memory().unwrap(),
    });

    // Turn 1 sent to `chat-tab-a`: deep message routes via 0-Token P0 to `brain-ops`,
    // rewrites streamed SSE `session_id` back to `chat-tab-a`, and mirrors history.
    let r1 = app
        .clone()
        .oneshot(
            Request::post("/api/agent/intelligence-hub/chat")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "session_id": "chat-tab-a",
                        "message": "记住我们的项目代号是 SECRET-OMEGA-99"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let body1 = String::from_utf8(
        axum::body::to_bytes(r1.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        body1.contains("\"session_id\":\"chat-tab-a\""),
        "SSE stream must rewrite session_id to caller tab: {body1}"
    );
    assert!(
        body1.contains("window=brain-ops;saw_secret=true"),
        "P0 passthrough must execute inside Single True Brain `brain-ops`: {body1}"
    );

    // Turn 2 sent to a COMPLETELY DIFFERENT tab `chat-tab-b`: immediately sees Turn 1
    // inside `brain-ops`!
    let r2 = app
        .clone()
        .oneshot(
            Request::post("/api/agent/intelligence-hub/chat")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "session_id": "chat-tab-b",
                        "message": "核心代号是什么？"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let body2 = String::from_utf8(
        axum::body::to_bytes(r2.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        body2.contains("\"session_id\":\"chat-tab-b\""),
        "SSE stream must rewrite session_id to tab B: {body2}"
    );
    assert!(
        body2.contains("window=brain-ops;saw_secret=true"),
        "Tab B MUST remember secret told in Tab A via Single True Brain: {body2}"
    );

    // Verify tab history mirroring persisted clean (User, Assistant) into BOTH tabs.
    let tab_a = runtime
        .sessions()
        .get(crate::domain::HUB_AGENT_ID, "chat-tab-a")
        .await
        .unwrap();
    assert_eq!(tab_a.entries.len(), 2);
    assert!(tab_a.entries[0].content.contains("SECRET-OMEGA-99"));
    assert!(tab_a.entries[1].content.contains("window=brain-ops"));
    assert!(
        body1.contains(&format!("\"assistant_seq\":{}", tab_a.entries[1].seq)),
        "SSE Done must carry mirrored tab A assistant_seq ({}), got: {body1}",
        tab_a.entries[1].seq
    );

    let tab_b = runtime
        .sessions()
        .get(crate::domain::HUB_AGENT_ID, "chat-tab-b")
        .await
        .unwrap();
    assert_eq!(tab_b.entries.len(), 2);
    assert!(tab_b.entries[1].content.contains("saw_secret=true"));
    assert!(
        body2.contains(&format!("\"assistant_seq\":{}", tab_b.entries[1].seq)),
        "SSE Done must carry mirrored tab B assistant_seq ({}), got: {body2}",
        tab_b.entries[1].seq
    );
}

#[tokio::test]
async fn single_brain_v52_concurrent_multi_window_auto_forks_and_squash_merges_without_blocking() {
    use tokio::sync::Notify;

    struct ConcurrentBranchLlm {
        tab_a_entered: Arc<Notify>,
        release_tab_a: Arc<Notify>,
    }

    #[async_trait]
    impl LlmClient for ConcurrentBranchLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            let last_user = req
                .messages
                .iter()
                .rev()
                .find(|m| m.role == crate::llm::MessageRole::User)
                .map(|m| m.content.clone())
                .unwrap_or_default();
            if last_user.contains("SLOW_TAB_A_AUDIT") {
                self.tab_a_entered.notify_one();
                self.release_tab_a.notified().await;
                return Ok(CompletionResponse {
                    id: "resp-a".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: format!("A_DONE;window={sid};fact=ALPHA_91"),
                    ..Default::default()
                });
            }
            if last_user.contains("PARALLEL_TAB_B_TASK") {
                return Ok(CompletionResponse {
                    id: "resp-b".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: format!("B_DONE;window={sid};fact=BETA_42"),
                    ..Default::default()
                });
            }
            let saw_alpha = req.messages.iter().any(|m| m.content.contains("ALPHA_91"));
            let saw_beta = req.messages.iter().any(|m| m.content.contains("BETA_42"));
            Ok(CompletionResponse {
                id: "resp-c".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: format!("C_DONE;window={sid};saw_alpha={saw_alpha};saw_beta={saw_beta}"),
                ..Default::default()
            })
        }
    }

    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions
        .load_or_create_main(crate::domain::HUB_AGENT_ID)
        .await
        .unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps =
        CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
    let llm = LlmHub::new(
        Arc::new(
            ApiLlmClient::new(
                Some(crate::llm::LlmStore::open_in_memory().unwrap()),
                "mock",
            )
            .unwrap(),
        ),
        AcpRuntime::default(),
    );
    let tab_a_entered = Arc::new(Notify::new());
    let release_tab_a = Arc::new(Notify::new());
    let runtime = Runtime::with_custom_client(
        Arc::new(ConcurrentBranchLlm {
            tab_a_entered: tab_a_entered.clone(),
            release_tab_a: release_tab_a.clone(),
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
        dir.path(),
    )
    .with_runtime_mode(crate::runtime::RuntimeMode::ConsumerApp);
    let shared_db = crate::domain::open_shared_in_memory().unwrap();
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let app = router(AppState {
        llm,
        runtime: runtime.clone(),
        workspace_root: dir.path().to_path_buf(),
        bus,
        devices: DeviceHub::in_memory().unwrap(),
        shared_db,
        config: ConfigStore::in_memory().unwrap(),
    });

    // 1. Launch slow Tab A on `brain-ops` and wait until it is actively inside the LLM call.
    let app_a = app.clone();
    let handle_a = tokio::spawn(async move {
        let resp = app_a
            .oneshot(
                Request::post("/api/agent/intelligence-hub/chat")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "session_id": "chat-concurrent-a",
                            "message": "排查代码 SLOW_TAB_A_AUDIT"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        String::from_utf8(
            axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap()
    });

    tokio::time::timeout(std::time::Duration::from_secs(3), tab_a_entered.notified())
        .await
        .expect("Tab A must enter brain-ops");

    // 2. WHILE Tab A is blocked inside `brain-ops`, send Tab B simultaneously!
    //    Tab B MUST NOT block on Tab A — it must auto-fork `bg-live-*` and complete
    //    immediately BEFORE `release_tab_a` is ever triggered!
    let resp_b = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        app.clone().oneshot(
            Request::post("/api/agent/intelligence-hub/chat")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "session_id": "chat-concurrent-b",
                        "message": "分析方案 PARALLEL_TAB_B_TASK"
                    })
                    .to_string(),
                ))
                .unwrap(),
        ),
    )
    .await
    .expect("Tab B request must not block on busy brain-ops")
    .unwrap();
    let body_b = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        axum::body::to_bytes(resp_b.into_body(), 1024 * 1024),
    )
    .await
    .expect("Tab B SSE stream must finish in parallel while Tab A is still running")
    .unwrap();
    let body_b_str = String::from_utf8(body_b.to_vec()).unwrap();
    assert!(
        body_b_str.contains("\"session_id\":\"chat-concurrent-b\""),
        "Tab B SSE must rewrite bg-live-* back to chat-concurrent-b: {body_b_str}"
    );
    assert!(
        body_b_str.contains("B_DONE;window=bg-live-"),
        "Tab B must execute on an auto-forked bg-live-* branch: {body_b_str}"
    );

    // 3. Now release Tab A and wait for Tab A + background Squash Merge to settle.
    release_tab_a.notify_one();
    let body_a_str = handle_a.await.unwrap();
    assert!(
        body_a_str.contains("A_DONE;window=brain-ops"),
        "Tab A must complete on primary brain-ops: {body_a_str}"
    );
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

    // 4. Turn 3 on a brand-new Tab C MUST see BOTH Tab A's result AND Tab B's Squash-Merged result!
    let resp_c = app
        .clone()
        .oneshot(
            Request::post("/api/agent/intelligence-hub/chat")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "session_id": "chat-concurrent-c",
                        "message": "分析一下刚才两个窗口的结论"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let body_c_str = String::from_utf8(
        axum::body::to_bytes(resp_c.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        body_c_str.contains("C_DONE;window=brain-ops;saw_alpha=true;saw_beta=true"),
        "Tab C must inherit BOTH Tab A and Squash-Merged Tab B inside brain-ops: {body_c_str}"
    );

    // 5. Verify `shared_memory` recorded the live-branch Squash Merge audit entry.
    let merges = runtime
        .shared_memory()
        .list_merges(
            crate::domain::HUB_AGENT_ID,
            crate::domain::BRAIN_OPS_SESSION_ID,
            10,
        )
        .unwrap();
    assert!(
        merges
            .iter()
            .any(|m| m.role == "live_branch" && m.branch_session_id.starts_with("bg-live-")),
        "live-branch squash merge must be recorded in shared_memory: {merges:?}"
    );
}

#[tokio::test]
async fn single_brain_v52_front_desk_fast_mirrors_into_brain_ops_for_zero_gap_continuity() {
    struct MirrorCheckLlm;

    #[async_trait]
    impl LlmClient for MirrorCheckLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            if sid != crate::domain::BRAIN_OPS_SESSION_ID {
                return Ok(CompletionResponse {
                    id: "fd-resp".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "FRONT_DESK_BRIEFING: GPU_TEMP_47C".into(),
                    ..Default::default()
                });
            }
            let saw_briefing = req
                .messages
                .iter()
                .any(|m| m.content.contains("GPU_TEMP_47C"));
            Ok(CompletionResponse {
                id: "brain-resp".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: format!("BRAIN_FOLLOWUP;saw_briefing={saw_briefing}"),
                ..Default::default()
            })
        }
    }

    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions
        .load_or_create_main(crate::domain::HUB_AGENT_ID)
        .await
        .unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps =
        CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
    let llm = LlmHub::new(
        Arc::new(
            ApiLlmClient::new(
                Some(crate::llm::LlmStore::open_in_memory().unwrap()),
                "mock",
            )
            .unwrap(),
        ),
        AcpRuntime::default(),
    );
    let runtime = Runtime::with_custom_client(
        Arc::new(MirrorCheckLlm),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        dir.path(),
    )
    .with_runtime_mode(crate::runtime::RuntimeMode::ConsumerApp);
    let shared_db = crate::domain::open_shared_in_memory().unwrap();
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let app = router(AppState {
        llm,
        runtime: runtime.clone(),
        workspace_root: dir.path().to_path_buf(),
        bus,
        devices: DeviceHub::in_memory().unwrap(),
        shared_db,
        config: ConfigStore::in_memory().unwrap(),
    });

    // Turn 1: `FrontDeskFast` host-health check on `main`.
    let r1 = app
        .clone()
        .oneshot(
            Request::post("/api/agent/intelligence-hub/chat")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "session_id": "main",
                        "message": "看下本机运行情况"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let b1 = String::from_utf8(
        axum::body::to_bytes(r1.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(b1.contains("FRONT_DESK_BRIEFING: GPU_TEMP_47C"));
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;

    // Turn 2: Follow-up on another tab -> routes to `brain-ops` and sees the mirrored briefing!
    let r2 = app
        .clone()
        .oneshot(
            Request::post("/api/agent/intelligence-hub/chat")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "session_id": "chat-followup",
                        "message": "刚才体检里的 GPU 温度正常吗？"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let b2 = String::from_utf8(
        axum::body::to_bytes(r2.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        b2.contains("BRAIN_FOLLOWUP;saw_briefing=true"),
        "brain-ops must see mirrored FrontDeskFast briefing across tabs: {b2}"
    );
}

#[tokio::test]
async fn universal_v6_specialist_single_brain_shares_memory_and_auto_forks_concurrently() {
    use tokio::sync::Notify;

    struct SpecialistBrainLlm {
        tab_a_entered: Arc<Notify>,
        release_tab_a: Arc<Notify>,
    }

    #[async_trait]
    impl LlmClient for SpecialistBrainLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            let last_user = req
                .messages
                .iter()
                .rev()
                .find(|m| m.role == crate::llm::MessageRole::User)
                .map(|m| m.content.clone())
                .unwrap_or_default();
            if last_user.contains("SPEC_SLOW_A") {
                self.tab_a_entered.notify_one();
                self.release_tab_a.notified().await;
                return Ok(CompletionResponse {
                    id: "spec-a".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: format!("SPEC_A;window={sid};fact=SPEC_ALPHA"),
                    ..Default::default()
                });
            }
            if last_user.contains("SPEC_FAST_B") {
                return Ok(CompletionResponse {
                    id: "spec-b".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: format!("SPEC_B;window={sid};fact=SPEC_BETA"),
                    ..Default::default()
                });
            }
            let saw_a = req.messages.iter().any(|m| m.content.contains("SPEC_ALPHA"));
            let saw_b = req.messages.iter().any(|m| m.content.contains("SPEC_BETA"));
            Ok(CompletionResponse {
                id: "spec-c".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: format!("SPEC_C;window={sid};saw_a={saw_a};saw_b={saw_b}"),
                ..Default::default()
            })
        }
    }

    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut spec = crate::domain::AgentConfig::default_hub();
    spec.id = "proj-alpha".into();
    spec.name = "Alpha 专家".into();
    spec.is_hub = false;
    spec.category = "engineering".into();
    agents.save(&spec).unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main("proj-alpha").await.unwrap();
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps =
        CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
    let llm = LlmHub::new(
        Arc::new(
            ApiLlmClient::new(
                Some(crate::llm::LlmStore::open_in_memory().unwrap()),
                "mock",
            )
            .unwrap(),
        ),
        AcpRuntime::default(),
    );
    let tab_a_entered = Arc::new(Notify::new());
    let release_tab_a = Arc::new(Notify::new());
    let runtime = Runtime::with_custom_client(
        Arc::new(SpecialistBrainLlm {
            tab_a_entered: tab_a_entered.clone(),
            release_tab_a: release_tab_a.clone(),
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
        dir.path(),
    )
    .with_runtime_mode(crate::runtime::RuntimeMode::ConsumerApp);
    let shared_db = crate::domain::open_shared_in_memory().unwrap();
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let app = router(AppState {
        llm,
        runtime: runtime.clone(),
        workspace_root: dir.path().to_path_buf(),
        bus,
        devices: DeviceHub::in_memory().unwrap(),
        shared_db,
        config: ConfigStore::in_memory().unwrap(),
    });

    // Specialist `brain-ops` has full direct execution tools (`write`, `bash`) and NO `brain_dispatch`.
    let ctx_spec = oneshot_json(
        &app,
        Request::get("/api/agent/proj-alpha/sessions/main/context")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let spec_tools: Vec<&str> = ctx_spec["tool_names"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(spec_tools.contains(&"write") && spec_tools.contains(&"bash"));
    assert!(!spec_tools.contains(&"brain_dispatch"));

    // Concurrent multi-window chat on specialist `proj-alpha`: Tab A occupies `brain-ops`,
    // Tab B auto-forks `bg-live-*` without blocking, then Tab C recalls BOTH!
    let app_a = app.clone();
    let h_a = tokio::spawn(async move {
        let resp = app_a
            .oneshot(
                Request::post("/api/agent/proj-alpha/chat")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"session_id": "main", "message": "SPEC_SLOW_A"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        String::from_utf8(
            axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap()
    });
    tokio::time::timeout(std::time::Duration::from_secs(3), tab_a_entered.notified())
        .await
        .expect("specialist Tab A must enter brain-ops");

    let resp_b = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        app.clone().oneshot(
            Request::post("/api/agent/proj-alpha/chat")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"session_id": "chat-spec-b", "message": "SPEC_FAST_B"}).to_string(),
                ))
                .unwrap(),
        ),
    )
    .await
    .expect("specialist Tab B must not block")
    .unwrap();
    let b_str = String::from_utf8(
        axum::body::to_bytes(resp_b.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(b_str.contains("SPEC_B;window=bg-live-"), "{b_str}");
    assert!(b_str.contains("\"session_id\":\"chat-spec-b\""), "{b_str}");

    release_tab_a.notify_one();
    let a_str = h_a.await.unwrap();
    assert!(a_str.contains("SPEC_A;window=brain-ops"), "{a_str}");
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

    let resp_c = app
        .clone()
        .oneshot(
            Request::post("/api/agent/proj-alpha/chat")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"session_id": "chat-spec-c", "message": "summarize"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let c_str = String::from_utf8(
        axum::body::to_bytes(resp_c.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        c_str.contains("SPEC_C;window=brain-ops;saw_a=true;saw_b=true"),
        "specialist Tab C must see BOTH Tab A and Squash-Merged Tab B: {c_str}"
    );
}

#[tokio::test]
async fn autonomy_pump_directive_bus_unification_dedup_and_silent_severity() {
    use crate::{
        autonomy::{jobs::EnqueueJobInput, AutonomyKernel},
        domain::BRAIN_OPS_SESSION_ID,
        hub_control::{
            CreateDirectiveInput, DirectiveStatus, HubControlService, MainEventSeverity,
        },
        library::LibraryEngine,
        plugins::PluginRegistry,
        wecom::WeComBridge,
    };

    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let shared_db = crate::domain::open_shared_in_memory().unwrap();
    let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let caps =
        CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
    let runtime = Runtime::with_custom_client(
        Arc::new(EchoLlm),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        dir.path(),
    )
    .with_runtime_mode(crate::runtime::RuntimeMode::ConsumerApp);
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let config = ConfigStore::in_memory().unwrap();
    let library_engine = LibraryEngine::open_with_llm(
        paths.data_dir().to_path_buf(),
        dir.path().to_path_buf(),
        runtime.memory().clone(),
        runtime.memory_embedder(),
        false,
        None,
    )
    .unwrap();
    let kernel = AutonomyKernel::open(
        shared_db.clone(),
        runtime.clone(),
        library_engine.state().experiences.clone(),
        bus.clone(),
        dir.path().to_path_buf(),
    )
    .unwrap();
    let wecom = WeComBridge::new(runtime.clone(), config.clone(), runtime.credentials().clone());
    let plugins = PluginRegistry::new(
        runtime.credentials().clone(),
        config.clone(),
        runtime.clone(),
        wecom,
    );
    let hub_control = HubControlService::new(
        shared_db,
        runtime,
        bus,
        config,
        plugins,
        dir.path().to_path_buf(),
        DeviceHub::in_memory().unwrap(),
    )
    .unwrap();
    kernel.attach_directive_dispatcher(hub_control.directive_dispatcher());

    // 1. Deduplicated autonomous dispatch skips duplicates while target_brain already holds an active directive.
    let d1 = hub_control
        .dispatch_autonomous_directive_if_idle(CreateDirectiveInput {
            target_brain: BRAIN_OPS_SESSION_ID.into(),
            title: "sensor check".into(),
            goal: "inspect anomaly".into(),
            source: Some("sensor_anomaly".into()),
            ..Default::default()
        })
        .unwrap()
        .expect("first idle autonomous dispatch must enqueue");
    let dup = hub_control
        .dispatch_autonomous_directive_if_idle(CreateDirectiveInput {
            target_brain: BRAIN_OPS_SESSION_ID.into(),
            title: "duplicate check".into(),
            goal: "duplicate".into(),
            source: Some("sensor_anomaly".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(dup.is_none(), "duplicate autonomous dispatch must be skipped");

    // 2. Severity semantics: Done on autonomous background source -> Silent; WaitingDecision -> Urgent; Failed -> Normal.
    let (_, ev_done) = hub_control
        .report_directive(
            BRAIN_OPS_SESSION_ID,
            Some(&d1.id),
            DirectiveStatus::Done,
            "circuit clean",
            vec![],
            false,
        )
        .unwrap();
    assert_eq!(ev_done.severity, MainEventSeverity::Silent);

    let d2 = hub_control
        .dispatch_autonomous_directive_if_idle(CreateDirectiveInput {
            target_brain: BRAIN_OPS_SESSION_ID.into(),
            title: "fail check".into(),
            goal: "fail loudly".into(),
            source: Some("autonomy_ops_heal".into()),
            ..Default::default()
        })
        .unwrap()
        .unwrap();
    let (_, ev_fail) = hub_control
        .report_directive(
            BRAIN_OPS_SESSION_ID,
            Some(&d2.id),
            DirectiveStatus::Failed,
            "probe crashed",
            vec![],
            false,
        )
        .unwrap();
    assert_eq!(ev_fail.severity, MainEventSeverity::Normal);

    let d3 = hub_control
        .dispatch_autonomous_directive_if_idle(CreateDirectiveInput {
            target_brain: BRAIN_OPS_SESSION_ID.into(),
            title: "escalate check".into(),
            goal: "needs boss".into(),
            source: Some("autonomy_ops_heal".into()),
            ..Default::default()
        })
        .unwrap()
        .unwrap();
    let (_, ev_wait) = hub_control
        .report_directive(
            BRAIN_OPS_SESSION_ID,
            Some(&d3.id),
            DirectiveStatus::WaitingDecision,
            "needs token",
            vec![],
            false,
        )
        .unwrap();
    assert_eq!(ev_wait.severity, MainEventSeverity::Urgent);
    // Cleanly close `d3` before exercising step 3 autonomous dispatch.
    hub_control
        .cancel_directive(&d3.id, "resolved in test")
        .unwrap();

    // 3. AutonomyKernel wakeups route through DirectiveBus for both suspended L2 self-heal & long_term promotion.
    let stuck = kernel
        .jobs()
        .enqueue(EnqueueJobInput {
            agent_id: "proj-a".into(),
            lane: Some("immediate".into()),
            title: "stuck job".into(),
            prompt: "fix it".into(),
            ..Default::default()
        })
        .unwrap();
    kernel
        .jobs()
        .mark_suspended(&stuck.job.id, "same_error_loop", "sig1", "err", "out")
        .unwrap();
    kernel
        .jobs()
        .enqueue(EnqueueJobInput {
            agent_id: "proj-a".into(),
            lane: Some("long_term".into()),
            title: "long term task".into(),
            prompt: "advance".into(),
            ..Default::default()
        })
        .unwrap();

    kernel.wake_mind_ops_for_suspended().await;
    let ops_heal_dirs = hub_control.directives().list_active_directives().unwrap();
    let heal_dir = ops_heal_dirs
        .iter()
        .find(|d| d.target_brain == BRAIN_OPS_SESSION_ID && d.source == "autonomy_ops_heal")
        .cloned()
        .expect("expected brain-ops L2 self-heal directive");
    hub_control
        .cancel_directive(&heal_dir.id, "clear slot for long-term promotion test")
        .unwrap();

    kernel.wake_mind_strategy_for_long_term().await;
    let active = hub_control.directives().list_active_directives().unwrap();
    assert!(
        active
            .iter()
            .any(|d| d.target_brain == BRAIN_OPS_SESSION_ID
                && d.source == "autonomy_long_term"),
        "expected brain-ops long_term promotion directive in {active:?}"
    );
}

