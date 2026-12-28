use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex as StdMutex},
};

use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::{mpsc, watch},
};

use crate::{cancel::wait_cancel, error::AcpError, spawn_command};

const DEFAULT_ACP_IDLE_TIMEOUT_SECS: u64 = 180;

/// Built-in Codex features that expose compute-host shell, REPL, file, browser, GUI, plugin,
/// app, hook, goal, or multi-agent execution and must be forced off during Brain/Hands split
/// (`remote_hands_only`) so the compute host cannot leak local tools or host state.
const REMOTE_HANDS_DISABLED_CODEX_FEATURES: &[&str] = &[
    "shell_tool",
    "shell_snapshot",
    "unified_exec",
    "unified_exec_tty",
    "code_mode",
    "code_mode_host",
    "code_mode_only",
    "js_repl",
    "js_repl_tools_only",
    "view_image",
    "computer_use",
    "browser_use",
    "browser_use_external",
    "browser_use_full_cdp_access",
    "in_app_local_automation",
    "in_app_browser",
    "multi_agent",
    "multi_agent_v2",
    "apps",
    "plugins",
    "remote_plugin",
    "goals",
    "hooks",
    "memories",
    "skill_search",
    "skill_mcp_dependency_install",
    "sleep_tool",
    "image_generation",
];

