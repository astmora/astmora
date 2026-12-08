use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use async_trait::async_trait;
use axum::{
    body::Body,
    extract::{ConnectInfo, Extension, Path as AxumPath},
    http::{Request, StatusCode},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::sync::{watch, Mutex};
use tower::util::ServiceExt;

use astmora_server::{
    browser::BrowserManager,
    bus::AttentionBus,
    capability::CapabilityRegistry,
    channels::{
        crypto::{
            feishu_encrypt_payload, hmac_sha256_hex, sha1_sorted_signature, wecom_encrypt_envelope,
        },
        ChannelManager,
    },
    config::ConfigStore,
    daemon::{DaemonManager, UpdateDaemonAuthRequest},
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentConfig, AgentStore, ArchiveStore, CredentialStore, DataPaths,
        HubTaskStore, SessionStore,
    },
    groups::GroupManager,
    http::{router_with_all_extensions_daemon_mesh_groups_wecom_and_channels, AppState},
    llm::{
        AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink, LlmClient,
        LlmError, LlmHub, LlmStore, MessageRole,
    },
    memory::MemoryStore,
    mesh::MeshManager,
    moralink::MoraLinkBridge,
    projects::ProjectStore,
    runtime::{CompactPolicy, Runtime, RuntimeMode},
    web_access::ServerWebAccess,
    wecom::WeComBridge,
};

#[derive(Clone)]
struct RecordedLlmCall {
    messages_len: usize,
    last_user: String,
}

#[derive(Clone)]
struct EchoLlm {
    calls: Arc<Mutex<Vec<RecordedLlmCall>>>,
}

impl EchoLlm {
    fn new() -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

#[async_trait]
impl LlmClient for EchoLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        _events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let last_user = req
            .messages
            .iter()
            .rev()
            .find(|m| m.role == MessageRole::User)
            .map(|m| m.content.clone())
            .unwrap_or_default();
        let agent_id = req
            .agent_id
            .clone()
            .unwrap_or_else(|| "intelligence-hub".to_owned());
        self.calls.lock().await.push(RecordedLlmCall {
            messages_len: req.messages.len(),
            last_user: last_user.clone(),
        });
        if last_user.contains("你好个人微信") || last_user.contains("tg-hello") {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        Ok(CompletionResponse {
            id: "echo-resp-1".into(),
            model: req.model,
            provider_id: "echo".into(),
            content: format!("agent={agent_id} echo: {last_user}"),
            ..Default::default()
        })
    }
}

struct TestHarness {
    app: Router,
    channels: ChannelManager,
    daemon: DaemonManager,
    llm_calls: Arc<Mutex<Vec<RecordedLlmCall>>>,
    _tmp: tempfile::TempDir,
}

async fn setup_harness() -> TestHarness {
    let tmp = tempdir().unwrap();
    let workspace_root = tmp.path().join("workspace");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&workspace_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let paths = DataPaths::from_data_dir(data_dir.clone());
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();
    let config = ConfigStore::from_shared(shared_db.clone()).unwrap();
    let credentials = CredentialStore::from_shared(paths.data_dir(), shared_db.clone()).unwrap();
    let llm_store = LlmStore::from_shared(shared_db.clone()).unwrap();
    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::new(Some(llm_store), "echo").unwrap()),
        AcpRuntime::default(),
    );

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut coder = AgentConfig::default_hub();
    coder.id = "coder".to_owned();
    coder.name = "代码专家".to_owned();
    coder.is_hub = false;
    agents.create(coder).unwrap();

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared_db.clone()).unwrap();
    let projects = ProjectStore::from_shared(shared_db, None).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace_root);

    let echo_llm = Arc::new(EchoLlm::new());
    let llm_calls = echo_llm.calls.clone();

    let runtime = Runtime::with_custom_client(
        echo_llm,
        AcpRuntime::default(),
        "echo-model",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        &workspace_root,
    )
    .with_credentials(credentials.clone())
    .with_runtime_mode(RuntimeMode::ConsumerApp);

    let browser_mgr = BrowserManager::new(data_dir.clone());
    let moralink = MoraLinkBridge::new_isolated(credentials.clone(), config.clone());
    let web_access = ServerWebAccess::new(config.clone(), &workspace_root);
    let daemon = DaemonManager::new(
        config.clone(),
        workspace_root.clone(),
        8000,
        "127.0.0.1:8000".to_owned(),
    );
    let mesh = MeshManager::new(config.clone(), tmp.path().join("home"));
    let groups = GroupManager::new(config.clone(), mesh.clone(), bus.clone());
    let wecom = WeComBridge::new(runtime.clone(), config.clone(), credentials);
    let channels = ChannelManager::new(data_dir, runtime.clone(), bus.clone()).unwrap();

    let app = router_with_all_extensions_daemon_mesh_groups_wecom_and_channels(
        AppState {
            llm,
            runtime,
            workspace_root,
            bus,
            devices,
            projects,
            config,
        },
        browser_mgr,
        moralink,
        web_access,
        daemon.clone(),
        mesh,
        groups,
        wecom,
        channels.clone(),
    );

    TestHarness {
        app,
        channels,
        daemon,
        llm_calls,
        _tmp: tmp,
    }
}

