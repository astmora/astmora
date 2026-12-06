use std::collections::HashSet;

/// Tokenize mixed Chinese/CJK and ASCII text for **indexing** into SQLite FTS5 (`unicode61`).
///
/// - ASCII words (`a-z0-9_`) are lowercased and kept whole.
/// - Contiguous CJK runs emit all 2-gram shingles PLUS individual CJK characters so both
///   multi-character phrases ("米家网关") and single-character queries ("灯") match accurately.
pub fn tokenize_for_fts(text: &str) -> String {
    tokenize_internal(text, true).join(" ")
}

fn tokenize_internal(text: &str, emit_unigrams_in_runs: bool) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut ascii_buf = String::new();
    let mut cjk_buf: Vec<char> = Vec::new();

    let flush_ascii = |buf: &mut String, out: &mut Vec<String>| {
        if !buf.is_empty() {
            out.push(std::mem::take(buf));
        }
    };
    let flush_cjk = |buf: &mut Vec<char>, out: &mut Vec<String>| {
        if buf.is_empty() {
            return;
        }
        if buf.len() == 1 {
            out.push(buf[0].to_string());
        } else {
            for pair in buf.windows(2) {
                let mut s = String::with_capacity(8);
                s.push(pair[0]);
                s.push(pair[1]);
                out.push(s);
            }
            if emit_unigrams_in_runs {
                for &ch in buf.iter() {
                    out.push(ch.to_string());
                }
            }
        }
        buf.clear();
    };

    for ch in text.chars() {
        if is_cjk(ch) {
            flush_ascii(&mut ascii_buf, &mut tokens);
            cjk_buf.push(ch);
        } else if ch.is_ascii_alphanumeric() || ch == '_' {
            flush_cjk(&mut cjk_buf, &mut tokens);
            ascii_buf.push(ch.to_ascii_lowercase());
        } else {
            flush_ascii(&mut ascii_buf, &mut tokens);
            flush_cjk(&mut cjk_buf, &mut tokens);
        }
    }
    flush_ascii(&mut ascii_buf, &mut tokens);
    flush_cjk(&mut cjk_buf, &mut tokens);

    tokens
}

fn extract_fts_query_parts(query: &str) -> Vec<String> {
    let raw_tokens = tokenize_internal(query, false);
    let mut seen = HashSet::new();
    let mut parts = Vec::new();
    for raw in raw_tokens {
        if raw.is_empty() {
            continue;
        }
        let escaped = raw.replace('"', "\"\"");
        if seen.insert(escaped.clone()) {
            parts.push(format!("\"{escaped}\""));
        }
        if parts.len() >= 16 {
            break;
        }
    }
    parts
}

/// Convert a user/model natural-language query into a safe SQLite FTS5 `MATCH` expression.
/// Uses 2-grams for multi-character CJK words (and 1-gram only for standalone 1-char CJK words)
/// so queries match cleanly without unigram noise.
pub fn build_fts_query(query: &str) -> Option<String> {
    let parts = extract_fts_query_parts(query);
    if parts.is_empty() {
        None
    } else if parts.len() <= 5 {
        Some(parts.join(" AND "))
    } else {
        // Long queries use OR so partial phrase paraphrases still return ranked hits via BM25.
        Some(parts.join(" OR "))
    }
}

/// Convert a natural-language conversational prompt into an OR-joined FTS5 `MATCH` expression
/// so pre-turn recall ranks relevant memories by BM25 without failing on conversational filler.
pub fn build_fts_or_query(query: &str) -> Option<String> {
    let parts = extract_fts_query_parts(query);
    (!parts.is_empty()).then(|| parts.join(" OR "))
}

/// Strict all-terms AND FTS5 `MATCH` expression (capped at 12 terms) so exact multi-word
/// matches receive a clean precision tier above partial OR matches.
pub fn build_fts_and_query(query: &str) -> Option<String> {
    let mut parts = extract_fts_query_parts(query);
    if parts.is_empty() {
        return None;
    }
    parts.truncate(12);
    Some(parts.join(" AND "))
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0xAC00..=0xD7AF
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizes_cjk_bigrams_and_ascii_words() {
        let out = tokenize_for_fts("米家网关 UDP 54321 牛肉面");
        assert!(out.contains("米家"));
        assert!(out.contains("家网"));
        assert!(out.contains("网关"));
        assert!(out.contains("udp"));
        assert!(out.contains("54321"));
        assert!(out.contains("牛肉"));
        assert!(out.contains("肉面"));
    }

    #[test]
    fn builds_safe_fts_query_stripping_operators() {
        let q = build_fts_query("mDNS \"54321\" OR NOT*").expect("query");
        assert!(q.contains("\"mdns\""));
        assert!(q.contains("\"54321\""));
        assert!(build_fts_query("   !!!  ").is_none());
    }
}
