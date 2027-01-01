use super::*;

#[tokio::test]
async fn http_routes_bootstrap_hub_stream_sse_and_query_hot_and_cold_stores() {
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
        runtime: runtime.clone(),
        workspace_root: dir.path().to_path_buf(),
        bus: AttentionBus::in_memory().unwrap(),
        devices: DeviceHub::in_memory().unwrap(),
        shared_db: std::sync::Arc::new(std::sync::Mutex::new(rusqlite::Connection::open_in_memory().unwrap())),
        config: ConfigStore::in_memory().unwrap(),
    });

    // 1. Cold start has ONLY intelligence-hub.
    let resp = app
        .clone()
        .oneshot(Request::get("/api/agent").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["agents"].as_array().unwrap().len(), 1);
    assert_eq!(v["agents"][0]["id"], HUB_AGENT_ID);

    // 2. Chat via SSE.
    let resp = app
        .clone()
        .oneshot(
            Request::post("/api/agent/intelligence-hub/chat")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"message":"你好智能中枢"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let sse_bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let sse_text = String::from_utf8_lossy(&sse_bytes);
    assert!(sse_text.contains("\"type\":\"turn_start\""));
    assert!(sse_text.contains("\"type\":\"done\""));

    // 3. Hub session health & capability packs endpoints work cleanly.
    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/hub/sessions")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let sess_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    // `inspect_sessions` now also reports the Hub's internal fixed-brain background
    // windows (brain-research / brain-dispatch / brain-action / brain-forge / brain-ops, bootstrap raced by design), so the
    // cold-start contract under test is: exactly ONE `main` session for intelligence-hub plus
    // only internal `background` windows — no other agents, no fork/compact sessions.
    let sessions_arr = sess_json["sessions"].as_array().unwrap();
    let main_sessions: Vec<&Value> = sessions_arr
        .iter()
        .filter(|s| s["agent_id"].as_str() == Some("intelligence-hub"))
        .filter(|s| s["session_id"].as_str() == Some("main"))
        .collect();
    assert_eq!(main_sessions.len(), 1);
    for unexpected in ["fork", "compact", "review"] {
        assert!(
            sessions_arr
                .iter()
                .all(|s| s["kind"].as_str() != Some(unexpected)),
            "cold start must not surface {unexpected} sessions: {sess_json}"
        );
    }
    assert!(
        sessions_arr
            .iter()
            .all(|s| s["agent_id"].as_str() == Some("intelligence-hub")),
        "cold start must only surface intelligence-hub sessions: {sess_json}"
    );
    assert!(
        main_sessions[0]["budget"]["total_tokens"]
            .as_u64()
            .unwrap()
            > 0
    );

    // 4. Hot memory PUT + FTS5 recall GET + live context budget inspection.
    let resp = app
        .clone()
        .oneshot(
            Request::put("/api/memories/hot")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "scope": "agent:intelligence-hub",
                        "content": "## Facts & Decisions\n- 默认后端端口 8000\n"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = app
        .clone()
        .oneshot(
            Request::get(
                "/api/agent/intelligence-hub/sessions/main/context?include_messages=true",
            )
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let ctx_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(ctx_json["budget"]["hot_memory_tokens"].as_u64().unwrap() > 0);
    assert!(ctx_json["budget"]["tools_tokens"].as_u64().unwrap() > 0);
    assert!(ctx_json["system_prompt"]
        .as_str()
        .unwrap()
        .contains("默认后端端口 8000"));
    assert!(!ctx_json["messages"].as_array().unwrap().is_empty());

    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/memories/recall?q=8000")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let rec_body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let rec_json: Value = serde_json::from_slice(&rec_body).unwrap();
    assert_eq!(rec_json["records"].as_array().unwrap().len(), 1);

    // 4b. Core Memory native HTTP CRUD (`POST /api/memories` add + supersede, `DELETE /api/memories/{id}`).
    let resp = app
        .clone()
        .oneshot(
            Request::post("/api/memories")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "scope": "agent:intelligence-hub",
                        "kind": "fact",
                        "tier": "hot",
                        "pinned": true,
                        "content": "API_CORE_MEM_V1"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v1_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(v1_json["action"], "ADD");
    let v1_id = v1_json["record"]["id"].as_str().unwrap().to_owned();

    let resp = app
        .clone()
        .oneshot(
            Request::post("/api/memories")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "scope": "agent:intelligence-hub",
                        "kind": "fact",
                        "tier": "hot",
                        "supersede_id": v1_id,
                        "content": "API_CORE_MEM_V2"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v2_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(v2_json["action"], "SUPERSEDE");
    let v2_id = v2_json["record"]["id"].as_str().unwrap().to_owned();

    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/memories/recall?q=API_CORE_MEM&include_historical=true")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let hist_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(hist_json["records"].as_array().unwrap().len(), 2);

    let resp = app
        .clone()
        .oneshot(
            Request::delete(format!("/api/memories/{v2_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let del_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(del_json["action"], "FORGET");

    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/memories/recall?q=API_CORE_MEM_V2")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let after_forget_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(after_forget_json["records"].as_array().unwrap().is_empty());

    // 4c. Conflict/similarity hints on overlapping `POST /api/memories`, plus `/stats` and `/maintenance`.
    let resp = app
        .clone()
        .oneshot(
            Request::post("/api/memories")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "scope": "agent:intelligence-hub",
                        "kind": "fact",
                        "tier": "hot",
                        "content": "gateway HTTP service listens on port 3000 in staging"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = app
        .clone()
        .oneshot(
            Request::post("/api/memories")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "scope": "agent:intelligence-hub",
                        "kind": "fact",
                        "tier": "hot",
                        "content": "gateway HTTP service now listens on port 8080 in staging"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let conflict_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        !conflict_json["similar_existing"]
            .as_array()
            .unwrap()
            .is_empty(),
        "expected similar_existing hint: {conflict_json}"
    );

    let resp = app
        .clone()
        .oneshot(
            Request::post("/api/memories/maintenance")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let maint_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(maint_json["ok"], true);
    assert!(maint_json["report"]["memory"]["wal_checkpointed"]
        .as_bool()
        .unwrap());

    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/memories/stats")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let stats_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(stats_json["ok"], true);
    assert!(stats_json["stats"]["active_hot"].as_u64().unwrap() >= 2);
    assert!(stats_json["last_maintenance"]["ran_at"].is_string());

    // 5. Cold chat_history FTS5 search.
    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/history/search?q=%E6%99%BA%E8%83%BD%E4%B8%AD%E6%9E%A2")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let hist_body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let hist_json: Value = serde_json::from_slice(&hist_body).unwrap();
    assert_eq!(hist_json["results"].as_array().unwrap().len(), 1);

    // 6. Mounted `http::llm` provider CRUD masks `api_key` on GET.
    let resp = app
        .clone()
        .oneshot(
            Request::post("/api/llm/providers")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "id": "demo-p",
                        "vendor": "openai",
                        "base_url": "https://api.example.com/v1",
                        "api_key": "sk-never-leak-this",
                        "default_protocol": "openai_responses",
                        "enabled": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/llm/providers")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let p_body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let p_text = String::from_utf8_lossy(&p_body);
    assert!(!p_text.contains("sk-never-leak-this"));
    assert!(p_text.contains("\"has_api_key\":true"));

    // 7. `/api/agent/{id}/forks` and `/api/events` SSE bus endpoints are mounted and functional.
    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/agent/intelligence-hub/forks")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let forks_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(forks_json["forks"].is_array());

    let ev_resp = app
        .clone()
        .oneshot(
            Request::get("/api/events?agent_id=intelligence-hub&session_id=main")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ev_resp.status(), StatusCode::OK);
    let ct = ev_resp
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(ct.contains("text/event-stream"));

    // Verify live SSE stream actually delivers a broadcast event frame when a new turn fires.
    let mut ev_body = ev_resp.into_body().into_data_stream();
    let chat_app = app.clone();
    tokio::spawn(async move {
        let _ = chat_app
            .oneshot(
                Request::post("/api/agent/intelligence-hub/chat")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"message":"ping sse bus"}"#))
                    .unwrap(),
            )
            .await;
    });
    let first_chunk = tokio::time::timeout(std::time::Duration::from_secs(2), ev_body.next())
        .await
        .expect("should receive SSE frame on /api/events")
        .expect("stream should yield a frame")
        .expect("frame should be ok");
    let first_text = String::from_utf8_lossy(&first_chunk);
    assert!(first_text.contains("\"agent_id\":\"intelligence-hub\""));

    // 8. TriggerMode update (`PUT /api/agent/{id}/trigger`) and Schedule CRUD routes.
    let resp = app
        .clone()
        .oneshot(
            Request::put("/api/agent/intelligence-hub/trigger")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"trigger":"proactive_pulse"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let trig_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(trig_json["agent"]["trigger"], "proactive_pulse");

    let resp = app
        .clone()
        .oneshot(
            Request::post("/api/schedules")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "agent_id": "intelligence-hub",
                        "content": "十分钟后复查部署状态",
                        "delay": { "amount": 10, "unit": "minute" },
                        "target": "main"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let sched_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let sched_id = sched_json["schedule"]["id"].as_str().unwrap().to_owned();
    assert_eq!(sched_json["schedule"]["status"], "active");

    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/agent/intelligence-hub/schedules")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let list_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(list_json["schedules"].as_array().unwrap().len(), 1);

    let resp = app
        .clone()
        .oneshot(
            Request::delete(format!("/api/schedules/{sched_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let del_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(del_json["schedule"]["status"], "cancelled");

    // 9. Meta-capability inspection routes + workbench models/files + protected hub retirement guard.
    for path in [
        "/api/capabilities/blueprints",
        "/api/capabilities/mcp",
        "/api/hub/direct-links",
        "/api/agent/models",
        "/api/files?path=",
    ] {
        let resp = app
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "GET {path} failed");
    }

    // Verify workspace file traversal is strictly blocked.
    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/files/preview?path=../../etc/passwd")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    let resp = app
        .clone()
        .oneshot(
            Request::delete("/api/agent/intelligence-hub")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);

    // 10. HTTP MCP Bridge thin adapter (`POST /api/mcp/intelligence-hub`) delegates cleanly to core.
    runtime.configure_mcp_bridge("http://127.0.0.1:8100", "http-bridge-secret");
    let unauth_mcp = app
        .clone()
        .oneshot(
            Request::post("/api/mcp/intelligence-hub")
                .header("content-type", "application/json")
                .header("authorization", "Bearer wrong")
                .body(Body::from(
                    json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth_mcp.status(), StatusCode::UNAUTHORIZED);

    let ok_mcp = app
        .clone()
        .oneshot(
            Request::post("/api/mcp/intelligence-hub")
                .header("content-type", "application/json")
                .header("authorization", "Bearer http-bridge-secret")
                .body(Body::from(
                    json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_mcp.status(), StatusCode::OK);
    let mcp_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(ok_mcp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    // `tools/list` stays short (`memory_recall`, `memory_write`, `schedule`, `mcp_call`);
    // hub control tools (`hub_overview`, `agent_foundry`, ...) are disclosed via `mcp_call(list_host)`.
    let advertised_names: Vec<&str> = mcp_json["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(
        advertised_names,
        vec!["memory_recall", "memory_write", "schedule", "mcp_call"],
        "MCP tools/list must advertise the compact catalog: {mcp_json}"
    );
    let host_catalog = app
        .clone()
        .oneshot(
            Request::post("/api/mcp/intelligence-hub")
                .header("content-type", "application/json")
                .header("authorization", "Bearer http-bridge-secret")
                .body(Body::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 3,
                        "method": "tools/call",
                        "params": { "name": "mcp_call", "arguments": { "action": "list_host" } }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(host_catalog.status(), StatusCode::OK);
    let host_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(host_catalog.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let host_text = host_json["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("");
    assert!(
        host_text.contains("hub_overview") && host_text.contains("agent_foundry"),
        "mcp_call(list_host) must disclose hub control tools: {host_text}"
    );

    // 11. Structured session Trace timeline & sanitized Replay bundle endpoints.
    let trace_resp = app
        .clone()
        .oneshot(
            Request::get("/api/agent/intelligence-hub/sessions/main/trace?limit=50")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(trace_resp.status(), StatusCode::OK);
    let trace_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(trace_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(trace_json["summary"]["turn_count"].as_u64().unwrap_or(0) >= 1);
    assert!(!trace_json["spans"].as_array().unwrap().is_empty());

    let replay_resp = app
        .clone()
        .oneshot(
            Request::post("/api/agent/intelligence-hub/sessions/main/export-replay")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replay_resp.status(), StatusCode::OK);
    let replay_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(replay_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(replay_json["schema_version"], 1);
    assert!(replay_json["suggested_grader"]["require_zero_leak"]
        .as_bool()
        .unwrap());

    // 12. /health env field, /api/system/trace-diagnose, and create_agent system_prompt persistence.
    let health_resp = app
        .clone()
        .oneshot(Request::get("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(health_resp.status(), StatusCode::OK);
    let health_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(health_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(health_json["env"].as_str().is_some());

    let diag_resp = app
        .clone()
        .oneshot(
            Request::get("/api/system/trace-diagnose?days=7&limit=10")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(diag_resp.status(), StatusCode::OK);
    let diag_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(diag_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(diag_json["ok"], true);
    assert!(diag_json["diagnose"]["total_turns"].as_u64().unwrap_or(0) >= 1);

    let create_resp = app
        .clone()
        .oneshot(
            Request::post("/api/agent")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "id": "prompted-agent",
                        "name": "Prompted",
                        "collab_peers": ["intelligence-hub", "prompted-agent", " intelligence-hub "],
                        "system_prompt": "Always verify before promote."
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::OK);
    let created_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(create_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        created_json["agent"]["system_prompt"].as_str(),
        Some("Always verify before promote.")
    );
    assert_eq!(
        created_json["agent"]["collab_peers"],
        json!(["intelligence-hub"])
    );

    let empow_resp = app
        .clone()
        .oneshot(
            Request::post("/api/agent/prompted-agent/empowerment")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "collab_peers": ["peer-a", "prompted-agent"],
                        "system_prompt": "Updated mentor prompt"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(empow_resp.status(), StatusCode::OK);
    let empow_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(empow_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(empow_json["agent"]["collab_peers"], json!(["peer-a"]));
    assert_eq!(
        empow_json["agent"]["system_prompt"].as_str(),
        Some("Updated mentor prompt")
    );
}

