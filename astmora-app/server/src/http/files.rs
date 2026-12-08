use std::{
    collections::BTreeMap,
    io::{Read as _, Seek as _, SeekFrom, Write as _},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Component, Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

use axum::{
    body::Bytes,
    extract::{Extension, Path as AxumPath, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use base64::Engine as _;
use chrono::Utc;
use futures::StreamExt as _;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt as _;
use uuid::Uuid;

use crate::{
    domain::atomic_write_bytes,
    files_ext::{
        archive::{
            extract_archive_to_dir, list_archive_entries, preview_office_file, read_archive_entry,
        },
        search::{file_category, search_workspace, WorkspaceSearchQuery},
        shares::serve_file_with_range,
        store::sha256_file_bounded,
        FileWorkbench,
    },
    library::LibraryServerState,
    llm::ImageAttachment,
    moralink::{parse_moralink_asset_id, MoraLinkBridge},
};

use super::{ApiError, AppState};

const MAX_PREVIEW_BYTES: usize = 512 * 1024;
const MAX_UPLOAD_BYTES: usize = 20 * 1024 * 1024;
const MAX_CHUNK_BYTES: usize = 16 * 1024 * 1024;
const MAX_FETCH_URL_BYTES: u64 = 200 * 1024 * 1024;
const MAX_CHAT_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_CHAT_IMAGES_PER_TURN: usize = 8;
/// Hard ceiling for a single resumable chunked upload (2 GiB).
const MAX_CHUNKED_UPLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Maximum number of HTTP redirects we manually follow for offline URL downloads.
const MAX_FETCH_REDIRECTS: usize = 5;

/// Decode up to `MAX_PREVIEW_BYTES` of a potentially truncated UTF-8 slice cleanly without falsely
/// flagging multi-byte UTF-8 characters split across the truncation boundary as binary.
fn decode_preview_utf8(slice: &[u8], truncated: bool) -> Result<String, ApiError> {
    match std::str::from_utf8(slice) {
        Ok(s) => Ok(s.to_owned()),
        Err(err) => {
            if truncated && err.error_len().is_none() {
                // Incomplete multi-byte UTF-8 sequence right at the end of our 512KB cap.
                let valid = &slice[..err.valid_up_to()];
                Ok(String::from_utf8_lossy(valid).into_owned())
            } else {
                Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "binary file cannot be previewed as text",
                ))
            }
        }
    }
}

async fn run_blocking_io<T, F>(f: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, ApiError> + Send + 'static,
{
    tokio::task::spawn_blocking(f).await.map_err(|e| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("file io task failed: {e}"),
        )
    })?
}

#[derive(Debug, Deserialize)]
pub struct ListFilesQuery {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub sort: String,
    #[serde(default)]
    pub descending: bool,
    #[serde(default)]
    pub show_hidden: bool,
    #[serde(default = "default_files_limit")]
    pub limit: usize,
    #[serde(default)]
    pub offset: usize,
}

fn default_files_limit() -> usize {
    500
}

#[derive(Debug, Deserialize)]
pub struct FilePathQuery {
    pub path: String,
}

#[derive(Debug, Deserialize)]
pub struct SaveTextBody {
    pub path: String,
    pub content: String,
    #[serde(default)]
    pub expected_revision: Option<String>,
    #[serde(default)]
    pub actor: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UploadQuery {
    #[serde(default)]
    pub path: String,
    pub name: String,
}

/// `.trash` is managed exclusively by the trash subsystem; direct writes must be rejected.
fn is_reserved_trash_rel(rel: &str) -> bool {
    rel == ".trash" || rel.starts_with(".trash/")
}

/// RAII guard that removes a temporary file unless it was explicitly disarmed.
struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn is_disallowed_ssrf_ipv4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_documentation()
        || v4.is_multicast()
        || o[0] == 0 // 0.0.0.0/8 "this network"
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 0b0100_0000) // 100.64.0.0/10 CGNAT
        || (o[0] == 198 && (o[1] & 0xfe) == 18) // 198.18.0.0/15 benchmarking
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24 IETF protocol assignments
        || o[0] >= 240 // 240.0.0.0/4 reserved
}

fn is_disallowed_ssrf_ipv6(v6: Ipv6Addr) -> bool {
    // Unwrap IPv4-mapped (`::ffff:a.b.c.d`) and IPv4-compatible (`::a.b.c.d`) addresses first so
    // they can never be used to smuggle loopback / link-local / CGNAT targets.
    if let Some(v4) = v6.to_ipv4() {
        return is_disallowed_ssrf_ipv4(v4);
    }
    match v6.to_canonical() {
        IpAddr::V4(v4) => is_disallowed_ssrf_ipv4(v4),
        IpAddr::V6(canon) => {
            let seg = canon.segments();
            canon.is_loopback()
                || canon.is_unspecified()
                || canon.is_multicast()
                || (seg[0] & 0xfe00) == 0xfc00 // fc00::/7 unique local
                || (seg[0] & 0xffc0) == 0xfe80 // fe80::/10 link local
                || (seg[0] & 0xffc0) == 0xfec0 // fec0::/10 site local (deprecated)
        }
    }
}

/// Zero-trust SSRF blacklist: everything that is not a globally routable public address.
fn is_disallowed_ssrf_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_disallowed_ssrf_ipv4(v4),
        IpAddr::V6(v6) => is_disallowed_ssrf_ipv6(v6),
    }
}

fn is_blocked_fetch_host(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h == "localhost"
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".internal")
        || h == "metadata.google.internal"
}

fn ssrf_ip_blocked(ip: IpAddr, allow_loopback: bool) -> bool {
    if allow_loopback {
        // Only reachable in `#[cfg(test)]` injection paths: permit loopback/unspecified mock servers.
        !(ip.is_loopback() || ip.is_unspecified())
    } else {
        is_disallowed_ssrf_ip(ip)
    }
}

/// Validate scheme / credentials / host and resolve the host to a pinned address set.
async fn validate_and_resolve_fetch_url(
    url: &reqwest::Url,
    allow_loopback: bool,
) -> Result<(String, Vec<SocketAddr>), ApiError> {
    let scheme = url.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "仅支持 http:// 或 https:// 离线下载链接",
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "目标主机不允许访问"));
    }
    let host_raw = url
        .host_str()
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "无效 URL：缺少主机"))?;
    let host = host_raw
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    if host.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "无效 URL：缺少主机"));
    }
    if is_blocked_fetch_host(&host) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "目标主机不允许访问"));
    }
    let port = url.port_or_known_default().unwrap_or(80);

    if let Ok(ip) = host.parse::<IpAddr>() {
        if ssrf_ip_blocked(ip, allow_loopback) {
            return Err(ApiError::new(StatusCode::FORBIDDEN, "目标主机不允许访问"));
        }
        return Ok((host, vec![SocketAddr::new(ip, port)]));
    }

    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("域名解析失败：{e}")))?
        .collect();
    if addrs.is_empty() {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "目标主机不允许访问"));
    }
    for addr in &addrs {
        if ssrf_ip_blocked(addr.ip(), allow_loopback) {
            return Err(ApiError::new(StatusCode::FORBIDDEN, "目标主机不允许访问"));
        }
    }
    Ok((host, addrs))
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn file_sha256_hex(path: &Path) -> Result<String, ApiError> {
    let mut f = std::fs::File::open(path)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest.iter() {
        out.push_str(&format!("{b:02x}"));
    }
    Ok(out)
}

fn verify_file_sha256(path: &Path, expected: &str) -> Result<bool, ApiError> {
    let actual = file_sha256_hex(path)?;
    Ok(actual.eq_ignore_ascii_case(expected.trim()))
}

/// Total chunk count for a resumable upload, rejecting sizes beyond `MAX_CHUNKED_UPLOAD_BYTES`.
fn compute_total_chunks(total_size: u64, chunk_size: usize) -> Result<usize, ApiError> {
    if total_size > MAX_CHUNKED_UPLOAD_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "file_too_large",
        ));
    }
    if total_size == 0 {
        return Ok(1);
    }
    let chunk = (chunk_size as u64).max(1);
    Ok(total_size.div_ceil(chunk) as usize)
}

/// Offset + bounds check for a single chunk; rejects overflow and out-of-range chunks.
fn validate_chunk_bounds(
    total_size: u64,
    chunk_size: usize,
    index: usize,
    len: usize,
) -> Result<u64, ApiError> {
    if len > chunk_size {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "chunk_exceeds_bounds",
        ));
    }
    let Some(offset) = (index as u64).checked_mul(chunk_size as u64) else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "chunk_exceeds_bounds",
        ));
    };
    let expected_max = total_size.saturating_sub(offset).min(chunk_size as u64);
    if (len as u64) > expected_max {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "chunk_exceeds_bounds",
        ));
    }
    Ok(offset)
}

/// Remove one `.trash` entry without ever following a symlink (including dangling ones).
fn remove_trash_entry(path: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_symlink() && meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

pub(crate) fn resolve_jailed_path(
    workspace_root: &Path,
    raw_rel: &str,
) -> Result<(PathBuf, String), ApiError> {
    let canonical_root = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    let cleaned = raw_rel.trim().replace('\\', "/");
    let rel_path = Path::new(cleaned.trim_start_matches('/'));

    let mut normalized = PathBuf::new();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "path traversal outside workspace is not allowed",
                ));
            }
        }
    }

    let joined = canonical_root.join(&normalized);

    // Walk every segment with `symlink_metadata` (never `exists()`, which follows links and
    // reports dangling symlinks as absent) so that a dangling or escaping symlink anywhere on
    // the path is rejected before the caller can create/write through it.
    let mut cur = canonical_root.clone();
    for comp in normalized.components() {
        cur.push(comp);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    let canon = cur.canonicalize().map_err(|_| {
                        ApiError::new(
                            StatusCode::FORBIDDEN,
                            "symlink target escapes workspace_root",
                        )
                    })?;
                    if !canon.starts_with(&canonical_root) {
                        return Err(ApiError::new(
                            StatusCode::FORBIDDEN,
                            "symlink target escapes workspace_root",
                        ));
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("invalid path: {e}"),
                ));
            }
        }
    }

    // Double insurance: if the leaf really exists, its canonical form must stay jailed.
    if let Ok(meta) = std::fs::symlink_metadata(&joined) {
        if !meta.file_type().is_symlink() && joined.exists() {
            let canon = joined.canonicalize().map_err(|e| {
                ApiError::new(StatusCode::BAD_REQUEST, format!("invalid path: {e}"))
            })?;
            if !canon.starts_with(&canonical_root) {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "symlink target escapes workspace_root",
                ));
            }
        }
    }

    let rel_str = normalized.to_string_lossy().replace('\\', "/");
    Ok((joined, rel_str))
}

fn is_windows_drive_root(raw: &str) -> bool {
    let trimmed = raw
        .trim()
        .trim_start_matches('/')
        .trim_end_matches(['/', '\\']);
    let bytes = trimmed.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn normalize_remote_path(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') {
        // Preserve Windows drive root like `D:/` as `D:`
        s.pop();
    }
    s
}

fn split_remote_parent_and_name(raw: &str) -> (String, String) {
    let norm = normalize_remote_path(raw);
    match norm.rsplit_once('/') {
        Some((parent, name)) => (parent.to_owned(), name.to_owned()),
        None => (String::new(), norm),
    }
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn copy_dir_recursive_jailed(
    src: &Path,
    dst: &Path,
    count: &mut usize,
    max_entries: usize,
) -> Result<(), ApiError> {
    *count += 1;
    if *count > max_entries {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "file_too_large",
        ));
    }
    let meta = std::fs::symlink_metadata(src)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if meta.file_type().is_symlink() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "cannot copy symlink entries",
        ));
    }
    if meta.is_dir() {
        std::fs::create_dir_all(dst)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let rd = std::fs::read_dir(src)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        for entry in rd {
            let entry = entry
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            copy_dir_recursive_jailed(
                &entry.path(),
                &dst.join(entry.file_name()),
                count,
                max_entries,
            )?;
        }
    } else {
        std::fs::copy(src, dst)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }
    Ok(())
}

pub(crate) fn file_revision(meta: &std::fs::Metadata) -> String {
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{mtime_ns}:{}", meta.len())
}

pub async fn list_files(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Query(query): Query<ListFilesQuery>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let store = wb.store.clone();
    let payload = run_blocking_io(move || {
        let (dir_path, rel_dir) = resolve_jailed_path(&workspace_root, &query.path)?;
        if !dir_path.exists() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "path not found"));
        }
        if !dir_path.is_dir() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "path is not a directory",
            ));
        }

        let needle = query.q.trim().to_ascii_lowercase();
        let mut raw_rows: Vec<(String, String, bool, u64, String, u128, String)> = Vec::new();
        let rd = std::fs::read_dir(&dir_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if matches!(name.as_str(), ".git" | ".trash") {
                continue;
            }
            if !query.show_hidden && matches!(name.as_str(), "node_modules" | "target") {
                continue;
            }
            if !needle.is_empty() && !name.to_ascii_lowercase().contains(&needle) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let is_dir = meta.is_dir();
            let child_rel = if rel_dir.is_empty() {
                name.clone()
            } else {
                format!("{rel_dir}/{name}")
            };
            let mtime_ns = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let modified = meta
                .modified()
                .ok()
                .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339())
                .unwrap_or_default();
            let size = if is_dir { 0 } else { meta.len() };
            let rev = file_revision(&meta);
            raw_rows.push((name, child_rel, is_dir, size, modified, mtime_ns, rev));
        }

        let sort_key = query.sort.trim().to_ascii_lowercase();
        let desc = query.descending;
        raw_rows.sort_by(|a, b| {
            let dir_ord = b.2.cmp(&a.2);
            if dir_ord != std::cmp::Ordering::Equal {
                return dir_ord;
            }
            let cmp = match sort_key.as_str() {
                "size" => a.3.cmp(&b.3),
                "modified" | "mtime" => a.5.cmp(&b.5),
                "kind" | "ext" => {
                    let ext_a = Path::new(&a.0)
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let ext_b = Path::new(&b.0)
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    ext_a.cmp(&ext_b)
                }
                _ => a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()),
            };
            let ordered = if desc { cmp.reverse() } else { cmp };
            ordered.then_with(|| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()))
        });

        let total = raw_rows.len();
        let limit = query.limit.clamp(1, 2000);
        let start = query.offset.min(total);
        let end = (start + limit).min(total);
        let next_offset = if end < total { Some(end) } else { None };
        let page = &raw_rows[start..end];

        let rel_paths: Vec<String> = page.iter().map(|r| r.1.clone()).collect();
        let meta_map = store
            .batch_metadata_for_paths(&rel_paths)
            .unwrap_or_default();
        let lock_map = store.batch_active_locks(&rel_paths).unwrap_or_default();

        let items: Vec<Value> = page
            .iter()
            .map(|(name, child_rel, is_dir, size, modified, _, rev)| {
                let m = meta_map.get(child_rel);
                let l = lock_map.get(child_rel);
                json!({
                    "name": name,
                    "path": child_rel,
                    "kind": if *is_dir { "directory" } else { "file" },
                    "category": file_category(name, *is_dir),
                    "size": size,
                    "modified_at": modified,
                    "revision": rev,
                    "starred": m.map(|r| r.starred).unwrap_or(false),
                    "tags": m.map(|r| r.tags.clone()).unwrap_or_default(),
                    "locked_by": l.map(|r| r.owner.clone()),
                })
            })
            .collect();

        Ok(json!({
            "path": rel_dir,
            "root_path": workspace_root.display().to_string(),
            "total": total,
            "next_offset": next_offset,
            "items": items,
        }))
    })
    .await?;

    Ok(Json(payload))
}

