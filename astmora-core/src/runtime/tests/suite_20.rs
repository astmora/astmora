#![allow(unused_imports)]
use super::*;

#[tokio::test]
async fn background_fork_timeout_marks_failed_and_triggers_parent_callback() {
    use crate::runtime::ForkRunStatus;

    struct SlowForkLlm {
        main_callbacks: Arc<Mutex<usize>>,
    }

    #[async_trait]
    impl LlmClient for SlowForkLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            if sid.starts_with("fork-") {
                // Exceed the 1s test timeout.
                tokio::time::sleep(Duration::from_secs(5)).await;
                return Ok(CompletionResponse {
                    id: "late".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "too late".into(),
                    ..Default::default()
                });
            }
            if req
                .messages
                .iter()
                .any(|m| m.content.contains("[Background Fork Completed]"))
            {
                *self.main_callbacks.lock().unwrap() += 1;
            }
            Ok(CompletionResponse {
                id: "main-ok".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "acknowledged".into(),
                ..Default::default()
            })
        }
    }

    let callbacks = Arc::new(Mutex::new(0usize));
    let tmp = tempdir().unwrap();
    let (runtime, ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(SlowForkLlm {
            main_callbacks: callbacks.clone(),
        }),
        CompactPolicy::default(),
    );
    let agent = runtime.agents().get(HUB_AGENT_ID).unwrap();
    let parent = runtime
        .sessions()
        .load_or_create_main(HUB_AGENT_ID)
        .await
        .unwrap();
    let (child, _, effective_goal) = runtime
        .prepare_fork_session(
            &agent,
            &parent,
            "slow check",
            &SessionEngine::Api,
            None,
            None,
            None,
            &ws,
            Some("role:action"),
            true,
            true,
            false,
            None,
            None,
        )
        .await
        .unwrap();
    let sid = child.id.clone();
    runtime.forks.register_started(crate::runtime::fork::ForkRunRecord {
        session_id: sid.clone(),
        agent_id: agent.id.clone(),
        parent_session_id: MAIN_SESSION_ID.to_owned(),
        engine: "api".to_owned(),
        capability: Some("role:action".to_owned()),
        goal: effective_goal.clone(),
        background: true,
        keep_open: true,
        callback: true,
        status: ForkRunStatus::Running,
        summary: None,
        error: None,
        started_at: Utc::now(),
        finished_at: None,
    });
    let (fork_turn_id, fork_cancel_rx) = runtime.register_cancel(&agent.id, &sid);
    runtime
        .run_background_fork(
            agent,
            MAIN_SESSION_ID.to_owned(),
            child,
            SessionEngine::Api,
            "api".to_owned(),
            Some("role:action".to_owned()),
            ws,
            effective_goal,
            None,
            false,
            None,
            true,
            true,
            fork_turn_id,
            fork_cancel_rx,
            crate::runtime::engine::CollabTrace::default(),
            None,
            None,
            Some(crate::domain::HubForkRole::Action),
            crate::domain::BranchMergeMode::Report,
            Some(1),
        )
        .await;

    let rec = runtime.get_fork(&sid).expect("fork record must exist");
    assert_eq!(
        rec.status,
        ForkRunStatus::Failed,
        "timed-out background fork must be Failed (not Cancelled)"
    );
    assert!(
        rec.error
            .as_deref()
            .is_some_and(|e| e.contains("timed out after 1s")),
        "expected timeout error, got {:?}",
        rec.error
    );
    assert!(runtime.wait_until_idle(Some(Duration::from_secs(5))).await);
    assert_eq!(
        *callbacks.lock().unwrap(),
        1,
        "timed-out background fork must wake parent via callback"
    );
}

