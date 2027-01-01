use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::domain::{TraceSpanKind, TraceSpanStatus};

use super::{
    tools::{externalize_large_tool_output, ToolExecutionOutput},
    trace::{summarize_tool_args_json, summarize_tool_output_json, EventSink, TraceCollector},
};

/// Canonical machine-readable error codes emitted by the unified tool execution pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolErrorCode {
    EditNotFound,
    EditAmbiguous,
    PatchParseError,
    SandboxDenied,
    ApprovalDenied,
    ApprovalTimeout,
    CmdTimeout,
    PathOutsideWorkspace,
    SchemaInvalid,
    FileNotFound,
    ExecNonzero,
    ToolError,
    UnknownTool,
    RemoteTransportError,
}

impl ToolErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EditNotFound => "edit_not_found",
            Self::EditAmbiguous => "edit_ambiguous",
            Self::PatchParseError => "patch_parse_error",
            Self::SandboxDenied => "sandbox_denied",
            Self::ApprovalDenied => "approval_denied",
            Self::ApprovalTimeout => "approval_timeout",
            Self::CmdTimeout => "cmd_timeout",
            Self::PathOutsideWorkspace => "path_outside_workspace",
            Self::SchemaInvalid => "schema_invalid",
            Self::FileNotFound => "file_not_found",
            Self::ExecNonzero => "exec_nonzero",
            Self::ToolError => "tool_error",
            Self::UnknownTool => "unknown_tool",
            Self::RemoteTransportError => "remote_transport_error",
        }
    }
}

/// Map hallucinated tool aliases (commonly emitted by models trained on other harnesses)
/// to the canonical tool name registered in the active schema.
fn suggest_canonical_tool(tool_name: &str) -> Option<&'static str> {
    match tool_name {
        "run_command" | "bash_command" | "shell" | "execute_command" | "exec" | "terminal" => {
            Some("bash")
        }
        "read_file" | "view_file" | "open_file" | "cat" => Some("read"),
        "write_file" | "create_file" | "save_file" => Some("write"),
        "edit_file" | "replace_in_file" | "str_replace" | "patch_file" | "apply_patch" => {
            Some("edit")
        }
        "search_files" | "grep_search" | "search_code" | "ripgrep" => Some("grep"),
        "find_files" | "list_files" | "glob_files" => Some("glob"),
        _ => None,
    }
}

/// Runtime-injected advisory XML blocks that may be appended to tool output AFTER the tool ran
/// (e.g. `experiences.rs` appends `<experience-hints trigger="tool-error">` to `out.content`
/// before finalization). They must never take part in error classification or JSON enrichment.
const INJECTED_HINT_TAGS: [&str; 3] = ["experience-hints", "kb-hints", "memory-recall"];

/// Max bytes of stdout/stderr tail embedded into the `exec_nonzero` recovery hint.
/// Bounded hard so the hint never explodes context (existing tests cap all hints at 240 chars;
/// 512 bytes is a deliberate tight budget that still holds a real error line, and it can be
/// widened via `ASTMORA_EXEC_HINT_TAIL_BYTES` when richer envelopes are acceptable).
const EXEC_HINT_TAIL_BYTES: usize = 512;

fn exec_hint_tail_budget() -> usize {
    std::env::var("ASTMORA_EXEC_HINT_TAIL_BYTES")
        .ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .unwrap_or(EXEC_HINT_TAIL_BYTES)
        .clamp(64, 4096)
}

/// Keep the last `budget` bytes of `text`, snapping to a UTF-8 char boundary and (when
/// truncation happened) to a leading line boundary so the excerpt starts at a clean line.
fn tail_utf8(text: &str, budget: usize) -> &str {
    if budget == 0 {
        return "";
    }
    if text.len() <= budget {
        return text;
    }
    let mut start = text.len() - budget;
    while start > 0 && !text.is_char_boundary(start) {
        start += 1;
    }
    if start > 0 {
        if let Some(nl) = text[..start].rfind('\n') {
            if start - nl <= 128 {
                start = nl + 1;
            }
        } else if start > 16 {
            start -= 16;
            while start > 0 && !text.is_char_boundary(start) {
                start -= 1;
            }
        }
    }
    text[start..].trim()
}

/// Compress whitespace runs to single spaces and clamp to `max_len` with a `…` marker.
fn oneline_compact(text: &str, max_len: usize) -> String {
    let mut compact: String = String::with_capacity(text.len().min(max_len.saturating_add(3)));
    let mut in_ws = false;
    for ch in text.trim().chars() {
        if ch.is_whitespace() {
            if !in_ws {
                compact.push(' ');
                in_ws = true;
            }
        } else {
            compact.push(ch);
            in_ws = false;
        }
    }
    if compact.chars().count() > max_len {
        let cut: String = compact.chars().take(max_len).collect();
        return format!("{cut}…");
    }
    compact
}

/// Extract the actual stderr (preferred) or stdout tail from a failed `bash`/`pty` output
/// envelope, plus its exit code, so the `exec_nonzero` recovery hint can carry the real root
/// cause instead of a generic "inspect stderr" nudge. Works on both the production JSON
/// envelope (`{"ok":false,"exit_code":..,"stdout":..,"stderr":..}`) and plain-text failures
/// (`cmd failed\n[exit_code=1]`).
fn extract_exec_failure_context(
    tool_name: &str,
    raw_body: &str,
) -> Option<(Option<i64>, Option<String>, Option<String>)> {
    if !matches!(tool_name, "bash" | "pty") {
        return None;
    }
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw_body) {
        // A bare `{"ok":false,"exit_code":101}` envelope (no captured streams at all) still
        // carries the exit-code fact, so `exit_code` alone qualifies as structured context.
        if !map.contains_key("stdout")
            && !map.contains_key("stderr")
            && !map.contains_key("error")
            && !map.contains_key("exit_code")
        {
            return None;
        }
        let exit_code = map
            .get("exit_code")
            .and_then(Value::as_i64)
            .or_else(|| map.get("error").and_then(Value::as_str)
                .and_then(|e| e.rsplit("[exit_code=").next()
                    .and_then(|tail| tail.split(']').next())
                    .and_then(|digits| digits.trim().parse::<i64>().ok())));
        let stderr = map.get("stderr").and_then(Value::as_str).map(str::to_owned);
        let stdout = map.get("stdout").and_then(Value::as_str).map(str::to_owned);
        let has_payload = stderr.as_deref().is_some_and(|s| !s.trim().is_empty())
            || stdout.as_deref().is_some_and(|s| !s.trim().is_empty());
        return if exit_code.is_some() || has_payload {
            Some((exit_code, stderr, stdout))
        } else {
            None
        };
    }
    // Plain-text failure: recover `[exit_code=N]` marker if present.
    raw_body
        .rsplit("[exit_code=")
        .next()
        .and_then(|tail| tail.split(']').next())
        .and_then(|digits| digits.trim().parse::<i64>().ok())
        .map(|code| (Some(code), None, None))
}

/// Split `content` into `(raw_body, trailing_suffix)`. `raw_body` is the body with every
/// trailing injected hint block removed and right-trimmed; `trailing_suffix` keeps the original
/// leading newlines plus ALL consecutive hint blocks verbatim (so callers can re-append them
/// without touching them). Returns `(content, "")` when no trailing hint block exists.
pub(crate) fn split_trailing_hint_blocks(content: &str) -> (&str, &str) {
    let mut cut = content.len();
    loop {
        let head = content[..cut].trim_end();
        let mut found = false;
        for tag in INJECTED_HINT_TAGS {
            let close = format!("</{tag}>");
            // Only a closing tag at the very END of the body is a trailing hint block; a block
            // quoted mid-body (e.g. an error that mentions `<experience-hints>`) must not split.
            if head.ends_with(close.as_str()) {
                let idx = head.len() - close.len();
                let open = format!("<{tag}");
                if let Some(start_idx) = head[..idx].rfind(open.as_str()) {
                    cut = start_idx;
                    found = true;
                    break;
                }
            }
            // Truncated / unclosed block at the very end: cut at its opening tag.
            let open = format!("<{tag}");
            if let Some(start_idx) = head.rfind(open.as_str()) {
                if !head[start_idx..].contains(close.as_str()) {
                    cut = start_idx;
                    found = true;
                    break;
                }
            }
        }
        if !found {
            break;
        }
    }
    if cut == content.len() {
        return (content, "");
    }
    let body = content[..cut].trim_end();
    let suffix = &content[body.len()..];
    (body, suffix)
}

