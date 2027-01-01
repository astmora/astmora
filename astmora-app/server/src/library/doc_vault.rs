use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use astmora_core::domain::atomic_write_bytes;
use astmora_core::memory::ensure_git_info_exclude_astmora;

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
    #[serde(default)]
    pub removed: usize,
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
        return format!("projects/{safe_proj}/.astmora/docs/{safe_name}.md");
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

/// Returns `Some(project_slug)` when `rel` points inside a writable per-project Astmora
/// docs directory (`projects/<slug>/.astmora/docs/...`), skipping hidden/underscore slugs
/// and path traversal.
pub(crate) fn extract_project_astmora_docs_slug(rel: &str) -> Option<String> {
    let norm = rel.trim().trim_start_matches('/').replace('\\', "/");
    let norm = norm.strip_prefix("vault/").unwrap_or(&norm);
    if norm.contains("..") {
        return None;
    }
    let parts: Vec<&str> = norm.split('/').collect();
    if parts.len() >= 5
        && parts[0] == "projects"
        && !parts[1].is_empty()
        && !parts[1].starts_with('.')
        && !parts[1].starts_with('_')
        && parts[2] == ".astmora"
        && parts[3] == "docs"
        && !parts[4].is_empty()
    {
        Some(parts[1].to_owned())
    } else {
        None
    }
}

/// Returns `true` when a knowledge-base document belongs to a mounted or external
/// project source tree and MUST stay strictly read-only on disk:
/// 1. Exception: `projects/<slug>/.astmora/docs/...` is Astmora's writable per-project
///    vault directory (automatically added to `.git/info/exclude` so the business repo stays clean).
/// 2. Any other `project:*` collection (`collection_id` starts with `"project:"`).
/// 3. Any other path under `projects/...` (covers Git repos, Git worktrees, nested repos,
///    and non-Git mounted business project directories alike).
/// 4. Any absolute `source_path` pointing outside the Vault's private managed directories.
/// 5. Any relative path inside a nested Git repository strictly below `vault_dir`
///    (so running `git init` on `vault_dir` itself still allows editing Vault-owned
///    `work/`, `knowledge/`, and `life/` notes).
///
/// Metadata (`collection`, `authority`, `tags`, `starred`, `pinned`, `updated_at`) for
/// read-only project sources is stored exclusively in SQLite (`library.db`) — never
/// written back as YAML frontmatter into business repository `.md` files.
pub(crate) fn is_read_only_source_doc(
    vault_dir: &Path,
    collection_id: &str,
    source_path: &str,
    rel: &str,
) -> bool {
    let trimmed_src = source_path.trim().replace('\\', "/");
    // Only explicit per-project `.astmora/docs/...` documents (or brand-new UI docs with empty
    // `source_path` whose computed `rel` targets `.astmora/docs/...`) are writable under `projects/`.
    // External `sync_directory` docs (e.g. `source_path = "README.md"` or `"docs/guide.md"`) and
    // business repo docs (`projects/<p>/docs/...`, `deploy/...`) stay strictly read-only.
    if extract_project_astmora_docs_slug(&trimmed_src).is_some()
        || (trimmed_src.is_empty() && extract_project_astmora_docs_slug(rel).is_some())
    {
        return false;
    }
    let col = collection_id.trim();
    if col.starts_with("project:") {
        return true;
    }
    let norm_rel = rel.trim().trim_start_matches('/').replace('\\', "/");
    let norm_rel = norm_rel.strip_prefix("vault/").unwrap_or(&norm_rel);
    if norm_rel == "projects" || norm_rel.starts_with("projects/") {
        return true;
    }
    if Path::new(&trimmed_src).is_absolute() {
        return true;
    }
    let norm_src = trimmed_src.trim_start_matches('/');
    let norm_src = norm_src.strip_prefix("vault/").unwrap_or(norm_src);
    if norm_src == "projects" || norm_src.starts_with("projects/") {
        return true;
    }
    has_nested_git_repo(vault_dir, norm_rel)
}

fn has_nested_git_repo(vault_dir: &Path, rel: &str) -> bool {
    let mut cur = vault_dir.to_path_buf();
    let parts: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
    for seg in parts.iter().take(parts.len().saturating_sub(1)) {
        cur.push(seg);
        if cur.join(".git").exists() {
            return true;
        }
    }
    false
}

