use super::*;
use crate::{
    capability::CapabilityRegistry,
    domain::{
        open_shared_sqlite, AgentStore, ArchiveStore, CollabStore, DataPaths, HubTaskStore,
        ScheduleStore, SessionEntry, SessionStore, HUB_AGENT_ID,
    },
    llm::{LlmHub, LlmStore, ToolCall},
    memory::MemoryStore,
    runtime::CompactPolicy,
};
use tempfile::tempdir;

fn make_entry(seq: i64, role: MessageRole, tool_calls: Vec<ToolCall>) -> SessionEntry {
    SessionEntry {
        seq,
        role,
        content: format!("msg-{seq}"),
        thinking: None,
        images: Vec::new(),
        tool_calls,
        tool_call_id: (role == MessageRole::Tool).then(|| "call-1".to_owned()),
        tool_name: (role == MessageRole::Tool).then(|| "bash".to_owned()),
        tool_path: None,
        tool_paths: Vec::new(),
        responses_output: Vec::new(),
        created_at: Utc::now(),
    }
}

fn in_memory_group_manager() -> GroupManager {
    let config = ConfigStore::in_memory().unwrap();
    let bus = AttentionBus::in_memory().unwrap();
    let home = std::env::temp_dir().join(format!(
        "astmora-group-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mesh = MeshManager::new(config.clone(), home);
    GroupManager::new(config, mesh, bus)
}

#[test]
fn assemble_events_page_fills_pending_turns_during_callback_vacuum() {
    // 工单 #81 架构复审场景：后台 fork 已结束（active_bg_tasks 已移除），
    // 父会话回调正在汇总（pending_callback_reply 激活）但尚未落库群消息——
    // 该 10~45s 窗口内 get_group_events 必须仍能看到运行态。
    let mgr = in_memory_group_manager();
    let group_id = "lgrp_vacuum";
    {
        let mut guard = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .session_to_group
            .insert("group-lgrp_vacuum".to_owned(), group_id.to_owned());
        guard.pending_callback_reply.insert(
            (
                "product-experience-officer".to_owned(),
                "group-lgrp_vacuum".to_owned(),
            ),
            Some(7),
        );
        // 另一个群的回调不应泄漏到本群。
        guard
            .session_to_group
            .insert("group-lgrp_other".to_owned(), "lgrp_other".to_owned());
        guard.pending_callback_reply.insert(
            ("software-lead".to_owned(), "group-lgrp_other".to_owned()),
            None,
        );
    }
    let page = mgr.assemble_events_page(
        group_id,
        "local".to_owned(),
        "Dev".to_owned(),
        Some(true),
        7,
        false,
        Vec::new(),
    );
    let pending: Vec<&PendingAgentTurn> = page
        .pending_turns
        .iter()
        .filter(|p| p.group_id == group_id)
        .collect();
    assert_eq!(
        pending.len(),
        1,
        "callback vacuum must surface a pending turn"
    );
    assert_eq!(pending[0].agent_id, "product-experience-officer");
    assert_eq!(pending[0].must_reply, true);
    assert!(pending[0]
        .trigger_reasons
        .contains(&"callback_reply_pending".to_owned()));

    // 已有同 agent 的真实 pending turn 时不重复补（去重）。
    {
        let mut guard = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.persisted.pending_agent_turns.push(PendingAgentTurn {
            group_id: group_id.to_owned(),
            node_id: None,
            agent_id: "product-experience-officer".to_owned(),
            agent_name: "产品体验官".to_owned(),
            trigger_seq: 7,
            prev_seen: 6,
            attempts: 0,
            force: false,
            created_at: Utc::now().to_rfc3339(),
            last_error: None,
            must_reply: true,
            trigger_reasons: vec!["mention".to_owned()],
            chain_depth: 1,
            chain_actors: Vec::new(),
            search_count: None,
            tool_count: None,
            active_tool: None,
            tool_preview: None,
            started_at: None,
        });
    }
    let page2 = mgr.assemble_events_page(
        group_id,
        "local".to_owned(),
        "Dev".to_owned(),
        Some(true),
        7,
        false,
        Vec::new(),
    );
    assert_eq!(
        page2.pending_turns.len(),
        1,
        "dedupe against real pending turns"
    );
    assert_eq!(
        page2.pending_turns[0].trigger_reasons,
        vec!["mention".to_owned()]
    );
}

#[test]
fn is_retryable_turn_error_classifies_transient_vs_permanent() {
    assert!(is_retryable_turn_error("storage error: request cancelled"));
    assert!(is_retryable_turn_error(
        "stream stalled or failed: unexpected eof"
    ));
    assert!(is_retryable_turn_error("upstream http 502: bad gateway"));
    assert!(is_retryable_turn_error(
        "upstream http 429: too many requests"
    ));
    assert!(is_retryable_turn_error("模型返回了空内容"));

    assert!(!is_retryable_turn_error("agent not found: foo"));
    assert!(!is_retryable_turn_error(
        "invalid configuration: missing key"
    ));
    assert!(!is_retryable_turn_error("model not found: <default>"));
    assert!(!is_retryable_turn_error("upstream http 401: Unauthorized"));
    assert!(!is_retryable_turn_error("upstream http 403: Forbidden"));
    assert!(!is_retryable_turn_error("insufficient quota remaining"));
}

#[tokio::test]
async fn sanitize_interrupted_group_session_rewinds_dangling_tool_tail_and_preserves_clean_session(
) {
    let dir = tempdir().unwrap();
    let data_dir = dir.path().join(".data");
    let paths = DataPaths::new(data_dir.clone(), data_dir.join("test.db"));
    let shared = open_shared_sqlite(paths.db_path()).unwrap();
    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped().unwrap();
    let sessions = SessionStore::new(paths.clone());
    let archive = ArchiveStore::from_shared(shared.clone()).unwrap();
    let memory = MemoryStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let tasks = HubTaskStore::from_shared(paths.clone(), shared.clone()).unwrap();
    let schedules = ScheduleStore::from_shared(shared.clone()).unwrap();
    let collab = CollabStore::from_shared(shared).unwrap();
    let caps = CapabilityRegistry::discover(dir.path());
    let llm = LlmHub::from_env(Some(LlmStore::open_in_memory().unwrap())).unwrap();
    let runtime = Runtime::from_llm_hub(
        &llm,
        agents,
        sessions,
        archive,
        memory,
        tasks,
        schedules,
        collab,
        caps,
        CompactPolicy::default(),
        dir.path(),
    );

    let mut clean = HotSession::new_main(HUB_AGENT_ID);
    clean.id = "group-clean".into();
    clean.entries = vec![
        make_entry(1, MessageRole::User, Vec::new()),
        make_entry(2, MessageRole::Assistant, Vec::new()),
    ];
    runtime.sessions().create(&clean).await.unwrap();
    sanitize_interrupted_group_session(&runtime, HUB_AGENT_ID, "group-clean").await;
    let loaded_clean = runtime
        .sessions()
        .get(HUB_AGENT_ID, "group-clean")
        .await
        .unwrap();
    assert_eq!(loaded_clean.entries.len(), 2);

    let tc = ToolCall {
        id: "call-1".into(),
        name: "bash".into(),
        arguments: json!({"command": "echo hi"}),
    };
    let mut dangling = HotSession::new_main(HUB_AGENT_ID);
    dangling.id = "group-dangling".into();
    dangling.entries = vec![
        make_entry(1, MessageRole::User, Vec::new()),
        make_entry(2, MessageRole::Assistant, Vec::new()),
        make_entry(3, MessageRole::User, Vec::new()),
        make_entry(4, MessageRole::Assistant, vec![tc]),
        make_entry(5, MessageRole::Tool, Vec::new()),
    ];
    runtime.sessions().create(&dangling).await.unwrap();
    sanitize_interrupted_group_session(&runtime, HUB_AGENT_ID, "group-dangling").await;
    let loaded_dangling = runtime
        .sessions()
        .get(HUB_AGENT_ID, "group-dangling")
        .await
        .unwrap();
    assert_eq!(loaded_dangling.entries.len(), 2);
    assert_eq!(loaded_dangling.entries.last().unwrap().seq, 2);

    let mut no_prior_assistant = HotSession::new_main(HUB_AGENT_ID);
    no_prior_assistant.id = "group-empty-safe".into();
    no_prior_assistant.entries = vec![
        make_entry(1, MessageRole::User, Vec::new()),
        make_entry(2, MessageRole::Tool, Vec::new()),
    ];
    runtime
        .sessions()
        .create(&no_prior_assistant)
        .await
        .unwrap();
    sanitize_interrupted_group_session(&runtime, HUB_AGENT_ID, "group-empty-safe").await;
    let loaded_empty = runtime
        .sessions()
        .get(HUB_AGENT_ID, "group-empty-safe")
        .await
        .unwrap();
    assert!(loaded_empty.entries.is_empty());
}

#[test]
fn persisted_group_state_backward_compat_and_failed_turn_pruning() {
    let legacy_json = r#"{"watermarks":{"g1":5},"agent_seen_seqs":{"g1:a1":10}}"#;
    let mut state: PersistedGroupState = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(state.watermarks.get("g1"), Some(&5));
    assert_eq!(state.agent_seen_seqs.get("g1:a1"), Some(&10));
    assert!(state.pending_agent_turns.is_empty());
    assert!(state.failed_agent_turns.is_empty());

    // Old expired record (>24h) should be pruned when upserting fresh records.
    state.failed_agent_turns.push(FailedAgentTurn {
        group_id: "g1".into(),
        agent_id: "a1".into(),
        agent_name: "A1".into(),
        trigger_seq: 1,
        error: "stale error".into(),
        attempts: 3,
        failed_at: "2020-01-01T00:00:00Z".into(),
    });

    let now = Utc::now().to_rfc3339();
    for seq in 2..=(MAX_FAILED_TURNS_STORED as i64 + 6) {
        GroupManager::upsert_failed_locked(
            &mut state,
            FailedAgentTurn {
                group_id: "g1".into(),
                agent_id: "a1".into(),
                agent_name: "A1".into(),
                trigger_seq: seq,
                error: format!("err-{seq}"),
                attempts: 1,
                failed_at: now.clone(),
            },
        );
    }
    assert_eq!(state.failed_agent_turns.len(), MAX_FAILED_TURNS_STORED);
    assert!(state.failed_agent_turns.iter().all(|f| f.trigger_seq > 1));
    assert_eq!(state.failed_agent_turns.first().unwrap().trigger_seq, 7);
}

#[test]
fn extracts_deliverable_paths_and_blocks_sensitive_files() {
    let reply = "已导出 Excel：\n\
        📁 导出文件：/home/alex/workspace/projects/demo/exports/monthly_sales_report_202601.xlsx（共 104 行）\n\
        同时附带图表 `/tmp/report chart 2026.png` 和敏感路径 `/etc/passwd` 以及 `/home/alex/.ssh/id_rsa.txt` 和 `/home/alex/.astmora/data/astmora-next.db`。\n\
        还有普通源码 `/home/alex/app/main.rs` 不应自动上传。";
    let paths = extract_deliverable_paths_from_reply(reply);
    let strs: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    assert!(
        strs.contains(
            &"/home/alex/workspace/projects/demo/exports/monthly_sales_report_202601.xlsx"
                .to_owned()
        ),
        "missing xlsx path: {strs:?}"
    );
    assert!(
        strs.contains(&"/tmp/report chart 2026.png".to_owned()),
        "missing backtick path with spaces: {strs:?}"
    );
    assert_eq!(strs.len(), 2, "unexpected extra paths: {strs:?}");
    assert_eq!(
        infer_mime_from_filename("monthly_sales_report_202601.xlsx"),
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
    );
}

#[test]
fn remote_typing_state_surfaces_in_events_page_and_clears_safely() {
    let mgr = in_memory_group_manager();
    let mut sig_rx = mgr.subscribe_signals();
    let group_id = "grp_remote_typing";
    let remote_node = "node_remote_b";
    let self_node = "node_local_a";

    // 1. Remote typing=true stores entry and emits local WS signal with node_id & expires_at.
    let future_exp = (Utc::now() + chrono::Duration::seconds(60)).to_rfc3339();
    mgr.apply_remote_agent_typing(
        group_id,
        remote_node,
        "nabe-analyst",
        "纳贝数据查询专家",
        Some(49),
        true,
        Some(&future_exp),
        RemoteTypingActivity {
            search_count: Some(2),
            tool_count: Some(5),
            active_tool: Some("read_file".to_owned()),
            started_at: Some("2026-12-08T10:00:00Z".to_owned()),
        },
    );

    let sig = sig_rx.try_recv().expect("expected agent_typing signal");
    assert_eq!(sig.event, "agent_typing");
    assert_eq!(sig.node_id.as_deref(), Some(remote_node));
    assert_eq!(sig.agent_id.as_deref(), Some("nabe-analyst"));
    assert_eq!(sig.agent_name.as_deref(), Some("纳贝数据查询专家"));
    assert_eq!(sig.typing, Some(true));
    assert!(sig.expires_at.is_some());
    assert_eq!(sig.search_count, Some(2));
    assert_eq!(sig.tool_count, Some(5));
    assert_eq!(sig.active_tool.as_deref(), Some("read_file"));
    assert_eq!(sig.started_at.as_deref(), Some("2026-12-08T10:00:00Z"));

    let page = mgr.assemble_events_page(
        group_id,
        self_node.to_owned(),
        "Workstation".to_owned(),
        Some(true),
        49,
        false,
        Vec::new(),
    );
    assert_eq!(page.pending_turns.len(), 1);
    assert_eq!(page.pending_turns[0].node_id.as_deref(), Some(remote_node));
    assert_eq!(page.pending_turns[0].agent_id, "nabe-analyst");
    assert_eq!(page.pending_turns[0].trigger_seq, 49);
    assert!(page.pending_turns[0]
        .trigger_reasons
        .contains(&"remote_typing".to_owned()));

    // 2. Stale HTTP snapshot taken BEFORE WS update must NOT clear fresher remote typing.
    let stale_fetch_started = Utc::now() - chrono::Duration::seconds(10);
    mgr.reconcile_remote_typing_snapshot(group_id, self_node, &[], stale_fetch_started);
    let page_after_stale = mgr.assemble_events_page(
        group_id,
        self_node.to_owned(),
        "Workstation".to_owned(),
        Some(true),
        49,
        false,
        Vec::new(),
    );
    assert_eq!(page_after_stale.pending_turns.len(), 1);

    // 3. Fresher empty snapshot (taken AFTER WS update) DOES reconcile and clear.
    let fresh_fetch_started = Utc::now() + chrono::Duration::seconds(1);
    mgr.reconcile_remote_typing_snapshot(group_id, self_node, &[], fresh_fetch_started);
    let sig_clear = sig_rx.try_recv().expect("expected reconcile clear signal");
    assert_eq!(sig_clear.typing, Some(false));
    assert_eq!(sig_clear.node_id.as_deref(), Some(remote_node));

    let page_after_fresh = mgr.assemble_events_page(
        group_id,
        self_node.to_owned(),
        "Workstation".to_owned(),
        Some(true),
        49,
        false,
        Vec::new(),
    );
    assert!(page_after_fresh.pending_turns.is_empty());

    // 4. Snapshot upsert + clear_remote_typing_from_events clears when reply arrives.
    let now = Utc::now();
    mgr.reconcile_remote_typing_snapshot(
        group_id,
        self_node,
        &[GroupTypingState {
            group_id: group_id.to_owned(),
            node_id: remote_node.to_owned(),
            agent_id: "nabe-analyst".to_owned(),
            agent_name: "纳贝数据查询专家".to_owned(),
            seq: Some(50),
            updated_at: now.to_rfc3339(),
            expires_at: (now + chrono::Duration::seconds(60)).to_rfc3339(),
            search_count: Some(1),
            tool_count: Some(2),
            active_tool: Some("grep".to_owned()),
            started_at: Some(now.to_rfc3339()),
        }],
        now,
    );
    assert_eq!(
        mgr.assemble_events_page(
            group_id,
            self_node.to_owned(),
            "Workstation".to_owned(),
            Some(true),
            50,
            false,
            Vec::new(),
        )
        .pending_turns
        .len(),
        1
    );

    mgr.clear_remote_typing_from_events(
        group_id,
        self_node,
        &[GroupEventView {
            group_id: group_id.to_owned(),
            seq: 51,
            kind: EVENT_MESSAGE.to_owned(),
            sender_node_id: remote_node.to_owned(),
            sender_name: "HomeServer".to_owned(),
            task_id: None,
            body: "今日流水汇总".to_owned(),
            payload: json!({
                "sender_type": "agent",
                "sender_agent_id": "nabe-analyst",
                "reply_to_seq": 50
            }),
            mentions: Vec::new(),
            artifact: None,
            created_at: (now + chrono::Duration::seconds(2)).to_rfc3339(),
        }],
    );
    let sig_reply_clear = sig_rx.try_recv().expect("expected reply clear signal");
    assert_eq!(sig_reply_clear.typing, Some(false));
    assert_eq!(sig_reply_clear.agent_id.as_deref(), Some("nabe-analyst"));
    assert!(mgr
        .assemble_events_page(
            group_id,
            self_node.to_owned(),
            "Workstation".to_owned(),
            Some(true),
            51,
            false,
            Vec::new(),
        )
        .pending_turns
        .is_empty());
}

#[test]
fn local_tool_start_tracks_counts_preview_and_enriches_pending_turns() {
    let mgr = in_memory_group_manager();
    let mut sig_rx = mgr.subscribe_signals();
    let group_id = "lgrp_live_tools";
    let session_id = group_window_session_id(group_id);

    {
        let mut guard = mgr.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.persisted.pending_agent_turns.push(PendingAgentTurn {
            group_id: group_id.to_owned(),
            node_id: None,
            agent_id: "architect".to_owned(),
            agent_name: "架构师".to_owned(),
            trigger_seq: 12,
            prev_seen: 11,
            attempts: 0,
            force: false,
            created_at: Utc::now().to_rfc3339(),
            last_error: None,
            must_reply: true,
            trigger_reasons: vec!["mention".to_owned()],
            chain_depth: 1,
            chain_actors: Vec::new(),
            search_count: None,
            tool_count: None,
            active_tool: None,
            tool_preview: None,
            started_at: None,
        });
    }

    mgr.emit_agent_typing_for_seq(group_id, "architect", "架构师", Some(12), true);
    let init_sig = sig_rx.try_recv().expect("initial typing signal");
    assert_eq!(init_sig.typing, Some(true));
    assert_eq!(init_sig.search_count, Some(0));
    assert_eq!(init_sig.tool_count, Some(0));
    assert!(init_sig.started_at.is_some());

    mgr.record_local_tool_start(
        group_id,
        &session_id,
        "architect",
        "架构师",
        "grep",
        &json!({"pattern": "agent_typing", "path": "server/src"}),
    );
    let s1 = sig_rx.try_recv().expect("grep typing signal");
    assert_eq!(s1.search_count, Some(1));
    assert_eq!(s1.tool_count, Some(0));
    assert_eq!(s1.active_tool.as_deref(), Some("grep"));
    assert!(s1
        .tool_preview
        .as_deref()
        .is_some_and(|p| p.starts_with("grep ") && p.contains("agent_typing")));

    mgr.record_local_tool_start(
        group_id,
        &session_id,
        "architect",
        "架构师",
        "read_file",
        &json!({"target_file": "D:\\work\\app.rs", "token": "super-secret"}),
    );
    let s2 = sig_rx.try_recv().expect("read_file typing signal");
    assert_eq!(s2.search_count, Some(1));
    assert_eq!(s2.tool_count, Some(1));
    assert_eq!(s2.active_tool.as_deref(), Some("read_file"));
    assert!(s2
        .tool_preview
        .as_deref()
        .is_some_and(|p| p.contains("read_file") && !p.contains("super-secret")));

    // Page reload snapshot should include the live counts and preview.
    let page = mgr.assemble_events_page(
        group_id,
        "local".to_owned(),
        "Dev".to_owned(),
        Some(true),
        12,
        false,
        Vec::new(),
    );
    assert_eq!(page.pending_turns.len(), 1);
    assert_eq!(page.pending_turns[0].search_count, Some(1));
    assert_eq!(page.pending_turns[0].tool_count, Some(1));
    assert_eq!(
        page.pending_turns[0].active_tool.as_deref(),
        Some("read_file")
    );
    assert!(page.pending_turns[0].tool_preview.is_some());
    assert!(page.pending_turns[0].started_at.is_some());

    // Stopping typing clears local activity state cleanly.
    mgr.emit_agent_typing_for_seq(group_id, "architect", "架构师", Some(12), false);
    let end_sig = sig_rx.try_recv().expect("end typing signal");
    assert_eq!(end_sig.typing, Some(false));
    assert!(end_sig.tool_preview.is_none());
}

#[tokio::test]
async fn project_team_group_is_idempotent_and_receives_studio_notices() {
    let mgr = in_memory_group_manager();
    let members = vec![
        "proj-demo-app".to_owned(),
        "proj-demo-app-qa".to_owned(),
        "pm-software".to_owned(),
    ];
    let g1 = mgr
        .ensure_project_team_group(
            "demo-app",
            "演示商城",
            "proj-studio-001",
            "/tmp/projects/demo-app",
            &members,
        )
        .await
        .expect("create project group");
    assert_eq!(g1.name, "「演示商城」项目组协同群");
    assert!(g1.description.contains("[project:demo-app]"));

    // Re-running with an added UI agent must reuse the same group ID and add the missing member.
    let mut members_v2 = members.clone();
    members_v2.push("proj-demo-app-ui".to_owned());
    let g2 = mgr
        .ensure_project_team_group(
            "demo-app",
            "演示商城",
            "proj-studio-001",
            "/tmp/projects/demo-app",
            &members_v2,
        )
        .await
        .expect("sync project group");
    assert_eq!(g1.id, g2.id, "must reuse existing project group");

    let roster = mgr.local_store().list_agents(&g1.id, "本机").unwrap();
    let ids: Vec<String> = roster.into_iter().map(|a| a.agent_id).collect();
    for expected in [
        "proj-demo-app",
        "proj-demo-app-qa",
        "proj-demo-app-ui",
        "pm-software",
        "intelligence-hub",
    ] {
        assert!(
            ids.iter().any(|id| id == expected),
            "missing expected project group member `{expected}` in {ids:?}"
        );
    }

    // Studio delivery milestone notice lands cleanly in the same group.
    let ev = mgr
        .post_project_team_notice(
            "demo-app",
            "项目管理 Studio",
            "**✅ 用例与原型评审通过，进入研发**",
            json!({"event_type": "review.approved", "project_slug": "demo-app"}),
        )
        .await
        .expect("post notice")
        .expect("expected event");
    assert_eq!(ev.group_id, g1.id);
    let page = mgr.local_store().list_events(&g1.id, 0, 20).unwrap();
    let messages: Vec<&GroupEventView> = page
        .events
        .iter()
        .filter(|e| e.kind == EVENT_MESSAGE)
        .collect();
    assert_eq!(messages.len(), 2, "welcome card + milestone notice");
    assert!(messages[0].body.contains("已正式建群开张"));
    assert!(messages[1].body.contains("用例与原型评审通过"));
}
