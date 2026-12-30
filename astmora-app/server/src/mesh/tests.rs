use super::*;
use crate::domain::{open_shared_sqlite, DataPaths};
use std::collections::BTreeMap;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn test_manager() -> (MeshManager, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join(".data");
    let paths = DataPaths::new(data_dir.clone(), data_dir.join("test.db"));
    let shared = open_shared_sqlite(paths.db_path()).unwrap();
    let store = ConfigStore::from_shared(shared).unwrap();
    let manager = MeshManager::new(store, dir.path().join(".astmora"));
    (manager, dir)
}

fn node_summary(node_id: &str, workspace: Option<&str>) -> NodeSummary {
    let mut extra = BTreeMap::new();
    if let Some(ws) = workspace {
        extra.insert("workspace".to_owned(), json!(ws));
    }
    NodeSummary {
        node_id: node_id.to_owned(),
        account_id: "acct".to_owned(),
        account_handle: None,
        account_display_name: None,
        account_avatar_url: None,
        name: node_id.to_owned(),
        mesh_ip: None,
        mesh_domain: None,
        direct_addrs: Vec::new(),
        relay_url: None,
        os: "linux".to_owned(),
        arch: "x86_64".to_owned(),
        online: true,
        last_seen_at: String::new(),
        capabilities: DeviceCapabilitiesDto {
            hands: false,
            full_disk: false,
            acp_agents: Vec::new(),
            extra,
        },
        relation: PeerRelation::SelfAccount,
        scopes: vec![SCOPE_WORKBENCH.to_owned()],
        mesh_group_ids: Vec::new(),
    }
}

fn sample_turn_request() -> AcpTurnRequest {
    serde_json::from_value(json!({
        "agent_id": "agent",
        "window_id": "win",
        "acp_agent": "claude",
        "cwd": "/tmp",
        "prompt": "hi",
        "bootstrap_prompt": null,
        "images": [],
        "existing_session_id": null,
        "read_only": false,
        "remote_hands_only": false,
        "acp_mode": null,
        "acp_model": null,
        "mcp_servers": [],
    }))
    .unwrap()
}

async fn spawn_stub_http(raw_response: String) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let _ = sock.write_all(raw_response.as_bytes()).await;
            let _ = sock.flush().await;
            let _ = sock.shutdown().await;
        }
    });
    format!("http://{addr}")
}

struct StalledSink;

impl Sink<WsMessage> for StalledSink {
    type Error = std::io::Error;

