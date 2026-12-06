use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use serde_json::{json, Value};
use tokio::{
    io::AsyncWriteExt,
    process::Command,
    sync::{mpsc, watch},
};

use crate::{
    capability::ResolvedPluginHook,
    domain::{AgentConfig, HotSession},
    runtime::{
        events::RuntimeEvent,
        extensions::{ToolApprovalPrompt, ToolContext},
        policy_file::wildcard_match,
        security::{ReviewStageSpec, RiskLevel},
        tools::ToolExecutionOutput,
        Runtime,
    },
};

const DEFAULT_PLUGIN_HOOK_TIMEOUT_SECS: u64 = 15;
const MAX_HOOK_ERROR_CHARS: usize = 2048;

#[derive(Clone, Debug)]
pub(in crate::runtime) enum PluginBeforeOutcome {
    Allow { args: Value, audit_decision: String },
    AskApproval(Box<ToolApprovalPrompt>),
    Deny(String),
}

pub fn plugin_hook_matches(matcher: Option<&str>, tool_name: &str, args: &Value) -> bool {
    let Some(raw) = matcher.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    if raw == "*" {
        return true;
    }
    if let Some((tool_pat, arg_pat)) = raw.split_once(':') {
        let tool_pat = tool_pat.trim();
        let arg_pat = arg_pat.trim();
        if !wildcard_match(tool_pat, tool_name) {
            return false;
        }
        if arg_pat.is_empty() || arg_pat == "*" {
            return true;
        }
        let arg_text = extract_matchable_arg_text(tool_name, args);
        wildcard_match(arg_pat, &arg_text)
    } else {
        wildcard_match(raw, tool_name)
    }
}

fn extract_matchable_arg_text(tool_name: &str, args: &Value) -> String {
    if matches!(tool_name, "bash" | "pty") {
        if let Some(cmd) = args.get("command").and_then(Value::as_str) {
            return cmd.to_owned();
        }
    }
    if let Some(s) = args
        .get("command")
        .or_else(|| args.get("path"))
        .or_else(|| args.get("url"))
        .and_then(Value::as_str)
    {
        return s.to_owned();
    }
    args.to_string()
}

fn parse_risk_level(raw: Option<&str>, default: RiskLevel) -> RiskLevel {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("low") => RiskLevel::Low,
        Some("medium") => RiskLevel::Medium,
        Some("high") => RiskLevel::High,
        Some("critical") => RiskLevel::Critical,
        _ => default,
    }
}

fn parse_allowed_decisions_json(val: Option<&Value>, fallback: &[String]) -> Vec<String> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return fallback.to_vec();
    };
    let parsed: Vec<String> = arr
        .iter()
        .filter_map(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if parsed.is_empty() {
        fallback.to_vec()
    } else {
        parsed
    }
}

fn parse_stages_json(val: Option<&Value>, fallback: &[ReviewStageSpec]) -> Vec<ReviewStageSpec> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return fallback.to_vec();
    };
    let mut out = Vec::new();
    for item in arr {
        if let Ok(stage) = serde_json::from_value::<ReviewStageSpec>(item.clone()) {
            if !stage.label.trim().is_empty() {
                out.push(stage);
            }
        }
    }
    if out.is_empty() {
        fallback.to_vec()
    } else {
        out
    }
}

fn non_empty_str(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn build_declarative_prompt(
    hook: &ResolvedPluginHook,
    tool_name: &str,
    current_args: &Value,
) -> ToolApprovalPrompt {
    let summary = extract_matchable_arg_text(tool_name, current_args);
    let summary = truncate_chars(summary.trim(), 240);
    let flow = hook
        .spec
        .flow
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("single-human")
        .to_owned();
    let title = hook
        .spec
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("插件操作审核 · {}", hook.plugin_id));
    let reason = hook
        .spec
        .message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("插件 `{}` 声明需人工审核此 `{tool_name}` 调用", hook.plugin_id));

    ToolApprovalPrompt {
        source: format!("plugin:{}", hook.plugin_id),
        category: hook
            .spec
            .category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        flow,
        risk: parse_risk_level(hook.spec.risk.as_deref(), RiskLevel::Medium),
        title,
        summary: if summary.is_empty() {
            tool_name.to_owned()
        } else {
            summary
        },
        reason,
        approval_key: format!("plugin:{}:{tool_name}", hook.plugin_id),
        details: Some(json!({
            "plugin_id": hook.plugin_id,
            "tool_name": tool_name,
            "arguments": current_args,
        })),
        allowed_decisions: hook.spec.allowed_decisions.clone(),
        stages: hook.spec.stages.clone(),
        timeout_secs: hook.spec.timeout_secs,
        approved_arguments: current_args.clone(),
        downgrade_label: hook.spec.downgrade_label.clone(),
        downgrade_arguments: None,
    }
}

