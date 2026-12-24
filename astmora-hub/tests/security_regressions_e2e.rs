use std::net::SocketAddr;

use astmora_hub::{HubConfig, HubServer};
use astmora_mesh::{
    identity::DeviceKeypair,
    proto::{
        sign_http_request, CreateGroupRequest, CreatePairInviteRequest, DeviceCapabilitiesDto,
        GroupMemberRole, GroupMention, GroupSpeakPolicy, GroupVisibility, PairInviteMode,
        PostGroupEventRequest, PostGroupSummaryRequest, PostGroupTypingRequest,
        PublishRelayRequest, RegisterDeviceRequest, RelayScope, ReviewJoinRequestBody,
        UpdateEndpointAddrRequest, UpdateGroupMemberBody, UploadGroupFileMeta, EVENT_MESSAGE,
        HEADER_HUB_KEY, HEADER_NODE_ID, HEADER_NONCE, HEADER_SIGNATURE, HEADER_TIMESTAMP,
        SCOPE_XFER,
    },
    HubClient,
};
use chrono::Utc;
use serde_json::{json, Value};

async fn start_hub(access_key: Option<&str>, public_hub_url: Option<&str>) -> HubServer {
    HubServer::start(HubConfig {
        http_bind: "127.0.0.1:0".parse().unwrap(),
        relay_bind: "127.0.0.1:0".parse().unwrap(),
        relay_quic_bind: None,
        disable_relay_quic: true,
        public_hub_url: public_hub_url.map(|u| u.parse().unwrap()),
        public_relay_url: None,
        db_path: None,
        allow_register: true,
        allow_anonymous_enroll: true,
        access_key: access_key.map(str::to_owned),
        addr_ttl_secs: 300,
    })
    .await
    .expect("start hub")
}

fn dev_req(name: &str, machine_id: Option<&str>) -> RegisterDeviceRequest {
    RegisterDeviceRequest {
        name: name.into(),
        legacy_device_id: None,
        machine_id: machine_id.map(str::to_owned),
        os: "linux".into(),
        arch: "x86_64".into(),
        app_version: "0.1.0".into(),
        capabilities: DeviceCapabilitiesDto::default(),
    }
}

async fn register_password_device(
    hub: &HubServer,
    handle: &str,
    device_name: &str,
    machine_id: Option<&str>,
    access_key: Option<&str>,
) -> (DeviceKeypair, HubClient, astmora_mesh::proto::DeviceView) {
    let kp = DeviceKeypair::generate(device_name);
    let local_url = url::Url::parse(&format!("http://{}", hub.http_addr())).unwrap();
    let client = HubClient::new(local_url, kp.secret_key.clone()).unwrap();
    if let Some(k) = access_key {
        client.set_access_key(Some(k.to_owned()));
    }
    client.register_account(handle, "pass123456").await.unwrap();
    let dev = client
        .register_device(&dev_req(device_name, machine_id))
        .await
        .unwrap();
    (kp, client, dev)
}

#[tokio::test]
async fn critical_1_replay_cache_not_poisoned_by_forged_sig_and_case_canonical() {
    let hub = start_hub(None, None).await;
    let (kp, _client, _dev) = register_password_device(&hub, "replay_user", "dev-a", None, None).await;

    let base = hub.http_url().as_str().trim_end_matches('/');
    let http = reqwest::Client::new();
    let ts = Utc::now().timestamp();
    let nonce = "fixed-nonce-crit1-0001";

    // 1. Send forged signature with the victim's node_id and a specific nonce -> 401.
    let forged = http
        .get(format!("{base}/api/v1/nodes"))
        .header(HEADER_NODE_ID, kp.node_id_str())
        .header(HEADER_TIMESTAMP, ts.to_string())
        .header(HEADER_NONCE, nonce)
        .header(HEADER_SIGNATURE, "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")
        .send()
        .await
        .unwrap();
    assert_eq!(forged.status(), 401);

    // 2. Legitimate device uses the EXACT SAME nonce with a valid Ed25519 signature -> MUST succeed (200)!
    //    Proves forged signatures never poison NonceReplayCache.
    let signed = sign_http_request(&kp.secret_key, "GET", "/api/v1/nodes", ts, nonce, &[]);
    let ok_resp = http
        .get(format!("{base}/api/v1/nodes"))
        .header(HEADER_NODE_ID, &signed.node_id)
        .header(HEADER_TIMESTAMP, signed.timestamp.to_string())
        .header(HEADER_NONCE, &signed.nonce)
        .header(HEADER_SIGNATURE, &signed.signature)
        .send()
        .await
        .unwrap();
    assert_eq!(
        ok_resp.status(),
        200,
        "legitimate request must not be blocked by earlier forged signature with same nonce"
    );

    // 3. Replaying the exact same request with an UPPERCASED node_id MUST be rejected (401)!
    let upper_node_id = signed.node_id.to_ascii_uppercase();
    assert_ne!(upper_node_id, signed.node_id);
    let replay_upper = http
        .get(format!("{base}/api/v1/nodes"))
        .header(HEADER_NODE_ID, &upper_node_id)
        .header(HEADER_TIMESTAMP, signed.timestamp.to_string())
        .header(HEADER_NONCE, &signed.nonce)
        .header(HEADER_SIGNATURE, &signed.signature)
        .send()
        .await
        .unwrap();
    assert_eq!(
        replay_upper.status(),
        401,
        "case-permuted node_id replay must be blocked by canonical replay cache key"
    );

    hub.shutdown().await;
}

