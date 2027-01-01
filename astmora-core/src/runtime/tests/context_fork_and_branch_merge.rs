#![allow(unused_imports)]
use super::*;

/// Runtime-level: after two consecutive compaction failures, host/patrol scheduling
/// must refuse to create a new task (circuit breaker), while a fresh session still compacts.
#[tokio::test]
async fn compact_circuit_breaker_blocks_rescheduling_after_two_consecutive_failures() {
    let tmp = tempdir().unwrap();
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy {
            context_tokens: 1_200,
            soft_watermark_ratio: 0.40,
            keep_recent_entries: 2,
            min_compactable_entries: 2,
        },
    );

    // Seed a heavy "chat-stuck" session so patrol would want to compact it.
    let mut stuck = HotSession::new_main(HUB_AGENT_ID);
    stuck.id = "chat-stuck".to_owned();
    let now = Utc::now();
    for seq in 1..=8 {
        stuck.entries.push(SessionEntry {
            seq,
            role: if seq % 2 == 1 { MessageRole::User } else { MessageRole::Assistant },
            content: format!("stuck turn {seq} {}", "payload ".repeat(80)),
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
    runtime.sessions().create(&stuck).await.unwrap();

    // Two consecutive failures recorded directly in the task store (simulating the
    // "compact session exceeded max rounds" history of chat-5961ea8a).
    for n in 1..=2 {
        let req = CreateCompactTaskRequest {
            created_by: "host_threshold".into(),
            target_agent_id: HUB_AGENT_ID.into(),
            target_session_id: "chat-stuck".into(),
            watermark_seq: n,
            skill_pack: SESSION_COMPACT_CAPABILITY_ID.into(),
            payload: json!({}),
        };
        let task = match runtime.tasks().enqueue_compact(req).unwrap() {
            crate::domain::EnqueueTaskOutcome::Created(t) => t,
            crate::domain::EnqueueTaskOutcome::AlreadyInflight(_) => panic!("expected new task"),
        };
        runtime
            .tasks()
            .mark_failed(&task.id, "compact session exceeded max rounds (12) without applying patch")
            .unwrap();
    }

    // Patrol must NOT create a third task for the tripped target.
    let created = runtime
        .patrol_and_schedule_compacts("hub_patrol", None)
        .await
        .unwrap();
    assert!(
        !created.iter().any(|t| t.target_session_id == "chat-stuck"),
        "circuit breaker must stop patrol from re-scheduling the tripped session"
    );

    // Direct scheduling is rejected with a structured reason (manual callers see why).
    let err = runtime
        .schedule_compact_task(HUB_AGENT_ID, "chat-stuck", "manual", None, None, None)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("circuit breaker"),
        "expected circuit-breaker reason, got: {err}"
    );

    // The breaker must be scoped: another healthy session still schedules normally.
    let mut healthy = HotSession::new_main(HUB_AGENT_ID);
    healthy.id = "chat-healthy".to_owned();
    for seq in 1..=8 {
        healthy.entries.push(SessionEntry {
            seq,
            role: if seq % 2 == 1 { MessageRole::User } else { MessageRole::Assistant },
            content: format!("healthy turn {seq} {}", "payload ".repeat(80)),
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
    runtime.sessions().create(&healthy).await.unwrap();
    let (task, created_flag) = runtime
        .schedule_compact_task(HUB_AGENT_ID, "chat-healthy", "manual", None, None, None)
        .await
        .unwrap();
    assert!(created_flag, "healthy session must still be schedulable");
    assert_eq!(task.target_session_id, "chat-healthy");
}

/// Runtime-level: a tripped circuit whose cooldown has already expired must open again
/// (cooldown is a 24h window anchored at the last failure, not a permanent block).
#[tokio::test]
async fn compact_circuit_breaker_reopens_after_cooldown_expires() {
    let tmp = tempdir().unwrap();
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy {
            context_tokens: 1_200,
            soft_watermark_ratio: 0.40,
            keep_recent_entries: 2,
            min_compactable_entries: 2,
        },
    );

    let mut stuck = HotSession::new_main(HUB_AGENT_ID);
    stuck.id = "chat-stale".to_owned();
    let now = Utc::now();
    for seq in 1..=8 {
        stuck.entries.push(SessionEntry {
            seq,
            role: if seq % 2 == 1 { MessageRole::User } else { MessageRole::Assistant },
            content: format!("stale turn {seq} {}", "payload ".repeat(80)),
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
    runtime.sessions().create(&stuck).await.unwrap();

    // Two failures whose finish time is already 25h in the past (cooldown expired).
    let long_ago = Utc::now() - chrono::Duration::hours(25);
    for n in 1..=2 {
        let req = CreateCompactTaskRequest {
            created_by: "host_threshold".into(),
            target_agent_id: HUB_AGENT_ID.into(),
            target_session_id: "chat-stale".into(),
            watermark_seq: n,
            skill_pack: SESSION_COMPACT_CAPABILITY_ID.into(),
            payload: json!({}),
        };
        let task = match runtime.tasks().enqueue_compact(req).unwrap() {
            crate::domain::EnqueueTaskOutcome::Created(t) => t,
            crate::domain::EnqueueTaskOutcome::AlreadyInflight(_) => panic!("expected new task"),
        };
        // Fail, then backdate finished_at through the store's SQLite handle (test-only
        // surgery) so the 24h cooldown window has already expired.
        let _failed = runtime
            .tasks()
            .mark_failed(&task.id, "old failure")
            .unwrap();
        {
            let conn = runtime.tasks().conn_for_tests();
            conn.execute(
                "UPDATE hub_tasks SET finished_at = ?1 WHERE id = ?2",
                rusqlite::params![long_ago.to_rfc3339(), task.id],
            )
            .unwrap();
        }
    }

    let (task, created_flag) = runtime
        .schedule_compact_task(HUB_AGENT_ID, "chat-stale", "manual", None, None, None)
        .await
        .expect("expired cooldown must allow scheduling again");
    assert!(created_flag);
    assert_eq!(task.target_session_id, "chat-stale");
}

/// Runtime-level: retired sessions are excluded from patrol inspection and can never
/// be scheduled (business has migrated to a successor session).
#[tokio::test]
async fn retired_sessions_are_excluded_from_patrol_and_scheduling() {
    let tmp = tempdir().unwrap();
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy {
            context_tokens: 1_200,
            soft_watermark_ratio: 0.40,
            keep_recent_entries: 2,
            min_compactable_entries: 2,
        },
    );

    let mut migrated = HotSession::new_main(HUB_AGENT_ID);
    migrated.id = "chat-migrated".to_owned();
    let now = Utc::now();
    for seq in 1..=8 {
        migrated.entries.push(SessionEntry {
            seq,
            role: if seq % 2 == 1 { MessageRole::User } else { MessageRole::Assistant },
            content: format!("migrated turn {seq} {}", "payload ".repeat(80)),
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
    runtime.sessions().create(&migrated).await.unwrap();

    let retired = runtime
        .retire_session(HUB_AGENT_ID, "chat-migrated", Some("business moved to chat-successor"))
        .await
        .unwrap();
    assert_eq!(retired.status, SessionStatus::Retired);

    // Patrol inspection skips it entirely.
    let reports = runtime.inspect_sessions(Some(HUB_AGENT_ID)).await.unwrap();
    assert!(
        !reports.iter().any(|r| r.session_id == "chat-migrated"),
        "retired sessions must not appear in patrol inspection"
    );

    // Direct scheduling is rejected with the retired reason.
    let err = runtime
        .schedule_compact_task(HUB_AGENT_ID, "chat-migrated", "manual", None, None, None)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("retired"),
        "expected retired rejection reason, got: {err}"
    );

    // Main session can never be retired.
    let err = runtime
        .retire_session(HUB_AGENT_ID, MAIN_SESSION_ID, None)
        .await
        .unwrap_err();
    assert!(matches!(err, crate::domain::DomainError::ProtectedMainSession));
}

/// Runtime-level: executing a failing compact task twice trips the breaker and publishes
/// `CompactCooldown` on the second failure so the server can surface a human notice.
#[tokio::test]
async fn compact_task_failure_publishes_cooldown_event_when_threshold_tripped() {
    let (events_tx, mut events_rx) = mpsc::unbounded_channel::<RuntimeEvent>();
    let tmp = tempdir().unwrap();
    let (runtime, _) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy {
            context_tokens: 1_200,
            soft_watermark_ratio: 0.40,
            keep_recent_entries: 2,
            min_compactable_entries: 2,
        },
    );

    // A session with enough entries to be compactable.
    let mut session = HotSession::new_main(HUB_AGENT_ID);
    session.id = "chat-cooldown".to_owned();
    let now = Utc::now();
    for seq in 1..=8 {
        session.entries.push(SessionEntry {
            seq,
            role: if seq % 2 == 1 { MessageRole::User } else { MessageRole::Assistant },
            content: format!("cooldown turn {seq} {}", "payload ".repeat(80)),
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
    runtime.sessions().create(&session).await.unwrap();

    // Seed one prior failure FIRST so this execution's failure becomes the 2nd consecutive.
    let prior = CreateCompactTaskRequest {
        created_by: "test".into(),
        target_agent_id: HUB_AGENT_ID.into(),
        target_session_id: "chat-cooldown".into(),
        watermark_seq: 2,
        skill_pack: SESSION_COMPACT_CAPABILITY_ID.into(),
        payload: json!({}),
    };
    let prior_task = match runtime.tasks().enqueue_compact(prior).unwrap() {
        crate::domain::EnqueueTaskOutcome::Created(t) => t,
        crate::domain::EnqueueTaskOutcome::AlreadyInflight(_) => panic!("expected new task"),
    };
    runtime
        .tasks()
        .mark_failed(&prior_task.id, "compact session exceeded max rounds (12) without applying patch")
        .unwrap();

    let req = CreateCompactTaskRequest {
        created_by: "test".into(),
        target_agent_id: HUB_AGENT_ID.into(),
        target_session_id: "chat-cooldown".into(),
        watermark_seq: 4,
        skill_pack: SESSION_COMPACT_CAPABILITY_ID.into(),
        payload: json!({}),
    };
    let task = match runtime.tasks().enqueue_compact(req).unwrap() {
        crate::domain::EnqueueTaskOutcome::Created(t) => t,
        crate::domain::EnqueueTaskOutcome::AlreadyInflight(_) => panic!("expected new task"),
    };

    // Execute with an LLM that never calls session_compact_apply -> task fails.
    let updated = runtime
        .execute_compact_task(task, Some(events_tx))
        .await
        .unwrap();
    assert_eq!(updated.status, HubTaskStatus::Failed);

    // The CompactCooldown event must have been published on the runtime-wide bus.
    let mut saw_cooldown = false;
    while let Ok(ev) = events_rx.try_recv() {
        if let RuntimeEvent::CompactCooldown {
            target_session_id,
            consecutive_failures,
            ..
        } = ev
        {
            assert_eq!(target_session_id, "chat-cooldown");
            assert_eq!(consecutive_failures, 2);
            saw_cooldown = true;
        }
    }
    assert!(
        saw_cooldown,
        "expected RuntimeEvent::CompactCooldown when the threshold is tripped"
    );

    // And the breaker now blocks further scheduling.
    let err = runtime
        .schedule_compact_task(HUB_AGENT_ID, "chat-cooldown", "hub_patrol", None, None, None)
        .await
        .err()
        .expect("breaker must now block scheduling");
    assert!(err.to_string().contains("circuit breaker"));
}

#[tokio::test]
async fn board_snapshot_prunes_dead_ephemeral_bg_and_compact_attentions() {
    let tmp = tempdir().unwrap();
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy::default(),
    );

    // Dead ephemeral workers left behind after crash/restart (not in cancel_state).
    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            "bg-gatekeeper-incident-dead1",
            "zombie triage",
            None,
            None,
            None,
            None,
        )
        .unwrap();
    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            "compact-dead2",
            "zombie compact",
            None,
            None,
            None,
            None,
        )
        .unwrap();
    // Persisted focus on a normal chat window (must be preserved even when idle).
    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            "chat-alive",
            "persistent user focus",
            None,
            None,
            None,
            None,
        )
        .unwrap();
    // Live running background worker (must remain visible while running).
    let (_tid, _rx) = runtime.register_cancel(HUB_AGENT_ID, "bg-gatekeeper-incident-live1");
    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            "bg-gatekeeper-incident-live1",
            "live triage",
            None,
            None,
            None,
            None,
        )
        .unwrap();

    let snap = runtime.board_snapshot(Some(HUB_AGENT_ID)).unwrap();
    assert!(
        snap.windows
            .iter()
            .any(|w| w.session_id == "bg-gatekeeper-incident-live1" && w.running),
        "live background triage window should remain visible: {snap:?}"
    );
    assert!(
        snap.windows
            .iter()
            .any(|w| w.session_id == "chat-alive" && !w.running && w.current_focus.is_some()),
        "normal chat window focus must be preserved: {snap:?}"
    );
    assert!(
        !snap
            .windows
            .iter()
            .any(|w| w.session_id == "bg-gatekeeper-incident-dead1"
                || w.session_id == "compact-dead2"),
        "dead ephemeral bg-/compact- windows must be pruned: {snap:?}"
    );
    assert_eq!(snap.counts.busy_windows, 2);

    // Verify dead rows were deleted from SQLite as well.
    assert!(runtime
        .board()
        .get_attention(HUB_AGENT_ID, "bg-gatekeeper-incident-dead1")
        .unwrap()
        .is_idle());
    assert!(runtime
        .board()
        .get_attention(HUB_AGENT_ID, "compact-dead2")
        .unwrap()
        .is_idle());
}

#[tokio::test]
async fn recover_on_startup_clears_orphan_ephemeral_window_attentions() {
    let tmp = tempdir().unwrap();
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy::default(),
    );

    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            "bg-gatekeeper-incident-old",
            "old triage",
            None,
            None,
            None,
            None,
        )
        .unwrap();
    runtime
        .set_window_focus(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "main goal",
            None,
            None,
            None,
            None,
        )
        .unwrap();

    runtime.recover_on_startup().await.unwrap();

    assert!(runtime
        .board()
        .get_attention(HUB_AGENT_ID, "bg-gatekeeper-incident-old")
        .unwrap()
        .is_idle());
    assert!(runtime
        .board()
        .get_attention(HUB_AGENT_ID, MAIN_SESSION_ID)
        .unwrap()
        .current_focus
        .is_some());
}

#[tokio::test]
async fn close_session_clears_non_main_window_attention() {
    let tmp = tempdir().unwrap();
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ScriptedLlm::new(vec![])),
        CompactPolicy::default(),
    );

    let sess = runtime
        .create_chat_session(HUB_AGENT_ID, Some("temp"))
        .await
        .unwrap();
    let sid = sess.id.as_str();
    runtime
        .set_window_focus(HUB_AGENT_ID, sid, "working on temp", None, None, None, None)
        .unwrap();
    assert!(runtime
        .board()
        .get_attention(HUB_AGENT_ID, sid)
        .unwrap()
        .current_focus
        .is_some());

    let _ = runtime.close_session(HUB_AGENT_ID, sid).await;
    assert!(runtime
        .board()
        .get_attention(HUB_AGENT_ID, sid)
        .unwrap()
        .is_idle());
}

