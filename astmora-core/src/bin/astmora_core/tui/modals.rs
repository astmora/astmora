//! Floating modals, slash command autocomplete, model/agent pickers, and the welcome card
//! for the embedded `astmora-core` TUI.

use std::collections::HashSet;
use std::path::Path;

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, HighlightSpacing, List, ListItem, ListState, Padding,
    Paragraph,
};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use super::markdown::wrap_text;
use super::theme::*;

#[derive(Clone, Copy)]
pub struct SlashSpec {
    pub cmd: &'static str,
    pub desc: &'static str,
    pub key: &'static str,
}

pub const SLASH_SPECS: &[SlashSpec] = &[
    SlashSpec {
        cmd: "/model",
        desc: "切换 ACP / API 模型",
        key: "",
    },
    SlashSpec {
        cmd: "/new",
        desc: "新建独立对话会话",
        key: "",
    },
    SlashSpec {
        cmd: "/sessions",
        desc: "切换或管理历史会话",
        key: "",
    },
    SlashSpec {
        cmd: "/rewind",
        desc: "回滚文件修改快照（时间机器）",
        key: "",
    },
    SlashSpec {
        cmd: "/tree",
        desc: "无损会话树分支管理 (/tree | /tree branch <seq> [label] | /tree switch <id> [--restore])",
        key: "",
    },
    SlashSpec {
        cmd: "/mode",
        desc: "查看或切换安全权限档位 (read_only|workspace_write|danger_full_access)",
        key: "",
    },
    SlashSpec {
        cmd: "/policy",
        desc: "查看/初始化/重载项目策略与 Hooks (.astmora/policy.yaml)",
        key: "",
    },
    SlashSpec {
        cmd: "/board",
        desc: "查看或管理任务看板 (add <标题>|start <id>|done <id>|del <id>)",
        key: "",
    },
    SlashSpec {
        cmd: "/diff",
        desc: "打开全屏 Git Diff 审阅工作台 (Working/Staged/Turn/Worktree)",
        key: "Ctrl+G",
    },
    SlashSpec {
        cmd: "/review",
        desc: "独立只读代码审阅 (未提交 / PR分支 / 指定Commit / 自定义)",
        key: "",
    },
    SlashSpec {
        cmd: "/commit",
        desc: "Git 提交暂存改动或由 AI 按仓库风格生成 Commit 信息",
        key: "",
    },
    SlashSpec {
        cmd: "/worktree",
        desc: "管理并行 Fork 隔离 Git Worktree (list|diff|merge|discard)",
        key: "",
    },
    SlashSpec {
        cmd: "/image",
        desc: "附带本地图片或剪贴板截图",
        key: "Alt+V",
    },
    SlashSpec {
        cmd: "/agent",
        desc: "切换或选择智能体",
        key: "",
    },
    SlashSpec {
        cmd: "/spawn",
        desc: "从蓝图模板孵化专家智能体",
        key: "",
    },
    SlashSpec {
        cmd: "/palette",
        desc: "打开命令面板",
        key: "Ctrl+K",
    },
    SlashSpec {
        cmd: "/expand",
        desc: "展开 / 折叠思考与工具详情",
        key: "Ctrl+O",
    },
    SlashSpec {
        cmd: "/sidebar",
        desc: "开关或调宽侧栏 (44|wide|compact|reset)",
        key: "Ctrl+B",
    },
    SlashSpec {
        cmd: "/windows",
        desc: "开关/调高其他窗口滚动小窗 (clear|tall|12)",
        key: "Alt+W",
    },
    SlashSpec {
        cmd: "/context",
        desc: "查看当前上下文 Token 预算",
        key: "",
    },
    SlashSpec {
        cmd: "/plugins",
        desc: "查看已加载插件与扩展插座",
        key: "",
    },
    SlashSpec {
        cmd: "/copy",
        desc: "复制最后一条回复",
        key: "Ctrl+Y",
    },
    SlashSpec {
        cmd: "/copy code",
        desc: "复制最后一段代码块",
        key: "",
    },
    SlashSpec {
        cmd: "/reload",
        desc: "从 SQLite 重新加载会话历史",
        key: "",
    },
    SlashSpec {
        cmd: "/clear",
        desc: "清空当前屏幕（保留历史）",
        key: "Ctrl+L",
    },
    SlashSpec {
        cmd: "/mouse",
        desc: "切换鼠标滚轮 / 划词模式",
        key: "",
    },
    SlashSpec {
        cmd: "/stop",
        desc: "停止当前运行中的回合",
        key: "Esc",
    },
    SlashSpec {
        cmd: "/help",
        desc: "查看命令与快捷键",
        key: "",
    },
    SlashSpec {
        cmd: "/quit",
        desc: "退出 astmora-core",
        key: "Ctrl+C×2",
    },
];

/// Return matching slash commands when the draft is a single-line `/` query.
/// Supports prefix match (rank 0), command substring (rank 1), and description keyword match (rank 2).
pub fn matching_slashes(draft: &str) -> Vec<&'static SlashSpec> {
    if !draft.starts_with('/')
        || draft.starts_with("//")
        || draft.contains('\n')
        || draft.contains(' ')
    {
        return Vec::new();
    }
    let query = draft.to_ascii_lowercase();
    let bare = query.trim_start_matches('/');
    if bare.is_empty() {
        return SLASH_SPECS.iter().collect();
    }
    let mut scored: Vec<(u8, usize, &'static SlashSpec)> = SLASH_SPECS
        .iter()
        .enumerate()
        .filter_map(|(idx, spec)| {
            let cmd_lo = spec.cmd.to_ascii_lowercase();
            let desc_lo = spec.desc.to_ascii_lowercase();
            let rank = if cmd_lo.starts_with(&query) {
                0
            } else if cmd_lo.contains(bare) {
                1
            } else if desc_lo.contains(bare) {
                2
            } else {
                return None;
            };
            Some((rank, idx, spec))
        })
        .collect();
    scored.sort_by_key(|(rank, idx, _)| (*rank, *idx));
    scored.into_iter().map(|(_, _, spec)| spec).collect()
}

