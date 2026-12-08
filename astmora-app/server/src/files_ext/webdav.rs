use std::path::{Component, Path, PathBuf};

use axum::{
    body::Body,
    extract::{Extension, Request},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use base64::Engine as _;
use chrono::{DateTime, Utc};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;
use uuid::Uuid;

use crate::http::{
    files::{file_revision, guess_mime, resolve_jailed_path},
    ApiError,
};

use super::{store::constant_time_str_eq, FileWorkbench};

pub const INTERNAL_WEBDAV_KEY: &str = "__astmora.webdav";
const MAX_WEBDAV_UPLOAD_BYTES: usize = 256 * 1024 * 1024;
/// Hard cap on the number of `<D:response>` entries emitted by a single PROPFIND.
const MAX_PROPFIND_ENTRIES: usize = 10_000;
/// Prefix of the same-directory temp files used by streaming `PUT`.
const DAV_TMP_PREFIX: &str = ".astmora-dav-tmp-";
/// Streaming read chunk size for `GET`.
const DAV_STREAM_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WebDavConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_dav_user")]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default = "default_true")]
    pub mount_library: bool,
}

fn default_dav_user() -> String {
    "astmora".to_owned()
}

fn default_true() -> bool {
    true
}

impl Default for WebDavConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            username: default_dav_user(),
            password: String::new(),
            read_only: false,
            mount_library: true,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct UpdateWebDavInput {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub read_only: Option<bool>,
    #[serde(default)]
    pub mount_library: Option<bool>,
    #[serde(default)]
    pub regenerate_password: bool,
}

pub fn load_webdav_config(wb: &FileWorkbench) -> WebDavConfig {
    wb.config
        .load_internal_json::<WebDavConfig>(INTERNAL_WEBDAV_KEY)
        .ok()
        .flatten()
        .unwrap_or_default()
}

pub async fn get_webdav_config(Extension(wb): Extension<FileWorkbench>) -> Json<Value> {
    let cfg = load_webdav_config(&wb);
    Json(json!({
        "enabled": cfg.enabled,
        "username": cfg.username,
        "password": cfg.password,
        "read_only": cfg.read_only,
        "mount_library": cfg.mount_library,
        "mount_path": "/dav/",
    }))
}

pub async fn update_webdav_config(
    Extension(wb): Extension<FileWorkbench>,
    Json(input): Json<UpdateWebDavInput>,
) -> Result<Json<Value>, ApiError> {
    let mut cfg = load_webdav_config(&wb);
    if let Some(enabled) = input.enabled {
        cfg.enabled = enabled;
    }
    if let Some(u) = input.username {
        let trimmed = u.trim();
        if !trimmed.is_empty() {
            // HTTP Basic Auth splits on the first ':' — a username containing ':' (or any
            // control character) would make the mount permanently unusable.
            if trimmed.contains(':') || trimmed.chars().any(|c| c.is_control()) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "webdav username must not contain ':' or control characters",
                ));
            }
            cfg.username = trimmed.to_owned();
        }
    }
    if input.regenerate_password {
        cfg.password = Uuid::new_v4().simple().to_string()[..16].to_owned();
    } else if let Some(p) = input.password {
        cfg.password = p.trim().to_owned();
    }
    if cfg.enabled && cfg.password.is_empty() {
        cfg.password = Uuid::new_v4().simple().to_string()[..16].to_owned();
    }
    if let Some(ro) = input.read_only {
        cfg.read_only = ro;
    }
    if let Some(ml) = input.mount_library {
        cfg.mount_library = ml;
    }
    wb.config
        .save_internal_json(
            INTERNAL_WEBDAV_KEY,
            "Persisted Astmora WebDAV mount configuration",
            &cfg,
        )
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(json!({
        "enabled": cfg.enabled,
        "username": cfg.username,
        "password": cfg.password,
        "read_only": cfg.read_only,
        "mount_library": cfg.mount_library,
        "mount_path": "/dav/",
    })))
}

fn verify_basic_auth(headers: &HeaderMap, cfg: &WebDavConfig) -> bool {
    // An empty password must never authenticate, regardless of the presented scheme.
    if cfg.password.is_empty() {
        return false;
    }
    let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    if let Some(b64) = auth
        .strip_prefix("Basic ")
        .or_else(|| auth.strip_prefix("basic "))
    {
        let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) else {
            return false;
        };
        let Ok(pair) = String::from_utf8(decoded) else {
            return false;
        };
        let Some((u, p)) = pair.split_once(':') else {
            return false;
        };
        // Non-short-circuit `&` so the password comparison always runs (no username
        // existence side channel via timing).
        return constant_time_str_eq(u, &cfg.username) & constant_time_str_eq(p, &cfg.password);
    }
    if let Some(tok) = auth
        .strip_prefix("Bearer ")
        .or_else(|| auth.strip_prefix("bearer "))
    {
        return constant_time_str_eq(tok.trim(), &cfg.password);
    }
    false
}