    fn poll_ready(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Result<(), Self::Error>> {
        Poll::Pending
    }

    fn start_send(self: Pin<&mut Self>, _item: WsMessage) -> Result<(), Self::Error> {
        Ok(())
    }

    fn poll_flush(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Result<(), Self::Error>> {
        Poll::Pending
    }

    fn poll_close(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Result<(), Self::Error>> {
        Poll::Pending
    }
}

#[test]
fn validate_rpc_path_segment_accepts_safe_ids() {
    assert_eq!(
        validate_rpc_path_segment(" claude-code ", "ACP 代理 ID").unwrap(),
        "claude-code"
    );
    assert_eq!(
        validate_rpc_path_segment("agent_1.2", "ACP 代理 ID").unwrap(),
        "agent_1.2"
    );
}

#[test]
fn validate_rpc_path_segment_rejects_injection_and_traversal() {
    for bad in [
        "..",
        ".",
        "../etc/passwd",
        "a/b",
        "a\\b",
        "a?b=1",
        "a#frag",
        "a%2fb",
        "a b",
        "a\nb",
    ] {
        assert!(
            validate_rpc_path_segment(bad, "ACP 代理 ID").is_err(),
            "expected rejection for {bad:?}"
        );
    }
}

#[test]
fn validate_rpc_path_segment_rejects_empty_and_overlong() {
    assert!(validate_rpc_path_segment("   ", "ACP 代理 ID").is_err());
    let long = "a".repeat(129);
    assert!(validate_rpc_path_segment(&long, "ACP 代理 ID").is_err());
    assert!(validate_rpc_path_segment(&"a".repeat(128), "ACP 代理 ID").is_ok());
}

#[test]
fn mcp_rejects_loopback_metadata_and_wildcard_hosts() {
    for url in [
        "http://127.0.0.1:8000/api/mcp",
        "http://127.9.9.9:8000/api/mcp",
        "http://localhost:8000/api/mcp",
        "http://LOCALHOST.:8000/api/mcp",
        "http://foo.localhost:8000/api/mcp",
        "http://[::1]:8000/api/mcp",
        "http://0.0.0.0:8000/api/mcp",
        "http://[::]:8000/api/mcp",
        "http://169.254.169.254/latest/meta-data",
        "http://[fe80::1]:8000/api/mcp",
        "http://[::ffff:127.0.0.1]:8000/api/mcp",
        "http://[::ffff:169.254.169.254]/latest",
    ] {
        let srv = AcpMcpServer::http("mcp", url, None);
        assert!(
            !is_remote_reachable_mcp_server(&srv),
            "expected reject: {url}"
        );
    }
}

#[test]
fn mcp_rejects_non_http_and_userinfo() {
    let stdio = AcpMcpServer::stdio("local", "python3", vec![], vec![]);
    assert!(!is_remote_reachable_mcp_server(&stdio));
    for url in [
        "ftp://10.0.0.5/api/mcp",
        "file:///etc/passwd",
        "http://user:pass@10.0.0.5/api/mcp",
        "not a url",
    ] {
        let srv = AcpMcpServer::http("mcp", url, None);
        assert!(
            !is_remote_reachable_mcp_server(&srv),
            "expected reject: {url}"
        );
    }
}

#[test]
fn mcp_allows_lan_and_public_hosts() {
    for url in [
        "http://10.0.0.6:8000/api/mcp/demo-agent",
        "http://192.168.1.110:8000/api/mcp",
        "http://172.16.5.4:8000/api/mcp",
        "https://mcp.example.com/api/mcp",
        "http://[fd00::1]:8000/api/mcp",
    ] {
        let srv = AcpMcpServer::http("mcp", url, Some("tok".into()));
        assert!(
            is_remote_reachable_mcp_server(&srv),
            "expected allow: {url}"
        );
    }
}

#[test]
fn validate_mesh_hub_url_allows_loopback_and_lan() {
    for url in [
        "http://127.0.0.1:16990",
        "http://localhost:16990",
        "http://[::1]:16990",
        "http://10.0.0.6:16990",
        "https://hub.example.com",
    ] {
        assert!(validate_mesh_hub_url(url).is_ok(), "expected allow: {url}");
    }
}

#[test]
fn validate_mesh_hub_url_rejects_wildcard_link_local_and_metadata() {
    for url in [
        "http://0.0.0.0:16990",
        "http://[::]:16990",
        "http://169.254.169.254",
        "http://[fe80::1]:16990",
        "http://[::ffff:0.0.0.0]:16990",
        "http://[::ffff:169.254.169.254]:16990",
    ] {
        assert!(
            validate_mesh_hub_url(url).is_err(),
            "expected reject: {url}"
        );
    }
}

#[test]
fn validate_mesh_hub_url_rejects_shape_and_userinfo() {
    for url in [
        "",
        "   ",
        "ftp://hub.example.com",
        "http://user:pass@hub.example.com",
        "http://hub.example.com?x=1",
        "http://hub.example.com#frag",
        "http://hub.example.com/\n/",
    ] {
        assert!(
            validate_mesh_hub_url(url).is_err(),
            "expected reject: {url:?}"
        );
    }
    let long = format!("http://{}.example.com", "a".repeat(600));
    assert!(validate_mesh_hub_url(&long).is_err());
}

#[tokio::test]
async fn read_bounded_response_text_reads_small_body() {
    let base = spawn_stub_http(
        "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".to_owned(),
    )
    .await;
    let resp = reqwest::Client::new().get(&base).send().await.unwrap();
    assert_eq!(
        read_bounded_response_text(resp, 1024).await.unwrap(),
        "hello"
    );
}

#[tokio::test]
async fn read_bounded_response_text_rejects_declared_oversize() {
    let base = spawn_stub_http(
        "HTTP/1.1 200 OK\r\nContent-Length: 4096\r\nConnection: close\r\n\r\n".to_owned(),
    )
    .await;
    let resp = reqwest::Client::new().get(&base).send().await.unwrap();
    let err = read_bounded_response_text(resp, 16).await.unwrap_err();
    assert!(
        err.contains("过大") || err.contains("上限"),
        "unexpected: {err}"
    );
}

#[tokio::test]
async fn read_bounded_response_text_rejects_streamed_oversize() {
    let body = "x".repeat(64);
    let raw = format!(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n40\r\n{body}\r\n0\r\n\r\n"
    );
    let base = spawn_stub_http(raw).await;
    let resp = reqwest::Client::new().get(&base).send().await.unwrap();
    let err = read_bounded_response_text(resp, 16).await.unwrap_err();
    assert!(err.contains("上限"), "unexpected: {err}");
}

#[tokio::test]
async fn mesh_http_client_does_not_follow_redirects() {
    let (manager, _dir) = test_manager();
    let followed = spawn_stub_http(
        "HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nfollowed".to_owned(),
    )
    .await;
    let redirect = spawn_stub_http(format!(
        "HTTP/1.1 302 Found\r\nLocation: {followed}/next\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnope"
    ))
    .await;
    let resp = manager.http.get(&redirect).send().await.unwrap();
    assert_eq!(resp.status().as_u16(), 302);
    assert_eq!(
        read_bounded_response_text(resp, MAX_MESH_RPC_RESPONSE_BYTES)
            .await
            .unwrap(),
        "nope"
    );
}

#[tokio::test]
async fn connect_anonymous_is_disabled_and_never_mutates_state() {
    let (manager, _dir) = test_manager();
    {
        let mut guard = manager.inner.lock().await;
        guard.persisted.hub_url = "http://127.0.0.1:16990".to_owned();
        guard.persisted.account_id = Some("acct".to_owned());
        guard.persisted.account_handle = Some("handle".to_owned());
        guard.persisted.session_token = Some("tok".to_owned());
        guard.persisted.enabled = true;
        manager.save_persisted(&guard.persisted);
    }
    let err = manager
        .connect_anonymous(Some("http://127.0.0.1:16990".to_owned()), None, None)
        .await
        .unwrap_err();
    assert!(
        err.contains("已关闭") || err.contains("登录"),
        "unexpected: {err}"
    );
    let guard = manager.inner.lock().await;
    assert_eq!(guard.persisted.session_token.as_deref(), Some("tok"));
    assert_eq!(guard.persisted.account_id.as_deref(), Some("acct"));
    assert_eq!(guard.persisted.account_handle.as_deref(), Some("handle"));
    assert!(!guard.persisted.anonymous);
    assert!(guard.persisted.enabled);
    assert_eq!(guard.persisted.hub_url, "http://127.0.0.1:16990");
}

#[tokio::test]
async fn fresh_start_if_configured_stays_standalone_without_auto_enroll() {
    let (manager, _dir) = test_manager();
    {
        let mut guard = manager.inner.lock().await;
        guard.persisted.hub_url = "http://127.0.0.1:16990".to_owned();
        guard.persisted.enabled = false;
        guard.persisted.anonymous = false;
        guard.persisted.session_token = None;
        guard.persisted.account_handle = None;
        manager.save_persisted(&guard.persisted);
    }
    manager
        .start_if_configured_with_backoff(Duration::from_millis(10), Duration::from_millis(20))
        .await;
    let status = manager.status_view().await;
    assert_eq!(status.status, "disabled");
    assert_eq!(status.auth_mode, "none");
}

#[test]
fn extract_handle_from_account_group_name_parses_fullwidth_and_ascii() {
    assert_eq!(
        lifecycle::extract_handle_from_account_group_name("我的设备（@maxenlin@qq.com）").as_deref(),
        Some("maxenlin@qq.com")
    );
    assert_eq!(
        lifecycle::extract_handle_from_account_group_name("我的设备 (@alice)").as_deref(),
        Some("alice")
    );
    assert_eq!(
        lifecycle::extract_handle_from_account_group_name("我的设备（@anon_1234）"),
        None
    );
}

#[tokio::test]
async fn hub_logout_clears_peer_cache_but_keeps_self_node_id() {
    let (manager, _dir) = test_manager();
    {
        let mut cache = manager.peer_cache.write().unwrap();
        cache.nodes.push(node_summary("node-a", Some("/ws")));
        cache
            .workspaces
            .insert("node-a".to_owned(), "/ws".to_owned());
        cache.acp_agents.insert(
            "node-a".to_owned(),
            vec![AcpAgentInfo {
                id: "claude".to_owned(),
                name: "claude".to_owned(),
                available: true,
                modes: Vec::new(),
                models: Vec::new(),
                current_mode: None,
                current_model: None,
            }],
        );
    }
    manager.hub_logout().await.unwrap();
    let cache = manager.peer_cache.read().unwrap();
    assert!(cache.nodes.is_empty());
    assert!(cache.acp_agents.is_empty());
    assert!(cache.workspaces.is_empty());
    assert!(!cache.self_node_id.is_empty());
}

#[test]
fn update_cached_nodes_prunes_stale_entries() {
    let (manager, _dir) = test_manager();
    {
        let mut cache = manager.peer_cache.write().unwrap();
        cache
            .workspaces
            .insert("ghost".to_owned(), "/old".to_owned());
        cache.acp_agents.insert("ghost".to_owned(), Vec::new());
        cache
            .workspaces
            .insert("node-a".to_owned(), "/stale".to_owned());
    }
    manager.update_cached_nodes(&[node_summary("node-a", Some("/fresh"))]);
    let cache = manager.peer_cache.read().unwrap();
    assert_eq!(cache.nodes.len(), 1);
    assert!(!cache.workspaces.contains_key("ghost"));
    assert!(!cache.acp_agents.contains_key("ghost"));
    assert_eq!(
        cache.workspaces.get("node-a").map(String::as_str),
        Some("/stale")
    );
}

#[tokio::test]
async fn probe_remote_acp_agent_rejects_injected_agent_id() {
    let (manager, _dir) = test_manager();
    let err = manager
        .probe_remote_acp_agent("node-a", "../../etc/passwd", false)
        .await
        .unwrap_err();
    assert!(err.contains("非法"), "unexpected: {err}");
}

#[tokio::test]
async fn run_remote_acp_turn_returns_stopped_when_pre_cancelled() {
    let (manager, _dir) = test_manager();
    let (_tx, mut rx) = watch::channel(true);
    let err = manager
        .run_remote_acp_turn("node-a", sample_turn_request(), None, Some(&mut rx))
        .await
        .unwrap_err();
    assert!(matches!(err, AcpError::Stopped));
}

#[tokio::test]
async fn run_remote_acp_turn_fails_fast_without_node() {
    let (manager, _dir) = test_manager();
    let err = manager
        .run_remote_acp_turn("node-a", sample_turn_request(), None, None)
        .await
        .unwrap_err();
    assert!(matches!(err, AcpError::Unavailable(_)));
}

#[tokio::test]
async fn node_lock_does_not_block_status_view() {
    let (manager, _dir) = test_manager();
    let _slot = manager.node.read().await;
    let view = tokio::time::timeout(Duration::from_secs(2), manager.status_view()).await;
    assert!(
        view.is_ok(),
        "status_view must not wait on the Mesh node lock"
    );
}

#[tokio::test(start_paused = true)]
async fn control_frame_send_times_out_on_stalled_sink() {
    let mut sink = StalledSink;
    assert!(!send_control_frame(&mut sink, WsMessage::Text("cancel".into())).await);
    close_control_stream(&mut sink).await;
}

#[tokio::test(start_paused = true)]
async fn ws_connect_times_out_against_stalled_listener() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((sock, _)) = listener.accept().await {
            held.push(sock);
        }
    });
    let url = format!("ws://{addr}/api/mesh/rpc/acp/turn/ws");
    let res = tokio::time::timeout(
        MESH_ACP_WS_CONNECT_TIMEOUT,
        tokio_tungstenite::connect_async(&url),
    )
    .await;
    assert!(
        res.is_err(),
        "stalled WS upgrade must hit the connect timeout"
    );
}

