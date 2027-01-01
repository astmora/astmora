//! Zero-Mutation Ephemeral QA Verification Sandbox (`sandbox_verify`).
//!
//! Allows `read_only` QA agents to independently run unit tests, HTTP/API probes, CLI checks,
//! multi-service integration suites, and headless Playwright browser E2E tests WITHOUT
//! delegating to the developer AND WITHOUT any possibility of mutating the real project repo.
//!
//! Every invocation copies the target workspace repo into a disposable `/tmp/astmora-qa-verify-*`
//! sandbox, executes the command there with a bounded timeout, verifies via `git status` that
//! the source repo remained 100% untouched, and removes the temporary sandbox on exit.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use serde_json::{json, Value};
use tokio::process::Command;
use uuid::Uuid;

use astmora_core::{
    llm::ToolDefinition,
    runtime::{ToolContext, ToolExecutionOutput},
};

const DEFAULT_TIMEOUT_SECS: u64 = 120;
const MIN_TIMEOUT_SECS: u64 = 5;
const MAX_TIMEOUT_SECS: u64 = 300;
const MAX_OUTPUT_CHARS: usize = 12_000;

const BLOCKED_CMD_PATTERNS: &[&str] = &[
    "sudo ",
    "sudo\t",
    "rm -rf /",
    "rm -fr /",
    "mkfs.",
    "dd if=",
    "git push",
    "systemctl ",
    "shutdown ",
    "reboot",
    "chmod +s",
    "/.ssh",
    "~/.ssh",
    "admin.token",
    "astmora-next.db",
    "/etc/shadow",
    "/etc/sudoers",
];

fn is_sensitive_host_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "ASTMORA_TOKEN"
            | "ASTMORA_ADMIN_TOKEN"
            | "ASTMORA_HUB_ADMIN_KEY"
            | "ASTMORA_HUB_ADMIN_PASSWORD"
            | "ASTMORA_HUB_METRICS_TOKEN"
            | "ASTMORA_HUB_ROUTER_ADMIN_TOKEN"
            | "ASTMORA_HUB_ROUTER_INTERNAL_TOKEN"
            | "ASTMORA_HUB_S3_SECRET_KEY"
            | "OPENAI_API_KEY"
            | "ANTHROPIC_API_KEY"
            | "GEMINI_API_KEY"
            | "GOOGLE_API_KEY"
            | "DEEPSEEK_API_KEY"
            | "OPENROUTER_API_KEY"
            | "GITHUB_TOKEN"
            | "GH_TOKEN"
            | "AWS_SECRET_ACCESS_KEY"
            | "AWS_SESSION_TOKEN"
    ) || upper.ends_with("_API_KEY")
        || upper.ends_with("_SECRET")
        || upper.ends_with("_SECRET_KEY")
        || upper.ends_with("_ACCESS_TOKEN")
        || upper.ends_with("_REFRESH_TOKEN")
        || upper.ends_with("_PRIVATE_KEY")
        || upper.ends_with("_PASSWORD")
        || upper.ends_with("_PASSWD")
        || upper.ends_with("_AUTH_TOKEN")
}

pub(crate) fn scrub_sensitive_host_env(cmd: &mut Command) {
    for (k, _) in std::env::vars() {
        if is_sensitive_host_env_key(&k) {
            cmd.env_remove(&k);
        }
    }
}

struct TempSandboxGuard(PathBuf);

impl Drop for TempSandboxGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn def_sandbox_verify() -> ToolDefinition {
    ToolDefinition {
        name: "sandbox_verify".into(),
        description: "在一次性隔离临时副本中独立执行黑盒测试/验证命令（单测、CLI、接口探针、Playwright 浏览器测试、微服务联调），绝不修改源项目仓库任何文件；专职只读 QA（read_only）的首选验证工具，可直接执行 python3/pytest/node/npm/cargo/curl 等测试命令，无需委派开发代跑。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "command": {
                    "type": "string",
                    "description": "要在项目隔离副本中执行的测试或黑盒探针命令（例如 `python3 -m unittest discover -s tests -t tests`、`node --test`、`MINISHOP_MAX_QTY_PER_SKU=3 python3 -c '...'`）。"
                },
                "repo_dir": {
                    "type": "string",
                    "description": "可选：目标项目仓库路径（须位于工作区内）。省略时自动使用当前智能体绑定的项目目录。"
                },
                "timeout_secs": {
                    "type": "integer",
                    "description": "可选：命令超时秒数（默认 120，范围 5~300）。"
                },
                "env": {
                    "type": "object",
                    "description": "可选：附加环境变量键值表（如 {\"MINISHOP_MAX_QTY_PER_SKU\": \"3\"}）。",
                    "additionalProperties": { "type": "string" }
                }
            },
            "required": ["command"]
        }),
    }
}