#[tokio::test]
async fn hub_mind_windows_bind_independent_api_models_without_leaking_to_acp() {
    use crate::domain::{HotSession, HubForkRole, SessionKind, BRAIN_OPS_SESSION_ID};

    struct ModelRecordingLlm {
        seen_models: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl LlmClient for ModelRecordingLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            self.seen_models.lock().unwrap().push(req.model.clone());
            Ok(CompletionResponse {
                id: "model-rec".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let seen_models = Arc::new(Mutex::new(Vec::new()));
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ModelRecordingLlm {
            seen_models: seen_models.clone(),
        }),
        CompactPolicy::default(),
    );

    let mut hub_cfg = runtime.agents().get(HUB_AGENT_ID).unwrap();
    hub_cfg.model = Some("default-api-model".into());
    runtime.agents().save(&hub_cfg).unwrap();

    // Bind distinct API models to `main` & a Hub Fork; leave `brain-ops` unset (inherits default-api-model).
    let mut fork = HotSession::new_main(HUB_AGENT_ID);
    fork.id = "fork-strat-1".into();
    fork.kind = SessionKind::Fork;
    fork.parent_session_id = Some(MAIN_SESSION_ID.into());
    fork.capability = Some(HubForkRole::Research.capability_tag());
    runtime.sessions().create(&fork).await.unwrap();

    let tac = runtime
        .set_session_acp_config(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            SessionEngine::Api,
            None,
            Some(Some("tactical-fast-model".into())),
            None,
        )
        .await
        .unwrap();
    assert_eq!(tac.model.as_deref(), Some("tactical-fast-model"));
    assert_eq!(tac.acp_model, None);

    let strat = runtime
        .set_session_acp_config(
            HUB_AGENT_ID,
            "fork-strat-1",
            SessionEngine::Api,
            None,
            Some(Some("strategy-reasoning-model".into())),
            None,
        )
        .await
        .unwrap();
    assert_eq!(strat.model.as_deref(), Some("strategy-reasoning-model"));
    assert_eq!(strat.acp_model, None);

    runtime
        .sessions()
        .load_or_create_hub_mind(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID)
        .await
        .unwrap();

    for sid in [MAIN_SESSION_ID, "fork-strat-1", BRAIN_OPS_SESSION_ID] {
        runtime
            .run_turn(
                TurnRequest {
                    agent_id: HUB_AGENT_ID.into(),
                    session_id: sid.into(),
                    message: format!("hello {sid}"),
                    images: Vec::new(),
                    model_override: None,
                },
                None,
            )
            .await
            .unwrap();
    }

    let recorded = seen_models.lock().unwrap().clone();
    assert_eq!(
        recorded,
        vec![
            "tactical-fast-model".to_owned(),
            "strategy-reasoning-model".to_owned(),
            "default-api-model".to_owned(),
        ]
    );

    // SessionSummary exposes persisted window model overrides.
    let list = runtime.sessions().list(HUB_AGENT_ID).unwrap();
    assert_eq!(
        list.iter()
            .find(|s| s.id == MAIN_SESSION_ID)
            .and_then(|s| s.model.as_deref()),
        Some("tactical-fast-model")
    );
    assert_eq!(
        list.iter()
            .find(|s| s.id == BRAIN_OPS_SESSION_ID)
            .and_then(|s| s.model.as_deref()),
        None
    );

    // Switching `main` to ACP without acp_model MUST NOT leak session.model into acp_model.
    let acp_switched = runtime
        .set_session_acp_config(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            SessionEngine::Acp {
                agent_id: "claude".into(),
            },
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(acp_switched.acp_model, None);
    assert_eq!(acp_switched.model.as_deref(), Some("tactical-fast-model"));
}

#[tokio::test]
async fn hub_background_delegation_defaults_callback_to_caller_or_main() {
    use crate::domain::BRAIN_OPS_SESSION_ID;

    struct CallbackRoutingLlm {
        callback_sessions: Arc<Mutex<Vec<String>>>,
        callback_done: Arc<Notify>,
    }

    #[async_trait]
    impl LlmClient for CallbackRoutingLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let aid = req.agent_id.clone().unwrap_or_default();
            let sid = req.window_id.clone().unwrap_or_default();
            if aid == "spec-1" {
                return Ok(CompletionResponse {
                    id: "spec-1-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "spec-1 deliverable ok".into(),
                    ..Default::default()
                });
            }
            let last = req.messages.last().unwrap();
            if last.role == MessageRole::Tool {
                return Ok(CompletionResponse {
                    id: "hub-delegated".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已后台派发".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("[Delegation Completed]") {
                self.callback_sessions.lock().unwrap().push(sid);
                self.callback_done.notify_one();
                return Ok(CompletionResponse {
                    id: "hub-cb-ack".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已接收后台交付".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("委派任务") {
                return Ok(CompletionResponse {
                    id: "hub-call".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "call-del".into(),
                        name: "hub_orchestrate".into(),
                        arguments: json!({
                            "action": "delegate",
                            "target_agent_id": "spec-1",
                            "task": "run background task",
                            "session_mode": "isolated",
                            "background": true
                        }),
                    }],
                    ..Default::default()
                });
            }
            Ok(CompletionResponse {
                id: "default".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let callback_sessions = Arc::new(Mutex::new(Vec::new()));
    let callback_done = Arc::new(Notify::new());
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(CallbackRoutingLlm {
            callback_sessions: callback_sessions.clone(),
            callback_done: callback_done.clone(),
        }),
        CompactPolicy::default(),
    );
    let mut spec_cfg = crate::domain::AgentConfig::default_hub();
    spec_cfg.id = "spec-1".into();
    spec_cfg.name = "spec-1".into();
    spec_cfg.is_hub = false;
    runtime.agents().create(spec_cfg).unwrap();

    // 1. Delegated from `main` without explicit `callback_session` -> callback goes back to `main`.
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "委派任务 from main".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), callback_done.notified())
        .await
        .expect("callback from main delegation must complete");

    // 2. Delegated from `brain-ops` -> callback returns to `brain-ops`.
    runtime
        .sessions()
        .load_or_create_hub_mind(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID)
        .await
        .unwrap();
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: BRAIN_OPS_SESSION_ID.into(),
                message: "委派任务 from brain-ops".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), callback_done.notified())
        .await
        .expect("callback from brain-ops delegation must complete");

    let recorded = callback_sessions.lock().unwrap().clone();
    assert_eq!(
        recorded,
        vec![MAIN_SESSION_ID.to_owned(), BRAIN_OPS_SESSION_ID.to_owned()]
    );

    let main_sess = runtime
        .sessions()
        .get(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(
        main_sess
            .entries
            .iter()
            .any(|e| e.content.contains("[Delegation Completed]")),
        "main session must receive callbacks triggered from main by default"
    );

    let ops_sess = runtime
        .sessions()
        .get(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID)
        .await
        .unwrap();
    assert!(
        ops_sess
            .entries
            .iter()
            .any(|e| e.content.contains("[Delegation Completed]")),
        "brain-ops must receive callbacks triggered from brain-ops"
    );
}

#[tokio::test]
async fn hub_delegate_dedupe_gate_rejects_active_and_allows_completed_same_card() {
    use std::sync::atomic::{AtomicBool, Ordering};

    struct DedupeGateLlm {
        tool_results: Arc<Mutex<Vec<String>>>,
        spec_ran: Arc<AtomicBool>,
    }

    #[async_trait]
    impl LlmClient for DedupeGateLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let aid = req.agent_id.clone().unwrap_or_default();
            if aid == "spec-93" {
                self.spec_ran.store(true, Ordering::SeqCst);
                return Ok(CompletionResponse {
                    id: "spec-93-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "spec-93 deliverable ok".into(),
                    ..Default::default()
                });
            }
            let last = req.messages.last().unwrap();
            if last.role == MessageRole::Tool {
                self.tool_results.lock().unwrap().push(last.content.clone());
                return Ok(CompletionResponse {
                    id: "hub-after-tool".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "HUB_STEP_DONE".into(),
                    ..Default::default()
                });
            }
            Ok(CompletionResponse {
                id: "hub-call".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: String::new(),
                tool_calls: vec![ToolCall {
                    id: "call-dedupe".into(),
                    name: "hub_orchestrate".into(),
                    arguments: json!({
                        "action": "delegate",
                        "target_agent_id": "spec-93",
                        "task_id": "task-dedupe-93",
                        "task": "run same-card task",
                        "session_mode": "main",
                        "background": false
                    }),
                }],
                ..Default::default()
            })
        }
    }

    fn spawn_spec_93(runtime: &Runtime) {
        let mut spec = crate::domain::AgentConfig::default_hub();
        spec.id = "spec-93".into();
        spec.name = "spec-93".into();
        spec.is_hub = false;
        runtime.agents().create(spec).unwrap();
    }

    // ---- 路径①：同卡已有活跃委派（hub_delegated 无闭环）→ 拒绝派发 ----
    let tmp_a = tempdir().unwrap();
    let results_a = Arc::new(Mutex::new(Vec::<String>::new()));
    let spec_ran_a = Arc::new(AtomicBool::new(false));
    let (runtime_a, _ws_a) = build_custom_runtime_for_test(
        &tmp_a,
        Arc::new(DedupeGateLlm {
            tool_results: results_a.clone(),
            spec_ran: spec_ran_a.clone(),
        }),
        CompactPolicy::default(),
    );
    spawn_spec_93(&runtime_a);
    runtime_a
        .archive()
        .record_event(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "hub_delegated",
            &json!({
                "task_id": "task-dedupe-93",
                "target_agent_id": "spec-93",
                "session_mode": "isolated",
                "background": true,
                "task": "in-flight work by twin worker"
            }),
        )
        .unwrap();
    let out_a = runtime_a
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "委派同卡任务（活跃在途）".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    let tools_a = results_a.lock().unwrap().clone();
    assert!(
        tools_a.iter().any(|t| {
            t.contains("active delegation already running")
                && t.contains("task-dedupe-93")
                && t.contains("twin worker")
        }),
        "gate must reject twin dispatch with explicit error, got: {tools_a:?}"
    );
    assert!(
        !spec_ran_a.load(Ordering::SeqCst),
        "rejected twin dispatch must not run the specialist at all"
    );
    assert_eq!(out_a.content, "HUB_STEP_DONE");
    // 拒绝必须留痕（delegation_dedupe_rejected 账本事件）。
    let since = (Utc::now() - chrono::Duration::hours(24)).to_rfc3339();
    let rejected = runtime_a
        .archive()
        .list_events_by_kind_prefix("delegation_dedupe_rejected", &since, 10)
        .unwrap();
    assert!(
        rejected
            .iter()
            .any(|r| r.payload.get("task_id").and_then(Value::as_str) == Some("task-dedupe-93")),
        "rejection must be recorded in run_events for audit, got: {rejected:?}"
    );

    // ---- 路径②：同卡委派已 completed（fork_callback_delivered 闭环）→ 允许重派 ----
    let tmp_b = tempdir().unwrap();
    let results_b = Arc::new(Mutex::new(Vec::<String>::new()));
    let spec_ran_b = Arc::new(AtomicBool::new(false));
    let (runtime_b, _ws_b) = build_custom_runtime_for_test(
        &tmp_b,
        Arc::new(DedupeGateLlm {
            tool_results: results_b.clone(),
            spec_ran: spec_ran_b.clone(),
        }),
        CompactPolicy::default(),
    );
    spawn_spec_93(&runtime_b);
    runtime_b
        .archive()
        .record_event(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "hub_delegated",
            &json!({
                "task_id": "task-dedupe-93",
                "target_agent_id": "spec-93",
                "session_mode": "isolated",
                "background": true,
                "task": "previous round completed"
            }),
        )
        .unwrap();
    runtime_b
        .archive()
        .record_event(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "fork_callback_delivered",
            &json!({ "fork_session_ids": ["task-dedupe-93"], "triggered_turn": true }),
        )
        .unwrap();
    runtime_b
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "委派同卡任务（已完成）".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    let tools_b = results_b.lock().unwrap().clone();
    assert!(
        tools_b
            .iter()
            .any(|t| t.contains("spec-93 deliverable ok")),
        "completed delegation must allow re-dispatch and return the deliverable, got: {tools_b:?}"
    );
    assert!(
        spec_ran_b.load(Ordering::SeqCst),
        "allowed re-dispatch must actually run the specialist"
    );
}

