use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

use chrono::{DateTime, Datelike, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::process::Command;
use uuid::Uuid;

use astmora_core::domain::{build_fts_query, tokenize_for_fts};

use super::{
    schema::KbDocument,
    store::{normalize_tags, MindStore},
};

pub const VALID_SPACES: &[&str] = &["inbox", "work", "personal", "archive"];
pub const VALID_AI_POLICIES: &[&str] = &["off", "local_only", "cloud_allowed"];

pub fn normalize_space(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "inbox" => "inbox",
        "work" | "workspace" | "project" => "work",
        "personal" | "private" | "life" => "personal",
        "archive" | "cold" => "archive",
        _ => "personal",
    }
}

pub fn normalize_ai_policy(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "local_only" | "local" => "local_only",
        "cloud_allowed" | "cloud" | "auto" => "cloud_allowed",
        _ => "off",
    }
}

/// Resolve the managed Vault root directory:
/// 1. `ASTMORA_MIND_VAULT_ROOT` env var (if set & non-empty)
/// 2. `~/MindVault` (human-readable Markdown vault in `$HOME`)
/// 3. fallback `./MindVault`
pub fn resolve_default_vault_root() -> PathBuf {
    if let Ok(v) = std::env::var("ASTMORA_MIND_VAULT_ROOT") {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            return expand_tilde(trimmed);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join("MindVault");
        }
    }
    PathBuf::from("MindVault")
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    } else if trimmed == "~" {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home);
        }
    }
    PathBuf::from(trimmed)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaLibrary {
    pub id: String,
    pub name: String,
    pub space: String,
    pub storage_mode: String,
    pub root_path: String,
    pub agent_visible: bool,
    pub ai_index_policy: String,
    pub is_system: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_scanned_at: Option<String>,
    pub asset_count: usize,
    pub total_bytes: u64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LinkedNoteRef {
    pub doc_id: String,
    pub title: String,
    pub collection_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaKeyframe {
    pub id: String,
    pub asset_id: String,
    pub timestamp_ms: i64,
    pub thumb_url: String,
    pub ocr_text: String,
    pub caption: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaAsset {
    pub id: String,
    pub library_id: String,
    pub library_name: String,
    pub storage_mode: String,
    pub space: String,
    pub rel_path: String,
    pub abs_path: String,
    pub filename: String,
    pub ext: String,
    pub mime_type: String,
    pub media_kind: String,
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_make: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gps_lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gps_lon: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poster_url: Option<String>,
    pub file_url: String,
    pub title: String,
    pub caption: String,
    pub ocr_text: String,
    pub tags: Vec<String>,
    pub starred: bool,
    pub triage_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_visible_override: Option<bool>,
    pub effective_agent_visible: bool,
    pub exif: Value,
    pub album_ids: Vec<String>,
    pub linked_notes: Vec<LinkedNoteRef>,
    pub ai_status: String,
    pub ai_policy_used: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_library_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_reason: Option<String>,
    #[serde(default)]
    pub keyframes: Vec<MediaKeyframe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trashed_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaAlbum {
    pub id: String,
    pub name: String,
    pub space: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_thumb_url: Option<String>,
    pub item_count: usize,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaVaultSummary {
    pub vault_root: String,
    pub cache_dir: String,
    pub trash_dir: String,
    pub ffmpeg_available: bool,
    pub ffprobe_available: bool,
    pub tesseract_available: bool,
    pub pdftotext_available: bool,
    pub vlm_configured: bool,
    pub vlm_model: String,
    pub ai_indexed_count: usize,
    pub ai_pending_count: usize,
    pub watcher_active: bool,
    pub watched_dirs: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_auto_sync_at: Option<String>,
    pub auto_synced_count: usize,
    pub inbox_count: usize,
    pub trashed_count: usize,
    pub total_assets: usize,
    pub total_bytes: u64,
    pub by_space: HashMap<String, usize>,
    pub by_kind: HashMap<String, usize>,
    pub libraries: Vec<MediaLibrary>,
    pub albums: Vec<MediaAlbum>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct MediaListFilter {
    pub space: Option<String>,
    pub library_id: Option<String>,
    pub album_id: Option<String>,
    pub media_kind: Option<String>,
    pub triage_status: Option<String>,
    pub starred: Option<bool>,
    pub agent_only: Option<bool>,
    #[serde(default, alias = "q")]
    pub query: Option<String>,
    #[serde(default)]
    pub tags: Option<String>,
    #[serde(default)]
    pub tag_mode: Option<String>,
    #[serde(default)]
    pub sort: Option<String>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaScanReport {
    pub library_id: String,
    pub scanned_files: usize,
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
    pub errors: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaUploadOutcome {
    pub asset: MediaAsset,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicate_of: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CreateExternalLibraryReq {
    pub name: String,
    pub root_path: String,
    #[serde(default = "default_personal")]
    pub space: String,
    #[serde(default)]
    pub agent_visible: bool,
    #[serde(default = "default_ai_off")]
    pub ai_index_policy: String,
}

fn default_personal() -> String {
    "personal".to_owned()
}
fn default_ai_off() -> String {
    "off".to_owned()
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpdateLibraryReq {
    pub name: Option<String>,
    pub space: Option<String>,
    pub agent_visible: Option<bool>,
    pub ai_index_policy: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpdateAssetReq {
    pub title: Option<String>,
    pub caption: Option<String>,
    pub ocr_text: Option<String>,
    pub tags: Option<Vec<String>>,
    pub starred: Option<bool>,
    /// `Some(Some(true/false))` sets explicit override; `Some(None)` clears override to inherit library.
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub agent_visible_override: Option<Option<bool>>,
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, Deserialize)]
pub struct OrganizeAssetReq {
    pub target_library_id: String,
    #[serde(default)]
    pub album_ids: Option<Vec<String>>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub caption: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub starred: Option<bool>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct BatchTriageReq {
    pub asset_ids: Vec<String>,
    /// `organize` | `trash` | `restore` | `purge` | `star` | `unstar` | `add_album` | `add_tag` | `remove_tag`
    pub action: String,
    pub target_library_id: Option<String>,
    pub album_id: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct ProbedMeta {
    width: Option<i64>,
    height: Option<i64>,
    duration_ms: Option<i64>,
    fps: Option<f64>,
    video_codec: Option<String>,
    audio_codec: Option<String>,
    taken_at: Option<String>,
    camera_make: Option<String>,
    camera_model: Option<String>,
    gps_lat: Option<f64>,
    gps_lon: Option<f64>,
    thumb_rel_path: Option<String>,
    preview_rel_path: Option<String>,
    poster_rel_path: Option<String>,
    exif_json: Value,
}

// ============================================================================
// MEDIA TYPE DETECTION & FILENAME SANITIZATION
// ============================================================================

pub fn classify_extension(ext: &str) -> (&'static str, &'static str) {
    match ext.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => ("image", "image/jpeg"),
        "png" => ("image", "image/png"),
        "webp" => ("image", "image/webp"),
        "gif" => ("image", "image/gif"),
        "bmp" => ("image", "image/bmp"),
        "tif" | "tiff" => ("image", "image/tiff"),
        "avif" => ("image", "image/avif"),
        "heic" | "heif" => ("image", "image/heic"),
        "svg" => ("image", "image/svg+xml"),
        "jxl" => ("image", "image/jxl"),

        "mp4" | "m4v" => ("video", "video/mp4"),
        "mov" => ("video", "video/quicktime"),
        "webm" => ("video", "video/webm"),
        "mkv" => ("video", "video/x-matroska"),
        "avi" => ("video", "video/x-msvideo"),
        "ts" | "mts" | "m2ts" => ("video", "video/mp2t"),

        "mp3" => ("audio", "audio/mpeg"),
        "m4a" | "aac" => ("audio", "audio/mp4"),
        "wav" => ("audio", "audio/wav"),
        "flac" => ("audio", "audio/flac"),
        "ogg" | "opus" => ("audio", "audio/ogg"),

        "pdf" => ("document", "application/pdf"),
        "epub" => ("document", "application/epub+zip"),
        "doc" | "docx" => (
            "document",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ),
        "xls" | "xlsx" => (
            "document",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ),
        "ppt" | "pptx" => (
            "document",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        ),

        _ => ("other", "application/octet-stream"),
    }
}

pub fn is_supported_media_ext(ext: &str) -> bool {
    !matches!(classify_extension(ext).0, "other")
}

pub fn sanitize_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("unnamed").trim();
    let mut cleaned: String = base
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '/' | '\\' | '\0' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
                )
        })
        .collect();
    while cleaned.starts_with('.') {
        cleaned.remove(0);
    }
    let cleaned = cleaned.trim().to_owned();
    if cleaned.is_empty() {
        return format!("media_{}.bin", &Uuid::new_v4().simple().to_string()[..8]);
    }
    // Truncate stem safely at char boundary if overly long.
    if cleaned.chars().count() > 140 {
        let p = Path::new(&cleaned);
        let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("");
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("media");
        let short_stem: String = stem.chars().take(120).collect();
        if ext.is_empty() {
            short_stem
        } else {
            format!("{short_stem}.{ext}")
        }
    } else {
        cleaned
    }
}

fn unique_dest_path(dir: &Path, filename: &str) -> PathBuf {
    let candidate = dir.join(filename);
    if !candidate.exists() {
        return candidate;
    }
    let p = Path::new(filename);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("");
    for n in 2..=9999 {
        let next_name = if ext.is_empty() {
            format!("{stem}-{n}")
        } else {
            format!("{stem}-{n}.{ext}")
        };
        let next = dir.join(next_name);
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!(
        "{}_{}",
        &Uuid::new_v4().simple().to_string()[..8],
        filename
    ))
}

fn move_file_safely(src: &Path, dst: &Path) -> Result<(), String> {
    if src == dst {
        return Ok(());
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create target dir: {e}"))?;
    }
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            std::fs::copy(src, dst).map_err(|e| format!("copy file across fs: {e}"))?;
            std::fs::remove_file(src).map_err(|e| format!("remove source after copy: {e}"))?;
            Ok(())
        }
    }
}

pub fn hash_file_sha256(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| format!("open for sha256: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("read for sha256: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

fn file_mtime_rfc3339(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(UNIX_EPOCH).ok()?;
    let dt = DateTime::<Utc>::from_timestamp(dur.as_secs() as i64, dur.subsec_nanos())?;
    Some(dt.to_rfc3339())
}

// ============================================================================
// PURE-RUST SAFE JPEG/TIFF EXIF PARSER (Zero external EXIF crate/binary!)
// ============================================================================

#[derive(Default)]
struct ExifInfo {
    make: Option<String>,
    model: Option<String>,
    taken_at: Option<String>,
    gps_lat: Option<f64>,
    gps_lon: Option<f64>,
}

fn read_u16(buf: &[u8], off: usize, le: bool) -> Option<u16> {
    let b = buf.get(off..off + 2)?;
    Some(if le {
        u16::from_le_bytes([b[0], b[1]])
    } else {
        u16::from_be_bytes([b[0], b[1]])
    })
}

fn read_u32(buf: &[u8], off: usize, le: bool) -> Option<u32> {
    let b = buf.get(off..off + 4)?;
    Some(if le {
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    } else {
        u32::from_be_bytes([b[0], b[1], b[2], b[3]])
    })
}

fn read_exif_ascii(tiff: &[u8], entry_off: usize, count: usize, le: bool) -> Option<String> {
    if count == 0 || count > 256 {
        return None;
    }
    let bytes = if count <= 4 {
        tiff.get(entry_off + 8..entry_off + 8 + count)?
    } else {
        let val_off = read_u32(tiff, entry_off + 8, le)? as usize;
        tiff.get(val_off..val_off + count)?
    };
    let s = String::from_utf8_lossy(bytes)
        .trim_end_matches('\0')
        .trim()
        .to_owned();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn read_gps_dms(tiff: &[u8], entry_off: usize, count: usize, le: bool) -> Option<f64> {
    if count < 3 {
        return None;
    }
    let val_off = read_u32(tiff, entry_off + 8, le)? as usize;
    let mut parts = [0.0f64; 3];
    for (i, slot) in parts.iter_mut().enumerate() {
        let num = read_u32(tiff, val_off + i * 8, le)? as f64;
        let den = read_u32(tiff, val_off + i * 8 + 4, le)? as f64;
        if den == 0.0 {
            return None;
        }
        *slot = num / den;
    }
    Some(parts[0] + parts[1] / 60.0 + parts[2] / 3600.0)
}

fn normalize_exif_datetime(raw: &str) -> Option<String> {
    // Typical EXIF format: "2026:12:01 14:30:22"
    let s = raw.trim();
    if s.len() < 19 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] == b':' && bytes[7] == b':' && bytes[10] == b' ' {
        let iso = format!("{}-{}-{}T{}Z", &s[0..4], &s[5..7], &s[8..10], &s[11..19]);
        if DateTime::parse_from_rfc3339(&iso).is_ok() {
            return Some(iso);
        }
    }
    if DateTime::parse_from_rfc3339(s).is_ok() {
        return Some(s.to_owned());
    }
    None
}

fn parse_tiff_exif(tiff: &[u8]) -> ExifInfo {
    let mut info = ExifInfo::default();
    if tiff.len() < 12 {
        return info;
    }
    let le = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return info,
    };
    if read_u16(tiff, 2, le) != Some(42) {
        return info;
    }
    let ifd0_off = match read_u32(tiff, 4, le) {
        Some(v) => v as usize,
        None => return info,
    };

    let mut exif_ifd_off: Option<usize> = None;
    let mut gps_ifd_off: Option<usize> = None;
    let mut date_fallback: Option<String> = None;

    if let Some(count) = read_u16(tiff, ifd0_off, le) {
        for i in 0..count.min(128) as usize {
            let off = ifd0_off + 2 + i * 12;
            let Some(tag) = read_u16(tiff, off, le) else {
                break;
            };
            let Some(typ) = read_u16(tiff, off + 2, le) else {
                break;
            };
            let Some(cnt) = read_u32(tiff, off + 4, le) else {
                break;
            };
            match tag {
                0x010F if typ == 2 => info.make = read_exif_ascii(tiff, off, cnt as usize, le),
                0x0110 if typ == 2 => info.model = read_exif_ascii(tiff, off, cnt as usize, le),
                0x0132 if typ == 2 => {
                    if let Some(dt) = read_exif_ascii(tiff, off, cnt as usize, le)
                        .and_then(|s| normalize_exif_datetime(&s))
                    {
                        date_fallback = Some(dt);
                    }
                }
                0x8769 => {
                    exif_ifd_off = read_u32(tiff, off + 8, le).map(|v| v as usize);
                }
                0x8825 => {
                    gps_ifd_off = read_u32(tiff, off + 8, le).map(|v| v as usize);
                }
                _ => {}
            }
        }
    }

    if let Some(eoff) = exif_ifd_off {
        if let Some(count) = read_u16(tiff, eoff, le) {
            for i in 0..count.min(128) as usize {
                let off = eoff + 2 + i * 12;
                let Some(tag) = read_u16(tiff, off, le) else {
                    break;
                };
                let Some(typ) = read_u16(tiff, off + 2, le) else {
                    break;
                };
                let Some(cnt) = read_u32(tiff, off + 4, le) else {
                    break;
                };
                if matches!(tag, 0x9003 | 0x9004) && typ == 2 {
                    if let Some(dt) = read_exif_ascii(tiff, off, cnt as usize, le)
                        .and_then(|s| normalize_exif_datetime(&s))
                    {
                        if tag == 0x9003 || info.taken_at.is_none() {
                            info.taken_at = Some(dt);
                        }
                    }
                }
            }
        }
    }

    if info.taken_at.is_none() {
        info.taken_at = date_fallback;
    }

    if let Some(goff) = gps_ifd_off {
        let mut lat_ref = None::<String>;
        let mut lon_ref = None::<String>;
        let mut lat_val = None::<f64>;
        let mut lon_val = None::<f64>;
        if let Some(count) = read_u16(tiff, goff, le) {
            for i in 0..count.min(64) as usize {
                let off = goff + 2 + i * 12;
                let Some(tag) = read_u16(tiff, off, le) else {
                    break;
                };
                let Some(typ) = read_u16(tiff, off + 2, le) else {
                    break;
                };
                let Some(cnt) = read_u32(tiff, off + 4, le) else {
                    break;
                };
                match tag {
                    0x0001 if typ == 2 => lat_ref = read_exif_ascii(tiff, off, cnt as usize, le),
                    0x0002 if typ == 5 => lat_val = read_gps_dms(tiff, off, cnt as usize, le),
                    0x0003 if typ == 2 => lon_ref = read_exif_ascii(tiff, off, cnt as usize, le),
                    0x0004 if typ == 5 => lon_val = read_gps_dms(tiff, off, cnt as usize, le),
                    _ => {}
                }
            }
        }
        if let Some(mut lat) = lat_val {
            if lat_ref.as_deref() == Some("S") {
                lat = -lat;
            }
            if lat.is_finite() && (-90.0..=90.0).contains(&lat) {
                info.gps_lat = Some((lat * 1_000_000.0).round() / 1_000_000.0);
            }
        }
        if let Some(mut lon) = lon_val {
            if lon_ref.as_deref() == Some("W") {
                lon = -lon;
            }
            if lon.is_finite() && (-180.0..=180.0).contains(&lon) {
                info.gps_lon = Some((lon * 1_000_000.0).round() / 1_000_000.0);
            }
        }
    }

    info
}

fn extract_exif_from_file(path: &Path) -> ExifInfo {
    let Ok(mut f) = File::open(path) else {
        return ExifInfo::default();
    };
    let mut buf = vec![0u8; 131_072];
    let n = f.read(&mut buf).unwrap_or(0);
    buf.truncate(n);
    if buf.len() < 12 {
        return ExifInfo::default();
    }
    // Raw TIFF
    if &buf[0..2] == b"II" || &buf[0..2] == b"MM" {
        return parse_tiff_exif(&buf);
    }
    // JPEG SOI (FF D8) -> scan markers for APP1 (FF E1) "Exif\0\0"
    if buf[0] == 0xFF && buf[1] == 0xD8 {
        let mut pos = 2usize;
        while pos + 4 <= buf.len() {
            if buf[pos] != 0xFF {
                break;
            }
            let marker = buf[pos + 1];
            if marker == 0xDA || marker == 0xD9 {
                break; // SOS or EOI
            }
            let seg_len = u16::from_be_bytes([buf[pos + 2], buf[pos + 3]]) as usize;
            if seg_len < 2 || pos + 2 + seg_len > buf.len() {
                break;
            }
            if marker == 0xE1 && seg_len > 8 && &buf[pos + 4..pos + 10] == b"Exif\0\0" {
                let tiff_slice = &buf[pos + 10..pos + 2 + seg_len];
                return parse_tiff_exif(tiff_slice);
            }
            pos += 2 + seg_len;
        }
    }
    ExifInfo::default()
}

// ============================================================================
// FFPROBE & FFMPEG PIPELINE (Images + MP4/MOV/MKV/WEBM + Audio)
// ============================================================================

pub fn binary_exists_in_path(bin: &str) -> bool {
    if Path::new(bin).is_file() {
        return true;
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir.join(bin).is_file() {
                return true;
            }
        }
    }
    false
}

fn parse_fps_ratio(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "0/0" {
        return None;
    }
    if let Some((num, den)) = trimmed.split_once('/') {
        let n: f64 = num.parse().ok()?;
        let d: f64 = den.parse().ok()?;
        if d > 0.0 && n > 0.0 {
            let v = (n / d * 100.0).round() / 100.0;
            if v <= 240.0 {
                return Some(v);
            }
        }
        return None;
    }
    trimmed
        .parse::<f64>()
        .ok()
        .filter(|v| *v > 0.0 && *v <= 240.0)
}

async fn run_ffprobe(path: &Path) -> Option<Value> {
    let fut = Command::new("ffprobe")
        .args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(path)
        .output();
    let out = tokio::time::timeout(Duration::from_secs(15), fut)
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

async fn run_ffmpeg_thumb(
    src: &Path,
    dst: &Path,
    max_width: u32,
    seek_secs: Option<f64>,
    quality: u8,
) -> bool {
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-loglevel", "error"]);
    if let Some(ss) = seek_secs {
        if ss > 0.01 {
            cmd.args(["-ss", &format!("{ss:.2}")]);
        }
    }
    cmd.arg("-i").arg(src);
    cmd.args([
        "-frames:v",
        "1",
        "-vf",
        &format!("scale='min({max_width},iw)':-2"),
        "-c:v",
        "libwebp",
        "-quality",
        &quality.to_string(),
    ]);
    cmd.arg(dst);

    let ok = tokio::time::timeout(Duration::from_secs(20), cmd.output())
        .await
        .ok()
        .and_then(|r| r.ok())
        .map(|o| o.status.success())
        .unwrap_or(false);
    ok && dst.is_file() && std::fs::metadata(dst).map(|m| m.len() > 0).unwrap_or(false)
}

async fn probe_and_build_thumbnails(
    asset_id: &str,
    abs_path: &Path,
    media_kind: &str,
    cache_dir: &Path,
) -> ProbedMeta {
    let mut meta = ProbedMeta {
        exif_json: json!({}),
        ..Default::default()
    };

    if media_kind == "image" {
        let exif = extract_exif_from_file(abs_path);
        meta.camera_make = exif.make;
        meta.camera_model = exif.model;
        meta.taken_at = exif.taken_at;
        meta.gps_lat = exif.gps_lat;
        meta.gps_lon = exif.gps_lon;
    }

    if matches!(media_kind, "image" | "video" | "audio") {
        if let Some(probe) = run_ffprobe(abs_path).await {
            if let Some(streams) = probe.get("streams").and_then(|v| v.as_array()) {
                for s in streams {
                    let codec_type = s.get("codec_type").and_then(|v| v.as_str()).unwrap_or("");
                    if codec_type == "video" && meta.width.is_none() {
                        meta.width = s.get("width").and_then(|v| v.as_i64());
                        meta.height = s.get("height").and_then(|v| v.as_i64());
                        if media_kind == "video" {
                            meta.video_codec = s
                                .get("codec_name")
                                .and_then(|v| v.as_str())
                                .map(str::to_owned);
                            meta.fps = s
                                .get("avg_frame_rate")
                                .and_then(|v| v.as_str())
                                .and_then(parse_fps_ratio)
                                .or_else(|| {
                                    s.get("r_frame_rate")
                                        .and_then(|v| v.as_str())
                                        .and_then(parse_fps_ratio)
                                });
                        }
                    } else if codec_type == "audio" && meta.audio_codec.is_none() {
                        meta.audio_codec = s
                            .get("codec_name")
                            .and_then(|v| v.as_str())
                            .map(str::to_owned);
                    }
                }
            }
            if let Some(fmt) = probe.get("format") {
                if matches!(media_kind, "video" | "audio") {
                    if let Some(dur_s) = fmt
                        .get("duration")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<f64>().ok())
                    {
                        if dur_s.is_finite() && dur_s >= 0.0 {
                            meta.duration_ms = Some((dur_s * 1000.0).round() as i64);
                        }
                    }
                }
                if meta.taken_at.is_none() {
                    if let Some(ct) = fmt
                        .get("tags")
                        .and_then(|t| t.get("creation_time"))
                        .and_then(|v| v.as_str())
                    {
                        if let Some(iso) = normalize_exif_datetime(ct) {
                            meta.taken_at = Some(iso);
                        }
                    }
                }
                if let Some(tags) = fmt.get("tags") {
                    meta.exif_json = json!({
                        "format_name": fmt.get("format_name"),
                        "bit_rate": fmt.get("bit_rate"),
                        "tags": tags
                    });
                }
            }
        }
    }

    if meta.taken_at.is_none() {
        meta.taken_at = file_mtime_rfc3339(abs_path);
    }

    // Generate derived WebP thumbnails & posters into `.mind-cache/`
    let thumbs_dir = cache_dir.join("thumbs");
    let posters_dir = cache_dir.join("posters");

    if media_kind == "image" {
        let ext = abs_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext != "svg" {
            let sm_rel = format!("thumbs/{asset_id}_sm.webp");
            let md_rel = format!("thumbs/{asset_id}_md.webp");
            if run_ffmpeg_thumb(
                abs_path,
                &thumbs_dir.join(format!("{asset_id}_sm.webp")),
                480,
                None,
                80,
            )
            .await
            {
                meta.thumb_rel_path = Some(sm_rel);
            }
            if run_ffmpeg_thumb(
                abs_path,
                &thumbs_dir.join(format!("{asset_id}_md.webp")),
                1440,
                None,
                84,
            )
            .await
            {
                meta.preview_rel_path = Some(md_rel);
            }
        }
    } else if media_kind == "video" {
        let seek_secs = meta
            .duration_ms
            .map(|ms| {
                if ms > 2000 {
                    ((ms as f64 / 1000.0) * 0.12).clamp(0.5, 5.0)
                } else {
                    0.0
                }
            })
            .unwrap_or(0.0);
        let poster_rel = format!("posters/{asset_id}_poster.webp");
        let sm_rel = format!("thumbs/{asset_id}_sm.webp");
        let poster_dst = posters_dir.join(format!("{asset_id}_poster.webp"));
        let poster_ok = run_ffmpeg_thumb(abs_path, &poster_dst, 1280, Some(seek_secs), 82).await
            || (seek_secs > 0.0
                && run_ffmpeg_thumb(abs_path, &poster_dst, 1280, Some(0.0), 82).await);
        if poster_ok {
            meta.poster_rel_path = Some(poster_rel);
        }

        if run_ffmpeg_thumb(
            abs_path,
            &thumbs_dir.join(format!("{asset_id}_sm.webp")),
            480,
            Some(seek_secs),
            80,
        )
        .await
        {
            meta.thumb_rel_path = Some(sm_rel);
        }
    }

    meta
}

// ============================================================================
// MARKDOWN `![[...]]` EMBED PARSER
// ============================================================================

/// Extract WikiLink `![[target]]` / `![[target|alias]]` embeds from Markdown (ignoring fenced code).
pub fn extract_media_embeds_from_markdown(markdown: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut in_fence = false;
    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let mut rest = line;
        while let Some(idx) = rest.find("![[") {
            let after = &rest[idx + 3..];
            let Some(end) = after.find("]]") else {
                break;
            };
            let inner = &after[..end];
            let target = inner.split('|').next().unwrap_or("").trim();
            if !target.is_empty() && !target.contains('\n') {
                let key = target.to_ascii_lowercase();
                if seen.insert(key) {
                    out.push(target.to_owned());
                }
            }
            rest = &after[end + 2..];
        }
    }
    out
}

// ============================================================================
// MINDSTORE MEDIA VAULT IMPLEMENTATION
// ============================================================================

static LOCAL_MEDIA_DATA_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Register the local SSD `.data` directory so derived media caches & trash stay on SSD
/// even when `vault/` is mounted on a cloud drive or NAS (`ASTMORA_VAULT_DIR` / `vault-config.json`).
pub fn register_local_data_dir(data_dir: &Path) {
    let _ = LOCAL_MEDIA_DATA_DIR.set(data_dir.to_path_buf());
}

/// Derived thumbnail / poster / keyframe cache directory (kept strictly on local SSD inside
/// `.data/media-cache`, so `vault/` stays 100% pure human content even on cloud/NAS mounts).
pub fn media_cache_dir(vault_root: &Path) -> PathBuf {
    if vault_root.file_name().and_then(|n| n.to_str()) == Some("vault") {
        if let Some(parent) = vault_root.parent() {
            if !parent.as_os_str().is_empty() && parent.join(".data").is_dir() {
                return parent.join(".data").join("media-cache");
            }
        }
    }
    if !vault_root.starts_with(std::env::temp_dir()) {
        if let Some(data_dir) = LOCAL_MEDIA_DATA_DIR.get() {
            return data_dir.join("media-cache");
        }
    }
    vault_root.join(".mind-cache")
}

/// Managed media trash directory (kept strictly on local SSD inside `.data/trash/media`).
pub fn media_trash_dir(vault_root: &Path) -> PathBuf {
    if vault_root.file_name().and_then(|n| n.to_str()) == Some("vault") {
        if let Some(parent) = vault_root.parent() {
            if !parent.as_os_str().is_empty() && parent.join(".data").is_dir() {
                return parent.join(".data").join("trash").join("media");
            }
        }
    }
    if !vault_root.starts_with(std::env::temp_dir()) {
        if let Some(data_dir) = LOCAL_MEDIA_DATA_DIR.get() {
            return data_dir.join("trash").join("media");
        }
    }
    vault_root.join(".trash")
}

impl MindStore {
    /// Ensure human-readable Vault directories exist and seed the system media libraries.
    pub fn init_media_vault(&self, vault_root: &Path) -> Result<(), String> {
        let cache_dir = media_cache_dir(vault_root);
        let trash_dir = media_trash_dir(vault_root);
        let dirs = [
            vault_root.join("inbox"),
            vault_root.join("media/attachments"),
            vault_root.join("media/photos"),
            vault_root.join("media/videos"),
            vault_root.join("media/files"),
            vault_root.join("media/_meta"),
            vault_root.join("work/contracts"),
            vault_root.join("life/private"),
            cache_dir.join("thumbs"),
            cache_dir.join("posters"),
            cache_dir.join("keyframes"),
            cache_dir.join("uploads"),
            trash_dir,
        ];
        for d in &dirs {
            std::fs::create_dir_all(d)
                .map_err(|e| format!("create vault dir {}: {e}", d.display()))?;
        }

        let now = Utc::now().to_rfc3339();
        let system_libs: Vec<(&str, &str, &str, PathBuf, i64, &str)> = vec![
            (
                "inbox",
                "收件箱",
                "inbox",
                vault_root.join("inbox"),
                0,
                "local_only",
            ),
            (
                "work-assets",
                "工作素材与附件",
                "work",
                vault_root.join("media/attachments"),
                1,
                "cloud_allowed",
            ),
            (
                "work-contracts",
                "工作合同与商务文件",
                "work",
                vault_root.join("work/contracts"),
                1,
                "local_only",
            ),
            (
                "personal-photos",
                "个人相册",
                "personal",
                vault_root.join("media/photos"),
                0,
                "off",
            ),
            (
                "personal-videos",
                "个人视频",
                "personal",
                vault_root.join("media/videos"),
                0,
                "off",
            ),
            (
                "personal-files",
                "个人归档文件",
                "personal",
                vault_root.join("media/files"),
                0,
                "local_only",
            ),
            (
                "life-private",
                "个人私密金库",
                "personal",
                vault_root.join("life/private"),
                0,
                "off",
            ),
        ];

        let conn = self.conn().lock().expect("mind sqlite poisoned");
        for (id, name, space, root, agent_vis, ai_pol) in system_libs {
            let root_str = root.to_string_lossy().to_string();
            conn.execute(
                "INSERT INTO media_libraries
                 (id, name, space, storage_mode, root_path, agent_visible, ai_index_policy, is_system, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'managed', ?4, ?5, ?6, 1, ?7, ?7)
                 ON CONFLICT(id) DO UPDATE SET
                   name = excluded.name,
                   root_path = excluded.root_path,
                   updated_at = excluded.updated_at
                 WHERE is_system = 1",
                params![id, name, space, root_str, agent_vis, ai_pol, now],
            )
            .map_err(|e| format!("seed media library {id}: {e}"))?;
        }
        drop(conn);
        let _ = self.ensure_project_media_libraries(vault_root);
        Ok(())
    }

    /// Auto-register `vault/projects/<slug>/ui` for every project directory so UI mockups,
    /// design specs, and demo recordings automatically appear in the Media Library & hybrid search.
    pub fn ensure_project_media_libraries(&self, vault_root: &Path) -> Result<usize, String> {
        let projects_root = vault_root.join("projects");
        let Ok(rd) = std::fs::read_dir(&projects_root) else {
            return Ok(0);
        };
        let mut slugs: Vec<String> = rd
            .filter_map(Result::ok)
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().trim().to_owned();
                if name.is_empty() || name.starts_with('.') || name.starts_with('_') {
                    None
                } else {
                    Some(name)
                }
            })
            .collect();
        slugs.sort();

        let now = Utc::now().to_rfc3339();
        let conn = self.conn().lock().expect("mind sqlite poisoned");
        let mut count = 0usize;
        let mut active_ids = HashSet::new();
        for slug in slugs {
            let ui_dir = projects_root.join(&slug).join("ui");
            if !ui_dir.is_dir() {
                continue;
            }
            let lib_id = format!("project-ui:{slug}");
            let lib_name = format!("项目 UI · {slug}");
            let root_str = ui_dir.to_string_lossy().to_string();
            conn.execute(
                "INSERT INTO media_libraries
                 (id, name, space, storage_mode, root_path, agent_visible, ai_index_policy, is_system, created_at, updated_at)
                 VALUES (?1, ?2, 'work', 'managed', ?3, 1, 'cloud_allowed', 1, ?4, ?4)
                 ON CONFLICT(id) DO UPDATE SET
                   name = excluded.name,
                   root_path = excluded.root_path,
                   updated_at = excluded.updated_at
                 WHERE is_system = 1",
                params![lib_id, lib_name, root_str, now],
            )
            .map_err(|e| format!("seed project media library {lib_id}: {e}"))?;
            active_ids.insert(lib_id);
            count += 1;
        }
        // Prune stale auto-seeded `project-ui:*` system libraries whose backing `projects/<slug>/ui`
        // directory no longer exists AND that contain zero media assets.
        let existing_project_libs: Vec<String> = {
            let mut stmt = conn
                .prepare("SELECT id FROM media_libraries WHERE id LIKE 'project-ui:%' AND is_system = 1")
                .map_err(|e| format!("list project media libraries for prune: {e}"))?;
            let rows: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| format!("query project media libraries for prune: {e}"))?
                .flatten()
                .collect();
            rows
        };
        for stale_id in existing_project_libs {
            if !active_ids.contains(&stale_id) {
                let _ = conn.execute(
                    "DELETE FROM media_libraries
                     WHERE id = ?1 AND is_system = 1
                       AND NOT EXISTS (SELECT 1 FROM media_assets WHERE library_id = ?1)",
                    params![stale_id],
                );
            }
        }
        Ok(count)
    }

    pub fn media_vault_summary(&self, vault_root: &Path) -> Result<MediaVaultSummary, String> {
        let libraries = self.list_media_libraries()?;
        let albums = self.list_media_albums()?;
        let conn = self.conn().lock().expect("mind sqlite poisoned");

        let count_where = |clause: &str| -> usize {
            conn.query_row(
                &format!("SELECT COUNT(*) FROM media_assets WHERE {clause}"),
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
            .max(0) as usize
        };

        let inbox_count = count_where("triage_status = 'inbox'");
        let trashed_count = count_where("triage_status = 'trashed'");
        let total_assets = count_where("triage_status != 'trashed'");
        let total_bytes = conn
            .query_row(
                "SELECT COALESCE(SUM(size_bytes), 0) FROM media_assets WHERE triage_status != 'trashed'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
            .max(0) as u64;

        let mut by_space = HashMap::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT space, COUNT(*) FROM media_assets WHERE triage_status != 'trashed' GROUP BY space",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                .map_err(|e| e.to_string())?;
            for row in rows.flatten() {
                by_space.insert(row.0, row.1.max(0) as usize);
            }
        }

        let mut by_kind = HashMap::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT media_kind, COUNT(*) FROM media_assets WHERE triage_status != 'trashed' GROUP BY media_kind",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                .map_err(|e| e.to_string())?;
            for row in rows.flatten() {
                by_kind.insert(row.0, row.1.max(0) as usize);
            }
        }

        let ai_indexed_count = conn
            .query_row(
                "SELECT COUNT(*) FROM media_ai_state s
                 JOIN media_assets a ON a.id = s.asset_id
                 WHERE a.triage_status != 'trashed' AND s.status IN ('indexed_local', 'indexed_vlm')",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
            .max(0) as usize;
        let ai_pending_count = conn
            .query_row(
                "SELECT COUNT(*) FROM media_assets a
                 JOIN media_libraries l ON l.id = a.library_id
                 LEFT JOIN media_ai_state s ON s.asset_id = a.id
                 WHERE a.triage_status != 'trashed'
                   AND l.ai_index_policy IN ('local_only', 'cloud_allowed')
                   AND (s.asset_id IS NULL OR s.status = 'pending')",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
            .max(0) as usize;

        Ok(MediaVaultSummary {
            vault_root: vault_root.to_string_lossy().to_string(),
            cache_dir: media_cache_dir(vault_root).to_string_lossy().to_string(),
            trash_dir: media_trash_dir(vault_root).to_string_lossy().to_string(),
            ffmpeg_available: binary_exists_in_path("ffmpeg"),
            ffprobe_available: binary_exists_in_path("ffprobe"),
            tesseract_available: binary_exists_in_path("tesseract"),
            pdftotext_available: binary_exists_in_path("pdftotext"),
            vlm_configured: false,
            vlm_model: String::new(),
            ai_indexed_count,
            ai_pending_count,
            watcher_active: false,
            watched_dirs: 0,
            last_auto_sync_at: None,
            auto_synced_count: 0,
            inbox_count,
            trashed_count,
            total_assets,
            total_bytes,
            by_space,
            by_kind,
            libraries,
            albums,
        })
    }

    pub fn list_media_libraries(&self) -> Result<Vec<MediaLibrary>, String> {
        let conn = self.conn().lock().expect("mind sqlite poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT l.id, l.name, l.space, l.storage_mode, l.root_path, l.agent_visible,
                        l.ai_index_policy, l.is_system, l.last_scanned_at, l.created_at, l.updated_at,
                        COALESCE((SELECT COUNT(*) FROM media_assets a WHERE a.library_id = l.id AND a.triage_status != 'trashed'), 0),
                        COALESCE((SELECT SUM(size_bytes) FROM media_assets a WHERE a.library_id = l.id AND a.triage_status != 'trashed'), 0)
                 FROM media_libraries l
                 ORDER BY l.is_system DESC,
                          CASE l.space WHEN 'inbox' THEN 0 WHEN 'personal' THEN 1 WHEN 'work' THEN 2 ELSE 3 END,
                          l.created_at ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok(MediaLibrary {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    space: r.get(2)?,
                    storage_mode: r.get(3)?,
                    root_path: r.get(4)?,
                    agent_visible: r.get::<_, i64>(5)? != 0,
                    ai_index_policy: r.get(6)?,
                    is_system: r.get::<_, i64>(7)? != 0,
                    last_scanned_at: r.get(8)?,
                    created_at: r.get(9)?,
                    updated_at: r.get(10)?,
                    asset_count: r.get::<_, i64>(11)?.max(0) as usize,
                    total_bytes: r.get::<_, i64>(12)?.max(0) as u64,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn get_media_library(&self, id: &str) -> Result<Option<MediaLibrary>, String> {
        let libs = self.list_media_libraries()?;
        Ok(libs.into_iter().find(|l| l.id == id))
    }

    pub fn create_external_media_library(
        &self,
        req: &CreateExternalLibraryReq,
    ) -> Result<MediaLibrary, String> {
        let name = req.name.trim();
        if name.is_empty() {
            return Err("library name cannot be empty".to_owned());
        }
        let expanded = expand_tilde(&req.root_path);
        if !expanded.exists() || !expanded.is_dir() {
            return Err(format!(
                "directory does not exist or is not a folder: {}",
                expanded.display()
            ));
        }
        let canonical = std::fs::canonicalize(&expanded).unwrap_or(expanded);
        let root_str = canonical.to_string_lossy().to_string();
        let space = normalize_space(&req.space);
        let ai_pol = normalize_ai_policy(&req.ai_index_policy);
        let id = format!("ext_{}", &Uuid::new_v4().simple().to_string()[..10]);
        let now = Utc::now().to_rfc3339();

        let conn = self.conn().lock().expect("mind sqlite poisoned");
        conn.execute(
            "INSERT INTO media_libraries
             (id, name, space, storage_mode, root_path, agent_visible, ai_index_policy, is_system, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'external', ?4, ?5, ?6, 0, ?7, ?7)",
            params![
                id,
                name,
                space,
                root_str,
                if req.agent_visible { 1i64 } else { 0i64 },
                ai_pol,
                now
            ],
        )
        .map_err(|e| format!("create external library: {e}"))?;
        drop(conn);

        self.get_media_library(&id)?
            .ok_or_else(|| "created library disappeared".to_owned())
    }

    pub fn update_media_library(
        &self,
        id: &str,
        req: &UpdateLibraryReq,
    ) -> Result<MediaLibrary, String> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn().lock().expect("mind sqlite poisoned");
        let existing: Option<(String, String, i64, String)> = conn
            .query_row(
                "SELECT name, space, agent_visible, ai_index_policy FROM media_libraries WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((cur_name, cur_space, cur_vis, cur_ai)) = existing else {
            return Err(format!("library `{id}` not found"));
        };
        let next_name = req
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&cur_name)
            .to_owned();
        let next_space = req
            .space
            .as_deref()
            .map(normalize_space)
            .unwrap_or(cur_space.as_str())
            .to_owned();
        let next_vis = req
            .agent_visible
            .map(|b| if b { 1i64 } else { 0i64 })
            .unwrap_or(cur_vis);
        let next_ai = req
            .ai_index_policy
            .as_deref()
            .map(normalize_ai_policy)
            .unwrap_or(cur_ai.as_str())
            .to_owned();

        conn.execute(
            "UPDATE media_libraries
             SET name = ?1, space = ?2, agent_visible = ?3, ai_index_policy = ?4, updated_at = ?5
             WHERE id = ?6",
            params![next_name, next_space, next_vis, next_ai, now, id],
        )
        .map_err(|e| format!("update media library: {e}"))?;

        if next_space != cur_space {
            conn.execute(
                "UPDATE media_assets SET space = ?1, updated_at = ?2 WHERE library_id = ?3",
                params![next_space, now, id],
            )
            .map_err(|e| format!("sync asset spaces: {e}"))?;
        }
        drop(conn);
        self.vec_cache_invalidate_media();

        self.get_media_library(id)?
            .ok_or_else(|| "updated library disappeared".to_owned())
    }

    /// Unmount an external library (index-only; NEVER touches external files on disk!).
    pub fn delete_external_media_library(
        &self,
        id: &str,
        vault_root: &Path,
    ) -> Result<usize, String> {
        let lib = self
            .get_media_library(id)?
            .ok_or_else(|| format!("library `{id}` not found"))?;
        if lib.is_system || lib.storage_mode == "managed" {
            return Err("cannot delete built-in managed system library".to_owned());
        }
        let cache_dir = media_cache_dir(vault_root);
        let conn = self.conn().lock().expect("mind sqlite poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT id, thumb_rel_path, preview_rel_path, poster_rel_path FROM media_assets WHERE library_id = ?1",
            )
            .map_err(|e| e.to_string())?;
        struct MediaDeleteRow {
            id: String,
            thumb: Option<String>,
            preview: Option<String>,
            poster: Option<String>,
        }
        let assets: Vec<MediaDeleteRow> = stmt
            .query_map(params![id], |r| {
                Ok(MediaDeleteRow {
                    id: r.get(0)?,
                    thumb: r.get(1)?,
                    preview: r.get(2)?,
                    poster: r.get(3)?,
                })
            })
            .map_err(|e| e.to_string())?
            .flatten()
            .collect();
        drop(stmt);

        for asset in &assets {
            let aid = &asset.id;
            for rel in [&asset.thumb, &asset.preview, &asset.poster]
                .into_iter()
                .flatten()
            {
                let _ = std::fs::remove_file(cache_dir.join(rel));
            }
            let _ = conn.execute(
                "DELETE FROM media_assets_fts WHERE asset_id = ?1",
                params![aid],
            );
            let _ = conn.execute(
                "DELETE FROM media_album_items WHERE asset_id = ?1",
                params![aid],
            );
            let _ = conn.execute(
                "DELETE FROM media_note_links WHERE asset_id = ?1",
                params![aid],
            );
            let _ = conn.execute(
                "DELETE FROM media_vectors WHERE asset_id = ?1",
                params![aid],
            );
            let _ = conn.execute(
                "DELETE FROM media_ai_state WHERE asset_id = ?1",
                params![aid],
            );
            if let Ok(mut kstmt) =
                conn.prepare("SELECT rel_path FROM media_keyframes WHERE asset_id = ?1")
            {
                if let Ok(krows) = kstmt.query_map(params![aid], |r| r.get::<_, String>(0)) {
                    for krel in krows.flatten() {
                        let _ = std::fs::remove_file(cache_dir.join(krel));
                    }
                }
            }
            let _ = conn.execute(
                "DELETE FROM media_keyframes WHERE asset_id = ?1",
                params![aid],
            );
        }
        conn.execute(
            "DELETE FROM media_assets WHERE library_id = ?1",
            params![id],
        )
        .map_err(|e| e.to_string())?;
        self.vec_cache_invalidate_media();
        conn.execute("DELETE FROM media_libraries WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        Ok(assets.len())
    }

    // ========================================================================
    // INGEST / UPLOAD / EXTERNAL FOLDER SCAN
    // ========================================================================

    fn compute_managed_dest(
        library: &MediaLibrary,
        filename: &str,
        taken_at: Option<&str>,
    ) -> (PathBuf, String) {
        let dt = taken_at
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(Utc::now);
        let year = format!("{:04}", dt.year());
        let ym = format!("{:04}-{:02}", dt.year(), dt.month());

        let subdir = match library.id.as_str() {
            "personal-photos" | "personal-videos" => PathBuf::from(&year).join(&ym),
            _ => PathBuf::from(&ym),
        };
        let target_dir = PathBuf::from(&library.root_path).join(&subdir);
        let _ = std::fs::create_dir_all(&target_dir);
        let abs = unique_dest_path(&target_dir, filename);
        let rel = abs
            .strip_prefix(&library.root_path)
            .unwrap_or(&abs)
            .to_string_lossy()
            .replace('\\', "/");
        (abs, rel)
    }

    /// Commit a streamed upload temp file into a managed library, run EXIF/ffprobe/thumbnails,
    /// index into SQLite + FTS5, and optionally attach to an album.
    #[allow(clippy::too_many_arguments)]
    pub async fn ingest_streamed_upload(
        &self,
        vault_root: &Path,
        temp_file: &Path,
        orig_filename: &str,
        sha256: &str,
        size_bytes: u64,
        library_id: &str,
        album_id: Option<&str>,
        title_override: Option<&str>,
        caption_override: Option<&str>,
    ) -> Result<MediaUploadOutcome, String> {
        let lib = self
            .get_media_library(library_id)?
            .ok_or_else(|| format!("target library `{library_id}` not found"))?;
        if lib.storage_mode != "managed" {
            return Err("direct uploads must target a managed library (e.g. inbox, personal-photos, personal-videos, work-assets)".to_owned());
        }

        let safe_name = sanitize_filename(orig_filename);
        let ext = Path::new(&safe_name)
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let (media_kind, mime_type) = classify_extension(&ext);

        // Quick EXIF peek before choosing YYYY/YYYY-MM destination folder!
        let quick_taken = if media_kind == "image" {
            extract_exif_from_file(temp_file).taken_at
        } else {
            None
        };

        let (abs_path, rel_path) =
            Self::compute_managed_dest(&lib, &safe_name, quick_taken.as_deref());
        move_file_safely(temp_file, &abs_path)?;

        let asset_id = format!("med_{}", &Uuid::new_v4().simple().to_string()[..16]);
        let cache_dir = media_cache_dir(vault_root);
        let probed = probe_and_build_thumbnails(&asset_id, &abs_path, media_kind, &cache_dir).await;

        let final_filename = abs_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&safe_name)
            .to_owned();
        let default_title = Path::new(&final_filename)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&final_filename)
            .to_owned();
        let title = title_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&default_title)
            .to_owned();
        let caption = caption_override.unwrap_or("").trim().to_owned();
        let triage_status = if lib.space == "inbox" {
            "inbox"
        } else {
            "organized"
        };
        let now = Utc::now().to_rfc3339();
        let abs_str = abs_path.to_string_lossy().to_string();

        let duplicate_of = {
            let conn = self.conn().lock().expect("mind sqlite poisoned");
            let dup: Option<String> = if !sha256.is_empty() {
                conn.query_row(
                    "SELECT id FROM media_assets WHERE sha256 = ?1 AND triage_status != 'trashed' LIMIT 1",
                    params![sha256],
                    |r| r.get(0),
                )
                .optional()
                .unwrap_or(None)
            } else {
                None
            };

            conn.execute(
                "INSERT INTO media_assets
                 (id, library_id, space, rel_path, abs_path, filename, ext, mime_type, media_kind, size_bytes, sha256,
                  width, height, duration_ms, fps, video_codec, audio_codec, taken_at, camera_make, camera_model,
                  gps_lat, gps_lon, thumb_rel_path, preview_rel_path, poster_rel_path,
                  title, caption, ocr_text, tags_json, starred, triage_status, agent_visible_override, exif_json,
                  created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11,
                         ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20,
                         ?21, ?22, ?23, ?24, ?25,
                         ?26, ?27, '', '[]', 0, ?28, NULL, ?29, ?30, ?30)",
                params![
                    asset_id,
                    lib.id,
                    lib.space,
                    rel_path,
                    abs_str,
                    final_filename,
                    ext,
                    mime_type,
                    media_kind,
                    size_bytes as i64,
                    sha256,
                    probed.width,
                    probed.height,
                    probed.duration_ms,
                    probed.fps,
                    probed.video_codec,
                    probed.audio_codec,
                    probed.taken_at,
                    probed.camera_make,
                    probed.camera_model,
                    probed.gps_lat,
                    probed.gps_lon,
                    probed.thumb_rel_path,
                    probed.preview_rel_path,
                    probed.poster_rel_path,
                    title,
                    caption,
                    triage_status,
                    probed.exif_json.to_string(),
                    now
                ],
            )
            .map_err(|e| format!("insert media_asset: {e}"))?;

            sync_media_fts_locked(&conn, &asset_id)?;

            if let Some(alb_id) = album_id.map(str::trim).filter(|s| !s.is_empty()) {
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO media_album_items (album_id, asset_id, added_at) VALUES (?1, ?2, ?3)",
                    params![alb_id, asset_id, now],
                );
                let _ = conn.execute(
                    "UPDATE media_albums SET cover_asset_id = COALESCE(cover_asset_id, ?1), updated_at = ?2 WHERE id = ?3",
                    params![asset_id, now, alb_id],
                );
            }
            dup
        };

        let asset = self
            .get_media_asset(&asset_id)?
            .ok_or_else(|| "uploaded media asset disappeared".to_owned())?;
        Ok(MediaUploadOutcome {
            asset,
            duplicate_of,
        })
    }

    /// Recursively scan a library directory (works for both External Mounts and Managed Libraries).
    /// Zero-copy: external files are NEVER moved or modified!
    pub async fn scan_media_library(
        &self,
        library_id: &str,
        vault_root: &Path,
    ) -> Result<MediaScanReport, String> {
        let lib = self
            .get_media_library(library_id)?
            .ok_or_else(|| format!("library `{library_id}` not found"))?;
        let root = PathBuf::from(&lib.root_path);
        if !root.is_dir() {
            return Err(format!("library root does not exist: {}", root.display()));
        }

        let mut files = Vec::new();
        collect_media_files_recursive(&root, &mut files, 5000);

        let mut report = MediaScanReport {
            library_id: lib.id.clone(),
            scanned_files: files.len(),
            added: 0,
            updated: 0,
            skipped: 0,
            errors: 0,
        };
        let cache_dir = media_cache_dir(vault_root);
        let triage_status = if lib.space == "inbox" {
            "inbox"
        } else {
            "organized"
        };

        for abs_path in files {
            let abs_str = abs_path.to_string_lossy().to_string();
            let Ok(meta) = std::fs::metadata(&abs_path) else {
                report.errors += 1;
                continue;
            };
            let size_bytes = meta.len();

            // Check if already indexed with same size
            let existing: Option<(String, i64, Option<String>)> = {
                let conn = self.conn().lock().expect("mind sqlite poisoned");
                conn.query_row(
                    "SELECT id, size_bytes, thumb_rel_path FROM media_assets WHERE abs_path = ?1",
                    params![abs_str],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .unwrap_or(None)
            };

            let ext = abs_path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let (media_kind, mime_type) = classify_extension(&ext);

            if let Some((existing_id, prev_size, prev_thumb)) = existing {
                let needs_thumb = matches!(media_kind, "image" | "video") && prev_thumb.is_none();
                if prev_size as u64 == size_bytes && !needs_thumb {
                    report.skipped += 1;
                    continue;
                }
                let sha = hash_file_sha256(&abs_path).unwrap_or_default();
                let probed =
                    probe_and_build_thumbnails(&existing_id, &abs_path, media_kind, &cache_dir)
                        .await;
                let now = Utc::now().to_rfc3339();
                let conn = self.conn().lock().expect("mind sqlite poisoned");
                let _ = conn.execute(
                    "UPDATE media_assets
                     SET size_bytes = ?1, sha256 = ?2, width = ?3, height = ?4, duration_ms = ?5,
                         fps = ?6, video_codec = ?7, audio_codec = ?8, taken_at = COALESCE(taken_at, ?9),
                         camera_make = COALESCE(camera_make, ?10), camera_model = COALESCE(camera_model, ?11),
                         gps_lat = COALESCE(gps_lat, ?12), gps_lon = COALESCE(gps_lon, ?13),
                         thumb_rel_path = COALESCE(?14, thumb_rel_path),
                         preview_rel_path = COALESCE(?15, preview_rel_path),
                         poster_rel_path = COALESCE(?16, poster_rel_path),
                         updated_at = ?17
                     WHERE id = ?18",
                    params![
                        size_bytes as i64,
                        sha,
                        probed.width,
                        probed.height,
                        probed.duration_ms,
                        probed.fps,
                        probed.video_codec,
                        probed.audio_codec,
                        probed.taken_at,
                        probed.camera_make,
                        probed.camera_model,
                        probed.gps_lat,
                        probed.gps_lon,
                        probed.thumb_rel_path,
                        probed.preview_rel_path,
                        probed.poster_rel_path,
                        now,
                        existing_id
                    ],
                );
                let _ = sync_media_fts_locked(&conn, &existing_id);
                report.updated += 1;
                continue;
            }

            let asset_id = format!("med_{}", &Uuid::new_v4().simple().to_string()[..16]);
            let sha = hash_file_sha256(&abs_path).unwrap_or_default();
            let probed =
                probe_and_build_thumbnails(&asset_id, &abs_path, media_kind, &cache_dir).await;
            let filename = abs_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("unnamed")
                .to_owned();
            let title = abs_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&filename)
                .to_owned();
            let rel_path = abs_path
                .strip_prefix(&root)
                .unwrap_or(&abs_path)
                .to_string_lossy()
                .replace('\\', "/");
            let now = Utc::now().to_rfc3339();

            let conn = self.conn().lock().expect("mind sqlite poisoned");
            match conn.execute(
                "INSERT INTO media_assets
                 (id, library_id, space, rel_path, abs_path, filename, ext, mime_type, media_kind, size_bytes, sha256,
                  width, height, duration_ms, fps, video_codec, audio_codec, taken_at, camera_make, camera_model,
                  gps_lat, gps_lon, thumb_rel_path, preview_rel_path, poster_rel_path,
                  title, caption, ocr_text, tags_json, starred, triage_status, agent_visible_override, exif_json,
                  created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11,
                         ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20,
                         ?21, ?22, ?23, ?24, ?25,
                         ?26, '', '', '[]', 0, ?27, NULL, ?28, ?29, ?29)",
                params![
                    asset_id,
                    lib.id,
                    lib.space,
                    rel_path,
                    abs_str,
                    filename,
                    ext,
                    mime_type,
                    media_kind,
                    size_bytes as i64,
                    sha,
                    probed.width,
                    probed.height,
                    probed.duration_ms,
                    probed.fps,
                    probed.video_codec,
                    probed.audio_codec,
                    probed.taken_at,
                    probed.camera_make,
                    probed.camera_model,
                    probed.gps_lat,
                    probed.gps_lon,
                    probed.thumb_rel_path,
                    probed.preview_rel_path,
                    probed.poster_rel_path,
                    title,
                    triage_status,
                    probed.exif_json.to_string(),
                    now
                ],
            ) {
                Ok(_) => {
                    let _ = sync_media_fts_locked(&conn, &asset_id);
                    report.added += 1;
                }
                Err(_) => {
                    report.errors += 1;
                }
            }
        }

        let now = Utc::now().to_rfc3339();
        let conn = self.conn().lock().expect("mind sqlite poisoned");
        let _ = conn.execute(
            "UPDATE media_libraries SET last_scanned_at = ?1, updated_at = ?1 WHERE id = ?2",
            params![now, lib.id],
        );

        Ok(report)
    }

    // ========================================================================
    // QUERYING, ENRICHMENT & STRICT AGENT PRIVACY GATE
    // ========================================================================

    pub fn list_media_assets(&self, filter: &MediaListFilter) -> Result<Vec<MediaAsset>, String> {
        let limit = filter.limit.unwrap_or(120).clamp(1, 500);
        let offset = filter.offset.unwrap_or(0);
        let required_tags: Vec<String> = filter
            .tags
            .as_deref()
            .map(|raw| {
                raw.split(',')
                    .map(|s| s.trim().trim_start_matches('#').trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let has_tag_filter = !required_tags.is_empty();
        let tag_mode_or = filter
            .tag_mode
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("or"));

        let order_sql = match filter.sort.as_deref().unwrap_or("newest") {
            "oldest" => "ORDER BY COALESCE(a.taken_at, a.created_at) ASC, a.created_at ASC",
            "size_desc" => "ORDER BY a.size_bytes DESC, a.created_at DESC",
            "name_asc" => {
                "ORDER BY LOWER(COALESCE(NULLIF(a.title, ''), a.filename)) ASC, a.created_at DESC"
            }
            _ => "ORDER BY COALESCE(a.taken_at, a.created_at) DESC, a.created_at DESC",
        };

        let conn = self.conn().lock().expect("mind sqlite poisoned");

        let mut clauses = Vec::<String>::new();
        let mut bound = Vec::<rusqlite::types::Value>::new();

        match filter.triage_status.as_deref().unwrap_or("active") {
            "all" => {}
            "inbox" => clauses.push("a.triage_status = 'inbox'".to_owned()),
            "organized" => clauses.push("a.triage_status = 'organized'".to_owned()),
            "trashed" => clauses.push("a.triage_status = 'trashed'".to_owned()),
            _ => clauses.push("a.triage_status != 'trashed'".to_owned()),
        }

        if let Some(sp) = filter
            .space
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "all")
        {
            bound.push(sp.to_owned().into());
            clauses.push(format!("a.space = ?{}", bound.len()));
        }
        if let Some(lib_id) = filter
            .library_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            bound.push(lib_id.to_owned().into());
            clauses.push(format!("a.library_id = ?{}", bound.len()));
        }
        if let Some(kind) = filter
            .media_kind
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "all")
        {
            bound.push(kind.to_owned().into());
            clauses.push(format!("a.media_kind = ?{}", bound.len()));
        }
        if let Some(starred) = filter.starred {
            if starred {
                clauses.push("a.starred = 1".to_owned());
            }
        }
        if filter.agent_only.unwrap_or(false) {
            clauses.push("COALESCE(a.agent_visible_override, l.agent_visible) = 1".to_owned());
            clauses.push("a.triage_status != 'trashed'".to_owned());
        }
        if let Some(alb_id) = filter
            .album_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            bound.push(alb_id.to_owned().into());
            clauses.push(format!(
                "EXISTS (SELECT 1 FROM media_album_items ai WHERE ai.asset_id = a.id AND ai.album_id = ?{})",
                bound.len()
            ));
        }

        if let Some(q) = filter
            .query
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let fts_q = build_fts_query(q);
            let like_pat = format!("%{}%", q.to_lowercase());
            if let Some(fts_str) = fts_q.filter(|s| !s.is_empty()) {
                let p_fts = bound.len() + 1;
                let p_like = bound.len() + 2;
                bound.push(fts_str.into());
                bound.push(like_pat.into());
                clauses.push(format!(
                    "(a.id IN (SELECT asset_id FROM media_assets_fts WHERE media_assets_fts MATCH ?{p_fts})
                      OR LOWER(a.filename) LIKE ?{p_like}
                      OR LOWER(a.title) LIKE ?{p_like}
                      OR LOWER(a.caption) LIKE ?{p_like}
                      OR LOWER(a.tags_json) LIKE ?{p_like})"
                ));
            } else {
                let p_like = bound.len() + 1;
                bound.push(like_pat.into());
                clauses.push(format!(
                    "(LOWER(a.filename) LIKE ?{p_like} OR LOWER(a.title) LIKE ?{p_like} OR LOWER(a.caption) LIKE ?{p_like} OR LOWER(a.tags_json) LIKE ?{p_like})"
                ));
            }
        }

        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };

        let sql_limit: i64 = if has_tag_filter { 2500 } else { limit as i64 };
        let sql_offset: i64 = if has_tag_filter { 0 } else { offset as i64 };
        let p_limit = bound.len() + 1;
        let p_offset = bound.len() + 2;
        bound.push(sql_limit.into());
        bound.push(sql_offset.into());

        let sql = format!(
            "SELECT a.id, a.library_id, l.name, l.storage_mode, a.space, a.rel_path, a.abs_path,
                    a.filename, a.ext, a.mime_type, a.media_kind, a.size_bytes, a.sha256,
                    a.width, a.height, a.duration_ms, a.fps, a.video_codec, a.audio_codec,
                    a.taken_at, a.camera_make, a.camera_model, a.gps_lat, a.gps_lon,
                    a.thumb_rel_path, a.preview_rel_path, a.poster_rel_path,
                    a.title, a.caption, a.ocr_text, a.tags_json, a.starred, a.triage_status,
                    a.agent_visible_override, COALESCE(a.agent_visible_override, l.agent_visible),
                    a.exif_json, a.trashed_at, a.created_at, a.updated_at
             FROM media_assets a
             JOIN media_libraries l ON l.id = a.library_id
             {where_sql}
             {order_sql}
             LIMIT ?{p_limit} OFFSET ?{p_offset}"
        );

        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let mut items: Vec<MediaAsset> = stmt
            .query_map(rusqlite::params_from_iter(bound), map_media_asset_row)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;

        if has_tag_filter {
            items.retain(|asset| {
                let lower_tags: Vec<String> =
                    asset.tags.iter().map(|t| t.trim().to_lowercase()).collect();
                if tag_mode_or {
                    required_tags
                        .iter()
                        .any(|req_t| lower_tags.iter().any(|t| t == req_t))
                } else {
                    required_tags
                        .iter()
                        .all(|req_t| lower_tags.iter().any(|t| t == req_t))
                }
            });
            items = items.into_iter().skip(offset).take(limit).collect();
        }

        enrich_media_relations_locked(&conn, &mut items)?;
        Ok(items)
    }

    pub fn get_media_asset(&self, id: &str) -> Result<Option<MediaAsset>, String> {
        let conn = self.conn().lock().expect("mind sqlite poisoned");
        let item = conn
            .query_row(
                "SELECT a.id, a.library_id, l.name, l.storage_mode, a.space, a.rel_path, a.abs_path,
                        a.filename, a.ext, a.mime_type, a.media_kind, a.size_bytes, a.sha256,
                        a.width, a.height, a.duration_ms, a.fps, a.video_codec, a.audio_codec,
                        a.taken_at, a.camera_make, a.camera_model, a.gps_lat, a.gps_lon,
                        a.thumb_rel_path, a.preview_rel_path, a.poster_rel_path,
                        a.title, a.caption, a.ocr_text, a.tags_json, a.starred, a.triage_status,
                        a.agent_visible_override, COALESCE(a.agent_visible_override, l.agent_visible),
                        a.exif_json, a.trashed_at, a.created_at, a.updated_at
                 FROM media_assets a
                 JOIN media_libraries l ON l.id = a.library_id
                 WHERE a.id = ?1",
                params![id],
                map_media_asset_row,
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(asset) = item else {
            return Ok(None);
        };
        let mut list = vec![asset];
        enrich_media_relations_locked(&conn, &mut list)?;
        Ok(list.into_iter().next())
    }

    /// Resolve a Markdown `![[ref]]` target to an active media asset (by id, rel_path, or filename).
    pub fn resolve_media_ref(&self, raw_ref: &str) -> Result<Option<MediaAsset>, String> {
        let needle = raw_ref.trim();
        if needle.is_empty() {
            return Ok(None);
        }
        let id_opt: Option<String> = {
            let conn = self.conn().lock().expect("mind sqlite poisoned");
            conn.query_row(
                "SELECT id FROM media_assets
                 WHERE triage_status != 'trashed'
                   AND (id = ?1 OR LOWER(filename) = LOWER(?1) OR LOWER(rel_path) = LOWER(?1))
                 ORDER BY CASE WHEN id = ?1 THEN 0 WHEN LOWER(rel_path) = LOWER(?1) THEN 1 ELSE 2 END,
                          updated_at DESC
                 LIMIT 1",
                params![needle],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?
        };
        match id_opt {
            Some(id) => self.get_media_asset(&id),
            None => Ok(None),
        }
    }

    /// Return disk path & MIME type for streaming file or thumbnail.
    pub fn get_media_file_path(
        &self,
        id: &str,
    ) -> Result<Option<(PathBuf, String, String)>, String> {
        let conn = self.conn().lock().expect("mind sqlite poisoned");
        conn.query_row(
            "SELECT abs_path, mime_type, filename FROM media_assets WHERE id = ?1",
            params![id],
            |r| {
                Ok((
                    PathBuf::from(r.get::<_, String>(0)?),
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    pub fn get_media_thumb_path(
        &self,
        id: &str,
        size: &str,
        vault_root: &Path,
    ) -> Result<Option<(PathBuf, String)>, String> {
        let conn = self.conn().lock().expect("mind sqlite poisoned");
        struct MediaThumbRow {
            thumb: Option<String>,
            preview: Option<String>,
            poster: Option<String>,
            abs_path: String,
            mime: String,
            kind: String,
        }
        let row = conn
            .query_row(
                "SELECT thumb_rel_path, preview_rel_path, poster_rel_path, abs_path, mime_type, media_kind
                 FROM media_assets WHERE id = ?1",
                params![id],
                |r| {
                    Ok(MediaThumbRow {
                        thumb: r.get(0)?,
                        preview: r.get(1)?,
                        poster: r.get(2)?,
                        abs_path: r.get(3)?,
                        mime: r.get(4)?,
                        kind: r.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(MediaThumbRow {
            thumb,
            preview,
            poster,
            abs_path,
            mime,
            kind,
        }) = row
        else {
            return Ok(None);
        };
        let cache_dir = media_cache_dir(vault_root);
        let chosen = match size {
            "poster" => poster.or(preview).or(thumb),
            "md" | "preview" => preview.or(poster).or(thumb),
            _ => thumb.or(poster).or(preview),
        };
        if let Some(rel) = chosen {
            let p = cache_dir.join(rel);
            if p.is_file() {
                return Ok(Some((p, "image/webp".to_owned())));
            }
        }
        // Fallback for images without generated webp thumb (e.g. SVG or tiny file)
        if kind == "image" {
            let orig = PathBuf::from(abs_path);
            if orig.is_file() {
                return Ok(Some((orig, mime)));
            }
        }
        Ok(None)
    }

    // ========================================================================
    // UPDATE, INBOX ORGANIZE (PHYSICAL FILING), TRASH / RESTORE / PURGE
    // ========================================================================

    pub fn update_media_asset(&self, id: &str, req: &UpdateAssetReq) -> Result<MediaAsset, String> {
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.conn().lock().expect("mind sqlite poisoned");
            let cur: Option<(String, String, String, String, i64, Option<i64>)> = conn
                .query_row(
                    "SELECT title, caption, ocr_text, tags_json, starred, agent_visible_override
                     FROM media_assets WHERE id = ?1",
                    params![id],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some((cur_title, cur_cap, cur_ocr, cur_tags, cur_star, cur_vis)) = cur else {
                return Err(format!("media asset `{id}` not found"));
            };
            let title = req.title.clone().unwrap_or(cur_title);
            let caption = req.caption.clone().unwrap_or(cur_cap);
            let ocr_text = req.ocr_text.clone().unwrap_or(cur_ocr);
            let tags_json = match &req.tags {
                Some(t) => {
                    serde_json::to_string(&normalize_tags(t)).unwrap_or_else(|_| "[]".to_owned())
                }
                None => cur_tags,
            };
            let starred = req
                .starred
                .map(|b| if b { 1i64 } else { 0i64 })
                .unwrap_or(cur_star);
            let vis_override = match req.agent_visible_override {
                Some(Some(b)) => Some(if b { 1i64 } else { 0i64 }),
                Some(None) => None,
                None => cur_vis,
            };

            conn.execute(
                "UPDATE media_assets
                 SET title = ?1, caption = ?2, ocr_text = ?3, tags_json = ?4, starred = ?5,
                     agent_visible_override = ?6, updated_at = ?7
                 WHERE id = ?8",
                params![
                    title,
                    caption,
                    ocr_text,
                    tags_json,
                    starred,
                    vis_override,
                    now,
                    id
                ],
            )
            .map_err(|e| format!("update media_asset: {e}"))?;
            sync_media_fts_locked(&conn, id)?;
        }
        self.vec_cache_invalidate_media();
        self.get_media_asset(id)?
            .ok_or_else(|| "updated asset disappeared".to_owned())
    }

    /// Triage / organize an asset (e.g. from `00-Inbox` -> `20-Photos/2026/2026-12/` or `30-Videos/` or `10-Notes/attachments/`).
    /// When both source & target libraries are managed, physically moves the file on disk!
    pub fn organize_media_asset(
        &self,
        id: &str,
        req: &OrganizeAssetReq,
    ) -> Result<MediaAsset, String> {
        let asset = self
            .get_media_asset(id)?
            .ok_or_else(|| format!("media asset `{id}` not found"))?;
        let target_lib = self
            .get_media_library(&req.target_library_id)?
            .ok_or_else(|| format!("target library `{}` not found", req.target_library_id))?;

        let mut next_abs = PathBuf::from(&asset.abs_path);
        let mut next_rel = asset.rel_path.clone();
        let mut next_filename = asset.filename.clone();
        let mut next_lib_id = asset.library_id.clone();
        let mut next_space = asset.space.clone();

        if target_lib.id != asset.library_id {
            if asset.storage_mode == "managed" && target_lib.storage_mode == "managed" {
                let (dest_abs, dest_rel) = Self::compute_managed_dest(
                    &target_lib,
                    &asset.filename,
                    asset.taken_at.as_deref(),
                );
                if Path::new(&asset.abs_path).is_file() {
                    move_file_safely(Path::new(&asset.abs_path), &dest_abs)?;
                }
                next_filename = dest_abs
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&asset.filename)
                    .to_owned();
                next_abs = dest_abs;
                next_rel = dest_rel;
                next_lib_id = target_lib.id.clone();
                next_space = target_lib.space.clone();
            } else {
                // External files stay in place; only update logical space / triage state.
                next_space = target_lib.space.clone();
            }
        }

        let next_triage = if next_space == "inbox" {
            "inbox"
        } else {
            "organized"
        };
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.conn().lock().expect("mind sqlite poisoned");
            let tags_json = match &req.tags {
                Some(t) => serde_json::to_string(
                    &t.iter()
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>(),
                )
                .unwrap_or_else(|_| "[]".to_owned()),
                None => serde_json::to_string(&asset.tags).unwrap_or_else(|_| "[]".to_owned()),
            };
            let next_title = req.title.clone().unwrap_or(asset.title);
            let next_caption = req.caption.clone().unwrap_or(asset.caption);
            let next_starred = req
                .starred
                .map(|b| if b { 1i64 } else { 0i64 })
                .unwrap_or(if asset.starred { 1 } else { 0 });

            conn.execute(
                "UPDATE media_assets
                 SET library_id = ?1, space = ?2, rel_path = ?3, abs_path = ?4, filename = ?5,
                     title = ?6, caption = ?7, tags_json = ?8, starred = ?9, triage_status = ?10,
                     updated_at = ?11
                 WHERE id = ?12",
                params![
                    next_lib_id,
                    next_space,
                    next_rel,
                    next_abs.to_string_lossy().to_string(),
                    next_filename,
                    next_title,
                    next_caption,
                    tags_json,
                    next_starred,
                    next_triage,
                    now,
                    id
                ],
            )
            .map_err(|e| format!("organize media_asset: {e}"))?;

            if let Some(ref album_ids) = req.album_ids {
                for alb_id in album_ids {
                    let clean = alb_id.trim();
                    if clean.is_empty() {
                        continue;
                    }
                    let _ = conn.execute(
                        "INSERT OR IGNORE INTO media_album_items (album_id, asset_id, added_at) VALUES (?1, ?2, ?3)",
                        params![clean, id, now],
                    );
                    let _ = conn.execute(
                        "UPDATE media_albums SET cover_asset_id = COALESCE(cover_asset_id, ?1), updated_at = ?2 WHERE id = ?3",
                        params![id, now, clean],
                    );
                }
            }
            sync_media_fts_locked(&conn, id)?;
        }
        self.vec_cache_invalidate_media();

        self.get_media_asset(id)?
            .ok_or_else(|| "organized asset disappeared".to_owned())
    }

    /// Soft-delete an asset.
    /// - Managed library: physically moves file safely into `<vault>/.trash/<id>_<filename>` and saves `original_abs_path`.
    /// - External library: ONLY hides/marks `trashed` in SQLite; NEVER deletes the user's external original!
    pub fn trash_media_asset(&self, id: &str, vault_root: &Path) -> Result<MediaAsset, String> {
        let asset = self
            .get_media_asset(id)?
            .ok_or_else(|| format!("media asset `{id}` not found"))?;
        if asset.triage_status == "trashed" {
            return Ok(asset);
        }
        let now = Utc::now().to_rfc3339();
        let mut next_abs = asset.abs_path.clone();
        let orig_abs = asset.abs_path.clone();

        if asset.storage_mode == "managed" {
            let trash_dir = media_trash_dir(vault_root);
            let _ = std::fs::create_dir_all(&trash_dir);
            let dst = unique_dest_path(&trash_dir, &format!("{}_{}", asset.id, asset.filename));
            if Path::new(&asset.abs_path).is_file() {
                move_file_safely(Path::new(&asset.abs_path), &dst)?;
            }
            next_abs = dst.to_string_lossy().to_string();
        }

        let conn = self.conn().lock().expect("mind sqlite poisoned");
        conn.execute(
            "UPDATE media_assets
             SET triage_status = 'trashed', abs_path = ?1, original_abs_path = ?2, trashed_at = ?3, updated_at = ?3
             WHERE id = ?4",
            params![next_abs, orig_abs, now, id],
        )
        .map_err(|e| format!("trash media_asset: {e}"))?;
        drop(conn);
        self.vec_cache_invalidate_media();

        self.get_media_asset(id)?
            .ok_or_else(|| "trashed asset disappeared".to_owned())
    }

    pub fn restore_media_asset(&self, id: &str) -> Result<MediaAsset, String> {
        let (storage_mode, space, cur_abs, orig_abs, filename): (
            String,
            String,
            String,
            Option<String>,
            String,
        ) = {
            let conn = self.conn().lock().expect("mind sqlite poisoned");
            conn.query_row(
                "SELECT l.storage_mode, a.space, a.abs_path, a.original_abs_path, a.filename
                 FROM media_assets a JOIN media_libraries l ON l.id = a.library_id
                 WHERE a.id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("media asset `{id}` not found"))?
        };

        let mut restored_abs = cur_abs.clone();
        if storage_mode == "managed" {
            if let Some(target_str) = orig_abs.as_deref() {
                let target_path = PathBuf::from(target_str);
                let final_dst = if target_path.exists() {
                    let parent = target_path.parent().unwrap_or_else(|| Path::new("."));
                    unique_dest_path(parent, &filename)
                } else {
                    target_path
                };
                if Path::new(&cur_abs).is_file() {
                    move_file_safely(Path::new(&cur_abs), &final_dst)?;
                }
                restored_abs = final_dst.to_string_lossy().to_string();
            }
        }

        let next_status = if space == "inbox" {
            "inbox"
        } else {
            "organized"
        };
        let now = Utc::now().to_rfc3339();
        let conn = self.conn().lock().expect("mind sqlite poisoned");
        conn.execute(
            "UPDATE media_assets
             SET triage_status = ?1, abs_path = ?2, original_abs_path = NULL, trashed_at = NULL, updated_at = ?3
             WHERE id = ?4",
            params![next_status, restored_abs, now, id],
        )
        .map_err(|e| format!("restore media_asset: {e}"))?;
        drop(conn);
        self.vec_cache_invalidate_media();

        self.get_media_asset(id)?
            .ok_or_else(|| "restored asset disappeared".to_owned())
    }

    /// Permanently purge a trashed asset.
    /// - Managed library: removes the `.trash/` file, `.mind-cache` thumbs, and SQLite row.
    /// - External library: ONLY removes `.mind-cache` thumbs and SQLite index (NEVER deletes external originals!).
    pub fn purge_media_asset(&self, id: &str, vault_root: &Path) -> Result<(), String> {
        let conn = self.conn().lock().expect("mind sqlite poisoned");
        struct MediaPurgeRow {
            storage_mode: String,
            abs_path: String,
            thumb: Option<String>,
            preview: Option<String>,
            poster: Option<String>,
        }
        let row = conn
            .query_row(
                "SELECT l.storage_mode, a.abs_path, a.thumb_rel_path, a.preview_rel_path, a.poster_rel_path
                 FROM media_assets a JOIN media_libraries l ON l.id = a.library_id
                 WHERE a.id = ?1",
                params![id],
                |r| {
                    Ok(MediaPurgeRow {
                        storage_mode: r.get(0)?,
                        abs_path: r.get(1)?,
                        thumb: r.get(2)?,
                        preview: r.get(3)?,
                        poster: r.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(MediaPurgeRow {
            storage_mode,
            abs_path,
            thumb: t,
            preview: p,
            poster: po,
        }) = row
        else {
            return Err(format!("media asset `{id}` not found"));
        };

        let cache_dir = media_cache_dir(vault_root);
        for rel in [t, p, po].into_iter().flatten() {
            let _ = std::fs::remove_file(cache_dir.join(rel));
        }
        if storage_mode == "managed" {
            let _ = std::fs::remove_file(&abs_path);
        }
        let _ = conn.execute(
            "DELETE FROM media_assets_fts WHERE asset_id = ?1",
            params![id],
        );
        let _ = conn.execute(
            "DELETE FROM media_album_items WHERE asset_id = ?1",
            params![id],
        );
        let _ = conn.execute(
            "DELETE FROM media_note_links WHERE asset_id = ?1",
            params![id],
        );
        let _ = conn.execute("DELETE FROM media_vectors WHERE asset_id = ?1", params![id]);
        let _ = conn.execute(
            "DELETE FROM media_ai_state WHERE asset_id = ?1",
            params![id],
        );
        if let Ok(mut kstmt) =
            conn.prepare("SELECT rel_path FROM media_keyframes WHERE asset_id = ?1")
        {
            if let Ok(krows) = kstmt.query_map(params![id], |r| r.get::<_, String>(0)) {
                for krel in krows.flatten() {
                    let _ = std::fs::remove_file(cache_dir.join(krel));
                }
            }
        }
        let _ = conn.execute(
            "DELETE FROM media_keyframes WHERE asset_id = ?1",
            params![id],
        );
        conn.execute("DELETE FROM media_assets WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        self.vec_cache_invalidate_media();
        Ok(())
    }

    pub fn batch_triage_media(
        &self,
        req: &BatchTriageReq,
        vault_root: &Path,
    ) -> Result<usize, String> {
        let mut count = 0usize;
        for aid in &req.asset_ids {
            match req.action.as_str() {
                "organize" => {
                    let Some(target) = req.target_library_id.as_deref() else {
                        return Err("target_library_id is required for organize action".to_owned());
                    };
                    self.organize_media_asset(
                        aid,
                        &OrganizeAssetReq {
                            target_library_id: target.to_owned(),
                            album_ids: req.album_id.clone().map(|a| vec![a]),
                            tags: None,
                            caption: None,
                            title: None,
                            starred: None,
                        },
                    )?;
                    count += 1;
                }
                "trash" => {
                    self.trash_media_asset(aid, vault_root)?;
                    count += 1;
                }
                "restore" => {
                    self.restore_media_asset(aid)?;
                    count += 1;
                }
                "purge" => {
                    self.purge_media_asset(aid, vault_root)?;
                    count += 1;
                }
                "star" | "unstar" => {
                    self.update_media_asset(
                        aid,
                        &UpdateAssetReq {
                            title: None,
                            caption: None,
                            ocr_text: None,
                            tags: None,
                            starred: Some(req.action == "star"),
                            agent_visible_override: None,
                        },
                    )?;
                    count += 1;
                }
                "add_album" => {
                    let Some(alb) = req.album_id.as_deref() else {
                        return Err("album_id is required for add_album action".to_owned());
                    };
                    self.add_assets_to_album(alb, std::slice::from_ref(aid))?;
                    count += 1;
                }
                "add_tag" | "remove_tag" => {
                    let raw_tag = req
                        .tag
                        .as_deref()
                        .map(|s| s.trim().trim_start_matches('#').trim())
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| "tag is required for tag batch action".to_owned())?;
                    if let Some(asset) = self.get_media_asset(aid)? {
                        let mut next_tags = asset.tags;
                        if req.action == "add_tag" {
                            next_tags.push(raw_tag.to_owned());
                            next_tags = normalize_tags(&next_tags);
                        } else {
                            let target_lower = raw_tag.to_lowercase();
                            next_tags.retain(|t| t.trim().to_lowercase() != target_lower);
                        }
                        self.update_media_asset(
                            aid,
                            &UpdateAssetReq {
                                title: None,
                                caption: None,
                                ocr_text: None,
                                tags: Some(next_tags),
                                starred: None,
                                agent_visible_override: None,
                            },
                        )?;
                        count += 1;
                    }
                }
                other => return Err(format!("unknown batch triage action: {other}")),
            }
        }
        Ok(count)
    }

    // ========================================================================
    // VIRTUAL ALBUMS CRUD
    // ========================================================================

    pub fn list_media_albums(&self) -> Result<Vec<MediaAlbum>, String> {
        let conn = self.conn().lock().expect("mind sqlite poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT a.id, a.name, a.space, a.description, a.cover_asset_id, a.created_at, a.updated_at,
                        COALESCE((SELECT COUNT(*) FROM media_album_items i
                                  JOIN media_assets m ON m.id = i.asset_id
                                  WHERE i.album_id = a.id AND m.triage_status != 'trashed'), 0),
                        COALESCE(a.cover_asset_id,
                                 (SELECT i.asset_id FROM media_album_items i
                                  JOIN media_assets m ON m.id = i.asset_id
                                  WHERE i.album_id = a.id AND m.triage_status != 'trashed'
                                  ORDER BY i.added_at DESC LIMIT 1))
                 FROM media_albums a
                 ORDER BY a.updated_at DESC, a.created_at DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                let effective_cover: Option<String> = r.get(8)?;
                Ok(MediaAlbum {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    space: r.get(2)?,
                    description: r.get(3)?,
                    cover_asset_id: r.get(4)?,
                    cover_thumb_url: effective_cover
                        .map(|cid| format!("/api/library/media/assets/{cid}/thumb?size=sm")),
                    created_at: r.get(5)?,
                    updated_at: r.get(6)?,
                    item_count: r.get::<_, i64>(7)?.max(0) as usize,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn create_media_album(
        &self,
        name: &str,
        space: &str,
        description: &str,
    ) -> Result<MediaAlbum, String> {
        let clean = name.trim();
        if clean.is_empty() {
            return Err("album name cannot be empty".to_owned());
        }
        let id = format!("alb_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let now = Utc::now().to_rfc3339();
        let norm_space = normalize_space(space);
        let conn = self.conn().lock().expect("mind sqlite poisoned");
        conn.execute(
            "INSERT INTO media_albums (id, name, space, description, cover_asset_id, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?5)",
            params![id, clean, norm_space, description.trim(), now],
        )
        .map_err(|e| format!("create album: {e}"))?;
        drop(conn);
        self.list_media_albums()?
            .into_iter()
            .find(|a| a.id == id)
            .ok_or_else(|| "created album disappeared".to_owned())
    }

    pub fn delete_media_album(&self, id: &str) -> Result<(), String> {
        let conn = self.conn().lock().expect("mind sqlite poisoned");
        let _ = conn.execute(
            "DELETE FROM media_album_items WHERE album_id = ?1",
            params![id],
        );
        conn.execute("DELETE FROM media_albums WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn add_assets_to_album(
        &self,
        album_id: &str,
        asset_ids: &[String],
    ) -> Result<usize, String> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn().lock().expect("mind sqlite poisoned");
        let mut added = 0usize;
        for aid in asset_ids {
            let n = conn
                .execute(
                    "INSERT OR IGNORE INTO media_album_items (album_id, asset_id, added_at) VALUES (?1, ?2, ?3)",
                    params![album_id, aid, now],
                )
                .unwrap_or(0);
            if n > 0 {
                added += 1;
            }
        }
        if let Some(first) = asset_ids.first() {
            let _ = conn.execute(
                "UPDATE media_albums SET cover_asset_id = COALESCE(cover_asset_id, ?1), updated_at = ?2 WHERE id = ?3",
                params![first, now, album_id],
            );
        }
        Ok(added)
    }

    pub fn remove_assets_from_album(
        &self,
        album_id: &str,
        asset_ids: &[String],
    ) -> Result<usize, String> {
        let conn = self.conn().lock().expect("mind sqlite poisoned");
        let mut removed = 0usize;
        for aid in asset_ids {
            removed += conn
                .execute(
                    "DELETE FROM media_album_items WHERE album_id = ?1 AND asset_id = ?2",
                    params![album_id, aid],
                )
                .unwrap_or(0);
        }
        Ok(removed)
    }

    // ========================================================================
    // LINKED NOTE EMBEDDING (`![[...]]`) & ONE-CLICK MEDIA -> NOTE
    // ========================================================================

    /// Sync `media_note_links` for a document whenever its Markdown content is saved/ingested.
    pub fn sync_media_note_links(&self, doc_id: &str, raw_content: &str) -> Result<usize, String> {
        let embeds = extract_media_embeds_from_markdown(raw_content);
        let now = Utc::now().to_rfc3339();
        let conn = self.conn().lock().expect("mind sqlite poisoned");
        conn.execute(
            "DELETE FROM media_note_links WHERE doc_id = ?1",
            params![doc_id],
        )
        .map_err(|e| e.to_string())?;
        let mut linked = 0usize;
        for raw_ref in embeds {
            let asset_id: Option<String> = conn
                .query_row(
                    "SELECT id FROM media_assets
                     WHERE triage_status != 'trashed'
                       AND (id = ?1 OR LOWER(filename) = LOWER(?1) OR LOWER(rel_path) = LOWER(?1))
                     ORDER BY CASE WHEN id = ?1 THEN 0 WHEN LOWER(rel_path) = LOWER(?1) THEN 1 ELSE 2 END,
                              updated_at DESC
                     LIMIT 1",
                    params![raw_ref],
                    |r| r.get(0),
                )
                .optional()
                .unwrap_or(None);
            if let Some(aid) = asset_id {
                let _ = conn.execute(
                    "INSERT OR REPLACE INTO media_note_links (doc_id, asset_id, raw_ref, created_at)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![doc_id, aid, raw_ref, now],
                );
                linked += 1;
            }
        }
        Ok(linked)
    }

    /// Turn a media asset (photo, screenshot, MP4 clip) into a linked Markdown note with `![[filename]]`!
    pub async fn convert_media_to_note(
        &self,
        asset_id: &str,
        collection_id: Option<&str>,
        custom_title: Option<&str>,
    ) -> Result<KbDocument, String> {
        let asset = self
            .get_media_asset(asset_id)?
            .ok_or_else(|| format!("media asset `{asset_id}` not found"))?;
        let col = collection_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("notes");
        let _ = self.ensure_collection(
            col,
            if col == "notes" { "链式笔记" } else { col },
            "WikiLink 双链笔记与图文素材笔记",
            "user",
            "",
            false,
        );
        let title = custom_title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&asset.title)
            .to_owned();

        let mut meta_lines = vec![
            format!(
                "- **素材文件**：`{}`（{}）",
                asset.filename, asset.media_kind
            ),
            format!(
                "- **所属空间**：`{}` / `{}`",
                asset.space, asset.library_name
            ),
        ];
        if let Some(ref t) = asset.taken_at {
            meta_lines.push(format!("- **拍摄 / 创建时间**：`{t}`"));
        }
        if let (Some(w), Some(h)) = (asset.width, asset.height) {
            meta_lines.push(format!("- **分辨率**：`{w} × {h}`"));
        }
        if let Some(ms) = asset.duration_ms {
            meta_lines.push(format!("- **视频时长**：`{:.1}s`", ms as f64 / 1000.0));
        }
        if let Some(ref cam) = asset.camera_model {
            meta_lines.push(format!("- **设备**：`{cam}`"));
        }

        let caption_block = if asset.caption.trim().is_empty() {
            "在此补充你的观察、想法、拍摄背景，或通过 [[关联概念]] 串联到其他笔记…".to_owned()
        } else {
            asset.caption.clone()
        };

        let md = format!(
            "# {title}\n\n![[{filename}]]\n\n## 笔记与摘录\n\n{caption_block}\n\n## 素材元信息\n\n{meta}\n",
            filename = asset.filename,
            meta = meta_lines.join("\n"),
        );

        let outcome = self
            .ingest_document(
                col,
                &title,
                &md,
                &format!("media-note/{}.md", asset.id),
                "imported",
                &[],
            )
            .await?;
        if !asset.tags.is_empty() || asset.starred {
            if let Ok(updated) = self.update_document_meta(
                &outcome.document.id,
                None,
                None,
                if asset.tags.is_empty() {
                    None
                } else {
                    Some(asset.tags.clone())
                },
                if asset.starred { Some(true) } else { None },
                None,
            ) {
                return Ok(updated);
            }
        }
        Ok(outcome.document)
    }

    /// Strict agent-facing media search: ONLY ever returns assets where
    /// `COALESCE(agent_visible_override, lib.agent_visible) = 1` AND non-trashed!
    pub fn search_agent_visible_media(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<MediaAsset>, String> {
        self.list_media_assets(&MediaListFilter {
            agent_only: Some(true),
            query: Some(query.to_owned()),
            triage_status: Some("active".to_owned()),
            limit: Some(limit.clamp(1, 30)),
            ..Default::default()
        })
    }

    pub fn get_media_keyframe_path(
        &self,
        asset_id: &str,
        keyframe_id: &str,
        vault_root: &Path,
    ) -> Result<Option<PathBuf>, String> {
        let conn = self.conn().lock().expect("mind sqlite poisoned");
        let rel: Option<String> = conn
            .query_row(
                "SELECT rel_path FROM media_keyframes WHERE id = ?1 AND asset_id = ?2",
                params![keyframe_id, asset_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(r) = rel else { return Ok(None) };
        let path = media_cache_dir(vault_root).join(r);
        if path.is_file() {
            Ok(Some(path))
        } else {
            Ok(None)
        }
    }
}

// ============================================================================
// INTERNAL HELPERS
// ============================================================================

fn map_media_asset_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MediaAsset> {
    let id: String = r.get(0)?;
    let thumb_rel: Option<String> = r.get(24)?;
    let preview_rel: Option<String> = r.get(25)?;
    let poster_rel: Option<String> = r.get(26)?;
    let media_kind: String = r.get(10)?;
    let tags_raw: String = r.get(30)?;
    let vis_override_raw: Option<i64> = r.get(33)?;
    let effective_vis: i64 = r.get(34)?;
    let exif_raw: String = r.get(35)?;

    let thumb_url = if thumb_rel.is_some() || media_kind == "image" {
        Some(format!("/api/library/media/assets/{id}/thumb?size=sm"))
    } else if poster_rel.is_some() {
        Some(format!("/api/library/media/assets/{id}/thumb?size=poster"))
    } else {
        None
    };
    let preview_url = if preview_rel.is_some() || media_kind == "image" {
        Some(format!("/api/library/media/assets/{id}/thumb?size=md"))
    } else {
        None
    };
    let poster_url = if poster_rel.is_some() {
        Some(format!("/api/library/media/assets/{id}/thumb?size=poster"))
    } else {
        None
    };

    Ok(MediaAsset {
        file_url: format!("/api/library/media/assets/{id}/file"),
        id,
        library_id: r.get(1)?,
        library_name: r.get(2)?,
        storage_mode: r.get(3)?,
        space: r.get(4)?,
        rel_path: r.get(5)?,
        abs_path: r.get(6)?,
        filename: r.get(7)?,
        ext: r.get(8)?,
        mime_type: r.get(9)?,
        media_kind,
        size_bytes: r.get::<_, i64>(11)?.max(0) as u64,
        sha256: r.get(12)?,
        width: r.get(13)?,
        height: r.get(14)?,
        duration_ms: r.get(15)?,
        fps: r.get(16)?,
        video_codec: r.get(17)?,
        audio_codec: r.get(18)?,
        taken_at: r.get(19)?,
        camera_make: r.get(20)?,
        camera_model: r.get(21)?,
        gps_lat: r.get(22)?,
        gps_lon: r.get(23)?,
        thumb_url,
        preview_url,
        poster_url,
        title: r.get(27)?,
        caption: r.get(28)?,
        ocr_text: r.get(29)?,
        tags: serde_json::from_str(&tags_raw).unwrap_or_default(),
        starred: r.get::<_, i64>(31)? != 0,
        triage_status: r.get(32)?,
        agent_visible_override: vis_override_raw.map(|v| v != 0),
        effective_agent_visible: effective_vis != 0,
        exif: serde_json::from_str(&exif_raw).unwrap_or_else(|_| json!({})),
        album_ids: Vec::new(),
        linked_notes: Vec::new(),
        ai_status: "pending".to_owned(),
        ai_policy_used: "off".to_owned(),
        suggested_library_id: None,
        suggested_reason: None,
        keyframes: Vec::new(),
        trashed_at: r.get(36)?,
        created_at: r.get(37)?,
        updated_at: r.get(38)?,
    })
}

fn enrich_media_relations_locked(
    conn: &Connection,
    assets: &mut [MediaAsset],
) -> Result<(), String> {
    if assets.is_empty() {
        return Ok(());
    }
    let mut alb_stmt = conn
        .prepare("SELECT album_id FROM media_album_items WHERE asset_id = ?1")
        .map_err(|e| e.to_string())?;
    let mut note_stmt = conn
        .prepare(
            "SELECT l.doc_id, d.title, d.collection_id
             FROM media_note_links l
             JOIN kb_documents d ON d.id = l.doc_id
             WHERE l.asset_id = ?1 AND d.status IN ('active', 'needs_review')
             ORDER BY d.updated_at DESC",
        )
        .map_err(|e| e.to_string())?;
    let mut ai_stmt = conn
        .prepare(
            "SELECT status, policy_used, suggested_library_id, suggested_reason
             FROM media_ai_state WHERE asset_id = ?1",
        )
        .map_err(|e| e.to_string())?;
    let mut kf_stmt = conn
        .prepare(
            "SELECT id, timestamp_ms, ocr_text, caption
             FROM media_keyframes WHERE asset_id = ?1 ORDER BY timestamp_ms ASC",
        )
        .map_err(|e| e.to_string())?;

    for asset in assets.iter_mut() {
        asset.album_ids = alb_stmt
            .query_map(params![asset.id], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
            .flatten()
            .collect();
        asset.linked_notes = note_stmt
            .query_map(params![asset.id], |r| {
                Ok(LinkedNoteRef {
                    doc_id: r.get(0)?,
                    title: r.get(1)?,
                    collection_id: r.get(2)?,
                })
            })
            .map_err(|e| e.to_string())?
            .flatten()
            .collect();
        if let Ok(Some((st, pol, sug_lib, sug_reason))) = ai_stmt
            .query_row(params![asset.id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })
            .optional()
        {
            asset.ai_status = st;
            asset.ai_policy_used = pol;
            asset.suggested_library_id = sug_lib;
            asset.suggested_reason = sug_reason;
        }
        asset.keyframes = kf_stmt
            .query_map(params![asset.id], |r| {
                let kfid: String = r.get(0)?;
                Ok(MediaKeyframe {
                    thumb_url: format!("/api/library/media/assets/{}/keyframes/{kfid}", asset.id),
                    id: kfid,
                    asset_id: asset.id.clone(),
                    timestamp_ms: r.get(1)?,
                    ocr_text: r.get(2)?,
                    caption: r.get(3)?,
                })
            })
            .map_err(|e| e.to_string())?
            .flatten()
            .collect();
    }
    Ok(())
}

pub(crate) fn sync_media_fts_locked(conn: &Connection, asset_id: &str) -> Result<(), String> {
    struct MediaFtsRow {
        space: String,
        filename: String,
        title: String,
        caption: String,
        ocr_text: String,
        tags_json: String,
        make: Option<String>,
        model: Option<String>,
        kind: String,
    }
    let row = conn
        .query_row(
            "SELECT space, filename, title, caption, ocr_text, tags_json, camera_make, camera_model, media_kind
             FROM media_assets WHERE id = ?1",
            params![asset_id],
            |r| {
                Ok(MediaFtsRow {
                    space: r.get(0)?,
                    filename: r.get(1)?,
                    title: r.get(2)?,
                    caption: r.get(3)?,
                    ocr_text: r.get(4)?,
                    tags_json: r.get(5)?,
                    make: r.get(6)?,
                    model: r.get(7)?,
                    kind: r.get(8)?,
                })
            },
        )
        .optional()
        .map_err(|e| e.to_string())?;
    conn.execute(
        "DELETE FROM media_assets_fts WHERE asset_id = ?1",
        params![asset_id],
    )
    .map_err(|e| e.to_string())?;
    let Some(MediaFtsRow {
        space,
        filename,
        title,
        caption,
        ocr_text,
        tags_json,
        make,
        model,
        kind,
    }) = row
    else {
        return Ok(());
    };
    let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
    let combined = format!(
        "{title} {filename} {caption} {ocr_text} {} {} {} {kind} {space}",
        tags.join(" "),
        make.unwrap_or_default(),
        model.unwrap_or_default()
    );
    let tokens = tokenize_for_fts(&combined);
    if !tokens.is_empty() {
        conn.execute(
            "INSERT INTO media_assets_fts (asset_id, space, content_tokens) VALUES (?1, ?2, ?3)",
            params![asset_id, space, tokens],
        )
        .map_err(|e| format!("insert media_assets_fts: {e}"))?;
    }
    Ok(())
}

fn collect_media_files_recursive(dir: &Path, out: &mut Vec<PathBuf>, max_files: usize) {
    if out.len() >= max_files {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if out.len() >= max_files {
            break;
        }
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name.starts_with('.') || name == "_meta" || name == "_templates" {
            continue; // skip _meta, _templates, .mind-cache, .trash, .git, .DS_Store, etc.
        }
        if path.is_dir() {
            collect_media_files_recursive(&path, out, max_files);
        } else if path.is_file() {
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if is_supported_media_ext(&ext) {
                out.push(path);
            }
        }
    }
}
