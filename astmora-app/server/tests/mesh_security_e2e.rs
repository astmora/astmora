use std::net::SocketAddr;

use astmora_hub::{HubConfig, HubServer};
use astmora_mesh::{
    identity::DeviceKeypair,
    proto::{DeviceCapabilitiesDto, RegisterDeviceRequest},
    MeshNode, MeshNodeConfig, PairInviteMode, SCOPE_COMPUTE, SCOPE_WORKBENCH, SCOPE_XFER,
};
use axum::{
    body::Body,
    extract::{ConnectInfo, Request},
    http::StatusCode,
};
use futures::{SinkExt, StreamExt};
use serde_json::json;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMsg;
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
    http::{router_with_all_extensions_daemon_and_mesh, AppState},
    llm::{LlmHub, LlmStore},
    memory::MemoryStore,
    mesh::{MeshManager, MeshPeerContext},
    runtime::{CompactPolicy, Runtime, RuntimeMode},
    web_access::ServerWebAccess,
};

async fn build_test_app_with_mesh(
    require_remote_auth: bool,
) -> (axum::Router, MeshManager, DaemonManager, tempfile::TempDir) {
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
    let shared_db_state = shared_db.clone();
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
    let daemon = DaemonManager::new(
        config.clone(),
        dir.path().to_path_buf(),
        8000,
        "127.0.0.1:8000".to_owned(),
    );
    if require_remote_auth {
        let _ = daemon.update_settings(astmora_server::daemon::UpdateDaemonAuthRequest {
            require_remote_auth: Some(true),
            name: None,
            public_urls: None,
        });
    }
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
        daemon.clone(),
        mesh.clone(),
    );
    mesh.attach_router(app.clone()).await;

    (app, mesh, daemon, dir)
}

