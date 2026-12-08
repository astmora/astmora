use super::*;

pub(super) const SUB_WIN_MAX_LOGS: usize = 200;
pub(super) const SUB_WIN_MAX_WINDOWS: usize = 12;
pub(super) const SUB_DOCK_DEFAULT_HEIGHT: u16 = 14;
pub(super) const SUB_DOCK_MIN_HEIGHT: u16 = 5;
pub(super) const SUB_DOCK_MAX_HEIGHT: u16 = 40;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum SubWindowStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum SubLogKind {
    Goal,
    Thinking,
    ToolRunning,
    ToolOk,
    ToolErr,
    Content,
    ResultOk,
    ResultErr,
    Info,
}

#[derive(Clone, Debug)]
pub(super) struct SubLogEntry {
    pub(super) key: Option<String>,
    pub(super) kind: SubLogKind,
    pub(super) text: String,
    pub(super) at: String,
}

#[derive(Clone, Debug)]
pub(super) struct SubWindow {
    pub(super) agent_id: String,
    pub(super) session_id: String,
    pub(super) badge: String,
    pub(super) title: String,
    pub(super) status: SubWindowStatus,
    pub(super) started_at: chrono::DateTime<Utc>,
    pub(super) finished_at: Option<chrono::DateTime<Utc>>,
    pub(super) logs: Vec<SubLogEntry>,
    pub(super) scroll: u16,
    pub(super) max_scroll: u16,
    pub(super) follow: bool,
    pub(super) area: Rect,
    pub(super) close_rect: Option<Rect>,
}

impl SubWindow {
    pub(super) fn new(
        agent_id: impl Into<String>,
        session_id: impl Into<String>,
        badge: impl Into<String>,
        title: impl Into<String>,
    ) -> Self {
        let title_str = title.into();
        let mut logs = Vec::new();
        if !title_str.trim().is_empty() {
            logs.push(SubLogEntry {
                key: None,
                kind: SubLogKind::Goal,
                text: title_str.clone(),
                at: now_hhmmss(),
            });
        }
        Self {
            agent_id: agent_id.into(),
            session_id: session_id.into(),
            badge: badge.into(),
            title: title_str,
            status: SubWindowStatus::Running,
            started_at: Utc::now(),
            finished_at: None,
            logs,
            scroll: 0,
            max_scroll: 0,
            follow: true,
            area: Rect::default(),
            close_rect: None,
        }
    }

    pub(super) fn push_log(&mut self, entry: SubLogEntry) {
        self.logs.push(entry);
        if self.logs.len() > SUB_WIN_MAX_LOGS {
            let overflow = self.logs.len() - SUB_WIN_MAX_LOGS;
            self.logs.drain(0..overflow);
        }
        if self.follow {
            self.scroll = u16::MAX;
        }
    }

    pub(super) fn append_delta(&mut self, kind: SubLogKind, delta: &str) {
        if delta.is_empty() {
            return;
        }
        if let Some(last) = self.logs.last_mut() {
            if last.kind == kind && last.key.is_none() {
                last.text.push_str(delta);
                if last.text.len() > 2400 {
                    let cut = last.text.len() - 2000;
                    let mut start = cut;
                    while start < last.text.len() && !last.text.is_char_boundary(start) {
                        start += 1;
                    }
                    last.text = format!("…{}", &last.text[start..]);
                }
                if self.follow {
                    self.scroll = u16::MAX;
                }
                return;
            }
        }
        self.push_log(SubLogEntry {
            key: None,
            kind,
            text: delta.to_owned(),
            at: now_hhmmss(),
        });
    }

    pub(super) fn scroll_up(&mut self, lines: u16) {
        self.follow = false;
        self.scroll = self.scroll.saturating_sub(lines);
    }

    pub(super) fn scroll_down(&mut self, lines: u16) {
        self.scroll = self.scroll.saturating_add(lines).min(self.max_scroll);
        if self.scroll >= self.max_scroll {
            self.follow = true;
        }
    }
}

pub(super) fn toggle_sub_window_dock(screen: &mut Screen) {
    if screen.sub_windows.is_empty() {
        screen.show_sub_dock = true;
        screen.sub_dock_dismissed = false;
        screen.show_toast(
            "当前无其他窗口执行记录（开启 Fork / 后台委派 / 异步整理时将自动弹出小窗）",
        );
        return;
    }
    screen.show_sub_dock = !screen.show_sub_dock;
    screen.sub_dock_dismissed = !screen.show_sub_dock;
    if !screen.show_sub_dock {
        screen.resizing_sub_dock = false;
    }
    screen.show_toast(if screen.show_sub_dock {
        format!(
            "已展开 {} 个实时子窗口小窗（Alt+W 收起）",
            screen.sub_windows.len()
        )
    } else {
        "已收起子窗口小窗（Alt+W 重新打开）".to_owned()
    });
}

