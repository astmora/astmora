mod diff_viewer;
mod modals;
mod sidebar;
mod sub_dock;
mod transcript;

pub(crate) use astmora_tui_kit::{editor, highlight, history, markdown, theme};

use std::{
    collections::{HashMap, HashSet},
    io::{self, Stdout, Write},
    path::PathBuf,
    time::{Duration, Instant},
};

use base64::Engine as _;
use chrono::{Local, Utc};
use crossterm::{
    event::{
        DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
        MouseEventKind,
    },
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use futures::StreamExt;
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{
        Block, BorderType, Borders, Padding, Paragraph, Scrollbar, ScrollbarOrientation,
        ScrollbarState,
    },
    Frame, Terminal,
};
use serde_json::Value;
use tokio::sync::mpsc;
use unicode_width::UnicodeWidthStr;

use astmora_core::{
    domain::{
        BoardDag, DagNodeStatus, HistoryRow, HubTask, HubTaskKind, HubTaskStatus, Schedule,
        SessionKind, WindowAttention, MAIN_SESSION_ID,
    },
    llm::{ImageAttachment, LlmHub},
    runtime::{
        git, ApprovalDecision, BroadcastEvent, ContextBudget, ForkRunRecord, ForkRunStatus,
        GitRepoStatus, PermissionMode, Runtime, RuntimeEvent, SecurityPolicy, TurnRequest,
        WorktreeRecord, WorktreeStatus,
    },
};

use diff_viewer::{
    build_independent_review_prompt, draw_diff_viewer, draw_review_picker, DiffScope, DiffViewer,
    DiffViewerAction, ReviewPicker, ReviewPickerAction,
};
use editor::Draft;
use markdown::{render_body, wrap_text};
use modals::{
    api_model_prefix_group, draw_agent_picker, draw_approval_modal, draw_at_popup,
    draw_blueprint_picker, draw_model_picker, draw_palette, draw_rewind_picker,
    draw_session_picker, draw_slash_popup, draw_welcome, extract_at_query, match_at_files,
    matching_slashes, normalize_model_value, shorten_home, truncate_width, AgentChoice,
    AgentPicker, ApprovalModal, BlueprintChoice, BlueprintPicker, ModelChoice, ModelChoiceKind,
    ModelPicker, ModelTab, Palette, PaletteAction, RewindChoice, RewindPicker, SessionChoice,
    SessionPicker, SlashSpec, WelcomeInfo,
};
use sidebar::*;
use sub_dock::*;
use theme::*;
use transcript::*;

const MIN_EDITOR_ROWS: u16 = 2;
const MAX_EDITOR_ROWS: u16 = 8;
const EDITOR_HORIZONTAL_PAD: u16 = 1;
const EDITOR_TOP_PAD: u16 = 1;
const PROMPT_WIDTH: u16 = 2;
const SPINNER_FRAMES: &[&str] = &["○", "◎", "●", "◎"];
const THINK_FRAMES: &[&str] = &["◇", "◈", "◆", "◈"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepState {
    Running,
    Done,
    Failed,
}

#[derive(Clone, Debug)]
enum DiffRow {
    Add(String),
    Delete(String),
    Context(String),
}

#[derive(Clone, Debug)]
struct DiffBlock {
    path: String,
    additions: usize,
    deletions: usize,
    rows: Vec<DiffRow>,
}

#[derive(Clone, Debug)]
struct Trace {
    key: String,
    state: StepState,
}

#[derive(Clone, Debug)]
struct Note {
    who: String,
    text: String,
    trace: Option<Trace>,
    summary: Option<String>,
    arguments: Option<String>,
    diff: Option<DiffBlock>,
    output: Option<String>,
    streaming: bool,
    at: Option<String>,
    expanded: Option<bool>,
    compaction: bool,
    is_error: bool,
    started_at: Option<Instant>,
    duration_ms: Option<u64>,
}

impl Note {
    fn user(text: String, at: Option<String>) -> Self {
        Self {
            who: "你".to_owned(),
            text,
            trace: None,
            summary: None,
            arguments: None,
            diff: None,
            output: None,
            streaming: false,
            at,
            expanded: None,
            compaction: false,
            is_error: false,
            started_at: None,
            duration_ms: None,
        }
    }

    fn assistant(agent_id: &str, text: String, streaming: bool, at: Option<String>) -> Self {
        Self {
            who: agent_id.to_owned(),
            text,
            trace: None,
            summary: None,
            arguments: None,
            diff: None,
            output: None,
            streaming,
            at,
            expanded: None,
            compaction: false,
            is_error: false,
            started_at: None,
            duration_ms: None,
        }
    }

    fn system(text: String) -> Self {
        Self {
            who: String::new(),
            text,
            trace: None,
            summary: None,
            arguments: None,
            diff: None,
            output: None,
            streaming: false,
            at: None,
            expanded: None,
            compaction: false,
            is_error: false,
            started_at: None,
            duration_ms: None,
        }
    }

    fn error(text: String) -> Self {
        Self {
            who: String::new(),
            text,
            trace: None,
            summary: None,
            arguments: None,
            diff: None,
            output: None,
            streaming: false,
            at: None,
            expanded: None,
            compaction: false,
            is_error: true,
            started_at: None,
            duration_ms: None,
        }
    }

    fn thinking(key: String, text: String, state: StepState) -> Self {
        Self {
            who: String::new(),
            text,
            trace: Some(Trace { key, state }),
            summary: None,
            arguments: None,
            diff: None,
            output: None,
            streaming: false,
            at: None,
            expanded: None,
            compaction: false,
            is_error: false,
            started_at: (state == StepState::Running).then(Instant::now),
            duration_ms: None,
        }
    }

    fn tool(
        call_id: String,
        name: String,
        summary: Option<String>,
        arguments: Option<String>,
        diff: Option<DiffBlock>,
        state: StepState,
    ) -> Self {
        Self {
            who: String::new(),
            text: name,
            trace: Some(Trace {
                key: call_id,
                state,
            }),
            summary,
            arguments,
            diff,
            output: None,
            streaming: false,
            at: None,
            expanded: None,
            compaction: false,
            is_error: false,
            started_at: (state == StepState::Running).then(Instant::now),
            duration_ms: None,
        }
    }

    fn compacted(text: String) -> Self {
        Self {
            who: String::new(),
            text,
            trace: None,
            summary: None,
            arguments: None,
            diff: None,
            output: None,
            streaming: false,
            at: Some(now_hhmm()),
            expanded: None,
            compaction: true,
            is_error: false,
            started_at: None,
            duration_ms: None,
        }
    }
}

struct InputHistory {
    lines: Vec<String>,
    at: Option<usize>,
    saved: String,
    path: Option<PathBuf>,
}

impl InputHistory {
    fn load() -> Self {
        Self {
            lines: history::load(),
            at: None,
            saved: String::new(),
            path: history::path(),
        }
    }

    #[cfg(test)]
    fn empty() -> Self {
        Self {
            lines: Vec::new(),
            at: None,
            saved: String::new(),
            path: None,
        }
    }

    fn push(&mut self, text: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.lines.last().map(String::as_str) != Some(trimmed) {
            self.lines.push(trimmed.to_owned());
            if self.lines.len() > history::MAX_LINES {
                let drop_n = self.lines.len() - history::MAX_LINES;
                self.lines.drain(0..drop_n);
            }
        }
        self.at = None;
        self.saved.clear();
        if let Some(path) = &self.path {
            history::push_to(path, trimmed);
        }
    }

    fn prev(&mut self, draft: &mut Draft) {
        if self.lines.is_empty() {
            return;
        }
        let next = match self.at {
            None => {
                self.saved = draft.text.clone();
                self.lines.len() - 1
            }
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.at = Some(next);
        draft.set_text(&self.lines[next]);
    }

    fn next(&mut self, draft: &mut Draft) {
        let Some(curr) = self.at else {
            return;
        };
        if curr + 1 >= self.lines.len() {
            self.at = None;
            draft.set_text(&self.saved);
        } else {
            let next = curr + 1;
            self.at = Some(next);
            draft.set_text(&self.lines[next]);
        }
    }
}

const SIDEBAR_MIN_WIDTH: u16 = 26;
const SIDEBAR_MAX_WIDTH: u16 = 72;
const SIDEBAR_COMPACT_WIDTH: u16 = 32;
const SIDEBAR_WIDE_WIDTH: u16 = 48;
const SIDEBAR_RESIZE_STEP: u16 = 4;
const SIDEBAR_MIN_TERMINAL_WIDTH: u16 = 96;
const SIDEBAR_MIN_CHAT_WIDTH: u16 = 36;

#[derive(Clone, Debug, PartialEq, Eq)]
enum SidebarGitHit {
    WorkingTree(Option<String>),
    Worktree,
}

struct TelemetrySnapshot {
    budget: Option<ContextBudget>,
    plugins: Vec<String>,
    forks: Vec<ForkRunRecord>,
    hub_tasks: Vec<HubTask>,
    window_attention: Option<WindowAttention>,
    active_dags: Vec<BoardDag>,
    archived_dag_count: usize,
    schedules: Vec<Schedule>,
    active_background_jobs: usize,
    tool_providers: usize,
    hooks: usize,
    checkpoint_count: usize,
    mcp_bridge_ready: bool,
    is_hub: bool,
    version: String,
    last_usage_tokens: Option<(u32, u32)>,
    git_status: Option<GitRepoStatus>,
    worktrees: Vec<WorktreeRecord>,
    permission_mode: PermissionMode,
}

struct Screen {
    agent_id: String,
    session_id: String,
    model_override: Option<String>,
    default_model: String,
    workspace_root: PathBuf,
    notes: Vec<Note>,
    draft: Draft,
    pending_images: Vec<(String, ImageAttachment)>,
    workspace_files: Vec<String>,
    workspace_files_at: Option<Instant>,
    at_selected: usize,
    at_dismissed: bool,
    history: InputHistory,
    scroll: u16,
    follow: bool,
    busy: bool,
    turn: u64,
    turn_started_at: Option<Instant>,
    view_rows: u16,
    chat_area: Rect,
    sidebar_area: Rect,
    sidebar_width: Option<u16>,
    sidebar_scroll: u16,
    sidebar_max_scroll: u16,
    sidebar_git_hits: Vec<(usize, SidebarGitHit)>,
    resizing_sidebar: bool,
    last_total_width: u16,
    sub_windows: Vec<SubWindow>,
    show_sub_dock: bool,
    sub_dock_dismissed: bool,
    sub_dock_height: u16,
    sub_dock_area: Rect,
    sub_dock_offset: usize,
    resizing_sub_dock: bool,
    last_chat_height: u16,
    jump_pill: Option<Rect>,
    note_ranges: Vec<(std::ops::Range<usize>, usize, usize)>,
    show_sidebar: bool,
    expand_steps: bool,
    mouse_capture: bool,
    slash_selected: usize,
    slash_dismissed: bool,
    palette: Option<Palette>,
    agent_picker: Option<AgentPicker>,
    blueprint_picker: Option<BlueprintPicker>,
    model_picker: Option<ModelPicker>,
    session_picker: Option<SessionPicker>,
    rewind_picker: Option<RewindPicker>,
    diff_viewer: Option<DiffViewer>,
    review_picker: Option<ReviewPicker>,
    approval_queue: Vec<ApprovalModal>,
    probing_acp: HashSet<String>,
    acp_probe_tx: Option<mpsc::UnboundedSender<String>>,
    telemetry: TelemetrySnapshot,
    toast: Option<(String, Instant)>,
    tick: u64,
    quit_hint: Option<Instant>,
    esc_rewind_hint: Option<Instant>,
    should_quit: bool,
}

impl Screen {
    fn new(
        agent_id: String,
        model_override: Option<String>,
        default_model: String,
        workspace_root: PathBuf,
        version: String,
        history: InputHistory,
    ) -> Self {
        Self {
            agent_id,
            session_id: MAIN_SESSION_ID.to_owned(),
            model_override,
            default_model,
            workspace_root,
            notes: Vec::new(),
            draft: Draft::default(),
            pending_images: Vec::new(),
            workspace_files: Vec::new(),
            workspace_files_at: None,
            at_selected: 0,
            at_dismissed: false,
            history,
            scroll: 0,
            follow: true,
            busy: false,
            turn: 0,
            turn_started_at: None,
            view_rows: 1,
            chat_area: Rect::default(),
            sidebar_area: Rect::default(),
            sidebar_width: None,
            sidebar_scroll: 0,
            sidebar_max_scroll: 0,
            sidebar_git_hits: Vec::new(),
            resizing_sidebar: false,
            last_total_width: 124,
            sub_windows: Vec::new(),
            show_sub_dock: true,
            sub_dock_dismissed: false,
            sub_dock_height: SUB_DOCK_DEFAULT_HEIGHT,
            sub_dock_area: Rect::default(),
            sub_dock_offset: 0,
            resizing_sub_dock: false,
            last_chat_height: 24,
            jump_pill: None,
            note_ranges: Vec::new(),
            show_sidebar: true,
            expand_steps: false,
            mouse_capture: true,
            slash_selected: 0,
            slash_dismissed: false,
            palette: None,
            agent_picker: None,
            blueprint_picker: None,
            model_picker: None,
            session_picker: None,
            rewind_picker: None,
            diff_viewer: None,
            review_picker: None,
            approval_queue: Vec::new(),
            probing_acp: HashSet::new(),
            acp_probe_tx: None,
            telemetry: TelemetrySnapshot {
                budget: None,
                plugins: Vec::new(),
                forks: Vec::new(),
                hub_tasks: Vec::new(),
                window_attention: None,
                active_dags: Vec::new(),
                archived_dag_count: 0,
                schedules: Vec::new(),
                active_background_jobs: 0,
                tool_providers: 0,
                hooks: 0,
                checkpoint_count: 0,
                mcp_bridge_ready: false,
                is_hub: true,
                version,
                last_usage_tokens: None,
                git_status: None,
                worktrees: Vec::new(),
                permission_mode: PermissionMode::WorkspaceWrite,
            },
            toast: None,
            tick: 0,
            quit_hint: None,
            esc_rewind_hint: None,
            should_quit: false,
        }
    }

    fn any_modal_open(&self) -> bool {
        !self.approval_queue.is_empty()
            || self.palette.is_some()
            || self.agent_picker.is_some()
            || self.blueprint_picker.is_some()
            || self.model_picker.is_some()
            || self.session_picker.is_some()
            || self.rewind_picker.is_some()
            || self.diff_viewer.is_some()
            || self.review_picker.is_some()
    }

    fn enqueue_approval(&mut self, modal: ApprovalModal) {
        if !self
            .approval_queue
            .iter()
            .any(|existing| existing.approval_id == modal.approval_id)
        {
            self.approval_queue.push(modal);
        }
    }

    fn dismiss_approval(&mut self, approval_id: &str) {
        self.approval_queue
            .retain(|existing| existing.approval_id != approval_id);
    }

    fn max_sidebar_width_for(&self, total_width: u16) -> u16 {
        let by_chat = total_width.saturating_sub(SIDEBAR_MIN_CHAT_WIDTH);
        let by_ratio = (total_width.saturating_mul(55)) / 100;
        by_chat
            .min(by_ratio)
            .clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH)
    }

    fn effective_sidebar_width(&self, total_width: u16) -> u16 {
        let max_w = self.max_sidebar_width_for(total_width);
        let target = self
            .sidebar_width
            .unwrap_or_else(|| ((total_width.saturating_mul(30)) / 100).clamp(36, 44));
        target.clamp(SIDEBAR_MIN_WIDTH, max_w)
    }

    fn adjust_sidebar_width(&mut self, delta: i16) {
        if !self.has_visible_sub_dock() {
            self.show_sidebar = true;
        }
        let total = self.last_total_width.max(SIDEBAR_MIN_TERMINAL_WIDTH);
        let current = self.effective_sidebar_width(total) as i32;
        let max_w = self.max_sidebar_width_for(total) as i32;
        let next = (current + delta as i32).clamp(SIDEBAR_MIN_WIDTH as i32, max_w) as u16;
        self.sidebar_width = Some(next);
        self.show_toast(format!("右侧栏宽度 {next} 列（Alt+[/] 或拖拽左边框调节）"));
    }

    fn set_sidebar_width(&mut self, width: u16) {
        if !self.has_visible_sub_dock() {
            self.show_sidebar = true;
        }
        let total = self.last_total_width.max(SIDEBAR_MIN_TERMINAL_WIDTH);
        let max_w = self.max_sidebar_width_for(total);
        let clamped = width.clamp(SIDEBAR_MIN_WIDTH, max_w);
        self.sidebar_width = Some(clamped);
        self.show_toast(format!("右侧栏宽度已设为 {clamped} 列"));
    }

    fn scroll_sidebar_up(&mut self, lines: u16) {
        self.sidebar_scroll = self.sidebar_scroll.saturating_sub(lines);
    }

    fn scroll_sidebar_down(&mut self, lines: u16) {
        self.sidebar_scroll = self
            .sidebar_scroll
            .saturating_add(lines)
            .min(self.sidebar_max_scroll);
    }

    fn has_visible_sub_dock(&self) -> bool {
        self.show_sub_dock && !self.sub_windows.is_empty()
    }

    fn effective_sub_dock_height(&self, total_chat_height: u16) -> u16 {
        let max_h = total_chat_height
            .saturating_sub(6)
            .clamp(SUB_DOCK_MIN_HEIGHT, SUB_DOCK_MAX_HEIGHT);
        self.sub_dock_height.clamp(SUB_DOCK_MIN_HEIGHT, max_h)
    }

    fn set_sub_dock_height(&mut self, height: u16) {
        self.show_sub_dock = true;
        self.sub_dock_dismissed = false;
        let max_h = self
            .last_chat_height
            .saturating_sub(6)
            .clamp(SUB_DOCK_MIN_HEIGHT, SUB_DOCK_MAX_HEIGHT);
        let clamped = height.clamp(SUB_DOCK_MIN_HEIGHT, max_h);
        self.sub_dock_height = clamped;
        self.show_toast(format!("子窗高度已设为 {clamped} 行"));
    }

    fn sub_window_mut(&mut self, agent_id: &str, session_id: &str) -> Option<&mut SubWindow> {
        self.sub_windows
            .iter_mut()
            .find(|w| w.agent_id == agent_id && w.session_id == session_id)
    }

    fn upsert_sub_window(
        &mut self,
        agent_id: &str,
        session_id: &str,
        badge: &str,
        title: &str,
    ) -> &mut SubWindow {
        if let Some(pos) = self
            .sub_windows
            .iter()
            .position(|w| w.agent_id == agent_id && w.session_id == session_id)
        {
            if !badge.is_empty() && self.sub_windows[pos].badge.is_empty() {
                self.sub_windows[pos].badge = badge.to_owned();
            }
            if !title.is_empty() && self.sub_windows[pos].title.is_empty() {
                self.sub_windows[pos].title = title.to_owned();
            }
            return &mut self.sub_windows[pos];
        }
        // New other-window started: auto-open dock unless user explicitly dismissed it.
        if !self.sub_dock_dismissed {
            self.show_sub_dock = true;
        }
        self.sub_windows
            .insert(0, SubWindow::new(agent_id, session_id, badge, title));
        self.sub_dock_offset = 0;
        if self.sub_windows.len() > SUB_WIN_MAX_WINDOWS {
            // Prefer evicting oldest completed window first.
            if let Some(old_done) = self
                .sub_windows
                .iter()
                .rposition(|w| w.status != SubWindowStatus::Running)
            {
                self.sub_windows.remove(old_done);
            } else {
                self.sub_windows.pop();
            }
        }
        &mut self.sub_windows[0]
    }

    fn apply_sub_window_event(&mut self, agent_id: &str, event: &RuntimeEvent) {
        let ws_root = self.workspace_root.clone();
        match event {
            RuntimeEvent::SessionForked {
                session_id,
                capability,
                goal,
                ..
            } => {
                if agent_id == self.agent_id && session_id == &self.session_id {
                    return;
                }
                let badge = capability
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("fork");
                let cleaned_goal = strip_workspace_prefix(goal, &ws_root);
                let win = self.upsert_sub_window(agent_id, session_id, badge, &cleaned_goal);
                win.status = SubWindowStatus::Running;
                win.finished_at = None;
            }
            RuntimeEvent::SessionFinished {
                session_id,
                ok,
                summary,
                ..
            } => {
                if agent_id == self.agent_id && session_id == &self.session_id {
                    return;
                }
                if let Some(win) = self.sub_window_mut(agent_id, session_id) {
                    win.status = if *ok {
                        SubWindowStatus::Completed
                    } else if summary.to_ascii_lowercase().contains("cancel") {
                        SubWindowStatus::Cancelled
                    } else {
                        SubWindowStatus::Failed
                    };
                    win.finished_at = Some(Utc::now());
                    let text = strip_workspace_prefix(summary, &ws_root);
                    if !text.is_empty() {
                        win.push_log(SubLogEntry {
                            key: None,
                            kind: if *ok {
                                SubLogKind::ResultOk
                            } else {
                                SubLogKind::ResultErr
                            },
                            text,
                            at: now_hhmmss(),
                        });
                    }
                }
            }
            RuntimeEvent::TurnStart {
                agent_id: ev_agent,
                session_id,
                ..
            } => {
                let target_agent = if ev_agent.is_empty() {
                    agent_id
                } else {
                    ev_agent.as_str()
                };
                if target_agent == self.agent_id && session_id == &self.session_id {
                    return;
                }
                let badge = default_sub_badge(target_agent, &self.agent_id, session_id);
                let win = self.upsert_sub_window(target_agent, session_id, &badge, "");
                win.status = SubWindowStatus::Running;
                win.finished_at = None;
            }
            RuntimeEvent::ThinkingDelta { session_id, delta } => {
                if agent_id == self.agent_id && session_id == &self.session_id {
                    return;
                }
                let badge = default_sub_badge(agent_id, &self.agent_id, session_id);
                let win = self.upsert_sub_window(agent_id, session_id, &badge, "");
                win.append_delta(SubLogKind::Thinking, delta);
            }
            RuntimeEvent::ContentDelta { session_id, delta } => {
                if agent_id == self.agent_id && session_id == &self.session_id {
                    return;
                }
                let badge = default_sub_badge(agent_id, &self.agent_id, session_id);
                let win = self.upsert_sub_window(agent_id, session_id, &badge, "");
                win.append_delta(SubLogKind::Content, delta);
            }
            RuntimeEvent::ToolStart {
                session_id,
                call_id,
                name,
                arguments,
            } => {
                if agent_id == self.agent_id && session_id == &self.session_id {
                    return;
                }
                let badge = default_sub_badge(agent_id, &self.agent_id, session_id);
                let arg_hint = compact_tool_args(arguments)
                    .map(|s| strip_workspace_prefix(&s, &ws_root))
                    .unwrap_or_default();
                let label = if arg_hint.is_empty() {
                    name.clone()
                } else {
                    format!("{name} {arg_hint}")
                };
                let win = self.upsert_sub_window(agent_id, session_id, &badge, "");
                win.push_log(SubLogEntry {
                    key: Some(call_id.clone()),
                    kind: SubLogKind::ToolRunning,
                    text: label,
                    at: now_hhmmss(),
                });
            }
            RuntimeEvent::ToolResult {
                session_id,
                call_id,
                name,
                ok,
                output,
                tool_path,
            } => {
                if agent_id == self.agent_id && session_id == &self.session_id {
                    return;
                }
                let badge = default_sub_badge(agent_id, &self.agent_id, session_id);
                let win = self.upsert_sub_window(agent_id, session_id, &badge, "");
                let kind = if *ok {
                    SubLogKind::ToolOk
                } else {
                    SubLogKind::ToolErr
                };
                let short_out =
                    summarize_sub_tool_output(output, *ok, tool_path.as_deref(), &ws_root);
                if let Some(existing) = win
                    .logs
                    .iter_mut()
                    .rev()
                    .find(|l| l.key.as_deref() == Some(call_id.as_str()))
                {
                    existing.kind = kind;
                    if let Some(extra) = short_out {
                        if !existing.text.contains(&extra) {
                            existing.text = format!("{} → {extra}", existing.text);
                        }
                    }
                } else {
                    let label = match short_out {
                        Some(extra) => format!("{name} {extra}"),
                        None => name.clone(),
                    };
                    win.push_log(SubLogEntry {
                        key: Some(call_id.clone()),
                        kind,
                        text: label,
                        at: now_hhmmss(),
                    });
                }
                if win.follow {
                    win.scroll = u16::MAX;
                }
            }
            RuntimeEvent::CompactScheduled {
                target_agent_id,
                target_session_id,
                ..
            } => {
                // Informational note if a compact worker session is already tracked.
                if let Some(win) = self.sub_windows.iter_mut().find(|w| {
                    w.session_id.starts_with("compact-") && w.status == SubWindowStatus::Running
                }) {
                    if win.title.is_empty() {
                        win.title = format!("整理 {target_agent_id}/{target_session_id}");
                    }
                }
            }
            RuntimeEvent::CompactCompleted {
                worker_session_id,
                target_agent_id,
                target_session_id,
                ok,
                ..
            } => {
                if let Some(win) = self
                    .sub_windows
                    .iter_mut()
                    .find(|w| w.session_id == *worker_session_id)
                {
                    win.status = if *ok {
                        SubWindowStatus::Completed
                    } else {
                        SubWindowStatus::Failed
                    };
                    win.finished_at = Some(Utc::now());
                    win.push_log(SubLogEntry {
                        key: None,
                        kind: if *ok {
                            SubLogKind::ResultOk
                        } else {
                            SubLogKind::ResultErr
                        },
                        text: format!(
                            "上下文整理{}: {target_agent_id}/{target_session_id}",
                            if *ok { "完成" } else { "失败" }
                        ),
                        at: now_hhmmss(),
                    });
                }
            }
            RuntimeEvent::Done {
                agent_id: ev_agent,
                session_id,
                content,
                ..
            } => {
                let target_agent = if ev_agent.is_empty() {
                    agent_id
                } else {
                    ev_agent.as_str()
                };
                if target_agent == self.agent_id && session_id == &self.session_id {
                    return;
                }
                if let Some(win) = self.sub_window_mut(target_agent, session_id) {
                    if win.status == SubWindowStatus::Running {
                        win.status = SubWindowStatus::Completed;
                        win.finished_at = Some(Utc::now());
                    }
                    let summary = strip_workspace_prefix(content, &ws_root);
                    let already_has_content = win.logs.last().is_some_and(|l| {
                        matches!(l.kind, SubLogKind::Content | SubLogKind::ResultOk)
                    });
                    if !summary.is_empty() && !already_has_content {
                        win.push_log(SubLogEntry {
                            key: None,
                            kind: SubLogKind::ResultOk,
                            text: summary,
                            at: now_hhmmss(),
                        });
                    }
                }
            }
            RuntimeEvent::Error {
                session_id,
                message,
            } => {
                if agent_id == self.agent_id && session_id == &self.session_id {
                    return;
                }
                if let Some(win) = self.sub_window_mut(agent_id, session_id) {
                    win.status = SubWindowStatus::Failed;
                    win.finished_at = Some(Utc::now());
                    win.push_log(SubLogEntry {
                        key: None,
                        kind: SubLogKind::ResultErr,
                        text: message.clone(),
                        at: now_hhmmss(),
                    });
                }
            }
            RuntimeEvent::ScheduleFired {
                session_id,
                content,
                ..
            } => {
                if agent_id == self.agent_id && session_id == &self.session_id {
                    return;
                }
                let win = self.upsert_sub_window(agent_id, session_id, "定时", content);
                win.push_log(SubLogEntry {
                    key: None,
                    kind: SubLogKind::Info,
                    text: format!("定时触发：{content}"),
                    at: now_hhmmss(),
                });
            }
            _ => {}
        }
    }

    fn clear_finished_sub_windows(&mut self) -> usize {
        let before = self.sub_windows.len();
        self.sub_windows
            .retain(|w| w.status == SubWindowStatus::Running);
        let removed = before.saturating_sub(self.sub_windows.len());
        self.sub_dock_offset = self
            .sub_dock_offset
            .min(self.sub_windows.len().saturating_sub(1));
        removed
    }

    fn refresh_workspace_files_if_stale(&mut self) {
        let fresh = self
            .workspace_files_at
            .is_some_and(|at| at.elapsed() < Duration::from_secs(15));
        if fresh {
            return;
        }
        self.workspace_files = scan_workspace_files(&self.workspace_root, 2500);
        self.workspace_files_at = Some(Instant::now());
    }

    fn active_at_matches(&self) -> Option<(usize, usize, String, Vec<String>)> {
        if self.at_dismissed || self.any_modal_open() {
            return None;
        }
        let (start, end, query) = extract_at_query(&self.draft.text, self.draft.cursor)?;
        let matches = match_at_files(&self.workspace_files, &query, 12);
        Some((start, end, query, matches))
    }

    fn effective_model(&self) -> &str {
        let raw = self
            .model_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.default_model);
        if raw.len() > 4 && raw[..4].eq_ignore_ascii_case("api:") {
            raw[4..].trim()
        } else {
            raw
        }
    }

    fn is_acp_selected(&self) -> bool {
        self.model_override
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| s.len() > 4 && s[..4].eq_ignore_ascii_case("acp:"))
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    fn active_toast(&self) -> Option<&str> {
        self.toast
            .as_ref()
            .filter(|(_, at)| at.elapsed() < Duration::from_secs(4))
            .map(|(s, _)| s.as_str())
    }

    /// Returns true only when an active spinner/animation needs 60ms frame ticks.
    fn has_live_animation(&self) -> bool {
        self.busy
            || !self.probing_acp.is_empty()
            || self
                .sub_windows
                .iter()
                .any(|w| w.status == SubWindowStatus::Running)
            || self
                .telemetry
                .forks
                .iter()
                .any(|f| f.status == ForkRunStatus::Running)
            || self
                .telemetry
                .hub_tasks
                .iter()
                .any(|t| matches!(t.status, HubTaskStatus::Pending | HubTaskStatus::Running))
    }

    /// Clear a timed toast once its 4s TTL elapses; returns true if the screen needs a redraw.
    fn expire_toast_if_needed(&mut self) -> bool {
        if let Some((_, at)) = &self.toast {
            if at.elapsed() >= Duration::from_secs(4) {
                self.toast = None;
                return true;
            }
        }
        false
    }

    fn push_system(&mut self, msg: impl Into<String>) {
        self.notes.push(Note::system(msg.into()));
        self.follow = true;
    }

    fn push_error(&mut self, msg: impl Into<String>) {
        self.notes.push(Note::error(msg.into()));
        self.follow = true;
    }

    fn load_history(&mut self, rows: &[HistoryRow]) {
        self.notes.clear();
        self.turn = 0;
        let mut call_args: HashMap<String, Value> = HashMap::new();
        for row in rows {
            for tc in &row.tool_calls {
                call_args.insert(tc.id.clone(), tc.arguments.clone());
            }
        }
        let mut think_idx = 0u64;
        for row in rows {
            let at = Some(
                row.created_at
                    .with_timezone(&Local)
                    .format("%H:%M")
                    .to_string(),
            );
            match row.role.as_str() {
                "user" => {
                    self.turn += 1;
                    self.notes.push(Note::user(row.content.clone(), at));
                }
                "assistant" => {
                    if let Some(thinking) = row.thinking.as_deref().filter(|t| !t.trim().is_empty())
                    {
                        think_idx += 1;
                        self.notes.push(Note::thinking(
                            format!("thinking-hist-{think_idx}"),
                            thinking.to_owned(),
                            StepState::Done,
                        ));
                    }
                    if !row.content.trim().is_empty() {
                        self.notes.push(Note::assistant(
                            &self.agent_id,
                            row.content.clone(),
                            false,
                            at,
                        ));
                    }
                }
                "tool" => {
                    let call_id = row
                        .tool_call_id
                        .clone()
                        .unwrap_or_else(|| row.seq.to_string());
                    let name = row.tool_name.clone().unwrap_or_else(|| "tool".to_owned());
                    let args_val = call_args.get(&call_id);
                    let diff = args_val.and_then(|v| build_diff_from_args(&name, v));
                    let summary = row
                        .tool_path
                        .clone()
                        .or_else(|| args_val.and_then(compact_tool_args));
                    let args_pretty = args_val.and_then(|v| {
                        let s = v.to_string();
                        (s != "{}").then_some(s)
                    });
                    let ok = serde_json::from_str::<Value>(&row.content)
                        .ok()
                        .and_then(|v| v.get("ok").and_then(Value::as_bool))
                        .unwrap_or(true);
                    let mut note = Note::tool(
                        call_id,
                        name,
                        summary,
                        args_pretty,
                        diff,
                        if ok {
                            StepState::Done
                        } else {
                            StepState::Failed
                        },
                    );
                    note.output = format_tool_output(&row.content, ok);
                    self.notes.push(note);
                }
                _ => {}
            }
        }
        self.follow = true;
    }

    fn finish_running_thinking(&mut self, state: StepState) {
        for note in &mut self.notes {
            if let Some(trace) = note.trace.as_mut() {
                if trace.key.starts_with("thinking-") && trace.state == StepState::Running {
                    trace.state = state;
                    if let Some(started) = note.started_at.take() {
                        note.duration_ms = Some(started.elapsed().as_millis() as u64);
                    }
                }
            }
        }
    }

    fn apply_runtime_event(&mut self, ev: RuntimeEvent) {
        match ev {
            RuntimeEvent::TurnStart { .. } => {
                self.busy = true;
                self.turn_started_at = Some(Instant::now());
                self.follow = true;
            }
            RuntimeEvent::ThinkingDelta { delta, .. } => {
                if let Some(last) = self.notes.last_mut() {
                    if last.trace.as_ref().is_some_and(|t| {
                        t.key.starts_with("thinking-") && t.state == StepState::Running
                    }) {
                        last.text.push_str(&delta);
                        return;
                    }
                }
                let key = format!("thinking-{}-{}", self.turn, self.notes.len());
                self.notes
                    .push(Note::thinking(key, delta, StepState::Running));
            }
            RuntimeEvent::ContentDelta { delta, .. } => {
                self.finish_running_thinking(StepState::Done);
                if let Some(last) = self.notes.last_mut() {
                    if last.streaming && !last.who.is_empty() && last.who != "你" {
                        last.text.push_str(&delta);
                        return;
                    }
                }
                self.notes.push(Note::assistant(
                    &self.agent_id,
                    delta,
                    true,
                    Some(now_hhmm()),
                ));
            }
            RuntimeEvent::ToolStart {
                call_id,
                name,
                arguments,
                ..
            } => {
                self.finish_running_thinking(StepState::Done);
                let diff = build_diff_from_args(&name, &arguments);
                let summary = compact_tool_args(&arguments);
                let args_raw = {
                    let s = arguments.to_string();
                    (s != "{}").then_some(s)
                };
                self.notes.push(Note::tool(
                    call_id,
                    name,
                    summary,
                    args_raw,
                    diff,
                    StepState::Running,
                ));
            }
            RuntimeEvent::ToolOutputDelta { call_id, delta, .. } => {
                if !delta.is_empty() {
                    if let Some(existing) = self
                        .notes
                        .iter_mut()
                        .rev()
                        .find(|n| n.trace.as_ref().is_some_and(|t| t.key == call_id))
                    {
                        const MAX_LIVE_OUTPUT_BYTES: usize = 32 * 1024;
                        let out = existing.output.get_or_insert_with(String::new);
                        if out.len() < MAX_LIVE_OUTPUT_BYTES {
                            out.push_str(&delta);
                        }
                    }
                }
            }
            RuntimeEvent::ToolResult {
                call_id,
                name,
                ok,
                output,
                tool_path,
                ..
            } => {
                let state = if ok {
                    StepState::Done
                } else {
                    StepState::Failed
                };
                let formatted_out = format_tool_output(&output, ok);
                if let Some(existing) = self
                    .notes
                    .iter_mut()
                    .rev()
                    .find(|n| n.trace.as_ref().is_some_and(|t| t.key == call_id))
                {
                    if let Some(t) = existing.trace.as_mut() {
                        t.state = state;
                    }
                    if let Some(started) = existing.started_at.take() {
                        existing.duration_ms = Some(started.elapsed().as_millis() as u64);
                    }
                    if let Some(path) = tool_path {
                        existing.summary = Some(path);
                    }
                    existing.output = formatted_out;
                } else {
                    let mut note = Note::tool(call_id, name, tool_path, None, None, state);
                    note.output = formatted_out;
                    self.notes.push(note);
                }
            }
            RuntimeEvent::Usage { usage, .. } => {
                self.telemetry.last_usage_tokens =
                    Some((usage.prompt_tokens, usage.completion_tokens));
            }
            RuntimeEvent::CompactCompleted {
                target_agent_id,
                ok,
                ..
            } => {
                if ok {
                    self.notes.push(Note::compacted(format!(
                        "中枢已在后台完成 `{target_agent_id}` 非阻塞上下文整理与归档"
                    )));
                    self.follow = true;
                }
            }
            RuntimeEvent::Done { content, .. } => {
                self.finish_running_thinking(StepState::Done);
                self.busy = false;
                self.turn_started_at = None;
                let mut settled = false;
                for note in self.notes.iter_mut().rev() {
                    if note.streaming {
                        note.streaming = false;
                        if !content.is_empty() {
                            note.text = content.clone();
                        }
                        settled = true;
                        break;
                    }
                }
                if !settled && !content.trim().is_empty() {
                    self.notes.push(Note::assistant(
                        &self.agent_id,
                        content,
                        false,
                        Some(now_hhmm()),
                    ));
                }
            }
            RuntimeEvent::ApprovalRequired {
                session_id,
                approval_id,
                tool_name,
                risk,
                reason,
                summary,
                approval_key,
                ..
            } => {
                self.enqueue_approval(ApprovalModal {
                    approval_id,
                    agent_id: self.agent_id.clone(),
                    session_id,
                    tool_name,
                    risk: risk.to_string(),
                    reason,
                    summary,
                    approval_key,
                    selected: 0,
                });
            }
            RuntimeEvent::ApprovalResolved {
                approval_id,
                tool_name,
                decision,
                ..
            } => {
                self.dismiss_approval(&approval_id);
                let label = match decision {
                    ApprovalDecision::AllowOnce => "允许本次",
                    ApprovalDecision::AllowSession => "本会话放行同类",
                    ApprovalDecision::AllowProject => "已写入 .astmora/policy.yaml 永久放行",
                    ApprovalDecision::Downgrade { .. } => "降级为安全参数执行",
                    ApprovalDecision::Deny { .. } => "已拒绝",
                };
                self.push_system(format!("◆ 审批完成 [{tool_name}]：{label}"));
            }
            RuntimeEvent::CredentialRequired {
                credential_id,
                name,
                kind,
                reason,
                ..
            } => {
                self.push_system(format!(
                    "◆ 请求填写凭证 [{name} / {credential_id} ({kind})]：{reason}（可在 Web 工作台弹窗填写或执行 `astmora-core cred set {credential_id} ...`）"
                ));
            }
            RuntimeEvent::CredentialResolved {
                credential_id,
                submitted,
                reason,
                ..
            } => {
                let status = if submitted {
                    "已加密保存并继续".to_owned()
                } else {
                    format!("已取消 ({})", reason.as_deref().unwrap_or("用户取消"))
                };
                self.push_system(format!("◆ 凭证请求处理完成 [{credential_id}]：{status}"));
            }
            RuntimeEvent::SecurityBlocked {
                tool_name,
                risk,
                reason,
                ..
            } => {
                self.push_error(format!("安全策略拦截 `{tool_name}` ({risk})：{reason}"));
            }
            RuntimeEvent::SteerQueued {
                message,
                pending_count,
                ..
            } => {
                self.push_system(format!(
                    "◆ 已加入插队指令（待处理 {pending_count} 条）：{message}"
                ));
            }
            RuntimeEvent::SteerApplied { message, .. } => {
                self.push_system(format!("◆ 已注入插队指令：{message}"));
            }
            RuntimeEvent::LoopWarning {
                reason,
                circuit_broken,
                ..
            } => {
                if circuit_broken {
                    self.push_error(format!("循环熔断中止：{reason}"));
                } else {
                    self.push_system(format!("⚠ 循环守护提示：{reason}"));
                }
            }
            RuntimeEvent::Error { message, .. } => {
                self.finish_running_thinking(StepState::Failed);
                self.busy = false;
                self.turn_started_at = None;
                for note in &mut self.notes {
                    note.streaming = false;
                }
                if message.to_ascii_lowercase().contains("cancel") {
                    self.push_system("■ 已中断当前回合");
                } else {
                    self.push_error(message);
                }
            }
            _ => {}
        }
        if self.follow {
            self.scroll = u16::MAX;
        }
    }

    fn slash_matches(&self) -> Vec<&'static SlashSpec> {
        if self.slash_dismissed || self.any_modal_open() {
            return Vec::new();
        }
        matching_slashes(&self.draft.text)
    }

    fn last_assistant_reply(&self) -> Option<&str> {
        self.notes
            .iter()
            .rev()
            .find(|n| n.trace.is_none() && !n.who.is_empty() && n.who != "你")
            .map(|n| n.text.as_str())
    }

    fn scroll_up(&mut self, delta: u16) {
        self.follow = false;
        self.scroll = self.scroll.saturating_sub(delta);
    }

    fn scroll_down(&mut self, delta: u16) {
        self.scroll = self.scroll.saturating_add(delta);
    }
}

struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(
            stdout,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste
        )?;
        let backend = CrosstermBackend::new(stdout);
        let terminal = Terminal::new(backend)?;
        Ok(Self { terminal })
    }

    fn set_mouse(&mut self, enable: bool) {
        if enable {
            let _ = execute!(self.terminal.backend_mut(), EnableMouseCapture);
        } else {
            let _ = execute!(self.terminal.backend_mut(), DisableMouseCapture);
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            self.terminal.backend_mut(),
            LeaveAlternateScreen,
            DisableMouseCapture,
            DisableBracketedPaste
        );
        let _ = self.terminal.show_cursor();
    }
}

pub(crate) async fn run_tui(
    runtime: Runtime,
    llm: LlmHub,
    initial_agent_id: String,
    model_override: Option<String>,
) -> io::Result<()> {
    let default_model = llm.api().default_model();
    let initial_override = match model_override {
        Some(m) => Some(m),
        None if default_model.trim().is_empty() => {
            // If no API model is configured yet, fall back gracefully to the first available ACP engine.
            llm.acp()
                .list_agents()
                .into_iter()
                .find(|a| a.available)
                .map(|a| format!("acp:{}", a.id))
        }
        None => None,
    };
    let status = runtime.runtime_status();
    let mut screen = Screen::new(
        initial_agent_id,
        initial_override,
        default_model,
        runtime.workspace_root().to_path_buf(),
        status.version,
        InputHistory::load(),
    );
    if runtime.agents().get(&screen.agent_id).is_err() {
        screen.push_error(format!(
            "Agent `{}` 不存在，已回退到 intelligence-hub",
            screen.agent_id
        ));
        screen.agent_id = "intelligence-hub".to_owned();
    }
    reload_agent_timeline(&runtime, &mut screen);
    refresh_telemetry(&runtime, &mut screen).await;

    let (acp_probe_tx, mut acp_probe_rx) = mpsc::unbounded_channel::<String>();
    screen.acp_probe_tx = Some(acp_probe_tx);
    spawn_acp_probes(&llm, &mut screen, false);

    let mut guard = TerminalGuard::enter()?;
    let mut term_events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(60));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let (turn_tx, mut turn_rx) = mpsc::unbounded_channel::<RuntimeEvent>();
    let mut bus_rx = runtime.subscribe_events();
    let mut telemetry_ticks = 0u64;
    let mut dirty = true;

    loop {
        if dirty {
            guard.terminal.draw(|frame| draw(frame, &mut screen))?;
            dirty = false;
        }
        if screen.should_quit {
            break;
        }

        tokio::select! {
            _ = tick.tick() => {
                if screen.expire_toast_if_needed() {
                    dirty = true;
                }
                if screen.has_live_animation() {
                    screen.tick = screen.tick.wrapping_add(1);
                    dirty = true;
                }
                telemetry_ticks += 1;
                // Refresh live Fork & budget telemetry every ~1.2s while busy or ~4.8s while idle.
                let interval = if screen.busy { 20 } else { 80 };
                if telemetry_ticks >= interval {
                    telemetry_ticks = 0;
                    refresh_telemetry(&runtime, &mut screen).await;
                    dirty = true;
                }
            }
            Some(probed_id) = acp_probe_rx.recv() => {
                screen.probing_acp.remove(&probed_id);
                if screen.model_picker.is_some() {
                    refresh_open_model_picker(&llm, &mut screen).await;
                }
                dirty = true;
            }
            Some(ev) = turn_rx.recv() => {
                let belongs_to_current = ev
                    .session_id()
                    .is_none_or(|sid| sid == screen.session_id);
                if belongs_to_current {
                    let should_refresh = match &ev {
                        RuntimeEvent::Done { .. } | RuntimeEvent::Error { .. } => true,
                        RuntimeEvent::ToolResult { call_id, .. }
                            if call_id.starts_with("local-shell-") =>
                        {
                            true
                        }
                        _ => false,
                    };
                    screen.apply_runtime_event(ev);
                    if should_refresh {
                        refresh_telemetry(&runtime, &mut screen).await;
                    }
                    dirty = true;
                }
            }
            bus_res = bus_rx.recv() => {
                let Ok(BroadcastEvent { agent_id, event }) = bus_res else {
                    continue;
                };
                // Route any non-foreground window execution logs into the live sub-window dock.
                screen.apply_sub_window_event(&agent_id, &event);
                // Surface background hub compaction completions & fork lifecycle live in TUI.
                match event {
                    RuntimeEvent::CompactScheduled { .. } => {
                        screen.telemetry.hub_tasks = runtime
                            .tasks()
                            .list(None, None, None, 6)
                            .unwrap_or_default();
                    }
                    RuntimeEvent::CompactCompleted { .. } => {
                        screen.apply_runtime_event(event);
                        refresh_telemetry(&runtime, &mut screen).await;
                    }
                    RuntimeEvent::SessionForked { .. } | RuntimeEvent::SessionFinished { .. }
                        if agent_id == screen.agent_id =>
                    {
                        screen.telemetry.forks = runtime.list_forks(Some(&screen.agent_id));
                        screen.telemetry.worktrees = runtime.worktrees().list();
                        screen.telemetry.git_status = runtime.git_status();
                    }
                    RuntimeEvent::ScheduleCreated { .. }
                    | RuntimeEvent::ScheduleCancelled { .. }
                    | RuntimeEvent::ScheduleFired { .. } => {
                        screen.telemetry.schedules = runtime
                            .schedules()
                            .list(Some(&screen.agent_id), false, 5)
                            .unwrap_or_default();
                    }
                    RuntimeEvent::ApprovalRequired {
                        session_id,
                        approval_id,
                        tool_name,
                        risk,
                        reason,
                        summary,
                        approval_key,
                        ..
                    } => {
                        screen.enqueue_approval(ApprovalModal {
                            approval_id,
                            agent_id: agent_id.clone(),
                            session_id,
                            tool_name,
                            risk: risk.to_string(),
                            reason,
                            summary,
                            approval_key,
                            selected: 0,
                        });
                    }
                    RuntimeEvent::ApprovalResolved { approval_id, .. } => {
                        screen.dismiss_approval(&approval_id);
                    }
                    _ => {}
                }
                dirty = true;
            }
            maybe_event = term_events.next() => {
                match maybe_event {
                    Some(Ok(Event::Key(key))) if key.kind != KeyEventKind::Release => {
                        let prev_mouse = screen.mouse_capture;
                        handle_key(&runtime, &llm, &mut screen, key, &turn_tx).await;
                        if screen.mouse_capture != prev_mouse {
                            guard.set_mouse(screen.mouse_capture);
                        }
                        dirty = true;
                    }
                    Some(Ok(Event::Paste(text))) => {
                        handle_paste(&mut screen, &text);
                        dirty = true;
                    }
                    Some(Ok(Event::Mouse(mouse))) => {
                        if let Some(viewer) = screen.diff_viewer.as_mut() {
                            if let Some(next_scope) = viewer.handle_mouse(mouse) {
                                viewer.switch_scope(
                                    next_scope,
                                    &runtime,
                                    &screen.agent_id,
                                    &screen.session_id,
                                );
                            }
                        } else if let Some(hit) = handle_mouse(&mut screen, mouse) {
                            match hit {
                                SidebarGitHit::WorkingTree(target) => {
                                    open_diff_viewer(
                                        &runtime,
                                        &mut screen,
                                        DiffScope::WorkingTree,
                                        target.as_deref(),
                                    );
                                }
                                SidebarGitHit::Worktree => {
                                    open_diff_viewer(
                                        &runtime,
                                        &mut screen,
                                        DiffScope::Worktree,
                                        None,
                                    );
                                }
                            }
                        }
                        dirty = true;
                    }
                    Some(Ok(Event::Resize(_, _))) => {
                        dirty = true;
                    }
                    Some(Err(_)) | None => break,
                    _ => {}
                }
            }
        }
    }

    let _ = runtime.stop(&screen.agent_id, &screen.session_id);
    Ok(())
}

