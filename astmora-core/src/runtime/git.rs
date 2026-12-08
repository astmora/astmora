//! Pure Git plumbing, Shadow Tree snapshots, structured Unified Diff / Hunk parsing,
//! and safe file/hunk staging & discard operations.
//!
//! Zero TUI or web framework dependencies: shared across the pure `astmora-core` runtime,
//! `CheckpointStore`, `WorktreeManager`, and any embedded client or TUI.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Upper bound on untracked files for Shadow Git Tree capture to avoid bloating or hanging
/// on misconfigured repos missing `.gitignore` entries (prevents runaway workspace indexing).
const SHADOW_TREE_MAX_UNTRACKED_FILES: usize = 800;
const SHADOW_TREE_MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const UNTRACKED_PREVIEW_MAX_BYTES: usize = 256 * 1024;
const UNTRACKED_PREVIEW_MAX_LINES: usize = 2_000;

// ---------------------------------------------------------------------------
// Repository path / symlink guards & Git argument hardening
// ---------------------------------------------------------------------------

/// Normalize `raw` into a `/`-joined repo-relative path, rejecting anything that could escape
/// the repository (absolute paths, `..`, `.`, drive prefixes, NUL, backslashes).
/// Legitimate in-repo names starting with `-` stay allowed: every git call uses `--`.
fn validate_repo_rel_path(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("path 不能为空".to_owned());
    }
    if raw.contains('\0') {
        return Err("path 含有 NUL 字符".to_owned());
    }
    if raw.contains('\\') {
        return Err(format!("path 含有反斜杠，已拒绝：{raw}"));
    }
    let p = Path::new(raw);
    if p.is_absolute() {
        return Err(format!("拒绝绝对路径：{raw}"));
    }
    let mut segs: Vec<&str> = Vec::new();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg
                    .to_str()
                    .ok_or_else(|| format!("path 含有非 UTF-8 分量：{raw}"))?;
                segs.push(s);
            }
            _ => return Err(format!("拒绝越界路径分量：{raw}")),
        }
    }
    if segs.is_empty() {
        return Err("path 不能为空".to_owned());
    }
    Ok(segs.join("/"))
}

/// Resolve `raw` to an absolute path guaranteed to stay inside `repo_root`.
/// Any *existing* parent component that is a symlink is rejected outright (fail-closed), and the
/// canonicalized parent must still live under the canonical repository root.
fn resolve_safe_repo_path(repo_root: &Path, raw: &str) -> Result<PathBuf, String> {
    let rel = validate_repo_rel_path(raw)?;
    let repo_canon = std::fs::canonicalize(repo_root)
        .map_err(|e| format!("canonicalize repo root 失败：{e}"))?;
    let segs: Vec<&str> = rel.split('/').collect();
    let mut parent = repo_canon.clone();
    for seg in &segs[..segs.len() - 1] {
        parent.push(seg);
        if let Ok(meta) = std::fs::symlink_metadata(&parent) {
            if meta.file_type().is_symlink() {
                return Err(format!("拒绝穿越符号链接目录：{rel}"));
            }
        }
    }
    if let Ok(parent_canon) = std::fs::canonicalize(&parent) {
        if !parent_canon.starts_with(&repo_canon) {
            return Err(format!("路径逃逸出仓库根目录：{rel}"));
        }
        parent = parent_canon;
    }
    parent.push(segs[segs.len() - 1]);
    Ok(parent)
}

/// Reject anything that git could interpret as an option instead of a revision.
fn validate_git_rev(rev: &str) -> Result<&str, String> {
    if rev.is_empty() {
        return Err("git revision 不能为空".to_owned());
    }
    if rev.starts_with('-') {
        return Err(format!("拒绝 git 选项注入：{rev}"));
    }
    if rev.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("git revision 含有空白或控制字符：{rev:?}"));
    }
    Ok(rev)
}

