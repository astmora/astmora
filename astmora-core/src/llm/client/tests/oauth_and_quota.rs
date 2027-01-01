#![allow(unused_imports)]
use super::*;

#[tokio::test]
async fn responses_auto_retries_once_when_upstream_rejects_replayed_encrypted_reasoning() {
    use axum::response::IntoResponse;
    use std::sync::{atomic::AtomicUsize, Mutex};

    let attempts = Arc::new(AtomicUsize::new(0));
    let seen_inputs = Arc::new(Mutex::new(Vec::<Vec<Value>>::new()));
    let attempts_c = attempts.clone();
    let seen_c = seen_inputs.clone();

    let app = Router::new().route(
        "/v1/responses",
        post(move |Json(body): Json<Value>| {
            let attempts_c = attempts_c.clone();
            let seen_c = seen_c.clone();
            async move {
                let n = attempts_c.fetch_add(1, Ordering::SeqCst);
                if let Some(arr) = body.get("input").and_then(Value::as_array) {
                    seen_c.lock().unwrap().push(arr.clone());
                }
                if n == 0 {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({
                            "error": {
                                "message": "The encrypted_content for input[1] could not be decrypted."
                            }
                        })),
                    )
                        .into_response();
                }
                let sse = concat!(
                    "event: response.output_text.delta\n",
                    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"recovered\"}\n\n",
                    "event: response.completed\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_ok\",\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"recovered\"}]}]}}\n\n",
                );
                (
                    StatusCode::OK,
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    sse,
                )
                    .into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let store = LlmStore::open_in_memory().unwrap();
    store
        .upsert_provider(&ProviderConfig {
            id: "openai".into(),
            vendor: "openai".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: "sk-test".into(),
            default_protocol: Protocol::OpenAiResponses,
            extra_headers: json!({}),
            enabled: true,
        })
        .unwrap();
    store
        .upsert_model(&ModelConfig {
            id: "gpt-5.6-luna".into(),
            provider_id: "openai".into(),
            upstream_model: "gpt-5.6-luna".into(),
            protocol: Protocol::OpenAiResponses,
            endpoint_path: None,
            context_tokens: 256_000,
            enabled: true,
        })
        .unwrap();

    let client = ApiLlmClient::new(Some(store), "").unwrap();
    let mut assistant = LlmMessage::assistant("earlier");
    assistant.responses_output = vec![
        json!({
            "type": "reasoning",
            "id": "rs_from_other_org",
            "encrypted_content": "other_org_ciphertext",
            "summary": []
        }),
        json!({
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "output_text", "text": "earlier" }]
        }),
    ];
    let resp = client
        .complete(
            CompletionRequest {
                model: "gpt-5.6-luna".into(),
                messages: vec![
                    LlmMessage::user("first"),
                    assistant,
                    LlmMessage::user("second"),
                ],
                ..Default::default()
            },
            None,
            None,
        )
        .await
        .expect("should recover via sanitized retry");
    assert_eq!(resp.content, "recovered");
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    let recorded = seen_inputs.lock().unwrap();
    assert_eq!(recorded.len(), 2);
    assert!(recorded[0].iter().any(|i| i["type"] == json!("reasoning")));
    assert!(recorded[1].iter().all(|i| i["type"] != json!("reasoning")));
}

