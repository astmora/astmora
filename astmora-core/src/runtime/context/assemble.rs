use super::emergency::{
    apply_emergency_anchor, detect_unseen_tail_prune_upto, plan_emergency_anchor_with_fallback,
};
use super::rehydrate::{
    cap_markdown_to_budget, compute_emergency_conversation_budget,
    compute_emergency_recovery_budget,
};
use super::repo_map::render_compact_repo_map;
use super::*;

fn is_group_tool_name(name: &str) -> bool {
    matches!(
        name,
        "group_list"
            | "group_members"
            | "group_read_events"
            | "group_search_messages"
            | "group_sync"
            | "group_post_event"
            | "group_upload_file"
            | "group_skip_reply"
            | "group_task_create"
            | "group_task_claim"
            | "group_task_submit"
            | "group_task_review"
    )
}

fn is_group_window_resident_tool(name: &str) -> bool {
    matches!(
        name,
        "group_members"
            | "group_read_events"
            | "group_search_messages"
            | "group_upload_file"
            | "group_skip_reply"
    )
}

fn is_hub_decision_main_tool(name: &str) -> bool {
    matches!(
        name,
        "hub_briefing"
            | "session_open"
            | "session_status"
            | "session_close"
            | "shared_memory"
            | "hub_orchestrate"
            | "hub_queue"
            | "brain_dispatch"
            | "decision_resolve"
            | "hub_companion"
            | "schedule"
            | "memory_recall"
            | "memory_write"
            | "ask_choice"
    )
}

fn hub_brain_tool_allowed(role: crate::domain::HubBrainRole, name: &str) -> bool {
    use crate::domain::HubBrainRole;
    match role {
        HubBrainRole::Ops => matches!(
            name,
            "read"
                | "glob"
                | "grep"
                | "symbols"
                | "bash"
                | "shared_memory"
                | "session_open"
                | "session_status"
                | "session_close"
                | "hub_orchestrate"
                | "hub_decide_choice"
                | "hub_decide_approval"
                | "hub_escalate_to_user"
                | "hub_evolve"
                | "hub_fitness"
                | "hub_strategic_mind"
                | "hub_manage_autonomy"
                | "hub_trigger_evolution"
                | "hub_patrol_sessions"
                | "hub_queue"
                | "directive_report"
        ),
    }
}

fn is_hub_zero_tool_background(session: &HotSession) -> bool {
    if session.kind != SessionKind::Background {
        return false;
    }
    matches!(
        session.capability.as_deref().map(str::trim),
        Some("companion_compose" | "hub_evolution")
    ) || session.id.starts_with("bg-companion-")
        || session.id.starts_with("bg-evolve-")
}

fn is_hub_gatekeeper_background(session: &HotSession) -> bool {
    session.kind == SessionKind::Background
        && (session
            .capability
            .as_deref()
            .is_some_and(|c| c.trim() == "hub_gatekeeper")
            || session.id.starts_with("bg-gatekeeper-"))
}

fn hub_gatekeeper_tool_allowed(name: &str) -> bool {
    matches!(
        name,
        "read"
            | "glob"
            | "grep"
            | "symbols"
            | "bash"
            | "shared_memory"
            | "hub_decide_choice"
            | "hub_decide_approval"
            | "hub_escalate_to_user"
            | "hub_patrol_sessions"
            | "hub_queue"
            | "directive_report"
    )
}

fn hub_fork_role_tool_allowed(role: crate::domain::HubForkRole, name: &str) -> bool {
    use crate::domain::HubForkRole;
    match role {
        HubForkRole::Research => matches!(
            name,
            "read"
                | "glob"
                | "grep"
                | "symbols"
                | "web_search"
                | "web_fetch"
                | "memory_recall"
                | "memory_deep_recall"
                | "kb_tree"
                | "kb_search"
                | "kb_read_section"
                | "kb_deep_research"
                | "experience_recall"
                | "shared_memory"
                | "branch_merge"
                | "session_done"
        ),
        HubForkRole::Forge => matches!(
            name,
            "read"
                | "glob"
                | "grep"
                | "symbols"
                | "agent_foundry"
                | "capability_registry"
                | "capability_forge"
                | "hub_manage_plugins"
                | "hub_manage_experts"
                | "web_search"
                | "web_fetch"
                | "credential"
                | "mcp_call"
                | "shared_memory"
                | "branch_merge"
                | "session_done"
        ),
        HubForkRole::Action => matches!(
            name,
            "read"
                | "glob"
                | "grep"
                | "symbols"
                | "write"
                | "edit"
                | "apply_patch"
                | "bash"
                | "pty"
                | "workbench_browser"
                | "browser_control"
                | "device_control"
                | "mcp_call"
                | "credential"
                | "schedule"
                | "hub_manage_schedules"
                | "hub_companion"
                | "shared_memory"
                | "branch_merge"
                | "session_done"
                | "activate_tools"
        ),
        // `General` forks are general-purpose workers, NOT governance principals: their tool
        // surface must never exceed the decision main's authority. Deny ALL `hub_*` tools by
        // default (unless explicitly opted in via `ToolProvider::hub_tool_scope(FORK_GENERAL)`)
        // plus non-prefixed governance / forging / main-session exclusive tools.
        HubForkRole::General => {
            if name.starts_with("hub_") {
                return false;
            }
            const NON_PREFIXED_HUB_CONTROL_TOOLS: &[&str] = &[
                "decision_resolve",
                "brain_dispatch",
                "directive_report",
                "agent_foundry",
                "capability_registry",
                "capability_forge",
                // --- main-session exclusive memory / collaboration / attention plane ---
                "memory_write",
                "collab_send",
                "dag_board",
                "window_attention",
            ];
            !NON_PREFIXED_HUB_CONTROL_TOOLS.contains(&name)
        }
    }
}

