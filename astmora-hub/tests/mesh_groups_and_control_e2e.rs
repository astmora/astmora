use std::{net::SocketAddr, sync::Arc, time::Duration};

use astmora_hub::{HubConfig, HubServer};
use astmora_mesh::{
    alpn::{ALPN_CONTROL, ALPN_WORKBENCH},
    identity::DeviceKeypair,
    proto::{
        unseal_for_node, verify_control_ticket, AdminCreateMeshGroupRequest, ControlInviteKind,
        CreateMeshGroupInviteRequest, CreateMeshGroupRequest, DeviceCapabilitiesDto, HubBellEvent,
        MeshGroupRole, PeerRelation, PublishRelayRequest, RegisterDeviceRequest, RelayScope,
        UpdateEndpointAddrRequest, HEADER_NODE_ID, HEADER_NONCE, HEADER_SIGNATURE,
        HEADER_TIMESTAMP, SCOPE_CONTROL, SCOPE_WORKBENCH,
    },
    HubClient, HubClientError, MeshNode, MeshNodeConfig,
};
use futures::StreamExt;
use reqwest::StatusCode;
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message as WsMsg};

async fn start_test_hub(access_key: Option<&str>) -> HubServer {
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
        access_key: access_key.map(str::to_owned),
        addr_ttl_secs: 300,
    })
    .await
    .expect("start test hub")
}

fn device_req(name: &str) -> RegisterDeviceRequest {
    RegisterDeviceRequest {
        name: name.into(),
        legacy_device_id: None,
        machine_id: None,
        os: "linux".into(),
        arch: "x86_64".into(),
        app_version: "0.1.0".into(),
        capabilities: DeviceCapabilitiesDto::default(),
    }
}

async fn enroll_anon_device(
    hub: &HubServer,
    name: &str,
    access_key: Option<&str>,
) -> (DeviceKeypair, HubClient) {
    let kp = DeviceKeypair::generate(name);
    let client = HubClient::new(hub.http_url().clone(), kp.secret_key.clone()).unwrap();
    if let Some(k) = access_key {
        client.set_access_key(Some(k.to_owned()));
    }
    client.enroll_device(&device_req(name)).await.unwrap();
    (kp, client)
}

async fn connect_bell_ws(
    client: &HubClient,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let (ws_url, signed) = client.signed_ws_events_url_and_headers().unwrap();
    let mut req = ws_url.into_client_request().unwrap();
    let headers = req.headers_mut();
    headers.insert(HEADER_NODE_ID, signed.node_id.parse().unwrap());
    headers.insert(
        HEADER_TIMESTAMP,
        signed.timestamp.to_string().parse().unwrap(),
    );
    headers.insert(HEADER_NONCE, signed.nonce.parse().unwrap());
    headers.insert(HEADER_SIGNATURE, signed.signature.parse().unwrap());
    let (stream, _) = tokio_tungstenite::connect_async(req)
        .await
        .expect("connect bell WS /api/v1/events");
    stream
}

async fn recv_bell_event_matching<F>(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    mut predicate: F,
) -> HubBellEvent
where
    F: FnMut(&HubBellEvent) -> bool,
{
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(msg)) = ws.next().await {
            if let WsMsg::Text(txt) = msg {
                if let Ok(ev) = serde_json::from_str::<HubBellEvent>(&txt) {
                    if predicate(&ev) {
                        return ev;
                    }
                }
            }
        }
        panic!("bell ws closed before matching event arrived");
    })
    .await
    .expect("timed out waiting for bell event")
}