pub async fn preview_file(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Query(query): Query<FilePathQuery>,
) -> Result<axum::response::Response, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let store = wb.store.clone();
    let resp = run_blocking_io(move || {
        let (file_path, rel_path) = resolve_jailed_path(&workspace_root, &query.path)?;
        if !file_path.is_file() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "file not found"));
        }
        store.record_recent(&rel_path, "preview");
        let mime = guess_mime(&file_path);
        let meta = std::fs::metadata(&file_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

        if mime.starts_with("image/") && meta.len() <= 32 * 1024 * 1024 {
            let bytes = std::fs::read(&file_path)
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            return Ok((
                [
                    (header::CONTENT_TYPE, mime.to_owned()),
                    (header::CONTENT_LENGTH, bytes.len().to_string()),
                ],
                bytes,
            )
                .into_response());
        }
        if mime == "application/pdf" {
            return Ok(Json(json!({
                "path": rel_path,
                "kind": "pdf",
                "mime": mime,
                "size": meta.len(),
            }))
            .into_response());
        }
        if mime.starts_with("audio/") {
            return Ok(Json(json!({
                "path": rel_path,
                "kind": "audio",
                "mime": mime,
                "size": meta.len(),
            }))
            .into_response());
        }
        if mime.starts_with("video/") {
            return Ok(Json(json!({
                "path": rel_path,
                "kind": "video",
                "mime": mime,
                "size": meta.len(),
            }))
            .into_response());
        }

        let file = std::fs::File::open(&file_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

        // Bounded read: never load more than MAX_PREVIEW_BYTES + 1 into RAM regardless of file size.
        let mut buf = Vec::with_capacity((meta.len() as usize).min(MAX_PREVIEW_BYTES + 1));
        file.take((MAX_PREVIEW_BYTES + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

        let truncated = buf.len() > MAX_PREVIEW_BYTES || meta.len() > MAX_PREVIEW_BYTES as u64;
        let slice = if buf.len() > MAX_PREVIEW_BYTES {
            &buf[..MAX_PREVIEW_BYTES]
        } else {
            &buf[..]
        };
        let content = decode_preview_utf8(slice, truncated)?;

        Ok(Json(json!({
            "path": rel_path,
            "kind": "text",
            "content": content,
            "revision": file_revision(&meta),
            "size": meta.len(),
            "truncated": truncated,
            "writable": !truncated,
            "max_text_size": MAX_PREVIEW_BYTES,
        }))
        .into_response())
    })
    .await?;

    Ok(resp)
}

pub async fn save_text_file(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Json(body): Json<SaveTextBody>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let store = wb.store.clone();
    let payload = run_blocking_io(move || {
        let (file_path, rel_path) = resolve_jailed_path(&workspace_root, &body.path)?;
        let actor = body.actor.as_deref().unwrap_or("user");
        if let Ok(Some(lock)) = store.check_lock_conflict(&rel_path, actor) {
            return Err(ApiError::new(
                StatusCode::LOCKED,
                format!("file_locked:{}", lock.owner),
            ));
        }
        if let Some(expected) = body
            .expected_revision
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Ok(meta) = std::fs::metadata(&file_path) {
                let current = file_revision(&meta);
                if current != expected {
                    return Err(ApiError::new(
                        StatusCode::CONFLICT,
                        "file_revision_conflict",
                    ));
                }
            }
        }
        if let Ok(meta) = std::fs::metadata(&file_path) {
            let cur_rev = file_revision(&meta);
            let _ = store.capture_snapshot(&file_path, &rel_path, &cur_rev, actor, "保存前快照");
        }
        atomic_write_bytes(&file_path, body.content.as_bytes())?;
        store.record_recent(&rel_path, "edit");
        let meta = std::fs::metadata(&file_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok(json!({
            "ok": true,
            "entry": {
                "path": rel_path,
                "size": meta.len(),
                "revision": file_revision(&meta),
            }
        }))
    })
    .await?;

    Ok(Json(payload))
}

pub async fn upload_file(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Query(query): Query<UploadQuery>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    if body.len() > MAX_UPLOAD_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "file_too_large",
        ));
    }
    let workspace_root = state.workspace_root.clone();
    let store = wb.store.clone();
    let payload = run_blocking_io(move || {
        let clean_name = query.name.trim().replace(['/', '\\', '\0'], "_");
        if clean_name.is_empty() || clean_name == "." || clean_name == ".." {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid file name"));
        }
        let rel = if query.path.trim().is_empty() {
            clean_name
        } else {
            format!("{}/{}", query.path.trim().trim_matches('/'), clean_name)
        };
        let (file_path, rel_path) = resolve_jailed_path(&workspace_root, &rel)?;
        if is_reserved_trash_rel(&rel_path) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "cannot write into .trash",
            ));
        }
        if let Ok(Some(lock)) = store.check_lock_conflict(&rel_path, "user") {
            return Err(ApiError::new(
                StatusCode::LOCKED,
                format!("file_locked:{}", lock.owner),
            ));
        }
        if let Ok(meta) = std::fs::metadata(&file_path) {
            let cur_rev = file_revision(&meta);
            let _ =
                store.capture_snapshot(&file_path, &rel_path, &cur_rev, "upload", "上传覆盖前快照");
        }
        atomic_write_bytes(&file_path, &body)?;
        store.record_recent(&rel_path, "upload");
        let meta = std::fs::metadata(&file_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok(json!({
            "ok": true,
            "entry": {
                "path": rel_path,
                "size": meta.len(),
                "revision": file_revision(&meta),
            }
        }))
    })
    .await?;

    Ok(Json(payload))
}

pub async fn download_file(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    headers: HeaderMap,
    Query(query): Query<FilePathQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let raw_path = query.path;
    let store = wb.store.clone();
    let (file_path, rel_path, mime, size) = run_blocking_io(move || {
        let (file_path, rel_path) = resolve_jailed_path(&workspace_root, &raw_path)?;
        let meta = std::fs::metadata(&file_path)
            .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, "file not found"))?;
        if !meta.is_file() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "file not found"));
        }
        let mime = guess_mime(&file_path);
        Ok((file_path, rel_path, mime, meta.len()))
    })
    .await?;

    let range_hdr = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    if range_hdr.is_none() {
        store.record_recent(&rel_path, "open");
    }
    serve_file_with_range(&file_path, mime, size, range_hdr).await
}

#[derive(Debug, Deserialize)]
pub struct TrashFileBody {
    pub path: String,
    #[serde(default)]
    pub expected_revision: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MkdirBody {
    pub path: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateFileBody {
    pub path: String,
    #[serde(default)]
    pub content: String,
}

#[derive(Debug, Deserialize)]
pub struct MoveFileBody {
    pub from: String,
    pub to: String,
}

pub async fn mkdir_file(
    State(state): State<AppState>,
    Json(body): Json<MkdirBody>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let payload = run_blocking_io(move || {
        let (target_path, rel_path) = resolve_jailed_path(&workspace_root, &body.path)?;
        if rel_path.is_empty() || rel_path == ".trash" || rel_path.starts_with(".trash/") {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, "file_managed_path"));
        }
        if target_path.exists() {
            return Err(ApiError::new(StatusCode::CONFLICT, "already_exists"));
        }
        std::fs::create_dir_all(&target_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let meta = std::fs::metadata(&target_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let name = target_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_owned();
        Ok(json!({
            "ok": true,
            "entry": {
                "name": name,
                "path": rel_path,
                "kind": "directory",
                "size": 0,
                "revision": file_revision(&meta),
            }
        }))
    })
    .await?;

    Ok(Json(payload))
}

pub async fn create_file(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Json(body): Json<CreateFileBody>,
) -> Result<Json<Value>, ApiError> {
    if body.content.len() > MAX_UPLOAD_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "file_too_large",
        ));
    }
    let workspace_root = state.workspace_root.clone();
    let store = wb.store.clone();
    let payload = run_blocking_io(move || {
        let (file_path, rel_path) = resolve_jailed_path(&workspace_root, &body.path)?;
        if rel_path.is_empty() || rel_path == ".trash" || rel_path.starts_with(".trash/") {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, "file_managed_path"));
        }
        if file_path.exists() {
            return Err(ApiError::new(StatusCode::CONFLICT, "already_exists"));
        }
        atomic_write_bytes(&file_path, body.content.as_bytes())?;
        store.record_recent(&rel_path, "create");
        let meta = std::fs::metadata(&file_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let name = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_owned();
        Ok(json!({
            "ok": true,
            "entry": {
                "name": name,
                "path": rel_path,
                "kind": "file",
                "size": meta.len(),
                "revision": file_revision(&meta),
            }
        }))
    })
    .await?;

    Ok(Json(payload))
}

pub async fn rename_file(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Json(body): Json<MoveFileBody>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let store = wb.store.clone();
    let payload = run_blocking_io(move || {
        let (src_path, src_rel) = resolve_jailed_path(&workspace_root, &body.from)?;
        let (dst_path, dst_rel) = resolve_jailed_path(&workspace_root, &body.to)?;
        if src_rel.is_empty()
            || dst_rel.is_empty()
            || src_rel == ".trash"
            || src_rel.starts_with(".trash/")
            || dst_rel == ".trash"
            || dst_rel.starts_with(".trash/")
        {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, "file_managed_path"));
        }
        if !src_path.exists() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "file_not_found"));
        }
        if src_rel == dst_rel {
            let meta = std::fs::metadata(&src_path)
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            let name = src_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_owned();
            return Ok(json!({
                "ok": true,
                "from": src_rel,
                "to": dst_rel,
                "entry": {
                    "name": name,
                    "path": dst_rel,
                    "kind": if meta.is_dir() { "directory" } else { "file" },
                    "size": if meta.is_dir() { 0 } else { meta.len() },
                    "revision": file_revision(&meta),
                }
            }));
        }
        if src_path.is_dir() && (dst_rel == src_rel || dst_rel.starts_with(&format!("{src_rel}/")))
        {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid_move"));
        }
        if dst_path.exists() {
            return Err(ApiError::new(StatusCode::CONFLICT, "already_exists"));
        }
        if let Some(parent) = dst_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        }
        std::fs::rename(&src_path, &dst_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        store.rename_path_refs(&src_rel, &dst_rel);
        let meta = std::fs::metadata(&dst_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let name = dst_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_owned();
        Ok(json!({
            "ok": true,
            "from": src_rel,
            "to": dst_rel,
            "entry": {
                "name": name,
                "path": dst_rel,
                "kind": if meta.is_dir() { "directory" } else { "file" },
                "size": if meta.is_dir() { 0 } else { meta.len() },
                "revision": file_revision(&meta),
            }
        }))
    })
    .await?;

    Ok(Json(payload))
}

pub async fn copy_file(
    State(state): State<AppState>,
    Json(body): Json<MoveFileBody>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let payload = run_blocking_io(move || {
        let (src_path, src_rel) = resolve_jailed_path(&workspace_root, &body.from)?;
        let (dst_path, dst_rel) = resolve_jailed_path(&workspace_root, &body.to)?;
        if src_rel.is_empty()
            || dst_rel.is_empty()
            || src_rel == ".trash"
            || src_rel.starts_with(".trash/")
            || dst_rel == ".trash"
            || dst_rel.starts_with(".trash/")
        {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, "file_managed_path"));
        }
        if !src_path.exists() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "file_not_found"));
        }
        if dst_path.exists() {
            return Err(ApiError::new(StatusCode::CONFLICT, "already_exists"));
        }
        if src_path.is_dir() && (dst_rel == src_rel || dst_rel.starts_with(&format!("{src_rel}/")))
        {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid_move"));
        }
        if let Some(parent) = dst_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        }
        let mut count = 0usize;
        copy_dir_recursive_jailed(&src_path, &dst_path, &mut count, 5_000)?;
        let meta = std::fs::metadata(&dst_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let name = dst_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_owned();
        Ok(json!({
            "ok": true,
            "from": src_rel,
            "to": dst_rel,
            "entry": {
                "name": name,
                "path": dst_rel,
                "kind": if meta.is_dir() { "directory" } else { "file" },
                "size": if meta.is_dir() { 0 } else { meta.len() },
                "revision": file_revision(&meta),
            }
        }))
    })
    .await?;

    Ok(Json(payload))
}

/// Safely move a workspace file or directory into `<workspace_root>/.trash/` (never permanently
/// deleting), checking optimistic concurrency `expected_revision` when supplied.
pub async fn trash_file(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Json(body): Json<TrashFileBody>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let store = wb.store.clone();
    let payload = run_blocking_io(move || {
        let (target_path, rel_path) = resolve_jailed_path(&workspace_root, &body.path)?;
        if rel_path.is_empty() || rel_path == ".trash" || rel_path.starts_with(".trash/") {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "cannot trash workspace root or .trash directory",
            ));
        }
        if !target_path.exists() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "file not found"));
        }
        let meta = std::fs::metadata(&target_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if let Some(expected) = body
            .expected_revision
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let current = file_revision(&meta);
            if current != expected {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "file_revision_conflict",
                ));
            }
        }

        let canonical_root = workspace_root
            .canonicalize()
            .unwrap_or_else(|_| workspace_root.clone());
        let trash_dir = canonical_root.join(".trash");
        std::fs::create_dir_all(&trash_dir)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

        let base_name = target_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("item");
        let stamp = Utc::now().timestamp_millis();
        let short_id = &Uuid::new_v4().simple().to_string()[..8];
        let dest_name = format!("{stamp}-{short_id}-{base_name}");
        let dest_path = trash_dir.join(&dest_name);
        std::fs::rename(&target_path, &dest_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

        let kind = if meta.is_dir() { "directory" } else { "file" };
        let size = if meta.is_dir() { 0 } else { meta.len() };
        store.record_trash(&dest_name, &rel_path, kind, size);

        Ok(json!({
            "ok": true,
            "path": rel_path,
            "trashed_to": format!(".trash/{dest_name}"),
        }))
    })
    .await?;

    Ok(Json(payload))
}