pub fn draw_slash_popup(frame: &mut Frame, above: Rect, matches: &[&SlashSpec], selected: usize) {
    if matches.is_empty() || above.y < 3 || above.width < 24 {
        return;
    }
    let visible = matches.len().min(8);
    let height = ((visible as u16) + 2).min(above.y);
    let width = 60.min(above.width);
    let popup = Rect::new(above.x, above.y.saturating_sub(height), width, height);
    let inner_w = width.saturating_sub(4) as usize;

    let items: Vec<ListItem> = matches
        .iter()
        .map(|spec| {
            let cmd_w = UnicodeWidthStr::width(spec.cmd);
            let key_w = UnicodeWidthStr::width(spec.key);
            let cmd_col = 13usize;
            let cmd_pad = cmd_col.saturating_sub(cmd_w);
            let desc_room = inner_w
                .saturating_sub(cmd_col + key_w + usize::from(key_w > 0) * 2)
                .max(1);
            let desc = truncate_width(spec.desc, desc_room);
            let desc_w = UnicodeWidthStr::width(desc.as_str());
            let mut spans = vec![
                Span::styled(
                    spec.cmd,
                    Style::default().fg(TOOL).add_modifier(Modifier::BOLD),
                ),
                Span::raw(" ".repeat(cmd_pad)),
                Span::styled(desc, Style::default().fg(MUTED)),
            ];
            if key_w > 0 {
                let gap = inner_w.saturating_sub(cmd_col + desc_w + key_w);
                spans.push(Span::raw(" ".repeat(gap.max(1))));
                spans.push(Span::styled(spec.key, Style::default().fg(SUBTLE)));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();

    let mut state = ListState::default();
    state.select(Some(selected.min(matches.len().saturating_sub(1))));
    frame.render_widget(Clear, popup);
    frame.render_stateful_widget(
        List::new(items)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::default().fg(BORDER_FOCUS).bg(SURFACE))
                    .title(" / 命令 ")
                    .title_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
                    .style(Style::default().bg(SURFACE).fg(FG)),
            )
            .style(Style::default().bg(SURFACE).fg(FG))
            .highlight_style(
                Style::default()
                    .bg(SELECT_BG)
                    .fg(FG)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol("▌ ")
            .highlight_spacing(HighlightSpacing::Always),
        popup,
        &mut state,
    );
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PaletteAction {
    SwitchAgent,
    SpawnFromBlueprint,
    SwitchModel,
    NewSession,
    SwitchSession,
    RewindCheckpoint,
    ShowDiff,
    ReviewCode,
    CommitChanges,
    ListWorktrees,
    PasteClipboardImage,
    ToggleExpand,
    ToggleSidebar,
    WidenSidebar,
    NarrowSidebar,
    ResetSidebarWidth,
    ToggleSubWindows,
    ClearFinishedSubWindows,
    InspectContext,
    ListPlugins,
    CopyReply,
    CopyCode,
    ReloadTimeline,
    ClearScreen,
    ToggleMouse,
    StopTurn,
    Quit,
}

pub struct PaletteItem {
    pub title: &'static str,
    pub cmd: &'static str,
    pub alias: &'static str,
    pub shortcut: &'static str,
    pub action: PaletteAction,
}

pub const PALETTE_ITEMS: &[PaletteItem] = &[
    PaletteItem {
        title: "切换模型 / ACP 引擎",
        cmd: "/model",
        alias: "model llm acp api switch",
        shortcut: "",
        action: PaletteAction::SwitchModel,
    },
    PaletteItem {
        title: "新建独立对话会话",
        cmd: "/new",
        alias: "new session chat thread",
        shortcut: "",
        action: PaletteAction::NewSession,
    },
    PaletteItem {
        title: "切换 / 管理历史会话",
        cmd: "/sessions",
        alias: "sessions list resume switch history",
        shortcut: "",
        action: PaletteAction::SwitchSession,
    },
    PaletteItem {
        title: "回滚文件修改快照",
        cmd: "/rewind",
        alias: "rewind undo checkpoint restore rollback",
        shortcut: "",
        action: PaletteAction::RewindCheckpoint,
    },
    PaletteItem {
        title: "打开全屏 Git Diff 审阅工作台",
        cmd: "/diff",
        alias: "diff git status changes review hunk stage",
        shortcut: "Ctrl+G",
        action: PaletteAction::ShowDiff,
    },
    PaletteItem {
        title: "发起独立只读代码审阅 (4 种预设)",
        cmd: "/review",
        alias: "review pr commit audit code check",
        shortcut: "",
        action: PaletteAction::ReviewCode,
    },
    PaletteItem {
        title: "提交暂存改动 / AI 生成 Commit",
        cmd: "/commit",
        alias: "commit git stage message",
        shortcut: "",
        action: PaletteAction::CommitChanges,
    },
    PaletteItem {
        title: "管理并行 Fork Git Worktree",
        cmd: "/worktree",
        alias: "worktree branch merge fork isolate",
        shortcut: "",
        action: PaletteAction::ListWorktrees,
    },
    PaletteItem {
        title: "粘贴剪贴板图片到本轮输入",
        cmd: "/image",
        alias: "image screenshot paste clipboard vision",
        shortcut: "Alt+V",
        action: PaletteAction::PasteClipboardImage,
    },
    PaletteItem {
        title: "切换智能体",
        cmd: "/agent",
        alias: "agent switch hub",
        shortcut: "",
        action: PaletteAction::SwitchAgent,
    },
    PaletteItem {
        title: "从蓝图模板孵化专家智能体",
        cmd: "/spawn",
        alias: "spawn blueprint create specialist agent foundry",
        shortcut: "",
        action: PaletteAction::SpawnFromBlueprint,
    },
    PaletteItem {
        title: "展开 / 折叠思考与工具详情",
        cmd: "/expand",
        alias: "expand fold toggle steps thinking",
        shortcut: "Ctrl+O",
        action: PaletteAction::ToggleExpand,
    },
    PaletteItem {
        title: "显示 / 隐藏内核遥测侧栏",
        cmd: "/sidebar",
        alias: "sidebar drawer panel telemetry",
        shortcut: "Ctrl+B",
        action: PaletteAction::ToggleSidebar,
    },
    PaletteItem {
        title: "加宽内核遥测侧栏",
        cmd: "/sidebar wide",
        alias: "sidebar widen resize wider width",
        shortcut: "Alt+]",
        action: PaletteAction::WidenSidebar,
    },
    PaletteItem {
        title: "收窄内核遥测侧栏",
        cmd: "/sidebar compact",
        alias: "sidebar narrow resize smaller width",
        shortcut: "Alt+[",
        action: PaletteAction::NarrowSidebar,
    },
    PaletteItem {
        title: "重置侧栏为自适应宽度",
        cmd: "/sidebar reset",
        alias: "sidebar reset auto width default",
        shortcut: "",
        action: PaletteAction::ResetSidebarWidth,
    },
    PaletteItem {
        title: "显示 / 隐藏其他窗口实时小窗",
        cmd: "/windows",
        alias: "windows subwindow fork logs dock monitor",
        shortcut: "Alt+W",
        action: PaletteAction::ToggleSubWindows,
    },
    PaletteItem {
        title: "清理已结束的子窗口小窗",
        cmd: "/windows clear",
        alias: "windows clear clean finished subwindows",
        shortcut: "",
        action: PaletteAction::ClearFinishedSubWindows,
    },
    PaletteItem {
        title: "查看上下文 Token 预算",
        cmd: "/context",
        alias: "context budget tokens watermark",
        shortcut: "",
        action: PaletteAction::InspectContext,
    },
    PaletteItem {
        title: "查看插件与扩展插座",
        cmd: "/plugins",
        alias: "capabilities skills plugins hooks",
        shortcut: "",
        action: PaletteAction::ListPlugins,
    },
    PaletteItem {
        title: "复制最后一条回复",
        cmd: "/copy",
        alias: "copy reply answer",
        shortcut: "Ctrl+Y",
        action: PaletteAction::CopyReply,
    },
    PaletteItem {
        title: "复制最后一段代码块",
        cmd: "/copy code",
        alias: "copy code snippet",
        shortcut: "",
        action: PaletteAction::CopyCode,
    },
    PaletteItem {
        title: "从 SQLite 刷新会话记录",
        cmd: "/reload",
        alias: "reload refresh timeline",
        shortcut: "",
        action: PaletteAction::ReloadTimeline,
    },
    PaletteItem {
        title: "清空当前屏幕",
        cmd: "/clear",
        alias: "clear screen cls",
        shortcut: "Ctrl+L",
        action: PaletteAction::ClearScreen,
    },
    PaletteItem {
        title: "切换鼠标滚轮 / 划词模式",
        cmd: "/mouse",
        alias: "mouse scroll select",
        shortcut: "",
        action: PaletteAction::ToggleMouse,
    },
    PaletteItem {
        title: "停止当前轮次",
        cmd: "/stop",
        alias: "stop cancel abort",
        shortcut: "Esc",
        action: PaletteAction::StopTurn,
    },
    PaletteItem {
        title: "退出 astmora-core",
        cmd: "/quit",
        alias: "quit exit close",
        shortcut: "",
        action: PaletteAction::Quit,
    },
];

pub struct Palette {
    pub query: String,
    pub selected: usize,
}

impl Palette {
    pub fn new() -> Self {
        Self {
            query: String::new(),
            selected: 0,
        }
    }

    pub fn filtered(&self) -> Vec<&'static PaletteItem> {
        let q = self.query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return PALETTE_ITEMS.iter().collect();
        }
        let q_bare = q.trim_start_matches('/');
        let mut ranked: Vec<(u8, usize, &'static PaletteItem)> = PALETTE_ITEMS
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                let cmd_bare = item.cmd.trim_start_matches('/');
                let score = if cmd_bare == q_bare || item.cmd == q {
                    0u8
                } else if cmd_bare.starts_with(q_bare) {
                    1u8
                } else if item.cmd.contains(&q) || item.title.to_ascii_lowercase().contains(&q) {
                    2u8
                } else if item.alias.contains(&q) {
                    3u8
                } else {
                    return None;
                };
                Some((score, idx, item))
            })
            .collect();
        ranked.sort_by_key(|(score, idx, _)| (*score, *idx));
        ranked.into_iter().map(|(_, _, item)| item).collect()
    }
}

pub fn draw_palette(frame: &mut Frame, area: Rect, palette: &Palette) {
    let items = palette.filtered();
    let width = 62.min(area.width.saturating_sub(2));
    let height = ((items.len().max(1) as u16) + 6)
        .clamp(7, 19)
        .min(area.height);
    if width < 24 || height < 7 {
        return;
    }
    let dialog = centered(area, width, height);
    frame.render_widget(Clear, dialog);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(PINK).bg(SURFACE))
        .title(" ◆ 命令面板 ")
        .title_style(Style::default().fg(GOLD).add_modifier(Modifier::BOLD))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(SURFACE).fg(FG));
    let inner = block.inner(dialog);
    frame.render_widget(block, dialog);
    if inner.height < 4 || inner.width < 10 {
        return;
    }

    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .split(inner);

    let search = if palette.query.is_empty() {
        Line::from(vec![
            Span::styled("❯ ", Style::default().fg(PINK)),
            Span::styled("搜索命令…", Style::default().fg(SUBTLE)),
            Span::styled("▍", Style::default().fg(PINK)),
        ])
    } else {
        Line::from(vec![
            Span::styled("❯ ", Style::default().fg(PINK)),
            Span::styled(palette.query.clone(), Style::default().fg(FG)),
            Span::styled("▍", Style::default().fg(PINK)),
        ])
    };
    frame.render_widget(
        Paragraph::new(search).style(Style::default().bg(SURFACE)),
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

    let list_w = rows[2].width as usize;
    if items.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "  没有匹配的命令",
                Style::default().fg(SUBTLE),
            ))
            .style(Style::default().bg(SURFACE)),
            rows[2],
        );
    } else {
        let list_items: Vec<ListItem> = items
            .iter()
            .map(|item| {
                let badge = if item.shortcut.is_empty() {
                    item.cmd
                } else {
                    item.shortcut
                };
                let badge_w = UnicodeWidthStr::width(badge);
                let title_room = list_w.saturating_sub(badge_w + 4).max(1);
                let title = truncate_width(item.title, title_room);
                let title_w = UnicodeWidthStr::width(title.as_str());
                let gap = list_w.saturating_sub(2 + title_w + badge_w);
                ListItem::new(Line::from(vec![
                    Span::styled(title, Style::default().fg(FG)),
                    Span::raw(" ".repeat(gap.max(1))),
                    Span::styled(badge, Style::default().fg(SUBTLE)),
                ]))
            })
            .collect();
        let mut state = ListState::default();
        state.select(Some(palette.selected.min(items.len().saturating_sub(1))));
        frame.render_stateful_widget(
            List::new(list_items)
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
            &mut state,
        );
    }

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("↑↓", Style::default().fg(MUTED)),
            Span::styled(" 移动  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("⏎", Style::default().fg(MUTED)),
            Span::styled(" 执行  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("Esc", Style::default().fg(MUTED)),
            Span::styled(" 关闭", Style::default().fg(SUBTLE)),
        ]))
        .style(Style::default().bg(SURFACE)),
        rows[3],
    );
}

