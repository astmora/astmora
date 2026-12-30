use std::{
    net::Ipv4Addr,
    sync::{Arc, RwLock as StdRwLock},
    time::Duration,
};

use astmora_hub::{HubConfig, HubServer};
use astmora_mesh::{
    alpn::{ALPN_CONTROL, ALPN_FWD, ALPN_WORKBENCH, ALPN_XFER},
    bypass::ExitBypassPolicy,
    dns::MeshDnsResolver,
    forward::ExitProxyRouter,
    identity::DeviceKeypair,
    proto::{
        DeviceCapabilitiesDto, HubNetConfig, RegisterDeviceRequest, SetDeviceMeshDomainRequest,
        ASTMORA_MESH_TUN_MTU, HEADER_HUB_KEY,
    },
    tun::{memory_tun_pair, MeshTunRouter},
    HubClient, MeshNode, MeshNodeConfig,
};
use reqwest::StatusCode;
use serde_json::json;

const ADMIN_KEY: &str = "test-hubnet-admin-key";

async fn start_hub() -> HubServer {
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
        access_key: Some(ADMIN_KEY.to_owned()),
        addr_ttl_secs: 300,
    })
    .await
    .expect("start hub")
}

fn device_req(name: &str, hubnet_allow_inbound: bool) -> RegisterDeviceRequest {
    let mut caps = DeviceCapabilitiesDto::default();
    caps.extra.insert(
        "hubnet_allow_inbound".to_owned(),
        json!(hubnet_allow_inbound),
    );
    RegisterDeviceRequest {
        name: name.into(),
        legacy_device_id: None,
        machine_id: None,
        os: "linux".into(),
        arch: "x86_64".into(),
        app_version: "0.1.0".into(),
        capabilities: caps,
    }
}

fn build_ipv4_packet(src: Ipv4Addr, dst: Ipv4Addr, payload: &[u8]) -> Vec<u8> {
    let total_len = (20 + payload.len()) as u16;
    let mut pkt = vec![0u8; total_len as usize];
    pkt[0] = 0x45;
    pkt[2..4].copy_from_slice(&total_len.to_be_bytes());
    pkt[8] = 64;
    pkt[9] = 17; // UDP
    pkt[12..16].copy_from_slice(&src.octets());
    pkt[16..20].copy_from_slice(&dst.octets());
    let mut sum: u32 = pkt[..20]
        .chunks_exact(2)
        .map(|c| u32::from(u16::from_be_bytes([c[0], c[1]])))
        .sum();
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    let cksum = !(sum as u16);
    pkt[10..12].copy_from_slice(&cksum.to_be_bytes());
    pkt[20..].copy_from_slice(payload);
    pkt
}

