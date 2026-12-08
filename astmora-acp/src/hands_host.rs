use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

use serde_json::{json, Value};

use super::types::{AcpMcpServer, AcpMcpTransport};

const MAX_LOCAL_READ_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ToolCallOutput {
    pub ok: bool,
    pub text: String,
}

fn http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(330))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

pub(crate) fn bridge_http(servers: &[AcpMcpServer]) -> Option<(&str, Option<&str>)> {
    servers.iter().find_map(|server| {
        if server.name != "astmora-core" {
            return None;
        }
        match &server.transport {
            AcpMcpTransport::Http { url, bearer_token } => {
                Some((url.as_str(), bearer_token.as_deref()))
            }
            AcpMcpTransport::Stdio { .. } => None,
        }
    })
}

pub(crate) async fn call_tool_raw(
    url: &str,
    token: Option<&str>,
    name: &str,
    arguments: Value,
) -> Result<ToolCallOutput, String> {
    let mut request = http_client().post(url).json(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    }));
    if let Some(token) = token.map(str::trim).filter(|token| !token.is_empty()) {
        request = request.bearer_auth(token);
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("hands host unreachable: {error}"))?;
    let status = response.status();
    let body: Value = response
        .json()
        .await
        .map_err(|error| format!("hands host response: {error}"))?;
    if !status.is_success() {
        return Err(format!("hands host HTTP {status}"));
    }
    if let Some(error) = body.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("hands host error");
        return Err(message.to_owned());
    }
    let failed = body
        .pointer("/result/isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let text = body
        .pointer("/result/content/0/text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    Ok(ToolCallOutput {
        ok: !failed,
        text,
    })
}

pub(crate) async fn call_tool(
    url: &str,
    token: Option<&str>,
    name: &str,
    arguments: Value,
) -> Result<String, String> {
    let out = call_tool_raw(url, token, name, arguments).await?;
    if !out.ok {
        return Err(extract_error_message(&out.text, "hands tool failed"));
    }
    Ok(out.text)
}

pub(crate) fn unwrap_read_text(raw: &str) -> String {
    if let Some(Value::Object(map)) = parse_leading_json(raw) {
        if let Some(content) = map.get("content").and_then(Value::as_str) {
            if map.get("raw").and_then(Value::as_bool) == Some(true) {
                return content.to_owned();
            }
            return strip_line_number_prefixes(content);
        }
    }
    raw.to_owned()
}

pub(crate) fn unwrap_bash_output(
    out: ToolCallOutput,
    output_byte_limit: Option<usize>,
) -> Result<(String, bool, i32), String> {
    if let Some(Value::Object(map)) = parse_leading_json(&out.text) {
        if let Some(exit_code) = map.get("exit_code").and_then(Value::as_i64) {
            let stdout = map.get("stdout").and_then(Value::as_str).unwrap_or("");
            let stderr = map.get("stderr").and_then(Value::as_str).unwrap_or("");
            let combined = combine_stdout_stderr(stdout, stderr);
            let (text, truncated) = apply_output_byte_limit(&combined, output_byte_limit);
            return Ok((text, truncated, exit_code as i32));
        }
        if !out.ok {
            let msg = map
                .get("error")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("hands bash failed");
            return Err(msg.to_owned());
        }
        if map.contains_key("stdout") || map.contains_key("stderr") {
            let stdout = map.get("stdout").and_then(Value::as_str).unwrap_or("");
            let stderr = map.get("stderr").and_then(Value::as_str).unwrap_or("");
            let combined = combine_stdout_stderr(stdout, stderr);
            let (text, truncated) = apply_output_byte_limit(&combined, output_byte_limit);
            return Ok((text, truncated, 0));
        }
    }
    if !out.ok {
        return Err(extract_error_message(&out.text, "hands bash failed"));
    }
    let (text, truncated) = apply_output_byte_limit(&out.text, output_byte_limit);
    Ok((text, truncated, 0))
}

pub(crate) fn strip_compute_cwd_prefix(compute_cwd: &Path, raw_path: &str) -> Option<String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = Path::new(trimmed);
    let canon_cwd = compute_cwd.canonicalize().ok();
    let canon_candidate = candidate.canonicalize().ok();

    if candidate == compute_cwd
        || (canon_cwd.is_some() && canon_cwd.as_deref() == canon_candidate.as_deref())
    {
        return Some(String::new());
    }
    if let Ok(rel) = candidate.strip_prefix(compute_cwd) {
        return Some(rel.to_string_lossy().into_owned());
    }
    if let (Some(base), Some(target)) = (canon_cwd.as_deref(), canon_candidate.as_deref()) {
        if let Ok(rel) = target.strip_prefix(base) {
            return Some(rel.to_string_lossy().into_owned());
        }
    }
    None
}

