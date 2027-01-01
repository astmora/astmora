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
    pub(super) verify_before_done_nudged: &'a mut bool,
    pub(super) plugin_finish_nudges: &'a mut HashMap<String, u8>,
    pub(super) unverified_code_edits: &'a mut Vec<String>,
    pub(super) unresolved_diag_files: &'a mut Vec<String>,
    pub(super) round_budget_warned: &'a mut bool,
    pub(super) wall_budget_warned: &'a mut bool,
    pub(super) turn_started_at: std::time::Instant,
    pub(super) wall_budget_secs: Option<u64>,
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
    pub(super) allowed_tools: &'a HashSet<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WrapUpLevel {
    Soft85Percent,
    FinalCritical,
}

/// Pure predicate for the 78% wall-clock budget wrap-up warning on Background / Fork turns
/// so long-running tasks persist work and submit `directive_report` / `branch_merge` cleanly
/// instead of getting hard-killed with `timed_out` mid-flight.
pub(super) fn should_inject_wall_budget_warning(
    elapsed_secs: u64,
    wall_budget_secs: Option<u64>,
    already_warned: bool,
) -> Option<u64> {
    if already_warned {
        return None;
    }
    let budget = wall_budget_secs?;
    if budget < 60 {
        return None;
    }
    let threshold = (budget * 78) / 100;
    if elapsed_secs >= threshold {
        Some(budget.saturating_sub(elapsed_secs))
    } else {
        None
    }
}

/// Pure predicate for the 85% soft round budget convergence warning.
/// Returns true at most once per turn when `max_rounds >= 8` and `round`
/// has reached the 85% threshold (`round >= (max_rounds * 85) / 100`).
pub(super) fn should_inject_round_budget_warning(
    round: usize,
    max_rounds: usize,
    already_warned: bool,
) -> bool {
    !already_warned && max_rounds >= 8 && round >= (max_rounds * 85) / 100
}

/// Decides whether to inject a general wrap-up nudge for non-Triad, non-compact sessions
/// approaching `max_tool_rounds`. Gives two escalating checkpoints: an early ~85% soft
/// convergence warning (guarded by `already_warned` so skipped boundary rounds still catch
/// up and the warning fires at most once per turn) and a final warning with 2 tool rounds
/// remaining.
pub(super) fn should_inject_general_wrap_up_nudge(
    kind: SessionKind,
    round: usize,
    max_tool_rounds: usize,
    already_warned: bool,
) -> Option<WrapUpLevel> {
    if matches!(kind, SessionKind::Review | SessionKind::Compact) || max_tool_rounds < 8 {
        return None;
    }
    let final_round = max_tool_rounds.saturating_sub(3);
    if round == final_round {
        Some(WrapUpLevel::FinalCritical)
    } else if round < final_round
        && should_inject_round_budget_warning(
            round.saturating_add(1),
            max_tool_rounds,
            already_warned,
        )
    {
        Some(WrapUpLevel::Soft85Percent)
    } else {
        None
    }
}

fn has_delivery_list_or_heading_structure(trimmed: &str) -> bool {
    trimmed.lines().any(|line| {
        let s = line.trim_start();
        if s.starts_with("- ")
            || s.starts_with("* ")
            || s.starts_with("• ")
            || s.starts_with("# ")
            || s.starts_with("## ")
            || s.starts_with("### ")
            || s.starts_with("| ")
        {
            return true;
        }
        let bytes = s.as_bytes();
        let digit_count = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        digit_count > 0
            && digit_count <= 3
            && bytes
                .get(digit_count)
                .is_some_and(|&b| b == b'.' || b == b')')
            && bytes.get(digit_count + 1) == Some(&b' ')
    })
}

