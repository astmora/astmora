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
    std::fs::write(dest_b.join("xfer-resume-1.part"), &payload[..pre_len]).unwrap();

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
