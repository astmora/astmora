use std::{
    collections::HashSet,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use serde::{Deserialize, Serialize};

const MAX_TEST_TIMEOUT_SECS: u64 = 90;
const MAX_OUTPUT_CHARS: usize = 6_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorktreeHandle {
    pub repo_dir: String,
    pub worktree_dir: String,
    pub branch_name: String,
    pub base_head_sha: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorktreeTestResult {
    pub command: String,
    pub exit_code: i32,
    pub timed_out: bool,
    pub stdout: String,
    pub stderr: String,
    pub diff_stat: String,
}

/// Resolve the git top-level root for `cwd`, if `cwd` is inside a git repository.
pub fn git_repo_root(cwd: &Path) -> Option<PathBuf> {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if raw.is_empty() {
        None
    } else {
        Some(PathBuf::from(raw))
    }
}

/// Return current HEAD commit SHA of a git repository, if available.
pub fn git_head_sha(cwd: &Path) -> Option<String> {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if sha.is_empty() {
        None
    } else {
        Some(sha)
    }
}

/// Executability precondition for `project_patch` proposals (task #21).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectPatchPrecondition {
    /// `repo_dir` (or any ancestor) is not inside a git repository, so no
    /// isolated worktree can ever be created for a real exit_code chain.
    NotAGitRepo { inspected_dir: String },
    /// The path exists on disk but is NOT tracked in the baseline HEAD commit
    /// (uncommitted / untracked working-tree-only file): a fresh worktree would
    /// not contain it, so Builder (C) cannot patch it without smuggling
    /// uncommitted changes across the isolation boundary.
    UntrackedInHead { rel_path: String },
    /// The path is absent both on disk and in HEAD (bad citation).
    PathMissing { rel_path: String },
}

impl ProjectPatchPrecondition {
    /// Human-readable fault suitable for `outcome_reason` / step messages.
    pub fn fault_message(&self) -> String {
        match self {
            Self::NotAGitRepo { inspected_dir } => format!(
                "precheck executability failed: target directory '{inspected_dir}' is not inside a git repository (no .git); isolated worktree + real exit_code chain cannot start (kind=precondition_unmet)"
            ),
            Self::UntrackedInHead { rel_path } => format!(
                "precheck executability failed: target path '{rel_path}' is not tracked in the baseline HEAD (uncommitted working-tree-only); a fresh worktree would not contain it (kind=precondition_unmet)"
            ),
            Self::PathMissing { rel_path } => format!(
                "precheck executability failed: target path '{rel_path}' does not exist on disk nor in the baseline HEAD (kind=precondition_unmet)"
            ),
        }
    }
}

/// 0-token `project_patch` executability precheck (task #21): every cited
/// target path must live in a git repository AND be tracked in the baseline
/// HEAD commit, so Builder (C)'s isolated worktree actually contains it.
/// "Readable on disk" must never be mistaken for "executable from baseline".
pub fn project_patch_preconditions(
    repo_dir: &Path,
    target_paths: &[String],
) -> Option<ProjectPatchPrecondition> {
    let inspected = repo_dir.display().to_string();
    let Some(top) = git_repo_root(repo_dir) else {
        return Some(ProjectPatchPrecondition::NotAGitRepo {
            inspected_dir: inspected,
        });
    };
    for raw in target_paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Absolute paths are agent-specific; validate the repo-relative part
        // when it is inside the repository, otherwise treat as missing.
        let rel = if Path::new(trimmed).is_absolute() {
            match Path::new(trimmed).strip_prefix(&top) {
                Ok(stripped) => stripped.display().to_string(),
                Err(_) => {
                    return Some(ProjectPatchPrecondition::PathMissing {
                        rel_path: trimmed.to_owned(),
                    })
                }
            }
        } else {
            trimmed.to_owned()
        };
        if rel.is_empty() {
            continue;
        }
        let on_disk = top.join(&rel).exists();
        // Strict HEAD-tree membership (NOT the index: staged-but-uncommitted
        // files must still fail — the worktree is created from the HEAD commit).
        let tracked = path_tracked_in_head(&top, &rel);
        if !tracked {
            return Some(if on_disk {
                ProjectPatchPrecondition::UntrackedInHead { rel_path: rel }
            } else {
                ProjectPatchPrecondition::PathMissing { rel_path: rel }
            });
        }
    }
    None
}

