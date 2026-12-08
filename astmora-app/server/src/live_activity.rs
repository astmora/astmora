use serde_json::Value;

const SENSITIVE_KEY_FRAGMENTS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "authorization",
    "cookie",
    "private_key",
    "credential",
];

/// Normalizes a raw tool name for display (trims outer whitespace).
pub fn clean_tool_name(raw: &str) -> String {
    raw.trim().to_owned()
}

/// Extracts the normalized base tool name for classification (lowercase, stripped of
/// `system_`, `default_api:`, and `mcp__<server>__` prefixes).
fn normalized_tool_key(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    if let Some(rest) = s.strip_prefix("default_api:") {
        s = rest.to_owned();
    }
    if let Some(rest) = s.strip_prefix("mcp__") {
        if let Some((_, tool)) = rest.split_once("__") {
            s = tool.to_owned();
        }
    }
    if let Some(rest) = s.strip_prefix("system_") {
        s = rest.to_owned();
    }
    s
}

/// Returns true when the tool is primarily a search/lookup/discovery operation.
pub fn is_search_tool(raw_name: &str) -> bool {
    let key = normalized_tool_key(raw_name);
    if key.is_empty() {
        return false;
    }
    if key.contains("replace") {
        return false;
    }
    matches!(
        key.as_str(),
        "web_search"
            | "search_web"
            | "search"
            | "grep"
            | "grep_search"
            | "ripgrep"
            | "rg"
            | "glob"
            | "find"
            | "find_files"
            | "find_by_name"
            | "file_search"
            | "code_search"
            | "knowledge_search"
            | "memory_search"
            | "semantic_search"
            | "symbol_search"
            | "search_files"
            | "list_files"
    ) || key.contains("search")
        || key.contains("grep")
        || key.contains("glob")
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    SENSITIVE_KEY_FRAGMENTS
        .iter()
        .any(|frag| lower.contains(frag))
}

fn redact_value(val: &Value, depth: u8) -> Value {
    if depth >= 4 {
        return val.clone();
    }
    match val {
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                if is_sensitive_key(k) {
                    out.insert(k.clone(), Value::String("***".to_owned()));
                } else {
                    out.insert(k.clone(), redact_value(v, depth + 1));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .take(16)
                .map(|item| redact_value(item, depth + 1))
                .collect(),
        ),
        _ => val.clone(),
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::new();
    for (idx, ch) in text.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

/// Formats a compact single-line `tool_name {"key":"value"}` preview with sensitive keys redacted.
pub fn format_live_tool_preview(name: &str, arguments: &Value, max_chars: usize) -> String {
    let tool = clean_tool_name(name);
    if tool.is_empty() {
        return String::new();
    }
    let redacted = redact_value(arguments, 0);
    let args_str = match &redacted {
        Value::Null => String::new(),
        Value::Object(map) if map.is_empty() => String::new(),
        Value::String(s) if s.trim().is_empty() => String::new(),
        other => serde_json::to_string(other).unwrap_or_default(),
    };
    let combined = if args_str.is_empty() {
        tool
    } else {
        let single_line: String = args_str
            .chars()
            .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
            .collect();
        format!("{tool} {single_line}")
    };
    truncate_chars(&combined, max_chars)
}

/// Formats the live progress headline matching the search/tool breakdown.
pub fn format_live_tool_counts(search_count: u32, tool_count: u32) -> Option<String> {
    match (search_count, tool_count) {
        (s, t) if s > 0 && t > 0 => Some(format!("正在进行 {s} 次搜索 和 正在使用 {t} 个工具")),
        (s, 0) if s > 0 => Some(format!("正在进行 {s} 次搜索")),
        (0, t) if t > 0 => Some(format!("正在使用 {t} 个工具")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn classifies_search_and_non_search_tools() {
        assert!(is_search_tool("web_search"));
        assert!(is_search_tool("system_grep"));
        assert!(is_search_tool("glob"));
        assert!(is_search_tool("knowledge_search"));
        assert!(is_search_tool("mcp__docs__code_search"));
        assert!(!is_search_tool("read_file"));
        assert!(!is_search_tool("bash"));
        assert!(!is_search_tool("search_and_replace"));
    }

    #[test]
    fn formats_preview_with_redaction_and_utf8_truncation() {
        let preview = format_live_tool_preview(
            "read_file",
            &json!({"target_file": "D:\\work\\code\\中文路径\\app.rs", "api_key": "sk-secret"}),
            64,
        );
        assert!(preview.starts_with("read_file "));
        assert!(!preview.contains("sk-secret"));
        assert!(preview.contains("***") || preview.ends_with('…'));

        assert_eq!(format_live_tool_preview("bash", &json!({}), 64), "bash");
    }

    #[test]
    fn formats_count_headlines() {
        assert_eq!(
            format_live_tool_counts(6, 9).as_deref(),
            Some("正在进行 6 次搜索 和 正在使用 9 个工具")
        );
        assert_eq!(
            format_live_tool_counts(3, 0).as_deref(),
            Some("正在进行 3 次搜索")
        );
        assert_eq!(
            format_live_tool_counts(0, 4).as_deref(),
            Some("正在使用 4 个工具")
        );
        assert_eq!(format_live_tool_counts(0, 0), None);
    }
}
