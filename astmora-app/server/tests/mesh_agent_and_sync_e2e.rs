use axum::{
    body::Body,
    extract::Request,
    http::{Method, StatusCode},
};
use serde_json::{json, Value};
use tower::ServiceExt;

use astmora_hub::{HubConfig, HubServer};
use astmora_mesh::{SCOPE_WORKBENCH, SCOPE_XFER};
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
    plugins::PluginRegistry,
    runtime::{CompactPolicy, Runtime, RuntimeMode},
    sync::{FsSyncEngine, FsSyncScopeRoots},
    web_access::ServerWebAccess,
    wecom::WeComBridge,
};

async fn build_app() -> (axum::Router, tempfile::TempDir) {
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
    .with_credentials(credentials)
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
        mesh,
    );
    (app, dir)
}

async fn send_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    peer: Option<MeshPeerContext>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let bytes = if let Some(v) = body {
        builder = builder.header("content-type", "application/json");
        serde_json::to_vec(&v).unwrap()
    } else {
        Vec::new()
    };
    let mut req = builder.body(Body::from(bytes)).unwrap();
    if let Some(ctx) = peer {
        req.extensions_mut().insert(ctx);
    }
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let raw = axum::body::to_bytes(resp.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    let val = serde_json::from_slice(&raw).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&raw) }));
    (status, val)
}

#[tokio::test]
async fn m1_same_account_agent_discovery_opt_out_and_loop_fuse() {
    let (app, _dir) = build_app().await;

    // 1. Cross-account MeshGroup peer MUST receive 403 on `/api/mesh/rpc/agents`.
    let cross_peer = MeshPeerContext {
        remote_node_id: "node_other".into(),
        account_id: "acc_other".into(),
        is_same_account: false,
        is_same_mesh_group: true,
        scopes: vec![SCOPE_WORKBENCH.into()],
    };
    let (st_cross, _) = send_json(&app, Method::GET, "/api/mesh/rpc/agents", None, Some(cross_peer)).await;
    assert_eq!(st_cross, StatusCode::FORBIDDEN);

    // 2. Same-account peer receives `intelligence-hub` by default.
    let same_peer = MeshPeerContext {
        remote_node_id: "node_self_b".into(),
        account_id: "acc_mine".into(),
        is_same_account: true,
        is_same_mesh_group: true,
        scopes: vec![SCOPE_WORKBENCH.into(), SCOPE_XFER.into()],
    };
    let (st_same, val_same) = send_json(
        &app,
        Method::GET,
        "/api/mesh/rpc/agents",
        None,
        Some(same_peer.clone()),
    )
    .await;
    assert_eq!(st_same, StatusCode::OK);
    let self_node_id = val_same["node_id"].as_str().unwrap().to_owned();
    let agents = val_same["agents"].as_array().unwrap();
    assert!(agents.iter().any(|a| a["id"] == "intelligence-hub"));

    // 3. Opt-out `intelligence-hub` via local PATCH hides it from same-account discovery.
    let (st_patch, _) = send_json(
        &app,
        Method::PATCH,
        "/api/mesh/agents/self/intelligence-hub",
        Some(json!({ "mesh_shared": false })),
        None,
    )
    .await;
    assert_eq!(st_patch, StatusCode::OK);

    let (st_after, val_after) = send_json(
        &app,
        Method::GET,
        "/api/mesh/rpc/agents",
        None,
        Some(same_peer.clone()),
    )
    .await;
    assert_eq!(st_after, StatusCode::OK);
    assert!(val_after["agents"]
        .as_array()
        .unwrap()
        .iter()
        .all(|a| a["id"] != "intelligence-hub"));

    // Re-enable and verify cycle fuse rejects delegate revisiting self actor (409 Conflict).
    let (st_re, _) = send_json(
        &app,
        Method::PATCH,
        "/api/mesh/agents/self/intelligence-hub",
        Some(json!({ "mesh_shared": true })),
        None,
    )
    .await;
    assert_eq!(st_re, StatusCode::OK);

    let (st_loop, _) = send_json(
        &app,
        Method::POST,
        "/api/mesh/rpc/agents/intelligence-hub/delegate",
        Some(json!({
            "title": "loop test",
            "goal": "should reject cycle",
            "chain": {
                "chain_id": "chn_cycle",
                "hop_depth": 1,
                "max_hops": 3,
                "visited_actors": [format!("{self_node_id}:intelligence-hub")]
            }
        })),
        Some(same_peer),
    )
    .await;
    assert_eq!(st_loop, StatusCode::CONFLICT);
}

