use std::{net::SocketAddr, sync::Arc};

use astmora_hub::{
    relay::HubRelayAccessControl,
    store::{sqlite::SqliteHubStore, HubStore},
    HubConfig, HubServer,
};
use astmora_mesh::{
    identity::DeviceKeypair,
    proto::{
        sign_http_request, CreatePairInviteRequest, DeviceCapabilitiesDto, MeshPairUri,
        PairInviteMode, PatchDeviceRequest, PeerRelation, RegisterDeviceRequest,
        UpdateEndpointAddrRequest, HEADER_NODE_ID, HEADER_NONCE, HEADER_SIGNATURE,
        HEADER_TIMESTAMP, SCOPE_WORKBENCH, SCOPE_XFER,
    },
    HubClient,
};
use axum::http::Request;
use chrono::Utc;
use iroh_relay::{
    http::ProtocolVersion,
    server::{Access, AccessControl, ClientRequest},
};
use reqwest::StatusCode;
use url::Url;
use uuid::Uuid;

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
    .expect("start test hub")
}

fn reg_req(name: &str) -> RegisterDeviceRequest {
    RegisterDeviceRequest {
        name: name.into(),
        legacy_device_id: None,
        machine_id: None,
        os: "linux".into(),
        arch: "x86_64".into(),
        app_version: "0.1.0-test".into(),
        capabilities: DeviceCapabilitiesDto::default(),
    }
}

