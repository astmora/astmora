use std::path::PathBuf;

use axum::{
    body::Body,
    extract::State,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::Response,
};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use tokio_util::io::ReaderStream;

use super::{ApiError, AppState};

const MAX_INSTALL_SCRIPT_BYTES: u64 = 256 * 1024;
const INSTALL_STREAM_CHUNK_BYTES: usize = 64 * 1024;
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

fn release_dist_dir(state: &AppState) -> PathBuf {
    if let Ok(raw) = std::env::var("ASTMORA_INSTALL_DIST_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    state.workspace_root.join("astmora-app/dist")
}

fn find_cli_binary(state: &AppState, windows: bool) -> Option<PathBuf> {
    let filename = if windows { "astmora.exe" } else { "astmora" };
    let target_triples: &[&str] = if windows {
        &["x86_64-pc-windows-msvc", "x86_64-pc-windows-gnu"]
    } else {
        &["x86_64-unknown-linux-gnu", "x86_64-unknown-linux-musl"]
    };
    let mut candidates = vec![
        release_dist_dir(state).join(filename),
        state.workspace_root.join("dist").join(filename),
        state
            .workspace_root
            .join("astmora-app/clients/cli/target/release")
            .join(filename),
        state
            .workspace_root
            .join("clients/cli/target/release")
            .join(filename),
    ];
    for triple in target_triples {
        candidates.push(
            state
                .workspace_root
                .join("astmora-app/clients/cli/target")
                .join(triple)
                .join("release")
                .join(filename),
        );
        candidates.push(
            state
                .workspace_root
                .join("clients/cli/target")
                .join(triple)
                .join("release")
                .join(filename),
        );
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Shell / PowerShell / URI metacharacters that must never reach a rendered script body.
const HOST_FORBIDDEN_BYTES: &[u8] = b"\"'`$();|&<>*?!\\/{}^~%+#@=,";

fn validate_safe_port(raw: &str) -> Option<u16> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match raw.parse::<u16>() {
        Ok(port) if port >= 1 => Some(port),
        _ => None,
    }
}

fn validate_safe_host(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 255 {
        return None;
    }
    if raw.bytes().any(|b| {
        b.is_ascii_whitespace() || b.is_ascii_control() || HOST_FORBIDDEN_BYTES.contains(&b)
    }) {
        return None;
    }
    if let Some(rest) = raw.strip_prefix('[') {
        let end = rest.find(']')?;
        let inner = &rest[..end];
        inner.parse::<std::net::Ipv6Addr>().ok()?;
        let tail = &rest[end + 1..];
        if tail.is_empty() {
            return Some(raw.to_string());
        }
        let port = tail.strip_prefix(':')?;
        validate_safe_port(port)?;
        return Some(raw.to_string());
    }
    let (host_part, port_part) = match raw.split_once(':') {
        Some((host_part, port_part)) => {
            if port_part.contains(':') {
                return None;
            }
            (host_part, Some(port_part))
        }
        None => (raw, None),
    };
    if let Some(port_part) = port_part {
        validate_safe_port(port_part)?;
    }
    if host_part.is_empty() {
        return None;
    }
    for label in host_part.split('.') {
        if label.is_empty()
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return None;
        }
    }
    Some(raw.to_string())
}

fn request_base_url(headers: &HeaderMap) -> Result<String, ApiError> {
    let proto = match headers.get("x-forwarded-proto") {
        None => "http".to_string(),
        Some(value) => {
            let raw = value.to_str().map_err(|_| {
                ApiError::new(StatusCode::BAD_REQUEST, "invalid X-Forwarded-Proto header")
            })?;
            let first = raw.split(',').next().unwrap_or("").trim();
            if first.is_empty() {
                "http".to_string()
            } else {
                let lowered = first.to_ascii_lowercase();
                if lowered != "http" && lowered != "https" {
                    return Err(ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "invalid X-Forwarded-Proto header",
                    ));
                }
                lowered
            }
        }
    };
    let host = match headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
    {
        None => "127.0.0.1:8100".to_string(),
        Some(value) => {
            let raw = value.to_str().map_err(|_| {
                ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid Host or X-Forwarded-Host header",
                )
            })?;
            let first = raw.split(',').next().unwrap_or("").trim();
            if first.is_empty() {
                "127.0.0.1:8100".to_string()
            } else {
                validate_safe_host(first).ok_or_else(|| {
                    ApiError::new(
                        StatusCode::BAD_REQUEST,
                        "invalid Host or X-Forwarded-Host header",
                    )
                })?
            }
        }
    };
    Ok(format!("{proto}://{host}"))
}

