use std::{net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    body::Body,
    extract::{
        ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade},
        Extension, Request,
    },
    http::StatusCode,
    response::IntoResponse,
    routing::get,
    Router,
};
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::sync::{mpsc, Mutex};
use tower::util::ServiceExt;

use astmora_server::{
    browser::BrowserManager,
    bus::AttentionBus,
    capability::CapabilityRegistry,
    config::ConfigStore,
    daemon::DaemonManager,
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentConfig, AgentStore, ArchiveStore, CollabStore, CredentialStore,
        DataPaths, HubTaskStore, ScheduleStore, SessionStore,
    },
    groups::GroupManager,
    http::{router_with_all_extensions_daemon_mesh_groups_and_wecom, AppState},
    llm::{LlmHub, LlmStore},
    memory::MemoryStore,
    mesh::MeshManager,
    moralink::MoraLinkBridge,
    projects::ProjectStore,
    runtime::{CompactPolicy, Runtime, RuntimeMode},
    web_access::ServerWebAccess,
    wecom::WeComBridge,
};

#[derive(Clone)]
struct MockWeComState {
    received_frames: Arc<Mutex<Vec<Value>>>,
    push_tx: Arc<Mutex<Option<mpsc::UnboundedSender<Value>>>>,
    conn_count: Arc<std::sync::atomic::AtomicUsize>,
}

async fn mock_ws_handler(
    ws: WebSocketUpgrade,
    Extension(state): Extension<MockWeComState>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_mock_ws(socket, state))
}