/// Hydrate uploaded workspace image files (referenced by relative path) into native multimodal
/// `ImageAttachment`s, strictly jailed inside `workspace_root` with size and MIME guardrails.
pub fn load_workspace_images(workspace_root: &Path, paths: &[String]) -> Vec<ImageAttachment> {
    let mut out = Vec::new();
    for raw in paths.iter().take(MAX_CHAT_IMAGES_PER_TURN) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok((file_path, _)) = resolve_jailed_path(workspace_root, trimmed) else {
            continue;
        };
        let Ok(meta) = std::fs::metadata(&file_path) else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() as usize > MAX_CHAT_IMAGE_BYTES {
            continue;
        }
        let mime = guess_mime(&file_path);
        if !matches!(
            mime,
            "image/png" | "image/jpeg" | "image/webp" | "image/gif"
        ) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&file_path) else {
            continue;
        };
        let data_base64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        out.push(ImageAttachment {
            mime_type: mime.to_owned(),
            data_base64,
        });
    }
    out
}

fn map_remote_fs_err(err: String) -> ApiError {
    if crate::moralink::is_cli_missing_error(&err) {
        return ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            crate::moralink::MORALINK_CLI_MISSING_MSG,
        );
    }
    let lower = err.to_ascii_lowercase();
    if lower.contains("file_revision_conflict") {
        return ApiError::new(StatusCode::CONFLICT, "file_revision_conflict");
    }
    if lower.contains("already_exists") || lower.contains("file exists") {
        return ApiError::new(StatusCode::CONFLICT, "already_exists");
    }
    if lower.contains("invalid_move") {
        return ApiError::new(StatusCode::BAD_REQUEST, "invalid_move");
    }
    if lower.contains("cannot_delete_root") || lower.contains("cannot_rename_root") {
        return ApiError::new(StatusCode::BAD_REQUEST, "file_managed_path");
    }
    if lower.contains("write_forbidden") || lower.contains("read-only") {
        return ApiError::new(StatusCode::FORBIDDEN, "write_forbidden");
    }
    if lower.contains("sensitive_path_blocked") {
        return ApiError::new(StatusCode::FORBIDDEN, "file_managed_path");
    }
    if lower.contains("path_escapes_workspace") || lower.contains("path_not_relative") {
        return ApiError::new(StatusCode::BAD_REQUEST, "path_not_relative");
    }
    if lower.contains("file_not_found") || lower.contains("not_a_file") {
        return ApiError::new(StatusCode::NOT_FOUND, "file_not_found");
    }
    if lower.contains("file_too_large") || lower.contains("text_too_large") {
        return ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "preview_too_large");
    }
    if lower.contains("offline") || lower.contains("不在线") || lower.contains("disconnected") {
        return ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "client_offline");
    }
    if lower.contains("not found") || lower.contains("not_found") {
        return ApiError::new(StatusCode::NOT_FOUND, "client_not_found");
    }
    if lower.contains("unknown action") || lower.contains("command_unknown") {
        return ApiError::new(StatusCode::NOT_IMPLEMENTED, "client_needs_update");
    }
    ApiError::new(
        StatusCode::BAD_GATEWAY,
        format!("client_command_failed: {err}"),
    )
}

pub async fn list_client_files(
    State(state): State<AppState>,
    Extension(moralink): Extension<MoraLinkBridge>,
    AxumPath(client_id): AxumPath<String>,
    Query(query): Query<ListFilesQuery>,
) -> Result<Json<Value>, ApiError> {
    if let Some(asset_id) = parse_moralink_asset_id(&client_id) {
        let res = moralink
            .invoke_action(
                asset_id,
                "fs.list",
                json!({
                    "path": query.path,
                    "q": query.q,
                    "limit": query.limit.clamp(1, 2000),
                    "offset": query.offset,
                }),
                false,
                Duration::from_secs(20),
            )
            .await
            .map_err(map_remote_fs_err)?;
        return Ok(Json(res));
    }

    if !state.devices.device_has_hands(&client_id) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "client_offline",
        ));
    }
    let rel_path = if query.path.trim().is_empty() {
        ".".to_owned()
    } else {
        query.path.trim().to_owned()
    };
    let raw = state
        .devices
        .call_command(
            &client_id,
            "fs.list",
            json!({ "path": rel_path }),
            Duration::from_secs(20),
        )
        .await
        .map_err(map_remote_fs_err)?;
    let trimmed_q = query.path.trim().replace('\\', "/");
    let prefix = if trimmed_q == "/" {
        "/".to_owned()
    } else {
        trimmed_q.trim_end_matches('/').to_owned()
    };
    let q_low = query.q.trim().to_ascii_lowercase();
    let entries = raw
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut items: Vec<Value> = entries
        .into_iter()
        .filter_map(|e| {
            let name = e.get("name")?.as_str()?.to_owned();
            if !q_low.is_empty() && !name.to_ascii_lowercase().contains(&q_low) {
                return None;
            }
            let kind = match e.get("kind").and_then(Value::as_str).unwrap_or("file") {
                "dir" | "directory" => "directory",
                _ => "file",
            };
            let size = e.get("size").and_then(Value::as_u64).unwrap_or(0);
            let child_path = if prefix.is_empty() {
                name.clone()
            } else if prefix == "/" {
                format!("/{name}")
            } else {
                format!("{prefix}/{name}")
            };
            Some(json!({
                "name": name,
                "path": child_path,
                "kind": kind,
                "size": size,
                "modified_at": "",
                "revision": format!("0:{size}"),
            }))
        })
        .collect();
    let total = items.len();
    items.truncate(query.limit.clamp(1, 2000));
    Ok(Json(json!({
        "path": prefix,
        "root_path": state.devices.device_workspace(&client_id).unwrap_or_default(),
        "items": items,
        "total": total,
        "next_offset": Value::Null,
    })))
}

pub async fn preview_client_file(
    State(state): State<AppState>,
    Extension(moralink): Extension<MoraLinkBridge>,
    AxumPath(client_id): AxumPath<String>,
    Query(query): Query<FilePathQuery>,
) -> Result<axum::response::Response, ApiError> {
    if let Some(asset_id) = parse_moralink_asset_id(&client_id) {
        let res = moralink
            .invoke_action(
                asset_id,
                "fs.read",
                json!({ "path": query.path, "max_bytes": MAX_PREVIEW_BYTES }),
                false,
                Duration::from_secs(25),
            )
            .await
            .map_err(map_remote_fs_err)?;
        let kind = res.get("kind").and_then(Value::as_str).unwrap_or("text");
        if kind == "image" {
            let (bytes, mime, _) = moralink
                .read_file_bytes(asset_id, &query.path)
                .await
                .map_err(map_remote_fs_err)?;
            return Ok((
                [
                    (header::CONTENT_TYPE, mime),
                    (header::CONTENT_LENGTH, bytes.len().to_string()),
                ],
                bytes,
            )
                .into_response());
        }
        return Ok(Json(res).into_response());
    }

    if !state.devices.device_has_hands(&client_id) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "client_offline",
        ));
    }
    let mime = guess_mime(Path::new(&query.path));
    if mime.starts_with("image/") {
        let raw = state
            .devices
            .call_command(
                &client_id,
                "fs.read_bytes",
                json!({ "path": query.path }),
                Duration::from_secs(25),
            )
            .await
            .map_err(map_remote_fs_err)?;
        let b64 = raw
            .get("content_base64")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::new(StatusCode::BAD_GATEWAY, "client_needs_update"))?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|_| ApiError::new(StatusCode::BAD_GATEWAY, "client_command_failed"))?;
        return Ok((
            [
                (header::CONTENT_TYPE, mime.to_owned()),
                (header::CONTENT_LENGTH, bytes.len().to_string()),
            ],
            bytes,
        )
            .into_response());
    }
    let raw = state
        .devices
        .call_command(
            &client_id,
            "fs.read",
            json!({ "path": query.path }),
            Duration::from_secs(25),
        )
        .await
        .map_err(map_remote_fs_err)?;
    let content = raw
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let size = content.len();
    Ok(Json(json!({
        "path": query.path,
        "kind": "text",
        "content": content,
        "revision": format!("ws:{size}"),
        "size": size,
        "truncated": false,
        "writable": true,
        "max_text_size": MAX_PREVIEW_BYTES,
    }))
    .into_response())
}

pub async fn save_client_text_file(
    State(state): State<AppState>,
    Extension(moralink): Extension<MoraLinkBridge>,
    AxumPath(client_id): AxumPath<String>,
    Json(body): Json<SaveTextBody>,
) -> Result<Json<Value>, ApiError> {
    if let Some(asset_id) = parse_moralink_asset_id(&client_id) {
        let mut params = json!({
            "path": body.path,
            "content": body.content,
        });
        if let Some(rev) = body
            .expected_revision
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            params["expected_revision"] = json!(rev);
        }
        let res = moralink
            .invoke_action(asset_id, "fs.write", params, false, Duration::from_secs(25))
            .await
            .map_err(map_remote_fs_err)?;
        return Ok(Json(json!({
            "ok": true,
            "entry": {
                "path": res.get("path").and_then(Value::as_str).unwrap_or(&body.path),
                "size": res.get("size").and_then(Value::as_u64).unwrap_or(body.content.len() as u64),
                "revision": res.get("revision").and_then(Value::as_str).unwrap_or(""),
            }
        })));
    }

    if !state.devices.device_has_hands(&client_id) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "client_offline",
        ));
    }
    let raw = state
        .devices
        .call_command(
            &client_id,
            "fs.write",
            json!({ "path": body.path, "content": body.content }),
            Duration::from_secs(25),
        )
        .await
        .map_err(map_remote_fs_err)?;
    let bytes = raw
        .get("bytes")
        .and_then(Value::as_u64)
        .unwrap_or(body.content.len() as u64);
    Ok(Json(json!({
        "ok": true,
        "entry": {
            "path": body.path,
            "size": bytes,
            "revision": format!("ws:{bytes}"),
        }
    })))
}

pub async fn download_client_file(
    State(state): State<AppState>,
    Extension(moralink): Extension<MoraLinkBridge>,
    AxumPath(client_id): AxumPath<String>,
    Query(query): Query<FilePathQuery>,
) -> Result<impl IntoResponse, ApiError> {
    if let Some(asset_id) = parse_moralink_asset_id(&client_id) {
        let (bytes, mime, _) = moralink
            .read_file_bytes(asset_id, &query.path)
            .await
            .map_err(map_remote_fs_err)?;
        return Ok((
            [
                (header::CONTENT_TYPE, mime),
                (header::CONTENT_LENGTH, bytes.len().to_string()),
            ],
            bytes,
        ));
    }

    if !state.devices.device_has_hands(&client_id) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "client_offline",
        ));
    }
    let raw = state
        .devices
        .call_command(
            &client_id,
            "fs.read_bytes",
            json!({ "path": query.path }),
            Duration::from_secs(30),
        )
        .await
        .map_err(map_remote_fs_err)?;
    let b64 = raw
        .get("content_base64")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new(StatusCode::BAD_GATEWAY, "client_needs_update"))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|_| ApiError::new(StatusCode::BAD_GATEWAY, "client_command_failed"))?;
    let mime = guess_mime(Path::new(&query.path)).to_owned();
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CONTENT_LENGTH, bytes.len().to_string()),
        ],
        bytes,
    ))
}

pub async fn upload_client_file(
    State(state): State<AppState>,
    Extension(moralink): Extension<MoraLinkBridge>,
    AxumPath(client_id): AxumPath<String>,
    Query(query): Query<UploadQuery>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    if body.len() > MAX_UPLOAD_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "file_too_large",
        ));
    }
    let clean_name = query.name.trim().replace(['/', '\\', '\0'], "_");
    if clean_name.is_empty() || clean_name == "." || clean_name == ".." {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid file name"));
    }
    let trimmed_dir = query.path.trim();
    let rel = if trimmed_dir.is_empty() {
        clean_name
    } else if trimmed_dir == "/" {
        format!("/{clean_name}")
    } else {
        format!("{}/{clean_name}", trimmed_dir.trim_end_matches(['/', '\\']))
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(&body);

    if let Some(asset_id) = parse_moralink_asset_id(&client_id) {
        let ml_rel = rel.trim_start_matches('/').to_owned();
        let res = moralink
            .invoke_action(
                asset_id,
                "fs.write",
                json!({
                    "path": ml_rel,
                    "content_base64": b64,
                }),
                false,
                Duration::from_secs(30),
            )
            .await
            .map_err(map_remote_fs_err)?;
        return Ok(Json(json!({
            "ok": true,
            "entry": {
                "path": res.get("path").and_then(Value::as_str).unwrap_or(&ml_rel),
                "size": res.get("size").and_then(Value::as_u64).unwrap_or(body.len() as u64),
                "revision": res.get("revision").and_then(Value::as_str).unwrap_or(""),
            }
        })));
    }

    if !state.devices.device_has_hands(&client_id) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "client_offline",
        ));
    }
    let res = state
        .devices
        .call_command(
            &client_id,
            "fs.write",
            json!({
                "path": rel,
                "content_base64": b64,
            }),
            Duration::from_secs(30),
        )
        .await
        .map_err(map_remote_fs_err)?;
    let size = res
        .get("bytes")
        .and_then(Value::as_u64)
        .unwrap_or(body.len() as u64);
    Ok(Json(json!({
        "ok": true,
        "path": res.get("path").and_then(Value::as_str).unwrap_or(&rel),
        "size": size,
        "entry": {
            "path": res.get("path").and_then(Value::as_str).unwrap_or(&rel),
            "size": size,
            "revision": format!("ws:{size}"),
        }
    })))
}

