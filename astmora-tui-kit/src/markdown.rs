//! Markdown for the terminal: inline emphasis, CJK aware wrapping, and blocks.
//!
//! The agent writes plain Markdown. The screen shows what the writer meant, so
//! `**bold**` is bold rather than two stars, a wrapped list keeps one marker,
//! and Chinese punctuation never lands at the head of a line.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;
use unicode_width::UnicodeWidthStr;

use crate::highlight::highlight_code_rows;
use crate::theme::*;

/// How one stretch of text is emphasised.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Emphasis {
    Plain,
    Bold,
    Italic,
    Strike,
}

/// One stretch of text that shares a single style.
#[derive(Clone)]
pub struct Run {
    pub text: String,
    pub emphasis: Emphasis,
    pub code: bool,
    pub link: Option<String>,
}

impl Run {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            emphasis: Emphasis::Plain,
            code: false,
            link: None,
        }
    }
}

/// Split `text` into plain, bold, italic, struck, code and link runs.
pub fn parse_inline(text: &str) -> Vec<Run> {
    let chars: Vec<char> = text.chars().collect();
    let mut runs: Vec<Run> = Vec::new();
    let mut plain = String::new();
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '\\' if index + 1 < chars.len() => {
                plain.push(chars[index + 1]);
                index += 2;
            }
            '`' => match closing_backtick(&chars, index + 1) {
                Some(end) => {
                    flush(&mut runs, &mut plain);
                    runs.push(Run {
                        text: chars[index + 1..end].iter().collect(),
                        emphasis: Emphasis::Plain,
                        code: true,
                        link: None,
                    });
                    index = end + 1;
                }
                None => {
                    plain.push(chars[index]);
                    index += 1;
                }
            },
            '[' => match parse_link(&chars, index) {
                Some((label, url, next)) => {
                    flush(&mut runs, &mut plain);
                    runs.push(Run {
                        text: label,
                        emphasis: Emphasis::Plain,
                        code: false,
                        link: Some(url),
                    });
                    index = next;
                }
                None => {
                    plain.push(chars[index]);
                    index += 1;
                }
            },
            '*' => {
                let strong = chars.get(index + 1) == Some(&'*');
                let marker = if strong { 2 } else { 1 };
                match closing_star(&chars, index + marker, marker, strong) {
                    Some(end) => {
                        flush(&mut runs, &mut plain);
                        runs.push(Run {
                            text: chars[index + marker..end].iter().collect(),
                            emphasis: if strong {
                                Emphasis::Bold
                            } else {
                                Emphasis::Italic
                            },
                            code: false,
                            link: None,
                        });
                        index = end + marker;
                    }
                    None => {
                        plain.push(chars[index]);
                        index += 1;
                    }
                }
            }
            '~' if chars.get(index + 1) == Some(&'~') => {
                match closing_marker(&chars, index + 2, 2, '~', true) {
                    Some(end) => {
                        flush(&mut runs, &mut plain);
                        runs.push(Run {
                            text: chars[index + 2..end].iter().collect(),
                            emphasis: Emphasis::Strike,
                            code: false,
                            link: None,
                        });
                        index = end + 2;
                    }
                    None => {
                        plain.push(chars[index]);
                        index += 1;
                    }
                }
            }
            '_' if word_edge(&chars, index) => match closing_underscore(&chars, index + 1) {
                Some(end) => {
                    flush(&mut runs, &mut plain);
                    runs.push(Run {
                        text: chars[index + 1..end].iter().collect(),
                        emphasis: Emphasis::Italic,
                        code: false,
                        link: None,
                    });
                    index = end + 1;
                }
                None => {
                    plain.push(chars[index]);
                    index += 1;
                }
            },
            other => {
                plain.push(other);
                index += 1;
            }
        }
    }
    flush(&mut runs, &mut plain);
    runs
}

/// A whole line wrapped in `**…**` keeps one style for everything inside.
fn split_whole_line(text: &str) -> Option<(&str, Style)> {
    for (marker, emphasis) in [
        ("***", &[Emphasis::Bold, Emphasis::Italic][..]),
        ("**", &[Emphasis::Bold][..]),
        ("__", &[Emphasis::Bold][..]),
        ("*", &[Emphasis::Italic][..]),
        ("_", &[Emphasis::Italic][..]),
    ] {
        if text.len() <= marker.len() * 2 {
            continue;
        }
        if !text.starts_with(marker) || !text.ends_with(marker) {
            continue;
        }
        let inner = &text[marker.len()..text.len() - marker.len()];
        if inner.trim().is_empty() || inner.contains(marker) {
            continue;
        }
        let mut style = Style::default();
        for item in emphasis {
            style = style.add_modifier(modifier_of(*item));
        }
        return Some((inner, style));
    }
    None
}

