use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use astmora_core::domain::atomic_write_bytes;

use super::{
    experiences::EXPERIENCES_COLLECTION_ID,
    schema::KbDocument,
    session_sync::AGENT_SESSIONS_COLLECTION_ID,
    store::MindStore,
    vault_layout::{
        is_archive_rel_path, is_private_rel_path, is_sync_conflict_filename, resolve_vault_root,
    },
};

pub fn docs_vault_dir(data_dir: &Path) -> PathBuf {
    resolve_vault_root(data_dir)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DocsRebuildReport {
    pub docs_dir: String,
    pub scanned: usize,
    pub added_or_updated: usize,
    pub unchanged: usize,
    pub errors: Vec<String>,
}

fn sanitize_slug(raw: &str, fallback: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_end_matches(".md")
        .trim_end_matches(".markdown");
    let cleaned: String = trimmed
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let collapsed = cleaned.trim_matches(['-', '.']);
    if collapsed.is_empty() {
        fallback.to_owned()
    } else {
        collapsed.chars().take(80).collect()
    }
}

pub fn is_managed_doc_collection(collection_id: &str) -> bool {
    collection_id != AGENT_SESSIONS_COLLECTION_ID && collection_id != EXPERIENCES_COLLECTION_ID
}

/// Deterministic relative path under `vault/` for a managed knowledge/work/project/life document.
pub fn doc_disk_rel_path(collection_id: &str, title: &str, source_path: &str) -> String {
    let trimmed_src = source_path.trim().trim_start_matches('/');
    let trimmed_src = trimmed_src.strip_prefix("vault/").unwrap_or(trimmed_src);
    if !trimmed_src.contains("..")
        && trimmed_src.ends_with(".md")
        && (trimmed_src.starts_with("projects/")
            || trimmed_src.starts_with("work/")
            || trimmed_src.starts_with("knowledge/")
            || trimmed_src.starts_with("life/"))
        && !is_private_rel_path(trimmed_src)
    {
        return trimmed_src.to_owned();
    }

    let stem = Path::new(trimmed_src)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(title);
    let safe_name = sanitize_slug(stem, "note");
    let col = collection_id.trim();
    if let Some(proj) = col.strip_prefix("project:") {
        let safe_proj = sanitize_slug(proj, "default");
        return format!("projects/{safe_proj}/docs/{safe_name}.md");
    }
    match col {
        "work" => format!("work/docs/{safe_name}.md"),
        "meetings" => format!("work/meetings/{safe_name}.md"),
        "reading" => format!("knowledge/reading/{safe_name}.md"),
        "people" => format!("life/people/{safe_name}.md"),
        "journal" => format!("life/journal/{safe_name}.md"),
        "life" => format!("life/{safe_name}.md"),
        _ => {
            let safe_col = sanitize_slug(col, "default");
            format!("knowledge/tech/{safe_col}/{safe_name}.md")
        }
    }
}

/// Canonical `source_path` stored in `kb_documents` (clean `vault/`-relative path) so API ingest
/// and disk rebuild always share the exact same key with zero duplicate rows.
pub fn canonical_doc_source_path(collection_id: &str, title: &str, source_path: &str) -> String {
    if is_managed_doc_collection(collection_id) {
        doc_disk_rel_path(collection_id, title, source_path)
    } else {
        source_path.to_owned()
    }
}

/// Format a knowledge document as clean Markdown with YAML frontmatter (SSOT format).
pub fn encode_doc_markdown(doc: &KbDocument, raw_body: &str) -> String {
    let body = strip_frontmatter(raw_body);
    let mut fm = String::new();
    fm.push_str("---\n");
    fm.push_str(&format!("title: {}\n", yaml_scalar(&doc.title)));
    fm.push_str(&format!(
        "collection: {}\n",
        yaml_scalar(&doc.collection_id)
    ));
    fm.push_str(&format!("authority: {}\n", yaml_scalar(&doc.authority)));
    if !doc.tags.is_empty() {
        let items: Vec<String> = doc.tags.iter().map(|t| yaml_scalar(t)).collect();
        fm.push_str(&format!("tags: [{}]\n", items.join(", ")));
    }
    if doc.starred {
        fm.push_str("starred: true\n");
    }
    if doc.pinned {
        fm.push_str("pinned: true\n");
    }
    fm.push_str(&format!("updated_at: {}\n", doc.updated_at));
    fm.push_str("---\n\n");
    fm.push_str(body.trim_start_matches(['\r', '\n']));
    if !fm.ends_with('\n') {
        fm.push('\n');
    }
    fm
}

/// Returns `true` when `rel` falls inside a Git-managed project repository
/// (`projects/<slug>/...` where `<vault_dir>/projects/<slug>/.git` exists,
/// covering both normal repos and worktrees). Knowledge-base indexing for Git
/// repositories MUST stay strictly read-only so metadata edits or KB deletes
/// never inject frontmatter or delete tracked business repo files.
pub(crate) fn is_git_project_rel_path(vault_dir: &Path, rel: &str) -> bool {
    rel.strip_prefix("projects/")
        .and_then(|rest| rest.split('/').next())
        .filter(|slug| !slug.is_empty())
        .is_some_and(|slug| vault_dir.join("projects").join(slug).join(".git").exists())
}

/// Write a knowledge document atomically to `<data_dir>/docs/<collection>/<slug>.md`.
pub fn write_doc_to_disk(
    data_dir: &Path,
    doc: &KbDocument,
    raw_body: &str,
) -> Result<Option<PathBuf>, String> {
    if !is_managed_doc_collection(&doc.collection_id) {
        return Ok(None);
    }
    let rel = doc_disk_rel_path(&doc.collection_id, &doc.title, &doc.source_path);
    let vault_dir = docs_vault_dir(data_dir);
    if is_git_project_rel_path(&vault_dir, &rel) {
        return Ok(None);
    }
    let abs = vault_dir.join(&rel);
    if let Some(parent) = abs.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create docs dir '{}': {e}", parent.display()))?;
    }
    let existing = std::fs::read_to_string(&abs).ok();
    let encoded = encode_doc_markdown(doc, raw_body);
    if existing.as_deref() != Some(encoded.as_str()) {
        atomic_write_bytes(&abs, encoded.as_bytes())
            .map_err(|e| format!("write doc markdown '{}': {e}", abs.display()))?;
    }
    Ok(Some(abs))
}