/// Pure predicate detecting short unfinished transitional fragments where the model
/// announces a next inspection/read/check step without emitting `tool_calls` or
/// delivering a final result (e.g. `现在读 ChatScrollPolicy.kt：`, `现在我来检查...`,
/// `Let me check:`). Conservative by design so short answers (`5`, `好的`, `已完成`),
/// clarifying questions, code blocks, and list deliverables never trigger a nudge.
pub(super) fn is_premature_transition_fragment(text: &str) -> bool {
    let trimmed = text.trim();
    let char_len = trimmed.chars().count();
    if trimmed.is_empty() || char_len > 160 {
        return false;
    }
    if trimmed.contains("```")
        || trimmed.contains('?')
        || trimmed.contains('？')
        || trimmed.contains("\n\n")
        || has_delivery_list_or_heading_structure(trimmed)
    {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    const TERMINAL_OR_QUESTION_INDICATORS: &[&str] = &[
        "已完成",
        "已修复",
        "已解决",
        "已处理",
        "已验证",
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

    let ends_with_colon = trimmed.ends_with(':') || trimmed.ends_with('：');
    if ends_with_colon
        && char_len >= 4
        && !matches!(lower.as_str(), "http:" | "https:" | "file:" | "ftp:")
    {
        return true;
    }

    let ends_with_ellipsis = trimmed.ends_with("...") || trimmed.ends_with('…');
    if ends_with_ellipsis {
        const ACTION_WORDS: &[&str] = &[
            "我先",
            "我去",
            "我来",
            "接下来",
            "下面我",
            "现在我",
            "现在读",
            "现在看",
            "现在查",
            "让我",
            "准备",
            "开始",
            "继续",
            "先看",
            "先查",
            "先读",
            "检查",
            "查看",
            "修改",
            "修复",
            "运行",
            "执行",
            "测试",
            "读取",
            "读一下",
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

    if char_len <= 120 {
        const TRANSITION_PREFIXES: &[&str] = &[
            "现在我来检查",
            "现在我来看",
            "现在我来",
            "现在我先",
            "现在开始",
            "现在读",
            "现在去读",
            "现在查看",
            "现在检查",
            "接下来我来看",
            "接下来我来",
            "接下来我",
            "接下来读",
            "接下来检查",
            "接下来查看",
            "我先去",
            "我先看",
            "我先查",
            "我先读",
            "我来检查",
            "我来看一下",
            "我来读",
            "下面我先",
            "下面我将",
            "下面我来",
            "让我先",
            "让我检查",
            "让我查看",
            "让我读",
            "让我看",
            "好的，我先",
            "好的, 我先",
            "好，我先",
            "收到，我先",
            "let me check",
            "let me inspect",
            "let me read",
            "let me look",
            "let me run",
            "let me open",
            "let me search",
            "let me grep",
            "let me verify",
            "let me test",
            "let me edit",
            "let me fix",
            "let me trace",
            "let me examine",
            "i'll now ",
            "i will now ",
            "now let me ",
            "next, i will ",
            "next i'll ",
            "next i will ",
        ];
        if TRANSITION_PREFIXES.iter().any(|p| lower.starts_with(p)) {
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
            .is_some_and(|u| u.completion_tokens >= state.max_output_tokens.saturating_sub(16))
            && resp.content.trim().len() < 256;
        let completely_empty_stub =
            resp.content.trim().is_empty() && resp.thinking.trim().is_empty();
        let truncated_thinking_stub = (resp.content.trim().is_empty()
            && !resp.thinking.trim().is_empty())
            || hit_output_ceiling
            || (completely_empty_stub && *state.empty_thinking_retries == 0);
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
        );
        if eligible_for_premature_guard
            && *state.premature_stop_nudges < 1
            && state.round + 1 < state.max_tool_rounds
            && is_premature_transition_fragment(&resp.content)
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
        if verify_before_done_guard_enabled()
            && !*state.verify_before_done_nudged
            && (!state.agent.is_hub || state.session.kind == SessionKind::Fork)
            && !state.has_remote_device
            && !crate::runtime::steering::is_non_coding_walkthrough_category(&state.agent.category)
            && matches!(
                state.session.kind,
                SessionKind::Main | SessionKind::Fork | SessionKind::Background
            )
            && state.round + 2 < state.max_tool_rounds
        {
            let nudge_opt = if !state.unresolved_diag_files.is_empty()
                && (state.allowed_tools.contains("edit") || state.allowed_tools.contains("write"))
            {
                Some(format!(
                    "[System verify] Unresolved AST/LSP error diagnostics were reported on edited file(s) ({}). Fix all reported syntax/type errors and re-run the relevant build/test command via `bash` before giving your final answer.",
                    state.unresolved_diag_files.join(", ")
                ))
            } else if !state.unverified_code_edits.is_empty()
                && state.allowed_tools.contains("bash")
                && workspace_has_build_or_test_manifest(state.base_cwd)
            {
                Some(format!(
                    "[System verify] You modified source file(s) ({}) since your last verification command. Run the relevant build/test command via `bash` to verify your changes compile and pass before concluding.",
                    state.unverified_code_edits.join(", ")
                ))
            } else {
                None
            };
            if let Some(nudge_msg) = nudge_opt {
                *state.verify_before_done_nudged = true;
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
        if !matches!(
            state.session.kind,
            SessionKind::Compact | SessionKind::Review
        ) && state.round + 2 < state.max_tool_rounds
        {
            if let Some(plugin_nudge) = self
                .evaluate_plugin_before_finish_hooks(
                    &crate::runtime::plugin_hooks::PluginBeforeFinishContext {
                        agent: state.agent,
                        session_id: &state.session.id,
                        base_cwd: state.base_cwd,
                        round: state.round,
                        max_tool_rounds: state.max_tool_rounds,
                        unverified_code_edits: state.unverified_code_edits,
                        unresolved_diag_files: state.unresolved_diag_files,
                        assistant_content: &resp.content,
                    },
                    state.plugin_finish_nudges,
                )
                .await
            {
                let nudge_time = Utc::now();
                let nudge_seq = self.archive.append(&NewHistoryEntry {
                    agent_id: &state.agent.id,
                    session_id: &state.session.id,
                    session_kind: state.session.kind,
                    role: MessageRole::User,
                    content: &plugin_nudge,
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
                            content: plugin_nudge,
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
                            Some(state.allowed_tools),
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
                    // Merge adjacent `ReadOnlySpeculative` and `ParallelBatch` calls (e.g.
                    // interleaved `[read, bash(git diff), grep, bash(git log)]`) into a single
                    // concurrent `join_all` batch; only `ExclusiveSerial` acts as a barrier.
                    let start = idx;
                    let mut batch_classes: Vec<ToolSafetyClass> = Vec::new();
                    while idx < resp.tool_calls.len() {
                        let c = self.classify_call_safety(
                            &resp.tool_calls[idx].name,
                            &resp.tool_calls[idx].arguments,
                        );
                        if c == ToolSafetyClass::ExclusiveSerial {
                            break;
                        }
                        batch_classes.push(c);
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
                        .zip(batch_classes.iter())
                        .map(|(call, call_class)| {
                            if *call_class == ToolSafetyClass::ParallelBatch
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
                    let allowed_ref = state.allowed_tools;
                    let futs = slice.iter().enumerate().map(|(batch_pos, call)| {
                        let pre_exec = if batch_classes[batch_pos]
                            == ToolSafetyClass::ReadOnlySpeculative
                        {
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
                                    Box::pin(self.dispatch_tool_with_lsp(
                                        agent_ref,
                                        sess_ref,
                                        call,
                                        cwd_ref,
                                        ev_clone,
                                        &mut c_rx,
                                        fork_depth,
                                        trace_ref,
                                        false,
                                        &[],
                                        Some(allowed_ref),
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
                } else {
                    track_verify_before_done_state(
                        &call.name,
                        &call.arguments,
                        &out,
                        state.unverified_code_edits,
                        state.unresolved_diag_files,
                    );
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

        if let Some(level) = should_inject_general_wrap_up_nudge(
            state.session.kind,
            state.round,
            state.max_tool_rounds,
            *state.round_budget_warned,
        ) {
            *state.round_budget_warned = true;
            let remaining = state.max_tool_rounds.saturating_sub(state.round + 1);
            let wrap_nudge = match level {
                WrapUpLevel::Soft85Percent => format!(
                    "[System wrap-up] You have used ~85% of your tool round budget ({remaining} tool round(s) remaining out of {}). Stop new exploratory reads immediately, complete essential edits/verifications, and output your concise, evidence-backed final conclusion / delivery report.",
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

        if state.allowed_tools.contains("read") || state.allowed_tools.contains("grep") {
            if let Some(serial_nudge) = state
                .friction
                .evaluate_serial_bash_nudge(&state.agent.effective_category())
            {
                let nudge_time = Utc::now();
                let nudge_seq = self.archive.append(&NewHistoryEntry {
                    agent_id: &state.agent.id,
                    session_id: &state.session.id,
                    session_kind: state.session.kind,
                    role: MessageRole::User,
                    content: serial_nudge,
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
                            content: serial_nudge.to_owned(),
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

        if let Some(remaining_secs) = should_inject_wall_budget_warning(
            state.turn_started_at.elapsed().as_secs(),
            state.wall_budget_secs,
            *state.wall_budget_warned,
        ) {
            *state.wall_budget_warned = true;
            let wall_nudge = format!(
                "[System wrap-up] Wall-clock time budget is ~78% elapsed (~{remaining_secs}s left before timeout). STOP new exploratory work immediately, persist finished artifacts/findings, and submit your final `directive_report` / `branch_merge` / concise verified summary NOW so completed progress is not lost to timeout."
            );
            let nudge_time = Utc::now();
            let nudge_seq = self.archive.append(&NewHistoryEntry {
                agent_id: &state.agent.id,
                session_id: &state.session.id,
                session_kind: state.session.kind,
                role: MessageRole::User,
                content: &wall_nudge,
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
                        content: wall_nudge,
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

fn verify_before_done_guard_enabled() -> bool {
    std::env::var("ASTMORA_VERIFY_BEFORE_DONE")
        .ok()
        .map(|v| {
            !matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "no"
            )
        })
        .unwrap_or(true)
}

fn workspace_has_build_or_test_manifest(dir: &Path) -> bool {
    const MANIFESTS: &[&str] = &[
        "Cargo.toml",
        "package.json",
        "pyproject.toml",
        "pytest.ini",
        "setup.py",
        "go.mod",
        "pom.xml",
        "build.gradle",
        "build.gradle.kts",
        "Makefile",
        "CMakeLists.txt",
    ];
    fn check_depth(cur: &Path, depth: usize) -> bool {
        if MANIFESTS.iter().any(|m| cur.join(m).is_file()) {
            return true;
        }
        if depth == 0 {
            return false;
        }
        let Ok(entries) = std::fs::read_dir(cur) else {
            return false;
        };
        for entry in entries.flatten().take(40) {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if matches!(
                s.as_ref(),
                ".git" | "node_modules" | "target" | "dist" | "build" | ".venv" | "_ai"
            ) {
                continue;
            }
            if check_depth(&p, depth - 1) {
                return true;
            }
        }
        false
    }
    check_depth(dir, 2)
}

fn is_source_code_path(raw: &str) -> bool {
    let ext = Path::new(raw)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "rs" | "ts"
            | "tsx"
            | "mts"
            | "cts"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "vue"
            | "svelte"
            | "sql"
            | "py"
            | "go"
            | "java"
            | "kt"
            | "kts"
            | "c"
            | "h"
            | "cc"
            | "cpp"
            | "cxx"
            | "hpp"
            | "hh"
    )
}

fn track_verify_before_done_state(
    tool_name: &str,
    arguments: &Value,
    out: &ToolExecutionOutput,
    unverified_code_edits: &mut Vec<String>,
    unresolved_diag_files: &mut Vec<String>,
) {
    match tool_name {
        "write" | "edit" | "apply_patch" => {
            let mut touched: Vec<&str> = Vec::new();
            if let Some(p) = out.tool_path.as_deref() {
                touched.push(p);
            }
            for p in &out.tool_paths {
                if !touched.contains(&p.as_str()) {
                    touched.push(p.as_str());
                }
            }
            let has_error_diag = serde_json::from_str::<Value>(&out.content)
                .ok()
                .and_then(|v| v.get("diagnostics").and_then(Value::as_array).cloned())
                .is_some_and(|arr| {
                    arr.iter().any(|d| {
                        d.get("severity")
                            .and_then(Value::as_str)
                            .is_some_and(|s| s.eq_ignore_ascii_case("error"))
                    })
                });

            for p in touched {
                if !is_source_code_path(p) {
                    continue;
                }
                let short = Path::new(p)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(p)
                    .to_owned();
                if !unverified_code_edits.contains(&short) {
                    unverified_code_edits.push(short.clone());
                }
                if has_error_diag {
                    if !unresolved_diag_files.contains(&short) {
                        unresolved_diag_files.push(short);
                    }
                } else {
                    unresolved_diag_files.retain(|x| x != &short);
                }
            }
        }
        "sandbox_verify" => {
            unverified_code_edits.clear();
            unresolved_diag_files.clear();
        }
        "bash" => {
            let is_readonly = arguments
                .get("command")
                .and_then(Value::as_str)
                .is_some_and(super::super::security::is_strictly_readonly_shell_command);
            // Any successful non-trivial command (tests, builds, typechecks, linters) clears
            // the pending unverified-edit marker; pure `ls`/`cat`/`pwd` does not count as verification.
            if !is_readonly {
                unverified_code_edits.clear();
                unresolved_diag_files.clear();
            }
        }
        "symbols" => {
            if arguments
                .get("action")
                .and_then(Value::as_str)
                .is_some_and(|a| matches!(a.trim().to_ascii_lowercase().as_str(), "diagnostics" | "diag" | "check"))
            {
                let has_errs = serde_json::from_str::<Value>(&out.content)
                    .ok()
                    .and_then(|v| v.get("error_count").and_then(Value::as_u64))
                    .unwrap_or(0)
                    > 0;
                if !has_errs {
                    unresolved_diag_files.clear();
                }
            }
        }
        "codemode" => {
            for p in &out.tool_paths {
                if is_source_code_path(p) {
                    let short = Path::new(p)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(p)
                        .to_owned();
                    if !unverified_code_edits.contains(&short) {
                        unverified_code_edits.push(short);
                    }
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{
        is_premature_transition_fragment, is_source_code_path,
        should_inject_general_wrap_up_nudge, should_inject_round_budget_warning,
        workspace_has_build_or_test_manifest, WrapUpLevel,
    };
    use crate::domain::SessionKind;

    #[test]
    fn monorepo_manifest_and_vue_sql_source_detection_work() {
        assert!(is_source_code_path("src/views/spu/index.vue"));
        assert!(is_source_code_path("db/migration/V370__dept.sql"));
        assert!(!is_source_code_path("README.md"));

        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("myo-frontend/myo-admin-vue");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("package.json"), "{}").unwrap();
        assert!(workspace_has_build_or_test_manifest(dir.path()));
    }

    #[test]
    fn round_budget_warning_threshold_and_single_fire_guard() {
        // Below minimum threshold (< 8) -> never fires
        assert!(!should_inject_round_budget_warning(6, 7, false));
        assert!(!should_inject_round_budget_warning(7, 7, false));

        // max_rounds = 128 -> threshold = (128 * 85) / 100 = 108
        assert!(!should_inject_round_budget_warning(107, 128, false));
        assert!(should_inject_round_budget_warning(108, 128, false));
        assert!(should_inject_round_budget_warning(115, 128, false));
        // Already warned -> strictly suppressed
        assert!(!should_inject_round_budget_warning(108, 128, true));
        assert!(!should_inject_round_budget_warning(120, 128, true));

        // max_rounds = 8 -> threshold = (8 * 85) / 100 = 6
        assert!(!should_inject_round_budget_warning(5, 8, false));
        assert!(should_inject_round_budget_warning(6, 8, false));
        assert!(!should_inject_round_budget_warning(6, 8, true));
    }

    #[test]
    fn general_wrap_up_nudge_fires_at_85_percent_once_and_catches_up_skipped_boundary() {
        for kind in [SessionKind::Fork, SessionKind::Background, SessionKind::Main] {
            // max_tool_rounds = 128 -> soft threshold at round 107 (round+1 = 108), final_round = 125
            assert_eq!(
                should_inject_general_wrap_up_nudge(kind, 106, 128, false),
                None
            );
            assert_eq!(
                should_inject_general_wrap_up_nudge(kind, 107, 128, false),
                Some(WrapUpLevel::Soft85Percent)
            );
            // Once warned, subsequent pre-final rounds do not re-fire soft warning
            assert_eq!(
                should_inject_general_wrap_up_nudge(kind, 108, 128, true),
                None
            );
            // If exact boundary round 107 was skipped (e.g. continuation round), round 108 catches up
            assert_eq!(
                should_inject_general_wrap_up_nudge(kind, 108, 128, false),
                Some(WrapUpLevel::Soft85Percent)
            );
            assert_eq!(
                should_inject_general_wrap_up_nudge(kind, 124, 128, true),
                None
            );
            assert_eq!(
                should_inject_general_wrap_up_nudge(kind, 125, 128, true),
                Some(WrapUpLevel::FinalCritical)
            );

            // max_tool_rounds = 24 -> soft at round 19 (round+1 = 20), final_round = 21
            assert_eq!(
                should_inject_general_wrap_up_nudge(kind, 19, 24, false),
                Some(WrapUpLevel::Soft85Percent)
            );
            assert_eq!(
                should_inject_general_wrap_up_nudge(kind, 21, 24, true),
                Some(WrapUpLevel::FinalCritical)
            );

            // max_tool_rounds = 10 -> round 7 == final_round -> FinalCritical wins
            assert_eq!(
                should_inject_general_wrap_up_nudge(kind, 7, 10, false),
                Some(WrapUpLevel::FinalCritical)
            );

            // Below minimum threshold (< 8) -> suppressed
            assert_eq!(
                should_inject_general_wrap_up_nudge(kind, 3, 6, false),
                None
            );
        }

        // Review (uses dedicated [Triad wrap-up]) & Compact -> excluded
        assert_eq!(
            should_inject_general_wrap_up_nudge(SessionKind::Review, 21, 24, false),
            None
        );
        assert_eq!(
            should_inject_general_wrap_up_nudge(SessionKind::Compact, 10, 12, false),
            None
        );
    }

    #[test]
    fn premature_transition_fragment_catches_stubs_without_blocking_real_answers() {
        // Positive cases: exact #74 incident + Chinese/English transitional fragments
        assert!(is_premature_transition_fragment(
            "现在读 ChatScrollPolicy.kt："
        ));
        assert!(is_premature_transition_fragment(
            "现在我来检查一下服务端配置"
        ));
        assert!(is_premature_transition_fragment(
            "接下来我来看 autonomy.rs"
        ));
        assert!(is_premature_transition_fragment(
            "Let me check the runtime loop"
        ));
        assert!(is_premature_transition_fragment(
            "我先去查看相关配置文件并运行测试："
        ));
        assert!(is_premature_transition_fragment(
            "好的，我先检查一下服务端日志..."
        ));
        assert!(is_premature_transition_fragment(
            "接下来我将修改这个接口并补充单测"
        ));
        assert!(is_premature_transition_fragment(
            "Let me inspect the runtime loop and run cargo test:"
        ));
        assert!(is_premature_transition_fragment(
            "I'll now check the database schema and fix the migration."
        ));

        // Negative cases: normal short answers, completed summaries, questions, code/lists
        assert!(!is_premature_transition_fragment(""));
        assert!(!is_premature_transition_fragment("5"));
        assert!(!is_premature_transition_fragment("好的"));
        assert!(!is_premature_transition_fragment("已完成"));
        assert!(!is_premature_transition_fragment("收到。"));
        assert!(!is_premature_transition_fragment("OK, all tests pass."));
        assert!(!is_premature_transition_fragment(
            "已完成修复，单测全部通过。"
        ));
        assert!(!is_premature_transition_fragment(
            "Summary: updated doc_vault.rs and verified tests pass."
        ));
        assert!(!is_premature_transition_fragment(
            "Let me know if you need anything else."
        ));
        assert!(!is_premature_transition_fragment(
            "我先确认一下，是否需要重启线上服务？"
        ));
        assert!(!is_premature_transition_fragment(
            "Let me know if you want to deploy now?"
        ));
        assert!(!is_premature_transition_fragment(
            "我先贴出片段：\n```rust\nfn main() {}\n```"
        ));
        assert!(!is_premature_transition_fragment(
            "本次修改清单：\n- round_batch.rs\n- autonomy.rs"
        ));
        assert!(!is_premature_transition_fragment(
            "检查结果：\n1. 配置正常\n2. 服务健康"
        ));
        assert!(!is_premature_transition_fragment("嗯..."));
        assert!(!is_premature_transition_fragment("http:"));
        // Over 160 chars -> not treated as short transitional fragment
        let long_text = format!("现在我来检查{}：", "a".repeat(165));
        assert!(!is_premature_transition_fragment(&long_text));
    }

    #[test]
    fn wall_budget_warning_fires_once_at_78_percent_threshold() {
        use super::should_inject_wall_budget_warning;
        assert_eq!(should_inject_wall_budget_warning(200, Some(300), false), None);
        // 78% of 300s = 234s -> fires with 66s remaining
        assert_eq!(
            should_inject_wall_budget_warning(234, Some(300), false),
            Some(66)
        );
        // Never fires a second time
        assert_eq!(should_inject_wall_budget_warning(250, Some(300), true), None);
        // Main turns (None) or tiny budgets (<60s) never fire
        assert_eq!(should_inject_wall_budget_warning(500, None, false), None);
        assert_eq!(should_inject_wall_budget_warning(40, Some(45), false), None);
    }
}
