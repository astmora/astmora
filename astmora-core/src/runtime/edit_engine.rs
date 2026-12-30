//! Surgical multi-hunk file editing engine with line-range disambiguation and
//! indentation-adaptive deterministic unique matching.
//!
//! Matching cascade (strictly deterministic — never silently mutates an ambiguous match):
//! 1. Exact literal match (optionally scoped to `start_line..=end_line`).
//! 2. CRLF + trailing-whitespace normalized unique match (`relaxed_whitespace`).
//! 3. Indentation-adaptive unique block match (`indent_adaptive`): locates a multi-line block
//!    whose non-empty lines match after stripping common leading whitespace, then automatically
//!    re-indents `new_text` to match the file's real indentation.

use std::path::Path;

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
pub struct SingleEditSpec {
    #[serde(alias = "oldText")]
    pub old_text: String,
    #[serde(alias = "newText")]
    pub new_text: String,
    #[serde(default)]
    pub replace_all: bool,
    #[serde(default)]
    pub start_line: Option<usize>,
    #[serde(default)]
    pub end_line: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct EditApplySummary {
    pub updated_content: String,
    pub total_replacements: usize,
    pub edits_applied: usize,
    pub match_modes: Vec<&'static str>,
}

/// Apply one or more edits atomically in memory. If ANY edit fails or is ambiguous,
/// returns `Err(message)` without modifying disk.
pub fn apply_edits_in_memory(
    path: &Path,
    initial_content: &str,
    specs: &[SingleEditSpec],
) -> Result<EditApplySummary, String> {
    if specs.is_empty() {
        return Err("edits array cannot be empty".to_owned());
    }
    let mut current = initial_content.to_owned();
    let mut total_replacements = 0usize;
    let mut match_modes: Vec<&'static str> = Vec::with_capacity(specs.len());

    // When multiple edits specify non-overlapping `start_line` ranges, apply them in
    // descending `start_line` order so earlier line insertions/deletions do not shift
    // the line numbers of subsequent hunks.
    let mut order: Vec<usize> = (0..specs.len()).collect();
    if specs.len() > 1 && specs.iter().all(|s| s.start_line.is_some()) {
        let mut by_start: Vec<(usize, usize, usize)> = specs
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let st = s.start_line.unwrap_or(1);
                let en = s.end_line.unwrap_or(st);
                (i, st, en)
            })
            .collect();
        by_start.sort_by_key(|&(_, st, _)| st);
        let non_overlapping = by_start.windows(2).all(|w| w[0].2 < w[1].1);
        if non_overlapping {
            by_start.reverse();
            order = by_start.into_iter().map(|(i, _, _)| i).collect();
        }
    }

    for idx in order {
        let spec = &specs[idx];
        if spec.old_text.is_empty() {
            return Err(format_edit_err(idx, specs.len(), "old_text cannot be empty"));
        }
        let (next, count, mode) = apply_single_edit(path, &current, spec)
            .map_err(|msg| format_edit_err(idx, specs.len(), &msg))?;
        current = next;
        total_replacements += count;
        if !match_modes.contains(&mode) {
            match_modes.push(mode);
        }
    }

    Ok(EditApplySummary {
        updated_content: current,
        total_replacements,
        edits_applied: specs.len(),
        match_modes,
    })
}

fn format_edit_err(idx: usize, total: usize, msg: &str) -> String {
    if total == 1 {
        msg.to_owned()
    } else {
        format!("edit #{}/{total} failed (0 edits committed): {msg}", idx + 1)
    }
}

