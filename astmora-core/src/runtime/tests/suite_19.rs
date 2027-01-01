#![allow(unused_imports)]
use super::*;

#[tokio::test]
async fn premature_transition_fragment_nudges_once_and_does_not_affect_normal_short_replies() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct ScriptedRepliesLlm {
        replies: Mutex<std::collections::VecDeque<String>>,
        calls: AtomicUsize,
        saw_continuation_nudge: AtomicBool,
    }
    #[async_trait]
    impl LlmClient for ScriptedRepliesLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if req
                .messages
                .iter()
                .any(|m| m.content.contains("[System continuation]"))
            {
                self.saw_continuation_nudge.store(true, Ordering::SeqCst);
            }
            let content = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| "fallback".to_owned());
            Ok(CompletionResponse {
                id: "scripted-reply".into(),
                model: req.model,
                provider_id: "mock".into(),
                content,
                ..Default::default()
            })
        }
    }

    // Case A: #74 transitional fragment triggers 1 continuation nudge and completes with final answer.
    let tmp_a = tempdir().unwrap();
    let llm_a = Arc::new(ScriptedRepliesLlm {
        replies: Mutex::new(std::collections::VecDeque::from([
            "现在读 ChatScrollPolicy.kt：".to_owned(),
            "已完成检查，确认滚动策略无回归。".to_owned(),
        ])),
        calls: AtomicUsize::new(0),
        saw_continuation_nudge: AtomicBool::new(false),
    });
    let (rt_a, _ws_a) =
        build_custom_runtime_for_test(&tmp_a, llm_a.clone(), CompactPolicy::default());
    let out_a = rt_a
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "检查 ChatScrollPolicy.kt 滚动策略".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(llm_a.calls.load(Ordering::SeqCst), 2);
    assert!(llm_a.saw_continuation_nudge.load(Ordering::SeqCst));
    assert_eq!(out_a.content, "已完成检查，确认滚动策略无回归。");

    // Case B: Hard cap of 1 continuation nudge per turn — consecutive fragments must not loop.
    let tmp_b = tempdir().unwrap();
    let llm_b = Arc::new(ScriptedRepliesLlm {
        replies: Mutex::new(std::collections::VecDeque::from([
            "现在读 ChatScrollPolicy.kt：".to_owned(),
            "接下来我来看 MainActivity.kt：".to_owned(),
            "should never be reached".to_owned(),
        ])),
        calls: AtomicUsize::new(0),
        saw_continuation_nudge: AtomicBool::new(false),
    });
    let (rt_b, _ws_b) =
        build_custom_runtime_for_test(&tmp_b, llm_b.clone(), CompactPolicy::default());
    let out_b = rt_b
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "继续检查".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        llm_b.calls.load(Ordering::SeqCst),
        2,
        "continuation nudge must be capped strictly at 1 per turn"
    );
    assert_eq!(out_b.content, "接下来我来看 MainActivity.kt：");

    // Case C: Normal short replies ("5", "好的", "已完成") must never trigger a continuation nudge.
    for short_reply in ["5", "好的", "已完成"] {
        let tmp_c = tempdir().unwrap();
        let llm_c = Arc::new(ScriptedRepliesLlm {
            replies: Mutex::new(std::collections::VecDeque::from([short_reply.to_owned()])),
            calls: AtomicUsize::new(0),
            saw_continuation_nudge: AtomicBool::new(false),
        });
        let (rt_c, _ws_c) =
            build_custom_runtime_for_test(&tmp_c, llm_c.clone(), CompactPolicy::default());
        let out_c = rt_c
            .run_turn(
                TurnRequest {
                    agent_id: HUB_AGENT_ID.into(),
                    session_id: MAIN_SESSION_ID.into(),
                    message: "直接回复结果".into(),
                    images: vec![],
                    model_override: None,
                },
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            llm_c.calls.load(Ordering::SeqCst),
            1,
            "normal short reply `{short_reply}` must finish in 1 call"
        );
        assert!(
            !llm_c.saw_continuation_nudge.load(Ordering::SeqCst),
            "normal short reply `{short_reply}` must not trigger continuation nudge"
        );
        assert_eq!(out_c.content, short_reply);
    }
}

