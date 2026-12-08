use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex as StdMutex},
};

use axum::{
    body::Body,
    http::{Request, StatusCode},
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tower::util::ServiceExt;

use astmora_server::{
    browser::BrowserManager,
    bus::AttentionBus,
    capability::CapabilityRegistry,
    config::{ConfigStore, UpsertConfigItem},
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, CredentialStore, DataPaths, HubTaskStore,
        SessionStore, HUB_AGENT_ID,
    },
    http::{router_with_extensions, AppState},
    llm::{AcpRuntime, ApiLlmClient, LlmHub, LlmStore},
    memory::MemoryStore,
    moralink::MoraLinkBridge,
    projects::ProjectStore,
    runtime::{CompactPolicy, Runtime, RuntimeMode},
};

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
}

struct MockReleasesState {
    artifact_bytes: Vec<u8>,
    corrupt_sha: bool,
}

async fn spawn_mock_releases(
    artifact_bytes: Vec<u8>,
) -> (String, Arc<StdMutex<MockReleasesState>>) {
    let state = Arc::new(StdMutex::new(MockReleasesState {
        artifact_bytes,
        corrupt_sha: false,
    }));
    let app = Router::new()
        .route(
            "/api/v1/apps/astmora-workbench/latest",
            get({
                let st = state.clone();
                move || {
                    let st = st.clone();
                    async move {
                        let guard = st.lock().unwrap();
                        let sha = if guard.corrupt_sha {
                            "0000000000000000000000000000000000000000000000000000000000000000"
                                .to_owned()
                        } else {
                            sha256_hex(&guard.artifact_bytes)
                        };
                        Json(json!({
                            "app": "astmora-workbench",
                            "app_name": "Astmora Workbench",
                            "channel": "stable",
                            "platform": "linux-x64",
                            "has_update": true,
                            "force_update": false,
                            "version_code": 10,
                            "version_name": "0.2.10",
                            "min_required_code": 0,
                            "notes": "Fix compact anchors & add export",
                            "published_at": 1700000000,
                            "filename": "astmora-linux-x64",
                            "size_bytes": guard.artifact_bytes.len(),
                            "sha256": sha,
                            "signature": "sig",
                            "signing_pubkey": "pub",
                            "download_url": "/dl/astmora-workbench/stable/10/linux-x64/astmora"
                        }))
                    }
                }
            }),
        )
        .route(
            "/dl/astmora-workbench/stable/10/linux-x64/astmora",
            get({
                let st = state.clone();
                move || {
                    let st = st.clone();
                    async move { st.lock().unwrap().artifact_bytes.clone() }
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), state)
}

fn upsert_cfg(config: &ConfigStore, key: &str, value: &str) {
    config
        .upsert_item(UpsertConfigItem {
            key: key.to_owned(),
            value: value.to_owned(),
            category: Some("system".to_owned()),
            description: None,
            is_secret: Some(false),
            inject_env: Some(false),
            enabled: Some(true),
            preserve_secret_if_empty: false,
        })
        .unwrap();
}

async fn read_json(resp: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn setup_isolated_app(tmp: &Path, releases_url: &str, slots_dir: &Path) -> Router {
    let ws = tmp.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let paths = DataPaths::from_data_dir(tmp.join(".data"));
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
    let config = ConfigStore::from_shared(shared_db.clone()).unwrap();
    let credentials = CredentialStore::from_shared(paths.data_dir(), shared_db.clone()).unwrap();
    let _llm_store = LlmStore::from_shared(shared_db.clone()).unwrap();

    upsert_cfg(&config, "ASTMORA_RELEASES_URL", releases_url);
    upsert_cfg(&config, "ASTMORA_RELEASES_APP_SLUG", "astmora-workbench");
    upsert_cfg(&config, "ASTMORA_RELEASES_PLATFORM", "linux-x64");
    upsert_cfg(&config, "ASTMORA_APP_VERSION_CODE", "1");
    upsert_cfg(&config, "ASTMORA_APP_BIN_NAME", "astmora");
    upsert_cfg(
        &config,
        "ASTMORA_APP_SLOTS_DIR",
        &slots_dir.display().to_string(),
    );

    let capabilities = CapabilityRegistry::discover(&ws);
    let llm = LlmHub::new(
        Arc::new(ApiLlmClient::from_env(None).unwrap()),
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
        &ws,
    )
    .with_credentials(credentials)
    .with_runtime_mode(RuntimeMode::ConsumerApp);

    let browser = BrowserManager::new(paths.data_dir().to_path_buf());
    let moralink = MoraLinkBridge::new_isolated(runtime.credentials().clone(), config.clone());
    router_with_extensions(
        AppState {
            llm,
            runtime,
            workspace_root: ws,
            bus,
            devices,
            projects,
            config,
        },
        browser,
        moralink,
    )
}

#[tokio::test]
async fn app_self_updater_verifies_sha256_backups_db_and_swaps_rollback_slots() {
    let tmp = tempfile::tempdir().unwrap();
    let slots_dir = tmp.path().join("app-slots");
    let init_slot = slots_dir.join("releases").join("v1-init");
    fs::create_dir_all(&init_slot).unwrap();
    fs::write(init_slot.join("astmora"), b"#!/bin/sh\necho v1\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&init_slot, slots_dir.join("current")).unwrap();

    let artifact_bytes = b"#!/bin/sh\necho astmora-v0.2.10\n".to_vec();
    let (releases_url, releases_state) = spawn_mock_releases(artifact_bytes.clone()).await;

    let app = setup_isolated_app(tmp.path(), &releases_url, &slots_dir).await;

    // 1. Update check detects v0.2.10 (version_code 10 > 1).
    let chk = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/api/system/updates/check")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(chk["update"]["has_update"], true);
    assert_eq!(chk["update"]["version_code"], 10);

    // 2. Corrupted SHA-256 is strictly rejected and leaves `current` untouched.
    releases_state.lock().unwrap().corrupt_sha = true;
    let bad_apply = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/system/updates/apply")
                .header("Content-Type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_apply.status(), StatusCode::BAD_REQUEST);
    assert_eq!(fs::read_link(slots_dir.join("current")).unwrap(), init_slot);

    // 3. Valid SHA-256 applies update, hot-backups App SQLite DB, and swaps current/previous slots.
    releases_state.lock().unwrap().corrupt_sha = false;
    let good_apply = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/system/updates/apply")
                    .header("Content-Type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(good_apply["ok"], true);
    assert_eq!(good_apply["apply"]["updated"], true);
    let backup_path = good_apply["apply"]["backup_db_path"].as_str().unwrap();
    assert!(Path::new(backup_path).is_file());

    let new_slot = slots_dir.join("releases").join("v10-0.2.10");
    assert_eq!(fs::read_link(slots_dir.join("current")).unwrap(), new_slot);
    assert_eq!(
        fs::read_link(slots_dir.join("previous")).unwrap(),
        init_slot
    );
    assert_eq!(fs::read(new_slot.join("astmora")).unwrap(), artifact_bytes);

    // 4. Local rollback restores `v1-init`.
    let rb = read_json(
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/system/updates/rollback")
                    .header("Content-Type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(rb["ok"], true);
    assert_eq!(fs::read_link(slots_dir.join("current")).unwrap(), init_slot);

    // 5. Background updater helper (`auto_update_tick`) respects check-only vs auto-apply.
    let cfg = astmora_server::updater::SelfUpdateConfig {
        releases_url,
        app_slug: "astmora-workbench".to_owned(),
        channel: "stable".to_owned(),
        platform: "linux-x64".to_owned(),
        current_version_code: 1,
        current_version_name: "0.1.0".to_owned(),
        download_token: None,
        slots_dir: slots_dir.clone(),
        bin_name: "astmora".to_owned(),
        restart_cmd: None,
    };
    let app_db = tmp.path().join(".data").join("astmora-next.db");
    let check_only = astmora_server::updater::auto_update_tick(&cfg, &app_db, false, false)
        .await
        .unwrap();
    assert!(matches!(
        check_only,
        astmora_server::updater::AutoUpdateTickOutcome::UpdateAvailableNotApplied { .. }
    ));
    assert_eq!(fs::read_link(slots_dir.join("current")).unwrap(), init_slot);

    let applied = astmora_server::updater::auto_update_tick(&cfg, &app_db, true, false)
        .await
        .unwrap();
    match applied {
        astmora_server::updater::AutoUpdateTickOutcome::Applied { check, apply } => {
            assert_eq!(check.version_code, 10);
            assert!(apply.ok && apply.updated);
            assert!(apply.backup_db_path.is_some());
        }
        other => panic!("expected AutoUpdateTickOutcome::Applied, got {other:?}"),
    }
    assert_eq!(fs::read_link(slots_dir.join("current")).unwrap(), new_slot);
}