/// Paint one Markdown body into `lines`.
///
/// `width` is the whole column the body may use, indent included.
pub fn render_body(lines: &mut Vec<Line<'static>>, text: &str, width: usize) {
    let raw: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < raw.len() {
        let source = raw[i];
        let trimmed = source.trim();

        if trimmed.starts_with("```") {
            let language = trimmed.trim_start_matches('`').trim();
            let mut j = i + 1;
            while j < raw.len() && !raw[j].trim().starts_with("```") {
                j += 1;
            }
            let code_body = raw[i + 1..j].join("\n");
            render_code_block(lines, language, &code_body, width);
            i = if j < raw.len() { j + 1 } else { j };
            continue;
        }

        if is_table_row(trimmed) && i + 1 < raw.len() && is_table_separator(raw[i + 1].trim()) {
            let header = split_table_cells(trimmed);
            let mut body_rows = Vec::new();
            let mut k = i + 2;
            while k < raw.len() {
                let candidate = raw[k].trim();
                if candidate.is_empty() || !is_table_row(candidate) || is_table_separator(candidate)
                {
                    break;
                }
                body_rows.push(split_table_cells(candidate));
                k += 1;
            }
            render_table(lines, &header, &body_rows, width);
            i = k;
            continue;
        }

        if trimmed.is_empty() {
            lines.push(Line::raw(""));
            i += 1;
            continue;
        }

        if is_rule(trimmed) {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    "─".repeat(width.saturating_sub(4).max(1)),
                    Style::default().fg(BORDER),
                ),
            ]));
            i += 1;
            continue;
        }

        let leading_spaces = source.chars().take_while(|ch| *ch == ' ').count();
        let nest = (leading_spaces / 2).min(4) * 2;
        let (content, extra) = match split_whole_line(trimmed) {
            Some((inner, style)) => (inner, style),
            None => (trimmed, Style::default()),
        };

        if let Some((level, body)) = heading_level_and_body(content) {
            render_heading(lines, level, body, width, extra);
            i += 1;
            continue;
        }

        if let Some(body) = quote_body(content) {
            for row in wrap_runs(&parse_inline(body), width.saturating_sub(4).max(1)) {
                lines.push(quote_line(&row, extra));
            }
            i += 1;
            continue;
        }

        if let Some((done, body)) = task_body(content) {
            let (marker, marker_style) = if done {
                ("✔ ", Style::default().fg(ADD).add_modifier(Modifier::BOLD))
            } else {
                ("☐ ", Style::default().fg(MUTED))
            };
            render_item(lines, body, marker, marker_style, nest, width, extra);
            i += 1;
            continue;
        }

        if let Some(body) = bullet_body(content) {
            render_item(
                lines,
                body,
                "• ",
                Style::default().fg(PROMPT),
                nest,
                width,
                extra,
            );
            i += 1;
            continue;
        }

        if let Some((number, body)) = ordered_item(content) {
            render_item(
                lines,
                body,
                &format!("{number}. "),
                Style::default().fg(PROMPT),
                nest,
                width,
                extra,
            );
            i += 1;
            continue;
        }

        for row in wrap_runs(&parse_inline(content), width.saturating_sub(2).max(1)) {
            lines.push(row_line(&row, "  ", Style::default().fg(FG), extra));
        }
        i += 1;
    }
}

fn render_code_block(lines: &mut Vec<Line<'static>>, lang: &str, code: &str, width: usize) {
    let block_w = width.saturating_sub(2).max(6);
    let inner_w = block_w.saturating_sub(3).max(1);
    let title = if lang.is_empty() { "code" } else { lang };
    let title_w = UnicodeWidthStr::width(title);
    let rule_len = block_w.saturating_sub(4 + title_w);
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled("╭─ ", Style::default().fg(BORDER)),
        Span::styled(
            title.to_owned(),
            Style::default().fg(PINK).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" {}", "─".repeat(rule_len)),
            Style::default().fg(BORDER),
        ),
    ]));

    let rows = highlight_code_rows(lang, code, inner_w);
    for row in rows {
        let mut inner = vec![Span::styled("│ ", Style::default().fg(BORDER).bg(CODE_BG))];
        inner.extend(row);
        let mut line_spans = vec![Span::raw("  ")];
        line_spans.extend(pad_spans(inner, block_w, CODE_BG));
        lines.push(Line::from(line_spans));
    }

    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(
            format!("╰{}", "─".repeat(block_w.saturating_sub(1))),
            Style::default().fg(BORDER),
        ),
    ]));
}

fn render_heading(
    lines: &mut Vec<Line<'static>>,
    level: usize,
    body: &str,
    width: usize,
    extra: Style,
) {
    let (prefix, prefix_style, text_style) = match level {
        1 => (
            "◆ ",
            Style::default().fg(PINK).add_modifier(Modifier::BOLD),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ),
        2 => (
            "◇ ",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ),
        _ => (
            "▍ ",
            Style::default().fg(TOOL).add_modifier(Modifier::BOLD),
            Style::default().fg(FG).add_modifier(Modifier::BOLD),
        ),
    };
    let prefix_w = UnicodeWidthStr::width(prefix);
    let rows = wrap_runs(
        &parse_inline(body),
        width.saturating_sub(2 + prefix_w).max(1),
    );
    let cont_indent = " ".repeat(2 + prefix_w);
    for (idx, row) in rows.iter().enumerate() {
        if idx == 0 {
            let mut spans = vec![
                Span::raw("  "),
                Span::styled(prefix.to_owned(), prefix_style),
            ];
            spans.extend(row_spans(row, text_style, extra));
            lines.push(Line::from(spans));
        } else {
            let mut spans = vec![Span::raw(cont_indent.clone())];
            spans.extend(row_spans(row, text_style, extra));
            lines.push(Line::from(spans));
        }
    }
}

