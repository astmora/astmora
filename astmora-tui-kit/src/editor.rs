//! The input box: a draft that may hold several lines, and how it is laid out.
//!
//! The draft is one string; a line break is a `\n` inside it. The box wraps
//! that string to the width it is given and keeps the cursor on screen.

use unicode_width::UnicodeWidthChar;

/// What the user is typing. `cursor` is a byte offset into `text`.
#[derive(Default)]
pub struct Draft {
    pub text: String,
    pub cursor: usize,
}

impl Draft {
    pub fn insert(&mut self, ch: char) {
        self.text.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
    }

    /// Start a new line under the cursor.
    pub fn newline(&mut self) {
        self.text.insert(self.cursor, '\n');
        self.cursor += 1;
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let prev = prev_boundary(&self.text, self.cursor);
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.text.len() {
            return;
        }
        let next = next_boundary(&self.text, self.cursor);
        self.text.replace_range(self.cursor..next, "");
    }

    pub fn left(&mut self) {
        self.cursor = prev_boundary(&self.text, self.cursor);
    }

    pub fn right(&mut self) {
        self.cursor = next_boundary(&self.text, self.cursor);
    }

    /// Move the cursor left by one word without crossing `\n` unless starting at a line boundary.
    pub fn word_left(&mut self) {
        let mut pos = self.cursor.min(self.text.len());
        if pos == 0 {
            return;
        }
        let prev = prev_boundary(&self.text, pos);
        if &self.text[prev..pos] == "\n" {
            pos = prev;
        }
        while pos > 0 {
            let prev = prev_boundary(&self.text, pos);
            let ch = &self.text[prev..pos];
            if ch == "\n" || !ch.chars().all(char::is_whitespace) {
                break;
            }
            pos = prev;
        }
        while pos > 0 {
            let prev = prev_boundary(&self.text, pos);
            let ch = &self.text[prev..pos];
            if ch == "\n" || ch.chars().all(char::is_whitespace) {
                break;
            }
            pos = prev;
        }
        self.cursor = pos;
    }

    /// Move the cursor right by one word without crossing `\n` unless starting at a line boundary.
    pub fn word_right(&mut self) {
        let mut pos = self.cursor.min(self.text.len());
        let len = self.text.len();
        if pos >= len {
            return;
        }
        let next = next_boundary(&self.text, pos);
        if &self.text[pos..next] == "\n" {
            pos = next;
        }
        while pos < len {
            let next = next_boundary(&self.text, pos);
            let ch = &self.text[pos..next];
            if ch == "\n" || !ch.chars().all(char::is_whitespace) {
                break;
            }
            pos = next;
        }
        while pos < len {
            let next = next_boundary(&self.text, pos);
            let ch = &self.text[pos..next];
            if ch == "\n" || ch.chars().all(char::is_whitespace) {
                break;
            }
            pos = next;
        }
        self.cursor = pos;
    }

    /// The byte offset where the line under the cursor starts.
    pub fn line_start(&self) -> usize {
        let cursor = self.cursor.min(self.text.len());
        self.text[..cursor]
            .rfind('\n')
            .map(|index| index + 1)
            .unwrap_or(0)
    }

    /// The byte offset where the line under the cursor ends.
    pub fn line_end(&self) -> usize {
        let cursor = self.cursor.min(self.text.len());
        match self.text[cursor..].find('\n') {
            Some(offset) => cursor + offset,
            None => self.text.len(),
        }
    }

    pub fn home(&mut self) {
        self.cursor = self.line_start();
    }

    pub fn end(&mut self) {
        self.cursor = self.line_end();
    }

    /// Move the cursor to the line above, keeping the column when it fits.
    pub fn up(&mut self) {
        let start = self.line_start();
        if start == 0 {
            return;
        }
        let previous_start = self.text[..start - 1]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let column = self.text[start..self.cursor].chars().count();
        let previous_len = self.text[previous_start..start - 1].chars().count();
        let target = column.min(previous_len);
        self.cursor = previous_start + byte_at_char(&self.text[previous_start..], target);
    }

    /// Move the cursor to the line below, keeping the column when it fits.
    pub fn down(&mut self) {
        let end = self.line_end();
        if end >= self.text.len() {
            return;
        }
        let next_start = end + 1;
        let next_end = self.text[next_start..]
            .find('\n')
            .map(|offset| next_start + offset)
            .unwrap_or(self.text.len());
        let column = self.text[self.line_start()..self.cursor].chars().count();
        let next_len = self.text[next_start..next_end].chars().count();
        let target = column.min(next_len);
        self.cursor = next_start + byte_at_char(&self.text[next_start..], target);
    }

