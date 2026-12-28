//! Non-destructive Session Tree (`/tree`) with optional Git Shadow Tree workspace snapshots.
//!
//! Combines Pi-style non-destructive conversation branching (branch from any earlier message
//! without losing the abandoned path, optionally carrying a concise summary of abandoned work
//! onto the new branch) with Astmora's Git Shadow Tree workspace snapshots so switching branches
//! can restore BOTH conversation history AND workspace code state cleanly.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    domain::{atomic_write_json, DomainError, HotSession, SessionEntry},
    llm::MessageRole,
};

const ROOT_BRANCH_ID: &str = "main";
const MAX_BRANCHES_PER_SESSION: usize = 32;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionBranchNode {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub fork_seq: i64,
    pub label: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub entries: Vec<SessionEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_root: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_tree_sha: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedSessionTree {
    active_branch_id: String,
    branches: Vec<SessionBranchNode>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BranchSummaryView {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub fork_seq: i64,
    pub label: String,
    pub is_active: bool,
    pub entry_count: usize,
    pub has_code_snapshot: bool,
    pub last_user_preview: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BranchMutationResult {
    pub active_branch_id: String,
    pub previous_branch_id: String,
    pub branch: BranchSummaryView,
    pub entries: Vec<SessionEntry>,
    pub summary: Option<String>,
    pub files_restored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abandoned_summary: Option<String>,
}

/// Persistent non-destructive Session Tree store backed by atomic JSON files under
/// `<data_dir>/session-trees/<agent_id>/<session_id>.json`.
#[derive(Clone)]
pub struct SessionTreeStore {
    root_dir: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl SessionTreeStore {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            root_dir: data_dir.into().join("session-trees"),
            lock: Arc::new(Mutex::new(())),
        }
    }

    fn tree_path(&self, agent_id: &str, session_id: &str) -> PathBuf {
        let safe_agent = sanitize_path_segment(agent_id);
        let safe_session = sanitize_path_segment(session_id);
        self.root_dir
            .join(safe_agent)
            .join(format!("{safe_session}.json"))
    }

    fn load_tree(&self, agent_id: &str, session_id: &str) -> Option<PersistedSessionTree> {
        let path = self.tree_path(agent_id, session_id);
        let raw = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&raw).ok()
    }

    fn save_tree(
        &self,
        agent_id: &str,
        session_id: &str,
        tree: &PersistedSessionTree,
    ) -> Result<(), DomainError> {
        let path = self.tree_path(agent_id, session_id);
        atomic_write_json(&path, tree)
    }

    /// List all branches for `(agent_id, session_id)` including live active session metadata.
    pub fn list_branches(
        &self,
        agent_id: &str,
        session_id: &str,
        live_session: &HotSession,
    ) -> Vec<BranchSummaryView> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let Some(mut tree) = self.load_tree(agent_id, session_id) else {
            return vec![BranchSummaryView {
                id: ROOT_BRANCH_ID.to_owned(),
                parent_id: None,
                fork_seq: 0,
                label: "main".to_owned(),
                is_active: true,
                entry_count: live_session.entries.len(),
                has_code_snapshot: false,
                last_user_preview: extract_last_user_preview(&live_session.entries),
                updated_at: live_session.updated_at,
            }];
        };

        // Sync live counts onto active branch view without writing disk.
        if let Some(active) = tree
            .branches
            .iter_mut()
            .find(|b| b.id == tree.active_branch_id)
        {
            active.entries = live_session.entries.clone();
            active.updated_at = live_session.updated_at;
        }

        tree.branches
            .iter()
            .map(|b| to_summary_view(b, &tree.active_branch_id))
            .collect()
    }

    /// Branch non-destructively from `fork_seq` (inclusive) on the current active branch:
    /// - Preserves the current branch untouched (including a Git Shadow Tree code snapshot).
    /// - Creates a new active branch containing entries `<= fork_seq`.
    /// - Optionally attaches a concise deterministic summary of the abandoned path's work
    ///   (files touched & key goals) so the new branch avoids repeating dead ends.
    #[allow(clippy::too_many_arguments)]
    pub fn branch_from(
        &self,
        agent_id: &str,
        session_id: &str,
        live_session: &HotSession,
        fork_seq: i64,
        label: Option<&str>,
        workspace_root: Option<&Path>,
        carry_abandoned_summary: bool,
    ) -> Result<BranchMutationResult, DomainError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let now = Utc::now();
        let (git_root, current_tree_sha) = workspace_root
            .and_then(capture_git_shadow_tree)
            .map(|(r, sha)| (Some(r), Some(sha)))
            .unwrap_or((None, None));

        let mut tree = self
            .load_tree(agent_id, session_id)
            .unwrap_or_else(|| PersistedSessionTree {
                active_branch_id: ROOT_BRANCH_ID.to_owned(),
                branches: vec![SessionBranchNode {
                    id: ROOT_BRANCH_ID.to_owned(),
                    parent_id: None,
                    fork_seq: 0,
                    label: "main".to_owned(),
                    created_at: live_session.created_at,
                    updated_at: now,
                    entries: live_session.entries.clone(),
                    summary: live_session.summary.clone(),
                    git_root: git_root.clone(),
                    git_tree_sha: current_tree_sha.clone(),
                }],
            });

        let prev_id = tree.active_branch_id.clone();
        // Save the live active branch losslessly before branching away.
        if let Some(active) = tree.branches.iter_mut().find(|b| b.id == prev_id) {
            active.entries = live_session.entries.clone();
            active.summary = live_session.summary.clone();
            active.updated_at = now;
            if git_root.is_some() {
                active.git_root = git_root.clone();
                active.git_tree_sha = current_tree_sha.clone();
            }
        }

        let kept: Vec<SessionEntry> = live_session
            .entries
            .iter()
            .filter(|e| e.seq <= fork_seq)
            .cloned()
            .collect();
        if kept.is_empty() && !live_session.entries.is_empty() && fork_seq > 0 {
            return Err(DomainError::InvalidInput(format!(
                "no session entries found with seq <= {fork_seq}"
            )));
        }
        let abandoned: Vec<&SessionEntry> = live_session
            .entries
            .iter()
            .filter(|e| e.seq > fork_seq)
            .collect();

        let abandoned_summary = if carry_abandoned_summary && !abandoned.is_empty() {
            build_abandoned_branch_summary(&prev_id, fork_seq, &abandoned)
        } else {
            None
        };

        let new_id = format!("br-{}", &Uuid::new_v4().simple().to_string()[..8]);
        let clean_label = label
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("branch@{fork_seq}"));

        let new_summary = match (&live_session.summary, &abandoned_summary) {
            (Some(base), Some(ab)) if !base.trim().is_empty() => {
                Some(format!("{}\n\n{ab}", base.trim()))
            }
            (_, Some(ab)) => Some(ab.clone()),
            (Some(base), None) => Some(base.clone()),
            (None, None) => None,
        };

        let new_branch = SessionBranchNode {
            id: new_id.clone(),
            parent_id: Some(prev_id.clone()),
            fork_seq,
            label: clean_label,
            created_at: now,
            updated_at: now,
            entries: kept.clone(),
            summary: new_summary.clone(),
            git_root,
            git_tree_sha: current_tree_sha,
        };

        tree.branches.push(new_branch.clone());
        // Keep tree bounded cleanly while never evicting active or root branches.
        while tree.branches.len() > MAX_BRANCHES_PER_SESSION {
            if let Some(evict_idx) = tree
                .branches
                .iter()
                .position(|b| b.id != ROOT_BRANCH_ID && b.id != new_id && b.id != prev_id)
            {
                tree.branches.remove(evict_idx);
            } else {
                break;
            }
        }
        tree.active_branch_id = new_id.clone();
        self.save_tree(agent_id, session_id, &tree)?;

        let view = to_summary_view(&new_branch, &new_id);
        Ok(BranchMutationResult {
            active_branch_id: new_id,
            previous_branch_id: prev_id,
            branch: view,
            entries: kept,
            summary: new_summary,
            files_restored: false,
            abandoned_summary,
        })
    }

    /// Switch back to any previously saved branch, saving the current active branch's entries &
    /// workspace shadow tree first, and optionally restoring the target branch's code snapshot.
    pub fn switch_branch(
        &self,
        agent_id: &str,
        session_id: &str,
        live_session: &HotSession,
        target_branch_id: &str,
        workspace_root: Option<&Path>,
        restore_files: bool,
    ) -> Result<BranchMutationResult, DomainError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut tree = self.load_tree(agent_id, session_id).ok_or_else(|| {
            DomainError::InvalidInput(format!(
                "no session tree branches exist yet for {agent_id}/{session_id}"
            ))
        })?;

        let target_id = target_branch_id.trim();
        if !tree.branches.iter().any(|b| b.id == target_id) {
            return Err(DomainError::InvalidInput(format!(
                "session tree branch `{target_id}` not found"
            )));
        }

        let now = Utc::now();
        let prev_id = tree.active_branch_id.clone();
        let (git_root, current_tree_sha) = workspace_root
            .and_then(capture_git_shadow_tree)
            .map(|(r, sha)| (Some(r), Some(sha)))
            .unwrap_or((None, None));

        if let Some(active) = tree.branches.iter_mut().find(|b| b.id == prev_id) {
            active.entries = live_session.entries.clone();
            active.summary = live_session.summary.clone();
            active.updated_at = now;
            if git_root.is_some() {
                active.git_root = git_root;
                active.git_tree_sha = current_tree_sha;
            }
        }

        let target = tree
            .branches
            .iter()
            .find(|b| b.id == target_id)
            .cloned()
            .ok_or_else(|| DomainError::InvalidInput(format!("branch `{target_id}` not found")))?;

        let mut files_restored = false;
        if restore_files {
            if let (Some(gr), Some(sha)) = (
                target.git_root.as_deref(),
                target.git_tree_sha.as_deref(),
            ) {
                files_restored = restore_git_shadow_tree(gr, sha).is_ok();
            }
        }

        tree.active_branch_id = target.id.clone();
        self.save_tree(agent_id, session_id, &tree)?;

        let view = to_summary_view(&target, &target.id);
        Ok(BranchMutationResult {
            active_branch_id: target.id,
            previous_branch_id: prev_id,
            branch: view,
            entries: target.entries,
            summary: target.summary,
            files_restored,
            abandoned_summary: None,
        })
    }
}

