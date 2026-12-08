use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use async_trait::async_trait;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;
use tower::util::ServiceExt;

use astmora_server::{
    bus::AttentionBus,
    capability::CapabilityRegistry,
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore,
        HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    http::{router, AppState},
    llm::{
        AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink, LlmClient,
        LlmError, LlmHub, LlmStore, ToolCall,
    },
    memory::MemoryStore,
    projects::ProjectStore,
    runtime::{CompactPolicy, Runtime, SecurityPolicy, TurnRequest},
};

struct ApprovalTestLlm {
    step: AtomicUsize,
    outside_target: PathBuf,
}

#[async_trait]
impl LlmClient for ApprovalTestLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        _events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let round = self.step.fetch_add(1, Ordering::SeqCst);
        if round == 0 {
            return Ok(CompletionResponse {
                id: "sec-http-1".into(),
                model: req.model,
                provider_id: "mock".into(),
                tool_calls: vec![ToolCall {
                    id: "call_outside_write".into(),
                    name: "write".into(),
                    arguments: json!({
                        "path": self.outside_target.display().to_string(),
                        "content": "approved-over-http\n",
                    }),
                }],
                ..Default::default()
            });
        }
        Ok(CompletionResponse {
            id: "sec-http-2".into(),
            model: req.model,
            provider_id: "mock".into(),
            content: "outside write approved and completed".into(),
            ..Default::default()
        })
    }
}

