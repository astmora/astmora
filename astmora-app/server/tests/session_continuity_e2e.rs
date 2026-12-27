use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use rusqlite::params;
use serde_json::{json, Value};
use tokio::{net::TcpListener, sync::watch};

use astmora_server::{
    autonomy::{companion, jobs::JobStore},
    browser::BrowserManager,
    bus::AttentionBus,
    capability::CapabilityRegistry,
    config::ConfigStore,
    daemon::DaemonManager,
    devices::DeviceHub,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, BranchMergeMode, CredentialStore, DataPaths,
        HubTaskStore, NewHistoryEntry, SessionKind, SessionStore, HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    http::{router_with_daemon_and_web_access, AppState},
    llm::{
        AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink, LlmClient,
        LlmError, LlmHub, LlmStore, MessageRole, ToolCall,
    },
    memory::MemoryStore,
    runtime::{CompactPolicy, Runtime, RuntimeMode, TurnRequest},
    web_access::ServerWebAccess,
};

/// Simulates the real-world multi-turn sequence that previously caused session discontinuity:
/// 1. `run:silent_probe` -> `main` opens default silent fork -> folds `[Background Fork Completed]`
///    (`origin = "fork_callback"`) without waking `main`.
/// 2. `[语音] 喂猫` -> `main` explicitly requests `merge_mode: "report"` -> child attempts
///    `branch_merge(merge_mode="silent")` -> runtime refuses downgrade and wakes `main` to answer.
struct ContinuityScenarioLlm {
    report_callback_turns: Arc<AtomicUsize>,
}

#[async_trait]
impl LlmClient for ContinuityScenarioLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        _events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let sid = req.window_id.clone().unwrap_or_default();
        let last = req.messages.last().unwrap();

        if sid.starts_with("fork-") {
            if last.content.contains("silent_probe") {
                return Ok(CompletionResponse {
                    id: "fork-silent-probe".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "tc_bm_silent_probe".into(),
                        name: "branch_merge".into(),
                        arguments: json!({
                            "summary": "background diagnostic folded silently",
                            "status": "done",
                            "merge_mode": "silent"
                        }),
                    }],
                    ..Default::default()
                });
            }
            // Feeder check child attempts to downgrade parent's `report` to `silent`.
            return Ok(CompletionResponse {
                id: "fork-feeder-try-silent".into(),
                model: req.model,
                provider_id: "mock".into(),
                tool_calls: vec![ToolCall {
                    id: "tc_bm_feeder_silent".into(),
                    name: "branch_merge".into(),
                    arguments: json!({
                        "summary": "Real智能喂食器在线，支持 pet-food-out 出粮，只差喂几份",
                        "status": "done",
                        "merge_mode": "silent"
                    }),
                }],
                ..Default::default()
            });
        }

        if last.role == MessageRole::Tool {
            return Ok(CompletionResponse {
                id: "main-after-fork-open".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "我这就去查有没有喂食器，找到就喂，稍等。".into(),
                ..Default::default()
            });
        }

        if last.content.contains("[Background Fork Completed]")
            && last.content.contains("Real智能喂食器")
        {
            self.report_callback_turns.fetch_add(1, Ordering::SeqCst);
            return Ok(CompletionResponse {
                id: "main-feeder-report".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "查到了，米家里的 Real智能喂食器在线，要喂几份？".into(),
                ..Default::default()
            });
        }

        if last.content.contains("silent_probe") {
            return Ok(CompletionResponse {
                id: "main-open-silent".into(),
                model: req.model,
                provider_id: "mock".into(),
                tool_calls: vec![ToolCall {
                    id: "tc_open_silent".into(),
                    name: "session_open".into(),
                    arguments: json!({
                        "role": "research",
                        "background": true,
                        "goal": "silent_probe: check local state"
                    }),
                }],
                ..Default::default()
            });
        }

        if last.content.contains("喂猫") {
            return Ok(CompletionResponse {
                id: "main-open-feeder-report".into(),
                model: req.model,
                provider_id: "mock".into(),
                tool_calls: vec![ToolCall {
                    id: "tc_open_feeder".into(),
                    name: "session_open".into(),
                    arguments: json!({
                        "role": "action",
                        "background": true,
                        "merge_mode": "report",
                        "goal": "只读核查米家插件里有没有智能喂食器"
                    }),
                }],
                ..Default::default()
            });
        }

        Ok(CompletionResponse {
            id: "main-default".into(),
            model: req.model,
            provider_id: "mock".into(),
            content: "好的。".into(),
            ..Default::default()
        })
    }
}

