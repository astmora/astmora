use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use base64::Engine as _;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    sync::{mpsc, watch},
};

use crate::{
    domain::{atomic_write_bytes, redact_secrets_in_text, AgentConfig},
    llm::ImageAttachment,
    memory::{MemoryKind, MemoryScope, MemoryTier},
};

pub use super::tool_defs::tool_definitions_for_session;

use super::sandbox::{
    prepare_command_wrapper, prepare_sandbox, ChildContainmentGuard, SandboxConfig,
};

const MAX_READ_LINES: usize = 800;
const MAX_READ_BYTES: usize = 48 * 1024;
const DEFAULT_UNBOUNDED_READ_LINES: usize = 500;
const DEFAULT_UNBOUNDED_READ_BYTES: usize = 36 * 1024;
const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
const EXEC_HEAD_BYTES: usize = 4 * 1024;
const EXEC_TAIL_BYTES: usize = 8 * 1024;
const MAX_EXEC_OUTPUT_BYTES: usize = EXEC_HEAD_BYTES + EXEC_TAIL_BYTES;
const MAX_GREP_COLLECT_BYTES: usize = 256 * 1024;
const DEFAULT_EXEC_TIMEOUT_SECS: u64 = 60;
const MAX_EXEC_TIMEOUT_SECS: u64 = 300;
const DEFAULT_TOOL_SPILL_BYTES: usize = 16 * 1024;
const MIN_TOOL_SPILL_BYTES: usize = 4 * 1024;
const MAX_TOOL_SPILL_BYTES: usize = 512 * 1024;
const SPILL_HEAD_BYTES: usize = 4 * 1024;
const SPILL_TAIL_BYTES: usize = 6 * 1024;
const MAX_SPILL_FILES_PER_SESSION: usize = 100;

/// Concurrency & mid-stream speculative pre-execution safety classification for a tool call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolSafetyClass {
    /// Pure read-only query with zero side effects: safe for BOTH mid-stream speculative
    /// pre-execution (`LlmStreamEvent::ToolCall`) AND batch parallel execution (`join_all`).
    ReadOnlySpeculative,
    /// Isolated concurrent execution (e.g. `session_open` or `hub_orchestrate(delegate)`):
    /// waits for full assistant response before starting, then runs concurrently in batches.
    ParallelBatch,
    /// Mutates files, session state, schedules, or external environment: strictly serial.
    ExclusiveSerial,
}

/// Classify a concrete tool call by name and `action` argument for safe parallelism and
/// read-only mid-stream speculative pre-execution.
pub fn classify_tool_safety(name: &str, arguments: &Value) -> ToolSafetyClass {
    let action = arguments
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    match name {
        "read" | "glob" | "grep" | "web_search" | "web_fetch" | "memory_recall"
        | "memory_deep_recall" | "kb_tree" | "kb_search" | "kb_read_section" | "kb_deep_research"
        | "session_status" | "hub_session_list" | "hub_task_list" | "hub_task_get" => {
            ToolSafetyClass::ReadOnlySpeculative
        }
        "schedule" if action == "list" => ToolSafetyClass::ReadOnlySpeculative,
        "capability_registry" if matches!(action.as_str(), "list" | "inspect" | "search") => {
            ToolSafetyClass::ReadOnlySpeculative
        }
        "agent_foundry" if matches!(action.as_str(), "list" | "inspect") => {
            ToolSafetyClass::ReadOnlySpeculative
        }
        "shared_memory" if matches!(action.as_str(), "get" | "list") => {
            ToolSafetyClass::ReadOnlySpeculative
        }
        "hub_orchestrate" if action == "list_direct_links" => ToolSafetyClass::ReadOnlySpeculative,
        "collab_send" if action == "list_peers" => ToolSafetyClass::ReadOnlySpeculative,
        "mcp_call" if matches!(action.as_str(), "" | "list_servers" | "list_tools") => {
            ToolSafetyClass::ReadOnlySpeculative
        }
        "credential" if matches!(action.as_str(), "" | "list" | "inspect" | "get" | "audit") => {
            ToolSafetyClass::ReadOnlySpeculative
        }
        "pty" if action == "list" => ToolSafetyClass::ReadOnlySpeculative,
        "symbols"
            if matches!(
                action.as_str(),
                "outline"
                    | "definition"
                    | "def"
                    | "definitions"
                    | "references"
                    | "refs"
                    | "ref"
                    | "hover"
                    | "doc"
                    | "call_graph"
                    | "calls"
                    | "callers"
                    | "callees"
                    | "code_actions"
                    | "quickfix"
                    | "fixes"
                    | "diagnostics"
                    | "diag"
            ) =>
        {
            ToolSafetyClass::ReadOnlySpeculative
        }
        "bash"
            if arguments
                .get("command")
                .and_then(Value::as_str)
                .is_some_and(super::security::is_strictly_readonly_shell_command) =>
        {
            ToolSafetyClass::ParallelBatch
        }
        "session_open" => ToolSafetyClass::ParallelBatch,
        "hub_orchestrate" if action == "delegate" => ToolSafetyClass::ParallelBatch,
        "collab_send" => ToolSafetyClass::ParallelBatch,
        _ => ToolSafetyClass::ExclusiveSerial,
    }
}

#[derive(Clone, Debug)]
pub struct ToolExecutionOutput {
    pub ok: bool,
    pub content: String,
    pub images: Vec<ImageAttachment>,
    /// Canonical file path touched by `read`/`write`/`edit` for 0-token pruning.
    pub tool_path: Option<String>,
    /// Additional/all canonical file paths touched by multi-file tools (e.g. `apply_patch`).
    pub tool_paths: Vec<String>,
    /// Set when a Fork sub-session calls `session_done` to conclude cleanly.
    pub fork_done_summary: Option<String>,
    /// Set when a Compact worker session calls `session_compact_apply` to finish the compact task.
    pub compact_applied: Option<Value>,
    /// Canonical machine-readable error code populated on failure by `tool_pipeline`.
    pub error_code: Option<String>,
    /// Set when oversized output was spilled losslessly to a workspace/data scratch file.
    pub spilled_path: Option<String>,
}

impl ToolExecutionOutput {
    pub fn ok_json(val: Value) -> Self {
        Self {
            ok: true,
            content: val.to_string(),
            images: Vec::new(),
            tool_path: None,
            tool_paths: Vec::new(),
            fork_done_summary: None,
            compact_applied: None,
            error_code: None,
            spilled_path: None,
        }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Self {
            ok: false,
            content: json!({ "ok": false, "error": msg.into() }).to_string(),
            images: Vec::new(),
            tool_path: None,
            tool_paths: Vec::new(),
            fork_done_summary: None,
            compact_applied: None,
            error_code: None,
            spilled_path: None,
        }
    }
}

/// If `base_cwd` sits inside `<workspace_root>/projects/<slug>` (or `_ai/...`) and a relative path
/// explicitly starts with `projects/` or `_ai/`, infer `<workspace_root>` so sibling-project paths
/// like `projects/other/file.py` resolve cleanly without failing against `projects/<slug>/projects/...`.
fn infer_workspace_root_from_cwd(base_cwd: &Path) -> Option<PathBuf> {
    let mut cur = base_cwd;
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name().and_then(|n| n.to_str()) {
            if name == "projects" || name == "_ai" {
                return Some(parent.to_path_buf());
            }
        }
        cur = parent;
    }
    None
}

pub(crate) fn is_sensitive_host_env_key(key: &str) -> bool {
    let upper = key.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return false;
    }
    if matches!(
        upper.as_str(),
        "ASTMORA_TOKEN"
            | "ASTMORA_LLM_API_KEY"
            | "ASTMORA_VAULT_MASTER_KEY"
            | "ASTMORA_HUB_ADMIN_KEY"
            | "ASTMORA_HUB_ACCESS_KEY"
            | "ASTMORA_DATABASE_URL"
            | "ASTMORA_AGENT_DATABASE_URL"
            | "DATABASE_URL"
            | "REDIS_URL"
            | "OPENAI_API_KEY"
            | "ANTHROPIC_API_KEY"
            | "DEEPSEEK_API_KEY"
            | "GEMINI_API_KEY"
            | "GOOGLE_API_KEY"
            | "AWS_SECRET_ACCESS_KEY"
            | "AWS_SESSION_TOKEN"
    ) {
        return true;
    }
    if upper.starts_with("ASTMORA_")
        && (upper.contains("KEY")
            || upper.contains("SECRET")
            || upper.contains("TOKEN")
            || upper.contains("PASS"))
    {
        return true;
    }
    upper.ends_with("_API_KEY")
        || upper.ends_with("_SECRET")
        || upper.ends_with("_SECRET_KEY")
        || upper.ends_with("_ACCESS_TOKEN")
        || upper.ends_with("_REFRESH_TOKEN")
        || upper.ends_with("_PRIVATE_KEY")
        || upper.ends_with("_PASSWORD")
        || upper.ends_with("_PASSWD")
        || upper.ends_with("_AUTH_TOKEN")
}

pub(crate) fn scrub_sensitive_host_env_tokio(cmd: &mut tokio::process::Command) {
    for (k, _) in std::env::vars() {
        if is_sensitive_host_env_key(&k) {
            cmd.env_remove(&k);
        }
    }
}

/// Convert Git Bash / MSYS2 drive-letter paths (`/c/Users/...`, `/D/work/...`, `/c`)
/// into Windows drive paths (`C:/Users/...`, `D:/work/...`, `C:/`).
/// Returns `None` for ordinary relative paths or standard POSIX paths (`/usr/bin`, `/tmp`).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn normalize_windows_msys_path(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'/' || !bytes[1].is_ascii_alphabetic() {
        return None;
    }
    if bytes.len() == 2 {
        return Some(format!("{}:/", (bytes[1] as char).to_ascii_uppercase()));
    }
    if bytes[2] == b'/' {
        let drive = (bytes[1] as char).to_ascii_uppercase();
        let rest = &raw[3..];
        return Some(format!("{drive}:/{rest}"));
    }
    None
}

/// Optional Docker container execution backend configured via env vars:
/// - `ASTMORA_DOCKER_CONTAINER`: running container ID or name
/// - `ASTMORA_DOCKER_WORKDIR`: container mount root (default `/testbed`)
/// - `ASTMORA_DOCKER_HOST_WORKDIR`: host bind-mount root (defaults to `base_cwd`)
fn docker_exec_config() -> Option<(String, String, Option<PathBuf>)> {
    let container = std::env::var("ASTMORA_DOCKER_CONTAINER")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())?;
    let container_workdir = std::env::var("ASTMORA_DOCKER_WORKDIR")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/testbed".to_owned());
    let host_workdir = std::env::var("ASTMORA_DOCKER_HOST_WORKDIR")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    Some((container, container_workdir, host_workdir))
}

fn map_docker_container_path_to_host_with(
    p: &Path,
    base_cwd: &Path,
    container_workdir: &str,
    host_workdir: Option<&Path>,
) -> Option<PathBuf> {
    let cw = Path::new(container_workdir);
    let rel = p.strip_prefix(cw).ok()?;
    let host_root = host_workdir.unwrap_or(base_cwd);
    if rel.as_os_str().is_empty() {
        Some(host_root.to_path_buf())
    } else {
        Some(host_root.join(rel))
    }
}

fn map_host_cwd_to_docker(
    cwd: &Path,
    base_cwd: &Path,
    container_workdir: &str,
    host_workdir: Option<&Path>,
) -> String {
    let host_root = host_workdir.unwrap_or(base_cwd);
    if let Ok(r) = cwd.strip_prefix(host_root) {
        if r.as_os_str().is_empty() {
            return container_workdir.to_owned();
        }
        return format!(
            "{}/{}",
            container_workdir.trim_end_matches('/'),
            r.to_string_lossy().replace('\\', "/")
        );
    }
    if let (Ok(canon_cwd), Ok(canon_root)) = (cwd.canonicalize(), host_root.canonicalize()) {
        if let Ok(r) = canon_cwd.strip_prefix(&canon_root) {
            if r.as_os_str().is_empty() {
                return container_workdir.to_owned();
            }
            return format!(
                "{}/{}",
                container_workdir.trim_end_matches('/'),
                r.to_string_lossy().replace('\\', "/")
            );
        }
    }
    container_workdir.to_owned()
}

pub fn resolve_path(raw: &str, base_cwd: &Path) -> PathBuf {
    let trimmed = raw.trim();
    #[cfg(windows)]
    let normalized_cow = normalize_windows_msys_path(trimmed)
        .map(std::borrow::Cow::Owned)
        .unwrap_or(std::borrow::Cow::Borrowed(trimmed));
    #[cfg(not(windows))]
    let normalized_cow = std::borrow::Cow::Borrowed(trimmed);
    let trimmed = normalized_cow.as_ref();
    let p = Path::new(trimmed);
    if p.is_absolute() {
        if let Some((_, ref container_workdir, ref host_workdir)) = docker_exec_config() {
            if let Some(mapped) = map_docker_container_path_to_host_with(
                p,
                base_cwd,
                container_workdir,
                host_workdir.as_deref(),
            ) {
                return mapped;
            }
        }
        return p.to_path_buf();
    }
    let primary = base_cwd.join(p);
    if primary.exists() {
        return primary;
    }
    // L4 cross-directory workspace fallback: when an agent's `base_cwd` is a project subdir
    // (e.g. `<ws>/projects/test-mall`) and the caller passes a workspace-relative path such as
    // `projects/other-proj/calc.py` or `_ai/guides/foo.md`, fall back to `<ws>/<raw>` whenever the
    // target file or its parent directory exists there.
    let normalized = trimmed.trim_start_matches("./");
    if normalized.starts_with("projects/") || normalized.starts_with("_ai/") {
        if let Some(ws_root) = infer_workspace_root_from_cwd(base_cwd) {
            let candidate = ws_root.join(normalized);
            if candidate.exists()
                || candidate
                    .parent()
                    .map(|pp| pp.exists())
                    .unwrap_or(false)
            {
                return candidate;
            }
        }
    }
    primary
}

/// 平台级路径歧义告警（任务 #4 / task_7edfbfa94e43）。
///
/// 工作机历史上存在两棵同名项目树：`<workspace_root>/projects/<name>`（平台注册真源）与
/// `<home>/ai-workbench/projects/<name>`（陈旧镜像）。相对路径一旦解析到镜像，read/grep/glob
/// 会**静默**返回「文件不存在 / 0 命中 / 无 WIP」的假阴性（已造成两次取证误判）。
///
/// 本守卫不改变路径语义（不拒绝、不改写），只在以下两种情形追加显式告警：
/// 1. 解析结果落在 `<home>/ai-workbench/projects/` 前缀下（历史镜像区）；
/// 2. 解析结果不是绝对路径（cwd 漂移）。
///
/// 返回 `None` 表示无需告警。
pub fn workspace_path_ambiguity_warning(
    resolved: &Path,
    workspace_root: &Path,
    home_dir: &Path,
) -> Option<String> {
    if !resolved.is_absolute() {
        return Some(format!(
            "⚠️ 路径未解析为绝对路径：{}（cwd 可能漂移；跨项目取证请使用绝对路径）",
            resolved.display()
        ));
    }

    let ws_root = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    let resolved_canon = resolved
        .canonicalize()
        .unwrap_or_else(|_| resolved.to_path_buf());
    if resolved_canon.starts_with(&ws_root) {
        return None;
    }

    // 历史镜像区：`<home>/ai-workbench/projects/...`（与 workspace_root 的 `projects/` 同名分叉）
    let mirror_root = home_dir.join("ai-workbench").join("projects");
    if resolved_canon.starts_with(&mirror_root) {
        let rel = resolved_canon
            .strip_prefix(&mirror_root)
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let project_name = rel.split('/').next().unwrap_or_default().to_owned();
        let truth_source = ws_root.join("projects").join(project_name);
        return Some(format!(
            "⚠️ 命中历史镜像目录：{}。该目录不是平台注册的项目真源（陈旧、无在途改动），\
             read/grep/glob 的「文件不存在 / 0 命中」结论可能为假阴性。项目真源应使用：{}。\
             跨项目取证请改用绝对路径并配合 git status/git show 交叉核对。",
            resolved_canon.display(),
            truth_source.display()
        ));
    }

    None
}

/// read/grep/glob 通用告警注入：把 [workspace_path_ambiguity_warning] 的结果合并进 ok payload。
/// 失败分支（ok:false）直接透传，不吞错误。
pub fn attach_path_ambiguity_warning_public(
    mut out: ToolExecutionOutput,
    resolved: &Path,
    workspace_root: &Path,
    home_dir: &Path,
) -> ToolExecutionOutput {
    if !out.ok {
        return out;
    }
    if let Some(warn) = workspace_path_ambiguity_warning(resolved, workspace_root, home_dir) {
        out.content = {
            let mut v: Value = serde_json::from_str(&out.content).unwrap_or(json!({}));
            v["warning"] = json!(warn);
            v.to_string()
        };
    }
    out
}

fn read_file_tail_lines(
    path: &Path,
    tail_count: usize,
    file_bytes: u64,
    canonical: &str,
    note: Option<&str>,
) -> ToolExecutionOutput {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) => return ToolExecutionOutput::err(format!("read file failed: {e}")),
    };
    let cap = tail_count.clamp(1, MAX_READ_LINES);
    let mut reader = BufReader::new(file);
    let mut raw_line = Vec::new();
    let mut ring: std::collections::VecDeque<(usize, String)> =
        std::collections::VecDeque::with_capacity(cap + 1);
    let mut line_no = 0usize;

    loop {
        raw_line.clear();
        let n = match reader.read_until(b'\n', &mut raw_line) {
            Ok(n) => n,
            Err(e) => return ToolExecutionOutput::err(format!("read file failed: {e}")),
        };
        if n == 0 {
            break;
        }
        line_no += 1;
        if line_no <= 4 && raw_line.iter().take(4096).any(|&b| b == 0) {
            return ToolExecutionOutput::err(format!(
                "refusing to read binary file ({file_bytes} bytes): {canonical}"
            ));
        }
        if raw_line.ends_with(b"\n") {
            raw_line.pop();
            if raw_line.ends_with(b"\r") {
                raw_line.pop();
            }
        }
        let formatted = format!("L{line_no}: {}\n", String::from_utf8_lossy(&raw_line));
        if ring.len() == cap {
            ring.pop_front();
        }
        ring.push_back((line_no, formatted));
    }

    let mut chosen: Vec<(usize, String)> = Vec::new();
    let mut byte_total = 0usize;
    for (ln, fmt) in ring.into_iter().rev() {
        if !chosen.is_empty() && byte_total + fmt.len() > MAX_READ_BYTES {
            break;
        }
        byte_total += fmt.len();
        chosen.push((ln, fmt));
    }
    chosen.reverse();

    let start_line = chosen.first().map(|(ln, _)| *ln).unwrap_or(1);
    let end_line = chosen.last().map(|(ln, _)| *ln).unwrap_or(0);
    let truncated = start_line > 1;
    let rendered: String = chosen.into_iter().map(|(_, s)| s).collect();

    let mut payload = json!({
        "ok": true,
        "kind": "text",
        "path": canonical,
        "bytes": file_bytes,
        "total_lines": line_no,
        "start_line": start_line,
        "end_line": end_line,
        "truncated": truncated,
        "content": rendered,
    });
    if let Some(msg) = note {
        payload["note"] = json!(msg);
    }

    ToolExecutionOutput {
        ok: true,
        content: payload.to_string(),
        images: Vec::new(),
        tool_path: Some(canonical.to_owned()),
        tool_paths: Vec::new(),
        fork_done_summary: None,
        compact_applied: None,
        error_code: None,
        spilled_path: None,
    }
}