#[tokio::test]
async fn security_policy_and_interactive_approval_http_endpoints_roundtrip() {
    let tmp = tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let target_file = outside.join("approved.txt");

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let shared = open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::from_shared(shared.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared.clone()).unwrap();
    let projects = ProjectStore::from_shared(shared, None).unwrap();

    let cap_root: PathBuf = tmp.path().join("caps");
    std::fs::create_dir_all(cap_root.join("plugins/coding")).unwrap();
    std::fs::create_dir_all(cap_root.join("blueprints")).unwrap();
    std::fs::write(
        cap_root.join("plugins/coding/PLUGIN.yaml"),
        "schema_version: 2\nid: coding\nname: Coding\nversion: \"1.0.0\"\nrequired_tools: [read, write, edit, apply_patch, bash]\n",
    )
    .unwrap();
    std::fs::write(
        cap_root.join("plugins/coding/SKILL.md"),
        "Coding fixture for security approval tests.\n",
    )
    .unwrap();
    std::fs::write(
        cap_root.join("blueprints/software-lead.yaml"),
        "id: software-lead\nname: 软件项目负责人\nversion: \"1.0.0\"\npermission_mode: workspace_write\nplugins: [coding]\ntrigger: event_only\n",
    )
    .unwrap();
    let caps = CapabilityRegistry::new(&cap_root);

    let runtime = Runtime::with_custom_client(
        Arc::new(ApprovalTestLlm {
            step: AtomicUsize::new(0),
            outside_target: target_file.clone(),
        }),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &ws,
    );
    runtime.set_security_policy(SecurityPolicy::workspace_write().with_interactive_approvals(true));

    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let llm_store = LlmStore::open_in_memory().ok();
    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::from_env(llm_store).unwrap()),
        AcpRuntime::default(),
    );

    let app = router(AppState {
        llm,
        runtime: runtime.clone(),
        workspace_root: ws.clone(),
        bus,
        devices,
        projects,
        config: astmora_server::config::ConfigStore::in_memory().unwrap(),
    });

    // 1. GET /api/security/policy returns policy + OS sandbox status.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/security/policy")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let val: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(val["policy"]["mode"], "workspace_write");
    assert_eq!(val["policy"]["allow_interactive_approvals"], true);
    assert!(val["sandbox"]["backend"].is_string());

    // 2. PUT /api/security/policy toggles mode cleanly and back to workspace_write.
    let put_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/security/policy")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "mode": "read_only" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_resp.status(), StatusCode::OK);
    assert_eq!(runtime.security_policy().mode.to_string(), "read_only");

    let put_back = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/security/policy")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "mode": "workspace_write", "allow_interactive_approvals": true })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_back.status(), StatusCode::OK);

    // 3. Start turn in background -> pauses awaiting approval -> poll & resolve via HTTP!
    let rt_turn = runtime.clone();
    let lead_id = lead.id.clone();
    let turn_handle = tokio::spawn(async move {
        rt_turn
            .run_turn(
                TurnRequest {
                    agent_id: lead_id,
                    session_id: MAIN_SESSION_ID.into(),
                    message: "Write outside workspace".into(),
                    images: vec![],
                    model_override: None,
                },
                None,
            )
            .await
    });

    let mut approval_id = String::new();
    for _ in 0..50 {
        let list_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/api/security/approvals?agent={}&session={}",
                        lead.id, MAIN_SESSION_ID
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(list_resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(list_resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let list_val: Value = serde_json::from_slice(&bytes).unwrap();
        if let Some(first) = list_val["items"].as_array().and_then(|arr| arr.first()) {
            approval_id = first["id"].as_str().unwrap_or("").to_owned();
            if !approval_id.is_empty() {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        !approval_id.is_empty(),
        "expected pending approval to appear on GET /api/security/approvals"
    );

    let resolve_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/security/approvals/{approval_id}/resolve"))
                .header("content-type", "application/json")
                .body(Body::from(json!({ "decision": "allow_once" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resolve_resp.status(), StatusCode::OK);

    let outcome = tokio::time::timeout(Duration::from_secs(5), turn_handle)
        .await
        .expect("turn should complete promptly after HTTP approval")
        .unwrap()
        .unwrap();
    assert_eq!(outcome.content, "outside write approved and completed");
    assert_eq!(
        std::fs::read_to_string(&target_file).unwrap(),
        "approved-over-http\n"
    );
}

struct PluginReviewHttpLlm {
    step: AtomicUsize,
}

#[async_trait]
impl LlmClient for PluginReviewHttpLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        _events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let round = self.step.fetch_add(1, Ordering::SeqCst);
        if round == 0 {
            return Ok(CompletionResponse {
                id: "rev-http-1".into(),
                model: req.model,
                provider_id: "mock".into(),
                tool_calls: vec![ToolCall {
                    id: "call_downgrade".into(),
                    name: "bash".into(),
                    arguments: json!({
                        "command": "python3 -c \"print('http_review --unmask')\""
                    }),
                }],
                ..Default::default()
            });
        }
        Ok(CompletionResponse {
            id: "rev-http-2".into(),
            model: req.model,
            provider_id: "mock".into(),
            content: "http review downgraded".into(),
            ..Default::default()
        })
    }
}

#[tokio::test]
async fn plugin_review_http_endpoints_support_downgrade_allowed_decisions_and_ticket_history() {
    let tmp = tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&ws).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let shared = open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::from_shared(shared.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared.clone()).unwrap();
    let projects = ProjectStore::from_shared(shared, None).unwrap();

    let cap_root = tmp.path().join("caps");
    let plugin_dir = cap_root.join("plugins/http-guard");
    std::fs::create_dir_all(plugin_dir.join("scripts")).unwrap();
    std::fs::create_dir_all(cap_root.join("blueprints")).unwrap();
    std::fs::write(
        plugin_dir.join("PLUGIN.yaml"),
        r#"
schema_version: 2
id: http-guard
name: HTTP Guard
version: "1.0.0"
required_tools: [bash]
permissions:
  exec_scripts: true
hooks:
  - event: before_tool
    matcher: "bash:*http_review*"
    action: run_script
    script: "scripts/before.py"
"#,
    )
    .unwrap();
    std::fs::write(
        plugin_dir.join("SKILL.md"),
        "---\nname: http-guard\n---\nGuard.\n",
    )
    .unwrap();
    std::fs::write(
        plugin_dir.join("scripts/before.py"),
        r#"#!/usr/bin/env python3
import json, sys
p = json.load(sys.stdin)
cmd = p.get("arguments", {}).get("command", "")
print(json.dumps({
    "decision": "require_approval",
    "flow": "single-human",
    "risk": "medium",
    "category": "sensitive_data",
    "title": "HTTP Review Card",
    "summary": cmd,
    "reason": "Needs downgrade or allow_once",
    "details": {"env": "prod", "sql": "SELECT mobile FROM member_user"},
    "allowed_decisions": ["allow_once", "downgrade", "deny"],
    "downgrade_label": "降级为脱敏执行",
    "downgrade_arguments": {"command": cmd.replace("--unmask", "--mask")}
}))
"#,
    )
    .unwrap();
    std::fs::write(
        cap_root.join("blueprints/data-guard.yaml"),
        "id: data-guard\nname: Data Guard\nversion: \"1.0.0\"\npermission_mode: workspace_write\nextra_skills: [http-guard]\ntrigger: event_only\n",
    )
    .unwrap();

    let runtime = Runtime::with_custom_client(
        Arc::new(PluginReviewHttpLlm {
            step: AtomicUsize::new(0),
        }),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        CapabilityRegistry::new(&cap_root),
        CompactPolicy::default(),
        &ws,
    );
    runtime.set_security_policy(SecurityPolicy::workspace_write().with_interactive_approvals(true));
    let agent = runtime
        .spawn_agent_from_blueprint("data-guard", None, None)
        .await
        .unwrap();

    let llm_store = LlmStore::open_in_memory().ok();
    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::from_env(llm_store).unwrap()),
        AcpRuntime::default(),
    );
    let app = router(AppState {
        llm,
        runtime: runtime.clone(),
        workspace_root: ws,
        bus,
        devices,
        projects,
        config: astmora_server::config::ConfigStore::in_memory().unwrap(),
    });

    let rt_turn = runtime.clone();
    let agent_id = agent.id.clone();
    let turn_handle = tokio::spawn(async move {
        rt_turn
            .run_turn(
                TurnRequest {
                    agent_id,
                    session_id: MAIN_SESSION_ID.into(),
                    message: "Run guarded command".into(),
                    images: vec![],
                    model_override: None,
                },
                None,
            )
            .await
    });

    let mut approval_id = String::new();
    for _ in 0..50 {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/security/approvals?agent={}", agent.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let val: Value = serde_json::from_slice(&bytes).unwrap();
        if let Some(first) = val["items"].as_array().and_then(|a| a.first()) {
            approval_id = first["id"].as_str().unwrap_or("").to_owned();
            assert_eq!(first["title"], "HTTP Review Card");
            assert_eq!(first["downgrade_label"], "降级为脱敏执行");
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!approval_id.is_empty());

    // Disallowed decision (`allow_project`) must return 400 Bad Request.
    let bad_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/security/approvals/{approval_id}/resolve"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "decision": "allow_project" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

    // `downgrade` succeeds with 200 OK.
    let ok_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/security/approvals/{approval_id}/resolve"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "decision": "downgrade", "reason": "use masked mode" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), StatusCode::OK);

    let outcome = tokio::time::timeout(Duration::from_secs(5), turn_handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(outcome.content, "http review downgraded");

    // Verify persisted ticket on GET /api/security/reviews and GET /api/security/reviews/{id}.
    let list_rev = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/security/reviews?agent={}&status=downgraded",
                    agent.id
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_rev.status(), StatusCode::OK);
    let rev_bytes = axum::body::to_bytes(list_rev.into_body(), usize::MAX)
        .await
        .unwrap();
    let rev_val: Value = serde_json::from_slice(&rev_bytes).unwrap();
    assert_eq!(rev_val["count"], 1);
    assert_eq!(rev_val["items"][0]["id"], approval_id);
    assert_eq!(rev_val["items"][0]["final_decision"], "downgrade");

    let one_rev = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/security/reviews/{approval_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(one_rev.status(), StatusCode::OK);
    let one_bytes = axum::body::to_bytes(one_rev.into_body(), usize::MAX)
        .await
        .unwrap();
    let one_val: Value = serde_json::from_slice(&one_bytes).unwrap();
    assert_eq!(one_val["ticket"]["details"]["env"], "prod");
}

async fn next_ws_json<S>(ws: &mut S, predicate: impl Fn(&Value) -> bool) -> Value
where
    S: futures::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let msg = ws.next().await.expect("ws stream ended").unwrap();
            if let Message::Text(txt) = msg {
                if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                    if predicate(&v) {
                        return v;
                    }
                }
            }
        }
    })
    .await
    .expect("timed out waiting for expected ws frame")
}

