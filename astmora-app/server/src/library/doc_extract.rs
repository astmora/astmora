use std::{path::Path, time::Duration};

use serde_json::Value;

use crate::files_ext::archive::preview_office_file;

/// Structured Markdown extracted from non-Markdown document formats (DOCX / XLSX / PPTX / XMIND /
/// PDF / HTML / CSV) so they enter `kb_sections` with heading trees, tables, and page/slide/sheet anchors.
#[derive(Clone, Debug)]
pub struct ExtractedDocument {
    pub title: String,
    pub markdown: String,
    pub format: String,
}

/// Returns true if `path` is a rich binary/structured document format handled by `doc_extract`.
pub fn is_rich_extractable_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "docx" | "xlsx" | "pptx" | "xmind" | "pdf" | "html" | "htm" | "csv" | "tsv"
    )
}

/// Extract a rich document file on disk into structured Markdown headings/tables/pages suitable
/// for `parse_hierarchical_document` and `MindStore::ingest_document`.
pub async fn extract_file_to_markdown(path: &Path) -> Result<ExtractedDocument, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let fallback_title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Untitled Document")
        .to_owned();

    match ext.as_str() {
        "docx" | "xlsx" | "pptx" | "xmind" => {
            let p = path.to_path_buf();
            let preview = tokio::task::spawn_blocking(move || preview_office_file(&p))
                .await
                .map_err(|e| format!("office extract task join: {e}"))??;
            let md = render_office_preview_markdown(&fallback_title, &preview)?;
            Ok(ExtractedDocument {
                title: fallback_title,
                markdown: md,
                format: ext,
            })
        }
        "pdf" => {
            let md = extract_pdf_to_markdown(path, &fallback_title).await?;
            Ok(ExtractedDocument {
                title: fallback_title,
                markdown: md,
                format: "pdf".to_owned(),
            })
        }
        "html" | "htm" => {
            let raw = tokio::fs::read_to_string(path)
                .await
                .map_err(|e| format!("read html '{}': {e}", path.display()))?;
            let (title, md) = html_to_markdown(&raw, &fallback_title);
            Ok(ExtractedDocument {
                title,
                markdown: md,
                format: "html".to_owned(),
            })
        }
        "csv" | "tsv" => {
            let raw = tokio::fs::read_to_string(path)
                .await
                .map_err(|e| format!("read csv '{}': {e}", path.display()))?;
            let delim = if ext == "tsv" { '\t' } else { ',' };
            let md = tabular_text_to_markdown(&fallback_title, &raw, delim);
            Ok(ExtractedDocument {
                title: fallback_title,
                markdown: md,
                format: ext,
            })
        }
        _ => Err(format!("unsupported rich document format: .{ext}")),
    }
}

pub fn render_office_preview_markdown(title: &str, preview: &Value) -> Result<String, String> {
    let kind = preview.get("kind").and_then(Value::as_str).unwrap_or("");
    let mut md = format!("# {title}\n\n");
    match kind {
        "docx" => {
            let blocks = preview
                .get("blocks")
                .and_then(Value::as_array)
                .ok_or_else(|| "docx preview missing blocks".to_owned())?;
            for block in blocks {
                let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                match btype {
                    "heading" => {
                        let lvl = block
                            .get("level")
                            .and_then(Value::as_u64)
                            .unwrap_or(2)
                            .clamp(1, 6) as usize;
                        // Shift down by 1 so doc title stays H1 and Word Heading1 becomes H2.
                        let md_lvl = (lvl + 1).min(6);
                        let text = block
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim();
                        if !text.is_empty() {
                            md.push_str(&format!("{} {text}\n\n", "#".repeat(md_lvl)));
                        }
                    }
                    "paragraph" => {
                        let text = block
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim();
                        if !text.is_empty() {
                            md.push_str(text);
                            md.push_str("\n\n");
                        }
                    }
                    "table" => {
                        if let Some(rows) = block.get("rows").and_then(Value::as_array) {
                            md.push_str(&render_json_table(rows));
                            md.push('\n');
                        }
                    }
                    _ => {}
                }
            }
        }
        "xlsx" => {
            let sheets = preview
                .get("sheets")
                .and_then(Value::as_array)
                .ok_or_else(|| "xlsx preview missing sheets".to_owned())?;
            for sheet in sheets {
                let sname = sheet.get("name").and_then(Value::as_str).unwrap_or("Sheet");
                let total_rows = sheet.get("total_rows").and_then(Value::as_u64).unwrap_or(0);
                md.push_str(&format!("## Sheet: {sname} ({total_rows} rows)\n\n"));
                if let Some(rows) = sheet.get("rows").and_then(Value::as_array) {
                    md.push_str(&render_json_table(rows));
                    md.push('\n');
                }
            }
        }
        "pptx" => {
            let slides = preview
                .get("slides")
                .and_then(Value::as_array)
                .ok_or_else(|| "pptx preview missing slides".to_owned())?;
            for slide in slides {
                let idx = slide.get("index").and_then(Value::as_u64).unwrap_or(1);
                let stitle = slide
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("Slide");
                md.push_str(&format!("## Slide {idx}: {stitle}\n\n"));
                if let Some(bullets) = slide.get("bullets").and_then(Value::as_array) {
                    for b in bullets {
                        if let Some(txt) = b.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                            md.push_str(&format!("- {txt}\n"));
                        }
                    }
                    md.push('\n');
                }
            }
        }
        "xmind" => {
            if let Some(root) = preview.get("root") {
                render_xmind_node(root, 0, &mut md);
            }
        }
        other => return Err(format!("unsupported office preview kind: '{other}'")),
    }
    if md.trim().lines().count() <= 1 {
        return Err("extracted office document contains no readable text".to_owned());
    }
    Ok(md)
}

