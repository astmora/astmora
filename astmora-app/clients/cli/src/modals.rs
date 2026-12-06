//! Floating modals, slash command autocomplete, and the Crush welcome card.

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

use crate::markdown::wrap_text;
use crate::theme::*;

#[derive(Clone, Copy)]
pub struct SlashSpec {
    pub cmd: &'static str,
    pub desc: &'static str,
    pub key: &'static str,
}

pub const SLASH_SPECS: &[SlashSpec] = &[
    SlashSpec {
        cmd: "/agent",
        desc: "切换或选择智能体",
        key: "",
    },
    SlashSpec {
        cmd: "/palette",
        desc: "打开命令面板",
        key: "Ctrl+K",
    },
    SlashSpec {
        cmd: "/expand",
        desc: "展开 / 折叠步骤详情",
        key: "Ctrl+O",
    },
    SlashSpec {
        cmd: "/sidebar",
        desc: "显示 / 隐藏右侧栏",
        key: "Ctrl+B",
    },
    SlashSpec {
        cmd: "/copy",
        desc: "复制最后一条回复",
        key: "Ctrl+Y",
    },
    SlashSpec {
        cmd: "/copy code",
        desc: "复制最后一段代码",
        key: "",
    },
    SlashSpec {
        cmd: "/clear",
        desc: "清空当前屏幕",
        key: "Ctrl+L",
    },
    SlashSpec {
        cmd: "/reload",
        desc: "刷新会话记录",
        key: "",
    },
    SlashSpec {
        cmd: "/session",
        desc: "切回主会话或指定会话",
        key: "",
    },
    SlashSpec {
        cmd: "/acp",
        desc: "查看或切换当前窗口 API / ACP 引擎",
        key: "",
    },
    SlashSpec {
        cmd: "/device",
        desc: "查看在线设备或绑定会话执行目标 (server|local|<id>)",
        key: "",
    },
    SlashSpec {
        cmd: "/mode",
        desc: "切换本地模式 / 服务模式 (local | server [URL])",
        key: "",
    },
    SlashSpec {
        cmd: "/web",
        desc: "查看或开关服务端 Web 访问 (status | on [端口] [local|lan] | off)",
        key: "",
    },
    SlashSpec {
        cmd: "/pair",
        desc: "生成跨端扫码/粘贴配对二维码",
        key: "",
    },
    SlashSpec {
        cmd: "/host",
        desc: "查看或切换 Daemon 主机 (ls | discover | <主机名>)",
        key: "",
    },
    SlashSpec {
        cmd: "/mouse",
        desc: "切换鼠标滚轮 / 划词模式",
        key: "",
    },
    SlashSpec {
        cmd: "/stop",
        desc: "停止当前轮次",
        key: "Esc",
    },
    SlashSpec {
        cmd: "/sh",
        desc: "打开本机 Shell",
        key: "",
    },
    SlashSpec {
        cmd: "/help",
        desc: "查看命令与快捷键",
        key: "",
    },
    SlashSpec {
        cmd: "/quit",
        desc: "退出 Astmora",
        key: "Ctrl+C×2",
    },
];

/// Return matching slash commands when the draft is a single-line `/` prefix.
pub fn matching_slashes(draft: &str) -> Vec<&'static SlashSpec> {
    if !draft.starts_with('/')
        || draft.starts_with("//")
        || draft.contains('\n')
        || draft.contains(' ')
    {
        return Vec::new();
    }
    let query = draft.to_ascii_lowercase();
    SLASH_SPECS
        .iter()
        .filter(|spec| spec.cmd.starts_with(&query))
        .collect()
}

