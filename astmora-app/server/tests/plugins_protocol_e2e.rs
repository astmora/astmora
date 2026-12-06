use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use axum::{
    body::Body,
    http::{HeaderMap, Request, StatusCode},
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use tempfile::tempdir;
use tower::util::ServiceExt;

use astmora_server::{
    browser::BrowserManager,
    bus::AttentionBus,
    capability::{list_mcp_servers, CapabilityRegistry},
    config::ConfigStore,
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, CollabStore, CredentialStore, DataPaths,
        HubTaskStore, ScheduleStore, SessionStore, HUB_AGENT_ID,
    },
    http::{router_with_extensions, AppState},
    issues::WorkIssueStore,
    llm::{LlmHub, LlmStore},
    memory::MemoryStore,
    moralink::MoraLinkBridge,
    runtime::{AssembleOptions, CompactPolicy, Runtime, RuntimeMode},
};

async fn spawn_mock_external_plugin_service(
    expected_token: String,
    manifest_rev: Arc<AtomicUsize>,
) -> (String, tokio::task::JoinHandle<()>) {
    let tok = expected_token.clone();
    let app = Router::new()
        .route(
            "/.well-known/astmora-plugin.json",
            get(move || {
                let rev = manifest_rev.clone();
                async move {
                    let cur = rev.load(Ordering::Relaxed);
                    let version = if cur == 0 { "1.2.0" } else { "1.3.0" };
                    let hint = if cur == 0 {
                        "涉及生产服务器与数据库运维时优先使用 MoraOps 审计工具。"
                    } else {
                        "涉及生产服务器、数据库与容器巡检时优先使用 MoraOps v2 审计工具。"
                    };
                    Json(json!({
                        "schema_version": 1,
                        "id": "moraops-demo",
                        "name": "MoraOps 基础设施运维插件",
                        "version": version,
                        "category": "operations",
                        "description": "统一纳管 SSH 主机、数据库与 Docker 容器集群。",
                        "health_url": "/health",
                        "mcp_url": "/mcp",
                        "auth_type": "bearer",
                        "capabilities": ["tools", "guard"],
                        "prompt_hint": hint
                    }))
                }
            }),
        )
        .route(
            "/health",
            get(move |headers: HeaderMap| {
                let expected = tok.clone();
                async move {
                    let supplied = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.strip_prefix("Bearer "))
                        .unwrap_or("");
                    if supplied != expected {
                        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "unauthorized" })));
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "ok": true,
                            "summary": "已接入 4 台生产主机 · 审计正常"
                        })),
                    )
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), handle)
}

async fn json_request(app: &Router, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let req_body = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(b.to_string())
    } else {
        Body::empty()
    };
    let resp = app.clone().oneshot(builder.body(req_body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let val: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, val)
}

