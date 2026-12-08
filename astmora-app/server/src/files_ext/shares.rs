use std::{
    io::{Read as _, SeekFrom},
    path::{Path, PathBuf},
};

use axum::{
    body::{Body, Bytes},
    extract::{Extension, Path as AxumPath, Query},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
    Json,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::AsyncSeekExt as _;
use tokio_util::io::ReaderStream;

use crate::{
    domain::atomic_write_bytes,
    http::{
        files::{guess_mime, resolve_jailed_path},
        ApiError,
    },
};

use super::{
    store::{constant_time_str_eq, sha256_bytes, FileShareInternal, FileShareRecord},
    FileWorkbench,
};

const MAX_SHARE_UPLOAD_BYTES: usize = 100 * 1024 * 1024;
const MAX_SHARE_TEXT_PREVIEW: usize = 512 * 1024;

/// Path segments that must never be reachable through a public share subtree.
const SHARE_FORBIDDEN_SEGMENTS: [&str; 4] = [".git", ".trash", "node_modules", "target"];

#[derive(Debug, Deserialize)]
pub struct ListSharesQuery {
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateShareBody {
    pub path: String,
    #[serde(default = "default_share_mode")]
    pub mode: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default = "default_true")]
    pub allow_download: bool,
    #[serde(default)]
    pub allow_upload: bool,
    #[serde(default)]
    pub watermark: String,
    #[serde(default)]
    pub max_downloads: i64,
    #[serde(default)]
    pub expires_hours: Option<i64>,
}

fn default_share_mode() -> String {
    "view".to_owned()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct VerifyShareBody {
    #[serde(default)]
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub struct PublicShareSubpathQuery {
    #[serde(default)]
    pub subpath: String,
    #[serde(default)]
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub struct PublicShareUploadQuery {
    #[serde(default)]
    pub subpath: String,
    pub name: String,
    #[serde(default)]
    pub password: String,
}

pub async fn list_shares(
    Extension(wb): Extension<FileWorkbench>,
    Query(query): Query<ListSharesQuery>,
) -> Result<Json<Value>, ApiError> {
    let filter = query.path.trim();
    let shares = wb
        .store
        .list_shares(if filter.is_empty() {
            None
        } else {
            Some(filter)
        })
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "shares": shares })))
}

pub async fn create_share(
    Extension(wb): Extension<FileWorkbench>,
    Json(body): Json<CreateShareBody>,
) -> Result<Json<Value>, ApiError> {
    let (target_path, rel_path) = resolve_jailed_path(&wb.workspace_root, &body.path)?;
    if !target_path.exists() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "file_not_found"));
    }
    let mode = match body.mode.trim().to_ascii_lowercase().as_str() {
        "drop" | "upload" => "drop",
        "preview" => "preview",
        _ => "view",
    };
    let allow_upload = mode == "drop" || body.allow_upload;
    let allow_download = if mode == "drop" {
        false
    } else {
        body.allow_download
    };
    if allow_upload && !target_path.is_dir() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "upload share requires a directory path",
        ));
    }
    let share = wb
        .store
        .create_share(
            &rel_path,
            mode,
            &body.label,
            body.password.as_deref(),
            allow_download,
            allow_upload,
            &body.watermark,
            body.max_downloads,
            body.expires_hours,
        )
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({
        "ok": true,
        "share": share,
        "url": format!("/s/{}", share.token),
    })))
}

pub async fn revoke_share(
    Extension(wb): Extension<FileWorkbench>,
    AxumPath(token): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let revoked = wb
        .store
        .revoke_share(&token)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    if !revoked {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "share_not_found"));
    }
    Ok(Json(json!({ "ok": true, "token": token })))
}

fn load_valid_share(wb: &FileWorkbench, token: &str) -> Result<FileShareInternal, ApiError> {
    let Some(share) = wb
        .store
        .get_share_internal(token)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e))?
    else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "share_not_found"));
    };
    if share.record.revoked {
        return Err(ApiError::new(StatusCode::GONE, "share_revoked"));
    }
    if let Some(exp) = share.record.expires_at.as_deref() {
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(exp) {
            if dt.with_timezone(&Utc) <= Utc::now() {
                return Err(ApiError::new(StatusCode::GONE, "share_expired"));
            }
        }
    }
    Ok(share)
}

fn share_cookie_name(token: &str) -> String {
    let safe: String = token
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    format!("astmora_share_{safe}")
}

fn share_cookie_sig(share: &FileShareInternal) -> String {
    sha256_bytes(format!("{}:{}", share.record.token, share.password_hash).as_bytes())[..24]
        .to_owned()
}

fn extract_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let mut it = part.trim().splitn(2, '=');
        if it.next()?.trim() == name {
            return Some(it.next()?.trim());
        }
    }
    None
}

fn is_share_authorized(
    wb: &FileWorkbench,
    share: &FileShareInternal,
    headers: &HeaderMap,
    query_pw: &str,
) -> bool {
    if !share.record.has_password {
        return true;
    }
    let cname = share_cookie_name(&share.record.token);
    if let Some(cookie) = extract_cookie(headers, &cname) {
        if constant_time_str_eq(cookie, &share_cookie_sig(share)) {
            return true;
        }
    }
    if !query_pw.trim().is_empty() && wb.store.verify_share_password(share, query_pw) {
        return true;
    }
    if let Some(hdr) = headers
        .get("x-share-password")
        .and_then(|v| v.to_str().ok())
    {
        if wb.store.verify_share_password(share, hdr) {
            return true;
        }
    }
    false
}

