use super::*;

#[tokio::test]
async fn runtime_drain_endpoint_toggles_draining_and_reflects_in_status() {
    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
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
    );
    let app = router(AppState {
        llm,
        runtime,
        workspace_root: dir.path().to_path_buf(),
        bus: AttentionBus::in_memory().unwrap(),
        devices: DeviceHub::in_memory().unwrap(),
        shared_db: std::sync::Arc::new(std::sync::Mutex::new(rusqlite::Connection::open_in_memory().unwrap())),
        config: ConfigStore::in_memory().unwrap(),
    });

    let initial = oneshot_json(
        &app,
        Request::get("/api/runtime/status")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(initial["ok"], true);
    assert_eq!(initial["status"]["draining"], false);

    let drained = oneshot_json(
        &app,
        Request::post("/api/runtime/drain")
            .header("content-type", "application/json")
            .body(Body::from(json!({"draining": true}).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(drained["ok"], true);
    assert_eq!(drained["status"]["draining"], true);

    let status_after_drain = oneshot_json(
        &app,
        Request::get("/api/runtime/status")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status_after_drain["status"]["draining"], true);

    let resumed = oneshot_json(
        &app,
        Request::post("/api/runtime/drain")
            .header("content-type", "application/json")
            .body(Body::from(json!({"draining": false}).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(resumed["ok"], true);
    assert_eq!(resumed["status"]["draining"], false);

    let status_after_resume = oneshot_json(
        &app,
        Request::get("/api/runtime/status")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status_after_resume["status"]["draining"], false);
}

#[tokio::test]
async fn agent_empowerment_sets_lists_gets_and_clears_nickname() {
    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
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
    );
    let app = router(AppState {
        llm,
        runtime,
        workspace_root: dir.path().to_path_buf(),
        bus: AttentionBus::in_memory().unwrap(),
        devices: DeviceHub::in_memory().unwrap(),
        shared_db: std::sync::Arc::new(std::sync::Mutex::new(rusqlite::Connection::open_in_memory().unwrap())),
        config: ConfigStore::in_memory().unwrap(),
    });

    let updated = oneshot_json(
        &app,
        Request::post("/api/agent/intelligence-hub/empowerment")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "nickname": "  阿墨\n总管  " }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(updated["ok"], true);
    assert_eq!(updated["agent"]["name"], "智能中枢");
    assert_eq!(updated["agent"]["nickname"], "阿墨 总管");

    let listed = oneshot_json(
        &app,
        Request::get("/api/agent").body(Body::empty()).unwrap(),
    )
    .await;
    let hub_listed = listed["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "intelligence-hub")
        .unwrap();
    assert_eq!(hub_listed["nickname"], "阿墨 总管");

    let fetched = oneshot_json(
        &app,
        Request::get("/api/agent/intelligence-hub")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(fetched["agent"]["nickname"], "阿墨 总管");

    // Omitting `nickname` during unrelated empowerment updates preserves it.
    let ws_only = oneshot_json(
        &app,
        Request::post("/api/agent/intelligence-hub/empowerment")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "description": "updated desc" }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(ws_only["agent"]["nickname"], "阿墨 总管");

    // Sending empty string clears `nickname` cleanly back to absent/null while keeping `name`.
    let cleared = oneshot_json(
        &app,
        Request::post("/api/agent/intelligence-hub/empowerment")
            .header("content-type", "application/json")
            .body(Body::from(json!({ "nickname": "   " }).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(cleared["ok"], true);
    assert_eq!(cleared["agent"]["name"], "智能中枢");
    assert!(cleared["agent"].get("nickname").is_none());
}

#[tokio::test]
async fn agent_avatar_upload_serve_and_reset_roundtrip() {
    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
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
    );
    let app = router(AppState {
        llm,
        runtime,
        workspace_root: dir.path().to_path_buf(),
        bus: AttentionBus::in_memory().unwrap(),
        devices: DeviceHub::in_memory().unwrap(),
        shared_db: std::sync::Arc::new(std::sync::Mutex::new(rusqlite::Connection::open_in_memory().unwrap())),
        config: ConfigStore::in_memory().unwrap(),
    });
    // 1x1 transparent PNG
    let png_bytes: Vec<u8> = vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
        0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
        0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78,
        0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
        0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    // Reject non-image SVG/HTML payload
    let bad_resp = app
        .clone()
        .oneshot(
            Request::post("/api/agent/intelligence-hub/avatar")
                .header("content-type", "image/svg+xml")
                .body(Body::from("<svg></svg>"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

    // Upload valid PNG
    let uploaded = oneshot_json(
        &app,
        Request::post("/api/agent/intelligence-hub/avatar")
            .header("content-type", "image/png")
            .body(Body::from(png_bytes.clone()))
            .unwrap(),
    )
    .await;
    assert_eq!(uploaded["ok"], true);
    let url = uploaded["avatar_url"].as_str().unwrap().to_owned();
    assert!(url.starts_with("/api/agent/intelligence-hub/avatar?v="));
    assert_eq!(uploaded["agent"]["avatar_url"], url);

    // Serve uploaded image
    let img_resp = app
        .clone()
        .oneshot(Request::get(&url).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(img_resp.status(), StatusCode::OK);
    assert_eq!(
        img_resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "image/png"
    );
    let served = axum::body::to_bytes(img_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(served.as_ref(), png_bytes.as_slice());

    // Listed & fetched agent both expose avatar_url
    let listed = oneshot_json(
        &app,
        Request::get("/api/agent").body(Body::empty()).unwrap(),
    )
    .await;
    let hub_listed = listed["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "intelligence-hub")
        .unwrap();
    assert_eq!(hub_listed["avatar_url"], url);

    // Delete resets to default
    let deleted = oneshot_json(
        &app,
        Request::delete("/api/agent/intelligence-hub/avatar")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(deleted["ok"], true);
    assert!(deleted["avatar_url"].is_null());
    assert!(deleted["agent"].get("avatar_url").is_none());

    let missing = app
        .clone()
        .oneshot(
            Request::get("/api/agent/intelligence-hub/avatar")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn http_hub_five_brains_directive_bus_routes_and_consumer_main_tools() {
    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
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
    let shared_db = crate::domain::open_shared_in_memory().unwrap();
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    runtime.register_tool_provider(bus.tool_provider());

    let app = router(AppState {
        llm,
        runtime: runtime.clone(),
        workspace_root: dir.path().to_path_buf(),
        bus,
        devices: DeviceHub::in_memory().unwrap(),
        shared_db,
        config: ConfigStore::in_memory().unwrap(),
    });

    // Wait briefly for fixed brain bootstrap task.
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;

    // 1. Single-Brain v5 ConsumerApp Hub Front Desk exposes ONLY the 7 ultra-thin reception tools.
    let ctx = oneshot_json(
        &app,
        Request::get("/api/agent/intelligence-hub/sessions/main/context")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let mut tool_names: Vec<String> = ctx["tool_names"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(ToOwned::to_owned))
        .collect();
    tool_names.sort();
    assert_eq!(
        tool_names,
        vec![
            "ask_choice",
            "decision_resolve",
            "dispatch_work",
            "hub_briefing",
            "hub_companion",
            "memory_recall",
            "shared_memory",
        ]
    );

    // 2. GET /api/hub/brains surfaces `brain-ops` plus fork/shared-memory observability fields.
    let brains_resp = oneshot_json(
        &app,
        Request::get("/api/hub/brains").body(Body::empty()).unwrap(),
    )
    .await;
    let brain_ids: Vec<&str> = brains_resp["brains"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["session_id"].as_str())
        .collect();
    assert_eq!(brain_ids, vec!["brain-ops"]);
    assert!(brains_resp["forks"].is_array());
    assert!(brains_resp["recent_merges"].is_array());
    assert!(brains_resp["shared_facts"].is_array());
    assert!(brains_resp["unconsolidated_merges"].is_number());

    // 3. POST /api/hub/directives creates queued directive; GET lists it; cancel marks cancelled.
    let created_resp = app
        .clone()
        .oneshot(
            Request::post("/api/hub/directives")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "target_brain": "brain-ops",
                        "title": "调研路由模块",
                        "goal": "只读核查入口",
                        "priority": 80
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created_resp.status(), StatusCode::CREATED);
    let created: Value = serde_json::from_slice(
        &axum::body::to_bytes(created_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(created["ok"], true);
    let dir_id = created["directive"]["id"].as_str().unwrap().to_owned();
    assert_eq!(created["directive"]["target_brain"], "brain-ops");

    let listed = oneshot_json(
        &app,
        Request::get("/api/hub/directives?brain=brain-ops")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert!(listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["id"].as_str() == Some(&dir_id)));

    let cancelled = oneshot_json(
        &app,
        Request::post(&format!("/api/hub/directives/{dir_id}/cancel"))
            .header("content-type", "application/json")
            .body(Body::from(json!({"reason": "test stop"}).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(cancelled["ok"], true);

    let stopped = oneshot_json(
        &app,
        Request::post("/api/hub/brains/brain-ops/stop")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(stopped["ok"], true);
    assert_eq!(stopped["brain_id"], "brain-ops");

    let stopped_fork = oneshot_json(
        &app,
        Request::post("/api/hub/brains/fork-test/stop")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(stopped_fork["ok"], true);
    assert_eq!(stopped_fork["kind"], "fork");
    assert_eq!(stopped_fork["brain_id"], "fork-test");

    let inbox = oneshot_json(
        &app,
        Request::get("/api/hub/inbox").body(Body::empty()).unwrap(),
    )
    .await;
    assert!(inbox["items"].is_array());
}

#[tokio::test]
async fn hub_directive_bus_runs_dispatch_report_and_coalesces_main_digest_end_to_end() {
    use tokio::sync::Notify;

    struct BrainBusLlm {
        digest_done: Arc<Notify>,
    }

    #[async_trait]
    impl LlmClient for BrainBusLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            let last = req.messages.last().unwrap();

            if sid == "main" && last.content.contains("[事件 · 执行脑回报汇总]") {
                assert!(last.content.contains("已完成调研：路由入口正常"));
                self.digest_done.notify_one();
                return Ok(CompletionResponse {
                    id: "main-digested".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "调研结果回来了：路由入口一切正常。".into(),
                    ..Default::default()
                });
            }

            if sid == "brain-ops" && req.messages.iter().any(|m| m.content.contains("核查路由入口"))
            {
                if last.role == crate::llm::MessageRole::Tool {
                    return Ok(CompletionResponse {
                        id: "ops-done".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "已向主脑提交结构化汇报。".into(),
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "ops-report".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![crate::llm::ToolCall {
                        id: "tc-report".into(),
                        name: "directive_report".into(),
                        arguments: json!({
                            "status": "done",
                            "summary": "已完成调研：路由入口正常",
                            "artifacts": ["src/http/mod.rs"],
                            "urgent": true
                        }),
                    }],
                    ..Default::default()
                });
            }

            Ok(CompletionResponse {
                id: "direct-brain".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "直接与执行脑对话完成。".into(),
                ..Default::default()
            })
        }
    }

    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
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
    let digest_done = Arc::new(Notify::new());
    let runtime = Runtime::with_custom_client(
        Arc::new(BrainBusLlm {
            digest_done: digest_done.clone(),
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
    runtime.register_tool_provider(bus.tool_provider());

    let app = router(AppState {
        llm,
        runtime: runtime.clone(),
        workspace_root: dir.path().to_path_buf(),
        bus,
        devices: DeviceHub::in_memory().unwrap(),
        shared_db,
        config: ConfigStore::in_memory().unwrap(),
    });

    // 1. User directly chats in brain-ops first -> silent UserBrainChat event recorded without interrupting main.
    runtime
        .sessions()
        .load_or_create_hub_mind(HUB_AGENT_ID, crate::domain::BRAIN_OPS_SESSION_ID)
        .await
        .unwrap();
    runtime
        .run_turn(
            crate::runtime::TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: crate::domain::BRAIN_OPS_SESSION_ID.into(),
                message: "在运维脑里直接问一句".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let silent_inbox = oneshot_json(
        &app,
        Request::get("/api/hub/inbox?include_silent=true")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert!(silent_inbox["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "user_brain_chat" && e["severity"] == "silent"));

    // 2. Directive dispatched via POST /api/hub/directives -> bus runs brain-ops ->
    //    brain-ops calls directive_report -> main coalesces & digests report!
    let created_resp = app
        .clone()
        .oneshot(
            Request::post("/api/hub/directives")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "target_brain": "brain-ops",
                        "title": "核查路由入口",
                        "goal": "确认路由逻辑正常",
                        "priority": 80,
                        "source": "main"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created_resp.status(), StatusCode::CREATED);

    tokio::time::timeout(std::time::Duration::from_secs(5), digest_done.notified())
        .await
        .expect("main must digest execution brain report");
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

    let dirs = oneshot_json(
        &app,
        Request::get("/api/hub/directives?brain=brain-ops")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(dirs["items"][0]["status"], "done");
    assert_eq!(dirs["items"][0]["result_summary"], "已完成调研：路由入口正常");

    let main_sess = runtime.sessions().get(HUB_AGENT_ID, "main").await.unwrap();
    assert!(main_sess
        .entries
        .iter()
        .any(|e| e.content.contains("调研结果回来了：路由入口一切正常。")));
}

#[test]
fn merge_mesh_client_deduplicates_online_native_by_mesh_id_and_normalized_name() {
    let mut clients = vec![
        json!({
            "id": "c5334b5dcb37a25ea89502be60865bc67a2aca2b22f66124dc7d9d919311ae18",
            "name": "DESKTOP-SK8HL3A 桌面端",
            "os": "windows",
            "online": true,
            "mesh_node_id": "c5334b5dcb37a25ea89502be60865bc67a2aca2b22f66124dc7d9d919311ae18",
            "acp_agents": [{"id": "codex", "available": true}],
            "source": "native"
        }),
        json!({
            "id": "69ecf875-ae1a-4681-9cfb-ecce3214f2ba",
            "name": "workstation",
            "os": "linux",
            "online": true,
            "mesh_node_id": null,
            "acp_agents": [{"id": "codex", "available": true}],
            "source": "native"
        }),
    ];

    merge_mesh_client_into_clients(
        &mut clients,
        json!({
            "id": "mesh:c5334b5dcb37a25ea89502be60865bc67a2aca2b22f66124dc7d9d919311ae18",
            "name": "DESKTOP-SK8HL3A",
            "os": "windows",
            "online": true,
            "mesh_node_id": "c5334b5dcb37a25ea89502be60865bc67a2aca2b22f66124dc7d9d919311ae18",
            "acp_agents": [{"id": "codex", "available": true}],
            "source": "mesh"
        }),
        None,
    );
    merge_mesh_client_into_clients(
        &mut clients,
        json!({
            "id": "mesh:a52e12ffa597b2806410baf880ae82aeaf43f3558c81c67fcc27ed068e397e62",
            "name": "workstation",
            "os": "linux",
            "online": true,
            "mesh_node_id": "a52e12ffa597b2806410baf880ae82aeaf43f3558c81c67fcc27ed068e397e62",
            "acp_agents": [{"id": "codex", "available": true}],
            "source": "mesh"
        }),
        None,
    );
    merge_mesh_client_into_clients(
        &mut clients,
        json!({
            "id": "mesh:standalone123456",
            "name": "remote-box",
            "os": "linux",
            "online": true,
            "mesh_node_id": "standalone123456",
            "acp_agents": [{"id": "claude", "available": true}],
            "source": "mesh"
        }),
        None,
    );

    assert_eq!(clients.len(), 3);
    assert_eq!(
        clients[1]["mesh_node_id"].as_str(),
        Some("a52e12ffa597b2806410baf880ae82aeaf43f3558c81c67fcc27ed068e397e62")
    );
    assert_eq!(clients[2]["id"].as_str(), Some("mesh:standalone123456"));
}

#[test]
fn merge_mesh_client_promotes_mesh_row_when_native_lacks_acp() {
    let mut clients = vec![json!({
        "id": "dev-no-acp",
        "name": "WORK-M",
        "os": "windows",
        "online": true,
        "hands": true,
        "mesh_node_id": null,
        "acp_agents": [],
        "source": "native"
    })];

    merge_mesh_client_into_clients(
        &mut clients,
        json!({
            "id": "mesh:0c88b1732535b3db77e0668022150c94cd9f0fca4b5b4250bed2f872e812c4b2",
            "name": "WORK-M",
            "os": "windows",
            "online": true,
            "hands": true,
            "mesh_node_id": "0c88b1732535b3db77e0668022150c94cd9f0fca4b5b4250bed2f872e812c4b2",
            "acp_agents": [{"id": "codex", "available": true}],
            "source": "mesh"
        }),
        None,
    );

    assert_eq!(clients.len(), 1);
    assert_eq!(
        clients[0]["id"].as_str(),
        Some("mesh:0c88b1732535b3db77e0668022150c94cd9f0fca4b5b4250bed2f872e812c4b2")
    );
}
