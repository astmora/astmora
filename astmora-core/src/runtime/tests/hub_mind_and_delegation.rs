#![allow(unused_imports)]
use super::*;

#[tokio::test]
async fn session_open_cold_hydrates_cleaned_one_shot_fork_from_sqlite_archive() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let saved_sid = Arc::new(Mutex::new(None::<String>));
    let status_snapshot = Arc::new(Mutex::new(None::<Value>));
    let cold_open_result = Arc::new(Mutex::new(None::<Value>));
    let seeded_open_result = Arc::new(Mutex::new(None::<Value>));

    let sid_ref = saved_sid.clone();
    let status_ref = status_snapshot.clone();
    let cold_ref = cold_open_result.clone();
    let seeded_ref = seeded_open_result.clone();

    let mock = Arc::new(ForkReuseMockLlm::new(move |idx, req| {
        let wid = req.window_id.as_deref().unwrap_or("");
        if wid == "main" {
            match idx {
                0 => CompletionResponse {
                    id: "c0".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: String::new(),
                    tool_calls: vec![ToolCall {
                        id: "tc0".into(),
                        name: "session_open".into(),
                        arguments: json!({
                            "goal": "Cold pass 1 invoice rules audit",
                            "engine": "api",
                            "keep_open": false
                        }),
                    }],
                    ..Default::default()
                },
                2 => {
                    let tool_out = last_tool_json(req).expect("first session_open out");
                    *sid_ref.lock().unwrap() =
                        Some(tool_out["session_id"].as_str().unwrap().to_owned());
                    CompletionResponse {
                        id: "c1".into(),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: String::new(),
                        tool_calls: vec![ToolCall {
                            id: "tc1".into(),
                            name: "session_status".into(),
                            arguments: json!({ "include_archived": true }),
                        }],
                        ..Default::default()
                    }
                }
                3 => {
                    *status_ref.lock().unwrap() = last_tool_json(req);
                    CompletionResponse {
                        id: "c2".into(),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: "One-shot finished and cleaned.".into(),
                        ..Default::default()
                    }
                }
                4 => {
                    let reuse_sid = sid_ref.lock().unwrap().clone().unwrap();
                    CompletionResponse {
                        id: "c3".into(),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: String::new(),
                        tool_calls: vec![ToolCall {
                            id: "tc2".into(),
                            name: "session_open".into(),
                            arguments: json!({
                                "goal": "Cold pass 2 discount edge cases",
                                "engine": "api",
                                "reuse_session_id": reuse_sid,
                                "keep_open": false
                            }),
                        }],
                        ..Default::default()
                    }
                }
                5 => CompletionResponse {
                    id: "c4".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: "wait".into(),
                    ..Default::default()
                },
                6 => {
                    *cold_ref.lock().unwrap() = last_tool_json(req);
                    CompletionResponse {
                        id: "c5".into(),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: "Cold pass 2 complete.".into(),
                        ..Default::default()
                    }
                }
                7 => CompletionResponse {
                    id: "c6".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: String::new(),
                    tool_calls: vec![ToolCall {
                        id: "tc3".into(),
                        name: "session_open".into(),
                        arguments: json!({
                            "goal": "Verify tail compaction on cold seed",
                            "engine": "api",
                            "reuse_session_id": "fork-cold-seed",
                            "keep_open": false
                        }),
                    }],
                    ..Default::default()
                },
                _ => {
                    if let Some(out) = last_tool_json(req) {
                        *seeded_ref.lock().unwrap() = Some(out);
                    }
                    CompletionResponse {
                        id: "c7".into(),
                        model: "mock".into(),
                        provider_id: "mock".into(),
                        content: "Seeded cold hydration verified.".into(),
                        ..Default::default()
                    }
                }
            }
        } else if idx == 1 {
            CompletionResponse {
                id: "f1".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "Invoice tax uses bps integer column invoice_tax_bps.".into(),
                ..Default::default()
            }
        } else {
            CompletionResponse {
                id: "f2".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "Checked cold-rehydrated follow-up.".into(),
                ..Default::default()
            }
        }
    }));

    let recorded = mock.recorded.clone();
    let runtime = Runtime::with_custom_client(
        mock,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive.clone(),
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    // Turn 1: one-shot fork cleans up hot file on finish.
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "一次性审计发票规则".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let fork1_sid = saved_sid.lock().unwrap().clone().expect("fork1 sid");
    assert!(
        sessions.get(HUB_AGENT_ID, &fork1_sid).await.is_err(),
        "one-shot keep_open=false must clean hot JSON file"
    );
    assert_eq!(sessions.list(HUB_AGENT_ID).unwrap().len(), 1);

    let status_val = status_snapshot.lock().unwrap().clone().expect("status");
    let archived_list = status_val
        .get("archived_reusable")
        .or_else(|| status_val.get("reusable_archived"))
        .and_then(|v| v.as_array())
        .expect("archived_reusable array");
    let cold_item = archived_list
        .iter()
        .find(|v| v["session_id"].as_str() == Some(fork1_sid.as_str()))
        .expect("cleaned one-shot fork listed for cold archive reuse");
    assert_eq!(cold_item["reuse_source"].as_str(), Some("cold_archive"));

    // Turn 2: cold hydrate cleaned one-shot fork.
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "冷恢复刚才的一次性子窗口继续查折扣".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let cold_out = cold_open_result.lock().unwrap().clone().expect("cold out");
    assert_eq!(cold_out["reused"].as_bool(), Some(true));
    assert_eq!(cold_out["reuse_mode"].as_str(), Some("cold_hydrated"));
    assert_eq!(
        cold_out["reused_from_session_id"].as_str(),
        Some(fork1_sid.as_str())
    );
    assert_eq!(sessions.list(HUB_AGENT_ID).unwrap().len(), 1);

    // Pre-seed 12 clean messages + 2 tool-call rows into SQLite archive for `fork-cold-seed`
    // to verify tail truncation (<=8 clean entries) + summary digest + tool_call exclusion.
    for i in 1..=14 {
        let is_tool_row = i == 3 || i == 4;
        let role = if is_tool_row {
            if i == 3 {
                MessageRole::Assistant
            } else {
                MessageRole::Tool
            }
        } else if i % 2 == 1 {
            MessageRole::User
        } else {
            MessageRole::Assistant
        };
        let tool_calls = if i == 3 {
            vec![ToolCall {
                id: "tc_seed".into(),
                name: "read".into(),
                arguments: json!({ "path": "foo.rs" }),
            }]
        } else {
            Vec::new()
        };
        let content = if i == 3 {
            String::new()
        } else if i == 4 {
            "raw tool output marker SKIP_THIS_TOOL_ROW".into()
        } else {
            format!("cold seed clean line {i}")
        };
        archive
            .append(&NewHistoryEntry {
                agent_id: HUB_AGENT_ID,
                session_id: "fork-cold-seed",
                session_kind: SessionKind::Fork,
                role,
                content: &content,
                thinking: None,
                tool_calls: &tool_calls,
                tool_call_id: if i == 4 { Some("tc_seed") } else { None },
                tool_name: if i == 4 { Some("read") } else { None },
                tool_path: None,
                created_at: Utc::now(),
            })
            .unwrap();
    }

    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "冷恢复 fork-cold-seed验证摘要与尾部窗口".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let seeded_out = seeded_open_result
        .lock()
        .unwrap()
        .clone()
        .expect("seeded out");
    assert_eq!(seeded_out["reused"].as_bool(), Some(true));
    assert_eq!(seeded_out["reuse_mode"].as_str(), Some("cold_hydrated"));

    let reqs = recorded.lock().unwrap();
    let fork1_cold_req = reqs
        .iter()
        .filter(|r| r.window_id.as_deref() == Some(fork1_sid.as_str()))
        .nth(1)
        .expect("cold-hydrated request for fork1");
    let fork1_text = fork1_cold_req
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        fork1_text.contains("invoice_tax_bps"),
        "cold hydration must restore prior assistant conclusion: {fork1_text}"
    );

    let seeded_req = reqs
        .iter()
        .find(|r| r.window_id.as_deref() == Some("fork-cold-seed"))
        .expect("cold-hydrated request for fork-cold-seed");
    let seeded_all = seeded_req
        .messages
        .iter()
        .map(|m| m.content.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !seeded_all.contains("SKIP_THIS_TOOL_ROW"),
        "tool rows must not pollute hydrated history"
    );
    assert!(
        seeded_all.contains("cold seed clean line 14"),
        "recent tail messages must be present"
    );
    assert!(
        seeded_all.contains("早期对话摘要:") && seeded_all.contains("cold seed clean line 1"),
        "earlier clean lines beyond tail must be folded into summary"
    );
}

