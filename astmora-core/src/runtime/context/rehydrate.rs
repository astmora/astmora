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
            sections.push(format!(
                "## Target Execution Context\n{}",
                env_lines.join("\n")
            ));
        }
        sections.push(
            if agent.is_hub {
                ACP_HUB_ENGINE_ADAPTER_NOTE
            } else {
                ACP_AGENT_ENGINE_ADAPTER_NOTE
            }
            .to_owned(),
        );
        let legacy_empty = agent
            .system_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none();
        if let Some(guide) = crate::runtime::guide::load_agent_guide(
            &self.workspace_root,
            &agent.id,
            legacy_empty,
        ) {
            let heading = if guide.is_default {
                "## Agent Work Guide (Default GUIDE.md)"
            } else {
                "## Agent Work Guide (GUIDE.md)"
            };
            sections.push(format!("{heading}\n{}", guide.content));
        }
        if let Some(cap_spec) = crate::domain::HubForkRole::plugin_capability(capability) {
            let (cap_prompt, _, _) = self
                .capabilities
                .render_window_plugin_for_model_with_paths(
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
        let is_back_brain = crate::domain::HubBrainRole::from_session_id(&session.id).is_some()
            || crate::domain::is_live_branch_session_id(&session.id);
        let scoped = self.capabilities.render_scoped_skills_for_session(
            self.memory.paths(),
            agent,
            SessionKind::Fork,
            &disabled,
            include_host_paths,
            capability.is_none(),
            is_back_brain,
        )?;
        if !scoped.trim().is_empty() {
            sections.push(scoped);
        }
        let mcp_servers = self.resolve_scoped_acp_mcp_servers(agent, session, capability);
        let mcp_section = super::super::mcp::render_mcp_prompt_section(&mcp_servers);
        if !mcp_section.is_empty() {
            sections.push(mcp_section);
        }
        if let Some(ref creds) = self.credentials {
            let cred_section =
                crate::runtime::credential_ops::render_credentials_prompt_section(creds, agent);
            if !cred_section.is_empty() {
                sections.push(cred_section);
            }
        }
        for hook_prompt in
            self.extensions
                .extra_system_prompts_for_session(agent, SessionKind::Fork, &session.id)
        {
            if !hook_prompt.trim().is_empty() {
                sections.push(hook_prompt);
            }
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

    /// Build the incremental prompt for a live resumed ACP session, also bridging any
    /// out-of-band session entries (proactive companion replies, non-turn schedule wakes,
    /// deferred fork callbacks) appended after the previous ACP turn.
    pub fn build_acp_incremental_prompt_with_out_of_band(
        user_message: &str,
        flushed_callbacks: Option<&str>,
        out_of_band_entries: &[&crate::domain::SessionEntry],
    ) -> String {
        if out_of_band_entries.is_empty() {
            return Self::build_acp_incremental_prompt(user_message, flushed_callbacks);
        }

        const MAX_OOB_ENTRIES: usize = 12;
        const MAX_OOB_CHARS: usize = 12_000;
        const SINGLE_ENTRY_MAX_CHARS: usize = 4_000;

        let mut sorted: Vec<&crate::domain::SessionEntry> = out_of_band_entries.to_vec();
        sorted.sort_by_key(|e| e.seq);

        let valid_blocks: Vec<String> = sorted
            .into_iter()
            .filter_map(|entry| {
                let text = entry.content.trim();
                if text.is_empty() {
                    return None;
                }
                let label = match entry.role {
                    MessageRole::Assistant => "[Assistant (delivered out-of-band to user)]",
                    MessageRole::User => "[System / Out-of-Band Event]",
                    MessageRole::System => "[System]",
                    MessageRole::Tool => return None,
                };
                let body = if text.chars().count() > SINGLE_ENTRY_MAX_CHARS {
                    let mut clipped: String = text.chars().take(SINGLE_ENTRY_MAX_CHARS).collect();
                    clipped.push_str("\n[... truncated ...]");
                    clipped
                } else {
                    text.to_owned()
                };
                Some(format!("{label}: {body}"))
            })
            .collect();

        if valid_blocks.is_empty() {
            return Self::build_acp_incremental_prompt(user_message, flushed_callbacks);
        }

        let mut kept_rev: Vec<&str> = Vec::new();
        let mut total_chars = 0usize;
        for block in valid_blocks.iter().rev() {
            let block_chars = block.chars().count() + 2;
            if kept_rev.len() >= MAX_OOB_ENTRIES
                || (!kept_rev.is_empty() && total_chars + block_chars > MAX_OOB_CHARS)
            {
                break;
            }
            total_chars += block_chars;
            kept_rev.push(block.as_str());
        }
        kept_rev.reverse();

        let omitted = valid_blocks.len().saturating_sub(kept_rev.len());
        let mut oob_section = String::from(
            "## Out-of-Band Session Messages Since Your Last Turn\n\
             The following messages were already appended to this session (and displayed to the user if marked Assistant) after your previous turn. Treat them as immediate prior context for the user message below:\n\n",
        );
        if omitted > 0 {
            oob_section.push_str(&format!(
                "[... {omitted} earlier out-of-band entries omitted ...]\n\n"
            ));
        }
        oob_section.push_str(&kept_rev.join("\n\n"));

        let mut sections = vec![oob_section];
        if let Some(cb) = flushed_callbacks.map(str::trim).filter(|s| !s.is_empty()) {
            sections.push(cb.to_owned());
        }
        sections.push(format!("## User Message\n{}", user_message.trim()));
        sections.join("\n\n")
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
        let mcp_servers =
            self.resolve_scoped_acp_mcp_servers(agent, session, session.capability.as_deref());
        let mcp_section = super::super::mcp::render_mcp_prompt_section(&mcp_servers);
        if !mcp_section.is_empty() {
            sections.push(mcp_section);
        }
        if session.kind != SessionKind::Compact {
            if let Some(ref creds) = self.credentials {
                let cred_section =
                    crate::runtime::credential_ops::render_credentials_prompt_section(creds, agent);
                if !cred_section.is_empty() {
                    sections.push(cred_section);
                }
            }
            for hook_prompt in self.extensions.extra_system_prompts_for_session(
                agent,
                session.kind,
                &session.id,
            ) {
                if !hook_prompt.trim().is_empty() {
                    sections.push(hook_prompt);
                }
            }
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
            sections.push(format!("## Prior Session Continuation Summary\n{summary}"));
        }

        let tail = render_acp_rehydration_tail(&session.entries, exclude_last_seq);
        if !tail.is_empty() {
            sections.push(format!("## Recent Conversation History (Resumed)\n{tail}"));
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
        // Hub parity: reuse the exact API-engine role manual (single source in `prompt.rs`) and keep
        // only `agent_id` / `engine` as the ACP identity header. Other agents keep the compact header.
        let mut identity = if agent.is_hub {
            let role = render_agent_role_section(
                agent,
                session,
                self.current_runtime_policy().as_mode(),
                self.current_capability_plugin_enabled(),
            );
            format!(
                "{role}\n\n## Agent Context\n- agent_id: {}\n- engine: acp:{}",
                agent.id, acp_agent
            )
        } else {
            let mut header = format!(
                "## Agent Context\n- agent_id: {}\n- name: {}\n- engine: acp:{}",
                agent.id, agent.name, acp_agent
            );
            if !agent.description.trim().is_empty() {
                header.push_str(&format!("\n- role: {}", agent.description.trim()));
            }
            if !agent.persona.trim().is_empty() && agent.persona.trim() != "pragmatic_owner" {
                header.push_str(&format!("\n- persona: {}", agent.persona.trim()));
            }
            if !agent.workflow.trim().is_empty() && agent.workflow.trim() != "default" {
                header.push_str(&format!("\n- workflow: {}", agent.workflow.trim()));
            }
            if !agent.plugins.is_empty() {
                header.push_str(&format!("\n- plugins: {}", agent.plugins.join(", ")));
            }
            if !agent.owned_projects.is_empty() {
                header.push_str(&format!(
                    "\n- owned_projects: {}",
                    agent.owned_projects.join(", ")
                ));
            }
            if !agent.collab_peers.is_empty() {
                header.push_str(&format!(
                    "\n- collab_peers: {}",
                    agent.collab_peers.join(", ")
                ));
            }
            header
        };
        for line in env_lines {
            identity.push('\n');
            identity.push_str(&line);
        }
        let legacy_custom = agent
            .system_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(guide) = crate::runtime::guide::load_agent_guide(
            &self.workspace_root,
            &agent.id,
            legacy_custom.is_none(),
        ) {
            let heading = if guide.is_default {
                "## Agent Work Guide (Default GUIDE.md)"
            } else {
                "## Agent Work Guide (GUIDE.md)"
            };
            identity.push_str(&format!("\n\n{heading}\n{}", guide.content));
        } else if let Some(custom) = legacy_custom {
            identity.push_str(&format!("\n\n{custom}"));
        }
        if let Some(constitution) = self.extensions.resolve_session_constitution(
            agent,
            &session.id,
            session.kind,
            &self.workspace_root,
        ) {
            let heading = constitution.heading.trim();
            if heading.is_empty() {
                identity.push_str(&format!("\n\n{}", constitution.content.trim()));
            } else {
                identity.push_str(&format!("\n\n{heading}\n{}", constitution.content.trim()));
            }
        }
        if agent.is_hub {
            if session.kind == SessionKind::Main {
                identity.push_str("\n\n");
                if self.current_runtime_policy().split_front_back_planes {
                    identity.push_str(HUB_DECISION_MAIN_DISCIPLINE);
                } else {
                    identity.push_str(HUB_MAIN_SESSION_DISCIPLINE);
                }
            }
            identity.push_str("\n\n");
            identity.push_str(ACP_HUB_ENGINE_ADAPTER_NOTE);
        } else {
            identity.push_str("\n\n");
            identity.push_str(ACP_AGENT_ENGINE_ADAPTER_NOTE);
        }

        let acp_target = CanonicalModelTarget::from_acp(acp_agent, None);
        let effective_cap =
            crate::domain::HubForkRole::plugin_capability(session.capability.as_deref());
        let (cap_prompt, mounted_capabilities, _) = if let Some(cap_spec) = effective_cap {
            self.capabilities
                .render_window_plugin_for_model_with_paths(
                    cap_spec,
                    session.kind,
                    Some(&acp_target),
                    include_host_paths,
                )?
        } else {
            (String::new(), Vec::new(), Vec::new())
        };

        let disabled = self.current_disabled_plugins();
        let is_back_brain = crate::domain::HubBrainRole::from_session_id(&session.id).is_some()
            || crate::domain::is_live_branch_session_id(&session.id);
        let include_agent_plugins =
            session.kind == SessionKind::Main || is_back_brain || effective_cap.is_none();
        let scoped = self.capabilities.render_scoped_skills_for_session(
            self.memory.paths(),
            agent,
            session.kind,
            &disabled,
            include_host_paths,
            include_agent_plugins,
            is_back_brain,
        )?;
        let raw_mem = self.memory.render_agent_hot_context(agent)?;
        let (hot_memory, hot_memory_truncated) =
            cap_markdown_to_budget(&raw_mem, ACP_MEMORY_BUDGET_TOKENS);

        Ok((
            identity,
            cap_prompt,
            mounted_capabilities,
            scoped,
            hot_memory,
            hot_memory_truncated,
        ))
    }

    fn resolve_scoped_acp_mcp_servers(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        capability: Option<&str>,
    ) -> Vec<crate::capability::McpServerSpec> {
        let disabled = self.current_disabled_plugins();
        let mut servers = super::super::mcp::resolve_session_mcp_servers_with_caps(
            self.memory.paths(),
            Some(&self.capabilities),
            Some(&disabled),
            agent,
            session,
        );
        if let Some(scope) = crate::domain::HubForkRole::plugin_capability(capability)
            .and_then(crate::capability::parse_capability_id)
        {
            servers.retain(|server| {
                match server
                    .plugin_id
                    .as_deref()
                    .or_else(|| server.id.strip_prefix("plugin-"))
                {
                    None => true,
                    Some(pid) => pid == scope,
                }
            });
        }
        servers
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
                    let body = cap_single_entry_text(text, ACP_REHYDRATION_SINGLE_ENTRY_MAX_TOKENS);
                    format!("[Assistant]: {body}")
                }
                (false, false) => {
                    let body = cap_single_entry_text(text, ACP_REHYDRATION_SINGLE_ENTRY_MAX_TOKENS);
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
    msg.role == MessageRole::User && !is_synthetic_image_attachment_message(msg.role, &msg.content)
}
