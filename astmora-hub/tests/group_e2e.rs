use std::net::SocketAddr;

use astmora_hub::{HubConfig, HubServer};
use astmora_mesh::{
    identity::DeviceKeypair,
    proto::{
        AddGroupAgentRequest, CreateGroupRequest, CreateGroupTaskRequest, DeviceCapabilitiesDto,
        GroupMemberRole, GroupMention, GroupSpeakPolicy, GroupTaskStatus, GroupVisibility,
        HubBellEvent, JoinRequestStatus, PeerRelation, PostGroupEventRequest,
        PostGroupSummaryRequest, PostGroupTypingRequest, RegisterDeviceRequest,
        ReviewGroupTaskRequest, ReviewJoinRequestBody, SubmitGroupTaskResultRequest,
        UpdateEndpointAddrRequest,
        UpdateGroupAgentRequest, EVENT_MESSAGE, HEADER_NODE_ID, HEADER_NONCE, HEADER_SIGNATURE,
        HEADER_TIMESTAMP, SCOPE_GROUP, SCOPE_WORKBENCH, SCOPE_XFER,
    },
    HubClient,
};
use futures::StreamExt;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message as WsMsg};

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

async fn register_user_device(hub: &HubServer, handle: &str, name: &str) -> HubClient {
    let kp = DeviceKeypair::generate(name);
    let client = HubClient::new(hub.http_url().clone(), kp.secret_key).unwrap();
    client.register_account(handle, "pass1234").await.unwrap();
    client
        .register_device(&RegisterDeviceRequest {
            name: name.into(),
            legacy_device_id: None,
            machine_id: None,
            os: "linux".into(),
            arch: "x86_64".into(),
            app_version: "0.1.0".into(),
            capabilities: DeviceCapabilitiesDto::default(),
        })
        .await
        .unwrap();
    client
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

#[tokio::test]
async fn groups_join_gate_bell_catchup_lease_and_discovery_e2e() {
    let hub = start_test_hub().await;
    let client_a = register_user_device(&hub, "owner-a", "Host-A").await;
    let client_b = register_user_device(&hub, "collab-b", "Node-B").await;
    let client_c = register_user_device(&hub, "outsider-c", "Outsider-C").await;

    let node_a_id = client_a.node_id().to_string();
    let node_b_id = client_b.node_id().to_string();

    // Publish endpoint addresses so co-member resolution can be verified
    client_a
        .publish_addr(&UpdateEndpointAddrRequest {
            relay_url: hub.relay_url().to_string(),
            direct_addrs: vec!["127.0.0.1:19101".parse::<SocketAddr>().unwrap()],
            capabilities: None,
        })
        .await
        .unwrap();
    client_b
        .publish_addr(&UpdateEndpointAddrRequest {
            relay_url: hub.relay_url().to_string(),
            direct_addrs: vec!["127.0.0.1:19102".parse::<SocketAddr>().unwrap()],
            capabilities: None,
        })
        .await
        .unwrap();

    // 1. A creates invite-only group
    let grp = client_a
        .create_group(&CreateGroupRequest {
            name: "Cross-Device Ops".into(),
            description: "Phase 2 test group".into(),
            visibility: GroupVisibility::InviteOnly,
            require_approval: true,
        })
        .await
        .unwrap();
    assert_eq!(grp.owner_node_id, node_a_id);
    assert_eq!(grp.visibility, GroupVisibility::InviteOnly);
    assert_eq!(grp.member_count, 1);

    // Non-member B cannot read events / tasks / invite-only metadata (403)
    let before_err = client_b
        .pull_group_events(&grp.id, 0, 50)
        .await
        .unwrap_err()
        .to_string();
    assert!(before_err.contains("403"), "expected 403, got: {before_err}");

    // 2. B submits join request; A reviews & approves
    let jr = client_b
        .request_join_group(&grp.id, "please approve Node-B")
        .await
        .unwrap();
    assert_eq!(jr.status, JoinRequestStatus::Pending);

    let pending = client_a.list_join_requests(&grp.id).await.unwrap();
    assert_eq!(pending.requests.len(), 1);

    let approved = client_a
        .review_join_request(
            &grp.id,
            &jr.id,
            &ReviewJoinRequestBody {
                approve: true,
                role: Some(GroupMemberRole::Member),
                speak_policy: Some(GroupSpeakPolicy::MentionOnly),
            },
        )
        .await
        .unwrap();
    assert_eq!(approved.status, JoinRequestStatus::Approved);

    // Outsider C still blocked (403)
    let c_err = client_c
        .pull_group_events(&grp.id, 0, 50)
        .await
        .unwrap_err()
        .to_string();
    assert!(c_err.contains("403"), "expected 403 for outsider, got: {c_err}");

    // 3. Verify co-member discovery exposes GroupPeer with ONLY [xfer, group] (NEVER workbench)
    let b_nodes = client_b.list_nodes().await.unwrap();
    let a_peer = b_nodes
        .nodes
        .iter()
        .find(|n| n.node_id == node_a_id)
        .expect("GroupPeer A visible in B's /api/v1/nodes");
    assert_eq!(a_peer.relation, PeerRelation::GroupPeer);
    assert!(a_peer.scopes.contains(&SCOPE_XFER.to_owned()));
    assert!(a_peer.scopes.contains(&SCOPE_GROUP.to_owned()));
    assert!(
        !a_peer.scopes.contains(&SCOPE_WORKBENCH.to_owned()),
        "GroupPeer MUST NOT include workbench scope: {:?}",
        a_peer.scopes
    );

    let resolved_a = client_b.resolve_addr(&node_a_id).await.unwrap();
    assert_eq!(resolved_a.node_id, node_a_id);
    assert!(client_c.resolve_addr(&node_a_id).await.is_err());

    // 4. B opens lightweight WS /api/v1/events bell channel
    let mut bell_ws_b = connect_bell_ws(&client_b).await;

    // A posts:
    //   - seq after join: normal chat
    //   - secret-bearing @B mention inside what will become (W, S]
    //   - summary checkpoint covering up to S
    //   - another chat message after S (in (S, L])
    let ev1 = client_a
        .post_group_event(
            &grp.id,
            &PostGroupEventRequest {
                kind: EVENT_MESSAGE.into(),
                task_id: None,
                body: "Warmup status check".into(),
                payload: serde_json::json!({}),
                mentions: vec![],
                artifact: None,
            },
        )
        .await
        .unwrap();

    let secret_marker = "SECRET_BELL_BODY_SHOULD_NEVER_APPEAR_ON_WS";
    let ev_mention = client_a
        .post_group_event(
            &grp.id,
            &PostGroupEventRequest {
                kind: EVENT_MESSAGE.into(),
                task_id: None,
                body: format!("@Node-B please inspect {secret_marker}"),
                payload: serde_json::json!({}),
                mentions: vec![GroupMention {
                    node_id: node_b_id.clone(),
                    agent_id: Some("coder".into()),
                }],
                artifact: None,
            },
        )
        .await
        .unwrap();

    // Verify B receives MentionBell with strictly compact metadata & ZERO body text
    let mut saw_mention_bell = false;
    for _ in 0..8 {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(3), bell_ws_b.next())
            .await
            .expect("bell ws timeout")
            .expect("bell stream open")
            .expect("bell frame");
        let WsMsg::Text(raw) = frame else { continue };
        assert!(
            !raw.contains(secret_marker) && !raw.contains("Warmup status check"),
            "bell frame leaked chat body text: {raw}"
        );
        if let Ok(HubBellEvent::MentionBell {
            group_id,
            seq,
            mentioned_node_id,
            mentioned_agent,
        }) = serde_json::from_str::<HubBellEvent>(&raw)
        {
            if seq == ev_mention.seq {
                assert_eq!(group_id, grp.id);
                assert_eq!(mentioned_node_id, node_b_id);
                assert_eq!(mentioned_agent.as_deref(), Some("coder"));
                saw_mention_bell = true;
                break;
            }
        }
    }
    assert!(saw_mention_bell, "expected MentionBell on WS /api/v1/events");

    // A writes summary checkpoint up to S = ev_mention.seq, then posts ev_after in (S, L]
    let summary = client_a
        .post_group_summary(
            &grp.id,
            &PostGroupSummaryRequest {
                from_seq: ev1.seq,
                to_seq: ev_mention.seq,
                summary_text: "Summarized early warmup and assignment to Node-B".into(),
            },
        )
        .await
        .unwrap();
    let s_seq = summary.to_seq;

    let ev_after = client_a
        .post_group_event(
            &grp.id,
            &PostGroupEventRequest {
                kind: EVENT_MESSAGE.into(),
                task_id: None,
                body: "Follow-up after checkpoint".into(),
                payload: serde_json::json!({}),
                mentions: vec![],
                artifact: None,
            },
        )
        .await
        .unwrap();

    // Pull dual-watermark (W=0, S, L]
    let catchup = client_b.pull_group_events(&grp.id, 0, 100).await.unwrap();
    assert_eq!(catchup.watermark_w, 0);
    assert_eq!(catchup.summary_seq_s, s_seq);
    assert!(catchup.latest_seq_l >= ev_after.seq);
    assert_eq!(
        catchup.summary.as_ref().map(|s| s.summary_text.as_str()),
        Some("Summarized early warmup and assignment to Node-B")
    );
    assert!(
        catchup.mention_events.iter().any(|e| e.seq == ev_mention.seq),
        "expected @B mention inside (W, S] in mention_events"
    );
    assert!(
        catchup.events.iter().any(|e| e.seq == ev_after.seq),
        "expected post-checkpoint event in events"
    );
    assert!(
        !catchup.events.iter().any(|e| e.seq == ev1.seq),
        "pre-checkpoint unmentioned event should be compressed behind S"
    );
    assert!(!catchup.rule_digest.is_empty());

    // 5. Task lease expiration -> auto-reclaim -> re-claim -> submit -> accept
    let task = client_a
        .create_group_task(
            &grp.id,
            &CreateGroupTaskRequest {
                title: "Collect device diagnostics".into(),
                description: "Run health check".into(),
                required_capability: Some("hands".into()),
                target_node_id: Some(node_b_id.clone()),
                claim_ttl_secs: Some(1),
                mentions: vec![],
            },
        )
        .await
        .unwrap();
    assert_eq!(task.status, GroupTaskStatus::Open);

    let claimed = client_b
        .claim_group_task(&grp.id, &task.id, Some(1))
        .await
        .unwrap();
    assert_eq!(claimed.status, GroupTaskStatus::Claimed);
    assert_eq!(claimed.assignee_node_id.as_deref(), Some(node_b_id.as_str()));

    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    let after_expiry = client_a.list_group_tasks(&grp.id).await.unwrap();
    let reclaimed_task = after_expiry
        .tasks
        .iter()
        .find(|t| t.id == task.id)
        .unwrap();
    assert_eq!(reclaimed_task.status, GroupTaskStatus::Open);
    assert_eq!(reclaimed_task.assignee_node_id, None);

    // Re-claim with longer lease -> submit -> review accept
    client_b
        .claim_group_task(&grp.id, &task.id, Some(60))
        .await
        .unwrap();
    let submitted = client_b
        .submit_group_task(
            &grp.id,
            &task.id,
            &SubmitGroupTaskResultRequest {
                summary: "Diagnostics collected cleanly".into(),
                output: serde_json::json!({ "ok": true }),
                artifact: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(submitted.status, GroupTaskStatus::Submitted);

    let accepted = client_a
        .review_group_task(
            &grp.id,
            &task.id,
            &ReviewGroupTaskRequest {
                accept: true,
                note: Some("verified".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(accepted.status, GroupTaskStatus::Accepted);

    let _ = bell_ws_b.close(None).await;
    hub.shutdown().await;
}

#[tokio::test]
async fn same_machine_reinstall_replaces_offline_member_without_duplicates() {
    let hub = start_test_hub().await;
    let owner = register_user_device(&hub, "owner_reinstall", "workstation").await;

    let grp = owner
        .create_group(&CreateGroupRequest {
            name: "Reinstall Dedup Group".into(),
            description: String::new(),
            visibility: GroupVisibility::InviteOnly,
            require_approval: true,
        })
        .await
        .unwrap();

    // 1. WORKSTATION-DEV registers under a password account with machine_id, joins group, gets approved
    let shared_mid = "mid_desktop_sk8hl3a_1122334455667788".to_owned();
    let kp_old = DeviceKeypair::generate("WORKSTATION-DEV");
    let client_old = HubClient::new(hub.http_url().clone(), kp_old.secret_key).unwrap();
    client_old
        .register_account("workstation_dev_acct", "pass123456")
        .await
        .unwrap();
    let dev_old = client_old
        .register_device(&RegisterDeviceRequest {
            name: "WORKSTATION-DEV".into(),
            legacy_device_id: None,
            machine_id: Some(shared_mid.clone()),
            os: "windows".into(),
            arch: "x86_64".into(),
            app_version: "1.0.0".into(),
            capabilities: DeviceCapabilitiesDto::default(),
        })
        .await
        .unwrap();
    assert_eq!(dev_old.machine_id.as_deref(), Some(shared_mid.as_str()));

    let jr_old = client_old
        .request_join_group(&grp.id, "first install")
        .await
        .unwrap();
    owner
        .review_join_request(
            &grp.id,
            &jr_old.id,
            &ReviewJoinRequestBody {
                approve: true,
                role: Some(GroupMemberRole::Member),
                speak_policy: Some(GroupSpeakPolicy::MentionOnly),
            },
        )
        .await
        .unwrap();

    let members_before = owner.list_group_members(&grp.id).await.unwrap();
    assert_eq!(members_before.members.len(), 2);

    // 1b. Security guard (HIGH-4): an anonymous / foreign-account device spoofing the same
    //     machine_id MUST NOT replace an offline member belonging to another account!
    let kp_spoof = DeviceKeypair::generate("SPOOF-WORKSTATION");
    let client_spoof = HubClient::new(hub.http_url().clone(), kp_spoof.secret_key).unwrap();
    let dev_spoof = client_spoof
        .enroll_device(&RegisterDeviceRequest {
            name: "SPOOF-WORKSTATION".into(),
            legacy_device_id: None,
            machine_id: Some(shared_mid.clone()),
            os: "windows".into(),
            arch: "x86_64".into(),
            app_version: "1.0.0".into(),
            capabilities: DeviceCapabilitiesDto::default(),
        })
        .await
        .unwrap();
    let jr_spoof = client_spoof
        .request_join_group(&grp.id, "spoof machine_id")
        .await
        .unwrap();
    owner
        .review_join_request(
            &grp.id,
            &jr_spoof.id,
            &ReviewJoinRequestBody {
                approve: true,
                role: Some(GroupMemberRole::Member),
                speak_policy: Some(GroupSpeakPolicy::MentionOnly),
            },
        )
        .await
        .unwrap();
    let members_after_spoof = owner.list_group_members(&grp.id).await.unwrap();
    assert_eq!(members_after_spoof.members.len(), 3);
    assert!(
        members_after_spoof
            .members
            .iter()
            .any(|m| m.node_id == dev_old.node_id),
        "anonymous spoofed machine_id must NEVER kick an existing offline member"
    );
    owner
        .remove_group_member(&grp.id, &dev_spoof.node_id)
        .await
        .unwrap();

    // 2. WORKSTATION-DEV is uninstalled & reinstalled (brand new keypair, SAME password account & machine_id)
    //    Old node has no active online endpoint (offline). Re-registering cleanly supersedes old node
    //    and migrates its group membership without creating duplicates!
    let kp_new = DeviceKeypair::generate("WORKSTATION-DEV");
    let client_new = HubClient::new(hub.http_url().clone(), kp_new.secret_key).unwrap();
    client_new
        .login("workstation_dev_acct", "pass123456")
        .await
        .unwrap();
    let dev_new = client_new
        .register_device(&RegisterDeviceRequest {
            name: "WORKSTATION-DEV".into(),
            legacy_device_id: None,
            machine_id: Some(shared_mid.clone()),
            os: "windows".into(),
            arch: "x86_64".into(),
            app_version: "1.0.1".into(),
            capabilities: DeviceCapabilitiesDto::default(),
        })
        .await
        .unwrap();
    assert_ne!(dev_old.node_id, dev_new.node_id);

    // Member count MUST remain 2 (owner + new WORKSTATION-DEV); old offline node was replaced!
    let members_after = owner.list_group_members(&grp.id).await.unwrap();
    assert_eq!(members_after.members.len(), 2);
    assert!(members_after
        .members
        .iter()
        .any(|m| m.node_id == dev_new.node_id));
    assert!(!members_after
        .members
        .iter()
        .any(|m| m.node_id == dev_old.node_id));

    // 3. Safety guard: if the current WORKSTATION-DEV is ONLINE, another node on the same account
    //    with the same machine_id MUST NOT kick the online device!
    client_new
        .publish_addr(&UpdateEndpointAddrRequest {
            relay_url: "http://127.0.0.1:16991".into(),
            direct_addrs: vec![],
            capabilities: None,
        })
        .await
        .unwrap();
    let kp_third = DeviceKeypair::generate("WORKSTATION-DEV-online-test");
    let client_third = HubClient::new(hub.http_url().clone(), kp_third.secret_key).unwrap();
    client_third
        .login("workstation_dev_acct", "pass123456")
        .await
        .unwrap();
    client_third
        .register_device(&RegisterDeviceRequest {
            name: "WORKSTATION-DEV-online-test".into(),
            legacy_device_id: None,
            machine_id: Some(shared_mid.clone()),
            os: "windows".into(),
            arch: "x86_64".into(),
            app_version: "1.0.2".into(),
            capabilities: DeviceCapabilitiesDto::default(),
        })
        .await
        .unwrap();
    let jr_third = client_third
        .request_join_group(&grp.id, "while online")
        .await
        .unwrap();
    owner
        .review_join_request(
            &grp.id,
            &jr_third.id,
            &ReviewJoinRequestBody {
                approve: true,
                role: Some(GroupMemberRole::Member),
                speak_policy: Some(GroupSpeakPolicy::MentionOnly),
            },
        )
        .await
        .unwrap();
    let members_online_guard = owner.list_group_members(&grp.id).await.unwrap();
    assert_eq!(members_online_guard.members.len(), 3);
    assert!(members_online_guard
        .members
        .iter()
        .any(|m| m.node_id == dev_new.node_id));

    hub.shutdown().await;
}

#[tokio::test]
async fn group_space_files_upload_list_download_delete_and_acl() {
    let hub = start_test_hub().await;
    let owner = register_user_device(&hub, "file_owner", "OwnerHost").await;
    let peer = register_user_device(&hub, "file_peer", "PeerHost").await;
    let outsider = register_user_device(&hub, "file_outsider", "OutsiderHost").await;

    let grp = owner
        .create_group(&CreateGroupRequest {
            name: "Group Space Test".into(),
            description: String::new(),
            visibility: GroupVisibility::InviteOnly,
            require_approval: true,
        })
        .await
        .unwrap();

    let jr = peer.request_join_group(&grp.id, "hi").await.unwrap();
    owner
        .review_join_request(
            &grp.id,
            &jr.id,
            &ReviewJoinRequestBody {
                approve: true,
                role: Some(GroupMemberRole::Member),
                speak_policy: Some(GroupSpeakPolicy::MentionOnly),
            },
        )
        .await
        .unwrap();

    let cipher_bytes = b"encrypted-group-file-payload-1234567890".to_vec();
    let uploaded = peer
        .upload_group_file(
            &grp.id,
            cipher_bytes.clone(),
            &astmora_mesh::proto::UploadGroupFileMeta {
                file_name: "[e2ee:v1]".into(),
                mime_type: "application/octet-stream".into(),
                meta: serde_json::json!({ "e2ee_meta": { "v": 1, "ct": "abc" } }),
                message_seq: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(uploaded.size_bytes, cipher_bytes.len() as u64);
    assert_eq!(uploaded.storage_backend, "local");

    // Member can list and download exact bytes
    let listed = owner.list_group_files(&grp.id, 50).await.unwrap();
    assert_eq!(listed.files.len(), 1);
    assert_eq!(listed.files[0].id, uploaded.id);

    let (dl_meta, dl_bytes) = owner
        .download_group_file(&grp.id, &uploaded.id)
        .await
        .unwrap();
    assert_eq!(dl_bytes, cipher_bytes);
    assert_eq!(dl_meta.unwrap().id, uploaded.id);

    // Non-member is blocked with 403
    assert!(outsider.list_group_files(&grp.id, 50).await.is_err());
    assert!(outsider
        .download_group_file(&grp.id, &uploaded.id)
        .await
        .is_err());

    // Owner (admin) can delete peer's uploaded file
    owner.delete_group_file(&grp.id, &uploaded.id).await.unwrap();
    let listed_after = owner.list_group_files(&grp.id, 50).await.unwrap();
    assert!(listed_after.files.is_empty());

    hub.shutdown().await;
}

#[tokio::test]
async fn default_group_auto_enrolls_existing_and_new_users_and_respects_opt_out() {
    let hub = start_test_hub().await;
    let owner = register_user_device(&hub, "def_owner", "OwnerHost").await;
    let existing = register_user_device(&hub, "def_existing", "ExistingUser").await;

    let grp = owner
        .create_group(&CreateGroupRequest {
            name: "产品体验群".into(),
            description: "全平台产品体验与意见反馈".into(),
            visibility: GroupVisibility::Public,
            require_approval: false,
        })
        .await
        .unwrap();
    assert!(!grp.is_default);

    // Mark as platform default group.
    let updated = hub
        .store()
        .set_group_default(&grp.id, true, chrono::Utc::now())
        .await
        .unwrap();
    assert!(updated.is_default);

    // 1. Existing user automatically has the default group in their list and can post.
    let existing_groups = existing.list_groups(None).await.unwrap().groups;
    assert!(existing_groups
        .iter()
        .any(|g| g.id == grp.id && g.is_default));
    existing
        .post_group_event(
            &grp.id,
            &PostGroupEventRequest {
                kind: EVENT_MESSAGE.into(),
                task_id: None,
                body: "体验反馈：希望增加快捷键".into(),
                payload: serde_json::json!({}),
                mentions: vec![],
                artifact: None,
            },
        )
        .await
        .unwrap();

    // 2. Newly registered user automatically gets the default group with zero invites.
    let newcomer = register_user_device(&hub, "def_newcomer", "NewcomerUser").await;
    let newcomer_groups = newcomer.list_groups(None).await.unwrap().groups;
    assert!(newcomer_groups
        .iter()
        .any(|g| g.id == grp.id && g.is_default));

    // 3. Voluntary leave records opt-out so list_groups does not forcibly re-add them.
    newcomer
        .remove_group_member(&grp.id, &newcomer.node_id().to_string())
        .await
        .unwrap();
    let after_leave = newcomer.list_groups(None).await.unwrap().groups;
    assert!(!after_leave.iter().any(|g| g.id == grp.id));

    // 4. Explicit rejoin clears opt-out.
    let jr = newcomer
        .request_join_group(&grp.id, "rejoin")
        .await
        .unwrap();
    assert_eq!(jr.status, JoinRequestStatus::Approved);
    let after_rejoin = newcomer.list_groups(None).await.unwrap().groups;
    assert!(after_rejoin.iter().any(|g| g.id == grp.id));

    hub.shutdown().await;
}

#[tokio::test]
async fn group_agent_nickname_multi_mention_and_pagination_e2e() {
    let hub = start_test_hub().await;
    let owner = register_user_device(&hub, "nick_owner", "OwnerHost").await;
    let peer = register_user_device(&hub, "nick_peer", "PeerHost").await;
    let peer_node = peer.node_id().to_string();

    let grp = owner
        .create_group(&CreateGroupRequest {
            name: "Nickname & Paging".into(),
            description: "".into(),
            visibility: GroupVisibility::Public,
            require_approval: false,
        })
        .await
        .unwrap();
    peer.request_join_group(&grp.id, "join").await.unwrap();

    // 1. Add two agents on peer host and test nickname update + bell broadcast.
    let a1 = peer
        .add_group_agent(
            &grp.id,
            &AddGroupAgentRequest {
                agent_id: "coder".into(),
                agent_name: "开发助手".into(),
                nickname: Some("小码".into()),
                role: "代码评审".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(a1.nickname.as_deref(), Some("小码"));
    assert_eq!(a1.display_name(), "小码");

    peer.add_group_agent(
        &grp.id,
        &AddGroupAgentRequest {
            agent_id: "ops".into(),
            agent_name: "运维助手".into(),
            nickname: None,
            role: "巡检".into(),
        },
    )
    .await
    .unwrap();

    let mut owner_ws = connect_bell_ws(&owner).await;
    let updated = peer
        .update_group_agent(
            &grp.id,
            &peer_node,
            "coder",
            &UpdateGroupAgentRequest {
                nickname: Some("值班架构师".into()),
                role: Some("后端架构".into()),
                agent_name: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.nickname.as_deref(), Some("值班架构师"));
    assert_eq!(updated.role, "后端架构");

    let mut saw_agent_updated = false;
    for _ in 0..6 {
        if let Ok(Some(Ok(WsMsg::Text(raw)))) =
            tokio::time::timeout(std::time::Duration::from_secs(2), owner_ws.next()).await
        {
            if let Ok(HubBellEvent::GroupActivity { kind, .. }) =
                serde_json::from_str::<HubBellEvent>(&raw)
            {
                if kind == "agent.updated" {
                    saw_agent_updated = true;
                    break;
                }
            }
        }
    }
    assert!(saw_agent_updated, "expected agent.updated bell event");

    // 2. Mention TWO agents on the SAME node in a single message — both must survive PK.
    let multi = owner
        .post_group_event(
            &grp.id,
            &PostGroupEventRequest {
                kind: EVENT_MESSAGE.into(),
                task_id: None,
                body: "@值班架构师 @运维助手 一起看下".into(),
                payload: serde_json::json!({}),
                mentions: vec![
                    GroupMention {
                        node_id: peer_node.clone(),
                        agent_id: Some("coder".into()),
                    },
                    GroupMention {
                        node_id: peer_node.clone(),
                        agent_id: Some("ops".into()),
                    },
                ],
                artifact: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(multi.mentions.len(), 2);

    // 3. Post 6 more messages and verify after_seq=0 returns latest N, and before_seq pages older.
    let mut seqs = Vec::new();
    for i in 1..=6 {
        let ev = owner
            .post_group_event(
                &grp.id,
                &PostGroupEventRequest {
                    kind: EVENT_MESSAGE.into(),
                    task_id: None,
                    body: format!("msg-{i}"),
                    payload: serde_json::json!({}),
                    mentions: vec![],
                    artifact: None,
                },
            )
            .await
            .unwrap();
        seqs.push(ev.seq);
    }

    let latest_3 = peer
        .pull_group_events_page(&grp.id, 0, None, 3)
        .await
        .unwrap();
    assert!(latest_3.has_more);
    let latest_bodies: Vec<&str> = latest_3.events.iter().map(|e| e.body.as_str()).collect();
    assert_eq!(latest_bodies, vec!["msg-4", "msg-5", "msg-6"]);

    let oldest_before = latest_3.events.first().unwrap().seq;
    let prev_3 = peer
        .pull_group_events_page(&grp.id, 0, Some(oldest_before), 3)
        .await
        .unwrap();
    let prev_bodies: Vec<&str> = prev_3.events.iter().map(|e| e.body.as_str()).collect();
    assert_eq!(prev_bodies, vec!["msg-1", "msg-2", "msg-3"]);

    hub.shutdown().await;
}

#[tokio::test]
async fn default_group_dedups_offline_same_machine_and_respects_admin_removal() {
    let hub = start_test_hub().await;
    let owner = register_user_device(&hub, "def_dedup_owner", "OwnerHost").await;

    let grp = owner
        .create_group(&CreateGroupRequest {
            name: "默认体验群".into(),
            description: "同机去重与踢人防回弹测试".into(),
            visibility: GroupVisibility::Public,
            require_approval: false,
        })
        .await
        .unwrap();
    hub.store()
        .set_group_default(&grp.id, true, chrono::Utc::now())
        .await
        .unwrap();

    let shared_mid = "mid_def_reinstall_00000001".to_owned();

    // 1. Node A registers under a real password account with machine_id -> auto-enrolled into default group (2 members).
    let kp_a = DeviceKeypair::generate("user-a");
    let client_a = HubClient::new(hub.http_url().clone(), kp_a.secret_key).unwrap();
    client_a
        .register_account("def_dedup_user", "pass123456")
        .await
        .unwrap();
    let dev_a = client_a
        .register_device(&RegisterDeviceRequest {
            name: "user-a".into(),
            legacy_device_id: None,
            machine_id: Some(shared_mid.clone()),
            os: "linux".into(),
            arch: "x86_64".into(),
            app_version: "1.0.0".into(),
            capabilities: DeviceCapabilitiesDto::default(),
        })
        .await
        .unwrap();
    let members_1 = owner.list_group_members(&grp.id).await.unwrap().members;
    assert_eq!(members_1.len(), 2);
    assert!(members_1.iter().any(|m| m.node_id == dev_a.node_id));

    // 1b. Security guard (HIGH-4): anonymous device spoofing the same machine_id MUST NOT kick offline Node A!
    let kp_spoof = DeviceKeypair::generate("anon-spoof");
    let client_spoof = HubClient::new(hub.http_url().clone(), kp_spoof.secret_key).unwrap();
    let dev_spoof = client_spoof
        .enroll_device(&RegisterDeviceRequest {
            name: "anon-spoof".into(),
            legacy_device_id: None,
            machine_id: Some(shared_mid.clone()),
            os: "linux".into(),
            arch: "x86_64".into(),
            app_version: "1.0.0".into(),
            capabilities: DeviceCapabilitiesDto::default(),
        })
        .await
        .unwrap();
    let members_spoof = owner.list_group_members(&grp.id).await.unwrap().members;
    assert_eq!(members_spoof.len(), 3);
    assert!(members_spoof.iter().any(|m| m.node_id == dev_a.node_id));
    owner
        .remove_group_member(&grp.id, &dev_spoof.node_id)
        .await
        .unwrap();

    // 2. While A is offline (no unexpired endpoint), Node B logs into the SAME account with SAME machine_id -> replaces A (still 2).
    let kp_b = DeviceKeypair::generate("user-b");
    let client_b = HubClient::new(hub.http_url().clone(), kp_b.secret_key).unwrap();
    client_b
        .login("def_dedup_user", "pass123456")
        .await
        .unwrap();
    let dev_b = client_b
        .register_device(&RegisterDeviceRequest {
            name: "user-b".into(),
            legacy_device_id: None,
            machine_id: Some(shared_mid.clone()),
            os: "linux".into(),
            arch: "x86_64".into(),
            app_version: "1.0.0".into(),
            capabilities: DeviceCapabilitiesDto::default(),
        })
        .await
        .unwrap();
    let members_2 = owner.list_group_members(&grp.id).await.unwrap().members;
    assert_eq!(members_2.len(), 2);
    assert!(members_2.iter().any(|m| m.node_id == dev_b.node_id));
    assert!(!members_2.iter().any(|m| m.node_id == dev_a.node_id));

    // 3. While B is ONLINE, Node C logs into the SAME account with SAME machine_id -> online guard keeps B (3 members).
    client_b
        .publish_addr(&UpdateEndpointAddrRequest {
            relay_url: "http://127.0.0.1:16991".into(),
            direct_addrs: vec![],
            capabilities: None,
        })
        .await
        .unwrap();
    let kp_c = DeviceKeypair::generate("user-c");
    let client_c = HubClient::new(hub.http_url().clone(), kp_c.secret_key).unwrap();
    client_c
        .login("def_dedup_user", "pass123456")
        .await
        .unwrap();
    let dev_c = client_c
        .register_device(&RegisterDeviceRequest {
            name: "user-c".into(),
            legacy_device_id: None,
            machine_id: Some(shared_mid.clone()),
            os: "linux".into(),
            arch: "x86_64".into(),
            app_version: "1.0.0".into(),
            capabilities: DeviceCapabilitiesDto::default(),
        })
        .await
        .unwrap();
    let members_3 = owner.list_group_members(&grp.id).await.unwrap().members;
    assert_eq!(members_3.len(), 3);
    assert!(members_3.iter().any(|m| m.node_id == dev_b.node_id));
    assert!(members_3.iter().any(|m| m.node_id == dev_c.node_id));

    // 4. Owner removes C -> C records opt-out and is NOT silently re-enrolled on list_groups.
    owner
        .remove_group_member(&grp.id, &dev_c.node_id)
        .await
        .unwrap();
    let c_groups = client_c.list_groups(None).await.unwrap().groups;
    assert!(!c_groups.iter().any(|g| g.id == grp.id));

    hub.shutdown().await;
}

#[tokio::test]
async fn group_typing_relays_over_bell_ws_and_catchup_snapshot() {
    let hub = start_test_hub().await;
    let owner = register_user_device(&hub, "typing-owner", "Workstation").await;
    let peer = register_user_device(&hub, "typing-peer", "HomeServer").await;
    let outsider = register_user_device(&hub, "typing-outsider", "Outsider").await;

    let peer_node_id = peer.node_id().to_string();

    let grp = owner
        .create_group(&CreateGroupRequest {
            name: "跨节点 Typing 协作群".into(),
            description: "测试 AgentTyping WS 中继与 catchup 快照".into(),
            visibility: GroupVisibility::Public,
            require_approval: false,
        })
        .await
        .unwrap();
    peer.request_join_group(&grp.id, "join").await.unwrap();

    // 1. Non-member posting typing is rejected with 403.
    let outsider_err = outsider
        .post_group_typing(
            &grp.id,
            &PostGroupTypingRequest {
                agent_id: "rogue".into(),
                agent_name: "Rogue".into(),
                seq: Some(1),
                typing: true,
                ttl_secs: Some(60),
                ..Default::default()
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        outsider_err.contains("403"),
        "expected 403 for non-member typing post, got: {outsider_err}"
    );

    let mut owner_ws = connect_bell_ws(&owner).await;
    let mut peer_ws = connect_bell_ws(&peer).await;

    // 2. Peer posts typing=true -> Owner receives AgentTyping bell, Peer does NOT echo.
    peer.post_group_typing(
        &grp.id,
        &PostGroupTypingRequest {
            agent_id: "nabe-analyst".into(),
            agent_name: "纳贝数据查询专家".into(),
            seq: Some(49),
            typing: true,
            ttl_secs: Some(60),
            search_count: Some(2),
            tool_count: Some(4),
            active_tool: Some("read_file".into()),
            started_at: Some("2026-12-08T10:00:00Z".into()),
        },
    )
    .await
    .unwrap();

    let mut saw_typing_true = false;
    for _ in 0..8 {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(3), owner_ws.next())
            .await
            .expect("owner bell ws timeout")
            .expect("owner bell stream open")
            .expect("owner bell frame");
        let WsMsg::Text(raw) = frame else { continue };
        if let Ok(HubBellEvent::AgentTyping {
            group_id,
            node_id,
            agent_id,
            agent_name,
            seq,
            typing,
            expires_at,
            search_count,
            tool_count,
            active_tool,
            started_at,
        }) = serde_json::from_str::<HubBellEvent>(&raw)
        {
            assert_eq!(group_id, grp.id);
            assert_eq!(node_id, peer_node_id);
            assert_eq!(agent_id, "nabe-analyst");
            assert_eq!(agent_name, "纳贝数据查询专家");
            assert_eq!(seq, Some(49));
            assert!(typing);
            assert!(expires_at.is_some());
            assert_eq!(search_count, Some(2));
            assert_eq!(tool_count, Some(4));
            assert_eq!(active_tool.as_deref(), Some("read_file"));
            assert_eq!(started_at.as_deref(), Some("2026-12-08T10:00:00Z"));
            saw_typing_true = true;
            break;
        }
    }
    assert!(saw_typing_true, "expected AgentTyping(true) on owner WS");

    let peer_echo = tokio::time::timeout(std::time::Duration::from_millis(200), peer_ws.next()).await;
    if let Ok(Some(Ok(WsMsg::Text(raw)))) = peer_echo {
        assert!(
            !matches!(
                serde_json::from_str::<HubBellEvent>(&raw),
                Ok(HubBellEvent::AgentTyping { .. })
            ),
            "sender node must not receive own AgentTyping echo: {raw}"
        );
    }

    // 3. Owner pulls catchup -> typing_agents includes active remote agent.
    let catchup = owner.pull_group_events(&grp.id, 0, 20).await.unwrap();
    assert_eq!(catchup.typing_agents.len(), 1);
    assert_eq!(catchup.typing_agents[0].node_id, peer_node_id);
    assert_eq!(catchup.typing_agents[0].agent_id, "nabe-analyst");
    assert_eq!(catchup.typing_agents[0].agent_name, "纳贝数据查询专家");
    assert_eq!(catchup.typing_agents[0].seq, Some(49));
    assert_eq!(catchup.typing_agents[0].search_count, Some(2));
    assert_eq!(catchup.typing_agents[0].tool_count, Some(4));
    assert_eq!(
        catchup.typing_agents[0].active_tool.as_deref(),
        Some("read_file")
    );

    // 4. Peer posts typing=false -> Owner receives AgentTyping(false) and catchup is empty.
    peer.post_group_typing(
        &grp.id,
        &PostGroupTypingRequest {
            agent_id: "nabe-analyst".into(),
            agent_name: "纳贝数据查询专家".into(),
            seq: Some(49),
            typing: false,
            ttl_secs: None,
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let mut saw_typing_false = false;
    for _ in 0..8 {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(3), owner_ws.next())
            .await
            .expect("owner bell ws timeout")
            .expect("owner bell stream open")
            .expect("owner bell frame");
        let WsMsg::Text(raw) = frame else { continue };
        if let Ok(HubBellEvent::AgentTyping {
            group_id,
            node_id,
            agent_id,
            typing,
            ..
        }) = serde_json::from_str::<HubBellEvent>(&raw)
        {
            if group_id == grp.id && node_id == peer_node_id && agent_id == "nabe-analyst" && !typing {
                saw_typing_false = true;
                break;
            }
        }
    }
    assert!(saw_typing_false, "expected AgentTyping(false) on owner WS");
    let catchup_after_false = owner.pull_group_events(&grp.id, 0, 20).await.unwrap();
    assert!(catchup_after_false.typing_agents.is_empty());

    // 5. Peer posts typing=true then posts an agent message -> Hub clears typing_agents automatically.
    peer.post_group_typing(
        &grp.id,
        &PostGroupTypingRequest {
            agent_id: "nabe-analyst".into(),
            agent_name: "纳贝数据查询专家".into(),
            seq: Some(50),
            typing: true,
            ttl_secs: Some(60),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        owner
            .pull_group_events(&grp.id, 0, 20)
            .await
            .unwrap()
            .typing_agents
            .len(),
        1
    );

    peer.post_group_event(
        &grp.id,
        &PostGroupEventRequest {
            kind: EVENT_MESSAGE.into(),
            task_id: None,
            body: "今日流水汇总如下".into(),
            payload: serde_json::json!({
                "sender_type": "agent",
                "sender_agent_id": "nabe-analyst",
                "sender_agent_name": "纳贝数据查询专家",
                "reply_to_seq": 50
            }),
            mentions: vec![],
            artifact: None,
        },
    )
    .await
    .unwrap();

    assert!(
        owner
            .pull_group_events(&grp.id, 0, 20)
            .await
            .unwrap()
            .typing_agents
            .is_empty(),
        "posting agent message should clear Hub typing state"
    );

    hub.shutdown().await;
}

#[tokio::test]
async fn account_mesh_all_group_auto_enrolls_same_account_and_blocks_cross_account() {
    let hub = start_test_hub().await;
    let hub_url = hub.http_url();

    // Device A registers account -> automatically gets built-in private account mesh-all group.
    let kp_a = DeviceKeypair::generate("WorkstationA");
    let dev_a = HubClient::new(hub_url.clone(), kp_a.secret_key).unwrap();
    dev_a.register_account("mesh_all_owner", "pass123456").await.unwrap();
    dev_a
        .register_device(&RegisterDeviceRequest {
            name: "WorkstationA".into(),
            legacy_device_id: None,
            machine_id: Some("machine-a".into()),
            os: "linux".into(),
            arch: "x86_64".into(),
            app_version: "1.0.0".into(),
            capabilities: DeviceCapabilitiesDto::default(),
        })
        .await
        .unwrap();

    let groups_a = dev_a.list_groups(None).await.unwrap().groups;
    let mesh_all_a = groups_a
        .iter()
        .find(|g| g.is_account_mesh_all)
        .expect("Device A should auto-receive its account mesh-all group");
    assert!(mesh_all_a.id.starts_with("grp_mesh_"));
    assert_eq!(mesh_all_a.visibility, GroupVisibility::InviteOnly);
    assert!(mesh_all_a.require_approval);
    assert!(!mesh_all_a.is_default);

    // Device B logs into the SAME account -> auto-enrolled into the exact same group as admin.
    let kp_b = DeviceKeypair::generate("LaptopB");
    let dev_b = HubClient::new(hub_url.clone(), kp_b.secret_key).unwrap();
    dev_b.login("mesh_all_owner", "pass123456").await.unwrap();
    dev_b
        .register_device(&RegisterDeviceRequest {
            name: "LaptopB".into(),
            legacy_device_id: None,
            machine_id: Some("machine-b".into()),
            os: "macos".into(),
            arch: "aarch64".into(),
            app_version: "1.0.0".into(),
            capabilities: DeviceCapabilitiesDto::default(),
        })
        .await
        .unwrap();

    let groups_b = dev_b.list_groups(None).await.unwrap().groups;
    let mesh_all_b = groups_b
        .iter()
        .find(|g| g.is_account_mesh_all)
        .expect("Device B should see the exact same account mesh-all group");
    assert_eq!(mesh_all_a.id, mesh_all_b.id);
    assert_eq!(
        groups_b.iter().filter(|g| g.is_account_mesh_all).count(),
        1,
        "account must have strictly one mesh-all group"
    );

    let members = dev_a.list_group_members(&mesh_all_a.id).await.unwrap().members;
    assert_eq!(members.len(), 2);
    assert!(members.iter().any(|m| m.node_id == dev_a.node_id().to_string() && m.role == GroupMemberRole::Owner));
    assert!(members.iter().any(|m| m.node_id == dev_b.node_id().to_string() && m.role == GroupMemberRole::Admin));

    // Built-in account mesh-all group cannot be dissolved, left, or publicized.
    assert!(dev_a.delete_group(&mesh_all_a.id).await.is_err());
    assert!(dev_b
        .remove_group_member(&mesh_all_a.id, &dev_b.node_id().to_string())
        .await
        .is_err());
    assert!(dev_a
        .update_group(
            &mesh_all_a.id,
            &astmora_mesh::proto::UpdateGroupRequest {
                visibility: Some(GroupVisibility::Public),
                ..Default::default()
            }
        )
        .await
        .is_err());
    // Renaming is still permitted.
    let renamed = dev_b
        .update_group(
            &mesh_all_a.id,
            &astmora_mesh::proto::UpdateGroupRequest {
                name: Some("我的组网全员群".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(renamed.name, "我的组网全员群");
    assert_eq!(renamed.visibility, GroupVisibility::InviteOnly);

    // Cross-account device C cannot discover or request to join A&B's account mesh-all group.
    let dev_c = register_user_device(&hub, "mesh_all_outsider", "OutsiderC").await;
    let public_c = dev_c.list_groups(Some("public")).await.unwrap().groups;
    assert!(!public_c.iter().any(|g| g.id == mesh_all_a.id));
    assert!(dev_c.get_group(&mesh_all_a.id).await.is_err());
    assert!(dev_c
        .request_join_group(&mesh_all_a.id, "let me in")
        .await
        .is_err());

    hub.shutdown().await;
}