async fn render_install_script(
    path: &std::path::Path,
    base: &str,
    content_type: &'static str,
    not_found_msg: &'static str,
) -> Result<Response, ApiError> {
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, not_found_msg))?;
    if !meta.is_file() {
        return Err(ApiError::new(StatusCode::NOT_FOUND, not_found_msg));
    }
    if meta.len() > MAX_INSTALL_SCRIPT_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "install script exceeds size limit",
        ));
    }
    let template = tokio::fs::read_to_string(path)
        .await
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut resp = Response::new(Body::from(template.replace("__ASTMORA_BASE__", base)));
    let out = resp.headers_mut();
    out.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    out.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    out.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    out.insert(
        header::VARY,
        HeaderValue::from_static("Host, X-Forwarded-Host, X-Forwarded-Proto"),
    );
    Ok(resp)
}

async fn stream_binary_file(
    path: &std::path::Path,
    content_type: &'static str,
    disposition: &'static str,
    not_found_msg: &'static str,
) -> Result<Response, ApiError> {
    let not_found = || ApiError::new(StatusCode::NOT_FOUND, not_found_msg);
    let file = tokio::fs::File::open(path).await.map_err(|_| not_found())?;
    let meta = file.metadata().await.map_err(|_| not_found())?;
    if !meta.is_file() {
        return Err(not_found());
    }
    let stream = ReaderStream::with_capacity(file, INSTALL_STREAM_CHUNK_BYTES);
    let mut resp = Response::new(Body::from_stream(stream));
    let out = resp.headers_mut();
    out.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    out.insert(header::CONTENT_LENGTH, HeaderValue::from(meta.len()));
    out.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static(disposition),
    );
    out.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    out.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(resp)
}

async fn compute_file_sha256_streaming(path: &std::path::Path) -> Result<String, ApiError> {
    let io_err =
        |e: std::io::Error| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    let mut file = tokio::fs::File::open(path).await.map_err(io_err)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; INSTALL_STREAM_CHUNK_BYTES];
    loop {
        let read = file.read(&mut buf).await.map_err(io_err)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(format!("{:x}\n", hasher.finalize()))
}

pub async fn install_sh(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let base = request_base_url(&headers)?;
    let candidates = [
        state
            .workspace_root
            .join("astmora-app/clients/cli/install-remote.sh"),
        state.workspace_root.join("clients/cli/install-remote.sh"),
    ];
    let path = candidates
        .into_iter()
        .find(|p| p.is_file())
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "install-remote.sh not found"))?;
    render_install_script(
        &path,
        &base,
        "text/x-shellscript; charset=utf-8",
        "install-remote.sh not found",
    )
    .await
}

pub async fn install_ps1(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let base = request_base_url(&headers)?;
    let candidates = [
        state
            .workspace_root
            .join("astmora-app/clients/cli/install.ps1"),
        state.workspace_root.join("clients/cli/install.ps1"),
    ];
    let path = candidates
        .into_iter()
        .find(|p| p.is_file())
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "install.ps1 not found"))?;
    render_install_script(
        &path,
        &base,
        "text/plain; charset=utf-8",
        "install.ps1 not found",
    )
    .await
}

async fn serve_cli_binary(state: &AppState, windows: bool) -> Result<Response, ApiError> {
    let path = find_cli_binary(state, windows).ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            if windows {
                "Windows CLI binary (astmora.exe) not built yet"
            } else {
                "Linux CLI binary (astmora) not built yet"
            },
        )
    })?;
    if windows {
        stream_binary_file(
            &path,
            "application/octet-stream",
            "attachment; filename=\"astmora.exe\"",
            "Windows CLI binary (astmora.exe) not built yet",
        )
        .await
    } else {
        stream_binary_file(
            &path,
            "application/octet-stream",
            "attachment; filename=\"astmora\"",
            "Linux CLI binary (astmora) not built yet",
        )
        .await
    }
}

async fn serve_cli_sha256(state: &AppState, windows: bool) -> Result<Response, ApiError> {
    let path = find_cli_binary(state, windows)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "CLI binary not built yet"))?;
    let hash = compute_file_sha256_streaming(&path).await?;
    let mut resp = Response::new(Body::from(hash));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(resp)
}

pub async fn cli_linux_download(State(state): State<AppState>) -> Result<Response, ApiError> {
    serve_cli_binary(&state, false).await
}

pub async fn cli_linux_sha256(State(state): State<AppState>) -> Result<Response, ApiError> {
    serve_cli_sha256(&state, false).await
}

pub async fn cli_windows_download(State(state): State<AppState>) -> Result<Response, ApiError> {
    serve_cli_binary(&state, true).await
}

pub async fn cli_windows_sha256(State(state): State<AppState>) -> Result<Response, ApiError> {
    serve_cli_sha256(&state, true).await
}