enum DavScope {
    VirtualRoot,
    Workspace { abs: PathBuf, rel: String },
    Media { abs: PathBuf, rel: String },
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn sanitize_rel_parts(raw: &str) -> Result<Vec<String>, StatusCode> {
    let decoded = percent_decode(raw);
    // NUL and backslash (including their `%00` / `%5C` encoded forms) are rejected outright:
    // they are the classic path-confusion / truncation vectors on both POSIX and Windows.
    if decoded.contains('\0') || decoded.contains('\\') {
        return Err(StatusCode::FORBIDDEN);
    }
    let trimmed = decoded.trim_matches('/');
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(s) => out.push(s.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(StatusCode::FORBIDDEN);
            }
        }
    }
    Ok(out)
}

/// `.trash` (and everything under it) is the server-owned recycle bin: never writable via DAV.
fn is_protected_trash_rel(rel: &str) -> bool {
    rel == ".trash" || rel.starts_with(".trash/")
}

fn resolve_dav_target(
    wb: &FileWorkbench,
    cfg: &WebDavConfig,
    uri_path: &str,
) -> Result<DavScope, StatusCode> {
    let path_only = uri_path.split('?').next().unwrap_or("");
    let path_only = path_only.split('#').next().unwrap_or("");
    // Strict prefix: anything outside `/dav` / `/dav/...` is rejected instead of being
    // silently reinterpreted as a relative DAV path.
    let stripped = if path_only == "/dav" {
        ""
    } else if let Some(rest) = path_only.strip_prefix("/dav/") {
        rest
    } else {
        return Err(StatusCode::FORBIDDEN);
    };
    let stripped = stripped.trim_start_matches('/');
    let parts = sanitize_rel_parts(stripped)?;
    if parts.is_empty() {
        return Ok(DavScope::VirtualRoot);
    }
    match parts[0].as_str() {
        "workspace" => {
            let rel = parts[1..].join("/");
            let (abs, clean_rel) =
                resolve_jailed_path(&wb.workspace_root, &rel).map_err(|_| StatusCode::FORBIDDEN)?;
            Ok(DavScope::Workspace {
                abs,
                rel: clean_rel,
            })
        }
        "media" if cfg.mount_library => {
            let rel = parts[1..].join("/");
            let (abs, clean_rel) = resolve_jailed_path(&wb.library_vault_root, &rel)
                .map_err(|_| StatusCode::FORBIDDEN)?;
            Ok(DavScope::Media {
                abs,
                rel: clean_rel,
            })
        }
        _ => Err(StatusCode::NOT_FOUND),
    }
}

/// Extract the path component of an RFC 4918 `Destination` header.
fn parse_destination_path(dest_hdr: &str) -> Result<String, StatusCode> {
    let trimmed = dest_hdr.trim();
    // An absolute path is taken verbatim: a `?redirect=http://evil.com/...` query string
    // must never be mistaken for a scheme://authority form.
    let path_part = if trimmed.starts_with('/') {
        trimmed
    } else {
        match trimmed.find("://") {
            Some(idx) => {
                let scheme = &trimmed[..idx];
                if scheme.is_empty()
                    || !scheme
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
                {
                    return Err(StatusCode::BAD_REQUEST);
                }
                let rest = &trimmed[idx + 3..];
                match rest.find('/') {
                    Some(i) => &rest[i..],
                    None => return Err(StatusCode::BAD_REQUEST),
                }
            }
            None => return Err(StatusCode::BAD_REQUEST),
        }
    };
    let path_only = path_part.split('?').next().unwrap_or("");
    let path_only = path_only.split('#').next().unwrap_or("");
    Ok(path_only.to_owned())
}

