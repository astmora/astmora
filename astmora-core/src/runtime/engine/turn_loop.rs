use super::*;

/// RAII guard tracking System One `high_risk` flag for the duration of a single turn.
struct HighRiskTurnGuard<'a> {
    runtime: &'a Runtime,
    key: SessionKey,
}

impl Drop for HighRiskTurnGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.runtime.high_risk_turns.lock() {
            guard.remove(&self.key);
        }
    }
}

impl Runtime {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::runtime) fn run_session_loop<'a>(
        &'a self,
        agent: &'a AgentConfig,
        mut session: HotSession,
        user_message: &'a str,
        user_images: Vec<ImageAttachment>,
        model_override: Option<&'a str>,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &'a mut watch::Receiver<bool>,
        fork_depth: usize,
        collab_trace: CollabTrace,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<TurnOutcome, DomainError>> + Send + 'a>,
    > {
        Box::pin(async move {
            // If this session previously ran on an ACP engine, cleanly release the old ACP
            // subprocess and reset `acp_session_id`/`acp_usage` so:
            // 1) `session.engine` accurately reflects `Api` for telemetry & compaction;
            // 2) switching back to ACP later will cold-rehydrate with every intermediate API turn.
            if session.engine != crate::domain::SessionEngine::Api
                || session.acp_session_id.is_some()
                || session.acp_usage.is_some()
            {
                self.acp.close_window(&agent.id, &session.id).await;
                session = self
                    .sessions
                    .set_acp_state(
                        &agent.id,
                        &session.id,
                        Some(crate::domain::SessionEngine::Api),
                        None,
                        Some(None),
                    )
                    .await?;
            }

            let now = Utc::now();
            let user_seq = self.archive.append(&NewHistoryEntry {
                agent_id: &agent.id,
                session_id: &session.id,
                session_kind: session.kind,
                role: MessageRole::User,
                content: user_message,
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: now,
            })?;

            let user_entry = SessionEntry {
                seq: user_seq,
                role: MessageRole::User,
                content: user_message.to_owned(),
                thinking: None,
                images: user_images,
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                tool_paths: Vec::new(),
                responses_output: Vec::new(),
                created_at: now,
            };
            session = self
                .sessions
                .append_entries(&agent.id, &session.id, vec![user_entry])
                .await?;

            self.publish_event(
                &agent.id,
                &events,
                RuntimeEvent::TurnStart {
                    agent_id: agent.id.clone(),
                    session_id: session.id.clone(),
                    user_seq,
                },
            );

            let is_lean_task = (crate::runtime::context::is_lean_surface_window(
                agent,
                &session,
                self.tool_surface(),
            ) || session.id.starts_with("chat-"))
                && session.kind == SessionKind::Main;

            let explicit_model_override = model_override
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    session
                        .model
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                });
            let has_explicit_model_override = explicit_model_override
                .is_some_and(|m| !crate::llm::is_auto_model_id(m));
            let mut effective_model =
                self.candidate_api_model_for_session(agent, &session, model_override);
            if effective_model.is_empty() && session.id != MAIN_SESSION_ID {
                if let Ok(main_sess) = self.sessions.get(&agent.id, MAIN_SESSION_ID).await {
                    if let Some(m) = main_sess
                        .model
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        effective_model = m.to_owned();
                    }
                }
            }
            let is_auto_model_turn = crate::llm::is_auto_model_id(&effective_model)
                || (effective_model.trim().is_empty()
                    && self
                        .llm_client
                        .configured_default_model()
                        .as_deref()
                        .is_some_and(crate::llm::is_auto_model_id));

            let base_cwd = self.resolve_session_cwd(agent, &session);
            let has_remote_device = crate::domain::agent::normalize_device_id(
                agent
                    .device_id
                    .as_deref()
                    .or(session.target_device.as_deref()),
            )
            .is_some();
            if !has_remote_device && self.worktrees.worktree_root_for_session(&session.id).is_none() {
                let (lsp_ws, lsp_env) = self.resolve_lsp_workspace_and_env(&session.id);
                self.lsp.prewarm_workspace(lsp_ws, lsp_env);
            }
            let available_acp = self.available_acp_agent_ids_for_session(agent, &session);
            let mut model_context_tokens = self
                .resolve_effective_context_tokens(agent, Some(&effective_model))
                .await;
            // Session-pin Hot Memory into `messages[0]` so `memory_write` never breaks KV prefix cache;
            // surface any cross-turn hot-memory diffs, `<board-state>`, archived `<memory-recall>`,
            // and `<kb-hints>` on `user_seq` AND persist them in `session_board_digests` so prior turns
            // replay 100% byte-identically across turns.
            let scope_ctx = Self::build_memory_scope_context(agent, &session.id);
            let kb_provider_id = self
                .extensions
                .knowledge_provider()
                .map(|kb| kb.id().to_owned());
            let has_kb_provider = kb_provider_id.is_some();
            let (turn_hot_memory, hot_memory_delta) = {
                let live_hot = self.load_turn_core_memory(agent, &scope_ctx).await?;
                self.resolve_session_hot_memory(
                    &agent.id,
                    &session.id,
                    session.watermark_seq,
                    kb_provider_id,
                    live_hot,
                )
            };
            // Only inject `<board-state>` & pre-turn recall into orchestrating Main / Background
            // windows; lean task windows (`chat-*`) skip them unless orchestration/memory/KB is active.
            let has_orchestration_activated = session
                .activated_tool_groups
                .iter()
                .any(|g| g.eq_ignore_ascii_case("orchestration"));
            let has_memory_activated = session
                .activated_tool_groups
                .iter()
                .any(|g| g.eq_ignore_ascii_case("memory"));
            let mut turn_board_notes =
                if matches!(session.kind, SessionKind::Main | SessionKind::Background)
                    && (!is_lean_task || has_orchestration_activated)
                {
                    self.record_turn_board_note(agent, &session.id, session.watermark_seq, user_seq)
                } else {
                    self.snapshot_session_board_notes(&agent.id, &session.id, session.watermark_seq)
                };
            if let Some(delta) = hot_memory_delta {
                turn_board_notes = self.append_session_turn_note(
                    &agent.id,
                    &session.id,
                    session.watermark_seq,
                    user_seq,
                    &delta,
                );
            }
            let is_voice_turn = user_message.trim_start().starts_with("[语音]");
            let mut chat_fast_path = false;
            let mut decision_reasoning_override: Option<String> = None;
            let mut _high_risk_guard: Option<HighRiskTurnGuard<'_>> = None;

            // System One pre-flight intent router (Main interactive sessions only).
            let decision_router = self.decision_router();
            let router_cfg = decision_router.config().clone();
            let systemone_decision = if session.kind == SessionKind::Main
                && !crate::domain::is_internal_background_session_id(&session.id)
                && !user_message.trim().is_empty()
            {
                let has_active_dag = self
                    .board
                    .list_dags(Some(&agent.id), Some(crate::domain::DagStatus::Active), 4)
                    .map(|v| !v.is_empty())
                    .unwrap_or(false);
                let plan_state = self
                    .board
                    .get_plan_state(&agent.id, &session.id)
                    .unwrap_or_else(|_| {
                        crate::domain::SessionPlanState::inactive(&agent.id, &session.id)
                    });
                let recent_turns: Vec<crate::runtime::decision_router::RecentTurnDigest> = session
                    .entries
                    .iter()
                    .rev()
                    .filter(|e| {
                        e.seq < user_seq
                            && matches!(e.role, MessageRole::User | MessageRole::Assistant)
                            && !e.content.trim().is_empty()
                    })
                    .take(3)
                    .map(|e| crate::runtime::decision_router::RecentTurnDigest {
                        role: match e.role {
                            MessageRole::User => "user".to_owned(),
                            MessageRole::Assistant => "assistant".to_owned(),
                            _ => "other".to_owned(),
                        },
                        summary: e.content.chars().take(240).collect(),
                    })
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                let has_images = session
                    .entries
                    .last()
                    .map(|e| !e.images.is_empty())
                    .unwrap_or(false);
                let input = crate::runtime::decision_router::DecisionRouteInput {
                    user_message: user_message.to_owned(),
                    recent_turns,
                    has_active_dag,
                    plan_phase: plan_state.phase,
                    is_voice: is_voice_turn,
                    has_workspace: self.workspace_root.is_dir(),
                    has_images,
                };
                decision_router.classify(&input).await
            } else {
                None
            };

            let mut skip_recall_for_fast_path = false;
            if let Some(decision) = systemone_decision.as_ref() {
                let _ = self.archive.record_event(
                    &agent.id,
                    &session.id,
                    "intent_routed",
                    &json!({
                        "route": decision.route.as_str(),
                        "source": decision.source,
                        "confidence": decision.confidence,
                        "model_tier": decision.model_tier.as_str(),
                        "model_tier_confidence": decision.model_tier_confidence,
                        "needs_clarification": decision.needs_clarification,
                        "high_risk": decision.high_risk,
                        "high_risk_flagged": decision.high_risk_flagged,
                        "recommended_tool_groups": decision.recommended_tool_groups,
                        "latency_ms": decision.latency_ms,
                    }),
                );
                if is_auto_model_turn {
                    effective_model = format!(
                        "auto:{}:{}",
                        decision.source,
                        decision.model_tier.as_str()
                    );
                    model_context_tokens = self
                        .resolve_effective_context_tokens(agent, Some(&effective_model))
                        .await;
                }
                if decision.high_risk_flagged {
                    let key = (agent.id.clone(), session.id.clone());
                    if let Ok(mut guard) = self.high_risk_turns.lock() {
                        guard.insert(key.clone());
                    }
                    _high_risk_guard = Some(HighRiskTurnGuard {
                        runtime: self,
                        key,
                    });
                }
                match decision.route {
                    crate::runtime::decision_router::IntentRoute::Chat => {
                        chat_fast_path = true;
                        skip_recall_for_fast_path = true;
                        if !has_explicit_model_override && !is_auto_model_turn {
                            if let Some(fast_model) = router_cfg
                                .chat_fast_model
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                effective_model = fast_model.to_owned();
                                model_context_tokens = self
                                    .resolve_effective_context_tokens(agent, Some(&effective_model))
                                    .await;
                            }
                        }
                        if !is_voice_turn {
                            decision_reasoning_override = router_cfg.chat_reasoning_effort.clone();
                        }
                    }
                    crate::runtime::decision_router::IntentRoute::PlanMode => {
                        // Do not persist `Drafting` lock on hub split-plane main sessions where
                        // `plan_mode` is not mounted (prevents permanent read-only deadlock).
                        let hub_split_main = agent.is_hub
                            && session.kind == SessionKind::Main
                            && self.runtime_policy().split_front_back_planes;
                        if !hub_split_main {
                            let new_plan_state = crate::domain::SessionPlanState {
                                agent_id: agent.id.clone(),
                                session_id: session.id.clone(),
                                phase: crate::domain::SessionPlanPhase::Drafting,
                                active_dag_id: None,
                                auto_execute: router_cfg.plan_auto_execute,
                                max_parallel_windows: router_cfg.plan_max_parallel_windows,
                                updated_at: Utc::now(),
                            };
                            let _ = self.board.set_plan_state(&new_plan_state);
                        }
                    }
                    crate::runtime::decision_router::IntentRoute::QuickAction => {}
                }
                if !decision.recommended_tool_groups.is_empty() && !chat_fast_path {
                    let network_disabled = self.security_policy().disable_network;
                    let to_activate: Vec<String> = decision
                        .recommended_tool_groups
                        .iter()
                        .filter(|g| !(network_disabled && matches!(g.as_str(), "web" | "browser")))
                        .cloned()
                        .collect();
                    if !to_activate.is_empty() {
                        if let Ok(updated) = self
                            .sessions
                            .activate_tool_groups(&agent.id, &session.id, &to_activate)
                            .await
                        {
                            session = updated;
                        }
                    }
                }
                let mut hint_xml = decision.hint_xml(
                    router_cfg.plan_auto_execute,
                    router_cfg.plan_max_parallel_windows,
                );
                if decision.route == crate::runtime::decision_router::IntentRoute::PlanMode {
                    let ws_snap =
                        crate::runtime::wave_scheduler::build_workspace_snapshot_xml(&base_cwd);
                    hint_xml.push('\n');
                    hint_xml.push_str(&ws_snap);
                }
                turn_board_notes = self.append_session_turn_note(
                    &agent.id,
                    &session.id,
                    session.watermark_seq,
                    user_seq,
                    &hint_xml,
                );
            }

            let guide_active =
                crate::runtime::guide::load_agent_guide(&self.workspace_root, &agent.id, true)
                    .is_some();
            let route_decision = if guide_active {
                crate::runtime::guide::classify_context_route(&session, user_message)
            } else {
                None
            };
            if route_decision
                .as_ref()
                .map(|d| d.skip_pre_turn_recall)
                .unwrap_or(false)
            {
                skip_recall_for_fast_path = true;
            }
            if let Some(decision) = route_decision.as_ref() {
                turn_board_notes = self.append_session_turn_note(
                    &agent.id,
                    &session.id,
                    session.watermark_seq,
                    user_seq,
                    &decision.hint_xml,
                );
            }

            if let Some(correction_hint) = self.apply_user_correction_feedback(
                &agent.id,
                &session.id,
                user_message,
            ) {
                turn_board_notes = self.append_session_turn_note(
                    &agent.id,
                    &session.id,
                    session.watermark_seq,
                    user_seq,
                    &correction_hint,
                );
            }

            // Zero-latency deterministic classification BEFORE pre-turn recall so trivial
            // clock/date/greeting turns skip the 1-2s remote embed+rerank recall and Turn-0 tool
            // schema overhead even when System One LLM routing is disabled.
            let trimmed_msg = user_message.trim();
            let lower_msg = trimmed_msg.to_ascii_lowercase();
            let looks_deep_coding = trimmed_msg.chars().count() > 140
                || lower_msg.contains("src/")
                || lower_msg.contains("/home/")
                || lower_msg.contains(".rs")
                || lower_msg.contains(".ts")
                || lower_msg.contains(".py")
                || lower_msg.contains(".go")
                || lower_msg.contains(".kt")
                || lower_msg.contains(".java")
                || lower_msg.contains("bug")
                || lower_msg.contains("error")
                || lower_msg.contains("fix")
                || lower_msg.contains("refactor")
                || lower_msg.contains("audit")
                || lower_msg.contains("源码")
                || lower_msg.contains("排查")
                || lower_msg.contains("根因")
                || lower_msg.contains("架构")
                || lower_msg.contains("修复")
                || lower_msg.contains("代码")
                || lower_msg.contains("并发")
                || lower_msg.contains("重构");
            let needs_tool_cue = looks_deep_coding
                || lower_msg.contains("查")
                || lower_msg.contains("看")
                || lower_msg.contains("状态")
                || lower_msg.contains("运行")
                || lower_msg.contains("体检")
                || lower_msg.contains("天气")
                || lower_msg.contains("设备")
                || lower_msg.contains("手机")
                || lower_msg.contains("桌面")
                || lower_msg.contains("任务")
                || lower_msg.contains("提醒")
                || lower_msg.contains("定时")
                || lower_msg.contains("记忆")
                || lower_msg.contains("文件")
                || lower_msg.contains("项目")
                || lower_msg.contains("搜")
                || lower_msg.contains("打开")
                || lower_msg.contains("关闭")
                || lower_msg.contains("执行")
                || lower_msg.contains("派")
                || lower_msg.contains("重启")
                || lower_msg.contains("服务")
                || lower_msg.contains("端口")
                || lower_msg.contains("显卡")
                || lower_msg.contains("mesh")
                || lower_msg.contains("git")
                || lower_msg.contains("bash");
            let looks_trivial_qa = session.kind == SessionKind::Main
                && !crate::domain::is_internal_background_session_id(&session.id)
                && !needs_tool_cue
                && !is_voice_turn
                && trimmed_msg.chars().count() <= 60
                && (chat_fast_path
                    || lower_msg.contains("几点")
                    || lower_msg.contains("今天几号")
                    || lower_msg.contains("星期几")
                    || lower_msg.contains("周几")
                    || lower_msg.contains("日期")
                    || lower_msg.contains("早安")
                    || lower_msg.contains("晚安")
                    || lower_msg.contains("what time")
                    || lower_msg.contains("what date")
                    || lower_msg.contains("good morning")
                    || lower_msg.contains("good night"));
            if looks_trivial_qa {
                skip_recall_for_fast_path = true;
                chat_fast_path = true;
            }

            let mut mind_recall_ms: u64 = 0;
            let mut mind_hits: usize = 0;
            let mut pre_turn_recalled_mems: Vec<(String, String)> = Vec::new();
            // Hub forks already inherit recent parent context and `<shared_memory>`, so skip
            // redundant pre-turn semantic/KB recall on Hub forks to save 200-500ms latency.
            if !skip_recall_for_fast_path
                && (matches!(session.kind, SessionKind::Main | SessionKind::Background)
                    || (session.kind == SessionKind::Fork && has_kb_provider && !agent.is_hub))
                && (!is_lean_task
                    || has_memory_activated
                    || !turn_hot_memory.trim().is_empty()
                    || has_kb_provider)
                && !user_message.trim().is_empty()
            {
                let recent_turn_texts: Vec<String> = session
                    .entries
                    .iter()
                    .rev()
                    .filter(|e| {
                        e.seq < user_seq
                            && matches!(e.role, MessageRole::User | MessageRole::Assistant)
                            && !e.content.trim().is_empty()
                    })
                    .take(4)
                    .map(|e| e.content.chars().take(600).collect())
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                let (recall_opt, elapsed_ms, hits, recalled_pairs) = self
                    .load_pre_turn_recall_with_history(
                        agent,
                        &scope_ctx,
                        user_message,
                        &recent_turn_texts,
                    )
                    .await;
                mind_recall_ms = elapsed_ms;
                mind_hits = hits;
                pre_turn_recalled_mems = recalled_pairs;
                if let Some(recall_tail) = recall_opt {
                    turn_board_notes = self.append_session_turn_note(
                        &agent.id,
                        &session.id,
                        session.watermark_seq,
                        user_seq,
                        &recall_tail,
                    );
                }
            }

            // Inject exact local wall-clock time on interactive Main turns when the message
            // references time/date/schedule cues (pinned by `user_seq`, NEVER in `messages[0]`,
            // so KV prefix stays 100% invariant and unrelated turns remain byte-identical).
            if session.kind == SessionKind::Main
                && !crate::domain::is_internal_background_session_id(&session.id)
                && !user_message.trim().is_empty()
            {
                let lower_t = user_message.to_ascii_lowercase();
                let needs_clock = lower_t.contains("几点")
                    || lower_t.contains("时间")
                    || lower_t.contains("日期")
                    || lower_t.contains("今天")
                    || lower_t.contains("明天")
                    || lower_t.contains("昨天")
                    || lower_t.contains("星期")
                    || lower_t.contains("周几")
                    || lower_t.contains("现在")
                    || lower_t.contains("今晚")
                    || lower_t.contains("昨晚")
                    || lower_t.contains("what time")
                    || lower_t.contains("today")
                    || lower_t.contains("current time")
                    || std::env::var("ASTMORA_INJECT_TURN_TIME").ok().as_deref() == Some("1");
                if needs_clock {
                    let local_now = chrono::Local::now();
                    let time_note = format!(
                        "[Current local time: {}]",
                        local_now.format("%Y-%m-%d %H:%M:%S %:z (%a)")
                    );
                    turn_board_notes = self.append_session_turn_note(
                        &agent.id,
                        &session.id,
                        session.watermark_seq,
                        user_seq,
                        &time_note,
                    );
                }
            }

            if is_voice_turn {
                turn_board_notes = self.append_session_turn_note(
                    &agent.id,
                    &session.id,
                    session.watermark_seq,
                    user_seq,
                    "[实时语音通话] 当前回复将实时转语音播报：请保持自然口语风格、优先 1~3 句先给核心结论（复杂问题简明说清要点，严禁 Markdown 标题/粗体/表格/代码块/长列表）；需要查证、控设备、查记忆或派任务时照常调用工具。",
                );
            }
            if !matches!(session.kind, SessionKind::Compact | SessionKind::Review) {
                for plugin_note in self
                    .evaluate_plugin_before_turn_hooks(agent, &session, user_message, &base_cwd)
                    .await
                {
                    turn_board_notes = self.append_session_turn_note(
                        &agent.id,
                        &session.id,
                        session.watermark_seq,
                        user_seq,
                        &plugin_note,
                    );
                }
            }
            let effective_reasoning_effort: Option<String> = if is_voice_turn {
                let voice_effort = std::env::var("ASTMORA_VOICE_REASONING_EFFORT")
                    .ok()
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "low".to_owned());
                if matches!(voice_effort.as_str(), "inherit" | "default" | "auto") {
                    agent.reasoning_effort.clone()
                } else {
                    match agent.reasoning_effort.as_deref().map(str::trim) {
                        Some("none") | Some("minimal") => agent.reasoning_effort.clone(),
                        _ => Some(voice_effort),
                    }
                }
            } else if let Some(override_effort) = decision_reasoning_override {
                Some(override_effort)
            } else {
                // Smart adaptive reasoning effort:
                // - Trivial Q&A -> `low`
                // - Routine non-coding Hub main status/dispatch turns -> `medium` (when base is `high`/`max`)
                // - Hub forks with `max` -> `high` (deep coding) or `medium` (routine)
                // - Deep coding, root-cause, and architecture turns keep full configured effort.
                let base_effort = agent.reasoning_effort.as_deref().map(str::trim);
                if looks_trivial_qa
                    && matches!(base_effort, Some("max" | "high" | "medium"))
                {
                    Some("low".to_owned())
                } else if agent.is_hub
                    && session.kind == SessionKind::Main
                    && !looks_deep_coding
                    && matches!(base_effort, Some("max" | "high"))
                {
                    Some("medium".to_owned())
                } else if agent.is_hub
                    && session.kind == SessionKind::Fork
                    && matches!(base_effort, Some("max"))
                {
                    Some(if looks_deep_coding {
                        "high".to_owned()
                    } else {
                        "medium".to_owned()
                    })
                } else {
                    agent.reasoning_effort.clone()
                }
            };

            let mut final_content = String::new();
            let mut last_assistant_seq = None;
            let mut empty_thinking_retries: u8 = 0;
            let mut premature_stop_nudges: u8 = 0;
            let mut verify_before_done_nudged = false;
            let mut plugin_finish_nudges: HashMap<String, u8> = HashMap::new();
            let mut unverified_code_edits: Vec<String> = Vec::new();
            let mut unresolved_diag_files: Vec<String> = Vec::new();
            let mut round_budget_warned = false;
            let mut wall_budget_warned = false;
            let wall_budget_secs: Option<u64> = resolve_wall_budget_secs(
                session.kind,
                &session.id,
                agent.is_hub,
                session.capability.as_deref(),
            );
            let mut overflow_retries: u8 = 0;
            let mut force_trim_ratio: Option<f32> = None;
            let mut loop_guard = DoomLoopDetector::from_env();
            let mut turn_total_tokens: u64 = 0;
            let mut turn_prompt_tokens: u64 = 0;
            let mut turn_completion_tokens: u64 = 0;
            let mut turn_cached_tokens: u64 = 0;
            let mut turn_tool_calls: usize = 0;
            let mut turn_tool_errors: usize = 0;
            let mut turn_edit_mismatches: usize = 0;
            let mut turn_doom_loop_hits: usize = 0;
            let mut doom_loop_broken = false;
            let mut turn_retries: usize = 0;
            let mut output_ceiling_retries: u8 = 0;
            let mut turn_friction = crate::runtime::steering::TurnFrictionTracker::new(
                crate::runtime::steering::classify_turn_intent(user_message),
            );
            // 0-token KV prefix probes: previous round's (system, tools) fingerprints, how many
            // rounds broke prefix stability, and how many rounds had a vendor-reported cached_tokens.
            let mut prev_prefix_hashes: Option<(String, String)> = None;
            let mut turn_prefix_breaks: usize = 0;
            let mut turn_cached_reported_rounds: usize = 0;
            let mut max_output_tokens = resolve_max_output_tokens_for_model(
                &effective_model,
                effective_reasoning_effort.as_deref(),
            );
            let mut max_tool_rounds = resolve_max_tool_rounds(session.kind, agent.is_hub);
            // Tighten round budgets on Plan Mode Wave forks to prevent straggler loops (e.g. 20-round
            // exploration drift) while leaving clean headroom for implementation, check, and 1 fix.
            if session.kind == SessionKind::Fork {
                if let Ok(Some(wave_node)) = self
                    .board
                    .find_running_dag_node_by_window(&agent.id, &session.id)
                {
                    let wave_cap = match wave_node.exec_mode {
                        crate::domain::DagNodeExecMode::WorktreeWrite => 16,
                        crate::domain::DagNodeExecMode::ReadOnly => 14,
                        crate::domain::DagNodeExecMode::QaVerify => 18,
                        crate::domain::DagNodeExecMode::MainWrite => 18,
                    };
                    max_tool_rounds = max_tool_rounds.min(wave_cap);
                }
            }
            let override_turn_tokens = self.max_turn_tokens_override.load(Ordering::Relaxed);
            let max_turn_tokens = if override_turn_tokens > 0 {
                Some(override_turn_tokens)
            } else {
                resolve_max_turn_tokens(session.kind)
            };
            let mut token_budget_exceeded = false;
            let mut finished_cleanly = false;
            let canonical_model = CanonicalModelTarget::from_api_model_id(&effective_model);
            let mut last_resolved_skills: Vec<crate::capability::SkillResolutionTrace> = Vec::new();
            let turn_started_at = std::time::Instant::now();
            let turn_started_ms = TraceCollector::now_ms();
            let trace_id = format!("tr_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
            let turn_span_id = TraceCollector::new_span_id();
            let trace_collector = TraceCollector::new(
                self.archive.clone(),
                self.events_tx.clone(),
                agent.id.clone(),
                session.id.clone(),
                trace_id,
            );
            let mut rounds_executed: usize = 0;

            for round in 0..max_tool_rounds {
                if *cancel_rx.borrow() {
                    let turn_elapsed_ms = turn_started_at.elapsed().as_millis() as u64;
                    let cache_ratio = if turn_prompt_tokens > 0 {
                        ((turn_cached_tokens as f64) / (turn_prompt_tokens as f64)).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    trace_collector.record_span(
                        events.as_ref(),
                        Some(&turn_span_id),
                        None,
                        round,
                        TraceSpanKind::Turn,
                        &effective_model,
                        TraceSpanStatus::Cancelled,
                        turn_started_ms,
                        turn_elapsed_ms,
                        "cancelled",
                        json!({ "model": effective_model }),
                        json!({ "outcome": "cancelled" }),
                        json!({
                            "prompt_tokens": turn_prompt_tokens,
                            "completion_tokens": turn_completion_tokens,
                            "cached_tokens": turn_cached_tokens,
                            "cache_hit_ratio": cache_ratio,
                            "tool_calls": turn_tool_calls,
                            "tool_errors": turn_tool_errors,
                            "edit_mismatches": turn_edit_mismatches,
                            "rounds": rounds_executed,
                            "cached_tokens_reported_rounds": turn_cached_reported_rounds,
                            "prefix_breaks": turn_prefix_breaks,
                        }),
                    );
                    let _ = self.archive.record_kernel_metric(&NewKernelMetric {
                        agent_id: &agent.id,
                        session_id: &session.id,
                        session_kind: session.kind,
                        engine: "api",
                        model: &effective_model,
                        prompt_tokens: turn_prompt_tokens,
                        completion_tokens: turn_completion_tokens,
                        cached_tokens: turn_cached_tokens,
                        total_ms: turn_elapsed_ms,
                        tool_calls: turn_tool_calls,
                        tool_errors: turn_tool_errors,
                        edit_mismatches: turn_edit_mismatches,
                        doom_loop_hits: turn_doom_loop_hits,
                        retries: turn_retries,
                        mind_recall_ms,
                        mind_hits,
                        outcome: "cancelled",
                        error_summary: "turn cancelled",
                    });
                    return Err(DomainError::Storage("turn cancelled".into()));
                }
                rounds_executed = round + 1;

                if round > 0 {
                    if let Some(cap) = max_turn_tokens {
                        if turn_total_tokens >= cap {
                            token_budget_exceeded = true;
                            tracing::warn!(
                                agent_id = %agent.id,
                                session_id = %session.id,
                                round,
                                turn_total_tokens,
                                max_turn_tokens = cap,
                                "session loop stopped by max_turn_tokens budget fuse"
                            );
                            if final_content.trim().is_empty() {
                                final_content = format!(
                                    "[System] Session reached max_turn_tokens budget ({turn_total_tokens} >= {cap} tokens) after {round} rounds; inspect workspace state before continuing."
                                );
                            }
                            break;
                        }
                    }
                }

                // Refresh hot session snapshot at round boundary so any concurrent completed
                // hub compaction hot-patch takes effect immediately.
                session = self.sessions.get(&agent.id, &session.id).await?;
                if round > 0
                    && self
                        .drain_and_persist_steering(agent, &mut session, &events)
                        .await?
                {
                    trace_collector.record_span(
                        events.as_ref(),
                        None,
                        Some(&turn_span_id),
                        round,
                        TraceSpanKind::Steer,
                        "steer_applied",
                        TraceSpanStatus::Ok,
                        TraceCollector::now_ms(),
                        0,
                        "",
                        json!({ "phase": "round_start" }),
                        json!({ "applied": true }),
                        json!({}),
                    );
                }
                let current_anchor =
                    self.load_prefix_anchor(&agent.id, &session.id, session.watermark_seq);
                let snap_key =
                    self.capability_snapshot_model_key(agent, &session, &canonical_model);
                let pinned_capability = self.load_capability_snapshot(
                    &agent.id,
                    &session.id,
                    session.watermark_seq,
                    &snap_key,
                );
                let ctx_started_ms = TraceCollector::now_ms();
                let ctx_started = std::time::Instant::now();
                let assembled = self.context.assemble(
                    agent,
                    &session,
                    AssembleOptions {
                        available_acp_agents: &available_acp,
                        allow_fork: fork_depth == 0,
                        explicit_capability_prompt: None,
                        context_tokens_override: model_context_tokens,
                        pinned_hot_memory: Some(turn_hot_memory.as_str()),
                        emergency_anchor: current_anchor,
                        user_turn_notes: (!turn_board_notes.is_empty())
                            .then_some(&turn_board_notes),
                        model_target: Some(&canonical_model),
                        pinned_capability_snapshot: pinned_capability.as_ref(),
                        max_output_tokens_reserve: Some(max_output_tokens as usize),
                        force_emergency_trim_ratio: force_trim_ratio,
                        tool_surface_override: None,
                        chat_fast_path,
                    },
                )?;
                trace_collector.record_span(
                    events.as_ref(),
                    None,
                    Some(&turn_span_id),
                    round,
                    TraceSpanKind::ContextAssemble,
                    "assemble",
                    TraceSpanStatus::Ok,
                    ctx_started_ms,
                    TraceCollector::elapsed_ms(ctx_started),
                    "",
                    json!({ "round": round, "pinned_capability": pinned_capability.is_some() }),
                    json!({ "mounted_capabilities": assembled.budget.mounted_capabilities }),
                    json!({
                        "system_tokens": assembled.budget.system_static_tokens,
                        "capability_tokens": assembled.budget.capability_tokens,
                        "tools_tokens": assembled.budget.tools_tokens,
                        "tool_count": assembled.tools.len(),
                        "history_tokens": assembled.budget.entries_tokens,
                        "total_tokens": assembled.budget.total_tokens,
                    }),
                );
                if assembled.capability_snapshot.as_ref() != pinned_capability.as_ref() {
                    self.store_capability_snapshot(
                        &agent.id,
                        &session.id,
                        assembled.capability_snapshot.clone(),
                    );
                }
                if last_resolved_skills.is_empty() && !assembled.budget.resolved_skills.is_empty() {
                    last_resolved_skills = assembled.budget.resolved_skills.clone();
                }
                if assembled.emergency_anchor != current_anchor {
                    self.store_prefix_anchor(&agent.id, &session.id, assembled.emergency_anchor);
                    if assembled.budget.emergency_trimmed {
                        tracing::warn!(
                            agent_id = %agent.id,
                            session_id = %session.id,
                            dropped = assembled.budget.emergency_dropped_messages,
                            total_tokens = assembled.budget.total_tokens,
                            context_tokens = assembled.budget.context_tokens,
                            "ContextManager installed hysteresis hard-watermark prefix anchor"
                        );
                    }
                }

                let mut allowed_tools: HashSet<String> =
                    assembled.tools.iter().map(|t| t.name.clone()).collect();
                for def in self
                    .context
                    .acp_bridge_tool_definitions(agent, &session, fork_depth == 0)
                {
                    allowed_tools.insert(def.name);
                }
                let req = CompletionRequest {
                    model: effective_model.clone(),
                    agent_id: Some(agent.id.clone()),
                    window_id: Some(session.id.clone()),
                    messages: assembled.messages,
                    tools: assembled.tools,
                    tool_choice: None,
                    reasoning_effort: effective_reasoning_effort.clone(),
                    max_output_tokens: Some(max_output_tokens),
                    temperature: None,
                };
                let (system_prefix_sha, tools_prefix_sha) =
                    compute_llm_prefix_hashes(&req.messages, &req.tools);

                let (llm_tx, mut llm_rx) = mpsc::unbounded_channel::<LlmStreamEvent>();
                let fwd_events = events.clone();
                let fwd_bus = self.events_tx.clone();
                let fwd_agent_id = agent.id.clone();
                let fwd_sid = session.id.clone();
                let speculative_map: Arc<Mutex<HashMap<String, SpeculativeHandle>>> =
                    Arc::new(Mutex::new(HashMap::new()));
                let spec_map_fwd = speculative_map.clone();
                let spec_runtime = self.clone();
                let spec_agent = agent.clone();
                let spec_session = session.clone();
                let spec_cwd = base_cwd.clone();
                let spec_cancel = cancel_rx.clone();
                let spec_trace = collab_trace.clone();
                let spec_allowed = Arc::new(allowed_tools.clone());
                let fwd_handle = tokio::spawn(async move {
                    let mut saw_non_readonly = false;
                    while let Some(ev) = llm_rx.recv().await {
                        match ev {
                            LlmStreamEvent::ThinkingDelta(delta) => emit_with_bus(
                                &fwd_bus,
                                &fwd_agent_id,
                                &fwd_events,
                                RuntimeEvent::ThinkingDelta {
                                    session_id: fwd_sid.clone(),
                                    delta,
                                },
                            ),
                            LlmStreamEvent::ContentDelta(delta) => emit_with_bus(
                                &fwd_bus,
                                &fwd_agent_id,
                                &fwd_events,
                                RuntimeEvent::ContentDelta {
                                    session_id: fwd_sid.clone(),
                                    delta,
                                },
                            ),
                            LlmStreamEvent::Usage(usage) => emit_with_bus(
                                &fwd_bus,
                                &fwd_agent_id,
                                &fwd_events,
                                RuntimeEvent::Usage {
                                    session_id: fwd_sid.clone(),
                                    usage,
                                },
                            ),
                            LlmStreamEvent::ToolCall(call) => {
                                // Mid-stream speculative pre-execution: strictly for pure read-only
                                // tools appearing BEFORE any mutating/fork call in the same turn.
                                if !saw_non_readonly
                                    && !call.id.is_empty()
                                    && spec_allowed.contains(&call.name)
                                    && spec_runtime
                                        .classify_call_safety(&call.name, &call.arguments)
                                        == ToolSafetyClass::ReadOnlySpeculative
                                {
                                    let rt = spec_runtime.clone();
                                    let ag = spec_agent.clone();
                                    let sess = spec_session.clone();
                                    let cwd = spec_cwd.clone();
                                    let call_for_task = call.clone();
                                    let mut c_rx = spec_cancel.clone();
                                    let trace_for_task = spec_trace.clone();
                                    let allowed_for_task = spec_allowed.clone();
                                    let handle = tokio::spawn(async move {
                                        rt.dispatch_tool_with_lsp(
                                            &ag,
                                            &sess,
                                            &call_for_task,
                                            &cwd,
                                            None,
                                            &mut c_rx,
                                            fork_depth,
                                            &trace_for_task,
                                            false,
                                            &[],
                                            Some(&allowed_for_task),
                                        )
                                        .await
                                    });
                                    let mut guard =
                                        spec_map_fwd.lock().expect("speculative map poisoned");
                                    guard.insert(
                                        call.id.clone(),
                                        SpeculativeHandle { call, handle },
                                    );
                                } else {
                                    saw_non_readonly = true;
                                }
                            }
                            LlmStreamEvent::ResponsesOutput(_) => {}
                        }
                    }
                });

                let llm_started_ms = TraceCollector::now_ms();
                let llm_started = std::time::Instant::now();
                let resp = self
                    .llm_client
                    .complete(req, Some(llm_tx), Some(cancel_rx))
                    .await
                    .map_err(|e| DomainError::Storage(e.to_string()));
                let _ = fwd_handle.await;
                let llm_elapsed_ms = TraceCollector::elapsed_ms(llm_started);
                let resp = match resp {
                    Ok(r) => {
                        force_trim_ratio = None;
                        let mut round_prompt = 0u64;
                        let mut round_comp = 0u64;
                        let mut round_cached = 0u64;
                        if let Some(ref u) = r.usage {
                            round_prompt = u.prompt_tokens as u64;
                            round_comp = u.completion_tokens as u64;
                            round_cached = u.cached_tokens.unwrap_or(0) as u64;
                            let round_tokens = u
                                .total_tokens
                                .max(u.prompt_tokens.saturating_add(u.completion_tokens))
                                as u64;
                            turn_total_tokens = turn_total_tokens.saturating_add(round_tokens);
                            turn_prompt_tokens = turn_prompt_tokens.saturating_add(round_prompt);
                            turn_completion_tokens =
                                turn_completion_tokens.saturating_add(round_comp);
                            turn_cached_tokens = turn_cached_tokens.saturating_add(round_cached);
                        }
                        let round_cache_ratio = if round_prompt > 0 {
                            ((round_cached as f64) / (round_prompt as f64)).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        // Distinguish "vendor did not report cached_tokens" (None -> flattened to 0
                        // above) from a genuine 0 hit on a stable prefix: record whether the field
                        // was present at all and whether this round's prefix matched the previous.
                        let cached_tokens_reported =
                            r.usage.as_ref().is_some_and(|u| u.cached_tokens.is_some());
                        if cached_tokens_reported {
                            turn_cached_reported_rounds += 1;
                        }
                        let prefix_stable_vs_prev =
                            prev_prefix_hashes.as_ref().map(|(prev_sys, prev_tools)| {
                                let stable = prev_sys == &system_prefix_sha
                                    && prev_tools == &tools_prefix_sha;
                                if !stable {
                                    turn_prefix_breaks += 1;
                                }
                                stable
                            });
                        prev_prefix_hashes =
                            Some((system_prefix_sha.clone(), tools_prefix_sha.clone()));
                        trace_collector.record_span(
                            events.as_ref(),
                            None,
                            Some(&turn_span_id),
                            round,
                            TraceSpanKind::LlmCall,
                            &effective_model,
                            TraceSpanStatus::Ok,
                            llm_started_ms,
                            llm_elapsed_ms,
                            "",
                            json!({ "model": effective_model, "round": round }),
                            json!({ "tool_call_count": r.tool_calls.len(), "content_chars": r.content.len() }),
                            json!({
                                "model": effective_model,
                                "prompt_tokens": round_prompt,
                                "completion_tokens": round_comp,
                                "cached_tokens": round_cached,
                                "cache_hit_ratio": round_cache_ratio,
                                "tool_call_count": r.tool_calls.len(),
                                "cached_tokens_reported": cached_tokens_reported,
                                "system_prefix_sha": system_prefix_sha,
                                "tools_prefix_sha": tools_prefix_sha,
                                "prefix_stable_vs_prev": prefix_stable_vs_prev,
                            }),
                        );
                        r
                    }
                    Err(err) => {
                        abort_speculative_handles(&speculative_map);
                        if is_context_overflow_error(&err.to_string()) && overflow_retries < 2 {
                            overflow_retries += 1;
                            turn_retries += 1;
                            let next_ratio = if overflow_retries == 1 { 0.65 } else { 0.45 };
                            force_trim_ratio = Some(next_ratio);
                            self.store_prefix_anchor(&agent.id, &session.id, None);
                            trace_collector.record_span(
                                events.as_ref(),
                                None,
                                Some(&turn_span_id),
                                round,
                                TraceSpanKind::LlmCall,
                                &effective_model,
                                TraceSpanStatus::Error,
                                llm_started_ms,
                                llm_elapsed_ms,
                                "context_overflow_retry",
                                json!({ "model": effective_model, "round": round }),
                                json!({ "retry_attempt": overflow_retries, "target_ratio": next_ratio }),
                                json!({ "model": effective_model }),
                            );
                            tracing::warn!(
                                agent_id = %agent.id,
                                session_id = %session.id,
                                attempt = overflow_retries,
                                target_ratio = next_ratio,
                                error = %err,
                                "upstream rejected request with context overflow; aggressively trimming and retrying"
                            );
                            continue;
                        }
                        if is_truncated_tool_call_error(&err.to_string())
                            && output_ceiling_retries < 2
                        {
                            output_ceiling_retries += 1;
                            turn_retries += 1;
                            let prev_max_output_tokens = max_output_tokens;
                            if let Some(next_cap) =
                                escalate_output_ceiling_tokens(max_output_tokens)
                            {
                                max_output_tokens = next_cap;
                            }
                            trace_collector.record_span(
                                events.as_ref(),
                                None,
                                Some(&turn_span_id),
                                round,
                                TraceSpanKind::LlmCall,
                                &effective_model,
                                TraceSpanStatus::Error,
                                llm_started_ms,
                                llm_elapsed_ms,
                                "truncated_tool_json_retry",
                                json!({ "model": effective_model, "round": round }),
                                json!({
                                    "retry_attempt": output_ceiling_retries,
                                    "prev_max_output_tokens": prev_max_output_tokens,
                                    "next_max_output_tokens": max_output_tokens,
                                    "error": err.to_string(),
                                }),
                                json!({ "model": effective_model }),
                            );
                            tracing::warn!(
                                agent_id = %agent.id,
                                session_id = %session.id,
                                attempt = output_ceiling_retries,
                                prev_max_output = prev_max_output_tokens,
                                next_max_output = max_output_tokens,
                                error = %err,
                                "upstream truncated tool call arguments JSON; escalating max_output_tokens and retrying round"
                            );
                            continue;
                        }
                        let err_msg = err.to_string();
                        let outcome_err = classify_turn_error_outcome(&err_msg);
                        let span_status = if outcome_err == "timeout" {
                            TraceSpanStatus::Timeout
                        } else if outcome_err == "cancelled" {
                            TraceSpanStatus::Cancelled
                        } else {
                            TraceSpanStatus::Error
                        };
                        trace_collector.record_span(
                            events.as_ref(),
                            None,
                            Some(&turn_span_id),
                            round,
                            TraceSpanKind::LlmCall,
                            &effective_model,
                            span_status,
                            llm_started_ms,
                            llm_elapsed_ms,
                            outcome_err,
                            json!({ "model": effective_model, "round": round }),
                            json!({ "error": err_msg }),
                            json!({ "model": effective_model }),
                        );
                        let turn_elapsed_ms = turn_started_at.elapsed().as_millis() as u64;
                        let turn_cache_ratio = if turn_prompt_tokens > 0 {
                            ((turn_cached_tokens as f64) / (turn_prompt_tokens as f64))
                                .clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        trace_collector.record_span(
                            events.as_ref(),
                            Some(&turn_span_id),
                            None,
                            round,
                            TraceSpanKind::Turn,
                            &effective_model,
                            span_status,
                            turn_started_ms,
                            turn_elapsed_ms,
                            outcome_err,
                            json!({ "model": effective_model }),
                            json!({ "error": err_msg, "outcome": outcome_err }),
                            json!({
                                "prompt_tokens": turn_prompt_tokens,
                                "completion_tokens": turn_completion_tokens,
                                "cached_tokens": turn_cached_tokens,
                                "cache_hit_ratio": turn_cache_ratio,
                                "tool_calls": turn_tool_calls,
                                "tool_errors": turn_tool_errors,
                                "edit_mismatches": turn_edit_mismatches,
                                "rounds": rounds_executed,
                                "cached_tokens_reported_rounds": turn_cached_reported_rounds,
                                "prefix_breaks": turn_prefix_breaks,
                            }),
                        );
                        let _ = self.archive.record_kernel_metric(&NewKernelMetric {
                            agent_id: &agent.id,
                            session_id: &session.id,
                            session_kind: session.kind,
                            engine: "api",
                            model: &effective_model,
                            prompt_tokens: turn_prompt_tokens,
                            completion_tokens: turn_completion_tokens,
                            cached_tokens: turn_cached_tokens,
                            total_ms: turn_elapsed_ms,
                            tool_calls: turn_tool_calls,
                            tool_errors: turn_tool_errors,
                            edit_mismatches: turn_edit_mismatches,
                            doom_loop_hits: turn_doom_loop_hits,
                            retries: turn_retries,
                            mind_recall_ms,
                            mind_hits,
                            outcome: outcome_err,
                            error_summary: &err_msg,
                        });
                        return Err(err);
                    }
                };

                let assistant_time = Utc::now();
                let thinking_opt = (!resp.thinking.is_empty()).then_some(resp.thinking.clone());
                let assistant_seq = self.archive.append(&NewHistoryEntry {
                    agent_id: &agent.id,
                    session_id: &session.id,
                    session_kind: session.kind,
                    role: MessageRole::Assistant,
                    content: &resp.content,
                    thinking: thinking_opt.as_deref(),
                    tool_calls: &resp.tool_calls,
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    created_at: assistant_time,
                })?;
                last_assistant_seq = Some(assistant_seq);
                final_content = resp.content.clone();

                let assistant_entry = SessionEntry {
                    seq: assistant_seq,
                    role: MessageRole::Assistant,
                    content: resp.content.clone(),
                    thinking: thinking_opt,
                    images: Vec::new(),
                    tool_calls: resp.tool_calls.clone(),
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    tool_paths: Vec::new(),
                    responses_output: resp.responses_output.clone(),
                    created_at: assistant_time,
                };
                session = self
                    .sessions
                    .append_entries(&agent.id, &session.id, vec![assistant_entry])
                    .await?;

                if resp.tool_calls.is_empty() {
                    let mut state = super::round_batch::RoundLoopState {
                        agent,
                        session: &mut session,
                        events: &events,
                        cancel_rx,
                        base_cwd: &base_cwd,
                        fork_depth,
                        collab_trace: &collab_trace,
                        is_lean_task,
                        has_remote_device,
                        max_output_tokens: &mut max_output_tokens,
                        round,
                        max_tool_rounds,
                        empty_thinking_retries: &mut empty_thinking_retries,
                        premature_stop_nudges: &mut premature_stop_nudges,
                        verify_before_done_nudged: &mut verify_before_done_nudged,
                        plugin_finish_nudges: &mut plugin_finish_nudges,
                        unverified_code_edits: &mut unverified_code_edits,
                        unresolved_diag_files: &mut unresolved_diag_files,
                        round_budget_warned: &mut round_budget_warned,
                        wall_budget_warned: &mut wall_budget_warned,
                        turn_started_at,
                        wall_budget_secs,
                        turn_retries: &mut turn_retries,
                        turn_tool_calls: &mut turn_tool_calls,
                        turn_tool_errors: &mut turn_tool_errors,
                        turn_edit_mismatches: &mut turn_edit_mismatches,
                        turn_doom_loop_hits: &mut turn_doom_loop_hits,
                        doom_loop_broken: &mut doom_loop_broken,
                        finished_cleanly: &mut finished_cleanly,
                        final_content: &mut final_content,
                        loop_guard: &mut loop_guard,
                        friction: &mut turn_friction,
                        trace_collector: &trace_collector,
                        turn_span_id: &turn_span_id,
                        allowed_tools: &allowed_tools,
                    };
                    match self
                        .handle_empty_tool_calls_round(&mut state, &resp, &speculative_map)
                        .await?
                    {
                        super::round_batch::RoundBatchAction::Continue => continue,
                        super::round_batch::RoundBatchAction::BreakFinished => break,
                        super::round_batch::RoundBatchAction::Proceed => {}
                    }
                }

                {
                    let mut state = super::round_batch::RoundLoopState {
                        agent,
                        session: &mut session,
                        events: &events,
                        cancel_rx,
                        base_cwd: &base_cwd,
                        fork_depth,
                        collab_trace: &collab_trace,
                        is_lean_task,
                        has_remote_device,
                        max_output_tokens: &mut max_output_tokens,
                        round,
                        max_tool_rounds,
                        empty_thinking_retries: &mut empty_thinking_retries,
                        premature_stop_nudges: &mut premature_stop_nudges,
                        verify_before_done_nudged: &mut verify_before_done_nudged,
                        plugin_finish_nudges: &mut plugin_finish_nudges,
                        unverified_code_edits: &mut unverified_code_edits,
                        unresolved_diag_files: &mut unresolved_diag_files,
                        round_budget_warned: &mut round_budget_warned,
                        wall_budget_warned: &mut wall_budget_warned,
                        turn_started_at,
                        wall_budget_secs,
                        turn_retries: &mut turn_retries,
                        turn_tool_calls: &mut turn_tool_calls,
                        turn_tool_errors: &mut turn_tool_errors,
                        turn_edit_mismatches: &mut turn_edit_mismatches,
                        turn_doom_loop_hits: &mut turn_doom_loop_hits,
                        doom_loop_broken: &mut doom_loop_broken,
                        finished_cleanly: &mut finished_cleanly,
                        final_content: &mut final_content,
                        loop_guard: &mut loop_guard,
                        friction: &mut turn_friction,
                        trace_collector: &trace_collector,
                        turn_span_id: &turn_span_id,
                        allowed_tools: &allowed_tools,
                    };
                    if let super::round_batch::RoundBatchAction::BreakFinished = self
                        .execute_tool_calls_round(&mut state, &resp, &speculative_map)
                        .await?
                    {
                        break;
                    }
                }
            }

            if !finished_cleanly && !token_budget_exceeded {
                tracing::warn!(
                    agent_id = %agent.id,
                    session_id = %session.id,
                    max_tool_rounds,
                    "session loop reached max_tool_rounds without explicit completion"
                );
                if final_content.trim().is_empty() {
                    final_content = format!(
                        "[System] Session reached max_tool_rounds ({max_tool_rounds}) without calling session_done or emitting a final answer; inspect workspace state before continuing."
                    );
                }
            }

            let turn_latency_ms = turn_started_at.elapsed().as_millis() as u64;
            let outcome_label = if doom_loop_broken {
                "doom_loop"
            } else if token_budget_exceeded {
                "token_budget"
            } else if finished_cleanly {
                "ok"
            } else {
                "max_rounds"
            };
            let turn_cache_ratio = if turn_prompt_tokens > 0 {
                ((turn_cached_tokens as f64) / (turn_prompt_tokens as f64)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            trace_collector.record_span(
                events.as_ref(),
                Some(&turn_span_id),
                None,
                rounds_executed,
                TraceSpanKind::Turn,
                &effective_model,
                if outcome_label == "ok" {
                    TraceSpanStatus::Ok
                } else {
                    TraceSpanStatus::Error
                },
                turn_started_ms,
                turn_latency_ms,
                if outcome_label == "ok" {
                    ""
                } else {
                    outcome_label
                },
                json!({ "model": effective_model }),
                json!({ "outcome": outcome_label, "assistant_seq": last_assistant_seq }),
                json!({
                    "prompt_tokens": turn_prompt_tokens,
                    "completion_tokens": turn_completion_tokens,
                    "cached_tokens": turn_cached_tokens,
                    "cache_hit_ratio": turn_cache_ratio,
                    "tool_calls": turn_tool_calls,
                    "tool_errors": turn_tool_errors,
                    "edit_mismatches": turn_edit_mismatches,
                    "rounds": rounds_executed,
                    "cached_tokens_reported_rounds": turn_cached_reported_rounds,
                    "prefix_breaks": turn_prefix_breaks,
                }),
            );
            let kernel_err_summary = if outcome_label == "ok" {
                ""
            } else {
                final_content.as_str()
            };
            let _ = self.archive.record_kernel_metric(&NewKernelMetric {
                agent_id: &agent.id,
                session_id: &session.id,
                session_kind: session.kind,
                engine: "api",
                model: &effective_model,
                prompt_tokens: turn_prompt_tokens,
                completion_tokens: turn_completion_tokens,
                cached_tokens: turn_cached_tokens,
                total_ms: turn_latency_ms,
                tool_calls: turn_tool_calls,
                tool_errors: turn_tool_errors,
                edit_mismatches: turn_edit_mismatches,
                doom_loop_hits: turn_doom_loop_hits,
                retries: turn_retries,
                mind_recall_ms,
                mind_hits,
                outcome: outcome_label,
                error_summary: kernel_err_summary,
            });
            for trace in &last_resolved_skills {
                let _ = self.archive.record_skill_telemetry(
                    &agent.id,
                    &session.id,
                    &trace.plugin_id,
                    &trace.plugin_version,
                    &trace.skill_id,
                    &trace.variant_kind,
                    &trace.variant_key,
                    &trace.variant_sha256,
                    &canonical_model.display_key(),
                    outcome_label,
                    turn_total_tokens,
                    turn_latency_ms,
                );
            }
            if !matches!(session.kind, SessionKind::Compact | SessionKind::Review) {
                self.evaluate_plugin_on_turn_end_hooks(
                    &crate::runtime::plugin_hooks::PluginTurnEndContext {
                        agent,
                        session_id: &session.id,
                        model: &effective_model,
                        outcome: outcome_label,
                        base_cwd: &base_cwd,
                        rounds: rounds_executed,
                        tool_calls: turn_tool_calls,
                        tool_errors: turn_tool_errors,
                        edit_mismatches: turn_edit_mismatches,
                        prompt_tokens: turn_prompt_tokens,
                        cached_tokens: turn_cached_tokens,
                        completion_tokens: turn_completion_tokens,
                        cache_hit_ratio: turn_cache_ratio,
                        latency_ms: turn_latency_ms,
                        assistant_content: &final_content,
                    },
                )
                .await;
            }

            // Zero-token implicit utility feedback: reward pre-turn recalled memories whose
            // distinctive anchors/terms were genuinely adopted in the assistant's final reply.
            if !pre_turn_recalled_mems.is_empty() && !final_content.trim().is_empty() {
                let reply_lower = final_content.to_lowercase();
                let mut used_ids: Vec<String> = Vec::new();
                for (mem_id, mem_content) in &pre_turn_recalled_mems {
                    let anchors = crate::memory::extract_query_anchors(mem_content);
                    let anchor_hit = anchors
                        .iter()
                        .any(|a| reply_lower.contains(&a.to_ascii_lowercase()));
                    let overlap_toks = if anchor_hit {
                        2
                    } else {
                        crate::domain::tokenize_for_fts(&mem_content.to_lowercase())
                            .split_whitespace()
                            .filter(|t| t.chars().count() >= 2 && reply_lower.contains(*t))
                            .take(3)
                            .count()
                    };
                    if overlap_toks >= 2 {
                        used_ids.push(mem_id.clone());
                    }
                }
                if !used_ids.is_empty() {
                    let _ = self.memory.record_useful_hits(&used_ids);
                }
            }
            if let Ok(mut guard) = self.last_turn_recalled_memories.lock() {
                let key = (agent.id.clone(), session.id.clone());
                if pre_turn_recalled_mems.is_empty() {
                    guard.remove(&key);
                } else {
                    guard.insert(key, pre_turn_recalled_mems);
                }
            }

            if !matches!(session.kind, SessionKind::Review | SessionKind::Compact) {
                for ev in turn_friction.build_events(
                    &agent.id,
                    &session.id,
                    &turn_span_id,
                    turn_tool_errors,
                    turn_doom_loop_hits,
                ) {
                    let _ = self.archive.record_friction_event(&ev);
                }
            }

            if matches!(
                session.kind,
                SessionKind::Main | SessionKind::Background | SessionKind::Review
            ) {
                self.publish_event(
                    &agent.id,
                    &events,
                    RuntimeEvent::Done {
                        agent_id: agent.id.clone(),
                        session_id: session.id.clone(),
                        assistant_seq: last_assistant_seq,
                        content: final_content.clone(),
                    },
                );
            }

            Ok(TurnOutcome {
                agent_id: agent.id.clone(),
                session_id: session.id,
                assistant_seq: last_assistant_seq,
                content: final_content,
            })
        })
    }

    /// Zero-token user correction negative-feedback loop: when the user explicitly corrects
    /// or invalidates a fact from the immediately preceding turn, down-rank suspect recalled
    /// memories and return a concise `<memory-correction-hint>` XML block.
    fn apply_user_correction_feedback(
        &self,
        agent_id: &str,
        session_id: &str,
        user_message: &str,
    ) -> Option<String> {
        let prev_recalled: Vec<(String, String)> = self
            .last_turn_recalled_memories
            .lock()
            .ok()
            .and_then(|g| g.get(&(agent_id.to_owned(), session_id.to_owned())).cloned())?;
        if prev_recalled.is_empty()
            || !crate::memory::detect_user_correction_intent(user_message)
        {
            return None;
        }
        let msg_lower = user_message.to_lowercase();
        let mut matched: Vec<&(String, String)> = prev_recalled
            .iter()
            .filter(|(_, content)| {
                crate::memory::extract_query_anchors(content)
                    .iter()
                    .any(|a| msg_lower.contains(&a.to_ascii_lowercase()))
            })
            .collect();
        if matched.is_empty() {
            matched = prev_recalled.iter().collect();
        }
        let suspect_ids: Vec<String> = matched.iter().map(|(id, _)| id.clone()).collect();
        let _ = self.memory.record_negative_hits(&suspect_ids);
        let hint_lines: Vec<String> = matched
            .iter()
            .take(3)
            .map(|(id, content)| {
                let snippet: String = content.trim().chars().take(120).collect();
                format!("- [{id}] {snippet}")
            })
            .collect();
        Some(format!(
            "<memory-correction-hint>\n用户刚刚对上一轮信息提出了纠偏；以下刚召回的记忆可能已过时并已自动降权。若确认事实变更，请用 `memory_write(supersede_id=...)` 更新或 `action=\"forget\"` 清理：\n{}\n</memory-correction-hint>",
            hint_lines.join("\n")
        ))
    }
}