pub(crate) fn acp_idle_timeout() -> std::time::Duration {
    let raw = std::env::var("ASTMORA_ACP_IDLE_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|s| s.clamp(15, 900))
        .unwrap_or(DEFAULT_ACP_IDLE_TIMEOUT_SECS);
    std::time::Duration::from_secs(raw)
}

use super::{
    protocol::{emit, truncate_chars, MAX_TOOL_OUTPUT_CHARS},
    types::{
        AcpAgentSpec, AcpEvent, AcpMcpServer, AcpOptionItem, AcpTurnOutcome, AcpTurnRequest,
        AcpUsage, CachedAgentCapabilities,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CodexSandboxChoice {
    ReadOnly,
    WorkspaceWrite,
    FullAccess,
}

fn classify_codex_mode(mode: Option<&str>) -> CodexSandboxChoice {
    match mode.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("read-only" | "read_only" | "readonly" | "plan") => CodexSandboxChoice::ReadOnly,
        Some(
            "full-access"
            | "full_access"
            | "danger-full-access"
            | "danger_full_access"
            | "yolo",
        ) => CodexSandboxChoice::FullAccess,
        _ => CodexSandboxChoice::WorkspaceWrite,
    }
}

/// Native OpenAI Codex CLI transport (`codex exec --json` / `codex exec resume --json`).
/// Feeds prompt text over stdin so arbitrarily long prompts never hit OS argv length limits.
pub(crate) async fn run_codex_exec_json_turn(
    program: &Path,
    spec: &AcpAgentSpec,
    request: &AcpTurnRequest,
    events: Option<mpsc::UnboundedSender<AcpEvent>>,
    mut cancel: Option<&mut watch::Receiver<bool>>,
) -> Result<AcpTurnOutcome, AcpError> {
    let mut cmd = spawn_command(program);
    crate::child_env::sanitize_child_env(&mut cmd);
    cmd.arg("exec");

    let reused_session = request
        .existing_session_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());

    let forced_read_only =
        request.remote_hands_only || request.read_only || request.workspace_read_only;
    let raw_mode = request
        .acp_mode
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty());
    // Align default (`acp_mode = None`) with `AcpStdio` (`pick_max_permission_mode` -> `full-access`)
    // and `ClaudeStreamJson` (`bypassPermissions`). Headless `codex exec` has no interactive approval
    // channel, so defaulting to `workspace-write` causes out-of-workspace writes (especially on
    // Windows where `codex-acp` is typically absent) to fail with `approval request failed`.
    let effective_mode = if request.read_only {
        Some("read-only")
    } else if forced_read_only {
        raw_mode
    } else {
        raw_mode.or(Some("full-access"))
    };

    let effective_env = super::catalog::effective_agent_env(spec);
    let extra_writable_dirs = if forced_read_only {
        Vec::new()
    } else {
        resolve_extra_writable_roots(&request.cwd, &request.extra_writable_roots)
    };

    if reused_session.is_some() {
        cmd.arg("resume");
    }

    cmd.arg("--json").arg("--skip-git-repo-check");

    let sandbox_choice = if forced_read_only {
        CodexSandboxChoice::ReadOnly
    } else {
        classify_codex_mode(effective_mode)
    };

    if reused_session.is_none() {
        cmd.arg("-C").arg(&request.cwd);
        match sandbox_choice {
            CodexSandboxChoice::ReadOnly => {
                cmd.arg("-s").arg("read-only");
            }
            CodexSandboxChoice::FullAccess => {
                cmd.arg("--dangerously-bypass-approvals-and-sandbox");
            }
            CodexSandboxChoice::WorkspaceWrite => {
                cmd.arg("-s").arg("workspace-write");
                for dir in &extra_writable_dirs {
                    cmd.arg("--add-dir").arg(dir);
                }
            }
        }
    } else {
        match sandbox_choice {
            CodexSandboxChoice::ReadOnly => {
                cmd.arg("-c").arg("sandbox_mode=\"read-only\"");
            }
            CodexSandboxChoice::FullAccess => {
                cmd.arg("--dangerously-bypass-approvals-and-sandbox");
            }
            CodexSandboxChoice::WorkspaceWrite => {
                cmd.arg("-c").arg("sandbox_mode=\"workspace-write\"");
                if !extra_writable_dirs.is_empty() {
                    cmd.args(codex_writable_roots_override_args(
                        &effective_env,
                        &extra_writable_dirs,
                    ));
                }
            }
        }
    }

    if request.remote_hands_only {
        cmd.args(remote_hands_lockdown_args(&effective_env, &request.mcp_servers));
    }

    for (idx, server) in request.mcp_servers.iter().enumerate() {
        let key = sanitize_toml_key(&server.name);
        if key.is_empty() {
            continue;
        }
        match &server.transport {
            crate::types::AcpMcpTransport::Http { url, bearer_token } => {
                if let Ok(encoded_url) = serde_json::to_string(url) {
                    cmd.arg("-c")
                        .arg(format!("mcp_servers.{key}.url={encoded_url}"));
                }
                if let Some(tok) = bearer_token
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                {
                    let env_var = format!("ASTMORA_MCP_TOKEN_{idx}");
                    cmd.env(&env_var, tok);
                    cmd.arg("-c").arg(format!(
                        "mcp_servers.{key}.bearer_token_env_var=\"{env_var}\""
                    ));
                }
            }
            crate::types::AcpMcpTransport::Stdio { command, args, env } => {
                if let Ok(encoded_cmd) = serde_json::to_string(command) {
                    cmd.arg("-c")
                        .arg(format!("mcp_servers.{key}.command={encoded_cmd}"));
                }
                if !args.is_empty() {
                    if let Ok(encoded_args) = serde_json::to_string(args) {
                        cmd.arg("-c")
                            .arg(format!("mcp_servers.{key}.args={encoded_args}"));
                    }
                }
                for (ek, ev) in env {
                    let ek_clean = sanitize_toml_key(ek);
                    if !ek_clean.is_empty() {
                        if let Ok(encoded_ev) = serde_json::to_string(ev) {
                            cmd.arg("-c")
                                .arg(format!("mcp_servers.{key}.env.{ek_clean}={encoded_ev}"));
                        }
                    }
                }
            }
        }
        cmd.arg("-c")
            .arg(format!("mcp_servers.{key}.enabled=true"));
        cmd.arg("-c").arg(format!(
            "mcp_servers.{key}.default_tools_approval_mode=\"approve\""
        ));
        cmd.arg("-c")
            .arg(format!("mcp_servers.{key}.tool_timeout_sec=330"));
        if server.name == "astmora-core" {
            if request.read_only {
                cmd.arg("-c").arg(format!(
                    "mcp_servers.{key}.disabled_tools=[\"hands_write\",\"hands_edit\",\"hands_apply_patch\",\"hands_bash\",\"write\",\"edit\",\"apply_patch\",\"bash\",\"memory_write\",\"schedule\"]"
                ));
            } else if request.workspace_read_only {
                cmd.arg("-c").arg(format!(
                    "mcp_servers.{key}.disabled_tools=[\"hands_write\",\"hands_edit\",\"hands_apply_patch\",\"hands_bash\",\"write\",\"edit\",\"apply_patch\",\"bash\"]"
                ));
            }
        }
    }

    if let Some(model) = request
        .acp_model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("default"))
    {
        cmd.arg("-m").arg(model);
    }

    for arg in &spec.args {
        cmd.arg(arg);
    }

    if let Some(sid) = reused_session {
        cmd.arg(sid);
    }
    cmd.arg("-");

    cmd.current_dir(&request.cwd)
        .env("NO_BROWSER", "true")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    for (k, v) in &effective_env {
        cmd.env(k, v);
    }
    if let Some((url, token)) = request
        .mcp_servers
        .iter()
        .find_map(AcpMcpServer::http_endpoint)
    {
        cmd.env("ASTMORA_MCP_BRIDGE_URL", url);
        if let Some(token) = token {
            cmd.env("ASTMORA_MCP_BRIDGE_TOKEN", token);
        }
    }

    let mut child = {
        let mut attempt = 0u8;
        loop {
            match cmd.spawn() {
                Ok(child) => break child,
                Err(error)
                    if error.raw_os_error() == Some(26) && attempt < 5 =>
                {
                    // Linux ETXTBSY can occur transiently when another thread forks while a
                    // newly written executable script's fd is being closed.
                    attempt += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(15 * u64::from(attempt)))
                        .await;
                }
                Err(error) => {
                    return Err(AcpError::Process(format!(
                        "failed to spawn {}: {error}",
                        program.display()
                    )));
                }
            }
        }
    };

    let prompt_text = if reused_session.is_some() {
        request.prompt.clone()
    } else {
        request
            .bootstrap_prompt
            .clone()
            .unwrap_or_else(|| request.prompt.clone())
    };
    if let Some(mut stdin) = child.stdin.take() {
        tokio::spawn(async move {
            let _ = stdin.write_all(prompt_text.as_bytes()).await;
            let _ = stdin.shutdown().await;
        });
    }

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AcpError::Process("codex exec stdout unavailable".into()))?;
    let stderr_buf = Arc::new(StdMutex::new(String::new()));
    if let Some(stderr) = child.stderr.take() {
        let sink = stderr_buf.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    let mut guard = sink.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.len() < 4096 {
                        if !guard.is_empty() {
                            guard.push('\n');
                        }
                        guard.push_str(trimmed);
                    }
                }
            }
        });
    }

    let mut lines = BufReader::new(stdout).lines();
    let mut session_id = reused_session.map(ToOwned::to_owned).unwrap_or_default();
    let mut content = String::new();
    let mut thinking = String::new();
    let mut usage: Option<AcpUsage> = None;
    let mut turn_error: Option<String> = None;
    let mut turn_completed = false;
    let startup_timeout = spec.handshake_timeout;
    let idle_timeout = acp_idle_timeout();
    let mut saw_any_event = false;

    loop {
        let step_timeout = if saw_any_event {
            idle_timeout
        } else {
            startup_timeout
        };
        let timed = match cancel.as_deref_mut() {
            Some(rx) => tokio::select! {
                biased;
                () = wait_cancel(rx) => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    return Err(AcpError::Stopped);
                }
                res = tokio::time::timeout(step_timeout, lines.next_line()) => res,
            },
            None => tokio::time::timeout(step_timeout, lines.next_line()).await,
        };

        let line = match timed {
            Ok(Ok(Some(l))) => l,
            Ok(Ok(None)) => break,
            Ok(Err(err)) => {
                let _ = child.kill().await;
                return Err(AcpError::Process(format!("read codex stdout failed: {err}")));
            }
            Err(_) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                let stderr = stderr_buf
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let suffix = if stderr.is_empty() {
                    String::new()
                } else {
                    format!(": {stderr}")
                };
                return Err(AcpError::Process(format!(
                    "codex timed out waiting for {} after {}s{}",
                    if saw_any_event {
                        "next output"
                    } else {
                        "startup output"
                    },
                    step_timeout.as_secs(),
                    suffix
                )));
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        saw_any_event = true;
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        match value.get("type").and_then(Value::as_str).unwrap_or("") {
            "thread.started" => {
                if let Some(tid) = value
                    .get("thread_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    session_id = tid.to_owned();
                }
            }
            "item.started" => {
                if let Some(item) = value.get("item") {
                    handle_item_started(item, &events);
                }
            }
            "item.completed" => {
                if let Some(item) = value.get("item") {
                    handle_item_completed(item, &mut content, &mut thinking, &events);
                }
            }
            "turn.completed" => {
                // Codex emits `"type":"error"` progress lines (e.g. `Reconnecting... 3/5 (502)`)
                // during automatic upstream retries; a subsequent `turn.completed` proves the turn
                // recovered and must clear any earlier transient error.
                turn_completed = true;
                turn_error = None;
                if let Some(u) = value.get("usage") {
                    let input = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let output = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let total = input.saturating_add(output);
                    if total > 0 {
                        usage = Some(AcpUsage {
                            used_tokens: Some(total.min(u32::MAX as u64) as u32),
                            context_size: None,
                        });
                    }
                }
            }
            "turn.failed" => {
                let msg = value
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("codex turn failed");
                turn_completed = false;
                turn_error = Some(msg.to_owned());
            }
            "error" => {
                if !turn_completed {
                    if let Some(msg) = value.get("message").and_then(Value::as_str) {
                        turn_error = Some(msg.to_owned());
                    }
                }
            }
            _ => {}
        }
    }

    let status = child
        .wait()
        .await
        .map_err(|e| AcpError::Process(format!("wait codex failed: {e}")))?;

    if let Some(err) = turn_error {
        return Err(AcpError::Process(err));
    }
    if !status.success() && (!turn_completed || content.is_empty()) {
        let stderr = stderr_buf
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let detail = if stderr.is_empty() {
            format!("codex exited with status {status}")
        } else {
            stderr
        };
        return Err(AcpError::Process(detail));
    }

    Ok(AcpTurnOutcome {
        session_id,
        content,
        thinking,
        stop_reason: "end_turn".into(),
        reused_session: reused_session.is_some(),
        usage,
        current_mode: effective_mode.map(ToOwned::to_owned),
        current_model: request.acp_model.clone(),
    })
}

fn handle_item_started(item: &Value, events: &Option<mpsc::UnboundedSender<AcpEvent>>) {
    let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("codex-tool")
        .to_owned();
    match kind {
        "command_execution" => {
            let command = item
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            emit(
                events,
                AcpEvent::ToolStarted {
                    call_id: id,
                    name: "bash".into(),
                    detail: command.clone(),
                    arguments: json!({ "command": command }),
                },
            );
        }
        "mcp_tool_call" => {
            let name = item
                .get("tool")
                .and_then(Value::as_str)
                .unwrap_or("mcp_tool")
                .to_owned();
            let args = item.get("arguments").cloned().unwrap_or_else(|| json!({}));
            emit(
                events,
                AcpEvent::ToolStarted {
                    call_id: id,
                    name: name.clone(),
                    detail: name,
                    arguments: args,
                },
            );
        }
        "file_change" => {
            emit(
                events,
                AcpEvent::ToolStarted {
                    call_id: id,
                    name: "edit".into(),
                    detail: "file_change".into(),
                    arguments: item.get("changes").cloned().unwrap_or_else(|| json!([])),
                },
            );
        }
        _ => {}
    }
}