pub async fn trash_client_file(
    State(state): State<AppState>,
    Extension(moralink): Extension<MoraLinkBridge>,
    AxumPath(client_id): AxumPath<String>,
    Json(body): Json<TrashFileBody>,
) -> Result<Json<Value>, ApiError> {
    let target = normalize_remote_path(&body.path);
    if target.is_empty() || target == "/" || is_windows_drive_root(&target) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "file_managed_path"));
    }
    if let Some(asset_id) = parse_moralink_asset_id(&client_id) {
        let mut params = json!({ "path": target });
        if let Some(rev) = body
            .expected_revision
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            params["expected_revision"] = json!(rev);
        }
        let res = moralink
            .invoke_action(
                asset_id,
                "fs.delete",
                params,
                false,
                Duration::from_secs(20),
            )
            .await
            .map_err(map_remote_fs_err)?;
        return Ok(Json(res));
    }

    if !state.devices.device_has_hands(&client_id) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "client_offline",
        ));
    }
    let res = state
        .devices
        .call_command(
            &client_id,
            "fs.delete",
            json!({ "path": target }),
            Duration::from_secs(20),
        )
        .await
        .map_err(map_remote_fs_err)?;
    Ok(Json(res))
}

async fn check_remote_sibling_exists(
    state: &AppState,
    moralink: &MoraLinkBridge,
    client_id: &str,
    target_path: &str,
) -> Result<bool, ApiError> {
    let (parent, name) = split_remote_parent_and_name(target_path);
    if name.is_empty() {
        return Ok(false);
    }
    if let Some(asset_id) = parse_moralink_asset_id(client_id) {
        let Ok(res) = moralink
            .invoke_action(
                asset_id,
                "fs.list",
                json!({ "path": parent, "q": name, "limit": 200, "offset": 0 }),
                false,
                Duration::from_secs(15),
            )
            .await
        else {
            return Ok(false);
        };
        let found = res
            .get("items")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item.get("name").and_then(Value::as_str) == Some(name.as_str()))
            });
        return Ok(found);
    }

    let list_parent = if parent.is_empty() {
        ".".to_owned()
    } else {
        parent
    };
    let Ok(raw) = state
        .devices
        .call_command(
            client_id,
            "fs.list",
            json!({ "path": list_parent }),
            Duration::from_secs(15),
        )
        .await
    else {
        return Ok(false);
    };
    let found = raw
        .get("entries")
        .and_then(Value::as_array)
        .is_some_and(|entries| {
            entries.iter().any(|entry| {
                entry
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n == name)
            })
        });
    Ok(found)
}

fn is_unknown_remote_cmd(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("command_unknown") || lower.contains("unknown action")
}

fn build_shell_mv_or_cp_cmd(op: &str, from: &str, to: &str, skip_exists_check: bool) -> String {
    let q_from = sh_quote(from);
    let q_to = sh_quote(to);
    let exists_guard = if skip_exists_check {
        String::new()
    } else {
        format!("if [ -e {q_to} ]; then echo __ASTMORA_EXISTS__; exit 17; fi; ")
    };
    format!(
        "{exists_guard}parent=$(dirname -- {q_to}); if [ -n \"$parent\" ] && [ \"$parent\" != \".\" ]; then mkdir -p -- \"$parent\"; fi && {op} -- {q_from} {q_to}"
    )
}

fn parse_tool_shell_result(raw: &Value) -> Result<(), ApiError> {
    let text = raw.get("text").and_then(Value::as_str).unwrap_or("");
    if text.contains("__ASTMORA_EXISTS__") {
        return Err(ApiError::new(StatusCode::CONFLICT, "already_exists"));
    }
    if text.starts_with("exit: 0\n") || text == "exit: 0" {
        return Ok(());
    }
    Err(map_remote_fs_err(text.to_owned()))
}

fn parse_moralink_shell_result(raw: &Value) -> Result<(), ApiError> {
    let stdout = raw.get("stdout").and_then(Value::as_str).unwrap_or("");
    let stderr = raw.get("stderr").and_then(Value::as_str).unwrap_or("");
    let exit_code = raw.get("exit_code").and_then(Value::as_i64).unwrap_or(-1);
    if stdout.contains("__ASTMORA_EXISTS__") || exit_code == 17 {
        return Err(ApiError::new(StatusCode::CONFLICT, "already_exists"));
    }
    if exit_code == 0 {
        return Ok(());
    }
    let detail = if !stderr.trim().is_empty() {
        stderr.trim().to_owned()
    } else if !stdout.trim().is_empty() {
        stdout.trim().to_owned()
    } else {
        format!("shell exit code {exit_code}")
    };
    Err(map_remote_fs_err(detail))
}

pub async fn mkdir_client_file(
    State(state): State<AppState>,
    Extension(moralink): Extension<MoraLinkBridge>,
    AxumPath(client_id): AxumPath<String>,
    Json(body): Json<MkdirBody>,
) -> Result<Json<Value>, ApiError> {
    let target = normalize_remote_path(&body.path);
    if target.is_empty() || target == "/" || is_windows_drive_root(&target) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "file_managed_path"));
    }
    if let Some(asset_id) = parse_moralink_asset_id(&client_id) {
        if check_remote_sibling_exists(&state, &moralink, &client_id, &target).await? {
            return Err(ApiError::new(StatusCode::CONFLICT, "already_exists"));
        }
        let res = moralink
            .invoke_action(
                asset_id,
                "fs.mkdir",
                json!({ "path": target }),
                false,
                Duration::from_secs(20),
            )
            .await
            .map_err(map_remote_fs_err)?;
        return Ok(Json(json!({
            "ok": true,
            "path": res.get("path").and_then(Value::as_str).unwrap_or(&target),
        })));
    }

    if !state.devices.device_has_hands(&client_id) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "client_offline",
        ));
    }
    if check_remote_sibling_exists(&state, &moralink, &client_id, &target).await? {
        return Err(ApiError::new(StatusCode::CONFLICT, "already_exists"));
    }
    match state
        .devices
        .call_command(
            &client_id,
            "fs.mkdir",
            json!({ "path": target }),
            Duration::from_secs(20),
        )
        .await
    {
        Ok(res) => Ok(Json(res)),
        Err(err) if is_unknown_remote_cmd(&err) => {
            // Backwards-compatible fallback for older astmora-node binaries:
            // `fs.write` creates all parent directories automatically, then `fs.delete`
            // removes the transient marker file, leaving the empty directory on any OS.
            let marker = format!(
                "{}/.astmora-mkdir-{}",
                target.trim_end_matches('/'),
                &Uuid::new_v4().simple().to_string()[..8]
            );
            state
                .devices
                .call_command(
                    &client_id,
                    "fs.write",
                    json!({ "path": marker, "content": "" }),
                    Duration::from_secs(20),
                )
                .await
                .map_err(map_remote_fs_err)?;
            let _ = state
                .devices
                .call_command(
                    &client_id,
                    "fs.delete",
                    json!({ "path": marker }),
                    Duration::from_secs(20),
                )
                .await;
            Ok(Json(
                json!({ "ok": true, "path": target, "kind": "directory" }),
            ))
        }
        Err(err) => Err(map_remote_fs_err(err)),
    }
}

pub async fn create_client_file(
    State(state): State<AppState>,
    Extension(moralink): Extension<MoraLinkBridge>,
    AxumPath(client_id): AxumPath<String>,
    Json(body): Json<CreateFileBody>,
) -> Result<Json<Value>, ApiError> {
    if body.content.len() > MAX_UPLOAD_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "file_too_large",
        ));
    }
    let target = normalize_remote_path(&body.path);
    if target.is_empty() || target == "/" || is_windows_drive_root(&target) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "file_managed_path"));
    }
    if let Some(asset_id) = parse_moralink_asset_id(&client_id) {
        if check_remote_sibling_exists(&state, &moralink, &client_id, &target).await? {
            return Err(ApiError::new(StatusCode::CONFLICT, "already_exists"));
        }
        let res = moralink
            .invoke_action(
                asset_id,
                "fs.write",
                json!({ "path": target, "content": body.content }),
                false,
                Duration::from_secs(25),
            )
            .await
            .map_err(map_remote_fs_err)?;
        return Ok(Json(json!({
            "ok": true,
            "entry": {
                "path": res.get("path").and_then(Value::as_str).unwrap_or(&target),
                "size": res.get("size").and_then(Value::as_u64).unwrap_or(body.content.len() as u64),
                "revision": res.get("revision").and_then(Value::as_str).unwrap_or(""),
            }
        })));
    }

    if !state.devices.device_has_hands(&client_id) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "client_offline",
        ));
    }
    if check_remote_sibling_exists(&state, &moralink, &client_id, &target).await? {
        return Err(ApiError::new(StatusCode::CONFLICT, "already_exists"));
    }
    let raw = state
        .devices
        .call_command(
            &client_id,
            "fs.write",
            json!({ "path": target, "content": body.content }),
            Duration::from_secs(25),
        )
        .await
        .map_err(map_remote_fs_err)?;
    let bytes = raw
        .get("bytes")
        .and_then(Value::as_u64)
        .unwrap_or(body.content.len() as u64);
    Ok(Json(json!({
        "ok": true,
        "entry": {
            "path": target,
            "size": bytes,
            "revision": format!("ws:{bytes}"),
        }
    })))
}

pub async fn rename_client_file(
    State(state): State<AppState>,
    Extension(moralink): Extension<MoraLinkBridge>,
    AxumPath(client_id): AxumPath<String>,
    Json(body): Json<MoveFileBody>,
) -> Result<Json<Value>, ApiError> {
    let from = normalize_remote_path(&body.from);
    let to = normalize_remote_path(&body.to);
    if from.is_empty()
        || to.is_empty()
        || from == "/"
        || to == "/"
        || is_windows_drive_root(&from)
        || is_windows_drive_root(&to)
    {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "file_managed_path"));
    }
    if from == to {
        return Ok(Json(json!({ "ok": true, "from": from, "to": to })));
    }
    if to.starts_with(&format!("{from}/")) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid_move"));
    }

    if let Some(asset_id) = parse_moralink_asset_id(&client_id) {
        match moralink
            .invoke_action(
                asset_id,
                "fs.rename",
                json!({ "from": from, "to": to }),
                false,
                Duration::from_secs(25),
            )
            .await
        {
            Ok(res) => return Ok(Json(res)),
            Err(err) if is_unknown_remote_cmd(&err) => {
                let cmd = build_shell_mv_or_cp_cmd("mv", &from, &to, false);
                let res = moralink
                    .invoke_action(
                        asset_id,
                        "sys.shell",
                        json!({ "command": cmd, "timeout_secs": 25 }),
                        false,
                        Duration::from_secs(30),
                    )
                    .await
                    .map_err(map_remote_fs_err)?;
                parse_moralink_shell_result(&res)?;
                return Ok(Json(json!({ "ok": true, "from": from, "to": to })));
            }
            Err(err) => return Err(map_remote_fs_err(err)),
        }
    }

    if !state.devices.device_has_hands(&client_id) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "client_offline",
        ));
    }
    match state
        .devices
        .call_command(
            &client_id,
            "fs.rename",
            json!({ "from": from, "to": to }),
            Duration::from_secs(25),
        )
        .await
    {
        Ok(res) => Ok(Json(res)),
        Err(err) if is_unknown_remote_cmd(&err) => {
            let case_only = from.eq_ignore_ascii_case(&to);
            let cmd = build_shell_mv_or_cp_cmd("mv", &from, &to, case_only);
            let shell_res = state
                .devices
                .call_command(
                    &client_id,
                    "tool.exec",
                    json!({
                        "name": "bash",
                        "arguments": { "command": cmd, "timeout_seconds": 25 }
                    }),
                    Duration::from_secs(30),
                )
                .await;
            if let Ok(raw) = shell_res {
                parse_tool_shell_result(&raw)?;
                return Ok(Json(json!({ "ok": true, "from": from, "to": to })));
            }
            // Secondary fallback when bash is unavailable on Windows: single-file read+write+delete.
            if !case_only && check_remote_sibling_exists(&state, &moralink, &client_id, &to).await?
            {
                return Err(ApiError::new(StatusCode::CONFLICT, "already_exists"));
            }
            let read_raw = state
                .devices
                .call_command(
                    &client_id,
                    "fs.read_bytes",
                    json!({ "path": from }),
                    Duration::from_secs(30),
                )
                .await
                .map_err(|_| ApiError::new(StatusCode::NOT_IMPLEMENTED, "client_needs_update"))?;
            let b64 = read_raw
                .get("content_base64")
                .and_then(Value::as_str)
                .ok_or_else(|| ApiError::new(StatusCode::NOT_IMPLEMENTED, "client_needs_update"))?;
            state
                .devices
                .call_command(
                    &client_id,
                    "fs.write",
                    json!({ "path": to, "content_base64": b64 }),
                    Duration::from_secs(30),
                )
                .await
                .map_err(map_remote_fs_err)?;
            state
                .devices
                .call_command(
                    &client_id,
                    "fs.delete",
                    json!({ "path": from }),
                    Duration::from_secs(20),
                )
                .await
                .map_err(map_remote_fs_err)?;
            Ok(Json(json!({ "ok": true, "from": from, "to": to })))
        }
        Err(err) => Err(map_remote_fs_err(err)),
    }
}