/// Hardened `git` command factory: blocks `ext::` transport helpers and interactive prompts.
fn git_cmd(repo_root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.args(["-c", "protocol.ext.allow=never"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(repo_root);
    cmd
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitFileKind {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Conflicted,
}

impl GitFileKind {
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Modified => "M",
            Self::Added => "A",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Untracked => "?",
            Self::Conflicted => "!",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitFileStatus {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged: Option<GitFileKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unstaged: Option<GitFileKind>,
    pub additions: usize,
    pub deletions: usize,
}

impl GitFileStatus {
    pub fn primary_kind(&self) -> GitFileKind {
        self.unstaged
            .or(self.staged)
            .unwrap_or(GitFileKind::Modified)
    }

    pub fn is_untracked(&self) -> bool {
        self.unstaged == Some(GitFileKind::Untracked) && self.staged.is_none()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitWorktreeListEntry {
    pub path: PathBuf,
    pub head: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub bare: bool,
    pub detached: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRepoStatus {
    pub repo_root: PathBuf,
    pub branch: String,
    pub head_short: String,
    pub is_worktree: bool,
    pub ahead: usize,
    pub behind: usize,
    pub files: Vec<GitFileStatus>,
    pub total_additions: usize,
    pub total_deletions: usize,
    pub worktrees: Vec<GitWorktreeListEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitCommitSummary {
    pub sha: String,
    pub short_sha: String,
    pub subject: String,
    pub author: String,
    pub relative_time: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffLineKind {
    Context,
    Add,
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_line: Option<usize>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffHunk {
    pub header: String,
    pub old_start: usize,
    pub old_count: usize,
    pub new_start: usize,
    pub new_count: usize,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: GitFileKind,
    pub staged: bool,
    pub additions: usize,
    pub deletions: usize,
    pub is_binary: bool,
    pub hunks: Vec<DiffHunk>,
}

/// Detect the enclosing Git top-level working tree for `cwd`.
pub fn detect_repo_root(cwd: &Path) -> Option<PathBuf> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(cwd)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if raw.is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    Some(std::fs::canonicalize(&path).unwrap_or(path))
}

/// Guardrail against misconfigured home/root `.git` directories (prevents runaway scan bloat).
pub fn is_safe_git_root(root: &Path) -> bool {
    let canon = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    if canon.parent().is_none() {
        return false; // Never snapshot `/` or drive root
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home_p = PathBuf::from(home);
        let home_canon = std::fs::canonicalize(&home_p).unwrap_or(home_p);
        if canon == home_canon {
            return false; // Never snapshot user's entire home directory
        }
    }
    true
}

/// Resolve the shared `.git` common directory (works cleanly in both main checkouts and worktrees).
pub fn git_common_dir(repo_root: &Path) -> Option<PathBuf> {
    let out = Command::new("git")
        .args(["rev-parse", "--git-common-dir"])
        .current_dir(repo_root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if raw.is_empty() {
        return None;
    }
    let p = PathBuf::from(raw);
    let abs = if p.is_absolute() {
        p
    } else {
        repo_root.join(p)
    };
    Some(std::fs::canonicalize(&abs).unwrap_or(abs))
}

/// Check whether the repo already has at least one commit (`HEAD` resolves).
pub fn has_head_commit(repo_root: &Path) -> bool {
    Command::new("git")
        .args(["rev-parse", "--verify", "HEAD"])
        .current_dir(repo_root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Collect live Git branch, ahead/behind, dirty file statuses, line stats, and worktree list.
pub fn inspect_repo_status(cwd: &Path) -> Option<GitRepoStatus> {
    let repo_root = detect_repo_root(cwd)?;

    // Determine whether this checkout is a linked worktree (`.git` is a file, not a directory).
    let is_worktree = repo_root.join(".git").is_file();

    let status_out = Command::new("git")
        .args([
            "-c",
            "core.quotepath=false",
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=all",
        ])
        .current_dir(&repo_root)
        .output()
        .ok()?;
    if !status_out.status.success() {
        return None;
    }

    let mut branch = String::from("HEAD");
    let mut head_short = String::new();
    let mut ahead = 0usize;
    let mut behind = 0usize;
    let mut files_map: BTreeMap<String, GitFileStatus> = BTreeMap::new();

    for line in String::from_utf8_lossy(&status_out.stdout).lines() {
        if let Some(rest) = line.strip_prefix("# branch.oid ") {
            let trimmed = rest.trim();
            if trimmed != "(initial)" && !trimmed.is_empty() {
                head_short = trimmed.chars().take(7).collect();
            }
        } else if let Some(rest) = line.strip_prefix("# branch.head ") {
            let trimmed = rest.trim();
            if trimmed == "(detached)" {
                branch = if head_short.is_empty() {
                    "detached".to_owned()
                } else {
                    format!("@{head_short}")
                };
            } else if !trimmed.is_empty() {
                branch = trimmed.to_owned();
            }
        } else if let Some(rest) = line.strip_prefix("# branch.ab ") {
            for tok in rest.split_whitespace() {
                if let Some(a) = tok.strip_prefix('+') {
                    ahead = a.parse::<usize>().unwrap_or(0);
                } else if let Some(b) = tok.strip_prefix('-') {
                    behind = b.parse::<usize>().unwrap_or(0);
                }
            }
        } else if let Some(rest) = line.strip_prefix("1 ") {
            // 1 XY sub mH mI mW hH hI path
            let mut parts = rest.splitn(8, ' ');
            let xy = parts.next().unwrap_or("..");
            let path = parts.nth(6).unwrap_or("").trim();
            if !path.is_empty() {
                let bytes = xy.as_bytes();
                let staged = bytes.first().and_then(|&b| porcelain_kind(b));
                let unstaged = bytes.get(1).and_then(|&b| porcelain_kind(b));
                files_map.insert(
                    path.to_owned(),
                    GitFileStatus {
                        path: path.to_owned(),
                        old_path: None,
                        staged,
                        unstaged,
                        additions: 0,
                        deletions: 0,
                    },
                );
            }
        } else if let Some(rest) = line.strip_prefix("2 ") {
            // 2 XY sub mH mI mW hH hI Xscore path\torigPath
            let mut parts = rest.splitn(9, ' ');
            let xy = parts.next().unwrap_or("..");
            let paths_part = parts.nth(7).unwrap_or("");
            let (new_path, old_path) = match paths_part.split_once('\t') {
                Some((n, o)) => (n.trim(), Some(o.trim().to_owned())),
                None => (paths_part.trim(), None),
            };
            if !new_path.is_empty() {
                let bytes = xy.as_bytes();
                let staged = bytes.first().and_then(|&b| porcelain_kind(b));
                let unstaged = bytes.get(1).and_then(|&b| porcelain_kind(b));
                files_map.insert(
                    new_path.to_owned(),
                    GitFileStatus {
                        path: new_path.to_owned(),
                        old_path,
                        staged,
                        unstaged,
                        additions: 0,
                        deletions: 0,
                    },
                );
            }
        } else if let Some(rest) = line.strip_prefix("u ") {
            // Unmerged / conflicted entry
            let path = rest.splitn(10, ' ').last().unwrap_or("").trim();
            if !path.is_empty() {
                files_map.insert(
                    path.to_owned(),
                    GitFileStatus {
                        path: path.to_owned(),
                        old_path: None,
                        staged: Some(GitFileKind::Conflicted),
                        unstaged: Some(GitFileKind::Conflicted),
                        additions: 0,
                        deletions: 0,
                    },
                );
            }
        } else if let Some(rest) = line.strip_prefix("? ") {
            let path = rest.trim();
            if !path.is_empty() && !path.starts_with(".astmora/worktrees/") {
                let approx_lines = count_file_lines_capped(&repo_root.join(path), 10_000);
                files_map.insert(
                    path.to_owned(),
                    GitFileStatus {
                        path: path.to_owned(),
                        old_path: None,
                        staged: None,
                        unstaged: Some(GitFileKind::Untracked),
                        additions: approx_lines,
                        deletions: 0,
                    },
                );
            }
        }
    }

    // Merge line-level additions/deletions from git diff --numstat (HEAD, or unstaged + staged on unborn HEAD).
    let has_head = has_head_commit(&repo_root);
    let numstat_batches: Vec<&[&str]> = if has_head {
        vec![&["-c", "core.quotepath=false", "diff", "HEAD", "--numstat"]]
    } else {
        vec![
            &["-c", "core.quotepath=false", "diff", "--numstat"],
            &[
                "-c",
                "core.quotepath=false",
                "diff",
                "--cached",
                "--numstat",
            ],
        ]
    };
    for batch_args in numstat_batches {
        if let Ok(out) = Command::new("git")
            .args(batch_args)
            .current_dir(&repo_root)
            .output()
        {
            if out.status.success() {
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    let mut cols = line.split('\t');
                    let add = cols
                        .next()
                        .and_then(|s| s.parse::<usize>().ok())
                        .unwrap_or(0);
                    let del = cols
                        .next()
                        .and_then(|s| s.parse::<usize>().ok())
                        .unwrap_or(0);
                    let path = cols.next().unwrap_or("").trim();
                    if let Some(entry) = files_map.get_mut(path) {
                        if has_head {
                            entry.additions = add;
                            entry.deletions = del;
                        } else {
                            entry.additions = entry.additions.saturating_add(add);
                            entry.deletions = entry.deletions.saturating_add(del);
                        }
                    }
                }
            }
        }
    }

    let files: Vec<GitFileStatus> = files_map.into_values().collect();
    let total_additions = files.iter().map(|f| f.additions).sum();
    let total_deletions = files.iter().map(|f| f.deletions).sum();
    let worktrees = list_git_worktrees(&repo_root);

    Some(GitRepoStatus {
        repo_root,
        branch,
        head_short,
        is_worktree,
        ahead,
        behind,
        files,
        total_additions,
        total_deletions,
        worktrees,
    })
}

pub fn list_git_worktrees(repo_root: &Path) -> Vec<GitWorktreeListEntry> {
    let Ok(out) = Command::new("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(repo_root)
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let mut entries = Vec::new();
    let mut cur: Option<GitWorktreeListEntry> = None;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if let Some(entry) = cur.take() {
                entries.push(entry);
            }
            continue;
        }
        if let Some(path) = trimmed.strip_prefix("worktree ") {
            if let Some(entry) = cur.take() {
                entries.push(entry);
            }
            cur = Some(GitWorktreeListEntry {
                path: PathBuf::from(path.trim()),
                head: String::new(),
                branch: None,
                bare: false,
                detached: false,
            });
        } else if let Some(entry) = cur.as_mut() {
            if let Some(head) = trimmed.strip_prefix("HEAD ") {
                entry.head = head.trim().chars().take(7).collect();
            } else if let Some(branch) = trimmed.strip_prefix("branch ") {
                let b = branch
                    .trim()
                    .strip_prefix("refs/heads/")
                    .unwrap_or(branch.trim());
                entry.branch = Some(b.to_owned());
            } else if trimmed == "bare" {
                entry.bare = true;
            } else if trimmed == "detached" {
                entry.detached = true;
            }
        }
    }
    if let Some(entry) = cur.take() {
        entries.push(entry);
    }
    entries
}

/// Detect the most sensible base branch for PR-style diffs (`main` / `master` / `origin/main`).
pub fn default_base_branch(repo_root: &Path) -> String {
    for candidate in ["main", "master", "origin/main", "origin/master"] {
        let ok = Command::new("git")
            .args(["rev-parse", "--verify", "--quiet", candidate])
            .current_dir(repo_root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return candidate.to_owned();
        }
    }
    "HEAD~1".to_owned()
}

/// Return the recent commits for `/review` commit selection and `/commit` style reference.
pub fn list_recent_commits(repo_root: &Path, limit: usize) -> Vec<GitCommitSummary> {
    let limit_str = limit.clamp(1, 50).to_string();
    let Ok(out) = Command::new("git")
        .args([
            "log",
            "-n",
            &limit_str,
            "--pretty=format:%H\t%h\t%s\t%an\t%cr",
        ])
        .current_dir(repo_root)
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(5, '\t');
            let sha = parts.next()?.trim().to_owned();
            let short_sha = parts.next()?.trim().to_owned();
            let subject = parts.next()?.trim().to_owned();
            let author = parts.next().unwrap_or("").trim().to_owned();
            let relative_time = parts.next().unwrap_or("").trim().to_owned();
            if sha.is_empty() {
                None
            } else {
                Some(GitCommitSummary {
                    sha,
                    short_sha,
                    subject,
                    author,
                    relative_time,
                })
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Shadow Git Tree Snapshot Engine (isolated GIT_INDEX_FILE + git write-tree)
// ---------------------------------------------------------------------------

/// Capture a complete working-tree snapshot as a Git tree object SHA using an isolated
/// temporary `GIT_INDEX_FILE`. Never modifies the user's `.git/index`, `HEAD`, or `git log`.
pub fn capture_shadow_tree(repo_root: &Path, scratch_dir: &Path) -> Result<String, String> {
    if !is_safe_git_root(repo_root) {
        return Err("refusing shadow tree snapshot on home or filesystem root".into());
    }
    std::fs::create_dir_all(scratch_dir).map_err(|e| format!("create shadow scratch dir: {e}"))?;

    // Guardrail: count untracked files so a misconfigured repo missing `.gitignore` never hangs.
    let untracked = list_untracked_files(repo_root);
    if untracked.len() > SHADOW_TREE_MAX_UNTRACKED_FILES {
        return Err(format!(
            "too many untracked files ({} > {}); skipping shadow tree snapshot",
            untracked.len(),
            SHADOW_TREE_MAX_UNTRACKED_FILES
        ));
    }

    let idx_path = scratch_dir.join(format!("shadow-{}.idx", Uuid::new_v4().simple()));
    struct CleanupIdx(PathBuf);
    impl Drop for CleanupIdx {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _cleanup = CleanupIdx(idx_path.clone());

    // 1. Seed temporary index from HEAD if it exists.
    if has_head_commit(repo_root) {
        let out = Command::new("git")
            .args(["read-tree", "HEAD"])
            .env("GIT_INDEX_FILE", &idx_path)
            .current_dir(repo_root)
            .output()
            .map_err(|e| format!("git read-tree HEAD: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "git read-tree HEAD failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }

    // 2. Stage all tracked changes (modifications & deletions) into the temporary index.
    let upd = Command::new("git")
        .args(["add", "-u", "--", "."])
        .env("GIT_INDEX_FILE", &idx_path)
        .current_dir(repo_root)
        .output()
        .map_err(|e| format!("git add -u: {e}"))?;
    if !upd.status.success() {
        return Err(format!(
            "git add -u failed: {}",
            String::from_utf8_lossy(&upd.stderr).trim()
        ));
    }

    // 3. Stage safe non-oversized untracked files (excluding `.data/` and `.astmora/worktrees/`).
    let safe_untracked: Vec<String> = untracked
        .into_iter()
        .filter(|rel| {
            if rel.starts_with(".data/") || rel == ".data" || rel.starts_with(".astmora/worktrees/")
            {
                return false;
            }
            // `symlink_metadata` (not `metadata`) so brand-new *dangling* symlinks and
            // directory-replacing symlinks are captured too — otherwise `restore_shadow_tree`
            // could never clean them up.
            match std::fs::symlink_metadata(repo_root.join(rel)) {
                Ok(m) if m.file_type().is_symlink() => true,
                Ok(m) => m.is_file() && m.len() <= SHADOW_TREE_MAX_FILE_BYTES,
                Err(_) => false,
            }
        })
        .collect();
    for chunk in safe_untracked.chunks(120) {
        let mut cmd = Command::new("git");
        cmd.args(["add", "--"])
            .args(chunk)
            .env("GIT_INDEX_FILE", &idx_path)
            .current_dir(repo_root);
        let out = cmd
            .output()
            .map_err(|e| format!("git add untracked: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "git add untracked failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }

    // 4. Freeze the temporary index into an immutable Git tree object SHA.
    let tree_out = Command::new("git")
        .args(["write-tree"])
        .env("GIT_INDEX_FILE", &idx_path)
        .current_dir(repo_root)
        .output()
        .map_err(|e| format!("git write-tree: {e}"))?;
    if !tree_out.status.success() {
        return Err(format!(
            "git write-tree failed: {}",
            String::from_utf8_lossy(&tree_out.stderr).trim()
        ));
    }
    let sha = String::from_utf8_lossy(&tree_out.stdout).trim().to_owned();
    if sha.is_empty() {
        return Err("git write-tree returned empty sha".into());
    }
    Ok(sha)
}

/// Return changed relative file paths between two Git tree SHAs.
pub fn changed_paths_between_trees(
    repo_root: &Path,
    tree_before: &str,
    tree_after: &str,
) -> Vec<String> {
    if tree_before == tree_after {
        return Vec::new();
    }
    if validate_git_rev(tree_before).is_err() || validate_git_rev(tree_after).is_err() {
        return Vec::new();
    }
    let Ok(out) = git_cmd(repo_root)
        .args([
            "-c",
            "core.quotepath=false",
            "diff-tree",
            "-r",
            "--no-renames",
            "--name-only",
            tree_before,
            tree_after,
        ])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// Restore the working tree to match `target_tree` WITHOUT touching the user's `.git/index` or `HEAD`.
/// Returns `(restored_paths, deleted_paths)`.
pub fn restore_shadow_tree(
    repo_root: &Path,
    scratch_dir: &Path,
    target_tree: &str,
) -> Result<(Vec<String>, Vec<String>), String> {
    validate_git_rev(target_tree)?;
    let current_tree = capture_shadow_tree(repo_root, scratch_dir)?;
    if current_tree == target_tree {
        return Ok((Vec::new(), Vec::new()));
    }

    let diff_out = git_cmd(repo_root)
        .args([
            "-c",
            "core.quotepath=false",
            "diff-tree",
            "-r",
            "--no-renames",
            "--name-status",
            target_tree,
            &current_tree,
        ])
        .output()
        .map_err(|e| format!("git diff-tree restore: {e}"))?;
    if !diff_out.status.success() {
        return Err(format!(
            "git diff-tree failed: {}",
            String::from_utf8_lossy(&diff_out.stderr).trim()
        ));
    }

    let mut to_restore: Vec<String> = Vec::new();
    let mut to_delete: Vec<String> = Vec::new();
    for line in String::from_utf8_lossy(&diff_out.stdout).lines() {
        let mut parts = line.splitn(2, '\t');
        let status = parts.next().unwrap_or("").trim();
        let path = parts.next().unwrap_or("").trim();
        if path.is_empty() || path.starts_with(".data/") || path.starts_with(".astmora/worktrees/")
        {
            continue;
        }
        // `target_tree -> current_tree`:
        // 'A' means added AFTER target_tree -> delete it to rewind back to target_tree.
        // 'M' or 'D' means existed in target_tree -> write exact blob from target_tree back to disk.
        if status.starts_with('A') {
            to_delete.push(path.to_owned());
        } else {
            to_restore.push(path.to_owned());
        }
    }

    // Delete FIRST: a turn may have replaced a tracked directory with a symlink pointing outside
    // the repo. Removing the symlink before restoring its former children is what keeps the
    // outside directory untouched.
    let mut deleted = Vec::new();
    for rel in &to_delete {
        let abs = resolve_safe_repo_path(repo_root, rel)?;
        // `symlink_metadata` also matches dangling symlinks, which `is_file()` would miss.
        if let Ok(meta) = std::fs::symlink_metadata(&abs) {
            if meta.file_type().is_file() || meta.file_type().is_symlink() {
                std::fs::remove_file(&abs).map_err(|e| format!("delete {rel}: {e}"))?;
                deleted.push(rel.clone());
            }
        }
    }

    // Write blobs directly via `git show <target_tree>:<path>` so `.git/index` stays completely untouched!
    let mut restored = Vec::new();
    for rel in &to_restore {
        let abs = resolve_safe_repo_path(repo_root, rel)?;
        if let Ok(meta) = std::fs::symlink_metadata(&abs) {
            if meta.file_type().is_symlink() {
                // Never write through a symlink: drop it so the blob lands inside the repo.
                std::fs::remove_file(&abs).map_err(|e| format!("remove symlink {rel}: {e}"))?;
            } else if meta.file_type().is_dir() {
                return Err(format!("拒绝覆盖目录：{rel}"));
            }
        }
        let spec = format!("{target_tree}:{rel}");
        let blob = git_cmd(repo_root)
            .args(["show", &spec])
            .output()
            .map_err(|e| format!("git show {spec}: {e}"))?;
        if !blob.status.success() {
            return Err(format!(
                "git show {spec} failed: {}",
                String::from_utf8_lossy(&blob.stderr).trim()
            ));
        }
        if let Some(parent) = abs.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        crate::domain::atomic_write_bytes(&abs, &blob.stdout)
            .map_err(|e| format!("restore {rel}: {e}"))?;
        restored.push(rel.clone());
    }

    Ok((restored, deleted))
}

// ---------------------------------------------------------------------------
// Structured Unified Diff Loading & Parsing
// ---------------------------------------------------------------------------

/// Load all uncommitted working-tree diffs (`git diff HEAD` or `git diff`) plus full
/// untracked non-binary new files when `include_untracked` is true.
pub fn load_working_tree_diff(repo_root: &Path, include_untracked: bool) -> Vec<DiffFile> {
    let args: &[&str] = if has_head_commit(repo_root) {
        &["diff", "HEAD", "--no-color", "--unified=3"]
    } else {
        &["diff", "--no-color", "--unified=3"]
    };
    let mut files = run_git_diff(repo_root, args, false).unwrap_or_default();

    // When there is no HEAD yet, also include staged files from `git diff --cached`.
    if !has_head_commit(repo_root) {
        let staged = load_staged_diff(repo_root);
        let existing: HashSet<String> = files.iter().map(|f| f.path.clone()).collect();
        for sf in staged {
            if !existing.contains(&sf.path) {
                files.push(sf);
            }
        }
    }

    if include_untracked {
        let existing: HashSet<String> = files.iter().map(|f| f.path.clone()).collect();
        for rel in list_untracked_files(repo_root) {
            if rel.starts_with(".astmora/worktrees/")
                || rel.starts_with(".data/")
                || existing.contains(&rel)
            {
                continue;
            }
            if let Some(df) = build_untracked_diff_file(repo_root, &rel) {
                files.push(df);
            }
        }
    }

    files.sort_by(|a, b| a.path.cmp(&b.path));
    files
}

/// Load staged diffs (`git diff --cached`).
pub fn load_staged_diff(repo_root: &Path) -> Vec<DiffFile> {
    run_git_diff(
        repo_root,
        &["diff", "--cached", "--no-color", "--unified=3"],
        true,
    )
    .unwrap_or_default()
}

/// Load strict PR-style branch diff against `merge-base(base_branch, HEAD)...HEAD`.
/// Never leaks dirty uncommitted working-tree edits (ensures clean baseline isolation).
pub fn load_branch_diff(
    repo_root: &Path,
    base_branch: &str,
) -> Result<(String, Vec<DiffFile>), String> {
    validate_git_rev(base_branch)?;
    let mb_out = git_cmd(repo_root)
        .args(["merge-base", base_branch, "HEAD"])
        .output()
        .map_err(|e| format!("git merge-base: {e}"))?;
    if !mb_out.status.success() {
        return Err(format!(
            "无法计算 `{base_branch}` 与 HEAD 的 merge-base：{}",
            String::from_utf8_lossy(&mb_out.stderr).trim()
        ));
    }
    let merge_base = String::from_utf8_lossy(&mb_out.stdout).trim().to_owned();
    validate_git_rev(&merge_base)?;
    let range = format!("{merge_base}..HEAD");
    let files = run_git_diff(
        repo_root,
        &["diff", &range, "--no-color", "--unified=3", "--"],
        false,
    )?;
    Ok((merge_base, files))
}

/// Load the diff introduced by a single commit SHA.
pub fn load_commit_diff(repo_root: &Path, sha: &str) -> Result<Vec<DiffFile>, String> {
    validate_git_rev(sha)?;
    let out = git_cmd(repo_root)
        .args([
            "-c",
            "core.quotepath=false",
            "show",
            "--format=",
            "--no-color",
            "--unified=3",
            sha,
            "--",
        ])
        .output()
        .map_err(|e| format!("git show {sha}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "读取 commit `{sha}` 失败：{}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(parse_unified_diff(
        &String::from_utf8_lossy(&out.stdout),
        false,
    ))
}

/// Load structured diff between two Shadow Git Tree SHAs (drives Turn-by-Turn `/diff`).
pub fn load_tree_diff(
    repo_root: &Path,
    tree_before: &str,
    tree_after: &str,
) -> Result<Vec<DiffFile>, String> {
    validate_git_rev(tree_before)?;
    validate_git_rev(tree_after)?;
    run_git_diff(
        repo_root,
        &[
            "diff",
            tree_before,
            tree_after,
            "--no-color",
            "--unified=3",
            "--",
        ],
        false,
    )
}

fn run_git_diff(repo_root: &Path, args: &[&str], staged: bool) -> Result<Vec<DiffFile>, String> {
    let out = git_cmd(repo_root)
        .args(["-c", "core.quotepath=false"])
        .args(args)
        .output()
        .map_err(|e| format!("git diff: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git diff 失败：{}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(parse_unified_diff(
        &String::from_utf8_lossy(&out.stdout),
        staged,
    ))
}

/// Parse standard unified git diff output into structured files, hunks, and numbered lines.
pub fn parse_unified_diff(raw: &str, staged: bool) -> Vec<DiffFile> {
    let mut files: Vec<DiffFile> = Vec::new();
    let mut cur_file: Option<DiffFile> = None;
    let mut cur_hunk: Option<DiffHunk> = None;
    let mut old_ln: usize = 0;
    let mut new_ln: usize = 0;

    let flush_hunk = |file: &mut Option<DiffFile>, hunk: &mut Option<DiffHunk>| {
        if let (Some(f), Some(h)) = (file.as_mut(), hunk.take()) {
            f.hunks.push(h);
        }
    };
    let flush_file =
        |files: &mut Vec<DiffFile>, file: &mut Option<DiffFile>, hunk: &mut Option<DiffHunk>| {
            flush_hunk(file, hunk);
            if let Some(f) = file.take() {
                files.push(f);
            }
        };

    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush_file(&mut files, &mut cur_file, &mut cur_hunk);
            let (old_p, new_p) = parse_diff_git_paths(rest);
            cur_file = Some(DiffFile {
                path: new_p.clone(),
                old_path: if old_p != new_p { Some(old_p) } else { None },
                status: GitFileKind::Modified,
                staged,
                additions: 0,
                deletions: 0,
                is_binary: false,
                hunks: Vec::new(),
            });
            continue;
        }

        let Some(file) = cur_file.as_mut() else {
            continue;
        };

        if line.starts_with("new file mode ") {
            file.status = GitFileKind::Added;
            continue;
        }
        if line.starts_with("deleted file mode ") {
            file.status = GitFileKind::Deleted;
            continue;
        }
        if let Some(from) = line.strip_prefix("rename from ") {
            file.old_path = Some(from.trim().to_owned());
            file.status = GitFileKind::Renamed;
            continue;
        }
        if let Some(to) = line.strip_prefix("rename to ") {
            file.path = to.trim().to_owned();
            file.status = GitFileKind::Renamed;
            continue;
        }
        if line.starts_with("Binary files ") || line == "GIT binary patch" {
            file.is_binary = true;
            continue;
        }
        if line.starts_with("index ")
            || line.starts_with("old mode ")
            || line.starts_with("new mode ")
            || line.starts_with("similarity index ")
            || line.starts_with("dissimilarity index ")
            || line.starts_with("--- ")
            || line.starts_with("+++ ")
        {
            continue;
        }

        if line.starts_with("@@ ") {
            flush_hunk(&mut cur_file, &mut cur_hunk);
            if let Some((os, oc, ns, nc)) = parse_hunk_header(line) {
                old_ln = os;
                new_ln = ns;
                cur_hunk = Some(DiffHunk {
                    header: line.to_owned(),
                    old_start: os,
                    old_count: oc,
                    new_start: ns,
                    new_count: nc,
                    lines: Vec::new(),
                });
            }
            continue;
        }

        if let Some(hunk) = cur_hunk.as_mut() {
            if let Some(added) = line.strip_prefix('+') {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Add,
                    old_line: None,
                    new_line: Some(new_ln),
                    text: added.to_owned(),
                });
                new_ln += 1;
                if let Some(f) = cur_file.as_mut() {
                    f.additions += 1;
                }
            } else if let Some(deleted) = line.strip_prefix('-') {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Delete,
                    old_line: Some(old_ln),
                    new_line: None,
                    text: deleted.to_owned(),
                });
                old_ln += 1;
                if let Some(f) = cur_file.as_mut() {
                    f.deletions += 1;
                }
            } else if let Some(ctx) = line.strip_prefix(' ') {
                hunk.lines.push(DiffLine {
                    kind: DiffLineKind::Context,
                    old_line: Some(old_ln),
                    new_line: Some(new_ln),
                    text: ctx.to_owned(),
                });
                old_ln += 1;
                new_ln += 1;
            } else if line.starts_with("\\ No newline at end of file") {
                // Keep parser aligned without incrementing line numbers.
            }
        }
    }

    flush_file(&mut files, &mut cur_file, &mut cur_hunk);
    files
}

fn parse_diff_git_paths(rest: &str) -> (String, String) {
    let trimmed = rest.trim();

    // 1) Symmetric unquoted header `a/<p> b/<p>`: exact even when <p> itself contains " b/".
    if !trimmed.starts_with('"') && trimmed.len() >= 5 && trimmed.len() % 2 == 1 {
        let mid = trimmed.len() / 2;
        if trimmed.as_bytes()[mid] == b' ' {
            let (left, right) = trimmed.split_at(mid);
            let right = &right[1..];
            if let (Some(a), Some(b)) = (left.strip_prefix("a/"), right.strip_prefix("b/")) {
                if a == b {
                    return (a.to_owned(), b.to_owned());
                }
            }
        }
    }

    // 2) Quoted header `"a/<p>" "b/<p>"` (core.quotepath): split on paired unescaped quotes.
    if trimmed.starts_with('"') {
        if let Some(end) = find_unescaped_quote(&trimmed[1..]) {
            let left = &trimmed[1..1 + end];
            let remainder = trimmed[1 + end + 1..].trim_start();
            if let Some(right_raw) = remainder.strip_prefix('"') {
                if let Some(end2) = find_unescaped_quote(right_raw) {
                    let right = &right_raw[..end2];
                    let a = left.strip_prefix("a/").unwrap_or(left);
                    let b = right.strip_prefix("b/").unwrap_or(right);
                    return (a.to_owned(), b.to_owned());
                }
            }
        }
    }

    // 3) Fallback: `a/src/foo.rs b/src/foo.rs` (handles spaces via ` b/` split).
    if let Some((a_part, b_part)) = trimmed.split_once(" b/") {
        let a = a_part
            .trim()
            .trim_matches('"')
            .strip_prefix("a/")
            .unwrap_or(a_part.trim());
        let b = b_part.trim().trim_matches('"');
        return (a.to_owned(), b.to_owned());
    }
    (trimmed.to_owned(), trimmed.to_owned())
}

fn find_unescaped_quote(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return Some(i),
            _ => i += 1,
        }
    }
    None
}

fn parse_hunk_header(line: &str) -> Option<(usize, usize, usize, usize)> {
    // `@@ -12,7 +12,9 @@ optional fn context`
    let after_open = line.strip_prefix("@@ ")?;
    let (range_part, _) = after_open.split_once(" @@")?;
    let mut parts = range_part.split_whitespace();
    let old_part = parts.next()?.strip_prefix('-')?;
    let new_part = parts.next()?.strip_prefix('+')?;
    let (os, oc) = parse_range_pair(old_part)?;
    let (ns, nc) = parse_range_pair(new_part)?;
    Some((os, oc, ns, nc))
}

fn parse_range_pair(raw: &str) -> Option<(usize, usize)> {
    if let Some((s, c)) = raw.split_once(',') {
        Some((s.parse().ok()?, c.parse().ok()?))
    } else {
        Some((raw.parse().ok()?, 1))
    }
}

fn build_untracked_diff_file(repo_root: &Path, rel: &str) -> Option<DiffFile> {
    let abs = repo_root.join(rel);
    let meta = std::fs::metadata(&abs).ok()?;
    if !meta.is_file() {
        return None;
    }
    if meta.len() > UNTRACKED_PREVIEW_MAX_BYTES as u64 {
        return Some(DiffFile {
            path: rel.to_owned(),
            old_path: None,
            status: GitFileKind::Untracked,
            staged: false,
            additions: 0,
            deletions: 0,
            is_binary: true,
            hunks: Vec::new(),
        });
    }
    let bytes = std::fs::read(&abs).ok()?;
    if bytes.iter().take(4096).any(|&b| b == 0) {
        return Some(DiffFile {
            path: rel.to_owned(),
            old_path: None,
            status: GitFileKind::Untracked,
            staged: false,
            additions: 0,
            deletions: 0,
            is_binary: true,
            hunks: Vec::new(),
        });
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut diff_lines = Vec::new();
    for (idx, line) in text.lines().take(UNTRACKED_PREVIEW_MAX_LINES).enumerate() {
        diff_lines.push(DiffLine {
            kind: DiffLineKind::Add,
            old_line: None,
            new_line: Some(idx + 1),
            text: line.to_owned(),
        });
    }
    let count = diff_lines.len();
    let hunk = DiffHunk {
        header: format!("@@ -0,0 +1,{count} @@ (untracked new file)"),
        old_start: 0,
        old_count: 0,
        new_start: 1,
        new_count: count,
        lines: diff_lines,
    };
    Some(DiffFile {
        path: rel.to_owned(),
        old_path: None,
        status: GitFileKind::Untracked,
        staged: false,
        additions: count,
        deletions: 0,
        is_binary: false,
        hunks: vec![hunk],
    })
}

// ---------------------------------------------------------------------------
// File-Level & Hunk-Level Operations (Stage / Unstage / Discard / Commit)
// ---------------------------------------------------------------------------

pub fn stage_file(repo_root: &Path, path: &str) -> Result<(), String> {
    validate_repo_rel_path(path)?;
    run_git_ok(repo_root, &["add", "--", path])
}

pub fn unstage_file(repo_root: &Path, path: &str) -> Result<(), String> {
    validate_repo_rel_path(path)?;
    if has_head_commit(repo_root) {
        run_git_ok(repo_root, &["reset", "HEAD", "--", path])
    } else {
        run_git_ok(repo_root, &["rm", "--cached", "--", path])
    }
}

pub fn discard_file(repo_root: &Path, path: &str, is_untracked: bool) -> Result<(), String> {
    validate_repo_rel_path(path)?;
    if is_untracked {
        let abs = resolve_safe_repo_path(repo_root, path)?;
        if let Ok(meta) = std::fs::symlink_metadata(&abs) {
            if meta.file_type().is_file() || meta.file_type().is_symlink() {
                std::fs::remove_file(&abs).map_err(|e| format!("删除未跟踪文件失败：{e}"))?;
            }
        }
        return Ok(());
    }
    if has_head_commit(repo_root) {
        run_git_ok(repo_root, &["checkout", "HEAD", "--", path])
    } else {
        run_git_ok(repo_root, &["checkout", "--", path])
    }
}

/// Build a self-contained unified patch targeting a single hunk inside `file`.
pub fn build_single_hunk_patch(file: &DiffFile, hunk_idx: usize) -> Option<String> {
    let hunk = file.hunks.get(hunk_idx)?;
    let old_path = file.old_path.as_deref().unwrap_or(&file.path);
    let mut patch = String::new();
    patch.push_str(&format!("diff --git a/{old_path} b/{}\n", file.path));
    patch.push_str(&format!("--- a/{old_path}\n"));
    patch.push_str(&format!("+++ b/{}\n", file.path));
    patch.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        hunk.old_start, hunk.old_count, hunk.new_start, hunk.new_count
    ));
    for line in &hunk.lines {
        let prefix = match line.kind {
            DiffLineKind::Context => ' ',
            DiffLineKind::Add => '+',
            DiffLineKind::Delete => '-',
        };
        patch.push(prefix);
        patch.push_str(&line.text);
        patch.push('\n');
    }
    Some(patch)
}

pub fn stage_hunk(repo_root: &Path, file: &DiffFile, hunk_idx: usize) -> Result<(), String> {
    if file.status == GitFileKind::Untracked || file.status == GitFileKind::Added {
        return stage_file(repo_root, &file.path);
    }
    let patch = build_single_hunk_patch(file, hunk_idx)
        .ok_or_else(|| "无法构造该 Hunk 的补丁".to_owned())?;
    run_git_apply_stdin(repo_root, &["apply", "--cached", "--recount"], &patch)
}

pub fn unstage_hunk(repo_root: &Path, file: &DiffFile, hunk_idx: usize) -> Result<(), String> {
    if file.status == GitFileKind::Added {
        return unstage_file(repo_root, &file.path);
    }
    let patch = build_single_hunk_patch(file, hunk_idx)
        .ok_or_else(|| "无法构造该 Hunk 的反向补丁".to_owned())?;
    run_git_apply_stdin(
        repo_root,
        &["apply", "--cached", "--reverse", "--recount"],
        &patch,
    )
}

pub fn discard_hunk(repo_root: &Path, file: &DiffFile, hunk_idx: usize) -> Result<(), String> {
    if file.status == GitFileKind::Untracked {
        return discard_file(repo_root, &file.path, true);
    }
    let patch = build_single_hunk_patch(file, hunk_idx)
        .ok_or_else(|| "无法构造该 Hunk 的反向补丁".to_owned())?;
    run_git_apply_stdin(repo_root, &["apply", "--reverse", "--recount"], &patch)
}

pub fn commit_staged(repo_root: &Path, message: &str) -> Result<String, String> {
    let msg = message.trim();
    if msg.is_empty() {
        return Err("commit message 不能为空".into());
    }
    let out = Command::new("git")
        .args(["commit", "-m", msg])
        .current_dir(repo_root)
        .output()
        .map_err(|e| format!("git commit: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        return Err(if !stderr.is_empty() { stderr } else { stdout });
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Helper for building concise formatted diff text for AI `/review` or `/commit` prompts.
pub fn render_diff_files_excerpt(files: &[DiffFile], max_chars: usize) -> String {
    let mut out = String::new();
    for f in files {
        let header = format!(
            "=== {} [{}] (+{} -{}) ===\n",
            f.path,
            f.status.badge(),
            f.additions,
            f.deletions
        );
        if out.len() + header.len() > max_chars {
            out.push_str("\n... [diff truncated for context budget]\n");
            break;
        }
        out.push_str(&header);
        if f.is_binary {
            out.push_str("(binary file)\n");
            continue;
        }
        for h in &f.hunks {
            let hl = format!("{}\n", h.header);
            if out.len() + hl.len() > max_chars {
                out.push_str("... [hunk truncated]\n");
                return out;
            }
            out.push_str(&hl);
            for l in &h.lines {
                let sym = match l.kind {
                    DiffLineKind::Context => ' ',
                    DiffLineKind::Add => '+',
                    DiffLineKind::Delete => '-',
                };
                let row = format!("{sym}{}\n", l.text);
                if out.len() + row.len() > max_chars {
                    out.push_str("... [diff truncated for context budget]\n");
                    return out;
                }
                out.push_str(&row);
            }
        }
    }
    out
}

pub fn list_untracked_files(repo_root: &Path) -> Vec<String> {
    let Ok(out) = Command::new("git")
        .args([
            "-c",
            "core.quotepath=false",
            "ls-files",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(repo_root)
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn porcelain_kind(b: u8) -> Option<GitFileKind> {
    match b {
        b'M' => Some(GitFileKind::Modified),
        b'A' => Some(GitFileKind::Added),
        b'D' => Some(GitFileKind::Deleted),
        b'R' | b'C' => Some(GitFileKind::Renamed),
        b'U' => Some(GitFileKind::Conflicted),
        b'?' => Some(GitFileKind::Untracked),
        _ => None,
    }
}

fn count_file_lines_capped(path: &Path, cap: usize) -> usize {
    // Never follow symlinks and never slurp an unbounded file into memory.
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.file_type().is_file() {
        return 0;
    }
    let Ok(file) = std::fs::File::open(path) else {
        return 0;
    };
    let mut bytes: Vec<u8> = Vec::new();
    if file
        .take(UNTRACKED_PREVIEW_MAX_BYTES as u64)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return 0;
    }
    if bytes.iter().take(4096).any(|&b| b == 0) {
        return 0;
    }
    String::from_utf8_lossy(&bytes).lines().take(cap).count()
}

fn run_git_ok(repo_root: &Path, args: &[&str]) -> Result<(), String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo_root)
        .output()
        .map_err(|e| format!("git {:?}: {e}", args.first().copied().unwrap_or("")))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    Ok(())
}

fn run_git_apply_stdin(repo_root: &Path, args: &[&str], patch: &str) -> Result<(), String> {
    let mut child = Command::new("git")
        .args(args)
        .current_dir(repo_root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn git apply: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(patch.as_bytes())
            .map_err(|e| format!("write patch stdin: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("wait git apply: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    Ok(())
}

/// Map `file_path -> (staged_kind, unstaged_kind)` for fast status lookups.
pub fn file_status_index(status: &GitRepoStatus) -> HashMap<&str, &GitFileStatus> {
    status.files.iter().map(|f| (f.path.as_str(), f)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn init_repo(dir: &Path) {
        run_git_ok(dir, &["init", "-q", "-b", "main"]).unwrap();
        run_git_ok(dir, &["config", "user.email", "dev@astmora.local"]).unwrap();
        run_git_ok(dir, &["config", "user.name", "Astmora Test"]).unwrap();
        std::fs::write(dir.join("lib.rs"), "line1\nline2\nline3\nline4\nline5\n").unwrap();
        run_git_ok(dir, &["add", "."]).unwrap();
        run_git_ok(dir, &["commit", "-q", "-m", "init"]).unwrap();
    }

    #[test]
    fn shadow_tree_captures_bash_edits_untracked_and_restores_without_touching_index() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        let scratch = dir.path().join("scratch");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        // User stages a legitimate edit BEFORE the turn; shadow snapshot MUST leave user's index intact.
        std::fs::write(
            repo.join("lib.rs"),
            "line1\nSTAGED_BY_USER\nline3\nline4\nline5\n",
        )
        .unwrap();
        stage_file(&repo, "lib.rs").unwrap();

        let before = capture_shadow_tree(&repo, &scratch).unwrap();

        // Simulate raw bash/sed edits + newly created untracked file during an agent turn.
        std::fs::write(
            repo.join("lib.rs"),
            "line1\nSTAGED_BY_USER\nAGENT_BASH_EDIT\nline4\nline5\n",
        )
        .unwrap();
        std::fs::write(repo.join("new_file.rs"), "pub fn hi() {}\n").unwrap();

        let after = capture_shadow_tree(&repo, &scratch).unwrap();
        assert_ne!(before, after);

        let changed = changed_paths_between_trees(&repo, &before, &after);
        assert!(changed.contains(&"lib.rs".to_owned()));
        assert!(changed.contains(&"new_file.rs".to_owned()));

        let turn_diff = load_tree_diff(&repo, &before, &after).unwrap();
        assert_eq!(turn_diff.len(), 2);

        // Restore back to `before` and verify new_file.rs is removed, lib.rs reverted, and user's staged diff stays intact.
        let (restored, deleted) = restore_shadow_tree(&repo, &scratch, &before).unwrap();
        assert!(restored.contains(&"lib.rs".to_owned()));
        assert!(deleted.contains(&"new_file.rs".to_owned()));
        assert!(!repo.join("new_file.rs").exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("lib.rs")).unwrap(),
            "line1\nSTAGED_BY_USER\nline3\nline4\nline5\n"
        );
        // User's staged diff on lib.rs was NOT clobbered!
        let staged = load_staged_diff(&repo);
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].path, "lib.rs");
    }

    #[test]
    fn parses_hunks_and_stages_and_discards_single_hunk_cleanly() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        // Make two well-separated edits -> 2 distinct hunks in one file.
        let base: String = (1..=30).map(|i| format!("row_{i}\n")).collect();
        std::fs::write(repo.join("multi.txt"), &base).unwrap();
        stage_file(&repo, "multi.txt").unwrap();
        commit_staged(&repo, "add multi.txt").unwrap();

        let edited = base
            .replace("row_2\n", "row_2_A\n")
            .replace("row_28\n", "row_28_B\n");
        std::fs::write(repo.join("multi.txt"), &edited).unwrap();
        std::fs::write(repo.join("untracked.rs"), "fn fresh() {}\n").unwrap();

        let diffs = load_working_tree_diff(&repo, true);
        let multi = diffs.iter().find(|f| f.path == "multi.txt").unwrap();
        assert_eq!(multi.hunks.len(), 2);
        assert!(diffs
            .iter()
            .any(|f| f.path == "untracked.rs" && f.status == GitFileKind::Untracked));

        // Stage ONLY hunk 0 -> staged diff has row_2_A but NOT row_28_B!
        stage_hunk(&repo, multi, 0).unwrap();
        let staged = load_staged_diff(&repo);
        assert_eq!(staged.len(), 1);
        let staged_txt = render_diff_files_excerpt(&staged, 4096);
        assert!(staged_txt.contains("row_2_A"));
        assert!(!staged_txt.contains("row_28_B"));

        // Discard ONLY hunk 1 -> row_28 returns to original while row_2_A remains!
        discard_hunk(&repo, multi, 1).unwrap();
        let final_txt = std::fs::read_to_string(repo.join("multi.txt")).unwrap();
        assert!(final_txt.contains("row_2_A"));
        assert!(final_txt.contains("row_28\n"));
        assert!(!final_txt.contains("row_28_B"));
    }

    #[test]
    fn branch_diff_scopes_strictly_to_merge_base_ignoring_dirty_workspace() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        run_git_ok(&repo, &["checkout", "-q", "-b", "feat/demo"]).unwrap();
        std::fs::write(repo.join("feature.rs"), "pub const X: i32 = 1;\n").unwrap();
        stage_file(&repo, "feature.rs").unwrap();
        commit_staged(&repo, "feat: add X").unwrap();

        // Dirty uncommitted edit should NOT leak into branch PR diff!
        std::fs::write(repo.join("lib.rs"), "UNCOMMITTED_NOISE\n").unwrap();
        let (_mb, branch_files) = load_branch_diff(&repo, "main").unwrap();
        assert_eq!(branch_files.len(), 1);
        assert_eq!(branch_files[0].path, "feature.rs");
    }

    #[test]
    fn utf8_cjk_paths_and_unborn_head_numstat_stay_exact() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("unborn");
        std::fs::create_dir_all(repo.join("文档")).unwrap();
        run_git_ok(&repo, &["init", "-q", "-b", "main"]).unwrap();
        run_git_ok(&repo, &["config", "user.email", "t@t.local"]).unwrap();
        run_git_ok(&repo, &["config", "user.name", "Test"]).unwrap();

        std::fs::write(repo.join("文档/中文说明.md"), "第一行\n第二行\n").unwrap();
        std::fs::write(
            repo.join("init_staged.rs"),
            "fn a() {}\nfn b() {}\nfn c() {}\n",
        )
        .unwrap();
        stage_file(&repo, "init_staged.rs").unwrap();

        let status = inspect_repo_status(&repo).expect("status");
        let paths: Vec<&str> = status.files.iter().map(|f| f.path.as_str()).collect();
        assert!(
            paths.contains(&"文档/中文说明.md"),
            "octal-escaped or missing CJK path: {paths:?}"
        );
        assert!(
            paths.contains(&"init_staged.rs"),
            "missing staged file: {paths:?}"
        );
        // Unborn HEAD sums both untracked (2 lines) + staged (3 lines) = 5 additions!
        assert_eq!(status.total_additions, 5, "files={:?}", status.files);

        let diffs = load_working_tree_diff(&repo, true);
        assert!(diffs.iter().any(|f| f.path == "文档/中文说明.md"));
        assert!(diffs.iter().any(|f| f.path == "init_staged.rs"));
        stage_file(&repo, "文档/中文说明.md").unwrap();
        let staged = load_staged_diff(&repo);
        assert!(staged.iter().any(|f| f.path == "文档/中文说明.md"));
    }

    #[test]
    fn discard_file_rejects_path_traversal_absolute_and_symlink_parent_escape() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        init_repo(&repo);
        std::fs::write(outside.join("victim.txt"), "VICTIM\n").unwrap();

        // 1) parent traversal
        assert!(discard_file(&repo, "../outside/victim.txt", true).is_err());
        assert!(discard_file(&repo, "../outside/victim.txt", false).is_err());
        // 2) absolute path
        let abs = outside.join("victim.txt").to_string_lossy().into_owned();
        assert!(discard_file(&repo, &abs, true).is_err());
        // 3) empty / backslash / dot components
        assert!(discard_file(&repo, "", true).is_err());
        assert!(discard_file(&repo, "sub\\victim.txt", true).is_err());
        assert!(discard_file(&repo, "./lib.rs", true).is_err());
        // 4) in-repo symlinked parent directory escaping the repository
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, repo.join("link")).unwrap();
        #[cfg(unix)]
        assert!(discard_file(&repo, "link/victim.txt", true).is_err());

        assert!(
            outside.join("victim.txt").exists(),
            "outside file was deleted"
        );
        assert_eq!(
            std::fs::read_to_string(outside.join("victim.txt")).unwrap(),
            "VICTIM\n"
        );

        // Legitimate in-repo untracked file (including a leading `-` name) still works.
        std::fs::write(repo.join("scratch.txt"), "x\n").unwrap();
        discard_file(&repo, "scratch.txt", true).unwrap();
        assert!(!repo.join("scratch.txt").exists());
    }

    #[test]
    fn restore_shadow_tree_blocks_symlink_escape_and_cleans_dangling_symlinks() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        let scratch = dir.path().join("scratch");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        init_repo(&repo);
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        std::fs::write(repo.join("sub/file.txt"), "ORIGINAL\n").unwrap();
        stage_file(&repo, "sub/file.txt").unwrap();
        commit_staged(&repo, "add sub").unwrap();
        std::fs::write(outside.join("file.txt"), "OUTSIDE\n").unwrap();

        let before = capture_shadow_tree(&repo, &scratch).unwrap();

        // Scenario A: tracked dir `sub/` replaced by a symlink pointing outside the repo.
        std::fs::remove_dir_all(repo.join("sub")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, repo.join("sub")).unwrap();
        // Scenario B: brand-new dangling symlink created during the turn.
        #[cfg(unix)]
        std::os::unix::fs::symlink("/nonexistent/target", repo.join("dangling")).unwrap();

        let (restored, deleted) = restore_shadow_tree(&repo, &scratch, &before).unwrap();
        assert!(deleted.iter().any(|p| p == "sub"), "deleted={deleted:?}");
        assert!(
            deleted.iter().any(|p| p == "dangling"),
            "deleted={deleted:?}"
        );
        assert!(
            restored.iter().any(|p| p == "sub/file.txt"),
            "restored={restored:?}"
        );
        assert_eq!(
            std::fs::read_to_string(outside.join("file.txt")).unwrap(),
            "OUTSIDE\n",
            "outside directory polluted through symlink"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("sub/file.txt")).unwrap(),
            "ORIGINAL\n"
        );
        assert!(
            std::fs::symlink_metadata(repo.join("dangling")).is_err(),
            "dangling symlink survived restore"
        );
        assert!(std::fs::symlink_metadata(repo.join("sub"))
            .unwrap()
            .file_type()
            .is_dir());

        // Scenario C: fail-closed guards — a pre-existing symlinked parent is never traversed.
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, repo.join("pre")).unwrap();
        #[cfg(unix)]
        {
            assert!(resolve_safe_repo_path(&repo, "pre/file.txt").is_err());
            assert!(discard_file(&repo, "pre/file.txt", true).is_err());
        }
        // Scenario C': a tracked leaf replaced by a symlink to an outside victim must never
        // write through that symlink.
        let before2 = capture_shadow_tree(&repo, &scratch).unwrap();
        std::fs::remove_file(repo.join("lib.rs")).unwrap();
        std::fs::write(outside.join("victim.rs"), "OUTSIDE_VICTIM\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.join("victim.rs"), repo.join("lib.rs")).unwrap();
        restore_shadow_tree(&repo, &scratch, &before2).unwrap();
        assert_eq!(
            std::fs::read_to_string(outside.join("victim.rs")).unwrap(),
            "OUTSIDE_VICTIM\n"
        );
        assert!(std::fs::symlink_metadata(repo.join("lib.rs"))
            .unwrap()
            .file_type()
            .is_file());
    }

    #[test]
    fn git_diff_and_tree_queries_reject_leading_dash_option_injection() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        let scratch = dir.path().join("scratch");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        let marker = dir.path().join("pwned.txt");
        let evil = format!("--output={}", marker.display());

        assert!(load_branch_diff(&repo, &evil).is_err());
        assert!(load_branch_diff(&repo, "--ext-diff").is_err());
        assert!(load_commit_diff(&repo, &evil).is_err());
        assert!(load_commit_diff(&repo, "--ext-diff").is_err());
        assert!(load_tree_diff(&repo, &evil, "HEAD").is_err());
        assert!(load_tree_diff(&repo, "HEAD", &evil).is_err());
        assert!(restore_shadow_tree(&repo, &scratch, &evil).is_err());
        assert!(changed_paths_between_trees(&repo, &evil, "HEAD").is_empty());
        assert!(changed_paths_between_trees(&repo, "HEAD", &evil).is_empty());
        assert!(
            !marker.exists(),
            "git option injection created a marker file"
        );

        assert!(validate_git_rev("").is_err());
        assert!(validate_git_rev("-x").is_err());
        assert!(validate_git_rev("a b").is_err());
        assert!(validate_git_rev("HEAD\n").is_err());
        assert!(validate_git_rev("HEAD\0").is_err());
        assert!(validate_git_rev("HEAD").is_ok());
    }

    #[test]
    fn count_file_lines_capped_bounds_memory_and_skips_symlinks() {
        let dir = tempdir().unwrap();
        let p = dir.path();

        std::fs::write(p.join("target.txt"), "a\nb\nc\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(p.join("target.txt"), p.join("link.txt")).unwrap();
        #[cfg(unix)]
        assert_eq!(count_file_lines_capped(&p.join("link.txt"), 100), 0);

        std::fs::create_dir_all(p.join("d")).unwrap();
        assert_eq!(count_file_lines_capped(&p.join("d"), 100), 0);
        assert_eq!(count_file_lines_capped(&p.join("nope.txt"), 100), 0);

        std::fs::write(p.join("bin.dat"), [0u8, 1, 2, 3, b'\n']).unwrap();
        assert_eq!(count_file_lines_capped(&p.join("bin.dat"), 100), 0);

        // Oversized text file must be read with a bounded 256 KiB window (no OOM).
        let big = "x\n".repeat(600_000);
        std::fs::write(p.join("big.txt"), &big).unwrap();
        assert_eq!(
            count_file_lines_capped(&p.join("big.txt"), usize::MAX),
            UNTRACKED_PREVIEW_MAX_BYTES / 2
        );
        assert_eq!(count_file_lines_capped(&p.join("big.txt"), 10), 10);
        assert_eq!(count_file_lines_capped(&p.join("target.txt"), 100), 3);
    }

    #[test]
    fn parse_unified_diff_handles_paths_containing_space_b_slash() {
        let raw = concat!(
            "diff --git a/dir b/sub b/file.rs b/dir b/sub b/file.rs\n",
            "index 1111111..2222222 100644\n",
            "--- a/dir b/sub b/file.rs\n",
            "+++ b/dir b/sub b/file.rs\n",
            "@@ -1,2 +1,2 @@\n",
            "-old\n",
            "+new\n",
            " ctx\n",
        );
        let files = parse_unified_diff(raw, false);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "dir b/sub b/file.rs");
        assert_eq!(files[0].old_path, None);
        assert_eq!(files[0].additions, 1);
        assert_eq!(files[0].deletions, 1);

        let plain = parse_unified_diff(
            "diff --git a/src/foo.rs b/src/foo.rs\n@@ -1 +1 @@\n-a\n+b\n",
            false,
        );
        assert_eq!(plain[0].path, "src/foo.rs");
        assert_eq!(plain[0].old_path, None);

        let renamed =
            parse_unified_diff("diff --git a/old.rs b/new.rs\n@@ -1 +1 @@\n-a\n+b\n", false);
        assert_eq!(renamed[0].path, "new.rs");
        assert_eq!(renamed[0].old_path.as_deref(), Some("old.rs"));

        // Quoted (core.quotepath) headers: prefixes and quotes must be stripped symmetrically.
        let quoted = parse_unified_diff(
            "diff --git \"a/\\346\\226\\207.rs\" \"b/\\346\\226\\207.rs\"\n@@ -1 +1 @@\n-a\n+b\n",
            false,
        );
        assert_eq!(quoted[0].old_path, None);
        assert_eq!(quoted[0].path, "\\346\\226\\207.rs");
        assert!(!quoted[0].path.contains('"'));
        assert!(!quoted[0].path.starts_with("a/") && !quoted[0].path.starts_with("b/"));
    }
}