async fn refresh_telemetry(runtime: &Runtime, screen: &mut Screen) {
    screen.telemetry.is_hub = runtime
        .agents()
        .get(&screen.agent_id)
        .map(|a| a.is_hub)
        .unwrap_or(false);
    screen.telemetry.plugins = runtime
        .capabilities()
        .list_plugins()
        .map(|list| list.into_iter().map(|p| p.id).collect())
        .unwrap_or_default();
    screen.telemetry.forks = runtime.list_forks(Some(&screen.agent_id));
    screen.telemetry.hub_tasks = runtime
        .tasks()
        .list(None, None, None, 6)
        .unwrap_or_default();
    screen.telemetry.window_attention = runtime
        .board()
        .get_attention(&screen.agent_id, &screen.session_id)
        .ok();
    let board_owner = if screen.telemetry.is_hub {
        None
    } else {
        Some(screen.agent_id.as_str())
    };
    if let Ok(snap) = runtime.board_snapshot(board_owner) {
        screen.telemetry.active_dags = snap.active_dags;
        screen.telemetry.archived_dag_count = snap.counts.archived_dags;
    } else {
        screen.telemetry.active_dags.clear();
        screen.telemetry.archived_dag_count = 0;
    }
    screen.telemetry.schedules = runtime
        .schedules()
        .list(Some(&screen.agent_id), false, 5)
        .unwrap_or_default();
    screen.telemetry.active_background_jobs = runtime.active_background_jobs();
    screen.telemetry.tool_providers = runtime.extensions().list_tool_provider_ids().len();
    screen.telemetry.hooks = runtime.extensions().list_hook_ids().len();
    screen.telemetry.checkpoint_count = runtime
        .list_checkpoints(&screen.agent_id, &screen.session_id)
        .len();
    screen.telemetry.mcp_bridge_ready = runtime.mcp_bridge_config().is_some();
    screen.telemetry.git_status = runtime.git_status();
    screen.telemetry.worktrees = runtime.worktrees().list();
    screen.telemetry.permission_mode = runtime.security_policy().mode;
    if let Ok(ctx) = runtime
        .inspect_session_context(&screen.agent_id, &screen.session_id)
        .await
    {
        screen.telemetry.budget = Some(ctx.budget);
    }
}

fn reload_agent_timeline(runtime: &Runtime, screen: &mut Screen) {
    if let Ok(mut rows) = runtime.archive().list_session_history(
        &screen.agent_id,
        Some(&screen.session_id),
        100,
        None,
    ) {
        rows.reverse();
        screen.load_history(&rows);
    }
}

fn handle_paste(screen: &mut Screen, text: &str) {
    let cleaned = text.replace("\r\n", "\n").replace('\r', "\n");
    if let Some(palette) = screen.palette.as_mut() {
        palette.query.push_str(cleaned.trim());
        palette.selected = 0;
        return;
    }
    if let Some(picker) = screen.agent_picker.as_mut() {
        picker.filter.push_str(cleaned.trim());
        picker.selected = 0;
        return;
    }
    if let Some(picker) = screen.blueprint_picker.as_mut() {
        picker.filter.push_str(cleaned.trim());
        picker.selected = 0;
        return;
    }
    if let Some(picker) = screen.model_picker.as_mut() {
        picker.filter.push_str(cleaned.trim());
        picker.selected = 0;
        return;
    }
    if let Some(picker) = screen.session_picker.as_mut() {
        picker.filter.push_str(cleaned.trim());
        picker.selected = 0;
        return;
    }
    if let Some(viewer) = screen.diff_viewer.as_mut() {
        viewer.handle_paste(&cleaned);
        return;
    }
    if let Some(picker) = screen.review_picker.as_mut() {
        picker.handle_paste(&cleaned);
        return;
    }
    if screen.rewind_picker.is_some() {
        return;
    }
    // Auto-attach dragged/pasted single local image path!
    let candidate = cleaned.trim().trim_matches(|c| c == '\'' || c == '"');
    if !candidate.is_empty() && !candidate.contains('\n') {
        if let Some((label, img)) = load_local_image_attachment(candidate, &screen.workspace_root) {
            screen.pending_images.push((label.clone(), img));
            screen.show_toast(format!(
                "已自动附带图片 {label}（共 {} 张）",
                screen.pending_images.len()
            ));
            return;
        }
    }
    for ch in cleaned.chars() {
        if ch == '\n' {
            screen.draft.newline();
        } else {
            screen.draft.insert(ch);
        }
    }
    screen.slash_dismissed = false;
    screen.at_dismissed = false;
}

fn handle_mouse(screen: &mut Screen, mouse: MouseEvent) -> Option<SidebarGitHit> {
    match mouse.kind {
        MouseEventKind::ScrollUp => {
            if !screen.any_modal_open() {
                if let Some(win) = screen
                    .sub_windows
                    .iter_mut()
                    .find(|w| rect_contains(w.area, mouse.column, mouse.row))
                {
                    win.scroll_up(2);
                    return None;
                }
                if rect_contains(screen.sidebar_area, mouse.column, mouse.row) {
                    screen.scroll_sidebar_up(2);
                    return None;
                }
            }
            screen.scroll_up(3);
        }
        MouseEventKind::ScrollDown => {
            if !screen.any_modal_open() {
                if let Some(win) = screen
                    .sub_windows
                    .iter_mut()
                    .find(|w| rect_contains(w.area, mouse.column, mouse.row))
                {
                    win.scroll_down(2);
                    return None;
                }
                if rect_contains(screen.sidebar_area, mouse.column, mouse.row) {
                    screen.scroll_sidebar_down(2);
                    return None;
                }
            }
            screen.scroll_down(3);
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if screen.any_modal_open() {
                return None;
            }
            if let Some(idx) = screen.sub_windows.iter().position(|w| {
                w.close_rect
                    .is_some_and(|r| rect_contains(r, mouse.column, mouse.row))
            }) {
                screen.sub_windows.remove(idx);
                if screen.sub_dock_offset >= screen.sub_windows.len()
                    && !screen.sub_windows.is_empty()
                {
                    screen.sub_dock_offset = screen.sub_windows.len() - 1;
                }
                return None;
            }
            let right_dock_on_side = screen.sub_dock_area.width > 0
                && screen.sub_dock_area.x
                    >= screen.chat_area.x.saturating_add(screen.chat_area.width);
            if on_sidebar_left_edge(screen.sidebar_area, mouse.column, mouse.row)
                || (right_dock_on_side
                    && on_sidebar_left_edge(screen.sub_dock_area, mouse.column, mouse.row))
            {
                screen.resizing_sidebar = true;
                return None;
            }
            if screen.sub_dock_area.y > screen.chat_area.y
                && on_sub_dock_top_edge(screen.sub_dock_area, mouse.column, mouse.row)
            {
                screen.resizing_sub_dock = true;
                return None;
            }
            if let Some(pill) = screen.jump_pill {
                if rect_contains(pill, mouse.column, mouse.row) {
                    screen.follow = true;
                    screen.scroll = u16::MAX;
                    return None;
                }
            }
            // Clicking any Git file or Worktree row in the sidebar opens DiffViewer focused on it!
            if screen.sidebar_area.width > 2
                && screen.sidebar_area.height > 2
                && mouse.column > screen.sidebar_area.x + 1
                && mouse.column < screen.sidebar_area.x + screen.sidebar_area.width - 1
                && mouse.row > screen.sidebar_area.y
                && mouse.row < screen.sidebar_area.y + screen.sidebar_area.height - 1
            {
                let row_in_side = (mouse.row - (screen.sidebar_area.y + 1)) as usize;
                let line_idx = screen.sidebar_scroll as usize + row_in_side;
                if let Some((_, hit)) = screen
                    .sidebar_git_hits
                    .iter()
                    .find(|(idx, _)| *idx == line_idx)
                {
                    return Some(hit.clone());
                }
            }
            if rect_contains(screen.chat_area, mouse.column, mouse.row) {
                let row_in_view = (mouse.row - screen.chat_area.y) as usize;
                let line_idx = screen.scroll as usize + row_in_view;
                if let Some((note_range, _, _)) = screen
                    .note_ranges
                    .iter()
                    .find(|(_, start, end)| line_idx >= *start && line_idx < *end)
                    .cloned()
                {
                    if note_range.len() > 1 {
                        // Clicking a collapsed exploration summary expands every step in the group.
                        for idx in note_range {
                            if let Some(note) = screen.notes.get_mut(idx) {
                                if note.trace.is_some() {
                                    note.expanded = Some(true);
                                }
                            }
                        }
                    } else {
                        let note_idx = note_range.start;
                        if let Some(note) = screen.notes.get_mut(note_idx) {
                            if note.trace.is_some() {
                                let current = note.expanded.unwrap_or(screen.expand_steps);
                                note.expanded = Some(!current);
                            }
                        }
                    }
                }
            }
        }
        MouseEventKind::Drag(MouseButton::Left) => {
            if screen.resizing_sidebar {
                let total = screen.last_total_width.max(SIDEBAR_MIN_TERMINAL_WIDTH);
                let desired = total.saturating_sub(mouse.column);
                let max_w = screen.max_sidebar_width_for(total);
                screen.sidebar_width = Some(desired.clamp(SIDEBAR_MIN_WIDTH, max_w));
            } else if screen.resizing_sub_dock {
                let dock_bottom = screen
                    .sub_dock_area
                    .y
                    .saturating_add(screen.sub_dock_area.height);
                let desired = dock_bottom.saturating_sub(mouse.row);
                let max_h = screen
                    .last_chat_height
                    .saturating_sub(6)
                    .clamp(SUB_DOCK_MIN_HEIGHT, SUB_DOCK_MAX_HEIGHT);
                screen.sub_dock_height = desired.clamp(SUB_DOCK_MIN_HEIGHT, max_h);
            }
        }
        MouseEventKind::Up(MouseButton::Left) => {
            screen.resizing_sidebar = false;
            screen.resizing_sub_dock = false;
        }
        _ => {}
    }
    None
}

fn on_sidebar_left_edge(side: Rect, x: u16, y: u16) -> bool {
    if side.width == 0 || side.height == 0 {
        return false;
    }
    let within_y = y >= side.y && y < side.y.saturating_add(side.height);
    let within_x = x >= side.x.saturating_sub(1) && x <= side.x.saturating_add(1);
    within_x && within_y
}

fn on_sub_dock_top_edge(dock: Rect, x: u16, y: u16) -> bool {
    if dock.width == 0 || dock.height == 0 {
        return false;
    }
    let within_x = x >= dock.x && x < dock.x.saturating_add(dock.width);
    let within_y = y >= dock.y.saturating_sub(1) && y <= dock.y;
    within_x && within_y
}

fn rect_contains(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x.saturating_add(r.width) && y >= r.y && y < r.y.saturating_add(r.height)
}

async fn handle_key(
    runtime: &Runtime,
    llm: &LlmHub,
    screen: &mut Screen,
    key: KeyEvent,
    turn_tx: &mpsc::UnboundedSender<RuntimeEvent>,
) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let alt = key.modifiers.contains(KeyModifiers::ALT);

    // 0. Highest modal priority: Interactive Security Approval
    if !screen.approval_queue.is_empty() {
        handle_approval_modal_key(runtime, screen, key);
        return;
    }
    // 1. Modal priority: Command Palette
    if screen.palette.is_some() {
        handle_palette_key(runtime, llm, screen, key, turn_tx).await;
        return;
    }
    // 2. Modal priority: Agent Picker
    if screen.agent_picker.is_some() {
        handle_agent_picker_key(runtime, screen, key).await;
        return;
    }
    // 2b. Modal priority: Blueprint Picker
    if screen.blueprint_picker.is_some() {
        handle_blueprint_picker_key(runtime, screen, key).await;
        return;
    }
    // 3. Modal priority: Model Picker
    if screen.model_picker.is_some() {
        handle_model_picker_key(llm, screen, key).await;
        return;
    }
    // 3b. Modal priority: Session Picker
    if screen.session_picker.is_some() {
        handle_session_picker_key(runtime, screen, key).await;
        return;
    }
    // 3c. Modal priority: Rewind Picker
    if screen.rewind_picker.is_some() {
        handle_rewind_picker_key(runtime, screen, key).await;
        return;
    }
    // 3d. Modal priority: Fullscreen Interactive Git Diff Review Workbench
    if let Some(mut viewer) = screen.diff_viewer.take() {
        let action = viewer.handle_key(runtime, &screen.agent_id, &screen.session_id, key);
        match action {
            DiffViewerAction::None => {
                screen.diff_viewer = Some(viewer);
            }
            DiffViewerAction::Close => {
                refresh_telemetry(runtime, screen).await;
            }
            DiffViewerAction::MutatedGit { toast } => {
                screen.diff_viewer = Some(viewer);
                screen.telemetry.git_status = runtime.git_status();
                screen.telemetry.worktrees = runtime.worktrees().list();
                screen.show_toast(toast);
            }
            DiffViewerAction::SubmitPrompt { prompt, toast } => {
                refresh_telemetry(runtime, screen).await;
                let summary_display = format!(
                    "[◇ 已附 {} 条 Diff 行级审阅批注发送修改]",
                    viewer.comments.len()
                );
                dispatch_agent_turn(
                    runtime,
                    screen,
                    turn_tx,
                    prompt,
                    summary_display,
                    Vec::new(),
                );
                screen.show_toast(toast);
            }
        }
        return;
    }
    // 3e. Modal priority: Independent 4-Preset Read-Only Review Picker
    if let Some(mut picker) = screen.review_picker.take() {
        match picker.handle_key(key) {
            ReviewPickerAction::None => {
                screen.review_picker = Some(picker);
            }
            ReviewPickerAction::Close => {}
            ReviewPickerAction::Error(err) => {
                screen.push_error(err);
            }
            ReviewPickerAction::DispatchReview {
                prompt,
                display_label,
            } => {
                dispatch_agent_turn(
                    runtime,
                    screen,
                    turn_tx,
                    prompt,
                    display_label.clone(),
                    Vec::new(),
                );
                screen.show_toast(format!("已发起独立只读审阅：{display_label}"));
            }
        }
        return;
    }

    // 4. Global shortcuts
    match key.code {
        KeyCode::Char('c') if ctrl => {
            if screen.busy {
                let _ = runtime.stop(&screen.agent_id, &screen.session_id);
                screen.show_toast("正在取消当前回合…（再按一次 Ctrl+C 退出）");
                screen.quit_hint = Some(Instant::now());
            } else if !screen.draft.text.is_empty() {
                screen.draft.set_text("");
                screen.slash_dismissed = false;
                screen.show_toast("已清空输入（再按一次 Ctrl+C 退出）");
                screen.quit_hint = Some(Instant::now());
            } else if screen
                .quit_hint
                .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
            {
                screen.should_quit = true;
            } else {
                screen.show_toast("再按一次 Ctrl+C 退出 TUI（或输入 /quit）");
                screen.quit_hint = Some(Instant::now());
            }
            return;
        }
        KeyCode::Char('k') if ctrl => {
            screen.palette = Some(Palette::new());
            return;
        }
        KeyCode::Char('g') if ctrl => {
            open_diff_viewer(runtime, screen, DiffScope::WorkingTree, None);
            return;
        }
        KeyCode::Char('o') if ctrl => {
            screen.expand_steps = !screen.expand_steps;
            for n in &mut screen.notes {
                n.expanded = None;
            }
            screen.show_toast(if screen.expand_steps {
                "已展开全部思考与工具详情"
            } else {
                "已折叠思考与工具详情"
            });
            return;
        }
        KeyCode::Char('b') if ctrl => {
            screen.show_sidebar = !screen.show_sidebar;
            if !screen.show_sidebar {
                screen.resizing_sidebar = false;
            }
            return;
        }
        KeyCode::Char('[') if alt => {
            screen.adjust_sidebar_width(-(SIDEBAR_RESIZE_STEP as i16));
            return;
        }
        KeyCode::Char(']') if alt => {
            screen.adjust_sidebar_width(SIDEBAR_RESIZE_STEP as i16);
            return;
        }
        KeyCode::Char('w') | KeyCode::Char('W') if alt => {
            toggle_sub_window_dock(screen);
            return;
        }
        KeyCode::Char(',') if alt => {
            if !screen.sub_windows.is_empty() {
                screen.sub_dock_offset = screen.sub_dock_offset.saturating_sub(1);
            }
            return;
        }
        KeyCode::Char('.') if alt => {
            if screen.sub_dock_offset + 1 < screen.sub_windows.len() {
                screen.sub_dock_offset += 1;
            }
            return;
        }
        KeyCode::Char('l') if ctrl => {
            screen.notes.clear();
            screen.scroll = 0;
            screen.follow = true;
            return;
        }
        KeyCode::Char('y') if ctrl => {
            copy_last_reply(screen, false);
            return;
        }
        KeyCode::Char('a') if ctrl => {
            screen.draft.home();
            return;
        }
        KeyCode::Char('e') if ctrl => {
            screen.draft.end();
            return;
        }
        KeyCode::Char('u') if ctrl => {
            screen.draft.kill_to_start();
            return;
        }
        KeyCode::Char('k') if alt => {
            screen.draft.kill_to_end();
            return;
        }
        KeyCode::Char('w') if ctrl => {
            screen.draft.delete_word();
            return;
        }
        KeyCode::Char('v') | KeyCode::Char('V') if alt => {
            attach_clipboard_image(screen);
            return;
        }
        _ => {}
    }

    // 5. Slash autocomplete popup navigation
    let slash_matches = screen.slash_matches();
    if !slash_matches.is_empty() {
        match key.code {
            KeyCode::Up => {
                screen.slash_selected = if screen.slash_selected == 0 {
                    slash_matches.len() - 1
                } else {
                    screen.slash_selected - 1
                };
                return;
            }
            KeyCode::Down => {
                screen.slash_selected = (screen.slash_selected + 1) % slash_matches.len();
                return;
            }
            KeyCode::Tab => {
                let picked = slash_matches[screen.slash_selected.min(slash_matches.len() - 1)];
                screen.draft.set_text(picked.cmd);
                screen.slash_selected = 0;
                return;
            }
            KeyCode::Esc => {
                screen.slash_dismissed = true;
                return;
            }
            KeyCode::Enter if !shift && !alt => {
                let picked = slash_matches[screen.slash_selected.min(slash_matches.len() - 1)];
                screen.draft.set_text("");
                screen.slash_selected = 0;
                execute_slash_command(runtime, llm, screen, picked.cmd, turn_tx).await;
                return;
            }
            _ => {}
        }
    }

    // 5b. `@file` workspace autocomplete popup navigation
    if let Some((at_start, at_end, _query, at_matches)) = screen.active_at_matches() {
        if !at_matches.is_empty() {
            match key.code {
                KeyCode::Up => {
                    screen.at_selected = if screen.at_selected == 0 {
                        at_matches.len() - 1
                    } else {
                        screen.at_selected - 1
                    };
                    return;
                }
                KeyCode::Down => {
                    screen.at_selected = (screen.at_selected + 1) % at_matches.len();
                    return;
                }
                KeyCode::Esc => {
                    screen.at_dismissed = true;
                    return;
                }
                KeyCode::Tab | KeyCode::Enter if !shift && !alt => {
                    let picked = &at_matches[screen.at_selected.min(at_matches.len() - 1)];
                    let replacement = format!("@{picked} ");
                    screen
                        .draft
                        .text
                        .replace_range(at_start..at_end, &replacement);
                    screen.draft.cursor = at_start + replacement.len();
                    screen.at_selected = 0;
                    screen.at_dismissed = false;
                    return;
                }
                _ => {}
            }
        }
    }

    // 6. Standard navigation & editor keys
    match key.code {
        KeyCode::BackTab => {
            screen.esc_rewind_hint = None;
            let next_mode = next_permission_mode(screen.telemetry.permission_mode);
            apply_permission_mode(runtime, screen, next_mode);
        }
        KeyCode::Esc => {
            if screen.busy {
                screen.esc_rewind_hint = None;
                let _ = runtime.stop(&screen.agent_id, &screen.session_id);
                screen.show_toast("已发送中断信号");
            } else if !screen.draft.text.is_empty() {
                screen.draft.text.clear();
                screen.draft.cursor = 0;
                screen.slash_selected = 0;
                screen.slash_dismissed = false;
                screen.at_selected = 0;
                screen.at_dismissed = false;
                screen.esc_rewind_hint = None;
                screen.show_toast("已清空当前输入（空输入下双击 Esc 可打开时间机器回滚）");
            } else if screen
                .esc_rewind_hint
                .is_some_and(|t| t.elapsed() < Duration::from_millis(1500))
            {
                screen.esc_rewind_hint = None;
                open_rewind_picker(runtime, screen);
            } else {
                screen.esc_rewind_hint = Some(Instant::now());
                screen.show_toast("再按一次 Esc 打开文件回滚时间机器 (/rewind)");
            }
        }
        KeyCode::PageUp => screen.scroll_up(screen.view_rows.saturating_sub(2).max(4)),
        KeyCode::PageDown => screen.scroll_down(screen.view_rows.saturating_sub(2).max(4)),
        KeyCode::Up if shift => screen.scroll_up(3),
        KeyCode::Down if shift => screen.scroll_down(3),
        KeyCode::Up => {
            if screen.draft.text.contains('\n') && screen.draft.line_start() > 0 {
                screen.draft.up();
            } else {
                screen.history.prev(&mut screen.draft);
            }
        }
        KeyCode::Down => {
            if screen.draft.text.contains('\n') && screen.draft.line_end() < screen.draft.text.len()
            {
                screen.draft.down();
            } else {
                screen.history.next(&mut screen.draft);
            }
        }
        KeyCode::Left if ctrl || alt => screen.draft.word_left(),
        KeyCode::Right if ctrl || alt => screen.draft.word_right(),
        KeyCode::Left => screen.draft.left(),
        KeyCode::Right => screen.draft.right(),
        KeyCode::Home => screen.draft.home(),
        KeyCode::End => screen.draft.end(),
        KeyCode::Backspace => {
            screen.draft.backspace();
            screen.slash_selected = 0;
            screen.slash_dismissed = false;
            screen.at_selected = 0;
            screen.at_dismissed = false;
        }
        KeyCode::Delete => screen.draft.delete(),
        KeyCode::Enter if shift || alt => {
            screen.draft.newline();
        }
        KeyCode::Enter => {
            let text = std::mem::take(&mut screen.draft.text);
            screen.draft.cursor = 0;
            screen.slash_selected = 0;
            screen.slash_dismissed = false;
            screen.at_selected = 0;
            screen.at_dismissed = false;
            let trimmed = text.trim();
            if trimmed.is_empty() && screen.pending_images.is_empty() {
                return;
            }
            if trimmed.starts_with('/') {
                screen.esc_rewind_hint = None;
                execute_slash_command(runtime, llm, screen, trimmed, turn_tx).await;
                return;
            }
            if let Some(shell_cmd) = trimmed.strip_prefix('!').map(str::trim) {
                screen.esc_rewind_hint = None;
                if !shell_cmd.is_empty() {
                    screen.history.push(trimmed);
                    run_local_shell_command(screen, shell_cmd, turn_tx);
                    return;
                }
            }

            // Combine explicitly attached images + any `@path/to/image.png` tokens in the message!
            let mut images: Vec<ImageAttachment> = screen
                .pending_images
                .drain(..)
                .map(|(_, img)| img)
                .collect();
            for token in trimmed.split_whitespace() {
                if let Some(rel) = token.strip_prefix('@') {
                    let clean = rel.trim_end_matches([',', '.', ';', ')', ']', '，', '。']);
                    if let Some((_, img)) =
                        load_local_image_attachment(clean, &screen.workspace_root)
                    {
                        images.push(img);
                    }
                }
            }

            let effective_msg = if trimmed.is_empty() {
                "请查看附带的图片".to_owned()
            } else {
                trimmed.to_owned()
            };
            screen.history.push(&effective_msg);
            let display_user_msg = if images.is_empty() {
                effective_msg.clone()
            } else {
                format!("{effective_msg}\n[◆ 附带 {} 张图片]", images.len())
            };
            dispatch_agent_turn(
                runtime,
                screen,
                turn_tx,
                effective_msg,
                display_user_msg,
                images,
            );
        }
        KeyCode::Char(c) if !ctrl => {
            screen.quit_hint = None;
            screen.esc_rewind_hint = None;
            screen.draft.insert(c);
            screen.slash_selected = 0;
            screen.slash_dismissed = false;
            screen.at_selected = 0;
            screen.at_dismissed = false;
            if c == '@' {
                screen.refresh_workspace_files_if_stale();
            }
        }
        _ => {}
    }
}

fn next_permission_mode(cur: PermissionMode) -> PermissionMode {
    match cur {
        PermissionMode::ReadOnly => PermissionMode::WorkspaceWrite,
        PermissionMode::WorkspaceWrite => PermissionMode::DangerFullAccess,
        PermissionMode::DangerFullAccess => PermissionMode::ReadOnly,
    }
}

fn permission_mode_pill(mode: PermissionMode) -> (&'static str, Color) {
    match mode {
        PermissionMode::ReadOnly => ("只读", TOOL),
        PermissionMode::WorkspaceWrite => ("读写", PROMPT),
        PermissionMode::DangerFullAccess => ("全权", ROSE),
    }
}

fn apply_permission_mode(runtime: &Runtime, screen: &mut Screen, mode: PermissionMode) {
    let mut policy = if mode == PermissionMode::DangerFullAccess {
        SecurityPolicy::danger_full_access()
    } else {
        let mut p = runtime.security_policy();
        p.mode = mode;
        p.protect_runtime_data = true;
        p.protect_sensitive_paths = true;
        p.enable_os_sandbox = true;
        p
    };
    policy.allow_interactive_approvals = true;
    runtime.set_security_policy(policy);
    screen.telemetry.permission_mode = mode;
    let (label, _) = permission_mode_pill(mode);
    screen.show_toast(format!(
        "已切换权限档位：[{label}] {mode}（Shift+Tab 循环切换）"
    ));
}