#[tokio::test]
async fn optional_account_register_claim_auto_default_group_and_unbind_e2e() {
    let hub = start_test_hub(None).await;

    // 1. Device A starts anonymously (no account needed). Manual group creation MUST be disabled (403).
    let (_kp_a, client_a) = enroll_anon_device(&hub, "MacBook-A", None).await;
    let create_err = client_a
        .create_mesh_group(&CreateMeshGroupRequest {
            name: "Manual-Group".into(),
            description: "Should be forbidden".into(),
            create_invite: true,
        })
        .await
        .unwrap_err();
    assert!(
        matches!(
            create_err,
            HubClientError::Api {
                status: StatusCode::FORBIDDEN,
                ..
            }
        ),
        "manual group creation must return 403 Forbidden, got: {create_err:?}"
    );
    assert!(client_a.list_mesh_groups().await.unwrap().groups.is_empty());

    // 2. Device A registers password account "alice" and claims itself (no 409!).
    // Each registered account IS exactly one dedicated Mesh group with an auto-generated MG-... code.
    client_a
        .register_account("alice", "pass123456")
        .await
        .unwrap();
    let claimed_a = client_a
        .register_device(&device_req("MacBook-A"))
        .await
        .unwrap();

    // Even logged-in accounts cannot manually create extra groups.
    let create_logged_in_err = client_a
        .create_mesh_group(&CreateMeshGroupRequest {
            name: "Extra-Group".into(),
            description: String::new(),
            create_invite: true,
        })
        .await
        .unwrap_err();
    assert!(matches!(
        create_logged_in_err,
        HubClientError::Api {
            status: StatusCode::FORBIDDEN,
            ..
        }
    ));

    // Verify A now has exactly 1 account group with a fixed reusable MG-... invite code visible!
    let groups_a = client_a.list_mesh_groups().await.unwrap().groups;
    assert_eq!(groups_a.len(), 1);
    let default_group = &groups_a[0];
    assert!(default_group.is_account_default);
    let alice_code = default_group
        .active_invite
        .as_ref()
        .and_then(|inv| inv.code.clone())
        .expect("account group auto-generates a fixed MG-... invite code");
    assert!(alice_code.starts_with("MG-"));

    // 3. Device B starts anonymously, logs into the same "alice" account, and binds.
    let (_kp_b, client_b) = enroll_anon_device(&hub, "Linux-B", None).await;
    client_b.login("alice", "pass123456").await.unwrap();
    let claimed_b = client_b
        .register_device(&device_req("Linux-B"))
        .await
        .unwrap();
    assert_eq!(claimed_a.account_id, claimed_b.account_id);

    // Both A and B are automatically in the same account group AND BOTH devices see the exact
    // same fixed MG-... invite code (unsealed via code_hub_sealed, zero DB plaintext)!
    let groups_b = client_b.list_mesh_groups().await.unwrap().groups;
    assert_eq!(groups_b.len(), 1);
    let default_b = &groups_b[0];
    assert_eq!(default_b.id, default_group.id);
    assert_eq!(default_b.member_count, 2);
    assert_eq!(default_b.my_role, MeshGroupRole::Owner);
    assert_eq!(
        default_b.active_invite.as_ref().and_then(|i| i.code.as_deref()),
        Some(alice_code.as_str()),
        "all devices logged into @alice must see the same account fixed invite code"
    );

    let nodes_a = client_a.list_nodes().await.unwrap().nodes;
    let b_seen_by_a = nodes_a
        .iter()
        .find(|n| n.node_id == client_b.node_id().to_string())
        .expect("A sees B automatically under same account");
    assert_eq!(b_seen_by_a.relation, PeerRelation::SelfAccount);
    assert!(b_seen_by_a.mesh_group_ids.contains(&default_group.id));

    // 4. Security check: a different password account "bob" CANNOT hijack Device A's node_id (409).
    let client_a_hijack =
        HubClient::new(hub.http_url().clone(), _kp_a.secret_key.clone()).unwrap();
    client_a_hijack
        .register_account("bob", "pass123456")
        .await
        .unwrap();
    let hijack_err = client_a_hijack
        .register_device(&device_req("Hijack-A"))
        .await
        .unwrap_err();
    assert!(
        matches!(
            hijack_err,
            HubClientError::Api {
                status: StatusCode::CONFLICT,
                ..
            }
        ),
        "expected 409 Conflict when hijacking password-bound device, got: {hijack_err:?}"
    );

    // 5. Device B unbinds (logs out of account): detached to fresh anonymous account and
    // removed from alice's account group.
    let unbound_b = client_b.unbind_device().await.unwrap();
    assert_ne!(unbound_b.account_id, claimed_a.account_id);

    let groups_b_after = client_b.list_mesh_groups().await.unwrap().groups;
    assert!(
        groups_b_after.iter().all(|g| g.id != default_group.id),
        "B must be removed from alice's account group after unbind"
    );

    let nodes_a_after = client_a.list_nodes().await.unwrap().nodes;
    assert!(
        !nodes_a_after
            .iter()
            .any(|n| n.node_id == client_b.node_id().to_string()),
        "A must no longer see B after B unbinds from account"
    );

    // 6. Security check: if initial Device A unbinds too, it MUST NOT retain stale ownership!
    client_a.unbind_device().await.unwrap();
    let stale_invite_err = client_a
        .create_mesh_group_invite(&default_group.id, &CreateMeshGroupInviteRequest::default())
        .await
        .unwrap_err();
    assert!(
        matches!(
            stale_invite_err,
            HubClientError::Api {
                status: StatusCode::FORBIDDEN,
                ..
            }
        ),
        "unbound former owner device must not retain stale invite permissions: {stale_invite_err:?}"
    );

    hub.shutdown().await;
}

