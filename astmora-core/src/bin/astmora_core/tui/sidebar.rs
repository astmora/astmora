use super::*;

pub(super) fn draw_sidebar(frame: &mut Frame, screen: &mut Screen, area: Rect) {
    let border_color = if screen.resizing_sidebar {
        BORDER_FOCUS
    } else {
        BORDER
    };
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color).bg(SURFACE))
        .title(" ◆ 内核遥测 ")
        .title_style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(SURFACE).fg(FG));

    if screen.resizing_sidebar {
        block = block.title_top(
            Line::from(Span::styled(
                format!(" ◀ {} 列 ▶ ", area.width),
                Style::default()
                    .fg(GOLD)
                    .bg(SURFACE)
                    .add_modifier(Modifier::BOLD),
            ))
            .right_aligned(),
        );
    } else if area.width >= 30 {
        block = block.title_bottom(
            Line::from(Span::styled(
                format!(" ◂拖宽 · Alt+[/] · {}列 ", area.width),
                Style::default().fg(SUBTLE).bg(SURFACE),
            ))
            .right_aligned(),
        );
    }

    let inner = area.width.saturating_sub(4) as usize;
    let visible_h = area.height.saturating_sub(2) as usize;
    let (lines, git_hits) = sidebar_lines_with_hits(screen, inner.max(1));
    screen.sidebar_git_hits = git_hits;
    let total_lines = lines.len();
    let max_scroll = total_lines.saturating_sub(visible_h).min(u16::MAX as usize) as u16;
    screen.sidebar_max_scroll = max_scroll;
    if screen.sidebar_scroll > max_scroll {
        screen.sidebar_scroll = max_scroll;
    }

    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .scroll((screen.sidebar_scroll, 0))
            .style(Style::default().bg(SURFACE).fg(FG)),
        area,
    );

    if max_scroll > 0 && area.height > 2 {
        let mut sb_state = ScrollbarState::new(total_lines)
            .viewport_content_length(visible_h)
            .position(screen.sidebar_scroll as usize);
        let sb_area = Rect::new(
            area.x.saturating_add(area.width.saturating_sub(1)),
            area.y.saturating_add(1),
            1,
            area.height.saturating_sub(2),
        );
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(Some("│"))
                .thumb_symbol("┃")
                .track_style(Style::default().fg(BORDER).bg(SURFACE))
                .thumb_style(Style::default().fg(ACCENT).bg(SURFACE)),
            sb_area,
            &mut sb_state,
        );
    }
}

pub(super) fn push_section_header(
    lines: &mut Vec<Line<'static>>,
    title: &str,
    badge: Option<(String, Color)>,
    width: usize,
    sbg: Style,
) {
    if !lines.is_empty() {
        lines.push(Line::raw(""));
    }
    let mut spans = vec![
        Span::styled("─ ", sbg.fg(BORDER)),
        Span::styled(
            title.to_owned(),
            sbg.fg(SUBTLE).add_modifier(Modifier::BOLD),
        ),
    ];
    let title_w = 2 + UnicodeWidthStr::width(title);
    let badge_w = badge
        .as_ref()
        .map(|(text, _)| UnicodeWidthStr::width(text.as_str()) + 2)
        .unwrap_or(0);
    let rule_w = width.saturating_sub(title_w + badge_w + 1);
    if rule_w > 0 {
        spans.push(Span::styled(" ", sbg));
        spans.push(Span::styled("─".repeat(rule_w), sbg.fg(BORDER)));
    }
    if let Some((text, col)) = badge {
        spans.push(Span::styled(" ", sbg));
        spans.push(Span::styled(text, sbg.fg(col)));
    }
    lines.push(Line::from(spans));
}