#[derive(Clone, Debug)]
pub struct AgentChoice {
    pub id: String,
    pub name: String,
    pub is_hub: bool,
    pub plugins: Vec<String>,
}

pub struct AgentPicker {
    pub agents: Vec<AgentChoice>,
    pub filter: String,
    pub selected: usize,
    pub current: String,
}

impl AgentPicker {
    pub fn filtered_indices(&self) -> Vec<usize> {
        let q = self.filter.trim().to_ascii_lowercase();
        self.agents
            .iter()
            .enumerate()
            .filter(|(_, a)| {
                q.is_empty()
                    || a.id.to_ascii_lowercase().contains(&q)
                    || a.name.to_ascii_lowercase().contains(&q)
                    || a.plugins.iter().any(|p| p.to_ascii_lowercase().contains(&q))
            })
            .map(|(idx, _)| idx)
            .collect()
    }
}

pub fn draw_agent_picker(frame: &mut Frame, area: Rect, picker: &AgentPicker) {
    let indices = picker.filtered_indices();
    let width = 62.min(area.width.saturating_sub(2));
    let height = ((indices.len().max(1) as u16) + 6)
        .clamp(7, 16)
        .min(area.height);
    if width < 22 || height < 7 {
        return;
    }
    let dialog = centered(area, width, height);
    frame.render_widget(Clear, dialog);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT).bg(SURFACE))
        .title(" ◆ 选择智能体 ")
        .title_style(Style::default().fg(GOLD).add_modifier(Modifier::BOLD))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(SURFACE).fg(FG));
    let inner = block.inner(dialog);
    frame.render_widget(block, dialog);
    if inner.height < 4 || inner.width < 10 {
        return;
    }

    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .split(inner);

    let search = if picker.filter.is_empty() {
        Line::from(vec![
            Span::styled("❯ ", Style::default().fg(ACCENT)),
            Span::styled("筛选智能体或插件…", Style::default().fg(SUBTLE)),
            Span::styled("▍", Style::default().fg(ACCENT)),
        ])
    } else {
        Line::from(vec![
            Span::styled("❯ ", Style::default().fg(ACCENT)),
            Span::styled(picker.filter.clone(), Style::default().fg(FG)),
            Span::styled("▍", Style::default().fg(ACCENT)),
        ])
    };
    frame.render_widget(
        Paragraph::new(search).style(Style::default().bg(SURFACE)),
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

    if indices.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "  没有匹配的智能体",
                Style::default().fg(SUBTLE),
            ))
            .style(Style::default().bg(SURFACE)),
            rows[2],
        );
    } else {
        let items: Vec<ListItem> = indices
            .iter()
            .map(|&idx| {
                let a = &picker.agents[idx];
                let (icon, icon_color) = if a.is_hub {
                    ("◆ ", GOLD)
                } else {
                    ("● ", PROMPT)
                };
                let label = if a.name.is_empty() || a.name == a.id {
                    a.id.clone()
                } else {
                    format!("{} ({})", a.name, a.id)
                };
                let mut spans = vec![
                    Span::styled(icon, Style::default().fg(icon_color)),
                    Span::styled(label, Style::default().fg(FG)),
                ];
                if picker.current == a.id {
                    spans.push(Span::styled(
                        " [当前]",
                        Style::default().fg(PINK).add_modifier(Modifier::BOLD),
                    ));
                }
                if !a.plugins.is_empty() {
                    spans.push(Span::styled(
                        format!("  {}", a.plugins.join(", ")),
                        Style::default().fg(MUTED),
                    ));
                }
                ListItem::new(Line::from(spans))
            })
            .collect();
        let mut state = ListState::default();
        state.select(Some(picker.selected.min(indices.len().saturating_sub(1))));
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
            &mut state,
        );
    }

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("↑↓", Style::default().fg(MUTED)),
            Span::styled(" 移动  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("⏎", Style::default().fg(MUTED)),
            Span::styled(" 切换  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("Ctrl+N", Style::default().fg(MUTED)),
            Span::styled(" 蓝图新建  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("Esc", Style::default().fg(MUTED)),
            Span::styled(" 返回", Style::default().fg(SUBTLE)),
        ]))
        .style(Style::default().bg(SURFACE)),
        rows[3],
    );
}

#[derive(Clone, Debug)]
pub struct BlueprintChoice {
    pub id: String,
    pub name: String,
    pub description: String,
    pub plugins: Vec<String>,
}

pub struct BlueprintPicker {
    pub blueprints: Vec<BlueprintChoice>,
    pub filter: String,
    pub selected: usize,
}

impl BlueprintPicker {
    pub fn filtered_indices(&self) -> Vec<usize> {
        let q = self.filter.trim().to_ascii_lowercase();
        self.blueprints
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                q.is_empty()
                    || b.id.to_ascii_lowercase().contains(&q)
                    || b.name.to_ascii_lowercase().contains(&q)
                    || b.description.to_ascii_lowercase().contains(&q)
                    || b.plugins.iter().any(|p| p.to_ascii_lowercase().contains(&q))
            })
            .map(|(i, _)| i)
            .collect()
    }
}

pub fn draw_blueprint_picker(frame: &mut Frame, area: Rect, picker: &BlueprintPicker) {
    let indices = picker.filtered_indices();
    let width = 76.min(area.width.saturating_sub(2));
    let height = ((indices.len().max(1) as u16) + 6)
        .clamp(8, 19)
        .min(area.height);
    if width < 28 || height < 8 {
        return;
    }
    let dialog = centered(area, width, height);
    frame.render_widget(Clear, dialog);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(PROMPT).bg(SURFACE))
        .title(" ◆ 从蓝图模板孵化专家智能体 (/spawn) ")
        .title_style(Style::default().fg(GOLD).add_modifier(Modifier::BOLD))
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

    let search = if picker.filter.is_empty() {
        Line::from(vec![
            Span::styled("❯ ", Style::default().fg(PROMPT)),
            Span::styled("筛选专家蓝图或插件…", Style::default().fg(SUBTLE)),
            Span::styled("▍", Style::default().fg(PROMPT)),
        ])
    } else {
        Line::from(vec![
            Span::styled("❯ ", Style::default().fg(PROMPT)),
            Span::styled(picker.filter.clone(), Style::default().fg(FG)),
            Span::styled("▍", Style::default().fg(PROMPT)),
        ])
    };
    frame.render_widget(
        Paragraph::new(search).style(Style::default().bg(SURFACE)),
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

    if indices.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "  没有匹配的智能体蓝图模板",
                Style::default().fg(SUBTLE),
            ))
            .style(Style::default().bg(SURFACE)),
            rows[2],
        );
    } else {
        let items: Vec<ListItem> = indices
            .iter()
            .map(|&idx| {
                let b = &picker.blueprints[idx];
                let mut spans = vec![
                    Span::styled("◆ ", Style::default().fg(PROMPT)),
                    Span::styled(
                        format!("{} ", b.name),
                        Style::default().fg(FG).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!("({})", b.id), Style::default().fg(MUTED)),
                ];
                if !b.plugins.is_empty() {
                    spans.push(Span::styled(
                        format!("  [{}]", truncate_width(&b.plugins.join(", "), 28)),
                        Style::default().fg(TOOL),
                    ));
                }
                ListItem::new(Line::from(spans))
            })
            .collect();
        let mut state = ListState::default();
        state.select(Some(picker.selected.min(indices.len().saturating_sub(1))));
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
            &mut state,
        );
    }

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("↑↓", Style::default().fg(MUTED)),
            Span::styled(" 移动  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("⏎", Style::default().fg(MUTED)),
            Span::styled(" 孵化并切换  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("Esc", Style::default().fg(MUTED)),
            Span::styled(" 返回", Style::default().fg(SUBTLE)),
        ]))
        .style(Style::default().bg(SURFACE)),
        rows[3],
    );
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModelTab {
    #[default]
    Acp,
    Api,
}

