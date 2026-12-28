use super::*;

impl Runtime {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::runtime) async fn dispatch_tool(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        call: &ToolCall,
        base_cwd: &Path,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
        fork_depth: usize,
        collab_trace: &CollabTrace,
    ) -> ToolExecutionOutput {
        self.dispatch_tool_with_lsp(
            agent,
            session,
            call,
            base_cwd,
            events,
            cancel_rx,
            fork_depth,
            collab_trace,
            false,
            &[],
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn dispatch_tool_with_lsp(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        call: &ToolCall,
        base_cwd: &Path,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
        fork_depth: usize,
        collab_trace: &CollabTrace,
        defer_lsp: bool,
        extra_lsp_paths: &[PathBuf],
        allowed_tools: Option<&HashSet<String>>,
    ) -> ToolExecutionOutput {
        if let Some(allowed) = allowed_tools {
            if !allowed.contains(&call.name) {
                let workspace_device = crate::domain::agent::normalize_device_id(
                    agent
                        .device_id
                        .as_deref()
                        .or(session.target_device.as_deref()),
                );
                if workspace_device.is_some() {
                    if call.name == "symbols" {
                        return ToolExecutionOutput::err(
                            "`symbols` is only available on the local host workspace; use `grep`, `read`, or `bash` on the bound remote device instead.",
                        );
                    }
                    if call.name == "pty" {
                        return ToolExecutionOutput::err(
                            "`pty` is only available on the local host; use `bash` to run commands on the bound remote device instead.",
                        );
                    }
                }
                return ToolExecutionOutput::err(format!(
                    "tool `{}` is not allowed for this session role/mode",
                    call.name
                ));
            }
        }
        let tool_ctx = ToolContext {
            agent: agent.clone(),
            session_id: session.id.clone(),
            session_kind: session.kind,
            base_cwd: base_cwd.to_path_buf(),
            workspace_root: self.workspace_root.clone(),
            origin_device: self.get_session_origin_device(&agent.id, &session.id),
        };
        let mut before_review_decision = "none".to_owned();
        let effective_args = match self
            .extensions
            .run_before_tool_hooks(&tool_ctx, &call.name, &call.arguments)
            .await
        {
            ToolHookDecision::Allow(args) => args,
            ToolHookDecision::AskApproval(prompt) => {
                match self
                    .run_review_flow(agent, session, &call.name, *prompt, &events, cancel_rx)
                    .await
                {
                    Ok(outcome) => {
                        before_review_decision = outcome.decision_label;
                        outcome.effective_args
                    }
                    Err(reason) => {
                        let denied = ToolExecutionOutput::err(reason);
                        return self
                            .extensions
                            .run_after_tool_hooks(&tool_ctx, &call.name, &call.arguments, denied)
                            .await;
                    }
                }
            }
            ToolHookDecision::Deny(reason) => {
                let denied = ToolExecutionOutput::err(reason);
                return self
                    .extensions
                    .run_after_tool_hooks(&tool_ctx, &call.name, &call.arguments, denied)
                    .await;
            }
        };

        let effective_args = match self
            .evaluate_plugin_before_hooks(&tool_ctx, &call.name, &effective_args)
            .await
        {
            PluginBeforeOutcome::Allow {
                args,
                audit_decision,
            } => {
                if before_review_decision == "none" && audit_decision != "none" {
                    before_review_decision = audit_decision;
                }
                args
            }
            PluginBeforeOutcome::AskApproval(prompt) => {
                match self
                    .run_review_flow(agent, session, &call.name, *prompt, &events, cancel_rx)
                    .await
                {
                    Ok(outcome) => {
                        before_review_decision = outcome.decision_label;
                        outcome.effective_args
                    }
                    Err(reason) => {
                        let denied = ToolExecutionOutput::err(reason);
                        return self
                            .extensions
                            .run_after_tool_hooks(&tool_ctx, &call.name, &effective_args, denied)
                            .await;
                    }
                }
            }
            PluginBeforeOutcome::Deny(reason) => {
                let denied = ToolExecutionOutput::err(reason);
                return self
                    .extensions
                    .run_after_tool_hooks(&tool_ctx, &call.name, &effective_args, denied)
                    .await;
            }
        };

        // Kernel Attention Hard Gate: require non-empty `current_focus` before running work/mutation tools.
        // Lean task windows (`chat-*`) auto-manage focus silently unless unpopped LIFO items apply.
        let is_lean_task =
            crate::runtime::context::is_lean_surface_window(agent, session, self.tool_surface())
                && session.kind == SessionKind::Main;
        if self.strict_attention_gate()
            && !self.is_attention_gate_exempt(agent, session)
            && !is_lean_task
            && !matches!(session.kind, SessionKind::Compact | SessionKind::Review)
            && tool_requires_window_focus(&call.name, &effective_args)
        {
            let has_focus = self
                .board
                .get_attention(&agent.id, &session.id)
                .map(|a| a.current_focus.is_some())
                .unwrap_or(false);
            if !has_focus {
                let denied = ToolExecutionOutput::err(format!(
                    "[Attention Gate] 调用干活工具 `{}` 前必须先设置本窗口当前焦点（正在做什么）。请先调用 `window_attention(action=\"focus\", title=\"...\")` 声明当前任务后再执行。",
                    call.name
                ));
                return self
                    .extensions
                    .run_after_tool_hooks(&tool_ctx, &call.name, &effective_args, denied)
                    .await;
            }
        }

        let bash_sandbox = match self
            .enforce_security_policy(
                agent,
                session,
                &call.name,
                &effective_args,
                base_cwd,
                &events,
                cancel_rx,
            )
            .await
        {
            Ok(sb) => sb,
            Err(reason) => {
                let denied = ToolExecutionOutput::err(reason);
                return self
                    .extensions
                    .run_after_tool_hooks(&tool_ctx, &call.name, &effective_args, denied)
                    .await;
            }
        };

        let out = self
            .dispatch_tool_inner(
                agent,
                session,
                &call.id,
                &call.name,
                &effective_args,
                &tool_ctx,
                base_cwd,
                bash_sandbox,
                events.clone(),
                cancel_rx,
                fork_depth,
                collab_trace,
                defer_lsp,
                extra_lsp_paths,
                allowed_tools,
            )
            .await;

        let out = self
            .evaluate_plugin_after_hooks(
                &tool_ctx,
                session,
                &call.name,
                &effective_args,
                out,
                &before_review_decision,
                &events,
                cancel_rx,
            )
            .await;

        self.extensions
            .run_after_tool_hooks(&tool_ctx, &call.name, &effective_args, out)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn dispatch_tool_inner(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        call_id: &str,
        tool_name: &str,
        args: &Value,
        tool_ctx: &ToolContext,
        base_cwd: &Path,
        bash_sandbox: Option<SandboxConfig>,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
        fork_depth: usize,
        collab_trace: &CollabTrace,
        defer_lsp: bool,
        extra_lsp_paths: &[PathBuf],
        allowed_tools: Option<&HashSet<String>>,
    ) -> ToolExecutionOutput {
        if !args.is_object() {
            return ToolExecutionOutput::err(format!(
                "tool `{tool_name}` arguments JSON was truncated or malformed (not a JSON object; likely hit max_output_tokens mid-call). Split large writes into smaller files/modules or append incrementally via `edit`/`bash`."
            ));
        }
        // P2P Device Hands: when the agent (or legacy session) is bound to a peer device,
        // transparently route workspace file & shell tools to that device over Astmora Mesh / P2P
        // while keeping memory, board, orchestration, and capability tools local.
        let workspace_device = crate::domain::agent::normalize_device_id(
            agent
                .device_id
                .as_deref()
                .or(session.target_device.as_deref()),
        );
        if let Some(device_id) = workspace_device {
            if tool_name == "symbols" {
                return ToolExecutionOutput::err(
                    "`symbols` is only available on the local host workspace; use `grep`, `read`, or `bash` on the bound remote device instead.",
                );
            }
            if tool_name == "pty" {
                return ToolExecutionOutput::err(
                    "`pty` is only available on the local host; use `bash` to run commands on the bound remote device instead.",
                );
            }
            if matches!(
                tool_name,
                "read" | "glob" | "grep" | "write" | "edit" | "apply_patch" | "bash"
            ) {
                return match self.extensions.remote_workspace_executor() {
                    Some(exec) => exec.execute(&device_id, tool_ctx, tool_name, args).await,
                    None => ToolExecutionOutput::err(format!(
                        "agent is bound to device '{device_id}', but no remote workspace executor is configured"
                    )),
                };
            }
        }
        if let Some(local_out) = self
            .execute_local_workspace_tool_with_lsp(
                agent,
                session,
                Some(call_id),
                tool_name,
                args,
                base_cwd,
                bash_sandbox.clone(),
                &events,
                cancel_rx,
                defer_lsp,
                extra_lsp_paths,
            )
            .await
        {
            return local_out;
        }
        match tool_name {
            "symbols" => {
                execute_symbols_with_lsp(
                    args,
                    base_cwd,
                    &self.workspace_root,
                    bash_sandbox.as_ref(),
                    Some(&self.lsp),
                    cancel_rx,
                )
                .await
            }
            "codemode" => {
                self.exec_codemode(
                    agent,
                    session,
                    call_id,
                    args,
                    base_cwd,
                    events,
                    cancel_rx,
                    fork_depth,
                    collab_trace,
                    allowed_tools,
                )
                .await
            }
            "web_search" => {
                let ctx = crate::runtime::web::WebRuntimeContext {
                    db_path: Some(self.agents.paths().db_path().to_path_buf()),
                };
                match crate::runtime::web::execute_web_search(args, &ctx, Some(cancel_rx)).await {
                    Ok(out) => ToolExecutionOutput::ok_json(
                        serde_json::to_value(out).unwrap_or_else(|_| json!({ "ok": true })),
                    ),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "web_fetch" => {
                let ctx = crate::runtime::web::WebRuntimeContext {
                    db_path: Some(self.agents.paths().db_path().to_path_buf()),
                };
                match crate::runtime::web::execute_web_fetch(args, &ctx, Some(cancel_rx)).await {
                    Ok(out) => ToolExecutionOutput::ok_json(
                        serde_json::to_value(out).unwrap_or_else(|_| json!({ "ok": true })),
                    ),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "pty" => {
                let pty_action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                if matches!(pty_action.as_str(), "start" | "open") {
                    let cmd_preview = args
                        .get("command")
                        .and_then(Value::as_str)
                        .unwrap_or("bash")
                        .trim();
                    match self
                        .prepare_process_credentials(
                            agent,
                            session,
                            args,
                            "pty_inject",
                            cmd_preview,
                            &events,
                            cancel_rx,
                        )
                        .await
                    {
                        Ok(Some(prepared)) => {
                            self.ptys
                                .execute_with_credentials(
                                    &agent.id,
                                    &session.id,
                                    args,
                                    base_cwd,
                                    bash_sandbox.as_ref(),
                                    &prepared.env,
                                    prepared.redactions,
                                    prepared.temp_files,
                                    cancel_rx,
                                )
                                .await
                        }
                        Ok(None) => {
                            self.ptys
                                .execute(
                                    &agent.id,
                                    &session.id,
                                    args,
                                    base_cwd,
                                    bash_sandbox.as_ref(),
                                    cancel_rx,
                                )
                                .await
                        }
                        Err(err) => ToolExecutionOutput::err(err),
                    }
                } else {
                    self.ptys
                        .execute(
                            &agent.id,
                            &session.id,
                            args,
                            base_cwd,
                            bash_sandbox.as_ref(),
                            cancel_rx,
                        )
                        .await
                }
            }
            "credential" => {
                self.exec_credential(agent, session, args, &events, cancel_rx)
                    .await
            }
            "memory_recall" => self.exec_memory_recall(agent, &session.id, args).await,
            "memory_write" => self.exec_memory_write(agent, &session.id, args).await,
            "memory_deep_recall" => self.exec_memory_deep_recall(agent, &session.id, args).await,
            "kb_tree" => self.exec_kb_tree(agent, &session.id, args).await,
            "kb_search" => self.exec_kb_search(agent, &session.id, args).await,
            "kb_read_section" => self.exec_kb_read_section(args).await,
            "kb_deep_research" => self.exec_kb_deep_research(agent, &session.id, args).await,
            "activate_tools" => {
                let mut requested: Vec<String> = Vec::new();
                if let Some(arr) = args.get("groups").and_then(Value::as_array) {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            requested.push(s.trim().to_ascii_lowercase());
                        }
                    }
                } else if let Some(single) = args.get("group").and_then(Value::as_str) {
                    requested.push(single.trim().to_ascii_lowercase());
                }
                let network_disabled = self.security_policy().disable_network;
                let valid: Vec<String> = requested
                    .into_iter()
                    .filter(|g| {
                        crate::runtime::tool_defs::OPTIONAL_TOOL_GROUPS.contains(&g.as_str())
                    })
                    .filter(|g| !(network_disabled && matches!(g.as_str(), "web" | "browser")))
                    .collect();
                if valid.is_empty() {
                    if network_disabled {
                        return ToolExecutionOutput::err(
                            "network tool groups (web, browser) are disabled in offline mode; solve using local workspace files and tests",
                        );
                    }
                    return ToolExecutionOutput::err(format!(
                        "no valid tool groups requested; valid groups: {}",
                        crate::runtime::tool_defs::OPTIONAL_TOOL_GROUPS.join(", ")
                    ));
                }
                match self
                    .sessions
                    .activate_tool_groups(&agent.id, &session.id, &valid)
                    .await
                {
                    Ok(updated) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "activated": valid,
                        "all_activated": updated.activated_tool_groups,
                        "note": "Requested tool groups are now active for the next round."
                    })),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "context_trim" => {
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("meter");
                match action {
                    "trim" => {
                        let Some(seq_from) = args.get("seq_from").and_then(Value::as_i64) else {
                            return ToolExecutionOutput::err(
                                "context_trim(action='trim') requires integer 'seq_from'",
                            );
                        };
                        let Some(seq_to) = args.get("seq_to").and_then(Value::as_i64) else {
                            return ToolExecutionOutput::err(
                                "context_trim(action='trim') requires integer 'seq_to'",
                            );
                        };
                        if seq_to < seq_from {
                            return ToolExecutionOutput::err("seq_to must be >= seq_from");
                        }
                        let summary = args
                            .get("summary")
                            .and_then(Value::as_str)
                            .unwrap_or("completed subtask output");
                        match self
                            .sessions
                            .trim_tool_outputs(&agent.id, &session.id, seq_from, seq_to, summary)
                            .await
                        {
                            Ok((trimmed, saved_chars)) => ToolExecutionOutput::ok_json(json!({
                                "ok": true,
                                "trimmed_entries": trimmed,
                                "saved_chars": saved_chars,
                                "seq_range": [seq_from, seq_to],
                            })),
                            Err(e) => ToolExecutionOutput::err(e.to_string()),
                        }
                    }
                    _ => {
                        let est_tokens = session.estimated_tokens();
                        let seq_min = session.entries.first().map(|e| e.seq).unwrap_or(0);
                        let seq_max = session.entries.last().map(|e| e.seq).unwrap_or(0);
                        let mut heavy: Vec<Value> = session
                            .entries
                            .iter()
                            .filter(|e| e.role == MessageRole::Tool && e.content.len() > 400)
                            .map(|e| {
                                json!({
                                    "seq": e.seq,
                                    "tool": e.tool_name.as_deref().unwrap_or("tool"),
                                    "chars": e.content.len(),
                                })
                            })
                            .collect();
                        heavy.sort_by(|a, b| {
                            b.get("chars")
                                .and_then(Value::as_u64)
                                .cmp(&a.get("chars").and_then(Value::as_u64))
                        });
                        heavy.truncate(6);
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "entry_count": session.entries.len(),
                            "estimated_tokens": est_tokens,
                            "seq_range": [seq_min, seq_max],
                            "activated_tool_groups": session.activated_tool_groups,
                            "largest_tool_outputs": heavy,
                        }))
                    }
                }
            }
            "window_attention" => {
                self.exec_window_attention(agent, &session.id, args, events.as_ref())
            }
            "workbench_browser" => {
                self.exec_workbench_browser(agent, &session.id, base_cwd, args, events.as_ref())
            }
            "plan_mode" => {
                self.exec_plan_mode(agent, session, args, base_cwd, events, cancel_rx, collab_trace)
                    .await
            }
            "dag_board" => {
                if args
                    .get("action")
                    .and_then(Value::as_str)
                    .is_some_and(|a| a.trim().eq_ignore_ascii_case("dispatch_wave"))
                {
                    let mut mapped = args.clone();
                    mapped["action"] = Value::String("dispatch".to_owned());
                    self.exec_plan_mode(
                        agent,
                        session,
                        &mapped,
                        base_cwd,
                        events,
                        cancel_rx,
                        collab_trace,
                    )
                    .await
                } else {
                    self.exec_dag_board(agent, session, args, events.as_ref())
                }
            }
            "schedule" => self.exec_schedule(agent, args, events.as_ref()),
            "mcp_call" => self.exec_mcp_call(agent, session, args, cancel_rx).await,
            "session_done" => {
                if self.strict_attention_gate() && !self.is_attention_gate_exempt(agent, session) {
                    if let Ok(att) = self.board.get_attention(&agent.id, &session.id) {
                        if !att.deferred_stack.is_empty() {
                            let stack: Vec<&str> = att
                                .deferred_stack
                                .iter()
                                .rev()
                                .map(|i| i.title.as_str())
                                .collect();
                            return ToolExecutionOutput::err(format!(
                                "[Attention Gate] 结束子窗口前必须先排空挂起栈（LIFO 剩余 {} 项：{}）。请调用 `window_attention(action=\"complete\")` 取出并完成全部中断事项后再调用 `session_done`。",
                                stack.len(),
                                stack.join(" -> ")
                            ));
                        }
                    }
                }
                let summary = args
                    .get("summary")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("completed")
                    .to_owned();
                let _ = self.complete_window_focus(
                    &agent.id,
                    &session.id,
                    Some(&summary),
                    events.as_ref(),
                );
                ToolExecutionOutput {
                    ok: true,
                    content: json!({ "ok": true, "summary": summary }).to_string(),
                    images: Vec::new(),
                    tool_path: None,
                    tool_paths: Vec::new(),
                    fork_done_summary: Some(summary),
                    compact_applied: None,
                    error_code: None,
                    spilled_path: None,
                }
            }
            "branch_merge" if session.kind == SessionKind::Fork => {
                self.exec_branch_merge(agent, session, args, events.as_ref())
                    .await
            }
            "branch_merge" => {
                ToolExecutionOutput::err("branch_merge is only available inside Fork sub-sessions")
            }
            "shared_memory" => self.exec_shared_memory(agent, session, args).await,
            "session_close" => {
                let Some(target_sid) = args
                    .get("session_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                else {
                    return ToolExecutionOutput::err("missing required parameter: session_id");
                };
                let archive_only = args
                    .get("archive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if archive_only {
                    match self.archive_session(&agent.id, target_sid).await {
                        Ok(archived) => {
                            let _ = self.archive.record_event(
                                &agent.id,
                                target_sid,
                                "session_soft_archived",
                                &json!({
                                    "archived_by": session.id,
                                    "archived": archived,
                                }),
                            );
                            ToolExecutionOutput::ok_json(json!({
                                "ok": true,
                                "archived_session_id": target_sid,
                                "archived": archived,
                                "warm_reusable": true,
                            }))
                        }
                        Err(err) => ToolExecutionOutput::err(err.to_string()),
                    }
                } else {
                    match self.close_session(&agent.id, target_sid).await {
                        Ok(cancelled_running) => {
                            let _ = self.archive.record_event(
                                &agent.id,
                                target_sid,
                                "session_closed",
                                &json!({
                                    "closed_by": session.id,
                                    "cancelled_running": cancelled_running,
                                }),
                            );
                            ToolExecutionOutput::ok_json(json!({
                                "ok": true,
                                "closed_session_id": target_sid,
                                "cancelled_running": cancelled_running,
                            }))
                        }
                        Err(err) => ToolExecutionOutput::err(err.to_string()),
                    }
                }
            }
            "session_status" => {
                if let Some(target_sid) = args
                    .get("session_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    match self.get_fork(target_sid) {
                        Some(rec) if rec.agent_id == agent.id || agent.is_hub => {
                            ToolExecutionOutput::ok_json(json!({
                                "ok": true,
                                "fork": rec,
                            }))
                        }
                        _ => {
                            let reusable_hint = self
                                .list_reusable_archived_forks(&agent.id, 30)
                                .await
                                .into_iter()
                                .find(|v| {
                                    v.get("session_id").and_then(Value::as_str) == Some(target_sid)
                                });
                            if let Some(hint) = reusable_hint {
                                ToolExecutionOutput::ok_json(json!({
                                    "ok": true,
                                    "reusable_archived": hint,
                                }))
                            } else {
                                ToolExecutionOutput::err(format!(
                                    "fork session not found: {target_sid}"
                                ))
                            }
                        }
                    }
                } else {
                    let forks = self.list_forks(Some(&agent.id));
                    let include_archived = args
                        .get("include_archived")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize;
                    let archived_reusable = if include_archived {
                        self.list_reusable_archived_forks(&agent.id, limit).await
                    } else {
                        Vec::new()
                    };
                    ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "forks": forks,
                        "archived_reusable": archived_reusable,
                    }))
                }
            }
            "session_open" => {
                if fork_depth >= 1 {
                    return ToolExecutionOutput::err("nested session_open is not allowed");
                }
                Box::pin(self.exec_session_open(
                    agent,
                    session,
                    args,
                    base_cwd,
                    events,
                    cancel_rx,
                    collab_trace,
                ))
                .await
            }
            // Derived-agent star-topology & direct-link collaboration tool
            "collab_send" if !agent.is_hub => {
                Box::pin(self.exec_collab_send(
                    agent,
                    session,
                    args,
                    events.as_ref(),
                    cancel_rx,
                    collab_trace,
                ))
                .await
            }
            // Hub-only meta-capability tools (registry + forge + foundry + orchestrate)
            "capability_registry" if agent.is_hub => {
                Box::pin(self.exec_capability_registry(agent, args, events.as_ref())).await
            }
            "capability_forge" if agent.is_hub => {
                Box::pin(self.exec_capability_forge(agent, args, events.as_ref())).await
            }
            "agent_foundry" if agent.is_hub => {
                Box::pin(self.exec_agent_foundry(agent, args, events.as_ref())).await
            }
            "hub_orchestrate" if agent.is_hub => {
                Box::pin(self.exec_hub_orchestrate(
                    agent,
                    session,
                    args,
                    events.as_ref(),
                    cancel_rx,
                    collab_trace,
                ))
                .await
            }
            // Hub-only system management tools (sessions + tasks + patrol)
            "hub_session_list" if agent.is_hub => {
                let filter = args.get("agent_id").and_then(Value::as_str);
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|n| n.clamp(1, 100) as usize)
                    .unwrap_or(15);
                let active_only = args
                    .get("active_only")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match self.inspect_sessions(filter).await {
                    Ok(reports) => {
                        let (page, total_sessions) =
                            paginate_session_health_reports(reports, active_only, limit);
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "sessions": page,
                            "total_sessions": total_sessions,
                        }))
                    }
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "hub_task_list" if agent.is_hub => {
                let status = args
                    .get("status")
                    .and_then(Value::as_str)
                    .map(HubTaskStatus::parse);
                let kind = args
                    .get("kind")
                    .and_then(Value::as_str)
                    .map(HubTaskKind::parse);
                let target = args.get("target_agent_id").and_then(Value::as_str);
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
                match self.tasks.list(status, kind, target, limit) {
                    Ok(tasks) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "tasks": tasks,
                    })),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "hub_task_get" if agent.is_hub => {
                let Some(tid) = args.get("task_id").and_then(Value::as_str) else {
                    return ToolExecutionOutput::err("missing required parameter: task_id");
                };
                match self.tasks.get(tid) {
                    Ok(Some(task)) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "task": task,
                    })),
                    Ok(None) => ToolExecutionOutput::err(format!("task not found: {tid}")),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "hub_task_create" if agent.is_hub => {
                let Some(target_agent_id) = args
                    .get("target_agent_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("missing required parameter: target_agent_id");
                };
                let target_session_id = args
                    .get("target_session_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(MAIN_SESSION_ID);
                let keep_recent = args
                    .get("keep_recent_entries")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize);
                let reason = args.get("reason").and_then(Value::as_str);
                match self
                    .schedule_compact_task(
                        target_agent_id,
                        target_session_id,
                        "hub_patrol",
                        keep_recent,
                        reason,
                        events,
                    )
                    .await
                {
                    Ok((task, created)) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "created": created,
                        "task": task,
                    })),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "hub_patrol_sessions" if agent.is_hub => {
                match self
                    .patrol_and_schedule_compacts("hub_patrol", events)
                    .await
                {
                    Ok(tasks) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "scheduled_count": tasks.len(),
                        "tasks": tasks,
                    })),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            other => {
                if let Some(ext_out) = self
                    .extensions
                    .execute_external_tool(tool_ctx, other, args)
                    .await
                {
                    ext_out
                } else {
                    ToolExecutionOutput::err(format!("unknown or unauthorized tool: {other}"))
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn exec_codemode(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        parent_call_id: &str,
        args: &Value,
        base_cwd: &Path,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
        fork_depth: usize,
        collab_trace: &CollabTrace,
        allowed_tools: Option<&HashSet<String>>,
    ) -> ToolExecutionOutput {
        const CODEMODE_SUBTOOLS: &[&str] = &[
            "read",
            "glob",
            "grep",
            "symbols",
            "bash",
            "write",
            "edit",
            "apply_patch",
        ];
        let allowed_sub: HashSet<String> = match allowed_tools {
            Some(parent_set) => CODEMODE_SUBTOOLS
                .iter()
                .filter(|&&t| parent_set.contains(t))
                .map(|&t| t.to_owned())
                .collect(),
            None => CODEMODE_SUBTOOLS.iter().map(|&t| t.to_owned()).collect(),
        };

        let rt_handle = tokio::runtime::Handle::current();
        let rt_single = self.clone();
        let ag_single = agent.clone();
        let sess_single = session.clone();
        let cwd_single = base_cwd.to_path_buf();
        let ev_single = events.clone();
        let cancel_single = cancel_rx.clone();
        let trace_single = collab_trace.clone();
        let allow_single = allowed_sub.clone();
        let pid_single = parent_call_id.to_owned();
        let sub_counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let cnt_single = Arc::clone(&sub_counter);
        let h_single = rt_handle.clone();

        let exec_single: crate::runtime::codemode::SubtoolExecutor =
            Arc::new(move |sub_name: &str, sub_args: Value| {
                let norm = sub_name.trim().to_ascii_lowercase();
                if !allow_single.contains(&norm) {
                    return ToolExecutionOutput::err(format!(
                        "tool `{sub_name}` is not permitted inside codemode for this session"
                    ));
                }
                let idx = cnt_single.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                let call = ToolCall {
                    id: format!("{pid_single}:cm:{idx}"),
                    name: norm,
                    arguments: sub_args,
                };
                let mut c_rx = cancel_single.clone();
                h_single.block_on(Box::pin(rt_single.dispatch_tool_with_lsp(
                    &ag_single,
                    &sess_single,
                    &call,
                    &cwd_single,
                    ev_single.clone(),
                    &mut c_rx,
                    fork_depth,
                    &trace_single,
                    false,
                    &[],
                    Some(&allow_single),
                )))
            });

        let rt_batch = self.clone();
        let ag_batch = agent.clone();
        let sess_batch = session.clone();
        let cwd_batch = base_cwd.to_path_buf();
        let ev_batch = events.clone();
        let cancel_batch = cancel_rx.clone();
        let trace_batch = collab_trace.clone();
        let allow_batch = allowed_sub;
        let pid_batch = parent_call_id.to_owned();
        let cnt_batch = Arc::clone(&sub_counter);
        let h_batch = rt_handle;

        let exec_batch: crate::runtime::codemode::BatchSubtoolExecutor =
            Arc::new(move |calls: Vec<(String, Value)>| {
                h_batch.block_on(async {
                    let mut results: Vec<Option<ToolExecutionOutput>> = vec![None; calls.len()];
                    let mut idx = 0usize;
                    while idx < calls.len() {
                        let (ref raw_name, ref raw_args) = calls[idx];
                        let norm = raw_name.trim().to_ascii_lowercase();
                        let class = rt_batch.classify_call_safety(&norm, raw_args);
                        if class == ToolSafetyClass::ReadOnlySpeculative {
                            let start = idx;
                            while idx < calls.len() {
                                let n = calls[idx].0.trim().to_ascii_lowercase();
                                if rt_batch.classify_call_safety(&n, &calls[idx].1)
                                    != ToolSafetyClass::ReadOnlySpeculative
                                {
                                    break;
                                }
                                idx += 1;
                            }
                            let futs = (start..idx).map(|pos| {
                                let norm_n = calls[pos].0.trim().to_ascii_lowercase();
                                let args_v = calls[pos].1.clone();
                                let rt_c = rt_batch.clone();
                                let ag_c = ag_batch.clone();
                                let sess_c = sess_batch.clone();
                                let cwd_c = cwd_batch.clone();
                                let ev_c = ev_batch.clone();
                                let mut c_rx = cancel_batch.clone();
                                let tr_c = trace_batch.clone();
                                let allow_c = allow_batch.clone();
                                let call_seq = cnt_batch
                                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                                    + 1;
                                let cid = format!("{pid_batch}:cm:{call_seq}");
                                async move {
                                    if !allow_c.contains(&norm_n) {
                                        return (
                                            pos,
                                            ToolExecutionOutput::err(format!(
                                                "tool `{norm_n}` is not permitted inside codemode"
                                            )),
                                        );
                                    }
                                    let call = ToolCall {
                                        id: cid,
                                        name: norm_n,
                                        arguments: args_v,
                                    };
                                    let out = Box::pin(rt_c.dispatch_tool_with_lsp(
                                        &ag_c,
                                        &sess_c,
                                        &call,
                                        &cwd_c,
                                        ev_c,
                                        &mut c_rx,
                                        fork_depth,
                                        &tr_c,
                                        false,
                                        &[],
                                        Some(&allow_c),
                                    ))
                                    .await;
                                    (pos, out)
                                }
                            });
                            for (pos, out) in futures::future::join_all(futs).await {
                                results[pos] = Some(out);
                            }
                        } else {
                            let pos = idx;
                            idx += 1;
                            let out = if !allow_batch.contains(&norm) {
                                ToolExecutionOutput::err(format!(
                                    "tool `{raw_name}` is not permitted inside codemode"
                                ))
                            } else {
                                let call_seq = cnt_batch
                                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                                    + 1;
                                let call = ToolCall {
                                    id: format!("{pid_batch}:cm:{call_seq}"),
                                    name: norm,
                                    arguments: raw_args.clone(),
                                };
                                let mut c_rx = cancel_batch.clone();
                                Box::pin(rt_batch.dispatch_tool_with_lsp(
                                    &ag_batch,
                                    &sess_batch,
                                    &call,
                                    &cwd_batch,
                                    ev_batch.clone(),
                                    &mut c_rx,
                                    fork_depth,
                                    &trace_batch,
                                    false,
                                    &[],
                                    Some(&allow_batch),
                                ))
                                .await
                            };
                            results[pos] = Some(out);
                        }
                    }
                    results
                        .into_iter()
                        .map(|o| o.unwrap_or_else(|| ToolExecutionOutput::err("missing batch result")))
                        .collect()
                })
            });

        let session_key = format!("{}::{}", agent.id, session.id);
        let outcome = crate::runtime::codemode::execute_codemode(
            args,
            session_key,
            self.codemode_store.clone(),
            exec_single,
            exec_batch,
            cancel_rx.clone(),
        )
        .await;
        outcome.output
    }
}

/// Pagination + attention filtering for `hub_session_list`: sort by `updated_at`
/// (newest first), optionally keep only sessions that need attention
/// (`needs_compact` or `usage_ratio >= 0.5`), then cap the page at `limit`
/// entries. Returns the page plus the pre-filter total so callers still see
/// the full count.
pub(super) fn paginate_session_health_reports(
    mut reports: Vec<crate::runtime::compact::SessionHealthReport>,
    active_only: bool,
    limit: usize,
) -> (Vec<crate::runtime::compact::SessionHealthReport>, usize) {
    let total_sessions = reports.len();
    if active_only {
        reports.retain(|r| r.needs_compact || r.usage_ratio >= 0.5);
    }
    reports.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    reports.truncate(limit);
    (reports, total_sessions)
}

#[cfg(test)]
mod hub_session_list_tests {
    use super::*;
    use crate::domain::SessionEngine;
    use crate::runtime::compact::SessionHealthReport;
    use chrono::{Duration, Utc};

    fn report(agent: &str, session: &str, updated_minutes_ago: i64, usage_ratio: f32) -> SessionHealthReport {
        SessionHealthReport {
            agent_id: agent.into(),
            session_id: session.into(),
            kind: SessionKind::Main,
            engine: SessionEngine::Api,
            compaction_mode: "host_managed".into(),
            acp_session_id: None,
            acp_usage: None,
            entry_count: 5,
            estimated_tokens: (usage_ratio * 1000.0) as usize,
            context_tokens: 1000,
            soft_threshold_tokens: 500,
            usage_ratio,
            watermark_seq: 10,
            candidate_watermark_seq: None,
            has_inflight_compact: false,
            needs_compact: false,
            has_summary: false,
            budget: None,
            updated_at: Utc::now() - Duration::minutes(updated_minutes_ago),
        }
    }

    #[test]
    fn session_health_page_is_newest_first_and_capped() {
        let mut reports = vec![
            report("a", "old", 120, 0.1),
            report("a", "newest", 1, 0.2),
            report("b", "mid", 30, 0.3),
        ];
        let (page, total) = paginate_session_health_reports(std::mem::take(&mut reports), false, 2);
        assert_eq!(total, 3, "total must reflect the unfiltered count");
        assert_eq!(page.len(), 2, "page must be capped at limit");
        assert_eq!(page[0].session_id, "newest", "sorted newest first");
        assert_eq!(page[1].session_id, "mid");
    }

    #[test]
    fn session_health_active_only_keeps_attention_sessions() {
        let mut reports = vec![
            report("a", "cold", 10, 0.2),
            report("a", "hot-ratio", 5, 0.8),
        ];
        let mut needs = report("b", "needs-compact", 3, 0.1);
        needs.needs_compact = true;
        reports.push(needs);
        let (page, total) = paginate_session_health_reports(std::mem::take(&mut reports), true, 15);
        assert_eq!(total, 3);
        let ids: Vec<&str> = page.iter().map(|r| r.session_id.as_str()).collect();
        assert_eq!(ids, vec!["needs-compact", "hot-ratio"]);
    }
}