/// One list item: the marker on the first row, a matching indent after it.
fn render_item(
    lines: &mut Vec<Line<'static>>,
    body: &str,
    marker: &str,
    marker_style: Style,
    nest: usize,
    width: usize,
    extra: Style,
) {
    let lead = " ".repeat(2 + nest);
    let marker_width = UnicodeWidthStr::width(marker);
    let indent = " ".repeat(2 + nest + marker_width);
    let rows = wrap_runs(
        &parse_inline(body),
        width.saturating_sub(2 + nest + marker_width).max(1),
    );
    for (index, row) in rows.iter().enumerate() {
        if index == 0 {
            let mut spans = vec![
                Span::raw(lead.clone()),
                Span::styled(marker.to_owned(), marker_style),
            ];
            spans.extend(row_spans(row, Style::default().fg(FG), extra));
            lines.push(Line::from(spans));
        } else {
            let mut spans = vec![Span::raw(indent.clone())];
            spans.extend(row_spans(row, Style::default().fg(FG), extra));
            lines.push(Line::from(spans));
        }
    }
}

fn is_table_row(trimmed: &str) -> bool {
    trimmed.contains('|') && !split_table_cells(trimmed).is_empty()
}

fn is_table_separator(trimmed: &str) -> bool {
    if !trimmed.contains('-') || !trimmed.contains('|') {
        return false;
    }
    let cells = split_table_cells(trimmed);
    !cells.is_empty()
        && cells.iter().all(|cell| {
            let clean = cell.trim();
            !clean.is_empty()
                && clean.contains('-')
                && clean.chars().all(|ch| ch == '-' || ch == ':')
        })
}

fn split_table_cells(trimmed: &str) -> Vec<String> {
    let inner = trimmed
        .strip_prefix('|')
        .unwrap_or(trimmed)
        .strip_suffix('|')
        .unwrap_or(trimmed.strip_prefix('|').unwrap_or(trimmed));
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    for ch in inner.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '|' {
            cells.push(std::mem::take(&mut current).trim().to_owned());
        } else {
            current.push(ch);
        }
    }
    cells.push(current.trim().to_owned());
    cells
}

fn render_table(
    lines: &mut Vec<Line<'static>>,
    header: &[String],
    body_rows: &[Vec<String>],
    width: usize,
) {
    let cols = header
        .len()
        .max(body_rows.iter().map(Vec::len).max().unwrap_or(0));
    if cols == 0 {
        return;
    }
    let avail = width.saturating_sub(2);
    if avail < cols * 4 + 3 {
        // Ultra-narrow fallback: render rows inline separated by ` · `.
        let all_rows = std::iter::once(header).chain(body_rows.iter().map(Vec::as_slice));
        for row in all_rows {
            let joined = row.join(" · ");
            for wrapped in wrap_runs(&parse_inline(&joined), avail.max(1)) {
                lines.push(row_line(
                    &wrapped,
                    "  ",
                    Style::default().fg(FG),
                    Style::default(),
                ));
            }
        }
        return;
    }

    let mut widths = vec![3usize; cols];
    for row in std::iter::once(header).chain(body_rows.iter().map(Vec::as_slice)) {
        for (c, cell) in row.iter().enumerate() {
            let text = runs_text(&parse_inline(cell));
            widths[c] = widths[c].max(UnicodeWidthStr::width(text.as_str()));
        }
    }
    let max_content = avail.saturating_sub(3 * cols + 1);
    while widths.iter().sum::<usize>() > max_content {
        let Some((idx, _)) = widths
            .iter()
            .enumerate()
            .filter(|(_, w)| **w > 3)
            .max_by_key(|(_, w)| **w)
        else {
            break;
        };
        widths[idx] -= 1;
    }

    lines.push(table_border(&widths, "╭", "┬", "╮"));
    render_table_row(
        lines,
        header,
        &widths,
        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
    );
    lines.push(table_border(&widths, "├", "┼", "┤"));
    for row in body_rows {
        render_table_row(lines, row, &widths, Style::default().fg(FG));
    }
    lines.push(table_border(&widths, "╰", "┴", "╯"));
}

fn table_border(widths: &[usize], left: &str, mid: &str, right: &str) -> Line<'static> {
    let mut text = String::from(left);
    for (idx, w) in widths.iter().enumerate() {
        text.push_str(&"─".repeat(w + 2));
        text.push_str(if idx + 1 == widths.len() { right } else { mid });
    }
    Line::from(vec![
        Span::raw("  "),
        Span::styled(text, Style::default().fg(BORDER)),
    ])
}