pub(super) fn default_sub_badge(
    event_agent: &str,
    current_agent: &str,
    session_id: &str,
) -> String {
    if !event_agent.is_empty() && event_agent != current_agent {
        return event_agent.to_owned();
    }
    if session_id.starts_with("compact-") {
        "整理".to_owned()
    } else if session_id.starts_with("fork-") {
        "fork".to_owned()
    } else if session_id.starts_with("sched-") {
        "定时".to_owned()
    } else if session_id.starts_with("bg-") {
        "后台".to_owned()
    } else {
        session_id.to_owned()
    }
}

pub(super) fn summarize_sub_tool_output(
    raw: &str,
    ok: bool,
    tool_path: Option<&str>,
    workspace_root: &std::path::Path,
) -> Option<String> {
    if let Ok(val) = serde_json::from_str::<Value>(raw) {
        if !ok {
            if let Some(err) = val.get("error").and_then(Value::as_str) {
                return Some(truncate_width(err.trim(), 60));
            }
        }
        if let Some(code) = val.get("exit_code").and_then(Value::as_i64) {
            let stdout_line = val
                .get("stdout")
                .and_then(Value::as_str)
                .and_then(|s| s.lines().rev().find(|l| !l.trim().is_empty()))
                .map(|l| truncate_width(l.trim(), 48));
            return Some(match stdout_line {
                Some(line) => format!("exit={code} · {line}"),
                None => format!("exit={code}"),
            });
        }
        if let Some(summary) = val.get("summary").and_then(Value::as_str) {
            return Some(truncate_width(summary.trim(), 60));
        }
        if let Some(lines) = val.get("total_lines").and_then(Value::as_u64) {
            return Some(format!("{lines} 行"));
        }
    }
    if let Some(p) = tool_path {
        let cleaned = strip_workspace_prefix(p, workspace_root);
        if !cleaned.is_empty() {
            return Some(truncate_middle_path(&cleaned, 40));
        }
    }
    if !ok {
        let first = raw
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or(raw)
            .trim();
        if !first.is_empty() {
            return Some(truncate_width(first, 60));
        }
    }
    None
}