fn run_local_shell_command(
    screen: &mut Screen,
    command: &str,
    turn_tx: &mpsc::UnboundedSender<RuntimeEvent>,
) {
    let call_id = format!("local-shell-{}-{}", screen.turn, screen.notes.len());
    screen.notes.push(Note::tool(
        call_id.clone(),
        "bash".to_owned(),
        Some(command.to_owned()),
        None,
        None,
        StepState::Running,
    ));
    screen.follow = true;
    screen.scroll = u16::MAX;

    let session_id = screen.session_id.clone();
    let ws = screen.workspace_root.clone();
    let cmd_str = command.to_owned();
    let tx = turn_tx.clone();
    tokio::spawn(async move {
        let out = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(&cmd_str)
            .current_dir(&ws)
            .output()
            .await;
        let (ok, payload) = match out {
            Ok(res) => {
                let stdout = String::from_utf8_lossy(&res.stdout).trim_end().to_owned();
                let stderr = String::from_utf8_lossy(&res.stderr).trim_end().to_owned();
                let combined = match (stdout.is_empty(), stderr.is_empty()) {
                    (false, false) => format!("{stdout}\n{stderr}"),
                    (false, true) => stdout,
                    (true, false) => stderr,
                    (true, true) => {
                        if res.status.success() {
                            "(无输出，退出码 0)".to_owned()
                        } else {
                            format!("命令退出失败（exit={}）", res.status.code().unwrap_or(-1))
                        }
                    }
                };
                (res.status.success(), combined)
            }
            Err(err) => (false, format!("执行本地命令失败：{err}")),
        };
        let _ = tx.send(RuntimeEvent::ToolResult {
            session_id,
            call_id,
            name: "bash".to_owned(),
            ok,
            output: payload,
            tool_path: None,
        });
    });
}

fn dispatch_agent_turn(
    runtime: &Runtime,
    screen: &mut Screen,
    turn_tx: &mpsc::UnboundedSender<RuntimeEvent>,
    message: String,
    display_user_msg: String,
    images: Vec<ImageAttachment>,
) {
    if screen.busy {
        let _ = runtime.stop(&screen.agent_id, &screen.session_id);
    }
    screen.turn += 1;
    screen
        .notes
        .push(Note::user(display_user_msg, Some(now_hhmm())));
    screen.busy = true;
    screen.turn_started_at = Some(Instant::now());
    screen.follow = true;
    screen.scroll = u16::MAX;

    let rt = runtime.clone();
    let tx = turn_tx.clone();
    let req = TurnRequest {
        agent_id: screen.agent_id.clone(),
        session_id: screen.session_id.clone(),
        message,
        images,
        model_override: screen.model_override.clone(),
    };
    tokio::spawn(async move {
        let _ = rt.run_turn(req, Some(tx)).await;
    });
}

async fn handle_palette_key(
    runtime: &Runtime,
    llm: &LlmHub,
    screen: &mut Screen,
    key: KeyEvent,
    turn_tx: &mpsc::UnboundedSender<RuntimeEvent>,
) {
    let Some(palette) = screen.palette.as_mut() else {
        return;
    };
    let matches = palette.filtered();
    match key.code {
        KeyCode::Esc => {
            screen.palette = None;
        }
        KeyCode::Up => {
            if !matches.is_empty() {
                palette.selected = if palette.selected == 0 {
                    matches.len() - 1
                } else {
                    palette.selected - 1
                };
            }
        }
        KeyCode::Down => {
            if !matches.is_empty() {
                palette.selected = (palette.selected + 1) % matches.len();
            }
        }
        KeyCode::Backspace => {
            palette.query.pop();
            palette.selected = 0;
        }
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            palette.query.push(c);
            palette.selected = 0;
        }
        KeyCode::Enter => {
            let chosen = matches
                .get(palette.selected.min(matches.len().saturating_sub(1)))
                .map(|i| i.action);
            screen.palette = None;
            if let Some(action) = chosen {
                run_palette_action(runtime, llm, screen, action, turn_tx).await;
            }
        }
        _ => {}
    }
}

async fn run_palette_action(
    runtime: &Runtime,
    llm: &LlmHub,
    screen: &mut Screen,
    action: PaletteAction,
    turn_tx: &mpsc::UnboundedSender<RuntimeEvent>,
) {
    match action {
        PaletteAction::SwitchAgent => open_agent_picker(runtime, screen),
        PaletteAction::SpawnFromBlueprint => open_blueprint_picker(runtime, screen),
        PaletteAction::SwitchModel => open_model_picker(llm, screen).await,
        PaletteAction::NewSession => cmd_new_session(runtime, screen, None).await,
        PaletteAction::SwitchSession => open_session_picker(runtime, screen),
        PaletteAction::RewindCheckpoint => open_rewind_picker(runtime, screen),
        PaletteAction::ShowDiff => open_diff_viewer(runtime, screen, DiffScope::WorkingTree, None),
        PaletteAction::ReviewCode => open_review_picker(screen),
        PaletteAction::CommitChanges => cmd_commit(runtime, screen, None, turn_tx).await,
        PaletteAction::ListWorktrees => cmd_worktree(runtime, screen, None).await,
        PaletteAction::PasteClipboardImage => attach_clipboard_image(screen),
        PaletteAction::ToggleExpand => {
            screen.expand_steps = !screen.expand_steps;
            for n in &mut screen.notes {
                n.expanded = None;
            }
            screen.show_toast(if screen.expand_steps {
                "已展开全部步骤详情"
            } else {
                "已折叠步骤详情"
            });
        }
        PaletteAction::ToggleSidebar => {
            screen.show_sidebar = !screen.show_sidebar;
            if !screen.show_sidebar {
                screen.resizing_sidebar = false;
            }
        }
        PaletteAction::WidenSidebar => {
            screen.adjust_sidebar_width(SIDEBAR_RESIZE_STEP as i16);
        }
        PaletteAction::NarrowSidebar => {
            screen.adjust_sidebar_width(-(SIDEBAR_RESIZE_STEP as i16));
        }
        PaletteAction::ResetSidebarWidth => {
            screen.show_sidebar = true;
            screen.sidebar_width = None;
            screen.show_toast("侧栏已恢复自适应宽度");
        }
        PaletteAction::ToggleSubWindows => toggle_sub_window_dock(screen),
        PaletteAction::ClearFinishedSubWindows => {
            let n = screen.clear_finished_sub_windows();
            screen.show_toast(if n > 0 {
                format!("已清理 {n} 个已结束的子窗口小窗")
            } else {
                "没有已结束的子窗口小窗可清理".to_owned()
            });
        }
        PaletteAction::InspectContext => cmd_inspect_context(runtime, screen).await,
        PaletteAction::ListPlugins => cmd_list_plugins(runtime, screen).await,
        PaletteAction::CopyReply => copy_last_reply(screen, false),
        PaletteAction::CopyCode => copy_last_reply(screen, true),
        PaletteAction::ReloadTimeline => {
            reload_agent_timeline(runtime, screen);
            refresh_telemetry(runtime, screen).await;
            screen.show_toast("已重新加载会话历史");
        }
        PaletteAction::ClearScreen => {
            screen.notes.clear();
            screen.scroll = 0;
            screen.follow = true;
        }
        PaletteAction::ToggleMouse => {
            screen.mouse_capture = !screen.mouse_capture;
            screen.show_toast(if screen.mouse_capture {
                "已恢复鼠标滚轮与点击模式"
            } else {
                "已切换终端划词复制模式（/mouse 恢复滚轮）"
            });
        }
        PaletteAction::StopTurn => {
            let _ = runtime.stop(&screen.agent_id, &screen.session_id);
            screen.show_toast("已发送中断信号");
        }
        PaletteAction::Quit => screen.should_quit = true,
    }
}

fn open_agent_picker(runtime: &Runtime, screen: &mut Screen) {
    let agents = runtime
        .agents()
        .list()
        .unwrap_or_default()
        .into_iter()
        .map(|a| AgentChoice {
            id: a.id,
            name: a.name,
            is_hub: a.is_hub,
            plugins: a.plugins,
        })
        .collect::<Vec<_>>();
    let selected = agents
        .iter()
        .position(|a| a.id == screen.agent_id)
        .unwrap_or(0);
    screen.agent_picker = Some(AgentPicker {
        agents,
        filter: String::new(),
        selected,
        current: screen.agent_id.clone(),
    });
}

async fn handle_agent_picker_key(runtime: &Runtime, screen: &mut Screen, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if matches!(key.code, KeyCode::Char('n') | KeyCode::Char('N')) && ctrl {
        screen.agent_picker = None;
        open_blueprint_picker(runtime, screen);
        return;
    }
    let Some(picker) = screen.agent_picker.as_mut() else {
        return;
    };
    let indices = picker.filtered_indices();
    match key.code {
        KeyCode::Esc => screen.agent_picker = None,
        KeyCode::Up => {
            if !indices.is_empty() {
                picker.selected = if picker.selected == 0 {
                    indices.len() - 1
                } else {
                    picker.selected - 1
                };
            }
        }
        KeyCode::Down => {
            if !indices.is_empty() {
                picker.selected = (picker.selected + 1) % indices.len();
            }
        }
        KeyCode::Backspace => {
            picker.filter.pop();
            picker.selected = 0;
        }
        KeyCode::Char(c) if !ctrl => {
            picker.filter.push(c);
            picker.selected = 0;
        }
        KeyCode::Enter => {
            let chosen = indices
                .get(picker.selected.min(indices.len().saturating_sub(1)))
                .map(|&idx| picker.agents[idx].id.clone());
            screen.agent_picker = None;
            if let Some(agent_id) = chosen {
                screen.agent_id = agent_id.clone();
                screen.session_id = MAIN_SESSION_ID.to_owned();
                reload_agent_timeline(runtime, screen);
                refresh_telemetry(runtime, screen).await;
                screen.show_toast(format!("已切换至智能体 `{agent_id}`"));
            }
        }
        _ => {}
    }
}

fn open_blueprint_picker(runtime: &Runtime, screen: &mut Screen) {
    let blueprints = runtime
        .capabilities()
        .list_blueprints()
        .unwrap_or_default()
        .into_iter()
        .map(|b| BlueprintChoice {
            id: b.id,
            name: b.name,
            description: b.description,
            plugins: b.plugins,
        })
        .collect::<Vec<_>>();
    screen.blueprint_picker = Some(BlueprintPicker {
        blueprints,
        filter: String::new(),
        selected: 0,
    });
}

async fn handle_blueprint_picker_key(runtime: &Runtime, screen: &mut Screen, key: KeyEvent) {
    let Some(picker) = screen.blueprint_picker.as_mut() else {
        return;
    };
    let indices = picker.filtered_indices();
    match key.code {
        KeyCode::Esc => screen.blueprint_picker = None,
        KeyCode::Up => {
            if !indices.is_empty() {
                picker.selected = if picker.selected == 0 {
                    indices.len() - 1
                } else {
                    picker.selected - 1
                };
            }
        }
        KeyCode::Down => {
            if !indices.is_empty() {
                picker.selected = (picker.selected + 1) % indices.len();
            }
        }
        KeyCode::Backspace => {
            picker.filter.pop();
            picker.selected = 0;
        }
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            picker.filter.push(c);
            picker.selected = 0;
        }
        KeyCode::Enter => {
            let chosen = indices
                .get(picker.selected.min(indices.len().saturating_sub(1)))
                .map(|&idx| picker.blueprints[idx].id.clone());
            screen.blueprint_picker = None;
            if let Some(bp_id) = chosen {
                spawn_and_switch_blueprint(runtime, screen, &bp_id, None).await;
            }
        }
        _ => {}
    }
}

async fn spawn_and_switch_blueprint(
    runtime: &Runtime,
    screen: &mut Screen,
    blueprint_id: &str,
    custom_id: Option<&str>,
) {
    match runtime
        .spawn_agent_from_blueprint(blueprint_id, custom_id, None)
        .await
    {
        Ok(agent) => {
            screen.agent_id = agent.id.clone();
            screen.session_id = MAIN_SESSION_ID.to_owned();
            screen.pending_images.clear();
            reload_agent_timeline(runtime, screen);
            refresh_telemetry(runtime, screen).await;
            screen.push_system(format!(
                "◆ 已从蓝图 `{blueprint_id}` 孵化专家智能体 `{} ({})` · 插件: {:?}",
                agent.name, agent.id, agent.plugins
            ));
            screen.show_toast(format!("已孵化并切换至专家 `{}`", agent.id));
        }
        Err(err) => screen.push_error(format!("从蓝图孵化失败: {err}")),
    }
}

fn spawn_acp_probes(llm: &LlmHub, screen: &mut Screen, force: bool) {
    let Some(tx) = screen.acp_probe_tx.clone() else {
        return;
    };
    if force {
        llm.acp().clear_probe_cooldown();
    }
    let cwd = screen.workspace_root.clone();
    for agent in llm.acp().list_agents() {
        if !agent.available {
            continue;
        }
        if !force && !agent.models.is_empty() {
            continue;
        }
        if !screen.probing_acp.insert(agent.id.clone()) {
            continue;
        }
        let acp = llm.acp().clone();
        let cwd_clone = cwd.clone();
        let id = agent.id.clone();
        let tx_clone = tx.clone();
        tokio::spawn(async move {
            let _ = acp.probe_agent(&id, &cwd_clone).await;
            let _ = tx_clone.send(id);
        });
    }
    if let Some(picker) = screen.model_picker.as_mut() {
        picker.probing_count = screen.probing_acp.len();
    }
}

async fn build_model_choices(
    llm: &LlmHub,
    probing: &HashSet<String>,
    current_override: Option<&str>,
) -> (Vec<ModelChoice>, HashSet<String>) {
    let snap = llm.catalog_snapshot(false).await;
    let mut choices = vec![ModelChoice {
        value: None,
        label: if snap.default_model.trim().is_empty() {
            "default (自动)".to_owned()
        } else {
            format!("{} (默认)", snap.default_model)
        },
        badge: "AUTO".to_owned(),
        provider: "default".to_owned(),
        kind: ModelChoiceKind::Auto,
    }];

    // Group enabled API models by normalized prefix family (e.g. GLM / MiniMax / Claude / GPT / Gemini).
    let enabled_api: Vec<_> = snap.api_models.into_iter().filter(|m| m.enabled).collect();
    let total_api = enabled_api.len();
    let mut grouped: HashMap<String, (String, Vec<_>)> = HashMap::new();
    for m in enabled_api {
        let (key, display) = api_model_prefix_group(&m.id);
        grouped
            .entry(key)
            .or_insert_with(|| (display, Vec::new()))
            .1
            .push(m);
    }

    let current_api_id = normalize_model_value(current_override)
        .and_then(|v| v.strip_prefix("api:").map(str::to_owned));
    let active_api_group = current_api_id
        .as_deref()
        .map(|id| api_model_prefix_group(id).0)
        .or_else(|| {
            (!snap.default_model.trim().is_empty())
                .then(|| api_model_prefix_group(&snap.default_model).0)
        });

    let mut group_list: Vec<(String, String, Vec<_>)> = grouped
        .into_iter()
        .map(|(k, (display, mut models))| {
            models.sort_by_key(|a| a.id.to_ascii_lowercase());
            (k, display, models)
        })
        .collect();
    group_list.sort_by(|a, b| {
        let a_active = active_api_group.as_deref() == Some(a.0.as_str());
        let b_active = active_api_group.as_deref() == Some(b.0.as_str());
        let a_other = a.0 == "other";
        let b_other = b.0 == "other";
        b_active
            .cmp(&a_active)
            .then_with(|| a_other.cmp(&b_other))
            .then_with(|| b.2.len().cmp(&a.2.len()))
            .then_with(|| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()))
    });

    let group_count = group_list.len();
    let mut default_expanded = HashSet::new();
    for (group_key, display, models) in group_list {
        let has_default = !snap.default_model.trim().is_empty()
            && models.iter().any(|m| m.id == snap.default_model);
        let has_current = current_api_id
            .as_deref()
            .is_some_and(|cid| models.iter().any(|m| m.id == cid));
        // Auto-expand when the API list is compact (<= 10 models or only 1 prefix group).
        // For large multi-family catalogs, start folded so every prefix family is immediately
        // visible on one screen and opens in one Enter/Space press.
        if total_api <= 10 || group_count <= 1 {
            default_expanded.insert(group_key.clone());
        }

        let group_meta =
            if has_current && current_api_id.as_deref() != Some(snap.default_model.as_str()) {
                format!(
                    "{} 模型 · 当前 {}",
                    models.len(),
                    current_api_id.as_deref().unwrap_or_default()
                )
            } else if has_default {
                format!("{} 模型 · 默认 {}", models.len(), snap.default_model)
            } else {
                format!("{} 模型", models.len())
            };
        choices.push(ModelChoice {
            value: None,
            label: display,
            badge: "API".to_owned(),
            provider: group_meta,
            kind: ModelChoiceKind::ApiGroup {
                group_key: group_key.clone(),
            },
        });
        for m in models {
            let is_default = m.id == snap.default_model;
            let prov = if is_default {
                format!("{} · 默认", m.provider_id)
            } else {
                m.provider_id
            };
            choices.push(ModelChoice {
                value: Some(format!("api:{}", m.id)),
                label: m.id,
                badge: "API".to_owned(),
                provider: prov,
                kind: ModelChoiceKind::ApiModel {
                    group_key: group_key.clone(),
                },
            });
        }
    }

    for a in snap.acp_agents {
        if !a.available {
            continue;
        }
        let sub_count = a.models.len();
        let provider_hint = if probing.contains(&a.id) {
            format!("{} · 探测模型中…", a.id)
        } else if sub_count > 0 {
            match a.current_model.as_deref() {
                Some(cur) if !cur.is_empty() => {
                    let cur_display = a
                        .models
                        .iter()
                        .find(|m| m.id == cur && !m.name.trim().is_empty())
                        .map(|m| m.name.as_str())
                        .unwrap_or(cur);
                    format!("{} · {} 模型 · 默认 {}", a.id, sub_count, cur_display)
                }
                _ => format!("{} · {} 模型", a.id, sub_count),
            }
        } else {
            a.id.clone()
        };
        choices.push(ModelChoice {
            value: Some(format!("acp:{}", a.id)),
            label: format!("{} (默认)", a.name),
            badge: "ACP".to_owned(),
            provider: provider_hint,
            kind: ModelChoiceKind::AcpEngine,
        });
        for sub in a.models {
            let is_default = a.current_model.as_deref() == Some(sub.id.as_str());
            let sub_label = if sub.name == sub.id || sub.name.trim().is_empty() {
                sub.id.clone()
            } else {
                format!("{} ({})", sub.name, sub.id)
            };
            let sub_provider = if is_default {
                format!("{}/{} · 默认", a.id, sub.id)
            } else {
                format!("{}/{}", a.id, sub.id)
            };
            choices.push(ModelChoice {
                value: Some(format!("acp:{}/{}", a.id, sub.id)),
                label: sub_label,
                badge: "ACP".to_owned(),
                provider: sub_provider,
                kind: ModelChoiceKind::AcpSubmodel,
            });
        }
    }
    (choices, default_expanded)
}

async fn open_model_picker(llm: &LlmHub, screen: &mut Screen) {
    spawn_acp_probes(llm, screen, false);
    let (choices, expanded_api_groups) =
        build_model_choices(llm, &screen.probing_acp, screen.model_override.as_deref()).await;
    // Default to ACP tab first (ACP left, API right); if user has no ACP agents available, fall back to API.
    let has_acp = choices
        .iter()
        .any(|c| matches!(c.kind, ModelChoiceKind::AcpEngine));
    let initial_tab = if has_acp {
        ModelTab::Acp
    } else {
        ModelTab::Api
    };
    let mut picker = ModelPicker {
        choices,
        tab: initial_tab,
        filter: String::new(),
        selected: 0,
        current: screen.model_override.clone(),
        probing_count: screen.probing_acp.len(),
        expanded_api_groups,
    };
    focus_current_in_picker(&mut picker);
    screen.model_picker = Some(picker);
}

fn focus_current_in_picker(picker: &mut ModelPicker) {
    let normalized_current = normalize_model_value(picker.current.as_deref());
    let indices = picker.filtered_indices();
    if let Some(pos) = indices.iter().position(|&idx| {
        !matches!(picker.choices[idx].kind, ModelChoiceKind::ApiGroup { .. })
            && normalize_model_value(picker.choices[idx].value.as_deref()) == normalized_current
    }) {
        picker.selected = pos;
    } else if let Some(cur_api) = normalized_current
        .as_deref()
        .and_then(|v| v.strip_prefix("api:"))
    {
        let cur_group = api_model_prefix_group(cur_api).0;
        if let Some(pos) = indices.iter().position(|&idx| {
            matches!(&picker.choices[idx].kind, ModelChoiceKind::ApiGroup { group_key } if group_key == &cur_group)
        }) {
            picker.selected = pos;
        } else {
            picker.selected = 0;
        }
    } else {
        picker.selected = 0;
    }
}

async fn refresh_open_model_picker(llm: &LlmHub, screen: &mut Screen) {
    let Some(old) = screen.model_picker.as_ref() else {
        return;
    };
    let old_indices = old.filtered_indices();
    let prev_item = old_indices
        .get(old.selected.min(old_indices.len().saturating_sub(1)))
        .map(|&idx| {
            (
                old.choices[idx].value.clone(),
                old.choices[idx].kind.clone(),
            )
        });
    let tab = old.tab;
    let filter = old.filter.clone();
    let current = old.current.clone();
    let expanded_api_groups = old.expanded_api_groups.clone();

    let (choices, _) = build_model_choices(llm, &screen.probing_acp, current.as_deref()).await;
    let mut picker = ModelPicker {
        choices,
        tab,
        filter,
        selected: 0,
        current,
        probing_count: screen.probing_acp.len(),
        expanded_api_groups,
    };
    let new_indices = picker.filtered_indices();
    if let Some((prev_val, prev_kind)) = prev_item {
        if let Some(pos) = new_indices.iter().position(|&idx| {
            picker.choices[idx].value == prev_val && picker.choices[idx].kind == prev_kind
        }) {
            picker.selected = pos;
        }
    }
    screen.model_picker = Some(picker);
}

async fn handle_model_picker_key(llm: &LlmHub, screen: &mut Screen, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if matches!(key.code, KeyCode::Char('r') | KeyCode::Char('R')) && ctrl {
        spawn_acp_probes(llm, screen, true);
        refresh_open_model_picker(llm, screen).await;
        screen.show_toast("正在重新探测本机 ACP 引擎子模型…");
        return;
    }
    let Some(picker) = screen.model_picker.as_mut() else {
        return;
    };
    let indices = picker.filtered_indices();
    match key.code {
        KeyCode::Esc => screen.model_picker = None,
        KeyCode::Left | KeyCode::BackTab => {
            picker.tab = picker.tab.prev();
            focus_current_in_picker(picker);
        }
        KeyCode::Right | KeyCode::Tab => {
            picker.tab = picker.tab.next();
            focus_current_in_picker(picker);
        }
        KeyCode::Up => {
            if !indices.is_empty() {
                picker.selected = if picker.selected == 0 {
                    indices.len() - 1
                } else {
                    picker.selected - 1
                };
            }
        }
        KeyCode::Down => {
            if !indices.is_empty() {
                picker.selected = (picker.selected + 1) % indices.len();
            }
        }
        KeyCode::Backspace => {
            picker.filter.pop();
            picker.selected = 0;
        }
        KeyCode::Char(' ') if !ctrl && picker.filter.is_empty() => {
            if let Some(&idx) = indices.get(picker.selected.min(indices.len().saturating_sub(1))) {
                if let ModelChoiceKind::ApiGroup { group_key } = picker.choices[idx].kind.clone() {
                    picker.toggle_api_group(&group_key);
                    return;
                }
            }
            picker.filter.push(' ');
            picker.selected = 0;
        }
        KeyCode::Char(c) if !ctrl => {
            picker.filter.push(c);
            picker.selected = 0;
        }
        KeyCode::Enter => {
            let chosen = indices
                .get(picker.selected.min(indices.len().saturating_sub(1)))
                .map(|&idx| picker.choices[idx].clone());
            if let Some(choice) = chosen {
                if let ModelChoiceKind::ApiGroup { group_key } = choice.kind {
                    picker.toggle_api_group(&group_key);
                    return;
                }
                screen.model_picker = None;
                let was_acp = screen.is_acp_selected();
                let had_history = !screen.notes.is_empty();
                screen.model_override = choice.value.clone();
                let now_acp = screen.is_acp_selected();
                let target_label = choice.value.as_deref().unwrap_or(&choice.label);
                let toast = if had_history && (was_acp != now_acp || now_acp) {
                    if now_acp {
                        format!("已切至 ACP ({target_label}) · 下轮自动同步当前会话上下文")
                    } else {
                        format!("已切回 API ({}) · 下轮无缝衔接当前会话", choice.label)
                    }
                } else {
                    format!("已切换模型为 [{}] {}", choice.badge, target_label)
                };
                screen.show_toast(toast);
            } else {
                screen.model_picker = None;
            }
        }
        _ => {}
    }
}