pub fn draw_slash_popup(frame: &mut Frame, above: Rect, matches: &[&SlashSpec], selected: usize) {
    if matches.is_empty() || above.y < 3 || above.width < 24 {
        return;
    }
    let visible = matches.len().min(8);
    let height = ((visible as u16) + 2).min(above.y);
    let width = 56.min(above.width);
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
    ToggleExpand,
    ToggleSidebar,
    CopyReply,
    CopyCode,
    ReloadTimeline,
    ResetSession,
    ClearScreen,
    ToggleMouse,
    ToggleWebAccess,
    ShowPairCode,
    ListHosts,
    OpenShell,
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
        title: "切换智能体",
        cmd: "/agent",
        alias: "agent switch",
        shortcut: "",
        action: PaletteAction::SwitchAgent,
    },
    PaletteItem {
        title: "展开 / 折叠步骤详情",
        cmd: "/expand",
        alias: "expand fold toggle steps",
        shortcut: "Ctrl+O",
        action: PaletteAction::ToggleExpand,
    },
    PaletteItem {
        title: "显示 / 隐藏右侧栏",
        cmd: "/sidebar",
        alias: "sidebar drawer panel",
        shortcut: "Ctrl+B",
        action: PaletteAction::ToggleSidebar,
    },
    PaletteItem {
        title: "复制最后一条回复",
        cmd: "/copy",
        alias: "copy reply answer",
        shortcut: "Ctrl+Y",
        action: PaletteAction::CopyReply,
    },
    PaletteItem {
        title: "复制最后一段代码",
        cmd: "/copy code",
        alias: "copy code snippet",
        shortcut: "",
        action: PaletteAction::CopyCode,
    },
    PaletteItem {
        title: "刷新会话记录",
        cmd: "/reload",
        alias: "reload refresh timeline",
        shortcut: "",
        action: PaletteAction::ReloadTimeline,
    },
    PaletteItem {
        title: "回到主会话窗口",
        cmd: "/session",
        alias: "session main reset",
        shortcut: "",
        action: PaletteAction::ResetSession,
    },
    PaletteItem {
        title: "清空当前屏幕",
        cmd: "/clear",
        alias: "clear screen cls",
        shortcut: "Ctrl+L",
        action: PaletteAction::ClearScreen,
    },
    PaletteItem {
        title: "开启 / 关闭 Web 访问",
        cmd: "/web",
        alias: "web access browser http toggle",
        shortcut: "",
        action: PaletteAction::ToggleWebAccess,
    },
    PaletteItem {
        title: "生成跨端配对二维码",
        cmd: "/pair",
        alias: "pair qr code link device",
        shortcut: "",
        action: PaletteAction::ShowPairCode,
    },
    PaletteItem {
        title: "查看多主机环境列表",
        cmd: "/host",
        alias: "host hosts moralink switch",
        shortcut: "",
        action: PaletteAction::ListHosts,
    },
    PaletteItem {
        title: "切换鼠标滚轮/划词模式",
        cmd: "/mouse",
        alias: "mouse scroll select",
        shortcut: "",
        action: PaletteAction::ToggleMouse,
    },
    PaletteItem {
        title: "打开本机 Shell",
        cmd: "/sh",
        alias: "shell terminal bash",
        shortcut: "",
        action: PaletteAction::OpenShell,
    },
    PaletteItem {
        title: "停止当前轮次",
        cmd: "/stop",
        alias: "stop cancel abort",
        shortcut: "Esc",
        action: PaletteAction::StopTurn,
    },
    PaletteItem {
        title: "退出 Astmora",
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
        PALETTE_ITEMS
            .iter()
            .filter(|item| {
                item.title.to_ascii_lowercase().contains(&q)
                    || item.cmd.contains(&q)
                    || item.alias.contains(&q)
            })
            .collect()
    }
}