pub fn execute_read(args: &Value, base_cwd: &Path) -> ToolExecutionOutput {
    let Some(raw_path) = args.get("path").and_then(Value::as_str).map(str::trim) else {
        return ToolExecutionOutput::err("missing required parameter: path");
    };
    if raw_path.is_empty() {
        return ToolExecutionOutput::err("path cannot be empty");
    }
    let path = resolve_path(raw_path, base_cwd);
    if !path.exists() {
        return ToolExecutionOutput::err(format!("file not found: {}", path.display()));
    }
    if path.is_dir() {
        return ToolExecutionOutput::err(format!(
            "{} is a directory; use bash(command='ls -la ...') in a forked session",
            path.display()
        ));
    }

    let canonical = path
        .canonicalize()
        .unwrap_or_else(|_| path.clone())
        .display()
        .to_string();

    if let Some(mime) = image_mime_for_path(&path) {
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(e) => return ToolExecutionOutput::err(format!("stat image failed: {e}")),
        };
        if meta.len() > MAX_IMAGE_BYTES as u64 {
            return ToolExecutionOutput::err(format!(
                "image too large ({} bytes > {} byte limit)",
                meta.len(),
                MAX_IMAGE_BYTES
            ));
        }
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => return ToolExecutionOutput::err(format!("read image failed: {e}")),
        };
        if bytes.len() > MAX_IMAGE_BYTES {
            return ToolExecutionOutput::err(format!(
                "image too large ({} bytes > {} byte limit)",
                bytes.len(),
                MAX_IMAGE_BYTES
            ));
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        return ToolExecutionOutput {
            ok: true,
            content: json!({
                "ok": true,
                "kind": "image",
                "path": canonical,
                "mime_type": mime,
                "bytes": bytes.len(),
                "note": "Image attached to the next user vision frame."
            })
            .to_string(),
            images: vec![ImageAttachment {
                mime_type: mime.to_owned(),
                data_base64: b64,
            }],
            tool_path: Some(canonical),
            tool_paths: Vec::new(),
            fork_done_summary: None,
            compact_applied: None,
            error_code: None,
            spilled_path: None,
        };
    }

    let file = match File::open(&path) {
        Ok(f) => f,
        Err(e) => return ToolExecutionOutput::err(format!("read file failed: {e}")),
    };
    let file_bytes = file.metadata().map(|m| m.len()).unwrap_or(0);

    if let Some(sep) = procfs_nul_text_separator(&path) {
        return execute_read_procfs_nul_text(args, file, &canonical, sep);
    }

    let raw_mode = args.get("raw").and_then(Value::as_bool).unwrap_or(false);
    if raw_mode {
        return execute_read_raw(args, file, file_bytes, &canonical);
    }

    if let Some(tail_count) = args
        .get("tail_lines")
        .and_then(Value::as_u64)
        .filter(|&n| n > 0)
        .map(|n| (n as usize).clamp(1, MAX_READ_LINES))
    {
        return read_file_tail_lines(&path, tail_count, file_bytes, &canonical, None);
    }

    // Optional AST symbol-targeted read (`read(path="...", symbol="Foo::bar")`):
    // locates the exact symbol span including leading doc comments in <1ms.
    let resolved_symbol_span = if let Some(sym_query) = args
        .get("symbol")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if file_bytes <= 2 * 1024 * 1024 {
            match std::fs::read_to_string(&path) {
                Ok(src) => match super::ast_engine::find_symbol_span(&src, &path, sym_query) {
                    Some(span) => Some(span),
                    None => {
                        return ToolExecutionOutput::err(format!(
                            "symbol `{sym_query}` not found in {}; use `symbols(action=\"outline\", path=...)` to inspect available symbols",
                            path.display()
                        ));
                    }
                },
                Err(e) => return ToolExecutionOutput::err(format!("read file failed: {e}")),
            }
        } else {
            return ToolExecutionOutput::err(format!(
                "file too large for symbol lookup ({file_bytes} bytes): {canonical}"
            ));
        }
    } else {
        None
    };

    let start = resolved_symbol_span
        .as_ref()
        .map(|s| s.doc_start_line.max(1))
        .unwrap_or_else(|| {
            args.get("start_line")
                .or_else(|| args.get("offset"))
                .and_then(Value::as_u64)
                .map(|n| n.max(1) as usize)
                .unwrap_or(1)
        });
    let requested_end = resolved_symbol_span
        .as_ref()
        .map(|s| s.end_line.max(start))
        .or_else(|| {
            args.get("end_line")
                .and_then(Value::as_u64)
                .map(|n| n.max(start as u64) as usize)
                .or_else(|| {
                    args.get("limit")
                        .and_then(Value::as_u64)
                        .filter(|&n| n > 0)
                        .map(|limit| start.saturating_add(limit as usize).saturating_sub(1))
                })
        });
    let has_explicit_range = resolved_symbol_span.is_some()
        || requested_end.is_some()
        || args
            .get("start_line")
            .or_else(|| args.get("offset"))
            .is_some();
    let line_cap = if has_explicit_range {
        MAX_READ_LINES
    } else {
        DEFAULT_UNBOUNDED_READ_LINES
    };
    let byte_cap = if has_explicit_range {
        MAX_READ_BYTES
    } else {
        DEFAULT_UNBOUNDED_READ_BYTES
    };
    let max_end = match requested_end {
        Some(req_end) => req_end.min(start.saturating_add(line_cap).saturating_sub(1)),
        None => start.saturating_add(line_cap).saturating_sub(1),
    };

    // Stream line-by-line so reading a slice of a large log/file never buffers the whole file in RAM.
    let mut reader = BufReader::new(file);
    let mut raw_line = Vec::new();
    let mut line_no = 0usize;
    let mut rendered = String::new();
    let mut last_line = start.saturating_sub(1);
    let mut truncated = false;
    let mut eof = false;

    loop {
        raw_line.clear();
        let n = match reader.read_until(b'\n', &mut raw_line) {
            Ok(n) => n,
            Err(e) => return ToolExecutionOutput::err(format!("read file failed: {e}")),
        };
        if n == 0 {
            eof = true;
            break;
        }
        line_no += 1;

        // Guard against binary files (e.g. sqlite DB, executables) on the initial chunk.
        if line_no <= 4 && raw_line.iter().take(4096).any(|&b| b == 0) {
            return ToolExecutionOutput::err(format!(
                "refusing to read binary file ({file_bytes} bytes): {canonical}"
            ));
        }

        if line_no < start {
            continue;
        }
        if line_no > max_end {
            truncated = true;
            break;
        }

        if raw_line.ends_with(b"\n") {
            raw_line.pop();
            if raw_line.ends_with(b"\r") {
                raw_line.pop();
            }
        }
        let line_str = String::from_utf8_lossy(&raw_line);
        let formatted = format!("L{line_no}: {line_str}\n");
        if rendered.len() + formatted.len() > byte_cap && !rendered.is_empty() {
            truncated = true;
            break;
        }
        rendered.push_str(&formatted);
        last_line = line_no;
    }

    // For reasonably sized files (<= 4 MiB), finish counting remaining lines so `total_lines` stays exact.
    const EXACT_LINE_COUNT_LIMIT_BYTES: u64 = 4 * 1024 * 1024;
    let total_lines: Option<usize> = if eof {
        Some(line_no)
    } else if file_bytes <= EXACT_LINE_COUNT_LIMIT_BYTES {
        let mut count = line_no;
        loop {
            raw_line.clear();
            match reader.read_until(b'\n', &mut raw_line) {
                Ok(0) => break,
                Ok(_) => count += 1,
                Err(_) => break,
            }
        }
        Some(count)
    } else {
        None
    };

    if rendered.is_empty() && start > 1 && total_lines.is_some_and(|n| n > 0 && start > n) {
        return read_file_tail_lines(
            &path,
            40,
            file_bytes,
            &canonical,
            Some("requested start_line exceeded EOF; showing last 40 lines"),
        );
    }

    let mut payload = json!({
        "ok": true,
        "kind": "text",
        "path": canonical,
        "bytes": file_bytes,
        "total_lines": total_lines,
        "start_line": start,
        "end_line": last_line,
        "truncated": truncated,
        "content": rendered,
    });
    if let Some(span) = resolved_symbol_span {
        payload["symbol"] = json!(span);
    }
    if truncated {
        payload["hint"] = json!(
            "File truncated; use grep to locate specific matches or pass start_line/end_line to read targeted slices."
        );
    }

    ToolExecutionOutput {
        ok: true,
        content: payload.to_string(),
        images: Vec::new(),
        tool_path: Some(canonical),
        tool_paths: Vec::new(),
        fork_done_summary: None,
        compact_applied: None,
        error_code: None,
        spilled_path: None,
    }
}

fn execute_read_raw(
    args: &Value,
    file: File,
    file_bytes: u64,
    canonical: &str,
) -> ToolExecutionOutput {
    const MAX_RAW_READ_BYTES: usize = 2 * 1024 * 1024;
    let start = args
        .get("start_line")
        .or_else(|| args.get("offset"))
        .and_then(Value::as_u64)
        .map(|n| n.max(1) as usize)
        .unwrap_or(1);
    let requested_end = args
        .get("end_line")
        .and_then(Value::as_u64)
        .map(|n| n.max(start as u64) as usize)
        .or_else(|| {
            args.get("limit")
                .and_then(Value::as_u64)
                .filter(|&n| n > 0)
                .map(|limit| start.saturating_add(limit as usize).saturating_sub(1))
        });

    let mut reader = BufReader::new(file);
    let mut raw_line = Vec::new();
    let mut line_no = 0usize;
    let mut out = String::new();
    let mut truncated = false;

    loop {
        raw_line.clear();
        let n = match reader.read_until(b'\n', &mut raw_line) {
            Ok(n) => n,
            Err(e) => return ToolExecutionOutput::err(format!("read file failed: {e}")),
        };
        if n == 0 {
            break;
        }
        line_no += 1;
        if line_no <= 4 && raw_line.iter().take(4096).any(|&b| b == 0) {
            return ToolExecutionOutput::err(format!(
                "refusing to read binary file ({file_bytes} bytes): {canonical}"
            ));
        }
        if line_no < start {
            continue;
        }
        if requested_end.is_some_and(|end| line_no > end) {
            truncated = true;
            break;
        }
        let piece = String::from_utf8_lossy(&raw_line);
        if out.len() + piece.len() > MAX_RAW_READ_BYTES && !out.is_empty() {
            truncated = true;
            break;
        }
        out.push_str(&piece);
    }

    ToolExecutionOutput {
        ok: true,
        content: json!({
            "ok": true,
            "kind": "text",
            "raw": true,
            "path": canonical,
            "bytes": file_bytes,
            "truncated": truncated,
            "content": out,
        })
        .to_string(),
        images: Vec::new(),
        tool_path: Some(canonical.to_owned()),
        tool_paths: Vec::new(),
        fork_done_summary: None,
        compact_applied: None,
        error_code: None,
        spilled_path: None,
    }
}

