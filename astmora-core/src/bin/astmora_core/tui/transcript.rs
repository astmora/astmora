use std::ops::Range;

use super::highlight::{compute_intraline_diff, highlight_diff_line_spans, lang_from_path};
use super::*;

// ---------------------------------------------------------------------------
// Transcript Cards: User / Markdown Assistant / Thinking / Diff Tool / Compact
// ---------------------------------------------------------------------------

pub(super) fn build_transcript_lines(
    notes: &[Note],
    width: usize,
    expand_all: bool,
    tick: u64,
) -> (Vec<Line<'static>>, Vec<(Range<usize>, usize, usize)>) {
    let mut lines = vec![Line::raw("")];
    let mut ranges = Vec::with_capacity(notes.len());
    let mut idx = 0usize;
    while idx < notes.len() {
        let note = &notes[idx];
        let prev_trace = idx > 0 && notes[idx - 1].trace.is_some();
        let cur_trace = note.trace.is_some();
        if idx > 0 && !(prev_trace && cur_trace) {
            lines.push(Line::raw(""));
        }

        // Collapse consecutive completed read-only exploration steps (`read`, `grep`, `glob`, ...)
        // into a single clean compact summary row (`查阅 · 2 搜索, 1 文件  [展开]`).
        if !expand_all && is_collapsible_exploration(note) {
            let mut run_end = idx + 1;
            while run_end < notes.len() && is_collapsible_exploration(&notes[run_end]) {
                run_end += 1;
            }
            if run_end - idx >= 2 {
                let start = lines.len();
                push_exploration_group(&mut lines, &notes[idx..run_end], width);
                let end = lines.len();
                ranges.push((idx..run_end, start, end));
                idx = run_end;
                continue;
            }
        }

        let start = lines.len();
        if note.trace.is_some() {
            push_step(&mut lines, note, width, expand_all, tick);
        } else if note.compaction {
            push_compaction(&mut lines, note, width);
        } else if note.who == "你" {
            push_user(&mut lines, note, width);
        } else if !note.who.is_empty() {
            push_assistant(&mut lines, note, width);
        } else {
            push_meta(&mut lines, note, width);
        }
        let end = lines.len();
        ranges.push((idx..idx + 1, start, end));
        idx += 1;
    }
    // Keep one blank breathing line between the bottom of the transcript and the input box.
    lines.push(Line::raw(""));
    (lines, ranges)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExplorationKind {
    Search,
    Read,
}

fn exploration_kind(tool_name: &str) -> Option<ExplorationKind> {
    match tool_name {
        "grep" | "glob" | "find_symbol" | "search" | "search_web" => Some(ExplorationKind::Search),
        "read" | "read_file" | "list_files" | "list_dir" => Some(ExplorationKind::Read),
        _ => None,
    }
}

fn is_collapsible_exploration(note: &Note) -> bool {
    let Some(trace) = &note.trace else {
        return false;
    };
    if trace.key.starts_with("thinking-") || trace.state != StepState::Done {
        return false;
    }
    if note.expanded == Some(true) || note.diff.is_some() {
        return false;
    }
    exploration_kind(&note.text).is_some()
}

fn push_exploration_group(lines: &mut Vec<Line<'static>>, group: &[Note], width: usize) {
    let mut searches = 0usize;
    let mut reads = 0usize;
    for note in group {
        match exploration_kind(&note.text) {
            Some(ExplorationKind::Search) => searches += 1,
            Some(ExplorationKind::Read) => reads += 1,
            None => {}
        }
    }
    let mut parts = Vec::new();
    if searches > 0 {
        parts.push(format!("{searches} 搜索"));
    }
    if reads > 0 {
        parts.push(format!("{reads} 文件"));
    }
    let detail = parts.join(", ");
    let mut head = vec![
        Span::raw("  "),
        Span::styled("○ ", Style::default().fg(MUTED)),
        Span::styled("查阅", Style::default().fg(MUTED)),
        Span::styled(
            format!(
                " · {}",
                truncate_width(&detail, width.saturating_sub(20).max(8))
            ),
            Style::default().fg(SUBTLE),
        ),
        Span::styled("  [展开]", Style::default().fg(SUBTLE)),
    ];
    let total_ms: u64 = group.iter().filter_map(|n| n.duration_ms).sum();
    if total_ms >= 300 {
        head.push(Span::styled(
            format!(" · {}", format_duration_short(total_ms)),
            Style::default().fg(SUBTLE),
        ));
    }
    lines.push(Line::from(head));
}

fn push_user(lines: &mut Vec<Line<'static>>, note: &Note, width: usize) {
    let card_w = width.max(6);
    let mut head = vec![
        Span::styled(
            "┃ ",
            Style::default()
                .fg(PROMPT)
                .bg(USER_BG)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "你",
            Style::default()
                .fg(PROMPT)
                .bg(USER_BG)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(at) = &note.at {
        let used = line_width(&head);
        let at_w = UnicodeWidthStr::width(at.as_str());
        if card_w > used + at_w + 1 {
            head.push(Span::styled(
                " ".repeat(card_w - used - at_w - 1),
                Style::default().bg(USER_BG),
            ));
        } else {
            head.push(Span::styled("  ", Style::default().bg(USER_BG)));
        }
        head.push(Span::styled(
            at.clone(),
            Style::default().fg(SUBTLE).bg(USER_BG),
        ));
    }
    lines.push(Line::from(pad_spans(head, card_w, USER_BG)));

    let body_w = card_w.saturating_sub(2).max(1);
    for row in wrap_text(&note.text, body_w) {
        let spans = vec![
            Span::styled(
                "┃ ",
                Style::default()
                    .fg(PROMPT)
                    .bg(USER_BG)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(row, Style::default().fg(FG).bg(USER_BG)),
        ];
        lines.push(Line::from(pad_spans(spans, card_w, USER_BG)));
    }
}

fn push_assistant(lines: &mut Vec<Line<'static>>, note: &Note, width: usize) {
    let mut head = vec![
        Span::styled(
            "┃ ",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("◆ {}", note.who),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(at) = &note.at {
        head.push(Span::styled(format!("  {at}"), Style::default().fg(SUBTLE)));
    }
    if note.streaming {
        head.push(Span::styled(
            " ▍",
            Style::default().fg(PINK).add_modifier(Modifier::BOLD),
        ));
    }
    lines.push(Line::from(head));

    let mut md_lines = Vec::new();
    render_body(&mut md_lines, &note.text, width.max(8));
    let rail = Span::styled("┃ ", Style::default().fg(BORDER_FOCUS));
    for mut md_line in md_lines {
        if md_line.spans.is_empty() || md_line.spans.iter().all(|s| s.content.is_empty()) {
            lines.push(Line::from(vec![Span::styled(
                "┃",
                Style::default().fg(BORDER_FOCUS),
            )]));
            continue;
        }
        strip_leading_two_spaces(&mut md_line.spans);
        md_line.spans.insert(0, rail.clone());
        lines.push(md_line);
    }
}

fn strip_leading_two_spaces(spans: &mut Vec<Span<'static>>) {
    let Some(first) = spans.first_mut() else {
        return;
    };
    if first.content == "  " {
        spans.remove(0);
    } else if let Some(rest) = first.content.strip_prefix("  ") {
        first.content = rest.to_owned().into();
    }
}

fn push_step(
    lines: &mut Vec<Line<'static>>,
    note: &Note,
    width: usize,
    expand_all: bool,
    tick: u64,
) {
    let state = note
        .trace
        .as_ref()
        .map(|t| t.state)
        .unwrap_or(StepState::Done);
    let thinking = note
        .trace
        .as_ref()
        .is_some_and(|t| t.key.starts_with("thinking-"));
    let expanded = note.expanded.unwrap_or(expand_all);

    if thinking {
        let (mark, col) = match state {
            StepState::Running => (THINK_FRAMES[(tick / 3) as usize % THINK_FRAMES.len()], GOLD),
            StepState::Done => ("◆", MUTED),
            StepState::Failed => ("✗", ROSE),
        };
        let label = match state {
            StepState::Running => "思考中…",
            StepState::Done => "思考",
            StepState::Failed => "思考中断",
        };
        let mut head = vec![
            Span::raw("  "),
            Span::styled(format!("{mark} "), Style::default().fg(col)),
            Span::styled(label, Style::default().fg(col)),
        ];
        if state == StepState::Running {
            if let Some(started) = note.started_at {
                let ms = started.elapsed().as_millis() as u64;
                if ms >= 400 {
                    head.push(Span::styled(
                        format!(" · {}", format_duration_short(ms)),
                        Style::default().fg(SUBTLE),
                    ));
                }
            }
        } else if let Some(ms) = note.duration_ms.filter(|&m| m >= 300) {
            head.push(Span::styled(
                format!(" · 持续 {}", format_duration_short(ms)),
                Style::default().fg(SUBTLE),
            ));
        }
        let has_text = !note.text.trim().is_empty();
        if state != StepState::Running && has_text {
            let n = note.text.lines().count().max(1);
            head.push(Span::styled(
                format!(" · {n} 行"),
                Style::default().fg(SUBTLE),
            ));
            head.push(Span::styled(
                if expanded { "  [收起]" } else { "  [展开]" },
                Style::default().fg(SUBTLE),
            ));
        }
        lines.push(Line::from(head));
        if has_text && (state == StepState::Running || expanded) {
            let wrapped = wrap_text(&note.text, width.saturating_sub(6).max(1));
            let take_n = if expanded { wrapped.len() } else { 6 };
            let start = wrapped.len().saturating_sub(take_n);
            for row in &wrapped[start..] {
                lines.push(Line::from(vec![
                    Span::raw("  "),
                    Span::styled("│ ", Style::default().fg(BORDER)),
                    Span::styled(
                        row.clone(),
                        Style::default().fg(MUTED).add_modifier(Modifier::ITALIC),
                    ),
                ]));
            }
        }
        return;
    }

    let (state_mark, state_col) = step_badge(state, tick);
    let (sem_icon, sem_label, sem_col, is_file_op) = tool_action_meta(&note.text);
    let icon = match state {
        StepState::Running => state_mark,
        StepState::Failed => "✗",
        StepState::Done => sem_icon,
    };
    let icon_col = match state {
        StepState::Running => GOLD,
        StepState::Failed => ROSE,
        StepState::Done => sem_col,
    };
    let label_col = match state {
        StepState::Running => GOLD,
        StepState::Failed => ROSE,
        StepState::Done => MUTED,
    };
    let is_bash = matches!(
        note.text.as_str(),
        "bash" | "pty_exec" | "pty_start" | "pty_write" | "pty_read"
    );
    let mut head = vec![
        Span::raw("  "),
        Span::styled(format!("{icon} "), Style::default().fg(icon_col)),
        Span::styled(
            sem_label.to_owned(),
            Style::default().fg(label_col).add_modifier(Modifier::BOLD),
        ),
    ];
    let used = 4 + UnicodeWidthStr::width(sem_label);
    let fail_tag = if state == StepState::Failed {
        " 执行失败"
    } else {
        ""
    };
    let dur_tag = if state == StepState::Running {
        note.started_at
            .map(|s| s.elapsed().as_millis() as u64)
            .filter(|&m| m >= 500)
            .map(|m| format!(" · {}", format_duration_short(m)))
            .unwrap_or_default()
    } else {
        note.duration_ms
            .filter(|&m| m >= 300)
            .map(|m| format!(" · {}", format_duration_short(m)))
            .unwrap_or_default()
    };

    if let Some(diff) = &note.diff {
        let add_s = format!(" +{}", diff.additions);
        let del_s = if diff.deletions > 0 {
            format!(" -{}", diff.deletions)
        } else {
            String::new()
        };
        let tail_w = add_s.len()
            + del_s.len()
            + UnicodeWidthStr::width(fail_tag)
            + UnicodeWidthStr::width(dur_tag.as_str())
            + 10;
        let path_room = width.saturating_sub(used + tail_w).max(8);
        push_split_path_spans(&mut head, &diff.path, path_room);
        head.push(Span::styled(add_s, Style::default().fg(ADD)));
        if !del_s.is_empty() {
            head.push(Span::styled(del_s, Style::default().fg(DELETE)));
        }
    } else if let Some(sum) = &note.summary {
        let tail_w =
            UnicodeWidthStr::width(fail_tag) + UnicodeWidthStr::width(dur_tag.as_str()) + 10;
        let room = width.saturating_sub(used + tail_w).max(8);
        if is_file_op && !sum.contains(' ') {
            push_split_path_spans(&mut head, sum, room);
        } else {
            head.push(Span::styled(
                format!("  {}", truncate_width(sum, room)),
                Style::default().fg(if is_bash { FG } else { TOOL }),
            ));
        }
    }
    if !fail_tag.is_empty() {
        head.push(Span::styled(
            fail_tag,
            Style::default().fg(ROSE).add_modifier(Modifier::BOLD),
        ));
    }
    if !dur_tag.is_empty() {
        head.push(Span::styled(dur_tag, Style::default().fg(SUBTLE)));
    }
    let has_details = note.diff.is_some() || note.output.is_some();
    if has_details {
        head.push(Span::styled(
            if expanded { "  [收起]" } else { "  [展开]" },
            Style::default().fg(SUBTLE),
        ));
    }
    let _ = state_col;
    lines.push(Line::from(head));

    if let Some(diff) = &note.diff {
        push_inline_diff_card(lines, diff, width, expanded);
    }

    if note.diff.is_none() && expanded {
        if let Some(args) = &note.arguments {
            for row in wrap_text(args, width.saturating_sub(6).max(1))
                .into_iter()
                .take(6)
            {
                lines.push(Line::from(vec![
                    Span::raw("      "),
                    Span::styled(row, Style::default().fg(MUTED)),
                ]));
            }
        }
    }

    if let Some(out) = &note.output {
        if state == StepState::Failed {
            push_error_callout(lines, out, width, expanded);
        } else {
            let suppress_trivial_diff_ok = note.diff.is_some() && !expanded;
            if !suppress_trivial_diff_ok {
                let cap = if expanded {
                    usize::MAX
                } else if is_bash {
                    6
                } else {
                    3
                };
                let wrapped = wrap_text(out, width.saturating_sub(6).max(1));
                for (i, row) in wrapped.iter().take(cap).enumerate() {
                    let prefix = if i == 0 { "  └ " } else { "    " };
                    lines.push(Line::from(vec![
                        Span::styled(prefix, Style::default().fg(BORDER)),
                        Span::styled(row.clone(), Style::default().fg(SUBTLE)),
                    ]));
                }
                if !expanded && wrapped.len() > cap {
                    lines.push(Line::from(vec![
                        Span::raw("    "),
                        Span::styled(
                            format!("… 共 {} 行输出（点击或 Ctrl+O 展开）", wrapped.len()),
                            Style::default().fg(SUBTLE),
                        ),
                    ]));
                }
            }
        }
    } else if state == StepState::Running && is_bash {
        lines.push(Line::from(vec![
            Span::styled("  └ ", Style::default().fg(BORDER)),
            Span::styled("正在执行…", Style::default().fg(GOLD)),
        ]));
    }
}

fn tool_action_meta(name: &str) -> (&'static str, &str, Color, bool) {
    match name {
        "edit" | "apply_patch" => ("◇", "编辑", TOOL, true),
        "write" => ("◇", "写入", ADD, true),
        "bash" | "pty_exec" | "pty_start" | "pty_write" | "pty_read" => ("▸", "终端", GOLD, false),
        "read" | "read_file" | "list_files" | "list_dir" => ("○", "查阅", MUTED, true),
        "grep" | "glob" | "find_symbol" | "search" | "search_web" => ("○", "搜索", MUTED, false),
        other => ("✓", other, ADD, false),
    }
}

fn push_split_path_spans(head: &mut Vec<Span<'static>>, raw: &str, max_width: usize) {
    if let Some((dir, base)) = raw.rsplit_once('/') {
        let base_w = UnicodeWidthStr::width(base);
        let dir_with_slash = format!("{dir}/");
        head.push(Span::raw("  "));
        head.push(Span::styled(
            truncate_width(base, max_width.max(4)),
            Style::default().fg(FG).add_modifier(Modifier::BOLD),
        ));
        let rem = max_width.saturating_sub(base_w + 1);
        if rem >= 4 {
            head.push(Span::styled(
                format!(" {}", truncate_width(&dir_with_slash, rem)),
                Style::default().fg(SUBTLE),
            ));
        }
    } else {
        head.push(Span::styled(
            format!("  {}", truncate_width(raw, max_width.max(4))),
            Style::default().fg(FG).add_modifier(Modifier::BOLD),
        ));
    }
}

fn push_inline_diff_card(
    lines: &mut Vec<Line<'static>>,
    diff: &DiffBlock,
    width: usize,
    expanded: bool,
) {
    if diff.rows.is_empty() {
        return;
    }
    let limit = if expanded { usize::MAX } else { 12 };
    let card_w = width.saturating_sub(4).max(20);
    let inner_rule_w = card_w.saturating_sub(2);
    let lang = lang_from_path(&diff.path);

    // Pre-compute paired Delete/Add intra-line surgical highlight ranges.
    let mut emph_map: Vec<Option<(usize, usize)>> = vec![None; diff.rows.len()];
    let mut i = 0usize;
    while i < diff.rows.len() {
        if matches!(diff.rows[i], DiffRow::Delete(_)) {
            let del_start = i;
            while i < diff.rows.len() && matches!(diff.rows[i], DiffRow::Delete(_)) {
                i += 1;
            }
            let add_start = i;
            while i < diff.rows.len() && matches!(diff.rows[i], DiffRow::Add(_)) {
                i += 1;
            }
            let pairs = (add_start - del_start).min(i - add_start);
            for k in 0..pairs {
                if let (DiffRow::Delete(a), DiffRow::Add(b)) =
                    (&diff.rows[del_start + k], &diff.rows[add_start + k])
                {
                    if let Some((dr, ar)) = compute_intraline_diff(a, b) {
                        emph_map[del_start + k] = Some(dr);
                        emph_map[add_start + k] = Some(ar);
                    }
                }
            }
        } else {
            i += 1;
        }
    }

    // Top subtle border
    lines.push(Line::from(vec![
        Span::raw("    "),
        Span::styled(
            format!("╭{}╮", "─".repeat(inner_rule_w)),
            Style::default().fg(BORDER),
        ),
    ]));

    let gutter_w = 5usize; // `┃` (1) + ` 12 ` (4)
    let code_w = card_w.saturating_sub(gutter_w + 1).max(4);
    for (row_idx, drow) in diff.rows.iter().take(limit).enumerate() {
        let line_no = row_idx + 1;
        let (bar_col, num_col, bg, emph_bg, text, dim_ctx) = match drow {
            DiffRow::Add(t) => (ADD, ADD, DIFF_ADD_BG, DIFF_ADD_EMPH_BG, t.as_str(), false),
            DiffRow::Delete(t) => (
                DELETE,
                DELETE,
                DIFF_DEL_BG,
                DIFF_DEL_EMPH_BG,
                t.as_str(),
                false,
            ),
            DiffRow::Context(t) => (BORDER, SUBTLE, CODE_BG, CODE_BG, t.as_str(), true),
        };
        let mut inner = vec![
            Span::styled("┃", Style::default().fg(bar_col).bg(bg)),
            Span::styled(
                format!("{line_no:>3} "),
                Style::default().fg(num_col).bg(bg),
            ),
            Span::styled(" ", Style::default().bg(bg)),
        ];
        inner.extend(highlight_diff_line_spans(
            lang,
            text,
            bg,
            emph_map[row_idx],
            emph_bg,
            0,
            code_w,
            dim_ctx,
        ));
        let mut full = vec![Span::raw("    ")];
        full.extend(pad_spans(inner, card_w, bg));
        lines.push(Line::from(full));
    }

    if !expanded && diff.rows.len() > limit {
        let more = format!(
            "… 还有 {} 行变更（点击或 Ctrl+O 展开 · Ctrl+G 全屏审阅）",
            diff.rows.len() - limit
        );
        let inner = vec![
            Span::styled("┃", Style::default().fg(BORDER).bg(CODE_BG)),
            Span::styled("     ", Style::default().bg(CODE_BG)),
            Span::styled(
                truncate_width(&more, card_w.saturating_sub(6)),
                Style::default().fg(SUBTLE).bg(CODE_BG),
            ),
        ];
        let mut full = vec![Span::raw("    ")];
        full.extend(pad_spans(inner, card_w, CODE_BG));
        lines.push(Line::from(full));
    }

    lines.push(Line::from(vec![
        Span::raw("    "),
        Span::styled(
            format!("╰{}╯", "─".repeat(inner_rule_w)),
            Style::default().fg(BORDER),
        ),
    ]));
}

fn push_error_callout(lines: &mut Vec<Line<'static>>, raw: &str, width: usize, expanded: bool) {
    let card_w = width.saturating_sub(4).max(20);
    let text_w = card_w.saturating_sub(4).max(8);
    let cap = if expanded { usize::MAX } else { 6 };
    let wrapped = wrap_text(raw, text_w);

    lines.push(Line::from(vec![
        Span::raw("    "),
        Span::styled(
            "ERROR",
            Style::default().fg(ROSE).add_modifier(Modifier::BOLD),
        ),
    ]));
    for row in wrapped.iter().take(cap) {
        let inner = vec![
            Span::styled(
                "┃ ",
                Style::default()
                    .fg(ROSE)
                    .bg(ERROR_CARD_BG)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                row.clone(),
                Style::default().fg(ERROR_CARD_FG).bg(ERROR_CARD_BG),
            ),
        ];
        let mut full = vec![Span::raw("    ")];
        full.extend(pad_spans(inner, card_w, ERROR_CARD_BG));
        lines.push(Line::from(full));
    }
    if !expanded && wrapped.len() > cap {
        let more = format!("… 共 {} 行错误输出（点击或 Ctrl+O 展开）", wrapped.len());
        let inner = vec![
            Span::styled("┃ ", Style::default().fg(ROSE).bg(ERROR_CARD_BG)),
            Span::styled(
                truncate_width(&more, text_w),
                Style::default().fg(SUBTLE).bg(ERROR_CARD_BG),
            ),
        ];
        let mut full = vec![Span::raw("    ")];
        full.extend(pad_spans(inner, card_w, ERROR_CARD_BG));
        lines.push(Line::from(full));
    }
}

pub(super) fn format_duration_short(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let secs = ms / 1000;
        format!("{}m {}s", secs / 60, secs % 60)
    }
}

fn push_compaction(lines: &mut Vec<Line<'static>>, note: &Note, width: usize) {
    let label = " ◆ 中枢后台异步整理完成 ";
    let label_w = UnicodeWidthStr::width(label);
    let side = width.saturating_sub(label_w + 4) / 2;
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled("─".repeat(side), Style::default().fg(BORDER)),
        Span::styled(
            label,
            Style::default().fg(LAVENDER).add_modifier(Modifier::BOLD),
        ),
        Span::styled("─".repeat(side), Style::default().fg(BORDER)),
    ]));
    for row in wrap_text(&note.text, width.saturating_sub(4).max(1)) {
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(row, Style::default().fg(SUBTLE)),
        ]));
    }
}

