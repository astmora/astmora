use std::{net::SocketAddr, time::Duration};

use astmora_server::{
    browser::BrowserManager,
    bus::AttentionBus,
    capability::CapabilityRegistry,
    config::ConfigStore,
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, CollabStore, CredentialStore, DataPaths,
        HubTaskStore, ScheduleStore, SessionStore,
    },
    http::{router_with_browser_and_web_access, AppState},
    llm::{LlmHub, LlmStore},
    memory::MemoryStore,
    projects::ProjectStore,
    runtime::{CompactPolicy, Runtime, RuntimeMode},
    web_access::ServerWebAccess,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;

async fn spawn_test_server() -> (SocketAddr, ServerWebAccess, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join(".data");
    let db_path = data_dir.join("test.db");
    let paths = DataPaths::new(data_dir.clone(), db_path);
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();
    let config = ConfigStore::from_shared(shared_db.clone()).unwrap();
    let llm = LlmHub::from_env(LlmStore::from_shared(shared_db.clone()).ok()).unwrap();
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
    let projects = ProjectStore::from_shared(shared_db.clone(), None).unwrap();
    let credentials = CredentialStore::from_shared(paths.data_dir(), shared_db).unwrap();
    let capabilities = CapabilityRegistry::discover(dir.path());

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
        CompactPolicy::from_env(),
        dir.path(),
    )
    .with_credentials(credentials.clone())
    .with_runtime_mode(RuntimeMode::ConsumerApp)
    .with_capability_plugin_enabled(false);

    let browser = BrowserManager::new(data_dir);
    let web_access = ServerWebAccess::new(config.clone(), dir.path());

    let spa_dir = dir.path().join("spa");
    std::fs::create_dir_all(spa_dir.join("assets")).unwrap();
    std::fs::write(
        spa_dir.join("index.html"),
        "<!doctype html><html><body>TEST-SPA</body></html>",
    )
    .unwrap();
    web_access.set_disk_fallback(spa_dir).await;

    let app = router_with_browser_and_web_access(
        AppState {
            llm,
            runtime,
            workspace_root: dir.path().to_path_buf(),
            bus,
            devices,
            projects,
            config,
        },
        browser,
        web_access.clone(),
    );
    web_access.attach_api_router(app.clone()).await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    (addr, web_access, dir)
}

