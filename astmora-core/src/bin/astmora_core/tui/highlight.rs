//! Zero-dependency syntax highlighter for fenced code blocks.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use unicode_width::UnicodeWidthChar;

use super::theme::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang {
    Rust,
    Js,
    Python,
    Shell,
    Json,
    Toml,
    Yaml,
    Go,
    Sql,
    C,
    Html,
    Css,
    Plain,
}

fn normalize_lang(raw: &str) -> Lang {
    match raw.trim().to_ascii_lowercase().as_str() {
        "rs" | "rust" => Lang::Rust,
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "typescript" | "javascript" => Lang::Js,
        "py" | "python" => Lang::Python,
        "sh" | "bash" | "zsh" | "shell" => Lang::Shell,
        "json" | "jsonc" => Lang::Json,
        "toml" | "ini" | "cfg" | "conf" => Lang::Toml,
        "yaml" | "yml" => Lang::Yaml,
        "go" | "golang" => Lang::Go,
        "sql" => Lang::Sql,
        "c" | "cpp" | "cc" | "cxx" | "h" | "hpp" => Lang::C,
        "html" | "htm" | "xml" | "svg" => Lang::Html,
        "css" | "scss" | "less" => Lang::Css,
        _ => Lang::Plain,
    }
}

/// Infer a highlighter language tag from a repository relative file path.
pub fn lang_from_path(path: &str) -> &'static str {
    let ext = path
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "rs" => "rust",
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => "ts",
        "py" | "pyi" => "python",
        "sh" | "bash" | "zsh" => "sh",
        "json" | "jsonc" => "json",
        "toml" | "ini" | "cfg" | "conf" => "toml",
        "yaml" | "yml" => "yaml",
        "go" => "go",
        "sql" => "sql",
        "c" | "cc" | "cpp" | "cxx" | "h" | "hpp" => "cpp",
        "html" | "htm" | "xml" | "svg" => "html",
        "css" | "scss" | "less" => "css",
        _ => "",
    }
}

/// Highlight a single diff/code line with syntax colors, horizontal scroll (`h_scroll` columns),
/// max width clipping (with `…` indicator), uniform background `base_bg`, and an optional
/// char-index range `emph_chars` rendered on `emph_bg` for intra-line word diff emphasis!
pub fn highlight_diff_line_spans(
    lang: &str,
    code: &str,
    base_bg: Color,
    emph_chars: Option<(usize, usize)>,
    emph_bg: Color,
    h_scroll: usize,
    max_width: usize,
    dim_context: bool,
) -> Vec<Span<'static>> {
    if max_width == 0 {
        return Vec::new();
    }
    let norm = normalize_lang(lang);
    let expanded = code.replace('\t', "    ");
    let tokens = tokenize_line(norm, &expanded);

    // Flatten into per-char styled cells so horizontal scroll, width clipping, and intra-line
    // emphasis range compose seamlessly across token boundaries.
    let mut cells: Vec<(char, Style)> = Vec::with_capacity(expanded.chars().count());
    let mut char_pos = 0usize;
    for (text, mut style) in tokens {
        if dim_context && style.fg == Some(FG) {
            style = style.fg(MUTED);
        }
        for ch in text.chars() {
            let in_emph = emph_chars.is_some_and(|(s, e)| char_pos >= s && char_pos < e);
            let cell_style = if in_emph {
                style.bg(emph_bg).add_modifier(Modifier::BOLD)
            } else {
                style.bg(base_bg)
            };
            cells.push((ch, cell_style));
            char_pos += 1;
        }
    }

    // Apply horizontal scroll in display columns.
    let mut skipped_cols = 0usize;
    let mut start_idx = 0usize;
    while start_idx < cells.len() && skipped_cols < h_scroll {
        let cw = UnicodeWidthChar::width(cells[start_idx].0).unwrap_or(1);
        skipped_cols += cw;
        start_idx += 1;
    }

    // Emit spans fitting `max_width`, merging adjacent identical styles and appending `…` if clipped.
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut used_cols = 0usize;
    let remaining = &cells[start_idx..];
    let total_rem_cols: usize = remaining
        .iter()
        .map(|(ch, _)| UnicodeWidthChar::width(*ch).unwrap_or(1))
        .sum();
    let will_clip = total_rem_cols > max_width;
    let budget = if will_clip {
        max_width.saturating_sub(1)
    } else {
        max_width
    };

    let mut cur_text = String::new();
    let mut cur_style: Option<Style> = None;
    for &(ch, style) in remaining {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(1);
        if used_cols + cw > budget {
            break;
        }
        if cur_style == Some(style) {
            cur_text.push(ch);
        } else {
            if let Some(prev_style) = cur_style.replace(style) {
                if !cur_text.is_empty() {
                    out.push(Span::styled(std::mem::take(&mut cur_text), prev_style));
                }
            }
            cur_text.push(ch);
        }
        used_cols += cw;
    }
    if let Some(last_style) = cur_style {
        if !cur_text.is_empty() {
            out.push(Span::styled(cur_text, last_style));
        }
    }
    if will_clip && max_width >= 1 {
        out.push(Span::styled("…", Style::default().fg(SUBTLE).bg(base_bg)));
    }
    out
}

