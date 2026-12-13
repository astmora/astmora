use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::{atomic_write_bytes, atomic_write_json, DomainError};

const MAX_CHECKPOINTS_PER_SESSION: usize = 25;
const MAX_SNAPSHOT_FILE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileSnapshot {
    pub path: PathBuf,
    pub display_path: String,
    #[serde(default, with = "opt_base64")]
    pub before_bytes: Option<Vec<u8>>,
    /// True when the file existed before the snapshot (e.g. >2MB or git-tracked), so fallback
    /// rollback without byte contents must preserve the file instead of deleting it.
    #[serde(default)]
    pub preserve_if_unreadable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TurnCheckpoint {
    pub id: String,
    pub agent_id: String,
    pub session_id: String,
    pub engine: String,
    pub user_prompt: String,
    #[serde(default)]
    pub pre_turn_max_seq: i64,
    pub created_at: DateTime<Utc>,
    pub files: Vec<FileSnapshot>,
    /// Git repo root + Shadow Tree SHAs (isolated `GIT_INDEX_FILE` + `git write-tree`)
    /// enabling lossless capture of bash/ACP edits and exact Turn-by-Turn `/diff`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_root: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_tree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_tree: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CheckpointSummary {
    pub id: String,
    pub engine: String,
    pub user_prompt: String,
    pub pre_turn_max_seq: i64,
    pub created_at: DateTime<Utc>,
    pub file_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_tree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_tree: Option<String>,
}

impl From<&TurnCheckpoint> for CheckpointSummary {
    fn from(cp: &TurnCheckpoint) -> Self {
        Self {
            id: cp.id.clone(),
            engine: cp.engine.clone(),
            user_prompt: cp.user_prompt.clone(),
            pre_turn_max_seq: cp.pre_turn_max_seq,
            created_at: cp.created_at,
            file_paths: cp.files.iter().map(|f| f.display_path.clone()).collect(),
            before_tree: cp.before_tree.clone(),
            after_tree: cp.after_tree.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct RewindReport {
    pub checkpoint_id: String,
    pub rolled_back_checkpoints: usize,
    pub restored_files: Vec<String>,
    pub deleted_files: Vec<String>,
    pub pre_turn_max_seq: i64,
    pub chat_rewound: bool,
    #[serde(default)]
    pub undo_available: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RewindUndoSnapshot {
    pub rewound_checkpoint_id: String,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_root: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_rewind_tree: Option<String>,
    pub files: Vec<FileSnapshot>,
    pub popped_checkpoints: Vec<TurnCheckpoint>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RewindUndoSummary {
    pub rewound_checkpoint_id: String,
    pub created_at: DateTime<Utc>,
    pub checkpoint_count: usize,
    pub file_count: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct UndoRewindReport {
    pub rewound_checkpoint_id: String,
    pub restored_checkpoints: usize,
    pub restored_files: Vec<String>,
    pub deleted_files: Vec<String>,
}

#[derive(Default)]
struct ActiveTurnCapture {
    engine: String,
    user_prompt: String,
    pre_turn_max_seq: i64,
    workspace_root: PathBuf,
    /// First pre-turn state recorded for each canonical path touched during this turn.
    files: Vec<FileSnapshot>,
    recorded_paths: HashSet<PathBuf>,
    /// Pre-turn dirty git working-tree snapshots (used for ACP turns that edit files externally).
    git_root: Option<PathBuf>,
    before_tree: Option<String>,
    pre_dirty: HashMap<PathBuf, Option<Vec<u8>>>,
    pre_untracked: HashSet<PathBuf>,
}

type SessionKey = (String, String);

/// Per-session file checkpoint store enabling `/rewind` for BOTH API (`write`/`edit`, including
/// child Fork edits) and external ACP turns (via fast git working-tree diffing).
#[derive(Clone)]
pub struct CheckpointStore {
    root_dir: PathBuf,
    active: Arc<Mutex<HashMap<SessionKey, ActiveTurnCapture>>>,
    store_lock: Arc<Mutex<()>>,
}

impl CheckpointStore {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            root_dir: data_dir.into().join("checkpoints"),
            active: Arc::new(Mutex::new(HashMap::new())),
            store_lock: Arc::new(Mutex::new(())),
        }
    }

    fn file_path(&self, agent_id: &str, session_id: &str) -> PathBuf {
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
        let safe_sid: String = session_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.root_dir
            .join(safe_agent)
            .join(format!("{safe_sid}.json"))
    }

    fn undo_file_path(&self, agent_id: &str, session_id: &str) -> PathBuf {
        self.file_path(agent_id, session_id)
            .with_extension("rewind_undo.json")
    }

    /// Begin capturing file mutations for an upcoming user turn.
    #[allow(clippy::too_many_arguments)]
    pub fn begin_turn(
        &self,
        agent_id: &str,
        session_id: &str,
        engine: &str,
        user_prompt: &str,
        pre_turn_max_seq: i64,
        workspace_root: &Path,
        capture_git_baseline: bool,
    ) {
        let mut capture = ActiveTurnCapture {
            engine: engine.to_owned(),
            user_prompt: truncate_prompt(user_prompt, 120),
            pre_turn_max_seq,
            workspace_root: workspace_root.to_path_buf(),
            files: Vec::new(),
            recorded_paths: HashSet::new(),
            git_root: None,
            before_tree: None,
            pre_dirty: HashMap::new(),
            pre_untracked: HashSet::new(),
        };

        if let Some(git_root) = detect_git_root(workspace_root) {
            if super::git::is_safe_git_root(&git_root) {
                let scratch = self.root_dir.join("_shadow_tmp");
                if let Ok(tree) = super::git::capture_shadow_tree(&git_root, &scratch) {
                    capture.before_tree = Some(tree);
                }
            }
            if capture_git_baseline {
                let (dirty, untracked) = scan_git_status(&git_root);
                for rel in dirty {
                    let abs = git_root.join(&rel);
                    let bytes = read_capped_bytes(&abs);
                    capture.pre_dirty.insert(rel, bytes);
                }
                capture.pre_untracked = untracked;
            }
            capture.git_root = Some(git_root);
        }

        let mut guard = self
            .active
            .lock()
            .expect("checkpoint active mutex poisoned");
        guard.insert((agent_id.to_owned(), session_id.to_owned()), capture);
    }

    /// Record the pre-mutation bytes of a file right before `write` or `edit`.
    /// Checks `(agent_id, session_id)` first, falling back to `(agent_id, parent_session_id)` so
    /// file changes made inside child Fork windows roll up cleanly into the parent turn checkpoint!
    pub fn record_before_write(
        &self,
        agent_id: &str,
        session_id: &str,
        parent_session_id: Option<&str>,
        target_path: &Path,
    ) {
        let mut guard = self
            .active
            .lock()
            .expect("checkpoint active mutex poisoned");
        let capture = if guard.contains_key(&(agent_id.to_owned(), session_id.to_owned())) {
            guard.get_mut(&(agent_id.to_owned(), session_id.to_owned()))
        } else if let Some(parent_sid) = parent_session_id {
            guard.get_mut(&(agent_id.to_owned(), parent_sid.to_owned()))
        } else {
            None
        };
        let Some(cap) = capture else {
            return;
        };

        let norm = normalize_abs_path(target_path);
        if !cap.recorded_paths.insert(norm.clone()) {
            return;
        }
        let before_bytes = if norm.exists() {
            match read_capped_bytes(&norm) {
                Some(b) => Some(b),
                None => return, // Skip oversized binary files (>2MB) safely
            }
        } else {
            None
        };
        let display_path = display_rel_path(&norm, &cap.workspace_root);
        cap.files.push(FileSnapshot {
            path: norm,
            display_path,
            before_bytes,
            preserve_if_unreadable: false,
        });
    }

    /// Finish the active turn capture, optionally diffing git working tree for external ACP edits,
    /// and persist the checkpoint if at least one file changed.
    pub fn finish_turn(&self, agent_id: &str, session_id: &str) -> Option<CheckpointSummary> {
        let mut cap = {
            let mut guard = self
                .active
                .lock()
                .expect("checkpoint active mutex poisoned");
            guard.remove(&(agent_id.to_owned(), session_id.to_owned()))?
        };

        let mut after_tree: Option<String> = None;
        if let Some(ref git_root) = cap.git_root {
            if let Some(ref before_sha) = cap.before_tree {
                let scratch = self.root_dir.join("_shadow_tmp");
                if let Ok(after_sha) = super::git::capture_shadow_tree(git_root, &scratch) {
                    if after_sha != *before_sha {
                        for rel in super::git::changed_paths_between_trees(
                            git_root, before_sha, &after_sha,
                        ) {
                            let abs = normalize_abs_path(&git_root.join(&rel));
                            if cap.recorded_paths.insert(abs.clone()) {
                                let display_path = display_rel_path(&abs, &cap.workspace_root);
                                let before_bytes = git_show_tree_bytes(git_root, before_sha, &rel);
                                let preserve_if_unreadable = before_bytes.is_none()
                                    && git_tree_has_path(git_root, before_sha, &rel);
                                cap.files.push(FileSnapshot {
                                    path: abs,
                                    display_path,
                                    before_bytes,
                                    preserve_if_unreadable,
                                });
                            }
                        }
                        after_tree = Some(after_sha);
                    }
                }
            }

            if !cap.pre_dirty.is_empty()
                || !cap.pre_untracked.is_empty()
                || cap.before_tree.is_none()
            {
                let (post_dirty, post_untracked) = scan_git_status(git_root);

                // 1. Newly created untracked files during this turn -> before_bytes = None
                for rel in post_untracked {
                    if cap.pre_untracked.contains(&rel) {
                        continue;
                    }
                    let abs = normalize_abs_path(&git_root.join(&rel));
                    if !cap.recorded_paths.insert(abs.clone()) {
                        continue;
                    }
                    let display_path = display_rel_path(&abs, &cap.workspace_root);
                    cap.files.push(FileSnapshot {
                        path: abs,
                        display_path,
                        before_bytes: None,
                        preserve_if_unreadable: false,
                    });
                }

                // 2. Tracked files modified/deleted during this turn
                for rel in post_dirty {
                    let abs = normalize_abs_path(&git_root.join(&rel));
                    if cap.recorded_paths.contains(&abs) {
                        continue;
                    }
                    let after_bytes = if abs.exists() {
                        read_capped_bytes(&abs)
                    } else {
                        None
                    };
                    let before_bytes = if let Some(prev) = cap.pre_dirty.get(&rel) {
                        if prev == &after_bytes {
                            continue;
                        }
                        prev.clone()
                    } else {
                        git_show_head_bytes(git_root, &rel)
                    };
                    let Some(before) = before_bytes else {
                        continue;
                    };
                    cap.recorded_paths.insert(abs.clone());
                    let display_path = display_rel_path(&abs, &cap.workspace_root);
                    cap.files.push(FileSnapshot {
                        path: abs,
                        display_path,
                        before_bytes: Some(before),
                        preserve_if_unreadable: false,
                    });
                }
            }
        }

        if cap.files.is_empty() && after_tree.is_none() {
            return None;
        }

        let checkpoint = TurnCheckpoint {
            id: format!("cp-{}", &Uuid::new_v4().simple().to_string()[..8]),
            agent_id: agent_id.to_owned(),
            session_id: session_id.to_owned(),
            engine: cap.engine,
            user_prompt: cap.user_prompt,
            pre_turn_max_seq: cap.pre_turn_max_seq,
            created_at: Utc::now(),
            files: cap.files,
            git_root: cap.git_root,
            before_tree: cap.before_tree,
            after_tree,
        };
        let summary = CheckpointSummary::from(&checkpoint);

        let _lock = self
            .store_lock
            .lock()
            .expect("checkpoint store lock poisoned");
        let mut list = self.load_unlocked(agent_id, session_id);
        list.push(checkpoint);
        if list.len() > MAX_CHECKPOINTS_PER_SESSION {
            let excess = list.len() - MAX_CHECKPOINTS_PER_SESSION;
            list.drain(0..excess);
        }
        let _ = self.save_unlocked(agent_id, session_id, &list);
        let undo_path = self.undo_file_path(agent_id, session_id);
        if undo_path.exists() {
            let _ = std::fs::remove_file(&undo_path);
        }
        Some(summary)
    }

    /// Discard an active capture without saving (e.g. if turn failed before doing work).
    pub fn cancel_turn(&self, agent_id: &str, session_id: &str) {
        let mut guard = self
            .active
            .lock()
            .expect("checkpoint active mutex poisoned");
        guard.remove(&(agent_id.to_owned(), session_id.to_owned()));
    }

    /// Return checkpoint summaries for `(agent_id, session_id)`, newest first.
    pub fn list(&self, agent_id: &str, session_id: &str) -> Vec<CheckpointSummary> {
        let _lock = self
            .store_lock
            .lock()
            .expect("checkpoint store lock poisoned");
        let list = self.load_unlocked(agent_id, session_id);
        list.iter().rev().map(CheckpointSummary::from).collect()
    }

    /// Roll back workspace files for all checkpoints from newest down to and including `checkpoint_id`.
    /// Passing `None` rolls back the most recent checkpoint.
    pub fn rewind(
        &self,
        agent_id: &str,
        session_id: &str,
        checkpoint_id: Option<&str>,
    ) -> Result<RewindReport, DomainError> {
        let _lock = self
            .store_lock
            .lock()
            .expect("checkpoint store lock poisoned");
        let mut list = self.load_unlocked(agent_id, session_id);
        if list.is_empty() {
            return Err(DomainError::InvalidInput(
                "当前会话暂无可回滚的文件修改快照".into(),
            ));
        }
        let target_idx = match checkpoint_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => list
                .iter()
                .position(|cp| cp.id == id)
                .ok_or_else(|| DomainError::InvalidInput(format!("未找到回滚快照 `{id}`")))?,
            None => list.len() - 1,
        };

        let target_id = list[target_idx].id.clone();
        let pre_turn_max_seq = list[target_idx].pre_turn_max_seq;
        let target_git_root = list[target_idx].git_root.clone();
        let target_before_tree = list[target_idx].before_tree.clone();
        let to_rollback: Vec<TurnCheckpoint> = list.drain(target_idx..).collect();
        let rolled_back_checkpoints = to_rollback.len();

        // Capture pre-rewind workspace state before touching disk so the user can undo the rewind.
        let scratch = self.root_dir.join("_shadow_tmp");
        let pre_rewind_tree = target_git_root
            .as_deref()
            .filter(|root| root.is_dir())
            .and_then(|git_root| super::git::capture_shadow_tree(git_root, &scratch).ok());
        let mut pre_rewind_files = Vec::new();
        let mut seen_undo_paths = HashSet::new();
        for cp in &to_rollback {
            for snap in &cp.files {
                if seen_undo_paths.insert(snap.path.clone()) {
                    let existed_now = snap.path.exists();
                    let before_bytes = read_capped_bytes(&snap.path);
                    let preserve_if_unreadable = existed_now && before_bytes.is_none();
                    pre_rewind_files.push(FileSnapshot {
                        path: snap.path.clone(),
                        display_path: snap.display_path.clone(),
                        before_bytes,
                        preserve_if_unreadable,
                    });
                }
            }
        }
        let undo_snapshot = RewindUndoSnapshot {
            rewound_checkpoint_id: target_id.clone(),
            created_at: Utc::now(),
            git_root: target_git_root.clone(),
            pre_rewind_tree,
            files: pre_rewind_files,
            popped_checkpoints: to_rollback.clone(),
        };
        let undo_available =
            atomic_write_json(&self.undo_file_path(agent_id, session_id), &undo_snapshot).is_ok();

        let mut restored_files = Vec::new();
        let mut deleted_files = Vec::new();
        let mut seen_restored = HashSet::new();
        let mut seen_deleted = HashSet::new();

        // Fast, lossless Shadow Git Tree restore when available (covers bash/cargo fmt/rm/ACP edits too!).
        let mut used_shadow_tree = false;
        if let (Some(git_root), Some(before_tree)) =
            (target_git_root.as_deref(), target_before_tree.as_deref())
        {
            if git_root.is_dir() {
                if let Ok((restored, deleted)) =
                    super::git::restore_shadow_tree(git_root, &scratch, before_tree)
                {
                    restored_files = restored;
                    deleted_files = deleted;
                    used_shadow_tree = true;
                }
            }
        }

        if !used_shadow_tree {
            // Fallback: apply per-file byte snapshots in reverse chronological order.
            for cp in to_rollback.into_iter().rev() {
                for snap in cp.files.into_iter().rev() {
                    match snap.before_bytes {
                        Some(bytes) => {
                            atomic_write_bytes(&snap.path, &bytes)?;
                            if seen_restored.insert(snap.display_path.clone()) {
                                restored_files.push(snap.display_path);
                            }
                        }
                        None => {
                            if !snap.preserve_if_unreadable {
                                if snap.path.exists() {
                                    let _ = std::fs::remove_file(&snap.path);
                                }
                                if seen_deleted.insert(snap.display_path.clone()) {
                                    deleted_files.push(snap.display_path);
                                }
                            }
                        }
                    }
                }
            }
        }

        let _ = self.save_unlocked(agent_id, session_id, &list);

        Ok(RewindReport {
            checkpoint_id: target_id,
            rolled_back_checkpoints,
            restored_files,
            deleted_files,
            pre_turn_max_seq,
            chat_rewound: false,
            undo_available,
        })
    }

    /// Return metadata for the reversible rewind backup if one exists for `(agent_id, session_id)`.
    pub fn rewind_undo_summary(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Option<RewindUndoSummary> {
        let _lock = self
            .store_lock
            .lock()
            .expect("checkpoint store lock poisoned");
        let path = self.undo_file_path(agent_id, session_id);
        let raw = std::fs::read_to_string(path).ok()?;
        let undo: RewindUndoSnapshot = serde_json::from_str(&raw).ok()?;
        let file_count = if !undo.files.is_empty() {
            undo.files.len()
        } else {
            undo.popped_checkpoints
                .iter()
                .flat_map(|cp| cp.files.iter().map(|f| f.display_path.as_str()))
                .collect::<HashSet<_>>()
                .len()
        };
        Some(RewindUndoSummary {
            rewound_checkpoint_id: undo.rewound_checkpoint_id,
            created_at: undo.created_at,
            checkpoint_count: undo.popped_checkpoints.len(),
            file_count,
        })
    }

    /// Restore workspace files and popped checkpoints from the most recent `rewind` backup.
    pub fn undo_last_rewind(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<UndoRewindReport, DomainError> {
        let _lock = self
            .store_lock
            .lock()
            .expect("checkpoint store lock poisoned");
        let undo_path = self.undo_file_path(agent_id, session_id);
        let raw = std::fs::read_to_string(&undo_path)
            .map_err(|_| DomainError::InvalidInput("当前会话没有可恢复的回滚备份".into()))?;
        let undo: RewindUndoSnapshot = serde_json::from_str(&raw).map_err(|e| {
            DomainError::InvalidInput(format!("回滚备份已损坏，无法恢复: {e}"))
        })?;

        let mut restored_files = Vec::new();
        let mut deleted_files = Vec::new();
        let mut seen_restored = HashSet::new();
        let mut seen_deleted = HashSet::new();

        let mut used_shadow_tree = false;
        if let (Some(git_root), Some(pre_rewind_tree)) =
            (undo.git_root.as_deref(), undo.pre_rewind_tree.as_deref())
        {
            if git_root.is_dir() {
                let scratch = self.root_dir.join("_shadow_tmp");
                if let Ok((restored, deleted)) =
                    super::git::restore_shadow_tree(git_root, &scratch, pre_rewind_tree)
                {
                    restored_files = restored;
                    deleted_files = deleted;
                    used_shadow_tree = true;
                }
            }
        }

        if !used_shadow_tree {
            for snap in &undo.files {
                match &snap.before_bytes {
                    Some(bytes) => {
                        atomic_write_bytes(&snap.path, bytes)?;
                        if seen_restored.insert(snap.display_path.clone()) {
                            restored_files.push(snap.display_path.clone());
                        }
                    }
                    None => {
                        if !snap.preserve_if_unreadable {
                            if snap.path.exists() {
                                let _ = std::fs::remove_file(&snap.path);
                            }
                            if seen_deleted.insert(snap.display_path.clone()) {
                                deleted_files.push(snap.display_path.clone());
                            }
                        }
                    }
                }
            }
        }

        let restored_checkpoints = undo.popped_checkpoints.len();
        let mut list = self.load_unlocked(agent_id, session_id);
        list.extend(undo.popped_checkpoints);
        if list.len() > MAX_CHECKPOINTS_PER_SESSION {
            let excess = list.len() - MAX_CHECKPOINTS_PER_SESSION;
            list.drain(0..excess);
        }
        self.save_unlocked(agent_id, session_id, &list)?;
        if undo_path.exists() {
            let _ = std::fs::remove_file(&undo_path);
        }

        Ok(UndoRewindReport {
            rewound_checkpoint_id: undo.rewound_checkpoint_id,
            restored_checkpoints,
            restored_files,
            deleted_files,
        })
    }

    /// Compute the exact Turn-by-Turn structured diff for a specific checkpoint (or the newest one).
    pub fn diff_checkpoint(
        &self,
        agent_id: &str,
        session_id: &str,
        checkpoint_id: Option<&str>,
    ) -> Result<(CheckpointSummary, Vec<super::git::DiffFile>), String> {
        let _lock = self
            .store_lock
            .lock()
            .expect("checkpoint store lock poisoned");
        let list = self.load_unlocked(agent_id, session_id);
        if list.is_empty() {
            return Err("当前会话暂无回合改动快照".into());
        }
        let cp = match checkpoint_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => list
                .iter()
                .find(|c| c.id == id)
                .ok_or_else(|| format!("未找到回合快照 `{id}`"))?,
            None => list.last().expect("non-empty"),
        };
        let summary = CheckpointSummary::from(cp);
        if let (Some(git_root), Some(before), Some(after)) = (
            cp.git_root.as_deref(),
            cp.before_tree.as_deref(),
            cp.after_tree.as_deref(),
        ) {
            let files = super::git::load_tree_diff(git_root, before, after)?;
            return Ok((summary, files));
        }
        Err("该回合快照缺少 Shadow Git Tree（非 Git 仓库或早期快照）".into())
    }

    fn load_unlocked(&self, agent_id: &str, session_id: &str) -> Vec<TurnCheckpoint> {
        let path = self.file_path(agent_id, session_id);
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    fn save_unlocked(
        &self,
        agent_id: &str,
        session_id: &str,
        list: &[TurnCheckpoint],
    ) -> Result<(), DomainError> {
        let path = self.file_path(agent_id, session_id);
        if list.is_empty() {
            if path.exists() {
                let _ = std::fs::remove_file(&path);
            }
            return Ok(());
        }
        atomic_write_json(&path, &list)
    }
}

fn truncate_prompt(raw: &str, max_chars: usize) -> String {
    let single = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= max_chars {
        single
    } else {
        let mut out: String = single.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn normalize_abs_path(path: &Path) -> PathBuf {
    if let Ok(canon) = path.canonicalize() {
        return canon;
    }
    if let Some(parent) = path.parent() {
        if let Ok(canon_parent) = parent.canonicalize() {
            if let Some(name) = path.file_name() {
                return canon_parent.join(name);
            }
        }
    }
    path.to_path_buf()
}

fn display_rel_path(abs: &Path, workspace_root: &Path) -> String {
    let ws = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    abs.strip_prefix(&ws).unwrap_or(abs).display().to_string()
}

fn read_capped_bytes(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_SNAPSHOT_FILE_BYTES as u64 {
        return None;
    }
    std::fs::read(path).ok()
}

fn detect_git_root(cwd: &Path) -> Option<PathBuf> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(cwd)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let root = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    if root.is_empty() {
        None
    } else {
        Some(PathBuf::from(root))
    }
}

fn scan_git_status(git_root: &Path) -> (Vec<PathBuf>, HashSet<PathBuf>) {
    let mut dirty = Vec::new();
    let mut untracked = HashSet::new();
    let Ok(out) = Command::new("git")
        .args(["status", "--porcelain=v1", "-z", "-uall"])
        .current_dir(git_root)
        .output()
    else {
        return (dirty, untracked);
    };
    if !out.status.success() {
        return (dirty, untracked);
    }

    let mut iter = out.stdout.split(|&b| b == 0);
    while let Some(entry) = iter.next() {
        if entry.len() < 4 {
            continue;
        }
        let x = entry[0] as char;
        let y = entry[1] as char;
        let Ok(rel_str) = std::str::from_utf8(&entry[3..]) else {
            continue;
        };
        let rel = PathBuf::from(rel_str);
        // For renames/copies (`R`/`C`), porcelain `-z` emits a second NUL-terminated original path.
        if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
            let _ = iter.next();
        }
        if x == '?' && y == '?' {
            untracked.insert(rel);
        } else {
            dirty.push(rel);
        }
    }
    (dirty, untracked)
}

fn git_show_head_bytes(git_root: &Path, rel: &Path) -> Option<Vec<u8>> {
    let spec = format!("HEAD:{}", rel.to_string_lossy());
    let out = Command::new("git")
        .args(["show", &spec])
        .current_dir(git_root)
        .output()
        .ok()?;
    if !out.status.success() || out.stdout.len() > MAX_SNAPSHOT_FILE_BYTES {
        return None;
    }
    Some(out.stdout)
}

fn git_show_tree_bytes(git_root: &Path, tree_sha: &str, rel: &str) -> Option<Vec<u8>> {
    if tree_sha.is_empty() || !tree_sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let spec = format!("{tree_sha}:{rel}");
    let out = Command::new("git")
        .args(["show", &spec])
        .current_dir(git_root)
        .output()
        .ok()?;
    if !out.status.success() || out.stdout.len() > MAX_SNAPSHOT_FILE_BYTES {
        return None;
    }
    Some(out.stdout)
}

fn git_tree_has_path(git_root: &Path, tree_sha: &str, rel: &str) -> bool {
    if tree_sha.is_empty() || !tree_sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let spec = format!("{tree_sha}:{rel}");
    Command::new("git")
        .args(["cat-file", "-e", &spec])
        .current_dir(git_root)
        .output()
        .is_ok_and(|o| o.status.success())
}

mod opt_base64 {
    use base64::Engine as _;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(val: &Option<Vec<u8>>, s: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match val {
            Some(bytes) => {
                let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
                s.serialize_some(&encoded)
            }
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(d: D) -> Result<Option<Vec<u8>>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let opt = Option::<String>::deserialize(d)?;
        match opt {
            Some(encoded) => base64::engine::general_purpose::STANDARD
                .decode(encoded.as_bytes())
                .map(Some)
                .map_err(serde::de::Error::custom),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn records_multi_turn_file_snapshots_and_rewinds_cleanly() {
        let tmp = tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let file_a = ws.join("a.txt");
        let file_b = ws.join("new_file.txt");
        std::fs::write(&file_a, "v0").unwrap();

        let store = CheckpointStore::new(tmp.path().join(".data"));

        // Turn 1: edits a.txt twice (v0 -> v1 -> v2) and creates new_file.txt
        store.begin_turn("hub", "main", "api", "turn 1 edit", 0, &ws, false);
        store.record_before_write("hub", "main", None, &file_a);
        std::fs::write(&file_a, "v1").unwrap();
        store.record_before_write("hub", "main", None, &file_a);
        std::fs::write(&file_a, "v2").unwrap();
        store.record_before_write("hub", "main", None, &file_b);
        std::fs::write(&file_b, "created").unwrap();
        let cp1 = store.finish_turn("hub", "main").expect("cp1");
        assert_eq!(cp1.file_paths.len(), 2);

        // Turn 2: child fork edits a.txt (v2 -> v3) rolling up into parent main checkpoint!
        store.begin_turn("hub", "main", "api", "turn 2 fork edit", 2, &ws, false);
        store.record_before_write("hub", "fork-1", Some("main"), &file_a);
        std::fs::write(&file_a, "v3").unwrap();
        let cp2 = store.finish_turn("hub", "main").expect("cp2");
        assert_eq!(store.list("hub", "main").len(), 2);

        // Rewind just turn 2 -> a.txt returns to v2, new_file.txt stays
        let r2 = store.rewind("hub", "main", Some(&cp2.id)).unwrap();
        assert_eq!(r2.rolled_back_checkpoints, 1);
        assert_eq!(std::fs::read_to_string(&file_a).unwrap(), "v2");
        assert!(file_b.exists());

        // Rewind turn 1 -> a.txt returns to v0, new_file.txt is deleted!
        let r1 = store.rewind("hub", "main", Some(&cp1.id)).unwrap();
        assert_eq!(r1.rolled_back_checkpoints, 1);
        assert_eq!(std::fs::read_to_string(&file_a).unwrap(), "v0");
        assert!(!file_b.exists());
        assert!(store.list("hub", "main").is_empty());
    }

    #[test]
    fn acp_git_diff_checkpoint_captures_and_rewinds_external_edits() {
        let tmp = tempdir().unwrap();
        let ws = tmp.path().join("repo");
        std::fs::create_dir_all(&ws).unwrap();
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&ws)
            .status()
            .unwrap();
        Command::new("git")
            .args(["config", "user.email", "t@t.local"])
            .current_dir(&ws)
            .status()
            .unwrap();
        Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(&ws)
            .status()
            .unwrap();
        let tracked = ws.join("lib.rs");
        std::fs::write(&tracked, "fn main() {}\n").unwrap();
        Command::new("git")
            .args(["add", "."])
            .current_dir(&ws)
            .status()
            .unwrap();
        Command::new("git")
            .args(["commit", "-q", "-m", "init"])
            .current_dir(&ws)
            .status()
            .unwrap();

        let store = CheckpointStore::new(tmp.path().join(".data"));
        store.begin_turn("hub", "main", "acp:codex", "refactor lib", 4, &ws, true);
        // External ACP process edits tracked file AND adds a brand new file
        std::fs::write(&tracked, "fn main() { println!(\"changed\"); }\n").unwrap();
        let added = ws.join("extra.rs");
        std::fs::write(&added, "pub const X: i32 = 1;\n").unwrap();
        let cp = store.finish_turn("hub", "main").expect("acp cp");
        assert_eq!(cp.file_paths.len(), 2);

        let report = store.rewind("hub", "main", Some(&cp.id)).unwrap();
        assert_eq!(report.restored_files.len(), 1);
        assert_eq!(report.deleted_files.len(), 1);
        assert_eq!(std::fs::read_to_string(&tracked).unwrap(), "fn main() {}\n");
        assert!(!added.exists());
    }

    #[test]
    fn shadow_git_tree_captures_bash_edits_produces_turn_diff_and_preserves_index() {
        let tmp = tempdir().unwrap();
        let ws = tmp.path().join("repo");
        std::fs::create_dir_all(&ws).unwrap();
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&ws)
            .status()
            .unwrap();
        Command::new("git")
            .args(["config", "user.email", "t@t.local"])
            .current_dir(&ws)
            .status()
            .unwrap();
        Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(&ws)
            .status()
            .unwrap();
        let tracked = ws.join("app.rs");
        let staged_only = ws.join("staged.txt");
        std::fs::write(&tracked, "fn run() -> i32 { 1 }\n").unwrap();
        std::fs::write(&staged_only, "v1\n").unwrap();
        Command::new("git")
            .args(["add", "."])
            .current_dir(&ws)
            .status()
            .unwrap();
        Command::new("git")
            .args(["commit", "-q", "-m", "init"])
            .current_dir(&ws)
            .status()
            .unwrap();

        // User already staged a change in `.git/index` before the turn starts.
        std::fs::write(&staged_only, "v2-staged\n").unwrap();
        Command::new("git")
            .args(["add", "staged.txt"])
            .current_dir(&ws)
            .status()
            .unwrap();

        let store = CheckpointStore::new(tmp.path().join(".data"));
        // Normal API turn (`capture_git_baseline = false`): shell/bash edits tracked file & creates untracked file
        // WITHOUT going through `record_before_write`!
        store.begin_turn("hub", "main", "api", "bash edit test", 1, &ws, false);
        std::fs::write(&tracked, "fn run() -> i32 { 42 }\n").unwrap();
        let created = ws.join("generated.txt");
        std::fs::write(&created, "hello shadow\n").unwrap();
        let cp = store.finish_turn("hub", "main").expect("shadow cp");
        assert!(cp.before_tree.is_some() && cp.after_tree.is_some());
        assert_eq!(cp.file_paths.len(), 2);

        // Exact Turn-by-Turn diff contains ONLY this turn's edits (not unrelated staged.txt).
        let (summary, diff_files) = store.diff_checkpoint("hub", "main", Some(&cp.id)).unwrap();
        assert_eq!(summary.id, cp.id);
        let paths: Vec<&str> = diff_files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&"app.rs"), "paths={paths:?}");
        assert!(paths.contains(&"generated.txt"), "paths={paths:?}");
        assert!(
            !paths.contains(&"staged.txt"),
            "unrelated file leaked: {paths:?}"
        );

        // Rewind restores app.rs, deletes generated.txt, and leaves user's staged.txt intact in index!
        let report = store.rewind("hub", "main", Some(&cp.id)).unwrap();
        assert_eq!(report.restored_files, vec!["app.rs".to_owned()]);
        assert_eq!(report.deleted_files, vec!["generated.txt".to_owned()]);
        assert_eq!(
            std::fs::read_to_string(&tracked).unwrap(),
            "fn run() -> i32 { 1 }\n"
        );
        assert!(!created.exists());
        let cached = Command::new("git")
            .args(["diff", "--cached", "--name-only"])
            .current_dir(&ws)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&cached.stdout).trim(), "staged.txt");
    }

    #[test]
    fn rewind_saves_undo_backup_and_undo_last_rewind_restores_non_git_files_and_checkpoints() {
        let tmp = tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let file_a = ws.join("a.txt");
        let file_b = ws.join("new_file.txt");
        std::fs::write(&file_a, "v0").unwrap();

        let store = CheckpointStore::new(tmp.path().join(".data"));
        assert!(store.rewind_undo_summary("hub", "main").is_none());

        store.begin_turn("hub", "main", "api", "edit and add", 0, &ws, false);
        store.record_before_write("hub", "main", None, &file_a);
        std::fs::write(&file_a, "v1").unwrap();
        store.record_before_write("hub", "main", None, &file_b);
        std::fs::write(&file_b, "created").unwrap();
        let cp = store.finish_turn("hub", "main").expect("cp");

        let report = store.rewind("hub", "main", Some(&cp.id)).unwrap();
        assert!(report.undo_available);
        assert_eq!(std::fs::read_to_string(&file_a).unwrap(), "v0");
        assert!(!file_b.exists());
        assert!(store.list("hub", "main").is_empty());

        let summary = store
            .rewind_undo_summary("hub", "main")
            .expect("undo summary should be present");
        assert_eq!(summary.rewound_checkpoint_id, cp.id);
        assert_eq!(summary.checkpoint_count, 1);
        assert_eq!(summary.file_count, 2);

        let undo_report = store.undo_last_rewind("hub", "main").unwrap();
        assert_eq!(undo_report.rewound_checkpoint_id, cp.id);
        assert_eq!(undo_report.restored_checkpoints, 1);
        assert_eq!(std::fs::read_to_string(&file_a).unwrap(), "v1");
        assert_eq!(std::fs::read_to_string(&file_b).unwrap(), "created");
        assert_eq!(store.list("hub", "main").len(), 1);
        assert!(store.rewind_undo_summary("hub", "main").is_none());
        assert!(store.undo_last_rewind("hub", "main").is_err());
    }

    #[test]
    fn shadow_git_tree_rewind_can_be_undone_losslessly_and_clears_on_new_turn() {
        let tmp = tempdir().unwrap();
        let ws = tmp.path().join("repo");
        std::fs::create_dir_all(&ws).unwrap();
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&ws)
            .status()
            .unwrap();
        Command::new("git")
            .args(["config", "user.email", "t@t.local"])
            .current_dir(&ws)
            .status()
            .unwrap();
        Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(&ws)
            .status()
            .unwrap();
        let tracked = ws.join("app.rs");
        let staged_only = ws.join("staged.txt");
        std::fs::write(&tracked, "fn run() -> i32 { 1 }\n").unwrap();
        std::fs::write(&staged_only, "v1\n").unwrap();
        Command::new("git")
            .args(["add", "."])
            .current_dir(&ws)
            .status()
            .unwrap();
        Command::new("git")
            .args(["commit", "-q", "-m", "init"])
            .current_dir(&ws)
            .status()
            .unwrap();

        std::fs::write(&staged_only, "v2-staged\n").unwrap();
        Command::new("git")
            .args(["add", "staged.txt"])
            .current_dir(&ws)
            .status()
            .unwrap();

        let store = CheckpointStore::new(tmp.path().join(".data"));
        store.begin_turn("hub", "main", "api", "bash edit", 1, &ws, false);
        std::fs::write(&tracked, "fn run() -> i32 { 99 }\n").unwrap();
        let generated = ws.join("gen.txt");
        std::fs::write(&generated, "generated\n").unwrap();
        let cp = store.finish_turn("hub", "main").expect("cp");

        let report = store.rewind("hub", "main", Some(&cp.id)).unwrap();
        assert!(report.undo_available);
        assert_eq!(
            std::fs::read_to_string(&tracked).unwrap(),
            "fn run() -> i32 { 1 }\n"
        );
        assert!(!generated.exists());

        let undo_report = store.undo_last_rewind("hub", "main").unwrap();
        assert_eq!(undo_report.restored_checkpoints, 1);
        assert_eq!(
            std::fs::read_to_string(&tracked).unwrap(),
            "fn run() -> i32 { 99 }\n"
        );
        assert_eq!(std::fs::read_to_string(&generated).unwrap(), "generated\n");
        let cached = Command::new("git")
            .args(["diff", "--cached", "--name-only"])
            .current_dir(&ws)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&cached.stdout).trim(), "staged.txt");

        // Rewind again, then save a new turn -> stale undo backup must be cleared automatically.
        let _ = store.rewind("hub", "main", Some(&cp.id)).unwrap();
        assert!(store.rewind_undo_summary("hub", "main").is_some());
        store.begin_turn("hub", "main", "api", "new turn", 2, &ws, false);
        std::fs::write(&tracked, "fn run() -> i32 { 2 }\n").unwrap();
        let _ = store.finish_turn("hub", "main").expect("new cp");
        assert!(store.rewind_undo_summary("hub", "main").is_none());
    }
}