#[tokio::test]
async fn branch_merge_cannot_downgrade_parent_requested_report_to_silent() {
    use crate::domain::BranchMergeMode;
    use crate::runtime::RuntimeMode;

    struct ReportNoDowngradeLlm {
        callback_turns: Arc<Mutex<usize>>,
    }

    #[async_trait]
    impl LlmClient for ReportNoDowngradeLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            let last = req.messages.last().unwrap();
            if sid.starts_with("fork-") {
                return Ok(CompletionResponse {
                    id: "fork-merge-try-silent".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "tc_bm_silent_attempt".into(),
                        name: "branch_merge".into(),
                        arguments: json!({
                            "summary": "found online pet feeder Real智能喂食器",
                            "status": "done",
                            "merge_mode": "silent"
                        }),
                    }],
                    ..Default::default()
                });
            }
            if last.role == MessageRole::Tool {
                return Ok(CompletionResponse {
                    id: "main-after-open".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "我这就去查有没有喂食器，稍等。".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("[Background Fork Completed]") {
                *self.callback_turns.lock().unwrap() += 1;
                return Ok(CompletionResponse {
                    id: "main-report-cb".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "查到了 Real智能喂食器在线，要喂几份？".into(),
                    ..Default::default()
                });
            }
            Ok(CompletionResponse {
                id: "main-open-report-fork".into(),
                model: req.model,
                provider_id: "mock".into(),
                tool_calls: vec![ToolCall {
                    id: "tc_open_report".into(),
                    name: "session_open".into(),
                    arguments: json!({
                        "role": "action",
                        "background": true,
                        "merge_mode": "report",
                        "goal": "check mijia pet feeder"
                    }),
                }],
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let callback_turns = Arc::new(Mutex::new(0usize));
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ReportNoDowngradeLlm {
            callback_turns: callback_turns.clone(),
        }),
        CompactPolicy::default(),
    );
    runtime.set_runtime_mode(RuntimeMode::ConsumerApp);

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
        *callback_turns.lock().unwrap(),
        1,
        "child branch_merge(merge_mode='silent') must not downgrade parent-requested merge_mode='report'"
    );
    let merges = runtime
        .shared_memory()
        .list_merges(HUB_AGENT_ID, MAIN_SESSION_ID, 5)
        .unwrap();
    assert_eq!(merges.len(), 1);
    assert_eq!(merges[0].merge_mode, BranchMergeMode::Report);
}

#[tokio::test]
async fn proactive_if_idle_skips_when_main_ends_with_unanswered_user_or_callback() {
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
                id: "dummy".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let (runtime, _ws) =
        build_custom_runtime_for_test(&tmp, Arc::new(DummyLlm), CompactPolicy::default());
    let main = runtime
        .sessions()
        .load_or_create_main(HUB_AGENT_ID)
        .await
        .unwrap();
    let now = Utc::now();
    let cb_text = "[Background Fork Completed] fork-123 finished";
    let cb_seq = runtime
        .archive()
        .append(&NewHistoryEntry {
            agent_id: HUB_AGENT_ID,
            session_id: &main.id,
            session_kind: main.kind,
            role: MessageRole::User,
            content: cb_text,
            thinking: None,
            tool_calls: &[],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            created_at: now,
        })
        .unwrap();
    runtime
        .sessions()
        .append_out_of_band_entries(
            HUB_AGENT_ID,
            &main.id,
            vec![SessionEntry {
                seq: cb_seq,
                role: MessageRole::User,
                content: cb_text.to_owned(),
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
        )
        .await
        .unwrap();

    // Organic proactive message MUST skip while tail is an unanswered user/callback entry.
    let skipped = runtime
        .deliver_proactive_assistant_message_if_idle(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "这阵忙完先歇口气，喝杯热水。",
        )
        .await
        .unwrap();
    assert!(
        skipped.is_none(),
        "deliver_proactive_assistant_message_if_idle must skip when session ends with unanswered user/callback entry"
    );

    // Once an assistant reply closes the turn, organic proactive outreach is allowed again.
    let reply_seq = runtime
        .deliver_proactive_assistant_message(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "查到了喂食器在线，要喂几份？",
        )
        .await
        .unwrap();
    assert!(reply_seq > cb_seq);

    let delivered = runtime
        .deliver_proactive_assistant_message_if_idle(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "这阵忙完先歇口气，喝杯热水。",
        )
        .await
        .unwrap();
    assert!(
        delivered.is_some(),
        "deliver_proactive_assistant_message_if_idle should succeed once last entry is assistant"
    );
}