/// Compute the differing character range `(old_start..old_end, new_start..new_end)` between a
/// paired deleted line and added line (after expanding tabs to 4 spaces) for surgical intra-line
/// diff highlighting. Returns `None` if lines are completely different (almost 100% changed) so
/// whole-line rewrites don't look overly loud.
pub fn compute_intraline_diff(old_line: &str, new_line: &str) -> Option<((usize, usize), (usize, usize))> {
    let a: Vec<char> = old_line.replace('\t', "    ").chars().collect();
    let b: Vec<char> = new_line.replace('\t', "    ").chars().collect();
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let min_len = a.len().min(b.len());
    let mut prefix = 0usize;
    while prefix < min_len && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < (min_len - prefix)
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }
    // Snap prefix/suffix out of the middle of an ASCII identifier/number token so edits like
    // `48` -> `4800` or `v1` -> `v2` highlight the whole changed token on both lines rather than
    // highlighting only `00` on the added line and nothing on the deleted line.
    let cuts_word_at_prefix = prefix > 0
        && a[prefix - 1].is_ascii_alphanumeric()
        && ((prefix < a.len() && a[prefix].is_ascii_alphanumeric())
            || (prefix < b.len() && b[prefix].is_ascii_alphanumeric()));
    if cuts_word_at_prefix {
        while prefix > 0 && a[prefix - 1].is_ascii_alphanumeric() {
            prefix -= 1;
        }
    }
    let a_end = a.len().saturating_sub(suffix);
    let b_end = b.len().saturating_sub(suffix);
    let cuts_word_at_suffix = suffix > 0
        && a[a_end].is_ascii_alphanumeric()
        && ((a_end > prefix && a[a_end - 1].is_ascii_alphanumeric())
            || (b_end > prefix && b[b_end - 1].is_ascii_alphanumeric()));
    if cuts_word_at_suffix {
        while suffix > 0 && a[a.len() - suffix].is_ascii_alphanumeric() {
            suffix -= 1;
        }
    }
    // Require meaningful shared context (>= 3 chars and >= 25% overlap) so completely
    // unrelated lines stay softly shaded instead of screaming bright red/green across the whole line.
    let shared = prefix + suffix;
    if shared < 3 || shared * 4 < a.len().max(b.len()) {
        return None;
    }
    let a_range = (prefix, a.len().saturating_sub(suffix));
    let b_range = (prefix, b.len().saturating_sub(suffix));
    if a_range.0 == a_range.1 && b_range.0 == b_range.1 {
        return None;
    }
    Some((a_range, b_range))
}