/// Remove every injected hint block (closed or truncated) anywhere in `content`.
/// Returns the borrowed slice when nothing is stripped.
pub(crate) fn strip_injected_hint_blocks(content: &str) -> std::borrow::Cow<'_, str> {
    if !INJECTED_HINT_TAGS
        .iter()
        .any(|t| content.contains(&format!("<{t}")))
    {
        return std::borrow::Cow::Borrowed(content);
    }
    let mut out = String::with_capacity(content.len());
    let mut rest = content;
    'outer: loop {
        let mut next: Option<(usize, usize)> = None; // (start, end_exclusive)
        for tag in INJECTED_HINT_TAGS {
            let open = format!("<{tag}");
            let close = format!("</{tag}>");
            if let Some(s) = rest.find(open.as_str()) {
                let e = match rest[s..].find(close.as_str()) {
                    Some(c) => s + c + close.len(),
                    // Unclosed block: strip through end of input.
                    None => rest.len(),
                };
                if next.map_or(true, |(ns, _)| s < ns) {
                    next = Some((s, e));
                }
            }
        }
        match next {
            Some((s, e)) => {
                out.push_str(&rest[..s]);
                rest = &rest[e..];
            }
            None => {
                out.push_str(rest);
                break 'outer;
            }
        }
    }
    std::borrow::Cow::Owned(out)
}

/// Deterministic classifier mapping failed tool outputs to canonical harness error codes.
pub fn classify_tool_error_code(tool_name: &str, ok: bool, content: &str) -> Option<ToolErrorCode> {
    if ok {
        return None;
    }
    // Classify on the raw body only: injected `<experience-hints>`/`<kb-hints>` tails often
    // quote unrelated symptoms ("60s 超时", "sandbox denied") that would misclassify the error.
    let cleaned = strip_injected_hint_blocks(content);
    let lower = cleaned.to_ascii_lowercase();
    if lower.contains("审批超时")
        || (lower.contains("approval")
            && (lower.contains("timed out") || lower.contains("timeout") || lower.contains("超时")))
    {
        return Some(ToolErrorCode::ApprovalTimeout);
    }
    if lower.contains("approval") || lower.contains("denied by operator") {
        return Some(ToolErrorCode::ApprovalDenied);
    }
    if lower.contains("outside workspace")
        || lower.contains("escapes workspace")
        || lower.contains("escapes allowed")
        || lower.contains("path escape")
        || lower.contains("outside allowed")
    {
        return Some(ToolErrorCode::PathOutsideWorkspace);
    }
    if lower.contains("sandbox")
        || lower.contains("protected")
        || lower.contains("permission denied")
    {
        return Some(ToolErrorCode::SandboxDenied);
    }
    if lower.contains("timed out") || lower.contains("timeout after") || lower.contains("超时") {
        return Some(ToolErrorCode::CmdTimeout);
    }
    if lower.contains("error sending request for url")
        || ((lower.contains("mesh") || lower.contains("节点") || lower.contains("peer"))
            && (lower.contains("http request error")
                || lower.contains("connection refused")
                || lower.contains("connection reset")))
    {
        return Some(ToolErrorCode::RemoteTransportError);
    }
    if matches!(tool_name, "edit" | "apply_patch") {
        if lower.contains("multiple")
            || lower.contains("ambiguous")
            || lower.contains("matched ")
            || lower.contains("occurrences")
        {
            return Some(ToolErrorCode::EditAmbiguous);
        }
        if lower.contains("parse") || lower.contains("malformed") || lower.contains("invalid hunk")
        {
            return Some(ToolErrorCode::PatchParseError);
        }
        if lower.contains("not found")
            || lower.contains("mismatch")
            || lower.contains("failed to locate")
            || lower.contains("no match")
        {
            return Some(ToolErrorCode::EditNotFound);
        }
    }
    // Structured execution envelopes (bash/pty) carry machine facts (`exit_code`, `stdout`,
    // `stderr`): text heuristics must not steal their classification — a shell's
    // `bash: nosuchcmd: command not found` is an exec failure, NOT a harness `file_not_found`.
    if matches!(tool_name, "bash" | "pty") {
        let cleaned_json_candidate = cleaned.trim_start();
        if cleaned_json_candidate.starts_with('{') {
            if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(cleaned_json_candidate) {
                if map.contains_key("exit_code")
                    || map.contains_key("stdout")
                    || map.contains_key("stderr")
                {
                    return Some(ToolErrorCode::ExecNonzero);
                }
            }
        }
    }
    if lower.contains("missing required")
        || lower.contains("invalid parameter")
        || lower.contains("unknown parameter")
        || lower.contains("cannot be empty")
    {
        return Some(ToolErrorCode::SchemaInvalid);
    }
    if lower.contains("unknown or unauthorized tool")
        || lower.contains("unknown tool")
        || lower.contains("unsupported remote workspace tool")
        || lower.contains("tool not found")
    {
        return Some(ToolErrorCode::UnknownTool);
    }
    if lower.contains("no such file")
        || lower.contains("not found")
        || lower.contains("does not exist")
    {
        return Some(ToolErrorCode::FileNotFound);
    }
    if tool_name == "bash" || tool_name == "pty" {
        return Some(ToolErrorCode::ExecNonzero);
    }
    Some(ToolErrorCode::ToolError)
}

pub fn recovery_hint_for_error(
    code: ToolErrorCode,
    tool_name: &str,
    _args: &Value,
    workspace_root: Option<&Path>,
) -> String {
    recovery_hint_for_error_with_body(code, tool_name, _args, workspace_root, "")
}

/// Classification of an `app_call` failure so the recovery hint distinguishes an **upstream
/// business-app error** (e.g. HTTP 400 `Unknown column 'x'`) from a **local RPC contract
/// violation** (missing/unknown params, wrong types, malformed JSON-RPC). Upstream 4xx/5xx
/// responses are not platform/kernel defects and must not be reported as such.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppCallFailureKind {
    UpstreamBusiness { status: Option<u16>, message: String },
    Contract { message: String },
}

fn is_app_call_tool(tool_name: &str) -> bool {
    tool_name == "app_call" || tool_name.starts_with("app_")
}

/// Pull the upstream error text out of an `app_call` failure body (raw text like
/// `Unknown column 'x' (HTTP 400)` or a JSON envelope `{"ok":false,"error":"..."}`).
fn app_call_error_text(raw_body: &str) -> String {
    let trimmed = raw_body.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        for ptr in [
            "/error/message",
            "/error",
            "/result/error/message",
            "/result/error",
            "/message",
        ] {
            if let Some(s) = v.pointer(ptr).and_then(Value::as_str) {
                let s = s.trim();
                if !s.is_empty() {
                    return s.to_owned();
                }
            }
        }
    }
    trimmed.to_owned()
}

/// Extract an HTTP 4xx/5xx status code mentioned in an upstream error body (`(HTTP 400)`,
/// `HTTP 502`, `status 400`, ...).
fn extract_upstream_http_status(text: &str) -> Option<u16> {
    let lower = text.to_ascii_lowercase();
    let mut cursor = 0usize;
    while let Some(pos) = lower[cursor..].find("http") {
        let after = cursor + pos + 4;
        if after >= lower.len() {
            break;
        }
        let rest = lower[after..].trim_start_matches([' ', '/', ':', '=']);
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).take(3).collect();
        if digits.len() == 3 {
            if let Ok(code) = digits.parse::<u16>() {
                if (400..600).contains(&code) {
                    return Some(code);
                }
            }
        }
        cursor = after;
    }
    None
}