pub async fn copy_client_file(
    State(state): State<AppState>,
    Extension(moralink): Extension<MoraLinkBridge>,
    AxumPath(client_id): AxumPath<String>,
    Json(body): Json<MoveFileBody>,
) -> Result<Json<Value>, ApiError> {
    let from = normalize_remote_path(&body.from);
    let to = normalize_remote_path(&body.to);
    if from.is_empty()
        || to.is_empty()
        || from == "/"
        || to == "/"
        || is_windows_drive_root(&from)
        || is_windows_drive_root(&to)
    {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "file_managed_path"));
    }
    if from == to || to.starts_with(&format!("{from}/")) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid_move"));
    }

    if let Some(asset_id) = parse_moralink_asset_id(&client_id) {
        match moralink
            .invoke_action(
                asset_id,
                "fs.copy",
                json!({ "from": from, "to": to }),
                false,
                Duration::from_secs(30),
            )
            .await
        {
            Ok(res) => return Ok(Json(res)),
            Err(err) if is_unknown_remote_cmd(&err) => {
                let cmd = build_shell_mv_or_cp_cmd("cp -R", &from, &to, false);
                let res = moralink
                    .invoke_action(
                        asset_id,
                        "sys.shell",
                        json!({ "command": cmd, "timeout_secs": 30 }),
                        false,
                        Duration::from_secs(35),
                    )
                    .await
                    .map_err(map_remote_fs_err)?;
                parse_moralink_shell_result(&res)?;
                return Ok(Json(json!({ "ok": true, "from": from, "to": to })));
            }
            Err(err) => return Err(map_remote_fs_err(err)),
        }
    }

    if !state.devices.device_has_hands(&client_id) {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "client_offline",
        ));
    }
    match state
        .devices
        .call_command(
            &client_id,
            "fs.copy",
            json!({ "from": from, "to": to }),
            Duration::from_secs(30),
        )
        .await
    {
        Ok(res) => Ok(Json(res)),
        Err(err) if is_unknown_remote_cmd(&err) => {
            let cmd = build_shell_mv_or_cp_cmd("cp -R", &from, &to, false);
            let shell_res = state
                .devices
                .call_command(
                    &client_id,
                    "tool.exec",
                    json!({
                        "name": "bash",
                        "arguments": { "command": cmd, "timeout_seconds": 30 }
                    }),
                    Duration::from_secs(35),
                )
                .await;
            if let Ok(raw) = shell_res {
                parse_tool_shell_result(&raw)?;
                return Ok(Json(json!({ "ok": true, "from": from, "to": to })));
            }
            if check_remote_sibling_exists(&state, &moralink, &client_id, &to).await? {
                return Err(ApiError::new(StatusCode::CONFLICT, "already_exists"));
            }
            let read_raw = state
                .devices
                .call_command(
                    &client_id,
                    "fs.read_bytes",
                    json!({ "path": from }),
                    Duration::from_secs(30),
                )
                .await
                .map_err(|_| ApiError::new(StatusCode::NOT_IMPLEMENTED, "client_needs_update"))?;
            let b64 = read_raw
                .get("content_base64")
                .and_then(Value::as_str)
                .ok_or_else(|| ApiError::new(StatusCode::NOT_IMPLEMENTED, "client_needs_update"))?;
            state
                .devices
                .call_command(
                    &client_id,
                    "fs.write",
                    json!({ "path": to, "content_base64": b64 }),
                    Duration::from_secs(30),
                )
                .await
                .map_err(map_remote_fs_err)?;
            Ok(Json(json!({ "ok": true, "from": from, "to": to })))
        }
        Err(err) => Err(map_remote_fs_err(err)),
    }
}

// ============================================================================
// Trash Lifecycle (List, Restore, Permanent Delete, Empty)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct TrashActionBody {
    pub trash_name: String,
    #[serde(default)]
    pub target_path: Option<String>,
}

pub async fn list_trash(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let store = wb.store.clone();
    let payload = run_blocking_io(move || {
        let canonical_root = workspace_root
            .canonicalize()
            .unwrap_or_else(|_| workspace_root.clone());
        let trash_dir = canonical_root.join(".trash");
        if !trash_dir.is_dir() {
            return Ok(json!({ "items": [] }));
        }
        let records = store.list_trash_records().unwrap_or_default();
        let mut items = Vec::new();
        let rd = std::fs::read_dir(&trash_dir)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        for entry in rd.flatten() {
            let trash_name = entry.file_name().to_string_lossy().to_string();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let is_dir = meta.is_dir();
            let rec = records.get(&trash_name);
            let display_name = rec
                .and_then(|r| Path::new(&r.original_path).file_name())
                .and_then(|n| n.to_str())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    // Fallback parse `<ts>-<shortid>-<name>`
                    let parts: Vec<&str> = trash_name.splitn(3, '-').collect();
                    if parts.len() == 3 {
                        parts[2].to_owned()
                    } else {
                        trash_name.clone()
                    }
                });
            let original_path = rec
                .map(|r| r.original_path.clone())
                .unwrap_or_else(|| display_name.clone());
            let trashed_at = rec.map(|r| r.trashed_at.clone()).unwrap_or_else(|| {
                meta.modified()
                    .ok()
                    .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339())
                    .unwrap_or_default()
            });
            items.push(json!({
                "trash_name": trash_name,
                "name": display_name,
                "original_path": original_path,
                "kind": if is_dir { "directory" } else { "file" },
                "size": if is_dir { 0 } else { meta.len() },
                "trashed_at": trashed_at,
            }));
        }
        items.sort_by(|a, b| {
            b["trashed_at"]
                .as_str()
                .unwrap_or("")
                .cmp(a["trashed_at"].as_str().unwrap_or(""))
        });
        Ok(json!({ "items": items }))
    })
    .await?;
    Ok(Json(payload))
}

fn validate_trash_entry_name(name: &str) -> Result<String, ApiError> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid trash entry name",
        ));
    }
    Ok(trimmed.to_owned())
}

pub async fn restore_trash(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Json(body): Json<TrashActionBody>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let store = wb.store.clone();
    let payload = run_blocking_io(move || {
        let trash_name = validate_trash_entry_name(&body.trash_name)?;
        let canonical_root = workspace_root
            .canonicalize()
            .unwrap_or_else(|_| workspace_root.clone());
        let src_path = canonical_root.join(".trash").join(&trash_name);
        if !src_path.exists() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "trash_item_not_found"));
        }
        let records = store.list_trash_records().unwrap_or_default();
        let fallback_name = {
            let parts: Vec<&str> = trash_name.splitn(3, '-').collect();
            if parts.len() == 3 {
                parts[2].to_owned()
            } else {
                trash_name.clone()
            }
        };
        let desired_rel = body
            .target_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| records.get(&trash_name).map(|r| r.original_path.clone()))
            .unwrap_or(fallback_name);

        let (mut dst_path, mut dst_rel) = resolve_jailed_path(&workspace_root, &desired_rel)?;
        if dst_path.exists() {
            let stamp = Utc::now().timestamp();
            let parent = Path::new(&dst_rel)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let fname = Path::new(&dst_rel)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("restored");
            let candidate = if parent.is_empty() {
                format!("{fname}.restored-{stamp}")
            } else {
                format!("{parent}/{fname}.restored-{stamp}")
            };
            let (p, r) = resolve_jailed_path(&workspace_root, &candidate)?;
            dst_path = p;
            dst_rel = r;
        }
        if let Some(parent) = dst_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        }
        std::fs::rename(&src_path, &dst_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        store.remove_trash_record(&trash_name);
        Ok(json!({ "ok": true, "restored_to": dst_rel }))
    })
    .await?;
    Ok(Json(payload))
}

pub async fn delete_trash_item(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Json(body): Json<TrashActionBody>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let store = wb.store.clone();
    let payload = run_blocking_io(move || {
        let trash_name = validate_trash_entry_name(&body.trash_name)?;
        let canonical_root = workspace_root
            .canonicalize()
            .unwrap_or_else(|_| workspace_root.clone());
        let src_path = canonical_root.join(".trash").join(&trash_name);
        // `symlink_metadata` (not `exists()`/`is_dir()`) so dangling symlinks are deleted as
        // links and never followed into a directory outside the workspace.
        if std::fs::symlink_metadata(&src_path).is_err() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "trash_item_not_found"));
        }
        remove_trash_entry(&src_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        store.remove_trash_record(&trash_name);
        Ok(json!({ "ok": true, "deleted": trash_name }))
    })
    .await?;
    Ok(Json(payload))
}

pub async fn empty_trash(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let store = wb.store.clone();
    let payload = run_blocking_io(move || {
        let canonical_root = workspace_root
            .canonicalize()
            .unwrap_or_else(|_| workspace_root.clone());
        let trash_dir = canonical_root.join(".trash");
        let mut count = 0usize;
        if trash_dir.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&trash_dir) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if remove_trash_entry(&p).is_ok() {
                        count += 1;
                    }
                }
            }
        }
        store.clear_trash_records();
        Ok(json!({ "ok": true, "removed_count": count }))
    })
    .await?;
    Ok(Json(payload))
}

// ============================================================================
// Resumable Chunked Upload & Offline URL Download
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct ChunkInitBody {
    #[serde(default)]
    pub path: String,
    pub name: String,
    pub total_size: u64,
    #[serde(default = "default_chunk_size")]
    pub chunk_size: usize,
    #[serde(default)]
    pub sha256: String,
}

fn default_chunk_size() -> usize {
    4 * 1024 * 1024
}

#[derive(Debug, Deserialize)]
pub struct ChunkPutQuery {
    pub upload_id: String,
    pub index: usize,
}

#[derive(Debug, Deserialize)]
pub struct ChunkCompleteBody {
    pub upload_id: String,
}

#[derive(Debug, Deserialize)]
pub struct FetchUrlBody {
    pub url: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub filename: String,
}

pub async fn init_chunked_upload(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Json(body): Json<ChunkInitBody>,
) -> Result<Json<Value>, ApiError> {
    let clean_name = body.name.trim().replace(['/', '\\', '\0'], "_");
    if clean_name.is_empty() || clean_name == "." || clean_name == ".." {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid file name"));
    }
    let rel = if body.path.trim().is_empty() {
        clean_name.clone()
    } else {
        format!("{}/{}", body.path.trim().trim_matches('/'), clean_name)
    };
    let (_, clean_rel) = resolve_jailed_path(&state.workspace_root, &rel)?;
    if is_reserved_trash_rel(&clean_rel) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "cannot write into .trash",
        ));
    }
    if let Ok(Some(lock)) = wb.store.check_lock_conflict(&clean_rel, "user") {
        return Err(ApiError::new(
            StatusCode::LOCKED,
            format!("file_locked:{}", lock.owner),
        ));
    }

    let chunk_size = body.chunk_size.clamp(64 * 1024, MAX_CHUNK_BYTES);
    let total_chunks = compute_total_chunks(body.total_size, chunk_size)?;
    let sha256 = body.sha256.trim();
    if !sha256.is_empty() && !is_valid_sha256_hex(sha256) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid_sha256"));
    }
    let session = wb
        .store
        .create_upload_session(
            body.path.trim(),
            &clean_name,
            body.total_size,
            chunk_size,
            total_chunks,
            sha256,
        )
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;

    // Pre-create empty temp part file
    let part_path = PathBuf::from(&session.temp_path);
    if let Some(p) = part_path.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&part_path)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(json!({
        "ok": true,
        "upload_id": session.upload_id,
        "chunk_size": session.chunk_size,
        "total_chunks": session.total_chunks,
        "received_chunks": session.received_chunks,
    })))
}

pub async fn put_upload_chunk(
    Extension(wb): Extension<FileWorkbench>,
    Query(query): Query<ChunkPutQuery>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    if body.len() > MAX_CHUNK_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "chunk_too_large",
        ));
    }
    let store = wb.store.clone();
    let payload = run_blocking_io(move || {
        let session = store
            .get_upload_session(&query.upload_id)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "upload_session_not_found"))?;
        if query.index >= session.total_chunks {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_chunk_index",
            ));
        }
        let offset = validate_chunk_bounds(
            session.total_size,
            session.chunk_size,
            query.index,
            body.len(),
        )?;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .open(&session.temp_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        f.seek(SeekFrom::Start(offset))
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        f.write_all(&body)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let received = store
            .mark_upload_chunk(&query.upload_id, query.index)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        Ok(json!({
            "ok": true,
            "upload_id": query.upload_id,
            "index": query.index,
            "received_chunks": received,
        }))
    })
    .await?;
    Ok(Json(payload))
}

pub async fn complete_chunked_upload(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Json(body): Json<ChunkCompleteBody>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let store = wb.store.clone();
    let payload = run_blocking_io(move || {
        let session = store
            .get_upload_session(&body.upload_id)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "upload_session_not_found"))?;
        if session.received_chunks.len() < session.total_chunks {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!(
                    "missing_chunks:{}/{}",
                    session.received_chunks.len(),
                    session.total_chunks
                ),
            ));
        }
        let rel = if session.target_dir.trim().is_empty() {
            session.filename.clone()
        } else {
            format!(
                "{}/{}",
                session.target_dir.trim().trim_matches('/'),
                session.filename
            )
        };
        let (dest_path, rel_path) = resolve_jailed_path(&workspace_root, &rel)?;
        if is_reserved_trash_rel(&rel_path) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "cannot write into .trash",
            ));
        }
        if let Ok(Some(lock)) = store.check_lock_conflict(&rel_path, "user") {
            return Err(ApiError::new(
                StatusCode::LOCKED,
                format!("file_locked:{}", lock.owner),
            ));
        }
        if let Some(p) = dest_path.parent() {
            std::fs::create_dir_all(p)
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        }
        let temp_path = PathBuf::from(&session.temp_path);
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&temp_path) {
            let _ = f.set_len(session.total_size);
        }
        let expected_sha = session.sha256.trim();
        if !expected_sha.is_empty() && !verify_file_sha256(&temp_path, expected_sha)? {
            let _ = std::fs::remove_file(&temp_path);
            store.delete_upload_session(&session.upload_id);
            return Err(ApiError::new(StatusCode::BAD_REQUEST, "sha256_mismatch"));
        }
        if let Ok(meta) = std::fs::metadata(&dest_path) {
            let cur_rev = file_revision(&meta);
            let _ = store.capture_snapshot(
                &dest_path,
                &rel_path,
                &cur_rev,
                "upload",
                "分片上传覆盖前快照",
            );
        }
        if std::fs::rename(&temp_path, &dest_path).is_err() {
            // Cross-device fallback: copy into a sibling temp file, fsync, then atomically rename
            // so a failure can never leave a half-written destination or follow a symlink.
            let parent = dest_path.parent().ok_or_else(|| {
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "invalid destination")
            })?;
            let tmp = parent.join(format!(
                ".{}.upload-{}",
                session.filename.replace(['/', '\\', '\0'], "_"),
                &Uuid::new_v4().simple().to_string()[..8]
            ));
            let mut guard = TempFileGuard::new(tmp.clone());
            std::fs::copy(&temp_path, &tmp)
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            {
                let f = std::fs::OpenOptions::new()
                    .write(true)
                    .open(&tmp)
                    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
                f.sync_all()
                    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            }
            std::fs::rename(&tmp, &dest_path)
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            guard.disarm();
            let _ = std::fs::remove_file(&temp_path);
        }
        store.delete_upload_session(&session.upload_id);
        store.record_recent(&rel_path, "upload");
        let meta = std::fs::metadata(&dest_path)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok(json!({
            "ok": true,
            "entry": {
                "name": session.filename,
                "path": rel_path,
                "kind": "file",
                "size": meta.len(),
                "revision": file_revision(&meta),
            }
        }))
    })
    .await?;
    Ok(Json(payload))
}

