use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::schema::KbTocEntry;

#[derive(Clone, Debug)]
pub struct ParsedSection {
    pub local_idx: usize,
    pub parent_local_idx: Option<usize>,
    pub heading_path: String,
    pub level: usize,
    pub l0_summary: String,
    pub content: String,
    pub line_start: usize,
    pub line_end: usize,
}

#[derive(Clone, Debug)]
pub struct ParsedDocument {
    pub title: String,
    pub content_hash: String,
    pub l0_abstract: String,
    pub l1_overview: String,
    pub sections: Vec<ParsedSection>,
    pub entities: Vec<(String, String)>,
}

pub fn sha256_hex(raw: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// PageIndex-inspired hierarchical document parser:
/// - Preserves Markdown heading trees (`#`..`######`), fenced code blocks, and tables intact.
/// - Splits oversized sections cleanly on blank-line paragraph boundaries while keeping parent links.
/// - Produces OpenViking-style L0 abstract (~100 tokens), L1 overview (~400-800 tokens), and exact
///   1-based `line_start..line_end` ranges for deterministic citation.
pub fn parse_hierarchical_document(title_hint: &str, raw: &str) -> ParsedDocument {
    let normalized = raw.replace("\r\n", "\n");
    let content_hash = sha256_hex(normalized.trim());
    let lines: Vec<&str> = normalized.lines().collect();

    let mut doc_title = title_hint.trim().to_owned();
    let mut sections: Vec<ParsedSection> = Vec::new();
    // Stack of `(heading_level, heading_title, section_idx)`.
    let mut heading_stack: Vec<(usize, String, usize)> = Vec::new();

    struct OpenBlock {
        heading_path: String,
        level: usize,
        parent_idx: Option<usize>,
        line_start: usize,
        buf: Vec<String>,
    }

    let mut current: Option<OpenBlock> = None;
    let mut in_fence = false;

    let flush_block = |block: OpenBlock, out: &mut Vec<ParsedSection>, line_end: usize| {
        let joined = block.buf.join("\n");
        let trimmed = joined.trim();
        if trimmed.is_empty() && !out.is_empty() {
            return;
        }
        // Split very long sections (> 2800 chars) on paragraph OR hard-line boundaries
        // with ~220-char sliding overlap so dense PDF/log extracts never collapse into giant chunks
        // and cross-boundary conclusions stay intact.
        if trimmed.chars().count() <= 2800 {
            let idx = out.len();
            out.push(ParsedSection {
                local_idx: idx,
                parent_local_idx: block.parent_idx,
                heading_path: block.heading_path,
                level: block.level,
                l0_summary: summarize_l0(trimmed, 180),
                content: trimmed.to_owned(),
                line_start: block.line_start,
                line_end: line_end.max(block.line_start),
            });
            return;
        }
        const TARGET_CHUNK_CHARS: usize = 2400;
        const HARD_CHUNK_CHARS: usize = 3000;
        const OVERLAP_CHARS: usize = 220;

        let mut chunk_start = block.line_start;
        let mut chunk_lines: Vec<String> = Vec::new();
        let mut chunk_chars = 0usize;
        let mut part = 1usize;
        for (offset, l) in block.buf.iter().enumerate() {
            let l_chars = l.chars().count() + 1;
            let at_para_break =
                chunk_chars + l_chars > TARGET_CHUNK_CHARS && !chunk_lines.is_empty() && l.trim().is_empty();
            let at_hard_limit =
                chunk_chars + l_chars > HARD_CHUNK_CHARS && !chunk_lines.is_empty();
            if at_para_break || at_hard_limit {
                let text = chunk_lines.join("\n");
                let idx = out.len();
                out.push(ParsedSection {
                    local_idx: idx,
                    parent_local_idx: block.parent_idx,
                    heading_path: format!("{} (Part {part})", block.heading_path),
                    level: block.level,
                    l0_summary: summarize_l0(text.trim(), 180),
                    content: text.trim().to_owned(),
                    line_start: chunk_start,
                    line_end: (block.line_start + offset).max(chunk_start),
                });
                part += 1;

                // Seed the next chunk with up to ~220 trailing chars from the previous chunk for overlap.
                let mut overlap_lines: Vec<String> = Vec::new();
                let mut overlap_len = 0usize;
                for prev_line in chunk_lines.iter().rev() {
                    let pt = prev_line.trim();
                    if pt.is_empty() {
                        continue;
                    }
                    let plen = prev_line.chars().count() + 1;
                    if overlap_len + plen > OVERLAP_CHARS && !overlap_lines.is_empty() {
                        break;
                    }
                    overlap_lines.push(prev_line.clone());
                    overlap_len += plen;
                }
                overlap_lines.reverse();
                chunk_lines = overlap_lines;
                chunk_chars = overlap_len;
                chunk_start = block.line_start + offset + 1;
                if at_hard_limit {
                    chunk_lines.push(l.clone());
                    chunk_chars += l_chars;
                }
            } else {
                chunk_lines.push(l.clone());
                chunk_chars += l_chars;
            }
        }
        if !chunk_lines.is_empty() {
            let text = chunk_lines.join("\n");
            if !text.trim().is_empty() {
                let idx = out.len();
                let hp = if part > 1 {
                    format!("{} (Part {part})", block.heading_path)
                } else {
                    block.heading_path
                };
                out.push(ParsedSection {
                    local_idx: idx,
                    parent_local_idx: block.parent_idx,
                    heading_path: hp,
                    level: block.level,
                    l0_summary: summarize_l0(text.trim(), 180),
                    content: text.trim().to_owned(),
                    line_start: chunk_start,
                    line_end: line_end.max(chunk_start),
                });
            }
        }
    };

    for (idx0, line) in lines.iter().enumerate() {
        let line_no = idx0 + 1;
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
        }
        if !in_fence {
            if let Some((lvl, heading_text)) = parse_md_heading(trimmed) {
                if lvl == 1 && doc_title.is_empty() {
                    doc_title = heading_text.clone();
                }
                if let Some(open) = current.take() {
                    flush_block(open, &mut sections, line_no.saturating_sub(1));
                }
                while let Some((top_lvl, _, _)) = heading_stack.last() {
                    if *top_lvl >= lvl {
                        heading_stack.pop();
                    } else {
                        break;
                    }
                }
                let parent_idx = heading_stack.last().map(|(_, _, sidx)| *sidx);
                let mut path_parts: Vec<&str> =
                    heading_stack.iter().map(|(_, t, _)| t.as_str()).collect();
                path_parts.push(heading_text.as_str());
                let heading_path = path_parts.join(" > ");
                let next_idx = sections.len();
                heading_stack.push((lvl, heading_text, next_idx));
                current = Some(OpenBlock {
                    heading_path,
                    level: lvl,
                    parent_idx,
                    line_start: line_no,
                    buf: vec![(*line).to_owned()],
                });
                continue;
            }
        }
        if let Some(ref mut open) = current {
            open.buf.push((*line).to_owned());
        } else {
            let root_name = if doc_title.is_empty() {
                "Overview".to_owned()
            } else {
                doc_title.clone()
            };
            current = Some(OpenBlock {
                heading_path: root_name,
                level: 1,
                parent_idx: None,
                line_start: line_no,
                buf: vec![(*line).to_owned()],
            });
        }
    }

    if let Some(open) = current.take() {
        flush_block(open, &mut sections, lines.len().max(1));
    }

    if doc_title.is_empty() {
        doc_title = "Untitled Document".to_owned();
    }
    if sections.is_empty() {
        sections.push(ParsedSection {
            local_idx: 0,
            parent_local_idx: None,
            heading_path: doc_title.clone(),
            level: 1,
            l0_summary: summarize_l0(&normalized, 180),
            content: normalized.trim().to_owned(),
            line_start: 1,
            line_end: lines.len().max(1),
        });
    }

    let l0_abstract = build_doc_l0(&doc_title, &sections);
    let l1_overview = build_doc_l1(&doc_title, &sections);
    let entities = extract_entities_from_text(&format!("{doc_title}\n{normalized}"));

    ParsedDocument {
        title: doc_title,
        content_hash,
        l0_abstract,
        l1_overview,
        sections,
        entities,
    }
}

