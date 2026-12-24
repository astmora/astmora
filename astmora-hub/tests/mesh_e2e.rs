use std::{net::SocketAddr, path::PathBuf};

use astmora_hub::{HubConfig, HubServer};
use astmora_mesh::{
    identity::DeviceKeypair,
    proto::{
        CreatePairInviteRequest, DeviceCapabilitiesDto, MeshPairUri, RegisterDeviceRequest,
        SCOPE_XFER,
    },
    tcp_upstream_handler, HubClient, MeshNode, MeshNodeConfig, PathKind, ALPN_WORKBENCH,
};
use axum::{
    extract::ws::{Message as WsMsg, WebSocket, WebSocketUpgrade},
    response::IntoResponse,
    routing::get,
    Json, Router,
};
use futures::{SinkExt, StreamExt};
use serde_json::json;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as ClientWsMsg;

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
        app_version: "0.1.0-e2e".into(),
        capabilities: DeviceCapabilitiesDto::default(),
    }
}

async fn register_and_start_node(
    hub: &HubServer,
    session_token: &str,
    name: &str,
    force_relay_only: bool,
    xfer_dest_dir: PathBuf,
    max_xfer_bytes: u64,
) -> MeshNode {
    let kp = DeviceKeypair::generate(name);
    let pre = HubClient::new(hub.http_url().clone(), kp.secret_key.clone()).unwrap();
    pre.set_session_token(Some(session_token.to_owned()));
    pre.register_device(&reg_req(name)).await.unwrap();

    let mut cfg = MeshNodeConfig::new(hub.http_url().clone(), kp, xfer_dest_dir);
    cfg.force_relay_only = force_relay_only;
    cfg.max_xfer_bytes = max_xfer_bytes;
    MeshNode::start_with_session(cfg, Some(session_token.to_owned()))
        .await
        .expect("start mesh node")
}

async fn spawn_workbench_test_upstream() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    async fn hello() -> Json<serde_json::Value> {
        Json(json!({ "ok": true, "via": "astmora-mesh" }))
    }

    async fn ws_echo(ws: WebSocketUpgrade) -> impl IntoResponse {
        ws.on_upgrade(|mut socket: WebSocket| async move {
            while let Some(Ok(msg)) = socket.recv().await {
                match msg {
                    WsMsg::Text(txt) => {
                        let reply = format!("echo:{txt}");
                        if socket.send(WsMsg::Text(reply.into())).await.is_err() {
                            break;
                        }
                    }
                    WsMsg::Close(_) => break,
                    _ => {}
                }
            }
        })
    }

    let app = Router::new()
        .route("/hello", get(hello))
        .route("/ws", get(ws_echo));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, task)
}

#[tokio::test]
async fn same_account_direct_and_ping() {
    let hub = start_test_hub().await;
    let tmp = tempfile::tempdir().unwrap();

    let auth_client =
        HubClient::new(hub.http_url().clone(), DeviceKeypair::generate("seed").secret_key).unwrap();
    let acc = auth_client
        .register_account("alice", "pass1234")
        .await
        .unwrap();

    let node_a = register_and_start_node(
        &hub,
        &acc.session_token,
        "node-a",
        false,
        tmp.path().join("a"),
        4 * 1024 * 1024,
    )
    .await;
    let node_b = register_and_start_node(
        &hub,
        &acc.session_token,
        "node-b",
        false,
        tmp.path().join("b"),
        4 * 1024 * 1024,
    )
    .await;

    node_a.sync_authorizations().await.unwrap();
    node_b.sync_authorizations().await.unwrap();

    let report = node_a.ping(node_b.node_id()).await.unwrap();
    assert!(report.rtt_ms < 5000);
    assert!(
        matches!(report.path_kind, PathKind::Direct(_) | PathKind::Relay(_)),
        "unexpected ping path kind: {:?}",
        report.path_kind
    );

    node_a.shutdown().await;
    node_b.shutdown().await;
    hub.shutdown().await;
}

