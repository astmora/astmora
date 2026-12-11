use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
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
    bus::{AttentionBus, ChoiceDelivery, ChoiceMode, ChoiceOption, ChoiceStatus, NewChoiceCard},
    capability::CapabilityRegistry,
    config::ConfigStore,
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentConfig, AgentStore, ArchiveStore, DataPaths, HubTaskStore,
        SessionEngine, SessionStore, TriggerMode, AUDIT_OFFICER_ID, BRAIN_OPS_SESSION_ID,
        BUILD_OFFICER_ID, GATE_OFFICER_ID, HUB_AGENT_ID, HUB_MIND_SESSION_IDS, MAIN_SESSION_ID,
    },
    http::{router, AppState},
    llm::{
        AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink, LlmClient,
        LlmError, LlmHub, LlmStore, MessageRole, ToolCall,
    },
    local_groups::{LocalGroupStore, BUILTIN_TRIAD_GROUP_ID},
    memory::MemoryStore,
    runtime::{CompactPolicy, RiskLevel, Runtime, TurnRequest},
};

fn extract_backtick_id(prompt: &str, label: &str) -> Option<String> {
    let idx = prompt.find(label)?;
    let tail = &prompt[idx + label.len()..];
    let first = tail.find('`')?;
    let rest = &tail[first + 1..];
    let second = rest.find('`')?;
    Some(rest[..second].to_owned())
}

#[derive(Clone, Copy)]
enum HubGatekeeperBehavior {
    AutoDecideJson,
    EscalateChoice,
    NoOpFailOpen,
    RejectAllowProjectRedLine,
}

struct GatekeeperScriptLlm {
    behavior: HubGatekeeperBehavior,
    observed_specialist_output: Arc<Mutex<Option<Value>>>,
    observed_hub_tool_output: Arc<Mutex<Option<Value>>>,
    specialist_steps: AtomicUsize,
}

impl GatekeeperScriptLlm {
    fn new(
        behavior: HubGatekeeperBehavior,
    ) -> (Self, Arc<Mutex<Option<Value>>>, Arc<Mutex<Option<Value>>>) {
        let spec_obs = Arc::new(Mutex::new(None));
        let hub_obs = Arc::new(Mutex::new(None));
        (
            Self {
                behavior,
                observed_specialist_output: spec_obs.clone(),
                observed_hub_tool_output: hub_obs.clone(),
                specialist_steps: AtomicUsize::new(0),
            },
            spec_obs,
            hub_obs,
        )
    }
}

#[async_trait]
impl LlmClient for GatekeeperScriptLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        _events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let is_hub_gatekeeper = req.tools.iter().any(|t| t.name == "hub_decide_choice");
        let last_user_text = req
            .messages
            .iter()
            .rev()
            .find(|m| m.role == MessageRole::User)
            .map(|m| m.content.clone())
            .unwrap_or_default();
        let last_tool_output = req
            .messages
            .iter()
            .rev()
            .find(|m| m.role == MessageRole::Tool)
            .map(|m| m.content.clone());

        if is_hub_gatekeeper {
            if let Some(raw_tool) = last_tool_output {
                if let Ok(parsed) = serde_json::from_str::<Value>(&raw_tool) {
                    *self.observed_hub_tool_output.lock().unwrap() = Some(parsed);
                }
                return Ok(CompletionResponse {
                    id: "hub-gk-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "中枢守护处理完成".into(),
                    ..Default::default()
                });
            }

            let choice_id = extract_backtick_id(&last_user_text, "choice_id:").unwrap_or_default();
            return match self.behavior {
                HubGatekeeperBehavior::AutoDecideJson => Ok(CompletionResponse {
                    id: "hub-gk-auto".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "call_hub_decide".into(),
                        name: "hub_decide_choice".into(),
                        arguments: json!({
                            "choice_id": choice_id,
                            "selected_ids": ["json"],
                            "rationale": "默认采用结构化 JSON 格式以便下游工具消费"
                        }),
                    }],
                    ..Default::default()
                }),
                HubGatekeeperBehavior::EscalateChoice => Ok(CompletionResponse {
                    id: "hub-gk-escalate".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "call_hub_escalate".into(),
                        name: "hub_escalate_to_user".into(),
                        arguments: json!({
                            "target_type": "choice",
                            "target_id": choice_id,
                            "summary": "涉及生产预算方案取舍，需人工确认",
                            "recommendation": "推荐 SQLite WAL 单机起步"
                        }),
                    }],
                    ..Default::default()
                }),
                HubGatekeeperBehavior::NoOpFailOpen => Ok(CompletionResponse {
                    id: "hub-gk-noop".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "不调用代决工具直接结束，测试 fail-open 转交。".into(),
                    ..Default::default()
                }),
                HubGatekeeperBehavior::RejectAllowProjectRedLine => Ok(CompletionResponse {
                    id: "hub-gk-redline".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "call_hub_redline".into(),
                        name: "hub_decide_approval".into(),
                        arguments: json!({
                            "approval_id": "apr_nonexistent",
                            "decision": "allow_project",
                            "rationale": "attempt permanent rule"
                        }),
                    }],
                    ..Default::default()
                }),
            };
        }

        // Specialist turn calling ask_choice
        let round = self.specialist_steps.fetch_add(1, Ordering::SeqCst);
        if round == 0 {
            return Ok(CompletionResponse {
                id: "spec-1".into(),
                model: req.model,
                provider_id: "mock".into(),
                tool_calls: vec![ToolCall {
                    id: "call_ask_1".into(),
                    name: "ask_choice".into(),
                    arguments: json!({
                        "title": "选择导出格式",
                        "prompt": "请选择报表默认输出格式",
                        "mode": "single",
                        "options": [
                            { "id": "csv", "label": "CSV" },
                            { "id": "json", "label": "JSON", "recommended": true }
                        ],
                        "allow_custom": false,
                        "timeout_sec": 30
                    }),
                }],
                ..Default::default()
            });
        }
        if let Some(raw_tool) = last_tool_output {
            if let Ok(parsed) = serde_json::from_str::<Value>(&raw_tool) {
                *self.observed_specialist_output.lock().unwrap() = Some(parsed);
            }
        }
        Ok(CompletionResponse {
            id: "spec-2".into(),
            model: req.model,
            provider_id: "mock".into(),
            content: "已收到决策并继续执行".into(),
            ..Default::default()
        })
    }
}