#[tokio::test]
async fn multi_mesh_groups_non_transitive_isolation_and_admin_api_e2e() {
    let admin_key = "hub-secret-admin-key-2026";
    let hub = start_test_hub(Some(admin_key)).await;

    let (kp_a, client_a) = enroll_anon_device(&hub, "Alice-PC", Some(admin_key)).await;
    let (_kp_b, client_b) = enroll_anon_device(&hub, "Bob-PC", Some(admin_key)).await;
    let (_kp_c, client_c) = enroll_anon_device(&hub, "Edge-Server-C", Some(admin_key)).await;

    let node_a_id = client_a.node_id().to_string();
    let node_b_id = client_b.node_id().to_string();
    let node_c_id = client_c.node_id().to_string();

    // Register two separate accounts: @alice (owns G1) and @bob (owns G2); C remains anonymous.
    client_a.register_account("alice", "pass123456").await.unwrap();
    client_a.register_device(&device_req("Alice-PC")).await.unwrap();
    client_b.register_account("bob", "pass123456").await.unwrap();
    client_b.register_device(&device_req("Bob-PC")).await.unwrap();

    for (idx, c) in [&client_a, &client_b, &client_c].iter().enumerate() {
        c.publish_addr(&UpdateEndpointAddrRequest {
            relay_url: hub.relay_url().to_string(),
            direct_addrs: vec![format!("127.0.0.1:{}", 20100 + idx)
                .parse::<SocketAddr>()
                .unwrap()],
            capabilities: None,
        })
        .await
        .unwrap();
    }

    let mut ws_a = connect_bell_ws(&client_a).await;

    // Fetch @alice's dedicated account group G1 and rotate its fixed invite code.
    let g1 = client_a.list_mesh_groups().await.unwrap().groups.pop().unwrap();
    assert!(g1.is_account_default);
    let initial_code1 = g1
        .active_invite
        .as_ref()
        .and_then(|i| i.code.clone())
        .expect("initial account invite code");
    assert!(initial_code1.starts_with("MG-"));

    let inv1 = client_a
        .create_mesh_group_invite(&g1.id, &CreateMeshGroupInviteRequest::default())
        .await
        .unwrap();
    let code1 = inv1.code.clone().expect("plaintext code returned on rotate");
    assert!(code1.starts_with("MG-"));
    assert_ne!(code1, initial_code1);
    // Verify old rotated-out code no longer works
    assert!(client_c.join_mesh_group(&initial_code1).await.is_err());
    // Verify host A can also decrypt the sealed copy stored in DB
    let sealed1 = inv1.code_sealed.as_deref().expect("sealed code present");
    let aad1 = format!("mesh_group_invite:{}", g1.id);
    let decrypted1 = unseal_for_node(&kp_a.secret_key, aad1.as_bytes(), sealed1).unwrap();
    assert_eq!(String::from_utf8(decrypted1).unwrap(), code1);

    // Anonymous server C joins @alice's account group G1 using lowercase + surrounding spaces
    let joined_g1 = client_c
        .join_mesh_group(&format!("  {}  ", code1.to_lowercase()))
        .await
        .unwrap();
    assert_eq!(joined_g1.id, g1.id);
    assert_eq!(joined_g1.member_count, 2);
    assert!(
        joined_g1.active_invite.is_none(),
        "external member C must NEVER receive the group's invite code"
    );

    // A receives MeshGroupChanged bell in real time
    let bell = recv_bell_event_matching(&mut ws_a, |ev| {
        matches!(ev, HubBellEvent::MeshGroupChanged { group_id, reason } if group_id == &g1.id && reason == "member_joined")
    })
    .await;
    assert!(matches!(bell, HubBellEvent::MeshGroupChanged { .. }));

    // Anonymous server C ALSO joins @bob's account group G2 via @bob's auto-generated MG-... code
    let g2 = client_b.list_mesh_groups().await.unwrap().groups.pop().unwrap();
    assert!(g2.is_account_default);
    let code2 = g2
        .active_invite
        .as_ref()
        .and_then(|i| i.code.clone())
        .expect("bob account group auto-generated invite code");
    client_c.join_mesh_group(&code2).await.unwrap();

    // Multi-group verification: C is in BOTH @alice's G1 and @bob's G2, discovering A and B
    let groups_c = client_c.list_mesh_groups().await.unwrap().groups;
    assert_eq!(groups_c.len(), 2);
    assert!(
        groups_c.iter().all(|g| g.active_invite.is_none()),
        "member C must never see invite codes for groups it joined as member"
    );
    let nodes_c = client_c.list_nodes().await.unwrap().nodes;
    let a_seen_by_c = nodes_c
        .iter()
        .find(|n| n.node_id == node_a_id)
        .expect("C sees A");
    let b_seen_by_c = nodes_c
        .iter()
        .find(|n| n.node_id == node_b_id)
        .expect("C sees B");
    assert_eq!(a_seen_by_c.relation, PeerRelation::MeshGroup);
    assert!(a_seen_by_c.scopes.contains(&SCOPE_WORKBENCH.to_owned()));
    assert!(a_seen_by_c.scopes.contains(&SCOPE_CONTROL.to_owned()));
    assert_eq!(a_seen_by_c.mesh_group_ids, vec![g1.id.clone()]);
    assert_eq!(b_seen_by_c.relation, PeerRelation::MeshGroup);
    assert_eq!(b_seen_by_c.mesh_group_ids, vec![g2.id.clone()]);

    // Non-transitivity invariant: A-C in G1, B-C in G2 => A MUST NOT see or resolve B!
    let nodes_a = client_a.list_nodes().await.unwrap().nodes;
    assert!(nodes_a.iter().any(|n| n.node_id == node_c_id));
    assert!(
        !nodes_a.iter().any(|n| n.node_id == node_b_id),
        "non-transitive invariant violated: A discovered B across disjoint account groups"
    );
    let resolve_b_err = client_a.resolve_addr(&node_b_id).await.unwrap_err();
    assert!(matches!(
        resolve_b_err,
        HubClientError::Api {
            status: StatusCode::FORBIDDEN,
            ..
        }
    ));

    // @alice promotes external invited member C to admin, then kicks C from G1 -> A no longer sees C
    let updated_c = client_a
        .update_mesh_group_member(&g1.id, &node_c_id, MeshGroupRole::Admin)
        .await
        .unwrap();
    assert_eq!(updated_c.role, MeshGroupRole::Admin);

    // @alice cannot transfer ownership of her account group or kick her own logged-in device
    assert!(client_a
        .update_mesh_group_member(&g1.id, &node_c_id, MeshGroupRole::Owner)
        .await
        .is_err());
    assert!(client_a.remove_mesh_group_member(&g1.id, &node_a_id).await.is_err());

    client_a
        .remove_mesh_group_member(&g1.id, &node_c_id)
        .await
        .unwrap();
    let nodes_a_after_kick = client_a.list_nodes().await.unwrap().nodes;
    assert!(!nodes_a_after_kick.iter().any(|n| n.node_id == node_c_id));

    // External member C can self-leave @bob's account group G2
    client_c
        .remove_mesh_group_member(&g2.id, &node_c_id)
        .await
        .unwrap();
    assert!(client_c.list_mesh_groups().await.unwrap().groups.is_empty());

    // Server-managed Admin API tests
    let wrong_admin = HubClient::new(hub.http_url().clone(), kp_a.secret_key.clone()).unwrap();
    wrong_admin.set_access_key(Some("wrong-key".into()));
    let unauth_err = wrong_admin.admin_list_mesh_groups().await.unwrap_err();
    assert!(matches!(
        unauth_err,
        HubClientError::Api {
            status: StatusCode::UNAUTHORIZED,
            ..
        }
    ));

    let all_admin_groups = client_a.admin_list_mesh_groups().await.unwrap().groups;
    assert_eq!(all_admin_groups.len(), 2);

    // Admin adds C directly to G1 -> now A discovers C!
    client_a
        .admin_add_mesh_group_member(&g1.id, &node_c_id, Some(MeshGroupRole::Member))
        .await
        .unwrap();
    let nodes_a_with_c = client_a.list_nodes().await.unwrap().nodes;
    assert!(nodes_a_with_c.iter().any(|n| n.node_id == node_c_id));

    // Admin removes C from G1 & dissolves G2
    client_a
        .admin_remove_mesh_group_member(&g1.id, &node_c_id)
        .await
        .unwrap();
    client_a.admin_delete_mesh_group(&g2.id).await.unwrap();
    let all_after = client_a.admin_list_mesh_groups().await.unwrap().groups;
    assert_eq!(all_after.len(), 1);
    assert_eq!(all_after[0].id, g1.id);

    hub.shutdown().await;
}