async fn execute_slash_command(
    runtime: &Runtime,
    llm: &LlmHub,
    screen: &mut Screen,
    cmd_line: &str,
    turn_tx: &mpsc::UnboundedSender<RuntimeEvent>,
) {
    let mut parts = cmd_line.split_whitespace();
    let cmd = parts.next().unwrap_or("");
    let arg = parts.next().map(str::trim).filter(|s| !s.is_empty());
    let rest_args = cmd_line
        .strip_prefix(cmd)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match cmd {
        "/quit" | "/exit" | "/q" => screen.should_quit = true,
        "/palette" => screen.palette = Some(Palette::new()),
        "/new" => cmd_new_session(runtime, screen, rest_args).await,
        "/sessions" | "/session" => match arg {
            None => open_session_picker(runtime, screen),
            Some(target_sid) => switch_to_session(runtime, screen, target_sid).await,
        },
        "/rewind" => match arg {
            None => open_rewind_picker(runtime, screen),
            Some("last") => execute_rewind(runtime, screen, None, false).await,
            Some(cp_id) => execute_rewind(runtime, screen, Some(cp_id), false).await,
        },
        "/tree" => {
            let sub_parts: Vec<&str> = rest_args.unwrap_or("").split_whitespace().collect();
            match sub_parts.first().copied() {
                None | Some("list") | Some("ls") => {
                    match runtime
                        .list_session_tree(&screen.agent_id, &screen.session_id)
                        .await
                    {
                        Ok(branches) => {
                            let mut lines = vec![format!(
                                "◆ 会话树分支（共 {} 条 · 用法 `/tree branch <seq> [标签]` / `/tree switch <id> [--restore]`）：",
                                branches.len()
                            )];
                            for b in branches {
                                let marker = if b.is_active { "●" } else { "○" };
                                let snap = if b.has_code_snapshot { " [代码快照]" } else { "" };
                                let parent = b
                                    .parent_id
                                    .as_deref()
                                    .map(|p| format!(" ← {p}@{}", b.fork_seq))
                                    .unwrap_or_default();
                                lines.push(format!(
                                    "  {marker} `{}` ({}){parent} · {} 条消息{snap} {}",
                                    b.id, b.label, b.entry_count, b.last_user_preview
                                ));
                            }
                            screen.push_system(lines.join("\n"));
                        }
                        Err(err) => screen.push_error(err.to_string()),
                    }
                }
                Some("branch") | Some("fork") => {
                    let seq = sub_parts
                        .get(1)
                        .and_then(|s| s.parse::<i64>().ok())
                        .unwrap_or(0);
                    let label = if sub_parts.len() > 2 {
                        Some(sub_parts[2..].join(" "))
                    } else {
                        None
                    };
                    match runtime
                        .branch_session_tree(
                            &screen.agent_id,
                            &screen.session_id,
                            seq,
                            label.as_deref(),
                            true,
                        )
                        .await
                    {
                        Ok(res) => {
                            screen.push_system(format!(
                                "◆ 已从 seq={seq} 无损创建新分支 `{}`（{}），原分支 `{}` 已保留（含代码快照）。",
                                res.active_branch_id, res.branch.label, res.previous_branch_id
                            ));
                        }
                        Err(err) => screen.push_error(err.to_string()),
                    }
                }
                Some("switch") | Some("checkout") => {
                    let Some(target_id) = sub_parts.get(1).copied() else {
                        screen.push_error("用法：/tree switch <branch_id> [--restore]");
                        return;
                    };
                    let restore_files = sub_parts
                        .iter()
                        .any(|s| *s == "--restore" || *s == "-r" || *s == "restore");
                    match runtime
                        .switch_session_tree_branch(
                            &screen.agent_id,
                            &screen.session_id,
                            target_id,
                            restore_files,
                        )
                        .await
                    {
                        Ok(res) => {
                            let file_note = if res.files_restored {
                                "（已同步恢复该分支代码快照）"
                            } else {
                                ""
                            };
                            screen.push_system(format!(
                                "◆ 已切换至会话分支 `{}`（{} · {} 条消息）{file_note}",
                                res.active_branch_id,
                                res.branch.label,
                                res.entries.len()
                            ));
                        }
                        Err(err) => screen.push_error(err.to_string()),
                    }
                }
                Some(other) => {
                    screen.push_error(format!(
                        "未知 /tree 子命令 `{other}`（支持：list | branch <seq> [label] | switch <branch_id> [--restore]）"
                    ));
                }
            }
        }
        "/mode" | "/security" => match arg {
            None => {
                let policy = runtime.security_policy();
                let sb = runtime.sandbox_status();
                let pending = runtime.list_pending_approvals().len();
                let hooks = runtime.project_hooks().len();
                screen.telemetry.permission_mode = policy.mode;
                screen.push_system(format!(
                    "◆ 权限档位：`{}` · OS 沙箱：`{}` (enforced={}, abi={:?}) · 交互审批：{} · 待审：{pending} · 项目 Hooks：{hooks}\n切换方式：按 Shift+Tab 循环切换，或 `/mode read_only` | `/mode workspace_write` | `/mode danger_full_access`（查看策略用 `/policy`）",
                    policy.mode, sb.backend, sb.enforced, sb.abi_version, policy.allow_interactive_approvals
                ));
            }
            Some(raw) => match raw.parse::<PermissionMode>() {
                Ok(mode) => apply_permission_mode(runtime, screen, mode),
                Err(err) => screen.push_error(err),
            },
        },
        "/policy" | "/hooks" => match arg {
            None | Some("show") | Some("status") => {
                let policy = runtime.security_policy();
                let sb = runtime.sandbox_status();
                let policy_path = runtime.project_policy_path();
                let loaded = runtime.policy_loaded_files();
                let hooks = runtime.project_hooks();
                let mut lines = vec![
                    format!(
                        "◆ 项目安全策略 · 档位 `{}` · OS 沙箱 `{}` (enforced={})",
                        policy.mode, sb.backend, sb.enforced
                    ),
                    format!(
                        "策略路径：{}（已加载 {} 份：{}）",
                        policy_path.display(),
                        loaded.len(),
                        if loaded.is_empty() {
                            "默认配置".to_owned()
                        } else {
                            loaded
                                .iter()
                                .map(|p| p.display().to_string())
                                .collect::<Vec<_>>()
                                .join(", ")
                        }
                    ),
                    format!(
                        "持久化放行键 ({})：{}",
                        policy.allow_approval_keys.len(),
                        if policy.allow_approval_keys.is_empty() {
                            "无".to_owned()
                        } else {
                            policy.allow_approval_keys.join(", ")
                        }
                    ),
                    format!(
                        "项目禁用规则 ({})：{}",
                        policy.deny_rules.len(),
                        if policy.deny_rules.is_empty() {
                            "无".to_owned()
                        } else {
                            policy.deny_rules.join(", ")
                        }
                    ),
                ];
                if hooks.is_empty() {
                    lines.push("项目 Hooks (0)：无（运行 `/policy init` 生成 .astmora/policy.yaml 模板）".to_owned());
                } else {
                    lines.push(format!("项目 Hooks ({})：", hooks.len()));
                    for h in hooks {
                        let tools = if h.tools.is_empty() {
                            "*".to_owned()
                        } else {
                            h.tools.join(",")
                        };
                        let globs = if h.path_globs.is_empty() {
                            "*".to_owned()
                        } else {
                            h.path_globs.join(",")
                        };
                        lines.push(format!(
                            "  - {} [{} · tools={} · paths={} · blocking={}]",
                            h.id, h.event, tools, globs, h.blocking
                        ));
                    }
                }
                lines.push("子命令：`/policy init` | `/policy reload`".to_owned());
                screen.push_system(lines.join("\n"));
            }
            Some("init") => match runtime.scaffold_project_policy() {
                Ok((path, created)) => {
                    let loaded = runtime.reload_project_policy();
                    if created {
                        screen.push_system(format!(
                            "已创建项目策略模板：`{}`（已加载 {} 个 hooks）",
                            path.display(),
                            loaded.hooks.len()
                        ));
                    } else {
                        screen.push_system(format!(
                            "策略文件已存在：`{}`（未覆盖，已重新加载 {} 个 hooks）",
                            path.display(),
                            loaded.hooks.len()
                        ));
                    }
                }
                Err(err) => screen.push_error(err),
            },
            Some("reload") => {
                let loaded = runtime.reload_project_policy();
                if loaded.warnings.is_empty() {
                    screen.show_toast(format!(
                        "已重载策略：mode={} · allows={} · denies={} · hooks={}",
                        loaded.policy.mode,
                        loaded.policy.allow_approval_keys.len(),
                        loaded.policy.deny_rules.len(),
                        loaded.hooks.len()
                    ));
                } else {
                    screen.push_error(format!(
                        "重载策略时出现警告：{}",
                        loaded.warnings.join("；")
                    ));
                }
            }
            Some(_) => {
                screen.push_system("用法：`/policy`（查看） | `/policy init`（生成模板） | `/policy reload`（热重载）");
            }
        },
        "/board" | "/todo" => {
            let trimmed = rest_args.unwrap_or("").trim();
            let mut parts = trimmed.splitn(2, char::is_whitespace);
            let sub = parts.next().unwrap_or("").trim().to_ascii_lowercase();
            let tail = parts.next().map(str::trim).unwrap_or("");
            match sub.as_str() {
                "" | "list" | "ls" => {
                    let scope = if screen.telemetry.is_hub {
                        None
                    } else {
                        Some(screen.agent_id.as_str())
                    };
                    let att = runtime
                        .board()
                        .get_attention(&screen.agent_id, &screen.session_id)
                        .ok();
                    let mut out = Vec::new();
                    if let Some(a) = att {
                        let focus = a
                            .current_focus
                            .as_ref()
                            .map(|f| f.title.as_str())
                            .unwrap_or("（空闲）");
                        out.push(format!(
                            "🎯 当前窗口注意力 ({}/{}): 正在做「{}」 · 挂起栈 {}",
                            screen.agent_id,
                            screen.session_id,
                            focus,
                            a.deferred_stack.len()
                        ));
                        for (idx, item) in a.deferred_stack.iter().rev().enumerate() {
                            out.push(format!("  └ #{} {}", idx + 1, item.title));
                        }
                    }
                    if screen.session_id == MAIN_SESSION_ID {
                        if let Ok(snap) = runtime.board_snapshot(scope) {
                            out.push(format!(
                                "🕸 主会话 DAG：活跃 {} · 已归档 {} · 定时 {}",
                                snap.counts.active_dags,
                                snap.counts.archived_dags,
                                snap.counts.upcoming_schedules
                            ));
                            for dag in snap.active_dags.iter().take(4) {
                                let done = dag
                                    .nodes
                                    .iter()
                                    .filter(|n| n.status == DagNodeStatus::Completed)
                                    .count();
                                out.push(format!(
                                    "  ◈ {} ({}) [{done}/{}]",
                                    dag.title,
                                    dag.id,
                                    dag.nodes.len()
                                ));
                                for n in &dag.nodes {
                                    let win = if n.window_session_id.is_empty() {
                                        String::new()
                                    } else {
                                        format!(" @{}", n.window_session_id)
                                    };
                                    out.push(format!(
                                        "    - [{}] {}{}",
                                        n.status.as_str(),
                                        n.title,
                                        win
                                    ));
                                }
                            }
                        }
                    }
                    out.push("用法：`/board focus <事项>` | `/board done` | `/board clear` | `/board archive <dag_id>`".to_owned());
                    screen.push_system(out.join("\n"));
                }
                "focus" | "switch" | "set" => {
                    if tail.is_empty() {
                        screen.push_error("用法：/board focus <当前正在做什么>");
                    } else {
                        match runtime.set_window_focus(
                            &screen.agent_id,
                            &screen.session_id,
                            tail,
                            None,
                            None,
                            None,
                            None,
                        ) {
                            Ok(m) => {
                                refresh_telemetry(runtime, screen).await;
                                let extra = m
                                    .pushed_previous
                                    .as_ref()
                                    .map(|p| format!("（原「{}」已压入挂起栈）", p.title))
                                    .unwrap_or_default();
                                screen.show_toast(format!("当前焦点：{tail}{extra}"));
                            }
                            Err(e) => screen.push_error(e.to_string()),
                        }
                    }
                }
                "done" | "complete" => {
                    match runtime.complete_window_focus(
                        &screen.agent_id,
                        &screen.session_id,
                        (!tail.is_empty()).then_some(tail),
                        None,
                    ) {
                        Ok((m, _)) => {
                            refresh_telemetry(runtime, screen).await;
                            if let Some(next) = m.popped_next {
                                screen.show_toast(format!("已完成，自动恢复挂起项：{}", next.title));
                            } else {
                                screen.show_toast("当前焦点已清空，窗口已空闲".to_owned());
                            }
                        }
                        Err(e) => screen.push_error(e.to_string()),
                    }
                }
                "clear" => {
                    match runtime.clear_window_attention(&screen.agent_id, &screen.session_id, None)
                    {
                        Ok(_) => {
                            refresh_telemetry(runtime, screen).await;
                            screen.show_toast("已清空本窗口焦点与挂起栈".to_owned());
                        }
                        Err(e) => screen.push_error(e.to_string()),
                    }
                }
                "archive" => {
                    if tail.is_empty() {
                        screen.push_error("用法：/board archive <dag_id>");
                    } else {
                        match runtime.archive_dag(tail, None) {
                            Ok(Some(d)) => {
                                refresh_telemetry(runtime, screen).await;
                                screen.show_toast(format!("已归档 DAG：{}", d.title));
                            }
                            Ok(None) => screen.push_error(format!("未找到 DAG：{tail}")),
                            Err(e) => screen.push_error(e.to_string()),
                        }
                    }
                }
                _ => {
                    screen.push_system("用法：`/board` | `/board focus <事项>` | `/board done` | `/board clear` | `/board archive <dag_id>`");
                }
            }
        },
        "/diff" => {
            let trimmed = rest_args.unwrap_or("").trim();
            let mut sub_parts = trimmed.splitn(2, char::is_whitespace);
            let first = sub_parts.next().unwrap_or("").trim();
            let second = sub_parts.next().map(str::trim).filter(|s| !s.is_empty());
            match first {
                "" => open_diff_viewer(runtime, screen, DiffScope::WorkingTree, None),
                "staged" | "cached" => open_diff_viewer(runtime, screen, DiffScope::Staged, second),
                "turn" | "checkpoint" => open_diff_viewer(runtime, screen, DiffScope::Turn, second),
                "worktree" | "wt" => open_diff_viewer(runtime, screen, DiffScope::Worktree, second),
                other => open_diff_viewer(runtime, screen, DiffScope::WorkingTree, Some(other)),
            }
        }
        "/review" => match rest_args {
            None => open_review_picker(screen),
            Some(focus) => {
                if let Some(repo_root) = git::detect_repo_root(&screen.workspace_root) {
                    let files = git::load_working_tree_diff(&repo_root, true);
                    let branch = git::inspect_repo_status(&repo_root)
                        .map(|s| s.branch)
                        .unwrap_or_else(|| "HEAD".to_owned());
                    let scope = format!("当前工作区自定义专项审阅（分支 `{branch}`）");
                    let prompt = build_independent_review_prompt(&scope, &files, Some(focus));
                    let label = format!("/review {focus}");
                    dispatch_agent_turn(runtime, screen, turn_tx, prompt, label, Vec::new());
                    screen.show_toast("已发起独立只读专项审阅");
                } else {
                    screen.push_error("当前工作区不是 Git 仓库，无法执行 `/review`");
                }
            }
        },
        "/commit" => cmd_commit(runtime, screen, rest_args, turn_tx).await,
        "/worktree" | "/wt" => cmd_worktree(runtime, screen, rest_args).await,
        "/image" | "/img" => match rest_args {
            None => attach_clipboard_image(screen),
            Some("clear") | Some("reset") => {
                screen.pending_images.clear();
                screen.show_toast("已清空待发送图片附件");
            }
            Some(raw_path) => {
                let clean = raw_path.trim_matches(|c| c == '\'' || c == '"');
                match load_local_image_attachment(clean, &screen.workspace_root) {
                    Some((label, img)) => {
                        screen.pending_images.push((label.clone(), img));
                        screen.show_toast(format!(
                            "已附带图片 {label}（共 {} 张）",
                            screen.pending_images.len()
                        ));
                    }
                    None => screen.push_error(format!(
                        "无法读取图片 `{clean}`（支持 png/jpg/webp/gif，且 ≤10MB）"
                    )),
                }
            }
        },
        "/agent" | "/agents" => match arg {
            None => open_agent_picker(runtime, screen),
            Some(target) => match runtime.agents().get(target) {
                Ok(_) => {
                    screen.agent_id = target.to_owned();
                    screen.session_id = MAIN_SESSION_ID.to_owned();
                    reload_agent_timeline(runtime, screen);
                    refresh_telemetry(runtime, screen).await;
                    screen.show_toast(format!("已切换至智能体 `{target}`"));
                }
                Err(err) => screen.push_error(err.to_string()),
            },
        },
        "/spawn" | "/blueprints" => match arg {
            None => open_blueprint_picker(runtime, screen),
            Some(bp_id) => {
                let custom_id = parts.next().map(str::trim).filter(|s| !s.is_empty());
                spawn_and_switch_blueprint(runtime, screen, bp_id, custom_id).await;
            }
        },
        "/model" | "/models" => match arg {
            None => open_model_picker(llm, screen).await,
            Some("auto") | Some("default") | Some("reset") => {
                screen.model_override = None;
                screen.show_toast(format!("已恢复默认模型 {}", screen.default_model));
            }
            Some(m) => {
                screen.model_override = Some(m.to_owned());
                screen.show_toast(format!("已切换模型为 `{m}`"));
            }
        },
        "/expand" | "/thinking" => {
            run_palette_action(runtime, llm, screen, PaletteAction::ToggleExpand, turn_tx).await;
        }
        "/sidebar" => match arg.map(str::trim) {
            None | Some("") => {
                screen.show_sidebar = !screen.show_sidebar;
                if !screen.show_sidebar {
                    screen.resizing_sidebar = false;
                }
            }
            Some("wide") => screen.set_sidebar_width(SIDEBAR_WIDE_WIDTH),
            Some("compact") | Some("narrow") => screen.set_sidebar_width(SIDEBAR_COMPACT_WIDTH),
            Some("reset") | Some("auto") | Some("default") => {
                screen.show_sidebar = true;
                screen.sidebar_width = None;
                let eff = screen.effective_sidebar_width(
                    screen.last_total_width.max(SIDEBAR_MIN_TERMINAL_WIDTH),
                );
                screen.show_toast(format!("侧栏已恢复自适应宽度（当前 {eff} 列）"));
            }
            Some(raw) => match raw.parse::<u16>() {
                Ok(w) => screen.set_sidebar_width(w),
                Err(_) => screen.push_error(
                    "用法：/sidebar [列宽数字 | wide | compact | reset]（也可用 Alt+[/] 或鼠标拖拽左边框）",
                ),
            },
        },
        "/windows" | "/win" => match arg.map(str::trim) {
            None | Some("") => toggle_sub_window_dock(screen),
            Some("clear") | Some("clean") => {
                let n = screen.clear_finished_sub_windows();
                screen.show_toast(if n > 0 {
                    format!("已清理 {n} 个已结束的小窗")
                } else {
                    "没有已结束的小窗可清理".to_owned()
                });
            }
            Some("all") => {
                let n = screen.sub_windows.len();
                screen.sub_windows.clear();
                screen.sub_dock_offset = 0;
                screen.show_toast(format!("已清空全部 {n} 个子窗记录"));
            }
            Some("tall") => screen.set_sub_dock_height(15),
            Some("compact") => screen.set_sub_dock_height(7),
            Some("reset") | Some("default") => screen.set_sub_dock_height(SUB_DOCK_DEFAULT_HEIGHT),
            Some(raw) => match raw.parse::<u16>() {
                Ok(h) => screen.set_sub_dock_height(h),
                Err(_) => screen.push_error(
                    "用法：/windows [行数 | tall | compact | reset | clear | all]（Alt+W 开关，拖拽上边框调高）",
                ),
            },
        },
        "/copy" => copy_last_reply(screen, arg == Some("code")),
        "/reload" => {
            reload_agent_timeline(runtime, screen);
            refresh_telemetry(runtime, screen).await;
            screen.show_toast("已重新加载会话历史");
        }
        "/clear" => {
            screen.notes.clear();
            screen.scroll = 0;
            screen.follow = true;
        }
        "/mouse" => {
            run_palette_action(runtime, llm, screen, PaletteAction::ToggleMouse, turn_tx).await;
        }
        "/stop" => {
            let stopped = runtime.stop(&screen.agent_id, &screen.session_id);
            screen.show_toast(if stopped {
                "已发送中断信号"
            } else {
                "当前没有运行中的回合"
            });
        }
        "/context" => cmd_inspect_context(runtime, screen).await,
        "/plugins" => cmd_list_plugins(runtime, screen).await,
        "/help" | "/?" => {
            let lines: Vec<String> = modals::SLASH_SPECS
                .iter()
                .map(|s| {
                    if s.key.is_empty() {
                        format!("{:<12} {}", s.cmd, s.desc)
                    } else {
                        format!("{:<12} {}  [{}]", s.cmd, s.desc, s.key)
                    }
                })
                .collect();
            screen.push_system(format!("命令与快捷键:\n{}", lines.join("\n")));
        }
        other => {
            screen.push_error(format!("未知命令 `{other}`，输入 / 或 /help 查看命令"));
        }
    }
}

fn open_diff_viewer(
    runtime: &Runtime,
    screen: &mut Screen,
    scope: DiffScope,
    target: Option<&str>,
) {
    match DiffViewer::open(runtime, &screen.agent_id, &screen.session_id, scope, target) {
        Ok(viewer) => {
            screen.diff_viewer = Some(viewer);
        }
        Err(err) => {
            screen.push_system(err);
        }
    }
}

fn open_review_picker(screen: &mut Screen) {
    match ReviewPicker::open(&screen.workspace_root) {
        Ok(picker) => {
            screen.review_picker = Some(picker);
        }
        Err(err) => {
            screen.push_error(err);
        }
    }
}