#[tokio::test]
async fn unified_plugin_protocol_manages_external_manifest_plugins_with_isolation() {
    let tmp = tempdir().unwrap();
    let workspace_root = tmp.path().join("workspace");
    let data_dir = tmp.path().join("data");
    let db_path = data_dir.join("astmora.db");
    std::fs::create_dir_all(&workspace_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let manifest_rev = Arc::new(AtomicUsize::new(0));
    let (ext_url, ext_handle) =
        spawn_mock_external_plugin_service("ops-secret-42".into(), manifest_rev.clone()).await;

    let paths = DataPaths::new(data_dir.clone(), db_path);
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();
    let config = ConfigStore::from_shared(shared_db.clone()).unwrap();
    let credentials = CredentialStore::from_shared(paths.data_dir(), shared_db.clone()).unwrap();
    let llm_store = LlmStore::from_shared(shared_db.clone()).unwrap();
    let llm = LlmHub::from_env(Some(llm_store)).unwrap();
    let agents = AgentStore::new(paths.clone());
    let hub = agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let hub_session = sessions.load_or_create_main(&hub.id).await.unwrap();
    let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let schedules = ScheduleStore::from_shared(shared_db.clone()).unwrap();
    let collab = CollabStore::from_shared(shared_db.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared_db.clone()).unwrap();
    let issues = WorkIssueStore::from_shared(shared_db).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace_root);

    let runtime = Runtime::from_llm_hub(
        &llm,
        agents,
        sessions,
        archive,
        memory,
        tasks,
        schedules,
        collab,
        capabilities,
        CompactPolicy::default(),
        &workspace_root,
    )
    .with_credentials(credentials.clone())
    .with_runtime_mode(RuntimeMode::ConsumerApp);

    let browser_mgr = BrowserManager::new(data_dir);
    let moralink = MoraLinkBridge::new_isolated(credentials.clone(), config.clone());

    let app = router_with_extensions(
        AppState {
            llm,
            runtime: runtime.clone(),
            workspace_root,
            bus,
            devices,
            issues,
            config,
        },
        browser_mgr,
        moralink,
    );

    // 1. Minimal kernel starts with only the 2 official non-removable built-in plugins
    //    (`moralink-device`, `moralink-ops`, all disabled by default;
    //    Library is now a native first-class subsystem of `astmora-server`, not a plugin;
    //    internal kernel packs `session-compact`, `moralink` never leak into plugins).
    let (code, list_resp) = json_request(&app, "GET", "/api/plugins", None).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(list_resp["schema_version"], json!(1));
    assert_eq!(list_resp["summary"]["total"], json!(2));
    assert_eq!(list_resp["summary"]["enabled"], json!(0));
    let listed = list_resp["plugins"].as_array().unwrap();
    assert_eq!(listed.len(), 2, "expected 2 builtin plugins: {listed:?}");
    for expected_id in ["moralink-device", "moralink-ops"] {
        let rec = listed
            .iter()
            .find(|p| p["manifest"]["id"] == expected_id)
            .unwrap_or_else(|| panic!("missing builtin plugin `{expected_id}`: {listed:?}"));
        assert_eq!(rec["manifest"]["origin"], json!("builtin"));
        assert_eq!(rec["manifest"]["removable"], json!(false));
        assert_eq!(rec["status"]["enabled"], json!(false));
        assert_eq!(rec["status"]["detected"], json!(false));
        assert_eq!(rec["status"]["quick_enable_supported"], json!(false));
    }
    assert!(!runtime.capability_plugin_enabled());

    let (trn_code, _) = json_request(&app, "GET", "/api/training/status", None).await;
    assert_eq!(trn_code, StatusCode::NOT_FOUND);

    // 2. Register external plugin via /.well-known/astmora-plugin.json (defaults to disabled, flat model).
    let (reg_code, reg_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/external",
        Some(json!({ "url": ext_url })),
    )
    .await;
    assert_eq!(reg_code, StatusCode::CREATED, "register failed: {reg_resp}");
    assert_eq!(reg_resp["plugin"]["manifest"]["id"], json!("moraops-demo"));
    assert_eq!(reg_resp["plugin"]["manifest"]["removable"], json!(true));
    assert!(reg_resp["plugin"]["manifest"].get("kind").is_none());
    assert_eq!(reg_resp["plugin"]["status"]["enabled"], json!(false));

    // When disabled, prompt_hint must NOT leak into Hub system prompt.
    let hub_cfg = runtime.agents().get(HUB_AGENT_ID).unwrap();
    let ctx_before = runtime
        .context()
        .assemble(&hub_cfg, &hub_session, AssembleOptions::default())
        .unwrap();
    assert!(!ctx_before.messages[0].content.contains("MoraOps 审计工具"));

    // 3. Enable external plugin with secret bearer token -> Vault encrypted, MCP synced, secret never echoed.
    let (ext_on_code, ext_on) = json_request(
        &app,
        "PUT",
        "/api/plugins/moraops-demo/config",
        Some(json!({
            "enabled": true,
            "values": {
                "access_token": "ops-secret-42"
            }
        })),
    )
    .await;
    assert_eq!(ext_on_code, StatusCode::OK, "ext enable failed: {ext_on}");
    assert_eq!(ext_on["plugin"]["status"]["enabled"], json!(true));
    assert_eq!(ext_on["plugin"]["status"]["connected"], json!(true));
    assert_eq!(ext_on["plugin"]["status"]["credential_saved"], json!(true));
    assert_eq!(
        ext_on["plugin"]["status"]["summary"],
        json!("已接入 4 台生产主机 · 审计正常")
    );
    assert!(
        ext_on["plugin"]["status"]["config_values"].get("access_token").is_none(),
        "secret token must never be echoed in config_values"
    );

    // MCP server binding created and enabled on disk.
    let mcp_list = list_mcp_servers(runtime.agents().paths()).unwrap();
    assert!(mcp_list.iter().any(|m| m.id == "plugin-moraops-demo" && m.enabled));

    // Per-agent isolation: before explicitly mounting `moraops-demo` on the agent, it sees
    // NEITHER the plugin's prompt_hint NOR its MCP tool, AND cannot resolve its Vault credential!
    let ctx_unmounted = runtime
        .context()
        .assemble(&hub_cfg, &hub_session, AssembleOptions::default())
        .unwrap();
    assert!(!ctx_unmounted.messages[0].content.contains("MoraOps 审计工具"));
    assert!(!ctx_unmounted.messages[0].content.contains("plugin-moraops-demo"));
    assert!(
        credentials
            .resolve_for_agent("plugin-moraops-demo", &hub_cfg, true)
            .is_err(),
        "unmounted agent must not resolve plugin credential"
    );

    // Mount `moraops-demo` on the agent via empowerment -> prompt_hint, MCP, and credential immediately work!
    let (mount_code, _) = json_request(
        &app,
        "POST",
        &format!("/api/agent/{HUB_AGENT_ID}/empowerment"),
        Some(json!({ "plugins": ["moraops-demo"] })),
    )
    .await;
    assert_eq!(mount_code, StatusCode::OK);
    let hub_mounted = runtime.agents().get(HUB_AGENT_ID).unwrap();
    assert!(hub_mounted.has_plugin("moraops-demo"));

    let resolved_cred = credentials
        .resolve_for_agent("plugin-moraops-demo", &hub_mounted, true)
        .unwrap();
    assert_eq!(resolved_cred.field("access_token"), Some("ops-secret-42"));

    let ctx_after = runtime
        .context()
        .assemble(&hub_mounted, &hub_session, AssembleOptions::default())
        .unwrap();
    assert!(ctx_after.messages[0].content.contains("MoraOps 审计工具"));
    assert!(ctx_after.messages[0].content.contains("plugin-moraops-demo"));

    // 4. Refresh manifest from remote service preserves enabled state and updates prompt_hint/version.
    manifest_rev.store(1, Ordering::Relaxed);
    let (ref_code, ref_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/external/moraops-demo/refresh",
        None,
    )
    .await;
    assert_eq!(ref_code, StatusCode::OK, "refresh failed: {ref_resp}");
    assert_eq!(ref_resp["plugin"]["manifest"]["version"], json!("1.3.0"));
    assert_eq!(ref_resp["plugin"]["status"]["enabled"], json!(true));
    let ctx_refreshed = runtime
        .context()
        .assemble(&hub_mounted, &hub_session, AssembleOptions::default())
        .unwrap();
    assert!(ctx_refreshed.messages[0].content.contains("MoraOps v2 审计工具"));

    // 5. Removing external plugin cleans stored record, MCP binding, agent refs, and Vault credential.
    let (del_ext_code, _) =
        json_request(&app, "DELETE", "/api/plugins/external/moraops-demo", None).await;
    assert_eq!(del_ext_code, StatusCode::OK);
    let mcp_after = list_mcp_servers(runtime.agents().paths()).unwrap();
    assert!(!mcp_after.iter().any(|m| m.id == "plugin-moraops-demo"));
    let hub_cleaned = runtime.agents().get(HUB_AGENT_ID).unwrap();
    assert!(!hub_cleaned.has_plugin("moraops-demo"));
    assert!(
        credentials.get_view("plugin-moraops-demo").unwrap().is_none(),
        "removing plugin must clean up orphan vault credential"
    );

    // 6. Skill plugin CRUD + detail (`skill_body`) + runtime disable gate (`disabled_plugins`).
    let (sk_code, sk_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/skill",
        Some(json!({
            "id": "custom-sql-reviewer",
            "name": "SQL 索引审计插件",
            "version": "1.0.0",
            "category": "engineering",
            "description": "检查慢查询与缺失索引。",
            "tools": ["read", "bash"],
            "body": "执行 SQL EXPLAIN 验证索引命中情况。CUSTOM_SQL_MARKER"
        })),
    )
    .await;
    assert_eq!(sk_code, StatusCode::CREATED, "skill create failed: {sk_resp}");
    assert_eq!(sk_resp["plugin"]["manifest"]["origin"], json!("custom"));
    assert_eq!(sk_resp["plugin"]["manifest"]["removable"], json!(true));
    assert!(
        sk_resp["plugin"]["skill_body"]
            .as_str()
            .unwrap_or("")
            .contains("CUSTOM_SQL_MARKER")
    );

    let (mount_sk_code, _) = json_request(
        &app,
        "POST",
        &format!("/api/agent/{HUB_AGENT_ID}/empowerment"),
        Some(json!({ "plugins": ["custom-sql-reviewer"] })),
    )
    .await;
    assert_eq!(mount_sk_code, StatusCode::OK);
    let hub_with_skill = runtime.agents().get(HUB_AGENT_ID).unwrap();
    let mut fork_session = hub_session.clone();
    fork_session.kind = astmora_server::domain::SessionKind::Fork;

    let ctx_skill_main = runtime
        .context()
        .assemble(&hub_with_skill, &hub_session, AssembleOptions::default())
        .unwrap();
    assert!(
        ctx_skill_main.messages[0].content.contains("custom-sql-reviewer")
            && ctx_skill_main.messages[0].content.contains("检查慢查询与缺失索引。"),
        "main session must receive mounted skill plugin index summary"
    );

    let ctx_skill_on = runtime
        .context()
        .assemble(&hub_with_skill, &fork_session, AssembleOptions::default())
        .unwrap();
    assert!(
        ctx_skill_on.messages[0].content.contains("CUSTOM_SQL_MARKER"),
        "fork session must inline mounted custom skill plugin body"
    );

    let (dis_code, dis_resp) = json_request(
        &app,
        "PUT",
        "/api/plugins/custom-sql-reviewer/config",
        Some(json!({ "enabled": false, "values": {} })),
    )
    .await;
    assert_eq!(dis_code, StatusCode::OK, "disable skill failed: {dis_resp}");
    assert_eq!(dis_resp["plugin"]["status"]["enabled"], json!(false));
    assert!(runtime.disabled_plugins().contains("custom-sql-reviewer"));

    let ctx_skill_off_main = runtime
        .context()
        .assemble(&hub_with_skill, &hub_session, AssembleOptions::default())
        .unwrap();
    assert!(
        !ctx_skill_off_main.messages[0].content.contains("custom-sql-reviewer"),
        "disabled skill plugin must NOT appear in main session index"
    );
    let ctx_skill_off = runtime
        .context()
        .assemble(&hub_with_skill, &fork_session, AssembleOptions::default())
        .unwrap();
    assert!(
        !ctx_skill_off.messages[0].content.contains("CUSTOM_SQL_MARKER"),
        "disabled skill plugin must NOT inject into fork prompt"
    );

    let (del_sk_code, _) =
        json_request(&app, "DELETE", "/api/plugins/custom-sql-reviewer", None).await;
    assert_eq!(del_sk_code, StatusCode::OK);
    let hub_after_sk_del = runtime.agents().get(HUB_AGENT_ID).unwrap();
    assert!(!hub_after_sk_del.has_plugin("custom-sql-reviewer"));

    // Internal kernel skills cannot be deleted via plugin endpoint.
    let (del_builtin_code, _) =
        json_request(&app, "DELETE", "/api/plugins/context-compactor", None).await;
    assert_eq!(del_builtin_code, StatusCode::BAD_REQUEST);

    // 7. Marketplace listing + zero-trust install of atomic plugin (`video-gen`) & SOP (`ops-triage`)
    //    which auto-installs missing plugin dependencies (`incident-diagnostician`, `postmortem-writer`).
    let official_repo_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../astmora-plugins");
    assert!(official_repo_dir.join("registry.json").is_file());
    let (src_code, _) = json_request(
        &app,
        "POST",
        "/api/plugins/market/sources",
        Some(json!({
            "id": "local-test-official",
            "name": "本地测试市场源",
            "location": official_repo_dir.to_string_lossy(),
            "branch": "main"
        })),
    )
    .await;
    assert_eq!(src_code, StatusCode::CREATED);

    let (mkt_code, mkt_resp) = json_request(&app, "GET", "/api/plugins/market", None).await;
    assert_eq!(mkt_code, StatusCode::OK);
    assert!(
        mkt_resp["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "video-gen" && p["source_id"] == "local-test-official")
    );
    assert!(
        mkt_resp["sops"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == "ops-triage")
    );

    let (inst_plg_code, inst_plg_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/market/install/plugin",
        Some(json!({ "source_id": "local-test-official", "id": "video-gen" })),
    )
    .await;
    assert_eq!(inst_plg_code, StatusCode::OK, "install video-gen failed: {inst_plg_resp}");
    assert_eq!(inst_plg_resp["plugin"]["manifest"]["origin"], json!("market"));

    // Save optional secret on market-installed `video-gen` -> stored in Vault, never echoed.
    let (vg_cfg_code, vg_cfg) = json_request(
        &app,
        "PUT",
        "/api/plugins/video-gen/config",
        Some(json!({
            "enabled": true,
            "values": {
                "video_gen_base_url": "https://video.example.com/v1",
                "video_gen_api_key": "vg-secret-99"
            }
        })),
    )
    .await;
    assert_eq!(vg_cfg_code, StatusCode::OK, "video-gen config failed: {vg_cfg}");
    assert_eq!(vg_cfg["plugin"]["status"]["credential_saved"], json!(true));
    assert!(vg_cfg["plugin"]["status"]["config_values"].get("video_gen_api_key").is_none());
    assert_eq!(
        vg_cfg["plugin"]["status"]["config_values"]["video_gen_base_url"],
        json!("https://video.example.com/v1")
    );

    // Install SOP `ops-triage` -> automatically installs `incident-diagnostician` and `postmortem-writer`.
    let (inst_sop_code, inst_sop) = json_request(
        &app,
        "POST",
        "/api/plugins/market/install/sop",
        Some(json!({ "source_id": "local-test-official", "id": "ops-triage" })),
    )
    .await;
    assert_eq!(inst_sop_code, StatusCode::OK, "install ops-triage failed: {inst_sop}");
    assert_eq!(inst_sop["pack"]["manifest"]["id"], json!("ops-triage"));
    let installed_deps = inst_sop["installed_plugins"].as_array().unwrap();
    assert!(installed_deps.iter().any(|x| x == "incident-diagnostician"));
    assert!(installed_deps.iter().any(|x| x == "postmortem-writer"));

    // Install migrated business SOP `coding` -> auto-installs its 9 atomic plugins including `code-lookup`.
    let (coding_code, coding_sop) = json_request(
        &app,
        "POST",
        "/api/plugins/market/install/sop",
        Some(json!({ "source_id": "local-test-official", "id": "coding" })),
    )
    .await;
    assert_eq!(coding_code, StatusCode::OK, "install coding SOP failed: {coding_sop}");
    let coding_deps = coding_sop["installed_plugins"].as_array().unwrap();
    assert!(coding_deps.iter().any(|x| x == "code-lookup"));

    let (_, list_after_market) = json_request(&app, "GET", "/api/plugins", None).await;
    assert!(list_after_market["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| {
            p["manifest"]["id"] == "code-lookup"
                && p["manifest"]["origin"] == "market"
                && p["manifest"]["sops"]
                    .as_array()
                    .is_some_and(|arr| arr.iter().any(|s| s == "coding"))
        }));

    // 8. SOP Pack CRUD (`POST /api/capabilities/packs`, `PUT`, `DELETE`).
    let (sop_create_code, sop_create) = json_request(
        &app,
        "POST",
        "/api/capabilities/packs",
        Some(json!({
            "id": "custom-triage-sop",
            "name": "自定义线上排障 SOP",
            "category": "operations",
            "description": "组合 incident-diagnostician 与 postmortem-writer 的工作流程",
            "main_plugins": ["incident-diagnostician"],
            "fork_plugins": ["postmortem-writer"],
            "sop_md": "# 排障 SOP\n1. 先止损后根因。"
        })),
    )
    .await;
    assert_eq!(sop_create_code, StatusCode::CREATED, "SOP create failed: {sop_create}");
    assert_eq!(sop_create["pack"]["skills"].as_array().unwrap().len(), 2);

    let (sop_del_code, _) =
        json_request(&app, "DELETE", "/api/capabilities/packs/custom-triage-sop", None).await;
    assert_eq!(sop_del_code, StatusCode::OK);

    ext_handle.abort();
}
