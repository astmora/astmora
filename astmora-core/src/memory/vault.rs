use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::{atomic_write_bytes, DataPaths, DomainError};

use super::store::{MemoryKind, MemoryRecord, MemoryTier};

/// Metadata descriptor for a Markdown source-of-truth file under `<data_dir>/memory-vault/`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryVaultFile {
    pub path: String,
    pub title: String,
    /// `index` | `scope`
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub item_count: usize,
    pub updated_at: String,
}

/// One parsed active memory entry decoded from a `_ai/memory/*.md` scope file.
#[derive(Clone, Debug, PartialEq)]
pub struct ParsedVaultMemory {
    pub id: Option<String>,
    pub kind: MemoryKind,
    pub tier: MemoryTier,
    pub pinned: bool,
    pub origin: String,
    pub content: String,
    pub tags: Vec<String>,
    pub confidence: Option<f32>,
    pub hit_count: Option<u64>,
    pub useful_count: Option<u64>,
    pub negative_count: Option<u64>,
    pub source_session_id: Option<String>,
    pub source_seq: Option<i64>,
}

/// Result of syncing one or all `memory-vault/scopes/*.md` files back into the SQLite index.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MemoryVaultSyncReport {
    pub scopes_synced: usize,
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub changed_ids: Vec<String>,
}

pub fn memory_vault_dir(paths: &DataPaths) -> PathBuf {
    paths.memory_dir()
}