fn render_table_row(
    lines: &mut Vec<Line<'static>>,
    row: &[String],
    widths: &[usize],
    text_style: Style,
) {
    let mut wrapped_cells: Vec<Vec<Vec<Run>>> = Vec::with_capacity(widths.len());
    for (idx, col_w) in widths.iter().enumerate() {
        let cell = row.get(idx).map(String::as_str).unwrap_or("");
        let runs = parse_inline(cell);
        let natural_w = UnicodeWidthStr::width(runs_text(&runs).as_str());
        let wrapped = if natural_w <= *col_w {
            vec![runs]
        } else {
            wrap_runs(&runs, *col_w)
        };
        wrapped_cells.push(wrapped);
    }
    let row_height = wrapped_cells.iter().map(Vec::len).max().unwrap_or(1).max(1);
    for r in 0..row_height {
        let mut spans = vec![
            Span::raw("  "),
            Span::styled("│ ", Style::default().fg(BORDER)),
        ];
        for (c, col_w) in widths.iter().enumerate() {
            let cell_runs = wrapped_cells[c].get(r).map(Vec::as_slice).unwrap_or(&[]);
            let cell_spans = row_spans(cell_runs, text_style, Style::default());
            let used: usize = cell_spans
                .iter()
                .map(|span| UnicodeWidthStr::width(span.content.as_ref()))
                .sum();
            spans.extend(cell_spans);
            if *col_w > used {
                spans.push(Span::raw(" ".repeat(*col_w - used)));
            }
            let sep = if c + 1 == widths.len() {
                " │"
            } else {
                " │ "
            };
            spans.push(Span::styled(sep, Style::default().fg(BORDER)));
        }
        lines.push(Line::from(spans));
    }
}

/// Wrap plain text into rows that never start a line with closing punctuation.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![text.to_owned()];
    }
    let mut rows = Vec::new();
    for paragraph in text.split('\n') {
        for row in wrap_runs(&[Run::plain(paragraph)], width) {
            rows.push(runs_text(&row));
        }
    }
    if rows.is_empty() {
        rows.push(String::new());
    }
    rows
}

/// Wrap styled runs into rows, keeping Chinese punctuation off the line edges.
pub fn wrap_runs(runs: &[Run], width: usize) -> Vec<Vec<Run>> {
    if width == 0 {
        return vec![runs.to_vec()];
    }
    // Chinese closing marks hang past the edge, so they need room of their own.
    let allowance = if runs.iter().any(|run| run.text.chars().any(hangs_a_line)) {
        2
    } else {
        0
    };
    let limit = width.saturating_sub(allowance).max(1);
    let atoms = to_atoms(runs);
    let mut rows: Vec<Vec<Atom>> = Vec::new();
    let mut current: Vec<Atom> = Vec::new();
    let mut cols = 0usize;
    let mut hung = false;
    for atom in atoms {
        let size = UnicodeWidthStr::width(atom.text.as_str());
        if atom.kind == Kind::Space {
            if current.is_empty() {
                continue;
            }
            if cols + size > limit {
                rows.push(std::mem::take(&mut current));
                cols = 0;
                hung = false;
                continue;
            }
            cols += size;
            current.push(atom);
            continue;
        }
        if size > limit {
            // The piece is wider than a whole line, so it has to be cut.
            if !current.is_empty() {
                rows.push(std::mem::take(&mut current));
                cols = 0;
                hung = false;
            }
            let pieces = split_atom(&atom, limit);
            let last = pieces.len().saturating_sub(1);
            for (index, piece) in pieces.into_iter().enumerate() {
                if index == last {
                    cols = UnicodeWidthStr::width(piece.text.as_str());
                    current.push(piece);
                } else {
                    current.push(piece);
                    rows.push(std::mem::take(&mut current));
                    cols = 0;
                }
            }
            continue;
        }
        if !current.is_empty() && cols + size > limit {
            let ch = atom.text.chars().next().unwrap_or(' ');
            let closes = closes_a_line(ch);
            let hangs = hangs_a_line(ch);
            if hangs && !hung && size >= 2 {
                // The punctuation hangs at the end of this line.
                cols += size;
                current.push(atom);
                hung = true;
                continue;
            }
            let mut moved = None;
            if closes {
                // Narrow punctuation cannot hang, so the last letter moves down.
                moved = take_last_char(&mut current);
            } else if let Some(last) = current.last() {
                if opens_a_line(last) {
                    moved = take_last_char(&mut current);
                }
            }
            rows.push(std::mem::take(&mut current));
            cols = 0;
            hung = false;
            if let Some(moved) = moved {
                cols = UnicodeWidthStr::width(moved.text.as_str());
                current.push(moved);
            }
            cols += size;
            current.push(atom);
            continue;
        }
        cols += size;
        current.push(atom);
    }
    if !current.is_empty() {
        rows.push(current);
    }
    if rows.is_empty() {
        rows.push(Vec::new());
    }
    rows.into_iter().map(atoms_to_runs).collect()
}