fn parse_md_heading(line: &str) -> Option<(usize, String)> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = line.get(hashes..)?;
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let text = rest.trim().trim_end_matches('#').trim();
    if text.is_empty() {
        None
    } else {
        Some((hashes, text.to_owned()))
    }
}

pub fn summarize_l0(text: &str, max_chars: usize) -> String {
    let mut clean_lines = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with("```") || t.starts_with("---") {
            continue;
        }
        clean_lines.push(t.trim_start_matches('#').trim());
        if clean_lines.len() >= 4 {
            break;
        }
    }
    let joined = clean_lines.join(" · ");
    let mut out: String = joined.chars().take(max_chars).collect();
    if joined.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn build_doc_l0(title: &str, sections: &[ParsedSection]) -> String {
    let headings: Vec<&str> = sections
        .iter()
        .take(5)
        .map(|s| {
            s.heading_path
                .rsplit(" > ")
                .next()
                .unwrap_or(s.heading_path.as_str())
        })
        .collect();
    let first_summary = sections
        .first()
        .map(|s| s.l0_summary.as_str())
        .unwrap_or("");
    let raw = if headings.len() > 1 {
        format!("{title}: [{}] {}", headings.join(", "), first_summary)
    } else {
        format!("{title}: {first_summary}")
    };
    let mut out: String = raw.chars().take(240).collect();
    if raw.chars().count() > 240 {
        out.push('…');
    }
    out
}

