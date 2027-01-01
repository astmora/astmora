#![allow(unused_imports)]
use super::*;

#[test]
fn find_group_of_model_matches_enabled_membership_only() {
    // Task #81: same-group lookup — enabled membership wins, disabled and
    // non-member lookups return None (no cross-tier degradation by mistake).
    let groups = vec![
        group_fixture(
            "coding-strong",
            &["glm-4.7", "kimi-k2"],
            FallbackPolicy::SameGroupOnly,
            "",
            &[],
            true,
        ),
        group_fixture(
            "flagship-disabled",
            &["gpt-5.2"],
            FallbackPolicy::SameGroupOnly,
            "",
            &[],
            false,
        ),
    ];
    assert_eq!(
        find_group_of_model(&groups, "glm-4.7").map(|g| g.id.as_str()),
        Some("coding-strong")
    );
    assert!(find_group_of_model(&groups, "kimi-k2").is_some());
    assert!(find_group_of_model(&groups, "gpt-5.2").is_none());
    assert!(find_group_of_model(&groups, "unknown-model").is_none());
}

#[test]
fn capability_guard_skips_known_lacking_models_and_fails_open_on_unknown() {
    // Task #81 ②: capability-consistency guard.
    let vision_group = group_fixture(
        "vision-tier",
        &["glm-4.6v"],
        FallbackPolicy::SameGroupOnly,
        "",
        &["vision", "tools"],
        true,
    );
    let text_group = group_fixture(
        "text-tier",
        &["glm-4.7"],
        FallbackPolicy::SameGroupOnly,
        "",
        &[],
        true,
    );
    let groups = vec![vision_group, text_group.clone()];
    // Vision request: text-tier candidate without a vision-family name is
    // skipped; the vision-tier member passes.
    assert!(!route_supports_request(&groups, "text-tier", "glm-4.7", true, false));
    assert!(route_supports_request(&groups, "vision-tier", "glm-4.6v", true, false));
    // Tools request: only explicit no_tools/text_only tags exclude.
    let no_tools_group = group_fixture(
        "legacy-tier",
        &["old-mini"],
        FallbackPolicy::SameGroupOnly,
        "",
        &["no_tools"],
        true,
    );
    let with_no_tools = vec![no_tools_group, text_group];
    assert!(!route_supports_request(&with_no_tools, "legacy-tier", "old-mini", false, true));
    assert!(route_supports_request(&with_no_tools, "text-tier", "glm-4.7", false, true));
    // Unknown model in an untagged group → fail-open on tools (never hard-brick):
    // only an explicit no_tools/text_only tag excludes; missing metadata never does.
    assert!(route_supports_request(&groups, "text-tier", "totally-unknown", false, true));
    // Vision-capable family signal in the model name rescues an untagged group.
    assert!(route_supports_request(&groups, "text-tier", "qwen-vl-max", true, false));
    // No requirements → always allowed.
    assert!(route_supports_request(&groups, "text-tier", "glm-4.7", false, false));
}

#[test]
fn is_failover_eligible_error_classifies_transferable_conditions_only() {
    // Task #81 spec list: quota/billing 402 & 2056 text, 429, 5xx,
    // network unreachable, open circuit → eligible; config/model errors
    // and cancellations must NOT transfer (they would repeat everywhere).
    assert!(is_failover_eligible_error(&LlmError::UpstreamHttp(
        402,
        "insufficient balance".into()
    )));
    assert!(is_failover_eligible_error(&LlmError::UpstreamHttp(
        429,
        "rate limited".into()
    )));
    assert!(is_failover_eligible_error(&LlmError::UpstreamHttp(
        500,
        "internal".into()
    )));
    assert!(is_failover_eligible_error(&LlmError::UpstreamHttp(
        200,
        "上游返回 400: {\"error\":{\"code\":2056\"}} ... 已达到 Token Plan 用量上限".into()
    )));
    assert!(is_failover_eligible_error(&LlmError::StreamError(
        "stream stalled or failed: upstream http 402: insufficient_quota".into()
    )));
    assert!(is_failover_eligible_error(&LlmError::StreamError(
        "stream stalled or failed: client error (Connect): tcp connect error: Connection refused".into()
    )));
    assert!(is_failover_eligible_error(&LlmError::Unreachable(
        "gateway tcp connect refused".into()
    )));
    assert!(is_failover_eligible_error(&LlmError::CircuitOpen(
        "zhipu open 120s".into()
    )));
    assert!(!is_failover_eligible_error(&LlmError::ModelNotFound(
        "glm-4.7".into()
    )));
    assert!(!is_failover_eligible_error(&LlmError::InvalidConfig(
        "missing api key".into()
    )));
    assert!(!is_failover_eligible_error(&LlmError::Cancelled));
}

