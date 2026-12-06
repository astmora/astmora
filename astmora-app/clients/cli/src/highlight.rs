//! Zero-dependency syntax highlighter for fenced code blocks.

use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use unicode_width::UnicodeWidthChar;

use crate::theme::*;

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
}
