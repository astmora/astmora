use std::time::Duration;

use astmora_hub::{HubConfig, HubServer};
use astmora_mesh::proto::{ControlInviteKind, CreateMeshGroupRequest};
use axum::{body::Body, http::{Method, Request, StatusCode}};
use serde_json::{json, Value};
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

async fn build_full_server_node() -> (axum::Router, MeshManager, tempfile::TempDir) {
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

    (app, mesh, dir)
}

async fn start_test_hub() -> HubServer {
    HubServer::start(HubConfig {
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
    .expect("start hub")
}

async fn http_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let body_bytes = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(b.to_string())
    } else {
        Body::empty()
    };
    let resp = app
        .clone()
        .oneshot(builder.body(body_bytes).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

#[tokio::test]
async fn mesh_group_grants_zero_auth_remote_control_and_workbench_switch_e2e() {
    let hub = start_test_hub().await;
    let hub_url = hub.http_url().to_string();

    let (app_a, mesh_a, _dir_a) = build_full_server_node().await;
    let (app_b, mesh_b, _dir_b) = build_full_server_node().await;

    // Anonymous connect MUST be rejected on HTTP and MeshManager (standalone needs no login;
    // Mesh requires an account).
    let (st_anon, anon_body) = http_json(
        &app_a,
        Method::POST,
        "/api/mesh/hub/connect",
        Some(json!({ "hub_url": hub_url })),
    )
    .await;
    assert_eq!(
        st_anon,
        StatusCode::FORBIDDEN,
        "anonymous mesh connect must be forbidden: {anon_body}"
    );
    assert!(mesh_a
        .connect_anonymous(Some(hub_url.clone()), Some("Host-Alpha".into()), None)
        .await
        .is_err());

    // Host A registers an account (`@alpha`) -> automatically gets its dedicated account group
    // with a fixed MG-... invite code!
    let status_a = mesh_a
        .hub_auth(
            true,
            Some(hub_url.clone()),
            "alpha".into(),
            "secret1234".into(),
            Some("Host-Alpha".into()),
        )
        .await
        .expect("register @alpha on Host A");
    assert_eq!(status_a.auth_mode, "account");
    assert_eq!(status_a.account_handle.as_deref(), Some("alpha"));

    // Host B registers its own account (`@beta`) before joining Host A's group.
    let status_b = mesh_b
        .hub_auth(
            true,
            Some(hub_url.clone()),
            "beta".into(),
            "secret1234".into(),
            Some("Host-Beta".into()),
        )
        .await
        .expect("register @beta on Host B");
    assert_eq!(status_b.auth_mode, "account");

    // Manual Mesh group creation via HTTP API MUST be rejected (403 Forbidden: 1 account = 1 group).
    let (st_forbidden, forbidden_body) = http_json(
        &app_a,
        Method::POST,
        "/api/mesh/groups",
        Some(json!({
            "name": "Dev-Cluster",
            "description": "Manual creation should be blocked",
            "create_invite": true
        })),
    )
    .await;
    assert_eq!(
        st_forbidden,
        StatusCode::FORBIDDEN,
        "manual group creation must be forbidden: {forbidden_body}"
    );

    let (st_list, listed) = http_json(&app_a, Method::GET, "/api/mesh/groups", None).await;
    assert_eq!(st_list, StatusCode::OK, "list mesh groups failed: {listed}");
    let alpha_group = listed["groups"]
        .as_array()
        .and_then(|arr| arr.first())
        .expect("registered account has dedicated group");
    assert_eq!(alpha_group["is_account_default"], true);
    let group_id = alpha_group["id"].as_str().unwrap().to_owned();
    let invite_code = alpha_group["active_invite"]["code"]
        .as_str()
        .expect("account group auto-generates fixed MG-... invite code")
        .to_owned();
    assert!(invite_code.starts_with("MG-"));
    let invite_uri = alpha_group["active_invite"]["invite_uri"]
        .as_str()
        .expect("account group exposes astmora://mesh-group QR URI")
        .to_owned();
    assert!(invite_uri.starts_with("astmora://mesh-group?"));
    assert!(invite_uri.contains(&invite_code));
    let qr_svg = alpha_group["active_invite"]["qr_svg"]
        .as_str()
        .expect("account group renders scannable QR SVG");
    assert!(qr_svg.contains("<svg"));

    // Host B (anonymous!) joins Host A's account group by scanning the QR deep-link URI!
    let (st_join, joined) = http_json(
        &app_b,
        Method::POST,
        "/api/mesh/groups/join",
        Some(json!({ "code": invite_uri })),
    )
    .await;
    assert_eq!(st_join, StatusCode::OK, "join mesh group failed: {joined}");
    assert_eq!(joined["id"], group_id);

    // Sync authorizations on Host A so A recognizes B as same-Mesh-group peer
    mesh_a.sync_authorizations().await.unwrap();
    mesh_b.sync_authorizations().await.unwrap();

    // 1. Verify B discovers A in `/api/control/devices` with `relation == "mesh_group"`, `requires_approval == false`
    let (st_devs, devs_val) = http_json(&app_b, Method::GET, "/api/control/devices?refresh=true", None).await;
    assert_eq!(st_devs, StatusCode::OK);
    let a_dev = devs_val["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == status_a.node_id)
        .expect("Host A discovered in B's control devices via Mesh Group");
    assert_eq!(a_dev["relation"], "mesh_group");
    assert_eq!(a_dev["requires_approval"], false);
    assert_eq!(a_dev["auth_mode"], "zero_auth");

    // 2. Verify B invokes ZERO-AUTH remote control RPC (`device.info`) on Host A over real QUIC P2P!
    let (st_rpc, rpc_val) = http_json(
        &app_b,
        Method::POST,
        &format!("/api/control/devices/{}/invoke", status_a.node_id),
        Some(json!({ "action": "device.info", "params": {} })),
    )
    .await;
    assert_eq!(st_rpc, StatusCode::OK, "zero-auth mesh group control failed: {rpc_val}");
    assert_eq!(rpc_val["ok"], true);
    assert!(rpc_val["result"]["platform"].is_string());

    // 3. Verify B opens ZERO-AUTH workbench tunnel (host switch) to Host A and queries `/api/mesh/rpc/info`!
    let tunnel = mesh_b
        .open_tunnel(&status_a.node_id)
        .await
        .expect("open workbench tunnel across Mesh Group");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let wb_resp = client
        .get(format!("{}/api/mesh/rpc/info", tunnel.local_url))
        .send()
        .await
        .expect("call remote workbench info over Mesh Group tunnel");
    assert_eq!(wb_resp.status(), StatusCode::OK);
    let wb_json: Value = wb_resp.json().await.unwrap();
    assert_eq!(wb_json["ok"], true);
    assert_eq!(wb_json["hands"], true);

    // 4. Verify `is_true_local_request` STILL blocks remote Mesh Group peers from privileged local routes!
    let mut priv_req = Request::builder()
        .method(Method::POST)
        .uri("/api/control/invites/refresh")
        .header("content-type", "application/json")
        .body(Body::from(json!({ "kind": "permanent" }).to_string()))
        .unwrap();
    priv_req.extensions_mut().insert(MeshPeerContext {
        remote_node_id: status_b.node_id.clone(),
        account_id: "other".into(),
        is_same_account: false,
        is_same_mesh_group: true,
        scopes: vec!["workbench".into(), "control".into()],
    });
    let priv_resp = app_a.clone().oneshot(priv_req).await.unwrap();
    assert_eq!(
        priv_resp.status(),
        StatusCode::FORBIDDEN,
        "remote Mesh Group peer MUST NOT access local-only control invite endpoints"
    );

    // 5. Verify virtual mesh_ip + real direct_addrs + local-only `/api/mesh/tun` endpoint!
    let (st_status, status_json) = http_json(&app_a, Method::GET, "/api/mesh/status", None).await;
    assert_eq!(st_status, StatusCode::OK);
    let mesh_ip_a = status_json["mesh_ip"]
        .as_str()
        .expect("Host A status must expose Hub-assigned mesh_ip");
    assert!(
        mesh_ip_a.starts_with("10.123.45."),
        "expected 10.123.45.x mesh_ip, got {mesh_ip_a}"
    );
    assert_eq!(status_json["tun"]["running"], false);

    let (st_grps, grps_json) = http_json(&app_a, Method::GET, "/api/mesh/groups", None).await;
    assert_eq!(st_grps, StatusCode::OK);
    let members = grps_json["groups"][0]["members"].as_array().unwrap();
    assert!(members
        .iter()
        .all(|m| m["mesh_ip"].as_str().is_some_and(|ip| ip.starts_with("10.123.45."))));

    let (st_tun_get, tun_json) = http_json(&app_a, Method::GET, "/api/mesh/tun", None).await;
    assert_eq!(st_tun_get, StatusCode::OK);
    assert_eq!(tun_json["running"], false);
    assert_eq!(tun_json["cidr"], "10.123.45.0/24");

    let (st_tun_off, tun_off_json) = http_json(
        &app_a,
        Method::POST,
        "/api/mesh/tun",
        Some(json!({ "enabled": false })),
    )
    .await;
    assert_eq!(st_tun_off, StatusCode::OK);
    assert_eq!(tun_off_json["enabled"], false);

    // Remote peer MUST NOT toggle local TUN adapter!
    let mut tun_remote_req = Request::builder()
        .method(Method::POST)
        .uri("/api/mesh/tun")
        .header("content-type", "application/json")
        .body(Body::from(json!({ "enabled": true }).to_string()))
        .unwrap();
    tun_remote_req.extensions_mut().insert(MeshPeerContext {
        remote_node_id: status_b.node_id.clone(),
        account_id: "other".into(),
        is_same_account: false,
        is_same_mesh_group: true,
        scopes: vec!["workbench".into(), "control".into()],
    });
    let tun_remote_resp = app_a.clone().oneshot(tun_remote_req).await.unwrap();
    assert_eq!(tun_remote_resp.status(), StatusCode::FORBIDDEN);

    let _ = mesh_b.hub_logout().await;
    let _ = mesh_a.hub_logout().await;
    hub.shutdown().await;
}

#[tokio::test]
async fn standalone_remote_control_dual_invites_zero_discovery_and_revocation_e2e() {
    let hub = start_test_hub().await;
    let hub_url = hub.http_url().to_string();

    let (app_a, mesh_a, _dir_a) = build_full_server_node().await;
    let (app_b, mesh_b, _dir_b) = build_full_server_node().await;

    // A and B are logged into two separate isolated accounts (NOT in any shared Mesh Group)
    let status_a = mesh_a
        .hub_auth(
            true,
            Some(hub_url.clone()),
            "rc_target".into(),
            "secret1234".into(),
            Some("Target-PC".into()),
        )
        .await
        .unwrap();
    let _status_b = mesh_b
        .hub_auth(
            true,
            Some(hub_url.clone()),
            "rc_helper".into(),
            "secret1234".into(),
            Some("Helper-Laptop".into()),
        )
        .await
        .unwrap();

    // 1. Host A creates BOTH one-time (`RC1-...`) and permanent (`RCP-...`) control invite codes
    let (st1, ot_inv) = http_json(
        &app_a,
        Method::POST,
        "/api/control/invites/refresh",
        Some(json!({ "kind": "one_time" })),
    )
    .await;
    assert_eq!(st1, StatusCode::OK, "create one_time failed: {ot_inv}");
    let ot_code_1 = ot_inv["code"].as_str().unwrap().to_owned();
    assert!(ot_code_1.starts_with("RC1-"));

    let (st2, perm_inv) = http_json(
        &app_a,
        Method::POST,
        "/api/control/invites/refresh",
        Some(json!({ "kind": "permanent" })),
    )
    .await;
    assert_eq!(st2, StatusCode::OK, "create permanent failed: {perm_inv}");
    let perm_code_1 = perm_inv["code"].as_str().unwrap().to_owned();
    assert!(perm_code_1.starts_with("RCP-"));

    // 2. Controller B connects via Host A's ONE-TIME code (no approval popup!)
    let (st_conn, conn_val) = http_json(
        &app_b,
        Method::POST,
        "/api/control/connect-code",
        Some(json!({ "code": ot_code_1 })),
    )
    .await;
    assert_eq!(st_conn, StatusCode::OK, "connect-code failed: {conn_val}");
    let ot_session_id = conn_val["session"]["session_id"].as_str().unwrap().to_owned();
    assert_eq!(conn_val["session"]["host_node_id"], status_a.node_id);

    // 2a. Controller B executes real P2P remote control RPC over standalone session!
    let (st_rpc, rpc_val) = http_json(
        &app_b,
        Method::POST,
        &format!("/api/control/sessions/{ot_session_id}/invoke"),
        Some(json!({ "action": "device.info", "params": {} })),
    )
    .await;
    assert_eq!(st_rpc, StatusCode::OK, "standalone control RPC failed: {rpc_val}");
    assert_eq!(rpc_val["ok"], true);
    assert!(rpc_val["result"]["platform"].is_string());

    // 2b. Verify ONE-TIME code immediately invalidated & auto-rotated on Host A!
    let (st_reuse, _) = http_json(
        &app_b,
        Method::POST,
        "/api/control/connect-code",
        Some(json!({ "code": ot_code_1 })),
    )
    .await;
    assert_ne!(st_reuse, StatusCode::OK, "one-time code must fail on second use");

    let (st_get_a, invites_a) = http_json(&app_a, Method::GET, "/api/control/invites", None).await;
    assert_eq!(st_get_a, StatusCode::OK);
    let ot_code_2 = invites_a["one_time"]["code"].as_str().unwrap().to_owned();
    assert_ne!(ot_code_2, ot_code_1, "one-time code must auto-rotate to a brand-new code");
    assert_eq!(invites_a["one_time"]["version"], 2);

    // 3. ZERO MESH DISCOVERY INVARIANT:
    // Host A must NEVER appear in B's `/api/mesh/nodes` or `/api/control/devices`!
    let (_, b_mesh_nodes) = http_json(&app_b, Method::GET, "/api/mesh/nodes", None).await;
    assert!(
        !b_mesh_nodes["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["node_id"] == status_a.node_id),
        "Host A must NEVER appear in Controller B's /api/mesh/nodes!"
    );
    let (_, b_ctrl_devs) = http_json(&app_b, Method::GET, "/api/control/devices?refresh=true", None).await;
    assert!(
        !b_ctrl_devs["devices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"] == status_a.node_id),
        "Host A must NEVER appear in Controller B's /api/control/devices!"
    );

    // 4. PERMANENT INVITE LIFECYCLE:
    // Reusable without auto-rotating; manual refresh IMMEDIATELY revokes old active sessions!
    let (st_p1, p1_val) = http_json(
        &app_b,
        Method::POST,
        "/api/control/connect-code",
        Some(json!({ "code": perm_code_1 })),
    )
    .await;
    assert_eq!(st_p1, StatusCode::OK);
    let p1_session_id = p1_val["session"]["session_id"].as_str().unwrap().to_owned();

    let (st_p1_rpc, _) = http_json(
        &app_b,
        Method::POST,
        &format!("/api/control/sessions/{p1_session_id}/invoke"),
        Some(json!({ "action": "device.info", "params": {} })),
    )
    .await;
    assert_eq!(st_p1_rpc, StatusCode::OK);

    // Second connect with SAME permanent code still works (no auto-rotation)
    let (st_p2, _) = http_json(
        &app_b,
        Method::POST,
        "/api/control/connect-code",
        Some(json!({ "code": perm_code_1 })),
    )
    .await;
    assert_eq!(st_p2, StatusCode::OK);

    // Host A manually refreshes permanent code -> old permanent code invalid AND old active
    // permanent session is IMMEDIATELY rejected on Host A!
    let perm_v2 = mesh_a
        .refresh_control_invite(ControlInviteKind::Permanent)
        .await
        .unwrap();
    assert_eq!(perm_v2.version, 2);
    assert_ne!(perm_v2.code.as_deref(), Some(perm_code_1.as_str()));

    tokio::time::sleep(Duration::from_millis(50)).await;
    let (st_old_rpc, old_rpc_val) = http_json(
        &app_b,
        Method::POST,
        &format!("/api/control/sessions/{p1_session_id}/invoke"),
        Some(json!({ "action": "device.info", "params": {} })),
    )
    .await;
    assert_ne!(
        st_old_rpc,
        StatusCode::OK,
        "old permanent session MUST be rejected after Host A manually refreshed permanent code: {old_rpc_val}"
    );

    // 5. Verify account unbind returns cleanly to standalone mode (`disabled` / `none`),
    //    and allows switching accounts on both devices into a shared account (`@demo_user`).
    let unbound_a = mesh_a.hub_unbind_account().await.unwrap();
    assert_eq!(unbound_a.status, "disabled");
    assert_eq!(unbound_a.auth_mode, "none");
    let unbound_b_initial = mesh_b.hub_unbind_account().await.unwrap();
    assert_eq!(unbound_b_initial.status, "disabled");
    assert_eq!(unbound_b_initial.auth_mode, "none");

    let reg_a = mesh_a
        .hub_auth(
            true,
            Some(hub_url.clone()),
            "demo_user".into(),
            "secret1234".into(),
            None,
        )
        .await
        .expect("device A registers into @demo_user");
    assert_eq!(reg_a.account_handle.as_deref(), Some("demo_user"));
    let reg_b = mesh_b
        .hub_auth(
            false,
            Some(hub_url.clone()),
            "demo_user".into(),
            "secret1234".into(),
            None,
        )
        .await
        .expect("device B logs into same password account");
    assert_eq!(reg_b.account_id, reg_a.account_id);

    // Both A & B automatically share the account's dedicated Mesh group AND see the same MG-... invite code!
    let groups_a = mesh_a.list_mesh_groups().await.unwrap();
    let default_group = groups_a
        .iter()
        .find(|g| g.is_account_default)
        .expect("account mesh group present");
    assert_eq!(default_group.member_count, 2);
    let account_invite_code = default_group
        .active_invite
        .as_ref()
        .and_then(|inv| inv.code.clone())
        .expect("account group has auto-generated MG-... invite code");
    let groups_b = mesh_b.list_mesh_groups().await.unwrap();
    assert_eq!(
        groups_b[0]
            .active_invite
            .as_ref()
            .and_then(|inv| inv.code.as_deref()),
        Some(account_invite_code.as_str())
    );

    // Unbind B -> B disconnects back to standalone mode (`disabled` / `none`) and cannot join groups while logged out!
    let unbound_b = mesh_b.hub_unbind_account().await.unwrap();
    assert_eq!(unbound_b.status, "disabled");
    assert_eq!(unbound_b.auth_mode, "none");
    assert!(mesh_b.list_mesh_groups().await.is_err());
    assert!(mesh_b.join_mesh_group(&account_invite_code).await.is_err());

    // After logging into another account (`@guest_user`), B can join @demo_user's group via invite code and leave it.
    let reg_guest = mesh_b
        .hub_auth(
            true,
            Some(hub_url.clone()),
            "guest_user".into(),
            "secret1234".into(),
            None,
        )
        .await
        .unwrap();
    assert!(mesh_b
        .create_mesh_group(CreateMeshGroupRequest {
            name: "Manual-Group".into(),
            description: String::new(),
            create_invite: true,
        })
        .await
        .is_err());
    let rejoined = mesh_b.join_mesh_group(&account_invite_code).await.unwrap();
    assert_eq!(rejoined.id, default_group.id);
    // And as an external invited member, B can self-leave @demo_user's account group (keeping its own @guest_user group).
    mesh_b
        .remove_mesh_group_member(&default_group.id, &reg_guest.node_id)
        .await
        .unwrap();
    let remaining_groups = mesh_b.list_mesh_groups().await.unwrap();
    assert!(!remaining_groups.iter().any(|g| g.id == default_group.id));

    let _ = mesh_b.hub_logout().await;
    let _ = mesh_a.hub_logout().await;
    hub.shutdown().await;
}

#[tokio::test]
async fn expired_session_reconnect_and_legacy_anonymous_self_heal_e2e() {
    use astmora_server::{
        config::ConfigStore,
        mesh::{MeshManager, MeshPersistedState, INTERNAL_MESH_STATE_KEY},
    };

    let hub = start_test_hub().await;
    let hub_url = hub.http_url().to_string();

    // 1. Device A logs in normally with @maxenlin.
    let dir_a = tempfile::tempdir().unwrap();
    let store_a = ConfigStore::in_memory().unwrap();
    let mesh_a = MeshManager::new(store_a.clone(), dir_a.path().to_path_buf());
    let status_a = mesh_a
        .hub_auth(
            true,
            Some(hub_url.clone()),
            "maxenlin".into(),
            "secret1234".into(),
            Some("DESKTOP-DEV".into()),
        )
        .await
        .unwrap();
    assert_eq!(status_a.auth_mode, "account");
    assert_eq!(status_a.account_handle.as_deref(), Some("maxenlin"));
    mesh_a.shutdown().await;

    // 2. Simulate 30-day session token expiry: replace persisted session_token with an expired/invalid
    //    token and restart MeshManager -> must seamlessly reconnect via Ed25519 and STAY auth_mode="account"!
    let mut persisted: MeshPersistedState = store_a
        .load_internal_json(INTERNAL_MESH_STATE_KEY)
        .unwrap()
        .unwrap();
    persisted.session_token = Some("ahub_expired_invalid_token".to_owned());
    store_a
        .save_internal_json(INTERNAL_MESH_STATE_KEY, "expired token test", &persisted)
        .unwrap();

    let mesh_a_restarted = MeshManager::new(store_a.clone(), dir_a.path().to_path_buf());
    mesh_a_restarted.start_if_configured().await;
    let after_expired = mesh_a_restarted.status_view().await;
    assert_eq!(after_expired.status, "ready");
    assert_eq!(after_expired.auth_mode, "account");
    assert_eq!(after_expired.account_handle.as_deref(), Some("maxenlin"));
    mesh_a_restarted.shutdown().await;

    // 3. Simulate the legacy corrupted state (`anonymous: true`, `account_handle: None`, `session_token: None`)
    //    while Hub still has this device bound to @maxenlin -> must self-heal back to @maxenlin!
    persisted.anonymous = true;
    persisted.session_token = None;
    persisted.account_handle = None;
    persisted.enabled = true;
    store_a
        .save_internal_json(INTERNAL_MESH_STATE_KEY, "corrupted legacy state", &persisted)
        .unwrap();

    let mesh_a_healed = MeshManager::new(store_a.clone(), dir_a.path().to_path_buf());
    mesh_a_healed.start_if_configured().await;
    let healed_status = mesh_a_healed.status_view().await;
    assert_eq!(healed_status.status, "ready");
    assert_eq!(healed_status.auth_mode, "account");
    assert_eq!(healed_status.account_handle.as_deref(), Some("maxenlin"));
    mesh_a_healed.shutdown().await;

    // 4. Simulate a legacy TRULY anonymous device (`anonymous: true`, never bound to any password account) ->
    //    startup must clear anonymous state and return to standalone (`disabled` / `none`)!
    let dir_anon = tempfile::tempdir().unwrap();
    let store_anon = ConfigStore::in_memory().unwrap();
    store_anon
        .save_internal_json(
            INTERNAL_MESH_STATE_KEY,
            "legacy truly anonymous",
            &MeshPersistedState {
                hub_url: hub_url.clone(),
                account_id: None,
                account_handle: None,
                account_email: None,
                account_display_name: None,
                account_avatar_url: None,
                session_token: None,
                access_key: None,
                anonymous: true,
                enabled: true,
                user_disabled: false,
                tun_enabled: false,
                tun_enabled_by_exit: false,
                tun_name: None,
                last_mesh_ip: None,
            },
        )
        .unwrap();
    let mesh_anon = MeshManager::new(store_anon, dir_anon.path().to_path_buf());
    mesh_anon.start_if_configured().await;
    let anon_after = mesh_anon.status_view().await;
    assert_eq!(anon_after.status, "disabled");
    assert_eq!(anon_after.auth_mode, "none");

    hub.shutdown().await;
}