#[tokio::test]
async fn streams_chat_discovers_models_and_omits_empty_auth_header() {
    let saw_auth = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let saw_auth_clone = saw_auth.clone();

    let app = Router::new()
        .route(
            "/v1/models",
            get(|| async {
                Json(json!({
                    "data": [{ "id": "discovered-1" }, { "id": "bad-*" }]
                }))
            }),
        )
        .route(
            "/v1/chat/completions",
            post(move |headers: HeaderMap| {
                let saw = saw_auth_clone.clone();
                async move {
                    if headers.contains_key("authorization") {
                        saw.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    let sse = concat!(
                        "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"思考\",\"content\":\"你好\"}}]}\n\n",
                        "data: {\"id\":\"c1\",\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}\n\n",
                        "data: [DONE]\n\n"
                    );
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(sse))
                        .unwrap()
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let store = LlmStore::open_in_memory().unwrap();
    let client = ApiLlmClient::new(Some(store), "local-model").unwrap();
    client
        .register_route(ModelRoute {
            model_id: "local-model".into(),
            provider_id: "local".into(),
            vendor: Vendor::OpenAi,
            protocol: Protocol::OpenAiChat,
            upstream_model: "local-model".into(),
            base_url: format!("http://{addr}/v1"),
            endpoint_path: None,
            api_key: String::new(),
            extra_headers: json!({}),
            context_tokens: 64_000,
            strict_protocol: false,
        })
        .await;

    let catalog = client.catalog_models(true).await;
    let ids: Vec<&str> = catalog.iter().map(|m| m.id.as_str()).collect();
    assert!(ids.contains(&"local-model"));
    assert!(ids.contains(&"discovered-1"));
    assert!(!ids.contains(&"bad-*"));

    let (tx, mut rx) = mpsc::unbounded_channel();
    let resp = client
        .complete(
            CompletionRequest {
                model: "discovered-1".into(),
                messages: vec![LlmMessage::user("hi")],
                ..Default::default()
            },
            Some(tx),
            None,
        )
        .await
        .unwrap();

    assert!(!saw_auth.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(resp.content, "你好");
    assert_eq!(resp.thinking, "思考");
    assert_eq!(resp.usage.unwrap().total_tokens, 8);
    assert!(rx.try_recv().is_ok());

    server.abort();
}

#[tokio::test]
async fn cancels_live_sse_stream_immediately() {
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let stream = futures::stream::unfold(0u8, |step| async move {
                if step == 0 {
                    Some((
                        Ok::<_, std::io::Error>(axum::body::Bytes::from(
                            "data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
                        )),
                        1,
                    ))
                } else {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    None
                }
            });
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(stream))
                .unwrap()
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = ApiLlmClient::new(None, "m").unwrap();
    client
        .register_route(ModelRoute {
            model_id: "m".into(),
            provider_id: "p".into(),
            vendor: Vendor::OpenAi,
            protocol: Protocol::OpenAiChat,
            upstream_model: "m".into(),
            base_url: format!("http://{addr}/v1"),
            endpoint_path: None,
            api_key: "k".into(),
            extra_headers: json!({}),
            context_tokens: 128_000,
            strict_protocol: false,
        })
        .await;

    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        let _ = cancel_tx.send(true);
    });

    let err = client
        .complete(
            CompletionRequest {
                model: "m".into(),
                messages: vec![LlmMessage::user("hi")],
                ..Default::default()
            },
            None,
            Some(&mut cancel_rx),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, LlmError::Cancelled));

    server.abort();
}

#[tokio::test]
async fn retries_mid_stream_disconnect_cleanly_before_tool_calls() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_for_route = hits.clone();

    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let hits = hits_for_route.clone();
            async move {
                let n = hits.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    // First attempt: send partial thinking delta then abruptly abort stream.
                    let stream = futures::stream::iter(vec![
                        Ok::<_, std::io::Error>(axum::body::Bytes::from(
                            "data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"thinking...\"}}]}\n\n",
                        )),
                        Err(std::io::Error::new(
                            std::io::ErrorKind::ConnectionReset,
                            "simulated mid-stream disconnect",
                        )),
                    ]);
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from_stream(stream))
                        .unwrap()
                } else {
                    // Second attempt: complete response cleanly.
                    let body = concat!(
                        "data: {\"id\":\"2\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"RECOVERED_OK\"}}]}\n\n",
                        "data: {\"id\":\"2\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":4,\"total_tokens\":14}}\n\n",
                        "data: [DONE]\n\n"
                    );
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(body))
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

    let client = ApiLlmClient::new(None, "m").unwrap();
    client
        .register_route(ModelRoute {
            model_id: "m".into(),
            provider_id: "p".into(),
            vendor: Vendor::OpenAi,
            protocol: Protocol::OpenAiChat,
            upstream_model: "m".into(),
            base_url: format!("http://{addr}/v1"),
            endpoint_path: None,
            api_key: "k".into(),
            extra_headers: json!({}),
            context_tokens: 128_000,
            strict_protocol: false,
        })
        .await;

    let resp = client
        .complete(
            CompletionRequest {
                model: "m".into(),
                messages: vec![LlmMessage::user("recover please")],
                ..Default::default()
            },
            None,
            None,
        )
        .await
        .unwrap();

    assert_eq!(resp.content, "RECOVERED_OK");
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    server.abort();
}