/// Idempotently ensure `/.astmora/` is listed in `<project_dir>/.git/info/exclude`
/// when `<project_dir>` is a Git repository (regular `.git/` dir or worktree `.git` file).
/// Never modifies the tracked `.gitignore`, keeping business repositories 100% clean in `git status`.
pub fn ensure_git_info_exclude_astmora(project_dir: &Path) {
    let dot_git = project_dir.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else if dot_git.is_file() {
        let Ok(raw) = std::fs::read_to_string(&dot_git) else {
            return;
        };
        let Some(gd) = raw
            .lines()
            .find_map(|l| l.trim().strip_prefix("gitdir:"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let p = PathBuf::from(gd);
        let resolved = if p.is_absolute() {
            p
        } else {
            project_dir.join(p)
        };
        // For linked worktrees, prefer the shared `commondir` if present.
        let commondir_file = resolved.join("commondir");
        if let Ok(cd_raw) = std::fs::read_to_string(&commondir_file) {
            let cd = cd_raw.trim();
            if !cd.is_empty() {
                let cd_path = PathBuf::from(cd);
                if cd_path.is_absolute() {
                    cd_path
                } else {
                    resolved.join(cd_path)
                }
            } else {
                resolved
            }
        } else {
            resolved
        }
    } else {
        return;
    };

    let info_dir = git_dir.join("info");
    if std::fs::create_dir_all(&info_dir).is_err() {
        return;
    }
    let exclude_path = info_dir.join("exclude");
    let existing = std::fs::read_to_string(&exclude_path).unwrap_or_default();
    let already = existing.lines().any(|line| {
        matches!(
            line.trim(),
            "/.astmora/" | "/.astmora" | ".astmora/" | ".astmora"
        )
    });
    if already {
        return;
    }
    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str("/.astmora/\n");
    let _ = atomic_write_bytes(&exclude_path, updated.as_bytes());
}

/// Canonical relative path inside the unified Workspace / Vault root for a memory scope
/// (legacy/pathless helper; prefer [`scope_vault_rel_path_in`] when `vault_root` is available):
/// - `user` -> `_ai/memory/user.md`
/// - `agent:<id>` -> `_ai/memory/agents/<id>.md`
/// - `domain:<slug>` -> `_ai/memory/projects/<slug>.md`
/// - fallback -> `_ai/memory/scopes/<safe>.md`
pub fn scope_vault_rel_path(scope: &str) -> String {
    let trimmed = scope.trim();
    if trimmed == "user" {
        return "_ai/memory/user.md".to_owned();
    }
    if let Some(id) = trimmed.strip_prefix("agent:") {
        let safe = safe_scope_filename(id);
        return format!("_ai/memory/agents/{safe}.md");
    }
    if let Some(slug) = trimmed.strip_prefix("domain:") {
        let safe = safe_scope_filename(slug);
        return format!("_ai/memory/projects/{safe}.md");
    }
    format!("_ai/memory/scopes/{}.md", safe_scope_filename(trimmed))
}

/// Workspace-aware canonical relative path for a memory scope:
/// - For `domain:<slug>`, when `<vault_root>/projects/<slug>` is an existing project directory
///   (non-hidden, non-underscore), stores directly inside `projects/<slug>/.astmora/memory.md`.
/// - Otherwise falls back to `_ai/memory/{user.md,agents/<id>.md,projects/<slug>.md,scopes/<safe>.md}`.
pub fn scope_vault_rel_path_in(vault_root: &Path, scope: &str) -> String {
    let trimmed = scope.trim();
    if let Some(slug) = trimmed.strip_prefix("domain:") {
        let safe = safe_scope_filename(slug);
        if !safe.is_empty()
            && !safe.starts_with('.')
            && !safe.starts_with('_')
            && vault_root.join("projects").join(&safe).is_dir()
        {
            return format!("projects/{safe}/.astmora/memory.md");
        }
    }
    scope_vault_rel_path(trimmed)
}

/// Infer the canonical memory scope key from a canonical relative path:
/// - `projects/<slug>/.astmora/memory.md` -> `domain:<slug>`
/// - `_ai/memory/user.md` -> `user`
/// - `_ai/memory/agents/<id>.md` -> `agent:<id>`
/// - `_ai/memory/projects/<slug>.md` -> `domain:<slug>`
/// - `_ai/memory/scopes/<safe>.md` -> `<scope>`
/// Returns `None` for non-scope files such as `_ai/memory/INDEX.md` or legacy paths.
pub fn infer_scope_from_rel_path(rel_path: &str) -> Option<String> {
    let clean = rel_path.trim().trim_start_matches('/').replace('\\', "/");
    if let Some(rest) = clean.strip_prefix("projects/") {
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() == 3
            && !parts[0].is_empty()
            && !parts[0].starts_with('.')
            && !parts[0].starts_with('_')
            && parts[1] == ".astmora"
            && parts[2] == "memory.md"
        {
            return Some(format!("domain:{}", parts[0]));
        }
        return None;
    }
    let mem_clean = clean.strip_prefix("_ai/")?;
    if mem_clean == "memory/user.md" {
        return Some("user".to_owned());
    }
    if let Some(rest) = mem_clean
        .strip_prefix("memory/agents/")
        .and_then(|s| s.strip_suffix(".md"))
    {
        if !rest.is_empty() && !rest.contains('/') {
            return Some(format!("agent:{rest}"));
        }
    }
    if let Some(rest) = mem_clean
        .strip_prefix("memory/projects/")
        .and_then(|s| s.strip_suffix(".md"))
    {
        if !rest.is_empty() && !rest.contains('/') {
            return Some(format!("domain:{rest}"));
        }
    }
    if let Some(rest) = mem_clean
        .strip_prefix("memory/scopes/")
        .and_then(|s| s.strip_suffix(".md"))
    {
        if !rest.is_empty() && !rest.contains('/') {
            return Some(rest.replace("__", ":"));
        }
    }
    None
}

/// Render a single unified, human-editable scope Markdown file (Pinned + Hot + Archive + Historical).
pub fn render_scope_markdown(scope: &str, items: &[&MemoryRecord], now_iso: &str) -> String {
    let mut sorted: Vec<&MemoryRecord> = items.to_vec();
    sorted.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });

    let pinned_items: Vec<&MemoryRecord> = sorted
        .iter()
        .copied()
        .filter(|r| r.status == "active" && r.pinned)
        .collect();
    let hot_items: Vec<&MemoryRecord> = sorted
        .iter()
        .copied()
        .filter(|r| r.status == "active" && !r.pinned && r.tier == "hot")
        .collect();
    let archive_items: Vec<&MemoryRecord> = sorted
        .iter()
        .copied()
        .filter(|r| r.status == "active" && !r.pinned && r.tier != "hot")
        .collect();
    let hist_items: Vec<&MemoryRecord> = sorted
        .iter()
        .copied()
        .filter(|r| r.status != "active")
        .collect();
    let active_count = pinned_items.len() + hot_items.len() + archive_items.len();

    let mut md = format!(
        "---\ntype: memory-scope\nscope: {scope}\nactive: {active_count}\npinned: {}\nhot: {}\narchive: {}\nhistorical: {}\nupdated_at: {now_iso}\n---\n\n# 记忆作用域 · `{scope}`\n\n> Markdown 真源：可直接编辑、删除或新增 `- **[fact]** 记忆内容 #标签`，保存后自动增量同步索引与语义向量。\n\n",
        pinned_items.len(),
        hot_items.len(),
        archive_items.len(),
        hist_items.len(),
    );

    if !pinned_items.is_empty() {
        md.push_str("## ★ 核心置顶（Pinned）\n\n");
        for r in &pinned_items {
            md.push_str(&format_record_md_line(r));
        }
        md.push('\n');
    }
    if !hot_items.is_empty() {
        md.push_str("## 🔥 热记忆（Hot · 常驻上下文）\n\n");
        for r in &hot_items {
            md.push_str(&format_record_md_line(r));
        }
        md.push('\n');
    }
    if !archive_items.is_empty() {
        md.push_str("## 📦 归档记忆（Archive · 语义按需召回）\n\n");
        for r in &archive_items {
            md.push_str(&format_record_md_line(r));
        }
        md.push('\n');
    }
    if !hist_items.is_empty() {
        md.push_str("## 🕒 历史演化（只读参考）\n\n");
        for r in hist_items.iter().take(30) {
            let sup = r
                .superseded_by
                .as_deref()
                .map(|s| format!(" → 已被 `{s}` 替代"))
                .unwrap_or_default();
            md.push_str(&format!(
                "- ~~{}~~ _([{} · {} · {}]{sup} · `{}`)_\n",
                escape_md_inline(&r.content),
                r.kind,
                r.status,
                r.updated_at.format("%Y-%m-%d %H:%M"),
                r.id
            ));
        }
        md.push('\n');
    }
    md
}