/// Recognize `app_call` failures: upstream business/data errors (HTTP 4xx/5xx returned by the
/// workbench app itself) vs local invocation-contract errors.
pub fn classify_app_call_failure(tool_name: &str, raw_body: &str) -> Option<AppCallFailureKind> {
    if !is_app_call_tool(tool_name) {
        return None;
    }
    let text = app_call_error_text(raw_body);
    let lower = text.to_ascii_lowercase();
    // Strong local-invocation contract signals (generated by `exec_app_call` arg validation or
    // JSON-RPC framing errors) win over status parsing.
    const STRONG_CONTRACT: &[&str] = &[
        "缺少必填参数",
        "必须是 json 对象",
        "无效的 app_call action",
        "missing required",
        "missing field",
        "invalid type",
        "unknown argument",
        "json-rpc",
        "malformed json",
    ];
    if STRONG_CONTRACT.iter().any(|s| lower.contains(s)) {
        return Some(AppCallFailureKind::Contract { message: text });
    }
    if let Some(status) = extract_upstream_http_status(&text)
        .or_else(|| extract_upstream_http_status(raw_body))
    {
        return Some(AppCallFailureKind::UpstreamBusiness {
            status: Some(status),
            message: text,
        });
    }
    const WEAK_CONTRACT: &[&str] = &[
        "invalid parameter",
        "invalid params",
        "unknown parameter",
        "unexpected parameter",
        "does not accept",
        "schema",
        "bad request",
        "expected ",
    ];
    if WEAK_CONTRACT.iter().any(|s| lower.contains(s)) {
        return Some(AppCallFailureKind::Contract { message: text });
    }
    // A bare `app_call` invocation failure that names local call args (app_id/method/action)
    // is a contract problem too; transport errors fall through to the generic hint.
    const LOCAL_CALL_SIGNALS: &[&str] = &[
        "app_id",
        "method",
        "action",
        "参数",
        "unknown app",
        "app 不存在",
        "未找到",
    ];
    if tool_name == "app_call" && LOCAL_CALL_SIGNALS.iter().any(|s| lower.contains(s)) {
        return Some(AppCallFailureKind::Contract { message: text });
    }
    None
}

