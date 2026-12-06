use std::{
    path::Path,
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

fn acp_idle_timeout() -> std::time::Duration {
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
    cmd.arg("exec");

    let reused_session = request
        .existing_session_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());

    let effective_mode = if request.read_only {
        Some("read-only")
    } else {
        request
            .acp_mode
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
    };

    if reused_session.is_some() {
        cmd.arg("resume");
    }

    cmd.arg("--json").arg("--skip-git-repo-check");

    if reused_session.is_none() {
        cmd.arg("-C").arg(&request.cwd);
        if request.remote_hands_only {
            cmd.arg("-s").arg("read-only");
        } else {
            match effective_mode {
                Some("read-only" | "plan") => {
                    cmd.arg("-s").arg("read-only");
                }
                Some("full-access" | "full_access" | "danger-full-access" | "yolo") => {
                    cmd.arg("--dangerously-bypass-approvals-and-sandbox");
                }
                _ => {
                    cmd.arg("-s").arg("workspace-write");
                }
            }
        }
    } else if request.remote_hands_only {
        cmd.arg("-c").arg("sandbox_mode=\"read-only\"");
    } else if matches!(
        effective_mode,
        Some("full-access" | "full_access" | "danger-full-access" | "yolo")
    ) {
        cmd.arg("--dangerously-bypass-approvals-and-sandbox");
    }

    if request.remote_hands_only {
        cmd.arg("--disable").arg("shell_tool");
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
        cmd.arg("-c").arg(format!(
            "mcp_servers.{key}.default_tools_approval_mode=\"approve\""
        ));
        cmd.arg("-c")
            .arg(format!("mcp_servers.{key}.tool_timeout_sec=330"));
        if request.read_only && server.name == "astmora-core" {
            cmd.arg("-c").arg(format!(
                "mcp_servers.{key}.disabled_tools=[\"hands_write\",\"hands_edit\",\"hands_apply_patch\",\"hands_bash\",\"memory_write\",\"schedule\"]"
            ));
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

    for (k, v) in &spec.env {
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

    let mut child = cmd.spawn().map_err(|error| {
        AcpError::Process(format!("failed to spawn {}: {error}", program.display()))
    })?;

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
                turn_error = Some(msg.to_owned());
            }
            "error" => {
                if let Some(msg) = value.get("message").and_then(Value::as_str) {
                    turn_error = Some(msg.to_owned());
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
    if !status.success() && content.is_empty() {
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

fn resolve_codex_home() -> Option<std::path::PathBuf> {
    if let Some(raw) = std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty()) {
        return Some(std::path::PathBuf::from(raw));
    }
    super::catalog::home_dir().map(|h| h.join(".codex"))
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
        current_mode: Some("auto".into()),
        current_model,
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
            remote_hands_only: false,
            acp_mode: None,
            acp_model: None,
            mcp_servers: vec![],
        };

        let started = std::time::Instant::now();
        let err = run_codex_exec_json_turn(&script, &spec, &req, None, None)
            .await
            .unwrap_err();
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        let msg = err.to_string();
        assert!(msg.contains("timed out"), "unexpected error: {msg}");
    }
}
