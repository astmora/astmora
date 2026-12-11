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
    llm::{LlmHub, LlmStore},
    memory::MemoryStore,
    moralink::MoraLinkBridge,
    runtime::{AssembleOptions, CompactPolicy, Runtime, RuntimeMode},
};

/// Builds a minimal local marketplace repo whose `rollback-demo` plugin has
/// two published versions (1.0.0 and 2.0.0), so version pinning / rollback /
/// tamper-rejection can be exercised end-to-end without the real registry.
async fn build_two_version_market_repo(root: &std::path::Path) {
    let write_skill = |version: &str, name: &str| -> (String, String) {
        let dir = root.join(format!("plugins/rollback-demo/{version}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("PLUGIN.yaml"),
            format!(
                "schema_version: 2\nid: rollback-demo\nname: {name}\nversion: {version}\ncategory: engineering\ndescription: 回滚演示插件 {version}\ncapabilities:\n- prompt\n"
            ),
        )
        .unwrap();
        let skill = format!(
            "---\nid: rollback-demo\nname: {name}\nversion: {version}\ndescription: 回滚演示插件 {version}\ncapabilities:\n  - prompt\n---\n\n# 回滚演示插件 {version}\n\n当前版本：{version}。\n"
        );
        std::fs::write(dir.join("SKILL.md"), skill).unwrap();
        let tree_sha = astmora_server::capability::compute_tree_sha256(&dir).unwrap();
        (format!("plugins/rollback-demo/{version}"), tree_sha)
    };

    let (path_100, sha_100) = write_skill("1.0.0", "回滚演示插件");
    let (path_200, sha_200) = write_skill("2.0.0", "回滚演示插件");

    let registry = json!({
        "schema_version": 2,
        "repo_name": "rollback-demo-repo",
        "tap_name": "回滚演示源",
        "repo_url": "http://localhost/rollback",
        "generated_at": "2026-12-07T00:00:00Z",
        "plugins": {
            "rollback-demo": {
                "name": "回滚演示插件",
                "latest": "2.0.0",
                "category": "engineering",
                "description": "两个版本的演示插件",
                "versions": {
                    "1.0.0": { "path": path_100, "tree_sha256": sha_100 },
                    "2.0.0": { "path": path_200, "tree_sha256": sha_200 }
                }
            }
        },
        "blueprints": {}
    });
    std::fs::write(
        root.join("registry.json"),
        serde_json::to_vec_pretty(&registry).unwrap(),
    )
    .unwrap();
}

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
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": "unauthorized" })),
                        );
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

