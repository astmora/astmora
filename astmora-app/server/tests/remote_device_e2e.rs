use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;

use astmora_server::{
    bus::AttentionBus,
    capability::CapabilityRegistry,
    config::ConfigStore,
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore,
        HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    http::{router, AppState},
    issues::WorkIssueStore,
    llm::{
        AcpAgentInfo, AcpEvent, AcpRuntime, AcpTurnOutcome, ApiLlmClient, CompletionRequest,
        CompletionResponse, EventSink, LlmClient, LlmError, LlmHub, LlmStreamEvent, ToolCall,
    },
    memory::MemoryStore,
    runtime::{CompactPolicy, Runtime, TurnRequest},
};

struct ScriptedLlm {
    responses: Mutex<VecDeque<CompletionResponse>>,
}

impl ScriptedLlm {
    fn new(responses: Vec<CompletionResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
        }
    }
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
                id: "fallback".into(),
                model: req.model.clone(),
                provider_id: "mock".into(),
                content: "fallback".into(),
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

#[tokio::test]
async fn remote_cli_node_supports_hands_routing_remote_acp_and_mcp_tunnel() {
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("server_ws");
    std::fs::create_dir_all(&workspace).unwrap();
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
    let issues = WorkIssueStore::from_shared(shared_db.clone()).unwrap();
    let config = ConfigStore::from_shared(shared_db.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace);

    let scripted_llm = Arc::new(ScriptedLlm::new(vec![
        CompletionResponse {
            id: "r1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![ToolCall {
                id: "call-read-1".into(),
                name: "read".into(),
                arguments: json!({ "path": "Cargo.toml" }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "r2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "saw remote Cargo.toml".into(),
            ..Default::default()
        },
    ]));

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
        &workspace,
    );
    runtime.configure_mcp_bridge("http://127.0.0.1:18100", "test-mcp-secret");

    let app = router(AppState {
        llm,
        runtime: runtime.clone(),
        workspace_root: workspace.clone(),
        bus,
        devices: devices.clone(),
        issues,
        config,
    });

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // Connect a mock CLI node over /ws advertising Hands + Remote ACP (claude).
    let ws_url = format!("ws://{addr}/ws");
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    let advertised = vec![AcpAgentInfo {
        id: "claude".into(),
        name: "Claude Code (Local)".into(),
        available: true,
        modes: vec![],
        models: vec![],
        current_mode: None,
        current_model: None,
    }];
    ws.send(Message::Text(
        json!({
            "type": "hello",
            "clientId": "cli-mac-1",
            "clientType": "cli",
            "name": "MacBook-Pro",
            "hands": true,
            "workspace": "/Users/dev/project-x",
            "acpAgents": advertised,
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();

    // Wait for hello.ok
    let hello_ok: Value = loop {
        let msg = ws.next().await.unwrap().unwrap();
        if let Message::Text(txt) = msg {
            let v: Value = serde_json::from_str(&txt).unwrap();
            if v["type"] == "hello.ok" {
                break v;
            }
        }
    };
    assert_eq!(hello_ok["deviceId"], "cli-mac-1");
    assert_eq!(hello_ok["hands"], true);
    assert_eq!(hello_ok["acpAgentsCount"], 1);

    // Spawn mock CLI responder loop handling both Source 1 (device_command) and Source 2 (acp_turn_start + acp_mcp_request).
    let mcp_tunnel_verified = Arc::new(Mutex::new(false));
    let mcp_flag = mcp_tunnel_verified.clone();
    let node_task = tokio::spawn(async move {
        let mut waiting_mcp_turn: Option<String> = None;
        while let Some(Ok(Message::Text(txt))) = ws.next().await {
            let Ok(v) = serde_json::from_str::<Value>(&txt) else {
                continue;
            };
            match v["type"].as_str().unwrap_or("") {
                "device_command" => {
                    let req_id = v["requestId"].as_str().unwrap_or("").to_owned();
                    let tool_name = v["arguments"]["name"].as_str().unwrap_or("");
                    let path = v["arguments"]["arguments"]["path"].as_str().unwrap_or("");
                    let reply = json!({
                        "type": "device_result",
                        "requestId": req_id,
                        "ok": true,
                        "result": { "text": format!("remote-file({tool_name}:{path}) = [package]") },
                    });
                    let _ = ws.send(Message::Text(reply.to_string().into())).await;
                }
                "acp_turn_start" => {
                    let turn_id = v["turnId"].as_str().unwrap_or("").to_owned();
                    assert_eq!(v["request"]["cwd"], "/Users/dev/project-x");
                    waiting_mcp_turn = Some(turn_id);
                    // Exercise the reverse cloud MCP tunnel before completing the turn.
                    let mcp_req = json!({
                        "type": "acp_mcp_request",
                        "requestId": "mcp-1",
                        "agentId": HUB_AGENT_ID,
                        "payload": {
                            "jsonrpc": "2.0",
                            "id": 1,
                            "method": "tools/list",
                            "params": {}
                        }
                    });
                    let _ = ws.send(Message::Text(mcp_req.to_string().into())).await;
                }
                "acp_mcp_response" => {
                    if v["status"].as_u64() == Some(200)
                        && v["body"]["result"]["tools"].is_array()
                    {
                        *mcp_flag.lock().unwrap() = true;
                    }
                    if let Some(turn_id) = waiting_mcp_turn.take() {
                        let ev = json!({
                            "type": "acp_event",
                            "turnId": turn_id,
                            "event": AcpEvent::AnswerDelta("remote claude reply".into()),
                        });
                        let _ = ws.send(Message::Text(ev.to_string().into())).await;
                        let done = json!({
                            "type": "acp_turn_done",
                            "turnId": turn_id,
                            "ok": true,
                            "outcome": AcpTurnOutcome {
                                session_id: "claude-local-sid-1".into(),
                                content: "remote claude reply".into(),
                                thinking: String::new(),
                                stop_reason: "end_turn".into(),
                                reused_session: false,
                                usage: None,
                                current_mode: None,
                                current_model: None,
                            }
                        });
                        let _ = ws.send(Message::Text(done.to_string().into())).await;
                    }
                }
                _ => {}
            }
        }
    });

    let http = reqwest::Client::new();
    let base = format!("http://{addr}");

    // 1. Check /api/devices and /api/llm/acp/agents?device_id=cli-mac-1
    let devs: Value = http
        .get(format!("{base}/api/devices"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(devs["devices"][0]["id"], "cli-mac-1");
    assert_eq!(devs["devices"][0]["hands"], true);
    assert_eq!(devs["devices"][0]["acp_agents"][0]["id"], "claude");

    let clients_list: Value = http
        .get(format!("{base}/api/clients"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(clients_list["clients"][0]["id"], "cli-mac-1");
    assert_eq!(clients_list["clients"][0]["hands"], true);
    assert_eq!(clients_list["clients"][0]["acp_agents"][0]["id"], "claude");

    let remote_acp: Value = http
        .get(format!("{base}/api/llm/acp/agents?device_id=cli-mac-1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(remote_acp["agents"][0]["id"], "claude");

    // 2. Bind session target to cli-mac-1
    let target_resp: Value = http
        .put(format!(
            "{base}/api/agent/{HUB_AGENT_ID}/sessions/{MAIN_SESSION_ID}/target"
        ))
        .json(&json!({ "target_device": "cli-mac-1" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(target_resp["ok"], true);
    assert_eq!(target_resp["session"]["target_device"], "cli-mac-1");

    // 3. Source 1: Cloud API turn transparently dispatches `read` to cli-mac-1 Hands
    let api_out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "read Cargo.toml on my mac".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(api_out.content, "saw remote Cargo.toml");

    // 4. Source 2: Switch same session to acp:claude -> runs Remote ACP on cli-mac-1 + verifies MCP tunnel
    let eng_resp: Value = http
        .put(format!(
            "{base}/api/agent/{HUB_AGENT_ID}/sessions/{MAIN_SESSION_ID}/engine"
        ))
        .json(&json!({ "engine": "acp:claude" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(eng_resp["ok"], true);

    let acp_out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "now use local claude code".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(acp_out.content, "remote claude reply");
    assert!(
        *mcp_tunnel_verified.lock().unwrap(),
        "remote ACP node must be able to reach cloud MCP bridge over /ws tunnel"
    );

    node_task.abort();
    server_handle.abort();
}