pub(crate) async fn read_local(
    cwd: &Path,
    path: &str,
    line: Option<u32>,
    limit: Option<u32>,
) -> Result<String, String> {
    let cwd = cwd.to_path_buf();
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || read_local_sync(&cwd, &path, line, limit))
        .await
        .map_err(|error| format!("read task failed: {error}"))?
}

fn read_local_sync(
    cwd: &Path,
    path: &str,
    line: Option<u32>,
    limit: Option<u32>,
) -> Result<String, String> {
    let full = resolve_path(cwd, path)?;
    let meta = std::fs::metadata(&full)
        .map_err(|error| format!("stat {}: {error}", full.display()))?;
    if meta.is_dir() {
        return Err(format!("{} is a directory", full.display()));
    }
    if meta.len() > MAX_LOCAL_READ_BYTES {
        return Err(format!(
            "file too large ({} bytes > {} byte limit): {}",
            meta.len(),
            MAX_LOCAL_READ_BYTES,
            full.display()
        ));
    }
    let bytes = std::fs::read(&full)
        .map_err(|error| format!("read {}: {error}", full.display()))?;
    if bytes.iter().take(4096).any(|&b| b == 0) {
        return Err(format!("refusing to read binary file: {}", full.display()));
    }
    let text = String::from_utf8(bytes)
        .map_err(|error| format!("read {} as UTF-8: {error}", full.display()))?;
    Ok(slice_lines(&text, line, limit))
}

pub(crate) async fn write_local(cwd: &Path, path: &str, content: &str) -> Result<(), String> {
    let cwd = cwd.to_path_buf();
    let path = path.to_owned();
    let content = content.to_owned();
    tokio::task::spawn_blocking(move || write_local_sync(&cwd, &path, &content))
        .await
        .map_err(|error| format!("write task failed: {error}"))?
}

fn write_local_sync(cwd: &Path, path: &str, content: &str) -> Result<(), String> {
    let full = resolve_path(cwd, path)?;
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("mkdir {}: {error}", parent.display()))?;
    }
    std::fs::write(&full, content)
        .map_err(|error| format!("write {}: {error}", full.display()))?;
    Ok(())
}

pub(crate) fn shell_command(
    command: &str,
    args: &[String],
    env_overrides: &[(String, String)],
) -> String {
    let mut env_prefix = String::new();
    for (key, value) in env_overrides {
        if is_valid_posix_env_name(key) {
            env_prefix.push_str(key);
            env_prefix.push('=');
            env_prefix.push_str(&shell_quote(value));
            env_prefix.push(' ');
        }
    }

    if args.is_empty() {
        if env_prefix.is_empty() {
            return command.to_owned();
        }
        return format!("{env_prefix}{command}");
    }

    let mut parts = Vec::with_capacity(1 + args.len());
    parts.push(shell_quote(command));
    for arg in args {
        parts.push(shell_quote(arg));
    }
    if env_prefix.is_empty() {
        parts.join(" ")
    } else {
        format!("{env_prefix}{}", parts.join(" "))
    }
}

fn is_valid_posix_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn resolve_path(cwd: &Path, path: &str) -> Result<PathBuf, String> {
    let raw = path.trim();
    if raw.is_empty() {
        return Err("missing path".to_owned());
    }
    let candidate = Path::new(raw);
    if candidate.is_absolute() {
        Ok(candidate.to_path_buf())
    } else {
        Ok(cwd.join(candidate))
    }
}

pub(crate) fn slice_lines(text: &str, line: Option<u32>, limit: Option<u32>) -> String {
    if line.is_none() && limit.is_none() {
        return text.to_owned();
    }
    let start = line.unwrap_or(1).max(1) as usize;
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    if start > lines.len() {
        return String::new();
    }
    let end = match limit {
        Some(count) => (start - 1 + count as usize).min(lines.len()),
        None => lines.len(),
    };
    lines[start - 1..end].concat()
}