impl ModelTab {
    pub fn next(self) -> Self {
        match self {
            Self::Acp => Self::Api,
            Self::Api => Self::Acp,
        }
    }

    pub fn prev(self) -> Self {
        self.next()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelChoiceKind {
    Auto,
    /// Non-selectable collapsible header for a prefix group of API models.
    ApiGroup {
        group_key: String,
    },
    /// Concrete API model belonging to `group_key`.
    ApiModel {
        group_key: String,
    },
    /// Top-level ACP engine (selecting runs that engine with its default model).
    AcpEngine,
    /// Concrete sub-model nested under an ACP engine (`acp:<id>/<model>`).
    AcpSubmodel,
}

#[derive(Clone, Debug)]
pub struct ModelChoice {
    /// `None` for `Auto` or `ApiGroup` headers; `Some(id)` for concrete API/ACP overrides.
    pub value: Option<String>,
    pub label: String,
    pub badge: String,
    pub provider: String,
    pub kind: ModelChoiceKind,
}

impl ModelChoice {
    pub fn matches_tab(
        &self,
        tab: ModelTab,
        has_filter: bool,
        expanded_api_groups: &HashSet<String>,
    ) -> bool {
        match (&self.kind, tab) {
            (ModelChoiceKind::Auto, ModelTab::Api) => true,
            (ModelChoiceKind::Auto, ModelTab::Acp) => false,

            (ModelChoiceKind::ApiGroup { .. }, ModelTab::Api) => !has_filter,
            (ModelChoiceKind::ApiGroup { .. }, ModelTab::Acp) => false,

            (ModelChoiceKind::ApiModel { group_key }, ModelTab::Api) => {
                has_filter || expanded_api_groups.contains(group_key)
            }
            (ModelChoiceKind::ApiModel { .. }, ModelTab::Acp) => false,

            (ModelChoiceKind::AcpEngine | ModelChoiceKind::AcpSubmodel, ModelTab::Acp) => true,
            (ModelChoiceKind::AcpEngine | ModelChoiceKind::AcpSubmodel, ModelTab::Api) => false,
        }
    }
}

/// Derive a normalized `(group_key, display_name)` prefix family for an API model ID.
///
/// Examples:
/// - `MiniMax-M2.5` -> `("minimax", "MiniMax")`
/// - `claude-haiku-4-5-20251001` -> `("claude", "Claude")`
/// - `glm-5.3` / `glm4.5` -> `("glm", "GLM")`
/// - `qwen3-coder` -> `("qwen", "Qwen")`
/// - `o3-mini` -> `("openai-o", "OpenAI-o")`
/// - `anthropic/claude-opus-4` -> `("anthropic", "Anthropic")`
pub fn api_model_prefix_group(model_id: &str) -> (String, String) {
    let trimmed = model_id.trim();
    if trimmed.is_empty() {
        return ("other".to_owned(), "其他".to_owned());
    }

    // 1. Namespace slash takes priority (e.g. `openai/gpt-5`, `deepseek/deepseek-r1`).
    let raw_token = if let Some((ns, _)) = trimmed.split_once('/') {
        ns.trim()
    } else {
        trimmed
            .split(['-', '_', ':', '.'])
            .next()
            .unwrap_or(trimmed)
            .trim()
    };

    if raw_token.is_empty() {
        return ("other".to_owned(), "其他".to_owned());
    }

    let lower = raw_token.to_ascii_lowercase();
    // Handle OpenAI o-series (`o1`, `o3`, `o4`, ...)
    if matches!(lower.as_str(), "o1" | "o3" | "o4")
        || (lower.starts_with('o') && lower.len() == 2 && lower.as_bytes()[1].is_ascii_digit())
    {
        return ("openai-o".to_owned(), "OpenAI-o".to_owned());
    }

    // Strip trailing version digits when alphabetic stem has >= 2 chars (e.g. `qwen3` -> `qwen`).
    let alpha_stem: String = lower
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    let stem = if alpha_stem.len() >= 2
        && lower[alpha_stem.len()..]
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.')
    {
        alpha_stem
    } else {
        lower
    };

    let (key, display) = match stem.as_str() {
        "minimax" => ("minimax", "MiniMax"),
        "claude" => ("claude", "Claude"),
        "gpt" | "chatgpt" => ("gpt", "GPT"),
        "glm" | "chatglm" => ("glm", "GLM"),
        "gemini" => ("gemini", "Gemini"),
        "deepseek" => ("deepseek", "DeepSeek"),
        "qwen" | "qwq" => ("qwen", "Qwen"),
        "grok" => ("grok", "Grok"),
        "kimi" => ("kimi", "Kimi"),
        "moonshot" => ("moonshot", "Moonshot"),
        "doubao" | "ep" => ("doubao", "Doubao"),
        "openai" => ("openai", "OpenAI"),
        "anthropic" => ("anthropic", "Anthropic"),
        "google" => ("google", "Google"),
        "llama" | "meta" => ("llama", "Llama"),
        "mistral" | "codestral" | "pixtral" => ("mistral", "Mistral"),
        "yi" => ("yi", "Yi"),
        "baichuan" => ("baichuan", "Baichuan"),
        "hunyuan" => ("hunyuan", "Hunyuan"),
        "ernie" => ("ernie", "ERNIE"),
        "step" => ("step", "Step"),
        "spark" => ("spark", "Spark"),
        "nova" => ("nova", "Nova"),
        "sonar" => ("sonar", "Sonar"),
        _ => {
            // If the original ID had no separator at all, place in `其他` unless it's a known stem.
            if !trimmed.contains(['/', '-', '_', ':', '.']) {
                return ("other".to_owned(), "其他".to_owned());
            }
            let pretty = raw_token.trim_end_matches(|c: char| c.is_ascii_digit());
            let label = if pretty.len() >= 2 { pretty } else { raw_token };
            return (stem, label.to_owned());
        }
    };
    (key.to_owned(), display.to_owned())
}

pub fn normalize_model_value(val: Option<&str>) -> Option<String> {
    let raw = val?.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("auto") || raw.eq_ignore_ascii_case("default") {
        return None;
    }
    if raw.len() > 4 && raw[..4].eq_ignore_ascii_case("acp:") {
        return Some(format!("acp:{}", raw[4..].trim()));
    }
    if raw.len() >= 4 && raw[..4].eq_ignore_ascii_case("api:") {
        let m = raw[4..].trim();
        return (!m.is_empty()).then(|| format!("api:{m}"));
    }
    Some(format!("api:{raw}"))
}

pub struct ModelPicker {
    pub choices: Vec<ModelChoice>,
    pub tab: ModelTab,
    pub filter: String,
    pub selected: usize,
    pub current: Option<String>,
    pub probing_count: usize,
    pub expanded_api_groups: HashSet<String>,
}

impl ModelPicker {
    /// Returns `(acp_engines, acp_submodels, api_groups, api_models)`.
    pub fn tab_counts(&self) -> (usize, usize, usize, usize) {
        let mut acp_engines = 0usize;
        let mut acp_subs = 0usize;
        let mut api_groups = 0usize;
        let mut api_models = 0usize;
        for c in &self.choices {
            match c.kind {
                ModelChoiceKind::AcpEngine => acp_engines += 1,
                ModelChoiceKind::AcpSubmodel => acp_subs += 1,
                ModelChoiceKind::ApiGroup { .. } => api_groups += 1,
                ModelChoiceKind::ApiModel { .. } => api_models += 1,
                ModelChoiceKind::Auto => {}
            }
        }
        (acp_engines, acp_subs, api_groups, api_models)
    }

    pub fn filtered_indices(&self) -> Vec<usize> {
        let q = self.filter.trim().to_ascii_lowercase();
        let has_filter = !q.is_empty();
        self.choices
            .iter()
            .enumerate()
            .filter(|(_, c)| c.matches_tab(self.tab, has_filter, &self.expanded_api_groups))
            .filter(|(_, c)| {
                !has_filter
                    || c.label.to_ascii_lowercase().contains(&q)
                    || c.badge.to_ascii_lowercase().contains(&q)
                    || c.provider.to_ascii_lowercase().contains(&q)
                    || c.value
                        .as_deref()
                        .is_some_and(|v| v.to_ascii_lowercase().contains(&q))
            })
            .map(|(idx, _)| idx)
            .collect()
    }

    pub fn toggle_api_group(&mut self, group_key: &str) {
        if !self.expanded_api_groups.remove(group_key) {
            self.expanded_api_groups.insert(group_key.to_owned());
        }
    }
}

pub fn draw_model_picker(frame: &mut Frame, area: Rect, picker: &ModelPicker, tick: u64) {
    let indices = picker.filtered_indices();
    let has_filter = !picker.filter.trim().is_empty();
    let width = 74.min(area.width.saturating_sub(2));
    let height = ((indices.len().max(1) as u16) + 7)
        .clamp(8, 22)
        .min(area.height);
    if width < 24 || height < 8 {
        return;
    }
    let dialog = centered(area, width, height);
    frame.render_widget(Clear, dialog);
    let border_color = match picker.tab {
        ModelTab::Acp => PINK,
        ModelTab::Api => TOOL,
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color).bg(SURFACE))
        .title(" ◆ 切换模型 · ACP / API ")
        .title_style(Style::default().fg(GOLD).add_modifier(Modifier::BOLD))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(SURFACE).fg(FG));
    let inner = block.inner(dialog);
    frame.render_widget(block, dialog);
    if inner.height < 5 || inner.width < 12 {
        return;
    }

    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .split(inner);