pub(super) fn draw_sub_window_dock(
    frame: &mut Frame,
    screen: &mut Screen,
    area: Rect,
    vertical_stack: bool,
    can_drag_top: bool,
) {
    if screen.sub_windows.is_empty() || area.width < 20 || area.height < 4 {
        return;
    }

    // Clear stale hit-test rects before computing visible cards.
    for w in &mut screen.sub_windows {
        w.area = Rect::default();
        w.close_rect = None;
    }

    let max_visible = if vertical_stack {
        if area.height >= 24 {
            3
        } else if area.height >= 12 {
            2
        } else {
            1
        }
    } else if area.width >= 150 {
        3
    } else if area.width >= 84 {
        2
    } else {
        1
    };
    let total = screen.sub_windows.len();
    let visible_count = total.min(max_visible);
    let max_offset = total.saturating_sub(visible_count);
    if screen.sub_dock_offset > max_offset {
        screen.sub_dock_offset = max_offset;
    }
    let start = screen.sub_dock_offset;
    let end = (start + visible_count).min(total);

    let constraints: Vec<Constraint> = (0..visible_count)
        .map(|_| Constraint::Ratio(1, visible_count as u32))
        .collect();
    let slots = if vertical_stack {
        Layout::vertical(constraints).split(area)
    } else {
        Layout::horizontal(constraints).split(area)
    };
    let tick = screen.tick;
    let resizing_height = screen.resizing_sub_dock;
    let resizing_width = vertical_stack && screen.resizing_sidebar;

    for (slot_idx, win_idx) in (start..end).enumerate() {
        let card_area = slots[slot_idx];
        let win = &mut screen.sub_windows[win_idx];
        win.area = card_area;

        let (sym, status_col) = match win.status {
            SubWindowStatus::Running => (
                SPINNER_FRAMES[(tick / 2) as usize % SPINNER_FRAMES.len()],
                GOLD,
            ),
            SubWindowStatus::Completed => ("✓", ADD),
            SubWindowStatus::Failed => ("✗", ROSE),
            SubWindowStatus::Cancelled => ("■", SUBTLE),
        };
        let elapsed = format_elapsed_duration(win.started_at, win.finished_at);
        let badge_w = UnicodeWidthStr::width(win.badge.as_str()) + 2;
        let reserved = 2 + 3 + badge_w + 1 + 3 + elapsed.len() + 2 + 4;
        let sid_budget = (card_area.width as usize).saturating_sub(reserved);
        let meta_suffix = if sid_budget >= 6 {
            let short_sid = truncate_width(&win.session_id, sid_budget.min(14));
            format!(" {short_sid} · {elapsed} ")
        } else {
            format!(" {elapsed} ")
        };

        let border_col = if resizing_height || resizing_width {
            BORDER_FOCUS
        } else if win.status == SubWindowStatus::Running {
            ACCENT
        } else {
            BORDER
        };

        let left_title = Line::from(vec![
            Span::styled(
                format!(" {sym} "),
                Style::default().fg(status_col).bg(CODE_BG),
            ),
            Span::styled(
                format!("[{}]", win.badge),
                Style::default()
                    .fg(TOOL)
                    .bg(CODE_BG)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(meta_suffix, Style::default().fg(MUTED).bg(CODE_BG)),
        ]);

        let close_label = " × ";
        let show_resize_badge =
            slot_idx == 0 && (resizing_height || (resizing_width && !can_drag_top));
        let right_title = if resizing_height && slot_idx == 0 {
            Line::from(Span::styled(
                format!(" ▲ {} 行 ▼ ", area.height),
                Style::default()
                    .fg(GOLD)
                    .bg(CODE_BG)
                    .add_modifier(Modifier::BOLD),
            ))
            .right_aligned()
        } else if resizing_width && !can_drag_top && slot_idx == 0 {
            Line::from(Span::styled(
                format!(" ◀ {} 列 ▶ ", area.width),
                Style::default()
                    .fg(GOLD)
                    .bg(CODE_BG)
                    .add_modifier(Modifier::BOLD),
            ))
            .right_aligned()
        } else {
            Line::from(Span::styled(
                close_label,
                Style::default().fg(SUBTLE).bg(CODE_BG),
            ))
            .right_aligned()
        };
        if !show_resize_badge && card_area.width >= 10 {
            // Exact clickable `[×]` hit box on the top-right corner of this mini-window card.
            let close_w = 3u16;
            let close_x = card_area
                .x
                .saturating_add(card_area.width)
                .saturating_sub(close_w + 1);
            win.close_rect = Some(Rect::new(close_x, card_area.y, close_w, 1));
        }

        let inner_w = card_area.width.saturating_sub(4).max(8) as usize;
        let visible_h = card_area.height.saturating_sub(2).max(1) as usize;
        let rendered_lines = render_sub_window_lines(win, inner_w, tick);
        let total_lines = rendered_lines.len();
        let max_scroll = total_lines.saturating_sub(visible_h).min(u16::MAX as usize) as u16;
        win.max_scroll = max_scroll;
        if win.follow || win.scroll >= max_scroll {
            win.follow = true;
            win.scroll = max_scroll;
        }

        let is_last_slot = slot_idx + 1 == visible_count;
        let mut bottom_hint = String::new();
        if total > visible_count && is_last_slot {
            bottom_hint = format!(" ◀ Alt+,/. · {}-{}/{} ▶ ", start + 1, end, total);
        } else if !win.follow && max_scroll > 0 {
            bottom_hint = format!(" ↑ 暂停跟随 ({}/{}) ", win.scroll + 1, max_scroll + 1);
        } else if is_last_slot && card_area.width >= 26 {
            bottom_hint = if vertical_stack {
                if can_drag_top {
                    " ▴拖高 · ◂拖宽 · Alt+W ".to_owned()
                } else {
                    " ◂拖宽 · 滚轮 · Alt+W ".to_owned()
                }
            } else if card_area.width >= 30 {
                " ▴拖高 · 滚轮翻看 · Alt+W ".to_owned()
            } else {
                " ▴拖高 · Alt+W ".to_owned()
            };
        }

        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border_col).bg(CODE_BG))
            .title_top(left_title)
            .title_top(right_title)
            .padding(Padding::horizontal(1))
            .style(Style::default().bg(CODE_BG).fg(FG));

        if !bottom_hint.is_empty() {
            block = block.title_bottom(
                Line::from(Span::styled(
                    bottom_hint,
                    Style::default()
                        .fg(if !win.follow { GOLD } else { SUBTLE })
                        .bg(CODE_BG),
                ))
                .right_aligned(),
            );
        }

        frame.render_widget(
            Paragraph::new(rendered_lines)
                .block(block)
                .scroll((win.scroll, 0))
                .style(Style::default().bg(CODE_BG).fg(FG)),
            card_area,
        );

        if max_scroll > 0 && card_area.height > 2 {
            let mut sb = ScrollbarState::new(total_lines)
                .viewport_content_length(visible_h)
                .position(win.scroll as usize);
            let sb_area = Rect::new(
                card_area
                    .x
                    .saturating_add(card_area.width.saturating_sub(1)),
                card_area.y.saturating_add(1),
                1,
                card_area.height.saturating_sub(2),
            );
            frame.render_stateful_widget(
                Scrollbar::new(ScrollbarOrientation::VerticalRight)
                    .begin_symbol(None)
                    .end_symbol(None)
                    .track_symbol(Some("│"))
                    .thumb_symbol("┃")
                    .track_style(Style::default().fg(BORDER).bg(CODE_BG))
                    .thumb_style(Style::default().fg(ACCENT).bg(CODE_BG)),
                sb_area,
                &mut sb,
            );
        }
    }
}