async fn handle_mock_ws(socket: WebSocket, state: MockWeComState) {
    state
        .conn_count
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    *state.push_tx.lock().await = Some(tx);

    loop {
        tokio::select! {
            Some(outbound) = rx.recv() => {
                if sink.send(AxumWsMsg::Text(outbound.to_string().into())).await.is_err() {
                    break;
                }
            }
            inbound = stream.next() => {
                match inbound {
                    Some(Ok(AxumWsMsg::Text(raw))) => {
                        let frame: Value = match serde_json::from_str(&raw) {
                            Ok(v) => v,
                            Err(_) => continue,
                        };
                        state.received_frames.lock().await.push(frame.clone());
                        let cmd = frame.get("cmd").and_then(Value::as_str).unwrap_or("");
                        let req_id = frame
                            .get("headers")
                            .and_then(|h| h.get("req_id"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();

                        let ack = if cmd == "aibot_subscribe" {
                            let bot_id = frame.get("body").and_then(|b| b.get("bot_id")).and_then(Value::as_str).unwrap_or("");
                            let secret = frame.get("body").and_then(|b| b.get("secret")).and_then(Value::as_str).unwrap_or("");
                            if bot_id == "bot_test_1" && secret == "sec_test_xyz" {
                                json!({ "headers": { "req_id": req_id }, "errcode": 0, "errmsg": "ok" })
                            } else {
                                json!({ "headers": { "req_id": req_id }, "errcode": 40001, "errmsg": "invalid secret" })
                            }
                        } else {
                            json!({ "headers": { "req_id": req_id }, "errcode": 0, "errmsg": "ok" })
                        };

                        if sink.send(AxumWsMsg::Text(ack.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(AxumWsMsg::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
        }
    }
}

async fn json_request(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let req_body = if let Some(v) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(v.to_string())
    } else {
        Body::empty()
    };
    let resp = app
        .clone()
        .oneshot(builder.body(req_body).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    let json = serde_json::from_slice(&bytes).unwrap_or(json!({}));
    (status, json)
}

#[tokio::test]
async fn wecom_aibot_long_connection_e2e() {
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
    let llm = LlmHub::from_env(Some(llm_store)).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut helper_agent = AgentConfig::default_hub();
    helper_agent.id = "helper-bot".to_owned();
    helper_agent.name = "测试助手".to_owned();
    helper_agent.is_hub = false;
    agents.create(helper_agent).unwrap();

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let schedules = ScheduleStore::from_shared(shared_db.clone()).unwrap();
    let collab = CollabStore::from_shared(shared_db.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared_db.clone()).unwrap();
    let projects = ProjectStore::from_shared(shared_db, None).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace_root);

    let runtime = Runtime::from_llm_hub(
        &llm,
        agents,
        sessions,
        archive,
        memory,
        tasks,
        schedules,
        collab,
        capabilities,
        CompactPolicy::default(),
        &workspace_root,
    )
    .with_credentials(credentials.clone())
    .with_runtime_mode(RuntimeMode::ConsumerApp);

    let browser_mgr = BrowserManager::new(data_dir);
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
    let wecom = WeComBridge::new(runtime.clone(), config.clone(), credentials.clone());
    let runtime_check = runtime.clone();

    let app = router_with_all_extensions_daemon_mesh_groups_and_wecom(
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
        daemon,
        mesh,
        groups,
        wecom.clone(),
    );

    // Spawn mock WeCom WebSocket server.
    let mock_state = MockWeComState {
        received_frames: Arc::new(Mutex::new(Vec::new())),
        push_tx: Arc::new(Mutex::new(None)),
        conn_count: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    };
    let mock_router = Router::new()
        .route("/ws", get(mock_ws_handler))
        .layer(Extension(mock_state.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        axum::serve(listener, mock_router).await.unwrap();
    });
    let ws_url = format!("ws://{addr}/ws");

    // 1. Built-in plugin starts disabled, exposes select options for agents, and cannot be deleted.
    let (get_code, get_resp) = json_request(&app, "GET", "/api/plugins/wecom-aibot", None).await;
    assert_eq!(get_code, StatusCode::OK);
    assert_eq!(get_resp["plugin"]["status"]["enabled"], json!(false));
    let agent_field = get_resp["plugin"]["manifest"]["config_schema"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["key"] == "default_agent_id")
        .expect("default_agent_id schema field");
    assert_eq!(agent_field["field_type"], json!("select"));
    let agent_opts = agent_field["options"].as_array().unwrap();
    assert!(agent_opts.iter().any(|o| o["value"] == "intelligence-hub"));
    assert!(agent_opts.iter().any(|o| o["value"] == "helper-bot"));
    let (del_code, _) = json_request(&app, "DELETE", "/api/plugins/wecom-aibot", None).await;
    assert_eq!(del_code, StatusCode::BAD_REQUEST);

    // 2. Configure & enable via /api/plugins/wecom-aibot/config -> connects and authenticates.
    let (cfg_code, cfg_resp) = json_request(
        &app,
        "PUT",
        "/api/plugins/wecom-aibot/config",
        Some(json!({
            "enabled": true,
            "values": {
                "bot_id": "bot_test_1",
                "secret": "sec_test_xyz",
                "ws_url": ws_url,
                "default_agent_id": "intelligence-hub",
                "welcome_text": "欢迎接入 Astmora"
            }
        })),
    )
    .await;
    assert_eq!(cfg_code, StatusCode::OK, "config failed: {cfg_resp}");
    assert_eq!(cfg_resp["plugin"]["status"]["enabled"], json!(true));
    assert_eq!(cfg_resp["plugin"]["status"]["connected"], json!(true));
    assert_eq!(cfg_resp["plugin"]["status"]["tone"], json!("online"));
    assert!(cfg_resp["plugin"]["status"]["config_values"]
        .get("secret")
        .is_none());

    let (st_code, st_resp) = json_request(&app, "GET", "/api/wecom/status", None).await;
    assert_eq!(st_code, StatusCode::OK);
    assert_eq!(st_resp["authenticated"], json!(true));
    assert_eq!(st_resp["state"], json!("connected"));

    let push_tx = mock_state.push_tx.lock().await.clone().unwrap();

    // 3. enter_chat event triggers aibot_respond_welcome_msg.
    push_tx
        .send(json!({
            "cmd": "aibot_event_callback",
            "headers": { "req_id": "req_enter_1" },
            "body": {
                "msgid": "ev_enter_1",
                "msgtype": "event",
                "event": { "eventtype": "enter_chat" }
            }
        }))
        .unwrap();

    // 4. /help command -> streaming reply with finish=true.
    push_tx
        .send(json!({
            "cmd": "aibot_msg_callback",
            "headers": { "req_id": "req_help_1" },
            "body": {
                "msgid": "msg_help_1",
                "aibotid": "bot_test_1",
                "chattype": "single",
                "from": { "userid": "zhangsan" },
                "msgtype": "text",
                "text": { "content": "/help" }
            }
        }))
        .unwrap();

    // 5. /agent helper-bot command -> persists binding to wecom.db.
    push_tx
        .send(json!({
            "cmd": "aibot_msg_callback",
            "headers": { "req_id": "req_switch_1" },
            "body": {
                "msgid": "msg_switch_1",
                "aibotid": "bot_test_1",
                "chattype": "single",
                "from": { "userid": "zhangsan" },
                "msgtype": "text",
                "text": { "content": "/agent helper-bot" }
            }
        }))
        .unwrap();

    let mut matched_welcome = false;
    let mut matched_help = false;
    let mut matched_switch = false;
    for _ in 0..40 {
        {
            let frames = mock_state.received_frames.lock().await;
            matched_welcome = frames.iter().any(|f| {
                f["cmd"] == "aibot_respond_welcome_msg"
                    && f["headers"]["req_id"] == "req_enter_1"
                    && f["body"]["text"]["content"] == "欢迎接入 Astmora"
            });
            matched_help = frames.iter().any(|f| {
                f["cmd"] == "aibot_respond_msg"
                    && f["headers"]["req_id"] == "req_help_1"
                    && f["body"]["msgtype"] == "stream"
                    && f["body"]["stream"]["finish"] == true
                    && f["body"]["stream"]["content"]
                        .as_str()
                        .unwrap_or("")
                        .contains("intelligence-hub")
            });
            matched_switch = frames.iter().any(|f| {
                f["cmd"] == "aibot_respond_msg"
                    && f["headers"]["req_id"] == "req_switch_1"
                    && f["body"]["stream"]["finish"] == true
                    && f["body"]["stream"]["content"]
                        .as_str()
                        .unwrap_or("")
                        .contains("helper-bot")
            });
        }
        if matched_welcome && matched_help && matched_switch {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(matched_welcome, "welcome reply missing");
    assert!(matched_help, "help reply missing");
    assert!(matched_switch, "agent switch reply missing");

    // Verify binding persisted in /api/wecom/bindings.
    let (bind_code, bind_resp) = json_request(&app, "GET", "/api/wecom/bindings", None).await;
    assert_eq!(bind_code, StatusCode::OK);
    let bindings = bind_resp["bindings"].as_array().unwrap();
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0]["chat_key"], json!("user:zhangsan"));
    assert_eq!(bindings[0]["agent_id"], json!("helper-bot"));

    // 5b. Plain text message on default custom session (`wecom-user-lisi`) auto-creates HotSession
    //     and never fails with "session not found".
    push_tx
        .send(json!({
            "cmd": "aibot_msg_callback",
            "headers": { "req_id": "req_text_lisi" },
            "body": {
                "msgid": "msg_text_lisi",
                "aibotid": "bot_test_1",
                "chattype": "single",
                "from": { "userid": "lisi" },
                "msgtype": "text",
                "text": { "content": "你好" }
            }
        }))
        .unwrap();

    // 5c. /new command + subsequent text message on `zhangsan` also auto-creates HotSession.
    push_tx
        .send(json!({
            "cmd": "aibot_msg_callback",
            "headers": { "req_id": "req_new_1" },
            "body": {
                "msgid": "msg_new_1",
                "aibotid": "bot_test_1",
                "chattype": "single",
                "from": { "userid": "zhangsan" },
                "msgtype": "text",
                "text": { "content": "/new" }
            }
        }))
        .unwrap();

    let mut new_sid: Option<String> = None;
    let mut lisi_replied = false;
    for _ in 0..60 {
        {
            let frames = mock_state.received_frames.lock().await;
            if let Some(f) = frames.iter().find(|f| {
                f["cmd"] == "aibot_respond_msg"
                    && f["headers"]["req_id"] == "req_text_lisi"
                    && f["body"]["stream"]["finish"] == true
            }) {
                let txt = f["body"]["stream"]["content"].as_str().unwrap_or("");
                assert!(
                    !txt.to_ascii_lowercase().contains("session not found"),
                    "unexpected session not found: {txt}"
                );
                lisi_replied = true;
            }
            if frames.iter().any(|f| {
                f["cmd"] == "aibot_respond_msg"
                    && f["headers"]["req_id"] == "req_new_1"
                    && f["body"]["stream"]["finish"] == true
            }) {
                let (_, b_resp) = json_request(&app, "GET", "/api/wecom/bindings", None).await;
                if let Some(b) = b_resp["bindings"]
                    .as_array()
                    .and_then(|arr| arr.iter().find(|x| x["chat_key"] == "user:zhangsan"))
                {
                    new_sid = b["session_id"].as_str().map(str::to_owned);
                }
            }
        }
        if lisi_replied && new_sid.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(lisi_replied, "expected final stream reply for lisi");
    assert!(
        runtime_check
            .sessions()
            .get("intelligence-hub", "wecom-user-lisi")
            .await
            .is_ok(),
        "wecom-user-lisi HotSession must be created automatically"
    );
    let created_new_sid = new_sid.expect("expected /new to persist a new session_id");
    assert!(
        runtime_check
            .sessions()
            .get("helper-bot", &created_new_sid)
            .await
            .is_ok(),
        "new session HotSession must be created automatically"
    );

    push_tx
        .send(json!({
            "cmd": "aibot_msg_callback",
            "headers": { "req_id": "req_text_new" },
            "body": {
                "msgid": "msg_text_new",
                "aibotid": "bot_test_1",
                "chattype": "single",
                "from": { "userid": "zhangsan" },
                "msgtype": "text",
                "text": { "content": "测试新会话" }
            }
        }))
        .unwrap();
    let mut new_replied = false;
    for _ in 0..60 {
        let frames = mock_state.received_frames.lock().await;
        if let Some(f) = frames.iter().find(|f| {
            f["cmd"] == "aibot_respond_msg"
                && f["headers"]["req_id"] == "req_text_new"
                && f["body"]["stream"]["finish"] == true
        }) {
            let txt = f["body"]["stream"]["content"].as_str().unwrap_or("");
            assert!(
                !txt.to_ascii_lowercase().contains("session not found"),
                "unexpected session not found after /new: {txt}"
            );
            new_replied = true;
            break;
        }
        drop(frames);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(new_replied, "expected final stream reply after /new");

    // 6. Active push via POST /api/wecom/send -> sends aibot_send_msg.
    let (send_code, send_resp) = json_request(
        &app,
        "POST",
        "/api/wecom/send",
        Some(json!({ "chatid": "zhangsan", "content": "主动推送消息测试" })),
    )
    .await;
    assert_eq!(send_code, StatusCode::OK, "send failed: {send_resp}");
    assert_eq!(send_resp["ok"], json!(true));
    assert!(mock_state.received_frames.lock().await.iter().any(|f| {
        f["cmd"] == "aibot_send_msg"
            && f["body"]["chatid"] == "zhangsan"
            && f["body"]["markdown"]["content"] == "主动推送消息测试"
    }));

    // 7. disconnected_event halts auto-reconnect cleanly.
    let conns_before = mock_state
        .conn_count
        .load(std::sync::atomic::Ordering::SeqCst);
    push_tx
        .send(json!({
            "cmd": "aibot_event_callback",
            "headers": { "req_id": "req_kick_1" },
            "body": {
                "msgid": "ev_kick_1",
                "msgtype": "event",
                "event": { "eventtype": "disconnected_event" }
            }
        }))
        .unwrap();

    let mut kicked = false;
    for _ in 0..30 {
        let (_, st) = json_request(&app, "GET", "/api/wecom/status", None).await;
        if st["state"] == "disconnected_by_peer" && st["connected"] == false {
            kicked = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(kicked, "expected disconnected_by_peer state");
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        mock_state
            .conn_count
            .load(std::sync::atomic::Ordering::SeqCst),
        conns_before,
        "must not auto-reconnect after disconnected_event"
    );

    wecom.shutdown().await;
    server_task.abort();
}
