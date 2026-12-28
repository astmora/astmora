use std::sync::{Arc, Mutex};

use astmora_hub::{HubConfig, HubServer};
use astmora_mesh::{
    identity::DeviceKeypair,
    proto::BillingGatewayDto,
    HubClient,
};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, patch, post},
    Json, Router,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;

#[derive(Default, Clone)]
struct MockRouterState {
    admin_token: String,
    provision_calls: Arc<Mutex<Vec<Value>>>,
    patch_calls: Arc<Mutex<Vec<(String, Value)>>>,
}

async fn mock_router_status() -> Json<Value> {
    Json(json!({
        "upstreams": [{"name": "deepseek", "healthy": true}],
        "alerts": [],
        "recommended_tier": "normal",
    }))
}

async fn mock_router_models() -> Json<Value> {
    Json(json!({
        "object": "list",
        "data": [
            {"id": "deepseek-chat"},
            {"id": "claude-sonnet-4"},
        ]
    }))
}

async fn mock_router_provision(
    State(st): State<MockRouterState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    let tok = headers
        .get("x-admin-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if tok != st.admin_token {
        return Err(StatusCode::UNAUTHORIZED);
    }
    st.provision_calls.lock().unwrap().push(body.clone());
    let acct = body
        .get("account_id")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let plain = format!("amk-test-key-for-{acct}");
    Ok(Json(json!({
        "key": {
            "id": 7,
            "key_prefix": &plain[..12],
        },
        "plaintext": plain,
        "created": true,
    })))
}

