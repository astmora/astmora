//! Workspace tools for a registered CLI directory.
//! Receipts match the server's local file and terminal tools. `fs.*` stays separate.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use regex::RegexBuilder;
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

const READ_CAP: usize = 128 * 1024;
const SEARCH_FILE_CAP: u64 = 1024 * 1024;
const MAX_LIST_LIMIT: usize = 2_000;
const MAX_GLOB_WALK: usize = 20_000;
const DEFAULT_SEARCH_LIMIT: usize = 80;
const MAX_SEARCH_MATCHES: usize = 200;
const MAX_SEARCH_FILES: usize = 5_000;
const DEFAULT_TIMEOUT_SECS: u64 = 60;
const MAX_TIMEOUT_SECS: u64 = 300;
const STREAM_CAP: usize = 32_000;
const SKIP_WALK_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".data",
    "__pycache__",
    ".venv",
    "venv",
    ".next",
];

pub async fn exec(root: &Path, arguments: &Value) -> Result<Value, String> {
    exec_with_scope(root, false, arguments).await
}

pub async fn exec_with_scope(
    root: &Path,
    full_disk: bool,
    arguments: &Value,
) -> Result<Value, String> {
    let name = required_str(arguments, "name")?;
    let inner = arguments
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if name == "batch" {
        return batch_with_scope(root, full_disk, &inner).await;
    }
    let text = run_named(root, full_disk, name, &inner).await?;
    Ok(json!({ "text": text }))
}

/// The ready nodes of one `system_run` wave. They start together, same as local.
async fn batch_with_scope(
    root: &Path,
    full_disk: bool,
    arguments: &Value,
) -> Result<Value, String> {
    let Some(calls) = arguments.get("calls").and_then(Value::as_array) else {
        return Err("batch 要带 calls。".into());
    };
    if calls.is_empty() {
        return Err("calls 是空的。".into());
    }
    let mut jobs = Vec::with_capacity(calls.len());
    for call in calls {
        let name = required_str(call, "name")?.to_owned();
        let inner = call.get("arguments").cloned().unwrap_or_else(|| json!({}));
        let root = root.to_path_buf();
        jobs.push(async move { run_named(&root, full_disk, &name, &inner).await });
    }
    let finished = futures::future::join_all(jobs).await;
    let results = finished
        .into_iter()
        .map(|item| match item {
            Ok(text) => json!({"text": text}),
            Err(error) => json!({"error": error}),
        })
        .collect::<Vec<_>>();
    Ok(json!({"results": results}))
}

async fn run_named(
    root: &Path,
    full_disk: bool,
    name: &str,
    arguments: &Value,
) -> Result<String, String> {
    if matches!(name, "bash" | "shell" | "system_terminal") {
        return terminal(root, full_disk, arguments).await;
    }
    let root = root.to_path_buf();
    let name = name.to_owned();
    let arguments = arguments.clone();
    tokio::task::spawn_blocking(move || match name.as_str() {
        "read" | "read_temp" | "system_read_file" | "system_read_temp" => {
            read_file(&root, full_disk, &arguments)
        }
        "list" | "glob" | "system_list_files" => list_files(&root, full_disk, &arguments),
        "search" | "grep" | "system_search_files" => search_files(&root, full_disk, &arguments),
        "edit" | "system_edit_file" => edit_file(&root, full_disk, &arguments),
        "apply_patch" => apply_patch_tool(&root, full_disk, &arguments),
        "write" | "system_write_file" => write_file(&root, full_disk, &arguments),
        other => Err(format!("unknown tool: {other}")),
    })
    .await
    .map_err(|error| error.to_string())?
}

fn read_file(root: &Path, full_disk: bool, arguments: &Value) -> Result<String, String> {
    let full = resolve_with_scope(root, full_disk, required_str(arguments, "path")?)?;
    let metadata = fs::metadata(&full).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("path is not a file".into());
    }
    if is_binary(&full)? {
        return Ok(format!(
            "{} is binary, {} bytes",
            display_with_scope(root, full_disk, &full),
            metadata.len()
        ));
    }
    let start_line = optional_usize(arguments, "start_line")?
        .or(optional_usize(arguments, "offset")?)
        .map(|n| n.max(1));
    let end_line = optional_usize(arguments, "end_line")?;
    let limit = optional_usize(arguments, "limit")?;
    if start_line.is_some() || end_line.is_some() || limit.is_some() {
        if metadata.len() > (READ_CAP as u64) * 8 {
            let bytes = read_prefix(&full, READ_CAP)?;
            let text = decode_prefix_text(&bytes);
            return Ok(format!(
                "[truncated, file is {} bytes]\n{text}",
                metadata.len()
            ));
        }
        let text = read_text_file(&full)?;
        let lines: Vec<&str> = text.lines().collect();
        let start = start_line.unwrap_or(1).max(1);
        let end = end_line
            .or_else(|| limit.map(|l| start.saturating_add(l.saturating_sub(1))))
            .unwrap_or(lines.len())
            .min(lines.len());
        if start > lines.len() || end < start {
            return Ok(String::new());
        }
        return Ok(lines[start - 1..end].join("\n"));
    }
    if metadata.len() > READ_CAP as u64 {
        let bytes = read_prefix(&full, READ_CAP)?;
        let text = decode_prefix_text(&bytes);
        return Ok(format!(
            "[truncated, file is {} bytes]\n{text}",
            metadata.len()
        ));
    }
    read_text_file(&full)
}

fn read_text_file(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    match String::from_utf8(bytes) {
        Ok(utf8) => Ok(utf8),
        Err(err) => {
            #[cfg(windows)]
            {
                Ok(decode_shell_output(err.as_bytes()))
            }
            #[cfg(not(windows))]
            {
                Err(err.to_string())
            }
        }
    }
}

fn decode_prefix_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(e) if e.error_len().is_none() && e.valid_up_to() > 0 => {
            String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned()
        }
        Err(_) => decode_shell_output(bytes),
    }
}

fn is_skipped_walk_dir(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| SKIP_WALK_DIRS.contains(&name))
}

fn list_files(root: &Path, full_disk: bool, arguments: &Value) -> Result<String, String> {
    let user_path = optional_str(arguments, "path")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(".");
    let pattern = optional_str(arguments, "pattern")?
        .map(str::trim)
        .filter(|s| !s.is_empty());
    #[cfg(windows)]
    if full_disk && pattern.is_none() && crate::hands::is_root_list_request(user_path) {
        let drives = crate::hands::windows_drive_entries();
        if drives.is_empty() {
            return Ok("(empty)".into());
        }
        let text = drives
            .into_iter()
            .filter_map(|v| v.get("name").and_then(Value::as_str).map(str::to_owned))
            .map(|name| format!("{name}\tdir\t0"))
            .collect::<Vec<_>>()
            .join("\n");
        return Ok(text);
    }
    let recursive = optional_bool(arguments, "recursive")?.unwrap_or(pattern.is_some());
    let limit = optional_usize(arguments, "limit")?
        .unwrap_or(200)
        .clamp(1, MAX_LIST_LIMIT);
    let start = resolve_with_scope(root, full_disk, user_path)?;
    if !start.is_dir() {
        return Err("path is not a directory".into());
    }
    let norm_pattern = pattern.map(|p| p.replace('\\', "/"));
    let norm_pat = norm_pattern
        .as_deref()
        .map(|p| p.trim_start_matches("./"));
    let mut rows = Vec::new();
    let mut pending = vec![start.clone()];
    let mut visited = 0usize;
    let mut hit_cap = false;
    while let Some(dir) = pending.pop() {
        let mut children = Vec::new();
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            visited += 1;
            if visited > MAX_GLOB_WALK {
                hit_cap = true;
                break;
            }
            let raw_entry_path = entry.path();
            if entry.file_name() == ".git"
                || ((recursive || norm_pat.is_some()) && is_skipped_walk_dir(&raw_entry_path))
            {
                continue;
            }
            let Some(path) = contained_with_scope(root, full_disk, &raw_entry_path) else {
                continue;
            };
            let Some(kind) = entry_kind(&path) else {
                continue;
            };
            if kind == "dir" && recursive {
                children.push(path.clone());
            }
            if let Some(pat) = norm_pat {
                if kind != "file" {
                    continue;
                }
                let rel = path
                    .strip_prefix(&start)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if !glob_matches_platform(pat, &rel)
                    && (pat.contains('/') || !glob_matches_platform(pat, fname))
                {
                    continue;
                }
            }
            let bytes = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
            rows.push((
                display_with_scope(if full_disk { &start } else { root }, full_disk, &path),
                kind.to_owned(),
                bytes,
            ));
            if rows.len() >= MAX_LIST_LIMIT {
                hit_cap = true;
                break;
            }
        }
        if hit_cap {
            break;
        }
        children.sort();
        pending.extend(children.into_iter().rev());
    }
    rows.sort();
    let limited = hit_cap || rows.len() > limit;
    rows.truncate(limit);
    if rows.is_empty() {
        return Ok("(empty)".into());
    }
    let mut text = rows
        .iter()
        .map(|(path, kind, bytes)| format!("{path}\t{kind}\t{bytes}"))
        .collect::<Vec<_>>()
        .join("\n");
    if limited {
        text.push_str(&format!("\n[limit {limit} reached]"));
    }
    Ok(text)
}