/// Tool surface plus the derived per-session flags that `assemble()` reuses downstream.
struct SessionToolPlan {
    tools: Vec<ToolDefinition>,
    remote_device: Option<RemoteDeviceContext>,
    include_host_paths: bool,
    session_mcp_servers: Vec<crate::capability::McpServerSpec>,
    effective_prompt_workspace: PathBuf,
    is_lean_task: bool,
    disabled_plugins: HashSet<String>,
    allow_direct_exec: bool,
    effective_surface: ToolSurfaceMode,
    mode: RuntimeMode,
    capability_plugin_enabled: bool,
    include_credential_tool: bool,
}

impl ContextManager {
    /// Compute the exact API-engine tool surface for `(agent, session)` without compiling prompts,
    /// loading memory, or pruning history.
    pub fn session_tool_definitions(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        allow_fork: bool,
    ) -> Vec<ToolDefinition> {
        self.plan_session_tools(agent, session, allow_fork, None)
            .tools
    }

    /// Compute the full API-authorized tool universe for an ACP session's progressive MCP catalog
    /// (`list_host` / `describe_host` / `call_host`). Unlike the API turn loop, ACP does not expose
    /// `activate_tools`; host tools stay hidden behind `mcp_call` at zero Turn-0 schema cost, so
    /// every optional group the agent could legally activate in API mode must be discoverable here
    /// while still respecting `network_disabled`, `agent.is_hub`, and `SessionKind`.
    pub fn acp_bridge_tool_definitions(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        allow_fork: bool,
    ) -> Vec<ToolDefinition> {
        let mut expanded = session.clone();
        if !matches!(session.kind, SessionKind::Compact | SessionKind::Review) {
            for &group in crate::runtime::tool_defs::OPTIONAL_TOOL_GROUPS {
                if !expanded
                    .activated_tool_groups
                    .iter()
                    .any(|g| g.eq_ignore_ascii_case(group))
                {
                    expanded.activated_tool_groups.push(group.to_owned());
                }
            }
        }
        self.plan_session_tools(agent, &expanded, allow_fork, Some(ToolSurfaceMode::Full))
            .tools
    }