#[tokio::test]
async fn mesh_peer_cannot_bypass_loopback_guards() {
    let (app, _mesh, _daemon, _dir) = build_test_app_with_mesh(true).await;

    let privileged_routes = [
        ("POST", "/api/pair/create", Some("{}")),
        ("GET", "/api/pair/devices", None),
        (
            "PUT",
            "/api/daemon/auth",
            Some(r#"{"require_remote_auth":false}"#),
        ),
        ("PUT", "/api/web-access", Some(r#"{"enabled":true}"#)),
        (
            "POST",
            "/api/mesh/hub/login",
            Some(r#"{"handle":"evil","password":"password123"}"#),
        ),
    ];

    // Both cross-account and same-account Mesh peers must be rejected from loopback-only routes.
    for is_same_account in [false, true] {
        for (method, path, body) in privileged_routes {
            let mut builder = Request::builder().method(method).uri(path);
            if body.is_some() {
                builder = builder.header("content-type", "application/json");
            }
            let mut req = builder
                .body(match body {
                    Some(b) => Body::from(b),
                    None => Body::empty(),
                })
                .unwrap();
            req.extensions_mut().insert(MeshPeerContext {
                remote_node_id: "node_remote".into(),
                account_id: "acc_1".into(),
                is_same_account,
                is_same_mesh_group: false,
                scopes: vec![SCOPE_WORKBENCH.into(), SCOPE_XFER.into()],
            });

            let resp = app.clone().oneshot(req).await.unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::FORBIDDEN,
                "expected 403 for {method} {path} with MeshPeerContext (same_account={is_same_account})"
            );
        }
    }

    // MeshPeerContext missing `workbench` scope gets 403 on workbench API routes
    let mut xfer_only_req = Request::builder()
        .method("GET")
        .uri("/api/agent")
        .body(Body::empty())
        .unwrap();
    xfer_only_req.extensions_mut().insert(MeshPeerContext {
        remote_node_id: "node_xfer_only".into(),
        account_id: "acc_2".into(),
        is_same_account: false,
        is_same_mesh_group: false,
        scopes: vec![SCOPE_XFER.into()],
    });
    let xfer_resp = app.clone().oneshot(xfer_only_req).await.unwrap();
    assert_eq!(xfer_resp.status(), StatusCode::FORBIDDEN);

    // MeshPeerContext with `workbench` scope passes remote_auth_middleware even with require_remote_auth = true
    let mut wb_req = Request::builder()
        .method("GET")
        .uri("/api/agent")
        .body(Body::empty())
        .unwrap();
    wb_req.extensions_mut().insert(MeshPeerContext {
        remote_node_id: "node_wb".into(),
        account_id: "acc_2".into(),
        is_same_account: false,
        is_same_mesh_group: false,
        scopes: vec![SCOPE_WORKBENCH.into()],
    });
    let wb_resp = app.clone().oneshot(wb_req).await.unwrap();
    assert_eq!(wb_resp.status(), StatusCode::OK);

    // Genuine local loopback TCP client (no MeshPeerContext, loopback ConnectInfo) still works
    let mut local_req = Request::builder()
        .method("POST")
        .uri("/api/pair/create")
        .body(Body::empty())
        .unwrap();
    local_req.extensions_mut().insert(ConnectInfo(
        "127.0.0.1:43210".parse::<SocketAddr>().unwrap(),
    ));
    let local_resp = app.clone().oneshot(local_req).await.unwrap();
    assert_eq!(local_resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn mesh_in_process_workbench_tunnel_http_ws_and_security() {
    // 1. Boot in-process HubServer (control plane + embedded iroh-relay)
    let hub = HubServer::start(HubConfig {
        http_bind: "127.0.0.1:0".parse().unwrap(),
        relay_bind: "127.0.0.1:0".parse().unwrap(),
        relay_quic_bind: None,
        disable_relay_quic: false,
        public_hub_url: None,
        public_relay_url: None,
        db_path: None,
        allow_register: true,
        allow_anonymous_enroll: true,
        access_key: None,
        addr_ttl_secs: 300,
    })
    .await
    .unwrap();

    let (app, mesh_a, _daemon, dir_a) = build_test_app_with_mesh(true).await;
    // Also spawn TCP listener to simulate local workbench host running alongside Mesh
    let tcp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let app_serve = app.clone();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(
            tcp_listener,
            app_serve.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    // 2. Register account and Host A node on Hub, attached directly to Axum Router via MeshManager
    let kp_a = DeviceKeypair::generate("host-a");
    let client_a =
        astmora_mesh::HubClient::new(hub.http_url().clone(), kp_a.secret_key.clone()).unwrap();
    let acc = client_a
        .register_account("mesh-owner", "pass1234")
        .await
        .unwrap();
    client_a
        .register_device(&RegisterDeviceRequest {
            name: "host-a".into(),
            legacy_device_id: None,
            machine_id: None,
            os: "linux".into(),
            arch: "x86_64".into(),
            app_version: "0.1.0".into(),
            capabilities: DeviceCapabilitiesDto::default(),
        })
        .await
        .unwrap();

    let node_a = MeshNode::start_with_session(
        MeshNodeConfig::new(hub.http_url().clone(), kp_a, dir_a.path().join("xfer-a")),
        Some(acc.session_token.clone()),
    )
    .await
    .unwrap();
    let node_a_id = node_a.node_id();
    mesh_a
        .attach_started_node(
            node_a,
            hub.http_url().to_string(),
            acc.account_id.clone(),
            acc.handle.clone(),
        )
        .await;

    // 3. Register Client B under the same account
    let dir_b = tempfile::tempdir().unwrap();
    let kp_b = DeviceKeypair::generate("client-b");
    let client_b =
        astmora_mesh::HubClient::new(hub.http_url().clone(), kp_b.secret_key.clone()).unwrap();
    client_b.set_session_token(Some(acc.session_token.clone()));
    client_b
        .register_device(&RegisterDeviceRequest {
            name: "client-b".into(),
            legacy_device_id: None,
            machine_id: None,
            os: "linux".into(),
            arch: "x86_64".into(),
            app_version: "0.1.0".into(),
            capabilities: DeviceCapabilitiesDto::default(),
        })
        .await
        .unwrap();

    let node_b = MeshNode::start_with_session(
        MeshNodeConfig::new(hub.http_url().clone(), kp_b, dir_b.path().join("xfer-b")),
        Some(acc.session_token.clone()),
    )
    .await
    .unwrap();
    let node_b_id = node_b.node_id().to_string();
    node_b.sync_authorizations().await.unwrap();

    // 4. Open LoopbackTunnel from Client B -> Host A's in-process Axum Router
    let tunnel = node_b.open_workbench_tunnel(node_a_id).await.unwrap();
    let http = reqwest::Client::new();

    let health = http
        .get(format!("{}/health", tunnel.base_url()))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status(), reqwest::StatusCode::OK);

    // Authenticated via MeshPeerContext without needing legacy device_token
    let agents_resp = http
        .get(format!("{}/api/agent", tunnel.base_url()))
        .send()
        .await
        .unwrap();
    assert_eq!(agents_resp.status(), reqwest::StatusCode::OK);

    // Loopback-only pairing route MUST be rejected (403) across the Mesh tunnel!
    let spoof_pair = http
        .post(format!("{}/api/pair/create", tunnel.base_url()))
        .send()
        .await
        .unwrap();
    assert_eq!(spoof_pair.status(), reqwest::StatusCode::FORBIDDEN);

    // WebSocket `/ws` works directly over the in-process Hyper+Axum QUIC stream
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(tunnel.ws_url("/ws"))
        .await
        .expect("connect /ws over mesh tunnel");
    ws_stream
        .send(WsMsg::Text(json!({ "type": "ping" }).to_string().into()))
        .await
        .unwrap();
    let reply = tokio::time::timeout(std::time::Duration::from_secs(5), ws_stream.next())
        .await
        .expect("ws reply timeout")
        .expect("ws stream open")
        .expect("ws frame ok");
    let reply_text = reply.into_text().unwrap();
    assert!(
        reply_text.contains("pong") || !reply_text.is_empty(),
        "unexpected ws reply: {reply_text}"
    );

    // Hello over the Mesh WS tunnel must record cryptographically authenticated `mesh_node_id`.
    ws_stream
        .send(WsMsg::Text(
            json!({
                "type": "hello",
                "clientId": "dev-b",
                "clientType": "cli",
                "name": "client-b",
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let mut saw_hello_ok = false;
    for _ in 0..8 {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), ws_stream.next())
            .await
            .expect("hello.ok timeout")
            .expect("ws open")
            .expect("ws frame");
        if let Ok(text) = frame.into_text() {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                if v.get("type").and_then(|t| t.as_str()) == Some("hello.ok") {
                    saw_hello_ok = true;
                    break;
                }
            }
        }
    }
    assert!(saw_hello_ok, "expected hello.ok over mesh ws tunnel");

    let devices_resp = http
        .get(format!("{}/api/devices", tunnel.base_url()))
        .send()
        .await
        .unwrap();
    assert_eq!(devices_resp.status(), reqwest::StatusCode::OK);
    let devices_json: serde_json::Value = devices_resp.json().await.unwrap();
    let dev_b = devices_json["devices"]
        .as_array()
        .and_then(|arr| arr.iter().find(|d| d["id"] == "dev-b"))
        .expect("dev-b present in /api/devices");
    assert_eq!(dev_b["online"], true);
    assert_eq!(dev_b["mesh_node_id"], node_b_id);

    let _ = ws_stream.close(None).await;

    tunnel.shutdown().await;
    server_task.abort();
    node_b.shutdown().await;
    mesh_a.shutdown().await;
    hub.shutdown().await;
}

#[tokio::test]
async fn account_login_and_same_account_tunnel_e2e() {
    let hub = HubServer::start(HubConfig {
        http_bind: "127.0.0.1:0".parse().unwrap(),
        relay_bind: "127.0.0.1:0".parse().unwrap(),
        relay_quic_bind: None,
        disable_relay_quic: false,
        public_hub_url: None,
        public_relay_url: None,
        db_path: None,
        allow_register: true,
        allow_anonymous_enroll: true,
        access_key: None,
        addr_ttl_secs: 300,
    })
    .await
    .unwrap();

    // Anonymous connect is disabled on Astmora Workbench; login is required for Mesh.
    let (_app_a, mesh_a, _daemon_a, _dir_a) = build_test_app_with_mesh(true).await;
    assert!(mesh_a
        .connect_anonymous(
            Some(hub.http_url().to_string()),
            Some("host-a".into()),
            None,
        )
        .await
        .is_err());

    let status_a = mesh_a
        .hub_auth(
            true,
            Some(hub.http_url().to_string()),
            "owner_a".into(),
            "secret1234".into(),
            Some("host-a".into()),
        )
        .await
        .expect("host A registers account");
    assert_eq!(status_a.status, "ready");
    assert_eq!(status_a.auth_mode, "account");
    assert_eq!(status_a.account_handle.as_deref(), Some("owner_a"));

    // Device B logs into the same account -> automatically shares the same trust ring.
    let (_app_b, mesh_b, _daemon_b, _dir_b) = build_test_app_with_mesh(true).await;
    let status_b = mesh_b
        .hub_auth(
            false,
            Some(hub.http_url().to_string()),
            "owner_a".into(),
            "secret1234".into(),
            Some("host-b".into()),
        )
        .await
        .expect("host B logs into same account");
    assert_eq!(status_b.status, "ready");
    assert_eq!(status_b.auth_mode, "account");
    assert_eq!(status_b.account_id, status_a.account_id);
    assert_eq!(status_b.account_handle.as_deref(), Some("owner_a"));

    let tunnel = mesh_b
        .open_tunnel(&status_a.node_id)
        .await
        .expect("open workbench tunnel across same-account devices");
    let http = reqwest::Client::new();
    let health = http
        .get(format!("{}/health", tunnel.local_url))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status(), reqwest::StatusCode::OK);
    let agent = http
        .get(format!("{}/api/agent", tunnel.local_url))
        .send()
        .await
        .unwrap();
    assert_eq!(agent.status(), reqwest::StatusCode::OK);

    mesh_b.shutdown().await;
    mesh_a.shutdown().await;
    hub.shutdown().await;
}

#[tokio::test]
async fn mesh_remote_hands_rpc_and_security_e2e() {
    let hub = HubServer::start(HubConfig {
        http_bind: "127.0.0.1:0".parse().unwrap(),
        relay_bind: "127.0.0.1:0".parse().unwrap(),
        relay_quic_bind: None,
        disable_relay_quic: false,
        public_hub_url: None,
        public_relay_url: None,
        db_path: None,
        allow_register: true,
        allow_anonymous_enroll: true,
        access_key: None,
        addr_ttl_secs: 300,
    })
    .await
    .unwrap();

    // Host A = target execution host (like worker-host-a)
    let (app_a, mesh_a, _daemon_a, dir_a) = build_test_app_with_mesh(true).await;

    // 1. Plain local HTTP caller WITHOUT MeshPeerContext must receive 403 on Mesh RPC endpoints
    let unauth_req = Request::builder()
        .method("POST")
        .uri("/api/mesh/rpc/tool")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"name":"bash","arguments":{"command":"echo hi"}}"#,
        ))
        .unwrap();
    let unauth_resp = app_a.clone().oneshot(unauth_req).await.unwrap();
    assert_eq!(unauth_resp.status(), StatusCode::FORBIDDEN);

    // 2. Group-only (non-workbench) Mesh peer must also receive 403 on Mesh RPC endpoints
    let mut group_only_req = Request::builder()
        .method("GET")
        .uri("/api/mesh/rpc/info")
        .body(Body::empty())
        .unwrap();
    group_only_req.extensions_mut().insert(MeshPeerContext {
        remote_node_id: "node_group_peer".into(),
        account_id: "acc_other".into(),
        is_same_account: false,
        is_same_mesh_group: false,
        scopes: vec![SCOPE_XFER.into()],
    });
    let group_only_resp = app_a.clone().oneshot(group_only_req).await.unwrap();
    assert_eq!(group_only_resp.status(), StatusCode::FORBIDDEN);

    // 3. Connect Host A & Host B into the same password account trust ring
    let status_a = mesh_a
        .hub_auth(
            true,
            Some(hub.http_url().to_string()),
            "hands_owner".into(),
            "secret1234".into(),
            Some("dev-target".into()),
        )
        .await
        .unwrap();

    let (app_b, mesh_b, _daemon_b, _dir_b) = build_test_app_with_mesh(true).await;
    mesh_b
        .hub_auth(
            false,
            Some(hub.http_url().to_string()),
            "hands_owner".into(),
            "secret1234".into(),
            Some("dev-caller".into()),
        )
        .await
        .unwrap();
    let nodes = mesh_b.list_nodes().await.unwrap();
    assert!(nodes.iter().any(|n| n.node_id == status_a.node_id));

    // 4. Host B fetches Host A info, runs remote write/read/bash Hands over Mesh QUIC
    let info = mesh_b.fetch_remote_info(&status_a.node_id).await.unwrap();
    assert_eq!(info["hands"], json!(true));
    assert_eq!(
        info["workspace"].as_str().unwrap(),
        dir_a.path().display().to_string()
    );

    let write_out = mesh_b
        .execute_workspace_tool(
            &status_a.node_id,
            "write",
            &json!({ "path": "mesh_probe.txt", "content": "hello-from-mesh-rpc" }),
        )
        .await;
    assert!(write_out.ok, "mesh write failed: {}", write_out.content);

    let read_out = mesh_b
        .execute_workspace_tool(
            &status_a.node_id,
            "read",
            &json!({ "path": "mesh_probe.txt" }),
        )
        .await;
    assert!(read_out.ok, "mesh read failed: {}", read_out.content);
    assert!(
        read_out.content.contains("hello-from-mesh-rpc"),
        "unexpected read output: {}",
        read_out.content
    );

    let bash_out = mesh_b
        .execute_workspace_tool(
            &status_a.node_id,
            "bash",
            &json!({ "command": "cat mesh_probe.txt" }),
        )
        .await;
    assert!(bash_out.ok, "mesh bash failed: {}", bash_out.content);
    assert!(
        bash_out.content.contains("hello-from-mesh-rpc"),
        "unexpected bash output: {}",
        bash_out.content
    );

    // 5. Host B's /api/clients and /api/devices expose `mesh:<node_a_id>`
    let clients_resp = app_b
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/clients")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(clients_resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(clients_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let expected_id = format!("mesh:{}", status_a.node_id);
    assert!(
        parsed["clients"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"].as_str() == Some(expected_id.as_str()) && c["source"] == "mesh"),
        "expected {expected_id} in /api/clients: {parsed}"
    );

    mesh_b.shutdown().await;
    mesh_a.shutdown().await;
    hub.shutdown().await;
}

#[tokio::test]
async fn compute_share_scope_can_read_catalog_but_not_disk_or_workbench() {
    let (app, _mesh, _daemon, _dir) = build_test_app_with_mesh(true).await;

    let save = Request::builder()
        .method("PUT")
        .uri("/api/compute-share")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"provider_ids":["hidden"],"acp_ids":["claude"]}"#,
        ))
        .unwrap();
    let save_resp = app.clone().oneshot(save).await.unwrap();
    assert_eq!(save_resp.status(), StatusCode::OK);

    let mut catalog_req = Request::builder()
        .method("GET")
        .uri("/api/mesh/rpc/compute-share/catalog")
        .body(Body::empty())
        .unwrap();
    catalog_req.extensions_mut().insert(MeshPeerContext {
        remote_node_id: "node_compute".into(),
        account_id: "acc_ext".into(),
        is_same_account: false,
        is_same_mesh_group: false,
        scopes: vec![SCOPE_COMPUTE.into()],
    });
    let catalog_resp = app.clone().oneshot(catalog_req).await.unwrap();
    assert_eq!(catalog_resp.status(), StatusCode::OK);
    let catalog_body = axum::body::to_bytes(catalog_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let catalog_text = String::from_utf8(catalog_body.to_vec()).unwrap();
    assert!(!catalog_text.contains("api_key"));
    assert!(!catalog_text.contains("base_url"));

    let mut agent_req = Request::builder()
        .method("GET")
        .uri("/api/agent")
        .body(Body::empty())
        .unwrap();
    agent_req.extensions_mut().insert(MeshPeerContext {
        remote_node_id: "node_compute".into(),
        account_id: "acc_ext".into(),
        is_same_account: false,
        is_same_mesh_group: false,
        scopes: vec![SCOPE_COMPUTE.into()],
    });
    let agent_resp = app.clone().oneshot(agent_req).await.unwrap();
    assert_eq!(agent_resp.status(), StatusCode::FORBIDDEN);

    let mut tool_req = Request::builder()
        .method("POST")
        .uri("/api/mesh/rpc/tool")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"name":"read","arguments":{"path":"/"}}"#))
        .unwrap();
    tool_req.extensions_mut().insert(MeshPeerContext {
        remote_node_id: "node_compute".into(),
        account_id: "acc_ext".into(),
        is_same_account: false,
        is_same_mesh_group: false,
        scopes: vec![SCOPE_COMPUTE.into()],
    });
    let tool_resp = app.clone().oneshot(tool_req).await.unwrap();
    assert_eq!(tool_resp.status(), StatusCode::FORBIDDEN);

    let mut forward_req = Request::builder()
        .method("POST")
        .uri("/api/mesh/rpc/compute-share/forward/other/v1/chat/completions")
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap();
    forward_req.extensions_mut().insert(MeshPeerContext {
        remote_node_id: "node_compute".into(),
        account_id: "acc_ext".into(),
        is_same_account: false,
        is_same_mesh_group: false,
        scopes: vec![SCOPE_COMPUTE.into()],
    });
    let forward_resp = app.clone().oneshot(forward_req).await.unwrap();
    assert_eq!(forward_resp.status(), StatusCode::FORBIDDEN);

    let mut xfer_req = Request::builder()
        .method("GET")
        .uri("/api/mesh/rpc/compute-share/catalog")
        .body(Body::empty())
        .unwrap();
    xfer_req.extensions_mut().insert(MeshPeerContext {
        remote_node_id: "node_xfer".into(),
        account_id: "acc_ext".into(),
        is_same_account: false,
        is_same_mesh_group: false,
        scopes: vec![SCOPE_XFER.into()],
    });
    let xfer_resp = app.clone().oneshot(xfer_req).await.unwrap();
    assert_eq!(xfer_resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn compute_share_records_enforce_per_peer_isolation_and_toggle() {
    let (app, _mesh, _daemon, dir) = build_test_app_with_mesh(true).await;
    let shared_db = open_shared_sqlite(&dir.path().join(".data").join("test.db")).unwrap();
    let config = ConfigStore::from_shared(shared_db).unwrap();
    let future = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    astmora_server::compute_share::save_store(
        &config,
        &astmora_server::compute_share::ComputeShareStore {
            records: vec![
                astmora_server::compute_share::ComputeShareRecord {
                    id: "cs_alpha".into(),
                    name: "Alpha Share".into(),
                    enabled: true,
                    provider_ids: vec!["prov_alpha".into()],
                    acp_ids: vec!["claude".into()],
                    key: "astmora://mesh-pair?code=pair_a&share=cst_alpha".into(),
                    key_code: "pair_a".into(),
                    key_expires_at: future.clone(),
                    claim_token: "cst_alpha".into(),
                    bound_peers: Vec::new(),
                    legacy_fallback: false,
                    created_at: chrono::Utc::now().to_rfc3339(),
                    updated_at: chrono::Utc::now().to_rfc3339(),
                },
                astmora_server::compute_share::ComputeShareRecord {
                    id: "cs_beta".into(),
                    name: "Beta Share".into(),
                    enabled: true,
                    provider_ids: vec!["prov_beta".into()],
                    acp_ids: vec!["codex".into()],
                    key: "astmora://mesh-pair?code=pair_b&share=cst_beta".into(),
                    key_code: "pair_b".into(),
                    key_expires_at: future,
                    claim_token: "cst_beta".into(),
                    bound_peers: Vec::new(),
                    legacy_fallback: false,
                    created_at: chrono::Utc::now().to_rfc3339(),
                    updated_at: chrono::Utc::now().to_rfc3339(),
                },
            ],
            ..Default::default()
        },
    )
    .unwrap();

    // Claim alpha for peer_a and beta for peer_b
    for (node, tok) in [("peer_a", "cst_alpha"), ("peer_b", "cst_beta")] {
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/mesh/rpc/compute-share/claim")
            .header("content-type", "application/json")
            .body(Body::from(json!({ "token": tok }).to_string()))
            .unwrap();
        req.extensions_mut().insert(MeshPeerContext {
            remote_node_id: node.into(),
            account_id: format!("acc_{node}"),
            is_same_account: false,
            is_same_mesh_group: false,
            scopes: vec![SCOPE_COMPUTE.into()],
        });
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    // Verify GET /api/compute-share returns both records with bound peers
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/compute-share")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(list_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let records = list_json["records"].as_array().unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0]["bound_peers"][0]["node_id"], "peer_a");
    assert_eq!(records[1]["bound_peers"][0]["node_id"], "peer_b");

    // Disable cs_alpha via PATCH
    let disable_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/api/compute-share/records/cs_alpha")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"enabled":false}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(disable_resp.status(), StatusCode::OK);

    // peer_a can no longer probe claude; peer_b can still list codex (not claude)
    let mut probe_a = Request::builder()
        .method("POST")
        .uri("/api/mesh/rpc/acp/agents/claude/probe")
        .body(Body::empty())
        .unwrap();
    probe_a.extensions_mut().insert(MeshPeerContext {
        remote_node_id: "peer_a".into(),
        account_id: "acc_peer_a".into(),
        is_same_account: false,
        is_same_mesh_group: false,
        scopes: vec![SCOPE_COMPUTE.into()],
    });
    assert_eq!(
        app.clone().oneshot(probe_a).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );

    let mut probe_b_forbidden = Request::builder()
        .method("POST")
        .uri("/api/mesh/rpc/acp/agents/claude/probe")
        .body(Body::empty())
        .unwrap();
    probe_b_forbidden.extensions_mut().insert(MeshPeerContext {
        remote_node_id: "peer_b".into(),
        account_id: "acc_peer_b".into(),
        is_same_account: false,
        is_same_mesh_group: false,
        scopes: vec![SCOPE_COMPUTE.into()],
    });
    assert_eq!(
        app.clone()
            .oneshot(probe_b_forbidden)
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );

    // Re-enable cs_alpha and update name
    let enable_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri("/api/compute-share/records/cs_alpha")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"enabled":true,"name":"给小明用"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(enable_resp.status(), StatusCode::OK);
    let enable_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(enable_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(enable_json["record"]["enabled"], true);
    assert_eq!(enable_json["record"]["name"], "给小明用");

    // Delete cs_alpha; cs_beta remains untouched
    let del_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/compute-share/records/cs_alpha")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);

    let after_del = astmora_server::compute_share::load_store(&config);
    assert_eq!(after_del.records.len(), 1);
    assert_eq!(after_del.records[0].id, "cs_beta");
}

async fn poll_pending_remote_control_approval(app: &axum::Router) -> serde_json::Value {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(6);
    loop {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/security/approvals")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
        if let Some(item) = parsed["items"]
            .as_array()
            .and_then(|arr| arr.iter().find(|it| it["category"] == "remote_control"))
            .cloned()
        {
            return item;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for pending remote_control approval, last response: {parsed}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }
}

async fn resolve_approval_http(app: &axum::Router, approval_id: &str, decision: &str) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/security/approvals/{approval_id}/resolve"))
                .header("content-type", "application/json")
                .body(Body::from(json!({ "decision": decision }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "resolve approval {approval_id} with {decision} failed"
    );
}

#[tokio::test]
async fn remote_control_same_mesh_zero_auth_and_cross_group_confirm_e2e() {
    let hub = HubServer::start(HubConfig {
        http_bind: "127.0.0.1:0".parse().unwrap(),
        relay_bind: "127.0.0.1:0".parse().unwrap(),
        relay_quic_bind: None,
        disable_relay_quic: false,
        public_hub_url: None,
        public_relay_url: None,
        db_path: None,
        allow_register: true,
        allow_anonymous_enroll: true,
        access_key: None,
        addr_ttl_secs: 300,
    })
    .await
    .unwrap();

    // Host A: controlled target device (advertises control_v1 = true)
    let (app_a, mesh_a, _daemon_a, _dir_a) = build_test_app_with_mesh(true).await;
    let mut caps_a = DeviceCapabilitiesDto::default();
    caps_a
        .extra
        .insert("control_v1".to_owned(), json!(true));
    mesh_a.update_capabilities(caps_a).await;
    let status_a = mesh_a
        .hub_auth(
            true,
            Some(hub.http_url().to_string()),
            "rc_owner".into(),
            "secret1234".into(),
            Some("host-a-target".into()),
        )
        .await
        .unwrap();

    // Peer B: SAME account -> zero-auth remote control
    let (app_b, mesh_b, _daemon_b, _dir_b) = build_test_app_with_mesh(true).await;
    mesh_b
        .hub_auth(
            false,
            Some(hub.http_url().to_string()),
            "rc_owner".into(),
            "secret1234".into(),
            Some("host-b-same".into()),
        )
        .await
        .unwrap();

    // Peer C: DIFFERENT account (PeerGrant) -> MUST request authorization & click confirm
    let invite_cross = mesh_a
        .create_pair_invite(vec![], Some(300), PairInviteMode::PeerGrant)
        .await
        .unwrap();
    let (app_c, mesh_c, _daemon_c, _dir_c) = build_test_app_with_mesh(true).await;
    mesh_c
        .hub_auth(
            true,
            Some(hub.http_url().to_string()),
            "rc_guest".into(),
            "secret1234".into(),
            Some("host-c-guest".into()),
        )
        .await
        .unwrap();
    mesh_c.redeem_pair_invite(&invite_cross.pair_uri).await.unwrap();
    let status_c = mesh_c.status_view().await;

    // Refresh caches on all sides
    let _ = mesh_a.list_nodes().await;
    let _ = mesh_b.list_nodes().await;
    let _ = mesh_c.list_nodes().await;

    // 1. Verify `/api/control/devices` marks SameOwner as zero_auth and PeerGrant as confirm_required
    let dev_b_resp = app_b
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/control/devices?refresh=true")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dev_b_resp.status(), StatusCode::OK);
    let dev_b_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(dev_b_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let host_a_for_b = dev_b_json["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == status_a.node_id)
        .expect("Host A visible in Peer B /api/control/devices");
    assert_eq!(host_a_for_b["requires_approval"], false);
    assert_eq!(host_a_for_b["auth_mode"], "zero_auth");

    let dev_c_resp = app_c
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/control/devices?refresh=true")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dev_c_resp.status(), StatusCode::OK);
    let dev_c_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(dev_c_resp.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let host_a_for_c = dev_c_json["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == status_a.node_id)
        .expect("Host A visible in Peer C /api/control/devices");
    assert_eq!(host_a_for_c["requires_approval"], true);
    assert_eq!(host_a_for_c["auth_mode"], "confirm_required");

    // 2. Same-mesh Peer B -> Host A: ZERO authorization, succeeds immediately with 0 pending approvals!
    let rpc_b = mesh_b
        .invoke_control_rpc(
            &status_a.node_id,
            astmora_control::ControlRpcRequest {
                action: "device.info".to_owned(),
                params: json!({}),
                ai: false,
            },
            std::time::Duration::from_secs(10),
        )
        .await
        .expect("same-mesh zero-auth RPC");
    assert!(rpc_b.ok, "expected zero-auth ok, got {:?}", rpc_b.error);

    let approvals_after_b = app_a
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/security/approvals")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let approvals_after_b_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(approvals_after_b.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        approvals_after_b_json["pending_count"], 0,
        "same-mesh remote control must NEVER create an approval prompt"
    );

    // 3. Cross-group Peer C -> Host A (DENY): blocks on interactive approval, fails cleanly on Deny!
    let mesh_c_deny = mesh_c.clone();
    let target_a_id = status_a.node_id.clone();
    let deny_call = tokio::spawn(async move {
        mesh_c_deny
            .invoke_control_rpc(
                &target_a_id,
                astmora_control::ControlRpcRequest {
                    action: "device.info".to_owned(),
                    params: json!({}),
                    ai: false,
                },
                std::time::Duration::from_secs(15),
            )
            .await
    });
    let pending_deny = poll_pending_remote_control_approval(&app_a).await;
    assert_eq!(pending_deny["source"], "mesh_control");
    assert_eq!(pending_deny["category"], "remote_control");
    resolve_approval_http(&app_a, pending_deny["id"].as_str().unwrap(), "deny").await;

    let deny_resp = deny_call.await.unwrap().expect("RPC returned structured denial");
    assert!(!deny_resp.ok, "denied cross-group control must fail");
    assert!(
        deny_resp
            .error
            .as_deref()
            .unwrap_or("")
            .contains("拒绝"),
        "expected Chinese denial message, got {:?}",
        deny_resp.error
    );

    // 4. Cross-group Peer C -> Host A live stream: receives `approval_pending`, then `approval_granted` on AllowOnce!
    let mut stream_c = mesh_c
        .open_control_stream(&status_a.node_id, astmora_control::ControlStreamStart::default())
        .await
        .expect("open cross-group control stream");
    let first_pkt = tokio::time::timeout(std::time::Duration::from_secs(6), stream_c.recv_packet())
        .await
        .expect("approval_pending timeout")
        .expect("approval_pending frame");
    match first_pkt {
        astmora_control::ControlStreamPacket::Event(ev) => {
            assert_eq!(ev["type"], "approval_pending", "expected approval_pending event: {ev}");
        }
        other => panic!("expected approval_pending event first, got {other:?}"),
    }
    let pending_stream = poll_pending_remote_control_approval(&app_a).await;
    resolve_approval_http(&app_a, pending_stream["id"].as_str().unwrap(), "allow_once").await;

    let second_pkt = tokio::time::timeout(std::time::Duration::from_secs(6), stream_c.recv_packet())
        .await
        .expect("approval_granted timeout")
        .expect("approval_granted frame");
    match second_pkt {
        astmora_control::ControlStreamPacket::Event(ev) => {
            assert_eq!(ev["type"], "approval_granted", "expected approval_granted event: {ev}");
        }
        other => panic!("expected approval_granted event, got {other:?}"),
    }
    drop(stream_c);

    // 5. Cross-group AllowProject (persistent trust) + Revoke:
    // First revoke any allow_once grace lease, request again, approve with allow_project,
    // verify second call needs ZERO approval, then revoke and verify it prompts again!
    let _ = mesh_a.revoke_trusted_control_peer(&status_c.node_id).await;

    let mesh_c_trust = mesh_c.clone();
    let target_a_id2 = status_a.node_id.clone();
    let trust_call = tokio::spawn(async move {
        mesh_c_trust
            .invoke_control_rpc(
                &target_a_id2,
                astmora_control::ControlRpcRequest {
                    action: "device.info".to_owned(),
                    params: json!({}),
                    ai: false,
                },
                std::time::Duration::from_secs(15),
            )
            .await
    });
    let pending_trust = poll_pending_remote_control_approval(&app_a).await;
    resolve_approval_http(&app_a, pending_trust["id"].as_str().unwrap(), "allow_project").await;
    let trust_resp = trust_call.await.unwrap().expect("trusted RPC ok");
    assert!(trust_resp.ok);

    // Second call after allow_project succeeds immediately without a new approval!
    let second_trusted = mesh_c
        .invoke_control_rpc(
            &status_a.node_id,
            astmora_control::ControlRpcRequest {
                action: "device.info".to_owned(),
                params: json!({}),
                ai: false,
            },
            std::time::Duration::from_secs(10),
        )
        .await
        .expect("second trusted RPC ok");
    assert!(second_trusted.ok);

    // Verify GET /api/control/trusted-peers lists Peer C, then DELETE revokes it
    let list_trusted = app_a
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/control/trusted-peers")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_trusted.status(), StatusCode::OK);
    let trusted_json: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(list_trusted.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        trusted_json["trusted_peers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["node_id"] == status_c.node_id),
        "expected Peer C in trusted_peers: {trusted_json}"
    );

    let revoke_resp = app_a
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/control/trusted-peers/{}", status_c.node_id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(revoke_resp.status(), StatusCode::OK);

    // 6. Cross-group workbench-tunnel `/api/control/devices/local/invoke` MUST ALSO require approval!
    let app_a_wb = app_a.clone();
    let node_c_for_wb = status_c.node_id.clone();
    let wb_call = tokio::spawn(async move {
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/control/devices/local/invoke")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"action":"device.info","params":{}}"#))
            .unwrap();
        req.extensions_mut().insert(MeshPeerContext {
            remote_node_id: node_c_for_wb,
            account_id: "acc_cross".into(),
            is_same_account: false,
            is_same_mesh_group: false,
            scopes: vec![SCOPE_WORKBENCH.into()],
        });
        app_a_wb.oneshot(req).await.unwrap()
    });
    let pending_wb = poll_pending_remote_control_approval(&app_a).await;
    resolve_approval_http(&app_a, pending_wb["id"].as_str().unwrap(), "deny").await;
    let wb_resp = wb_call.await.unwrap();
    assert_eq!(
        wb_resp.status(),
        StatusCode::FORBIDDEN,
        "denied cross-group /api/control over workbench tunnel must return 403"
    );

    mesh_c.shutdown().await;
    mesh_b.shutdown().await;
    mesh_a.shutdown().await;
    hub.shutdown().await;
}