fn procfs_nul_text_separator(path: &Path) -> Option<u8> {
    #[cfg(unix)]
    {
        if path.starts_with("/proc") {
            return match path.file_name().and_then(|s| s.to_str()) {
                Some("cmdline") => Some(b' '),
                Some("environ") => Some(b'\n'),
                _ => None,
            };
        }
        None
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn execute_read_procfs_nul_text(
    args: &Value,
    file: File,
    canonical: &str,
    sep: u8,
) -> ToolExecutionOutput {
    let mut raw = Vec::new();
    if let Err(err) = file.take((MAX_READ_BYTES + 1) as u64).read_to_end(&mut raw) {
        return ToolExecutionOutput::err(format!("read file failed: {err}"));
    }
    let bytes_truncated = raw.len() > MAX_READ_BYTES;
    if bytes_truncated {
        raw.truncate(MAX_READ_BYTES);
    }
    while raw.last() == Some(&0) {
        raw.pop();
    }
    for byte in &mut raw {
        if *byte == 0 {
            *byte = sep;
        }
    }

    let raw_len = raw.len();
    let text = String::from_utf8_lossy(&raw);
    let lines: Vec<&str> = if text.is_empty() {
        Vec::new()
    } else {
        text.lines().collect()
    };
    let total_lines = lines.len();

    let mut rendered = String::new();
    let start_line: usize;
    let mut end_line: usize;
    let mut truncated = bytes_truncated;

    if let Some(tail_count) = args
        .get("tail_lines")
        .and_then(Value::as_u64)
        .filter(|&n| n > 0)
        .map(|n| (n as usize).clamp(1, MAX_READ_LINES))
    {
        let skip = total_lines.saturating_sub(tail_count);
        start_line = skip + 1;
        end_line = skip;
        for (idx, line) in lines.iter().enumerate().skip(skip) {
            let line_no = idx + 1;
            let formatted = format!("L{line_no}: {line}\n");
            if rendered.len() + formatted.len() > MAX_READ_BYTES && !rendered.is_empty() {
                truncated = true;
                break;
            }
            rendered.push_str(&formatted);
            end_line = line_no;
        }
        if skip > 0 {
            truncated = true;
        }
    } else {
        let start = args
            .get("start_line")
            .or_else(|| args.get("offset"))
            .and_then(Value::as_u64)
            .map(|n| n.max(1) as usize)
            .unwrap_or(1);
        let requested_end = args
            .get("end_line")
            .and_then(Value::as_u64)
            .map(|n| n.max(start as u64) as usize)
            .or_else(|| {
                args.get("limit")
                    .and_then(Value::as_u64)
                    .filter(|&n| n > 0)
                    .map(|limit| start.saturating_add(limit as usize).saturating_sub(1))
            });
        let has_explicit_range = requested_end.is_some()
            || args
                .get("start_line")
                .or_else(|| args.get("offset"))
                .is_some();
        let line_cap = if has_explicit_range {
            MAX_READ_LINES
        } else {
            DEFAULT_UNBOUNDED_READ_LINES
        };
        let byte_cap = if has_explicit_range {
            MAX_READ_BYTES
        } else {
            DEFAULT_UNBOUNDED_READ_BYTES
        };
        let max_end = match requested_end {
            Some(req_end) => req_end.min(start.saturating_add(line_cap).saturating_sub(1)),
            None => start.saturating_add(line_cap).saturating_sub(1),
        };

        start_line = start;
        end_line = start.saturating_sub(1);
        for (idx, line) in lines.iter().enumerate() {
            let line_no = idx + 1;
            if line_no < start {
                continue;
            }
            if line_no > max_end {
                truncated = true;
                break;
            }
            let formatted = format!("L{line_no}: {line}\n");
            if rendered.len() + formatted.len() > byte_cap && !rendered.is_empty() {
                truncated = true;
                break;
            }
            rendered.push_str(&formatted);
            end_line = line_no;
        }
    }

    let mut payload = json!({
        "ok": true,
        "kind": "text",
        "path": canonical,
        "bytes": raw_len,
        "total_lines": total_lines,
        "start_line": start_line,
        "end_line": end_line,
        "truncated": truncated,
        "content": rendered,
    });
    if truncated {
        payload["hint"] = json!(
            "File truncated; use grep to locate specific matches or pass start_line/end_line to read targeted slices."
        );
    }

    ToolExecutionOutput {
        ok: true,
        content: payload.to_string(),
        images: Vec::new(),
        tool_path: Some(canonical.to_owned()),
        tool_paths: Vec::new(),
        fork_done_summary: None,
        compact_applied: None,
        error_code: None,
        spilled_path: None,
    }
}

pub fn execute_write(args: &Value, base_cwd: &Path) -> ToolExecutionOutput {
    let Some(raw_path) = args.get("path").and_then(Value::as_str).map(str::trim) else {
        return ToolExecutionOutput::err("missing required parameter: path");
    };
    let Some(content) = args.get("content").and_then(Value::as_str) else {
        return ToolExecutionOutput::err("missing required parameter: content");
    };
    if raw_path.is_empty() {
        return ToolExecutionOutput::err("path cannot be empty");
    }
    let path = resolve_path(raw_path, base_cwd);
    if let Err(err) = atomic_write_bytes(&path, content.as_bytes()) {
        return ToolExecutionOutput::err(format!("write failed: {err}"));
    }
    let canonical = path.canonicalize().unwrap_or(path).display().to_string();
    ToolExecutionOutput {
        ok: true,
        content: json!({
            "ok": true,
            "path": canonical,
            "bytes": content.len(),
            "lines": content.lines().count(),
        })
        .to_string(),
        images: Vec::new(),
        tool_path: Some(canonical),
        tool_paths: Vec::new(),
        fork_done_summary: None,
        compact_applied: None,
        error_code: None,
        spilled_path: None,
    }
}

pub fn execute_edit(args: &Value, base_cwd: &Path) -> ToolExecutionOutput {
    let Some(raw_path) = args.get("path").and_then(Value::as_str).map(str::trim) else {
        return ToolExecutionOutput::err("missing required parameter: path");
    };
    if raw_path.is_empty() {
        return ToolExecutionOutput::err("path cannot be empty");
    }

    let specs: Vec<super::edit_engine::SingleEditSpec> = if let Some(edits_val) = args.get("edits")
    {
        match serde_json::from_value::<Vec<super::edit_engine::SingleEditSpec>>(edits_val.clone()) {
            Ok(v) if !v.is_empty() => v,
            Ok(_) => return ToolExecutionOutput::err("edits array cannot be empty"),
            Err(e) => return ToolExecutionOutput::err(format!("invalid `edits` array: {e}")),
        }
    } else {
        let Some(old_text) = args
            .get("old_text")
            .or_else(|| args.get("oldText"))
            .and_then(Value::as_str)
        else {
            return ToolExecutionOutput::err(
                "missing required parameter: old_text (or `edits` array)",
            );
        };
        let Some(new_text) = args
            .get("new_text")
            .or_else(|| args.get("newText"))
            .and_then(Value::as_str)
        else {
            return ToolExecutionOutput::err(
                "missing required parameter: new_text (or `edits` array)",
            );
        };
        let replace_all = args
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let start_line = args
            .get("start_line")
            .and_then(Value::as_u64)
            .map(|n| n as usize);
        let end_line = args
            .get("end_line")
            .and_then(Value::as_u64)
            .map(|n| n as usize);
        vec![super::edit_engine::SingleEditSpec {
            old_text: old_text.to_owned(),
            new_text: new_text.to_owned(),
            replace_all,
            start_line,
            end_line,
        }]
    };

    let path = resolve_path(raw_path, base_cwd);
    let existing = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => return ToolExecutionOutput::err(format!("read failed: {e}")),
    };

    let summary = match super::edit_engine::apply_edits_in_memory(&path, &existing, &specs) {
        Ok(s) => s,
        Err(msg) => return ToolExecutionOutput::err(msg),
    };

    if let Err(err) = atomic_write_bytes(&path, summary.updated_content.as_bytes()) {
        return ToolExecutionOutput::err(format!("write failed: {err}"));
    }
    let symbol_impact =
        super::symbols::compute_edit_symbol_impact(&path, &existing, &summary.updated_content, base_cwd);
    let canonical = path.canonicalize().unwrap_or(path).display().to_string();
    let mut payload = json!({
        "ok": true,
        "path": canonical,
        "replacements": summary.total_replacements,
        "edits_applied": summary.edits_applied,
        "bytes": summary.updated_content.len(),
    });
    if summary.match_modes.len() == 1 && summary.match_modes[0] != "exact" {
        payload["match_mode"] = json!(summary.match_modes[0]);
    } else if summary.match_modes.iter().any(|&m| m != "exact") {
        payload["match_modes"] = json!(summary.match_modes);
    }
    if let Some(impact) = symbol_impact {
        payload["symbol_impact"] = impact;
    }
    ToolExecutionOutput {
        ok: true,
        content: payload.to_string(),
        images: Vec::new(),
        tool_path: Some(canonical),
        tool_paths: Vec::new(),
        fork_done_summary: None,
        compact_applied: None,
        error_code: None,
        spilled_path: None,
    }
}

#[cfg(unix)]
struct ProcessGroupGuard {
    pgid: Option<i32>,
}

#[cfg(unix)]
impl ProcessGroupGuard {
    fn new(pid: Option<u32>) -> Self {
        Self {
            pgid: pid.and_then(|p| i32::try_from(p).ok()).filter(|&p| p > 0),
        }
    }

    /// Send `sig` to the whole process group at most ONCE per guard (consumes the pgid), so a
    /// post-exit SIGKILL followed by `Drop` can never signal a recycled PGID owned by someone else.
    fn kill_group(&mut self, sig: i32) {
        if let Some(pgid) = self.pgid.take() {
            extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            // SAFETY: sends signal solely to the dedicated process group created by
            // `Command::process_group(0)` for this bash invocation.
            unsafe {
                kill(-pgid, sig);
            }
        }
    }
}

#[cfg(unix)]
impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        // SIGKILL (9) reaps any orphaned background subshells/servers left by this bash call.
        self.kill_group(9);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostShellKind {
    /// Standard Unix POSIX bash (`bash -lc`).
    PosixBash,
    /// Windows Git Bash / MSYS2 bash (`bash.exe --noprofile --norc -c`).
    GitBash,
    /// Windows PowerShell fallback (`pwsh.exe` / `powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command`).
    PowerShell,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedShell {
    pub kind: HostShellKind,
    pub program: String,
    pub pre_args: Vec<&'static str>,
    /// Extra directories to prepend to child `PATH` (e.g. Git's `mingw64\bin` and `usr\bin`)
    /// so POSIX coreutils remain on `PATH` under `--noprofile --norc`.
    pub extra_path_dirs: Vec<String>,
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Debug, Default)]
struct WindowsShellEnv {
    explicit_override: String,
    path: String,
    program_files: String,
    program_files_x86: String,
    local_app_data: String,
    user_profile: String,
    program_data: String,
    system_root: String,
}

#[cfg_attr(not(windows), allow(dead_code))]
fn is_windows_wsl_or_system_bash_dir(dir: &str) -> bool {
    let norm = dir
        .trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase();
    if norm.is_empty() {
        return false;
    }
    let last = norm.rsplit('\\').next().unwrap_or(norm.as_str());
    matches!(last, "system32" | "syswow64" | "sysnative" | "windowsapps")
        || norm.contains("\\windows\\system32")
        || norm.contains("\\windows\\syswow64")
        || norm.contains("\\windows\\sysnative")
        || norm.contains("\\microsoft\\windowsapps")
}

#[cfg_attr(not(windows), allow(dead_code))]
fn push_unique_ci(out: &mut Vec<String>, candidate: String) {
    let trimmed = candidate.trim().trim_end_matches(['\\', '/']).to_owned();
    if trimmed.is_empty() {
        return;
    }
    if !out.iter().any(|existing| existing.eq_ignore_ascii_case(&trimmed)) {
        out.push(trimmed);
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn derive_git_root_from_path_dir(dir: &str) -> Option<String> {
    let norm = dir.trim().replace('/', "\\");
    let norm = norm.trim_end_matches('\\');
    let lower = norm.to_ascii_lowercase();
    for suffix in ["\\mingw64\\bin", "\\mingw32\\bin", "\\usr\\bin", "\\cmd", "\\bin"] {
        if lower.ends_with(suffix) && norm.len() > suffix.len() {
            return Some(norm[..norm.len() - suffix.len()].to_owned());
        }
    }
    None
}

#[cfg_attr(not(windows), allow(dead_code))]
fn collect_windows_git_roots(
    env: &WindowsShellEnv,
    is_file: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let mut roots = Vec::new();
    let pf = env.program_files.trim();
    let pf_root = if pf.is_empty() {
        r"C:\Program Files"
    } else {
        pf.trim_end_matches(['\\', '/'])
    };
    push_unique_ci(&mut roots, format!(r"{pf_root}\Git"));

    let pfx86 = env.program_files_x86.trim();
    let pfx86_root = if pfx86.is_empty() {
        r"C:\Program Files (x86)"
    } else {
        pfx86.trim_end_matches(['\\', '/'])
    };
    push_unique_ci(&mut roots, format!(r"{pfx86_root}\Git"));

    let local_app_data = env.local_app_data.trim().trim_end_matches(['\\', '/']);
    if !local_app_data.is_empty() {
        push_unique_ci(&mut roots, format!(r"{local_app_data}\Programs\Git"));
    }
    let user_profile = env.user_profile.trim().trim_end_matches(['\\', '/']);
    if !user_profile.is_empty() {
        push_unique_ci(&mut roots, format!(r"{user_profile}\scoop\apps\git\current"));
    }
    let program_data = env.program_data.trim().trim_end_matches(['\\', '/']);
    if !program_data.is_empty() {
        push_unique_ci(&mut roots, format!(r"{program_data}\scoop\apps\git\current"));
    }

    for dir in env.path.split(';') {
        let dir = dir.trim().trim_end_matches(['\\', '/']);
        if dir.is_empty() || is_windows_wsl_or_system_bash_dir(dir) {
            continue;
        }
        if is_file(&format!(r"{dir}\git.exe")) {
            if let Some(root) = derive_git_root_from_path_dir(dir) {
                push_unique_ci(&mut roots, root);
            }
        }
    }

    push_unique_ci(&mut roots, r"C:\msys64".to_owned());
    push_unique_ci(&mut roots, r"C:\msys32".to_owned());
    roots
}

#[cfg_attr(not(windows), allow(dead_code))]
fn collect_git_extra_path_dirs(
    bash_path: &str,
    is_dir: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let norm = bash_path.trim().replace('/', "\\");
    let Some(parent_idx) = norm.rfind('\\') else {
        return Vec::new();
    };
    let parent_dir = &norm[..parent_idx];
    let mut extra = Vec::new();
    if let Some(root) = derive_git_root_from_path_dir(parent_dir) {
        for sub in [r"mingw64\bin", r"usr\bin"] {
            let dir = format!(r"{root}\{sub}");
            if is_dir(&dir) {
                push_unique_ci(&mut extra, dir);
            }
        }
    } else if is_dir(parent_dir) {
        push_unique_ci(&mut extra, parent_dir.to_owned());
    }
    extra
}

#[cfg_attr(not(windows), allow(dead_code))]
fn select_windows_shell(
    env: &WindowsShellEnv,
    is_file: &dyn Fn(&str) -> bool,
    is_dir: &dyn Fn(&str) -> bool,
) -> Result<ResolvedShell, String> {
    let explicit = env.explicit_override.trim().trim_matches('"');
    if !explicit.is_empty() && is_file(explicit) {
        let base = explicit
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(explicit)
            .to_ascii_lowercase();
        if matches!(
            base.as_str(),
            "pwsh.exe" | "pwsh" | "powershell.exe" | "powershell"
        ) {
            return Ok(ResolvedShell {
                kind: HostShellKind::PowerShell,
                program: explicit.to_owned(),
                pre_args: vec![
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-Command",
                ],
                extra_path_dirs: Vec::new(),
            });
        }
        let pre_args = if matches!(base.as_str(), "sh.exe" | "sh") {
            vec!["-c"]
        } else {
            vec!["--noprofile", "--norc", "-c"]
        };
        return Ok(ResolvedShell {
            kind: HostShellKind::GitBash,
            program: explicit.to_owned(),
            pre_args,
            extra_path_dirs: collect_git_extra_path_dirs(explicit, is_dir),
        });
    }

    let git_roots = collect_windows_git_roots(env, is_file);
    let find_posix = |names: &[&str]| -> Option<String> {
        for root in &git_roots {
            for sub in ["bin", r"usr\bin"] {
                for name in names {
                    let candidate = format!(r"{root}\{sub}\{name}");
                    if is_file(&candidate) {
                        return Some(candidate);
                    }
                }
            }
        }
        for dir in env.path.split(';') {
            let dir = dir.trim().trim_end_matches(['\\', '/']);
            if dir.is_empty() || is_windows_wsl_or_system_bash_dir(dir) {
                continue;
            }
            for name in names {
                let candidate = format!(r"{dir}\{name}");
                if is_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
        None
    };

    if let Some(program) = find_posix(&["bash.exe", "bash"]) {
        let extra_path_dirs = collect_git_extra_path_dirs(&program, is_dir);
        return Ok(ResolvedShell {
            kind: HostShellKind::GitBash,
            program,
            pre_args: vec!["--noprofile", "--norc", "-c"],
            extra_path_dirs,
        });
    }
    if let Some(program) = find_posix(&["sh.exe", "sh"]) {
        let extra_path_dirs = collect_git_extra_path_dirs(&program, is_dir);
        return Ok(ResolvedShell {
            kind: HostShellKind::GitBash,
            program,
            pre_args: vec!["-c"],
            extra_path_dirs,
        });
    }

    // Fallback: PowerShell (`pwsh.exe` first, then built-in Windows `powershell.exe`).
    // Never fall back to `System32\bash.exe` (WSL launcher), which fails under Windows Service /
    // LOCAL SYSTEM with `WSL_E_LOCAL_SYSTEM_NOT_SUPPORTED`.
    for dir in env.path.split(';') {
        let dir = dir.trim().trim_end_matches(['\\', '/']);
        if dir.is_empty() {
            continue;
        }
        let candidate = format!(r"{dir}\pwsh.exe");
        if is_file(&candidate) {
            return Ok(ResolvedShell {
                kind: HostShellKind::PowerShell,
                program: candidate,
                pre_args: vec![
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-Command",
                ],
                extra_path_dirs: Vec::new(),
            });
        }
    }
    let pf = env.program_files.trim();
    let pf_root = if pf.is_empty() {
        r"C:\Program Files"
    } else {
        pf.trim_end_matches(['\\', '/'])
    };
    for sub in [r"PowerShell\7\pwsh.exe", r"PowerShell\7-preview\pwsh.exe"] {
        let candidate = format!(r"{pf_root}\{sub}");
        if is_file(&candidate) {
            return Ok(ResolvedShell {
                kind: HostShellKind::PowerShell,
                program: candidate,
                pre_args: vec![
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-Command",
                ],
                extra_path_dirs: Vec::new(),
            });
        }
    }

    let sys_root = env.system_root.trim();
    let win_root = if sys_root.is_empty() {
        r"C:\Windows"
    } else {
        sys_root.trim_end_matches(['\\', '/'])
    };
    let builtin_ps = format!(r"{win_root}\System32\WindowsPowerShell\v1.0\powershell.exe");
    if is_file(&builtin_ps) {
        return Ok(ResolvedShell {
            kind: HostShellKind::PowerShell,
            program: builtin_ps,
            pre_args: vec![
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
            ],
            extra_path_dirs: Vec::new(),
        });
    }
    for dir in env.path.split(';') {
        let dir = dir.trim().trim_end_matches(['\\', '/']);
        if dir.is_empty() {
            continue;
        }
        let candidate = format!(r"{dir}\powershell.exe");
        if is_file(&candidate) {
            return Ok(ResolvedShell {
                kind: HostShellKind::PowerShell,
                program: candidate,
                pre_args: vec![
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-Command",
                ],
                extra_path_dirs: Vec::new(),
            });
        }
    }

    Err(
        "no usable shell found on Windows (checked Git Bash, MSYS2 bash, pwsh.exe, and powershell.exe; WSL System32\\bash.exe is excluded)".to_owned(),
    )
}

/// Resolve the host shell used by `bash` and shell-based verifiers/triggers.
///
/// - On Unix: standard `bash -lc`.
/// - On Windows: prefers Git Bash / MSYS2 bash (skipping WSL `System32\bash.exe`),
///   falling back to PowerShell (`pwsh.exe` → `powershell.exe`).
pub fn resolve_host_shell() -> Result<ResolvedShell, String> {
    #[cfg(windows)]
    {
        let explicit_override = std::env::var("ASTMORA_BASH_PATH")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| {
                std::env::var("CLAUDE_CODE_GIT_BASH_PATH")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
            })
            .unwrap_or_default();
        let env = WindowsShellEnv {
            explicit_override,
            path: std::env::var("PATH").unwrap_or_default(),
            program_files: std::env::var("ProgramFiles").unwrap_or_default(),
            program_files_x86: std::env::var("ProgramFiles(x86)").unwrap_or_default(),
            local_app_data: std::env::var("LOCALAPPDATA").unwrap_or_default(),
            user_profile: std::env::var("USERPROFILE").unwrap_or_default(),
            program_data: std::env::var("ProgramData").unwrap_or_default(),
            system_root: std::env::var("SystemRoot")
                .or_else(|_| std::env::var("WINDIR"))
                .unwrap_or_default(),
        };
        select_windows_shell(
            &env,
            &|p| Path::new(p).is_file(),
            &|p| Path::new(p).is_dir(),
        )
    }
    #[cfg(not(windows))]
    {
        Ok(ResolvedShell {
            kind: HostShellKind::PosixBash,
            program: "bash".to_owned(),
            pre_args: vec!["-lc"],
            extra_path_dirs: Vec::new(),
        })
    }
}

fn prepare_shell_command_arg(shell: &ResolvedShell, command: &str) -> String {
    match shell.kind {
        HostShellKind::PowerShell => format!(
            "$ProgressPreference = 'SilentlyContinue'; [Console]::InputEncoding = [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); $OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n{command}"
        ),
        HostShellKind::PosixBash | HostShellKind::GitBash => command.to_owned(),
    }
}

fn merge_extra_path_dirs(base_path: &str, extra_dirs: &[String], sep: char) -> String {
    let mut parts: Vec<String> = Vec::new();
    for dir in extra_dirs {
        push_unique_ci(&mut parts, dir.clone());
    }
    for existing in base_path.split(sep) {
        let trimmed = existing.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !parts.iter().any(|p| p.eq_ignore_ascii_case(trimmed)) {
            parts.push(trimmed.to_owned());
        }
    }
    parts.join(&sep.to_string())
}

fn apply_resolved_shell_env(
    cmd: &mut tokio::process::Command,
    shell: &ResolvedShell,
    extra_env: Option<&BTreeMap<String, String>>,
) {
    if shell.kind == HostShellKind::GitBash {
        cmd.env("CHERE_INVOKING", "1");
        let has_override = |key: &str| {
            extra_env.is_some_and(|map| map.keys().any(|k| k.eq_ignore_ascii_case(key)))
        };
        if !has_override("PYTHONUTF8") {
            cmd.env("PYTHONUTF8", "1");
        }
        if !has_override("PYTHONIOENCODING") {
            cmd.env("PYTHONIOENCODING", "utf-8");
        }
        if !has_override("LANG") {
            cmd.env("LANG", "C.UTF-8");
        }
    }
    if !shell.extra_path_dirs.is_empty() {
        let sep = if cfg!(windows) { ';' } else { ':' };
        let base_path = extra_env
            .and_then(|map| {
                map.iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
                    .map(|(_, v)| v.clone())
            })
            .unwrap_or_else(|| std::env::var("PATH").unwrap_or_default());
        let merged = merge_extra_path_dirs(&base_path, &shell.extra_path_dirs, sep);
        cmd.env("PATH", merged);
    }
}

/// Build a `tokio::process::Command` configured for the resolved host shell (Git Bash or
/// PowerShell on Windows, `bash -lc` on Unix).
pub fn build_tokio_shell_command(
    command: &str,
) -> Result<(tokio::process::Command, ResolvedShell), String> {
    let shell = resolve_host_shell()?;
    let mut cmd = tokio::process::Command::new(&shell.program);
    cmd.args(&shell.pre_args)
        .arg(prepare_shell_command_arg(&shell, command));
    apply_resolved_shell_env(&mut cmd, &shell, None);
    Ok((cmd, shell))
}

/// Decode subprocess stdout/stderr bytes cleanly, handling Windows UTF-16LE output (both with
/// BOM and BOM-less, such as WSL/system error messages) without emitting `\u0000` mojibake.
pub(crate) fn decode_process_output_bytes(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    if bytes.len() >= 2 && bytes.len() % 2 == 0 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return std::borrow::Cow::Owned(String::from_utf16_lossy(&units));
    }
    if bytes.len() >= 4 && bytes.len() % 2 == 0 && bytes.contains(&0) {
        let sample_len = bytes.len().min(512) & !1;
        let mut odd_zeros = 0usize;
        let mut even_zeros = 0usize;
        for chunk in bytes[..sample_len].chunks_exact(2) {
            if chunk[0] == 0 {
                even_zeros += 1;
            }
            if chunk[1] == 0 {
                odd_zeros += 1;
            }
        }
        if odd_zeros >= 2 && odd_zeros > even_zeros.saturating_mul(4) {
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let decoded = String::from_utf16_lossy(&units);
            return std::borrow::Cow::Owned(decoded.trim_end_matches('\0').to_owned());
        }
    }
    String::from_utf8_lossy(bytes)
}

pub async fn execute_bash(
    args: &Value,
    base_cwd: &Path,
    cancel_rx: Option<&mut watch::Receiver<bool>>,
) -> ToolExecutionOutput {
    execute_bash_with_sandbox(args, base_cwd, cancel_rx, None).await
}

pub async fn execute_bash_with_sandbox(
    args: &Value,
    base_cwd: &Path,
    cancel_rx: Option<&mut watch::Receiver<bool>>,
    sandbox: Option<&SandboxConfig>,
) -> ToolExecutionOutput {
    let empty_env = BTreeMap::new();
    execute_bash_with_env_and_redaction(args, base_cwd, cancel_rx, sandbox, &empty_env, &[]).await
}

pub async fn execute_bash_with_env_and_redaction(
    args: &Value,
    base_cwd: &Path,
    cancel_rx: Option<&mut watch::Receiver<bool>>,
    sandbox: Option<&SandboxConfig>,
    extra_env: &BTreeMap<String, String>,
    redact_secrets: &[(String, String)],
) -> ToolExecutionOutput {
    execute_bash_streaming(
        args,
        base_cwd,
        cancel_rx,
        sandbox,
        extra_env,
        redact_secrets,
        None,
    )
    .await
}

const STREAM_FLUSH_INTERVAL: Duration = Duration::from_millis(120);
const STREAM_FLUSH_CHUNK_BYTES: usize = 2048;
const MAX_CAPTURED_STREAM_BYTES: usize = 16 * 1024 * 1024;
/// Phase 1: after the child exits, how long we wait for the stdio pipes to reach EOF. Normal
/// commands finish in <1ms; only orphans that inherited the pipe write-ends keep them open.
const POST_EXIT_PIPE_GRACE: Duration = Duration::from_millis(200);
/// Phase 2: after SIGKILLing the process group, a short extra drain window before we give up on
/// writers that escaped the group (e.g. `setsid` children) and simply abort the drain tasks.
const POST_EXIT_KILL_DRAIN: Duration = Duration::from_millis(150);

/// Await both pipe-drain tasks to completion, cancel-safe: each `JoinHandle` is taken out of its
/// `Option` the moment it finishes, so a second call after a Phase-1 timeout never re-polls an
/// already-completed handle (which would panic inside Tokio). Returns `true` if both finished.
async fn await_stream_tasks(
    stdout_task: &mut Option<tokio::task::JoinHandle<()>>,
    stderr_task: &mut Option<tokio::task::JoinHandle<()>>,
) {
    let out_fut = async {
        if let Some(h) = stdout_task.as_mut() {
            let _ = h.await;
            *stdout_task = None;
        }
    };
    let err_fut = async {
        if let Some(h) = stderr_task.as_mut() {
            let _ = h.await;
            *stderr_task = None;
        }
    };
    tokio::join!(out_fut, err_fut);
}

pub async fn execute_bash_streaming(
    args: &Value,
    base_cwd: &Path,
    mut cancel_rx: Option<&mut watch::Receiver<bool>>,
    sandbox: Option<&SandboxConfig>,
    extra_env: &BTreeMap<String, String>,
    redact_secrets: &[(String, String)],
    output_tx: Option<mpsc::UnboundedSender<(String, String)>>,
) -> ToolExecutionOutput {
    if cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
        return ToolExecutionOutput::err("bash cancelled");
    }
    let Some(command) = args.get("command").and_then(Value::as_str) else {
        return ToolExecutionOutput::err("missing required parameter: command");
    };
    if command.trim().is_empty() {
        return ToolExecutionOutput::err("command cannot be empty");
    }
    // Defense-in-depth read-only git worktree mutation guard: even direct `execute_bash*` callers
    // outside `Runtime::enforce_security_policy` cannot mutate the main git working tree when a
    // read-only sandbox, tool `read_only: true` flag, or `ASTMORA_READ_ONLY_GIT_GUARD=1` is active.
    let git_guard_active =
        sandbox.is_some_and(|sb| sb.level == super::sandbox::SandboxLevel::ReadOnly)
            || args
                .get("read_only")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            || extra_env
                .get(super::security::READ_ONLY_GIT_GUARD_ENV)
                .is_some_and(|v| super::security::parse_env_bool(Some(v)))
            || super::security::is_read_only_git_guard_env_enabled();
    if git_guard_active {
        if let Some(violation) = super::security::detect_mutating_git_command(command) {
            return ToolExecutionOutput::err(violation.reason);
        }
    }
    let cwd = args
        .get("cwd")
        .and_then(Value::as_str)
        .map(|raw| resolve_path(raw, base_cwd))
        .unwrap_or_else(|| base_cwd.to_path_buf());
    if !cwd.is_dir() {
        return ToolExecutionOutput::err(format!("cwd is not a directory: {}", cwd.display()));
    }
    let timeout_secs = args
        .get("timeout")
        .or_else(|| args.get("timeout_sec"))
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_EXEC_TIMEOUT_SECS)
        .clamp(1, MAX_EXEC_TIMEOUT_SECS);
    let docker_cfg = docker_exec_config();
    let prepared_sandbox = if docker_cfg.is_some() {
        None
    } else {
        sandbox.and_then(prepare_sandbox)
    };
    let command_wrapper = if docker_cfg.is_some() {
        None
    } else {
        sandbox.and_then(|cfg| prepare_command_wrapper(cfg, false))
    };

    let (mut cmd, resolved_shell, is_docker_exec) =
        if let Some((container_id, container_workdir, host_workdir)) = docker_cfg {
            let mapped_cwd = map_host_cwd_to_docker(
                &cwd,
                base_cwd,
                &container_workdir,
                host_workdir.as_deref(),
            );
            let mut c = tokio::process::Command::new("docker");
            c.arg("exec").arg("-w").arg(&mapped_cwd);
            let has_git_cfg = extra_env
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("GIT_CONFIG_COUNT"));
            if !has_git_cfg {
                // Bind-mounted host workspaces inside root containers trigger Git's
                // dubious-ownership guard (exit 128) on `git diff`/`git status`;
                // pass safe.directory=* via env without mutating container dotfiles.
                c.arg("-e")
                    .arg("GIT_CONFIG_COUNT=1")
                    .arg("-e")
                    .arg("GIT_CONFIG_KEY_0=safe.directory")
                    .arg("-e")
                    .arg("GIT_CONFIG_VALUE_0=*");
            }
            for (k, v) in extra_env {
                c.arg("-e").arg(format!("{k}={v}"));
            }
            c.arg(&container_id).arg("bash").arg("-lc").arg(command);
            (c, None, true)
        } else if let Some(wrapper) = command_wrapper {
            let mut c = tokio::process::Command::new(wrapper.program);
            c.args(wrapper.prefix_args)
                .arg("bash")
                .arg("-lc")
                .arg(command);
            (c, None, false)
        } else {
            let shell = match resolve_host_shell() {
                Ok(s) => s,
                Err(err) => return ToolExecutionOutput::err(format!("bash failed: {err}")),
            };
            let mut c = tokio::process::Command::new(&shell.program);
            c.args(&shell.pre_args)
                .arg(prepare_shell_command_arg(&shell, command));
            (c, Some(shell), false)
        };
    scrub_sensitive_host_env_tokio(&mut cmd);
    cmd.current_dir(&cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if !is_docker_exec && !extra_env.is_empty() {
        cmd.envs(extra_env);
    }
    if let Some(ref shell) = resolved_shell {
        apply_resolved_shell_env(&mut cmd, shell, Some(extra_env));
    }
    #[cfg(unix)]
    {
        cmd.process_group(0);
        if let Some(sb) = prepared_sandbox {
            // SAFETY: `PreparedSandbox::apply_in_child` only invokes async-signal-safe
            // OS syscalls (`syscall`, `open`, `close`, `prctl`) with zero heap allocations.
            unsafe {
                cmd.pre_exec(move || sb.apply_in_child());
            }
        }
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => return ToolExecutionOutput::err(format!("bash failed: {err}")),
    };
    let _containment = ChildContainmentGuard::attach(child.id());
    #[cfg(unix)]
    let mut pg_guard = ProcessGroupGuard::new(child.id());

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let redactions_vec = redact_secrets.to_vec();
    let stdout_buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let stderr_buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    // Wrapped in `Option` from the start so the post-exit drain can consume each handle exactly
    // once (see `await_stream_tasks`); cancel/err/timeout branches keep plain `abort()` semantics.
    let mut stdout_task = Some(tokio::spawn(drain_child_stream(
        stdout_pipe,
        "stdout",
        redactions_vec.clone(),
        output_tx.clone(),
        std::sync::Arc::clone(&stdout_buf),
    )));
    let mut stderr_task = Some(tokio::spawn(drain_child_stream(
        stderr_pipe,
        "stderr",
        redactions_vec,
        output_tx,
        std::sync::Arc::clone(&stderr_buf),
    )));

    let wait_cancel = async {
        match cancel_rx.as_mut() {
            Some(rx) => loop {
                if *rx.borrow() {
                    break;
                }
                if rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            },
            None => std::future::pending::<()>().await,
        }
    };

    let wait_outcome = tokio::select! {
        biased;
        () = wait_cancel => {
            let _ = child.kill().await;
            if let Some(h) = stdout_task.take() { h.abort(); }
            if let Some(h) = stderr_task.take() { h.abort(); }
            return ToolExecutionOutput::err("bash cancelled");
        }
        res = tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait()) => res,
    };

    let status = match wait_outcome {
        Ok(Ok(status)) => status,
        Ok(Err(err)) => {
            if let Some(h) = stdout_task.take() {
                h.abort();
            }
            if let Some(h) = stderr_task.take() {
                h.abort();
            }
            return ToolExecutionOutput::err(format!("bash failed: {err}"));
        }
        Err(_) => {
            #[cfg(unix)]
            pg_guard.kill_group(9);
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(150), async {
                if let Some(h) = stdout_task.as_mut() {
                    let _ = h.await;
                }
                if let Some(h) = stderr_task.as_mut() {
                    let _ = h.await;
                }
            })
            .await;
            if let Some(h) = stdout_task.take() {
                h.abort();
            }
            if let Some(h) = stderr_task.take() {
                h.abort();
            }

            let stdout_bytes =
                std::mem::take(&mut *stdout_buf.lock().unwrap_or_else(|e| e.into_inner()));
            let stderr_bytes =
                std::mem::take(&mut *stderr_buf.lock().unwrap_or_else(|e| e.into_inner()));
            let content = format_bash_output_payload(
                &stdout_bytes,
                &stderr_bytes,
                redact_secrets,
                json!({
                    "ok": false,
                    "timed_out": true,
                    "timeout_secs": timeout_secs,
                    "cwd": cwd.display().to_string(),
                    "error": format!("bash timed out after {timeout_secs}s"),
                }),
            );
            return ToolExecutionOutput {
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
        }
    };

    // Two-phase bounded post-exit pipe drain. The child has exited, but background orphans that
    // inherited the pipe write-ends keep them open, so an unbounded `stdout_task.await` would
    // hang forever and bypass both `timeout` and `ProcessGroupGuard::drop`.
    //   Phase 1: short grace — normal commands complete in <1ms.
    //   Phase 2: SIGKILL the process group (breaks same-pg orphan loops) and drain briefly again.
    //   Fallback: writers escaped the group (`setsid`) or non-unix — abort drain tasks, keep the
    //             output captured so far and flag `detached_pipe_fds: true`.
    let mut detached_pipe_fds = false;
    if tokio::time::timeout(
        POST_EXIT_PIPE_GRACE,
        await_stream_tasks(&mut stdout_task, &mut stderr_task),
    )
    .await
    .is_err()
    {
        #[cfg(unix)]
        pg_guard.kill_group(9);
        if tokio::time::timeout(
            POST_EXIT_KILL_DRAIN,
            await_stream_tasks(&mut stdout_task, &mut stderr_task),
        )
        .await
        .is_err()
        {
            if let Some(h) = stdout_task.take() {
                h.abort();
            }
            if let Some(h) = stderr_task.take() {
                h.abort();
            }
            detached_pipe_fds = true;
        }
    }
    let stdout_bytes = std::mem::take(&mut *stdout_buf.lock().unwrap_or_else(|e| e.into_inner()));
    let stderr_bytes = std::mem::take(&mut *stderr_buf.lock().unwrap_or_else(|e| e.into_inner()));

    let exit_code = status.code().unwrap_or(-1);
    let ok = status.success();
    let mut payload = json!({
        "ok": ok,
        "cwd": cwd.display().to_string(),
        "exit_code": exit_code,
    });
    if detached_pipe_fds {
        payload["detached_pipe_fds"] = json!(true);
    }
    let content = format_bash_output_payload(&stdout_bytes, &stderr_bytes, redact_secrets, payload);
    ToolExecutionOutput {
        ok,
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

fn format_bash_output_payload(
    stdout_bytes: &[u8],
    stderr_bytes: &[u8],
    redact_secrets: &[(String, String)],
    mut payload: Value,
) -> String {
    let raw_stdout_lossy = decode_process_output_bytes(stdout_bytes);
    let raw_stderr_lossy = decode_process_output_bytes(stderr_bytes);
    let raw_stdout = if redact_secrets.is_empty() {
        raw_stdout_lossy
    } else {
        std::borrow::Cow::Owned(redact_secrets_in_text(&raw_stdout_lossy, redact_secrets))
    };
    let raw_stderr = if redact_secrets.is_empty() {
        raw_stderr_lossy
    } else {
        std::borrow::Cow::Owned(redact_secrets_in_text(&raw_stderr_lossy, redact_secrets))
    };
    let needs_spill =
        raw_stdout.len() > MAX_EXEC_OUTPUT_BYTES || raw_stderr.len() > MAX_EXEC_OUTPUT_BYTES;
    let spill_path = if needs_spill {
        write_exec_spill_log(&raw_stdout, &raw_stderr)
    } else {
        None
    };
    let (stdout, stdout_trunc) = truncate_head_tail_utf8(
        &raw_stdout,
        EXEC_HEAD_BYTES,
        EXEC_TAIL_BYTES,
        spill_path.as_deref(),
    );
    let (stderr, stderr_trunc) = truncate_head_tail_utf8(
        &raw_stderr,
        EXEC_HEAD_BYTES,
        EXEC_TAIL_BYTES,
        spill_path.as_deref(),
    );
    payload["stdout"] = json!(stdout);
    payload["stderr"] = json!(stderr);
    let cmd_ok = payload.get("ok").and_then(Value::as_bool).unwrap_or(true);
    let masked_test_fail =
        cmd_ok && super::bash_condenser::detect_masked_test_failure(&raw_stdout, &raw_stderr);
    if !cmd_ok || masked_test_fail {
        if let Some(digest) =
            super::bash_condenser::extract_failure_digest(&raw_stdout, &raw_stderr)
        {
            payload["failure_digest"] = json!(digest);
        }
        if masked_test_fail {
            payload["warning"] = json!(
                "Command exited 0 (likely masked by a shell pipe such as `| tail` or `| head`), but output contains test failures."
            );
        }
    }
    if (stdout_trunc || stderr_trunc) && spill_path.is_some() {
        payload["full_output_path"] = json!(spill_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default());
    }
    payload.to_string()
}

async fn drain_child_stream<R: AsyncRead + Unpin>(
    pipe: Option<R>,
    stream_name: &'static str,
    redactions: Vec<(String, String)>,
    output_tx: Option<mpsc::UnboundedSender<(String, String)>>,
    shared_buf: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
) {
    let Some(mut reader) = pipe else {
        return;
    };
    let mut pending = Vec::new();
    let mut last_flush = tokio::time::Instant::now();
    let mut buf = [0u8; 4096];

    loop {
        let read_res = if output_tx.is_some() && !pending.is_empty() {
            match tokio::time::timeout(STREAM_FLUSH_INTERVAL, reader.read(&mut buf)).await {
                Ok(r) => r,
                Err(_) => {
                    flush_stream_delta(&mut pending, false, stream_name, &redactions, &output_tx);
                    last_flush = tokio::time::Instant::now();
                    continue;
                }
            }
        } else {
            reader.read(&mut buf).await
        };

        let n = match read_res {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        {
            let mut guard = shared_buf.lock().unwrap_or_else(|e| e.into_inner());
            if guard.len() < MAX_CAPTURED_STREAM_BYTES {
                let take = (MAX_CAPTURED_STREAM_BYTES - guard.len()).min(n);
                guard.extend_from_slice(&buf[..take]);
            }
        }
        if output_tx.is_some() {
            pending.extend_from_slice(&buf[..n]);
            if pending.len() >= STREAM_FLUSH_CHUNK_BYTES
                || last_flush.elapsed() >= STREAM_FLUSH_INTERVAL
            {
                flush_stream_delta(&mut pending, false, stream_name, &redactions, &output_tx);
                last_flush = tokio::time::Instant::now();
            }
        }
    }

    if output_tx.is_some() && !pending.is_empty() {
        flush_stream_delta(&mut pending, true, stream_name, &redactions, &output_tx);
    }
}

fn flush_stream_delta(
    pending: &mut Vec<u8>,
    eof: bool,
    stream_name: &str,
    redactions: &[(String, String)],
    output_tx: &Option<mpsc::UnboundedSender<(String, String)>>,
) {
    let Some(ref tx) = output_tx else {
        pending.clear();
        return;
    };
    if pending.is_empty() {
        return;
    }
    let text = if eof {
        let s = decode_process_output_bytes(pending).into_owned();
        pending.clear();
        s
    } else {
        match std::str::from_utf8(pending) {
            Ok(s) => {
                let out = s.to_owned();
                pending.clear();
                out
            }
            Err(err) => {
                let valid = err.valid_up_to();
                if err.error_len().is_none() {
                    if valid == 0 {
                        return;
                    }
                    let out = String::from_utf8_lossy(&pending[..valid]).into_owned();
                    pending.drain(..valid);
                    out
                } else {
                    let out = String::from_utf8_lossy(pending).into_owned();
                    pending.clear();
                    out
                }
            }
        }
    };
    if text.is_empty() {
        return;
    }
    let clean = if redactions.is_empty() {
        text
    } else {
        redact_secrets_in_text(&text, redactions)
    };
    let _ = tx.send((stream_name.to_owned(), clean));
}

const SKIP_WALK_DIRS: &[&str] = &[
    ".git",
    ".astmora",
    ".worktrees",
    ".idea",
    ".gradle",
    "target",
    "node_modules",
    ".data",
    "__pycache__",
    ".venv",
    "venv",
    ".next",
    "dist",
    "build",
];

const GLOB_RG_TIMEOUT: Duration = Duration::from_secs(15);
const GREP_RG_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_WALK_VISITED_ENTRIES: usize = 100_000;
const MAX_FALLBACK_GREP_VISITED_ENTRIES: usize = 250_000;
const MAX_RG_STDERR_BYTES: usize = 16 * 1024;

fn is_filesystem_root(path: &Path) -> bool {
    #[cfg(unix)]
    {
        path == Path::new("/") || path.canonicalize().ok().as_deref() == Some(Path::new("/"))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

fn is_linux_virtual_fs_dir(path: &Path) -> bool {
    #[cfg(unix)]
    {
        matches!(path.to_str(), Some("/proc" | "/sys" | "/dev" | "/run"))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

fn apply_root_fs_rg_guards(cmd: &mut std::process::Command, root: &Path) {
    if is_filesystem_root(root) {
        cmd.args([
            "--one-file-system",
            "--glob",
            "!/proc/**",
            "--glob",
            "!/sys/**",
            "--glob",
            "!/dev/**",
            "--glob",
            "!/run/**",
        ]);
    }
}

struct StreamingRgResult {
    lines: Vec<String>,
    truncated: bool,
    #[allow(dead_code)]
    timed_out: bool,
    exit_code: Option<i32>,
    stderr: String,
}

fn run_rg_streaming(
    mut cmd: std::process::Command,
    max_lines: usize,
    max_bytes: usize,
    timeout: Duration,
    capture_stderr: bool,
) -> Result<StreamingRgResult, std::io::Error> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(if capture_stderr {
            Stdio::piped()
        } else {
            Stdio::null()
        });

    let mut child = cmd.spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "missing rg stdout"))?;
    let stderr_handle = child.stderr.take().map(|mut err_pipe| {
        std::thread::spawn(move || {
            let mut captured = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                match err_pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if captured.len() < MAX_RG_STDERR_BYTES {
                            let take = (MAX_RG_STDERR_BYTES - captured.len()).min(n);
                            captured.extend_from_slice(&chunk[..take]);
                        }
                    }
                }
            }
            String::from_utf8_lossy(&captured).into_owned()
        })
    });

    let (tx, rx) = std::sync::mpsc::sync_channel::<String>(256);
    let stdout_handle = std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line_res in reader.lines() {
            match line_res {
                Ok(line) => {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let deadline = Instant::now() + timeout;
    let mut lines = Vec::new();
    let mut byte_total = 0usize;
    let mut truncated = false;
    let mut timed_out = false;

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            timed_out = true;
            truncated = true;
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(line) => {
                if lines.len() >= max_lines || byte_total.saturating_add(line.len()) > max_bytes {
                    truncated = true;
                    break;
                }
                byte_total += line.len() + 1;
                lines.push(line);
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                timed_out = true;
                truncated = true;
                break;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    drop(rx);
    if truncated || timed_out {
        let _ = child.kill();
    }
    let exit_code = child.wait().ok().and_then(|s| s.code());
    let _ = stdout_handle.join();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    Ok(StreamingRgResult {
        lines,
        truncated,
        timed_out,
        exit_code,
        stderr,
    })
}

/// Fast read-only workspace file finder (`rg --files` when installed, pure-Rust walker fallback).
pub fn execute_glob(args: &Value, base_cwd: &Path) -> ToolExecutionOutput {
    let Some(pattern) = args
        .get("pattern")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return ToolExecutionOutput::err("missing required parameter: pattern");
    };
    let search_root = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|p| resolve_path(p, base_cwd))
        .unwrap_or_else(|| base_cwd.to_path_buf());
    if !search_root.exists() {
        return ToolExecutionOutput::err(format!("path not found: {}", search_root.display()));
    }
    if !search_root.is_dir() {
        return ToolExecutionOutput::err(format!("not a directory: {}", search_root.display()));
    }
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map(|v| (v as usize).clamp(1, 500))
        .unwrap_or(200);

    const MAX_GLOB_CANDIDATES: usize = 5000;
    const MAX_GLOB_STDOUT_BYTES: usize = 8 * 1024 * 1024;
    // Prefer `rg --files` with streaming early-stop & timeout; fallback to bounded pure-Rust walk.
    let mut cmd = std::process::Command::new("rg");
    cmd.arg("--files")
        .arg("--glob")
        .arg(pattern)
        .arg("--glob")
        .arg("!.git/**")
        .arg("--glob")
        .arg("!.data/**")
        .arg("--glob")
        .arg("!.astmora/**");
    apply_root_fs_rg_guards(&mut cmd, &search_root);
    cmd.current_dir(&search_root);

    let mut candidate_cap_hit = false;
    let mut matched: Vec<(String, std::time::SystemTime)> = match run_rg_streaming(
        cmd,
        MAX_GLOB_CANDIDATES,
        MAX_GLOB_STDOUT_BYTES,
        GLOB_RG_TIMEOUT,
        false,
    ) {
        Ok(res)
            if res.exit_code == Some(0)
                || res.exit_code == Some(1)
                || res.truncated
                || !res.lines.is_empty() =>
        {
            candidate_cap_hit = res.truncated;
            let mut rows = Vec::with_capacity(res.lines.len());
            for rel in res.lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
                let mtime = std::fs::metadata(search_root.join(rel))
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                rows.push((rel.to_owned(), mtime));
            }
            rows
        }
        _ => {
            let mut acc = Vec::new();
            let mut budget = WalkBudget::new(MAX_WALK_VISITED_ENTRIES, GLOB_RG_TIMEOUT);
            walk_files_for_glob(
                &search_root,
                &search_root,
                pattern,
                &mut acc,
                MAX_GLOB_CANDIDATES + 1,
                &mut budget,
            );
            if acc.len() > MAX_GLOB_CANDIDATES {
                candidate_cap_hit = true;
                acc.truncate(MAX_GLOB_CANDIDATES);
            } else if budget.truncated {
                candidate_cap_hit = true;
            }
            acc
        }
    };

    // Newest modified files first for relevant workspace search.
    matched.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    // FFF-style fuzzy path fallback: if `pattern` has no glob metacharacters (`* ? [ {`) and
    // yielded 0 exact hits, scan workspace files and rank by fuzzy subsequence / segment score.
    let mut fuzzy_used = false;
    let has_glob_meta = pattern.contains(['*', '?', '[', '{']);
    if matched.is_empty() && !has_glob_meta {
        let mut all_files: Vec<(String, std::time::SystemTime)> = Vec::new();
        let mut cmd_all = std::process::Command::new("rg");
        cmd_all
            .arg("--files")
            .arg("--glob")
            .arg("!.git/**")
            .arg("--glob")
            .arg("!.data/**")
            .arg("--glob")
            .arg("!.astmora/**");
        apply_root_fs_rg_guards(&mut cmd_all, &search_root);
        cmd_all.current_dir(&search_root);
        if let Ok(res) = run_rg_streaming(
            cmd_all,
            MAX_GLOB_CANDIDATES,
            MAX_GLOB_STDOUT_BYTES,
            GLOB_RG_TIMEOUT,
            false,
        ) {
            for rel in res.lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
                let mtime = std::fs::metadata(search_root.join(rel))
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                all_files.push((rel.to_owned(), mtime));
            }
        } else {
            let mut budget = WalkBudget::new(MAX_WALK_VISITED_ENTRIES, GLOB_RG_TIMEOUT);
            walk_files_for_glob(
                &search_root,
                &search_root,
                "**/*",
                &mut all_files,
                MAX_GLOB_CANDIDATES,
                &mut budget,
            );
        }

        let mut scored: Vec<(i32, std::time::SystemTime, String)> = all_files
            .into_iter()
            .filter_map(|(rel, mtime)| {
                fuzzy_path_score(pattern, &rel).map(|score| (score, mtime, rel))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
        if !scored.is_empty() {
            fuzzy_used = true;
            matched = scored.into_iter().map(|(_, m, r)| (r, m)).collect();
        }
    }

    let total_found = matched.len();
    let truncated = candidate_cap_hit || total_found > limit;
    let files: Vec<String> = matched.into_iter().take(limit).map(|(p, _)| p).collect();

    let mut payload = json!({
        "ok": true,
        "base": search_root.display().to_string(),
        "pattern": pattern,
        "count": files.len(),
        "total_found": total_found,
        "truncated": truncated,
        "files": files,
    });
    if fuzzy_used {
        payload["match_mode"] = json!("fuzzy");
    }
    ToolExecutionOutput::ok_json(payload)
}

/// FFF-style fuzzy file path scorer (higher is better; `None` if query is not a subsequence).
fn fuzzy_path_score(query: &str, rel_path: &str) -> Option<i32> {
    let q_lower: Vec<char> = query.trim().to_ascii_lowercase().chars().collect();
    if q_lower.is_empty() {
        return None;
    }
    let p_lower_str = rel_path.to_ascii_lowercase();
    let basename = p_lower_str.rsplit('/').next().unwrap_or(&p_lower_str);

    // Tier boosts: exact basename / prefix / substring
    let mut score = if basename == q_lower.iter().collect::<String>() {
        10_000
    } else if basename.starts_with(&q_lower.iter().collect::<String>()) {
        6_000
    } else if basename.contains(&q_lower.iter().collect::<String>()) {
        4_000
    } else if p_lower_str.contains(&q_lower.iter().collect::<String>()) {
        2_500
    } else {
        0
    };

    // Subsequence match over path characters with word-boundary & consecutive bonuses.
    let p_chars: Vec<char> = p_lower_str.chars().collect();
    let mut qi = 0usize;
    let mut last_match_idx: Option<usize> = None;
    for (pi, &ch) in p_chars.iter().enumerate() {
        if qi < q_lower.len() && ch == q_lower[qi] {
            score += 20;
            if let Some(prev) = last_match_idx {
                if pi == prev + 1 {
                    score += 35; // contiguous run
                }
            }
            if pi == 0 || matches!(p_chars[pi - 1], '/' | '_' | '-' | '.') {
                score += 40; // segment/word boundary
            }
            last_match_idx = Some(pi);
            qi += 1;
        }
    }
    if qi < q_lower.len() {
        return None;
    }
    // Prefer shorter paths & source files over tests/docs
    score -= (p_chars.len() as i32).min(400);
    let tier = super::context::repo_path_priority_tier(rel_path) as i32;
    score -= tier * 150;
    Some(score)
}

fn grep_line_file_key(line: &str) -> Option<&str> {
    if line == "--" {
        return None;
    }
    let bytes = line.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if (b == b':' || b == b'-') && idx > 0 {
            let after = &line[idx + 1..];
            let sep2 = after.find(|c: char| !c.is_ascii_digit());
            if let Some(pos) = sep2 {
                if pos > 0 && after.as_bytes()[pos] == b {
                    return Some(&line[..idx]);
                }
            }
        }
    }
    None
}

/// Fast read-only content search (`rg` when available, pure-Rust recursive scanner fallback).
pub fn execute_grep(args: &Value, base_cwd: &Path) -> ToolExecutionOutput {
    const MAX_DIR_GREP_SCAN_LINES: usize = 4000;
    const MAX_DIR_GREP_SCAN_BYTES: usize = 512 * 1024;
    const BALANCED_INLINE_BYTES: usize = 14 * 1024;
    const BALANCED_PER_FILE_CAP: usize = 12;

    let Some(pattern) = args
        .get("pattern")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return ToolExecutionOutput::err("missing required parameter: pattern");
    };
    let target = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|p| resolve_path(p, base_cwd))
        .unwrap_or_else(|| base_cwd.to_path_buf());
    if !target.exists() {
        return ToolExecutionOutput::err(format!("path not found: {}", target.display()));
    }
    let glob_filter = args
        .get("glob")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let case_insensitive = args
        .get("case_insensitive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let fixed_strings = args
        .get("fixed_strings")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let context_lines = args
        .get("context_lines")
        .and_then(Value::as_u64)
        .map(|v| (v as usize).min(5))
        .unwrap_or(0);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map(|v| (v as usize).clamp(1, 2000))
        .unwrap_or(1000);

    let is_dir_search = target.is_dir();
    let scan_line_cap = if is_dir_search {
        MAX_DIR_GREP_SCAN_LINES.max(limit)
    } else {
        limit
    };
    let scan_byte_cap = if is_dir_search {
        MAX_DIR_GREP_SCAN_BYTES
    } else {
        MAX_GREP_COLLECT_BYTES
    };

    let mut cmd = std::process::Command::new("rg");
    cmd.args([
        "--line-number",
        "--no-heading",
        "--color=never",
        "--with-filename",
    ])
    .args([
        "--glob",
        "!.git/**",
        "--glob",
        "!.data/**",
        "--glob",
        "!.astmora/**",
        "--glob",
        "!**/target/**",
        "--glob",
        "!**/node_modules/**",
    ]);
    if case_insensitive {
        cmd.arg("-i");
    }
    if fixed_strings {
        cmd.arg("-F");
    }
    if context_lines > 0 {
        cmd.arg("-C").arg(context_lines.to_string());
    }
    if let Some(g) = glob_filter {
        cmd.arg("--glob").arg(g);
    }
    if is_dir_search {
        apply_root_fs_rg_guards(&mut cmd, &target);
    }
    cmd.arg("--").arg(pattern);
    if !is_dir_search {
        cmd.arg(&target);
    } else {
        cmd.current_dir(&target);
    }

    let (raw_lines, scan_truncated) =
        match run_rg_streaming(cmd, scan_line_cap, scan_byte_cap, GREP_RG_TIMEOUT, true) {
            Ok(res)
                if res.exit_code == Some(0)
                    || res.exit_code == Some(1)
                    || res.truncated
                    || !res.lines.is_empty() =>
            {
                (res.lines, res.truncated)
            }
            Ok(res) => {
                let stderr = res.stderr.trim();
                return ToolExecutionOutput::err(format!("grep failed: {stderr}"));
            }
            Err(_) => match fallback_grep(
                &target,
                pattern,
                glob_filter,
                case_insensitive,
                fixed_strings,
                context_lines,
                scan_line_cap,
                scan_byte_cap,
            ) {
                Ok(pair) => pair,
                Err(err) => return ToolExecutionOutput::err(format!("grep failed: {err}")),
            },
        };

    if !is_dir_search {
        return ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "path": target.display().to_string(),
            "pattern": pattern,
            "match_lines": raw_lines.len(),
            "truncated": scan_truncated,
            "output": raw_lines.join("\n"),
        }));
    }

    let mut groups: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    let mut unkeyed: Vec<String> = Vec::new();
    for line in raw_lines {
        if line == "--" {
            continue;
        }
        if let Some(file_key) = grep_line_file_key(&line) {
            let norm = file_key.strip_prefix("./").unwrap_or(file_key).to_owned();
            groups.entry(norm).or_default().push(line);
        } else {
            unkeyed.push(line);
        }
    }

    let mut ordered_groups: Vec<(u8, String, Vec<String>)> = groups
        .into_iter()
        .map(|(file, lines)| (super::context::repo_path_priority_tier(&file), file, lines))
        .collect();
    ordered_groups.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));

    let distinct_files = ordered_groups.len();
    let total_raw_lines: usize = ordered_groups
        .iter()
        .map(|(_, _, ls)| ls.len())
        .sum::<usize>()
        + unkeyed.len();

    if total_raw_lines > 40 && distinct_files >= 4 {
        let mut ranked_summary: Vec<(u8, usize, &str)> = ordered_groups
            .iter()
            .map(|(tier, file, ls)| (*tier, ls.len(), file.as_str()))
            .collect();
        ranked_summary.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(b.2)));
        let files_summary: Vec<Value> = ranked_summary
            .into_iter()
            .take(20)
            .map(|(_, matches, file)| json!({ "path": file, "matches": matches }))
            .collect();

        let per_file_cap = if total_raw_lines > 60 {
            BALANCED_PER_FILE_CAP
        } else {
            usize::MAX
        };
        let mut output_lines = Vec::new();
        let mut out_bytes = 0usize;
        let mut omitted_any = scan_truncated;

        'outer: for (_, file, lines) in &ordered_groups {
            let take_n = lines.len().min(per_file_cap);
            for line in lines.iter().take(take_n) {
                if output_lines.len() >= limit || out_bytes + line.len() > BALANCED_INLINE_BYTES {
                    omitted_any = true;
                    break 'outer;
                }
                out_bytes += line.len() + 1;
                output_lines.push(line.clone());
            }
            if lines.len() > take_n {
                omitted_any = true;
                let note = format!("{file}: ... (+{} more matches)", lines.len() - take_n);
                if output_lines.len() < limit && out_bytes + note.len() <= BALANCED_INLINE_BYTES {
                    out_bytes += note.len() + 1;
                    output_lines.push(note);
                }
            }
        }

        return ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "path": target.display().to_string(),
            "pattern": pattern,
            "match_lines": output_lines.len(),
            "total_matches": total_raw_lines,
            "distinct_files": distinct_files,
            "truncated": omitted_any,
            "files_summary": files_summary,
            "output": output_lines.join("\n"),
        }));
    }

    let mut lines = Vec::new();
    let mut byte_total = 0usize;
    let mut truncated = scan_truncated;
    'flat: for (_, _, file_lines) in ordered_groups {
        for line in file_lines {
            if lines.len() >= limit || byte_total + line.len() > MAX_GREP_COLLECT_BYTES {
                truncated = true;
                break 'flat;
            }
            byte_total += line.len() + 1;
            lines.push(line);
        }
    }
    if !truncated {
        for line in unkeyed {
            if lines.len() >= limit || byte_total + line.len() > MAX_GREP_COLLECT_BYTES {
                truncated = true;
                break;
            }
            byte_total += line.len() + 1;
            lines.push(line);
        }
    }

    ToolExecutionOutput::ok_json(json!({
        "ok": true,
        "path": target.display().to_string(),
        "pattern": pattern,
        "match_lines": lines.len(),
        "truncated": truncated,
        "output": lines.join("\n"),
    }))
}

