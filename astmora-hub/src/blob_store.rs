use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use chrono::Utc;
use reqwest::{Method, StatusCode};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tracing::{info, warn};
use url::Url;

pub const DEFAULT_MAX_FILE_BYTES: usize = 100 * 1024 * 1024; // 100 MiB

#[derive(Debug, Error)]
pub enum BlobError {
    #[error("blob io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("s3 transport error: {0}")]
    Transport(#[from] reqwest::Error),
    #[error("s3 config error: {0}")]
    Config(String),
    #[error("s3 returned HTTP {status}: {message}")]
    S3Api { status: StatusCode, message: String },
    #[error("invalid storage key: {0}")]
    InvalidKey(String),
}

#[derive(Clone, Debug)]
pub enum BlobBackendConfig {
    Local {
        dir: PathBuf,
    },
    S3 {
        endpoint: Url,
        bucket: String,
        region: String,
        access_key: String,
        secret_key: String,
        path_style: bool,
        prefix: String,
        /// Optional local fallback directory so objects uploaded before switching
        /// from `local` to `s3` remain readable without downtime.
        local_fallback_dir: Option<PathBuf>,
    },
}

#[async_trait]
pub trait BlobStore: Send + Sync {
    fn backend_name(&self) -> &'static str;
    async fn put(&self, key: &str, data: Vec<u8>) -> Result<(), BlobError>;
    async fn get(&self, key: &str, hint_backend: Option<&str>) -> Result<Option<Vec<u8>>, BlobError>;
    async fn delete(&self, key: &str, hint_backend: Option<&str>) -> Result<(), BlobError>;
}

pub async fn build_blob_store(config: BlobBackendConfig) -> Result<Arc<dyn BlobStore>, BlobError> {
    match config {
        BlobBackendConfig::Local { dir } => {
            tokio::fs::create_dir_all(&dir).await?;
            Ok(Arc::new(LocalBlobStore { dir }))
        }
        BlobBackendConfig::S3 {
            endpoint,
            bucket,
            region,
            access_key,
            secret_key,
            path_style,
            prefix,
            local_fallback_dir,
        } => {
            let bucket = bucket.trim().to_owned();
            if bucket.is_empty() {
                return Err(BlobError::Config("s3 bucket is empty".into()));
            }
            if access_key.trim().is_empty() || secret_key.trim().is_empty() {
                return Err(BlobError::Config(
                    "s3 access_key and secret_key are required".into(),
                ));
            }
            let http = reqwest::Client::builder()
                .no_proxy()
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(120))
                .build()?;
            let store = S3BlobStore {
                http,
                endpoint,
                bucket,
                region: if region.trim().is_empty() {
                    "us-east-1".to_owned()
                } else {
                    region.trim().to_owned()
                },
                access_key: access_key.trim().to_owned(),
                secret_key: secret_key.trim().to_owned(),
                path_style,
                prefix: prefix.trim_matches('/').to_owned(),
                local_fallback: local_fallback_dir.map(|dir| LocalBlobStore { dir }),
            };
            if let Err(err) = store.ensure_bucket().await {
                warn!(%err, bucket = %store.bucket, "s3 ensure_bucket failed (will retry on first request)");
            } else {
                info!(bucket = %store.bucket, endpoint = %store.endpoint, "s3 blob store ready");
            }
            Ok(Arc::new(store))
        }
    }
}

fn validate_rel_key(key: &str) -> Result<String, BlobError> {
    let trimmed = key.trim().trim_start_matches('/');
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        return Err(BlobError::InvalidKey(key.to_owned()));
    }
    Ok(trimmed.to_owned())
}

#[derive(Clone, Debug)]
pub struct LocalBlobStore {
    dir: PathBuf,
}

impl LocalBlobStore {
    fn resolve_path(&self, key: &str) -> Result<PathBuf, BlobError> {
        let rel = validate_rel_key(key)?;
        Ok(self.dir.join(rel))
    }

    async fn put_local(&self, key: &str, data: &[u8]) -> Result<(), BlobError> {
        let path = self.resolve_path(key)?;
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let tmp = path.with_extension("tmp");
        tokio::fs::write(&tmp, data).await?;
        tokio::fs::rename(&tmp, &path).await?;
        Ok(())
    }

    async fn get_local(&self, key: &str) -> Result<Option<Vec<u8>>, BlobError> {
        let path = self.resolve_path(key)?;
        match tokio::fs::read(&path).await {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(BlobError::Io(e)),
        }
    }