fn search_files(root: &Path, full_disk: bool, arguments: &Value) -> Result<String, String> {
    let pattern = required_str(arguments, "pattern")?;
    if pattern.is_empty() {
        return Err("pattern is empty".into());
    }
    let glob_filter = optional_str(arguments, "glob")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|g| g.replace('\\', "/"));
    let norm_glob = glob_filter
        .as_deref()
        .map(|g| g.trim_start_matches("./"));
    let context_lines = optional_usize(arguments, "context_lines")?
        .unwrap_or(0)
        .min(5);
    let fixed_strings = optional_bool(arguments, "fixed_strings")?.unwrap_or(false);
    let case_insensitive = optional_bool(arguments, "case_insensitive")?.unwrap_or(false);
    let limit = optional_usize(arguments, "limit")?
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_MATCHES);
    let expr = if fixed_strings {
        regex::escape(pattern)
    } else {
        pattern.to_owned()
    };
    let regex = RegexBuilder::new(&expr)
        .case_insensitive(case_insensitive)
        .build()
        .map_err(|error| format!("invalid pattern: {error}"))?;
    let user_path = optional_str(arguments, "path")?
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(".");
    let start = resolve_with_scope(root, full_disk, user_path)?;
    let mut matches = Vec::new();
    let mut visited = 0usize;
    let mut stopped = false;
    let mut files = Vec::new();
    collect_files(root, full_disk, &start, &mut files, &mut visited, &mut stopped);
    for file in files {
        if matches.len() >= limit {
            stopped = true;
            break;
        }
        if let Some(g) = norm_glob {
            let rel = file
                .strip_prefix(&start)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            let fname = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !glob_matches_platform(g, &rel) && (g.contains('/') || !glob_matches_platform(g, fname))
            {
                continue;
            }
        }
        let Ok(metadata) = fs::metadata(&file) else {
            continue;
        };
        if metadata.len() > SEARCH_FILE_CAP || is_binary(&file).unwrap_or(true) {
            continue;
        }
        let Ok(text) = read_text_file(&file) else {
            continue;
        };
        let display_path = display_with_scope(root, full_disk, &file);
        if context_lines == 0 {
            for (number, line) in text.lines().enumerate() {
                if regex.is_match(line) {
                    let shown = clip_search_line(line);
                    matches.push(format!("{display_path}:{}: {shown}", number + 1));
                    if matches.len() >= limit {
                        stopped = true;
                        break;
                    }
                }
            }
        } else {
            let lines: Vec<&str> = text.lines().collect();
            let matched_idxs: Vec<usize> = lines
                .iter()
                .enumerate()
                .filter_map(|(idx, line)| regex.is_match(line).then_some(idx))
                .collect();
            if matched_idxs.is_empty() {
                continue;
            }
            let mut matched_flags = vec![false; lines.len()];
            for &idx in &matched_idxs {
                matched_flags[idx] = true;
            }
            let mut next_unemitted = 0usize;
            for idx in matched_idxs {
                let win_start = idx.saturating_sub(context_lines).max(next_unemitted);
                let win_end = idx
                    .saturating_add(context_lines)
                    .min(lines.len().saturating_sub(1));
                for ln in win_start..=win_end {
                    let sep = if matched_flags[ln] { ':' } else { '-' };
                    let shown = clip_search_line(lines[ln]);
                    matches.push(format!("{display_path}{sep}{}{sep} {shown}", ln + 1));
                    if matches.len() >= limit {
                        stopped = true;
                        break;
                    }
                }
                next_unemitted = win_end + 1;
                if stopped {
                    break;
                }
            }
        }
    }
    if matches.is_empty() {
        return Ok("(no matches)".into());
    }
    let mut text = matches.join("\n");
    if stopped {
        text.push_str(&format!(
            "\n[{limit} matches or {visited} files, search stopped]"
        ));
    }
    Ok(text)
}

fn clip_search_line(line: &str) -> String {
    if line.chars().count() > 500 {
        format!("{}…", line.chars().take(500).collect::<String>())
    } else {
        line.to_owned()
    }
}

fn glob_matches_platform(pattern: &str, text: &str) -> bool {
    if cfg!(windows) {
        glob_matches(&pattern.to_lowercase(), &text.to_lowercase())
    } else {
        glob_matches(pattern, text)
    }
}

fn glob_matches(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (m, n) = (p.len(), t.len());
    let mut dp = vec![vec![false; n + 1]; m + 1];
    dp[0][0] = true;
    let mut i = 1;
    while i <= m {
        if i < m && p[i - 1] == '*' && p[i] == '*' {
            dp[i][0] = dp[i - 1][0];
            dp[i + 1][0] = dp[i - 1][0];
            if i + 2 <= m && p[i + 1] == '/' {
                dp[i + 2][0] = dp[i - 1][0];
            }
            i += 2;
        } else if p[i - 1] == '*' {
            dp[i][0] = dp[i - 1][0];
            i += 1;
        } else {
            break;
        }
    }
    for pi in 1..=m {
        let is_double_star = pi >= 2 && p[pi - 2] == '*' && p[pi - 1] == '*';
        for ti in 1..=n {
            if is_double_star {
                dp[pi][ti] = dp[pi - 2][ti] || dp[pi][ti - 1];
            } else if p[pi - 1] == '*' {
                if pi < m && p[pi] == '*' {
                    dp[pi][ti] = dp[pi - 1][ti];
                } else {
                    dp[pi][ti] = dp[pi - 1][ti] || (t[ti - 1] != '/' && dp[pi][ti - 1]);
                }
            } else if p[pi - 1] == '?' {
                dp[pi][ti] = t[ti - 1] != '/' && dp[pi - 1][ti - 1];
            } else {
                dp[pi][ti] = p[pi - 1] == t[ti - 1] && dp[pi - 1][ti - 1];
            }
        }
        if p[pi - 1] == '/' && pi >= 3 && p[pi - 3] == '*' && p[pi - 2] == '*' {
            let (prev_rows, curr_rows) = dp.split_at_mut(pi);
            for (dst, &src) in curr_rows[0].iter_mut().zip(&prev_rows[pi - 3]) {
                if src {
                    *dst = true;
                }
            }
        }
    }
    dp[m][n]
}