async fn cmd_commit(
    runtime: &Runtime,
    screen: &mut Screen,
    message_arg: Option<&str>,
    turn_tx: &mpsc::UnboundedSender<RuntimeEvent>,
) {
    let Some(repo_root) = git::detect_repo_root(&screen.workspace_root) else {
        screen.push_error("当前工作区不是 Git 仓库，无法执行 `/commit`");
        return;
    };
    let staged = git::load_staged_diff(&repo_root);

    // Direct fast commit when user supplies an explicit commit message: `/commit feat: ...`
    if let Some(msg) = message_arg.map(str::trim).filter(|s| !s.is_empty()) {
        if staged.is_empty() {
            screen.push_error(
                "暂存区为空，无法直接提交（请先按 `Ctrl+G` 打开 Diff 工作台按 `s` 暂存文件或 Hunk，或直接运行 `/commit` 让 Agent 协助）",
            );
            return;
        }
        match git::commit_staged(&repo_root, msg) {
            Ok(out) => {
                refresh_telemetry(runtime, screen).await;
                let first_line = out.lines().next().unwrap_or("提交成功");
                screen.push_system(format!("✓ Git Commit 完成：{first_line}"));
                screen.show_toast(format!("已提交：{msg}"));
            }
            Err(err) => screen.push_error(format!("Git Commit 失败：{err}")),
        }
        return;
    }

    // AI-assisted commit matching recent repository commit style.
    let (target_files, using_staged) = if !staged.is_empty() {
        (staged, true)
    } else {
        let wt = git::load_working_tree_diff(&repo_root, true);
        if wt.is_empty() {
            screen.push_system("工作区与暂存区均干净，暂无改动可提交。");
            return;
        }
        (wt, false)
    };

    let recent = git::list_recent_commits(&repo_root, 8);
    let style_examples = if recent.is_empty() {
        "（尚无历史提交，默认使用 Conventional Commits：`feat/fix/refactor/docs/chore: ...`）"
            .to_owned()
    } else {
        recent
            .iter()
            .map(|c| format!("- `{}` {}", c.short_sha, c.subject))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let excerpt = git::render_diff_files_excerpt(&target_files, 10_000);
    let stage_note = if using_staged {
        "当前已有暂存区改动，请**仅提交当前已暂存内容**（不要额外 `git add` 未暂存文件）。"
    } else {
        "当前暂存区为空，请先合理 `git add` 相关改动文件（严禁提交 `.env` / 密钥 / `.data/`），再执行 `git commit`。"
    };
    let prompt = format!(
        "[Git Commit Assistant]\n请基于以下改动生成一条精准、符合本仓库历史风格的 Git Commit 信息并完成提交：\n\n- 约束：{stage_note}\n- 禁止使用 `--no-verify` 或 `--amend`。\n\n## 近期提交风格参考\n{style_examples}\n\n## 待提交改动摘要（{} 个文件）\n```diff\n{excerpt}\n```",
        target_files.len()
    );
    dispatch_agent_turn(
        runtime,
        screen,
        turn_tx,
        prompt,
        "/commit (AI 生成规范提交)".to_owned(),
        Vec::new(),
    );
    screen.show_toast("已委派 Agent 生成风格匹配的 Commit");
}

async fn cmd_worktree(runtime: &Runtime, screen: &mut Screen, rest_args: Option<&str>) {
    let trimmed = rest_args.unwrap_or("").trim();
    let mut parts = trimmed.split_whitespace();
    let sub = parts.next().unwrap_or("list").to_ascii_lowercase();
    match sub.as_str() {
        "list" | "ls" | "" => {
            let list = runtime.worktrees().list();
            if list.is_empty() {
                screen.push_system(
                    "🌿 当前尚无受管 Fork Worktree。\n提示：调用 `session_open` 时传入 `worktree: true` 可自动创建隔离目录与独立分支，完成后按 `Ctrl+G` → `4 Worktree` 审阅差异或 `/worktree merge <id>` 合并。",
                );
                return;
            }
            let mut out = vec![format!("🌿 受管 Git Worktree（共 {} 条）：", list.len())];
            for wt in &list {
                let st = match wt.status {
                    WorktreeStatus::Active => "运行中",
                    WorktreeStatus::ReadyForReview => "待审阅",
                    WorktreeStatus::MergedToDev => "已合入开发分支",
                    WorktreeStatus::Merged => "已合并",
                    WorktreeStatus::Discarded => "已丢弃",
                };
                out.push(format!(
                    "  - `{}` [{}] · 分支 `{}` · {} 文件 (+{} -{}) · {}",
                    wt.id,
                    st,
                    wt.branch,
                    wt.changed_files.len(),
                    wt.additions,
                    wt.deletions,
                    truncate_width(&wt.goal, 48)
                ));
            }
            out.push("用法：`/worktree diff [id]` | `/worktree merge <id> [--no-squash]` | `/worktree discard <id> [force]`".to_owned());
            screen.push_system(out.join("\n"));
        }
        "diff" | "review" => {
            let target = parts.next();
            open_diff_viewer(runtime, screen, DiffScope::Worktree, target);
        }
        "merge" => {
            let Some(id) = parts.next() else {
                screen.push_error("用法：/worktree merge <worktree_id> [--no-squash]");
                return;
            };
            let squash = parts.next() != Some("--no-squash");
            match runtime.worktrees().merge_into_main(id, squash) {
                Ok(res) => {
                    refresh_telemetry(runtime, screen).await;
                    screen.push_system(format!("✓ {}", res.summary));
                    screen.show_toast(format!("已合并 Worktree `{}`", res.worktree_id));
                }
                Err(err) => screen.push_error(err),
            }
        }
        "discard" | "rm" | "delete" => {
            let Some(id) = parts.next() else {
                screen.push_error("用法：/worktree discard <worktree_id> [force]");
                return;
            };
            let force = parts
                .next()
                .is_some_and(|flag| matches!(flag, "force" | "--force" | "-f"));
            match runtime.worktrees().discard(id, force) {
                Ok(res) => {
                    refresh_telemetry(runtime, screen).await;
                    let note = match res.snapshot_patch {
                        Some(p) => format!(
                            "✓ 已丢弃 Worktree `{}`，未合并改动恢复补丁已备份至 `{}`",
                            res.worktree_id,
                            p.display()
                        ),
                        None => format!("✓ 已清理干净 Worktree `{}`", res.worktree_id),
                    };
                    screen.push_system(note);
                    screen.show_toast(format!("已清理 Worktree `{}`", res.worktree_id));
                }
                Err(err) => screen.push_error(err),
            }
        }
        _ => {
            screen.push_system(
                "用法：`/worktree` | `/worktree diff [id]` | `/worktree merge <id> [--no-squash]` | `/worktree discard <id> [force]`",
            );
        }
    }
}

async fn cmd_inspect_context(runtime: &Runtime, screen: &mut Screen) {
    refresh_telemetry(runtime, screen).await;
    if let Some(b) = &screen.telemetry.budget {
        screen.push_system(format!(
            "上下文预算 ({}/{}): {} / {} tokens ({:.1}%) · system={} tools={} summary={} mem={} entries={} · 0-Token 净化节省 {} tokens · 挂载包 {:?}",
            screen.agent_id,
            screen.session_id,
            b.total_tokens,
            b.context_tokens,
            b.usage_ratio * 100.0,
            b.system_static_tokens,
            b.tools_tokens,
            b.summary_tokens,
            b.hot_memory_tokens,
            b.entries_tokens,
            b.pruned_saved_tokens,
            b.mounted_capabilities
        ));
    }
}

async fn cmd_list_plugins(runtime: &Runtime, screen: &mut Screen) {
    refresh_telemetry(runtime, screen).await;
    let plugins = runtime.capabilities().list_plugins().unwrap_or_default();
    let roots: Vec<String> = runtime
        .capabilities()
        .all_roots()
        .iter()
        .map(|p| shorten_home(p))
        .collect();
    let mut lines = vec![format!(
        "插件目录: {} · 扩展插座: {} ToolProvider / {} RuntimeHook",
        roots.join(", "),
        screen.telemetry.tool_providers,
        screen.telemetry.hooks
    )];
    for p in plugins {
        lines.push(format!(
            "- {} (v{}, {} skills): {}",
            p.id,
            if p.version.is_empty() {
                "1.0.0"
            } else {
                &p.version
            },
            p.skill_count,
            p.description
        ));
    }
    let blueprints = runtime.capabilities().list_blueprints().unwrap_or_default();
    if !blueprints.is_empty() {
        lines.push(format!(
            "专家蓝图模板 ({} 个，/spawn 一键孵化):",
            blueprints.len()
        ));
        for bp in blueprints {
            lines.push(format!(
                "- {} ({}) plugins={:?}: {}",
                bp.id, bp.name, bp.plugins, bp.description
            ));
        }
    }
    screen.push_system(lines.join("\n"));
}

async fn cmd_new_session(runtime: &Runtime, screen: &mut Screen, title: Option<&str>) {
    match runtime.create_chat_session(&screen.agent_id, title).await {
        Ok(session) => {
            screen.session_id = session.id.clone();
            screen.notes.clear();
            screen.pending_images.clear();
            screen.turn = 0;
            screen.scroll = 0;
            screen.follow = true;
            refresh_telemetry(runtime, screen).await;
            let msg = match session.goal.as_deref() {
                Some(g) => format!("已新建会话 `{}` ({g})", session.id),
                None => format!("已新建会话 `{}`", session.id),
            };
            screen.show_toast(msg);
        }
        Err(err) => screen.push_error(format!("新建会话失败: {err}")),
    }
}

async fn switch_to_session(runtime: &Runtime, screen: &mut Screen, target_sid: &str) {
    let exists = target_sid == MAIN_SESSION_ID
        || runtime
            .sessions()
            .get(&screen.agent_id, target_sid)
            .await
            .is_ok();
    if !exists {
        screen.push_error(format!("会话 `{target_sid}` 不存在"));
        return;
    }
    screen.session_id = target_sid.to_owned();
    screen.pending_images.clear();
    reload_agent_timeline(runtime, screen);
    refresh_telemetry(runtime, screen).await;
    screen.show_toast(format!("已切换至会话 `{target_sid}`"));
}

fn open_session_picker(runtime: &Runtime, screen: &mut Screen) {
    let raw = runtime
        .sessions()
        .list(&screen.agent_id)
        .unwrap_or_default();
    let sessions: Vec<SessionChoice> = raw
        .into_iter()
        .map(|s| {
            let is_main = s.id == MAIN_SESSION_ID;
            let badge = if is_main {
                "MAIN".to_owned()
            } else if s.kind == SessionKind::Main {
                "CHAT".to_owned()
            } else {
                "FORK".to_owned()
            };
            let title = s.goal.unwrap_or_default();
            let engine = match s.engine {
                astmora_core::domain::SessionEngine::Api => "API".to_owned(),
                astmora_core::domain::SessionEngine::Acp { agent_id } => format!("acp:{agent_id}"),
            };
            let updated_label = s
                .updated_at
                .with_timezone(&Local)
                .format("%m-%d %H:%M")
                .to_string();
            SessionChoice {
                id: s.id,
                badge,
                title,
                engine,
                entry_count: s.entry_count,
                updated_label,
                is_main,
            }
        })
        .collect();
    let selected = sessions
        .iter()
        .position(|s| s.id == screen.session_id)
        .unwrap_or(0);
    screen.session_picker = Some(SessionPicker {
        sessions,
        filter: String::new(),
        selected,
        current: screen.session_id.clone(),
    });
}

async fn handle_session_picker_key(runtime: &Runtime, screen: &mut Screen, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if matches!(key.code, KeyCode::Char('n') | KeyCode::Char('N')) && ctrl {
        screen.session_picker = None;
        cmd_new_session(runtime, screen, None).await;
        return;
    }
    if matches!(key.code, KeyCode::Char('d') | KeyCode::Char('D')) && ctrl {
        let target = screen.session_picker.as_ref().and_then(|picker| {
            let indices = picker.filtered_indices();
            indices
                .get(picker.selected.min(indices.len().saturating_sub(1)))
                .map(|&idx| picker.sessions[idx].clone())
        });
        if let Some(choice) = target {
            if choice.is_main {
                screen.show_toast("主会话 `main` 受保护，不可删除");
            } else {
                let _ = runtime.close_session(&screen.agent_id, &choice.id).await;
                if screen.session_id == choice.id {
                    screen.session_id = MAIN_SESSION_ID.to_owned();
                    reload_agent_timeline(runtime, screen);
                    refresh_telemetry(runtime, screen).await;
                }
                open_session_picker(runtime, screen);
                screen.show_toast(format!(
                    "已关闭并移除会话 `{}`（历史保留在 SQLite）",
                    choice.id
                ));
            }
        }
        return;
    }

    let Some(picker) = screen.session_picker.as_mut() else {
        return;
    };
    let indices = picker.filtered_indices();
    match key.code {
        KeyCode::Esc => screen.session_picker = None,
        KeyCode::Up => {
            if !indices.is_empty() {
                picker.selected = if picker.selected == 0 {
                    indices.len() - 1
                } else {
                    picker.selected - 1
                };
            }
        }
        KeyCode::Down => {
            if !indices.is_empty() {
                picker.selected = (picker.selected + 1) % indices.len();
            }
        }
        KeyCode::Backspace => {
            picker.filter.pop();
            picker.selected = 0;
        }
        KeyCode::Char(c) if !ctrl => {
            picker.filter.push(c);
            picker.selected = 0;
        }
        KeyCode::Enter => {
            let chosen = indices
                .get(picker.selected.min(indices.len().saturating_sub(1)))
                .map(|&idx| picker.sessions[idx].id.clone());
            screen.session_picker = None;
            if let Some(sid) = chosen {
                switch_to_session(runtime, screen, &sid).await;
            }
        }
        _ => {}
    }
}

fn open_rewind_picker(runtime: &Runtime, screen: &mut Screen) {
    let checkpoints: Vec<RewindChoice> = runtime
        .list_checkpoints(&screen.agent_id, &screen.session_id)
        .into_iter()
        .map(|cp| RewindChoice {
            id: cp.id,
            engine: cp.engine,
            time_label: cp
                .created_at
                .with_timezone(&Local)
                .format("%H:%M")
                .to_string(),
            prompt: cp.user_prompt,
            files: cp.file_paths,
        })
        .collect();
    screen.rewind_picker = Some(RewindPicker {
        checkpoints,
        selected: 0,
        rewind_chat: false,
    });
}

async fn handle_rewind_picker_key(runtime: &Runtime, screen: &mut Screen, key: KeyEvent) {
    let Some(picker) = screen.rewind_picker.as_mut() else {
        return;
    };
    let len = picker.checkpoints.len();
    match key.code {
        KeyCode::Esc => screen.rewind_picker = None,
        KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
            picker.rewind_chat = !picker.rewind_chat;
        }
        KeyCode::Up => {
            if len > 0 {
                picker.selected = if picker.selected == 0 {
                    len - 1
                } else {
                    picker.selected - 1
                };
            }
        }
        KeyCode::Down => {
            if len > 0 {
                picker.selected = (picker.selected + 1) % len;
            }
        }
        KeyCode::Enter => {
            let picked = picker
                .checkpoints
                .get(picker.selected.min(len.saturating_sub(1)))
                .map(|cp| (cp.id.clone(), picker.rewind_chat));
            screen.rewind_picker = None;
            if let Some((cp_id, rewind_chat)) = picked {
                execute_rewind(runtime, screen, Some(&cp_id), rewind_chat).await;
            }
        }
        _ => {}
    }
}

async fn execute_rewind(
    runtime: &Runtime,
    screen: &mut Screen,
    checkpoint_id: Option<&str>,
    rewind_chat: bool,
) {
    match runtime
        .rewind_to_checkpoint(
            &screen.agent_id,
            &screen.session_id,
            checkpoint_id,
            rewind_chat,
        )
        .await
    {
        Ok(report) => {
            if report.chat_rewound {
                reload_agent_timeline(runtime, screen);
            }
            refresh_telemetry(runtime, screen).await;
            let mut summary = format!(
                "← 已回滚 {} 个快照（至 {} 之前）",
                report.rolled_back_checkpoints, report.checkpoint_id
            );
            if !report.restored_files.is_empty() {
                summary.push_str(&format!(
                    "\n  恢复文件: {}",
                    report.restored_files.join(", ")
                ));
            }
            if !report.deleted_files.is_empty() {
                summary.push_str(&format!(
                    "\n  清理新建文件: {}",
                    report.deleted_files.join(", ")
                ));
            }
            if report.chat_rewound {
                summary.push_str("\n  对话热上下文已同步回退到该回合之前");
            }
            screen.push_system(summary);
            screen.show_toast(format!(
                "已回滚 {} 个文件",
                report.restored_files.len() + report.deleted_files.len()
            ));
        }
        Err(err) => screen.push_error(err.to_string()),
    }
}

fn load_local_image_attachment(
    raw_path: &str,
    workspace_root: &std::path::Path,
) -> Option<(String, ImageAttachment)> {
    const MAX_IMG_BYTES: u64 = 10 * 1024 * 1024;
    let p = std::path::Path::new(raw_path.trim());
    let full = if p.is_absolute() {
        p.to_path_buf()
    } else {
        workspace_root.join(p)
    };
    let meta = std::fs::metadata(&full).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_IMG_BYTES {
        return None;
    }
    let ext = full.extension()?.to_str()?.to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return None,
    };
    let bytes = std::fs::read(&full).ok()?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let label = full
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| raw_path.to_owned());
    Some((
        label,
        ImageAttachment {
            mime_type: mime.to_owned(),
            data_base64: encoded,
        },
    ))
}

fn attach_clipboard_image(screen: &mut Screen) {
    let candidates: &[(&str, &[&str])] = &[
        ("wl-paste", &["--no-newline", "--type", "image/png"]),
        (
            "xclip",
            &["-selection", "clipboard", "-t", "image/png", "-o"],
        ),
        ("xsel", &["--clipboard", "--output"]),
    ];
    for (bin, args) in candidates {
        let Ok(out) = std::process::Command::new(bin).args(*args).output() else {
            continue;
        };
        if !out.status.success() || out.stdout.len() < 8 {
            continue;
        }
        // Verify PNG magic bytes (`\x89PNG\r\n\x1a\n`) or JPEG (`\xff\xd8\xff`)
        let mime = if out.stdout.starts_with(b"\x89PNG\r\n\x1a\n") {
            "image/png"
        } else if out.stdout.starts_with(&[0xff, 0xd8, 0xff]) {
            "image/jpeg"
        } else {
            continue;
        };
        if out.stdout.len() > 10 * 1024 * 1024 {
            screen.show_toast("剪贴板图片超过 10MB 限制");
            return;
        }
        let kb = (out.stdout.len() as f64 / 1024.0).round() as usize;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&out.stdout);
        let label = format!("clipboard-{}.png", screen.pending_images.len() + 1);
        screen.pending_images.push((
            label,
            ImageAttachment {
                mime_type: mime.to_owned(),
                data_base64: encoded,
            },
        ));
        screen.show_toast(format!(
            "已粘贴剪贴板图片 ({kb} KB · 共 {} 张)",
            screen.pending_images.len()
        ));
        return;
    }
    screen.show_toast("剪贴板中未检测到图片（也可直接粘贴图片路径或 /image <路径>）");
}

fn scan_workspace_files(root: &std::path::Path, cap: usize) -> Vec<String> {
    if let Ok(out) = std::process::Command::new("rg")
        .args(["--files", "--glob", "!.git/**", "--glob", "!.data/**"])
        .current_dir(root)
        .output()
    {
        if out.status.success() || out.status.code() == Some(1) {
            let mut files: Vec<String> = String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .take(cap)
                .map(ToOwned::to_owned)
                .collect();
            files.sort();
            return files;
        }
    }
    const SKIP: &[&str] = &[
        ".git",
        "target",
        "node_modules",
        ".data",
        "__pycache__",
        ".venv",
        "dist",
        "build",
    ];
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if out.len() >= cap {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if out.len() >= cap {
                break;
            }
            let p = entry.path();
            let name = entry.file_name();
            if p.is_dir() {
                if !SKIP.contains(&name.to_string_lossy().as_ref()) {
                    stack.push(p);
                }
            } else if p.is_file() {
                if let Ok(rel) = p.strip_prefix(root) {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    out.sort();
    out
}

fn copy_last_reply(screen: &mut Screen, code_only: bool) {
    let Some(reply) = screen.last_assistant_reply() else {
        screen.show_toast("暂无可复制的回复");
        return;
    };
    let text = if code_only {
        match extract_last_code_block(reply) {
            Some(code) => code,
            None => {
                screen.show_toast("最后一条回复中没有代码块");
                return;
            }
        }
    } else {
        reply.to_owned()
    };
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    let _ = write!(io::stdout(), "\x1b]52;c;{encoded}\x07");
    let _ = io::stdout().flush();
    screen.show_toast(if code_only {
        "已通过 OSC52 复制最后一段代码"
    } else {
        "已通过 OSC52 复制最后一条回复"
    });
}

fn extract_last_code_block(md: &str) -> Option<String> {
    let mut blocks = Vec::new();
    let mut in_fence = false;
    let mut current = Vec::new();
    for line in md.lines() {
        if line.trim_start().starts_with("```") {
            if in_fence {
                blocks.push(current.join("\n"));
                current.clear();
                in_fence = false;
            } else {
                in_fence = true;
            }
        } else if in_fence {
            current.push(line);
        }
    }
    blocks.pop().filter(|b| !b.is_empty())
}

// ---------------------------------------------------------------------------
// Rendering — Crush / Pi inspired dark RGB UI with live kernel telemetry
// ---------------------------------------------------------------------------

fn draw(frame: &mut Frame, screen: &mut Screen) {
    let area = frame.area();
    frame.render_widget(Block::default().style(ink()), area);
    let busy_strip_h = u16::from(screen.busy && area.height >= 12);
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(busy_strip_h),
        Constraint::Length(editor_height(screen, area.width)),
        Constraint::Length(1),
    ])
    .split(area);

    screen.last_total_width = rows[1].width;
    let can_right_col = rows[1].width >= SIDEBAR_MIN_TERMINAL_WIDTH;
    let show_side = screen.show_sidebar && can_right_col;
    let want_dock = screen.has_visible_sub_dock();
    frame.render_widget(
        Paragraph::new(header_line(screen, rows[0].width, show_side)).style(ink()),
        rows[0],
    );

    let mut side_area: Option<Rect> = None;
    let mut dock_area: Option<Rect> = None;
    let mut dock_vertical = false;
    let mut dock_can_drag_top = false;
    let transcript_area: Rect;

    if can_right_col && (show_side || want_dock) {
        let side_w = screen.effective_sidebar_width(rows[1].width);
        let cols = Layout::horizontal([
            Constraint::Min(SIDEBAR_MIN_CHAT_WIDTH),
            Constraint::Length(side_w),
        ])
        .split(rows[1]);
        transcript_area = cols[0];
        let right_col = cols[1];
        screen.last_chat_height = right_col.height;

        if show_side && want_dock && right_col.height >= 12 {
            // Stack telemetry sidebar (top) and live sub-window dock (bottom) inside the right pane.
            let dock_h = screen.effective_sub_dock_height(right_col.height);
            let splits =
                Layout::vertical([Constraint::Min(6), Constraint::Length(dock_h)]).split(right_col);
            side_area = Some(splits[0]);
            dock_area = Some(splits[1]);
            dock_vertical = true;
            dock_can_drag_top = true;
        } else if show_side {
            side_area = Some(right_col);
        } else {
            // Telemetry sidebar hidden (`Ctrl+B`): sub-window dock uses the full right pane.
            dock_area = Some(right_col);
            dock_vertical = true;
            dock_can_drag_top = false;
        }
    } else {
        // Narrow terminal fallback: no room for a right pane, keep compact bottom dock if needed.
        screen.last_chat_height = rows[1].height;
        if want_dock && rows[1].height >= 12 && rows[1].width >= 36 {
            let dock_h = screen.effective_sub_dock_height(rows[1].height);
            let splits =
                Layout::vertical([Constraint::Min(6), Constraint::Length(dock_h)]).split(rows[1]);
            transcript_area = splits[0];
            dock_area = Some(splits[1]);
            dock_vertical = false;
            dock_can_drag_top = true;
        } else {
            transcript_area = rows[1];
        }
    }

    screen.chat_area = transcript_area;
    screen.sidebar_area = side_area.unwrap_or_default();
    screen.sub_dock_area = dock_area.unwrap_or_default();
    draw_transcript(frame, screen, transcript_area);
    if let Some(side) = side_area {
        draw_sidebar(frame, screen, side);
    }
    if let Some(dock) = dock_area {
        draw_sub_window_dock(frame, screen, dock, dock_vertical, dock_can_drag_top);
    } else {
        for w in &mut screen.sub_windows {
            w.area = Rect::default();
            w.close_rect = None;
        }
    }

    if busy_strip_h > 0 {
        frame.render_widget(
            Paragraph::new(live_working_strip(screen, rows[2].width)).style(ink()),
            rows[2],
        );
    }

    draw_editor(frame, screen, rows[3]);

    let slash_matches = screen.slash_matches();
    if !slash_matches.is_empty() {
        draw_slash_popup(frame, rows[3], &slash_matches, screen.slash_selected);
    } else if let Some((_, _, query, at_matches)) = screen.active_at_matches() {
        draw_at_popup(frame, rows[3], &query, &at_matches, screen.at_selected);
    }
    if let Some(picker) = &screen.agent_picker {
        draw_agent_picker(frame, area, picker);
    }
    if let Some(picker) = &screen.blueprint_picker {
        draw_blueprint_picker(frame, area, picker);
    }
    if let Some(picker) = &screen.model_picker {
        draw_model_picker(frame, area, picker, screen.tick);
    }
    if let Some(picker) = &screen.session_picker {
        draw_session_picker(frame, area, picker);
    }
    if let Some(picker) = &screen.rewind_picker {
        draw_rewind_picker(frame, area, picker);
    }
    if let Some(picker) = &screen.review_picker {
        draw_review_picker(frame, area, picker);
    }
    if let Some(palette) = &screen.palette {
        draw_palette(frame, area, palette);
    }

    frame.render_widget(
        Paragraph::new(footer_line(screen, rows[4].width)).style(ink()),
        rows[4],
    );

    // Draw fullscreen DiffViewer AFTER the footer so it spans cleanly down to the bottom edge
    // with its own context-sensitive keymap, while Security Approvals still surface on top.
    if let Some(viewer) = screen.diff_viewer.as_mut() {
        draw_diff_viewer(frame, area, viewer);
    }
    if let Some(modal) = screen.approval_queue.first() {
        draw_approval_modal(frame, area, modal, screen.approval_queue.len());
    }
}

fn handle_approval_modal_key(runtime: &Runtime, screen: &mut Screen, key: KeyEvent) {
    let Some(modal) = screen.approval_queue.first_mut() else {
        return;
    };
    let chosen: Option<ApprovalDecision> = match key.code {
        KeyCode::Left | KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
            modal.selected = (modal.selected + 3) % 4;
            None
        }
        KeyCode::Right | KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
            modal.selected = (modal.selected + 1) % 4;
            None
        }
        KeyCode::Char('y') | KeyCode::Char('Y') => Some(ApprovalDecision::AllowOnce),
        KeyCode::Char('a') | KeyCode::Char('A') => Some(ApprovalDecision::AllowSession),
        KeyCode::Char('p') | KeyCode::Char('P') => Some(ApprovalDecision::AllowProject),
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Some(ApprovalDecision::Deny {
            reason: Some("rejected in TUI".to_owned()),
        }),
        KeyCode::Enter => Some(match modal.selected {
            0 => ApprovalDecision::AllowOnce,
            1 => ApprovalDecision::AllowSession,
            2 => ApprovalDecision::AllowProject,
            _ => ApprovalDecision::Deny {
                reason: Some("rejected in TUI".to_owned()),
            },
        }),
        _ => None,
    };
    if let Some(decision) = chosen {
        let removed = screen.approval_queue.remove(0);
        let delivered = runtime.resolve_approval(&removed.approval_id, decision.clone());
        let label = match decision {
            ApprovalDecision::AllowOnce => "已放行本次",
            ApprovalDecision::AllowSession => "已本会话放行同类",
            ApprovalDecision::AllowProject => "已写入 .astmora/policy.yaml 永久放行",
            ApprovalDecision::Downgrade { .. } => "已降级为安全参数执行",
            ApprovalDecision::Deny { .. } => "已拒绝",
        };
        if delivered {
            screen.show_toast(format!("审批 [{}]：{label}", removed.tool_name));
        }
    }
}

