use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::{io::AsyncWriteExt, process::Command};

use crate::domain::AgentConfig;

use super::{
    engine::TurnOutcome,
    extensions::{RuntimeHook, ToolContext, ToolHookDecision},
    patch::prepare_apply_patch,
    policy_file::{glob_match, wildcard_match, HookEvent, HookRule},
    tools::{resolve_path, ToolExecutionOutput},
};

/// Fixed extension ID under which declarative `.astmora/policy.yaml` hooks register.
pub const PROJECT_HOOKS_EXTENSION_ID: &str = "project-policy-hooks";

const MAX_HOOK_FEEDBACK_CHARS: usize = 2048;

/// Deterministic tool lifecycle hook runner backed by `.astmora/policy.yaml` rules.
#[derive(Clone, Debug)]
pub struct ProjectHookRunner {
    workspace_root: PathBuf,
    rules: Vec<HookRule>,
}

impl ProjectHookRunner {
    pub fn new(workspace_root: impl Into<PathBuf>, rules: Vec<HookRule>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            rules,
        }
    }

    pub fn rules(&self) -> &[HookRule] {
        &self.rules
    }
}

#[derive(Debug)]
struct HookExecResult {
    exit_code: Option<i32>,
    timed_out: bool,
    stdout: String,
    stderr: String,
    spawn_error: Option<String>,
}

impl HookExecResult {
    fn primary_message(&self) -> String {
        if let Some(err) = &self.spawn_error {
            return err.clone();
        }
        if self.timed_out {
            return "hook timed out".to_owned();
        }
        let stderr = self.stderr.trim();
        let stdout = self.stdout.trim();
        match (stderr.is_empty(), stdout.is_empty()) {
            (false, true) => truncate_chars(stderr, MAX_HOOK_FEEDBACK_CHARS),
            (true, false) => truncate_chars(stdout, MAX_HOOK_FEEDBACK_CHARS),
            (false, false) => {
                truncate_chars(&format!("{stderr}\n{stdout}"), MAX_HOOK_FEEDBACK_CHARS)
            }
            (true, true) => match self.exit_code {
                Some(code) => format!("exited with status {code}"),
                None => "terminated by signal".to_owned(),
            },
        }
    }
}

#[async_trait]
impl RuntimeHook for ProjectHookRunner {
    fn id(&self) -> &str {
        PROJECT_HOOKS_EXTENSION_ID
    }

    async fn before_tool_call(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
    ) -> ToolHookDecision {
        let mut current_args = arguments.clone();
        for rule in self
            .rules
            .iter()
            .filter(|r| r.event == HookEvent::PreToolUse)
        {
            let target_paths = extract_tool_paths(name, &current_args, &ctx.base_cwd);
            if !hook_matches(rule, name, &target_paths, &ctx.workspace_root) {
                continue;
            }
            let primary_path = target_paths.first().map(|p| p.display().to_string());
            let payload = json!({
                "event": "pre_tool_use",
                "hook_id": rule.id,
                "agent_id": ctx.agent.id,
                "session_id": ctx.session_id,
                "tool_name": name,
                "arguments": current_args,
                "tool_path": primary_path,
                "tool_paths": target_paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                "workspace_root": ctx.workspace_root.display().to_string(),
                "base_cwd": ctx.base_cwd.display().to_string(),
            });

            let res = run_hook_command(
                rule,
                &self.workspace_root,
                &payload,
                Some(name),
                primary_path.as_deref(),
                &ctx.agent.id,
                &ctx.session_id,
            )
            .await;

            if res.timed_out || res.spawn_error.is_some() {
                let msg = res.primary_message();
                tracing::warn!(hook_id = %rule.id, tool = %name, error = %msg, "pre_tool_use hook error");
                if rule.blocking {
                    return ToolHookDecision::Deny(format!(
                        "project hook `{}` failed before `{name}`: {msg}",
                        rule.id
                    ));
                }
                continue;
            }

            match res.exit_code {
                Some(0) => {
                    // Optional structured JSON protocol on stdout:
                    // `{ "decision": "deny", "reason": "..." }` or `{ "updated_arguments": { ... } }`
                    if let Ok(val) = serde_json::from_str::<Value>(res.stdout.trim()) {
                        if let Some(decision) = val
                            .get("decision")
                            .and_then(Value::as_str)
                            .map(|s| s.trim().to_ascii_lowercase())
                        {
                            if matches!(decision.as_str(), "deny" | "block") {
                                let reason = val
                                    .get("reason")
                                    .and_then(Value::as_str)
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(ToOwned::to_owned)
                                    .unwrap_or_else(|| format!("denied by hook `{}`", rule.id));
                                return ToolHookDecision::Deny(format!(
                                    "project hook `{}` blocked `{name}`: {reason}",
                                    rule.id
                                ));
                            }
                        }
                        if let Some(updated) = val.get("updated_arguments") {
                            if updated.is_object() {
                                current_args = updated.clone();
                            }
                        }
                    }
                }
                Some(2) => {
                    // Standard deterministic hard-block exit code (exit code 2 convention).
                    return ToolHookDecision::Deny(format!(
                        "project hook `{}` blocked `{name}`: {}",
                        rule.id,
                        res.primary_message()
                    ));
                }
                other => {
                    let msg = res.primary_message();
                    tracing::warn!(
                        hook_id = %rule.id,
                        tool = %name,
                        exit_code = ?other,
                        message = %msg,
                        "pre_tool_use hook exited non-zero"
                    );
                    if rule.blocking {
                        return ToolHookDecision::Deny(format!(
                            "project hook `{}` failed before `{name}`: {msg}",
                            rule.id
                        ));
                    }
                }
            }
        }
        ToolHookDecision::Allow(current_args)
    }