#[tokio::test]
async fn forced_relay_workbench_http_and_ws() {
    let hub = start_test_hub().await;
    let tmp = tempfile::tempdir().unwrap();
    let (upstream_addr, upstream_task) = spawn_workbench_test_upstream().await;

    let auth_client =
        HubClient::new(hub.http_url().clone(), DeviceKeypair::generate("seed").secret_key).unwrap();
    let acc = auth_client
        .register_account("alice-relay", "pass1234")
        .await
        .unwrap();

    // Both nodes force relay-only (`clear_ip_transports`), proving self-hosted Relay forwards all traffic.
    let node_a = register_and_start_node(
        &hub,
        &acc.session_token,
        "relay-a",
        true,
        tmp.path().join("a"),
        4 * 1024 * 1024,
    )
    .await;
    let node_b = register_and_start_node(
        &hub,
        &acc.session_token,
        "relay-b",
        true,
        tmp.path().join("b"),
        4 * 1024 * 1024,
    )
    .await;
    node_b.set_workbench_handler(Some(tcp_upstream_handler(upstream_addr)));

    node_a.sync_authorizations().await.unwrap();
    node_b.sync_authorizations().await.unwrap();

    let ping = node_a.ping(node_b.node_id()).await.unwrap();
    assert!(
        matches!(ping.path_kind, PathKind::Relay(_)),
        "expected Relay path in force_relay_only mode, got {:?}",
        ping.path_kind
    );

    // Open local loopback tunnel -> test HTTP GET and full-duplex WebSocket over forced relay
    let tunnel = node_a.open_workbench_tunnel(node_b.node_id()).await.unwrap();
    let http = reqwest::Client::new();
    let resp: serde_json::Value = http
        .get(format!("{}/hello", tunnel.base_url()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(resp["ok"], true);
    assert_eq!(resp["via"], "astmora-mesh");

    let (mut ws_stream, _) = tokio_tungstenite::connect_async(tunnel.ws_url("/ws"))
        .await
        .expect("connect websocket through mesh loopback tunnel");
    ws_stream
        .send(ClientWsMsg::Text("ping-over-relay".into()))
        .await
        .unwrap();
    let echoed = ws_stream.next().await.unwrap().unwrap();
    assert_eq!(echoed, ClientWsMsg::Text("echo:ping-over-relay".into()));
    let _ = ws_stream.close(None).await;

    tunnel.shutdown().await;
    upstream_task.abort();
    node_a.shutdown().await;
    node_b.shutdown().await;
    hub.shutdown().await;
}

#[tokio::test]
async fn xfer_resumable_and_size_limit() {
    let hub = start_test_hub().await;
    let tmp = tempfile::tempdir().unwrap();
    let dest_b = tmp.path().join("dest_b");
    std::fs::create_dir_all(&dest_b).unwrap();

    let auth_client =
        HubClient::new(hub.http_url().clone(), DeviceKeypair::generate("seed").secret_key).unwrap();
    let acc = auth_client
        .register_account("alice-xfer", "pass1234")
        .await
        .unwrap();

    let node_a = register_and_start_node(
        &hub,
        &acc.session_token,
        "xfer-a",
        false,
        tmp.path().join("dest_a"),
        1024 * 1024,
    )
    .await;
    let node_b = register_and_start_node(
        &hub,
        &acc.session_token,
        "xfer-b",
        false,
        dest_b.clone(),
        1024 * 1024, // 1 MiB limit
    )
    .await;

    node_a.sync_authorizations().await.unwrap();
    node_b.sync_authorizations().await.unwrap();

    // 512 KiB deterministic payload
    let total_len = 512 * 1024usize;
    let payload: Vec<u8> = (0..total_len).map(|i| ((i * 31 + 7) % 251) as u8).collect();
    let src_path = tmp.path().join("payload.bin");
    std::fs::write(&src_path, &payload).unwrap();

    // Seed first 128 KiB into `.part` on receiver to simulate an interrupted transfer
    let pre_len = 128 * 1024usize;
    std::fs::write(
        astmora_mesh::xfer::part_file_path(&dest_b, &node_a.node_id().to_string(), "xfer-resume-1"),
        &payload[..pre_len],
    )
    .unwrap();

    let done = node_a
        .send_file(node_b.node_id(), &src_path, "xfer-resume-1")
        .await
        .unwrap();
    assert!(done.ok);
    assert_eq!(done.resumed_from, pre_len as u64);
    assert_eq!(done.bytes_received, total_len as u64);

    let received = std::fs::read(dest_b.join("payload.bin")).unwrap();
    assert_eq!(received, payload);

    // File exceeding receiver's 1 MiB limit must be rejected cleanly
    let oversized_path = tmp.path().join("oversized.bin");
    let oversized = vec![0x5Au8; 1_200_000];
    std::fs::write(&oversized_path, &oversized).unwrap();
    let err = node_a
        .send_file(node_b.node_id(), &oversized_path, "xfer-too-big")
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("rejected") || err.to_string().contains("exceeds"),
        "expected size-limit rejection, got: {err}"
    );

    node_a.shutdown().await;
    node_b.shutdown().await;
    hub.shutdown().await;
}

#[tokio::test]
async fn revocation_kicks_active_connection_and_blocks_new() {
    let hub = start_test_hub().await;
    let tmp = tempfile::tempdir().unwrap();
    let (upstream_addr, upstream_task) = spawn_workbench_test_upstream().await;

    let auth_client =
        HubClient::new(hub.http_url().clone(), DeviceKeypair::generate("seed").secret_key).unwrap();
    let acc = auth_client
        .register_account("alice-revoke", "pass1234")
        .await
        .unwrap();

    let node_a = register_and_start_node(
        &hub,
        &acc.session_token,
        "rev-a",
        false,
        tmp.path().join("a"),
        4 * 1024 * 1024,
    )
    .await;
    let node_b = register_and_start_node(
        &hub,
        &acc.session_token,
        "rev-b",
        false,
        tmp.path().join("b"),
        4 * 1024 * 1024,
    )
    .await;
    node_b.set_workbench_handler(Some(tcp_upstream_handler(upstream_addr)));

    node_a.sync_authorizations().await.unwrap();
    node_b.sync_authorizations().await.unwrap();

    // Open active tunnel and verify traffic works before revocation
    let tunnel = node_a.open_workbench_tunnel(node_b.node_id()).await.unwrap();
    let http = reqwest::Client::new();
    let ok_resp = http
        .get(format!("{}/hello", tunnel.base_url()))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), reqwest::StatusCode::OK);

    // Revoke Node B and sync Node A -> active QUIC connection must be closed immediately
    node_a
        .hub_client()
        .revoke_device(&node_b.node_id().to_string())
        .await
        .unwrap();
    node_a.sync_authorizations().await.unwrap();
    let _ = node_b.sync_authorizations().await;

    let broken = http
        .get(format!("{}/hello", tunnel.base_url()))
        .send()
        .await;
    assert!(
        broken.is_err(),
        "expected existing tunnel to break after peer revocation"
    );

    // Subsequent dial must also be blocked
    let new_ping = node_a.ping(node_b.node_id()).await;
    assert!(new_ping.is_err(), "expected new ping to revoked peer to fail");

    tunnel.shutdown().await;
    upstream_task.abort();
    node_a.shutdown().await;
    node_b.shutdown().await;
    hub.shutdown().await;
}