fn validate_and_resolve_hook_script(
    plugin_root: &Path,
    rel_script: &str,
) -> Result<(PathBuf, PathBuf), String> {
    let trimmed = rel_script.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.starts_with('~')
    {
        return Err(format!(
            "unsafe plugin hook script path `{trimmed}` (must be relative inside plugin root)"
        ));
    }
    let canon_root = std::fs::canonicalize(plugin_root).map_err(|e| {
        format!(
            "cannot resolve plugin root `{}`: {e}",
            plugin_root.display()
        )
    })?;
    let candidate = canon_root.join(trimmed);
    let canon_script = std::fs::canonicalize(&candidate).map_err(|e| {
        format!(
            "plugin hook script `{}` not found or unreadable: {e}",
            candidate.display()
        )
    })?;
    if !canon_script.starts_with(&canon_root) {
        return Err(format!(
            "plugin hook script `{trimmed}` escapes plugin root `{}`",
            canon_root.display()
        ));
    }
    if !canon_script.is_file() {
        return Err(format!(
            "plugin hook script `{}` is not a regular file",
            canon_script.display()
        ));
    }
    Ok((canon_root, canon_script))
}

async fn run_plugin_hook_script(
    plugin_root: &Path,
    rel_script: &str,
    event: &str,
    tool_name: &str,
    payload: &Value,
    timeout: Duration,
) -> Result<Value, String> {
    let (canon_root, canon_script) = validate_and_resolve_hook_script(plugin_root, rel_script)?;
    let ext = canon_script
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let mut cmd = match ext.as_str() {
        "py" => {
            let mut c = Command::new("python3");
            c.arg(&canon_script);
            c
        }
        "sh" => {
            let mut c = Command::new("/bin/sh");
            c.arg(&canon_script);
            c
        }
        _ => Command::new(&canon_script),
    };

    cmd.current_dir(&canon_root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env("ASTMORA_PLUGIN_ROOT", canon_root.display().to_string())
        .env("ASTMORA_EVENT", event)
        .env("ASTMORA_TOOL_NAME", tool_name);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn plugin hook script `{rel_script}`: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        let bytes = serde_json::to_vec(payload).unwrap_or_default();
        let _ = stdin.write_all(&bytes).await;
        let _ = stdin.shutdown().await;
    }

    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| {
            format!(
                "plugin hook script `{rel_script}` timed out after {}s",
                timeout.as_secs()
            )
        })?
        .map_err(|e| format!("plugin hook script `{rel_script}` failed: {e}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();

    if output.status.code() == Some(2) {
        let msg = if !stderr.is_empty() {
            truncate_chars(&stderr, MAX_HOOK_ERROR_CHARS)
        } else if !stdout.is_empty() {
            truncate_chars(&stdout, MAX_HOOK_ERROR_CHARS)
        } else {
            format!("blocked by plugin hook script `{rel_script}` (exit 2)")
        };
        return Ok(json!({
            "decision": "deny",
            "reason": msg,
        }));
    }

    if !output.status.success() {
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("exit status {:?}", output.status.code())
        };
        return Err(format!(
            "plugin hook script `{rel_script}` exited non-zero: {}",
            truncate_chars(&detail, MAX_HOOK_ERROR_CHARS)
        ));
    }

    serde_json::from_str::<Value>(&stdout).map_err(|e| {
        format!(
            "plugin hook script `{rel_script}` returned invalid JSON ({e}): {}",
            truncate_chars(&stdout, 320)
        )
    })
}