fn edit_file(root: &Path, full_disk: bool, arguments: &Value) -> Result<String, String> {
    let full = resolve_with_scope(root, full_disk, required_str(arguments, "path")?)?;
    if protected(&full) {
        return Err(protected_message());
    }
    check_skill_bundle_write(&display_with_scope(root, full_disk, &full))?;
    let old = required_str_any(arguments, &["old_text", "oldText", "old_string"])?;
    let new = required_str_any(arguments, &["new_text", "newText", "new_string"])?;
    let replace_all = optional_bool(arguments, "replace_all")?.unwrap_or(false);
    if old.is_empty() {
        return Err("old_text is empty".into());
    }
    let text = fs::read_to_string(&full).map_err(|error| error.to_string())?;
    let exact_count = text.matches(old).count();
    let (eff_old, eff_new, match_count) = if exact_count > 0 {
        (old.to_owned(), new.to_owned(), exact_count)
    } else if text.contains("\r\n") {
        let crlf_old = old.replace("\r\n", "\n").replace('\n', "\r\n");
        let crlf_count = text.matches(&crlf_old).count();
        if crlf_count > 0 {
            let crlf_new = new.replace("\r\n", "\n").replace('\n', "\r\n");
            (crlf_old, crlf_new, crlf_count)
        } else {
            (old.to_owned(), new.to_owned(), 0)
        }
    } else {
        (old.to_owned(), new.to_owned(), 0)
    };
    if replace_all {
        if match_count == 0 {
            return Err("old_text matched 0 times".into());
        }
    } else if match_count != 1 {
        return Err(format!("old_text matched {match_count} times"));
    }
    let updated = if replace_all {
        text.replace(&eff_old, &eff_new)
    } else {
        text.replacen(&eff_old, &eff_new, 1)
    };
    fs::write(&full, &updated).map_err(|error| error.to_string())?;
    Ok(format!("updated {}", display_with_scope(root, full_disk, &full)))
}

#[derive(Debug)]
enum NodePatchOp {
    AddFile {
        path: String,
        content: String,
    },
    DeleteFile {
        path: String,
    },
    UpdateFile {
        path: String,
        move_to: Option<String>,
        hunks: Vec<NodePatchHunk>,
    },
}

#[derive(Debug)]
struct NodePatchHunk {
    change_context: Option<String>,
    old_lines: Vec<String>,
    new_lines: Vec<String>,
}

fn normalize_patch_input(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        if let Some(first_nl) = rest.find('\n') {
            let body = &rest[first_nl + 1..];
            if let Some(stripped) = body.strip_suffix("```") {
                return stripped.trim().to_owned();
            }
        }
    }
    trimmed.to_owned()
}

fn parse_patch_ops(raw: &str) -> Result<Vec<NodePatchOp>, String> {
    let text = normalize_patch_input(raw);
    if text.is_empty() {
        return Err("patch cannot be empty".into());
    }
    let lines: Vec<&str> = text.lines().collect();
    let begin = lines
        .iter()
        .position(|l| l.trim() == "*** Begin Patch")
        .ok_or_else(|| "invalid patch: missing `*** Begin Patch`".to_owned())?;
    let end = lines
        .iter()
        .rposition(|l| l.trim() == "*** End Patch")
        .ok_or_else(|| "invalid patch: missing `*** End Patch`".to_owned())?;
    if end <= begin {
        return Err("invalid patch: `*** End Patch` appears before `*** Begin Patch`".into());
    }
    let body = &lines[begin + 1..end];
    let mut ops = Vec::new();
    let mut i = 0usize;
    while i < body.len() {
        let header = body[i].trim();
        if header.is_empty() {
            i += 1;
            continue;
        }
        if let Some(path) = header.strip_prefix("*** Add File:") {
            let path = path.trim().to_owned();
            if path.is_empty() {
                return Err("invalid patch: empty Add File path".into());
            }
            i += 1;
            let mut added_lines = Vec::new();
            while i < body.len() && !body[i].trim_start().starts_with("*** ") {
                let line = body[i];
                let content_line = line.strip_prefix('+').ok_or_else(|| {
                    format!("invalid Add File line in patch (expected `+`): {line}")
                })?;
                added_lines.push(content_line.to_owned());
                i += 1;
            }
            let mut content = added_lines.join("\n");
            if !added_lines.is_empty() {
                content.push('\n');
            }
            ops.push(NodePatchOp::AddFile { path, content });
        } else if let Some(path) = header.strip_prefix("*** Delete File:") {
            let path = path.trim().to_owned();
            if path.is_empty() {
                return Err("invalid patch: empty Delete File path".into());
            }
            i += 1;
            ops.push(NodePatchOp::DeleteFile { path });
        } else if let Some(path) = header.strip_prefix("*** Update File:") {
            let path = path.trim().to_owned();
            if path.is_empty() {
                return Err("invalid patch: empty Update File path".into());
            }
            i += 1;
            let mut move_to = None;
            if i < body.len() {
                if let Some(dest) = body[i].trim().strip_prefix("*** Move to:") {
                    let dest = dest.trim().to_owned();
                    if dest.is_empty() {
                        return Err("invalid patch: empty Move to path".into());
                    }
                    move_to = Some(dest);
                    i += 1;
                }
            }
            let mut hunks = Vec::new();
            while i < body.len() {
                let cur = body[i];
                let trimmed_cur = cur.trim();
                if trimmed_cur == "*** End of File" {
                    i += 1;
                    continue;
                }
                if trimmed_cur.starts_with("*** Add File:")
                    || trimmed_cur.starts_with("*** Delete File:")
                    || trimmed_cur.starts_with("*** Update File:")
                {
                    break;
                }
                if let Some(after_at) = cur.strip_prefix("@@") {
                    let ctx = after_at.trim();
                    let change_context = (!ctx.is_empty()).then(|| ctx.to_owned());
                    i += 1;
                    let mut old_lines = Vec::new();
                    let mut new_lines = Vec::new();
                    while i < body.len() {
                        let hl = body[i];
                        let trimmed_hl = hl.trim();
                        if trimmed_hl == "*** End of File" {
                            i += 1;
                            continue;
                        }
                        if hl.starts_with("@@")
                            || trimmed_hl.starts_with("*** Add File:")
                            || trimmed_hl.starts_with("*** Delete File:")
                            || trimmed_hl.starts_with("*** Update File:")
                        {
                            break;
                        }
                        if let Some(rest) = hl.strip_prefix(' ') {
                            old_lines.push(rest.to_owned());
                            new_lines.push(rest.to_owned());
                        } else if let Some(rest) = hl.strip_prefix('-') {
                            old_lines.push(rest.to_owned());
                        } else if let Some(rest) = hl.strip_prefix('+') {
                            new_lines.push(rest.to_owned());
                        } else if hl.is_empty() {
                            old_lines.push(String::new());
                            new_lines.push(String::new());
                        } else {
                            return Err(format!("invalid hunk line in patch: {hl}"));
                        }
                        i += 1;
                    }
                    hunks.push(NodePatchHunk {
                        change_context,
                        old_lines,
                        new_lines,
                    });
                } else {
                    return Err(format!("unexpected line in Update File block: {cur}"));
                }
            }
            if hunks.is_empty() && move_to.is_none() {
                return Err(format!("Update File `{path}` has no hunks"));
            }
            ops.push(NodePatchOp::UpdateFile {
                path,
                move_to,
                hunks,
            });
        } else {
            return Err(format!("unexpected patch directive: {header}"));
        }
    }
    if ops.is_empty() {
        return Err("patch contains zero file operations".into());
    }
    Ok(ops)
}