fn header_line(screen: &Screen, width: u16, sidebar: bool) -> Line<'static> {
    let width = width as usize;
    if width == 0 {
        return Line::raw("");
    }
    let mut left = gradient_spans(
        " ◆ ASTMORA CORE ",
        (244, 114, 182),
        (168, 130, 255),
        None,
        true,
    );
    left.push(Span::styled("╱ ", Style::default().fg(SUBTLE)));
    left.push(Span::styled(
        screen.agent_id.clone(),
        Style::default().fg(FG).add_modifier(Modifier::BOLD),
    ));
    left.push(Span::styled(
        format!(" · {}", screen.session_id),
        Style::default().fg(SUBTLE),
    ));
    let mut right: Vec<Span<'static>> = Vec::new();
    if !sidebar && width >= 96 {
        let model = screen.effective_model();
        if !model.is_empty() {
            right.push(Span::styled(
                truncate_width(model, 22),
                Style::default().fg(TOOL),
            ));
            right.push(Span::raw("  "));
        }
    }
    if let Some(b) = &screen.telemetry.budget {
        let pct = (b.usage_ratio * 100.0).round() as u32;
        let pct_color = if b.hard_exceeded {
            ROSE
        } else if b.soft_exceeded {
            GOLD
        } else {
            MUTED
        };
        right.push(Span::styled(
            format!("{pct}% ctx  "),
            Style::default().fg(pct_color),
        ));
    }
    if screen.busy {
        let sym = THINK_FRAMES[(screen.tick / 3) as usize % THINK_FRAMES.len()];
        let elapsed = screen
            .turn_started_at
            .map(|s| format!(" {:.1}s", s.elapsed().as_secs_f32()))
            .unwrap_or_default();
        right.push(Span::styled(
            format!("{sym} 运行中"),
            Style::default().fg(GOLD).add_modifier(Modifier::BOLD),
        ));
        right.push(Span::styled(
            format!("{elapsed} "),
            Style::default().fg(MUTED),
        ));
    } else {
        right.push(Span::styled("● 内核就绪 ", Style::default().fg(PROMPT)));
    }

    let right_w = line_width(&right);
    if let Some(gs) = &screen.telemetry.git_status {
        let dirty = !gs.files.is_empty();
        let branch_col = if dirty { GOLD } else { PROMPT };
        let base_left_w = line_width(&left);
        // Reserve room for `right` status indicator so `● 内核就绪` / `运行中` NEVER disappears at 80 cols!
        let git_budget = width.saturating_sub(base_left_w + right_w + 3);
        if git_budget >= 8 {
            let max_branch = git_budget.saturating_sub(4).min(22);
            left.push(Span::styled("  ◈ ", Style::default().fg(ACCENT)));
            left.push(Span::styled(
                truncate_width(&gs.branch, max_branch),
                Style::default().fg(branch_col).add_modifier(Modifier::BOLD),
            ));
            if gs.is_worktree && line_width(&left) + right_w + 6 < width {
                left.push(Span::styled(" [WT]", Style::default().fg(PINK)));
            }
            if gs.ahead > 0 && line_width(&left) + right_w + 5 < width {
                left.push(Span::styled(
                    format!(" ↑{}", gs.ahead),
                    Style::default().fg(TOOL),
                ));
            }
            if gs.behind > 0 && line_width(&left) + right_w + 5 < width {
                left.push(Span::styled(
                    format!(" ↓{}", gs.behind),
                    Style::default().fg(ROSE),
                ));
            }
            if dirty && width >= 100 && line_width(&left) + right_w + 12 < width {
                left.push(Span::styled(
                    format!(" +{}", gs.total_additions),
                    Style::default().fg(ADD),
                ));
                left.push(Span::styled(
                    format!(" -{}", gs.total_deletions),
                    Style::default().fg(DELETE),
                ));
            }
        }
    }

    let left_w = line_width(&left);
    let mut spans = left;
    if left_w + right_w < width {
        let gap = width - left_w - right_w;
        if gap >= 6 {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(
                "╱".repeat(gap - 2),
                Style::default().fg(BORDER),
            ));
            spans.push(Span::raw(" "));
        } else {
            spans.push(Span::raw(" ".repeat(gap)));
        }
        spans.extend(right);
    }
    Line::from(spans)
}

fn draw_transcript(frame: &mut Frame, screen: &mut Screen, area: Rect) {
    screen.view_rows = area.height.max(1);
    screen.jump_pill = None;
    if screen.notes.is_empty() {
        screen.note_ranges.clear();
        screen.scroll = 0;
        screen.follow = true;
        let info = WelcomeInfo {
            agent: &screen.agent_id,
            session: &screen.session_id,
            model: screen.effective_model(),
            workspace: &screen.workspace_root,
            plugins: &screen.telemetry.plugins,
            version: &screen.telemetry.version,
        };
        draw_welcome(frame, area, &info);
        return;
    }

    let content_area = if area.width > 2 {
        Rect::new(area.x, area.y, area.width - 1, area.height)
    } else {
        area
    };
    let width = (content_area.width as usize).saturating_sub(2).max(1);
    let (lines, ranges) =
        build_transcript_lines(&screen.notes, width, screen.expand_steps, screen.tick);
    screen.note_ranges = ranges;
    let total_lines = lines.len();
    let max_scroll = u16::try_from(total_lines)
        .unwrap_or(u16::MAX)
        .saturating_sub(screen.view_rows);
    if screen.follow || screen.scroll >= max_scroll {
        screen.follow = true;
        screen.scroll = max_scroll;
    }
    frame.render_widget(
        Paragraph::new(lines)
            .style(ink())
            .scroll((screen.scroll, 0)),
        content_area,
    );

    if total_lines > screen.view_rows as usize && area.width > 2 {
        let bar_area = Rect::new(area.x + area.width - 1, area.y, 1, area.height);
        let mut bar_state =
            ScrollbarState::new(max_scroll as usize + 1).position(screen.scroll as usize);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(Some("│"))
                .track_style(Style::default().fg(BORDER))
                .thumb_symbol("▐")
                .thumb_style(Style::default().fg(BORDER_FOCUS)),
            bar_area,
            &mut bar_state,
        );
    }

    if !screen.follow && screen.scroll < max_scroll && area.width >= 18 && area.height >= 2 {
        let label = " ↓ 回到底部 ";
        let pill_w = UnicodeWidthStr::width(label) as u16;
        let pill = Rect::new(
            content_area.x + content_area.width.saturating_sub(pill_w + 1),
            content_area.y + content_area.height.saturating_sub(1),
            pill_w,
            1,
        );
        screen.jump_pill = Some(pill);
        frame.render_widget(
            Paragraph::new(Span::styled(
                label,
                Style::default()
                    .fg(FG)
                    .bg(SELECT_BG)
                    .add_modifier(Modifier::BOLD),
            )),
            pill,
        );
    }
}

fn live_working_strip(screen: &Screen, width: u16) -> Line<'static> {
    let width = width as usize;
    let sym = THINK_FRAMES[(screen.tick / 3) as usize % THINK_FRAMES.len()];
    let activity = screen
        .notes
        .iter()
        .rev()
        .find_map(|n| {
            let trace = n.trace.as_ref()?;
            if trace.state != StepState::Running {
                return None;
            }
            if trace.key.starts_with("thinking-") {
                return Some("深度思考中…".to_owned());
            }
            let detail = n
                .diff
                .as_ref()
                .map(|d| d.path.as_str())
                .or(n.summary.as_deref())
                .unwrap_or("");
            let label = match n.text.as_str() {
                "edit" | "apply_patch" => "编辑",
                "write" => "写入",
                "bash" | "pty_exec" => "终端",
                "read" | "read_file" => "查阅",
                "grep" | "glob" | "find_symbol" => "搜索",
                other => other,
            };
            if detail.is_empty() {
                Some(format!("正在执行：{label}"))
            } else {
                Some(format!("正在执行：{label} {}", truncate_width(detail, 42)))
            }
        })
        .unwrap_or_else(|| "正在生成回复…".to_owned());

    let elapsed = screen
        .turn_started_at
        .map(|s| format_duration_short(s.elapsed().as_millis() as u64))
        .unwrap_or_else(|| "0.0s".to_owned());

    let mut spans = vec![
        Span::styled(
            format!("  {sym} "),
            Style::default().fg(GOLD).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            truncate_width(&activity, width.saturating_sub(36).max(12)),
            Style::default().fg(FG),
        ),
        Span::styled(format!("  ·  {elapsed}"), Style::default().fg(MUTED)),
    ];
    if let Some((pt, ct)) = screen.telemetry.last_usage_tokens {
        if width >= 72 {
            spans.push(Span::styled(
                format!("  ·  ↑{} ↓{}", fmt_k(pt as usize), fmt_k(ct as usize)),
                Style::default().fg(SUBTLE),
            ));
        }
    }
    if width >= 54 {
        spans.push(Span::styled("  ·  ", Style::default().fg(BORDER)));
        spans.push(Span::styled("Esc", Style::default().fg(GOLD)));
        spans.push(Span::styled(" 中断", Style::default().fg(SUBTLE)));
    }
    Line::from(spans)
}

fn draw_editor(frame: &mut Frame, screen: &Screen, area: Rect) {
    let prompt = if screen.busy { "… " } else { "❯ " };
    let prompt_color = if screen.busy { GOLD } else { PROMPT };
    let modal_open = screen.any_modal_open();
    let border = if screen.busy {
        GOLD
    } else if !modal_open {
        BORDER_FOCUS
    } else {
        BORDER
    };
    let (mode_label, mode_col) = permission_mode_pill(screen.telemetry.permission_mode);
    let left_title = Line::from(vec![
        Span::styled(
            format!(" ◆ {} · {} ", screen.agent_id, screen.session_id),
            Style::default()
                .fg(ACCENT)
                .bg(SURFACE)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("[{mode_label}] "),
            Style::default()
                .fg(mode_col)
                .bg(SURFACE)
                .add_modifier(Modifier::BOLD),
        ),
    ]);
    let (right_title, right_color) = if !screen.pending_images.is_empty() {
        (
            format!(
                " ◆ 已附 {} 张图片 (/image clear) ",
                screen.pending_images.len()
            ),
            PINK,
        )
    } else if screen.draft.text.contains('\n') {
        (
            format!(
                " {} 行 · Shift+⏎ 换行 ",
                screen.draft.text.lines().count().max(1)
            ),
            SUBTLE,
        )
    } else {
        let model = screen.effective_model();
        if !model.is_empty() && area.width >= 76 {
            (
                format!(" {} · Shift+Tab 切档 ", truncate_width(model, 22)),
                SUBTLE,
            )
        } else {
            (" Shift+Tab 切档 · Shift+⏎ 换行 ".to_owned(), SUBTLE)
        }
    };
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border).bg(SURFACE))
        .padding(Padding::new(
            EDITOR_HORIZONTAL_PAD,
            EDITOR_HORIZONTAL_PAD,
            EDITOR_TOP_PAD,
            0,
        ))
        .title(left_title)
        .style(Style::default().bg(SURFACE).fg(FG));
    if area.width >= 44 {
        block = block.title_top(
            Line::from(Span::styled(
                right_title,
                Style::default().fg(right_color).bg(SURFACE),
            ))
            .right_aligned(),
        );
    }

    let inner = block.inner(area);
    let prompt_width = Line::from(prompt).width();
    let room = inner.width.saturating_sub(prompt_width as u16).max(1) as usize;
    let max_rows = inner.height.max(1) as usize;
    let view = editor::view(&screen.draft.text, screen.draft.cursor, room, max_rows);

    let mut lines: Vec<Line<'static>> = Vec::new();
    for (index, row) in view.rows.iter().enumerate() {
        let head = if index == 0 {
            Span::styled(
                prompt,
                Style::default()
                    .fg(prompt_color)
                    .bg(SURFACE)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled(" ".repeat(prompt_width), Style::default().bg(SURFACE))
        };
        let body = if index == 0 && screen.draft.text.is_empty() {
            let hint = if screen.busy {
                "运行中 — 按 Esc 立即中断，或输入新消息排队抢占".to_owned()
            } else if room >= 84 {
                format!(
                    "对 {} 说点什么…  (/ 命令 · @ 文件 · ! Shell · Ctrl+G Diff · Shift+Tab 切档 · Ctrl+K 面板)",
                    screen.agent_id
                )
            } else {
                format!(
                    "对 {} 说点什么…  (/ 命令 · ! Shell · Ctrl+G Diff)",
                    screen.agent_id
                )
            };
            Span::styled(
                truncate_width(&hint, room),
                Style::default().fg(SUBTLE).bg(SURFACE),
            )
        } else {
            Span::styled(row.clone(), Style::default().fg(FG).bg(SURFACE))
        };
        lines.push(Line::from(vec![head, body]));
    }

    frame.render_widget(Paragraph::new(lines).block(block), area);

    if modal_open || inner.width == 0 || inner.height == 0 {
        return;
    }
    let col = (prompt_width + view.cursor_col) as u16;
    let x = inner.x.saturating_add(col);
    let y = inner.y.saturating_add(view.cursor_row as u16);
    if x < inner.x.saturating_add(inner.width) && y < inner.y.saturating_add(inner.height) {
        frame.set_cursor_position((x, y));
    }
}

fn editor_height(screen: &Screen, width: u16) -> u16 {
    let room = width
        .saturating_sub(2 + EDITOR_HORIZONTAL_PAD * 2 + PROMPT_WIDTH)
        .max(1) as usize;
    let rows = editor::rows_needed(&screen.draft.text, room) as u16;
    rows.clamp(MIN_EDITOR_ROWS, MAX_EDITOR_ROWS) + 2 + EDITOR_TOP_PAD
}

