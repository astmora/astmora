use std::collections::HashMap;

use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::error::AcpError;

use super::types::{
    AcpEvent, AcpMcpServer, AcpMcpTransport, AcpOptionItem, AcpUsage, CachedAgentCapabilities,
};

pub const MAX_TOOL_OUTPUT_CHARS: usize = 16_000;

#[derive(Clone, Debug)]
pub(crate) struct ToolState {
    pub id: String,
    pub name: String,
    pub detail: String,
    pub arguments: Value,
    pub output: String,
    pub started_emitted: bool,
    pub finished: bool,
}

pub(crate) fn emit(events: &Option<mpsc::UnboundedSender<AcpEvent>>, event: AcpEvent) {
    if let Some(tx) = events {
        let _ = tx.send(event);
    }
}

/// Serialize MCP servers according to ACP v1 `session/new` schema:
/// - Stdio MCP servers are baseline-supported by all ACP agents (`name`, `command`, `args`, `env`).
/// - HTTP MCP servers are included when the agent advertises `mcpCapabilities.http = true`.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn serialize_acp_mcp_servers(servers: &[AcpMcpServer], supports_http: bool) -> Vec<Value> {
    serialize_acp_mcp_servers_with_bridge(servers, supports_http, None)
}

/// Same as [`serialize_acp_mcp_servers`], except when `!supports_http` and a local `astmora` CLI
/// binary (`mcp-stdio-bridge`) is available, HTTP MCP servers are wrapped as Stdio MCP bridges so
/// stdio-only ACP agents can still reach `astmora-core` / remote Hands tools.
pub(crate) fn serialize_acp_mcp_servers_with_bridge(
    servers: &[AcpMcpServer],
    supports_http: bool,
    stdio_bridge_bin: Option<&std::path::Path>,
) -> Vec<Value> {
    servers
        .iter()
        .filter_map(|server| match &server.transport {
            AcpMcpTransport::Stdio { command, args, env } => {
                let env_arr: Vec<Value> = env
                    .iter()
                    .map(|(k, v)| json!({ "name": k, "value": v }))
                    .collect();
                Some(json!({
                    "name": server.name,
                    "command": command,
                    "args": args,
                    "env": env_arr,
                }))
            }
            AcpMcpTransport::Http { url, bearer_token } => {
                if !supports_http {
                    let bin = stdio_bridge_bin?;
                    let mut env_arr = Vec::new();
                    if let Some(token) = bearer_token.as_deref().filter(|t| !t.is_empty()) {
                        env_arr.push(json!({
                            "name": "ASTMORA_MCP_BRIDGE_TOKEN",
                            "value": token,
                        }));
                    }
                    return Some(json!({
                        "name": server.name,
                        "command": bin.to_string_lossy(),
                        "args": ["mcp-stdio-bridge", url],
                        "env": env_arr,
                    }));
                }
                let mut headers = Vec::new();
                if let Some(token) = bearer_token.as_deref().filter(|t| !t.is_empty()) {
                    headers.push(json!({
                        "name": "Authorization",
                        "value": format!("Bearer {token}"),
                    }));
                }
                Some(json!({
                    "type": "http",
                    "name": server.name,
                    "url": url,
                    "headers": headers,
                }))
            }
        })
        .collect()
}

pub(crate) fn is_server_request(msg: &Value) -> bool {
    msg.get("id").is_some() && msg.get("method").and_then(Value::as_str).is_some()
}

/// Match both numeric JSON-RPC response IDs and stringified numeric IDs (`"1"` for `1`).
pub(crate) fn response_matches_id(msg: &Value, id: u64) -> bool {
    if msg.get("method").is_some() {
        return false;
    }
    match msg.get("id") {
        Some(Value::Number(num)) => num.as_u64() == Some(id),
        Some(Value::String(text)) => text.trim().parse::<u64>().ok() == Some(id),
        _ => false,
    }
}