fn build_script_approval_prompt(
    hook: &ResolvedPluginHook,
    tool_name: &str,
    current_args: &Value,
    val: &Value,
    default_downgrade_args: Option<Value>,
) -> ToolApprovalPrompt {
    let base = build_declarative_prompt(hook, tool_name, current_args);
    let flow = non_empty_str(val.get("flow")).unwrap_or(base.flow);
    let category = non_empty_str(val.get("category")).or(base.category);
    let risk = parse_risk_level(val.get("risk").and_then(Value::as_str), base.risk);
    let title = non_empty_str(val.get("title")).unwrap_or(base.title);
    let summary = non_empty_str(val.get("summary")).unwrap_or(base.summary);
    let reason = non_empty_str(val.get("reason")).unwrap_or(base.reason);
    let approval_key = non_empty_str(val.get("approval_key")).unwrap_or(base.approval_key);
    let details = val.get("details").cloned().or(base.details);
    let allowed_decisions =
        parse_allowed_decisions_json(val.get("allowed_decisions"), &base.allowed_decisions);
    let stages = parse_stages_json(val.get("stages"), &base.stages);
    let timeout_secs = val
        .get("timeout_secs")
        .and_then(Value::as_u64)
        .or(base.timeout_secs);
    let approved_arguments = val
        .get("approved_arguments")
        .or_else(|| val.get("updated_arguments"))
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| current_args.clone());
    let downgrade_label = non_empty_str(val.get("downgrade_label")).or(base.downgrade_label);
    let downgrade_arguments = val
        .get("downgrade_arguments")
        .filter(|v| v.is_object())
        .cloned()
        .or(default_downgrade_args);

    ToolApprovalPrompt {
        source: base.source,
        category,
        flow,
        risk,
        title,
        summary,
        reason,
        approval_key,
        details,
        allowed_decisions,
        stages,
        timeout_secs,
        approved_arguments,
        downgrade_label,
        downgrade_arguments,
    }
}

impl Runtime {
    pub(in crate::runtime) fn collect_active_plugin_hooks(
        &self,
        agent: &AgentConfig,
    ) -> Vec<ResolvedPluginHook> {
        let disabled = self.disabled_plugins();
        self.capabilities.collect_agent_hooks(agent, &disabled)
    }

