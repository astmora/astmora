use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use axum::{
    body::Body,
    http::{HeaderMap, Request, StatusCode},
    routing::get,
    Json, Router,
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
        open_shared_sqlite, AgentStore, ArchiveStore, CredentialStore, DataPaths, HubTaskStore,
        SessionStore, HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    http::{router, AppState},
    llm::{
        AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink, LlmClient,
        LlmError, LlmHub, LlmStore, ToolCall,
    },
    memory::MemoryStore,
    projects::ProjectStore,
    runtime::{CompactPolicy, Runtime, RuntimeEvent, SecurityPolicy, TurnRequest},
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
            id: "cred-test".into(),
            model: req.model,
            provider_id: "mock".into(),
            content: "ok".into(),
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
async fn credentials_http_crud_reveal_connectivity_test_and_audit() {
    // Local mock external service checking Authorization header
    let ext_app = Router::new().route(
        "/ping",
        get(|headers: HeaderMap| async move {
            let auth = headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_owned();
            if auth == "Bearer ghp_server_test_secret_1234" {
                (StatusCode::OK, Json(json!({ "ok": true, "echo": auth })))
            } else {
                (StatusCode::UNAUTHORIZED, Json(json!({ "ok": false })))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ext_addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, ext_app).await.unwrap();
    });
    let ext_base = format!("http://127.0.0.1:{}/ping", ext_addr.port());

    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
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
    let projects = ProjectStore::from_shared(shared.clone(), None).unwrap();
    let config = ConfigStore::from_shared(shared.clone()).unwrap();
    let creds = CredentialStore::from_shared(paths.data_dir(), shared).unwrap();

    let core_caps =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../astmora-core/capabilities");
    let caps = CapabilityRegistry::new(&core_caps);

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
        dir.path(),
    )
    .with_credentials(creds);

    let app = router(AppState {
        llm,
        runtime,
        workspace_root: dir.path().to_path_buf(),
        bus,
        devices,
        projects,
        config,
    });

    // 1. Create credential via POST /api/credentials
    let create_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/credentials")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "id": "gh-prod",
                        "name": "GitHub Prod",
                        "kind": "bearer_token",
                        "system": "github",
                        "base_url": ext_base,
                        "secrets": { "token": "ghp_server_test_secret_1234" },
                        "env_mapping": { "token": "GITHUB_TOKEN" },
                        "require_approval": false
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::OK);
    let created = read_json(create_resp).await;
    assert_eq!(created["credential"]["id"], "gh-prod");
    assert_eq!(
        created["credential"]["secret_previews"]["token"],
        "ghp_••••1234"
    );

    // 2. List credentials must never return plaintext
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/credentials")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json = read_json(list_resp).await;
    assert_eq!(list_json["summary"]["total"], 1);
    assert!(!list_json
        .to_string()
        .contains("ghp_server_test_secret_1234"));

    // 3. Update metadata with blank secret preserves encrypted value
    let upd_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/credentials/gh-prod")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "id": "gh-prod",
                        "description": "Updated desc",
                        "secrets": { "token": "" },
                        "merge_secrets": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upd_resp.status(), StatusCode::OK);
    let upd_json = read_json(upd_resp).await;
    assert_eq!(upd_json["credential"]["description"], "Updated desc");

    // 4. Connectivity test against mock external server succeeds AND scrubs echoed token
    let test_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/credentials/gh-prod/test")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(test_resp.status(), StatusCode::OK);
    let test_json = read_json(test_resp).await;
    assert_eq!(test_json["ok"], true);
    assert_eq!(test_json["status"], 200);
    assert!(!test_json
        .to_string()
        .contains("ghp_server_test_secret_1234"));
    assert!(test_json["body"]
        .as_str()
        .unwrap()
        .contains("[REDACTED:gh-prod]"));

    // 5. Audited reveal returns decrypted secret
    let reveal_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/credentials/gh-prod/reveal")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reveal_resp.status(), StatusCode::OK);
    let reveal_json = read_json(reveal_resp).await;
    assert_eq!(
        reveal_json["secrets"]["token"],
        "ghp_server_test_secret_1234"
    );

    // 6. Audit logs contain save, update, test, reveal
    let audit_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/credentials/gh-prod/audit")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(audit_resp.status(), StatusCode::OK);
    let audit_json = read_json(audit_resp).await;
    let actions: Vec<&str> = audit_json["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["action"].as_str())
        .collect();
    assert!(actions.contains(&"save"));
    assert!(actions.contains(&"update"));
    assert!(actions.contains(&"test"));
    assert!(actions.contains(&"reveal"));

    // 7. Delete credential -> subsequent GET returns 404
    let del_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/credentials/gh-prod")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);

    let get_after_del = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/credentials/gh-prod")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_after_del.status(), StatusCode::NOT_FOUND);
}

struct ScriptedTurnLlm {
    responses: Mutex<VecDeque<CompletionResponse>>,
}

impl ScriptedTurnLlm {
    fn new(responses: Vec<CompletionResponse>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(VecDeque::from(responses)),
        })
    }
}

#[async_trait]
impl LlmClient for ScriptedTurnLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        _events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let next = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(CompletionResponse {
                id: "done".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "done".into(),
                ..Default::default()
            });
        Ok(next)
    }
}

