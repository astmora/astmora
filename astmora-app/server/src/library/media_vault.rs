use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use astmora_core::domain::atomic_write_bytes;

use super::{
    media::{MediaAsset, MediaListFilter, UpdateAssetReq},
    store::MindStore,
    vault_layout::{is_sync_conflict_filename, resolve_vault_root},
};

pub fn media_meta_dir(data_dir: &Path) -> PathBuf {
    resolve_vault_root(data_dir).join("media").join("_meta")
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MediaRebuildReport {
    pub meta_dir: String,
    pub libraries_scanned: usize,
    pub files_discovered: usize,
    pub sidecars_scanned: usize,
    pub metadata_restored: usize,
    pub unchanged: usize,
    pub errors: Vec<String>,
}

fn sidecar_path(data_dir: &Path, asset_id: &str) -> PathBuf {
    let safe: String = asset_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    media_meta_dir(data_dir).join(format!("{safe}.md"))
}

fn yaml_scalar(raw: &str) -> String {
    let clean = raw.replace(['\r', '\n'], " ");
    if clean.is_empty()
        || clean.contains(':')
        || clean.contains('#')
        || clean.contains('[')
        || clean.contains(']')
        || clean.contains('"')
        || clean.contains('\'')
        || clean.starts_with(' ')
        || clean.ends_with(' ')
    {
        format!("\"{}\"", clean.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        clean
    }
}

fn unquote(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        s[1..s.len() - 1]
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    } else if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        s[1..s.len() - 1].to_owned()
    } else {
        s.to_owned()
    }
}

fn parse_yaml_list(raw: &str) -> Vec<String> {
    let t = raw.trim();
    let inner = t
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(t);
    inner
        .split(',')
        .map(unquote)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Render a media/asset metadata card as clean Markdown with YAML frontmatter (SSOT companion).
pub fn encode_asset_sidecar(asset: &MediaAsset) -> String {
    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(&format!("id: {}\n", yaml_scalar(&asset.id)));
    out.push_str(&format!("library_id: {}\n", yaml_scalar(&asset.library_id)));
    out.push_str(&format!("space: {}\n", yaml_scalar(&asset.space)));
    out.push_str(&format!("rel_path: {}\n", yaml_scalar(&asset.rel_path)));
    out.push_str(&format!("filename: {}\n", yaml_scalar(&asset.filename)));
    out.push_str(&format!("sha256: {}\n", yaml_scalar(&asset.sha256)));
    out.push_str(&format!("media_kind: {}\n", yaml_scalar(&asset.media_kind)));
    out.push_str(&format!("title: {}\n", yaml_scalar(&asset.title)));
    if !asset.tags.is_empty() {
        let items: Vec<String> = asset.tags.iter().map(|t| yaml_scalar(t)).collect();
        out.push_str(&format!("tags: [{}]\n", items.join(", ")));
    } else {
        out.push_str("tags: []\n");
    }
    out.push_str(&format!("starred: {}\n", asset.starred));
    out.push_str(&format!(
        "triage_status: {}\n",
        yaml_scalar(&asset.triage_status)
    ));
    match asset.agent_visible_override {
        Some(v) => out.push_str(&format!("agent_visible_override: {v}\n")),
        None => out.push_str("agent_visible_override: null\n"),
    }
    if !asset.album_ids.is_empty() {
        let items: Vec<String> = asset.album_ids.iter().map(|a| yaml_scalar(a)).collect();
        out.push_str(&format!("albums: [{}]\n", items.join(", ")));
    }
    out.push_str(&format!("updated_at: {}\n", asset.updated_at));
    out.push_str("---\n\n");

    out.push_str("## 摘要 / Caption\n\n");
    let cap = asset.caption.trim();
    if !cap.is_empty() {
        out.push_str(cap);
        out.push('\n');
    }
    out.push_str("\n## OCR / 转写文本\n\n");
    let ocr = asset.ocr_text.trim();
    if !ocr.is_empty() {
        out.push_str(ocr);
        out.push('\n');
    }
    out
}

/// Atomically persist a media asset's Markdown sidecar card to `.data/media/.meta/<id>.md`.
pub fn write_asset_sidecar(data_dir: &Path, asset: &MediaAsset) -> Result<PathBuf, String> {
    let dir = media_meta_dir(data_dir);
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("create media .meta dir '{}': {e}", dir.display()))?;
    let path = sidecar_path(data_dir, &asset.id);
    let encoded = encode_asset_sidecar(asset);
    let existing = std::fs::read_to_string(&path).ok();
    if existing.as_deref() != Some(encoded.as_str()) {
        atomic_write_bytes(&path, encoded.as_bytes())
            .map_err(|e| format!("write media sidecar '{}': {e}", path.display()))?;
    }
    Ok(path)
}