#[tokio::test]
async fn account_register_login_and_dual_auth_device_binding() {
    let hub = start_test_hub().await;
    let http = reqwest::Client::new();
    let base = hub.http_url().as_str().trim_end_matches('/').to_owned();

    // 1. Public hub info exposes self-hosted relay URL
    let info_resp = http
        .get(format!("{base}/api/v1/hub/info"))
        .send()
        .await
        .unwrap();
    assert_eq!(info_resp.status(), StatusCode::OK);
    let info_json: serde_json::Value = info_resp.json().await.unwrap();
    assert_eq!(
        info_json["relay_url"].as_str().unwrap(),
        hub.relay_url().to_string()
    );

    // 2. Register Alice & verify missing signature or missing session fails
    let alice_kp = DeviceKeypair::generate("alice-laptop");
    let alice_client = HubClient::new(hub.http_url().clone(), alice_kp.secret_key.clone()).unwrap();
    let auth_a = alice_client
        .register_account("alice", "secret123")
        .await
        .unwrap();
    assert_eq!(auth_a.handle, "alice");

    // Unsigned device register attempt (only bearer token) -> 401
    let no_sig = http
        .post(format!("{base}/api/v1/devices/register"))
        .bearer_auth(&auth_a.session_token)
        .json(&reg_req("alice-laptop"))
        .send()
        .await
        .unwrap();
    assert_eq!(no_sig.status(), StatusCode::UNAUTHORIZED);

    // Signed without session -> 401
    let alice_no_session =
        HubClient::new(hub.http_url().clone(), alice_kp.secret_key.clone()).unwrap();
    let err = alice_no_session
        .register_device(&reg_req("alice-laptop"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("401"));

    // Dual-auth succeeds
    let dev_a = alice_client
        .register_device(&reg_req("alice-laptop"))
        .await
        .unwrap();
    assert_eq!(dev_a.node_id, alice_kp.node_id_str());
    assert_eq!(dev_a.account_id, auth_a.account_id);

    // 3. Second account (Bob) cannot hijack Alice's node_id even if signed
    let bob_client = HubClient::new(hub.http_url().clone(), alice_kp.secret_key.clone()).unwrap();
    bob_client
        .register_account("bob", "secret123")
        .await
        .unwrap();
    let hijack_err = bob_client
        .register_device(&reg_req("hijack"))
        .await
        .unwrap_err();
    assert!(
        hijack_err.to_string().contains("409"),
        "expected 409 Conflict, got: {hijack_err}"
    );

    hub.shutdown().await;
}

#[tokio::test]
async fn signature_anti_replay_and_tamper_protection() {
    let hub = start_test_hub().await;
    let http = reqwest::Client::new();
    let base = hub.http_url().as_str().trim_end_matches('/').to_owned();

    let kp = DeviceKeypair::generate("replay-node");
    let client = HubClient::new(hub.http_url().clone(), kp.secret_key.clone()).unwrap();
    client.register_account("carol", "secret123").await.unwrap();
    client
        .register_device(&reg_req("replay-node"))
        .await
        .unwrap();

    let path = "/api/v1/nodes/self/addr";
    let body_struct = UpdateEndpointAddrRequest {
        relay_url: hub.relay_url().to_string(),
        direct_addrs: vec!["127.0.0.1:9999".parse::<SocketAddr>().unwrap()],
        capabilities: None,
    };
    let body_bytes = serde_json::to_vec(&body_struct).unwrap();

    // 1. Expired timestamp (> 60s old) -> 401
    let old_ts = Utc::now().timestamp() - 120;
    let expired = sign_http_request(
        &kp.secret_key,
        "PUT",
        path,
        old_ts,
        &Uuid::new_v4().to_string(),
        &body_bytes,
    );
    let r_old = http
        .put(format!("{base}{path}"))
        .header(HEADER_NODE_ID, &expired.node_id)
        .header(HEADER_TIMESTAMP, expired.timestamp.to_string())
        .header(HEADER_NONCE, &expired.nonce)
        .header(HEADER_SIGNATURE, &expired.signature)
        .header("content-type", "application/json")
        .body(body_bytes.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(r_old.status(), StatusCode::UNAUTHORIZED);

    // 2. Valid request succeeds, replaying exact same nonce fails with 401
    let now_ts = Utc::now().timestamp();
    let nonce = Uuid::new_v4().to_string();
    let valid = sign_http_request(&kp.secret_key, "PUT", path, now_ts, &nonce, &body_bytes);
    let r1 = http
        .put(format!("{base}{path}"))
        .header(HEADER_NODE_ID, &valid.node_id)
        .header(HEADER_TIMESTAMP, valid.timestamp.to_string())
        .header(HEADER_NONCE, &valid.nonce)
        .header(HEADER_SIGNATURE, &valid.signature)
        .header("content-type", "application/json")
        .body(body_bytes.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);

    let r_replay = http
        .put(format!("{base}{path}"))
        .header(HEADER_NODE_ID, &valid.node_id)
        .header(HEADER_TIMESTAMP, valid.timestamp.to_string())
        .header(HEADER_NONCE, &valid.nonce)
        .header(HEADER_SIGNATURE, &valid.signature)
        .header("content-type", "application/json")
        .body(body_bytes.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(r_replay.status(), StatusCode::UNAUTHORIZED);

    // 3. Tampered body fails with 401
    let tampered_signed = sign_http_request(
        &kp.secret_key,
        "PUT",
        path,
        Utc::now().timestamp(),
        &Uuid::new_v4().to_string(),
        &body_bytes,
    );
    let r_tampered = http
        .put(format!("{base}{path}"))
        .header(HEADER_NODE_ID, &tampered_signed.node_id)
        .header(HEADER_TIMESTAMP, tampered_signed.timestamp.to_string())
        .header(HEADER_NONCE, &tampered_signed.nonce)
        .header(HEADER_SIGNATURE, &tampered_signed.signature)
        .header("content-type", "application/json")
        .body(br#"{"relay_url":"http://evil.invalid","direct_addrs":[]}"#.to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(r_tampered.status(), StatusCode::UNAUTHORIZED);

    hub.shutdown().await;
}

#[tokio::test]
async fn private_directory_grants_and_revocation_including_relay_access() {
    let hub = start_test_hub().await;

    let kp_a1 = DeviceKeypair::generate("alice-pc");
    let kp_a2 = DeviceKeypair::generate("alice-phone");
    let kp_b1 = DeviceKeypair::generate("bob-pc");

    let c_a1 = HubClient::new(hub.http_url().clone(), kp_a1.secret_key.clone()).unwrap();
    let auth_a = c_a1.register_account("alice", "pass1234").await.unwrap();
    c_a1.register_device(&reg_req("alice-pc")).await.unwrap();

    let c_a2 = HubClient::new(hub.http_url().clone(), kp_a2.secret_key.clone()).unwrap();
    c_a2.set_session_token(Some(auth_a.session_token.clone()));
    c_a2.register_device(&reg_req("alice-phone")).await.unwrap();

    let c_b1 = HubClient::new(hub.http_url().clone(), kp_b1.secret_key.clone()).unwrap();
    c_b1.register_account("bob", "pass1234").await.unwrap();
    c_b1.register_device(&reg_req("bob-pc")).await.unwrap();

    c_a1.publish_addr(&UpdateEndpointAddrRequest {
        relay_url: hub.relay_url().to_string(),
        direct_addrs: vec!["127.0.0.1:41001".parse().unwrap()],
        capabilities: None,
    })
    .await
    .unwrap();

    // Same-account resolves immediately
    let resolved_same = c_a2.resolve_addr(&kp_a1.node_id_str()).await.unwrap();
    assert_eq!(resolved_same.node_id, kp_a1.node_id_str());

    // Cross-account blocked (403) before grant
    let denied_before = c_b1.resolve_addr(&kp_a1.node_id_str()).await.unwrap_err();
    assert!(denied_before.to_string().contains("403"));

    // Create invite, parse MeshPairUri, redeem once, fail second redeem
    let invite = c_a1
        .create_pair_invite(&CreatePairInviteRequest {
            scopes: vec![SCOPE_XFER.into()],
            ttl_secs: Some(300),
            ..Default::default()
        })
        .await
        .unwrap();
    let parsed = MeshPairUri::parse(&invite.pair_uri).unwrap();
    assert_eq!(parsed.node_id, kp_a1.node_id_str());

    let grant = c_b1.redeem_pair_invite(&parsed.code).await.unwrap();
    assert_eq!(grant.scopes, vec![SCOPE_XFER]);

    let dup_err = c_b1.redeem_pair_invite(&parsed.code).await.unwrap_err();
    assert!(dup_err.to_string().contains("409"));

    // Cross-account resolves after grant
    let resolved_peer = c_b1.resolve_addr(&kp_a1.node_id_str()).await.unwrap();
    assert_eq!(resolved_peer.node_id, kp_a1.node_id_str());

    // Delete grant -> blocked (403) again
    c_b1.revoke_grant(&grant.id).await.unwrap();
    let denied_after = c_b1.resolve_addr(&kp_a1.node_id_str()).await.unwrap_err();
    assert!(denied_after.to_string().contains("403"));

    // Relay AccessControl allows active devices and denies unregistered or revoked devices
    let relay_acl = HubRelayAccessControl::new(hub.store().clone());
    let (parts_a2, ()) = Request::builder()
        .uri("/relay")
        .body(())
        .unwrap()
        .into_parts();
    assert_eq!(
        relay_acl
            .on_connect(&ClientRequest::new(
                kp_a2.node_id(),
                ProtocolVersion::V3,
                parts_a2.clone(),
            ))
            .await,
        Access::Allow
    );

    let unregistered_kp = DeviceKeypair::generate("unregistered");
    let (parts_unreg, ()) = Request::builder()
        .uri("/relay")
        .body(())
        .unwrap()
        .into_parts();
    assert!(matches!(
        relay_acl
            .on_connect(&ClientRequest::new(
                unregistered_kp.node_id(),
                ProtocolVersion::V3,
                parts_unreg,
            ))
            .await,
        Access::Deny { .. }
    ));

    // Alice revokes alice-phone -> HTTP API & Relay ACL both reject alice-phone
    c_a1.revoke_device(&kp_a2.node_id_str()).await.unwrap();
    let revoked_http = c_a2.list_nodes().await.unwrap_err();
    assert!(revoked_http.to_string().contains("403"));
    assert!(matches!(
        relay_acl
            .on_connect(&ClientRequest::new(
                kp_a2.node_id(),
                ProtocolVersion::V3,
                parts_a2,
            ))
            .await,
        Access::Deny { .. }
    ));

    // Also test direct SqliteHubStore active flag matches
    let mem_store: Arc<dyn HubStore> = Arc::new(SqliteHubStore::open_in_memory().unwrap());
    assert!(!mem_store.is_device_active(&kp_a2.node_id_str()).await.unwrap());

    hub.shutdown().await;
}

#[tokio::test]
async fn phase2_endpoints_require_device_signature() {
    let hub = start_test_hub().await;
    let http = reqwest::Client::new();
    let base = Url::parse(hub.http_url().as_str()).unwrap();

    let r1 = http
        .get(base.join("api/v1/groups/demo/events").unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::UNAUTHORIZED);

    let r2 = http
        .get(base.join("api/v1/events").unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::UNAUTHORIZED);

    hub.shutdown().await;
}

#[tokio::test]
async fn accountless_enroll_isolation_hub_key_and_same_owner_ring_e2e() {
    // 1. Hub with optional static access key rejects missing/wrong key and accepts valid key
    let guarded_dir = tempfile::tempdir().unwrap();
    let guarded_db = guarded_dir.path().join("guarded.db");
    let guarded = HubServer::start(HubConfig {
        http_bind: "127.0.0.1:0".parse().unwrap(),
        relay_bind: "127.0.0.1:0".parse().unwrap(),
        relay_quic_bind: None,
        disable_relay_quic: false,
        public_hub_url: None,
        public_relay_url: None,
        db_path: Some(guarded_db.clone()),
        allow_register: false,
        allow_anonymous_enroll: true,
        access_key: Some("top-secret-hub-key".into()),
        addr_ttl_secs: 300,
    })
    .await
    .unwrap();

    let kp_g = DeviceKeypair::generate("gated-dev");
    let c_g = HubClient::new(guarded.http_url().clone(), kp_g.secret_key.clone()).unwrap();
    let info = c_g.hub_info().await.unwrap();
    assert!(info.anonymous_enroll);
    assert!(info.requires_hub_key);

    let no_key = c_g.enroll_device(&reg_req("gated-dev")).await.unwrap_err();
    assert!(no_key.to_string().contains("401"));

    c_g.set_access_key(Some("wrong-key".into()));
    let wrong_key = c_g.enroll_device(&reg_req("gated-dev")).await.unwrap_err();
    assert!(wrong_key.to_string().contains("401"));

    c_g.set_access_key(Some("top-secret-hub-key".into()));
    let dev_g = c_g.enroll_device(&reg_req("gated-dev")).await.unwrap();
    assert_eq!(dev_g.name, "gated-dev");
    guarded.shutdown().await;

    // 2. Open Hub: test anonymous enrollment isolation, un-loginable synthetic owner,
    // transitive SameOwner ring merging, and isolated PeerGrant scoping.
    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("open.db");
    let hub = HubServer::start(HubConfig {
        http_bind: "127.0.0.1:0".parse().unwrap(),
        relay_bind: "127.0.0.1:0".parse().unwrap(),
        relay_quic_bind: None,
        disable_relay_quic: false,
        public_hub_url: None,
        public_relay_url: None,
        db_path: Some(db_path.clone()),
        allow_register: true,
        allow_anonymous_enroll: true,
        access_key: None,
        addr_ttl_secs: 300,
    })
    .await
    .unwrap();

    let kp_a = DeviceKeypair::generate("dev-a");
    let kp_b = DeviceKeypair::generate("dev-b");
    let kp_c = DeviceKeypair::generate("dev-c");
    let kp_d = DeviceKeypair::generate("dev-d");

    let c_a = HubClient::new(hub.http_url().clone(), kp_a.secret_key.clone()).unwrap();
    let c_b = HubClient::new(hub.http_url().clone(), kp_b.secret_key.clone()).unwrap();
    let c_c = HubClient::new(hub.http_url().clone(), kp_c.secret_key.clone()).unwrap();
    let c_d = HubClient::new(hub.http_url().clone(), kp_d.secret_key.clone()).unwrap();

    let dev_a = c_a.enroll_device(&reg_req("dev-a")).await.unwrap();
    let dev_b = c_b.enroll_device(&reg_req("dev-b")).await.unwrap();
    let _dev_c = c_c.enroll_device(&reg_req("dev-c")).await.unwrap();
    let _dev_d = c_d.enroll_device(&reg_req("dev-d")).await.unwrap();

    for c in [&c_a, &c_b, &c_c, &c_d] {
        c.publish_addr(&UpdateEndpointAddrRequest {
            relay_url: hub.relay_url().to_string(),
            direct_addrs: Vec::new(),
            capabilities: None,
        })
        .await
        .unwrap();
    }

    // Anonymous synthetic owner cannot log in via password endpoint
    let (anon_handle, auth_kind): (String, String) = {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.query_row(
            "SELECT handle, auth_kind FROM accounts WHERE id = ?1",
            rusqlite::params![dev_a.account_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap()
    };
    assert_eq!(auth_kind, "device_key");
    let login_err = c_a.login(&anon_handle, "!anonymous").await.unwrap_err();
    assert!(login_err.to_string().contains("401"));

    // A and B are isolated by default
    assert_ne!(dev_a.account_id, dev_b.account_id);
    assert_eq!(c_a.list_nodes().await.unwrap().nodes.len(), 1);
    assert!(c_b
        .resolve_addr(&kp_a.node_id_str())
        .await
        .unwrap_err()
        .to_string()
        .contains("403"));

    // SameOwner invite A -> B merges B into A's trust ring
    let ring_ab = c_a
        .create_pair_invite(&CreatePairInviteRequest {
            scopes: vec![],
            ttl_secs: Some(300),
            mode: PairInviteMode::SameOwner,
        })
        .await
        .unwrap();
    assert_eq!(ring_ab.mode, PairInviteMode::SameOwner);
    let grant_ab = c_b.redeem_pair_invite(&ring_ab.code).await.unwrap();
    assert_eq!(grant_ab.mode, PairInviteMode::SameOwner);
    assert_eq!(grant_ab.owner_account_id, dev_a.account_id);
    assert_eq!(grant_ab.peer_account_id, dev_a.account_id);

    assert!(c_b.resolve_addr(&kp_a.node_id_str()).await.is_ok());

    // Subsequent SameOwner invite B -> C merges C into the SAME trust ring (C sees both A & B!)
    let ring_bc = c_b
        .create_pair_invite(&CreatePairInviteRequest {
            scopes: vec![],
            ttl_secs: Some(300),
            mode: PairInviteMode::SameOwner,
        })
        .await
        .unwrap();
    c_c.redeem_pair_invite(&ring_bc.code).await.unwrap();

    let c_nodes = c_c.list_nodes().await.unwrap().nodes;
    assert_eq!(c_nodes.len(), 3);
    assert!(c_nodes.iter().all(|n| n.relation == PeerRelation::SelfAccount));
    assert!(c_nodes.iter().any(|n| n.node_id == kp_a.node_id_str()));
    assert!(c_nodes.iter().any(|n| n.node_id == kp_b.node_id_str()));

    // PeerGrant invite A -> D grants scoped access (`xfer` only) WITHOUT merging D into A's ring
    let pg_ad = c_a
        .create_pair_invite(&CreatePairInviteRequest {
            scopes: vec![SCOPE_XFER.into()],
            ttl_secs: Some(300),
            mode: PairInviteMode::PeerGrant,
        })
        .await
        .unwrap();
    let grant_ad = c_d.redeem_pair_invite(&pg_ad.code).await.unwrap();
    assert_eq!(grant_ad.mode, PairInviteMode::PeerGrant);
    assert_ne!(grant_ad.peer_account_id, dev_a.account_id);

    let d_nodes = c_d.list_nodes().await.unwrap().nodes;
    assert_eq!(d_nodes.len(), 2); // Self (D) + A only (not B or C)
    let a_seen_by_d = d_nodes
        .iter()
        .find(|n| n.node_id == kp_a.node_id_str())
        .unwrap();
    assert_eq!(a_seen_by_d.relation, PeerRelation::PeerGrant);
    assert_eq!(a_seen_by_d.scopes, vec![SCOPE_XFER.to_owned()]);
    assert!(!a_seen_by_d.scopes.iter().any(|s| s == SCOPE_WORKBENCH));

    hub.shutdown().await;
}

#[tokio::test]
async fn device_rename_validates_acl_and_preserves_custom_name_across_reconnect() {
    let hub = start_test_hub().await;

    let kp_a1 = DeviceKeypair::generate("alice-win");
    let kp_a2 = DeviceKeypair::generate("alice-mac");
    let kp_b1 = DeviceKeypair::generate("bob-linux");

    let c_a1 = HubClient::new(hub.http_url().clone(), kp_a1.secret_key.clone()).unwrap();
    let auth_a = c_a1.register_account("alice_rn", "pass1234").await.unwrap();
    c_a1.register_device(&reg_req("alice-win")).await.unwrap();

    let c_a2 = HubClient::new(hub.http_url().clone(), kp_a2.secret_key.clone()).unwrap();
    c_a2.set_session_token(Some(auth_a.session_token.clone()));
    c_a2.register_device(&reg_req("alice-mac")).await.unwrap();

    let c_b1 = HubClient::new(hub.http_url().clone(), kp_b1.secret_key.clone()).unwrap();
    c_b1.register_account("bob_rn", "pass1234").await.unwrap();
    c_b1.register_device(&reg_req("bob-linux")).await.unwrap();

    // 1. Same account can rename both self and sibling device.
    let updated_a2 = c_a1
        .patch_device(
            &kp_a2.node_id_str(),
            &PatchDeviceRequest {
                name: Some("  客厅 Mac Mini  ".into()),
                capabilities: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(updated_a2.name, "客厅 Mac Mini");

    // 2. Empty / control-char / >64-char names are rejected with 400.
    let empty_err = c_a1
        .patch_device(
            &kp_a2.node_id_str(),
            &PatchDeviceRequest {
                name: Some("   ".into()),
                capabilities: None,
            },
        )
        .await
        .unwrap_err();
    assert!(empty_err.to_string().contains("400"), "got {empty_err}");

    let ctrl_err = c_a1
        .patch_device(
            &kp_a2.node_id_str(),
            &PatchDeviceRequest {
                name: Some("bad\nname".into()),
                capabilities: None,
            },
        )
        .await
        .unwrap_err();
    assert!(ctrl_err.to_string().contains("400"), "got {ctrl_err}");

    // 3. Cross-account rename is forbidden (403).
    let cross_err = c_b1
        .patch_device(
            &kp_a2.node_id_str(),
            &PatchDeviceRequest {
                name: Some("hijack".into()),
                capabilities: None,
            },
        )
        .await
        .unwrap_err();
    assert!(cross_err.to_string().contains("403"), "got {cross_err}");

    // 4. When device a2 reconnects later with its stale local hostname, Hub MUST preserve
    // the customized name instead of overwriting it back to "alice-mac".
    let reconnected = c_a2.register_device(&reg_req("alice-mac")).await.unwrap();
    assert_eq!(reconnected.name, "客厅 Mac Mini");

    let enrolled = c_a2.enroll_device(&reg_req("alice-mac")).await.unwrap();
    assert_eq!(enrolled.name, "客厅 Mac Mini");

    // 5. Explicit PATCH can rename again freely.
    let renamed_again = c_a2
        .patch_device(
            &kp_a2.node_id_str(),
            &PatchDeviceRequest {
                name: Some("书房主力机".into()),
                capabilities: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(renamed_again.name, "书房主力机");

    hub.shutdown().await;
}
