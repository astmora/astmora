//! 统一项目看板任务端到端回归：
//! 覆盖 `/api/projects/tasks*` 全局任务 CRUD、`kind` 标准化（空种类/`问题` → `problem`，存量 `bug` 保留）、
//! `workflow_status` ↔ 看板列表同步、关系动作（`relate`）真实 `actor` 审计、`/api/runtime/overview` & `/api/runtime/tasks/{id}`、
//! 以及移除 `/api/work-issues` 返回 404。

use std::{path::PathBuf, sync::Arc};

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use serde_json::{json, Value};
use tempfile::tempdir;
use tower::util::ServiceExt;

use astmora_server::{
    bus::AttentionBus,
    capability::CapabilityRegistry,
    devices::DeviceHub,
    domain::{open_shared_sqlite, AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
    http::{router, AppState},
    llm::{AcpRuntime, ApiLlmClient, LlmHub, LlmStore},
    memory::MemoryStore,
    projects::ProjectStore,
    runtime::{CompactPolicy, Runtime},
};

fn test_app() -> (axum::Router, tempfile::TempDir) {
    let tmp = tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&ws).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let shared = open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::from_shared(shared.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared.clone()).unwrap();
    let projects = ProjectStore::from_shared(shared, None).unwrap();

    let core_caps =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../astmora-core/capabilities");
    let caps = CapabilityRegistry::new(&core_caps);
    let api_client = Arc::new(ApiLlmClient::from_env(LlmStore::open_in_memory().ok()).unwrap());
    let runtime = Runtime::with_custom_client(
        api_client.clone(),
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
    let llm = LlmHub::new(api_client, AcpRuntime::default());
    let app = router(AppState {
        llm,
        runtime,
        workspace_root: ws,
        bus,
        devices,
        projects,
        config: astmora_server::config::ConfigStore::in_memory().unwrap(),
    });
    (app, tmp)
}

async fn call(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let builder = Request::builder().method(method).uri(uri);
    let req = match body {
        Some(payload) => builder
            .header("content-type", "application/json")
            .body(Body::from(payload.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

async fn create(app: &axum::Router, kind: &str, title: &str) -> Value {
    let (status, resp) = call(
        app,
        "POST",
        "/api/projects/tasks",
        Some(json!({
            "kind": kind,
            "title": title,
            "description": "## 现象\nproblem 种类端到端夹具",
            "project": "projects/astmora",
            "source": "e2e-fixture",
            // 不存在的 agent：避免触发真实交接唤醒
            "handler": "e2e-fixture-bot",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "create failed: {resp}");
    assert_eq!(resp["ok"], true);
    resp["task"].clone()
}

fn seqs(body: &Value) -> Vec<i64> {
    let mut out: Vec<i64> = body["tasks"]
        .as_array()
        .expect("tasks array")
        .iter()
        .map(|i| i["seq"].as_i64().expect("seq"))
        .collect();
    out.sort();
    out
}

#[tokio::test]
async fn problem_kind_end_to_end_create_filter_retype_and_close() {
    let (app, _tmp) = test_app();

    // 旧路由已清理（无向后兼容）
    let (legacy_st, _) = call(&app, "GET", "/api/work-issues", None).await;
    assert_eq!(legacy_st, StatusCode::NOT_FOUND);

    // 1. 创建：空种类与中文别名都落到 problem，存量 bug 原样保留
    let empty_kind = create(&app, "", "空种类默认问题").await;
    let alias_kind = create(&app, "问题", "中文别名问题").await;
    let legacy_bug = create(&app, "bug", "存量缺陷").await;
    let requirement = create(&app, "requirement", "需求").await;
    let legacy_feature = create(&app, "feature", "存量功能").await;
    let optimization = create(&app, "optimization", "优化").await;
    let unknown = create(&app, "chore", "未知种类").await;

    assert_eq!(empty_kind["kind"], "problem");
    assert_eq!(alias_kind["kind"], "problem");
    assert_eq!(legacy_bug["kind"], "bug");
    assert_eq!(unknown["kind"], "chore");
    let problem_seq = empty_kind["seq"].as_i64().unwrap();
    let alias_seq = alias_kind["seq"].as_i64().unwrap();
    let bug_seq = legacy_bug["seq"].as_i64().unwrap();
    let req_seq = requirement["seq"].as_i64().unwrap();
    let feature_seq = legacy_feature["seq"].as_i64().unwrap();
    let opt_seq = optimization["seq"].as_i64().unwrap();
    let unknown_seq = unknown["seq"].as_i64().unwrap();

    // 2. 筛选：problem 桶 = problem + 存量 bug
    let (_, body) = call(
        &app,
        "GET",
        "/api/projects/tasks?kind=problem&limit=200",
        None,
    )
    .await;
    let mut expected_problem = vec![problem_seq, alias_seq, bug_seq];
    expected_problem.sort();
    assert_eq!(seqs(&body), expected_problem, "problem 桶漏了存量 bug");

    let (_, body) = call(
        &app,
        "GET",
        "/api/projects/tasks?kind=requirement&limit=200",
        None,
    )
    .await;
    let mut expected_req = vec![req_seq, feature_seq];
    expected_req.sort();
    assert_eq!(seqs(&body), expected_req);

    let (_, body) = call(
        &app,
        "GET",
        "/api/projects/tasks?kind=optimization&limit=200",
        None,
    )
    .await;
    assert_eq!(seqs(&body), vec![opt_seq]);

    let (_, body) = call(
        &app,
        "GET",
        "/api/projects/tasks?kind=other&limit=200",
        None,
    )
    .await;
    assert_eq!(seqs(&body), vec![unknown_seq]);

    let (_, body) = call(&app, "GET", "/api/projects/tasks?kind=bug&limit=200", None).await;
    assert_eq!(seqs(&body), vec![bug_seq]);

    // 3. 改种类：存量 bug 归入问题后，problem 桶必须能查到
    let (status, patched) = call(
        &app,
        "PUT",
        &format!("/api/projects/tasks/{bug_seq}"),
        Some(json!({ "kind": "问题", "actor": "e2e-fixture" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["kind"], "problem");

    let (_, body) = call(
        &app,
        "GET",
        "/api/projects/tasks?kind=problem&limit=200",
        None,
    )
    .await;
    assert!(seqs(&body).contains(&bug_seq), "改种类后 problem 桶查不到");
    let (_, body) = call(&app, "GET", "/api/projects/tasks?kind=bug&limit=200", None).await;
    assert!(seqs(&body).is_empty(), "改种类后 bug 精确筛选仍有残留");

    // 4. 状态流转：收口后仍在 closed + problem 桶里，重开后回到 active
    let (status, close_resp) = call(
        &app,
        "POST",
        &format!("/api/projects/tasks/{problem_seq}/relate"),
        Some(json!({ "action": "close", "note": "复测通过" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{close_resp}");
    assert_eq!(close_resp["task"]["workflow_status"], "done");
    assert_eq!(close_resp["task"]["kind"], "problem");
    assert_eq!(close_resp["task"]["completed"], true);

    let (_, body) = call(
        &app,
        "GET",
        "/api/projects/tasks?kind=problem&status=closed&limit=200",
        None,
    )
    .await;
    assert_eq!(seqs(&body), vec![problem_seq]);

    let (_, reopen_resp) = call(
        &app,
        "POST",
        &format!("/api/projects/tasks/{problem_seq}/relate"),
        Some(json!({ "action": "reopen" })),
    )
    .await;
    assert_eq!(reopen_resp["task"]["workflow_status"], "open");
    assert_eq!(reopen_resp["task"]["completed"], false);
    assert_eq!(reopen_resp["task"]["kind"], "problem");

    // 5. 事件流留痕：创建 / 收口 / 重开都要有记录
    let (_, detail) = call(
        &app,
        "GET",
        &format!("/api/projects/tasks/{problem_seq}"),
        None,
    )
    .await;
    let verbs: Vec<String> = detail["events"]
        .as_array()
        .expect("events")
        .iter()
        .map(|e| e["verb"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert!(verbs.iter().any(|v| v == "opened"), "{verbs:?}");
    assert!(verbs.iter().any(|v| v == "done"), "{verbs:?}");
    assert!(verbs.iter().any(|v| v == "reopened"), "{verbs:?}");

    // 6. 不传 kind 时不过滤任何条目
    let (_, body) = call(&app, "GET", "/api/projects/tasks?limit=200", None).await;
    assert_eq!(seqs(&body).len(), 7);
}

#[tokio::test]
async fn relate_action_events_record_the_real_actor() {
    let (app, _tmp) = test_app();
    let blocker = create(&app, "problem", "阻塞源").await;
    let item = create(&app, "problem", "被挡").await;
    let blocker_seq = blocker["seq"].as_i64().unwrap();
    let item_seq = item["seq"].as_i64().unwrap();

    let latest_event = |detail: &Value| -> Value {
        detail["events"]
            .as_array()
            .expect("events")
            .last()
            .cloned()
            .expect("at least one event")
    };

    // 1. Agent 显式声明执行者
    let (status, blocked_resp) = call(
        &app,
        "POST",
        &format!("/api/projects/tasks/{item_seq}/relate"),
        Some(json!({
            "action": "block",
            "related_seq": blocker_seq,
            "note": "agent block",
            "actor": "proj-astmora",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{blocked_resp}");
    assert_eq!(blocked_resp["task"]["workflow_status"], "blocked");

    let (_, detail) = call(
        &app,
        "GET",
        &format!("/api/projects/tasks/{item_seq}"),
        None,
    )
    .await;
    let ev = latest_event(&detail);
    assert_eq!(ev["verb"], "blocked");
    assert_eq!(ev["actor"], "proj-astmora", "Agent 操作被误记为用户操作");
    assert_eq!(ev["related_seq"], blocker_seq);

    // 2. 不传 actor 仍为 `user`
    let (status, unblocked_resp) = call(
        &app,
        "POST",
        &format!("/api/projects/tasks/{item_seq}/relate"),
        Some(json!({ "action": "unblock", "note": "页面解除" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{unblocked_resp}");
    let (_, detail) = call(
        &app,
        "GET",
        &format!("/api/projects/tasks/{item_seq}"),
        None,
    )
    .await;
    let ev = latest_event(&detail);
    assert_eq!(ev["verb"], "unblocked");
    assert_eq!(ev["actor"], "user");
}

#[tokio::test]
async fn runtime_overview_and_task_runtime_endpoints_return_flow_metadata() {
    let (app, _tmp) = test_app();
    let created = create(&app, "bug", "Android 端问题看板黑屏回归").await;
    let task_seq = created["seq"].as_i64().unwrap();
    let task_id = created["id"].as_str().unwrap().to_owned();

    let (st, overview) = call(&app, "GET", "/api/runtime/overview", None).await;
    assert_eq!(st, StatusCode::OK, "overview failed: {overview}");
    assert_eq!(overview["ok"], true);
    assert!(overview["runtime"]["pid"].is_number());
    assert!(overview["autonomy"]["watchdog_interval_secs"].is_number());
    assert!(overview["projects"].is_array());
    assert!(overview["live_runs"].is_array());
    assert!(overview["agents"].is_array());
    assert!(overview["llm_health"]["models"].is_array());
    assert!(overview["triad"]["recent_runs"].is_array());
    assert!(overview["activity_feed"].is_array());
    let issue_meta = &overview["issue_runtime"][task_seq.to_string()];
    assert_eq!(issue_meta["lane"], "android");
    assert_eq!(issue_meta["active"], false);
    assert_eq!(issue_meta["task_id"], task_id);

    let (st_traces, st_body) = call(
        &app,
        "GET",
        "/api/runtime/session-traces?agent_id=main&session_id=main",
        None,
    )
    .await;
    assert_eq!(
        st_traces,
        StatusCode::OK,
        "session traces failed: {st_body}"
    );
    assert_eq!(st_body["ok"], true);
    assert!(st_body["traces"].is_array());

    let (st_bad, _) = call(
        &app,
        "GET",
        "/api/runtime/session-traces?agent_id=&session_id=",
        None,
    )
    .await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);

    let (st2, rt) = call(&app, "GET", &format!("/api/runtime/tasks/{task_id}"), None).await;
    assert_eq!(st2, StatusCode::OK, "task runtime failed: {rt}");
    assert_eq!(rt["ok"], true);
    assert_eq!(rt["task_id"], task_id);
    assert_eq!(rt["seq"], task_seq);
    assert_eq!(rt["lane"], "android");
    assert!(rt["sessions"].is_array());
    assert!(rt["traces"].is_array());

    let (st404, _) = call(&app, "GET", "/api/runtime/tasks/999999", None).await;
    assert_eq!(st404, StatusCode::NOT_FOUND);
}