fn xml_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn encode_href_path(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for seg in raw.split('/') {
        if seg.is_empty() {
            continue;
        }
        out.push('/');
        for b in seg.as_bytes() {
            if b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~') {
                out.push(*b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    if raw.ends_with('/') {
        out.push('/');
    }
    if out.is_empty() {
        "/".to_owned()
    } else {
        out
    }
}

fn prop_response_xml(
    href: &str,
    is_dir: bool,
    size: u64,
    modified: Option<DateTime<Utc>>,
) -> String {
    let enc_href = encode_href_path(href);
    let mtime = modified
        .unwrap_or_else(Utc::now)
        .format("%a, %d %b %Y %H:%M:%S GMT")
        .to_string();
    let res_type = if is_dir {
        "<D:resourcetype><D:collection/></D:resourcetype>"
    } else {
        "<D:resourcetype/>"
    };
    let len_tag = if is_dir {
        String::new()
    } else {
        format!("<D:getcontentlength>{size}</D:getcontentlength>")
    };
    format!(
        "<D:response>\
         <D:href>{}</D:href>\
         <D:propstat>\
           <D:prop>{}{}<D:getlastmodified>{}</D:getlastmodified></D:prop>\
           <D:status>HTTP/1.1 200 OK</D:status>\
         </D:propstat>\
         </D:response>",
        xml_escape(&enc_href),
        res_type,
        len_tag,
        xml_escape(&mtime),
    )
}

/// Attach same-origin XSS sandboxing headers to every `GET` / `HEAD` payload.
fn with_sandbox_headers(mut resp: Response) -> Response {
    let h = resp.headers_mut();
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        "content-security-policy",
        HeaderValue::from_static("sandbox; default-src 'none'"),
    );
    resp
}

/// True when appending `chunk` bytes to `written` would exceed the upload cap.
fn upload_limit_exceeded(written: usize, chunk: usize) -> bool {
    written.saturating_add(chunk) > MAX_WEBDAV_UPLOAD_BYTES
}

/// RAII cleanup for the same-directory temp file used by streaming `PUT`.
struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn defuse(&mut self) {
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

pub async fn handle_webdav(Extension(wb): Extension<FileWorkbench>, req: Request) -> Response {
    let cfg = load_webdav_config(&wb);
    if !cfg.enabled {
        return (StatusCode::NOT_FOUND, "WebDAV disabled").into_response();
    }
    if !verify_basic_auth(req.headers(), &cfg) {
        return Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .header(header::WWW_AUTHENTICATE, r#"Basic realm="Astmora WebDAV""#)
            .body(Body::from("Unauthorized"))
            .unwrap_or_else(|_| StatusCode::UNAUTHORIZED.into_response());
    }

    let method = req.method().clone();
    let uri_path = req.uri().path().to_owned();
    let headers = req.headers().clone();

    if method == Method::OPTIONS {
        return Response::builder()
            .status(StatusCode::OK)
            // RFC 4918 Class 1 only — we do not implement the Class 2 locking protocol.
            .header("DAV", "1")
            .header(
                header::ALLOW,
                "OPTIONS, GET, HEAD, PUT, DELETE, MKCOL, MOVE, COPY, PROPFIND",
            )
            .header("MS-Author-Via", "DAV")
            .body(Body::empty())
            .unwrap_or_else(|_| StatusCode::OK.into_response());
    }

    let scope = match resolve_dav_target(&wb, &cfg, &uri_path) {
        Ok(s) => s,
        Err(st) => return (st, "Invalid WebDAV path").into_response(),
    };

    match method.as_str() {
        "PROPFIND" => {
            let depth = headers
                .get("depth")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("1")
                .trim();
            let mut items = Vec::new();
            let (abs, rel, prefix) = match scope {
                DavScope::VirtualRoot => {
                    items.push(prop_response_xml("/dav/", true, 0, None));
                    if depth != "0" {
                        items.push(prop_response_xml("/dav/workspace/", true, 0, None));
                        if cfg.mount_library {
                            items.push(prop_response_xml("/dav/media/", true, 0, None));
                        }
                    }
                    let xml = format!(
                        r#"<?xml version="1.0" encoding="utf-8"?><D:multistatus xmlns:D="DAV:">{}</D:multistatus>"#,
                        items.join("")
                    );
                    return Response::builder()
                        .status(StatusCode::MULTI_STATUS)
                        .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
                        .body(Body::from(xml))
                        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
                }
                DavScope::Workspace { abs, rel } => (abs, rel, "/dav/workspace"),
                DavScope::Media { abs, rel } => (abs, rel, "/dav/media"),
            };
            let Ok(meta) = std::fs::metadata(&abs) else {
                return StatusCode::NOT_FOUND.into_response();
            };
            let is_dir = meta.is_dir();
            let modified = meta.modified().ok().map(DateTime::<Utc>::from);
            let base_href = if rel.is_empty() {
                format!("{prefix}/")
            } else if is_dir {
                format!("{prefix}/{rel}/")
            } else {
                format!("{prefix}/{rel}")
            };
            items.push(prop_response_xml(
                &base_href,
                is_dir,
                if is_dir { 0 } else { meta.len() },
                modified,
            ));
            if is_dir && depth != "0" {
                if let Ok(rd) = std::fs::read_dir(&abs) {
                    for entry in rd.flatten() {
                        if items.len() >= MAX_PROPFIND_ENTRIES {
                            break;
                        }
                        // Never surface symlinks: they can point outside the jail and would
                        // also leak metadata of arbitrary host files.
                        if entry.file_type().map(|ft| ft.is_symlink()).unwrap_or(true) {
                            continue;
                        }
                        let name = entry.file_name().to_string_lossy().to_string();
                        if matches!(name.as_str(), ".git" | ".trash" | "node_modules" | "target")
                            || name.starts_with(DAV_TMP_PREFIX)
                        {
                            continue;
                        }
                        let Ok(em) = entry.metadata() else {
                            continue;
                        };
                        let e_dir = em.is_dir();
                        let e_mod = em.modified().ok().map(DateTime::<Utc>::from);
                        let child_href = if rel.is_empty() {
                            if e_dir {
                                format!("{prefix}/{name}/")
                            } else {
                                format!("{prefix}/{name}")
                            }
                        } else if e_dir {
                            format!("{prefix}/{rel}/{name}/")
                        } else {
                            format!("{prefix}/{rel}/{name}")
                        };
                        items.push(prop_response_xml(
                            &child_href,
                            e_dir,
                            if e_dir { 0 } else { em.len() },
                            e_mod,
                        ));
                    }
                }
            }
            let xml = format!(
                r#"<?xml version="1.0" encoding="utf-8"?><D:multistatus xmlns:D="DAV:">{}</D:multistatus>"#,
                items.join("")
            );
            Response::builder()
                .status(StatusCode::MULTI_STATUS)
                .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
                .body(Body::from(xml))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
        "GET" | "HEAD" => match scope {
            DavScope::VirtualRoot => with_sandbox_headers(StatusCode::OK.into_response()),
            DavScope::Workspace { abs, .. } | DavScope::Media { abs, .. } => {
                let Ok(meta) = tokio::fs::metadata(&abs).await else {
                    return StatusCode::NOT_FOUND.into_response();
                };
                if meta.is_dir() {
                    return with_sandbox_headers(StatusCode::OK.into_response());
                }
                if !meta.is_file() {
                    return StatusCode::NOT_FOUND.into_response();
                }
                let mime = guess_mime(&abs);
                let len = meta.len();
                if method == Method::HEAD {
                    return with_sandbox_headers(
                        Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_TYPE, mime)
                            .header(header::CONTENT_LENGTH, len.to_string())
                            .body(Body::empty())
                            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
                    );
                }
                let Ok(file) = tokio::fs::File::open(&abs).await else {
                    return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                };
                // Stream instead of `std::fs::read`: no whole-file heap allocation and no
                // blocking of the Tokio worker thread.
                let stream = ReaderStream::with_capacity(file, DAV_STREAM_CHUNK_BYTES);
                with_sandbox_headers(
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, mime)
                        .header(header::CONTENT_LENGTH, len.to_string())
                        .body(Body::from_stream(stream))
                        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
                )
            }
        },
        "PUT" => {
            if cfg.read_only {
                return StatusCode::FORBIDDEN.into_response();
            }
            let DavScope::Workspace { abs, rel } = scope else {
                return StatusCode::FORBIDDEN.into_response();
            };
            if rel.is_empty() {
                return StatusCode::METHOD_NOT_ALLOWED.into_response();
            }
            if is_protected_trash_rel(&rel) {
                return StatusCode::FORBIDDEN.into_response();
            }
            // All gates run before a single body byte is read.
            if matches!(wb.store.check_lock_conflict(&rel, "webdav"), Ok(Some(_))) {
                return StatusCode::LOCKED.into_response();
            }
            if std::fs::symlink_metadata(&abs)
                .map(|m| m.is_dir())
                .unwrap_or(false)
            {
                return StatusCode::METHOD_NOT_ALLOWED.into_response();
            }
            if let Some(declared) = headers
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
            {
                if declared > MAX_WEBDAV_UPLOAD_BYTES as u64 {
                    return StatusCode::PAYLOAD_TOO_LARGE.into_response();
                }
            }

            let Some(parent) = abs.parent().map(Path::to_path_buf) else {
                return StatusCode::CONFLICT.into_response();
            };
            if std::fs::create_dir_all(&parent).is_err() || !parent.is_dir() {
                return StatusCode::CONFLICT.into_response();
            }

            let tmp_path = parent.join(format!("{DAV_TMP_PREFIX}{}", Uuid::new_v4().simple()));
            let mut guard = TempFileGuard::new(tmp_path.clone());
            let mut file = match tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)
                .await
            {
                Ok(f) => f,
                Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            };

            let pre_meta = std::fs::symlink_metadata(&abs).ok();
            let existed = pre_meta.is_some();

            let mut stream = req.into_body().into_data_stream();
            let mut written: usize = 0;
            while let Some(chunk) = stream.next().await {
                let Ok(chunk) = chunk else {
                    drop(file);
                    return StatusCode::BAD_REQUEST.into_response();
                };
                if upload_limit_exceeded(written, chunk.len()) {
                    drop(file);
                    return StatusCode::PAYLOAD_TOO_LARGE.into_response();
                }
                if file.write_all(&chunk).await.is_err() {
                    drop(file);
                    return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                }
                written = written.saturating_add(chunk.len());
            }
            if file.flush().await.is_err() {
                drop(file);
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            drop(file);

            if let Some(meta) = pre_meta.as_ref().filter(|m| m.is_file()) {
                let rev = file_revision(meta);
                let _ =
                    wb.store
                        .capture_snapshot(&abs, &rel, &rev, "webdav", "WebDAV 写入前自动快照");
            }
            if tokio::fs::rename(&tmp_path, &abs).await.is_err() {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            guard.defuse();
            wb.store.record_recent(&rel, "webdav_write");
            if existed {
                StatusCode::NO_CONTENT.into_response()
            } else {
                StatusCode::CREATED.into_response()
            }
        }
        "MKCOL" => {
            if cfg.read_only {
                return StatusCode::FORBIDDEN.into_response();
            }
            let DavScope::Workspace { abs, rel } = scope else {
                return StatusCode::FORBIDDEN.into_response();
            };
            if rel.is_empty() {
                return StatusCode::METHOD_NOT_ALLOWED.into_response();
            }
            if is_protected_trash_rel(&rel) {
                return StatusCode::FORBIDDEN.into_response();
            }
            if std::fs::symlink_metadata(&abs).is_ok() {
                return StatusCode::METHOD_NOT_ALLOWED.into_response();
            }
            if std::fs::create_dir_all(&abs).is_err() {
                return StatusCode::CONFLICT.into_response();
            }
            StatusCode::CREATED.into_response()
        }
        "DELETE" => {
            if cfg.read_only {
                return StatusCode::FORBIDDEN.into_response();
            }
            let DavScope::Workspace { abs, rel } = scope else {
                return StatusCode::FORBIDDEN.into_response();
            };
            if rel.is_empty() || is_protected_trash_rel(&rel) {
                return StatusCode::FORBIDDEN.into_response();
            }
            if matches!(wb.store.check_lock_conflict(&rel, "webdav"), Ok(Some(_))) {
                return StatusCode::LOCKED.into_response();
            }
            if std::fs::symlink_metadata(&abs).is_err() {
                return StatusCode::NOT_FOUND.into_response();
            }
            let trash_dir = wb.workspace_root.join(".trash");
            if std::fs::create_dir_all(&trash_dir).is_err() {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            let meta = std::fs::metadata(&abs).ok();
            let base_name = abs.file_name().and_then(|n| n.to_str()).unwrap_or("item");
            let dest_name = format!(
                "{}-{}-{base_name}",
                Utc::now().timestamp_millis(),
                &Uuid::new_v4().simple().to_string()[..8]
            );
            if std::fs::rename(&abs, trash_dir.join(&dest_name)).is_err() {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            wb.store.record_trash(
                &dest_name,
                &rel,
                if meta.as_ref().is_some_and(|m| m.is_dir()) {
                    "directory"
                } else {
                    "file"
                },
                meta.map(|m| if m.is_dir() { 0 } else { m.len() })
                    .unwrap_or(0),
            );
            StatusCode::NO_CONTENT.into_response()
        }
        "MOVE" | "COPY" => {
            if cfg.read_only {
                return StatusCode::FORBIDDEN.into_response();
            }
            let DavScope::Workspace {
                abs: src_abs,
                rel: src_rel,
            } = scope
            else {
                return StatusCode::FORBIDDEN.into_response();
            };
            if src_rel.is_empty() || std::fs::symlink_metadata(&src_abs).is_err() {
                return StatusCode::NOT_FOUND.into_response();
            }
            let Some(dest_hdr) = headers.get("destination").and_then(|v| v.to_str().ok()) else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            let Ok(dest_path) = parse_destination_path(dest_hdr) else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            let Ok(DavScope::Workspace {
                abs: dst_abs,
                rel: dst_rel,
            }) = resolve_dav_target(&wb, &cfg, &dest_path)
            else {
                return StatusCode::FORBIDDEN.into_response();
            };
            if is_protected_trash_rel(&src_rel) || is_protected_trash_rel(&dst_rel) {
                return StatusCode::FORBIDDEN.into_response();
            }
            if dst_rel.is_empty() {
                return StatusCode::FORBIDDEN.into_response();
            }
            // Self-overwrite protection: `std::fs::copy` onto itself truncates the source to
            // zero bytes, and moving a directory into its own subtree is undefined.
            if src_rel == dst_rel
                || (src_abs.is_dir() && dst_rel.starts_with(&format!("{src_rel}/")))
            {
                return StatusCode::FORBIDDEN.into_response();
            }
            let dst_meta = std::fs::symlink_metadata(&dst_abs).ok();
            let dst_exists = dst_meta.is_some();
            let overwrite_false = headers
                .get("overwrite")
                .and_then(|v| v.to_str().ok())
                .map(|v| v.trim().eq_ignore_ascii_case("F"))
                .unwrap_or(false);
            if overwrite_false && dst_exists {
                return StatusCode::PRECONDITION_FAILED.into_response();
            }
            let move_locked = method == "MOVE"
                && matches!(
                    wb.store.check_lock_conflict(&src_rel, "webdav"),
                    Ok(Some(_))
                );
            if move_locked
                || matches!(
                    wb.store.check_lock_conflict(&dst_rel, "webdav"),
                    Ok(Some(_))
                )
            {
                return StatusCode::LOCKED.into_response();
            }
            let src_is_dir = src_abs.is_dir();
            if method == "COPY" && src_is_dir {
                return StatusCode::NOT_IMPLEMENTED.into_response();
            }
            if dst_meta.as_ref().map(|m| m.is_dir()).unwrap_or(false) {
                return StatusCode::CONFLICT.into_response();
            }
            if let Some(p) = dst_abs.parent() {
                if std::fs::create_dir_all(p).is_err() {
                    return StatusCode::CONFLICT.into_response();
                }
            }
            if let Some(meta) = dst_meta.as_ref().filter(|m| m.is_file()) {
                let rev = file_revision(meta);
                let _ = wb.store.capture_snapshot(
                    &dst_abs,
                    &dst_rel,
                    &rev,
                    "webdav",
                    "WebDAV 覆盖前自动快照",
                );
            }
            if method == "MOVE" {
                if std::fs::rename(&src_abs, &dst_abs).is_err() {
                    return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                }
                wb.store.rename_path_refs(&src_rel, &dst_rel);
                wb.store.record_recent(&dst_rel, "webdav_move");
            } else {
                if std::fs::copy(&src_abs, &dst_abs).is_err() {
                    return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                }
                wb.store.record_recent(&dst_rel, "webdav_copy");
            }
            if dst_exists {
                StatusCode::NO_CONTENT.into_response()
            } else {
                StatusCode::CREATED.into_response()
            }
        }
        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
    }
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
        let vault = dir.path().join("vault");
        std::fs::create_dir_all(&vault).expect("create vault");
        let wb = FileWorkbench::open(
            dir.path().join("data"),
            root.clone(),
            vault,
            ConfigStore::in_memory().expect("in-memory config"),
        )
        .expect("open workbench");
        let mut cfg = WebDavConfig::default();
        cfg.enabled = true;
        cfg.username = "davuser".to_owned();
        cfg.password = "davpass".to_owned();
        wb.config
            .save_internal_json(INTERNAL_WEBDAV_KEY, "test", &cfg)
            .expect("save cfg");
        Fixture {
            _dir: dir,
            wb,
            root,
        }
    }

    fn auth_header() -> String {
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode("davuser:davpass")
        )
    }

    fn build(method: &str, uri: &str) -> axum::http::request::Builder {
        Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, auth_header())
    }

    async fn call(wb: &FileWorkbench, req: Request) -> Response {
        handle_webdav(Extension(wb.clone()), req).await
    }

    async fn body_string(resp: Response) -> String {
        String::from_utf8(
            axum::body::to_bytes(resp.into_body(), 4 * 1024 * 1024)
                .await
                .expect("body")
                .to_vec(),
        )
        .expect("utf8")
    }

    fn tmp_residue(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.starts_with(DAV_TMP_PREFIX))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn get_streams_file_with_nosniff_and_csp_headers() {
        let fx = fixture();
        std::fs::write(fx.root.join("page.html"), "<h1>hi</h1>").unwrap();
        let resp = call(
            &fx.wb,
            build("GET", "/dav/workspace/page.html")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get("x-content-type-options").unwrap(),
            "nosniff"
        );
        assert_eq!(
            resp.headers().get("content-security-policy").unwrap(),
            "sandbox; default-src 'none'"
        );
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/html; charset=utf-8"
        );
        assert_eq!(body_string(resp).await, "<h1>hi</h1>");
    }

    #[tokio::test]
    async fn head_returns_headers_without_body_and_missing_file_is_404() {
        let fx = fixture();
        std::fs::write(fx.root.join("a.txt"), "abcd").unwrap();
        let resp = call(
            &fx.wb,
            build("HEAD", "/dav/workspace/a.txt")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers().get(header::CONTENT_LENGTH).unwrap(), "4");
        assert_eq!(
            resp.headers().get("x-content-type-options").unwrap(),
            "nosniff"
        );
        assert!(body_string(resp).await.is_empty());

        let missing = call(
            &fx.wb,
            build("GET", "/dav/workspace/nope.txt")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn put_streams_to_disk_and_leaves_no_temp_residue() {
        let fx = fixture();
        let payload = "x".repeat(300 * 1024);
        let resp = call(
            &fx.wb,
            build("PUT", "/dav/workspace/sub/dir/big.bin")
                .body(Body::from(payload.clone()))
                .unwrap(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        assert_eq!(
            std::fs::read_to_string(fx.root.join("sub/dir/big.bin")).unwrap(),
            payload
        );
        assert!(tmp_residue(&fx.root.join("sub/dir")).is_empty());

        // Overwrite returns 204.
        let again = call(
            &fx.wb,
            build("PUT", "/dav/workspace/sub/dir/big.bin")
                .body(Body::from("short"))
                .unwrap(),
        )
        .await;
        assert_eq!(again.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            std::fs::read_to_string(fx.root.join("sub/dir/big.bin")).unwrap(),
            "short"
        );
        assert!(tmp_residue(&fx.root.join("sub/dir")).is_empty());
    }

    #[tokio::test]
    async fn put_rejects_declared_oversize_before_reading_body() {
        let fx = fixture();
        let resp = call(
            &fx.wb,
            build("PUT", "/dav/workspace/huge.bin")
                .header(header::CONTENT_LENGTH, "999999999999")
                .body(Body::from("tiny"))
                .unwrap(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert!(!fx.root.join("huge.bin").exists());
        assert!(tmp_residue(&fx.root).is_empty());
        // Helper used by the streaming loop covers the post-read overflow branch.
        assert!(upload_limit_exceeded(MAX_WEBDAV_UPLOAD_BYTES, 1));
        assert!(!upload_limit_exceeded(MAX_WEBDAV_UPLOAD_BYTES - 1, 1));
        assert!(upload_limit_exceeded(usize::MAX, 1));
    }

    #[tokio::test]
    async fn put_onto_directory_is_405_and_non_directory_parent_is_rejected() {
        let fx = fixture();
        std::fs::create_dir_all(fx.root.join("adir")).unwrap();
        let resp = call(
            &fx.wb,
            build("PUT", "/dav/workspace/adir")
                .body(Body::from("x"))
                .unwrap(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);

        std::fs::write(fx.root.join("afile"), "y").unwrap();
        let conflict = call(
            &fx.wb,
            build("PUT", "/dav/workspace/afile/child.txt")
                .body(Body::from("x"))
                .unwrap(),
        )
        .await;
        // Rejected by the jail (ENOTDIR) before any temp file is created.
        assert_eq!(conflict.status(), StatusCode::FORBIDDEN);
        assert_eq!(std::fs::read_to_string(fx.root.join("afile")).unwrap(), "y");
        assert!(tmp_residue(&fx.root).is_empty());
    }

    #[tokio::test]
    async fn copy_and_move_onto_self_are_forbidden_without_truncation() {
        let fx = fixture();
        std::fs::write(fx.root.join("keep.txt"), "important-data").unwrap();
        for method in ["COPY", "MOVE"] {
            let resp = call(
                &fx.wb,
                build(method, "/dav/workspace/keep.txt")
                    .header("destination", "/dav/workspace/keep.txt")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method}");
            assert_eq!(
                std::fs::read_to_string(fx.root.join("keep.txt")).unwrap(),
                "important-data",
                "{method} must not truncate the source"
            );
        }
        // Moving a directory into its own subtree is forbidden too.
        std::fs::create_dir_all(fx.root.join("outer")).unwrap();
        let resp = call(
            &fx.wb,
            build("MOVE", "/dav/workspace/outer")
                .header("destination", "/dav/workspace/outer/inner")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn overwrite_false_on_existing_destination_returns_412() {
        let fx = fixture();
        std::fs::write(fx.root.join("src.txt"), "src").unwrap();
        std::fs::write(fx.root.join("dst.txt"), "dst").unwrap();
        let blocked = call(
            &fx.wb,
            build("COPY", "/dav/workspace/src.txt")
                .header("destination", "/dav/workspace/dst.txt")
                .header("overwrite", " F ")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(blocked.status(), StatusCode::PRECONDITION_FAILED);
        assert_eq!(
            std::fs::read_to_string(fx.root.join("dst.txt")).unwrap(),
            "dst"
        );

        let allowed = call(
            &fx.wb,
            build("COPY", "/dav/workspace/src.txt")
                .header("destination", "/dav/workspace/dst.txt")
                .header("overwrite", "T")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(allowed.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            std::fs::read_to_string(fx.root.join("dst.txt")).unwrap(),
            "src"
        );
    }

    #[tokio::test]
    async fn destination_parsing_rejects_non_dav_and_strips_query_fragment() {
        assert_eq!(
            parse_destination_path("/dav/workspace/b.txt?x=1#frag").unwrap(),
            "/dav/workspace/b.txt"
        );
        assert_eq!(
            parse_destination_path("  http://host:8000/dav/workspace/b.txt  ").unwrap(),
            "/dav/workspace/b.txt"
        );
        assert_eq!(
            parse_destination_path("relative/path").unwrap_err(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            parse_destination_path("/dav/workspace/a.txt?next=http://evil.com/dav/workspace/b.txt")
                .unwrap(),
            "/dav/workspace/a.txt"
        );
        assert_eq!(
            parse_destination_path("://host/dav/workspace/b.txt").unwrap_err(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            parse_destination_path("http://host").unwrap_err(),
            StatusCode::BAD_REQUEST
        );

        let fx = fixture();
        std::fs::write(fx.root.join("src.txt"), "src").unwrap();
        let resp = call(
            &fx.wb,
            build("COPY", "/dav/workspace/src.txt")
                .header("destination", "/api/files/workspace/dst.txt")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        // Non-`/dav` request paths are rejected outright.
        let outside = call(
            &fx.wb,
            build("GET", "/files/workspace/src.txt")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(outside.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn trash_is_write_protected_and_backslash_nul_are_rejected() {
        assert_eq!(
            sanitize_rel_parts("a%5Cb").unwrap_err(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            sanitize_rel_parts("a%00b").unwrap_err(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            sanitize_rel_parts("a\\b").unwrap_err(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            sanitize_rel_parts("../x").unwrap_err(),
            StatusCode::FORBIDDEN
        );
        assert!(is_protected_trash_rel(".trash"));
        assert!(is_protected_trash_rel(".trash/x"));
        assert!(!is_protected_trash_rel(".trashy"));

        let fx = fixture();
        std::fs::create_dir_all(fx.root.join(".trash")).unwrap();
        let cases = [
            ("PUT", "/dav/workspace/.trash/x.txt"),
            ("DELETE", "/dav/workspace/.trash"),
            ("MKCOL", "/dav/workspace/.trash/sub"),
            ("PUT", "/dav/workspace/a%5Cb.txt"),
            ("PUT", "/dav/workspace/a%00b.txt"),
        ];
        for (method, uri) in cases {
            let resp = call(&fx.wb, build(method, uri).body(Body::from("x")).unwrap()).await;
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method} {uri}");
        }

        std::fs::write(fx.root.join("src.txt"), "src").unwrap();
        for dest in ["/dav/workspace/.trash/dst.txt"] {
            let resp = call(
                &fx.wb,
                build("COPY", "/dav/workspace/src.txt")
                    .header("destination", dest)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "COPY -> {dest}");
        }
        let mv = call(
            &fx.wb,
            build("MOVE", "/dav/workspace/.trash")
                .header("destination", "/dav/workspace/out.txt")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(mv.status(), StatusCode::FORBIDDEN);
        assert!(tmp_residue(&fx.root).is_empty());
    }

    #[tokio::test]
    async fn locked_file_rejects_put_delete_and_move_with_423() {
        let fx = fixture();
        std::fs::write(fx.root.join("locked.txt"), "v").unwrap();
        std::fs::write(fx.root.join("other.txt"), "o").unwrap();
        fx.wb
            .store
            .acquire_lock("locked.txt", "someone-else", "editing", Some(600))
            .unwrap();
        let put = call(
            &fx.wb,
            build("PUT", "/dav/workspace/locked.txt")
                .body(Body::from("hack"))
                .unwrap(),
        )
        .await;
        assert_eq!(put.status(), StatusCode::LOCKED);
        let del = call(
            &fx.wb,
            build("DELETE", "/dav/workspace/locked.txt")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(del.status(), StatusCode::LOCKED);
        let mv = call(
            &fx.wb,
            build("MOVE", "/dav/workspace/locked.txt")
                .header("destination", "/dav/workspace/other.txt")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(mv.status(), StatusCode::LOCKED);
        let cp = call(
            &fx.wb,
            build("COPY", "/dav/workspace/other.txt")
                .header("destination", "/dav/workspace/locked.txt")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(cp.status(), StatusCode::LOCKED);
        assert_eq!(
            std::fs::read_to_string(fx.root.join("locked.txt")).unwrap(),
            "v"
        );
    }

    #[tokio::test]
    async fn propfind_uses_scope_prefix_and_filters_symlinks_and_tmp_files() {
        let fx = fixture();
        std::fs::write(fx.root.join("visible.txt"), "v").unwrap();
        std::fs::write(fx.root.join(".astmora-dav-tmp-abc123"), "t").unwrap();
        std::fs::write(fx.root.join("secret.txt"), "s").unwrap();
        std::os::unix::fs::symlink(fx.root.join("secret.txt"), fx.root.join("link.txt")).unwrap();

        let ws = call(
            &fx.wb,
            build("PROPFIND", "/dav/workspace/")
                .header("depth", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(ws.status(), StatusCode::MULTI_STATUS);
        let xml = body_string(ws).await;
        assert!(xml.contains("/dav/workspace/visible.txt"));
        assert!(!xml.contains("link.txt"), "symlink must be skipped");
        assert!(
            !xml.contains(".astmora-dav-tmp-"),
            "temp file must be hidden"
        );

        // `%6dedia` decodes to `media` and must report media hrefs (not workspace).
        std::fs::write(fx.wb.library_vault_root.join("note.md"), "m").unwrap();
        let media = call(
            &fx.wb,
            build("PROPFIND", "/dav/%6dedia/")
                .header("depth", "1")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(media.status(), StatusCode::MULTI_STATUS);
        let mxml = body_string(media).await;
        assert!(mxml.contains("/dav/media/note.md"), "{mxml}");
        assert!(!mxml.contains("/dav/workspace/"));
    }

    #[tokio::test]
    async fn options_declares_dav_class_1_and_config_rejects_colon_username() {
        let fx = fixture();
        let opts = call(
            &fx.wb,
            build("OPTIONS", "/dav/").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(opts.status(), StatusCode::OK);
        assert_eq!(opts.headers().get("DAV").unwrap(), "1");

        let bad = update_webdav_config(
            Extension(fx.wb.clone()),
            Json(UpdateWebDavInput {
                enabled: Some(true),
                username: Some(" bad:user ".to_owned()),
                password: Some("pw".to_owned()),
                read_only: None,
                mount_library: None,
                regenerate_password: false,
            }),
        )
        .await;
        assert!(bad.is_err(), "username with ':' must be rejected");

        let good = update_webdav_config(
            Extension(fx.wb.clone()),
            Json(UpdateWebDavInput {
                enabled: Some(true),
                username: Some("gooduser".to_owned()),
                password: Some("pw".to_owned()),
                read_only: None,
                mount_library: None,
                regenerate_password: false,
            }),
        )
        .await;
        assert!(good.is_ok(), "valid config must be accepted");
        let v = good.ok().expect("json").0;
        for key in [
            "enabled",
            "username",
            "password",
            "read_only",
            "mount_library",
            "mount_path",
        ] {
            assert!(v.get(key).is_some(), "missing {key}");
        }
        assert_eq!(v["username"], "gooduser");
        assert_eq!(v["mount_path"], "/dav/");
    }
}