#[tokio::test]
async fn network_class_failure_exempts_circuit_breaker_counting() {
    // The 2026-12-08 incident: gateway host offline → `No route to host`
    // for EVERY request → every provider trip's its breaker after 5
    // consecutive failures → multi-agent cascade. Network-class failures
    // (Unreachable / connect-phase stream errors) must NOT count.
    let store = LlmStore::open_in_memory().unwrap();
    let client = ApiLlmClient::new(Some(store), "m").unwrap();

    // Simulate the exact production error text seen in llm_call_logs.
    let prod_err = LlmError::StreamError(
        "stream stalled or failed: error sending request for url \
         (http://192.168.31.216:8317/v1/responses): client error (Connect): \
         tcp connect error: No route to host (os error 113)"
            .into(),
    );
    assert!(prod_err.is_network_class());
    for _ in 0..(CIRCUIT_FAILURE_THRESHOLD * 3) {
        client.mark_failure_excluding_network("dead-gateway", &prod_err);
    }
    // Exempted: breaker must still be closed despite 15 "failures".
    assert!(
        client.check_circuit("dead-gateway").is_ok(),
        "network-class failures must not open the provider circuit breaker"
    );

    // Control: a genuine model failure DOES count toward the breaker.
    let genuine = LlmError::UpstreamHttp(400, "invalid_request_error".into());
    assert!(!genuine.is_network_class());
    for _ in 0..CIRCUIT_FAILURE_THRESHOLD {
        client.mark_failure_excluding_network("live-gateway", &genuine);
    }
    assert!(
        matches!(
            client.check_circuit("live-gateway"),
            Err(LlmError::CircuitOpen(_))
        ),
        "genuine failures must still open the circuit breaker"
    );
}