#[tokio::test]
async fn standalone_remote_control_dual_invites_zero_discovery_and_p2p_alpn_e2e() {
    let hub = start_test_hub(None).await;
    let info = HubClient::new(hub.http_url().clone(), DeviceKeypair::generate("probe").secret_key)
        .unwrap()
        .hub_info()
        .await
        .unwrap();
    let hub_signing_key: iroh_base::EndpointId = info
        .hub_signing_key
        .expect("hub_signing_key advertised in hub_info")
        .parse()
        .unwrap();

    // Host A and Controller B are totally unrelated anonymous devices (not in any Mesh group)
    let (kp_a, client_a) = enroll_anon_device(&hub, "Host-A", None).await;
    let (kp_b, client_b) = enroll_anon_device(&hub, "Controller-B", None).await;
    let (_kp_d, client_d) = enroll_anon_device(&hub, "BruteForce-D", None).await;

    let node_a_id = client_a.node_id().to_string();

    // Spin up real MeshNode for Host A & Controller B to verify P2P ALPN isolation!
    let (ctrl_tx, ctrl_rx) = oneshot::channel::<(bool, bool, bool, bool)>();
    let ctrl_tx = Arc::new(tokio::sync::Mutex::new(Some(ctrl_tx)));
    let ctrl_tx_clone = ctrl_tx.clone();

    let tmp_a = tempfile::tempdir().unwrap();
    let tmp_b = tempfile::tempdir().unwrap();

    let ep_a = MeshNode::start(MeshNodeConfig::new(
        hub.http_url().clone(),
        kp_a.clone(),
        tmp_a.path().to_path_buf(),
    ))
    .await
    .expect("start Host-A MeshNode");
    ep_a.set_control_handler(Some(Arc::new(move |peer_auth, _send, _recv| {
        let tx_slot = ctrl_tx_clone.clone();
        Box::pin(async move {
            if let Some(tx) = tx_slot.lock().await.take() {
                let _ = tx.send((
                    peer_auth.is_control_ticket_pending,
                    peer_auth.is_zero_auth_control(),
                    peer_auth.allows_alpn(ALPN_CONTROL),
                    peer_auth.allows_alpn(ALPN_WORKBENCH),
                ));
            }
        })
    })));

    let ep_b = MeshNode::start(MeshNodeConfig::new(
        hub.http_url().clone(),
        kp_b.clone(),
        tmp_b.path().to_path_buf(),
    ))
    .await
    .expect("start Controller-B MeshNode");

    assert_eq!(ep_a.hub_signing_key(), Some(hub_signing_key));
    ep_a.sync_authorizations().await.unwrap();
    ep_b.sync_authorizations().await.unwrap();

    // Ensure Host A's endpoint addr is published to Hub
    ep_a.publish_now().await.unwrap();

    let mut ws_a = connect_bell_ws(&client_a).await;
    let mut ws_b = connect_bell_ws(&client_b).await;

    // 1. Host A creates BOTH a one-time invite and a permanent invite
    let ot_v1 = client_a
        .refresh_control_invite(ControlInviteKind::OneTime)
        .await
        .unwrap();
    let ot_code_1 = ot_v1.code.clone().expect("one-time code returned");
    assert!(ot_code_1.starts_with("RC1-"));
    assert_eq!(ot_v1.version, 1);

    let perm_v1 = client_a
        .refresh_control_invite(ControlInviteKind::Permanent)
        .await
        .unwrap();
    let perm_code_1 = perm_v1.code.clone().expect("permanent code returned");
    assert!(perm_code_1.starts_with("RCP-"));
    assert_eq!(perm_v1.version, 1);

    // Verify Host A can decrypt its sealed codes from GET /api/v1/control/invites,
    // while Controller B CANNOT decrypt Host A's sealed codes!
    let invites_snapshot = client_a.get_control_invites().await.unwrap();
    let ot_sealed = invites_snapshot
        .one_time
        .as_ref()
        .and_then(|v| v.code_sealed.as_deref())
        .expect("one-time sealed");
    let dec_a = unseal_for_node(&kp_a.secret_key, b"control_invite:one_time", ot_sealed).unwrap();
    assert_eq!(String::from_utf8(dec_a).unwrap(), ot_code_1);
    assert!(
        unseal_for_node(&kp_b.secret_key, b"control_invite:one_time", ot_sealed).is_err(),
        "controller B must NEVER be able to decrypt host A's sealed invite code"
    );

    // 2. Controller B redeems Host A's ONE-TIME code
    let redeem_ot = client_b.redeem_control_invite(&ot_code_1).await.unwrap();
    assert_eq!(redeem_ot.host_node_id, node_a_id);
    assert_eq!(redeem_ot.invite_kind, ControlInviteKind::OneTime);
    verify_control_ticket(&hub_signing_key, &redeem_ot.ticket)
        .expect("Hub Ed25519 ticket signature must verify");

    // 2a. Reusing the SAME one-time code MUST fail immediately!
    let reuse_err = client_b.redeem_control_invite(&ot_code_1).await.unwrap_err();
    assert!(
        matches!(
            reuse_err,
            HubClientError::Api {
                status: StatusCode::BAD_REQUEST | StatusCode::CONFLICT | StatusCode::NOT_FOUND,
                ..
            }
        ),
        "expected error on reusing one-time code, got: {reuse_err:?}"
    );

    // 2b. Host A receives real-time ControlInviteRotated bell AND has a brand-new auto-rotated code!
    let rotated_bell = recv_bell_event_matching(&mut ws_a, |ev| {
        matches!(
            ev,
            HubBellEvent::ControlInviteRotated {
                kind: ControlInviteKind::OneTime,
                version: 2,
                reason
            } if reason == "consumed"
        )
    })
    .await;
    assert!(matches!(
        rotated_bell,
        HubBellEvent::ControlInviteRotated { .. }
    ));

    let invites_after_ot = client_a.get_control_invites().await.unwrap();
    let ot_v2 = invites_after_ot.one_time.expect("auto-rotated one-time code");
    assert_eq!(ot_v2.version, 2);
    let dec_ot_v2 = String::from_utf8(
        unseal_for_node(
            &kp_a.secret_key,
            b"control_invite:one_time",
            ot_v2.code_sealed.as_deref().unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    assert_ne!(dec_ot_v2, ot_code_1);
    assert!(dec_ot_v2.starts_with("RC1-"));

    // 3. ZERO MESH DISCOVERY INVARIANT:
    // B must NEVER see A in list_nodes, list_grants, or resolve_node_addr!
    let b_nodes = client_b.list_nodes().await.unwrap().nodes;
    assert!(
        !b_nodes.iter().any(|n| n.node_id == node_a_id),
        "ZERO DISCOVERY VIOLATION: Host A leaked into Controller B's Mesh nodes!"
    );
    assert!(client_b.list_grants().await.unwrap().grants.is_empty());
    let resolve_err = client_b.resolve_addr(&node_a_id).await.unwrap_err();
    assert!(matches!(
        resolve_err,
        HubClientError::Api {
            status: StatusCode::FORBIDDEN,
            ..
        }
    ));

    // 4. REAL P2P TRANSPORT ISOLATION:
    // B opening ALPN_WORKBENCH to A must fail, whereas open_control_stream_direct (ALPN_CONTROL)
    // reaches A's control_handler in ticket-pending mode with ONLY ALPN_CONTROL allowed!
    let wb_err = ep_b.connect(kp_a.node_id(), ALPN_WORKBENCH).await;
    assert!(
        wb_err.is_err(),
        "Unauthorized controller B must NOT be allowed on ALPN_WORKBENCH"
    );

    let (mut send, _recv) = ep_b
        .open_control_stream_direct(&redeem_ot.host_addr)
        .await
        .expect("Controller B connects directly over ALPN_CONTROL using host_addr from redeem");
    // Send a byte so QUIC actually materializes the bi-stream on the receiver side!
    send.write_all(b"probe").await.unwrap();
    let (is_ticket_pending, is_zero_auth, allows_ctrl, allows_wb) =
        tokio::time::timeout(Duration::from_secs(5), ctrl_rx)
            .await
            .expect("host control handler triggered")
            .unwrap();
    assert!(is_ticket_pending);
    assert!(!is_zero_auth);
    assert!(allows_ctrl);
    assert!(!allows_wb);

    // 5. PERMANENT INVITE LIFECYCLE:
    // Can be redeemed repeatedly without auto-rotating!
    let redeem_p1 = client_b.redeem_control_invite(&perm_code_1).await.unwrap();
    let redeem_p2 = client_b.redeem_control_invite(&perm_code_1).await.unwrap();
    assert_eq!(redeem_p1.invite_kind, ControlInviteKind::Permanent);
    assert_eq!(redeem_p2.invite_kind, ControlInviteKind::Permanent);
    assert_ne!(redeem_p1.session_id, redeem_p2.session_id);

    let invites_after_perm = client_a.get_control_invites().await.unwrap();
    let perm_check = invites_after_perm.permanent.unwrap();
    assert_eq!(perm_check.version, 1, "permanent code must NOT auto-rotate on use");
    assert_eq!(perm_check.used_count, 2);

    // Manual refresh of permanent code invalidates old code & revokes active sessions (pushing bell to B)!
    let perm_v2 = client_a
        .refresh_control_invite(ControlInviteKind::Permanent)
        .await
        .unwrap();
    assert_eq!(perm_v2.version, 2);
    let perm_code_2 = perm_v2.code.unwrap();
    assert_ne!(perm_code_2, perm_code_1);

    let revoked_bell = recv_bell_event_matching(&mut ws_b, |ev| {
        matches!(
            ev,
            HubBellEvent::ControlSessionRevoked { reason, .. }
                if reason == "permanent_invite_refreshed"
        )
    })
    .await;
    assert!(matches!(
        revoked_bell,
        HubBellEvent::ControlSessionRevoked { .. }
    ));

    // Old permanent code fails
    assert!(client_b.redeem_control_invite(&perm_code_1).await.is_err());

    // Disable permanent invite -> new code rejected; re-enable -> works!
    client_a
        .set_control_invite_enabled(ControlInviteKind::Permanent, false)
        .await
        .unwrap();
    let disabled_err = client_b.redeem_control_invite(&perm_code_2).await.unwrap_err();
    assert!(
        matches!(
            disabled_err,
            HubClientError::Api {
                status: StatusCode::BAD_REQUEST | StatusCode::FORBIDDEN,
                ..
            }
        ),
        "expected error when permanent invite is disabled, got: {disabled_err:?}"
    );
    client_a
        .set_control_invite_enabled(ControlInviteKind::Permanent, true)
        .await
        .unwrap();
    client_b.redeem_control_invite(&perm_code_2).await.unwrap();

    // 6. Brute-force rate limiter: 10 bad attempts -> 11th returns 429 Too Many Requests
    for i in 0..10 {
        let err = client_d
            .redeem_control_invite(&format!("RC1-BAD-00{i}-XYZ"))
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            HubClientError::Api {
                status: StatusCode::NOT_FOUND,
                ..
            }
        ));
    }
    let rl_err = client_d
        .redeem_control_invite("RC1-BAD-999-XYZ")
        .await
        .unwrap_err();
    assert!(
        matches!(
            rl_err,
            HubClientError::Api {
                status: StatusCode::TOO_MANY_REQUESTS,
                ..
            }
        ),
        "expected 429 Too Many Requests after 10 failures, got: {rl_err:?}"
    );

    ep_b.shutdown().await;
    ep_a.shutdown().await;
    hub.shutdown().await;
}

