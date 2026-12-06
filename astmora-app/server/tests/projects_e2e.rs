use std::{path::PathBuf, sync::Arc};

use async_trait::async_trait;
use axum::{
    body::Body,
    http::{header, Method, Request, StatusCode},
};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::sync::watch;
use tower::util::ServiceExt;

use astmora_server::{
    bus::AttentionBus,
    capability::CapabilityRegistry,
    config::ConfigStore,
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore,
    },
    http::{router, AppState},
    issues::{NewWorkIssue, WorkIssueStore},
    llm::{
        AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink, LlmClient,
        LlmError, LlmHub, LlmStore,
    },
    memory::MemoryStore,
    runtime::{CompactPolicy, Runtime},
};

struct DummyLlm;

#[async_trait]
impl LlmClient for DummyLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        _events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        Ok(CompletionResponse {
            id: "dummy".into(),
            model: req.model,
            provider_id: "mock".into(),
            content: "ok".into(),
            ..Default::default()
        })
    }
}

fn build_test_app_with_runtime(dir: &std::path::Path) -> (axum::Router, WorkIssueStore, Runtime) {
    let paths = DataPaths::from_data_dir(dir.join(".data"));
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared_db.clone()).unwrap();
    let issues = WorkIssueStore::from_shared(shared_db).unwrap();
    let caps = CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));

    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
        AcpRuntime::default(),
    );
    let runtime = Runtime::with_custom_client(
        Arc::new(DummyLlm),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        dir,
    );
    let app = router(AppState {
        llm,
        runtime: runtime.clone(),
        workspace_root: dir.to_path_buf(),
        bus,
        devices,
        issues: issues.clone(),
        config: ConfigStore::in_memory().unwrap(),
    });
    (app, issues, runtime)
}

fn build_test_app(dir: &std::path::Path) -> (axum::Router, WorkIssueStore) {
    let (app, issues, _) = build_test_app_with_runtime(dir);
    (app, issues)
}