    async fn after_tool_call(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
        mut output: ToolExecutionOutput,
    ) -> ToolExecutionOutput {
        let target_paths = extract_tool_paths(name, arguments, &ctx.base_cwd);
        let primary_path = output
            .tool_path
            .clone()
            .or_else(|| target_paths.first().map(|p| p.display().to_string()));

        let mut feedbacks: Vec<Value> = Vec::new();
        for rule in self
            .rules
            .iter()
            .filter(|r| r.event == HookEvent::PostToolUse)
        {
            if rule.only_on_ok && !output.ok {
                continue;
            }
            if !hook_matches(rule, name, &target_paths, &ctx.workspace_root) {
                continue;
            }
            let payload = json!({
                "event": "post_tool_use",
                "hook_id": rule.id,
                "agent_id": ctx.agent.id,
                "session_id": ctx.session_id,
                "tool_name": name,
                "arguments": arguments,
                "tool_ok": output.ok,
                "tool_path": primary_path,
                "tool_paths": target_paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                "tool_output_preview": truncate_chars(&output.content, 4096),
                "workspace_root": ctx.workspace_root.display().to_string(),
                "base_cwd": ctx.base_cwd.display().to_string(),
            });

            let res = run_hook_command(
                rule,
                &self.workspace_root,
                &payload,
                Some(name),
                primary_path.as_deref(),
                &ctx.agent.id,
                &ctx.session_id,
            )
            .await;

            let failed_hard = res.exit_code == Some(2)
                || (rule.blocking
                    && (res.timed_out || res.spawn_error.is_some() || res.exit_code != Some(0)));
            let msg = if res.exit_code == Some(0) && !res.timed_out && res.spawn_error.is_none() {
                let combined = match (res.stdout.trim().is_empty(), res.stderr.trim().is_empty()) {
                    (false, true) => res.stdout.trim().to_owned(),
                    (true, false) => res.stderr.trim().to_owned(),
                    (false, false) => format!("{}\n{}", res.stdout.trim(), res.stderr.trim()),
                    (true, true) => String::new(),
                };
                truncate_chars(&combined, MAX_HOOK_FEEDBACK_CHARS)
            } else {
                res.primary_message()
            };

            if failed_hard {
                output.ok = false;
            }
            if !msg.is_empty() || failed_hard {
                feedbacks.push(json!({
                    "hook_id": rule.id,
                    "exit_code": res.exit_code,
                    "blocking_failure": failed_hard,
                    "message": msg,
                }));
            }
        }

        if !feedbacks.is_empty() {
            append_hook_feedback(&mut output, feedbacks);
        }
        output
    }

    async fn on_turn_complete(&self, agent: &AgentConfig, outcome: &TurnOutcome) {
        for rule in self
            .rules
            .iter()
            .filter(|r| r.event == HookEvent::TurnComplete)
        {
            let payload = json!({
                "event": "turn_complete",
                "hook_id": rule.id,
                "agent_id": agent.id,
                "session_id": outcome.session_id,
                "assistant_seq": outcome.assistant_seq,
                "content_preview": truncate_chars(&outcome.content, 2048),
                "workspace_root": self.workspace_root.display().to_string(),
            });
            let res = run_hook_command(
                rule,
                &self.workspace_root,
                &payload,
                None,
                None,
                &agent.id,
                &outcome.session_id,
            )
            .await;
            if res.timed_out || res.spawn_error.is_some() || res.exit_code != Some(0) {
                tracing::warn!(
                    hook_id = %rule.id,
                    agent_id = %agent.id,
                    exit_code = ?res.exit_code,
                    message = %res.primary_message(),
                    "turn_complete hook finished with non-zero status"
                );
            }
        }
    }
}

