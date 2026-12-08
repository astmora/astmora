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
    projects::ProjectStore,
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
    let projects = ProjectStore::from_shared(shared, None).unwrap();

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
        projects,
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

    // 3. Create a Main-Session DAG with 2 dependent nodes.
    let create_dag = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/board/dags")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "id": "dag-deploy",
                        "title": "新版发布流水线",
                        "owner_agent_id": HUB_AGENT_ID,
                        "session_id": MAIN_SESSION_ID,
                        "nodes": [
                            { "id": "build", "title": "编译后端与前端", "depends_on": [] },
                            { "id": "restart", "title": "重启常驻服务并验收", "depends_on": ["build"] }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_dag.status(), StatusCode::OK);
    let dag_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(create_dag.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(dag_json["dag"]["status"], "active");
    assert_eq!(dag_json["dag"]["nodes"][0]["status"], "ready");
    assert_eq!(dag_json["dag"]["nodes"][1]["status"], "pending");

    // 4. Start node `build` bound to window `fork-bld1`.
    let start_n1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/board/dags/dag-deploy/nodes/build/start")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "window_agent_id": HUB_AGENT_ID,
                        "window_session_id": "fork-bld1"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(start_n1.status(), StatusCode::OK);

    // 5. GET /api/board returns clean Attention + Active DAG + Schedules snapshot.
    let snap_resp = app
        .clone()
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
    assert_eq!(snap["counts"]["active_dags"], 1);
    assert_eq!(snap["counts"]["running_nodes"], 1);
    assert_eq!(
        snap["active_dags"][0]["nodes"][0]["window_session_id"],
        "fork-bld1"
    );
    assert!(snap["windows"].is_array());
    assert!(snap["schedules"].is_array());
    assert!(snap.get("llm_telemetry").is_none());

    // 6. Complete `build` -> unlocks `restart`; complete `restart` -> auto-archives DAG!
    let done_n1 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/board/dags/dag-deploy/nodes/build/complete")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "result_summary": "build green" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(done_n1.status(), StatusCode::OK);
    let done_n1_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(done_n1.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(done_n1_json["unlocked_node_ids"][0], "restart");
    assert_eq!(done_n1_json["dag_auto_archived"], false);

    let done_n2 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/board/dags/dag-deploy/nodes/restart/complete")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "result_summary": "live ok" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(done_n2.status(), StatusCode::OK);
    let done_n2_json: Value = serde_json::from_slice(
        &axum::body::to_bytes(done_n2.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(done_n2_json["dag_auto_archived"], true);
    assert_eq!(done_n2_json["dag"]["status"], "archived");

    // 7. GET /api/board now shows DAG moved into archived_dags.
    let snap2_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/board")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let snap2: Value = serde_json::from_slice(
        &axum::body::to_bytes(snap2_resp.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(snap2["counts"]["active_dags"], 0);
    assert_eq!(snap2["counts"]["archived_dags"], 1);

    // 8. DELETE archived DAG.
    let del_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/board/dags/dag-deploy")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);
}
