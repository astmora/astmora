use std::{net::SocketAddr, sync::Arc};

use async_trait::async_trait;
use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{Request, StatusCode},
    Router,
};
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::sync::{watch, Mutex};
use tower::util::ServiceExt;

use astmora_server::{
    browser::BrowserManager,
    bus::AttentionBus,
    capability::CapabilityRegistry,
    channels::{crypto::hmac_sha256_hex, ChannelManager},
    config::ConfigStore,
    daemon::{DaemonManager, UpdateDaemonAuthRequest},
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentConfig, AgentStore, ArchiveStore, CreateScheduleRequest,
        CredentialKind, CredentialStore, DataPaths, DelayUnit, HubTaskStore, ScheduleDelay,
        ScheduleTarget, SessionStore, UpsertCredentialRequest,
    },
    groups::GroupManager,
    http::{router_with_all_extensions_daemon_mesh_groups_wecom_and_channels, AppState},
    llm::{
        AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink, LlmClient,
        LlmError, LlmHub, LlmStore, MessageRole,
    },
    memory::MemoryStore,
    mesh::MeshManager,
    runtime::{CompactPolicy, Runtime, RuntimeMode, SecurityPolicy},
    web_access::ServerWebAccess,
    wecom::WeComBridge,
};

#[derive(Clone)]
struct EchoLlm {
    calls: Arc<Mutex<Vec<String>>>,
}

impl EchoLlm {
    fn new() -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

#[async_trait]
impl LlmClient for EchoLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        _events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let last_user = req
            .messages
            .iter()
            .rev()
            .find(|m| m.role == MessageRole::User)
            .map(|m| m.content.clone())
            .unwrap_or_default();
        self.calls.lock().await.push(last_user.clone());
        Ok(CompletionResponse {
            id: "echo-trig-1".into(),
            model: req.model,
            provider_id: "echo".into(),
            content: format!("echo-reply: {last_user}"),
            ..Default::default()
        })
    }
}

struct TestHarness {
    app: Router,
    runtime: Runtime,
    bus: AttentionBus,
    daemon: DaemonManager,
    credentials: CredentialStore,
    llm_calls: Arc<Mutex<Vec<String>>>,
    _tmp: tempfile::TempDir,
}

async fn setup_harness(security: SecurityPolicy) -> TestHarness {
    let tmp = tempdir().unwrap();
    let workspace_root = tmp.path().join("workspace");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&workspace_root).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    let paths = DataPaths::from_data_dir(data_dir.clone());
    let shared_db = open_shared_sqlite(paths.db_path()).unwrap();
    let config = ConfigStore::from_shared(shared_db.clone()).unwrap();
    let credentials = CredentialStore::from_shared(paths.data_dir(), shared_db.clone()).unwrap();
    let llm_store = LlmStore::from_shared(shared_db.clone()).unwrap();
    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::new(Some(llm_store), "echo").unwrap()),
        AcpRuntime::default(),
    );

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let mut ops = AgentConfig::default_hub();
    ops.id = "ops-bot".to_owned();
    ops.name = "运维助手".to_owned();
    ops.is_hub = false;
    agents.create(ops).unwrap();

    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::from_shared(shared_db.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone()).unwrap();
    let bus = AttentionBus::from_shared(shared_db.clone()).unwrap();
    let devices = DeviceHub::from_shared(shared_db.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(&workspace_root);

    let echo_llm = Arc::new(EchoLlm::new());
    let llm_calls = echo_llm.calls.clone();

    let runtime = Runtime::with_custom_client(
        echo_llm,
        AcpRuntime::default(),
        "echo-model",
        agents,
        sessions,
        archive,
        memory,
        tasks,
        capabilities,
        CompactPolicy::default(),
        &workspace_root,
    )
    .with_credentials(credentials.clone())
    .with_runtime_mode(RuntimeMode::ConsumerApp);
    runtime.set_security_policy(security);

    let browser_mgr = BrowserManager::new(data_dir.clone());
    let web_access = ServerWebAccess::new(config.clone(), &workspace_root);
    let daemon = DaemonManager::new(
        config.clone(),
        workspace_root.clone(),
        8000,
        "127.0.0.1:8000".to_owned(),
    );
    let mesh = MeshManager::new(config.clone(), tmp.path().join("home"));
    let groups = GroupManager::new(config.clone(), mesh.clone(), bus.clone());
    let wecom = WeComBridge::new(runtime.clone(), config.clone(), credentials.clone());
    let channels = ChannelManager::new(data_dir, runtime.clone(), bus.clone()).unwrap();

    let app = router_with_all_extensions_daemon_mesh_groups_wecom_and_channels(
        AppState {
            llm,
            runtime: runtime.clone(),
            workspace_root,
            bus: bus.clone(),
            devices,
            shared_db,
            config,
        },
        browser_mgr,
        web_access,
        daemon.clone(),
        mesh,
        groups,
        wecom,
        channels,
    );

    TestHarness {
        app,
        runtime,
        bus,
        daemon,
        credentials,
        llm_calls,
        _tmp: tmp,
    }
}