    /// Drop everything before the cursor on this line.
    pub fn kill_to_start(&mut self) {
        let start = self.line_start();
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    /// Drop everything after the cursor on this line.
    pub fn kill_to_end(&mut self) {
        let end = self.line_end();
        self.text.replace_range(self.cursor..end, "");
    }

    /// Drop the word before the cursor.
    pub fn delete_word(&mut self) {
        let mut start = self.cursor.min(self.text.len());
        while start > 0 {
            let prev = prev_boundary(&self.text, start);
            if !self.text[prev..start].chars().all(char::is_whitespace) {
                break;
            }
            start = prev;
        }
        while start > 0 {
            let prev = prev_boundary(&self.text, start);
            if self.text[prev..start].chars().all(char::is_whitespace) {
                break;
            }
            start = prev;
        }
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    /// Replace the text and put the cursor at its end.
    pub fn set_text(&mut self, text: &str) {
        self.text = text.to_owned();
        self.cursor = self.text.len();
    }
}

/// The rows the box shows, and where the cursor sits inside them.
pub struct EditorView {
    pub rows: Vec<String>,
    pub cursor_row: usize,
    pub cursor_col: usize,
}

/// How many rows the text needs at `room` columns.
pub fn rows_needed(text: &str, room: usize) -> usize {
    let room = room.max(1);
    split_lines(text)
        .iter()
        .map(|line| cut(&line.chars, room).len())
        .sum()
}

/// Lay the draft out in `room` columns, showing at most `max_rows` rows.
///
/// The cursor's row is the last one that is shown when the text is longer
/// than the box, so the row under the cursor is always the one on screen.
pub fn view(text: &str, cursor: usize, room: usize, max_rows: usize) -> EditorView {
    let room = room.max(1);
    let max_rows = max_rows.max(1);
    let cursor = cursor.min(text.len());

    let mut rows: Vec<String> = Vec::new();
    let mut cursor_row = 0usize;
    let mut cursor_col = 0usize;
    let mut placed = false;

    for line in split_lines(text) {
        let base = rows.len();
        let ranges = cut(&line.chars, room);
        for (start, end) in &ranges {
            rows.push(line.chars[*start..*end].iter().collect());
        }
        if placed {
            continue;
        }
        if cursor < line.offset || cursor > line.offset + line.len {
            continue;
        }
        let in_line = cursor - line.offset;
        let char_index = char_index_at(&line.chars, in_line);
        for (index, (start, end)) in ranges.iter().enumerate() {
            let inside = if *end < line.chars.len() {
                char_index >= *start && char_index < *end
            } else {
                char_index >= *start
            };
            if inside {
                cursor_row = base + index;
                cursor_col = width_of(&line.chars[*start..char_index]);
                placed = true;
                break;
            }
        }
    }

    let total = rows.len();
    let start = if total <= max_rows {
        0
    } else {
        cursor_row.saturating_sub(max_rows - 1)
    };
    let end = (start + max_rows).min(total);
    EditorView {
        rows: rows[start..end].to_vec(),
        cursor_row: cursor_row.saturating_sub(start),
        cursor_col,
    }
}

/// One logical line of the draft.
struct Line {
    chars: Vec<char>,
    /// The byte offset of this line in the draft.
    offset: usize,
    /// The byte length of this line.
    len: usize,
}

fn split_lines(text: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut offset = 0usize;
    for part in text.split('\n') {
        lines.push(Line {
            chars: part.chars().collect(),
            offset,
            len: part.len(),
        });
        offset += part.len() + 1;
    }
    lines
}

/// Cut one line into the character ranges that fit on a row.
fn cut(chars: &[char], room: usize) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut start = 0usize;
    let mut cols = 0usize;
    for (index, ch) in chars.iter().enumerate() {
        let width = UnicodeWidthChar::width(*ch).unwrap_or(1);
        if cols + width > room && cols > 0 {
            ranges.push((start, index));
            start = index;
            cols = 0;
        }
        cols += width;
    }
    ranges.push((start, chars.len()));
    ranges
}

/// The width of the characters before `byte` in a line.
fn width_of(chars: &[char]) -> usize {
    chars
        .iter()
        .map(|ch| UnicodeWidthChar::width(*ch).unwrap_or(1))
        .sum()
}

/// The index of the character that starts `byte` bytes into the line.
fn char_index_at(chars: &[char], byte: usize) -> usize {
    let mut taken = 0usize;
    for (index, ch) in chars.iter().enumerate() {
        if taken >= byte {
            return index;
        }
        taken += ch.len_utf8();
    }
    chars.len()
}

/// The byte offset of the `count`th character, or the end of the text.
fn byte_at_char(text: &str, count: usize) -> usize {
    for (taken, (index, _)) in text.char_indices().enumerate() {
        if taken == count {
            return index;
        }
    }
    text.len()
}

/// The byte offset before the character under `cursor`.
pub fn prev_boundary(text: &str, cursor: usize) -> usize {
    let cursor = cursor.min(text.len());
    let mut index = cursor;
    while index > 0 {
        index -= 1;
        if text.is_char_boundary(index) {
            return index;
        }
    }
    0
}

/// The byte offset after the character under `cursor`.
pub fn next_boundary(text: &str, cursor: usize) -> usize {
    let cursor = cursor.min(text.len());
    let mut index = cursor;
    while index < text.len() {
        index += 1;
        if text.is_char_boundary(index) {
            return index;
        }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_can_hold_several_lines() {
        let mut draft = Draft::default();
        for ch in "第一行".chars() {
            draft.insert(ch);
        }
        draft.newline();
        for ch in "第二行".chars() {
            draft.insert(ch);
        }
        assert_eq!(draft.text, "第一行\n第二行");
        assert_eq!(draft.cursor, draft.text.len());
        draft.backspace();
        assert_eq!(draft.text, "第一行\n第二");
        draft.home();
        assert_eq!(draft.cursor, "第一行\n".len());
        draft.delete();
        assert_eq!(draft.text, "第一行\n二");
    }

    #[test]
    fn the_up_and_down_keys_walk_the_lines() {
        let mut draft = Draft::default();
        draft.set_text("abc\ndef\nghi");
        draft.cursor = 5;
        draft.up();
        assert_eq!(draft.cursor, 1);
        draft.down();
        assert_eq!(draft.cursor, 5);
        draft.down();
        assert_eq!(draft.cursor, 9);
        draft.down();
        assert_eq!(draft.cursor, 9);
    }

    #[test]
    fn the_view_cuts_a_line_into_rows() {
        let view = view("你好世界", "你好世界".len(), 4, 4);
        assert_eq!(view.rows, vec!["你好".to_owned(), "世界".to_owned()]);
        assert_eq!(view.cursor_row, 1);
        assert_eq!(view.cursor_col, 4);
    }

    #[test]
    fn the_view_scrolls_to_keep_the_cursor_row() {
        let view = view("aaa\nbbb\nccc", 9, 10, 2);
        assert_eq!(view.rows, vec!["bbb".to_owned(), "ccc".to_owned()]);
        assert_eq!(view.cursor_row, 1);
        assert_eq!(view.cursor_col, 1);
    }

    #[test]
    fn the_number_of_rows_the_draft_needs_is_counted() {
        assert_eq!(rows_needed("", 10), 1);
        assert_eq!(rows_needed("你好世界", 4), 2);
        assert_eq!(rows_needed("aaa\nbbb\nccc", 10), 3);
    }

    #[test]
    fn word_left_and_word_right_walk_words() {
        let mut draft = Draft::default();
        draft.set_text("hello world\n你好 世界");
        assert_eq!(draft.cursor, draft.text.len());

        draft.word_left();
        assert_eq!(&draft.text[draft.cursor..], "世界");
        draft.word_left();
        assert_eq!(&draft.text[draft.cursor..], "你好 世界");
        draft.word_left();
        assert_eq!(&draft.text[draft.cursor..], "world\n你好 世界");
        draft.word_left();
        assert_eq!(draft.cursor, 0);

        draft.word_right();
        assert_eq!(&draft.text[draft.cursor..], " world\n你好 世界");
        draft.word_right();
        assert_eq!(&draft.text[draft.cursor..], "\n你好 世界");
        draft.word_right();
        assert_eq!(&draft.text[draft.cursor..], " 世界");
        draft.word_right();
        assert_eq!(draft.cursor, draft.text.len());
    }
}