fn setup_app(
    client: Arc<dyn LlmClient>,
) -> (tempfile::TempDir, Runtime, AttentionBus, axum::Router) {
    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut specialist = AgentConfig::default_hub();
    specialist.id = "specialist-alpha".into();
    specialist.name = "数据专员".into();
    specialist.is_hub = false;
    specialist.engine = SessionEngine::Api;
    specialist.model = Some("mock-model".into());
    agents.create(specialist).unwrap();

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
        config: ConfigStore::in_memory().unwrap(),
    });
    (dir, runtime, bus, app)
}

async fn read_json(resp: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn enable_balanced_gatekeeper(app: &axum::Router) -> Value {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/hub/gatekeeper")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "enabled": true,
                        "intercept_choices": true,
                        "choice_timeout_secs": 30,
                        "intercept_approvals": true,
                        "max_auto_approve_risk": "medium",
                        "intercept_incidents": true,
                        "notify_on_auto_decision": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    read_json(resp).await
}

#[tokio::test]
async fn gatekeeper_http_endpoints_clamp_limits_and_list_decisions() {
    let (mock_llm, _, _) = GatekeeperScriptLlm::new(HubGatekeeperBehavior::AutoDecideJson);
    let (_dir, _rt, _bus, app) = setup_app(Arc::new(mock_llm));

    let initial = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/hub/gatekeeper")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(initial["policy"]["enabled"], false);

    let updated = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/hub/gatekeeper")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "enabled": true,
                            "intercept_choices": true,
                            "choice_timeout_secs": 3,
                            "max_auto_approve_risk": "critical"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(updated["policy"]["enabled"], true);
    assert_eq!(updated["policy"]["choice_timeout_secs"], 15);
    assert_eq!(updated["policy"]["max_auto_approve_risk"], "high");

    let decisions = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/hub/decisions?limit=20")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert!(decisions["items"].is_array());
}

#[tokio::test]
async fn hub_gatekeeper_intercepts_choice_and_auto_decides_cleanly() {
    let (mock_llm, spec_obs, _hub_obs) =
        GatekeeperScriptLlm::new(HubGatekeeperBehavior::AutoDecideJson);
    let (_dir, runtime, _bus, app) = setup_app(Arc::new(mock_llm));
    enable_balanced_gatekeeper(&app).await;

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: "specialist-alpha".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "请生成导出报表".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "已收到决策并继续执行");

    let obs = spec_obs
        .lock()
        .unwrap()
        .clone()
        .expect("tool output observed");
    assert_eq!(obs["status"], "answered");
    assert_eq!(obs["selected_ids"], json!(["json"]));
    assert_eq!(obs["resolved_by"], HUB_AGENT_ID);

    let decisions = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/hub/decisions?kind=choice")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let items = decisions["items"].as_array().unwrap();
    assert!(!items.is_empty());
    assert_eq!(items[0]["kind"], "choice");
    assert_eq!(items[0]["status"], "auto_resolved");
    assert_eq!(items[0]["source_agent_id"], "specialist-alpha");
}

