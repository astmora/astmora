use std::{path::PathBuf, sync::Arc};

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
    config::{ConfigSource, ConfigStore, UpsertConfigItem},
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore,
        HUB_AGENT_ID,
    },
    http::{router, AppState},
    llm::{
        AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink, LlmClient,
        LlmError, LlmHub, LlmStore,
    },
    memory::MemoryStore,
    projects::ProjectStore,
    runtime::{CompactPolicy, PermissionMode, Runtime},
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
            id: "cfg-test".into(),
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

#[test]
fn config_store_bootstraps_env_and_respects_external_overrides() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("config-boot.db");
    let shared = open_shared_sqlite(&db_path).unwrap();
    let store1 = ConfigStore::from_shared(shared).unwrap();

    let key_inject = "ASTMORA_TEST_CFG_BOOT_INJECT_9182";
    let key_override = "ASTMORA_TEST_CFG_BOOT_OVERRIDE_9182";
    std::env::remove_var(key_inject);
    std::env::remove_var(key_override);

    store1
        .upsert_item(UpsertConfigItem {
            key: key_inject.into(),
            value: "from-sqlite".into(),
            category: Some("custom".into()),
            description: Some("boot inject test".into()),
            is_secret: Some(false),
            inject_env: Some(true),
            enabled: Some(true),
            preserve_secret_if_empty: true,
        })
        .unwrap();
    store1
        .upsert_item(UpsertConfigItem {
            key: key_override.into(),
            value: "sqlite-value".into(),
            category: Some("custom".into()),
            description: None,
            is_secret: Some(false),
            inject_env: Some(true),
            enabled: Some(true),
            preserve_secret_if_empty: true,
        })
        .unwrap();

    // Simulate fresh startup: clear injected var, set explicit external override on the second key.
    std::env::remove_var(key_inject);
    std::env::set_var(key_override, "external-cli-override");

    let shared2 = open_shared_sqlite(&db_path).unwrap();
    let store2 = ConfigStore::from_shared(shared2).unwrap();
    let report = store2.bootstrap_inject_env().unwrap();

    assert!(report.injected_keys.contains(&key_inject.to_owned()));
    assert!(report
        .skipped_external_overrides
        .contains(&key_override.to_owned()));
    assert_eq!(std::env::var(key_inject).unwrap(), "from-sqlite");
    assert_eq!(
        std::env::var(key_override).unwrap(),
        "external-cli-override"
    );

    let (views, _) = store2.list_views(None).unwrap();
    let injected_view = views.iter().find(|v| v.key == key_inject).unwrap();
    assert_eq!(injected_view.source, ConfigSource::Database);
    assert!(injected_view.active_in_env);

    let override_view = views.iter().find(|v| v.key == key_override).unwrap();
    assert_eq!(override_view.source, ConfigSource::EnvOverride);
    assert_eq!(override_view.value, "external-cli-override");

    std::env::remove_var(key_inject);
    std::env::remove_var(key_override);
}

#[tokio::test]
async fn config_center_http_crud_secret_masking_dotenv_and_security_persistence() {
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
    let config = ConfigStore::from_shared(shared).unwrap();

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
    );
    let app = router(AppState {
        llm,
        runtime,
        workspace_root: dir.path().to_path_buf(),
        bus,
        devices,
        projects,
        config: config.clone(),
    });

    let secret_key = "ASTMORA_TEST_SECRET_TOKEN_7741";
    let custom_key = "ASTMORA_TEST_CUSTOM_FLAG_7741";
    std::env::remove_var(secret_key);
    std::env::remove_var(custom_key);

    // 1. Upsert a secret config item -> injects into env and returns masked display value.
    let put_resp = app
        .clone()
        .oneshot(
            Request::put("/api/config")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "key": secret_key,
                        "value": "sk-live-secret-998877",
                        "category": "custom",
                        "description": "test secret token"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_resp.status(), StatusCode::OK);
    let put_body = read_json(put_resp).await;
    assert_eq!(put_body["item"]["is_secret"], true);
    assert_eq!(put_body["item"]["has_value"], true);
    assert_eq!(put_body["item"]["active_in_env"], true);
    assert_ne!(put_body["item"]["value"], "sk-live-secret-998877");
    assert_eq!(std::env::var(secret_key).unwrap(), "sk-live-secret-998877");

    // 2. Updating description with blank value preserves existing secret.
    let keep_resp = app
        .clone()
        .oneshot(
            Request::put("/api/config")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "key": secret_key,
                        "value": "",
                        "description": "updated description"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(keep_resp.status(), StatusCode::OK);
    assert_eq!(std::env::var(secret_key).unwrap(), "sk-live-secret-998877");

    // 3. Batch import via .env text skips protected keys and imports valid ones.
    let batch_resp = app
        .clone()
        .oneshot(
            Request::post("/api/config/batch")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "dotenv": format!(
                            "# comment\nexport {custom_key}=\"hello world\"\nASTMORA_NEXT_SLOT=blue\n"
                        )
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(batch_resp.status(), StatusCode::OK);
    let batch_body = read_json(batch_resp).await;
    assert_eq!(batch_body["dotenv"]["imported"], 1);
    assert_eq!(std::env::var(custom_key).unwrap(), "hello world");

    // 4. Export masks secrets by default.
    let export_resp = app
        .clone()
        .oneshot(
            Request::get("/api/config/export")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(export_resp.status(), StatusCode::OK);
    let export_body = read_json(export_resp).await;
    let dotenv_out = export_body["dotenv"].as_str().unwrap();
    assert!(dotenv_out.contains(custom_key));
    assert!(!dotenv_out.contains("sk-live-secret-998877"));

    // 5. Updating security policy persists it into ConfigStore for next startup.
    let sec_resp = app
        .clone()
        .oneshot(
            Request::put("/api/security/policy")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "mode": "read_only",
                        "allow_interactive_approvals": false
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sec_resp.status(), StatusCode::OK);
    let persisted_policy = config.load_security_policy().unwrap().unwrap();
    assert_eq!(persisted_policy.mode, PermissionMode::ReadOnly);
    assert!(!persisted_policy.allow_interactive_approvals);

    // 6. Deleting config item clears injected env var.
    let del_resp = app
        .clone()
        .oneshot(
            Request::delete(format!("/api/config/{secret_key}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);
    assert!(std::env::var(secret_key).is_err());

    let _ = app
        .oneshot(
            Request::delete(format!("/api/config/{custom_key}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(std::env::var(custom_key).is_err());
}