    async fn delete_local(&self, key: &str) -> Result<(), BlobError> {
        let path = self.resolve_path(key)?;
        match tokio::fs::remove_file(&path).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(BlobError::Io(e)),
        }
    }
}

#[async_trait]
impl BlobStore for LocalBlobStore {
    fn backend_name(&self) -> &'static str {
        "local"
    }

    async fn put(&self, key: &str, data: Vec<u8>) -> Result<(), BlobError> {
        self.put_local(key, &data).await
    }

    async fn get(&self, key: &str, _hint_backend: Option<&str>) -> Result<Option<Vec<u8>>, BlobError> {
        self.get_local(key).await
    }

    async fn delete(&self, key: &str, _hint_backend: Option<&str>) -> Result<(), BlobError> {
        self.delete_local(key).await
    }
}

/// Lightweight, pure-Rust AWS SigV4 S3 client compatible with RustFS, MinIO,
/// Cloudflare R2, Aliyun OSS, Volcengine TOS, Tencent COS, and AWS S3.
pub struct S3BlobStore {
    http: reqwest::Client,
    endpoint: Url,
    bucket: String,
    region: String,
    access_key: String,
    secret_key: String,
    path_style: bool,
    prefix: String,
    local_fallback: Option<LocalBlobStore>,
}

impl S3BlobStore {
    fn object_key(&self, key: &str) -> Result<String, BlobError> {
        let rel = validate_rel_key(key)?;
        if self.prefix.is_empty() {
            Ok(rel)
        } else {
            Ok(format!("{}/{rel}", self.prefix))
        }
    }

    fn build_url_and_host(&self, object_key: Option<&str>) -> Result<(Url, String, String), BlobError> {
        let scheme = self.endpoint.scheme();
        let raw_host = self
            .endpoint
            .host_str()
            .ok_or_else(|| BlobError::Config("s3 endpoint missing host".into()))?;
        let port_suffix = match self.endpoint.port() {
            Some(p)
                if !((scheme == "http" && p == 80) || (scheme == "https" && p == 443)) =>
            {
                format!(":{p}")
            }
            _ => String::new(),
        };

        let (host_header, canonical_uri) = if self.path_style {
            let uri = match object_key {
                Some(k) => format!("/{}/{}", uri_encode_path(&self.bucket), uri_encode_path(k)),
                None => format!("/{}", uri_encode_path(&self.bucket)),
            };
            (format!("{raw_host}{port_suffix}"), uri)
        } else {
            let uri = match object_key {
                Some(k) => format!("/{}", uri_encode_path(k)),
                None => "/".to_owned(),
            };
            (format!("{}.{raw_host}{port_suffix}", self.bucket), uri)
        };

        let full = format!("{scheme}://{host_header}{canonical_uri}");
        let url = Url::parse(&full).map_err(|e| BlobError::Config(format!("invalid s3 url {full}: {e}")))?;
        Ok((url, host_header, canonical_uri))
    }

    fn sign_request(
        &self,
        method: &Method,
        host_header: &str,
        canonical_uri: &str,
        payload_hash: &str,
    ) -> (String, String) {
        let now = Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();

        let canonical_headers = format!(
            "host:{host_header}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n"
        );
        let signed_headers = "host;x-amz-content-sha256;x-amz-date";
        let canonical_request = format!(
            "{}\n{}\n\n{}\n{}\n{}",
            method.as_str(),
            canonical_uri,
            canonical_headers,
            signed_headers,
            payload_hash
        );
        let canonical_hash = hex_encode(&Sha256::digest(canonical_request.as_bytes()));
        let credential_scope = format!("{date_stamp}/{}/s3/aws4_request", self.region);
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{canonical_hash}"
        );