#[tokio::test]
async fn cross_account_scoped_peer_grant() {
    let hub = start_test_hub().await;
    let tmp = tempfile::tempdir().unwrap();
    let (upstream_addr, upstream_task) = spawn_workbench_test_upstream().await;
    let dest_a = tmp.path().join("dest_a");

    let seed_a =
        HubClient::new(hub.http_url().clone(), DeviceKeypair::generate("seed-a").secret_key).unwrap();
    let acc_a = seed_a.register_account("alice-cross", "pass1234").await.unwrap();

    let seed_b =
        HubClient::new(hub.http_url().clone(), DeviceKeypair::generate("seed-b").secret_key).unwrap();
    let acc_b = seed_b.register_account("bob-cross", "pass1234").await.unwrap();

    let node_a = register_and_start_node(
        &hub,
        &acc_a.session_token,
        "owner-a",
        false,
        dest_a.clone(),
        4 * 1024 * 1024,
    )
    .await;
    node_a.set_workbench_handler(Some(tcp_upstream_handler(upstream_addr)));

    let node_c = register_and_start_node(
        &hub,
        &acc_b.session_token,
        "peer-c",
        false,
        tmp.path().join("dest_c"),
        4 * 1024 * 1024,
    )
    .await;

    // Before grant: cross-account ping fails
    assert!(node_c.ping(node_a.node_id()).await.is_err());

    // Node A issues invite scoped ONLY to `xfer` (no `workbench`!)
    let invite = node_a
        .hub_client()
        .create_pair_invite(&CreatePairInviteRequest {
            scopes: vec![SCOPE_XFER.into()],
            ttl_secs: Some(300),
            ..Default::default()
        })
        .await
        .unwrap();
    let parsed_uri = MeshPairUri::parse(&invite.pair_uri).unwrap();
    node_c
        .hub_client()
        .redeem_pair_invite(&parsed_uri.code)
        .await
        .unwrap();

    node_a.sync_authorizations().await.unwrap();
    node_c.sync_authorizations().await.unwrap();

    // 1. `/astmora/xfer/1` succeeds
    let msg_path = tmp.path().join("note.txt");
    std::fs::write(&msg_path, b"cross-account xfer payload").unwrap();
    let done = node_c
        .send_file(node_a.node_id(), &msg_path, "cross-xfer-1")
        .await
        .unwrap();
    assert!(done.ok);
    assert_eq!(
        std::fs::read(dest_a.join("note.txt")).unwrap(),
        b"cross-account xfer payload"
    );

    // 2. `/astmora/workbench/1` is denied by client gate AND by Node A's callee MeshAuthorizer
    assert!(node_c.open_workbench_tunnel(node_a.node_id()).await.is_err());
    if let Ok(conn) = node_c
        .raw_endpoint()
        .connect(node_a.node_id(), ALPN_WORKBENCH)
        .await
    {
        let res = conn.open_bi().await;
        if let Ok((mut s, mut r)) = res {
            let _ = s.write_all(b"GET /hello HTTP/1.1\r\nHost: x\r\n\r\n").await;
            let _ = s.finish();
            let buf = r.read_to_end(1024).await;
            assert!(
                buf.is_err() || buf.unwrap().is_empty(),
                "expected callee MeshAuthorizer to reject unauthorized ALPN_WORKBENCH stream"
            );
        }
    }

    upstream_task.abort();
    node_a.shutdown().await;
    node_c.shutdown().await;
    hub.shutdown().await;
}

