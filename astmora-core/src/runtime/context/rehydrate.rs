use super::*;

impl ContextManager {
    /// Enrich an external ACP Fork goal with its single mounted capability (when specified),
    /// 3-tier scoped skills, and concise hot memory so external CLI agents inherit domain standards
    /// without context bloat.
    pub fn build_acp_fork_prompt(
        &self,
        agent: &AgentConfig,
        goal: &str,
        capability: Option<&str>,
    ) -> Result<String, DomainError> {
        let fallback_session = HotSession::new_main(&agent.id);
        self.build_acp_fork_prompt_for_session(agent, &fallback_session, goal, capability)
    }

    pub fn build_acp_fork_prompt_for_session(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        goal: &str,
        capability: Option<&str>,
    ) -> Result<String, DomainError> {
        let (include_host_paths, env_lines) = self.resolve_acp_env_lines(agent, session);
        let mut sections = Vec::new();
        if !env_lines.is_empty() {
            sections.push(format!("## Target Execution Context\n{}", env_lines.join("\n")));
        }
        if let Some(cap_spec) = capability {
            let (cap_prompt, _, _) = self
                .capabilities
                .render_window_capability_for_model_with_paths(
                    cap_spec,
                    SessionKind::Fork,
                    None,
                    include_host_paths,
                )?;
            if !cap_prompt.trim().is_empty() {
                sections.push(cap_prompt);
            }
        }
        let disabled = self.current_disabled_plugins();
        let scoped = self.capabilities.render_scoped_skills_with_options(
            self.memory.paths(),
            agent,
            SessionKind::Fork,
            &disabled,
            include_host_paths,
        )?;
        if !scoped.trim().is_empty() {
            sections.push(scoped);
        }
        let raw_mem = self.memory.render_agent_hot_context(agent)?;
        let (capped_mem, _) = cap_markdown_to_budget(&raw_mem, ACP_MEMORY_BUDGET_TOKENS);
        if !capped_mem.trim().is_empty() {
            sections.push(format!(
                "## Relevant Workspace & Agent Memory\n{}",
                capped_mem.trim()
            ));
        }
        if sections.is_empty() {
            return Ok(goal.to_owned());
        }
        sections.push(format!("## Task\n{}", goal.trim()));
        Ok(sections.join("\n\n"))
    }

    /// Build the lean incremental prompt sent to a live, resumed external ACP session.
    /// Prepends any newly flushed background fork/delegation callbacks so the external agent
    /// immediately observes async deliverables without re-sending static identity or full history.
    pub fn build_acp_incremental_prompt(
        user_message: &str,
        flushed_callbacks: Option<&str>,
    ) -> String {
        match flushed_callbacks.map(str::trim).filter(|s| !s.is_empty()) {
            Some(cb) => format!("{cb}\n\n## User Message\n{}", user_message.trim()),
            None => user_message.trim().to_owned(),
        }
    }

    /// Build the full bootstrap / rehydration prompt used whenever a brand-new external ACP session
    /// is opened (first turn, post-rollover after compaction, or fallback after expired `session/load`).
    /// Includes role identity, capability & scoped skills, budget-capped hot memory, any rolling
    /// compaction `summary`, and a capped tail of recent prior turns (excluding `exclude_last_seq`).
    pub fn build_acp_bootstrap_prompt(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        acp_agent: &str,
        current_user_message: &str,
        exclude_last_seq: Option<i64>,
    ) -> Result<String, DomainError> {
        let (identity, cap_prompt, _packs, scoped, hot_memory, _) =
            self.collect_acp_static_sections(agent, session, acp_agent)?;

        let mut sections = vec![identity];
        if !cap_prompt.trim().is_empty() {
            sections.push(cap_prompt);
        }
        if !scoped.trim().is_empty() {
            sections.push(scoped);
        }
        if !hot_memory.trim().is_empty() {
            sections.push(format!(
                "## Relevant Workspace & Agent Memory\n{}",
                hot_memory.trim()
            ));
        }
        if let Some(summary) = session
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            sections.push(format!(
                "## Prior Session Continuation Summary\n{summary}"
            ));
        }

        let tail = render_acp_rehydration_tail(&session.entries, exclude_last_seq);
        if !tail.is_empty() {
            sections.push(format!(
                "## Recent Conversation History (Resumed)\n{tail}"
            ));
        }