pub async fn abort_chunked_upload(
    Extension(wb): Extension<FileWorkbench>,
    AxumPath(upload_id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    if let Ok(Some(session)) = wb.store.get_upload_session(&upload_id) {
        let _ = std::fs::remove_file(&session.temp_path);
    }
    wb.store.delete_upload_session(&upload_id);
    Ok(Json(json!({ "ok": true })))
}

/// Stream a remote URL into `dest_path` with SSRF hardening and zero in-memory buffering.
///
/// * every hop (including redirects) re-validates scheme / credentials / host / resolved IPs;
/// * DNS answers are pinned via `resolve_to_addrs` to defeat DNS rebinding;
/// * the body is streamed straight into a sibling temp file guarded by [`TempFileGuard`], so an
///   over-limit response returns `413` with no temp file left behind and no 200 MiB heap buffer.
async fn fetch_url_into_path<F>(
    start_url: reqwest::Url,
    dest_path: &Path,
    clean_name: &str,
    max_bytes: u64,
    allow_loopback: bool,
    before_replace: F,
) -> Result<(), ApiError>
where
    F: FnOnce() + Send,
{
    let mut url = start_url;
    let mut hops = 0usize;
    let resp = loop {
        let (host, addrs) = validate_and_resolve_fetch_url(&url, allow_loopback).await?;
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(60))
            .resolve_to_addrs(&host, &addrs)
            .build()
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let resp = client.get(url.clone()).send().await.map_err(|e| {
            ApiError::new(StatusCode::BAD_GATEWAY, format!("离线下载请求失败：{e}"))
        })?;
        if matches!(resp.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            let Some(location) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_owned())
            else {
                return Err(ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "重定向缺少 Location",
                ));
            };
            hops += 1;
            if hops > MAX_FETCH_REDIRECTS {
                return Err(ApiError::new(StatusCode::BAD_GATEWAY, "重定向次数过多"));
            }
            url = url.join(&location).map_err(|e| {
                ApiError::new(StatusCode::BAD_REQUEST, format!("无效重定向地址：{e}"))
            })?;
            continue;
        }
        break resp;
    };

    if !resp.status().is_success() {
        return Err(ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!("远端返回 HTTP {}", resp.status().as_u16()),
        ));
    }
    if let Some(len) = resp.content_length() {
        if len > max_bytes {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "file_too_large",
            ));
        }
    }

    let parent = dest_path
        .parent()
        .ok_or_else(|| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "invalid destination"))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let tmp_path = parent.join(format!(
        ".{clean_name}.fetch-{}",
        &Uuid::new_v4().simple().to_string()[..8]
    ));
    let mut guard = TempFileGuard::new(tmp_path.clone());

    let mut file = tokio::fs::File::create(&tmp_path)
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut written: u64 = 0;
    let mut stream = resp.bytes_stream();
    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res
            .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("读取远端流失败：{e}")))?;
        written = written.saturating_add(chunk.len() as u64);
        if written > max_bytes {
            // `guard` drops here and unlinks the partial temp file.
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "file_too_large",
            ));
        }
        file.write_all(&chunk)
            .await
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }
    file.flush()
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    file.sync_all()
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    drop(file);

    before_replace();
    std::fs::rename(&tmp_path, dest_path)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    guard.disarm();
    Ok(())
}

pub async fn fetch_url_to_workspace(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Json(body): Json<FetchUrlBody>,
) -> Result<Json<Value>, ApiError> {
    let raw_url = body.url.trim();
    if !(raw_url.starts_with("http://") || raw_url.starts_with("https://")) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "仅支持 http:// 或 https:// 离线下载链接",
        ));
    }
    let parsed_url = reqwest::Url::parse(raw_url)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("无效 URL：{e}")))?;

    let derived_name = if !body.filename.trim().is_empty() {
        body.filename.trim().to_owned()
    } else {
        parsed_url
            .path_segments()
            .and_then(|mut segs| segs.rfind(|s| !s.is_empty()))
            .filter(|s| !s.is_empty())
            .unwrap_or("downloaded-file")
            .to_owned()
    };
    let clean_name = derived_name.replace(['/', '\\', '\0'], "_");
    if clean_name.is_empty() || clean_name == "." || clean_name == ".." {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid file name"));
    }
    let rel = if body.path.trim().is_empty() {
        clean_name.clone()
    } else {
        format!("{}/{}", body.path.trim().trim_matches('/'), clean_name)
    };
    let (dest_path, rel_path) = resolve_jailed_path(&state.workspace_root, &rel)?;
    if is_reserved_trash_rel(&rel_path) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "cannot write into .trash",
        ));
    }
    if let Ok(Some(lock)) = wb.store.check_lock_conflict(&rel_path, "user") {
        return Err(ApiError::new(
            StatusCode::LOCKED,
            format!("file_locked:{}", lock.owner),
        ));
    }

    let snap_store = wb.store.clone();
    let snap_dest = dest_path.clone();
    let snap_rel = rel_path.clone();
    fetch_url_into_path(
        parsed_url,
        &dest_path,
        &clean_name,
        MAX_FETCH_URL_BYTES,
        false,
        move || {
            if let Ok(meta) = std::fs::metadata(&snap_dest) {
                let cur_rev = file_revision(&meta);
                let _ = snap_store.capture_snapshot(
                    &snap_dest,
                    &snap_rel,
                    &cur_rev,
                    "fetch_url",
                    "离线下载覆盖前快照",
                );
            }
        },
    )
    .await?;

    wb.store.record_recent(&rel_path, "fetch_url");
    let meta = std::fs::metadata(&dest_path)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({
        "ok": true,
        "entry": {
            "name": clean_name,
            "path": rel_path,
            "kind": "file",
            "size": meta.len(),
            "revision": file_revision(&meta),
        }
    })))
}

// ============================================================================
// Batch Operations, Recursive Search & Virtual Views
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct BatchFileOpsBody {
    pub op: String,
    pub paths: Vec<String>,
    #[serde(default)]
    pub target_dir: String,
    #[serde(default)]
    pub starred: Option<bool>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
}

pub async fn batch_file_ops(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Json(body): Json<BatchFileOpsBody>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let store = wb.store.clone();
    let payload = run_blocking_io(move || {
        let canonical_root = workspace_root
            .canonicalize()
            .unwrap_or_else(|_| workspace_root.clone());
        let op = body.op.trim().to_ascii_lowercase();
        let mut succeeded = Vec::new();
        let mut errors = Vec::new();

        for raw_path in &body.paths {
            let Ok((src_path, src_rel)) = resolve_jailed_path(&workspace_root, raw_path) else {
                errors.push(json!({ "path": raw_path, "error": "invalid_path" }));
                continue;
            };
            if src_rel.is_empty() || src_rel == ".trash" || src_rel.starts_with(".trash/") {
                errors.push(json!({ "path": raw_path, "error": "file_managed_path" }));
                continue;
            }
            match op.as_str() {
                "trash" => {
                    if !src_path.exists() {
                        errors.push(json!({ "path": src_rel, "error": "file_not_found" }));
                        continue;
                    }
                    let trash_dir = canonical_root.join(".trash");
                    let _ = std::fs::create_dir_all(&trash_dir);
                    let meta = std::fs::metadata(&src_path).ok();
                    let base_name = src_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("item");
                    let dest_name = format!(
                        "{}-{}-{base_name}",
                        Utc::now().timestamp_millis(),
                        &Uuid::new_v4().simple().to_string()[..8]
                    );
                    match std::fs::rename(&src_path, trash_dir.join(&dest_name)) {
                        Ok(()) => {
                            let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
                            let sz = meta
                                .map(|m| if m.is_dir() { 0 } else { m.len() })
                                .unwrap_or(0);
                            store.record_trash(
                                &dest_name,
                                &src_rel,
                                if is_dir { "directory" } else { "file" },
                                sz,
                            );
                            succeeded.push(src_rel);
                        }
                        Err(e) => errors.push(json!({ "path": src_rel, "error": e.to_string() })),
                    }
                }
                "move" | "copy" => {
                    let base_name = src_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("item");
                    let dst_rel_raw = if body.target_dir.trim().is_empty() {
                        base_name.to_owned()
                    } else {
                        format!("{}/{}", body.target_dir.trim().trim_matches('/'), base_name)
                    };
                    let Ok((dst_path, dst_rel)) =
                        resolve_jailed_path(&workspace_root, &dst_rel_raw)
                    else {
                        errors.push(json!({ "path": src_rel, "error": "invalid_target" }));
                        continue;
                    };
                    if src_rel == dst_rel
                        || (src_path.is_dir() && dst_rel.starts_with(&format!("{src_rel}/")))
                    {
                        errors.push(json!({ "path": src_rel, "error": "invalid_move" }));
                        continue;
                    }
                    if dst_path.exists() {
                        errors.push(json!({ "path": src_rel, "error": "already_exists" }));
                        continue;
                    }
                    if let Some(p) = dst_path.parent() {
                        let _ = std::fs::create_dir_all(p);
                    }
                    if op == "move" {
                        match std::fs::rename(&src_path, &dst_path) {
                            Ok(()) => {
                                store.rename_path_refs(&src_rel, &dst_rel);
                                succeeded.push(dst_rel);
                            }
                            Err(e) => {
                                errors.push(json!({ "path": src_rel, "error": e.to_string() }))
                            }
                        }
                    } else {
                        let mut count = 0usize;
                        match copy_dir_recursive_jailed(&src_path, &dst_path, &mut count, 5_000) {
                            Ok(()) => succeeded.push(dst_rel),
                            Err(_) => {
                                errors.push(json!({ "path": src_rel, "error": "copy_failed" }))
                            }
                        }
                    }
                }
                "star" => {
                    let _ = store.upsert_metadata(
                        &src_rel,
                        None,
                        None,
                        Some(body.starred.unwrap_or(true)),
                        None,
                    );
                    succeeded.push(src_rel);
                }
                "tag" => {
                    let mut existing = store
                        .get_metadata(&src_rel)
                        .map(|m| m.tags)
                        .unwrap_or_default();
                    if let Some(new_tags) = &body.tags {
                        for t in new_tags {
                            let clean = t.trim().to_owned();
                            if !clean.is_empty() && !existing.contains(&clean) {
                                existing.push(clean);
                            }
                        }
                    }
                    let _ = store.upsert_metadata(&src_rel, Some(existing), None, None, None);
                    succeeded.push(src_rel);
                }
                _ => {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "unsupported_batch_op",
                    ));
                }
            }
        }
        Ok(json!({
            "ok": errors.is_empty(),
            "succeeded": succeeded,
            "errors": errors,
        }))
    })
    .await?;
    Ok(Json(payload))
}

pub async fn search_files(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Query(query): Query<WorkspaceSearchQuery>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let store = wb.store.clone();
    let payload = run_blocking_io(move || {
        let (start_dir, start_rel) = resolve_jailed_path(&workspace_root, &query.root_path)?;
        if !start_dir.is_dir() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "path not found"));
        }
        let hits = search_workspace(&workspace_root, &start_dir, &start_rel, &store, &query)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        Ok(json!({
            "query": query.q,
            "total": hits.len(),
            "items": hits,
        }))
    })
    .await?;
    Ok(Json(payload))
}

#[derive(Debug, Deserialize)]
pub struct VirtualViewQuery {
    pub view: String,
    #[serde(default)]
    pub value: String,
    #[serde(default = "default_virtual_limit")]
    pub limit: usize,
}

fn default_virtual_limit() -> usize {
    200
}

pub async fn list_virtual_view(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Query(query): Query<VirtualViewQuery>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let store = wb.store.clone();
    let payload = run_blocking_io(move || {
        let view = query.view.trim().to_ascii_lowercase();
        let lim = query.limit.clamp(1, 500);
        match view.as_str() {
            "tags" => {
                let tag_counts = store
                    .list_tag_counts()
                    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
                let items: Vec<Value> = tag_counts
                    .into_iter()
                    .map(|(tag, count)| json!({ "tag": tag, "count": count }))
                    .collect();
                Ok(json!({ "view": "tags", "tags": items }))
            }
            "recent" => {
                let recent = store
                    .list_recent(lim)
                    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
                let paths: Vec<String> = recent.iter().map(|r| r.path.clone()).collect();
                let meta_map = store.batch_metadata_for_paths(&paths).unwrap_or_default();
                let mut items = Vec::new();
                for r in recent {
                    let Ok((abs, rel)) = resolve_jailed_path(&workspace_root, &r.path) else {
                        continue;
                    };
                    let Ok(fs_meta) = std::fs::metadata(&abs) else {
                        continue;
                    };
                    let is_dir = fs_meta.is_dir();
                    let name = abs.file_name().and_then(|n| n.to_str()).unwrap_or(&rel).to_owned();
                    let m = meta_map.get(&rel);
                    items.push(json!({
                        "name": name,
                        "path": rel,
                        "kind": if is_dir { "directory" } else { "file" },
                        "category": file_category(&name, is_dir),
                        "size": if is_dir { 0 } else { fs_meta.len() },
                        "modified_at": r.last_seen_at,
                        "action": r.action,
                        "revision": file_revision(&fs_meta),
                        "starred": m.map(|x| x.starred).unwrap_or(false),
                        "tags": m.map(|x| x.tags.clone()).unwrap_or_default(),
                    }));
                }
                Ok(json!({ "view": "recent", "items": items }))
            }
            "starred" => {
                let starred = store
                    .list_starred(lim)
                    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
                let mut items = Vec::new();
                for rec in starred {
                    let Ok((abs, rel)) = resolve_jailed_path(&workspace_root, &rec.path) else {
                        continue;
                    };
                    let Ok(fs_meta) = std::fs::metadata(&abs) else {
                        continue;
                    };
                    let is_dir = fs_meta.is_dir();
                    let name = abs.file_name().and_then(|n| n.to_str()).unwrap_or(&rel).to_owned();
                    items.push(json!({
                        "name": name,
                        "path": rel,
                        "kind": if is_dir { "directory" } else { "file" },
                        "category": file_category(&name, is_dir),
                        "size": if is_dir { 0 } else { fs_meta.len() },
                        "modified_at": fs_meta.modified().ok().map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339()).unwrap_or_default(),
                        "revision": file_revision(&fs_meta),
                        "starred": true,
                        "tags": rec.tags,
                    }));
                }
                Ok(json!({ "view": "starred", "items": items }))
            }
            "tag" => {
                let tagged = store
                    .list_by_tag(&query.value, lim)
                    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
                let mut items = Vec::new();
                for rec in tagged {
                    let Ok((abs, rel)) = resolve_jailed_path(&workspace_root, &rec.path) else {
                        continue;
                    };
                    let Ok(fs_meta) = std::fs::metadata(&abs) else {
                        continue;
                    };
                    let is_dir = fs_meta.is_dir();
                    let name = abs.file_name().and_then(|n| n.to_str()).unwrap_or(&rel).to_owned();
                    items.push(json!({
                        "name": name,
                        "path": rel,
                        "kind": if is_dir { "directory" } else { "file" },
                        "category": file_category(&name, is_dir),
                        "size": if is_dir { 0 } else { fs_meta.len() },
                        "modified_at": fs_meta.modified().ok().map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339()).unwrap_or_default(),
                        "revision": file_revision(&fs_meta),
                        "starred": rec.starred,
                        "tags": rec.tags,
                    }));
                }
                Ok(json!({ "view": "tag", "value": query.value, "items": items }))
            }
            "category" => {
                let sq = WorkspaceSearchQuery {
                    q: String::new(),
                    root_path: String::new(),
                    include_content: false,
                    kind: "file".to_owned(),
                    category: query.value.clone(),
                    tag: String::new(),
                    starred: None,
                    min_size: None,
                    max_size: None,
                    limit: lim,
                };
                let hits = search_workspace(&workspace_root, &workspace_root, "", &store, &sq)
                    .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
                Ok(json!({ "view": "category", "value": query.value, "items": hits }))
            }
            _ => Err(ApiError::new(StatusCode::BAD_REQUEST, "unknown_virtual_view")),
        }
    })
    .await?;
    Ok(Json(payload))
}

