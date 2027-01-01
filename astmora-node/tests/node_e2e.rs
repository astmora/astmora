use astmora_hub::{HubConfig, HubServer};
use astmora_node::{start_node, NodeRunConfig};
use chrono::Utc;
use tempfile::TempDir;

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
        access_key: Some("fleet-secret".into()),
        addr_ttl_secs: 300,
    })
    .await
    .expect("start test hub")
}

#[tokio::test]
async fn pure_mesh_node_fixed_invite_join_restart_idempotency_and_ping() {
    let hub = start_test_hub().await;
    let boot = hub
        .store()
        .ensure_bootstrap_mesh_group("Server Fleet", "MG-FLEET-FIXED-01", Utc::now())
        .await
        .expect("bootstrap fixed group");

    let home_a = TempDir::new().unwrap();
    let home_b = TempDir::new().unwrap();

    // Server A boots with fixed invite code MG-FLEET-FIXED-01.
    let mut cfg_a = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_a.hub_key = Some("fleet-secret".into());
    cfg_a.name = Some("prod-server-a".into());
    cfg_a.home = Some(home_a.path().to_path_buf());
    cfg_a.join_codes = vec!["mg-fleet-fixed-01".into()];
    let node_a = start_node(cfg_a.clone()).await.expect("start node A");
    let node_a_id = node_a.node_id();
    assert_eq!(node_a.joined_groups.len(), 1);
    assert_eq!(node_a.joined_groups[0].id, boot.id);

    // Restart Server A with the SAME persistent home & fixed code -> must be 100% idempotent!
    node_a.shutdown().await;
    let node_a = start_node(cfg_a).await.expect("restart node A idempotently");
    assert_eq!(node_a.node_id(), node_a_id);
    assert_eq!(node_a.joined_groups.len(), 1);
    assert_eq!(node_a.joined_groups[0].member_count, 1);

    // Server B boots with the SAME fixed invite code -> both discover each other and P2P ping works!
    let mut cfg_b = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_b.hub_key = Some("fleet-secret".into());
    cfg_b.name = Some("prod-server-b".into());
    cfg_b.home = Some(home_b.path().to_path_buf());
    cfg_b.join_codes = vec!["MG-FLEET-FIXED-01".into()];
    let node_b = start_node(cfg_b).await.expect("start node B");
    assert_eq!(node_b.joined_groups[0].member_count, 2);

    // Sync A so A immediately sees B and ping over QUIC!
    node_a.mesh_node().sync_authorizations().await.unwrap();
    let report = node_b
        .mesh_node()
        .ping(node_a.node_id())
        .await
        .expect("P2P ping from B to A over Mesh");
    assert!(report.rtt_ms < 5000);

    node_b.shutdown().await;
    node_a.shutdown().await;
    hub.shutdown().await;
}

#[cfg(feature = "port-forward")]
#[tokio::test]
async fn encrypted_port_forward_allows_exposed_and_denies_unexposed() {
    use astmora_node::{dial_forwarded_stream, spawn_local_tcp_forwarder, ExposeRule};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    let hub = start_test_hub().await;
    hub.store()
        .ensure_bootstrap_mesh_group("Forward Cluster", "MG-FWD-CLUSTER-01", Utc::now())
        .await
        .unwrap();

    // Start a local echo TCP service on Server A's loopback.
    let echo_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let echo_addr = echo_listener.local_addr().unwrap();
    let echo_task = tokio::spawn(async move {
        while let Ok((mut sock, _)) = echo_listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                loop {
                    match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if sock.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            });
        }
    });

    let home_a = TempDir::new().unwrap();
    let home_b = TempDir::new().unwrap();

    let mut cfg_a = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_a.hub_key = Some("fleet-secret".into());
    cfg_a.name = Some("srv-exposed".into());
    cfg_a.home = Some(home_a.path().to_path_buf());
    cfg_a.join_codes = vec!["MG-FWD-CLUSTER-01".into()];
    cfg_a.expose = vec![ExposeRule::parse(&format!("echo={echo_addr}")).unwrap()];
    let node_a = start_node(cfg_a).await.unwrap();

    let mut cfg_b = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_b.hub_key = Some("fleet-secret".into());
    cfg_b.name = Some("ops-laptop".into());
    cfg_b.home = Some(home_b.path().to_path_buf());
    cfg_b.join_codes = vec!["MG-FWD-CLUSTER-01".into()];
    let node_b = start_node(cfg_b).await.unwrap();

    node_a.mesh_node().sync_authorizations().await.unwrap();
    node_b.mesh_node().sync_authorizations().await.unwrap();

    // 1. Forwarded alias "echo" succeeds end-to-end through encrypted QUIC ALPN_FWD!
    let (local_addr, fwd_task) = spawn_local_tcp_forwarder(
        node_b.mesh_node().clone(),
        node_a.node_id(),
        "127.0.0.1:0".parse().unwrap(),
        "echo".into(),
    )
    .await
    .unwrap();

    let mut client = TcpStream::connect(local_addr).await.unwrap();
    client.write_all(b"hello-encrypted-mesh-fwd").await.unwrap();
    let mut reply = vec![0u8; 24];
    client.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"hello-encrypted-mesh-fwd");

    // 2. Non-exposed port MUST be denied!
    let denied = dial_forwarded_stream(node_b.mesh_node(), node_a.node_id(), "22")
        .await
        .unwrap_err();
    assert!(
        denied.contains("not exposed"),
        "expected non-exposed target denial, got: {denied}"
    );

    fwd_task.abort();
    echo_task.abort();
    node_b.shutdown().await;
    node_a.shutdown().await;
    hub.shutdown().await;
}