        sections.push(format!("## User Message\n{}", current_user_message.trim()));
        Ok(sections.join("\n\n"))
    }

    #[allow(clippy::type_complexity)]
    pub(super) fn collect_acp_static_sections(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        acp_agent: &str,
    ) -> Result<(String, String, Vec<String>, String, String, bool), DomainError> {
        let (include_host_paths, env_lines) = self.resolve_acp_env_lines(agent, session);
        let mut identity = format!(
            "## Agent Context\n- agent_id: {}\n- name: {}\n- engine: acp:{}",
            agent.id, agent.name, acp_agent
        );
        if !agent.description.trim().is_empty() {
            identity.push_str(&format!("\n- role: {}", agent.description.trim()));
        }
        for line in env_lines {
            identity.push('\n');
            identity.push_str(&line);
        }
        if let Some(custom) = agent
            .system_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            identity.push_str(&format!("\n\n{custom}"));
        }

        let acp_target = CanonicalModelTarget::from_acp(acp_agent, None);
        let (cap_prompt, mounted_packs, _) = if let Some(cap_spec) = session.capability.as_deref() {
            self.capabilities
                .render_window_capability_for_model_with_paths(
                    cap_spec,
                    session.kind,
                    Some(&acp_target),
                    include_host_paths,
                )?
        } else if agent.capability_packs.len() == 1 {
            self.capabilities
                .render_window_capability_for_model_with_paths(
                    &agent.capability_packs[0],
                    session.kind,
                    Some(&acp_target),
                    include_host_paths,
                )?
        } else if !agent.capability_packs.is_empty() {
            self.capabilities.render_main_capabilities_for_model_with_paths(
                &agent.capability_packs,
                Some(&acp_target),
                include_host_paths,
            )?
        } else {
            (String::new(), Vec::new(), Vec::new())
        };

        let disabled = self.current_disabled_plugins();
        let scoped = self.capabilities.render_scoped_skills_with_options(
            self.memory.paths(),
            agent,
            session.kind,
            &disabled,
            include_host_paths,
        )?;
        let raw_mem = self.memory.render_agent_hot_context(agent)?;
        let (hot_memory, hot_memory_truncated) =
            cap_markdown_to_budget(&raw_mem, ACP_MEMORY_BUDGET_TOKENS);

        Ok((
            identity,
            cap_prompt,
            mounted_packs,
            scoped,
            hot_memory,
            hot_memory_truncated,
        ))
    }
}

pub(super) fn render_acp_rehydration_tail(
    entries: &[crate::domain::SessionEntry],
    exclude_last_seq: Option<i64>,
) -> String {
    let prior: Vec<&crate::domain::SessionEntry> = entries
        .iter()
        .filter(|e| exclude_last_seq.is_none_or(|ex| e.seq != ex))
        .filter(|e| match e.role {
            MessageRole::User => !e.content.trim().is_empty(),
            MessageRole::Assistant => !e.content.trim().is_empty() || !e.tool_calls.is_empty(),
            _ => false,
        })
        .collect();
    if prior.is_empty() {
        return String::new();
    }

    // Walk newest -> oldest so the most recent turns right before the switch are ALWAYS
    // preserved intact, dropping older turns first when approaching the token budget.
    let mut kept_rev: Vec<String> = Vec::new();
    let mut used_tokens = 0usize;
    let mut kept_count = 0usize;

    for entry in prior.iter().rev() {
        if kept_count >= ACP_REHYDRATION_TAIL_ENTRIES {
            break;
        }
        let formatted = format_rehydration_entry(entry);
        if formatted.is_empty() {
            continue;
        }
        let block_tokens = estimate_text_tokens(&formatted) + 4;
        if kept_count > 0 && used_tokens + block_tokens > ACP_REHYDRATION_TAIL_BUDGET_TOKENS {
            break;
        }
        kept_rev.push(formatted);
        used_tokens += block_tokens;
        kept_count += 1;
    }

    if kept_rev.is_empty() {
        return String::new();
    }

    kept_rev.reverse();
    let omitted = prior.len().saturating_sub(kept_count);
    let mut out = String::new();
    if omitted > 0 {
        out.push_str(&format!(
            "[... {omitted} earlier conversation entries omitted from handoff tail; see summary above or use memory_recall if needed ...]\n\n"
        ));
    }
    out.push_str(&kept_rev.join("\n\n"));
    out
}