fn apply_single_edit(
    path: &Path,
    existing: &str,
    spec: &SingleEditSpec,
) -> Result<(String, usize, &'static str), String> {
    let (prefix, target_slice, suffix, base_line_1idx) =
        slice_by_line_range(existing, spec.start_line, spec.end_line)?;

    // Stage 1: Exact literal match inside target slice.
    let match_count = target_slice.matches(&spec.old_text).count();
    if match_count > 0 {
        if match_count > 1 && !spec.replace_all {
            let match_lines: Vec<usize> = target_slice
                .match_indices(&spec.old_text)
                .take(10)
                .map(|(byte_idx, _)| {
                    base_line_1idx + target_slice[..byte_idx].bytes().filter(|&b| b == b'\n').count()
                })
                .collect();
            return Err(format!(
                "old_text matched {match_count} times in {} (at lines {:?}); provide more context, pass start_line/end_line, or set replace_all=true",
                path.display(),
                match_lines
            ));
        }
        let replaced = if spec.replace_all {
            target_slice.replace(&spec.old_text, &spec.new_text)
        } else {
            target_slice.replacen(&spec.old_text, &spec.new_text, 1)
        };
        let mut out = String::with_capacity(prefix.len() + replaced.len() + suffix.len());
        out.push_str(prefix);
        out.push_str(&replaced);
        out.push_str(suffix);
        return Ok((out, if spec.replace_all { match_count } else { 1 }, "exact"));
    }

    if !spec.replace_all {
        // Stage 2: Line-ending (CRLF/LF) + trailing-whitespace normalized unique match.
        if let Some(replaced) = relaxed_whitespace_unique_replace(
            target_slice,
            &spec.old_text,
            &spec.new_text,
            path,
            base_line_1idx,
        )? {
            let mut out = String::with_capacity(prefix.len() + replaced.len() + suffix.len());
            out.push_str(prefix);
            out.push_str(&replaced);
            out.push_str(suffix);
            return Ok((out, 1, "relaxed_whitespace"));
        }

        // Stage 3: Indentation-adaptive unique block match (auto-reindents `new_text`).
        if let Some(replaced) = indent_adaptive_unique_replace(
            target_slice,
            &spec.old_text,
            &spec.new_text,
            path,
            base_line_1idx,
        )? {
            let mut out = String::with_capacity(prefix.len() + replaced.len() + suffix.len());
            out.push_str(prefix);
            out.push_str(&replaced);
            out.push_str(suffix);
            return Ok((out, 1, "indent_adaptive"));
        }
    }

    let file_lines: Vec<String> = existing.lines().map(ToOwned::to_owned).collect();
    let query_lines: Vec<&str> = spec.old_text.lines().collect();
    let closest = super::patch::format_closest_file_window(&file_lines, &query_lines, 10, 1200)
        .map(|snippet| format!("\n{snippet}"))
        .unwrap_or_default();
    Err(format!("old_text not found in {}{closest}", path.display()))
}

/// Split `existing` into `(prefix, target_slice, suffix, base_line_1idx)` for optional
/// 1-indexed inclusive `start_line..=end_line` scoping.
fn slice_by_line_range<'a>(
    existing: &'a str,
    start_line: Option<usize>,
    end_line: Option<usize>,
) -> Result<(&'a str, &'a str, &'a str, usize), String> {
    if start_line.is_none() && end_line.is_none() {
        return Ok(("", existing, "", 1));
    }
    let start_l = start_line.unwrap_or(1).max(1);
    let spans = line_byte_spans(existing);
    if spans.is_empty() {
        return Ok(("", existing, "", 1));
    }
    if start_l > spans.len() {
        return Err(format!(
            "start_line {start_l} exceeds file length ({} lines)",
            spans.len()
        ));
    }
    let end_l = end_line.unwrap_or(spans.len()).min(spans.len());
    if end_l < start_l {
        return Err(format!("end_line ({end_l}) must be >= start_line ({start_l})"));
    }
    let byte_start = spans[start_l - 1].0;
    let byte_end = spans[end_l - 1].1;
    Ok((
        &existing[..byte_start],
        &existing[byte_start..byte_end],
        &existing[byte_end..],
        start_l,
    ))
}