#[tokio::test]
async fn round_budget_85_percent_warning_injected_once_in_tool_loop() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MockStepToolProvider;
    #[async_trait]
    impl crate::runtime::ToolProvider for MockStepToolProvider {
        fn id(&self) -> &str {
            "mock-step-probe"
        }

        fn tools_for_session(
            &self,
            _agent: &crate::domain::AgentConfig,
            _kind: SessionKind,
        ) -> Vec<crate::llm::ToolDefinition> {
            vec![crate::llm::ToolDefinition {
                name: "step_probe".to_owned(),
                description: "No-op probe for round budget test".to_owned(),
                parameters: json!({
                    "type": "object",
                    "properties": { "step": { "type": "integer" } },
                    "required": ["step"]
                }),
            }]
        }

        async fn execute(
            &self,
            _ctx: &crate::runtime::ToolContext,
            name: &str,
            arguments: &Value,
        ) -> Option<crate::runtime::ToolExecutionOutput> {
            if name == "step_probe" {
                Some(crate::runtime::ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "args": arguments
                })))
            } else {
                None
            }
        }
    }

    struct BudgetProbeLlm {
        step: AtomicUsize,
        soft_warning_counts_per_round: Mutex<Vec<(usize, usize)>>,
    }
    #[async_trait]
    impl LlmClient for BudgetProbeLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let cur = self.step.fetch_add(1, Ordering::SeqCst);
            let soft_warn_count = req
                .messages
                .iter()
                .filter(|m| m.content.contains("[System wrap-up]") && m.content.contains("~85%"))
                .count();
            self.soft_warning_counts_per_round
                .lock()
                .unwrap()
                .push((cur, soft_warn_count));
            // Hub Main max_tool_rounds = 32 -> 85% threshold = (32 * 85) / 100 = 27.
            // Execute 28 tool rounds (0..=27) so round 27 sees the warning and round 28
            // proves it is not injected a second time, then finish cleanly on round 28.
            if cur <= 27 {
                Ok(CompletionResponse {
                    id: format!("step-{cur}"),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: String::new(),
                    tool_calls: vec![crate::llm::ToolCall {
                        id: format!("call_step_{cur}"),
                        name: "step_probe".to_owned(),
                        arguments: json!({ "step": cur }),
                    }],
                    ..Default::default()
                })
            } else {
                Ok(CompletionResponse {
                    id: "step-done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "已按 85% 轮次预警收敛并输出最终交付报告。".to_owned(),
                    ..Default::default()
                })
            }
        }
    }

    let tmp = tempdir().unwrap();
    let llm = Arc::new(BudgetProbeLlm {
        step: AtomicUsize::new(0),
        soft_warning_counts_per_round: Mutex::new(Vec::new()),
    });
    let (rt, _ws) = build_custom_runtime_for_test(&tmp, llm.clone(), CompactPolicy::default());
    rt.extensions()
        .register_tool_provider(Arc::new(MockStepToolProvider));

    let out = rt
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "执行多轮检查并在预警后收敛".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(out.content, "已按 85% 轮次预警收敛并输出最终交付报告。");

    let counts = llm.soft_warning_counts_per_round.lock().unwrap().clone();
    assert_eq!(counts.len(), 29);
    // Rounds 0..=26: not yet at 85% -> 0 warnings
    for (r, c) in &counts[..=26] {
        assert_eq!(*c, 0, "round {r} must not have 85% warning yet");
    }
    // Round 27 (after 27 completed rounds = 85% of 32): warning injected once
    assert_eq!(counts[27], (27, 1), "round 27 must see 85% warning once");
    // Round 28: ephemeral wrap-up from round 27 is pruned by context assembly,
    // and no duplicate 85% warning is injected on round 27's tail.
    assert_eq!(
        counts[28],
        (28, 0),
        "round 28 must not receive a duplicate 85% warning"
    );
    let session = rt
        .sessions()
        .get(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    let persisted_soft_warnings = session
        .entries
        .iter()
        .filter(|e| e.content.contains("[System wrap-up]") && e.content.contains("~85%"))
        .count();
    assert_eq!(
        persisted_soft_warnings, 1,
        "session history must record exactly one 85% round budget warning per turn"
    );
}

