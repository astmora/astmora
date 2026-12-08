use std::{fs::File, io::Read, path::Path, time::UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::store::{FileMetaStore, FileMetadataRecord};

const MAX_WALK_ENTRIES: usize = 15_000;
const MAX_CONTENT_SCAN_BYTES: u64 = 512 * 1024;

#[derive(Clone, Debug, Deserialize)]
pub struct WorkspaceSearchQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub root_path: String,
    #[serde(default)]
    pub include_content: bool,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub starred: Option<bool>,
    #[serde(default)]
    pub min_size: Option<u64>,
    #[serde(default)]
    pub max_size: Option<u64>,
    #[serde(default = "default_search_limit")]
    pub limit: usize,
}

fn default_search_limit() -> usize {
    100
}

#[derive(Clone, Debug, Serialize)]
pub struct ContentMatchSnippet {
    pub line: usize,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct WorkspaceSearchHit {
    pub name: String,
    pub path: String,
    pub kind: String,
    pub category: String,
    pub size: u64,
    pub modified_at: String,
    pub revision: String,
    pub starred: bool,
    pub tags: Vec<String>,
    pub note: String,
    pub score: i32,
    pub snippets: Vec<ContentMatchSnippet>,
}

pub fn file_category(name: &str, is_dir: bool) -> &'static str {
    if is_dir {
        return "folder";
    }
    let lower = name.to_ascii_lowercase();
    let ext = lower
        .rsplit_once('.')
        .map(|(_, e)| e)
        .unwrap_or(lower.as_str());
    match ext {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" | "avif" | "heic"
        | "psd" => "image",
        "mp4" | "webm" | "mov" | "mkv" | "avi" | "m4v" | "flv" => "video",
        "mp3" | "wav" | "ogg" | "flac" | "m4a" | "aac" | "opus" | "wma" => "audio",
        "zip" | "tar" | "gz" | "tgz" | "bz2" | "7z" | "rar" | "xz" | "apk" | "ipa" => "archive",
        "excalidraw" | "drawio" | "smm" | "mind" | "xmind" | "vsdu" => "diagram",
        "md" | "mdx" | "txt" | "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "csv"
        | "tsv" | "epub" | "rst" | "adoc" | "rtf" => "doc",
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "java" | "c" | "h"
        | "cpp" | "hpp" | "cs" | "php" | "rb" | "swift" | "kt" | "vue" | "svelte" | "sql"
        | "sh" | "bash" | "zsh" | "html" | "htm" | "css" | "scss" | "json" | "yaml" | "yml"
        | "toml" | "xml" | "ini" | "conf" | "env" => "code",
        _ => "other",
    }
}

fn fuzzy_subseq_match(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let mut n_chars = needle.chars();
    let Some(mut target) = n_chars.next() else {
        return true;
    };
    for ch in haystack.chars() {
        if ch == target {
            match n_chars.next() {
                Some(next) => target = next,
                None => return true,
            }
        }
    }
    false
}

fn format_revision(meta: &std::fs::Metadata) -> String {
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{mtime_ns}:{}", meta.len())
}

fn scan_content_matches(abs_path: &Path, needle_lower: &str) -> Vec<ContentMatchSnippet> {
    let Ok(meta) = std::fs::metadata(abs_path) else {
        return Vec::new();
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_CONTENT_SCAN_BYTES {
        return Vec::new();
    }
    let Ok(mut file) = File::open(abs_path) else {
        return Vec::new();
    };
    let mut buf = Vec::with_capacity(meta.len() as usize);
    if file.read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let Ok(text) = std::str::from_utf8(&buf) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        if line.to_ascii_lowercase().contains(needle_lower)
            || line.to_lowercase().contains(needle_lower)
        {
            let trimmed = line.trim();
            let snippet: String = trimmed.chars().take(180).collect();
            out.push(ContentMatchSnippet {
                line: idx + 1,
                text: snippet,
            });
            if out.len() >= 3 {
                break;
            }
        }
    }
    out
}