pub(super) fn truncate_middle_path(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(text) <= max_width {
        return text.to_owned();
    }
    if max_width <= 3 {
        return truncate_width(text, max_width);
    }
    let sep = "…";
    let sep_w = UnicodeWidthStr::width(sep);
    // Keep the final path segment(s) visible so the repo/file name is never cut off.
    if let Some(last_slash) = text.rfind('/') {
        let tail = &text[last_slash..]; // includes leading '/'
        let tail_w = UnicodeWidthStr::width(tail);
        if tail_w + sep_w + 2 <= max_width {
            let head_budget = max_width - tail_w - sep_w;
            let mut head = String::new();
            let mut used = 0usize;
            for ch in text[..last_slash].chars() {
                let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
                if used + cw > head_budget {
                    break;
                }
                head.push(ch);
                used += cw;
            }
            if !head.is_empty() {
                return format!("{head}{sep}{tail}");
            }
        }
    }
    // Generic balanced middle ellipsis fallback.
    let target = max_width.saturating_sub(sep_w);
    let head_budget = target / 3;
    let tail_budget = target - head_budget;
    let mut head = String::new();
    let mut used_h = 0usize;
    for ch in text.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used_h + cw > head_budget {
            break;
        }
        head.push(ch);
        used_h += cw;
    }
    let mut tail_chars = Vec::new();
    let mut used_t = 0usize;
    for ch in text.chars().rev() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used_t + cw > tail_budget {
            break;
        }
        tail_chars.push(ch);
        used_t += cw;
    }
    tail_chars.reverse();
    let tail: String = tail_chars.into_iter().collect();
    format!("{head}{sep}{tail}")
}

pub(super) fn strip_workspace_prefix(text: &str, workspace_root: &std::path::Path) -> String {
    let ws = workspace_root.display().to_string();
    let home_ws = shorten_home(workspace_root);
    let mut out = text.trim().to_owned();
    if !ws.is_empty() && ws != "/" {
        let ws_slash = format!("{ws}/");
        out = out.replace(&ws_slash, "");
        out = out.replace(&ws, ".");
    }
    if !home_ws.is_empty() && home_ws != "~" {
        let home_slash = format!("{home_ws}/");
        out = out.replace(&home_slash, "");
        out = out.replace(&home_ws, ".");
    }
    out
}

