//! Isolated Git Worktree lifecycle manager for parallel Fork & DAG execution.
//!
//! Design highlights for isolated worktree execution:
//! - Places linked worktrees under `<repo>/.astmora/worktrees/<session_id>` (outside `.data/`
//!   so `security.rs` data-dir guards never conflict) and locally excludes them via
//!   `<git-common-dir>/info/exclude` without touching the repository's `.gitignore`.
//! - Carries over ignored runtime environment files listed in `.worktreeinclude` (plus `.env`
//!   if present and ignored) so isolated test suites run cleanly on first boot.
//! - Auto-cleans worktrees that produced zero edits when a Fork finishes.
//! - Refuses accidental deletion of dirty/unmerged worktrees unless `force=true`, and when forced
//!   saves a full recovery `.patch` snapshot into `<data_dir>/worktree-snapshots/`.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::atomic_write_json;

use super::git::{
    detect_repo_root, git_common_dir, has_head_commit, is_safe_git_root, list_untracked_files,
    parse_unified_diff, render_diff_files_excerpt, DiffFile, GitFileKind,
};

const WORKTREE_SUBDIR: &str = ".astmora/worktrees";
const EVOLVE_DEV_WORKTREE_DIR: &str = "evolve-dev";
pub const EVOLVE_DEV_BRANCH: &str = "dev";
const WORKTREE_INCLUDE_FILE: &str = ".worktreeinclude";
const MAX_INCLUDE_FILE_BYTES: u64 = 1024 * 1024;
const MAX_RETAINED_TERMINAL_WORKTREES: usize = 20;

/// Pre-merge baseline guard thresholds for `merge_into_dev_branch`.
///
/// When a worktree was branched off a *different* branch than the target dev branch
/// (typical mistake: base `main`, target `dev`), the two branches may have diverged by
/// hundreds of untouched files. Merging such a worktree makes unrelated files conflict,
/// and hand-resolving them would drag an entire unpushed history into `dev`.
///
/// Guard trips only when the baseline↔dev divergence is BOTH large in absolute terms
/// (`> BASE_MISMATCH_MIN_DIFF_FILES`) AND far larger than this worktree's own footprint
/// (`> changed_files * BASE_MISMATCH_RATIO`), so small legitimate divergences still merge.
const BASE_MISMATCH_MIN_DIFF_FILES: usize = 20;
const BASE_MISMATCH_RATIO: usize = 5;
/// Max entries listed inline in merge conflict / base-mismatch diagnostics.
const DIAG_LIST_LIMIT: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeStatus {
    Active,
    ReadyForReview,
    MergedToDev,
    Merged,
    Discarded,
}