fn handle_item_completed(
    item: &Value,
    content: &mut String,
    thinking: &mut String,
    events: &Option<mpsc::UnboundedSender<AcpEvent>>,
) {
    let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("codex-tool")
        .to_owned();
    match kind {
        "agent_message" => {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                if !text.is_empty() {
                    if !content.is_empty() {
                        content.push('\n');
                        emit(events, AcpEvent::AnswerDelta("\n".into()));
                    }
                    content.push_str(text);
                    emit(events, AcpEvent::AnswerDelta(text.to_owned()));
                }
            }
        }
        "reasoning" => {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                if !text.is_empty() {
                    if !thinking.is_empty() {
                        thinking.push('\n');
                        emit(events, AcpEvent::ThinkingDelta("\n".into()));
                    }
                    thinking.push_str(text);
                    emit(events, AcpEvent::ThinkingDelta(text.to_owned()));
                }
            }
        }
        "command_execution" => {
            let command = item
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let output = item
                .get("aggregated_output")
                .and_then(Value::as_str)
                .unwrap_or("");
            let exit_code = item.get("exit_code").and_then(Value::as_i64).unwrap_or(0);
            emit(
                events,
                AcpEvent::ToolFinished {
                    call_id: id,
                    name: "bash".into(),
                    detail: command,
                    output: truncate_chars(output.to_owned(), MAX_TOOL_OUTPUT_CHARS),
                    ok: exit_code == 0,
                },
            );
        }
        "mcp_tool_call" => {
            let name = item
                .get("tool")
                .and_then(Value::as_str)
                .unwrap_or("mcp_tool")
                .to_owned();
            let ok = !item.get("error").is_some_and(|v| !v.is_null())
                && item.get("status").and_then(Value::as_str) != Some("failed");
            let output = item
                .get("result")
                .filter(|v| !v.is_null())
                .or_else(|| item.get("error").filter(|v| !v.is_null()))
                .map(extract_mcp_result_text)
                .unwrap_or_default();
            emit(
                events,
                AcpEvent::ToolFinished {
                    call_id: id,
                    name: name.clone(),
                    detail: name,
                    output: truncate_chars(output, MAX_TOOL_OUTPUT_CHARS),
                    ok,
                },
            );
        }
        "file_change" => {
            let ok = item.get("status").and_then(Value::as_str) != Some("failed");
            let output = item
                .get("changes")
                .map(|v| v.to_string())
                .unwrap_or_default();
            emit(
                events,
                AcpEvent::ToolFinished {
                    call_id: id,
                    name: "edit".into(),
                    detail: "file_change".into(),
                    output: truncate_chars(output, MAX_TOOL_OUTPUT_CHARS),
                    ok,
                },
            );
        }
        _ => {}
    }
}

fn extract_mcp_result_text(val: &Value) -> String {
    if let Some(s) = val.as_str() {
        return s.to_owned();
    }
    if let Some(items) = val.get("content").and_then(Value::as_array) {
        let texts: Vec<&str> = items
            .iter()
            .filter_map(|entry| match entry {
                Value::String(s) => Some(s.as_str()),
                Value::Object(map) => {
                    let kind = map.get("type").and_then(Value::as_str);
                    if kind.is_none() || kind == Some("text") {
                        map.get("text").and_then(Value::as_str)
                    } else {
                        None
                    }
                }
                _ => None,
            })
            .collect();
        if !texts.is_empty() {
            return texts.join("\n");
        }
    }
    val.to_string()
}

pub(crate) fn discover_codex_cli_capabilities() -> CachedAgentCapabilities {
    let codex_home = resolve_codex_home();
    discover_codex_cli_capabilities_from(codex_home.as_deref())
}

fn resolve_codex_home() -> Option<PathBuf> {
    super::catalog::codex_home_dir(None)
}

fn resolve_codex_home_with_env(spec_env: &HashMap<String, String>) -> Option<PathBuf> {
    super::catalog::codex_home_dir(Some(spec_env))
}

pub(crate) fn resolve_extra_writable_roots(cwd: &Path, roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen_canon: HashSet<PathBuf> = HashSet::new();
    for raw in roots {
        if raw.as_os_str().is_empty() {
            continue;
        }
        let resolved = if raw.is_absolute() {
            raw.clone()
        } else {
            cwd.join(raw)
        };
        if !resolved.is_dir() {
            continue;
        }
        // Keep the clean non-verbatim path (avoid Windows `\\?\` UNC prefixes in CLI args) while
        // deduplicating via canonicalized path when possible.
        let dedup_key = resolved.canonicalize().unwrap_or_else(|_| resolved.clone());
        if seen_canon.insert(dedup_key) {
            out.push(resolved);
        }
    }
    out
}

pub(crate) fn codex_writable_roots_override_args(
    spec_env: &HashMap<String, String>,
    extra_dirs: &[PathBuf],
) -> Vec<String> {
    let codex_home = resolve_codex_home_with_env(spec_env);
    codex_writable_roots_override_args_from(codex_home.as_deref(), extra_dirs)
}

pub(crate) fn codex_writable_roots_override_args_from(
    codex_home: Option<&Path>,
    extra_dirs: &[PathBuf],
) -> Vec<String> {
    if extra_dirs.is_empty() {
        return Vec::new();
    }
    let mut merged: Vec<String> = Vec::new();
    if let Some(dir) = codex_home {
        for filename in ["config.toml", "managed_config.toml"] {
            let Ok(raw) = std::fs::read_to_string(dir.join(filename)) else {
                continue;
            };
            for existing in parse_codex_writable_roots(&raw) {
                if !existing.is_empty() && !merged.iter().any(|p| p == &existing) {
                    merged.push(existing);
                }
            }
        }
    }
    for dir in extra_dirs {
        let text = dir.to_string_lossy().trim().to_owned();
        if !text.is_empty() && !merged.iter().any(|p| p == &text) {
            merged.push(text);
        }
    }
    if merged.is_empty() {
        return Vec::new();
    }
    let Ok(encoded) = serde_json::to_string(&merged) else {
        return Vec::new();
    };
    vec![
        "-c".to_owned(),
        format!("sandbox_workspace_write.writable_roots={encoded}"),
    ]
}

fn parse_codex_writable_roots(toml_text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut in_sandbox_section = false;
    let mut in_multiline: Option<&'static str> = None;
    let mut pending_array: Option<String> = None;

    for raw_line in toml_text.lines() {
        if let Some(mut buf) = pending_array.take() {
            buf.push('\n');
            buf.push_str(raw_line);
            if let Some((items, closed)) = parse_toml_string_array(&buf) {
                if closed {
                    for item in items {
                        if !item.is_empty() && !out.iter().any(|p| p == &item) {
                            out.push(item);
                        }
                    }
                } else {
                    pending_array = Some(buf);
                }
            }
            continue;
        }

        if let Some(delim) = in_multiline {
            if let Some(end_idx) = raw_line.find(delim) {
                let rest = &raw_line[end_idx + delim.len()..];
                in_multiline = detect_unclosed_multiline(rest);
            }
            continue;
        }

        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        if trimmed.starts_with('[') {
            in_sandbox_section = false;
            if trimmed.starts_with("[[") {
                continue;
            }
            if let Some(header) = extract_toml_table_header(trimmed) {
                let segs = split_toml_dotted_path(header);
                if segs.len() == 1 && segs[0] == "sandbox_workspace_write" {
                    in_sandbox_section = true;
                }
            }
            continue;
        }

        if let Some((lhs, rhs)) = split_toml_assignment(trimmed) {
            let segs = split_toml_dotted_path(lhs);
            let is_target = (in_sandbox_section
                && segs.len() == 1
                && segs[0] == "writable_roots")
                || (segs.len() == 2
                    && segs[0] == "sandbox_workspace_write"
                    && segs[1] == "writable_roots");
            if is_target {
                if let Some((items, closed)) = parse_toml_string_array(rhs) {
                    if closed {
                        for item in items {
                            if !item.is_empty() && !out.iter().any(|p| p == &item) {
                                out.push(item);
                            }
                        }
                    } else {
                        pending_array = Some(rhs.to_owned());
                    }
                }
            } else {
                in_multiline = detect_unclosed_multiline(rhs);
            }
        }
    }

    out
}