fn validate_command_safety(command: &str) -> Result<(), String> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err("sandbox_verify: `command` cannot be empty".to_owned());
    }
    let lower = trimmed.to_ascii_lowercase();
    for pat in BLOCKED_CMD_PATTERNS {
        if lower.contains(pat) {
            return Err(format!(
                "sandbox_verify blocked unsafe command pattern `{}`",
                pat.trim()
            ));
        }
    }
    Ok(())
}

fn resolve_target_repo(
    workspace_root: &Path,
    explicit_repo: Option<&str>,
    agent_owned_projects: &[String],
    agent_workspace: Option<&str>,
) -> Result<PathBuf, String> {
    let ws_canon = fs::canonicalize(workspace_root)
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    let candidate = if let Some(raw) = explicit_repo.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(raw);
        if p.is_absolute() {
            p
        } else {
            ws_canon.join(p)
        }
    } else if let Some(raw) = agent_workspace.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(raw);
        if p.is_absolute() {
            p
        } else {
            ws_canon.join(p)
        }
    } else if let Some(first) = agent_owned_projects.first().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(first);
        if p.is_absolute() {
            p
        } else {
            ws_canon.join(p)
        }
    } else {
        return Err("sandbox_verify: missing `repo_dir` and agent has no bound project workspace".to_owned());
    };

    let canon = fs::canonicalize(&candidate)
        .map_err(|e| format!("sandbox_verify: repo_dir `{}` not accessible: {e}", candidate.display()))?;
    if !canon.is_dir() {
        return Err(format!("sandbox_verify: repo_dir `{}` is not a directory", canon.display()));
    }
    if !canon.starts_with(&ws_canon) {
        return Err(format!(
            "sandbox_verify: repo_dir `{}` escapes workspace root `{}`",
            canon.display(),
            ws_canon.display()
        ));
    }
    let rel = canon.strip_prefix(&ws_canon).unwrap_or(&canon);
    if rel.components().any(|c| {
        let s = c.as_os_str().to_string_lossy();
        s == ".astmora" || s == ".git"
    }) {
        return Err(format!(
            "sandbox_verify: refusing to run inside protected directory `{}`",
            canon.display()
        ));
    }
    Ok(canon)
}

fn copy_repo_to_sandbox(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("create sandbox dir {}: {e}", dst.display()))?;
    for entry in fs::read_dir(src).map_err(|e| format!("read dir {}: {e}", src.display()))? {
        let entry = entry.map_err(|e| format!("read dir entry: {e}"))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(
            name_str.as_ref(),
            ".git" | "__pycache__" | ".pytest_cache" | ".mypy_cache" | ".ruff_cache" | "target"
        ) {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let meta = fs::symlink_metadata(&src_path)
            .map_err(|e| format!("stat {}: {e}", src_path.display()))?;
        let ft = meta.file_type();
        if ft.is_symlink() {
            #[cfg(unix)]
            if let (Ok(target), Ok(repo_canon), Ok(resolved)) = (
                fs::read_link(&src_path),
                fs::canonicalize(src),
                fs::canonicalize(&src_path),
            ) {
                // Only replicate symlinks whose resolved target stays strictly inside the repo root.
                if resolved.starts_with(&repo_canon) {
                    let _ = std::os::unix::fs::symlink(target, &dst_path);
                }
            }
            continue;
        }
        if ft.is_dir() {
            if matches!(name_str.as_ref(), "node_modules" | ".venv" | "venv") {
                #[cfg(unix)]
                {
                    let _ = std::os::unix::fs::symlink(&src_path, &dst_path);
                    continue;
                }
            }
            copy_repo_to_sandbox(&src_path, &dst_path)?;
        } else if ft.is_file() {
            fs::copy(&src_path, &dst_path)
                .map_err(|e| format!("copy {} -> {}: {e}", src_path.display(), dst_path.display()))?;
        }
    }
    Ok(())
}