/// Write a Vault-owned knowledge document atomically to disk (`work/`, `knowledge/`, `life/`).
/// Returns `Ok(None)` without touching disk for `project:*` / `projects/...` or nested Git repos.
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
    if is_read_only_source_doc(&vault_dir, &doc.collection_id, &doc.source_path, &rel) {
        return Ok(None);
    }
    let abs = vault_dir.join(&rel);
    if let Some(proj_slug) = extract_project_astmora_docs_slug(&rel) {
        ensure_git_info_exclude_astmora(&vault_dir.join("projects").join(proj_slug));
    }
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

/// Remove a deleted Vault-owned knowledge document's `.md` file from disk.
/// Never deletes files inside `project:*` / `projects/...` or nested Git repositories.
pub fn remove_doc_from_disk(data_dir: &Path, doc: &KbDocument) {
    if !is_managed_doc_collection(&doc.collection_id) {
        return;
    }
    let rel = doc_disk_rel_path(&doc.collection_id, &doc.title, &doc.source_path);
    let vault_dir = docs_vault_dir(data_dir);
    if is_read_only_source_doc(&vault_dir, &doc.collection_id, &doc.source_path, &rel) {
        return;
    }
    let abs = vault_dir.join(&rel);
    let _ = std::fs::remove_file(abs);
}