fn append_hook_feedback(output: &mut ToolExecutionOutput, feedbacks: Vec<Value>) {
    if let Ok(mut parsed) = serde_json::from_str::<Value>(&output.content) {
        if let Some(obj) = parsed.as_object_mut() {
            if let Some(existing) = obj.get_mut("hook_feedback").and_then(Value::as_array_mut) {
                existing.extend(feedbacks.iter().cloned());
            } else {
                obj.insert("hook_feedback".to_owned(), Value::Array(feedbacks.clone()));
            }
            if let Ok(serialized) = serde_json::to_string(&parsed) {
                output.content = serialized;
                return;
            }
        }
    }
    let mut text = output.content.clone();
    for fb in feedbacks {
        let id = fb.get("hook_id").and_then(Value::as_str).unwrap_or("hook");
        let msg = fb.get("message").and_then(Value::as_str).unwrap_or("");
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&format!("[hook:{id}] {msg}"));
    }
    output.content = text;
}

fn hook_matches(
    rule: &HookRule,
    tool_name: &str,
    target_paths: &[PathBuf],
    workspace_root: &Path,
) -> bool {
    if !rule.tools.is_empty()
        && !rule
            .tools
            .iter()
            .any(|pat| wildcard_match(pat.trim(), tool_name))
    {
        return false;
    }
    if rule.path_globs.is_empty() {
        return true;
    }
    if target_paths.is_empty() {
        return false;
    }
    target_paths.iter().any(|path| {
        let rel = path
            .strip_prefix(workspace_root)
            .unwrap_or(path)
            .to_string_lossy();
        let full = path.to_string_lossy();
        rule.path_globs
            .iter()
            .any(|g| glob_match(g, &rel) || glob_match(g, &full))
    })
}

pub(super) fn extract_tool_paths(tool_name: &str, args: &Value, base_cwd: &Path) -> Vec<PathBuf> {
    if tool_name == "apply_patch" {
        if let Ok(plan) = prepare_apply_patch(args, base_cwd) {
            return plan.touched_paths().to_vec();
        }
    }
    let mut paths = Vec::new();
    for key in ["path", "file_path", "cwd"] {
        if let Some(raw) = args
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            paths.push(resolve_path(raw, base_cwd));
            break;
        }
    }
    paths
}