#[tokio::test]
async fn quota_billing_failure_exempts_circuit_breaker_and_is_classified() {
    // Task #62 (2026-12-08 MiniMax 2056 incident): Token Plan usage cap
    // wrapped in HTTP 500. It must (a) classify as quota/billing across
    // every wrapper layer that reaches us (UpstreamHttp / StreamError /
    // DomainError-flattened Storage), and (b) NOT open the provider
    // circuit breaker — the gateway is healthy; the account is out of
    // budget. Remediation is switching models, not tripping breakers.
    let store = LlmStore::open_in_memory().unwrap();
    let client = ApiLlmClient::new(Some(store), "m").unwrap();

    let prod_body = r#"{"error":{"message":"已达到 Token Plan 用量上限：请升级 Token Plan 套餐或购买积分补充用量。 (2056)","code":"server_error"}}"#;
    let variants = [
        LlmError::UpstreamHttp(500, prod_body.into()),
        LlmError::StreamError(format!("stream stalled or failed: upstream http 500: {prod_body}")),
        // DomainError::Storage flattening path (turn_loop map_err): what
        // role turns actually bubble up to the Triad classifier.
        LlmError::Storage(format!("storage error: upstream http 500: {prod_body}")),
        LlmError::UpstreamHttp(
            400,
            "You exceeded your current quota, please check your plan and billing details.".into(),
        ),
    ];
    for err in &variants {
        assert!(err.is_quota_billing_class(), "must classify: {err}");
        assert!(!err.is_network_class());
        assert!(!err.is_upstream_class());
    }
    for _ in 0..(CIRCUIT_FAILURE_THRESHOLD * 3) {
        for err in &variants {
            client.mark_failure_excluding_network("minimax-plan", err);
        }
    }
    assert!(
        client.check_circuit("minimax-plan").is_ok(),
        "quota/billing-class failures must not open the provider circuit breaker"
    );
}

#[tokio::test]
async fn dead_primary_route_fails_over_within_seconds_without_circuit_break() {
    // Acceptance shape from task #3: with the primary gateway dead, one
    // failed round must (a) take seconds, not 240s, and (b) leave the
    // provider breaker closed.
    let app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let sse = concat!(
                "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"备份\"}}]}\n\n",
                "data: {\"id\":\"c1\",\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}\n\n",
                "data: [DONE]\n\n"
            );
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Body::from(sse))
                .unwrap()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let store = LlmStore::open_in_memory().unwrap();
    let client = ApiLlmClient::new(Some(store), "backup-model").unwrap();
    // Primary route points at a guaranteed-dead port (nothing bound on
    // TEST-NET unroutable address is unnecessary — a closed local port
    // reproduces connect refused deterministically).
    let dead_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_port = dead_listener.local_addr().unwrap().port();
    drop(dead_listener); // now the port is closed
    client
        .register_route(ModelRoute {
            model_id: "primary-dead".into(),
            provider_id: "primary-dead".into(),
            vendor: Vendor::OpenAi,
            protocol: Protocol::OpenAiChat,
            upstream_model: "primary-dead".into(),
            base_url: format!("http://127.0.0.1:{dead_port}/v1"),
            endpoint_path: None,
            api_key: String::new(),
            extra_headers: json!({}),
            context_tokens: 64_000,
            strict_protocol: false,
        })
        .await;
    client
        .register_route(ModelRoute {
            model_id: "backup-model".into(),
            provider_id: "backup-live".into(),
            vendor: Vendor::OpenAi,
            protocol: Protocol::OpenAiChat,
            upstream_model: "backup-model".into(),
            base_url: format!("http://{addr}/v1"),
            endpoint_path: None,
            api_key: String::new(),
            extra_headers: json!({}),
            context_tokens: 64_000,
            strict_protocol: false,
        })
        .await;

    let req = CompletionRequest {
        model: "primary-dead".into(),
        messages: vec![LlmMessage::user("你好")],
        ..Default::default()
    };
    let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();
    let started = std::time::Instant::now();
    let response = client
        .complete(req, Some(event_tx), None)
        .await
        .expect("must fail over to backup route");
    assert!(
        response.content.contains("备份"),
        "backup route must serve the completion, got: {:?}",
        response.content
    );
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "dead-primary round must finish in seconds, took {:?}",
        started.elapsed()
    );
    // Primary provider breaker must remain CLOSED (network-class exemption).
    assert!(
        client.check_circuit("primary-dead").is_ok(),
        "dead-primary provider must not trip its circuit breaker"
    );
    server.abort();
}