/// Remove a purged media asset's Markdown sidecar card from disk.
pub fn remove_asset_sidecar(data_dir: &Path, asset_id: &str) {
    let _ = std::fs::remove_file(sidecar_path(data_dir, asset_id));
}

/// Materialize Markdown sidecar cards for all active media assets currently indexed in SQLite.
pub fn materialize_all_sidecars(store: &MindStore, data_dir: &Path) -> usize {
    let filter = MediaListFilter {
        limit: Some(5000),
        ..Default::default()
    };
    let Ok(assets) = store.list_media_assets(&filter) else {
        return 0;
    };
    let mut written = 0usize;
    for asset in assets {
        if asset.trashed_at.is_some() {
            continue;
        }
        if write_asset_sidecar(data_dir, &asset).is_ok() {
            written += 1;
        }
    }
    written
}

#[derive(Default)]
struct ParsedSidecar {
    id: String,
    library_id: String,
    rel_path: String,
    sha256: String,
    title: String,
    tags: Vec<String>,
    starred: bool,
    agent_visible_override: Option<bool>,
    caption: String,
    ocr_text: String,
}

fn parse_asset_sidecar(raw: &str) -> Option<ParsedSidecar> {
    let trimmed = raw.trim_start_matches('\u{feff}');
    let after_open = trimmed
        .strip_prefix("---\n")
        .or_else(|| trimmed.strip_prefix("---\r\n"))?;
    let end_idx = after_open.find("\n---")?;
    let fm = &after_open[..end_idx];
    let rest = &after_open[end_idx + 4..];
    let body = rest.trim_start_matches(['\r', '\n']);

    let mut parsed = ParsedSidecar::default();
    for line in fm.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        match key.as_str() {
            "id" => parsed.id = unquote(val),
            "library_id" => parsed.library_id = unquote(val),
            "rel_path" => parsed.rel_path = unquote(val),
            "sha256" => parsed.sha256 = unquote(val),
            "title" => parsed.title = unquote(val),
            "tags" => parsed.tags = parse_yaml_list(val),
            "starred" => parsed.starred = val.eq_ignore_ascii_case("true"),
            "agent_visible_override" => {
                if val.eq_ignore_ascii_case("true") {
                    parsed.agent_visible_override = Some(true);
                } else if val.eq_ignore_ascii_case("false") {
                    parsed.agent_visible_override = Some(false);
                } else {
                    parsed.agent_visible_override = None;
                }
            }
            _ => {}
        }
    }

    // Parse `## 摘要 / Caption` and `## OCR / 转写文本` sections cleanly.
    let mut section = "";
    let mut cap_lines = Vec::new();
    let mut ocr_lines = Vec::new();
    for line in body.lines() {
        let lt = line.trim();
        if lt.starts_with("## ") {
            let low = lt.to_ascii_lowercase();
            if low.contains("caption") || lt.contains("摘要") {
                section = "caption";
            } else if low.contains("ocr") || lt.contains("转写") {
                section = "ocr";
            } else {
                section = "";
            }
            continue;
        }
        match section {
            "caption" => cap_lines.push(line),
            "ocr" => ocr_lines.push(line),
            _ => {}
        }
    }
    parsed.caption = cap_lines.join("\n").trim().to_owned();
    parsed.ocr_text = ocr_lines.join("\n").trim().to_owned();

    if parsed.id.is_empty() && parsed.sha256.is_empty() && parsed.rel_path.is_empty() {
        return None;
    }
    Some(parsed)
}