/// Tokenize and wrap `code` for `lang` into styled span rows fitting `width`.
///
/// Each logical line is tokenized before wrapping so multi-row strings and
/// comments preserve their token colour across wrapped display rows.
pub fn highlight_code_rows(lang: &str, code: &str, width: usize) -> Vec<Vec<Span<'static>>> {
    if code.is_empty() {
        return Vec::new();
    }
    let lang = normalize_lang(lang);
    let width = width.max(1);
    let mut rows = Vec::new();
    for line in code.lines() {
        let tokens = tokenize_line(lang, line);
        wrap_tokens(&tokens, width, &mut rows);
    }
    rows
}

fn tokenize_line(lang: Lang, line: &str) -> Vec<(String, Style)> {
    let chars: Vec<char> = line.chars().collect();
    let mut tokens: Vec<(String, Style)> = Vec::new();
    let mut i = 0;

    let keyword_style = Style::default().fg(PINK).add_modifier(Modifier::BOLD);
    let comment_style = Style::default()
        .fg(SYN_COMMENT)
        .add_modifier(Modifier::ITALIC);
    let string_style = Style::default().fg(SYN_STRING);
    let number_style = Style::default().fg(GOLD);
    let literal_style = Style::default().fg(ACCENT);
    let fn_style = Style::default().fg(TOOL);
    let type_style = Style::default().fg(LAVENDER);
    let punct_style = Style::default().fg(MUTED);
    let default_style = Style::default().fg(FG);

    while i < chars.len() {
        let ch = chars[i];

        if ch == '\t' {
            push_token(&mut tokens, "    ".to_owned(), default_style);
            i += 1;
            continue;
        }

        // Line comments
        if has_line_comment(lang, &chars, i) {
            let rest: String = chars[i..].iter().collect();
            push_token(&mut tokens, rest.replace('\t', "    "), comment_style);
            break;
        }

        // Inline block comment /* ... */ on a single line
        if matches!(
            lang,
            Lang::Rust | Lang::Js | Lang::Go | Lang::C | Lang::Css | Lang::Sql
        ) && ch == '/'
            && chars.get(i + 1) == Some(&'*')
        {
            let mut end = i + 2;
            while end + 1 < chars.len() && !(chars[end] == '*' && chars[end + 1] == '/') {
                end += 1;
            }
            let stop = if end + 1 < chars.len() {
                end + 2
            } else {
                chars.len()
            };
            let text: String = chars[i..stop].iter().collect();
            push_token(&mut tokens, text, comment_style);
            i = stop;
            continue;
        }

        // HTML tag / comment
        if lang == Lang::Html && ch == '<' {
            if chars.get(i + 1..i + 4) == Some(&['!', '-', '-']) {
                let mut end = i + 4;
                while end + 2 < chars.len()
                    && !(chars[end] == '-' && chars[end + 1] == '-' && chars[end + 2] == '>')
                {
                    end += 1;
                }
                let stop = if end + 2 < chars.len() {
                    end + 3
                } else {
                    chars.len()
                };
                let text: String = chars[i..stop].iter().collect();
                push_token(&mut tokens, text, comment_style);
                i = stop;
                continue;
            }
            let mut end = i + 1;
            while end < chars.len() && chars[end] != '>' {
                end += 1;
            }
            let stop = if end < chars.len() { end + 1 } else { end };
            let text: String = chars[i..stop].iter().collect();
            push_token(&mut tokens, text, fn_style);
            i = stop;
            continue;
        }

        // Rust lifetimes ('a, 'static) vs character literals ('a', '\n')
        if lang == Lang::Rust && ch == '\'' {
            if let Some(next) = chars.get(i + 1).copied() {
                if next != '\\' && (next.is_ascii_alphabetic() || next == '_') {
                    let is_char_lit = chars.get(i + 2) == Some(&'\'');
                    if !is_char_lit {
                        let mut end = i + 2;
                        while end < chars.len()
                            && (chars[end].is_ascii_alphanumeric() || chars[end] == '_')
                        {
                            end += 1;
                        }
                        let text: String = chars[i..end].iter().collect();
                        push_token(&mut tokens, text, literal_style);
                        i = end;
                        continue;
                    }
                }
            }
        }

        // Quoted strings
        if ch == '"' || ch == '\'' || ch == '`' {
            let stop = scan_string(&chars, i, ch);
            let text: String = chars[i..stop].iter().collect();
            if lang == Lang::Json && ch == '"' && followed_by_colon(&chars, stop) {
                push_token(&mut tokens, text, fn_style);
            } else {
                push_token(&mut tokens, text, string_style);
            }
            i = stop;
            continue;
        }

        // Numbers at token boundary
        if ch.is_ascii_digit()
            && (i == 0 || (!chars[i - 1].is_ascii_alphanumeric() && chars[i - 1] != '_'))
        {
            let stop = scan_number(&chars, i);
            let text: String = chars[i..stop].iter().collect();
            push_token(&mut tokens, text, number_style);
            i = stop;
            continue;
        }

        // Identifiers, keywords, types, functions, config keys
        if is_ident_start(ch) {
            let mut end = i + 1;
            while end < chars.len() && is_ident_continue(lang, chars[end]) {
                end += 1;
            }
            let word: String = chars[i..end].iter().collect();
            let style = classify_word(
                lang,
                &word,
                &chars,
                end,
                keyword_style,
                literal_style,
                fn_style,
                type_style,
                default_style,
            );
            push_token(&mut tokens, word, style);
            i = end;
            continue;
        }

        if is_operator_or_punct(ch) {
            push_token(&mut tokens, ch.to_string(), punct_style);
            i += 1;
            continue;
        }

        push_token(&mut tokens, ch.to_string(), default_style);
        i += 1;
    }

    tokens
}