#[tokio::test]
async fn critical_2_same_owner_invite_cannot_hijack_password_account_device() {
    let hub = start_hub(None, None).await;
    let (_kp_att, attacker, _dev_att) =
        register_password_device(&hub, "attacker_acct", "AttackerPC", None, None).await;
    let (_kp_vic, victim, dev_vic) =
        register_password_device(&hub, "victim_acct", "VictimPC", None, None).await;

    let inv = attacker
        .create_pair_invite(&CreatePairInviteRequest {
            scopes: vec![],
            ttl_secs: Some(300),
            mode: PairInviteMode::SameOwner,
        })
        .await
        .unwrap();

    // Password-bound device redeeming a foreign SameOwner invite MUST fail with 403!
    let err = victim
        .redeem_pair_invite(&inv.code)
        .await
        .expect_err("password-bound device must not be migrated via SameOwner invite")
        .to_string();
    assert!(err.contains("403"), "expected 403 Forbidden, got: {err}");

    // Attacker must NOT gain visibility over victim's device.
    let attacker_nodes = attacker.list_nodes().await.unwrap().nodes;
    assert!(!attacker_nodes.iter().any(|n| n.node_id == dev_vic.node_id));

    hub.shutdown().await;
}

#[tokio::test]
async fn critical_3_group_role_and_speak_policy_escalation_blocked() {
    let hub = start_hub(None, None).await;
    let (_kp_own, owner, dev_owner) =
        register_password_device(&hub, "grp_own", "Owner", None, None).await;
    let (_kp_a1, admin1, dev_a1) =
        register_password_device(&hub, "grp_adm1", "Admin1", None, None).await;
    let (_kp_a2, admin2, dev_a2) =
        register_password_device(&hub, "grp_adm2", "Admin2", None, None).await;
    let (_kp_ro, member_ro, dev_ro) =
        register_password_device(&hub, "grp_ro", "MemberRO", None, None).await;
    let (_kp_m, member_m, dev_m) =
        register_password_device(&hub, "grp_m", "MemberM", None, None).await;

    let grp = owner
        .create_group(&CreateGroupRequest {
            name: "RBAC Group".into(),
            description: String::new(),
            visibility: GroupVisibility::InviteOnly,
            require_approval: true,
        })
        .await
        .unwrap();

    for (client, role, policy) in [
        (&admin1, GroupMemberRole::Admin, GroupSpeakPolicy::Free),
        (&admin2, GroupMemberRole::Admin, GroupSpeakPolicy::Free),
        (&member_ro, GroupMemberRole::Member, GroupSpeakPolicy::ReadOnly),
        (&member_m, GroupMemberRole::Member, GroupSpeakPolicy::MentionOnly),
    ] {
        let jr = client.request_join_group(&grp.id, "join").await.unwrap();
        owner
            .review_join_request(
                &grp.id,
                &jr.id,
                &ReviewJoinRequestBody {
                    approve: true,
                    role: Some(role),
                    speak_policy: Some(policy),
                },
            )
            .await
            .unwrap();
    }

    // 1. Admin CANNOT promote self or anyone to Owner.
    let e = admin1
        .update_group_member(
            &grp.id,
            &dev_a1.node_id,
            &UpdateGroupMemberBody {
                role: Some(GroupMemberRole::Owner),
                speak_policy: None,
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("403"), "admin self-promote to Owner must fail 403: {e}");

    // 2. Admin CANNOT change another member's role.
    let e = admin1
        .update_group_member(
            &grp.id,
            &dev_m.node_id,
            &UpdateGroupMemberBody {
                role: Some(GroupMemberRole::Admin),
                speak_policy: None,
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("403"), "admin changing roles must fail 403: {e}");

    // 3. Admin CANNOT mute Owner or another Admin.
    let e = admin1
        .update_group_member(
            &grp.id,
            &dev_owner.node_id,
            &UpdateGroupMemberBody {
                role: None,
                speak_policy: Some(GroupSpeakPolicy::ReadOnly),
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("403"), "admin muting owner must fail 403: {e}");

    let e = admin1
        .update_group_member(
            &grp.id,
            &dev_a2.node_id,
            &UpdateGroupMemberBody {
                role: None,
                speak_policy: Some(GroupSpeakPolicy::ReadOnly),
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("403"), "admin muting peer admin must fail 403: {e}");

    // 4. Admin CANNOT kick another Admin.
    let e = admin1
        .remove_group_member(&grp.id, &dev_a2.node_id)
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("403"), "admin kicking peer admin must fail 403: {e}");

    // 5. ReadOnly member CANNOT self-upgrade speak_policy, post typing, or upload files.
    let e = member_ro
        .update_group_member(
            &grp.id,
            &dev_ro.node_id,
            &UpdateGroupMemberBody {
                role: None,
                speak_policy: Some(GroupSpeakPolicy::Free),
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("403"), "ReadOnly self-upgrade must fail 403: {e}");

    let e = member_ro
        .post_group_typing(
            &grp.id,
            &PostGroupTypingRequest {
                agent_id: "bot".into(),
                agent_name: "Bot".into(),
                seq: Some(1),
                typing: true,
                ttl_secs: Some(30),
                ..Default::default()
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("403"), "ReadOnly typing must fail 403: {e}");

    let e = member_ro
        .upload_group_file(
            &grp.id,
            b"blocked payload".to_vec(),
            &UploadGroupFileMeta {
                file_name: "blocked.txt".into(),
                mime_type: "text/plain".into(),
                meta: json!({}),
                message_seq: None,
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("403"), "ReadOnly file upload must fail 403: {e}");

    // 6. MentionOnly member CANNOT self-upgrade to Free, but CAN self-downgrade to ReadOnly.
    let e = member_m
        .update_group_member(
            &grp.id,
            &dev_m.node_id,
            &UpdateGroupMemberBody {
                role: None,
                speak_policy: Some(GroupSpeakPolicy::Free),
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("403"), "MentionOnly self-upgrade to Free must fail 403: {e}");

    let downgraded = member_m
        .update_group_member(
            &grp.id,
            &dev_m.node_id,
            &UpdateGroupMemberBody {
                role: None,
                speak_policy: Some(GroupSpeakPolicy::ReadOnly),
            },
        )
        .await
        .expect("self-downgrade MentionOnly -> ReadOnly should succeed");
    assert_eq!(downgraded.speak_policy, GroupSpeakPolicy::ReadOnly);

    hub.shutdown().await;
}

#[tokio::test]
async fn critical_4_superseding_offline_same_machine_device_frees_mesh_ip() {
    let hub = start_hub(None, None).await;
    let shared_mid = "mid-crit4-reinstall-ip-001";

    // 1. Device 1 gets 10.123.45.1
    let (_kp1, _c1, d1) =
        register_password_device(&hub, "ip_reinstall_user", "Host-1", Some(shared_mid), None).await;
    assert_eq!(d1.mesh_ip.as_deref(), Some("10.123.45.1"));

    // 2. Device 2 logs into same account with same machine_id while Device 1 is offline ->
    //    supersedes Device 1 (revoked_at set AND mesh_ip cleared to NULL).
    let kp2 = DeviceKeypair::generate("Host-1-reinstalled");
    let c2 = HubClient::new(hub.http_url().clone(), kp2.secret_key).unwrap();
    c2.login("ip_reinstall_user", "pass123456").await.unwrap();
    let d2 = c2
        .register_device(&dev_req("Host-1-reinstalled", Some(shared_mid)))
        .await
        .unwrap();
    assert_eq!(d2.mesh_ip.as_deref(), Some("10.123.45.2"));

    // 3. Device 3 registers (different machine_id) -> MUST succeed with zero UNIQUE collisions
    //    and immediately reclaim 10.123.45.1!
    let kp3 = DeviceKeypair::generate("Host-3");
    let c3 = HubClient::new(hub.http_url().clone(), kp3.secret_key).unwrap();
    c3.login("ip_reinstall_user", "pass123456").await.unwrap();
    let d3 = c3
        .register_device(&dev_req("Host-3", Some("mid-crit4-other")))
        .await
        .unwrap();
    assert_eq!(
        d3.mesh_ip.as_deref(),
        Some("10.123.45.1"),
        "superseded device's mesh_ip must be freed cleanly for reuse"
    );

    hub.shutdown().await;
}

#[tokio::test]
async fn high_1_disabled_account_blocks_auth_and_relay_and_admin_delete_handles_owned_group() {
    let admin_key = "high1-admin-secret";
    let hub = start_hub(Some(admin_key), None).await;
    let base = hub.http_url().as_str().trim_end_matches('/');
    let http = reqwest::Client::new();

    let (_kp1, client1, dev1) =
        register_password_device(&hub, "high1_user", "OwnedGroupHost", None, Some(admin_key)).await;
    let (_kp2, peer, _dev2) =
        register_password_device(&hub, "high1_peer", "PeerHost", None, Some(admin_key)).await;

    // Create a chat group owned by dev1 AND a PeerGrant with peer.
    let _grp = client1
        .create_group(&CreateGroupRequest {
            name: "Owned Group".into(),
            description: String::new(),
            visibility: GroupVisibility::InviteOnly,
            require_approval: true,
        })
        .await
        .unwrap();
    let invite = client1
        .create_pair_invite(&CreatePairInviteRequest {
            scopes: vec![SCOPE_XFER.into()],
            ttl_secs: Some(300),
            mode: PairInviteMode::PeerGrant,
        })
        .await
        .unwrap();
    peer.redeem_pair_invite(&invite.code).await.unwrap();
    assert_eq!(peer.list_grants().await.unwrap().grants.len(), 1);

    // 1. Disable account -> signed device HTTP auth AND relay active check MUST reject!
    let dis = http
        .post(format!(
            "{base}/api/v1/admin/accounts/{}/disable",
            dev1.account_id
        ))
        .header(HEADER_HUB_KEY, admin_key)
        .json(&json!({ "disabled": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(dis.status(), 200);

    let auth_err = client1.list_nodes().await.unwrap_err().to_string();
    assert!(
        auth_err.contains("403"),
        "disabled account must fail signed HTTP auth with 403: {auth_err}"
    );
    assert!(
        !hub.store().is_device_active(&dev1.node_id).await.unwrap(),
        "disabled account device must not be active for relay ACL"
    );

    // 2. Re-enable -> works again.
    let en = http
        .post(format!(
            "{base}/api/v1/admin/accounts/{}/disable",
            dev1.account_id
        ))
        .header(HEADER_HUB_KEY, admin_key)
        .json(&json!({ "disabled": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(en.status(), 200);
    assert!(client1.list_nodes().await.is_ok());
    assert!(hub.store().is_device_active(&dev1.node_id).await.unwrap());

    // 3. Admin revoke -> revokes peer_grants too!
    let rev = http
        .post(format!("{base}/api/v1/admin/devices/{}/revoke", dev1.node_id))
        .header(HEADER_HUB_KEY, admin_key)
        .send()
        .await
        .unwrap();
    assert_eq!(rev.status(), 200);
    assert!(
        peer.list_grants().await.unwrap().grants.is_empty(),
        "admin_revoke_device must also revoke active peer_grants"
    );

    // 4. Admin delete device owning a chat group -> MUST succeed (200, no FK 500!).
    let del = http
        .delete(format!("{base}/api/v1/admin/devices/{}", dev1.node_id))
        .header(HEADER_HUB_KEY, admin_key)
        .send()
        .await
        .unwrap();
    assert_eq!(
        del.status(),
        200,
        "admin_delete_device must clean up owned chat groups instead of failing FK"
    );

    hub.shutdown().await;
}

#[tokio::test]
async fn high_3_group_peer_resolve_strips_direct_addrs_and_mesh_ip_hides_foreign_name() {
    let hub = start_hub(None, None).await;
    let secret_device_name = "TOP-SECRET-FINANCE-LAPTOP";
    let (_kp_a, alice, dev_a) =
        register_password_device(&hub, "priv_alice", secret_device_name, None, None).await;
    let (_kp_b, bob, dev_b) =
        register_password_device(&hub, "priv_bob", "BobPC", None, None).await;

    alice
        .publish_addr(&UpdateEndpointAddrRequest {
            relay_url: hub.relay_url().to_string(),
            direct_addrs: vec!["203.0.113.10:19001".parse::<SocketAddr>().unwrap()],
            capabilities: None,
        })
        .await
        .unwrap();

    // Put Bob in Alice's chat group ONLY (GroupPeer relation, not MeshGroup/SameAccount/PeerGrant).
    let grp = alice
        .create_group(&CreateGroupRequest {
            name: "Public Collab".into(),
            description: String::new(),
            visibility: GroupVisibility::Public,
            require_approval: false,
        })
        .await
        .unwrap();
    bob.request_join_group(&grp.id, "hi").await.unwrap();

    // 1. resolve_addr for GroupPeer-only caller MUST strip direct_addrs!
    let resolved = bob.resolve_addr(&dev_a.node_id).await.unwrap();
    assert!(
        resolved.direct_addrs.is_empty(),
        "GroupPeer resolve_addr must not expose direct_addrs: {:?}",
        resolved.direct_addrs
    );
    assert!(!resolved.relay_url.is_empty());

    // 2. set_device_mesh_ip colliding with foreign account MUST NOT leak foreign device name!
    let alice_ip = dev_a.mesh_ip.as_deref().expect("alice mesh ip");
    let err = bob
        .set_device_mesh_ip(&dev_b.node_id, alice_ip, false)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("409"), "expected 409 Conflict, got: {err}");
    assert!(
        !err.contains(secret_device_name),
        "mesh_ip conflict error leaked foreign account device name: {err}"
    );

    hub.shutdown().await;
}

#[tokio::test]
async fn high_5_publish_self_relay_blocks_ssrf_and_low_priv_member() {
    // Configure non-loopback public_hub_url so loopback relay URLs are treated as SSRF!
    let hub = start_hub(None, Some("https://hub.example.com")).await;
    let (_kp_a, alice, _dev_a) =
        register_password_device(&hub, "relay_owner", "OwnerVPS", None, None).await;
    let (_kp_b, bob, _dev_b) =
        register_password_device(&hub, "relay_member", "MemberPC", None, None).await;

    // Bob joins Alice's personal account MeshGroup as a regular Member.
    let alice_group = alice.list_mesh_groups().await.unwrap().groups.pop().unwrap();
    let invite_code = alice_group
        .active_invite
        .as_ref()
        .and_then(|i| i.code.clone())
        .expect("alice invite code");
    bob.join_mesh_group(&invite_code).await.unwrap();

    // Remove Bob from his own default group? Bob is Owner of his own personal default group;
    // test with an anonymous member who has NO owned group of their own!
    let kp_anon = DeviceKeypair::generate("anon-member");
    let local_url = url::Url::parse(&format!("http://{}", hub.http_addr())).unwrap();
    let anon = HubClient::new(local_url, kp_anon.secret_key).unwrap();
    anon.enroll_device(&dev_req("anon-member", None))
        .await
        .unwrap();
    anon.join_mesh_group(&invite_code).await.unwrap();

    // 1. Regular Member of someone else's owned MeshGroup CANNOT publish a Group relay (403).
    let member_err = anon
        .publish_self_relay(&PublishRelayRequest {
            relay_url: "http://198.51.100.20:16881".into(),
            quic_port: Some(16882),
            quic_cert_der_b64: None,
            scope: RelayScope::Group,
            region: "rogue".into(),
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(
        member_err.contains("403"),
        "non-manager member must not publish group relay: {member_err}"
    );

    // 2. Owner trying SSRF URLs (cloud metadata, loopback on non-loopback Hub, userinfo) -> 400.
    for bad_url in [
        "http://169.254.169.254/latest/meta-data",
        "http://127.0.0.1:16881",
        "http://localhost:16881",
        "http://user:pass@198.51.100.20:16881",
        "http://metadata.google.internal/computeMetadata/v1/",
    ] {
        let err = alice
            .publish_self_relay(&PublishRelayRequest {
                relay_url: bad_url.into(),
                quic_port: None,
                quic_cert_der_b64: None,
                scope: RelayScope::Group,
                region: "ssrf".into(),
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("400"),
            "SSRF relay URL '{bad_url}' must be rejected with 400, got: {err}"
        );
    }

    // 3. Valid public relay URL from Owner succeeds!
    let ok = alice
        .publish_self_relay(&PublishRelayRequest {
            relay_url: "http://198.51.100.20:16881".into(),
            quic_port: Some(16882),
            quic_cert_der_b64: None,
            scope: RelayScope::Group,
            region: "cn-sz".into(),
        })
        .await
        .expect("valid owner group relay should succeed");
    assert_eq!(ok.relay_url, "http://198.51.100.20:16881");

    hub.shutdown().await;
}

#[tokio::test]
async fn high_8_medium_1_medium_6_password_cap_event_allowlist_and_admin_invites() {
    let admin_key = "med6-admin-secret";
    let hub = start_hub(Some(admin_key), None).await;
    let base = hub.http_url().as_str().trim_end_matches('/');
    let http = reqwest::Client::new();

    // 1. Password > 256 bytes rejected cleanly (400).
    let kp_long = DeviceKeypair::generate("long-pw");
    let c_long = HubClient::new(hub.http_url().clone(), kp_long.secret_key).unwrap();
    c_long.set_access_key(Some(admin_key.to_owned()));
    let long_pw = "a".repeat(300);
    let pw_err = c_long
        .register_account("long_pw_user", &long_pw)
        .await
        .unwrap_err()
        .to_string();
    assert!(pw_err.contains("400"), "300-byte password must fail 400: {pw_err}");

    // 2. Non-admin member cannot write group summary; forged event kinds rejected; non-member mentions stripped.
    let (_kp_o, owner, _dev_o) =
        register_password_device(&hub, "m1_owner", "Owner", None, Some(admin_key)).await;
    let (_kp_m, member, _dev_m) =
        register_password_device(&hub, "m1_member", "Member", None, Some(admin_key)).await;
    let (_kp_out, _outsider, dev_out) =
        register_password_device(&hub, "m1_outsider", "Outsider", None, Some(admin_key)).await;

    let grp = owner
        .create_group(&CreateGroupRequest {
            name: "Integrity Group".into(),
            description: String::new(),
            visibility: GroupVisibility::Public,
            require_approval: false,
        })
        .await
        .unwrap();
    member.request_join_group(&grp.id, "hi").await.unwrap();

    let ev = owner
        .post_group_event(
            &grp.id,
            &PostGroupEventRequest {
                kind: EVENT_MESSAGE.into(),
                task_id: None,
                body: "hello".into(),
                payload: json!({}),
                mentions: vec![],
                artifact: None,
            },
        )
        .await
        .unwrap();

    // Non-admin member writing summary -> 403.
    let sum_err = member
        .post_group_summary(
            &grp.id,
            &PostGroupSummaryRequest {
                from_seq: ev.seq,
                to_seq: ev.seq,
                summary_text: "poisoned summary".into(),
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(sum_err.contains("403"), "non-admin summary must fail 403: {sum_err}");

    // Forged system/membership event kinds -> 400.
    for forged_kind in ["member.removed", "member.joined", "summary.checkpoint"] {
        let err = member
            .post_group_event(
                &grp.id,
                &PostGroupEventRequest {
                    kind: forged_kind.into(),
                    task_id: None,
                    body: "forged".into(),
                    payload: json!({}),
                    mentions: vec![],
                    artifact: None,
                },
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("400"),
            "forged event kind '{forged_kind}' must fail 400: {err}"
        );
    }

    // Mentioning a non-member outsider is silently stripped.
    let posted = member
        .post_group_event(
            &grp.id,
            &PostGroupEventRequest {
                kind: EVENT_MESSAGE.into(),
                task_id: None,
                body: "ping outsider".into(),
                payload: json!({}),
                mentions: vec![GroupMention {
                    node_id: dev_out.node_id.clone(),
                    agent_id: None,
                }],
                artifact: None,
            },
        )
        .await
        .unwrap();
    assert!(
        posted.mentions.is_empty(),
        "mentions targeting non-members must be stripped"
    );

    // 3. MEDIUM-6 + HIGH-2: Admin mesh-groups list accepts Bearer token AND returns active_invite with plaintext code!
    let resp = http
        .get(format!("{base}/api/v1/admin/mesh-groups"))
        .header("Authorization", format!("Bearer {admin_key}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    let groups = body["groups"].as_array().expect("groups array");
    assert!(!groups.is_empty());
    let has_plaintext_code = groups.iter().any(|g| {
        g["active_invite"]["code"]
            .as_str()
            .is_some_and(|c| c.starts_with("MG-"))
    });
    assert!(
        has_plaintext_code,
        "GET /api/v1/admin/mesh-groups must include active_invite plaintext code: {body}"
    );

    hub.shutdown().await;
}