#[tokio::test]
async fn session_open_reuse_enforces_guardrails_and_falls_back_cleanly() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let now = Utc::now();
    let base_entry = |seq: i64, content: &str| SessionEntry {
        seq,
        role: if seq % 2 == 1 {
            MessageRole::User
        } else {
            MessageRole::Assistant
        },
        content: content.to_owned(),
        thinking: None,
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        tool_name: None,
        tool_path: None,
        tool_paths: Vec::new(),
        responses_output: Vec::new(),
        created_at: now,
    };

    // 1. Oversized closed fork (>240 entries)
    sessions
        .create(&HotSession {
            id: "fork-oversized".into(),
            agent_id: HUB_AGENT_ID.into(),
            kind: SessionKind::Fork,
            engine: SessionEngine::Api,
            model: None,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: Some(MAIN_SESSION_ID.into()),
            goal: Some("big".into()),
            cwd: Some(workspace.display().to_string()),
            capability: None,
            background: false,
            keep_open: true,
            status: SessionStatus::Closed,
            summary: None,
            watermark_seq: 0,
            activated_tool_groups: Vec::new(),
            entries: (1..=250)
                .map(|i| base_entry(i, &format!("msg {i}")))
                .collect(),
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    // 2. Expired TTL closed fork (48h old)
    let stale_ts = now - chrono::Duration::hours(48);
    sessions
        .create(&HotSession {
            id: "fork-stale-ttl".into(),
            agent_id: HUB_AGENT_ID.into(),
            kind: SessionKind::Fork,
            engine: SessionEngine::Api,
            model: None,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: Some(MAIN_SESSION_ID.into()),
            goal: Some("stale".into()),
            cwd: Some(workspace.display().to_string()),
            capability: None,
            background: false,
            keep_open: true,
            status: SessionStatus::Closed,
            summary: None,
            watermark_seq: 0,
            activated_tool_groups: Vec::new(),
            entries: vec![base_entry(1, "old msg")],
            created_at: stale_ts,
            updated_at: stale_ts,
        })
        .await
        .unwrap();

    // 3. Engine mismatch closed fork (ACP vs API)
    sessions
        .create(&HotSession {
            id: "fork-acp-engine".into(),
            agent_id: HUB_AGENT_ID.into(),
            kind: SessionKind::Fork,
            engine: SessionEngine::Acp {
                agent_id: "codex".into(),
            },
            model: None,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: Some(MAIN_SESSION_ID.into()),
            goal: Some("acp".into()),
            cwd: Some(workspace.display().to_string()),
            capability: None,
            background: false,
            keep_open: true,
            status: SessionStatus::Closed,
            summary: None,
            watermark_seq: 0,
            activated_tool_groups: Vec::new(),
            entries: vec![base_entry(1, "acp msg")],
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let outputs = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let outs_ref = outputs.clone();
    let targets = Arc::new(Mutex::new(VecDeque::from([
        "main".to_owned(),
        "bg-999".to_owned(),
        "fork-oversized".to_owned(),
        "fork-stale-ttl".to_owned(),
        "fork-acp-engine".to_owned(),
        "fork-nonexistent".to_owned(),
    ])));
    let targets_ref = targets.clone();
    let active_target = Arc::new(Mutex::new(None::<String>));
    let active_ref = active_target.clone();

    let mock = Arc::new(ForkReuseMockLlm::new(move |_idx, req| {
        let wid = req.window_id.as_deref().unwrap_or("");
        if wid == "main" {
            if let Some(last_out) = last_tool_json(req) {
                if let Some(prev) = active_ref.lock().unwrap().take() {
                    outs_ref.lock().unwrap().push((prev, last_out));
                }
            }
            if let Some(next_sid) = targets_ref.lock().unwrap().pop_front() {
                *active_ref.lock().unwrap() = Some(next_sid.clone());
                CompletionResponse {
                    id: format!("g-{next_sid}"),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: String::new(),
                    tool_calls: vec![ToolCall {
                        id: format!("tc-{next_sid}"),
                        name: "session_open".into(),
                        arguments: json!({
                            "goal": format!("Try reusing {next_sid}"),
                            "engine": "api",
                            "reuse_session_id": next_sid,
                            "keep_open": false
                        }),
                    }],
                    ..Default::default()
                }
            } else {
                CompletionResponse {
                    id: "g-done".into(),
                    model: "mock".into(),
                    provider_id: "mock".into(),
                    content: "All guardrail checks finished.".into(),
                    ..Default::default()
                }
            }
        } else {
            CompletionResponse {
                id: "gf".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "Fallback fresh fork executed cleanly.".into(),
                ..Default::default()
            }
        }
    }));

    let runtime = Runtime::with_custom_client(
        mock,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "测试所有复用拦截规则".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let results = outputs.lock().unwrap();
    assert_eq!(results.len(), 6);
    for (requested, val) in results.iter() {
        assert_eq!(
            val["reused"].as_bool(),
            Some(false),
            "expected {requested} reuse to be rejected, got {val}"
        );
        assert_eq!(
            val["reuse_mode"].as_str(),
            Some("fresh_fallback"),
            "expected fresh_fallback for {requested}, got {val}"
        );
        let new_sid = val["session_id"].as_str().unwrap();
        assert_ne!(new_sid, requested);
        assert!(new_sid.starts_with("fork-"));
        assert!(
            val["reuse_rejected_reason"]
                .as_str()
                .is_some_and(|r| !r.is_empty()),
            "expected non-empty rejection reason for {requested}"
        );
    }

    // Main session remains untouched and intact.
    let main_hot = sessions.get(HUB_AGENT_ID, MAIN_SESSION_ID).await.unwrap();
    assert_eq!(main_hot.kind, SessionKind::Main);
}

#[tokio::test]
async fn session_close_archive_preserves_warm_fork_for_reuse() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::open(paths.db_path()).unwrap();
    let memory = MemoryStore::open(paths.clone()).unwrap();
    let tasks = HubTaskStore::open(paths.clone()).unwrap();
    let caps = dev_fixture_capabilities();

    let now = Utc::now();
    for sid in ["fork-warm-a", "fork-warm-b"] {
        sessions
            .create(&HotSession {
                id: sid.into(),
                agent_id: HUB_AGENT_ID.into(),
                kind: SessionKind::Fork,
                engine: SessionEngine::Api,
                model: None,
                target_device: None,
                acp_device: None,
                acp_host_device: None,
                acp_session_id: None,
                acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
                acp_mode: None,
                acp_model: None,
                acp_usage: None,
                parent_session_id: Some(MAIN_SESSION_ID.into()),
                goal: Some(format!("goal {sid}")),
                cwd: Some(workspace.display().to_string()),
                capability: None,
                background: false,
                keep_open: false,
                status: SessionStatus::Active,
                summary: None,
                watermark_seq: 0,
                activated_tool_groups: Vec::new(),
                entries: vec![SessionEntry {
                    seq: 1,
                    role: MessageRole::User,
                    content: format!("work in {sid}"),
                    thinking: None,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    tool_paths: Vec::new(),
                    responses_output: Vec::new(),
                    created_at: now,
                }],
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
    }

    let close_a_out = Arc::new(Mutex::new(None::<Value>));
    let close_b_out = Arc::new(Mutex::new(None::<Value>));
    let status_out = Arc::new(Mutex::new(None::<Value>));
    let ca_ref = close_a_out.clone();
    let cb_ref = close_b_out.clone();
    let st_ref = status_out.clone();

    let mock = Arc::new(ForkReuseMockLlm::new(move |idx, req| match idx {
        0 => CompletionResponse {
            id: "s0".into(),
            model: "mock".into(),
            provider_id: "mock".into(),
            content: String::new(),
            tool_calls: vec![ToolCall {
                id: "ca".into(),
                name: "session_close".into(),
                arguments: json!({
                    "session_id": "fork-warm-a",
                    "archive": true
                }),
            }],
            ..Default::default()
        },
        1 => {
            *ca_ref.lock().unwrap() = last_tool_json(req);
            CompletionResponse {
                id: "s1".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "cb".into(),
                    name: "session_close".into(),
                    arguments: json!({
                        "session_id": "fork-warm-b",
                        "archive": false
                    }),
                }],
                ..Default::default()
            }
        }
        2 => {
            *cb_ref.lock().unwrap() = last_tool_json(req);
            CompletionResponse {
                id: "s2".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "st".into(),
                    name: "session_status".into(),
                    arguments: json!({ "include_archived": true }),
                }],
                ..Default::default()
            }
        }
        _ => {
            *st_ref.lock().unwrap() = last_tool_json(req);
            CompletionResponse {
                id: "s3".into(),
                model: "mock".into(),
                provider_id: "mock".into(),
                content: "Closed forks handled.".into(),
                ..Default::default()
            }
        }
    }));

    let runtime = Runtime::with_custom_client(
        mock,
        AcpRuntime::default(),
        "mock",
        agents,
        sessions.clone(),
        archive,
        memory,
        tasks,
        caps,
        CompactPolicy::default(),
        &workspace,
    );

    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "关闭 fork-warm-a 并软归档，彻底关闭 fork-warm-b".into(),
                images: Vec::new(),
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();

    let ca = close_a_out.lock().unwrap().clone().expect("close a");
    assert_eq!(ca["ok"].as_bool(), Some(true));
    assert_eq!(ca["archived_session_id"].as_str(), Some("fork-warm-a"));
    assert_eq!(ca["archived"].as_bool(), Some(true));
    assert_eq!(ca["warm_reusable"].as_bool(), Some(true));
    let hot_a = sessions.get(HUB_AGENT_ID, "fork-warm-a").await.unwrap();
    assert_eq!(hot_a.status, SessionStatus::Closed);

    let cb = close_b_out.lock().unwrap().clone().expect("close b");
    assert_eq!(cb["ok"].as_bool(), Some(true));
    assert_eq!(cb["closed_session_id"].as_str(), Some("fork-warm-b"));
    assert!(cb.get("warm_reusable").is_none());
    assert!(sessions.get(HUB_AGENT_ID, "fork-warm-b").await.is_err());

    let st = status_out.lock().unwrap().clone().expect("status");
    let archived_list = st
        .get("archived_reusable")
        .or_else(|| st.get("reusable_archived"))
        .and_then(|v| v.as_array())
        .expect("archived_reusable list");
    assert!(archived_list
        .iter()
        .any(|v| v["session_id"].as_str() == Some("fork-warm-a")
            && v["reuse_source"].as_str() == Some("warm_hot")));
    assert!(!archived_list
        .iter()
        .any(|v| v["session_id"].as_str() == Some("fork-warm-b")));
}

async fn setup_glm_compact_test_task(
    tmp: &tempfile::TempDir,
    llm: Arc<dyn LlmClient>,
    session_id: &str,
) -> (Runtime, crate::domain::HubTask) {
    let (runtime, _) = build_custom_runtime_for_test(
        tmp,
        llm,
        CompactPolicy {
            context_tokens: 1_200,
            soft_watermark_ratio: 0.40,
            keep_recent_entries: 2,
            min_compactable_entries: 2,
        },
    );
    let mut hub = runtime.agents().get(HUB_AGENT_ID).unwrap();
    hub.model = Some("glm-5.3".into());
    hub.reasoning_effort = None;
    runtime.agents().save(&hub).unwrap();

    let mut chat = HotSession::new_main(HUB_AGENT_ID);
    chat.id = session_id.to_owned();
    let now = Utc::now();
    for seq in 1..=6 {
        chat.entries.push(SessionEntry {
            seq,
            role: if seq % 2 == 1 {
                MessageRole::User
            } else {
                MessageRole::Assistant
            },
            content: format!("compact turn {seq} {}", "payload ".repeat(20)),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: now,
        });
    }
    runtime.sessions().create(&chat).await.unwrap();

    let task = match runtime
        .tasks()
        .enqueue_compact(CreateCompactTaskRequest {
            created_by: "test".into(),
            target_agent_id: HUB_AGENT_ID.into(),
            target_session_id: session_id.to_owned(),
            watermark_seq: 4,
            skill_pack: SESSION_COMPACT_CAPABILITY_ID.into(),
            payload: json!({}),
        })
        .unwrap()
    {
        crate::domain::EnqueueTaskOutcome::Created(t) => t,
        _ => panic!("expected created compact task"),
    };
    (runtime, task)
}

#[tokio::test]
async fn compact_session_sets_model_aware_max_output_tokens_and_recovers_from_output_ceiling() {
    struct CompactCeilingMockLlm {
        step: Mutex<usize>,
    }

    #[async_trait]
    impl LlmClient for CompactCeilingMockLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let mut guard = self.step.lock().unwrap();
            let step = *guard;
            *guard += 1;
            drop(guard);

            match step {
                0 => {
                    assert_eq!(req.max_output_tokens, Some(16_384));
                    Ok(CompletionResponse {
                        id: "cmp-inspect".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: String::new(),
                        tool_calls: vec![ToolCall {
                            id: "sc-inspect".into(),
                            name: "session_compact_inspect".into(),
                            arguments: json!({ "upto_seq": 4 }),
                        }],
                        ..Default::default()
                    })
                }
                1 => {
                    assert_eq!(req.max_output_tokens, Some(16_384));
                    Ok(CompletionResponse {
                        id: "cmp-ceiling".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: "后半".into(),
                        thinking: "long reasoning...".into(),
                        usage: ceiling_usage(16_384),
                        ..Default::default()
                    })
                }
                2 => {
                    assert_eq!(req.max_output_tokens, Some(32_768));
                    let last_user = req
                        .messages
                        .iter()
                        .rev()
                        .find(|m| m.role == MessageRole::User)
                        .map(|m| m.content.as_str())
                        .unwrap_or("");
                    assert!(
                        last_user.contains("[System continuation]"),
                        "expected continuation nudge, got: {last_user}"
                    );
                    Ok(CompletionResponse {
                        id: "cmp-apply".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        content: String::new(),
                        tool_calls: vec![ToolCall {
                            id: "sc-apply".into(),
                            name: "session_compact_apply".into(),
                            arguments: json!({
                                "evict_seqs": [1, 2],
                                "fold_seqs": [3, 4],
                                "summary": "### 已定结论\n- 压缩上限升级与续跑恢复验证通过。"
                            }),
                        }],
                        ..Default::default()
                    })
                }
                other => panic!("unexpected extra compact call #{other}"),
            }
        }
    }

    let tmp = tempdir().unwrap();
    let llm = Arc::new(CompactCeilingMockLlm {
        step: Mutex::new(0),
    });
    let (runtime, task) =
        setup_glm_compact_test_task(&tmp, llm.clone(), "chat-compact-ceiling").await;
    let finished = runtime.execute_compact_task(task, None).await.unwrap();
    assert_eq!(finished.status, HubTaskStatus::Completed);
    assert_eq!(*llm.step.lock().unwrap(), 3);
}