/// Extract ONLY the hot & pinned memory items from a unified scope Markdown file for LLM prompt
/// injection (stripping YAML frontmatter, archive sections, and historical audit trails).
/// Returns an empty string when no hot/pinned bullets exist.
pub fn extract_hot_markdown(raw: &str) -> String {
    let trimmed_start = raw.trim_start_matches('\u{feff}');
    let mut body = trimmed_start;
    if let Some(after_open) = trimmed_start
        .strip_prefix("---\n")
        .or_else(|| trimmed_start.strip_prefix("---\r\n"))
    {
        if let Some(end_idx) = after_open.find("\n---") {
            body = after_open[end_idx + 4..].trim_start_matches(['\r', '\n']);
        }
    }

    let mut include_section = true;
    let mut out_lines = Vec::new();
    let mut has_bullet = false;
    for line in body.lines() {
        let t = line.trim();
        if t.starts_with("## ") {
            let low = t.to_lowercase();
            include_section = !(low.contains("归档")
                || low.contains("archive")
                || low.contains("历史")
                || low.contains("superseded")
                || low.contains("obsolete"));
            if include_section {
                out_lines.push(line.to_owned());
            }
            continue;
        }
        if !include_section || t.starts_with("# ") || t.starts_with('>') {
            continue;
        }
        if (t.starts_with("- ") || t.starts_with("* ")) && !t.starts_with("- ~~") {
            has_bullet = true;
            // Strip internal HTML metadata comments to keep prompt tokens clean.
            let clean = match line.rfind("<!--") {
                Some(idx) if line[idx..].contains("-->") => line[..idx].trim_end(),
                _ => line,
            };
            out_lines.push(clean.to_owned());
        }
    }
    if !has_bullet {
        return String::new();
    }
    out_lines.join("\n").trim().to_owned()
}