struct WalkBudget {
    visited: usize,
    max_visited: usize,
    deadline: Instant,
    truncated: bool,
}

impl WalkBudget {
    fn new(max_visited: usize, timeout: Duration) -> Self {
        Self {
            visited: 0,
            max_visited,
            deadline: Instant::now() + timeout,
            truncated: false,
        }
    }
}

fn walk_files_for_glob(
    root: &Path,
    dir: &Path,
    pattern: &str,
    out: &mut Vec<(String, std::time::SystemTime)>,
    cap: usize,
    budget: &mut WalkBudget,
) {
    if out.len() >= cap || budget.truncated {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= cap || budget.truncated {
            break;
        }
        budget.visited += 1;
        if budget.visited >= budget.max_visited
            || (budget.visited & 255 == 0 && Instant::now() >= budget.deadline)
        {
            budget.truncated = true;
            break;
        }
        // Use lstat-based `entry.file_type()` so symlinks (e.g. `/dev/fd -> /proc/self/fd`) are never followed.
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if ft.is_dir() {
            if SKIP_WALK_DIRS.contains(&name_str.as_ref()) || is_linux_virtual_fs_dir(&path) {
                continue;
            }
            walk_files_for_glob(root, &path, pattern, out, cap, budget);
        } else if ft.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if glob_matches(pattern, &rel)
                || (!pattern.contains('/') && glob_matches(pattern, &name_str))
            {
                let mtime = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                out.push((rel, mtime));
            }
        }
    }
}