/// One piece of text that wraps on its own terms.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Space,
    Word,
    Wide,
}

#[derive(Clone)]
struct Atom {
    text: String,
    emphasis: Emphasis,
    code: bool,
    link: Option<String>,
    kind: Kind,
}

fn to_atoms(runs: &[Run]) -> Vec<Atom> {
    let mut atoms: Vec<Atom> = Vec::new();
    for run in runs {
        if run.code {
            atoms.push(Atom {
                text: run.text.clone(),
                emphasis: run.emphasis,
                code: true,
                link: run.link.clone(),
                kind: Kind::Word,
            });
            continue;
        }
        let mut buffer = String::new();
        let mut kind: Option<Kind> = None;
        for ch in run.text.chars() {
            let next = classify(ch);
            if next == Kind::Wide {
                // A wide character stands on its own, so the line may break there.
                if let Some(previous) = kind {
                    if !buffer.is_empty() {
                        atoms.push(Atom {
                            text: std::mem::take(&mut buffer),
                            emphasis: run.emphasis,
                            code: false,
                            link: run.link.clone(),
                            kind: previous,
                        });
                    }
                }
                kind = None;
                atoms.push(Atom {
                    text: ch.to_string(),
                    emphasis: run.emphasis,
                    code: false,
                    link: run.link.clone(),
                    kind: Kind::Wide,
                });
                continue;
            }
            if kind != Some(next) {
                if let Some(previous) = kind {
                    if !buffer.is_empty() {
                        atoms.push(Atom {
                            text: std::mem::take(&mut buffer),
                            emphasis: run.emphasis,
                            code: false,
                            link: run.link.clone(),
                            kind: previous,
                        });
                    }
                }
                kind = Some(next);
            }
            buffer.push(ch);
        }
        if let Some(previous) = kind {
            if !buffer.is_empty() {
                atoms.push(Atom {
                    text: buffer,
                    emphasis: run.emphasis,
                    code: false,
                    link: run.link.clone(),
                    kind: previous,
                });
            }
        }
    }
    atoms
}

fn atoms_to_runs(mut atoms: Vec<Atom>) -> Vec<Run> {
    // A space never survives at the end of a line.
    while atoms.last().is_some_and(|atom| atom.kind == Kind::Space) {
        atoms.pop();
    }
    let mut runs: Vec<Run> = Vec::new();
    for atom in atoms {
        match runs.last_mut() {
            Some(last)
                if last.emphasis == atom.emphasis
                    && last.code == atom.code
                    && last.link == atom.link =>
            {
                last.text.push_str(&atom.text);
            }
            _ => runs.push(Run {
                text: atom.text,
                emphasis: atom.emphasis,
                code: atom.code,
                link: atom.link,
            }),
        }
    }
    runs
}

fn classify(ch: char) -> Kind {
    if ch.is_whitespace() {
        Kind::Space
    } else if is_wide_char(ch) {
        Kind::Wide
    } else {
        Kind::Word
    }
}

fn is_wide_char(ch: char) -> bool {
    UnicodeWidthChar::width(ch).unwrap_or(1) >= 2
}

/// Take the first character off the row as its own piece.
fn take_last_char(row: &mut Vec<Atom>) -> Option<Atom> {
    let atom = row.last_mut()?;
    let mut chars: Vec<char> = atom.text.chars().collect();
    let ch = chars.pop()?;
    let moved = Atom {
        text: ch.to_string(),
        emphasis: atom.emphasis,
        code: atom.code,
        link: atom.link.clone(),
        kind: atom.kind,
    };
    if chars.is_empty() {
        row.pop();
    } else {
        atom.text = chars.into_iter().collect();
    }
    Some(moved)
}

/// Cut a piece that is wider than a whole line into pieces that fit.
fn split_atom(atom: &Atom, limit: usize) -> Vec<Atom> {
    let mut pieces: Vec<Atom> = Vec::new();
    let mut buffer = String::new();
    let mut cols = 0usize;
    for ch in atom.text.chars() {
        let size = UnicodeWidthChar::width(ch).unwrap_or(1);
        if cols + size > limit && !buffer.is_empty() {
            pieces.push(Atom {
                text: std::mem::take(&mut buffer),
                emphasis: atom.emphasis,
                code: atom.code,
                link: atom.link.clone(),
                kind: atom.kind,
            });
            cols = 0;
        }
        buffer.push(ch);
        cols += size;
    }
    if !buffer.is_empty() {
        pieces.push(Atom {
            text: buffer,
            emphasis: atom.emphasis,
            code: atom.code,
            link: atom.link.clone(),
            kind: atom.kind,
        });
    }
    if pieces.is_empty() {
        pieces.push(atom.clone());
    }
    pieces
}

/// Whether a line may not start with this character.
fn closes_a_line(ch: char) -> bool {
    "，。、；：！？）〕］｝〉》」』】…‥·・ー～％‰’”,.;:!?)]}".contains(ch)
}