pub(crate) fn extract_rpc_result(msg: Value, method: &str) -> Result<Value, AcpError> {
    if let Some(error) = msg.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown ACP error");
        let detail = error
            .pointer("/data/message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != message);
        let code = error.get("code").and_then(Value::as_i64);
        let full = match detail {
            Some(detail) => format!("{message}: {detail}"),
            None => message.to_owned(),
        };
        return Err(AcpError::Protocol(match code {
            Some(code) => format!("{method} failed ({code}): {full}"),
            None => format!("{method} failed: {full}"),
        }));
    }
    Ok(msg.get("result").cloned().unwrap_or(Value::Null))
}

pub(crate) fn choose_permission_outcome(options: &[Value], read_only: bool) -> Value {
    if read_only {
        if let Some(reject_id) = options.iter().find_map(|opt| {
            let kind = opt.get("kind").and_then(Value::as_str).unwrap_or("");
            if kind.starts_with("reject") {
                opt.get("optionId").and_then(Value::as_str)
            } else {
                None
            }
        }) {
            return json!({ "outcome": "selected", "optionId": reject_id });
        }
        return json!({ "outcome": "cancelled" });
    }

    let preferred = options
        .iter()
        .find_map(|opt| {
            let kind = opt.get("kind").and_then(Value::as_str).unwrap_or("");
            if matches!(kind, "allow_once" | "allow_always") {
                opt.get("optionId").and_then(Value::as_str)
            } else {
                None
            }
        })
        .or_else(|| {
            options
                .first()
                .and_then(|opt| opt.get("optionId"))
                .and_then(Value::as_str)
        });

    match preferred {
        Some(option_id) => json!({ "outcome": "selected", "optionId": option_id }),
        None => json!({ "outcome": "cancelled" }),
    }
}

/// In Brain/Hands split mode (`remote_hands_only`), block all compute-host local file/shell tool
/// permissions while allowing `astmora-core` MCP tools (subject to `read_only` / `workspace_read_only`).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn choose_permission_outcome_for_remote_hands(params: &Value, read_only: bool) -> Value {
    choose_permission_outcome_for_remote_hands_scoped(params, read_only, false)
}

pub(crate) fn choose_permission_outcome_for_remote_hands_scoped(
    params: &Value,
    read_only: bool,
    workspace_read_only: bool,
) -> Value {
    let (options, tool_call, _name_haystack, _full_haystack, _kind) =
        extract_permission_tool_context(params);

    let Some(mcp_ident) = structured_astmora_mcp_ident(tool_call) else {
        return choose_permission_outcome(options, true);
    };

    choose_permission_outcome_for_astmora_mcp(
        options,
        tool_call,
        &mcp_ident,
        read_only,
        workspace_read_only,
    )
}

/// In Hub main session (`workspace_read_only`), block all local file writes/edits/deletes and
/// shell execution while allowing local read-only inspection (`read_file`, `grep`, `glob`, etc.)
/// and Astmora MCP orchestration tools (except mutating `hands_*` / workspace actions).
pub(crate) fn choose_permission_outcome_for_workspace_read_only(
    params: &Value,
    read_only: bool,
) -> Value {
    let (options, tool_call, name_haystack, full_haystack, kind) =
        extract_permission_tool_context(params);

    if let Some(mcp_ident) = structured_astmora_mcp_ident(tool_call) {
        return choose_permission_outcome_for_astmora_mcp(
            options,
            tool_call,
            &mcp_ident,
            read_only,
            true,
        );
    }

    if read_only {
        return choose_permission_outcome(options, true);
    }

    if matches!(kind.as_str(), "edit" | "delete" | "move" | "execute")
        || has_mutating_local_tool_token(&name_haystack)
    {
        return choose_permission_outcome(options, true);
    }

    if matches!(kind.as_str(), "read" | "search" | "think") {
        return choose_permission_outcome(options, false);
    }

    if has_mutating_local_tool_token(&full_haystack) {
        return choose_permission_outcome(options, true);
    }

    if has_readonly_local_tool_token(&full_haystack) {
        return choose_permission_outcome(options, false);
    }

    choose_permission_outcome(options, true)
}