#[tokio::test]
async fn same_group_failover_skips_quota_exhausted_primary_and_serves_from_group() {
    // Task #81 ①: primary hits a quota-exhausted upstream (402), the
    // in-group backup serves the reply; a cross-tier model must NOT be
    // consulted (same_group_only), and the call log records the switch.
    let quota_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let quota_hits_c = quota_hits.clone();
    let app = Router::new()
        .route(
            "/v1/chat/completions",
            post(move |headers: HeaderMap| {
                let quota_hits = quota_hits_c.clone();
                async move {
                    // Distinquish the two models by the upstream model name.
                    let _ = headers;
                    quota_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let sse = concat!(
                        "data: {\"id\":\"g1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"组内备援\"}}]}\n\n",
                        "data: {\"id\":\"g1\",\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}\n\n",
                        "data: [DONE]\n\n"
                    );
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(sse))
                        .unwrap()
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // Quota-exhausted primary: a local listener that always returns 402.
    let quota_app = Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Response::builder()
                .status(StatusCode::PAYMENT_REQUIRED)
                .header("content-type", "application/json")
                .body(Body::from(
                    "{\"error\":{\"code\":\"insufficient_quota\",\"message\":\"insufficient balance, check your plan and billing\"}}",
                ))
                .unwrap()
        }),
    );
    let quota_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let quota_addr = quota_listener.local_addr().unwrap();
    let quota_server = tokio::spawn(async move {
        let _ = axum::serve(quota_listener, quota_app).await;
    });

    let store = LlmStore::open_in_memory().unwrap();
    store
        .upsert_model_group(&group_fixture(
            "coding-strong",
            &["quota-primary", "group-backup", "cross-tier-model"],
            FallbackPolicy::SameGroupOnly,
            "",
            &[],
            true,
        ))
        .unwrap();
    let client = ApiLlmClient::new(Some(store), "quota-primary").unwrap();
    for (model_id, base) in [
        ("quota-primary", format!("http://{quota_addr}/v1")),
        ("group-backup", format!("http://{addr}/v1")),
        ("cross-tier-model", format!("http://{addr}/v1")),
    ] {
        client
            .register_route(ModelRoute {
                model_id: model_id.into(),
                provider_id: format!("{model_id}-prov"),
                vendor: Vendor::OpenAi,
                protocol: Protocol::OpenAiChat,
                upstream_model: model_id.into(),
                base_url: base,
                endpoint_path: None,
                api_key: String::new(),
                extra_headers: json!({}),
                context_tokens: 64_000,
                strict_protocol: false,
            })
            .await;
    }

    let req = CompletionRequest {
        model: "quota-primary".into(),
        messages: vec![LlmMessage::user("继续实现")],
        ..Default::default()
    };
    let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();
    let response = client
        .complete(req, Some(event_tx), None)
        .await
        .expect("same-group backup must serve after quota failure");
    assert!(
        response.content.contains("组内备援"),
        "backup in-group model must serve, got {:?}",
        response.content
    );
    // The success mock served exactly one reply: the in-group backup.
    // (The 402 primary was attempted on its own quota upstream and is
    // counted separately by the quota server, not by this success mock.)
    assert_eq!(
        quota_hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "exactly one in-group backup reply must be served"
    );
    // Observability: the call log records requested vs actual model + group.
    // Logging is async (mpsc → SQLite writer task), so poll briefly.
    let mut rows = Vec::new();
    for _ in 0..40 {
        rows = client
            .store
            .as_ref()
            .unwrap()
           .list_recent_calls(None, None, 10)
           .unwrap();
        if rows.iter().any(|r| r.status == "ok") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        rows.iter().any(|r| r.status == "ok"),
        "expected an ok row, got: {rows:?}"
    );
    let ok_row = rows.iter().find(|r| r.status == "ok").unwrap();
    assert_eq!(ok_row.requested_model.as_deref(), Some("quota-primary"));
    assert_eq!(ok_row.actual_model.as_deref(), Some("group-backup"));
    assert_eq!(ok_row.capability_group.as_deref(), Some("coding-strong"));
    assert!(ok_row.failover_reason.is_some());
    server.abort();
    quota_server.abort();
}

#[test]
fn sanitize_log_payload_scrubs_base64_and_truncates_oversized_bodies() {
    let big_b64 = "A".repeat(400);
    let with_images = json!({
        "messages": [
            {
                "role": "user",
                "content": [
                    { "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{big_b64}") } },
                    { "type": "image", "source": { "type": "base64", "data": big_b64 } }
                ]
            }
        ]
    });
    let scrubbed = sanitize_log_payload(&with_images);
    let scrubbed_str = scrubbed.to_string();
    assert!(!scrubbed_str.contains(&"A".repeat(50)));
    assert!(scrubbed_str.contains("base64_image_omitted"));

    let oversized = json!({
        "huge": "x".repeat(90_000)
    });
    let truncated = sanitize_log_payload(&oversized);
    assert_eq!(truncated["_truncated"], true);
}

