use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use axum::{
    body::Body,
    extract::{ConnectInfo, Request},
    http::StatusCode,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tower::ServiceExt;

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
    http::{router_with_daemon_and_web_access, AppState},
    llm::{LlmHub, LlmStore},
    memory::MemoryStore,
    projects::ProjectStore,
    runtime::{CompactPolicy, Runtime, RuntimeMode},
    web_access::ServerWebAccess,
};

async fn spawn_test_daemon() -> (SocketAddr, axum::Router, tempfile::TempDir) {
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
    .with_credentials(credentials)
    .with_runtime_mode(RuntimeMode::ConsumerApp)
    .with_capability_plugin_enabled(false);

    let browser = BrowserManager::new(data_dir);
    let web_access = ServerWebAccess::new(config.clone(), dir.path());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let daemon = DaemonManager::new(
        config.clone(),
        dir.path().to_path_buf(),
        addr.port(),
        addr.to_string(),
    );

    let app = router_with_daemon_and_web_access(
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
        web_access,
        daemon,
    );

    let app_for_serve = app.clone();
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app_for_serve.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    (addr, app, dir)
}

#[tokio::test]
async fn daemon_info_pairing_ticket_exchange_and_remote_auth_work_end_to_end() {
    let (addr, app, _dir) = spawn_test_daemon().await;
    let client = reqwest::Client::new();

    // 1. GET /api/daemon/info reports daemon identity and loopback endpoint
    let info: Value = client
        .get(format!("http://{addr}/api/daemon/info"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(info["daemon_id"].as_str().unwrap().starts_with("dm_"));
    assert_eq!(info["port"], addr.port());
    let endpoints = info["endpoints"].as_array().unwrap();
    assert!(endpoints.iter().any(
        |e| e["kind"] == "loopback" && e["url"] == format!("http://127.0.0.1:{}", addr.port())
    ));

    // 2. POST /api/pair/create generates URI + SVG + ASCII QR
    let ticket: Value = client
        .post(format!("http://{addr}/api/pair/create"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let code = ticket["code"].as_str().unwrap().to_owned();
    assert_eq!(code.len(), 8);
    assert!(ticket["pair_uri"]
        .as_str()
        .unwrap()
        .starts_with("astmora://pair?"));
    assert!(ticket["qr_svg"].as_str().unwrap().contains("<svg"));
    assert!(!ticket["qr_ascii"].as_str().unwrap().trim().is_empty());

    // 3. POST /api/pair/exchange succeeds once and rejects replay
    let exch = client
        .post(format!("http://{addr}/api/pair/exchange"))
        .json(&json!({
            "code": code,
            "device_name": "pixel-phone",
            "client_type": "android",
            "os": "android"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(exch.status(), reqwest::StatusCode::OK);
    let exch_body: Value = exch.json().await.unwrap();
    let device_id = exch_body["device_id"].as_str().unwrap().to_owned();
    let device_token = exch_body["device_token"].as_str().unwrap().to_owned();
    assert!(device_token.starts_with("astm_dev_"));
    let exch_endpoints = exch_body["endpoints"].as_array().unwrap();
    assert!(!exch_endpoints.is_empty());
    if endpoints.iter().any(|e| e["kind"] != "loopback") {
        assert!(
            !exch_endpoints.iter().any(|e| e["kind"] == "loopback"),
            "exchange_pairing_code must omit loopback endpoints when non-loopback endpoints exist: {exch_endpoints:?}"
        );
    }

    let replay = client
        .post(format!("http://{addr}/api/pair/exchange"))
        .json(&json!({ "code": code, "device_name": "attacker" }))
        .send()
        .await
        .unwrap();
    assert_eq!(replay.status(), reqwest::StatusCode::UNAUTHORIZED);

    // 4. Enable require_remote_auth via loopback
    let auth_res = client
        .put(format!("http://{addr}/api/daemon/auth"))
        .json(&json!({ "require_remote_auth": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(auth_res.status(), reqwest::StatusCode::OK);

    // Loopback remains passwordless
    let local_agents = client
        .get(format!("http://{addr}/api/agent"))
        .send()
        .await
        .unwrap();
    assert_eq!(local_agents.status(), reqwest::StatusCode::OK);

    // Simulated non-loopback TCP peer without token -> 401
    let remote_peer = ConnectInfo(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::new(192, 168, 31, 55)),
        54321,
    ));
    let mut req_no_tok = Request::builder()
        .uri("/api/agent")
        .body(Body::empty())
        .unwrap();
    req_no_tok.extensions_mut().insert(remote_peer);
    let resp_no_tok = app.clone().oneshot(req_no_tok).await.unwrap();
    assert_eq!(resp_no_tok.status(), StatusCode::UNAUTHORIZED);

    // Simulated non-loopback peer with issued Bearer token -> 200
    let mut req_with_tok = Request::builder()
        .uri("/api/agent")
        .header("authorization", format!("Bearer {device_token}"))
        .body(Body::empty())
        .unwrap();
    req_with_tok.extensions_mut().insert(remote_peer);
    let resp_with_tok = app.clone().oneshot(req_with_tok).await.unwrap();
    assert_eq!(resp_with_tok.status(), StatusCode::OK);

    // Simulated non-loopback peer requesting /api/daemon/info (exempt) -> 200
    let mut req_info = Request::builder()
        .uri("/api/daemon/info")
        .body(Body::empty())
        .unwrap();
    req_info.extensions_mut().insert(remote_peer);
    let resp_info = app.clone().oneshot(req_info).await.unwrap();
    assert_eq!(resp_info.status(), StatusCode::OK);

    // 5. Revoke device and verify token is rejected immediately
    let revoke = client
        .delete(format!("http://{addr}/api/pair/devices/{device_id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(revoke.status(), reqwest::StatusCode::OK);

    let mut req_revoked = Request::builder()
        .uri("/api/agent")
        .header("authorization", format!("Bearer {device_token}"))
        .body(Body::empty())
        .unwrap();
    req_revoked.extensions_mut().insert(remote_peer);
    let resp_revoked = app.clone().oneshot(req_revoked).await.unwrap();
    assert_eq!(resp_revoked.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn remote_node_pairs_registers_acp_and_binds_agent_session_end_to_end() {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let (addr, _app, _dir) = spawn_test_daemon().await;
    let client = reqwest::Client::new();

    // 1. Host (Computer A) requires remote auth & sets a non-loopback public URL, then issues pairing ticket
    assert_eq!(
        client
            .put(format!("http://{addr}/api/daemon/auth"))
            .json(&json!({
                "require_remote_auth": true,
                "public_urls": ["https://host-a.example.test"]
            }))
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::OK
    );

    let ticket: Value = client
        .post(format!("http://{addr}/api/pair/create"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let code = ticket["code"].as_str().unwrap().to_owned();

    // 2. Peer (Computer B) exchanges pairing code for device_token
    let exch: Value = client
        .post(format!("http://{addr}/api/pair/exchange"))
        .json(&json!({
            "code": code,
            "device_name": "win-pc-b",
            "client_type": "desktop",
            "os": "windows"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let device_token = exch["device_token"].as_str().unwrap().to_owned();
    let remote_exch_endpoints = exch["endpoints"].as_array().unwrap();
    assert!(
        remote_exch_endpoints
            .iter()
            .any(|e| e["url"] == "https://host-a.example.test"),
        "expected public URL in exchange endpoints: {remote_exch_endpoints:?}"
    );
    assert!(
        !remote_exch_endpoints
            .iter()
            .any(|e| e["kind"] == "loopback"),
        "exchange endpoints must omit loopback when non-loopback endpoints exist: {remote_exch_endpoints:?}"
    );

    // 3. Peer connects WebSocket with ?token=... and advertises fullDisk + ACP agent
    let ws_url = format!("ws://{addr}/ws?token={device_token}");
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    let hello = json!({
        "type": "hello",
        "clientId": "dev-pc-b",
        "clientType": "desktop",
        "protocolVersion": 1,
        "name": "Windows PC B",
        "os": "windows",
        "hands": true,
        "fullDisk": true,
        "workspace": "ALL_DRIVES",
        "acpAgents": [
            { "id": "claude", "name": "Claude Code", "available": true }
        ]
    });
    ws.send(Message::Text(hello.to_string().into()))
        .await
        .unwrap();

    // Wait for registration to settle
    let mut registered = false;
    for _ in 0..20 {
        let resp: Value = client
            .get(format!(
                "http://{addr}/api/llm/acp/agents?device_id=dev-pc-b"
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if resp["agents"].as_array().is_some_and(|arr| {
            arr.iter()
                .any(|a| a["id"] == "claude" && a["available"] == true)
        }) {
            registered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        registered,
        "Computer B claude ACP should register with Computer A"
    );

    // 4. Create Agent 'coder-b' bound to dev-pc-b with engine acp:claude
    let create_res = client
        .post(format!("http://{addr}/api/agent"))
        .json(&json!({
            "id": "coder-b",
            "name": "程序员 B",
            "description": "Remote coder on PC B",
            "device_id": "dev-pc-b",
            "engine": "acp:claude"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(create_res.status(), reqwest::StatusCode::OK);

    // 5. Confirm agent & its main session both carry device binding, device_name & remote ACP engine
    assert_eq!(
        astmora_server::devices::extract_default_cwd_from_workspace_label(
            "ALL_DRIVES (C:\\Users\\Alex)"
        )
        .as_deref(),
        Some("C:\\Users\\Alex")
    );
    let create_body: Value = create_res.json().await.unwrap();
    assert_eq!(create_body["agent"]["device_name"], "Windows PC B");

    let list_res: Value = client
        .get(format!("http://{addr}/api/agent"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let listed_coder = list_res["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "coder-b")
        .unwrap();
    assert_eq!(listed_coder["device_name"], "Windows PC B");

    let detail: Value = client
        .get(format!("http://{addr}/api/agent/coder-b"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["agent"]["device_id"], "dev-pc-b");
    assert_eq!(detail["agent"]["device_name"], "Windows PC B");
    let main_sess = detail["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "main")
        .unwrap();
    assert_eq!(main_sess["engine"]["type"], "acp");
    assert_eq!(main_sess["engine"]["agent_id"], "claude");
    assert_eq!(main_sess["acp_device"], "dev-pc-b");

    for (agent_id, req_acp_device, expected_acp_device) in [
        ("coder-b-empty-acp", "", "dev-pc-b"),
        ("coder-b-local-acp", "local", "local"),
    ] {
        let res = client
            .post(format!("http://{addr}/api/agent"))
            .json(&json!({
                "id": agent_id,
                "name": agent_id,
                "description": "Regression check for create_agent acp_device handling",
                "device_id": "dev-pc-b",
                "acp_device": req_acp_device,
                "engine": "acp:claude"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), reqwest::StatusCode::OK);
        let det: Value = client
            .get(format!("http://{addr}/api/agent/{agent_id}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let sess = det["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "main")
            .unwrap();
        assert_eq!(sess["acp_device"], expected_acp_device);
    }

    // Cleanly drop WS
    let _ = ws.close(None).await;
    let _ = ws.next().await;
}