#[test]
fn ephemeral_home_and_loopback_hub_guards_classify_correctly() {
    assert!(is_ephemeral_home(Path::new("/tmp/ast70-home")));
    assert!(is_ephemeral_home(Path::new("/a/b/e2e/.fixture/home")));
    assert!(!is_ephemeral_home(Path::new("/home/maxen/.astmora")));

    assert!(is_loopback_hub_url("http://127.0.0.1:16990"));
    assert!(is_loopback_hub_url("http://localhost:16990"));
    assert!(is_loopback_hub_url("http://[::1]:16990"));
    assert!(!is_loopback_hub_url("http://144.225.124.184:16990"));
    assert!(!is_loopback_hub_url(""));
}

#[test]
fn mesh_group_qr_uri_builds_and_roundtrips() {
    let (uri, svg) = build_mesh_group_invite_qr("http://144.225.124.184:16990/", "mg-ab12-cd34-ef56")
        .expect("build qr");
    assert!(uri.starts_with("astmora://mesh-group?"));
    assert!(svg.contains("<svg"));

    let (code, hub) = parse_mesh_group_join_input(&uri).expect("parse uri");
    assert_eq!(code, "MG-AB12-CD34-EF56");
    assert_eq!(hub.as_deref(), Some("http://144.225.124.184:16990"));

    let (bare_code, bare_hub) =
        parse_mesh_group_join_input("  mg-9999-aaaa-bbbb  ").expect("parse bare code");
    assert_eq!(bare_code, "MG-9999-AAAA-BBBB");
    assert_eq!(bare_hub, None);
}