    // Row 0: Category tab bar (← / → or Tab to switch between ACP and API)
    let (acp_engines, acp_subs, api_groups, api_n) = picker.tab_counts();
    let tab_span = |tab: ModelTab, title: String, accent: Color| -> Span<'static> {
        if picker.tab == tab {
            Span::styled(
                format!(" {title} "),
                Style::default()
                    .fg(accent)
                    .bg(SELECT_BG)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled(format!(" {title} "), Style::default().fg(MUTED).bg(SURFACE))
        }
    };
    let acp_title = if acp_subs > 0 {
        format!("ACP {acp_engines}·{acp_subs}模型")
    } else {
        format!("ACP {acp_engines}")
    };
    let api_title = if api_groups > 1 {
        format!("API {api_groups}组·{api_n}")
    } else {
        format!("API {api_n}")
    };
    let mut tab_spans = vec![
        tab_span(ModelTab::Acp, acp_title, PINK),
        Span::styled("  ", Style::default().bg(SURFACE)),
        tab_span(ModelTab::Api, api_title, TOOL),
    ];
    if picker.probing_count > 0 {
        const SPINNER: &[&str] = &["○", "◎", "●", "◎"];
        let spin = SPINNER[(tick / 2) as usize % SPINNER.len()];
        tab_spans.push(Span::styled(
            format!("   {spin} 探测ACP({})", picker.probing_count),
            Style::default().fg(GOLD).bg(SURFACE),
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(tab_spans)).style(Style::default().bg(SURFACE)),
        rows[0],
    );

    // Row 1: Fuzzy search input
    let search_placeholder = match picker.tab {
        ModelTab::Acp => "筛选 ACP 引擎或子模型…",
        ModelTab::Api => "筛选 API 模型或前缀…",
    };
    let search = if picker.filter.is_empty() {
        Line::from(vec![
            Span::styled("❯ ", Style::default().fg(border_color)),
            Span::styled(search_placeholder, Style::default().fg(SUBTLE)),
            Span::styled("▍", Style::default().fg(border_color)),
        ])
    } else {
        Line::from(vec![
            Span::styled("❯ ", Style::default().fg(border_color)),
            Span::styled(picker.filter.clone(), Style::default().fg(FG)),
            Span::styled("▍", Style::default().fg(border_color)),
        ])
    };
    frame.render_widget(
        Paragraph::new(search).style(Style::default().bg(SURFACE)),
        rows[1],
    );

    // Row 2: Divider
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(rows[2].width as usize),
            Style::default().fg(BORDER),
        ))
        .style(Style::default().bg(SURFACE)),
        rows[2],
    );

    // Row 3: Model list
    let normalized_current = normalize_model_value(picker.current.as_deref());
    if indices.is_empty() {
        let empty_msg = match picker.tab {
            ModelTab::Acp => "  当前无匹配 ACP 引擎（可按 → 切到 API 或 Ctrl+R 重新探测）",
            ModelTab::Api => "  当前无匹配 API 模型（可按 ← 切到 ACP 或输入 /model api:<id>）",
        };
        frame.render_widget(
            Paragraph::new(Span::styled(empty_msg, Style::default().fg(SUBTLE)))
                .style(Style::default().bg(SURFACE)),
            rows[3],
        );
    } else {
        let items: Vec<ListItem> = indices
            .iter()
            .map(|&idx| {
                let c = &picker.choices[idx];
                let mut spans = match &c.kind {
                    ModelChoiceKind::Auto => vec![
                        Span::styled(
                            "[AUTO] ",
                            Style::default().fg(PROMPT).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(c.label.clone(), Style::default().fg(FG)),
                    ],
                    ModelChoiceKind::ApiGroup { group_key } => {
                        let expanded = picker.expanded_api_groups.contains(group_key);
                        let arrow = if expanded { "▾ " } else { "▸ " };
                        vec![
                            Span::styled(
                                "[API] ",
                                Style::default().fg(TOOL).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                arrow,
                                Style::default().fg(GOLD).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                c.label.clone(),
                                Style::default().fg(FG).add_modifier(Modifier::BOLD),
                            ),
                        ]
                    }
                    ModelChoiceKind::ApiModel { .. } => {
                        if has_filter {
                            vec![
                                Span::styled(
                                    "[API] ",
                                    Style::default().fg(TOOL).add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(c.label.clone(), Style::default().fg(FG)),
                            ]
                        } else {
                            vec![
                                Span::styled("  └ ", Style::default().fg(TOOL)),
                                Span::styled(c.label.clone(), Style::default().fg(FG)),
                            ]
                        }
                    }
                    ModelChoiceKind::AcpEngine => vec![
                        Span::styled(
                            "[ACP] ",
                            Style::default().fg(PINK).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(c.label.clone(), Style::default().fg(FG)),
                    ],
                    ModelChoiceKind::AcpSubmodel => vec![
                        Span::styled("  └ ", Style::default().fg(PINK)),
                        Span::styled(c.label.clone(), Style::default().fg(FG)),
                    ],
                };
                if !matches!(c.kind, ModelChoiceKind::ApiGroup { .. }) {
                    let is_current =
                        normalize_model_value(c.value.as_deref()) == normalized_current;
                    if is_current {
                        spans.push(Span::styled(
                            " [当前]",
                            Style::default().fg(PINK).add_modifier(Modifier::BOLD),
                        ));
                    }
                }
                if !c.provider.is_empty() {
                    spans.push(Span::styled(
                        format!("  {}", c.provider),
                        Style::default().fg(SUBTLE),
                    ));
                }
                ListItem::new(Line::from(spans))
            })
            .collect();
        let mut state = ListState::default();
        state.select(Some(picker.selected.min(indices.len().saturating_sub(1))));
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
            rows[3],
            &mut state,
        );
    }

    // Row 4: Footer shortcut hints
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("←→/Tab", Style::default().fg(MUTED)),
            Span::styled(" 切 ACP/API  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("↑↓", Style::default().fg(MUTED)),
            Span::styled(" 移动  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("⏎", Style::default().fg(MUTED)),
            Span::styled(" 展开/切换  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("Ctrl+R", Style::default().fg(MUTED)),
            Span::styled(" 重探ACP  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("Esc", Style::default().fg(MUTED)),
            Span::styled(" 返回", Style::default().fg(SUBTLE)),
        ]))
        .style(Style::default().bg(SURFACE)),
        rows[4],
    );
}

// ---------------------------------------------------------------------------
// `@file` workspace autocomplete popup
// ---------------------------------------------------------------------------

/// Extract the active `@query` token ending at byte index `cursor`.
/// Returns `(at_start_byte, cursor_byte, query_without_at)` if cursor sits inside a valid `@...` token.
pub fn extract_at_query(text: &str, cursor: usize) -> Option<(usize, usize, String)> {
    let end = cursor.min(text.len());
    let before = text.get(..end)?;
    // Walk backward until whitespace or `@`.
    let mut start = end;
    for (idx, ch) in before.char_indices().rev() {
        if ch.is_whitespace() {
            return None;
        }
        if ch == '@' {
            // Require `@` to be at start of input or preceded by whitespace (ignore email addresses).
            let valid_boundary = idx == 0
                || before[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace);
            if !valid_boundary {
                return None;
            }
            start = idx;
            return Some((start, end, before[idx + 1..end].to_owned()));
        }
    }
    let _ = start;
    None
}

/// Fuzzy-rank workspace files matching `query` (exact filename/substring prioritized, then subsequence).
pub fn match_at_files(files: &[String], query: &str, limit: usize) -> Vec<String> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return files.iter().take(limit).cloned().collect();
    }
    let mut scored: Vec<(u8, usize, &String)> = Vec::new();
    for path in files {
        let lower = path.to_ascii_lowercase();
        let file_name = lower.rsplit('/').next().unwrap_or(&lower);
        if file_name.starts_with(&q) {
            scored.push((0, lower.len(), path));
        } else if file_name.contains(&q) {
            scored.push((1, lower.len(), path));
        } else if lower.contains(&q) {
            scored.push((2, lower.len(), path));
        } else if is_subsequence(&q, &lower) {
            scored.push((3, lower.len(), path));
        }
    }
    scored.sort_by_key(|(rank, len, _)| (*rank, *len));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, p)| p.clone())
        .collect()
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut it = haystack.chars();
    for nc in needle.chars() {
        if !it.any(|hc| hc == nc) {
            return false;
        }
    }
    true
}

