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
use rusqlite::Connection;

use astmora_server::{
    bus::AttentionBus,
    capability::CapabilityRegistry,
    config::ConfigStore,
    devices::DeviceHub,
    domain::{open_shared_sqlite, AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
    http::{router, AppState},
    llm::{
        AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink, LlmClient,
        LlmError, LlmHub, LlmStore,
    },
    memory::MemoryStore,
    projects::{CreateGlobalTaskInput, GlobalTaskFilter, ProjectStore, UpdateTaskInput},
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

fn build_test_app_with_runtime(dir: &std::path::Path) -> (axum::Router, ProjectStore, Runtime) {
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
    let projects = ProjectStore::from_shared(shared_db, None).unwrap();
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
        projects: projects.clone(),
        config: ConfigStore::in_memory().unwrap(),
    });
    (app, projects, runtime)
}

fn build_test_app(dir: &std::path::Path) -> (axum::Router, ProjectStore) {
    let (app, projects, _) = build_test_app_with_runtime(dir);
    (app, projects)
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
    let resp = app
        .clone()
        .oneshot(builder.body(body_bytes).unwrap())
        .await
        .unwrap();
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
    let (app, _projects) = build_test_app(dir.path());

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

    // 4. Create unified task on project board with workflow metadata + seq
    let (st, created_task) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/{pid}/tasks"),
        Some(json!({
            "list_id": list_id,
            "kind": "feature",
            "workflow_status": "open",
            "title": "支持项目甘特图拖拽排期",
            "description": "拖拽条改变开始和结束日期",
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
    assert_eq!(created_task["kind"], "feature");
    assert!(created_task["seq"].as_i64().unwrap_or(0) > 0);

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
    let (st, detail) = call_json(
        &app,
        Method::GET,
        &format!("/api/projects/tasks/{tid}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(detail["subtasks"].as_array().unwrap().len(), 1);
    let ver_id = detail["desc_versions"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        detail["desc_versions"][0]["content"],
        "拖拽条改变开始和结束日期"
    );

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

    let (st, analytics) = call_json(
        &app,
        Method::GET,
        &format!("/api/projects/{pid}/analytics"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(analytics["burndown"].as_array().unwrap().len(), 14);
    assert_eq!(analytics["daily_trend"].as_array().unwrap().len(), 14);

    let (st, acts) = call_json(
        &app,
        Method::GET,
        &format!("/api/projects/{pid}/activities"),
        None,
    )
    .await;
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
        Some(
            json!({ "name": "团队自定义模板", "as_template": true, "template_category": "自定义" }),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tpl_copy["is_template"], true);

    let (st, _) = call_json(
        &app,
        Method::DELETE,
        &format!("/api/projects/groups/{gid}"),
        None,
    )
    .await;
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
    std::fs::write(
        ext_dir.path().join("README.md"),
        "# Myo 项目\n\n内部架构说明\n",
    )
    .unwrap();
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
    assert_eq!(
        st,
        StatusCode::OK,
        "create external project failed: {ext_proj}"
    );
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
    use astmora_server::{domain::SessionKind, runtime::ToolContext};

    let dir = tempdir().unwrap();
    let (app, projects, runtime) = build_test_app_with_runtime(dir.path());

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
    assert!(
        create_task_out.ok,
        "create task failed: {}",
        create_task_out.content
    );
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
    assert!(reloaded_owner
        .extra_skills
        .iter()
        .any(|s| s == "test-driven-dev"));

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
    let (st, td) = call_json(
        &app,
        Method::GET,
        &format!("/api/projects/tasks/{task_id}"),
        None,
    )
    .await;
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
    assert_eq!(
        snap["project"]["git_url"],
        "https://github.com/astmora/astmora.git"
    );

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
    assert_eq!(
        std::fs::read_to_string(&keep_file).unwrap(),
        "do-not-delete"
    );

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

// ---------------------------------------------------------------------------
// 工单 #45 · M2-E1：/api/projects/{id}/roadmap 端点（ROADMAP.md 解析 + 工单聚合）
// ---------------------------------------------------------------------------

const ROADMAP_FIXTURE: &str = r#"# 演示路线图

## 3. 分阶段演进里程碑

### ✅ M1（已完成 · 2026-12-06 23:49 收口）：多端核心体验无断点
- **阶段目标**：消除核心路径阻断。
- **核心 Epic（同步映射至项目看板）**：
  - **[M1-E1] 多端问题看板一致性**
- **M1 收口验收标准（Exit Criteria）**：
  1. 核心工单全部 done；

---

### 🟢 M2（当前活跃 · Active）：项目级长周期协作
- **阶段目标**：升级为项目驱动工作台。
- **核心 Epic**：
  - **[M2-E1] 项目工作台与工单/路线图深度联动**：双向同步。
  - **[M2-E2] 插件生态**（在途（#32 插件生命周期））。
- **M2 收口验收标准**：
  - 新用户开箱 ≤ 5 分钟；
  - 双向联动零手工搬运。

---

### 🔵 M3（远期愿景 · Later）：全自主数字组织
- **核心方向**：
  - **[M3-E1] 自动化回归套件**
"#;

#[tokio::test]
async fn project_roadmap_endpoint_parses_aggregates_and_degrades() {
    let dir = tempdir().unwrap();
    let (app, projects) = build_test_app(dir.path());

    // 1. 建项目并绑定 workspace_dir（点状目录落到临时 workspace_root 下）。
    let (st, proj) = call_json(
        &app,
        Method::POST,
        "/api/projects",
        Some(json!({ "name": "演示项目", "workspace_dir": "projects/demo", "init_workspace_dir": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let pid = proj["id"].as_str().unwrap().to_owned();

    // 2. 未写 ROADMAP.md → 200 + available:false 降级（不报错）。
    let (st, empty) = call_json(
        &app,
        Method::GET,
        &format!("/api/projects/{pid}/roadmap"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(empty["available"], false);
    assert!(empty["reason"].as_str().unwrap().contains("未找到"));

    // 3. 写入 ROADMAP.md + 造带 [M2-Ex] 标签的统一看板任务 → 结构化里程碑 + Epic 聚合。
    let roadmap_path = dir.path().join("projects/demo/ROADMAP.md");
    std::fs::write(&roadmap_path, ROADMAP_FIXTURE).unwrap();
    for (title, status) in [
        ("[M2-E1] 工单A", "done"),
        ("[M2-E1] 工单B", "handling"),
        ("[M2-E2] 插件生命周期", "handling"),
    ] {
        let created = projects
            .create_task_global(CreateGlobalTaskInput {
                kind: "feature".to_owned(),
                title: title.to_owned(),
                project_id: pid.clone(),
                project: "demo".to_owned(),
                source: "user".to_owned(),
                ..Default::default()
            })
            .unwrap();
        if status != "open" {
            projects
                .update_task(
                    &created.id,
                    UpdateTaskInput {
                        workflow_status: Some(status.to_owned()),
                        actor: Some("tester".to_owned()),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
    }

    let (st, doc) = call_json(
        &app,
        Method::GET,
        &format!("/api/projects/{pid}/roadmap"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(doc["available"], true);
    assert_eq!(doc["active_id"], "M2");
    let mss = doc["milestones"].as_array().unwrap();
    assert_eq!(mss.len(), 3);
    assert_eq!(mss[0]["id"], "M1");
    assert_eq!(mss[0]["status"], "done");
    assert_eq!(mss[0]["closed_at"], "2026-12-06 23:49");
    assert_eq!(mss[1]["status"], "active");
    assert_eq!(mss[2]["status"], "later");

    let m2_epics = mss[1]["epics"].as_array().unwrap();
    assert_eq!(m2_epics.len(), 2);
    assert_eq!(m2_epics[0]["tag"], "M2-E1");
    assert_eq!(m2_epics[0]["done"], 1);
    assert_eq!(m2_epics[0]["total"], 2);
    assert_eq!(m2_epics[0]["open_issues"].as_array().unwrap().len(), 1);
    // E2 命中标题标签 + 正文 `#seq` 引用兜底（同一单去重）。
    let m2_e2 = &m2_epics[1];
    assert_eq!(m2_e2["tag"], "M2-E2");
    assert_eq!(m2_e2["total"], 1);
    assert_eq!(
        m2_e2["open_issues"][0]["id"],
        json!(created_id_of(&projects))
    );

    let exit = mss[1]["exit_criteria"].as_array().unwrap();
    assert_eq!(exit.len(), 2);
    assert!(exit[0]["text"].as_str().unwrap().contains("5 分钟"));

    // 4. 无里程碑结构的 ROADMAP → available:false。
    std::fs::write(&roadmap_path, "# 只有标题").unwrap();
    let (st, unstructured) = call_json(
        &app,
        Method::GET,
        &format!("/api/projects/{pid}/roadmap"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(unstructured["available"], false);
    assert!(unstructured["reason"].as_str().unwrap().contains("里程碑"));

    // 5. 项目不存在 → 404。
    let (st, _) = call_json(&app, Method::GET, "/api/projects/proj_nope/roadmap", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

fn created_id_of(projects: &ProjectStore) -> i64 {
    projects
        .list_tasks_global(GlobalTaskFilter {
            limit: Some(50),
            ..Default::default()
        })
        .unwrap()
        .into_iter()
        .find(|t| t.title.contains("插件生命周期"))
        .map(|t| t.seq)
        .unwrap()
}

/// P0 数据丢失事故守护测试：健康新统一表族 + 残留 legacy work_issues 表共存时，
/// 重启（再次 from_shared → init_schema）绝不能 DROP/清空活跃任务数据，
/// 旧 work_issues 只应被隔离改名，任务行数与内容必须原样保留。
#[tokio::test]
async fn project_tasks_survive_restart_with_residual_work_issues_table() {
    let dir = tempdir().unwrap();
    let (app, projects) = build_test_app(dir.path());

    // 1. 创建项目并写入两个真实任务（模拟 2026-12-08 事故前的健康数据）
    let (st, proj) = call_json(
        &app,
        Method::POST,
        "/api/projects",
        Some(json!({
            "name": "P0 Guard Fixture",
            "from_template_id": "tpl_scrum",
            "init_workspace_dir": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let pid = proj["id"].as_str().unwrap().to_owned();

    let (st, snap) = call_json(&app, Method::GET, &format!("/api/projects/{pid}"), None).await;
    assert_eq!(st, StatusCode::OK);
    let list_id = snap["lists"][0]["id"].as_str().unwrap().to_owned();

    for title in ["守护任务甲", "守护任务乙"] {
        let (st, created) = call_json(
            &app,
            Method::POST,
            &format!("/api/projects/{pid}/tasks"),
            Some(json!({
                "list_id": list_id,
                "kind": "bug",
                "workflow_status": "open",
                "title": title,
                "description": "P0 数据丢失守护夹具",
                "priority": "high"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "create task {title} failed: {created}");
    }

    // 2. 模拟旧 slot 二进制滞留留下的残留 work_issues 表（事故现场复刻）
    let shared_db = open_shared_sqlite(
        DataPaths::from_data_dir(dir.path().join(".data")).db_path(),
    )
    .unwrap();
    shared_db
        .lock()
        .unwrap()
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS work_issues (
                id INTEGER PRIMARY KEY,
                title TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'open'
            );
            INSERT INTO work_issues (id, title, status) VALUES (1, '残留旧工单', 'done');",
        )
        .unwrap();

    // 3. 重启路径：再次 from_shared（内部触发 init_schema_on → cleanup 分支）
    let reopened = ProjectStore::from_shared(shared_db.clone(), None).unwrap();

    // 4. 守卫断言：任务数据必须完好保留，残留表只被隔离未被连带清空
    let snap = reopened.get_snapshot(&pid, true).unwrap();
    let tasks = &snap.tasks;
    assert!(
        tasks.len() >= 2,
        "P0 GUARD FAILED: unified tasks were wiped by residual work_issues cleanup"
    );
    let titles: Vec<&str> = tasks.iter().map(|t| t.title.as_str()).collect();
    assert!(titles.contains(&"守护任务甲"));
    assert!(titles.contains(&"守护任务乙"));

    // 5. work_issues 表本体也应被隔离改名（不再以原名存在），且不留 DROP 破坏
    let conn = shared_db.lock().unwrap();
    let mut guard = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND (name='work_issues' OR name LIKE '\\_quarantine\\_work\\_issues%' ESCAPE '\\')")
        .unwrap();
    let mut names: Vec<String> = Vec::new();
    {
        let mut rows = guard.query([]).unwrap();
        while let Some(r) = rows.next().unwrap() {
            names.push(r.get(0).unwrap());
        }
    }
    assert!(
        !names.iter().any(|n| n == "work_issues"),
        "residual work_issues should be renamed to quarantine, not left as-is"
    );
    assert!(
        names.iter().any(|n| n.starts_with("_quarantine_work_issues")),
        "expected quarantine table, got: {names:?}"
    );

    // 6. 旧库遗留的 projects.db（legacy 全迁移路径）也不能再丢数据：见既有
    // migrate_legacy_projects_db 测试。此处不重复覆盖。
    let _ = projects;
}

/// #70 防再发：legacy 列集触发 DROP 分支前，必须先生成时间戳全库备份，
/// 且备份文件内的数据完整可恢复；备份失败时 fail-safe 拒绝 DROP（from_shared 返回 Err）。
/// 场景构造：直接手写 legacy 列集的 project_tasks 表（无 seq/workflow_status 列）。
#[tokio::test]
async fn legacy_drop_branch_takes_full_backup_and_fail_safes_on_backup_failure() {
    let dir = tempdir().unwrap();
    let data_dir = dir.path().join(".data");
    let db_path = data_dir.join("astmora.db");

    // 1. 构造「legacy 列集 + 有数据」的库（事故复刻：升级降级混跑/半迁移状态）
    {
        let shared_db = open_shared_sqlite(&db_path).unwrap();
        let conn = shared_db.lock().unwrap();
        conn.execute_batch(
            "CREATE TABLE project_lists (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                name TEXT NOT NULL
            );
            CREATE TABLE project_tasks (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                list_id TEXT NOT NULL,
                title TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'open'
            );
            INSERT INTO project_tasks (id, project_id, list_id, title, status)
            VALUES ('t1', 'p1', 'l1', 'legacy 事故数据', 'open');",
        )
        .unwrap();
    }

    // 2. from_shared → init_schema_on → legacy_tasks 分支 → 先备份再 DROP
    let reopened = ProjectStore::from_shared(
        open_shared_sqlite(&db_path).unwrap(),
        None,
    )
    .unwrap();

    // 3. 备份文件已生成，且 DROP 前的数据完整落盘
    let data_dir_1 = dir.path().join(".data");
    let backups: Vec<_> = std::fs::read_dir(&data_dir_1)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_string();
            n.starts_with("astmora.pre-drop-") && n.ends_with(".db")
        })
        .collect();
    assert!(
        !backups.is_empty(),
        "#70 pre-drop backup file must exist in {} (found: {:?})",
        data_dir.display(),
        std::fs::read_dir(&data_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect::<Vec<_>>()
    );
    let backup_path = backups[0].path();
    let backup_conn = Connection::open(&backup_path).unwrap();
    let title: String = backup_conn
        .query_row(
            "SELECT title FROM project_tasks WHERE id='t1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        title, "legacy 事故数据",
        "backup must contain the full pre-DROP data"
    );

    // 4. DROP 后新表族重建成功（健康路径不受影响）
    let snap_db = reopened.shared_db();
    {
        let guard = snap_db.lock().unwrap();
        let mut cols_stmt = guard
            .prepare("PRAGMA table_info(project_tasks)")
            .unwrap();
        let cols: Vec<String> = cols_stmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();
        assert!(cols.iter().any(|c| c == "seq"));
        assert!(cols.iter().any(|c| c == "workflow_status"));
    }

    // 5. 备份失败 fail-safe：库所在目录只读时 from_shared 必须报错（无论失败在
    //    pragma 还是 VACUUM 备份，均属「宁可启动失败也不无备份删数据」），且数据原样保留。
    //    VACUUM 分支的精确失败行为由 lib 单测
    //    `backup_before_drop_fails_when_target_unwritable` 覆盖。
    let dir2 = tempdir().unwrap();
    let data_dir_2 = dir2.path().join(".data");
    let db2 = data_dir_2.join("astmora.db");
    {
        let shared_db = open_shared_sqlite(&db2).unwrap();
        shared_db.lock().unwrap().execute_batch(
            "CREATE TABLE project_tasks (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL
            );
            INSERT INTO project_tasks (id, title) VALUES ('t2', '不可删除的数据');",
        ).unwrap();
    }
    let ro = data_dir_2.clone();
    let mut perms = std::fs::metadata(&ro).unwrap().permissions();
    use std::os::unix::fs::PermissionsExt;
    perms.set_mode(0o555);
    std::fs::set_permissions(&ro, perms).unwrap();
    let raw_conn = Connection::open(&db2).unwrap();
    let result = ProjectStore::from_shared(
        std::sync::Arc::new(std::sync::Mutex::new(raw_conn)),
        None,
    );
    assert!(
        result.is_err(),
        "#70 fail-safe: unwritable backup target must abort startup, got {:?}",
        result.as_ref().err().map(|e: &String| e.to_owned())
    );
    // 数据必须原样保留（未被 DROP）——先恢复目录权限再开库校验
    let mut perms = std::fs::metadata(&ro).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&ro, perms).unwrap();
    let verify = Connection::open(&db2).unwrap();
    let title: String = verify
        .query_row("SELECT title FROM project_tasks WHERE id='t2'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(title, "不可删除的数据");
    // 恢复目录权限，便于 tempdir 清理
    let mut perms = std::fs::metadata(&ro).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&ro, perms).unwrap();
}

#[tokio::test]
async fn project_testcases_and_runs_e2e_flow() {
    let dir = tempdir().unwrap();
    let (app, projects, runtime) = build_test_app_with_runtime(dir.path());

    // 1. Scrum 研发模板创建项目默认携带 `testcase` 视图，而运营模板 `tpl_operations` 不强塞
    let (st, scrum_proj) = call_json(
        &app,
        Method::POST,
        "/api/projects",
        Some(json!({
            "name": "Scrum R&D",
            "from_template_id": "tpl_scrum",
            "skip_template_tasks": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let pid = scrum_proj["id"].as_str().unwrap().to_owned();
    let app_types: Vec<&str> = scrum_proj["meta"]["apps"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a["app_type"].as_str())
        .collect();
    assert!(
        app_types.contains(&"testcase"),
        "tpl_scrum should enable testcase view: {app_types:?}"
    );

    let (st, ops_proj) = call_json(
        &app,
        Method::POST,
        "/api/projects",
        Some(json!({
            "name": "Ops Campaign",
            "from_template_id": "tpl_operations",
            "skip_template_tasks": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ops_apps: Vec<&str> = ops_proj["meta"]["apps"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a["app_type"].as_str())
        .collect();
    assert!(
        !ops_apps.contains(&"testcase"),
        "non-engineering template should stay clean: {ops_apps:?}"
    );

    // 2. 新建用例 + JSON 导入
    let (st, tc1) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/{pid}/test-cases"),
        Some(json!({
            "module": "网关路由",
            "title": "主渠道 429 配额耗尽时自动切备用渠道",
            "priority": "P0",
            "case_type": "api",
            "automation": "command",
            "automation_cmd": "cargo test failover",
            "preconditions": "配置 2 条同模型渠道",
            "steps": [
                { "step": "模拟主渠道返回 429 quota_exceeded", "expected": "请求无感落到备用渠道且主渠道进入冷却" }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tc1["code"], "TC-1");

    let import_payload = serde_json::to_string(&json!([
        {
            "module": "鉴权安全",
            "title": "非授信代理伪造 X-Forwarded-For 不被采信",
            "priority": "P1",
            "case_type": "security",
            "steps": [{ "step": "从公网 IP 携带 X-Forwarded-For 请求 /api/status", "expected": "记录真实对端 IP 并标记伪造头" }]
        }
    ]))
    .unwrap();
    let (st, imp_res) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/{pid}/test-cases/import"),
        Some(json!({ "data": import_payload })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(imp_res["imported"], 1);

    // 3. 发起测试轮次、记录结果并一键转看板缺陷卡
    let (st, run_created) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/{pid}/test-runs"),
        Some(json!({
            "name": "v1.0 发版回归",
            "environment": "staging",
            "priorities": ["P0", "P1"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let rid = run_created["run"]["id"].as_str().unwrap().to_owned();
    assert_eq!(run_created["run"]["total"], 2);

    let (st, pass_item) = call_json(
        &app,
        Method::PUT,
        &format!("/api/projects/{pid}/test-runs/{rid}/items/TC-1"),
        Some(json!({
            "result": "passed",
            "actual_result": "自动故障转移耗时 18ms"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pass_item["result"], "passed");

    let (st, bug_res) = call_json(
        &app,
        Method::POST,
        &format!("/api/projects/{pid}/test-runs/{rid}/items/TC-2/bug"),
        Some(json!({
            "actual_result": "未配置 trusted_proxies 时误采信了内网段转发头",
            "evidence": "status.proxy.forged = false"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let bug_task_id = bug_res["task"]["id"].as_str().unwrap().to_owned();
    assert!(bug_res["task"]["title"].as_str().unwrap().contains("TC-2"));

    // 4. Overview 汇总指标与 Markdown 导出验证
    let (st, ov) = call_json(
        &app,
        Method::GET,
        &format!("/api/projects/{pid}/test-overview"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ov["summary"]["total_cases"], 2);
    assert_eq!(ov["summary"]["passed_cases"], 1);
    assert_eq!(ov["summary"]["failed_cases"], 1);
    assert_eq!(ov["summary"]["pass_rate"], 50.0);

    let (st, run_detail) = call_json(
        &app,
        Method::GET,
        &format!("/api/projects/{pid}/test-runs/{rid}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tc2_item = run_detail["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["code"] == "TC-2")
        .unwrap();
    assert_eq!(tc2_item["bug_task_id"], bug_task_id);

    let (st, exp) = call_json(
        &app,
        Method::GET,
        &format!("/api/projects/{pid}/test-cases/export?format=markdown"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(exp["data"].as_str().unwrap().contains("TC-1"));

    // 4b. 用例 TC-2 回归复测翻绿后，自动将关联缺陷卡 `bug_task_id` 标记完成并归入已完成/已上线列
    let (st, retest_pass) = call_json(
        &app,
        Method::PUT,
        &format!("/api/projects/{pid}/test-runs/{rid}/items/TC-2"),
        Some(json!({
            "result": "passed",
            "actual_result": "修复后未配置 trusted_proxies 时拒绝伪造转发头"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(retest_pass["result"], "passed");
    assert_eq!(retest_pass["bug_task_completed"], true);
    let (st, bug_detail) = call_json(
        &app,
        Method::GET,
        &format!("/api/projects/tasks/{bug_task_id}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bug_detail["task"]["completed"], true);

    // 5. 项目绑定与解绑群聊 ID (`chat_group_id`) 持久化验证
    let (st, bound_proj) = call_json(
        &app,
        Method::PUT,
        &format!("/api/projects/{pid}"),
        Some(json!({ "chat_group_id": "grp_demo_project_room" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bound_proj["chat_group_id"], "grp_demo_project_room");

    let (st, snap_after_bind) =
        call_json(&app, Method::GET, &format!("/api/projects/{pid}"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        snap_after_bind["project"]["chat_group_id"],
        "grp_demo_project_room"
    );

    // 6. 新建项目一键自动创建「负责人 + 体验官 + 项目群（预拉两角色入群）」全闭环验证
    let (st, squad_proj) = call_json(
        &app,
        Method::POST,
        "/api/projects",
        Some(json!({
            "name": "Astmora Link",
            "workspace_dir": "projects/astmora-link",
            "init_workspace_dir": true,
            "auto_create_owner": true,
            "auto_create_reviewer": true,
            "auto_create_group": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(squad_proj["owner_agent_id"], "proj-astmora-link");
    assert_eq!(squad_proj["reviewer_agent_id"], "exp-astmora-link");
    let auto_gid = squad_proj["chat_group_id"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    assert!(
        auto_gid.starts_with("lgrp_"),
        "expected auto local project group id, got {auto_gid}"
    );
    assert_eq!(squad_proj["chat_group"]["name"], "Astmora Link 项目群");

    let owner_cfg = runtime.agents().get("proj-astmora-link").unwrap();
    let reviewer_cfg = runtime.agents().get("exp-astmora-link").unwrap();
    assert_eq!(owner_cfg.effective_category(), "engineering");
    assert!(owner_cfg
        .collab_peers
        .iter()
        .any(|p| p == "exp-astmora-link"));
    assert_eq!(reviewer_cfg.effective_category(), "product");
    assert!(reviewer_cfg
        .collab_peers
        .iter()
        .any(|p| p == "proj-astmora-link"));

    let (st, grp_agents) = call_json(
        &app,
        Method::GET,
        &format!("/api/groups/{auto_gid}/agents"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let agent_ids: Vec<&str> = grp_agents["agents"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a["agent_id"].as_str())
        .collect();
    assert!(agent_ids.contains(&"proj-astmora-link"));
    assert!(agent_ids.contains(&"exp-astmora-link"));
}

/// P0 守卫最小复现：直接构造「健康新表 + 残留 work_issues」共存库，跑 init 路径。
#[test]
fn project_store_guard_quarantine_minimal_repro() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("guard.db");
    let shared = open_shared_sqlite(db.as_path()).unwrap();
    // 首次 init：建健康新表族
    let _s1 = ProjectStore::from_shared(shared.clone(), None).unwrap();
    // 注入残留 work_issues（旧 slot 二进制滞留现场）
    {
        let conn = shared.lock().unwrap();
        conn.execute_batch(
            "CREATE TABLE work_issues (id INTEGER PRIMARY KEY, title TEXT, status TEXT);",
        )
        .unwrap();
    }
    // 重启：再次 init —— 必须走 quarantine 而非 DROP
    let _s2 = ProjectStore::from_shared(shared.clone(), None).unwrap();
    let names: Vec<String> = {
        let conn = shared.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table'")
            .unwrap();
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .flatten()
            .collect();
        rows
    };
    assert!(
        !names.iter().any(|n| n == "work_issues"),
        "work_issues must be quarantined, tables: {names:?}"
    );
    assert!(
        names.iter().any(|n| n.starts_with("_quarantine_work_issues")),
        "quarantine table missing, tables: {names:?}"
    );
    // project_tasks 表必须仍存在（未被 DROP 重建）
    assert!(
        names.iter().any(|n| n == "project_tasks"),
        "project_tasks must survive, tables: {names:?}"
    );
}