#[test]
fn chat_history_origin_column_migrates_legacy_db_and_persists_origins() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    // Simulate a pre-migration database without the `origin` column.
    conn.execute_batch(
        "CREATE TABLE chat_history (
            seq              INTEGER PRIMARY KEY AUTOINCREMENT,
            agent_id         TEXT NOT NULL,
            session_id       TEXT NOT NULL,
            session_kind     TEXT NOT NULL,
            role             TEXT NOT NULL,
            content          TEXT NOT NULL DEFAULT '',
            thinking         TEXT,
            tool_calls_json  TEXT,
            tool_call_id     TEXT,
            tool_name        TEXT,
            tool_path        TEXT,
            created_at       TEXT NOT NULL
        );",
    )
    .unwrap();
    let now = Utc::now();
    conn.execute(
        "INSERT INTO chat_history (agent_id, session_id, session_kind, role, content, created_at)
         VALUES ('intelligence-hub', 'main', 'main', 'user', 'legacy message', ?1)",
        params![now.to_rfc3339()],
    )
    .unwrap();

    let shared = Arc::new(std::sync::Mutex::new(conn));
    let archive = ArchiveStore::from_shared(shared).unwrap();

    let seq_proactive = archive
        .append_with_origin(
            &NewHistoryEntry {
                agent_id: HUB_AGENT_ID,
                session_id: MAIN_SESSION_ID,
                session_kind: SessionKind::Main,
                role: MessageRole::Assistant,
                content: "喝杯热水休息下",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: now,
            },
            Some("proactive"),
        )
        .unwrap();
    let seq_cb = archive
        .append_with_origin(
            &NewHistoryEntry {
                agent_id: HUB_AGENT_ID,
                session_id: MAIN_SESSION_ID,
                session_kind: SessionKind::Main,
                role: MessageRole::User,
                content: "[Background Fork Completed] done",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: now,
            },
            Some("fork_callback"),
        )
        .unwrap();
    let seq_voice = archive
        .append_with_origin(
            &NewHistoryEntry {
                agent_id: HUB_AGENT_ID,
                session_id: MAIN_SESSION_ID,
                session_kind: SessionKind::Main,
                role: MessageRole::Assistant,
                content: "你好呀",
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: now,
            },
            Some("voice_fast"),
        )
        .unwrap();

    let rows = archive
        .list_session_history(HUB_AGENT_ID, Some(MAIN_SESSION_ID), 10, None)
        .unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].content, "legacy message");
    assert_eq!(rows[0].origin, None);
    assert_eq!(rows[1].seq, seq_proactive);
    assert_eq!(rows[1].origin.as_deref(), Some("proactive"));
    assert_eq!(rows[2].seq, seq_cb);
    assert_eq!(rows[2].origin.as_deref(), Some("fork_callback"));
    assert_eq!(rows[3].seq, seq_voice);
    assert_eq!(rows[3].origin.as_deref(), Some("voice_fast"));
}

