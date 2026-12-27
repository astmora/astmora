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
const WORKTREE_INCLUDE_FILE: &str = ".worktreeinclude";
const MAX_INCLUDE_FILE_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeStatus {
    Active,
    ReadyForReview,
    Merged,
    Discarded,
}

impl WorktreeStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::ReadyForReview => "ready_for_review",
            Self::Merged => "merged",
            Self::Discarded => "discarded",
        }
    }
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
        let _ = atomic_write_json(&self.index_path(), &records);
    }

    /// Create an isolated Git worktree for a Fork sub-session.
    pub fn create(
        &self,
        cwd: &Path,
        agent_id: &str,
        session_id: &str,
        goal: &str,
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
        let base_branch = current_branch(&repo_root).unwrap_or_else(|| "HEAD".to_owned());
        let base_commit = rev_parse_head(&repo_root)?;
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
                    rec.changed_files = diffs.iter().map(|f| f.path.clone()).collect();
                    rec.additions = diffs.iter().map(|f| f.additions).sum();
                    rec.deletions = diffs.iter().map(|f| f.deletions).sum();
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

    /// Pure index reconciliation: one-line status lines for every OTHER tracked worktree that
    /// shares this session's repo root (no git subprocess, no side effects). Lets a fork's
    /// "zero findings" conclusion carry an honest "but N sibling worktrees are still in flight"
    /// caveat before anyone merges or reuses the repo.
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
            .filter(|r| r.session_id != needle && r.repo_root == repo_root)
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
    let out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(repo_root)
        .output()
        .map_err(|e| format!("git rev-parse HEAD: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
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
}