    fn plan_session_tools(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        allow_fork: bool,
        tool_surface_override: Option<ToolSurfaceMode>,
    ) -> SessionToolPlan {
        let remote_device = self.resolve_remote_device_context(agent, session, false);
        let include_host_paths = remote_device.is_none();
        let session_mcp_servers =
            crate::runtime::mcp::resolve_session_mcp_servers(self.memory.paths(), agent, session);
        let in_worktree_session = session.cwd.as_deref().is_some_and(|c| {
            c.contains("/.astmora/worktrees/") || c.contains("\\.astmora\\worktrees\\")
        });
        let effective_prompt_workspace = if in_worktree_session {
            session
                .cwd
                .as_deref()
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
                .unwrap_or_else(|| self.workspace_root.clone())
        } else {
            self.workspace_root.clone()
        };
        let is_lean_task = is_lean_task_window(agent, session);
        let has_activated = |group: &str| {
            session
                .activated_tool_groups
                .iter()
                .any(|g| g.eq_ignore_ascii_case(group))
        };
        let has_saved_creds = self.credentials.as_ref().is_some_and(|creds| {
            creds
                .list_for_agent(agent, &CredentialFilter::default())
                .map(|v| !v.is_empty())
                .unwrap_or(false)
        });
        let mut capability_hints = agent.plugins.join(" ").to_ascii_lowercase();
        if !agent.extra_skills.is_empty() {
            capability_hints.push(' ');
            capability_hints.push_str(&agent.extra_skills.join(" ").to_ascii_lowercase());
        }
        if let Some(cap) = session.capability.as_deref() {
            capability_hints.push(' ');
            capability_hints.push_str(&cap.to_ascii_lowercase());
        }
        let is_ops_agent = agent
            .effective_category()
            .eq_ignore_ascii_case("operations");
        let cap_wants_browser = capability_hints.contains("product-experience")
            || capability_hints.contains("browser")
            || capability_hints.contains("webapp")
            || capability_hints.contains("ui-craft")
            || capability_hints.contains("frontend");
        let cap_wants_web = capability_hints.contains("product-experience")
            || capability_hints.contains("web")
            || capability_hints.contains("search")
            || capability_hints.contains("research");
        let cap_wants_device = capability_hints.contains("device")
            || capability_hints.contains("phone")
            || capability_hints.contains("desktop")
            || capability_hints.contains("autopilot")
            || capability_hints.contains("remote-control")
            || capability_hints.contains("life-device");
        let cap_wants_cred = is_ops_agent
            || capability_hints.contains("ssh")
            || capability_hints.contains("ops")
            || capability_hints.contains("cred")
            || capability_hints.contains("deploy")
            || capability_hints.contains("database");
        let cap_wants_pty = is_ops_agent
            || capability_hints.contains("pty")
            || capability_hints.contains("ssh")
            || capability_hints.contains("ops")
            || capability_hints.contains("repl")
            || capability_hints.contains("terminal");

        let disabled_plugins = self.current_disabled_plugins();
        let mode = self.current_runtime_mode();
        let is_specialist_back_brain = !agent.is_hub
            && crate::domain::HubBrainRole::from_session_id(&session.id).is_some();
        let is_specialist_front_brain = !agent.is_hub
            && session.kind == SessionKind::Main
            && session.id == crate::domain::MAIN_SESSION_ID
            && mode == RuntimeMode::ConsumerApp;
        let allow_direct_exec = !agent.is_hub
            && !is_specialist_front_brain
            && (is_specialist_back_brain
                || self
                    .capabilities
                    .agent_requires_exec_tools(agent, &disabled_plugins)
                || agent.category.eq_ignore_ascii_case("engineering")
                || is_lean_task
                || in_worktree_session);
        let effective_surface = tool_surface_override.unwrap_or_else(|| self.tool_surface());
        let is_full_surface = effective_surface == ToolSurfaceMode::Full;
        let capability_plugin_enabled = self.current_capability_plugin_enabled();
        let network_disabled = self.is_network_disabled();
        let hub_brain = if agent.is_hub {
            crate::domain::HubBrainRole::from_session_id(&session.id)
        } else {
            None
        };
        let profile_back_brain = crate::domain::HubBrainRole::from_session_id(&session.id);
        let hub_fork_role = if agent.is_hub && session.kind == SessionKind::Fork {
            crate::domain::HubForkRole::from_capability(session.capability.as_deref())
        } else {
            None
        };
        let is_hub_decision_main = agent.is_hub
            && session.kind == SessionKind::Main
            && session.id == crate::domain::MAIN_SESSION_ID
            && mode == RuntimeMode::ConsumerApp;
        let is_hub_zero_tool_bg = agent.is_hub && is_hub_zero_tool_background(session);
        let is_hub_gatekeeper_bg = agent.is_hub && is_hub_gatekeeper_background(session);
        let is_hub_confined_bg = agent.is_hub
            && session.kind == SessionKind::Background
            && hub_brain.is_none()
            && !is_hub_zero_tool_bg
            && (is_hub_gatekeeper_bg || mode == RuntimeMode::ConsumerApp);

        if is_hub_zero_tool_bg {
            return SessionToolPlan {
                tools: Vec::new(),
                remote_device,
                include_host_paths,
                session_mcp_servers: Vec::new(),
                effective_prompt_workspace,
                is_lean_task,
                disabled_plugins,
                allow_direct_exec: false,
                effective_surface,
                mode,
                capability_plugin_enabled,
                include_credential_tool: false,
            };
        }

        // Split each optional group into a Round-0 *baseline* fixture (derived only from static
        // agent/pack/network/credential-store state) and the live `include_*` (baseline OR
        // mid-session activation). The baseline drives the fixed prefix; activations are
        // appended strictly at the tail so the tool array stays KV-cache prefix invariant.
        let is_project_owner = agent.persona.eq_ignore_ascii_case("project_owner");
        let (
            base_orchestration,
            base_memory,
            base_web,
            base_browser,
            base_credential,
            base_pty,
            has_mcp_baseline,
        ) = if is_hub_decision_main {
            (true, true, false, false, false, false, false)
        } else if let Some(role) = hub_brain {
            use crate::domain::HubBrainRole;
            match role {
                HubBrainRole::Ops => (true, false, false, false, false, false, false),
            }
        } else if is_hub_confined_bg {
            (true, false, false, false, false, false, false)
        } else if let Some(fork_role) = hub_fork_role {
            use crate::domain::HubForkRole;
            match fork_role {
                HubForkRole::Research => {
                    (false, true, !network_disabled, false, false, false, false)
                }
                HubForkRole::Forge => (
                    false,
                    false,
                    !network_disabled,
                    false,
                    true,
                    false,
                    !session_mcp_servers.is_empty(),
                ),
                HubForkRole::Action => (
                    false,
                    false,
                    false,
                    !network_disabled,
                    true,
                    true,
                    !session_mcp_servers.is_empty(),
                ),
                HubForkRole::General => (
                    false,
                    true,
                    !network_disabled,
                    false,
                    true,
                    true,
                    !session_mcp_servers.is_empty(),
                ),
            }
        } else {
            (
                agent.is_hub || (is_full_surface && !is_lean_task),
                agent.is_hub || (is_full_surface && !is_lean_task),
                !network_disabled
                    && (agent.is_hub || (is_full_surface && !is_lean_task) || cap_wants_web),
                !network_disabled && cap_wants_browser,
                has_saved_creds || cap_wants_cred,
                (is_full_surface && !is_lean_task && allow_direct_exec) || cap_wants_pty,
                !session_mcp_servers.is_empty(),
            )
        };

        let is_fixed_hub_surface = is_hub_decision_main
            || hub_brain.is_some()
            || is_hub_confined_bg
            || matches!(
                hub_fork_role,
                Some(crate::domain::HubForkRole::Research | crate::domain::HubForkRole::Forge)
            );
        let include_orchestration_tools =
            base_orchestration || (!is_fixed_hub_surface && has_activated("orchestration"));
        let include_memory_tools =
            base_memory || (!is_fixed_hub_surface && has_activated("memory"));
        let include_web_tools =
            base_web || (!is_fixed_hub_surface && !network_disabled && has_activated("web"));
        let include_browser_tools =
            base_browser || (!is_fixed_hub_surface && !network_disabled && has_activated("browser"));
        let include_credential_tool =
            base_credential || (!is_fixed_hub_surface && has_activated("credential"));
        let include_pty_tool =
            base_pty || (!is_fixed_hub_surface && has_activated("pty"));

        let base_device = if is_hub_decision_main || hub_brain.is_some() || is_hub_confined_bg {
            false
        } else if let Some(fork_role) = hub_fork_role {
            matches!(
                fork_role,
                crate::domain::HubForkRole::Action | crate::domain::HubForkRole::General
            )
        } else {
            (is_full_surface && !is_lean_task) || cap_wants_device
        };
        let include_device_tools =
            base_device || (!is_fixed_hub_surface && has_activated("device"));

        let extra_tools = if session.kind != SessionKind::Compact {
            self.extensions
                .extra_tool_definitions_for_session(agent, session.kind, &session.id)
        } else {
            Vec::new()
        };
        let has_deferred_device_tools = session.kind != SessionKind::Review
            && !include_device_tools
            && extra_tools.iter().any(|t| t.name == "device_control");
        let in_group_session = session.id.starts_with("group-")
            || session
                .parent_session_id
                .as_deref()
                .is_some_and(|p| p.starts_with("group-"));
        let has_deferred_group_tools = session.kind != SessionKind::Review
            && extra_tools.iter().any(|t| {
                is_group_tool_name(&t.name)
                    && (!in_group_session || !is_group_window_resident_tool(&t.name))
            });

        let include_activate_tools = !is_fixed_hub_surface
            && !matches!(session.kind, SessionKind::Compact | SessionKind::Review)
            && (is_project_owner
                || has_deferred_group_tools
                || has_deferred_device_tools
                || (!network_disabled && (!include_web_tools || !include_browser_tools))
                || !include_credential_tool
                || !include_pty_tool
                || !include_memory_tools
                || !include_orchestration_tools
                || !session.activated_tool_groups.is_empty());

        // Round-0 baseline profile: every flag is a static fixture, so the resulting prefix is
        // byte-identical regardless of how many groups get activated later in the session.
        let baseline_profile = ToolAssemblyProfile {
            kind: session.kind,
            is_hub: agent.is_hub,
            hub_brain: profile_back_brain,
            hub_fork_role,
            allow_fork,
            has_mcp_servers: has_mcp_baseline,
            allow_direct_exec,
            mode,
            include_web_tools: base_web,
            include_browser_tools: base_browser,
            include_credential_tool: base_credential,
            include_pty_tool: base_pty,
            include_memory_tools: base_memory,
            include_orchestration_tools: base_orchestration,
            include_activate_tools,
            activated_groups_order: Vec::new(),
            bash_include_credentials: base_credential,
        };
        let mut tools = tool_definitions_for_profile(&baseline_profile);
        if is_project_owner && matches!(session.kind, SessionKind::Main | SessionKind::Fork) {
            let def = crate::runtime::tool_defs::def_context_trim();
            if !tools.iter().any(|t| t.name == def.name) {
                tools.push(def);
            }
        }
        if !include_host_paths {
            tools.retain(|t| t.name != "symbols" && t.name != "pty");
        }
        if session.kind != SessionKind::Compact {
            let push_ext = |tools: &mut Vec<crate::llm::ToolDefinition>,
                            def: crate::llm::ToolDefinition| {
                if !tools.iter().any(|t| t.name == def.name) {
                    tools.push(def);
                }
            };
            // Baseline extension tools are placed once, here, and never move again.
            if base_memory && session.kind != SessionKind::Review {
                if let Some(kb_provider) = self.extensions.knowledge_provider() {
                    let caps = kb_provider.capabilities();
                    for def in pluggable_knowledge_tool_definitions(caps.supports_deep_research) {
                        push_ext(&mut tools, def);
                    }
                }
            }
            let defer_project_extras = is_project_owner;
            for ext_tool in &extra_tools {
                if is_group_tool_name(&ext_tool.name)
                    && (!in_group_session || !is_group_window_resident_tool(&ext_tool.name))
                {
                    continue;
                }
                if ext_tool.name == "browser_control" && !base_browser {
                    continue;
                }
                if ext_tool.name == "device_control" && !base_device {
                    continue;
                }
                if !base_memory
                    && matches!(
                        ext_tool.name.as_str(),
                        "experience_write" | "experience_recall"
                    )
                {
                    continue;
                }
                if defer_project_extras
                    && matches!(
                        ext_tool.name.as_str(),
                        "project_overview"
                            | "project_board"
                            | "project_workspace"
                            | "project_equip"
                            | "project_testcase"
                    )
                {
                    continue;
                }
                if (!is_full_surface || is_lean_task)
                    && !agent.is_hub
                    && !base_orchestration
                    && matches!(ext_tool.name.as_str(), "ask_choice" | "notify_user")
                {
                    continue;
                }
                push_ext(&mut tools, ext_tool.clone());
            }

            // Activated groups: append strictly at the tail in activation order (never re-sort).
            if session.kind != SessionKind::Review && !is_fixed_hub_surface {
                let mut seen_groups: Vec<String> = Vec::new();
                for raw in &session.activated_tool_groups {
                    let g = raw.trim().to_ascii_lowercase();
                    if g.is_empty() || seen_groups.iter().any(|x| x == &g) {
                        continue;
                    }
                    seen_groups.push(g.clone());
                    if g == "pty" && !include_host_paths {
                        continue;
                    }
                    let active_profile = ToolAssemblyProfile {
                        kind: session.kind,
                        is_hub: agent.is_hub,
                        hub_brain: profile_back_brain,
                        hub_fork_role,
                        allow_fork,
                        has_mcp_servers: false,
                        allow_direct_exec,
                        mode,
                        include_web_tools,
                        include_browser_tools,
                        include_credential_tool,
                        include_pty_tool,
                        include_memory_tools,
                        include_orchestration_tools,
                        include_activate_tools: false,
                        activated_groups_order: Vec::new(),
                        bash_include_credentials: base_credential,
                    };
                    append_optional_tool_group(&mut tools, &active_profile, &g);
                    match g.as_str() {
                        "memory" => {
                            if let Some(kb_provider) = self.extensions.knowledge_provider() {
                                let caps = kb_provider.capabilities();
                                for def in pluggable_knowledge_tool_definitions(
                                    caps.supports_deep_research,
                                ) {
                                    push_ext(&mut tools, def);
                                }
                            }
                            for ext_tool in &extra_tools {
                                if matches!(
                                    ext_tool.name.as_str(),
                                    "experience_write" | "experience_recall"
                                ) {
                                    push_ext(&mut tools, ext_tool.clone());
                                }
                            }
                        }
                        "browser" if !network_disabled => {
                            for ext_tool in &extra_tools {
                                if ext_tool.name == "browser_control" {
                                    push_ext(&mut tools, ext_tool.clone());
                                }
                            }
                        }
                        "device" => {
                            for ext_tool in &extra_tools {
                                if ext_tool.name == "device_control" {
                                    push_ext(&mut tools, ext_tool.clone());
                                }
                            }
                        }
                        "orchestration" => {
                            for ext_tool in &extra_tools {
                                if matches!(ext_tool.name.as_str(), "ask_choice" | "notify_user") {
                                    push_ext(&mut tools, ext_tool.clone());
                                }
                            }
                        }
                        "project" => {
                            for ext_tool in &extra_tools {
                                if matches!(
                                    ext_tool.name.as_str(),
                                    "project_overview"
                                        | "project_board"
                                        | "project_workspace"
                                        | "project_equip"
                                        | "project_testcase"
                                        | "project_task"
                                ) {
                                    push_ext(&mut tools, ext_tool.clone());
                                }
                            }
                        }
                        "group" => {
                            for ext_tool in &extra_tools {
                                if is_group_tool_name(&ext_tool.name) {
                                    push_ext(&mut tools, ext_tool.clone());
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        if session.kind != SessionKind::Compact {
            use crate::runtime::extensions::HubToolScope;
            let allows_for_plane =
                |plane: HubToolScope, tool_name: &str, fallback: &dyn Fn(&str) -> bool| -> bool {
                    if let Some(declared) = self.extensions.resolve_hub_tool_scope(tool_name) {
                        declared.contains(plane)
                    } else {
                        fallback(tool_name)
                    }
                };
            if is_hub_decision_main {
                tools.retain(|t| {
                    allows_for_plane(
                        HubToolScope::MAIN_DECISION,
                        &t.name,
                        &is_hub_decision_main_tool,
                    )
                });
            } else if let Some(role) = hub_brain {
                let plane = match role {
                    crate::domain::HubBrainRole::Ops => HubToolScope::OPS_BRAIN,
                };
                tools.retain(|t| {
                    allows_for_plane(plane, &t.name, &|n| hub_brain_tool_allowed(role, n))
                });
            } else if is_hub_gatekeeper_bg {
                tools.retain(|t| {
                    allows_for_plane(
                        HubToolScope::GATEKEEPER,
                        &t.name,
                        &hub_gatekeeper_tool_allowed,
                    )
                });
            } else if is_hub_confined_bg {
                tools.retain(|t| {
                    allows_for_plane(HubToolScope::OPS_BRAIN, &t.name, &|n| {
                        hub_brain_tool_allowed(crate::domain::HubBrainRole::Ops, n)
                    })
                });
            } else if let Some(fork_role) = hub_fork_role {
                let plane = match fork_role {
                    crate::domain::HubForkRole::Research => HubToolScope::FORK_RESEARCH,
                    crate::domain::HubForkRole::Forge => HubToolScope::FORK_FORGE,
                    crate::domain::HubForkRole::Action => HubToolScope::FORK_ACTION,
                    crate::domain::HubForkRole::General => HubToolScope::FORK_GENERAL,
                };
                tools.retain(|t| {
                    allows_for_plane(plane, &t.name, &|n| hub_fork_role_tool_allowed(fork_role, n))
                });
            } else if is_specialist_front_brain {
                // In ConsumerApp mode, every specialist's front brain (`main`) is a fast,
                // non-blocking human/external interface: keep read-only inspection, memory,
                // collaboration, and `brain_dispatch`, while routing all mutating file/shell
                // actions to the dynamically activated back brain (`brain-ops`) or background forks.
                tools.retain(|t| {
                    !matches!(
                        t.name.as_str(),
                        "write" | "edit" | "apply_patch" | "bash" | "pty"
                    )
                });
            }
        }
        SessionToolPlan {
            tools,
            remote_device,
            include_host_paths,
            session_mcp_servers,
            effective_prompt_workspace,
            is_lean_task,
            disabled_plugins,
            allow_direct_exec,
            effective_surface,
            mode,
            capability_plugin_enabled,
            include_credential_tool,
        }
    }

    /// Assemble the complete LLM context (`messages`, `tools`, and itemized `ContextBudget`)
    /// for a session turn without mutating disk or SQLite history.
    pub fn assemble(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        opts: AssembleOptions<'_>,
    ) -> Result<AssembledContext, DomainError> {
        let SessionToolPlan {
            tools,
            remote_device,
            include_host_paths,
            session_mcp_servers,
            effective_prompt_workspace,
            is_lean_task,
            disabled_plugins,
            allow_direct_exec,
            effective_surface,
            mode,
            capability_plugin_enabled,
            include_credential_tool,
        } = self.plan_session_tools(agent, session, opts.allow_fork, opts.tool_surface_override);
        let tools_tokens = estimate_tool_defs_tokens(&tools);

        // 1. Resolve mounted capabilities (1 capability per Fork/Compact window; light directory on Main)
        //    with 5-level model-aware variant routing and KV-cache-preserving session snapshot pinning.
        let mcp_section = if !matches!(session.kind, SessionKind::Compact | SessionKind::Review) {
            crate::runtime::mcp::render_mcp_prompt_section(&session_mcp_servers)
        } else {
            String::new()
        };
        let model_key = self.capability_snapshot_model_key(agent, session, opts.model_target);
        let (capability_prompt, mounted_capabilities, resolved_skills, fresh_capability_snapshot) =
            if let Some(explicit) = opts.explicit_capability_prompt {
                let trimmed = explicit.trim().to_owned();
                let ids = crate::domain::HubForkRole::plugin_capability(session.capability.as_deref())
                    .and_then(parse_capability_id)
                    .map(|id| vec![id.to_owned()])
                    .unwrap_or_default();
                (trimmed, ids, Vec::new(), None)
            } else if let Some(pinned) = opts.pinned_capability_snapshot.filter(|snap| {
                snap.session_watermark_seq == session.watermark_seq && snap.model_key == model_key
            }) {
                (
                    pinned.capability_prompt.clone(),
                    pinned.mounted_capabilities.clone(),
                    pinned.resolutions.clone(),
                    Some(pinned.clone()),
                )
            } else {
                let effective_cap =
                    crate::domain::HubForkRole::plugin_capability(session.capability.as_deref());
                let (mut rendered, ids, traces) = if session.kind != SessionKind::Main {
                    if let Some(cap_spec) = effective_cap {
                        self.capabilities
                            .render_window_plugin_for_model_with_paths(
                                cap_spec,
                                session.kind,
                                opts.model_target,
                                include_host_paths,
                            )?
                    } else {
                        (String::new(), Vec::new(), Vec::new())
                    }
                } else {
                    (String::new(), Vec::new(), Vec::new())
                };
                // 1b. Include 3-tier scoped skills, MCP directory, credentials section, and
                //     extension prompts inside `ResolvedCapabilitySnapshot` so mid-session rounds stay
                //     100% KV-cache invariant without re-reading disk on every tool iteration.
                if session.kind != SessionKind::Compact {
                    let include_agent_plugins =
                        session.kind == SessionKind::Main || effective_cap.is_none();
                    let scoped = self.capabilities.render_scoped_skills_for_window(
                        self.memory.paths(),
                        agent,
                        session.kind,
                        &disabled_plugins,
                        include_host_paths,
                        include_agent_plugins,
                    )?;
                    if !scoped.trim().is_empty() {
                        if !rendered.is_empty() {
                            rendered.push_str("\n\n");
                        }
                        rendered.push_str(&scoped);
                    }
                    if !mcp_section.is_empty() {
                        if !rendered.is_empty() {
                            rendered.push_str("\n\n");
                        }
                        rendered.push_str(&mcp_section);
                    }
                    if include_credential_tool {
                        if let Some(ref creds) = self.credentials {
                            let cred_section =
                                crate::runtime::credential_ops::render_credentials_prompt_section(
                                    creds, agent,
                                );
                            if !cred_section.is_empty() {
                                if !rendered.is_empty() {
                                    rendered.push_str("\n\n");
                                }
                                rendered.push_str(&cred_section);
                            }
                        }
                    }
                    if (is_lean_task
                        || (effective_surface == ToolSurfaceMode::Lean && allow_direct_exec))
                        && include_host_paths
                    {
                        let map_ws = if effective_prompt_workspace.is_dir() {
                            effective_prompt_workspace.clone()
                        } else {
                            self.resolve_local_cwd_for_context(agent, session)
                        };
                        let repo_map = render_compact_repo_map(&map_ws, 48);
                        if !repo_map.is_empty() {
                            if !rendered.is_empty() {
                                rendered.push_str("\n\n");
                            }
                            rendered.push_str(&repo_map);
                        }
                    }
                    for hook_prompt in self.extensions.extra_system_prompts_for_session(
                        agent,
                        session.kind,
                        &session.id,
                    ) {
                        if !rendered.is_empty() {
                            rendered.push_str("\n\n");
                        }
                        rendered.push_str(&hook_prompt);
                    }
                }
                let snap = ResolvedCapabilitySnapshot {
                    session_watermark_seq: session.watermark_seq,
                    model_key,
                    capability_prompt: rendered.clone(),
                    mounted_capabilities: ids.clone(),
                    resolutions: traces.clone(),
                };
                (rendered, ids, traces, Some(snap))
            };
        let capability_tokens = estimate_text_tokens(&capability_prompt);

        let context_tokens = opts
            .context_tokens_override
            .filter(|&n| n >= 200)
            .unwrap_or(self.policy.compact.context_tokens);
        let soft_threshold = self.policy.soft_threshold_for(context_tokens);
        let base_hard_threshold = self.policy.hard_threshold_for(context_tokens);
        let reserve = opts.max_output_tokens_reserve.unwrap_or(0);
        let hard_threshold = if reserve > 0 && context_tokens > reserve.saturating_mul(2) {
            base_hard_threshold.min(context_tokens.saturating_sub(reserve))
        } else {
            base_hard_threshold
        };
        let hot_memory_budget = self.policy.hot_memory_budget_for(context_tokens);

        // 2. Load & budget-cap Hot Memory (Compact window inspects target memory via tool instead).
        let (hot_memory, hot_memory_truncated) = if session.kind == SessionKind::Compact {
            (String::new(), false)
        } else if let Some(pinned) = opts.pinned_hot_memory {
            cap_markdown_to_budget(pinned, hot_memory_budget)
        } else {
            let raw_mem = self.memory.render_agent_hot_context(agent)?;
            cap_markdown_to_budget(&raw_mem, hot_memory_budget)
        };

        // 3. Compile layered System prompt (stable static prefix -> dynamic summary -> hot memory).
        let effective_acp_agents: &[String] = match remote_device.as_ref() {
            Some(dev) => &dev.available_acp_agents,
            None => opts.available_acp_agents,
        };
        let compiled = compile_system_prompt_with_surface(
            agent,
            session,
            &hot_memory,
            &effective_prompt_workspace,
            effective_acp_agents,
            (!capability_prompt.is_empty()).then_some(capability_prompt.as_str()),
            mode,
            capability_plugin_enabled,
            remote_device.as_ref(),
            effective_surface,
        );
        let system_static_tokens = estimate_text_tokens(&compiled.static_prefix);
        let summary_tokens = estimate_text_tokens(&compiled.summary_section);
        let hot_memory_tokens = estimate_text_tokens(&compiled.memory_section);

        // 4. Assemble session entries (with optional per-turn ephemeral tail notes replayed on the
        //    exact `user_seq` where they were injected, preserving 100% byte-identical KV prefix):
        //    - Default normal turns are strictly append-only (`PruneOptions::append_only()`) so
        //      upstream KV prefix caches hit 98-99% without mid-history mutations.
        //    - If a sticky `EmergencyPrefixAnchor` is already active for this compaction watermark,
        //      re-apply the exact frozen prefix cut so `seq <= prune_upto_seq` stays byte-identical
        //      and all newer entries append verbatim.
        let is_ephemeral_steering = |e: &crate::domain::SessionEntry| {
            e.role == MessageRole::User
                && (e.content.starts_with("[System continuation]")
                    || e.content.starts_with("[System focus]")
                    || e.content.starts_with("[System wrap-up]")
                    || e.content.starts_with("[Attention Gate]"))
        };
        let has_superseded_ephemeral = session.kind != SessionKind::Compact
            && session.entries.len() > 1
            && session.entries[..session.entries.len() - 1]
                .iter()
                .any(is_ephemeral_steering);
        let has_turn_notes = match opts.user_turn_notes {
            Some(notes)
                if session.kind != SessionKind::Compact
                    && !notes.is_empty()
                    && session
                        .entries
                        .iter()
                        .any(|e| e.role == MessageRole::User && notes.contains_key(&e.seq)) =>
            {
                true
            }
            _ => false,
        };
        let effective_entries: std::borrow::Cow<'_, [crate::domain::SessionEntry]> =
            if has_superseded_ephemeral || has_turn_notes {
                let last_idx = session.entries.len().saturating_sub(1);
                let owned = session
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(idx, e)| *idx == last_idx || !is_ephemeral_steering(e))
                    .map(|(_, e)| {
                        if let Some(notes) = opts.user_turn_notes {
                            if e.role == MessageRole::User {
                                if let Some(note) = notes.get(&e.seq) {
                                    let mut cloned = e.clone();
                                    if !cloned.content.is_empty() {
                                        cloned.content.push_str("\n\n");
                                    }
                                    cloned.content.push_str(note);
                                    return cloned;
                                }
                            }
                        }
                        e.clone()
                    })
                    .collect::<Vec<_>>();
                std::borrow::Cow::Owned(owned)
            } else {
                std::borrow::Cow::Borrowed(&session.entries)
            };
        let entries_slice: &[crate::domain::SessionEntry] = effective_entries.as_ref();

        let mut active_anchor = opts
            .emergency_anchor
            .filter(|a| a.session_watermark_seq == session.watermark_seq);
        let mut emergency_trimmed = false;
        let mut emergency_dropped_messages = 0usize;

        let mut prune_res = if session.kind == SessionKind::Compact {
            active_anchor = None;
            prune_entries_with_stats(entries_slice, PruneOptions::append_only())
        } else if let Some(anchor) = active_anchor {
            let (res, dropped) = apply_emergency_anchor(entries_slice, anchor);
            emergency_dropped_messages = dropped;
            emergency_trimmed = dropped > 0
                || res.stale_file_snapshots > 0
                || res.folded_tool_outputs > 0
                || res.folded_image_messages > 0;
            res
        } else {
            prune_entries_with_stats(entries_slice, self.policy.normal_prune_options())
        };

        let fixed_and_dynamic =
            system_static_tokens + tools_tokens + summary_tokens + hot_memory_tokens;

        // 5. Hard-watermark hysteresis emergency safety valve: prevent 400 context_length_exceeded
        //    even if a single marathon turn surges past 90%, while trimming to ~68% recovery budget
        //    and pinning an `EmergencyPrefixAnchor` so subsequent rounds return to 98%+ cache hit
        //    instead of thrashing on every round.
        if session.kind != SessionKind::Compact {
            let hard_conv_budget = compute_emergency_conversation_budget(
                context_tokens,
                hard_threshold,
                fixed_and_dynamic,
            );
            let effective_trim_threshold = if session.kind == SessionKind::Fork {
                soft_threshold
                    .min(hard_threshold)
                    .min(fork_hysteresis_cap_tokens())
            } else {
                hard_threshold
            };
            let max_conv_budget = compute_emergency_conversation_budget(
                context_tokens,
                effective_trim_threshold,
                fixed_and_dynamic,
            );
            let forced_budget = opts.force_emergency_trim_ratio.map(|ratio| {
                ((max_conv_budget as f32) * ratio.clamp(0.25, 0.85)).max(128.0) as usize
            });
            let conv_tokens = prune_res.pruned_tokens + prune_res.images_tokens;
            let trigger_budget = forced_budget.unwrap_or(max_conv_budget);
            if conv_tokens > trigger_budget && entries_slice.len() > 2 {
                let recovery_budget = forced_budget
                    .unwrap_or_else(|| compute_emergency_recovery_budget(max_conv_budget));
                let prev_drop_before_seq = active_anchor.and_then(|a| a.drop_before_seq);
                let prev_preserve_first_user_seq =
                    active_anchor.and_then(|a| a.preserve_first_user_seq);
                let prev_prune_upto_seq = active_anchor.map(|a| a.prune_upto_seq).unwrap_or(0);
                let unseen_tail_upto = if forced_budget.is_none() {
                    detect_unseen_tail_prune_upto(entries_slice, hard_conv_budget)
                } else {
                    None
                };
                let candidate_prune_upto = unseen_tail_upto
                    .unwrap_or_else(|| entries_slice.last().map(|e| e.seq).unwrap_or(0));
                let prune_upto_seq = candidate_prune_upto.max(prev_prune_upto_seq);
                let has_summary = session
                    .summary
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty());

                let (new_anchor, anchored_res, dropped) = plan_emergency_anchor_with_fallback(
                    entries_slice,
                    session.watermark_seq,
                    prune_upto_seq,
                    recovery_budget,
                    hard_conv_budget,
                    has_summary,
                    prev_drop_before_seq,
                    prev_preserve_first_user_seq,
                    forced_budget.is_none(),
                );
                if anchored_res.pruned_tokens + anchored_res.images_tokens < conv_tokens
                    || dropped > 0
                {
                    prune_res = anchored_res;
                    emergency_trimmed = true;
                    emergency_dropped_messages = dropped;
                    active_anchor = Some(new_anchor);
                } else if forced_budget.is_some() {
                    let aggressive = prune_entries_with_stats(
                        entries_slice,
                        PruneOptions {
                            keep_recent_entries: 0,
                            keep_recent_image_messages: 0,
                            keep_recent_reads: 0,
                            ..PruneOptions::emergency()
                        },
                    );
                    if aggressive.pruned_tokens + aggressive.images_tokens < conv_tokens {
                        prune_res = aggressive;
                        emergency_trimmed = true;
                    }
                }
            } else if forced_budget.is_some() && conv_tokens > trigger_budget {
                let aggressive = prune_entries_with_stats(
                    entries_slice,
                    PruneOptions {
                        keep_recent_entries: 0,
                        keep_recent_image_messages: 0,
                        keep_recent_reads: 0,
                        ..PruneOptions::emergency()
                    },
                );
                if aggressive.pruned_tokens + aggressive.images_tokens < conv_tokens {
                    prune_res = aggressive;
                    emergency_trimmed = true;
                }
            }
        }

        let total_tokens = fixed_and_dynamic + prune_res.pruned_tokens + prune_res.images_tokens;
        let pruned_saved_tokens = prune_res
            .raw_tokens
            .saturating_sub(prune_res.pruned_tokens + prune_res.images_tokens);

        let mut messages = Vec::with_capacity(prune_res.messages.len() + 1);
        messages.push(LlmMessage::system(compiled.full_text.clone()));
        messages.extend(prune_res.messages);
        sanitize_tool_call_pairs(&mut messages);

        let mut budget = ContextBudget {
            context_tokens,
            soft_threshold_tokens: soft_threshold,
            hard_threshold_tokens: hard_threshold,
            system_static_tokens,
            capability_tokens,
            tools_tokens,
            summary_tokens,
            hot_memory_tokens,
            entries_raw_tokens: prune_res.raw_tokens,
            entries_tokens: prune_res.pruned_tokens,
            images_tokens: prune_res.images_tokens,
            pruned_saved_tokens,
            total_tokens,
            usage_ratio: 0.0,
            soft_exceeded: false,
            hard_exceeded: false,
            stale_file_snapshots: prune_res.stale_file_snapshots,
            folded_tool_outputs: prune_res.folded_tool_outputs,
            folded_image_messages: prune_res.folded_image_messages,
            hot_memory_truncated,
            emergency_trimmed,
            emergency_dropped_messages,
            mounted_capabilities,
            resolved_skills,
        };

        let effective = budget.effective_watermark_tokens();
        budget.usage_ratio = if context_tokens == 0 {
            0.0
        } else {
            (effective as f32) / (context_tokens as f32)
        };
        budget.soft_exceeded = effective >= soft_threshold;
        budget.hard_exceeded = effective >= hard_threshold;

        Ok(AssembledContext {
            system_prompt: compiled.full_text,
            messages,
            tools,
            budget,
            emergency_anchor: active_anchor,
            capability_snapshot: fresh_capability_snapshot,
        })
    }
}

#[cfg(test)]
mod decision_main_tool_tests {
    use super::is_hub_decision_main_tool;

    #[test]
    fn hub_decision_main_whitelist_accepts_hub_companion_and_schedule() {
        assert!(
            is_hub_decision_main_tool("hub_companion"),
            "`hub_companion` must be part of the hub decision-main tool whitelist"
        );
        assert!(
            is_hub_decision_main_tool("schedule"),
            "`schedule` must be part of the hub decision-main tool whitelist"
        );
    }

    #[test]
    fn hub_decision_main_whitelist_rejects_non_decision_tools() {
        for name in [
            "read",
            "bash",
            "write",
            "edit",
            "apply_patch",
            "pty",
            "web_search",
            "hub_overview",
            "hub_evolve",
            "hub_fitness",
            "browser_control",
            "mcp_call",
            "activate_tools",
            "hub_companion_x",
            "scheduled",
        ] {
            assert!(
                !is_hub_decision_main_tool(name),
                "`{name}` must NOT be treated as a hub decision-main tool"
            );
        }
    }
}

#[cfg(test)]
mod fork_role_tool_tests {
    use super::hub_fork_role_tool_allowed;
    use crate::domain::HubForkRole;

    #[test]
    fn general_fork_role_denies_governance_control_tools() {
        for name in [
            "hub_decide_choice",
            "hub_decide_approval",
            "hub_escalate_to_user",
            "decision_resolve",
            "hub_manage_autonomy",
            "hub_trigger_evolution",
            "hub_evolve",
            "hub_manage_experts",
            "hub_manage_plugins",
            "hub_manage_projects",
            "hub_manage_tasks",
            "brain_dispatch",
            "directive_report",
            "hub_orchestrate",
            "hub_queue",
            "hub_task_create",
            "hub_manage_schedules",
            "hub_strategic_mind",
            "hub_fitness",
            "hub_patrol_sessions",
            "hub_session_list",
            "hub_briefing",
            "hub_overview",
            "hub_companion",
            "hub_future_unlisted_control_tool",
            "agent_foundry",
            "capability_registry",
            "capability_forge",
            "memory_write",
            "collab_send",
            "dag_board",
            "window_attention",
        ] {
            assert!(
                !hub_fork_role_tool_allowed(HubForkRole::General, name),
                "`{name}` must NOT be exposed to a General fork (governance / approval control plane)"
            );
        }
    }

    #[test]
    fn general_fork_role_allows_ordinary_work_tools() {
        for name in [
            "read",
            "glob",
            "grep",
            "symbols",
            "write",
            "edit",
            "apply_patch",
            "bash",
            "pty",
            "web_search",
            "shared_memory",
            "branch_merge",
            "session_done",
            "activate_tools",
        ] {
            assert!(
                hub_fork_role_tool_allowed(HubForkRole::General, name),
                "`{name}` must stay available to a General fork"
            );
        }
    }
}