fn to_summary_view(node: &SessionBranchNode, active_id: &str) -> BranchSummaryView {
    BranchSummaryView {
        id: node.id.clone(),
        parent_id: node.parent_id.clone(),
        fork_seq: node.fork_seq,
        label: node.label.clone(),
        is_active: node.id == active_id,
        entry_count: node.entries.len(),
        has_code_snapshot: node.git_tree_sha.is_some(),
        last_user_preview: extract_last_user_preview(&node.entries),
        updated_at: node.updated_at,
    }
}

fn extract_last_user_preview(entries: &[SessionEntry]) -> String {
    entries
        .iter()
        .rev()
        .find(|e| e.role == MessageRole::User && !e.content.trim_start().starts_with("[System "))
        .map(|e| {
            let line = e.content.lines().next().unwrap_or("").trim();
            if line.chars().count() <= 80 {
                line.to_owned()
            } else {
                format!("{}...", line.chars().take(77).collect::<String>())
            }
        })
        .unwrap_or_default()
}

fn build_abandoned_branch_summary(
    prev_branch_id: &str,
    fork_seq: i64,
    abandoned: &[&SessionEntry],
) -> Option<String> {
    let mut touched_files: Vec<String> = Vec::new();
    let mut tool_counts: HashMap<String, usize> = HashMap::new();
    let mut last_assistant_line = String::new();

    for e in abandoned {
        if e.role == MessageRole::Tool {
            if let Some(name) = e.tool_name.as_deref() {
                *tool_counts.entry(name.to_owned()).or_insert(0) += 1;
            }
            if matches!(e.tool_name.as_deref(), Some("write" | "edit" | "apply_patch")) {
                if let Some(p) = e.tool_path.as_deref() {
                    if !touched_files.iter().any(|x| x == p) {
                        touched_files.push(p.to_owned());
                    }
                }
                for p in &e.tool_paths {
                    if !touched_files.iter().any(|x| x == p) {
                        touched_files.push(p.clone());
                    }
                }
            }
        } else if e.role == MessageRole::Assistant && !e.content.trim().is_empty() {
            if let Some(line) = e.content.lines().find(|l| !l.trim().is_empty()) {
                last_assistant_line = line.trim().chars().take(160).collect();
            }
        }
    }

    let mut lines = vec![format!(
        "<branch-summary source=\"{prev_branch_id}\" forked_at_seq=\"{fork_seq}\" abandoned_entries=\"{}\">",
        abandoned.len()
    )];
    if !touched_files.is_empty() {
        let shown: Vec<&str> = touched_files.iter().take(8).map(String::as_str).collect();
        lines.push(format!("- Touched files on abandoned branch: {}", shown.join(", ")));
    }
    if !tool_counts.is_empty() {
        let mut pairs: Vec<(String, usize)> = tool_counts.into_iter().collect();
        pairs.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let summary = pairs
            .into_iter()
            .take(5)
            .map(|(k, v)| format!("{k}×{v}"))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("- Tools used on abandoned branch: {summary}"));
    }
    if !last_assistant_line.is_empty() {
        lines.push(format!("- Last note: {last_assistant_line}"));
    }
    lines.push("</branch-summary>".to_owned());
    Some(lines.join("\n"))
}