fn apk_dir(state: &AppState) -> PathBuf {
    if let Ok(raw) = std::env::var("ASTMORA_ANDROID_APK_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let candidates = [
        state
            .workspace_root
            .join("projects/astmora/astmora-app/clients/app/android/app/build/outputs/apk/debug"),
        state
            .workspace_root
            .join("astmora-app/clients/app/android/app/build/outputs/apk/debug"),
        release_dist_dir(state),
        state
            .workspace_root
            .join("clients/app/android/app/build/outputs/apk/debug"),
    ];
    candidates
        .iter()
        .find(|dir| dir.join("app-debug.apk").is_file())
        .cloned()
        .unwrap_or_else(|| candidates[0].clone())
}

async fn read_update_manifest(path: &std::path::Path) -> Result<Vec<u8>, ApiError> {
    let not_found = || {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "android update manifest not built yet",
        )
    };
    let meta = tokio::fs::metadata(path).await.map_err(|_| not_found())?;
    if !meta.is_file() {
        return Err(not_found());
    }
    if meta.len() > MAX_MANIFEST_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "android update manifest exceeds size limit",
        ));
    }
    tokio::fs::read(path).await.map_err(|_| not_found())
}

pub async fn android_update_manifest(State(state): State<AppState>) -> Result<Response, ApiError> {
    let path = apk_dir(&state).join("app-debug.apk.json");
    let bytes = read_update_manifest(&path).await?;
    let mut resp = Response::new(Body::from(bytes));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(resp)
}