pub fn draw_palette(frame: &mut Frame, area: Rect, palette: &Palette) {
    let items = palette.filtered();
    let width = 60.min(area.width.saturating_sub(2));
    let height = ((items.len().max(1) as u16) + 6)
        .clamp(7, 18)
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

pub struct Picker {
    pub agents: Vec<(String, String, String)>,
    pub filter: String,
    pub selected: usize,
    pub current: Option<String>,
}

impl Picker {
    pub fn filtered_indices(&self) -> Vec<usize> {
        let q = self.filter.trim().to_ascii_lowercase();
        self.agents
            .iter()
            .enumerate()
            .filter(|(_, (id, name, _))| {
                q.is_empty()
                    || id.to_ascii_lowercase().contains(&q)
                    || name.to_ascii_lowercase().contains(&q)
            })
            .map(|(index, _)| index)
            .collect()
    }
}

pub fn draw_picker(frame: &mut Frame, area: Rect, picker: &Picker) {
    let indices = picker.filtered_indices();
    let width = 58.min(area.width.saturating_sub(2));
    let height = ((indices.len().max(1) as u16) + 6)
        .clamp(7, 16)
        .min(area.height);
    if width < 18 || height < 7 {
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
            Span::styled("筛选智能体…", Style::default().fg(SUBTLE)),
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
                let (id, name, status) = &picker.agents[idx];
                let label = if name.is_empty() || name == id {
                    id.clone()
                } else {
                    name.clone()
                };
                let active = matches!(
                    status.to_ascii_lowercase().as_str(),
                    "running" | "ready" | "idle" | "online" | "active"
                );
                let (dot, dot_color) = if active {
                    ("● ", PROMPT)
                } else {
                    ("○ ", SUBTLE)
                };
                let mut spans = vec![
                    Span::styled(dot, Style::default().fg(dot_color)),
                    Span::styled(label, Style::default().fg(FG)),
                ];
                if picker.current.as_deref() == Some(id.as_str()) {
                    spans.push(Span::styled(
                        " [当前]",
                        Style::default().fg(PINK).add_modifier(Modifier::BOLD),
                    ));
                }
                if !status.is_empty() {
                    spans.push(Span::styled(
                        format!("  {status}"),
                        Style::default().fg(MUTED),
                    ));
                }
                if !name.is_empty() && name != id {
                    spans.push(Span::styled(format!("  {id}"), Style::default().fg(SUBTLE)));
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
            Span::styled(" 选择  ·  ", Style::default().fg(SUBTLE)),
            Span::styled("Esc", Style::default().fg(MUTED)),
            Span::styled(" 返回", Style::default().fg(SUBTLE)),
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

pub fn draw_welcome(
    frame: &mut Frame,
    area: Rect,
    agent: Option<&str>,
    session: Option<&str>,
    workspace: Option<&Path>,
    device: &str,
    base: &str,
) {
    if area.width < 28 || area.height < 6 {
        let mut line = gradient_spans(
            "◆ ASTMORA",
            (244, 114, 182),
            (168, 130, 255),
            Some(BG),
            true,
        );
        if let Some(agent) = agent {
            line.push(Span::styled(format!(" · {agent}"), Style::default().fg(FG)));
        }
        frame.render_widget(Paragraph::new(Line::from(line)).style(ink()), area);
        return;
    }

    let card_w = 68.min(area.width.saturating_sub(4)).max(28);
    let compact = area.height < 12;
    let card_h = if compact {
        area.height.saturating_sub(1).min(9)
    } else {
        12.min(area.height.saturating_sub(1))
    };
    let card = centered(area, card_w, card_h);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BORDER).bg(SURFACE))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(SURFACE).fg(FG));
    let inner = block.inner(card);
    frame.render_widget(block, card);

    let inner_w = inner.width as usize;
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut header = gradient_spans(
        "◆ ASTMORA",
        (244, 114, 182),
        (168, 130, 255),
        Some(SURFACE),
        true,
    );
    header.push(Span::styled(
        truncate_width(
            "  Unified AI Workbench · Terminal",
            inner_w.saturating_sub(9),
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

    let (agent_val, agent_color) = match agent {
        Some(id) => (id.to_owned(), ACCENT),
        None => ("未选择 — 按 /agent 选择".to_owned(), GOLD),
    };
    lines.push(welcome_row("智能体", &agent_val, agent_color, inner_w));
    lines.push(welcome_row(
        "会话",
        session.unwrap_or("默认主会话"),
        if session.is_some() { FG } else { MUTED },
        inner_w,
    ));
    let ws_text = workspace
        .map(shorten_home)
        .unwrap_or_else(|| "未挂载".to_owned());
    lines.push(welcome_row(
        "工作区",
        &ws_text,
        if workspace.is_some() { PROMPT } else { SUBTLE },
        inner_w,
    ));
    lines.push(welcome_row(
        "连接",
        &format!("{device} · {base}"),
        MUTED,
        inner_w,
    ));

    if !compact && inner.height >= 9 {
        lines.push(Line::raw(""));
    }
    if inner.height >= 7 {
        let hint = "/ 斜杠命令 · Ctrl+K 命令面板 · Ctrl+O 展开工具 · Ctrl+B 侧栏 · Alt+Enter 换行";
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
    fn slash_matching_ignores_double_slash_and_spaces() {
        assert!(!matching_slashes("/").is_empty());
        assert!(matching_slashes("//sh").is_empty());
        assert!(matching_slashes("/copy code").is_empty());
        let co = matching_slashes("/co");
        assert!(co.iter().any(|s| s.cmd == "/copy"));
        assert!(co.iter().any(|s| s.cmd == "/copy code"));
    }

    #[test]
    fn palette_and_picker_filtering_are_case_insensitive() {
        let mut palette = Palette::new();
        palette.query = "SIDEBAR".into();
        let matches = palette.filtered();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].action, PaletteAction::ToggleSidebar);

        let picker = Picker {
            agents: vec![
                ("hub".into(), "中枢".into(), "running".into()),
                ("coder".into(), "Engineer".into(), "stopped".into()),
            ],
            filter: "eng".into(),
            selected: 0,
            current: Some("hub".into()),
        };
        assert_eq!(picker.filtered_indices(), vec![1]);
    }
}