/// Export active Vault-owned KB documents (excluding `agent-sessions`, `experiences`, and
/// read-only project/external sources) into `vault/` if not yet materialized on disk.
pub fn materialize_existing_docs_to_disk(store: &MindStore, data_dir: &Path) -> usize {
    let excluded = vec![
        EXPERIENCES_COLLECTION_ID.to_owned(),
        AGENT_SESSIONS_COLLECTION_ID.to_owned(),
    ];
    let Ok(docs) = store.list_documents_filtered(None, &excluded, false, 5000) else {
        return 0;
    };
    let vault_dir = docs_vault_dir(data_dir);
    let mut written = 0usize;
    for doc in docs {
        if !is_managed_doc_collection(&doc.collection_id) {
            continue;
        }
        let rel = doc_disk_rel_path(&doc.collection_id, &doc.title, &doc.source_path);
        if is_read_only_source_doc(&vault_dir, &doc.collection_id, &doc.source_path, &rel) {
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
    // Bulk cold rebuilds against a remote GPU embedder ingest metadata + TOC + FTS5 immediately
    // (1-2s for 150+ docs) and let batched `reindex_vectors(false)` backfill 2560d vectors in
    // chunks of 32 without blocking startup or starving `experiences` / `media`.
    let inline_embed = md_files.len() <= 8 || store.embedder().is_local_hash();
    let mut live_rel_paths: std::collections::HashSet<String> =
        std::collections::HashSet::with_capacity(md_files.len());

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
        live_rel_paths.insert(rel.clone());
        report.scanned += 1;
        let Ok(raw) = std::fs::read_to_string(&path) else {
            report
                .errors
                .push(format!("read failed: {}", path.display()));
            continue;
        };
        let folder_col = infer_collection_from_vault_rel(&rel);
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("未命名文档");
        let fallback_title = if stem.eq_ignore_ascii_case("readme") {
            if let Some(proj) = folder_col.strip_prefix("project:") {
                format!("{proj} · README")
            } else {
                stem.to_owned()
            }
        } else {
            stem.to_owned()
        };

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
        let col_scope = if let Some(p) = parsed.collection_id.strip_prefix("project:") {
            format!("workspace:{p}")
        } else {
            "user".to_owned()
        };

        let _ = store.ensure_collection(
            &parsed.collection_id,
            &col_label,
            "Vault Markdown 真源文档集合",
            &col_scope,
            &root.display().to_string(),
            false,
        );

        let source_path = rel.clone();
        match store
            .ingest_document_with_options(
                &parsed.collection_id,
                &parsed.title,
                &parsed.body,
                &source_path,
                &parsed.authority,
                &[],
                inline_embed,
                false,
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

    // Reconcile deletions & renames: remove ghost Vault-backed documents whose `.md` no longer
    // exists on disk (never touches `agent-sessions`, `experiences`, `distilled`, or external sync dirs).
    let excluded = vec![
        EXPERIENCES_COLLECTION_ID.to_owned(),
        AGENT_SESSIONS_COLLECTION_ID.to_owned(),
    ];
    if let Ok(existing_docs) = store.list_documents_filtered(None, &excluded, false, 5000) {
        for doc in existing_docs {
            if !is_managed_doc_collection(&doc.collection_id) || doc.authority == "distilled" {
                continue;
            }
            let norm = doc
                .source_path
                .trim()
                .trim_start_matches('/')
                .replace('\\', "/");
            let is_vault_tracked = norm.ends_with(".md")
                && (norm.starts_with("projects/")
                    || norm.starts_with("work/")
                    || norm.starts_with("knowledge/")
                    || norm.starts_with("life/"));
            if !is_vault_tracked {
                continue;
            }
            if !live_rel_paths.contains(&norm)
                && !root.join(&norm).is_file()
                && store.delete_document(&doc.id).is_ok()
            {
                report.removed += 1;
            }
        }
    }

    report
}

pub(crate) struct ParsedDocMd {
    pub title: String,
    pub collection_id: String,
    pub authority: String,
    pub tags: Vec<String>,
    pub starred: bool,
    pub pinned: bool,
    pub body: String,
}

pub(crate) fn parse_doc_markdown(raw: &str, default_col: &str, default_title: &str) -> ParsedDocMd {
    let mut title = default_title.to_owned();
    let mut has_explicit_title = false;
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
                            has_explicit_title = true;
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

    if !has_explicit_title {
        if let Some(h1) = extract_first_h1(&body) {
            title = h1;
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

fn extract_first_h1(body: &str) -> Option<String> {
    let mut in_fence = false;
    for line in body.lines().take(24) {
        let t = line.trim();
        if t.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || t.is_empty() {
            continue;
        }
        if let Some(rest) = t.strip_prefix("# ") {
            let heading = rest.trim().trim_end_matches('#').trim();
            if !heading.is_empty() {
                return Some(heading.chars().take(120).collect());
            }
        }
        // Only inspect leading lines before normal prose begins.
        if !t.starts_with("<!--") && !t.starts_with('>') {
            break;
        }
    }
    None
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
    let clean = s.replace(['\r', '\n'], " ").trim().to_owned();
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
    // 1. Per-project Astmora docs ONLY (`projects/<p>/.astmora/docs/**/*.md`).
    //    Business repo trees (`projects/<p>/{README.md,docs/**,deploy/**}`) are NOT auto-swept
    //    into the Knowledge Base so repo drafts/reviews never clutter the Library.
    let projects_dir = vault_root.join("projects");
    if let Ok(rd) = std::fs::read_dir(&projects_dir) {
        for entry in rd.flatten() {
            let p_dir = entry.path();
            if !p_dir.is_dir() {
                continue;
            }
            let proj_name = p_dir.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if proj_name.is_empty() || proj_name.starts_with('.') || proj_name.starts_with('_') {
                continue;
            }
            let astmora_docs = p_dir.join(".astmora").join("docs");
            if astmora_docs.is_dir() {
                collect_md_files(&astmora_docs, out);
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
        let vault_dir = docs_vault_dir(&data_dir);
        // Even if the user runs `git init` on the Vault root itself, Vault-owned
        // managed zones (`work/`, `knowledge/`, `life/`) must remain writable.
        std::fs::create_dir_all(vault_dir.join(".git")).unwrap();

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

        // 1. Normal git repo (`.git` directory) with an un-frontmattered README and a legacy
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
        assert_eq!(
            std::fs::read_to_string(&legacy_fm_path).unwrap(),
            original_fm
        );

        // 2. Git worktree (`.git` file) must also be treated as strictly read-only.
        let wt_dir = vault_dir.join("projects").join("wt");
        std::fs::create_dir_all(wt_dir.join("docs")).unwrap();
        std::fs::write(wt_dir.join(".git"), "gitdir: /tmp/main/.git/worktrees/wt\n").unwrap();
        let wt_doc = sample_doc("project:wt", "Spec", "projects/wt/docs/spec.md");
        assert_eq!(
            write_doc_to_disk(&data_dir, &wt_doc, "# Spec").unwrap(),
            None
        );
        assert!(!wt_dir.join("docs/spec.md").exists());

        // 3. Non-Git mounted project directory under `projects/<slug>/` must ALSO stay strictly
        // read-only (whether collection is `project:*` or `workspace` from ingest-workspace-file).
        let nabe_dir = vault_dir.join("projects").join("nabe");
        std::fs::create_dir_all(nabe_dir.join("docs")).unwrap();
        let nabe_readme = nabe_dir.join("README.md");
        std::fs::write(&nabe_readme, "# Nabe\nno git dir\n").unwrap();
        let nabe_proj_doc = sample_doc("project:nabe", "README", "projects/nabe/README.md");
        assert_eq!(
            write_doc_to_disk(&data_dir, &nabe_proj_doc, "# Mutated").unwrap(),
            None
        );
        let nabe_ws_doc = sample_doc("workspace", "README", "projects/nabe/README.md");
        assert_eq!(
            write_doc_to_disk(&data_dir, &nabe_ws_doc, "# Mutated").unwrap(),
            None
        );
        assert_eq!(
            std::fs::read_to_string(&nabe_readme).unwrap(),
            "# Nabe\nno git dir\n"
        );
        remove_doc_from_disk(&data_dir, &nabe_proj_doc);
        assert!(nabe_readme.is_file());

        // 4. Nested Git repository inside a non-project folder (`work/vendor-repo/.git`) must
        // also remain strictly read-only.
        let vendor_dir = vault_dir.join("work").join("vendor-repo");
        std::fs::create_dir_all(vendor_dir.join(".git")).unwrap();
        let vendor_readme = vendor_dir.join("README.md");
        std::fs::write(&vendor_readme, "# Vendor\nuntouched\n").unwrap();
        let vendor_doc = sample_doc("work", "Vendor", "work/vendor-repo/README.md");
        assert_eq!(
            write_doc_to_disk(&data_dir, &vendor_doc, "# Overwrite").unwrap(),
            None
        );
        assert_eq!(
            std::fs::read_to_string(&vendor_readme).unwrap(),
            "# Vendor\nuntouched\n"
        );

        // 5. External absolute source_path must never trigger disk writeback.
        let abs_doc = sample_doc("default", "External", "/tmp/external-repo/README.md");
        assert_eq!(
            write_doc_to_disk(&data_dir, &abs_doc, "# External").unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn project_docs_rebuild_materialize_and_sync_dir_are_strictly_read_only() {
        use std::time::Duration;

        use astmora_core::runtime::{
            KnowledgeSearchRequest, KnowledgeSectionRequest, MemoryScopeContext,
        };

        use crate::library::embedding::Embedder;

        let dir = tempdir().unwrap();
        let data_dir = dir.path().join(".data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let vault_dir = docs_vault_dir(&data_dir);

        // Project A: Git business repo under `vault/projects/myo/` (clean README + frontmattered doc)
        let myo_dir = vault_dir.join("projects").join("myo");
        std::fs::create_dir_all(myo_dir.join(".git")).unwrap();
        std::fs::create_dir_all(myo_dir.join("docs")).unwrap();
        let myo_readme = myo_dir.join("README.md");
        let myo_readme_raw = "# Myo Runtime\n\n## Core Pipeline\nZero frontmatter injection into git repo files.\n\n## Deployment\nStrict read-only indexing.\n";
        std::fs::write(&myo_readme, myo_readme_raw).unwrap();

        let myo_fm_doc = myo_dir.join("docs").join("architecture.md");
        let myo_fm_raw = "---\ntitle: Myo Architecture Spec\ntags: [arch, rust]\nauthority: imported\nstarred: true\n---\n\n# Architecture Spec\n\n## Storage Layer\nSQLite FTS5 plus dense vector index.\n";
        std::fs::write(&myo_fm_doc, myo_fm_raw).unwrap();

        // Project B: Non-Git mounted project dir under `vault/projects/nabe/`
        let nabe_dir = vault_dir.join("projects").join("nabe");
        std::fs::create_dir_all(nabe_dir.join("docs")).unwrap();
        let nabe_readme = nabe_dir.join("README.md");
        let nabe_readme_raw =
            "# Nabe Engine\n\n## Overview\nNon-git mounted project directory stays spotless.\n";
        std::fs::write(&nabe_readme, nabe_readme_raw).unwrap();

        // Project C: External mounted project dir outside `vault/` synced via `sync_directory`
        let ext_dir = dir.path().join("external-business-repo");
        std::fs::create_dir_all(ext_dir.join("docs")).unwrap();
        let ext_readme = ext_dir.join("README.md");
        let ext_readme_raw =
            "# Router Gateway\n\n## Routing Rules\nExternal repo markdown stays byte-identical.\n";
        std::fs::write(&ext_readme, ext_readme_raw).unwrap();

        let ext_fm_doc = ext_dir.join("docs").join("guide.md");
        let ext_fm_raw = "---\ntitle: Router Ops Guide\ntags: [ops, gateway]\nauthority: imported\n---\n\n# Ops Guide\n\n## Health Checks\nVerify /healthz before rollout.\n";
        std::fs::write(&ext_fm_doc, ext_fm_raw).unwrap();

        // Snapshot exact bytes and mtimes before running any KB scan / index / sync / materialize.
        let tracked_files = [
            (&myo_readme, myo_readme_raw),
            (&myo_fm_doc, myo_fm_raw),
            (&nabe_readme, nabe_readme_raw),
            (&ext_readme, ext_readme_raw),
            (&ext_fm_doc, ext_fm_raw),
        ];
        let before_mtimes: Vec<_> = tracked_files
            .iter()
            .map(|(p, _)| std::fs::metadata(p).unwrap().modified().unwrap())
            .collect();

        // Wait briefly so any accidental disk rewrite would observably advance mtime.
        tokio::time::sleep(Duration::from_millis(30)).await;

        let store = MindStore::open(&data_dir.join("library.db"), Embedder::local_only()).unwrap();

        // 1. Disk rebuild must NOT auto-sweep business repo `README.md` / `docs/**`
        let rebuild = rebuild_docs_from_disk(&store, &data_dir).await;
        assert!(rebuild.errors.is_empty(), "rebuild errors: {:?}", rebuild.errors);
        assert_eq!(rebuild.scanned, 0);
        assert_eq!(rebuild.added_or_updated, 0);

        // 2. Startup materialization must write ZERO files into project repos
        assert_eq!(materialize_existing_docs_to_disk(&store, &data_dir), 0);

        // 3. External directory sync into `project:astmora-router`
        store
            .ensure_collection(
                "project:astmora-router",
                "项目 · astmora-router",
                "",
                "user",
                &ext_dir.display().to_string(),
                false,
            )
            .unwrap();
        let sync_rep = store
            .sync_directory("project:astmora-router", &ext_dir)
            .await
            .unwrap();
        assert_eq!(sync_rep["added_or_updated"], serde_json::json!(2));
        assert_eq!(materialize_existing_docs_to_disk(&store, &data_dir), 0);

        // 4. Metadata updates & remove_doc_from_disk must never touch project files on disk
        let ext_docs = store
            .list_documents(Some("project:astmora-router"), false)
            .unwrap();
        assert_eq!(ext_docs.len(), 2);
        let ext_guide = ext_docs
            .iter()
            .find(|d| d.source_path == "docs/guide.md")
            .expect("synced frontmattered guide must be indexed");
        assert_eq!(ext_guide.title, "Router Ops Guide");
        assert_eq!(ext_guide.collection_id, "project:astmora-router");
        assert_eq!(ext_guide.authority, "imported");
        assert_eq!(ext_guide.tags, vec!["ops".to_owned(), "gateway".to_owned()]);
        let (_, raw_body) = store.get_document_raw(&ext_guide.id).unwrap().unwrap();
        assert_eq!(
            write_doc_to_disk(&data_dir, ext_guide, &raw_body).unwrap(),
            None
        );
        remove_doc_from_disk(&data_dir, ext_guide);

        // 5. Verify hybrid search & section reading work on synced read-only project docs
        let hits = store
            .search_kb(&KnowledgeSearchRequest {
                scope: MemoryScopeContext::default(),
                query: "Verify /healthz before rollout".to_owned(),
                collection_id: Some("project:astmora-router".to_owned()),
                path_prefix: None,
                limit: 5,
            })
            .await
            .unwrap();
        assert!(
            hits.iter().any(|h| h.doc_id == ext_guide.id),
            "synced project doc must be retrievable via search_kb: {hits:?}"
        );

        let sec = store
            .read_kb_section(&KnowledgeSectionRequest {
                doc_id: ext_guide.id.clone(),
                section_id: None,
                heading_query: Some("Health Checks".to_owned()),
            })
            .unwrap();
        assert!(
            sec.content.contains("Verify /healthz before rollout"),
            "section content must be readable: {}",
            sec.content
        );
        assert!(
            !sec.content.contains("authority: imported"),
            "frontmatter must be stripped from indexed section content: {}",
            sec.content
        );

        // 6. Project media library discovery must not create stray `ui/` directories inside repos
        store.ensure_project_media_libraries(&vault_dir).unwrap();
        assert!(!myo_dir.join("ui").exists());
        assert!(!nabe_dir.join("ui").exists());

        // 7. Strict zero-mutation invariant: EVERY source `.md` file has 100% identical bytes AND mtime
        for ((path, expected_raw), expected_mtime) in tracked_files.iter().zip(before_mtimes.iter())
        {
            let actual_bytes = std::fs::read(path).unwrap();
            assert_eq!(
                actual_bytes,
                expected_raw.as_bytes(),
                "project markdown file must stay byte-identical on disk: {}",
                path.display()
            );
            let actual_mtime = std::fs::metadata(path).unwrap().modified().unwrap();
            assert_eq!(
                &actual_mtime,
                expected_mtime,
                "project markdown file mtime must stay 100% unchanged: {}",
                path.display()
            );
        }
        assert!(
            !vault_dir.join("projects").join("astmora-router").exists(),
            "external sync_directory project must never materialize files into vault/projects/"
        );
    }

    #[tokio::test]
    async fn project_dot_astmora_docs_only_are_scanned_and_writable_with_h1_title_and_worktrees_ignored() {
        use crate::library::embedding::Embedder;

        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join(".data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let vault_dir = docs_vault_dir(&data_dir);
        std::fs::create_dir_all(&vault_dir).unwrap();

        let myo = vault_dir.join("projects").join("myo");
        std::fs::create_dir_all(myo.join(".git").join("info")).unwrap();
        std::fs::create_dir_all(myo.join("deploy")).unwrap();
        std::fs::create_dir_all(myo.join(".astmora").join("docs")).unwrap();
        std::fs::create_dir_all(myo.join(".astmora").join("worktrees").join("wt1")).unwrap();
        std::fs::write(
            myo.join("deploy").join("README.md"),
            "# Repo Deploy\n\nIgnored by auto-scan.\n",
        )
        .unwrap();
        std::fs::write(
            myo.join("PROJECT.md"),
            "# Repo Overview\n\nIgnored by auto-scan.\n",
        )
        .unwrap();
        std::fs::write(
            myo.join(".astmora").join("docs").join("deploy.md"),
            "# Myo 部署说明\n\n测试机 10.10.10.3:18090\n",
        )
        .unwrap();
        std::fs::write(
            myo.join(".astmora").join("worktrees").join("wt1").join("ignored.md"),
            "# Should Never Be Indexed\n",
        )
        .unwrap();

        let store = MindStore::open(&data_dir.join("library.db"), Embedder::local_only()).unwrap();
        let rep = rebuild_docs_from_disk(&store, &data_dir).await;
        assert!(rep.errors.is_empty(), "errors: {:?}", rep.errors);
        assert_eq!(rep.scanned, 1, "must scan ONLY .astmora/docs/deploy.md");

        let docs = store.list_documents(Some("project:myo"), false).unwrap();
        let deploy = docs
            .iter()
            .find(|d| d.source_path == "projects/myo/.astmora/docs/deploy.md")
            .expect(".astmora/docs/deploy.md must be indexed");
        assert_eq!(deploy.title, "Myo 部署说明", "must extract H1 heading as title");
        assert!(!is_read_only_source_doc(
            &vault_dir,
            "project:myo",
            &deploy.source_path,
            &deploy.source_path
        ));
        assert!(is_read_only_source_doc(
            &vault_dir,
            "project:myo",
            "projects/myo/deploy/README.md",
            "projects/myo/deploy/README.md"
        ));

        // Writing a new doc into `project:myo` lands inside `projects/myo/.astmora/docs/`
        // and automatically adds `/.astmora/` to `.git/info/exclude`.
        let new_rel = doc_disk_rel_path("project:myo", "本地联调速查", "");
        assert!(new_rel.starts_with("projects/myo/.astmora/docs/"));
        let created = store
            .ingest_document(
                "project:myo",
                "本地联调速查",
                "# 本地联调速查\n\n8088 启动说明。\n",
                &new_rel,
                "imported",
                &[],
            )
            .await
            .unwrap();
        let written = write_doc_to_disk(&data_dir, &created.document, "# 本地联调速查\n\n8088 启动说明。\n")
            .unwrap()
            .expect("must write into projects/myo/.astmora/docs/");
        assert!(written.is_file());
        let exclude = std::fs::read_to_string(myo.join(".git/info/exclude")).unwrap();
        assert!(exclude.contains("/.astmora/"));
    }
}
