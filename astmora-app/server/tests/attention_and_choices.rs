use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use async_trait::async_trait;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::sync::watch;
use tower::util::ServiceExt;

use astmora_server::{
    bus::{AttentionBus, AttentionLevel, BusSignal, ChoiceStatus, NewNotice, ServiceNoticeLevel},
    capability::CapabilityRegistry,
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore,
        HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    http::{router, AppState},
    llm::{
        AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink, LlmClient,
        LlmError, LlmHub, LlmStore, MessageRole, ToolCall,
    },
    memory::MemoryStore,
    runtime::{CompactPolicy, Runtime, TurnRequest},
};

struct ChoiceScriptLlm {
    step: AtomicUsize,
    observed_tool_output: Arc<Mutex<Option<Value>>>,
    final_reply: String,
}

impl ChoiceScriptLlm {
    fn new(final_reply: &str) -> (Self, Arc<Mutex<Option<Value>>>) {
        let observed = Arc::new(Mutex::new(None));
        (
            Self {
                step: AtomicUsize::new(0),
                observed_tool_output: observed.clone(),
                final_reply: final_reply.to_owned(),
            },
            observed,
        )
    }
}

#[async_trait]
impl LlmClient for ChoiceScriptLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        _events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let round = self.step.fetch_add(1, Ordering::SeqCst);
        if round == 0 {
            assert!(
                req.tools.iter().any(|t| t.name == "ask_choice"),
                "ask_choice must be injected via ToolProvider"
            );
            assert!(
                req.tools.iter().any(|t| t.name == "notify_user"),
                "notify_user must be injected via ToolProvider"
            );
            return Ok(CompletionResponse {
                id: "choice-round-1".into(),
                model: req.model,
                provider_id: "mock".into(),
                tool_calls: vec![ToolCall {
                    id: "call_choice_1".into(),
                    name: "ask_choice".into(),
                    arguments: json!({
                        "title": "选择数据库存储引擎",
                        "prompt": "请选择生产环境默认持久化方案",
                        "mode": "single",
                        "options": [
                            { "id": "sqlite", "label": "SQLite WAL", "desc": "单机零运维", "recommended": true },
                            { "id": "postgres", "label": "PostgreSQL", "desc": "高并发集群" }
                        ],
                        "allow_custom": true,
                        "delivery": "auto",
                        "timeout_sec": 30
                    }),
                }],
                ..Default::default()
            });
        }

        if let Some(tool_msg) = req
            .messages
            .iter()
            .rev()
            .find(|m| m.role == MessageRole::Tool)
        {
            if let Ok(parsed) = serde_json::from_str::<Value>(&tool_msg.content) {
                *self.observed_tool_output.lock().unwrap() = Some(parsed);
            }
        }

        Ok(CompletionResponse {
            id: "choice-round-2".into(),
            model: req.model,
            provider_id: "mock".into(),
            content: self.final_reply.clone(),
            ..Default::default()
        })
    }
}

struct FailingLlm;

#[async_trait]
impl LlmClient for FailingLlm {
    async fn complete(
        &self,
        _req: CompletionRequest,
        _events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        Err(LlmError::UpstreamHttp(
            503,
            "upstream 503 overloaded".into(),
        ))
    }
}

struct NotifyLlm {
    step: AtomicUsize,
}

#[async_trait]
impl LlmClient for NotifyLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        _events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let round = self.step.fetch_add(1, Ordering::SeqCst);
        if round == 0 {
            return Ok(CompletionResponse {
                id: "notify-1".into(),
                model: req.model,
                provider_id: "mock".into(),
                tool_calls: vec![ToolCall {
                    id: "call_notify_1".into(),
                    name: "notify_user".into(),
                    arguments: json!({
                        "title": "夜间巡检已完成",
                        "detail": "3 个仓库编译零警告",
                        "attention_level": "L2",
                        "category": "patrol"
                    }),
                }],
                ..Default::default()
            });
        }
        Ok(CompletionResponse {
            id: "notify-2".into(),
            model: req.model,
            provider_id: "mock".into(),
            content: "已通过 L2 通知同步给用户。".into(),
            ..Default::default()
        })
    }
}