/// Whether this character may hang past the right edge of a line.
fn hangs_a_line(ch: char) -> bool {
    closes_a_line(ch) && is_wide_char(ch)
}

/// Whether a line may not end with this character.
fn opens_a_line(atom: &Atom) -> bool {
    let Some(ch) = atom.text.chars().next_back() else {
        return false;
    };
    "（〔［｛〈《「『【‘“([{".contains(ch)
}

fn modifier_of(emphasis: Emphasis) -> Modifier {
    match emphasis {
        Emphasis::Plain => Modifier::empty(),
        Emphasis::Bold => Modifier::BOLD,
        Emphasis::Italic => Modifier::ITALIC,
        Emphasis::Strike => Modifier::CROSSED_OUT,
    }
}

/// Later styles win on colour, modifiers always add up.
fn merge(base: Style, extra: Style) -> Style {
    let mut style = extra;
    if style.fg.is_none() {
        style.fg = base.fg;
    }
    if style.bg.is_none() {
        style.bg = base.bg;
    }
    style.add_modifier(base.add_modifier)
}

fn run_style(run: &Run, base: Style, extra: Style) -> Style {
    let mut style = merge(base, extra);
    if run.code {
        style = style.fg(TOOL).bg(CODE_BG);
    } else if run.link.is_some() {
        style = style.fg(TOOL).add_modifier(Modifier::UNDERLINED);
    }
    style.add_modifier(modifier_of(run.emphasis))
}

fn row_spans(runs: &[Run], base: Style, extra: Style) -> Vec<Span<'static>> {
    runs.iter()
        .map(|run| Span::styled(run.text.clone(), run_style(run, base, extra)))
        .collect()
}

fn row_line(runs: &[Run], indent: &str, base: Style, extra: Style) -> Line<'static> {
    let mut spans = vec![Span::raw(indent.to_owned())];
    spans.extend(row_spans(runs, base, extra));
    Line::from(spans)
}

fn quote_line(runs: &[Run], extra: Style) -> Line<'static> {
    let mut spans = vec![
        Span::raw("  "),
        Span::styled("┃ ", Style::default().fg(ACCENT)),
    ];
    spans.extend(row_spans(
        runs,
        Style::default().fg(MUTED).add_modifier(Modifier::ITALIC),
        extra,
    ));
    Line::from(spans)
}

fn parse_link(chars: &[char], start: usize) -> Option<(String, String, usize)> {
    let close_bracket = (start + 1..chars.len()).find(|&i| chars[i] == ']' || chars[i] == '\n')?;
    if chars[close_bracket] != ']' || close_bracket == start + 1 {
        return None;
    }
    if chars.get(close_bracket + 1) != Some(&'(') {
        return None;
    }
    let url_start = close_bracket + 2;
    let close_paren = (url_start..chars.len()).find(|&i| chars[i] == ')' || chars[i] == '\n')?;
    if chars[close_paren] != ')' || close_paren == url_start {
        return None;
    }
    let url: String = chars[url_start..close_paren].iter().collect();
    if url.chars().any(char::is_whitespace) {
        return None;
    }
    let label: String = chars[start + 1..close_bracket].iter().collect();
    if label.trim().is_empty() {
        return None;
    }
    Some((label, url, close_paren + 1))
}

fn runs_text(runs: &[Run]) -> String {
    runs.iter().map(|run| run.text.as_str()).collect()
}

fn flush(runs: &mut Vec<Run>, plain: &mut String) {
    if !plain.is_empty() {
        runs.push(Run::plain(std::mem::take(plain)));
    }
}

fn closing_backtick(chars: &[char], from: usize) -> Option<usize> {
    (from..chars.len()).find(|index| chars[*index] == '`')
}

fn closing_star(chars: &[char], from: usize, marker: usize, strong: bool) -> Option<usize> {
    closing_marker(chars, from, marker, '*', strong)
}

/// Find the marker that closes an emphasised stretch.
fn closing_marker(
    chars: &[char],
    from: usize,
    marker: usize,
    symbol: char,
    strong: bool,
) -> Option<usize> {
    if from >= chars.len() || chars[from].is_whitespace() {
        return None;
    }
    let mut index = from;
    while index < chars.len() {
        let matches =
            chars[index] == symbol && (marker == 1 || chars.get(index + 1) == Some(&symbol));
        if matches && index > from && !chars[index - 1].is_whitespace() {
            let after = chars.get(index + marker);
            let after_ok = match after {
                None => true,
                Some(ch) => strong || !ch.is_ascii_alphanumeric(),
            };
            if after_ok {
                return Some(index);
            }
        }
        index += 1;
    }
    None
}

fn word_edge(chars: &[char], index: usize) -> bool {
    if index > 0 {
        let previous = chars[index - 1];
        if previous.is_alphanumeric() || previous == '_' {
            return false;
        }
    }
    match chars.get(index + 1) {
        Some(next) => !next.is_whitespace(),
        None => false,
    }
}