/// Build a hint for an `app_call` failure, distinguishing upstream business responses from
/// local RPC contract mistakes. Returns `None` for unrelated tools/bodies.
fn app_call_recovery_hint(tool_name: &str, raw_body: &str, args: &Value) -> Option<String> {
    let kind = classify_app_call_failure(tool_name, raw_body)?;
    let app_id = args
        .get("app_id")
        .or_else(|| args.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let method = args
        .get("method")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let target = match (app_id.is_empty(), method.is_empty()) {
        (false, false) => format!(" {app_id}/{method}"),
        (false, true) => format!(" {app_id}"),
        _ => String::new(),
    };
    let hint = match kind {
        AppCallFailureKind::UpstreamBusiness { status, .. } => {
            let status_txt = status.map(|s| format!(" HTTP {s}")).unwrap_or_default();
            format!(
                "上游应用{target} 返回{status_txt}：属上游业务/数据报错（非本机平台缺陷），请修正查询参数或数据后重试，勿按平台故障提交缺陷。"
            )
        }
        AppCallFailureKind::Contract { .. } => {
            format!(
                "app_call 入参不符合 RPC 契约{target}（缺字段/类型错/未知参数），非平台缺陷；先 app_call(action='methods') 对照参数后修正重试。"
            )
        }
    };
    Some(clamp_chars(&hint, EXEC_HINT_MAX_CHARS))
}

/// Same as [`recovery_hint_for_error`] but with access to the failed output's raw body, so
/// `exec_nonzero` hints can inline the real command, exit code, and stderr/stdout tail.
pub fn recovery_hint_for_error_with_body(
    code: ToolErrorCode,
    tool_name: &str,
    _args: &Value,
    workspace_root: Option<&Path>,
    raw_body: &str,
) -> String {
    if matches!(
        code,
        ToolErrorCode::ExecNonzero | ToolErrorCode::ToolError | ToolErrorCode::SchemaInvalid
    ) {
        if let Some(hint) = app_call_recovery_hint(tool_name, raw_body, _args) {
            return hint;
        }
    }
    match code {
        ToolErrorCode::EditNotFound => {
            "Read the target line window with `read(offset, limit)` and copy exact surrounding lines before retrying `edit`/`apply_patch`."
                .to_owned()
        }
        ToolErrorCode::EditAmbiguous => {
            "Include 2-4 extra surrounding lines in `old_text` or hunk context to uniquely match one location, or pass `replace_all=true` if intentional."
                .to_owned()
        }
        ToolErrorCode::PatchParseError => {
            "Verify `*** Begin Patch` / `*** Update File: <path>` / `@@` hunk headers and leading `+`/`-`/` ` prefixes."
                .to_owned()
        }
        ToolErrorCode::SandboxDenied => {
            if let Some(ws) = workspace_root {
                format!(
                    "Write/mutation was blocked outside allowed sandbox roots (workspace: `{}`). Keep writes inside workspace or ask for elevation.",
                    ws.display()
                )
            } else {
                "Action blocked by sandbox or protected policy rules; restrict changes to allowed workspace paths."
                    .to_owned()
            }
        }
        ToolErrorCode::ApprovalDenied => {
            "Operator denied approval; revise approach using read-only/safe alternatives or explain the requirement."
                .to_owned()
        }
        ToolErrorCode::ApprovalTimeout => {
            "Approval request timed out; inspect workspace state before retrying or proceed with safe read-only checks."
                .to_owned()
        }
        ToolErrorCode::CmdTimeout => {
            "Command timed out; inspect partial output tail, split long builds/tests, or detach long remote jobs with `nohup ... > /tmp/job.log 2>&1 &` and poll."
                .to_owned()
        }
        ToolErrorCode::PathOutsideWorkspace => {
            if let Some(ws) = workspace_root {
                format!(
                    "Use relative paths inside workspace `{}` or request explicit writable directory access.",
                    ws.display()
                )
            } else {
                "Path falls outside workspace boundaries; target files inside the workspace root."
                    .to_owned()
            }
        }
        ToolErrorCode::SchemaInvalid => {
            format!("Check `{tool_name}` required parameters and types in the tool schema before retrying.")
        }
        ToolErrorCode::FileNotFound => {
            "Use `glob` or `grep` to confirm the exact file path before reading or editing."
                .to_owned()
        }
        ToolErrorCode::ExecNonzero => exec_nonzero_recovery_hint(tool_name, raw_body, _args),
        ToolErrorCode::ToolError => {
            if tool_name == "codemode" {
                "codemode `code` must be raw JavaScript source, not a JSON object or a markdown code fence. The error's first line is `<Name>: <message>`; locate your script via the `eval_script:<line>:<col>` frame. Null-check `tools.*` return values before calling string methods on them.".to_owned()
            } else {
                format!("Inspect `{tool_name}` error message and verify inputs before retrying.")
            }
        }
        ToolErrorCode::UnknownTool => {
            if tool_name == "apply_patch" {
                "Tool `apply_patch` is unavailable in this environment; use `edit` or `write` instead."
                    .to_owned()
            } else if let Some(canonical) = suggest_canonical_tool(tool_name) {
                format!("Tool `{tool_name}` is unavailable; use canonical tool `{canonical}` instead (or call `activate_tools`).")
            } else {
                format!("Tool `{tool_name}` is not registered or authorized; pick an exact tool from your active schema (bash/read/edit/write/grep/glob) or call `activate_tools`.")
            }
        }
        ToolErrorCode::RemoteTransportError => {
            "Remote node/network transport failed (not a command exit error). Retry with a short read-only probe first; detach long jobs with `nohup`."
                .to_owned()
        }
    }
}

/// Pull the failed command summary for the `exec_nonzero` hint: prefer the harness tool-call
/// args (`command`/`cmd`), falling back to a `command` field embedded in the output envelope.
fn exec_hint_command_summary(args: &Value, raw_body: &str) -> Option<String> {
    let from_args = args
        .get("command")
        .or_else(|| args.get("cmd"))
        .and_then(Value::as_str);
    let from_body = serde_json::from_str::<Value>(raw_body).ok().and_then(|v| {
        v.get("command")
            .or_else(|| v.get("cmd"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    });
    let compact = oneline_compact(from_args.or(from_body.as_deref())?, 60);
    if compact.is_empty() {
        None
    } else {
        Some(format!("cmd={compact}"))
    }
}

/// Hard ceiling for any recovery hint: the harness contract (see
/// `enriches_all_major_error_codes_with_concise_actionable_hints`) requires every hint to stay
/// within 240 chars so envelopes never bloat model context.
const EXEC_HINT_MAX_CHARS: usize = 240;

/// Clamp `s` to at most `max` BYTES, marking truncation with a trailing `…`.
/// The real envelope contract is byte-based (tests assert `hint.len() <= 240` and
/// `String::len()` counts bytes), so a char-counted budget could still yield 241+ bytes
/// once multi-byte UTF-8 sneaks in (e.g. `…` = U+2026 = 3 bytes). Budget `max` as bytes,
/// cut only at char boundaries, and always reserve the marker's own 3 bytes.
fn clamp_chars(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    // Reserve 3 bytes for the trailing `…` so the final string respects `max` bytes.
    let budget = max.saturating_sub(3);
    let mut end = budget.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut cut = s[..end].to_owned();
    cut.push('…');
    cut
}

/// Compact whitespace, then keep the LAST `max_len` chars (prefixing `…`): for command output
/// the root-cause line lives at the tail (e.g. the final `error[E0432]` line of a rustc dump),
/// so head-anchored truncation would discard exactly the part we must surface.
fn oneline_compact_tail(text: &str, max_len: usize) -> String {
    let compact = oneline_compact(text, usize::MAX);
    let count = compact.chars().count();
    if count <= max_len {
        return compact;
    }
    let kept: String = compact.chars().skip(count - max_len + 1).collect();
    format!("…{kept}")
}

/// Return `true` when a `bash` invocation exited with `1` strictly because a read-only
/// pattern-search / process-probe command (`pgrep`/`grep`/`egrep`/`fgrep`/`rg`) found zero
/// matches (with empty stderr). Exit codes >= 2 (syntax error, missing file, permission error)
/// or any non-empty stderr remain real failures.
pub fn is_benign_nomatch_exit_one(
    tool_name: &str,
    command: Option<&str>,
    exit_code: Option<i64>,
    stderr: Option<&str>,
) -> bool {
    if tool_name != "bash" || exit_code != Some(1) {
        return false;
    }
    if stderr.is_some_and(|s| !s.trim().is_empty()) {
        return false;
    }
    let Some(cmd) = command.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    // Inspect the final pipeline/statement segment (which determines the shell exit status).
    let last_seg = cmd
        .rsplit(|c| matches!(c, '|' | ';' | '\n'))
        .next()
        .unwrap_or(cmd)
        .trim();
    let last_seg = last_seg.rsplit("&&").next().unwrap_or(last_seg).trim();
    let mut bin: Option<&str> = None;
    for tok in last_seg.split_whitespace() {
        if tok.contains('=') && !tok.starts_with('-') && !tok.starts_with('/') {
            continue;
        }
        if matches!(tok, "env" | "command" | "nice" | "nohup" | "time") {
            continue;
        }
        bin = Some(tok.rsplit('/').next().unwrap_or(tok));
        break;
    }
    matches!(bin, Some("pgrep" | "grep" | "egrep" | "fgrep" | "rg"))
}

/// Build the `exec_nonzero` recovery hint with real root-cause context: failed command
/// summary, exit code, and the tail of stderr/stdout (configurable via
/// `ASTMORA_EXEC_HINT_TAIL_BYTES`). Falls back to a generic pointer-style hint when no
/// structured context is available.
fn exec_nonzero_recovery_hint(tool_name: &str, raw_body: &str, args: &Value) -> String {
    let Some((exit_code, stderr, stdout)) = extract_exec_failure_context(tool_name, raw_body)
    else {
        return "Inspect stderr/stdout above (or read `full_output_path` if spilled), fix the root cause, and re-run only failing targets first."
            .to_owned();
    };
    let raw_cmd = args
        .get("command")
        .or_else(|| args.get("cmd"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            serde_json::from_str::<Value>(raw_body).ok().and_then(|v| {
                v.get("command")
                    .or_else(|| v.get("cmd"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
        });
    let mut parts: Vec<String> = Vec::with_capacity(3);
    if let Some(cmd) = exec_hint_command_summary(args, raw_body) {
        parts.push(cmd);
    }
    if let Some(code) = exit_code {
        parts.push(format!("exit_code={code}"));
    }
    let ctx = parts.join("; ");
    if is_benign_nomatch_exit_one(tool_name, raw_cmd.as_deref(), exit_code, stderr.as_deref()) {
        let label = if ctx.is_empty() {
            "exit_code=1".to_owned()
        } else {
            ctx
        };
        return clamp_chars(
            &format!("Benign probe ({label}): exit 1 = no match (not a fault; do not retry blindly)."),
            EXEC_HINT_MAX_CHARS,
        );
    }
    // Prefer stderr (root cause lives there); fall back to stdout only when stderr is empty.
    let stderr_nonempty = stderr.as_deref().is_some_and(|s| !s.trim().is_empty());
    let stream = stderr
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or(stdout.as_deref().filter(|s| !s.trim().is_empty()));
    let stream_name = if stderr_nonempty { "stderr" } else { "stdout" };
    if let Some(text) = stream {
        // Tail-anchored budget: keep the last lines of the stream, bounded both by the
        // configurable byte budget and by the chars that still fit inside the 240-char hint.
        let head_len = format!("Command failed ({ctx}; {stream_name} tail: ").chars().count();
        let room = EXEC_HINT_MAX_CHARS
            .saturating_sub(head_len)
            .saturating_sub(2)
            .saturating_sub(". Fix the root cause above; re-run only failing targets first.".chars().count());
        let tail = tail_utf8(text, exec_hint_tail_budget());
        if !tail.is_empty() {
            let inline = oneline_compact_tail(tail, room.max(32));
            return clamp_chars(
                &format!(
                    "Command failed ({ctx}; {stream_name} tail: {inline}). Fix the root cause above; re-run only failing targets first."
                ),
                EXEC_HINT_MAX_CHARS,
            );
        }
    }
    if ctx.is_empty() {
        return "Command exited non-zero but produced no stdout/stderr; re-run with `2>&1` to capture the failure."
            .to_owned();
    }
    clamp_chars(
        &format!("Command failed ({ctx}). Fix the root cause above; re-run only failing targets first."),
        EXEC_HINT_MAX_CHARS,
    )
}

/// Attach canonical `error_code` and a concise actionable `recovery_hint` on failed tool outputs.
pub fn enrich_tool_error_output(
    tool_name: &str,
    args: &Value,
    workspace_root: Option<&Path>,
    out: &mut ToolExecutionOutput,
) {
    if out.ok {
        return;
    }
    let code = classify_tool_error_code(tool_name, out.ok, &out.content)
        .unwrap_or(ToolErrorCode::ToolError);
    let code_str = code.as_str().to_owned();

    // Advisory hint blocks injected after the tool ran stay OUTSIDE the JSON envelope and are
    // re-appended verbatim, so the body remains a single parseable JSON object (no double
    // string-escaping of `JSON + <experience-hints>`).
    let content = out.content.clone();
    let (raw_body, trailing_hints) = split_trailing_hint_blocks(&content);

    // Inline the real command/exit-code/stderr tail context into the `exec_nonzero` hint (and
    // upstream-vs-contract classification for `app_call`) so the model sees the root cause
    // directly in the envelope instead of a generic nudge.
    let hint = recovery_hint_for_error_with_body(code, tool_name, args, workspace_root, raw_body);
    out.error_code = Some(code_str.clone());

    if let Ok(mut parsed) = serde_json::from_str::<Value>(raw_body) {
        if let Some(obj) = parsed.as_object_mut() {
            obj.entry("error_code")
                .or_insert_with(|| Value::String(code_str.clone()));
            obj.entry("recovery_hint")
                .or_insert_with(|| Value::String(hint.clone()));
            if let Ok(serialized) = serde_json::to_string(&parsed) {
                out.content = format!("{serialized}{trailing_hints}");
                return;
            }
        }
    }

    if !raw_body.contains("recovery_hint") {
        out.content = json!({
            "ok": false,
            "error": raw_body,
            "error_code": code_str,
            "recovery_hint": hint,
        })
        .to_string();
        out.content.push_str(trailing_hints);
    }
}

/// Finalize one completed tool call: spill oversized output to disk cleanly, classify & enrich
/// any error with actionable recovery guidance, and record the `tool_exec` TraceSpan.
#[allow(clippy::too_many_arguments)]
pub fn finalize_and_record_tool_output(
    data_dir: &Path,
    workspace_root: &Path,
    trace_collector: &TraceCollector,
    events: Option<&EventSink>,
    parent_span_id: Option<&str>,
    round: usize,
    session_id: &str,
    call_id: &str,
    tool_name: &str,
    args: &Value,
    started_at_ms: i64,
    duration_ms: u64,
    out: &mut ToolExecutionOutput,
) {
    if let Some((compacted, spill_path)) =
        externalize_large_tool_output(data_dir, session_id, tool_name, call_id, &out.content)
    {
        out.spilled_path = Some(spill_path.display().to_string());
        out.content = compacted;
    }

    enrich_tool_error_output(tool_name, args, Some(workspace_root), out);
    let err_code = out.error_code.as_deref().unwrap_or("");
    let span_status = if out.ok {
        TraceSpanStatus::Ok
    } else {
        match err_code {
            "approval_denied" | "sandbox_denied" | "path_outside_workspace" => {
                TraceSpanStatus::Denied
            }
            "approval_timeout" | "cmd_timeout" => TraceSpanStatus::Timeout,
            _ => TraceSpanStatus::Error,
        }
    };

    trace_collector.record_span(
        events,
        None,
        parent_span_id,
        round,
        TraceSpanKind::ToolExec,
        tool_name,
        span_status,
        started_at_ms,
        duration_ms,
        err_code,
        summarize_tool_args_json(args),
        summarize_tool_output_json(out.ok, &out.content, out.tool_path.as_deref(), err_code),
        json!({
            "output_bytes": out.content.len(),
            "spilled_path": out.spilled_path,
            "tool_path": out.tool_path,
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exec_out(content: String) -> ToolExecutionOutput {
        ToolExecutionOutput {
            ok: false,
            content,
            images: Vec::new(),
            tool_path: None,
            tool_paths: Vec::new(),
            fork_done_summary: None,
            compact_applied: None,
            error_code: None,
            spilled_path: None,
        }
    }

    /// 工单验收①：必然失败命令的信封必须内联真实 stderr 文本与 exit_code，
    /// 替换「Inspect stderr/stdout…」式泛化 recovery_hint。
    #[test]
    fn exec_nonzero_envelope_inlines_real_stderr_tail_and_exit_code() {
        let content = r#"{"ok":false,"cwd":"/tmp/ws","exit_code":127,"stdout":"","stderr":"bash: line 1: nosuchcmd: command not found"}"#;
        let mut out = exec_out(content.to_owned());
        enrich_tool_error_output("bash", &json!({"command": "nosuchcmd"}), Some(Path::new("/tmp/ws")), &mut out);
        assert_eq!(out.error_code.as_deref(), Some("exec_nonzero"));
        let parsed: Value = serde_json::from_str(&out.content).expect("envelope stays one JSON object");
        let hint = parsed["recovery_hint"].as_str().unwrap();
        assert!(hint.contains("exit_code=127"), "hint={hint:?}");
        assert!(
            hint.contains("cmd=nosuchcmd"),
            "hint must inline the failed command summary, got: {hint:?}"
        );
        assert!(
            hint.contains("nosuchcmd: command not found"),
            "hint must inline the real stderr root cause, got: {hint:?}"
        );
        assert!(hint.contains("stderr tail:"), "hint={hint:?}");
        assert!(
            !hint.contains("Inspect stderr/stdout above"),
            "generic pointer hint must be replaced by root-cause context"
        );
        assert!(hint.len() <= 240, "hint={hint:?} len={}", hint.len());
    }

    /// 工单验收②：超长输出截断时必须保留 exit_code 与尾部内容，而非丢弃正文。
    #[test]
    fn exec_nonzero_overlong_stderr_is_truncated_but_keeps_exit_code_and_tail() {
        let long_stderr = (0..200)
            .map(|i| format!("line-{i:03} filler output"))
            .collect::<Vec<_>>()
            .join("\n");
        let content = json!({
            "ok": false,
            "cwd": "/tmp/ws",
            "exit_code": 2,
            "stdout": "",
            "stderr": format!("{long_stderr}\nerror[E0432]: unresolved import `crate::missing`"),
        })
        .to_string();
        let mut out = exec_out(content);
        enrich_tool_error_output("bash", &json!({"command": "cargo build"}), Some(Path::new("/tmp/ws")), &mut out);
        assert_eq!(out.error_code.as_deref(), Some("exec_nonzero"));
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        let hint = parsed["recovery_hint"].as_str().unwrap();
        assert!(hint.contains("exit_code=2"), "exit_code must survive truncation: {hint:?}");
        assert!(
            hint.contains("error[E0432]: unresolved import `crate::missing`"),
            "the stderr TAIL (root cause) must be preserved, got: {hint:?}"
        );
        assert!(
            !hint.contains("line-000"),
            "head lines must be dropped when truncating: {hint:?}"
        );
        assert!(hint.len() <= 240, "hint={hint:?} len={}", hint.len());
    }

    /// 工单验收③：成功路径零额外开销——ok 输出不被改写、不注入 recovery_hint。
    #[test]
    fn ok_output_is_never_enriched_or_mutated() {
        let original = r#"{"ok":true,"cwd":"/tmp/ws","exit_code":0,"stdout":"all green\n"}"#;
        let mut out = ToolExecutionOutput {
            ok: true,
            content: original.to_owned(),
            images: Vec::new(),
            tool_path: None,
            tool_paths: Vec::new(),
            fork_done_summary: None,
            compact_applied: None,
            error_code: None,
            spilled_path: None,
        };
        enrich_tool_error_output("bash", &json!({"command": "true"}), Some(Path::new("/tmp/ws")), &mut out);
        assert!(out.error_code.is_none(), "ok path must stay error-code free");
        assert_eq!(out.content, original, "ok path must not be mutated");
        assert!(!out.content.contains("recovery_hint"));
    }

    /// 纯文本失败体（非 JSON）：`[exit_code=N]` 标记也要透传进 hint。
    #[test]
    fn plain_text_exec_failure_marker_propagates_exit_code_into_hint() {
        let mut out = exec_out("/workspace/.astmora-dev/last_promote.log\n\n[exit_code=1]".to_owned());
        enrich_tool_error_output("bash", &json!({}), Some(Path::new("/tmp/ws")), &mut out);
        assert_eq!(out.error_code.as_deref(), Some("exec_nonzero"));
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        let hint = parsed["recovery_hint"].as_str().unwrap();
        assert!(hint.contains("exit_code=1"), "hint={hint:?}");
        assert!(hint.len() <= 240);
    }

    /// stderr 优先；stderr 空时回落 stdout 尾部并标注 stdout。
    #[test]
    fn exec_nonzero_prefers_stderr_and_falls_back_to_stdout_tail() {
        let content = json!({
            "ok": false, "cwd": "/tmp/ws", "exit_code": 3,
            "stdout": "pytest: 12 failed, 34 passed in 8s",
            "stderr": "",
        })
        .to_string();
        let mut out = exec_out(content);
        enrich_tool_error_output("bash", &json!({}), Some(Path::new("/tmp/ws")), &mut out);
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        let hint = parsed["recovery_hint"].as_str().unwrap();
        assert!(hint.contains("exit_code=3"));
        assert!(hint.contains("stdout tail:"), "hint={hint:?}");
        assert!(hint.contains("12 failed"), "hint={hint:?}");
    }

    /// 截断长度可配置：`ASTMORA_EXEC_HINT_TAIL_BYTES` 提高字节预算时 hint 仍受 240 字符
    /// 硬上限保护（信封不膨胀模型上下文）。
    #[test]
    fn exec_hint_tail_budget_is_clamped_and_never_exceeds_hint_ceiling() {
        let raw = std::env::var("ASTMORA_EXEC_HINT_TAIL_BYTES").unwrap_or_default();
        std::env::set_var("ASTMORA_EXEC_HINT_TAIL_BYTES", "4096");
        let long = (0..300).map(|i| format!("line-{i:03} fill")).collect::<Vec<_>>().join("\n");
        let content = json!({"ok": false, "exit_code": 9, "stdout": "", "stderr": format!("{long}\nerror[E0308]: mismatched types")}).to_string();
        let mut out = exec_out(content);
        enrich_tool_error_output("bash", &json!({"command": "cargo test"}), Some(Path::new("/tmp/ws")), &mut out);
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        let hint = parsed["recovery_hint"].as_str().unwrap();
        assert!(hint.contains("exit_code=9"), "hint={hint:?}");
        assert!(hint.contains("error[E0308]"), "tail root-cause must survive: {hint:?}");
        assert!(!hint.contains("line-000"), "head must be dropped: {hint:?}");
        assert!(hint.chars().count() <= 240, "hint chars={} > 240: {hint:?}", hint.chars().count());
        if raw.is_empty() {
            std::env::remove_var("ASTMORA_EXEC_HINT_TAIL_BYTES");
        } else {
            std::env::set_var("ASTMORA_EXEC_HINT_TAIL_BYTES", &raw);
        }
    }

    #[test]
    fn enriches_all_major_error_codes_with_concise_actionable_hints() {
        let cases = [
            (
                "edit",
                "old_text not found in src/lib.rs",
                "edit_not_found",
                "read(",
            ),
            (
                "edit",
                "old_text matched 3 times in src/lib.rs",
                "edit_ambiguous",
                "replace_all",
            ),
            (
                "apply_patch",
                "malformed hunk header in patch",
                "patch_parse_error",
                "Begin Patch",
            ),
            (
                "write",
                "security blocked: sandbox denied write",
                "sandbox_denied",
                "sandbox",
            ),
            (
                "bash",
                "{\"ok\":false,\"error\":\"bash timed out after 60s\"}",
                "cmd_timeout",
                "timed out",
            ),
            (
                "write",
                "target path resolves outside workspace root",
                "path_outside_workspace",
                "workspace",
            ),
            (
                "read",
                "file not found: src/missing.rs",
                "file_not_found",
                "glob",
            ),
            (
                "bash",
                "{\"ok\":false,\"exit_code\":101}",
                "exec_nonzero",
                "exit_code=101",
            ),
        ];

        let ws = Path::new("/tmp/ws");
        for (tool, raw_err, expected_code, expected_hint_substr) in cases {
            let mut out = if raw_err.starts_with('{') {
                ToolExecutionOutput {
                    ok: false,
                    content: raw_err.to_owned(),
                    images: Vec::new(),
                    tool_path: None,
                    tool_paths: Vec::new(),
                    fork_done_summary: None,
                    compact_applied: None,
                    error_code: None,
                    spilled_path: None,
                }
            } else {
                ToolExecutionOutput::err(raw_err)
            };
            enrich_tool_error_output(tool, &json!({}), Some(ws), &mut out);
            assert_eq!(out.error_code.as_deref(), Some(expected_code));
            let parsed: Value = serde_json::from_str(&out.content).unwrap();
            assert_eq!(parsed["error_code"], expected_code);
            let hint = parsed["recovery_hint"].as_str().unwrap();
            assert!(
                hint.contains(expected_hint_substr),
                "tool={tool} code={expected_code} hint={hint:?} missing {expected_hint_substr:?}"
            );
            assert!(hint.len() <= 240);
        }
    }

    #[test]
    fn apply_patch_hunk_error_containing_ansi_escape_maps_to_edit_not_found() {
        let code = classify_tool_error_code(
            "apply_patch",
            false,
            "failed to apply hunk #3 in `src/click/_textwrap.py` (context/old lines not found in file). Expected lines: Handle ANSI escape sequences cleanly.",
        );
        assert_eq!(code, Some(ToolErrorCode::EditNotFound));
    }

    #[test]
    fn chinese_remote_timeout_maps_to_cmd_timeout_with_nohup_hint() {
        let code = classify_tool_error_code(
            "bash",
            false,
            r#"Mesh 节点 `ast_01a2` shell 失败: 节点执行超时"#,
        );
        assert_eq!(code, Some(ToolErrorCode::CmdTimeout));
        let hint = recovery_hint_for_error(
            code.unwrap(),
            "bash",
            &json!({}),
            Some(Path::new("/tmp/ws")),
        );
        assert!(hint.contains("timed out"), "hint={hint:?}");
        assert!(hint.contains("nohup"), "hint={hint:?}");
        assert!(hint.len() <= 240);
    }

    #[test]
    fn hallucinated_tool_aliases_map_to_unknown_tool_with_canonical_names() {
        for (alias, canonical) in [
            ("run_command", "bash"),
            ("bash_command", "bash"),
            ("read_file", "read"),
            ("write_file", "write"),
            ("search_files", "grep"),
            ("find_files", "glob"),
        ] {
            let code = classify_tool_error_code(
                alias,
                false,
                r#"{"ok":false,"error_code":"tool_error","error":"unknown or unauthorized tool"}"#,
            );
            assert_eq!(code, Some(ToolErrorCode::UnknownTool), "alias={alias}");
            let hint = recovery_hint_for_error(
                code.unwrap(),
                alias,
                &json!({}),
                Some(Path::new("/tmp/ws")),
            );
            assert!(
                hint.contains(&format!("`{canonical}`")),
                "alias={alias} hint={hint:?}"
            );
            assert!(hint.len() <= 240);
        }
    }

    #[test]
    fn unsupported_remote_apply_patch_maps_to_unknown_tool_hinting_edit() {
        let code = classify_tool_error_code(
            "apply_patch",
            false,
            r#"{"ok":false,"error_code":"exec_nonzero","error":"unsupported remote workspace tool: apply_patch"}"#,
        );
        assert_eq!(code, Some(ToolErrorCode::UnknownTool));
        let hint = recovery_hint_for_error(code.unwrap(), "apply_patch", &json!({}), None);
        assert!(hint.contains("`edit`"), "hint={hint:?}");
        assert!(hint.contains("`write`"), "hint={hint:?}");
        assert!(hint.len() <= 240);
    }

    #[test]
    fn remote_node_transport_failure_maps_to_remote_transport_error() {
        for content in [
            r#"{"ok":false,"error":"Mesh 节点 `ast_01a2` shell 失败: HTTP request error: error sending request for url (http://198.51.100.10:16888/api/v1/assets/x/invoke)"}"#,
            r#"{"ok":false,"error":"Mesh 节点 shell 失败: HTTP request error: connection refused"}"#,
        ] {
            let code = classify_tool_error_code("bash", false, content);
            assert_eq!(
                code,
                Some(ToolErrorCode::RemoteTransportError),
                "content={content}"
            );
        }
        let hint = recovery_hint_for_error(
            ToolErrorCode::RemoteTransportError,
            "bash",
            &json!({}),
            None,
        );
        assert!(hint.contains("nohup"), "hint={hint:?}");
        assert!(hint.len() <= 240);
    }

    #[test]
    fn chinese_approval_timeout_maps_to_approval_timeout() {
        let code =
            classify_tool_error_code("bash", false, r#"{"ok":false,"error":"approval 审批超时"}"#);
        assert_eq!(code, Some(ToolErrorCode::ApprovalTimeout));
    }

    #[test]
    fn new_error_codes_serialize_as_snake_case_strings() {
        assert_eq!(ToolErrorCode::UnknownTool.as_str(), "unknown_tool");
        assert_eq!(
            ToolErrorCode::RemoteTransportError.as_str(),
            "remote_transport_error"
        );
        for tool in [
            "bash",
            "read",
            "edit",
            "write",
            "grep",
            "glob",
            "apply_patch",
            "run_command",
            "mystery_tool",
        ] {
            for code in [
                ToolErrorCode::UnknownTool,
                ToolErrorCode::RemoteTransportError,
                ToolErrorCode::CmdTimeout,
            ] {
                let hint =
                    recovery_hint_for_error(code, tool, &json!({}), Some(Path::new("/tmp/ws")));
                assert!(
                    hint.len() <= 240,
                    "tool={tool} code={:?} len={} hint={hint:?}",
                    code,
                    hint.len()
                );
            }
        }
    }

    // ---- 工单 #7: runtime-injected `<experience-hints>` tail blocks must not pollute classification ----

    const HINT_TAIL_TIMEOUT: &str =
        "\n\n<experience-hints trigger=\"tool-error\">\n- 60s 超时 规范\n</experience-hints>";

    #[test]
    fn experience_hint_tail_with_timeout_text_does_not_turn_edit_ambiguous_into_cmd_timeout() {
        let content = format!(
            r#"{{"error":"Mesh 节点 ast_xxx edit 失败: old_string_ambiguous: matched 2 times","ok":false}}"#
        ) + HINT_TAIL_TIMEOUT;
        let code = classify_tool_error_code("edit", false, &content);
        assert_eq!(code, Some(ToolErrorCode::EditAmbiguous), "got {code:?}");

        let mut out = ToolExecutionOutput {
            ok: false,
            content: content.clone(),
            images: Vec::new(),
            tool_path: None,
            tool_paths: Vec::new(),
            fork_done_summary: None,
            compact_applied: None,
            error_code: None,
            spilled_path: None,
        };
        enrich_tool_error_output("edit", &json!({}), Some(Path::new("/tmp/ws")), &mut out);
        assert_eq!(out.error_code.as_deref(), Some("edit_ambiguous"));
        // Prefix must still be a single valid JSON object (no double-encoded string wrapping).
        let json_end = out
            .content
            .find("</experience-hints>")
            .expect("tail preserved")
            + "</experience-hints>".len();
        let tail = &out.content[out.content.len() - HINT_TAIL_TIMEOUT.len()..];
        assert_eq!(
            tail, HINT_TAIL_TIMEOUT,
            "trailing hints must be appended verbatim"
        );
        let head = out.content[..out.content.len() - HINT_TAIL_TIMEOUT.len()].trim_end();
        let parsed: Value =
            serde_json::from_str(head).expect("head must parse as JSON (no double escaping)");
        assert_eq!(parsed["error_code"], "edit_ambiguous");
        assert!(
            parsed["error"].is_string(),
            "original error must stay a plain string"
        );
        assert!(json_end > 0);
    }

    #[test]
    fn experience_hint_tail_with_timeout_text_does_not_turn_transport_error_into_cmd_timeout() {
        let content = r#"{"error":"Mesh 节点 shell 失败: HTTP request error: error sending request for url (http://x/y)","ok":false}"#.to_owned()
            + "\n\n<experience-hints trigger=\"tool-error\">\n- 60s 超时\n</experience-hints>";
        let code = classify_tool_error_code("bash", false, &content);
        assert_eq!(
            code,
            Some(ToolErrorCode::RemoteTransportError),
            "got {code:?}"
        );
    }

    #[test]
    fn plain_text_exec_failure_keeps_hint_tail_outside_wrapped_json() {
        // Production shape: the tool emitted a JSON error object; `experiences.rs` appended the
        // hint block AFTER the closing brace (so the body is still a parseable JSON object).
        let content = r#"{"ok":false,"error":"/workspace/.astmora-dev/last_promote.log\n\n[exit_code=1]"}"#.to_owned()
            + "\n\n<experience-hints trigger=\"tool-error\">\n- sandbox denied & approval timed out & 60s 超时\n</experience-hints>";
        let code = classify_tool_error_code("bash", false, &content);
        assert_eq!(code, Some(ToolErrorCode::ExecNonzero), "got {code:?}");

        let mut out = ToolExecutionOutput {
            ok: false,
            content,
            images: Vec::new(),
            tool_path: None,
            tool_paths: Vec::new(),
            fork_done_summary: None,
            compact_applied: None,
            error_code: None,
            spilled_path: None,
        };
        enrich_tool_error_output("bash", &json!({}), Some(Path::new("/tmp/ws")), &mut out);
        assert_eq!(out.error_code.as_deref(), Some("exec_nonzero"));
        let (head, tail) = split_trailing_hint_blocks(&out.content);
        let parsed: Value = serde_json::from_str(head).expect("head must be one JSON object");
        assert_eq!(parsed["error_code"], "exec_nonzero");
        assert_eq!(
            parsed["error"], "/workspace/.astmora-dev/last_promote.log\n\n[exit_code=1]",
            "error must hold only the raw body without hint text"
        );
        assert!(tail.starts_with("\n\n<experience-hints"), "tail={tail:?}");
        assert!(tail.ends_with("</experience-hints>"));
    }

    #[test]
    fn pure_chinese_approval_timeout_and_truncated_unclosed_hint_block_classify_cleanly() {
        assert_eq!(
            classify_tool_error_code("bash", false, r#"{"ok":false,"error":"审批超时"}"#),
            Some(ToolErrorCode::ApprovalTimeout)
        );
        // Truncated (unclosed) injected block at the tail: cut at the tag start, no pollution.
        let truncated = r#"{"ok":false,"error":"old_text not found in src/lib.rs"}"#.to_owned()
            + "\n\n<experience-hints trigger=\"tool-error\">\n- 超时 approval denied";
        assert_eq!(
            classify_tool_error_code("edit", false, &truncated),
            Some(ToolErrorCode::EditNotFound),
            "unclosed hint block must be stripped entirely"
        );
        // Multiple consecutive hint blocks are all treated as the trailing suffix.
        let multi = "boom".to_owned()
            + "\n\n<experience-hints trigger=\"tool-error\">\n- a\n</experience-hints>"
            + "\n<kb-hints>\n- b\n</kb-hints>"
            + "\n<memory-recall>\n- c\n</memory-recall>";
        let (body, tail) = split_trailing_hint_blocks(&multi);
        assert_eq!(body, "boom");
        assert!(tail.starts_with("\n\n<experience-hints") && tail.ends_with("</memory-recall>"));
        let (plain, none) = split_trailing_hint_blocks("plain text without hints");
        assert_eq!((plain, none), ("plain text without hints", ""));
        let stripped = strip_injected_hint_blocks("a\n\n<kb-hints>\nx\n</kb-hints>\nb");
        assert!(
            !stripped.contains("kb-hints") && stripped.starts_with("a") && stripped.ends_with("b"),
            "{stripped:?}"
        );
    }

    #[test]
    fn hint_block_quoted_mid_body_is_not_mistaken_for_a_trailing_suffix() {
        // An error that merely *mentions* a hint block, with real text after it, must be left intact.
        let c =
            "old_text not found after <experience-hints>demo</experience-hints> in experiences.rs";
        assert_eq!(split_trailing_hint_blocks(c), (c, ""));
        assert_eq!(
            classify_tool_error_code("edit", false, c),
            Some(ToolErrorCode::EditNotFound)
        );
        // Mid-body block + a genuine trailing block: only the trailing one is split off.
        let mixed = "old_text not found after <kb-hints>demo</kb-hints> in docs.md\n\n<experience-hints trigger=\"tool-error\">\n- x\n</experience-hints>";
        let (body, tail) = split_trailing_hint_blocks(mixed);
        assert_eq!(
            body,
            "old_text not found after <kb-hints>demo</kb-hints> in docs.md"
        );
        assert!(tail.starts_with("\n\n<experience-hints") && tail.ends_with("</experience-hints>"));
    }

    #[test]
    fn tail_utf8_handles_multibyte_text_without_newlines_without_panicking() {
        let s = "中".repeat(300); // 900 bytes, 3 bytes per char, no '\n'
        let out = tail_utf8(&s, 512);
        assert!(!out.is_empty());
        assert!(out.chars().all(|c| c == '中'));

        // Offset boundary alignment across all remainder modulos (0, 1, 2)
        for prefix in ["", "a", "ab"] {
            let text = format!("{prefix}{}", "汉".repeat(250));
            let sliced = tail_utf8(&text, 512);
            assert!(sliced.len() <= 512 + 32);
        }
    }

    #[test]
    fn benign_nomatch_exit_one_detected_for_grep_and_pgrep_only() {
        assert!(is_benign_nomatch_exit_one(
            "bash",
            Some("pgrep -f nonexistent_worker"),
            Some(1),
            Some("")
        ));
        assert!(is_benign_nomatch_exit_one(
            "bash",
            Some("ps aux | grep -i foo"),
            Some(1),
            None
        ));
        // Real errors: exit code 2, non-empty stderr, or non-search commands must NOT be benign.
        assert!(!is_benign_nomatch_exit_one(
            "bash",
            Some("pgrep --invalid-flag"),
            Some(2),
            Some("")
        ));
        assert!(!is_benign_nomatch_exit_one(
            "bash",
            Some("grep foo missing.txt"),
            Some(1),
            Some("grep: missing.txt: No such file or directory")
        ));
        assert!(!is_benign_nomatch_exit_one(
            "bash",
            Some("cargo test"),
            Some(1),
            Some("")
        ));

        let mut out = ToolExecutionOutput {
            ok: false,
            content: json!({
                "ok": false,
                "exit_code": 1,
                "stdout": "",
                "stderr": ""
            })
            .to_string(),
            images: Vec::new(),
            tool_path: None,
            tool_paths: Vec::new(),
            fork_done_summary: None,
            compact_applied: None,
            error_code: None,
            spilled_path: None,
        };
        enrich_tool_error_output(
            "bash",
            &json!({ "command": "pgrep -f astmora_worker" }),
            None,
            &mut out,
        );
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        let hint = parsed["recovery_hint"].as_str().unwrap_or("");
        assert!(
            hint.contains("exit 1 = no match"),
            "expected benign no-match recovery hint, got: {hint}"
        );
        assert!(hint.len() <= EXEC_HINT_MAX_CHARS);
    }

    /// codemode failures get an actionable hint; other tools keep the generic one (no regression).
    #[test]
    fn codemode_tool_error_gets_specific_recovery_hint_while_other_tools_keep_generic() {
        let body = json!({"ok": false, "error": "TypeError: x.matchAll is not a function"}).to_string();
        let mut codemode_out = exec_out(body);
        enrich_tool_error_output("codemode", &json!({"code": "x.matchAll('a')"}), None, &mut codemode_out);
        let parsed: Value = serde_json::from_str(&codemode_out.content).unwrap();
        let hint = parsed["recovery_hint"].as_str().unwrap_or("");
        assert!(hint.contains("raw JavaScript source"), "codemode hint: {hint:?}");

        // `bash`/`pty` failures are classified ExecNonzero unconditionally, so the generic
        // ToolError arm is guarded with a non-exec tool and a body that matches no keyword.
        let mut read_out = exec_out(json!({"ok": false, "error": "boom"}).to_string());
        enrich_tool_error_output("read", &json!({"path": "a.rs"}), None, &mut read_out);
        let parsed: Value = serde_json::from_str(&read_out.content).unwrap();
        let hint = parsed["recovery_hint"].as_str().unwrap_or("");
        assert!(hint.contains("Inspect `read` error message"), "generic hint regressed: {hint:?}");
    }

    /// T-162 requirement B: `app_call` upstream 4xx (business/data error returned by the
    /// workbench app itself) must get a DIFFERENT recovery hint than a local RPC contract
    /// mistake, and neither may be phrased as a platform defect.
    #[test]
    fn app_call_upstream_4xx_hint_differs_from_contract_hint() {
        // Upstream business error: MySQL `Unknown column` surfaced by an app's own RPC, HTTP 400.
        let upstream_body = json!({
            "ok": false,
            "error": "Unknown column 'deleted_at' in 'where clause' (HTTP 400)"
        })
        .to_string();
        let args = json!({"action": "call", "app_id": "astmora-studio", "method": "board.list"});
        let mut upstream_out = exec_out(upstream_body);
        enrich_tool_error_output("app_call", &args, None, &mut upstream_out);
        let parsed: Value = serde_json::from_str(&upstream_out.content).unwrap();
        let upstream_hint = parsed["recovery_hint"].as_str().unwrap_or("");
        assert!(
            upstream_hint.contains("上游应用 astmora-studio/board.list"),
            "upstream hint must name the app/method: {upstream_hint:?}"
        );
        assert!(
            upstream_hint.contains("HTTP 400") && upstream_hint.contains("非本机平台缺陷"),
            "upstream hint must flag upstream business error: {upstream_hint:?}"
        );
        assert!(
            upstream_hint.contains("勿按平台故障"),
            "upstream hint must steer away from platform-fault triage: {upstream_hint:?}"
        );
        assert!(upstream_hint.len() <= EXEC_HINT_MAX_CHARS, "len={}", upstream_hint.len());

        // Local contract error: missing required argument.
        let contract_body = json!({"ok": false, "error": "app_call(action='call') 缺少必填参数 `app_id`"})
            .to_string();
        let mut contract_out = exec_out(contract_body);
        enrich_tool_error_output("app_call", &json!({"action": "call"}), None, &mut contract_out);
        let parsed: Value = serde_json::from_str(&contract_out.content).unwrap();
        let contract_hint = parsed["recovery_hint"].as_str().unwrap_or("");
        assert!(
            contract_hint.contains("RPC 契约") && contract_hint.contains("methods"),
            "contract hint must point at the RPC contract + methods lookup: {contract_hint:?}"
        );
        assert!(
            contract_hint != upstream_hint && !contract_hint.contains("上游应用"),
            "contract hint must be distinct from upstream business hint: {contract_hint:?}"
        );
        assert!(contract_hint.len() <= EXEC_HINT_MAX_CHARS, "len={}", contract_hint.len());

        // JSON-RPC framing error also lands on the contract branch.
        let framing = classify_app_call_failure(
            "app_call",
            "JSON-RPC parse error: invalid JSON body",
        );
        assert!(matches!(framing, Some(AppCallFailureKind::Contract { .. })), "{framing:?}");

        // Non-app tools are untouched.
        assert_eq!(classify_app_call_failure("read", "Unknown column (HTTP 400)"), None);
    }
}
