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
        || (lower.contains("moralink")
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
        ToolErrorCode::ExecNonzero => {
            "Inspect stderr/stdout above (or read `full_output_path` if spilled), fix the root cause, and re-run only failing targets first."
                .to_owned()
        }
        ToolErrorCode::ToolError => {
            format!("Inspect `{tool_name}` error message and verify inputs before retrying.")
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
    let hint = recovery_hint_for_error(code, tool_name, args, workspace_root);
    out.error_code = Some(code_str.clone());

    // Advisory hint blocks injected after the tool ran stay OUTSIDE the JSON envelope and are
    // re-appended verbatim, so the body remains a single parseable JSON object (no double
    // string-escaping of `JSON + <experience-hints>`).
    let content = out.content.clone();
    let (raw_body, trailing_hints) = split_trailing_hint_blocks(&content);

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
                "stderr",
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
            r#"MoraLink 节点 `ast_01a2` shell 失败: 节点执行超时"#,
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
    fn moralink_transport_failure_maps_to_remote_transport_error() {
        for content in [
            r#"{"ok":false,"error":"MoraLink 节点 `ast_01a2` shell 失败: HTTP request error: error sending request for url (http://198.51.100.10:16888/api/v1/assets/x/invoke)"}"#,
            r#"{"ok":false,"error":"MoraLink 节点 shell 失败: HTTP request error: connection refused"}"#,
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
            r#"{{"error":"MoraLink 节点 ast_xxx edit 失败: old_string_ambiguous: matched 2 times","ok":false}}"#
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
        let content = r#"{"error":"MoraLink 节点 shell 失败: HTTP request error: error sending request for url (http://x/y)","ok":false}"#.to_owned()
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
}