fn shell_quote(text: &str) -> String {
    if text.is_empty() {
        return "''".to_owned();
    }
    if text
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '/' | '.' | '_' | '-' | ':' | '\\'))
    {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

fn parse_leading_json(raw: &str) -> Option<Value> {
    let trimmed = raw.trim_start();
    if !trimmed.starts_with('{') {
        return None;
    }
    serde_json::Deserializer::from_str(trimmed)
        .into_iter::<Value>()
        .next()
        .and_then(Result::ok)
}

fn extract_error_message(raw: &str, fallback: &str) -> String {
    if let Some(Value::Object(map)) = parse_leading_json(raw) {
        if let Some(msg) = map
            .get("error")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return msg.to_owned();
        }
    }
    if raw.trim().is_empty() {
        fallback.to_owned()
    } else {
        raw.to_owned()
    }
}

fn strip_line_number_prefixes(content: &str) -> String {
    if content.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = content.split_inclusive('\n').collect();
    let mut stripped = Vec::with_capacity(lines.len());
    for line in &lines {
        let Some(rest) = line.strip_prefix('L') else {
            return content.to_owned();
        };
        let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits_len == 0 {
            return content.to_owned();
        }
        let Some(after_colon) = rest[digits_len..].strip_prefix(": ") else {
            return content.to_owned();
        };
        stripped.push(after_colon);
    }
    stripped.concat()
}

fn combine_stdout_stderr(stdout: &str, stderr: &str) -> String {
    match (stdout.is_empty(), stderr.is_empty()) {
        (true, true) => String::new(),
        (false, true) => stdout.to_owned(),
        (true, false) => stderr.to_owned(),
        (false, false) => {
            if stdout.ends_with('\n') {
                format!("{stdout}{stderr}")
            } else {
                format!("{stdout}\n{stderr}")
            }
        }
    }
}

fn apply_output_byte_limit(text: &str, limit: Option<usize>) -> (String, bool) {
    let Some(max_bytes) = limit.filter(|&n| n > 0) else {
        return (text.to_owned(), false);
    };
    if text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let mut start = text.len() - max_bytes;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    (text[start..].to_owned(), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_command_keeps_empty_args_unquoted_and_quotes_empty_arg_value() {
        assert_eq!(
            shell_command("ls -la && echo hi", &[], &[]),
            "ls -la && echo hi"
        );
        assert_eq!(
            shell_command("echo", &["a b".into(), "".into(), "c".into()], &[]),
            "echo 'a b' '' c"
        );
        assert_eq!(
            shell_command(
                "echo $FOO",
                &[],
                &[("FOO".into(), "bar baz".into()), ("BAD-NAME".into(), "x".into())]
            ),
            "FOO='bar baz' echo $FOO"
        );
    }

    #[test]
    fn slice_lines_honors_limit_without_line() {
        let text = "one\ntwo\nthree\nfour\n";
        assert_eq!(slice_lines(text, None, Some(2)), "one\ntwo\n");
        assert_eq!(slice_lines(text, Some(2), Some(2)), "two\nthree\n");
        assert_eq!(slice_lines(text, None, None), text);
    }

    #[test]
    fn unwrap_read_text_handles_raw_json_legacy_line_numbers_and_plain_text() {
        let raw_json = json!({
            "ok": true,
            "kind": "text",
            "raw": true,
            "content": "L1: literal text\nsecond\n"
        })
        .to_string();
        assert_eq!(unwrap_read_text(&raw_json), "L1: literal text\nsecond\n");

        let legacy_json = format!(
            "{}\n\n[Related tests: tests/foo.rs]",
            json!({
                "ok": true,
                "kind": "text",
                "content": "L1: alpha\nL2: \nL3: gamma\n"
            })
        );
        assert_eq!(unwrap_read_text(&legacy_json), "alpha\n\ngamma\n");

        assert_eq!(unwrap_read_text("plain text file"), "plain text file");
    }

    #[test]
    fn unwrap_bash_output_preserves_nonzero_exit_code_and_rejects_policy_error() {
        let nonzero = ToolCallOutput {
            ok: false,
            text: json!({
                "ok": false,
                "exit_code": 2,
                "stdout": "out\n",
                "stderr": "err\n"
            })
            .to_string(),
        };
        let (text, trunc, code) = unwrap_bash_output(nonzero, None).unwrap();
        assert_eq!(code, 2);
        assert!(!trunc);
        assert_eq!(text, "out\nerr\n");

        let denied = ToolCallOutput {
            ok: false,
            text: json!({
                "ok": false,
                "error": "bash denied: session is in read-only mode"
            })
            .to_string(),
        };
        assert!(unwrap_bash_output(denied, None).is_err());
    }
}