fn is_image_ext(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
}

pub fn draw_at_popup(
    frame: &mut Frame,
    above: Rect,
    query: &str,
    matches: &[String],
    selected: usize,
) {
    if matches.is_empty() || above.y < 3 || above.width < 26 {
        return;
    }
    let visible = matches.len().min(8);
    let height = ((visible as u16) + 2).min(above.y);
    let width = 68.min(above.width);
    let popup = Rect::new(above.x, above.y.saturating_sub(height), width, height);
    let inner_w = width.saturating_sub(6) as usize;

    let items: Vec<ListItem> = matches
        .iter()
        .map(|path| {
            let (icon, col) = if is_image_ext(path) {
                ("◈ ", PINK)
            } else {
                ("▸ ", TOOL)
            };
            ListItem::new(Line::from(vec![
                Span::styled(icon, Style::default().fg(col)),
                Span::styled(truncate_width(path, inner_w), Style::default().fg(FG)),
            ]))
        })
        .collect();

    let title = if query.is_empty() {
        " @ 引用工作区文件 (Tab/⏎ 补全) ".to_owned()
    } else {
        format!(
            " @ 匹配 `{}` ({}) ",
            truncate_width(query, 24),
            matches.len()
        )
    };
    let mut state = ListState::default();
    state.select(Some(selected.min(matches.len().saturating_sub(1))));
    frame.render_widget(Clear, popup);
    frame.render_stateful_widget(
        List::new(items)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::default().fg(PROMPT).bg(SURFACE))
                    .title(title)
                    .title_style(Style::default().fg(PROMPT).add_modifier(Modifier::BOLD))
                    .style(Style::default().bg(SURFACE).fg(FG)),
            )
            .style(Style::default().bg(SURFACE).fg(FG))
            .highlight_style(
                Style::default()
                    .bg(SELECT_BG)
                    .fg(FG)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol("▌ ")
            .highlight_spacing(HighlightSpacing::Always),
        popup,
        &mut state,
    );
}

// ---------------------------------------------------------------------------
// Session Picker modal (`/sessions`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct SessionChoice {
    pub id: String,
    pub badge: String,
    pub title: String,
    pub engine: String,
    pub entry_count: usize,
    pub updated_label: String,
    pub is_main: bool,
}

pub struct SessionPicker {
    pub sessions: Vec<SessionChoice>,
    pub filter: String,
    pub selected: usize,
    pub current: String,
}

impl SessionPicker {
    pub fn filtered_indices(&self) -> Vec<usize> {
        let q = self.filter.trim().to_ascii_lowercase();
        self.sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                q.is_empty()
                    || s.id.to_ascii_lowercase().contains(&q)
                    || s.title.to_ascii_lowercase().contains(&q)
                    || s.engine.to_ascii_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect()
    }
}

pub fn draw_session_picker(frame: &mut Frame, area: Rect, picker: &SessionPicker) {
    let indices = picker.filtered_indices();
    let width = 72.min(area.width.saturating_sub(2));
    let height = ((indices.len().max(1) as u16) + 6)
        .clamp(8, 19)
        .min(area.height);
    if width < 26 || height < 8 {
        return;
    }
    let dialog = centered(area, width, height);
    frame.render_widget(Clear, dialog);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(LAVENDER).bg(SURFACE))
        .title(" ◆ 切换 / 管理会话 ")
        .title_style(Style::default().fg(GOLD).add_modifier(Modifier::BOLD))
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

    let search = if picker.filter.is_empty() {
        Line::from(vec![
            Span::styled("❯ ", Style::default().fg(LAVENDER)),
            Span::styled("筛选会话 ID 或标题…", Style::default().fg(SUBTLE)),
            Span::styled("▍", Style::default().fg(LAVENDER)),
        ])
    } else {
        Line::from(vec![
            Span::styled("❯ ", Style::default().fg(LAVENDER)),
            Span::styled(picker.filter.clone(), Style::default().fg(FG)),
            Span::styled("▍", Style::default().fg(LAVENDER)),
        ])
    };
    frame.render_widget(
        Paragraph::new(search).style(Style::default().bg(SURFACE)),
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

    if indices.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "  没有匹配的会话（输入 /new 可新建对话会话）",
                Style::default().fg(SUBTLE),
            ))
            .style(Style::default().bg(SURFACE)),
            rows[2],
        );
    } else {
        let items: Vec<ListItem> = indices
            .iter()
            .map(|&idx| {
                let s = &picker.sessions[idx];
                let badge_col = match s.badge.as_str() {
                    "MAIN" => GOLD,
                    "CHAT" => TOOL,
                    _ => LAVENDER,
                };
                let mut spans = vec![
                    Span::styled(
                        format!("[{}] ", s.badge),
                        Style::default().fg(badge_col).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(s.id.clone(), Style::default().fg(FG)),
                ];
                if !s.title.is_empty() {
                    spans.push(Span::styled(
                        format!(" · {}", truncate_width(&s.title, 22)),
                        Style::default().fg(MUTED),
                    ));
                }
                if picker.current == s.id {
                    spans.push(Span::styled(
                        " [当前]",
                        Style::default().fg(PINK).add_modifier(Modifier::BOLD),
                    ));
                }
                spans.push(Span::styled(
                    format!("  {}条 · {} · {}", s.entry_count, s.engine, s.updated_label),
                    Style::default().fg(SUBTLE),
                ));
                ListItem::new(Line::from(spans))
            })
            .collect();
        let mut state = ListState::default();
        state.select(Some(picker.selected.min(indices.len().saturating_sub(1))));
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
            &mut state,
        );
    }

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("↑↓", Style::default().fg(MUTED)),
            Span::styled(" 移动  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("⏎", Style::default().fg(MUTED)),
            Span::styled(" 切换  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("Ctrl+N", Style::default().fg(MUTED)),
            Span::styled(" 新建  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("Ctrl+D", Style::default().fg(MUTED)),
            Span::styled(" 删除  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("Esc", Style::default().fg(MUTED)),
            Span::styled(" 返回", Style::default().fg(SUBTLE)),
        ]))
        .style(Style::default().bg(SURFACE)),
        rows[3],
    );
}

// ---------------------------------------------------------------------------
// Checkpoint Rewind modal (`/rewind`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct RewindChoice {
    pub id: String,
    pub engine: String,
    pub time_label: String,
    pub prompt: String,
    pub files: Vec<String>,
}

pub struct RewindPicker {
    pub checkpoints: Vec<RewindChoice>,
    pub selected: usize,
    /// False = restore workspace files only; True = restore workspace files AND trim chat history.
    pub rewind_chat: bool,
}

pub fn draw_rewind_picker(frame: &mut Frame, area: Rect, picker: &RewindPicker) {
    let width = 76.min(area.width.saturating_sub(2));
    let height = ((picker.checkpoints.len().max(1) as u16) + 7)
        .clamp(8, 20)
        .min(area.height);
    if width < 28 || height < 8 {
        return;
    }
    let dialog = centered(area, width, height);
    frame.render_widget(Clear, dialog);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(GOLD).bg(SURFACE))
        .title(" ← 文件回滚时间机器 (/rewind) ")
        .title_style(Style::default().fg(GOLD).add_modifier(Modifier::BOLD))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(SURFACE).fg(FG));
    let inner = block.inner(dialog);
    frame.render_widget(block, dialog);
    if inner.height < 5 || inner.width < 12 {
        return;
    }

    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .split(inner);

    // Row 0: Mode toggle bar
    let mode_line = Line::from(vec![
        Span::styled("回滚模式: ", Style::default().fg(SUBTLE).bg(SURFACE)),
        if !picker.rewind_chat {
            Span::styled(
                " 仅回滚代码文件 ",
                Style::default()
                    .fg(PROMPT)
                    .bg(SELECT_BG)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled(" 仅回滚代码文件 ", Style::default().fg(MUTED).bg(SURFACE))
        },
        Span::styled("  ", Style::default().bg(SURFACE)),
        if picker.rewind_chat {
            Span::styled(
                " 代码 + 对话一起回滚 ",
                Style::default()
                    .fg(ROSE)
                    .bg(SELECT_BG)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled(
                " 代码 + 对话一起回滚 ",
                Style::default().fg(MUTED).bg(SURFACE),
            )
        },
    ]);
    frame.render_widget(
        Paragraph::new(mode_line).style(Style::default().bg(SURFACE)),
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

    if picker.checkpoints.is_empty() {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "  当前会话还没有文件修改快照（API / ACP 修改文件后会自动记录）",
                Style::default().fg(SUBTLE),
            ))
            .style(Style::default().bg(SURFACE)),
            rows[2],
        );
    } else {
        let items: Vec<ListItem> = picker
            .checkpoints
            .iter()
            .map(|cp| {
                let is_acp = cp.engine.starts_with("acp:");
                let eng_col = if is_acp { PINK } else { TOOL };
                let eng_tag = if is_acp { "ACP" } else { "API" };
                let files_preview = if cp.files.len() <= 2 {
                    cp.files.join(", ")
                } else {
                    format!("{}, {} (+{})", cp.files[0], cp.files[1], cp.files.len() - 2)
                };
                ListItem::new(Line::from(vec![
                    Span::styled(format!("{} ", cp.time_label), Style::default().fg(SUBTLE)),
                    Span::styled(
                        format!("[{eng_tag}] "),
                        Style::default().fg(eng_col).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("{}文件 ", cp.files.len()),
                        Style::default().fg(GOLD),
                    ),
                    Span::styled(truncate_width(&files_preview, 26), Style::default().fg(FG)),
                    Span::styled(
                        format!("  \"{}\"", truncate_width(&cp.prompt, 20)),
                        Style::default().fg(MUTED),
                    ),
                ]))
            })
            .collect();
        let mut state = ListState::default();
        state.select(Some(
            picker
                .selected
                .min(picker.checkpoints.len().saturating_sub(1)),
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
            &mut state,
        );
    }

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("↑↓", Style::default().fg(MUTED)),
            Span::styled(" 选择回滚点  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("←→/Tab", Style::default().fg(MUTED)),
            Span::styled(" 切换模式  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("⏎", Style::default().fg(MUTED)),
            Span::styled(" 执行回滚  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("Esc", Style::default().fg(MUTED)),
            Span::styled(" 取消", Style::default().fg(SUBTLE)),
        ]))
        .style(Style::default().bg(SURFACE)),
        rows[3],
    );
}