fn build_doc_l1(title: &str, sections: &[ParsedSection]) -> String {
    let mut lines = vec![format!("# {title} (L1 Overview)")];
    for s in sections.iter().take(24) {
        lines.push(format!(
            "- {} (L{}-{}): {}",
            s.heading_path, s.line_start, s.line_end, s.l0_summary
        ));
    }
    let joined = lines.join("\n");
    joined.chars().take(3200).collect()
}

/// Lightweight deterministic entity extractor used on both Memory items and KB documents
/// so shared entities automatically link Memory <-> Knowledge Base in `entity_edges`.
pub fn extract_entities_from_text(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut push_unique = |name: String, kind: &str| {
        let clean = name.trim().trim_matches(|c: char| {
            matches!(
                c,
                '`' | '"' | '\'' | '(' | ')' | '[' | ']' | ',' | '.' | ':' | ';'
            )
        });
        if clean.len() < 2 || clean.len() > 64 {
            return;
        }
        let norm = clean.to_ascii_lowercase();
        if norm.starts_with("doc_")
            || norm.starts_with("mem_")
            || norm.starts_with("ep_")
            || norm.starts_with("sec_")
            || norm.starts_with("ent_")
            || norm.starts_with("edge_")
            || norm.starts_with("snap_")
            || norm.starts_with("conf_")
        {
            return;
        }
        if matches!(
            norm.as_str(),
            "the"
                | "and"
                | "for"
                | "with"
                | "from"
                | "this"
                | "that"
                | "true"
                | "false"
                | "null"
                | "http"
                | "https"
                | "user_explicit"
                | "tool_verified"
                | "inferred"
                | "needs_review"
                | "1-hop"
                | "2-hop"
                | "full-text"
        ) {
            return;
        }
        if !out.iter().any(|(n, _)| n.eq_ignore_ascii_case(clean)) {
            out.push((clean.to_owned(), kind.to_owned()));
        }
    };

    // 0. Markdown [[WikiLink]] or [[Target|Alias]] explicit links
    let mut wiki_cur = text;
    while let Some(s) = wiki_cur.find("[[") {
        let after = &wiki_cur[s + 2..];
        let Some(e) = after.find("]]") else { break };
        let inner = after[..e].split('|').next().unwrap_or("").trim();
        if !inner.is_empty() && !inner.contains('\n') && inner.chars().count() <= 48 {
            push_unique(inner.to_owned(), classify_entity_kind(inner));
        }
        wiki_cur = &after[e + 2..];
    }

    // 1. Backticked code symbols / filenames / services (e.g. `astmora-server`, `WORK-M`, `server-184`, `8000`)
    let mut rest = text;
    while let Some(start) = rest.find('`') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('`') else {
            break;
        };
        let token = after[..end].trim();
        if !token.is_empty()
            && !token.contains('\n')
            && token.len() <= 48
            && token.split_whitespace().count() <= 2
        {
            let kind = classify_entity_kind(token);
            push_unique(token.to_owned(), kind);
        }
        rest = &after[end + 1..];
    }

    // 2. Hyphenated / snake_case / CamelCase / technical acronyms & filenames
    //    (e.g. astmora-mind, AstmoraMind, SQLite, FTS5, WAL, busy_timeout, server-184, WORK-M).
    for raw_tok in text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '`' | '"'
                    | '\''
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | ','
                    | ';'
                    | '|'
                    | '+'
                    | '='
                    | '，'
                    | '。'
                    | '：'
                    | '；'
                    | '（'
                    | '）'
                    | '《'
                    | '》'
                    | '「'
                    | '」'
                    | '、'
                    | '！'
                    | '？'
            )
    }) {
        let tok = raw_tok.trim_matches(|c: char| matches!(c, '.' | ':' | '/' | '-' | '_'));
        if tok.len() < 2 || tok.len() > 48 {
            continue;
        }
        if tok.starts_with("http://") || tok.starts_with("https://") {
            continue;
        }
        let ascii_ident = tok
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
        let has_alpha = tok.bytes().any(|b| b.is_ascii_alphabetic());
        if !ascii_ident || !has_alpha {
            continue;
        }
        let has_hyphen = tok.contains('-');
        let has_underscore = tok.contains('_');
        let is_file = tok.ends_with(".rs")
            || tok.ends_with(".tsx")
            || tok.ends_with(".ts")
            || tok.ends_with(".md")
            || tok.ends_with(".service")
            || tok.ends_with(".toml")
            || tok.ends_with(".json");

        // CamelCase / PascalCase with internal uppercase transition (e.g. AstmoraMind, SQLite, EntityGraph, FastAPI)
        let bytes = tok.as_bytes();
        let is_camel_or_mixed = tok.len() >= 4
            && bytes.iter().any(|b| b.is_ascii_uppercase())
            && bytes.iter().any(|b| b.is_ascii_lowercase())
            && bytes.windows(2).any(|w| {
                (w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase())
                    || (w[0].is_ascii_uppercase()
                        && w[1].is_ascii_uppercase()
                        && bytes.iter().any(|b| b.is_ascii_lowercase()))
            });

        // Technical ALL_CAPS acronyms (e.g. FTS5, WAL, LLM, MCP, BM25, SQL, RAG, KV)
        let alpha_count = bytes.iter().filter(|b| b.is_ascii_alphabetic()).count();
        let is_acronym = tok.len() >= 3
            && tok.len() <= 12
            && alpha_count >= 2
            && bytes
                .iter()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            && !matches!(
                tok,
                "THE"
                    | "AND"
                    | "FOR"
                    | "NOT"
                    | "ALL"
                    | "NEW"
                    | "USE"
                    | "RUN"
                    | "SET"
                    | "GET"
                    | "ADD"
                    | "TODO"
                    | "NOTE"
            );

        if (tok.len() >= 3 && (has_hyphen || has_underscore || is_file))
            || is_camel_or_mixed
            || is_acronym
        {
            push_unique(tok.to_owned(), classify_entity_kind(tok));
        }
    }

    // 3. Explicit Chinese quoted titles `《...》`
    let mut cur = text;
    while let Some(s) = cur.find('《') {
        let after = &cur[s + '《'.len_utf8()..];
        let Some(e) = after.find('》') else { break };
        let title = after[..e].trim();
        if !title.is_empty() && title.chars().count() <= 32 {
            push_unique(title.to_owned(), "document");
        }
        cur = &after[e + '》'.len_utf8()..];
    }

    // 4. Concise bolded CJK / mixed terms (`**米家网关**`, `**会员钱包**`) so Chinese work & life
    //    notes link naturally in the knowledge graph and cross-layer memory caveats.
    let mut bold_cur = text;
    while let Some(s) = bold_cur.find("**") {
        let after = &bold_cur[s + 2..];
        let Some(e) = after.find("**") else { break };
        let term = after[..e].trim();
        let char_len = term.chars().count();
        let has_cjk = term
            .chars()
            .any(|c| matches!(c as u32, 0x3400..=0x9FFF | 0xF900..=0xFAFF));
        let looks_like_sentence = term.contains('\n')
            || term.contains('。')
            || term.contains('，')
            || term.contains('：')
            || term.contains(':')
            || term.starts_with('[');
        if has_cjk && (2..=16).contains(&char_len) && !looks_like_sentence {
            push_unique(term.to_owned(), "concept");
        }
        bold_cur = &after[e + 2..];
    }

    out.truncate(16);
    out
}