fn parse_toml_string_array(raw: &str) -> Option<(Vec<String>, bool)> {
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'[' {
        return None;
    }
    i += 1;
    let mut items = Vec::new();
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' | b',' => {
                i += 1;
            }
            b'#' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b']' => {
                return Some((items, true));
            }
            b'"' => {
                i += 1;
                let mut val = String::new();
                let mut escape = false;
                let mut closed_str = false;
                while i < bytes.len() {
                    let ch = raw[i..].chars().next()?;
                    i += ch.len_utf8();
                    if escape {
                        match ch {
                            '\\' => val.push('\\'),
                            '"' => val.push('"'),
                            'n' => val.push('\n'),
                            'r' => val.push('\r'),
                            't' => val.push('\t'),
                            other => val.push(other),
                        }
                        escape = false;
                    } else if ch == '\\' {
                        escape = true;
                    } else if ch == '"' {
                        closed_str = true;
                        break;
                    } else {
                        val.push(ch);
                    }
                }
                if !closed_str {
                    return None;
                }
                items.push(val);
            }
            b'\'' => {
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i] != b'\'' {
                    i += 1;
                }
                if i >= bytes.len() {
                    return None;
                }
                items.push(raw[start..i].to_owned());
                i += 1;
            }
            _ => return None,
        }
    }
    Some((items, false))
}

pub(crate) fn remote_hands_lockdown_args(
    spec_env: &HashMap<String, String>,
    injected_servers: &[AcpMcpServer],
) -> Vec<String> {
    let codex_home = resolve_codex_home_with_env(spec_env);
    remote_hands_lockdown_args_from(codex_home.as_deref(), injected_servers)
}

pub(crate) fn remote_hands_lockdown_args_from(
    codex_home: Option<&Path>,
    injected_servers: &[AcpMcpServer],
) -> Vec<String> {
    let mut args = Vec::with_capacity(REMOTE_HANDS_DISABLED_CODEX_FEATURES.len() * 2 + 16);
    for feat in REMOTE_HANDS_DISABLED_CODEX_FEATURES {
        args.push("-c".to_owned());
        args.push(format!("features.{feat}=false"));
    }

    let injected_keys: HashSet<String> = injected_servers
        .iter()
        .flat_map(|s| {
            let raw = s.name.trim().to_owned();
            let clean = sanitize_toml_key(&s.name);
            [raw, clean]
        })
        .filter(|k| !k.is_empty())
        .collect();

    if let Some(dir) = codex_home {
        let mut seen_paths: HashSet<Vec<String>> = HashSet::new();
        for filename in ["config.toml", "managed_config.toml"] {
            let Ok(raw) = std::fs::read_to_string(dir.join(filename)) else {
                continue;
            };
            for path in parse_codex_mcp_server_paths(&raw) {
                if path.len() == 2
                    && path[0] == "mcp_servers"
                    && (injected_keys.contains(&path[1])
                        || injected_keys.contains(&sanitize_toml_key(&path[1])))
                {
                    continue;
                }
                if seen_paths.insert(path.clone()) {
                    let dotted = path
                        .iter()
                        .map(|seg| format_codex_toml_key(seg))
                        .collect::<Vec<_>>()
                        .join(".");
                    args.push("-c".to_owned());
                    args.push(format!("{dotted}.enabled=false"));
                }
            }
        }
    }

    args
}

fn format_codex_toml_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        key.to_owned()
    } else {
        serde_json::to_string(key).unwrap_or_else(|_| format!("\"{}\"", key.replace('"', "\\\"")))
    }
}

/// Extract exact TOML dotted paths of configured MCP server tables in Codex `config.toml`,
/// such as `["mcp_servers", "cua_repl"]` or `["profiles", "work", "mcp_servers", "foo"]`.
/// Preserving the exact path avoids inventing phantom top-level `mcp_servers.<name>` tables
/// (which Codex rejects as `invalid transport`).
fn parse_codex_mcp_server_paths(toml_text: &str) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = Vec::new();
    let mut seen: HashSet<Vec<String>> = HashSet::new();
    let mut active_mcp_prefix: Option<Vec<String>> = None;
    let mut in_multiline: Option<&'static str> = None;

    let mut record = |path: Vec<String>| {
        if seen.insert(path.clone()) {
            out.push(path);
        }
    };

    for raw_line in toml_text.lines() {
        if let Some(delim) = in_multiline {
            if let Some(end_idx) = raw_line.find(delim) {
                let rest = &raw_line[end_idx + delim.len()..];
                in_multiline = detect_unclosed_multiline(rest);
            }
            continue;
        }

        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        if trimmed.starts_with('[') {
            active_mcp_prefix = None;
            if trimmed.starts_with("[[") {
                continue;
            }
            if let Some(header) = extract_toml_table_header(trimmed) {
                let segs = split_toml_dotted_path(header);
                match segs.as_slice() {
                    [a] if a == "mcp_servers" => {
                        active_mcp_prefix = Some(vec!["mcp_servers".to_owned()]);
                    }
                    [a, name, ..] if a == "mcp_servers" && !name.is_empty() => {
                        record(vec!["mcp_servers".to_owned(), name.clone()]);
                    }
                    [p, prof, a] if p == "profiles" && !prof.is_empty() && a == "mcp_servers" => {
                        active_mcp_prefix =
                            Some(vec!["profiles".to_owned(), prof.clone(), "mcp_servers".to_owned()]);
                    }
                    [p, prof, a, name, ..]
                        if p == "profiles"
                            && !prof.is_empty()
                            && a == "mcp_servers"
                            && !name.is_empty() =>
                    {
                        record(vec![
                            "profiles".to_owned(),
                            prof.clone(),
                            "mcp_servers".to_owned(),
                            name.clone(),
                        ]);
                    }
                    _ => {}
                }
            }
            continue;
        }

        if let Some((lhs, rhs)) = split_toml_assignment(trimmed) {
            let segs = split_toml_dotted_path(lhs);
            if let Some(prefix) = active_mcp_prefix.as_ref() {
                if let Some(name) = segs.first().filter(|s| !s.is_empty()) {
                    let mut full = prefix.clone();
                    full.push(name.clone());
                    record(full);
                }
            } else {
                match segs.as_slice() {
                    [a, name, ..] if a == "mcp_servers" && !name.is_empty() => {
                        record(vec!["mcp_servers".to_owned(), name.clone()]);
                    }
                    [p, prof, a, name, ..]
                        if p == "profiles"
                            && !prof.is_empty()
                            && a == "mcp_servers"
                            && !name.is_empty() =>
                    {
                        record(vec![
                            "profiles".to_owned(),
                            prof.clone(),
                            "mcp_servers".to_owned(),
                            name.clone(),
                        ]);
                    }
                    _ => {}
                }
            }
            in_multiline = detect_unclosed_multiline(rhs);
        }
    }

    out
}

fn extract_toml_table_header(trimmed: &str) -> Option<&str> {
    let rest = trimmed.strip_prefix('[')?;
    let mut in_double = false;
    let mut in_single = false;
    let mut escape = false;
    for (idx, ch) in rest.char_indices() {
        if in_double {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                ']' => return Some(rest[..idx].trim()),
                '#' => return None,
                _ => {}
            }
        }
    }
    None
}