/// Remove a deleted knowledge document's `.md` file from `<data_dir>/docs/`.
pub fn remove_doc_from_disk(data_dir: &Path, doc: &KbDocument) {
    if !is_managed_doc_collection(&doc.collection_id) {
        return;
    }
    let rel = doc_disk_rel_path(&doc.collection_id, &doc.title, &doc.source_path);
    let vault_dir = docs_vault_dir(data_dir);
    if is_git_project_rel_path(&vault_dir, &rel) {
        return;
    }
    let abs = vault_dir.join(&rel);
    let _ = std::fs::remove_file(abs);
}

/// Export any active KB documents (excluding `agent-sessions` & `experiences`) into `.data/docs/`
/// if not yet materialized on disk.
pub fn materialize_existing_docs_to_disk(store: &MindStore, data_dir: &Path) -> usize {
    let Ok(docs) = store.list_documents(None, false) else {
        return 0;
    };
    let vault_dir = docs_vault_dir(data_dir);
    let mut written = 0usize;
    for doc in docs {
        if !is_managed_doc_collection(&doc.collection_id) {
            continue;
        }
        let rel = doc_disk_rel_path(&doc.collection_id, &doc.title, &doc.source_path);
        if is_git_project_rel_path(&vault_dir, &rel) {
            continue;
        }
        if vault_dir.join(&rel).is_file() {
            continue;
        }
        let Ok(Some((_, raw))) = store.get_document_raw(&doc.id) else {
            continue;
        };
        if write_doc_to_disk(data_dir, &doc, &raw)
            .ok()
            .flatten()
            .is_some()
        {
            written += 1;
        }
    }
    written
}