fn classify_entity_kind(tok: &str) -> &'static str {
    let low = tok.to_ascii_lowercase();
    if low.ends_with(".service")
        || low.contains("server")
        || low.contains("daemon")
        || low.contains("gateway")
    {
        "service"
    } else if low.ends_with(".rs")
        || low.ends_with(".tsx")
        || low.ends_with(".ts")
        || low.ends_with(".md")
        || low.ends_with(".toml")
    {
        "file"
    } else if low.starts_with("astmora-") || low.starts_with("mora") {
        "project"
    } else if tok
        .chars()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '-')
        && tok.contains('-')
    {
        "device"
    } else {
        "concept"
    }
}

pub fn build_toc_entries(sections: &[super::schema::KbSection]) -> Vec<KbTocEntry> {
    sections
        .iter()
        .map(|s| KbTocEntry {
            section_id: s.id.clone(),
            heading_path: s.heading_path.clone(),
            level: s.level,
            line_start: s.line_start,
            line_end: s.line_end,
            l0_summary: s.l0_summary.clone(),
        })
        .collect()
}

/// Collect readable text/markdown/code files from a local directory for `kb sync-dir`.
pub fn collect_syncable_files(root: &Path, max_files: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk_dir(root, &mut out, max_files);
    out.sort();
    out
}