pub fn safe_scope_filename(scope: &str) -> String {
    scope
        .trim()
        .replace([':', '/', '\\'], "__")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn normalize_memory_tags(raw_tags: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in raw_tags {
        let cleaned = raw.trim().trim_start_matches('#').trim();
        if cleaned.is_empty() || cleaned.len() > 48 {
            continue;
        }
        let lower = cleaned.to_lowercase();
        if seen.insert(lower) {
            out.push(cleaned.to_owned());
        }
    }
    out
}

pub fn markdown_fingerprint(text: &str) -> (usize, u64) {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in text.as_bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (text.len(), hash)
}

/// Materialize clean, human-editable Markdown files into `vault/` (zero JSONL & zero duplicate
/// memory files):
/// - `_ai/memory/INDEX.md`
/// - `_ai/memory/user.md`
/// - `_ai/memory/agents/<agent>.md`
/// - `_ai/memory/projects/<project>.md`
pub fn materialize_memory_vault(
    paths: &DataPaths,
    records: &[MemoryRecord],
) -> Result<Vec<MemoryVaultFile>, DomainError> {
    let (files, _) = materialize_memory_vault_with_fingerprints(paths, records)?;
    Ok(files)
}

pub type VaultFileFingerprints = BTreeMap<String, (usize, u64)>;

pub fn materialize_memory_vault_with_fingerprints(
    paths: &DataPaths,
    records: &[MemoryRecord],
) -> Result<(Vec<MemoryVaultFile>, VaultFileFingerprints), DomainError> {
    let vault_root = paths.vault_dir();
    let mem_dir = memory_vault_dir(paths);
    std::fs::create_dir_all(&mem_dir)?;

    let now_iso = Utc::now().to_rfc3339();
    let mut files = Vec::new();
    let mut fingerprints: BTreeMap<String, (usize, u64)> = BTreeMap::new();

    let mut by_scope: BTreeMap<String, Vec<&MemoryRecord>> = BTreeMap::new();
    let mut total_active = 0usize;
    let mut total_hot = 0usize;
    let mut total_archive = 0usize;
    let mut total_pinned = 0usize;
    let mut total_historical = 0usize;

    for r in records {
        by_scope.entry(r.scope.clone()).or_default().push(r);
        if r.status == "active" {
            total_active += 1;
            if r.tier == "hot" {
                total_hot += 1;
            } else {
                total_archive += 1;
            }
            if r.pinned {
                total_pinned += 1;
            }
        } else {
            total_historical += 1;
        }
    }

    let mut scope_summary_rows = Vec::new();
    for (scope, items) in by_scope {
        let pinned_cnt = items
            .iter()
            .filter(|r| r.status == "active" && r.pinned)
            .count();
        let hot_cnt = items
            .iter()
            .filter(|r| r.status == "active" && !r.pinned && r.tier == "hot")
            .count();
        let archive_cnt = items
            .iter()
            .filter(|r| r.status == "active" && !r.pinned && r.tier != "hot")
            .count();
        let hist_cnt = items.iter().filter(|r| r.status != "active").count();
        let active_count = pinned_cnt + hot_cnt + archive_cnt;

        let rel_path = scope_vault_rel_path_in(&vault_root, &scope);
        let md = render_scope_markdown(&scope, &items, &now_iso);
        let abs = vault_root.join(&rel_path);
        if let Some(rest) = rel_path.strip_prefix("projects/") {
            if let Some((slug, _)) = rest.split_once('/') {
                ensure_git_info_exclude_astmora(&vault_root.join("projects").join(slug));
            }
        }
        if let Some(parent) = abs.parent() {
            std::fs::create_dir_all(parent)?;
        }
        atomic_write_bytes(&abs, md.as_bytes())?;
        fingerprints.insert(rel_path.clone(), markdown_fingerprint(&md));

        let wiki_target = rel_path.trim_end_matches(".md");
        scope_summary_rows.push(format!(
            "| [[{wiki_target}\\|{scope}]] | {active_count} | {pinned_cnt} | {hot_cnt} | {archive_cnt} | {hist_cnt} |"
        ));
        files.push(MemoryVaultFile {
            path: rel_path,
            title: format!("作用域 · {scope}"),
            category: "scope".to_owned(),
            scope: Some(scope),
            item_count: active_count,
            updated_at: now_iso.clone(),
        });
    }

    // Render `_ai/memory/INDEX.md`.
    let mut index_md = format!(
        "---\ntype: memory-index\nactive: {total_active}\nhot: {total_hot}\narchive: {total_archive}\npinned: {total_pinned}\nhistorical: {total_historical}\nupdated_at: {now_iso}\n---\n\n# 记忆库总览（Memory Vault）\n\n> 真源存储：`projects/<p>/.astmora/memory.md` + `_ai/memory/{{user.md,agents/*.md,projects/*.md}}` · 检索索引：SQLite FTS5 + 2560 维语义向量（可随时从 `.md` 重建）。\n\n## 核心指标\n\n| 活跃记忆 | 置顶 Pinned | 热记忆 Hot | 归档 Archive | 历史演化 |\n| :---: | :---: | :---: | :---: | :---: |\n| **{total_active}** | {total_pinned} | {total_hot} | {total_archive} | {total_historical} |\n\n## 作用域视图\n\n"
    );
    if scope_summary_rows.is_empty() {
        index_md.push_str("_暂无记忆记录。_\n");
    } else {
        index_md.push_str(
            "| 作用域 | 活跃 | Pinned | Hot | Archive | 历史 |\n| :--- | :---: | :---: | :---: | :---: | :---: |\n",
        );
        for row in &scope_summary_rows {
            index_md.push_str(row);
            index_md.push('\n');
        }
    }

    atomic_write_bytes(&mem_dir.join("INDEX.md"), index_md.as_bytes())?;
    fingerprints.insert(
        "_ai/memory/INDEX.md".to_owned(),
        markdown_fingerprint(&index_md),
    );
    files.insert(
        0,
        MemoryVaultFile {
            path: "_ai/memory/INDEX.md".to_owned(),
            title: "记忆库总览".to_owned(),
            category: "index".to_owned(),
            scope: None,
            item_count: total_active,
            updated_at: now_iso,
        },
    );

    Ok((files, fingerprints))
}

/// Forgiving bidirectional parser for a `memory-vault/scopes/<safe>.md` file.
/// Returns `(resolved_scope, parsed_active_entries)`.
pub fn parse_scope_markdown(
    fallback_scope: &str,
    markdown: &str,
) -> (String, Vec<ParsedVaultMemory>) {
    let mut resolved_scope = fallback_scope.trim().to_owned();
    let mut body = markdown;

    // Parse optional YAML frontmatter (`--- ... ---`).
    let trimmed_start = markdown.trim_start_matches('\u{feff}');
    if let Some(after_open) = trimmed_start
        .strip_prefix("---\n")
        .or_else(|| trimmed_start.strip_prefix("---\r\n"))
    {
        if let Some(end_idx) = after_open.find("\n---") {
            let fm = &after_open[..end_idx];
            for line in fm.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    if k.trim().eq_ignore_ascii_case("scope") {
                        let val = v.trim().trim_matches('"').trim_matches('\'');
                        if !val.is_empty() {
                            resolved_scope = val.to_owned();
                        }
                    }
                }
            }
            let rest = &after_open[end_idx + 4..];
            body = rest.trim_start_matches(['\r', '\n']);
        }
    }

    let mut current_tier = MemoryTier::Hot;
    let mut current_pinned = false;
    let mut in_historical = false;
    let mut out = Vec::new();

    for raw_line in body.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("## ") {
            let lower = trimmed.to_lowercase();
            if lower.contains("历史")
                || lower.contains("superseded")
                || lower.contains("forgotten")
                || lower.contains("obsolete")
            {
                in_historical = true;
            } else if lower.contains("置顶") || lower.contains("pinned") {
                in_historical = false;
                current_tier = MemoryTier::Hot;
                current_pinned = true;
            } else if lower.contains("归档") || lower.contains("archive") {
                in_historical = false;
                current_tier = MemoryTier::Archive;
                current_pinned = false;
            } else {
                in_historical = false;
                current_tier = MemoryTier::Hot;
                current_pinned = false;
            }
            continue;
        }
        if in_historical || trimmed.starts_with('#') || trimmed.starts_with('>') {
            continue;
        }
        let Some(bullet) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        else {
            continue;
        };
        let bullet = bullet.trim();
        if bullet.is_empty() || bullet.starts_with("~~") {
            continue;
        }

        if let Some(parsed) = parse_memory_bullet_line(bullet, current_tier, current_pinned) {
            out.push(parsed);
        }
    }

    (resolved_scope, out)
}