/// Walk user document trees inside `vault/` (`projects/*/docs/`, `work/{docs,meetings}/`,
/// `knowledge/{tech,reading}/`, `life/{people,journal,dates.md}`), strictly skipping
/// `life/private/**`, `archive/**`, `_templates/**`, `_meta/**`, and sync conflicts, then
/// idempotently rebuild `library.db` documents, TOC sections, FTS5, and 2560-dim vectors.
pub async fn rebuild_docs_from_disk(store: &MindStore, data_dir: &Path) -> DocsRebuildReport {
    let root = docs_vault_dir(data_dir);
    let _ = std::fs::create_dir_all(&root);
    let mut report = DocsRebuildReport {
        docs_dir: root.display().to_string(),
        ..Default::default()
    };

    let mut md_files = Vec::new();
    collect_vault_doc_files(&root, &mut md_files);
    md_files.sort();

    for path in md_files {
        let rel = path
            .strip_prefix(&root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| {
                path.file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("note.md")
                    .to_owned()
            });
        if is_private_rel_path(&rel) || is_archive_rel_path(&rel) {
            continue;
        }
        report.scanned += 1;
        let Ok(raw) = std::fs::read_to_string(&path) else {
            report
                .errors
                .push(format!("read failed: {}", path.display()));
            continue;
        };
        let folder_col = infer_collection_from_vault_rel(&rel);
        let fallback_title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("未命名文档")
            .to_owned();

        let mut parsed = parse_doc_markdown(&raw, &folder_col, &fallback_title);
        // Folder ownership is authoritative for `projects/<p>/...`, `work/...`, and `life/...`
        // so moving any `.md` into a project/work/life folder immediately re-homes its collection.
        if folder_col.starts_with("project:")
            || matches!(
                folder_col.as_str(),
                "work" | "meetings" | "reading" | "people" | "journal" | "life"
            )
        {
            parsed.collection_id = folder_col.clone();
        }
        if parsed.body.trim().is_empty() {
            continue;
        }

        let col_label = match parsed.collection_id.as_str() {
            "default" => "技术学习".to_owned(),
            "workspace" => "工作区收录".to_owned(),
            "work" => "工作文档".to_owned(),
            "meetings" => "会议纪要".to_owned(),
            "reading" => "读书与剪藏".to_owned(),
            "people" => "个人关系".to_owned(),
            "journal" => "日记与复盘".to_owned(),
            "life" => "生活日程".to_owned(),
            other => {
                if let Some(p) = other.strip_prefix("project:") {
                    format!("项目 · {p}")
                } else {
                    other.to_owned()
                }
            }
        };

        let _ = store.ensure_collection(
            &parsed.collection_id,
            &col_label,
            "Vault Markdown 真源文档集合",
            "user",
            &root.display().to_string(),
            false,
        );

        let source_path = rel.clone();
        match store
            .ingest_document(
                &parsed.collection_id,
                &parsed.title,
                &parsed.body,
                &source_path,
                &parsed.authority,
                &[],
            )
            .await
        {
            Ok(outcome) => {
                let needs_meta = (!parsed.tags.is_empty() && outcome.document.tags != parsed.tags)
                    || (parsed.starred && !outcome.document.starred)
                    || (parsed.pinned && !outcome.document.pinned);
                if needs_meta {
                    let _ = store.update_document_meta(
                        &outcome.document.id,
                        None,
                        None,
                        if parsed.tags.is_empty() {
                            None
                        } else {
                            Some(parsed.tags)
                        },
                        if parsed.starred { Some(true) } else { None },
                        if parsed.pinned { Some(true) } else { None },
                    );
                }
                if outcome.unchanged {
                    report.unchanged += 1;
                } else {
                    report.added_or_updated += 1;
                }
            }
            Err(e) => report.errors.push(format!("{rel}: {e}")),
        }
    }

    report
}

struct ParsedDocMd {
    title: String,
    collection_id: String,
    authority: String,
    tags: Vec<String>,
    starred: bool,
    pinned: bool,
    body: String,
}