fn line_byte_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = 0usize;
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            spans.push((start, idx + 1));
            start = idx + 1;
        }
    }
    if start < text.len() {
        spans.push((start, text.len()));
    }
    spans
}

fn split_lines_preserve_ranges(text: &str) -> Vec<(usize, usize, &str)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            let line_end = if idx > start && text.as_bytes()[idx - 1] == b'\r' {
                idx - 1
            } else {
                idx
            };
            out.push((start, idx + 1, &text[start..line_end]));
            start = idx + 1;
        }
    }
    if start < text.len() {
        out.push((start, text.len(), &text[start..]));
    }
    out
}

fn relaxed_whitespace_unique_replace(
    existing: &str,
    old_text: &str,
    new_text: &str,
    path: &Path,
    base_line_1idx: usize,
) -> Result<Option<String>, String> {
    let old_lines: Vec<&str> = old_text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let old_lines = if old_lines.len() > 1 && old_lines.last() == Some(&"") {
        &old_lines[..old_lines.len() - 1]
    } else {
        &old_lines[..]
    };
    if old_lines.is_empty() {
        return Ok(None);
    }

    let file_lines = split_lines_preserve_ranges(existing);
    if file_lines.len() < old_lines.len() {
        return Ok(None);
    }

    let mut hits: Vec<usize> = Vec::new();
    for i in 0..=(file_lines.len() - old_lines.len()) {
        if old_lines
            .iter()
            .enumerate()
            .all(|(j, want)| file_lines[i + j].2.trim_end() == want.trim_end())
        {
            hits.push(i);
        }
    }

    match hits.len() {
        0 => Ok(None),
        1 => {
            let start_idx = hits[0];
            let end_idx = start_idx + old_lines.len() - 1;
            let byte_start = file_lines[start_idx].0;
            let byte_end = file_lines[end_idx].1;
            let orig_ends_nl = existing[byte_start..byte_end].ends_with('\n');
            let orig_crlf = existing[byte_start..byte_end].contains("\r\n");
            let formatted_new = format_replacement_newlines(new_text, orig_ends_nl, orig_crlf);
            let mut out = String::with_capacity(existing.len() + formatted_new.len());
            out.push_str(&existing[..byte_start]);
            out.push_str(&formatted_new);
            out.push_str(&existing[byte_end..]);
            Ok(Some(out))
        }
        n => {
            let line_nums: Vec<usize> = hits.iter().take(10).map(|i| base_line_1idx + i).collect();
            Err(format!(
                "relaxed old_text matched {n} times in {} (at lines {line_nums:?}); provide more context or start_line/end_line",
                path.display()
            ))
        }
    }
}