fn split_toml_assignment(line: &str) -> Option<(&str, &str)> {
    let mut in_double = false;
    let mut in_single = false;
    let mut escape = false;
    for (idx, ch) in line.char_indices() {
        if in_double {
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => return None,
                '=' => return Some((line[..idx].trim(), line[idx + 1..].trim())),
                _ => {}
            }
        }
    }
    None
}

fn split_toml_dotted_path(raw: &str) -> Vec<String> {
    let mut segs = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'#' {
            break;
        }
        if bytes[i] == b'"' {
            i += 1;
            let mut buf = String::new();
            let mut escape = false;
            while i < bytes.len() {
                let ch = raw[i..].chars().next().unwrap();
                i += ch.len_utf8();
                if escape {
                    buf.push(ch);
                    escape = false;
                } else if ch == '\\' {
                    escape = true;
                } else if ch == '"' {
                    break;
                } else {
                    buf.push(ch);
                }
            }
            segs.push(buf);
        } else if bytes[i] == b'\'' {
            i += 1;
            let start = i;
            while i < bytes.len() && bytes[i] != b'\'' {
                i += 1;
            }
            segs.push(raw[start..i].to_owned());
            if i < bytes.len() && bytes[i] == b'\'' {
                i += 1;
            }
        } else {
            let start = i;
            while i < bytes.len()
                && bytes[i] != b'.'
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b'#'
            {
                i += 1;
            }
            let seg = raw[start..i].trim();
            if !seg.is_empty() {
                segs.push(seg.to_owned());
            }
        }
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'.' {
            i += 1;
        } else {
            break;
        }
    }
    segs
}

fn detect_unclosed_multiline(rhs: &str) -> Option<&'static str> {
    for delim in ["\"\"\"", "'''"] {
        let mut count = 0usize;
        let mut rest = rhs;
        while let Some(pos) = rest.find(delim) {
            count += 1;
            rest = &rest[pos + delim.len()..];
        }
        if count % 2 == 1 {
            return Some(delim);
        }
    }
    None
}

pub(crate) fn discover_codex_cli_capabilities_from(
    codex_home: Option<&Path>,
) -> CachedAgentCapabilities {
    let mut current_model: Option<String> = None;
    let mut explicit_catalog_path: Option<std::path::PathBuf> = None;

    if let Some(dir) = codex_home {
        if let Ok(raw) = std::fs::read_to_string(dir.join("config.toml")) {
            for line in raw.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue;
                }
                // Only inspect top-level keys before the first [section] header.
                if trimmed.starts_with('[') {
                    break;
                }
                let Some((raw_key, raw_val)) = trimmed.split_once('=') else {
                    continue;
                };
                let key = raw_key.trim();
                let val = strip_toml_string(raw_val);
                if val.is_empty() {
                    continue;
                }
                if key == "model" {
                    current_model = Some(val);
                } else if key == "model_catalog_json" {
                    let p = std::path::PathBuf::from(&val);
                    explicit_catalog_path = Some(if p.is_absolute() { p } else { dir.join(p) });
                }
            }
        }
    }

    let mut models: Vec<AcpOptionItem> = Vec::new();
    if let Some(explicit) = explicit_catalog_path.as_deref() {
        models = load_codex_models_from_json(explicit);
    }
    if models.is_empty() {
        if let Some(dir) = codex_home {
            for filename in ["models.json", "models_cache.json", "model_catalog.json"] {
                let loaded = load_codex_models_from_json(&dir.join(filename));
                if !loaded.is_empty() {
                    models = loaded;
                    break;
                }
            }
        }
    }

    if let Some(ref cur) = current_model {
        if !models.iter().any(|m| m.id == *cur) {
            models.insert(
                0,
                AcpOptionItem {
                    id: cur.clone(),
                    name: cur.clone(),
                },
            );
        }
    }

    CachedAgentCapabilities {
        modes: vec![
            AcpOptionItem {
                id: "read-only".into(),
                name: "只读".into(),
            },
            AcpOptionItem {
                id: "auto".into(),
                name: "默认".into(),
            },
            AcpOptionItem {
                id: "full-access".into(),
                name: "完全访问".into(),
            },
        ],
        models,
        current_mode: Some("full-access".into()),
        current_model,
        ..CachedAgentCapabilities::default()
    }
}

fn sanitize_toml_key(raw: &str) -> String {
    raw.trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn strip_toml_string(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return rest[..end].trim().to_owned();
        }
    }
    if let Some(rest) = trimmed.strip_prefix('\'') {
        if let Some(end) = rest.find('\'') {
            return rest[..end].trim().to_owned();
        }
    }
    trimmed
        .split('#')
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .to_owned()
}

