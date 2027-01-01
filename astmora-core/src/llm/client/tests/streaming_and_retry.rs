#![allow(unused_imports)]
use super::*;

/// 工单 #6: when the vendor *normally terminates* the stream right after hitting
/// `max_output_tokens` mid tool-call JSON (`finish_reason: "length"` + `[DONE]`, or
/// `response.incomplete`), the client must NOT reconnect with the same capped payload
/// (that burns ~120-150s before `turn_loop` can escalate). It must surface the error at
/// once so the engine escalates `max_output_tokens` immediately.
#[tokio::test]
async fn skips_same_cap_stream_retry_on_terminal_truncated_tool_call_json() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    // --- Chat Completions: finish_reason "length" + [DONE], tool args JSON cut mid-string.
    let chat_hits = Arc::new(AtomicUsize::new(0));
    let chat_hits_route = chat_hits.clone();
    let chat_app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let hits = chat_hits_route.clone();
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                let body = concat!(
                    r#"data: {"id":"c1","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"tc-cut","type":"function","function":{"name":"write","arguments":"{\"path\":\"src/lib.rs\",\"content\":\"fn unfinished() {"}}]}}]}"#,
                    "\n\n",
                    r#"data: {"id":"c1","choices":[{"index":0,"delta":{},"finish_reason":"length"}],"usage":{"prompt_tokens":20,"completion_tokens":6144,"total_tokens":6164}}"#,
                    "\n\n",
                    "data: [DONE]\n\n"
                );
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Body::from(body))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let chat_addr = listener.local_addr().unwrap();
    let chat_server = tokio::spawn(async move {
        let _ = axum::serve(listener, chat_app).await;
    });

    let client = ApiLlmClient::new(None, "m").unwrap();
    client
        .register_route(ModelRoute {
            model_id: "m".into(),
            provider_id: "p".into(),
            vendor: Vendor::OpenAi,
            protocol: Protocol::OpenAiChat,
            upstream_model: "m".into(),
            base_url: format!("http://{chat_addr}/v1"),
            endpoint_path: None,
            api_key: "k".into(),
            extra_headers: json!({}),
            context_tokens: 128_000,
            strict_protocol: false,
        })
        .await;

    let err = client
        .complete(
            CompletionRequest {
                model: "m".into(),
                messages: vec![LlmMessage::user("write lib")],
                ..Default::default()
            },
            None,
            None,
        )
        .await
        .expect_err("terminal length-cut must surface as StreamError, not reconnect");
    let msg = err.to_string();
    assert!(
        msg.contains("truncated tool call arguments JSON"),
        "unexpected error: {msg}"
    );
    assert_eq!(
        chat_hits.load(Ordering::SeqCst),
        1,
        "terminal truncation must not trigger same-cap stream retries"
    );
    chat_server.abort();

    // --- Responses: response.incomplete with tool args JSON cut mid-string.
    let resp_hits = Arc::new(AtomicUsize::new(0));
    let resp_hits_route = resp_hits.clone();
    let resp_app = Router::new().route(
        "/v1/responses",
        post(move || {
            let hits = resp_hits_route.clone();
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                let body = concat!(
                    "event: response.output_item.added\n",
                    r#"data: {"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"tc-inc","name":"edit","arguments":""}}"#,
                    "\n\n",
                    "event: response.function_call_arguments.delta\n",
                    r#"data: {"type":"response.function_call_arguments.delta","output_index":0,"delta":"{\"path\":\"a.rs\",\"old_text\":\"x\",\"new_text\":\"unterminated"}"#,
                    "\n\n",
                    "event: response.incomplete\n",
                    r#"data: {"type":"response.incomplete","response":{"id":"r-inc","status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"usage":{"input_tokens":12,"output_tokens":6144}}}"#,
                    "\n\n"
                );
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Body::from(body))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let resp_addr = listener.local_addr().unwrap();
    let resp_server = tokio::spawn(async move {
        let _ = axum::serve(listener, resp_app).await;
    });

    let client = ApiLlmClient::new(None, "m").unwrap();
    client
        .register_route(ModelRoute {
            model_id: "m".into(),
            provider_id: "p".into(),
            vendor: Vendor::OpenAi,
            protocol: Protocol::OpenAiResponses,
            upstream_model: "m".into(),
            base_url: format!("http://{resp_addr}/v1"),
            endpoint_path: None,
            api_key: "k".into(),
            extra_headers: json!({}),
            context_tokens: 128_000,
            strict_protocol: false,
        })
        .await;

    let err = client
        .complete(
            CompletionRequest {
                model: "m".into(),
                messages: vec![LlmMessage::user("edit a")],
                ..Default::default()
            },
            None,
            None,
        )
        .await
        .expect_err("terminal incomplete must surface as StreamError, not reconnect");
    let msg = err.to_string();
    assert!(
        msg.contains("truncated tool call arguments JSON"),
        "unexpected error: {msg}"
    );
    assert_eq!(
        resp_hits.load(Ordering::SeqCst),
        1,
        "terminal truncation must not trigger same-cap stream retries"
    );
    resp_server.abort();
}

#[tokio::test]
async fn complete_retries_transient_instant_inference_http_400_and_recovers() {
    use axum::{body::Body, http::StatusCode, response::Response, routing::post, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let transient_hits = Arc::new(AtomicUsize::new(0));
    let transient_hits_route = transient_hits.clone();
    let invalid_hits = Arc::new(AtomicUsize::new(0));
    let invalid_hits_route = invalid_hits.clone();

    let app = Router::new()
        .route(
            "/transient/v1/responses",
            post(move || {
                let hits = transient_hits_route.clone();
                async move {
                    let n = hits.fetch_add(1, Ordering::SeqCst);
                    if n < 2 {
                        Response::builder()
                            .status(StatusCode::BAD_REQUEST)
                            .header("retry-after", "0")
                            .body(Body::from(
                                r#"{"error":{"message":"Provider API error: Insufficient quota available for instant inference."}}"#,
                            ))
                            .unwrap()
                    } else {
                        let sse = concat!(
                            "event: response.completed\n",
                            r#"data: {"type":"response.completed","response":{"id":"r-rec","status":"completed","output_text":"RECOVERED_400","usage":{"input_tokens":10,"output_tokens":4},"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"RECOVERED_400"}]}]}}"#,
                            "\n\n"
                        );
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(Body::from(sse))
                            .unwrap()
                    }
                }
            }),
        )
        .route(
            "/invalid/v1/responses",
            post(move || {
                let hits = invalid_hits_route.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    Response::builder()
                        .status(StatusCode::BAD_REQUEST)
                        .header("retry-after", "0")
                        .body(Body::from(
                            r#"{"error":{"type":"invalid_request_error","message":"context_length_exceeded"}}"#,
                        ))
                        .unwrap()
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = ApiLlmClient::new(None, "m-transient").unwrap();
    client
        .register_route(ModelRoute {
            model_id: "m-transient".into(),
            provider_id: "p-transient".into(),
            vendor: Vendor::OpenAi,
            protocol: Protocol::OpenAiResponses,
            upstream_model: "m".into(),
            base_url: format!("http://{addr}/transient/v1"),
            endpoint_path: None,
            api_key: "k".into(),
            extra_headers: json!({}),
            context_tokens: 128_000,
            strict_protocol: false,
        })
        .await;
    client
        .register_route(ModelRoute {
            model_id: "m-invalid".into(),
            provider_id: "p-invalid".into(),
            vendor: Vendor::OpenAi,
            protocol: Protocol::OpenAiResponses,
            upstream_model: "m".into(),
            base_url: format!("http://{addr}/invalid/v1"),
            endpoint_path: None,
            api_key: "k".into(),
            extra_headers: json!({}),
            context_tokens: 128_000,
            strict_protocol: false,
        })
        .await;

    let ok = client
        .complete(
            CompletionRequest {
                model: "m-transient".into(),
                window_id: Some("fork-aaaabbbb".into()),
                messages: vec![LlmMessage::user("hi")],
                ..Default::default()
            },
            None,
            None,
        )
        .await
        .expect("transient quota HTTP 400 should recover on 3rd attempt");
    assert_eq!(ok.content, "RECOVERED_400");
    assert_eq!(transient_hits.load(Ordering::SeqCst), 3);

    let err = client
        .complete(
            CompletionRequest {
                model: "m-invalid".into(),
                messages: vec![LlmMessage::user("hi")],
                ..Default::default()
            },
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, LlmError::UpstreamHttp(400, _)));
    assert_eq!(invalid_hits.load(Ordering::SeqCst), 1);

    server.abort();
}

#[tokio::test]
async fn retries_mid_stream_disconnect_after_speculative_tool_call_on_responses() {
    use axum::{body::Body, http::StatusCode, response::Response, routing::post, Router};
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
                    let stream = futures::stream::iter(vec![
                        Ok::<_, std::io::Error>(axum::body::Bytes::from(concat!(
                            "event: response.output_item.done\n",
                            r#"data: {"type":"response.output_item.done","output_index":0,"item":{"type":"function_call","call_id":"tc-spec-1","name":"grep","arguments":"{\"pattern\":\"foo\"}"}}"#,
                            "\n\n"
                        ))),
                        Err(std::io::Error::new(
                            std::io::ErrorKind::ConnectionReset,
                            "simulated mid-stream reset after speculative tool call",
                        )),
                    ]);
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from_stream(stream))
                        .unwrap()
                } else {
                    let sse = concat!(
                        "event: response.completed\n",
                        r#"data: {"type":"response.completed","response":{"id":"r-spec-ok","status":"completed","usage":{"input_tokens":10,"output_tokens":5},"output":[{"type":"function_call","call_id":"tc-spec-1","name":"grep","arguments":"{\"pattern\":\"foo\"}"}]}}"#,
                        "\n\n"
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

    let (ev_tx, _ev_rx) = mpsc::unbounded_channel();
    let resp = client
        .complete(
            CompletionRequest {
                model: "m".into(),
                window_id: Some("fork-spec1234".into()),
                messages: vec![LlmMessage::user("search foo")],
                ..Default::default()
            },
            Some(ev_tx),
            None,
        )
        .await
        .expect("should reconnect cleanly after speculative read-only tool call");

    assert_eq!(hits.load(Ordering::SeqCst), 2);
    assert_eq!(resp.tool_calls.len(), 1);
    assert_eq!(resp.tool_calls[0].name, "grep");
    server.abort();
}

#[tokio::test]
async fn scan_and_test_provider_auto_picks_chat_model_and_reports_reply() {
    let app = Router::new()
        .route(
            "/v1/models",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth != "Bearer sk-probe-ok" {
                    return (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "error": { "message": "invalid api key" } })),
                    );
                }
                (
                    StatusCode::OK,
                    Json(json!({
                        "data": [
                            { "id": "text-embedding-3-small" },
                            { "id": "gpt-4o-mini" },
                            { "id": "gpt-4o-mini" },
                            { "id": "bad-*" }
                        ]
                    })),
                )
            }),
        )
        .route(
            "/v1/chat/completions",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth != "Bearer sk-probe-ok" {
                    return Response::builder()
                        .status(StatusCode::UNAUTHORIZED)
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"error":{"message":"invalid api key"}}"#))
                        .unwrap();
                }
                let model = body
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let sse = format!(
                    "data: {{\"id\":\"t1\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"OK ({model})\"}}}}]}}\n\ndata: [DONE]\n\n"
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

    let client = ApiLlmClient::new(None, "").unwrap();
    let provider = ProviderConfig {
        id: "demo".into(),
        vendor: "openai".into(),
        base_url: format!("http://{addr}/v1"),
        api_key: "sk-probe-ok".into(),
        default_protocol: Protocol::OpenAiChat,
        extra_headers: json!({}),
        enabled: true,
    };

    let scan = client.scan_provider_models(&provider).await;
    assert!(scan.ok, "scan error: {:?}", scan.error);
    assert_eq!(scan.discovered_count, 2);
    assert_eq!(
        scan.model_ids,
        vec![
            "gpt-4o-mini".to_owned(),
            "text-embedding-3-small".to_owned()
        ]
    );

    let test = client.test_provider(&provider, None).await;
    assert!(test.ok, "test error: {:?}", test.error);
    assert_eq!(test.model.as_deref(), Some("gpt-4o-mini"));
    assert_eq!(test.reply_preview.as_deref(), Some("OK (gpt-4o-mini)"));

    let bad_key = ProviderConfig {
        api_key: "sk-wrong".into(),
        ..provider
    };
    let failed = client.scan_provider_models(&bad_key).await;
    assert!(!failed.ok);
    assert_eq!(failed.status_code, Some(401));
    assert!(
        failed
            .error
            .as_deref()
            .is_some_and(|e| e.contains("invalid api key")),
        "unexpected error: {:?}",
        failed.error
    );

    server.abort();
}

