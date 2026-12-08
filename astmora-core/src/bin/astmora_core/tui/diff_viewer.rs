//! Fullscreen Interactive Git Diff Review Workbench (`Ctrl+G` / `/diff`)
//! and Independent 4-Preset Read-Only `/review` Modal.
//!
//! Rich terminal diff viewer and read-only code review ergonomics:
//! - 4 live diff scopes: Working Tree (+ untracked), Staged, Turn-by-Turn Shadow Tree Checkpoint,
//!   and Parallel Fork Git Worktree.
//! - Left file tree + right numbered code diff (Unified & Side-by-Side `v` toggle).
//! - Hunk & file staging (`s`) and guarded discard (`x` × 2), plus Worktree squash-merge (`m`)
//!   and snapshot-protected discard (`D` × 2).
//! - Inline line-level code review comments (`c` to add, `d` to delete, `Ctrl+S` or `F` to pack
//!   all comments with `file:line + hunk + snippet` directly into an active Agent prompt).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::Local;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{
        Block, BorderType, Borders, Clear, HighlightSpacing, List, ListItem, ListState, Padding,
        Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
    },
    Frame,
};
use unicode_width::UnicodeWidthStr;

use astmora_core::runtime::{
    git::{
        self, DiffFile, DiffHunk, DiffLine, DiffLineKind, GitCommitSummary, GitFileKind,
        GitRepoStatus,
    },
    CheckpointSummary, Runtime, WorktreeRecord, WorktreeStatus,
};

use super::highlight::{compute_intraline_diff, highlight_diff_line_spans, lang_from_path};
use super::modals::truncate_width;
use super::sidebar::truncate_middle_path;
use super::theme::*;

// ---------------------------------------------------------------------------
// Fullscreen Interactive Diff Review Workbench
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffScope {
    WorkingTree,
    Staged,
    Turn,
    Worktree,
}

impl DiffScope {
    pub const ALL: [Self; 4] = [Self::WorkingTree, Self::Staged, Self::Turn, Self::Worktree];

