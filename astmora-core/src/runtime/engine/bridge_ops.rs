use super::*;

impl Runtime {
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
        match tool_name {
            "memory_recall" => {
                let session_id = ctx.session_id.as_deref().unwrap_or(MAIN_SESSION_ID);
                return Ok(self.exec_memory_recall(&agent, session_id, args).await);
            }
            "memory_write" => {
                let session_id = ctx.session_id.as_deref().unwrap_or(MAIN_SESSION_ID);
                return Ok(self.exec_memory_write(&agent, session_id, args).await);
            }
            "memory_deep_recall" => {
                let session_id = ctx.session_id.as_deref().unwrap_or(MAIN_SESSION_ID);
                return Ok(self.exec_memory_deep_recall(&agent, session_id, args).await);
            }
            "kb_search" => {
                let session_id = ctx.session_id.as_deref().unwrap_or(MAIN_SESSION_ID);
                return Ok(self.exec_kb_search(&agent, session_id, args).await);
            }
            "kb_read_section" => return Ok(self.exec_kb_read_section(args).await),
            "kb_deep_research" => {
                let session_id = ctx.session_id.as_deref().unwrap_or(MAIN_SESSION_ID);
                return Ok(self.exec_kb_deep_research(&agent, session_id, args).await);
            }
            "schedule" => return Ok(self.exec_schedule(&agent, args, None)),
            "collab_send" => {
                let session_id = ctx.session_id.as_deref().unwrap_or(MAIN_SESSION_ID);
                let session = self
                    .sessions
                    .get(&agent.id, session_id)
                    .await
                    .ok()
                    .unwrap_or_else(|| HotSession::new_main(&agent.id));
                let (_cancel_tx, mut cancel_rx) = watch::channel(false);
                let trace = CollabTrace::default();
                return Ok(self
                    .exec_collab_send(&agent, &session, args, None, &mut cancel_rx, &trace)
                    .await);
            }
            _ => {}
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

        let session_id = ctx.session_id.as_deref().unwrap_or(MAIN_SESSION_ID);
        let session = self
            .sessions
            .get(&agent.id, session_id)
            .await
            .ok()
            .unwrap_or_else(|| HotSession::new_main(&agent.id));

        let session_read_only = session
            .acp_mode
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("plan") || m.eq_ignore_ascii_case("read-only"));
        let agent_read_only = agent
            .permission_mode
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("read_only"));
        let policy_read_only = self.security_policy().mode == PermissionMode::ReadOnly;
        let is_mutating = matches!(canonical, "write" | "edit" | "apply_patch" | "bash");

        match &ctx.hands_mode {
            McpHandsMode::None => Ok(ToolExecutionOutput::err(format!(
                "`{tool_name}` is only available in Brain/Hands split ACP sessions"
            ))),
            McpHandsMode::RemoteDevice(device_id) => {
                if is_mutating && (session_read_only || agent_read_only || policy_read_only) {
                    return Ok(ToolExecutionOutput::err(format!(
                        "`{tool_name}` denied: session or agent is in read-only mode"
                    )));
                }
                let base_cwd = self.resolve_session_cwd(&agent, &session);
                let tool_ctx = ToolContext {
                    agent: agent.clone(),
                    session_id: session.id.clone(),
                    session_kind: session.kind,
                    base_cwd,
                    workspace_root: self.workspace_root.clone(),
                };
                Ok(match self.extensions.remote_workspace_executor() {
                    Some(exec) => exec.execute(device_id, &tool_ctx, canonical, args).await,
                    None => ToolExecutionOutput::err(format!(
                        "hands target '{device_id}' requires a remote workspace executor, but none is configured"
                    )),
                })
            }
            McpHandsMode::LocalHost => {
                if is_mutating && session_read_only {
                    return Ok(ToolExecutionOutput::err(format!(
                        "`{tool_name}` denied: session is in read-only mode"
                    )));
                }
                let base_cwd = self.resolve_session_cwd(&agent, &session);
                let (_cancel_tx, mut cancel_rx) = watch::channel(false);
                let bash_sandbox = match self
                    .enforce_security_policy(
                        &agent,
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
                        &agent,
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
}