fn push_token(tokens: &mut Vec<(String, Style)>, text: String, style: Style) {
    if let Some((last_text, last_style)) = tokens.last_mut() {
        if *last_style == style {
            last_text.push_str(&text);
            return;
        }
    }
    tokens.push((text, style));
}

fn has_line_comment(lang: Lang, chars: &[char], i: usize) -> bool {
    let ch = chars[i];
    match lang {
        Lang::Rust | Lang::Js | Lang::Go | Lang::C | Lang::Css => {
            ch == '/' && chars.get(i + 1) == Some(&'/')
        }
        Lang::Python | Lang::Shell | Lang::Toml | Lang::Yaml => ch == '#',
        Lang::Sql => ch == '-' && chars.get(i + 1) == Some(&'-'),
        Lang::Json => ch == '/' && chars.get(i + 1) == Some(&'/'),
        Lang::Html | Lang::Plain => false,
    }
}

fn scan_string(chars: &[char], start: usize, quote: char) -> usize {
    let mut i = start + 1;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            i += 2;
            continue;
        }
        if chars[i] == quote {
            return i + 1;
        }
        i += 1;
    }
    chars.len()
}

fn scan_number(chars: &[char], start: usize) -> usize {
    let mut i = start;
    if chars[i] == '0'
        && matches!(
            chars.get(i + 1).copied(),
            Some('x' | 'X' | 'b' | 'B' | 'o' | 'O')
        )
    {
        i += 2;
        while i < chars.len() && (chars[i].is_ascii_hexdigit() || chars[i] == '_') {
            i += 1;
        }
        return i;
    }
    while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
        i += 1;
    }
    if chars.get(i) == Some(&'.') && chars.get(i + 1).is_some_and(|c| c.is_ascii_digit()) {
        i += 1;
        while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
            i += 1;
        }
    }
    if matches!(chars.get(i), Some('e' | 'E')) {
        let mut next = i + 1;
        if matches!(chars.get(next), Some('+' | '-')) {
            next += 1;
        }
        if chars.get(next).is_some_and(|c| c.is_ascii_digit()) {
            i = next;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
                i += 1;
            }
        }
    }
    i
}

