//! Workspace tools for a registered CLI directory.
//! Receipts match the server's local file and terminal tools. `fs.*` stays separate.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use regex::Regex;
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

const READ_CAP: usize = 128 * 1024;
const SEARCH_FILE_CAP: u64 = 1024 * 1024;
const MAX_LIST_LIMIT: usize = 2_000;
const MAX_SEARCH_MATCHES: usize = 50;
const MAX_SEARCH_FILES: usize = 5_000;
const DEFAULT_TIMEOUT_SECS: u64 = 30;
const MAX_TIMEOUT_SECS: u64 = 120;
const STREAM_CAP: usize = 32_000;

pub(crate) async fn exec(root: &Path, arguments: &Value) -> Result<Value, String> {
    let name = required_str(arguments, "name")?;
    let inner = arguments
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    if name == "batch" {
        return batch(root, &inner).await;
    }
    let text = run_named(root, name, &inner).await?;
    Ok(json!({ "text": text }))
}

/// The ready nodes of one `system_run` wave. They start together, same as local.
async fn batch(root: &Path, arguments: &Value) -> Result<Value, String> {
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
        jobs.push(async move { run_named(&root, &name, &inner).await });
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

async fn run_named(root: &Path, name: &str, arguments: &Value) -> Result<String, String> {
    if matches!(name, "bash" | "shell" | "system_terminal") {
        return terminal(root, arguments).await;
    }
    let root = root.to_path_buf();
    let name = name.to_owned();
    let arguments = arguments.clone();
    tokio::task::spawn_blocking(move || match name.as_str() {
        "read" | "read_temp" | "system_read_file" | "system_read_temp" => {
            read_file(&root, &arguments)
        }
        "list" | "system_list_files" => list_files(&root, &arguments),
        "search" | "system_search_files" => search_files(&root, &arguments),
        "edit" | "system_edit_file" => edit_file(&root, &arguments),
        "write" | "system_write_file" => write_file(&root, &arguments),
        other => Err(format!("unknown tool: {other}")),
    })
    .await
    .map_err(|error| error.to_string())?
}

fn read_file(root: &Path, arguments: &Value) -> Result<String, String> {
    let full = resolve(root, required_str(arguments, "path")?)?;
    let metadata = fs::metadata(&full).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("path is not a file".into());
    }
    if is_binary(&full)? {
        return Ok(format!(
            "{} is binary, {} bytes",
            display(root, &full),
            metadata.len()
        ));
    }
    if metadata.len() > READ_CAP as u64 {
        let bytes = read_prefix(&full, READ_CAP)?;
        let text = String::from_utf8_lossy(&bytes);
        return Ok(format!(
            "[truncated, file is {} bytes]\n{text}",
            metadata.len()
        ));
    }
    fs::read_to_string(&full).map_err(|error| error.to_string())
}