#[tokio::test]
async fn server_web_access_defaults_off_and_gates_spa_api_and_browser_mutation() {
    let (api_addr, web_access, _dir) = spawn_test_server().await;
    let client = reqwest::Client::new();

    // 1. Default state is disabled; API port serves /health but NOT web UI on /
    let initial: Value = client
        .get(format!("http://{api_addr}/api/web-access"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(initial["enabled"], false);
    assert_eq!(initial["running"], false);

    // 1. Default state is disabled; API port serves /health. The API root `/`
    //    no longer returns a bare 404 (issue #70): it returns a friendly JSON
    //    pointer to the Web Access listener where the actual Web UI lives.
    let root_on_api: Value = client
        .get(format!("http://{api_addr}/"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        root_on_api["message"],
        "这是 Astmora 的 API 端口；Web 工作台由独立的 Web Access 监听器伺服。"
    );
    assert_eq!(root_on_api["web"]["running"], false);

    // 2. Reserve an ephemeral port and enable Web Access via loopback API
    let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let web_port = probe.local_addr().unwrap().port();
    drop(probe);

    let enabled: Value = client
        .put(format!("http://{api_addr}/api/web-access"))
        .json(&json!({
            "enabled": true,
            "port": web_port,
            "allow_lan": false,
            "require_token": false
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(enabled["enabled"], true);
    assert_eq!(enabled["running"], true);
    assert_eq!(enabled["port"], web_port);

    // 3. Web Access port serves embedded SPA + client routes + in-process API
    let html = client
        .get(format!("http://127.0.0.1:{web_port}/"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(html.contains("<!doctype html>"));

    let health = client
        .get(format!("http://127.0.0.1:{web_port}/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status(), reqwest::StatusCode::OK);

    // 4. Web Access port forbids mutating /api/web-access from a browser
    let blocked = client
        .put(format!("http://127.0.0.1:{web_port}/api/web-access"))
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), reqwest::StatusCode::FORBIDDEN);

    // 5. Turning OFF via loopback API immediately closes the web port
    let disabled: Value = client
        .put(format!("http://{api_addr}/api/web-access"))
        .json(&json!({ "enabled": false, "port": web_port }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(disabled["enabled"], false);
    assert_eq!(disabled["running"], false);

    let refused = client
        .get(format!("http://127.0.0.1:{web_port}/"))
        .timeout(Duration::from_secs(1))
        .send()
        .await;
    assert!(
        refused.is_err(),
        "disabled web port must refuse connections"
    );

    web_access.shutdown().await;
}

/// #70 (M2-E4): first-boot default / kill switch / persisted-off reboot semantics.
/// The three scenarios share one #[tokio::test] so the process-global
/// `ASTMORA_WEB_*` env mutations cannot race other tests.
#[tokio::test]
async fn web_workbench_first_boot_default_env_switch_and_reboot_semantics() {
    let (api_addr, web_access, dir) = spawn_test_server().await;
    let client = reqwest::Client::new();

    // --- Scenario A: pristine home + apply_on_startup(None) starts the listener.
    let initial: Value = client
        .get(format!("http://{api_addr}/api/web-access"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        initial["enabled"], false,
        "pristine home must default to disabled in persisted state"
    );

    // Reserve an ephemeral port for the web listener (avoid clashing with anything
    // else bound to 3000 on the dev machine).
    let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let web_port = probe.local_addr().unwrap().port();
    drop(probe);
    std::env::set_var("ASTMORA_WEB_PORT", web_port.to_string());

    web_access.apply_on_startup(None).await;
    std::env::remove_var("ASTMORA_WEB_PORT");

    let view = web_access.state_view(false).await;
    assert!(
        view.running,
        "web listener must be running after first boot"
    );
    assert_eq!(view.port, web_port);
    assert!(!view.require_token, "first-boot default is open (no token)");

    // The README step-4 URL serves the SPA with 200 (embedded dist takes
    // precedence over the disk fallback fixture, so assert on the html shell).
    let root = client
        .get(format!("http://127.0.0.1:{web_port}/"))
        .send()
        .await
        .unwrap();
    assert_eq!(root.status(), reqwest::StatusCode::OK);
    let body = root.text().await.unwrap();
    assert!(body.contains("<!doctype html") || body.contains("TEST-SPA"));

    // API port still serves /health and now returns a friendly JSON hint on `/`
    // instead of a bare 404.
    let health = client
        .get(format!("http://{api_addr}/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status(), reqwest::StatusCode::OK);

    let hint: Value = client
        .get(format!("http://{api_addr}/"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        hint["message"],
        "这是 Astmora 的 API 端口；Web 工作台由独立的 Web Access 监听器伺服。"
    );
    assert_eq!(hint["web"]["running"], true);
    assert_eq!(hint["web"]["port"], web_port);
    assert_eq!(hint["web"]["url"], format!("http://127.0.0.1:{web_port}"));

    // --- Scenario B: ASTMORA_WEB_ACCESS=0 keeps the listener off after a reboot
    // of the manager (pristine persisted state: off via update()).
    let _ = web_access
        .update(astmora_server::web_access::SetServerWebAccessInput {
            enabled: false,
            port: Some(web_port),
            allow_lan: None,
            require_token: None,
            access_token: None,
            regenerate_token: false,
        })
        .await
        .unwrap();
    std::env::set_var("ASTMORA_WEB_ACCESS", "0");
    web_access.apply_on_startup(None).await;
    let view = web_access.state_view(false).await;
    assert!(
        !view.running,
        "ASTMORA_WEB_ACCESS=0 must keep the web listener off"
    );
    assert!(!view.enabled);
    std::env::remove_var("ASTMORA_WEB_ACCESS");

    web_access.shutdown().await;

    // --- Scenario C: a persisted off record survives a real manager reboot
    // (fresh ServerWebAccess over the same sqlite store) without the env var.
    // The update() above persisted enabled=false for this store.
    let rebooted = astmora_server::web_access::ServerWebAccess::new(
        web_config_store_from(dir.path()),
        dir.path(),
    );
    rebooted.apply_on_startup(None).await;
    let view = rebooted.state_view(false).await;
    assert!(!view.running, "persisted off must survive reboot");
    assert!(!view.enabled);

    web_access.shutdown().await;
    rebooted.shutdown().await;
}

/// Re-open a ConfigStore over the same temp sqlite so the reboot test reads the
/// persisted record written by the first manager.
fn web_config_store_from(dir: &std::path::Path) -> astmora_server::config::ConfigStore {
    let db_path = dir.join(".data").join("test.db");
    let shared = astmora_server::domain::open_shared_sqlite(&db_path).unwrap();
    astmora_server::config::ConfigStore::from_shared(shared).unwrap()
}
