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
    issues::WorkIssueStore,
    llm::{LlmHub, LlmStore},
    memory::MemoryStore,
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
    let issues = WorkIssueStore::from_shared(shared_db.clone()).unwrap();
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
    std::fs::write(spa_dir.join("index.html"), "<!doctype html><html><body>TEST-SPA</body></html>")
        .unwrap();
    web_access.set_disk_fallback(spa_dir).await;

    let app = router_with_browser_and_web_access(
        AppState {
            llm,
            runtime,
            workspace_root: dir.path().to_path_buf(),
            bus,
            devices,
            issues,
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

    let root_on_api = client
        .get(format!("http://{api_addr}/"))
        .send()
        .await
        .unwrap();
    assert_eq!(root_on_api.status(), reqwest::StatusCode::NOT_FOUND);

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
    assert!(refused.is_err(), "disabled web port must refuse connections");

    web_access.shutdown().await;
}