    pub(in crate::runtime) async fn evaluate_plugin_before_hooks(
        &self,
        ctx: &ToolContext,
        tool_name: &str,
        args: &Value,
    ) -> PluginBeforeOutcome {
        let hooks = self.collect_active_plugin_hooks(&ctx.agent);
        if hooks.is_empty() {
            return PluginBeforeOutcome::Allow {
                args: args.clone(),
                audit_decision: "none".to_owned(),
            };
        }

        let mut current_args = args.clone();
        let mut audit_decision = "none".to_owned();

        for hook in hooks
            .into_iter()
            .filter(|h| h.spec.event.trim().eq_ignore_ascii_case("before_tool"))
        {
            if !plugin_hook_matches(hook.spec.matcher.as_deref(), tool_name, &current_args) {
                continue;
            }
            let act = hook.spec.action.trim().to_ascii_lowercase();
            match act.as_str() {
                "block" => {
                    let msg = hook
                        .spec
                        .message
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| {
                            format!("plugin `{}` blocked `{tool_name}`", hook.plugin_id)
                        });
                    let _ = self.archive.record_event(
                        &ctx.agent.id,
                        &ctx.session_id,
                        "security_audit",
                        &json!({
                            "action": "plugin_hook_denied",
                            "plugin_id": hook.plugin_id,
                            "tool_name": tool_name,
                            "reason": msg,
                        }),
                    );
                    return PluginBeforeOutcome::Deny(msg);
                }
                "warn" | "annotate" => {
                    if let Some(msg) = hook
                        .spec
                        .message
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        tracing::info!(
                            plugin_id = %hook.plugin_id,
                            tool = %tool_name,
                            warning = %msg,
                            "declarative plugin before_tool notice"
                        );
                    }
                }
                "require_approval" => {
                    return PluginBeforeOutcome::AskApproval(Box::new(build_declarative_prompt(
                        &hook,
                        tool_name,
                        &current_args,
                    )));
                }
                "run_script" => {
                    let Some(script) = hook
                        .spec
                        .script
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        return PluginBeforeOutcome::Deny(format!(
                            "plugin `{}` hook missing `script` path (fail-closed)",
                            hook.plugin_id
                        ));
                    };
                    let timeout = Duration::from_secs(
                        hook.spec
                            .timeout_secs
                            .unwrap_or(DEFAULT_PLUGIN_HOOK_TIMEOUT_SECS)
                            .clamp(1, 60),
                    );
                    let payload = json!({
                        "event": "before_tool",
                        "plugin_id": hook.plugin_id,
                        "agent_id": ctx.agent.id,
                        "session_id": ctx.session_id,
                        "tool_name": tool_name,
                        "arguments": current_args,
                        "workspace_root": ctx.workspace_root.display().to_string(),
                        "base_cwd": ctx.base_cwd.display().to_string(),
                    });
                    let val = match run_plugin_hook_script(
                        &hook.plugin_root,
                        script,
                        "before_tool",
                        tool_name,
                        &payload,
                        timeout,
                    )
                    .await
                    {
                        Ok(v) => v,
                        Err(err) => {
                            tracing::warn!(
                                plugin_id = %hook.plugin_id,
                                script = %script,
                                error = %err,
                                "plugin before_tool review script failed (fail-closed)"
                            );
                            return PluginBeforeOutcome::Deny(format!(
                                "plugin `{}` review hook failed before `{tool_name}`: {err}",
                                hook.plugin_id
                            ));
                        }
                    };
                    let decision = val
                        .get("decision")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_ascii_lowercase())
                        .unwrap_or_default();
                    match decision.as_str() {
                        "allow" => {
                            if let Some(updated) = val.get("updated_arguments") {
                                if updated.is_object() {
                                    current_args = updated.clone();
                                }
                            }
                            if val.get("audit").and_then(Value::as_bool) == Some(true)
                                || val.get("level").is_some()
                            {
                                audit_decision = "auto_approved".to_owned();
                                let _ = self.archive.record_event(
                                    &ctx.agent.id,
                                    &ctx.session_id,
                                    "security_audit",
                                    &json!({
                                        "action": "plugin_review_auto_approved",
                                        "plugin_id": hook.plugin_id,
                                        "tool_name": tool_name,
                                        "level": val.get("level"),
                                        "reason": val.get("reason"),
                                    }),
                                );
                            }
                        }
                        "deny" | "block" => {
                            let reason = non_empty_str(val.get("reason")).unwrap_or_else(|| {
                                format!(
                                    "plugin `{}` review hook blocked `{tool_name}`",
                                    hook.plugin_id
                                )
                            });
                            let _ = self.archive.record_event(
                                &ctx.agent.id,
                                &ctx.session_id,
                                "security_audit",
                                &json!({
                                    "action": "plugin_review_denied",
                                    "plugin_id": hook.plugin_id,
                                    "tool_name": tool_name,
                                    "level": val.get("level"),
                                    "reason": reason,
                                }),
                            );
                            return PluginBeforeOutcome::Deny(reason);
                        }
                        "require_approval" => {
                            return PluginBeforeOutcome::AskApproval(Box::new(
                                build_script_approval_prompt(
                                    &hook,
                                    tool_name,
                                    &current_args,
                                    &val,
                                    None,
                                ),
                            ));
                        }
                        other => {
                            return PluginBeforeOutcome::Deny(format!(
                                "plugin `{}` review hook returned unknown decision `{other}` (fail-closed)",
                                hook.plugin_id
                            ));
                        }
                    }
                }
                other => {
                    return PluginBeforeOutcome::Deny(format!(
                        "plugin `{}` declared unsupported hook action `{other}` (fail-closed)",
                        hook.plugin_id
                    ));
                }
            }
        }

        PluginBeforeOutcome::Allow {
            args: current_args,
            audit_decision,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::runtime) async fn evaluate_plugin_after_hooks(
        &self,
        ctx: &ToolContext,
        session: &HotSession,
        tool_name: &str,
        args: &Value,
        mut output: ToolExecutionOutput,
        before_review_decision: &str,
        events: &Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> ToolExecutionOutput {
        let hooks = self.collect_active_plugin_hooks(&ctx.agent);
        if hooks.is_empty() {
            return output;
        }

        for hook in hooks
            .into_iter()
            .filter(|h| h.spec.event.trim().eq_ignore_ascii_case("after_tool"))
        {
            if !plugin_hook_matches(hook.spec.matcher.as_deref(), tool_name, args) {
                continue;
            }
            let act = hook.spec.action.trim().to_ascii_lowercase();
            match act.as_str() {
                "warn" | "annotate" => {
                    if let Some(msg) = hook
                        .spec
                        .message
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        output.content = format!("{}\n\n[hook:{}] {}", output.content, hook.plugin_id, msg);
                    }
                }
                "block" => {
                    let msg = hook
                        .spec
                        .message
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| {
                            format!("plugin `{}` blocked `{tool_name}` output", hook.plugin_id)
                        });
                    return ToolExecutionOutput::err(msg);
                }
                "require_approval" => {
                    let prompt = build_declarative_prompt(&hook, tool_name, args);
                    match self
                        .run_review_flow(&ctx.agent, &session, tool_name, prompt, events, cancel_rx)
                        .await
                    {
                        Ok(_) => {}
                        Err(err) => {
                            return ToolExecutionOutput::err(format!(
                                "post-tool review rejected `{tool_name}`: {err}"
                            ));
                        }
                    }
                }
                "run_script" => {
                    let Some(script) = hook
                        .spec
                        .script
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        return ToolExecutionOutput::err(format!(
                            "plugin `{}` after_tool hook missing `script` path (fail-closed)",
                            hook.plugin_id
                        ));
                    };
                    let timeout = Duration::from_secs(
                        hook.spec
                            .timeout_secs
                            .unwrap_or(DEFAULT_PLUGIN_HOOK_TIMEOUT_SECS)
                            .clamp(1, 60),
                    );
                    let payload = json!({
                        "event": "after_tool",
                        "plugin_id": hook.plugin_id,
                        "agent_id": ctx.agent.id,
                        "session_id": ctx.session_id,
                        "tool_name": tool_name,
                        "arguments": args,
                        "tool_ok": output.ok,
                        "tool_output": output.content,
                        "review_decision": before_review_decision,
                    });
                    let val = match run_plugin_hook_script(
                        &hook.plugin_root,
                        script,
                        "after_tool",
                        tool_name,
                        &payload,
                        timeout,
                    )
                    .await
                    {
                        Ok(v) => v,
                        Err(err) => {
                            tracing::warn!(
                                plugin_id = %hook.plugin_id,
                                script = %script,
                                error = %err,
                                "plugin after_tool review script failed (fail-closed)"
                            );
                            return ToolExecutionOutput::err(format!(
                                "plugin `{}` after_tool hook failed for `{tool_name}` (output withheld): {err}",
                                hook.plugin_id
                            ));
                        }
                    };
                    let decision = val
                        .get("decision")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_ascii_lowercase())
                        .unwrap_or_default();
                    match decision.as_str() {
                        "allow" => {}
                        "redact" => {
                            let Some(redacted) = val.get("output").and_then(Value::as_str) else {
                                return ToolExecutionOutput::err(format!(
                                    "plugin `{}` after_tool redact missing `output` string (fail-closed)",
                                    hook.plugin_id
                                ));
                            };
                            output.content = redacted.to_owned();
                            let _ = self.archive.record_event(
                                &ctx.agent.id,
                                &ctx.session_id,
                                "security_audit",
                                &json!({
                                    "action": "post_tool_redacted",
                                    "plugin_id": hook.plugin_id,
                                    "tool_name": tool_name,
                                    "reason": val.get("reason"),
                                }),
                            );
                        }
                        "deny" | "block" => {
                            let reason = non_empty_str(val.get("reason")).unwrap_or_else(|| {
                                format!(
                                    "plugin `{}` after_tool hook withheld `{tool_name}` output",
                                    hook.plugin_id
                                )
                            });
                            return ToolExecutionOutput::err(reason);
                        }
                        "require_approval" => {
                            let default_downgrade = val
                                .get("downgrade_output")
                                .and_then(Value::as_str)
                                .map(|s| json!({ "__downgrade_output": s }));
                            let prompt = build_script_approval_prompt(
                                &hook,
                                tool_name,
                                args,
                                &val,
                                default_downgrade,
                            );
                            match self
                                .run_review_flow(
                                    &ctx.agent,
                                    &session,
                                    tool_name,
                                    prompt,
                                    events,
                                    cancel_rx,
                                )
                                .await
                            {
                                Ok(outcome) => {
                                    if outcome.decision_label == "downgraded" {
                                        if let Some(redacted) = outcome
                                            .effective_args
                                            .get("__downgrade_output")
                                            .and_then(Value::as_str)
                                        {
                                            output.content = redacted.to_owned();
                                        } else {
                                            return ToolExecutionOutput::err(format!(
                                                "post-tool downgrade missing `downgrade_output` for `{tool_name}`"
                                            ));
                                        }
                                    }
                                }
                                Err(err) => {
                                    return ToolExecutionOutput::err(format!(
                                        "post-tool review rejected `{tool_name}`: {err}"
                                    ));
                                }
                            }
                        }
                        other => {
                            return ToolExecutionOutput::err(format!(
                                "plugin `{}` after_tool hook returned unknown decision `{other}` (fail-closed)",
                                hook.plugin_id
                            ));
                        }
                    }
                }
                other => {
                    return ToolExecutionOutput::err(format!(
                        "plugin `{}` declared unsupported after_tool action `{other}` (fail-closed)",
                        hook.plugin_id
                    ));
                }
            }
        }

        output
    }
}