// ============================================================================
// File Inspector: Metadata, Edit Lock, Versions & Cross-References
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct UpdateFileMetaBody {
    pub path: String,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub starred: Option<bool>,
    #[serde(default)]
    pub custom_meta: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Deserialize)]
pub struct FileLockBody {
    pub path: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub ttl_secs: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct SnapshotBody {
    pub path: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Deserialize)]
pub struct VersionReadQuery {
    pub id: String,
}

#[derive(Debug, Deserialize)]
pub struct RestoreVersionBody {
    pub id: String,
}

pub async fn get_file_meta(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Extension(lib): Extension<LibraryServerState>,
    Query(query): Query<FilePathQuery>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let store = wb.store.clone();
    let projects_store = state.projects.clone();
    let lib_store = lib.store.clone();
    let payload = run_blocking_io(move || {
        let (abs, rel) = resolve_jailed_path(&workspace_root, &query.path)?;
        if !abs.exists() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "file_not_found"));
        }
        let fs_meta = std::fs::metadata(&abs)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let is_dir = fs_meta.is_dir();
        let meta_rec = store
            .get_metadata(&rel)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let lock = store
            .get_active_lock(&rel)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        let versions = store.list_versions(&rel).unwrap_or_default();
        let shares = store.list_shares(Some(&rel)).unwrap_or_default();
        let sha256 = if is_dir {
            None
        } else {
            sha256_file_bounded(&abs, 50 * 1024 * 1024)
        };
        let modified_at = fs_meta
            .modified()
            .ok()
            .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339())
            .unwrap_or_default();

        // Collect lightweight cross-references from Issues & Knowledge Base
        let needle = rel.to_lowercase();
        let base_name = Path::new(&rel)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&rel)
            .to_lowercase();
        let related_issues: Vec<Value> = projects_store
            .list_tasks_global(crate::projects::GlobalTaskFilter {
                limit: Some(200),
                ..Default::default()
            })
            .unwrap_or_default()
            .into_iter()
            .filter(|t| {
                let hay = format!(
                    "{} {} {} {}",
                    t.title, t.description, t.project_slug, t.project_name
                )
                .to_lowercase();
                hay.contains(&needle)
                    || (!base_name.is_empty() && base_name.len() > 3 && hay.contains(&base_name))
            })
            .take(10)
            .map(|t| {
                json!({
                    "id": t.seq,
                    "task_id": t.id,
                    "seq": t.seq,
                    "project_id": t.project_id,
                    "project_slug": t.project_slug,
                    "title": t.title,
                    "status": t.workflow_status,
                    "kind": t.kind,
                })
            })
            .collect();

        let related_kb_docs: Vec<Value> = lib_store
            .list_documents(None, false)
            .unwrap_or_default()
            .into_iter()
            .filter(|doc| {
                let sp = doc.source_path.to_lowercase();
                let title = doc.title.to_lowercase();
                sp.contains(&needle)
                    || (!base_name.is_empty()
                        && base_name.len() > 3
                        && (sp.contains(&base_name) || title.contains(&base_name)))
            })
            .take(10)
            .map(|doc| {
                json!({
                    "id": doc.id,
                    "title": doc.title,
                    "collection_id": doc.collection_id,
                    "source_path": doc.source_path,
                })
            })
            .collect();

        Ok(json!({
            "path": rel,
            "name": abs.file_name().and_then(|n| n.to_str()).unwrap_or(&rel),
            "kind": if is_dir { "directory" } else { "file" },
            "size": if is_dir { 0 } else { fs_meta.len() },
            "revision": file_revision(&fs_meta),
            "modified_at": modified_at,
            "sha256": sha256,
            "metadata": meta_rec,
            "lock": lock,
            "version_count": versions.len(),
            "active_share_count": shares.iter().filter(|s| !s.revoked).count(),
            "relations": {
                "issues": related_issues,
                "kb_docs": related_kb_docs,
            },
        }))
    })
    .await?;
    Ok(Json(payload))
}

pub async fn update_file_meta(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Json(body): Json<UpdateFileMetaBody>,
) -> Result<Json<Value>, ApiError> {
    let (_, rel) = resolve_jailed_path(&state.workspace_root, &body.path)?;
    let rec = wb
        .store
        .upsert_metadata(&rel, body.tags, body.note, body.starred, body.custom_meta)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true, "metadata": rec })))
}

pub async fn acquire_file_lock(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Json(body): Json<FileLockBody>,
) -> Result<Json<Value>, ApiError> {
    let (abs, rel) = resolve_jailed_path(&state.workspace_root, &body.path)?;
    if !abs.exists() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "file_not_found"));
    }
    let owner = if body.owner.trim().is_empty() {
        "user"
    } else {
        body.owner.trim()
    };
    match wb
        .store
        .acquire_lock(&rel, owner, &body.reason, body.ttl_secs)
    {
        Ok(lock) => Ok(Json(json!({ "ok": true, "lock": lock }))),
        Err(e) if e.starts_with("file_locked:") => Err(ApiError::new(StatusCode::LOCKED, e)),
        Err(e) => Err(ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e)),
    }
}

pub async fn release_file_lock(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Json(body): Json<FileLockBody>,
) -> Result<Json<Value>, ApiError> {
    let (_, rel) = resolve_jailed_path(&state.workspace_root, &body.path)?;
    let owner = if body.owner.trim().is_empty() {
        None
    } else {
        Some(body.owner.trim())
    };
    match wb.store.release_lock(&rel, owner) {
        Ok(released) => Ok(Json(json!({ "ok": true, "released": released }))),
        Err(e) if e.starts_with("file_locked:") => Err(ApiError::new(StatusCode::LOCKED, e)),
        Err(e) => Err(ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e)),
    }
}

pub async fn list_file_versions(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Query(query): Query<FilePathQuery>,
) -> Result<Json<Value>, ApiError> {
    let (_, rel) = resolve_jailed_path(&state.workspace_root, &query.path)?;
    let versions = wb
        .store
        .list_versions(&rel)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "path": rel, "versions": versions })))
}

pub async fn snapshot_file_version(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Json(body): Json<SnapshotBody>,
) -> Result<Json<Value>, ApiError> {
    let (abs, rel) = resolve_jailed_path(&state.workspace_root, &body.path)?;
    let meta = std::fs::metadata(&abs)
        .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, "file_not_found"))?;
    if !meta.is_file() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "not_a_file"));
    }
    let rev = file_revision(&meta);
    let note = if body.note.trim().is_empty() {
        "手动创建快照"
    } else {
        body.note.trim()
    };
    let created = wb
        .store
        .capture_snapshot(&abs, &rel, &rev, "user", note)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true, "version": created })))
}

pub async fn read_file_version(
    Extension(wb): Extension<FileWorkbench>,
    Query(query): Query<VersionReadQuery>,
) -> Result<Json<Value>, ApiError> {
    let ver = wb
        .store
        .get_version(&query.id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "version_not_found"))?;
    let bytes = wb
        .store
        .read_version_bytes(&ver)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let slice = &bytes[..bytes.len().min(MAX_PREVIEW_BYTES)];
    let text = String::from_utf8(slice.to_vec()).ok();
    Ok(Json(json!({
        "version": ver,
        "is_text": text.is_some(),
        "content": text,
    })))
}

pub async fn restore_file_version(
    State(state): State<AppState>,
    Extension(wb): Extension<FileWorkbench>,
    Json(body): Json<RestoreVersionBody>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let store = wb.store.clone();
    let payload = run_blocking_io(move || {
        let ver = store
            .get_version(&body.id)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "version_not_found"))?;
        let (abs, rel) = resolve_jailed_path(&workspace_root, &ver.path)?;
        if let Ok(Some(lock)) = store.check_lock_conflict(&rel, "user") {
            return Err(ApiError::new(
                StatusCode::LOCKED,
                format!("file_locked:{}", lock.owner),
            ));
        }
        if let Ok(meta) = std::fs::metadata(&abs) {
            let cur_rev = file_revision(&meta);
            let _ = store.capture_snapshot(&abs, &rel, &cur_rev, "user", "回滚前自动备份");
        }
        let bytes = store
            .read_version_bytes(&ver)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        atomic_write_bytes(&abs, &bytes)?;
        let meta = std::fs::metadata(&abs)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok(json!({
            "ok": true,
            "path": rel,
            "revision": file_revision(&meta),
            "size": meta.len(),
        }))
    })
    .await?;
    Ok(Json(payload))
}

// ============================================================================
// Extended Preview Engines: Hex, Archive (ZIP/TAR/GZ), Office (.docx/.xlsx/.pptx/.xmind)
// ============================================================================

#[derive(Debug, Deserialize)]
pub struct HexPreviewQuery {
    pub path: String,
    #[serde(default)]
    pub offset: u64,
    #[serde(default = "default_hex_limit")]
    pub length: usize,
}

fn default_hex_limit() -> usize {
    4096
}

#[derive(Debug, Deserialize)]
pub struct ArchiveReadQuery {
    pub path: String,
    pub entry: String,
}

#[derive(Debug, Deserialize)]
pub struct ArchiveExtractBody {
    pub path: String,
    #[serde(default)]
    pub target_dir: String,
    #[serde(default)]
    pub entries: Option<Vec<String>>,
}

pub async fn hex_preview_file(
    State(state): State<AppState>,
    Query(query): Query<HexPreviewQuery>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let payload = run_blocking_io(move || {
        let (abs, rel) = resolve_jailed_path(&workspace_root, &query.path)?;
        let mut f = std::fs::File::open(&abs)
            .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, "file_not_found"))?;
        let total = f
            .metadata()
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
            .len();
        let len = query.length.clamp(16, 65_536);
        let offset = query.offset.min(total);
        f.seek(SeekFrom::Start(offset))
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let mut buf = vec![0u8; len];
        let n = f
            .read(&mut buf)
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        buf.truncate(n);
        let hex_base64 = base64::engine::general_purpose::STANDARD.encode(&buf);
        Ok(json!({
            "path": rel,
            "total_size": total,
            "offset": offset,
            "length": n,
            "data_base64": hex_base64,
        }))
    })
    .await?;
    Ok(Json(payload))
}

pub async fn list_archive_file(
    State(state): State<AppState>,
    Query(query): Query<FilePathQuery>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let payload = run_blocking_io(move || {
        let (abs, rel) = resolve_jailed_path(&workspace_root, &query.path)?;
        if !abs.is_file() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "file_not_found"));
        }
        let entries =
            list_archive_entries(&abs).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        Ok(json!({ "path": rel, "entries": entries }))
    })
    .await?;
    Ok(Json(payload))
}

pub async fn read_archive_entry_file(
    State(state): State<AppState>,
    Query(query): Query<ArchiveReadQuery>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let payload = run_blocking_io(move || {
        let (abs, _) = resolve_jailed_path(&workspace_root, &query.path)?;
        if !abs.is_file() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "file_not_found"));
        }
        let bytes = read_archive_entry(&abs, &query.entry, MAX_PREVIEW_BYTES)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        let mime = guess_mime(Path::new(&query.entry));
        if mime.starts_with("image/") {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            return Ok(json!({
                "entry": query.entry,
                "kind": "image",
                "mime": mime,
                "data_base64": b64,
                "size": bytes.len(),
            }));
        }
        if let Ok(text) = std::str::from_utf8(&bytes) {
            return Ok(json!({
                "entry": query.entry,
                "kind": "text",
                "content": text,
                "size": bytes.len(),
            }));
        }
        Ok(json!({
            "entry": query.entry,
            "kind": "binary",
            "size": bytes.len(),
        }))
    })
    .await?;
    Ok(Json(payload))
}

pub async fn extract_archive_file(
    State(state): State<AppState>,
    Json(body): Json<ArchiveExtractBody>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let payload = run_blocking_io(move || {
        let (abs, rel) = resolve_jailed_path(&workspace_root, &body.path)?;
        if !abs.is_file() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "file_not_found"));
        }
        let dest_rel = if !body.target_dir.trim().is_empty() {
            body.target_dir.trim().to_owned()
        } else {
            let parent = Path::new(&rel)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let stem = abs
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("extracted");
            if parent.is_empty() {
                stem.to_owned()
            } else {
                format!("{parent}/{stem}")
            }
        };
        let (dest_abs, clean_dest_rel) = resolve_jailed_path(&workspace_root, &dest_rel)?;
        let count = extract_archive_to_dir(&abs, &dest_abs, body.entries.as_deref())
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        Ok(json!({
            "ok": true,
            "extracted_to": clean_dest_rel,
            "count": count,
        }))
    })
    .await?;
    Ok(Json(payload))
}