    pub fn next(self) -> Self {
        match self {
            Self::WorkingTree => Self::Staged,
            Self::Staged => Self::Turn,
            Self::Turn => Self::Worktree,
            Self::Worktree => Self::WorkingTree,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::WorkingTree => Self::Worktree,
            Self::Staged => Self::WorkingTree,
            Self::Turn => Self::Staged,
            Self::Worktree => Self::Turn,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::WorkingTree => "1 工作区",
            Self::Staged => "2 暂存区",
            Self::Turn => "3 回合快照",
            Self::Worktree => "4 Worktree",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffViewMode {
    Unified,
    SideBySide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffPaneFocus {
    Files,
    Code,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffComment {
    pub scope_label: String,
    pub file_path: String,
    pub hunk_idx: usize,
    pub hunk_header: String,
    pub line_no: Option<usize>,
    pub line_kind: DiffLineKind,
    pub code_snippet: String,
    pub note: String,
}

#[derive(Clone, Debug)]
struct CommentComposer {
    file_path: String,
    hunk_idx: usize,
    hunk_header: String,
    line_no: Option<usize>,
    line_kind: DiffLineKind,
    code_snippet: String,
    input: String,
    /// When editing an existing comment, keep `(original_index, original_comment)` so `Esc`
    /// restores it losslessly instead of deleting it!
    editing_backup: Option<(usize, DiffComment)>,
}

#[derive(Clone, Debug)]
enum ConfirmOp {
    DiscardFile { path: String, is_untracked: bool },
    DiscardHunk { path: String, hunk_idx: usize },
    DiscardWorktree { id: String, branch: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StageBadge {
    Full,
    Partial,
}

#[derive(Clone, Debug)]
enum DisplayRow {
    HunkHeader {
        hunk_idx: usize,
        header: String,
    },
    UnifiedLine {
        hunk_idx: usize,
        line_idx: usize,
        line: DiffLine,
        emph: Option<(usize, usize)>,
    },
    SplitLine {
        hunk_idx: usize,
        anchor_line_idx: usize,
        left: Option<DiffLine>,
        right: Option<DiffLine>,
        left_emph: Option<(usize, usize)>,
        right_emph: Option<(usize, usize)>,
    },
    CommentCard {
        comment_idx: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffViewerAction {
    None,
    Close,
    MutatedGit { toast: String },
    SubmitPrompt { prompt: String, toast: String },
}

pub struct DiffViewer {
    pub repo_root: PathBuf,
    pub branch: String,
    pub scope: DiffScope,
    pub view_mode: DiffViewMode,
    pub focus: DiffPaneFocus,
    pub files: Vec<DiffFile>,
    pub selected_file: usize,
    pub cursor_row: usize,
    pub scroll: usize,
    pub h_scroll: usize,
    pub file_filter: String,
    pub filtering_files: bool,
    file_stage_state: HashMap<String, StageBadge>,
    pub checkpoints: Vec<CheckpointSummary>,
    pub selected_turn: usize,
    pub worktrees: Vec<WorktreeRecord>,
    pub selected_worktree: usize,
    pub comments: Vec<DiffComment>,
    composer: Option<CommentComposer>,
    pending_confirm: Option<ConfirmOp>,
    pub status_msg: Option<(String, bool)>,
    // Cached layout hitboxes for mouse interaction
    tab_rects: [(DiffScope, Rect); 4],
    file_list_area: Rect,
    code_area: Rect,
    code_viewport_rows: usize,
}

impl DiffViewer {
    pub fn open(
        runtime: &Runtime,
        agent_id: &str,
        session_id: &str,
        initial_scope: DiffScope,
        focus_target: Option<&str>,
    ) -> Result<Self, String> {
        let ws = runtime.workspace_root();
        let repo_root = git::detect_repo_root(ws)
            .ok_or_else(|| "当前工作区不是 Git 仓库（可用 `/rewind` 查看内置快照）".to_owned())?;
        let branch = git::inspect_repo_status(&repo_root)
            .map(|s| s.branch)
            .unwrap_or_else(|| "HEAD".to_owned());

        let checkpoints = runtime
            .list_checkpoints(agent_id, session_id)
            .into_iter()
            .filter(|cp| cp.before_tree.is_some() && cp.after_tree.is_some())
            .collect::<Vec<_>>();

        let worktrees = runtime
            .worktrees()
            .list()
            .into_iter()
            .filter(|w| {
                matches!(
                    w.status,
                    WorktreeStatus::Active | WorktreeStatus::ReadyForReview
                )
            })
            .collect::<Vec<_>>();

        let mut viewer = Self {
            repo_root,
            branch,
            scope: initial_scope,
            view_mode: DiffViewMode::Unified,
            focus: DiffPaneFocus::Files,
            files: Vec::new(),
            selected_file: 0,
            cursor_row: 0,
            scroll: 0,
            h_scroll: 0,
            file_filter: String::new(),
            filtering_files: false,
            file_stage_state: HashMap::new(),
            checkpoints,
            selected_turn: 0,
            worktrees,
            selected_worktree: 0,
            comments: Vec::new(),
            composer: None,
            pending_confirm: None,
            status_msg: None,
            tab_rects: [
                (DiffScope::WorkingTree, Rect::default()),
                (DiffScope::Staged, Rect::default()),
                (DiffScope::Turn, Rect::default()),
                (DiffScope::Worktree, Rect::default()),
            ],
            file_list_area: Rect::default(),
            code_area: Rect::default(),
            code_viewport_rows: 20,
        };

        if initial_scope == DiffScope::Worktree {
            if let Some(needle) = focus_target {
                if let Some(idx) = viewer
                    .worktrees
                    .iter()
                    .position(|w| w.id == needle || w.session_id == needle || w.branch == needle)
                {
                    viewer.selected_worktree = idx;
                }
            }
        }

        viewer.reload(runtime, agent_id, session_id);

        if initial_scope != DiffScope::Worktree {
            if let Some(target_path) = focus_target.map(str::trim).filter(|s| !s.is_empty()) {
                if let Some(pos) = viewer
                    .files
                    .iter()
                    .position(|f| f.path == target_path || f.path.ends_with(target_path))
                {
                    viewer.selected_file = pos;
                    viewer.focus = DiffPaneFocus::Code;
                }
            }
        }
        Ok(viewer)
    }

    #[cfg(test)]
    pub(crate) fn from_fixture(repo_root: PathBuf, branch: &str, files: Vec<DiffFile>) -> Self {
        Self {
            repo_root,
            branch: branch.to_owned(),
            scope: DiffScope::WorkingTree,
            view_mode: DiffViewMode::Unified,
            focus: DiffPaneFocus::Code,
            files,
            selected_file: 0,
            cursor_row: 1,
            scroll: 0,
            h_scroll: 0,
            file_filter: String::new(),
            filtering_files: false,
            file_stage_state: HashMap::new(),
            checkpoints: Vec::new(),
            selected_turn: 0,
            worktrees: Vec::new(),
            selected_worktree: 0,
            comments: Vec::new(),
            composer: None,
            pending_confirm: None,
            status_msg: None,
            tab_rects: [
                (DiffScope::WorkingTree, Rect::default()),
                (DiffScope::Staged, Rect::default()),
                (DiffScope::Turn, Rect::default()),
                (DiffScope::Worktree, Rect::default()),
            ],
            file_list_area: Rect::default(),
            code_area: Rect::default(),
            code_viewport_rows: 20,
        }
    }

    pub fn reload(&mut self, runtime: &Runtime, agent_id: &str, session_id: &str) {
        let prev_path = self.current_file().map(|f| f.path.clone());
        self.file_stage_state.clear();
        if let Some(st) = git::inspect_repo_status(&self.repo_root) {
            self.branch = st.branch;
            for f in st.files {
                match (f.staged.is_some(), f.unstaged.is_some()) {
                    (true, true) => {
                        self.file_stage_state.insert(f.path, StageBadge::Partial);
                    }
                    (true, false) => {
                        self.file_stage_state.insert(f.path, StageBadge::Full);
                    }
                    _ => {}
                }
            }
        }
        self.checkpoints = runtime
            .list_checkpoints(agent_id, session_id)
            .into_iter()
            .filter(|cp| cp.before_tree.is_some() && cp.after_tree.is_some())
            .collect();
        if self.selected_turn >= self.checkpoints.len() {
            self.selected_turn = 0;
        }
        self.worktrees = runtime
            .worktrees()
            .list()
            .into_iter()
            .filter(|w| {
                matches!(
                    w.status,
                    WorktreeStatus::Active | WorktreeStatus::ReadyForReview
                )
            })
            .collect();
        if self.selected_worktree >= self.worktrees.len() {
            self.selected_worktree = 0;
        }

        self.files = match self.scope {
            DiffScope::WorkingTree => git::load_working_tree_diff(&self.repo_root, true),
            DiffScope::Staged => git::load_staged_diff(&self.repo_root),
            DiffScope::Turn => {
                if let Some(cp) = self.checkpoints.get(self.selected_turn) {
                    match runtime.diff_checkpoint(agent_id, session_id, Some(&cp.id)) {
                        Ok((_, files)) => files,
                        Err(err) => {
                            self.status_msg = Some((err, true));
                            Vec::new()
                        }
                    }
                } else {
                    Vec::new()
                }
            }
            DiffScope::Worktree => {
                if let Some(wt) = self.worktrees.get(self.selected_worktree) {
                    match runtime.worktrees().diff_worktree(&wt.id) {
                        Ok((_, files)) => files,
                        Err(err) => {
                            self.status_msg = Some((err, true));
                            Vec::new()
                        }
                    }
                } else {
                    Vec::new()
                }
            }
        };

        if let Some(prev) = prev_path {
            if let Some(pos) = self.files.iter().position(|f| f.path == prev) {
                self.selected_file = pos;
            } else {
                self.selected_file = self.selected_file.min(self.files.len().saturating_sub(1));
                self.cursor_row = 0;
                self.scroll = 0;
            }
        } else {
            self.selected_file = self.selected_file.min(self.files.len().saturating_sub(1));
        }
        self.clamp_cursor();
    }

    pub fn visible_file_indices(&self) -> Vec<usize> {
        let q = self.file_filter.trim().to_ascii_lowercase();
        if q.is_empty() {
            return (0..self.files.len()).collect();
        }
        self.files
            .iter()
            .enumerate()
            .filter(|(_, f)| {
                f.path.to_ascii_lowercase().contains(&q)
                    || f.old_path
                        .as_deref()
                        .is_some_and(|o| o.to_ascii_lowercase().contains(&q))
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn sync_selected_to_filter(&mut self) {
        let vis = self.visible_file_indices();
        if vis.is_empty() {
            return;
        }
        if !vis.contains(&self.selected_file) {
            self.selected_file = vis[0];
            self.cursor_row = 0;
            self.scroll = 0;
            self.h_scroll = 0;
        }
    }

    fn step_visible_file(&mut self, forward: bool) {
        let vis = self.visible_file_indices();
        if vis.is_empty() {
            return;
        }
        let pos = vis
            .iter()
            .position(|&i| i == self.selected_file)
            .unwrap_or(0);
        let next_pos = if forward {
            (pos + 1) % vis.len()
        } else if pos == 0 {
            vis.len() - 1
        } else {
            pos - 1
        };
        self.selected_file = vis[next_pos];
        self.cursor_row = 0;
        self.scroll = 0;
        self.h_scroll = 0;
    }

    pub fn current_file(&self) -> Option<&DiffFile> {
        if !self.file_filter.trim().is_empty() {
            let vis = self.visible_file_indices();
            if !vis.contains(&self.selected_file) {
                return vis.first().and_then(|&i| self.files.get(i));
            }
        }
        self.files.get(self.selected_file)
    }

    pub fn scope_subtitle(&self) -> String {
        match self.scope {
            DiffScope::WorkingTree => {
                format!("工作区未提交改动 (含未跟踪文件) · ◈ {}", self.branch)
            }
            DiffScope::Staged => format!("暂存区 (git diff --cached) · ◈ {}", self.branch),
            DiffScope::Turn => match self.checkpoints.get(self.selected_turn) {
                Some(cp) => format!(
                    "回合 [{}/{}] {} · {} · {}",
                    self.selected_turn + 1,
                    self.checkpoints.len(),
                    cp.created_at.with_timezone(&Local).format("%H:%M"),
                    cp.engine,
                    truncate_width(&cp.user_prompt, 44)
                ),
                None => "当前会话尚无 Shadow Git Tree 回合快照".to_owned(),
            },
            DiffScope::Worktree => match self.worktrees.get(self.selected_worktree) {
                Some(wt) => format!(
                    "Worktree [{}/{}] {} ({}) · {}",
                    self.selected_worktree + 1,
                    self.worktrees.len(),
                    wt.id,
                    wt.branch,
                    truncate_width(&wt.goal, 40)
                ),
                None => "暂无活跃或待审的隔离 Worktree（Fork 传 worktree:true 创建）".to_owned(),
            },
        }
    }

    fn comment_count_for_file(&self, path: &str) -> usize {
        self.comments.iter().filter(|c| c.file_path == path).count()
    }

    fn can_split(&self) -> bool {
        // Default true before first draw (tests/wide terminals); updated on every draw from real code_area width.
        self.code_area.width == 0 || self.code_area.width >= 66
    }

    fn effective_view_mode(&self) -> DiffViewMode {
        if self.view_mode == DiffViewMode::SideBySide && self.can_split() {
            DiffViewMode::SideBySide
        } else {
            DiffViewMode::Unified
        }
    }

    fn build_display_rows(&self) -> Vec<DisplayRow> {
        let Some(file) = self.current_file() else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        let mode = self.effective_view_mode();
        for (hunk_idx, hunk) in file.hunks.iter().enumerate() {
            rows.push(DisplayRow::HunkHeader {
                hunk_idx,
                header: hunk.header.clone(),
            });
            match mode {
                DiffViewMode::Unified => {
                    let emph_map = compute_unified_intraline_map(hunk);
                    for (line_idx, line) in hunk.lines.iter().enumerate() {
                        rows.push(DisplayRow::UnifiedLine {
                            hunk_idx,
                            line_idx,
                            line: line.clone(),
                            emph: emph_map.get(line_idx).copied().flatten(),
                        });
                        let target_ln = line.new_line.or(line.old_line);
                        for (cidx, c) in self.comments.iter().enumerate() {
                            if c.file_path == file.path
                                && c.hunk_idx == hunk_idx
                                && c.line_no == target_ln
                                && c.line_kind == line.kind
                            {
                                rows.push(DisplayRow::CommentCard { comment_idx: cidx });
                            }
                        }
                    }
                }
                DiffViewMode::SideBySide => {
                    let paired = pair_hunk_side_by_side(hunk);
                    for (anchor_idx, left, right) in paired {
                        let right_ln = right.as_ref().and_then(|l| l.new_line.or(l.old_line));
                        let left_ln = left.as_ref().and_then(|l| l.old_line.or(l.new_line));
                        let right_kind = right.as_ref().map(|l| l.kind);
                        let left_kind = left.as_ref().map(|l| l.kind);
                        let (left_emph, right_emph) = match (&left, &right) {
                            (Some(l), Some(r))
                                if l.kind == DiffLineKind::Delete
                                    && r.kind == DiffLineKind::Add =>
                            {
                                match compute_intraline_diff(&l.text, &r.text) {
                                    Some((le, re)) => (Some(le), Some(re)),
                                    None => (None, None),
                                }
                            }
                            _ => (None, None),
                        };
                        rows.push(DisplayRow::SplitLine {
                            hunk_idx,
                            anchor_line_idx: anchor_idx,
                            left,
                            right,
                            left_emph,
                            right_emph,
                        });
                        for (cidx, c) in self.comments.iter().enumerate() {
                            if c.file_path == file.path && c.hunk_idx == hunk_idx {
                                let matches_right = right_ln.is_some()
                                    && c.line_no == right_ln
                                    && Some(c.line_kind) == right_kind;
                                let matches_left = !matches_right
                                    && left_ln.is_some()
                                    && c.line_no == left_ln
                                    && Some(c.line_kind) == left_kind;
                                if matches_right || matches_left {
                                    rows.push(DisplayRow::CommentCard { comment_idx: cidx });
                                }
                            }
                        }
                    }
                }
            }
        }
        rows
    }

    fn clamp_cursor(&mut self) {
        let total = self.build_display_rows().len();
        if total == 0 {
            self.cursor_row = 0;
            self.scroll = 0;
            return;
        }
        if self.cursor_row >= total {
            self.cursor_row = total - 1;
        }
        let vp = self.code_viewport_rows.max(1);
        if self.cursor_row < self.scroll {
            self.scroll = self.cursor_row;
        } else if self.cursor_row >= self.scroll + vp {
            self.scroll = self.cursor_row + 1 - vp;
        }
    }

    fn current_hunk_idx(&self) -> Option<usize> {
        let rows = self.build_display_rows();
        let row = rows.get(self.cursor_row)?;
        match row {
            DisplayRow::HunkHeader { hunk_idx, .. }
            | DisplayRow::UnifiedLine { hunk_idx, .. }
            | DisplayRow::SplitLine { hunk_idx, .. } => Some(*hunk_idx),
            DisplayRow::CommentCard { comment_idx } => {
                self.comments.get(*comment_idx).map(|c| c.hunk_idx)
            }
        }
    }

    fn open_comment_composer(&mut self) {
        let Some(file) = self.current_file() else {
            return;
        };
        let rows = self.build_display_rows();
        let Some(row) = rows.get(self.cursor_row) else {
            return;
        };
        let (hunk_idx, line_no, line_kind, snippet) = match row {
            DisplayRow::UnifiedLine {
                hunk_idx,
                line_idx,
                line,
                ..
            } => {
                let hunk = &file.hunks[*hunk_idx];
                let snippet = collect_snippet(hunk, *line_idx);
                (
                    *hunk_idx,
                    line.new_line.or(line.old_line),
                    line.kind,
                    snippet,
                )
            }
            DisplayRow::SplitLine {
                hunk_idx,
                anchor_line_idx,
                left,
                right,
                ..
            } => {
                let hunk = &file.hunks[*hunk_idx];
                let snippet = collect_snippet(hunk, *anchor_line_idx);
                let primary = right.as_ref().or(left.as_ref());
                let (ln, kind) = primary
                    .map(|l| (l.new_line.or(l.old_line), l.kind))
                    .unwrap_or((Some(hunk.new_start), DiffLineKind::Context));
                (*hunk_idx, ln, kind, snippet)
            }
            DisplayRow::HunkHeader { hunk_idx, .. } => {
                let hunk = &file.hunks[*hunk_idx];
                let snippet = collect_snippet(hunk, 0);
                let ln = hunk
                    .lines
                    .first()
                    .and_then(|l| l.new_line.or(l.old_line))
                    .or(Some(hunk.new_start));
                let kind = hunk
                    .lines
                    .first()
                    .map(|l| l.kind)
                    .unwrap_or(DiffLineKind::Context);
                (*hunk_idx, ln, kind, snippet)
            }
            DisplayRow::CommentCard { comment_idx } => {
                // Edit existing comment directly, keeping backup so `Esc` restores it losslessly!
                if let Some(existing) = self.comments.get(*comment_idx).cloned() {
                    let orig_idx = *comment_idx;
                    self.comments.remove(orig_idx);
                    self.composer = Some(CommentComposer {
                        file_path: existing.file_path.clone(),
                        hunk_idx: existing.hunk_idx,
                        hunk_header: existing.hunk_header.clone(),
                        line_no: existing.line_no,
                        line_kind: existing.line_kind,
                        code_snippet: existing.code_snippet.clone(),
                        input: existing.note.clone(),
                        editing_backup: Some((orig_idx, existing)),
                    });
                }
                return;
            }
        };
        let hunk_header = file
            .hunks
            .get(hunk_idx)
            .map(|h| h.header.clone())
            .unwrap_or_default();
        self.composer = Some(CommentComposer {
            file_path: file.path.clone(),
            hunk_idx,
            hunk_header,
            line_no,
            line_kind,
            code_snippet: snippet,
            input: String::new(),
            editing_backup: None,
        });
        self.pending_confirm = None;
    }

    fn delete_comment_at_cursor(&mut self) -> bool {
        let Some(file) = self.current_file() else {
            return false;
        };
        let rows = self.build_display_rows();
        let Some(row) = rows.get(self.cursor_row) else {
            return false;
        };
        match row {
            DisplayRow::CommentCard { comment_idx } => {
                if *comment_idx < self.comments.len() {
                    self.comments.remove(*comment_idx);
                    self.clamp_cursor();
                    return true;
                }
                false
            }
            DisplayRow::UnifiedLine { hunk_idx, line, .. } => {
                let target_ln = line.new_line.or(line.old_line);
                if let Some(pos) = self.comments.iter().position(|c| {
                    c.file_path == file.path
                        && c.hunk_idx == *hunk_idx
                        && c.line_no == target_ln
                        && c.line_kind == line.kind
                }) {
                    self.comments.remove(pos);
                    self.clamp_cursor();
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    pub fn format_comments_prompt(&self) -> Option<String> {
        if self.comments.is_empty() {
            return None;
        }
        let mut out = format!(
            "请严格按照以下 {} 条行级代码审阅批注逐项修改（仅改动相关处，完成后运行对应测试并简明汇报）：\n",
            self.comments.len()
        );
        for (idx, c) in self.comments.iter().enumerate() {
            let loc = match c.line_no {
                Some(n) => format!("{}:{n}", c.file_path),
                None => c.file_path.clone(),
            };
            out.push_str(&format!("\n{}. `{loc}`", idx + 1));
            if !c.hunk_header.is_empty() {
                out.push_str(&format!(" ({})", c.hunk_header));
            }
            out.push_str(&format!("  [{}]\n", c.scope_label));
            if !c.code_snippet.trim().is_empty() {
                out.push_str("   相关代码：\n   ```diff\n");
                for line in c.code_snippet.lines() {
                    out.push_str("   ");
                    out.push_str(line);
                    out.push('\n');
                }
                out.push_str("   ```\n");
            }
            out.push_str(&format!("   审阅意见：{}\n", c.note.trim()));
        }
        Some(out)
    }

    pub fn handle_paste(&mut self, text: &str) {
        if let Some(comp) = self.composer.as_mut() {
            let cleaned = text.replace(['\r', '\n'], " ");
            comp.input.push_str(&cleaned);
        } else if self.filtering_files {
            self.file_filter.push_str(text.trim());
            self.sync_selected_to_filter();
        }
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent) -> Option<DiffScope> {
        if self.composer.is_some() {
            return None;
        }
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                if rect_contains(self.file_list_area, mouse.column, mouse.row) {
                    self.step_visible_file(false);
                } else {
                    self.cursor_row = self.cursor_row.saturating_sub(3);
                    self.scroll = self.scroll.saturating_sub(3);
                    self.clamp_cursor();
                }
            }
            MouseEventKind::ScrollDown => {
                if rect_contains(self.file_list_area, mouse.column, mouse.row) {
                    self.step_visible_file(true);
                } else {
                    let max_row = self.build_display_rows().len().saturating_sub(1);
                    self.cursor_row = (self.cursor_row + 3).min(max_row);
                    self.scroll = self.scroll.saturating_add(3);
                    self.clamp_cursor();
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                for (scope, rect) in self.tab_rects {
                    if rect_contains(rect, mouse.column, mouse.row) {
                        return Some(scope);
                    }
                }
                if rect_contains(self.file_list_area, mouse.column, mouse.row) {
                    self.focus = DiffPaneFocus::Files;
                    let filter_rows =
                        usize::from(self.filtering_files || !self.file_filter.is_empty());
                    let inner_y = mouse
                        .row
                        .saturating_sub(self.file_list_area.y.saturating_add(1))
                        as usize;
                    if inner_y >= filter_rows {
                        let vis = self.visible_file_indices();
                        if let Some(&real_idx) = vis.get(inner_y - filter_rows) {
                            self.selected_file = real_idx;
                            self.cursor_row = 0;
                            self.scroll = 0;
                            self.h_scroll = 0;
                        }
                    }
                } else if rect_contains(self.code_area, mouse.column, mouse.row) {
                    self.focus = DiffPaneFocus::Code;
                    let inner_y =
                        mouse.row.saturating_sub(self.code_area.y.saturating_add(1)) as usize;
                    let target = self.scroll + inner_y;
                    let max_row = self.build_display_rows().len().saturating_sub(1);
                    self.cursor_row = target.min(max_row);
                }
            }
            _ => {}
        }
        None
    }

    pub fn handle_key(
        &mut self,
        runtime: &Runtime,
        agent_id: &str,
        session_id: &str,
        key: KeyEvent,
    ) -> DiffViewerAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        // 1. Inline comment composer mode
        if let Some(comp) = self.composer.as_mut() {
            match key.code {
                KeyCode::Esc => {
                    if let Some(cancelled) = self.composer.take() {
                        if let Some((orig_idx, orig)) = cancelled.editing_backup {
                            let idx = orig_idx.min(self.comments.len());
                            self.comments.insert(idx, orig);
                        }
                    }
                }
                KeyCode::Enter => {
                    let comp = self.composer.take().unwrap();
                    let trimmed = comp.input.trim().to_owned();
                    if !trimmed.is_empty() {
                        let scope_label = self.scope.label().to_owned();
                        let updated = DiffComment {
                            scope_label,
                            file_path: comp.file_path,
                            hunk_idx: comp.hunk_idx,
                            hunk_header: comp.hunk_header,
                            line_no: comp.line_no,
                            line_kind: comp.line_kind,
                            code_snippet: comp.code_snippet,
                            note: trimmed,
                        };
                        if let Some((orig_idx, _)) = comp.editing_backup {
                            let idx = orig_idx.min(self.comments.len());
                            self.comments.insert(idx, updated);
                        } else {
                            self.comments.push(updated);
                        }
                        self.status_msg = Some((
                            format!(
                                "已保存批注（共 {} 条）· 按 Ctrl+S 或 F 打包发送给 Agent 修改",
                                self.comments.len()
                            ),
                            false,
                        ));
                    } else if let Some((orig_idx, orig)) = comp.editing_backup {
                        let idx = orig_idx.min(self.comments.len());
                        self.comments.insert(idx, orig);
                    }
                }
                KeyCode::Backspace => {
                    comp.input.pop();
                }
                KeyCode::Char(c) if !ctrl => {
                    comp.input.push(c);
                }
                _ => {}
            }
            return DiffViewerAction::None;
        }

        // 1b. File-tree quick filter mode (`/`)
        if self.filtering_files {
            match key.code {
                KeyCode::Esc => {
                    self.filtering_files = false;
                    self.file_filter.clear();
                    self.sync_selected_to_filter();
                }
                KeyCode::Enter => {
                    self.filtering_files = false;
                    self.sync_selected_to_filter();
                }
                KeyCode::Backspace => {
                    self.file_filter.pop();
                    self.sync_selected_to_filter();
                }
                KeyCode::Up => self.step_visible_file(false),
                KeyCode::Down => self.step_visible_file(true),
                KeyCode::Char(c) if !ctrl => {
                    self.file_filter.push(c);
                    self.sync_selected_to_filter();
                }
                _ => {}
            }
            return DiffViewerAction::None;
        }

        // 2. Pending dangerous confirmation (double-press x / D)
        if let Some(pending) = self.pending_confirm.clone() {
            let confirmed = match (&pending, key.code) {
                (
                    ConfirmOp::DiscardFile { .. } | ConfirmOp::DiscardHunk { .. },
                    KeyCode::Char('x'),
                ) => true,
                (ConfirmOp::DiscardWorktree { .. }, KeyCode::Char('D')) => true,
                _ => false,
            };
            self.pending_confirm = None;
            if confirmed {
                return self.execute_confirmed_op(runtime, agent_id, session_id, pending);
            } else {
                self.status_msg = Some(("已取消危险操作".to_owned(), false));
                return DiffViewerAction::None;
            }
        }

        // 3. Submit inline comments to active Agent (`Ctrl+S` or `F`)
        if (matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')) && ctrl)
            || matches!(key.code, KeyCode::Char('F'))
        {
            if let Some(prompt) = self.format_comments_prompt() {
                let count = self.comments.len();
                return DiffViewerAction::SubmitPrompt {
                    prompt,
                    toast: format!("已将 {count} 条行级代码批注发送给 Agent 修改"),
                };
            } else {
                self.status_msg = Some((
                    "暂无批注：先在右侧 Diff 代码行按 `c` 添加行级批注".to_owned(),
                    true,
                ));
                return DiffViewerAction::None;
            }
        }

        // 4. Normal navigation & workbench actions
        match key.code {
            KeyCode::Esc => {
                if !self.file_filter.is_empty() {
                    self.file_filter.clear();
                    self.sync_selected_to_filter();
                } else {
                    return DiffViewerAction::Close;
                }
            }
            KeyCode::Char('q') => return DiffViewerAction::Close,
            KeyCode::Char('g') if ctrl => return DiffViewerAction::Close,
            KeyCode::Char('/') => {
                self.filtering_files = true;
                self.focus = DiffPaneFocus::Files;
            }
            KeyCode::Char('u') if ctrl => {
                let half = (self.code_viewport_rows / 2).max(3);
                self.focus = DiffPaneFocus::Code;
                self.cursor_row = self.cursor_row.saturating_sub(half);
                self.clamp_cursor();
            }
            KeyCode::Char('d') if ctrl => {
                let half = (self.code_viewport_rows / 2).max(3);
                let max_row = self.build_display_rows().len().saturating_sub(1);
                self.focus = DiffPaneFocus::Code;
                self.cursor_row = (self.cursor_row + half).min(max_row);
                self.clamp_cursor();
            }
            KeyCode::Char('g') => match self.focus {
                DiffPaneFocus::Files => {
                    let vis = self.visible_file_indices();
                    if let Some(&first) = vis.first() {
                        self.selected_file = first;
                        self.cursor_row = 0;
                        self.scroll = 0;
                        self.h_scroll = 0;
                    }
                }
                DiffPaneFocus::Code => {
                    self.cursor_row = 0;
                    self.scroll = 0;
                }
            },
            KeyCode::Char('G') => match self.focus {
                DiffPaneFocus::Files => {
                    let vis = self.visible_file_indices();
                    if let Some(&last) = vis.last() {
                        self.selected_file = last;
                        self.cursor_row = 0;
                        self.scroll = 0;
                        self.h_scroll = 0;
                    }
                }
                DiffPaneFocus::Code => {
                    let max_row = self.build_display_rows().len().saturating_sub(1);
                    self.cursor_row = max_row;
                    self.clamp_cursor();
                }
            },
            KeyCode::Char('n') => self.step_visible_file(true),
            KeyCode::Char('N') => self.step_visible_file(false),
            KeyCode::Char('H') => {
                self.h_scroll = self.h_scroll.saturating_sub(8);
            }
            KeyCode::Char('L') => {
                self.h_scroll = self.h_scroll.saturating_add(8);
            }
            KeyCode::Char('0') => {
                self.h_scroll = 0;
            }
            KeyCode::Left if ctrl => {
                self.h_scroll = self.h_scroll.saturating_sub(8);
            }
            KeyCode::Right if ctrl => {
                self.h_scroll = self.h_scroll.saturating_add(8);
            }
            KeyCode::Char('S') => {
                return self.handle_stage_or_unstage_all(runtime, agent_id, session_id);
            }
            KeyCode::Tab => {
                let next = self.scope.next();
                self.switch_scope(next, runtime, agent_id, session_id);
            }
            KeyCode::BackTab => {
                let prev = self.scope.prev();
                self.switch_scope(prev, runtime, agent_id, session_id);
            }
            KeyCode::Char('1') => {
                self.switch_scope(DiffScope::WorkingTree, runtime, agent_id, session_id)
            }
            KeyCode::Char('2') => {
                self.switch_scope(DiffScope::Staged, runtime, agent_id, session_id)
            }
            KeyCode::Char('3') => self.switch_scope(DiffScope::Turn, runtime, agent_id, session_id),
            KeyCode::Char('4') => {
                self.switch_scope(DiffScope::Worktree, runtime, agent_id, session_id)
            }
            KeyCode::Char(',') | KeyCode::Char('<') => match self.scope {
                DiffScope::Turn if !self.checkpoints.is_empty() => {
                    self.selected_turn = (self.selected_turn + 1) % self.checkpoints.len();
                    self.selected_file = 0;
                    self.cursor_row = 0;
                    self.scroll = 0;
                    self.status_msg = None;
                    self.reload(runtime, agent_id, session_id);
                }
                DiffScope::Worktree if !self.worktrees.is_empty() => {
                    self.selected_worktree = if self.selected_worktree == 0 {
                        self.worktrees.len() - 1
                    } else {
                        self.selected_worktree - 1
                    };
                    self.selected_file = 0;
                    self.cursor_row = 0;
                    self.scroll = 0;
                    self.status_msg = None;
                    self.reload(runtime, agent_id, session_id);
                }
                _ => {}
            },
            KeyCode::Char('.') | KeyCode::Char('>') => match self.scope {
                DiffScope::Turn if !self.checkpoints.is_empty() => {
                    self.selected_turn = if self.selected_turn == 0 {
                        self.checkpoints.len() - 1
                    } else {
                        self.selected_turn - 1
                    };
                    self.selected_file = 0;
                    self.cursor_row = 0;
                    self.scroll = 0;
                    self.status_msg = None;
                    self.reload(runtime, agent_id, session_id);
                }
                DiffScope::Worktree if !self.worktrees.is_empty() => {
                    self.selected_worktree = (self.selected_worktree + 1) % self.worktrees.len();
                    self.selected_file = 0;
                    self.cursor_row = 0;
                    self.scroll = 0;
                    self.status_msg = None;
                    self.reload(runtime, agent_id, session_id);
                }
                _ => {}
            },
            KeyCode::Char('v') => {
                self.view_mode = match self.view_mode {
                    DiffViewMode::Unified => DiffViewMode::SideBySide,
                    DiffViewMode::SideBySide => DiffViewMode::Unified,
                };
                self.cursor_row = 0;
                self.scroll = 0;
                let msg = match self.view_mode {
                    DiffViewMode::Unified => "已切换为 Unified 统一视图".to_owned(),
                    DiffViewMode::SideBySide if self.can_split() => {
                        "已切换为 Side-by-Side 分栏对照视图".to_owned()
                    }
                    DiffViewMode::SideBySide => {
                        "终端较窄，当前自动保持 Unified 视图（拉宽窗口后自动分栏）".to_owned()
                    }
                };
                self.status_msg = Some((msg, false));
            }
            KeyCode::Char('h') | KeyCode::Left => {
                self.focus = DiffPaneFocus::Files;
            }
            KeyCode::Char('l') | KeyCode::Right | KeyCode::Enter => {
                if !self.files.is_empty() {
                    self.focus = DiffPaneFocus::Code;
                    if self.cursor_row == 0 {
                        let rows = self.build_display_rows();
                        if rows.len() > 1 {
                            self.cursor_row = 1;
                        }
                    }
                    self.clamp_cursor();
                }
            }
            KeyCode::Up | KeyCode::Char('k') => match self.focus {
                DiffPaneFocus::Files => self.step_visible_file(false),
                DiffPaneFocus::Code => {
                    self.cursor_row = self.cursor_row.saturating_sub(1);
                    self.clamp_cursor();
                }
            },
            KeyCode::Down | KeyCode::Char('j') => match self.focus {
                DiffPaneFocus::Files => self.step_visible_file(true),
                DiffPaneFocus::Code => {
                    let max_row = self.build_display_rows().len().saturating_sub(1);
                    self.cursor_row = (self.cursor_row + 1).min(max_row);
                    self.clamp_cursor();
                }
            },
            KeyCode::PageUp => {
                let step = self.code_viewport_rows.saturating_sub(2).max(4);
                self.cursor_row = self.cursor_row.saturating_sub(step);
                self.clamp_cursor();
            }
            KeyCode::PageDown => {
                let step = self.code_viewport_rows.saturating_sub(2).max(4);
                let max_row = self.build_display_rows().len().saturating_sub(1);
                self.cursor_row = (self.cursor_row + step).min(max_row);
                self.clamp_cursor();
            }
            KeyCode::Char('[') => {
                let rows = self.build_display_rows();
                if let Some(prev) = rows[..self.cursor_row]
                    .iter()
                    .rposition(|r| matches!(r, DisplayRow::HunkHeader { .. }))
                {
                    self.focus = DiffPaneFocus::Code;
                    self.cursor_row = prev;
                    self.clamp_cursor();
                }
            }
            KeyCode::Char(']') => {
                let rows = self.build_display_rows();
                if self.cursor_row + 1 < rows.len() {
                    if let Some(rel) = rows[self.cursor_row + 1..]
                        .iter()
                        .position(|r| matches!(r, DisplayRow::HunkHeader { .. }))
                    {
                        self.focus = DiffPaneFocus::Code;
                        self.cursor_row = self.cursor_row + 1 + rel;
                        self.clamp_cursor();
                    }
                }
            }
            KeyCode::Char('c') => {
                if !self.files.is_empty() {
                    self.focus = DiffPaneFocus::Code;
                    self.open_comment_composer();
                }
            }
            KeyCode::Char('d') => {
                if self.delete_comment_at_cursor() {
                    self.status_msg = Some(("已删除当前行批注".to_owned(), false));
                }
            }
            KeyCode::Char('r') => {
                self.reload(runtime, agent_id, session_id);
                self.status_msg = Some(("已刷新 Git Diff".to_owned(), false));
            }
            KeyCode::Char('s') => {
                return self.handle_stage_or_unstage(runtime, agent_id, session_id);
            }
            KeyCode::Char('x') => {
                self.arm_discard_confirm();
            }
            KeyCode::Char('m') if self.scope == DiffScope::Worktree => {
                if let Some(wt) = self.worktrees.get(self.selected_worktree).cloned() {
                    match runtime.worktrees().merge_into_main(&wt.id, true) {
                        Ok(res) => {
                            self.scope = DiffScope::Staged;
                            self.reload(runtime, agent_id, session_id);
                            self.status_msg = Some((res.summary.clone(), false));
                            return DiffViewerAction::MutatedGit { toast: res.summary };
                        }
                        Err(err) => {
                            self.status_msg = Some((err, true));
                        }
                    }
                }
            }
            KeyCode::Char('D') if self.scope == DiffScope::Worktree => {
                if let Some(wt) = self.worktrees.get(self.selected_worktree) {
                    self.pending_confirm = Some(ConfirmOp::DiscardWorktree {
                        id: wt.id.clone(),
                        branch: wt.branch.clone(),
                    });
                    self.status_msg = Some((
                        format!(
                            "⚠ 再次按 Shift+D 强制丢弃 Worktree `{}`（丢弃前自动备份 .patch 到 .data/worktree-snapshots/）",
                            wt.id
                        ),
                        true,
                    ));
                }
            }
            _ => {}
        }
        DiffViewerAction::None
    }

    pub fn switch_scope(
        &mut self,
        next: DiffScope,
        runtime: &Runtime,
        agent_id: &str,
        session_id: &str,
    ) {
        self.scope = next;
        self.focus = DiffPaneFocus::Files;
        self.files.clear();
        self.file_filter.clear();
        self.filtering_files = false;
        self.selected_file = 0;
        self.cursor_row = 0;
        self.scroll = 0;
        self.h_scroll = 0;
        self.pending_confirm = None;
        self.status_msg = None;
        self.reload(runtime, agent_id, session_id);
    }

    fn handle_stage_or_unstage_all(
        &mut self,
        runtime: &Runtime,
        agent_id: &str,
        session_id: &str,
    ) -> DiffViewerAction {
        let vis = self.visible_file_indices();
        let targets: Vec<String> = vis
            .into_iter()
            .filter_map(|i| self.files.get(i).map(|f| f.path.clone()))
            .collect();
        if targets.is_empty() {
            return DiffViewerAction::None;
        }
        let mut ok_count = 0usize;
        let mut last_err = None;
        match self.scope {
            DiffScope::WorkingTree => {
                for p in &targets {
                    match git::stage_file(&self.repo_root, p) {
                        Ok(()) => ok_count += 1,
                        Err(e) => last_err = Some(e),
                    }
                }
                let msg = format!("已全部暂存 {ok_count} 个文件");
                self.reload(runtime, agent_id, session_id);
                if let Some(err) = last_err {
                    self.status_msg = Some((format!("{msg}（部分失败：{err}）"), true));
                } else {
                    self.status_msg = Some((msg.clone(), false));
                }
                DiffViewerAction::MutatedGit { toast: msg }
            }
            DiffScope::Staged => {
                for p in &targets {
                    match git::unstage_file(&self.repo_root, p) {
                        Ok(()) => ok_count += 1,
                        Err(e) => last_err = Some(e),
                    }
                }
                let msg = format!("已全部取消暂存 {ok_count} 个文件");
                self.reload(runtime, agent_id, session_id);
                if let Some(err) = last_err {
                    self.status_msg = Some((format!("{msg}（部分失败：{err}）"), true));
                } else {
                    self.status_msg = Some((msg.clone(), false));
                }
                DiffViewerAction::MutatedGit { toast: msg }
            }
            _ => {
                self.status_msg = Some((
                    "批量暂存/撤暂存仅在「1 工作区」或「2 暂存区」可用".to_owned(),
                    true,
                ));
                DiffViewerAction::None
            }
        }
    }

    fn handle_stage_or_unstage(
        &mut self,
        runtime: &Runtime,
        agent_id: &str,
        session_id: &str,
    ) -> DiffViewerAction {
        let Some(file) = self.current_file().cloned() else {
            return DiffViewerAction::None;
        };
        let res = match (self.scope, self.focus) {
            (DiffScope::WorkingTree, DiffPaneFocus::Files) => {
                git::stage_file(&self.repo_root, &file.path)
                    .map(|()| format!("已暂存文件 {}", file.path))
            }
            (DiffScope::WorkingTree, DiffPaneFocus::Code) => {
                if let Some(hunk_idx) = self.current_hunk_idx() {
                    git::stage_hunk(&self.repo_root, &file, hunk_idx)
                        .map(|()| format!("已暂存 {} 的 Hunk #{}", file.path, hunk_idx + 1))
                } else {
                    git::stage_file(&self.repo_root, &file.path)
                        .map(|()| format!("已暂存文件 {}", file.path))
                }
            }
            (DiffScope::Staged, DiffPaneFocus::Files) => {
                git::unstage_file(&self.repo_root, &file.path)
                    .map(|()| format!("已取消暂存文件 {}", file.path))
            }
            (DiffScope::Staged, DiffPaneFocus::Code) => {
                if let Some(hunk_idx) = self.current_hunk_idx() {
                    git::unstage_hunk(&self.repo_root, &file, hunk_idx)
                        .map(|()| format!("已取消暂存 {} 的 Hunk #{}", file.path, hunk_idx + 1))
                } else {
                    git::unstage_file(&self.repo_root, &file.path)
                        .map(|()| format!("已取消暂存文件 {}", file.path))
                }
            }
            _ => {
                self.status_msg = Some((
                    "暂存/取消暂存仅在「1 工作区」或「2 暂存区」视图可用".to_owned(),
                    true,
                ));
                return DiffViewerAction::None;
            }
        };
        match res {
            Ok(msg) => {
                self.reload(runtime, agent_id, session_id);
                self.status_msg = Some((msg.clone(), false));
                DiffViewerAction::MutatedGit { toast: msg }
            }
            Err(err) => {
                self.status_msg = Some((err, true));
                DiffViewerAction::None
            }
        }
    }

    fn arm_discard_confirm(&mut self) {
        if self.scope != DiffScope::WorkingTree {
            self.status_msg = Some(("丢弃改动仅在「1 工作区」视图可用".to_owned(), true));
            return;
        }
        let Some((path, is_untracked)) = self
            .current_file()
            .map(|f| (f.path.clone(), f.status == GitFileKind::Untracked))
        else {
            return;
        };
        if self.focus == DiffPaneFocus::Code && !is_untracked {
            if let Some(hunk_idx) = self.current_hunk_idx() {
                self.status_msg = Some((
                    format!(
                        "⚠ 再次按 x 确认永久丢弃 {} 的 Hunk #{}（其他任意键取消）",
                        path,
                        hunk_idx + 1
                    ),
                    true,
                ));
                self.pending_confirm = Some(ConfirmOp::DiscardHunk { path, hunk_idx });
                return;
            }
        }
        self.status_msg = Some((
            format!("⚠ 再次按 x 确认永久丢弃文件 `{path}` 的全部改动（其他任意键取消）"),
            true,
        ));
        self.pending_confirm = Some(ConfirmOp::DiscardFile { path, is_untracked });
    }

    fn execute_confirmed_op(
        &mut self,
        runtime: &Runtime,
        agent_id: &str,
        session_id: &str,
        op: ConfirmOp,
    ) -> DiffViewerAction {
        let res = match op {
            ConfirmOp::DiscardFile { path, is_untracked } => {
                git::discard_file(&self.repo_root, &path, is_untracked)
                    .map(|()| format!("已丢弃文件 `{path}` 的未提交改动"))
            }
            ConfirmOp::DiscardHunk { path, hunk_idx } => {
                if let Some(file) = self.files.iter().find(|f| f.path == path).cloned() {
                    git::discard_hunk(&self.repo_root, &file, hunk_idx)
                        .map(|()| format!("已丢弃 `{path}` 的 Hunk #{}", hunk_idx + 1))
                } else {
                    Err(format!("文件 `{path}` 已不在改动列表中"))
                }
            }
            ConfirmOp::DiscardWorktree { id, branch } => runtime
                .worktrees()
                .discard(&id, true)
                .map(|r| match r.snapshot_patch {
                    Some(p) => format!(
                        "已丢弃 Worktree `{id}` ({branch}) · 恢复补丁已保存至 {}",
                        p.display()
                    ),
                    None => format!("已清理 Worktree `{id}` ({branch})"),
                }),
        };
        match res {
            Ok(msg) => {
                self.reload(runtime, agent_id, session_id);
                self.status_msg = Some((msg.clone(), false));
                DiffViewerAction::MutatedGit { toast: msg }
            }
            Err(err) => {
                self.status_msg = Some((err, true));
                DiffViewerAction::None
            }
        }
    }
}

pub fn draw_diff_viewer(frame: &mut Frame, area: Rect, viewer: &mut DiffViewer) {
    if area.width < 32 || area.height < 12 {
        return;
    }
    // Fill cleanly beneath the 1-row global header all the way to the bottom (no duplicate modal footer).
    let modal = Rect::new(
        area.x,
        area.y.saturating_add(1),
        area.width,
        area.height.saturating_sub(1),
    );
    frame.render_widget(Clear, modal);

    let total_add: usize = viewer.files.iter().map(|f| f.additions).sum();
    let total_del: usize = viewer.files.iter().map(|f| f.deletions).sum();
    let title_right = format!(
        " {} 文件  +{total_add} -{total_del} · ◇ {} 批注 ",
        viewer.files.len(),
        viewer.comments.len()
    );
    let outer = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BORDER_FOCUS).bg(BG))
        .title(Span::styled(
            " ◆ GIT DIFF 审阅工作台 ",
            Style::default()
                .fg(GOLD)
                .bg(BG)
                .add_modifier(Modifier::BOLD),
        ))
        .title_top(
            Line::from(Span::styled(title_right, Style::default().fg(MUTED).bg(BG)))
                .right_aligned(),
        )
        .style(Style::default().bg(BG).fg(FG));
    let inner = outer.inner(modal);
    frame.render_widget(outer, modal);
    if inner.height < 8 || inner.width < 24 {
        return;
    }

    let composer_h = if viewer.composer.is_some() { 4 } else { 0 };
    let rows = Layout::vertical([
        Constraint::Length(1),          // Scope tabs
        Constraint::Length(1),          // Scope subtitle / status banner
        Constraint::Min(4),             // Main 2-pane split (Files | Diff)
        Constraint::Length(composer_h), // Optional inline comment composer
        Constraint::Length(1),          // Footer keymap
    ])
    .split(inner);

    // Precompute split pane geometry so tab badge & effective_view_mode stay 100% consistent.
    let left_w = ((rows[2].width as usize) * 28 / 100).clamp(24, 42) as u16;
    let split = if rows[2].width >= 60 {
        Layout::horizontal([Constraint::Length(left_w), Constraint::Min(30)]).split(rows[2])
    } else {
        Layout::horizontal([Constraint::Length(0), Constraint::Min(10)]).split(rows[2])
    };
    viewer.file_list_area = split[0];
    viewer.code_area = split[1];

    // 1. Scope Tab Bar
    let mut tab_spans = Vec::new();
    let mut cur_x = rows[0].x;
    for (idx, scope) in DiffScope::ALL.iter().enumerate() {
        let count_hint = match scope {
            DiffScope::Turn => format!("({})", viewer.checkpoints.len()),
            DiffScope::Worktree => format!("({})", viewer.worktrees.len()),
            _ => String::new(),
        };
        let label = format!(" {}{count_hint} ", scope.label());
        let w = UnicodeWidthStr::width(label.as_str()) as u16;
        viewer.tab_rects[idx] = (*scope, Rect::new(cur_x, rows[0].y, w, 1));
        cur_x = cur_x.saturating_add(w + 1);
        let style = if viewer.scope == *scope {
            Style::default()
                .fg(BG)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(MUTED).bg(SURFACE)
        };
        tab_spans.push(Span::styled(label, style));
        tab_spans.push(Span::styled(" ", Style::default().bg(BG)));
    }
    let mode_badge = match (viewer.view_mode, viewer.can_split()) {
        (DiffViewMode::Unified, _) => " [Unified] ",
        (DiffViewMode::SideBySide, true) => " [Side-by-Side] ",
        (DiffViewMode::SideBySide, false) => " [Unified·窄屏] ",
    };
    tab_spans.push(Span::styled(
        mode_badge,
        Style::default().fg(TOOL).bg(SURFACE),
    ));
    frame.render_widget(
        Paragraph::new(Line::from(tab_spans)).style(Style::default().bg(BG)),
        rows[0],
    );

    // 2. Subtitle / Toast Banner
    let banner = if let Some((msg, is_warn)) = &viewer.status_msg {
        let col = if *is_warn { ROSE } else { PROMPT };
        Line::from(vec![
            Span::styled(" ◆ ", Style::default().fg(col)),
            Span::styled(
                truncate_width(msg, rows[1].width.saturating_sub(4) as usize),
                Style::default().fg(col),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(" ◈ ", Style::default().fg(ACCENT)),
            Span::styled(
                truncate_width(
                    &viewer.scope_subtitle(),
                    rows[1].width.saturating_sub(4) as usize,
                ),
                Style::default().fg(MUTED),
            ),
        ])
    };
    frame.render_widget(
        Paragraph::new(banner).style(Style::default().bg(SURFACE)),
        rows[1],
    );

    // 3. Main 2-Pane Layout: Left File List | Right Diff Code
    if split[0].width >= 18 {
        draw_file_list_pane(frame, split[0], viewer);
    }
    draw_code_diff_pane(frame, split[1], viewer);

    // 4. Optional Inline Comment Composer
    if let Some(comp) = &viewer.composer {
        draw_comment_composer(frame, rows[3], comp);
    }

    // 5. Keymap Footer (auto-compact on narrow terminals so `Esc` & `Ctrl+S` never clip)
    let compact = rows[4].width < 96;
    let sep = if compact { " · " } else { " · " };
    let mut keys: Vec<Span<'static>> = if compact {
        vec![
            Span::styled(" 1-4", Style::default().fg(ACCENT)),
            Span::styled(" 视角", Style::default().fg(SUBTLE)),
            Span::styled(sep, Style::default().fg(SUBTLE)),
            Span::styled("v", Style::default().fg(TOOL)),
            Span::styled(" 分栏", Style::default().fg(SUBTLE)),
            Span::styled(sep, Style::default().fg(SUBTLE)),
            Span::styled("h/l", Style::default().fg(MUTED)),
            Span::styled(" 焦点", Style::default().fg(SUBTLE)),
            Span::styled(sep, Style::default().fg(SUBTLE)),
            Span::styled("c", Style::default().fg(GOLD)),
            Span::styled(" 批注", Style::default().fg(SUBTLE)),
            Span::styled(sep, Style::default().fg(SUBTLE)),
        ]
    } else {
        vec![
            Span::styled(" Tab/1-4", Style::default().fg(ACCENT)),
            Span::styled(" 切视角 · ", Style::default().fg(SUBTLE)),
            Span::styled("v", Style::default().fg(TOOL)),
            Span::styled(" 分栏 · ", Style::default().fg(SUBTLE)),
            Span::styled("h/l", Style::default().fg(MUTED)),
            Span::styled(" 焦点 · ", Style::default().fg(SUBTLE)),
            Span::styled("[/]", Style::default().fg(MUTED)),
            Span::styled(" 跳Hunk · ", Style::default().fg(SUBTLE)),
            Span::styled("c", Style::default().fg(GOLD)),
            Span::styled(" 行批注 · ", Style::default().fg(SUBTLE)),
        ]
    };
    match viewer.scope {
        DiffScope::WorkingTree => {
            keys.push(Span::styled("s/S", Style::default().fg(ADD)));
            keys.push(Span::styled(" 暂存 · ", Style::default().fg(SUBTLE)));
            keys.push(Span::styled("x", Style::default().fg(ROSE)));
            keys.push(Span::styled(" 丢弃 · ", Style::default().fg(SUBTLE)));
            if !compact {
                keys.push(Span::styled("/", Style::default().fg(TOOL)));
                keys.push(Span::styled(" 过滤 · ", Style::default().fg(SUBTLE)));
            }
        }
        DiffScope::Staged => {
            keys.push(Span::styled("s/S", Style::default().fg(GOLD)));
            keys.push(Span::styled(" 撤暂存 · ", Style::default().fg(SUBTLE)));
            if !compact {
                keys.push(Span::styled("/", Style::default().fg(TOOL)));
                keys.push(Span::styled(" 过滤 · ", Style::default().fg(SUBTLE)));
            }
        }
        DiffScope::Turn => {
            keys.push(Span::styled(",/.", Style::default().fg(TOOL)));
            keys.push(Span::styled(" 切回合 · ", Style::default().fg(SUBTLE)));
        }
        DiffScope::Worktree => {
            keys.push(Span::styled(",/.", Style::default().fg(TOOL)));
            keys.push(Span::styled(" 切WT · ", Style::default().fg(SUBTLE)));
            keys.push(Span::styled("m", Style::default().fg(ADD)));
            keys.push(Span::styled(" 合并 · ", Style::default().fg(SUBTLE)));
            keys.push(Span::styled("D", Style::default().fg(ROSE)));
            keys.push(Span::styled(" 丢弃 · ", Style::default().fg(SUBTLE)));
        }
    }
    if !viewer.comments.is_empty() {
        keys.push(Span::styled(
            if compact {
                format!("^S 发{}批注", viewer.comments.len())
            } else {
                format!("Ctrl+S/F 发{}条批注", viewer.comments.len())
            },
            Style::default().fg(PROMPT).add_modifier(Modifier::BOLD),
        ));
        keys.push(Span::styled(" · ", Style::default().fg(SUBTLE)));
    }
    keys.push(Span::styled("Esc", Style::default().fg(MUTED)));
    keys.push(Span::styled(
        if compact { " 关" } else { " 关闭" },
        Style::default().fg(SUBTLE),
    ));

    frame.render_widget(
        Paragraph::new(Line::from(keys)).style(Style::default().bg(BG)),
        rows[4],
    );
}

fn draw_file_list_pane(frame: &mut Frame, area: Rect, viewer: &DiffViewer) {
    let focused = viewer.focus == DiffPaneFocus::Files;
    let border_col = if viewer.filtering_files {
        GOLD
    } else if focused {
        BORDER_FOCUS
    } else {
        BORDER
    };
    let vis = viewer.visible_file_indices();
    let title = if viewer.file_filter.trim().is_empty() {
        format!(" 文件 ({}) ", viewer.files.len())
    } else {
        format!(" 文件 ({}/{}) ", vis.len(), viewer.files.len())
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_col).bg(SURFACE))
        .title(title)
        .title_style(
            Style::default()
                .fg(if viewer.filtering_files {
                    GOLD
                } else if focused {
                    ACCENT
                } else {
                    MUTED
                })
                .add_modifier(Modifier::BOLD),
        )
        .style(Style::default().bg(SURFACE).fg(FG));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width < 6 || inner.height == 0 {
        return;
    }

    let show_filter = viewer.filtering_files || !viewer.file_filter.is_empty();
    let list_area = if show_filter && inner.height >= 2 {
        let splits = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).split(inner);
        let filter_line = if viewer.file_filter.is_empty() {
            Line::from(vec![
                Span::styled("/ ", Style::default().fg(GOLD).add_modifier(Modifier::BOLD)),
                Span::styled("过滤路径…", Style::default().fg(SUBTLE)),
                Span::styled("▍", Style::default().fg(GOLD)),
            ])
        } else {
            let mut spans = vec![
                Span::styled("/ ", Style::default().fg(GOLD).add_modifier(Modifier::BOLD)),
                Span::styled(
                    truncate_width(
                        &viewer.file_filter,
                        splits[0].width.saturating_sub(3) as usize,
                    ),
                    Style::default().fg(FG),
                ),
            ];
            if viewer.filtering_files {
                spans.push(Span::styled("▍", Style::default().fg(GOLD)));
            }
            Line::from(spans)
        };
        frame.render_widget(
            Paragraph::new(filter_line).style(Style::default().bg(CODE_BG)),
            splits[0],
        );
        splits[1]
    } else {
        inner
    };

    if vis.is_empty() {
        let empty_msg = if viewer.files.is_empty() {
            "  暂无改动文件"
        } else {
            "  无匹配文件（Esc 清除）"
        };
        frame.render_widget(
            Paragraph::new(Span::styled(empty_msg, Style::default().fg(SUBTLE)))
                .style(Style::default().bg(SURFACE)),
            list_area,
        );
        return;
    }

    let inner_w = list_area.width.saturating_sub(2) as usize;
    let show_stage_dot = viewer.scope == DiffScope::WorkingTree;
    let items: Vec<ListItem> = vis
        .iter()
        .map(|&idx| {
            let f = &viewer.files[idx];
            let (badge, bcol) = status_badge_style(f.status);
            let stage_badge = if show_stage_dot {
                match viewer.file_stage_state.get(&f.path).copied() {
                    Some(StageBadge::Full) => Some(("●", ADD)),
                    Some(StageBadge::Partial) => Some(("◎", GOLD)),
                    None => None,
                }
            } else {
                None
            };
            let prefix_w = if stage_badge.is_some() { 3 } else { 2 };
            let c_cnt = viewer.comment_count_for_file(&f.path);
            let c_tag = if c_cnt > 0 {
                format!(" ◇{c_cnt}")
            } else {
                String::new()
            };
            let stats = format!(" +{} -{}", f.additions, f.deletions);
            let right_w =
                UnicodeWidthStr::width(stats.as_str()) + UnicodeWidthStr::width(c_tag.as_str());
            let path_budget = inner_w.saturating_sub(prefix_w + right_w).max(4);
            let shown_path = truncate_middle_path(&f.path, path_budget);
            let used = prefix_w + UnicodeWidthStr::width(shown_path.as_str()) + right_w;
            let gap = inner_w.saturating_sub(used);
            let mut spans = vec![Span::styled(
                badge,
                Style::default().fg(bcol).add_modifier(Modifier::BOLD),
            )];
            if let Some((dot, dcol)) = stage_badge {
                spans.push(Span::styled(dot, Style::default().fg(dcol)));
                spans.push(Span::raw(" "));
            } else {
                spans.push(Span::raw(" "));
            }
            spans.push(Span::styled(shown_path, Style::default().fg(FG)));
            spans.push(Span::raw(" ".repeat(gap)));
            spans.push(Span::styled(
                format!(" +{}", f.additions),
                Style::default().fg(ADD),
            ));
            spans.push(Span::styled(
                format!(" -{}", f.deletions),
                Style::default().fg(DELETE),
            ));
            if !c_tag.is_empty() {
                spans.push(Span::styled(c_tag, Style::default().fg(GOLD)));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();

    let vis_selected = vis
        .iter()
        .position(|&i| i == viewer.selected_file)
        .unwrap_or(0);
    let mut state = ListState::default();
    state.select(Some(vis_selected));
    frame.render_stateful_widget(
        List::new(items)
            .style(Style::default().bg(SURFACE).fg(FG))
            .highlight_style(
                Style::default()
                    .bg(SELECT_BG)
                    .fg(FG)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol("▌ ")
            .highlight_spacing(HighlightSpacing::Always),
        list_area,
        &mut state,
    );
}

fn draw_code_diff_pane(frame: &mut Frame, area: Rect, viewer: &mut DiffViewer) {
    let focused = viewer.focus == DiffPaneFocus::Code;
    let border_col = if focused { BORDER_FOCUS } else { BORDER };
    let display_rows = viewer.build_display_rows();
    let total_rows = display_rows.len();
    let cur_hunk = viewer.current_hunk_idx();
    let (title, progress_badge, lang) = viewer
        .current_file()
        .map(|f| {
            let extra = f
                .old_path
                .as_deref()
                .map(|old| format!("{old} → "))
                .unwrap_or_default();
            let left = format!(" {extra}{} (+{} -{}) ", f.path, f.additions, f.deletions);
            let mut right_parts = Vec::new();
            if !f.hunks.is_empty() {
                let h_cur = cur_hunk.unwrap_or(0) + 1;
                right_parts.push(format!("Hunk {h_cur}/{}", f.hunks.len()));
            }
            if total_rows > 0 {
                let row_cur = viewer.cursor_row.min(total_rows - 1) + 1;
                right_parts.push(format!("{row_cur}/{total_rows}"));
            }
            if viewer.h_scroll > 0 {
                right_parts.push(format!("←col {}", viewer.h_scroll));
            }
            let badge = if right_parts.is_empty() {
                String::new()
            } else {
                format!(" {} ", right_parts.join(" · "))
            };
            (left, badge, lang_from_path(&f.path))
        })
        .unwrap_or_else(|| (" Diff 预览 ".to_owned(), String::new(), ""));

    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_col).bg(CODE_BG))
        .title(Span::styled(
            truncate_width(
                &title,
                area.width
                    .saturating_sub(4 + UnicodeWidthStr::width(progress_badge.as_str()) as u16)
                    .max(10) as usize,
            ),
            Style::default()
                .fg(if focused { TOOL } else { MUTED })
                .add_modifier(Modifier::BOLD),
        ))
        .style(Style::default().bg(CODE_BG).fg(FG));
    if !progress_badge.is_empty() && area.width >= 44 {
        block = block.title_top(
            Line::from(Span::styled(
                progress_badge,
                Style::default().fg(SUBTLE).bg(CODE_BG),
            ))
            .right_aligned(),
        );
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width < 8 || inner.height == 0 {
        return;
    }

    viewer.code_viewport_rows = inner.height as usize;

    let Some(file) = viewer.current_file() else {
        let hint = match viewer.scope {
            DiffScope::WorkingTree => {
                "工作区干净，暂无未提交改动（按 2/3/4 可切暂存区/回合快照/Worktree）"
            }
            DiffScope::Staged => "暂存区为空（在「1 工作区」按 s 可按文件或 Hunk 暂存）",
            DiffScope::Turn => "暂无 Shadow Git Tree 回合快照（与 Agent 产生文件改动后自动生成）",
            DiffScope::Worktree => {
                "暂无活跃或待审的 Worktree（并行 Fork 开启 worktree:true 后显示在此）"
            }
        };
        frame.render_widget(
            Paragraph::new(Span::styled(
                format!("  {hint}"),
                Style::default().fg(SUBTLE),
            ))
            .style(Style::default().bg(CODE_BG)),
            inner,
        );
        return;
    };

    if file.is_binary {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "  (二进制或超大文件，暂不内联文本 Diff)",
                Style::default().fg(MUTED),
            ))
            .style(Style::default().bg(CODE_BG)),
            inner,
        );
        return;
    }

    let total = total_rows;
    if total == 0 {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "  (无文本行变化)",
                Style::default().fg(SUBTLE),
            ))
            .style(Style::default().bg(CODE_BG)),
            inner,
        );
        return;
    }
    if viewer.cursor_row >= total {
        viewer.cursor_row = total - 1;
    }
    let vp = inner.height as usize;
    if viewer.cursor_row < viewer.scroll {
        viewer.scroll = viewer.cursor_row;
    } else if viewer.cursor_row >= viewer.scroll + vp {
        viewer.scroll = viewer.cursor_row + 1 - vp;
    }

    let content_w = inner.width.saturating_sub(1) as usize;
    let h_scroll = viewer.h_scroll;
    let visible_lines: Vec<Line<'static>> = display_rows
        .iter()
        .enumerate()
        .skip(viewer.scroll)
        .take(vp)
        .map(|(idx, row)| {
            let is_cursor = focused && idx == viewer.cursor_row;
            render_display_row(row, &viewer.comments, lang, h_scroll, content_w, is_cursor)
        })
        .collect();

    let content_rect = Rect::new(
        inner.x,
        inner.y,
        inner.width.saturating_sub(1),
        inner.height,
    );
    frame.render_widget(
        Paragraph::new(visible_lines).style(Style::default().bg(CODE_BG)),
        content_rect,
    );

    if total > vp {
        let sb_area = Rect::new(
            inner.x.saturating_add(inner.width.saturating_sub(1)),
            inner.y,
            1,
            inner.height,
        );
        let mut sb_state = ScrollbarState::new(total)
            .viewport_content_length(vp)
            .position(viewer.scroll);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(Some("│"))
                .thumb_symbol("┃")
                .track_style(Style::default().fg(BORDER).bg(CODE_BG))
                .thumb_style(Style::default().fg(ACCENT).bg(CODE_BG)),
            sb_area,
            &mut sb_state,
        );
    }
}

fn draw_comment_composer(frame: &mut Frame, area: Rect, comp: &CommentComposer) {
    let loc = match comp.line_no {
        Some(n) => format!("{}:{n}", comp.file_path),
        None => comp.file_path.clone(),
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(GOLD).bg(SURFACE))
        .title(Span::styled(
            format!(" ◇ 添加行级批注 · {loc} (⏎ 保存 · Esc 取消) "),
            Style::default()
                .fg(GOLD)
                .bg(SURFACE)
                .add_modifier(Modifier::BOLD),
        ))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(SURFACE).fg(FG));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let line = if comp.input.is_empty() {
        Line::from(vec![
            Span::styled("❯ ", Style::default().fg(GOLD)),
            Span::styled(
                "输入修改要求或问题，回车挂到该代码行…",
                Style::default().fg(SUBTLE),
            ),
            Span::styled("▍", Style::default().fg(GOLD)),
        ])
    } else {
        Line::from(vec![
            Span::styled("❯ ", Style::default().fg(GOLD)),
            Span::styled(comp.input.clone(), Style::default().fg(FG)),
            Span::styled("▍", Style::default().fg(GOLD)),
        ])
    };
    frame.render_widget(
        Paragraph::new(line).style(Style::default().bg(SURFACE)),
        inner,
    );
}

fn pair_hunk_side_by_side(hunk: &DiffHunk) -> Vec<(usize, Option<DiffLine>, Option<DiffLine>)> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let lines = &hunk.lines;
    while i < lines.len() {
        if lines[i].kind == DiffLineKind::Context {
            out.push((i, Some(lines[i].clone()), Some(lines[i].clone())));
            i += 1;
            continue;
        }
        let mut dels = Vec::new();
        let mut adds = Vec::new();
        while i < lines.len() && lines[i].kind == DiffLineKind::Delete {
            dels.push((i, lines[i].clone()));
            i += 1;
        }
        while i < lines.len() && lines[i].kind == DiffLineKind::Add {
            adds.push((i, lines[i].clone()));
            i += 1;
        }
        let n = dels.len().max(adds.len());
        for k in 0..n {
            let l = dels.get(k).map(|(_, d)| d.clone());
            let r = adds.get(k).map(|(_, a)| a.clone());
            let anchor = adds
                .get(k)
                .map(|(idx, _)| *idx)
                .or_else(|| dels.get(k).map(|(idx, _)| *idx))
                .unwrap_or(0);
            out.push((anchor, l, r));
        }
    }
    out
}

fn compute_unified_intraline_map(hunk: &DiffHunk) -> Vec<Option<(usize, usize)>> {
    let lines = &hunk.lines;
    let mut out = vec![None; lines.len()];
    let mut i = 0usize;
    while i < lines.len() {
        if lines[i].kind != DiffLineKind::Delete {
            i += 1;
            continue;
        }
        let del_start = i;
        while i < lines.len() && lines[i].kind == DiffLineKind::Delete {
            i += 1;
        }
        let del_end = i;
        let add_start = i;
        while i < lines.len() && lines[i].kind == DiffLineKind::Add {
            i += 1;
        }
        let add_end = i;
        let pairs = (del_end - del_start).min(add_end - add_start);
        for k in 0..pairs {
            if let Some((de, ae)) =
                compute_intraline_diff(&lines[del_start + k].text, &lines[add_start + k].text)
            {
                out[del_start + k] = Some(de);
                out[add_start + k] = Some(ae);
            }
        }
    }
    out
}

fn render_display_row(
    row: &DisplayRow,
    comments: &[DiffComment],
    lang: &str,
    h_scroll: usize,
    width: usize,
    is_cursor: bool,
) -> Line<'static> {
    let cursor_mark = if is_cursor { "▌" } else { " " };
    match row {
        DisplayRow::HunkHeader { header, .. } => {
            let bg = if is_cursor { SELECT_BG } else { SURFACE };
            let text = truncate_width(header, width.saturating_sub(2));
            let spans = vec![
                Span::styled(cursor_mark, Style::default().fg(ACCENT).bg(bg)),
                Span::styled(" ", Style::default().bg(bg)),
                Span::styled(
                    text,
                    Style::default()
                        .fg(LAVENDER)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            Line::from(pad_spans(spans, width, bg))
        }
        DisplayRow::UnifiedLine { line, emph, .. } => {
            let (bg, emph_bg, fg, sign) = match line.kind {
                DiffLineKind::Add => (
                    if is_cursor { SELECT_BG } else { DIFF_ADD_BG },
                    if is_cursor {
                        SELECT_BG
                    } else {
                        DIFF_ADD_EMPH_BG
                    },
                    ADD,
                    "+",
                ),
                DiffLineKind::Delete => (
                    if is_cursor { SELECT_BG } else { DIFF_DEL_BG },
                    if is_cursor {
                        SELECT_BG
                    } else {
                        DIFF_DEL_EMPH_BG
                    },
                    DELETE,
                    "-",
                ),
                DiffLineKind::Context => (
                    if is_cursor { SELECT_BG } else { CODE_BG },
                    CODE_BG,
                    FG,
                    " ",
                ),
            };
            let old_s = line
                .old_line
                .map(|n| format!("{n:>4}"))
                .unwrap_or_else(|| "    ".to_owned());
            let new_s = line
                .new_line
                .map(|n| format!("{n:>4}"))
                .unwrap_or_else(|| "    ".to_owned());
            let code_w = width.saturating_sub(13).max(1);
            let mut spans = vec![
                Span::styled(cursor_mark, Style::default().fg(GOLD).bg(bg)),
                Span::styled(
                    format!("{old_s} {new_s} "),
                    Style::default().fg(SUBTLE).bg(bg),
                ),
                Span::styled(
                    format!("{sign} "),
                    Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
                ),
            ];
            spans.extend(highlight_diff_line_spans(
                lang,
                &line.text,
                bg,
                *emph,
                emph_bg,
                h_scroll,
                code_w,
                line.kind == DiffLineKind::Context,
            ));
            Line::from(pad_spans(spans, width, bg))
        }
        DisplayRow::SplitLine {
            left,
            right,
            left_emph,
            right_emph,
            ..
        } => {
            let half = width.saturating_sub(3) / 2;
            let left_spans = render_half_cell(
                left.as_ref(),
                *left_emph,
                lang,
                h_scroll,
                half,
                is_cursor,
                true,
            );
            let right_spans = render_half_cell(
                right.as_ref(),
                *right_emph,
                lang,
                h_scroll,
                width.saturating_sub(half + 2),
                is_cursor,
                false,
            );
            let mut spans = vec![Span::styled(
                cursor_mark,
                Style::default()
                    .fg(GOLD)
                    .bg(if is_cursor { SELECT_BG } else { CODE_BG }),
            )];
            spans.extend(left_spans);
            spans.push(Span::styled("│", Style::default().fg(BORDER).bg(CODE_BG)));
            spans.extend(right_spans);
            Line::from(spans)
        }
        DisplayRow::CommentCard { comment_idx } => {
            let bg = if is_cursor { SELECT_BG } else { USER_BG };
            let body = comments
                .get(*comment_idx)
                .map(|c| {
                    let ln = c.line_no.map(|n| format!(":{n}")).unwrap_or_default();
                    format!(
                        "◇ 批注 #{} ({}{ln}): {}",
                        comment_idx + 1,
                        c.file_path,
                        c.note
                    )
                })
                .unwrap_or_else(|| "◇ 批注".to_owned());
            let spans = vec![
                Span::styled(cursor_mark, Style::default().fg(GOLD).bg(bg)),
                Span::styled("  ", Style::default().bg(bg)),
                Span::styled(
                    truncate_width(&body, width.saturating_sub(4)),
                    Style::default()
                        .fg(GOLD)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            Line::from(pad_spans(spans, width, bg))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_half_cell(
    line: Option<&DiffLine>,
    emph: Option<(usize, usize)>,
    lang: &str,
    h_scroll: usize,
    width: usize,
    is_cursor: bool,
    is_left: bool,
) -> Vec<Span<'static>> {
    let Some(l) = line else {
        let bg = if is_cursor { SELECT_BG } else { CODE_BG };
        return vec![Span::styled(" ".repeat(width), Style::default().bg(bg))];
    };
    let (bg, emph_bg, sign_col, sign) = match l.kind {
        DiffLineKind::Delete => (
            if is_cursor { SELECT_BG } else { DIFF_DEL_BG },
            if is_cursor {
                SELECT_BG
            } else {
                DIFF_DEL_EMPH_BG
            },
            DELETE,
            "-",
        ),
        DiffLineKind::Add => (
            if is_cursor { SELECT_BG } else { DIFF_ADD_BG },
            if is_cursor {
                SELECT_BG
            } else {
                DIFF_ADD_EMPH_BG
            },
            ADD,
            "+",
        ),
        DiffLineKind::Context => (
            if is_cursor { SELECT_BG } else { CODE_BG },
            CODE_BG,
            SUBTLE,
            " ",
        ),
    };
    let num = if is_left {
        l.old_line.or(l.new_line)
    } else {
        l.new_line.or(l.old_line)
    };
    let num_s = num
        .map(|n| format!("{n:>4} "))
        .unwrap_or_else(|| "     ".to_owned());
    let code_w = width.saturating_sub(7).max(1);
    let mut spans = vec![
        Span::styled(num_s, Style::default().fg(SUBTLE).bg(bg)),
        Span::styled(
            format!("{sign} "),
            Style::default()
                .fg(sign_col)
                .bg(bg)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    spans.extend(highlight_diff_line_spans(
        lang,
        &l.text,
        bg,
        emph,
        emph_bg,
        h_scroll,
        code_w,
        l.kind == DiffLineKind::Context,
    ));
    pad_spans(spans, width, bg)
}

fn collect_snippet(hunk: &DiffHunk, center_idx: usize) -> String {
    if hunk.lines.is_empty() {
        return String::new();
    }
    let start = center_idx.saturating_sub(1);
    let end = (center_idx + 2).min(hunk.lines.len());
    let mut out = Vec::new();
    for line in &hunk.lines[start..end] {
        let prefix = match line.kind {
            DiffLineKind::Context => ' ',
            DiffLineKind::Add => '+',
            DiffLineKind::Delete => '-',
        };
        out.push(format!("{prefix}{}", line.text));
    }
    out.join("\n")
}

fn status_badge_style(kind: GitFileKind) -> (&'static str, Color) {
    match kind {
        GitFileKind::Modified => ("M", GOLD),
        GitFileKind::Added => ("A", ADD),
        GitFileKind::Deleted => ("D", DELETE),
        GitFileKind::Renamed => ("R", TOOL),
        GitFileKind::Untracked => ("?", PROMPT),
        GitFileKind::Conflicted => ("!", ROSE),
    }
}

fn rect_contains(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x.saturating_add(r.width) && y >= r.y && y < r.y.saturating_add(r.height)
}

// ---------------------------------------------------------------------------
// 4-Preset Independent Read-Only `/review` Modal
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewStep {
    SelectPreset,
    SelectCommit,
    InputCustom,
}

#[derive(Clone, Debug)]
pub struct ReviewPicker {
    pub repo_root: PathBuf,
    pub status: GitRepoStatus,
    pub base_branch: Option<String>,
    pub recent_commits: Vec<GitCommitSummary>,
    pub step: ReviewStep,
    pub selected_preset: usize,
    pub selected_commit: usize,
    pub custom_focus: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewPickerAction {
    None,
    Close,
    DispatchReview {
        prompt: String,
        display_label: String,
    },
    Error(String),
}

impl ReviewPicker {
    pub fn open(workspace_root: &Path) -> Result<Self, String> {
        let status = git::inspect_repo_status(workspace_root)
            .ok_or_else(|| "当前工作区不是 Git 仓库，无法执行 `/review`".to_owned())?;
        let base = git::default_base_branch(&status.repo_root);
        let base_branch = (!base.trim().is_empty()).then_some(base);
        let recent_commits = git::list_recent_commits(&status.repo_root, 15);
        Ok(Self {
            repo_root: status.repo_root.clone(),
            status,
            base_branch,
            recent_commits,
            step: ReviewStep::SelectPreset,
            selected_preset: 0,
            selected_commit: 0,
            custom_focus: String::new(),
        })
    }

    pub fn handle_paste(&mut self, text: &str) {
        if self.step == ReviewStep::InputCustom {
            self.custom_focus.push_str(&text.replace(['\r', '\n'], " "));
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> ReviewPickerAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match self.step {
            ReviewStep::SelectPreset => match key.code {
                KeyCode::Esc => ReviewPickerAction::Close,
                KeyCode::Up | KeyCode::Char('k') => {
                    self.selected_preset = (self.selected_preset + 3) % 4;
                    ReviewPickerAction::None
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.selected_preset = (self.selected_preset + 1) % 4;
                    ReviewPickerAction::None
                }
                KeyCode::Char('1') => self.activate_preset(0),
                KeyCode::Char('2') => self.activate_preset(1),
                KeyCode::Char('3') => self.activate_preset(2),
                KeyCode::Char('4') => self.activate_preset(3),
                KeyCode::Enter => self.activate_preset(self.selected_preset),
                _ => ReviewPickerAction::None,
            },
            ReviewStep::SelectCommit => match key.code {
                KeyCode::Esc | KeyCode::Left => {
                    self.step = ReviewStep::SelectPreset;
                    ReviewPickerAction::None
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    if !self.recent_commits.is_empty() {
                        self.selected_commit = if self.selected_commit == 0 {
                            self.recent_commits.len() - 1
                        } else {
                            self.selected_commit - 1
                        };
                    }
                    ReviewPickerAction::None
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if !self.recent_commits.is_empty() {
                        self.selected_commit =
                            (self.selected_commit + 1) % self.recent_commits.len();
                    }
                    ReviewPickerAction::None
                }
                KeyCode::Enter => {
                    let Some(commit) = self.recent_commits.get(self.selected_commit).cloned()
                    else {
                        return ReviewPickerAction::Error("暂无可选 Commit".into());
                    };
                    match git::load_commit_diff(&self.repo_root, &commit.sha) {
                        Ok(files) if !files.is_empty() => {
                            let scope = format!(
                                "指定 Commit `{} {}`（作者：{}，{}）",
                                commit.short_sha,
                                commit.subject,
                                commit.author,
                                commit.relative_time
                            );
                            let prompt = build_independent_review_prompt(&scope, &files, None);
                            ReviewPickerAction::DispatchReview {
                                prompt,
                                display_label: format!("/review commit {}", commit.short_sha),
                            }
                        }
                        Ok(_) => ReviewPickerAction::Error(format!(
                            "Commit `{}` 无文本代码变更",
                            commit.short_sha
                        )),
                        Err(e) => ReviewPickerAction::Error(e),
                    }
                }
                _ => ReviewPickerAction::None,
            },
            ReviewStep::InputCustom => match key.code {
                KeyCode::Esc => {
                    self.step = ReviewStep::SelectPreset;
                    ReviewPickerAction::None
                }
                KeyCode::Backspace => {
                    self.custom_focus.pop();
                    ReviewPickerAction::None
                }
                KeyCode::Char(c) if !ctrl => {
                    self.custom_focus.push(c);
                    ReviewPickerAction::None
                }
                KeyCode::Enter => {
                    let focus = self.custom_focus.trim().to_owned();
                    if focus.is_empty() {
                        return ReviewPickerAction::None;
                    }
                    let files = git::load_working_tree_diff(&self.repo_root, true);
                    let scope =
                        format!("当前工作区自定义专项审阅（分支 `{}`）", self.status.branch);
                    let prompt = build_independent_review_prompt(&scope, &files, Some(&focus));
                    ReviewPickerAction::DispatchReview {
                        prompt,
                        display_label: format!("/review 自定义：{focus}"),
                    }
                }
                _ => ReviewPickerAction::None,
            },
        }
    }

    fn activate_preset(&mut self, idx: usize) -> ReviewPickerAction {
        match idx {
            0 => {
                let files = git::load_working_tree_diff(&self.repo_root, true);
                if files.is_empty() {
                    return ReviewPickerAction::Error(
                        "当前工作区干净，暂无未提交改动可审阅".into(),
                    );
                }
                let scope = format!(
                    "当前工作区全部未提交改动（含暂存与未跟踪文件 · 分支 `{}`）",
                    self.status.branch
                );
                let prompt = build_independent_review_prompt(&scope, &files, None);
                ReviewPickerAction::DispatchReview {
                    prompt,
                    display_label: "/review 未提交改动".into(),
                }
            }
            1 => {
                let Some(base) = self.base_branch.clone() else {
                    return ReviewPickerAction::Error(
                        "未检测到主干基准分支（main / master / origin/main）".into(),
                    );
                };
                match git::load_branch_diff(&self.repo_root, &base) {
                    Ok((merge_base, files)) if !files.is_empty() => {
                        let mb_short: String = merge_base.chars().take(8).collect();
                        let scope = format!(
                            "PR 分支差异 `{}..HEAD`（严格 merge-base `{mb_short}` 对比 `{base}`，不含脏工作区）",
                            self.status.branch
                        );
                        let prompt = build_independent_review_prompt(&scope, &files, None);
                        ReviewPickerAction::DispatchReview {
                            prompt,
                            display_label: format!("/review 分支 {} vs {base}", self.status.branch),
                        }
                    }
                    Ok(_) => ReviewPickerAction::Error(format!(
                        "当前分支 `{}` 相对 `{base}` 尚无已提交差异",
                        self.status.branch
                    )),
                    Err(e) => ReviewPickerAction::Error(e),
                }
            }
            2 => {
                if self.recent_commits.is_empty() {
                    ReviewPickerAction::Error("仓库尚无历史 Commit".into())
                } else {
                    self.step = ReviewStep::SelectCommit;
                    ReviewPickerAction::None
                }
            }
            _ => {
                self.step = ReviewStep::InputCustom;
                ReviewPickerAction::None
            }
        }
    }
}

pub fn build_independent_review_prompt(
    scope_desc: &str,
    files: &[DiffFile],
    custom_focus: Option<&str>,
) -> String {
    let total_add: usize = files.iter().map(|f| f.additions).sum();
    let total_del: usize = files.iter().map(|f| f.deletions).sum();
    let file_index: String = if files.is_empty() {
        "（无直接工作区 diff，请按关注点直接只读检索仓库代码）".to_owned()
    } else {
        files
            .iter()
            .map(|f| {
                format!(
                    "- `{}` [{}] (+{} -{})",
                    f.path,
                    f.status.badge(),
                    f.additions,
                    f.deletions
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let excerpt = git::render_diff_files_excerpt(files, 14_000);
    let focus_block = custom_focus
        .map(|f| format!("\n## 用户指定重点关注\n{f}\n"))
        .unwrap_or_default();

    format!(
        r#"[Independent Read-Only Code Review]
请执行一次**完全独立、只读**的工程级代码审阅（严禁修改任何文件；若你有 `session_open` 工具，请优先以 `read_only: true` 发起干净的独立审阅子窗口，以消除原上下文确认偏见）。

## 审阅范围
- 目标：{scope_desc}
- 变更概览：{} 个文件（+{total_add} -{total_del}）
{file_index}
{focus_block}
## 输出规范（严格按优先级分级，避免空泛夸赞）
1. **P0（阻断 / 安全 / 数据损坏 / 并发死锁 / 崩溃）**：必须列出精确 `file:line`、根因、触发路径与最小修复建议。
2. **P1（逻辑 Bug / 边界遗漏 / 接口契约破坏）**：列出精确 `file:line` 与复现条件。
3. **P2（可维护性 / 性能隐患 / 缺失测试）**：仅保留高价值项。
4. 若整体无实质缺陷，直接简明给出 **LGTM** 并列出剩余验证/测试建议。

## Diff 摘录
```diff
{excerpt}
```"#,
        files.len()
    )
}

pub fn draw_review_picker(frame: &mut Frame, area: Rect, picker: &ReviewPicker) {
    let width = 80.min(area.width.saturating_sub(2));
    let height = match picker.step {
        ReviewStep::SelectPreset => 13,
        ReviewStep::SelectCommit => ((picker.recent_commits.len().max(1) as u16) + 6).clamp(8, 18),
        ReviewStep::InputCustom => 9,
    }
    .min(area.height.saturating_sub(2));
    if width < 32 || height < 7 {
        return;
    }
    let dialog = centered_rect(area, width, height);
    frame.render_widget(Clear, dialog);

    let title = match picker.step {
        ReviewStep::SelectPreset => " ◆ 独立只读代码审阅 (/review) ",
        ReviewStep::SelectCommit => " ◆ 选择要审阅的 Commit ",
        ReviewStep::InputCustom => " ◆ 输入专项审阅关注点 ",
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(PROMPT).bg(SURFACE))
        .title(Span::styled(
            title,
            Style::default()
                .fg(GOLD)
                .bg(SURFACE)
                .add_modifier(Modifier::BOLD),
        ))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(SURFACE).fg(FG));
    let inner = block.inner(dialog);
    frame.render_widget(block, dialog);
    if inner.height < 4 || inner.width < 12 {
        return;
    }

    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .split(inner);

    let meta = format!(
        "◈ {}  ·  未提交 {} 文件 (+{} -{})",
        picker.status.branch,
        picker.status.files.len(),
        picker.status.total_additions,
        picker.status.total_deletions
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_width(&meta, rows[0].width as usize),
            Style::default().fg(MUTED),
        ))
        .style(Style::default().bg(SURFACE)),
        rows[0],
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(rows[1].width as usize),
            Style::default().fg(BORDER),
        ))
        .style(Style::default().bg(SURFACE)),
        rows[1],
    );

    match picker.step {
        ReviewStep::SelectPreset => {
            let base_label = picker
                .base_branch
                .as_deref()
                .map(|b| format!("对比基准分支 `{b}` (严格 merge-base..HEAD)"))
                .unwrap_or_else(|| "对比主干基准分支（未检测到 main/master）".to_owned());
            let presets = [
                (
                    "1  未提交改动",
                    format!(
                        "审阅当前工作区 + 暂存区 + 未跟踪文件（{} 个文件）",
                        picker.status.files.len()
                    ),
                ),
                ("2  PR 分支差异", base_label),
                (
                    "3  指定 Commit",
                    format!(
                        "从最近 {} 次提交中选择某次独立审阅",
                        picker.recent_commits.len()
                    ),
                ),
                (
                    "4  自定义审阅重点",
                    "指定安全 / 并发 / 性能 / 架构等专项关注指令".to_owned(),
                ),
            ];
            let head_col = 20usize;
            let desc_room = (rows[2].width as usize)
                .saturating_sub(2 + head_col + 1)
                .max(8);
            let items: Vec<ListItem> = presets
                .iter()
                .map(|(head, desc)| {
                    let pad = head_col.saturating_sub(UnicodeWidthStr::width(*head));
                    ListItem::new(Line::from(vec![
                        Span::styled(
                            *head,
                            Style::default().fg(PROMPT).add_modifier(Modifier::BOLD),
                        ),
                        Span::raw(" ".repeat(pad.max(1))),
                        Span::styled(truncate_width(desc, desc_room), Style::default().fg(MUTED)),
                    ]))
                })
                .collect();
            let mut st = ListState::default();
            st.select(Some(picker.selected_preset));
            frame.render_stateful_widget(
                List::new(items)
                    .style(Style::default().bg(SURFACE).fg(FG))
                    .highlight_style(
                        Style::default()
                            .bg(SELECT_BG)
                            .fg(FG)
                            .add_modifier(Modifier::BOLD),
                    )
                    .highlight_symbol("▌ ")
                    .highlight_spacing(HighlightSpacing::Always),
                rows[2],
                &mut st,
            );
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("↑↓/1-4", Style::default().fg(MUTED)),
                    Span::styled(" 选择  ·  ", Style::default().fg(SUBTLE)),
                    Span::styled("⏎", Style::default().fg(MUTED)),
                    Span::styled(" 发起只读审阅  ·  ", Style::default().fg(SUBTLE)),
                    Span::styled("Esc", Style::default().fg(MUTED)),
                    Span::styled(" 关闭", Style::default().fg(SUBTLE)),
                ]))
                .style(Style::default().bg(SURFACE)),
                rows[3],
            );
        }
        ReviewStep::SelectCommit => {
            let items: Vec<ListItem> = picker
                .recent_commits
                .iter()
                .map(|c| {
                    let meta_right = format!(" {}", c.relative_time);
                    let subj_room = rows[2]
                        .width
                        .saturating_sub(12 + UnicodeWidthStr::width(meta_right.as_str()) as u16)
                        as usize;
                    ListItem::new(Line::from(vec![
                        Span::styled(
                            format!("{} ", c.short_sha),
                            Style::default().fg(GOLD).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            truncate_width(&c.subject, subj_room.max(8)),
                            Style::default().fg(FG),
                        ),
                        Span::styled(meta_right, Style::default().fg(SUBTLE)),
                    ]))
                })
                .collect();
            let mut st = ListState::default();
            st.select(Some(
                picker
                    .selected_commit
                    .min(picker.recent_commits.len().saturating_sub(1)),
            ));
            frame.render_stateful_widget(
                List::new(items)
                    .style(Style::default().bg(SURFACE).fg(FG))
                    .highlight_style(
                        Style::default()
                            .bg(SELECT_BG)
                            .fg(FG)
                            .add_modifier(Modifier::BOLD),
                    )
                    .highlight_symbol("▌ ")
                    .highlight_spacing(HighlightSpacing::Always),
                rows[2],
                &mut st,
            );
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("↑↓", Style::default().fg(MUTED)),
                    Span::styled(" 选择提交  ·  ", Style::default().fg(SUBTLE)),
                    Span::styled("⏎", Style::default().fg(MUTED)),
                    Span::styled(" 审阅  ·  ", Style::default().fg(SUBTLE)),
                    Span::styled("Esc", Style::default().fg(MUTED)),
                    Span::styled(" 返回", Style::default().fg(SUBTLE)),
                ]))
                .style(Style::default().bg(SURFACE)),
                rows[3],
            );
        }
        ReviewStep::InputCustom => {
            let prompt_line = if picker.custom_focus.is_empty() {
                Line::from(vec![
                    Span::styled("❯ ", Style::default().fg(PROMPT)),
                    Span::styled(
                        "例如：重点审查并发锁、路径越权防护与错误处理…",
                        Style::default().fg(SUBTLE),
                    ),
                    Span::styled("▍", Style::default().fg(PROMPT)),
                ])
            } else {
                Line::from(vec![
                    Span::styled("❯ ", Style::default().fg(PROMPT)),
                    Span::styled(picker.custom_focus.clone(), Style::default().fg(FG)),
                    Span::styled("▍", Style::default().fg(PROMPT)),
                ])
            };
            frame.render_widget(
                Paragraph::new(prompt_line).style(Style::default().bg(SURFACE)),
                rows[2],
            );
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("⏎", Style::default().fg(MUTED)),
                    Span::styled(" 发起专项只读审阅  ·  ", Style::default().fg(SUBTLE)),
                    Span::styled("Esc", Style::default().fg(MUTED)),
                    Span::styled(" 返回", Style::default().fg(SUBTLE)),
                ]))
                .style(Style::default().bg(SURFACE)),
                rows[3],
            );
        }
    }
}

fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect::new(x, y, width.min(area.width), height.min(area.height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    fn sample_diff_file() -> DiffFile {
        let raw = "\
diff --git a/src/lib.rs b/src/lib.rs
index 1111111..2222222 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,4 +1,5 @@
 pub fn greet(name: &str) -> String {
-    format!(\"hi {name}\")
+    let clean = name.trim();
+    format!(\"hello {clean}\")
 }
";
        git::parse_unified_diff(raw, false).pop().unwrap()
    }

    fn buffer_to_text(buf: &ratatui::buffer::Buffer) -> String {
        let mut out = String::new();
        let area = buf.area;
        for y in area.y..area.y + area.height {
            let mut x = area.x;
            while x < area.x + area.width {
                let sym = buf[(x, y)].symbol();
                out.push_str(sym);
                let w = UnicodeWidthStr::width(sym).max(1) as u16;
                x = x.saturating_add(w);
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn diff_viewer_renders_unified_and_side_by_side_and_formats_inline_comments() {
        let mut viewer = DiffViewer::from_fixture(
            PathBuf::from("/tmp/demo"),
            "feat/git-ux",
            vec![sample_diff_file()],
        );
        viewer.comments.push(DiffComment {
            scope_label: "1 工作区".into(),
            file_path: "src/lib.rs".into(),
            hunk_idx: 0,
            hunk_header: "@@ -1,4 +1,5 @@".into(),
            line_no: Some(2),
            line_kind: DiffLineKind::Add,
            code_snippet: "-    format!(\"hi {name}\")\n+    let clean = name.trim();".into(),
            note: "当 name 全为空白时应返回默认称呼".into(),
        });

        let prompt = viewer.format_comments_prompt().expect("formatted prompt");
        assert!(prompt.contains("src/lib.rs:2"));
        assert!(prompt.contains("当 name 全为空白时应返回默认称呼"));
        assert!(prompt.contains("let clean = name.trim();"));

        // Unified render
        let backend = TestBackend::new(110, 28);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| draw_diff_viewer(f, f.area(), &mut viewer))
            .unwrap();
        let unified_txt = buffer_to_text(term.backend().buffer());
        assert!(
            unified_txt.contains("GIT DIFF 审阅工作台"),
            "rendered:\n{unified_txt}"
        );
        assert!(
            unified_txt.contains("src/lib.rs"),
            "rendered:\n{unified_txt}"
        );
        assert!(unified_txt.contains("批注 #1"), "rendered:\n{unified_txt}");

        // Side-by-Side render pairs deletion & addition cleanly
        viewer.view_mode = DiffViewMode::SideBySide;
        term.draw(|f| draw_diff_viewer(f, f.area(), &mut viewer))
            .unwrap();
        let sbs_txt = buffer_to_text(term.backend().buffer());
        assert!(sbs_txt.contains("[Side-by-Side]"), "rendered:\n{sbs_txt}");
        assert!(
            sbs_txt.contains("format!(\"hi {name}\")"),
            "rendered:\n{sbs_txt}"
        );
        assert!(
            sbs_txt.contains("let clean = name.trim()"),
            "rendered:\n{sbs_txt}"
        );

        // Verify double-press `x` guard arms pending_confirm without immediate destructive run
        viewer.arm_discard_confirm();
        assert!(viewer.pending_confirm.is_some());
    }

    #[test]
    fn review_picker_renders_four_presets_cleanly() {
        let picker = ReviewPicker {
            repo_root: PathBuf::from("/tmp/demo"),
            status: GitRepoStatus {
                repo_root: PathBuf::from("/tmp/demo"),
                branch: "feat/review".into(),
                head_short: "abc1234".into(),
                is_worktree: false,
                ahead: 1,
                behind: 0,
                files: Vec::new(),
                total_additions: 12,
                total_deletions: 3,
                worktrees: Vec::new(),
            },
            base_branch: Some("main".into()),
            recent_commits: vec![GitCommitSummary {
                sha: "abc123456789".into(),
                short_sha: "abc1234".into(),
                subject: "feat: add diff workbench".into(),
                author: "dev".into(),
                relative_time: "5 minutes ago".into(),
            }],
            step: ReviewStep::SelectPreset,
            selected_preset: 1,
            selected_commit: 0,
            custom_focus: String::new(),
        };
        let backend = TestBackend::new(96, 26);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| draw_review_picker(f, f.area(), &picker))
            .unwrap();
        let txt = buffer_to_text(term.backend().buffer());
        assert!(txt.contains("独立只读代码审阅"), "rendered:\n{txt}");
        assert!(txt.contains("未提交改动"), "rendered:\n{txt}");
        assert!(txt.contains("PR 分支差异"), "rendered:\n{txt}");
        assert!(txt.contains("指定 Commit"), "rendered:\n{txt}");
        assert!(txt.contains("自定义审阅重点"), "rendered:\n{txt}");
    }

    #[test]
    fn review_prompt_includes_priority_rubric_and_diff_excerpt() {
        let prompt = build_independent_review_prompt(
            "PR 分支差异 feat..HEAD",
            &[sample_diff_file()],
            Some("检查空字符串边界"),
        );
        assert!(prompt.contains("Independent Read-Only Code Review"));
        assert!(prompt.contains("read_only: true"));
        assert!(prompt.contains("P0"));
        assert!(prompt.contains("检查空字符串边界"));
        assert!(prompt.contains("src/lib.rs"));
    }
}