fn apply_patch_hunks_to_text(
    display_path: &str,
    existing: &str,
    hunks: &[NodePatchHunk],
) -> Result<String, String> {
    let uses_crlf = existing.contains("\r\n");
    let norm = existing.replace("\r\n", "\n").replace('\r', "\n");
    let had_trailing_nl = norm.ends_with('\n');
    let trimmed = norm.strip_suffix('\n').unwrap_or(&norm);
    let mut lines: Vec<String> = if trimmed.is_empty() {
        Vec::new()
    } else {
        trimmed.split('\n').map(str::to_owned).collect()
    };

    for hunk in hunks {
        if hunk.old_lines.is_empty() {
            if let Some(ctx) = &hunk.change_context {
                let ctx_hits: Vec<usize> = lines
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, l)| (l.trim() == ctx || l.contains(ctx)).then_some(idx))
                    .collect();
                if ctx_hits.len() == 1 {
                    let insert_at = ctx_hits[0] + 1;
                    lines.splice(insert_at..insert_at, hunk.new_lines.clone());
                } else {
                    lines.extend(hunk.new_lines.clone());
                }
            } else {
                lines.extend(hunk.new_lines.clone());
            }
            continue;
        }

        let pat_len = hunk.old_lines.len();
        let mut candidates: Vec<usize> = Vec::new();
        if pat_len <= lines.len() {
            for pos in 0..=lines.len() - pat_len {
                if lines[pos..pos + pat_len] == hunk.old_lines[..] {
                    candidates.push(pos);
                }
            }
        }
        if candidates.len() > 1 {
            if let Some(ctx) = &hunk.change_context {
                if let Some(ctx_pos) = lines
                    .iter()
                    .position(|l| l.trim() == ctx || l.contains(ctx))
                {
                    let narrowed: Vec<usize> = candidates
                        .iter()
                        .copied()
                        .filter(|pos| *pos >= ctx_pos)
                        .collect();
                    if !narrowed.is_empty() {
                        candidates = narrowed;
                    }
                }
            }
        }
        if candidates.len() != 1 {
            return Err(format!(
                "apply_patch hunk in `{display_path}` matched {} locations (expected 1)",
                candidates.len()
            ));
        }
        let at = candidates[0];
        lines.splice(at..at + pat_len, hunk.new_lines.clone());
    }

    let mut out = lines.join("\n");
    if !out.is_empty() && (had_trailing_nl || existing.is_empty()) {
        out.push('\n');
    }
    if uses_crlf {
        out = out.replace('\n', "\r\n");
    }
    Ok(out)
}

fn apply_patch_tool(root: &Path, full_disk: bool, arguments: &Value) -> Result<String, String> {
    let raw = required_str_any(arguments, &["patch", "input"])?;
    let patch_base = match optional_str(arguments, "cwd")? {
        Some(dir) if !dir.trim().is_empty() => {
            let resolved = resolve_with_scope(root, full_disk, dir.trim())?;
            if !resolved.is_dir() {
                return Err(format!(
                    "cwd is not a directory: {}",
                    display_with_scope(root, full_disk, &resolved)
                ));
            }
            resolved
        }
        _ => root.to_path_buf(),
    };
    let ops = parse_patch_ops(raw)?;

    let mut writes: Vec<(PathBuf, String)> = Vec::new();
    let mut deletes: Vec<PathBuf> = Vec::new();
    let mut added = Vec::new();
    let mut updated = Vec::new();
    let mut deleted = Vec::new();
    let mut moved = Vec::new();
    let mut hunks_applied = 0usize;

    for op in &ops {
        match op {
            NodePatchOp::AddFile { path, content } => {
                let full = resolve_with_scope(&patch_base, full_disk, path)?;
                if protected(&full) {
                    return Err(protected_message());
                }
                let shown = display_with_scope(root, full_disk, &full);
                check_skill_bundle_write(&shown)?;
                if full.exists() {
                    return Err(format!("Add File target already exists: {shown}"));
                }
                writes.push((full, content.clone()));
                added.push(shown);
            }
            NodePatchOp::DeleteFile { path } => {
                let full = resolve_with_scope(&patch_base, full_disk, path)?;
                if protected(&full) {
                    return Err(protected_message());
                }
                let shown = display_with_scope(root, full_disk, &full);
                check_skill_bundle_write(&shown)?;
                if !full.is_file() {
                    return Err(format!("Delete File target not found: {shown}"));
                }
                deletes.push(full);
                deleted.push(shown);
            }
            NodePatchOp::UpdateFile {
                path,
                move_to,
                hunks,
            } => {
                let src = resolve_with_scope(&patch_base, full_disk, path)?;
                if protected(&src) {
                    return Err(protected_message());
                }
                let shown_src = display_with_scope(root, full_disk, &src);
                check_skill_bundle_write(&shown_src)?;
                let existing = fs::read_to_string(&src)
                    .map_err(|err| format!("cannot read `{shown_src}` for update: {err}"))?;
                let next_content = if hunks.is_empty() {
                    existing
                } else {
                    hunks_applied += hunks.len();
                    apply_patch_hunks_to_text(&shown_src, &existing, hunks)?
                };
                if let Some(dest_raw) = move_to {
                    let dest = resolve_with_scope(&patch_base, full_disk, dest_raw)?;
                    if protected(&dest) {
                        return Err(protected_message());
                    }
                    let shown_dest = display_with_scope(root, full_disk, &dest);
                    check_skill_bundle_write(&shown_dest)?;
                    writes.push((dest.clone(), next_content));
                    if dest != src {
                        deletes.push(src);
                    }
                    moved.push(json!({ "from": shown_src, "to": shown_dest }));
                } else {
                    writes.push((src, next_content));
                    updated.push(shown_src);
                }
            }
        }
    }

    for (path, content) in writes {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        fs::write(&path, content).map_err(|err| err.to_string())?;
    }
    for path in deletes {
        if path.exists() {
            fs::remove_file(&path).map_err(|err| err.to_string())?;
        }
    }

    let files_changed = added.len() + updated.len() + deleted.len() + moved.len();
    Ok(json!({
        "ok": true,
        "files_changed": files_changed,
        "hunks_applied": hunks_applied,
        "added": added,
        "updated": updated,
        "moved": moved,
        "deleted": deleted,
    })
    .to_string())
}

fn write_file(root: &Path, full_disk: bool, arguments: &Value) -> Result<String, String> {
    let full = resolve_with_scope(root, full_disk, required_str(arguments, "path")?)?;
    let content = required_str(arguments, "content")?;
    if protected(&full) {
        return Err(protected_message());
    }
    check_skill_bundle_write(&display_with_scope(root, full_disk, &full))?;
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    fs::write(&full, content).map_err(|error| error.to_string())?;
    Ok(format!(
        "wrote {} ({} bytes)",
        display_with_scope(root, full_disk, &full),
        content.len()
    ))
}

#[derive(Debug, Default)]
struct ShellEnv {
    path: String,
    program_files: String,
    program_files_x86: String,
    local_app_data: String,
}

#[derive(Debug, PartialEq, Eq)]
struct ShellSpec {
    program: String,
    args: Vec<&'static str>,
}

/// Non-Windows stays `sh -c`, the same invocation as the server.
/// Windows uses the bash shipped with Git for Windows, which is what GitHub
/// Actions runs for `shell: bash`. `-eo pipefail` is left off so a failed pipe
/// still matches the server's `sh -c`.
fn select_shell(
    windows: bool,
    env: &ShellEnv,
    exists: &dyn Fn(&str) -> bool,
) -> Result<ShellSpec, String> {
    if !windows {
        return Ok(ShellSpec {
            program: "sh".into(),
            args: vec!["-c"],
        });
    }
    if let Some(program) = find_windows_shell(env, exists, &["bash.exe", "bash"]) {
        return Ok(ShellSpec {
            program,
            args: vec!["--noprofile", "--norc", "-c"],
        });
    }
    if let Some(program) = find_windows_shell(env, exists, &["sh.exe", "sh"]) {
        return Ok(ShellSpec {
            program,
            args: vec!["-c"],
        });
    }
    Err(
        "Windows 上没有 Git Bash。system_terminal 仍是同一条 shell，不改写成 PowerShell 或 cmd。"
            .into(),
    )
}