#[test]
fn validate_mesh_hub_url_rejects_metadata_hosts_multicast_broadcast_and_whitespace() {
    for url in [
        "http://metadata.google.internal",
        "http://metadata.google.internal./computeMetadata/v1/",
        "https://metadata.goog/computeMetadata",
        "http://255.255.255.255:16990",
        "http://224.0.0.1:16990",
        "http://[ff02::1]:16990",
        "http://[::ffff:255.255.255.255]:16990",
        "http://[::ffff:224.0.0.1]:16990",
        "http://hub.example.com /path",
    ] {
        assert!(
            validate_mesh_hub_url(url).is_err(),
            "expected reject: {url:?}"
        );
    }
}

#[tokio::test]
async fn hub_logout_clears_mesh_ip_catalogs_exit_suppressed_and_control_state() {
    let (manager, _dir) = test_manager();
    {
        let mut guard = manager.inner.lock().await;
        guard.persisted.last_mesh_ip = Some("10.123.45.9".to_owned());
        guard.persisted.tun_enabled_by_exit = true;
        guard.mesh_ip = Some("10.123.45.9".to_owned());
    }
    manager.exit_suppressed.store(true, Ordering::Relaxed);
    manager.set_compute_catalogs(vec![json!({ "node_id": "peer-1" })]);
    manager
        .control_consent
        .state
        .lock()
        .unwrap()
        .session_allowed
        .insert("peer-1".to_owned());
    manager
        .standalone_control
        .set_hub_signing_key(Some(DeviceKeypair::generate("hub").node_id()));

    manager.hub_logout().await.unwrap();

    let guard = manager.inner.lock().await;
    assert!(guard.persisted.last_mesh_ip.is_none());
    assert!(!guard.persisted.tun_enabled_by_exit);
    assert!(guard.mesh_ip.is_none());
    assert!(!manager.exit_suppressed.load(Ordering::Relaxed));
    assert!(manager.compute_catalogs().is_none());
    assert!(manager.list_session_control_peers().is_empty());
    assert!(manager
        .standalone_control
        .hub_signing_key
        .read()
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn hub_unbind_account_fails_explicitly_when_disconnected() {
    let (manager, _dir) = test_manager();
    let err = manager.hub_unbind_account().await.unwrap_err();
    assert!(err.contains("尚未连接"), "unexpected: {err}");
}

#[tokio::test]
async fn update_exit_network_rejects_tun_exit_when_disconnected_and_sys_proxy_conflict() {
    let (manager, _dir) = test_manager();
    let err = manager
        .update_exit_network(ExitNetworkPatch {
            tun_exit_enabled: Some(true),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(
        err.contains("尚未连接")
            || err.contains("不支持")
            || err.contains("CAP_NET_ADMIN")
            || err.contains("Root"),
        "unexpected: {err}"
    );

    // Even if tun_exit_enabled is already persisted on, asking to enable system proxy
    // without turning TUN exit off must return an explicit error.
    manager.network.set_tun_exit_enabled_persisted(true);
    let err = manager
        .update_exit_network(ExitNetworkPatch {
            system_proxy_enabled: Some(true),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(
        err.contains("TUN") || err.contains("先关闭"),
        "unexpected: {err}"
    );
}

#[tokio::test]
async fn record_self_mesh_ip_detects_change_and_persists_last_mesh_ip() {
    let (manager, _dir) = test_manager();
    assert!(!manager.record_self_mesh_ip("10.123.45.2".to_owned()).await);
    assert_eq!(
        manager.inner.lock().await.persisted.last_mesh_ip.as_deref(),
        Some("10.123.45.2")
    );
    assert!(!manager.record_self_mesh_ip("10.123.45.2".to_owned()).await);
    assert!(manager.record_self_mesh_ip("10.123.45.8".to_owned()).await);
    assert_eq!(
        manager.inner.lock().await.persisted.last_mesh_ip.as_deref(),
        Some("10.123.45.8")
    );
}

#[test]
fn canonicalize_underlay_bypass_ips_is_order_independent_and_filters_private() {
    let a = canonicalize_underlay_bypass_ips(
        vec![
            Ipv4Addr::new(72, 249, 200, 130),
            Ipv4Addr::new(47, 106, 71, 234),
            Ipv4Addr::new(144, 225, 124, 184),
            Ipv4Addr::new(192, 168, 31, 1),
        ],
        vec![
            Ipv4Addr::new(198, 104, 117, 214),
            Ipv4Addr::new(10, 0, 0, 5),
            Ipv4Addr::new(47, 106, 71, 234),
            Ipv4Addr::new(1, 2, 3, 4),
        ],
    );
    let b = canonicalize_underlay_bypass_ips(
        vec![
            Ipv4Addr::new(144, 225, 124, 184),
            Ipv4Addr::new(72, 249, 200, 130),
            Ipv4Addr::new(47, 106, 71, 234),
        ],
        vec![
            Ipv4Addr::new(1, 2, 3, 4),
            Ipv4Addr::new(172, 16, 0, 9),
            Ipv4Addr::new(198, 104, 117, 214),
        ],
    );
    assert_eq!(a, b);
    assert_eq!(
        a,
        vec![
            // Hub + Relays sorted first
            Ipv4Addr::new(47, 106, 71, 234),
            Ipv4Addr::new(72, 249, 200, 130),
            Ipv4Addr::new(144, 225, 124, 184),
            // Peer public IPs sorted next (private & duplicates stripped)
            Ipv4Addr::new(1, 2, 3, 4),
            Ipv4Addr::new(198, 104, 117, 214),
        ]
    );
}

#[tokio::test]
async fn start_if_configured_retries_after_transient_failure_and_stops_on_shutdown() {
    let (manager, _dir) = test_manager();
    {
        let mut guard = manager.inner.lock().await;
        guard.persisted.enabled = true;
        guard.persisted.anonymous = false;
        guard.persisted.account_handle = Some("alice".to_owned());
        guard.persisted.session_token = Some("ahub_tok".to_owned());
        guard.persisted.user_disabled = false;
        guard.persisted.hub_url = "http://127.0.0.1:1".to_owned();
        manager.save_persisted(&guard.persisted);
    }

    let mgr_task = manager.clone();
    let handle = tokio::spawn(async move {
        mgr_task
            .start_if_configured_with_backoff(
                Duration::from_millis(20),
                Duration::from_millis(40),
            )
            .await;
    });

    // Allow at least one failed attempt to record error status without exiting permanently.
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(!handle.is_finished(), "startup loop must keep retrying until connected or shut down");
    assert_eq!(manager.status_view().await.status, "error");

    // Shutdown must interrupt the backoff sleep immediately.
    manager.shutdown().await;
    tokio::time::timeout(Duration::from_secs(2), handle)
        .await
        .expect("retry loop should exit promptly on shutdown")
        .expect("retry task should not panic");
}

#[tokio::test]
async fn rename_self_device_offline_persists_keypair_and_sets_pending_sync() {
    let (manager, _dir) = test_manager();

    // Validation rejects empty, control chars, and >64 chars.
    assert!(manager.rename_device(None, "   ").await.is_err());
    assert!(manager.rename_device(None, "bad\nname").await.is_err());
    assert!(manager
        .rename_device(None, &"a".repeat(65))
        .await
        .is_err());

    // Offline self rename succeeds, saves keypair on disk, and marks pending_name_sync.
    let res = manager
        .rename_device(None, "  工作站 4090  ")
        .await
        .expect("offline self rename should succeed");
    assert!(res.is_self);
    assert!(!res.synced_to_hub);
    assert_eq!(res.name, "工作站 4090");
    assert_eq!(manager.device_name().await, "工作站 4090");
    assert_eq!(manager.status_view().await.device_name, "工作站 4090");

    // Keypair on disk must also reflect the updated name.
    let reloaded = astmora_mesh::identity::load_or_create_at(&manager.home)
        .expect("reload saved device keypair");
    assert_eq!(reloaded.name, "工作站 4090");

    // While pending_name_sync is true, a stale Hub name does NOT overwrite the local rename.
    manager.sync_self_name_from_hub("old-hostname").await;
    assert_eq!(manager.device_name().await, "工作站 4090");

    // Once pending_name_sync is cleared, Hub-pushed renames sync cleanly to local identity.
    {
        let mut guard = manager.inner.lock().await;
        guard.persisted.pending_name_sync = false;
    }
    manager.sync_self_name_from_hub("客厅主机").await;
    assert_eq!(manager.device_name().await, "客厅主机");
    let reloaded2 = astmora_mesh::identity::load_or_create_at(&manager.home)
        .expect("reload hub-synced device keypair");
    assert_eq!(reloaded2.name, "客厅主机");
}