/// Replace leading `$HOME` / `%USERPROFILE%` with `~` for compact display.
pub fn shorten_home(path: &Path) -> String {
    let raw = path.display().to_string();
    for var in ["HOME", "USERPROFILE"] {
        if let Ok(home) = std::env::var(var) {
            let trimmed = home.trim_end_matches(['/', '\\']);
            if !trimmed.is_empty() {
                if raw == trimmed {
                    return "~".to_owned();
                }
                if let Some(rest) = raw
                    .strip_prefix(trimmed)
                    .filter(|rest| rest.starts_with('/') || rest.starts_with('\\'))
                {
                    return format!("~{rest}");
                }
            }
        }
    }
    raw
}

pub struct WelcomeInfo<'a> {
    pub agent: &'a str,
    pub session: &'a str,
    pub model: &'a str,
    pub workspace: &'a Path,
    pub plugins: &'a [String],
    pub version: &'a str,
}

pub fn draw_welcome(frame: &mut Frame, area: Rect, info: &WelcomeInfo<'_>) {
    if area.width < 30 || area.height < 6 {
        let mut line = gradient_spans(
            "◆ ASTMORA CORE",
            (244, 114, 182),
            (168, 130, 255),
            Some(BG),
            true,
        );
        line.push(Span::styled(
            format!(" · {}", info.agent),
            Style::default().fg(FG),
        ));
        frame.render_widget(Paragraph::new(Line::from(line)).style(ink()), area);
        return;
    }

    let card_w = 72.min(area.width.saturating_sub(4)).max(32);
    let compact = area.height < 13;
    let card_h = if compact {
        area.height.saturating_sub(1).min(10)
    } else {
        13.min(area.height.saturating_sub(1))
    };
    let card = centered(area, card_w, card_h);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BORDER_FOCUS).bg(SURFACE))
        .padding(Padding::horizontal(2))
        .style(Style::default().bg(SURFACE).fg(FG));
    let inner = block.inner(card);
    frame.render_widget(block, card);

    let inner_w = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut header = gradient_spans(
        "◆ ASTMORA CORE",
        (244, 114, 182),
        (168, 130, 255),
        Some(SURFACE),
        true,
    );
    header.push(Span::styled(
        truncate_width(
            &format!("  v{} · In-Process Agent Kernel", info.version),
            inner_w.saturating_sub(14),
        ),
        Style::default().fg(MUTED).bg(SURFACE),
    ));
    lines.push(Line::from(header));

    if !compact {
        lines.push(Line::styled(
            "─".repeat(inner_w),
            Style::default().fg(BORDER).bg(SURFACE),
        ));
    }

    lines.push(welcome_row("智能体", info.agent, ACCENT, inner_w));
    lines.push(welcome_row(
        "模型",
        if info.model.trim().is_empty() {
            "(未配置 — 请设置 ASTMORA_NEXT_LLM_* 或 /model)"
        } else {
            info.model
        },
        if info.model.trim().is_empty() {
            GOLD
        } else {
            TOOL
        },
        inner_w,
    ));
    lines.push(welcome_row("会话", info.session, FG, inner_w));
    lines.push(welcome_row(
        "工作区",
        &shorten_home(info.workspace),
        PROMPT,
        inner_w,
    ));
    let plugins_label = if info.plugins.is_empty() {
        "无".to_owned()
    } else {
        info.plugins.join(" · ")
    };
    lines.push(welcome_row("插件", &plugins_label, LAVENDER, inner_w));

    if !compact && inner.height >= 10 {
        lines.push(Line::raw(""));
    }
    if inner.height >= 8 {
        let hint =
            "/ 斜杠命令 · Ctrl+K 面板 · Ctrl+O 展开步骤 · Ctrl+B 遥测侧栏 · Shift+Enter 换行";
        for row in wrap_text(hint, inner_w.max(1)) {
            lines.push(Line::styled(row, Style::default().fg(SUBTLE).bg(SURFACE)));
        }
    }

    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(SURFACE).fg(FG)),
        inner,
    );
}

fn welcome_row(label: &str, value: &str, value_color: Color, width: usize) -> Line<'static> {
    let label_w = UnicodeWidthStr::width(label);
    let pad = 8usize.saturating_sub(label_w).max(1);
    let prefix = format!("{label}{}", " ".repeat(pad));
    let prefix_w = UnicodeWidthStr::width(prefix.as_str());
    let shown = truncate_width(value, width.saturating_sub(prefix_w).max(1));
    Line::from(vec![
        Span::styled(prefix, Style::default().fg(SUBTLE).bg(SURFACE)),
        Span::styled(shown, Style::default().fg(value_color).bg(SURFACE)),
    ])
}

/// Pending security approval prompt rendered as a top-priority floating modal in TUI.
#[derive(Clone, Debug)]
pub struct ApprovalModal {
    pub approval_id: String,
    pub agent_id: String,
    pub session_id: String,
    pub tool_name: String,
    pub risk: String,
    pub reason: String,
    pub summary: String,
    pub approval_key: String,
    /// `0` = AllowOnce, `1` = AllowSession, `2` = AllowProject, `3` = Deny
    pub selected: usize,
}

pub fn draw_approval_modal(
    frame: &mut Frame,
    area: Rect,
    modal: &ApprovalModal,
    queued_count: usize,
) {
    let w = area.width.saturating_sub(6).min(86).max(46);
    let h = area.height.saturating_sub(4).min(16).max(11);
    let rect = centered(area, w, h);
    frame.render_widget(Clear, rect);

    let (risk_color, risk_label) = match modal.risk.as_str() {
        "critical" => (ROSE, "CRITICAL"),
        "high" => (ROSE, "HIGH"),
        "medium" => (GOLD, "MEDIUM"),
        _ => (TOOL, "LOW"),
    };

    let queue_suffix = if queued_count > 1 {
        format!(" · 待审 {queued_count}")
    } else {
        String::new()
    };
    let title = format!(
        " ⚠ 安全操作审批 · {} [{risk_label}]{queue_suffix} ",
        modal.tool_name
    );
    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default()
                .fg(risk_color)
                .bg(SURFACE)
                .add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(risk_color).bg(SURFACE))
        .style(Style::default().bg(SURFACE).fg(FG))
        .padding(Padding::new(1, 1, 0, 0));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let inner_w = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled("对象  ", Style::default().fg(MUTED).bg(SURFACE)),
        Span::styled(
            format!("{} / {}", modal.agent_id, modal.session_id),
            Style::default().fg(LAVENDER).bg(SURFACE),
        ),
        Span::styled("  ·  策略键 ", Style::default().fg(SUBTLE).bg(SURFACE)),
        Span::styled(
            truncate_width(&modal.approval_key, inner_w.saturating_sub(32).max(12)),
            Style::default().fg(MUTED).bg(SURFACE),
        ),
    ]));
    lines.push(Line::from(vec![
        Span::styled("动作  ", Style::default().fg(MUTED).bg(SURFACE)),
        Span::styled(
            truncate_width(&modal.summary, inner_w.saturating_sub(6).max(16)),
            Style::default()
                .fg(FG)
                .bg(SURFACE)
                .add_modifier(Modifier::BOLD),
        ),
    ]));
    lines.push(Line::raw(""));
    for wrapped in wrap_text(&modal.reason, inner_w.max(20))
        .into_iter()
        .take(3)
    {
        lines.push(Line::from(Span::styled(
            wrapped,
            Style::default().fg(GOLD).bg(SURFACE),
        )));
    }
    lines.push(Line::raw(""));

    let choices = [
        ("[Y] 允许本次", ADD),
        ("[A] 本会话同类", TOOL),
        ("[P] 本项目永久", ACCENT),
        ("[N] 拒绝", ROSE),
    ];
    let mut btn_spans: Vec<Span<'static>> = Vec::new();
    for (idx, (label, accent)) in choices.iter().enumerate() {
        if idx > 0 {
            btn_spans.push(Span::styled("  ", Style::default().bg(SURFACE)));
        }
        let style = if modal.selected == idx {
            Style::default()
                .fg(BG)
                .bg(*accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(*accent).bg(SELECT_BG)
        };
        btn_spans.push(Span::styled(format!(" {label} "), style));
    }
    lines.push(Line::from(btn_spans));
    lines.push(Line::from(Span::styled(
        "←/→ 切换 · Enter 确认 · Y 一次 / A 本会话 / P 写入 .astmora/policy.yaml / N 拒绝",
        Style::default().fg(SUBTLE).bg(SURFACE),
    )));

    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(SURFACE).fg(FG)),
        inner,
    );
}