enum FallbackGrepMatcher {
    LiteralSensitive(String),
    Regex(regex::Regex),
}

impl FallbackGrepMatcher {
    fn compile(
        pattern: &str,
        case_insensitive: bool,
        fixed_strings: bool,
    ) -> Result<Self, String> {
        if fixed_strings {
            if case_insensitive {
                let re = regex::RegexBuilder::new(&regex::escape(pattern))
                    .case_insensitive(true)
                    .build()
                    .map_err(|e| format!("invalid fixed pattern `{pattern}`: {e}"))?;
                Ok(Self::Regex(re))
            } else {
                Ok(Self::LiteralSensitive(pattern.to_owned()))
            }
        } else {
            let re = regex::RegexBuilder::new(pattern)
                .case_insensitive(case_insensitive)
                .build()
                .map_err(|e| format!("invalid regex `{pattern}`: {e}"))?;
            Ok(Self::Regex(re))
        }
    }

    fn is_match(&self, line: &str) -> bool {
        match self {
            Self::LiteralSensitive(needle) => line.contains(needle.as_str()),
            Self::Regex(re) => re.is_match(line),
        }
    }
}

fn expand_simple_glob_braces(pattern: &str) -> Vec<String> {
    let norm = pattern.replace('\\', "/");
    let Some(open) = norm.find('{') else {
        return vec![norm];
    };
    let Some(rel_close) = norm[open + 1..].find('}') else {
        return vec![norm];
    };
    let close = open + 1 + rel_close;
    let prefix = &norm[..open];
    let suffix = &norm[close + 1..];
    let mut expanded = Vec::new();
    for part in norm[open + 1..close].split(',') {
        let trimmed = part.trim();
        if !trimmed.is_empty() {
            expanded.push(format!("{prefix}{trimmed}{suffix}"));
        }
    }
    if expanded.is_empty() {
        vec![norm]
    } else {
        expanded
    }
}

fn glob_filter_matches(filters: &[String], rel: &str, name: &str) -> bool {
    filters
        .iter()
        .any(|pat| glob_matches(pat, rel) || (!pat.contains('/') && glob_matches(pat, name)))
}