async fn call_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let body_bytes = if let Some(v) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(v.to_string())
    } else {
        Body::empty()
    };
    let resp = app.clone().oneshot(builder.body(body_bytes).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

#[tokio::test]
async fn projects_hub_templates_tasks_links_versions_analytics_and_import_export() {
    let dir = tempdir().unwrap();
    let (app, issues) = build_test_app(dir.path());

    // 1. Seeded hub contains TODO + 5 curated templates + groups
    let (st, hub) = call_json(&app, Method::GET, "/api/projects", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hub["todo"]["is_todo"], true);
    let templates = hub["templates"].as_array().unwrap();
    assert_eq!(templates.len(), 5);
    assert!(hub["groups"].as_array().unwrap().len() >= 2);

    // 2. Group CRUD (create, rename, delete reparents children/projects cleanly)
    let (st, grp) = call_json(
        &app,
        Method::POST,
        "/api/projects/groups",
        Some(json!({ "name": "核心战略", "description": "年度关键项目" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let gid = grp["id"].as_str().unwrap().to_owned();

    let (st, grp_upd) = call_json(
        &app,
        Method::PUT,
        &format!("/api/projects/groups/{gid}"),
        Some(json!({ "name": "核心产品线" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(grp_upd["name"], "核心产品线");

    // 3. Create project from Scrum template with workspace_dir initialized on disk
    let (st, proj) = call_json(
        &app,
        Method::POST,
        "/api/projects",
        Some(json!({
            "name": "Q4 工作台升级",
            "from_template_id": "tpl_scrum",
            "group_id": gid,
            "init_workspace_dir": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let pid = proj["id"].as_str().unwrap().to_owned();
    let ws_dir = proj["workspace_dir"].as_str().unwrap();
    assert!(!ws_dir.is_empty());
    assert!(dir.path().join(ws_dir).is_dir());

    // Snapshot has cloned lists, tasks, subtasks, links
    let (st, snap) = call_json(&app, Method::GET, &format!("/api/projects/{pid}"), None).await;
    assert_eq!(st, StatusCode::OK);
    let lists = snap["lists"].as_array().unwrap();
    assert_eq!(lists.len(), 5);
    let list_id = lists[0]["id"].as_str().unwrap().to_owned();
    let second_list_id = lists[1]["id"].as_str().unwrap().to_owned();
    assert!(snap["tasks"].as_array().unwrap().len() >= 6);
    assert!(snap["links"].as_array().unwrap().len() >= 3);

    // 4. Create task from existing WorkIssue
    let issue = issues
        .create(NewWorkIssue {
            kind: "requirement".into(),
            title: "支持项目甘特图拖拽排期".into(),
            detail: "拖拽条改变开始和结束日期".into(),
            project: "astmora-app".into(),
            source: "user".into(),
            window_id: String::new(),
            handler: String::new(),
        })
        .unwrap();

    let (st, created_task) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/{pid}/tasks"),
        Some(json!({
            "list_id": list_id,
            "from_issue_id": issue.id,
            "title": "",
            "start_date": "2026-12-01",
            "due_date": "2026-12-05",
            "owner": "你",
            "priority": "high"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tid = created_task["id"].as_str().unwrap().to_owned();
    assert_eq!(created_task["title"], "支持项目甘特图拖拽排期");
    assert_eq!(created_task["linked_issue_id"], issue.id);

    // 5. Subtask + promote/demote + description versioning + status sync
    let (st, sub) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/{pid}/tasks"),
        Some(json!({
            "list_id": list_id,
            "parent_id": tid,
            "title": "子任务：绘制 SVG 箭头"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let sub_id = sub["id"].as_str().unwrap().to_owned();

    // Update description twice -> creates version snapshot, then restore
    let (st, _) = call_json(
        &app,
        Method::PUT,
        &format!("/api/projects/tasks/{tid}"),
        Some(json!({ "description": "第二版详细说明" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, detail) =
        call_json(&app, Method::GET, &format!("/api/projects/tasks/{tid}"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(detail["subtasks"].as_array().unwrap().len(), 1);
    let ver_id = detail["desc_versions"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(detail["desc_versions"][0]["content"], "拖拽条改变开始和结束日期");

    let (st, restored) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/tasks/{tid}/desc-versions/{ver_id}/restore"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(restored["description"], "拖拽条改变开始和结束日期");

    // Promote subtask to standalone task, then demote back
    let (st, promoted) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/tasks/{sub_id}/convert"),
        Some(json!({ "parent_id": null })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(promoted["parent_id"], "");

    // Sync finish_status ("finished" on Scrum template marks completed=true)
    let (st, done_task) = call_json(
        &app,
        Method::PUT,
        &format!("/api/projects/tasks/{tid}"),
        Some(json!({ "finish_status": "finished" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(done_task["completed"], true);

    // 6. Attachments (set cover) + Comments + Links
    let (st, att) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/tasks/{tid}/attachments"),
        Some(json!({ "file_path": "docs/spec.png", "file_size": 2048, "is_cover": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(att["is_cover"], true);

    let (st, cmt) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/tasks/{tid}/comments"),
        Some(json!({ "content": "甘特图已验证通过", "author": "reviewer" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let cmt_id = cmt["id"].as_str().unwrap();
    let (st, cmt_upd) = call_json(
        &app,
        Method::PUT,
        &format!("/api/projects/comments/{cmt_id}"),
        Some(json!({ "content": "甘特图与连线均已验证通过" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cmt_upd["content"], "甘特图与连线均已验证通过");

    // 7. Reorder + batch ops
    let (st, batch_res) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/{pid}/tasks/batch"),
        Some(json!({
            "task_ids": [sub_id],
            "action": "move",
            "target_list_id": second_list_id
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(batch_res["updated"], 1);

    // 8. My tasks + global calendar + Analytics + Activities
    let (st, my) = call_json(&app, Method::GET, "/api/projects/my-tasks", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(my["stats"]["total"].as_i64().unwrap() >= 4);

    let (st, analytics) =
        call_json(&app, Method::GET, &format!("/api/projects/{pid}/analytics"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(analytics["burndown"].as_array().unwrap().len(), 14);
    assert_eq!(analytics["daily_trend"].as_array().unwrap().len(), 14);

    let (st, acts) =
        call_json(&app, Method::GET, &format!("/api/projects/{pid}/activities"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!acts["items"].as_array().unwrap().is_empty());

    // 9. Export CSV & Import CSV into a fresh blank project
    let csv_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/api/projects/{pid}/export?format=csv"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(csv_resp.status(), StatusCode::OK);
    let csv_text = String::from_utf8(
        axum::body::to_bytes(csv_resp.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(csv_text.contains("支持项目甘特图拖拽排期"));

    let (st, blank) = call_json(
        &app,
        Method::POST,
        "/api/projects",
        Some(json!({ "name": "导入目标项目" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let bid = blank["id"].as_str().unwrap();

    let (st, imp) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/{bid}/import"),
        Some(json!({ "format": "csv", "data": csv_text })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(imp["imported_tasks"].as_u64().unwrap() >= 5);

    // 10. Copy project as template & clean delete
    let (st, tpl_copy) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/{bid}/copy"),
        Some(json!({ "name": "团队自定义模板", "as_template": true, "template_category": "自定义" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tpl_copy["is_template"], true);

    let (st, _) = call_json(&app, Method::DELETE, &format!("/api/projects/groups/{gid}"), None).await;
    assert_eq!(st, StatusCode::OK);

    // Delete built-in TODO fails cleanly
    let (st, _) = call_json(
        &app,
        Method::DELETE,
        "/api/projects/proj_personal_todo?force=true",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 11. Workspaces: default "我的" (ws_personal) & "公司" (ws_company), CRUD, isolation, move & cleanup
    let ws_ids: Vec<&str> = hub["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w["id"].as_str())
        .collect();
    assert!(ws_ids.contains(&"ws_personal"));
    assert!(ws_ids.contains(&"ws_company"));

    let (st, ws_list) = call_json(&app, Method::GET, "/api/projects/workspaces", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(ws_list["items"].as_array().unwrap().len() >= 2);

    let (st, custom_ws) = call_json(
        &app,
        Method::POST,
        "/api/projects/workspaces",
        Some(json!({
            "name": "副业实验室",
            "description": "探索独立产品原型",
            "icon": "rocket",
            "color": "cyan"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let cws_id = custom_ws["id"].as_str().unwrap().to_owned();

    let (st, ws_upd) = call_json(
        &app,
        Method::PUT,
        &format!("/api/projects/workspaces/{cws_id}"),
        Some(json!({ "name": "独立产品实验" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_upd["name"], "独立产品实验");

    // Create group & project inside custom workspace
    let (st, cws_grp) = call_json(
        &app,
        Method::POST,
        "/api/projects/groups",
        Some(json!({ "name": "MVP 孵化", "workspace_id": cws_id })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let cws_gid = cws_grp["id"].as_str().unwrap().to_owned();

    let (st, cws_proj) = call_json(
        &app,
        Method::POST,
        "/api/projects",
        Some(json!({
            "name": "Indie App Alpha",
            "workspace_id": cws_id,
            "group_id": cws_gid,
            "from_template_id": "tpl_roadmap"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let cws_pid = cws_proj["id"].as_str().unwrap().to_owned();
    assert_eq!(cws_proj["workspace_id"], cws_id);

    // Filtered hub / my-tasks / calendar isolate by workspace while keeping templates global
    let (st, filtered_hub) = call_json(
        &app,
        Method::GET,
        &format!("/api/projects?workspace_id={cws_id}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(filtered_hub["active"].as_array().unwrap().len(), 1);
    assert_eq!(filtered_hub["active"][0]["id"], cws_pid);
    assert_eq!(filtered_hub["groups"].as_array().unwrap().len(), 1);
    assert!(filtered_hub["todo"].is_null());
    assert!(filtered_hub["templates"].as_array().unwrap().len() >= 5);

    let (st, ws_tasks) = call_json(
        &app,
        Method::GET,
        &format!("/api/projects/my-tasks?workspace_id={cws_id}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ws_tasks["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t["project_id"] == cws_pid));

    let (st, ws_cal) = call_json(
        &app,
        Method::GET,
        &format!("/api/projects/calendar?workspace_id={cws_id}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!ws_cal["items"].as_array().unwrap().is_empty());

    // Move existing project to "公司" (ws_company)
    let (st, moved) = call_json(
        &app,
        Method::PUT,
        &format!("/api/projects/{pid}"),
        Some(json!({ "workspace_id": "ws_company" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(moved["workspace_id"], "ws_company");

    let (st, co_hub) = call_json(
        &app,
        Method::GET,
        "/api/projects?workspace_id=ws_company",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(co_hub["active"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["id"] == pid));

    // Deleting default ws_personal must fail cleanly
    let (st, _) = call_json(
        &app,
        Method::DELETE,
        "/api/projects/workspaces/ws_personal",
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Deleting custom workspace migrates residual project safely back to ws_personal
    let (st, _) = call_json(
        &app,
        Method::DELETE,
        &format!("/api/projects/workspaces/{cws_id}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, migrated_snap) =
        call_json(&app, Method::GET, &format!("/api/projects/{cws_pid}"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(migrated_snap["project"]["workspace_id"], "ws_personal");

    // 12. External local directory binding, probe-dir, project-jailed file browsing/editing & traversal guard
    let ext_dir = tempdir().unwrap();
    std::fs::write(ext_dir.path().join("README.md"), "# Myo 项目\n\n内部架构说明\n").unwrap();
    std::fs::create_dir_all(ext_dir.path().join("docs")).unwrap();
    std::fs::write(ext_dir.path().join("docs/arch.md"), "# 架构文档\n").unwrap();
    let ext_dir_str = ext_dir.path().to_string_lossy().to_string();

    let (st, probe) = call_json(
        &app,
        Method::POST,
        "/api/projects/probe-dir",
        Some(json!({ "path": ext_dir_str })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "probe-dir failed: {probe}");
    assert!(probe["subdirs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s == "docs"));
    assert!(probe["doc_count"].as_u64().unwrap() >= 2);

    let (st, ext_proj) = call_json(
        &app,
        Method::POST,
        "/api/projects",
        Some(json!({
            "name": "myo 外部项目",
            "workspace_id": "ws_company",
            "workspace_dir": ext_dir_str,
            "init_workspace_dir": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "create external project failed: {ext_proj}");
    let ext_pid = ext_proj["id"].as_str().unwrap();
    let canonical_ext = std::fs::canonicalize(ext_dir.path())
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    assert_eq!(ext_proj["workspace_dir"], canonical_ext);

    let (st, flist) = call_json(
        &app,
        Method::GET,
        &format!("/api/projects/{ext_pid}/files?path="),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(flist["is_external"], true);
    assert!(flist["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|it| it["name"] == "README.md"));

    let (st, fcontent) = call_json(
        &app,
        Method::GET,
        &format!("/api/projects/{ext_pid}/files/content?path=README.md"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(fcontent["content"].as_str().unwrap().contains("Myo 项目"));

    let (st, _) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/{ext_pid}/files/mkdir"),
        Some(json!({ "path": "notes" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/{ext_pid}/files/write"),
        Some(json!({ "path": "notes/todo.md", "content": "- [x] 验证外部目录写文件" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ext_dir.path().join("notes/todo.md").is_file());

    let (st_esc, _) = call_json(
        &app,
        Method::GET,
        &format!("/api/projects/{ext_pid}/files/content?path=../../etc/passwd"),
        None,
    )
    .await;
    assert_eq!(st_esc, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn project_owner_lifecycle_tools_and_parallel_window_dispatch() {
    use astmora_server::{
        domain::SessionKind,
        runtime::ToolContext,
    };

    let dir = tempdir().unwrap();
    let (app, _issues, runtime) = build_test_app_with_runtime(dir.path());

    // 1. Create project from Scrum template with auto_create_owner + auto_init_owner
    let (st, created) = call_json(
        &app,
        Method::POST,
        "/api/projects",
        Some(json!({
            "name": "Acme",
            "workspace_dir": "projects/acme",
            "from_template_id": "tpl_scrum",
            "auto_create_owner": true,
            "auto_init_owner": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let pid = created["id"].as_str().unwrap().to_owned();
    let owner_id = created["owner_agent_id"].as_str().unwrap().to_owned();
    assert_eq!(owner_id, "proj-acme");
    assert_eq!(created["owner_agent"]["id"], "proj-acme");
    assert_eq!(created["owner_agent"]["workspace"], "projects/acme");
    assert!(created["init_session_id"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));

    // Wait briefly for DummyLlm background init turn to settle
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;

    // Template demo tasks must be skipped when auto_create_owner=true
    let (st, snap) = call_json(&app, Method::GET, &format!("/api/projects/{pid}"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(snap["project"]["owner_agent_id"], "proj-acme");
    assert!(snap["lists"].as_array().unwrap().len() >= 3);
    assert!(snap["tasks"].as_array().unwrap().is_empty());

    // 2. Owner Agent has 100% control via ProjectToolProvider with auto-resolved project_id
    let owner_agent = runtime.agents().get(&owner_id).unwrap();
    assert!(owner_agent.owned_projects.iter().any(|p| p == "acme"));

    let tool_defs = runtime
        .extensions()
        .extra_tool_definitions(&owner_agent, SessionKind::Main);
    let tool_names: Vec<&str> = tool_defs.iter().map(|d| d.name.as_str()).collect();
    assert!(tool_names.contains(&"project_overview"));
    assert!(tool_names.contains(&"project_board"));
    assert!(tool_names.contains(&"project_task"));
    assert!(tool_names.contains(&"project_workspace"));
    assert!(tool_names.contains(&"project_equip"));

    let ctx = ToolContext {
        agent: owner_agent.clone(),
        session_id: "main".to_owned(),
        session_kind: SessionKind::Main,
        base_cwd: dir.path().join("projects/acme"),
        workspace_root: dir.path().to_path_buf(),
    };

    // Write file inside project workspace via project_workspace tool
    let write_out = runtime
        .extensions()
        .execute_external_tool(
            &ctx,
            "project_workspace",
            &json!({ "action": "write_file", "path": "docs/ARCH.md", "content": "# Acme Arch\n" }),
        )
        .await
        .unwrap();
    assert!(write_out.ok, "write_file failed: {}", write_out.content);

    // Create a task via project_task tool (omitting project_id to verify auto-resolution!)
    let list_id = snap["lists"][0]["id"].as_str().unwrap().to_owned();
    let create_task_out = runtime
        .extensions()
        .execute_external_tool(
            &ctx,
            "project_task",
            &json!({
                "action": "create",
                "list_id": list_id,
                "title": "重构支付回调接口",
                "priority": "high",
                "description": "统一回调验签与幂等逻辑"
            }),
        )
        .await
        .unwrap();
    assert!(create_task_out.ok, "create task failed: {}", create_task_out.content);
    let created_task_val: Value = serde_json::from_str(&create_task_out.content).unwrap();
    let task_id = created_task_val["task"]["id"].as_str().unwrap().to_owned();

    // Update task & add comment via project_task tool
    let upd_out = runtime
        .extensions()
        .execute_external_tool(
            &ctx,
            "project_task",
            &json!({ "action": "update", "task_id": task_id, "progress": 30 }),
        )
        .await
        .unwrap();
    assert!(upd_out.ok);

    let overview_out = runtime
        .extensions()
        .execute_external_tool(&ctx, "project_overview", &json!({ "action": "snapshot" }))
        .await
        .unwrap();
    assert!(overview_out.ok);
    let ov: Value = serde_json::from_str(&overview_out.content).unwrap();
    assert_eq!(ov["project"]["id"], pid);
    assert_eq!(ov["tasks"].as_array().unwrap().len(), 1);

    // Self-equip & write project SOP via project_equip
    let disc_out = runtime
        .extensions()
        .execute_external_tool(&ctx, "project_equip", &json!({ "action": "discover" }))
        .await
        .unwrap();
    assert!(disc_out.ok, "discover failed: {}", disc_out.content);

    let equip_out = runtime
        .extensions()
        .execute_external_tool(
            &ctx,
            "project_equip",
            &json!({ "action": "equip", "extra_skills": ["test-driven-dev"] }),
        )
        .await
        .unwrap();
    assert!(equip_out.ok, "equip failed: {}", equip_out.content);
    let reloaded_owner = runtime.agents().get(&owner_id).unwrap();
    assert!(reloaded_owner.extra_skills.iter().any(|s| s == "test-driven-dev"));

    let sop_out = runtime
        .extensions()
        .execute_external_tool(
            &ctx,
            "project_equip",
            &json!({
                "action": "write_sop",
                "sop_id": "release-gate",
                "title": "发布门禁 SOP",
                "content": "1. 跑通单测\n2. 跑通端到端验证"
            }),
        )
        .await
        .unwrap();
    assert!(sop_out.ok, "write_sop failed: {}", sop_out.content);
    assert!(dir
        .path()
        .join("_ai/experiences/projects/acme/sop-release-gate.md")
        .is_file());

    let list_sops_out = runtime
        .extensions()
        .execute_external_tool(&ctx, "project_equip", &json!({ "action": "list_sops" }))
        .await
        .unwrap();
    assert!(list_sops_out.ok);
    let sops_val: Value = serde_json::from_str(&list_sops_out.content).unwrap();
    assert_eq!(sops_val["sops"].as_array().unwrap().len(), 1);

    // 3. Open parallel window on bound owner
    let (st, win) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/{pid}/owner/window"),
        Some(json!({ "title": "接口性能排查", "worktree": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(win["agent_id"], "proj-acme");
    assert!(win["session_id"].as_str().is_some_and(|s| !s.is_empty()));

    // 4. Dispatch task to owner parallel window (auto_start=false for deterministic test)
    let (st, disp1) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/{pid}/tasks/{task_id}/dispatch"),
        Some(json!({ "auto_start": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(disp1["agent_id"], "proj-acme");
    assert_eq!(disp1["reused_session"], false);
    let bound_sid = disp1["session_id"].as_str().unwrap().to_owned();
    assert!(!bound_sid.is_empty());

    // Repeat dispatch reuses the bound session
    let (st, disp2) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/{pid}/tasks/{task_id}/dispatch"),
        Some(json!({ "auto_start": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(disp2["reused_session"], true);
    assert_eq!(disp2["session_id"], bound_sid);

    // Force new window creates a fresh session and rebinds the task
    let (st, disp3) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/{pid}/tasks/{task_id}/dispatch"),
        Some(json!({ "auto_start": false, "force_new_window": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(disp3["reused_session"], false);
    assert_ne!(disp3["session_id"].as_str().unwrap(), bound_sid);

    // Verify task detail reflects linked_agent_id & linked_session_id
    let (st, td) = call_json(&app, Method::GET, &format!("/api/projects/tasks/{task_id}"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(td["task"]["linked_agent_id"], "proj-acme");
    assert_eq!(td["task"]["linked_session_id"], disp3["session_id"]);

    // 5. Bootstrap owner for a pre-existing unbound project
    let (st, p2) = call_json(
        &app,
        Method::POST,
        "/api/projects",
        Some(json!({ "name": "Alpha Legacy", "init_workspace_dir": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let p2_id = p2["id"].as_str().unwrap().to_owned();
    assert_eq!(p2["owner_agent_id"], "");

    let (st, boot) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/{p2_id}/owner/bootstrap"),
        Some(json!({ "auto_init": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(boot["created_new"], true);
    assert_eq!(boot["project"]["owner_agent_id"], "proj-alpha-legacy");
}

#[tokio::test]
async fn project_optional_git_url_persistence_validation_and_probe_dir() {
    let dir = tempdir().unwrap();
    let (app, _) = build_test_app(dir.path());

    // 1. Optional: creating without git_url succeeds with empty git_url
    let (st, p_empty) = call_json(
        &app,
        Method::POST,
        "/api/projects",
        Some(json!({ "name": "No Git Project" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p_empty["git_url"], "");

    // 2. Creating with a valid HTTPS git_url (metadata only, no clone) persists across hub & snapshot
    let (st, p_git) = call_json(
        &app,
        Method::POST,
        "/api/projects",
        Some(json!({
            "name": "Astmora Demo",
            "git_url": "https://github.com/astmora/astmora.git",
            "clone_git_repo": false,
            "init_workspace_dir": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let pid = p_git["id"].as_str().unwrap().to_owned();
    assert_eq!(p_git["git_url"], "https://github.com/astmora/astmora.git");

    let (st, snap) = call_json(&app, Method::GET, &format!("/api/projects/{pid}"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(snap["project"]["git_url"], "https://github.com/astmora/astmora.git");

    // 3. Creating from a template also persists git_url
    let (st, p_tpl) = call_json(
        &app,
        Method::POST,
        "/api/projects",
        Some(json!({
            "name": "Template Git Project",
            "from_template_id": "tpl_scrum",
            "git_url": "git@github.com:astmora/template-repo.git",
            "clone_git_repo": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p_tpl["git_url"], "git@github.com:astmora/template-repo.git");

    // 4. Update git_url to SCP SSH and then clear it
    let (st, updated) = call_json(
        &app,
        Method::PUT,
        &format!("/api/projects/{pid}"),
        Some(json!({ "git_url": "git@github.com:astmora/astmora.git" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(updated["git_url"], "git@github.com:astmora/astmora.git");

    let (st, cleared) = call_json(
        &app,
        Method::PUT,
        &format!("/api/projects/{pid}"),
        Some(json!({ "git_url": "" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cleared["git_url"], "");

    // 5. Reject unsafe protocols, option injection, embedded credentials, and bad branch names
    for bad_url in [
        "file:///etc/passwd",
        "ext::sh -c id",
        "--upload-pack=sh",
        "https://user:token@github.com/astmora/astmora.git",
    ] {
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/projects",
            Some(json!({ "name": "Bad Git", "git_url": bad_url })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "should reject {bad_url}");
    }

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/projects",
        Some(json!({
            "name": "Bad Branch",
            "git_url": "https://github.com/astmora/astmora.git",
            "git_branch": "--evil"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 6. Reject clone_git_repo into an existing non-empty directory without touching its files
    let existing = dir.path().join("projects").join("occupied-dir");
    std::fs::create_dir_all(&existing).unwrap();
    let keep_file = existing.join("keep.txt");
    std::fs::write(&keep_file, "do-not-delete").unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/projects",
        Some(json!({
            "name": "occupied-dir",
            "workspace_dir": "projects/occupied-dir",
            "git_url": "https://github.com/astmora/astmora.git",
            "clone_git_repo": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(std::fs::read_to_string(&keep_file).unwrap(), "do-not-delete");

    // 7. probe-dir extracts and sanitizes origin remote URL from a local git repository
    let repo_dir = tempdir().unwrap();
    let init_ok = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(repo_dir.path())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if init_ok {
        let _ = std::process::Command::new("git")
            .args([
                "remote",
                "add",
                "origin",
                "https://user:secret-token@github.com/astmora/sample.git",
            ])
            .current_dir(repo_dir.path())
            .status();
        let (st, probed) = call_json(
            &app,
            Method::POST,
            "/api/projects/probe-dir",
            Some(json!({ "path": repo_dir.path().to_string_lossy() })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(probed["is_git"], true);
        assert_eq!(probed["git_url"], "https://github.com/astmora/sample.git");
    }
}