/// Canonical absolute path of the shared root (already jailed inside `workspace_root`).
fn canonical_share_base(wb: &FileWorkbench, share: &FileShareRecord) -> Result<PathBuf, ApiError> {
    let (base_abs, _) = resolve_jailed_path(&wb.workspace_root, &share.path)?;
    base_abs
        .canonicalize()
        .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, "shared_target_missing"))
}

/// `starts_with` on raw strings lets `shared-secret` pass a `shared` prefix check; require a
/// real path-component boundary instead.
fn has_path_prefix(child: &str, base: &str) -> bool {
    base.is_empty() || child == base || child.starts_with(&format!("{base}/"))
}

fn resolve_share_target(
    wb: &FileWorkbench,
    share: &FileShareRecord,
    subpath: &str,
) -> Result<(PathBuf, String, bool), ApiError> {
    let (base_abs, base_rel) = resolve_jailed_path(&wb.workspace_root, &share.path)?;
    if !base_abs.exists() {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "shared_target_missing",
        ));
    }
    let canonical_base = canonical_share_base(wb, share)?;
    let clean_sub = subpath.trim().trim_matches('/');
    if clean_sub.is_empty() {
        return Ok((base_abs.clone(), base_rel, base_abs.is_dir()));
    }
    if !base_abs.is_dir() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "shared target is a single file",
        ));
    }
    // Second, independent jail: the shared subtree itself becomes the root, so a symlink that
    // stays inside the workspace but points at a sibling private directory (or a dangling
    // symlink) can never escape `canonical_base`.
    let (child_abs, child_rel_in_base) = resolve_jailed_path(&canonical_base, clean_sub)
        .map_err(|_| ApiError::new(StatusCode::FORBIDDEN, "path_escaped_share"))?;
    // Sensitive-segment check runs on the *normalized* relative path: `resolve_jailed_path`
    // folds `\` into `/`, so a raw `.git\config` would otherwise slip past a pre-check.
    if child_rel_in_base
        .split('/')
        .any(|seg| SHARE_FORBIDDEN_SEGMENTS.contains(&seg))
    {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "path_escaped_share"));
    }
    if std::fs::symlink_metadata(&child_abs).is_ok() {
        let canon_child = child_abs
            .canonicalize()
            .map_err(|_| ApiError::new(StatusCode::FORBIDDEN, "path_escaped_share"))?;
        if !canon_child.starts_with(&canonical_base) {
            return Err(ApiError::new(StatusCode::FORBIDDEN, "path_escaped_share"));
        }
    }
    let child_rel = if base_rel.is_empty() {
        child_rel_in_base
    } else if child_rel_in_base.is_empty() {
        base_rel.clone()
    } else {
        format!("{base_rel}/{child_rel_in_base}")
    };
    if !has_path_prefix(&child_rel, &base_rel) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "path_escaped_share"));
    }
    Ok((child_abs.clone(), child_rel, child_abs.is_dir()))
}

pub async fn public_share_meta(
    Extension(wb): Extension<FileWorkbench>,
    AxumPath(token): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<PublicShareSubpathQuery>,
) -> Result<Json<Value>, ApiError> {
    let share = load_valid_share(&wb, &token)?;
    let unlocked = is_share_authorized(&wb, &share, &headers, &query.password);
    let (base_abs, _, is_dir) = resolve_share_target(&wb, &share.record, "")?;
    let name = base_abs
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("共享文件")
        .to_owned();
    let size = if is_dir {
        0
    } else {
        std::fs::metadata(&base_abs).map(|m| m.len()).unwrap_or(0)
    };
    if unlocked {
        wb.store.increment_share_view(&token);
    }
    Ok(Json(json!({
        "token": share.record.token,
        "name": name,
        "label": share.record.label,
        "is_dir": is_dir,
        "size": size,
        "mode": share.record.mode,
        "has_password": share.record.has_password,
        "unlocked": unlocked,
        "allow_download": share.record.allow_download,
        "allow_upload": share.record.allow_upload,
        "watermark": share.record.watermark,
        "max_downloads": share.record.max_downloads,
        "download_count": share.record.download_count,
        "expires_at": share.record.expires_at,
    })))
}

pub async fn public_share_verify(
    Extension(wb): Extension<FileWorkbench>,
    AxumPath(token): AxumPath<String>,
    Json(body): Json<VerifyShareBody>,
) -> Result<Response, ApiError> {
    let share = load_valid_share(&wb, &token)?;
    if !wb.store.verify_share_password(&share, &body.password) {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "invalid_share_password",
        ));
    }
    let sig = share_cookie_sig(&share);
    // Use the DB-validated (and sanitized) token, never the raw path parameter.
    let cname = share_cookie_name(&share.record.token);
    let cookie = format!("{cname}={sig}; Path=/; HttpOnly; SameSite=Lax");
    let mut resp = Json(json!({ "ok": true })).into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    Ok(resp)
}

