use std::collections::HashSet;

use super::*;

use crate::llm::ToolDefinition;
use crate::runtime::tool_defs::{
    bridge_advertised_tool_definitions, bridge_advertised_tool_definitions_for_context,
    bridge_tool_definitions,
};
use crate::runtime::tools::{classify_tool_safety, ToolSafetyClass};

/// API-engine tools never re-exposed over the ACP MCP bridge: local workspace tools the external
/// engine already covers with its own built-ins (`read`/`write`/`bash`/...), plus API-turn-loop-only
/// tools whose effect does not exist for an ACP process (`activate_tools` mutates the API tool array,
/// `context_trim` edits API history, `session_done` closes an API fork window, `mcp_call` proxies
/// session MCP servers that ACP already receives natively via `mcpServers`).
const ACP_ENGINE_NATIVE_TOOLS: &[&str] = &[
    "read",
    "write",
    "edit",
    "apply_patch",
    "glob",
    "grep",
    "bash",
    "pty",
    "symbols",
    "session_done",
    "activate_tools",
    "context_trim",
    "mcp_call",
];

impl Runtime {
    /// API-parity tool set exposed to an ACP agent over the MCP bridge (on top of the native
    /// `bridge_tool_definitions()` and Brain/Hands `hands_*` tools): exactly the tools the API
    /// engine would assemble for `(agent, session)`, minus engine-native/API-only tools and names
    /// already served by the native bridge list. Also the authorization set for `tools/call`.
    pub(crate) fn bridge_parity_tool_definitions(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
    ) -> Vec<ToolDefinition> {
        let native: HashSet<String> = bridge_tool_definitions()
            .into_iter()
            .map(|def| def.name)
            .collect();
        // `allow_fork = true` mirrors the API turn loop for a top-level turn (`fork_depth == 0`);
        // ACP has no `activate_tools`, so expand all legally activatable optional groups behind
        // the zero-Turn-0-bloat `mcp_call` catalog (`list_host` / `describe_host` / `call_host`).
        self.context
            .acp_bridge_tool_definitions(agent, session, true)
            .into_iter()
            .filter(|def| {
                !ACP_ENGINE_NATIVE_TOOLS.contains(&def.name.as_str())
                    && !def.name.starts_with("hands_")
                    && !native.contains(&def.name)
            })
            .collect()
    }

    /// Configure the loopback HTTP MCP bridge endpoint exposed by this server so external ACP
    /// subprocesses can call Astmora's native `memory_recall`, `memory_write`, and `schedule`.
    pub fn configure_mcp_bridge(
        &self,
        base_url: impl Into<String>,
        bearer_token: impl Into<String>,
    ) {
        let base = base_url.into().trim_end_matches('/').to_owned();
        let token = bearer_token.into().trim().to_owned();
        if base.is_empty() || token.is_empty() {
            return;
        }
        *self.mcp_bridge.lock().expect("mcp bridge mutex poisoned") = Some((base, token));
    }

    pub fn mcp_bridge_config(&self) -> Option<(String, String)> {
        self.mcp_bridge
            .lock()
            .expect("mcp bridge mutex poisoned")
            .clone()
    }

    pub fn mcp_bridge_token(&self) -> Option<String> {
        self.mcp_bridge
            .lock()
            .expect("mcp bridge mutex poisoned")
            .as_ref()
            .map(|(_, tok)| tok.clone())
    }