fn is_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_'
}

fn is_ident_continue(lang: Lang, ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || (matches!(lang, Lang::Css | Lang::Yaml) && ch == '-')
}

fn followed_by_colon(chars: &[char], mut idx: usize) -> bool {
    while idx < chars.len() && matches!(chars[idx], ' ' | '\t') {
        idx += 1;
    }
    chars.get(idx) == Some(&':')
}

fn followed_by_eq(chars: &[char], mut idx: usize) -> bool {
    while idx < chars.len() && matches!(chars[idx], ' ' | '\t') {
        idx += 1;
    }
    chars.get(idx) == Some(&'=') && chars.get(idx + 1) != Some(&'=')
}

#[allow(clippy::too_many_arguments)]
fn classify_word(
    lang: Lang,
    word: &str,
    chars: &[char],
    end: usize,
    keyword_style: Style,
    literal_style: Style,
    fn_style: Style,
    type_style: Style,
    default_style: Style,
) -> Style {
    if (matches!(lang, Lang::Json | Lang::Yaml) && followed_by_colon(chars, end))
        || (lang == Lang::Toml && followed_by_eq(chars, end))
    {
        return fn_style;
    }
    if is_keyword(lang, word) {
        return keyword_style;
    }
    if is_literal(word) {
        return literal_style;
    }
    if chars.get(end) == Some(&'(')
        || (lang == Lang::Rust && chars.get(end) == Some(&'!') && chars.get(end + 1) == Some(&'('))
    {
        return fn_style;
    }
    if word.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
        return type_style;
    }
    default_style
}

fn is_literal(word: &str) -> bool {
    matches!(
        word,
        "true"
            | "false"
            | "null"
            | "undefined"
            | "None"
            | "Some"
            | "Ok"
            | "Err"
            | "True"
            | "False"
            | "self"
            | "Self"
            | "nil"
            | "NULL"
            | "TRUE"
            | "FALSE"
    )
}

