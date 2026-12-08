use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::{net::TcpListener, sync::watch};

use astmora_server::{
    browser::BrowserManager,
    bus::AttentionBus,
    capability::CapabilityRegistry,
    config::ConfigStore,
    daemon::{
        read_daemon_runtime_info, remove_daemon_runtime_info_if_pid, write_daemon_runtime_info,
        DaemonManager, DaemonRuntimeInfo,
    },
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, CredentialStore, DataPaths, HubTaskStore,
        SessionStore,
    },
    http::{router_with_daemon_and_web_access, AppState},
    llm::{
        AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink, LlmClient,
        LlmError, LlmHub, LlmStore, LlmStreamEvent,
    },
    memory::MemoryStore,
    projects::ProjectStore,
    runtime::{CompactPolicy, Runtime, RuntimeMode},
    web_access::ServerWebAccess,
};

struct MockAttachLlm;

#[async_trait]
impl LlmClient for MockAttachLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let reply = format!("attach-ok: {} msgs", req.messages.len());
        if let Some(tx) = events {
            let _ = tx.send(LlmStreamEvent::ContentDelta(reply.clone()));
        }
        Ok(CompletionResponse {
            id: "mock-attach".into(),
            model: req.model,
            provider_id: "mock".into(),
            content: reply,
            ..Default::default()
        })
    }
}

#[tokio::test]
async fn attach_and_resume_discover_daemon_runtime_stream_chat_and_trace() {
    let dir = tempfile::tempdir().unwrap();
    let home_dir = dir.path().join("home");
    let data_dir = dir.path().join(".data");
    let db_path = data_dir.join("test.db");
    let paths = DataPaths::new(data_dir.clone(), db_path);
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();
    let config = ConfigStore::from_shared(shared_db.clone()).unwrap();
    let llm_hub = LlmHub::new(
        Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
        AcpRuntime::default(),
    );
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared_db.clone()).unwrap();
    let projects = ProjectStore::from_shared(shared_db.clone(), None).unwrap();
    let credentials = CredentialStore::from_shared(paths.data_dir(), shared_db).unwrap();
    let capabilities = CapabilityRegistry::discover(dir.path());

    let runtime = Runtime::with_custom_client(
        Arc::new(MockAttachLlm),
        AcpRuntime::default(),
        "mock",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        dir.path(),
    )
    .with_credentials(credentials)
    .with_runtime_mode(RuntimeMode::ConsumerApp)
    .with_capability_plugin_enabled(false);

    let browser = BrowserManager::new(data_dir);
    let web_access = ServerWebAccess::new(config.clone(), dir.path());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://127.0.0.1:{}", addr.port());
    let daemon = DaemonManager::new(
        config.clone(),
        dir.path().to_path_buf(),
        addr.port(),
        addr.to_string(),
    );

    let app = router_with_daemon_and_web_access(
        AppState {
            llm: llm_hub,
            runtime,
            workspace_root: dir.path().to_path_buf(),
            bus,
            devices,
            projects,
            config,
        },
        browser,
        web_access,
        daemon,
    );

    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });

    // Write sanitized daemon discovery file and verify zero secrets serialized.
    let info = DaemonRuntimeInfo {
        pid: std::process::id(),
        origin: origin.clone(),
        bind_addr: addr.to_string(),
        workspace_root: dir.path().display().to_string(),
        started_at: chrono::Utc::now().to_rfc3339(),
        version: "0.1.0".into(),
        git_sha: "e2e".into(),
    };
    let runtime_path = write_daemon_runtime_info(&home_dir, &info).unwrap();
    let raw_file = std::fs::read_to_string(&runtime_path).unwrap();
    assert!(!raw_file.contains("token"));
    assert!(!raw_file.contains("secret"));
    let discovered = read_daemon_runtime_info(&home_dir).unwrap();
    assert_eq!(discovered.origin, origin);

    let client = reqwest::Client::new();
    let health = client
        .get(format!("{}/health", discovered.origin))
        .send()
        .await
        .unwrap();
    assert!(health.status().is_success());

    // Simulate attach chat SSE turn.
    let chat_resp = client
        .post(format!(
            "{}/api/agent/intelligence-hub/chat",
            discovered.origin
        ))
        .json(&json!({ "message": "hello daemon", "session_id": "main" }))
        .send()
        .await
        .unwrap();
    assert!(chat_resp.status().is_success());
    let sse_text = chat_resp.text().await.unwrap();
    assert!(sse_text.contains("\"type\":\"turn_start\""));
    assert!(sse_text.contains("attach-ok:"));
    assert!(sse_text.contains("\"type\":\"done\""));

    // Simulate resume fetching prior entries.
    let sess_val: Value = client
        .get(format!(
            "{}/api/agent/intelligence-hub/sessions/main",
            discovered.origin
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let entries = sess_val["session"]["entries"]
        .as_array()
        .or_else(|| sess_val["entries"].as_array())
        .unwrap();
    assert!(entries.len() >= 2);

    // Simulate /trace, /steer, and /stop.
    let trace_val: Value = client
        .get(format!(
            "{}/api/agent/intelligence-hub/sessions/main/trace?limit=20",
            discovered.origin
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!trace_val["spans"].as_array().unwrap().is_empty());
    assert!(trace_val["summary"]["turn_count"].as_u64().unwrap_or(0) >= 1);

    let steer_resp = client
        .post(format!(
            "{}/api/agent/intelligence-hub/steer",
            discovered.origin
        ))
        .json(&json!({ "message": "keep concise", "session_id": "main" }))
        .send()
        .await
        .unwrap();
    assert!(steer_resp.status().is_success());

    let stop_resp = client
        .post(format!(
            "{}/api/agent/intelligence-hub/stop",
            discovered.origin
        ))
        .json(&json!({ "session_id": "main" }))
        .send()
        .await
        .unwrap();
    assert!(stop_resp.status().is_success());

    remove_daemon_runtime_info_if_pid(&home_dir, std::process::id());
    assert!(!runtime_path.exists());
    server_handle.abort();
}