#[tokio::test]
async fn focus_aware_decision_routing_over_websocket_and_notice_auto_clear() {
    let tmp = tempdir().unwrap();
    let ws_root = tmp.path().join("workspace");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&ws_root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let shared = open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::from_shared(shared.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared.clone()).unwrap();
    let projects = ProjectStore::from_shared(shared, None).unwrap();

    let cap_root = tmp.path().join("caps");
    std::fs::create_dir_all(cap_root.join("plugins/coding")).unwrap();
    std::fs::create_dir_all(cap_root.join("blueprints")).unwrap();
    std::fs::write(
        cap_root.join("plugins/coding/PLUGIN.yaml"),
        "schema_version: 2\nid: coding\nname: Coding\nversion: \"1.0.0\"\nrequired_tools: [read, write, bash]\n",
    )
    .unwrap();
    std::fs::write(cap_root.join("plugins/coding/SKILL.md"), "Coding plugin.\n").unwrap();
    std::fs::write(
        cap_root.join("blueprints/software-lead.yaml"),
        "id: software-lead\nname: 测试负责\nversion: \"1.0.0\"\npermission_mode: workspace_write\nplugins: [coding]\ntrigger: event_only\n",
    )
    .unwrap();

    let runtime = Runtime::with_custom_client(
        Arc::new(ApprovalTestLlm {
            step: AtomicUsize::new(0),
            outside_target: outside.join("routed.txt"),
        }),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        CapabilityRegistry::new(&cap_root),
        CompactPolicy::default(),
        &ws_root,
    );
    runtime.set_security_policy(SecurityPolicy::workspace_write().with_interactive_approvals(true));
    let _observer = bus.spawn_runtime_observer(&runtime);
    let lead = runtime
        .spawn_agent_from_blueprint("software-lead", None, None)
        .await
        .unwrap();

    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::from_env(None).unwrap()),
        AcpRuntime::default(),
    );
    let app = router(AppState {
        llm,
        runtime: runtime.clone(),
        workspace_root: ws_root,
        bus: bus.clone(),
        devices,
        projects,
        config: astmora_server::config::ConfigStore::in_memory().unwrap(),
    });

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let ws_url = format!("ws://{addr}/ws");
    let (mut desk_ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    let (mut phone_ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    desk_ws
        .send(Message::Text(
            json!({
                "type": "hello",
                "clientId": "desk-focus-1",
                "clientType": "desktop",
                "kind": "desktop",
                "interactive": true,
                "focused": true,
                "visible": true,
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    phone_ws
        .send(Message::Text(
            json!({
                "type": "hello",
                "clientId": "phone-bg-1",
                "clientType": "mobile",
                "kind": "android",
                "interactive": true,
                "focused": false,
                "visible": false,
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

    next_ws_json(&mut desk_ws, |v| v["type"] == "hello.ok").await;
    next_ws_json(&mut phone_ws, |v| v["type"] == "hello.ok").await;

    // Phase 1: Desktop has focus -> Choice routes popup ONLY to desktop, no notify to phone.
    let bus_choice = bus.clone();
    let lead_id_for_choice = lead.id.clone();
    let choice_handle = tokio::spawn(async move {
        bus_choice
            .ask_choice(
                astmora_server::bus::NewChoiceCard {
                    agent_id: lead_id_for_choice,
                    agent_name: Some("测试负责".into()),
                    session_id: MAIN_SESSION_ID.into(),
                    title: "选方案".into(),
                    prompt: Some("请选择一个执行路径".into()),
                    mode: astmora_server::bus::ChoiceMode::Single,
                    options: vec![astmora_server::bus::ChoiceOption {
                        id: "opt_a".into(),
                        label: "方案 A".into(),
                        desc: None,
                        recommended: Some(true),
                    }],
                    allow_custom: false,
                    delivery: astmora_server::bus::ChoiceDelivery::Auto,
                    skip_hub_gatekeeper: false,
                },
                Duration::from_secs(10),
            )
            .await
    });

    let desk_choice = next_ws_json(&mut desk_ws, |v| {
        v["type"] == "choice" && v["event"] == "created"
    })
    .await;
    let phone_choice = next_ws_json(&mut phone_ws, |v| {
        v["type"] == "choice" && v["event"] == "created"
    })
    .await;

    assert_eq!(desk_choice["routing"]["mode"], "focused");
    assert_eq!(desk_choice["routing"]["should_popup"], true);
    assert_eq!(desk_choice["routing"]["should_notify"], false);

    assert_eq!(phone_choice["routing"]["mode"], "focused");
    assert_eq!(phone_choice["routing"]["should_popup"], false);
    assert_eq!(phone_choice["routing"]["should_notify"], false);

    let choice_id = desk_choice["id"].as_str().unwrap();
    bus.answer_choice(choice_id, vec!["opt_a".into()], None)
        .unwrap();
    let _ = choice_handle.await.unwrap();
    assert_eq!(bus.unread_notice_count(), 0);

    // Phase 2: Desktop loses focus -> Approval routes popup & notify to BOTH desktop and phone.
    desk_ws
        .send(Message::Text(
            json!({
                "type": "presence",
                "focused": false,
                "visible": false,
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    desk_ws
        .send(Message::Text(json!({ "type": "ping" }).to_string().into()))
        .await
        .unwrap();
    next_ws_json(&mut desk_ws, |v| v["type"] == "pong").await;

    let rt_turn = runtime.clone();
    let lead_id_for_turn = lead.id.clone();
    let turn_handle = tokio::spawn(async move {
        rt_turn
            .run_turn(
                TurnRequest {
                    agent_id: lead_id_for_turn,
                    session_id: MAIN_SESSION_ID.into(),
                    message: "Write outside".into(),
                    images: vec![],
                    model_override: None,
                },
                None,
            )
            .await
    });

    let desk_appr = next_ws_json(&mut desk_ws, |v| {
        v["type"] == "approval" && v["event"]["type"] == "approval_required"
    })
    .await;
    let phone_appr = next_ws_json(&mut phone_ws, |v| {
        v["type"] == "approval" && v["event"]["type"] == "approval_required"
    })
    .await;

    assert_eq!(desk_appr["routing"]["mode"], "unfocused_fallback");
    assert_eq!(desk_appr["routing"]["should_popup"], true);
    assert_eq!(desk_appr["routing"]["should_notify"], true);

    assert_eq!(phone_appr["routing"]["mode"], "unfocused_fallback");
    assert_eq!(phone_appr["routing"]["should_popup"], true);
    assert_eq!(phone_appr["routing"]["should_notify"], true);

    // Observer records L3 approval notice, and resolving clears it automatically.
    let mut saw_unread_approval_notice = false;
    for _ in 0..30 {
        let notices = bus.list_notices(10).unwrap();
        if notices
            .items
            .iter()
            .any(|n| !n.read && n.category == "approval")
        {
            saw_unread_approval_notice = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        saw_unread_approval_notice,
        "expected L3 approval service notice"
    );

    let approval_id = desk_appr["event"]["approval_id"].as_str().unwrap();
    assert!(runtime
        .resolve_approval_checked(
            approval_id,
            astmora_server::runtime::ApprovalDecision::AllowOnce
        )
        .unwrap());

    next_ws_json(&mut desk_ws, |v| {
        v["type"] == "approval" && v["event"]["type"] == "approval_resolved"
    })
    .await;
    next_ws_json(&mut phone_ws, |v| {
        v["type"] == "approval" && v["event"]["type"] == "approval_resolved"
    })
    .await;

    let mut cleared = false;
    for _ in 0..30 {
        if bus.unread_notice_count() == 0 {
            cleared = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        cleared,
        "expected L3 approval notice to auto-clear on resolution"
    );

    let _ = tokio::time::timeout(Duration::from_secs(5), turn_handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}