#[tokio::test]
async fn hub_gatekeeper_escalates_choice_with_summary_and_fail_open_on_noop() {
    for behavior in [
        HubGatekeeperBehavior::EscalateChoice,
        HubGatekeeperBehavior::NoOpFailOpen,
    ] {
        let (mock_llm, spec_obs, _) = GatekeeperScriptLlm::new(behavior);
        let (_dir, runtime, _bus, app) = setup_app(Arc::new(mock_llm));
        enable_balanced_gatekeeper(&app).await;

        let rt_spawn = runtime.clone();
        let turn_handle = tokio::spawn(async move {
            rt_spawn
                .run_turn(
                    TurnRequest {
                        agent_id: "specialist-alpha".into(),
                        session_id: MAIN_SESSION_ID.into(),
                        message: "请决定预算".into(),
                        images: Vec::new(),
                        model_override: None,
                    },
                    None,
                )
                .await
        });

        let escalated_card = {
            let mut found = None;
            for _ in 0..100 {
                let res = read_json(
                    app.clone()
                        .oneshot(
                            Request::builder()
                                .uri("/api/choices?pending=true")
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap(),
                )
                .await;
                if let Some(card) = res["items"].as_array().and_then(|arr| arr.first()) {
                    if card["gatekeeper_state"] == "escalated_to_user" {
                        found = Some(card.clone());
                        break;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            }
            found.expect("choice must escalate to user")
        };

        assert_eq!(escalated_card["gatekeeper_state"], "escalated_to_user");
        if matches!(behavior, HubGatekeeperBehavior::EscalateChoice) {
            assert_eq!(
                escalated_card["hub_summary"],
                "涉及生产预算方案取舍，需人工确认"
            );
            assert_eq!(
                escalated_card["hub_recommendation"],
                "推荐 SQLite WAL 单机起步"
            );
        }

        let cid = escalated_card["id"].as_str().unwrap();
        let ans = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/choices/{cid}/answer"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({ "selected_ids": ["csv"] }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ans.status(), StatusCode::OK);

        let out = turn_handle.await.unwrap().unwrap();
        assert_eq!(out.content, "已收到决策并继续执行");
        let obs = spec_obs.lock().unwrap().clone().unwrap();
        assert_eq!(obs["selected_ids"], json!(["csv"]));
    }
}

#[tokio::test]
async fn hub_gatekeeper_rejects_allow_project_tool_call() {
    let (mock_llm, _, hub_obs) =
        GatekeeperScriptLlm::new(HubGatekeeperBehavior::RejectAllowProjectRedLine);
    let (_dir, runtime, _bus, app) = setup_app(Arc::new(mock_llm));
    enable_balanced_gatekeeper(&app).await;

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "测试红线拦截".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "中枢守护处理完成");
    let obs = hub_obs.lock().unwrap().clone().unwrap();
    assert_eq!(obs["ok"], false);
}

#[tokio::test]
async fn hub_gatekeeper_respects_security_red_lines_and_mesh_bypass() {
    let (mock_llm, _, _) = GatekeeperScriptLlm::new(HubGatekeeperBehavior::AutoDecideJson);
    let (_dir, runtime, bus, app) = setup_app(Arc::new(mock_llm));
    enable_balanced_gatekeeper(&app).await;

    assert!(bus.should_intercept_approval("specialist-alpha", RiskLevel::Low, None, None));
    assert!(bus.should_intercept_approval("specialist-alpha", RiskLevel::Medium, None, None));
    assert!(!bus.should_intercept_approval("specialist-alpha", RiskLevel::High, None, None));
    assert!(!bus.should_intercept_approval("specialist-alpha", RiskLevel::Critical, None, None));
    assert!(!bus.should_intercept_approval(HUB_AGENT_ID, RiskLevel::Low, None, None));
    assert!(!bus.should_intercept_approval(
        "specialist-alpha",
        RiskLevel::Low,
        None,
        Some("mesh_e2ee"),
    ));
    assert!(!bus.should_intercept_approval(
        "specialist-alpha",
        RiskLevel::Low,
        Some("credential"),
        None,
    ));

    // Also test direct ask_choice with skip_hub_gatekeeper = true (e.g. mesh_e2ee group approval)
    let bus_clone = bus.clone();
    let app_clone = app.clone();
    let choice_handle = tokio::spawn(async move {
        bus_clone
            .ask_choice(
                NewChoiceCard {
                    agent_id: "specialist-alpha".into(),
                    agent_name: Some("专员".into()),
                    session_id: MAIN_SESSION_ID.into(),
                    title: "群主入群审批".into(),
                    prompt: None,
                    mode: ChoiceMode::Single,
                    options: vec![ChoiceOption {
                        id: "approve".into(),
                        label: "同意".into(),
                        desc: None,
                        recommended: Some(true),
                    }],
                    allow_custom: false,
                    delivery: ChoiceDelivery::Auto,
                    skip_hub_gatekeeper: true,
                },
                std::time::Duration::from_secs(10),
            )
            .await
    });

    let direct_id = {
        let mut found = None;
        for _ in 0..50 {
            let res = read_json(
                app_clone
                    .clone()
                    .oneshot(
                        Request::builder()
                            .uri("/api/choices?pending=true")
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap(),
            )
            .await;
            if let Some(card) = res["items"].as_array().and_then(|arr| arr.first()) {
                assert_eq!(card["gatekeeper_state"], "direct_to_user");
                found = card["id"].as_str().map(ToOwned::to_owned);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        found.expect("direct_to_user choice expected")
    };
    let _ = bus.answer_choice(&direct_id, vec!["approve".into()], None);
    let (card, timed_out) = choice_handle.await.unwrap();
    assert!(!timed_out);
    assert_eq!(card.status, ChoiceStatus::Answered);
    assert_eq!(card.id, direct_id);

    // Legacy standalone governance officer agents are retired and must not be seeded.
    let officers = runtime
        .agents()
        .ensure_governance_agents_bootstrapped()
        .unwrap();
    assert!(officers.is_empty());
    assert!(runtime.agents().get(AUDIT_OFFICER_ID).is_err());
    assert!(runtime.agents().get(GATE_OFFICER_ID).is_err());
    assert!(runtime.agents().get(BUILD_OFFICER_ID).is_err());
    assert!(runtime.agents().delete(HUB_AGENT_ID).is_err());

    let local_groups = LocalGroupStore::in_memory().unwrap();
    assert!(
        local_groups
            .list_groups()
            .unwrap()
            .iter()
            .all(|g| g.id != BUILTIN_TRIAD_GROUP_ID),
        "legacy builtin state_machine group should not be seeded"
    );
}

struct HubAutonomyScriptLlm {
    observed_tools: Arc<Mutex<Vec<Value>>>,
}

#[async_trait]
impl LlmClient for HubAutonomyScriptLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        _events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let last_user_idx = req
            .messages
            .iter()
            .rposition(|m| m.role == MessageRole::User);
        let last_user = last_user_idx
            .map(|idx| req.messages[idx].content.clone())
            .unwrap_or_default();

        // Only run the scripted brain-ops flow for the pulse directive; any main digest turn
        // simply returns concise prose without mutating `observed_tools`.
        if !last_user.contains("运维巡检与自愈脉冲") {
            return Ok(CompletionResponse {
                id: "hub-main-digest-ok".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "主脑已收到汇报。".into(),
                ..Default::default()
            });
        }

        let start = last_user_idx.map(|i| i + 1).unwrap_or(0);
        let mut tool_msgs = Vec::new();
        for msg in &req.messages[start..] {
            if msg.role == MessageRole::Tool {
                if let Ok(parsed) = serde_json::from_str::<Value>(&msg.content) {
                    tool_msgs.push(parsed);
                }
            }
        }

        if tool_msgs.is_empty() {
            return Ok(CompletionResponse {
                id: "hub-auto-step-0".into(),
                model: req.model,
                provider_id: "mock".into(),
                tool_calls: vec![
                    ToolCall {
                        id: "call_mind_write".into(),
                        name: "hub_strategic_mind".into(),
                        arguments: json!({
                            "action": "write",
                            "file": "EXECUTION_PLAN.md",
                            "content": "# Short-Term Execution Plan\n- fixed circuit for specialist-alpha\n"
                        }),
                    },
                    ToolCall {
                        id: "call_reset_circuit".into(),
                        name: "hub_trigger_evolution".into(),
                        arguments: json!({
                            "action": "reset_circuit",
                            "target_agent_id": "specialist-alpha",
                            "reason": "llm healthy"
                        }),
                    },
                ],
                ..Default::default()
            });
        }

        let already_reported = tool_msgs.iter().any(|v| v.get("directive").is_some());
        if !already_reported {
            self.observed_tools.lock().unwrap().extend(tool_msgs);
            let directive_id =
                extract_backtick_id(&last_user, "[主脑调度指令 · ").unwrap_or_default();
            return Ok(CompletionResponse {
                id: "hub-auto-step-1".into(),
                model: req.model,
                provider_id: "mock".into(),
                tool_calls: vec![ToolCall {
                    id: "call_directive_report".into(),
                    name: "directive_report".into(),
                    arguments: json!({
                        "directive_id": directive_id,
                        "status": "done",
                        "summary": "自愈闭环完成：已更新作战板并复位熔断。",
                        "artifacts": ["EXECUTION_PLAN.md"],
                        "urgent": false
                    }),
                }],
                ..Default::default()
            });
        }

        Ok(CompletionResponse {
            id: "hub-auto-step-2".into(),
            model: req.model,
            provider_id: "mock".into(),
            content: "自愈闭环完成：已更新作战板并复位熔断。".into(),
            ..Default::default()
        })
    }
}

#[tokio::test]
async fn hub_autonomy_http_policy_and_pulse_executes_mind_evolution_and_records_decision() {
    let observed = Arc::new(Mutex::new(Vec::new()));
    let mock_llm = Arc::new(HubAutonomyScriptLlm {
        observed_tools: observed.clone(),
    });
    let (dir, _runtime, _bus, app) = setup_app(mock_llm);

    // 1. Default in test env must be disabled so background loops never spawn stray turns.
    let initial = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/hub/autonomy")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(initial["policy"]["enabled"], false);
    assert_eq!(initial["brains"].as_array().unwrap().len(), 1);
    assert!(initial["active_directives"].as_array().unwrap().is_empty());

    // 2. PUT /api/hub/autonomy enables autonomy and clamps out-of-range fields.
    let updated = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/hub/autonomy")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "enabled": true,
                            "sensor_interval_secs": 3,
                            "max_daily_cycles": 500
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(updated["policy"]["enabled"], true);
    assert_eq!(updated["policy"]["sensor_interval_secs"], 15);
    assert_eq!(updated["policy"]["max_daily_cycles"], 120);

    // 3. POST /api/hub/autonomy/pulse enqueues a brain-ops directive via the 5-brain Directive Bus.
    let pulse_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/hub/autonomy/pulse")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "mode": "self_heal"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pulse_resp.status(), StatusCode::OK);
    let pulse_json = read_json(pulse_resp).await;
    assert_eq!(pulse_json["ok"], true);
    assert_eq!(pulse_json["accepted"], true);
    assert_eq!(pulse_json["mode"], "self_heal");
    assert_eq!(
        pulse_json["directive"]["target_brain"],
        BRAIN_OPS_SESSION_ID
    );
    let directive_id = pulse_json["directive"]["id"]
        .as_str()
        .expect("pulse must return directive id")
        .to_owned();

    // Poll until brain-ops executes tools and reports completion via directive_report.
    let mut completed = None;
    for _ in 0..170 {
        let list_json = read_json(
            app.clone()
                .oneshot(
                    Request::builder()
                        .uri("/api/hub/directives")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        if let Some(found) = list_json["items"]
            .as_array()
            .and_then(|arr| arr.iter().find(|d| d["id"] == directive_id))
        {
            if found["status"] == "done" {
                completed = Some(found.clone());
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    let completed = completed.expect("pulse directive must complete within 5s");
    assert_eq!(completed["status"], "done");

    let tools_seen = observed.lock().unwrap();
    assert!(
        tools_seen.len() >= 2,
        "expected >= 2 tool calls in self_heal turn, got {tools_seen:?}"
    );
    assert!(tools_seen.iter().all(|v| v["ok"] == true), "{tools_seen:?}");

    // 4. Strategic mind file was created & written on disk.
    let plan_path = dir
        .path()
        .join("_ai")
        .join("hub-mind")
        .join("EXECUTION_PLAN.md");
    let plan_text = std::fs::read_to_string(&plan_path).expect("EXECUTION_PLAN.md must exist");
    assert!(plan_text.contains("fixed circuit for specialist-alpha"));

    // 5. Decisions ledger recorded evolution circuit reset.
    let evo_decisions = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/hub/decisions?kind=evolution")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert!(!evo_decisions["items"].as_array().unwrap().is_empty());

    // 6. MainEventInbox received the structured report event from brain-ops.
    let inbox = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/hub/inbox")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let inbox_items = inbox["items"].as_array().unwrap();
    assert!(
        inbox_items.iter().any(|ev| {
            ev["directive_id"] == directive_id && ev["source_brain"] == BRAIN_OPS_SESSION_ID
        }),
        "expected inbox report for directive `{directive_id}` from `{BRAIN_OPS_SESSION_ID}`, got {inbox}"
    );
}

struct HubToolsScriptLlm {
    turn_phase: AtomicUsize,
    round_in_turn: AtomicUsize,
    outputs: Arc<Mutex<Vec<Value>>>,
}

#[async_trait]
impl LlmClient for HubToolsScriptLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        _events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let phase = self.turn_phase.load(Ordering::SeqCst);
        let round = self.round_in_turn.fetch_add(1, Ordering::SeqCst);
        let mut tool_msgs = Vec::new();
        for msg in &req.messages {
            if msg.role == MessageRole::Tool {
                if let Ok(parsed) = serde_json::from_str::<Value>(&msg.content) {
                    tool_msgs.push(parsed);
                }
            }
        }

        if phase == 0 {
            if round == 0 {
                return Ok(CompletionResponse {
                    id: "hub-t0-r0".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![
                        ToolCall {
                            id: "c_overview".into(),
                            name: "hub_overview".into(),
                            arguments: json!({}),
                        },
                        ToolCall {
                            id: "c_expert_cfg".into(),
                            name: "hub_manage_experts".into(),
                            arguments: json!({
                                "action": "update_config",
                                "agent_id": "specialist-alpha",
                                "trigger": "proactive_pulse",
                                "owned_projects": ["astmora"]
                            }),
                        },
                        ToolCall {
                            id: "c_auto_status".into(),
                            name: "hub_manage_autonomy".into(),
                            arguments: json!({ "action": "status" }),
                        },
                    ],
                    ..Default::default()
                });
            }
            self.outputs.lock().unwrap().extend(tool_msgs);
            return Ok(CompletionResponse {
                id: "hub-t0-r1".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "phase0 done".into(),
                ..Default::default()
            });
        }

        // Phase 1: schedules create -> list -> cancel
        if round == 0 {
            return Ok(CompletionResponse {
                id: "hub-t1-r0".into(),
                model: req.model,
                provider_id: "mock".into(),
                tool_calls: vec![ToolCall {
                    id: "c_sched_create".into(),
                    name: "hub_manage_schedules".into(),
                    arguments: json!({
                        "action": "create",
                        "agent_id": "specialist-alpha",
                        "target": "background",
                        "content": "巡检专员状态",
                        "delay": { "amount": 10, "unit": "minute" }
                    }),
                }],
                ..Default::default()
            });
        }
        if round == 1 {
            let sched_id = tool_msgs
                .iter()
                .rev()
                .find_map(|v| v["schedule"]["id"].as_str().map(ToOwned::to_owned))
                .expect("created schedule id expected");
            self.outputs.lock().unwrap().extend(tool_msgs);
            return Ok(CompletionResponse {
                id: "hub-t1-r1".into(),
                model: req.model,
                provider_id: "mock".into(),
                tool_calls: vec![
                    ToolCall {
                        id: "c_sched_list".into(),
                        name: "hub_manage_schedules".into(),
                        arguments: json!({
                            "action": "list",
                            "agent_id": "specialist-alpha"
                        }),
                    },
                    ToolCall {
                        id: "c_sched_cancel".into(),
                        name: "hub_manage_schedules".into(),
                        arguments: json!({
                            "action": "cancel",
                            "schedule_id": sched_id
                        }),
                    },
                ],
                ..Default::default()
            });
        }
        self.outputs.lock().unwrap().extend(tool_msgs);
        Ok(CompletionResponse {
            id: "hub-t1-r2".into(),
            model: req.model,
            provider_id: "mock".into(),
            content: "phase1 done".into(),
            ..Default::default()
        })
    }
}

#[tokio::test]
async fn hub_tools_overview_schedules_and_expert_trigger_updates() {
    let outputs = Arc::new(Mutex::new(Vec::new()));
    let mock_llm = Arc::new(HubToolsScriptLlm {
        turn_phase: AtomicUsize::new(0),
        round_in_turn: AtomicUsize::new(0),
        outputs: outputs.clone(),
    });
    let (_dir, runtime, _bus, _app) = setup_app(mock_llm.clone());

    let out0 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "全局盘点与专家配置".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out0.content, "phase0 done");

    mock_llm.turn_phase.store(1, Ordering::SeqCst);
    mock_llm.round_in_turn.store(0, Ordering::SeqCst);
    let out1 = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "编排与取消日程".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out1.content, "phase1 done");

    let recorded = outputs.lock().unwrap();
    assert!(recorded.iter().all(|v| v["ok"] == true), "{recorded:?}");

    let overview = recorded
        .iter()
        .find(|v| v.get("llm_health").is_some())
        .expect("hub_overview output missing");
    for field in [
        "llm_health",
        "triad_circuits_open",
        "active_schedules",
        "recent_friction",
        "hub_autonomy",
        "strategic_mind_files",
    ] {
        assert!(
            overview.get(field).is_some(),
            "hub_overview missing {field}"
        );
    }

    let list_out = recorded
        .iter()
        .find(|v| v.get("schedules").is_some())
        .expect("schedule list output missing");
    assert_eq!(list_out["schedules"].as_array().unwrap().len(), 1);

    let cancel_out = recorded
        .iter()
        .find(|v| v.get("schedule").is_some() && v["schedule"]["status"] == "cancelled")
        .expect("cancelled schedule output missing");
    assert_eq!(cancel_out["schedule"]["status"], "cancelled");

    let specialist = runtime.agents().get("specialist-alpha").unwrap();
    assert_eq!(
        specialist.trigger,
        TriggerMode::ProactivePulse,
        "expert trigger should update to ProactivePulse"
    );
    assert_eq!(specialist.owned_projects, vec!["astmora".to_owned()]);
}

#[tokio::test]
async fn hub_only_orchestration_policy_persists_and_syncs_autonomy_snapshot() {
    let (mock_llm, _, _) = GatekeeperScriptLlm::new(HubGatekeeperBehavior::AutoDecideJson);
    let (_dir, _rt, _bus, app) = setup_app(Arc::new(mock_llm));

    let upd = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/hub/autonomy")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "enabled": true,
                        "hub_only_orchestration": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upd.status(), StatusCode::OK);
    let upd_json = read_json(upd).await;
    assert_eq!(upd_json["policy"]["enabled"], true);
    assert_eq!(upd_json["policy"]["hub_only_orchestration"], true);

    let hub_resp = read_json(
        app.oneshot(
            Request::builder()
                .uri("/api/hub/autonomy")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(hub_resp["policy"]["hub_only_orchestration"], true);
}

#[tokio::test]
async fn hub_autonomy_fixed_brain_windows_reuse_sessions_bind_per_brain_models_and_leave_clean_board()
{
    struct MultiBrainMockLlm {
        observed_calls: Arc<Mutex<Vec<(String, usize)>>>,
    }

    #[async_trait]
    impl LlmClient for MultiBrainMockLlm {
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
                .map(|m| m.content.as_str())
                .unwrap_or("");
            let user_msg_count = req
                .messages
                .iter()
                .filter(|m| m.role == MessageRole::User)
                .count();
            if last_user.contains("[主脑调度指令") {
                self.observed_calls
                    .lock()
                    .unwrap()
                    .push((req.model.clone(), user_msg_count));
            }
            Ok(CompletionResponse {
                id: format!("mb-{}", user_msg_count),
                model: req.model,
                provider_id: "mock".into(),
                content: format!("fixed-brain cycle ok (turns={user_msg_count})"),
                ..Default::default()
            })
        }
    }

    async fn dispatch_and_wait(app: &axum::Router, brain: &str, title: &str, goal: &str) {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/hub/directives")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "target_brain": brain,
                            "title": title,
                            "goal": goal,
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let body = read_json(resp).await;
        let directive_id = body["directive"]["id"]
            .as_str()
            .expect("directive id missing")
            .to_owned();

        let mut finished = false;
        for _ in 0..170 {
            let list = read_json(
                app.clone()
                    .oneshot(
                        Request::builder()
                            .uri("/api/hub/directives")
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap(),
            )
            .await;
            let done = list["items"].as_array().is_some_and(|arr| {
                arr.iter()
                    .any(|d| d["id"] == directive_id && d["status"] == "done")
            });
            if done {
                let brains = read_json(
                    app.clone()
                        .oneshot(
                            Request::builder()
                                .uri("/api/hub/brains")
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap(),
                )
                .await;
                let still_running = brains["brains"].as_array().is_some_and(|arr| {
                    arr.iter()
                        .any(|b| b["session_id"] == brain && b["running"] == true)
                });
                if !still_running {
                    finished = true;
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        assert!(
            finished,
            "directive `{directive_id}` for `{brain}` did not finish cleanly within 5s"
        );
    }

    let observed = Arc::new(Mutex::new(Vec::new()));
    let (dir, runtime, _bus, app) = setup_app(Arc::new(MultiBrainMockLlm {
        observed_calls: observed.clone(),
    }));

    // Configure all 5 fixed brain models and tight sliding-window limit = 8 entries.
    let upd = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/hub/autonomy")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "enabled": true,
                        "fixed_brain_windows": true,
                        "research_model": "model-research-v1",
                        "dispatch_model": "model-dispatch-v1",
                        "action_model": "model-action-v1",
                        "forge_model": "model-forge-v1",
                        "ops_model": "model-ops-v1",
                        "brain_max_hot_entries": 8
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upd.status(), StatusCode::OK);
    let upd_json = read_json(upd).await;
    assert_eq!(upd_json["policy"]["fixed_brain_windows"], true);
    assert_eq!(upd_json["policy"]["brain_max_hot_entries"], 8);

    // Run 5 sequential directives on brain-ops to test model override, sliding-window trim, and SQLite archive.
    for idx in 0..5 {
        dispatch_and_wait(
            &app,
            BRAIN_OPS_SESSION_ID,
            &format!("ops-{idx}"),
            &format!("巡检系统健康 #{idx}"),
        )
        .await;
    }

    let calls = observed.lock().unwrap().clone();
    assert_eq!(calls.len(), 5, "expected 5 directive calls, got {calls:?}");
    for (i, call) in calls[0..5].iter().enumerate() {
        assert_eq!(call.0, "model-ops-v1", "call {i}: {calls:?}");
    }
    // Second turn reuses persistent history from first turn; 5th sees 5 user turns before post-trim.
    assert_eq!(calls[0].1, 1);
    assert_eq!(calls[1].1, 2);
    assert_eq!(calls[4].1, 5);

    let ops_sess = runtime
        .sessions()
        .get(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID)
        .await
        .unwrap();
    assert!(
        ops_sess.entries.len() <= 8,
        "expected sliding window trim <= 8, got {}",
        ops_sess.entries.len()
    );
    // All 5 turns (=10 rows) remain permanently archived in SQLite!
    let archive_rows = runtime
        .archive()
        .list_session_history(HUB_AGENT_ID, Some(BRAIN_OPS_SESSION_ID), 50, None)
        .unwrap();
    assert_eq!(archive_rows.len(), 10);

    // No stray bg-hub-mind-*.json or legacy mind-*.json session files exist on disk.
    let sessions_dir = dir
        .path()
        .join(".data/agents")
        .join(HUB_AGENT_ID)
        .join("sessions");
    let filenames: Vec<String> = std::fs::read_dir(&sessions_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    assert!(
        !filenames
            .iter()
            .any(|f| f.starts_with("bg-hub-mind-") || f.starts_with("mind-")),
        "unexpected legacy or ephemeral brain files: {filenames:?}"
    );
    for sid in HUB_MIND_SESSION_IDS {
        assert!(
            filenames.contains(&format!("{sid}.json")),
            "missing fixed brain file {sid}.json in {filenames:?}"
        );
    }

    // Idle fixed brains must NOT linger on /api/board!
    let board_json = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/board")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let board_windows = board_json["windows"].as_array().unwrap();
    assert!(
        !board_windows.iter().any(|w| {
            w["session_id"]
                .as_str()
                .is_some_and(|s| s.starts_with("brain-") || s.starts_with("mind-"))
        }),
        "idle brain-* / mind-* sessions must not linger on /api/board: {board_json}"
    );

    // GET /api/hub/autonomy surfaces `brain-ops` while preserving legacy policy model fields.
    let status = read_json(
        app.oneshot(
            Request::builder()
                .uri("/api/hub/autonomy")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status["policy"]["research_model"], "model-research-v1");
    assert_eq!(status["policy"]["dispatch_model"], "model-dispatch-v1");
    assert_eq!(status["policy"]["action_model"], "model-action-v1");
    assert_eq!(status["policy"]["forge_model"], "model-forge-v1");
    let brains = status["brains"].as_array().unwrap();
    assert_eq!(brains.len(), 1);
    assert_eq!(brains[0]["session_id"], BRAIN_OPS_SESSION_ID);
    assert_eq!(brains[0]["policy_model"], "model-ops-v1");
}

#[tokio::test]
async fn hub_gatekeeper_falls_back_to_ephemeral_window_when_brain_ops_is_busy() {
    struct BusyBrainOpsFallbackLlm {
        brain_ops_entered: Arc<tokio::sync::Notify>,
        brain_ops_release: Arc<tokio::sync::Notify>,
        choice_models: Arc<Mutex<Vec<String>>>,
        step: AtomicUsize,
    }

    #[async_trait]
    impl LlmClient for BusyBrainOpsFallbackLlm {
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

            if last_user.contains("BLOCK_BRAIN_OPS") {
                self.brain_ops_entered.notify_one();
                self.brain_ops_release.notified().await;
                return Ok(CompletionResponse {
                    id: "ops-unblocked".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "ops done".into(),
                    ..Default::default()
                });
            }

            if last_user.contains("选项代决") {
                self.choice_models.lock().unwrap().push(req.model.clone());
                let n = self.step.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    if let Some(cid) = extract_backtick_id(&last_user, "choice_id:") {
                        return Ok(CompletionResponse {
                            id: "gk-fallback-choice-1".into(),
                            model: req.model,
                            provider_id: "mock".into(),
                            tool_calls: vec![ToolCall {
                                id: "call_decide_fallback".into(),
                                name: "hub_decide_choice".into(),
                                arguments: json!({
                                    "choice_id": cid,
                                    "selected_ids": ["json"],
                                    "rationale": "fallback while brain-ops busy"
                                }),
                            }],
                            ..Default::default()
                        });
                    }
                }
            }

            Ok(CompletionResponse {
                id: "gk-fallback-choice-2".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let brain_ops_entered = Arc::new(tokio::sync::Notify::new());
    let brain_ops_release = Arc::new(tokio::sync::Notify::new());
    let choice_models = Arc::new(Mutex::new(Vec::new()));
    let llm = Arc::new(BusyBrainOpsFallbackLlm {
        brain_ops_entered: brain_ops_entered.clone(),
        brain_ops_release: brain_ops_release.clone(),
        choice_models: choice_models.clone(),
        step: AtomicUsize::new(0),
    });
    let (_dir, runtime, bus, app) = setup_app(llm);
    enable_balanced_gatekeeper(&app).await;

    let upd = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/hub/autonomy")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "fixed_brain_windows": true,
                        "ops_model": "model-ops-fallback"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upd.status(), StatusCode::OK);

    // Hold brain-ops busy.
    let rt_hold = runtime.clone();
    let hold_task = tokio::spawn(async move {
        rt_hold
            .run_turn(
                TurnRequest {
                    agent_id: HUB_AGENT_ID.into(),
                    session_id: BRAIN_OPS_SESSION_ID.into(),
                    message: "BLOCK_BRAIN_OPS".into(),
                    images: Vec::new(),
                    model_override: None,
                },
                None,
            )
            .await
    });
    brain_ops_entered.notified().await;
    assert!(runtime.is_session_active(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID));

    // Trigger choice interception while brain-ops is busy; must complete cleanly via ephemeral fallback!
    let (card, timed_out) = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        bus.ask_choice(
            NewChoiceCard {
                agent_id: "specialist-alpha".into(),
                agent_name: Some("专员".into()),
                session_id: MAIN_SESSION_ID.into(),
                title: "选择输出格式".into(),
                prompt: None,
                mode: ChoiceMode::Single,
                options: vec![
                    ChoiceOption {
                        id: "csv".into(),
                        label: "CSV".into(),
                        desc: None,
                        recommended: None,
                    },
                    ChoiceOption {
                        id: "json".into(),
                        label: "JSON".into(),
                        desc: None,
                        recommended: Some(true),
                    },
                ],
                allow_custom: false,
                delivery: ChoiceDelivery::Auto,
                skip_hub_gatekeeper: false,
            },
            std::time::Duration::from_secs(5),
        ),
    )
    .await
    .expect("choice must not block behind busy brain-ops");

    assert!(!timed_out);
    assert_eq!(card.status, ChoiceStatus::Answered);
    assert_eq!(card.selected_ids, Some(vec!["json".to_owned()]));
    let recorded_models = choice_models.lock().unwrap().clone();
    assert!(!recorded_models.is_empty());
    assert!(
        recorded_models.iter().all(|m| m == "model-ops-fallback"),
        "expected all rounds to use ops_model, got {recorded_models:?}"
    );

    brain_ops_release.notify_waiters();
    hold_task.await.unwrap().unwrap();
}