fn parse_doc_markdown(raw: &str, default_col: &str, default_title: &str) -> ParsedDocMd {
    let mut title = default_title.to_owned();
    let mut collection_id = default_col.to_owned();
    let mut authority = "imported".to_owned();
    let mut tags = Vec::new();
    let mut starred = false;
    let mut pinned = false;
    let mut body = raw.to_owned();

    let trimmed = raw.trim_start_matches('\u{feff}');
    if let Some(after_open) = trimmed
        .strip_prefix("---\n")
        .or_else(|| trimmed.strip_prefix("---\r\n"))
    {
        if let Some(end_idx) = after_open.find("\n---") {
            let fm = &after_open[..end_idx];
            for line in fm.lines() {
                let Some((k, v)) = line.split_once(':') else {
                    continue;
                };
                let key = k.trim().to_ascii_lowercase();
                let val = v.trim();
                match key.as_str() {
                    "title" => {
                        let clean = unquote(val);
                        if !clean.is_empty() {
                            title = clean;
                        }
                    }
                    "collection" | "collection_id" => {
                        let clean = unquote(val);
                        if !clean.is_empty() {
                            collection_id = clean;
                        }
                    }
                    "authority" => {
                        let clean = unquote(val);
                        if clean == "distilled" || clean == "imported" {
                            authority = clean;
                        }
                    }
                    "tags" => {
                        tags = parse_yaml_inline_list(val);
                    }
                    "starred" => starred = val.eq_ignore_ascii_case("true"),
                    "pinned" => pinned = val.eq_ignore_ascii_case("true"),
                    _ => {}
                }
            }
            body = after_open[end_idx + 4..]
                .trim_start_matches(['\r', '\n'])
                .to_owned();
        }
    }

    ParsedDocMd {
        title,
        collection_id,
        authority,
        tags,
        starred,
        pinned,
        body,
    }
}

pub(crate) fn strip_frontmatter(raw: &str) -> &str {
    let trimmed = raw.trim_start_matches('\u{feff}');
    if let Some(after_open) = trimmed
        .strip_prefix("---\n")
        .or_else(|| trimmed.strip_prefix("---\r\n"))
    {
        if let Some(end_idx) = after_open.find("\n---") {
            return after_open[end_idx + 4..].trim_start_matches(['\r', '\n']);
        }
    }
    raw
}