async fn send_json(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let req_body = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(b.to_string())
    } else {
        Body::empty()
    };
    let resp = app
        .clone()
        .oneshot(builder.body(req_body).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let parsed = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, parsed)
}

async fn spawn_mock_server(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn channel_crud_secret_masking_and_preservation() {
    let h = setup_harness().await;

    // 1. Create a WeCom channel with sensitive fields.
    let (code, created) = send_json(
        &h.app,
        "POST",
        "/api/channels",
        Some(json!({
            "kind": "wecom",
            "name": "企微测试应用",
            "default_agent_id": "intelligence-hub",
            "config": {
                "corp_id": "ww_test_1",
                "agent_id": "1000002",
                "corp_secret": "sec-123",
                "callback_token": "tok-1",
                "encoding_aes_key": "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFw"
            }
        })),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "create failed: {created}");
    let ch_id = created["channel"]["id"].as_str().unwrap().to_owned();
    assert_eq!(created["channel"]["status"]["state"], json!("connected"));
    assert_eq!(
        created["channel"]["webhook_path"],
        json!(format!("/api/channels/wecom/{ch_id}/webhook"))
    );
    assert!(created["channel"]["config"].get("corp_secret").is_none());
    assert_eq!(created["channel"]["config"]["has_corp_secret"], json!(true));
    assert_eq!(
        created["channel"]["config"]["has_callback_token"],
        json!(true)
    );

    // 2. List channels never exposes secret plaintext.
    let (list_code, list_resp) = send_json(&h.app, "GET", "/api/channels", None).await;
    assert_eq!(list_code, StatusCode::OK);
    assert_eq!(list_resp["channels"].as_array().unwrap().len(), 1);
    assert!(list_resp["channels"][0]["config"]
        .get("corp_secret")
        .is_none());

    // 3. Update channel leaving corp_secret empty preserves saved secret.
    let (upd_code, upd_resp) = send_json(
        &h.app,
        "PUT",
        &format!("/api/channels/{ch_id}"),
        Some(json!({
            "name": "企微测试应用-改名",
            "config": {
                "corp_id": "ww_test_2",
                "corp_secret": ""
            }
        })),
    )
    .await;
    assert_eq!(upd_code, StatusCode::OK, "update failed: {upd_resp}");
    assert_eq!(upd_resp["channel"]["name"], json!("企微测试应用-改名"));
    assert_eq!(
        upd_resp["channel"]["config"]["has_corp_secret"],
        json!(true)
    );

    let stored = h.channels.store().get_channel(&ch_id).unwrap().unwrap();
    assert_eq!(stored.settings["corp_secret"], json!("sec-123"));
    assert_eq!(stored.settings["corp_id"], json!("ww_test_2"));

    // 4. Delete channel cleans up completely.
    let (del_code, del_resp) =
        send_json(&h.app, "DELETE", &format!("/api/channels/{ch_id}"), None).await;
    assert_eq!(del_code, StatusCode::OK);
    assert_eq!(del_resp["ok"], json!(true));

    let (get_code, _) = send_json(&h.app, "GET", &format!("/api/channels/{ch_id}"), None).await;
    assert_eq!(get_code, StatusCode::NOT_FOUND);
}

#[derive(Clone)]
struct MockIlinkState {
    qr_polls: Arc<AtomicUsize>,
    getupdates_calls: Arc<AtomicUsize>,
    sent_messages: Arc<Mutex<Vec<(Vec<(String, String)>, Value)>>>,
    typing_events: Arc<Mutex<Vec<Value>>>,
    mock_base: Arc<Mutex<String>>,
}

#[tokio::test]
async fn wechat_ilink_qr_login_polling_legacy_binding_and_reply_e2e() {
    let h = setup_harness().await;

    // Seed a legacy OpeniLink binding in openilink.db to verify backward compatibility.
    let (bind_code, bind_resp) = send_json(
        &h.app,
        "POST",
        "/api/openilink/bindings",
        Some(json!({
            "open_id": "oWeChatLegacy1",
            "agent_id": "coder",
            "user_alias": "MaxLegacy"
        })),
    )
    .await;
    assert_eq!(bind_code, StatusCode::OK, "legacy bind failed: {bind_resp}");

    let mock_state = MockIlinkState {
        qr_polls: Arc::new(AtomicUsize::new(0)),
        getupdates_calls: Arc::new(AtomicUsize::new(0)),
        sent_messages: Arc::new(Mutex::new(Vec::new())),
        typing_events: Arc::new(Mutex::new(Vec::new())),
        mock_base: Arc::new(Mutex::new(String::new())),
    };

    let mock_router = Router::new()
        .route(
            "/ilink/bot/get_bot_qrcode",
            get(|| async {
                Json(json!({
                    "qrcode": "qr-token-abc",
                    "qrcode_img_content": "https://weixin.qq.com/x/qr-token-abc"
                }))
            }),
        )
        .route(
            "/ilink/bot/get_qrcode_status",
            get(|Extension(st): Extension<MockIlinkState>| async move {
                let n = st.qr_polls.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Json(json!({ "status": "wait" }))
                } else {
                    let base = st.mock_base.lock().await.clone();
                    Json(json!({
                        "status": "confirmed",
                        "bot_token": "ilink-bot-tok-999",
                        "ilink_bot_id": "bot999@im.bot",
                        "ilink_user_id": "oWeChatLegacy1",
                        "baseurl": base
                    }))
                }
            }),
        )
        .route(
            "/ilink/bot/getupdates",
            post(|Extension(st): Extension<MockIlinkState>, headers: axum::http::HeaderMap| async move {
                assert_eq!(
                    headers.get("authorizationtype").and_then(|v| v.to_str().ok()),
                    Some("ilink_bot_token")
                );
                assert_eq!(
                    headers.get("authorization").and_then(|v| v.to_str().ok()),
                    Some("Bearer ilink-bot-tok-999")
                );
                assert!(headers
                    .get("x-wechat-uin")
                    .and_then(|v| v.to_str().ok())
                    .map(|s| !s.is_empty())
                    .unwrap_or(false));

                let n = st.getupdates_calls.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Json(json!({
                        "ret": 0,
                        "errcode": 0,
                        "get_updates_buf": "cursor-1",
                        "msgs": [{
                            "msg_id": "wx-msg-1",
                            "message_type": 1,
                            "from_user_id": "oWeChatLegacy1",
                            "context_token": "ctx-tok-777",
                            "item_list": [{
                                "type": 1,
                                "text_item": { "text": "你好个人微信" }
                            }]
                        }]
                    }))
                } else {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    Json(json!({
                        "ret": 0,
                        "errcode": 0,
                        "get_updates_buf": "cursor-1",
                        "msgs": []
                    }))
                }
            }),
        )
        .route(
            "/ilink/bot/getconfig",
            post(|Json(body): Json<Value>| async move {
                assert_eq!(body["ilink_user_id"], json!("oWeChatLegacy1"));
                assert_eq!(body["context_token"], json!("ctx-tok-777"));
                Json(json!({
                    "ret": 0,
                    "errcode": 0,
                    "typing_ticket": "ticket-xyz"
                }))
            }),
        )
        .route(
            "/ilink/bot/sendtyping",
            post(
                |Extension(st): Extension<MockIlinkState>, Json(body): Json<Value>| async move {
                    st.typing_events.lock().await.push(body);
                    Json(json!({ "ret": 0, "errcode": 0 }))
                },
            ),
        )
        .route(
            "/ilink/bot/sendmessage",
            post(
                |Extension(st): Extension<MockIlinkState>,
                 headers: axum::http::HeaderMap,
                 Json(body): Json<Value>| async move {
                    let hdrs = vec![
                        (
                            "AuthorizationType".into(),
                            headers
                                .get("authorizationtype")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("")
                                .to_owned(),
                        ),
                        (
                            "Authorization".into(),
                            headers
                                .get("authorization")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("")
                                .to_owned(),
                        ),
                        (
                            "X-WECHAT-UIN".into(),
                            headers
                                .get("x-wechat-uin")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("")
                                .to_owned(),
                        ),
                    ];
                    st.sent_messages.lock().await.push((hdrs, body));
                    Json(json!({ "ret": 0, "errcode": 0 }))
                },
            ),
        )
        .layer(Extension(mock_state.clone()));

    let mock_base = spawn_mock_server(mock_router).await;
    *mock_state.mock_base.lock().await = mock_base.clone();

    let (create_code, created) = send_json(
        &h.app,
        "POST",
        "/api/channels",
        Some(json!({
            "kind": "wechat_ilink",
            "name": "我的个人微信",
            "default_agent_id": "intelligence-hub",
            "config": { "base_url": mock_base }
        })),
    )
    .await;
    assert_eq!(create_code, StatusCode::OK);
    let ch_id = created["channel"]["id"].as_str().unwrap().to_owned();

    // Start QR login
    let (qr_code, qr_resp) = send_json(
        &h.app,
        "POST",
        &format!("/api/channels/{ch_id}/wechat/qr"),
        None,
    )
    .await;
    assert_eq!(qr_code, StatusCode::OK, "qr start failed: {qr_resp}");
    assert_eq!(qr_resp["qr"]["status"], json!("wait"));
    assert!(qr_resp["qr"]["qr_svg"].as_str().unwrap().contains("<svg"));

    // Wait for QR confirmation -> auto-starts getupdates -> handle_inbound -> sendmessage
    let mut captured = None;
    for _ in 0..80 {
        if let Some(item) = mock_state.sent_messages.lock().await.first().cloned() {
            captured = Some(item);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let (hdrs, sent) = captured.expect("expected OpeniLink sendmessage reply");
    assert!(hdrs
        .iter()
        .any(|(k, v)| k == "AuthorizationType" && v == "ilink_bot_token"));
    assert!(hdrs
        .iter()
        .any(|(k, v)| k == "Authorization" && v == "Bearer ilink-bot-tok-999"));
    assert!(hdrs
        .iter()
        .any(|(k, v)| k == "X-WECHAT-UIN" && !v.is_empty()));

    assert_eq!(sent["msg"]["to_user_id"], json!("oWeChatLegacy1"));
    assert_eq!(sent["msg"]["context_token"], json!("ctx-tok-777"));
    assert_eq!(sent["msg"]["message_type"], json!(2));
    assert_eq!(sent["msg"]["message_state"], json!(2));
    let reply_text = sent["msg"]["item_list"][0]["text_item"]["text"]
        .as_str()
        .unwrap();
    assert!(
        reply_text.contains("agent=coder") && reply_text.contains("你好个人微信"),
        "unexpected reply_text: {reply_text}"
    );
    assert_eq!(
        h.channels
            .store()
            .get_kv(&ch_id, "get_updates_buf")
            .unwrap(),
        Some("cursor-1".to_owned())
    );

    let mut has_typing_start = false;
    let mut has_typing_stop = false;
    for _ in 0..40 {
        let events = mock_state.typing_events.lock().await;
        has_typing_start = events
            .iter()
            .any(|ev| ev["status"] == json!(1) && ev["typing_ticket"] == json!("ticket-xyz"));
        has_typing_stop = events
            .iter()
            .any(|ev| ev["status"] == json!(2) && ev["typing_ticket"] == json!("ticket-xyz"));
        if has_typing_start && has_typing_stop {
            break;
        }
        drop(events);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        has_typing_start,
        "expected sendtyping status=1 (start typing)"
    );
    assert!(
        has_typing_stop,
        "expected sendtyping status=2 (stop typing)"
    );

    h.channels.shutdown().await;
}

#[derive(Clone)]
struct MockWeComAppState {
    sent_payloads: Arc<Mutex<Vec<Value>>>,
}

#[tokio::test]
async fn wecom_webhook_verify_decrypt_async_reply_and_dedup_e2e() {
    let h = setup_harness().await;
    let mock_state = MockWeComAppState {
        sent_payloads: Arc::new(Mutex::new(Vec::new())),
    };

    let mock_router = Router::new()
        .route(
            "/cgi-bin/gettoken",
            get(|| async {
                Json(json!({
                    "errcode": 0,
                    "errmsg": "ok",
                    "access_token": "wc-acc-1",
                    "expires_in": 7200
                }))
            }),
        )
        .route(
            "/cgi-bin/message/send",
            post(
                |Extension(st): Extension<MockWeComAppState>, Json(body): Json<Value>| async move {
                    st.sent_payloads.lock().await.push(body);
                    Json(json!({ "errcode": 0, "errmsg": "ok" }))
                },
            ),
        )
        .layer(Extension(mock_state.clone()));

    let mock_base = spawn_mock_server(mock_router).await;
    let aes_key = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFw";
    let corp_id = "ww_test_corp";
    let token = "wc_cb_tok";

    let (code, created) = send_json(
        &h.app,
        "POST",
        "/api/channels",
        Some(json!({
            "kind": "wecom",
            "name": "企微自建应用",
            "default_agent_id": "intelligence-hub",
            "config": {
                "corp_id": corp_id,
                "agent_id": "1000002",
                "corp_secret": "wc-secret",
                "callback_token": token,
                "encoding_aes_key": aes_key,
                "api_base_url": mock_base
            }
        })),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let ch_id = created["channel"]["id"].as_str().unwrap().to_owned();

    // 1. GET URL verification
    let echostr = wecom_encrypt_envelope(aes_key, corp_id, "echo-verify-ok").unwrap();
    let ts = "1700000001";
    let nonce = "n123";
    let sig = sha1_sorted_signature(&[token, ts, nonce, &echostr]);
    let verify_uri = format!(
        "/api/channels/wecom/{ch_id}/webhook?msg_signature={sig}&timestamp={ts}&nonce={nonce}&echostr={}",
        urlencoding_component(&echostr)
    );
    let verify_resp = h
        .app
        .clone()
        .oneshot(Request::get(&verify_uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(verify_resp.status(), StatusCode::OK);
    let verify_body = axum::body::to_bytes(verify_resp.into_body(), 1024 * 64)
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&verify_body), "echo-verify-ok");

    // 2. Wrong signature rejected with 403
    let bad_uri = format!(
        "/api/channels/wecom/{ch_id}/webhook?msg_signature=bad&timestamp={ts}&nonce={nonce}&echostr={}",
        urlencoding_component(&echostr)
    );
    let bad_resp = h
        .app
        .clone()
        .oneshot(Request::get(&bad_uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(bad_resp.status(), StatusCode::FORBIDDEN);

    // 3. POST encrypted message -> immediate "success" + async reply via message/send
    let inner_xml = "<xml><ToUserName><![CDATA[ww_test_corp]]></ToUserName><FromUserName><![CDATA[zhangsan]]></FromUserName><MsgType><![CDATA[text]]></MsgType><Content><![CDATA[企微测试消息]]></Content><MsgId>wc-msg-1</MsgId></xml>";
    let enc_xml = wecom_encrypt_envelope(aes_key, corp_id, inner_xml).unwrap();
    let post_sig = sha1_sorted_signature(&[token, ts, nonce, &enc_xml]);
    let outer_xml = format!("<xml><Encrypt><![CDATA[{enc_xml}]]></Encrypt></xml>");
    let post_uri = format!(
        "/api/channels/wecom/{ch_id}/webhook?msg_signature={post_sig}&timestamp={ts}&nonce={nonce}"
    );
    let post_resp = h
        .app
        .clone()
        .oneshot(
            Request::post(&post_uri)
                .header("content-type", "application/xml")
                .body(Body::from(outer_xml.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(post_resp.status(), StatusCode::OK);
    let post_body = axum::body::to_bytes(post_resp.into_body(), 1024)
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&post_body), "success");

    let mut sent = None;
    for _ in 0..40 {
        if let Some(first) = mock_state.sent_payloads.lock().await.first().cloned() {
            sent = Some(first);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let sent = sent.expect("expected WeCom outbound message/send");
    assert_eq!(sent["touser"], json!("zhangsan"));
    assert_eq!(sent["agentid"], json!(1000002));
    assert!(sent["text"]["content"]
        .as_str()
        .unwrap()
        .contains("企微测试消息"));

    // 4. Replay exact same MsgId -> deduplicated
    let replay = h
        .app
        .clone()
        .oneshot(
            Request::post(&post_uri)
                .header("content-type", "application/xml")
                .body(Body::from(outer_xml))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(mock_state.sent_payloads.lock().await.len(), 1);
}

#[derive(Clone)]
struct MockFeishuState {
    replies: Arc<Mutex<Vec<(String, Value)>>>,
}

#[tokio::test]
async fn feishu_url_verification_encrypted_event_and_reply_e2e() {
    let h = setup_harness().await;
    let mock_state = MockFeishuState {
        replies: Arc::new(Mutex::new(Vec::new())),
    };

    let mock_router = Router::new()
        .route(
            "/open-apis/auth/v3/tenant_access_token/internal",
            post(|| async {
                Json(json!({
                    "code": 0,
                    "msg": "ok",
                    "tenant_access_token": "t-feishu-1",
                    "expire": 7200
                }))
            }),
        )
        .route(
            "/open-apis/im/v1/messages/{msg_id}/reply",
            post(
                |Extension(st): Extension<MockFeishuState>,
                 AxumPath(msg_id): AxumPath<String>,
                 Json(body): Json<Value>| async move {
                    st.replies.lock().await.push((msg_id, body));
                    Json(json!({ "code": 0, "msg": "success" }))
                },
            ),
        )
        .layer(Extension(mock_state.clone()));

    let mock_base = spawn_mock_server(mock_router).await;
    let (code, created) = send_json(
        &h.app,
        "POST",
        "/api/channels",
        Some(json!({
            "kind": "feishu",
            "name": "飞书助手",
            "default_agent_id": "intelligence-hub",
            "config": {
                "app_id": "cli_test_1",
                "app_secret": "fs-secret",
                "verification_token": "fs-vtok",
                "encrypt_key": "fs-ekey",
                "api_base_url": mock_base
            }
        })),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let ch_id = created["channel"]["id"].as_str().unwrap().to_owned();

    // 1. Encrypted url_verification challenge
    let challenge_plain = json!({
        "type": "url_verification",
        "token": "fs-vtok",
        "challenge": "ch-999"
    })
    .to_string();
    let enc_challenge = feishu_encrypt_payload("fs-ekey", &challenge_plain).unwrap();
    let (ch_code, ch_resp) = send_json(
        &h.app,
        "POST",
        &format!("/api/channels/feishu/{ch_id}/webhook"),
        Some(json!({ "encrypt": enc_challenge })),
    )
    .await;
    assert_eq!(ch_code, StatusCode::OK);
    assert_eq!(ch_resp["challenge"], json!("ch-999"));

    // 2. Encrypted message event stripping @_user_1
    let event_plain = json!({
        "schema": "2.0",
        "header": {
            "event_id": "ev-fs-1",
            "token": "fs-vtok",
            "event_type": "im.message.receive_v1"
        },
        "event": {
            "sender": {
                "sender_type": "user",
                "sender_id": { "open_id": "ou_fs_1" }
            },
            "message": {
                "message_id": "om_msg_1",
                "chat_id": "oc_chat_1",
                "message_type": "text",
                "content": json!({ "text": "@_user_1 飞书你好" }).to_string()
            }
        }
    })
    .to_string();
    let enc_event = feishu_encrypt_payload("fs-ekey", &event_plain).unwrap();
    let (ev_code, _) = send_json(
        &h.app,
        "POST",
        &format!("/api/channels/feishu/{ch_id}/webhook"),
        Some(json!({ "encrypt": enc_event })),
    )
    .await;
    assert_eq!(ev_code, StatusCode::OK);

    let mut reply = None;
    for _ in 0..40 {
        if let Some(item) = mock_state.replies.lock().await.first().cloned() {
            reply = Some(item);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (replied_mid, body) = reply.expect("expected Feishu reply");
    assert_eq!(replied_mid, "om_msg_1");
    let content_str = body["content"].as_str().unwrap();
    assert!(content_str.contains("飞书你好"));
    assert!(!content_str.contains("@_user_1"));
}

#[derive(Clone)]
struct MockTgState {
    polls: Arc<AtomicUsize>,
    sent: Arc<Mutex<Vec<Value>>>,
    chat_actions: Arc<Mutex<Vec<Value>>>,
}

#[tokio::test]
async fn telegram_polling_reply_and_offset_persistence_e2e() {
    let h = setup_harness().await;
    let mock_state = MockTgState {
        polls: Arc::new(AtomicUsize::new(0)),
        sent: Arc::new(Mutex::new(Vec::new())),
        chat_actions: Arc::new(Mutex::new(Vec::new())),
    };

    let mock_router = Router::new()
        .route(
            "/bot123:ABC/getMe",
            get(|| async {
                Json(json!({
                    "ok": true,
                    "result": { "id": 123, "is_bot": true, "username": "astmora_test_bot" }
                }))
            }),
        )
        .route(
            "/bot123:ABC/getUpdates",
            get(|Extension(st): Extension<MockTgState>| async move {
                let n = st.polls.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Json(json!({
                        "ok": true,
                        "result": [{
                            "update_id": 100,
                            "message": {
                                "message_id": 42,
                                "from": { "id": 555, "is_bot": false, "first_name": "Max" },
                                "chat": { "id": 98765, "type": "private" },
                                "text": "tg-hello"
                            }
                        }]
                    }))
                } else {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    Json(json!({ "ok": true, "result": [] }))
                }
            }),
        )
        .route(
            "/bot123:ABC/sendChatAction",
            post(
                |Extension(st): Extension<MockTgState>, Json(body): Json<Value>| async move {
                    st.chat_actions.lock().await.push(body);
                    Json(json!({ "ok": true, "result": true }))
                },
            ),
        )
        .route(
            "/bot123:ABC/sendMessage",
            post(
                |Extension(st): Extension<MockTgState>, Json(body): Json<Value>| async move {
                    st.sent.lock().await.push(body);
                    Json(json!({ "ok": true, "result": { "message_id": 99 } }))
                },
            ),
        )
        .layer(Extension(mock_state.clone()));

    let mock_base = spawn_mock_server(mock_router).await;
    let (code, created) = send_json(
        &h.app,
        "POST",
        "/api/channels",
        Some(json!({
            "kind": "telegram",
            "name": "TG 测试机器人",
            "default_agent_id": "intelligence-hub",
            "config": {
                "bot_token": "123:ABC",
                "api_base_url": mock_base,
                "poll_timeout_secs": 1
            }
        })),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let ch_id = created["channel"]["id"].as_str().unwrap().to_owned();

    let mut captured = None;
    for _ in 0..60 {
        if let Some(item) = mock_state.sent.lock().await.first().cloned() {
            captured = Some(item);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let sent = captured.expect("expected Telegram sendMessage");
    assert_eq!(sent["chat_id"], json!("98765"));
    assert_eq!(sent["reply_to_message_id"], json!(42));
    assert!(sent["text"].as_str().unwrap().contains("tg-hello"));
    assert_eq!(
        h.channels.store().get_kv(&ch_id, "tg_offset").unwrap(),
        Some("101".to_owned())
    );
    assert!(
        mock_state
            .chat_actions
            .lock()
            .await
            .iter()
            .any(|a| a["chat_id"] == json!("98765") && a["action"] == json!("typing")),
        "expected Telegram sendChatAction typing indicator"
    );

    h.channels.shutdown().await;
}

#[tokio::test]
async fn generic_webhook_hmac_sync_slash_commands_and_auth_boundary_e2e() {
    let h = setup_harness().await;

    let (code, created) = send_json(
        &h.app,
        "POST",
        "/api/channels",
        Some(json!({
            "kind": "webhook",
            "name": "通用 Webhook",
            "default_agent_id": "intelligence-hub",
            "config": {
                "inbound_secret": "wh-sec-xyz"
            }
        })),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let ch_id = created["channel"]["id"].as_str().unwrap().to_owned();
    let inbound_uri = format!("/api/channels/webhook/{ch_id}/inbound");

    // 1. Missing signature rejected with 401
    let (unauth_code, _) = send_json(
        &h.app,
        "POST",
        &inbound_uri,
        Some(json!({ "sender_id": "u1", "text": "hello", "sync_reply": true })),
    )
    .await;
    assert_eq!(unauth_code, StatusCode::UNAUTHORIZED);

    // Helper closure to send HMAC-signed webhook requests (including remote ConnectInfo test)
    let send_signed = |payload: Value, remote_ip: bool| {
        let app = h.app.clone();
        let uri = inbound_uri.clone();
        async move {
            let raw = payload.to_string();
            let sig = format!("sha256={}", hmac_sha256_hex(b"wh-sec-xyz", raw.as_bytes()));
            let mut req = Request::post(&uri)
                .header("content-type", "application/json")
                .header("x-signature-256", sig)
                .body(Body::from(raw))
                .unwrap();
            if remote_ip {
                req.extensions_mut()
                    .insert(ConnectInfo(SocketAddr::from(([203, 0, 113, 10], 45678))));
            }
            let resp = app.oneshot(req).await.unwrap();
            let status = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap();
            let json_val: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
            (status, json_val)
        }
    };

    // 2. First sync turn
    let (c1, r1) = send_signed(
        json!({ "sender_id": "u1", "text": "第一句", "sync_reply": true }),
        false,
    )
    .await;
    assert_eq!(c1, StatusCode::OK, "turn 1 failed: {r1}");
    assert!(r1["reply"].as_str().unwrap().contains("第一句"));

    // 3. Second turn in same PerPeer session -> message history grows
    let (c2, r2) = send_signed(
        json!({ "sender_id": "u1", "text": "第二句", "sync_reply": true }),
        false,
    )
    .await;
    assert_eq!(c2, StatusCode::OK);
    assert!(r2["reply"].as_str().unwrap().contains("第二句"));

    {
        let calls = h.llm_calls.lock().await;
        assert_eq!(calls.len(), 2);
        assert!(calls[1].messages_len > calls[0].messages_len);
    }

    // 4. `/new` command clears peer session
    let (c_new, r_new) = send_signed(
        json!({ "sender_id": "u1", "text": "/new", "sync_reply": true }),
        false,
    )
    .await;
    assert_eq!(c_new, StatusCode::OK);
    assert!(r_new["reply"].as_str().unwrap().contains("全新会话"));

    // 5. Third turn starts a fresh session (messages_len equals turn 1)
    let (c3, _) = send_signed(
        json!({ "sender_id": "u1", "text": "第三句", "sync_reply": true }),
        false,
    )
    .await;
    assert_eq!(c3, StatusCode::OK);
    {
        let calls = h.llm_calls.lock().await;
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[2].messages_len, calls[0].messages_len);
        assert!(
            calls[2].last_user.starts_with("第三句"),
            "unexpected prompt: {}",
            calls[2].last_user
        );
    }

    // 6. Auth boundary when require_remote_auth = true from remote IP
    h.daemon
        .update_settings(UpdateDaemonAuthRequest {
            require_remote_auth: Some(true),
            name: None,
            public_urls: None,
        })
        .unwrap();

    // Management API must still require device token -> 401
    let mut mgmt_req = Request::get("/api/channels").body(Body::empty()).unwrap();
    mgmt_req
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([203, 0, 113, 10], 45678))));
    let mgmt_resp = h.app.clone().oneshot(mgmt_req).await.unwrap();
    assert_eq!(mgmt_resp.status(), StatusCode::UNAUTHORIZED);

    // Webhook inbound exempt from device token -> passes middleware and succeeds with HMAC
    let (remote_wh_code, _) = send_signed(
        json!({ "sender_id": "u1", "text": "公网回调", "sync_reply": true }),
        true,
    )
    .await;
    assert_eq!(remote_wh_code, StatusCode::OK);

    // Feishu & WeCom webhook paths also bypass device-token middleware (reaching handler 404/400, not 401)
    for exempt_path in [
        "/api/channels/feishu/missing-ch/webhook",
        "/api/channels/wecom/missing-ch/webhook",
    ] {
        let mut req = if exempt_path.contains("wecom") {
            Request::get(exempt_path).body(Body::empty()).unwrap()
        } else {
            Request::post(exempt_path).body(Body::from("{}")).unwrap()
        };
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([203, 0, 113, 10], 45678))));
        let resp = h.app.clone().oneshot(req).await.unwrap();
        assert_ne!(
            resp.status(),
            StatusCode::UNAUTHORIZED,
            "path {exempt_path} should be exempt from device auth"
        );
    }
}

fn urlencoding_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push_str(&format!("%{:02X}", b));
            }
        }
    }
    out
}