fn footer_line(screen: &Screen, width: u16) -> Line<'static> {
    if let Some(toast) = screen.active_toast() {
        return Line::from(vec![
            Span::styled(" ◆ ", Style::default().fg(GOLD)),
            Span::styled(
                truncate_width(toast, (width as usize).saturating_sub(4)),
                Style::default().fg(FG),
            ),
        ]);
    }
    if screen.any_modal_open() {
        return Line::from(vec![
            Span::styled(" ⏎", Style::default().fg(MUTED)),
            Span::styled(" 确认  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("↑↓", Style::default().fg(MUTED)),
            Span::styled(" 移动  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("Esc", Style::default().fg(MUTED)),
            Span::styled(" 关闭", Style::default().fg(SUBTLE)),
        ]);
    }

    let sep = if width >= 128 { "  ·  " } else { " · " };
    let mut spans = vec![
        Span::styled(" /", Style::default().fg(TOOL)),
        Span::styled(format!(" 命令{sep}"), Style::default().fg(SUBTLE)),
        Span::styled("@", Style::default().fg(PROMPT)),
        Span::styled(format!(" 文件{sep}"), Style::default().fg(SUBTLE)),
        Span::styled("Alt+V", Style::default().fg(PINK)),
        Span::styled(format!(" 贴图{sep}"), Style::default().fg(SUBTLE)),
        Span::styled("Ctrl+K", Style::default().fg(MUTED)),
        Span::styled(format!(" 面板{sep}"), Style::default().fg(SUBTLE)),
        Span::styled("Ctrl+G", Style::default().fg(GOLD)),
        Span::styled(format!(" Diff{sep}"), Style::default().fg(SUBTLE)),
        Span::styled("Ctrl+O", Style::default().fg(MUTED)),
        Span::styled(
            format!(
                "{}{sep}",
                if screen.expand_steps {
                    " 收起"
                } else {
                    " 展开"
                }
            ),
            Style::default().fg(SUBTLE),
        ),
        Span::styled("Ctrl+B", Style::default().fg(MUTED)),
        Span::styled(format!(" 侧栏{sep}"), Style::default().fg(SUBTLE)),
        Span::styled(
            "Alt+W",
            Style::default().fg(if screen.has_visible_sub_dock() {
                ACCENT
            } else {
                MUTED
            }),
        ),
        Span::styled(
            if screen.sub_windows.is_empty() {
                format!(" 小窗{sep}")
            } else {
                format!(" 小窗({}){sep}", screen.sub_windows.len())
            },
            Style::default().fg(SUBTLE),
        ),
    ];
    if screen.busy {
        spans.push(Span::styled("Esc", Style::default().fg(GOLD)));
        spans.push(Span::styled(" 中断", Style::default().fg(SUBTLE)));
    } else {
        spans.push(Span::styled("Ctrl+Y", Style::default().fg(MUTED)));
        spans.push(Span::styled(" 复制", Style::default().fg(SUBTLE)));
    }
    if !screen.mouse_capture {
        spans.push(Span::styled(" · [划词模式]", Style::default().fg(GOLD)));
    }
    if line_width(&spans) <= width as usize {
        Line::from(spans)
    } else {
        Line::from(vec![
            Span::styled(" /", Style::default().fg(TOOL)),
            Span::styled(" 命令 · ", Style::default().fg(SUBTLE)),
            Span::styled("Ctrl+G", Style::default().fg(GOLD)),
            Span::styled(" Diff · ", Style::default().fg(SUBTLE)),
            Span::styled("Ctrl+K", Style::default().fg(MUTED)),
            Span::styled(" 面板 · ", Style::default().fg(SUBTLE)),
            Span::styled("Esc", Style::default().fg(MUTED)),
            Span::styled(" 中断 · ", Style::default().fg(SUBTLE)),
            Span::styled("/quit", Style::default().fg(MUTED)),
            Span::styled(" 退出", Style::default().fg(SUBTLE)),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use serde_json::json;

    #[test]
    fn screen_streams_thinking_tools_diff_and_markdown_cleanly() {
        let mut screen = Screen::new(
            "intelligence-hub".into(),
            Some("claude-sonnet-4".into()),
            "default-m".into(),
            PathBuf::from("/workspace/astmora-core"),
            "0.1.0".into(),
            InputHistory::empty(),
        );
        screen.telemetry.plugins = vec!["session-compact".into(), "browser".into()];
        screen.telemetry.budget = Some(ContextBudget {
            context_tokens: 128_000,
            total_tokens: 24_500,
            usage_ratio: 0.19,
            pruned_saved_tokens: 4_200,
            ..Default::default()
        });

        screen.notes.push(Note::user(
            "帮我把 runtime/engine.rs 里的扩展插座补上单元测试".into(),
            Some("15:52".into()),
        ));
        screen.apply_runtime_event(RuntimeEvent::TurnStart {
            agent_id: "intelligence-hub".into(),
            session_id: "main".into(),
            user_seq: 1,
        });
        screen.apply_runtime_event(RuntimeEvent::ThinkingDelta {
            session_id: "main".into(),
            delta: "先定位 Runtime::dispatch_tool，再验证 ToolProvider 和 RuntimeHook。".into(),
        });
        screen.apply_runtime_event(RuntimeEvent::ToolStart {
            session_id: "main".into(),
            call_id: "c1".into(),
            name: "edit".into(),
            arguments: json!({
                "path": "src/runtime/engine.rs",
                "old_text": "other => ToolExecutionOutput::err(\"unknown\")",
                "new_text": "other => self.extensions.execute_external_tool(ctx, other, args).await\n    .unwrap_or_else(|| ToolExecutionOutput::err(\"unknown\"))"
            }),
        });
        screen.apply_runtime_event(RuntimeEvent::ToolResult {
            session_id: "main".into(),
            call_id: "c1".into(),
            name: "edit".into(),
            ok: true,
            output: json!({"ok": true}).to_string(),
            tool_path: Some("src/runtime/engine.rs".into()),
        });
        screen.apply_runtime_event(RuntimeEvent::ContentDelta {
            session_id: "main".into(),
            delta: "已完成改造，核心改动如下：\n\n```rust\nruntime.register_tool_provider(Arc::new(MyTools));\nruntime.register_hook(Arc::new(PolicyGate));\n```\n\n- **ToolProvider**：零改内核注入领域工具\n- **RuntimeHook**：支持调用前拦截与改参".into(),
        });
        screen.apply_runtime_event(RuntimeEvent::Done {
            agent_id: "intelligence-hub".into(),
            session_id: "main".into(),
            assistant_seq: Some(2),
            content: String::new(),
        });

        assert!(!screen.busy);
        assert_eq!(changed_files(&screen.notes).len(), 1);
        assert_eq!(changed_files(&screen.notes)[0].1, 2);
        assert_eq!(changed_files(&screen.notes)[0].2, 1);

        let backend = TestBackend::new(124, 34);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut screen)).unwrap();
        let rendered = buffer_plain_text(terminal.backend().buffer());
        assert!(rendered.contains("ASTMORA CORE"));
        assert!(rendered.contains("内核遥测"));
        assert!(rendered.contains("19%"));
        assert!(rendered.contains("src/runtime/engine.rs"));
        assert!(rendered.contains("register_tool_provider"));

        if let Ok(snap_dir) = std::env::var("ASTMORA_TUI_SNAPSHOT_DIR") {
            let dir = PathBuf::from(snap_dir);
            let _ = std::fs::create_dir_all(&dir);
            dump_buffer_json(
                &dir.join("02_conversation.json"),
                terminal.backend().buffer(),
            );

            // 1. Welcome card + live telemetry sidebar
            let mut welcome_screen = Screen::new(
                "intelligence-hub".into(),
                Some("claude-sonnet-4".into()),
                "default-m".into(),
                PathBuf::from("/home/alex/workspace/projects/astmora/astmora-core"),
                "0.1.0".into(),
                InputHistory::empty(),
            );
            welcome_screen.telemetry.plugins =
                vec!["session-compact".into(), "browser".into(), "web".into()];
            welcome_screen.telemetry.tool_providers = 2;
            welcome_screen.telemetry.hooks = 1;
            welcome_screen.telemetry.budget = Some(ContextBudget {
                context_tokens: 128_000,
                total_tokens: 6_400,
                usage_ratio: 0.05,
                ..Default::default()
            });
            terminal.draw(|f| draw(f, &mut welcome_screen)).unwrap();
            dump_buffer_json(&dir.join("01_welcome.json"), terminal.backend().buffer());

            // 3. Slash popup overlay on active conversation
            screen.draft.set_text("/");
            terminal.draw(|f| draw(f, &mut screen)).unwrap();
            dump_buffer_json(
                &dir.join("03_slash_popup.json"),
                terminal.backend().buffer(),
            );

            // 4. Command Palette overlay
            screen.draft.set_text("");
            screen.palette = Some(Palette::new());
            terminal.draw(|f| draw(f, &mut screen)).unwrap();
            dump_buffer_json(&dir.join("04_palette.json"), terminal.backend().buffer());

            // 5. Model Picker overlay
            screen.palette = None;
            let mut expanded_api_groups = HashSet::new();
            expanded_api_groups.insert("claude".to_owned());
            screen.model_picker = Some(ModelPicker {
                choices: vec![
                    ModelChoice {
                        value: None,
                        label: "MiniMax-M2.5 (默认)".into(),
                        badge: "AUTO".into(),
                        provider: "default".into(),
                        kind: ModelChoiceKind::Auto,
                    },
                    ModelChoice {
                        value: None,
                        label: "Claude".into(),
                        badge: "API".into(),
                        provider: "1 模型".into(),
                        kind: ModelChoiceKind::ApiGroup {
                            group_key: "claude".into(),
                        },
                    },
                    ModelChoice {
                        value: Some("api:claude-sonnet-4".into()),
                        label: "claude-sonnet-4".into(),
                        badge: "API".into(),
                        provider: "anthropic".into(),
                        kind: ModelChoiceKind::ApiModel {
                            group_key: "claude".into(),
                        },
                    },
                    ModelChoice {
                        value: Some("acp:codex".into()),
                        label: "OpenAI Codex CLI (默认)".into(),
                        badge: "ACP".into(),
                        provider: "codex · 1 模型".into(),
                        kind: ModelChoiceKind::AcpEngine,
                    },
                    ModelChoice {
                        value: Some("acp:codex/gpt-5.4".into()),
                        label: "gpt-5.4".into(),
                        badge: "ACP".into(),
                        provider: "codex/gpt-5.4".into(),
                        kind: ModelChoiceKind::AcpSubmodel,
                    },
                    ModelChoice {
                        value: Some("acp:claude".into()),
                        label: "Claude Code CLI (默认)".into(),
                        badge: "ACP".into(),
                        provider: "claude".into(),
                        kind: ModelChoiceKind::AcpEngine,
                    },
                ],
                tab: ModelTab::Acp,
                filter: String::new(),
                selected: 0,
                current: Some("api:claude-sonnet-4".into()),
                probing_count: 0,
                expanded_api_groups,
            });
            terminal.draw(|f| draw(f, &mut screen)).unwrap();
            dump_buffer_json(
                &dir.join("05_model_picker.json"),
                terminal.backend().buffer(),
            );
        }
    }

    fn buffer_plain_text(buf: &ratatui::buffer::Buffer) -> String {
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

    fn color_rgb(c: Color, default: [u8; 3]) -> [u8; 3] {
        match c {
            Color::Rgb(r, g, b) => [r, g, b],
            _ => default,
        }
    }

    fn dump_buffer_json(path: &std::path::Path, buf: &ratatui::buffer::Buffer) {
        let area = buf.area;
        let mut rows = Vec::with_capacity(area.height as usize);
        for y in area.y..area.y + area.height {
            let mut cols = Vec::with_capacity(area.width as usize);
            for x in area.x..area.x + area.width {
                let cell = &buf[(x, y)];
                let fg = color_rgb(cell.fg, [236, 236, 244]);
                let bg = color_rgb(cell.bg, [19, 19, 26]);
                let bold = cell.modifier.contains(Modifier::BOLD);
                let italic = cell.modifier.contains(Modifier::ITALIC);
                cols.push(json!([cell.symbol(), fg, bg, bold, italic]));
            }
            rows.push(cols);
        }
        let payload = json!({
            "width": area.width,
            "height": area.height,
            "rows": rows,
        });
        let _ = std::fs::write(path, serde_json::to_vec(&payload).unwrap());
    }

    #[test]
    fn extract_last_code_block_pulls_fenced_code() {
        let md = "intro\n```rs\nlet a = 1;\n```\nmore\n```python\nprint(42)\n```\n";
        assert_eq!(extract_last_code_block(md).as_deref(), Some("print(42)"));
    }

    #[test]
    fn sidebar_resizes_via_drag_and_helpers_and_renders_polished_sections() {
        let mut screen = Screen::new(
            "intelligence-hub".into(),
            Some("MiniMax-M3.1-Flash".into()),
            "default-m".into(),
            PathBuf::from("/home/alex/workspace/projects/astmora/astmora-core"),
            "0.1.0".into(),
            InputHistory::empty(),
        );
        screen.telemetry.plugins = vec![
            "browser".into(),
            "web".into(),
            "writing".into(),
            "session-compact".into(),
        ];
        screen.telemetry.forks = vec![ForkRunRecord {
            session_id: "fork-1".into(),
            agent_id: "intelligence-hub".into(),
            parent_session_id: "main".into(),
            engine: "api".into(),
            capability: Some("coding".into()),
            goal:
                "在 Rust 仓库 /home/alex/workspace/projects/astmora/astmora-core 里重构侧栏宽度调节"
                    .into(),
            background: false,
            callback: false,
            keep_open: false,
            status: ForkRunStatus::Completed,
            summary: None,
            error: None,
            started_at: Utc::now() - chrono::Duration::seconds(14),
            finished_at: Some(Utc::now()),
        }];
        // Add a `session_open` tool call (should be deduplicated since forks exist) and a `hub_task_list` call.
        screen.apply_runtime_event(RuntimeEvent::ToolStart {
            session_id: "main".into(),
            call_id: "t1".into(),
            name: "session_open".into(),
            arguments: json!({ "capability": "coding", "goal": "duplicate" }),
        });
        screen.apply_runtime_event(RuntimeEvent::ToolResult {
            session_id: "main".into(),
            call_id: "t1".into(),
            name: "session_open".into(),
            ok: true,
            output: json!({"ok": true}).to_string(),
            tool_path: None,
        });
        screen.apply_runtime_event(RuntimeEvent::ToolStart {
            session_id: "main".into(),
            call_id: "t2".into(),
            name: "hub_task_list".into(),
            arguments: json!({}),
        });
        screen.apply_runtime_event(RuntimeEvent::ToolResult {
            session_id: "main".into(),
            call_id: "t2".into(),
            name: "hub_task_list".into(),
            ok: true,
            output: json!({"ok": true}).to_string(),
            tool_path: None,
        });

        let backend = TestBackend::new(130, 34);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut screen)).unwrap();

        let initial_w = screen.sidebar_area.width;
        assert!((36..=44).contains(&initial_w), "adaptive width={initial_w}");

        // Drag the left border 10 columns further left -> sidebar widens by ~10 columns.
        let edge_x = screen.sidebar_area.x;
        let edge_y = screen.sidebar_area.y + 3;
        handle_mouse(
            &mut screen,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: edge_x,
                row: edge_y,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert!(screen.resizing_sidebar);
        handle_mouse(
            &mut screen,
            MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Left),
                column: edge_x.saturating_sub(10),
                row: edge_y,
                modifiers: KeyModifiers::NONE,
            },
        );
        handle_mouse(
            &mut screen,
            MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: edge_x.saturating_sub(10),
                row: edge_y,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert!(!screen.resizing_sidebar);
        terminal.draw(|f| draw(f, &mut screen)).unwrap();
        assert_eq!(screen.sidebar_area.width, initial_w + 10);

        // Verify middle-path truncation preserves the basename `astmora-core`, packs flow-wrap cleanly,
        // and `session_open` is deduplicated from Recent Tools while `hub_task_list` stays visible.
        let side_text: String = sidebar_lines(&screen, 32)
            .into_iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            side_text.contains("astmora-core"),
            "sidebar lost basename:\n{side_text}"
        );
        assert!(
            side_text.contains("session-compact"),
            "sidebar truncated packs:\n{side_text}"
        );
        assert!(
            side_text.contains("[coding]"),
            "sidebar missing fork badge:\n{side_text}"
        );
        assert!(
            side_text.contains("hub_task_list"),
            "sidebar missing recent tool:\n{side_text}"
        );
        assert!(
            !side_text.contains("session_open"),
            "duplicate session_open still shown:\n{side_text}"
        );

        // Verify keyboard step resize clamps cleanly.
        screen.adjust_sidebar_width(4);
        assert_eq!(screen.sidebar_width, Some(initial_w + 14));
        screen.set_sidebar_width(999);
        assert!(screen.sidebar_width.unwrap() <= SIDEBAR_MAX_WIDTH);

        // Verify wide terminal fills full chat pane width past the old 116-col cap (no right dead void).
        screen.sidebar_width = None;
        screen
            .notes
            .push(Note::user("宽屏填充验证消息".into(), Some("20:26".into())));
        let wide_backend = TestBackend::new(200, 30);
        let mut wide_term = Terminal::new(wide_backend).unwrap();
        wide_term.draw(|f| draw(f, &mut screen)).unwrap();
        let wide_chat_w = screen.chat_area.width as usize;
        assert!(
            wide_chat_w > 140,
            "expected wide chat area, got {wide_chat_w}"
        );
        let buf = wide_term.backend().buffer();
        // Timestamp on the user card is right-aligned to the full chat width (far beyond col 116).
        let user_row = (0..30u16)
            .find(|&y| {
                let row: String = (0..200u16).map(|x| buf[(x, y)].symbol()).collect();
                row.contains("20:26")
            })
            .expect("user header row with timestamp missing");
        let ts_col = (0..200u16)
            .find(|&x| buf[(x, user_row)].symbol() == "2" && buf[(x + 2, user_row)].symbol() == ":")
            .expect("timestamp column missing");
        assert!(
            ts_col > 130,
            "user card timestamp stopped early at col {ts_col} (chat_w={wide_chat_w})"
        );
    }

    #[test]
    fn sub_window_dock_streams_parallel_logs_scrolls_resizes_and_closes() {
        let mut screen = Screen::new(
            "intelligence-hub".into(),
            Some("MiniMax-M3.1-Flash".into()),
            "default-m".into(),
            PathBuf::from("/home/alex/workspace/projects/astmora/astmora-core"),
            "0.1.0".into(),
            InputHistory::empty(),
        );

        // Two parallel sub-windows (a coding fork + a delegated specialist agent) arrive on the bus.
        screen.apply_sub_window_event(
            "intelligence-hub",
            &RuntimeEvent::SessionForked {
                parent_session_id: "main".into(),
                session_id: "fork-code-1".into(),
                engine: "api".into(),
                goal: "修复 /home/alex/workspace/projects/astmora/astmora-core/src/lib.rs 编译警告"
                    .into(),
                capability: Some("coding".into()),
                background: true,
            },
        );
        screen.apply_sub_window_event(
            "intelligence-hub",
            &RuntimeEvent::ToolStart {
                session_id: "fork-code-1".into(),
                call_id: "fc-1".into(),
                name: "bash".into(),
                arguments: json!({ "command": "cargo test --lib" }),
            },
        );
        screen.apply_sub_window_event(
            "intelligence-hub",
            &RuntimeEvent::ToolResult {
                session_id: "fork-code-1".into(),
                call_id: "fc-1".into(),
                name: "bash".into(),
                ok: true,
                output:
                    json!({ "ok": true, "exit_code": 0, "stdout": "test result: ok. 79 passed" })
                        .to_string(),
                tool_path: None,
            },
        );
        screen.apply_sub_window_event(
            "research-analyst",
            &RuntimeEvent::TurnStart {
                agent_id: "research-analyst".into(),
                session_id: "bg-r1".into(),
                user_seq: 1,
            },
        );
        screen.apply_sub_window_event(
            "research-analyst",
            &RuntimeEvent::ContentDelta {
                session_id: "bg-r1".into(),
                delta: "正在汇总最新调研结论".into(),
            },
        );

        assert_eq!(screen.sub_windows.len(), 2);
        assert!(screen.has_visible_sub_dock());

        let backend = TestBackend::new(150, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut screen)).unwrap();
        let plain = buffer_plain_text(terminal.backend().buffer());
        assert!(
            plain.contains("[coding]"),
            "missing coding mini-window:\n{plain}"
        );
        assert!(
            plain.contains("[research-analyst]"),
            "missing specialist mini-window:\n{plain}"
        );
        assert!(
            plain.contains("cargo test --lib"),
            "missing tool log:\n{plain}"
        );
        assert!(
            plain.contains("exit=0"),
            "missing tool result summary:\n{plain}"
        );
        assert!(
            plain.contains("正在汇总最新调研结论"),
            "missing streaming content:\n{plain}"
        );

        // Sub-window dock lives on the right pane (stacked under telemetry), keeping chat full-height.
        assert!(
            screen.sub_dock_area.x >= screen.chat_area.x + screen.chat_area.width,
            "expected sub-window dock on the right side: chat={:?} dock={:?}",
            screen.chat_area,
            screen.sub_dock_area
        );
        assert_eq!(
            screen.chat_area.height,
            screen.sidebar_area.height + screen.sub_dock_area.height,
            "main transcript should remain full-height next to right pane"
        );

        // Drag the top edge of the right-side dock upward by 4 rows -> dock height increases.
        let initial_h = screen.sub_dock_area.height;
        let top_y = screen.sub_dock_area.y;
        let mid_x = screen.sub_dock_area.x + 5;
        handle_mouse(
            &mut screen,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: mid_x,
                row: top_y,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert!(screen.resizing_sub_dock);
        handle_mouse(
            &mut screen,
            MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Left),
                column: mid_x,
                row: top_y.saturating_sub(4),
                modifiers: KeyModifiers::NONE,
            },
        );
        handle_mouse(
            &mut screen,
            MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: mid_x,
                row: top_y.saturating_sub(4),
                modifiers: KeyModifiers::NONE,
            },
        );
        assert!(!screen.resizing_sub_dock);
        terminal.draw(|f| draw(f, &mut screen)).unwrap();
        assert_eq!(screen.sub_dock_area.height, initial_h + 4);

        // Drag the left edge of the right-side sub-window dock left by 6 cols -> widens right pane.
        let initial_w = screen.sub_dock_area.width;
        let left_x = screen.sub_dock_area.x;
        let mid_y = screen.sub_dock_area.y + 3;
        handle_mouse(
            &mut screen,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: left_x,
                row: mid_y,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert!(screen.resizing_sidebar);
        handle_mouse(
            &mut screen,
            MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Left),
                column: left_x.saturating_sub(6),
                row: mid_y,
                modifiers: KeyModifiers::NONE,
            },
        );
        handle_mouse(
            &mut screen,
            MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: left_x.saturating_sub(6),
                row: mid_y,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert!(!screen.resizing_sidebar);
        terminal.draw(|f| draw(f, &mut screen)).unwrap();
        assert_eq!(screen.sub_dock_area.width, initial_w + 6);

        // Hiding telemetry sidebar (`Ctrl+B`) lets the right-side sub-window dock expand full height.
        screen.show_sidebar = false;
        terminal.draw(|f| draw(f, &mut screen)).unwrap();
        assert_eq!(screen.sidebar_area.width, 0);
        assert_eq!(screen.sub_dock_area.height, screen.chat_area.height);
        assert!(screen.sub_dock_area.x >= screen.chat_area.x + screen.chat_area.width);
        screen.show_sidebar = true;
        terminal.draw(|f| draw(f, &mut screen)).unwrap();

        // Click `[×]` on the first visible mini-window -> dismisses it.
        let close_box = screen.sub_windows[0]
            .close_rect
            .expect("close rect missing");
        handle_mouse(
            &mut screen,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: close_box.x,
                row: close_box.y,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert_eq!(screen.sub_windows.len(), 1);

        // Finishing the remaining fork marks it Completed and `clear_finished_sub_windows` removes it.
        screen.apply_sub_window_event(
            "intelligence-hub",
            &RuntimeEvent::SessionFinished {
                parent_session_id: "main".into(),
                session_id: "fork-code-1".into(),
                ok: true,
                summary: "已修复全部警告".into(),
                background: true,
            },
        );
        assert_eq!(screen.sub_windows[0].status, SubWindowStatus::Completed);
        assert_eq!(screen.clear_finished_sub_windows(), 1);
        assert!(!screen.has_visible_sub_dock());
    }

    #[test]
    fn approval_modal_renders_and_queues_security_events_cleanly() {
        use astmora_core::runtime::RiskLevel;
        use ratatui::backend::TestBackend;

        let mut screen = Screen::new(
            "software-lead".into(),
            Some("MiniMax-M3".into()),
            "MiniMax-M3".into(),
            PathBuf::from("/tmp/ws"),
            "0.1.0".into(),
            InputHistory::empty(),
        );
        screen.apply_runtime_event(RuntimeEvent::ApprovalRequired {
            session_id: "main".into(),
            approval_id: "apr-12345678".into(),
            tool_name: "bash".into(),
            risk: RiskLevel::High,
            reason: "`git push --force` rewrites remote history and requires approval".into(),
            summary: "git push --force origin main".into(),
            approval_key: "bash:git_push".into(),
            source: None,
            category: None,
            title: None,
            flow: None,
            stage_index: None,
            stage_total: None,
            stage_label: None,
            details: None,
            allowed_decisions: Vec::new(),
            downgrade_label: None,
        });
        assert!(screen.any_modal_open());
        assert_eq!(screen.approval_queue.len(), 1);

        let backend = TestBackend::new(100, 32);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut screen)).unwrap();

        let rendered: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        let compact: String = rendered.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(compact.contains("安全操作审批"), "rendered={rendered}");
        assert!(rendered.contains("git push --force origin main"));
        assert!(compact.contains("[Y]允许本次"));
        assert!(compact.contains("[A]本会话同类"));
        assert!(compact.contains("[P]本项目永久"));
        assert!(compact.contains("[N]拒绝"));

        screen.apply_runtime_event(RuntimeEvent::ApprovalResolved {
            session_id: "main".into(),
            approval_id: "apr-12345678".into(),
            tool_name: "bash".into(),
            decision: ApprovalDecision::AllowSession,
            reason: None,
        });
        assert!(!screen.any_modal_open());
    }

    #[test]
    fn header_and_sidebar_render_live_git_telemetry_and_worktree_badge() {
        use astmora_core::runtime::{GitFileKind, GitFileStatus};
        use ratatui::backend::TestBackend;

        let mut screen = Screen::new(
            "intelligence-hub".into(),
            Some("MiniMax-M3.1-Flash".into()),
            "default-m".into(),
            PathBuf::from("/tmp/repo"),
            "0.1.0".into(),
            InputHistory::empty(),
        );
        screen.telemetry.git_status = Some(GitRepoStatus {
            repo_root: PathBuf::from("/tmp/repo"),
            branch: "feat/git-native".into(),
            head_short: "a1b2c3d".into(),
            is_worktree: false,
            ahead: 2,
            behind: 1,
            files: vec![
                GitFileStatus {
                    path: "src/runtime/git.rs".into(),
                    old_path: None,
                    staged: None,
                    unstaged: Some(GitFileKind::Modified),
                    additions: 42,
                    deletions: 7,
                },
                GitFileStatus {
                    path: "src/new_untracked.rs".into(),
                    old_path: None,
                    staged: None,
                    unstaged: Some(GitFileKind::Untracked),
                    additions: 15,
                    deletions: 0,
                },
            ],
            total_additions: 57,
            total_deletions: 7,
            worktrees: Vec::new(),
        });
        screen.telemetry.worktrees = vec![WorktreeRecord {
            id: "fork-wt1".into(),
            session_id: "fork-wt1".into(),
            agent_id: "intelligence-hub".into(),
            repo_root: PathBuf::from("/tmp/repo"),
            path: PathBuf::from("/tmp/repo/.astmora/worktrees/fork-wt1"),
            branch: "astmora/fork-wt1".into(),
            base_branch: "main".into(),
            base_commit: "a1b2c3d".into(),
            goal: "parallel refactor".into(),
            status: WorktreeStatus::ReadyForReview,
            changed_files: vec!["src/lib.rs".into()],
            additions: 10,
            deletions: 2,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }];

        let backend = TestBackend::new(136, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut screen)).unwrap();
        let rendered = buffer_plain_text(terminal.backend().buffer());
        assert!(
            rendered.contains("feat/git-native"),
            "missing branch:\n{rendered}"
        );
        assert!(rendered.contains("↑2"), "missing ahead:\n{rendered}");
        assert!(rendered.contains("↓1"), "missing behind:\n{rendered}");
        assert!(
            rendered.contains("Git 变更"),
            "missing sidebar Git section:\n{rendered}"
        );
        assert!(
            rendered.contains("src/runtime/git.rs"),
            "missing dirty file:\n{rendered}"
        );
        assert!(
            rendered.contains("Worktree"),
            "missing worktree badge:\n{rendered}"
        );
        assert!(
            rendered.contains("Ctrl+G"),
            "missing Ctrl+G footer hint:\n{rendered}"
        );
        assert_eq!(editor_height(&screen, 136), 5);

        // Clicking a Git file row in the sidebar returns the exact target file hit!
        let file_line_idx = screen
            .sidebar_git_hits
            .iter()
            .find_map(|(idx, hit)| {
                (*hit == SidebarGitHit::WorkingTree(Some("src/runtime/git.rs".into())))
                    .then_some(*idx)
            })
            .expect("sidebar git file hit missing");
        let (click_x, click_y) = (
            screen.sidebar_area.x + 5,
            screen.sidebar_area.y + 1 + file_line_idx as u16,
        );
        let click_hit = handle_mouse(
            &mut screen,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: click_x,
                row: click_y,
                modifiers: KeyModifiers::NONE,
            },
        );
        assert_eq!(
            click_hit,
            Some(SidebarGitHit::WorkingTree(Some(
                "src/runtime/git.rs".into()
            )))
        );
    }

    #[test]
    fn transcript_collapses_exploration_renders_syntax_diff_error_card_mode_pill_and_busy_strip() {
        use ratatui::backend::TestBackend;
        use serde_json::json;

        let mut screen = Screen::new(
            "intelligence-hub".into(),
            Some("MiniMax-M3.1-Flash".into()),
            "default-m".into(),
            PathBuf::from("/tmp/ws"),
            "0.1.0".into(),
            InputHistory::empty(),
        );
        screen.telemetry.permission_mode = PermissionMode::ReadOnly;
        screen.telemetry.last_usage_tokens = Some((12_400, 1_800));
        screen.notes.push(Note::user(
            "排查抓取桌面句柄失败原因".into(),
            Some("16:12".into()),
        ));

        // 1. Three consecutive read-only exploration steps -> should collapse into 1 summary row!
        for (cid, name, args, out) in [
            (
                "e1",
                "grep",
                json!({"query": "OpenInputDesktop"}),
                "crates/winmedia/src/capture_wgc.rs:42",
            ),
            (
                "e2",
                "glob",
                json!({"query": "crates/winmedia/**/*.rs"}),
                "crates/winmedia/src/capture_wgc.rs",
            ),
            (
                "e3",
                "read",
                json!({"path": "crates/winmedia/src/capture_wgc.rs"}),
                "use windows::Win32::System;",
            ),
        ] {
            screen.apply_runtime_event(RuntimeEvent::ToolStart {
                session_id: "main".into(),
                call_id: cid.into(),
                name: name.into(),
                arguments: args,
            });
            screen.apply_runtime_event(RuntimeEvent::ToolResult {
                session_id: "main".into(),
                call_id: cid.into(),
                name: name.into(),
                ok: true,
                output: out.into(),
                tool_path: None,
            });
        }

        // 2. A failed `edit` with inline syntax-highlighted diff card + crimson ERROR callout!
        screen.apply_runtime_event(RuntimeEvent::ToolStart {
            session_id: "main".into(),
            call_id: "ed1".into(),
            name: "edit".into(),
            arguments: json!({
                "path": "crates/winmedia/src/capture_wgc.rs",
                "old_text": "use windows::Win32::System::StationsAndDesktops::DF_ALLOWOTHERACCOUNTHOOK;\nif let Ok(h) = OpenInputDesktop(0, false, DESKTOP_READOBJECTS) {",
                "new_text": "use windows::Win32::System::StationsAndDesktops::DESKTOP_READOBJECTS;\nif let Ok(h) = OpenInputDesktop(Default::default(), false, DESKTOP_READOBJECTS) {"
            }),
        });
        screen.apply_runtime_event(RuntimeEvent::ToolResult {
            session_id: "main".into(),
            call_id: "ed1".into(),
            name: "edit".into(),
            ok: false,
            output: json!({
                "error": "File has been modified since read, either by the user or by a linter. Read it again before attempting to write it."
            })
            .to_string(),
            tool_path: Some("crates/winmedia/src/capture_wgc.rs".into()),
        });

        // 3. Active running bash step + busy turn -> shows live bottom working strip above editor!
        screen.apply_runtime_event(RuntimeEvent::TurnStart {
            agent_id: "intelligence-hub".into(),
            session_id: "main".into(),
            user_seq: 1,
        });
        screen.apply_runtime_event(RuntimeEvent::ToolStart {
            session_id: "main".into(),
            call_id: "sh1".into(),
            name: "bash".into(),
            arguments: json!({"command": "cargo test -p winmedia"}),
        });

        let backend = TestBackend::new(132, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &mut screen)).unwrap();
        let rendered = buffer_plain_text(terminal.backend().buffer());

        assert!(
            rendered.contains("查阅 · 2 搜索, 1 文件"),
            "missing collapsed exploration:\n{rendered}"
        );
        assert!(
            rendered.contains("编辑"),
            "missing semantic edit label:\n{rendered}"
        );
        assert!(
            rendered.contains("capture_wgc.rs"),
            "missing split basename:\n{rendered}"
        );
        assert!(
            rendered.contains("crates/winmedia/src/"),
            "missing split parent dir:\n{rendered}"
        );
        assert!(
            rendered.contains("执行失败"),
            "missing failed badge:\n{rendered}"
        );
        assert!(
            rendered.contains("ERROR"),
            "missing ERROR callout header:\n{rendered}"
        );
        assert!(
            rendered.contains("File has been modified since read"),
            "missing crimson error body:\n{rendered}"
        );
        assert!(
            rendered.contains("正在执行：终端 cargo test -p winmedia"),
            "missing live working strip:\n{rendered}"
        );
        assert!(
            rendered.contains("[只读]"),
            "missing ReadOnly mode pill on editor:\n{rendered}"
        );

        if let Ok(dump_path) = std::env::var("ASTMORA_COMPETITOR_SNAP_JSON") {
            dump_buffer_json(
                std::path::Path::new(&dump_path),
                terminal.backend().buffer(),
            );
        }

        // Clicking the collapsed exploration row expands all 3 steps inside the group!
        let (group_range, start_line, _) = screen
            .note_ranges
            .iter()
            .find(|(r, _, _)| r.len() == 3)
            .cloned()
            .expect("collapsed exploration range missing");
        assert_eq!(group_range.len(), 3);
        let click_row =
            screen.chat_area.y + (start_line.saturating_sub(screen.scroll as usize)) as u16;
        let click_col = screen.chat_area.x + 6;
        handle_mouse(
            &mut screen,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: click_col,
                row: click_row,
                modifiers: KeyModifiers::NONE,
            },
        );
        for idx in group_range {
            assert_eq!(screen.notes[idx].expanded, Some(true));
        }
    }

    #[test]
    fn idle_screen_skips_animation_redraws_and_expires_old_toasts() {
        let mut screen = Screen::new(
            "hub".into(),
            None,
            "m".into(),
            PathBuf::from("."),
            "0.1.0".into(),
            InputHistory::empty(),
        );
        assert!(!screen.has_live_animation());

        screen.busy = true;
        assert!(screen.has_live_animation());
        screen.busy = false;
        assert!(!screen.has_live_animation());

        screen.probing_acp.insert("codex".into());
        assert!(screen.has_live_animation());
        screen.probing_acp.clear();
        assert!(!screen.has_live_animation());

        screen.toast = Some(("hi".into(), Instant::now() - Duration::from_secs(5)));
        assert!(screen.expire_toast_if_needed());
        assert!(screen.toast.is_none());
        assert!(!screen.expire_toast_if_needed());
    }
}