fn list_files(root: &Path, arguments: &Value) -> Result<String, String> {
    let user_path = optional_str(arguments, "path")?.unwrap_or(".");
    let recursive = optional_bool(arguments, "recursive")?.unwrap_or(false);
    let limit = optional_usize(arguments, "limit")?
        .unwrap_or(200)
        .clamp(1, MAX_LIST_LIMIT);
    let start = resolve(root, user_path)?;
    if !start.is_dir() {
        return Err("path is not a directory".into());
    }
    let mut rows = Vec::new();
    let mut pending = vec![start];
    let mut hit_cap = false;
    while let Some(dir) = pending.pop() {
        let mut children = Vec::new();
        for entry in fs::read_dir(&dir).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            if entry.file_name() == ".git" {
                continue;
            }
            let Some(path) = contained(root, &entry.path()) else {
                continue;
            };
            let Some(kind) = entry_kind(&path) else {
                continue;
            };
            if kind == "dir" && recursive {
                children.push(path.clone());
            }
            let bytes = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
            rows.push((display(root, &path), kind.to_owned(), bytes));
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

fn search_files(root: &Path, arguments: &Value) -> Result<String, String> {
    let pattern = required_str(arguments, "pattern")?;
    if pattern.is_empty() {
        return Err("pattern is empty".into());
    }
    let regex = Regex::new(pattern).map_err(|error| format!("invalid pattern: {error}"))?;
    let user_path = optional_str(arguments, "path")?.unwrap_or(".");
    let start = resolve(root, user_path)?;
    let mut matches = Vec::new();
    let mut visited = 0usize;
    let mut stopped = false;
    let mut files = Vec::new();
    collect_files(root, &start, &mut files, &mut visited, &mut stopped);
    for file in files {
        if matches.len() >= MAX_SEARCH_MATCHES {
            stopped = true;
            break;
        }
        let metadata = fs::metadata(&file).map_err(|error| error.to_string())?;
        if metadata.len() > SEARCH_FILE_CAP || is_binary(&file)? {
            continue;
        }
        let text = fs::read_to_string(&file).map_err(|error| error.to_string())?;
        for (number, line) in text.lines().enumerate() {
            if regex.is_match(line) {
                let shown = if line.chars().count() > 500 {
                    format!("{}…", line.chars().take(500).collect::<String>())
                } else {
                    line.to_owned()
                };
                matches.push(format!("{}:{}: {shown}", display(root, &file), number + 1));
                if matches.len() >= MAX_SEARCH_MATCHES {
                    stopped = true;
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
            "\n[{MAX_SEARCH_MATCHES} matches or {visited} files, search stopped]"
        ));
    }
    Ok(text)
}

fn edit_file(root: &Path, arguments: &Value) -> Result<String, String> {
    let full = resolve(root, required_str(arguments, "path")?)?;
    if protected(&full) {
        return Err(protected_message());
    }
    check_skill_bundle_write(&display(root, &full))?;
    let old = required_str(arguments, "old_string")?;
    let new = required_str(arguments, "new_string")?;
    if old.is_empty() {
        return Err("old_string is empty".into());
    }
    let text = fs::read_to_string(&full).map_err(|error| error.to_string())?;
    let count = text.matches(old).count();
    if count != 1 {
        return Err(format!("old_string matched {count} times"));
    }
    let updated = text.replacen(old, new, 1);
    fs::write(&full, &updated).map_err(|error| error.to_string())?;
    Ok(format!("updated {}", display(root, &full)))
}

fn write_file(root: &Path, arguments: &Value) -> Result<String, String> {
    let full = resolve(root, required_str(arguments, "path")?)?;
    let content = required_str(arguments, "content")?;
    if protected(&full) {
        return Err(protected_message());
    }
    check_skill_bundle_write(&display(root, &full))?;
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    fs::write(&full, content).map_err(|error| error.to_string())?;
    Ok(format!(
        "wrote {} ({} bytes)",
        display(root, &full),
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
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

async fn terminal(root: &Path, arguments: &Value) -> Result<String, String> {
    if !root.is_dir() {
        return Err(format!("root is not a directory: {}", root.display()));
    }
    let command = required_str(arguments, "command")?;
    if command.trim().is_empty() {
        return Err("command is empty".into());
    }
    let timeout = timeout_secs(arguments)?;
    let shell = host_shell()?;
    let mut cmd = Command::new(&shell.program);
    cmd.args(shell.args).arg(command);
    cmd.current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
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
    match arguments.get("timeout_seconds") {
        None | Some(Value::Null) => Ok(DEFAULT_TIMEOUT_SECS),
        Some(Value::Number(number)) => {
            let seconds = number
                .as_u64()
                .ok_or_else(|| "timeout_seconds must be an integer".to_owned())?;
            Ok(seconds.clamp(1, MAX_TIMEOUT_SECS))
        }
        _ => Err("timeout_seconds must be an integer".into()),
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
    (String::from_utf8_lossy(&buf).into_owned(), truncated)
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
            if entry.file_name() == ".git" {
                continue;
            }
            let Some(path) = contained(root, &entry.path()) else {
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

fn contained(root: &Path, path: &Path) -> Option<PathBuf> {
    let canonical = fs::canonicalize(path).ok()?;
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
}