fn sanitize_path_segment(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Capture an isolated Git Shadow Tree SHA (using a temporary `GIT_INDEX_FILE` so the user's real
/// `.git/index` and staging area are NEVER touched).
fn capture_git_shadow_tree(workspace_root: &Path) -> Option<(PathBuf, String)> {
    let root_out = Command::new("git")
        .args(["-C", &workspace_root.display().to_string(), "rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !root_out.status.success() {
        return None;
    }
    let git_root = PathBuf::from(String::from_utf8_lossy(&root_out.stdout).trim());
    if !git_root.is_dir() {
        return None;
    }

    let tmp_index = std::env::temp_dir().join(format!(
        "astmora-tree-idx-{}.idx",
        Uuid::new_v4().simple()
    ));
    let add_ok = Command::new("git")
        .args(["-C", &git_root.display().to_string(), "add", "-A"])
        .env("GIT_INDEX_FILE", &tmp_index)
        .status()
        .ok()
        .is_some_and(|s| s.success());
    if !add_ok {
        let _ = std::fs::remove_file(&tmp_index);
        return None;
    }
    let tree_out = Command::new("git")
        .args(["-C", &git_root.display().to_string(), "write-tree"])
        .env("GIT_INDEX_FILE", &tmp_index)
        .output()
        .ok();
    let _ = std::fs::remove_file(&tmp_index);
    let tree_out = tree_out?;
    if !tree_out.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&tree_out.stdout).trim().to_owned();
    if sha.len() >= 7 {
        Some((git_root, sha))
    } else {
        None
    }
}

/// Restore tracked/working files from a previously captured Git Shadow Tree SHA without mutating
/// `.git/HEAD` or the user's real `.git/index`.
fn restore_git_shadow_tree(git_root: &Path, tree_sha: &str) -> Result<(), String> {
    let tmp_index = std::env::temp_dir().join(format!(
        "astmora-tree-restore-{}.idx",
        Uuid::new_v4().simple()
    ));
    let read_ok = Command::new("git")
        .args(["-C", &git_root.display().to_string(), "read-tree", tree_sha])
        .env("GIT_INDEX_FILE", &tmp_index)
        .status()
        .map_err(|e| e.to_string())?
        .success();
    if !read_ok {
        let _ = std::fs::remove_file(&tmp_index);
        return Err(format!("git read-tree failed for {tree_sha}"));
    }
    let checkout_ok = Command::new("git")
        .args([
            "-C",
            &git_root.display().to_string(),
            "checkout-index",
            "-a",
            "-f",
        ])
        .env("GIT_INDEX_FILE", &tmp_index)
        .status()
        .map_err(|e| e.to_string())?
        .success();
    let _ = std::fs::remove_file(&tmp_index);
    if !checkout_ok {
        return Err(format!("git checkout-index failed for {tree_sha}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_entry(seq: i64, role: MessageRole, content: &str, tool_path: Option<&str>) -> SessionEntry {
        SessionEntry {
            seq,
            role,
            content: content.to_owned(),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: tool_path.map(|_| "edit".to_owned()),
            tool_path: tool_path.map(ToOwned::to_owned),
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: Utc::now(),
        }
    }

    #[test]
    fn session_tree_branches_preserves_history_carries_summary_and_restores_code() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        Command::new("git").args(["init", "-q"]).current_dir(&repo).status().unwrap();
        Command::new("git").args(["config", "user.email", "t@t.dev"]).current_dir(&repo).status().unwrap();
        Command::new("git").args(["config", "user.name", "t"]).current_dir(&repo).status().unwrap();
        std::fs::write(repo.join("app.txt"), "v1-main\n").unwrap();
        Command::new("git").args(["add", "-A"]).current_dir(&repo).status().unwrap();
        Command::new("git").args(["commit", "-q", "-m", "init"]).current_dir(&repo).status().unwrap();

        let store = SessionTreeStore::new(&data_dir);
        let mut sess = HotSession::new_main("coder");
        sess.entries = vec![
            mk_entry(1, MessageRole::User, "Implement parser", None),
            mk_entry(2, MessageRole::Assistant, "Working on approach A", None),
            mk_entry(3, MessageRole::Tool, "{\"ok\":true}", Some("app.txt")),
        ];

        // Mutate file on main branch before branching from seq 1
        std::fs::write(repo.join("app.txt"), "v2-approach-A\n").unwrap();
        let branched = store
            .branch_from(
                "coder",
                "main",
                &sess,
                1,
                Some("approach-B"),
                Some(&repo),
                true,
            )
            .expect("branch_from");
        assert_eq!(branched.entries.len(), 1);
        assert!(branched
            .abandoned_summary
            .as_deref()
            .unwrap_or("")
            .contains("app.txt"));

        // Work on branch B and mutate file differently
        sess.entries = branched.entries;
        sess.summary = branched.summary;
        sess.entries.push(mk_entry(4, MessageRole::Assistant, "Approach B works!", None));
        std::fs::write(repo.join("app.txt"), "v3-approach-B\n").unwrap();

        // Switch back to main branch with restore_files=true -> BOTH entries & file return to approach A!
        let back = store
            .switch_branch("coder", "main", &sess, "main", Some(&repo), true)
            .expect("switch back");
        assert_eq!(back.entries.len(), 3);
        assert!(back.files_restored);
        assert_eq!(std::fs::read_to_string(repo.join("app.txt")).unwrap(), "v2-approach-A\n");

        // Switch back to branch B -> restores approach B!
        sess.entries = back.entries;
        let to_b = store
            .switch_branch(
                "coder",
                "main",
                &sess,
                &branched.active_branch_id,
                Some(&repo),
                true,
            )
            .expect("switch to B");
        assert_eq!(to_b.entries.len(), 2);
        assert_eq!(std::fs::read_to_string(repo.join("app.txt")).unwrap(), "v3-approach-B\n");
    }
}