fn walk_dir(dir: &Path, out: &mut Vec<PathBuf>, max_files: usize) {
    if out.len() >= max_files {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= max_files {
            break;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.')
            || matches!(
                name.as_str(),
                "target" | "node_modules" | "dist" | "build" | "__pycache__" | ".git"
            )
        {
            continue;
        }
        if path.is_dir() {
            walk_dir(&path, out, max_files);
        } else if is_supported_doc_ext(&path) {
            if let Ok(meta) = entry.metadata() {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                let max_bytes = if super::doc_extract::is_rich_extractable_ext(&ext) {
                    16 * 1024 * 1024
                } else {
                    512 * 1024
                };
                if meta.len() <= max_bytes {
                    out.push(path);
                }
            }
        }
    }
}

fn is_supported_doc_ext(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "md" | "markdown"
            | "txt"
            | "rst"
            | "adoc"
            | "yaml"
            | "yml"
            | "toml"
            | "json"
            | "docx"
            | "xlsx"
            | "pptx"
            | "xmind"
            | "pdf"
            | "html"
            | "htm"
            | "csv"
            | "tsv"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_dense_section_without_blank_lines_splits_with_sliding_overlap() {
        // 120 dense lines (~6000 chars) with ZERO blank lines (e.g. extracted PDF/log text)
        let mut raw = String::from("# Dense Report\n");
        for i in 0..120 {
            raw.push_str(&format!(
                "Line {i:03}: billing reconciliation invariant token_{i:03} verified on cluster.\n"
            ));
        }
        let parsed = parse_hierarchical_document("Dense Report", &raw);
        assert!(
            parsed.sections.len() >= 2,
            "dense text without blank lines must still split into bounded chunks: got {}",
            parsed.sections.len()
        );
        // Verify sliding overlap carries trailing context into the next part.
        let p1_last = parsed.sections[0].content.lines().last().unwrap_or("");
        assert!(
            parsed.sections[1].content.contains(p1_last),
            "expected sliding overlap between Part 1 tail and Part 2 head"
        );
    }
}