#[tokio::test]
async fn qad_discovery_and_overlay_exclusion_work_without_moralink() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("hub-qad.db");

    // 1. Start persistent Hub and verify QAD UDP listener + self-signed cert are advertised & persisted.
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
    .expect("start hub with QAD");

    let qad_addr = hub.relay_quic_addr().expect("hub should bind QAD UDP port");
    let cert_b64 = hub
        .relay_quic_cert_der_b64()
        .expect("hub should advertise QAD TLS cert")
        .to_owned();
    assert!(qad_addr.port() > 0);
    assert!(tmp.path().join("qad-tls-cert.der").exists());
    assert!(tmp.path().join("qad-tls-key.der").exists());

    let seed =
        HubClient::new(hub.http_url().clone(), DeviceKeypair::generate("seed-qad").secret_key)
            .unwrap();
    let info = seed.hub_info().await.expect("fetch hub info");
    assert_eq!(info.relay_quic_port, Some(qad_addr.port()));
    assert_eq!(info.relay_quic_cert_der_b64.as_deref(), Some(cert_b64.as_str()));

    let acc = seed.register_account("qad-owner", "pass1234").await.unwrap();
    let node_a = register_and_start_node(
        &hub,
        &acc.session_token,
        "qad-a",
        false,
        tmp.path().join("a"),
        1024 * 1024,
    )
    .await;
    let node_b = register_and_start_node(
        &hub,
        &acc.session_token,
        "qad-b",
        false,
        tmp.path().join("b"),
        1024 * 1024,
    )
    .await;
    node_a.sync_authorizations().await.unwrap();
    node_b.sync_authorizations().await.unwrap();
    node_a.publish_now().await.unwrap();
    node_b.publish_now().await.unwrap();

    // 2. Verify neither node published MoraLink (10.123.45.x) or local overlay/TUN subnets to Hub.
    let resolved_b = node_a
        .hub_client()
        .resolve_addr(&node_b.node_id().to_string())
        .await
        .unwrap();
    for addr in &resolved_b.direct_addrs {
        assert!(
            !node_a.overlay_filter().is_excluded_ip(addr.ip()),
            "published direct addr {addr} should not belong to an excluded overlay/TUN subnet"
        );
    }

    // 3. Verify Ping succeeds and never selects an overlay/MoraLink path.
    let report = node_a.ping(node_b.node_id()).await.expect("qad ping");
    if let PathKind::Direct(ref addr_str) = report.path_kind {
        let parsed: SocketAddr = addr_str.parse().expect("valid direct SocketAddr");
        assert!(
            !node_a.overlay_filter().is_excluded_ip(parsed.ip()),
            "selected direct path {parsed} must not traverse an excluded overlay/TUN subnet"
        );
    }

    node_a.shutdown().await;
    node_b.shutdown().await;
    hub.shutdown().await;

    // 4. Restart Hub against the same db_path and verify the persisted QAD cert is reused.
    let hub2 = HubServer::start(HubConfig {
        http_bind: "127.0.0.1:0".parse().unwrap(),
        relay_bind: "127.0.0.1:0".parse().unwrap(),
        relay_quic_bind: None,
        disable_relay_quic: false,
        public_hub_url: None,
        public_relay_url: None,
        db_path: Some(db_path),
        allow_register: true,
        allow_anonymous_enroll: true,
        access_key: None,
        addr_ttl_secs: 300,
    })
    .await
    .expect("restart hub with persisted QAD cert");
    assert_eq!(hub2.relay_quic_cert_der_b64(), Some(cert_b64.as_str()));
    hub2.shutdown().await;
}

