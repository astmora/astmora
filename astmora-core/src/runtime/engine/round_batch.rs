use super::*;

pub(super) enum RoundBatchAction {
    Continue,
    BreakFinished,
    Proceed,
}

pub(super) struct RoundLoopState<'a> {
    pub(super) agent: &'a AgentConfig,
    pub(super) session: &'a mut HotSession,
    pub(super) events: &'a Option<mpsc::UnboundedSender<RuntimeEvent>>,
    pub(super) cancel_rx: &'a mut watch::Receiver<bool>,
    pub(super) base_cwd: &'a PathBuf,
    pub(super) fork_depth: usize,
    pub(super) collab_trace: &'a CollabTrace,
    pub(super) is_lean_task: bool,
    pub(super) has_remote_device: bool,
    pub(super) max_output_tokens: &'a mut u32,
    pub(super) round: usize,
    pub(super) max_tool_rounds: usize,
    pub(super) empty_thinking_retries: &'a mut u8,
    pub(super) premature_stop_nudges: &'a mut u8,
    pub(super) attention_nudges: &'a mut u8,
    pub(super) turn_retries: &'a mut usize,
    pub(super) turn_tool_calls: &'a mut usize,
    pub(super) turn_tool_errors: &'a mut usize,
    pub(super) turn_edit_mismatches: &'a mut usize,
    pub(super) turn_doom_loop_hits: &'a mut usize,
    pub(super) doom_loop_broken: &'a mut bool,
    pub(super) finished_cleanly: &'a mut bool,
    pub(super) final_content: &'a mut String,
    pub(super) loop_guard: &'a mut DoomLoopDetector,
    pub(super) friction: &'a mut crate::runtime::steering::TurnFrictionTracker,
    pub(super) trace_collector: &'a TraceCollector,
    pub(super) turn_span_id: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WrapUpLevel {
    Soft85Percent,
    FinalCritical,
}

/// Decides whether to inject a general wrap-up nudge for non-Triad, non-compact sessions
/// approaching `max_tool_rounds`. Gives two escalating checkpoints: an early ~85% soft
/// convergence warning and a final warning with 2 tool rounds remaining.
pub(super) fn should_inject_general_wrap_up_nudge(
    kind: SessionKind,
    round: usize,
    max_tool_rounds: usize,
) -> Option<WrapUpLevel> {
    if matches!(kind, SessionKind::Review | SessionKind::Compact) || max_tool_rounds < 8 {
        return None;
    }
    let final_round = max_tool_rounds.saturating_sub(3);
    let soft_round = ((max_tool_rounds * 85) / 100).saturating_sub(1);
    if round == final_round {
        Some(WrapUpLevel::FinalCritical)
    } else if round == soft_round && soft_round < final_round {
        Some(WrapUpLevel::Soft85Percent)
    } else {
        None
    }
}