#[cfg(feature = "hands")]
#[tokio::test]
async fn hands_node_executes_remote_mesh_rpc_tools_without_astmora_core() {
    let hub = start_test_hub().await;
    hub.store()
        .ensure_bootstrap_mesh_group("Hands Pool", "MG-HANDS-POOL-01", Utc::now())
        .await
        .unwrap();

    let ws_dir = TempDir::new().unwrap();
    std::fs::write(ws_dir.path().join("hello.txt"), "astmora-hands-server-ok\n").unwrap();

    let home_srv = TempDir::new().unwrap();
    let home_cli = TempDir::new().unwrap();

    let mut cfg_srv = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_srv.hub_key = Some("fleet-secret".into());
    cfg_srv.name = Some("hands-server".into());
    cfg_srv.home = Some(home_srv.path().to_path_buf());
    cfg_srv.join_codes = vec!["MG-HANDS-POOL-01".into()];
    cfg_srv.enable_hands = true;
    cfg_srv.workspace = Some(ws_dir.path().to_path_buf());
    cfg_srv.read_only = true;
    let node_srv = start_node(cfg_srv).await.unwrap();

    let mut cfg_cli = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_cli.hub_key = Some("fleet-secret".into());
    cfg_cli.name = Some("workbench-caller".into());
    cfg_cli.home = Some(home_cli.path().to_path_buf());
    cfg_cli.join_codes = vec!["MG-HANDS-POOL-01".into()];
    cfg_cli.enable_hands = false;
    let node_cli = start_node(cfg_cli).await.unwrap();

    node_srv.mesh_node().sync_authorizations().await.unwrap();
    node_cli.mesh_node().sync_authorizations().await.unwrap();

    let tunnel = node_cli
        .mesh_node()
        .open_workbench_tunnel(node_srv.node_id())
        .await
        .expect("open ALPN_WORKBENCH tunnel to hands node");

    let http = reqwest::Client::new();
    let info: serde_json::Value = http
        .get(format!("http://{}/api/mesh/rpc/info", tunnel.local_addr()))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info["ok"], true);
    assert_eq!(info["hands"], true);
    assert_eq!(info["read_only"], true);

    // Read file succeeds
    let read_resp: serde_json::Value = http
        .post(format!("http://{}/api/mesh/rpc/tool", tunnel.local_addr()))
        .json(&serde_json::json!({
            "name": "read",
            "arguments": { "path": "hello.txt" }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(read_resp["ok"], true);
    assert!(read_resp["content"]
        .as_str()
        .unwrap_or("")
        .contains("astmora-hands-server-ok"));

    // Write file denied because read_only = true
    let write_resp: serde_json::Value = http
        .post(format!("http://{}/api/mesh/rpc/tool", tunnel.local_addr()))
        .json(&serde_json::json!({
            "name": "write",
            "arguments": { "path": "blocked.txt", "content": "nope" }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(write_resp["ok"], false);
    assert!(!ws_dir.path().join("blocked.txt").exists());

    tunnel.shutdown().await;
    node_cli.shutdown().await;
    node_srv.shutdown().await;
    hub.shutdown().await;
}

#[cfg(feature = "remote-control")]
#[tokio::test]
async fn remote_control_node_dual_invites_zero_discovery_and_refresh_revocation() {
    use astmora_mesh::ControlInviteKind;

    let hub = start_test_hub().await;
    let home_host = TempDir::new().unwrap();
    let home_guest = TempDir::new().unwrap();

    // Host starts WITHOUT joining any Mesh group, with both one-time & permanent codes!
    let mut cfg_host = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_host.hub_key = Some("fleet-secret".into());
    cfg_host.name = Some("rc-host-node".into());
    cfg_host.home = Some(home_host.path().to_path_buf());
    cfg_host.enable_control = true;
    cfg_host.init_one_time_code = true;
    cfg_host.init_permanent_code = true;
    let host = start_node(cfg_host).await.unwrap();
    let ot_code = host
        .initial_one_time_code
        .clone()
        .expect("initial one-time code");
    let perm_code = host
        .initial_permanent_code
        .clone()
        .expect("initial permanent code");
    assert!(ot_code.starts_with("RC1-"));
    assert!(perm_code.starts_with("RCP-"));

    // Unrelated stranger guest node
    let mut cfg_guest = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_guest.hub_key = Some("fleet-secret".into());
    cfg_guest.name = Some("rc-guest-controller".into());
    cfg_guest.home = Some(home_guest.path().to_path_buf());
    cfg_guest.enable_control = false;
    let guest = start_node(cfg_guest).await.unwrap();

    // Zero discovery invariant: guest does NOT see host in Mesh nodes!
    let guest_nodes = guest.hub_client().list_nodes().await.unwrap().nodes;
    assert!(!guest_nodes.iter().any(|n| n.node_id == host.node_id_str()));

    // 1. Guest redeems one-time code and invokes `device.info` over ALPN_CONTROL with ticket!
    let redeemed_ot = guest.hub_client().redeem_control_invite(&ot_code).await.unwrap();
    let (mut send, mut recv) = guest
        .mesh_node()
        .open_control_stream_direct(&redeemed_ot.host_addr)
        .await
        .expect("connect direct ALPN_CONTROL");
    let ticket_bytes = serde_json::to_vec(&redeemed_ot.ticket).unwrap();
    let resp = astmora_control::invoke_control_rpc_with_auth(
        &mut send,
        &mut recv,
        &ticket_bytes,
        &astmora_control::ControlRpcRequest {
            action: "device.info".into(),
            params: serde_json::json!({}),
            ai: false,
        },
    )
    .await
    .expect("device.info over standalone one-time control ticket");
    assert!(resp.ok, "expected ok device.info, got {:?}", resp.error);

    // 2. Reusing the one-time code fails immediately!
    assert!(guest.hub_client().redeem_control_invite(&ot_code).await.is_err());

    // 3. Permanent code works, then manual refresh invalidates the old permanent ticket!
    let redeemed_perm = guest
        .hub_client()
        .redeem_control_invite(&perm_code)
        .await
        .unwrap();
    let refreshed = host
        .hub_client()
        .refresh_control_invite(ControlInviteKind::Permanent)
        .await
        .unwrap();
    // Sync refreshed permanent version onto host control state (also happens automatically via Bell WS).
    if let Some(ref ctrl) = host.control_state {
        ctrl.sync_permanent_policy(refreshed.version, refreshed.enabled);
    }

    let (mut send2, mut recv2) = guest
        .mesh_node()
        .open_control_stream_direct(&redeemed_perm.host_addr)
        .await
        .unwrap();
    let old_ticket_bytes = serde_json::to_vec(&redeemed_perm.ticket).unwrap();
    let rejected = astmora_control::invoke_control_rpc_with_auth(
        &mut send2,
        &mut recv2,
        &old_ticket_bytes,
        &astmora_control::ControlRpcRequest {
            action: "device.info".into(),
            params: serde_json::json!({}),
            ai: false,
        },
    )
    .await
    .expect("receive rejection frame for refreshed permanent ticket");
    assert!(
        !rejected.ok,
        "old permanent ticket MUST be rejected after manual refresh"
    );

    guest.shutdown().await;
    host.shutdown().await;
    hub.shutdown().await;
}

#[cfg(feature = "remote-control")]
#[tokio::test]
async fn web_remote_browser_webrtc_p2p_and_hub_fallback_e2e() {
    use std::{sync::Arc, time::Instant};

    use futures::{SinkExt, StreamExt};
    use serde_json::{json, Value};
    use str0m::{
        change::SdpAnswer,
        net::{Protocol, Receive},
        Candidate, Event, Input, Output, Rtc,
    };
    use tokio::net::UdpSocket;
    use tokio_tungstenite::{connect_async, tungstenite::Message as WsMsg};

    std::env::set_var("ASTMORA_WEBRTC_STUN_SERVERS", "off");

    let hub = start_test_hub().await;
    let home_host = TempDir::new().unwrap();

    let mut cfg_host = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_host.hub_key = Some("fleet-secret".into());
    cfg_host.name = Some("web-rc-pc".into());
    cfg_host.home = Some(home_host.path().to_path_buf());
    cfg_host.enable_control = true;
    cfg_host.init_one_time_code = true;
    cfg_host.init_permanent_code = true;
    let host = start_node(cfg_host).await.unwrap();
    let ot_code = host.initial_one_time_code.clone().expect("one-time code");
    let perm_code = host.initial_permanent_code.clone().expect("permanent code");

    // Give the host's Hub Bell WS task a moment to establish its live signaling connection.
    tokio::time::sleep(std::time::Duration::from_millis(350)).await;

    let http = reqwest::Client::new();
    let base = hub.http_url().as_str().trim_end_matches('/').to_owned();

    // 1. Hub serves `/remote` HTML page and public `/api/v1/web-remote/config`
    let page_resp = http.get(format!("{base}/remote")).send().await.unwrap();
    assert_eq!(page_resp.status(), 200);
    let page_html = page_resp.text().await.unwrap();
    assert!(page_html.contains("<!doctype html>") || page_html.contains("<!DOCTYPE html>"));

    let cfg_json: Value = http
        .get(format!("{base}/api/v1/web-remote/config"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cfg_json["enabled"], true);
    assert_eq!(cfg_json["require_auth"], false);
    assert!(cfg_json["web_remote_url"].as_str().unwrap().ends_with("/remote"));

    // 2. Browser redeems one-time invite code -> discovers source PC & enables WebRTC P2P!
    let conn_resp = http
        .post(format!("{base}/api/v1/web-remote/connect"))
        .json(&json!({ "code": ot_code }))
        .send()
        .await
        .unwrap();
    assert_eq!(conn_resp.status(), 200);
    let conn_json: Value = conn_resp.json().await.unwrap();
    let session_id = conn_json["session_id"].as_str().unwrap().to_owned();
    let session_token = conn_json["session_token"].as_str().unwrap().to_owned();
    assert_eq!(conn_json["host_name"], "web-rc-pc");
    assert_eq!(conn_json["webrtc_supported"], true);

    // One-time code is immediately consumed and cannot be reused.
    let reuse_resp = http
        .post(format!("{base}/api/v1/web-remote/connect"))
        .json(&json!({ "code": ot_code }))
        .send()
        .await
        .unwrap();
    assert!(!reuse_resp.status().is_success());

    // 3. Exchange SDP Offer/Answer via Hub Signaling WS -> Establish direct WebRTC P2P DataChannel!
    let ws_base = base.replacen("http://", "ws://", 1);
    let sig_url = format!("{ws_base}/api/v1/web-remote/sessions/{session_id}/signal?token={session_token}");
    let (mut sig_ws, _) = connect_async(&sig_url).await.expect("connect signal ws");

    let client_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let client_addr = client_sock.local_addr().unwrap();
    let crypto = Arc::new(str0m::crypto::from_feature_flags());
    let mut client_rtc = Rtc::builder()
        .set_crypto_provider(crypto)
        .build(Instant::now());
    client_rtc.add_local_candidate(Candidate::host(client_addr, "udp").unwrap());

    let mut changes = client_rtc.sdp_api();
    let client_cid = changes.add_channel("astmora-control".into());
    let (offer, pending) = changes.apply().expect("webrtc offer");

    sig_ws
        .send(WsMsg::Text(
            json!({
                "type": "offer",
                "signal_id": "sig-e2e-1",
                "sdp": offer.to_sdp_string(),
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

    // Receive Host's Answer forwarded through Hub!
    let answer_sdp = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while let Some(Ok(WsMsg::Text(txt))) = sig_ws.next().await {
            let v: Value = serde_json::from_str(&txt).unwrap();
            if v["type"] == "answer" && v["signal_id"] == "sig-e2e-1" {
                return v["sdp"].as_str().unwrap().to_owned();
            }
            if v["type"] == "error" {
                panic!("unexpected WebRTC signal error: {v}");
            }
        }
        panic!("signal ws closed before answer");
    })
    .await
    .expect("timed out waiting for WebRTC answer via Hub");

    client_rtc
        .sdp_api()
        .accept_answer(pending, SdpAnswer::from_sdp_string(&answer_sdp).unwrap())
        .unwrap();

    let mut got_p2p_transport = false;
    let mut got_p2p_pong = false;
    let mut got_p2p_rpc = false;
    let mut sent_cmds = false;
    let mut buf = vec![0u8; 2048];
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);

    while tokio::time::Instant::now() < deadline
        && !(got_p2p_transport && got_p2p_pong && got_p2p_rpc)
    {
        let timeout = loop {
            match client_rtc.poll_output().unwrap() {
                Output::Timeout(t) => break t,
                Output::Transmit(tx) => {
                    let _ = client_sock.send_to(&tx.contents, tx.destination).await;
                }
                Output::Event(Event::ChannelOpen(cid, _)) if cid == client_cid && !sent_cmds => {
                    sent_cmds = true;
                    let mut ch = client_rtc.channel(cid).unwrap();
                    let _ = ch.write(false, br#"{"type":"ping","t":777}"#);
                    let _ = ch.write(
                        false,
                        br#"{"type":"rpc","id":"p2p_1","action":"device.info","params":{}}"#,
                    );
                }
                Output::Event(Event::ChannelData(cd)) if !cd.binary => {
                    let v: Value = serde_json::from_slice(&cd.data).unwrap();
                    match v["type"].as_str() {
                        Some("transport") => {
                            assert_eq!(v["transport"], "webrtc_p2p");
                            got_p2p_transport = true;
                        }
                        Some("pong") => {
                            assert_eq!(v["t"], 777);
                            got_p2p_pong = true;
                        }
                        Some("rpc_resp") => {
                            assert_eq!(v["id"], "p2p_1");
                            assert_eq!(v["ok"], true);
                            got_p2p_rpc = true;
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        };
        let wait = timeout
            .saturating_duration_since(Instant::now())
            .min(std::time::Duration::from_millis(50));
        match tokio::time::timeout(wait, client_sock.recv_from(&mut buf)).await {
            Ok(Ok((n, src))) => {
                if let Ok(recv) = Receive::new(Protocol::Udp, src, client_addr, &buf[..n]) {
                    let _ = client_rtc.handle_input(Input::Receive(Instant::now(), recv));
                }
            }
            _ => {
                let _ = client_rtc.handle_input(Input::Timeout(Instant::now()));
            }
        }
    }

    assert!(got_p2p_transport, "expected direct WebRTC P2P transport");
    assert!(got_p2p_pong, "expected direct WebRTC P2P pong");
    assert!(got_p2p_rpc, "expected direct WebRTC P2P device.info RPC");

    // Cleanly disconnect the WebRTC session via Hub API
    let del_resp = http
        .delete(format!(
            "{base}/api/v1/web-remote/sessions/{session_id}?token={session_token}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), 200);

    // 4. Verify Hub Fallback path (iroh QUIC relay) + action allowlist using permanent invite code!
    let conn2: Value = http
        .post(format!("{base}/api/v1/web-remote/connect"))
        .json(&json!({ "code": perm_code }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid2 = conn2["session_id"].as_str().unwrap().to_owned();
    let tok2 = conn2["session_token"].as_str().unwrap().to_owned();

    // Forbidden non-desktop action must be rejected with 403!
    let forbid = http
        .post(format!("{base}/api/v1/web-remote/sessions/{sid2}/invoke"))
        .header("X-Web-Remote-Token", &tok2)
        .json(&json!({ "action": "shell.exec", "params": { "cmd": "id" } }))
        .send()
        .await
        .unwrap();
    assert_eq!(forbid.status(), 403);

    // Allowed desktop RPC over Hub fallback iroh QUIC gateway succeeds!
    let rpc_resp = http
        .post(format!("{base}/api/v1/web-remote/sessions/{sid2}/invoke"))
        .header("X-Web-Remote-Token", &tok2)
        .json(&json!({ "action": "device.info", "params": {} }))
        .send()
        .await
        .unwrap();
    assert_eq!(rpc_resp.status(), 200);
    let rpc_json: Value = rpc_resp.json().await.unwrap();
    assert_eq!(rpc_json["ok"], true);
    assert!(rpc_json["result"]["platform"].is_string());

    // 5. Verify internal gateway system device is hidden from Admin devices/accounts, while sessions are auditable!
    let admin_devs: Value = http
        .get(format!("{base}/api/v1/admin/devices"))
        .header("X-Astmora-Hub-Key", "fleet-secret")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let devs_arr = admin_devs["devices"].as_array().unwrap();
    assert!(
        !devs_arr
            .iter()
            .any(|d| d["account_handle"] == "__web_remote_gateway__"),
        "internal web gateway device must not pollute admin devices list"
    );

    let admin_sessions: Value = http
        .get(format!("{base}/api/v1/admin/control-sessions"))
        .header("X-Astmora-Hub-Key", "fleet-secret")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sess_arr = admin_sessions["sessions"].as_array().unwrap();
    assert!(
        sess_arr.iter().any(|s| s["id"] == sid2),
        "web remote session must remain visible in admin audit view"
    );

    host.shutdown().await;
    hub.shutdown().await;
}

#[cfg(feature = "relay")]
#[tokio::test]
async fn relay_node_forwards_group_peers_and_blocks_strangers_e2e() {
    use astmora_mesh::{PathKind, RelayScope, Url};
    use astmora_node::NodeRelayConfig;

    let hub = start_test_hub().await;
    hub.store()
        .ensure_bootstrap_mesh_group("Relay Fleet", "MG-RELAY-FLEET-01", Utc::now())
        .await
        .unwrap();

    let home_relay = TempDir::new().unwrap();
    let home_a = TempDir::new().unwrap();
    let home_b = TempDir::new().unwrap();
    let home_stranger = TempDir::new().unwrap();

    // 1. Server R runs astmora-node with embedded Relay + QAD (Group-scoped private relay!).
    let mut cfg_relay = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_relay.hub_key = Some("fleet-secret".into());
    cfg_relay.name = Some("vps-edge-relay".into());
    cfg_relay.home = Some(home_relay.path().to_path_buf());
    cfg_relay.join_codes = vec!["MG-RELAY-FLEET-01".into()];
    cfg_relay.relay = Some(NodeRelayConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        public_url: None,
        quic_bind_addr: Some("127.0.0.1:0".parse().unwrap()),
        disable_quic: false,
        scope: RelayScope::Group,
        region: "cn-sz".into(),
    });
    let node_relay = start_node(cfg_relay).await.expect("start relay node R");
    let relay_info = node_relay.relay.as_ref().expect("embedded relay running");
    let relay_r_url_str = relay_info.public_url().to_string();
    let relay_r_url = Url::parse(&relay_r_url_str).unwrap();
    assert!(relay_info.quic_addr().is_some(), "QAD UDP listener must be active");

    // 2. Peer A & Peer B join the SAME group and verify auto-discovery of Relay R via Hub!
    let mut cfg_a = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_a.hub_key = Some("fleet-secret".into());
    cfg_a.name = Some("peer-a".into());
    cfg_a.home = Some(home_a.path().to_path_buf());
    cfg_a.join_codes = vec!["MG-RELAY-FLEET-01".into()];
    cfg_a.force_relay_only = true;
    // Pin to Server R's embedded relay so we prove real QUIC traffic flows through astmora-node's Relay!
    cfg_a.relay_url = Some(relay_r_url.clone());

    let mut cfg_b = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_b.hub_key = Some("fleet-secret".into());
    cfg_b.name = Some("peer-b".into());
    cfg_b.home = Some(home_b.path().to_path_buf());
    cfg_b.join_codes = vec!["MG-RELAY-FLEET-01".into()];
    cfg_b.force_relay_only = true;
    cfg_b.relay_url = Some(relay_r_url.clone());

    let node_a = start_node(cfg_a).await.expect("start peer A on relay R");
    let node_b = start_node(cfg_b).await.expect("start peer B on relay R");

    // Verify Peer A discovers BOTH Hub built-in relay AND Server R's relay from Hub /api/v1/relays!
    let a_relays = node_a.hub_client().list_relays().await.unwrap().relays;
    assert!(
        a_relays.iter().any(|r| r.node_id == node_relay.node_id_str()),
        "Peer A must discover Server R's group-scoped relay"
    );

    node_a.mesh_node().sync_authorizations().await.unwrap();
    node_b.mesh_node().sync_authorizations().await.unwrap();

    // Real P2P QUIC ping between A and B relayed strictly through Server R's astmora-node Relay!
    let ping = node_a
        .mesh_node()
        .ping(node_b.node_id())
        .await
        .expect("P2P ping relayed through astmora-node embedded relay");
    assert!(
        matches!(&ping.path_kind, PathKind::Relay(u) if u.trim_end_matches('/') == relay_r_url_str.trim_end_matches('/')),
        "expected traffic relayed via Server R ({relay_r_url_str}), got {:?}",
        ping.path_kind
    );

    // 3. Two unrelated strangers S1 & S2 (in their OWN separate Mesh group MG-OTHER-GROUP-02,
    //    NOT in MG-RELAY-FLEET-01) must NOT see Server R in list_relays AND must NOT be able
    //    to freeload traffic through Server R's private group-scoped relay!
    hub.store()
        .ensure_bootstrap_mesh_group("Other Group", "MG-OTHER-GROUP-02", Utc::now())
        .await
        .unwrap();
    let home_stranger_2 = TempDir::new().unwrap();

    let mut cfg_s1 = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_s1.hub_key = Some("fleet-secret".into());
    cfg_s1.name = Some("stranger-s1".into());
    cfg_s1.home = Some(home_stranger.path().to_path_buf());
    cfg_s1.join_codes = vec!["MG-OTHER-GROUP-02".into()];
    cfg_s1.force_relay_only = true;
    cfg_s1.relay_url = Some(relay_r_url.clone());

    let mut cfg_s2 = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_s2.hub_key = Some("fleet-secret".into());
    cfg_s2.name = Some("stranger-s2".into());
    cfg_s2.home = Some(home_stranger_2.path().to_path_buf());
    cfg_s2.join_codes = vec!["MG-OTHER-GROUP-02".into()];
    cfg_s2.force_relay_only = true;
    cfg_s2.relay_url = Some(relay_r_url.clone());

    let (node_s1, node_s2) = tokio::join!(start_node(cfg_s1), start_node(cfg_s2));
    let node_s1 = node_s1.expect("start stranger S1");
    let node_s2 = node_s2.expect("start stranger S2");

    let s1_relays = node_s1.hub_client().list_relays().await.unwrap().relays;
    assert!(
        !s1_relays.iter().any(|r| r.node_id == node_relay.node_id_str()),
        "Stranger S1 must NOT see Server R's group-scoped relay in /api/v1/relays"
    );
    node_s1.mesh_node().sync_authorizations().await.unwrap();
    node_s2.mesh_node().sync_authorizations().await.unwrap();

    // Even though S1 and S2 are in the same group (MG-OTHER-GROUP-02), Server R's
    // NodeRelayAccessControl rejects their /relay WebSocket connections so traffic CANNOT pass!
    let freeload_attempt = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        node_s1.mesh_node().ping(node_s2.node_id()),
    )
    .await;
    assert!(
        !matches!(freeload_attempt, Ok(Ok(_))),
        "Strangers outside MG-RELAY-FLEET-01 must NEVER be able to relay traffic through Server R's private relay, got: {freeload_attempt:?}"
    );

    // 4. Clean shutdown of Server R removes it from Hub's relay directory!
    let relay_r_id = node_relay.node_id_str();
    node_relay.shutdown().await;
    let relays_after = node_a.hub_client().list_relays().await.unwrap().relays;
    assert!(
        !relays_after.iter().any(|r| r.node_id == relay_r_id),
        "Shutting down Server R must remove it from Hub's active relay list"
    );

    node_s2.shutdown().await;
    node_s1.shutdown().await;
    node_b.shutdown().await;
    node_a.shutdown().await;
    hub.shutdown().await;
}

#[tokio::test]
async fn lightweight_node_joins_registered_account_group_via_fixed_invite_code() {
    use astmora_mesh::{
        identity::DeviceKeypair,
        proto::{DeviceCapabilitiesDto, RegisterDeviceRequest},
        HubClient,
    };

    let hub = start_test_hub().await;

    // 1. User registers a password account on Hub -> automatically gets 1 account group with fixed MG-... code!
    let owner_kp = DeviceKeypair::generate("owner-laptop");
    let owner_client = HubClient::new(hub.http_url().clone(), owner_kp.secret_key.clone()).unwrap();
    owner_client.set_access_key(Some("fleet-secret".into()));
    owner_client.register_account("maxen_demo", "pass123456").await.unwrap();
    owner_client
        .register_device(&RegisterDeviceRequest {
            name: "owner-laptop".into(),
            legacy_device_id: None,
            machine_id: None,
            os: "linux".into(),
            arch: "x86_64".into(),
            app_version: "0.1.0".into(),
            capabilities: DeviceCapabilitiesDto::default(),
        })
        .await
        .unwrap();

    let groups = owner_client.list_mesh_groups().await.unwrap().groups;
    assert_eq!(groups.len(), 1);
    let account_group = &groups[0];
    assert!(account_group.is_account_default);
    let account_fixed_code = account_group
        .active_invite
        .as_ref()
        .and_then(|inv| inv.code.clone())
        .expect("account group auto-generates fixed MG-... invite code");
    assert!(account_fixed_code.starts_with("MG-"));

    // 2. An anonymous headless server boots with `--join-code <account's MG-... code>`!
    let home_srv = TempDir::new().unwrap();
    let mut cfg_srv = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_srv.hub_key = Some("fleet-secret".into());
    cfg_srv.name = Some("headless-vps-01".into());
    cfg_srv.home = Some(home_srv.path().to_path_buf());
    cfg_srv.join_codes = vec![account_fixed_code];
    let node_srv = start_node(cfg_srv).await.expect("start server node joining account group");

    assert_eq!(node_srv.joined_groups.len(), 1);
    assert_eq!(node_srv.joined_groups[0].id, account_group.id);
    assert!(
        node_srv.joined_groups[0].active_invite.is_none(),
        "external member server must never see the account owner's invite code"
    );

    // 3. Account owner immediately discovers the joined server!
    let owner_peers = owner_client.list_nodes().await.unwrap().nodes;
    assert!(
        owner_peers.iter().any(|n| n.node_id == node_srv.node_id_str()),
        "account owner must discover server joined via account fixed invite code"
    );

    node_srv.shutdown().await;
    hub.shutdown().await;
}

#[cfg(feature = "port-forward")]
#[tokio::test]
async fn lightweight_node_exit_jump_and_expose_multiplex() {
    use astmora_mesh::{dial_via_mesh_peer, ForwardPurpose};
    use astmora_node::{dial_forwarded_stream, ExposeRule};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let hub = start_test_hub().await;
    hub.store()
        .ensure_bootstrap_mesh_group("Exit Multiplex Group", "MG-EXIT-MUX-01", Utc::now())
        .await
        .expect("bootstrap exit mux group");

    // Local TCP echo service on 127.0.0.1
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let echo_addr = listener.local_addr().unwrap();
    let echo_task = tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 64];
                if let Ok(n) = s.read(&mut buf).await {
                    let _ = s.write_all(&buf[..n]).await;
                }
            });
        }
    });

    let home_exit = TempDir::new().unwrap();
    let mut cfg_exit = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_exit.hub_key = Some("fleet-secret".into());
    cfg_exit.name = Some("exit-mux-node".into());
    cfg_exit.home = Some(home_exit.path().to_path_buf());
    cfg_exit.join_codes = vec!["MG-EXIT-MUX-01".into()];
    cfg_exit.force_relay_only = true;
    cfg_exit.advertise_exit = true;
    cfg_exit.allow_jump_lan = true;
    cfg_exit.advertise_routes = vec!["10.99.0.0/24".into()];
    cfg_exit.expose = vec![ExposeRule::parse(&format!("echo={echo_addr}")).unwrap()];

    let home_client = TempDir::new().unwrap();
    let mut cfg_client = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_client.hub_key = Some("fleet-secret".into());
    cfg_client.name = Some("exit-client".into());
    cfg_client.home = Some(home_client.path().to_path_buf());
    cfg_client.join_codes = vec!["MG-EXIT-MUX-01".into()];
    cfg_client.force_relay_only = true;

    let (node_exit, node_client) = tokio::join!(start_node(cfg_exit), start_node(cfg_client));
    let node_exit = node_exit.expect("start exit node");
    let node_client = node_client.expect("start client node");
    node_exit.mesh_node().sync_authorizations().await.unwrap();
    node_client.mesh_node().sync_authorizations().await.unwrap();

    // 1. Verify capabilities advertised via Hub
    let peers = node_client.hub_client().list_nodes().await.unwrap().nodes;
    let exit_summary = peers
        .iter()
        .find(|n| n.node_id == node_exit.node_id_str())
        .expect("client discovers exit node");
    assert_eq!(
        exit_summary.capabilities.extra.get("advertise_exit"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        exit_summary.capabilities.extra.get("allow_jump_lan"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        exit_summary.capabilities.extra.get("advertise_routes"),
        Some(&serde_json::json!(["10.99.0.0/24"]))
    );

    // 2. Unified Jump forward (0x00 framed header) works to loopback
    let (mut send, mut recv, _) = dial_via_mesh_peer(
        node_client.mesh_node(),
        node_exit.node_id(),
        "127.0.0.1",
        echo_addr.port(),
        ForwardPurpose::Jump,
    )
    .await
    .expect("jump dial should succeed");
    send.write_all(b"ping-jump").await.unwrap();
    let _ = send.finish();
    let mut out = Vec::new();
    let mut buf = [0u8; 64];
    while let Ok(Some(n)) = recv.read(&mut buf).await {
        out.extend_from_slice(&buf[..n]);
    }
    assert_eq!(out, b"ping-jump");

    // 3. Exit mode blocks loopback SSRF even when advertise_exit + allow_jump_lan are true
    let ssrf = dial_via_mesh_peer(
        node_client.mesh_node(),
        node_exit.node_id(),
        "127.0.0.1",
        echo_addr.port(),
        ForwardPurpose::Exit,
    )
    .await;
    assert!(ssrf.is_err(), "Exit mode must reject loopback SSRF");

    // 4. Legacy `--expose` newline-JSON protocol still works on the exact same node!
    let (mut exp_send, mut exp_recv) =
        dial_forwarded_stream(node_client.mesh_node(), node_exit.node_id(), "echo")
            .await
            .expect("legacy --expose dial should still work");
    exp_send.write_all(b"ping-expose").await.unwrap();
    let _ = exp_send.finish();
    let mut exp_out = Vec::new();
    exp_recv.read_to_end(&mut exp_out).await.unwrap();
    assert_eq!(exp_out, b"ping-expose");

    echo_task.abort();
    node_client.shutdown().await;
    node_exit.shutdown().await;
    hub.shutdown().await;
}

#[cfg(all(feature = "ingress", feature = "relay"))]
#[tokio::test]
async fn wildcard_domain_ingress_routes_https_over_mesh_and_enforces_guards() {
    use astmora_mesh::proto::{
        CreateDomainRouteRequest, DomainRouteTargetKind, UpdateDomainRouteRequest,
    };
    use astmora_node::NodeIngressConfig;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let hub = start_test_hub().await;
    hub.store()
        .ensure_bootstrap_mesh_group("Ingress Fleet", "MG-INGRESS-E2E-01", Utc::now())
        .await
        .unwrap();

    // 1. Local target HTTP server simulating a home NAS / web app behind NAT.
    let app_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let app_port = app_listener.local_addr().unwrap().port();
    let app_task = tokio::spawn(async move {
        while let Ok((mut sock, _)) = app_listener.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req_text = String::from_utf8_lossy(&buf[..n]);
                let fwd_host = req_text
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("x-forwarded-host:"))
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                let fwd_proto = req_text
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("x-forwarded-proto:"))
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                let hub_key = req_text
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("x-astmora-hub-key:"))
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                let spoofed_ingress = req_text
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("x-astmora-ingress-"))
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                let body = format!(
                    "hello-from-home-nas|{fwd_host}|{fwd_proto}|{hub_key}|{spoofed_ingress}"
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    // 2. Generate a self-signed wildcard `*.astmora.ai` cert+key into a temp dir.
    let cert_dir = TempDir::new().unwrap();
    let cert_key = rcgen::generate_simple_self_signed(vec!["*.astmora.ai".to_owned()]).unwrap();
    let cert_path = cert_dir.path().join("fullchain.pem");
    let key_path = cert_dir.path().join("privkey.pem");
    std::fs::write(&cert_path, cert_key.cert.pem()).unwrap();
    std::fs::write(&key_path, cert_key.signing_key.serialize_pem()).unwrap();

    // 3. Start target node (home-server) + edge ingress node (edge-184) in the same Mesh group.
    let home_target = TempDir::new().unwrap();
    let home_edge = TempDir::new().unwrap();

    let mut cfg_target = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_target.hub_key = Some("fleet-secret".into());
    cfg_target.name = Some("home-nas".into());
    cfg_target.home = Some(home_target.path().to_path_buf());
    cfg_target.join_codes = vec!["MG-INGRESS-E2E-01".into()];
    cfg_target.allow_jump_lan = true;

    let mut cfg_edge = NodeRunConfig::minimal(hub.http_url().clone());
    cfg_edge.hub_key = Some("fleet-secret".into());
    cfg_edge.name = Some("edge-184".into());
    cfg_edge.home = Some(home_edge.path().to_path_buf());
    cfg_edge.join_codes = vec!["MG-INGRESS-E2E-01".into()];
    cfg_edge.ingress = Some(NodeIngressConfig {
        domain_base: "astmora.ai".to_owned(),
        https_bind: "127.0.0.1:0".parse().unwrap(),
        http_bind: Some("127.0.0.1:0".parse().unwrap()),
        cert_path: cert_path.clone(),
        key_path: key_path.clone(),
        site_dir: None,
        acme_webroot: None,
        acme_proxy_upstream: None,
    });

    let (node_target, node_edge) = tokio::join!(start_node(cfg_target), start_node(cfg_edge));
    let node_target = node_target.expect("start target node");
    let node_edge = node_edge.expect("start edge ingress node");
    node_target.mesh_node().sync_authorizations().await.unwrap();
    node_edge.mesh_node().sync_authorizations().await.unwrap();

    let ingress = node_edge.ingress.as_ref().expect("ingress running");
    let https_addr = ingress.https_addr();
    let http_addr = ingress.http_addr().expect("http redirect running");

    // 4. Hub guards: reserved slug & protected daemon port 8000 must be rejected.
    let reserved_err = node_target
        .hub_client()
        .create_domain_route(&CreateDomainRouteRequest {
            slug: "admin".into(),
            node_id: node_target.node_id_str(),
            target_kind: DomainRouteTargetKind::HttpPort,
            target_host: Some("127.0.0.1".into()),
            target_port: Some(app_port),
            target_tls: false,
            enabled: true,
        })
        .await;
    assert!(reserved_err.is_err(), "reserved slug 'admin' must be rejected");

    let protected_port_err = node_target
        .hub_client()
        .create_domain_route(&CreateDomainRouteRequest {
            slug: "badport".into(),
            node_id: node_target.node_id_str(),
            target_kind: DomainRouteTargetKind::HttpPort,
            target_host: Some("127.0.0.1".into()),
            target_port: Some(8000),
            target_tls: false,
            enabled: true,
        })
        .await;
    assert!(
        protected_port_err.is_err(),
        "protected management port 8000 must be rejected"
    );

    // 5. Register `nas.astmora.ai -> home-nas:<app_port>` (starts disabled -> 404).
    let created = node_target
        .hub_client()
        .create_domain_route(&CreateDomainRouteRequest {
            slug: "nas".into(),
            node_id: node_target.node_id_str(),
            target_kind: DomainRouteTargetKind::HttpPort,
            target_host: Some("127.0.0.1".into()),
            target_port: Some(app_port),
            target_tls: false,
            enabled: false,
        })
        .await
        .expect("create domain route");
    assert_eq!(created.fqdn, "nas.astmora.ai");
    assert!(!created.enabled);

    let https_client = reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .resolve("nas.astmora.ai", https_addr)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    // HTTP -> HTTPS 301 redirect check.
    let http_client = reqwest::Client::builder()
        .resolve("nas.astmora.ai", http_addr)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let redir = http_client
        .get(format!("http://nas.astmora.ai:{}/hello?x=1", http_addr.port()))
        .send()
        .await
        .unwrap();
    assert_eq!(redir.status(), reqwest::StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        redir.headers().get("location").unwrap().to_str().unwrap(),
        "https://nas.astmora.ai/hello?x=1"
    );

    // Disabled route returns 404.
    let resp_disabled = https_client
        .get(format!("https://nas.astmora.ai:{}/", https_addr.port()))
        .send()
        .await
        .unwrap();
    assert_eq!(resp_disabled.status(), reqwest::StatusCode::NOT_FOUND);

    // Enable route and wait for negative cache (2s) to expire.
    let enabled_route = node_target
        .hub_client()
        .update_domain_route(
            &created.id,
            &UpdateDomainRouteRequest {
                enabled: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(enabled_route.enabled);
    tokio::time::sleep(std::time::Duration::from_millis(2200)).await;

    // Real HTTPS -> Edge Ingress -> Mesh QUIC -> home-nas local HTTP server!
    let resp_ok = https_client
        .get(format!("https://nas.astmora.ai:{}/", https_addr.port()))
        .header("X-Astmora-Hub-Key", "secret-pass-through")
        .header("X-Astmora-Ingress-Spoof", "must-strip")
        .send()
        .await
        .unwrap();
    assert_eq!(resp_ok.status(), reqwest::StatusCode::OK);
    let body = resp_ok.text().await.unwrap();
    assert!(
        body.contains("hello-from-home-nas"),
        "expected proxied upstream response, got: {body}"
    );
    assert!(
        body.to_ascii_lowercase().contains("nas.astmora.ai"),
        "expected X-Forwarded-Host header, got: {body}"
    );
    assert!(
        body.to_ascii_lowercase().contains("https"),
        "expected X-Forwarded-Proto header, got: {body}"
    );
    assert!(
        body.contains("secret-pass-through"),
        "expected X-Astmora-Hub-Key auth header to pass through, got: {body}"
    );
    assert!(
        !body.contains("must-strip"),
        "expected spoofed X-Astmora-Ingress-* header to be stripped, got: {body}"
    );

    // Clean up.
    node_target
        .hub_client()
        .delete_domain_route(&created.id)
        .await
        .unwrap();
    app_task.abort();
    node_edge.shutdown().await;
    node_target.shutdown().await;
    hub.shutdown().await;
}