fn indent_adaptive_unique_replace(
    existing: &str,
    old_text: &str,
    new_text: &str,
    path: &Path,
    base_line_1idx: usize,
) -> Result<Option<String>, String> {
    let old_lines: Vec<&str> = old_text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let old_lines = if old_lines.len() > 1 && old_lines.last() == Some(&"") {
        &old_lines[..old_lines.len() - 1]
    } else {
        &old_lines[..]
    };
    let non_empty_count = old_lines.iter().filter(|l| !l.trim().is_empty()).count();
    // Require at least 2 non-empty lines (or 1 substantial line >= 16 chars) so indent-fuzzy
    // matching stays surgical and never falsely matches trivial tokens like `}`.
    let single_substantial =
        old_lines.len() == 1 && old_lines[0].trim().len() >= 16;
    if non_empty_count < 2 && !single_substantial {
        return Ok(None);
    }

    let file_lines = split_lines_preserve_ranges(existing);
    if file_lines.len() < old_lines.len() {
        return Ok(None);
    }

    let old_base_indent = common_indent_prefix(old_lines);
    let old_dedented: Vec<&str> = old_lines
        .iter()
        .map(|l| {
            if l.trim().is_empty() {
                ""
            } else {
                l.strip_prefix(old_base_indent).unwrap_or(l).trim_end()
            }
        })
        .collect();

    let mut hits: Vec<(usize, String)> = Vec::new();
    for i in 0..=(file_lines.len() - old_lines.len()) {
        let window: Vec<&str> = file_lines[i..i + old_lines.len()]
            .iter()
            .map(|x| x.2)
            .collect();
        let file_base_indent = common_indent_prefix(&window);
        let matches_block = window.iter().enumerate().all(|(j, line)| {
            if line.trim().is_empty() && old_dedented[j].is_empty() {
                true
            } else {
                line.strip_prefix(file_base_indent)
                    .unwrap_or(line)
                    .trim_end()
                    == old_dedented[j]
            }
        });
        if matches_block {
            hits.push((i, file_base_indent.to_owned()));
        }
    }

    match hits.len() {
        0 => Ok(None),
        1 => {
            let (start_idx, file_base_indent) = &hits[0];
            let end_idx = *start_idx + old_lines.len() - 1;
            let byte_start = file_lines[*start_idx].0;
            let byte_end = file_lines[end_idx].1;
            let orig_ends_nl = existing[byte_start..byte_end].ends_with('\n');
            let orig_crlf = existing[byte_start..byte_end].contains("\r\n");

            let reindented = reindent_block(new_text, old_base_indent, file_base_indent);
            let formatted_new = format_replacement_newlines(&reindented, orig_ends_nl, orig_crlf);
            let mut out = String::with_capacity(existing.len() + formatted_new.len());
            out.push_str(&existing[..byte_start]);
            out.push_str(&formatted_new);
            out.push_str(&existing[byte_end..]);
            Ok(Some(out))
        }
        n => {
            let line_nums: Vec<usize> = hits
                .iter()
                .take(10)
                .map(|(i, _)| base_line_1idx + i)
                .collect();
            Err(format!(
                "indent-adaptive old_text matched {n} times in {} (at lines {line_nums:?}); provide more context or start_line/end_line",
                path.display()
            ))
        }
    }
}

fn common_indent_prefix<'a>(lines: &[&'a str]) -> &'a str {
    let mut prefix: Option<&'a str> = None;
    for &line in lines {
        if line.trim().is_empty() {
            continue;
        }
        let ws_len = line
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .count();
        let ws = &line[..ws_len];
        prefix = Some(match prefix {
            None => ws,
            Some(prev) => {
                let common = prev
                    .bytes()
                    .zip(ws.bytes())
                    .take_while(|(a, b)| a == b)
                    .count();
                &prev[..common]
            }
        });
    }
    prefix.unwrap_or("")
}

fn reindent_block(new_text: &str, old_base_indent: &str, target_base_indent: &str) -> String {
    let raw_lines: Vec<&str> = new_text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let trailing_empty = raw_lines.len() > 1 && raw_lines.last() == Some(&"");
    let effective = if trailing_empty {
        &raw_lines[..raw_lines.len() - 1]
    } else {
        &raw_lines[..]
    };
    let new_base = common_indent_prefix(effective);
    let strip_prefix = if !old_base_indent.is_empty()
        && effective
            .iter()
            .filter(|l| !l.trim().is_empty())
            .all(|l| l.starts_with(old_base_indent))
    {
        old_base_indent
    } else {
        new_base
    };

    let mut out_lines: Vec<String> = Vec::with_capacity(effective.len());
    for &line in effective {
        if line.trim().is_empty() {
            out_lines.push(String::new());
        } else {
            let rest = line.strip_prefix(strip_prefix).unwrap_or(line);
            out_lines.push(format!("{target_base_indent}{rest}"));
        }
    }
    let mut joined = out_lines.join("\n");
    if trailing_empty {
        joined.push('\n');
    }
    joined
}