fn parse_memory_bullet_line(
    raw: &str,
    default_tier: MemoryTier,
    default_pinned: bool,
) -> Option<ParsedVaultMemory> {
    let mut s = raw.trim().to_owned();
    let mut id: Option<String> = None;
    let mut origin = "manual".to_owned();
    let mut pinned = default_pinned;
    let mut kind = MemoryKind::Fact;
    let mut confidence: Option<f32> = None;
    let mut hit_count: Option<u64> = None;
    let mut useful_count: Option<u64> = None;
    let mut negative_count: Option<u64> = None;
    let mut source_session_id: Option<String> = None;
    let mut source_seq: Option<i64> = None;

    // 1. Extract trailing HTML metadata comment: `<!-- id:mem_xxx origin:agent conf:0.85 hits:3 useful:2 neg:1 src:main seq:42 -->`
    if let Some(start) = s.rfind("<!--") {
        if let Some(end_rel) = s[start..].find("-->") {
            let comment = s[start + 4..start + end_rel].trim();
            for token in comment.split_whitespace() {
                if let Some(v) = token.strip_prefix("id:") {
                    let v = v.trim();
                    if !v.is_empty() {
                        id = Some(v.to_owned());
                    }
                } else if let Some(v) = token.strip_prefix("origin:") {
                    let v = v.trim();
                    if !v.is_empty() {
                        origin = v.to_owned();
                    }
                } else if let Some(v) = token.strip_prefix("conf:") {
                    if let Ok(c) = v.trim().parse::<f32>() {
                        if c.is_finite() {
                            confidence = Some(c.clamp(0.0, 1.0));
                        }
                    }
                } else if let Some(v) = token.strip_prefix("hits:") {
                    if let Ok(h) = v.trim().parse::<u64>() {
                        hit_count = Some(h);
                    }
                } else if let Some(v) = token.strip_prefix("useful:") {
                    if let Ok(u) = v.trim().parse::<u64>() {
                        useful_count = Some(u);
                    }
                } else if let Some(v) = token.strip_prefix("neg:") {
                    if let Ok(n) = v.trim().parse::<u64>() {
                        negative_count = Some(n);
                    }
                } else if let Some(v) = token.strip_prefix("src:") {
                    let v = v.trim();
                    if !v.is_empty() {
                        source_session_id = Some(v.to_owned());
                    }
                } else if let Some(v) = token.strip_prefix("seq:") {
                    if let Ok(sq) = v.trim().parse::<i64>() {
                        source_seq = Some(sq);
                    }
                }
            }
            s = format!(
                "{}{}",
                s[..start].trim_end(),
                s[start + end_rel + 3..].trim_start()
            );
        }
    }

    // 2. Also gracefully strip legacy trailing `_(命中 ... · `mem_xxx`)_` if present.
    if let Some(meta_idx) = s.rfind("_(") {
        if s.ends_with(")_") {
            let meta = &s[meta_idx + 2..s.len() - 2];
            if id.is_none() {
                if let Some(bt_start) = meta.rfind('`') {
                    if let Some(prev_bt) = meta[..bt_start].rfind('`') {
                        let cand = meta[prev_bt + 1..bt_start].trim();
                        if cand.starts_with("mem_") {
                            id = Some(cand.to_owned());
                        }
                    }
                }
            }
            s = s[..meta_idx].trim_end().to_owned();
        }
    }

    // 3. Optional leading star `★ `
    if let Some(rest) = s.strip_prefix("★") {
        pinned = true;
        s = rest.trim_start().to_owned();
    }

    // 4. Optional leading `**[rule]**` or `**[rule · origin]**` or `[rule]`
    let prefix_extracted = if let Some(rest) = s.strip_prefix("**[") {
        rest.find("]**")
            .map(|end| (&rest[..end], rest[end + 3..].trim_start()))
    } else if let Some(rest) = s.strip_prefix('[') {
        rest.find(']')
            .map(|end| (&rest[..end], rest[end + 1..].trim_start()))
    } else {
        None
    };
    if let Some((badge, rest)) = prefix_extracted {
        let mut parts = badge.split('·').map(str::trim);
        if let Some(k) = parts.next() {
            kind = MemoryKind::parse(k);
        }
        if let Some(orig) = parts.next() {
            if !orig.is_empty() {
                origin = orig.to_owned();
            }
        }
        s = rest.to_owned();
    }

    // 5. Extract inline `#tag` tokens (strip trailing tag tokens from content so content stays crisp).
    let (clean_content, tags) = extract_inline_hashtags(&s);
    if clean_content.is_empty() {
        return None;
    }

    Some(ParsedVaultMemory {
        id,
        kind,
        tier: default_tier,
        pinned,
        origin,
        content: clean_content,
        tags,
        confidence,
        hit_count,
        useful_count,
        negative_count,
        source_session_id,
        source_seq,
    })
}