fn render_xmind_node(node: &Value, depth: usize, out: &mut String) {
    if depth > 12 {
        return;
    }
    let title = node
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if !title.is_empty() {
        match depth {
            0 => {}
            1 => out.push_str(&format!("## {title}\n\n")),
            2 => out.push_str(&format!("### {title}\n\n")),
            _ => {
                let indent = "  ".repeat(depth.saturating_sub(3));
                out.push_str(&format!("{indent}- {title}\n"));
            }
        }
    }
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for child in children {
            render_xmind_node(child, depth + 1, out);
        }
        if depth == 2 && !children.is_empty() {
            out.push('\n');
        }
    }
}

fn render_json_table(rows: &[Value]) -> String {
    let parsed_rows: Vec<Vec<String>> = rows
        .iter()
        .filter_map(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|c| c.as_str().unwrap_or("").to_owned())
                .collect::<Vec<_>>()
        })
        .filter(|r| r.iter().any(|c| !c.trim().is_empty()))
        .collect();
    render_markdown_table(parsed_rows, 200)
}

fn render_markdown_table(rows: Vec<Vec<String>>, max_rows: usize) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let col_count = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let mut out = String::new();
    for (idx, mut row) in rows.into_iter().take(max_rows).enumerate() {
        row.resize(col_count, String::new());
        let escaped: Vec<String> = row
            .into_iter()
            .map(|c| {
                c.replace('|', "\\|")
                    .replace(['\r', '\n'], " ")
                    .trim()
                    .to_owned()
            })
            .collect();
        out.push_str("| ");
        out.push_str(&escaped.join(" | "));
        out.push_str(" |\n");
        if idx == 0 {
            out.push_str("| ");
            out.push_str(&vec!["---"; col_count].join(" | "));
            out.push_str(" |\n");
        }
    }
    out
}