pub(super) fn render_sub_window_lines(
    win: &SubWindow,
    width: usize,
    tick: u64,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let bg = Style::default().bg(CODE_BG);

    if win.logs.is_empty() {
        lines.push(Line::styled("等待执行事件…", bg.fg(SUBTLE)));
        return lines;
    }

    for entry in &win.logs {
        let (prefix, p_col, t_col) = match entry.kind {
            SubLogKind::Goal => ("◎ ", ACCENT, FG),
            SubLogKind::Thinking => ("◇ ", SUBTLE, SUBTLE),
            SubLogKind::ToolRunning => (
                match SPINNER_FRAMES[(tick / 2) as usize % SPINNER_FRAMES.len()] {
                    "○" => "○ ",
                    "◎" => "◎ ",
                    _ => "● ",
                },
                GOLD,
                FG,
            ),
            SubLogKind::ToolOk => ("✓ ", ADD, MUTED),
            SubLogKind::ToolErr => ("✗ ", ROSE, ROSE),
            SubLogKind::Content => ("▸ ", PROMPT, FG),
            SubLogKind::ResultOk => ("◆ ", PROMPT, PROMPT),
            SubLogKind::ResultErr => ("✗ ", ROSE, ROSE),
            SubLogKind::Info => ("• ", LAVENDER, MUTED),
        };

        let show_time =
            width >= 44 && !matches!(entry.kind, SubLogKind::Thinking | SubLogKind::Content);
        let time_prefix = if show_time {
            format!("{} ", entry.at)
        } else {
            String::new()
        };
        let lead_w = UnicodeWidthStr::width(time_prefix.as_str()) + 2;
        let body_w = width.saturating_sub(lead_w).max(6);

        // Keep streaming thinking compact (last 2 lines) so it never drowns out tool calls.
        let raw_text = entry.text.trim();
        if raw_text.is_empty() {
            continue;
        }
        let wrapped = wrap_text(raw_text, body_w);
        let slice: &[String] = if entry.kind == SubLogKind::Thinking && wrapped.len() > 2 {
            &wrapped[wrapped.len() - 2..]
        } else if entry.kind == SubLogKind::Content && wrapped.len() > 6 {
            &wrapped[wrapped.len() - 6..]
        } else if wrapped.len() > 3 {
            &wrapped[..3]
        } else {
            &wrapped[..]
        };

        for (idx, seg) in slice.iter().enumerate() {
            if idx == 0 {
                let mut spans = Vec::new();
                if show_time {
                    spans.push(Span::styled(time_prefix.clone(), bg.fg(SUBTLE)));
                }
                spans.push(Span::styled(prefix.to_owned(), bg.fg(p_col)));
                spans.push(Span::styled(seg.clone(), bg.fg(t_col)));
                lines.push(Line::from(spans));
            } else {
                lines.push(Line::from(vec![
                    Span::styled(" ".repeat(lead_w), bg),
                    Span::styled(seg.clone(), bg.fg(t_col)),
                ]));
            }
        }
    }

    lines
}