fn extract_inline_hashtags(input: &str) -> (String, Vec<String>) {
    let mut tags = Vec::new();
    let mut kept_tokens: Vec<&str> = Vec::new();
    let tokens: Vec<&str> = input.split_whitespace().collect();

    // Collect trailing `#tag` tokens cleanly, and also recognize any inline `#tag` without stripping mid-sentence prose.
    let mut trailing_start = tokens.len();
    while trailing_start > 0 && is_hashtag_token(tokens[trailing_start - 1]) {
        trailing_start -= 1;
    }

    for (idx, tok) in tokens.iter().enumerate() {
        if is_hashtag_token(tok) {
            tags.push(tok.trim_start_matches('#').to_owned());
            if idx < trailing_start {
                kept_tokens.push(tok);
            }
        } else {
            kept_tokens.push(tok);
        }
    }

    let content = kept_tokens.join(" ").trim().to_owned();
    (content, normalize_memory_tags(&tags))
}

fn is_hashtag_token(tok: &str) -> bool {
    let Some(rest) = tok.strip_prefix('#') else {
        return false;
    };
    if rest.is_empty() || rest.starts_with('#') || rest.len() > 48 {
        return false;
    }
    rest.chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ':' | '/' | '.'))
}

/// Safely resolve a canonical relative memory vault path (`_ai/memory/...`) inside the
/// unified Workspace / Vault root (preventing directory traversal).
pub fn resolve_vault_markdown_path(
    paths: &DataPaths,
    rel_path: &str,
) -> Result<PathBuf, DomainError> {
    let clean = rel_path.trim().trim_start_matches('/');
    if clean.is_empty() || clean.contains("..") || clean.contains('\\') || !clean.ends_with(".md") {
        return Err(DomainError::InvalidInput(format!(
            "invalid memory vault path: '{rel_path}'"
        )));
    }
    let allowed = clean == "_ai/memory/INDEX.md" || infer_scope_from_rel_path(clean).is_some();
    if !allowed {
        return Err(DomainError::InvalidInput(format!(
            "memory vault path outside canonical _ai/memory scopes: '{rel_path}'"
        )));
    }
    let root = paths.vault_dir();
    let candidate = root.join(clean);
    if !candidate.starts_with(&root) {
        return Err(DomainError::InvalidInput(format!(
            "memory vault path escapes root: '{rel_path}'"
        )));
    }
    Ok(candidate)
}