pub(crate) fn yaml_scalar(s: &str) -> String {
    let clean = s.replace('\r', " ").replace('\n', " ").trim().to_owned();
    if clean.is_empty()
        || clean.contains([':', '#', '[', ']', '{', '}', ',', '"', '\''])
        || clean.starts_with(['-', '?', '*', '&', '!', '%', '@', '`'])
    {
        format!("\"{}\"", clean.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        clean
    }
}

pub(crate) fn unquote(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        t[1..t.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
            .trim()
            .to_owned()
    } else {
        t.to_owned()
    }
}

pub(crate) fn parse_yaml_inline_list(raw: &str) -> Vec<String> {
    let inner = raw.trim().trim_start_matches('[').trim_end_matches(']');
    inner
        .split([',', '，'])
        .map(|s| unquote(s).trim_start_matches('#').trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

fn infer_collection_from_vault_rel(rel: &str) -> String {
    let parts: Vec<&str> = rel.split('/').collect();
    match parts.as_slice() {
        ["projects", proj, ..] if !proj.is_empty() => format!("project:{proj}"),
        ["work", "meetings", ..] => "meetings".to_owned(),
        ["work", ..] => "work".to_owned(),
        ["knowledge", "reading", ..] => "reading".to_owned(),
        ["knowledge", "tech", sub, _, ..] if !sub.is_empty() => (*sub).to_owned(),
        ["knowledge", "tech", ..] => "default".to_owned(),
        ["life", "people", ..] => "people".to_owned(),
        ["life", "journal", ..] => "journal".to_owned(),
        ["life", ..] => "life".to_owned(),
        _ => "default".to_owned(),
    }
}

fn collect_vault_doc_files(vault_root: &Path, out: &mut Vec<PathBuf>) {
    // 1. Project docs & README (`projects/<p>/docs/**/*.md`, `projects/<p>/README.md`)
    let projects_dir = vault_root.join("projects");
    if let Ok(rd) = std::fs::read_dir(&projects_dir) {
        for entry in rd.flatten() {
            let p_dir = entry.path();
            if !p_dir.is_dir() {
                continue;
            }
            let readme = p_dir.join("README.md");
            if readme.is_file() {
                out.push(readme);
            }
            let docs_dir = p_dir.join("docs");
            if docs_dir.is_dir() {
                collect_md_files(&docs_dir, out);
            }
            let ui_specs = p_dir.join("ui").join("specs");
            if ui_specs.is_dir() {
                collect_md_files(&ui_specs, out);
            }
        }
    }

    // 2. Work, Knowledge (tech + reading), and Life (non-private)
    for sub in [
        "work/docs",
        "work/meetings",
        "knowledge/tech",
        "knowledge/reading",
        "life/people",
        "life/journal",
    ] {
        let dir = vault_root.join(sub);
        if dir.is_dir() {
            collect_md_files(&dir, out);
        }
    }
    let dates_md = vault_root.join("life/dates.md");
    if dates_md.is_file() {
        out.push(dates_md);
    }
}

fn collect_md_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name.starts_with('.')
            || name.starts_with('_')
            || name.eq_ignore_ascii_case("private")
            || is_sync_conflict_filename(name)
        {
            continue;
        }
        if path.is_dir() {
            collect_md_files(&path, out);
        } else if matches!(
            path.extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .as_deref(),
            Some("md" | "markdown")
        ) {
            out.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn sample_doc(collection_id: &str, title: &str, source_path: &str) -> KbDocument {
        KbDocument {
            id: "doc_test_1".to_owned(),
            collection_id: collection_id.to_owned(),
            title: title.to_owned(),
            source_path: source_path.to_owned(),
            authority: "imported".to_owned(),
            version: 1,
            content_hash: "hash".to_owned(),
            status: "active".to_owned(),
            superseded_by: None,
            l0_abstract: String::new(),
            l1_overview: String::new(),
            toc: Vec::new(),
            derived_from: Vec::new(),
            tags: vec!["ops".to_owned()],
            starred: false,
            pinned: false,
            created_at: "2026-12-08T00:00:00Z".to_owned(),
            updated_at: "2026-12-08T00:00:00Z".to_owned(),
        }
    }

    #[test]
    fn non_git_vault_doc_writes_frontmatter_and_removes_cleanly() {
        let dir = tempdir().unwrap();
        let data_dir = dir.path().join(".data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let doc = sample_doc("work", "Note", "work/docs/note.md");

        let written = write_doc_to_disk(&data_dir, &doc, "# Heading\nhello").unwrap();
        let path = written.expect("non-git vault doc must write to disk");
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(on_disk.starts_with("---\n"));
        assert!(on_disk.contains("title: Note\n"));
        assert!(on_disk.contains("# Heading\nhello"));

        remove_doc_from_disk(&data_dir, &doc);
        assert!(!path.exists());
    }

    #[test]
    fn git_project_docs_are_strictly_read_only_for_write_and_remove() {
        let dir = tempdir().unwrap();
        let data_dir = dir.path().join(".data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let vault_dir = docs_vault_dir(&data_dir);

        // Normal git repo (`.git` directory) with an un-frontmattered README and a legacy
        // frontmattered doc: neither may be modified or deleted by KB mutations.
        let myo_dir = vault_dir.join("projects").join("myo");
        std::fs::create_dir_all(myo_dir.join(".git")).unwrap();
        let readme_path = myo_dir.join("README.md");
        std::fs::write(&readme_path, "# Myo\nclean\n").unwrap();
        let readme_doc = sample_doc("project:myo", "README", "projects/myo/README.md");
        assert_eq!(
            write_doc_to_disk(&data_dir, &readme_doc, "# Modified").unwrap(),
            None
        );
        assert_eq!(
            std::fs::read_to_string(&readme_path).unwrap(),
            "# Myo\nclean\n"
        );
        remove_doc_from_disk(&data_dir, &readme_doc);
        assert!(readme_path.is_file());

        let legacy_fm_path = myo_dir.join("docs").join("spec.md");
        std::fs::create_dir_all(legacy_fm_path.parent().unwrap()).unwrap();
        let original_fm = "---\ntitle: Legacy\n---\n\nbody\n";
        std::fs::write(&legacy_fm_path, original_fm).unwrap();
        let legacy_doc = sample_doc("project:myo", "Spec", "projects/myo/docs/spec.md");
        assert_eq!(
            write_doc_to_disk(&data_dir, &legacy_doc, "changed").unwrap(),
            None
        );
        assert_eq!(std::fs::read_to_string(&legacy_fm_path).unwrap(), original_fm);

        // Git worktree (`.git` file) must also be treated as strictly read-only.
        let wt_dir = vault_dir.join("projects").join("wt");
        std::fs::create_dir_all(wt_dir.join("docs")).unwrap();
        std::fs::write(wt_dir.join(".git"), "gitdir: /tmp/main/.git/worktrees/wt\n").unwrap();
        let wt_doc = sample_doc("project:wt", "Spec", "projects/wt/docs/spec.md");
        assert_eq!(
            write_doc_to_disk(&data_dir, &wt_doc, "# Spec").unwrap(),
            None
        );
        assert!(!wt_dir.join("docs/spec.md").exists());
    }
}