fn extract_permission_tool_context(params: &Value) -> (&[Value], &Value, String, String, String) {
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let tool_call = params.get("toolCall").unwrap_or(&Value::Null);

    let mut name_haystack = String::new();
    for key in ["name", "toolName"] {
        if let Some(s) = tool_call.get(key).and_then(Value::as_str) {
            name_haystack.push(' ');
            name_haystack.push_str(&s.to_ascii_lowercase());
        }
    }

    let mut full_haystack = name_haystack.clone();
    if let Some(title) = tool_call.get("title").and_then(Value::as_str) {
        full_haystack.push(' ');
        full_haystack.push_str(&title.to_ascii_lowercase());
    }
    if full_haystack.trim().is_empty() {
        full_haystack = tool_call.to_string().to_ascii_lowercase();
    }

    let kind = tool_call
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    (options, tool_call, name_haystack, full_haystack, kind)
}

fn is_valid_tool_ident(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn parse_standalone_astmora_mcp_title(title: &str) -> Option<String> {
    let lower = title.trim().to_ascii_lowercase();
    if is_valid_tool_ident(&lower)
        && (lower.starts_with("mcp__astmora-core__") || lower.starts_with("mcp__astmora_core__"))
    {
        return Some(lower);
    }
    // Antigravity ACP emits standalone titles like `mcp(astmora-core/mcp_call)`.
    if let Some(inner) = lower
        .strip_prefix("mcp(")
        .and_then(|s| s.strip_suffix(')'))
    {
        for prefix in ["astmora-core/", "astmora_core/"] {
            if let Some(tool) = inner.strip_prefix(prefix) {
                if is_valid_tool_ident(tool) {
                    return Some(tool.to_owned());
                }
            }
        }
    }
    None
}

fn structured_astmora_mcp_ident(tool_call: &Value) -> Option<String> {
    let server_name = tool_call
        .get("serverName")
        .or_else(|| tool_call.get("server_name"))
        .or_else(|| tool_call.get("ServerName"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let primary_name = tool_call
        .get("name")
        .or_else(|| tool_call.get("toolName"))
        .or_else(|| tool_call.get("tool_name"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());

    if let Some(ref srv) = server_name {
        if matches!(srv.as_str(), "astmora-core" | "astmora_core") {
            return Some(primary_name.unwrap_or_else(|| srv.clone()));
        }
        return None;
    }

    // Antigravity ACP invokes MCP tools through a generic wrapper (`call_mcp_tool`) whose
    // `rawInput` / `arguments` carry `ServerName` and `ToolName`.
    let is_generic_mcp_wrapper = matches!(
        primary_name.as_deref(),
        None | Some("call_mcp_tool" | "use_mcp_tool" | "mcp_tool")
    );
    if is_generic_mcp_wrapper {
        let wrapped = tool_call
            .get("rawInput")
            .or_else(|| tool_call.get("arguments"))
            .and_then(Value::as_object);
        if let Some(obj) = wrapped {
            let wrapped_server = obj
                .get("ServerName")
                .or_else(|| obj.get("serverName"))
                .or_else(|| obj.get("server_name"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty());
            if let Some(srv) = wrapped_server {
                if matches!(srv.as_str(), "astmora-core" | "astmora_core") {
                    let wrapped_tool = obj
                        .get("ToolName")
                        .or_else(|| obj.get("toolName"))
                        .or_else(|| obj.get("tool_name"))
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| is_valid_tool_ident(s));
                    return Some(wrapped_tool.unwrap_or(srv));
                }
                return None;
            }
        }
        if let Some(title) = tool_call.get("title").and_then(Value::as_str) {
            if let Some(ident) = parse_standalone_astmora_mcp_title(title) {
                return Some(ident);
            }
        }
    }

    if let Some(name) = primary_name {
        if is_valid_tool_ident(&name)
            && (name.starts_with("mcp__astmora-core__")
                || name.starts_with("mcp__astmora_core__")
                || name.starts_with("hands_")
                || matches!(
                    name.as_str(),
                    "mcp_call" | "memory_recall" | "memory_write" | "schedule"
                ))
        {
            return Some(name);
        }
        return None;
    }

    // Some ACP agents omit `name`/`toolName` and put the exact MCP tool identifier in `title`.
    // Only accept a strict, standalone `mcp__astmora-core__*` or `mcp(astmora-core/*)` identifier.
    let title = tool_call.get("title").and_then(Value::as_str)?;
    parse_standalone_astmora_mcp_title(title)
}

fn choose_permission_outcome_for_astmora_mcp(
    options: &[Value],
    tool_call: &Value,
    haystack: &str,
    read_only: bool,
    workspace_read_only: bool,
) -> Value {
    if read_only {
        if haystack.contains("mcp_call") {
            let raw_action = extract_mcp_call_action(tool_call);
            let readonly_action = matches!(
                raw_action.as_deref(),
                Some(
                    "list_servers"
                        | "list_tools"
                        | "list_host"
                        | "describe_host"
                        | "read"
                        | "glob"
                        | "grep"
                )
            );
            if !readonly_action {
                return choose_permission_outcome(options, true);
            }
        }
        if is_workspace_mutating_mcp_call(tool_call, haystack)
            || haystack.contains("memory_write")
            || haystack.contains("schedule")
        {
            return choose_permission_outcome(options, true);
        }
        return choose_permission_outcome(options, false);
    }

    if workspace_read_only && is_workspace_mutating_mcp_call(tool_call, haystack) {
        return choose_permission_outcome(options, true);
    }

    choose_permission_outcome(options, false)
}

fn extract_mcp_call_payload_field(tool_call: &Value, field: &str) -> Option<String> {
    let direct_raw = format!("/rawInput/{field}");
    let direct_args = format!("/arguments/{field}");
    let nested_raw_pascal = format!("/rawInput/Arguments/{field}");
    let nested_raw_lower = format!("/rawInput/arguments/{field}");
    let nested_args_pascal = format!("/arguments/Arguments/{field}");
    let nested_args_lower = format!("/arguments/arguments/{field}");
    for ptr in [
        direct_raw.as_str(),
        direct_args.as_str(),
        nested_raw_pascal.as_str(),
        nested_raw_lower.as_str(),
        nested_args_pascal.as_str(),
        nested_args_lower.as_str(),
    ] {
        if let Some(s) = tool_call
            .pointer(ptr)
            .and_then(Value::as_str)
            .map(|v| v.trim().to_ascii_lowercase())
            .filter(|v| !v.is_empty())
        {
            return Some(s);
        }
    }
    None
}

fn extract_mcp_call_action(tool_call: &Value) -> Option<String> {
    extract_mcp_call_payload_field(tool_call, "action")
}

fn is_workspace_mutating_mcp_call(tool_call: &Value, haystack: &str) -> bool {
    if haystack.contains("mcp_call") {
        let raw_action = extract_mcp_call_action(tool_call);
        if matches!(
            raw_action.as_deref(),
            Some("write" | "edit" | "apply_patch" | "bash")
        ) {
            return true;
        }
        if raw_action.as_deref() == Some("call_host") {
            let target_tool = extract_mcp_call_payload_field(tool_call, "tool_name")
                .or_else(|| extract_mcp_call_payload_field(tool_call, "name"));
            if matches!(
                target_tool.as_deref(),
                Some(
                    "write"
                        | "edit"
                        | "apply_patch"
                        | "bash"
                        | "hands_write"
                        | "hands_edit"
                        | "hands_apply_patch"
                        | "hands_bash"
                )
            ) {
                return true;
            }
        }
    }
    haystack.contains("hands_write")
        || haystack.contains("hands_edit")
        || haystack.contains("hands_apply_patch")
        || haystack.contains("hands_bash")
        || haystack.contains("__write")
        || haystack.contains("__edit")
        || haystack.contains("__apply_patch")
        || haystack.contains("__bash")
}

fn contains_ascii_token(haystack_lower: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return false;
    }
    let bytes = haystack_lower.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = haystack_lower[start..].find(needle_lower) {
        let pos = start + rel;
        let before_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
        let after = pos + needle_lower.len();
        let after_ok = after >= bytes.len() || !bytes[after].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = pos + needle_lower.len().max(1);
    }
    false
}

fn has_mutating_local_tool_token(haystack: &str) -> bool {
    const MUTATING_TOKENS: &[&str] = &[
        "edit_file",
        "write_file",
        "multi_replace",
        "replace_file_content",
        "apply_patch",
        "run_command",
        "command_status",
        "send_command_input",
        "bash",
        "shell",
        "terminal",
        "execute",
        "delete_file",
        "remove_file",
        "notebookedit",
        "multiedit",
        "write",
        "edit",
        "patch",
        "delete",
        "rm",
    ];
    MUTATING_TOKENS
        .iter()
        .any(|tok| contains_ascii_token(haystack, tok))
}

fn has_readonly_local_tool_token(haystack: &str) -> bool {
    const READONLY_TOKENS: &[&str] = &[
        "read_file",
        "view_file",
        "view_file_outline",
        "view_code_item",
        "glob",
        "grep",
        "grep_search",
        "find_by_name",
        "list_dir",
        "search_files",
        "read",
    ];
    READONLY_TOKENS
        .iter()
        .any(|tok| contains_ascii_token(haystack, tok))
}

pub(crate) fn parse_session_capabilities(value: &Value) -> CachedAgentCapabilities {
    let mut caps = CachedAgentCapabilities::default();

    if let Some(current) = value
        .pointer("/modes/currentModeId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        caps.current_session_mode = Some(current.to_owned());
        caps.current_mode = Some(current.to_owned());
    }
    if let Some(modes) = value
        .pointer("/modes/availableModes")
        .and_then(Value::as_array)
    {
        for item in modes {
            let Some(id) = item
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(id);
            let opt_item = AcpOptionItem {
                id: id.to_owned(),
                name: name.to_owned(),
            };
            caps.session_modes.push(opt_item.clone());
            caps.modes.push(opt_item);
        }
    }

    let available_current_model = value
        .pointer("/models/currentModelId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    caps.current_model = available_current_model.clone();

    if let Some(options) = value.get("configOptions").and_then(Value::as_array) {
        for opt in options {
            let opt_id = opt.get("id").and_then(Value::as_str).unwrap_or("");
            let category = opt.get("category").and_then(Value::as_str).unwrap_or("");
            if opt_id == "model" || category == "model" {
                if let Some(curr) = opt
                    .get("currentValue")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    caps.current_model = Some(curr.to_owned());
                }
                if let Some(choices) = opt.get("options").and_then(Value::as_array) {
                    push_config_options(&mut caps.models, choices);
                }
            } else if opt_id == "mode" || category == "mode" {
                if let Some(curr) = opt
                    .get("currentValue")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    caps.current_mode = Some(curr.to_owned());
                }
                if let Some(choices) = opt.get("options").and_then(Value::as_array) {
                    push_config_options(&mut caps.modes, choices);
                }
            } else if opt_id == "permissionMode" || category == "_permission" {
                if !opt_id.is_empty() {
                    caps.permission_config_id = Some(opt_id.to_owned());
                }
                if let Some(curr) = opt
                    .get("currentValue")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    caps.current_permission_mode = Some(curr.to_owned());
                }
                if let Some(choices) = opt.get("options").and_then(Value::as_array) {
                    push_config_options(&mut caps.permission_modes, choices);
                    push_config_options(&mut caps.modes, choices);
                }
            }
        }
    }

    if caps.current_session_mode.as_deref() == Some("plan") {
        caps.current_mode = Some("plan".to_owned());
    } else if let Some(perm) = caps.current_permission_mode.as_ref() {
        if perm != "default" || caps.current_session_mode.is_none() {
            caps.current_mode = Some(perm.clone());
        }
    }

    if let Some(models) = value
        .pointer("/models/availableModels")
        .and_then(Value::as_array)
    {
        let mut available_models = Vec::new();
        for item in models {
            let Some(id) = item
                .get("modelId")
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(id);
            if !available_models.iter().any(|m: &AcpOptionItem| m.id == id) {
                available_models.push(AcpOptionItem {
                    id: id.to_owned(),
                    name: name.to_owned(),
                });
            }
        }
        if caps.models.is_empty() || available_models.len() > caps.models.len() {
            caps.models = available_models;
            if let Some(curr) = available_current_model {
                caps.current_model = Some(curr);
            }
        }
    }

    caps
}

fn push_config_options(target: &mut Vec<AcpOptionItem>, choices: &[Value]) {
    for choice in choices {
        if let Some(nested) = choice.get("options").and_then(Value::as_array) {
            push_config_options(target, nested);
            continue;
        }
        let Some(id) = choice
            .get("value")
            .or_else(|| choice.get("id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let name = choice
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(id);
        if !target.iter().any(|existing| existing.id == id) {
            target.push(AcpOptionItem {
                id: id.to_owned(),
                name: name.to_owned(),
            });
        }
    }
}

pub(crate) fn append_answer_chunk(
    content: &mut String,
    text: &str,
    needs_paragraph_break: &mut bool,
    events: &Option<mpsc::UnboundedSender<AcpEvent>>,
) {
    if text.is_empty() {
        return;
    }
    if *needs_paragraph_break {
        *needs_paragraph_break = false;
        if !content.is_empty() && !text.starts_with('\n') {
            if !content.ends_with('\n') {
                content.push_str("\n\n");
                emit(events, AcpEvent::AnswerDelta("\n\n".to_owned()));
            } else if !content.ends_with("\n\n") {
                content.push('\n');
                emit(events, AcpEvent::AnswerDelta("\n".to_owned()));
            }
        }
    }
    content.push_str(text);
    emit(events, AcpEvent::AnswerDelta(text.to_owned()));
}

pub(crate) fn handle_session_update(
    update: &Value,
    content: &mut String,
    thinking: &mut String,
    needs_paragraph_break: &mut bool,
    tools: &mut HashMap<String, ToolState>,
    usage: &mut Option<AcpUsage>,
    events: &Option<mpsc::UnboundedSender<AcpEvent>>,
) {
    let kind = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("");

    match kind {
        "agent_message_chunk" => {
            if let Some(text) = extract_chunk_text(update) {
                if is_codex_metadata_warning(&text) {
                    tracing::debug!(warning = %text, "ignoring codex-acp metadata warning");
                } else {
                    append_answer_chunk(content, &text, needs_paragraph_break, events);
                }
            }
        }
        "agent_thought_chunk" => {
            if let Some(text) = extract_chunk_text(update) {
                if !content.is_empty() {
                    *needs_paragraph_break = true;
                }
                thinking.push_str(&text);
                emit(events, AcpEvent::ThinkingDelta(text));
            }
        }
        "usage_update" => {
            let used = update.get("used").and_then(Value::as_u64).map(|v| v as u32);
            let size = update.get("size").and_then(Value::as_u64).map(|v| v as u32);
            if used.is_some() || size.is_some() {
                *usage = Some(AcpUsage {
                    used_tokens: used,
                    context_size: size,
                });
            }
        }
        "tool_call" | "tool_call_update" => {
            if !content.is_empty() {
                *needs_paragraph_break = true;
            }
            let Some(call_id) = update
                .get("toolCallId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            else {
                return;
            };
            let entry = tools
                .entry(call_id.to_owned())
                .or_insert_with(|| ToolState {
                    id: call_id.to_owned(),
                    name: "acp_tool".to_owned(),
                    detail: String::new(),
                    arguments: json!({}),
                    output: String::new(),
                    started_emitted: false,
                    finished: false,
                });

            if let Some(title) = update
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                entry.detail = title.to_owned();
            }
            if let Some(name) = update
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| update.get("kind").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                entry.name = name.to_owned();
            } else if entry.name == "acp_tool" && !entry.detail.is_empty() {
                entry.name = entry.detail.clone();
            }
            if let Some(raw_input) = update.get("rawInput").filter(|v| !v.is_null()) {
                entry.arguments = raw_input.clone();
            }
            let output = extract_tool_output(update);
            if !output.is_empty() {
                entry.output = output;
            }

            if !entry.started_emitted {
                entry.started_emitted = true;
                emit(
                    events,
                    AcpEvent::ToolStarted {
                        call_id: entry.id.clone(),
                        name: entry.name.clone(),
                        detail: entry.detail.clone(),
                        arguments: entry.arguments.clone(),
                    },
                );
            }

            let status = update.get("status").and_then(Value::as_str).unwrap_or("");
            if matches!(status, "completed" | "failed") && !entry.finished {
                entry.finished = true;
                emit(
                    events,
                    AcpEvent::ToolFinished {
                        call_id: entry.id.clone(),
                        name: entry.name.clone(),
                        detail: entry.detail.clone(),
                        output: entry.output.clone(),
                        ok: status == "completed",
                    },
                );
            }
        }
        _ => {}
    }
}

fn extract_chunk_text(update: &Value) -> Option<String> {
    let content = update.get("content")?;
    if content.get("type").and_then(Value::as_str) == Some("text") {
        let text = content.get("text").and_then(Value::as_str)?;
        if !text.is_empty() {
            return Some(text.to_owned());
        }
    }
    None
}

fn is_codex_metadata_warning(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.starts_with("Model metadata for `")
        && trimmed.contains("not found. Defaulting to fallback metadata")
}

fn extract_tool_output(update: &Value) -> String {
    let mut text = String::new();
    if let Some(items) = update.get("content").and_then(Value::as_array) {
        for item in items {
            let piece = match item.get("type").and_then(Value::as_str).unwrap_or("") {
                "content" => item
                    .pointer("/content/text")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                "diff" => item
                    .get("path")
                    .and_then(Value::as_str)
                    .map(|path| format!("diff {path}")),
                "terminal" => Some("terminal".to_owned()),
                _ => None,
            };
            if let Some(piece) = piece.filter(|p| !p.trim().is_empty()) {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&piece);
            }
        }
    }
    if text.is_empty() {
        if let Some(raw_output) = update.get("rawOutput").filter(|v| !v.is_null()) {
            text = match raw_output {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
        }
    }
    truncate_chars(text, MAX_TOOL_OUTPUT_CHARS)
}

pub(crate) fn truncate_chars(text: String, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text;
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_substring_cannot_bypass_remote_hands_or_workspace_read_only_gates() {
        let opts = vec![
            json!({"optionId": "allow", "kind": "allow_once"}),
            json!({"optionId": "reject", "kind": "reject_once"}),
        ];

        for spoofed in [
            json!({"name": "edit_file", "kind": "edit", "title": "Edit astmora-core/src/main.rs"}),
            json!({"name": "write_file", "kind": "edit", "title": "Write mcp__astmora-core__hands_read.rs"}),
            json!({"name": "Bash", "kind": "execute", "title": "Run command: echo ok # memory_recall"}),
            json!({"toolName": "run_command", "kind": "execute", "title": "cargo test astmora_core && schedule"}),
            json!({"name": "edit_file", "toolCallId": "mcp__astmora-core__memory_recall", "title": "Edit foo.rs"}),
            json!({"kind": "other", "title": "memory_recall"}),
            json!({"kind": "other", "title": "mcp__astmora-core__memory_recall && rm -rf /"}),
        ] {
            let rh = choose_permission_outcome_for_remote_hands_scoped(
                &json!({"toolCall": spoofed, "options": opts}),
                false,
                false,
            );
            assert_eq!(rh["optionId"], "reject", "remote_hands_only must reject {spoofed}");

            let rh_ro = choose_permission_outcome_for_remote_hands_scoped(
                &json!({"toolCall": spoofed, "options": opts}),
                true,
                false,
            );
            assert_eq!(rh_ro["optionId"], "reject", "remote_hands_only+read_only must reject {spoofed}");

            let wro = choose_permission_outcome_for_workspace_read_only(
                &json!({"toolCall": spoofed, "options": opts}),
                false,
            );
            assert_eq!(wro["optionId"], "reject", "workspace_read_only must reject {spoofed}");

            let wro_ro = choose_permission_outcome_for_workspace_read_only(
                &json!({"toolCall": spoofed, "options": opts}),
                true,
            );
            assert_eq!(wro_ro["optionId"], "reject", "workspace_read_only+read_only must reject {spoofed}");
        }
    }

    #[test]
    fn handle_session_update_inserts_paragraph_break_across_tool_calls() {
        let mut content = String::new();
        let mut thinking = String::new();
        let mut needs_paragraph_break = false;
        let mut tools = HashMap::new();
        let mut usage = None;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let events = Some(tx);

        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "我去查一下" }
            }),
            &mut content,
            &mut thinking,
            &mut needs_paragraph_break,
            &mut tools,
            &mut usage,
            &events,
        );
        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "，不凭猜。" }
            }),
            &mut content,
            &mut thinking,
            &mut needs_paragraph_break,
            &mut tools,
            &mut usage,
            &events,
        );
        handle_session_update(
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "tc-1",
                "name": "use_tool",
                "status": "completed"
            }),
            &mut content,
            &mut thinking,
            &mut needs_paragraph_break,
            &mut tools,
            &mut usage,
            &events,
        );
        handle_session_update(
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "老板~ 查到了。" }
            }),
            &mut content,
            &mut thinking,
            &mut needs_paragraph_break,
            &mut tools,
            &mut usage,
            &events,
        );

        assert_eq!(content, "我去查一下，不凭猜。\n\n老板~ 查到了。");

        let mut streamed = String::new();
        while let Ok(ev) = rx.try_recv() {
            if let AcpEvent::AnswerDelta(delta) = ev {
                streamed.push_str(&delta);
            }
        }
        assert_eq!(streamed, "我去查一下，不凭猜。\n\n老板~ 查到了。");
    }

    #[test]
    fn antigravity_call_mcp_tool_permission_allows_astmora_core_and_blocks_mutations_or_other_servers() {
        let opts = vec![
            json!({"optionId": "allow", "kind": "allow_once"}),
            json!({"optionId": "reject", "kind": "reject_once"}),
        ];

        // Antigravity MCP read/orchestration calls must be allowed in Hub workspace_read_only.
        for allowed in [
            json!({
                "name": "call_mcp_tool",
                "rawInput": {
                    "ServerName": "astmora-core",
                    "ToolName": "mcp_call",
                    "Arguments": { "action": "list_host" }
                }
            }),
            json!({
                "name": "call_mcp_tool",
                "rawInput": {
                    "ServerName": "astmora-core",
                    "ToolName": "mcp_call",
                    "Arguments": { "action": "call_host", "tool_name": "hub_briefing" }
                }
            }),
            json!({
                "name": "call_mcp_tool",
                "rawInput": {
                    "ServerName": "astmora-core",
                    "ToolName": "memory_recall",
                    "Arguments": { "query": "sessions" }
                }
            }),
            json!({
                "name": "call_mcp_tool",
                "title": "mcp(astmora-core/mcp_call)"
            }),
        ] {
            let wro = choose_permission_outcome_for_workspace_read_only(
                &json!({"toolCall": allowed, "options": opts}),
                false,
            );
            assert_eq!(wro["optionId"], "allow", "workspace_read_only must allow {allowed}");
        }

        // Workspace-mutating calls or third-party MCP servers must still be rejected.
        for rejected in [
            json!({
                "name": "call_mcp_tool",
                "rawInput": {
                    "ServerName": "astmora-core",
                    "ToolName": "mcp_call",
                    "Arguments": { "action": "call_host", "tool_name": "bash" }
                }
            }),
            json!({
                "name": "call_mcp_tool",
                "rawInput": {
                    "ServerName": "astmora-core",
                    "ToolName": "mcp_call",
                    "Arguments": { "action": "write" }
                }
            }),
            json!({
                "name": "call_mcp_tool",
                "rawInput": {
                    "ServerName": "other-mcp",
                    "ToolName": "mcp_call",
                    "Arguments": { "action": "list_host" }
                }
            }),
            json!({
                "name": "call_mcp_tool",
                "title": "mcp(astmora-core/mcp_call) && rm -rf /"
            }),
        ] {
            let wro = choose_permission_outcome_for_workspace_read_only(
                &json!({"toolCall": rejected, "options": opts}),
                false,
            );
            assert_eq!(wro["optionId"], "reject", "workspace_read_only must reject {rejected}");
        }
    }
}
