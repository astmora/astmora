//! The lines the user sent before, kept on disk so the next run remembers them.

use std::path::{Path, PathBuf};

/// How many lines are kept.
pub const MAX_LINES: usize = 200;

/// Where the history lives.
pub fn path() -> Option<PathBuf> {
    let base = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => PathBuf::from(std::env::var_os("HOME")?).join(".config"),
    };
    Some(base.join("astmora").join("history"))
}

/// The lines sent before, oldest first.
pub fn load() -> Vec<String> {
    let Some(path) = path() else {
        return Vec::new();
    };
    load_from(&path)
}

/// The lines sent before, read from one file.
pub fn load_from(path: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let lines: Vec<String> = text
        .lines()
        .map(unescape)
        .filter(|line| !line.trim().is_empty())
        .collect();
    let start = lines.len().saturating_sub(MAX_LINES);
    lines[start..].to_vec()
}

/// Remember one line in one file.
pub fn push_to(path: &Path, line: &str) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    let mut lines = load_from(path);
    let repeated = lines.last().map(|last| last == line).unwrap_or(false);
    if !repeated {
        lines.push(line.to_owned());
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let start = lines.len().saturating_sub(MAX_LINES);
    let text = lines[start..]
        .iter()
        .map(|line| escape(line))
        .collect::<Vec<String>>()
        .join("\n");
    let _ = std::fs::write(path, format!("{text}\n"));
}

/// Keep one line of the draft on one row of the file.
fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('\n', "\\n")
}

/// The line of the draft that was written down.
fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_kept_and_read_back() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("history");
        push_to(&path, "第一条");
        push_to(&path, "第二条");
        assert_eq!(
            load_from(&path),
            vec!["第一条".to_owned(), "第二条".to_owned()]
        );
    }

    #[test]
    fn a_line_that_is_sent_twice_is_kept_once() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("history");
        push_to(&path, "同一条");
        push_to(&path, "同一条");
        assert_eq!(load_from(&path), vec!["同一条".to_owned()]);
    }

    #[test]
    fn a_draft_with_several_lines_stays_one_entry() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("history");
        push_to(&path, "第一行\n第二行");
        assert_eq!(load_from(&path), vec!["第一行\n第二行".to_owned()]);
    }

    #[test]
    fn a_backslash_survives_the_round_trip() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("history");
        push_to(&path, "C:\\Users\\alex");
        assert_eq!(load_from(&path), vec!["C:\\Users\\alex".to_owned()]);
    }
}
