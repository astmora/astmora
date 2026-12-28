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
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore,
        HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    http::{router, AppState},
    llm::{AcpRuntime, ApiLlmClient, LlmHub, LlmStore},
    memory::MemoryStore,
    runtime::{CompactPolicy, Runtime},
};

#[tokio::test]
async fn board_http_attention_lifo_and_dag_auto_archive_roundtrip() {
    let tmp = tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&ws).unwrap();

    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let shared = open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let archive = ArchiveStore::from_shared(shared.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared.clone()).unwrap();
    let shared_db_state = shared;

    let core_caps =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../astmora-core/capabilities");
    let caps = CapabilityRegistry::new(&core_caps);
    let llm_store = LlmStore::open_in_memory().ok();
    let api_client = Arc::new(ApiLlmClient::from_env(llm_store).unwrap());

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
        shared_db: shared_db_state,
        config: astmora_server::config::ConfigStore::in_memory().unwrap(),
    });

    // 1. Set window focus A, then switch to B -> A is pushed onto LIFO deferred_stack!
    let focus_a = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/board/attention")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "agent_id": HUB_AGENT_ID,
                        "session_id": MAIN_SESSION_ID,
                        "action": "focus",
                        "title": "重构 DAG 拓扑看板"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(focus_a.status(), StatusCode::OK);

    let switch_b = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/board/attention")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "agent_id": HUB_AGENT_ID,
                        "session_id": MAIN_SESSION_ID,
                        "action": "focus",
                        "title": "处理线上紧急告警"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(switch_b.status(), StatusCode::OK);
    let switch_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(switch_b.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(switch_json["action"], "switched");
    assert_eq!(
        switch_json["attention"]["current_focus"]["title"],
        "处理线上紧急告警"
    );
    assert_eq!(
        switch_json["attention"]["deferred_stack"][0]["title"],
        "重构 DAG 拓扑看板"
    );

    // 2. Complete B -> auto-pops A back into current_focus!
    let complete_b = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/board/attention")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "agent_id": HUB_AGENT_ID,
                        "session_id": MAIN_SESSION_ID,
                        "action": "complete",
                        "summary": "已止血"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(complete_b.status(), StatusCode::OK);
    let complete_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(complete_b.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(complete_json["resumed_next"]["title"], "重构 DAG 拓扑看板");
    assert_eq!(
        complete_json["attention"]["current_focus"]["title"],
        "重构 DAG 拓扑看板"
    );
    assert_eq!(
        complete_json["attention"]["deferred_stack"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // 3. Retired `/api/board/dags` route returns 404 (replaced by Unified Task Center `/api/tasks`).
    let retired_dag = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/board/dags")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "id": "dag-deploy",
                        "title": "retired dag",
                        "nodes": []
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(retired_dag.status(), StatusCode::NOT_FOUND);

    // 4. GET /api/board returns clean Attention + Schedules snapshot.
    let snap_resp = app
        .oneshot(
            Request::builder()
                .uri("/api/board")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(snap_resp.status(), StatusCode::OK);
    let snap: Value = serde_json::from_slice(
        &axum::body::to_bytes(snap_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(snap["windows"].is_array());
    assert!(snap["schedules"].is_array());
    assert!(snap.get("active_dags").is_none());
    assert!(snap.get("archived_dags").is_none());
    assert!(snap.get("llm_telemetry").is_none());
}