pub async fn android_apk_download(State(state): State<AppState>) -> Result<Response, ApiError> {
    let path = apk_dir(&state).join("app-debug.apk");
    stream_binary_file(
        &path,
        "application/vnd.android.package-archive",
        "attachment; filename=\"astmora.apk\"",
        "android debug apk not built yet",
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers_with(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.insert(
                axum::http::HeaderName::from_static(name),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        headers
    }

    fn base_of(pairs: &[(&'static str, &str)]) -> String {
        request_base_url(&headers_with(pairs))
            .ok()
            .expect("must accept")
    }

    fn rejected(pairs: &[(&'static str, &str)]) {
        let err = request_base_url(&headers_with(pairs))
            .err()
            .expect("must reject");
        assert_eq!(err.status, StatusCode::BAD_REQUEST, "pairs={pairs:?}");
    }

    #[test]
    fn request_base_url_accepts_valid_hosts_and_protos() {
        assert_eq!(base_of(&[]), "http://127.0.0.1:8100");
        assert_eq!(base_of(&[("host", "example.com")]), "http://example.com");
        assert_eq!(base_of(&[("host", "1.2.3.4:8000")]), "http://1.2.3.4:8000");
        assert_eq!(base_of(&[("host", "[::1]:8000")]), "http://[::1]:8000");
        assert_eq!(
            base_of(&[("host", "[2001:db8::1]")]),
            "http://[2001:db8::1]"
        );
        assert_eq!(
            base_of(&[
                ("x-forwarded-host", "a.example.com"),
                ("host", "b.example.com")
            ]),
            "http://a.example.com"
        );
        assert_eq!(
            base_of(&[("x-forwarded-host", "cdn.example.com:443, inner:80")]),
            "http://cdn.example.com:443"
        );
        assert_eq!(
            base_of(&[("host", "example.com"), ("x-forwarded-proto", "https")]),
            "https://example.com"
        );
        assert_eq!(
            base_of(&[("host", "example.com"), ("x-forwarded-proto", "HTTPS")]),
            "https://example.com"
        );
        assert_eq!(
            base_of(&[
                ("host", "example.com"),
                ("x-forwarded-proto", "https, http")
            ]),
            "https://example.com"
        );
        assert_eq!(
            base_of(&[("host", "example.com"), ("x-forwarded-proto", "")]),
            "http://example.com"
        );
        assert_eq!(base_of(&[("host", "  ")]), "http://127.0.0.1:8100");
    }

    #[test]
    fn request_base_url_rejects_injection_payloads() {
        for host in [
            "exa'mple.com",
            "exa\"mple.com",
            "exa`mple.com",
            "example.com$(id)",
            "example.com;id",
            "example.com|id",
            "example.com&id",
            "exa mple.com",
            "example.com/../evil",
            "user@example.com",
            "example.com:0",
            "example.com:99999",
            "example.com:abc",
            "example-.com",
            "a..b",
            "[::1]:0",
            "[::1]:99999",
            "[::1",
            "example.com:80:81",
        ] {
            rejected(&[("host", host)]);
        }
        for proto in ["javascript", "http';id", "https;id", "ftp"] {
            rejected(&[("host", "example.com"), ("x-forwarded-proto", proto)]);
        }
        rejected(&[("x-forwarded-host", "evil'$(id)"), ("host", "example.com")]);
    }

    #[test]
    fn request_base_url_rejects_non_ascii_header_values() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::HOST,
            HeaderValue::from_bytes(&[0xC3, 0x28]).unwrap(),
        );
        let err = request_base_url(&headers).err().expect("must reject");
        assert_eq!(err.status, StatusCode::BAD_REQUEST);

        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-proto",
            HeaderValue::from_bytes(&[0xC3, 0x28]).unwrap(),
        );
        let err = request_base_url(&headers).err().expect("must reject");
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn stream_binary_file_streams_multi_chunk_with_headers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("astmora");
        let total = INSTALL_STREAM_CHUNK_BYTES * 2 + 1234;
        let payload: Vec<u8> = (0..total).map(|i| (i % 251) as u8).collect();
        tokio::fs::write(&path, &payload).await.unwrap();

        let resp = stream_binary_file(
            &path,
            "application/octet-stream",
            "attachment; filename=\"astmora\"",
            "missing",
        )
        .await
        .ok()
        .expect("must stream");
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/octet-stream"
        );
        assert_eq!(
            resp.headers().get(header::CONTENT_LENGTH).unwrap(),
            total.to_string().as_str()
        );
        assert_eq!(
            resp.headers().get(header::CONTENT_DISPOSITION).unwrap(),
            "attachment; filename=\"astmora\""
        );
        assert_eq!(
            resp.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        assert_eq!(
            resp.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
            "nosniff"
        );
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(bytes.as_ref(), payload.as_slice());
    }

    #[tokio::test]
    async fn stream_binary_file_missing_path_returns_404() {
        let dir = tempfile::tempdir().unwrap();
        let err = stream_binary_file(
            &dir.path().join("nope"),
            "application/octet-stream",
            "attachment",
            "not built yet",
        )
        .await
        .err()
        .expect("must fail");
        assert_eq!(err.status, StatusCode::NOT_FOUND);
        assert_eq!(err.message, "not built yet");
    }

    #[tokio::test]
    async fn compute_file_sha256_streaming_matches_full_digest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blob");
        let payload: Vec<u8> = (0..(INSTALL_STREAM_CHUNK_BYTES * 3 + 7))
            .map(|i| (i % 253) as u8)
            .collect();
        tokio::fs::write(&path, &payload).await.unwrap();

        let streamed = compute_file_sha256_streaming(&path)
            .await
            .ok()
            .expect("must hash");
        let expected = format!("{:x}\n", Sha256::digest(&payload));
        assert_eq!(streamed, expected);
        assert!(streamed.ends_with('\n'));
    }

    #[tokio::test]
    async fn render_install_script_renders_base_and_sets_headers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("install-remote.sh");
        tokio::fs::write(&path, "#!/bin/sh\nBASE=__ASTMORA_BASE__\n")
            .await
            .unwrap();

        let resp = render_install_script(
            &path,
            "https://dl.example.com",
            "text/x-shellscript; charset=utf-8",
            "install-remote.sh not found",
        )
        .await
        .ok()
        .expect("must render");
        assert_eq!(
            resp.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
            "nosniff"
        );
        assert_eq!(
            resp.headers().get(header::VARY).unwrap(),
            "Host, X-Forwarded-Host, X-Forwarded-Proto"
        );
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            std::str::from_utf8(&body).unwrap(),
            "#!/bin/sh\nBASE=https://dl.example.com\n"
        );
    }

    #[tokio::test]
    async fn render_install_script_rejects_oversized_template() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("install.ps1");
        let big = "a".repeat(MAX_INSTALL_SCRIPT_BYTES as usize + 1);
        tokio::fs::write(&path, big).await.unwrap();

        let err =
            render_install_script(&path, "http://x", "text/plain; charset=utf-8", "not found")
                .await
                .err()
                .expect("must fail");
        assert_eq!(err.status, StatusCode::PAYLOAD_TOO_LARGE);

        let err = render_install_script(
            &dir.path().join("missing.ps1"),
            "http://x",
            "text/plain; charset=utf-8",
            "not found",
        )
        .await
        .err()
        .expect("must fail");
        assert_eq!(err.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn read_update_manifest_enforces_size_and_existence() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app-debug.apk.json");
        tokio::fs::write(&path, b"{\"version\":1}").await.unwrap();
        assert_eq!(
            read_update_manifest(&path).await.ok().expect("must read"),
            b"{\"version\":1}"
        );

        let oversized = dir.path().join("big.json");
        tokio::fs::write(&oversized, vec![b'x'; MAX_MANIFEST_BYTES as usize + 1])
            .await
            .unwrap();
        let err = read_update_manifest(&oversized)
            .await
            .err()
            .expect("must fail");
        assert_eq!(err.status, StatusCode::PAYLOAD_TOO_LARGE);

        let err = read_update_manifest(&dir.path().join("missing.json"))
            .await
            .err()
            .expect("must fail");
        assert_eq!(err.status, StatusCode::NOT_FOUND);
    }
}
