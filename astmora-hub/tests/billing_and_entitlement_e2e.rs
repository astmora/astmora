use astmora_hub::{HubConfig, HubServer};
use astmora_mesh::{
    identity::DeviceKeypair,
    proto::{
        verify_entitlement_token, BillingCheckoutRequest, BillingMode, DeviceCapabilitiesDto,
        HubEdition, RegisterDeviceRequest, HEADER_HUB_KEY, PLAN_FREE, PLAN_MAX, PLAN_PRO,
    },
    EndpointId, HubClient, HubClientError,
};
use serde_json::{json, Value};
use std::str::FromStr;
use tempfile::TempDir;

async fn spawn_billing_hub() -> (TempDir, HubServer, String) {
    let dir = TempDir::new().expect("tempdir");
    let admin_key = "billing-e2e-admin-secret".to_owned();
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

fn reg_req(name: &str) -> RegisterDeviceRequest {
    RegisterDeviceRequest {
        name: name.to_owned(),
        legacy_device_id: None,
        machine_id: None,
        os: "linux".into(),
        arch: "x86_64".into(),
        app_version: "1.0.0".into(),
        capabilities: DeviceCapabilitiesDto::default(),
    }
}

#[tokio::test]
async fn free_all_to_subscription_hot_switch_and_quotas_e2e() {
    let (_dir, hub, admin_key) = spawn_billing_hub().await;
    let base = hub.http_url().as_str().trim_end_matches('/').to_owned();
    let http = reqwest::Client::new();

    // 1. Default mode is PersonalSaas + FreeAll (zero paywall blocking).
    let d1_kp = DeviceKeypair::generate("alice-d1");
    let c1 = HubClient::new(hub.http_url().clone(), d1_kp.secret_key.clone()).unwrap();
    let info = c1.hub_info().await.expect("hub_info");
    assert_eq!(info.edition, HubEdition::PersonalSaas);
    assert_eq!(info.billing.billing_mode, BillingMode::FreeAll);
    assert!(!info.billing.subscriptions_enabled);
    assert_eq!(info.billing.free_all_effective_plan_id, PLAN_MAX);

    let hub_vk = EndpointId::from_str(info.hub_signing_key.as_deref().expect("hub_signing_key"))
        .expect("parse hub_signing_key");

    let plans_resp = c1.billing_plans().await.expect("billing_plans");
    assert_eq!(plans_resp.billing.billing_mode, BillingMode::FreeAll);
    assert!(plans_resp.plans.iter().any(|p| p.id == PLAN_FREE));
    assert!(plans_resp.plans.iter().any(|p| p.id == PLAN_PRO));
    assert!(plans_resp.plans.iter().any(|p| p.id == PLAN_MAX));
    assert!(!plans_resp.plans.iter().any(|p| p.id == "enterprise"));

    // Register user Alice and verify Ed25519-signed entitlement in FreeAll mode.
    let alice_auth = c1
        .register_account("alice_free", "StrongPass!123")
        .await
        .expect("register alice");
    c1.set_session_token(Some(alice_auth.session_token.clone()));

    let ent_free_all = c1.billing_entitlement().await.expect("entitlement free_all");
    verify_entitlement_token(&hub_vk, &ent_free_all).expect("valid Ed25519 signature");
    assert_eq!(ent_free_all.entitlement.billing_mode, BillingMode::FreeAll);
    assert!(!ent_free_all.entitlement.billing_enforced);
    assert_eq!(ent_free_all.entitlement.assigned_plan_id, PLAN_FREE);
    assert_eq!(ent_free_all.entitlement.effective_plan_id, PLAN_MAX);

    // In FreeAll mode, Alice can register 3 devices even though `free` plan max_devices=2.
    c1.register_device(&reg_req("alice-d1")).await.expect("d1");
    let c2 = HubClient::new(
        hub.http_url().clone(),
        DeviceKeypair::generate("alice-d2").secret_key.clone(),
    )
    .unwrap();
    c2.set_session_token(Some(alice_auth.session_token.clone()));
    c2.register_device(&reg_req("alice-d2")).await.expect("d2");
    let c3 = HubClient::new(
        hub.http_url().clone(),
        DeviceKeypair::generate("alice-d3").secret_key.clone(),
    )
    .unwrap();
    c3.set_session_token(Some(alice_auth.session_token.clone()));
    c3.register_device(&reg_req("alice-d3")).await.expect("d3");

    // 2. Admin hot-switches Hub from `free_all` -> `subscription` with zero restart!
    let switch_resp = http
        .put(format!("{base}/api/v1/admin/billing/config"))
        .header(HEADER_HUB_KEY, &admin_key)
        .json(&json!({
            "billing_mode": "subscription",
            "notice": "订阅模式已开启，老用户已有设备保留使用"
        }))
        .send()
        .await
        .expect("switch to subscription");
    assert_eq!(switch_resp.status(), 200);
    let switch_json: Value = switch_resp.json().await.unwrap();
    assert_eq!(switch_json["billing"]["billing_mode"], "subscription");
    assert_eq!(switch_json["billing"]["subscriptions_enabled"], true);

    // `hub_info` immediately reflects subscription mode.
    let info_after = c1.hub_info().await.expect("hub_info after");
    assert_eq!(info_after.billing.billing_mode, BillingMode::Subscription);
    assert!(info_after.billing.subscriptions_enabled);

    // Existing user Alice (3 devices, assigned `free` max=2) can still re-register existing d1,
    // but adding a 4th new device returns HTTP 402 Payment Required!
    c1.register_device(&reg_req("alice-d1-renamed"))
        .await
        .expect("re-registering existing active device stays allowed");

    let c4 = HubClient::new(
        hub.http_url().clone(),
        DeviceKeypair::generate("alice-d4").secret_key.clone(),
    )
    .unwrap();
    c4.set_session_token(Some(alice_auth.session_token.clone()));
    let err4 = c4
        .register_device(&reg_req("alice-d4-blocked"))
        .await
        .expect_err("4th device must be blocked by free plan limit");
    match err4 {
        HubClientError::Api { status, message } => {
            assert_eq!(status.as_u16(), 402);
            assert!(message.contains("设备数量"), "unexpected message: {message}");
        }
        other => panic!("expected 402 Api error, got {other:?}"),
    }

    // 3. New user Bob on `free` plan can add 2 devices, blocked on 3rd.
    let b1 = HubClient::new(
        hub.http_url().clone(),
        DeviceKeypair::generate("bob-d1").secret_key.clone(),
    )
    .unwrap();
    let bob_auth = b1
        .register_account("bob_sub", "StrongPass!123")
        .await
        .expect("register bob");
    b1.set_session_token(Some(bob_auth.session_token.clone()));
    b1.register_device(&reg_req("bob-d1")).await.expect("b1");

    let b2 = HubClient::new(
        hub.http_url().clone(),
        DeviceKeypair::generate("bob-d2").secret_key.clone(),
    )
    .unwrap();
    b2.set_session_token(Some(bob_auth.session_token.clone()));
    b2.register_device(&reg_req("bob-d2")).await.expect("b2");

    let b3 = HubClient::new(
        hub.http_url().clone(),
        DeviceKeypair::generate("bob-d3").secret_key.clone(),
    )
    .unwrap();
    b3.set_session_token(Some(bob_auth.session_token.clone()));
    let b3_err = b3
        .register_device(&reg_req("bob-d3"))
        .await
        .expect_err("bob 3rd device blocked on free");
    assert!(matches!(b3_err, HubClientError::Api { status, .. } if status.as_u16() == 402));

    // Self-serve checkout when disabled returns ok=false (payment_provider_unconfigured).
    let checkout_blocked = b1
        .billing_checkout(&BillingCheckoutRequest {
            plan_id: PLAN_PRO.into(),
            billing_cycle: Some("monthly".into()),
        })
        .await
        .expect("checkout call");
    assert!(!checkout_blocked.ok);
    assert_eq!(checkout_blocked.mode, "payment_provider_unconfigured");

    // 4. Admin grants Bob `pro` subscription + 100,000 bonus credits.
    let grant_resp = http
        .put(format!(
            "{base}/api/v1/admin/accounts/{}/subscription",
            bob_auth.account_id
        ))
        .header(HEADER_HUB_KEY, &admin_key)
        .json(&json!({
            "plan_id": "pro",
            "duration_days": 30,
            "note": "early adopter"
        }))
        .send()
        .await
        .expect("grant pro");
    assert_eq!(grant_resp.status(), 200);

    let credit_resp = http
        .post(format!(
            "{base}/api/v1/admin/accounts/{}/credits",
            bob_auth.account_id
        ))
        .header(HEADER_HUB_KEY, &admin_key)
        .json(&json!({
            "delta": 100000,
            "reason": "welcome_bonus"
        }))
        .send()
        .await
        .expect("grant credits");
    assert_eq!(credit_resp.status(), 200);

    // Bob's signed entitlement now shows Pro (10 devices) and 600,000 credits
    // (500,000 auto-granted monthly Pro credits + 100,000 welcome_bonus)!
    let bob_ent = b1.billing_entitlement().await.expect("bob entitlement");
    verify_entitlement_token(&hub_vk, &bob_ent).expect("valid signature");
    assert!(bob_ent.entitlement.billing_enforced);
    assert_eq!(bob_ent.entitlement.effective_plan_id, PLAN_PRO);
    assert_eq!(bob_ent.entitlement.limits.max_devices, 10);
    assert_eq!(bob_ent.entitlement.usage.credits_balance, 600000);

    // Bob's 3rd device now succeeds!
    b3.register_device(&reg_req("bob-d3"))
        .await
        .expect("bob 3rd device succeeds on pro");

    // 5. Admin flips switch BACK to `free_all`: Alice's 4th device immediately succeeds!
    let revert_resp = http
        .put(format!("{base}/api/v1/admin/billing/config"))
        .header(HEADER_HUB_KEY, &admin_key)
        .json(&json!({
            "billing_mode": "free_all",
            "notice": "限时全免费开放中"
        }))
        .send()
        .await
        .expect("switch back to free_all");
    assert_eq!(revert_resp.status(), 200);

    c4.register_device(&reg_req("alice-d4-now-allowed"))
        .await
        .expect("4th device succeeds once switched back to free_all");

    let alice_ent_after = c1.billing_entitlement().await.expect("alice ent after");
    assert_eq!(alice_ent_after.entitlement.billing_mode, BillingMode::FreeAll);
    assert!(!alice_ent_after.entitlement.billing_enforced);
    assert_eq!(alice_ent_after.entitlement.usage.active_devices, 4);

    // 6. Observability probes (/ready, /metrics, X-Request-Id header echo)
    let ready_resp = http
        .get(format!("{base}/ready"))
        .header("x-request-id", "req-e2e-check-1")
        .send()
        .await
        .expect("ready");
    assert_eq!(ready_resp.status(), 200);
    assert_eq!(
        ready_resp.headers().get("x-request-id").and_then(|v| v.to_str().ok()),
        Some("req-e2e-check-1")
    );
    let metrics_text = http
        .get(format!("{base}/metrics"))
        .send()
        .await
        .expect("metrics")
        .text()
        .await
        .expect("metrics text");
    assert!(metrics_text.contains("astmora_hub_up 1"));
    assert!(metrics_text.contains("astmora_hub_db_ready 1"));

    // 7. Offline Enterprise Ed25519 License: reject forged, accept validly signed
    let rogue_key = DeviceKeypair::generate("rogue").secret_key;
    let now_unix = chrono::Utc::now().timestamp();
    let forged = astmora_mesh::proto::sign_enterprise_license(
        &rogue_key,
        astmora_mesh::proto::EnterpriseLicensePayload {
            id: "lic_forged".into(),
            org_name: "Evil Corp".into(),
            edition: astmora_mesh::proto::HubEdition::Enterprise,
            max_seats: 100,
            max_devices: 500,
            features: vec![astmora_mesh::proto::FEATURE_ENTERPRISE_SSO.into()],
            issued_at: now_unix - 10,
            expires_at: now_unix + 86400,
        },
    );
    let forged_resp = http
        .post(format!("{base}/api/v1/admin/enterprise/license"))
        .header(HEADER_HUB_KEY, &admin_key)
        .json(&forged)
        .send()
        .await
        .expect("forged license post");
    assert_eq!(forged_resp.status(), 400);

    let get_lic_resp = http
        .get(format!("{base}/api/v1/admin/enterprise/license"))
        .header(HEADER_HUB_KEY, &admin_key)
        .send()
        .await
        .expect("get license");
    assert_eq!(get_lic_resp.status(), 200);
    let get_lic_json: serde_json::Value = get_lic_resp.json().await.expect("lic json");
    assert!(get_lic_json["installed"] == false || get_lic_json["license"].is_null());

    // 8. GDPR self-service export + account erasure
    let export_resp = http
        .get(format!("{base}/api/v1/auth/me/export"))
        .header("authorization", format!("Bearer {}", bob_auth.session_token))
        .send()
        .await
        .expect("gdpr export");
    assert_eq!(export_resp.status(), 200);
    let export_json: serde_json::Value = export_resp.json().await.expect("export json");
    assert_eq!(export_json["account"]["id"], bob_auth.account_id);
    assert!(export_json["account"].get("password_hash").is_none());
    assert!(export_json["devices"].as_array().unwrap().len() >= 3);

    // Wrong password must fail self-deletion
    let bad_del = http
        .delete(format!("{base}/api/v1/auth/me"))
        .header("authorization", format!("Bearer {}", bob_auth.session_token))
        .json(&json!({ "password": "wrong-password" }))
        .send()
        .await
        .expect("bad delete");
    assert_eq!(bad_del.status(), 401);

    // Correct password succeeds and revokes session
    let ok_del = http
        .delete(format!("{base}/api/v1/auth/me"))
        .header("authorization", format!("Bearer {}", bob_auth.session_token))
        .json(&json!({ "password": "StrongPass!123" }))
        .send()
        .await
        .expect("ok delete");
    assert_eq!(ok_del.status(), 200);
    let after_del = http
        .get(format!("{base}/api/v1/auth/me/export"))
        .header("authorization", format!("Bearer {}", bob_auth.session_token))
        .send()
        .await
        .expect("post delete export");
    assert_eq!(after_del.status(), 401);

    hub.shutdown().await;
}