fn format_rehydration_entry(entry: &crate::domain::SessionEntry) -> String {
    let text = entry.content.trim();
    match entry.role {
        MessageRole::User => {
            if text.is_empty() {
                return String::new();
            }
            let body = cap_single_entry_text(text, ACP_REHYDRATION_SINGLE_ENTRY_MAX_TOKENS);
            format!("[User]: {body}")
        }
        MessageRole::Assistant => {
            let tool_summary = format_tool_breadcrumbs(&entry.tool_calls);
            match (text.is_empty(), tool_summary.is_empty()) {
                (true, true) => String::new(),
                (true, false) => format!("[Assistant tools]: {tool_summary}"),
                (false, true) => {
                    let body =
                        cap_single_entry_text(text, ACP_REHYDRATION_SINGLE_ENTRY_MAX_TOKENS);
                    format!("[Assistant]: {body}")
                }
                (false, false) => {
                    let body =
                        cap_single_entry_text(text, ACP_REHYDRATION_SINGLE_ENTRY_MAX_TOKENS);
                    format!("[Assistant]: {body}\n[Tools used: {tool_summary}]")
                }
            }
        }
        _ => String::new(),
    }
}

fn format_tool_breadcrumbs(tool_calls: &[crate::llm::ToolCall]) -> String {
    if tool_calls.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    for tc in tool_calls.iter().take(6) {
        let hint = tc
            .arguments
            .get("path")
            .or_else(|| tc.arguments.get("file_path"))
            .or_else(|| tc.arguments.get("command"))
            .or_else(|| tc.arguments.get("goal"))
            .or_else(|| tc.arguments.get("query"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(h) = hint {
            let short: String = h.chars().take(48).collect();
            let suffix = if h.chars().count() > 48 { "…" } else { "" };
            parts.push(format!("{}({}{})", tc.name, short, suffix));
        } else {
            parts.push(tc.name.clone());
        }
    }
    if tool_calls.len() > 6 {
        parts.push(format!("+{} more", tool_calls.len() - 6));
    }
    parts.join(", ")
}

fn cap_single_entry_text(raw: &str, max_tokens: usize) -> String {
    if estimate_text_tokens(raw) <= max_tokens {
        return raw.to_owned();
    }
    let reserve = 16;
    let target = max_tokens.saturating_sub(reserve).max(64);
    let mut kept = String::new();
    let mut used = 0usize;
    for line in raw.lines() {
        let lt = estimate_text_tokens(line) + 1;
        if used + lt > target {
            break;
        }
        if !kept.is_empty() {
            kept.push('\n');
        }
        kept.push_str(line);
        used += lt;
    }
    if kept.is_empty() {
        kept = raw.chars().take(target * 2).collect();
    }
    kept.push_str("\n[... message truncated for handoff budget ...]");
    kept
}

pub(super) fn compute_emergency_conversation_budget(
    context_tokens: usize,
    hard_threshold: usize,
    fixed_and_dynamic: usize,
) -> usize {
    if context_tokens > fixed_and_dynamic.saturating_mul(2) {
        hard_threshold.saturating_sub(fixed_and_dynamic).max(256)
    } else {
        // Synthetic low-token test windows: budget applies directly to conversation entries.
        hard_threshold.max(128)
    }
}

/// Truncate oversized hot memory markdown cleanly at line boundaries.
pub(super) fn cap_markdown_to_budget(raw: &str, max_tokens: usize) -> (String, bool) {
    let trimmed = raw.trim();
    if trimmed.is_empty() || estimate_text_tokens(trimmed) <= max_tokens {
        return (trimmed.to_owned(), false);
    }

    let mut kept = String::new();
    let reserve = 28;
    let target = max_tokens.saturating_sub(reserve).max(64);
    let mut used = 0usize;

    for line in trimmed.lines() {
        let line_tokens = estimate_text_tokens(line) + 1;
        if used + line_tokens > target {
            break;
        }
        if !kept.is_empty() {
            kept.push('\n');
        }
        kept.push_str(line);
        used += line_tokens;
    }

    if kept.is_empty() {
        // Single giant line fallback: slice safely on char boundary.
        let approx_chars = target * 2;
        kept = trimmed.chars().take(approx_chars).collect();
    }

    kept.push_str("\n\n[... hot memory truncated to fit context budget; use `memory_recall` for full details ...]");
    (kept, true)
}

pub(super) fn compute_emergency_recovery_budget(max_conv_budget: usize) -> usize {
    let target = (max_conv_budget.saturating_mul(EMERGENCY_RECOVERY_RATIO_NUM))
        / EMERGENCY_RECOVERY_RATIO_DEN;
    target.max(128).min(max_conv_budget)
}

pub(super) fn is_synthetic_image_attachment_message(role: MessageRole, content: &str) -> bool {
    role == MessageRole::User
        && (content.starts_with("[Attached image(s) from read:")
            || content.starts_with("[Attached image(s) from file_read:"))
}

pub(super) fn is_real_user_turn_message(msg: &LlmMessage) -> bool {
    msg.role == MessageRole::User
        && !is_synthetic_image_attachment_message(msg.role, &msg.content)
}