#[allow(clippy::too_many_arguments)]
fn grep_text_into(
    label: &str,
    text: &str,
    matcher: &FallbackGrepMatcher,
    context_lines: usize,
    limit: usize,
    max_bytes: usize,
    matches: &mut Vec<String>,
    bytes: &mut usize,
) -> bool {
    if context_lines == 0 {
        for (idx, line) in text.lines().enumerate() {
            if matcher.is_match(line) {
                let formatted = format!("{label}:{}:{}", idx + 1, line);
                if matches.len() >= limit || *bytes + formatted.len() > max_bytes {
                    return true;
                }
                *bytes += formatted.len() + 1;
                matches.push(formatted);
            }
        }
        return false;
    }

    let mut matched_indices: Vec<usize> = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        if matcher.is_match(line) {
            matched_indices.push(idx);
        }
    }
    if matched_indices.is_empty() {
        return false;
    }

    let lines: Vec<&str> = text.lines().collect();
    let max_idx = lines.len().saturating_sub(1);
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for &idx in &matched_indices {
        let start = idx.saturating_sub(context_lines);
        let end = idx.saturating_add(context_lines).min(max_idx);
        if let Some(last) = ranges.last_mut() {
            if start <= last.1.saturating_add(1) {
                last.1 = last.1.max(end);
                continue;
            }
        }
        ranges.push((start, end));
    }

    let mut match_cursor = 0usize;
    for (range_i, (start, end)) in ranges.into_iter().enumerate() {
        if range_i > 0 {
            if matches.len() >= limit || *bytes + 3 > max_bytes {
                return true;
            }
            *bytes += 3;
            matches.push("--".to_owned());
        }
        for line_idx in start..=end {
            while match_cursor < matched_indices.len() && matched_indices[match_cursor] < line_idx {
                match_cursor += 1;
            }
            let is_hit = match_cursor < matched_indices.len()
                && matched_indices[match_cursor] == line_idx;
            let sep = if is_hit { ':' } else { '-' };
            let formatted = format!("{label}{sep}{}{sep}{}", line_idx + 1, lines[line_idx]);
            if matches.len() >= limit || *bytes + formatted.len() > max_bytes {
                return true;
            }
            *bytes += formatted.len() + 1;
            matches.push(formatted);
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn walk_and_grep_dir(
    root: &Path,
    dir: &Path,
    glob_filters: Option<&[String]>,
    matcher: &FallbackGrepMatcher,
    context_lines: usize,
    limit: usize,
    max_bytes: usize,
    budget: &mut WalkBudget,
    matches: &mut Vec<String>,
    bytes: &mut usize,
    hit_cap: &mut bool,
) {
    if *hit_cap || budget.truncated {
        return;
    }
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<std::fs::DirEntry> = read_dir.flatten().collect();
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        if *hit_cap || budget.truncated {
            break;
        }
        budget.visited += 1;
        if budget.visited >= budget.max_visited
            || (budget.visited & 255 == 0 && Instant::now() >= budget.deadline)
        {
            budget.truncated = true;
            break;
        }
        // Use lstat-based `entry.file_type()` so symlinks are never followed into loops.
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if ft.is_dir() {
            if SKIP_WALK_DIRS.contains(&name_str.as_ref()) || is_linux_virtual_fs_dir(&path) {
                continue;
            }
            walk_and_grep_dir(
                root,
                &path,
                glob_filters,
                matcher,
                context_lines,
                limit,
                max_bytes,
                budget,
                matches,
                bytes,
                hit_cap,
            );
        } else if ft.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if let Some(filters) = glob_filters {
                if !glob_filter_matches(filters, &rel, &name_str) {
                    continue;
                }
            }
            let Ok(raw) = std::fs::read(&path) else {
                continue;
            };
            if raw.len() > 2 * 1024 * 1024 || raw.iter().take(4096).any(|&b| b == 0) {
                continue;
            }
            let Ok(text) = std::str::from_utf8(&raw) else {
                continue;
            };
            if grep_text_into(
                &rel,
                text,
                matcher,
                context_lines,
                limit,
                max_bytes,
                matches,
                bytes,
            ) {
                *hit_cap = true;
                break;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fallback_grep(
    target: &Path,
    pattern: &str,
    glob_filter: Option<&str>,
    case_insensitive: bool,
    fixed_strings: bool,
    context_lines: usize,
    limit: usize,
    max_bytes: usize,
) -> Result<(Vec<String>, bool), String> {
    let matcher = FallbackGrepMatcher::compile(pattern, case_insensitive, fixed_strings)?;
    let mut matches = Vec::new();
    let mut bytes = 0usize;

    if target.is_file() {
        let Ok(raw) = std::fs::read(target) else {
            return Ok((matches, false));
        };
        if raw.len() > 2 * 1024 * 1024 || raw.iter().take(4096).any(|&b| b == 0) {
            return Ok((matches, false));
        }
        let Ok(text) = std::str::from_utf8(&raw) else {
            return Ok((matches, false));
        };
        let label = target.display().to_string();
        let hit_cap = grep_text_into(
            &label,
            text,
            &matcher,
            context_lines,
            limit,
            max_bytes,
            &mut matches,
            &mut bytes,
        );
        return Ok((matches, hit_cap));
    }

    let filters = glob_filter.map(expand_simple_glob_braces);
    let mut budget = WalkBudget::new(MAX_FALLBACK_GREP_VISITED_ENTRIES, GREP_RG_TIMEOUT);
    let mut hit_cap = false;
    walk_and_grep_dir(
        target,
        target,
        filters.as_deref(),
        &matcher,
        context_lines,
        limit,
        max_bytes,
        &mut budget,
        &mut matches,
        &mut bytes,
        &mut hit_cap,
    );
    Ok((matches, hit_cap || budget.truncated))
}

/// Simple pure-Rust glob matcher supporting `*`, `**`, and `?`.
pub(crate) fn glob_matches(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    glob_dp(&p, &t)
}

fn glob_dp(p: &[char], t: &[char]) -> bool {
    let (m, n) = (p.len(), t.len());
    let mut dp = vec![vec![false; n + 1]; m + 1];
    dp[0][0] = true;
    let mut i = 1;
    while i <= m {
        if i < m && p[i - 1] == '*' && p[i] == '*' {
            // `**/` can match zero directories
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
        // Handle `**/` matching empty prefix before slash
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

pub fn agent_workspace_domain_scope(agent: &AgentConfig) -> Option<MemoryScope> {
    let ws = agent.workspace.as_deref()?.trim();
    if ws.is_empty() {
        return None;
    }
    let norm = ws.replace('\\', "/");
    let slug = norm.rsplit('/').find(|seg| !seg.is_empty())?;
    MemoryScope::parse(&format!("domain:{slug}")).ok()
}

pub fn is_scope_allowed_for_agent(agent: &AgentConfig, scope: &MemoryScope) -> bool {
    if agent.is_hub {
        return true;
    }
    match scope {
        MemoryScope::User => true,
        MemoryScope::Agent(id) => id == &agent.id,
        MemoryScope::Domain(_) => {
            let target = scope.as_key();
            agent.owned_projects.iter().any(|p| {
                MemoryScope::parse(&format!("domain:{p}"))
                    .map(|s| s.as_key() == target)
                    .unwrap_or(false)
            }) || agent_workspace_domain_scope(agent)
                .map(|s| s.as_key() == target)
                .unwrap_or(false)
        }
    }
}

pub fn allowed_memory_scopes(
    agent: &AgentConfig,
    requested_scope: Option<&str>,
) -> Result<Option<Vec<String>>, String> {
    if let Some(raw) = requested_scope.map(str::trim).filter(|s| !s.is_empty()) {
        let parsed = MemoryScope::parse(raw).map_err(|e| e.to_string())?;
        if !is_scope_allowed_for_agent(agent, &parsed) {
            return Err(format!(
                "permission denied: agent '{}' cannot access memory scope '{}'",
                agent.id,
                parsed.as_key()
            ));
        }
        return Ok(Some(vec![parsed.as_key()]));
    }
    if agent.is_hub {
        return Ok(None);
    }
    let mut scopes = vec!["user".to_owned(), format!("agent:{}", agent.id)];
    for project in &agent.owned_projects {
        if let Ok(scope) = MemoryScope::parse(&format!("domain:{project}")) {
            let key = scope.as_key();
            if !scopes.contains(&key) {
                scopes.push(key);
            }
        }
    }
    if let Some(ws_scope) = agent_workspace_domain_scope(agent) {
        let key = ws_scope.as_key();
        if !scopes.contains(&key) {
            scopes.push(key);
        }
    }
    Ok(Some(scopes))
}

pub fn parse_write_memory_args(
    agent: &AgentConfig,
    args: &Value,
) -> Result<(MemoryScope, MemoryKind, String, MemoryTier), String> {
    let content = args
        .get("content")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing required parameter: content".to_owned())?
        .to_owned();
    let scope_raw = args
        .get("scope")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("agent:{}", agent.id));
    let scope = MemoryScope::parse(&scope_raw).map_err(|e| e.to_string())?;
    if !is_scope_allowed_for_agent(agent, &scope) {
        return Err(format!(
            "permission denied: agent '{}' cannot write memory scope '{}'",
            agent.id,
            scope.as_key()
        ));
    }
    let kind = args
        .get("kind")
        .and_then(Value::as_str)
        .map(MemoryKind::parse)
        .unwrap_or(MemoryKind::Fact);
    let tier = args
        .get("tier")
        .and_then(Value::as_str)
        .map(MemoryTier::parse)
        .unwrap_or(MemoryTier::Hot);
    Ok((scope, kind, content, tier))
}

fn image_mime_for_path(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

fn write_exec_spill_log(stdout: &str, stderr: &str) -> Option<PathBuf> {
    let dir = std::env::temp_dir().join("astmora-exec-logs");
    std::fs::create_dir_all(&dir).ok()?;
    let id = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let path = dir.join(format!("bash-{id}.log"));
    let mut combined = String::with_capacity(stdout.len() + stderr.len() + 64);
    if !stdout.is_empty() {
        combined.push_str("=== STDOUT ===\n");
        combined.push_str(stdout);
        if !stdout.ends_with('\n') {
            combined.push('\n');
        }
    }
    if !stderr.is_empty() {
        combined.push_str("=== STDERR ===\n");
        combined.push_str(stderr);
        if !stderr.ends_with('\n') {
            combined.push('\n');
        }
    }
    std::fs::write(&path, combined).ok()?;
    Some(path)
}

fn find_head_tail_split(
    input: &str,
    head_bytes: usize,
    tail_bytes: usize,
) -> Option<(usize, usize)> {
    if input.len() <= head_bytes.saturating_add(tail_bytes) {
        return None;
    }

    let mut head_end = head_bytes.min(input.len());
    while head_end > 0 && !input.is_char_boundary(head_end) {
        head_end -= 1;
    }
    if let Some(nl) = input[..head_end].rfind('\n') {
        if head_end.saturating_sub(nl) <= 256 && nl > 0 {
            head_end = nl + 1;
        }
    }

    let mut tail_start = input.len().saturating_sub(tail_bytes);
    while tail_start < input.len() && !input.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if let Some(rel_nl) = input[tail_start..].find('\n') {
        if rel_nl <= 256 && tail_start + rel_nl + 1 < input.len() {
            tail_start += rel_nl + 1;
        }
    }

    (tail_start > head_end).then_some((head_end, tail_start))
}

/// Smart Head+Tail UTF-8 truncation that preserves both initial context (`head_bytes`) and
/// trailing error summaries/tracebacks (`tail_bytes`), snapping cleanly to line boundaries.
fn truncate_head_tail_utf8(
    input: &str,
    head_bytes: usize,
    tail_bytes: usize,
    spill_path: Option<&Path>,
) -> (String, bool) {
    let Some((head_end, tail_start)) = find_head_tail_split(input, head_bytes, tail_bytes) else {
        return (input.to_owned(), false);
    };

    let omitted = &input[head_end..tail_start];
    let omitted_bytes = omitted.len();
    let omitted_lines = omitted.bytes().filter(|&b| b == b'\n').count();
    let spill_note = spill_path
        .map(|p| format!("; full output saved to {}", p.display()))
        .unwrap_or_default();

    let rendered = format!(
        "{}\n... [omitted {} lines / {} bytes{} — use `read`/`grep` on the log file if needed] ...\n{}",
        input[..head_end].trim_end_matches('\n'),
        omitted_lines,
        omitted_bytes,
        spill_note,
        input[tail_start..].trim_start_matches('\n')
    );
    (rendered, true)
}

fn resolve_tool_spill_bytes() -> usize {
    std::env::var("ASTMORA_TOOL_SPILL_BYTES")
        .ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .map(|n| n.clamp(MIN_TOOL_SPILL_BYTES, MAX_TOOL_SPILL_BYTES))
        .unwrap_or(DEFAULT_TOOL_SPILL_BYTES)
}

fn sanitize_spill_token(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(64)
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn prune_old_spill_files(dir: &Path, max_files: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        files.push((mtime, path));
    }
    if files.len() <= max_files {
        return;
    }
    let excess = files.len() - max_files;
    files.sort_by_key(|(mtime, _)| *mtime);
    for (_, path) in files.into_iter().take(excess) {
        let _ = std::fs::remove_file(path);
    }
}

/// Externalize oversized non-`read` tool outputs (> 16 KiB default) to `<data_dir>/tool-outputs/`
/// and return a head+tail preview with a precise `read` pointer so context remains lean.
pub fn externalize_large_tool_output(
    data_dir: &Path,
    session_id: &str,
    tool_name: &str,
    call_id: &str,
    content: &str,
) -> Option<(String, PathBuf)> {
    externalize_large_tool_output_with_threshold(
        data_dir,
        session_id,
        tool_name,
        call_id,
        content,
        resolve_tool_spill_bytes(),
    )
}

fn format_spill_content(content: &str) -> std::borrow::Cow<'_, str> {
    if let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(content) {
        for key in ["output", "stdout", "content", "text", "body"] {
            let is_large_multiline = map
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(|s| s.len() >= 1024 && s.contains('\n'));
            if is_large_multiline {
                if let Some(Value::String(body)) = map.remove(key) {
                    let meta = serde_json::to_string(&Value::Object(map))
                        .unwrap_or_else(|_| "{}".to_owned());
                    return std::borrow::Cow::Owned(format!("{meta}\n---\n{body}"));
                }
            }
        }
        if !content.contains('\n') {
            if let Ok(pretty) = serde_json::to_string_pretty(&Value::Object(map)) {
                return std::borrow::Cow::Owned(pretty);
            }
        }
    }
    std::borrow::Cow::Borrowed(content)
}

pub(crate) fn externalize_large_tool_output_with_threshold(
    data_dir: &Path,
    session_id: &str,
    tool_name: &str,
    call_id: &str,
    content: &str,
    threshold_bytes: usize,
) -> Option<(String, PathBuf)> {
    if tool_name == "read" || content.len() <= threshold_bytes {
        return None;
    }
    // `bash` already writes a structured head+tail spill log with `full_output_path`.
    if content.contains("\"full_output_path\"") {
        return None;
    }

    let safe_session = sanitize_spill_token(session_id, "session");
    let uid = uuid::Uuid::new_v4().simple().to_string();
    let fallback_call = format!("call-{}", &uid[..8]);
    let safe_call = sanitize_spill_token(call_id, &fallback_call);
    let dir = data_dir.join("tool-outputs").join(safe_session);
    std::fs::create_dir_all(&dir).ok()?;

    let spill_text = format_spill_content(content);
    let file_path = dir.join(format!("{safe_call}.txt"));
    std::fs::write(&file_path, spill_text.as_bytes()).ok()?;
    prune_old_spill_files(&dir, MAX_SPILL_FILES_PER_SESSION);

    let canonical_path = file_path.canonicalize().unwrap_or(file_path);
    let eff_threshold = threshold_bytes.max(MIN_TOOL_SPILL_BYTES);
    let head_budget = SPILL_HEAD_BYTES.min(eff_threshold * 2 / 5);
    let tail_budget = SPILL_TAIL_BYTES.min(eff_threshold * 2 / 5);
    let (head_end, tail_start) = find_head_tail_split(&spill_text, head_budget, tail_budget)?;

    let omitted_bytes = tail_start.saturating_sub(head_end);
    let total_lines = spill_text.lines().count();
    let total_bytes = spill_text.len();
    let compacted = format!(
        "{}\n\n... [已省略中间 {} 字节；完整输出共 {} 行 / {} 字节，已归档至 `{}`，可用 `read` 工具指定 `start_line`/`end_line` 分段查看] ...\n\n{}",
        spill_text[..head_end].trim_end_matches('\n'),
        omitted_bytes,
        total_lines,
        total_bytes,
        canonical_path.display(),
        spill_text[tail_start..].trim_start_matches('\n'),
    );
    Some((compacted, canonical_path))
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[tokio::test]
    async fn read_write_edit_and_bash_work_cleanly() {
        let dir = tempdir().unwrap();

        let w = execute_write(
            &json!({ "path": "notes/demo.txt", "content": "alpha\nbeta\ngamma\n" }),
            dir.path(),
        );
        assert!(w.ok);
        assert!(w.tool_path.is_some());

        let e = execute_edit(
            &json!({ "path": "notes/demo.txt", "old_text": "beta", "new_text": "BETA_2" }),
            dir.path(),
        );
        assert!(e.ok);

        // Also verify pi-compatible camelCase edit aliases.
        let e2 = execute_edit(
            &json!({ "path": "notes/demo.txt", "oldText": "gamma", "newText": "GAMMA_3" }),
            dir.path(),
        );
        assert!(e2.ok);

        let r = execute_read(&json!({ "path": "notes/demo.txt" }), dir.path());
        assert!(r.ok);
        assert!(r.content.contains("L2: BETA_2"));
        assert!(r.content.contains("L3: GAMMA_3"));

        let sh = execute_bash(
            &json!({
                "command": "python3 - <<'PY'\ntext = open('notes/demo.txt').read()\nprint('\"QUOTED\"', text.splitlines()[1])\nPY"
            }),
            dir.path(),
            None,
        )
        .await;
        assert!(sh.ok, "bash failed: {}", sh.content);
        assert!(sh.content.contains("BETA_2"));
    }

    #[test]
    fn read_loads_png_as_multimodal_image_attachment() {
        let dir = tempdir().unwrap();
        let img_path = dir.path().join("sample.png");
        std::fs::write(&img_path, [137u8, 80, 78, 71, 13, 10, 26, 10]).unwrap();
        let out = execute_read(&json!({ "path": "sample.png" }), dir.path());
        assert!(out.ok);
        assert_eq!(out.images.len(), 1);
        assert_eq!(out.images[0].mime_type, "image/png");
    }

    #[test]
    fn read_rejects_binary_files_and_streams_line_ranges() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("blob.bin"), [0u8, 1, 2, 3, 4]).unwrap();
        let bin_out = execute_read(&json!({ "path": "blob.bin" }), dir.path());
        assert!(!bin_out.ok);
        assert!(bin_out.content.contains("binary"));

        let text: String = (1..=50).map(|i| format!("line-{i}\n")).collect();
        std::fs::write(dir.path().join("many.txt"), text).unwrap();
        let slice = execute_read(
            &json!({ "path": "many.txt", "start_line": 10, "end_line": 12 }),
            dir.path(),
        );
        assert!(slice.ok);
        let parsed: Value = serde_json::from_str(&slice.content).unwrap();
        assert_eq!(parsed["total_lines"], 50);
        assert_eq!(parsed["start_line"], 10);
        assert_eq!(parsed["end_line"], 12);
        assert!(parsed["content"].as_str().unwrap().contains("L11: line-11"));

        // Also verify pi-compatible offset/limit aliases.
        let alias_slice = execute_read(
            &json!({ "path": "many.txt", "offset": 20, "limit": 3 }),
            dir.path(),
        );
        assert!(alias_slice.ok);
        let parsed_alias: Value = serde_json::from_str(&alias_slice.content).unwrap();
        assert_eq!(parsed_alias["start_line"], 20);
        assert_eq!(parsed_alias["end_line"], 22);
        assert!(parsed_alias["content"]
            .as_str()
            .unwrap()
            .contains("L21: line-21"));
    }

    #[tokio::test]
    async fn execute_bash_kills_subprocess_immediately_when_cancelled() {
        let dir = tempdir().unwrap();
        let (tx, mut rx) = watch::channel(false);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            let _ = tx.send(true);
        });
        let started = std::time::Instant::now();
        let out = execute_bash(
            &json!({ "command": "sleep 15", "timeout": 30 }),
            dir.path(),
            Some(&mut rx),
        )
        .await;
        assert!(!out.ok);
        assert!(out.content.contains("cancelled"));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn classifies_tool_safety_for_parallel_and_speculative_execution() {
        assert_eq!(
            classify_tool_safety("read", &json!({ "path": "a.rs" })),
            ToolSafetyClass::ReadOnlySpeculative
        );
        assert_eq!(
            classify_tool_safety("memory_recall", &json!({ "query": "test" })),
            ToolSafetyClass::ReadOnlySpeculative
        );
        assert_eq!(
            classify_tool_safety(
                "capability_registry",
                &json!({ "action": "inspect", "plugin_id": "browser" })
            ),
            ToolSafetyClass::ReadOnlySpeculative
        );
        assert_eq!(
            classify_tool_safety("capability_registry", &json!({ "action": "register_pack" })),
            ToolSafetyClass::ExclusiveSerial
        );
        assert_eq!(
            classify_tool_safety("schedule", &json!({ "action": "list" })),
            ToolSafetyClass::ReadOnlySpeculative
        );
        assert_eq!(
            classify_tool_safety("schedule", &json!({ "action": "add" })),
            ToolSafetyClass::ExclusiveSerial
        );
        assert_eq!(
            classify_tool_safety("session_open", &json!({ "goal": "work" })),
            ToolSafetyClass::ParallelBatch
        );
        assert_eq!(
            classify_tool_safety("hub_orchestrate", &json!({ "action": "delegate" })),
            ToolSafetyClass::ParallelBatch
        );
        assert_eq!(
            classify_tool_safety("collab_send", &json!({ "action": "list_peers" })),
            ToolSafetyClass::ReadOnlySpeculative
        );
        assert_eq!(
            classify_tool_safety(
                "collab_send",
                &json!({ "to": "intelligence-hub", "message": "escalate" })
            ),
            ToolSafetyClass::ParallelBatch
        );
        assert_eq!(
            classify_tool_safety("mcp_call", &json!({ "action": "list_servers" })),
            ToolSafetyClass::ReadOnlySpeculative
        );
        assert_eq!(
            classify_tool_safety(
                "mcp_call",
                &json!({ "action": "list_tools", "mcp_id": "demo" })
            ),
            ToolSafetyClass::ReadOnlySpeculative
        );
        assert_eq!(
            classify_tool_safety(
                "mcp_call",
                &json!({ "action": "call_tool", "mcp_id": "demo", "tool_name": "run" })
            ),
            ToolSafetyClass::ExclusiveSerial
        );
        assert_eq!(
            classify_tool_safety("write", &json!({ "path": "a.rs", "content": "x" })),
            ToolSafetyClass::ExclusiveSerial
        );
        assert_eq!(
            classify_tool_safety("bash", &json!({ "command": "ls -la && git status" })),
            ToolSafetyClass::ParallelBatch
        );
        assert_eq!(
            classify_tool_safety("bash", &json!({ "command": "ls > out.txt" })),
            ToolSafetyClass::ExclusiveSerial
        );
        assert_eq!(
            classify_tool_safety("bash", &json!({ "command": "cargo test" })),
            ToolSafetyClass::ExclusiveSerial
        );
        assert_eq!(
            classify_tool_safety("glob", &json!({ "pattern": "**/*.rs" })),
            ToolSafetyClass::ReadOnlySpeculative
        );
        assert_eq!(
            classify_tool_safety("grep", &json!({ "pattern": "fn main" })),
            ToolSafetyClass::ReadOnlySpeculative
        );
        assert_eq!(
            classify_tool_safety(
                "apply_patch",
                &json!({ "patch": "*** Begin Patch\n*** End Patch" })
            ),
            ToolSafetyClass::ExclusiveSerial
        );
        assert_eq!(
            classify_tool_safety("pty", &json!({ "action": "list" })),
            ToolSafetyClass::ReadOnlySpeculative
        );
        assert_eq!(
            classify_tool_safety(
                "pty",
                &json!({ "action": "write", "pty_id": "pty-1", "input": "ls\n" })
            ),
            ToolSafetyClass::ExclusiveSerial
        );
    }

    #[test]
    fn glob_and_grep_find_files_and_matches_cleanly() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src/sub")).unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::write(
            dir.path().join("src/main.rs"),
            "fn main() {\n    println!(\"HELLO_GREP_TOKEN\");\n}\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("src/sub/helper.rs"),
            "pub fn helper() -> i32 { 42 }\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("README.md"), "HELLO_GREP_TOKEN in readme\n").unwrap();
        std::fs::write(
            dir.path().join(".git/ignored.rs"),
            "HELLO_GREP_TOKEN secret\n",
        )
        .unwrap();

        let g = execute_glob(&json!({ "pattern": "**/*.rs" }), dir.path());
        assert!(g.ok, "glob failed: {}", g.content);
        let gp: Value = serde_json::from_str(&g.content).unwrap();
        let files: Vec<&str> = gp["files"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            files.len(),
            2,
            "must find 2 rs files and skip .git: {files:?}"
        );
        assert!(files.iter().any(|f| f.ends_with("main.rs")));
        assert!(files.iter().any(|f| f.ends_with("helper.rs")));

        let gr = execute_grep(
            &json!({ "pattern": "HELLO_GREP_TOKEN", "glob": "*.rs" }),
            dir.path(),
        );
        assert!(gr.ok, "grep failed: {}", gr.content);
        let grp: Value = serde_json::from_str(&gr.content).unwrap();
        let out = grp["output"].as_str().unwrap();
        assert!(out.contains("main.rs") && out.contains("HELLO_GREP_TOKEN"));
        assert!(!out.contains("README.md"));
        assert!(!out.contains(".git"));

        assert!(glob_matches("**/*.rs", "src/sub/helper.rs"));
        assert!(glob_matches("*.rs", "main.rs"));
        assert!(!glob_matches("*.rs", "README.md"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn execute_bash_reaps_orphan_child_process_group() {
        let dir = tempdir().unwrap();
        let pid_file = dir.path().join("orphan.pid");
        let cmd = format!(
            "sleep 30 >/dev/null 2>&1 & echo $! > \"{}\"; echo STARTED",
            pid_file.display()
        );
        let out = execute_bash(&json!({ "command": cmd, "timeout": 10 }), dir.path(), None).await;
        assert!(out.ok, "bash failed: {}", out.content);

        let pid_text = std::fs::read_to_string(&pid_file).unwrap();
        let pid: i32 = pid_text.trim().parse().expect("valid child pid");
        assert!(pid > 0);

        // Give the OS a tiny moment to process SIGKILL on the child process group.
        tokio::time::sleep(Duration::from_millis(80)).await;
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // Check signal 0: ESRCH (-1) means the orphaned sleep process was cleanly reaped.
        let alive = unsafe { kill(pid, 0) } == 0;
        assert!(
            !alive,
            "orphan background child PID {pid} survived execute_bash exit!"
        );
    }

    #[tokio::test]
    async fn execute_bash_uses_head_tail_truncation_and_spills_full_output() {
        let dir = tempdir().unwrap();
        let cmd = "python3 -c 'print(\"HEADER_LINE_001\"); [print(f\"mid-{i:05d}-\" + \"x\"*80) for i in range(400)]; print(\"FINAL_TAIL_ERROR_999\")'";
        let out = execute_bash(&json!({ "command": cmd }), dir.path(), None).await;
        assert!(out.ok, "bash failed: {}", out.content);
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        let stdout = parsed["stdout"].as_str().unwrap();
        assert!(stdout.contains("HEADER_LINE_001"), "head must be preserved");
        assert!(
            stdout.contains("FINAL_TAIL_ERROR_999"),
            "tail failure summary must be preserved!"
        );
        assert!(stdout.contains("omitted"), "omission marker expected");
        assert!(
            stdout.len() < 14_000,
            "truncated output should stay compact (~12KB), got {}",
            stdout.len()
        );

        let full_path = parsed["full_output_path"]
            .as_str()
            .expect("truncated exec must expose full_output_path");
        let full = std::fs::read_to_string(full_path).unwrap();
        assert!(
            full.contains("mid-00200-"),
            "full spill file must preserve omitted middle lines"
        );
        let _ = std::fs::remove_file(full_path);
    }

    #[tokio::test]
    async fn execute_bash_timeout_preserves_partial_stdout_and_stderr() {
        let dir = tempdir().unwrap();
        let cmd = "echo \"PARTIAL_OUT_MARKER\"; echo \"PARTIAL_ERR_MARKER\" >&2; sleep 15";
        let out = execute_bash(&json!({ "command": cmd, "timeout": 1 }), dir.path(), None).await;
        assert!(!out.ok, "timeout must fail: {}", out.content);
        let parsed: Value = serde_json::from_str(&out.content)
            .unwrap_or_else(|e| panic!("expected JSON timeout payload: {e}\n{}", out.content));
        assert_eq!(parsed["ok"], false);
        assert_eq!(parsed["timed_out"], true);
        assert_eq!(parsed["timeout_secs"], 1);
        assert!(
            parsed["error"].as_str().unwrap_or("").contains("timed out"),
            "unexpected error field: {parsed}"
        );
        assert!(
            parsed["stdout"]
                .as_str()
                .unwrap_or("")
                .contains("PARTIAL_OUT_MARKER"),
            "partial stdout lost on timeout: {parsed}"
        );
        assert!(
            parsed["stderr"]
                .as_str()
                .unwrap_or("")
                .contains("PARTIAL_ERR_MARKER"),
            "partial stderr lost on timeout: {parsed}"
        );
    }

    #[test]
    fn execute_edit_relaxed_whitespace_and_crlf_fallback_preserves_uniqueness() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("crlf.rs");
        std::fs::write(&file, "fn alpha() {  \r\n    let x = 1;  \r\n}\r\n").unwrap();

        // LF + stripped trailing whitespace matches uniquely and preserves CRLF!
        let ok = execute_edit(
            &json!({
                "path": "crlf.rs",
                "old_text": "fn alpha() {\n    let x = 1;\n}",
                "new_text": "fn alpha() {\n    let x = 42;\n}"
            }),
            dir.path(),
        );
        assert!(ok.ok, "relaxed edit failed: {}", ok.content);
        assert!(ok.content.contains("relaxed_whitespace"));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "fn alpha() {\r\n    let x = 42;\r\n}\r\n"
        );

        // Ambiguous trailing-whitespace match MUST still fail safely.
        let dup = dir.path().join("dup.txt");
        std::fs::write(&dup, "item  \nother\nitem \n").unwrap();
        let err = execute_edit(
            &json!({
                "path": "dup.txt",
                "old_text": "item",
                "new_text": "changed"
            }),
            dir.path(),
        );
        assert!(!err.ok, "ambiguous edit must fail");
    }

    #[test]
    fn externalize_large_tool_output_spills_losslessly_and_skips_read_or_bash_spill() {
        let dir = tempdir().unwrap();
        let data_dir = dir.path();

        let mut payload = String::from("HEAD_START\n");
        for i in 0..800 {
            payload.push_str(&format!("line-{i:04}-中文内容载荷-abcdefghij\n"));
        }
        payload.push_str("TAIL_END\n");
        assert!(payload.len() > 16 * 1024);

        // `read` and already-spilled bash outputs are skipped cleanly.
        assert!(externalize_large_tool_output(data_dir, "s1", "read", "c1", &payload).is_none());
        let bash_spilled =
            format!("{{\"full_output_path\":\"/tmp/x.log\",\"stdout\":\"{payload}\"}}");
        assert!(
            externalize_large_tool_output(data_dir, "s1", "bash", "c2", &bash_spilled).is_none()
        );

        // Oversized MCP/web output is spilled losslessly to disk and compacted to head+tail+pointer.
        let (compacted, path) =
            externalize_large_tool_output(data_dir, "s1", "web_fetch", "call-99", &payload)
                .expect("oversized non-read output must spill");
        assert!(path.is_file());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), payload);
        assert!(compacted.contains("HEAD_START"));
        assert!(compacted.contains("TAIL_END"));
        assert!(compacted.contains(&path.display().to_string()));
        assert!(compacted.len() < payload.len());
        assert!(compacted.contains("可用 `read` 工具"));
    }

    #[test]
    fn large_grep_spills_as_multiline_file_and_supports_read_drilldown() {
        let dir = tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let log_file = dir.path().join("big.log");
        let mut lines = Vec::new();
        for i in 1..=600 {
            if i == 580 {
                lines.push(format!("LOG_ENTRY line={i:04} marker=SENTINEL_580_OK payload=abcdefghijklmnopqrstuvwxyz0123456789"));
            } else {
                lines.push(format!("LOG_ENTRY line={i:04} status=OK payload=abcdefghijklmnopqrstuvwxyz0123456789_steady"));
            }
        }
        std::fs::write(&log_file, lines.join("\n") + "\n").unwrap();

        let grep_out = execute_grep(
            &json!({ "pattern": "LOG_ENTRY", "path": "big.log" }),
            dir.path(),
        );
        assert!(grep_out.ok);
        let parsed: Value = serde_json::from_str(&grep_out.content).unwrap();
        assert_eq!(parsed["match_lines"].as_u64(), Some(600));
        assert!(grep_out.content.len() > 16 * 1024);

        let (compacted, spill_path) = externalize_large_tool_output(
            &data_dir,
            "s-grep",
            "grep",
            "call-grep-1",
            &grep_out.content,
        )
        .expect("600-line grep output must externalize cleanly");
        assert!(compacted.contains(&spill_path.display().to_string()));

        let read_mid = execute_read(
            &json!({
                "path": spill_path.display().to_string(),
                "start_line": 575,
                "end_line": 590
            }),
            dir.path(),
        );
        assert!(read_mid.ok, "read spill failed: {}", read_mid.content);
        assert!(
            read_mid.content.contains("SENTINEL_580_OK"),
            "expected SENTINEL_580_OK around line 580, got:\n{}",
            read_mid.content
        );
    }

    #[test]
    fn unbounded_read_caps_large_files_while_explicit_range_allows_larger_slices() {
        let dir = tempdir().unwrap();
        let large_log = dir.path().join("trace.log");
        let lines: Vec<String> = (1..=600).map(|i| format!("entry-{i:04} payload")).collect();
        std::fs::write(&large_log, lines.join("\n") + "\n").unwrap();

        let unbounded = execute_read(&json!({ "path": "trace.log" }), dir.path());
        assert!(unbounded.ok);
        let uj: Value = serde_json::from_str(&unbounded.content).unwrap();
        assert_eq!(uj["truncated"], true);
        assert_eq!(uj["start_line"], 1);
        assert_eq!(uj["end_line"], 500);
        assert_eq!(uj["total_lines"], 600);
        assert!(uj["hint"].as_str().unwrap_or("").contains("grep"));

        let ranged = execute_read(
            &json!({ "path": "trace.log", "start_line": 200, "end_line": 550 }),
            dir.path(),
        );
        assert!(ranged.ok);
        let rj: Value = serde_json::from_str(&ranged.content).unwrap();
        assert_eq!(rj["start_line"], 200);
        assert_eq!(rj["end_line"], 550);
        assert_eq!(rj["truncated"], true);

        let full_tail = execute_read(
            &json!({ "path": "trace.log", "start_line": 200, "end_line": 650 }),
            dir.path(),
        );
        assert!(full_tail.ok);
        let ftj: Value = serde_json::from_str(&full_tail.content).unwrap();
        assert_eq!(ftj["start_line"], 200);
        assert_eq!(ftj["end_line"], 600);
        assert_eq!(ftj["truncated"], false);
    }

    #[test]
    fn execute_edit_reports_match_lines_and_closest_window_on_failure() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("sample.rs");
        std::fs::write(
            &file,
            "fn one() {\n    let x = 1;\n}\n\nfn two() {\n    let x = 1;\n}\n\nfn compute_total(items: &[i64]) -> i64 {\n    let acc = 0;\n    acc\n}\n",
        )
        .unwrap();

        let dup = execute_edit(
            &json!({
                "path": "sample.rs",
                "old_text": "let x = 1;",
                "new_text": "let x = 2;"
            }),
            dir.path(),
        );
        assert!(!dup.ok);
        assert!(
            dup.content.contains("matched 2 times") && dup.content.contains("(at lines [2, 6])"),
            "duplicate error should list 1-indexed lines: {}",
            dup.content
        );

        let miss = execute_edit(
            &json!({
                "path": "sample.rs",
                "old_text": "fn compute_total(items: &[i64]) -> i64 {\n    let total = 999;\n    total\n}",
                "new_text": "fn compute_total(items: &[i64]) -> i64 { 1 }"
            }),
            dir.path(),
        );
        assert!(!miss.ok);
        assert!(
            miss.content.contains("Closest lines in file (L")
                && miss.content.contains("L10:     let acc = 0;"),
            "not-found error should show closest numbered lines: {}",
            miss.content
        );
    }

    #[test]
    fn dir_grep_prioritizes_source_and_balances_high_fanout() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("doc")).unwrap();
        std::fs::create_dir_all(root.join("testing")).unwrap();
        std::fs::create_dir_all(root.join("src/pkg")).unwrap();

        // Heavy noise in docs and tests (>15 lines each) vs concise match in src/.
        let doc_lines: Vec<String> = (1..=25)
            .map(|i| format!("Doc line {i} mentioning MARKER_TOKEN"))
            .collect();
        std::fs::write(root.join("doc/guide.rst"), doc_lines.join("\n")).unwrap();
        std::fs::write(
            root.join("doc/ref.rst"),
            (1..=15)
                .map(|i| format!("Ref line {i} MARKER_TOKEN"))
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        let test_lines: Vec<String> = (1..=25)
            .map(|i| format!("assert MARKER_TOKEN == {i}"))
            .collect();
        std::fs::write(root.join("testing/test_alpha.py"), test_lines.join("\n")).unwrap();
        std::fs::write(
            root.join("src/pkg/engine.py"),
            "def handle_marker():\n    return 'MARKER_TOKEN'\n",
        )
        .unwrap();

        let out = execute_grep(&json!({ "pattern": "MARKER_TOKEN" }), root);
        assert!(out.ok, "{}", out.content);
        let v: Value = serde_json::from_str(&out.content).unwrap();
        let body = v["output"].as_str().unwrap();
        assert!(
            body.starts_with("src/pkg/engine.py:"),
            "expected src/pkg/engine.py first, got:\n{body}"
        );
        let summary = v["files_summary"]
            .as_array()
            .expect("expected files_summary on >40 matches / >=4 files");
        assert_eq!(summary[0]["path"], "src/pkg/engine.py");
        assert_eq!(summary[0]["matches"], 1);
        assert_eq!(v["distinct_files"], 4);
    }

    #[test]
    fn read_supports_tail_lines_and_eof_clamp() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("sample.log");
        let lines: Vec<String> = (1..=300).map(|i| format!("line-{i:03}")).collect();
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();

        let tail = execute_read(
            &json!({ "path": "sample.log", "tail_lines": 15 }),
            dir.path(),
        );
        assert!(tail.ok, "{}", tail.content);
        let tj: Value = serde_json::from_str(&tail.content).unwrap();
        assert_eq!(tj["total_lines"], 300);
        assert_eq!(tj["start_line"], 286);
        assert_eq!(tj["end_line"], 300);
        assert_eq!(tj["truncated"], true);
        let tc = tj["content"].as_str().unwrap();
        assert!(tc.contains("L286: line-286") && tc.contains("L300: line-300"));
        assert!(!tc.contains("L285:"));

        let clamp = execute_read(
            &json!({ "path": "sample.log", "start_line": 999, "end_line": 1100 }),
            dir.path(),
        );
        assert!(clamp.ok, "{}", clamp.content);
        let cj: Value = serde_json::from_str(&clamp.content).unwrap();
        assert_eq!(cj["total_lines"], 300);
        assert_eq!(cj["start_line"], 261);
        assert_eq!(cj["end_line"], 300);
        assert!(cj["note"].as_str().unwrap_or("").contains("exceeded EOF"));
        assert!(cj["content"].as_str().unwrap().contains("L300: line-300"));
    }

    #[cfg(unix)]
    #[test]
    fn walk_files_for_glob_skips_symlinked_dirs_without_looping() {
        let dir = tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("real.txt"), "hello\n").unwrap();
        std::os::unix::fs::symlink(dir.path(), sub.join("loop")).unwrap();

        let mut out = Vec::new();
        let mut budget = WalkBudget::new(MAX_WALK_VISITED_ENTRIES, Duration::from_secs(5));
        let t0 = Instant::now();
        walk_files_for_glob(dir.path(), dir.path(), "**/*", &mut out, 100, &mut budget);
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "walk_files_for_glob took too long: {:?}",
            t0.elapsed()
        );
        assert!(!budget.truncated);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, "sub/real.txt");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn execute_glob_on_linux_root_is_fast_and_excludes_virtual_filesystems() {
        let t0 = Instant::now();
        let out = execute_glob(
            &json!({ "path": "/", "pattern": "*", "limit": 10 }),
            Path::new("/"),
        );
        let elapsed = t0.elapsed();
        assert!(out.ok, "glob('/') failed: {}", out.content);
        assert!(
            elapsed < Duration::from_secs(5),
            "glob('/') exceeded 5s budget: {elapsed:?}"
        );
        let payload: Value = serde_json::from_str(&out.content).unwrap();
        let files: Vec<&str> = payload["files"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        for f in files {
            assert!(
                !f.starts_with("proc/") && !f.starts_with("sys/") && !f.starts_with("dev/"),
                "unexpected virtual fs entry in glob('/'): {f}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn execute_read_on_linux_procfs_cmdline_succeeds() {
        let out = execute_read(&json!({ "path": "/proc/self/cmdline" }), Path::new("/"));
        assert!(out.ok, "read('/proc/self/cmdline') failed: {}", out.content);
        let payload: Value = serde_json::from_str(&out.content).unwrap();
        let content = payload["content"].as_str().unwrap_or("");
        assert!(
            !content.trim().is_empty(),
            "expected non-empty /proc/self/cmdline"
        );
    }

    // ---- 工单 #8: bounded post-exit pipe drain (orphan inheriting stdio must not hang) ----

    #[cfg(unix)]
    fn unix_kill0_alive(pid: i32) -> bool {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        unsafe { kill(pid, 0) == 0 }
    }

    #[cfg(unix)]
    fn unix_sigkill(pid: i32) {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        unsafe {
            kill(pid, 9);
        }
    }

    #[cfg(unix)]
    fn read_pid_file(pid_file: &Path) -> i32 {
        std::fs::read_to_string(pid_file)
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
            .filter(|p| *p > 0)
            .unwrap_or_else(|| panic!("valid pid in {}", pid_file.display()))
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn execute_bash_does_not_hang_when_orphan_inherits_stdio_pipes() {
        let dir = tempdir().unwrap();
        let pid_file = dir.path().join("orphan.pid");
        // No redirection: the orphan `sleep` keeps BOTH pipe write-ends open after bash exits.
        let cmd = format!(
            "sleep 30 & echo $! > \"{}\"; echo STARTED",
            pid_file.display()
        );
        let started = Instant::now();
        let out = tokio::time::timeout(
            Duration::from_secs(3),
            execute_bash(&json!({ "command": cmd, "timeout": 1 }), dir.path(), None),
        )
        .await
        .expect("execute_bash must not block on post-exit pipe drain (orphan holds stdio pipes)");
        assert!(out.ok, "bash failed: {}", out.content);
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        assert!(
            parsed["stdout"].as_str().unwrap().contains("STARTED"),
            "{parsed}"
        );
        assert!(
            parsed.get("detached_pipe_fds").is_none(),
            "same-pg orphan must be reaped by SIGKILL: {parsed}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "took {:?}",
            started.elapsed()
        );

        let pid = read_pid_file(&pid_file);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            !unix_kill0_alive(pid),
            "orphan PID {pid} survived execute_bash exit!"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn execute_bash_does_not_hang_when_orphan_leaks_single_stderr_pipe() {
        let dir = tempdir().unwrap();
        let pid_file = dir.path().join("orphan.pid");
        // stdout redirected, stderr inherited: Phase 1 completes stdout first, Phase 2 must not
        // re-poll the finished stdout JoinHandle (would panic) while waiting on stderr.
        let cmd = format!(
            "sleep 30 >/dev/null & echo $! > \"{}\"; echo ONLY_STDERR_LEAK",
            pid_file.display()
        );
        let out = tokio::time::timeout(
            Duration::from_secs(3),
            execute_bash(&json!({ "command": cmd, "timeout": 1 }), dir.path(), None),
        )
        .await
        .expect("execute_bash must not block on single-pipe stderr leak");
        assert!(out.ok, "bash failed: {}", out.content);
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        assert!(
            parsed["stdout"]
                .as_str()
                .unwrap()
                .contains("ONLY_STDERR_LEAK"),
            "{parsed}"
        );
        assert!(
            parsed.get("detached_pipe_fds").is_none(),
            "same-pg orphan must be reaped: {parsed}"
        );

        let pid = read_pid_file(&pid_file);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            !unix_kill0_alive(pid),
            "orphan PID {pid} survived execute_bash exit!"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn execute_bash_does_not_hang_when_detached_setsid_child_holds_stderr() {
        let dir = tempdir().unwrap();
        let pid_file = dir.path().join("orphan.pid");
        // `setsid` escapes our process group: SIGKILL(-pgid) cannot reach it, so Phase 2 also
        // times out and we must abort the drain tasks (reporting detached_pipe_fds=true) rather
        // than hang. stderr stays attached to our pipe.
        let cmd = format!(
            "setsid sleep 15 >/dev/null & echo $! > \"{}\"; echo DETACHED_OK",
            pid_file.display()
        );
        let out = tokio::time::timeout(
            Duration::from_secs(3),
            execute_bash(&json!({ "command": cmd, "timeout": 1 }), dir.path(), None),
        )
        .await
        .expect("execute_bash must not block on setsid-detached stderr holder");
        assert!(out.ok, "bash failed: {}", out.content);
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        assert!(
            parsed["stdout"].as_str().unwrap().contains("DETACHED_OK"),
            "{parsed}"
        );
        assert_eq!(
            parsed["detached_pipe_fds"],
            json!(true),
            "expected detached_pipe_fds=true: {parsed}"
        );

        // Cleanup: the detached process is outside our pgid, so kill it explicitly.
        let pid = read_pid_file(&pid_file);
        unix_sigkill(pid);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let _ = unix_kill0_alive(pid); // best-effort; zombie reaping is init's job
    }

    // ── 任务 #4（task_7edfbfa94e43）：历史镜像目录路径歧义守卫 ─────────────────────
    //
    // 复现线上事故形态：`<home>/ai-workbench/projects/<name>`（陈旧镜像）与
    // `<workspace_root>/projects/<name>`（真源）同名并存，read/grep/glob 静默命中镜像。
    #[test]
    fn path_ambiguity_warning_flags_legacy_mirror_tree() {
        let home = tempdir().unwrap(); // 充当 $HOME
        let workspace = tempdir().unwrap(); // 充当 workspace_root（真源）
        let mirror_root = home.path().join("ai-workbench").join("projects");
        let mirror_astmora_link = mirror_root.join("astmora-link");
        std::fs::create_dir_all(mirror_root.join("astmora-link/src")).unwrap();

        // 1) 镜像目录树命中 → 必须给出告警并指回真源
        let warn = workspace_path_ambiguity_warning(
            &mirror_astmora_link.join("README.md"),
            workspace.path(),
            home.path(),
        )
        .expect("mirror hit must produce a warning");
        assert!(
            warn.contains("历史镜像") && warn.contains("astmora-link"),
            "warning should name the mirror: {warn}"
        );
        assert!(
            warn.contains(
                &workspace
                    .path()
                    .join("projects")
                    .join("astmora-link")
                    .display()
                    .to_string()
            ),
            "warning should point at the truth source: {warn}"
        );

        // 2) 镜像子目录（含未 canonicalize 的相对段）同样命中
        let warn_sub = workspace_path_ambiguity_warning(
            &mirror_astmora_link.join("src/./client.rs"),
            workspace.path(),
            home.path(),
        );
        assert!(warn_sub.is_some(), "subdir under mirror must also warn");

        // 3) workspace 真源内路径 → 无告警（安静，不打扰正常路径）
        std::fs::create_dir_all(workspace.path().join("projects/astmora-link/src")).unwrap();
        assert!(workspace_path_ambiguity_warning(
            &workspace.path().join("projects/astmora-link/src/client.rs"),
            workspace.path(),
            home.path(),
        )
        .is_none());

        // 4) 其他无关目录（如 /tmp、别的仓库）→ 无告警，避免误报噪音
        assert!(workspace_path_ambiguity_warning(
            Path::new("/tmp/some-unrelated-file.rs"),
            workspace.path(),
            home.path(),
        )
        .is_none());

        // 5) 相对路径（cwd 漂移）→ 给出独立告警
        let rel = workspace_path_ambiguity_warning(
            Path::new("projects/astmora-link/src/client.rs"),
            workspace.path(),
            home.path(),
        )
        .expect("relative path must warn");
        assert!(
            rel.contains("绝对路径"),
            "relative warning should mention absolute path: {rel}"
        );
    }

    #[test]
    fn path_ambiguity_warning_attaches_to_ok_payload_only() {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let mirror_root = home.path().join("ai-workbench").join("projects");
        let mirror_link = mirror_root.join("astmora-link");
        std::fs::create_dir_all(mirror_link.join("src")).unwrap();
        std::fs::write(mirror_link.join("src/client.rs"), "fn client_marker() {}\n").unwrap();

        // read 命中镜像内的文件（cwd 落在镜像树内，相对路径解析到镜像）：ok:true，但 payload 必须带 warning
        let out = attach_path_ambiguity_warning_public(
            execute_read(&json!({ "path": "src/client.rs" }), &mirror_link),
            &mirror_link,
            workspace.path(),
            home.path(),
        );
        assert!(
            out.ok,
            "read should still succeed (guard must not break semantics)"
        );
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        assert!(
            parsed["warning"]
                .as_str()
                .unwrap_or_default()
                .contains("历史镜像"),
            "ok payload must carry mirror warning: {parsed}"
        );

        // 失败分支（文件不存在）必须原样透传，不被守卫吞掉或改写
        let miss = attach_path_ambiguity_warning_public(
            execute_read(&json!({ "path": "src/nope.rs" }), &mirror_link),
            &mirror_link,
            workspace.path(),
            home.path(),
        );
        assert!(!miss.ok);
        let parsed_miss: Value = serde_json::from_str(&miss.content).unwrap();
        assert!(
            parsed_miss.get("warning").is_none(),
            "error payload must be passed through untouched: {parsed_miss}"
        );

        // 真源路径：ok:true 且无 warning 字段（零噪音）
        std::fs::create_dir_all(workspace.path().join("projects/x/src")).unwrap();
        std::fs::write(workspace.path().join("projects/x/src/a.rs"), "fn a() {}\n").unwrap();
        let truth = attach_path_ambiguity_warning_public(
            execute_read(
                &json!({ "path": "src/a.rs" }),
                &workspace.path().join("projects/x"),
            ),
            &workspace.path().join("projects/x"),
            workspace.path(),
            home.path(),
        );
        assert!(truth.ok);
        let parsed_truth: Value = serde_json::from_str(&truth.content).unwrap();
        assert!(
            parsed_truth.get("warning").is_none(),
            "truth source must stay quiet: {parsed_truth}"
        );
    }

    #[test]
    fn grep_and_glob_carry_mirror_warning_via_resolve_path() {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let mirror_root = home.path().join("ai-workbench").join("projects");
        let mirror_link = mirror_root.join("astmora-link");
        std::fs::create_dir_all(mirror_link.join("src")).unwrap();
        std::fs::write(mirror_link.join("src/client.rs"), "WIP_MARKER_TOKEN\n").unwrap();

        // 相对路径 + cwd 在镜像树 → 解析结果落在镜像 → 必须告警
        let resolved = resolve_path("astmora-link/src/client.rs", &mirror_root);
        let warn = workspace_path_ambiguity_warning(&resolved, workspace.path(), home.path());
        assert!(warn.is_some(), "grep/glob mirror resolution must warn");

        // grep 在镜像树里命中 0 条（复现「假阴性」形态）：守卫仍要挂 warning（ok:true 0 命中）
        let grep_out = attach_path_ambiguity_warning_public(
            execute_grep(&json!({ "pattern": "NOT_PRESENT_ANYWHERE" }), &mirror_link),
            &mirror_link,
            workspace.path(),
            home.path(),
        );
        assert!(grep_out.ok);
        let parsed: Value = serde_json::from_str(&grep_out.content).unwrap();
        assert!(
            parsed["warning"]
                .as_str()
                .unwrap_or_default()
                .contains("历史镜像"),
            "0-hit grep on mirror must still warn: {parsed}"
        );
    }

    #[tokio::test]
    async fn execute_bash_enforces_read_only_git_guard_via_flag_sandbox_and_extra_env() {
        let dir = tempdir().unwrap();

        // 1. `read_only: true` tool flag blocks mutating git before spawning bash.
        let blocked_flag = execute_bash(
            &json!({ "command": "git stash", "read_only": true }),
            dir.path(),
            None,
        )
        .await;
        assert!(!blocked_flag.ok, "git stash with read_only=true must fail");
        assert!(
            blocked_flag.content.contains("stash")
                && blocked_flag
                    .content
                    .contains("git worktree add /tmp/retest-<id> <commit>"),
            "unexpected denial output: {}",
            blocked_flag.content
        );

        // 2. `ASTMORA_READ_ONLY_GIT_GUARD=1` via extra_env blocks mutating git.
        let mut env = BTreeMap::new();
        env.insert(
            super::super::security::READ_ONLY_GIT_GUARD_ENV.to_owned(),
            "1".to_owned(),
        );
        let blocked_env = execute_bash_with_env_and_redaction(
            &json!({ "command": "git -C /repo reset --hard" }),
            dir.path(),
            None,
            None,
            &env,
            &[],
        )
        .await;
        assert!(!blocked_env.ok, "git reset with guard env must fail");
        assert!(blocked_env.content.contains("reset"), "{}", blocked_env.content);

        // 3. `SandboxLevel::ReadOnly` blocks mutating git.
        let ro_sandbox = super::super::sandbox::SandboxConfig {
            level: super::super::sandbox::SandboxLevel::ReadOnly,
            writable_dirs: Vec::new(),
            disable_network: false,
        };
        let blocked_sb = execute_bash_with_sandbox(
            &json!({ "command": "cd /repo && git checkout -- ." }),
            dir.path(),
            None,
            Some(&ro_sandbox),
        )
        .await;
        assert!(!blocked_sb.ok, "git checkout under ReadOnly sandbox must fail");
        assert!(blocked_sb.content.contains("checkout"), "{}", blocked_sb.content);

        // 4. Quoted strings like `echo "git stash"` are NOT falsely blocked even with guard active.
        let allowed_echo = execute_bash_with_env_and_redaction(
            &json!({ "command": "echo \"git stash\"", "read_only": true }),
            dir.path(),
            None,
            None,
            &env,
            &[],
        )
        .await;
        assert!(
            allowed_echo.ok,
            "quoted string echo must pass even with read-only git guard: {}",
            allowed_echo.content
        );
    }

    #[test]
    fn resolve_path_falls_back_to_workspace_root_for_sibling_projects() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let proj_a = tmp.path().join("projects").join("proj-a");
        let proj_b = tmp.path().join("projects").join("proj-b");
        std::fs::create_dir_all(&proj_a).expect("mkdir a");
        std::fs::create_dir_all(&proj_b).expect("mkdir b");
        let target = proj_b.join("calc.py");
        std::fs::write(&target, "def add(a, b): return a + b\n").expect("write");

        // Relative sibling project path from `projects/proj-a` resolves cleanly to `projects/proj-b/calc.py`
        assert_eq!(resolve_path("projects/proj-b/calc.py", &proj_a), target);
        // New file inside existing sibling project dir also resolves to workspace root
        assert_eq!(
            resolve_path("projects/proj-b/new_file.py", &proj_a),
            proj_b.join("new_file.py")
        );
        // Regular relative file inside `proj-a` stays rooted in `proj-a`
        assert_eq!(resolve_path("local.py", &proj_a), proj_a.join("local.py"));
    }

    #[test]
    fn windows_shell_prefers_git_bash_and_skips_wsl_system32() {
        let env = WindowsShellEnv {
            path: r"C:\Windows\System32;C:\Windows\SysWOW64;C:\Windows\System32\WindowsPowerShell\v1.0".into(),
            program_files: r"C:\Program Files".into(),
            system_root: r"C:\Windows".into(),
            ..Default::default()
        };
        let shell = select_windows_shell(
            &env,
            &|p| {
                p.eq_ignore_ascii_case(r"C:\Windows\System32\bash.exe")
                    || p.eq_ignore_ascii_case(r"C:\Program Files\Git\bin\bash.exe")
                    || p.eq_ignore_ascii_case(
                        r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                    )
            },
            &|d| {
                d.eq_ignore_ascii_case(r"C:\Program Files\Git\usr\bin")
                    || d.eq_ignore_ascii_case(r"C:\Program Files\Git\mingw64\bin")
            },
        )
        .expect("should resolve Git Bash");
        assert_eq!(shell.kind, HostShellKind::GitBash);
        assert_eq!(shell.program, r"C:\Program Files\Git\bin\bash.exe");
        assert_eq!(shell.pre_args, ["--noprofile", "--norc", "-c"]);
        assert!(shell
            .extra_path_dirs
            .iter()
            .any(|d| d.eq_ignore_ascii_case(r"C:\Program Files\Git\usr\bin")));
    }

    #[test]
    fn windows_shell_derives_git_bash_from_custom_git_in_path() {
        let env = WindowsShellEnv {
            path: r"C:\Windows\System32;D:\Tools\Git\cmd".into(),
            program_files: r"C:\Program Files".into(),
            system_root: r"C:\Windows".into(),
            ..Default::default()
        };
        let shell = select_windows_shell(
            &env,
            &|p| {
                p.eq_ignore_ascii_case(r"C:\Windows\System32\bash.exe")
                    || p.eq_ignore_ascii_case(r"D:\Tools\Git\cmd\git.exe")
                    || p.eq_ignore_ascii_case(r"D:\Tools\Git\bin\bash.exe")
            },
            &|d| d.eq_ignore_ascii_case(r"D:\Tools\Git\usr\bin"),
        )
        .expect("should resolve custom Git Bash");
        assert_eq!(shell.kind, HostShellKind::GitBash);
        assert_eq!(shell.program, r"D:\Tools\Git\bin\bash.exe");
        assert_eq!(shell.extra_path_dirs, vec![r"D:\Tools\Git\usr\bin"]);
    }

    #[test]
    fn windows_shell_falls_back_to_powershell_when_git_bash_missing_and_never_uses_wsl() {
        let env = WindowsShellEnv {
            path: r"C:\Windows\System32;C:\Users\Might\AppData\Local\Microsoft\WindowsApps".into(),
            program_files: r"C:\Program Files".into(),
            system_root: r"C:\Windows".into(),
            ..Default::default()
        };
        // Only WSL System32\bash.exe + WindowsApps\bash.exe + pwsh + powershell exist.
        let pwsh = select_windows_shell(
            &env,
            &|p| {
                p.eq_ignore_ascii_case(r"C:\Windows\System32\bash.exe")
                    || p.eq_ignore_ascii_case(
                        r"C:\Users\Might\AppData\Local\Microsoft\WindowsApps\bash.exe",
                    )
                    || p.eq_ignore_ascii_case(r"C:\Program Files\PowerShell\7\pwsh.exe")
                    || p.eq_ignore_ascii_case(
                        r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                    )
            },
            &|_| false,
        )
        .expect("should fall back to pwsh");
        assert_eq!(pwsh.kind, HostShellKind::PowerShell);
        assert_eq!(pwsh.program, r"C:\Program Files\PowerShell\7\pwsh.exe");

        // Without pwsh, falls back to built-in Windows PowerShell.
        let winps = select_windows_shell(
            &env,
            &|p| {
                p.eq_ignore_ascii_case(r"C:\Windows\System32\bash.exe")
                    || p.eq_ignore_ascii_case(
                        r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                    )
            },
            &|_| false,
        )
        .expect("should fall back to powershell.exe");
        assert_eq!(winps.kind, HostShellKind::PowerShell);
        assert_eq!(
            winps.program,
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"
        );
        let prepared = prepare_shell_command_arg(&winps, "git status");
        assert!(prepared.contains("ProgressPreference"));
        assert!(prepared.contains("UTF8Encoding"));
        assert!(prepared.ends_with("\ngit status"));
    }

    #[test]
    fn normalize_windows_msys_path_converts_git_bash_drive_paths_only() {
        assert_eq!(
            normalize_windows_msys_path("/c/Users/maxen/workspace/demo"),
            Some("C:/Users/maxen/workspace/demo".to_owned())
        );
        assert_eq!(
            normalize_windows_msys_path("/D/work/file.js"),
            Some("D:/work/file.js".to_owned())
        );
        assert_eq!(
            normalize_windows_msys_path("/c"),
            Some("C:/".to_owned())
        );
        assert_eq!(
            normalize_windows_msys_path("/c/"),
            Some("C:/".to_owned())
        );
        // Must NOT mangle regular POSIX multi-char root paths or relative paths.
        assert_eq!(normalize_windows_msys_path("/usr/bin/bash"), None);
        assert_eq!(normalize_windows_msys_path("/tmp/foo"), None);
        assert_eq!(normalize_windows_msys_path("src/calc.js"), None);
        assert_eq!(normalize_windows_msys_path("C:/Users/maxen"), None);
    }

    #[test]
    fn decode_process_output_handles_utf16le_wsl_errors_and_utf8() {
        let msg = "/bin/bash: WSL_E_LOCAL_SYSTEM_NOT_SUPPORTED\r\n";
        let utf16_no_bom: Vec<u8> = msg.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(decode_process_output_bytes(&utf16_no_bom), msg);

        let mixed = "在本地系统账户中不支持 WSL (WSL_E_LOCAL_SYSTEM_NOT_SUPPORTED)\r\n";
        let mixed_utf16: Vec<u8> = mixed.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(decode_process_output_bytes(&mixed_utf16), mixed);

        let mut with_bom = vec![0xFF, 0xFE];
        with_bom.extend_from_slice(&mixed_utf16);
        assert_eq!(decode_process_output_bytes(&with_bom), mixed);

        assert_eq!(decode_process_output_bytes("正常 UTF-8 输出".as_bytes()), "正常 UTF-8 输出");
    }

    #[test]
    fn fallback_grep_supports_regex_invalid_regex_error_context_and_large_repos() {
        let dir = tempfile::tempdir().expect("tempdir");
        let doc = dir.path().join("AGENTS.md");
        std::fs::write(
            &doc,
            "line1 AGENTS.md\nline2 engineering_context_library\nline3 CONTEXT-MAP.md\nline4 AGENTS\n",
        )
        .unwrap();

        // 1. Escaped dot, character class, alternation, and wildcard regex must work.
        let (hits_dot, trunc) =
            fallback_grep(&doc, r"AGENTS\.md", None, false, false, 0, 100, 64 * 1024).unwrap();
        assert!(!trunc);
        assert_eq!(hits_dot.len(), 1);
        assert!(hits_dot[0].contains("line1 AGENTS.md"));

        let (hits_class, _) =
            fallback_grep(&doc, r"AGENTS[.]md", None, false, false, 0, 100, 64 * 1024).unwrap();
        assert_eq!(hits_class.len(), 1);

        let (hits_alt, _) = fallback_grep(
            &doc,
            r"CONTEXT|engineering_context_library",
            None,
            false,
            false,
            0,
            100,
            64 * 1024,
        )
        .unwrap();
        assert_eq!(hits_alt.len(), 2);

        let (hits_wild, _) =
            fallback_grep(&doc, r"A.GENTS|AG.NTS", None, false, false, 0, 100, 64 * 1024).unwrap();
        assert_eq!(hits_wild.len(), 2);

        // 2. Invalid regex must return Err instead of silent 0 matches.
        let err = fallback_grep(&doc, r"AGENTS(", None, false, false, 0, 100, 64 * 1024)
            .expect_err("invalid regex must error");
        assert!(err.contains("invalid regex"), "{err}");

        // 3. fixed_strings=true treats regex metacharacters literally.
        let (hits_fixed, _) =
            fallback_grep(&doc, r"AGENTS.md", None, false, true, 0, 100, 64 * 1024).unwrap();
        assert_eq!(hits_fixed.len(), 1);
        let (hits_fixed_ci, _) =
            fallback_grep(&doc, r"agents.md", None, true, true, 0, 100, 64 * 1024).unwrap();
        assert_eq!(hits_fixed_ci.len(), 1);

        // 4. context_lines emits `-` context lines around `:` hit lines.
        let (hits_ctx, _) = fallback_grep(
            &doc,
            r"engineering_context_library",
            None,
            false,
            true,
            1,
            100,
            64 * 1024,
        )
        .unwrap();
        assert_eq!(hits_ctx.len(), 3);
        assert!(hits_ctx[0].contains("-1-line1 AGENTS.md"));
        assert!(hits_ctx[1].contains(":2:line2 engineering_context_library"));
        assert!(hits_ctx[2].contains("-3-line3 CONTEXT-MAP.md"));

        // 5. Directory walk skips `.worktrees` and finds files even past 4000-file repos.
        let wt_dir = dir.path().join(".worktrees").join("old");
        std::fs::create_dir_all(&wt_dir).unwrap();
        std::fs::write(wt_dir.join("Old.java"), "isMiyi561 stale\n").unwrap();
        let src_dir = dir.path().join("z-module").join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("WebUtils.java"), "public boolean isMiyi561() {}\n").unwrap();

        let (dir_hits, dir_trunc) = fallback_grep(
            dir.path(),
            r"isMiyi561",
            Some("*.java"),
            false,
            false,
            0,
            100,
            64 * 1024,
        )
        .unwrap();
        assert!(!dir_trunc);
        assert_eq!(dir_hits.len(), 1, "should skip .worktrees and hit real WebUtils.java: {dir_hits:?}");
        assert!(dir_hits[0].contains("z-module/src/WebUtils.java:1:"));

        // 6. Brace glob filter `*.{java,md}` works.
        let (brace_hits, _) = fallback_grep(
            dir.path(),
            r"AGENTS\.md|isMiyi561",
            Some("*.{java,md}"),
            false,
            false,
            0,
            100,
            64 * 1024,
        )
        .unwrap();
        assert_eq!(brace_hits.len(), 2, "{brace_hits:?}");

        // 7. When match cap is reached, truncated MUST be true.
        let (capped, was_trunc) = fallback_grep(
            &doc,
            r"line",
            None,
            false,
            false,
            0,
            2,
            64 * 1024,
        )
        .unwrap();
        assert!(was_trunc, "capped fallback_grep must report truncated=true");
        assert_eq!(capped.len(), 2);
    }

    #[test]
    fn docker_exec_path_mapping_translates_container_and_host_paths() {
        let host_root = Path::new("/tmp/arena/task-1/repo");
        let mapped_file = map_docker_container_path_to_host_with(
            Path::new("/testbed/django/forms/fields.py"),
            host_root,
            "/testbed",
            None,
        );
        assert_eq!(
            mapped_file,
            Some(PathBuf::from("/tmp/arena/task-1/repo/django/forms/fields.py"))
        );
        let mapped_root = map_docker_container_path_to_host_with(
            Path::new("/testbed"),
            host_root,
            "/testbed",
            None,
        );
        assert_eq!(mapped_root, Some(host_root.to_path_buf()));
        assert_eq!(
            map_docker_container_path_to_host_with(
                Path::new("/etc/hosts"),
                host_root,
                "/testbed",
                None
            ),
            None
        );

        assert_eq!(
            map_host_cwd_to_docker(host_root, host_root, "/testbed", None),
            "/testbed"
        );
        assert_eq!(
            map_host_cwd_to_docker(
                Path::new("/tmp/arena/task-1/repo/tests/unit"),
                host_root,
                "/testbed",
                None
            ),
            "/testbed/tests/unit"
        );
    }
}