pub(super) fn format_elapsed_duration(
    started_at: chrono::DateTime<Utc>,
    finished_at: Option<chrono::DateTime<Utc>>,
) -> String {
    let end = finished_at.unwrap_or_else(Utc::now);
    let secs = (end - started_at).num_seconds().max(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

#[cfg(test)]
pub(super) fn sidebar_lines(screen: &Screen, width: usize) -> Vec<Line<'static>> {
    sidebar_lines_with_hits(screen, width).0
}

pub(super) fn sidebar_lines_with_hits(
    screen: &Screen,
    width: usize,
) -> (Vec<Line<'static>>, Vec<(usize, SidebarGitHit)>) {
    let mut lines = Vec::new();
    let mut git_hits: Vec<(usize, SidebarGitHit)> = Vec::new();
    let sbg = Style::default().bg(SURFACE);

    // 1. Session & Model
    let role_badge = if screen.telemetry.is_hub {
        Some(("HUB".to_owned(), GOLD))
    } else {
        None
    };
    push_section_header(&mut lines, "会话与模型", role_badge, width, sbg);
    let (badge, badge_color) = if screen.telemetry.is_hub {
        ("◆ ", GOLD)
    } else {
        ("◆ ", ACCENT)
    };
    lines.push(Line::from(vec![
        Span::styled(badge, sbg.fg(badge_color)),
        Span::styled(
            truncate_width(&screen.agent_id, width.saturating_sub(2)),
            sbg.fg(FG).add_modifier(Modifier::BOLD),
        ),
    ]));
    let model = screen.effective_model();
    let (engine_tag, engine_color, shown_model) = if screen.is_acp_selected() {
        let stripped = model
            .strip_prefix("acp:")
            .or_else(|| model.strip_prefix("ACP:"))
            .unwrap_or(model);
        ("ACP ", PINK, stripped)
    } else {
        ("API ", TOOL, model)
    };
    lines.push(Line::from(vec![
        Span::styled(
            engine_tag,
            sbg.fg(engine_color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            truncate_width(
                if shown_model.is_empty() {
                    "(未配置模型)"
                } else {
                    shown_model
                },
                width.saturating_sub(4),
            ),
            sbg.fg(if shown_model.is_empty() { GOLD } else { FG }),
        ),
    ]));
    let turn_text = if screen.turn > 0 {
        format!("窗口 {} · {} 轮", screen.session_id, screen.turn)
    } else {
        format!("窗口 {}", screen.session_id)
    };
    if let Some((in_tok, out_tok)) = screen.telemetry.last_usage_tokens {
        let usage = format!("↑{} ↓{}", fmt_k(in_tok as usize), fmt_k(out_tok as usize));
        let usage_w = UnicodeWidthStr::width(usage.as_str());
        let left_w = UnicodeWidthStr::width(turn_text.as_str());
        if left_w + usage_w + 2 <= width {
            let gap = width - left_w - usage_w;
            lines.push(Line::from(vec![
                Span::styled(turn_text, sbg.fg(MUTED)),
                Span::styled(" ".repeat(gap), sbg),
                Span::styled(usage, sbg.fg(SUBTLE)),
            ]));
        } else {
            lines.push(Line::styled(
                truncate_width(&turn_text, width),
                sbg.fg(MUTED),
            ));
            lines.push(Line::styled(truncate_width(&usage, width), sbg.fg(SUBTLE)));
        }
    } else {
        lines.push(Line::styled(
            truncate_width(&turn_text, width),
            sbg.fg(MUTED),
        ));
    }

    // 2. Context Watermark Gauge
    let ctx_badge = screen.telemetry.budget.as_ref().map(|b| {
        let pct = (b.usage_ratio.clamp(0.0, 1.0) * 100.0).round() as u32;
        let col = if b.hard_exceeded {
            ROSE
        } else if b.soft_exceeded {
            GOLD
        } else {
            PROMPT
        };
        (format!("{pct}%"), col)
    });
    push_section_header(&mut lines, "上下文水位", ctx_badge, width, sbg);
    if let Some(b) = &screen.telemetry.budget {
        let ratio = b.usage_ratio.clamp(0.0, 1.0);
        let pct = (ratio * 100.0).round() as u32;
        let pct_label = format!(" {pct:>3}%");
        let bar_w = width
            .saturating_sub(UnicodeWidthStr::width(pct_label.as_str()))
            .max(6);
        let filled = ((ratio * bar_w as f32).round() as usize).min(bar_w);
        let bar_color = if b.hard_exceeded {
            ROSE
        } else if b.soft_exceeded {
            GOLD
        } else {
            PROMPT
        };
        lines.push(Line::from(vec![
            Span::styled("█".repeat(filled), sbg.fg(bar_color)),
            Span::styled("░".repeat(bar_w - filled), sbg.fg(BORDER)),
            Span::styled(pct_label, sbg.fg(bar_color).add_modifier(Modifier::BOLD)),
        ]));
        let tok_summary = format!(
            "{} / {} tok",
            fmt_k(b.total_tokens),
            fmt_k(b.context_tokens)
        );
        if b.pruned_saved_tokens > 0 {
            let pruned = format!("净化 -{}", fmt_k(b.pruned_saved_tokens));
            let tok_w = UnicodeWidthStr::width(tok_summary.as_str());
            let pruned_w = UnicodeWidthStr::width(pruned.as_str());
            if tok_w + pruned_w + 2 <= width {
                let gap = width - tok_w - pruned_w;
                lines.push(Line::from(vec![
                    Span::styled(tok_summary, sbg.fg(MUTED)),
                    Span::styled(" ".repeat(gap), sbg),
                    Span::styled(pruned, sbg.fg(ADD)),
                ]));
            } else {
                lines.push(Line::styled(
                    truncate_width(&tok_summary, width),
                    sbg.fg(MUTED),
                ));
                lines.push(Line::styled(
                    truncate_width(&format!("0-Token {pruned}"), width),
                    sbg.fg(ADD),
                ));
            }
        } else {
            lines.push(Line::styled(
                truncate_width(&tok_summary, width),
                sbg.fg(MUTED),
            ));
        }
    } else {
        lines.push(Line::styled("等待首轮采样…", sbg.fg(SUBTLE)));
    }

    // 3. Parallel Fork Sub-sessions, Hub Tasks & Schedules
    let inflight_hub_tasks: Vec<&HubTask> = screen
        .telemetry
        .hub_tasks
        .iter()
        .filter(|t| t.status.is_inflight())
        .collect();
    let running_forks = screen
        .telemetry
        .forks
        .iter()
        .filter(|f| f.status == ForkRunStatus::Running)
        .count();
    let active_total =
        running_forks + screen.telemetry.active_background_jobs + inflight_hub_tasks.len();
    let fork_badge = if active_total > 0 {
        Some((format!("{active_total} 运行中"), GOLD))
    } else if !screen.telemetry.forks.is_empty() {
        Some((format!("{}", screen.telemetry.forks.len()), SUBTLE))
    } else {
        None
    };
    push_section_header(&mut lines, "并行子窗与任务", fork_badge, width, sbg);

    if screen.telemetry.active_background_jobs > 0 {
        let spin = SPINNER_FRAMES[(screen.tick / 2) as usize % SPINNER_FRAMES.len()];
        lines.push(Line::from(vec![
            Span::styled(format!("{spin} "), sbg.fg(GOLD)),
            Span::styled(
                format!(
                    "{} 个后台委派/协同运行中",
                    screen.telemetry.active_background_jobs
                ),
                sbg.fg(GOLD),
            ),
        ]));
    }
    for task in inflight_hub_tasks.iter().take(2) {
        let spin = SPINNER_FRAMES[(screen.tick / 2) as usize % SPINNER_FRAMES.len()];
        let kind_label = match task.kind {
            HubTaskKind::SessionCompact => "异步整理",
            HubTaskKind::General => "中枢任务",
        };
        let detail = format!(
            "{kind_label} {}/{}",
            task.target_agent_id, task.target_session_id
        );
        lines.push(Line::from(vec![
            Span::styled(format!("{spin} "), sbg.fg(LAVENDER)),
            Span::styled(
                truncate_width(&detail, width.saturating_sub(2)),
                sbg.fg(LAVENDER),
            ),
        ]));
    }

    if screen.telemetry.forks.is_empty()
        && screen.telemetry.active_background_jobs == 0
        && inflight_hub_tasks.is_empty()
        && screen.telemetry.schedules.is_empty()
    {
        lines.push(Line::styled("空闲（主会话极轻）", sbg.fg(SUBTLE)));
    } else {
        for f in screen.telemetry.forks.iter().rev().take(4) {
            let (sym, col) = match f.status {
                ForkRunStatus::Running => (
                    SPINNER_FRAMES[(screen.tick / 2) as usize % SPINNER_FRAMES.len()],
                    GOLD,
                ),
                ForkRunStatus::Completed => ("✓", ADD),
                ForkRunStatus::Failed => ("✗", ROSE),
                ForkRunStatus::Cancelled => ("■", SUBTLE),
            };
            let cap_name = f.capability.as_deref().unwrap_or("fork");
            let cap_tag = format!("[{cap_name}]");
            let elapsed = format_elapsed_duration(f.started_at, f.finished_at);
            let left_w = 2 + UnicodeWidthStr::width(cap_tag.as_str());
            let right_w = UnicodeWidthStr::width(elapsed.as_str());
            let mut header_spans = vec![
                Span::styled(format!("{sym} "), sbg.fg(col)),
                Span::styled(cap_tag, sbg.fg(TOOL).add_modifier(Modifier::BOLD)),
            ];
            if left_w + right_w < width {
                let gap = width - left_w - right_w;
                header_spans.push(Span::styled(" ".repeat(gap), sbg));
                header_spans.push(Span::styled(elapsed, sbg.fg(SUBTLE)));
            }
            lines.push(Line::from(header_spans));

            let cleaned_goal = strip_workspace_prefix(&f.goal, &screen.workspace_root);
            let goal_width = width.saturating_sub(2).max(8);
            let wrapped = wrap_text(&cleaned_goal, goal_width);
            for (idx, seg) in wrapped.iter().take(2).enumerate() {
                let text = if idx == 1 && wrapped.len() > 2 {
                    truncate_width(&format!("{seg}…"), goal_width)
                } else {
                    seg.clone()
                };
                lines.push(Line::from(vec![
                    Span::styled("  ", sbg),
                    Span::styled(text, sbg.fg(MUTED)),
                ]));
            }
        }

        if !screen.telemetry.schedules.is_empty() {
            for sched in screen.telemetry.schedules.iter().take(3) {
                let when = sched
                    .cron
                    .as_deref()
                    .map(|c| format!("cron {c}"))
                    .unwrap_or_else(|| {
                        sched
                            .next_fire_at
                            .with_timezone(&Local)
                            .format("%H:%M")
                            .to_string()
                    });
                let prefix = format!("◎ {when} ");
                let pref_w = UnicodeWidthStr::width(prefix.as_str());
                let body =
                    truncate_width(sched.content.trim(), width.saturating_sub(pref_w).max(4));
                lines.push(Line::from(vec![
                    Span::styled("◎ ", sbg.fg(GOLD)),
                    Span::styled(format!("{when} "), sbg.fg(SUBTLE)),
                    Span::styled(body, sbg.fg(MUTED)),
                ]));
            }
        }
    }

    // 3b. Window Attention (every window: current_focus + LIFO deferred_stack)
    if let Some(att) = &screen.telemetry.window_attention {
        let stack_len = att.deferred_stack.len();
        let badge = match (&att.current_focus, stack_len) {
            (Some(_), 0) => Some(("专注中".to_owned(), GOLD)),
            (Some(_), n) => Some((format!("暂挂 {n}"), GOLD)),
            (None, n) if n > 0 => Some((format!("待续 {n}"), ROSE)),
            _ => Some(("空闲".to_owned(), SUBTLE)),
        };
        push_section_header(&mut lines, "窗口注意力", badge, width, sbg);
        if let Some(focus) = &att.current_focus {
            let label = truncate_width(&focus.title, width.saturating_sub(2).max(4));
            lines.push(Line::from(vec![
                Span::styled("● ", sbg.fg(GOLD)),
                Span::styled(label, sbg.fg(FG)),
            ]));
        } else {
            lines.push(Line::styled("○ 当前空闲（无焦点）", sbg.fg(SUBTLE)));
        }
        for (i, item) in att.deferred_stack.iter().rev().take(4).enumerate() {
            let prefix = if i == 0 { "└ " } else { "  " };
            let label = truncate_width(&item.title, width.saturating_sub(2).max(4));
            lines.push(Line::from(vec![
                Span::styled(prefix, sbg.fg(if i == 0 { ROSE } else { SUBTLE })),
                Span::styled(label, sbg.fg(MUTED)),
            ]));
        }
    }

    // 3c. Main-Session DAG Execution Graph (only shown on Main session!)
    let is_main_window = screen.session_id == MAIN_SESSION_ID;
    if is_main_window
        && (!screen.telemetry.active_dags.is_empty() || screen.telemetry.archived_dag_count > 0)
    {
        let badge = format!(
            "{}活 · {}归档",
            screen.telemetry.active_dags.len(),
            screen.telemetry.archived_dag_count
        );
        let badge_col = if !screen.telemetry.active_dags.is_empty() {
            GOLD
        } else {
            SUBTLE
        };
        push_section_header(
            &mut lines,
            "主会话 DAG",
            Some((badge, badge_col)),
            width,
            sbg,
        );
        for dag in screen.telemetry.active_dags.iter().take(2) {
            let done = dag
                .nodes
                .iter()
                .filter(|n| n.status == DagNodeStatus::Completed)
                .count();
            let head = truncate_width(
                &format!("{} ({done}/{})", dag.title, dag.nodes.len()),
                width.saturating_sub(2).max(4),
            );
            lines.push(Line::from(vec![
                Span::styled("◈ ", sbg.fg(ACCENT)),
                Span::styled(head, sbg.fg(FG)),
            ]));
            for node in dag.nodes.iter().take(4) {
                let (sym, col) = match node.status {
                    DagNodeStatus::Running => ("● ", GOLD),
                    DagNodeStatus::Completed => ("✓ ", TOOL),
                    DagNodeStatus::Failed => ("✗ ", ROSE),
                    DagNodeStatus::Ready => ("○ ", FG),
                    DagNodeStatus::Pending | DagNodeStatus::Cancelled => ("· ", SUBTLE),
                };
                let win_tag = if node.window_session_id.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", node.window_session_id)
                };
                let label = truncate_width(
                    &format!("{}{win_tag}", node.title),
                    width.saturating_sub(4).max(4),
                );
                lines.push(Line::from(vec![
                    Span::styled("  ", sbg),
                    Span::styled(sym, sbg.fg(col)),
                    Span::styled(label, sbg.fg(MUTED)),
                ]));
            }
        }
    }

    // 4. Workspace & Capabilities
    let plugin_badge = if screen.telemetry.plugins.is_empty() {
        None
    } else {
        Some((format!("{} plugins", screen.telemetry.plugins.len()), LAVENDER))
    };
    push_section_header(&mut lines, "工作区与能力", plugin_badge, width, sbg);
    let ws_short = shorten_home(&screen.workspace_root);
    lines.push(Line::from(vec![
        Span::styled("▸ ", sbg.fg(PROMPT)),
        Span::styled(
            truncate_middle_path(&ws_short, width.saturating_sub(2)),
            sbg.fg(FG),
        ),
    ]));
    if screen.telemetry.plugins.is_empty() {
        lines.push(Line::styled("  未挂载插件", sbg.fg(SUBTLE)));
    } else {
        // Flow-wrap plugin pills cleanly across lines so none are truncated off.
        let mut row_spans: Vec<Span<'static>> = vec![Span::styled("◈ ", sbg.fg(LAVENDER))];
        let mut row_w = 2usize;
        for (idx, plugin) in screen.telemetry.plugins.iter().enumerate() {
            let pill = format!(" {plugin} ");
            let pill_w = UnicodeWidthStr::width(pill.as_str());
            let sep_w = if row_w > 2 { 1 } else { 0 };
            if row_w > 2 && row_w + sep_w + pill_w > width {
                lines.push(Line::from(row_spans));
                row_spans = vec![Span::styled("  ", sbg)];
                row_w = 2;
            }
            if row_w > 2 {
                row_spans.push(Span::styled(" ", sbg));
                row_w += 1;
            }
            let shown_pill = if pill_w > width.saturating_sub(2) {
                format!(" {} ", truncate_width(plugin, width.saturating_sub(4).max(1)))
            } else {
                pill
            };
            let shown_w = UnicodeWidthStr::width(shown_pill.as_str());
            let fg_col = if idx == 0 { LAVENDER } else { FG };
            row_spans.push(Span::styled(
                shown_pill,
                Style::default().fg(fg_col).bg(CODE_BG),
            ));
            row_w += shown_w;
        }
        if row_spans.len() > 1 {
            lines.push(Line::from(row_spans));
        }
    }

    let mut meta_parts: Vec<Span<'static>> = Vec::new();
    if screen.telemetry.mcp_bridge_ready {
        meta_parts.push(Span::styled("● ", sbg.fg(PROMPT)));
        meta_parts.push(Span::styled("MCP", sbg.fg(SUBTLE)));
    }
    if screen.telemetry.checkpoint_count > 0 {
        if !meta_parts.is_empty() {
            meta_parts.push(Span::styled(" · ", sbg.fg(BORDER)));
        }
        meta_parts.push(Span::styled("← ", sbg.fg(GOLD)));
        meta_parts.push(Span::styled(
            format!("{} 回滚点", screen.telemetry.checkpoint_count),
            sbg.fg(MUTED),
        ));
    }
    if screen.telemetry.tool_providers > 0 || screen.telemetry.hooks > 0 {
        if !meta_parts.is_empty() {
            meta_parts.push(Span::styled(" · ", sbg.fg(BORDER)));
        }
        meta_parts.push(Span::styled(
            format!(
                "插座 {}T/{}H",
                screen.telemetry.tool_providers, screen.telemetry.hooks
            ),
            sbg.fg(SUBTLE),
        ));
    }
    if !meta_parts.is_empty() {
        lines.push(Line::from(meta_parts));
    }

    // 5. Git Status & Changed Files (real `git status` when in repo, fallback to session tool edits)
    if let Some(gs) = &screen.telemetry.git_status {
        let ready_wt = screen
            .telemetry
            .worktrees
            .iter()
            .filter(|w| {
                matches!(
                    w.status,
                    astmora_core::runtime::WorktreeStatus::Active
                        | astmora_core::runtime::WorktreeStatus::ReadyForReview
                )
            })
            .count();
        let git_badge = if !gs.files.is_empty() {
            Some((format!("{} · ^G", gs.files.len()), GOLD))
        } else if ready_wt > 0 {
            Some((format!("WT {ready_wt}"), PINK))
        } else {
            Some(("干净".to_owned(), PROMPT))
        };
        push_section_header(&mut lines, "Git 变更", git_badge, width, sbg);
        git_hits.push((
            lines.len().saturating_sub(1),
            SidebarGitHit::WorkingTree(None),
        ));

        // Branch + ahead/behind + worktree count line
        let mut branch_spans = vec![
            Span::styled("◈ ", sbg.fg(ACCENT)),
            Span::styled(
                truncate_width(&gs.branch, width.saturating_sub(14).max(8)),
                sbg.fg(FG).add_modifier(Modifier::BOLD),
            ),
        ];
        if gs.is_worktree {
            branch_spans.push(Span::styled(" [WT]", sbg.fg(PINK)));
        }
        if gs.ahead > 0 {
            branch_spans.push(Span::styled(format!(" ↑{}", gs.ahead), sbg.fg(TOOL)));
        }
        if gs.behind > 0 {
            branch_spans.push(Span::styled(format!(" ↓{}", gs.behind), sbg.fg(ROSE)));
        }
        if !gs.files.is_empty() {
            let stats = format!(" +{} -{}", gs.total_additions, gs.total_deletions);
            let left_w: usize = branch_spans
                .iter()
                .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
                .sum();
            let stats_w = UnicodeWidthStr::width(stats.as_str());
            if left_w + stats_w + 1 <= width {
                branch_spans.push(Span::styled(" ".repeat(width - left_w - stats_w), sbg));
                branch_spans.push(Span::styled(
                    format!(" +{}", gs.total_additions),
                    sbg.fg(ADD),
                ));
                branch_spans.push(Span::styled(
                    format!(" -{}", gs.total_deletions),
                    sbg.fg(DELETE),
                ));
            }
        }
        git_hits.push((lines.len(), SidebarGitHit::WorkingTree(None)));
        lines.push(Line::from(branch_spans));

        if ready_wt > 0 {
            git_hits.push((lines.len(), SidebarGitHit::Worktree));
            lines.push(Line::from(vec![
                Span::styled("◈ ", sbg.fg(PROMPT)),
                Span::styled(
                    truncate_width(
                        &format!("{ready_wt} 个隔离 Worktree 待审 (/worktree)"),
                        width.saturating_sub(2),
                    ),
                    sbg.fg(GOLD),
                ),
            ]));
        }

        if gs.files.is_empty() {
            git_hits.push((lines.len(), SidebarGitHit::WorkingTree(None)));
            lines.push(Line::styled("工作区干净 · Ctrl+G 审阅历史", sbg.fg(SUBTLE)));
        } else {
            for f in gs.files.iter().take(6) {
                let kind = f.primary_kind();
                let kcol = match kind {
                    astmora_core::runtime::GitFileKind::Modified => GOLD,
                    astmora_core::runtime::GitFileKind::Added => ADD,
                    astmora_core::runtime::GitFileKind::Deleted => DELETE,
                    astmora_core::runtime::GitFileKind::Renamed => TOOL,
                    astmora_core::runtime::GitFileKind::Untracked => PROMPT,
                    astmora_core::runtime::GitFileKind::Conflicted => ROSE,
                };
                let stats = if f.additions > 0 || f.deletions > 0 {
                    format!(" +{} -{}", f.additions, f.deletions)
                } else {
                    String::new()
                };
                let stats_w = UnicodeWidthStr::width(stats.as_str());
                let shown = truncate_middle_path(&f.path, width.saturating_sub(2 + stats_w).max(1));
                let gap =
                    width.saturating_sub(2 + UnicodeWidthStr::width(shown.as_str()) + stats_w);
                let mut row = vec![
                    Span::styled(
                        format!("{} ", kind.badge()),
                        sbg.fg(kcol).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(shown, sbg.fg(FG)),
                ];
                if !stats.is_empty() {
                    row.push(Span::styled(" ".repeat(gap), sbg));
                    row.push(Span::styled(format!(" +{}", f.additions), sbg.fg(ADD)));
                    row.push(Span::styled(format!(" -{}", f.deletions), sbg.fg(DELETE)));
                }
                git_hits.push((
                    lines.len(),
                    SidebarGitHit::WorkingTree(Some(f.path.clone())),
                ));
                lines.push(Line::from(row));
            }
            if gs.files.len() > 6 {
                git_hits.push((lines.len(), SidebarGitHit::WorkingTree(None)));
                lines.push(Line::styled(
                    format!("  … 其余 {} 个文件（Ctrl+G 全屏审阅）", gs.files.len() - 6),
                    sbg.fg(SUBTLE),
                ));
            }
        }
    } else {
        let files = changed_files(&screen.notes);
        if !files.is_empty() {
            push_section_header(
                &mut lines,
                "改动文件",
                Some((format!("{}", files.len()), ADD)),
                width,
                sbg,
            );
            for (path, add, del) in files.into_iter().take(5) {
                let clean_path = strip_workspace_prefix(&path, &screen.workspace_root);
                let stats = format!(" +{add} -{del}");
                let stats_w = UnicodeWidthStr::width(stats.as_str());
                let shown = truncate_middle_path(&clean_path, width.saturating_sub(stats_w).max(1));
                let gap = width.saturating_sub(UnicodeWidthStr::width(shown.as_str()) + stats_w);
                lines.push(Line::from(vec![
                    Span::styled(shown, sbg.fg(FG)),
                    Span::styled(" ".repeat(gap), sbg),
                    Span::styled(format!(" +{add}"), sbg.fg(ADD)),
                    Span::styled(format!(" -{del}"), sbg.fg(DELETE)),
                ]));
            }
        }
    }

    // 6. Recent Tools (deduplicate `session_open` when Fork section already lists them)
    let has_forks = !screen.telemetry.forks.is_empty();
    let recent_tools: Vec<&Note> = screen
        .notes
        .iter()
        .rev()
        .filter(|n| {
            n.trace.as_ref().is_some_and(|t| {
                !t.key.starts_with("thinking-") && !(has_forks && n.text == "session_open")
            })
        })
        .take(6)
        .collect();
    push_section_header(&mut lines, "最近工具", None, width, sbg);
    if recent_tools.is_empty() {
        lines.push(Line::styled("暂无工具调用", sbg.fg(SUBTLE)));
    } else {
        for note in recent_tools.into_iter().rev() {
            let state = note
                .trace
                .as_ref()
                .map(|t| t.state)
                .unwrap_or(StepState::Done);
            let (mark, col) = step_badge(state, screen.tick);
            let tool_name = note.text.as_str();
            let name_w = UnicodeWidthStr::width(tool_name);
            let mut spans = vec![
                Span::styled(format!("{mark} "), sbg.fg(col)),
                Span::styled(
                    truncate_width(tool_name, width.saturating_sub(2)),
                    sbg.fg(FG),
                ),
            ];
            if let Some(sum) = note.summary.as_deref() {
                let cleaned = strip_workspace_prefix(sum, &screen.workspace_root);
                let avail = width.saturating_sub(2 + name_w + 1);
                if avail >= 4 && !cleaned.is_empty() {
                    let shown_sum = if cleaned.contains('/') {
                        truncate_middle_path(&cleaned, avail)
                    } else {
                        truncate_width(&cleaned, avail)
                    };
                    spans.push(Span::styled(" ", sbg));
                    spans.push(Span::styled(shown_sum, sbg.fg(MUTED)));
                }
            }
            lines.push(Line::from(spans));
        }
    }

    (lines, git_hits)
}