/// Detects short transitional prose where an agent announces a next step without
/// emitting a tool call or delivering a verified final result. Conservative by design
/// so finished summaries, clarifying questions, code blocks, and direct answers never retry.
pub(super) fn looks_like_premature_transitional_stop(content: &str) -> bool {
    let trimmed = content.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 280 {
        return false;
    }
    if trimmed.contains("```") || trimmed.contains('?') || trimmed.contains('？') {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    const TERMINAL_OR_QUESTION_INDICATORS: &[&str] = &[
        "已完成",
        "已修复",
        "已解决",
        "总结",
        "结论",
        "汇总",
        "报告",
        "完成交付",
        "无需",
        "无法继续",
        "阻塞",
        "请确认",
        "请问",
        "completed",
        "finished",
        "summary",
        "conclusion",
        "all tests pass",
        "blocked",
        "please confirm",
    ];
    if TERMINAL_OR_QUESTION_INDICATORS
        .iter()
        .any(|kw| lower.contains(kw))
    {
        return false;
    }

    let ends_with_continuation_punct = trimmed.ends_with(':')
        || trimmed.ends_with('：')
        || trimmed.ends_with("...")
        || trimmed.ends_with('…');
    if ends_with_continuation_punct {
        const ACTION_WORDS: &[&str] = &[
            "我先",
            "我去",
            "接下来",
            "下面我",
            "现在我",
            "让我",
            "准备",
            "开始",
            "继续",
            "先看",
            "先查",
            "检查",
            "查看",
            "修改",
            "修复",
            "运行",
            "执行",
            "测试",
            "读取",
            "排查",
            "let me",
            "i will",
            "i'll",
            "next i",
            "now i",
            "going to",
            "checking",
            "inspecting",
            "running",
            "reading",
            "fixing",
        ];
        if ACTION_WORDS.iter().any(|kw| lower.contains(kw)) {
            return true;
        }
    }

    if !trimmed.contains("\n\n") && trimmed.chars().count() <= 120 {
        const ACTION_PREFIXES: &[&str] = &[
            "我先去",
            "我先看",
            "我先查",
            "接下来我",
            "下面我先",
            "下面我将",
            "现在我先",
            "现在开始",
            "让我先",
            "好的，我先",
            "好的, 我先",
            "好，我先",
            "收到，我先",
            "let me ",
            "i'll now ",
            "i will now ",
            "now let me ",
            "next, i will ",
            "next i'll ",
        ];
        if ACTION_PREFIXES.iter().any(|p| lower.starts_with(p)) {
            return true;
        }
    }

    false
}

impl Runtime {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn handle_empty_tool_calls_round<'a>(
        &self,
        state: &mut RoundLoopState<'a>,
        resp: &crate::llm::CompletionResponse,
        speculative_map: &Arc<Mutex<HashMap<String, SpeculativeHandle>>>,
    ) -> Result<RoundBatchAction, DomainError> {
        abort_speculative_handles(&speculative_map);
        // Guard against reasoning models exhausting `state.max_output_tokens` inside
        // `thinking` (or emitting a 1-token stub like "`" right at the ceiling)
        // before emitting any tool call or meaningful answer.
        let hit_output_ceiling = resp
            .usage
            .as_ref()
            .is_some_and(|u| u.completion_tokens >= state.max_output_tokens.saturating_sub(16));
        let truncated_thinking_stub = (resp.content.trim().is_empty()
            && !resp.thinking.trim().is_empty())
            || hit_output_ceiling;
        if truncated_thinking_stub && *state.empty_thinking_retries < 2 {
            *state.empty_thinking_retries += 1;
            *state.turn_retries += 1;
            let prev_max_output = *state.max_output_tokens;
            if hit_output_ceiling || resp.thinking.len() >= 8_192 {
                if let Some(next_cap) = escalate_output_ceiling_tokens(*state.max_output_tokens) {
                    *state.max_output_tokens = next_cap;
                }
            }
            tracing::warn!(
                agent_id = %state.agent.id,
                session_id = %state.session.id,
                retry = *state.empty_thinking_retries,
                thinking_len = resp.thinking.len(),
                content_len = resp.content.len(),
                hit_output_ceiling,
                prev_max_output,
                next_max_output = *state.max_output_tokens,
                "assistant hit output ceiling or emitted thinking-only stub without tool_calls; nudging continuation"
            );
            let nudge_time = Utc::now();
            let nudge_msg = "[System continuation] Your previous step hit the output limit during internal reasoning without emitting a tool call. Do NOT plan all files or verify every edge case in reasoning. Keep reasoning under 100 words and immediately emit ONE concrete tool call (e.g., write/edit a single file) or concise final answer now.";
            let nudge_seq = self.archive.append(&NewHistoryEntry {
                agent_id: &state.agent.id,
                session_id: &state.session.id,
                session_kind: state.session.kind,
                role: MessageRole::User,
                content: nudge_msg,
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: nudge_time,
            })?;
            *state.session = self
                .sessions
                .append_entries(
                    &state.agent.id,
                    &state.session.id,
                    vec![SessionEntry {
                        seq: nudge_seq,
                        role: MessageRole::User,
                        content: nudge_msg.to_owned(),
                        thinking: None,
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                        tool_name: None,
                        tool_path: None,
                        tool_paths: Vec::new(),
                        responses_output: Vec::new(),
                        created_at: nudge_time,
                    }],
                )
                .await?;
            return Ok(RoundBatchAction::Continue);
        }
        let eligible_for_premature_guard = !matches!(
            state.session.kind,
            SessionKind::Compact | SessionKind::Review
        ) && (matches!(state.session.kind, SessionKind::Fork | SessionKind::Background)
            || (!state.agent.is_hub && *state.turn_tool_calls > 0));
        if eligible_for_premature_guard
            && *state.premature_stop_nudges < 1
            && state.round + 2 < state.max_tool_rounds
            && looks_like_premature_transitional_stop(&resp.content)
        {
            *state.premature_stop_nudges += 1;
            *state.turn_retries += 1;
            tracing::warn!(
                agent_id = %state.agent.id,
                session_id = %state.session.id,
                round = state.round,
                content_len = resp.content.len(),
                "assistant stopped with transitional prose without tool_calls or final result; nudging continuation"
            );
            let nudge_time = Utc::now();
            let nudge_msg = "[System continuation] Your previous message announced a next step without calling any tool or delivering a final result. Do not pause with transitional text—either execute the next concrete tool call right now, or if all work is truly finished, output your complete verified summary.";
            let nudge_seq = self.archive.append(&NewHistoryEntry {
                agent_id: &state.agent.id,
                session_id: &state.session.id,
                session_kind: state.session.kind,
                role: MessageRole::User,
                content: nudge_msg,
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: nudge_time,
            })?;
            *state.session = self
                .sessions
                .append_entries(
                    &state.agent.id,
                    &state.session.id,
                    vec![SessionEntry {
                        seq: nudge_seq,
                        role: MessageRole::User,
                        content: nudge_msg.to_owned(),
                        thinking: None,
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                        tool_name: None,
                        tool_path: None,
                        tool_paths: Vec::new(),
                        responses_output: Vec::new(),
                        created_at: nudge_time,
                    }],
                )
                .await?;
            return Ok(RoundBatchAction::Continue);
        }
        if state.is_lean_task {
            if let Ok(att) = self.board.get_attention(&state.agent.id, &state.session.id) {
                if att.current_focus.is_some() && att.deferred_stack.is_empty() {
                    let _ = self.complete_window_focus(
                        &state.agent.id,
                        &state.session.id,
                        None,
                        state.events.as_ref(),
                    );
                }
            }
        }
        if self.strict_attention_gate()
            && state.session.kind != SessionKind::Compact
            && *state.attention_nudges < 3
        {
            if let Ok(att) = self.board.get_attention(&state.agent.id, &state.session.id) {
                if !att.is_idle() && (!state.is_lean_task || !att.deferred_stack.is_empty()) {
                    *state.attention_nudges += 1;
                    let mut effective_att = att;
                    if effective_att.current_focus.is_none()
                        && !effective_att.deferred_stack.is_empty()
                    {
                        if let Ok(resumed) = self
                            .board
                            .resume_next_deferred(&state.agent.id, &state.session.id)
                        {
                            effective_att = resumed.state.clone();
                            if let Some(next_item) = &resumed.popped_next {
                                if let (Some(did), Some(nid)) = (
                                    next_item.dag_id.as_deref(),
                                    next_item.dag_node_id.as_deref(),
                                ) {
                                    let _ = self.start_dag_node(
                                        did,
                                        nid,
                                        &state.agent.id,
                                        &state.session.id,
                                        state.events.as_ref(),
                                    );
                                }
                            }
                            self.publish_event(
                                &state.agent.id,
                                state.events,
                                RuntimeEvent::AttentionUpdated {
                                    session_id: state.session.id.clone(),
                                    action: "resumed".to_owned(),
                                    current_focus: effective_att
                                        .current_focus
                                        .as_ref()
                                        .map(|f| f.title.clone()),
                                    deferred_count: effective_att.deferred_stack.len(),
                                },
                            );
                        }
                    }
                    let focus_label = effective_att
                        .current_focus
                        .as_ref()
                        .map(|f| f.title.as_str())
                        .unwrap_or("(empty)");
                    let stack_titles: Vec<&str> = effective_att
                        .deferred_stack
                        .iter()
                        .rev()
                        .map(|i| i.title.as_str())
                        .collect();
                    let nudge_msg = if stack_titles.is_empty() {
                        format!(
                            "[Attention Gate] 本窗口尚未清空注意力状态：当前焦点 `current_focus` 仍为「{focus_label}」。结束回合前必须确认该事项已完成并调用 `window_attention(action=\"complete\")` 清空当前焦点。"
                        )
                    } else {
                        format!(
                            "[Attention Gate] 本窗口仍有未清空的注意力事项！当前焦点：「{focus_label}」；挂起栈（LIFO 剩余 {} 项，先处理栈顶）：{}。请先完成当前焦点并调用 `window_attention(action=\"complete\")` 自动弹出下一项执行，直到当前焦点与挂起栈全部清空后再结束。",
                            stack_titles.len(),
                            stack_titles.join(" -> ")
                        )
                    };
                    let nudge_time = Utc::now();
                    let nudge_seq = self.archive.append(&NewHistoryEntry {
                        agent_id: &state.agent.id,
                        session_id: &state.session.id,
                        session_kind: state.session.kind,
                        role: MessageRole::User,
                        content: &nudge_msg,
                        thinking: None,
                        tool_calls: &[],
                        tool_call_id: None,
                        tool_name: None,
                        tool_path: None,
                        created_at: nudge_time,
                    })?;
                    *state.session = self
                        .sessions
                        .append_entries(
                            &state.agent.id,
                            &state.session.id,
                            vec![SessionEntry {
                                seq: nudge_seq,
                                role: MessageRole::User,
                                content: nudge_msg,
                                thinking: None,
                                images: Vec::new(),
                                tool_calls: Vec::new(),
                                tool_call_id: None,
                                tool_name: None,
                                tool_path: None,
                                tool_paths: Vec::new(),
                                responses_output: Vec::new(),
                                created_at: nudge_time,
                            }],
                        )
                        .await?;
                    return Ok(RoundBatchAction::Continue);
                }
            }
        }
        if self
            .drain_and_persist_steering(state.agent, state.session, state.events)
            .await?
        {
            state.trace_collector.record_span(
                state.events.as_ref(),
                None,
                Some(&state.turn_span_id),
                state.round,
                TraceSpanKind::Steer,
                "steer_applied",
                TraceSpanStatus::Ok,
                TraceCollector::now_ms(),
                0,
                "",
                json!({ "phase": "round_end" }),
                json!({ "applied": true }),
                json!({}),
            );
            return Ok(RoundBatchAction::Continue);
        }
        *state.finished_cleanly = true;
        return Ok(RoundBatchAction::BreakFinished);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn execute_tool_calls_round<'a>(
        &self,
        state: &mut RoundLoopState<'a>,
        resp: &crate::llm::CompletionResponse,
        speculative_map: &Arc<Mutex<HashMap<String, SpeculativeHandle>>>,
    ) -> Result<RoundBatchAction, DomainError> {
        // Forward tool-call progress resets consecutive empty-thinking retry tracking.
        *state.empty_thinking_retries = 0;
        struct PendingToolRecord<'a> {
            call: &'a ToolCall,
            out: ToolExecutionOutput,
            created_at: DateTime<Utc>,
        }
        let mut pending_tool_records: Vec<PendingToolRecord<'_>> =
            Vec::with_capacity(resp.tool_calls.len());
        let mut attached_images: Vec<(String, ImageAttachment)> = Vec::new();
        let mut fork_finished_summary: Option<String> = None;

        // Execute tool calls in safety-classified contiguous groups:
        // - Contiguous `ReadOnlySpeculative` calls run concurrently (reusing any exact
        //   mid-stream speculative pre-execution handles with 0ms hit).
        // - Contiguous `ParallelBatch` calls (`session_open`, `hub_orchestrate(delegate)`)
        //   run concurrently via `join_all`.
        // - `ExclusiveSerial` calls run strictly in order as read/write barriers.
        // Results are always archived & persisted in exact model `resp.tool_calls` order.
        let mut idx = 0usize;
        let mut pending_lsp_paths: Vec<PathBuf> = Vec::new();
        while idx < resp.tool_calls.len() {
            let class = self
                .classify_call_safety(&resp.tool_calls[idx].name, &resp.tool_calls[idx].arguments);
            let batch_outputs: Vec<(&ToolCall, ToolExecutionOutput, i64, u64)> = match class {
                ToolSafetyClass::ExclusiveSerial => {
                    let call = &resp.tool_calls[idx];
                    let is_local_edit = !state.has_remote_device
                        && matches!(call.name.as_str(), "write" | "edit" | "apply_patch");
                    let next_is_local_edit = is_local_edit
                        && idx + 1 < resp.tool_calls.len()
                        && matches!(
                            resp.tool_calls[idx + 1].name.as_str(),
                            "write" | "edit" | "apply_patch"
                        );
                    idx += 1;
                    self.publish_event(
                        &state.agent.id,
                        state.events,
                        RuntimeEvent::ToolStart {
                            session_id: state.session.id.clone(),
                            call_id: call.id.clone(),
                            name: call.name.clone(),
                            arguments: call.arguments.clone(),
                        },
                    );
                    let tool_started_ms = TraceCollector::now_ms();
                    let tool_started = std::time::Instant::now();
                    let out = self
                        .dispatch_tool_with_lsp(
                            state.agent,
                            state.session,
                            call,
                            &state.base_cwd,
                            state.events.clone(),
                            state.cancel_rx,
                            state.fork_depth,
                            &state.collab_trace,
                            next_is_local_edit,
                            if next_is_local_edit {
                                &[]
                            } else {
                                &pending_lsp_paths
                            },
                        )
                        .await;
                    let tool_elapsed_ms = TraceCollector::elapsed_ms(tool_started);
                    if next_is_local_edit {
                        if out.ok {
                            collect_edited_paths_from_output(&out, &mut pending_lsp_paths);
                        }
                    } else if !pending_lsp_paths.is_empty() {
                        pending_lsp_paths.clear();
                    }
                    vec![(call, out, tool_started_ms, tool_elapsed_ms)]
                }
                ToolSafetyClass::ReadOnlySpeculative | ToolSafetyClass::ParallelBatch => {
                    let start = idx;
                    while idx < resp.tool_calls.len()
                        && self.classify_call_safety(
                            &resp.tool_calls[idx].name,
                            &resp.tool_calls[idx].arguments,
                        ) == class
                    {
                        idx += 1;
                    }
                    let slice = &resp.tool_calls[start..idx];
                    for call in slice {
                        self.publish_event(
                            &state.agent.id,
                            state.events,
                            RuntimeEvent::ToolStart {
                                session_id: state.session.id.clone(),
                                call_id: call.id.clone(),
                                name: call.name.clone(),
                                arguments: call.arguments.clone(),
                            },
                        );
                    }

                    let mut spawn_slot = 0usize;
                    let stagger_delays: Vec<Duration> = slice
                        .iter()
                        .map(|call| {
                            if class == ToolSafetyClass::ParallelBatch
                                && matches!(call.name.as_str(), "session_open" | "hub_orchestrate")
                            {
                                let delay = fork_fanout_stagger_delay(spawn_slot);
                                spawn_slot += 1;
                                delay
                            } else {
                                Duration::ZERO
                            }
                        })
                        .collect();

                    let agent_ref = state.agent;
                    let events_tpl = state.events.clone();
                    let cancel_tpl = state.cancel_rx.clone();
                    let sess_ref = &*state.session;
                    let cwd_ref = state.base_cwd;
                    let trace_ref = state.collab_trace;
                    let fork_depth = state.fork_depth;
                    let futs = slice.iter().enumerate().map(|(batch_pos, call)| {
                        let pre_exec = if class == ToolSafetyClass::ReadOnlySpeculative {
                            take_matching_speculative(&speculative_map, call)
                        } else {
                            None
                        };
                        let stagger = stagger_delays[batch_pos];
                        let ev_clone = events_tpl.clone();
                        let mut c_rx = cancel_tpl.clone();
                        async move {
                            let tool_started_ms = TraceCollector::now_ms();
                            let tool_started = std::time::Instant::now();
                            if !stagger.is_zero()
                                && crate::llm::transport::sleep_with_cancel(
                                    stagger,
                                    Some(&mut c_rx),
                                )
                                .await
                                .is_err()
                            {
                                return (
                                    call,
                                    ToolExecutionOutput::err(
                                        "cancelled before parallel fork launch",
                                    ),
                                    tool_started_ms,
                                    TraceCollector::elapsed_ms(tool_started),
                                );
                            }
                            let pre_out = match pre_exec {
                                Some(handle) => handle.await.ok(),
                                None => None,
                            };
                            let out = match pre_out {
                                Some(out) => out,
                                None => {
                                    Box::pin(self.dispatch_tool(
                                        agent_ref, sess_ref, call, cwd_ref, ev_clone, &mut c_rx,
                                        fork_depth, trace_ref,
                                    ))
                                    .await
                                }
                            };
                            (
                                call,
                                out,
                                tool_started_ms,
                                TraceCollector::elapsed_ms(tool_started),
                            )
                        }
                    });
                    futures::future::join_all(futs).await
                }
            };

            let batch_len = batch_outputs.len();
            for (call, mut out, tool_started_ms, tool_elapsed_ms) in batch_outputs {
                state.friction.observe_tool_call(
                    &call.name,
                    &call.arguments,
                    tool_elapsed_ms,
                    batch_len,
                );
                crate::runtime::tool_pipeline::finalize_and_record_tool_output(
                    self.agents.paths().data_dir(),
                    &self.workspace_root,
                    &state.trace_collector,
                    state.events.as_ref(),
                    Some(&state.turn_span_id),
                    state.round,
                    &state.session.id,
                    &call.id,
                    &call.name,
                    &call.arguments,
                    tool_started_ms,
                    tool_elapsed_ms,
                    &mut out,
                );
                self.publish_event(
                    &state.agent.id,
                    state.events,
                    RuntimeEvent::ToolResult {
                        session_id: state.session.id.clone(),
                        call_id: call.id.clone(),
                        name: call.name.clone(),
                        ok: out.ok,
                        output: out.content.clone(),
                        tool_path: out.tool_path.clone(),
                    },
                );

                if let Some(summary) = out.fork_done_summary.take() {
                    fork_finished_summary = Some(summary);
                }
                if !out.images.is_empty() {
                    let label = out.tool_path.clone().unwrap_or_else(|| call.name.clone());
                    for img in std::mem::take(&mut out.images) {
                        attached_images.push((label.clone(), img));
                    }
                }

                *state.turn_tool_calls += 1;
                if !out.ok {
                    *state.turn_tool_errors += 1;
                    if matches!(call.name.as_str(), "edit" | "apply_patch") {
                        *state.turn_edit_mismatches += 1;
                    }
                }

                pending_tool_records.push(PendingToolRecord {
                    call,
                    out,
                    created_at: Utc::now(),
                });
            }
        }
        abort_speculative_handles(&speculative_map);

        let attached_image_record: Option<(String, Vec<ImageAttachment>, DateTime<Utc>)> =
            if !attached_images.is_empty() {
                let labels: Vec<String> = attached_images.iter().map(|(l, _)| l.clone()).collect();
                let imgs: Vec<ImageAttachment> =
                    attached_images.into_iter().map(|(_, img)| img).collect();
                let note = format!("[Attached image(s) from read: {}]", labels.join(", "));
                Some((note, imgs, Utc::now()))
            } else {
                None
            };

        // Persist the entire state.round's tool outputs (+ optional vision frame) inside ONE
        // SQLite transaction instead of N separate transactions.
        let mut batch_archive: Vec<NewHistoryEntry<'_>> = Vec::with_capacity(
            pending_tool_records.len() + usize::from(attached_image_record.is_some()),
        );
        for rec in &pending_tool_records {
            let primary_path = rec
                .out
                .tool_path
                .as_deref()
                .or_else(|| rec.out.tool_paths.first().map(String::as_str));
            batch_archive.push(NewHistoryEntry {
                agent_id: &state.agent.id,
                session_id: &state.session.id,
                session_kind: state.session.kind,
                role: MessageRole::Tool,
                content: &rec.out.content,
                thinking: None,
                tool_calls: &[],
                tool_call_id: Some(&rec.call.id),
                tool_name: Some(&rec.call.name),
                tool_path: primary_path,
                created_at: rec.created_at,
            });
        }
        if let Some((ref note, _, img_time)) = attached_image_record {
            batch_archive.push(NewHistoryEntry {
                agent_id: &state.agent.id,
                session_id: &state.session.id,
                session_kind: state.session.kind,
                role: MessageRole::User,
                content: note,
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: img_time,
            });
        }
        let round_call_sigs: Vec<(String, Value, bool, u64)> = pending_tool_records
            .iter()
            .map(|rec| {
                (
                    rec.call.name.clone(),
                    rec.call.arguments.clone(),
                    rec.out.ok,
                    crate::runtime::loop_guard::hash_output_text(&rec.out.content),
                )
            })
            .collect();

        let assigned_seqs = self.archive.append_batch(&batch_archive)?;
        let mut seq_iter = assigned_seqs.into_iter();
        let mut tool_entries = Vec::with_capacity(batch_archive.len());
        for rec in pending_tool_records {
            let tool_seq = seq_iter.next().unwrap_or(0);
            tool_entries.push(SessionEntry {
                seq: tool_seq,
                role: MessageRole::Tool,
                content: rec.out.content,
                thinking: None,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: Some(rec.call.id.clone()),
                tool_name: Some(rec.call.name.clone()),
                tool_path: rec.out.tool_path,
                tool_paths: rec.out.tool_paths,
                responses_output: Vec::new(),
                created_at: rec.created_at,
            });
        }
        if let Some((note, imgs, img_time)) = attached_image_record {
            let img_seq = seq_iter.next().unwrap_or(0);
            tool_entries.push(SessionEntry {
                seq: img_seq,
                role: MessageRole::User,
                content: note,
                thinking: None,
                images: imgs,
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                tool_paths: Vec::new(),
                responses_output: Vec::new(),
                created_at: img_time,
            });
        }

        *state.session = self
            .sessions
            .append_entries(&state.agent.id, &state.session.id, tool_entries)
            .await?;

        if let Some(summary) = fork_finished_summary {
            *state.final_content = summary;
            *state.finished_cleanly = true;
            return Ok(RoundBatchAction::BreakFinished);
        }

        match state.loop_guard.observe_round_with_outputs(
            round_call_sigs
                .iter()
                .map(|(n, a, ok, out_hash)| (n.as_str(), a, *ok, *out_hash)),
        ) {
            LoopGuardAction::Continue => {}
            LoopGuardAction::WarnAndNudge {
                reason,
                repeat_count,
                nudge_prompt,
            } => {
                *state.turn_doom_loop_hits += 1;
                self.publish_event(
                    &state.agent.id,
                    state.events,
                    RuntimeEvent::LoopWarning {
                        session_id: state.session.id.clone(),
                        reason,
                        repeat_count,
                        circuit_broken: false,
                    },
                );
                let nudge_time = Utc::now();
                let nudge_seq = self.archive.append(&NewHistoryEntry {
                    agent_id: &state.agent.id,
                    session_id: &state.session.id,
                    session_kind: state.session.kind,
                    role: MessageRole::User,
                    content: &nudge_prompt,
                    thinking: None,
                    tool_calls: &[],
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    created_at: nudge_time,
                })?;
                *state.session = self
                    .sessions
                    .append_entries(
                        &state.agent.id,
                        &state.session.id,
                        vec![SessionEntry {
                            seq: nudge_seq,
                            role: MessageRole::User,
                            content: nudge_prompt,
                            thinking: None,
                            images: Vec::new(),
                            tool_calls: Vec::new(),
                            tool_call_id: None,
                            tool_name: None,
                            tool_path: None,
                            tool_paths: Vec::new(),
                            responses_output: Vec::new(),
                            created_at: nudge_time,
                        }],
                    )
                    .await?;
            }
            LoopGuardAction::BreakCircuit {
                reason,
                repeat_count,
            } => {
                *state.turn_doom_loop_hits += 1;
                *state.doom_loop_broken = true;
                self.publish_event(
                    &state.agent.id,
                    state.events,
                    RuntimeEvent::LoopWarning {
                        session_id: state.session.id.clone(),
                        reason: reason.clone(),
                        repeat_count,
                        circuit_broken: true,
                    },
                );
                *state.final_content =
                    format!("[System loop-guard] Stopped turn after repeated tool loop: {reason}");
                *state.finished_cleanly = true;
                return Ok(RoundBatchAction::BreakFinished);
            }
        }

        if state.session.kind == SessionKind::Review
            && state.max_tool_rounds >= 4
            && (state.round + 3 == state.max_tool_rounds
                || state.round + 2 == state.max_tool_rounds)
        {
            let last_real_user_idx = state
                .session
                .entries
                .iter()
                .rposition(|e| {
                    e.role == MessageRole::User
                        && !e.content.starts_with("[System")
                        && !e.content.starts_with("[Triad")
                        && !e.content.starts_with("[Coach")
                        && !e.content.starts_with("[Attention Gate]")
                })
                .unwrap_or(0);
            let called_terminal_triad_tool =
                state.session.entries[last_real_user_idx..].iter().any(|e| {
                    e.role == MessageRole::Tool
                        && matches!(
                            e.tool_name.as_deref(),
                            Some(
                                "triad_propose"
                                    | "triad_guard_vote"
                                    | "triad_build_submit"
                                    | "triad_build_reject_upstream"
                                    | "triad_verify_submit"
                            )
                        )
                });
            if !called_terminal_triad_tool {
                let remaining = state.max_tool_rounds.saturating_sub(state.round + 1);
                let wrap_nudge = format!(
                    "[Triad wrap-up] You have {remaining} tool round(s) left. Stop reading additional files and immediately call your required terminal triad decision tool (`triad_propose` / `triad_guard_vote` / `triad_build_submit` / `triad_build_reject_upstream` / `triad_verify_submit`) now."
                );
                let nudge_time = Utc::now();
                let nudge_seq = self.archive.append(&NewHistoryEntry {
                    agent_id: &state.agent.id,
                    session_id: &state.session.id,
                    session_kind: state.session.kind,
                    role: MessageRole::User,
                    content: &wrap_nudge,
                    thinking: None,
                    tool_calls: &[],
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    created_at: nudge_time,
                })?;
                *state.session = self
                    .sessions
                    .append_entries(
                        &state.agent.id,
                        &state.session.id,
                        vec![SessionEntry {
                            seq: nudge_seq,
                            role: MessageRole::User,
                            content: wrap_nudge.to_owned(),
                            thinking: None,
                            images: Vec::new(),
                            tool_calls: Vec::new(),
                            tool_call_id: None,
                            tool_name: None,
                            tool_path: None,
                            tool_paths: Vec::new(),
                            responses_output: Vec::new(),
                            created_at: nudge_time,
                        }],
                    )
                    .await?;
            }
        }

        if let Some(level) = should_inject_general_wrap_up_nudge(
            state.session.kind,
            state.round,
            state.max_tool_rounds,
        ) {
            let remaining = state.max_tool_rounds.saturating_sub(state.round + 1);
            let wrap_nudge = match level {
                WrapUpLevel::Soft85Percent => format!(
                    "[System wrap-up] You have used ~85% of your tool round budget ({remaining} tool round(s) remaining out of {}). Begin converging immediately: finish essential edits/verifications and prepare your concise, evidence-backed final summary.",
                    state.max_tool_rounds
                ),
                WrapUpLevel::FinalCritical => format!(
                    "[System wrap-up] CRITICAL: Only {remaining} tool round(s) remaining before max_tool_rounds ({}). Stop exploratory reads now, run only the single final write/check if strictly required, and output your complete verified final summary immediately.",
                    state.max_tool_rounds
                ),
            };
            let nudge_time = Utc::now();
            let nudge_seq = self.archive.append(&NewHistoryEntry {
                agent_id: &state.agent.id,
                session_id: &state.session.id,
                session_kind: state.session.kind,
                role: MessageRole::User,
                content: &wrap_nudge,
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: nudge_time,
            })?;
            *state.session = self
                .sessions
                .append_entries(
                    &state.agent.id,
                    &state.session.id,
                    vec![SessionEntry {
                        seq: nudge_seq,
                        role: MessageRole::User,
                        content: wrap_nudge,
                        thinking: None,
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                        tool_name: None,
                        tool_path: None,
                        tool_paths: Vec::new(),
                        responses_output: Vec::new(),
                        created_at: nudge_time,
                    }],
                )
                .await?;
        }

        if (state.is_lean_task || state.session.kind == SessionKind::Fork)
            && matches!(state.round, 7 | 12)
        {
            let last_real_user_idx = state
                .session
                .entries
                .iter()
                .rposition(|e| {
                    e.role == MessageRole::User
                        && !e.content.starts_with("[System")
                        && !e.content.starts_with("[Attention Gate]")
                })
                .unwrap_or(0);
            let has_edit_or_delegation_this_turn =
                state.session.entries[last_real_user_idx..].iter().any(|e| {
                    e.role == MessageRole::Tool
                        && matches!(
                            e.tool_name.as_deref(),
                            Some("write" | "edit" | "apply_patch" | "session_open")
                        )
                });
            let intent = state
                .friction
                .intent
                .unwrap_or(crate::runtime::steering::TurnIntent::General);
            if let Some(focus_nudge) = crate::runtime::steering::evaluate_focus_nudge(
                intent,
                state.round,
                has_edit_or_delegation_this_turn,
                &state.agent.effective_category(),
            ) {
                state.friction.observe_steering_nudge();
                let nudge_time = Utc::now();
                let nudge_seq = self.archive.append(&NewHistoryEntry {
                    agent_id: &state.agent.id,
                    session_id: &state.session.id,
                    session_kind: state.session.kind,
                    role: MessageRole::User,
                    content: focus_nudge,
                    thinking: None,
                    tool_calls: &[],
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    created_at: nudge_time,
                })?;
                *state.session = self
                    .sessions
                    .append_entries(
                        &state.agent.id,
                        &state.session.id,
                        vec![SessionEntry {
                            seq: nudge_seq,
                            role: MessageRole::User,
                            content: focus_nudge.to_owned(),
                            thinking: None,
                            images: Vec::new(),
                            tool_calls: Vec::new(),
                            tool_call_id: None,
                            tool_name: None,
                            tool_path: None,
                            tool_paths: Vec::new(),
                            responses_output: Vec::new(),
                            created_at: nudge_time,
                        }],
                    )
                    .await?;
            }
        }

        Ok(RoundBatchAction::Proceed)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        looks_like_premature_transitional_stop, should_inject_general_wrap_up_nudge, WrapUpLevel,
    };
    use crate::domain::SessionKind;

    #[test]
    fn general_wrap_up_nudge_fires_at_85_percent_and_final_for_general_sessions() {
        for kind in [SessionKind::Fork, SessionKind::Background, SessionKind::Main] {
            // max_tool_rounds = 128 -> soft_round = (128*85/100)-1 = 107, final_round = 125
            assert_eq!(should_inject_general_wrap_up_nudge(kind, 106, 128), None);
            assert_eq!(
                should_inject_general_wrap_up_nudge(kind, 107, 128),
                Some(WrapUpLevel::Soft85Percent)
            );
            assert_eq!(should_inject_general_wrap_up_nudge(kind, 124, 128), None);
            assert_eq!(
                should_inject_general_wrap_up_nudge(kind, 125, 128),
                Some(WrapUpLevel::FinalCritical)
            );

            // max_tool_rounds = 24 -> soft_round = (24*85/100)-1 = 19, final_round = 21
            assert_eq!(
                should_inject_general_wrap_up_nudge(kind, 19, 24),
                Some(WrapUpLevel::Soft85Percent)
            );
            assert_eq!(
                should_inject_general_wrap_up_nudge(kind, 21, 24),
                Some(WrapUpLevel::FinalCritical)
            );

            // max_tool_rounds = 10 -> soft_round = (10*85/100)-1 = 7, final_round = 7 -> FinalCritical
            assert_eq!(
                should_inject_general_wrap_up_nudge(kind, 7, 10),
                Some(WrapUpLevel::FinalCritical)
            );

            // Below minimum threshold (< 8) -> suppressed
            assert_eq!(should_inject_general_wrap_up_nudge(kind, 3, 6), None);
        }

        // Review (uses dedicated [Triad wrap-up]) & Compact -> excluded
        assert_eq!(
            should_inject_general_wrap_up_nudge(SessionKind::Review, 21, 24),
            None
        );
        assert_eq!(
            should_inject_general_wrap_up_nudge(SessionKind::Compact, 10, 12),
            None
        );
    }

    #[test]
    fn premature_transitional_stop_catches_stubs_without_blocking_real_answers() {
        // Positive cases: Chinese and English transitional announcements
        assert!(looks_like_premature_transitional_stop(
            "我先去查看相关配置文件并运行测试："
        ));
        assert!(looks_like_premature_transitional_stop(
            "好的，我先检查一下服务端日志..."
        ));
        assert!(looks_like_premature_transitional_stop(
            "接下来我将修改这个接口并补充单测"
        ));
        assert!(looks_like_premature_transitional_stop(
            "Let me inspect the runtime loop and run cargo test:"
        ));
        assert!(looks_like_premature_transitional_stop(
            "I'll now check the database schema and fix the migration."
        ));

        // Negative cases: completed summaries, questions, code blocks, direct short answers
        assert!(!looks_like_premature_transitional_stop(""));
        assert!(!looks_like_premature_transitional_stop(
            "已完成修复，单测全部通过。"
        ));
        assert!(!looks_like_premature_transitional_stop(
            "Summary: updated doc_vault.rs and verified tests pass."
        ));
        assert!(!looks_like_premature_transitional_stop(
            "我先确认一下，是否需要重启线上服务？"
        ));
        assert!(!looks_like_premature_transitional_stop(
            "Let me know if you want to deploy now?"
        ));
        assert!(!looks_like_premature_transitional_stop(
            "我先贴出片段：\n```rust\nfn main() {}\n```"
        ));
        assert!(!looks_like_premature_transitional_stop("收到。"));
        assert!(!looks_like_premature_transitional_stop("OK, all tests pass."));
    }
}