#[tokio::test]
async fn fixed_invite_codes_admin_create_bootstrap_and_idempotent_join() {
    let hub = start_test_hub(Some("admin-secret-key")).await;
    let (_kp_admin, client_admin) = enroll_anon_device(&hub, "ops-console", Some("admin-secret-key")).await;
    let (kp_srv1, client_srv1) = enroll_anon_device(&hub, "prod-web-01", Some("admin-secret-key")).await;
    let (kp_srv2, client_srv2) = enroll_anon_device(&hub, "prod-db-01", Some("admin-secret-key")).await;

    // 1. Admin creates a Hub-managed group with a custom fixed invite code.
    let admin_grp = client_admin
        .admin_create_mesh_group(&AdminCreateMeshGroupRequest {
            name: "Prod Cluster".into(),
            description: "Production Linux servers".into(),
            fixed_code: Some("mg-prod-cluster-2026".into()),
        })
        .await
        .expect("admin create mesh group with fixed code");
    let fixed_code = admin_grp
        .active_invite
        .as_ref()
        .and_then(|i| i.code.clone())
        .expect("fixed invite code returned");
    assert_eq!(fixed_code, "MG-PROD-CLUSTER-2026");

    // Duplicate custom fixed code must be rejected with 409 Conflict.
    let dup_err = client_admin
        .admin_create_mesh_group(&AdminCreateMeshGroupRequest {
            name: "Duplicate".into(),
            description: String::new(),
            fixed_code: Some("MG-PROD-CLUSTER-2026".into()),
        })
        .await
        .unwrap_err();
    assert!(
        matches!(
            dup_err,
            HubClientError::Api {
                status: StatusCode::CONFLICT,
                ..
            }
        ),
        "expected 409 Conflict on duplicate fixed code, got {dup_err:?}"
    );

    // 2. Two anonymous servers boot and join using the fixed code (idempotent across restarts!).
    let j1 = client_srv1.join_mesh_group("mg-prod-cluster-2026").await.unwrap();
    assert_eq!(j1.id, admin_grp.id);
    // Restarting server 1 with the exact same fixed code must succeed idempotently!
    let j1_again = client_srv1.join_mesh_group("MG-PROD-CLUSTER-2026").await.unwrap();
    assert_eq!(j1_again.id, admin_grp.id);
    assert_eq!(j1_again.member_count, 1);

    let j2 = client_srv2.join_mesh_group("MG-PROD-CLUSTER-2026").await.unwrap();
    assert_eq!(j2.id, admin_grp.id);
    assert_eq!(j2.member_count, 2);

    // Both servers immediately discover each other as MeshGroup peers!
    let srv1_peers = client_srv1.list_nodes().await.unwrap().nodes;
    let found_srv2 = srv1_peers
        .iter()
        .find(|n| n.node_id == kp_srv2.node_id_str())
        .expect("srv1 sees srv2 via fixed-code group");
    assert_eq!(found_srv2.relation, PeerRelation::MeshGroup);

    // 3. A registered account owner can customize a fixed invite code on their account's group.
    client_admin
        .register_account("edge_owner", "pass123456")
        .await
        .unwrap();
    client_admin
        .register_device(&device_req("ops-console"))
        .await
        .unwrap();
    let account_grp = client_admin
        .list_mesh_groups()
        .await
        .unwrap()
        .groups
        .into_iter()
        .find(|g| g.is_account_default)
        .expect("registered account owns dedicated group");
    let custom_inv = client_admin
        .create_mesh_group_invite(
            &account_grp.id,
            &CreateMeshGroupInviteRequest {
                max_uses: None,
                ttl_secs: None,
                revoke_existing: true,
                custom_code: Some("MG-EDGE-FLEET-01".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(custom_inv.code.as_deref(), Some("MG-EDGE-FLEET-01"));
    let joined_edge = client_srv1.join_mesh_group("MG-EDGE-FLEET-01").await.unwrap();
    assert_eq!(joined_edge.id, account_grp.id);

    // 4. Hub bootstrap group helper is idempotent across Hub restarts.
    let now = chrono::Utc::now();
    let boot1 = hub
        .store()
        .ensure_bootstrap_mesh_group("Bootstrap Pool", "MG-BOOT-POOL-01", now)
        .await
        .unwrap();
    let boot2 = hub
        .store()
        .ensure_bootstrap_mesh_group("Bootstrap Pool", "MG-BOOT-POOL-01", now)
        .await
        .unwrap();
    assert_eq!(boot1.id, boot2.id);
    let joined_boot = client_srv2.join_mesh_group("MG-BOOT-POOL-01").await.unwrap();
    assert_eq!(joined_boot.id, boot1.id);

    // Confirm srv1 is not in Bootstrap Pool while srv2 is.
    assert!(client_srv1
        .list_mesh_groups()
        .await
        .unwrap()
        .groups
        .iter()
        .all(|g| g.id != boot1.id));
    assert!(client_srv2
        .list_mesh_groups()
        .await
        .unwrap()
        .groups
        .iter()
        .any(|g| g.id == boot1.id));
    let _ = kp_srv1;

    hub.shutdown().await;
}

#[tokio::test]
async fn multi_relay_registry_group_visibility_global_key_gate_and_bell_e2e() {
    let hub = start_test_hub(Some("relay-hub-secret")).await;
    hub.store()
        .ensure_bootstrap_mesh_group("Relay Group", "MG-RELAY-VIS-01", chrono::Utc::now())
        .await
        .unwrap();

    let (kp_relay, client_relay) = enroll_anon_device(&hub, "vps-sz-relay", Some("relay-hub-secret")).await;
    let (kp_member, client_member) = enroll_anon_device(&hub, "laptop-member", Some("relay-hub-secret")).await;
    let (kp_outsider, client_outsider) = enroll_anon_device(&hub, "stranger-node", Some("relay-hub-secret")).await;

    client_relay.join_mesh_group("MG-RELAY-VIS-01").await.unwrap();
    client_member.join_mesh_group("MG-RELAY-VIS-01").await.unwrap();

    let _ = kp_member;
    let mut ws_member = connect_bell_ws(&client_member).await;

    // 1. Register a Group-scoped relay on ports 16881/16882 -> member sees it + gets RelaysChanged bell, outsider does NOT!
    let pub_group = client_relay
        .publish_self_relay(&PublishRelayRequest {
            relay_url: "http://198.51.100.10:16881".into(),
            quic_port: Some(16882),
            quic_cert_der_b64: None,
            scope: RelayScope::Group,
            region: "cn-sz".into(),
        })
        .await
        .unwrap();
    assert_eq!(pub_group.node_id, kp_relay.node_id_str());
    assert_eq!(pub_group.scope, RelayScope::Group);
    assert_eq!(pub_group.quic_port, Some(16882));

    let bell = recv_bell_event_matching(&mut ws_member, |ev| {
        matches!(ev, HubBellEvent::RelaysChanged { reason } if reason == "relay_published")
    })
    .await;
    assert!(matches!(bell, HubBellEvent::RelaysChanged { .. }));

    let member_relays = client_member.list_relays().await.unwrap().relays;
    assert!(member_relays
        .iter()
        .any(|r| r.relay_url == "http://198.51.100.10:16881"));
    assert!(member_relays.iter().any(|r| r.node_id == "hub"));

    let outsider_relays = client_outsider.list_relays().await.unwrap().relays;
    assert!(
        !outsider_relays
            .iter()
            .any(|r| r.relay_url == "http://198.51.100.10:16881"),
        "Group-scoped relay must NOT leak to devices outside the Mesh group"
    );

    // 2. Global-scoped relay requires valid X-Astmora-Hub-Key!
    client_outsider.set_access_key(None);
    let global_denied = client_outsider
        .publish_self_relay(&PublishRelayRequest {
            relay_url: "http://198.51.100.99:16881".into(),
            quic_port: Some(16882),
            quic_cert_der_b64: None,
            scope: RelayScope::Global,
            region: "rogue".into(),
        })
        .await
        .unwrap_err();
    assert!(matches!(
        global_denied,
        HubClientError::Api {
            status: StatusCode::UNAUTHORIZED,
            ..
        }
    ));

    // With valid Hub key, Global relay publishes and becomes visible to everyone + hub_info.extra_relays!
    client_relay
        .publish_self_relay(&PublishRelayRequest {
            relay_url: "http://198.51.100.10:16881".into(),
            quic_port: Some(16882),
            quic_cert_der_b64: None,
            scope: RelayScope::Global,
            region: "cn-sz".into(),
        })
        .await
        .unwrap();

    let outsider_relays_after = client_outsider.list_relays().await.unwrap().relays;
    assert!(outsider_relays_after
        .iter()
        .any(|r| r.relay_url == "http://198.51.100.10:16881"));
    let info = client_outsider.hub_info().await.unwrap();
    assert!(info
        .extra_relays
        .iter()
        .any(|r| r.relay_url == "http://198.51.100.10:16881"));

    // 3. Global relay authorize check returns true for active enrolled device and false for unknown node_id!
    assert!(client_relay
        .check_relay_peer_active(&kp_outsider.node_id_str())
        .await
        .unwrap());
    assert!(!client_relay
        .check_relay_peer_active("0000000000000000000000000000000000000000000000000000000000000000")
        .await
        .unwrap());

    // 4. Delete relay removes it from list_relays & notifies peers via bell!
    client_relay.delete_self_relay().await.unwrap();
    let bell_rm = recv_bell_event_matching(&mut ws_member, |ev| {
        matches!(ev, HubBellEvent::RelaysChanged { reason } if reason == "relay_removed")
    })
    .await;
    assert!(matches!(bell_rm, HubBellEvent::RelaysChanged { .. }));
    assert!(!client_member
        .list_relays()
        .await
        .unwrap()
        .relays
        .iter()
        .any(|r| r.relay_url == "http://198.51.100.10:16881"));

    hub.shutdown().await;
}

#[tokio::test]
async fn virtual_mesh_ip_allocation_real_endpoints_and_group_peer_privacy_e2e() {
    use astmora_mesh::proto::{CreateGroupRequest, GroupVisibility, UpdateEndpointAddrRequest};

    let hub = start_test_hub(None).await;

    // 1. Register two devices under the same account + one anonymous device joined via invite
    //    + one unrelated chat-group-only peer.
    let (kp_a, client_a) = enroll_anon_device(&hub, "laptop-a", None).await;
    let (kp_b, client_b) = enroll_anon_device(&hub, "server-b", None).await;
    let (kp_chat, client_chat) = enroll_anon_device(&hub, "chat-stranger", None).await;

    client_a.register_account("ipam_owner", "pass123456").await.unwrap();
    let dev_a = client_a.register_device(&device_req("laptop-a")).await.unwrap();
    let mesh_ip_a = dev_a.mesh_ip.clone().expect("device A assigned mesh_ip");
    assert!(
        mesh_ip_a.starts_with("10.123.45."),
        "expected 10.123.45.x, got {mesh_ip_a}"
    );

    // Re-registering A preserves the exact same persistent mesh_ip!
    let dev_a_again = client_a.register_device(&device_req("laptop-a")).await.unwrap();
    assert_eq!(dev_a_again.mesh_ip.as_deref(), Some(mesh_ip_a.as_str()));

    // B joins A's account group via fixed invite code
    let groups_a = client_a.list_mesh_groups().await.unwrap().groups;
    let invite_code = groups_a[0]
        .active_invite
        .as_ref()
        .and_then(|i| i.code.clone())
        .expect("account group has invite code");
    client_b.join_mesh_group(&invite_code).await.unwrap();

    // Publish real LAN + public WAN endpoints for A, B, and chat-stranger
    let addrs_a: Vec<std::net::SocketAddr> = vec![
        "192.168.31.10:16880".parse().unwrap(),
        "116.30.193.50:44210".parse().unwrap(),
    ];
    let addrs_b: Vec<std::net::SocketAddr> = vec![
        "10.0.1.25:16880".parse().unwrap(),
        "47.106.71.234:16880".parse().unwrap(),
    ];
    let addrs_chat: Vec<std::net::SocketAddr> = vec![
        "192.168.99.9:16880".parse().unwrap(),
        "203.0.113.77:51000".parse().unwrap(),
    ];
    client_a
        .publish_addr(&UpdateEndpointAddrRequest {
            relay_url: "http://47.106.71.234:16881/".into(),
            direct_addrs: addrs_a.clone(),
            capabilities: None,
        })
        .await
        .unwrap();
    client_b
        .publish_addr(&UpdateEndpointAddrRequest {
            relay_url: "http://47.106.71.234:16881/".into(),
            direct_addrs: addrs_b.clone(),
            capabilities: None,
        })
        .await
        .unwrap();
    client_chat
        .publish_addr(&UpdateEndpointAddrRequest {
            relay_url: "http://144.225.124.184:16991/".into(),
            direct_addrs: addrs_chat,
            capabilities: None,
        })
        .await
        .unwrap();

    // 2. MeshGroupMemberView exposes unique mesh_ip + real direct_addrs + relay_url!
    let refreshed_groups = client_a.list_mesh_groups().await.unwrap().groups;
    let members = &refreshed_groups[0].members;
    let ma = members.iter().find(|m| m.node_id == kp_a.node_id_str()).unwrap();
    let mb = members.iter().find(|m| m.node_id == kp_b.node_id_str()).unwrap();
    assert_eq!(ma.mesh_ip.as_deref(), Some(mesh_ip_a.as_str()));
    assert_eq!(ma.direct_addrs, addrs_a);
    assert_eq!(ma.relay_url.as_deref(), Some("http://47.106.71.234:16881/"));
    let mesh_ip_b = mb.mesh_ip.clone().expect("device B assigned mesh_ip");
    assert!(mesh_ip_b.starts_with("10.123.45."));
    assert_ne!(mesh_ip_a, mesh_ip_b, "devices must have unique mesh IPs");
    assert_eq!(mb.direct_addrs, addrs_b);
    assert_eq!(mb.relay_url.as_deref(), Some("http://47.106.71.234:16881/"));

    // 3. Create an unrelated collaboration chat group containing A and chat-stranger.
    //    `list_nodes()` MUST expose IPs for SelfAccount & MeshGroup, and MUST NOT leak IPs for GroupPeer!
    let chat_grp = client_a
        .create_group(&CreateGroupRequest {
            name: "Public Chat".into(),
            description: String::new(),
            visibility: GroupVisibility::Public,
            require_approval: false,
        })
        .await
        .unwrap();
    client_chat.request_join_group(&chat_grp.id, "hi").await.unwrap();

    let nodes_a = client_a.list_nodes().await.unwrap().nodes;
    let node_self = nodes_a.iter().find(|n| n.node_id == kp_a.node_id_str()).unwrap();
    assert_eq!(node_self.relation, PeerRelation::SelfAccount);
    assert_eq!(node_self.mesh_ip.as_deref(), Some(mesh_ip_a.as_str()));
    assert_eq!(node_self.direct_addrs, addrs_a);

    let node_b = nodes_a.iter().find(|n| n.node_id == kp_b.node_id_str()).unwrap();
    assert_eq!(node_b.relation, PeerRelation::MeshGroup);
    assert_eq!(node_b.mesh_ip.as_deref(), Some(mesh_ip_b.as_str()));
    assert_eq!(node_b.direct_addrs, addrs_b);

    let node_chat = nodes_a.iter().find(|n| n.node_id == kp_chat.node_id_str()).unwrap();
    assert_eq!(node_chat.relation, PeerRelation::GroupPeer);
    assert!(node_chat.mesh_ip.is_none(), "GroupPeer must NOT leak mesh_ip");
    assert!(node_chat.direct_addrs.is_empty(), "GroupPeer must NOT leak direct_addrs");
    assert!(node_chat.relay_url.is_none(), "GroupPeer must NOT leak relay_url");

    hub.shutdown().await;
}

#[tokio::test]
async fn mesh_ip_reclaim_custom_swap_and_consecutive_compact_e2e() {
    let hub = start_test_hub(None).await;
    let (_kp1, c1) = enroll_anon_device(&hub, "HomeServer", None).await;
    c1.register_account("ip_opt_user", "pass123456").await.unwrap();
    let d1 = c1.register_device(&device_req("HomeServer")).await.unwrap();

    let (kp2, c2) = enroll_anon_device(&hub, "Workstation", None).await;
    c2.login("ip_opt_user", "pass123456").await.unwrap();
    let d2 = c2.register_device(&device_req("Workstation")).await.unwrap();

    let (kp3, c3) = enroll_anon_device(&hub, "OfficePC", None).await;
    c3.login("ip_opt_user", "pass123456").await.unwrap();
    let d3 = c3.register_device(&device_req("OfficePC")).await.unwrap();

    assert_eq!(d1.mesh_ip.as_deref(), Some("10.123.45.1"));
    assert_eq!(d2.mesh_ip.as_deref(), Some("10.123.45.2"));
    assert_eq!(d3.mesh_ip.as_deref(), Some("10.123.45.3"));

    // 1. Revoking device 2 immediately releases 10.123.45.2 back to the pool.
    c1.revoke_device(&kp2.node_id_str()).await.unwrap();
    let (kp4, c4) = enroll_anon_device(&hub, "Phone", None).await;
    c4.login("ip_opt_user", "pass123456").await.unwrap();
    let d4 = c4.register_device(&device_req("Phone")).await.unwrap();
    assert_eq!(
        d4.mesh_ip.as_deref(),
        Some("10.123.45.2"),
        "revoked slot .2 should be reclaimed immediately"
    );

    // 2. Custom IP with shorthand ("12" -> "10.123.45.12") and atomic swap.
    let set_res = c1
        .set_device_mesh_ip(&kp3.node_id_str(), "12", false)
        .await
        .unwrap();
    assert_eq!(set_res.device.mesh_ip.as_deref(), Some("10.123.45.12"));
    assert!(set_res.swapped_device.is_none());

    // Without swap, colliding on .1 must fail with conflict.
    let err = c1
        .set_device_mesh_ip(&kp4.node_id_str(), "10.123.45.1", false)
        .await
        .unwrap_err();
    assert!(format!("{err}").contains("占用") || format!("{err}").contains("409"));

    // With swap=true, kp4 (.2) and kp1 (.1) atomically swap!
    let swap_res = c1
        .set_device_mesh_ip(&kp4.node_id_str(), "1", true)
        .await
        .unwrap();
    assert_eq!(swap_res.device.mesh_ip.as_deref(), Some("10.123.45.1"));
    assert_eq!(
        swap_res
            .swapped_device
            .as_ref()
            .and_then(|d| d.mesh_ip.as_deref()),
        Some("10.123.45.2")
    );

    // 3. Compact packs (.1, .2, .12) cleanly into consecutive (.1, .2, .3)!
    let compact = c1.compact_mesh_ips().await.unwrap();
    assert_eq!(compact.updated_count, 1);
    assert_eq!(compact.changes[0].node_id, kp3.node_id_str());
    assert_eq!(compact.changes[0].old_ip.as_deref(), Some("10.123.45.12"));
    assert_eq!(compact.changes[0].new_ip, "10.123.45.3");

    let nodes = c1.list_nodes().await.unwrap().nodes;
    let mut ips: Vec<String> = nodes.into_iter().filter_map(|n| n.mesh_ip).collect();
    ips.sort();
    assert_eq!(ips, vec!["10.123.45.1", "10.123.45.2", "10.123.45.3"]);

    hub.shutdown().await;
}