pub async fn public_share_list(
    Extension(wb): Extension<FileWorkbench>,
    AxumPath(token): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<PublicShareSubpathQuery>,
) -> Result<Json<Value>, ApiError> {
    let share = load_valid_share(&wb, &token)?;
    if !is_share_authorized(&wb, &share, &headers, &query.password) {
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "share_locked"));
    }
    if share.record.mode == "drop" {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "dropbox share does not allow browsing",
        ));
    }
    let (target_abs, _, is_dir) = resolve_share_target(&wb, &share.record, &query.subpath)?;
    if !is_dir {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "not a directory"));
    }
    let canonical_base = canonical_share_base(&wb, &share.record)?;
    let sub_prefix = query.subpath.trim().trim_matches('/');
    let mut items = Vec::new();
    let rd = std::fs::read_dir(&target_abs)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if SHARE_FORBIDDEN_SEGMENTS.contains(&name.as_str()) {
            continue;
        }
        let entry_path = entry.path();
        let Ok(link_meta) = std::fs::symlink_metadata(&entry_path) else {
            continue;
        };
        // Never follow symlinks blindly: only expose links that resolve back inside the
        // shared subtree; escaping or dangling links are silently hidden.
        let meta = if link_meta.file_type().is_symlink() {
            let Ok(canon) = entry_path.canonicalize() else {
                continue;
            };
            if !canon.starts_with(&canonical_base) {
                continue;
            }
            match std::fs::metadata(&entry_path) {
                Ok(m) => m,
                Err(_) => continue,
            }
        } else {
            link_meta
        };
        let entry_is_dir = meta.is_dir();
        let rel = if sub_prefix.is_empty() {
            name.clone()
        } else {
            format!("{sub_prefix}/{name}")
        };
        items.push(json!({
            "name": name,
            "subpath": rel,
            "kind": if entry_is_dir { "directory" } else { "file" },
            "size": if entry_is_dir { 0 } else { meta.len() },
        }));
    }
    items.sort_by(|a, b| {
        let ad = a["kind"] == "directory";
        let bd = b["kind"] == "directory";
        bd.cmp(&ad).then_with(|| {
            a["name"]
                .as_str()
                .unwrap_or("")
                .to_lowercase()
                .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
        })
    });
    Ok(Json(json!({
        "subpath": sub_prefix,
        "items": items,
    })))
}

pub async fn public_share_preview(
    Extension(wb): Extension<FileWorkbench>,
    AxumPath(token): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<PublicShareSubpathQuery>,
) -> Result<Json<Value>, ApiError> {
    let share = load_valid_share(&wb, &token)?;
    if !is_share_authorized(&wb, &share, &headers, &query.password) {
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "share_locked"));
    }
    if share.record.mode == "drop" {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "dropbox share"));
    }
    let (file_abs, _, is_dir) = resolve_share_target(&wb, &share.record, &query.subpath)?;
    if is_dir || !file_abs.is_file() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "not a file"));
    }
    let mime = guess_mime(&file_abs);
    let size = std::fs::metadata(&file_abs).map(|m| m.len()).unwrap_or(0);
    if mime.starts_with("image/") {
        return Ok(Json(json!({ "kind": "image", "mime": mime, "size": size })));
    }
    if mime == "application/pdf" {
        return Ok(Json(json!({ "kind": "pdf", "mime": mime, "size": size })));
    }
    if mime.starts_with("audio/") {
        return Ok(Json(json!({ "kind": "audio", "mime": mime, "size": size })));
    }
    if mime.starts_with("video/") {
        return Ok(Json(json!({ "kind": "video", "mime": mime, "size": size })));
    }
    // Bounded read: never load the whole file into memory (OOM on huge files).
    let mut bytes = Vec::new();
    let file = std::fs::File::open(&file_abs)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    file.take((MAX_SHARE_TEXT_PREVIEW + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let truncated = bytes.len() > MAX_SHARE_TEXT_PREVIEW;
    let slice = &bytes[..bytes.len().min(MAX_SHARE_TEXT_PREVIEW)];
    if let Some(text) = decode_share_preview_utf8(slice, truncated) {
        return Ok(Json(json!({
            "kind": "text",
            "content": text,
            "truncated": truncated,
            "size": size,
        })));
    }
    Ok(Json(
        json!({ "kind": "binary", "mime": mime, "size": size }),
    ))
}

/// Decode a (possibly truncated) preview slice. When our own 512 KiB cap split a multi-byte
/// UTF-8 character, trim back to the last valid boundary instead of misreporting `binary`.
fn decode_share_preview_utf8(slice: &[u8], truncated: bool) -> Option<String> {
    match std::str::from_utf8(slice) {
        Ok(text) => Some(text.to_owned()),
        Err(err) => {
            if truncated && err.error_len().is_none() {
                let valid = &slice[..err.valid_up_to()];
                std::str::from_utf8(valid).ok().map(str::to_owned)
            } else {
                None
            }
        }
    }
}

fn mime_base(mime: &str) -> String {
    mime.split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

/// Content types a browser will execute scripts from when rendered inline.
fn is_active_web_mime(mime: &str) -> bool {
    matches!(
        mime_base(mime).as_str(),
        "text/html"
            | "image/svg+xml"
            | "application/xhtml+xml"
            | "text/xml"
            | "application/xml"
            | "text/javascript"
            | "application/javascript"
            | "text/ecmascript"
    )
}

/// Read-only inline media the share page needs for previewing when downloads are disabled.
fn is_inline_preview_mime(mime: &str) -> bool {
    let base = mime_base(mime);
    if base == "image/svg+xml" {
        return false;
    }
    base.starts_with("image/")
        || base == "application/pdf"
        || base.starts_with("audio/")
        || base.starts_with("video/")
}

fn safe_content_disposition(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !c.is_control() && *c != '"' && *c != '\\')
        .collect();
    let cleaned = cleaned.trim();
    let cleaned = if cleaned.is_empty() {
        "download"
    } else {
        cleaned
    };
    format!("attachment; filename=\"{cleaned}\"")
}

pub async fn public_share_download(
    Extension(wb): Extension<FileWorkbench>,
    AxumPath(token): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<PublicShareSubpathQuery>,
) -> Result<Response, ApiError> {
    let share = load_valid_share(&wb, &token)?;
    if !is_share_authorized(&wb, &share, &headers, &query.password) {
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "share_locked"));
    }
    if share.record.mode == "drop" {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "dropbox share"));
    }
    let is_attachment = headers.get("x-share-download").is_some();
    let (file_abs, _, is_dir) = resolve_share_target(&wb, &share.record, &query.subpath)?;
    if is_dir || !file_abs.is_file() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "file_not_found"));
    }
    let meta = std::fs::metadata(&file_abs)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let total = meta.len();
    let mime = guess_mime(&file_abs);
    // Server-side enforcement of `allow_download = false`: without this, any client could
    // simply omit `x-share-download` and pull the raw bytes.
    if !share.record.allow_download {
        if is_attachment || !is_inline_preview_mime(mime) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "download_disabled_on_share",
            ));
        }
    }
    if share.record.max_downloads > 0 && share.record.download_count >= share.record.max_downloads {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "share_download_limit_reached",
        ));
    }
    let range_hdr = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let parsed_range = range_hdr
        .as_deref()
        .and_then(|r| parse_byte_range(r, total));
    // `Range: bytes=0-` must still consume a download, otherwise max_downloads is bypassable.
    // Mid-file seeks (start > 0, e.g. video scrubbing) stay free.
    if range_hdr.is_none() || parsed_range.map(|(start, _)| start == 0).unwrap_or(true) {
        let _ = wb.store.increment_share_download(&share.record.token);
    }

    let mut resp = serve_file_with_range(&file_abs, mime, total, range_hdr.as_deref()).await?;
    let out = resp.headers_mut();
    out.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    if is_active_web_mime(mime) {
        out.insert(
            "content-security-policy",
            HeaderValue::from_static("sandbox; default-src 'none'"),
        );
        out.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment"),
        );
    } else if is_attachment {
        let name = file_abs
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("download");
        if let Ok(v) = HeaderValue::from_str(&safe_content_disposition(name)) {
            out.insert(header::CONTENT_DISPOSITION, v);
        }
    }
    Ok(resp)
}