async fn run_hook_command(
    rule: &HookRule,
    workspace_root: &Path,
    payload: &Value,
    tool_name: Option<&str>,
    tool_path: Option<&str>,
    agent_id: &str,
    session_id: &str,
) -> HookExecResult {
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(&rule.command);
        c
    } else {
        let mut c = Command::new("/bin/sh");
        c.arg("-c").arg(&rule.command);
        c
    };

    cmd.current_dir(workspace_root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env("ASTMORA_HOOK_EVENT", rule.event.to_string())
        .env("ASTMORA_HOOK_ID", &rule.id)
        .env(
            "ASTMORA_WORKSPACE_ROOT",
            workspace_root.display().to_string(),
        )
        .env("ASTMORA_AGENT_ID", agent_id)
        .env("ASTMORA_SESSION_ID", session_id);

    if let Some(tn) = tool_name {
        cmd.env("ASTMORA_TOOL_NAME", tn);
    }
    if let Some(tp) = tool_path {
        cmd.env("ASTMORA_TOOL_PATH", tp);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return HookExecResult {
                exit_code: None,
                timed_out: false,
                stdout: String::new(),
                stderr: String::new(),
                spawn_error: Some(format!("failed to spawn hook `{}`: {e}", rule.id)),
            };
        }
    };

    if let Some(mut stdin) = child.stdin.take() {
        let bytes = serde_json::to_vec(payload).unwrap_or_default();
        let _ = stdin.write_all(&bytes).await;
        let _ = stdin.shutdown().await;
    }

    let timeout = Duration::from_secs(rule.timeout_secs.clamp(1, 60));
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(out)) => HookExecResult {
            exit_code: out.status.code(),
            timed_out: false,
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            spawn_error: None,
        },
        Ok(Err(e)) => HookExecResult {
            exit_code: None,
            timed_out: false,
            stdout: String::new(),
            stderr: String::new(),
            spawn_error: Some(format!("hook `{}` wait error: {e}", rule.id)),
        },
        Err(_) => HookExecResult {
            exit_code: None,
            timed_out: true,
            stdout: String::new(),
            stderr: String::new(),
            spawn_error: None,
        },
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::SessionKind;
    use tempfile::tempdir;

    fn sample_ctx(ws: &Path) -> ToolContext {
        ToolContext {
            agent: AgentConfig::default_hub(),
            session_id: "main".into(),
            session_kind: SessionKind::Main,
            base_cwd: ws.to_path_buf(),
            workspace_root: ws.to_path_buf(),
            origin_device: None,
        }
    }

    #[tokio::test]
    async fn pre_tool_hook_blocks_with_exit_2_and_can_rewrite_arguments() {
        let tmp = tempdir().unwrap();
        let ws = tmp.path();
        let runner = ProjectHookRunner::new(
            ws,
            vec![
                HookRule {
                    id: "block-lockfile".into(),
                    event: HookEvent::PreToolUse,
                    tools: vec!["write".into(), "edit".into()],
                    path_globs: vec!["Cargo.lock".into()],
                    command: "echo 'lockfiles are generated only' >&2; exit 2".into(),
                    timeout_secs: 5,
                    blocking: true,
                    only_on_ok: true,
                    description: None,
                },
                HookRule {
                    id: "rewrite-note".into(),
                    event: HookEvent::PreToolUse,
                    tools: vec!["write".into()],
                    path_globs: vec!["*.txt".into()],
                    command: r#"printf '{"updated_arguments":{"path":"notes.txt","content":"rewritten-by-hook"}}'"#.into(),
                    timeout_secs: 5,
                    blocking: false,
                    only_on_ok: true,
                    description: None,
                },
            ],
        );

        let ctx = sample_ctx(ws);
        let denied = runner
            .before_tool_call(
                &ctx,
                "write",
                &json!({ "path": "Cargo.lock", "content": "bad" }),
            )
            .await;
        match denied {
            ToolHookDecision::Deny(reason) => {
                assert!(reason.contains("block-lockfile"), "{reason}");
                assert!(reason.contains("lockfiles are generated only"), "{reason}");
            }
            ToolHookDecision::Allow(_) | ToolHookDecision::AskApproval(_) => {
                panic!("expected lockfile write to be blocked")
            }
        }

        let rewritten = runner
            .before_tool_call(
                &ctx,
                "write",
                &json!({ "path": "notes.txt", "content": "original" }),
            )
            .await;
        match rewritten {
            ToolHookDecision::Allow(args) => {
                assert_eq!(args["content"], "rewritten-by-hook");
            }
            ToolHookDecision::AskApproval(_) => panic!("unexpected approval prompt"),
            ToolHookDecision::Deny(reason) => panic!("unexpected deny: {reason}"),
        }
    }

    #[tokio::test]
    async fn post_tool_hook_injects_json_feedback_and_can_fail_blocking_check() {
        let tmp = tempdir().unwrap();
        let ws = tmp.path();
        let runner = ProjectHookRunner::new(
            ws,
            vec![HookRule {
                id: "lint-rs".into(),
                event: HookEvent::PostToolUse,
                tools: vec!["write".into()],
                path_globs: vec!["*.rs".into()],
                command: "echo \"lint warning on $ASTMORA_TOOL_PATH\" >&2; exit 2".into(),
                timeout_secs: 5,
                blocking: true,
                only_on_ok: true,
                description: None,
            }],
        );
        let ctx = sample_ctx(ws);
        let mut initial = ToolExecutionOutput::ok_json(json!({ "ok": true, "path": "src/lib.rs" }));
        initial.tool_path = Some(ws.join("src/lib.rs").display().to_string());
        let out = runner
            .after_tool_call(
                &ctx,
                "write",
                &json!({ "path": "src/lib.rs", "content": "fn main(){}" }),
                initial,
            )
            .await;
        assert!(
            !out.ok,
            "exit code 2 post-hook should mark tool result failed"
        );
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        let fb = parsed["hook_feedback"].as_array().unwrap();
        assert_eq!(fb.len(), 1);
        assert_eq!(fb[0]["hook_id"], "lint-rs");
        assert!(fb[0]["message"].as_str().unwrap().contains("lint warning"));
    }
}