async fn git_cmd_stdout(repo_dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo_dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn truncate_output(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars {
        return s.to_owned();
    }
    let head_len = max_chars / 3;
    let tail_len = max_chars - head_len;
    let head: String = s.chars().take(head_len).collect();
    let tail: String = s.chars().skip(total.saturating_sub(tail_len)).collect();
    format!("{head}\n...[truncated {} chars]...\n{tail}", total - max_chars)
}

pub async fn run_sandbox_verify(
    workspace_root: &Path,
    repo_dir: Option<&str>,
    agent_owned_projects: &[String],
    agent_workspace: Option<&str>,
    command: &str,
    timeout_secs: u64,
    extra_env: BTreeMap<String, String>,
) -> ToolExecutionOutput {
    if let Err(reason) = validate_command_safety(command) {
        return ToolExecutionOutput::err(reason);
    }
    let target_repo = match resolve_target_repo(
        workspace_root,
        repo_dir,
        agent_owned_projects,
        agent_workspace,
    ) {
        Ok(p) => p,
        Err(err) => return ToolExecutionOutput::err(err),
    };

    let timeout = Duration::from_secs(timeout_secs.clamp(MIN_TIMEOUT_SECS, MAX_TIMEOUT_SECS));
    let before_head = git_cmd_stdout(&target_repo, &["rev-parse", "HEAD"]).await;
    let before_status = git_cmd_stdout(&target_repo, &["status", "--porcelain"]).await;

    let sandbox_dir = std::env::temp_dir().join(format!(
        "astmora-qa-verify-{}",
        &Uuid::new_v4().simple().to_string()[..12]
    ));
    let _guard = TempSandboxGuard(sandbox_dir.clone());

    let src_clone = target_repo.clone();
    let dst_clone = sandbox_dir.clone();
    if let Err(err) = tokio::task::spawn_blocking(move || copy_repo_to_sandbox(&src_clone, &dst_clone))
        .await
        .map_err(|e| format!("sandbox copy task join error: {e}"))
        .and_then(|r| r)
    {
        return ToolExecutionOutput::err(err);
    }
    let sandbox_tmp = sandbox_dir.join(".qa_tmp");
    let _ = fs::create_dir_all(&sandbox_tmp);

    // If the command explicitly references the source repo path, redirect it to the disposable
    // sandbox so the real repository can never be mutated even accidentally.
    let src_str = target_repo.to_string_lossy();
    let sandbox_str = sandbox_dir.to_string_lossy();
    let effective_cmd = if command.contains(src_str.as_ref()) {
        command.replace(src_str.as_ref(), sandbox_str.as_ref())
    } else {
        command.to_owned()
    };

    let started = Instant::now();
    let sandbox_cfg = astmora_core::runtime::SandboxConfig {
        level: astmora_core::runtime::SandboxLevel::WorkspaceWrite,
        writable_dirs: vec![sandbox_dir.clone()],
        disable_network: false,
    };
    #[cfg(unix)]
    let prepared_sandbox = astmora_core::runtime::sandbox::prepare_sandbox(&sandbox_cfg);

    let mut proc = Command::new("bash");
    scrub_sensitive_host_env(&mut proc);
    proc.args(["-lc", &effective_cmd])
        .current_dir(&sandbox_dir)
        .env("TMPDIR", &sandbox_tmp)
        .env("ASTMORA_QA_SANDBOX", "1")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .envs(extra_env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    {
        if let Some(sb) = prepared_sandbox {
            // SAFETY: `PreparedSandbox::apply_in_child` only invokes async-signal-safe OS
            // syscalls (Landlock/Seatbelt/prctl) with zero heap allocations.
            unsafe {
                proc.pre_exec(move || sb.apply_in_child());
            }
        }
    }

    let timed = tokio::time::timeout(timeout, proc.output()).await;
    let duration_ms = started.elapsed().as_millis() as u64;
    let after_status = git_cmd_stdout(&target_repo, &["status", "--porcelain"]).await;
    let source_repo_untouched = before_status == after_status;

    match timed {
        Err(_) => ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "timed_out": true,
            "passed": false,
            "exit_code": 124,
            "duration_ms": duration_ms,
            "timeout_secs": timeout.as_secs(),
            "repo_dir": target_repo.display().to_string(),
            "repo_head": before_head,
            "source_repo_untouched": source_repo_untouched,
            "stdout": "",
            "stderr": format!("sandbox_verify command timed out after {}s", timeout.as_secs()),
        })),
        Ok(Err(err)) => ToolExecutionOutput::err(format!("sandbox_verify spawn failed: {err}")),
        Ok(Ok(output)) => {
            let exit_code = output.status.code().unwrap_or(-1);
            let stdout = truncate_output(&String::from_utf8_lossy(&output.stdout), MAX_OUTPUT_CHARS);
            let stderr = truncate_output(&String::from_utf8_lossy(&output.stderr), MAX_OUTPUT_CHARS);
            ToolExecutionOutput::ok_json(json!({
                "ok": true,
                "timed_out": false,
                "passed": output.status.success(),
                "exit_code": exit_code,
                "duration_ms": duration_ms,
                "repo_dir": target_repo.display().to_string(),
                "repo_head": before_head,
                "source_repo_untouched": source_repo_untouched,
                "stdout": stdout,
                "stderr": stderr,
            }))
        }
    }
}