impl WorktreeStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::ReadyForReview => "ready_for_review",
            Self::MergedToDev => "merged_to_dev",
            Self::Merged => "merged",
            Self::Discarded => "discarded",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DevBranchCommit {
    pub sha: String,
    pub short_sha: String,
    pub subject: String,
    pub author: String,
    pub date: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DevBranchStatus {
    pub repo_root: PathBuf,
    pub dev_branch: String,
    pub base_branch: String,
    pub exists: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dev_worktree_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_commit: Option<String>,
    pub ahead_count: usize,
    pub behind_count: usize,
    pub commits: Vec<DevBranchCommit>,
    pub changed_files: Vec<String>,
    pub additions: usize,
    pub deletions: usize,
    pub main_dirty_files: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeRecord {
    pub id: String,
    pub session_id: String,
    pub agent_id: String,
    pub repo_root: PathBuf,
    pub path: PathBuf,
    pub branch: String,
    pub base_branch: String,
    pub base_commit: String,
    pub goal: String,
    pub status: WorktreeStatus,
    pub changed_files: Vec<String>,
    pub additions: usize,
    pub deletions: usize,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug)]
pub enum WorktreeFinalizeOutcome {
    /// Zero committed or uncommitted edits: worktree & temp branch auto-removed.
    CleanedUpEmpty { worktree_id: String },
    /// Contains edits or commits: preserved for user `/diff` review & merge.
    PreservedForReview(WorktreeRecord),
}

#[derive(Clone, Debug, Serialize)]
pub struct WorktreeMergeResult {
    pub worktree_id: String,
    pub branch: String,
    pub changed_files: Vec<String>,
    pub summary: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct WorktreeRemoveResult {
    pub worktree_id: String,
    pub had_dirty_changes: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_patch: Option<PathBuf>,
}

#[derive(Clone)]
pub struct WorktreeManager {
    data_dir: PathBuf,
    lock: Arc<Mutex<()>>,
    git_op_lock: Arc<Mutex<()>>,
}

impl WorktreeManager {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            lock: Arc::new(Mutex::new(())),
            git_op_lock: Arc::new(Mutex::new(())),
        }
    }

    fn index_path(&self) -> PathBuf {
        self.data_dir.join("worktrees.json")
    }

    fn snapshots_dir(&self) -> PathBuf {
        self.data_dir.join("worktree-snapshots")
    }

    fn load_unlocked(&self) -> Vec<WorktreeRecord> {
        fs::read_to_string(self.index_path())
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    fn save_unlocked(&self, records: &[WorktreeRecord]) {
        let pruned = prune_terminal_worktree_records(records, MAX_RETAINED_TERMINAL_WORKTREES);
        let _ = atomic_write_json(&self.index_path(), &pruned);
    }

    /// Create an isolated Git worktree for a Fork sub-session branching from current `HEAD`.
    pub fn create(
        &self,
        cwd: &Path,
        agent_id: &str,
        session_id: &str,
        goal: &str,
    ) -> Result<WorktreeRecord, String> {
        self.create_from_ref(cwd, agent_id, session_id, goal, None)
    }

    /// Create an isolated Git worktree for a Fork sub-session, optionally branching from a
    /// preferred ref (e.g. `astmora/evolve-dev`) when that branch exists in the repository so
    /// consecutive autonomous evolution tasks build cleanly on top of each other.
    pub fn create_from_ref(
        &self,
        cwd: &Path,
        agent_id: &str,
        session_id: &str,
        goal: &str,
        preferred_base_ref: Option<&str>,
    ) -> Result<WorktreeRecord, String> {
        let repo_root = detect_repo_root(cwd).ok_or_else(|| {
            format!(
                "目录 `{}` 不在 Git 仓库内，无法创建 worktree",
                cwd.display()
            )
        })?;
        if !is_safe_git_root(&repo_root) {
            return Err("拒绝在根目录或主目录创建 worktree".into());
        }
        if !has_head_commit(&repo_root) {
            return Err("当前 Git 仓库尚未有任何 commit，无法创建 worktree".into());
        }

        let _git_guard = self.git_op_lock.lock().expect("worktree git_op_lock poisoned");
        let (base_branch, base_commit) = if let Some(pref) = preferred_base_ref
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Ok(sha) = rev_parse_ref(&repo_root, pref) {
                (pref.to_owned(), sha)
            } else {
                (
                    current_branch(&repo_root).unwrap_or_else(|| "HEAD".to_owned()),
                    rev_parse_head(&repo_root)?,
                )
            }
        } else {
            (
                current_branch(&repo_root).unwrap_or_else(|| "HEAD".to_owned()),
                rev_parse_head(&repo_root)?,
            )
        };
        ensure_worktree_local_excludes(&repo_root);

        let safe_id = sanitize_branch_token(session_id);
        let wt_root = repo_root.join(WORKTREE_SUBDIR);
        fs::create_dir_all(&wt_root).map_err(|e| format!("创建 worktree 目录失败：{e}"))?;
        let wt_path = wt_root.join(&safe_id);
        let branch = format!("astmora/{safe_id}");

        let out = Command::new("git")
            .args([
                "worktree",
                "add",
                "-b",
                &branch,
                &wt_path.display().to_string(),
                &base_commit,
            ])
            .current_dir(&repo_root)
            .output()
            .map_err(|e| format!("git worktree add: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "创建 worktree 失败：{}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        drop(_git_guard);

        let wt_canon = fs::canonicalize(&wt_path).unwrap_or(wt_path);
        copy_worktree_env_includes(&repo_root, &wt_canon);

        let now = Utc::now();
        let record = WorktreeRecord {
            id: safe_id,
            session_id: session_id.to_owned(),
            agent_id: agent_id.to_owned(),
            repo_root,
            path: wt_canon,
            branch,
            base_branch,
            base_commit,
            goal: goal.to_owned(),
            status: WorktreeStatus::Active,
            changed_files: Vec::new(),
            additions: 0,
            deletions: 0,
            created_at: now,
            updated_at: now,
        };

        let _guard = self.lock.lock().expect("worktree mutex poisoned");
        let mut records = self.load_unlocked();
        records.retain(|r| r.session_id != session_id);
        records.push(record.clone());
        self.save_unlocked(&records);
        Ok(record)
    }

    /// Return the isolated worktree root for an active Fork session (used to lock OS sandbox).
    pub fn worktree_root_for_session(&self, session_id: &str) -> Option<PathBuf> {
        let _guard = self.lock.lock().expect("worktree mutex poisoned");
        let records = self.load_unlocked();
        records
            .into_iter()
            .find(|r| r.session_id == session_id && r.path.is_dir())
            .map(|r| r.path)
    }

    /// Return the enclosing main repository root for an active/pending-review worktree session.
    pub fn repo_root_for_session(&self, session_id: &str) -> Option<PathBuf> {
        let _guard = self.lock.lock().expect("worktree mutex poisoned");
        let records = self.load_unlocked();
        records
            .into_iter()
            .find(|r| {
                r.session_id == session_id
                    && matches!(
                        r.status,
                        WorktreeStatus::Active | WorktreeStatus::ReadyForReview
                    )
                    && r.path.is_dir()
            })
            .map(|r| r.repo_root)
    }

    /// Return all tracked worktrees (refreshing live stats for existing directories).
    pub fn list(&self) -> Vec<WorktreeRecord> {
        let _guard = self.lock.lock().expect("worktree mutex poisoned");
        let mut records = self.load_unlocked();
        let mut mutated = false;
        for rec in &mut records {
            if matches!(
                rec.status,
                WorktreeStatus::Active | WorktreeStatus::ReadyForReview
            ) {
                if !rec.path.is_dir() {
                    rec.status = WorktreeStatus::Discarded;
                    rec.updated_at = Utc::now();
                    mutated = true;
                } else if let Ok(diffs) = diff_worktree_vs_base(rec) {
                    let next_files: Vec<String> = diffs.iter().map(|f| f.path.clone()).collect();
                    let next_add: usize = diffs.iter().map(|f| f.additions).sum();
                    let next_del: usize = diffs.iter().map(|f| f.deletions).sum();
                    if rec.changed_files != next_files
                        || rec.additions != next_add
                        || rec.deletions != next_del
                    {
                        rec.changed_files = next_files;
                        rec.additions = next_add;
                        rec.deletions = next_del;
                        rec.updated_at = Utc::now();
                        mutated = true;
                    }
                }
            }
        }
        if mutated {
            self.save_unlocked(&records);
        }
        records.reverse();
        records
    }

    pub fn get(&self, id_or_session: &str) -> Option<WorktreeRecord> {
        let needle = id_or_session.trim();
        let _guard = self.lock.lock().expect("worktree mutex poisoned");
        self.load_unlocked()
            .into_iter()
            .find(|r| r.id == needle || r.session_id == needle || r.branch == needle)
    }

    /// Pure index reconciliation: one-line status lines for every OTHER live/unmerged worktree
    /// that shares this session's repo root (no git subprocess, no side effects). Filters out
    /// historical `Discarded`/`Merged`/`MergedToDev` entries and missing directories so sibling
    /// prompts stay clean and noise-free.
    pub fn scan_sibling_worktree_drafts(&self, session_id: &str) -> Vec<String> {
        let needle = session_id.trim();
        if needle.is_empty() {
            return Vec::new();
        }
        let _guard = self.lock.lock().expect("worktree mutex poisoned");
        let records = self.load_unlocked();
        let repo_root = records
            .iter()
            .find(|r| r.session_id == needle)
            .map(|r| r.repo_root.clone());
        let Some(repo_root) = repo_root else {
            return Vec::new();
        };
        records
            .into_iter()
            .filter(|r| {
                r.session_id != needle
                    && r.repo_root == repo_root
                    && matches!(
                        r.status,
                        WorktreeStatus::Active | WorktreeStatus::ReadyForReview
                    )
                    && r.path.is_dir()
            })
            .map(|r| {
                format!(
                    "{} ({}, {:?}, {} 个变更文件, {})",
                    r.id, r.branch, r.status, r.changed_files.len(), r.path.display()
                )
            })
            .collect()
    }

    /// Called when a Fork finishes: auto-removes zero-change worktrees, or checkpoints dirty
    /// edits as a local commit on the isolated `astmora/<id>` branch and marks `ReadyForReview`
    /// with up-to-date diff stats (never touching `main` and never running `git push`).
    pub fn finalize_after_fork(&self, session_id: &str) -> Option<WorktreeFinalizeOutcome> {
        let mut rec = self.get(session_id)?;
        if !rec.path.is_dir() {
            return None;
        }
        let diffs = diff_worktree_vs_base(&rec).unwrap_or_default();
        let commits_ahead = count_commits_ahead(&rec.path, &rec.base_commit);

        if diffs.is_empty() && commits_ahead == 0 {
            let _ = remove_git_worktree_and_branch(&rec.repo_root, &rec.path, &rec.branch, true);
            let _guard = self.lock.lock().expect("worktree mutex poisoned");
            let mut records = self.load_unlocked();
            records.retain(|r| r.id != rec.id);
            self.save_unlocked(&records);
            return Some(WorktreeFinalizeOutcome::CleanedUpEmpty {
                worktree_id: rec.id,
            });
        }

        // Persist uncommitted worktree edits into a local checkpoint commit on the isolated
        // `astmora/<id>` branch so completed worktrees never linger as dirty uncommitted trees.
        {
            let _git_guard = self.git_op_lock.lock().expect("worktree git_op_lock poisoned");
            ensure_worktree_local_excludes(&rec.repo_root);
            if let Err(err) = auto_commit_worktree_checkpoint(&rec) {
                tracing::warn!(
                    worktree_id = %rec.id,
                    branch = %rec.branch,
                    %err,
                    "failed to auto-commit worktree checkpoint on finalize; preserving dirty tree"
                );
            }
        }
        let diffs = diff_worktree_vs_base(&rec).unwrap_or(diffs);

        rec.status = WorktreeStatus::ReadyForReview;
        rec.changed_files = diffs.iter().map(|f| f.path.clone()).collect();
        rec.additions = diffs.iter().map(|f| f.additions).sum();
        rec.deletions = diffs.iter().map(|f| f.deletions).sum();
        rec.updated_at = Utc::now();

        let _guard = self.lock.lock().expect("worktree mutex poisoned");
        let mut records = self.load_unlocked();
        if let Some(slot) = records.iter_mut().find(|r| r.id == rec.id) {
            *slot = rec.clone();
        }
        self.save_unlocked(&records);
        Some(WorktreeFinalizeOutcome::PreservedForReview(rec))
    }

    /// Load the full diff of a worktree relative to its `base_commit` (commits + uncommitted + untracked).
    pub fn diff_worktree(
        &self,
        id_or_session: &str,
    ) -> Result<(WorktreeRecord, Vec<DiffFile>), String> {
        let rec = self
            .get(id_or_session)
            .ok_or_else(|| format!("未找到 worktree `{id_or_session}`"))?;
        if !rec.path.is_dir() {
            return Err(format!("worktree 目录已不存在：`{}`", rec.path.display()));
        }
        let diffs = diff_worktree_vs_base(&rec)?;
        Ok((rec, diffs))
    }

    /// Return true when the main repository hosting `id_or_session` currently has staged
    /// (cached) changes in its Git index. Used by Plan Mode Wave auto-merge to avoid swallowing
    /// pre-existing user-staged edits into a `--no-ff` merge commit.
    pub fn has_staged_changes_in_repo(&self, id_or_session: &str) -> bool {
        let Some(rec) = self.get(id_or_session) else {
            return false;
        };
        let _git_guard = self.git_op_lock.lock().expect("worktree git_op_lock poisoned");
        Command::new("git")
            .args(["diff", "--cached", "--quiet"])
            .current_dir(&rec.repo_root)
            .status()
            .map(|s| !s.success())
            .unwrap_or(true)
    }

    /// Squash-merge (default) or standard-merge a completed worktree's changes into the main checkout,
    /// then clean up the linked worktree and temporary branch.
    pub fn merge_into_main(
        &self,
        id_or_session: &str,
        squash: bool,
    ) -> Result<WorktreeMergeResult, String> {
        let _git_guard = self.git_op_lock.lock().expect("worktree git_op_lock poisoned");
        let rec = self
            .get(id_or_session)
            .ok_or_else(|| format!("未找到 worktree `{id_or_session}`"))?;
        if !rec.path.is_dir() {
            return Err(format!("worktree `{}` 目录已不存在", rec.id));
        }

        let diffs = diff_worktree_vs_base(&rec)?;
        let changed_files: Vec<String> = diffs.iter().map(|f| f.path.clone()).collect();
        if changed_files.is_empty() && count_commits_ahead(&rec.path, &rec.base_commit) == 0 {
            let _ = remove_git_worktree_and_branch(&rec.repo_root, &rec.path, &rec.branch, true);
            self.update_status(&rec.id, WorktreeStatus::Merged);
            return Ok(WorktreeMergeResult {
                worktree_id: rec.id,
                branch: rec.branch,
                changed_files,
                summary: "worktree 无新增改动，已清理。".into(),
            });
        }

        // Refuse if main checkout has overlapping uncommitted dirty edits on any touched file.
        if let Some(main_status) = super::git::inspect_repo_status(&rec.repo_root) {
            let overlap: Vec<String> = main_status
                .files
                .iter()
                .filter(|mf| changed_files.iter().any(|cf| cf == &mf.path))
                .map(|mf| mf.path.clone())
                .collect();
            if !overlap.is_empty() {
                return Err(format!(
                    "主工作区存在同文件未提交改动（{}），请先提交或清理后再合并 worktree",
                    overlap.join(", ")
                ));
            }
        }

        // Ensure transient build/bytecode caches are excluded locally before staging worktree
        // edits so parallel Wave worktrees never collide on untracked `.pyc` / cache binaries.
        ensure_worktree_local_excludes(&rec.repo_root);

        // Auto-commit any uncommitted edits inside the isolated worktree onto its temporary branch
        // so Git merge can apply everything atomically.
        auto_commit_worktree_checkpoint(&rec)?;

        // Merge into main checkout (`--squash` leaves changes staged in main for user review/commit;
        // `--no-ff` creates an atomic merge commit so downstream Wave worktrees inherit `HEAD`).
        let merge_msg = format!(
            "astmora(wave-merge): {}",
            rec.goal.lines().next().unwrap_or(&rec.id).trim()
        );
        let merge_args: Vec<&str> = if squash {
            vec!["merge", "--squash", &rec.branch]
        } else {
            vec!["merge", "--no-ff", &rec.branch, "-m", &merge_msg]
        };
        let merge_out = Command::new("git")
            .args(&merge_args)
            .current_dir(&rec.repo_root)
            .output()
            .map_err(|e| format!("git merge: {e}"))?;
        if !merge_out.status.success() {
            // Abort partial merge cleanly on conflict so main repo isn't left broken.
            // Note: `git merge --squash` does not create MERGE_HEAD, so `git merge --abort`
            // fails silently; use `git reset --merge` for squash merges instead.
            if squash {
                let _ = Command::new("git")
                    .args(["reset", "--merge"])
                    .current_dir(&rec.repo_root)
                    .output();
            } else {
                let aborted = Command::new("git")
                    .args(["merge", "--abort"])
                    .current_dir(&rec.repo_root)
                    .output()
                    .is_ok_and(|o| o.status.success());
                if !aborted {
                    let _ = Command::new("git")
                        .args(["reset", "--merge"])
                        .current_dir(&rec.repo_root)
                        .output();
                }
            }
            let err_txt = String::from_utf8_lossy(&merge_out.stderr).trim().to_owned();
            let out_txt = String::from_utf8_lossy(&merge_out.stdout).trim().to_owned();
            return Err(format!(
                "合并 `{}` 出现冲突，已自动中止：{}",
                rec.branch,
                if !err_txt.is_empty() {
                    err_txt
                } else {
                    out_txt
                }
            ));
        }

        let _ = remove_git_worktree_and_branch(&rec.repo_root, &rec.path, &rec.branch, true);
        self.update_status(&rec.id, WorktreeStatus::Merged);

        let summary = if squash {
            format!(
                "已将 `{}` 的 {} 个文件改动 Squash 合并到主工作区暂存区（可 `/diff` 审阅后 `/commit`），并清理了临时 worktree。",
                rec.branch,
                changed_files.len()
            )
        } else {
            format!(
                "已将 `{}` 合并到主分支（{} 个文件），并清理了临时 worktree。",
                rec.branch,
                changed_files.len()
            )
        };

        Ok(WorktreeMergeResult {
            worktree_id: rec.id,
            branch: rec.branch,
            changed_files,
            summary,
        })
    }

    fn ensure_dev_branch_worktree_locked(
        &self,
        repo_root: &Path,
        dev_branch: &str,
    ) -> Result<PathBuf, String> {
        ensure_worktree_local_excludes(repo_root);
        if current_branch(repo_root).as_deref() == Some(dev_branch) {
            return Err(format!(
                "主工作区当前正处于开发分支 `{dev_branch}`，请先将主工作区切回 `main` 后再执行自动合入"
            ));
        }
        let wt_root = repo_root.join(WORKTREE_SUBDIR);
        fs::create_dir_all(&wt_root).map_err(|e| format!("创建 worktree 目录失败：{e}"))?;
        let dev_wt = wt_root.join(EVOLVE_DEV_WORKTREE_DIR);
        let branch_exists = git_branch_exists(repo_root, dev_branch);

        if dev_wt.is_dir() {
            if current_branch(&dev_wt).as_deref() == Some(dev_branch) {
                let canon = fs::canonicalize(&dev_wt).unwrap_or(dev_wt);
                if !is_worktree_dirty(&canon) && git_branch_exists(repo_root, "main") {
                    let ahead = count_commits_between(&canon, "main", dev_branch);
                    let behind = count_commits_between(&canon, dev_branch, "main");
                    if ahead == 0 && behind > 0 {
                        let _ = Command::new("git")
                            .args(["merge", "--ff-only", "main"])
                            .current_dir(&canon)
                            .output();
                    }
                }
                return Ok(canon);
            }
            // Stale directory or wrong branch: remove worktree cleanly before re-attaching.
            let _ = Command::new("git")
                .args(["worktree", "remove", "--force", &dev_wt.display().to_string()])
                .current_dir(repo_root)
                .output();
            if dev_wt.exists() {
                let _ = fs::remove_dir_all(&dev_wt);
            }
        }
        let _ = Command::new("git")
            .args(["worktree", "prune"])
            .current_dir(repo_root)
            .output();

        let out = if branch_exists {
            Command::new("git")
                .args(["worktree", "add", &dev_wt.display().to_string(), dev_branch])
                .current_dir(repo_root)
                .output()
        } else {
            let head = rev_parse_head(repo_root)?;
            Command::new("git")
                .args([
                    "worktree",
                    "add",
                    "-b",
                    dev_branch,
                    &dev_wt.display().to_string(),
                    &head,
                ])
                .current_dir(repo_root)
                .output()
        }
        .map_err(|e| format!("git worktree add (evolve-dev): {e}"))?;

        if !out.status.success() {
            return Err(format!(
                "准备开发分支 `{dev_branch}` worktree 失败：{}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let canon = fs::canonicalize(&dev_wt).unwrap_or(dev_wt);
        copy_worktree_env_includes(repo_root, &canon);
        Ok(canon)
    }

    /// Merge a completed fork worktree into the isolated local evolution development branch
    /// (`astmora/evolve-dev`) inside its dedicated `.astmora/worktrees/evolve-dev` worktree.
    ///
    /// Guarantees:
    /// - NEVER modifies `main` (even when `main` has dirty human WIP files).
    /// - NEVER runs `git push`.
    /// - Auto-aborts cleanly on conflict and cleans up the temporary fork branch on success.
    pub fn merge_into_dev_branch(
        &self,
        id_or_session: &str,
        dev_branch: &str,
        review_note: Option<&str>,
    ) -> Result<WorktreeMergeResult, String> {
        let dev_branch = if dev_branch.trim().is_empty() {
            EVOLVE_DEV_BRANCH
        } else {
            dev_branch.trim()
        };
        let rec = self
            .get(id_or_session)
            .ok_or_else(|| format!("未找到 worktree `{id_or_session}`"))?;
        if !rec.path.is_dir() {
            return Err(format!("worktree 目录已不存在：{}", rec.path.display()));
        }

        let _git_guard = self.git_op_lock.lock().expect("worktree git_op_lock poisoned");
        auto_commit_worktree_checkpoint(&rec)?;

        let diffs = diff_worktree_vs_base(&rec)?;
        let changed_files: Vec<String> = diffs.iter().map(|d| d.path.clone()).collect();
        let commits_ahead = count_commits_ahead(&rec.path, &rec.base_commit);
        if changed_files.is_empty() && commits_ahead == 0 {
            let _ = remove_git_worktree_and_branch(&rec.repo_root, &rec.path, &rec.branch, true);
            self.update_status(&rec.id, WorktreeStatus::MergedToDev);
            return Ok(WorktreeMergeResult {
                worktree_id: rec.id,
                branch: dev_branch.to_owned(),
                changed_files: Vec::new(),
                summary: format!("`{}` 无实质改动，已清理临时分支。", rec.branch),
            });
        }

        // Fail-closed pre-merge baseline check (read-only). Runs BEFORE any dev-branch
        // worktree is created or touched, and never merges on mismatch.
        let rec_base_branch = rec.base_branch.trim();
        // Only probe when the target branch already exists: a missing dev branch is created
        // from the current main in `ensure_dev_branch_worktree_locked` (zero divergence),
        // so there is nothing that could have drifted out from under the worktree.
        if !rec_base_branch.is_empty()
            && rec_base_branch != dev_branch
            && git_branch_exists(&rec.repo_root, dev_branch)
        {
            let base_short = short_sha(&rec.base_commit);
            let (merge_base, base_dev_files) =
                base_dev_divergence(&rec.repo_root, &rec.base_commit, dev_branch).map_err(|e| {
                    format!(
                        "基线校验未能完成（fail-closed，未执行合入，未改动 `{dev_branch}` 与 main）：\
                         worktree 基线分支 `{rec_base_branch}`（base_commit `{base_short}`）与目标分支 \
                         `{dev_branch}` 的只读 git 校验失败：{e}"
                    )
                })?;
            if base_dev_files.len() > BASE_MISMATCH_MIN_DIFF_FILES
                && base_dev_files.len() > changed_files.len() * BASE_MISMATCH_RATIO
            {
                return Err(format!(
                    "基线疑似错配，已中止合入（未执行 merge，未改动 `{dev_branch}` 与 main）：\
                     worktree 基线分支 `{rec_base_branch}`（base_commit `{base_short}`）与目标开发分支 \
                     `{dev_branch}` 的 merge-base 为 `{}`，两者差异文件数 {} 远超本单改动 {} 个文件\
                     （阈值：> {BASE_MISMATCH_MIN_DIFF_FILES} 个 且 > {BASE_MISMATCH_RATIO} 倍）。\
                     请以 `{dev_branch}` 为基线重开 worktree，或先 cherry-pick 本单改动到 `{dev_branch}` 后再合入。",
                    short_sha(&merge_base),
                    base_dev_files.len(),
                    changed_files.len(),
                ));
            }
        }

        let dev_wt = self.ensure_dev_branch_worktree_locked(&rec.repo_root, dev_branch)?;
        if is_worktree_dirty(&dev_wt) {
            return Err(format!(
                "开发分支工作区 `{}` 存在未提交改动，已中止合入以防覆盖",
                dev_wt.display()
            ));
        }

        let headline = rec.goal.lines().next().unwrap_or(&rec.id).trim();
        let merge_msg = match review_note.map(str::trim).filter(|s| !s.is_empty()) {
            Some(note) => format!("astmora(dev): {headline}\n\nHub review: {note}"),
            None => format!("astmora(dev): {headline}"),
        };
        let merge_out = Command::new("git")
            .args(["merge", "--no-ff", &rec.branch, "-m", &merge_msg])
            .current_dir(&dev_wt)
            .output()
            .map_err(|e| format!("git merge into {dev_branch}: {e}"))?;
        if !merge_out.status.success() {
            // Collect unmerged paths BEFORE aborting so we can tell the reviewer whether the
            // conflict actually touches this worktree's own files (see conflict_correlation_note).
            let conflict_files = unmerged_files(&dev_wt);
            let aborted = Command::new("git")
                .args(["merge", "--abort"])
                .current_dir(&dev_wt)
                .output()
                .is_ok_and(|o| o.status.success());
            if !aborted {
                let _ = Command::new("git")
                    .args(["reset", "--merge"])
                    .current_dir(&dev_wt)
                    .output();
            }
            let err_txt = String::from_utf8_lossy(&merge_out.stderr).trim().to_owned();
            let out_txt = String::from_utf8_lossy(&merge_out.stdout).trim().to_owned();
            let raw_txt = if !err_txt.is_empty() { err_txt } else { out_txt };
            let raw_txt: String = raw_txt.chars().take(600).collect();
            let correlation = conflict_correlation_note(&conflict_files, &changed_files);
            return Err(format!(
                "合入开发分支 `{dev_branch}` 出现冲突，已自动中止（main 未受影响，未自动解冲突）：\n{correlation}\ngit 原始输出：{raw_txt}"
            ));
        }

        let new_head = rev_parse_head(&dev_wt).unwrap_or_default();
        let short_head: String = new_head.chars().take(8).collect();
        let _ = remove_git_worktree_and_branch(&rec.repo_root, &rec.path, &rec.branch, true);
        self.update_status(&rec.id, WorktreeStatus::MergedToDev);

        // Best-effort sync of the dedicated evolution dev branch (`dev`, NEVER `main`) to
        // `origin` when a remote is configured. Offline/auth failures stay non-fatal so local
        // dev-branch closure still succeeds.
        let push_note = if dev_branch == EVOLVE_DEV_BRANCH
            && dev_branch != "main"
            && Command::new("git")
                .args(["remote", "get-url", "origin"])
                .current_dir(&dev_wt)
                .output()
                .is_ok_and(|o| o.status.success())
        {
            match Command::new("git")
                .args(["push", "origin", dev_branch])
                .current_dir(&dev_wt)
                .output()
            {
                Ok(out) if out.status.success() => format!("，已自动推送 `origin/{dev_branch}`"),
                Ok(out) => {
                    let err_txt = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                    tracing::warn!(
                        dev_branch,
                        error = %err_txt,
                        "best-effort push of evolution dev branch failed"
                    );
                    format!("（本地已提交，自动推送 `origin/{dev_branch}` 跳过：{err_txt}）")
                }
                Err(err) => {
                    tracing::warn!(
                        dev_branch,
                        %err,
                        "best-effort push of evolution dev branch failed to spawn"
                    );
                    String::new()
                }
            }
        } else {
            String::new()
        };

        Ok(WorktreeMergeResult {
            worktree_id: rec.id,
            branch: dev_branch.to_owned(),
            changed_files: changed_files.clone(),
            summary: format!(
                "已合入本地开发分支 `{dev_branch}`（commit `{short_head}`，{} 个文件，未改动 main）{push_note}，并清理临时 worktree。",
                changed_files.len()
            ),
        })
    }

    /// Inspect the local evolution development branch (`astmora/evolve-dev`) relative to `main`
    /// using three-dot merge-base diffs so unrelated commits on `main` never pollute the view.
    pub fn dev_branch_status(
        &self,
        repo_dir: &Path,
        dev_branch: &str,
    ) -> Result<DevBranchStatus, String> {
        let dev_branch = if dev_branch.trim().is_empty() {
            EVOLVE_DEV_BRANCH
        } else {
            dev_branch.trim()
        };
        let repo_root = detect_repo_root(repo_dir).ok_or_else(|| {
            format!("目录 `{}` 不在 Git 仓库内", repo_dir.display())
        })?;
        let active_branch = current_branch(&repo_root).unwrap_or_else(|| "main".to_owned());
        let base_branch = if active_branch == dev_branch && git_branch_exists(&repo_root, "main") {
            "main".to_owned()
        } else {
            active_branch
        };
        let base_commit = rev_parse_ref(&repo_root, &base_branch)
            .ok()
            .or_else(|| rev_parse_head(&repo_root).ok());
        let main_dirty_files = count_dirty_files(&repo_root);
        let dev_wt = repo_root.join(WORKTREE_SUBDIR).join(EVOLVE_DEV_WORKTREE_DIR);

        if !git_branch_exists(&repo_root, dev_branch) {
            return Ok(DevBranchStatus {
                repo_root,
                dev_branch: dev_branch.to_owned(),
                base_branch,
                exists: false,
                dev_worktree_path: None,
                head_commit: None,
                base_commit,
                ahead_count: 0,
                behind_count: 0,
                commits: Vec::new(),
                changed_files: Vec::new(),
                additions: 0,
                deletions: 0,
                main_dirty_files,
            });
        }

        let head_commit = rev_parse_ref(&repo_root, dev_branch).ok();
        let ahead_count = count_commits_between(&repo_root, &base_branch, dev_branch);
        let behind_count = count_commits_between(&repo_root, dev_branch, &base_branch);
        let commits = list_commits_between(&repo_root, &base_branch, dev_branch, 50);
        let diffs = diff_three_dot(&repo_root, &base_branch, dev_branch).unwrap_or_default();
        let changed_files = diffs.iter().map(|d| d.path.clone()).collect();
        let additions = diffs.iter().map(|d| d.additions).sum();
        let deletions = diffs.iter().map(|d| d.deletions).sum();

        Ok(DevBranchStatus {
            repo_root,
            dev_branch: dev_branch.to_owned(),
            base_branch,
            exists: true,
            dev_worktree_path: dev_wt.is_dir().then_some(dev_wt),
            head_commit,
            base_commit,
            ahead_count,
            behind_count,
            commits,
            changed_files,
            additions,
            deletions,
            main_dirty_files,
        })
    }

    /// Return the full three-dot unified diff (`main...astmora/evolve-dev`) for human review
    /// before approving merge into `main`.
    pub fn dev_branch_diff(
        &self,
        repo_dir: &Path,
        dev_branch: &str,
    ) -> Result<Vec<DiffFile>, String> {
        let dev_branch = if dev_branch.trim().is_empty() {
            EVOLVE_DEV_BRANCH
        } else {
            dev_branch.trim()
        };
        let repo_root = detect_repo_root(repo_dir).ok_or_else(|| {
            format!("目录 `{}` 不在 Git 仓库内", repo_dir.display())
        })?;
        if !git_branch_exists(&repo_root, dev_branch) {
            return Ok(Vec::new());
        }
        let active_branch = current_branch(&repo_root).unwrap_or_else(|| "main".to_owned());
        let base_branch = if active_branch == dev_branch && git_branch_exists(&repo_root, "main") {
            "main".to_owned()
        } else {
            active_branch
        };
        diff_three_dot(&repo_root, &base_branch, dev_branch)
    }

    /// Human-approved merge of `dev` into the repository's active `main` branch.
    /// Never runs `git push`, and aborts cleanly on conflict.
    pub fn merge_dev_branch_to_main(
        &self,
        repo_dir: &Path,
        dev_branch: &str,
        squash: bool,
    ) -> Result<WorktreeMergeResult, String> {
        let dev_branch = if dev_branch.trim().is_empty() {
            EVOLVE_DEV_BRANCH
        } else {
            dev_branch.trim()
        };
        let repo_root = detect_repo_root(repo_dir).ok_or_else(|| {
            format!("目录 `{}` 不在 Git 仓库内", repo_dir.display())
        })?;
        if !git_branch_exists(&repo_root, dev_branch) {
            return Err(format!("开发分支 `{dev_branch}` 尚未创建，无可合入改动"));
        }
        let base_branch = current_branch(&repo_root).unwrap_or_else(|| "main".to_owned());
        if base_branch == dev_branch {
            return Err(format!(
                "主工作区当前正处于 `{dev_branch}` 分支，请先切回 `main` 分支后再合入正式线"
            ));
        }
        let ahead_count = count_commits_between(&repo_root, &base_branch, dev_branch);
        if ahead_count == 0 {
            return Err(format!("开发分支 `{dev_branch}` 相对 `{base_branch}` 暂无新增提交"));
        }

        let _git_guard = self.git_op_lock.lock().expect("worktree git_op_lock poisoned");
        let diffs = diff_three_dot(&repo_root, &base_branch, dev_branch)?;
        let changed_files: Vec<String> = diffs.iter().map(|d| d.path.clone()).collect();
        let merge_msg = format!(
            "astmora(promote-dev): merge {ahead_count} commit(s) from {dev_branch} into {base_branch}"
        );
        let merge_args: Vec<&str> = if squash {
            vec!["merge", "--squash", dev_branch]
        } else {
            vec!["merge", "--no-ff", dev_branch, "-m", &merge_msg]
        };
        let merge_out = Command::new("git")
            .args(&merge_args)
            .current_dir(&repo_root)
            .output()
            .map_err(|e| format!("git merge {dev_branch} -> {base_branch}: {e}"))?;
        if !merge_out.status.success() {
            if squash {
                let _ = Command::new("git")
                    .args(["reset", "--merge"])
                    .current_dir(&repo_root)
                    .output();
            } else {
                let aborted = Command::new("git")
                    .args(["merge", "--abort"])
                    .current_dir(&repo_root)
                    .output()
                    .is_ok_and(|o| o.status.success());
                if !aborted {
                    let _ = Command::new("git")
                        .args(["reset", "--merge"])
                        .current_dir(&repo_root)
                        .output();
                }
            }
            let err_txt = String::from_utf8_lossy(&merge_out.stderr).trim().to_owned();
            let out_txt = String::from_utf8_lossy(&merge_out.stdout).trim().to_owned();
            return Err(format!(
                "合入 `{base_branch}` 出现冲突（常见原因：主工作区存在同文件未提交改动），已自动中止：{}",
                if !err_txt.is_empty() { err_txt } else { out_txt }
            ));
        }

        // Keep `evolve-dev` aligned with the new `main` HEAD when performing a regular `--no-ff`
        // merge so subsequent evolution tasks start cleanly from the promoted state.
        if !squash {
            let dev_wt = repo_root.join(WORKTREE_SUBDIR).join(EVOLVE_DEV_WORKTREE_DIR);
            if dev_wt.is_dir() && !is_worktree_dirty(&dev_wt) {
                let _ = Command::new("git")
                    .args(["merge", "--ff-only", &base_branch])
                    .current_dir(&dev_wt)
                    .output();
            }
        }

        let summary = if squash {
            format!(
                "主人已拍板：将 `{dev_branch}` 的 {ahead_count} 个提交（{} 个文件）Squash 合入 `{base_branch}` 暂存区，请审阅后提交/发布。",
                changed_files.len()
            )
        } else {
            format!(
                "主人已拍板：已将 `{dev_branch}` 的 {ahead_count} 个提交（{} 个文件）合入 `{base_branch}`（未执行 git push）。",
                changed_files.len()
            )
        };
        Ok(WorktreeMergeResult {
            worktree_id: EVOLVE_DEV_WORKTREE_DIR.to_owned(),
            branch: dev_branch.to_owned(),
            changed_files,
            summary,
        })
    }

    /// Discard a worktree with dirty-tree protection:
    /// - If dirty or has unmerged commits and `!force`, refuses safely;
    /// - If `force`, dumps a full recovery `.patch` snapshot into `<data_dir>/worktree-snapshots/`
    ///   BEFORE deleting the worktree and branch.
    pub fn discard(
        &self,
        id_or_session: &str,
        force: bool,
    ) -> Result<WorktreeRemoveResult, String> {
        let rec = self
            .get(id_or_session)
            .ok_or_else(|| format!("未找到 worktree `{id_or_session}`"))?;

        let diffs = if rec.path.is_dir() {
            diff_worktree_vs_base(&rec).unwrap_or_default()
        } else {
            Vec::new()
        };
        let commits_ahead = if rec.path.is_dir() {
            count_commits_ahead(&rec.path, &rec.base_commit)
        } else {
            0
        };
        let has_changes = !diffs.is_empty() || commits_ahead > 0;

        if has_changes && !force {
            return Err(format!(
                "worktree `{}` 包含未合并改动（{} 个文件 / {} 个提交），请先审阅合并，或加 `force` 强制丢弃（将自动保存恢复补丁）",
                rec.id,
                diffs.len(),
                commits_ahead
            ));
        }

        let mut snapshot_patch = None;
        if has_changes {
            let snap_dir = self.snapshots_dir();
            if fs::create_dir_all(&snap_dir).is_ok() {
                let patch_path = snap_dir.join(format!(
                    "{}-{}.patch",
                    rec.id,
                    Utc::now().format("%Y%m%d-%H%M%S")
                ));
                let body = render_diff_files_excerpt(&diffs, 2 * 1024 * 1024);
                if fs::write(&patch_path, body).is_ok() {
                    snapshot_patch = Some(patch_path);
                }
            }
        }

        if rec.path.is_dir() {
            remove_git_worktree_and_branch(&rec.repo_root, &rec.path, &rec.branch, true)?;
        }
        self.update_status(&rec.id, WorktreeStatus::Discarded);

        Ok(WorktreeRemoveResult {
            worktree_id: rec.id,
            had_dirty_changes: has_changes,
            snapshot_patch,
        })
    }

    fn update_status(&self, id: &str, status: WorktreeStatus) {
        let _guard = self.lock.lock().expect("worktree mutex poisoned");
        let mut records = self.load_unlocked();
        if let Some(slot) = records.iter_mut().find(|r| r.id == id) {
            slot.status = status;
            slot.updated_at = Utc::now();
        }
        self.save_unlocked(&records);
    }
}

fn diff_worktree_vs_base(rec: &WorktreeRecord) -> Result<Vec<DiffFile>, String> {
    let out = Command::new("git")
        .args([
            "-c",
            "core.quotepath=false",
            "diff",
            &rec.base_commit,
            "--no-color",
            "--unified=3",
        ])
        .current_dir(&rec.path)
        .output()
        .map_err(|e| format!("worktree git diff: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    let mut files = parse_unified_diff(&String::from_utf8_lossy(&out.stdout), false);
    let existing: std::collections::HashSet<String> =
        files.iter().map(|f| f.path.clone()).collect();
    for rel in list_untracked_files(&rec.path) {
        if existing.contains(&rel) {
            continue;
        }
        if let Some(df) = build_untracked_entry(&rec.path, &rel) {
            files.push(df);
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

fn build_untracked_entry(root: &Path, rel: &str) -> Option<DiffFile> {
    let abs = root.join(rel);
    let bytes = fs::read(&abs).ok()?;
    if bytes.len() > 256 * 1024 || bytes.iter().take(4096).any(|&b| b == 0) {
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
    let lines: Vec<super::git::DiffLine> = text
        .lines()
        .take(2000)
        .enumerate()
        .map(|(i, l)| super::git::DiffLine {
            kind: super::git::DiffLineKind::Add,
            old_line: None,
            new_line: Some(i + 1),
            text: l.to_owned(),
        })
        .collect();
    let count = lines.len();
    Some(DiffFile {
        path: rel.to_owned(),
        old_path: None,
        status: GitFileKind::Untracked,
        staged: false,
        additions: count,
        deletions: 0,
        is_binary: false,
        hunks: vec![super::git::DiffHunk {
            header: format!("@@ -0,0 +1,{count} @@ (untracked new file)"),
            old_start: 0,
            old_count: 0,
            new_start: 1,
            new_count: count,
            lines,
        }],
    })
}

fn current_branch(repo_root: &Path) -> Option<String> {
    let out = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(repo_root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let b = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!b.is_empty()).then_some(b)
}

fn rev_parse_head(repo_root: &Path) -> Result<String, String> {
    rev_parse_ref(repo_root, "HEAD")
}

fn rev_parse_ref(repo_root: &Path, reference: &str) -> Result<String, String> {
    let out = Command::new("git")
        .args(["rev-parse", "--verify", reference])
        .current_dir(repo_root)
        .output()
        .map_err(|e| format!("git rev-parse {reference}: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn git_branch_exists(repo_root: &Path, branch: &str) -> bool {
    let full = format!("refs/heads/{branch}");
    Command::new("git")
        .args(["show-ref", "--verify", "--quiet", &full])
        .current_dir(repo_root)
        .status()
        .is_ok_and(|s| s.success())
}

fn count_commits_between(repo_root: &Path, from_ref: &str, to_ref: &str) -> usize {
    let range = format!("{from_ref}..{to_ref}");
    Command::new("git")
        .args(["rev-list", "--count", &range])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
        .unwrap_or(0)
}

fn list_commits_between(
    repo_root: &Path,
    from_ref: &str,
    to_ref: &str,
    limit: usize,
) -> Vec<DevBranchCommit> {
    let range = format!("{from_ref}..{to_ref}");
    let lim = limit.clamp(1, 200).to_string();
    let Ok(out) = Command::new("git")
        .args([
            "log",
            &range,
            "-n",
            &lim,
            "--no-merges",
            "--format=%H%x1f%h%x1f%s%x1f%an%x1f%cI",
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
            let mut parts = line.split('\x1f');
            let sha = parts.next()?.trim().to_owned();
            let short_sha = parts.next()?.trim().to_owned();
            let subject = parts.next()?.trim().to_owned();
            let author = parts.next().unwrap_or("").trim().to_owned();
            let date = parts.next().unwrap_or("").trim().to_owned();
            if sha.is_empty() {
                None
            } else {
                Some(DevBranchCommit {
                    sha,
                    short_sha,
                    subject,
                    author,
                    date,
                })
            }
        })
        .collect()
}

fn diff_three_dot(repo_root: &Path, base_ref: &str, head_ref: &str) -> Result<Vec<DiffFile>, String> {
    let range = format!("{base_ref}...{head_ref}");
    let out = Command::new("git")
        .args([
            "-c",
            "core.quotepath=false",
            "diff",
            &range,
            "--no-color",
            "--unified=3",
        ])
        .current_dir(repo_root)
        .output()
        .map_err(|e| format!("git diff {range}: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    let mut files = parse_unified_diff(&String::from_utf8_lossy(&out.stdout), false);
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// Shorten a git SHA (or any ref-ish string) to 8 chars for diagnostics.
fn short_sha(sha: &str) -> String {
    sha.trim().chars().take(8).collect()
}

/// Read-only probe of how far `base_commit` and `dev_branch` have diverged:
/// returns `(merge_base_sha, files differing between the two)`.
///
/// Any git failure is surfaced as `Err` so callers can fail closed instead of silently
/// letting a mismatched-baseline merge through.
fn base_dev_divergence(
    repo_root: &Path,
    base_commit: &str,
    dev_branch: &str,
) -> Result<(String, Vec<String>), String> {
    let base_commit = base_commit.trim();
    if base_commit.is_empty() {
        return Err("worktree 记录缺少 base_commit".to_owned());
    }
    let mb = Command::new("git")
        .args(["merge-base", base_commit, dev_branch])
        .current_dir(repo_root)
        .output()
        .map_err(|e| format!("git merge-base: {e}"))?;
    if !mb.status.success() {
        return Err(format!(
            "git merge-base {base_commit} {dev_branch} 失败：{}",
            String::from_utf8_lossy(&mb.stderr).trim()
        ));
    }
    let merge_base = String::from_utf8_lossy(&mb.stdout).trim().to_owned();
    if merge_base.is_empty() {
        return Err(format!(
            "git merge-base {base_commit} {dev_branch} 无输出（两条历史无公共祖先）"
        ));
    }
    let range = format!("{base_commit}..{dev_branch}");
    let diff = Command::new("git")
        .args(["-c", "core.quotepath=false", "diff", "--name-only", &range])
        .current_dir(repo_root)
        .output()
        .map_err(|e| format!("git diff --name-only {range}: {e}"))?;
    if !diff.status.success() {
        return Err(format!(
            "git diff --name-only {range} 失败：{}",
            String::from_utf8_lossy(&diff.stderr).trim()
        ));
    }
    let files: Vec<String> = String::from_utf8_lossy(&diff.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(normalize_rel_path)
        .collect();
    Ok((merge_base, files))
}

/// Normalize a repo-relative path for set comparisons.
fn normalize_rel_path(path: &str) -> String {
    let slash = path.trim().replace('\\', "/");
    slash.trim_start_matches("./").to_owned()
}

/// List files still unmerged in `wt_path` (`git diff --name-only --diff-filter=U`).
/// Best-effort: returns an empty list when git fails.
fn unmerged_files(wt_path: &Path) -> Vec<String> {
    Command::new("git")
        .args([
            "-c",
            "core.quotepath=false",
            "diff",
            "--name-only",
            "--diff-filter=U",
        ])
        .current_dir(wt_path)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(normalize_rel_path)
                .collect()
        })
        .unwrap_or_default()
}

/// Render a file list for error messages, truncated after `DIAG_LIST_LIMIT` entries.
fn truncate_file_list(files: &[String], limit: usize) -> String {
    if files.is_empty() {
        return "（无）".to_owned();
    }
    let head: Vec<&str> = files.iter().take(limit).map(String::as_str).collect();
    if files.len() > limit {
        format!("{} 等共 {} 个", head.join(", "), files.len())
    } else {
        head.join(", ")
    }
}

/// Build the conflict-correlation note attached to merge conflicts on the dev branch.
///
/// Intersects the unmerged paths with this worktree's own `changed_files`:
/// - empty intersection ⇒ unrelated conflict (almost always caused by a baseline
///   mismatch); hand-resolving it would drag foreign history into the dev branch, so the
///   note explicitly forbids manual resolution and points at discard/re-open/cherry-pick.
/// - non-empty intersection ⇒ list the genuinely related conflict files.
fn conflict_correlation_note(conflict_files: &[String], changed_files: &[String]) -> String {
    if conflict_files.is_empty() {
        return "未能采集冲突文件列表（git diff --diff-filter=U 无输出），无法判定冲突是否与本单改动相关，请人工核对后再决定。"
            .to_owned();
    }
    let changed: std::collections::HashSet<String> =
        changed_files.iter().map(|f| normalize_rel_path(f)).collect();
    let mut related: Vec<String> = Vec::new();
    let mut unrelated: Vec<String> = Vec::new();
    for file in conflict_files {
        if changed.contains(&normalize_rel_path(file)) {
            related.push(normalize_rel_path(file));
        } else {
            unrelated.push(normalize_rel_path(file));
        }
    }
    if related.is_empty() {
        format!(
            "冲突文件与本 worktree 改动**无交集**＝无关冲突（通常由基线错配引起），**禁止手工解冲突**：\
             请 discard_worktree 后以 dev 为基线重开，或 cherry-pick 本单改动到 dev。\n\
             冲突文件（{} 个）：{}\n\
             本单改动文件（{} 个）：{}",
            conflict_files.len(),
            truncate_file_list(conflict_files, DIAG_LIST_LIMIT),
            changed_files.len(),
            truncate_file_list(changed_files, DIAG_LIST_LIMIT),
        )
    } else {
        format!(
            "相关冲突文件（{} 个与本单改动相交，需审阅者判断语义）：{}；其余无关冲突文件 {} 个{}",
            related.len(),
            truncate_file_list(&related, DIAG_LIST_LIMIT),
            unrelated.len(),
            if unrelated.is_empty() {
                String::new()
            } else {
                format!("（{}）", truncate_file_list(&unrelated, DIAG_LIST_LIMIT))
            }
        )
    }
}

fn count_dirty_files(repo_root: &Path) -> usize {
    Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter(|l| !l.trim().is_empty())
                .count()
        })
        .unwrap_or(0)
}

fn count_commits_ahead(wt_path: &Path, base_commit: &str) -> usize {
    let range = format!("{base_commit}..HEAD");
    Command::new("git")
        .args(["rev-list", "--count", &range])
        .current_dir(wt_path)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok())
        .unwrap_or(0)
}

fn is_worktree_dirty(wt_path: &Path) -> bool {
    Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(wt_path)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty())
}

fn remove_git_worktree_and_branch(
    repo_root: &Path,
    wt_path: &Path,
    branch: &str,
    force: bool,
) -> Result<(), String> {
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    let path_str = wt_path.display().to_string();
    args.push(&path_str);
    let out = Command::new("git")
        .args(&args)
        .current_dir(repo_root)
        .output()
        .map_err(|e| format!("git worktree remove: {e}"))?;
    if !out.status.success() && wt_path.exists() {
        let _ = fs::remove_dir_all(wt_path);
        let _ = Command::new("git")
            .args(["worktree", "prune"])
            .current_dir(repo_root)
            .output();
    }
    let _ = Command::new("git")
        .args(["branch", "-D", branch])
        .current_dir(repo_root)
        .output();
    Ok(())
}

/// Transient build/bytecode cache patterns added locally to `<git-common-dir>/info/exclude`
/// (without touching the repository's tracked `.gitignore`) so parallel worktrees never
/// auto-commit colliding untracked binary caches (e.g., Python `__pycache__/*.pyc`).
const WORKTREE_DEFAULT_EXCLUDES: &[&str] = &[
    ".astmora/worktrees/",
    "target/",
    "__pycache__/",
    "*.py[cod]",
    ".pytest_cache/",
    ".mypy_cache/",
    ".ruff_cache/",
    ".DS_Store",
];

fn auto_commit_worktree_checkpoint(rec: &WorktreeRecord) -> Result<bool, String> {
    if !is_worktree_dirty(&rec.path) {
        return Ok(false);
    }
    let add = Command::new("git")
        .args(["add", "-A"])
        .current_dir(&rec.path)
        .output()
        .map_err(|e| format!("worktree git add: {e}"))?;
    if !add.status.success() {
        return Err(format!(
            "worktree 暂存失败：{}",
            String::from_utf8_lossy(&add.stderr).trim()
        ));
    }
    // Check if anything was actually staged after local excludes (e.g. only ignored caches).
    let has_staged = Command::new("git")
        .args(["diff", "--cached", "--quiet"])
        .current_dir(&rec.path)
        .status()
        .map(|s| !s.success())
        .unwrap_or(false);
    if !has_staged {
        return Ok(false);
    }
    let summary = rec.goal.lines().next().unwrap_or(&rec.id).trim();
    let msg = format!(
        "astmora(worktree): {}",
        if summary.is_empty() { &rec.id } else { summary }
    );
    let commit = Command::new("git")
        .args(["commit", "-m", &msg])
        .current_dir(&rec.path)
        .output()
        .map_err(|e| format!("worktree git commit: {e}"))?;
    if !commit.status.success() {
        return Err(format!(
            "worktree 临时提交失败：{}",
            String::from_utf8_lossy(&commit.stderr).trim()
        ));
    }
    Ok(true)
}

fn ensure_worktree_local_excludes(repo_root: &Path) {
    for pattern in WORKTREE_DEFAULT_EXCLUDES {
        ensure_local_exclude(repo_root, pattern);
    }
}

/// Ensure a pattern is ignored locally via `<git-common-dir>/info/exclude`
/// so the repo's `.gitignore` stays completely untouched.
fn ensure_local_exclude(repo_root: &Path, pattern: &str) {
    let Some(common) = git_common_dir(repo_root) else {
        return;
    };
    let info_dir = common.join("info");
    let _ = fs::create_dir_all(&info_dir);
    let exclude_path = info_dir.join("exclude");
    let existing = fs::read_to_string(&exclude_path).unwrap_or_default();
    if existing.lines().any(|l| l.trim() == pattern) {
        return;
    }
    let mut next = existing;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(pattern);
    next.push('\n');
    let _ = fs::write(&exclude_path, next);
}

/// Copy ignored env/config files specified in `.worktreeinclude` (plus `.env` if ignored)
/// from `repo_root` into the new worktree directory.
fn copy_worktree_env_includes(repo_root: &Path, wt_path: &Path) {
    let mut candidates: Vec<String> = Vec::new();
    let include_file = repo_root.join(WORKTREE_INCLUDE_FILE);
    if let Ok(raw) = fs::read_to_string(&include_file) {
        for line in raw.lines() {
            let t = line.trim();
            if !t.is_empty() && !t.starts_with('#') {
                candidates.push(t.to_owned());
            }
        }
    }
    // Always carry `.env` if it exists locally and isn't already tracked in the worktree.
    if !candidates.iter().any(|c| c == ".env") {
        candidates.push(".env".to_owned());
    }

    for rel in candidates {
        if rel.contains("..") || Path::new(&rel).is_absolute() {
            continue;
        }
        let src = repo_root.join(&rel);
        let dst = wt_path.join(&rel);
        if !src.is_file() || dst.exists() {
            continue;
        }
        if let Ok(meta) = fs::metadata(&src) {
            if meta.len() <= MAX_INCLUDE_FILE_BYTES {
                if let Some(parent) = dst.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::copy(&src, &dst);
            }
        }
    }
}

fn sanitize_branch_token(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "wt".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn init_repo(dir: &Path) {
        let run = |args: &[&str]| {
            let status = Command::new("git")
                .args(args)
                .current_dir(dir)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.email", "dev@astmora.local"]);
        run(&["config", "user.name", "Astmora"]);
        fs::write(dir.join(".gitignore"), ".env\n.env.local\n").unwrap();
        fs::write(dir.join(".worktreeinclude"), ".env.local\n").unwrap();
        fs::write(dir.join(".env"), "API_KEY=demo\n").unwrap();
        fs::write(dir.join(".env.local"), "LOCAL_FLAG=1\n").unwrap();
        fs::write(dir.join("main.rs"), "fn main() {}\n").unwrap();
        run(&["add", ".gitignore", ".worktreeinclude", "main.rs"]);
        run(&["commit", "-q", "-m", "init"]);
    }

    #[test]
    fn worktree_lifecycle_env_include_dirty_guard_snapshot_and_squash_merge() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        let data = dir.path().join("data");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        let mgr = WorktreeManager::new(&data);

        // 1. Clean fork auto-cleans on finalize!
        let wt_clean = mgr
            .create(&repo, "hub", "fork-clean", "read only probe")
            .unwrap();
        assert!(wt_clean.path.is_dir());
        assert_eq!(
            fs::read_to_string(wt_clean.path.join(".env")).unwrap(),
            "API_KEY=demo\n"
        );
        assert_eq!(
            fs::read_to_string(wt_clean.path.join(".env.local")).unwrap(),
            "LOCAL_FLAG=1\n"
        );
        match mgr.finalize_after_fork("fork-clean").unwrap() {
            WorktreeFinalizeOutcome::CleanedUpEmpty { .. } => {}
            other => panic!("expected clean auto-remove, got {other:?}"),
        }
        assert!(!wt_clean.path.exists());

        // 2. Dirty fork is preserved, rejects non-forced discard, saves recovery patch on force discard!
        let wt_dirty = mgr
            .create(&repo, "hub", "fork-dirty", "experiment")
            .unwrap();
        fs::write(wt_dirty.path.join("exp.rs"), "pub fn exp() {}\n").unwrap();
        match mgr.finalize_after_fork("fork-dirty").unwrap() {
            WorktreeFinalizeOutcome::PreservedForReview(rec) => {
                assert_eq!(rec.status, WorktreeStatus::ReadyForReview);
                assert!(rec.changed_files.contains(&"exp.rs".to_owned()));
            }
            other => panic!("expected PreservedForReview, got {other:?}"),
        }
        assert!(mgr.discard("fork-dirty", false).is_err());
        let removed = mgr.discard("fork-dirty", true).unwrap();
        assert!(removed.had_dirty_changes);
        let patch_path = removed
            .snapshot_patch
            .expect("recovery patch must be written");
        assert!(fs::read_to_string(patch_path).unwrap().contains("exp.rs"));
        assert!(!wt_dirty.path.exists());

        // 3. Squash merge brings isolated worktree edits cleanly back into main repo!
        let wt_merge = mgr
            .create(&repo, "hub", "fork-feat", "add greeting")
            .unwrap();
        fs::write(
            wt_merge.path.join("greet.rs"),
            "pub fn hi() -> &'static str { \"hi\" }\n",
        )
        .unwrap();
        let merged = mgr.merge_into_main("fork-feat", true).unwrap();
        assert!(merged.changed_files.contains(&"greet.rs".to_owned()));
        assert!(repo.join("greet.rs").is_file());
        assert!(!wt_merge.path.exists());
    }

    #[test]
    fn squash_merge_conflict_leaves_main_repo_clean() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        let data = dir.path().join("data");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        let mgr = WorktreeManager::new(&data);
        let wt = mgr
            .create(&repo, "hub", "chat-conflict", "conflicting edit")
            .unwrap();
        assert_eq!(
            mgr.repo_root_for_session("chat-conflict").as_deref(),
            Some(repo.canonicalize().unwrap().as_path())
        );

        // Advance main commit touching main.rs line 1
        fs::write(repo.join("main.rs"), "fn main() { println!(\"main\"); }\n").unwrap();
        let status = Command::new("git")
            .args(["commit", "-am", "main change"])
            .current_dir(&repo)
            .status()
            .unwrap();
        assert!(status.success());

        // Conflicting edit on main.rs line 1 inside worktree
        fs::write(wt.path.join("main.rs"), "fn main() { println!(\"wt\"); }\n").unwrap();

        let err = mgr.merge_into_main(&wt.id, true).unwrap_err();
        assert!(err.contains("冲突"), "unexpected err: {err}");

        // Main repo working tree & index must be completely clean (no leftover conflict markers!).
        let st = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(st.status.success());
        assert!(
            String::from_utf8_lossy(&st.stdout).trim().is_empty(),
            "main repo left dirty after squash conflict: {}",
            String::from_utf8_lossy(&st.stdout)
        );
        let main_content = fs::read_to_string(repo.join("main.rs")).unwrap();
        assert!(!main_content.contains("<<<<<<<"));
        assert!(main_content.contains("main"));
    }

    #[test]
    fn parallel_worktrees_ignore_pycache_and_merge_without_conflict() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        let data = dir.path().join("data");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        let mgr = WorktreeManager::new(&data);
        let wt1 = mgr.create(&repo, "eng", "fork-a", "wave1 mod a").unwrap();
        let wt2 = mgr.create(&repo, "eng", "fork-b", "wave1 mod b").unwrap();

        fs::create_dir_all(wt1.path.join("src/__pycache__")).unwrap();
        fs::write(wt1.path.join("src/a.py"), "A = 1\n").unwrap();
        fs::write(
            wt1.path.join("src/__pycache__/models.cpython-314.pyc"),
            b"\x00\x01binary-a",
        )
        .unwrap();

        fs::create_dir_all(wt2.path.join("src/__pycache__")).unwrap();
        fs::write(wt2.path.join("src/b.py"), "B = 2\n").unwrap();
        fs::write(
            wt2.path.join("src/__pycache__/models.cpython-314.pyc"),
            b"\xff\xfebinary-b",
        )
        .unwrap();

        let m1 = mgr.merge_into_main("fork-a", false).unwrap();
        let m2 = mgr.merge_into_main("fork-b", false).unwrap();
        assert_eq!(m1.changed_files, vec!["src/a.py"]);
        assert_eq!(m2.changed_files, vec!["src/b.py"]);
        assert!(repo.join("src/a.py").is_file());
        assert!(repo.join("src/b.py").is_file());
        assert!(!repo.join("src/__pycache__/models.cpython-314.pyc").exists());
    }

    #[test]
    fn finalize_after_fork_auto_commits_dirty_worktree_onto_isolated_branch() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        let data = dir.path().join("data");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        let mgr = WorktreeManager::new(&data);
        let wt = mgr
            .create(&repo, "proj-astmora", "fork-fix-1", "fix bug in foo")
            .unwrap();
        fs::write(wt.path.join("fix.rs"), "pub fn fixed() -> bool { true }\n").unwrap();
        // Also create a stray target/ file to prove target/ is excluded from auto-commit.
        fs::create_dir_all(wt.path.join("target/debug")).unwrap();
        fs::write(wt.path.join("target/debug/bin"), b"junk").unwrap();

        match mgr.finalize_after_fork("fork-fix-1").unwrap() {
            WorktreeFinalizeOutcome::PreservedForReview(rec) => {
                assert_eq!(rec.status, WorktreeStatus::ReadyForReview);
                assert_eq!(rec.changed_files, vec!["fix.rs"]);
            }
            other => panic!("expected PreservedForReview, got {other:?}"),
        }

        // Worktree working tree must now be clean, with 1 local commit ahead of base_commit.
        assert!(
            !is_worktree_dirty(&wt.path),
            "finalized worktree should have no uncommitted drift"
        );
        assert_eq!(count_commits_ahead(&wt.path, &wt.base_commit), 1);

        // Main repo HEAD is still untouched, and merge_into_main lands the commit cleanly.
        assert!(!repo.join("fix.rs").exists());
        let merged = mgr.merge_into_main("fork-fix-1", false).unwrap();
        assert_eq!(merged.changed_files, vec!["fix.rs"]);
        assert!(repo.join("fix.rs").is_file());
        assert!(!repo.join("target/debug/bin").exists());
        assert!(!wt.path.exists());
    }

    #[test]
    fn scan_sibling_worktree_drafts_scopes_to_same_repo() {
        let dir = tempdir().unwrap();
        let repo_a = dir.path().join("repo-a");
        let repo_b = dir.path().join("repo-b");
        let data = dir.path().join("data");
        fs::create_dir_all(&repo_a).unwrap();
        fs::create_dir_all(&repo_b).unwrap();
        init_repo(&repo_a);
        init_repo(&repo_b);

        let mgr = WorktreeManager::new(&data);
        let _wa1 = mgr.create(&repo_a, "hub", "fork-a1", "goal a1").unwrap();
        let _wa2 = mgr.create(&repo_a, "hub", "fork-a2", "goal a2").unwrap();
        let _wb1 = mgr.create(&repo_b, "hub", "fork-b1", "goal b1").unwrap();

        let drafts = mgr.scan_sibling_worktree_drafts("fork-a1");
        assert_eq!(
            drafts.len(),
            1,
            "expected only the sibling in the same repo, got {drafts:?}"
        );
        assert!(drafts[0].contains("fork-a2"));
        assert!(drafts[0].contains("个变更文件"));

        assert!(
            mgr.scan_sibling_worktree_drafts("fork-b1").is_empty(),
            "repo-b has a single worktree, no siblings"
        );
        assert!(
            mgr.scan_sibling_worktree_drafts("unknown-session").is_empty(),
            "unknown session has no repo anchor, returns empty"
        );
        assert!(mgr.scan_sibling_worktree_drafts("").is_empty());
    }

    #[test]
    fn evolve_dev_branch_isolates_from_dirty_main_stacks_fixes_and_promotes_cleanly() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        let data = dir.path().join("data");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        let mgr = WorktreeManager::new(&data);

        // Simulate realistic human dirty WIP sitting in the main checkout!
        fs::write(repo.join("wip_untracked.txt"), "human wip draft\n").unwrap();
        fs::write(repo.join("main.rs"), "fn main() { /* dirty wip */ }\n").unwrap();

        // 1. Evolution fix #1 branches off EVOLVE_DEV_BRANCH (falls back to HEAD when not yet created)
        //    and merges into `astmora/evolve-dev` without touching dirty `main`.
        let wt1 = mgr
            .create_from_ref(
                &repo,
                "intelligence-hub",
                "fork-evolve-1",
                "fix alpha bug",
                Some(EVOLVE_DEV_BRANCH),
            )
            .unwrap();
        fs::write(wt1.path.join("alpha.rs"), "pub fn alpha() -> i32 { 1 }\n").unwrap();
        match mgr.finalize_after_fork("fork-evolve-1").unwrap() {
            WorktreeFinalizeOutcome::PreservedForReview(rec) => {
                assert_eq!(rec.status, WorktreeStatus::ReadyForReview);
            }
            other => panic!("expected PreservedForReview, got {other:?}"),
        }
        let m1 = mgr
            .merge_into_dev_branch("fork-evolve-1", EVOLVE_DEV_BRANCH, Some("Hub LGTM #1"))
            .unwrap();
        assert_eq!(m1.branch, EVOLVE_DEV_BRANCH);
        assert_eq!(m1.changed_files, vec!["alpha.rs"]);
        assert!(!wt1.path.exists());
        assert_eq!(
            mgr.get("fork-evolve-1").unwrap().status,
            WorktreeStatus::MergedToDev
        );

        // Crucial invariant: `main` still does NOT have `alpha.rs`, and human dirty WIP is completely untouched!
        assert!(!repo.join("alpha.rs").exists());
        assert_eq!(
            fs::read_to_string(repo.join("wip_untracked.txt")).unwrap(),
            "human wip draft\n"
        );
        assert!(
            fs::read_to_string(repo.join("main.rs"))
                .unwrap()
                .contains("dirty wip")
        );

        // 2. Evolution fix #2 branches off `astmora/evolve-dev` and AUTOMATICALLY inherits `alpha.rs`!
        let wt2 = mgr
            .create_from_ref(
                &repo,
                "intelligence-hub",
                "fork-evolve-2",
                "build beta on alpha",
                Some(EVOLVE_DEV_BRANCH),
            )
            .unwrap();
        assert_eq!(wt2.base_branch, EVOLVE_DEV_BRANCH);
        assert!(
            wt2.path.join("alpha.rs").is_file(),
            "second evolution worktree must start from latest astmora/evolve-dev"
        );
        fs::write(wt2.path.join("beta.rs"), "pub fn beta() -> i32 { 2 }\n").unwrap();
        let m2 = mgr
            .merge_into_dev_branch("fork-evolve-2", EVOLVE_DEV_BRANCH, Some("Hub LGTM #2"))
            .unwrap();
        assert_eq!(m2.changed_files, vec!["beta.rs"]);

        // 3. `dev_branch_status` & `dev_branch_diff` report both fixes cleanly plus `main_dirty_files`.
        let st = mgr.dev_branch_status(&repo, EVOLVE_DEV_BRANCH).unwrap();
        assert!(st.exists);
        assert_eq!(st.dev_branch, EVOLVE_DEV_BRANCH);
        assert_eq!(st.base_branch, "main");
        assert!(st.ahead_count >= 2, "ahead_count={}", st.ahead_count);
        assert_eq!(st.main_dirty_files, 2);
        assert!(st.changed_files.contains(&"alpha.rs".to_owned()));
        assert!(st.changed_files.contains(&"beta.rs".to_owned()));
        let diffs = mgr.dev_branch_diff(&repo, EVOLVE_DEV_BRANCH).unwrap();
        assert_eq!(diffs.len(), 2);

        // 4. Human cleans up main WIP and promotes `astmora/evolve-dev` into `main`!
        let _ = fs::remove_file(repo.join("wip_untracked.txt"));
        let checkout_ok = Command::new("git")
            .args(["checkout", "--", "main.rs"])
            .current_dir(&repo)
            .status()
            .unwrap();
        assert!(checkout_ok.success());

        let promoted = mgr
            .merge_dev_branch_to_main(&repo, EVOLVE_DEV_BRANCH, false)
            .unwrap();
        assert!(promoted.changed_files.contains(&"alpha.rs".to_owned()));
        assert!(promoted.changed_files.contains(&"beta.rs".to_owned()));
        assert!(repo.join("alpha.rs").is_file());
        assert!(repo.join("beta.rs").is_file());

        // After promotion, `astmora/evolve-dev` is aligned with `main` (ahead_count == 0).
        let st_after = mgr.dev_branch_status(&repo, EVOLVE_DEV_BRANCH).unwrap();
        assert_eq!(st_after.ahead_count, 0);
    }

    #[test]
    fn scan_sibling_drafts_ignores_terminal_records_and_prunes_old_terminal_history() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        let data = dir.path().join("data");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        let mgr = WorktreeManager::new(&data);
        let active_a = mgr.create(&repo, "hub", "fork-live-a", "live a").unwrap();
        let active_b = mgr.create(&repo, "hub", "fork-live-b", "live b").unwrap();
        let discarded = mgr.create(&repo, "hub", "fork-dead", "dead").unwrap();
        fs::write(discarded.path.join("tmp.txt"), "x\n").unwrap();
        mgr.discard("fork-dead", true).unwrap();

        let drafts = mgr.scan_sibling_worktree_drafts(&active_a.session_id);
        assert_eq!(drafts.len(), 1, "only live sibling should surface: {drafts:?}");
        assert!(drafts[0].contains(&active_b.id));
        assert!(!drafts[0].contains("fork-dead"));

        // Verify terminal record pruning preserves all Active/ReadyForReview entries and caps
        // Discarded/Merged/MergedToDev history to the newest `max_terminal`.
        let mut synthetic = Vec::new();
        let base_ts = Utc::now();
        synthetic.push(active_a.clone());
        for i in 0..30i64 {
            let mut rec = active_b.clone();
            rec.id = format!("fork-old-{i:02}");
            rec.session_id = rec.id.clone();
            rec.status = WorktreeStatus::Discarded;
            rec.updated_at = base_ts + chrono::Duration::seconds(i);
            synthetic.push(rec);
        }
        let pruned = prune_terminal_worktree_records(&synthetic, 20);
        assert_eq!(pruned.len(), 21);
        assert!(pruned.iter().any(|r| r.id == active_a.id));
        assert!(!pruned.iter().any(|r| r.id == "fork-old-00"));
        assert!(pruned.iter().any(|r| r.id == "fork-old-29"));
    }

    fn git_in(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn git_ok(dir: &Path, args: &[&str]) -> bool {
        Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .is_ok_and(|o| o.status.success())
    }

    #[test]
    fn merge_into_dev_branch_blocks_baseline_mismatch_before_merge() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        let data = dir.path().join("data");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        // `dev` diverges from `main` by 30 untouched files.
        git_in(&repo, &["checkout", "-q", "-b", "dev"]);
        for i in 0..30 {
            fs::write(
                repo.join(format!("dev_only_{i}.rs")),
                format!("pub const V: i32 = {i};\n"),
            )
            .unwrap();
        }
        git_in(&repo, &["add", "."]);
        git_in(&repo, &["commit", "-q", "-m", "dev divergence"]);
        let dev_head = git_in(&repo, &["rev-parse", "dev"]);
        git_in(&repo, &["checkout", "-q", "main"]);

        let mgr = WorktreeManager::new(&data);
        // Worktree branched off `main` (base_branch = "main") touching a single file.
        let wt = mgr
            .create(&repo, "proj-astmora", "wt-mismatch", "fix one file")
            .unwrap();
        assert_eq!(wt.base_branch, "main");
        fs::write(wt.path.join("fix.rs"), "pub fn fixed() {}\n").unwrap();

        let err = mgr
            .merge_into_dev_branch("wt-mismatch", "dev", None)
            .unwrap_err();
        assert!(err.contains("基线疑似错配"), "err={err}");
        assert!(err.contains("merge-base"), "err={err}");
        assert!(err.contains("30"), "err={err}");
        assert!(err.contains("cherry-pick"), "err={err}");

        // No merge happened at all: dev HEAD unchanged, no dev worktree, worktree intact.
        assert_eq!(git_in(&repo, &["rev-parse", "dev"]), dev_head);
        assert!(!repo
            .join(WORKTREE_SUBDIR)
            .join(EVOLVE_DEV_WORKTREE_DIR)
            .exists());
        assert!(wt.path.is_dir());
        assert_eq!(mgr.get("wt-mismatch").unwrap().status, WorktreeStatus::Active);
    }

    #[test]
    fn merge_into_dev_branch_annotates_unrelated_conflict_and_aborts() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        let data = dir.path().join("data");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        // dev edits main.rs relative to the shared base...
        git_in(&repo, &["checkout", "-q", "-b", "dev"]);
        fs::write(repo.join("main.rs"), "fn main() { println!(\"dev\"); }\n").unwrap();
        git_in(&repo, &["add", "main.rs"]);
        git_in(&repo, &["commit", "-q", "-m", "dev edit main.rs"]);
        let dev_head = git_in(&repo, &["rev-parse", "dev"]);
        // ...and main edits the same line, so a main-based worktree conflicts on main.rs.
        git_in(&repo, &["checkout", "-q", "main"]);
        fs::write(repo.join("main.rs"), "fn main() { println!(\"main\"); }\n").unwrap();
        git_in(&repo, &["add", "main.rs"]);
        git_in(&repo, &["commit", "-q", "-m", "main edit main.rs"]);

        let mgr = WorktreeManager::new(&data);
        let wt = mgr
            .create(&repo, "proj-astmora", "wt-unrelated", "add beta")
            .unwrap();
        fs::write(wt.path.join("beta.rs"), "pub fn beta() {}\n").unwrap();

        let err = mgr
            .merge_into_dev_branch("wt-unrelated", "dev", None)
            .unwrap_err();
        assert!(err.contains("无交集"), "err={err}");
        assert!(err.contains("禁止手工解冲突"), "err={err}");
        assert!(err.contains("main.rs"), "err={err}");
        assert!(err.contains("beta.rs"), "err={err}");

        // Conflict was still auto-aborted: dev HEAD unchanged, dev worktree clean, no MERGE_HEAD.
        assert_eq!(git_in(&repo, &["rev-parse", "dev"]), dev_head);
        let dev_wt = repo.join(WORKTREE_SUBDIR).join(EVOLVE_DEV_WORKTREE_DIR);
        assert!(dev_wt.is_dir());
        assert!(git_in(&dev_wt, &["status", "--porcelain"]).is_empty());
        assert!(!git_ok(&dev_wt, &["rev-parse", "--verify", "MERGE_HEAD"]));
        // main checkout untouched.
        assert!(fs::read_to_string(repo.join("main.rs"))
            .unwrap()
            .contains("main"));
    }

    #[test]
    fn merge_into_dev_branch_fails_closed_when_baseline_probe_errors() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        let data = dir.path().join("data");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        git_in(&repo, &["branch", "dev", "main"]);

        let mgr = WorktreeManager::new(&data);
        let wt = mgr
            .create(&repo, "proj-astmora", "wt-probe", "probe error")
            .unwrap();
        fs::write(wt.path.join("probe.rs"), "pub fn probe() {}\n").unwrap();

        // Corrupt the recorded base_commit so the read-only probe fails → must fail closed.
        let head_sha = git_in(&repo, &["rev-parse", "HEAD"]);
        let idx = data.join("worktrees.json");
        let txt = fs::read_to_string(&idx).unwrap();
        assert!(txt.contains(&head_sha), "index should carry base_commit");
        fs::write(
            &idx,
            txt.replace(&head_sha, "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef"),
        )
        .unwrap();
        let mgr = WorktreeManager::new(&data);

        let err = mgr
            .merge_into_dev_branch("wt-probe", "dev", None)
            .unwrap_err();
        // Fail-closed: an unresolvable base_commit must surface as Err (either from an earlier
        // git probe or from the baseline pre-check) and must never reach the merge step.
        assert!(
            err.contains("基线校验未能完成") || err.contains("bad object"),
            "err={err}"
        );
        assert!(wt.path.is_dir());
        // dev was not touched and no merge happened.
        assert!(!repo
            .join(WORKTREE_SUBDIR)
            .join(EVOLVE_DEV_WORKTREE_DIR)
            .exists());
    }

    #[test]
    fn conflict_correlation_note_marks_unrelated_and_related_conflicts() {
        let conflicted = vec!["src/a.rs".to_owned(), "src/b.rs".to_owned()];

        let unrelated = conflict_correlation_note(&conflicted, &["src/c.rs".to_owned()]);
        assert!(unrelated.contains("无交集"), "{unrelated}");
        assert!(unrelated.contains("禁止手工解冲突"), "{unrelated}");
        assert!(unrelated.contains("src/a.rs"), "{unrelated}");
        assert!(unrelated.contains("src/c.rs"), "{unrelated}");

        let related = conflict_correlation_note(&conflicted, &["./src/a.rs".to_owned()]);
        assert!(related.contains("相关冲突文件"), "{related}");
        assert!(related.contains("src/a.rs"), "{related}");
        assert!(!related.contains("禁止手工解冲突"), "{related}");
    }

    #[test]
    fn merge_into_dev_branch_clean_merge_still_succeeds() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("repo");
        let data = dir.path().join("data");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        // dev starts at the same commit as main (small/zero divergence → pre-check passes).
        git_in(&repo, &["branch", "dev", "main"]);

        let mgr = WorktreeManager::new(&data);
        let wt = mgr
            .create(&repo, "proj-astmora", "wt-clean", "add gamma")
            .unwrap();
        fs::write(wt.path.join("gamma.rs"), "pub fn gamma() {}\n").unwrap();

        let merged = mgr
            .merge_into_dev_branch("wt-clean", "dev", Some("LGTM"))
            .unwrap();
        assert_eq!(merged.branch, "dev");
        assert_eq!(merged.changed_files, vec!["gamma.rs".to_owned()]);
        assert!(!wt.path.exists(), "temporary worktree must be cleaned up");
        assert!(repo
            .join(WORKTREE_SUBDIR)
            .join(EVOLVE_DEV_WORKTREE_DIR)
            .join("gamma.rs")
            .is_file());
        // main untouched.
        assert!(!repo.join("gamma.rs").exists());
    }
}

fn prune_terminal_worktree_records(
    records: &[WorktreeRecord],
    max_terminal: usize,
) -> Vec<WorktreeRecord> {
    let mut terminal_indices: Vec<(usize, DateTime<Utc>)> = records
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            matches!(
                r.status,
                WorktreeStatus::Discarded | WorktreeStatus::Merged | WorktreeStatus::MergedToDev
            )
        })
        .map(|(idx, r)| (idx, r.updated_at))
        .collect();
    if terminal_indices.len() <= max_terminal {
        return records.to_vec();
    }
    terminal_indices.sort_by_key(|(_, ts)| *ts);
    let drop_count = terminal_indices.len() - max_terminal;
    let drop_set: std::collections::HashSet<usize> = terminal_indices
        .into_iter()
        .take(drop_count)
        .map(|(idx, _)| idx)
        .collect();
    records
        .iter()
        .enumerate()
        .filter(|(idx, _)| !drop_set.contains(idx))
        .map(|(_, r)| r.clone())
        .collect()
}