#[tokio::test]
async fn credential_requests_http_list_submit_existing_and_cancel() {
    let dir = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(dir.path().join(".data"));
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
    let projects = ProjectStore::from_shared(shared.clone(), None).unwrap();
    let config = ConfigStore::from_shared(shared.clone()).unwrap();
    let creds = CredentialStore::from_shared(paths.data_dir(), shared).unwrap();

    let core_caps =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../astmora-core/capabilities");
    let caps = CapabilityRegistry::new(&core_caps);

    let scripted = ScriptedTurnLlm::new(vec![
        // 1. Agent asks for SSH credentials -> UI submits new encrypted credential
        CompletionResponse {
            id: "r1".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![ToolCall {
                id: "tc1".into(),
                name: "credential".into(),
                arguments: json!({
                    "action": "request_input",
                    "id": "prod-ssh",
                    "kind": "ssh_key",
                    "reason": "需要 SSH 登录生产机",
                    "public_fields": { "host": "10.0.1.8", "username": "root" }
                }),
            }],
            ..Default::default()
        },
        // 2. Agent asks for another SSH credential -> UI binds existing `prod-ssh`
        CompletionResponse {
            id: "r2".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![ToolCall {
                id: "tc2".into(),
                name: "credential".into(),
                arguments: json!({
                    "action": "request_input",
                    "id": "backup-ssh",
                    "kind": "ssh_key",
                    "reason": "需要备机 SSH"
                }),
            }],
            ..Default::default()
        },
        // 3. Agent asks for DB credential -> UI cancels
        CompletionResponse {
            id: "r3".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            tool_calls: vec![ToolCall {
                id: "tc3".into(),
                name: "credential".into(),
                arguments: json!({
                    "action": "request_input",
                    "id": "prod-db",
                    "kind": "database",
                    "reason": "需要数据库只读凭证"
                }),
            }],
            ..Default::default()
        },
        CompletionResponse {
            id: "r4".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: "http credential prompt flow ok".into(),
            ..Default::default()
        },
    ]);

    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
        AcpRuntime::default(),
    );
    let runtime = Runtime::with_custom_client(
        scripted,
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
    )
    .with_credentials(creds);

    let mut policy = SecurityPolicy::workspace_write();
    policy.allow_interactive_approvals = true;
    runtime.set_security_policy(policy);

    let app = router(AppState {
        llm,
        runtime: runtime.clone(),
        workspace_root: dir.path().to_path_buf(),
        bus,
        devices,
        projects,
        config,
    });

    let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel();
    let app_driver = app.clone();
    let driver = tokio::spawn(async move {
        let mut step = 0usize;
        while let Some(ev) = ev_rx.recv().await {
            if let RuntimeEvent::CredentialRequired {
                request_id,
                credential_id,
                ..
            } = ev
            {
                // Verify GET /api/credentials/requests lists the pending popup
                let list_resp = app_driver
                    .clone()
                    .oneshot(
                        Request::builder()
                            .method("GET")
                            .uri("/api/credentials/requests")
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(list_resp.status(), StatusCode::OK);
                let list_json = read_json(list_resp).await;
                assert_eq!(list_json["pending_count"], 1);
                assert_eq!(list_json["items"][0]["id"], request_id);

                if credential_id == "prod-ssh" {
                    // Submit nested `{ credential: ... }` exactly like GlobalCredentialPromptModal
                    let submit_resp = app_driver
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method("POST")
                                .uri(format!("/api/credentials/requests/{request_id}/submit"))
                                .header("content-type", "application/json")
                                .body(Body::from(
                                    json!({
                                        "credential": {
                                            "id": "prod-ssh",
                                            "name": "生产机 SSH",
                                            "kind": "ssh_key",
                                            "system": "ssh",
                                            "public_fields": {
                                                "host": "10.0.1.8",
                                                "port": "22",
                                                "username": "root"
                                            },
                                            "secrets": {
                                                "private_key": "-----BEGIN OPENSSH PRIVATE KEY-----\nHTTP_MODAL_SECRET_112233\n-----END OPENSSH PRIVATE KEY-----"
                                            }
                                        }
                                    })
                                    .to_string(),
                                ))
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(submit_resp.status(), StatusCode::OK);
                    let submit_json = read_json(submit_resp).await;
                    assert_eq!(submit_json["ok"], true);
                    assert_eq!(submit_json["credential"]["id"], "prod-ssh");
                    assert!(!submit_json.to_string().contains("HTTP_MODAL_SECRET_112233"));
                    step += 1;
                } else if credential_id == "backup-ssh" {
                    // Bind an already-saved credential via `{ use_existing_id }`
                    let submit_resp = app_driver
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method("POST")
                                .uri(format!("/api/credentials/requests/{request_id}/submit"))
                                .header("content-type", "application/json")
                                .body(Body::from(
                                    json!({ "use_existing_id": "prod-ssh" }).to_string(),
                                ))
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(submit_resp.status(), StatusCode::OK);
                    let submit_json = read_json(submit_resp).await;
                    assert_eq!(submit_json["credential"]["id"], "prod-ssh");
                    step += 1;
                } else if credential_id == "prod-db" {
                    // Cancel via POST /api/credentials/requests/{id}/cancel
                    let cancel_resp = app_driver
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method("POST")
                                .uri(format!("/api/credentials/requests/{request_id}/cancel"))
                                .header("content-type", "application/json")
                                .body(Body::from(json!({ "reason": "user skipped" }).to_string()))
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(cancel_resp.status(), StatusCode::OK);
                    let cancel_json = read_json(cancel_resp).await;
                    assert_eq!(cancel_json["cancelled"], true);
                    step += 1;
                    break;
                }
            }
        }
        step
    });

    let out = runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "connect ssh and db".into(),
                images: vec![],
                model_override: None,
            },
            Some(ev_tx),
        )
        .await
        .unwrap();
    assert_eq!(out.content, "http credential prompt flow ok");
    assert_eq!(driver.await.unwrap(), 3);

    // Confirm queue is completely drained after resolution
    let list_after = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/credentials/requests")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let list_after_json = read_json(list_after).await;
    assert_eq!(list_after_json["pending_count"], 0);
}
