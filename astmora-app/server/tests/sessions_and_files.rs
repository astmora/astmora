use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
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
    bus::AttentionBus,
    capability::CapabilityRegistry,
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore,
        HUB_AGENT_ID,
    },
    http::{router, AppState},
    llm::{
        AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink,
        ImageAttachment, LlmClient, LlmError, LlmHub, LlmStore,
    },
    memory::MemoryStore,
    projects::ProjectStore,
    runtime::{CompactPolicy, Runtime},
};

struct RecordingImageLlm {
    captured_images: Arc<Mutex<Vec<ImageAttachment>>>,
}

#[async_trait]
impl LlmClient for RecordingImageLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        _events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let mut imgs = self.captured_images.lock().unwrap();
        for msg in &req.messages {
            imgs.extend(msg.images.clone());
        }
        Ok(CompletionResponse {
            id: "rec-1".into(),
            model: req.model,
            provider_id: "mock".into(),
            content: format!("received {} images", imgs.len()),
            ..Default::default()
        })
    }
}

async fn read_json(resp: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn native_sessions_lifecycle_multimodal_images_and_file_trash() {
    let dir = tempdir().unwrap();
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
    let projects = ProjectStore::from_shared(shared_db, None).unwrap();
    let caps = CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));

    let captured_images = Arc::new(Mutex::new(Vec::new()));
    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
        AcpRuntime::default(),
    );
    let runtime = Runtime::with_custom_client(
        Arc::new(RecordingImageLlm {
            captured_images: captured_images.clone(),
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
        dir.path(),
    );
    let app = router(AppState {
        llm,
        runtime,
        workspace_root: dir.path().to_path_buf(),
        bus,
        devices,
        projects,
        config: astmora_server::config::ConfigStore::in_memory().unwrap(),
    });

    // 1. GET /api/agent includes real `status` and `sessions` summaries.
    let list_body = read_json(
        app.clone()
            .oneshot(Request::get("/api/agent").body(Body::empty()).unwrap())
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(list_body["agents"][0]["id"], HUB_AGENT_ID);
    assert_eq!(list_body["agents"][0]["status"], "idle");
    assert_eq!(list_body["agents"][0]["sessions"][0]["id"], "main");

    // 2. Upload a real PNG into workspace and verify POST /api/agent/{id}/chat hydrates `attachment_paths`
    // into native multimodal `ImageAttachment`s passed to the LLM.
    let png_bytes: Vec<u8> = vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D,
    ];
    let upload_resp = app
        .clone()
        .oneshot(
            Request::post("/api/files/upload?path=projects/astmora&name=shot.png")
                .header("content-type", "application/octet-stream")
                .body(Body::from(png_bytes))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upload_resp.status(), StatusCode::OK);
    let upload_json = read_json(upload_resp).await;
    let stored_path = upload_json["entry"]["path"].as_str().unwrap().to_owned();
    let stored_rev = upload_json["entry"]["revision"]
        .as_str()
        .unwrap()
        .to_owned();

    let chat_resp = app
        .clone()
        .oneshot(
            Request::post("/api/agent/intelligence-hub/chat")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "message": "帮我看下这张截图",
                        "session_id": "main",
                        "attachment_paths": [stored_path],
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(chat_resp.status(), StatusCode::OK);
    let sse_bytes = axum::body::to_bytes(chat_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let sse_text = String::from_utf8_lossy(&sse_bytes);
    assert!(sse_text.contains("received 1 images"), "sse={sse_text}");
    {
        let imgs = captured_images.lock().unwrap();
        assert_eq!(imgs.len(), 1);
        assert_eq!(imgs[0].mime_type, "image/png");
    }

    // 3. Create a brand new interactive session via POST /api/agent/{id}/sessions.
    let create_resp = app
        .clone()
        .oneshot(
            Request::post("/api/agent/intelligence-hub/sessions")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "title": "架构评审讨论" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::OK);
    let created_json = read_json(create_resp).await;
    let new_sid = created_json["session"]["id"].as_str().unwrap().to_owned();
    assert!(new_sid.starts_with("chat-"));
    assert_eq!(created_json["session"]["goal"], "架构评审讨论");

    // 4. Fork `main` at its first message seq and verify history is immediately visible on the forked session.
    let hist_main = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/agent/intelligence-hub/history?session_id=main&limit=10")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let first_seq = hist_main["history"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["seq"].as_i64())
        .min()
        .unwrap();

    let fork_resp = app
        .clone()
        .oneshot(
            Request::post("/api/agent/intelligence-hub/sessions")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "from_session_id": "main",
                        "through_seq": first_seq,
                        "title": "主会话分叉"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fork_resp.status(), StatusCode::OK);
    let forked_json = read_json(fork_resp).await;
    let forked_sid = forked_json["session"]["id"].as_str().unwrap().to_owned();
    assert_eq!(forked_json["session"]["entry_count"], 1);

    let hist_fork = read_json(
        app.clone()
            .oneshot(
                Request::get(format!(
                    "/api/agent/intelligence-hub/history?session_id={forked_sid}&limit=10"
                ))
                .body(Body::empty())
                .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(hist_fork["history"].as_array().unwrap().len(), 1);

    // 5. Switch session engine between `acp:claude` (with mode/model) and `api` persistently via PUT .../engine.
    let acp_resp = app
        .clone()
        .oneshot(
            Request::put(format!(
                "/api/agent/intelligence-hub/sessions/{new_sid}/engine"
            ))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "engine": "acp:claude",
                    "mode": "acceptEdits",
                    "model": "claude-sonnet-4"
                })
                .to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(acp_resp.status(), StatusCode::OK);
    let acp_json = read_json(acp_resp).await;
    assert_eq!(acp_json["session"]["engine"]["type"], "acp");
    assert_eq!(acp_json["session"]["engine"]["agent_id"], "claude");
    assert_eq!(acp_json["session"]["acp_mode"], "acceptEdits");
    assert_eq!(acp_json["session"]["acp_model"], "claude-sonnet-4");

    // Updating mode to "" clears acp_mode while preserving acp_model on the same ACP engine.
    let mode_clear_resp = app
        .clone()
        .oneshot(
            Request::put(format!(
                "/api/agent/intelligence-hub/sessions/{new_sid}/engine"
            ))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "engine": "acp:claude", "mode": "" }).to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mode_clear_resp.status(), StatusCode::OK);
    let mode_clear_json = read_json(mode_clear_resp).await;
    assert!(mode_clear_json["session"].get("acp_mode").is_none());
    assert_eq!(mode_clear_json["session"]["acp_model"], "claude-sonnet-4");

    // GET /api/agent/models exposes real ACP modes (no longer hardcoded empty).
    let models_json = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/agent/models")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let claude_entry = models_json["acp_agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "claude")
        .expect("claude ACP agent should be listed");
    assert!(
        !claude_entry["modes"].as_array().unwrap().is_empty(),
        "ACP modes should be surfaced from AcpCatalog"
    );

    // POST /api/agent/{id}/model preserves sessions in returned agent summary.
    let save_model_resp = app
        .clone()
        .oneshot(
            Request::post("/api/agent/intelligence-hub/model")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "model": "mock" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(save_model_resp.status(), StatusCode::OK);
    let save_model_json = read_json(save_model_resp).await;
    assert_eq!(save_model_json["agent"]["model"], "mock");
    assert!(
        save_model_json["agent"]["sessions"]
            .as_array()
            .is_some_and(|s| s.len() >= 2),
        "update_agent_model must preserve sessions in agent summary"
    );

    // POST /api/llm/providers preserves existing api_key when edited with an empty api_key.
    let add_prov = app
        .clone()
        .oneshot(
            Request::post("/api/llm/providers")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "id": "openai-main",
                        "vendor": "openai",
                        "base_url": "https://api.openai.com/v1",
                        "api_key": "sk-secret-keep",
                        "default_protocol": "openai_responses",
                        "enabled": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(add_prov.status(), StatusCode::OK);
    let edit_prov = app
        .clone()
        .oneshot(
            Request::post("/api/llm/providers")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "id": "openai-main",
                        "vendor": "openai",
                        "base_url": "https://api.openai.com/v1",
                        "api_key": "",
                        "default_protocol": "openai_chat",
                        "enabled": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(edit_prov.status(), StatusCode::OK);
    let edit_prov_json = read_json(edit_prov).await;
    assert_eq!(edit_prov_json["provider"]["has_api_key"], true);

    // POST /api/llm/providers/probe & /test resolve saved api_key when api_key is left empty.
    let mock_upstream = axum::Router::new()
        .route(
            "/v1/models",
            axum::routing::get(|headers: axum::http::HeaderMap| async move {
                let ok = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    == Some("Bearer sk-saved-for-probe");
                if ok {
                    (
                        StatusCode::OK,
                        axum::Json(json!({ "data": [{ "id": "local-test-model" }] })),
                    )
                } else {
                    (
                        StatusCode::UNAUTHORIZED,
                        axum::Json(json!({ "error": { "message": "bad auth" } })),
                    )
                }
            }),
        )
        .route(
            "/v1/chat/completions",
            axum::routing::post(|headers: axum::http::HeaderMap| async move {
                let ok = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    == Some("Bearer sk-saved-for-probe");
                if !ok {
                    return axum::response::Response::builder()
                        .status(StatusCode::UNAUTHORIZED)
                        .body(Body::from("unauthorized"))
                        .unwrap();
                }
                let sse = "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"OK\"}}]}\n\ndata: [DONE]\n\n";
                axum::response::Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Body::from(sse))
                    .unwrap()
            }),
        );
    let mock_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    let mock_handle = tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_upstream).await;
    });

    let save_local = app
        .clone()
        .oneshot(
            Request::post("/api/llm/providers")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "id": "local-probe",
                        "vendor": "openai",
                        "base_url": format!("http://{mock_addr}/v1"),
                        "api_key": "sk-saved-for-probe",
                        "default_protocol": "openai_chat",
                        "enabled": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(save_local.status(), StatusCode::OK);

    let probe_resp = app
        .clone()
        .oneshot(
            Request::post("/api/llm/providers/probe")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "id": "local-probe",
                        "vendor": "openai",
                        "base_url": format!("http://{mock_addr}/v1"),
                        "api_key": "",
                        "default_protocol": "openai_chat"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(probe_resp.status(), StatusCode::OK);
    let probe_json = read_json(probe_resp).await;
    assert_eq!(probe_json["ok"], true);
    assert_eq!(probe_json["discovered_count"], 1);
    assert_eq!(probe_json["model_ids"][0], "local-test-model");

    let test_resp = app
        .clone()
        .oneshot(
            Request::post("/api/llm/providers/test")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "id": "local-probe",
                        "vendor": "openai",
                        "base_url": format!("http://{mock_addr}/v1"),
                        "api_key": "",
                        "default_protocol": "openai_chat"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(test_resp.status(), StatusCode::OK);
    let test_json = read_json(test_resp).await;
    assert_eq!(test_json["ok"], true);
    assert_eq!(test_json["model"], "local-test-model");
    assert_eq!(test_json["reply_preview"], "OK");
    mock_handle.abort();

    let back_api_resp = app
        .clone()
        .oneshot(
            Request::put(format!(
                "/api/agent/intelligence-hub/sessions/{new_sid}/engine"
            ))
            .header("content-type", "application/json")
            .body(Body::from(json!({ "engine": "api" }).to_string()))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(back_api_resp.status(), StatusCode::OK);
    let back_api_json = read_json(back_api_resp).await;
    assert_eq!(back_api_json["session"]["engine"]["type"], "api");
    assert!(back_api_json["session"].get("acp_mode").is_none());
    assert!(back_api_json["session"].get("acp_model").is_none());

    // 6. Close non-main session via DELETE, while `main` stays protected (400).
    let del_new = app
        .clone()
        .oneshot(
            Request::delete(format!("/api/agent/intelligence-hub/sessions/{new_sid}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_new.status(), StatusCode::OK);

    let del_main = app
        .clone()
        .oneshot(
            Request::delete("/api/agent/intelligence-hub/sessions/main")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_main.status(), StatusCode::BAD_REQUEST);

    // 7. POST /api/files/trash checks expected_revision (409 on conflict) and moves file into .trash/.
    let bad_rev = app
        .clone()
        .oneshot(
            Request::post("/api/files/trash")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "path": stored_path,
                        "expected_revision": "stale-rev"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_rev.status(), StatusCode::CONFLICT);

    let trash_ok = app
        .clone()
        .oneshot(
            Request::post("/api/files/trash")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "path": stored_path,
                        "expected_revision": stored_rev
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(trash_ok.status(), StatusCode::OK);
    let trash_json = read_json(trash_ok).await;
    let trashed_rel = trash_json["trashed_to"].as_str().unwrap();
    assert!(trashed_rel.starts_with(".trash/"));
    assert!(!dir.path().join(&stored_path).exists());
    assert!(dir.path().join(trashed_rel).is_file());

    // 8. Full workspace file CRUD: mkdir, create, duplicate/copy, rename/move, conflict & self-move guards.
    let mkdir_resp = app
        .clone()
        .oneshot(
            Request::post("/api/files/mkdir")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "path": "projects/crud-demo" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mkdir_resp.status(), StatusCode::OK);
    assert!(dir.path().join("projects/crud-demo").is_dir());

    // Duplicate mkdir returns 409 CONFLICT.
    let mkdir_dup = app
        .clone()
        .oneshot(
            Request::post("/api/files/mkdir")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "path": "projects/crud-demo" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mkdir_dup.status(), StatusCode::CONFLICT);

    // Create file & guard duplicate create.
    let create_file_resp = app
        .clone()
        .oneshot(
            Request::post("/api/files/create")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "path": "projects/crud-demo/hello.txt", "content": "hi" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_file_resp.status(), StatusCode::OK);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("projects/crud-demo/hello.txt")).unwrap(),
        "hi"
    );
    let create_dup = app
        .clone()
        .oneshot(
            Request::post("/api/files/create")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "path": "projects/crud-demo/hello.txt", "content": "overwrite" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_dup.status(), StatusCode::CONFLICT);

    // Copy file and recursive copy directory.
    let copy_resp = app
        .clone()
        .oneshot(
            Request::post("/api/files/copy")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "from": "projects/crud-demo/hello.txt",
                        "to": "projects/crud-demo/hello-copy.txt"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(copy_resp.status(), StatusCode::OK);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("projects/crud-demo/hello-copy.txt")).unwrap(),
        "hi"
    );

    // Rename file & prevent moving a folder into itself.
    let rename_resp = app
        .clone()
        .oneshot(
            Request::post("/api/files/rename")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "from": "projects/crud-demo/hello-copy.txt",
                        "to": "projects/crud-demo/renamed.txt"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rename_resp.status(), StatusCode::OK);
    assert!(!dir
        .path()
        .join("projects/crud-demo/hello-copy.txt")
        .exists());
    assert!(dir.path().join("projects/crud-demo/renamed.txt").is_file());

    let self_move = app
        .clone()
        .oneshot(
            Request::post("/api/files/rename")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "from": "projects/crud-demo",
                        "to": "projects/crud-demo/sub"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(self_move.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn steer_endpoint_queues_instruction_without_interrupting() {
    let dir = tempdir().unwrap();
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
    let projects = ProjectStore::from_shared(shared_db, None).unwrap();
    let caps = CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));

    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
        AcpRuntime::default(),
    );
    let runtime = Runtime::with_custom_client(
        Arc::new(RecordingImageLlm {
            captured_images: Arc::new(Mutex::new(Vec::new())),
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
        dir.path(),
    );
    let app = router(AppState {
        llm,
        runtime,
        workspace_root: dir.path().to_path_buf(),
        bus,
        devices,
        projects,
        config: astmora_server::config::ConfigStore::in_memory().unwrap(),
    });

    let steer_resp = app
        .clone()
        .oneshot(
            Request::post(format!("/api/agent/{HUB_AGENT_ID}/steer"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "session_id": "main",
                        "message": "adjust focus onto regression tests"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(steer_resp.status(), StatusCode::OK);
    let steer_json = read_json(steer_resp).await;
    assert_eq!(steer_json["ok"], true);
    assert_eq!(steer_json["queued"], true);
    assert_eq!(steer_json["queue_len"], 1);
    assert_eq!(steer_json["session_id"], "main");
}

#[tokio::test]
async fn worktree_and_checkpoint_http_routes_lifecycle() {
    let dir = tempdir().unwrap();
    let git_run = |args: &[&str]| {
        let st = std::process::Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?} failed");
    };
    git_run(&["init", "-q", "-b", "main"]);
    git_run(&["config", "user.email", "dev@astmora.local"]);
    git_run(&["config", "user.name", "Astmora"]);
    std::fs::write(dir.path().join("README.md"), "root\n").unwrap();
    git_run(&["add", "README.md"]);
    git_run(&["commit", "-q", "-m", "init"]);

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
    let projects = ProjectStore::from_shared(shared_db, None).unwrap();
    let caps = CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));

    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
        AcpRuntime::default(),
    );
    let runtime = Runtime::with_custom_client(
        Arc::new(RecordingImageLlm {
            captured_images: Arc::new(Mutex::new(Vec::new())),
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
        dir.path(),
    );
    let app = router(AppState {
        llm,
        runtime,
        workspace_root: dir.path().to_path_buf(),
        bus,
        devices,
        projects,
        config: astmora_server::config::ConfigStore::in_memory().unwrap(),
    });

    // 1. Create a standalone isolated worktree session
    let create_resp = app
        .clone()
        .oneshot(
            Request::post(format!("/api/agent/{HUB_AGENT_ID}/sessions"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "title": "wt-feat", "worktree": true }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::OK);
    let created = read_json(create_resp).await;
    let wt_id = created["worktree"]["id"]
        .as_str()
        .expect("worktree id")
        .to_owned();
    let wt_path = PathBuf::from(created["worktree"]["path"].as_str().expect("worktree path"));
    assert!(wt_path.is_dir());

    // 2. Write a file inside the isolated worktree and inspect via /api/worktrees + /diff
    std::fs::write(wt_path.join("src_wt.rs"), "pub fn ok() -> bool { true }\n").unwrap();
    let list_resp = app
        .clone()
        .oneshot(
            Request::get(format!("/api/worktrees?agent_id={HUB_AGENT_ID}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let listed = read_json(list_resp).await;
    assert_eq!(listed["worktrees"].as_array().unwrap().len(), 1);

    let diff_resp = app
        .clone()
        .oneshot(
            Request::get(format!("/api/worktrees/{wt_id}/diff"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(diff_resp.status(), StatusCode::OK);
    let diff_json = read_json(diff_resp).await;
    assert!(diff_json["files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["path"] == "src_wt.rs"));

    // 3. Guarded non-forced discard refuses dirty worktree
    let dirty_discard = app
        .clone()
        .oneshot(
            Request::post(format!("/api/worktrees/{wt_id}/discard"))
                .header("content-type", "application/json")
                .body(Body::from(json!({ "force": false }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dirty_discard.status(), StatusCode::BAD_REQUEST);

    // 4. Squash-merge brings changes into main checkout and cleans worktree
    let merge_resp = app
        .clone()
        .oneshot(
            Request::post(format!("/api/worktrees/{wt_id}/merge"))
                .header("content-type", "application/json")
                .body(Body::from(json!({ "squash": true }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(merge_resp.status(), StatusCode::OK);
    assert!(dir.path().join("src_wt.rs").is_file());
    assert!(!wt_path.exists());

    // 5. Checkpoints list + empty rewind guard
    let cp_list = app
        .clone()
        .oneshot(
            Request::get(format!(
                "/api/agent/{HUB_AGENT_ID}/checkpoints?session_id=main"
            ))
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cp_list.status(), StatusCode::OK);
    assert!(read_json(cp_list).await["checkpoints"]
        .as_array()
        .unwrap()
        .is_empty());

    let empty_rewind = app
        .oneshot(
            Request::post(format!("/api/agent/{HUB_AGENT_ID}/rewind"))
                .header("content-type", "application/json")
                .body(Body::from(json!({ "session_id": "main" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(empty_rewind.status(), StatusCode::BAD_REQUEST);
}
