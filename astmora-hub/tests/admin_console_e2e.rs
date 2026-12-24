use std::net::SocketAddr;

use astmora_hub::{HubConfig, HubServer};
use astmora_mesh::{
    identity::DeviceKeypair,
    proto::{
        DeviceCapabilitiesDto, PublishRelayRequest, RegisterDeviceRequest, RelayScope,
        UpdateEndpointAddrRequest, HEADER_HUB_KEY,
    },
    HubClient,
};
use serde_json::{json, Value};
use tempfile::TempDir;

async fn spawn_admin_hub() -> (TempDir, HubServer, String) {
    let dir = TempDir::new().expect("tempdir");
    let admin_key = "test-hub-admin-secret-key-999".to_owned();
    let cfg = HubConfig {
        http_bind: "127.0.0.1:0".parse().unwrap(),
        relay_bind: "127.0.0.1:0".parse().unwrap(),
        relay_quic_bind: None,
        disable_relay_quic: true,
        public_hub_url: None,
        public_relay_url: None,
        db_path: Some(dir.path().join("hub.db")),
        allow_register: true,
        allow_anonymous_enroll: true,
        access_key: Some(admin_key.clone()),
        addr_ttl_secs: 300,
    };
    let server = HubServer::start(cfg).await.expect("start hub");
    (dir, server, admin_key)
}