    /// Execute one of the core or Brain/Hands-split tools exposed to external ACP subprocesses
    /// through the built-in loopback HTTP MCP bridge (`POST /api/mcp/{agent_id}`).
    pub async fn invoke_bridge_tool(
        &self,
        agent_id: &str,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutput, DomainError> {
        self.invoke_bridge_tool_with_context(
            agent_id,
            tool_name,
            args,
            &McpBridgeContext::default(),
        )
        .await
    }

    pub async fn invoke_bridge_tool_with_context(
        &self,
        agent_id: &str,
        tool_name: &str,
        args: &Value,
        ctx: &McpBridgeContext,
    ) -> Result<ToolExecutionOutput, DomainError> {
        let agent = self.agents.get(agent_id)?;
        if tool_name == "mcp_call" {
            return Ok(self.exec_bridge_catalog(&agent, ctx, args).await);
        }
        self.dispatch_bridge_tool(&agent, tool_name, args, ctx).await
    }

    fn is_bridge_read_only(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        ctx: &McpBridgeContext,
    ) -> bool {
        let session_read_only = session
            .acp_mode
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("plan") || m.eq_ignore_ascii_case("read-only"));
        let agent_read_only = agent
            .permission_mode
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("read_only"));
        let policy_read_only = self.security_policy().mode == PermissionMode::ReadOnly;
        ctx.read_only || session_read_only || agent_read_only || policy_read_only
    }

    async fn resolve_bridge_session(
        &self,
        agent: &AgentConfig,
        session_id: &str,
    ) -> Result<HotSession, DomainError> {
        let trimmed = session_id.trim();
        if trimmed.is_empty() || trimmed == MAIN_SESSION_ID {
            return Ok(self
                .sessions
                .get(&agent.id, MAIN_SESSION_ID)
                .await
                .unwrap_or_else(|_| HotSession::new_main(&agent.id)));
        }
        self.sessions.get(&agent.id, trimmed).await
    }

    pub(crate) async fn bridge_advertised_tools_for_session(
        &self,
        agent: &AgentConfig,
        ctx: &McpBridgeContext,
    ) -> Vec<ToolDefinition> {
        let is_split = ctx.hands_mode != McpHandsMode::None;
        let defs = bridge_advertised_tool_definitions_for_context(is_split, ctx.read_only);
        if !agent.is_hub {
            return defs;
        }
        let session_id = ctx.session_id.as_deref().unwrap_or(MAIN_SESSION_ID);
        let Ok(session) = self.resolve_bridge_session(agent, session_id).await else {
            return Vec::new();
        };
        let allowed: HashSet<String> = self
            .context
            .acp_bridge_tool_definitions(agent, &session, true)
            .into_iter()
            .map(|d| d.name)
            .collect();
        if allowed.is_empty() {
            return Vec::new();
        }
        defs.into_iter()
            .filter(|def| def.name == "mcp_call" || allowed.contains(&def.name))
            .collect()
    }

    /// Executes one bridge tool. Catalog actions call this directly so `mcp_call`
    /// does not recurse through `invoke_bridge_tool_with_context`.
    async fn dispatch_bridge_tool(
        &self,
        agent: &AgentConfig,
        tool_name: &str,
        args: &Value,
        ctx: &McpBridgeContext,
    ) -> Result<ToolExecutionOutput, DomainError> {
        let session_id = ctx.session_id.as_deref().unwrap_or(MAIN_SESSION_ID);
        let session = self.resolve_bridge_session(agent, session_id).await?;
        let read_only = self.is_bridge_read_only(agent, &session, ctx);

        if agent.is_hub
            && matches!(
                tool_name,
                "memory_recall"
                    | "memory_write"
                    | "memory_deep_recall"
                    | "kb_tree"
                    | "kb_search"
                    | "kb_read_section"
                    | "kb_deep_research"
                    | "schedule"
            )
            && !self
                .context
                .acp_bridge_tool_definitions(agent, &session, true)
                .iter()
                .any(|def| def.name == tool_name)
        {
            return Ok(ToolExecutionOutput::err(format!(
                "tool `{tool_name}` is not allowed for this session role/mode"
            )));
        }

        match tool_name {
            "memory_recall" => {
                return Ok(self.exec_memory_recall(agent, session_id, args).await);
            }
            "memory_write" => {
                if read_only {
                    return Ok(ToolExecutionOutput::err(
                        "`memory_write` denied: session or agent is in read-only mode",
                    ));
                }
                return Ok(self.exec_memory_write(agent, session_id, args).await);
            }
            "memory_deep_recall" => {
                return Ok(self.exec_memory_deep_recall(agent, session_id, args).await);
            }
            "kb_tree" => {
                return Ok(self.exec_kb_tree(agent, session_id, args).await);
            }
            "kb_search" => {
                return Ok(self.exec_kb_search(agent, session_id, args).await);
            }
            "kb_read_section" => return Ok(self.exec_kb_read_section(args).await),
            "kb_deep_research" => {
                return Ok(self.exec_kb_deep_research(agent, session_id, args).await);
            }
            "schedule" => {
                if read_only
                    && classify_tool_safety("schedule", args)
                        != ToolSafetyClass::ReadOnlySpeculative
                {
                    return Ok(ToolExecutionOutput::err(
                        "`schedule` denied: session or agent is in read-only mode",
                    ));
                }
                return Ok(self.exec_schedule(agent, args, None));
            }
            "collab_send" => {
                let collab_allowed = !agent.is_hub
                    && self
                        .context
                        .acp_bridge_tool_definitions(agent, &session, true)
                        .iter()
                        .any(|def| def.name == "collab_send");
                if !collab_allowed {
                    return Ok(ToolExecutionOutput::err(
                        "`collab_send` is not allowed for this agent or session",
                    ));
                }
                if read_only
                    && classify_tool_safety("collab_send", args)
                        != ToolSafetyClass::ReadOnlySpeculative
                {
                    return Ok(ToolExecutionOutput::err(
                        "`collab_send` denied: session or agent is in read-only mode",
                    ));
                }
                let (_cancel_tx, mut cancel_rx) = watch::channel(false);
                let trace = CollabTrace::default();
                return Ok(self
                    .exec_collab_send(agent, &session, args, None, &mut cancel_rx, &trace)
                    .await);
            }
            _ => {}
        }

        // API-parity tools (hub meta-tools, orchestration, web, ...): authorized only when the API
        // engine would expose the same tool to this agent/session, then executed through the same
        // `dispatch_tool` pipeline (hooks, review/approval, security policy, audit).
        if self
            .bridge_parity_tool_definitions(agent, &session)
            .iter()
            .any(|def| def.name == tool_name)
        {
            if read_only
                && classify_tool_safety(tool_name, args)
                    != ToolSafetyClass::ReadOnlySpeculative
            {
                return Ok(ToolExecutionOutput::err(format!(
                    "`{tool_name}` denied: session or agent is in read-only mode"
                )));
            }
            let base_cwd = self.resolve_session_cwd(agent, &session);
            let (_cancel_tx, mut cancel_rx) = watch::channel(false);
            let call = ToolCall {
                id: format!("mcp-bridge-{}", uuid::Uuid::new_v4()),
                name: tool_name.to_owned(),
                arguments: args.clone(),
            };
            return Ok(self
                .dispatch_tool(
                    agent,
                    &session,
                    &call,
                    &base_cwd,
                    None,
                    &mut cancel_rx,
                    0,
                    &CollabTrace::default(),
                )
                .await);
        }

        let canonical = match tool_name {
            "hands_read" | "read" => "read",
            "hands_write" | "write" => "write",
            "hands_edit" | "edit" => "edit",
            "hands_apply_patch" | "apply_patch" => "apply_patch",
            "hands_glob" | "glob" => "glob",
            "hands_grep" | "grep" => "grep",
            "hands_bash" | "bash" => "bash",
            other => {
                return Ok(ToolExecutionOutput::err(format!(
                    "unsupported Astmora MCP bridge tool '{other}'"
                )));
            }
        };

        let is_mutating = matches!(canonical, "write" | "edit" | "apply_patch" | "bash");
        let hub_brain = if agent.is_hub {
            crate::domain::HubBrainRole::from_session_id(&session.id)
        } else {
            None
        };
        let hub_fork_role = if agent.is_hub && session.kind == SessionKind::Fork {
            crate::domain::HubForkRole::from_capability(session.capability.as_deref())
        } else {
            None
        };
        let is_hub_readonly_workspace_session = agent.is_hub
            && (session.kind == SessionKind::Main
                || matches!(hub_brain, Some(crate::domain::HubBrainRole::Ops))
                || hub_fork_role.is_some_and(crate::domain::HubForkRole::denies_workspace_fs_write));
        let guard_mutating_hands = || -> Option<ToolExecutionOutput> {
            if !is_mutating {
                return None;
            }
            if is_hub_readonly_workspace_session {
                let scope = if session.kind == SessionKind::Main {
                    "intelligence-hub main session".to_owned()
                } else {
                    format!("read-only intelligence-hub session `{}`", session.id)
                };
                return Some(ToolExecutionOutput::err(format!(
                    "`{tool_name}` denied in {scope}: delegate mutating work via `session_open` / `hub_orchestrate` / `hub_queue`"
                )));
            }
            if read_only {
                return Some(ToolExecutionOutput::err(format!(
                    "`{tool_name}` denied: session or agent is in read-only mode"
                )));
            }
            None
        };

        match &ctx.hands_mode {
            McpHandsMode::None => Ok(ToolExecutionOutput::err(format!(
                "`{tool_name}` is only available in Brain/Hands split ACP sessions"
            ))),
            McpHandsMode::RemoteDevice(device_id) => {
                if let Some(err) = guard_mutating_hands() {
                    return Ok(err);
                }
                let base_cwd = self.resolve_session_cwd(agent, &session);
                let (_cancel_tx, mut cancel_rx) = watch::channel(false);
                if let Err(reason) = self
                    .enforce_security_policy(
                        agent,
                        &session,
                        canonical,
                        args,
                        &base_cwd,
                        &None,
                        &mut cancel_rx,
                    )
                    .await
                {
                    return Ok(ToolExecutionOutput::err(reason));
                }
                if matches!(canonical, "read" | "grep")
                    && self.is_center_host_tool_output_path(args)
                {
                    return Ok(self
                        .execute_local_workspace_tool(
                            agent,
                            &session,
                            None,
                            canonical,
                            args,
                            &self.workspace_root,
                            None,
                            &None,
                            &mut cancel_rx,
                        )
                        .await
                        .unwrap_or_else(|| {
                            ToolExecutionOutput::err(format!("unsupported local tool `{tool_name}`"))
                        }));
                }
                let tool_ctx = ToolContext {
                    agent: agent.clone(),
                    session_id: session.id.clone(),
                    session_kind: session.kind,
                    base_cwd,
                    workspace_root: self.workspace_root.clone(),
                    origin_device: self.get_session_origin_device(&agent.id, &session.id),
                };
                Ok(match self.extensions.remote_workspace_executor() {
                    Some(exec) => exec.execute(device_id, &tool_ctx, canonical, args).await,
                    None => ToolExecutionOutput::err(format!(
                        "hands target '{device_id}' requires a remote workspace executor, but none is configured"
                    )),
                })
            }
            McpHandsMode::LocalHost => {
                if let Some(err) = guard_mutating_hands() {
                    return Ok(err);
                }
                let base_cwd = self.resolve_session_cwd(agent, &session);
                let (_cancel_tx, mut cancel_rx) = watch::channel(false);
                let bash_sandbox = match self
                    .enforce_security_policy(
                        agent,
                        &session,
                        canonical,
                        args,
                        &base_cwd,
                        &None,
                        &mut cancel_rx,
                    )
                    .await
                {
                    Ok(sb) => sb,
                    Err(reason) => return Ok(ToolExecutionOutput::err(reason)),
                };
                Ok(self
                    .execute_local_workspace_tool(
                        agent,
                        &session,
                        None,
                        canonical,
                        args,
                        &base_cwd,
                        bash_sandbox,
                        &None,
                        &mut cancel_rx,
                    )
                    .await
                    .unwrap_or_else(|| {
                        ToolExecutionOutput::err(format!("unknown hands tool '{canonical}'"))
                    }))
            }
        }
    }

    async fn exec_bridge_catalog(
        &self,
        agent: &AgentConfig,
        ctx: &McpBridgeContext,
        args: &Value,
    ) -> ToolExecutionOutput {
        let action = catalog_arg(args, "action")
            .unwrap_or("list_servers")
            .to_ascii_lowercase();
        let session_id = ctx.session_id.as_deref().unwrap_or(MAIN_SESSION_ID);
        let session = match self.resolve_bridge_session(agent, session_id).await {
            Ok(s) => s,
            Err(err) => return ToolExecutionOutput::err(err.to_string()),
        };
        match action.as_str() {
            "list_host" => {
                let tools: Vec<Value> = self
                    .hidden_host_tools(agent, &session)
                    .into_iter()
                    .map(|def| {
                        json!({
                            "name": def.name,
                            "description": one_line(&def.description),
                            // Compact parameter signature so ACP agents can call high-frequency
                            // host tools without an extra `describe_host` round-trip.
                            "params_hint": params_hint(&def.parameters),
                        })
                    })
                    .collect();
                ToolExecutionOutput::ok_json(json!({ "ok": true, "tools": tools }))
            }
            "describe_host" => {
                let Some(name) = catalog_arg(args, "tool_name").or_else(|| catalog_arg(args, "name"))
                else {
                    return ToolExecutionOutput::err("missing required parameter: tool_name");
                };
                match self
                    .hidden_host_tools(agent, &session)
                    .into_iter()
                    .find(|def| def.name == name)
                {
                    Some(def) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "name": def.name,
                        "description": def.description,
                        "parameters": def.parameters,
                    })),
                    None => ToolExecutionOutput::err(format!(
                        "host tool '{name}' is not available to this agent"
                    )),
                }
            }
            "call_host" => {
                let Some(name) = catalog_arg(args, "tool_name").or_else(|| catalog_arg(args, "name"))
                else {
                    return ToolExecutionOutput::err("missing required parameter: tool_name");
                };
                if name == "mcp_call" {
                    return ToolExecutionOutput::err("mcp_call cannot call itself");
                }
                let arguments = match args.get("arguments") {
                    None | Some(Value::Null) => json!({}),
                    Some(v @ Value::Object(_)) => v.clone(),
                    Some(_) => {
                        return ToolExecutionOutput::err(
                            "parameter `arguments` must be a JSON object",
                        );
                    }
                };
                match self
                    .dispatch_bridge_tool(agent, name, &arguments, ctx)
                    .await
                {
                    Ok(out) => out,
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            "read" | "write" | "edit" | "apply_patch" | "glob" | "grep" | "bash" => {
                let effective_args = extract_hands_catalog_args(args);
                match self
                    .dispatch_bridge_tool(agent, &action, &effective_args, ctx)
                    .await
                {
                    Ok(out) => out,
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            _ => {
                if action == "call_tool" && self.is_bridge_read_only(agent, &session, ctx) {
                    return ToolExecutionOutput::err(
                        "`mcp_call(action=\"call_tool\")` denied: session or agent is in read-only mode",
                    );
                }
                let scope = crate::domain::HubForkRole::plugin_capability(session.capability.as_deref())
                    .and_then(crate::capability::parse_capability_id);
                let (_cancel_tx, mut cancel_rx) = watch::channel(false);
                let mut out = self
                    .exec_mcp_call_scoped(agent, &session, args, &mut cancel_rx, scope)
                    .await;
                if action == "list_servers" && out.ok {
                    if let Ok(mut parsed) = serde_json::from_str::<Value>(&out.content) {
                        let empty_servers = parsed
                            .get("servers")
                            .and_then(Value::as_array)
                            .is_some_and(Vec::is_empty);
                        if empty_servers
                            && self
                                .hidden_host_tools(agent, &session)
                                .iter()
                                .any(|t| t.name == "app_call")
                        {
                            if let Some(obj) = parsed.as_object_mut() {
                                obj.insert(
                                    "workbench_apps_hint".to_owned(),
                                    json!("No external MCP servers mounted. Installed Astmora Workbench Apps (e.g. mijia-home, ops-studio, astmora-studio) are directly callable via mcp_call(action='call_host', tool_name='app_call', arguments={'action':'list'|'methods'|'call', ...}) without spawning a fork."),
                                );
                                out = ToolExecutionOutput::ok_json(parsed);
                            }
                        }
                    }
                }
                out
            }
        }
    }

    fn hidden_host_tools(&self, agent: &AgentConfig, session: &HotSession) -> Vec<ToolDefinition> {
        let advertised: HashSet<String> = bridge_advertised_tool_definitions()
            .into_iter()
            .map(|def| def.name)
            .collect();
        let mut defs = bridge_tool_definitions();
        defs.extend(self.bridge_parity_tool_definitions(agent, session));
        if agent.is_hub {
            let hub_allowed: HashSet<String> = self
                .context
                .acp_bridge_tool_definitions(agent, session, true)
                .into_iter()
                .map(|d| d.name)
                .collect();
            defs.retain(|def| hub_allowed.contains(&def.name));
        }
        defs.retain(|def| !advertised.contains(&def.name));
        defs.sort_by(|left, right| left.name.cmp(&right.name));
        defs.dedup_by(|left, right| left.name == right.name);
        defs
    }
}

fn extract_hands_catalog_args(args: &Value) -> Value {
    let Some(nested) = args.get("arguments").and_then(Value::as_object) else {
        return args.clone();
    };
    let mut merged = nested.clone();
    if let Some(top) = args.as_object() {
        for (k, v) in top {
            if k != "action" && k != "arguments" && !merged.contains_key(k) {
                merged.insert(k.clone(), v.clone());
            }
        }
    }
    Value::Object(merged)
}

fn catalog_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn one_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let mut chars = line.chars();
    let clipped: String = chars.by_ref().take(180).collect();
    if chars.next().is_some() {
        format!("{clipped}…")
    } else {
        clipped
    }
}