fn closing_underscore(chars: &[char], from: usize) -> Option<usize> {
    if from >= chars.len() || chars[from].is_whitespace() {
        return None;
    }
    let mut index = from;
    while index < chars.len() {
        if chars[index] == '_' && index > from && !chars[index - 1].is_whitespace() {
            let after = chars.get(index + 1);
            let after_ok = match after {
                None => true,
                Some(ch) => !ch.is_ascii_alphanumeric() && *ch != '_',
            };
            if after_ok {
                return Some(index);
            }
        }
        index += 1;
    }
    None
}

fn is_rule(text: &str) -> bool {
    let marks: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    marks.len() >= 3
        && (marks.chars().all(|ch| ch == '-')
            || marks.chars().all(|ch| ch == '*')
            || marks.chars().all(|ch| ch == '_')
            || marks.chars().all(|ch| ch == '='))
}

fn heading_level_and_body(text: &str) -> Option<(usize, &str)> {
    let level = text.chars().take_while(|ch| *ch == '#').count();
    if level == 0 || level > 5 {
        return None;
    }
    let rest = &text[level..];
    if !rest.starts_with(' ') {
        return None;
    }
    Some((level, rest.trim()))
}

fn quote_body(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('>')?;
    Some(rest.trim_start())
}

fn task_body(text: &str) -> Option<(bool, &str)> {
    for prefix in ["- [x] ", "- [X] ", "* [x] ", "* [X] "] {
        if let Some(body) = text.strip_prefix(prefix) {
            return Some((true, body.trim_end()));
        }
    }
    for prefix in ["- [ ] ", "* [ ] "] {
        if let Some(body) = text.strip_prefix(prefix) {
            return Some((false, body.trim_end()));
        }
    }
    None
}

fn bullet_body(text: &str) -> Option<&str> {
    for prefix in ["- ", "* ", "+ "] {
        if let Some(body) = text.strip_prefix(prefix) {
            return Some(body.trim_end());
        }
    }
    None
}