async fn json_request(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let req_body = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(b.to_string())
    } else {
        Body::empty()
    };
    let resp = app
        .clone()
        .oneshot(builder.body(req_body).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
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
    let shared_db_state = shared_db;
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
            shared_db: shared_db_state,
            config,
        },
        browser_mgr,
        moralink,
    );

    // 1. Minimal kernel starts with 3 disabled official non-removable built-in plugins
    //    (`moralink-device`, `moralink-ops`, `wecom-aibot`) plus the auto-enabled
    //    built-in HTML UI plugin `project-board` from `astmora-core/capabilities/plugins`.
    //    (Library is now a native first-class subsystem of `astmora-server`, not a plugin;
    //    internal kernel packs `session-compact`, `moralink` never leak into plugins).
    let (code, list_resp) = json_request(&app, "GET", "/api/plugins", None).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(list_resp["schema_version"], json!(1));
    assert_eq!(list_resp["summary"]["total"], json!(4));
    assert_eq!(list_resp["summary"]["enabled"], json!(1));
    let listed = list_resp["plugins"].as_array().unwrap();
    assert_eq!(listed.len(), 4, "expected 4 builtin plugins: {listed:?}");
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
    let wecom_rec = listed
        .iter()
        .find(|p| p["manifest"]["id"] == "wecom-aibot")
        .expect("missing builtin plugin `wecom-aibot`");
    assert_eq!(wecom_rec["manifest"]["origin"], json!("builtin"));
    assert_eq!(wecom_rec["manifest"]["removable"], json!(false));
    assert_eq!(wecom_rec["status"]["enabled"], json!(false));

    let board_rec = listed
        .iter()
        .find(|p| p["manifest"]["id"] == "project-board")
        .expect("missing builtin plugin `project-board`");
    assert_eq!(board_rec["manifest"]["origin"], json!("builtin"));
    assert_eq!(board_rec["manifest"]["removable"], json!(false));
    assert_eq!(board_rec["manifest"]["has_bundled_ui"], json!(true));
    assert_eq!(board_rec["status"]["enabled"], json!(true));
    let (board_ui_code, board_ui_resp) =
        json_request(&app, "GET", "/api/plugins/project-board/ui", None).await;
    assert_eq!(board_ui_code, StatusCode::OK);
    assert!(board_ui_resp["html"]
        .as_str()
        .unwrap_or("")
        .contains("项目看板"));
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
        ext_on["plugin"]["status"]["config_values"]
            .get("access_token")
            .is_none(),
        "secret token must never be echoed in config_values"
    );

    // MCP server binding created and enabled on disk.
    let mcp_list = list_mcp_servers(runtime.agents().paths()).unwrap();
    assert!(mcp_list
        .iter()
        .any(|m| m.id == "plugin-moraops-demo" && m.enabled));

    // Per-agent isolation: before explicitly mounting `moraops-demo` on the agent, it sees
    // NEITHER the plugin's prompt_hint NOR its MCP tool, AND cannot resolve its Vault credential!
    let ctx_unmounted = runtime
        .context()
        .assemble(&hub_cfg, &hub_session, AssembleOptions::default())
        .unwrap();
    assert!(!ctx_unmounted.messages[0]
        .content
        .contains("MoraOps 审计工具"));
    assert!(!ctx_unmounted.messages[0]
        .content
        .contains("plugin-moraops-demo"));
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
    assert!(ctx_after.messages[0]
        .content
        .contains("plugin-moraops-demo"));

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
    assert!(ctx_refreshed.messages[0]
        .content
        .contains("MoraOps v2 审计工具"));

    // 5. Removing external plugin cleans stored record, MCP binding, agent refs, and Vault credential.
    let (del_ext_code, _) =
        json_request(&app, "DELETE", "/api/plugins/external/moraops-demo", None).await;
    assert_eq!(del_ext_code, StatusCode::OK);
    let mcp_after = list_mcp_servers(runtime.agents().paths()).unwrap();
    assert!(!mcp_after.iter().any(|m| m.id == "plugin-moraops-demo"));
    let hub_cleaned = runtime.agents().get(HUB_AGENT_ID).unwrap();
    assert!(!hub_cleaned.has_plugin("moraops-demo"));
    assert!(
        credentials
            .get_view("plugin-moraops-demo")
            .unwrap()
            .is_none(),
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
    assert_eq!(
        sk_code,
        StatusCode::CREATED,
        "skill create failed: {sk_resp}"
    );
    assert_eq!(sk_resp["plugin"]["manifest"]["origin"], json!("custom"));
    assert_eq!(sk_resp["plugin"]["manifest"]["removable"], json!(true));
    assert!(sk_resp["plugin"]["skill_body"]
        .as_str()
        .unwrap_or("")
        .contains("CUSTOM_SQL_MARKER"));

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
        ctx_skill_main.messages[0]
            .content
            .contains("custom-sql-reviewer")
            && ctx_skill_main.messages[0]
                .content
                .contains("检查慢查询与缺失索引。"),
        "main session must receive mounted skill plugin index summary"
    );

    let ctx_skill_on = runtime
        .context()
        .assemble(&hub_with_skill, &fork_session, AssembleOptions::default())
        .unwrap();
    assert!(
        ctx_skill_on.messages[0]
            .content
            .contains("CUSTOM_SQL_MARKER"),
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
        !ctx_skill_off_main.messages[0]
            .content
            .contains("custom-sql-reviewer"),
        "disabled skill plugin must NOT appear in main session index"
    );
    let ctx_skill_off = runtime
        .context()
        .assemble(&hub_with_skill, &fork_session, AssembleOptions::default())
        .unwrap();
    assert!(
        !ctx_skill_off.messages[0]
            .content
            .contains("CUSTOM_SQL_MARKER"),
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

    // 7. Marketplace listing + zero-trust install of atomic plugin (`video-gen`)
    let official_repo_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../astmora-plugins");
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
    assert!(mkt_resp["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["id"] == "video-gen" && p["source_id"] == "local-test-official"));

    let (inst_plg_code, inst_plg_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/market/install/plugin",
        Some(json!({ "source_id": "local-test-official", "id": "video-gen" })),
    )
    .await;
    assert_eq!(
        inst_plg_code,
        StatusCode::OK,
        "install video-gen failed: {inst_plg_resp}"
    );
    assert_eq!(
        inst_plg_resp["plugin"]["manifest"]["origin"],
        json!("market")
    );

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
    assert_eq!(
        vg_cfg_code,
        StatusCode::OK,
        "video-gen config failed: {vg_cfg}"
    );
    assert_eq!(vg_cfg["plugin"]["status"]["credential_saved"], json!(true));
    assert!(vg_cfg["plugin"]["status"]["config_values"]
        .get("video_gen_api_key")
        .is_none());
    assert_eq!(
        vg_cfg["plugin"]["status"]["config_values"]["video_gen_base_url"],
        json!("https://video.example.com/v1")
    );

    // 7b. Plugin lifecycle: version pinning, unknown version rejection,
    //     rollback-style reinstall, uninstall.
    // (a) market listing carries available_versions + installed_version.
    let (mkt2_code, mkt2) = json_request(&app, "GET", "/api/plugins/market", None).await;
    assert_eq!(mkt2_code, StatusCode::OK);
    let video_gen_entry = mkt2["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "video-gen" && p["source_id"] == "local-test-official")
        .cloned()
        .expect("video-gen market entry");
    assert!(
        video_gen_entry["available_versions"]
            .as_array()
            .is_some_and(|v| !v.is_empty()),
        "available_versions must be populated"
    );
    assert_eq!(
        video_gen_entry["installed_version"],
        json!("1.0.2"),
        "installed_version should reflect the installed PLUGIN.yaml version"
    );

    // (b) unknown version must be rejected with 400 + known versions listed.
    let (bad_ver_code, bad_ver) = json_request(
        &app,
        "POST",
        "/api/plugins/market/install/plugin",
        Some(json!({ "source_id": "local-test-official", "id": "video-gen", "version": "9.9.9" })),
    )
    .await;
    assert_eq!(bad_ver_code, StatusCode::BAD_REQUEST);
    assert!(bad_ver["error"].as_str().unwrap().contains("不存在版本"));

    // (c) reinstall with explicit current version (rollback path shape) works.
    let (pin_code, pin_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/market/install/plugin",
        Some(json!({ "source_id": "local-test-official", "id": "video-gen", "version": "1.0.2" })),
    )
    .await;
    assert_eq!(
        pin_code,
        StatusCode::OK,
        "install pinned version failed: {pin_resp}"
    );

    // (d) uninstall a market plugin succeeds and removes it.
    let (vg_un_code, vg_un) = json_request(
        &app,
        "POST",
        "/api/plugins/market/uninstall/plugin",
        Some(json!({ "id": "video-gen" })),
    )
    .await;
    assert_eq!(
        vg_un_code,
        StatusCode::OK,
        "uninstall video-gen failed: {vg_un}"
    );
    let (_, after_uninstall) = json_request(&app, "GET", "/api/plugins", None).await;
    assert!(!after_uninstall["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["manifest"]["id"] == "video-gen"));

    // 7c. Rollback shape with a two-version local source: install latest,
    //     then re-install the older version and verify the installed version
    //     flips back while the plugin stays functional.
    let two_version_repo = tempfile::tempdir().unwrap();
    build_two_version_market_repo(two_version_repo.path()).await;
    let (src2_code, _) = json_request(
        &app,
        "POST",
        "/api/plugins/market/sources",
        Some(json!({
            "id": "local-rollback-source",
            "name": "本地回滚测试源",
            "location": two_version_repo.path().to_string_lossy(),
            "branch": "main"
        })),
    )
    .await;
    assert_eq!(
        src2_code,
        StatusCode::CREATED,
        "rollback source register failed"
    );

    let (up_code, up_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/market/install/plugin",
        Some(json!({ "source_id": "local-rollback-source", "id": "rollback-demo" })),
    )
    .await;
    assert_eq!(
        up_code,
        StatusCode::OK,
        "install latest from two-version source failed: {up_resp}"
    );
    assert_eq!(up_resp["plugin"]["manifest"]["version"], json!("2.0.0"));

    let (rb_code, rb_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/market/install/plugin",
        Some(json!({ "source_id": "local-rollback-source", "id": "rollback-demo", "version": "1.0.0" })),
    )
    .await;
    assert_eq!(
        rb_code,
        StatusCode::OK,
        "rollback (pinned 1.0.0) install failed: {rb_resp}"
    );
    assert_eq!(
        rb_resp["plugin"]["manifest"]["version"],
        json!("1.0.0"),
        "rollback must install the OLD version"
    );
    assert_eq!(rb_resp["plugin"]["manifest"]["name"], json!("回滚演示插件"));

    // Tampered tree hash must be rejected on versioned install (security reuse).
    std::fs::write(
        two_version_repo
            .path()
            .join("plugins/rollback-demo/1.0.0/SKILL.md"),
        b"tampered content",
    )
    .unwrap();
    let (tamper_code, tamper_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/market/install/plugin",
        Some(json!({ "source_id": "local-rollback-source", "id": "rollback-demo", "version": "1.0.0" })),
    )
    .await;
    assert_eq!(
        tamper_code,
        StatusCode::BAD_REQUEST,
        "tampered version must be rejected: {tamper_resp}"
    );

    // Cleanup: uninstall the rollback demo plugin.
    let (rb_un_code, rb_un_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/market/uninstall/plugin",
        Some(json!({ "id": "rollback-demo" })),
    )
    .await;
    assert_eq!(
        rb_un_code,
        StatusCode::OK,
        "uninstall rollback demo failed: {rb_un_resp}"
    );

    ext_handle.abort();
}

#[tokio::test]
async fn bundled_html_ui_and_scoped_kv_data_e2e() {
    let tmp = tempdir().unwrap();
    let workspace_root = tmp.path().join("workspace");
    let data_dir = tmp.path().join("data");
    let db_path = data_dir.join("astmora.db");
    std::fs::create_dir_all(&workspace_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let paths = DataPaths::new(data_dir.clone(), db_path);
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();
    let config = ConfigStore::from_shared(shared_db.clone()).unwrap();
    let credentials = CredentialStore::from_shared(paths.data_dir(), shared_db.clone()).unwrap();
    let llm_store = LlmStore::from_shared(shared_db.clone()).unwrap();
    let llm = LlmHub::from_env(Some(llm_store)).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let schedules = ScheduleStore::from_shared(shared_db.clone()).unwrap();
    let collab = CollabStore::from_shared(shared_db.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared_db.clone()).unwrap();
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
    .with_credentials(credentials.clone());

    let browser_mgr = BrowserManager::new(data_dir);
    let moralink = MoraLinkBridge::new_isolated(credentials, config.clone());

    let app = router_with_extensions(
        AppState {
            llm,
            runtime,
            workspace_root,
            bus,
            devices,
            shared_db,
            config,
        },
        browser_mgr,
        moralink,
    );

    // 1. Create custom HTML UI plugin A & plugin B via POST /api/plugins/skill
    for pid in ["kanban-demo", "notes-demo"] {
        let (code, resp) = json_request(
            &app,
            "POST",
            "/api/plugins/skill",
            Some(json!({
                "id": pid,
                "name": format!("UI {pid}"),
                "category": "engineering",
                "description": "HTML 沙箱插件测试",
                "tools": [],
                "body": "",
                "html_body": format!("<!doctype html><html><body><h1>{pid}</h1></body></html>"),
                "nav_entry": {
                    "url": "",
                    "html_entry": "ui/index.html",
                    "bridge_scopes": ["storage", "queues:read"],
                    "open_mode": "embed",
                    "show_in_sidebar": true,
                    "app_chrome": true
                }
            })),
        )
        .await;
        assert_eq!(code, StatusCode::CREATED, "create {pid} failed: {resp}");
        assert_eq!(resp["plugin"]["manifest"]["has_bundled_ui"], json!(true));
        assert_eq!(resp["plugin"]["status"]["configured"], json!(true));
        assert_eq!(
            resp["plugin"]["status"]["nav_entry"]["html_entry"],
            json!("ui/index.html")
        );
    }

    // 2. Fetch bundled HTML JSON payload
    let (ui_code, ui_resp) = json_request(&app, "GET", "/api/plugins/kanban-demo/ui", None).await;
    assert_eq!(ui_code, StatusCode::OK, "fetch ui bundle failed: {ui_resp}");
    assert_eq!(ui_resp["plugin_id"], json!("kanban-demo"));
    assert_eq!(ui_resp["entry"], json!("ui/index.html"));
    assert!(ui_resp["html"].as_str().unwrap().contains("<h1>kanban-demo</h1>"));
    assert!(!ui_resp["sha256"].as_str().unwrap().is_empty());
    assert_eq!(ui_resp["bridge_scopes"], json!(["storage", "queues:read"]));

    // 3. Fetch raw UI asset and inspect strict sandbox CSP headers
    let asset_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/plugins/kanban-demo/ui/index.html")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(asset_resp.status(), StatusCode::OK);
    let csp = asset_resp
        .headers()
        .get("content-security-policy")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(csp.contains("sandbox allow-scripts"));
    assert!(csp.contains("connect-src 'none'"));
    assert!(!csp.contains("allow-same-origin"));
    assert_eq!(
        asset_resp
            .headers()
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        asset_resp
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );

    // Path traversal out of ui/ must be rejected
    let trav_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/plugins/kanban-demo/ui/..%2FPLUGIN.yaml")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        trav_resp.status().is_client_error(),
        "path traversal must fail with 4xx, got {}",
        trav_resp.status()
    );

    // 4. Scoped KV data store CRUD, 409 optimistic version conflict, and cross-plugin isolation
    let (put1_code, put1) = json_request(
        &app,
        "PUT",
        "/api/plugins/kanban-demo/data/state",
        Some(json!({ "value": { "cards": ["c1"] }, "expected_version": 0 })),
    )
    .await;
    assert_eq!(put1_code, StatusCode::OK, "put1 failed: {put1}");
    assert_eq!(put1["entry"]["version"], json!(1));

    // Stale expected_version -> 409 Conflict with current_version
    let (conflict_code, conflict_body) = json_request(
        &app,
        "PUT",
        "/api/plugins/kanban-demo/data/state",
        Some(json!({ "value": { "cards": ["stale"] }, "expected_version": 0 })),
    )
    .await;
    assert_eq!(conflict_code, StatusCode::CONFLICT, "expected 409: {conflict_body}");
    assert_eq!(conflict_body["current_version"], json!(1));

    // Matching expected_version succeeds -> version 2
    let (put2_code, put2) = json_request(
        &app,
        "PUT",
        "/api/plugins/kanban-demo/data/state",
        Some(json!({ "value": { "cards": ["c1", "c2"] }, "expected_version": 1 })),
    )
    .await;
    assert_eq!(put2_code, StatusCode::OK);
    assert_eq!(put2["entry"]["version"], json!(2));

    // Plugin isolation: notes-demo does NOT see kanban-demo's `state` key
    let (iso_get_code, _) = json_request(&app, "GET", "/api/plugins/notes-demo/data/state", None).await;
    assert_eq!(iso_get_code, StatusCode::NOT_FOUND);

    let (list_code, list_body) =
        json_request(&app, "GET", "/api/plugins/kanban-demo/data?prefix=st", None).await;
    assert_eq!(list_code, StatusCode::OK);
    assert_eq!(list_body["entries"].as_array().unwrap().len(), 1);
    assert_eq!(
        list_body["entries"][0]["value"],
        json!({ "cards": ["c1", "c2"] })
    );

    let (del_code, del_body) =
        json_request(&app, "DELETE", "/api/plugins/kanban-demo/data/state", None).await;
    assert_eq!(del_code, StatusCode::OK);
    assert_eq!(del_body["deleted"], json!(true));
}