pub fn list_existing_vault_files(paths: &DataPaths) -> Result<Vec<MemoryVaultFile>, DomainError> {
    let mem_dir = memory_vault_dir(paths);
    let mut out = Vec::new();

    let index = mem_dir.join("INDEX.md");
    if index.is_file() {
        out.push(file_meta_from_disk(
            &index,
            "_ai/memory/INDEX.md",
            "记忆库总览",
            "index",
            None,
        ));
    }

    let user_md = mem_dir.join("user.md");
    if user_md.is_file() {
        out.push(file_meta_from_disk(
            &user_md,
            "_ai/memory/user.md",
            "作用域 · user",
            "scope",
            Some("user".to_owned()),
        ));
    }

    let agents_dir = mem_dir.join("agents");
    if agents_dir.is_dir() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&agents_dir)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
            .collect();
        entries.sort();
        for p in entries {
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let id = name.trim_end_matches(".md");
            let scope = format!("agent:{id}");
            out.push(file_meta_from_disk(
                &p,
                &format!("_ai/memory/agents/{name}"),
                &format!("作用域 · {scope}"),
                "scope",
                Some(scope),
            ));
        }
    }

    let mut seen_domain_scopes: HashSet<String> = HashSet::new();
    let projects_root = paths.vault_dir().join("projects");
    if projects_root.is_dir() {
        let mut proj_dirs: Vec<PathBuf> = std::fs::read_dir(&projects_root)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        proj_dirs.sort();
        for p_dir in proj_dirs {
            let Some(slug) = p_dir.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if slug.is_empty() || slug.starts_with('.') || slug.starts_with('_') {
                continue;
            }
            let mem_file = p_dir.join(".astmora").join("memory.md");
            if mem_file.is_file() {
                let scope = format!("domain:{slug}");
                seen_domain_scopes.insert(scope.to_ascii_lowercase());
                out.push(file_meta_from_disk(
                    &mem_file,
                    &format!("projects/{slug}/.astmora/memory.md"),
                    &format!("作用域 · {scope}"),
                    "scope",
                    Some(scope),
                ));
            }
        }
    }

    let projects_mem_dir = mem_dir.join("projects");
    if projects_mem_dir.is_dir() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&projects_mem_dir)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
            .collect();
        entries.sort();
        for p in entries {
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let slug = name.trim_end_matches(".md");
            let scope = format!("domain:{slug}");
            if seen_domain_scopes.contains(&scope.to_ascii_lowercase()) {
                continue;
            }
            out.push(file_meta_from_disk(
                &p,
                &format!("_ai/memory/projects/{name}"),
                &format!("作用域 · {scope}"),
                "scope",
                Some(scope),
            ));
        }
    }

    let scopes_dir = mem_dir.join("scopes");
    if scopes_dir.is_dir() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&scopes_dir)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
            .collect();
        entries.sort();
        for p in entries {
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let stem = name.trim_end_matches(".md").replace("__", ":");
            out.push(file_meta_from_disk(
                &p,
                &format!("_ai/memory/scopes/{name}"),
                &format!("作用域 · {stem}"),
                "scope",
                Some(stem),
            ));
        }
    }

    Ok(out)
}