/// Whether `rel_path` is tracked in the baseline HEAD commit (tree) of the
/// repository at `top` (used by the precheck above and unit tests).
pub fn path_tracked_in_head(top: &Path, rel_path: &str) -> bool {
    let spec = format!("HEAD:{rel_path}");
    Command::new("git")
        .current_dir(top)
        .args(["cat-file", "-e", &spec])
        .stderr(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Create an isolated Git Worktree & branch for Builder (C), NEVER touching the user's main working tree.
pub fn prepare_worktree(
    worktree_root: &Path,
    repo_dir: &Path,
    agent_id: &str,
    run_id: &str,
) -> Result<WorktreeHandle, String> {
    let top = git_repo_root(repo_dir)
        .ok_or_else(|| format!("'{}' is not a git repository", repo_dir.display()))?;
    let base_sha = git_head_sha(&top)
        .ok_or_else(|| format!("unable to read HEAD sha for '{}'", top.display()))?;
    let safe_agent: String = agent_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe_run: String = run_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let branch_name = format!("triad/{safe_agent}/{safe_run}");
    let wt_dir = worktree_root.join(&safe_agent).join(&safe_run);
    if let Some(parent) = wt_dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create worktree parent: {e}"))?;
    }
    if wt_dir.exists() {
        let _ = cleanup_worktree(&top, &wt_dir, &branch_name);
    }

    let out = Command::new("git")
        .current_dir(&top)
        .args(["worktree", "add", "-b", &branch_name])
        .arg(&wt_dir)
        .arg(&base_sha)
        .output()
        .map_err(|e| format!("spawn git worktree add: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git worktree add failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }

    Ok(WorktreeHandle {
        repo_dir: top.display().to_string(),
        worktree_dir: wt_dir.display().to_string(),
        branch_name,
        base_head_sha: base_sha,
    })
}

/// Apply an exact find-and-replace edit strictly inside `worktree_dir`.
/// Path traversal (`..` / absolute paths outside `worktree_dir`) is unconditionally rejected.
pub fn apply_worktree_patch(
    worktree_dir: &Path,
    rel_file: &str,
    old_text: &str,
    new_text: &str,
) -> Result<String, String> {
    let target = resolve_confined_path(worktree_dir, rel_file)?;
    if !target.is_file() {
        return Err(format!(
            "file '{}' does not exist inside isolated worktree",
            rel_file
        ));
    }
    let content =
        std::fs::read_to_string(&target).map_err(|e| format!("read worktree file: {e}"))?;
    if old_text.is_empty() {
        return Err("old_text must be non-empty for targeted worktree patch".to_owned());
    }
    let occurrences = content.matches(old_text).count();
    if occurrences == 0 {
        return Err(format!(
            "old_text not found in '{}' (read the file first for exact match)",
            rel_file
        ));
    }
    if occurrences > 1 {
        return Err(format!(
            "old_text matched {occurrences} locations in '{}'; include more surrounding lines to make it unique",
            rel_file
        ));
    }
    let updated = content.replacen(old_text, new_text, 1);
    std::fs::write(&target, updated).map_err(|e| format!("write worktree file: {e}"))?;
    Ok(worktree_diff_stat(worktree_dir))
}

/// Execute a bounded, argv-based test command inside `worktree_dir` with hard async timeout.
/// Only allowlisted build/test runners may execute — no arbitrary shell pipes or credential access.
pub async fn run_worktree_test(
    worktree_dir: &Path,
    program: &str,
    args: &[String],
) -> Result<WorktreeTestResult, String> {
    let prog = program.trim();
    const ALLOWED_TEST_PROGRAMS: &[&str] = &[
        "pytest",
        "python",
        "python3",
        "cargo",
        "npm",
        "pnpm",
        "yarn",
        "go",
        "mvn",
        "gradle",
        "./gradlew",
        "dotnet",
        "ctest",
        "vitest",
        "jest",
    ];
    let prog_base = Path::new(prog)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(prog);
    let allowed = ALLOWED_TEST_PROGRAMS.contains(&prog)
        || ALLOWED_TEST_PROGRAMS.contains(&prog_base)
        || (prog.ends_with("/pytest") || prog.ends_with("/python") || prog.ends_with("/python3"));
    if !allowed {
        return Err(format!(
            "program '{prog}' is not in the isolated triad test runner allowlist ({:?})",
            ALLOWED_TEST_PROGRAMS
        ));
    }
    for arg in args {
        if arg.contains('\0') {
            return Err("invalid NUL byte in test argument".to_owned());
        }
    }

    let mut cmd = tokio::process::Command::new(prog);
    cmd.current_dir(worktree_dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // For src-layout Python repositories (e.g. click, pluggy, packaging), ensure the isolated
    // worktree's own `src/` takes precedence over any system site-packages installation.
    let wt_src = worktree_dir.join("src");
    if wt_src.is_dir() && matches!(prog_base, "pytest" | "python" | "python3") {
        let mut py_path = wt_src.display().to_string();
        if let Ok(existing) = std::env::var("PYTHONPATH") {
            if !existing.trim().is_empty() {
                py_path.push(':');
                py_path.push_str(existing.trim());
            }
        }
        cmd.env("PYTHONPATH", py_path);
    }

    let child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn test runner '{prog}': {e}"))?;

    let display_cmd = if args.is_empty() {
        prog.to_owned()
    } else {
        format!("{prog} {}", args.join(" "))
    };

    match tokio::time::timeout(
        Duration::from_secs(MAX_TEST_TIMEOUT_SECS),
        child.wait_with_output(),
    )
    .await
    {
        Ok(Ok(output)) => Ok(WorktreeTestResult {
            command: display_cmd,
            exit_code: output.status.code().unwrap_or(-1),
            timed_out: false,
            stdout: truncate_tail(&String::from_utf8_lossy(&output.stdout), MAX_OUTPUT_CHARS),
            stderr: truncate_tail(&String::from_utf8_lossy(&output.stderr), MAX_OUTPUT_CHARS),
            diff_stat: worktree_diff_stat(worktree_dir),
        }),
        Ok(Err(e)) => Err(format!("collect test output: {e}")),
        Err(_) => Ok(WorktreeTestResult {
            command: display_cmd,
            exit_code: 124,
            timed_out: true,
            stdout: String::new(),
            stderr: format!("test command timed out after {MAX_TEST_TIMEOUT_SECS}s"),
            diff_stat: worktree_diff_stat(worktree_dir),
        }),
    }
}

pub fn worktree_diff_stat(worktree_dir: &Path) -> String {
    let out = Command::new("git")
        .current_dir(worktree_dir)
        .args(["diff", "--stat", "--no-color"])
        .output();
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_owned(),
        _ => String::new(),
    }
}

pub fn worktree_full_diff(worktree_dir: &Path, max_chars: usize) -> String {
    let out = Command::new("git")
        .current_dir(worktree_dir)
        .args(["diff", "--no-color"])
        .output();
    match out {
        Ok(o) if o.status.success() => {
            truncate_head(&String::from_utf8_lossy(&o.stdout), max_chars)
        }
        _ => String::new(),
    }
}

/// Remove an isolated worktree directory and its temporary branch cleanly.
pub fn cleanup_worktree(
    repo_dir: &Path,
    worktree_dir: &Path,
    branch_name: &str,
) -> Result<(), String> {
    if repo_dir.exists() {
        let _ = Command::new("git")
            .current_dir(repo_dir)
            .args(["worktree", "remove", "--force"])
            .arg(worktree_dir)
            .output();
        if !branch_name.trim().is_empty() {
            let _ = Command::new("git")
                .current_dir(repo_dir)
                .args(["branch", "-D", branch_name])
                .output();
        }
        let _ = Command::new("git")
            .current_dir(repo_dir)
            .args(["worktree", "prune"])
            .output();
    }
    if worktree_dir.exists() {
        let _ = std::fs::remove_dir_all(worktree_dir);
    }
    Ok(())
}

/// Remove orphaned worktree directories on startup that are not referenced by any `promoted` patch run.
pub fn cleanup_orphan_worktrees(worktree_root: &Path, preserved_paths: &HashSet<PathBuf>) -> usize {
    if !worktree_root.is_dir() {
        return 0;
    }
    let mut removed = 0usize;
    let Ok(agent_dirs) = std::fs::read_dir(worktree_root) else {
        return 0;
    };
    for agent_entry in agent_dirs.flatten() {
        let agent_path = agent_entry.path();
        if !agent_path.is_dir() {
            continue;
        }
        let Ok(run_dirs) = std::fs::read_dir(&agent_path) else {
            continue;
        };
        for run_entry in run_dirs.flatten() {
            let wt_path = run_entry.path();
            if !wt_path.is_dir() {
                continue;
            }
            let canon = std::fs::canonicalize(&wt_path).unwrap_or_else(|_| wt_path.clone());
            if preserved_paths.contains(&canon) || preserved_paths.contains(&wt_path) {
                continue;
            }
            if std::fs::remove_dir_all(&wt_path).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

fn resolve_confined_path(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let p = Path::new(rel.trim());
    if p.is_absolute() || rel.trim().is_empty() {
        return Err("path must be relative to the isolated worktree root".to_owned());
    }
    for comp in p.components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return Err("path traversal outside isolated worktree is forbidden".to_owned());
        }
    }
    let root_canon =
        std::fs::canonicalize(root).map_err(|e| format!("canonicalize worktree root: {e}"))?;
    let joined = root_canon.join(p);
    let canon = std::fs::canonicalize(&joined)
        .map_err(|e| format!("resolve target file '{}': {e}", rel))?;
    if !canon.starts_with(&root_canon) {
        return Err("resolved symlink escapes isolated worktree boundary".to_owned());
    }
    Ok(canon)
}

fn truncate_tail(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_owned();
    }
    let skip = total.saturating_sub(max_chars);
    let tail: String = text.chars().skip(skip).collect();
    format!("... ({skip} chars truncated)\n{tail}")
}

fn truncate_head(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_owned();
    }
    let head: String = text.chars().take(max_chars).collect();
    format!("{head}\n... ({} more chars truncated)", total - max_chars)
}