/// Scan all media libraries on disk (recovering raw files if `library.db` was deleted), then
/// reconcile human/AI metadata (`title`, `tags`, `starred`, `caption`, `ocr_text`, visibility)
/// from `.data/media/.meta/*.md` sidecar cards into SQLite + FTS5.
pub async fn reconcile_media_from_disk(
    store: &MindStore,
    data_dir: &Path,
    vault_root: &Path,
) -> MediaRebuildReport {
    let meta_dir = media_meta_dir(data_dir);
    let _ = std::fs::create_dir_all(&meta_dir);
    let mut report = MediaRebuildReport {
        meta_dir: meta_dir.display().to_string(),
        ..Default::default()
    };

    // 0. Ensure every `vault/projects/<slug>/ui` is auto-registered as a media library.
    let _ = store.ensure_project_media_libraries(vault_root);

    // 1. Re-scan configured media directories so raw files exist in `media_assets`.
    if let Ok(libs) = store.list_media_libraries() {
        for lib in libs {
            if Path::new(&lib.root_path).is_dir() {
                report.libraries_scanned += 1;
                if let Ok(rep) = store.scan_media_library(&lib.id, vault_root).await {
                    report.files_discovered += rep.added + rep.updated;
                }
            }
        }
    }

    // 2. Reconcile `.data/media/.meta/*.md` sidecar cards idempotently.
    let mut md_files: Vec<PathBuf> = std::fs::read_dir(&meta_dir)
        .ok()
        .map(|rd| {
            rd.filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.extension().and_then(|s| s.to_str()) == Some("md")
                        && !p
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(is_sync_conflict_filename)
                })
                .collect()
        })
        .unwrap_or_default();
    md_files.sort();

    let all_assets = store
        .list_media_assets(&MediaListFilter {
            limit: Some(5000),
            ..Default::default()
        })
        .unwrap_or_default();

    for path in md_files {
        report.sidecars_scanned += 1;
        let Ok(raw) = std::fs::read_to_string(&path) else {
            report
                .errors
                .push(format!("read sidecar failed: {}", path.display()));
            continue;
        };
        let Some(parsed) = parse_asset_sidecar(&raw) else {
            continue;
        };

        // Resolve target asset by exact ID, or by (library_id + rel_path), or by sha256 (post-DB-wipe recovery!).
        let matched = all_assets
            .iter()
            .find(|a| !parsed.id.is_empty() && a.id == parsed.id)
            .or_else(|| {
                all_assets.iter().find(|a| {
                    !parsed.library_id.is_empty()
                        && !parsed.rel_path.is_empty()
                        && a.library_id == parsed.library_id
                        && a.rel_path == parsed.rel_path
                })
            })
            .or_else(|| {
                all_assets
                    .iter()
                    .find(|a| !parsed.sha256.is_empty() && a.sha256 == parsed.sha256)
            });

        let Some(asset) = matched else {
            continue;
        };

        let same_title = parsed.title.is_empty() || asset.title == parsed.title;
        let same_caption = asset.caption.trim() == parsed.caption.trim();
        let same_ocr = asset.ocr_text.trim() == parsed.ocr_text.trim();
        let same_tags = asset.tags == parsed.tags;
        let same_starred = asset.starred == parsed.starred;
        let same_vis = asset.agent_visible_override == parsed.agent_visible_override;

        if same_title && same_caption && same_ocr && same_tags && same_starred && same_vis {
            report.unchanged += 1;
            continue;
        }

        let req = UpdateAssetReq {
            title: if parsed.title.is_empty() {
                None
            } else {
                Some(parsed.title)
            },
            caption: Some(parsed.caption),
            ocr_text: Some(parsed.ocr_text),
            tags: Some(parsed.tags),
            starred: Some(parsed.starred),
            agent_visible_override: Some(parsed.agent_visible_override),
        };
        match store.update_media_asset(&asset.id, &req) {
            Ok(_) => report.metadata_restored += 1,
            Err(e) => report.errors.push(format!("{}: {e}", asset.id)),
        }
    }

    report
}