fn push_meta(lines: &mut Vec<Line<'static>>, note: &Note, width: usize) {
    if note.is_error {
        push_error_callout(lines, &note.text, width, true);
        return;
    }
    for (idx, row) in wrap_text(&note.text, width.saturating_sub(4).max(1))
        .into_iter()
        .enumerate()
    {
        let p = if idx == 0 { "  · " } else { "    " };
        lines.push(Line::from(vec![
            Span::styled(p, Style::default().fg(MUTED)),
            Span::styled(row, Style::default().fg(MUTED)),
        ]));
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

pub(super) fn step_badge(state: StepState, tick: u64) -> (&'static str, Color) {
    match state {
        StepState::Running => (
            SPINNER_FRAMES[(tick / 2) as usize % SPINNER_FRAMES.len()],
            GOLD,
        ),
        StepState::Done => ("✓", ADD),
        StepState::Failed => ("✗", ROSE),
    }
}

pub(super) fn changed_files(notes: &[Note]) -> Vec<(String, usize, usize)> {
    let mut files: Vec<(String, usize, usize)> = Vec::new();
    for n in notes {
        let Some(diff) = &n.diff else {
            continue;
        };
        if let Some(entry) = files.iter_mut().find(|(p, _, _)| p == &diff.path) {
            entry.1 += diff.additions;
            entry.2 += diff.deletions;
        } else {
            files.push((diff.path.clone(), diff.additions, diff.deletions));
        }
    }
    files
}

pub(super) fn build_diff_from_args(name: &str, args: &Value) -> Option<DiffBlock> {
    if name == "apply_patch" {
        let raw = args
            .get("patch")
            .or_else(|| args.get("input"))
            .and_then(Value::as_str)?;
        let mut files: Vec<String> = Vec::new();
        let mut rows: Vec<DiffRow> = Vec::new();
        let mut additions = 0usize;
        let mut deletions = 0usize;
        for line in raw.lines() {
            let trimmed = line.trim_end();
            if let Some(p) = trimmed
                .strip_prefix("*** Add File:")
                .or_else(|| trimmed.strip_prefix("*** Update File:"))
                .or_else(|| trimmed.strip_prefix("*** Delete File:"))
            {
                let p = p.trim();
                if !p.is_empty() {
                    files.push(p.to_owned());
                    if rows.len() < 32 {
                        rows.push(DiffRow::Context(trimmed.to_owned()));
                    }
                }
            } else if trimmed.starts_with("*** ") || trimmed.starts_with("@@") {
                continue;
            } else if let Some(added) = line.strip_prefix('+') {
                additions += 1;
                if rows.len() < 32 {
                    rows.push(DiffRow::Add(added.to_owned()));
                }
            } else if let Some(removed) = line.strip_prefix('-') {
                deletions += 1;
                if rows.len() < 32 {
                    rows.push(DiffRow::Delete(removed.to_owned()));
                }
            }
        }
        let label = match files.len() {
            0 => "apply_patch".to_owned(),
            1 => files[0].clone(),
            n => format!("{} (+{} files)", files[0], n - 1),
        };
        if additions + deletions > 32 {
            rows.push(DiffRow::Context("… (truncated preview)".to_owned()));
        }
        return Some(DiffBlock {
            path: label,
            additions,
            deletions,
            rows,
        });
    }
    let path = args.get("path").and_then(Value::as_str)?.trim().to_owned();
    if path.is_empty() {
        return None;
    }
    match name {
        "edit" => {
            let old = args.get("old_text").and_then(Value::as_str)?;
            let new = args.get("new_text").and_then(Value::as_str)?;
            let mut rows = Vec::new();
            let old_lines: Vec<&str> = old.lines().collect();
            let new_lines: Vec<&str> = new.lines().collect();
            for line in &old_lines {
                rows.push(DiffRow::Delete((*line).to_owned()));
            }
            for line in &new_lines {
                rows.push(DiffRow::Add((*line).to_owned()));
            }
            Some(DiffBlock {
                path,
                additions: new_lines.len(),
                deletions: old_lines.len(),
                rows,
            })
        }
        "write" => {
            let content = args.get("content").and_then(Value::as_str)?;
            let content_lines: Vec<&str> = content.lines().collect();
            let mut rows = Vec::new();
            for line in content_lines.iter().take(24) {
                rows.push(DiffRow::Add((*line).to_owned()));
            }
            if content_lines.len() > 24 {
                rows.push(DiffRow::Context(format!(
                    "… (+{} more lines)",
                    content_lines.len() - 24
                )));
            }
            Some(DiffBlock {
                path,
                additions: content_lines.len(),
                deletions: 0,
                rows,
            })
        }
        _ => None,
    }
}

pub(super) fn compact_tool_args(args: &Value) -> Option<String> {
    if let Some(raw_patch) = args
        .get("patch")
        .or_else(|| args.get("input"))
        .and_then(Value::as_str)
    {
        let files: Vec<&str> = raw_patch
            .lines()
            .filter_map(|l| {
                let t = l.trim_end();
                t.strip_prefix("*** Add File:")
                    .or_else(|| t.strip_prefix("*** Update File:"))
                    .or_else(|| t.strip_prefix("*** Delete File:"))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .collect();
        if !files.is_empty() {
            let preview = files.iter().take(3).copied().collect::<Vec<_>>().join(", ");
            return Some(if files.len() > 3 {
                format!("{} files: {preview} +{}", files.len(), files.len() - 3)
            } else {
                format!("{} file(s): {preview}", files.len())
            });
        }
    }
    if let Some(p) = args.get("path").and_then(Value::as_str) {
        return Some(p.to_owned());
    }
    if let Some(cmd) = args.get("command").and_then(Value::as_str) {
        return Some(cmd.lines().next().unwrap_or(cmd).chars().take(72).collect());
    }
    if let Some(cap) = args.get("capability").and_then(Value::as_str) {
        if let Some(goal) = args.get("goal").and_then(Value::as_str) {
            return Some(format!(
                "{cap}: {}",
                goal.chars().take(54).collect::<String>()
            ));
        }
        return Some(cap.to_owned());
    }
    if let Some(action) = args.get("action").and_then(Value::as_str) {
        return Some(action.to_owned());
    }
    if let Some(q) = args.get("query").and_then(Value::as_str) {
        return Some(q.chars().take(64).collect());
    }
    None
}

pub(super) fn format_tool_output(raw: &str, ok: bool) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if !ok {
            if let Some(err) = v.get("error").and_then(Value::as_str) {
                return Some(err.to_owned());
            }
        }
        if let Some(stdout) = v.get("stdout").and_then(Value::as_str) {
            let s = stdout.trim();
            if !s.is_empty() {
                return Some(s.to_owned());
            }
        }
        if let Some(summary) = v.get("summary").and_then(Value::as_str) {
            return Some(summary.to_owned());
        }
        if let Some(content) = v.get("content").and_then(Value::as_str) {
            let first_lines: Vec<&str> = content.lines().take(12).collect();
            return Some(first_lines.join("\n"));
        }
    }
    Some(trimmed.chars().take(600).collect())
}

pub(super) fn fmt_k(n: usize) -> String {
    if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

pub(super) fn line_width(spans: &[Span<'_>]) -> usize {
    Line::from(spans.to_vec()).width()
}

pub(super) fn now_hhmm() -> String {
    Local::now().format("%H:%M").to_string()
}

pub(super) fn now_hhmmss() -> String {
    Local::now().format("%H:%M:%S").to_string()
}