#[tokio::test]
async fn tun_l3_bidirectional_datagram_and_framed_stream_with_anti_spoofing_e2e() {
    use astmora_mesh::{
        memory_tun_pair, MeshTunRouter, ALPN_TUN, ASTMORA_MESH_TUN_MTU,
    };
    use std::net::Ipv4Addr;
    use std::sync::Arc;
    use std::time::Duration;

    fn make_ipv4(src: Ipv4Addr, dst: Ipv4Addr, payload: &[u8]) -> Vec<u8> {
        let total = (20 + payload.len()) as u16;
        let mut pkt = vec![0u8; total as usize];
        pkt[0] = 0x45;
        pkt[2..4].copy_from_slice(&total.to_be_bytes());
        pkt[8] = 64;
        pkt[9] = 17;
        pkt[12..16].copy_from_slice(&src.octets());
        pkt[16..20].copy_from_slice(&dst.octets());
        pkt[20..].copy_from_slice(payload);
        pkt
    }

    let tmp = tempfile::tempdir().unwrap();
    let hub = start_test_hub().await;
    let seed =
        HubClient::new(hub.http_url().clone(), DeviceKeypair::generate("seed-tun").secret_key)
            .unwrap();
    let acc_ab = seed.register_account("tun_owner", "pass1234").await.unwrap();
    let acc_c = seed.register_account("tun_stranger", "pass1234").await.unwrap();

    let node_a = Arc::new(
        register_and_start_node(&hub, &acc_ab.session_token, "tun-a", false, tmp.path().join("a"), 1024 * 1024)
            .await,
    );
    let node_b = Arc::new(
        register_and_start_node(&hub, &acc_ab.session_token, "tun-b", false, tmp.path().join("b"), 1024 * 1024)
            .await,
    );
    let node_c = Arc::new(
        register_and_start_node(&hub, &acc_c.session_token, "tun-c", false, tmp.path().join("c"), 1024 * 1024)
            .await,
    );

    node_a.sync_authorizations().await.unwrap();
    node_b.sync_authorizations().await.unwrap();
    node_c.sync_authorizations().await.unwrap();

    // Fetch Hub-assigned persistent 100.88.0.x virtual IPs
    let nodes = node_a.hub_client().list_nodes().await.unwrap().nodes;
    let ip_a: Ipv4Addr = nodes
        .iter()
        .find(|n| n.node_id == node_a.node_id().to_string())
        .and_then(|n| n.mesh_ip.as_deref())
        .expect("node A has mesh_ip")
        .parse()
        .unwrap();
    let ip_b: Ipv4Addr = nodes
        .iter()
        .find(|n| n.node_id == node_b.node_id().to_string())
        .and_then(|n| n.mesh_ip.as_deref())
        .expect("node B has mesh_ip")
        .parse()
        .unwrap();
    assert_ne!(ip_a, ip_b);

    let (tun_a_router, tun_a_host) = memory_tun_pair(ASTMORA_MESH_TUN_MTU);
    let (tun_b_router, tun_b_host) = memory_tun_pair(ASTMORA_MESH_TUN_MTU);

    let handle_a = MeshTunRouter::start(node_a.clone(), Arc::new(tun_a_router), ip_a, "astmora0");
    let handle_b = MeshTunRouter::start(node_b.clone(), Arc::new(tun_b_router), ip_b, "astmora0");

    handle_a.update_peers(&[(node_b.node_id(), ip_b)]).await;
    handle_b.update_peers(&[(node_a.node_id(), ip_a)]).await;

    // 1. Small packet (QUIC datagram fast path): A -> B and B -> A
    let small_ab = make_ipv4(ip_a, ip_b, b"icmp-echo-request-small");
    tun_a_host.inject(small_ab.clone()).await.unwrap();
    let got_at_b = tokio::time::timeout(Duration::from_secs(5), tun_b_host.recv())
        .await
        .expect("timeout receiving small packet at B")
        .expect("tun B closed");
    assert_eq!(got_at_b, small_ab);

    let small_ba = make_ipv4(ip_b, ip_a, b"icmp-echo-reply-small");
    tun_b_host.inject(small_ba.clone()).await.unwrap();
    let got_at_a = tokio::time::timeout(Duration::from_secs(5), tun_a_host.recv())
        .await
        .expect("timeout receiving reply packet at A")
        .expect("tun A closed");
    assert_eq!(got_at_a, small_ba);

    // 2. Full-MTU packet (1380 bytes > 1200B initial QUIC MTU -> framed uni-stream fallback): A -> B
    let big_payload = vec![0xABu8; (ASTMORA_MESH_TUN_MTU as usize) - 20];
    let big_ab = make_ipv4(ip_a, ip_b, &big_payload);
    assert_eq!(big_ab.len(), ASTMORA_MESH_TUN_MTU as usize);
    tun_a_host.inject(big_ab.clone()).await.unwrap();
    let got_big_b = tokio::time::timeout(Duration::from_secs(5), tun_b_host.recv())
        .await
        .expect("timeout receiving full-MTU packet at B")
        .expect("tun B closed");
    assert_eq!(got_big_b, big_ab);

    // 3. Anti-spoofing check: Peer A sends raw QUIC datagram on ALPN_TUN with forged src_ip -> B drops it!
    let spoofed = make_ipv4(Ipv4Addr::new(100, 88, 99, 99), ip_b, b"spoofed-packet");
    let raw_conn = node_a.connect_tun(node_b.node_id()).await.unwrap();
    let _ = raw_conn.send_datagram(spoofed.into());
    // Follow immediately with a legitimate packet so we know B processed incoming traffic
    let marker = make_ipv4(ip_a, ip_b, b"after-spoof-legit");
    tun_a_host.inject(marker.clone()).await.unwrap();
    let next_at_b = tokio::time::timeout(Duration::from_secs(5), tun_b_host.recv())
        .await
        .expect("timeout receiving marker packet at B")
        .expect("tun B closed");
    assert_eq!(
        next_at_b, marker,
        "spoofed src_ip packet must be dropped before reaching B's TUN"
    );

    // 4. Unauthorized outsider C cannot connect over ALPN_TUN
    assert!(node_c.connect_tun(node_b.node_id()).await.is_err());
    if let Ok(conn) = node_c.raw_endpoint().connect(node_b.node_id(), ALPN_TUN).await {
        // Callee authorizer closes unauthorized ALPN_TUN with 403
        let closed = tokio::time::timeout(Duration::from_secs(3), conn.closed()).await;
        assert!(closed.is_ok(), "unauthorized peer C ALPN_TUN must be closed by callee");
    }

    let st_a = handle_a.status();
    let st_b = handle_b.status();
    assert!(st_a.running && st_a.tx_packets >= 3 && st_a.rx_packets >= 1);
    assert!(st_b.running && st_b.rx_packets >= 3 && st_b.tx_packets >= 1);

    handle_a.shutdown().await;
    handle_b.shutdown().await;
    drop(handle_a);
    drop(handle_b);
    Arc::try_unwrap(node_a).ok().unwrap().shutdown().await;
    Arc::try_unwrap(node_b).ok().unwrap().shutdown().await;
    Arc::try_unwrap(node_c).ok().unwrap().shutdown().await;
    hub.shutdown().await;
}