/// Render a compact, human-readable parameter signature from a JSON Schema object
/// (`properties` + `required`), e.g. `action(list|get|update), project_id?, limit?`.
/// Kept short on purpose: it replaces a full `describe_host` round-trip for the
/// common case while the complete schema stays available via `describe_host`.
fn params_hint(schema: &Value) -> String {
    const MAX_HINT_CHARS: usize = 260;
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return String::new();
    };
    let required: std::collections::HashSet<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut parts: Vec<String> = Vec::new();
    for (name, spec) in props {
        let mut part = name.clone();
        if let Some(values) = spec.get("enum").and_then(Value::as_array) {
            let opts: Vec<&str> = values.iter().filter_map(Value::as_str).collect();
            if !opts.is_empty() {
                part.push_str(&format!("({})", opts.join("|")));
            }
        } else if let Some(ty) = spec.get("type").and_then(Value::as_str) {
            part.push_str(&format!(":{ty}"));
        }
        if !required.contains(name.as_str()) {
            part.push('?');
        }
        parts.push(part);
    }
    let mut hint = parts.join(", ");
    if hint.chars().count() > MAX_HINT_CHARS {
        let mut chars = hint.chars();
        let clipped: String = chars.by_ref().take(MAX_HINT_CHARS).collect();
        hint = format!("{clipped}…");
    }
    hint
}