fn build_test_harness(
    client: Arc<dyn LlmClient>,
) -> (tempfile::TempDir, Runtime, AttentionBus, axum::Router) {
    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared_db).unwrap();
    let caps = CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));

    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
        AcpRuntime::default(),
    );
    let runtime = Runtime::with_custom_client(
        client,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        dir.path(),
    );
    runtime.register_tool_provider(bus.tool_provider());

    let app = router(AppState {
        llm,
        runtime: runtime.clone(),
        workspace_root: dir.path().to_path_buf(),
        bus: bus.clone(),
        devices: DeviceHub::in_memory().unwrap(),
        shared_db: std::sync::Arc::new(std::sync::Mutex::new(rusqlite::Connection::open_in_memory().unwrap())),
        config: astmora_server::config::ConfigStore::in_memory().unwrap(),
    });
    (dir, runtime, bus, app)
}

async fn read_json(resp: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn ask_choice_tool_provider_end_to_end_answer_and_notice_lifecycle() {
    let (mock_llm, observed) = ChoiceScriptLlm::new("已按用户选择 SQLite WAL 执行");
    let (_dir, runtime, bus, app) = build_test_harness(Arc::new(mock_llm));
    let mut signals = bus.subscribe();

    let turn_runtime = runtime.clone();
    let turn_handle = tokio::spawn(async move {
        turn_runtime
            .run_turn(
                TurnRequest {
                    agent_id: HUB_AGENT_ID.into(),
                    session_id: MAIN_SESSION_ID.into(),
                    message: "请帮我决定生产数据库方案".into(),
                    images: Vec::new(),
                    model_override: None,
                },
                None,
            )
            .await
    });

    // Wait for the pending ChoiceCard to appear on GET /api/choices?pending=true.
    let choice_id = {
        let mut found = None;
        for _ in 0..100 {
            let resp = app
                .clone()
                .oneshot(
                    Request::get("/api/choices?agent=intelligence-hub&session=main&pending=true")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let body = read_json(resp).await;
            if body["pending_count"].as_u64() == Some(1) {
                let item = &body["items"][0];
                assert_eq!(item["title"], "选择数据库存储引擎");
                assert_eq!(item["mode"], "single");
                assert_eq!(item["status"], "pending");
                found = Some(item["id"].as_str().unwrap().to_owned());
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        found.expect("pending ask_choice card should appear via HTTP API")
    };

    // An L3 service notice should have been created automatically for the pending choice.
    let notices_resp = app
        .clone()
        .oneshot(
            Request::get("/api/service-notices?limit=20")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(notices_resp.status(), StatusCode::OK);
    let notices_json = read_json(notices_resp).await;
    assert_eq!(notices_json["unread_count"], 1);
    assert_eq!(notices_json["items"][0]["attention_level"], "L3");
    assert_eq!(notices_json["items"][0]["category"], "choice");

    // Validation guardrails: unknown option & multi-select on single mode must return 400.
    let bad_opt = app
        .clone()
        .oneshot(
            Request::post(format!("/api/choices/{choice_id}/answer"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "selected_ids": ["nonexistent"] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_opt.status(), StatusCode::BAD_REQUEST);

    let multi_on_single = app
        .clone()
        .oneshot(
            Request::post(format!("/api/choices/{choice_id}/answer"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "selected_ids": ["sqlite", "postgres"] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(multi_on_single.status(), StatusCode::BAD_REQUEST);

    // Valid answer resolves the choice card, auto-reads the linked L3 notice, and unblocks the agent.
    let answer_resp = app
        .clone()
        .oneshot(
            Request::post(format!("/api/choices/{choice_id}/answer"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "selected_ids": ["sqlite"],
                        "custom_text": "开启 WAL 自动 checkpoint"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(answer_resp.status(), StatusCode::OK);
    let answered = read_json(answer_resp).await;
    assert_eq!(answered["status"], "answered");
    assert_eq!(answered["selected_ids"], json!(["sqlite"]));
    assert_eq!(answered["selected_labels"], json!(["SQLite WAL"]));
    assert_eq!(answered["custom_text"], "开启 WAL 自动 checkpoint");

    // Answering a second time returns 409 CONFLICT.
    let dup_answer = app
        .clone()
        .oneshot(
            Request::post(format!("/api/choices/{choice_id}/answer"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "selected_ids": ["sqlite"] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dup_answer.status(), StatusCode::CONFLICT);

    // Linked L3 service notice is automatically marked read once the choice is answered.
    let notices_after = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/service-notices")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(notices_after["unread_count"], 0);
    assert_eq!(notices_after["items"][0]["read"], true);

    // Agent turn finishes cleanly with the user's choice injected into the tool result.
    let outcome = tokio::time::timeout(Duration::from_secs(5), turn_handle)
        .await
        .expect("agent turn should unblock after answer")
        .unwrap()
        .unwrap();
    assert_eq!(outcome.content, "已按用户选择 SQLite WAL 执行");

    let tool_out = observed
        .lock()
        .unwrap()
        .clone()
        .expect("LLM should receive ask_choice tool output");
    assert_eq!(tool_out["ok"], true);
    assert_eq!(tool_out["status"], "answered");
    assert_eq!(tool_out["selected_ids"], json!(["sqlite"]));
    assert_eq!(tool_out["selected_labels"], json!(["SQLite WAL"]));
    assert_eq!(tool_out["custom_text"], "开启 WAL 自动 checkpoint");

    // Verify WS BusSignals were emitted for both pending & answered states.
    let mut saw_pending = false;
    let mut saw_answered = false;
    let mut saw_notices = false;
    while let Ok(sig) = signals.try_recv() {
        match sig {
            BusSignal::Choice {
                event, id, status, ..
            } if id == choice_id => {
                if status == ChoiceStatus::Pending {
                    assert_eq!(event, "created");
                    saw_pending = true;
                } else if status == ChoiceStatus::Answered {
                    assert_eq!(event, "updated");
                    saw_answered = true;
                }
            }
            BusSignal::ServiceNotices { .. } => saw_notices = true,
            _ => {}
        }
    }
    assert!(saw_pending, "must emit pending choice signal");
    assert!(saw_answered, "must emit answered choice signal");
    assert!(saw_notices, "must emit service_notices signal");
}

#[tokio::test]
async fn ask_choice_cancel_unblocks_agent_cleanly() {
    let (mock_llm, observed) = ChoiceScriptLlm::new("用户取消了选择，我先暂停变更。");
    let (_dir, runtime, _bus, app) = build_test_harness(Arc::new(mock_llm));

    let turn_runtime = runtime.clone();
    let turn_handle = tokio::spawn(async move {
        turn_runtime
            .run_turn(
                TurnRequest {
                    agent_id: HUB_AGENT_ID.into(),
                    session_id: MAIN_SESSION_ID.into(),
                    message: "请让我选一下".into(),
                    images: Vec::new(),
                    model_override: None,
                },
                None,
            )
            .await
    });

    let choice_id = {
        let mut found = None;
        for _ in 0..100 {
            let body = read_json(
                app.clone()
                    .oneshot(
                        Request::get("/api/choices?pending=true")
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap(),
            )
            .await;
            if body["pending_count"].as_u64() == Some(1) {
                found = Some(body["items"][0]["id"].as_str().unwrap().to_owned());
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        found.expect("pending choice should appear")
    };

    let cancel_resp = app
        .clone()
        .oneshot(
            Request::post(format!("/api/choices/{choice_id}/cancel"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cancel_resp.status(), StatusCode::OK);
    let cancelled = read_json(cancel_resp).await;
    assert_eq!(cancelled["status"], "cancelled");

    let outcome = tokio::time::timeout(Duration::from_secs(5), turn_handle)
        .await
        .expect("agent turn should unblock after cancel")
        .unwrap()
        .unwrap();
    assert_eq!(outcome.content, "用户取消了选择，我先暂停变更。");

    let tool_out = observed.lock().unwrap().clone().unwrap();
    assert_eq!(tool_out["ok"], false);
    assert_eq!(tool_out["status"], "cancelled");
}

#[tokio::test]
async fn service_notices_l0_l3_dedup_crud_notify_tool_and_runtime_observer() {
    let (_dir, runtime, bus, app) = build_test_harness(Arc::new(NotifyLlm {
        step: AtomicUsize::new(0),
    }));

    // 1. L0 silent audit notice starts read=true and does not bump unread_count.
    let l0 = bus
        .publish_notice(NewNotice {
            level: ServiceNoticeLevel::Info,
            attention_level: AttentionLevel::L0,
            category: "audit".into(),
            title: "静默审计记录".into(),
            detail: "background heartbeat ok".into(),
            agent_id: HUB_AGENT_ID.into(),
            agent_name: "智能中枢".into(),
            session_id: MAIN_SESSION_ID.into(),
            deduplicate: true,
        })
        .unwrap();
    assert!(l0.read);
    assert_eq!(bus.unread_notice_count(), 0);

    // 2. Deduplicating unread L2 notices increments count without adding a second row.
    for detail in ["first timeout", "second timeout"] {
        bus.publish_notice(NewNotice {
            level: ServiceNoticeLevel::Warning,
            attention_level: AttentionLevel::L2,
            category: "mcp".into(),
            title: "MCP 工具连接超时".into(),
            detail: detail.into(),
            agent_id: HUB_AGENT_ID.into(),
            agent_name: "智能中枢".into(),
            session_id: MAIN_SESSION_ID.into(),
            deduplicate: true,
        })
        .unwrap();
    }

    // 3. Agent calling `notify_user` via ToolProvider publishes an L2 notice seamlessly.
    let outcome = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "发一条巡检通知".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(outcome.content, "已通过 L2 通知同步给用户。");

    let list_json = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/service-notices?limit=50")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(list_json["total"], 3);
    assert_eq!(list_json["unread_count"], 2);
    let items = list_json["items"].as_array().unwrap();
    let mcp_notice = items
        .iter()
        .find(|n| n["category"] == "mcp")
        .expect("mcp notice should exist");
    assert_eq!(mcp_notice["count"], 2);
    assert_eq!(mcp_notice["detail"], "second timeout");
    let patrol_notice = items
        .iter()
        .find(|n| n["category"] == "patrol")
        .expect("patrol notice from notify_user tool should exist");
    let patrol_id = patrol_notice["id"].as_str().unwrap().to_owned();
    assert_eq!(patrol_notice["attention_level"], "L2");

    // 4. Mark single notice read, then mark remaining read.
    let read_one = read_json(
        app.clone()
            .oneshot(
                Request::post("/api/service-notices/read")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "ids": [patrol_id], "all": false }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(read_one["updated"], 1);
    assert_eq!(read_one["unread_count"], 1);

    // 5. Clear only_read removes L0 + patrol, keeping the 1 unread MCP notice.
    let clear_read = read_json(
        app.clone()
            .oneshot(
                Request::post("/api/service-notices/clear")
                    .header("content-type", "application/json")
                    .body(Body::from(json!({ "only_read": true }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(clear_read["removed"], 2);
    assert_eq!(clear_read["unread_count"], 1);

    // 6. Delete remaining notice by ID -> 200 OK, second delete -> 404 NOT_FOUND.
    let mcp_id = mcp_notice["id"].as_str().unwrap();
    let del_ok = app
        .clone()
        .oneshot(
            Request::delete(format!("/api/service-notices/{mcp_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_ok.status(), StatusCode::OK);

    let del_missing = app
        .clone()
        .oneshot(
            Request::delete(format!("/api/service-notices/{mcp_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_missing.status(), StatusCode::NOT_FOUND);

    // 7. Runtime event observer automatically records RuntimeEvent::Error as an L3 error notice.
    let (_err_dir, err_runtime, err_bus, _err_app) = build_test_harness(Arc::new(FailingLlm));
    let observer = err_bus.spawn_runtime_observer(&err_runtime);
    tokio::task::yield_now().await;

    let res = err_runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "trigger failure".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await;
    assert!(res.is_err());

    let mut observed_err = false;
    for _ in 0..50 {
        let list = err_bus.list_notices(10).unwrap();
        if let Some(item) = list.items.first() {
            if item.category == "runtime" && item.attention_level == AttentionLevel::L3 {
                assert_eq!(item.level, ServiceNoticeLevel::Error);
                assert!(item.detail.contains("503 overloaded"));
                observed_err = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    observer.abort();
    assert!(
        observed_err,
        "runtime observer should automatically mirror RuntimeEvent::Error to L3 notice"
    );
}
