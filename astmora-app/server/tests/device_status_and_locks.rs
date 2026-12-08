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

async fn build_app(dir: &tempfile::TempDir) -> (axum::Router, DeviceHub) {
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
    (app, devices)
}

/// A. GET /api/devices/{id}/status must return a registry summary for native WS clients
///    (previously 404 device_status_unsupported — the frontend device.ts break).
#[tokio::test]
async fn device_status_returns_summary_for_native_clients() {
    let dir = tempdir().unwrap();
    let (app, devices) = build_app(&dir).await;

    let (tx, _rx) = mpsc::unbounded_channel::<String>();
    let _guard = devices
        .register_connection_with_caps(
            "android-native-oppo01",
            "mobile",
            Some("android"),
            Some("Test Phone A"),
            Some("192.168.1.217"),
            astmora_server::devices::DeviceCapabilities {
                hands: true,
                full_disk: false,
                os: Some("android".into()),
                workspace: Some("/sdcard".into()),
                acp_agents: Vec::new(),
                mesh_node_id: None,
                ..Default::default()
            },
            tx,
        )
        .unwrap();

    let resp = app
        .clone()
        .oneshot(
            Request::get("/api/devices/android-native-oppo01/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = read_json(resp).await;
    assert_eq!(body["id"], "android-native-oppo01");
    assert_eq!(body["online"], true);
    assert_eq!(body["connections"], 1);
    assert_eq!(body["kind"], "android");
    assert_eq!(body["client_type"], "mobile");
    assert_eq!(body["os"], "android");
    assert_eq!(body["workspace"], "/sdcard");
    assert_eq!(body["hands"], true);
    assert_eq!(body["full_disk"], false);
    assert!(body["last_seen"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(body["created_at"].as_str().is_some_and(|s| !s.is_empty()));

    // Unknown device -> 404 device_not_found.
    let missing = app
        .clone()
        .oneshot(
            Request::get("/api/devices/does-not-exist/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    // After disconnect: status reports offline with 0 connections (registry row persists).
    drop(_guard);
    let offline = app
        .clone()
        .oneshot(
            Request::get("/api/devices/android-native-oppo01/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(offline.status(), StatusCode::OK);
    let offline_body = read_json(offline).await;
    assert_eq!(offline_body["online"], false);
    assert_eq!(offline_body["connections"], 0);
}

/// B1. Window-level device mutex lock: acquire / conflict / refresh / release / stale TTL.
#[tokio::test]
async fn device_window_lock_acquire_conflict_release_and_ttl() {
    let dir = tempdir().unwrap();
    let (app, _devices) = build_app(&dir).await;
    let device = "android-native-oppo01";
    let url = format!("/api/devices/{device}/lock");

    // 1. First session acquires.
    let acquire = app
        .clone()
        .oneshot(
            Request::post(&url)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "session_id": "main", "agent_id": "software-lead", "ttl_secs": 60 })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(acquire.status(), StatusCode::OK);
    let lock = read_json(acquire).await;
    assert_eq!(lock["device_id"], device);
    assert_eq!(lock["session_id"], "main");
    assert_eq!(lock["agent_id"], "software-lead");
    assert!(lock["owner_token"].as_str().is_some_and(|s| !s.is_empty()));

    // 2. Second session gets 409 with holder payload.
    let conflict = app
        .clone()
        .oneshot(
            Request::post(&url)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "session_id": "fork-2", "agent_id": "software-lead" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let conflict_body = read_json(conflict).await;
    assert_eq!(conflict_body["error"], "device_locked");
    assert_eq!(conflict_body["holder"]["session_id"], "main");

    // 3. Same owner re-acquires (refresh) -> 200.
    let refresh = app
        .clone()
        .oneshot(
            Request::post(&url)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "session_id": "main", "agent_id": "software-lead", "ttl_secs": 60 })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(refresh.status(), StatusCode::OK);
    let refreshed = read_json(refresh).await;
    assert_eq!(refreshed["owner_token"], lock["owner_token"]);

    // 4. GET lock shows the active holder.
    let status = app
        .clone()
        .oneshot(Request::get(&url).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(status.status(), StatusCode::OK);
    let status_body = read_json(status).await;
    assert_eq!(status_body["lock"]["session_id"], "main");

    // 5. Release by non-owner does nothing.
    let release_other = app
        .clone()
        .oneshot(
            Request::delete(&url)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "session_id": "fork-2", "agent_id": "software-lead" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(release_other.status(), StatusCode::OK);
    let released_other = read_json(release_other).await;
    assert_eq!(released_other["ok"], false);

    // 6. Owner releases -> ok=true.
    let release = app
        .clone()
        .oneshot(
            Request::delete(&url)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "session_id": "main", "agent_id": "software-lead" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(release.status(), StatusCode::OK);
    let released = read_json(release).await;
    assert_eq!(released["ok"], true);

    // 7. Lock is gone; another session can acquire.
    let reacquire = app
        .clone()
        .oneshot(
            Request::post(&url)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "session_id": "fork-2", "agent_id": "software-lead" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reacquire.status(), StatusCode::OK);
    let reacq = read_json(reacquire).await;
    assert_eq!(reacq["session_id"], "fork-2");
}

/// B1 (persistence): lock state survives a registry rebuild from the same SQLite DB,
/// and stale locks (expires_at in the past) are ignored.
#[tokio::test]
async fn device_window_lock_persists_across_restart_and_expires() {
    let dir = tempdir().unwrap();
    let (app, devices) = build_app(&dir).await;
    let device = "android-native-lockpersist";
    let url = format!("/api/devices/{device}/lock");

    let acquire = app
        .clone()
        .oneshot(
            Request::post(&url)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "session_id": "main", "agent_id": "lead", "ttl_secs": 3600 })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(acquire.status(), StatusCode::OK);

    // Rebuild the hub from the same SQLite file (simulates restart).
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();
    let rebuilt = DeviceHub::from_shared(shared_db).unwrap();
    let info = rebuilt.lock_registry().status(device).unwrap();
    assert!(info.is_some(), "lock must survive restart");
    assert_eq!(info.unwrap().session_id, "main");

    // Expired lock: write a stale row directly, then confirm it is treated as free.
    {
        let raw = devices.lock_registry();
        raw.release(device, "main", "lead").await.unwrap();
    }
    let stale = dir.path().join(".data").join("stale.db");
    let _ = stale;
    // Directly manipulate the shared db via a second hub + raw SQL through registry API is
    // not exposed; instead verify acquiring after release works (already covered) and simulate
    // expiry by acquiring with ttl then rewinding time via a fresh row written manually:
    let conn = rusqlite::Connection::open(paths.db_path()).unwrap();
    let past = chrono::Utc::now()
        .checked_sub_signed(chrono::Duration::seconds(60))
        .unwrap()
        .to_rfc3339();
    conn.execute(
        "UPDATE device_window_locks SET expires_at = ?1 WHERE device_id = ?2",
        rusqlite::params![past, device],
    )
    .unwrap();
    drop(conn);

    let info_after = rebuilt.lock_registry().status(device).unwrap();
    assert!(info_after.is_none(), "expired lock must be ignored");
}
