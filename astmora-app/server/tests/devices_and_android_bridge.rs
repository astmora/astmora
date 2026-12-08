use std::sync::Arc;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::sync::mpsc;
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

#[tokio::test]
async fn client_presence_registry_lists_renames_forgets_and_exposes_no_remote_control_routes() {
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

    let app = router(AppState {
        runtime,
        llm,
        workspace_root: dir.path().to_path_buf(),
        config,
        bus,
        devices: devices.clone(),
        projects,
    });

    // 1. Register a mobile client connection (chat/notification presence only).
    let (tx, _rx) = mpsc::unbounded_channel::<String>();
    let guard = devices
        .register_connection(
            "android-native-oppo01",
            "mobile",
            Some("android"),
            Some("Test Phone A"),
            Some("192.168.1.217"),
            tx,
        )
        .unwrap();

    // 2. GET /api/devices lists the online mobile client.
    let list_resp = app
        .clone()
        .oneshot(Request::get("/api/devices").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json = read_json(list_resp).await;
    let listed = list_json["devices"].as_array().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["id"], "android-native-oppo01");
    assert_eq!(listed[0]["online"], true);

    // 3. Removed legacy remote-control routes must return 404 (migrated to MoraDesk).
    let cmd_resp = app
        .clone()
        .oneshot(
            Request::post("/api/devices/android-native-oppo01/command")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "command": "device.status" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cmd_resp.status(), StatusCode::NOT_FOUND);

    // (updated) /api/devices/{id}/status now returns the native registry summary (200),
    // replacing the legacy MoraLink-only remote-control bridge behavior.
    let status_resp = app
        .clone()
        .oneshot(
            Request::get("/api/devices/android-native-oppo01/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status_resp.status(), StatusCode::OK);
    let status_json = read_json(status_resp).await;
    assert_eq!(status_json["id"], "android-native-oppo01");
    assert_eq!(status_json["online"], true);
    assert_eq!(status_json["kind"], "android");

    // 4. Rename works while online.
    let rename_resp = app
        .clone()
        .oneshot(
            Request::post("/api/devices/android-native-oppo01")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "name": "我的手机" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rename_resp.status(), StatusCode::OK);
    let renamed = read_json(rename_resp).await;
    assert_eq!(renamed["name"], "我的手机");

    // 5. Online device cannot be forgotten; once disconnected it can be forgotten.
    let forget_online = app
        .clone()
        .oneshot(
            Request::delete("/api/devices/android-native-oppo01")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forget_online.status(), StatusCode::CONFLICT);

    drop(guard);

    let forget_offline = app
        .clone()
        .oneshot(
            Request::delete("/api/devices/android-native-oppo01")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forget_offline.status(), StatusCode::OK);
}