fn ordered_item(text: &str) -> Option<(&str, &str)> {
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits > 3 {
        return None;
    }
    let rest = &text[digits..];
    if !rest.starts_with(". ") && !rest.starts_with(") ") {
        return None;
    }
    Some((&text[..digits], rest[2..].trim_end()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(text: &str, width: usize) -> Vec<String> {
        let mut lines = Vec::new();
        render_body(&mut lines, text, width);
        lines.iter().map(|line| line.to_string()).collect()
    }

    #[test]
    fn bold_stars_become_a_style() {
        let runs = parse_inline("用**粗体**和*斜体*还有~~删掉~~");
        let styles: Vec<(String, Emphasis)> = runs
            .iter()
            .map(|run| (run.text.clone(), run.emphasis))
            .collect();
        assert_eq!(
            styles,
            vec![
                ("用".to_owned(), Emphasis::Plain),
                ("粗体".to_owned(), Emphasis::Bold),
                ("和".to_owned(), Emphasis::Plain),
                ("斜体".to_owned(), Emphasis::Italic),
                ("还有".to_owned(), Emphasis::Plain),
                ("删掉".to_owned(), Emphasis::Strike),
            ]
        );
    }

    #[test]
    fn a_star_that_never_closes_stays_a_star() {
        let runs = parse_inline("2*3 是算式");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].text, "2*3 是算式");
    }

    #[test]
    fn an_escaped_star_stays_a_star() {
        let runs = parse_inline("字面 \\*星号\\*");
        assert_eq!(runs[0].text, "字面 *星号*");
    }

    #[test]
    fn an_underscore_inside_a_word_stays_a_word() {
        let runs = parse_inline("snake_case_name");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].text, "snake_case_name");
    }

    #[test]
    fn a_wrapped_list_item_keeps_one_marker() {
        let rows = body(
            "- ui.snapshot—那也只是拍下那一刻屏幕上有什么控件和文字，不是盯着你",
            40,
        );
        assert!(rows.len() > 1, "{rows:?}");
        assert!(rows[0].starts_with("  • "), "{rows:?}");
        for row in &rows[1..] {
            assert!(row.starts_with("    "), "{rows:?}");
            assert!(!row.contains('•'), "{rows:?}");
        }
    }

    #[test]
    fn a_wrapped_numbered_item_keeps_one_number() {
        let rows = body(
            "3. 手机屏幕快照需要你开无障碍才有效，而且只是某一刻屏幕上有什么文字和按钮",
            30,
        );
        assert!(rows.len() > 1, "{rows:?}");
        assert!(rows[0].starts_with("  3. "), "{rows:?}");
        for row in &rows[1..] {
            assert!(row.starts_with("    "), "{rows:?}");
            assert!(!row.contains("3. "), "{rows:?}");
        }
    }

    #[test]
    fn a_bold_numbered_line_still_reads_as_a_list() {
        let rows = body("**1. 如果你是问\"能不能看到\"**", 60);
        assert_eq!(rows, vec!["  1. 如果你是问\"能不能看到\"".to_owned()]);
    }

    #[test]
    fn a_bold_line_keeps_its_weight() {
        let mut lines = Vec::new();
        render_body(&mut lines, "**重点**", 40);
        assert!(
            lines[0]
                .spans
                .iter()
                .any(|span| span.style.add_modifier.contains(Modifier::BOLD)),
            "{:?}",
            lines[0]
        );
    }

    #[test]
    fn chinese_punctuation_never_starts_a_line() {
        let rows = body("第一行内容，操作，跳出去。它看到的是文件，不是人。", 20);
        for row in &rows {
            let first = row.trim_start().chars().next().unwrap_or(' ');
            assert!(!"，。、；：！？）】》」』".contains(first), "{rows:?}");
        }
    }

    #[test]
    fn a_closing_mark_hangs_at_the_line_end() {
        let rows = wrap_text(
            "工作区是 /home/alex，读写、列目录都只能在这个根里用相对路径操作。",
            24,
        );
        for row in rows.iter().skip(1) {
            assert!(!row.starts_with('，'), "{rows:?}");
        }
    }

    #[test]
    fn inline_code_keeps_its_own_colour() {
        let mut lines = Vec::new();
        render_body(&mut lines, "运行 `cargo test`。", 40);
        assert!(
            lines[0].spans.iter().any(|span| span.style.fg == Some(TOOL)
                && span.style.bg == Some(CODE_BG)
                && span.content == "cargo test"),
            "{:?}",
            lines[0]
        );
    }

    #[test]
    fn a_quote_and_a_rule_get_their_own_shape() {
        let rows = body("> 引用一句话\n\n---\n\n正文", 40);
        assert!(rows[0].starts_with("  ┃ "), "{rows:?}");
        assert!(rows.iter().any(|row| row.contains('─')), "{rows:?}");
    }

    #[test]
    fn a_fenced_block_keeps_its_frame() {
        let mut lines = Vec::new();
        render_body(&mut lines, "```rust\nfn main() {}\n```", 40);
        let rows: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
        assert_eq!(rows.len(), 3, "{rows:?}");
        assert!(rows[0].starts_with("  ╭─ rust ─"), "{rows:?}");
        assert_eq!(rows[1].trim_end(), "  │ fn main() {}");
        assert!(rows[2].starts_with("  ╰─"), "{rows:?}");
        assert!(lines[1]
            .spans
            .iter()
            .any(|s| s.content == "fn" && s.style.fg == Some(PINK) && s.style.bg == Some(CODE_BG)));
    }

    #[test]
    fn tables_render_with_box_borders_and_wrap_narrow_columns() {
        let md = "| 名称 | 说明 |\n| --- | --- |\n| `astmora` | 统一 AI 工作台客户端 |";
        let rows = body(md, 44);
        assert!(rows.first().unwrap().starts_with("  ╭"), "{rows:?}");
        assert!(
            rows.iter().any(|r| r.contains('├') && r.contains('┼')),
            "{rows:?}"
        );
        assert!(rows.last().unwrap().starts_with("  ╰"), "{rows:?}");
        for row in &rows {
            assert!(UnicodeWidthStr::width(row.as_str()) <= 44, "{row:?}");
        }
    }

    #[test]
    fn task_lists_and_nested_lists_render_distinctly() {
        let md = "- [x] 已完成\n- [ ] 待办\n  - 嵌套子项";
        let rows = body(md, 40);
        assert_eq!(rows[0], "  ✔ 已完成");
        assert_eq!(rows[1], "  ☐ 待办");
        assert_eq!(rows[2], "    • 嵌套子项");
    }

    #[test]
    fn inline_links_show_underlined_label() {
        let mut lines = Vec::new();
        render_body(
            &mut lines,
            "打开 [文档](https://example.test/docs) 查看。",
            40,
        );
        assert!(
            lines[0].spans.iter().any(|span| {
                span.content == "文档"
                    && span.style.fg == Some(TOOL)
                    && span.style.add_modifier.contains(Modifier::UNDERLINED)
            }),
            "{:?}",
            lines[0]
        );
    }

    #[test]
    fn a_line_never_ends_with_a_space() {
        for row in wrap_text("第一段 内容 第二段", 12) {
            assert_eq!(row.trim_end(), row, "{row:?}");
        }
    }

    #[test]
    fn a_word_longer_than_the_line_is_cut_instead_of_overflowing() {
        let text = "a".repeat(20);
        let rows = body(&text, 10);
        assert_eq!(
            rows,
            vec![
                "  aaaaaaaa".to_owned(),
                "  aaaaaaaa".to_owned(),
                "  aaaa".to_owned(),
            ]
        );
    }

    #[test]
    fn a_long_path_never_runs_past_the_edge() {
        let path = "/home/alex/workspace/projects/astmora";
        for row in wrap_text(path, 20) {
            assert!(UnicodeWidthStr::width(row.as_str()) <= 20, "{row:?}");
        }
    }
}
