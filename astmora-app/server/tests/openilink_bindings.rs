use std::sync::Arc;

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
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore,
        HUB_AGENT_ID,
    },
    http::{router, AppState},
    llm::{AcpRuntime, ApiLlmClient, LlmHub, LlmStore},
    memory::MemoryStore,
    projects::ProjectStore,
    runtime::{CompactPolicy, Runtime},
};

async fn read_json(resp: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn build_app(dir: &tempfile::TempDir) -> axum::Router {
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let schedules = astmora_server::domain::ScheduleStore::from_shared(shared_db.clone()).unwrap();
    let collab = astmora_server::domain::CollabStore::from_shared(shared_db.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared_db.clone()).unwrap();
    let projects = ProjectStore::from_shared(shared_db.clone(), None).unwrap();
    let config = astmora_server::config::ConfigStore::from_shared(shared_db.clone()).unwrap();
    let llm_store = LlmStore::from_shared(shared_db).unwrap();
    let capabilities = CapabilityRegistry::discover(dir.path());
    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::from_env(Some(llm_store)).unwrap()),
        AcpRuntime::default(),
    );
    let runtime = Runtime::from_llm_hub(
        &llm,
        agents,
        sessions,
        archive,
        memory,
        tasks,
        schedules,
        collab,
        capabilities,
        CompactPolicy::from_env(),
        dir.path(),
    );
    runtime.register_tool_provider(bus.tool_provider());
    router(AppState {
        runtime,
        llm,
        workspace_root: dir.path().to_path_buf(),
        config,
        bus,
        devices,
        projects,
    })
}

/// B2. WeChat OpeniLink configurable binding table over HTTP: upsert / list / get / delete.
#[tokio::test]
async fn openilink_bindings_crud_over_http() {
    let dir = tempdir().unwrap();
    let app = build_app(&dir).await;

    // 1. Empty list.
    let list = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/openilink/bindings")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(list["bindings"].as_array().unwrap().len(), 0);

    // 2. Upsert a binding.
    let upsert = app
        .clone()
        .oneshot(
            Request::post("/api/openilink/bindings")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "open_id": "oWeChat-0001",
                        "agent_id": "software-lead",
                        "device_id": "dev-1d385aed6ca7",
                        "user_alias": "Max"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upsert.status(), StatusCode::OK);
    let saved = read_json(upsert).await;
    assert_eq!(saved["agent_id"], "software-lead");
    assert_eq!(saved["user_alias"], "Max");
    assert!(!saved["created_at"].as_str().unwrap().is_empty());

    // 3. Upsert same open_id again updates in place (no duplicate rows).
    let upsert2 = app
        .clone()
        .oneshot(
            Request::post("/api/openilink/bindings")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "open_id": "oWeChat-0001",
                        "agent_id": "intelligence-hub",
                        "device_id": "",
                        "user_alias": ""
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upsert2.status(), StatusCode::OK);
    let list2 = read_json(
        app.clone()
            .oneshot(
                Request::get("/api/openilink/bindings")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    let bindings = list2["bindings"].as_array().unwrap();
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0]["agent_id"], "intelligence-hub");

    // 4. GET by open_id.
    let got = app
        .clone()
        .oneshot(
            Request::get("/api/openilink/bindings/oWeChat-0001")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(got.status(), StatusCode::OK);
    let got_json = read_json(got).await;
    assert_eq!(got_json["open_id"], "oWeChat-0001");

    // 5. Missing open_id -> 404.
    let missing = app
        .clone()
        .oneshot(
            Request::get("/api/openilink/bindings/oMissing")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    // 6. Invalid upsert (blank agent_id) -> 400.
    let invalid = app
        .clone()
        .oneshot(
            Request::post("/api/openilink/bindings")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "open_id": "oX", "agent_id": "  " }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);

    // 7. DELETE removes the binding; second delete reports ok=false.
    let del = app
        .clone()
        .oneshot(
            Request::delete("/api/openilink/bindings/oWeChat-0001")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del.status(), StatusCode::OK);
    let del_json = read_json(del).await;
    assert_eq!(del_json["ok"], true);

    let del2 = app
        .clone()
        .oneshot(
            Request::delete("/api/openilink/bindings/oWeChat-0001")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del2.status(), StatusCode::OK);
    assert_eq!(read_json(del2).await["ok"], false);
}