fn load_codex_models_from_json(path: &Path) -> Vec<AcpOptionItem> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let Some(arr) = value.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let visibility = item
            .get("visibility")
            .and_then(Value::as_str)
            .unwrap_or("list");
        if visibility.eq_ignore_ascii_case("hide") {
            continue;
        }
        let Some(slug) = item
            .get("slug")
            .or_else(|| item.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if out.iter().any(|existing: &AcpOptionItem| existing.id == slug) {
            continue;
        }
        let name = item
            .get("display_name")
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(slug);
        out.push(AcpOptionItem {
            id: slug.to_owned(),
            name: name.to_owned(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_real_codex_models_without_confusing_model_provider() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "model_provider = \"custom\"\nmodel = \"MiniMax-M3.1-Flash\"\n[model_providers.custom]\nmodel = \"ignored-section-model\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("models.json"),
            r#"{"models":[
                {"slug":"gpt-6-astra","display_name":"GPT-6 Astra","visibility":"list"},
                {"slug":"hidden-one","display_name":"Hidden","visibility":"hide"},
                {"slug":"glm-5.3","display_name":"glm-5.3","visibility":"list"}
            ]}"#,
        )
        .unwrap();

        let caps = discover_codex_cli_capabilities_from(Some(dir.path()));
        assert_eq!(caps.current_model.as_deref(), Some("MiniMax-M3.1-Flash"));
        let ids: Vec<&str> = caps.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["MiniMax-M3.1-Flash", "gpt-6-astra", "glm-5.3"]);
    }

    #[test]
    fn mcp_tool_call_completion_treats_null_error_as_ok_and_null_result_as_error() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let events = Some(tx);
        let mut content = String::new();
        let mut thinking = String::new();

        handle_item_completed(
            &json!({
                "id": "call-ok",
                "type": "mcp_tool_call",
                "tool": "hands_bash",
                "status": "completed",
                "result": {"content": [{"type": "text", "text": "workstation"}]},
                "error": null
            }),
            &mut content,
            &mut thinking,
            &events,
        );
        handle_item_completed(
            &json!({
                "id": "call-err",
                "type": "mcp_tool_call",
                "tool": "hands_write",
                "status": "failed",
                "result": null,
                "error": {"message": "denied"}
            }),
            &mut content,
            &mut thinking,
            &events,
        );

        match rx.try_recv().unwrap() {
            AcpEvent::ToolFinished { call_id, ok, output, .. } => {
                assert_eq!(call_id, "call-ok");
                assert!(ok);
                assert!(output.contains("workstation"));
            }
            other => panic!("unexpected event: {other:?}"),
        }
        match rx.try_recv().unwrap() {
            AcpEvent::ToolFinished { call_id, ok, output, .. } => {
                assert_eq!(call_id, "call-err");
                assert!(!ok);
                assert!(output.contains("denied"));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_exec_times_out_and_kills_stalled_startup() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("mock-codex-hang.sh");
        std::fs::write(&script, "#!/bin/sh\nsleep 10\n").unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let spec = AcpAgentSpec {
            id: "codex".into(),
            name: "Codex".into(),
            program: Some(script.clone()),
            args: vec![],
            env: std::collections::HashMap::new(),
            handshake_timeout: std::time::Duration::from_millis(200),
            default_modes: vec![],
            transport: crate::types::AcpTransport::CodexExecJson,
        };
        let req = AcpTurnRequest {
            agent_id: "coder".into(),
            window_id: "fork-test".into(),
            acp_agent: "codex".into(),
            cwd: dir.path().to_path_buf(),
            prompt: "hello".into(),
            bootstrap_prompt: None,
            images: vec![],
            existing_session_id: None,
            read_only: false,
            workspace_read_only: false,
            remote_hands_only: false,
            acp_mode: None,
            acp_model: None,
            mcp_servers: vec![],
            extra_writable_roots: vec![],
        };

        let started = std::time::Instant::now();
        let err = run_codex_exec_json_turn(&script, &spec, &req, None, None)
            .await
            .unwrap_err();
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        let msg = err.to_string();
        assert!(msg.contains("timed out"), "unexpected error: {msg}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_exec_ignores_transient_reconnect_error_when_turn_completes() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("mock-codex-reconnect.sh");
        std::fs::write(
            &script,
            r#"#!/bin/sh
cat >/dev/null
printf '%s\n' '{"type":"thread.started","thread_id":"thr-rec-1"}'
printf '%s\n' '{"type":"turn.started"}'
printf '%s\n' '{"type":"error","message":"Reconnecting... 1/5 (unexpected status 502 Bad Gateway)"}'
printf '%s\n' '{"type":"error","message":"Reconnecting... 2/5 (unexpected status 502 Bad Gateway)"}'
printf '%s\n' '{"type":"item.completed","item":{"id":"m1","type":"agent_message","text":"RECOVERED_OK"}}'
printf '%s\n' '{"type":"turn.completed","usage":{"input_tokens":100,"output_tokens":5}}'
"#,
        )
        .unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let spec = AcpAgentSpec {
            id: "codex".into(),
            name: "Codex".into(),
            program: Some(script.clone()),
            args: vec![],
            env: std::collections::HashMap::new(),
            handshake_timeout: std::time::Duration::from_secs(5),
            default_modes: vec![],
            transport: crate::types::AcpTransport::CodexExecJson,
        };
        let req = AcpTurnRequest {
            agent_id: "coder".into(),
            window_id: "main".into(),
            acp_agent: "codex".into(),
            cwd: dir.path().to_path_buf(),
            prompt: "hello".into(),
            bootstrap_prompt: None,
            images: vec![],
            existing_session_id: None,
            read_only: false,
            workspace_read_only: false,
            remote_hands_only: false,
            acp_mode: None,
            acp_model: Some("glm-5.3".into()),
            mcp_servers: vec![],
            extra_writable_roots: vec![],
        };

        let out = run_codex_exec_json_turn(&script, &spec, &req, None, None)
            .await
            .expect("transient reconnect errors before turn.completed must not fail turn");
        assert_eq!(out.session_id, "thr-rec-1");
        assert_eq!(out.content, "RECOVERED_OK");
        assert_eq!(out.usage.and_then(|u| u.used_tokens), Some(105));
    }

    #[test]
    fn parse_codex_mcp_server_paths_handles_tables_quoted_inline_profiles_and_multiline() {
        let toml = r#"
model = "gpt-5.4"
notes = """
[mcp_servers.fake_in_multiline]
command = "nope"
"""
mcp_servers.top_dotted.command = "node"

[mcp_servers.cua_repl]
command = "ChatGPT"

[mcp_servers.zai-mcp-server]
command = "npx"

[mcp_servers.zai-mcp-server.env]
FOO = "bar"

[mcp_servers."my.dotted"] # trailing comment
url = "http://127.0.0.1:9000"

[mcp_servers.'lit.server']
url = "http://127.0.0.1:9001"

[mcp_servers]
inline_srv = { command = "echo" }

[profiles.work.mcp_servers.prof_repl]
command = "node"

[projects."/tmp/foo"]
trust_level = "trusted"
"#;

        let paths = parse_codex_mcp_server_paths(toml);
        assert_eq!(
            paths,
            vec![
                vec!["mcp_servers".to_owned(), "top_dotted".to_owned()],
                vec!["mcp_servers".to_owned(), "cua_repl".to_owned()],
                vec!["mcp_servers".to_owned(), "zai-mcp-server".to_owned()],
                vec!["mcp_servers".to_owned(), "my.dotted".to_owned()],
                vec!["mcp_servers".to_owned(), "lit.server".to_owned()],
                vec!["mcp_servers".to_owned(), "inline_srv".to_owned()],
                vec![
                    "profiles".to_owned(),
                    "work".to_owned(),
                    "mcp_servers".to_owned(),
                    "prof_repl".to_owned()
                ],
            ]
        );
    }

    #[test]
    fn remote_hands_lockdown_args_disables_local_features_and_host_mcps_but_keeps_injected() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            r#"
[mcp_servers.cua_repl]
command = "ChatGPT"

[mcp_servers.zai-mcp-server]
command = "npx"

[mcp_servers."my.dotted"]
url = "http://127.0.0.1:9999"

[mcp_servers.astmora_core]
url = "http://127.0.0.1:8000/api/mcp"

[profiles.work.mcp_servers.work_repl]
command = "node"
"#,
        )
        .unwrap();

        let injected = vec![AcpMcpServer::http(
            "astmora-core",
            "http://127.0.0.1:4321/api/mcp",
            Some("tok".into()),
        )];
        let args = remote_hands_lockdown_args_from(Some(dir.path()), &injected);
        assert!(args.iter().any(|a| a == "features.shell_tool=false"));
        assert!(args.iter().any(|a| a == "features.code_mode_host=false"));
        assert!(args.iter().any(|a| a == "features.js_repl=false"));
        assert!(args.iter().any(|a| a == "features.unified_exec=false"));
        assert!(args.iter().any(|a| a == "features.plugins=false"));
        assert!(args.iter().any(|a| a == "mcp_servers.cua_repl.enabled=false"));
        assert!(args
            .iter()
            .any(|a| a == "mcp_servers.zai-mcp-server.enabled=false"));
        assert!(args
            .iter()
            .any(|a| a == r#"mcp_servers."my.dotted".enabled=false"#));
        assert!(args
            .iter()
            .any(|a| a == "profiles.work.mcp_servers.work_repl.enabled=false"));
        assert!(
            !args.iter().any(|a| a.contains("astmora_core")),
            "injected astmora_core must not be disabled: {args:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_exec_remote_hands_only_passes_lockdown_args_on_fresh_and_resume() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let codex_home = dir.path().join("codex-home");
        std::fs::create_dir_all(&codex_home).unwrap();
        std::fs::write(
            codex_home.join("config.toml"),
            "[mcp_servers.cua_repl]\ncommand = \"ChatGPT\"\n[mcp_servers.lanhu]\nurl = \"https://example.invalid\"\n",
        )
        .unwrap();

        let argv_log = dir.path().join("argv.txt");
        let script = dir.path().join("mock-codex-argv.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\ncat >/dev/null\nprintf '%s\\n' '{{\"type\":\"thread.started\",\"thread_id\":\"thr-lock-1\"}}'\nprintf '%s\\n' '{{\"type\":\"item.completed\",\"item\":{{\"id\":\"m1\",\"type\":\"agent_message\",\"text\":\"OK\"}}}}'\nprintf '%s\\n' '{{\"type\":\"turn.completed\",\"usage\":{{\"input_tokens\":10,\"output_tokens\":2}}}}'\n",
                argv_log.display()
            ),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let mut env = HashMap::new();
        env.insert(
            "CODEX_HOME".to_owned(),
            codex_home.to_string_lossy().into_owned(),
        );
        let spec = AcpAgentSpec {
            id: "codex".into(),
            name: "Codex".into(),
            program: Some(script.clone()),
            args: vec![],
            env,
            handshake_timeout: std::time::Duration::from_secs(5),
            default_modes: vec![],
            transport: crate::types::AcpTransport::CodexExecJson,
        };
        let mcp = vec![AcpMcpServer::http(
            "astmora-core",
            "http://127.0.0.1:4321/api/mcp",
            Some("tok".into()),
        )];

        // Fresh remote_hands_only turn
        let req_fresh = AcpTurnRequest {
            agent_id: "coder".into(),
            window_id: "main".into(),
            acp_agent: "codex".into(),
            cwd: dir.path().to_path_buf(),
            prompt: "hello".into(),
            bootstrap_prompt: None,
            images: vec![],
            existing_session_id: None,
            read_only: false,
            workspace_read_only: false,
            remote_hands_only: true,
            acp_mode: None,
            acp_model: None,
            mcp_servers: mcp.clone(),
            extra_writable_roots: vec![],
        };
        run_codex_exec_json_turn(&script, &spec, &req_fresh, None, None)
            .await
            .unwrap();
        let fresh_argv = std::fs::read_to_string(&argv_log).unwrap();
        assert!(fresh_argv.contains("features.shell_tool=false"));
        assert!(fresh_argv.contains("features.code_mode_host=false"));
        assert!(fresh_argv.contains("mcp_servers.cua_repl.enabled=false"));
        assert!(fresh_argv.contains("mcp_servers.lanhu.enabled=false"));
        assert!(fresh_argv.contains("mcp_servers.astmora_core.enabled=true"));

        // Resume remote_hands_only turn
        let mut req_resume = req_fresh.clone();
        req_resume.existing_session_id = Some("thr-lock-1".into());
        run_codex_exec_json_turn(&script, &spec, &req_resume, None, None)
            .await
            .unwrap();
        let resume_argv = std::fs::read_to_string(&argv_log).unwrap();
        assert!(resume_argv.lines().any(|l| l == "resume"));
        assert!(resume_argv.contains("sandbox_mode=\"read-only\""));
        assert!(resume_argv.contains("features.shell_tool=false"));
        assert!(resume_argv.contains("mcp_servers.cua_repl.enabled=false"));
        assert!(resume_argv.contains("mcp_servers.astmora_core.enabled=true"));

        // Local (non-remote_hands_only) turn must NOT strip host MCPs or shell
        let mut req_local = req_fresh;
        req_local.remote_hands_only = false;
        run_codex_exec_json_turn(&script, &spec, &req_local, None, None)
            .await
            .unwrap();
        let local_argv = std::fs::read_to_string(&argv_log).unwrap();
        assert!(!local_argv.contains("features.shell_tool=false"));
        assert!(!local_argv.contains("mcp_servers.cua_repl.enabled=false"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_exec_workspace_read_only_enforces_readonly_sandbox_while_keeping_memory_and_schedule() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let argv_log = dir.path().join("argv.txt");
        let script = dir.path().join("mock-codex.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\ncat >/dev/null\nprintf '%s\\n' '{{\"type\":\"thread.started\",\"thread_id\":\"thr-ro-1\"}}'\nprintf '%s\\n' '{{\"type\":\"turn.started\"}}'\nprintf '%s\\n' '{{\"type\":\"item.completed\",\"item\":{{\"id\":\"m1\",\"type\":\"agent_message\",\"text\":\"OK\"}}}}'\nprintf '%s\\n' '{{\"type\":\"turn.completed\",\"usage\":{{\"input_tokens\":10,\"output_tokens\":2}}}}'\n",
                argv_log.display()
            ),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let spec = AcpAgentSpec {
            id: "codex".into(),
            name: "Codex".into(),
            program: Some(script.clone()),
            args: vec![],
            env: std::collections::HashMap::new(),
            handshake_timeout: std::time::Duration::from_secs(5),
            default_modes: vec![],
            transport: crate::types::AcpTransport::CodexExecJson,
        };
        let mcp = vec![AcpMcpServer::http(
            "astmora-core",
            "http://127.0.0.1:4321/api/mcp",
            Some("tok".into()),
        )];

        let req_fresh = AcpTurnRequest {
            agent_id: "intelligence-hub".into(),
            window_id: "main".into(),
            acp_agent: "codex".into(),
            cwd: dir.path().to_path_buf(),
            prompt: "hello".into(),
            bootstrap_prompt: None,
            images: vec![],
            existing_session_id: None,
            read_only: false,
            workspace_read_only: true,
            remote_hands_only: false,
            acp_mode: Some("full-access".into()),
            acp_model: None,
            mcp_servers: mcp,
            extra_writable_roots: vec![],
        };
        run_codex_exec_json_turn(&script, &spec, &req_fresh, None, None)
            .await
            .unwrap();
        let fresh_lines: Vec<String> = std::fs::read_to_string(&argv_log)
            .unwrap()
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        assert!(fresh_lines.windows(2).any(|w| w[0] == "-s" && w[1] == "read-only"));
        assert!(!fresh_lines
            .iter()
            .any(|l| l == "--dangerously-bypass-approvals-and-sandbox"));
        let disabled_line = fresh_lines
            .iter()
            .find(|l| l.starts_with("mcp_servers.astmora_core.disabled_tools="))
            .expect("expected disabled_tools for astmora-core");
        assert!(disabled_line.contains("\"hands_write\""));
        assert!(disabled_line.contains("\"bash\""));
        assert!(!disabled_line.contains("memory_write"));
        assert!(!disabled_line.contains("schedule"));

        let mut req_resume = req_fresh;
        req_resume.existing_session_id = Some("thr-ro-1".into());
        run_codex_exec_json_turn(&script, &spec, &req_resume, None, None)
            .await
            .unwrap();
        let resume_lines: Vec<String> = std::fs::read_to_string(&argv_log)
            .unwrap()
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        assert!(resume_lines.iter().any(|l| l == "resume"));
        assert!(resume_lines
            .iter()
            .any(|l| l == "sandbox_mode=\"read-only\""));
        assert!(!resume_lines
            .iter()
            .any(|l| l == "--dangerously-bypass-approvals-and-sandbox"));
    }

    #[test]
    fn parse_codex_writable_roots_handles_inline_multiline_and_windows_paths() {
        let toml = r#"
[other]
writable_roots = ["/ignored/path"]

[sandbox_workspace_write]
# inline comment
writable_roots = [
    'D:\work\projects', # literal windows path
    "E:\\data\\shared",
    "/tmp/existing",
]
"#;
        let roots = parse_codex_writable_roots(toml);
        assert_eq!(
            roots,
            vec![
                r"D:\work\projects".to_owned(),
                r"E:\data\shared".to_owned(),
                "/tmp/existing".to_owned(),
            ]
        );

        let dotted = r#"sandbox_workspace_write.writable_roots = ['C:\extra', "/var/tmp"]"#;
        assert_eq!(
            parse_codex_writable_roots(dotted),
            vec![r"C:\extra".to_owned(), "/var/tmp".to_owned()]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_exec_defaults_to_full_access_on_fresh_and_resume_matching_acp_stdio() {
        use std::os::unix::fs::PermissionsExt;

        let caps = discover_codex_cli_capabilities_from(None);
        assert_eq!(caps.current_mode.as_deref(), Some("full-access"));

        let dir = tempfile::tempdir().unwrap();
        let argv_log = dir.path().join("argv.txt");
        let script = dir.path().join("mock-codex-default.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\ncat >/dev/null\nprintf '%s\\n' '{{\"type\":\"thread.started\",\"thread_id\":\"thr-def-1\"}}'\nprintf '%s\\n' '{{\"type\":\"item.completed\",\"item\":{{\"id\":\"m1\",\"type\":\"agent_message\",\"text\":\"OK\"}}}}'\nprintf '%s\\n' '{{\"type\":\"turn.completed\",\"usage\":{{\"input_tokens\":5,\"output_tokens\":2}}}}'\n",
                argv_log.display()
            ),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let spec = AcpAgentSpec {
            id: "codex".into(),
            name: "Codex".into(),
            program: Some(script.clone()),
            args: vec![],
            env: HashMap::new(),
            handshake_timeout: std::time::Duration::from_secs(5),
            default_modes: vec![],
            transport: crate::types::AcpTransport::CodexExecJson,
        };

        let req_fresh = AcpTurnRequest {
            agent_id: "coder".into(),
            window_id: "main".into(),
            acp_agent: "codex".into(),
            cwd: dir.path().to_path_buf(),
            prompt: "copy files".into(),
            bootstrap_prompt: None,
            images: vec![],
            existing_session_id: None,
            read_only: false,
            workspace_read_only: false,
            remote_hands_only: false,
            acp_mode: None,
            acp_model: None,
            mcp_servers: vec![],
            extra_writable_roots: vec![],
        };
        let fresh_out = run_codex_exec_json_turn(&script, &spec, &req_fresh, None, None)
            .await
            .unwrap();
        assert_eq!(fresh_out.current_mode.as_deref(), Some("full-access"));
        let fresh_lines: Vec<String> = std::fs::read_to_string(&argv_log)
            .unwrap()
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        assert!(fresh_lines
            .iter()
            .any(|l| l == "--dangerously-bypass-approvals-and-sandbox"));
        assert!(!fresh_lines
            .windows(2)
            .any(|w| w[0] == "-s" && w[1] == "workspace-write"));

        let mut req_resume = req_fresh;
        req_resume.existing_session_id = Some("thr-def-1".into());
        let resume_out = run_codex_exec_json_turn(&script, &spec, &req_resume, None, None)
            .await
            .unwrap();
        assert_eq!(resume_out.current_mode.as_deref(), Some("full-access"));
        let resume_lines: Vec<String> = std::fs::read_to_string(&argv_log)
            .unwrap()
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        assert!(resume_lines.iter().any(|l| l == "resume"));
        assert!(resume_lines
            .iter()
            .any(|l| l == "--dangerously-bypass-approvals-and-sandbox"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_exec_explicit_auto_forwards_extra_writable_roots_and_read_only_strips_them() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let extra_abs = dir.path().join("extra-abs");
        let extra_rel = dir.path().join("extra-rel");
        let missing = dir.path().join("does-not-exist");
        let codex_home = dir.path().join("codex-home");
        std::fs::create_dir_all(&extra_abs).unwrap();
        std::fs::create_dir_all(&extra_rel).unwrap();
        std::fs::create_dir_all(&codex_home).unwrap();
        std::fs::write(
            codex_home.join("config.toml"),
            "[sandbox_workspace_write]\nwritable_roots = ['D:\\work\\existing']\n",
        )
        .unwrap();

        let argv_log = dir.path().join("argv.txt");
        let script = dir.path().join("mock-codex-auto.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\ncat >/dev/null\nprintf '%s\\n' '{{\"type\":\"thread.started\",\"thread_id\":\"thr-auto-1\"}}'\nprintf '%s\\n' '{{\"type\":\"item.completed\",\"item\":{{\"id\":\"m1\",\"type\":\"agent_message\",\"text\":\"OK\"}}}}'\nprintf '%s\\n' '{{\"type\":\"turn.completed\",\"usage\":{{\"input_tokens\":5,\"output_tokens\":2}}}}'\n",
                argv_log.display()
            ),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let mut env = HashMap::new();
        env.insert(
            "CODEX_HOME".to_owned(),
            codex_home.to_string_lossy().into_owned(),
        );
        let spec = AcpAgentSpec {
            id: "codex".into(),
            name: "Codex".into(),
            program: Some(script.clone()),
            args: vec![],
            env,
            handshake_timeout: std::time::Duration::from_secs(5),
            default_modes: vec![],
            transport: crate::types::AcpTransport::CodexExecJson,
        };

        let req_auto_fresh = AcpTurnRequest {
            agent_id: "coder".into(),
            window_id: "main".into(),
            acp_agent: "codex".into(),
            cwd: dir.path().to_path_buf(),
            prompt: "copy".into(),
            bootstrap_prompt: None,
            images: vec![],
            existing_session_id: None,
            read_only: false,
            workspace_read_only: false,
            remote_hands_only: false,
            acp_mode: Some("auto".into()),
            acp_model: None,
            mcp_servers: vec![],
            extra_writable_roots: vec![
                extra_abs.clone(),
                PathBuf::from("extra-rel"),
                extra_abs.clone(),
                missing.clone(),
            ],
        };
        let out_fresh = run_codex_exec_json_turn(&script, &spec, &req_auto_fresh, None, None)
            .await
            .unwrap();
        assert_eq!(out_fresh.current_mode.as_deref(), Some("auto"));
        let fresh_lines: Vec<String> = std::fs::read_to_string(&argv_log)
            .unwrap()
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        assert!(fresh_lines
            .windows(2)
            .any(|w| w[0] == "-s" && w[1] == "workspace-write"));
        assert!(!fresh_lines
            .iter()
            .any(|l| l == "--dangerously-bypass-approvals-and-sandbox"));
        let add_dirs: Vec<&str> = fresh_lines
            .windows(2)
            .filter(|w| w[0] == "--add-dir")
            .map(|w| w[1].as_str())
            .collect();
        assert_eq!(add_dirs.len(), 2, "expected deduped existing dirs: {add_dirs:?}");
        assert!(add_dirs.contains(&extra_abs.to_string_lossy().as_ref()));
        assert!(add_dirs.contains(&extra_rel.to_string_lossy().as_ref()));

        // Resume in explicit `auto` mode passes `-c sandbox_mode="workspace-write"` and merges
        // `config.toml` writable_roots with `extra_writable_roots` without using `--add-dir`.
        let mut req_auto_resume = req_auto_fresh.clone();
        req_auto_resume.existing_session_id = Some("thr-auto-1".into());
        run_codex_exec_json_turn(&script, &spec, &req_auto_resume, None, None)
            .await
            .unwrap();
        let resume_lines: Vec<String> = std::fs::read_to_string(&argv_log)
            .unwrap()
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        assert!(resume_lines.iter().any(|l| l == "resume"));
        assert!(resume_lines
            .iter()
            .any(|l| l == "sandbox_mode=\"workspace-write\""));
        assert!(!resume_lines.iter().any(|l| l == "--add-dir"));
        assert!(!resume_lines
            .iter()
            .any(|l| l == "--dangerously-bypass-approvals-and-sandbox"));
        let roots_cfg = resume_lines
            .iter()
            .find(|l| l.starts_with("sandbox_workspace_write.writable_roots="))
            .expect("expected merged writable_roots override on resume");
        assert!(
            roots_cfg.contains(r#""D:\\work\\existing""#),
            "existing config.toml root must be preserved: {roots_cfg}"
        );
        assert!(
            roots_cfg.contains(extra_abs.to_string_lossy().as_ref()),
            "extra_abs must be forwarded: {roots_cfg}"
        );
        assert!(
            roots_cfg.contains(extra_rel.to_string_lossy().as_ref()),
            "extra_rel must be forwarded: {roots_cfg}"
        );

        // Read-only mode must NEVER forward extra_writable_roots or bypass flags.
        let mut req_ro = req_auto_fresh;
        req_ro.acp_mode = Some("read-only".into());
        run_codex_exec_json_turn(&script, &spec, &req_ro, None, None)
            .await
            .unwrap();
        let ro_lines: Vec<String> = std::fs::read_to_string(&argv_log)
            .unwrap()
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        assert!(ro_lines
            .windows(2)
            .any(|w| w[0] == "-s" && w[1] == "read-only"));
        assert!(!ro_lines.iter().any(|l| l == "--add-dir"));
        assert!(!ro_lines
            .iter()
            .any(|l| l.contains("writable_roots")));
        assert!(!ro_lines
            .iter()
            .any(|l| l == "--dangerously-bypass-approvals-and-sandbox"));
    }
}