pub async fn exec_sandbox_verify_tool(
    workspace_root: &Path,
    ctx: &ToolContext,
    args: &Value,
) -> ToolExecutionOutput {
    let command = args
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("");
    let repo_dir = args.get("repo_dir").and_then(Value::as_str);
    let timeout_secs = args
        .get("timeout_secs")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_TIMEOUT_SECS);
    let mut extra_env = BTreeMap::new();
    if let Some(obj) = args.get("env").and_then(Value::as_object) {
        for (k, v) in obj {
            if let Some(val) = v.as_str() {
                extra_env.insert(k.clone(), val.to_owned());
            }
        }
    }
    let agent_ws = ctx.agent.workspace.as_deref();
    run_sandbox_verify(
        workspace_root,
        repo_dir,
        &ctx.agent.owned_projects,
        agent_ws,
        command,
        timeout_secs,
        extra_env,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sandbox_verify_isolates_mutations_and_captures_pass_and_fail() {
        let ws = tempfile::tempdir().unwrap();
        let repo = ws.path().join("projects/demo-app");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("app.txt"), "original-content\n").unwrap();

        // 1. Mutating command runs in disposable copy and NEVER touches source repo.
        let out = run_sandbox_verify(
            ws.path(),
            Some("projects/demo-app"),
            &[],
            None,
            "echo mutated > app.txt && cat app.txt",
            30,
            BTreeMap::new(),
        )
        .await;
        assert!(out.ok, "unexpected error: {}", out.content);
        let v: Value = serde_json::from_str(&out.content).unwrap();
        assert_eq!(v["passed"], true);
        assert_eq!(v["exit_code"], 0);
        assert_eq!(v["source_repo_untouched"], true);
        assert_eq!(v["stdout"].as_str().unwrap().trim(), "mutated");
        assert_eq!(
            fs::read_to_string(repo.join("app.txt")).unwrap(),
            "original-content\n",
            "source repo must remain completely untouched"
        );

        // 2. Failing test returns ok=true with passed=false & exit_code=1 (real QA finding, not tool error).
        let fail_out = run_sandbox_verify(
            ws.path(),
            Some("projects/demo-app"),
            &[],
            None,
            "echo 'FAIL: assertion error' >&2 && exit 1",
            30,
            BTreeMap::new(),
        )
        .await;
        assert!(fail_out.ok);
        let fv: Value = serde_json::from_str(&fail_out.content).unwrap();
        assert_eq!(fv["passed"], false);
        assert_eq!(fv["exit_code"], 1);
        assert!(fv["stderr"].as_str().unwrap().contains("FAIL: assertion error"));

        // 3. Path traversal and unsafe commands are strictly rejected.
        let esc = run_sandbox_verify(ws.path(), Some("/etc"), &[], None, "ls", 10, BTreeMap::new()).await;
        assert!(!esc.ok);
        let bad_cmd = run_sandbox_verify(
            ws.path(),
            Some("projects/demo-app"),
            &[],
            None,
            "cat /home/maxen/.astmora/admin.token",
            10,
            BTreeMap::new(),
        )
        .await;
        assert!(!bad_cmd.ok);
    }
}