pub fn search_workspace(
    workspace_root: &Path,
    start_dir: &Path,
    start_rel: &str,
    store: &FileMetaStore,
    query: &WorkspaceSearchQuery,
) -> Result<Vec<WorkspaceSearchHit>, String> {
    let needle = query.q.trim().to_lowercase();
    let kind_filter = query.kind.trim().to_ascii_lowercase();
    let cat_filter = query.category.trim().to_ascii_lowercase();
    let tag_filter = query.tag.trim().to_lowercase();
    let limit = query.limit.clamp(1, 300);

    let mut visited = 0usize;
    let mut queue = Vec::new();
    queue.push((start_dir.to_path_buf(), start_rel.to_owned()));

    let mut candidates: Vec<(
        String,
        String,
        bool,
        &'static str,
        u64,
        String,
        String,
        std::path::PathBuf,
    )> = Vec::new();

    while let Some((dir, rel_dir)) = queue.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            visited += 1;
            if visited > MAX_WALK_ENTRIES {
                break;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if matches!(
                name.as_str(),
                ".git" | ".trash" | "node_modules" | "target" | ".data"
            ) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let is_dir = meta.is_dir();
            let rel_path = if rel_dir.is_empty() {
                name.clone()
            } else {
                format!("{rel_dir}/{name}")
            };
            let abs = entry.path();
            if is_dir {
                queue.push((abs.clone(), rel_path.clone()));
            }
            if !kind_filter.is_empty() && kind_filter != "all" {
                if kind_filter == "directory" && !is_dir {
                    continue;
                }
                if kind_filter == "file" && is_dir {
                    continue;
                }
            }
            let cat = file_category(&name, is_dir);
            if !cat_filter.is_empty() && cat_filter != "all" && cat != cat_filter {
                continue;
            }
            let size = if is_dir { 0 } else { meta.len() };
            if let Some(min_s) = query.min_size {
                if size < min_s {
                    continue;
                }
            }
            if let Some(max_s) = query.max_size {
                if size > max_s {
                    continue;
                }
            }
            let modified_at = meta
                .modified()
                .ok()
                .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339())
                .unwrap_or_default();
            let revision = format_revision(&meta);
            candidates.push((
                name,
                rel_path,
                is_dir,
                cat,
                size,
                modified_at,
                revision,
                abs,
            ));
        }
        if visited > MAX_WALK_ENTRIES {
            break;
        }
    }

    let _ = workspace_root;
    let rel_paths: Vec<String> = candidates.iter().map(|c| c.1.clone()).collect();
    let meta_map = store
        .batch_metadata_for_paths(&rel_paths)
        .unwrap_or_default();

    let mut hits = Vec::new();
    for (name, rel_path, is_dir, cat, size, modified_at, revision, abs) in candidates {
        let rec: Option<&FileMetadataRecord> = meta_map.get(&rel_path);
        let tags = rec.map(|r| r.tags.clone()).unwrap_or_default();
        let note = rec.map(|r| r.note.clone()).unwrap_or_default();
        let starred = rec.map(|r| r.starred).unwrap_or(false);

        if let Some(req_star) = query.starred {
            if starred != req_star {
                continue;
            }
        }
        if !tag_filter.is_empty() && !tags.iter().any(|t| t.to_lowercase() == tag_filter) {
            continue;
        }

        let mut score = 0i32;
        let mut snippets = Vec::new();

        if needle.is_empty() {
            score = 10;
        } else {
            let name_low = name.to_lowercase();
            let path_low = rel_path.to_lowercase();
            let note_low = note.to_lowercase();
            if name_low == needle {
                score = 100;
            } else if name_low.starts_with(&needle) {
                score = 80;
            } else if name_low.contains(&needle) {
                score = 60;
            } else if path_low.contains(&needle) {
                score = 45;
            } else if tags.iter().any(|t| t.to_lowercase().contains(&needle))
                || note_low.contains(&needle)
            {
                score = 40;
            } else if fuzzy_subseq_match(&name_low, &needle) {
                score = 25;
            }

            if query.include_content && !is_dir {
                snippets = scan_content_matches(&abs, &needle);
                if !snippets.is_empty() {
                    score = score.max(50) + (snippets.len() as i32 * 5);
                }
            }

            if score == 0 {
                continue;
            }
        }

        hits.push(WorkspaceSearchHit {
            name,
            path: rel_path,
            kind: if is_dir { "directory" } else { "file" }.to_owned(),
            category: cat.to_owned(),
            size,
            modified_at,
            revision,
            starred,
            tags,
            note,
            score,
            snippets,
        });
    }

    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.path.to_lowercase().cmp(&b.path.to_lowercase()))
    });
    hits.truncate(limit);
    Ok(hits)
}
