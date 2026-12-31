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
    );

    // 1. Minimal kernel starts cleanly with ONLY 1 disabled official non-removable built-in
    //    channel plugin (`wecom-aibot`) and ZERO business UI/PM plugins inside `astmora-core`.
    //    (Library is a native subsystem; project management lives in the marketplace as `astmora-pm`;
    //    internal kernel pack `session-compact` never leaks into plugins).
    let (code, list_resp) = json_request(&app, "GET", "/api/plugins", None).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(list_resp["schema_version"], json!(1));
    assert_eq!(list_resp["summary"]["total"], json!(1));
    assert_eq!(list_resp["summary"]["enabled"], json!(0));
    let listed = list_resp["plugins"].as_array().unwrap();
    assert_eq!(listed.len(), 1, "expected 1 builtin plugin: {listed:?}");
    let wecom_rec = listed
        .iter()
        .find(|p| p["manifest"]["id"] == "wecom-aibot")
        .expect("missing builtin plugin `wecom-aibot`");
    assert_eq!(wecom_rec["manifest"]["origin"], json!("builtin"));
    assert_eq!(wecom_rec["manifest"]["removable"], json!(false));
    assert_eq!(wecom_rec["status"]["enabled"], json!(false));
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

#[tokio::test]
async fn universal_plugin_platform_contributes_managed_runtime_mcp_and_rpc_e2e() {
    let tmp = tempdir().unwrap();
    let workspace_root = tmp.path().join("workspace");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&workspace_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let paths = DataPaths::new(data_dir.clone(), data_dir.join("astmora.db"));
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();
    let config = ConfigStore::from_shared(shared_db.clone()).unwrap();
    let credentials = CredentialStore::from_shared(paths.data_dir(), shared_db.clone()).unwrap();
    let llm = LlmHub::from_env(Some(LlmStore::from_shared(shared_db.clone()).unwrap())).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let schedules = ScheduleStore::from_shared(shared_db.clone()).unwrap();
    let collab = CollabStore::from_shared(shared_db.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace_root);

    // 1. Drop a brand-new declarative plugin on disk (ZERO host code changes!):
    //    - 5 VS Code-style contribution points
    //    - dedicated workbench panel `ui/panel.html`
    //    - declarative `mcp_servers`
    //    - on-demand `script_rpc` backend + Vault secret injection
    let script_plugin_dir = capabilities.plugins_dir().join("universal-script-ext");
    std::fs::create_dir_all(script_plugin_dir.join("ui")).unwrap();
    std::fs::create_dir_all(script_plugin_dir.join("scripts")).unwrap();
    std::fs::write(
        script_plugin_dir.join("PLUGIN.yaml"),
        r#"
schema_version: 2
id: universal-script-ext
name: 通用扩展样板
version: 1.0.0
category: engineering
icon: puzzle
description: 零宿主硬编码的声明式工作台扩展
capabilities: [ui, tools]
permissions:
  exec_scripts: true
  network_domains: [mcp.example.com]
config_schema:
  - key: api_token
    label: API Token
    field_type: secret
    required: false
    secret: true
mcp_servers:
  - name: tools
    transport: http
    url: https://mcp.example.com/mcp
    env_keys: ["ASTMORA_PLUGIN_UNIVERSAL_SCRIPT_EXT_API_TOKEN"]
contributes:
  commands:
    - id: open-panel
      title: 打开通用面板
      category: 通用扩展
      action:
        type: open_panel
        target: inspector
    - id: ping-rpc
      title: 测试脚本 RPC
      action:
        type: rpc
        method: echo
  slash_commands:
    - name: uext
      title: 通用扩展命令
      description: 演示斜杠命令
      arg_hint: "<参数>"
      action:
        type: run_prompt
        prompt: "执行通用扩展：{{args}}"
  workbench_panels:
    - id: inspector
      title: 检查器
      html_entry: ui/panel.html
      default_width: 480
      bridge_scopes: [storage, rpc, chat:compose, ui:statusbar]
  status_bar:
    - id: pill
      side: right
      priority: 55
      label: 通用扩展
      tone: ok
      command: open-panel
  composer_actions:
    - id: btn
      label: 检查器
      command: open-panel
runtime:
  kind: script_rpc
  rpc_script: scripts/rpc.py
"#,
    )
    .unwrap();
    std::fs::write(
        script_plugin_dir.join("ui/panel.html"),
        "<!doctype html><html><body><h1>Universal Panel</h1></body></html>",
    )
    .unwrap();
    std::fs::write(
        script_plugin_dir.join("scripts/rpc.py"),
        r#"import json, os, sys
req = json.loads(sys.stdin.read() or "{}")
print(json.dumps({
    "ok": True,
    "result": {
        "echo_method": req.get("method"),
        "echo_params": req.get("params"),
        "has_secret": os.environ.get("ASTMORA_PLUGIN_UNIVERSAL_SCRIPT_EXT_API_TOKEN") == "vault-secret-99",
        "plugin_id": os.environ.get("ASTMORA_PLUGIN_ID"),
    }
}))
"#,
    )
    .unwrap();

    // 2. Drop a managed `http_service` plugin on disk (mini Python HTTP server)
    //    to verify automatic port allocation, health check, dynamic MCP sync,
    //    `${runtime.base_url}` substitution, RPC proxy, restart, and stop on disable.
    let http_plugin_dir = capabilities.plugins_dir().join("managed-http-ext");
    std::fs::create_dir_all(http_plugin_dir.join("scripts")).unwrap();
    std::fs::write(
        http_plugin_dir.join("PLUGIN.yaml"),
        r#"
schema_version: 2
id: managed-http-ext
name: 托管服务样板
version: 1.0.0
category: engineering
description: 自动拉起与托管的本地 HTTP/MCP/RPC 插件
permissions:
  exec_scripts: true
contributes:
  workbench_panels:
    - id: live
      title: 托管视图
      url: "${runtime.base_url}/ui"
runtime:
  kind: http_service
  command: python3
  args: ["scripts/server.py", "${PORT}"]
  health_path: /health
  mcp_path: /mcp
  rpc_path: /rpc
  ui_path: /ui
  auto_start: true
"#,
    )
    .unwrap();
    std::fs::write(
        http_plugin_dir.join("scripts/server.py"),
        r#"import http.server, json, os, sys

port = int(sys.argv[1])

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass
    def do_GET(self):
        if self.path == "/health":
            body = json.dumps({"ok": True, "port": port}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(body)
        elif self.path == "/ui" or self.path.startswith("/ui?"):
            prefix = self.headers.get("X-Forwarded-Prefix", "")
            body = f"<html><head><title>UI</title></head><body><h1>Managed HTTP UI</h1><!-- path={self.path} prefix={prefix} --></body></html>".encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404)
            self.end_headers()
    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length) if length > 0 else b"{}"
        req = json.loads(raw.decode() or "{}")
        if self.path == "/rpc":
            body = json.dumps({
                "ok": True,
                "result": {
                    "served_by": "managed-http-ext",
                    "port": port,
                    "method": req.get("method"),
                    "sum": (req.get("params") or {}).get("a", 0) + (req.get("params") or {}).get("b", 0),
                }
            }).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404)
            self.end_headers()