        let k_date = hmac_sha256(format!("AWS4{}", self.secret_key).as_bytes(), date_stamp.as_bytes());
        let k_region = hmac_sha256(&k_date, self.region.as_bytes());
        let k_service = hmac_sha256(&k_region, b"s3");
        let k_signing = hmac_sha256(&k_service, b"aws4_request");
        let signature = hex_encode(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));

        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}",
            self.access_key
        );
        (amz_date, authorization)
    }

    async fn send_s3(
        &self,
        method: Method,
        object_key: Option<&str>,
        body: Vec<u8>,
    ) -> Result<reqwest::Response, BlobError> {
        let (url, host_header, canonical_uri) = self.build_url_and_host(object_key)?;
        let payload_hash = hex_encode(&Sha256::digest(&body));
        let (amz_date, authorization) =
            self.sign_request(&method, &host_header, &canonical_uri, &payload_hash);

        let mut req = self
            .http
            .request(method.clone(), url)
            .header("host", host_header)
            .header("x-amz-content-sha256", payload_hash)
            .header("x-amz-date", amz_date)
            .header("authorization", authorization);
        if method == Method::PUT {
            req = req
                .header("content-type", "application/octet-stream")
                .body(body);
        }
        Ok(req.send().await?)
    }

    pub async fn ensure_bucket(&self) -> Result<(), BlobError> {
        let resp = self.send_s3(Method::HEAD, None, Vec::new()).await?;
        if resp.status().is_success() {
            return Ok(());
        }
        if resp.status() == StatusCode::NOT_FOUND {
            let create = self.send_s3(Method::PUT, None, Vec::new()).await?;
            if create.status().is_success() || create.status() == StatusCode::CONFLICT {
                return Ok(());
            }
            let status = create.status();
            let message = create.text().await.unwrap_or_default();
            return Err(BlobError::S3Api { status, message });
        }
        let status = resp.status();
        let message = resp.text().await.unwrap_or_default();
        Err(BlobError::S3Api { status, message })
    }
}

#[async_trait]
impl BlobStore for S3BlobStore {
    fn backend_name(&self) -> &'static str {
        "s3"
    }

    async fn put(&self, key: &str, data: Vec<u8>) -> Result<(), BlobError> {
        let obj_key = self.object_key(key)?;
        let resp = self.send_s3(Method::PUT, Some(&obj_key), data).await?;
        if resp.status().is_success() {
            return Ok(());
        }
        let status = resp.status();
        let message = resp.text().await.unwrap_or_default();
        Err(BlobError::S3Api { status, message })
    }

    async fn get(&self, key: &str, hint_backend: Option<&str>) -> Result<Option<Vec<u8>>, BlobError> {
        if hint_backend == Some("local") {
            if let Some(ref local) = self.local_fallback {
                if let Some(bytes) = local.get_local(key).await? {
                    return Ok(Some(bytes));
                }
            }
        }
        let obj_key = self.object_key(key)?;
        let resp = self.send_s3(Method::GET, Some(&obj_key), Vec::new()).await?;
        if resp.status().is_success() {
            return Ok(Some(resp.bytes().await?.to_vec()));
        }
        if resp.status() == StatusCode::NOT_FOUND {
            if let Some(ref local) = self.local_fallback {
                return local.get_local(key).await;
            }
            return Ok(None);
        }
        let status = resp.status();
        let message = resp.text().await.unwrap_or_default();
        Err(BlobError::S3Api { status, message })
    }

    async fn delete(&self, key: &str, hint_backend: Option<&str>) -> Result<(), BlobError> {
        if hint_backend == Some("local") {
            if let Some(ref local) = self.local_fallback {
                let _ = local.delete_local(key).await;
            }
        }
        let obj_key = self.object_key(key)?;
        let resp = self.send_s3(Method::DELETE, Some(&obj_key), Vec::new()).await?;
        if resp.status().is_success() || resp.status() == StatusCode::NOT_FOUND {
            return Ok(());
        }
        let status = resp.status();
        let message = resp.text().await.unwrap_or_default();
        Err(BlobError::S3Api { status, message })
    }
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut k = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(key);
        k[..32].copy_from_slice(&hashed);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

pub fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn uri_encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

pub fn default_blobs_dir_from_db(db_path: Option<&Path>) -> PathBuf {
    match db_path.and_then(|p| p.parent()).filter(|p| !p.as_os_str().is_empty()) {
        Some(parent) => parent.join("blobs"),
        None => PathBuf::from("blobs"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_sha256_matches_rfc4231_vector() {
        let key = [0x0bu8; 20];
        let data = b"Hi There";
        let mac = hex_encode(&hmac_sha256(&key, data));
        assert_eq!(
            mac,
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    #[tokio::test]
    async fn local_blob_store_roundtrips_and_blocks_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let store = build_blob_store(BlobBackendConfig::Local {
            dir: dir.path().to_path_buf(),
        })
        .await
        .unwrap();
        assert_eq!(store.backend_name(), "local");
        store.put("grp_1/gf_abc.enc", b"cipher-bytes".to_vec()).await.unwrap();
        let got = store.get("grp_1/gf_abc.enc", None).await.unwrap().unwrap();
        assert_eq!(got, b"cipher-bytes");
        store.delete("grp_1/gf_abc.enc", None).await.unwrap();
        assert!(store.get("grp_1/gf_abc.enc", None).await.unwrap().is_none());
        assert!(store.put("../escape.enc", b"x".to_vec()).await.is_err());
    }
}