async fn extract_pdf_to_markdown(path: &Path, title: &str) -> Result<String, String> {
    // 1. Prefer `pdftotext` (poppler-utils): fast, preserves page breaks (`\x0c`) for exact page sections.
    let pdftotext_out = tokio::time::timeout(
        Duration::from_secs(15),
        tokio::process::Command::new("pdftotext")
            .arg("-layout")
            .arg(path)
            .arg("-")
            .output(),
    )
    .await;

    let raw_pages_text = match pdftotext_out {
        Ok(Ok(out)) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            if !text.trim().is_empty() {
                Some(text)
            } else {
                None
            }
        }
        _ => None,
    };

    // 2. Fallback to `python3` (`pypdf` / `pypdf2` / `fitz`) if `pdftotext` is unavailable.
    let raw_pages_text = match raw_pages_text {
        Some(t) => t,
        None => {
            const PY_SCRIPT: &str = r#"
import sys
p = sys.argv[1]
pages = []
try:
    import fitz
    doc = fitz.open(p)
    pages = [page.get_text("text") or "" for page in doc]
except Exception:
    try:
        from pypdf import PdfReader
        reader = PdfReader(p)
        pages = [page.extract_text() or "" for page in reader.pages]
    except Exception:
        from PyPDF2 import PdfReader
        reader = PdfReader(p)
        pages = [page.extract_text() or "" for page in reader.pages]
sys.stdout.write("\x0c".join(pages))
"#;
            let py_out = tokio::time::timeout(
                Duration::from_secs(15),
                tokio::process::Command::new("python3")
                    .arg("-c")
                    .arg(PY_SCRIPT)
                    .arg(path)
                    .output(),
            )
            .await
            .map_err(|_| "pdf text extraction timed out (15s)".to_owned())?
            .map_err(|e| {
                format!("pdf text extraction failed (need pdftotext or python3 pypdf): {e}")
            })?;
            if !py_out.status.success() {
                return Err("pdf text extraction unavailable (install poppler-utils `pdftotext` or `pypdf`)".to_owned());
            }
            String::from_utf8_lossy(&py_out.stdout).to_string()
        }
    };

    let mut md = format!("# {title}\n\n");
    let mut non_empty_pages = 0usize;
    for (idx, page) in raw_pages_text.split('\x0c').enumerate() {
        let cleaned = collapse_blank_lines(page);
        if cleaned.is_empty() {
            continue;
        }
        non_empty_pages += 1;
        md.push_str(&format!("## Page {}\n\n{cleaned}\n\n", idx + 1));
    }
    if non_empty_pages == 0 {
        return Err(
            "PDF contains no extractable text layer (scanned image PDF requires OCR)".to_owned(),
        );
    }
    Ok(md)
}

fn collapse_blank_lines(text: &str) -> String {
    let mut lines = Vec::new();
    let mut prev_blank = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !prev_blank && !lines.is_empty() {
                lines.push(String::new());
                prev_blank = true;
            }
        } else {
            lines.push(trimmed.to_owned());
            prev_blank = false;
        }
    }
    lines.join("\n").trim().to_owned()
}

/// Lightweight deterministic HTML -> structured Markdown converter preserving headings & paragraphs
/// while stripping `<script>`, `<style>`, `<svg>`, and `<noscript>` blocks.
pub fn html_to_markdown(raw: &str, fallback_title: &str) -> (String, String) {
    let title = extract_html_tag_inner(raw, "title")
        .map(|t| decode_html_entities(t.trim()))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| fallback_title.to_owned());

    let mut cleaned = strip_html_blocks(raw, &["script", "style", "noscript", "svg"]);
    // Convert structural heading & block tags into Markdown markers before stripping remaining tags.
    for (open, close, prefix) in [
        ("<h1", "</h1>", "\n\n## "),
        ("<h2", "</h2>", "\n\n## "),
        ("<h3", "</h3>", "\n\n### "),
        ("<h4", "</h4>", "\n\n#### "),
        ("<li", "</li>", "\n- "),
        ("<p", "</p>", "\n\n"),
        ("<tr", "</tr>", "\n"),
        ("<div", "</div>", "\n"),
        ("<br", "", "\n"),
    ] {
        cleaned = inject_block_marker(&cleaned, open, prefix);
        if !close.is_empty() {
            cleaned = replace_case_insensitive_ascii(&cleaned, close, "\n");
        }
    }

    let plain = strip_all_html_tags(&cleaned);
    let decoded = decode_html_entities(&plain);
    let body = collapse_blank_lines(&decoded);
    let md = format!("# {title}\n\n{body}\n");
    (title, md)
}

pub fn tabular_text_to_markdown(title: &str, raw: &str, delim: char) -> String {
    let mut md = format!("# {title}\n\n## Table Data\n\n");
    let rows: Vec<Vec<String>> = raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(300)
        .map(|l| parse_delimited_line(l, delim))
        .collect();
    md.push_str(&render_markdown_table(rows, 300));
    md
}

fn parse_delimited_line(line: &str, delim: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' && cur.is_empty() {
            in_quotes = true;
        } else if c == delim {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    out.push(cur);
    out
}