#[tokio::test]
async fn compact_session_plain_text_without_truncation_still_fails_immediately() {
    struct PlainTextCompactLlm {
        calls: Mutex<usize>,
    }

    #[async_trait]
    impl LlmClient for PlainTextCompactLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            *self.calls.lock().unwrap() += 1;
            assert_eq!(req.max_output_tokens, Some(16_384));
            Ok(CompletionResponse {
                id: "cmp-plain".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "I am done.".into(),
                thinking: String::new(),
                usage: ceiling_usage(20),
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let llm = Arc::new(PlainTextCompactLlm {
        calls: Mutex::new(0),
    });
    let (runtime, task) =
        setup_glm_compact_test_task(&tmp, llm.clone(), "chat-compact-plain-fail").await;
    let updated = runtime.execute_compact_task(task, None).await.unwrap();
    assert_eq!(updated.status, HubTaskStatus::Failed);
    assert!(updated
        .error
        .as_deref()
        .unwrap_or("")
        .contains("compact session ended without calling session_compact_apply"));
    assert_eq!(*llm.calls.lock().unwrap(), 1);
}

#[tokio::test]
async fn system_prompt_includes_agent_nickname_and_preserves_original_role_name() {
    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths);

    let mut hub = agents.get(HUB_AGENT_ID).unwrap();
    hub.nickname = Some("阿墨".into());
    agents.save(&hub).unwrap();
    let hub_session = sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
    let hub_prompt =
        crate::runtime::prompt::build_system_prompt(&hub, &hub_session, "", tmp.path(), &[], None);
    assert!(
        hub_prompt.contains("# Role: 阿墨（原名：智能中枢） (`intelligence-hub`)"),
        "hub prompt missing nickname heading:\n{hub_prompt}"
    );

    let mut specialist = crate::domain::AgentConfig::default_hub();
    specialist.id = "coder".into();
    specialist.name = "研发专家".into();
    specialist.nickname = Some("小码".into());
    specialist.is_hub = false;
    agents.create(specialist.clone()).unwrap();
    let spec_session = sessions.load_or_create_main("coder").await.unwrap();
    let spec_prompt =
        crate::runtime::prompt::build_system_prompt(&specialist, &spec_session, "", tmp.path(), &[], None);
    assert!(
        spec_prompt.contains("# Role: 小码（原名：研发专家） (`coder`)"),
        "specialist prompt missing nickname heading:\n{spec_prompt}"
    );
}

// ---------------------------------------------------------------------------
// #61 session_compact consecutive-failure circuit breaker + retired sessions
// ---------------------------------------------------------------------------

/// Store-level: `compact_failure_streak` counts consecutive failures newest-first,
/// breaks the streak on the newest completed task, and isolates per (agent, session).
#[test]
fn compact_failure_streak_counts_consecutive_and_breaks_on_success() {
    let tmp = tempdir().unwrap();
    let paths = DataPaths::from_data_dir(tmp.path().join(".data"));
    let store = HubTaskStore::open(paths.clone()).unwrap();

    let mk = |n: i64, session: &str| CreateCompactTaskRequest {
        created_by: "test".into(),
        target_agent_id: HUB_AGENT_ID.into(),
        target_session_id: session.into(),
        watermark_seq: n,
        skill_pack: SESSION_COMPACT_CAPABILITY_ID.into(),
        payload: json!({}),
    };
    let created = |req: CreateCompactTaskRequest| match store.enqueue_compact(req).unwrap() {
        crate::domain::EnqueueTaskOutcome::Created(t) => t,
        crate::domain::EnqueueTaskOutcome::AlreadyInflight(_) => panic!("expected new task"),
    };

    // Two failures for "chat-a" interleaved with one failure for "chat-b" (isolation).
    // (enqueue -> finish one task before enqueuing the next for the same target:
    // `enqueue_compact` deduplicates against pending/running tasks.)
    let t1 = created(mk(1, "chat-a"));
    store.mark_failed(&t1.id, "boom 1").unwrap();
    let tb = created(mk(1, "chat-b"));
    store.mark_failed(&tb.id, "boom b").unwrap();
    let t2 = created(mk(2, "chat-a"));
    store.mark_failed(&t2.id, "boom 2").unwrap();

    let streak_a = store.compact_failure_streak(HUB_AGENT_ID, "chat-a").unwrap();
    assert_eq!(streak_a.consecutive_failures, 2);
    assert_eq!(streak_a.total_failures, 2);
    let streak_b = store.compact_failure_streak(HUB_AGENT_ID, "chat-b").unwrap();
    assert_eq!(streak_b.consecutive_failures, 1);

    // A later success breaks the streak.
    let t3 = created(mk(3, "chat-a"));
    store.mark_completed(&t3.id, json!({ "ok": true })).unwrap();
    let streak_a = store.compact_failure_streak(HUB_AGENT_ID, "chat-a").unwrap();
    assert_eq!(streak_a.consecutive_failures, 0, "success must clear the streak");
    assert_eq!(streak_a.total_failures, 2, "total failures are still recorded");
}