async fn send_json(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    extra_headers: &[(&str, &str)],
    remote_ip: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let req_body = if let Some(v) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(v.to_string())
    } else {
        Body::empty()
    };
    let mut req = builder.body(req_body).unwrap();
    if let Some(ip) = remote_ip {
        let addr: SocketAddr = format!("{ip}:54321").parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(addr));
    }
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let parsed = serde_json::from_slice::<Value>(&bytes).unwrap_or(json!({
        "raw": String::from_utf8_lossy(&bytes).to_string()
    }));
    (status, parsed)
}

#[tokio::test]
async fn unified_triggers_crud_cron_preview_and_agent_schedule_aggregation() {
    let h = setup_harness(SecurityPolicy::workspace_write()).await;

    // Seed an Agent-created schedule in core ScheduleStore to verify unified listing
    h.runtime
        .create_schedule(
            CreateScheduleRequest {
                agent_id: "ops-bot".into(),
                target: ScheduleTarget::Main,
                content: "半小时后检查部署状态".into(),
                capability: None,
                delay: Some(ScheduleDelay {
                    amount: 30,
                    unit: DelayUnit::Minute,
                }),
                run_at: None,
                cron: None,
                created_by: "agent:ops-bot".into(),
            },
            None,
        )
        .unwrap();

    // 1. Cron preview validates and returns 5 upcoming local/utc timestamps
    let (st, preview) = send_json(
        &h.app,
        "POST",
        "/api/triggers/preview-cron",
        Some(json!({ "cron": "0 9 * * 1-5", "count": 5 })),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "preview={preview}");
    assert_eq!(preview["fires"].as_array().unwrap().len(), 5);

    // 2. Create a schedule trigger targeting `agent_message`
    let (st, created) = send_json(
        &h.app,
        "POST",
        "/api/triggers",
        Some(json!({
            "name": "每日晨检",
            "description": "每天早上 9 点让运维助手巡检",
            "source_kind": "schedule",
            "source_config": { "mode": "cron", "cron": "0 9 * * *" },
            "action_kind": "agent_message",
            "action_config": {
                "agent_id": "ops-bot",
                "message_template": "开始巡检：{{payload.scope}}",
                "session_target": "background"
            }
        })),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "created={created}");
    let trig_id = created["trigger"]["id"].as_str().unwrap().to_owned();
    assert!(created["trigger"]["next_fire_at"].as_str().is_some());

    // 3. Unified overview lists our trigger + the agent schedule + system builtins + system methods
    let (st, overview) = send_json(&h.app, "GET", "/api/triggers", None, &[], None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(overview["summary"]["total"].as_u64(), Some(1));
    assert_eq!(overview["summary"]["schedule_count"].as_u64(), Some(1));
    assert_eq!(overview["summary"]["agent_schedule_count"].as_u64(), Some(1));
    assert!(overview["system_builtins"].as_array().unwrap().len() >= 4);
    assert!(overview["system_methods"].as_array().unwrap().len() >= 6);

    // 4. Manual test fire executes agent turn with template interpolation
    let (st, fire_resp) = send_json(
        &h.app,
        "POST",
        &format!("/api/triggers/{trig_id}/fire"),
        Some(json!({ "sync": true, "payload": { "scope": "prod-cluster" } })),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "fire={fire_resp}");
    assert_eq!(fire_resp["run"]["status"], "ok");
    assert!(fire_resp["run"]["output_summary"]
        .as_str()
        .unwrap()
        .contains("prod-cluster"));
    assert_eq!(h.llm_calls.lock().await.len(), 1);

    // 5. Toggle disable clears next_fire_at; delete removes trigger
    let (st, toggled) = send_json(
        &h.app,
        "POST",
        &format!("/api/triggers/{trig_id}/toggle"),
        Some(json!({ "enabled": false })),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(toggled["trigger"]["enabled"], false);
    assert!(toggled["trigger"]["next_fire_at"].is_null());

    let (st, _) = send_json(
        &h.app,
        "DELETE",
        &format!("/api/triggers/{trig_id}"),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn external_webhook_auth_exemption_hmac_filter_dedup_and_system_method() {
    let h = setup_harness(SecurityPolicy::workspace_write()).await;

    // Enable remote auth to prove `/api/triggers/hook/{slug}` is exempted from remote device-token auth
    // and authenticates strictly via its own secret.
    h.daemon
        .update_settings(UpdateDaemonAuthRequest {
            require_remote_auth: Some(true),
            name: None,
            public_urls: None,
        })
        .unwrap();

    // Create external trigger -> system_method `bus.publish_notice`
    let (st, created) = send_json(
        &h.app,
        "POST",
        "/api/triggers",
        Some(json!({
            "name": "告警 Webhook 通知",
            "source_kind": "external",
            "source_config": {
                "slug": "alert-hook",
                "auth_mode": "secret",
                "filter_path": "severity",
                "filter_equals": "critical",
                "sync_response": true
            },
            "action_kind": "system_method",
            "action_config": {
                "method": "bus.publish_notice",
                "params": {
                    "title": "告警：{{payload.service}}",
                    "detail": "原因：{{payload.reason}}",
                    "level": "warning"
                }
            }
        })),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "created={created}");
    let trig_id = created["trigger"]["id"].as_str().unwrap().to_owned();
    let secret = created["external_secret"].as_str().unwrap().to_owned();
    assert!(secret.starts_with("ast_trig_"));
    assert_eq!(
        created["trigger"]["webhook_path"],
        "/api/triggers/hook/alert-hook"
    );

    // 1. Public IP without secret -> 401 Unauthorized (NOT blocked by remote_auth_middleware as 403/device-token)
    let (st, _) = send_json(
        &h.app,
        "POST",
        "/api/triggers/hook/alert-hook",
        Some(json!({ "severity": "critical", "service": "api" })),
        &[],
        Some("203.0.113.10"),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 2. Valid Bearer token but non-matching filter -> skipped with 200 OK
    let bearer = format!("Bearer {secret}");
    let (st, skipped) = send_json(
        &h.app,
        "POST",
        "/api/triggers/hook/alert-hook",
        Some(json!({ "severity": "info", "service": "api" })),
        &[("authorization", &bearer)],
        Some("203.0.113.10"),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "skipped={skipped}");
    assert_eq!(skipped["skipped"], true);
    assert_eq!(skipped["matched"], false);

    // 3. Valid HMAC signature + matching payload -> publishes notice on AttentionBus!
    let raw_payload = json!({
        "severity": "critical",
        "service": "billing-db",
        "reason": "disk 95%"
    });
    let raw_bytes = raw_payload.to_string();
    let sig = format!(
        "sha256={}",
        hmac_sha256_hex(secret.as_bytes(), raw_bytes.as_bytes())
    );
    let (st, ok_resp) = send_json(
        &h.app,
        "POST",
        "/api/triggers/hook/alert-hook",
        Some(raw_payload.clone()),
        &[
            ("x-astmora-signature-256", &sig),
            ("x-idempotency-key", "evt-1001"),
        ],
        Some("203.0.113.10"),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ok_resp={ok_resp}");
    assert_eq!(ok_resp["ok"], true);
    assert_eq!(ok_resp["status"], "ok");

    let notices = h.bus.list_notices(20).unwrap();
    assert!(
        notices
            .items
            .iter()
            .any(|n| n.title == "告警：billing-db" && n.detail.contains("disk 95%")),
        "expected published notice, got {notices:?}"
    );

    // 4. Same idempotency key -> deduplicated
    let (st, dup) = send_json(
        &h.app,
        "POST",
        "/api/triggers/hook/alert-hook",
        Some(raw_payload),
        &[
            ("x-trigger-token", &secret),
            ("x-idempotency-key", "evt-1001"),
        ],
        Some("203.0.113.10"),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dup["deduplicated"], true);

    // 5. Rotate secret invalidates old secret
    let (st, rot) = send_json(
        &h.app,
        "POST",
        &format!("/api/triggers/{trig_id}/rotate-secret"),
        None,
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let new_secret = rot["external_secret"].as_str().unwrap().to_owned();
    assert_ne!(new_secret, secret);

    let (st, _) = send_json(
        &h.app,
        "POST",
        "/api/triggers/hook/alert-hook",
        Some(json!({ "severity": "critical", "service": "x" })),
        &[("x-trigger-token", &secret)],
        Some("203.0.113.10"),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn script_trigger_injects_vault_secret_with_redaction_and_respects_readonly_policy() {
    // Part A: WorkspaceWrite executes script, passes stdin JSON & Vault env, redacts secret in output
    let h = setup_harness(SecurityPolicy::workspace_write()).await;
    let secret_val = "sk_super_secret_trigger_token_998877";
    let mut secrets = std::collections::BTreeMap::new();
    secrets.insert("token".to_owned(), secret_val.to_owned());
    let mut env_map = std::collections::BTreeMap::new();
    env_map.insert("token".to_owned(), "MY_API_TOKEN".to_owned());
    h.credentials
        .upsert(UpsertCredentialRequest {
            id: "demo-api-cred".into(),
            name: Some("Demo API".into()),
            kind: Some(CredentialKind::ApiKey),
            system: Some("demo".into()),
            base_url: None,
            allowed_hosts: None,
            tags: None,
            description: None,
            scope: None,
            public_fields: None,
            secrets: Some(secrets),
            merge_secrets: false,
            remove_secret_fields: Vec::new(),
            env_mapping: Some(env_map),
            auth_spec: None,
            require_approval: Some(false),
            enabled: Some(true),
            expires_at: None,
            created_by: Some("user".into()),
        })
        .unwrap();

    let (st, created) = send_json(
        &h.app,
        "POST",
        "/api/triggers",
        Some(json!({
            "name": "脚本测试",
            "source_kind": "external",
            "source_config": { "auth_mode": "none", "sync_response": true },
            "action_kind": "script",
            "action_config": {
                "mode": "inline",
                "interpreter": "bash",
                "script": "body=$(cat); echo \"trig=$ASTMORA_TRIGGER_NAME tok=$MY_API_TOKEN body=$body\"",
                "credential_ids": ["demo-api-cred"]
            }
        })),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "created={created}");
    let trig_id = created["trigger"]["id"].as_str().unwrap().to_owned();

    let (st, res) = send_json(
        &h.app,
        "POST",
        &format!("/api/triggers/hook/{trig_id}"),
        Some(json!({ "env": "staging" })),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "res={res}");
    assert_eq!(res["status"], "ok");
    let stdout = res["detail"]["stdout"].as_str().unwrap_or("");
    assert!(stdout.contains("trig=脚本测试"), "stdout={stdout}");
    assert!(stdout.contains("staging"), "stdout={stdout}");
    assert!(
        !stdout.contains(secret_val),
        "secret must be redacted from script output! stdout={stdout}"
    );

    // Part B: ReadOnly policy blocks script execution and records a failed run + L2 notice
    let ro = setup_harness(SecurityPolicy::read_only()).await;
    let (st, created_ro) = send_json(
        &ro.app,
        "POST",
        "/api/triggers",
        Some(json!({
            "name": "只读拦截测试",
            "source_kind": "schedule",
            "source_config": { "mode": "interval", "interval_secs": 300 },
            "action_kind": "script",
            "action_config": {
                "mode": "inline",
                "interpreter": "bash",
                "script": "echo should-not-run"
            }
        })),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let ro_id = created_ro["trigger"]["id"].as_str().unwrap().to_owned();

    let (st, fire_ro) = send_json(
        &ro.app,
        "POST",
        &format!("/api/triggers/{ro_id}/fire"),
        Some(json!({ "sync": true })),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(fire_ro["run"]["status"], "failed");
    assert!(fire_ro["run"]["error"].as_str().unwrap().contains("只读"));
    let notices = ro.bus.list_notices(10).unwrap();
    assert!(notices
        .items
        .iter()
        .any(|n| n.title.contains("只读拦截测试")));
}