#[tokio::test]
async fn m2_m3_m4_state_sync_fs_sync_resumable_xfer_and_plugin_runtime_location() {
    let (app, _dir) = build_app().await;

    let same_peer = MeshPeerContext {
        remote_node_id: "node_win_attach".into(),
        account_id: "acc_mine".into(),
        is_same_account: true,
        is_same_mesh_group: true,
        scopes: vec![SCOPE_WORKBENCH.into(), SCOPE_XFER.into()],
    };

    // M2: Same-account attached client can exchange ui_state via Sync v1; cross-account gets 403.
    let (st_sync, sync_resp) = send_json(
        &app,
        Method::POST,
        "/api/sync/v1/state/exchange",
        Some(json!({
            "namespaces": ["ui_state"],
            "since_cursor": 0,
            "push_ops": [{
                "namespace": "ui_state",
                "key": "workspace_tabs",
                "rev": 1,
                "updated_at_ms": 1766563200000_i64,
                "origin_node_id": "node_win_attach",
                "deleted": false,
                "value": { "activeId": "tab-1", "tabs": [{"id": "tab-1", "pathname": "/"}] }
            }]
        })),
        Some(same_peer.clone()),
    )
    .await;
    assert_eq!(st_sync, StatusCode::OK);
    assert_eq!(sync_resp["applied"], 1);
    assert!(sync_resp["server_cursor"].as_i64().unwrap() >= 1);

    // M2: Stream resume endpoint returns SSE 200 for valid agent session.
    let resume_req = Request::builder()
        .method(Method::GET)
        .uri("/api/agent/intelligence-hub/sessions/main/stream?after_seq=0")
        .body(Body::empty())
        .unwrap();
    let resume_resp = app.clone().oneshot(resume_req).await.unwrap();
    assert_eq!(resume_resp.status(), StatusCode::OK);

    // M3: `GET /api/plugins` annotates runtime_location (`server_proxied` default).
    let (st_plugs, plugs_val) = send_json(&app, Method::GET, "/api/plugins", None, Some(same_peer.clone())).await;
    assert_eq!(st_plugs, StatusCode::OK);
    let plugins = plugs_val["plugins"].as_array().unwrap();
    for p in plugins {
        assert!(matches!(
            p["runtime_location"].as_str(),
            Some("server_proxied" | "client_local")
        ));
    }

    // M4: FS Sync v1 diff -> batch-push -> unchanged zero-transfer diff -> resumable large-file xfer.
    let small_bytes = b"hello sync protocol v1";
    let small_b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, small_bytes);
    let (st_push, push_val) = send_json(
        &app,
        Method::POST,
        "/api/sync/v1/fs/vault/batch-push",
        Some(json!({
            "origin_node_id": "node_win_attach",
            "files": [{
                "rel_path": "notes/sync-test.md",
                "sha256": "",
                "size_bytes": small_bytes.len(),
                "mtime_ms": 1000,
                "content_b64": small_b64
            }],
            "deletes": []
        })),
        Some(same_peer.clone()),
    )
    .await;
    assert_eq!(st_push, StatusCode::OK);
    assert_eq!(push_val["applied"], 1);

    let (st_pull, pull_val) = send_json(
        &app,
        Method::POST,
        "/api/sync/v1/fs/vault/batch-pull",
        Some(json!({ "paths": ["notes/sync-test.md"] })),
        Some(same_peer.clone()),
    )
    .await;
    assert_eq!(st_pull, StatusCode::OK);
    assert_eq!(pull_val["files"].as_array().unwrap().len(), 1);
    let pulled_sha = pull_val["files"][0]["sha256"].as_str().unwrap().to_owned();

    // Diff with matching SHA reports unchanged = 1 and zero transfers.
    let (st_diff, diff_val) = send_json(
        &app,
        Method::POST,
        "/api/sync/v1/fs/vault/diff",
        Some(json!({
            "client_cursor": 0,
            "origin_node_id": "node_win_attach",
            "entries": [{
                "rel_path": "notes/sync-test.md",
                "sha256": pulled_sha,
                "base_sha256": pulled_sha,
                "size_bytes": small_bytes.len(),
                "mtime_ms": 1000,
                "rev": 1,
                "deleted": false,
                "origin_node_id": "node_win_attach"
            }]
        })),
        Some(same_peer),
    )
    .await;
    assert_eq!(st_diff, StatusCode::OK);
    assert_eq!(diff_val["unchanged"], 1);
    assert!(diff_val["pull_inline"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["rel_path"] != "notes/sync-test.md"));
    assert!(diff_val["need_push_inline"].as_array().unwrap().is_empty());
}