pub async fn office_preview_file(
    State(state): State<AppState>,
    Query(query): Query<FilePathQuery>,
) -> Result<Json<Value>, ApiError> {
    let workspace_root = state.workspace_root.clone();
    let payload = run_blocking_io(move || {
        let (abs, _) = resolve_jailed_path(&workspace_root, &query.path)?;
        if !abs.is_file() {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "file_not_found"));
        }
        preview_office_file(&abs).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))
    })
    .await?;
    Ok(Json(payload))
}

pub(crate) fn guess_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("bmp") => "image/bmp",
        Some("ico") => "image/x-icon",
        Some("avif") => "image/avif",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") => "audio/ogg",
        Some("flac") => "audio/flac",
        Some("m4a") => "audio/mp4",
        Some("aac") => "audio/aac",
        Some("opus") => "audio/opus",
        Some("mp4" | "m4v") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("mkv") => "video/x-matroska",
        Some("json" | "excalidraw" | "smm" | "mind") => "application/json; charset=utf-8",
        Some(
            "md" | "mdx" | "txt" | "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go"
            | "java" | "c" | "h" | "cpp" | "hpp" | "css" | "scss" | "yaml" | "yml" | "toml" | "xml"
            | "drawio" | "csv" | "tsv" | "sh" | "sql" | "ini" | "conf",
        ) => "text/plain; charset=utf-8",
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("pdf") => "application/pdf",
        Some("zip") => "application/zip",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_preview_utf8_trims_split_multibyte_boundary_without_binary_false_positive() {
        // '中' is 3 bytes (0xE4, 0xB8, 0xAD); split mid-character at truncation boundary.
        let mut bytes = "hello你好世界".as_bytes().to_vec();
        bytes.push(0xE4);
        bytes.push(0xB8); // incomplete trailing char

        let ok = decode_preview_utf8(&bytes, true)
            .ok()
            .expect("truncated UTF-8 should succeed");
        assert_eq!(ok, "hello你好世界");

        // Same incomplete bytes when NOT truncated is genuine invalid UTF-8 / binary.
        assert!(decode_preview_utf8(&bytes, false).is_err());

        // Real binary bytes in the middle always fail even when truncated.
        let binary = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0xFF, 0xFE];
        assert!(decode_preview_utf8(&binary, true).is_err());
    }

    #[test]
    fn bounded_preview_read_handles_large_utf8_file_across_512kb_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big_cn.log");
        // Write > 600KB of 3-byte Chinese characters so byte 524,288 splits a UTF-8 char.
        let chunk = "中文日志测试行\n"; // 22 bytes
        let full = chunk.repeat((MAX_PREVIEW_BYTES / chunk.len()) + 5000);
        assert!(full.len() > MAX_PREVIEW_BYTES + 100_000);
        std::fs::write(&path, &full).unwrap();

        let file = std::fs::File::open(&path).unwrap();
        let meta = file.metadata().unwrap();
        let mut buf = Vec::with_capacity((meta.len() as usize).min(MAX_PREVIEW_BYTES + 1));
        file.take((MAX_PREVIEW_BYTES + 1) as u64)
            .read_to_end(&mut buf)
            .unwrap();
        assert_eq!(buf.len(), MAX_PREVIEW_BYTES + 1);
        let content = decode_preview_utf8(&buf[..MAX_PREVIEW_BYTES], true)
            .ok()
            .expect("large truncated Chinese UTF-8 should decode cleanly");
        assert!(content.len() <= MAX_PREVIEW_BYTES);
        assert!(content.len() >= MAX_PREVIEW_BYTES - 3);
        assert!(content.starts_with("中文日志测试行"));
    }

    // ------------------------------------------------------------------
    // Issue #20 regressions
    // ------------------------------------------------------------------

    /// `ApiError` intentionally has no `Debug` impl, so unwrap Ok-values through this helper.
    fn ok_or_panic<T>(r: Result<T, ApiError>) -> T {
        match r {
            Ok(v) => v,
            Err(e) => panic!("unexpected ApiError {}: {}", e.status, e.message),
        }
    }

    #[test]
    fn resolve_jailed_path_rejects_dangling_and_escaping_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path().join("ws");
        std::fs::create_dir_all(ws.join("sub")).unwrap();
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), b"secret").unwrap();

        // 1. Dangling leaf symlink -> 403 (previously `exists()==false` let it through).
        std::os::unix::fs::symlink(outside.join("nope.txt"), ws.join("dangling")).unwrap();
        let err = resolve_jailed_path(&ws, "dangling").unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);

        // 2. Dangling intermediate directory symlink + non-existent leaf -> 403.
        std::os::unix::fs::symlink(outside.join("missing_dir"), ws.join("ddir")).unwrap();
        let err = resolve_jailed_path(&ws, "ddir/child.txt").unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);

        // 3. Symlink to an existing file outside the jail -> 403.
        std::os::unix::fs::symlink(outside.join("secret.txt"), ws.join("escape")).unwrap();
        let err = resolve_jailed_path(&ws, "escape").unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);

        // 4. Symlink to a real directory outside the jail -> 403.
        std::os::unix::fs::symlink(&outside, ws.join("outlink")).unwrap();
        let err = resolve_jailed_path(&ws, "outlink/secret.txt").unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);

        // 5. Legitimate in-jail symlink and plain new paths stay allowed.
        std::os::unix::fs::symlink(ws.join("sub"), ws.join("inlink")).unwrap();
        assert!(resolve_jailed_path(&ws, "inlink").is_ok());
        assert!(resolve_jailed_path(&ws, "sub/brand-new.txt").is_ok());

        // 6. Traversal is still a 400.
        let err = resolve_jailed_path(&ws, "../outside/secret.txt").unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn ssrf_ip_blacklist_covers_all_reserved_ranges_and_mapped_v6() {
        for ip in [
            "127.0.0.1",
            "127.5.5.5",
            "0.0.0.0",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.255",
            "198.18.0.1",
            "198.19.255.255",
            "224.0.0.1",
            "240.0.0.1",
            "255.255.255.255",
            "192.0.2.10",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fd12:3456::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:10.0.0.1",
            "::ffff:100.64.0.1",
            "::127.0.0.1",
        ] {
            let parsed: IpAddr = ip.parse().unwrap();
            assert!(is_disallowed_ssrf_ip(parsed), "expected {ip} to be blocked");
        }

        for ip in ["8.8.8.8", "1.1.1.1", "93.184.216.34", "2606:4700::1111"] {
            let parsed: IpAddr = ip.parse().unwrap();
            assert!(
                !is_disallowed_ssrf_ip(parsed),
                "expected {ip} to be allowed"
            );
        }
    }

    #[test]
    fn fetch_url_validation_rejects_blocked_hosts_and_credentials() {
        assert!(is_blocked_fetch_host("localhost"));
        assert!(is_blocked_fetch_host("api.localhost"));
        assert!(is_blocked_fetch_host("printer.local"));
        assert!(is_blocked_fetch_host("svc.internal"));
        assert!(is_blocked_fetch_host("metadata.google.internal"));
        assert!(!is_blocked_fetch_host("example.com"));

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            for url in [
                "ftp://example.com/a",
                "file:///etc/passwd",
                "http://user:pw@example.com/a",
                "http://user@example.com/a",
                "http://localhost/a",
                "http://metadata.google.internal/computeMetadata/v1/",
                "http://127.0.0.1:8000/a",
                "http://[::1]:8000/a",
                "http://[::ffff:169.254.169.254]/latest/meta-data/",
                "http://10.0.0.5/a",
                "http://100.64.0.1/a",
            ] {
                let parsed = reqwest::Url::parse(url).unwrap();
                let err = validate_and_resolve_fetch_url(&parsed, false)
                    .await
                    .expect_err("must be rejected");
                assert!(
                    err.status == StatusCode::FORBIDDEN || err.status == StatusCode::BAD_REQUEST,
                    "unexpected status for {url}: {:?}",
                    err.status
                );
            }
        });
    }

    /// Minimal single-shot HTTP responder used to exercise streaming / redirect paths offline.
    async fn spawn_mock_http(responses: Vec<Vec<u8>>) -> (u16, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = tokio::spawn(async move {
            for body in responses {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let _ = sock.write_all(&body).await;
                let _ = sock.flush().await;
                let _ = sock.shutdown().await;
            }
        });
        (port, handle)
    }

    #[tokio::test]
    async fn fetch_url_streaming_enforces_size_limit_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("out.bin");

        // 4 KiB body with a 1 KiB cap -> 413 and zero `.fetch-*` residue.
        let body = vec![b'x'; 4096];
        let mut resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        resp.extend_from_slice(&body);
        let (port, srv) = spawn_mock_http(vec![resp]).await;
        let url = reqwest::Url::parse(&format!("http://127.0.0.1:{port}/big.bin")).unwrap();

        let err = fetch_url_into_path(url, &dest, "out.bin", 1024, true, || {})
            .await
            .expect_err("over-limit stream must be rejected");
        assert_eq!(err.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(!dest.exists(), "destination must not be created");
        let residue: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".fetch-"))
            .collect();
        assert!(residue.is_empty(), "temp files must be cleaned up");
        srv.abort();

        // Under the cap -> atomic write succeeds, no residue.
        let mut ok_resp =
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n".to_vec();
        ok_resp.extend_from_slice(b"hello");
        let (port2, srv2) = spawn_mock_http(vec![ok_resp]).await;
        let url2 = reqwest::Url::parse(&format!("http://127.0.0.1:{port2}/ok.bin")).unwrap();
        ok_or_panic(fetch_url_into_path(url2, &dest, "out.bin", 1024, true, || {}).await);
        assert_eq!(std::fs::read(&dest).unwrap(), b"hello");
        let residue: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".fetch-"))
            .collect();
        assert!(residue.is_empty());
        srv2.abort();
    }

    #[tokio::test]
    async fn fetch_url_redirect_to_internal_address_is_blocked() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("redir.bin");
        let resp = b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest/meta-data/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            .to_vec();
        let (port, srv) = spawn_mock_http(vec![resp]).await;
        let url = reqwest::Url::parse(&format!("http://127.0.0.1:{port}/start")).unwrap();

        let err = fetch_url_into_path(url, &dest, "redir.bin", 1024 * 1024, true, || {})
            .await
            .expect_err("redirect into link-local metadata must be blocked");
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert!(!dest.exists());
        srv.abort();
    }

    #[test]
    fn chunked_upload_rejects_oversize_bounds_and_bad_sha256() {
        // total_size ceiling (2 GiB) and u64 overflow safety.
        let err = compute_total_chunks(MAX_CHUNKED_UPLOAD_BYTES + 1, 4 * 1024 * 1024).unwrap_err();
        assert_eq!(err.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(compute_total_chunks(u64::MAX, 4 * 1024 * 1024).is_err());
        assert_eq!(ok_or_panic(compute_total_chunks(0, 4 * 1024 * 1024)), 1);
        assert_eq!(ok_or_panic(compute_total_chunks(1, 4 * 1024 * 1024)), 1);
        assert_eq!(
            ok_or_panic(compute_total_chunks(8 * 1024 * 1024 + 1, 4 * 1024 * 1024)),
            3
        );

        // Chunk bounds.
        let chunk = 4 * 1024 * 1024usize;
        assert_eq!(ok_or_panic(validate_chunk_bounds(10, chunk, 0, 10)), 0);
        let err = validate_chunk_bounds(10, chunk, 0, 11).unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert_eq!(err.message, "chunk_exceeds_bounds");
        let err = validate_chunk_bounds(10, chunk, 1, 1).unwrap_err();
        assert_eq!(err.message, "chunk_exceeds_bounds");
        let err = validate_chunk_bounds(10, chunk, usize::MAX, 1).unwrap_err();
        assert_eq!(err.message, "chunk_exceeds_bounds");
        let err = validate_chunk_bounds(10, chunk, 0, chunk + 1).unwrap_err();
        assert_eq!(err.message, "chunk_exceeds_bounds");

        // sha256 hex validation.
        assert!(is_valid_sha256_hex(&"a".repeat(64)));
        assert!(!is_valid_sha256_hex(&"a".repeat(63)));
        assert!(!is_valid_sha256_hex(&"z".repeat(64)));

        // Streaming sha256 verification against the real temp part file.
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("x.part");
        std::fs::write(&part, b"hello").unwrap();
        let good = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        assert!(ok_or_panic(verify_file_sha256(&part, good)));
        assert!(ok_or_panic(verify_file_sha256(&part, &good.to_uppercase())));
        assert!(!ok_or_panic(verify_file_sha256(&part, &"0".repeat(64))));
    }

    #[test]
    fn trash_delete_handles_dangling_symlink_safely() {
        let root = tempfile::tempdir().unwrap();
        let trash = root.path().join(".trash");
        std::fs::create_dir_all(&trash).unwrap();
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), b"keep").unwrap();

        // Dangling symlink must be unlinked without touching the outside dir.
        let dangling = trash.join("dangling");
        std::os::unix::fs::symlink(outside.join("gone.txt"), &dangling).unwrap();
        remove_trash_entry(&dangling).unwrap();
        assert!(std::fs::symlink_metadata(&dangling).is_err());
        assert!(outside.join("keep.txt").exists());

        // Symlink to a real directory must be unlinked, never recursed into.
        let dirlink = trash.join("dirlink");
        std::os::unix::fs::symlink(&outside, &dirlink).unwrap();
        remove_trash_entry(&dirlink).unwrap();
        assert!(std::fs::symlink_metadata(&dirlink).is_err());
        assert!(outside.join("keep.txt").exists(), "target dir must survive");

        // Real directory is removed recursively; plain file removed too.
        let real_dir = trash.join("realdir");
        std::fs::create_dir_all(real_dir.join("nested")).unwrap();
        std::fs::write(real_dir.join("nested").join("f.txt"), b"x").unwrap();
        remove_trash_entry(&real_dir).unwrap();
        assert!(!real_dir.exists());

        let plain = trash.join("plain.txt");
        std::fs::write(&plain, b"x").unwrap();
        remove_trash_entry(&plain).unwrap();
        assert!(!plain.exists());
    }

    #[test]
    fn reserved_trash_rel_matches_only_trash_subtree() {
        assert!(is_reserved_trash_rel(".trash"));
        assert!(is_reserved_trash_rel(".trash/a.txt"));
        assert!(is_reserved_trash_rel(".trash/deep/a.txt"));
        assert!(!is_reserved_trash_rel(".trashcan"));
        assert!(!is_reserved_trash_rel("sub/.trash"));
        assert!(!is_reserved_trash_rel("notes.txt"));
    }
}