#[tokio::test]
async fn attention_gate_exempts_consumer_main_ops_brain_and_hub_forks_while_standalone_enforces() {
    use crate::domain::{HotSession, HubForkRole, SessionKind, BRAIN_OPS_SESSION_ID};
    use crate::runtime::RuntimeMode;

    struct FocusGateProbeLlm {
        gate_hits: Arc<Mutex<Vec<(String, bool)>>>,
    }

    #[async_trait]
    impl LlmClient for FocusGateProbeLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            let last = req.messages.last().unwrap();
            if last.role == MessageRole::Tool {
                self.gate_hits
                    .lock()
                    .unwrap()
                    .push((sid, last.content.contains("[Attention Gate]")));
                return Ok(CompletionResponse {
                    id: "done".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "probe ok".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("call_write") {
                return Ok(CompletionResponse {
                    id: "tc-write".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "c_write".into(),
                        name: "write".into(),
                        arguments: json!({"path": "action_probe.txt", "content": "ok"}),
                    }],
                    ..Default::default()
                });
            }
            if last.content.contains("call_bash") {
                return Ok(CompletionResponse {
                    id: "tc-bash".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "c_bash".into(),
                        name: "bash".into(),
                        arguments: json!({"command": "echo ops-diag"}),
                    }],
                    ..Default::default()
                });
            }
            if last.content.contains("call_delegate") {
                return Ok(CompletionResponse {
                    id: "tc-del".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "c_del".into(),
                        name: "hub_orchestrate".into(),
                        arguments: json!({
                            "action": "delegate",
                            "target_agent_id": "missing-spec",
                            "task": "test gate"
                        }),
                    }],
                    ..Default::default()
                });
            }
            Ok(CompletionResponse {
                id: "plain".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let gate_hits = Arc::new(Mutex::new(Vec::new()));
    let (rt, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(FocusGateProbeLlm {
            gate_hits: gate_hits.clone(),
        }),
        CompactPolicy::default(),
    );
    rt.set_runtime_mode(RuntimeMode::ConsumerApp);

    // Pre-seed a deferred stack item on ConsumerApp Hub main to verify round_batch never nudges main.
    rt.board()
        .set_focus(HUB_AGENT_ID, MAIN_SESSION_ID, "stale A", None, None, None)
        .unwrap();
    rt.board()
        .set_focus(HUB_AGENT_ID, MAIN_SESSION_ID, "stale B", None, None, None)
        .unwrap();
    let main_out = rt
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "hello consumer main".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(main_out.content, "ok");

    rt.sessions()
        .load_or_create_hub_mind(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID)
        .await
        .unwrap();
    let mut fork_action = HotSession::new_main(HUB_AGENT_ID);
    fork_action.id = "fork-gate-act".into();
    fork_action.kind = SessionKind::Fork;
    fork_action.parent_session_id = Some(MAIN_SESSION_ID.into());
    fork_action.capability = Some(HubForkRole::Action.capability_tag());
    rt.sessions().create(&fork_action).await.unwrap();

    for (sid, prompt) in [
        (BRAIN_OPS_SESSION_ID, "call_bash"),
        ("fork-gate-act", "call_write"),
    ] {
        rt.run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: sid.into(),
                message: prompt.into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    }

    // Specialist back brain (`brain-ops`) must also be exempt from [Attention Gate] so direct
    // background work dispatches (e.g. comfyui-lead / proj-astmora) never fail on manual focus.
    let mut specialist = crate::domain::AgentConfig::default_hub();
    specialist.id = "spec-gate-check".into();
    specialist.name = "Spec".into();
    specialist.is_hub = false;
    specialist.category = "engineering".into();
    rt.agents().create(specialist).unwrap();
    rt.sessions()
        .load_or_create_hub_mind("spec-gate-check", BRAIN_OPS_SESSION_ID)
        .await
        .unwrap();
    rt.run_turn(
        TurnRequest {
            agent_id: "spec-gate-check".into(),
            session_id: BRAIN_OPS_SESSION_ID.into(),
            message: "call_bash".into(),
            images: vec![],
            model_override: None,
        },
        None,
    )
    .await
    .unwrap();

    // Both ConsumerApp and Standalone never trigger the retired [Attention Gate].
    rt.set_runtime_mode(RuntimeMode::Standalone);
    rt.run_turn(
        TurnRequest {
            agent_id: HUB_AGENT_ID.into(),
            session_id: MAIN_SESSION_ID.into(),
            message: "call_delegate".into(),
            images: vec![],
            model_override: None,
        },
        None,
    )
    .await
    .unwrap();

    let hits = gate_hits.lock().unwrap().clone();
    assert_eq!(
        hits,
        vec![
            (BRAIN_OPS_SESSION_ID.into(), false),
            ("fork-gate-act".into(), false),
            (BRAIN_OPS_SESSION_ID.into(), false),
            (MAIN_SESSION_ID.into(), false),
        ]
    );
}

#[test]
fn hub_queue_background_sessions_currently_hit_attention_gate_and_exemption_check_is_documented(
) {
    // fb_169095182878: hub_queue creates `job-{id}-a{attempt}` Background sessions
    // (autonomy/pump.rs) whose write-class bash calls are blocked by the kernel
    // [Attention Gate] once the window loses focus, while their tool surface has no
    // `window_attention` to declare focus with. `is_hub_mind_session_id` only matches
    // BRAIN_OPS_SESSION_ID, so job-* sessions are NOT exempt today (engine/mod.rs
    // `is_attention_gate_exempt`). The behavioral fix lives in engine files that are
    // owner-WIP right now; this test pins the CURRENT contract pieces that the fix
    // must respect so a future change cannot silently widen the exemption set.
    use crate::domain::{is_hub_mind_session_id, SessionKind, BRAIN_OPS_SESSION_ID};

    // job-* ids must never ride the hub-mind exemption (that is exactly the bug's
    // escape hatch): only brain-ops itself matches.
    assert!(is_hub_mind_session_id(BRAIN_OPS_SESSION_ID));
    for job_id in ["job-job_247bec27f87d-a1", "job-x-a3"] {
        assert!(
            !is_hub_mind_session_id(job_id),
            "`{job_id}` must not be treated as a hub-mind session"
        );
    }

    // Background kind stays a distinct, non-exempt kind: pin the enum discriminant the
    // future exemption arm must match (and only that kind).
    assert_ne!(SessionKind::Background, SessionKind::Fork);
    assert_ne!(SessionKind::Background, SessionKind::Main);
    assert_ne!(SessionKind::Background, SessionKind::Compact);
}

#[tokio::test]
async fn context_fork_inherits_bounded_parent_history_and_shared_memory_facts() {
    struct StaticDummyLlm;

    #[async_trait]
    impl LlmClient for StaticDummyLlm {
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
        build_custom_runtime_for_test(&tmp, Arc::new(StaticDummyLlm), CompactPolicy::default());

    let global_scope =
        crate::runtime::Runtime::shared_memory_scope(HUB_AGENT_ID, MAIN_SESSION_ID, None);
    let task_scope = crate::runtime::Runtime::shared_memory_scope(
        HUB_AGENT_ID,
        MAIN_SESSION_ID,
        Some("dag-42"),
    );
    runtime
        .shared_memory()
        .upsert_fact(&global_scope, "global_rule", "no-git-merge", MAIN_SESSION_ID, false)
        .unwrap();
    runtime
        .shared_memory()
        .upsert_fact(
            &task_scope,
            "target_file",
            "server/src/api.rs:42",
            MAIN_SESSION_ID,
            true,
        )
        .unwrap();

    let mut parent = HotSession::new_main(HUB_AGENT_ID);
    parent.summary = Some("Prior summary about panel redesign".into());
    parent.entries = vec![
        SessionEntry {
            seq: 1,
            role: MessageRole::User,
            content: "first question".into(),
            thinking: None,
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: vec![],
            responses_output: vec![],
            created_at: Utc::now(),
        },
        SessionEntry {
            seq: 2,
            role: MessageRole::Assistant,
            content: "first answer".into(),
            thinking: None,
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: vec![],
            responses_output: vec![],
            created_at: Utc::now(),
        },
        SessionEntry {
            seq: 3,
            role: MessageRole::User,
            content: "open research fork".into(),
            thinking: None,
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: vec![],
            responses_output: vec![],
            created_at: Utc::now(),
        },
        SessionEntry {
            seq: 4,
            role: MessageRole::Assistant,
            content: String::new(),
            thinking: None,
            images: vec![],
            tool_calls: vec![ToolCall {
                id: "tc_inflight_open".into(),
                name: "session_open".into(),
                arguments: json!({"role": "research", "goal": "inspect"}),
            }],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: vec![],
            responses_output: vec![],
            created_at: Utc::now(),
        },
    ];

    let (inherited_summary, inherited_entries) =
        runtime.build_inherited_context_snapshot(&parent, Some("dag-42"));
    let summary_text = inherited_summary.expect("inherited summary must include parent + facts");
    assert!(summary_text.contains("Prior summary about panel redesign"));
    assert!(summary_text.contains("<shared_memory>"));
    assert!(summary_text.contains("target_file"));
    assert!(summary_text.contains("global_rule"));
    assert_eq!(inherited_entries.len(), 3);
    assert_eq!(inherited_entries[0].content, "first question");
    assert_eq!(inherited_entries[1].content, "first answer");
    assert_eq!(inherited_entries[2].content, "open research fork");
    assert!(
        !inherited_entries
            .iter()
            .any(|e| e.tool_calls.iter().any(|tc| tc.id == "tc_inflight_open")),
        "dangling in-flight tool_call must be stripped before copying into Fork"
    );
}

#[tokio::test]
async fn branch_merge_silent_vs_report_and_conditional_memory_consolidation() {
    use crate::domain::{BranchMergeMode, BranchMergeStatus};
    use crate::memory::{MemoryKind, MemoryScope, MemoryTier, MemoryWriteOptions};
    use crate::runtime::RuntimeMode;

    struct ForkMergeLlm {
        main_turns: Arc<Mutex<usize>>,
    }

    #[async_trait]
    impl LlmClient for ForkMergeLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            let sid = req.window_id.clone().unwrap_or_default();
            if sid == MAIN_SESSION_ID {
                *self.main_turns.lock().unwrap() += 1;
            }
            let last = req.messages.last().unwrap();
            if sid.starts_with("fork-") {
                if last.content.contains("silent_ok") {
                    return Ok(CompletionResponse {
                        id: "fork-merge-silent".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "tc_bm_silent".into(),
                            name: "branch_merge".into(),
                            arguments: json!({
                                "summary": "found bug in api.rs",
                                "status": "done",
                                "merge_mode": "silent",
                                "artifacts": ["src/api.rs"],
                                "facts": [
                                    { "key": "api_rule", "value": "use v2 endpoint", "durable": true },
                                    { "key": "temp_anchor", "value": "line 42", "durable": false }
                                ]
                            }),
                        }],
                        ..Default::default()
                    });
                }
                if last.content.contains("fail_branch") {
                    return Ok(CompletionResponse {
                        id: "fork-merge-fail".into(),
                        model: req.model,
                        provider_id: "mock".into(),
                        tool_calls: vec![ToolCall {
                            id: "tc_bm_fail".into(),
                            name: "branch_merge".into(),
                            arguments: json!({
                                "summary": "build failed in cargo test",
                                "status": "failed",
                                "merge_mode": "silent"
                            }),
                        }],
                        ..Default::default()
                    });
                }
                return Ok(CompletionResponse {
                    id: "fork-merge-generic".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "tc_bm_gen".into(),
                        name: "branch_merge".into(),
                        arguments: json!({
                            "summary": "step finished",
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
                    content: "dispatched fork".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("[Background Fork Completed]") {
                return Ok(CompletionResponse {
                    id: "main-cb".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    content: "handled failed report".into(),
                    ..Default::default()
                });
            }
            if last.content.contains("run:") {
                let goal = last.content.trim().to_owned();
                return Ok(CompletionResponse {
                    id: "main-open-fork".into(),
                    model: req.model,
                    provider_id: "mock".into(),
                    tool_calls: vec![ToolCall {
                        id: "tc_open".into(),
                        name: "session_open".into(),
                        arguments: json!({
                            "role": "research",
                            "background": true,
                            "goal": goal
                        }),
                    }],
                    ..Default::default()
                });
            }
            Ok(CompletionResponse {
                id: "ok".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    let tmp = tempdir().unwrap();
    let main_turns = Arc::new(Mutex::new(0usize));
    let (runtime, _ws) = build_custom_runtime_for_test(
        &tmp,
        Arc::new(ForkMergeLlm {
            main_turns: main_turns.clone(),
        }),
        CompactPolicy::default(),
    );
    runtime.set_runtime_mode(RuntimeMode::ConsumerApp);

    // Seed old durable memory to verify supersede on overlap (Condition B).
    let mem_scope = MemoryScope::Agent(HUB_AGENT_ID.to_owned());
    runtime
        .memory()
        .write_memory_with_options(
            &mem_scope,
            MemoryKind::Fact,
            "[api_rule] use v1 endpoint",
            MemoryTier::Hot,
            MemoryWriteOptions::default(),
        )
        .unwrap();

    // 1. Silent merge #1: folds quietly with NO extra parent LLM callback turn; syncs durable fact.
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "run:silent_ok".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(runtime.wait_until_idle(Some(Duration::from_secs(5))).await);
    // In `run_turn`: 1 request before tool call + 1 request after `session_open` returns = 2 requests; NO 3rd callback turn!
    assert_eq!(*main_turns.lock().unwrap(), 2);

    let main_sess = runtime
        .sessions()
        .get(HUB_AGENT_ID, MAIN_SESSION_ID)
        .await
        .unwrap();
    assert!(
        main_sess
            .entries
            .iter()
            .any(|e| e.content.contains("[Background Fork Completed]")),
        "silent merge must fold takeaway directly into parent session history"
    );

    let scope_key = mem_scope.as_key();
    let recalled = runtime
        .memory()
        .recall("api_rule", Some(&[scope_key]), 5)
        .unwrap();
    assert!(
        recalled.iter().any(|r| r.content.contains("use v2 endpoint")),
        "durable fact must write/supersede into MemoryStore: {recalled:?}"
    );
    assert!(
        !recalled.iter().any(|r| r.content.contains("use v1 endpoint")),
        "superseded v1 record must no longer be active: {recalled:?}"
    );

    assert_eq!(
        runtime
            .shared_memory()
            .count_unconsolidated_merges(HUB_AGENT_ID, MAIN_SESSION_ID),
        1
    );
    let base_scope =
        crate::runtime::Runtime::shared_memory_scope(HUB_AGENT_ID, MAIN_SESSION_ID, None);
    assert!(runtime
        .shared_memory()
        .get_fact(&base_scope, "temp_anchor")
        .unwrap()
        .is_some());

    // 2. Next 3 merges (#2..#4) stay below unconsolidated threshold (5) -> ephemeral fact stays, no consolidation.
    for i in 2..=4 {
        runtime
            .run_turn(
                TurnRequest {
                    agent_id: HUB_AGENT_ID.into(),
                    session_id: MAIN_SESSION_ID.into(),
                    message: format!("run:step_{i}"),
                    images: vec![],
                    model_override: None,
                },
                None,
            )
            .await
            .unwrap();
        assert!(runtime.wait_until_idle(Some(Duration::from_secs(5))).await);
    }
    assert_eq!(
        runtime
            .shared_memory()
            .count_unconsolidated_merges(HUB_AGENT_ID, MAIN_SESSION_ID),
        4
    );
    assert!(runtime
        .shared_memory()
        .get_fact(&base_scope, "temp_anchor")
        .unwrap()
        .is_some());

    // 3. Failed branch (#5) forces `report` mode AND crosses threshold (5) -> triggers consolidation,
    //    marks merges consolidated, prunes ephemeral `temp_anchor`, retains durable `api_rule`, and wakes `main`!
    let turns_before_fail = *main_turns.lock().unwrap();
    runtime
        .run_turn(
            TurnRequest {
                agent_id: HUB_AGENT_ID.into(),
                session_id: MAIN_SESSION_ID.into(),
                message: "run:fail_branch".into(),
                images: vec![],
                model_override: None,
            },
            None,
        )
        .await
        .unwrap();
    assert!(runtime.wait_until_idle(Some(Duration::from_secs(5))).await);
    assert_eq!(
        *main_turns.lock().unwrap(),
        turns_before_fail + 3,
        "failed branch must override silent and trigger parent report turn"
    );
    assert_eq!(
        runtime
            .shared_memory()
            .count_unconsolidated_merges(HUB_AGENT_ID, MAIN_SESSION_ID),
        0
    );
    let merges = runtime
        .shared_memory()
        .list_merges(HUB_AGENT_ID, MAIN_SESSION_ID, 10)
        .unwrap();
    assert!(merges.iter().all(|m| m.consolidated));
    assert_eq!(merges[0].status, BranchMergeStatus::Failed);
    assert_eq!(merges[0].merge_mode, BranchMergeMode::Report);
    assert!(
        merges[0]
            .consolidation_reason
            .starts_with("unconsolidated_merges(5)"),
        "expected unconsolidated_merges(5), got {:?}",
        merges[0].consolidation_reason
    );
    assert!(
        runtime
            .shared_memory()
            .get_fact(&base_scope, "temp_anchor")
            .unwrap()
            .is_none(),
        "ephemeral facts must be pruned on consolidation"
    );
    assert!(
        runtime
            .shared_memory()
            .get_fact(&base_scope, "api_rule")
            .unwrap()
            .is_some(),
        "durable facts must survive consolidation"
    );
}

#[tokio::test]
async fn inherited_context_snapshot_strips_inflight_parent_triggers_and_acted_turns() {
    struct StaticDummyLlm;
    #[async_trait]
    impl LlmClient for StaticDummyLlm {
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
        build_custom_runtime_for_test(&tmp, Arc::new(StaticDummyLlm), CompactPolicy::default());
    let mut parent = HotSession::new_main(HUB_AGENT_ID);
    parent.entries = vec![
        SessionEntry {
            seq: 1,
            role: MessageRole::User,
            content: "normal question".into(),
            thinking: None,
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: vec![],
            responses_output: vec![],
            created_at: Utc::now(),
        },
        SessionEntry {
            seq: 2,
            role: MessageRole::Assistant,
            content: "normal answer".into(),
            thinking: None,
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: vec![],
            responses_output: vec![],
            created_at: Utc::now(),
        },
        SessionEntry {
            seq: 3,
            role: MessageRole::User,
            content: "[Scheduled Wake · id=sched_1] 补提 2 条反馈单".into(),
            thinking: None,
            images: vec![],
            tool_calls: vec![],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: vec![],
            responses_output: vec![],
            created_at: Utc::now(),
        },
        SessionEntry {
            seq: 4,
            role: MessageRole::Assistant,
            content: String::new(),
            thinking: None,
            images: vec![],
            tool_calls: vec![ToolCall {
                id: "tc_fb".into(),
                name: "report_feedback".into(),
                arguments: json!({"action": "report", "title": "dup"}),
            }],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: vec![],
            responses_output: vec![],
            created_at: Utc::now(),
        },
    ];

    let (_, inherited_entries) = runtime.build_inherited_context_snapshot(&parent, None);
    assert_eq!(inherited_entries.len(), 2);
    assert_eq!(inherited_entries[0].content, "normal question");
    assert_eq!(inherited_entries[1].content, "normal answer");

    // Even without side-effect tool calls, a dangling `[Background Fork Completed]` trigger at
    // tail must never leak into a newly opened child fork.
    parent.entries.truncate(2);
    parent.entries.push(SessionEntry {
        seq: 5,
        role: MessageRole::User,
        content: "[Background Fork Completed] fork-prev done".into(),
        thinking: None,
        images: vec![],
        tool_calls: vec![],
        tool_call_id: None,
        tool_name: None,
        tool_path: None,
        tool_paths: vec![],
        responses_output: vec![],
        created_at: Utc::now(),
    });
    let (_, inherited_entries2) = runtime.build_inherited_context_snapshot(&parent, None);
    assert_eq!(inherited_entries2.len(), 2);
    assert_eq!(inherited_entries2[1].content, "normal answer");
}