fn format_replacement_newlines(new_text: &str, orig_ends_nl: bool, orig_crlf: bool) -> String {
    let normalized = new_text.replace("\r\n", "\n");
    let mut out = if orig_crlf {
        normalized.replace('\n', "\r\n")
    } else {
        normalized
    };
    let nl = if orig_crlf { "\r\n" } else { "\n" };
    if orig_ends_nl && !out.ends_with('\n') && !out.is_empty() {
        out.push_str(nl);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_edit_applies_atomically_and_supports_line_range_disambiguation() {
        let src = "fn a() {\n    let x = 1;\n}\nfn b() {\n    let x = 1;\n}\n";
        let res = apply_edits_in_memory(
            Path::new("demo.rs"),
            src,
            &[
                SingleEditSpec {
                    old_text: "let x = 1;".into(),
                    new_text: "let x = 2;".into(),
                    replace_all: false,
                    start_line: Some(4),
                    end_line: Some(6),
                },
                SingleEditSpec {
                    old_text: "fn a()".into(),
                    new_text: "pub fn a()".into(),
                    replace_all: false,
                    start_line: None,
                    end_line: None,
                },
            ],
        )
        .expect("atomic multi edit");
        assert_eq!(res.edits_applied, 2);
        assert!(res.updated_content.contains("pub fn a() {\n    let x = 1;"));
        assert!(res.updated_content.contains("fn b() {\n    let x = 2;"));
    }

    #[test]
    fn indent_adaptive_match_reindents_new_text_cleanly() {
        let src = "mod inner {\n    impl Foo {\n        fn run(&self) -> i32 {\n            let a = 1;\n            a + 2\n        }\n    }\n}\n";
        // Model emits 2-space indent instead of file's 8-space indent
        let res = apply_edits_in_memory(
            Path::new("foo.rs"),
            src,
            &[SingleEditSpec {
                old_text: "  fn run(&self) -> i32 {\n      let a = 1;\n      a + 2\n  }".into(),
                new_text: "  fn run(&self) -> i32 {\n      let a = 10;\n      a * 3\n  }".into(),
                replace_all: false,
                start_line: None,
                end_line: None,
            }],
        )
        .expect("indent adaptive edit");
        assert_eq!(res.match_modes, vec!["indent_adaptive"]);
        assert!(res
            .updated_content
            .contains("        fn run(&self) -> i32 {\n            let a = 10;\n            a * 3\n        }"));
    }

    #[test]
    fn failed_second_edit_aborts_whole_batch() {
        let src = "alpha\nbeta\n";
        let err = apply_edits_in_memory(
            Path::new("t.txt"),
            src,
            &[
                SingleEditSpec {
                    old_text: "alpha".into(),
                    new_text: "ALPHA".into(),
                    replace_all: false,
                    start_line: None,
                    end_line: None,
                },
                SingleEditSpec {
                    old_text: "nonexistent".into(),
                    new_text: "X".into(),
                    replace_all: false,
                    start_line: None,
                    end_line: None,
                },
            ],
        )
        .unwrap_err();
        assert!(err.contains("edit #2/2 failed"));
    }

    #[test]
    fn multi_hunk_non_overlapping_line_ranges_do_not_drift() {
        let src = "line1\nline2\nline3\nline4\nline5\n";
        let res = apply_edits_in_memory(
            Path::new("t.txt"),
            src,
            &[
                SingleEditSpec {
                    old_text: "line1".into(),
                    new_text: "line1_a\nline1_b\nline1_c".into(),
                    replace_all: false,
                    start_line: Some(1),
                    end_line: Some(1),
                },
                SingleEditSpec {
                    old_text: "line5".into(),
                    new_text: "LINE_FIVE".into(),
                    replace_all: false,
                    start_line: Some(5),
                    end_line: Some(5),
                },
            ],
        )
        .expect("descending line-range application must prevent hunk drift");
        assert_eq!(res.edits_applied, 2);
        assert!(res.updated_content.contains("line1_c"));
        assert!(res.updated_content.ends_with("LINE_FIVE\n"));
    }
}