#[tokio::test]
async fn scan_provider_sends_anthropic_headers() {
    let app = Router::new().route(
        "/v1/models",
        get(|headers: HeaderMap| async move {
            let key = headers
                .get("x-api-key")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            let ver = headers
                .get("anthropic-version")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if key == "sk-ant-123" && ver == "2023-06-01" {
                (
                    StatusCode::OK,
                    Json(json!({ "data": [{ "id": "claude-sonnet-4-5" }] })),
                )
            } else {
                (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({ "error": { "message": "missing anthropic headers" } })),
                )
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = ApiLlmClient::new(None, "").unwrap();
    let provider = ProviderConfig {
        id: "anthropic".into(),
        vendor: "anthropic".into(),
        base_url: format!("http://{addr}"),
        api_key: "sk-ant-123".into(),
        default_protocol: Protocol::AnthropicMessages,
        extra_headers: json!({}),
        enabled: true,
    };
    let scan = client.scan_provider_models(&provider).await;
    assert!(scan.ok, "scan error: {:?}", scan.error);
    assert_eq!(scan.model_ids, vec!["claude-sonnet-4-5".to_owned()]);
    server.abort();
}

#[tokio::test]
async fn upstream_router_502s_do_not_open_the_provider_circuit_breaker() {
    // Task #31: 2026-12-08 05:02-05:08, five 502 router_error responses
    // ({"error":{"message":"all upstreams failed","type":"router_error"}})
    // from five different agents tripped the GLOBAL env-default breaker
    // in 13 seconds. Router-side failures are upstream-class: the gateway
    // is alive, its backing upstreams are down; they must not count.
    let store = LlmStore::open_in_memory().unwrap();
    let client = ApiLlmClient::new(Some(store), "m").unwrap();

    let prod_err = LlmError::UpstreamHttp(
        502,
        "{\"error\":{\"message\":\"all upstreams failed\",\"type\":\"router_error\"}}".into(),
    );
    assert!(
        prod_err.is_upstream_class(),
        "502 router_error must be upstream-class"
    );
    assert!(
        !prod_err.is_network_class(),
        "TCP layer was fine — not network-class"
    );
    for _ in 0..(CIRCUIT_FAILURE_THRESHOLD * 3) {
        client.mark_failure_excluding_network("env-default", &prod_err);
    }
    assert!(
        client.check_circuit("env-default").is_ok(),
        "upstream-router-class 502s must not open the provider circuit breaker"
    );

    // 503 overloaded / plain 502 exhaustion wording are upstream-class too.
    assert!(LlmError::UpstreamHttp(503, "overloaded".into()).is_upstream_class());
    assert!(
        LlmError::UpstreamHttp(502, "no available upstream for model".into())
            .is_upstream_class()
    );
    // Non-5xx upstream mentions (e.g. 404 model not found) stay genuine.
    assert!(
        !LlmError::UpstreamHttp(404, "upstream model not found".into()).is_upstream_class()
    );
    // Genuine model errors keep counting (control, mirrors legacy test).
    let genuine = LlmError::UpstreamHttp(400, "invalid_request_error".into());
    assert!(!genuine.is_upstream_class());
    for _ in 0..CIRCUIT_FAILURE_THRESHOLD {
        client.mark_failure_excluding_network("genuine-lane", &genuine);
    }
    assert!(matches!(
        client.check_circuit("genuine-lane"),
        Err(LlmError::CircuitOpen(_))
    ));
}

#[tokio::test]
async fn circuit_open_error_carries_actionable_cooldown_context() {
    // Task #31 requirement 3: the CircuitOpen error must tell in-flight
    // lanes the provider, remaining cooldown and retry hint so they can
    // distinguish "wait 30s" from a real hard failure.
    let store = LlmStore::open_in_memory().unwrap();
    let client = ApiLlmClient::new(Some(store), "m").unwrap();
    let genuine = LlmError::UpstreamHttp(400, "invalid_request_error".into());
    for _ in 0..CIRCUIT_FAILURE_THRESHOLD {
        client.mark_failure_excluding_network("env-default", &genuine);
    }
    let Err(err) = client.check_circuit("env-default") else {
        panic!("breaker should be open after 5 genuine failures");
    };
    let msg = err.to_string();
    assert!(msg.contains("env-default"), "{msg}");
    assert!(msg.contains("remaining_cooldown_secs="), "{msg}");
    assert!(msg.contains("retry_after="), "{msg}");
    assert!(msg.contains("opened_at="), "{msg}");
}

#[test]
fn router_error_text_classification_boundaries() {
    // Real production bodies from llm_call_logs id 20875-20880.
    assert!(is_router_error_text(
        "HTTP 502: {\"error\":{\"message\":\"all upstreams failed\",\"type\":\"router_error\"}}"
    ));
    assert!(is_router_error_text("gateway upstream unavailable"));
    assert!(is_router_error_text("router_error"));
    // Model-level wording must NOT be upstream-class.
    assert!(!is_router_error_text("invalid_request_error"));
    assert!(!is_router_error_text("model not found"));
    assert!(!is_router_error_text("context length exceeded"));
}

#[tokio::test]
async fn local_providers_includes_env_memory_routes_and_excludes_compute_share_proxies() {
    let store = LlmStore::open_in_memory().unwrap();
    let client = ApiLlmClient::new(Some(store), "glm-5.3").unwrap();
    client.register_route_sync(ModelRoute {
        model_id: "glm-5.3".into(),
        provider_id: "env-default".into(),
        vendor: Vendor::OpenAi,
        protocol: Protocol::OpenAiResponses,
        upstream_model: "glm-5.3".into(),
        base_url: "http://192.168.31.104:8317".into(),
        endpoint_path: None,
        api_key: "sk-local".into(),
        extra_headers: json!({}),
        context_tokens: 128_000,
        strict_protocol: false,
    });
    client.register_route_sync(ModelRoute {
        model_id: "share~node1~prov1~gpt-5".into(),
        provider_id: "share.node1%3Aprov1".into(),
        vendor: Vendor::OpenAi,
        protocol: Protocol::OpenAiResponses,
        upstream_model: "gpt-5".into(),
        base_url: "http://127.0.0.1:8000/api/compute-share/proxy/node1/prov1".into(),
        endpoint_path: None,
        api_key: String::new(),
        extra_headers: json!({}),
        context_tokens: 128_000,
        strict_protocol: true,
    });

    let providers = client.local_providers();
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].id, "env-default");
    assert_eq!(providers[0].base_url, "http://192.168.31.104:8317");
    assert!(providers[0].enabled);
}

#[tokio::test]
async fn oauth_provider_hydrates_bearer_filters_visibility_and_refreshes_on_401() {
    use axum::{
        extract::Form,
        http::{HeaderMap, StatusCode},
        routing::{get, post},
        Json, Router,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    let refresh_count = Arc::new(AtomicUsize::new(0));
    let refresh_count_srv = refresh_count.clone();

    let app = Router::new()
        .route(
            "/oauth/token",
            post(move |Form(form): Form<HashMap<String, String>>| {
                let hits = refresh_count_srv.clone();
                async move {
                    assert_eq!(form.get("grant_type").map(String::as_str), Some("refresh_token"));
                    assert_eq!(form.get("refresh_token").map(String::as_str), Some("rt-old"));
                    hits.fetch_add(1, Ordering::SeqCst);
                    Json(json!({
                        "access_token": "tok-fresh",
                        "refresh_token": "rt-new",
                        "expires_in": 3600,
                        "scope": crate::llm::oauth::OPENAI_OAUTH_SCOPE,
                    }))
                }
            }),
        )
        .route(
            "/v1/models",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth == "Bearer tok-stale" {
                    return (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "error": { "message": "expired token" } })),
                    );
                }
                assert_eq!(auth, "Bearer tok-fresh");
                (
                    StatusCode::OK,
                    Json(json!({
                        "models": [
                            { "slug": "gpt-5.4", "display_name": "GPT-5.4", "visibility": "list" },
                            { "slug": "gpt-5.4-hidden", "display_name": "Hidden", "visibility": "hide" }
                        ]
                    })),
                )
            }),
        )
        .route(
            "/v1/responses",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                assert_eq!(auth, "Bearer tok-fresh");
                assert_eq!(body.get("store").and_then(Value::as_bool), Some(false));
                assert_eq!(body.get("stream").and_then(Value::as_bool), Some(true));
                assert!(
                    body.get("max_output_tokens").is_none(),
                    "Sign in with ChatGPT /v1/responses rejects max_output_tokens"
                );
                assert!(
                    body.get("temperature").is_none(),
                    "Sign in with ChatGPT /v1/responses rejects temperature"
                );
                assert!(
                    body.get("prompt_cache_key").is_none(),
                    "Sign in with ChatGPT /v1/responses rejects prompt_cache_key"
                );
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": "resp_1",
                        "output_text": "OK",
                        "status": "completed"
                    })),
                )
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let store = LlmStore::open_in_memory().unwrap();
    let base_url = format!("http://{addr}/v1");
    store
        .upsert_provider(&ProviderConfig {
            id: "openai".into(),
            vendor: "openai".into(),
            base_url: base_url.clone(),
            api_key: String::new(),
            default_protocol: Protocol::OpenAiResponses,
            extra_headers: json!({}),
            enabled: true,
        })
        .unwrap();
    store
        .upsert_provider_oauth(&crate::llm::ProviderOAuthRecord {
            provider_id: "openai".into(),
            vendor: "openai".into(),
            client_id: "oaiapp_test".into(),
            access_token: "tok-stale".into(),
            refresh_token: "rt-old".into(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
            scope: crate::llm::oauth::OPENAI_OAUTH_SCOPE.into(),
            account_email: Some("dev@example.com".into()),
            account_name: Some("Dev".into()),
            account_sub: Some("sub-1".into()),
            updated_at: Utc::now(),
        })
        .unwrap();

    let client = ApiLlmClient::new(Some(store.clone()), "gpt-5.4")
        .unwrap()
        .with_oauth_endpoints(OpenAiOAuthEndpoints {
            authorize_url: format!("http://{addr}/oauth/authorize"),
            token_url: format!("http://{addr}/oauth/token"),
            revoke_url: format!("http://{addr}/oauth/revoke"),
            resource: base_url.clone(),
            agent_name_hint: "Astmora".into(),
            preferred_port: None,
        });

    let provider = store.list_providers().unwrap().pop().unwrap();
    let scan = client.scan_provider_models(&provider).await;
    assert!(scan.ok, "scan failed: {:?}", scan.error);
    assert_eq!(scan.model_ids, vec!["gpt-5.4"]);
    assert_eq!(refresh_count.load(Ordering::SeqCst), 1);

    let test_rep = client.test_provider(&provider, Some("gpt-5.4")).await;
    assert!(test_rep.ok, "test failed: {:?}", test_rep.error);
    assert_eq!(test_rep.reply_preview.as_deref(), Some("OK"));
    // Second call reused the freshly rotated token without extra refresh.
    assert_eq!(refresh_count.load(Ordering::SeqCst), 1);

    // Global scan_upstream_models also discovers `slug` models via OAuth.
    let scanned = client.scan_upstream_models(true).await;
    assert!(scanned.contains_key("gpt-5.4"));
    assert!(!scanned.contains_key("gpt-5.4-hidden"));

    // Sanitizer hoists system messages into required top-level `instructions`,
    // forces `store: false` / `stream: true`, and strips unsupported params.
    let mut raw = json!({
        "model": "gpt-5.4",
        "store": true,
        "stream": false,
        "max_output_tokens": 4096,
        "temperature": 0.2,
        "prompt_cache_key": "astmora:hub:main",
        "input": [
            { "type": "message", "role": "system", "content": [{ "type": "input_text", "text": "Be concise." }] },
            { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "Hi" }] }
        ]
    });
    sanitize_openai_oauth_responses_payload(&mut raw);
    assert_eq!(raw["store"], json!(false));
    assert_eq!(raw["stream"], json!(true));
    assert_eq!(raw["instructions"], json!("Be concise."));
    assert!(raw.get("max_output_tokens").is_none());
    assert!(raw.get("temperature").is_none());
    assert!(raw.get("prompt_cache_key").is_none());
    let input = raw["input"].as_array().unwrap();
    assert_eq!(input.len(), 1);
    assert_eq!(input[0]["role"], json!("user"));

    let mut no_sys = json!({
        "model": "gpt-5.4",
        "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "Ping" }] }]
    });
    sanitize_openai_oauth_responses_payload(&mut no_sys);
    assert!(
        no_sys["instructions"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty()),
        "OAuth responses payload must always provide non-empty top-level instructions"
    );

    // Foreign Responses item IDs (e.g. `<32hex>_rs`, `_msg`, `_fc`) are dropped/stripped
    // while genuine OpenAI `rs_...` encrypted reasoning and `function_call.call_id` stay intact.
    let mut cross_provider = json!({
        "model": "gpt-5.6-luna",
        "input": [
            {
                "type": "reasoning",
                "id": "076375cef9d29f45b99a31efc6fb3ea7_rs",
                "encrypted_content": "foreign_blob",
                "summary": []
            },
            {
                "type": "reasoning",
                "id": "rs_openai_valid",
                "encrypted_content": "openai_blob",
                "summary": []
            },
            {
                "type": "message",
                "id": "076375cef9d29f45b99a31efc6fb3ea7_msg",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": "hi" }]
            },
            {
                "type": "function_call",
                "id": "076375cef9d29f45b99a31efc6fb3ea7_fc",
                "call_id": "call_abc",
                "name": "read",
                "arguments": "{}"
            },
            {
                "type": "message",
                "role": "user",
                "content": [{ "type": "input_text", "text": "next" }]
            }
        ]
    });
    sanitize_openai_oauth_responses_payload(&mut cross_provider);
    let cleaned = cross_provider["input"].as_array().unwrap();
    assert_eq!(cleaned.len(), 4);
    assert_eq!(cleaned[0]["type"], json!("reasoning"));
    assert_eq!(cleaned[0]["id"], json!("rs_openai_valid"));
    assert_eq!(cleaned[1]["type"], json!("message"));
    assert!(cleaned[1].get("id").is_none());
    assert_eq!(cleaned[2]["type"], json!("function_call"));
    assert!(cleaned[2].get("id").is_none());
    assert_eq!(cleaned[2]["call_id"], json!("call_abc"));
    assert_eq!(cleaned[3]["role"], json!("user"));

    // Fallback stripper detects OpenAI 400 replay errors and strips all reasoning/ids.
    assert!(is_responses_replay_artifact_400(
        "Invalid 'input[0].id': '076375cef9d29f45b99a31efc6fb3ea7_rs'. Expected an ID that begins with 'rs'."
    ));
    assert!(is_responses_replay_artifact_400(
        "Could not verify encrypted_content for reasoning item."
    ));
    assert!(strip_responses_replay_artifacts(&mut cross_provider));
    let stripped = cross_provider["input"].as_array().unwrap();
    assert_eq!(stripped.len(), 3);
    assert!(stripped.iter().all(|i| i["type"] != json!("reasoning")));
    assert!(stripped.iter().all(|i| i.get("id").is_none()));
    assert_eq!(stripped[1]["call_id"], json!("call_abc"));
}