fn is_keyword(lang: Lang, word: &str) -> bool {
    match lang {
        Lang::Rust => matches!(
            word,
            "as" | "async"
                | "await"
                | "break"
                | "const"
                | "continue"
                | "crate"
                | "dyn"
                | "else"
                | "enum"
                | "extern"
                | "fn"
                | "for"
                | "if"
                | "impl"
                | "in"
                | "let"
                | "loop"
                | "match"
                | "mod"
                | "move"
                | "mut"
                | "pub"
                | "ref"
                | "return"
                | "static"
                | "struct"
                | "super"
                | "trait"
                | "type"
                | "unsafe"
                | "use"
                | "where"
                | "while"
        ),
        Lang::Js => matches!(
            word,
            "as" | "async"
                | "await"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "continue"
                | "default"
                | "delete"
                | "do"
                | "else"
                | "enum"
                | "export"
                | "extends"
                | "finally"
                | "for"
                | "from"
                | "function"
                | "if"
                | "implements"
                | "import"
                | "in"
                | "instanceof"
                | "interface"
                | "let"
                | "new"
                | "of"
                | "private"
                | "protected"
                | "public"
                | "readonly"
                | "return"
                | "static"
                | "super"
                | "switch"
                | "this"
                | "throw"
                | "try"
                | "type"
                | "typeof"
                | "var"
                | "void"
                | "while"
                | "yield"
        ),
        Lang::Python => matches!(
            word,
            "and"
                | "as"
                | "assert"
                | "async"
                | "await"
                | "break"
                | "case"
                | "class"
                | "continue"
                | "def"
                | "del"
                | "elif"
                | "else"
                | "except"
                | "finally"
                | "for"
                | "from"
                | "global"
                | "if"
                | "import"
                | "in"
                | "is"
                | "lambda"
                | "match"
                | "nonlocal"
                | "not"
                | "or"
                | "pass"
                | "raise"
                | "return"
                | "try"
                | "while"
                | "with"
                | "yield"
        ),
        Lang::Shell => matches!(
            word,
            "if" | "then"
                | "else"
                | "elif"
                | "fi"
                | "for"
                | "while"
                | "do"
                | "done"
                | "case"
                | "esac"
                | "in"
                | "function"
                | "select"
                | "until"
                | "export"
                | "local"
                | "return"
                | "exit"
                | "set"
                | "unset"
                | "source"
        ),
        Lang::Go => matches!(
            word,
            "break"
                | "case"
                | "chan"
                | "const"
                | "continue"
                | "default"
                | "defer"
                | "else"
                | "fallthrough"
                | "for"
                | "func"
                | "go"
                | "goto"
                | "if"
                | "import"
                | "interface"
                | "map"
                | "package"
                | "range"
                | "return"
                | "select"
                | "struct"
                | "switch"
                | "type"
                | "var"
        ),
        Lang::C => matches!(
            word,
            "auto"
                | "break"
                | "case"
                | "class"
                | "const"
                | "continue"
                | "default"
                | "do"
                | "else"
                | "enum"
                | "extern"
                | "for"
                | "if"
                | "inline"
                | "namespace"
                | "private"
                | "public"
                | "return"
                | "sizeof"
                | "static"
                | "struct"
                | "switch"
                | "template"
                | "typedef"
                | "typename"
                | "using"
                | "virtual"
                | "void"
                | "while"
        ),
        Lang::Sql => {
            let upper = word.to_ascii_uppercase();
            matches!(
                upper.as_str(),
                "SELECT"
                    | "FROM"
                    | "WHERE"
                    | "INSERT"
                    | "INTO"
                    | "VALUES"
                    | "UPDATE"
                    | "SET"
                    | "DELETE"
                    | "CREATE"
                    | "TABLE"
                    | "ALTER"
                    | "DROP"
                    | "JOIN"
                    | "LEFT"
                    | "RIGHT"
                    | "INNER"
                    | "ON"
                    | "AS"
                    | "AND"
                    | "OR"
                    | "NOT"
                    | "IN"
                    | "ORDER"
                    | "BY"
                    | "GROUP"
                    | "LIMIT"
                    | "HAVING"
            )
        }
        Lang::Json | Lang::Toml | Lang::Yaml | Lang::Html | Lang::Css | Lang::Plain => false,
    }
}

fn is_operator_or_punct(ch: char) -> bool {
    matches!(
        ch,
        '+' | '-'
            | '*'
            | '/'
            | '='
            | '!'
            | '<'
            | '>'
            | '&'
            | '|'
            | '^'
            | '%'
            | '('
            | ')'
            | '{'
            | '}'
            | '['
            | ']'
            | ','
            | ';'
            | ':'
            | '.'
            | '?'
            | '~'
    )
}