pub fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

pub fn truncate_width(text: &str, max_cols: usize) -> String {
    if UnicodeWidthStr::width(text) <= max_cols {
        return text.to_owned();
    }
    if max_cols <= 1 {
        return "…".chars().take(max_cols).collect();
    }
    let mut out = String::new();
    let mut cols = 0usize;
    for ch in text.chars() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1);
        if cols + w + 1 > max_cols {
            break;
        }
        out.push(ch);
        cols += w;
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slash_matching_includes_model_and_context() {
        assert!(!matching_slashes("/").is_empty());
        assert!(matching_slashes("//sh").is_empty());
        let mods = matching_slashes("/mo");
        assert!(mods.iter().any(|s| s.cmd == "/model"));
        assert!(mods.iter().any(|s| s.cmd == "/mouse"));
        let co = matching_slashes("/co");
        assert!(co.iter().any(|s| s.cmd == "/context"));
        assert!(co.iter().any(|s| s.cmd == "/copy"));
    }

    #[test]
    fn palette_and_pickers_filter_case_insensitively() {
        let mut p = Palette::new();
        p.query = "MODEL".into();
        assert_eq!(p.filtered()[0].action, PaletteAction::SwitchModel);

        let ap = AgentPicker {
            agents: vec![
                AgentChoice {
                    id: "intelligence-hub".into(),
                    name: "智能中枢".into(),
                    is_hub: true,
                    plugins: vec!["browser".into()],
                },
                AgentChoice {
                    id: "writer".into(),
                    name: "Chief Writer".into(),
                    is_hub: false,
                    plugins: vec!["writing".into()],
                },
            ],
            filter: "writ".into(),
            selected: 0,
            current: "intelligence-hub".into(),
        };
        assert_eq!(ap.filtered_indices(), vec![1]);

        assert_eq!(
            api_model_prefix_group("MiniMax-M2.5"),
            ("minimax".into(), "MiniMax".into())
        );
        assert_eq!(
            api_model_prefix_group("claude-haiku-4-5-20251001"),
            ("claude".into(), "Claude".into())
        );
        assert_eq!(
            api_model_prefix_group("glm-5.3"),
            ("glm".into(), "GLM".into())
        );
        assert_eq!(
            api_model_prefix_group("qwen3-coder"),
            ("qwen".into(), "Qwen".into())
        );
        assert_eq!(
            api_model_prefix_group("o3-mini"),
            ("openai-o".into(), "OpenAI-o".into())
        );
        assert_eq!(
            api_model_prefix_group("anthropic/claude-opus-4"),
            ("anthropic".into(), "Anthropic".into())
        );

        let mut expanded = HashSet::new();
        expanded.insert("glm".to_owned());
        let mut mp = ModelPicker {
            choices: vec![
                ModelChoice {
                    value: None,
                    label: "glm-5.3 (默认)".into(),
                    badge: "AUTO".into(),
                    provider: "default".into(),
                    kind: ModelChoiceKind::Auto,
                },
                ModelChoice {
                    value: None,
                    label: "GLM".into(),
                    badge: "API".into(),
                    provider: "1 模型".into(),
                    kind: ModelChoiceKind::ApiGroup {
                        group_key: "glm".into(),
                    },
                },
                ModelChoice {
                    value: Some("api:glm-5.3".into()),
                    label: "glm-5.3".into(),
                    badge: "API".into(),
                    provider: "env-default".into(),
                    kind: ModelChoiceKind::ApiModel {
                        group_key: "glm".into(),
                    },
                },
                ModelChoice {
                    value: None,
                    label: "MiniMax".into(),
                    badge: "API".into(),
                    provider: "1 模型".into(),
                    kind: ModelChoiceKind::ApiGroup {
                        group_key: "minimax".into(),
                    },
                },
                ModelChoice {
                    value: Some("api:MiniMax-M2.5".into()),
                    label: "MiniMax-M2.5".into(),
                    badge: "API".into(),
                    provider: "env-default".into(),
                    kind: ModelChoiceKind::ApiModel {
                        group_key: "minimax".into(),
                    },
                },
                ModelChoice {
                    value: Some("acp:codex".into()),
                    label: "Codex".into(),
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
                    value: Some("acp:gemini".into()),
                    label: "Gemini".into(),
                    badge: "ACP".into(),
                    provider: "gemini".into(),
                    kind: ModelChoiceKind::AcpEngine,
                },
            ],
            tab: ModelTab::Acp,
            filter: String::new(),
            selected: 0,
            current: Some("glm-5.3".into()),
            probing_count: 0,
            expanded_api_groups: expanded,
        };
        assert_eq!(mp.tab_counts(), (2, 1, 2, 2));
        // ACP tab comes first and shows engines + indented sub-models.
        assert_eq!(mp.filtered_indices(), vec![5, 6, 7]);
        mp.filter = "gpt-5.4".into();
        assert_eq!(mp.filtered_indices(), vec![6]);
        mp.filter.clear();

        // Next tab is API: shows AUTO + expanded `glm` model + folded `MiniMax` group header.
        mp.tab = mp.tab.next();
        assert_eq!(mp.tab, ModelTab::Api);
        assert_eq!(mp.filtered_indices(), vec![0, 1, 2, 3]);
        // Typing a filter in API searches collapsed groups directly (skipping group headers).
        mp.filter = "MiniMax".into();
        assert_eq!(mp.filtered_indices(), vec![4]);
        mp.filter.clear();
        mp.toggle_api_group("minimax");
        assert_eq!(mp.filtered_indices(), vec![0, 1, 2, 3, 4]);

        // Toggling again returns to ACP.
        mp.tab = mp.tab.next();
        assert_eq!(mp.tab, ModelTab::Acp);
        assert_eq!(
            normalize_model_value(Some("glm-5.3")),
            normalize_model_value(Some("api:glm-5.3"))
        );

        // `@file` extraction & fuzzy matching
        assert_eq!(
            extract_at_query("check @src/run", 14),
            Some((6, 14, "src/run".into()))
        );
        // Email address should NOT trigger `@file` popup
        assert_eq!(extract_at_query("mail user@example.com", 21), None);
        let ws_files = vec![
            "Cargo.toml".into(),
            "src/runtime/engine.rs".into(),
            "src/runtime/checkpoint.rs".into(),
            "assets/diagram.png".into(),
        ];
        assert_eq!(
            match_at_files(&ws_files, "eng", 5)[0],
            "src/runtime/engine.rs"
        );
        assert_eq!(
            match_at_files(&ws_files, "engine", 5),
            vec!["src/runtime/engine.rs".to_owned()]
        );
        assert_eq!(
            match_at_files(&ws_files, "png", 5),
            vec!["assets/diagram.png".to_owned()]
        );

        // Palette ranks exact command match (`/review`) above alias match (`/diff`)!
        let mut p = Palette::new();
        p.query = "review".into();
        let ranked = p.filtered();
        assert_eq!(ranked[0].cmd, "/review");
        assert!(ranked.iter().any(|i| i.cmd == "/diff"));

        // Fuzzy slash matching ranks exact prefix first (`/tree`), then substring (`/worktree`), then description (`/diff`).
        let tree_hits: Vec<&str> = matching_slashes("/tree").iter().map(|s| s.cmd).collect();
        assert_eq!(tree_hits.first().copied(), Some("/tree"));
        assert!(tree_hits.contains(&"/worktree"), "tree_hits={tree_hits:?}");
        let ktree_hits: Vec<&str> = matching_slashes("/ktree").iter().map(|s| s.cmd).collect();
        assert_eq!(ktree_hits.first().copied(), Some("/worktree"));
        let git_hits: Vec<&str> = matching_slashes("/git").iter().map(|s| s.cmd).collect();
        assert!(git_hits.contains(&"/diff"), "git_hits={git_hits:?}");
        assert!(git_hits.contains(&"/worktree"), "git_hits={git_hits:?}");
    }
}