pub async fn serve_file_with_range(
    file_abs: &Path,
    mime: &str,
    total: u64,
    range_header: Option<&str>,
) -> Result<Response, ApiError> {
    let mut file = tokio::fs::File::open(file_abs)
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    if let Some(raw_range) = range_header {
        if let Some((start, end)) = parse_byte_range(raw_range, total) {
            let len = end - start + 1;
            file.seek(SeekFrom::Start(start))
                .await
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            let stream = ReaderStream::new(tokio::io::AsyncReadExt::take(file, len));
            return Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_TYPE, mime)
                .header("x-content-type-options", "nosniff")
                .header(header::ACCEPT_RANGES, "bytes")
                .header(header::CONTENT_LENGTH, len.to_string())
                .header(
                    header::CONTENT_RANGE,
                    format!("bytes {start}-{end}/{total}"),
                )
                .body(Body::from_stream(stream))
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()));
        }
    }

    let stream = ReaderStream::new(file);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header("x-content-type-options", "nosniff")
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, total.to_string())
        .body(Body::from_stream(stream))
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

fn parse_byte_range(raw: &str, total: u64) -> Option<(u64, u64)> {
    if total == 0 {
        return None;
    }
    let spec = raw.trim().strip_prefix("bytes=")?;
    let first = spec.split(',').next()?.trim();
    let (a, b) = first.split_once('-')?;
    if a.is_empty() {
        let suffix: u64 = b.trim().parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start: u64 = a.trim().parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if b.trim().is_empty() {
        total - 1
    } else {
        b.trim().parse::<u64>().ok()?.min(total - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

pub async fn public_share_upload(
    Extension(wb): Extension<FileWorkbench>,
    AxumPath(token): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<PublicShareUploadQuery>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    if body.len() > MAX_SHARE_UPLOAD_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "file_too_large",
        ));
    }
    let share = load_valid_share(&wb, &token)?;
    if !is_share_authorized(&wb, &share, &headers, &query.password) {
        return Err(ApiError::new(StatusCode::UNAUTHORIZED, "share_locked"));
    }
    if !share.record.allow_upload {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "upload_not_allowed_on_share",
        ));
    }
    let clean_name = query.name.trim().replace(['/', '\\', '\0'], "_");
    if clean_name.is_empty()
        || clean_name == "."
        || clean_name == ".."
        || SHARE_FORBIDDEN_SEGMENTS.contains(&clean_name.as_str())
    {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid_file_name"));
    }
    if share.record.mode == "drop" && !query.subpath.trim().trim_matches('/').is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "subpath_not_allowed_in_drop_mode",
        ));
    }
    let (target_dir, _, is_dir) = resolve_share_target(&wb, &share.record, &query.subpath)?;
    if !is_dir {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "target share is not a directory",
        ));
    }

    // `target_dir` is already jailed inside the shared subtree and `clean_name` carries no
    // separator, so `join` cannot escape; the collision check below is what keeps an existing
    // (possibly dangling) symlink from being written through.
    let mut dest = target_dir.join(&clean_name);
    // `exists()` follows symlinks and reports dangling ones as absent, which would let an
    // upload silently clobber a dangling link target.
    if std::fs::symlink_metadata(&dest).is_ok() {
        let stem = Path::new(&clean_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("upload");
        let ext = Path::new(&clean_name)
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| format!(".{s}"))
            .unwrap_or_default();
        dest = target_dir.join(format!("{stem}-{}{ext}", Utc::now().timestamp_millis()));
    }
    atomic_write_bytes(&dest, &body)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let stored_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&clean_name)
        .to_owned();
    Ok(Json(json!({
        "ok": true,
        "filename": stored_name,
        "size": body.len(),
    })))
}

pub async fn public_share_page(AxumPath(token): AxumPath<String>) -> Html<String> {
    let safe_token = token
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect::<String>();
    Html(render_share_html(&safe_token))
}