#[tokio::test]
async fn retries_stream_when_upstream_only_sends_keepalive_comments() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_for_route = hits.clone();

    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let hits = hits_for_route.clone();
            async move {
                let n = hits.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let stream = futures::stream::unfold(0u8, |step| async move {
                        if step < 15 {
                            tokio::time::sleep(Duration::from_millis(40)).await;
                            Some((
                                Ok::<_, std::io::Error>(axum::body::Bytes::from(": keepalive\n\n")),
                                step + 1,
                            ))
                        } else {
                            None
                        }
                    });
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from_stream(stream))
                        .unwrap()
                } else {
                    let body = concat!(
                        "data: {\"id\":\"k2\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"OK\"}}]}\n\n",
                        "data: {\"id\":\"k2\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":6,\"completion_tokens\":2,\"total_tokens\":8}}\n\n",
                        "data: [DONE]\n\n"
                    );
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(body))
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

    let client = ApiLlmClient::new(None, "m")
        .unwrap()
        .with_stall_timeout(Duration::from_millis(200));
    client
        .register_route(ModelRoute {
            model_id: "m".into(),
            provider_id: "p".into(),
            vendor: Vendor::OpenAi,
            protocol: Protocol::OpenAiChat,
            upstream_model: "m".into(),
            base_url: format!("http://{addr}/v1"),
            endpoint_path: None,
            api_key: "k".into(),
            extra_headers: json!({}),
            context_tokens: 128_000,
            strict_protocol: false,
        })
        .await;

    let started = Instant::now();
    let resp = client
        .complete(
            CompletionRequest {
                model: "m".into(),
                messages: vec![LlmMessage::user("hello")],
                ..Default::default()
            },
            None,
            None,
        )
        .await
        .unwrap();

    assert_eq!(resp.content, "OK");
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    assert!(started.elapsed() < Duration::from_secs(3));
    server.abort();
}

#[tokio::test]
async fn retries_stream_on_truncated_tool_call_json_eof() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_for_route = hits.clone();

    let app = Router::new().route(
        "/v1/responses",
        post(move || {
            let hits = hits_for_route.clone();
            async move {
                let n = hits.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let partial = concat!(
                        "event: response.output_item.added\n",
                        r#"data: {"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"tc-trunc","name":"write","arguments":""}}"#,
                        "\n\n",
                        "event: response.function_call_arguments.delta\n",
                        r#"data: {"type":"response.function_call_arguments.delta","output_index":0,"delta":"{\"path\":\"src/config.rs\",\"content\":\"unterminated"}"#,
                        "\n\n"
                    );
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(partial))
                        .unwrap()
                } else {
                    let complete = concat!(
                        "event: response.completed\n",
                        r#"data: {"type":"response.completed","response":{"id":"r-ok","status":"completed","usage":{"input_tokens":10,"output_tokens":8},"output":[{"type":"function_call","call_id":"tc-ok","name":"write","arguments":"{\"path\":\"src/config.rs\",\"content\":\"fn ok() {}\"}"}]}}"#,
                        "\n\n"
                    );
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(complete))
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

    let client = ApiLlmClient::new(None, "m").unwrap();
    client
        .register_route(ModelRoute {
            model_id: "m".into(),
            provider_id: "p".into(),
            vendor: Vendor::OpenAi,
            protocol: Protocol::OpenAiResponses,
            upstream_model: "m".into(),
            base_url: format!("http://{addr}/v1"),
            endpoint_path: None,
            api_key: "k".into(),
            extra_headers: json!({}),
            context_tokens: 128_000,
            strict_protocol: false,
        })
        .await;

    let resp = client
        .complete(
            CompletionRequest {
                model: "m".into(),
                messages: vec![LlmMessage::user("write config")],
                ..Default::default()
            },
            None,
            None,
        )
        .await
        .unwrap();

    assert_eq!(resp.tool_calls.len(), 1);
    assert_eq!(resp.tool_calls[0].id, "tc-ok");
    assert_eq!(resp.tool_calls[0].arguments["path"], "src/config.rs");
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    server.abort();
}