fn file_meta_from_disk(
    path: &Path,
    rel: &str,
    title: &str,
    category: &str,
    scope: Option<String>,
) -> MemoryVaultFile {
    let raw = std::fs::read_to_string(path).unwrap_or_default();
    let item_count = raw
        .lines()
        .filter(|l| {
            let t = l.trim();
            (t.starts_with("- ") || t.starts_with("* ")) && !t.starts_with("- ~~")
        })
        .count();
    let updated_at = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .map(|t| DateTime::<Utc>::from(t).to_rfc3339())
        .unwrap_or_else(|_| Utc::now().to_rfc3339());
    MemoryVaultFile {
        path: rel.to_owned(),
        title: title.to_owned(),
        category: category.to_owned(),
        scope,
        item_count,
        updated_at,
    }
}

fn format_record_md_line(r: &MemoryRecord) -> String {
    let pin = if r.pinned { "★ " } else { "" };
    let tags_suffix = if r.tags.is_empty() {
        String::new()
    } else {
        let joined: Vec<String> = r.tags.iter().map(|t| format!("#{t}")).collect();
        format!(" {}", joined.join(" "))
    };
    let hits_meta = if r.hit_count > 0 {
        format!(" hits:{}", r.hit_count)
    } else {
        String::new()
    };
    let useful_meta = if r.useful_count > 0 {
        format!(" useful:{}", r.useful_count)
    } else {
        String::new()
    };
    let neg_meta = if r.negative_count > 0 {
        format!(" neg:{}", r.negative_count)
    } else {
        String::new()
    };
    let src_meta = r
        .source_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains(char::is_whitespace))
        .map(|s| format!(" src:{s}"))
        .unwrap_or_default();
    let seq_meta = r
        .source_seq
        .map(|sq| format!(" seq:{sq}"))
        .unwrap_or_default();
    format!(
        "- {pin}**[{}]** {}{tags_suffix} <!-- id:{} origin:{} conf:{:.2}{hits_meta}{useful_meta}{neg_meta}{src_meta}{seq_meta} -->\n",
        r.kind,
        escape_md_inline(&r.content),
        r.id,
        r.origin,
        r.confidence.clamp(0.0, 1.0),
    )
}

pub fn escape_md_inline(s: &str) -> String {
    s.replace(['\r', '\n'], " ").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_git_info_exclude_astmora_is_idempotent_and_keeps_gitignore_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("myo");
        std::fs::create_dir_all(proj.join(".git").join("info")).unwrap();
        std::fs::write(proj.join(".git/info/exclude"), "/PROJECT.md\n").unwrap();

        ensure_git_info_exclude_astmora(&proj);
        let first = std::fs::read_to_string(proj.join(".git/info/exclude")).unwrap();
        assert!(first.contains("/PROJECT.md"));
        assert!(first.contains("/.astmora/"));
        assert!(!proj.join(".gitignore").exists());

        ensure_git_info_exclude_astmora(&proj);
        let second = std::fs::read_to_string(proj.join(".git/info/exclude")).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn scope_vault_rel_path_in_routes_real_projects_to_dot_astmora_and_parses_back() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("projects").join("myo")).unwrap();

        let p_real = scope_vault_rel_path_in(tmp.path(), "domain:myo");
        assert_eq!(p_real, "projects/myo/.astmora/memory.md");
        assert_eq!(
            infer_scope_from_rel_path(&p_real).as_deref(),
            Some("domain:myo")
        );

        let p_virtual = scope_vault_rel_path_in(tmp.path(), "domain:workstation");
        assert_eq!(p_virtual, "_ai/memory/projects/workstation.md");
        assert_eq!(
            infer_scope_from_rel_path(&p_virtual).as_deref(),
            Some("domain:workstation")
        );
    }
}