fn find_windows_shell(
    env: &ShellEnv,
    exists: &dyn Fn(&str) -> bool,
    names: &[&str],
) -> Option<String> {
    for root in git_roots(env) {
        for sub in ["bin", "usr\\bin"] {
            for name in names {
                let candidate = format!("{root}\\{sub}\\{name}");
                if exists(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    for dir in env.path.split(';') {
        let dir = dir.trim().trim_end_matches(['\\', '/']);
        if dir.is_empty() || is_windows_system_dir(dir) {
            continue;
        }
        for name in names {
            let candidate = format!("{dir}\\{name}");
            if exists(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn git_roots(env: &ShellEnv) -> Vec<String> {
    let mut roots = Vec::new();
    for base in [&env.program_files, &env.program_files_x86] {
        push_git_root(&mut roots, base, "Git");
    }
    push_git_root(&mut roots, &env.local_app_data, "Programs\\Git");
    roots
}

fn push_git_root(roots: &mut Vec<String>, base: &str, rest: &str) {
    let base = base.trim().trim_end_matches(['\\', '/']);
    if !base.is_empty() {
        roots.push(format!("{base}\\{rest}"));
    }
}

fn is_windows_system_dir(dir: &str) -> bool {
    let name = dir.rsplit(['\\', '/']).next().unwrap_or(dir);
    matches!(
        name.to_ascii_lowercase().as_str(),
        "system32" | "syswow64" | "sysnative"
    )
}

fn host_shell() -> Result<ShellSpec, String> {
    #[cfg(windows)]
    {
        let env = ShellEnv {
            path: std::env::var("PATH").unwrap_or_default(),
            program_files: std::env::var("ProgramFiles").unwrap_or_default(),
            program_files_x86: std::env::var("ProgramFiles(x86)").unwrap_or_default(),
            local_app_data: std::env::var("LOCALAPPDATA").unwrap_or_default(),
        };
        select_shell(true, &env, &|path| Path::new(path).is_file())
    }
    #[cfg(not(windows))]
    {
        select_shell(false, &ShellEnv::default(), &|_| false)
    }
}

fn kill_process_tree(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

async fn terminal(root: &Path, full_disk: bool, arguments: &Value) -> Result<String, String> {
    let target_dir = match optional_str(arguments, "cwd")? {
        Some(raw) if !raw.trim().is_empty() => resolve_with_scope(root, full_disk, raw.trim())?,
        _ => root.to_path_buf(),
    };
    if !target_dir.is_dir() {
        return Err(format!(
            "root is not a directory: {}",
            display_with_scope(root, full_disk, &target_dir)
        ));
    }
    let command = required_str(arguments, "command")?;
    if command.trim().is_empty() {
        return Err("command is empty".into());
    }
    let timeout = timeout_secs(arguments)?;
    let shell = host_shell()?;
    let mut cmd = Command::new(&shell.program);
    cmd.args(shell.args).arg(command);
    cmd.current_dir(&target_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.env("PYTHONIOENCODING", "utf-8").env("PYTHONUTF8", "1");
    }
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(|error| error.to_string())?;
    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_task = tokio::spawn(read_capped(stdout));
    let stderr_task = tokio::spawn(read_capped(stderr));
    let waited = tokio::time::timeout(Duration::from_secs(timeout), child.wait()).await;
    let mut wait_error = None;
    let (timed_out, status) = match waited {
        Ok(Ok(status)) => (false, Some(status)),
        Ok(Err(error)) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            wait_error = Some(error);
            (false, None)
        }
        Err(_) => {
            if let Some(pid) = pid {
                kill_process_tree(pid);
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
            (true, None)
        }
    };
    let (stdout, stdout_cut) = stdout_task.await.unwrap_or_else(|_| (String::new(), false));
    let (stderr, stderr_cut) = stderr_task.await.unwrap_or_else(|_| (String::new(), false));
    let mut text = if timed_out {
        format!("timeout after {timeout}s")
    } else {
        format!(
            "exit: {}",
            status.and_then(|status| status.code()).unwrap_or(-1)
        )
    };
    text.push_str("\n--- stdout\n");
    text.push_str(&stdout);
    text.push_str("\n--- stderr\n");
    text.push_str(&stderr);
    if stdout_cut || stderr_cut {
        text.push_str("\n[output truncated]");
    }
    if let Some(error) = wait_error {
        return Err(error.to_string());
    }
    Ok(text)
}

fn timeout_secs(arguments: &Value) -> Result<u64, String> {
    let raw = arguments
        .get("timeout_seconds")
        .or_else(|| arguments.get("timeout"))
        .or_else(|| arguments.get("timeout_sec"));
    match raw {
        None | Some(Value::Null) => Ok(DEFAULT_TIMEOUT_SECS),
        Some(Value::Number(number)) => {
            let seconds = number
                .as_u64()
                .ok_or_else(|| "timeout must be an integer".to_owned())?;
            Ok(seconds.clamp(1, MAX_TIMEOUT_SECS))
        }
        _ => Err("timeout must be an integer".into()),
    }
}

async fn read_capped(pipe: Option<impl AsyncReadExt + Unpin>) -> (String, bool) {
    let Some(mut pipe) = pipe else {
        return (String::new(), false);
    };
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let mut truncated = false;
    loop {
        let read = match pipe.read(&mut tmp).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        if buf.len() < STREAM_CAP {
            let take = (STREAM_CAP - buf.len()).min(read);
            buf.extend_from_slice(&tmp[..take]);
            if take < read {
                truncated = true;
            }
        } else {
            truncated = true;
        }
    }
    (decode_shell_output(&buf), truncated)
}

#[cfg(windows)]
fn decode_windows_codepage(bytes: &[u8], codepage: u32, fail_on_invalid: bool) -> Option<String> {
    const MB_ERR_INVALID_CHARS: u32 = 0x0000_0008;
    #[link(name = "kernel32")]
    extern "system" {
        fn MultiByteToWideChar(
            code_page: u32,
            dw_flags: u32,
            lp_multi_byte_str: *const u8,
            cb_multi_byte: i32,
            lp_wide_char_str: *mut u16,
            cch_wide_char: i32,
        ) -> i32;
    }
    if bytes.is_empty() {
        return Some(String::new());
    }
    let len_i32 = i32::try_from(bytes.len()).ok()?;
    let flags = if fail_on_invalid {
        MB_ERR_INVALID_CHARS
    } else {
        0
    };
    unsafe {
        let needed = MultiByteToWideChar(
            codepage,
            flags,
            bytes.as_ptr(),
            len_i32,
            std::ptr::null_mut(),
            0,
        );
        if needed <= 0 {
            return None;
        }
        let mut wide = vec![0u16; needed as usize];
        let written = MultiByteToWideChar(
            codepage,
            flags,
            bytes.as_ptr(),
            len_i32,
            wide.as_mut_ptr(),
            needed,
        );
        if written <= 0 {
            return None;
        }
        wide.truncate(written as usize);
        Some(String::from_utf16_lossy(&wide))
    }
}

fn decode_shell_output(bytes: &[u8]) -> String {
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return utf8.to_owned();
    }
    #[cfg(windows)]
    {
        const CP_ACP: u32 = 0;
        const CP_OEMCP: u32 = 1;
        if let Some(decoded) = decode_windows_codepage(bytes, CP_OEMCP, true)
            .or_else(|| decode_windows_codepage(bytes, CP_ACP, true))
            .or_else(|| decode_windows_codepage(bytes, CP_OEMCP, false))
        {
            return decoded;
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn protected_message() -> String {
    "这个文件不能改。最高系统词，以及自省词和记忆账本，只能走专用工具。".into()
}

fn protected(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|item| item.to_str())
        .unwrap_or("");
    if name == "system_prompt.md"
        || name == "system_prompt.en.md"
        || name.starts_with(".artifact-leases.")
    {
        return true;
    }
    let text = path.to_string_lossy().replace('\\', "/");
    text.ends_with("prompt/self_reflection.md") || text.ends_with("memory/ledger.json")
}

fn check_skill_bundle_write(rel_path: &str) -> Result<(), String> {
    let norm = rel_path.trim().replace('\\', "/");
    let trimmed = norm.trim_start_matches("./").trim_start_matches('/');
    let after_skills = trimmed
        .strip_prefix("skills/")
        .or_else(|| trimmed.strip_prefix("capabilities/skills/"));
    let Some(after) = after_skills else {
        return Ok(());
    };
    if let Some((prefix, ref_tail)) = after.split_once("/references/") {
        if !prefix.is_empty()
            && !prefix.contains("/scripts/")
            && !prefix.contains("/assets/")
            && !prefix.contains("/references/")
        {
            let full_ref = format!("references/{ref_tail}");
            if !full_ref.starts_with("references/experiences/") {
                return Err(
                    "技能静态参考文档 references/ 受宿主保护；动态经验请写入 skills/<name>/references/experiences/<topic>.md 或 references/experiences/projects/<project>/<topic>.md。".into(),
                );
            }
            if !valid_experience_rel(&full_ref) {
                return Err(
                    "经验文档路径格式无效：仅允许 references/experiences/<topic>.md 或 references/experiences/projects/<project>/<topic>.md。".into(),
                );
            }
            return Ok(());
        }
    }
    Err(
        "技能定义 SKILL.md、scripts/ 与 assets/ 受宿主保护，普通文件工具只允许写入 skills/<name>/references/experiences/ 下的 .md 经验文档；修改技能本体请由智能中枢调用 skill_write。".into(),
    )
}

fn valid_experience_rel(rel: &str) -> bool {
    let norm = rel.trim().replace('\\', "/");
    if norm.is_empty()
        || norm.contains('\0')
        || norm.starts_with('/')
        || norm.ends_with('/')
        || !Path::new(&norm)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    {
        return false;
    }
    let Some(rest) = norm.strip_prefix("references/experiences/") else {
        return false;
    };
    if let Some(proj_rest) = rest.strip_prefix("projects/") {
        let Some((project, file)) = proj_rest.split_once('/') else {
            return false;
        };
        !project.is_empty()
            && !project.contains('/')
            && !file.is_empty()
            && !file.contains('/')
            && file
                .strip_suffix(".md")
                .is_some_and(|stem| !stem.is_empty())
    } else {
        !rest.is_empty()
            && !rest.contains('/')
            && rest
                .strip_suffix(".md")
                .is_some_and(|stem| !stem.is_empty())
    }
}

fn collect_files(
    root: &Path,
    full_disk: bool,
    start: &Path,
    files: &mut Vec<PathBuf>,
    visited: &mut usize,
    stopped: &mut bool,
) {
    if start.is_file() {
        files.push(start.to_path_buf());
        return;
    }
    let mut pending = vec![start.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children = Vec::new();
        for entry in entries.flatten() {
            *visited += 1;
            if *visited > MAX_SEARCH_FILES {
                *stopped = true;
                return;
            }
            let raw_entry_path = entry.path();
            if entry.file_name() == ".git" || is_skipped_walk_dir(&raw_entry_path) {
                continue;
            }
            let Some(path) = contained_with_scope(root, full_disk, &raw_entry_path) else {
                continue;
            };
            if path.is_dir() {
                children.push(path);
            } else if path.is_file() {
                files.push(path);
            }
        }
        children.sort();
        pending.extend(children.into_iter().rev());
    }
}

fn contained_with_scope(root: &Path, full_disk: bool, path: &Path) -> Option<PathBuf> {
    let canonical = fs::canonicalize(path).ok()?;
    if full_disk {
        return Some(canonical);
    }
    let root = fs::canonicalize(root).ok()?;
    if canonical == root || canonical.starts_with(&root) {
        Some(canonical)
    } else {
        None
    }
}

fn entry_kind(path: &Path) -> Option<&'static str> {
    let metadata = fs::metadata(path).ok()?;
    if metadata.is_dir() {
        Some("dir")
    } else if metadata.is_file() {
        Some("file")
    } else {
        None
    }
}

fn is_binary(path: &Path) -> Result<bool, String> {
    let bytes = read_prefix(path, 8192)?;
    Ok(bytes.contains(&0))
}

fn read_prefix(path: &Path, cap: usize) -> Result<Vec<u8>, String> {
    let mut file = File::open(path).map_err(|error| error.to_string())?;
    let mut bytes = vec![0u8; cap];
    let read = file.read(&mut bytes).map_err(|error| error.to_string())?;
    bytes.truncate(read);
    Ok(bytes)
}

fn resolve_with_scope(root: &Path, full_disk: bool, user_path: &str) -> Result<PathBuf, String> {
    if !full_disk {
        return resolve(root, user_path);
    }
    let trimmed = user_path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("path is empty".into());
    }
    let normalized_drive = crate::hands::normalize_windows_drive_path_for(trimmed, cfg!(windows));
    let stripped = normalized_drive.as_ref();
    let candidate = if crate::hands::is_windows_drive_only(stripped) {
        PathBuf::from(format!("{stripped}\\"))
    } else if Path::new(stripped).is_absolute()
        || stripped
            .as_bytes()
            .get(1..3)
            .is_some_and(|s| s == b":/" || s == b":\\")
    {
        PathBuf::from(stripped)
    } else {
        normalize(root).join(stripped)
    };
    let lexical = normalize(&candidate);
    if lexical.exists() {
        return fs::canonicalize(&lexical).map_err(|error| error.to_string());
    }
    if let Some((existing, rest)) = existing_ancestor(&lexical) {
        let existing = fs::canonicalize(&existing).map_err(|error| error.to_string())?;
        return Ok(normalize(&existing.join(rest)));
    }
    Ok(lexical)
}

fn resolve(root: &Path, user_path: &str) -> Result<PathBuf, String> {
    if user_path.is_empty() {
        return Err("path is empty".into());
    }
    let root = normalize(root);
    let user = Path::new(user_path);
    let joined = if user.is_absolute() {
        user.to_path_buf()
    } else {
        root.join(user)
    };
    let lexical = normalize(&joined);
    if !within(&root, &lexical) {
        return Err("path escapes root".into());
    }
    if lexical.exists() {
        let canonical = fs::canonicalize(&lexical).map_err(|error| error.to_string())?;
        if !within(&root, &canonical) {
            return Err("path escapes root".into());
        }
        return Ok(canonical);
    }
    let (existing, rest) = existing_ancestor(&lexical)
        .ok_or_else(|| format!("root does not exist: {}", root.display()))?;
    let existing = fs::canonicalize(&existing).map_err(|error| error.to_string())?;
    if !within(&root, &existing) {
        return Err("path escapes root".into());
    }
    let full = normalize(&existing.join(rest));
    if !within(&root, &full) {
        return Err("path escapes root".into());
    }
    Ok(full)
}

fn display_with_scope(root: &Path, full_disk: bool, full: &Path) -> String {
    if full_disk {
        let text = full.display().to_string().replace('\\', "/");
        return text.strip_prefix("//?/").unwrap_or(&text).to_owned();
    }
    display(root, full)
}

fn display(root: &Path, full: &Path) -> String {
    full.strip_prefix(root)
        .unwrap_or(full)
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn existing_ancestor(path: &Path) -> Option<(PathBuf, PathBuf)> {
    let mut rest = Vec::new();
    let mut cursor = path;
    loop {
        if cursor.exists() {
            let mut suffix = PathBuf::new();
            for part in rest.iter().rev() {
                suffix.push(part);
            }
            return Some((cursor.to_path_buf(), suffix));
        }
        rest.push(cursor.file_name()?.to_os_string());
        cursor = cursor.parent()?;
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn within(root: &Path, path: &Path) -> bool {
    path == root || path.starts_with(root)
}

fn required_str<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{key} must be a string"))
}

fn required_str_any<'a>(value: &'a Value, keys: &[&str]) -> Result<&'a str, String> {
    for key in keys {
        if let Some(text) = value.get(*key).and_then(Value::as_str) {
            return Ok(text);
        }
    }
    let expected = keys.join("/");
    Err(format!("{expected} must be a string"))
}

fn optional_str<'a>(value: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        _ => Err(format!("{key} must be a string")),
    }
}

fn optional_bool(value: &Value, key: &str) -> Result<Option<bool>, String> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        _ => Err(format!("{key} must be a boolean")),
    }
}

fn optional_usize(value: &Value, key: &str) -> Result<Option<usize>, String> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_u64()
            .and_then(|number| usize::try_from(number).ok())
            .map(Some)
            .ok_or_else(|| format!("{key} must be an integer")),
        _ => Err(format!("{key} must be an integer")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn root() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[tokio::test]
    async fn reads_searches_edits_and_runs_a_terminal_like_the_server() {
        let dir = root();
        let workspace = dir.path();
        fs::create_dir(workspace.join("src")).unwrap();
        fs::write(workspace.join("src/note.txt"), "alpha beta\n").unwrap();

        let read = exec(
            workspace,
            &json!({"name": "system_read_file", "arguments": {"path": "src/note.txt"}}),
        )
        .await
        .unwrap();
        assert_eq!(read["text"], "alpha beta\n");

        let found = exec(
            workspace,
            &json!({"name": "system_search_files", "arguments": {"pattern": "beta", "path": "."}}),
        )
        .await
        .unwrap();
        assert_eq!(found["text"], "src/note.txt:1: alpha beta");

        let edited = exec(
            workspace,
            &json!({
                "name": "system_edit_file",
                "arguments": {"path": "src/note.txt", "old_string": "beta", "new_string": "gamma"}
            }),
        )
        .await
        .unwrap();
        assert_eq!(edited["text"], "updated src/note.txt");
        assert_eq!(
            fs::read_to_string(workspace.join("src/note.txt")).unwrap(),
            "alpha gamma\n"
        );

        let ran = exec(
            workspace,
            &json!({"name": "system_terminal", "arguments": {"command": "echo hello"}}),
        )
        .await
        .unwrap();
        let text = ran["text"].as_str().unwrap();
        assert!(text.starts_with("exit: 0\n--- stdout\nhello\n"), "{text}");
        assert!(text.contains("\n--- stderr\n"), "{text}");
    }

    #[tokio::test]
    async fn an_absolute_path_inside_the_workspace_is_accepted() {
        let dir = root();
        let workspace = fs::canonicalize(dir.path()).unwrap();
        let note = workspace.join("note.txt");
        fs::write(&note, "inside").unwrap();
        let read = exec(
            &workspace,
            &json!({
                "name": "system_read_file",
                "arguments": {"path": note.display().to_string()}
            }),
        )
        .await
        .unwrap();
        assert_eq!(read["text"], "inside");
    }

    #[tokio::test]
    async fn a_path_outside_the_workspace_is_rejected() {
        let dir = root();
        let error = exec(
            dir.path(),
            &json!({"name": "system_read_file", "arguments": {"path": "../secret"}}),
        )
        .await
        .unwrap_err();
        assert_eq!(error, "path escapes root");
    }

    #[tokio::test]
    async fn a_protected_name_is_not_written() {
        let dir = root();
        let error = exec(
            dir.path(),
            &json!({
                "name": "system_write_file",
                "arguments": {"path": "system_prompt.md", "content": "no"}
            }),
        )
        .await
        .unwrap_err();
        assert!(error.contains("这个文件不能改"), "{error}");
        assert!(!dir.path().join("system_prompt.md").exists());

        let blocked_skill = exec(
            dir.path(),
            &json!({
                "name": "system_write_file",
                "arguments": {"path": "skills/fix-bug/SKILL.md", "content": "no"}
            }),
        )
        .await
        .unwrap_err();
        assert!(blocked_skill.contains("受宿主保护"), "{blocked_skill}");

        let blocked_static_ref = exec(
            dir.path(),
            &json!({
                "name": "system_write_file",
                "arguments": {"path": "skills/fix-bug/references/manual.md", "content": "no"}
            }),
        )
        .await
        .unwrap_err();
        assert!(
            blocked_static_ref.contains("references/experiences/"),
            "{blocked_static_ref}"
        );

        exec(
            dir.path(),
            &json!({
                "name": "system_write_file",
                "arguments": {
                    "path": "skills/fix-bug/references/experiences/projects/mall/order.md",
                    "content": "# 订单防重\n内容\n"
                }
            }),
        )
        .await
        .unwrap();
        assert!(dir
            .path()
            .join("skills/fix-bug/references/experiences/projects/mall/order.md")
            .is_file());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlink_that_leaves_the_workspace_is_rejected() {
        let dir = root();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret.txt"), "no").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("escape")).unwrap();
        let error = exec(
            dir.path(),
            &json!({"name": "system_read_file", "arguments": {"path": "escape/secret.txt"}}),
        )
        .await
        .unwrap_err();
        assert_eq!(error, "path escapes root");
    }

    #[tokio::test]
    async fn a_batch_runs_the_ready_nodes_together_and_keeps_each_receipt() {
        let dir = root();
        let workspace = dir.path();
        let ran = exec(
            workspace,
            &json!({
                "name": "batch",
                "arguments": {
                    "calls": [
                        {"name": "system_write_file", "arguments": {"path": "left.txt", "content": "L"}},
                        {"name": "system_write_file", "arguments": {"path": "../no.txt", "content": "no"}},
                        {"name": "system_terminal", "arguments": {"command": "echo right"}}
                    ]
                }
            }),
        )
        .await
        .unwrap();
        let results = ran["results"].as_array().unwrap();
        assert_eq!(results.len(), 3);
        assert_eq!(results[0]["text"], "wrote left.txt (1 bytes)");
        assert_eq!(results[1]["error"], "path escapes root");
        assert!(
            results[2]["text"]
                .as_str()
                .unwrap()
                .starts_with("exit: 0\n--- stdout\nright\n"),
            "{}",
            results[2]
        );
        assert_eq!(fs::read_to_string(workspace.join("left.txt")).unwrap(), "L");
        assert!(!workspace.join("no.txt").exists());
    }

    #[test]
    fn a_non_windows_host_stays_on_sh() {
        let spec = select_shell(false, &ShellEnv::default(), &|_| true).unwrap();
        assert_eq!(spec.program, "sh");
        assert_eq!(spec.args, ["-c"]);
    }

    #[test]
    fn windows_prefers_git_bash_and_skips_system32() {
        let env = ShellEnv {
            path: r"C:\Windows\System32;C:\msys64\usr\bin".into(),
            program_files: r"C:\Program Files".into(),
            program_files_x86: String::new(),
            local_app_data: String::new(),
        };
        let spec = select_shell(true, &env, &|path| {
            path.eq_ignore_ascii_case(r"C:\Windows\System32\bash.exe")
                || path.eq_ignore_ascii_case(r"C:\msys64\usr\bin\bash.exe")
                || path.eq_ignore_ascii_case(r"C:\Program Files\Git\bin\bash.exe")
        })
        .unwrap();
        assert_eq!(spec.program, r"C:\Program Files\Git\bin\bash.exe");
        assert_eq!(spec.args, ["--noprofile", "--norc", "-c"]);
    }

    #[test]
    fn windows_uses_a_path_bash_when_git_is_not_in_program_files() {
        let env = ShellEnv {
            path: r"C:\Windows\SysWOW64;D:\Git\bin".into(),
            ..ShellEnv::default()
        };
        let spec = select_shell(true, &env, &|path| {
            path.eq_ignore_ascii_case(r"C:\Windows\SysWOW64\bash.exe")
                || path.eq_ignore_ascii_case(r"D:\Git\bin\bash.exe")
        })
        .unwrap();
        assert_eq!(spec.program, r"D:\Git\bin\bash.exe");
        assert_eq!(spec.args, ["--noprofile", "--norc", "-c"]);
    }

    #[test]
    fn windows_uses_local_git_bash_before_falling_through() {
        let env = ShellEnv {
            local_app_data: r"C:\Users\dev\AppData\Local".into(),
            ..ShellEnv::default()
        };
        let spec = select_shell(true, &env, &|path| {
            path.eq_ignore_ascii_case(r"C:\Users\dev\AppData\Local\Programs\Git\usr\bin\bash.exe")
        })
        .unwrap();
        assert_eq!(
            spec.program,
            r"C:\Users\dev\AppData\Local\Programs\Git\usr\bin\bash.exe"
        );
        assert_eq!(spec.args, ["--noprofile", "--norc", "-c"]);
    }

    #[test]
    fn windows_uses_git_sh_when_bash_is_missing() {
        let env = ShellEnv {
            program_files: r"C:\Program Files".into(),
            ..ShellEnv::default()
        };
        let spec = select_shell(true, &env, &|path| {
            path.eq_ignore_ascii_case(r"C:\Program Files\Git\usr\bin\sh.exe")
        })
        .unwrap();
        assert_eq!(spec.program, r"C:\Program Files\Git\usr\bin\sh.exe");
        assert_eq!(spec.args, ["-c"]);
    }

    #[test]
    fn windows_without_git_bash_does_not_translate() {
        let error = select_shell(true, &ShellEnv::default(), &|_| false).unwrap_err();
        assert!(error.contains("Git Bash"), "{error}");
        assert!(error.contains("不改写成"), "{error}");
        assert!(!error.contains("to_powershell"), "{error}");
    }

    #[tokio::test]
    async fn edit_supports_core_old_text_replace_all_and_crlf() {
        let dir = root();
        let workspace = dir.path();
        fs::write(workspace.join("win.txt"), "alpha-v1\r\nfoo bar foo\r\n").unwrap();

        exec(
            workspace,
            &json!({
                "name": "edit",
                "arguments": {"path": "win.txt", "old_text": "alpha-v1", "new_text": "beta-v2"}
            }),
        )
        .await
        .unwrap();

        exec(
            workspace,
            &json!({
                "name": "edit",
                "arguments": {"path": "win.txt", "old_text": "foo", "new_text": "baz", "replace_all": true}
            }),
        )
        .await
        .unwrap();

        assert_eq!(
            fs::read_to_string(workspace.join("win.txt")).unwrap(),
            "beta-v2\r\nbaz bar baz\r\n"
        );
    }

    #[tokio::test]
    async fn apply_patch_adds_updates_moves_and_deletes_files() {
        let dir = root();
        let workspace = dir.path();
        fs::write(workspace.join("hello.txt"), "alpha-v1\r\nline2\r\n").unwrap();
        fs::write(workspace.join("obsolete.txt"), "drop me\n").unwrap();

        let res = exec_with_scope(
            workspace,
            true,
            &json!({
                "name": "apply_patch",
                "arguments": {
                    "patch": format!(
                        "*** Begin Patch\n*** Add File: {}\n+created-line\n*** Update File: {}\n*** Move to: {}\n@@\n alpha-v1\n-line2\n+line2-patched\n*** Delete File: {}\n*** End Patch",
                        workspace.join("added.txt").display(),
                        workspace.join("hello.txt").display(),
                        workspace.join("moved.txt").display(),
                        workspace.join("obsolete.txt").display(),
                    )
                }
            }),
        )
        .await
        .unwrap();

        let body: Value = serde_json::from_str(res["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["ok"], true);
        assert_eq!(body["files_changed"], 3);
        assert_eq!(
            fs::read_to_string(workspace.join("added.txt")).unwrap(),
            "created-line\n"
        );
        assert!(!workspace.join("hello.txt").exists());
        assert!(!workspace.join("obsolete.txt").exists());
        assert_eq!(
            fs::read_to_string(workspace.join("moved.txt")).unwrap(),
            "alpha-v1\r\nline2-patched\r\n"
        );
    }

    #[tokio::test]
    async fn glob_filters_by_pattern_and_skips_heavy_dirs() {
        let dir = root();
        let workspace = fs::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(workspace.join("sub")).unwrap();
        fs::create_dir_all(workspace.join("node_modules/pkg")).unwrap();
        fs::write(workspace.join("top.json"), "{}").unwrap();
        fs::write(workspace.join("sub/nested.rs"), "fn a() {}\n").unwrap();
        fs::write(workspace.join("sub/ignored.txt"), "hi\n").unwrap();
        fs::write(workspace.join("node_modules/pkg/noise.json"), "{}").unwrap();

        let res = exec_with_scope(
            &workspace,
            true,
            &json!({
                "name": "glob",
                "arguments": { "pattern": "*.json" }
            }),
        )
        .await
        .unwrap();
        let text = res["text"].as_str().unwrap();
        assert!(text.contains("top.json\tfile\t2"), "{text}");
        assert!(!text.contains("ignored.txt"), "{text}");
        assert!(!text.contains("nested.rs"), "{text}");
        assert!(!text.contains("noise.json"), "{text}");

        let rs = exec_with_scope(
            &workspace,
            true,
            &json!({
                "name": "glob",
                "arguments": { "pattern": "**/*.rs", "path": "." }
            }),
        )
        .await
        .unwrap();
        let rs_text = rs["text"].as_str().unwrap();
        assert!(rs_text.contains("sub/nested.rs\tfile\t"), "{rs_text}");
        assert!(!rs_text.contains("top.json"), "{rs_text}");
    }

    #[tokio::test]
    async fn grep_supports_glob_filter_and_context_lines() {
        let dir = root();
        let workspace = dir.path();
        fs::create_dir_all(workspace.join("src")).unwrap();
        fs::write(workspace.join("src/note.txt"), "hit here\n").unwrap();
        fs::write(
            workspace.join("src/code.rs"),
            "line1\nline2 hit_target\nline3\n",
        )
        .unwrap();

        let res = exec(
            workspace,
            &json!({
                "name": "grep",
                "arguments": {
                    "pattern": "hit",
                    "glob": "*.rs",
                    "context_lines": 1
                }
            }),
        )
        .await
        .unwrap();
        let text = res["text"].as_str().unwrap();
        assert!(text.contains("src/code.rs-1- line1"), "{text}");
        assert!(text.contains("src/code.rs:2: line2 hit_target"), "{text}");
        assert!(text.contains("src/code.rs-3- line3"), "{text}");
        assert!(!text.contains("note.txt"), "{text}");
    }

    #[test]
    fn timeout_secs_accepts_timeout_and_timeout_sec_aliases() {
        assert_eq!(timeout_secs(&json!({})).unwrap(), DEFAULT_TIMEOUT_SECS);
        assert_eq!(timeout_secs(&json!({"timeout": 180})).unwrap(), 180);
        assert_eq!(timeout_secs(&json!({"timeout_sec": 90})).unwrap(), 90);
        assert_eq!(timeout_secs(&json!({"timeout_seconds": 45})).unwrap(), 45);
        assert_eq!(timeout_secs(&json!({"timeout": 9999})).unwrap(), MAX_TIMEOUT_SECS);
    }

    #[tokio::test]
    async fn apply_patch_respects_optional_cwd() {
        let dir = root();
        let workspace = dir.path();
        fs::create_dir_all(workspace.join("proj")).unwrap();
        fs::write(workspace.join("proj/hello.txt"), "before\n").unwrap();

        let res = exec(
            workspace,
            &json!({
                "name": "apply_patch",
                "arguments": {
                    "cwd": "proj",
                    "patch": "*** Begin Patch\n*** Update File: hello.txt\n@@\n-before\n+after\n*** Add File: extra.txt\n+created\n*** End Patch"
                }
            }),
        )
        .await
        .unwrap();
        let body: Value = serde_json::from_str(res["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["ok"], true);
        assert_eq!(
            fs::read_to_string(workspace.join("proj/hello.txt")).unwrap(),
            "after\n"
        );
        assert_eq!(
            fs::read_to_string(workspace.join("proj/extra.txt")).unwrap(),
            "created\n"
        );
    }
}