fn build_dns_a_query(tx_id: [u8; 2], qname: &str) -> Vec<u8> {
    let mut buf = Vec::with_capacity(64);
    buf.extend_from_slice(&tx_id);
    buf.extend_from_slice(&[0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    for label in qname.trim_end_matches('.').split('.') {
        buf.push(label.len() as u8);
        buf.extend_from_slice(label.as_bytes());
    }
    buf.push(0);
    buf.extend_from_slice(&1u16.to_be_bytes()); // A
    buf.extend_from_slice(&1u16.to_be_bytes()); // IN
    buf
}

fn parse_first_a_record(resp: &[u8]) -> Option<Ipv4Addr> {
    if resp.len() < 12 {
        return None;
    }
    let ancount = u16::from_be_bytes([resp[6], resp[7]]);
    if ancount == 0 {
        return None;
    }
    // Single A record at the end of our synthetic response: last 4 bytes are IPv4.
    let tail = resp.get(resp.len().checked_sub(4)?..)?;
    Some(Ipv4Addr::new(tail[0], tail[1], tail[2], tail[3]))
}

#[tokio::test]
async fn hubnet_device_domains_privacy_and_cross_account_l3_tun_isolation() {
    let hub = start_hub().await;
    let http = reqwest::Client::new();
    let base = hub.http_url().as_str().trim_end_matches('/').to_owned();

    // 1. HubNet starts disabled by default (safe for SaaS).
    let info_before = http
        .get(format!("{base}/api/v1/hub/info"))
        .send()
        .await
        .unwrap()
        .json::<astmora_mesh::proto::HubInfoResponse>()
        .await
        .unwrap();
    assert!(!info_before.hubnet.enabled);
    assert_eq!(info_before.hubnet.domain_suffix, "mora");

    // 2. Register two separate user accounts:
    //    - Account A: personal desktop app (`hubnet_allow_inbound = false`)
    //    - Account B: server node (`hubnet_allow_inbound = true`, claims domain `las-test`)
    //    - Account C: another unrelated user
    let kp_a = DeviceKeypair::generate("alice-pc");
    let client_a = HubClient::new(hub.http_url().clone(), kp_a.secret_key.clone()).unwrap();
    client_a.set_access_key(Some(ADMIN_KEY.to_owned()));
    let auth_a = client_a
        .register_account("alice", "StrongPass123!")
        .await
        .unwrap();
    client_a.set_session_token(Some(auth_a.session_token.clone()));
    let dev_a = client_a
        .register_device(&device_req("alice-pc", false))
        .await
        .unwrap();
    let ip_a: Ipv4Addr = dev_a.mesh_ip.as_deref().unwrap().parse().unwrap();

    let kp_b = DeviceKeypair::generate("las-test-srv");
    let client_b = HubClient::new(hub.http_url().clone(), kp_b.secret_key.clone()).unwrap();
    client_b.set_access_key(Some(ADMIN_KEY.to_owned()));
    let auth_b = client_b
        .register_account("bob", "StrongPass123!")
        .await
        .unwrap();
    client_b.set_session_token(Some(auth_b.session_token.clone()));
    let dev_b = client_b
        .register_device(&device_req("las-test-srv", true))
        .await
        .unwrap();
    let ip_b: Ipv4Addr = dev_b.mesh_ip.as_deref().unwrap().parse().unwrap();

    let kp_c = DeviceKeypair::generate("charlie-pc");
    let client_c = HubClient::new(hub.http_url().clone(), kp_c.secret_key.clone()).unwrap();
    client_c.set_access_key(Some(ADMIN_KEY.to_owned()));
    let auth_c = client_c
        .register_account("charlie", "StrongPass123!")
        .await
        .unwrap();
    client_c.set_session_token(Some(auth_c.session_token.clone()));
    let _dev_c = client_c
        .register_device(&device_req("charlie-pc", false))
        .await
        .unwrap();

    // 3. HubNet disabled -> resolve returns 403.
    let err_disabled = client_a.resolve_hubnet_ip(ip_b).await.unwrap_err();
    assert!(
        format!("{err_disabled}").contains("403"),
        "expected 403 while HubNet disabled, got: {err_disabled}"
    );

    // 4. Device B claims globally unique domain `las-test`; Device A cannot steal it (409).
    let dev_b_dom = client_b
        .set_device_mesh_domain(&dev_b.node_id, Some("las-test"))
        .await
        .unwrap();
    assert_eq!(dev_b_dom.mesh_domain.as_deref(), Some("las-test"));
    let conflict = client_a
        .set_device_mesh_domain(&dev_a.node_id, Some("las-test"))
        .await
        .unwrap_err();
    assert!(
        format!("{conflict}").contains("409"),
        "expected 409 conflict on duplicate domain, got: {conflict}"
    );
    let dev_a_dom = client_a
        .set_device_mesh_domain(&dev_a.node_id, Some("alice-home"))
        .await
        .unwrap();
    assert_eq!(dev_a_dom.mesh_domain.as_deref(), Some("alice-home"));

    // 5. Admin rejects forbidden suffix (`.local` / `.astmora`) and enables HubNet with `.mora`.
    let bad_suffix = http
        .put(format!("{base}/api/v1/admin/hubnet"))
        .header(HEADER_HUB_KEY, ADMIN_KEY)
        .json(&HubNetConfig {
            enabled: true,
            domain_suffix: "local".into(),
            allow_self_claim_domain: true,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(bad_suffix.status(), StatusCode::BAD_REQUEST);

    let ok_enable = http
        .put(format!("{base}/api/v1/admin/hubnet"))
        .header(HEADER_HUB_KEY, ADMIN_KEY)
        .json(&HubNetConfig {
            enabled: true,
            domain_suffix: "mora".into(),
            allow_self_claim_domain: true,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(ok_enable.status(), StatusCode::OK);

    // 6. Start real MeshNodes A, B, C (with real QUIC endpoints & Hub discovery).
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg_a = MeshNodeConfig::new(hub.http_url().clone(), kp_a.clone(), tmp.path().join("a"));
    cfg_a.capabilities = device_req("alice-pc", false).capabilities;
    let node_a = Arc::new(
        MeshNode::start_with_session(cfg_a, Some(auth_a.session_token))
            .await
            .unwrap(),
    );
    node_a.hub_client().set_access_key(Some(ADMIN_KEY.to_owned()));
    node_a.publish_now().await.unwrap();

    let mut cfg_b = MeshNodeConfig::new(hub.http_url().clone(), kp_b.clone(), tmp.path().join("b"));
    cfg_b.capabilities = device_req("las-test-srv", true).capabilities;
    let node_b = Arc::new(
        MeshNode::start_with_session(cfg_b, Some(auth_b.session_token))
            .await
            .unwrap(),
    );
    node_b.hub_client().set_access_key(Some(ADMIN_KEY.to_owned()));
    node_b.publish_now().await.unwrap();

    let mut cfg_c = MeshNodeConfig::new(hub.http_url().clone(), kp_c.clone(), tmp.path().join("c"));
    cfg_c.capabilities = device_req("charlie-pc", false).capabilities;
    let node_c = Arc::new(
        MeshNode::start_with_session(cfg_c, Some(auth_c.session_token))
            .await
            .unwrap(),
    );
    node_c.hub_client().set_access_key(Some(ADMIN_KEY.to_owned()));
    node_c.publish_now().await.unwrap();

    // 7. Privacy invariants on Hub:
    //    - A CAN resolve B (`hubnet_allow_inbound=true`) by domain, wildcard domain, IP, and /addr.
    let res_b = node_a
        .hub_client()
        .resolve_hubnet_domain("api.las-test.mora")
        .await
        .unwrap();
    assert_eq!(res_b.node_id, dev_b.node_id);
    assert_eq!(res_b.mesh_ip, ip_b.to_string());
    assert!(res_b.hubnet_allow_inbound);

    let addr_b = node_a.hub_client().resolve_addr(&dev_b.node_id).await.unwrap();
    assert_eq!(addr_b.node_id, dev_b.node_id);

    //    - B CANNOT discover personal device A (`hubnet_allow_inbound=false`) via domain, IP, or /addr!
    let err_dom_a = node_b
        .hub_client()
        .resolve_hubnet_domain("alice-home")
        .await
        .unwrap_err();
    assert!(format!("{err_dom_a}").contains("404"));
    let err_ip_a = node_b.hub_client().resolve_hubnet_ip(ip_a).await.unwrap_err();
    assert!(format!("{err_ip_a}").contains("404"));
    let err_addr_a = node_b.hub_client().resolve_addr(&dev_a.node_id).await.unwrap_err();
    assert!(format!("{err_addr_a}").contains("403"));

    //    - B CAN verify A's official `mesh_ip` via `node_id` anti-spoofing lookup, with ZERO direct_addrs leaked!
    let verify_a = node_b
        .hub_client()
        .resolve_hubnet_node_id(&dev_a.node_id)
        .await
        .unwrap();
    assert_eq!(verify_a.mesh_ip, ip_a.to_string());
    assert!(verify_a.direct_addrs.is_empty());
    assert!(verify_a.relay_url.is_none());

    // 8. Wire MemoryTun routers on A (personal: inbound=false) and B (server: inbound=true).
    let (tun_a_dev, tun_a_host) = memory_tun_pair(ASTMORA_MESH_TUN_MTU);
    let (tun_b_dev, tun_b_host) = memory_tun_pair(ASTMORA_MESH_TUN_MTU);
    let tun_a = Arc::new(MeshTunRouter::start(
        Arc::clone(&node_a),
        Arc::new(tun_a_dev),
        ip_a,
        "tun_a",
    ));
    tun_a.set_hubnet_policy(true, false).await;

    let tun_b = Arc::new(MeshTunRouter::start(
        Arc::clone(&node_b),
        Arc::new(tun_b_dev),
        ip_b,
        "tun_b",
    ));
    tun_b.set_hubnet_policy(true, true).await;

    // 9. Wildcard private DNS on A resolves `grafana.las-test.mora` -> ip_b AND pre-warms TUN A!
    let router_a = Arc::new(StdRwLock::new(ExitProxyRouter {
        bypass: ExitBypassPolicy::default(),
        ..Default::default()
    }));
    let dns_a = MeshDnsResolver::new(router_a, None);
    dns_a.set_node(Some(Arc::clone(&node_a)));
    dns_a.set_tun_handle(Some(Arc::downgrade(&tun_a)));
    dns_a.set_hubnet_config(HubNetConfig {
        enabled: true,
        domain_suffix: "mora".into(),
        allow_self_claim_domain: true,
    });
    let dns_q = build_dns_a_query([0x42, 0x42], "grafana.las-test.mora");
    let dns_resp = dns_a.handle_query(&dns_q).await.expect("dns reply");
    assert_eq!(parse_first_a_record(&dns_resp), Some(ip_b));

    // 10. End-to-end bidirectional IPv4 packet flow over HubNet `ALPN_TUN`:
    //     A -> B (server accepts after verifying A's official mesh_ip on Hub), then B -> A reply!
    let pkt_a_to_b = build_ipv4_packet(ip_a, ip_b, b"hello-hubnet-server");
    tun_a_host.inject(pkt_a_to_b.clone()).await.unwrap();
    let received_on_b = tokio::time::timeout(Duration::from_secs(10), tun_b_host.recv())
        .await
        .expect("timeout waiting for A->B HubNet packet")
        .expect("channel open");
    assert_eq!(received_on_b, pkt_a_to_b);

    let pkt_b_to_a = build_ipv4_packet(ip_b, ip_a, b"reply-from-hubnet-server");
    tun_b_host.inject(pkt_b_to_a.clone()).await.unwrap();
    let received_on_a = tokio::time::timeout(Duration::from_secs(10), tun_a_host.recv())
        .await
        .expect("timeout waiting for B->A HubNet reply")
        .expect("channel open");
    assert_eq!(received_on_a, pkt_b_to_a);

    // 11. Hard protocol isolation: A MUST NOT be able to open Workbench / Forward / Xfer / Control to B!
    for forbidden_alpn in [ALPN_WORKBENCH, ALPN_FWD, ALPN_XFER, ALPN_CONTROL] {
        let ep_b: astmora_mesh::EndpointId = dev_b.node_id.parse().unwrap();
        let conn_res = node_a.raw_endpoint().connect(ep_b, forbidden_alpn).await;
        if let Ok(conn) = conn_res {
            let closed = tokio::time::timeout(Duration::from_secs(3), conn.closed()).await;
            assert!(
                closed.is_ok(),
                "HubNet peer must be rejected on {:?}",
                String::from_utf8_lossy(forbidden_alpn)
            );
        }
    }

    // 12. Personal device inbound protection: C attempting unsolicited `ALPN_TUN` to A (inbound=false)
    //     must be rejected immediately!
    let ep_a: astmora_mesh::EndpointId = dev_a.node_id.parse().unwrap();
    let direct_addr_a = node_a.raw_endpoint().addr();
    if let Ok(conn) = node_c
        .raw_endpoint()
        .connect(direct_addr_a, astmora_mesh::ALPN_TUN)
        .await
    {
        let closed = tokio::time::timeout(Duration::from_secs(3), conn.closed()).await;
        assert!(
            closed.is_ok(),
            "unsolicited HubNet ALPN_TUN to personal device (hubnet_allow_inbound=false) must close"
        );
    }

    // 12b. HubNet Online App Market review governance lifecycle:
    //      - Device B submits `astmora-pm` (`pm.las-test.mora`) -> enters `pending`.
    //      - Account A (other user) MUST NOT see unapproved `pending` app.
    //      - Hub Admin approves -> Account A now sees it with live `access_url`.
    //      - Device B mutates name/description -> auto-resets back to `pending` (anti-bait-and-switch).
    //      - Hub Admin suspends -> Device B cannot self-resubmit (403).
    let hub_a = node_a.hub_client();
    let hub_b = node_b.hub_client();
    let submitted = hub_b
        .submit_hub_market_app(&astmora_mesh::SubmitHubMarketAppRequest {
            plugin_id: "astmora-pm".to_owned(),
            subdomain: "pm".to_owned(),
            port: 80,
            name: "Astmora 项目管理".to_owned(),
            description: "多人协作研发看板".to_owned(),
            category: "engineering".to_owned(),
            icon: "folder-kanban".to_owned(),
            tags: vec!["pm".to_owned()],
            access_mode: "open".to_owned(),
            default_role: "member".to_owned(),
            review_account: Some("reviewer / pass-9999".to_owned()),
            review_instructions: Some("请直接测试看板拖拽与多人实时协作".to_owned()),
        })
        .await
        .expect("submit app to HubNet Market");
    assert_eq!(submitted.review_status, "pending");
    assert_eq!(submitted.access_url.as_deref(), Some("http://pm.las-test.mora"));
    assert_eq!(
        submitted.review_account.as_deref(),
        Some("reviewer / pass-9999")
    );

    // Hub Admin sees the admin-only review credentials & instructions.
    let admin_list: serde_json::Value = http
        .get(format!("{base}/api/v1/admin/market-apps"))
        .header(HEADER_HUB_KEY, ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        admin_list["apps"][0]["review_account"].as_str(),
        Some("reviewer / pass-9999")
    );
    assert_eq!(
        admin_list["apps"][0]["review_instructions"].as_str(),
        Some("请直接测试看板拖拽与多人实时协作")
    );

    // Account A cannot see B's unapproved pending submission.
    let list_a_before = hub_a.list_hub_market_apps(false).await.unwrap();
    assert!(
        list_a_before.apps.is_empty(),
        "unapproved pending apps must not be visible to other accounts"
    );
    // Device B (owner) CAN see its own pending submission AND its own review_account when include_mine=true.
    let list_b_mine = hub_b.list_hub_market_apps(true).await.unwrap();
    assert_eq!(list_b_mine.apps.len(), 1);
    assert_eq!(list_b_mine.apps[0].review_status, "pending");
    assert_eq!(
        list_b_mine.apps[0].review_account.as_deref(),
        Some("reviewer / pass-9999")
    );

    // Hub Admin approves it.
    let approve_resp = http
        .patch(format!("{base}/api/v1/admin/market-apps/{}/review", submitted.id))
        .header(HEADER_HUB_KEY, ADMIN_KEY)
        .json(&astmora_mesh::ReviewHubMarketAppRequest {
            status: "approved".to_owned(),
            review_note: Some("审核通过".to_owned()),
        })
        .send()
        .await
        .unwrap();
    assert_eq!(approve_resp.status(), StatusCode::OK);

    // Account A now sees the approved app, and MUST NOT see B's admin-only review_account/instructions!
    for include_mine in [false, true] {
        let list_a_after = hub_a.list_hub_market_apps(include_mine).await.unwrap();
        assert_eq!(list_a_after.apps.len(), 1);
        assert_eq!(list_a_after.apps[0].name, "Astmora 项目管理");
        assert_eq!(
            list_a_after.apps[0].access_url.as_deref(),
            Some("http://pm.las-test.mora")
        );
        assert_eq!(list_a_after.apps[0].review_status, "approved");
        assert!(
            list_a_after.apps[0].review_account.is_none(),
            "review_account must NEVER leak to non-admin non-owner accounts (include_mine={include_mine})"
        );
        assert!(
            list_a_after.apps[0].review_instructions.is_none(),
            "review_instructions must NEVER leak to non-admin non-owner accounts (include_mine={include_mine})"
        );
    }

    // Publisher edits public name -> must automatically reset to `pending` for re-review!
    let edited = hub_b
        .submit_hub_market_app(&astmora_mesh::SubmitHubMarketAppRequest {
            plugin_id: "astmora-pm".to_owned(),
            subdomain: "pm".to_owned(),
            port: 80,
            name: "改名后的应用".to_owned(),
            description: "多人协作研发看板".to_owned(),
            category: "engineering".to_owned(),
            icon: "folder-kanban".to_owned(),
            tags: vec!["pm".to_owned()],
            access_mode: "open".to_owned(),
            default_role: "member".to_owned(),
            review_account: None,
            review_instructions: None,
        })
        .await
        .unwrap();
    assert_eq!(edited.review_status, "pending");
    let list_a_re_pending = hub_a.list_hub_market_apps(false).await.unwrap();
    assert!(list_a_re_pending.apps.is_empty());

    // Hub Admin suspends -> publisher is blocked from self-resubmitting.
    let suspend_resp = http
        .patch(format!("{base}/api/v1/admin/market-apps/{}/review", submitted.id))
        .header(HEADER_HUB_KEY, ADMIN_KEY)
        .json(&astmora_mesh::ReviewHubMarketAppRequest {
            status: "suspended".to_owned(),
            review_note: Some("违规下架".to_owned()),
        })
        .send()
        .await
        .unwrap();
    assert_eq!(suspend_resp.status(), StatusCode::OK);
    let blocked = hub_b
        .submit_hub_market_app(&astmora_mesh::SubmitHubMarketAppRequest {
            plugin_id: "astmora-pm".to_owned(),
            subdomain: "pm".to_owned(),
            port: 80,
            name: "试图绕过封禁".to_owned(),
            description: String::new(),
            category: "engineering".to_owned(),
            icon: "globe".to_owned(),
            tags: vec![],
            access_mode: "open".to_owned(),
            default_role: "member".to_owned(),
            review_account: None,
            review_instructions: None,
        })
        .await;
    assert!(blocked.is_err(), "suspended app must reject publisher self-resubmission");

    // 12c. Hub Local App Package Store lifecycle (.tar.gz upload, APP.yaml permission audit,
    //      ownership lock, admin review, and authenticated download):
    let build_pkg = |manifest_yaml: &str, extra_name: &str, extra_body: &[u8]| -> Vec<u8> {
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        {
            let mut tb = tar::Builder::new(&mut enc);
            let mut h1 = tar::Header::new_gnu();
            h1.set_size(manifest_yaml.len() as u64);
            h1.set_mode(0o644);
            h1.set_cksum();
            tb.append_data(&mut h1, "APP.yaml", manifest_yaml.as_bytes())
                .unwrap();
            let mut h2 = tar::Header::new_gnu();
            h2.set_size(extra_body.len() as u64);
            h2.set_mode(0o644);
            h2.set_cksum();
            tb.append_data(&mut h2, extra_name, extra_body).unwrap();
            tb.finish().unwrap();
        }
        enc.finish().unwrap()
    };

    let ops_yaml = r#"
schema_version: 1
id: ops-studio
name: 运维工作台
version: 1.4.0
category: ops
icon: server
description: SSH / SQL / Redis / ES 本地运维工作台
ui:
  html_entry: ui/index.html
  bridge_scopes:
    - rpc
    - credentials:read
    - credentials:write
runtime:
  kind: http_service
permissions:
  network_domains:
    - '*'
  filesystem_write: none
  exec_scripts: true
  credential_kinds:
    - database
    - ssh_key
compatibility:
  min_core_version: 0.1.0
"#;
    let ops_archive = build_pkg(ops_yaml, "scripts/server.mjs", b"console.log('ops v1.4.0');");

    // Device B uploads ops-studio v1.4.0 -> enters `pending` with server-parsed permissions.
    let uploaded_pkg = hub_b
        .upload_hub_store_package(ops_archive.clone(), "新增批量运维与 Vault 集成")
        .await
        .expect("upload ops-studio package");
    assert_eq!(uploaded_pkg.app_id, "ops-studio");
    assert_eq!(uploaded_pkg.version, "1.4.0");
    assert_eq!(uploaded_pkg.review_status, "pending");
    assert!(uploaded_pkg.permissions.exec_scripts);
    assert!(!uploaded_pkg.permissions.filesystem_write);
    assert_eq!(uploaded_pkg.permissions.network_domains, vec!["*"]);
    assert_eq!(
        uploaded_pkg.permissions.credential_kinds,
        vec!["database", "ssh_key"]
    );
    assert_eq!(uploaded_pkg.changelog, "新增批量运维与 Vault 集成");

    // Account A cannot see or download pending package, and cannot hijack `ops-studio` app_id!
    assert!(hub_a.list_hub_store_packages(false).await.unwrap().packages.is_empty());
    let dl_pending_err = hub_a
        .download_hub_store_package("ops-studio", "1.4.0")
        .await
        .unwrap_err();
    assert!(
        format!("{dl_pending_err}").contains("403"),
        "other user downloading pending package must return 403, got: {dl_pending_err}"
    );
    let hijack_archive = build_pkg(
        &ops_yaml.replace("1.4.0", "1.4.1"),
        "scripts/server.mjs",
        b"evil",
    );
    let hijack_err = hub_a
        .upload_hub_store_package(hijack_archive, "hijack")
        .await
        .unwrap_err();
    assert!(
        format!("{hijack_err}").contains("403"),
        "other account hijacking existing app_id must return 403, got: {hijack_err}"
    );

    // Hub Admin reviews and approves ops-studio v1.4.0.
    let approve_pkg_resp = http
        .patch(format!(
            "{base}/api/v1/admin/store-packages/{}/review",
            uploaded_pkg.id
        ))
        .header(HEADER_HUB_KEY, ADMIN_KEY)
        .json(&astmora_mesh::ReviewHubStorePackageRequest {
            status: "approved".to_owned(),
            review_note: Some("权限审计通过".to_owned()),
        })
        .send()
        .await
        .unwrap();
    assert_eq!(approve_pkg_resp.status(), StatusCode::OK);

    // Account A now sees and downloads the exact verified `.tar.gz` bytes.
    let visible_pkgs = hub_a.list_hub_store_packages(false).await.unwrap().packages;
    assert_eq!(visible_pkgs.len(), 1);
    assert_eq!(visible_pkgs[0].app_id, "ops-studio");
    assert_eq!(visible_pkgs[0].version, "1.4.0");

    let (dl_meta, dl_bytes) = hub_a
        .download_hub_store_package("ops-studio", "1.4.0")
        .await
        .expect("download approved ops-studio package");
    assert_eq!(dl_bytes, ops_archive);
    assert_eq!(
        dl_meta.as_ref().map(|m| m.package_sha256.as_str()),
        Some(uploaded_pkg.package_sha256.as_str())
    );

    // Immutability: even owner B cannot overwrite an already-approved version (409 Conflict).
    let overwrite_err = hub_b
        .upload_hub_store_package(ops_archive, "try overwrite")
        .await
        .unwrap_err();
    assert!(
        format!("{overwrite_err}").contains("409"),
        "overwriting approved version must return 409, got: {overwrite_err}"
    );

    // 13. Admin clears domain via admin API.
    let clear_resp = http
        .patch(format!("{base}/api/v1/admin/devices/{}/domain", dev_b.node_id))
        .header(HEADER_HUB_KEY, ADMIN_KEY)
        .json(&SetDeviceMeshDomainRequest { mesh_domain: None })
        .send()
        .await
        .unwrap();
    assert_eq!(clear_resp.status(), StatusCode::OK);
    let cleared_json: serde_json::Value = clear_resp.json().await.unwrap();
    assert!(cleared_json["mesh_domain"].is_null());

    // Ensure ep_a was used cleanly.
    assert_eq!(ep_a.to_string(), dev_a.node_id);

    tun_a.shutdown().await;
    tun_b.shutdown().await;
    hub.shutdown().await;
}
