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

#[tokio::test]
async fn embedded_router_end_to_end_streaming_cache_auto_credits_and_402() {
    use axum::response::IntoResponse;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // 1. Mock OpenAI upstream server supporting /v1/models, streaming SSE (with cache usage),
    //    and multi-line pretty-printed JSON responses.
    let upstream_hits = Arc::new(AtomicUsize::new(0));
    let seen_include_usage = Arc::new(Mutex::new(false));
    let hits_clone = upstream_hits.clone();
    let seen_clone = seen_include_usage.clone();

    let mock_upstream = Router::new()
        .route(
            "/v1/models",
            get(|| async {
                Json(json!({
                    "object": "list",
                    "data": [
                        {"id": "gpt-test"},
                        {"id": "deepseek-chat"},
                    ]
                }))
            }),
        )
        .route(
            "/v1/chat/completions",
            post(move |Json(payload): Json<Value>| {
                let hits = hits_clone.clone();
                let seen = seen_clone.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    if payload.get("stream").and_then(Value::as_bool) == Some(true) {
                        if payload
                            .get("stream_options")
                            .and_then(|o| o.get("include_usage"))
                            .and_then(Value::as_bool)
                            == Some(true)
                        {
                            *seen.lock().unwrap() = true;
                        }
                        let sse = concat!(
                            "data: {\"id\":\"cmpl-1\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
                            "data: {\"id\":\"cmpl-1\",\"choices\":[],\"usage\":{\"prompt_tokens\":1000,\"completion_tokens\":500,\"prompt_tokens_details\":{\"cached_tokens\":800}}}\n\n",
                            "data: [DONE]\n\n"
                        );
                        (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            sse.to_owned(),
                        )
                            .into_response()
                    } else {
                        let pretty = serde_json::to_string_pretty(&json!({
                            "id": "cmpl-2",
                            "object": "chat.completion",
                            "choices": [{"index": 0, "message": {"role": "assistant", "content": "pretty ok"}, "finish_reason": "stop"}],
                            "usage": {
                                "prompt_tokens": 2000,
                                "completion_tokens": 1000
                            }
                        }))
                        .unwrap();
                        (
                            StatusCode::OK,
                            [("content-type", "application/json")],
                            pretty,
                        )
                            .into_response()
                    }
                }
            }),
        );
    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    let up_task = tokio::spawn(async move {
        axum::serve(up_listener, mock_upstream).await.unwrap();
    });
    let up_base = format!("http://{up_addr}/v1");

    // 2. Start real HubServer (embedded astmora-router is enabled by default on the same port!)
    let admin_key = "hub-embedded-e2e-admin";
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

    // Register test user Bob
    let kp = DeviceKeypair::generate("emb-bob-dev");
    let client = HubClient::new(hub.http_url().clone(), kp.secret_key.clone()).unwrap();
    let auth = client
        .register_account("emb_bob", "StrongPass!123")
        .await
        .unwrap();
    client.set_session_token(Some(auth.session_token.clone()));
    let account_id = auth.account_id.clone();

    // Before adding any upstream, /api/v1/billing/gateway reports enabled=false
    let gw_empty = client.billing_gateway().await.unwrap();
    assert!(!gw_empty.enabled);

    // 3. Configure embedded upstream + Credits pricing via Hub Admin API (with scan_after_save)
    let up_resp = http
        .put(format!("{hub_url}/api/v1/admin/gateway/upstreams"))
        .header("X-Astmora-Hub-Key", admin_key)
        .json(&json!({
            "upstreams": [{
                "name": "mock-openai",
                "base_url": up_base,
                "api_key": "upstream-secret-token",
                "models": [],
                "priority": 10
            }],
            "pricing": {
                "default_input_credits_per_1k": 10.0,
                "default_output_credits_per_1k": 20.0,
                "web_search_credits": 100,
                "model_pricing": [{
                    "model": "gpt-*",
                    "input_credits_per_1k": 10.0,
                    "output_credits_per_1k": 20.0,
                    "cache_read_credits_per_1k": 2.5
                }]
            },
            "scan_after_save": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(up_resp.status(), 200);
    let up_json: Value = up_resp.json().await.unwrap();
    let discovered: Vec<String> = up_json["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .map(ToOwned::to_owned)
        .collect();
    assert!(discovered.contains(&"gpt-test".to_owned()));
    assert!(discovered.contains(&"deepseek-chat".to_owned()));

    // Verify Admin gateway view shows embedded active + redacted secret
    let adm: Value = http
        .get(format!("{hub_url}/api/v1/admin/gateway"))
        .header("X-Astmora-Hub-Key", admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(adm["mode"], "embedded");
    assert_eq!(adm["active"], true);
    assert_eq!(adm["router_reachable"], true);
    assert_ne!(
        adm["embedded"]["upstreams"][0]["api_key_masked"],
        "upstream-secret-token"
    );

    // 4. Upgrade Bob to `pro` -> auto-grants 500,000 monthly credits, idempotently!
    for _ in 0..2 {
        let sub = http
            .put(format!(
                "{hub_url}/api/v1/admin/accounts/{account_id}/subscription"
            ))
            .header("X-Astmora-Hub-Key", admin_key)
            .json(&json!({ "plan_id": "pro", "duration_days": 30 }))
            .send()
            .await
            .unwrap();
        assert_eq!(sub.status(), 200);
    }
    let ent = client.billing_entitlement().await.unwrap();
    assert_eq!(ent.entitlement.usage.credits_balance, 500_000);

    // 5. Fetch official gateway config -> points directly to Hub's single HTTP port!
    let gw = client.billing_gateway().await.unwrap();
    assert!(gw.enabled);
    assert_eq!(gw.public_base_url, hub_url);
    let api_key = gw.api_key.clone().expect("provisioned embedded api key");
    assert!(gw.models.contains(&"gpt-test".to_owned()));

    // 6. Call A: Streaming chat completion WITHOUT stream_options -> embedded Router injects
    //    include_usage=true, parses cached_tokens=800, and settles 14 Credits in-process!
    //    (200 billable_in * 10/1k = 2) + (800 cached * 2.5/1k = 2) + (500 out * 20/1k = 10) = 14
    let stream_res = http
        .post(format!("{hub_url}/v1/chat/completions"))
        .bearer_auth(&api_key)
        .json(&json!({
            "model": "gpt-test",
            "stream": true,
            "messages": [{"role": "user", "content": "hello stream"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(stream_res.status(), 200);
    let stream_text = stream_res.text().await.unwrap();
    assert!(stream_text.contains("[DONE]"));
    assert!(
        *seen_include_usage.lock().unwrap(),
        "expected router to auto-inject stream_options.include_usage=true"
    );

    // 7. Call B: Non-streaming multi-line pretty-printed JSON -> parses full body fallback
    //    and settles (2000 * 10/1k = 20) + (1000 * 20/1k = 20) = 40 Credits!
    let pretty_res = http
        .post(format!("{hub_url}/v1/chat/completions"))
        .bearer_auth(&api_key)
        .json(&json!({
            "model": "gpt-test",
            "messages": [{"role": "user", "content": "hello pretty"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(pretty_res.status(), 200);
    let pretty_body: Value = pretty_res.json().await.unwrap();
    assert_eq!(pretty_body["choices"][0]["message"]["content"], "pretty ok");

    // Wait briefly for async in-process SQLite ledger settle tasks to commit
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let ent_after = client.billing_entitlement().await.unwrap();
    assert_eq!(
        ent_after.entitlement.usage.credits_balance,
        500_000 - 14 - 40
    );
    assert_eq!(ent_after.entitlement.usage.credits_used_30d, 54);

    // 8. Switch Hub to `subscription` mode & drain balance to 0 -> immediate HTTP 402 without hitting upstream!
    assert_eq!(
        http.put(format!("{hub_url}/api/v1/admin/billing/config"))
            .header("X-Astmora-Hub-Key", admin_key)
            .json(&json!({ "billing_mode": "subscription" }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        http.post(format!(
            "{hub_url}/api/v1/admin/accounts/{account_id}/credits"
        ))
        .header("X-Astmora-Hub-Key", admin_key)
        .json(&json!({ "delta": -(500_000 - 54), "reason": "drain_for_test" }))
        .send()
        .await
        .unwrap()
        .status(),
        200
    );
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;

    let hits_before_402 = upstream_hits.load(Ordering::SeqCst);
    let blocked = http
        .post(format!("{hub_url}/v1/chat/completions"))
        .bearer_auth(&api_key)
        .json(&json!({
            "model": "gpt-test",
            "messages": [{"role": "user", "content": "should be blocked"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), 402);
    assert_eq!(
        upstream_hits.load(Ordering::SeqCst),
        hits_before_402,
        "402 must reject pre-flight before hitting upstream"
    );

    // 9. Top-up +1000 credits -> next request immediately recovers with HTTP 200!
    assert_eq!(
        http.post(format!(
            "{hub_url}/api/v1/admin/accounts/{account_id}/credits"
        ))
        .header("X-Astmora-Hub-Key", admin_key)
        .json(&json!({ "delta": 1000, "reason": "topup_recover" }))
        .send()
        .await
        .unwrap()
        .status(),
        200
    );
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;

    let recovered = http
        .post(format!("{hub_url}/v1/chat/completions"))
        .bearer_auth(&api_key)
        .json(&json!({
            "model": "gpt-test",
            "messages": [{"role": "user", "content": "recovered"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(recovered.status(), 200);

    // 10. Verify GET /api/v1/admin/gateway/logs reads persisted requests & credits directly from astmora-hub.db!
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let logs: Value = http
        .get(format!("{hub_url}/api/v1/admin/gateway/logs?limit=10"))
        .header("X-Astmora-Hub-Key", admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(logs["totals"]["requests"].as_i64().unwrap_or(0) >= 3);
    assert!(logs["requests"].as_array().unwrap().len() >= 3);

    // 11. Verify POST /api/v1/admin/gateway/import-yaml migrates legacy astmora-router config.yaml cleanly!
    let import_resp = http
        .post(format!("{hub_url}/api/v1/admin/gateway/import-yaml"))
        .header("X-Astmora-Hub-Key", admin_key)
        .json(&json!({
            "yaml": format!(
                "listen: 127.0.0.1:20168\ndb_path: ./old.db\nadmin_token: ignored\nhub_billing:\n  default_input_credits_per_1k: 3.0\n  default_output_credits_per_1k: 6.0\n  web_search_credits: 80\nupstreams:\n  - name: legacy-imported\n    base_url: {up_base}\n    api_key: legacy-secret-key\n    models: [legacy-model-x]\n"
            ),
            "merge": true,
            "scan_after_import": false
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(import_resp.status(), 200);
    let imp_json: Value = import_resp.json().await.unwrap();
    assert_eq!(imp_json["ok"], true);
    assert_eq!(imp_json["imported_upstreams"], 2);
    assert!(imp_json["models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m.as_str() == Some("legacy-model-x")));
    assert_eq!(imp_json["pricing"]["web_search_credits"], 80);

    // 12. Verify full Gateway Admin console endpoints (probe-models, model routes, keys CRUD, quotas, log detail).
    let probe: Value = http
        .post(format!("{hub_url}/api/v1/admin/gateway/upstreams/probe-models"))
        .header("X-Astmora-Hub-Key", admin_key)
        .json(&json!({
            "name": "probe-draft",
            "base_url": up_base,
            "api_key": "probe-key"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(probe["ok"], true);
    assert!(probe["models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m.as_str() == Some("gpt-test")));

    let route_set: Value = http
        .put(format!("{hub_url}/api/v1/admin/gateway/routes/gpt-test"))
        .header("X-Astmora-Hub-Key", admin_key)
        .json(&json!({
            "strategy": "failover",
            "hops": [
                { "upstream": "mock-openai", "model": "gpt-test" },
                { "upstream": "legacy-imported", "model": "gpt-test" }
            ]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(route_set["ok"], true);

    let gw_state: Value = http
        .get(format!("{hub_url}/api/v1/admin/gateway"))
        .header("X-Astmora-Hub-Key", admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(gw_state["embedded"]["model_routes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["public_model"] == "gpt-test"));
    assert!(gw_state["embedded"]["model_catalog"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["id"] == "gpt-test"));

    let created_key: Value = http
        .post(format!("{hub_url}/api/v1/admin/gateway/keys"))
        .header("X-Astmora-Hub-Key", admin_key)
        .json(&json!({ "name": "ci-standalone-key", "daily_limit": 500 }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created_key["ok"], true);
    let created_key_id = created_key["key"]["id"].as_i64().unwrap();
    assert!(created_key["plaintext"].as_str().unwrap().len() >= 16);

    let key_list: Value = http
        .get(format!("{hub_url}/api/v1/admin/gateway/keys"))
        .header("X-Astmora-Hub-Key", admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(key_list["keys"]
        .as_array()
        .unwrap()
        .iter()
        .any(|k| k["id"].as_i64() == Some(created_key_id)));

    assert_eq!(
        http.delete(format!(
            "{hub_url}/api/v1/admin/gateway/keys/{created_key_id}"
        ))
        .header("X-Astmora-Hub-Key", admin_key)
        .send()
        .await
        .unwrap()
        .status(),
        200
    );

    let quotas: Value = http
        .get(format!("{hub_url}/api/v1/admin/gateway/quotas"))
        .header("X-Astmora-Hub-Key", admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(quotas["upstreams"].as_array().unwrap().len() >= 2);

    let first_log_id = logs["requests"][0]["id"].as_i64().unwrap();
    let log_detail: Value = http
        .get(format!(
            "{hub_url}/api/v1/admin/gateway/logs/{first_log_id}"
        ))
        .header("X-Astmora-Hub-Key", admin_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(log_detail["ok"], true);
    assert_eq!(log_detail["detail"]["id"].as_i64(), Some(first_log_id));

    // 13. Verify upstream live health test, exclude_models wildcard filtering, and toggle off/on!
    let test_res: Value = http
        .post(format!(
            "{hub_url}/api/v1/admin/gateway/upstreams/mock-openai/test"
        ))
        .header("X-Astmora-Hub-Key", admin_key)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(test_res["ok"], true);
    assert_eq!(test_res["status"], 200);

    // Save exclude_models rule on legacy-imported -> legacy-model-x must vanish from /v1/models
    let excl_resp = http
        .put(format!("{hub_url}/api/v1/admin/gateway/upstreams"))
        .header("X-Astmora-Hub-Key", admin_key)
        .json(&json!({
            "upstreams": [
                {
                    "name": "mock-openai",
                    "base_url": up_base,
                    "api_key": "",
                    "models": ["gpt-test", "deepseek-chat"],
                    "exclude_models": ["deepseek-*"],
                    "enabled": true,
                    "priority": 10
                },
                {
                    "name": "legacy-imported",
                    "base_url": up_base,
                    "api_key": "",
                    "models": ["legacy-model-x", "token:noisy-1"],
                    "exclude_models": ["token:*"],
                    "enabled": true,
                    "priority": 20
                }
            ],
            "scan_after_save": false
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(excl_resp.status(), 200);

    let v1_models: Value = http
        .get(format!("{hub_url}/v1/models"))
        .bearer_auth(&api_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let v1_ids: Vec<&str> = v1_models["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert!(v1_ids.contains(&"gpt-test"));
    assert!(v1_ids.contains(&"legacy-model-x"));
    assert!(!v1_ids.contains(&"deepseek-chat"));
    assert!(!v1_ids.contains(&"token:noisy-1"));

    // Toggle legacy-imported OFF -> legacy-model-x disappears automatically from /v1/models!
    let toggle_off: Value = http
        .post(format!(
            "{hub_url}/api/v1/admin/gateway/upstreams/legacy-imported/toggle"
        ))
        .header("X-Astmora-Hub-Key", admin_key)
        .json(&json!({ "enabled": false }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(toggle_off["ok"], true);
    assert_eq!(toggle_off["enabled"], false);

    let v1_after_off: Value = http
        .get(format!("{hub_url}/v1/models"))
        .bearer_auth(&api_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let v1_after_off_ids: Vec<&str> = v1_after_off["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert!(v1_after_off_ids.contains(&"gpt-test"));
    assert!(!v1_after_off_ids.contains(&"legacy-model-x"));

    // Toggle legacy-imported back ON -> legacy-model-x reappears automatically!
    let toggle_on: Value = http
        .post(format!(
            "{hub_url}/api/v1/admin/gateway/upstreams/legacy-imported/toggle"
        ))
        .header("X-Astmora-Hub-Key", admin_key)
        .json(&json!({ "enabled": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(toggle_on["ok"], true);
    assert_eq!(toggle_on["enabled"], true);

    up_task.abort();
    hub.shutdown().await;
}