#[tokio::test]
async fn voice_fork_report_and_proactive_companion_preserve_session_continuity() {
    let dir = tempfile::tempdir().unwrap();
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
    let jobs = JobStore::from_shared(shared_db.clone()).unwrap();
    let credentials = CredentialStore::from_shared(paths.data_dir(), shared_db.clone()).unwrap();
    let capabilities = CapabilityRegistry::discover(dir.path());

    let report_callback_turns = Arc::new(AtomicUsize::new(0));
    let runtime = Runtime::with_custom_client(
        Arc::new(ContinuityScenarioLlm {
            report_callback_turns: report_callback_turns.clone(),
        }),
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

    // Phase 1: A genuinely silent fork leaves an unconsumed `[Background Fork Completed]`
    // (`role = user`, `origin = "fork_callback"`) at the tail of `main`.
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "silent_probe".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(runtime.wait_until_idle(Some(Duration::from_secs(5))).await);

    assert!(
        companion::main_session_has_pending_user_tail(&shared_db),
        "silent fork callback at tail must register as pending user tail"
    );
    let activity = companion::collect_owner_activity_with_tz(
        &shared_db,
        Utc::now(),
        companion::resolve_owner_tz_offset(None),
    );
    assert_eq!(
        activity.user_msgs_last_60m, 1,
        "[Background Fork Completed] must not inflate owner user message count"
    );

    // Both Runtime::deliver_proactive_assistant_message_if_idle and organic companion outreach
    // MUST refuse to hijack the unanswered callback slot.
    let skipped = runtime
        .deliver_proactive_assistant_message_if_idle(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "这阵忙完先歇口气，深圳 13 度。",
        )
        .await
        .unwrap();
    assert!(
        skipped.is_none(),
        "proactive delivery must skip while main ends with unconsumed fork callback"
    );
    let http_client = reqwest::Client::new();
    let companion_err = companion::run_companion_outreach(
        &shared_db,
        &jobs,
        &runtime,
        &bus,
        &http_client,
        dir.path(),
        companion::CompanionMoment::AfterSprint,
        None,
    )
    .await
    .unwrap_err();
    assert!(
        companion_err.contains("unanswered user or callback"),
        "expected companion outreach skip reason, got: {companion_err}"
    );

    // Phase 2: User sends `[语音] 喂猫`. `main` requests `merge_mode: "report"`, child tries to
    // downgrade to `"silent"`, runtime enforces `Report` and wakes `main` to reply to the user.
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "[语音] 喂猫".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(runtime.wait_until_idle(Some(Duration::from_secs(5))).await);
    assert_eq!(
        report_callback_turns.load(Ordering::SeqCst),
        1,
        "parent-requested merge_mode='report' must wake main despite child passing merge_mode='silent'"
    );
    let merges = runtime
        .shared_memory()
        .list_merges(HUB_AGENT_ID, MAIN_SESSION_ID, 5)
        .unwrap();
    assert_eq!(merges[0].merge_mode, BranchMergeMode::Report);

    // Phase 3: Now `main` ends cleanly with the assistant's feeder answer, so proactive delivery
    // is permitted again and carries `origin = "proactive"` all the way to HTTP `/history`.
    assert!(!companion::main_session_has_pending_user_tail(&shared_db));
    let proactive_seq = runtime
        .deliver_proactive_assistant_message_if_idle(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "忙完这阵喝口热水，深圳降温记得关窗。",
        )
        .await
        .unwrap()
        .expect("proactive message should deliver cleanly once main ends with assistant reply");

    let browser = BrowserManager::new(data_dir);
    let web_access = ServerWebAccess::new(config.clone(), dir.path());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://127.0.0.1:{}", addr.port());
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
            shared_db,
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

    let resp: Value = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!(
            "{base_url}/api/agent/{HUB_AGENT_ID}/history?session_id={MAIN_SESSION_ID}&limit=50"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    server_handle.abort();

    let history = resp["history"].as_array().expect("history array");
    let proactive_row = history
        .iter()
        .find(|r| r["seq"].as_i64() == Some(proactive_seq))
        .expect("proactive row in /history");
    assert_eq!(proactive_row["origin"].as_str(), Some("proactive"));

    let silent_cb_row = history
        .iter()
        .find(|r| {
            r["content"]
                .as_str()
                .is_some_and(|c| c.contains("background diagnostic folded silently"))
        })
        .expect("silent fork_callback row in /history");
    assert_eq!(silent_cb_row["origin"].as_str(), Some("fork_callback"));

    let feeder_reply_row = history
        .iter()
        .find(|r| {
            r["content"]
                .as_str()
                .is_some_and(|c| c.contains("Real智能喂食器在线，要喂几份"))
        })
        .expect("main report reply row in /history");
    assert!(
        feeder_reply_row.get("origin").is_none(),
        "normal interactive main reply should omit origin"
    );
}