#[tokio::test]
async fn catalog_models_nonblocking_returns_immediately_and_populates_in_background() {
    let app = Router::new().route(
        "/v1/models",
        get(|| async {
            tokio::time::sleep(Duration::from_millis(350)).await;
            Json(json!({
                "data": [{ "id": "bg-fast-model" }]
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let store = LlmStore::open_in_memory().unwrap();
    store
        .upsert_provider(&ProviderConfig {
            id: "slow-upstream".into(),
            vendor: "openai".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: "sk-test".into(),
            default_protocol: Protocol::OpenAiResponses,
            extra_headers: json!({}),
            enabled: true,
        })
        .unwrap();

    let client = Arc::new(ApiLlmClient::new(Some(store), "").unwrap());
    let started = Instant::now();
    let initial = client.catalog_models_nonblocking(false).await;
    assert!(
        started.elapsed() < Duration::from_millis(150),
        "nonblocking catalog should not wait for slow upstream /models (took {:?})",
        started.elapsed()
    );
    assert!(initial.is_empty());
    assert!(client.is_upstream_scan_in_flight());

    // Wait for background scan to finish and populate cache.
    let mut populated = Vec::new();
    for _ in 0..25 {
        tokio::time::sleep(Duration::from_millis(40)).await;
        populated = client.catalog_models_nonblocking(false).await;
        if populated.iter().any(|m| m.id == "bg-fast-model") {
            break;
        }
    }
    assert!(
        populated.iter().any(|m| m.id == "bg-fast-model"),
        "expected background scan to populate discovered model, got: {populated:?}"
    );
    assert!(!client.is_upstream_scan_in_flight());
}

#[tokio::test]
async fn quota_exhausted_2056_skips_same_billing_family_sibling_and_fails_over_to_other_vendor() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let m4_hits = Arc::new(AtomicUsize::new(0));
    let flash_hits = Arc::new(AtomicUsize::new(0));
    let glm_hits = Arc::new(AtomicUsize::new(0));
    let m4_c = m4_hits.clone();
    let flash_c = flash_hits.clone();
    let glm_c = glm_hits.clone();

    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let m4_c = m4_c.clone();
            let flash_c = flash_c.clone();
            let glm_c = glm_c.clone();
            async move {
                let model = body.get("model").and_then(Value::as_str).unwrap_or("");
                match model {
                    "MiniMax-M4" => {
                        m4_c.fetch_add(1, Ordering::SeqCst);
                        Response::builder()
                            .status(StatusCode::INTERNAL_SERVER_ERROR)
                            .header("content-type", "application/json")
                            .body(Body::from(
                                r#"{"error":{"message":"已达到 Token Plan 用量上限 (2056)","code":2056}}"#,
                            ))
                            .unwrap()
                    }
                    "MiniMax-M3.1-Flash" => {
                        flash_c.fetch_add(1, Ordering::SeqCst);
                        Response::builder()
                            .status(StatusCode::INTERNAL_SERVER_ERROR)
                            .header("content-type", "application/json")
                            .body(Body::from(
                                r#"{"error":{"message":"已达到 Token Plan 用量上限 (2056)","code":2056}}"#,
                            ))
                            .unwrap()
                    }
                    _ => {
                        glm_c.fetch_add(1, Ordering::SeqCst);
                        let sse = concat!(
                            "data: {\"id\":\"g1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"跨厂商接管成功\"}}]}\n\n",
                            "data: {\"id\":\"g1\",\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}\n\n",
                            "data: [DONE]\n\n"
                        );
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(Body::from(sse))
                            .unwrap()
                    }
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let store = LlmStore::open_in_memory().unwrap();
    store
        .upsert_model_group(&group_fixture(
            "fast-tier",
            &["MiniMax-M4", "MiniMax-M3.1-Flash", "glm-5.3"],
            FallbackPolicy::SameGroupOnly,
            "",
            &[],
            true,
        ))
        .unwrap();
    let client = ApiLlmClient::new(Some(store), "MiniMax-M4").unwrap();
    for (model_id, vendor) in [
        ("MiniMax-M4", Vendor::MiniMax),
        ("MiniMax-M3.1-Flash", Vendor::MiniMax),
        ("glm-5.3", Vendor::Glm),
    ] {
        client
            .register_route(ModelRoute {
                model_id: model_id.into(),
                provider_id: "env-default".into(),
                vendor,
                protocol: Protocol::OpenAiChat,
                upstream_model: model_id.into(),
                base_url: format!("http://{addr}/v1"),
                endpoint_path: None,
                api_key: "sk-local".into(),
                extra_headers: json!({}),
                context_tokens: 128_000,
                strict_protocol: false,
            })
            .await;
    }

    let resp = client
        .complete(
            CompletionRequest {
                model: "MiniMax-M4".into(),
                messages: vec![LlmMessage::user("hello")],
                ..Default::default()
            },
            None,
            None,
        )
        .await
        .expect("should skip same-family MiniMax sibling and succeed on glm-5.3");

    assert_eq!(resp.content, "跨厂商接管成功");
    assert_eq!(m4_hits.load(Ordering::SeqCst), 1, "primary MiniMax-M4 attempted once");
    assert_eq!(
        flash_hits.load(Ordering::SeqCst),
        0,
        "same-billing-family MiniMax-M3.1-Flash must be skipped without hitting upstream"
    );
    assert_eq!(glm_hits.load(Ordering::SeqCst), 1, "different-vendor glm-5.3 served immediately");
    server.abort();
}

#[tokio::test]
async fn ungrouped_quota_exhausted_2056_fails_over_to_cross_vendor_default_model_on_same_router() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let m4_hits = Arc::new(AtomicUsize::new(0));
    let glm_hits = Arc::new(AtomicUsize::new(0));
    let m4_c = m4_hits.clone();
    let glm_c = glm_hits.clone();

    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let m4_c = m4_c.clone();
            let glm_c = glm_c.clone();
            async move {
                let model = body
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if model == "MiniMax-M4" {
                    m4_c.fetch_add(1, Ordering::SeqCst);
                    Response::builder()
                        .status(StatusCode::INTERNAL_SERVER_ERROR)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            r#"{"error":{"message":"已达到 Token Plan 用量上限 (2056)","code":2056}}"#,
                        ))
                        .unwrap()
                } else {
                    glm_c.fetch_add(1, Ordering::SeqCst);
                    let sse = concat!(
                        "data: {\"id\":\"g2\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"默认跨厂商兜底成功\"}}]}\n\n",
                        "data: {\"id\":\"g2\",\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}\n\n",
                        "data: [DONE]\n\n"
                    );
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(sse))
                        .unwrap()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // No model groups configured (matches default prod DB): agent requests MiniMax-M4 while
    // system default_model is glm-5.3 behind the same local router (`env-default`).
    let store = LlmStore::open_in_memory().unwrap();
    let client = ApiLlmClient::new(Some(store), "glm-5.3").unwrap();
    for (model_id, vendor) in [
        ("MiniMax-M4", Vendor::MiniMax),
        ("glm-5.3", Vendor::Glm),
    ] {
        client
            .register_route(ModelRoute {
                model_id: model_id.into(),
                provider_id: "env-default".into(),
                vendor,
                protocol: Protocol::OpenAiChat,
                upstream_model: model_id.into(),
                base_url: format!("http://{addr}/v1"),
                endpoint_path: None,
                api_key: "sk-local".into(),
                extra_headers: json!({}),
                context_tokens: 128_000,
                strict_protocol: false,
            })
            .await;
    }

    let resp = client
        .complete(
            CompletionRequest {
                model: "MiniMax-M4".into(),
                messages: vec![LlmMessage::user("hello")],
                ..Default::default()
            },
            None,
            None,
        )
        .await
        .expect("ungrouped MiniMax-M4 2056 must fail over to cross-vendor default glm-5.3");

    assert_eq!(resp.content, "默认跨厂商兜底成功");
    assert_eq!(m4_hits.load(Ordering::SeqCst), 1);
    assert_eq!(glm_hits.load(Ordering::SeqCst), 1);
    server.abort();
}

#[test]
fn skips_compute_share_proxy_during_upstream_models_scan() {
    let share_by_id = ProviderConfig {
        id: "share.abc123:openai".into(),
        vendor: "openai".into(),
        base_url: "http://127.0.0.1:8000/v1".into(),
        api_key: String::new(),
        default_protocol: Protocol::OpenAiChat,
        extra_headers: json!({}),
        enabled: true,
    };
    assert!(is_compute_share_proxy_endpoint(&share_by_id));

    let share_by_url = ProviderConfig {
        id: "custom-id".into(),
        vendor: "openai".into(),
        base_url: "http://127.0.0.1:8000/api/compute-share/proxy/node1/openai".into(),
        api_key: String::new(),
        default_protocol: Protocol::OpenAiChat,
        extra_headers: json!({}),
        enabled: true,
    };
    assert!(is_compute_share_proxy_endpoint(&share_by_url));

    let normal = ProviderConfig {
        id: "env-default".into(),
        vendor: "openai".into(),
        base_url: "http://127.0.0.1:8317/v1".into(),
        api_key: "sk-local".into(),
        default_protocol: Protocol::OpenAiChat,
        extra_headers: json!({}),
        enabled: true,
    };
    assert!(!is_compute_share_proxy_endpoint(&normal));
}

#[tokio::test]
async fn env_default_upstream_scan_resolves_per_model_vendor_instead_of_stamping_default_vendor() {
    let app = axum::Router::new().route(
        "/v1/models",
        axum::routing::get(|| async {
            axum::Json(json!({
                "data": [
                    { "id": "glm-5.3" },
                    { "id": "MiniMax-M4" },
                    { "id": "kimi-k3.2-flash-free" },
                    { "id": "DeepSeek-Flash" }
                ]
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = ApiLlmClient::new(None, "glm-5.3").unwrap();
    client
        .register_route(ModelRoute {
            model_id: "glm-5.3".into(),
            provider_id: "env-default".into(),
            vendor: Vendor::Glm,
            protocol: Protocol::OpenAiResponses,
            upstream_model: "glm-5.3".into(),
            base_url: format!("http://{addr}/v1"),
            endpoint_path: None,
            api_key: "sk-local".into(),
            extra_headers: json!({}),
            context_tokens: 200_000,
            strict_protocol: false,
        })
        .await;

    let scanned = client.scan_upstream_models(true).await;
    let mm = scanned.get("MiniMax-M4").expect("MiniMax-M4 discovered");
    assert_eq!(mm.vendor, Vendor::MiniMax);
    assert_eq!(mm.context_tokens, 200_000);
    assert_eq!(mm.effective_protocol(), Protocol::OpenAiChat);

    let kimi = scanned
        .get("kimi-k3.2-flash-free")
        .expect("kimi discovered");
    assert_eq!(kimi.vendor, Vendor::Kimi);
    assert_eq!(kimi.context_tokens, 256_000);

    let ds = scanned
        .get("DeepSeek-Flash")
        .expect("DeepSeek-Flash discovered");
    assert_eq!(ds.vendor, Vendor::DeepSeek);

    let glm = scanned.get("glm-5.3").expect("glm-5.3 discovered");
    assert_eq!(glm.vendor, Vendor::Glm);
    assert_eq!(glm.context_tokens, 200_000);

    server.abort();
}

#[tokio::test]
async fn resolve_default_falls_back_to_enabled_route_and_rejects_when_empty() {
    let empty_client = ApiLlmClient::new(None, "").unwrap();
    let err = empty_client.resolve("").await.unwrap_err();
    assert!(matches!(err, LlmError::ModelNotFound(ref id) if id == "<default>"));
    assert!(!empty_client.can_resolve_model("").await);

    let store = LlmStore::open_in_memory().unwrap();
    store
        .upsert_provider(&ProviderConfig {
            id: "p1".into(),
            vendor: "openai".into(),
            base_url: "http://127.0.0.1:8317/v1".into(),
            api_key: "sk-test".into(),
            default_protocol: Protocol::OpenAiChat,
            extra_headers: json!({}),
            enabled: true,
        })
        .unwrap();
    store
        .upsert_model(&ModelConfig {
            id: "my-ui-model".into(),
            provider_id: "p1".into(),
            upstream_model: "my-ui-model".into(),
            protocol: Protocol::OpenAiChat,
            endpoint_path: None,
            context_tokens: 128_000,
            enabled: true,
        })
        .unwrap();

    // Empty default_model self-heals to the first enabled store route.
    let client_empty_default = ApiLlmClient::new(Some(store.clone()), "").unwrap();
    let route = client_empty_default.resolve("").await.unwrap();
    assert_eq!(route.model_id, "my-ui-model");
    assert!(client_empty_default.can_resolve_model("").await);

    // Stale default_model also self-heals when caller asks for default,
    // while an explicit unknown model ID still returns ModelNotFound.
    let client_stale_default =
        ApiLlmClient::new(Some(store), "deleted-old-default").unwrap();
    assert_eq!(
        client_stale_default.resolve("").await.unwrap().model_id,
        "my-ui-model"
    );
    assert_eq!(
        client_stale_default
            .resolve("deleted-old-default")
            .await
            .unwrap()
            .model_id,
        "my-ui-model"
    );
    let explicit_err = client_stale_default
        .resolve("explicitly-nonexistent")
        .await
        .unwrap_err();
    assert!(matches!(
        explicit_err,
        LlmError::ModelNotFound(ref id) if id == "explicitly-nonexistent"
    ));
}

#[tokio::test]
async fn auto_model_selects_tier_skips_quota_exhausted_and_prefers_official() {
    let store = LlmStore::open_in_memory().unwrap();
    store
        .upsert_provider(&ProviderConfig {
            id: "astmora-official".into(),
            vendor: "openai".into(),
            base_url: "http://127.0.0.1:18081/v1".into(),
            api_key: "sk-official".into(),
            default_protocol: Protocol::OpenAiChat,
            extra_headers: json!({}),
            enabled: true,
        })
        .unwrap();
    store
        .upsert_provider(&ProviderConfig {
            id: "custom-third-party".into(),
            vendor: "openai".into(),
            base_url: "http://127.0.0.1:18082/v1".into(),
            api_key: "sk-custom".into(),
            default_protocol: Protocol::OpenAiChat,
            extra_headers: json!({}),
            enabled: true,
        })
        .unwrap();

    for (id, provider) in [
        ("glm-5-turbo", "astmora-official"),
        ("glm-5.4", "astmora-official"),
        ("MiniMax-M3.1-Flash", "astmora-official"),
        ("MiniMax-M4", "astmora-official"),
        ("gpt-6-sol", "astmora-official"),
        ("custom-fast-turbo", "custom-third-party"),
        ("qwen3-embedding-4b", "astmora-official"),
    ] {
        store
            .upsert_model(&ModelConfig {
                id: id.into(),
                provider_id: provider.into(),
                upstream_model: id.into(),
                protocol: Protocol::OpenAiChat,
                endpoint_path: None,
                context_tokens: 128_000,
                enabled: true,
            })
            .unwrap();
    }

    // Simulate glm-5.4 hitting quota exhaustion in the last hour (marks the
    // `astmora-official::glm` billing family exhausted, including sibling `glm-5-turbo`).
    store
        .insert_call_log(&CallLogEntry {
            model_id: "glm-5.4".into(),
            provider_id: "astmora-official".into(),
            status: "error".into(),
            error_message: Some(
                r#"HTTP 429: {"error":{"message":"upstream stopped after quota exhaustion"}}"#
                    .into(),
            ),
            ..Default::default()
        })
        .unwrap();

    let client = ApiLlmClient::new(Some(store), "glm-5.4").unwrap();
    assert!(client.can_resolve_model("auto").await);

    // Balanced auto skips exhausted glm-5.4 and picks healthy official MiniMax-M4.
    let bal = client
        .resolve_grouped_candidates(
            "auto:systemone:balanced",
            &CompletionRequest {
                model: "auto:systemone:balanced".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(bal.candidates[0].model_id, "MiniMax-M4");
    assert_eq!(bal.auto_route_reason.as_deref(), Some("auto:jev:balanced"));

    // Fast JEV tier skips exhausted-family `glm-5-turbo`, picks healthy official
    // `MiniMax-M3.1-Flash` ahead of third-party `custom-fast-turbo`, and never picks embeddings.
    let fast = client
        .resolve_grouped_candidates(
            "auto:systemone:fast",
            &CompletionRequest {
                model: "auto:systemone:fast".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(fast.candidates[0].model_id, "MiniMax-M3.1-Flash");
    assert!(!fast.candidates.iter().any(|c| c.model_id.contains("embedding")));

    // Strong JEV tier picks flagship gpt-6-sol.
    let strong = client
        .resolve_grouped_candidates(
            "auto:systemone:strong",
            &CompletionRequest {
                model: "auto:systemone:strong".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(strong.candidates[0].model_id, "gpt-6-sol");
}

#[tokio::test]
async fn http_429_quota_exhaustion_fails_over_immediately_without_backoff() {
    use axum::response::IntoResponse;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let glm_hits = Arc::new(AtomicUsize::new(0));
    let mm_hits = Arc::new(AtomicUsize::new(0));
    let glm_c = glm_hits.clone();
    let mm_c = mm_hits.clone();

    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let glm_c = glm_c.clone();
            let mm_c = mm_c.clone();
            async move {
                let model = body["model"].as_str().unwrap_or("");
                if model == "glm-5.4" {
                    glm_c.fetch_add(1, Ordering::SeqCst);
                    return (
                        axum::http::StatusCode::TOO_MANY_REQUESTS,
                        r#"{"error":{"message":"upstream stopped after quota exhaustion","type":"router_error"}}"#,
                    )
                        .into_response();
                }
                mm_c.fetch_add(1, Ordering::SeqCst);
                let sse = "data: {\"id\":\"cmpl-1\",\"choices\":[{\"delta\":{\"content\":\"秒切成功\"}}]}\n\ndata: [DONE]\n\n";
                (
                    axum::http::StatusCode::OK,
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    sse,
                )
                    .into_response()
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let store = LlmStore::open_in_memory().unwrap();
    store
        .upsert_provider(&ProviderConfig {
            id: "astmora-official".into(),
            vendor: "openai".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: "sk-test".into(),
            default_protocol: Protocol::OpenAiChat,
            extra_headers: json!({}),
            enabled: true,
        })
        .unwrap();
    for m in ["glm-5.4", "MiniMax-M4"] {
        store
            .upsert_model(&ModelConfig {
                id: m.into(),
                provider_id: "astmora-official".into(),
                upstream_model: m.into(),
                protocol: Protocol::OpenAiChat,
                endpoint_path: None,
                context_tokens: 128_000,
                enabled: true,
            })
            .unwrap();
    }

    let client = ApiLlmClient::new(Some(store), "glm-5.4").unwrap();
    let started = Instant::now();
    let resp = client
        .complete(
            CompletionRequest {
                model: "glm-5.4".into(),
                messages: vec![LlmMessage::user("hi")],
                ..Default::default()
            },
            None,
            None,
        )
        .await
        .expect("429 quota exhaustion should immediately fail over to MiniMax-M4");

    assert_eq!(resp.content, "秒切成功");
    assert_eq!(resp.model, "MiniMax-M4");
    assert_eq!(
        glm_hits.load(Ordering::SeqCst),
        1,
        "429 quota exhaustion must NOT retry primary 6 times"
    );
    assert_eq!(mm_hits.load(Ordering::SeqCst), 1);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "failover must complete quickly without 63s backoff, took {:?}",
        started.elapsed()
    );

    server.abort();
}

#[tokio::test]
async fn auto_model_prefers_verified_ok_skips_404_401_and_protects_official_circuit() {
    use axum::response::IntoResponse;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mm4_hits = Arc::new(AtomicUsize::new(0));
    let grok_hits = Arc::new(AtomicUsize::new(0));
    let mm4_c = mm4_hits.clone();
    let grok_c = grok_hits.clone();

    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let mm4_c = mm4_c.clone();
            let grok_c = grok_c.clone();
            async move {
                let model = body
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if model.starts_with("grok-") {
                    grok_c.fetch_add(1, Ordering::SeqCst);
                    return (
                        axum::http::StatusCode::UNAUTHORIZED,
                        axum::Json(json!({
                            "error": {
                                "message": "upstream stopped after the vendor rejected the credential",
                                "type": "router_error"
                            }
                        })),
                    )
                        .into_response();
                }
                if model == "MiniMax-M2" {
                    return (
                        axum::http::StatusCode::NOT_FOUND,
                        axum::Json(json!({
                            "error": {
                                "type": "not_found_error",
                                "message": "The model MiniMax-M2 does not exist"
                            }
                        })),
                    )
                        .into_response();
                }
                mm4_c.fetch_add(1, Ordering::SeqCst);
                let sse = format!(
                    "data: {}\n\ndata: [DONE]\n\n",
                    json!({
                        "id": "chatcmpl-auto-ok",
                        "model": model,
                        "choices": [{
                            "index": 0,
                            "delta": { "content": "OK" },
                            "finish_reason": "stop"
                        }]
                    })
                );
                (
                    axum::http::StatusCode::OK,
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    sse,
                )
                    .into_response()
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let store = LlmStore::open_in_memory().unwrap();
    store
        .upsert_provider(&ProviderConfig {
            id: "astmora-official".into(),
            vendor: "openai".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: "sk-test".into(),
            default_protocol: Protocol::OpenAiChat,
            extra_headers: json!({}),
            enabled: true,
        })
        .unwrap();
    for m in [
        "MiniMax-M2",
        "MiniMax-M4",
        "grok-4.20-0309-non-reasoning",
        "grok-4.20-0309-reasoning",
        "grok-4.7",
        "gui-owl-1.5-8b",
        "gemini-3-pro-image",
    ] {
        store
            .upsert_model(&ModelConfig {
                id: m.into(),
                provider_id: "astmora-official".into(),
                upstream_model: m.into(),
                protocol: Protocol::OpenAiChat,
                endpoint_path: None,
                context_tokens: 128_000,
                enabled: true,
            })
            .unwrap();
    }

    // First call: zero history, reverse-version puts `grok-4.7` ahead of `MiniMax-M4` on
    // the very first try; grok returns 401 credential rejection, which must:
    // 1) poison `astmora-official::grok` family immediately (only 1 grok hit, not 3),
    // 2) NOT trip `astmora-official`'s circuit breaker,
    // 3) fail over on candidate 0 and succeed on `MiniMax-M4`.
    let client = ApiLlmClient::new(Some(store), "MiniMax-M2").unwrap();
    let first = client
        .complete(
            CompletionRequest {
                model: "auto".into(),
                messages: vec![LlmMessage::user("hi")],
                ..Default::default()
            },
            None,
            None,
        )
        .await
        .expect("auto should fail over from 401/404 to healthy MiniMax-M4");
    assert_eq!(first.model, "MiniMax-M4");
    assert_eq!(first.content, "OK");
    assert!(
        grok_hits.load(Ordering::SeqCst) <= 1,
        "vendor auth rejection must poison grok family after first 401"
    );
    assert!(
        client.check_circuit("astmora-official").is_ok(),
        "per-model 401/404 on astmora-official must not open gateway circuit breaker"
    );

    // Second call: `MiniMax-M4` is now verified_ok in memory, and `grok` family is poisoned;
    // `auto` must hit `MiniMax-M4` directly on attempt #1 with zero extra grok/image/gui-owl hits.
    let plan = client
        .resolve_grouped_candidates(
            "auto",
            &CompletionRequest {
                model: "auto".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(plan.candidates[0].model_id, "MiniMax-M4");
    assert!(!plan.candidates.iter().any(|c| c.model_id == "gui-owl-1.5-8b"));
    assert!(!plan.candidates.iter().any(|c| c.model_id == "gemini-3-pro-image"));

    server.abort();
}

#[test]
fn provider_health_reopens_circuit_after_cooldown_on_continued_failure() {
    let mut h = ProviderHealth::default();
    for _ in 0..CIRCUIT_FAILURE_THRESHOLD {
        h.record_failure();
    }
    assert!(h.is_open(), "breaker must open after threshold failures");
    // Simulate cooldown expiration (half-open state).
    h.opened_at = Some(Utc::now() - chrono::Duration::seconds(60));
    assert!(!h.is_open(), "expired cooldown must enter half-open");
    // Continued failure after half-open MUST re-open the breaker instead of staying closed forever.
    h.record_failure();
    assert!(
        h.is_open(),
        "failed half-open probe must re-open circuit breaker"
    );
}

#[test]
fn grok_47_build_fast_classified_as_strong_tier() {
    let r = ModelRoute {
        model_id: "grok-4.7-build-fast".into(),
        provider_id: "astmora-official".into(),
        vendor: Vendor::Grok,
        base_url: "https://hub.astmora.ai/v1".into(),
        api_key: String::new(),
        upstream_model: "grok-4.7-build-fast".into(),
        protocol: Protocol::OpenAiChat,
        endpoint_path: None,
        extra_headers: json!({}),
        context_tokens: 256_000,
        strict_protocol: false,
    };
    assert_eq!(infer_route_model_tier(&r, &[]), AutoModelTier::Strong);
}

#[test]
fn format_grok_conv_id_produces_stable_uuid_per_window() {
    let a = format_grok_conv_id("chat-abc123").expect("uuid");
    let b = format_grok_conv_id("chat-abc123").expect("uuid");
    let c = format_grok_conv_id("chat-def456").expect("uuid");
    assert_eq!(a, b);
    assert_ne!(a, c);
    assert_eq!(a.len(), 36);
    assert_eq!(a.chars().filter(|&ch| ch == '-').count(), 4);
    assert!(format_grok_conv_id("   ").is_none());
}

