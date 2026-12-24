use astmora_hub::{HubConfig, HubServer};
use astmora_server::{
    browser::BrowserManager,
    bus::AttentionBus,
    capability::CapabilityRegistry,
    config::ConfigStore,
    daemon::DaemonManager,
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, CollabStore, CredentialStore, DataPaths,
        HubTaskStore, ScheduleStore, SessionStore,
    },
    http::{daemon::AccountAuthPolicy, router_with_all_extensions_daemon_and_mesh, AppState},
    llm::{LlmHub, LlmStore},
    memory::MemoryStore,
    mesh::MeshManager,
    runtime::{CompactPolicy, Runtime, RuntimeMode},
    web_access::ServerWebAccess,
};
use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    Extension,
};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn read_json(resp: axum::response::Response) -> (StatusCode, Value) {
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    let json: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, json)
}

#[tokio::test]
async fn mandatory_account_auth_gate_blocks_until_email_login_and_relocks_on_logout() {
    std::env::set_var("ASTMORA_HUB_DEV_ECHO_EMAIL_CODE", "1");

    let hub = HubServer::start(HubConfig {
        http_bind: "127.0.0.1:0".parse().unwrap(),
        relay_bind: "127.0.0.1:0".parse().unwrap(),
        db_path: None,
        allow_register: true,
        allow_anonymous_enroll: false,
        ..HubConfig::default()
    })
    .await
    .expect("start hub");
    let hub_url = hub.http_url().as_str().trim_end_matches('/').to_owned();

    let dir = tempfile::tempdir().expect("tempdir");
    let data_dir = dir.path().join(".data");
    let db_path = data_dir.join("test.db");
    let paths = DataPaths::new(data_dir.clone(), db_path);
    let shared_db = open_shared_sqlite(paths.db_path()).expect("shared sqlite");
    let config = ConfigStore::from_shared(shared_db.clone()).expect("config");
    let llm = LlmHub::from_env(LlmStore::from_shared(shared_db.clone()).ok()).expect("llm");
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().expect("bootstrap hub");
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::from_shared(shared_db.clone()).expect("archive");
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).expect("memory");
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).expect("tasks");
    let schedules = ScheduleStore::from_shared(shared_db.clone()).expect("schedules");
    let collab = CollabStore::from_shared(shared_db.clone()).expect("collab");
    let bus = AttentionBus::from_shared(shared_db.clone()).expect("bus");
    let devices = DeviceHub::from_shared(shared_db.clone()).expect("devices");
    let shared_db_state = shared_db.clone();
    let credentials = CredentialStore::from_shared(paths.data_dir(), shared_db).expect("creds");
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
    .with_credentials(credentials)
    .with_runtime_mode(RuntimeMode::ConsumerApp)
    .with_capability_plugin_enabled(false);

    let browser = BrowserManager::new(data_dir);
    let web_access = ServerWebAccess::new(config.clone(), dir.path());
    let daemon = DaemonManager::new(
        config.clone(),
        dir.path().to_path_buf(),
        8000,
        "127.0.0.1:8000".into(),
    );
    let mesh = MeshManager::new(config.clone(), dir.path().join(".astmora"));

    let app = router_with_all_extensions_daemon_and_mesh(
        AppState {
            llm,
            runtime,
            workspace_root: dir.path().to_path_buf(),
            bus,
            devices,
            shared_db: shared_db_state,
            config,
        },
        browser,
        web_access,
        daemon,
        mesh.clone(),
    )
    .layer(Extension(AccountAuthPolicy { required: true }));

    // 1. Auth status reports unauthenticated + require_auth = true
    let (st, body) = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/auth/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["require_auth"], json!(true));
    assert_eq!(body["authenticated"], json!(false));

    // 2. Business API is strictly blocked with 401 account_login_required
    let (st, body) = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/agent")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], json!("account_login_required"));

    // 3. Send email OTP code via local daemon proxy
    let (st, send_body) = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/mesh/hub/email/send-code")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "hub_url": hub_url,
                            "email": "gate-user@example.com",
                            "purpose": "login"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "send-code response: {send_body}");
    let code = send_body["debug_code"]
        .as_str()
        .expect("dev debug code")
        .to_owned();

    // 4. Complete email OTP login via local daemon proxy
    let (st, login_body) = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/mesh/hub/email/login")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "hub_url": hub_url,
                            "email": "gate-user@example.com",
                            "code": code
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "email login response: {login_body}");
    assert_eq!(login_body["auth_mode"], json!("account"));
    assert_eq!(login_body["account_email"], json!("gate-user@example.com"));

    // 5. Business API is now unlocked!
    let (st, auth_after) = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/auth/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(auth_after["authenticated"], json!(true));
    assert_eq!(auth_after["account_email"], json!("gate-user@example.com"));

    let (st, _) = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/agent")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 6. Logout re-locks the business API immediately
    let (st, _) = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/mesh/hub/logout")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, locked_again) = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/agent")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(locked_again["error"], json!("account_login_required"));

    mesh.shutdown().await;
    hub.shutdown().await;
}