fn render_share_html(token: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>Astmora · 共享文件</title>
<style>
  :root {{ color-scheme: dark light; --bg: #0f1115; --card: #161a21; --border: #262c36; --text: #e6e8ec; --muted: #9aa3b2; --accent: #2d8b62; }}
  @media (prefers-color-scheme: light) {{
    :root {{ --bg: #f6f7f9; --card: #ffffff; --border: #e2e6ec; --text: #14181f; --muted: #646d7a; --accent: #227853; }}
  }}
  * {{ box-sizing: border-box; }}
  body {{ margin: 0; background: var(--bg); color: var(--text); font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; min-height: 100vh; }}
  .wrap {{ max-width: 920px; margin: 0 auto; padding: 24px 16px 48px; }}
  .card {{ background: var(--card); border: 1px solid var(--border); border-radius: 12px; padding: 20px; position: relative; overflow: hidden; }}
  .top {{ display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 12px; margin-bottom: 16px; padding-bottom: 14px; border-bottom: 1px solid var(--border); }}
  h1 {{ margin: 0; font-size: 17px; font-weight: 600; word-break: break-all; }}
  .meta {{ font-size: 12px; color: var(--muted); margin-top: 4px; }}
  .btn {{ display: inline-flex; align-items: center; gap: 6px; height: 34px; padding: 0 14px; border-radius: 8px; border: 1px solid var(--border); background: transparent; color: var(--text); font-size: 13px; cursor: pointer; text-decoration: none; }}
  .btn.primary {{ background: var(--accent); border-color: var(--accent); color: #fff; font-weight: 500; }}
  .btn:disabled {{ opacity: 0.5; cursor: not-allowed; }}
  input {{ height: 36px; padding: 0 12px; border-radius: 8px; border: 1px solid var(--border); background: var(--bg); color: var(--text); font-size: 14px; outline: none; }}
  .list {{ display: flex; flex-direction: column; divide-y: 1px solid var(--border); }}
  .row {{ display: flex; align-items: center; justify-content: space-between; padding: 10px 8px; border-bottom: 1px solid var(--border); font-size: 13.5px; cursor: pointer; }}
  .row:hover {{ background: rgba(127,127,127,0.08); }}
  pre {{ margin: 0; padding: 14px; border-radius: 8px; background: var(--bg); border: 1px solid var(--border); overflow: auto; max-height: 70vh; font-size: 12.5px; line-height: 1.55; white-space: pre-wrap; word-break: break-word; }}
  .drop {{ border: 2px dashed var(--border); border-radius: 10px; padding: 28px; text-align: center; color: var(--muted); cursor: pointer; margin-top: 12px; }}
  .drop.drag {{ border-color: var(--accent); color: var(--text); }}
  .wm {{ pointer-events: none; position: fixed; inset: 0; display: grid; grid-template-columns: repeat(3, 1fr); place-items: center; opacity: 0.08; font-size: 18px; font-weight: 600; transform: rotate(-22deg); user-select: none; z-index: 40; }}
  .err {{ color: #f87171; font-size: 13px; }}
</style>
</head>
<body>
<div id="wm" class="wm" style="display:none"></div>
<div class="wrap">
  <div class="card" id="root">正在加载共享信息…</div>
</div>
<script>
const TOKEN = {token_json};
const API = '/api/public/shares/' + encodeURIComponent(TOKEN);
let state = {{ meta: null, subpath: '', selectedSubpath: '' }};

function fmtSize(n) {{
  if (n < 1024) return n + ' B';
  if (n < 1048576) return (n/1024).toFixed(1) + ' KB';
  return (n/1048576).toFixed(1) + ' MB';
}}
function esc(s) {{
  return String(s).replace(/[&<>"']/g, c => ({{'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}}[c]));
}}
async function init() {{
  const res = await fetch(API + '/meta');
  if (!res.ok) {{
    document.getElementById('root').innerHTML = '<p class="err">共享链接不存在、已过期或已被撤回。</p>';
    return;
  }}
  state.meta = await res.json();
  if (state.meta.watermark) {{
    const wm = document.getElementById('wm');
    wm.style.display = 'grid';
    wm.innerHTML = Array(9).fill('<span>' + esc(state.meta.watermark) + '</span>').join('');
  }}
  render();
}}
async function unlock(ev) {{
  ev.preventDefault();
  const pw = document.getElementById('pw').value;
  const res = await fetch(API + '/verify', {{
    method: 'POST',
    headers: {{ 'content-type': 'application/json' }},
    body: JSON.stringify({{ password: pw }})
  }});
  if (!res.ok) {{
    document.getElementById('pw-err').textContent = '提取码不正确';
    return;
  }}
  await init();
}}
async function render() {{
  const m = state.meta;
  const root = document.getElementById('root');
  if (!m.unlocked) {{
    root.innerHTML = `<h1>${{esc(m.label || m.name)}}</h1>
      <p class="meta">此共享受提取码保护，请输入提取码继续。</p>
      <form onsubmit="unlock(event)" style="display:flex;gap:8px;margin-top:14px;flex-wrap:wrap">
        <input id="pw" type="password" placeholder="输入提取码" autofocus required />
        <button class="btn primary" type="submit">解锁</button>
      </form>
      <p id="pw-err" class="err"></p>`;
    return;
  }}
  const dlSub = m.is_dir ? state.selectedSubpath : '';
  const canDl = m.allow_download && m.mode !== 'drop' && (!m.is_dir || dlSub);
  const dlHref = API + '/download?subpath=' + encodeURIComponent(dlSub);
  let header = `<div class="top">
    <div>
      <h1>${{esc(m.label || m.name)}}</h1>
      <div class="meta">${{m.mode === 'drop' ? '文件收集箱（仅上传）' : m.is_dir ? '共享目录' : fmtSize(m.size)}}</div>
    </div>
    <div style="display:flex;gap:8px;flex-wrap:wrap">
      ${{canDl ? `<a class="btn primary" href="${{dlHref}}" download>下载</a>` : ''}}
    </div>
  </div>`;
  if (m.mode === 'drop') {{
    root.innerHTML = header + renderUploadBox();
    bindUploadBox();
    return;
  }}
  if (m.is_dir) {{
    const lr = await fetch(API + '/list?subpath=' + encodeURIComponent(state.subpath));
    const ld = await lr.json();
    let html = header;
    if (state.subpath) {{
      html += `<div style="margin-bottom:8px"><button class="btn" onclick="goUp()">返回上级</button> <span class="meta">${{esc(state.subpath)}}</span></div>`;
    }}
    html += '<div class="list">';
    for (const it of (ld.items || [])) {{
      html += `<div class="row" data-subpath="${{esc(it.subpath)}}" data-kind="${{esc(it.kind)}}">
        <span>${{it.kind === 'directory' ? '📁 ' : '📄 '}}${{esc(it.name)}}</span>
        <span class="meta">${{it.kind === 'directory' ? '文件夹' : fmtSize(it.size)}}</span>
      </div>`;
    }}
    html += '</div>';
    if (state.selectedSubpath) {{
      html += '<div id="preview-box" style="margin-top:16px"></div>';
    }}
    if (m.allow_upload) {{
      html += renderUploadBox();
    }}
    root.innerHTML = html;
    const listEl = root.querySelector('.list');
    if (listEl) {{
      listEl.addEventListener('click', (ev) => {{
        const row = ev.target && ev.target.closest ? ev.target.closest('.row') : null;
        if (!row || !listEl.contains(row)) return;
        openEntry(row.dataset.subpath || '', row.dataset.kind || '');
      }});
    }}
    if (m.allow_upload) bindUploadBox();
    if (state.selectedSubpath) await loadPreview(state.selectedSubpath);
  }} else {{
    root.innerHTML = header + '<div id="preview-box">正在加载预览…</div>';
    await loadPreview('');
  }}
}}
function renderUploadBox() {{
  return `<div id="dropzone" class="drop">
    <p style="margin:0 0 8px">拖拽文件到此处，或点击选择文件上传到此共享目录</p>
    <input id="filepick" type="file" multiple style="display:none" />
    <button class="btn primary" type="button" onclick="document.getElementById('filepick').click()">选择文件上传</button>
    <p id="up-status" class="meta" style="margin-top:10px"></p>
  </div>`;
}}
function bindUploadBox() {{
  const dz = document.getElementById('dropzone');
  const fp = document.getElementById('filepick');
  if (!dz || !fp) return;
  const doUpload = async (files) => {{
    const st = document.getElementById('up-status');
    let ok = 0;
    for (const f of files) {{
      st.textContent = `正在上传 ${{f.name}}...`;
      const res = await fetch(API + '/upload?subpath=' + encodeURIComponent(state.subpath) + '&name=' + encodeURIComponent(f.name), {{
        method: 'POST',
        headers: {{ 'content-type': 'application/octet-stream' }},
        body: f
      }});
      if (res.ok) ok++;
    }}
    st.textContent = `已上传 ${{ok}}/${{files.length}} 个文件`;
    if (state.meta.mode !== 'drop') render();
  }};
  fp.onchange = (e) => e.target.files?.length && doUpload(Array.from(e.target.files));
  dz.ondragover = (e) => {{ e.preventDefault(); dz.classList.add('drag'); }};
  dz.ondragleave = () => dz.classList.remove('drag');
  dz.ondrop = (e) => {{ e.preventDefault(); dz.classList.remove('drag'); if (e.dataTransfer?.files?.length) doUpload(Array.from(e.dataTransfer.files)); }};
}}
function goUp() {{
  const parts = state.subpath.split('/').filter(Boolean);
  parts.pop();
  state.subpath = parts.join('/');
  state.selectedSubpath = '';
  render();
}}
function openEntry(sub, kind) {{
  if (kind === 'directory') {{ state.subpath = sub; state.selectedSubpath = ''; render(); }}
  else {{ state.selectedSubpath = sub; render(); }}
}}
async function loadPreview(sub) {{
  const box = document.getElementById('preview-box');
  if (!box) return;
  const r = await fetch(API + '/preview?subpath=' + encodeURIComponent(sub));
  if (!r.ok) {{ box.innerHTML = '<p class="meta">无法预览该文件</p>'; return; }}
  const d = await r.json();
  const src = API + '/download?subpath=' + encodeURIComponent(sub);
  if (d.kind === 'image') box.innerHTML = `<img src="${{src}}" style="max-width:100%;max-height:70vh;border-radius:8px" />`;
  else if (d.kind === 'pdf') box.innerHTML = `<iframe src="${{src}}" style="width:100%;height:70vh;border:0;border-radius:8px;background:#fff"></iframe>`;
  else if (d.kind === 'audio') box.innerHTML = `<audio controls src="${{src}}" style="width:100%"></audio>`;
  else if (d.kind === 'video') box.innerHTML = `<video controls src="${{src}}" style="max-width:100%;max-height:70vh"></video>`;
  else if (d.kind === 'text') box.innerHTML = `<pre>${{esc(d.content)}}</pre>`;
  else box.innerHTML = '<p class="meta">该文件格式暂不支持在线预览，请点击右上角下载。</p>';
}}
init();
</script>
</body>
</html>"#,
        token_json = serde_json::to_string(token).unwrap_or_else(|_| "\"\"".into())
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigStore;

    struct Fixture {
        _dir: tempfile::TempDir,
        wb: FileWorkbench,
        root: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("workspace");
        std::fs::create_dir_all(&root).expect("create workspace");
        let wb = FileWorkbench::open(
            dir.path().join("data"),
            root.clone(),
            dir.path().join("vault"),
            ConfigStore::in_memory().expect("in-memory config"),
        )
        .expect("open workbench");
        Fixture {
            _dir: dir,
            wb,
            root,
        }
    }

    fn make_share(
        fx: &Fixture,
        path: &str,
        mode: &str,
        allow_download: bool,
        allow_upload: bool,
        max_downloads: i64,
    ) -> FileShareRecord {
        fx.wb
            .store
            .create_share(
                path,
                mode,
                "label",
                None,
                allow_download,
                allow_upload,
                "",
                max_downloads,
                None,
            )
            .expect("create share")
    }

    fn sub_q(subpath: &str) -> Query<PublicShareSubpathQuery> {
        Query(PublicShareSubpathQuery {
            subpath: subpath.to_owned(),
            password: String::new(),
        })
    }

    fn upload_q(subpath: &str, name: &str) -> Query<PublicShareUploadQuery> {
        Query(PublicShareUploadQuery {
            subpath: subpath.to_owned(),
            name: name.to_owned(),
            password: String::new(),
        })
    }

    /// `ApiError` is not `Debug`, so `expect`/`expect_err` cannot be used on handler results.
    fn must_ok<T>(res: Result<T, ApiError>, ctx: &str) -> T {
        match res {
            Ok(v) => v,
            Err(e) => panic!("{ctx}: unexpected error {} {}", e.status, e.message),
        }
    }

    fn must_err<T>(res: Result<T, ApiError>, ctx: &str) -> ApiError {
        match res {
            Ok(_) => panic!("{ctx}: expected an error"),
            Err(e) => e,
        }
    }

    #[test]
    fn resolve_share_target_blocks_symlink_escape_and_forbidden_segments() {
        let fx = fixture();
        let shared = fx.root.join("shared");
        std::fs::create_dir_all(shared.join(".git")).expect("create shared");
        std::fs::create_dir_all(fx.root.join("private")).expect("create private");
        std::fs::write(fx.root.join("private/secret.txt"), "secret").expect("write secret");
        std::fs::write(shared.join("ok.txt"), "ok").expect("write ok");
        std::os::unix::fs::symlink(fx.root.join("private/secret.txt"), shared.join("leak.txt"))
            .expect("symlink leak");
        std::os::unix::fs::symlink(fx.root.join("nowhere"), shared.join("dangling.txt"))
            .expect("symlink dangling");

        let rec = make_share(&fx, "shared", "view", true, false, 0);

        for bad in [
            "leak.txt",
            "dangling.txt",
            ".git/config",
            ".git\\config",
            ".trash\\item",
        ] {
            let err = must_err(resolve_share_target(&fx.wb, &rec, bad), "must be blocked");
            assert_eq!(err.status, StatusCode::FORBIDDEN, "case {bad}");
            assert_eq!(err.message, "path_escaped_share", "case {bad}");
        }

        let (abs, rel, is_dir) = must_ok(
            resolve_share_target(&fx.wb, &rec, "ok.txt"),
            "legit child allowed",
        );
        assert!(!is_dir);
        assert_eq!(rel, "shared/ok.txt");
        assert!(abs.ends_with("ok.txt"));
    }

    #[tokio::test]
    async fn public_share_list_hides_escaping_and_dangling_symlinks() {
        let fx = fixture();
        let shared = fx.root.join("shared");
        std::fs::create_dir_all(&shared).expect("create shared");
        std::fs::create_dir_all(fx.root.join("private")).expect("create private");
        std::fs::write(fx.root.join("private/secret.txt"), "secret").expect("write secret");
        std::fs::write(shared.join("ok.txt"), "ok").expect("write ok");
        std::os::unix::fs::symlink(fx.root.join("private/secret.txt"), shared.join("leak.txt"))
            .expect("symlink leak");
        std::os::unix::fs::symlink(fx.root.join("nowhere"), shared.join("dangling.txt"))
            .expect("symlink dangling");

        let rec = make_share(&fx, "shared", "view", true, false, 0);
        let Json(body) = must_ok(
            public_share_list(
                Extension(fx.wb.clone()),
                AxumPath(rec.token.clone()),
                HeaderMap::new(),
                sub_q(""),
            )
            .await,
            "list ok",
        );
        let names: Vec<String> = body["items"]
            .as_array()
            .expect("items array")
            .iter()
            .map(|it| it["name"].as_str().unwrap_or_default().to_owned())
            .collect();
        assert!(names.contains(&"ok.txt".to_owned()), "got {names:?}");
        assert!(!names.contains(&"leak.txt".to_owned()), "got {names:?}");
        assert!(!names.contains(&"dangling.txt".to_owned()), "got {names:?}");
    }

    #[tokio::test]
    async fn public_share_download_enforces_allow_download_and_counts_range_zero() {
        let fx = fixture();
        std::fs::write(fx.root.join("note.txt"), "hello").expect("write note");
        std::fs::write(fx.root.join("pic.png"), b"\x89PNG\r\n").expect("write png");

        let locked = make_share(&fx, "note.txt", "view", false, false, 0);
        let err = must_err(
            public_share_download(
                Extension(fx.wb.clone()),
                AxumPath(locked.token.clone()),
                HeaderMap::new(),
                sub_q(""),
            )
            .await,
            "text download must be blocked",
        );
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert_eq!(err.message, "download_disabled_on_share");

        let mut hdr = HeaderMap::new();
        hdr.insert("x-share-download", HeaderValue::from_static("1"));
        let err = must_err(
            public_share_download(
                Extension(fx.wb.clone()),
                AxumPath(locked.token.clone()),
                hdr,
                sub_q(""),
            )
            .await,
            "attachment must be blocked",
        );
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert_eq!(err.message, "download_disabled_on_share");

        let img = make_share(&fx, "pic.png", "view", false, false, 0);
        let resp = must_ok(
            public_share_download(
                Extension(fx.wb.clone()),
                AxumPath(img.token.clone()),
                HeaderMap::new(),
                sub_q(""),
            )
            .await,
            "inline image preview allowed",
        );
        assert_eq!(resp.status(), StatusCode::OK);

        let limited = make_share(&fx, "note.txt", "view", true, false, 1);
        let mut range_hdr = HeaderMap::new();
        range_hdr.insert(header::RANGE, HeaderValue::from_static("bytes=0-"));
        let first = must_ok(
            public_share_download(
                Extension(fx.wb.clone()),
                AxumPath(limited.token.clone()),
                range_hdr.clone(),
                sub_q(""),
            )
            .await,
            "first range download ok",
        );
        assert_eq!(first.status(), StatusCode::PARTIAL_CONTENT);

        let err = must_err(
            public_share_download(
                Extension(fx.wb.clone()),
                AxumPath(limited.token.clone()),
                range_hdr,
                sub_q(""),
            )
            .await,
            "second range download must hit limit",
        );
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert_eq!(err.message, "share_download_limit_reached");
    }

    #[tokio::test]
    async fn public_share_download_sandboxes_active_web_mime() {
        let fx = fixture();
        std::fs::write(fx.root.join("x.html"), "<script>alert(1)</script>").expect("write html");
        std::fs::write(fx.root.join("x.svg"), "<svg onload=alert(1)/>").expect("write svg");

        for name in ["x.html", "x.svg"] {
            let rec = make_share(&fx, name, "view", true, false, 0);
            let resp = must_ok(
                public_share_download(
                    Extension(fx.wb.clone()),
                    AxumPath(rec.token.clone()),
                    HeaderMap::new(),
                    sub_q(""),
                )
                .await,
                "download ok",
            );
            let headers = resp.headers();
            assert_eq!(
                headers
                    .get("x-content-type-options")
                    .and_then(|v| v.to_str().ok()),
                Some("nosniff"),
                "{name}"
            );
            assert_eq!(
                headers
                    .get("content-security-policy")
                    .and_then(|v| v.to_str().ok()),
                Some("sandbox; default-src 'none'"),
                "{name}"
            );
            assert_eq!(
                headers
                    .get(header::CONTENT_DISPOSITION)
                    .and_then(|v| v.to_str().ok()),
                Some("attachment"),
                "{name}"
            );
        }
    }

    #[test]
    fn render_share_html_uses_data_attributes_instead_of_inline_onclick() {
        let html = render_share_html("tok123");
        assert!(!html.contains("onclick=\"openEntry("));
        assert!(html.contains("data-subpath="));
        assert!(html.contains("data-kind="));
        assert!(html.contains("addEventListener('click'"));
    }

    #[tokio::test]
    async fn public_share_preview_is_bounded_and_keeps_split_multibyte_text() {
        let fx = fixture();
        let big = "中".repeat(200_000); // 600 KB > 512 KiB cap; cap splits a 3-byte char
        std::fs::write(fx.root.join("big.log"), &big).expect("write big log");
        let rec = make_share(&fx, "big.log", "view", true, false, 0);

        let Json(body) = must_ok(
            public_share_preview(
                Extension(fx.wb.clone()),
                AxumPath(rec.token.clone()),
                HeaderMap::new(),
                sub_q(""),
            )
            .await,
            "preview ok",
        );
        assert_eq!(body["kind"], "text");
        assert_eq!(body["truncated"], true);
        let content = body["content"].as_str().expect("content string");
        assert!(content.len() <= MAX_SHARE_TEXT_PREVIEW);
        assert!(content.ends_with('中'));

        assert!(decode_share_preview_utf8(&[0xFF, 0xFE], false).is_none());
        assert_eq!(
            decode_share_preview_utf8("你好".as_bytes(), false).as_deref(),
            Some("你好")
        );
    }

    #[tokio::test]
    async fn public_share_upload_blocks_drop_subpath_and_keeps_dangling_symlink() {
        let fx = fixture();
        let inbox = fx.root.join("inbox");
        std::fs::create_dir_all(&inbox).expect("create inbox");
        let rec = make_share(&fx, "inbox", "drop", false, true, 0);

        let err = must_err(
            public_share_upload(
                Extension(fx.wb.clone()),
                AxumPath(rec.token.clone()),
                HeaderMap::new(),
                upload_q("sub", "a.txt"),
                Bytes::from_static(b"x"),
            )
            .await,
            "drop mode must reject subpath",
        );
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert_eq!(err.message, "subpath_not_allowed_in_drop_mode");

        let err = must_err(
            public_share_upload(
                Extension(fx.wb.clone()),
                AxumPath(rec.token.clone()),
                HeaderMap::new(),
                upload_q("", ".trash"),
                Bytes::from_static(b"x"),
            )
            .await,
            "reserved name must be rejected",
        );
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
        assert_eq!(err.message, "invalid_file_name");

        let target = fx.root.join("missing-target");
        std::os::unix::fs::symlink(&target, inbox.join("dup.txt")).expect("dangling symlink");
        let Json(body) = must_ok(
            public_share_upload(
                Extension(fx.wb.clone()),
                AxumPath(rec.token.clone()),
                HeaderMap::new(),
                upload_q("", "dup.txt"),
                Bytes::from_static(b"payload"),
            )
            .await,
            "upload ok",
        );
        let stored = body["filename"].as_str().expect("filename").to_owned();
        assert_ne!(stored, "dup.txt");
        assert!(std::fs::symlink_metadata(inbox.join("dup.txt"))
            .expect("link still present")
            .file_type()
            .is_symlink());
        assert!(!target.exists(), "dangling link target must stay untouched");
    }
}