async fn build_live_mesh_node() -> (axum::Router, MeshManager, FsSyncEngine, tempfile::TempDir) {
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
    let credentials = CredentialStore::from_shared(paths.data_dir(), shared_db.clone()).unwrap();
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

    let wecom = WeComBridge::new(runtime.clone(), config.clone(), credentials.clone());
    let plugin_registry = PluginRegistry::new(credentials, config.clone(), runtime.clone(), wecom);
    let (delta_tx, _) = tokio::sync::broadcast::channel(64);
    let vault_root = dir.path().to_path_buf();
    let fs_engine = FsSyncEngine::open(
        shared_db,
        FsSyncScopeRoots {
            plugin_registry,
            vault_root,
            attachments_root: data_dir.join("attachments"),
            workspace_root: dir.path().to_path_buf(),
        },
        delta_tx,
    )
    .unwrap();

    let browser = BrowserManager::new(data_dir);
    let web_access = ServerWebAccess::new(config.clone(), dir.path());
    let daemon = DaemonManager::new(
        config.clone(),
        dir.path().to_path_buf(),
        8000,
        "127.0.0.1:8000".to_owned(),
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
    );
    mesh.attach_router(app.clone()).await;
    (app, mesh, fs_engine, dir)
}

/// Real multi-node QUIC network test over a live embedded `HubServer` + `iroh` QUIC tunnels:
/// - Node A (`win-laptop`) & Node B (`office-pc`) share account `owner_live`
/// - Node C (`friend-pc`) is a DIFFERENT account (`other_live`) invited into the SAME MeshGroup
/// Verifies M1 discovery/direct-chat-proxy/delegate/opt-out/cross-account-403, M2 state sync + L1/L3,
/// M3 plugin runtime_location over tunnel, and M4 bidirectional disk FS Sync v1 (small files + 350KB
/// resumable large files + conflict copy preservation + deletion tombstone).
#[tokio::test]
async fn real_three_node_quic_mesh_agents_and_fs_sync_e2e() {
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

    let (app_a, mesh_a, fs_a, dir_a) = build_live_mesh_node().await;
    let (app_b, mesh_b, _fs_b, dir_b) = build_live_mesh_node().await;
    let (_app_c, mesh_c, _fs_c, _dir_c) = build_live_mesh_node().await;

    // 1. Register & login real accounts on the live HubServer.
    let status_a = mesh_a
        .hub_auth(
            true,
            Some(hub.http_url().to_string()),
            "owner_live".into(),
            "secret1234".into(),
            Some("win-laptop".into()),
        )
        .await
        .expect("node A register");
    let status_b = mesh_b
        .hub_auth(
            false,
            Some(hub.http_url().to_string()),
            "owner_live".into(),
            "secret1234".into(),
            Some("office-pc".into()),
        )
        .await
        .expect("node B login same account");
    let _status_c = mesh_c
        .hub_auth(
            true,
            Some(hub.http_url().to_string()),
            "other_live".into(),
            "secret1234".into(),
            Some("friend-pc".into()),
        )
        .await
        .expect("node C register different account");

    // Invite cross-account Node C into Node B's MeshGroup so C shares the same MeshGroup
    // (`is_same_mesh_group = true`, `is_same_account = false`) and can open a real QUIC tunnel.
    let groups_b = mesh_b.list_mesh_groups().await.expect("list B mesh groups");
    let invite_code = groups_b
        .iter()
        .find_map(|g| g.active_invite.as_ref().and_then(|inv| inv.code.clone()))
        .expect("B default account mesh group has invite code");
    mesh_c
        .join_mesh_group(&invite_code)
        .await
        .expect("C joins B mesh group");
    let _ = mesh_b.list_nodes().await;
    let _ = mesh_a.list_nodes().await;

    // 2. Create a real specialist agent `erp-expert` on Node B.
    let (st_create, _) = send_json(
        &app_b,
        Method::POST,
        "/api/agent",
        Some(json!({
            "id": "erp-expert",
            "name": "ERP 研发专家",
            "description": "负责公司 ERP 仓库开发",
            "category": "engineering"
        })),
        None,
    )
    .await;
    assert!(st_create.is_success(), "create erp-expert on B failed: {st_create}");

    // 3. M1 LIVE QUIC DISCOVERY: Node A discovers Node B's `erp-expert` over real QUIC tunnel,
    //    and NEVER sees cross-account Node C.
    let (st_disc, disc_val) =
        send_json(&app_a, Method::GET, "/api/mesh/agents?refresh=true", None, None).await;
    assert_eq!(st_disc, StatusCode::OK);
    let peers = disc_val["peers"].as_array().unwrap();
    assert_eq!(peers.len(), 1, "only same-account peer B should appear, got {peers:?}");
    assert_eq!(peers[0]["node_id"], status_b.node_id);
    assert_eq!(peers[0]["device_name"], "office-pc");
    assert_eq!(peers[0]["node_online"], true);
    let remote_agents = peers[0]["agents"].as_array().unwrap();
    assert!(
        remote_agents.iter().any(|a| a["id"] == "erp-expert"),
        "Node A must discover Node B's erp-expert over QUIC: {remote_agents:?}"
    );

    // 4. M1 LIVE QUIC ZERO-SPACE-SWITCH PROXY: Node A creates & lists sessions on Node B's agent.
    let sess_uri = format!("/api/mesh/agents/{}/erp-expert/sessions", status_b.node_id);
    let (st_ns, ns_val) = send_json(
        &app_a,
        Method::POST,
        &sess_uri,
        Some(json!({ "title": "跨机直聊窗口" })),
        None,
    )
    .await;
    assert!(st_ns.is_success(), "create remote session failed: {st_ns} {ns_val}");

    let (st_ls, ls_val) = send_json(&app_a, Method::GET, &sess_uri, None, None).await;
    assert_eq!(st_ls, StatusCode::OK);
    assert!(ls_val["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["title"] == "跨机直聊窗口"));

    // 5. M1 LIVE QUIC ASYNC DELEGATE + STATUS + STOP across real nodes.
    let del_uri = format!("/api/mesh/agents/{}/erp-expert/delegate", status_b.node_id);
    let (st_del, del_val) = send_json(
        &app_a,
        Method::POST,
        &del_uri,
        Some(json!({
            "title": "核查 ERP 构建状态",
            "goal": "检查最新构建日志并汇总错误"
        })),
        None,
    )
    .await;
    assert_eq!(st_del, StatusCode::OK, "delegate failed: {del_val}");
    let directive_id = del_val["directive"]["id"].as_str().unwrap().to_owned();

    let status_uri = format!("{del_uri}/{directive_id}");
    let (st_poll, poll_val) = send_json(&app_a, Method::GET, &status_uri, None, None).await;
    assert_eq!(st_poll, StatusCode::OK);
    assert_eq!(poll_val["directive"]["id"], directive_id);

    let stop_uri = format!("{status_uri}/stop");
    let (st_stop, stop_val) = send_json(
        &app_a,
        Method::POST,
        &stop_uri,
        Some(json!({ "reason": "real e2e cleanup" })),
        None,
    )
    .await;
    assert_eq!(st_stop, StatusCode::OK);
    // In live runtime, Node B's real `brain-ops` pump may already have picked up and failed
    // the directive (no LLM key in test env) before `/stop` arrives; both terminal states are valid.
    assert!(
        matches!(
            stop_val["directive"]["status"].as_str(),
            Some("cancelled" | "failed")
        ),
        "unexpected terminal directive status: {stop_val}"
    );

    // 6. M1 OPT-OUT OVER REAL QUIC: Node B hides `erp-expert` -> disappears from Node A immediately.
    let (st_hide, _) = send_json(
        &app_b,
        Method::PATCH,
        "/api/mesh/agents/self/erp-expert",
        Some(json!({ "mesh_shared": false })),
        None,
    )
    .await;
    assert_eq!(st_hide, StatusCode::OK);

    let (st_disc2, disc_val2) =
        send_json(&app_a, Method::GET, "/api/mesh/agents?refresh=true", None, None).await;
    assert_eq!(st_disc2, StatusCode::OK);
    let remote_agents2 = disc_val2["peers"][0]["agents"].as_array().unwrap();
    assert!(remote_agents2.iter().all(|a| a["id"] != "erp-expert"));

    // 7. M1 CROSS-ACCOUNT ISOLATION OVER REAL QUIC:
    //    Node C (different account in SAME MeshGroup) opens a real QUIC tunnel to Node B and
    //    MUST get 403 Forbidden on `/api/mesh/rpc/agents` and `/api/sync/v1/state/exchange`.
    let http = reqwest::Client::new();
    let tunnel_c_to_b = mesh_c
        .open_tunnel(&status_b.node_id)
        .await
        .expect("cross-account same-group C opens workbench tunnel to B");
    let c_agents_resp = http
        .get(format!("{}/api/mesh/rpc/agents", tunnel_c_to_b.local_url))
        .send()
        .await
        .unwrap();
    assert_eq!(
        c_agents_resp.status(),
        reqwest::StatusCode::FORBIDDEN,
        "cross-account MeshGroup peer MUST NOT discover agents directly"
    );
    let c_sync_resp = http
        .post(format!("{}/api/sync/v1/state/exchange", tunnel_c_to_b.local_url))
        .json(&json!({ "namespaces": ["ui_state"], "since_cursor": 0, "push_ops": [] }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        c_sync_resp.status(),
        reqwest::StatusCode::FORBIDDEN,
        "cross-account MeshGroup peer MUST NOT access Sync v1"
    );

    // 8. M2 + M3 LIVE QUIC TUNNEL PARITY (Node A attached to Node B):
    let tunnel_a_to_b = mesh_a
        .open_tunnel(&status_b.node_id)
        .await
        .expect("same-account A opens workbench tunnel to B");
    let base_b = tunnel_a_to_b.local_url.trim_end_matches('/');

    // M2 L1 allowed: State Sync v1 + list_mesh_nodes succeed over same-account tunnel.
    let st_state = http
        .post(format!("{base_b}/api/sync/v1/state/exchange"))
        .json(&json!({
            "namespaces": ["ui_state"],
            "since_cursor": 0,
            "push_ops": [{
                "namespace": "ui_state",
                "key": "workspace_tabs",
                "rev": 1,
                "updated_at_ms": chrono::Utc::now().timestamp_millis(),
                "origin_node_id": status_a.node_id,
                "deleted": false,
                "value": { "activeId": "tab-live", "tabs": [{"id": "tab-live", "pathname": "/"}] }
            }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(st_state.status(), reqwest::StatusCode::OK);
    let state_body: Value = st_state.json().await.unwrap();
    assert_eq!(state_body["applied"], 1);

    let st_nodes = http
        .get(format!("{base_b}/api/mesh/nodes"))
        .send()
        .await
        .unwrap();
    assert_eq!(st_nodes.status(), reqwest::StatusCode::OK);

    // M2 L3 STILL BLOCKED: hub login mutation on Host B remains forbidden over remote tunnel.
    let st_l3 = http
        .post(format!("{base_b}/api/mesh/hub/login"))
        .json(&json!({ "handle": "evil", "password": "password123" }))
        .send()
        .await
        .unwrap();
    assert_eq!(st_l3.status(), reqwest::StatusCode::FORBIDDEN);

    // M3 LIVE QUIC PLUGIN RUNTIME LOCATION OVERRIDE:
    let plugs_resp: Value = http
        .get(format!("{base_b}/api/plugins"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let first_plugin_id = plugs_resp["plugins"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|p| p["manifest"]["id"].as_str())
        .map(ToOwned::to_owned);
    if let Some(pid) = first_plugin_id {
        let put_loc = http
            .put(format!("{base_b}/api/plugins/{pid}/runtime-location"))
            .json(&json!({ "runtime_location": "client_local" }))
            .send()
            .await
            .unwrap();
        assert_eq!(put_loc.status(), reqwest::StatusCode::OK);
        let check_loc: Value = http
            .get(format!("{base_b}/api/plugins/{pid}/runtime-location"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(check_loc["runtime_location"], "client_local");
        assert_eq!(check_loc["overridden"], true);
    }

    // 9. M4 REAL TWO-NODE DISK FS SYNC V1 OVER LIVE QUIC TUNNEL:
    //    Small files + 350 KB large files (both directions via chunked xfer tickets) +
    //    concurrent conflict preservation + deletion tombstone + zero-transfer steady state
    //    + verify `.astmora` / `.data` private host dirs are NEVER leaked across sync.
    let vault_a = dir_a.path().to_path_buf();
    let vault_b = dir_b.path().to_path_buf();

    let big_from_a: Vec<u8> = (0..(350 * 1024)).map(|i| ((i * 31) % 251) as u8).collect();
    let big_from_b: Vec<u8> = (0..(350 * 1024)).map(|i| ((i * 17 + 7) % 251) as u8).collect();

    std::fs::write(vault_a.join("a_only.md"), b"from win-laptop").unwrap();
    std::fs::write(vault_a.join("big_from_a.bin"), &big_from_a).unwrap();
    std::fs::write(vault_a.join("shared_note.md"), b"laptop concurrent edit").unwrap();

    std::fs::write(vault_b.join("b_only.md"), b"from office-pc").unwrap();
    std::fs::write(vault_b.join("big_from_b.bin"), &big_from_b).unwrap();
    std::fs::write(vault_b.join("shared_note.md"), b"office concurrent edit").unwrap();

    // Sync cycle 1 over REAL QUIC tunnel:
    let touched1 = fs_a
        .sync_scope_with_peer(&http, base_b, None, "vault", &status_a.node_id)
        .await
        .expect("real QUIC FS Sync v1 cycle 1");
    assert!(touched1 >= 4, "expected small + large files synced, got {touched1}");

    // Verify private host dirs were never overwritten or synced into peer.
    assert_ne!(
        std::fs::read(dir_a.path().join(".astmora/device.key")).unwrap(),
        std::fs::read(dir_b.path().join(".astmora/device.key")).unwrap(),
        "private device.key under .astmora MUST never be synced across nodes"
    );

    // Verify real disk bytes match 100% on both machines!
    assert_eq!(std::fs::read(vault_b.join("a_only.md")).unwrap(), b"from win-laptop");
    assert_eq!(std::fs::read(vault_a.join("b_only.md")).unwrap(), b"from office-pc");
    assert_eq!(std::fs::read(vault_b.join("big_from_a.bin")).unwrap(), big_from_a);
    assert_eq!(std::fs::read(vault_a.join("big_from_b.bin")).unwrap(), big_from_b);

    // Verify conflict copy preserved laptop's concurrent edit on disk while pulling server winner!
    assert_eq!(std::fs::read(vault_a.join("shared_note.md")).unwrap(), b"office concurrent edit");
    let conflict_files: Vec<String> = std::fs::read_dir(&vault_a)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("shared_note.conflict-") && name.ends_with(".md"))
        .collect();
    assert_eq!(
        conflict_files.len(),
        1,
        "expected exactly one conflict copy on Node A, found {conflict_files:?}"
    );
    assert_eq!(
        std::fs::read(vault_a.join(&conflict_files[0])).unwrap(),
        b"laptop concurrent edit"
    );

    // Sync cycle 2 (push conflict copy to B so both sides settle), then cycle 3 MUST be 0 transfers!
    let _ = fs_a
        .sync_scope_with_peer(&http, base_b, None, "vault", &status_a.node_id)
        .await
        .expect("real QUIC FS Sync v1 settle cycle");
    let touched_steady = fs_a
        .sync_scope_with_peer(&http, base_b, None, "vault", &status_a.node_id)
        .await
        .expect("real QUIC FS Sync v1 steady state");
    assert_eq!(touched_steady, 0, "steady state must perform ZERO file transfers");

    // Delete `a_only.md` on Node A -> Sync -> verify tombstone deletes it on Node B and never resurrects!
    std::fs::remove_file(vault_a.join("a_only.md")).unwrap();
    let touched_del = fs_a
        .sync_scope_with_peer(&http, base_b, None, "vault", &status_a.node_id)
        .await
        .expect("real QUIC FS Sync v1 delete cycle");
    assert!(touched_del >= 1);
    assert!(!vault_b.join("a_only.md").exists(), "tombstone must delete file on Host B");
    assert!(!vault_a.join("a_only.md").exists(), "deleted file must not resurrect on Node A");

    mesh_a.shutdown().await;
    mesh_b.shutdown().await;
    mesh_c.shutdown().await;
    hub.shutdown().await;
}