http.server.HTTPServer(("127.0.0.1", port), Handler).serve_forever()
"#,
    )
    .unwrap();

    // Verify Zero-Trust static scanner passes both clean universal plugins
    assert!(astmora_core::capability::static_scan_pack(&script_plugin_dir)
        .unwrap()
        .passed);
    assert!(astmora_core::capability::static_scan_pack(&http_plugin_dir)
        .unwrap()
        .passed);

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

    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared_db.clone()).unwrap();
    let browser_mgr = BrowserManager::new(data_dir.join("browser_profiles"));
    let app = router_with_extensions(
        AppState {
            llm,
            runtime: runtime.clone(),
            workspace_root,
            bus,
            devices,
            shared_db,
            config,
        },
        browser_mgr,
    );

    // A. Listing plugins discovers both universal plugins, starts managed http_service, and syncs MCPs
    let (list_code, list_resp) = json_request(&app, "GET", "/api/plugins", None).await;
    assert_eq!(list_code, StatusCode::OK);
    let plugins = list_resp["plugins"].as_array().unwrap();

    let script_rec = plugins
        .iter()
        .find(|p| p["manifest"]["id"] == "universal-script-ext")
        .expect("missing universal-script-ext");
    assert_eq!(script_rec["manifest"]["has_rpc"], json!(true));
    assert_eq!(script_rec["manifest"]["declared_mcp_count"], json!(1));
    assert_eq!(
        script_rec["manifest"]["contributes"]["commands"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        script_rec["manifest"]["contributes"]["slash_commands"][0]["name"],
        json!("uext")
    );
    assert_eq!(
        script_rec["manifest"]["contributes"]["workbench_panels"][0]["html_entry"],
        json!("ui/panel.html")
    );
    assert_eq!(
        script_rec["manifest"]["contributes"]["status_bar"][0]["label"],
        json!("通用扩展")
    );
    assert_eq!(
        script_rec["manifest"]["contributes"]["composer_actions"][0]["label"],
        json!("检查器")
    );

    // Panel-specific HTML bundle with panel-declared bridge_scopes + ETag/304 negotiation
    let (panel_ui_code, panel_ui) = json_request(
        &app,
        "GET",
        "/api/plugins/universal-script-ext/ui?entry=ui/panel.html",
        None,
    )
    .await;
    assert_eq!(panel_ui_code, StatusCode::OK, "panel ui failed: {panel_ui}");
    assert!(panel_ui["html"]
        .as_str()
        .unwrap_or("")
        .contains("Universal Panel"));
    assert_eq!(
        panel_ui["bridge_scopes"],
        json!(["storage", "rpc", "chat:compose", "ui:statusbar"])
    );
    let panel_sha = panel_ui["sha256"].as_str().expect("panel ui sha256");
    let not_mod_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/plugins/universal-script-ext/ui?entry=ui/panel.html")
                .header("if-none-match", format!("\"{panel_sha}\""))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(not_mod_resp.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(
        not_mod_resp
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok()),
        Some(format!("\"{panel_sha}\"").as_str())
    );
    let stale_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/plugins/universal-script-ext/ui?entry=ui/panel.html")
                .header("if-none-match", "\"stale-sha-000\"")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stale_resp.status(), StatusCode::OK);

    // Declarative `mcp_servers` auto-synced into `.data/hub/mcp_servers.json` with per-agent isolation
    let mcp_list = list_mcp_servers(runtime.agents().paths()).unwrap();
    assert!(
        mcp_list
            .iter()
            .any(|m| m.id == "plugin-universal-script-ext--tools" && m.enabled),
        "declarative MCP must be auto-synced: {mcp_list:?}"
    );
    let hub_cfg = runtime.agents().get(HUB_AGENT_ID).unwrap();
    let hub_session = runtime
        .sessions()
        .load_or_create_main(HUB_AGENT_ID)
        .await
        .unwrap();
    assert!(
        !astmora_core::runtime::mcp::resolve_session_mcp_servers(
            runtime.agents().paths(),
            &hub_cfg,
            &hub_session
        )
        .iter()
        .any(|m| m.id == "plugin-universal-script-ext--tools"),
        "unmounted agent must not see declarative plugin MCP"
    );

    // Save Vault secret & invoke on-demand `script_rpc`
    let (cfg_code, _) = json_request(
        &app,
        "PUT",
        "/api/plugins/universal-script-ext/config",
        Some(json!({ "values": { "api_token": "vault-secret-99" } })),
    )
    .await;
    assert_eq!(cfg_code, StatusCode::OK);

    let (rpc_code, rpc_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/universal-script-ext/rpc",
        Some(json!({ "method": "echo", "params": { "hello": "world" } })),
    )
    .await;
    assert_eq!(rpc_code, StatusCode::OK, "script rpc failed: {rpc_resp}");
    assert_eq!(rpc_resp["result"]["echo_method"], json!("echo"));
    assert_eq!(rpc_resp["result"]["echo_params"]["hello"], json!("world"));
    assert_eq!(rpc_resp["result"]["has_secret"], json!(true));
    assert_eq!(rpc_resp["result"]["plugin_id"], json!("universal-script-ext"));

    // B. Verify managed `http_service` started automatically, routed client-facing UI URLs
    //    through `/api/plugins/<id>/app` reverse proxy (never exposing `127.0.0.1` to stateless
    //    remote/P2P clients), synced dynamic MCP on loopback, and serves proxied HTML+RPC!
    let http_rec = plugins
        .iter()
        .find(|p| p["manifest"]["id"] == "managed-http-ext")
        .expect("missing managed-http-ext");
    assert_eq!(http_rec["status"]["runtime"]["state"], json!("running"));
    let port1 = http_rec["status"]["runtime"]["port"]
        .as_u64()
        .expect("managed http_service port");
    let expected_ui = "/api/plugins/managed-http-ext/app/ui";
    assert_eq!(http_rec["status"]["nav_entry"]["url"], json!(expected_ui));
    assert_eq!(
        http_rec["manifest"]["contributes"]["workbench_panels"][0]["url"],
        json!(expected_ui)
    );
    assert!(
        mcp_list
            .iter()
            .any(|m| m.id == "plugin-managed-http-ext"
                && m.url.as_deref() == Some(&format!("http://127.0.0.1:{port1}/mcp"))),
        "managed http_service MCP endpoint must be auto-synced"
    );

    // Verify proxied HTML injects the prefix/token shim, strips device_token before upstream,
    // preserves upstream query params, and sets scoped astmora_device_token cookie.
    let proxy_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/plugins/managed-http-ext/app/ui?device_token=test-tok-123&theme=dark")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(proxy_resp.status(), StatusCode::OK);
    let set_cookie = proxy_resp
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    assert!(
        set_cookie.contains("astmora_device_token=test-tok-123")
            && set_cookie.contains("Path=/api/plugins/managed-http-ext/app"),
        "expected scoped device token cookie, got: {set_cookie}"
    );
    let proxy_body = axum::body::to_bytes(proxy_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let proxy_html = String::from_utf8(proxy_body.to_vec()).unwrap();
    assert!(proxy_html.contains("<h1>Managed HTTP UI</h1>"));
    assert!(proxy_html.contains("data-astmora-proxy-shim=\"1\""));
    assert!(proxy_html.contains("\"/api/plugins/managed-http-ext/app\""));
    assert!(
        proxy_html.contains("path=/ui?theme=dark prefix=/api/plugins/managed-http-ext/app"),
        "device_token must be stripped while preserving plugin query params & prefix: {proxy_html}"
    );
    assert!(!proxy_html.contains("test-tok-123"));

    let (http_rpc_code, http_rpc) = json_request(
        &app,
        "POST",
        "/api/plugins/managed-http-ext/rpc",
        Some(json!({ "method": "add", "params": { "a": 19, "b": 23 } })),
    )
    .await;
    assert_eq!(http_rpc_code, StatusCode::OK, "http rpc failed: {http_rpc}");
    assert_eq!(http_rpc["result"]["sum"], json!(42));
    assert_eq!(http_rpc["result"]["served_by"], json!("managed-http-ext"));

    // Restart managed service -> stays running & responsive
    let (rst_code, rst_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/managed-http-ext/runtime/restart",
        None,
    )
    .await;
    assert_eq!(rst_code, StatusCode::OK, "restart failed: {rst_resp}");
    assert_eq!(rst_resp["runtime"]["state"], json!("running"));

    // Disable managed service -> stops process & forbids RPC
    let (dis_code, dis_resp) = json_request(
        &app,
        "PUT",
        "/api/plugins/managed-http-ext/config",
        Some(json!({ "enabled": false })),
    )
    .await;
    assert_eq!(dis_code, StatusCode::OK);
    assert_eq!(dis_resp["plugin"]["status"]["runtime"]["state"], json!("stopped"));

    let (dis_rpc_code, _) = json_request(
        &app,
        "POST",
        "/api/plugins/managed-http-ext/rpc",
        Some(json!({ "method": "add", "params": { "a": 1, "b": 1 } })),
    )
    .await;
    assert_eq!(dis_rpc_code, StatusCode::FORBIDDEN);

    // C. Real marketplace `astmora-pm` plugin installs via Zero-Trust market, auto-launches
    //    the compiled `astmora-pm` binary via generic PluginRuntimeSupervisor, syncs its MCP
    //    server, resolves its panel URL, and serves real SQLite-backed PM RPC calls!
    let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let market_dir = repo_root.join("astmora-plugins");
    let pm_pkg_dir = market_dir.join("plugins/astmora-pm");
    assert!(
        astmora_core::capability::static_scan_pack(&pm_pkg_dir)
            .unwrap()
            .passed,
        "astmora-pm marketplace package must pass Zero-Trust static scan"
    );
    // Every developer reference example under `examples/plugins/plugins/*` must pass Zero-Trust static scan!
    for example_id in [
        "hello-workbench",
        "script-rpc-toolkit",
        "managed-http-service",
        "guard-hook-policy",
    ] {
        let ex_dir = repo_root.join("examples/plugins/plugins").join(example_id);
        let rep = astmora_core::capability::static_scan_pack(&ex_dir).unwrap();
        assert!(
            rep.passed && !rep.blocked,
            "example plugin `{example_id}` failed Zero-Trust static scan: {:?}",
            rep.findings
        );
    }
    let pm_bin = [
        repo_root.join("astmora-pm/target/release/astmora-pm"),
        repo_root.join("astmora-pm/target/debug/astmora-pm"),
    ]
    .into_iter()
    .find(|p| p.is_file());
    if let Some(pm_bin_path) = pm_bin {
        let (src_code, src_resp) = json_request(
            &app,
            "POST",
            "/api/plugins/market/sources",
            Some(json!({
                "id": "local-pm-market",
                "name": "本地市场验证源",
                "location": market_dir.to_string_lossy(),
                "branch": "main"
            })),
        )
        .await;
        assert_eq!(src_code, StatusCode::CREATED, "add source failed: {src_resp}");

        let (inst_code, inst_resp) = json_request(
            &app,
            "POST",
            "/api/plugins/market/install/plugin",
            Some(json!({ "source_id": "local-pm-market", "id": "astmora-pm" })),
        )
        .await;
        assert_eq!(inst_code, StatusCode::OK, "install astmora-pm failed: {inst_resp}");

        // Configure `bin_path` via standard config API -> supervisor injects `ASTMORA_PLUGIN_CFG_BIN_PATH`
        // and starts the managed `astmora-pm` process automatically.
        let (cfg_code, cfg_resp) = json_request(
            &app,
            "PUT",
            "/api/plugins/astmora-pm/config",
            Some(json!({
                "enabled": true,
                "values": {
                    "bin_path": pm_bin_path.to_string_lossy(),
                    "seed_demo": false
                }
            })),
        )
        .await;
        assert_eq!(cfg_code, StatusCode::OK, "configure astmora-pm failed: {cfg_resp}");
        assert_eq!(
            cfg_resp["plugin"]["status"]["runtime"]["state"],
            json!("running"),
            "astmora-pm runtime failed to start: {cfg_resp}"
        );
        assert_eq!(
            cfg_resp["plugin"]["manifest"]["contributes"]["slash_commands"][0]["name"],
            json!("pm")
        );
        assert!(cfg_resp["plugin"]["manifest"]["contributes"]["workbench_panels"][0]["url"]
            .as_str()
            .unwrap_or("")
            .ends_with("/ui"));

        // Invoke real SQLite-backed PM RPC through the unified gateway
        let (pm_create_code, pm_create) = json_request(
            &app,
            "POST",
            "/api/plugins/astmora-pm/rpc",
            Some(json!({
                "method": "create_project",
                "params": { "key": "UNI", "name": "Unified Plugin Project" }
            })),
        )
        .await;
        assert_eq!(pm_create_code, StatusCode::OK, "pm create_project rpc failed: {pm_create}");
        assert_eq!(pm_create["result"]["project"]["key"], json!("UNI"));

        // Disable stops the managed astmora-pm process cleanly
        let (pm_off_code, pm_off) = json_request(
            &app,
            "PUT",
            "/api/plugins/astmora-pm/config",
            Some(json!({ "enabled": false })),
        )
        .await;
        assert_eq!(pm_off_code, StatusCode::OK);
        assert_eq!(pm_off["plugin"]["status"]["runtime"]["state"], json!("stopped"));
    }

    // D. Also verify installing the developer reference `examples/plugins` marketplace source
    //    (install `hello-workbench` and `script-rpc-toolkit` and invoke script RPC end-to-end).
    let examples_dir = repo_root.join("examples/plugins");
    let (ex_src_code, ex_src_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/market/sources",
        Some(json!({
            "id": "local-examples",
            "name": "示例插件源",
            "location": examples_dir.to_string_lossy(),
            "branch": "main"
        })),
    )
    .await;
    assert_eq!(ex_src_code, StatusCode::CREATED, "add examples source failed: {ex_src_resp}");

    let (hw_code, hw_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/market/install/plugin",
        Some(json!({ "source_id": "local-examples", "id": "hello-workbench" })),
    )
    .await;
    assert_eq!(hw_code, StatusCode::OK, "install hello-workbench failed: {hw_resp}");
    assert_eq!(
        hw_resp["plugin"]["manifest"]["contributes"]["workbench_panels"][0]["html_entry"],
        json!("ui/panel.html")
    );

    let (tk_code, tk_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/market/install/plugin",
        Some(json!({ "source_id": "local-examples", "id": "script-rpc-toolkit" })),
    )
    .await;
    assert_eq!(tk_code, StatusCode::OK, "install script-rpc-toolkit failed: {tk_resp}");
    let (tk_rpc_code, tk_rpc) = json_request(
        &app,
        "POST",
        "/api/plugins/script-rpc-toolkit/rpc",
        Some(json!({ "method": "ping", "params": {} })),
    )
    .await;
    assert_eq!(tk_rpc_code, StatusCode::OK, "script-rpc-toolkit ping failed: {tk_rpc}");
    assert_eq!(tk_rpc["result"]["plugin_id"], json!("script-rpc-toolkit"));

    // E. Verify open `net.fetch` allowlist + Vault secret injection & plugin-scoped Vault credentials API
    let net_plugin_dir = runtime
        .capabilities()
        .plugins_dir()
        .join("net-vault-demo");
    std::fs::create_dir_all(&net_plugin_dir).unwrap();
    std::fs::write(
        net_plugin_dir.join("PLUGIN.yaml"),
        r#"
schema_version: 2
id: net-vault-demo
name: Net & Vault Demo
version: 1.0.0
capabilities: [ui]
permissions:
  network_domains: ["127.0.0.1"]
  credential_kinds: ["api_key"]
"#,
    )
    .unwrap();

    // Start a tiny mock upstream echoing the received Authorization header
    let echo_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let echo_addr = echo_listener.local_addr().unwrap();
    let echo_handle = tokio::spawn(async move {
        let echo_app = Router::new().route(
            "/check",
            get(|headers: axum::http::HeaderMap| async move {
                let auth = headers
                    .get("x-api-key")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_owned();
                let custom = headers
                    .get("x-custom-token")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_owned();
                Json(json!({ "seen_x_api_key": auth, "seen_custom": custom }))
            }),
        );
        let _ = axum::serve(echo_listener, echo_app).await;
    });

    // Upsert encrypted credential via open plugin credentials API
    let (uc_code, uc_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/net-vault-demo/credentials",
        Some(json!({
            "id": "demo-upstream-key",
            "name": "Demo API Key",
            "kind": "api_key",
            "public_fields": { "env": "test" },
            "secrets": { "api_key": "vault-injected-key-777" }
        })),
    )
    .await;
    assert_eq!(uc_code, StatusCode::OK, "upsert plugin cred failed: {uc_resp}");
    assert!(
        !uc_resp.to_string().contains("vault-injected-key-777"),
        "Vault secret must never appear in credential view response"
    );

    let (lc_code, lc_resp) =
        json_request(&app, "GET", "/api/plugins/net-vault-demo/credentials", None).await;
    assert_eq!(lc_code, StatusCode::OK);
    assert!(lc_resp["credentials"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["id"] == "demo-upstream-key"));

    // Blocked domain & cloud metadata must return 403
    let (blk_code, _) = json_request(
        &app,
        "POST",
        "/api/plugins/net-vault-demo/net/fetch",
        Some(json!({ "url": "https://evil.example.com/steal" })),
    )
    .await;
    assert_eq!(blk_code, StatusCode::FORBIDDEN);

    let (meta_code, _) = json_request(
        &app,
        "POST",
        "/api/plugins/net-vault-demo/net/fetch",
        Some(json!({ "url": "http://169.254.169.254/latest/meta-data" })),
    )
    .await;
    assert_eq!(meta_code, StatusCode::FORBIDDEN);

    // Allowed host with `{{secret:api_key}}` placeholder injects Vault secret server-side
    let (ok_fetch_code, ok_fetch_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/net-vault-demo/net/fetch",
        Some(json!({
            "url": format!("http://{echo_addr}/check"),
            "credential_id": "demo-upstream-key",
            "headers": { "X-Custom-Token": "tok={{secret:api_key}}" }
        })),
    )
    .await;
    assert_eq!(
        ok_fetch_code,
        StatusCode::OK,
        "net.fetch failed: {ok_fetch_resp}"
    );
    assert_eq!(
        ok_fetch_resp["response"]["json"]["seen_custom"],
        json!("tok=vault-injected-key-777")
    );

    // Runtime credential resolve without valid host token must be 403 Forbidden
    let (unauth_res_code, _) = json_request(
        &app,
        "POST",
        "/api/plugins/net-vault-demo/runtime/credentials/demo-upstream-key/resolve",
        None,
    )
    .await;
    assert_eq!(unauth_res_code, StatusCode::FORBIDDEN);
    echo_handle.abort();

    // F. Verify official self-contained JS bundle plugins (`ops-studio` & `astmora-studio`):
    //    Zero-Trust static scan + market install + generic `/api/plugins/{id}/app/*` reverse proxy!
    let ops_studio_dir = market_dir.join("plugins/ops-studio");
    let ops_scan = astmora_core::capability::static_scan_pack(&ops_studio_dir).unwrap();
    assert!(
        ops_scan.passed && !ops_scan.blocked,
        "ops-studio failed Zero-Trust static scan: {:?}",
        ops_scan.findings
    );

    let studio_dir = market_dir.join("plugins/astmora-studio");
    let studio_scan = astmora_core::capability::static_scan_pack(&studio_dir).unwrap();
    assert!(
        studio_scan.passed && !studio_scan.blocked,
        "astmora-studio failed Zero-Trust static scan: {:?}",
        studio_scan.findings
    );

    let (st_inst_code, st_inst_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/market/install/plugin",
        Some(json!({ "source_id": "local-pm-market", "id": "astmora-studio" })),
    )
    .await;
    assert_eq!(
        st_inst_code, StatusCode::OK,
        "install astmora-studio failed: {st_inst_resp}"
    );
    assert_eq!(
        st_inst_resp["plugin"]["status"]["runtime"]["state"],
        json!("running"),
        "astmora-studio managed node runtime should auto-start: {st_inst_resp}"
    );
    assert_eq!(
        st_inst_resp["plugin"]["status"]["nav_entry"]["url"],
        json!("/api/plugins/astmora-studio/app/")
    );
    assert_eq!(
        st_inst_resp["plugin"]["manifest"]["contributes"]["workbench_panels"][0]["url"],
        json!("/api/plugins/astmora-studio/app/?embed=1")
    );

    // Verify generic `/api/plugins/{id}/app/` root & `/api/plugins/{id}/app/*` reverse proxy.
    let root_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/plugins/astmora-studio/app/?embed=1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(root_resp.status(), StatusCode::OK);
    let root_bytes = axum::body::to_bytes(root_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let root_html = String::from_utf8_lossy(&root_bytes);
    assert!(
        root_html.contains("root"),
        "proxied root should return Studio SPA index.html: {root_html}"
    );

    let (proxy_proj_code, proxy_proj_resp) = json_request(
        &app,
        "GET",
        "/api/plugins/astmora-studio/app/api/projects",
        None,
    )
    .await;
    assert_eq!(
        proxy_proj_code, StatusCode::OK,
        "proxied /api/projects failed: {proxy_proj_resp}"
    );
    assert!(
        proxy_proj_resp["projects"].is_array(),
        "astmora-studio /api/projects should return projects array: {proxy_proj_resp}"
    );

    let (proxy_mcp_code, proxy_mcp_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/astmora-studio/app/api/mcp",
        Some(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(proxy_mcp_code, StatusCode::OK);
    assert_eq!(
        proxy_mcp_resp["result"]["tools"]
            .as_array()
            .map(|a| a.len()),
        Some(41),
        "astmora-studio should expose all 41 MCP tools: {proxy_mcp_resp}"
    );

    let (st_rpc_code, st_rpc_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/astmora-studio/rpc",
        Some(json!({ "method": "studio_list_projects", "params": {} })),
    )
    .await;
    assert_eq!(st_rpc_code, StatusCode::OK);
    assert!(st_rpc_resp["result"]["projects"].is_array());

    // Disable stops the managed astmora-studio process cleanly
    let (st_dis_code, st_dis_resp) = json_request(
        &app,
        "PUT",
        "/api/plugins/astmora-studio/config",
        Some(json!({ "enabled": false })),
    )
    .await;
    assert_eq!(st_dis_code, StatusCode::OK);
    assert_eq!(
        st_dis_resp["plugin"]["status"]["runtime"]["state"],
        json!("stopped")
    );
}

#[tokio::test]
async fn native_esm_plugin_module_etag_and_local_p2p_sync_e2e() {
    let tmp = tempdir().unwrap();
    let workspace_root = tmp.path().join("workspace");
    let data_dir = tmp.path().join("data");
    let db_path = data_dir.join("astmora.db");
    std::fs::create_dir_all(&workspace_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    // Install a zero-iframe Native ESM plugin under workspace/_ai/plugins/native-notes
    let plugin_dir = workspace_root.join("_ai/plugins/native-notes");
    std::fs::create_dir_all(plugin_dir.join("ui")).unwrap();
    std::fs::write(
        plugin_dir.join("PLUGIN.yaml"),
        r#"schema_version: 2
id: native-notes
name: 原生便签
version: 1.2.3
category: engineering
icon: sparkles
description: 零 iframe 原生 ESM 插件端到端测试
capabilities:
  - ui
nav_entry:
  url: ""
  ui_module: ui/entry.mjs
  title: 原生便签
  icon: sparkles
  open_mode: embed
  show_in_sidebar: true
  app_chrome: true
  bridge_scopes:
    - storage
    - chat:compose
contributes:
  workbench_panels:
    - id: side-notes
      title: 便签面板
      ui_module: ui/panel.mjs
      bridge_scopes:
        - storage
"#,
    )
    .unwrap();
    std::fs::write(
        plugin_dir.join("ui/entry.mjs"),
        "export function mount(el, sdk) { el.textContent = sdk.plugin.id; return () => {}; }\n",
    )
    .unwrap();
    std::fs::write(
        plugin_dir.join("ui/entry.css"),
        ".nn-root { padding: 12px; }\n",
    )
    .unwrap();
    std::fs::write(
        plugin_dir.join("ui/panel.mjs"),
        "export function mount(el) { el.textContent = 'panel'; }\n",
    )
    .unwrap();
    std::fs::write(
        plugin_dir.join("ui/panel.css"),
        ".nn-panel { padding: 8px; }\n",
    )
    .unwrap();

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
    .with_credentials(credentials)
    .with_runtime_mode(RuntimeMode::ConsumerApp);

    let browser_mgr = BrowserManager::new(data_dir);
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
    );

    // 1. Plugin list advertises `has_native_ui: true` and `ui_module`
    let (list_code, list_resp) = json_request(&app, "GET", "/api/plugins", None).await;
    assert_eq!(list_code, StatusCode::OK);
    let rec = list_resp["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["manifest"]["id"] == "native-notes")
        .expect("native-notes should be discovered");
    assert_eq!(rec["manifest"]["has_native_ui"], json!(true));
    assert_eq!(rec["status"]["nav_entry"]["ui_module"], json!("ui/entry.mjs"));
    assert_eq!(
        rec["manifest"]["contributes"]["workbench_panels"][0]["ui_module"],
        json!("ui/panel.mjs")
    );

    // 2. Host A serves GET /api/plugins/native-notes/module with ETag + co-located CSS
    let mod_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/plugins/native-notes/module")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_resp.status(), StatusCode::OK);
    let etag = mod_resp
        .headers()
        .get("etag")
        .expect("module response must include ETag")
        .to_str()
        .unwrap()
        .to_owned();
    let mod_bytes = axum::body::to_bytes(mod_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let mod_json: Value = serde_json::from_slice(&mod_bytes).unwrap();
    assert_eq!(mod_json["ok"], json!(true));
    assert_eq!(mod_json["entry"], json!("ui/entry.mjs"));
    assert_eq!(mod_json["version"], json!("1.2.3"));
    assert!(mod_json["code"].as_str().unwrap().contains("export function mount"));
    assert_eq!(mod_json["css"], json!(".nn-root { padding: 12px; }\n"));
    let sha = mod_json["sha256"].as_str().unwrap().to_owned();
    assert_eq!(etag, format!("\"{sha}\""));

    // 3. Conditional request with matching If-None-Match returns 304 Not Modified (zero payload)
    let resp_304 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/plugins/native-notes/module")
                .header("if-none-match", &etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_304.status(), StatusCode::NOT_MODIFIED);

    // 4. Panel override entry serves ui/panel.mjs + ui/panel.css
    let (panel_code, panel_json) = json_request(
        &app,
        "GET",
        "/api/plugins/native-notes/module?entry=ui/panel.mjs",
        None,
    )
    .await;
    assert_eq!(panel_code, StatusCode::OK);
    assert_eq!(panel_json["entry"], json!("ui/panel.mjs"));
    assert_eq!(panel_json["css"], json!(".nn-panel { padding: 8px; }\n"));

    // 5. Client B auto-syncs the verified module locally via POST /api/plugins/local-modules/sync
    let (sync_code, sync_json) = json_request(
        &app,
        "POST",
        "/api/plugins/local-modules/sync",
        Some(json!({
            "plugin_id": "native-notes",
            "version": mod_json["version"],
            "entry": mod_json["entry"],
            "code": mod_json["code"],
            "css": mod_json["css"],
            "sha256": sha,
            "bridge_scopes": mod_json["bridge_scopes"],
        })),
    )
    .await;
    assert_eq!(sync_code, StatusCode::OK, "local sync failed: {sync_json}");
    assert_eq!(sync_json["sha256"], json!(sha));

    // 6. Client B reads back its locally installed stateless module via GET /api/plugins/local-modules/{id}
    let (local_get_code, local_get_json) = json_request(
        &app,
        "GET",
        "/api/plugins/local-modules/native-notes",
        None,
    )
    .await;
    assert_eq!(local_get_code, StatusCode::OK);
    assert_eq!(local_get_json["sha256"], json!(sha));
    assert_eq!(local_get_json["css"], json!(".nn-root { padding: 12px; }\n"));

    // 7. Tampered sha256 must be rejected (400)
    let (bad_sha_code, _) = json_request(
        &app,
        "POST",
        "/api/plugins/local-modules/sync",
        Some(json!({
            "plugin_id": "native-notes",
            "version": "1.2.3",
            "entry": "ui/entry.mjs",
            "code": "export function mount() {}",
            "css": null,
            "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
            "bridge_scopes": ["storage"],
        })),
    )
    .await;
    assert_eq!(bad_sha_code, StatusCode::BAD_REQUEST);

    // 8. Code containing hidden zero-width Unicode smuggling must fail Zero-Trust static_scan_pack (400)
    let evil_code = "export function mount() { const s = '\u{200b}hidden'; return s; }\n";
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"ui/entry.mjs\0");
    hasher.update(evil_code.as_bytes());
    hasher.update(b"\0");
    let evil_sha = format!("{:x}", hasher.finalize());
    let (evil_code_status, evil_json) = json_request(
        &app,
        "POST",
        "/api/plugins/local-modules/sync",
        Some(json!({
            "plugin_id": "native-notes",
            "version": "1.2.3",
            "entry": "ui/entry.mjs",
            "code": evil_code,
            "css": null,
            "sha256": evil_sha,
            "bridge_scopes": ["storage"],
        })),
    )
    .await;
    assert_eq!(
        evil_code_status,
        StatusCode::BAD_REQUEST,
        "Zero-Trust scan should block hidden unicode: {evil_json}"
    );
}

#[tokio::test]
async fn two_node_p2p_local_first_plugin_pack_and_bidirectional_data_sync_e2e() {
    fn build_node(
        tmp_dir: &std::path::Path,
        name: &str,
    ) -> (axum::Router, std::path::PathBuf, std::path::PathBuf, CredentialStore) {
        let workspace_root = tmp_dir.join(format!("{name}-workspace"));
        let data_dir = tmp_dir.join(format!("{name}-data"));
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

        let browser_mgr = BrowserManager::new(data_dir.clone());
        let app = router_with_extensions(
            AppState {
                llm,
                runtime,
                workspace_root: workspace_root.clone(),
                bus,
                devices,
                shared_db,
                config,
            },
            browser_mgr,
        );
        (app, workspace_root, data_dir, credentials)
    }

    let tmp = tempdir().unwrap();

    // 1. Prepare Host A with plugin `sync-ops` (UI + local script_rpc runtime), Vault secret, KV, and DATA_DIR file
    let host_a_ws = tmp.path().join("host-a-workspace");
    let host_a_plugin_dir = host_a_ws.join("_ai/plugins/sync-ops");
    std::fs::create_dir_all(host_a_plugin_dir.join("ui")).unwrap();
    std::fs::create_dir_all(host_a_plugin_dir.join("scripts")).unwrap();
    std::fs::write(
        host_a_plugin_dir.join("PLUGIN.yaml"),
        r#"schema_version: 2
id: sync-ops
name: 双向同步测试插件
version: 1.0.0
category: ops
icon: server
description: 验证 Local-First 插件代码包与双向数据同步
capabilities:
  - ui
permissions:
  exec_scripts: true
  credential_kinds:
    - database
nav_entry:
  url: ""
  ui_module: ui/entry.mjs
  open_mode: embed
  show_in_sidebar: true
  bridge_scopes:
    - rpc
    - storage
    - credentials:read
    - credentials:write
runtime:
  kind: script_rpc
  rpc_script: scripts/rpc.py
"#,
    )
    .unwrap();
    std::fs::write(
        host_a_plugin_dir.join("ui/entry.mjs"),
        "export function mount(el) { el.textContent = 'sync-ops-ready'; }\n",
    )
    .unwrap();
    std::fs::write(
        host_a_plugin_dir.join("scripts/rpc.py"),
        r#"import json, os, sys
raw = sys.stdin.read().strip() or "{}"
req = json.loads(raw)
print(json.dumps({
    "ok": True,
    "echo": req.get("method"),
    "plugin_data_dir": os.environ.get("ASTMORA_PLUGIN_DATA_DIR", ""),
}))
"#,
    )
    .unwrap();

    let (app_a, _ws_a, data_a, creds_a) = build_node(tmp.path(), "host-a");
    let (app_b, _ws_b, data_b, creds_b) = build_node(tmp.path(), "client-b");

    // Seed Host A Vault credential, KV entry, and ${DATA_DIR}/state.json
    let (c_code, c_resp) = json_request(
        &app_a,
        "POST",
        "/api/plugins/sync-ops/credentials",
        Some(json!({
            "id": "es-xmy-es",
            "name": "xmy-es",
            "kind": "database",
            "base_url": "http://es.internal:9200",
            "public_fields": { "username": "n-test-78s", "driver": "elasticsearch" },
            "secrets": { "password": "host-a-secret-999" }
        })),
    )
    .await;
    assert_eq!(c_code, StatusCode::OK, "seed Host A credential failed: {c_resp}");

    let (kv_code, kv_resp) = json_request(
        &app_a,
        "PUT",
        "/api/plugins/sync-ops/data/connections/meta",
        Some(json!({ "value": { "group": "镜玩", "rev": 1 } })),
    )
    .await;
    assert_eq!(kv_code, StatusCode::OK, "seed Host A KV failed: {kv_resp}");

    let data_dir_a = data_a.join("plugin-data/sync-ops");
    std::fs::create_dir_all(&data_dir_a).unwrap();
    std::fs::write(
        data_dir_a.join("state.json"),
        r#"{"origin":"host-a","version":1}"#,
    )
    .unwrap();

    // Verify Host A pack ETag / 304 works
    let pack_resp = app_a
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/plugins/sync-ops/pack")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pack_resp.status(), StatusCode::OK);
    let pack_etag = pack_resp
        .headers()
        .get("etag")
        .expect("pack must carry ETag")
        .to_str()
        .unwrap()
        .to_owned();
    let pack_304 = app_a
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/plugins/sync-ops/pack")
                .header("if-none-match", &pack_etag)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pack_304.status(), StatusCode::NOT_MODIFIED);

    // Bind Host A on an ephemeral real loopback TCP port
    let listener_a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_a = listener_a.local_addr().unwrap();
    let host_a_url = format!("http://{addr_a}");
    let server_a = tokio::spawn(async move {
        let _ = axum::serve(listener_a, app_a).await;
    });

    // Verify Client B starts empty (no `sync-ops`, no `es-xmy-es`)
    let (b_pre_code, b_pre_list) = json_request(&app_b, "GET", "/api/plugins", None).await;
    assert_eq!(b_pre_code, StatusCode::OK);
    assert!(
        !b_pre_list["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["manifest"]["id"] == "sync-ops"),
        "Client B should not have sync-ops before P2P sync"
    );
    assert!(creds_b.get_view("es-xmy-es").unwrap().is_none());

    // 2. Client B attaches to Host A via POST /api/plugins/sync/peer (Host A -> Client B)
    let (sync_code, sync_resp) = json_request(
        &app_b,
        "POST",
        "/api/plugins/sync/peer",
        Some(json!({
            "peer_base_url": host_a_url,
            "peer_host_id": "host-a-node",
            "sync_now": true
        })),
    )
    .await;
    assert_eq!(sync_code, StatusCode::OK, "peer sync failed: {sync_resp}");
    assert_eq!(sync_resp["status"]["active"], json!(true));
    assert_eq!(sync_resp["status"]["plugins_synced"], json!(1));
    assert_eq!(sync_resp["status"]["credentials_applied"], json!(1));
    assert_eq!(sync_resp["status"]["kv_applied"], json!(1));
    assert!(sync_resp["status"]["files_synced"].as_u64().unwrap_or(0) >= 1);

    // 3. Client B now executes `sync-ops` 100% LOCALLY on Client B (NOT on Host A!)
    let (rpc_code, rpc_resp) = json_request(
        &app_b,
        "POST",
        "/api/plugins/sync-ops/rpc",
        Some(json!({ "method": "ping_local", "params": {} })),
    )
    .await;
    assert_eq!(rpc_code, StatusCode::OK, "local RPC on Client B failed: {rpc_resp}");
    let rpc_data_dir = rpc_resp["result"]["plugin_data_dir"]
        .as_str()
        .unwrap_or("");
    assert!(
        rpc_data_dir.starts_with(&data_b.display().to_string()),
        "RPC must execute on Client B local data_dir ({}), got {rpc_data_dir}",
        data_b.display()
    );

    // 4. Client B decrypted Vault secret matches Host A (re-encrypted under Client B's own master key!)
    let resolved_b = creds_b.resolve_unscoped("es-xmy-es").expect("es-xmy-es on Client B");
    assert_eq!(resolved_b.field("password"), Some("host-a-secret-999"));
    assert_eq!(
        resolved_b.view.public_fields.get("username").map(String::as_str),
        Some("n-test-78s")
    );

    // Verify KV & ${DATA_DIR}/state.json synced to Client B
    let (b_kv_code, b_kv_resp) =
        json_request(&app_b, "GET", "/api/plugins/sync-ops/data/connections/meta", None).await;
    assert_eq!(b_kv_code, StatusCode::OK);
    assert_eq!(b_kv_resp["entry"]["value"]["group"], json!("镜玩"));
    let state_b = std::fs::read_to_string(data_b.join("plugin-data/sync-ops/state.json")).unwrap();
    assert!(state_b.contains("host-a"));

    // 5. Reverse direction (Client B -> Host A): edit Vault, KV, and DATA_DIR on Client B
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let (b_cred_code, b_cred_resp) = json_request(
        &app_b,
        "POST",
        "/api/plugins/sync-ops/credentials",
        Some(json!({
            "id": "mysql-from-b",
            "name": "Local MySQL",
            "kind": "database",
            "base_url": "mysql://127.0.0.1:3306",
            "public_fields": { "username": "root" },
            "secrets": { "password": "client-b-secret-777" }
        })),
    )
    .await;
    assert_eq!(b_cred_code, StatusCode::OK, "Client B upsert cred failed: {b_cred_resp}");

    let (b_kv2_code, _) = json_request(
        &app_b,
        "PUT",
        "/api/plugins/sync-ops/data/connections/meta",
        Some(json!({ "value": { "group": "镜玩", "rev": 2, "edited_on": "client-b" } })),
    )
    .await;
    assert_eq!(b_kv2_code, StatusCode::OK);

    // Ensure newer mtime for DATA_DIR file sync LWW
    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    std::fs::write(
        data_b.join("plugin-data/sync-ops/state.json"),
        r#"{"origin":"client-b","version":2}"#,
    )
    .unwrap();

    // Wait briefly for Client B's automatic write-through push (220ms debounce) -> verify Host A receives
    // Vault credential, KV update, AND updated `${DATA_DIR}/state.json` (steps 3, 4, and 5 of sync cycle).
    let mut pushed_to_a = false;
    for _ in 0..30 {
        let has_cred = creds_a.get_view("mysql-from-b").unwrap().is_some();
        let has_state = std::fs::read_to_string(data_dir_a.join("state.json"))
            .map(|s| s.contains("client-b"))
            .unwrap_or(false);
        if has_cred && has_state {
            pushed_to_a = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(
        pushed_to_a,
        "Client B local Vault/DATA_DIR writes must automatically write-through push back to Host A"
    );
    let resolved_a_new = creds_a
        .resolve_unscoped("mysql-from-b")
        .expect("Host A should decrypt mysql-from-b");
    assert_eq!(resolved_a_new.field("password"), Some("client-b-secret-777"));

    // Verify Host A also received updated `${DATA_DIR}/state.json`
    let state_a_after = std::fs::read_to_string(data_dir_a.join("state.json")).unwrap();
    assert!(
        state_a_after.contains("client-b"),
        "Host A DATA_DIR state.json should update to Client B's newer write: {state_a_after}"
    );

    // 6. Deletion tombstone propagation (Client B deletes `es-xmy-es` & KV key -> Host A deletes both!)
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let (del_cred_code, _) = json_request(
        &app_b,
        "DELETE",
        "/api/plugins/sync-ops/credentials/es-xmy-es",
        None,
    )
    .await;
    assert_eq!(del_cred_code, StatusCode::OK);

    let (del_kv_code, _) = json_request(
        &app_b,
        "DELETE",
        "/api/plugins/sync-ops/data/connections/meta",
        None,
    )
    .await;
    assert_eq!(del_kv_code, StatusCode::OK);

    // Wait for automatic write-through push of tombstones to Host A
    let mut deleted_on_a = false;
    for _ in 0..25 {
        if creds_a.get_view("es-xmy-es").unwrap().is_none() {
            deleted_on_a = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(deleted_on_a, "Credential deletion tombstone must propagate from Client B to Host A");

    // Confirm Host A KV key was also tombstoned via HTTP
    let http_client = reqwest::Client::new();
    let kv_check = http_client
        .get(format!("{host_a_url}/api/plugins/sync-ops/data/connections/meta"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        kv_check.status(),
        reqwest::StatusCode::NOT_FOUND,
        "KV deletion tombstone must propagate from Client B to Host A"
    );

    // 7. Detach peer sync cleanly
    let (detach_code, detach_resp) = json_request(
        &app_b,
        "POST",
        "/api/plugins/sync/peer",
        Some(json!({ "peer_base_url": null, "sync_now": false })),
    )
    .await;
    assert_eq!(detach_code, StatusCode::OK);
    assert_eq!(detach_resp["status"]["active"], json!(false));

    server_a.abort();
}

#[tokio::test]
async fn managed_runtime_status_and_ensure_endpoints_e2e() {
    let tmp = tempdir().unwrap();
    let workspace_root = tmp.path().join("workspace");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&workspace_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let paths = DataPaths::new(data_dir.clone(), data_dir.join("astmora.db"));
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();
    let config = ConfigStore::from_shared(shared_db.clone()).unwrap();
    let credentials = CredentialStore::from_shared(paths.data_dir(), shared_db.clone()).unwrap();
    let llm = LlmHub::from_env(Some(LlmStore::from_shared(shared_db.clone()).unwrap())).unwrap();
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
    .with_credentials(credentials)
    .with_runtime_mode(RuntimeMode::ConsumerApp);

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
        BrowserManager::new(data_dir),
    );

    // 1. List managed runtimes (`node` and `python3`)
    let (code, resp) = json_request(&app, "GET", "/api/plugins/runtimes", None).await;
    assert_eq!(code, StatusCode::OK, "GET /api/plugins/runtimes failed: {resp}");
    assert_eq!(resp["ok"], json!(true));
    let runtimes = resp["runtimes"].as_array().expect("runtimes array");
    assert!(
        runtimes.iter().any(|r| r["name"] == "node"),
        "expected node entry in {resp}"
    );
    assert!(
        runtimes.iter().any(|r| r["name"] == "python3"),
        "expected python3 entry in {resp}"
    );

    // 2. Ensure `node` succeeds (resolves system >= 22.13 or provisions managed runtime)
    let (ensure_code, ensure_resp) =
        json_request(&app, "POST", "/api/plugins/runtimes/node/ensure", None).await;
    assert_eq!(
        ensure_code,
        StatusCode::OK,
        "POST /api/plugins/runtimes/node/ensure failed: {ensure_resp}"
    );
    assert_eq!(ensure_resp["runtime"]["name"], json!("node"));
    assert_eq!(ensure_resp["runtime"]["available"], json!(true));
    assert_eq!(ensure_resp["runtime"]["state"], json!("ready"));

    // 3. Reject unknown runtime names cleanly with 400
    let (bad_code, _) =
        json_request(&app, "POST", "/api/plugins/runtimes/ruby/ensure", None).await;
    assert_eq!(bad_code, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn external_skills_http_routes_inspect_install_update_uninstall_and_enforce_trust() {
    let tmp = tempdir().unwrap();
    let workspace_root = tmp.path().join("workspace");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&workspace_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    // Seed a real Workbench App (`ops-demo`) under `_ai/apps/ops-demo/`
    let app_dir = workspace_root.join("_ai/apps/ops-demo");
    std::fs::create_dir_all(&app_dir).unwrap();
    std::fs::write(
        app_dir.join("APP.yaml"),
        "schema_version: 1\nid: ops-demo\nname: 运维演示台\nversion: 1.0.0\ncategory: ops\ndescription: 端到端测试运维应用\nagent:\n  guide: SKILL.md\n",
    )
    .unwrap();
    std::fs::write(
        app_dir.join("SKILL.md"),
        "---\nname: ops-demo\ndescription: \"v1\"\n---\n\n# Ops Demo v1\n",
    )
    .unwrap();

    let paths = DataPaths::new(data_dir.clone(), data_dir.join("astmora.db"));
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();
    let config = ConfigStore::from_shared(shared_db.clone()).unwrap();
    let credentials = CredentialStore::from_shared(paths.data_dir(), shared_db.clone()).unwrap();
    let llm = LlmHub::from_env(Some(LlmStore::from_shared(shared_db.clone()).unwrap())).unwrap();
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
    .with_credentials(credentials)
    .with_runtime_mode(RuntimeMode::ConsumerApp);

    let app = router_with_extensions(
        AppState {
            llm,
            runtime,
            workspace_root: workspace_root.clone(),
            bus,
            devices,
            shared_db,
            config,
        },
        BrowserManager::new(data_dir),
    );

    // 1. Both `/api/plugins/{id}/external-skills` and `/api/apps/workbench/{id}/external-skills` work
    let (code_p, status_p) =
        json_request(&app, "GET", "/api/plugins/ops-demo/external-skills", None).await;
    assert_eq!(code_p, StatusCode::OK, "GET plugins external-skills failed: {status_p}");
    assert_eq!(status_p["ok"], json!(true));
    assert_eq!(status_p["plugin_id"], json!("ops-demo"));
    assert_eq!(status_p["has_skill_doc"], json!(true));
    let targets = status_p["targets"].as_array().expect("targets array");
    for expected in ["codex", "claude", "grok", "agy", "pi", "cursor", "opencode", "gemini", "agents"] {
        assert!(
            targets.iter().any(|t| t["id"] == expected),
            "missing expected external tool `{expected}` in {status_p}"
        );
    }

    let (code_w, status_w) =
        json_request(&app, "GET", "/api/apps/workbench/ops-demo/external-skills", None).await;
    assert_eq!(code_w, StatusCode::OK);
    assert_eq!(status_w["source_sha256"], status_p["source_sha256"]);

    // 2. Install into isolated custom skills directory, verify file content and idempotent rerun
    let custom_root = tmp.path().join("custom-agent-skills");
    let custom_str = custom_root.to_string_lossy().into_owned();
    let (inst_code, inst_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/ops-demo/external-skills/install",
        Some(json!({ "custom_dir": custom_str })),
    )
    .await;
    assert_eq!(inst_code, StatusCode::OK, "install failed: {inst_resp}");
    assert_eq!(inst_resp["results"][0]["action"], json!("installed"));
    let written = custom_root.join("ops-demo/SKILL.md");
    assert!(written.is_file());
    assert!(std::fs::read_to_string(&written).unwrap().contains("Ops Demo v1"));

    let (rerun_code, rerun_resp) = json_request(
        &app,
        "POST",
        "/api/apps/workbench/ops-demo/external-skills/install",
        Some(json!({ "custom_dir": custom_str })),
    )
    .await;
    assert_eq!(rerun_code, StatusCode::OK);
    assert_eq!(rerun_resp["results"][0]["action"], json!("unchanged"));

    // 3. Update source SKILL.md -> re-calling install reports `updated` and refreshes file on disk
    std::fs::write(
        app_dir.join("SKILL.md"),
        "---\nname: ops-demo\ndescription: \"v2\"\n---\n\n# Ops Demo v2\n",
    )
    .unwrap();
    let (upd_code, upd_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/ops-demo/external-skills/install",
        Some(json!({ "custom_dir": custom_str })),
    )
    .await;
    assert_eq!(upd_code, StatusCode::OK);
    assert_eq!(upd_resp["results"][0]["action"], json!("updated"));
    assert!(std::fs::read_to_string(&written).unwrap().contains("Ops Demo v2"));

    // 4. Reject unknown targets and path traversal cleanly with 400
    let (bad_target_code, _) = json_request(
        &app,
        "POST",
        "/api/plugins/ops-demo/external-skills/install",
        Some(json!({ "targets": ["nonexistent-tool"] })),
    )
    .await;
    assert_eq!(bad_target_code, StatusCode::BAD_REQUEST);

    let (trav_code, _) = json_request(
        &app,
        "POST",
        "/api/plugins/ops-demo/external-skills/install",
        Some(json!({ "custom_dir": "/tmp/../etc/skills" })),
    )
    .await;
    assert_eq!(trav_code, StatusCode::BAD_REQUEST);

    // 5. Uninstall removes SKILL.md cleanly
    let (un_code, un_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/ops-demo/external-skills/uninstall",
        Some(json!({ "custom_dir": custom_str })),
    )
    .await;
    assert_eq!(un_code, StatusCode::OK, "uninstall failed: {un_resp}");
    assert_eq!(un_resp["results"][0]["action"], json!("uninstalled"));
    assert!(!written.exists());

    // 6. Direct-content routes (`/api/plugins/external-skills/{inspect,install,uninstall}`)
    //    allow a local client in Attach mode to sync a remote-only app's SKILL.md even when that
    //    app is NOT installed on the local daemon.
    let remote_skill = "---\nname: remote-only-ops\ndescription: \"remote ops\"\n---\n\n# Remote Ops v1\n";
    let (dir_ins_code, dir_ins_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/external-skills/inspect",
        Some(json!({
            "plugin_id": "remote-only-ops",
            "plugin_name": "远端运维工作台",
            "version": "1.5.0",
            "skill_body": remote_skill,
        })),
    )
    .await;
    assert_eq!(dir_ins_code, StatusCode::OK, "direct inspect failed: {dir_ins_resp}");
    assert_eq!(dir_ins_resp["plugin_id"], json!("remote-only-ops"));
    assert_eq!(dir_ins_resp["has_skill_doc"], json!(true));

    let (dir_inst_code, dir_inst_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/external-skills/install",
        Some(json!({
            "plugin_id": "remote-only-ops",
            "plugin_name": "远端运维工作台",
            "version": "1.5.0",
            "skill_body": remote_skill,
            "custom_dir": custom_str,
        })),
    )
    .await;
    assert_eq!(dir_inst_code, StatusCode::OK, "direct install failed: {dir_inst_resp}");
    assert_eq!(dir_inst_resp["results"][0]["action"], json!("installed"));
    let remote_written = custom_root.join("remote-only-ops/SKILL.md");
    assert!(remote_written.is_file());
    let written_bytes = std::fs::read(&remote_written).unwrap();
    // Must be clean UTF-8 without BOM so YAML frontmatter `---` parses everywhere.
    assert!(!written_bytes.starts_with(&[0xEF, 0xBB, 0xBF]));
    assert!(String::from_utf8(written_bytes).unwrap().contains("Remote Ops v1"));

    // Invalid plugin_id (path traversal) is rejected cleanly with 400
    let (bad_id_code, _) = json_request(
        &app,
        "POST",
        "/api/plugins/external-skills/install",
        Some(json!({
            "plugin_id": "../escape",
            "skill_body": remote_skill,
            "custom_dir": custom_str,
        })),
    )
    .await;
    assert_eq!(bad_id_code, StatusCode::BAD_REQUEST);

    let (dir_un_code, dir_un_resp) = json_request(
        &app,
        "POST",
        "/api/plugins/external-skills/uninstall",
        Some(json!({
            "plugin_id": "remote-only-ops",
            "custom_dir": custom_str,
        })),
    )
    .await;
    assert_eq!(dir_un_code, StatusCode::OK, "direct uninstall failed: {dir_un_resp}");
    assert_eq!(dir_un_resp["results"][0]["action"], json!("uninstalled"));
    assert!(!remote_written.exists());
}