fn extract_html_tag_inner<'a>(raw: &'a str, tag: &str) -> Option<&'a str> {
    let low = raw.to_ascii_lowercase();
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let s = low.find(&open)?;
    let gt = low[s..].find('>')? + s + 1;
    let e = low[gt..].find(&close)? + gt;
    raw.get(gt..e)
}

fn strip_html_blocks(raw: &str, tags: &[&str]) -> String {
    let mut cur = raw.to_owned();
    for tag in tags {
        let open = format!("<{tag}");
        let close = format!("</{tag}>");
        loop {
            let low = cur.to_ascii_lowercase();
            let Some(s) = low.find(&open) else {
                break;
            };
            if let Some(e_rel) = low[s..].find(&close) {
                cur.replace_range(s..s + e_rel + close.len(), " ");
            } else {
                cur.replace_range(s.., " ");
                break;
            }
        }
    }
    cur
}

fn inject_block_marker(raw: &str, open_prefix: &str, marker: &str) -> String {
    let low = raw.to_ascii_lowercase();
    let mut out = String::with_capacity(raw.len() + 64);
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find(open_prefix) {
        let start = pos + rel;
        let next_byte = low.as_bytes().get(start + open_prefix.len()).copied();
        let is_tag_boundary = matches!(next_byte, Some(b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/'));
        if is_tag_boundary {
            if let Some(gt_rel) = low[start..].find('>') {
                out.push_str(&raw[pos..start]);
                out.push_str(marker);
                pos = start + gt_rel + 1;
                continue;
            }
        }
        out.push_str(&raw[pos..start + open_prefix.len()]);
        pos = start + open_prefix.len();
    }
    out.push_str(&raw[pos..]);
    out
}

fn replace_case_insensitive_ascii(raw: &str, needle: &str, repl: &str) -> String {
    let low = raw.to_ascii_lowercase();
    let n_low = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(raw.len());
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find(&n_low) {
        let start = pos + rel;
        out.push_str(&raw[pos..start]);
        out.push_str(repl);
        pos = start + needle.len();
    }
    out.push_str(&raw[pos..]);
    out
}

fn strip_all_html_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn decode_html_entities(s: &str) -> String {
    s.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn renders_docx_xlsx_pptx_html_and_csv_into_structured_markdown_trees() {
        let docx_preview = json!({
            "kind": "docx",
            "blocks": [
                {"type": "heading", "level": 1, "text": "部署架构"},
                {"type": "paragraph", "text": "核心网关监听 8443 端口。"},
                {"type": "table", "rows": [["服务", "端口"], ["gateway", "8443"]]}
            ]
        });
        let docx_md = render_office_preview_markdown("设计方案", &docx_preview).unwrap();
        assert!(docx_md.contains("## 部署架构"));
        assert!(docx_md.contains("| gateway | 8443 |"));

        let xlsx_preview = json!({
            "kind": "xlsx",
            "sheets": [
                {"name": "Hosts", "total_rows": 2, "rows": [["Node", "GPU"], ["workstation-88", "Vulkan0"]]}
            ]
        });
        let xlsx_md = render_office_preview_markdown("节点清单", &xlsx_preview).unwrap();
        assert!(xlsx_md.contains("## Sheet: Hosts"));
        assert!(xlsx_md.contains("| workstation-88 | Vulkan0 |"));

        let pptx_preview = json!({
            "kind": "pptx",
            "slides": [
                {"index": 1, "title": "Q4 Roadmap", "bullets": ["Ship Reranker", "Ship Sleep Reflection"]}
            ]
        });
        let pptx_md = render_office_preview_markdown("路线图", &pptx_preview).unwrap();
        assert!(pptx_md.contains("## Slide 1: Q4 Roadmap"));
        assert!(pptx_md.contains("- Ship Reranker"));

        let (htitle, hmd) = html_to_markdown(
            "<html><head><title>Web Clip</title><style>body{color:red}</style></head><body><h1>API 规范</h1><p>必须带 Bearer Token。</p><script>alert(1)</script></body></html>",
            "fallback",
        );
        assert_eq!(htitle, "Web Clip");
        assert!(hmd.contains("## API 规范"));
        assert!(hmd.contains("必须带 Bearer Token"));
        assert!(!hmd.contains("alert(1)"));

        let csv_md = tabular_text_to_markdown("报价单", "项目,价格\nAstmora,0\n", ',');
        assert!(csv_md.contains("| Astmora | 0 |"));
    }
}