async fn mock_router_patch(
    State(st): State<MockRouterState>,
    headers: HeaderMap,
    Path(account_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    let tok = headers
        .get("x-admin-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if tok != st.admin_token {
        return Err(StatusCode::UNAUTHORIZED);
    }
    st.patch_calls
        .lock()
        .unwrap()
        .push((account_id, body));
    Ok(Json(json!({ "ok": true, "updated": 1 })))
}

#[tokio::test]
async fn hub_router_gateway_bridge_provision_consume_deplete_and_recover() {
    // 1. Start mock astmora-router
    let mock_state = MockRouterState {
        admin_token: "router-admin-secret".to_owned(),
        ..Default::default()
    };
    let mock_app = Router::new()
        .route("/api/status", get(mock_router_status))
        .route("/v1/models", get(mock_router_models))
        .route("/api/admin/keys/provision", post(mock_router_provision))
        .route("/api/admin/keys/by-account/{account_id}", patch(mock_router_patch))
        .with_state(mock_state.clone());
    let router_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let router_addr = router_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(router_listener, mock_app).await.unwrap();
    });
    let router_url = format!("http://{router_addr}");

    // 2. Start real HubServer
    let admin_key = "hub-admin-test-key";
    let hub = HubServer::start_with_blob_and_admin_key(
        HubConfig {
            http_bind: "127.0.0.1:0".parse().unwrap(),
            relay_bind: "127.0.0.1:0".parse().unwrap(),
            db_path: None,
            allow_register: true,
            allow_anonymous_enroll: true,
            ..Default::default()
        },
        astmora_hub::BlobBackendConfig::Local {
            dir: tempfile::tempdir().unwrap().keep(),
        },
        astmora_hub::DEFAULT_MAX_FILE_BYTES,
        Some(admin_key.to_owned()),
    )
    .await
    .unwrap();
    let hub_url = hub.http_url().as_str().trim_end_matches('/').to_owned();
    let http = reqwest::Client::new();

    // 3. Configure Hub -> Router bridge via Admin API and verify live health probe
    let put_res = http
        .put(format!("{hub_url}/api/v1/admin/gateway"))
        .header("X-Astmora-Hub-Key", admin_key)
        .json(&json!({
            "enabled": true,
            "router_url": router_url,
            "router_public_url": router_url,
            "router_admin_token": "router-admin-secret",
            "internal_token": "shared-internal-consume-secret",
            "default_model": "deepseek-chat",
            "models": ["deepseek-chat"],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put_res.status(), 200);

    let get_adm: Value = http
        .get(format!("{hub_url}/api/v1/admin/gateway"))
        .header("X-Astmora-Hub-Key", admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(get_adm["active"], true);
    assert_eq!(get_adm["router_reachable"], true);
    assert_eq!(get_adm["config"]["router_admin_token_configured"], true);
    // Secrets must be masked, never returned verbatim
    assert_ne!(
        get_adm["config"]["router_admin_token_masked"],
        "router-admin-secret"
    );

    // 4. Register an account and fetch GET /api/v1/billing/gateway
    let kp = DeviceKeypair::generate("gw-alice-dev");
    let client = HubClient::new(hub.http_url().clone(), kp.secret_key.clone()).unwrap();
    let auth = client
        .register_account("gw_alice", "StrongPass!123")
        .await
        .unwrap();
    client.set_session_token(Some(auth.session_token.clone()));
    let account_id = auth.account_id.clone();

    let gw: BillingGatewayDto = client.billing_gateway().await.unwrap();
    assert!(gw.enabled);
    assert_eq!(gw.default_model, "deepseek-chat");
    assert_eq!(gw.models, vec!["deepseek-chat", "claude-sonnet-4"]);
    assert!(gw.api_key.as_deref().unwrap().starts_with("amk-test-key-for-"));
    assert!(!gw.depleted);
    assert!(gw.web_search_supported);
    assert_eq!(mock_state.provision_calls.lock().unwrap().len(), 1);

    // Second fetch uses cached key without re-provisioning
    let gw2: BillingGatewayDto = client.billing_gateway().await.unwrap();
    assert_eq!(gw2.api_key, gw.api_key);
    assert_eq!(mock_state.provision_calls.lock().unwrap().len(), 1);

    // 5. Switch Hub to subscription mode, grant 100 credits, consume 60 (twice with same ref_id -> idempotent), then consume 50 -> depleted!
    let mode_res = http
        .put(format!("{hub_url}/api/v1/admin/billing/config"))
        .header("X-Astmora-Hub-Key", admin_key)
        .json(&json!({ "billing_mode": "subscription" }))
        .send()
        .await
        .unwrap();
    assert_eq!(mode_res.status(), 200);

    let grant_res = http
        .post(format!("{hub_url}/api/v1/admin/accounts/{account_id}/credits"))
        .header("X-Astmora-Hub-Key", admin_key)
        .json(&json!({ "delta": 100, "reason": "initial_grant" }))
        .send()
        .await
        .unwrap();
    assert_eq!(grant_res.status(), 200);

    // Wrong internal token must be rejected with 401
    let bad_tok = http
        .post(format!("{hub_url}/api/v1/internal/billing/consume"))
        .header("X-Astmora-Internal-Token", "wrong-secret")
        .json(&json!({
            "account_id": account_id,
            "ref_id": "router_usage:1",
            "model": "deepseek-chat",
            "input_tokens": 500,
            "output_tokens": 200,
            "credits": 60,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_tok.status(), 401);

    let c1: Value = http
        .post(format!("{hub_url}/api/v1/internal/billing/consume"))
        .header("X-Astmora-Internal-Token", "shared-internal-consume-secret")
        .json(&json!({
            "account_id": account_id,
            "ref_id": "router_usage:1",
            "model": "deepseek-chat",
            "input_tokens": 500,
            "output_tokens": 200,
            "credits": 60,
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(c1["balance_after"], 40);
    assert_eq!(c1["depleted"], false);
    assert_eq!(c1["duplicate"], false);

    // Duplicate callback with same ref_id must NOT double-charge
    let c1_dup: Value = http
        .post(format!("{hub_url}/api/v1/internal/billing/consume"))
        .header("X-Astmora-Internal-Token", "shared-internal-consume-secret")
        .json(&json!({
            "account_id": account_id,
            "ref_id": "router_usage:1",
            "model": "deepseek-chat",
            "input_tokens": 500,
            "output_tokens": 200,
            "credits": 60,
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(c1_dup["duplicate"], true);
    assert_eq!(c1_dup["balance_after"], 40);

    // Next consumption crosses zero -> depleted = true!
    let c2: Value = http
        .post(format!("{hub_url}/api/v1/internal/billing/consume"))
        .header("X-Astmora-Internal-Token", "shared-internal-consume-secret")
        .json(&json!({
            "account_id": account_id,
            "ref_id": "router_usage:2",
            "model": "deepseek-chat",
            "input_tokens": 1000,
            "output_tokens": 500,
            "credits": 50,
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(c2["balance_after"], -10);
    assert_eq!(c2["depleted"], true);

    // Admin top-up recovers account and triggers Router PATCH sync with credits_depleted=false
    let topup = http
        .post(format!("{hub_url}/api/v1/admin/accounts/{account_id}/credits"))
        .header("X-Astmora-Hub-Key", admin_key)
        .json(&json!({ "delta": 500, "reason": "topup" }))
        .send()
        .await
        .unwrap();
    assert_eq!(topup.status(), 200);
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let patches = mock_state.patch_calls.lock().unwrap();
    assert!(
        patches
            .iter()
            .any(|(aid, body)| aid == &account_id && body["credits_depleted"] == false),
        "expected router sync with credits_depleted=false after topup, got: {patches:?}"
    );

    hub.shutdown().await;
}
