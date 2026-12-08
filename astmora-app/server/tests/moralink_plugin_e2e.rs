use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use axum::{
    body::Body,
    extract::{
        ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade},
        Path as AxumPath, State,
    },
    http::{HeaderMap, Request, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use base64::Engine as _;
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::sync::{mpsc, watch};
use tower::util::ServiceExt;

use astmora_server::{
    browser::BrowserManager,
    bus::AttentionBus,
    capability::CapabilityRegistry,
    config::ConfigStore,
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, CredentialStore, DataPaths, HubTaskStore,
        SessionEngine, SessionStore, HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    http::{router_with_extensions, AppState},
    llm::{
        AcpEvent, AcpRuntime, AcpTurnOutcome, AcpTurnRequest, ApiLlmClient, CompletionRequest,
        CompletionResponse, EventSink, LlmClient, LlmError, LlmHub, LlmStreamEvent, ToolCall,
    },
    memory::MemoryStore,
    moralink::MoraLinkBridge,
    projects::ProjectStore,
    runtime::{AssembleOptions, CompactPolicy, Runtime, RuntimeEvent, TurnRequest},
};

#[derive(Clone)]
struct MockMoraLinkState {
    expected_key: String,
    remote_root: PathBuf,
    ai_calls: Arc<Mutex<Vec<(String, String, bool)>>>,
    acp_turns: Arc<Mutex<Vec<AcpTurnRequest>>>,
    acp_closes: Arc<Mutex<Vec<(String, String)>>>,
}

async fn mock_ml_assets(
    State(st): State<MockMoraLinkState>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if auth != format!("Bearer {}", st.expected_key) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(Json(json!([
        {
            "id": "asset-pc-1",
            "kind": "desktop",
            "name": "Office-Linux",
            "alias": "office",
            "host_platform": "linux",
            "is_primary_node": true,
            "online": true,
            "virtual_ip": "100.64.0.10",
            "target_proto": "tcp",
            "actions": [
                { "name": "node.status", "description": "status", "dangerous": false, "required_cap": "observe" },
                { "name": "fs.list", "description": "list", "dangerous": false, "required_cap": "observe" },
                { "name": "fs.read", "description": "read", "dangerous": false, "required_cap": "observe" },
                { "name": "fs.read_bytes", "description": "bytes", "dangerous": false, "required_cap": "observe" },
                { "name": "fs.write", "description": "write", "dangerous": true, "required_cap": "exec" },
                { "name": "fs.edit", "description": "edit", "dangerous": true, "required_cap": "exec" },
                { "name": "fs.glob", "description": "glob", "dangerous": false, "required_cap": "observe" },
                { "name": "fs.grep", "description": "grep", "dangerous": false, "required_cap": "observe" },
                { "name": "fs.delete", "description": "delete", "dangerous": true, "required_cap": "exec" },
                { "name": "sys.shell", "description": "shell", "dangerous": true, "required_cap": "exec" }
            ],
            "tags": ["dev"],
            "groups": [],
            "advertise_exit": false,
            "acp_agents": [
                {
                    "id": "codex",
                    "name": "Codex",
                    "available": true,
                    "transport": "acp_stdio",
                    "source": "builtin",
                    "probed": false,
                    "modes": [
                        { "id": "read-only", "name": "只读" },
                        { "id": "auto", "name": "默认" }
                    ],
                    "models": []
                }
            ]
        },
        {
            "id": "asset-phone-1",
            "kind": "phone",
            "name": "Pixel-9",
            "alias": "phone",
            "host_platform": "android",
            "is_primary_node": true,
            "online": true,
            "virtual_ip": "100.64.0.11",
            "target_proto": "tcp",
            "actions": [
                { "name": "device.status", "description": "status", "dangerous": false, "required_cap": "observe" },
                { "name": "ui.screen", "description": "screen", "dangerous": false, "required_cap": "observe" }
            ],
            "tags": [],
            "groups": [],
            "advertise_exit": false
        }
    ])))
}

async fn mock_ml_invoke(
    State(st): State<MockMoraLinkState>,
    AxumPath(asset_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if auth != format!("Bearer {}", st.expected_key) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let action = body["action"].as_str().unwrap_or("").to_owned();
    let ai = body["ai"].as_bool().unwrap_or(false);
    let params = body.get("params").cloned().unwrap_or_else(|| json!({}));
    st.ai_calls
        .lock()
        .unwrap()
        .push((asset_id.clone(), action.clone(), ai));

    let result: Result<Value, String> = match action.as_str() {
        "node.status" => Ok(json!({
            "node_id": "nid_mock_pc",
            "name": "Office-Linux",
            "os": "linux",
            "hands": true,
            "workspace": st.remote_root.display().to_string(),
        })),
        "fs.list" => {
            let rel = params["path"].as_str().unwrap_or("");
            let dir = if rel.is_empty() {
                st.remote_root.clone()
            } else {
                st.remote_root.join(rel)
            };
            let mut items = Vec::new();
            for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string()).unwrap() {
                let entry = entry.unwrap();
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                let meta = entry.metadata().unwrap();
                let child = if rel.is_empty() {
                    name.clone()
                } else {
                    format!("{rel}/{name}")
                };
                items.push(json!({
                    "name": name,
                    "path": child,
                    "kind": if meta.is_dir() { "directory" } else { "file" },
                    "size": if meta.is_dir() { 0 } else { meta.len() },
                    "modified_at": "2026-11-28T00:00:00Z",
                    "revision": format!("rev:{}", meta.len()),
                }));
            }
            Ok(json!({
                "path": rel,
                "root_path": st.remote_root.display().to_string(),
                "items": items,
                "total": items.len(),
                "next_offset": Value::Null,
            }))
        }
        "fs.read" => {
            let rel = params["path"].as_str().unwrap_or("");
            let full = st.remote_root.join(rel);
            match std::fs::read_to_string(&full) {
                Ok(content) => Ok(json!({
                    "path": rel,
                    "kind": "text",
                    "mime": "text/plain; charset=utf-8",
                    "content": content,
                    "size": content.len(),
                    "revision": format!("rev:{}", content.len()),
                    "truncated": false,
                    "writable": true,
                    "max_text_size": 524288,
                })),
                Err(_) => Err("file_not_found".into()),
            }
        }
        "fs.read_bytes" => {
            let rel = params["path"].as_str().unwrap_or("");
            let full = st.remote_root.join(rel);
            let bytes = std::fs::read(&full).map_err(|_| "file_not_found".to_string());
            bytes.map(|b| {
                json!({
                    "path": rel,
                    "size": b.len(),
                    "mime": "text/plain; charset=utf-8",
                    "revision": format!("rev:{}", b.len()),
                    "content_base64": base64::engine::general_purpose::STANDARD.encode(&b),
                })
            })
        }
        "fs.write" => {
            let rel = params["path"].as_str().unwrap_or("");
            let full = st.remote_root.join(rel);
            if let Some(exp) = params.get("expected_revision").and_then(Value::as_str) {
                if let Ok(meta) = std::fs::metadata(&full) {
                    if format!("rev:{}", meta.len()) != exp {
                        return Ok(Json(json!({
                            "request_id": "r1",
                            "ok": false,
                            "error": "file_revision_conflict",
                            "duration_ms": 1,
                        })));
                    }
                }
            }
            let bytes = if let Some(b64) = params.get("content_base64").and_then(Value::as_str) {
                base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .unwrap()
            } else {
                params["content"].as_str().unwrap_or("").as_bytes().to_vec()
            };
            if let Some(p) = full.parent() {
                let _ = std::fs::create_dir_all(p);
            }
            std::fs::write(&full, &bytes).unwrap();
            Ok(json!({
                "ok": true,
                "path": rel,
                "size": bytes.len(),
                "revision": format!("rev:{}", bytes.len()),
            }))
        }
        "fs.edit" => {
            let rel = params["path"].as_str().unwrap_or("");
            let old = params["old_string"].as_str().unwrap_or("");
            let new = params["new_string"].as_str().unwrap_or("");
            let full = st.remote_root.join(rel);
            let text = std::fs::read_to_string(&full).unwrap();
            let updated = text.replacen(old, new, 1);
            std::fs::write(&full, &updated).unwrap();
            Ok(json!({
                "ok": true,
                "path": rel,
                "replacements": 1,
                "size": updated.len(),
                "revision": format!("rev:{}", updated.len()),
            }))
        }
        "fs.glob" => Ok(json!({
            "path": "",
            "pattern": params["pattern"],
            "matches": [{ "path": "hello.txt", "kind": "file", "size": 12 }],
            "truncated": false,
        })),
        "fs.grep" => Ok(json!({
            "pattern": params["pattern"],
            "matches": [{ "path": "hello.txt", "line": 1, "text": "hello moralink world" }],
            "files_scanned": 1,
            "truncated": false,
        })),
        "fs.delete" => {
            let rel = params["path"].as_str().unwrap_or("");
            let full = st.remote_root.join(rel);
            let _ = std::fs::remove_file(&full);
            Ok(json!({ "ok": true, "path": rel, "trashed_to": format!(".trash/{rel}") }))
        }
        "sys.shell" => {
            let cmd = params["command"].as_str().unwrap_or("");
            let out = tokio::process::Command::new("sh")
                .args(["-c", cmd])
                .current_dir(&st.remote_root)
                .output()
                .await
                .unwrap();
            Ok(json!({
                "exit_code": out.status.code().unwrap_or(-1),
                "stdout": String::from_utf8_lossy(&out.stdout),
                "stderr": String::from_utf8_lossy(&out.stderr),
                "cwd": "",
                "timed_out": false,
                "truncated": false,
            }))
        }
        other => Err(format!("unknown action '{other}'")),
    };

    match result {
        Ok(val) => Ok(Json(json!({
            "request_id": "req-1",
            "ok": true,
            "result": val,
            "duration_ms": 2,
        }))),
        Err(err) => Ok(Json(json!({
            "request_id": "req-1",
            "ok": false,
            "error": err,
            "duration_ms": 2,
        }))),
    }
}

async fn mock_ml_acp_agents(
    State(st): State<MockMoraLinkState>,
    AxumPath(asset_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if auth != format!("Bearer {}", st.expected_key) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(Json(json!({
        "ok": true,
        "asset_id": asset_id,
        "online": true,
        "agents": [
            {
                "id": "codex",
                "name": "Codex",
                "available": true,
                "transport": "acp_stdio",
                "source": "builtin",
                "probed": false,
                "modes": [
                    { "id": "read-only", "name": "只读" },
                    { "id": "auto", "name": "默认" }
                ],
                "models": []
            }
        ]
    })))
}

async fn mock_ml_acp_probe(
    State(st): State<MockMoraLinkState>,
    AxumPath(_asset_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if auth != format!("Bearer {}", st.expected_key) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let id = body
        .get("acp_agent")
        .and_then(Value::as_str)
        .unwrap_or("codex");
    let probed = json!({
        "id": id,
        "name": "Codex",
        "available": true,
        "probed": true,
        "modes": [
            { "id": "read-only", "name": "只读" },
            { "id": "auto", "name": "默认" }
        ],
        "models": [
            { "id": "gpt-5.4", "name": "GPT-5.4" }
        ],
        "current_mode": "auto",
        "current_model": "gpt-5.4"
    });
    Ok(Json(json!({
        "ok": true,
        "agent": probed,
        "agents": [probed],
    })))
}

async fn mock_ml_acp_close(
    State(st): State<MockMoraLinkState>,
    AxumPath(_asset_id): AxumPath<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, StatusCode> {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if auth != format!("Bearer {}", st.expected_key) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let agent_id = body
        .get("agent_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let window_id = body
        .get("window_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    st.acp_closes.lock().unwrap().push((agent_id, window_id));
    Ok(Json(json!({ "ok": true, "delivered": true })))
}

async fn mock_ml_acp_ws(
    State(st): State<MockMoraLinkState>,
    AxumPath(_asset_id): AxumPath<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<impl IntoResponse, StatusCode> {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if auth != format!("Bearer {}", st.expected_key) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(ws.on_upgrade(move |socket| handle_mock_ml_acp_ws(socket, st)))
}

async fn handle_mock_ml_acp_ws(socket: WebSocket, st: MockMoraLinkState) {
    let (mut tx, mut rx) = socket.split();
    let _ = tx
        .send(AxumWsMsg::Text(
            json!({ "type": "ready", "online": true })
                .to_string()
                .into(),
        ))
        .await;
    while let Some(Ok(AxumWsMsg::Text(raw))) = rx.next().await {
        let Ok(val) = serde_json::from_str::<Value>(raw.as_str()) else {
            continue;
        };
        if val.get("type").and_then(Value::as_str) == Some("acp_turn_start") {
            let turn_id = val["turnId"].as_str().unwrap_or("").to_owned();
            let req: AcpTurnRequest =
                serde_json::from_value(val["request"].clone()).expect("valid AcpTurnRequest");
            st.acp_turns.lock().unwrap().push(req);
            for ev in [
                AcpEvent::ThinkingDelta("ml-thinking".into()),
                AcpEvent::ToolStarted {
                    call_id: "ml-tool-1".into(),
                    name: "bash".into(),
                    detail: "ls".into(),
                    arguments: json!({ "command": "ls" }),
                },
                AcpEvent::ToolFinished {
                    call_id: "ml-tool-1".into(),
                    name: "bash".into(),
                    detail: "ls".into(),
                    output: "hello.txt".into(),
                    ok: true,
                },
                AcpEvent::AnswerDelta("remote link2 codex reply".into()),
            ] {
                let _ = tx
                    .send(AxumWsMsg::Text(
                        json!({
                            "type": "acp_event",
                            "turnId": turn_id,
                            "event": ev,
                        })
                        .to_string()
                        .into(),
                    ))
                    .await;
            }
            let outcome = AcpTurnOutcome {
                session_id: "ml-codex-sess-99".into(),
                content: "remote link2 codex reply".into(),
                thinking: "ml-thinking".into(),
                stop_reason: "end_turn".into(),
                reused_session: false,
                usage: None,
                current_mode: Some("auto".into()),
                current_model: Some("gpt-5.4".into()),
            };
            let _ = tx
                .send(AxumWsMsg::Text(
                    json!({
                        "type": "acp_turn_done",
                        "turnId": turn_id,
                        "ok": true,
                        "outcome": outcome,
                    })
                    .to_string()
                    .into(),
                ))
                .await;
            break;
        }
    }
}

struct ScriptedLlm {
    responses: Mutex<VecDeque<CompletionResponse>>,
}

#[async_trait]
impl LlmClient for ScriptedLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let resp = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| CompletionResponse {
                id: "done".into(),
                model: req.model.clone(),
                provider_id: "mock".into(),
                content: "done".into(),
                ..Default::default()
            });
        if let Some(tx) = events {
            if !resp.content.is_empty() {
                let _ = tx.send(LlmStreamEvent::ContentDelta(resp.content.clone()));
            }
        }
        Ok(resp)
    }
}

fn resolve_moralink_test_bin() -> PathBuf {
    if let Ok(raw) = std::env::var("MORALINK_TEST_BIN") {
        let p = PathBuf::from(raw.trim());
        if p.is_file() {
            return p;
        }
    }
    let workspace_release = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../astmora-link/target/release/moralink");
    if workspace_release.is_file() {
        return workspace_release;
    }
    if let Some(home) = std::env::var_os("HOME") {
        let installed = PathBuf::from(home).join(".local/bin/moralink");
        if installed.is_file() {
            return installed;
        }
    }
    panic!("moralink binary not found; build `astmora-link` release `moralink` or set MORALINK_TEST_BIN");
}

async fn read_json(resp: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn moralink_core_external_plugin_powers_devices_files_and_agent_hands() {
    let remote_dir = tempdir().unwrap();
    std::fs::write(remote_dir.path().join("hello.txt"), "hello world").unwrap();
    let ai_calls = Arc::new(Mutex::new(Vec::new()));
    let acp_turns = Arc::new(Mutex::new(Vec::new()));
    let acp_closes = Arc::new(Mutex::new(Vec::new()));
    let mock_state = MockMoraLinkState {
        expected_key: "mlk_secret_test_key".into(),
        remote_root: remote_dir.path().to_path_buf(),
        ai_calls: ai_calls.clone(),
        acp_turns: acp_turns.clone(),
        acp_closes: acp_closes.clone(),
    };
    let ml_router = Router::new()
        .route("/api/v1/assets", get(mock_ml_assets))
        .route("/api/v1/assets/{id}/invoke", post(mock_ml_invoke))
        .route("/api/v1/assets/{id}/acp/agents", get(mock_ml_acp_agents))
        .route("/api/v1/assets/{id}/acp/probe", post(mock_ml_acp_probe))
        .route("/api/v1/assets/{id}/acp/close", post(mock_ml_acp_close))
        .route("/ws/v1/assets/{id}/acp", get(mock_ml_acp_ws))
        .with_state(mock_state);
    let ml_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ml_addr = ml_listener.local_addr().unwrap();
    let ml_server_url = format!("http://{ml_addr}");
    let ml_handle = tokio::spawn(async move {
        let _ = axum::serve(ml_listener, ml_router).await;
    });

    // Boot isolated Astmora server with scripted LLM calling read -> edit -> bash on ml:asset-pc-1.
    let dir = tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared_db.clone()).unwrap();
    let projects = ProjectStore::from_shared(shared_db.clone(), None).unwrap();
    let config = ConfigStore::from_shared(shared_db.clone()).unwrap();
    let credentials = CredentialStore::from_shared(paths.data_dir(), shared_db.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(&ws);

    let scripted_llm = Arc::new(ScriptedLlm {
        responses: Mutex::new(VecDeque::from(vec![
            CompletionResponse {
                id: "t1".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                tool_calls: vec![
                    ToolCall {
                        id: "c1".into(),
                        name: "read".into(),
                        arguments: json!({ "path": "hello.txt" }),
                    },
                    ToolCall {
                        id: "c2".into(),
                        name: "edit".into(),
                        arguments: json!({
                            "path": "hello.txt",
                            "old_string": "world",
                            "new_string": "moralink"
                        }),
                    },
                    ToolCall {
                        id: "c3".into(),
                        name: "bash".into(),
                        arguments: json!({ "command": "cat hello.txt" }),
                    },
                ],
                ..Default::default()
            },
            CompletionResponse {
                id: "t2".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "remote edit and shell verified".into(),
                ..Default::default()
            },
        ])),
    });
    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::from_env(None).unwrap()),
        AcpRuntime::default(),
    );
    let runtime = Runtime::with_custom_client(
        scripted_llm,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        &ws,
    )
    .with_credentials(credentials.clone());

    let moralink = MoraLinkBridge::new_isolated_with_cli(
        credentials.clone(),
        config.clone(),
        resolve_moralink_test_bin(),
    );
    let browser = BrowserManager::new(paths.data_dir().to_path_buf());
    let app = router_with_extensions(
        AppState {
            llm,
            runtime: runtime.clone(),
            workspace_root: ws,
            bus,
            devices,
            projects,
            config,
        },
        browser,
        moralink,
    );

    // 0. Built-in official plugins (`moralink-device`, `moralink-ops`, `wecom-aibot`), all non-removable.
    let plugins_json = read_json(
        app.clone()
            .oneshot(Request::get("/api/plugins").body(Body::empty()).unwrap())
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(plugins_json["summary"]["total"], 3);
    assert_eq!(plugins_json["summary"]["enabled"], 0);
    let plugins_arr = plugins_json["plugins"].as_array().unwrap();
    let dev_plugin = plugins_arr
        .iter()
        .find(|p| p["manifest"]["id"] == "moralink-device")
        .expect("moralink-device should appear in /api/plugins");
    assert_eq!(dev_plugin["manifest"]["category"], "life");
    assert_eq!(dev_plugin["manifest"]["origin"], "builtin");
    assert_eq!(dev_plugin["manifest"]["removable"], false);
    assert_eq!(dev_plugin["manifest"]["credential_id"], "moralink");
    assert_eq!(dev_plugin["status"]["enabled"], false);
    assert_eq!(dev_plugin["status"]["detected"], true);
    assert_eq!(dev_plugin["status"]["quick_enable_supported"], true);

    let ops_plugin = plugins_arr
        .iter()
        .find(|p| p["manifest"]["id"] == "moralink-ops")
        .expect("moralink-ops should appear in /api/plugins");
    assert_eq!(ops_plugin["manifest"]["category"], "operations");
    assert_eq!(ops_plugin["manifest"]["origin"], "builtin");
    assert_eq!(ops_plugin["manifest"]["removable"], false);
    assert_eq!(ops_plugin["manifest"]["credential_id"], "moralink");
    assert_eq!(ops_plugin["status"]["enabled"], false);
    assert_eq!(ops_plugin["status"]["detected"], true);
    assert_eq!(ops_plugin["status"]["quick_enable_supported"], true);

    // Detail endpoints expose each plugin's embedded SKILL.md guide, and DELETE is rejected.
    let dev_detail = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/plugins/moralink-device")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert!(dev_detail["plugin"]["skill_body"]
        .as_str()
        .unwrap_or("")
        .contains("moralink phone"));

    let ops_detail = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/plugins/moralink-ops")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert!(ops_detail["plugin"]["skill_body"]
        .as_str()
        .unwrap_or("")
        .contains("moralink batch"));

    for id in ["moralink-device", "moralink-ops"] {
        let del_resp = app
            .clone()
            .oneshot(
                Request::delete(format!("/api/plugins/{id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_resp.status(), StatusCode::BAD_REQUEST);
    }

    // 1. Before enabling, plugin is disabled and devices/clients remain clean.
    let st0 = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/moralink/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st0["enabled"], false);
    assert_eq!(st0["installed"], true);
    assert_eq!(st0["supported"], true);
    let dev0 = read_json(
        app.clone()
            .oneshot(Request::get("/api/devices").body(Body::empty()).unwrap())
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(dev0["devices"].as_array().unwrap().len(), 0);

    // 2. Save encrypted credential & enable plugin via /api/moralink/config.
    let cfg_resp = app
        .clone()
        .oneshot(
            Request::put("/api/moralink/config")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "enabled": true,
                        "server_url": ml_server_url,
                        "access_key": "mlk_secret_test_key",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cfg_resp.status(), StatusCode::OK);
    let cfg_json = read_json(cfg_resp).await;
    assert_eq!(cfg_json["status"]["connected"], true);
    assert_eq!(cfg_json["status"]["online_assets"], 2);
    assert_eq!(cfg_json["status"]["hands_assets"], 1);
    assert!(credentials.get_view("moralink").unwrap().is_some());

    let plugins_online = read_json(
        app.clone()
            .oneshot(Request::get("/api/plugins").body(Body::empty()).unwrap())
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(plugins_online["summary"]["enabled"], 2);
    assert_eq!(plugins_online["summary"]["online"], 2);
    for id in ["moralink-device", "moralink-ops"] {
        let rec = plugins_online["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["manifest"]["id"] == id)
            .unwrap();
        assert_eq!(rec["status"]["enabled"], true);
        assert_eq!(rec["status"]["connected"], true);
        assert_eq!(rec["status"]["tone"], "online");
        assert_eq!(rec["status"]["credential_saved"], true);
        assert_eq!(rec["status"]["config_values"]["server_url"], ml_server_url);
        assert!(rec["status"]["config_values"].get("access_key").is_none());
    }

    // 3. Core /api/devices & /api/clients stay strictly scoped to native joined devices
    //    (MoraLink plugin assets remain isolated under /api/moralink/assets).
    let devs = read_json(
        app.clone()
            .oneshot(Request::get("/api/devices").body(Body::empty()).unwrap())
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(devs["devices"].as_array().unwrap().len(), 0);

    let clients = read_json(
        app.clone()
            .oneshot(Request::get("/api/clients").body(Body::empty()).unwrap())
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(clients["clients"].as_array().unwrap().len(), 0);

    let ml_assets = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/moralink/assets")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(ml_assets["assets"].as_array().unwrap().len(), 2);

    // 4. Device live status + active work client selection.
    let node_status = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/devices/ml:asset-pc-1/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(node_status["hands"], true);

    let work_resp = app
        .clone()
        .oneshot(
            Request::put("/api/clients/ml:asset-pc-1/work")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(work_resp.status(), StatusCode::OK);

    // 5. Remote File Management over MoraLink (list, preview, revision conflict, save, download).
    let list_json = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/clients/ml:asset-pc-1/files?path=")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(list_json["items"][0]["name"], "hello.txt");

    let prev = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/clients/ml:asset-pc-1/files/preview?path=hello.txt")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(prev["kind"], "text");
    assert_eq!(prev["content"], "hello world");

    let conflict = app
        .clone()
        .oneshot(
            Request::post("/api/clients/ml:asset-pc-1/files/text")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "path": "hello.txt",
                        "content": "stale",
                        "expected_revision": "rev:9999"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(conflict.status(), StatusCode::CONFLICT);

    let dl = app
        .clone()
        .oneshot(
            Request::get("/api/clients/ml:asset-pc-1/files/download?path=hello.txt")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dl.status(), StatusCode::OK);
    let dl_bytes = axum::body::to_bytes(dl.into_body(), 64 * 1024)
        .await
        .unwrap();
    assert_eq!(&dl_bytes[..], b"hello world");

    // 6. Agent Remote Workspace Hands: bind session to `ml:asset-pc-1` and run a real turn!
    runtime
        .set_session_target_device(HUB_AGENT_ID, MAIN_SESSION_ID, Some("ml:asset-pc-1".into()))
        .await
        .unwrap();
    let outcome = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Edit hello.txt and check with cat".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(outcome.content.contains("remote edit and shell verified"));
    assert_eq!(
        std::fs::read_to_string(remote_dir.path().join("hello.txt")).unwrap(),
        "hello moralink"
    );

    // Every Agent workspace call must have sent `ai: true` to respect target node sovereignty!
    let calls = ai_calls.lock().unwrap();
    assert!(calls
        .iter()
        .any(|(id, act, ai)| id == "asset-pc-1" && act == "fs.read" && *ai));
    assert!(calls
        .iter()
        .any(|(id, act, ai)| id == "asset-pc-1" && act == "fs.edit" && *ai));
    assert!(calls
        .iter()
        .any(|(id, act, ai)| id == "asset-pc-1" && act == "sys.shell" && *ai));
    drop(calls);

    // 7. Remote ACP over MoraLink: list, probe, switch engine, stream turn, and close on switch back.
    let ml_acp_list = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/llm/acp/agents?device_id=ml:asset-pc-1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(ml_acp_list["agents"][0]["id"], "codex");
    assert_eq!(ml_acp_list["agents"][0]["available"], true);

    let ml_acp_probe = read_json(
        app.clone()
            .oneshot(
                Request::post(
                    "/api/llm/acp/agents/codex/probe?device_id=ml:asset-pc-1&refresh=true",
                )
                .body(Body::empty())
                .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(ml_acp_probe["id"], "codex");
    assert_eq!(ml_acp_probe["models"][0]["id"], "gpt-5.4");

    runtime
        .set_session_engine(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "codex".into(),
            },
        )
        .await
        .unwrap();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<RuntimeEvent>();
    let acp_outcome = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "run codex on my office linux via moralink".into(),
                images: Vec::new(),
                model_override: None,
            },
            Some(ev_tx),
        )
        .await
        .unwrap();
    assert_eq!(acp_outcome.content, "remote link2 codex reply");

    let mut saw_think = false;
    let mut saw_tool_start = false;
    let mut saw_tool_result = false;
    while let Ok(ev) = ev_rx.try_recv() {
        match ev {
            RuntimeEvent::ThinkingDelta { delta, .. } if delta == "ml-thinking" => saw_think = true,
            RuntimeEvent::ToolStart { name, .. } if name == "bash" => saw_tool_start = true,
            RuntimeEvent::ToolResult { name, ok, .. } if name == "bash" && ok => {
                saw_tool_result = true
            }
            _ => {}
        }
    }
    assert!(
        saw_think,
        "expected ThinkingDelta streamed from MoraLink ACP"
    );
    assert!(
        saw_tool_start,
        "expected ToolStart streamed from MoraLink ACP"
    );
    assert!(
        saw_tool_result,
        "expected ToolResult streamed from MoraLink ACP"
    );

    let recorded_turns = acp_turns.lock().unwrap();
    assert_eq!(recorded_turns.len(), 1);
    assert_eq!(recorded_turns[0].acp_agent, "codex");
    assert!(
        recorded_turns[0].mcp_servers.is_empty(),
        "MoraLink remote ACP must not forward local loopback MCP bridge URLs"
    );
    drop(recorded_turns);

    let hot_after = runtime
        .sessions()
        .get(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    assert_eq!(
        hot_after.acp_session_id.as_deref(),
        Some("ml-codex-sess-99")
    );
    assert_eq!(hot_after.acp_host_device.as_deref(), Some("ml:asset-pc-1"));

    // Switching back to API must notify MoraLink node to close the remote ACP window.
    runtime
        .set_session_engine(HUB_AGENT_ID, MAIN_SESSION_ID, SessionEngine::Api)
        .await
        .unwrap();
    let closes = acp_closes.lock().unwrap();
    assert!(
        closes
            .iter()
            .any(|(a, w)| a == HUB_AGENT_ID && w == MAIN_SESSION_ID),
        "expected /acp/close call on MoraLink node when leaving ACP engine"
    );
    drop(closes);

    // 9. Independent per-plugin toggle & per-agent prompt isolation via RuntimeHook.
    let ops_off_resp = app
        .clone()
        .oneshot(
            Request::put("/api/plugins/moralink-ops/config")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "enabled": false, "values": {} }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ops_off_resp.status(), StatusCode::OK);
    let ops_off_json = read_json(ops_off_resp).await;
    assert_eq!(ops_off_json["plugin"]["status"]["enabled"], false);
    assert_eq!(ops_off_json["plugin"]["status"]["connected"], false);

    // `moralink-device` must remain online independently when `moralink-ops` is disabled.
    let dev_after_ops_off = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/plugins/moralink-device/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(dev_after_ops_off["plugin"]["status"]["enabled"], true);
    assert_eq!(dev_after_ops_off["plugin"]["status"]["connected"], true);
    assert_eq!(dev_after_ops_off["plugin"]["status"]["tone"], "online");

    // Unmounted agent sees neither prompt guide.
    let hub_cfg = runtime.agents().get(HUB_AGENT_ID).unwrap();
    let hub_session = runtime
        .sessions()
        .get(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    let ctx_unmounted = runtime
        .context()
        .assemble(&hub_cfg, &hub_session, AssembleOptions::default())
        .unwrap();
    assert!(!ctx_unmounted.messages[0].content.contains("moralink phone"));
    assert!(!ctx_unmounted.messages[0].content.contains("moralink batch"));

    // Mount both plugins while only `moralink-device` is enabled -> only device guide is injected.
    let emp_both = app
        .clone()
        .oneshot(
            Request::post(format!("/api/agent/{HUB_AGENT_ID}/empowerment"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "plugins": ["moralink-device", "moralink-ops"] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(emp_both.status(), StatusCode::OK);
    let hub_mounted_both = runtime.agents().get(HUB_AGENT_ID).unwrap();
    let ctx_device_only = runtime
        .context()
        .assemble(&hub_mounted_both, &hub_session, AssembleOptions::default())
        .unwrap();
    assert!(ctx_device_only.messages[0]
        .content
        .contains("moralink phone"));
    assert!(!ctx_device_only.messages[0]
        .content
        .contains("moralink batch"));

    // Re-enable `moralink-ops` -> both guides appear; unmount `moralink-device` -> only ops guide appears.
    let ops_on_resp = app
        .clone()
        .oneshot(
            Request::put("/api/plugins/moralink-ops/config")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "enabled": true, "values": {} }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ops_on_resp.status(), StatusCode::OK);
    let ctx_both = runtime
        .context()
        .assemble(&hub_mounted_both, &hub_session, AssembleOptions::default())
        .unwrap();
    assert!(ctx_both.messages[0].content.contains("moralink phone"));
    assert!(ctx_both.messages[0].content.contains("moralink batch"));

    let emp_ops_only = app
        .clone()
        .oneshot(
            Request::post(format!("/api/agent/{HUB_AGENT_ID}/empowerment"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "plugins": ["moralink-ops"] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(emp_ops_only.status(), StatusCode::OK);
    let hub_ops_only = runtime.agents().get(HUB_AGENT_ID).unwrap();
    let ctx_ops_only = runtime
        .context()
        .assemble(&hub_ops_only, &hub_session, AssembleOptions::default())
        .unwrap();
    assert!(!ctx_ops_only.messages[0].content.contains("moralink phone"));
    assert!(ctx_ops_only.messages[0].content.contains("moralink batch"));

    ml_handle.abort();
}

#[tokio::test]
async fn moralink_reports_unsupported_when_cli_is_missing() {
    let dir = tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared_db.clone()).unwrap();
    let projects = ProjectStore::from_shared(shared_db.clone(), None).unwrap();
    let config = ConfigStore::from_shared(shared_db.clone()).unwrap();
    let credentials = CredentialStore::from_shared(paths.data_dir(), shared_db.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(&ws);

    let scripted_llm = Arc::new(ScriptedLlm {
        responses: Mutex::new(VecDeque::from(vec![
            CompletionResponse {
                id: "t1".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                tool_calls: vec![ToolCall {
                    id: "c1".into(),
                    name: "read".into(),
                    arguments: json!({ "path": "hello.txt" }),
                }],
                ..Default::default()
            },
            CompletionResponse {
                id: "t2".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "tool reported unsupported".into(),
                ..Default::default()
            },
        ])),
    });
    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::from_env(None).unwrap()),
        AcpRuntime::default(),
    );
    let runtime = Runtime::with_custom_client(
        scripted_llm,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        &ws,
    )
    .with_credentials(credentials.clone());

    let moralink = MoraLinkBridge::new_isolated(credentials, config.clone());
    let browser = BrowserManager::new(paths.data_dir().to_path_buf());
    let app = router_with_extensions(
        AppState {
            llm,
            runtime: runtime.clone(),
            workspace_root: ws,
            bus,
            devices,
            projects,
            config,
        },
        browser,
        moralink,
    );

    // 1. Status explicitly reports installed=false, supported=false, connected=false.
    let st = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/moralink/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st["installed"], false);
    assert_eq!(st["supported"], false);
    assert_eq!(st["connected"], false);
    assert!(st["error"]
        .as_str()
        .unwrap_or("")
        .contains("未检测到 moralink CLI"));

    // 1b. /api/plugins reports both built-in MoraLink plugins as unsupported and rejects enabling with 501.
    let plugins_missing = read_json(
        app.clone()
            .oneshot(Request::get("/api/plugins").body(Body::empty()).unwrap())
            .await
            .unwrap(),
    )
    .await;
    for id in ["moralink-device", "moralink-ops"] {
        let rec = plugins_missing["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["manifest"]["id"] == id)
            .unwrap_or_else(|| panic!("missing built-in plugin `{id}`"));
        assert_eq!(rec["manifest"]["origin"], "builtin");
        assert_eq!(rec["manifest"]["removable"], false);
        assert_eq!(rec["status"]["enabled"], false);
        assert_eq!(rec["status"]["detected"], false);
        assert_eq!(rec["status"]["quick_enable_supported"], false);
        assert_eq!(rec["status"]["tone"], "warning");
        assert!(rec["status"]["error"]
            .as_str()
            .unwrap_or("")
            .contains("未检测到 moralink CLI"));

        let enable_resp = app
            .clone()
            .oneshot(
                Request::put(format!("/api/plugins/{id}/config"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "enabled": true, "values": {} }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(enable_resp.status(), StatusCode::NOT_IMPLEMENTED);
        let err_json = read_json(enable_resp).await;
        assert!(err_json["error"]
            .as_str()
            .unwrap_or("")
            .contains("未检测到 moralink CLI"));
    }

    // 2. Enabling/configuring, listing assets, invoking, device status, work client, and remote files return 501.
    let cfg_resp = app
        .clone()
        .oneshot(
            Request::put("/api/moralink/config")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "enabled": true,
                        "server_url": "http://127.0.0.1:16880",
                        "access_key": "k"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cfg_resp.status(), StatusCode::NOT_IMPLEMENTED);

    for req in [
        Request::get("/api/moralink/assets")
            .body(Body::empty())
            .unwrap(),
        Request::post("/api/moralink/assets/asset-pc-1/invoke")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "action": "node.status", "params": {} }).to_string(),
            ))
            .unwrap(),
        Request::get("/api/moralink/assets/asset-pc-1/screen/stream")
            .body(Body::empty())
            .unwrap(),
        Request::get("/api/devices/ml:asset-pc-1/status")
            .body(Body::empty())
            .unwrap(),
        Request::put("/api/clients/ml:asset-pc-1/work")
            .body(Body::empty())
            .unwrap(),
        Request::get("/api/clients/ml:asset-pc-1/files?path=")
            .body(Body::empty())
            .unwrap(),
    ] {
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_IMPLEMENTED);
        let body = read_json(resp).await;
        assert!(body["error"]
            .as_str()
            .unwrap_or("")
            .contains("未检测到 moralink CLI"));
    }

    // 3. ACP listing for ml:* reports unsupported=true cleanly.
    let acp_json = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/llm/acp/agents?device_id=ml:asset-pc-1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(acp_json["unsupported"], true);
    assert_eq!(acp_json["agents"].as_array().unwrap().len(), 0);
    assert!(acp_json["error"]
        .as_str()
        .unwrap_or("")
        .contains("未检测到 moralink CLI"));

    // 4. Local workbench endpoints (/api/devices, /api/clients) still return 200 OK empty arrays.
    let devs = read_json(
        app.clone()
            .oneshot(Request::get("/api/devices").body(Body::empty()).unwrap())
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(devs["devices"].as_array().unwrap().len(), 0);
    let clients = read_json(
        app.clone()
            .oneshot(Request::get("/api/clients").body(Body::empty()).unwrap())
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(clients["clients"].as_array().unwrap().len(), 0);

    // 5. Agent Workspace Hands & Remote ACP on ml:asset-pc-1 cleanly return missing CLI error.
    runtime
        .set_session_target_device(HUB_AGENT_ID, MAIN_SESSION_ID, Some("ml:asset-pc-1".into()))
        .await
        .unwrap();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<RuntimeEvent>();
    let _ = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Read hello.txt".into(),
                images: Vec::new(),
                model_override: None,
            },
            Some(ev_tx),
        )
        .await
        .unwrap();
    let mut saw_cli_missing_tool_err = false;
    while let Ok(ev) = ev_rx.try_recv() {
        if let RuntimeEvent::ToolResult { ok, output, .. } = ev {
            if !ok && output.contains("未检测到 moralink CLI") {
                saw_cli_missing_tool_err = true;
            }
        }
    }
    assert!(
        saw_cli_missing_tool_err,
        "expected ToolResult error mentioning missing moralink CLI"
    );

    runtime
        .set_session_engine(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "codex".into(),
            },
        )
        .await
        .unwrap();
    let acp_err = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "Run remote codex".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap_err();
    assert!(
        acp_err.to_string().contains("未检测到 moralink CLI"),
        "unexpected ACP error: {acp_err}"
    );

    // 6. Even if mounted on an agent, missing CLI prevents prompt injection.
    let emp_missing = app
        .clone()
        .oneshot(
            Request::post(format!("/api/agent/{HUB_AGENT_ID}/empowerment"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "plugins": ["moralink-device", "moralink-ops"] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(emp_missing.status(), StatusCode::OK);
    let hub_missing = runtime.agents().get(HUB_AGENT_ID).unwrap();
    let hub_missing_session = runtime
        .sessions()
        .get(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    let ctx_missing = runtime
        .context()
        .assemble(
            &hub_missing,
            &hub_missing_session,
            AssembleOptions::default(),
        )
        .unwrap();
    assert!(!ctx_missing.messages[0].content.contains("moralink phone"));
    assert!(!ctx_missing.messages[0].content.contains("moralink batch"));
}