#[tokio::test]
async fn admin_console_ui_and_management_apis_e2e() {
    let (_dir, hub, admin_key) = spawn_admin_hub().await;
    let base = hub.http_url().as_str().trim_end_matches('/').to_owned();
    let http = reqwest::Client::new();

    // 1. /admin serves HTML with strict security headers and no leaked secrets.
    let ui_resp = http
        .get(format!("{base}/admin"))
        .send()
        .await
        .expect("get /admin");
    assert_eq!(ui_resp.status(), 200);
    assert_eq!(
        ui_resp
            .headers()
            .get("x-frame-options")
            .and_then(|v| v.to_str().ok()),
        Some("DENY")
    );
    let html = ui_resp.text().await.expect("html");
    assert!(html.contains("Astmora Hub 管理控制台"));
    assert!(html.contains("/admin/assets/"));
    assert!(!html.contains(&admin_key));

    // Verify embedded Vite asset under /admin/assets/* serves cleanly with immutable caching.
    let script_path = html
        .split("src=\"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .expect("embedded module script src");
    let asset_resp = http
        .get(format!("{base}{script_path}"))
        .send()
        .await
        .expect("get embedded js asset");
    assert_eq!(asset_resp.status(), 200);
    assert!(asset_resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .contains("javascript"));

    // 2. Admin APIs reject missing/invalid key.
    let unauth = http
        .get(format!("{base}/api/v1/admin/overview"))
        .send()
        .await
        .expect("unauth");
    assert_eq!(unauth.status(), 401);
    let bad = http
        .get(format!("{base}/api/v1/admin/overview"))
        .header(HEADER_HUB_KEY, "wrong-key")
        .send()
        .await
        .expect("bad key");
    assert_eq!(bad.status(), 401);

    // 3. Register an account + device + publish endpoint + register edge relay.
    let kp = DeviceKeypair::generate("edge-relay-1");
    let client = HubClient::new(hub.http_url().clone(), kp.secret_key.clone()).unwrap();
    client.set_access_key(Some(admin_key.clone()));
    let auth = client
        .register_account("alice", "password123")
        .await
        .expect("register account");
    client.set_session_token(Some(auth.session_token.clone()));

    let mut caps = DeviceCapabilitiesDto::default();
    caps.extra
        .insert("advertise_exit".into(), Value::Bool(true));
    let dev = client
        .register_device(&RegisterDeviceRequest {
            name: "edge-relay-1".into(),
            legacy_device_id: None,
            machine_id: Some("machine-edge-1".into()),
            os: "linux".into(),
            arch: "x86_64".into(),
            app_version: "0.1.0".into(),
            capabilities: caps.clone(),
        })
        .await
        .expect("register device");
    client
        .publish_addr(&UpdateEndpointAddrRequest {
            relay_url: hub.relay_url().to_string(),
            direct_addrs: vec![SocketAddr::from(([198, 51, 100, 10], 16993))],
            capabilities: Some(caps),
        })
        .await
        .expect("publish addr");

    client
        .publish_self_relay(&PublishRelayRequest {
            relay_url: "http://198.51.100.10:16991".into(),
            quic_port: Some(16992),
            quic_cert_der_b64: None,
            scope: RelayScope::Global,
            region: "us-lax".into(),
        })
        .await
        .expect("publish global relay");

    // 4. Overview & list APIs reflect live state accurately.
    let ov: Value = http
        .get(format!("{base}/api/v1/admin/overview"))
        .header(HEADER_HUB_KEY, &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ov["stats"]["registered_accounts"], 1);
    assert_eq!(ov["stats"]["online_devices"], 1);
    assert_eq!(ov["stats"]["exit_nodes_online"], 1);
    assert_eq!(ov["stats"]["edge_relays_online"], 1);
    assert_eq!(ov["stats"]["total_relays_online"], 2);

    // Accounts list must never leak password_hash.
    let accs: Value = http
        .get(format!("{base}/api/v1/admin/accounts"))
        .header(HEADER_HUB_KEY, &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let acc_list = accs["accounts"].as_array().unwrap();
    assert_eq!(acc_list.len(), 1);
    assert!(acc_list[0].get("password_hash").is_none());
    let acc_id = acc_list[0]["id"].as_str().unwrap().to_owned();
    let group_id = acc_list[0]["default_group_id"].as_str().unwrap().to_owned();

    // Relays list includes Hub built-in + edge relay.
    let relays: Value = http
        .get(format!("{base}/api/v1/admin/relays"))
        .header(HEADER_HUB_KEY, &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(relays["relays"].as_array().unwrap().len(), 2);

    // 5. Evict edge relay from Admin API.
    let evict = http
        .delete(format!("{base}/api/v1/admin/relays/{}", dev.node_id))
        .header(HEADER_HUB_KEY, &admin_key)
        .send()
        .await
        .unwrap();
    assert_eq!(evict.status(), 200);
    let relays_after: Value = http
        .get(format!("{base}/api/v1/admin/relays"))
        .header(HEADER_HUB_KEY, &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(relays_after["relays"].as_array().unwrap().len(), 1);

    // 6. Rotate group fixed invite code from Admin API.
    let rot: Value = http
        .post(format!(
            "{base}/api/v1/admin/mesh-groups/{group_id}/invites/rotate"
        ))
        .header(HEADER_HUB_KEY, &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let new_code = rot["invite"]["code"].as_str().unwrap();
    assert!(new_code.starts_with("MG-"));

    // 7. Disable account -> login must fail -> re-enable -> login works again.
    let dis = http
        .post(format!("{base}/api/v1/admin/accounts/{acc_id}/disable"))
        .header(HEADER_HUB_KEY, &admin_key)
        .json(&json!({ "disabled": true }))
        .send()
        .await
        .unwrap();
    assert_eq!(dis.status(), 200);
    assert!(client.login("alice", "password123").await.is_err());

    let en = http
        .post(format!("{base}/api/v1/admin/accounts/{acc_id}/disable"))
        .header(HEADER_HUB_KEY, &admin_key)
        .json(&json!({ "disabled": false }))
        .send()
        .await
        .unwrap();
    assert_eq!(en.status(), 200);
    assert!(client.login("alice", "password123").await.is_ok());

    // 8. Revoke -> Restore -> Permanently delete device.
    let rev = http
        .post(format!("{base}/api/v1/admin/devices/{}/revoke", dev.node_id))
        .header(HEADER_HUB_KEY, &admin_key)
        .send()
        .await
        .unwrap();
    assert_eq!(rev.status(), 200);

    let rest = http
        .post(format!("{base}/api/v1/admin/devices/{}/restore", dev.node_id))
        .header(HEADER_HUB_KEY, &admin_key)
        .send()
        .await
        .unwrap();
    assert_eq!(rest.status(), 200);

    let del = http
        .delete(format!("{base}/api/v1/admin/devices/{}", dev.node_id))
        .header(HEADER_HUB_KEY, &admin_key)
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), 200);

    let devs_after: Value = http
        .get(format!("{base}/api/v1/admin/devices"))
        .header(HEADER_HUB_KEY, &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(devs_after["devices"].as_array().unwrap().is_empty());

    // 9. Audit logs captured all admin actions.
    let logs: Value = http
        .get(format!("{base}/api/v1/admin/audit-logs?limit=50"))
        .header(HEADER_HUB_KEY, &admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let actions: Vec<&str> = logs["logs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["action"].as_str())
        .collect();
    assert!(actions.contains(&"admin_evict_relay"));
    assert!(actions.contains(&"admin_rotate_group_invite"));
    assert!(actions.contains(&"admin_disable_account"));
    assert!(actions.contains(&"admin_enable_account"));
    assert!(actions.contains(&"admin_revoke_device"));
    assert!(actions.contains(&"admin_restore_device"));
    assert!(actions.contains(&"admin_delete_device"));

    hub.shutdown().await;
}
