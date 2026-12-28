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
    http::{router, router_with_evolution_mode, AppState},
    llm::{
        AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink, LlmClient,
        LlmError, LlmHub, LlmStore, MessageRole, ToolCall,
    },
    local_groups::LocalGroupStore,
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
    setup_app_with_mode(client, None)
}

fn setup_app_with_mode(
    client: Arc<dyn LlmClient>,
    mode: Option<astmora_server::autonomy::EvolutionMode>,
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

    let state = AppState {
        llm,
        runtime: runtime.clone(),
        workspace_root: dir.path().to_path_buf(),
        bus: bus.clone(),
        devices: DeviceHub::in_memory().unwrap(),
        shared_db: std::sync::Arc::new(std::sync::Mutex::new(rusqlite::Connection::open_in_memory().unwrap())),
        config: ConfigStore::in_memory().unwrap(),
    };
    let app = match mode {
        Some(m) => router_with_evolution_mode(state, m),
        None => router(state),
    };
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

    assert!(bus.should_intercept_approval("specialist-alpha", RiskLevel::Low, None, None, None));
    assert!(bus.should_intercept_approval("specialist-alpha", RiskLevel::Medium, None, None, None));
    assert!(!bus.should_intercept_approval("specialist-alpha", RiskLevel::High, None, None, None));
    assert!(!bus.should_intercept_approval(
        "specialist-alpha",
        RiskLevel::Critical,
        None,
        None,
        None,
    ));
    assert!(!bus.should_intercept_approval(HUB_AGENT_ID, RiskLevel::Low, None, None, None));
    assert!(!bus.should_intercept_approval(
        "specialist-alpha",
        RiskLevel::Low,
        None,
        None,
        Some("mesh_e2ee"),
    ));
    assert!(!bus.should_intercept_approval(
        "specialist-alpha",
        RiskLevel::Low,
        None,
        None,
        Some("mesh_control"),
    ));
    assert!(!bus.should_intercept_approval(
        "specialist-alpha",
        RiskLevel::Low,
        None,
        Some("credential"),
        None,
    ));
    assert!(!bus.should_intercept_approval(
        "specialist-alpha",
        RiskLevel::Low,
        None,
        Some("remote_control"),
        None,
    ));
    // Protected credential approval_key must NEVER be intercepted even when category is None.
    assert!(!bus.should_intercept_approval(
        "specialist-alpha",
        RiskLevel::Low,
        Some("credential:prod-ssh:bash"),
        None,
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
    let removed = runtime
        .agents()
        .cleanup_legacy_governance_agents()
        .unwrap();
    assert!(removed.is_empty());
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
            .all(|g| g.id != "smgrp_triad_evolution"),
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
                            "content": "# Short-Term Execution Plan\n- verified hub ops self-heal loop\n"
                        }),
                    },
                    ToolCall {
                        id: "call_evolve_digest".into(),
                        name: "hub_evolve".into(),
                        arguments: json!({
                            "action": "harvest_digest"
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
                            "cycle_timeout_secs": 5000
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
    assert_eq!(updated["policy"]["cycle_timeout_secs"], 900);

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
    assert_eq!(tools_seen[0]["ok"], true, "{tools_seen:?}");
    assert!(
        tools_seen[1]["has_signals"].is_boolean() && tools_seen[1].get("error").is_none(),
        "expected valid hub_evolve harvest payload, got {tools_seen:?}"
    );

    // 4. Strategic mind file was created & written on disk.
    let plan_path = dir
        .path()
        .join("_ai")
        .join("hub-mind")
        .join("EXECUTION_PLAN.md");
    let plan_text = std::fs::read_to_string(&plan_path).expect("EXECUTION_PLAN.md must exist");
    assert!(plan_text.contains("verified hub ops self-heal loop"));

    // 5. MainEventInbox received the structured report event from brain-ops.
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
        "evolution_overview",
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
async fn self_evolution_policy_persists_and_syncs_autonomy_snapshot() {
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
                        "allow_self_evolution": false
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
    assert_eq!(upd_json["policy"]["allow_self_evolution"], false);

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
    assert_eq!(hub_resp["policy"]["allow_self_evolution"], false);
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

#[tokio::test]
async fn hub_fast_slow_dual_brain_closed_loop_dispatches_executes_reports_and_digests() {
    struct DualBrainLoopMockLlm {
        main_tools_seen: Arc<Mutex<Vec<String>>>,
        ops_tools_seen: Arc<Mutex<Vec<String>>>,
        digest_received: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl LlmClient for DualBrainLoopMockLlm {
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
            let has_tool_result = req.messages.iter().rev().take_while(|m| m.role != MessageRole::User).any(|m| m.role == MessageRole::Tool);
            let tool_names: Vec<String> = req.tools.iter().map(|t| t.name.clone()).collect();

            if last_user.contains("[主脑调度指令") {
                *self.ops_tools_seen.lock().unwrap() = tool_names;
                if !has_tool_result {
                    let directive_id =
                        extract_backtick_id(last_user, "[主脑调度指令 · ").unwrap_or_default();
                    return Ok(CompletionResponse {
                        id: "ops-report".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "call_report_1".into(),
                            name: "directive_report".into(),
                            arguments: json!({
                                "directive_id": directive_id,
                                "status": "done",
                                "summary": "后台已完成全链路巡检，核心服务与队列均健康。",
                                "artifacts": ["EXECUTION_PLAN.md"],
                                "urgent": true
                            }),
                        }],
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "ops-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已上报完成。".into(),
                    ..Default::default()
                });
            }

            if last_user.contains("[事件 · 执行脑回报汇总]") {
                self.digest_received.notify_one();
                return Ok(CompletionResponse {
                    id: "main-digest".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "老板，后台刚完成全链路巡检：核心服务与队列全部健康，记录已写入 EXECUTION_PLAN.md。".into(),
                    ..Default::default()
                });
            }

            // Initial user turn on `main` in ConsumerApp mode: dispatch to `brain-ops`.
            *self.main_tools_seen.lock().unwrap() = tool_names;
            if !has_tool_result {
                return Ok(CompletionResponse {
                    id: "main-dispatch".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "call_dispatch_1".into(),
                        name: "brain_dispatch".into(),
                        arguments: json!({
                            "action": "dispatch",
                            "target_brain": BRAIN_OPS_SESSION_ID,
                            "title": "全链路健康巡检",
                            "goal": "巡检当前队列、模型与任务健康度并汇报结论",
                            "priority": 80
                        }),
                    }],
                    ..Default::default()
                });
            }
            Ok(CompletionResponse {
                id: "main-ack".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "好的，已把全链路健康巡检放进后台队列，完成后我会第一时间汇总给你。".into(),
                ..Default::default()
            })
        }
    }

    let main_tools_seen = Arc::new(Mutex::new(Vec::new()));
    let ops_tools_seen = Arc::new(Mutex::new(Vec::new()));
    let digest_received = Arc::new(tokio::sync::Notify::new());
    let (_dir, runtime, _bus, app) = setup_app(Arc::new(DualBrainLoopMockLlm {
        main_tools_seen: main_tools_seen.clone(),
        ops_tools_seen: ops_tools_seen.clone(),
        digest_received: digest_received.clone(),
    }));
    runtime.set_runtime_mode(astmora_core::runtime::RuntimeMode::ConsumerApp);

    // Verify autonomy overview endpoint is live and wired after startup.
    let overview = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/autonomy/overview")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(overview["sensor"]["energy"], "green");

    // 1. User sends a complex request to Hub Main (fast brain).
    let ack = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "帮我全面巡检一下当前系统健康度".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(ack.content.contains("后台队列"));

    // Verify declarative HubToolScope enforced strict ConsumerApp main tool surface.
    let mtools = main_tools_seen.lock().unwrap().clone();
    assert!(mtools.contains(&"brain_dispatch".to_owned()), "{mtools:?}");
    assert!(mtools.contains(&"hub_queue".to_owned()), "{mtools:?}");
    assert!(mtools.contains(&"shared_memory".to_owned()), "{mtools:?}");
    assert!(!mtools.contains(&"bash".to_owned()), "{mtools:?}");
    assert!(!mtools.contains(&"write".to_owned()), "{mtools:?}");

    // 2. Wait for the full asynchronous loop: directive bus -> brain-ops -> directive_report -> main digest.
    tokio::time::timeout(std::time::Duration::from_secs(8), digest_received.notified())
        .await
        .expect("main brain must automatically digest brain-ops report to close the loop");

    // Verify brain-ops ran with its scoped ops surface (has directive_report, no write/edit).
    let otools = ops_tools_seen.lock().unwrap().clone();
    assert!(otools.contains(&"directive_report".to_owned()), "{otools:?}");
    assert!(!otools.contains(&"write".to_owned()), "{otools:?}");

    // Wait briefly for main digest turn persistence & inbox draining.
    let mut closed_loop_in_history = false;
    for _ in 0..40 {
        let rows = runtime
            .archive()
            .list_session_history(HUB_AGENT_ID, Some(MAIN_SESSION_ID), 10, None)
            .unwrap_or_default();
        if rows
            .iter()
            .any(|r| r.role == "assistant" && r.content.contains("全链路巡检：核心服务与队列全部健康"))
        {
            closed_loop_in_history = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        closed_loop_in_history,
        "main session history must record the final digested briefing from brain-ops"
    );

    let final_autonomy = read_json(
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
    assert!(
        final_autonomy["active_directives"]
            .as_array()
            .unwrap()
            .is_empty(),
        "directive must be completed: {final_autonomy}"
    );
    assert_eq!(final_autonomy["pending_events_count"], 0);
}

#[tokio::test]
async fn specialist_dynamic_front_back_brain_closed_loop_lazily_activates_and_digests() {
    struct SpecialistDualBrainMockLlm {
        front_tools_seen: Arc<Mutex<Vec<String>>>,
        back_tools_seen: Arc<Mutex<Vec<String>>>,
        digest_received: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl LlmClient for SpecialistDualBrainMockLlm {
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
            let has_tool_result = req
                .messages
                .iter()
                .rev()
                .take_while(|m| m.role != MessageRole::User)
                .any(|m| m.role == MessageRole::Tool);
            let tool_names: Vec<String> = req.tools.iter().map(|t| t.name.clone()).collect();

            if last_user.contains("[后脑行动指令") {
                *self.back_tools_seen.lock().unwrap() = tool_names;
                if !has_tool_result {
                    let directive_id =
                        extract_backtick_id(last_user, "[后脑行动指令 · ").unwrap_or_default();
                    return Ok(CompletionResponse {
                        id: "spec-back-report".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "call_spec_report".into(),
                            name: "directive_report".into(),
                            arguments: json!({
                                "directive_id": directive_id,
                                "status": "done",
                                "summary": "已在后台完成数据清洗脚本编写与单测验收。",
                                "artifacts": ["scripts/clean_data.py"],
                                "urgent": true
                            }),
                        }],
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "spec-back-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "后台任务已完成汇报。".into(),
                    ..Default::default()
                });
            }

            if last_user.contains("[事件 · 执行脑回报汇总]") {
                self.digest_received.notify_one();
                return Ok(CompletionResponse {
                    id: "spec-front-digest".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "数据清洗脚本已经在后台写好并通过单测，产物在 scripts/clean_data.py。".into(),
                    ..Default::default()
                });
            }

            *self.front_tools_seen.lock().unwrap() = tool_names;
            if !has_tool_result {
                return Ok(CompletionResponse {
                    id: "spec-front-dispatch".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "call_spec_dispatch".into(),
                        name: "brain_dispatch".into(),
                        arguments: json!({
                            "action": "dispatch",
                            "title": "编写数据清洗脚本",
                            "goal": "编写 scripts/clean_data.py 并跑通单元测试",
                            "priority": 75
                        }),
                    }],
                    ..Default::default()
                });
            }
            Ok(CompletionResponse {
                id: "spec-front-ack".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "收到，已交给后台行动执行台处理，你这边可以继续聊别的事。".into(),
                ..Default::default()
            })
        }
    }

    let front_tools_seen = Arc::new(Mutex::new(Vec::new()));
    let back_tools_seen = Arc::new(Mutex::new(Vec::new()));
    let digest_received = Arc::new(tokio::sync::Notify::new());
    let (_dir, runtime, _bus, app) = setup_app(Arc::new(SpecialistDualBrainMockLlm {
        front_tools_seen: front_tools_seen.clone(),
        back_tools_seen: back_tools_seen.clone(),
        digest_received: digest_received.clone(),
    }));
    runtime.set_runtime_mode(astmora_core::runtime::RuntimeMode::ConsumerApp);

    // Lazy bootstrap: specialist has NO pre-created `brain-ops` session before first work dispatch.
    assert!(
        runtime
            .sessions()
            .get("specialist-alpha", BRAIN_OPS_SESSION_ID)
            .await
            .is_err(),
        "specialist back brain must be lazily created on demand, not pre-bootstrapped"
    );

    // 1. User talks to specialist's front brain (`main`), which dispatches heavy work to its back brain.
    let ack = runtime
        .run_turn(
            TurnRequest {
                agent_id: "specialist-alpha".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "帮我写个数据清洗脚本并跑单测".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(ack.content.contains("后台行动执行台"));

    let ftools = front_tools_seen.lock().unwrap().clone();
    assert!(ftools.contains(&"brain_dispatch".to_owned()), "{ftools:?}");
    assert!(ftools.contains(&"shared_memory".to_owned()), "{ftools:?}");
    assert!(ftools.contains(&"read".to_owned()), "{ftools:?}");
    assert!(
        !ftools.contains(&"write".to_owned())
            && !ftools.contains(&"edit".to_owned())
            && !ftools.contains(&"apply_patch".to_owned())
            && !ftools.contains(&"bash".to_owned())
            && !ftools.contains(&"pty".to_owned()),
        "ConsumerApp specialist front brain must never execute mutating file/shell tools directly: {ftools:?}"
    );
    assert!(
        !ftools.contains(&"hub_decide_approval".to_owned()),
        "specialist must NEVER receive hub governance tools: {ftools:?}"
    );

    // 2. Wait for specialist's back brain to lazily activate, execute, report, and trigger front-brain digest.
    tokio::time::timeout(std::time::Duration::from_secs(8), digest_received.notified())
        .await
        .expect("specialist front brain must automatically digest its back-brain report");

    let btools = back_tools_seen.lock().unwrap().clone();
    assert!(btools.contains(&"directive_report".to_owned()), "{btools:?}");
    assert!(btools.contains(&"shared_memory".to_owned()), "{btools:?}");
    assert!(
        btools.contains(&"write".to_owned()) && btools.contains(&"bash".to_owned()),
        "specialist back brain is an action engine and must have write + bash tools: {btools:?}"
    );
    assert!(
        !btools.contains(&"hub_decide_approval".to_owned()),
        "specialist back brain must NEVER receive hub governance tools: {btools:?}"
    );

    // 3. Verify specialist's `brain-ops` session was lazily created and front history captured the digest.
    assert!(
        runtime
            .sessions()
            .get("specialist-alpha", BRAIN_OPS_SESSION_ID)
            .await
            .is_ok()
    );
    let mut digested_in_history = false;
    for _ in 0..40 {
        let rows = runtime
            .archive()
            .list_session_history("specialist-alpha", Some(MAIN_SESSION_ID), 10, None)
            .unwrap_or_default();
        if rows
            .iter()
            .any(|r| r.role == "assistant" && r.content.contains("scripts/clean_data.py"))
        {
            digested_in_history = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(digested_in_history, "specialist main history must persist digested report");

    let spec_brains = read_json(
        app.oneshot(
            Request::builder()
                .uri("/api/hub/brains?agent_id=specialist-alpha")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(spec_brains["agent_id"], "specialist-alpha");
    assert_eq!(spec_brains["brains"][0]["exists"], true);
    assert_eq!(spec_brains["pending_events_count"], 0);
}

#[tokio::test]
async fn hub_direct_to_specialist_back_brain_bypasses_front_brain_and_reports_to_hub() {
    struct DirectBackBrainMockLlm {
        hub_digest_received: Arc<tokio::sync::Notify>,
        specialist_front_touched: Arc<AtomicUsize>,
        specialist_back_sessions_seen: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl LlmClient for DirectBackBrainMockLlm {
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
            let has_tool_result = req
                .messages
                .iter()
                .rev()
                .take_while(|m| m.role != MessageRole::User)
                .any(|m| m.role == MessageRole::Tool);
            let agent_id = req.agent_id.as_deref().unwrap_or("");
            let window_id = req.window_id.as_deref().unwrap_or("");

            if agent_id == "specialist-alpha" && window_id == MAIN_SESSION_ID {
                self.specialist_front_touched.fetch_add(1, Ordering::SeqCst);
            }
            if agent_id == "specialist-alpha" && window_id == BRAIN_OPS_SESSION_ID {
                self.specialist_back_sessions_seen
                    .lock()
                    .unwrap()
                    .push(last_user.chars().take(40).collect());
            }

            if agent_id == "specialist-alpha" && last_user.contains("[后脑行动指令") {
                if !has_tool_result {
                    let directive_id =
                        extract_backtick_id(last_user, "[后脑行动指令 · ").unwrap_or_default();
                    return Ok(CompletionResponse {
                        id: "spec-direct-report".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "call_direct_report".into(),
                            name: "directive_report".into(),
                            arguments: json!({
                                "directive_id": directive_id,
                                "status": "done",
                                "summary": "直达后脑任务完成：已生成季度报表 output/q4.csv。",
                                "artifacts": ["output/q4.csv"],
                                "urgent": true
                            }),
                        }],
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "spec-direct-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已回流中枢。".into(),
                    ..Default::default()
                });
            }

            if agent_id == "specialist-alpha" && last_user.contains("[Delegated by intelligence-hub") {
                return Ok(CompletionResponse {
                    id: "spec-delegate-back".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "直达后脑委派交付完成：校验通过。".into(),
                    ..Default::default()
                });
            }

            if agent_id == HUB_AGENT_ID && last_user.contains("[事件 · 执行脑回报汇总]") {
                self.hub_digest_received.notify_one();
                return Ok(CompletionResponse {
                    id: "hub-direct-digest".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "老板，数据专员后脑已直接完成季度报表，产出在 output/q4.csv。".into(),
                    ..Default::default()
                });
            }

            if agent_id == HUB_AGENT_ID && last_user.contains("直派数据专员后脑") {
                if !has_tool_result {
                    return Ok(CompletionResponse {
                        id: "hub-direct-dispatch".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "call_hub_direct_dispatch".into(),
                            name: "brain_dispatch".into(),
                            arguments: json!({
                                "action": "dispatch",
                                "target_agent_id": "specialist-alpha",
                                "title": "生成季度报表",
                                "goal": "直接生成季度报表并导出 output/q4.csv",
                                "priority": 85
                            }),
                        }],
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "hub-direct-ack".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已直接派到数据专员后脑行动，完成后我会汇总给你。".into(),
                    ..Default::default()
                });
            }

            if agent_id == HUB_AGENT_ID && last_user.contains("同步委派到后脑") {
                if !has_tool_result {
                    return Ok(CompletionResponse {
                        id: "hub-delegate-back".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "call_delegate_back".into(),
                            name: "hub_orchestrate".into(),
                            arguments: json!({
                                "action": "delegate",
                                "target_agent_id": "specialist-alpha",
                                "session_mode": "back_brain",
                                "background": false,
                                "task": "核对数据表头"
                            }),
                        }],
                        ..Default::default()
                    });
                }
                let tool_out = req
                    .messages
                    .iter()
                    .rev()
                    .find(|m| m.role == MessageRole::Tool)
                    .map(|m| m.content.clone())
                    .unwrap_or_default();
                return Ok(CompletionResponse {
                    id: "hub-delegate-back-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: format!("委派结果：{tool_out}"),
                    ..Default::default()
                });
            }

            Ok(CompletionResponse {
                id: "fallback".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let hub_digest_received = Arc::new(tokio::sync::Notify::new());
    let specialist_front_touched = Arc::new(AtomicUsize::new(0));
    let specialist_back_sessions_seen = Arc::new(Mutex::new(Vec::new()));
    let (_dir, runtime, _bus, _app) = setup_app(Arc::new(DirectBackBrainMockLlm {
        hub_digest_received: hub_digest_received.clone(),
        specialist_front_touched: specialist_front_touched.clone(),
        specialist_back_sessions_seen: specialist_back_sessions_seen.clone(),
    }));
    runtime.set_runtime_mode(astmora_core::runtime::RuntimeMode::ConsumerApp);

    // Path 1: Hub uses `brain_dispatch(target_agent_id="specialist-alpha")` to hit specialist's back brain directly.
    let ack = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "直派数据专员后脑生成季度报表".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(ack.content.contains("数据专员后脑"));

    // Outcome flows directly back to Hub's front brain for owner digest.
    tokio::time::timeout(std::time::Duration::from_secs(8), hub_digest_received.notified())
        .await
        .expect("hub front brain must receive direct-to-back-brain report automatically");

    // Path 2: Hub uses `hub_orchestrate(action="delegate", session_mode="back_brain")` to hit specialist's back brain directly.
    let del_out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "同步委派到后脑核对数据表头".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(
        del_out.content.contains("\"session_id\":\"brain-ops\"")
            || del_out.content.contains("\"session_id\": \"brain-ops\""),
        "back_brain delegation must execute in target's brain-ops session: {}",
        del_out.content
    );
    assert!(del_out.content.contains("直达后脑委派交付完成"));

    // Crucial invariant: specialist's front brain (`main`) was NEVER interrupted by either direct work dispatch!
    assert_eq!(
        specialist_front_touched.load(Ordering::SeqCst),
        0,
        "direct-to-back-brain dispatches must NOT interrupt specialist's front-brain conversation"
    );
    assert!(
        specialist_back_sessions_seen.lock().unwrap().len() >= 2,
        "specialist's back brain must have executed both direct dispatches"
    );
}

#[tokio::test]
async fn feedback_group_closed_loop_reports_dedups_triages_dispatches_back_brain_and_auto_resolves()
{
    struct FeedbackLoopMockLlm {
        hub_triage_wakes: Arc<AtomicUsize>,
        specialist_fix_done: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl LlmClient for FeedbackLoopMockLlm {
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
            let has_tool_result = req
                .messages
                .iter()
                .rev()
                .take_while(|m| m.role != MessageRole::User)
                .any(|m| m.role == MessageRole::Tool);
            let agent_id = req.agent_id.as_deref().unwrap_or("");

            // 1. Specialist calls `report_feedback` from its front brain.
            if agent_id == "specialist-alpha" && last_user.contains("遇到表头编码 bug") {
                if !has_tool_result {
                    return Ok(CompletionResponse {
                        id: "spec-report-fb".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![
                            ToolCall {
                                id: "call_fb_real".into(),
                                name: "report_feedback".into(),
                                arguments: json!({
                                    "action": "report",
                                    "title": "导出 CSV 中文乱码",
                                    "detail": "Windows Excel 打开导出 CSV 时中文乱码，缺少 UTF-8 BOM",
                                    "category": "bug",
                                    "severity": "p1",
                                    "fingerprint": "spec:csv-utf8-bom",
                                    "project": "analytics"
                                }),
                            },
                            ToolCall {
                                id: "call_fb_dup".into(),
                                name: "report_feedback".into(),
                                arguments: json!({
                                    "action": "report",
                                    "title": "导出 CSV 中文再次乱码",
                                    "detail": "重复上报应被 0-Token 去重",
                                    "category": "bug",
                                    "severity": "p2",
                                    "fingerprint": "spec:csv-utf8-bom"
                                }),
                            },
                            ToolCall {
                                id: "call_fb_noise".into(),
                                name: "report_feedback".into(),
                                arguments: json!({
                                    "action": "report",
                                    "title": "上游 HTTP 429 Too Many Requests",
                                    "detail": "瞬时限流噪音应被拦截",
                                    "category": "bug",
                                    "severity": "p2"
                                }),
                            },
                        ],
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "spec-report-ack".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已把 CSV 乱码问题上报到问题反馈群。".into(),
                    ..Default::default()
                });
            }

            // 2. Hub back brain (`brain-ops`) triages the feedback and dispatches directly to specialist back brain.
            if agent_id == HUB_AGENT_ID && last_user.contains("统一任务中心 · 故障/优化工单分诊") {
                if !has_tool_result {
                    self.hub_triage_wakes.fetch_add(1, Ordering::SeqCst);
                    let fb_id = extract_backtick_id(last_user, "feedback_id: ").unwrap_or_default();
                    let dir_id =
                        extract_backtick_id(last_user, "[主脑调度指令 · ").unwrap_or_default();
                    return Ok(CompletionResponse {
                        id: "hub-triage-step".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![
                            ToolCall {
                                id: "call_triage".into(),
                                name: "report_feedback".into(),
                                arguments: json!({
                                    "action": "triage",
                                    "feedback_id": fb_id,
                                    "triage_level": "L3_ticket",
                                    "assigned_agent_id": "specialist-alpha",
                                    "ticket_ref": "PM-401",
                                    "dispatch_goal": "为 CSV 导出补上 UTF-8 BOM 并补充编码单测",
                                    "summary": "确认属 L3 代码缺陷，已直派数据专员后脑修复。"
                                }),
                            },
                            ToolCall {
                                id: "call_triage_dir_done".into(),
                                name: "directive_report".into(),
                                arguments: json!({
                                    "directive_id": dir_id,
                                    "status": "done",
                                    "summary": "已完成分诊并直派数据专员后脑修复。"
                                }),
                            },
                        ],
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "hub-triage-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "分诊收口完成。".into(),
                    ..Default::default()
                });
            }

            // 3. Specialist back brain (`brain-ops`) executes fix and calls `directive_report` -> auto-resolves feedback in group!
            if agent_id == "specialist-alpha" && last_user.contains("[后脑行动指令") {
                if !has_tool_result {
                    let dir_id =
                        extract_backtick_id(last_user, "[后脑行动指令 · ").unwrap_or_default();
                    self.specialist_fix_done.notify_one();
                    return Ok(CompletionResponse {
                        id: "spec-fix-report".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "call_fix_done".into(),
                            name: "directive_report".into(),
                            arguments: json!({
                                "directive_id": dir_id,
                                "status": "done",
                                "summary": "已为 CSV 导出流首部写入 UTF-8 BOM，单测全绿。",
                                "artifacts": ["src/export/csv.rs"]
                            }),
                        }],
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "spec-fix-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "修复已完成并上报。".into(),
                    ..Default::default()
                });
            }

            Ok(CompletionResponse {
                id: "fb-fallback".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let hub_triage_wakes = Arc::new(AtomicUsize::new(0));
    let specialist_fix_done = Arc::new(tokio::sync::Notify::new());
    let (_dir, runtime, _bus, app) = setup_app_with_mode(
        Arc::new(FeedbackLoopMockLlm {
            hub_triage_wakes: hub_triage_wakes.clone(),
            specialist_fix_done: specialist_fix_done.clone(),
        }),
        Some(astmora_server::autonomy::EvolutionMode::Maintainer),
    );
    runtime.set_runtime_mode(astmora_core::runtime::RuntimeMode::ConsumerApp);

    // 1. Retired 「问题与优化反馈群」 (`lgrp_feedback_triage`) must NOT be auto-seeded;
    //    feedback tickets now live natively in the Unified Task Center (`/api/tasks`).
    let groups_json = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/groups")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let groups_arr = groups_json["groups"]
        .as_array()
        .or_else(|| groups_json.as_array())
        .expect("groups array");
    assert!(
        !groups_arr
            .iter()
            .any(|g| g["id"] == "lgrp_feedback_triage"),
        "retired feedback triage group must NOT be auto-seeded: {groups_json}"
    );

    // 2. Specialist reports real bug + duplicate + 429 noise.
    let _ = runtime
        .run_turn(
            TurnRequest {
                agent_id: "specialist-alpha".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "我刚才遇到表头编码 bug，帮我上报一下".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    // 3. Wait for full chain: report -> hub/brain-ops triage -> direct to specialist/brain-ops -> auto resolve!
    tokio::time::timeout(std::time::Duration::from_secs(8), specialist_fix_done.notified())
        .await
        .expect("hub brain-ops triage must dispatch fix directly to specialist back brain");

    let mut resolved = false;
    let mut final_feedback = Value::Null;
    for _ in 0..50 {
        let fb = read_json(
            app.clone()
                .oneshot(
                    Request::builder()
                        .uri("/api/hub/feedback")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        if fb["items"]
            .as_array()
            .and_then(|arr| arr.first())
            .is_some_and(|item| item["status"] == "resolved")
        {
            resolved = true;
            final_feedback = fb;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(resolved, "feedback item must auto-resolve after specialist back-brain reports done");
    let item = &final_feedback["items"][0];
    assert_eq!(item["hit_count"], 2, "duplicate report must coalesce into hit_count=2");
    assert_eq!(item["triage_level"], "L3_ticket");
    assert_eq!(item["ticket_ref"], "PM-401");
    assert_eq!(item["assigned_agent_id"], "specialist-alpha");
    assert!(
        item["resolution_summary"]
            .as_str()
            .unwrap_or("")
            .contains("UTF-8 BOM")
    );
    assert_eq!(
        hub_triage_wakes.load(Ordering::SeqCst),
        1,
        "0-Token dedup + noise filter must ensure hub brain-ops woke up ONLY ONCE"
    );

    // 4. Verify the feedback ticket landed in the Unified Task Center (`/api/tasks`) with dedup
    //    hit_count, triage handoff step, and automatic closure timeline.
    let tasks_json = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/tasks?kind=bugfix")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let bug_task = tasks_json["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["title"].as_str().is_some_and(|s| s.contains("导出 CSV 中文乱码")))
        .expect("reported feedback must create a bugfix work_task card");
    assert_eq!(bug_task["hit_count"], 2, "duplicate report must coalesce into task hit_count=2");
    assert_eq!(bug_task["status"], "done", "bugfix task must auto-close once specialist finishes");
    assert_eq!(bug_task["owner_agent_id"], "specialist-alpha");

    let task_id = bug_task["id"].as_str().unwrap();
    let detail_json = read_json(
        app.oneshot(
            Request::builder()
                .uri(format!("/api/tasks/{task_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap(),
    )
    .await;
    let events: Vec<String> = detail_json["detail"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["message"].as_str().map(ToOwned::to_owned))
        .collect();
    assert!(
        events.iter().any(|m| m.contains("累计复发 2 次")),
        "missing dedup count event in task trail: {events:?}"
    );
    assert!(
        events.iter().any(|m| m.contains("直派") && m.contains("specialist-alpha")),
        "missing specialist handoff event in task trail: {events:?}"
    );
    assert!(
        detail_json["detail"]["task"]["summary"]
            .as_str()
            .unwrap_or("")
            .contains("src/export/csv.rs"),
        "missing closure summary on task card: {detail_json}"
    );
}

#[tokio::test]
async fn backbrain_evolution_native_patrol_proposals_inbox_and_gene_commit_e2e() {
    struct BackbrainEvolutionPatrolLlm {
        saw_native_playbook: Arc<std::sync::atomic::AtomicBool>,
        patrol_step: Arc<std::sync::atomic::AtomicUsize>,
        committed_gene_id: Arc<Mutex<Option<String>>>,
    }

    #[async_trait]
    impl LlmClient for BackbrainEvolutionPatrolLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let is_hub_patrol = req.tools.iter().any(|t| t.name == "hub_evolve");

            if !is_hub_patrol {
                // Specialist execution job for the approved proposal!
                return Ok(CompletionResponse {
                    content: "已完成预检脚本 scripts/pre_release_check.sh 并通过全部校验。".into(),
                    ..Default::default()
                });
            }

            if req.messages.iter().any(|m| {
                m.content.contains("原生后脑动态自进化与巡检")
                    && m.content.contains("减法优先于加法")
            }) {
                self.saw_native_playbook
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }

            // Capture gene_id returned from previous `apply_gene` tool output so we can link `supersedes_gene_id`.
            for msg in req.messages.iter().rev() {
                if msg.role == MessageRole::Tool {
                    if let Ok(val) = serde_json::from_str::<Value>(&msg.content) {
                        if let Some(gid) = val.get("gene_id").and_then(Value::as_str) {
                            *self.committed_gene_id.lock().unwrap() = Some(gid.to_owned());
                            break;
                        }
                    }
                }
            }

            let turn = self
                .patrol_step
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match turn {
                0 => Ok(CompletionResponse {
                    tool_calls: vec![ToolCall {
                        id: "tc-scan".into(),
                        name: "hub_evolve".into(),
                        arguments: json!({ "action": "scan_opportunities" }),
                    }],
                    ..Default::default()
                }),
                1 => Ok(CompletionResponse {
                    tool_calls: vec![ToolCall {
                        id: "tc-gene".into(),
                        name: "hub_evolve".into(),
                        arguments: json!({
                            "action": "apply_gene",
                            "action_kind": "memory_rule",
                            "target_scope": "global",
                            "title": "发布前优先跑严格校验",
                            "summary": "插件改动先执行 astmora_plugin_tool validate --strict",
                            "content_markdown": "任何插件更新前先运行 strict 校验器再重载。",
                            "reasoning": "减少运行时插件加载报错"
                        }),
                    }],
                    ..Default::default()
                }),
                2 => {
                    let temp_gid = self.committed_gene_id.lock().unwrap().clone();
                    Ok(CompletionResponse {
                        tool_calls: vec![ToolCall {
                            id: "tc-prop".into(),
                            name: "hub_evolve".into(),
                            arguments: json!({
                                "action": "submit_proposal",
                                "category": "workflow_automation",
                                "title": "增加发布前一键体检脚本",
                                "summary": "汇总单测与插件校验为单条命令",
                                "evidence_markdown": "- 巡检发现多轮会话重复手工运行相同校验组合",
                                "action_plan": "新增统一预检脚本并在文档中登记",
                                // Deliberately pass a non-existent agent_id to verify kernel resolves a real specialist!
                                "target_agent_id": "proj-astmora",
                                "expected_benefit": "每次发版节省 3 轮工具调用",
                                "risk_level": "low",
                                "supersedes_gene_id": temp_gid
                            }),
                        }],
                        ..Default::default()
                    })
                }
                3 => Ok(CompletionResponse {
                    // Deliberately DO NOT call `advance_watermarks`: kernel MUST advance watermarks
                    // deterministically when `directive_report(status="done")` runs!
                    tool_calls: vec![ToolCall {
                        id: "tc-done".into(),
                        name: "directive_report".into(),
                        arguments: json!({
                            "status": "done",
                            "summary": "后脑动态巡检完成：已沉淀 1 条临时规则基因并提交 1 条可替代它的建设建议。"
                        }),
                    }],
                    ..Default::default()
                }),
                _ => Ok(CompletionResponse {
                    content: "后脑动态进化巡检已结束。".into(),
                    ..Default::default()
                }),
            }
        }
    }

    let saw_playbook = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let llm = Arc::new(BackbrainEvolutionPatrolLlm {
        saw_native_playbook: saw_playbook.clone(),
        patrol_step: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        committed_gene_id: Arc::new(Mutex::new(None)),
    });

    // Build an app with a single unified `shared_db` (matching production) so telemetry,
    // watermarks, jobs, genes, and proposals share the same SQLite database.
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
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let caps = CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));

    let llm_hub = LlmHub::new(
        Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
        AcpRuntime::default(),
    );
    let runtime = Runtime::with_custom_client(
        llm,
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

    let app = router_with_evolution_mode(
        AppState {
            llm: llm_hub,
            runtime: runtime.clone(),
            workspace_root: dir.path().to_path_buf(),
            bus: bus.clone(),
            devices: DeviceHub::in_memory().unwrap(),
            shared_db: shared_db.clone(),
            config: ConfigStore::in_memory().unwrap(),
        },
        astmora_server::autonomy::EvolutionMode::Maintainer,
    );

    // Seed a real user correction on `intelligence-hub/main` to verify:
    // (a) Hub's own `main` conversation is NO LONGER blinded from evolution perception;
    // (b) Kernel deterministically advances `evolution_last_chat_seq` on patrol completion.
    {
        let conn = shared_db.lock().unwrap();
        conn.execute(
            "INSERT INTO chat_history (agent_id, session_id, session_kind, role, content, created_at)
             VALUES ('intelligence-hub', 'main', 'main', 'assistant', '好的我已跳过严格校验直接发布', '2026-12-23T01:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chat_history (agent_id, session_id, session_kind, role, content, created_at)
             VALUES ('intelligence-hub', 'main', 'main', 'user', '不对，记住以后一律先跑严格校验再发布，千万别跳过！', '2026-12-23T01:00:05Z')",
            [],
        )
        .unwrap();
    }

    // 1. 0-Token opportunities endpoint detects the unblinded `intelligence-hub/main` correction.
    let opp = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/autonomy/evolution/opportunities")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(opp["has_any_opportunity"], true);
    let hub_corr = opp["base_digest"]["user_corrections"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["agent_id"] == HUB_AGENT_ID);
    assert!(
        hub_corr,
        "intelligence-hub/main real user correction must be visible to evolution: {opp:?}"
    );
    let expected_chat_seq = opp["base_digest"]["max_harvested_chat_seq"]
        .as_i64()
        .unwrap();
    assert!(expected_chat_seq > 0);

    // 2. Trigger back-brain proactive patrol -> dispatches to `intelligence-hub/brain-ops`.
    let patrol = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/autonomy/evolution/patrol")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "reason": "e2e_backbrain_patrol", "force": true }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(patrol["ok"], true);
    assert_eq!(patrol["dispatched"], true);
    let directive_id = patrol["directive_id"].as_str().unwrap().to_owned();

    // Wait for `brain-ops` patrol directive to complete.
    let mut done = false;
    for _ in 0..120 {
        let list_json = read_json(
            app.clone()
                .oneshot(
                    Request::builder()
                        .uri("/api/hub/directives?limit=10")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        if list_json["items"]
            .as_array()
            .and_then(|arr| arr.iter().find(|d| d["id"] == directive_id))
            .is_some_and(|d| d["status"] == "done")
        {
            done = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    assert!(done, "back-brain evolution patrol directive must finish");
    assert!(
        saw_playbook.load(std::sync::atomic::Ordering::SeqCst),
        "native back-brain patrol prompt must include folded evolution playbook rules"
    );

    // 2b. Verify deterministic kernel watermark advancement happened WITHOUT LLM calling `advance_watermarks`!
    let wm_chat_seq: i64 = {
        let conn = shared_db.lock().unwrap();
        conn.query_row(
            "SELECT value FROM autonomy_watermarks WHERE key = 'evolution_last_chat_seq'",
            [],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
    };
    assert!(
        wm_chat_seq >= expected_chat_seq,
        "kernel must deterministically advance evolution_last_chat_seq ({wm_chat_seq} < {expected_chat_seq})"
    );

    // 3. Overview surfaces the committed gene, pending proposal (with resolved real target_agent_id), and patrol stats.
    let overview = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/autonomy/overview")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let genes = overview["active_genes"].as_array().unwrap();
    assert_eq!(genes.len(), 1, "expected 1 committed gene: {overview:?}");
    let gene_id = genes[0]["gene_id"].as_str().unwrap().to_owned();
    let proposals = overview["pending_proposals"].as_array().unwrap();
    assert_eq!(proposals.len(), 1, "expected 1 pending proposal: {overview:?}");
    let proposal_id = proposals[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(proposals[0]["category"], "workflow_automation");
    assert_eq!(
        proposals[0]["target_agent_id"], "specialist-alpha",
        "nonexistent proj-astmora must resolve to real existing specialist: {overview:?}"
    );
    assert_eq!(
        proposals[0]["supersedes_gene_id"].as_str(),
        Some(gene_id.as_str())
    );
    assert_eq!(overview["patrol"]["enabled"], true);

    // 4. Proposal submission notified Hub MainEventInbox SILENTLY (gentle companion rhythm, never interrupting).
    let loud_inbox = read_json(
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
    assert!(
        !loud_inbox["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|ev| ev["directive_id"] == proposal_id),
        "silent proposal must not appear in loud/intrusive inbox: {loud_inbox:?}"
    );
    let inbox = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/hub/inbox?include_silent=true")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let prop_event = inbox["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|ev| ev["kind"] == "decision_needed" && ev["directive_id"] == proposal_id)
        .expect("new proposal must notify Hub MainEventInbox (with include_silent=true)");
    assert_eq!(
        prop_event["severity"], "silent",
        "evolution proposals must use silent severity for non-intrusive companion delivery: {prop_event:?}"
    );

    // 5. Approving the proposal enqueues an immediate `hub_authorized` job targeting the real specialist.
    let approved = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/autonomy/proposals/{proposal_id}/approve"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({ "note": "同意实施" }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(approved["ok"], true);
    assert_eq!(approved["proposal"]["status"], "approved");
    assert_eq!(approved["job"]["source"], "hub_authorized");
    assert_eq!(approved["job"]["agent_id"], "specialist-alpha");

    // 6. Wait for the Autonomy pump to execute the job -> proposal transitions to `executed`
    //    AND the superseded temporary L1 gene is automatically retired (`rolled_back`)!
    let mut executed = false;
    for _ in 0..150 {
        let ov = read_json(
            app.clone()
                .oneshot(
                    Request::builder()
                        .uri("/api/autonomy/overview")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        if ov["recently_executed_proposals"]
            .as_array()
            .and_then(|arr| arr.iter().find(|p| p["id"] == proposal_id))
            .is_some_and(|p| p["status"] == "executed")
        {
            executed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        executed,
        "approved proposal must transition to `executed` once its linked job finishes"
    );

    // Ephemeral `job-*` hot session MUST be automatically cleaned up after execution so it
    // never accumulates as a dead child window in the UI (full transcript remains in chat_history).
    let spec_sessions = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/agent/specialist-alpha/sessions")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let leaked_job_sessions: Vec<&Value> = spec_sessions["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["id"].as_str().is_some_and(|id| id.starts_with("job-")))
        .collect();
    assert!(
        leaked_job_sessions.is_empty(),
        "completed autonomy job sessions must be auto-cleaned and never leak into active child windows: {leaked_job_sessions:?}"
    );

    let genes_after_exec = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/autonomy/genes?limit=20")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let retired_gene = genes_after_exec["genes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["gene_id"] == gene_id)
        .expect("superseded gene must exist");
    assert_eq!(
        retired_gene["status"], "rolled_back",
        "temporary L1 gene superseded by executed proposal must be auto-retired: {retired_gene:?}"
    );

    // 7. Post-delivery outcome verification closes the loop cleanly (`executed` -> `verified`).
    let verified = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/autonomy/proposals/{proposal_id}/verify"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "verified": true,
                            "note": "发版预检工具调用次数已稳定下降"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(verified["ok"], true);
    assert_eq!(verified["proposal"]["status"], "verified");
    assert!(verified["proposal"]["verified_at"].is_string());

    let final_ov = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/autonomy/overview")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert!(
        final_ov["recently_executed_proposals"]
            .as_array()
            .unwrap()
            .is_empty(),
        "verified proposal must leave unverified queue: {final_ov:?}"
    );
}

#[tokio::test]
async fn unified_work_task_multi_step_subtask_retrospective_and_api_e2e() {
    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();

    // Seed a legacy `lgrp_feedback_triage` group before boot to verify startup cleanup removes it.
    {
        let lg = astmora_server::local_groups::LocalGroupStore::open(shared_db.clone()).unwrap();
        lg.ensure_builtin_feedback_group().unwrap();
    }

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let caps = CapabilityRegistry::discover(dir.path());
    let api_llm = Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap());
    let llm_hub = LlmHub::new(api_llm.clone(), AcpRuntime::default());
    let runtime = Runtime::with_custom_client(
        api_llm,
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
    let app = router(AppState {
        llm: llm_hub,
        runtime,
        workspace_root: dir.path().to_path_buf(),
        bus,
        devices: DeviceHub::in_memory().unwrap(),
        shared_db: shared_db.clone(),
        config: ConfigStore::in_memory().unwrap(),
    });

    // 1. Legacy feedback group must be cleaned up on Task Center startup.
    let groups_json = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/groups")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let groups_arr = groups_json["groups"]
        .as_array()
        .or_else(|| groups_json.as_array())
        .unwrap();
    assert!(
        !groups_arr.iter().any(|g| g["id"] == "lgrp_feedback_triage"),
        "startup migration must delete legacy lgrp_feedback_triage group: {groups_json}"
    );

    // 2. Create a multi-step delivery task ("做一个手机商城") with distinct execution carriers.
    let created = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/tasks")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "title": "做一个手机商城",
                            "goal": "完成商品页、购物车与下单演示",
                            "kind": "delivery",
                            "steps": [
                                { "title": "需求确认", "executor_kind": "current_window" },
                                { "title": "开发商品与订单", "executor_kind": "ephemeral_window", "use_worktree": true },
                                { "title": "联调验收", "executor_kind": "delegate_agent", "target_agent_id": "intelligence-hub" }
                            ]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(created["ok"], true);
    let task_id = created["detail"]["task"]["id"].as_str().unwrap().to_owned();
    let step1_id = created["detail"]["steps"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(created["detail"]["steps"].as_array().unwrap().len(), 3);

    // 3. Complete step 1 -> task moves to running.
    let patched = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri(format!("/api/tasks/{task_id}/steps/{step1_id}"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({ "status": "done", "output_summary": "已明确技术方案" }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(patched["task"]["status"], "running");

    // 4. Add retrospective issue and spawn a follow-up improvement subtask from it.
    let retro = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/tasks/{task_id}/retrospectives"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "kind": "optimization",
                            "title": "沉淀商城脚手架模板",
                            "detail": "减少重复搭建路由与状态管理"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let ret_id = retro["retrospective"]["id"].as_str().unwrap().to_owned();

    let spawned = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/tasks/{task_id}/retrospectives/{ret_id}/spawn-task"))
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(spawned["ok"], true);
    assert_eq!(spawned["detail"]["task"]["parent_task_id"], task_id);

    // 5. Detail endpoint returns steps, children, events trail, and retrospectives together.
    let detail = read_json(
        app.oneshot(
            Request::builder()
                .uri(format!("/api/tasks/{task_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(detail["detail"]["children"].as_array().unwrap().len(), 1);
    assert_eq!(detail["detail"]["retrospectives"].as_array().unwrap().len(), 1);
    assert!(!detail["detail"]["events"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn client_mode_memory_evolution_and_feedback_group_watcher_e2e() {
    use astmora_server::autonomy::EvolutionMode;

    struct SimpleOkLlm;
    #[async_trait]
    impl LlmClient for SimpleOkLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            Ok(CompletionResponse {
                id: "simple-ok".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    // Build shared temp dir & SQLite so client and maintainer routers can share the same local
    // test Feedback Group (`lgrp_...`) cleanly offline while keeping isolated HubControl instances.
    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();

    let make_router = |mode: EvolutionMode| {
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
        let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
        let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
        let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let llm_hub = LlmHub::new(
            Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
            AcpRuntime::default(),
        );
        let runtime = Runtime::with_custom_client(
            Arc::new(SimpleOkLlm),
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
        router_with_evolution_mode(
            AppState {
                llm: llm_hub,
                runtime,
                workspace_root: dir.path().to_path_buf(),
                bus,
                devices: DeviceHub::in_memory().unwrap(),
                shared_db: shared_db.clone(),
                config: ConfigStore::in_memory().unwrap(),
            },
            mode,
        )
    };

    // 1. Client mode: verify default mode, L1 memory_rule allowed, code_job blocked.
    let client_app = make_router(EvolutionMode::Client);
    let aut = read_json(
        client_app
            .clone()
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
    assert_eq!(aut["evolution_mode"], "client");
    assert_eq!(aut["feedback_group"]["enabled"], false);

    let mem_resp = client_app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/autonomy/evolution/apply-gene")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "action": "memory_rule",
                        "target_scope": "global",
                        "title": "默认优先用 pnpm",
                        "summary": "前端项目默认使用 pnpm",
                        "content_markdown": "前端依赖安装与构建优先使用 pnpm。"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mem_resp.status(), StatusCode::OK);

    let code_resp = client_app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/autonomy/evolution/apply-gene")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "action": "code_job",
                        "title": "客户端尝试修改平台源码",
                        "content_markdown": "尝试直接修改 astmora-server 内核"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(code_resp.status(), StatusCode::BAD_REQUEST);

    // 2. Client mode with feedback_group_enabled = false: suppresses anomaly, creates 0 local bugfix tasks.
    let suppressed = read_json(
        client_app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/hub/feedback")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "title": "关闭反馈群时的异常",
                            "detail": "不应创建本地工单",
                            "category": "bug",
                            "severity": "p2",
                            "reporter_agent_id": "intelligence-hub",
                            "reporter_name": "中枢"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(suppressed["result"]["outcome"], "suppressed_client_local");

    // 3. Create a feedback group and enable the client toggle -> reports sanitized anomaly to group, STILL 0 local tasks!
    let created_grp = read_json(
        client_app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/groups")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "name": "测试反馈群",
                            "description": "跨端异常与体验反馈",
                            "group_kind": "local_chat"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let feedback_gid = created_grp["id"]
        .as_str()
        .or_else(|| created_grp["group"]["id"].as_str())
        .unwrap_or_else(|| panic!("missing feedback group id in {created_grp}"))
        .to_owned();

    let patch_client = client_app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/hub/autonomy")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "feedback_group_enabled": true,
                        "feedback_group_id": feedback_gid
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(patch_client.status(), StatusCode::OK);

    let reported = read_json(
        client_app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/hub/feedback")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "title": "插件面板加载白屏",
                            "detail": "读取 /home/alice/secret.txt 时携带 sk-secret1234567890abcd 导致渲染崩溃",
                            "category": "bug",
                            "severity": "p1",
                            "fingerprint": "fp-client-white-screen-01",
                            "reporter_agent_id": "intelligence-hub",
                            "reporter_name": "中枢"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(reported["result"]["outcome"], "reported_to_feedback_group");
    assert_eq!(reported["result"]["group_id"], feedback_gid);

    // Client must have 0 local bugfix tasks in `/api/tasks`.
    let client_tasks = read_json(
        client_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/tasks?kind=bugfix")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(client_tasks["items"].as_array().unwrap().len(), 0);

    // Verify posted message in group was sanitized (secret key & username redacted).
    let grp_msgs = read_json(
        client_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/groups/{feedback_gid}/events?limit=20"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let anomaly_event = grp_msgs["events"]
        .as_array()
        .expect("events array")
        .iter()
        .find(|e| e["body"].as_str().unwrap_or("").contains("[Astmora异常上报]"))
        .unwrap_or_else(|| panic!("expected sanitized anomaly event in group: {grp_msgs}"));
    let first_body = anomaly_event["body"].as_str().unwrap_or("");
    assert!(first_body.contains("[Astmora异常上报]"));
    assert!(!first_body.contains("sk-secret1234567890abcd"));
    assert!(!first_body.contains("/home/alice/"));
    assert!(first_body.contains("[REDACTED_KEY]"));
    assert!(first_body.contains("/home/<user>/"));

    // Client cannot invoke maintainer poll endpoint.
    let client_poll = client_app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/hub/feedback-group/poll")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(client_poll.status(), StatusCode::BAD_REQUEST);

    // Also post one real human feedback message + one trivial chatter message into the Feedback Group.
    for msg in ["好的", "导出 CSV 报表时中文表头在 Excel 下乱码，希望尽快修一下"] {
        let r = client_app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/groups/{feedback_gid}/events"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                    json!({ "kind": "message", "body": msg }).to_string(),
                ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
    }

    // 4. Maintainer mode (superset): configure the same Feedback Group and run poll -> creates `/tasks` bugfix card!
    // Clear the client's local feedback dedup row on the shared test DB so maintainer sees it as fresh.
    {
        let conn = shared_db.lock().unwrap();
        let _ = conn.execute("DELETE FROM feedback_triage_records", []);
    }
    let maintainer_app = make_router(EvolutionMode::Maintainer);
    let patch_maint = maintainer_app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/hub/autonomy")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "feedback_group_enabled": true,
                        "feedback_group_id": feedback_gid,
                        "feedback_group_poll_mins": 5
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(patch_maint.status(), StatusCode::OK);

    let poll_res = read_json(
        maintainer_app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/hub/feedback-group/poll")
                    .header("content-type", "application/json")
                    .body(Body::from(json!({ "force": true }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(poll_res["ok"], true);
    assert_eq!(poll_res["anomaly_tickets_created"], 1);
    assert_eq!(poll_res["human_feedback_count"], 1);
    assert!(poll_res["watcher_directive_id"].as_str().is_some());

    // Verify `/api/tasks?kind=bugfix` now contains the ticket created from the client's Feedback Group anomaly!
    let maint_tasks = read_json(
        maintainer_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/tasks?kind=bugfix")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let items = maint_tasks["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["title"], "插件面板加载白屏");

    // Second poll scans 0 new messages thanks to cursor watermark!
    let poll_again = read_json(
        maintainer_app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/hub/feedback-group/poll")
                    .header("content-type", "application/json")
                    .body(Body::from(json!({ "force": true }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(poll_again["scanned"], 0);
    assert_eq!(poll_again["anomaly_tickets_created"], 0);
}

#[tokio::test]
async fn evolve_dev_hub_guardian_review_and_human_main_gate_e2e() {
    use astmora_core::runtime::EVOLVE_DEV_BRANCH;
    use std::process::Command;

    struct HubDevReviewMockLlm {
        target_task_id: Arc<Mutex<String>>,
        target_wt_id: Arc<Mutex<String>>,
        hub_saw_diff: Arc<AtomicUsize>,
        specialist_merge_rejected: Arc<Mutex<Option<String>>>,
        hub_merge_done: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl LlmClient for HubDevReviewMockLlm {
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
            let last_tool = req
                .messages
                .iter()
                .rev()
                .take_while(|m| m.role != MessageRole::User)
                .find(|m| m.role == MessageRole::Tool)
                .map(|m| m.content.clone());
            let agent_id = req.agent_id.as_deref().unwrap_or("");

            // Non-hub specialist attempts unauthorized `work_task(action="merge_to_dev")` -> must fail!
            if agent_id == "specialist-alpha" && last_user.contains("尝试越权合入开发分支") {
                if let Some(tool_out) = last_tool {
                    *self.specialist_merge_rejected.lock().unwrap() = Some(tool_out);
                    return Ok(CompletionResponse {
                        id: "spec-reject-done".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "合入被权限护栏拒绝".into(),
                        ..Default::default()
                    });
                }
                let tid = self.target_task_id.lock().unwrap().clone();
                let wid = self.target_wt_id.lock().unwrap().clone();
                return Ok(CompletionResponse {
                    id: "spec-try-merge-dev".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "call_spec_illegal_merge".into(),
                        name: "work_task".into(),
                        arguments: json!({
                            "action": "merge_to_dev",
                            "task_id": tid,
                            "worktree_id": wid,
                            "summary": "试图越权合入"
                        }),
                    }],
                    ..Default::default()
                });
            }

            // Hub back brain (`brain-ops`) receives `evolve_dev_review` directive, inspects diff, and approves `merge_to_dev`!
            if agent_id == HUB_AGENT_ID && last_user.contains("智能中枢拍板审查") {
                if last_user.contains("fix_closed_loop.rs") {
                    self.hub_saw_diff.fetch_add(1, Ordering::SeqCst);
                }
                if last_tool.is_none() {
                    let tid = self.target_task_id.lock().unwrap().clone();
                    let wid = self.target_wt_id.lock().unwrap().clone();
                    let dir_id = extract_backtick_id(last_user, "[主脑调度指令 · ")
                        .or_else(|| extract_backtick_id(last_user, "[后脑行动指令 · "))
                        .unwrap_or_default();
                    let mut calls = vec![ToolCall {
                        id: "call_hub_merge_dev".into(),
                        name: "work_task".into(),
                        arguments: json!({
                            "action": "merge_to_dev",
                            "task_id": tid,
                            "worktree_id": wid,
                            "summary": "Diff 干净、紧扣任务目标，批准合入 astmora/evolve-dev"
                        }),
                    }];
                    if !dir_id.is_empty() {
                        calls.push(ToolCall {
                            id: "call_hub_review_report".into(),
                            name: "directive_report".into(),
                            arguments: json!({
                                "directive_id": dir_id,
                                "status": "done",
                                "summary": "已完成代码审查并合入本地开发分支 astmora/evolve-dev"
                            }),
                        });
                    }
                    return Ok(CompletionResponse {
                        id: "hub-review-approve".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: calls,
                        ..Default::default()
                    });
                }
                self.hub_merge_done.notify_one();
                return Ok(CompletionResponse {
                    id: "hub-review-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已拍板合入本地开发分支。".into(),
                    ..Default::default()
                });
            }

            Ok(CompletionResponse {
                id: "dev-loop-fallback".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let target_task_id = Arc::new(Mutex::new(String::new()));
    let target_wt_id = Arc::new(Mutex::new(String::new()));
    let hub_saw_diff = Arc::new(AtomicUsize::new(0));
    let specialist_merge_rejected = Arc::new(Mutex::new(None));
    let hub_merge_done = Arc::new(tokio::sync::Notify::new());

    let (dir, runtime, _bus, app) = setup_app_with_mode(
        Arc::new(HubDevReviewMockLlm {
            target_task_id: target_task_id.clone(),
            target_wt_id: target_wt_id.clone(),
            hub_saw_diff: hub_saw_diff.clone(),
            specialist_merge_rejected: specialist_merge_rejected.clone(),
            hub_merge_done: hub_merge_done.clone(),
        }),
        Some(astmora_server::autonomy::EvolutionMode::Maintainer),
    );
    runtime.set_runtime_mode(astmora_core::runtime::RuntimeMode::ConsumerApp);

    // 1. Initialize a real Git repo in a subdirectory with dirty WIP on `main`!
    let repo_dir = dir.path().join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    let run_git = |args: &[&str]| {
        let st = Command::new("git")
            .args(args)
            .current_dir(&repo_dir)
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?} failed");
    };
    run_git(&["init", "-q", "-b", "main"]);
    run_git(&["config", "user.email", "dev@astmora.local"]);
    run_git(&["config", "user.name", "Astmora Dev"]);
    std::fs::write(repo_dir.join("lib.rs"), "pub fn base() -> i32 { 1 }\n").unwrap();
    run_git(&["add", "lib.rs"]);
    run_git(&["commit", "-q", "-m", "initial commit"]);
    // Simulate realistic dirty human WIP sitting on `main`!
    std::fs::write(repo_dir.join("dirty_human_wip.txt"), "do not touch\n").unwrap();

    // 2. Create an evolution task card + isolated fork worktree targeting `astmora/evolve-dev`.
    let created = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/tasks")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "title": "补全本地开发分支自进化闭环",
                            "goal": "在独立分支实现 fix_closed_loop.rs 并由中枢拍板合入 evolve-dev",
                            "kind": "evolution",
                            "work_dir": repo_dir.to_string_lossy(),
                            "steps": [{
                                "title": "编写 fix_closed_loop.rs",
                                "executor_kind": "ephemeral_window",
                                "target_agent_id": HUB_AGENT_ID,
                                "use_worktree": true
                            }]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let task_id = created["detail"]["task"]["id"].as_str().unwrap().to_owned();
    let step_id = created["detail"]["steps"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let wt = runtime
        .worktrees()
        .create_from_ref(
            &repo_dir,
            HUB_AGENT_ID,
            "fork-evo-e2e",
            "补全本地开发分支自进化闭环",
            Some(EVOLVE_DEV_BRANCH),
        )
        .unwrap();
    std::fs::write(
        wt.path.join("fix_closed_loop.rs"),
        "pub fn closed_loop() -> bool { true }\n",
    )
    .unwrap();
    runtime.worktrees().finalize_after_fork("fork-evo-e2e").unwrap();

    let patch_step = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/tasks/{task_id}/steps/{step_id}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "status": "review",
                        "bound_worktree_id": wt.id
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(patch_step.status(), StatusCode::OK);

    *target_task_id.lock().unwrap() = task_id.clone();
    *target_wt_id.lock().unwrap() = wt.id.clone();

    // 3. Guard test: non-hub specialist calling `work_task(action="merge_to_dev")` MUST be rejected!
    let _ = runtime
        .run_turn(
            TurnRequest {
                agent_id: "specialist-alpha".into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "尝试越权合入开发分支".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    let rej = specialist_merge_rejected
        .lock()
        .unwrap()
        .clone()
        .expect("specialist tool output must be captured");
    assert!(
        rej.contains("仅智能中枢") || rej.contains("\"ok\":false") || rej.contains("仅官方研发机"),
        "non-hub specialist must be blocked from merge_to_dev: {rej}"
    );

    // 4. Trigger Hub Guardian Review -> Hub `brain-ops` inspects diff and calls `work_task(action="merge_to_dev")`!
    let req_rev = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/api/tasks/{task_id}/worktrees/{}/request-hub-review",
                        wt.id
                    ))
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(req_rev["ok"], true);
    assert_eq!(req_rev["dev_branch"], EVOLVE_DEV_BRANCH);

    tokio::time::timeout(std::time::Duration::from_secs(8), hub_merge_done.notified())
        .await
        .expect("hub brain-ops must review and execute merge_to_dev automatically");

    // Wait briefly for task status to settle to `done`.
    let mut final_status = String::new();
    for _ in 0..40 {
        let d = read_json(
            app.clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("/api/tasks/{task_id}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        final_status = d["detail"]["task"]["status"]
            .as_str()
            .unwrap_or("")
            .to_owned();
        if final_status == "done" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(final_status, "done", "task must auto-close after Hub merge_to_dev");
    assert!(
        hub_saw_diff.load(Ordering::SeqCst) >= 1,
        "Hub review prompt must include diff of fix_closed_loop.rs"
    );

    // 5. Critical safety invariant: `main` was NEVER modified and dirty human WIP is intact!
    assert!(!repo_dir.join("fix_closed_loop.rs").exists());
    assert_eq!(
        std::fs::read_to_string(repo_dir.join("dirty_human_wip.txt")).unwrap(),
        "do not touch\n"
    );

    // 6. Inspect `/api/tasks/dev-branch/status` and `/api/tasks/dev-branch/diff`.
    let repo_q = repo_dir.to_string_lossy().to_string();
    let dev_st = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/tasks/dev-branch/status?repo_dir={repo_q}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(dev_st["ok"], true);
    assert_eq!(dev_st["evolution_mode"], "maintainer");
    assert_eq!(dev_st["status"]["dev_branch"], EVOLVE_DEV_BRANCH);
    assert!(dev_st["status"]["ahead_count"].as_u64().unwrap_or(0) >= 1);
    assert!(dev_st["status"]["main_dirty_files"].as_u64().unwrap_or(0) >= 1);
    let dev_diff = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/tasks/dev-branch/diff?repo_dir={repo_q}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(dev_diff["ok"], true);
    assert!(dev_diff["files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["path"] == "fix_closed_loop.rs"));

    // 7. Human-only gate: clean up WIP and approve promoting `astmora/evolve-dev` into `main`!
    let _ = std::fs::remove_file(repo_dir.join("dirty_human_wip.txt"));
    let promote = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/tasks/dev-branch/merge-main")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "repo_dir": repo_q, "squash": false }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(promote["ok"], true);
    assert!(repo_dir.join("fix_closed_loop.rs").is_file());

    let dev_st_after = read_json(
        app.oneshot(
            Request::builder()
                .uri(format!("/api/tasks/dev-branch/status?repo_dir={repo_q}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(dev_st_after["status"]["ahead_count"], 0);
}