fn wrap_tokens(tokens: &[(String, Style)], width: usize, rows: &mut Vec<Vec<Span<'static>>>) {
    if tokens.is_empty() {
        rows.push(Vec::new());
        return;
    }
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut cols = 0usize;

    for (text, style) in tokens {
        let mut buf = String::new();
        for ch in text.chars() {
            let w = UnicodeWidthChar::width(ch).unwrap_or(1);
            if cols + w > width && cols > 0 {
                if !buf.is_empty() {
                    current.push(Span::styled(std::mem::take(&mut buf), *style));
                }
                rows.push(std::mem::take(&mut current));
                cols = 0;
            }
            buf.push(ch);
            cols += w;
        }
        if !buf.is_empty() {
            if let Some(last) = current.last_mut() {
                if last.style == *style {
                    let mut merged = last.content.to_string();
                    merged.push_str(&buf);
                    last.content = merged.into();
                    continue;
                }
            }
            current.push(Span::styled(buf, *style));
        }
    }
    if !current.is_empty() {
        rows.push(current);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_rust_keywords_strings_lifetimes_and_comments() {
        let rows = highlight_code_rows(
            "rust",
            "fn greet<'a>(name: &'a str) -> String {\n    // comment\n    \"hello\"\n}",
            80,
        );
        assert_eq!(rows.len(), 4);
        assert!(rows[0]
            .iter()
            .any(|s| s.content == "fn" && s.style.fg == Some(PINK)));
        assert!(rows[0]
            .iter()
            .any(|s| s.content == "'a" && s.style.fg == Some(ACCENT)));
        assert!(rows[0]
            .iter()
            .any(|s| s.content == "String" && s.style.fg == Some(LAVENDER)));
        assert!(rows[1]
            .iter()
            .any(|s| s.content == "// comment" && s.style.fg == Some(SYN_COMMENT)));
        assert!(rows[2]
            .iter()
            .any(|s| s.content == "\"hello\"" && s.style.fg == Some(SYN_STRING)));
    }

    #[test]
    fn highlights_json_keys_and_literals() {
        let rows = highlight_code_rows("json", "{\"name\": \"astmora\", \"ok\": true}", 80);
        assert_eq!(rows.len(), 1);
        assert!(rows[0]
            .iter()
            .any(|s| s.content == "\"name\"" && s.style.fg == Some(TOOL)));
        assert!(rows[0]
            .iter()
            .any(|s| s.content == "\"astmora\"" && s.style.fg == Some(SYN_STRING)));
        assert!(rows[0]
            .iter()
            .any(|s| s.content == "true" && s.style.fg == Some(ACCENT)));
    }

    #[test]
    fn wrapped_string_keeps_string_colour_on_continuation_row() {
        let rows = highlight_code_rows("rs", "let s = \"abcdefghij\";", 12);
        assert!(rows.len() >= 2, "{rows:?}");
        assert!(rows[1]
            .iter()
            .any(|s| s.content.contains('j') && s.style.fg == Some(SYN_STRING)));
    }

    #[test]
    fn intraline_diff_and_syntax_highlight_emphasize_changed_segment_with_hscroll() {
        assert_eq!(lang_from_path("src/runtime/git.rs"), "rust");
        assert_eq!(lang_from_path("web/app.tsx"), "ts");
        assert_eq!(lang_from_path("README.md"), "");

        let (del_r, add_r) = compute_intraline_diff(
            "const LINE_48: i32 = 48;",
            "const LINE_48: i32 = 4800;",
        )
        .expect("should detect surgical numeric edit");
        assert_eq!(del_r, (21, 23));
        assert_eq!(add_r, (21, 25));

        let spans = highlight_diff_line_spans(
            "rust",
            "const LINE_48: i32 = 4800;",
            DIFF_ADD_BG,
            Some(add_r),
            DIFF_ADD_EMPH_BG,
            0,
            60,
            false,
        );
        // `const` highlighted as keyword on base diff bg, `4800` emphasized on DIFF_ADD_EMPH_BG!
        assert!(spans
            .iter()
            .any(|s| s.content == "const" && s.style.fg == Some(PINK) && s.style.bg == Some(DIFF_ADD_BG)));
        assert!(spans
            .iter()
            .any(|s| s.content == "4800" && s.style.bg == Some(DIFF_ADD_EMPH_BG)));

        // Horizontal scroll skips first 6 columns (`const `) cleanly.
        let scrolled = highlight_diff_line_spans(
            "rust",
            "const LINE_48: i32 = 4800;",
            DIFF_ADD_BG,
            None,
            DIFF_ADD_EMPH_BG,
            6,
            12,
            false,
        );
        let text: String = scrolled.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.starts_with("LINE_48"), "got={text:?}");
        assert!(text.ends_with('…'), "expected right-clip indicator, got={text:?}");
    }
}
