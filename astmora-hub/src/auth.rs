use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use astmora_mesh::proto::{
    hex_lower, verify_http_signature, HEADER_NODE_ID, HEADER_NONCE, HEADER_SIGNATURE,
    HEADER_TIMESTAMP,
};
use axum::{
    body::Bytes,
    http::{header::AUTHORIZATION, HeaderMap},
};
use chrono::Utc;
use iroh_base::EndpointId;
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::Semaphore;

use crate::store::{AccountRecord, DeviceRecord, HubStore, StoreError};

const TIMESTAMP_WINDOW_SECS: i64 = 60;
const NONCE_RETENTION_SECS: i64 = 120;
const MAX_REPLAY_ENTRIES: usize = 100_000;
const REPLAY_PRUNE_INTERVAL: usize = 1024;
const ARGON2_MAX_CONCURRENCY: usize = 8;
pub const MAX_PASSWORD_BYTES: usize = 256;

static ARGON2_SEMAPHORE: OnceLock<Arc<Semaphore>> = OnceLock::new();
static DUMMY_PASSWORD_HASH: OnceLock<String> = OnceLock::new();

fn argon2_semaphore() -> Arc<Semaphore> {
    Arc::clone(ARGON2_SEMAPHORE.get_or_init(|| Arc::new(Semaphore::new(ARGON2_MAX_CONCURRENCY))))
}

fn dummy_password_hash() -> &'static str {
    DUMMY_PASSWORD_HASH.get_or_init(|| {
        hash_password("astmora-dummy-timing-pad-not-valid")
            .unwrap_or_else(|_| "$argon2id$v=19$m=19456,t=2,p=1$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned())
    })
}

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("missing or invalid credentials: {0}")]
    Unauthorized(String),
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("too many requests: {0}")]
    TooManyRequests(String),
    #[error("internal auth error: {0}")]
    Internal(String),
}

impl From<StoreError> for AuthError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::Forbidden(msg) => Self::Forbidden(msg),
            other => Self::Internal(other.to_string()),
        }
    }
}

pub fn hash_password(password: &str) -> Result<String, AuthError> {
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(AuthError::BadRequest(format!(
            "password must be at most {MAX_PASSWORD_BYTES} bytes"
        )));
    }
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| AuthError::Internal(format!("password hash failed: {e}")))
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    if password.len() > MAX_PASSWORD_BYTES {
        return false;
    }
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

pub async fn hash_password_blocking(password: String) -> Result<String, AuthError> {
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(AuthError::BadRequest(format!(
            "password must be at most {MAX_PASSWORD_BYTES} bytes"
        )));
    }
    let sem = argon2_semaphore();
    let _permit = sem
        .acquire_owned()
        .await
        .map_err(|_| AuthError::Internal("argon2 concurrency limiter closed".into()))?;
    tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|e| AuthError::Internal(format!("password hash task failed: {e}")))?
}

pub async fn verify_password_blocking(password: String, hash: String) -> bool {
    if password.len() > MAX_PASSWORD_BYTES {
        return false;
    }
    let sem = argon2_semaphore();
    let Ok(_permit) = sem.acquire_owned().await else {
        return false;
    };
    tokio::task::spawn_blocking(move || verify_password(&password, &hash))
        .await
        .unwrap_or(false)
}

/// Runs a constant-parameter Argon2 verification against a fixed dummy hash to mitigate
/// account-handle enumeration timing side channels when the account is missing or disabled.
pub async fn verify_dummy_password_blocking(password: String) {
    let bounded = if password.len() > MAX_PASSWORD_BYTES {
        password.chars().take(MAX_PASSWORD_BYTES).collect()
    } else {
        password
    };
    let sem = argon2_semaphore();
    let Ok(_permit) = sem.acquire_owned().await else {
        return;
    };
    let _ = tokio::task::spawn_blocking(move || {
        let dummy = dummy_password_hash();
        let _ = verify_password(&bounded, dummy);
    })
    .await;
}

pub fn sha256_hex(raw: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw.as_bytes());
    hex_lower(&hasher.finalize())
}

pub fn constant_time_eq_secret(provided: &str, expected: &str) -> bool {
    let a = Sha256::digest(provided.as_bytes());
    let b = Sha256::digest(expected.as_bytes());
    let diff = a.iter().zip(b.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    diff == 0
}

#[derive(Default)]
struct ReplayCacheInner {
    seen: HashMap<(String, String), i64>,
    ops_since_prune: usize,
}

#[derive(Clone, Default)]
pub struct NonceReplayCache {
    inner: Arc<Mutex<ReplayCacheInner>>,
}

fn validate_timestamp_and_nonce(
    timestamp: i64,
    nonce: &str,
    now_ts: i64,
) -> Result<&str, AuthError> {
    if (now_ts - timestamp).abs() > TIMESTAMP_WINDOW_SECS {
        return Err(AuthError::Unauthorized(
            "request timestamp outside allowed ±60s window".into(),
        ));
    }
    let clean_nonce = nonce.trim();
    if clean_nonce.is_empty() || clean_nonce.len() > 128 {
        return Err(AuthError::Unauthorized("invalid nonce".into()));
    }
    Ok(clean_nonce)
}

impl NonceReplayCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check_and_record(
        &self,
        canonical_node_id: &str,
        nonce: &str,
        timestamp: i64,
        now_ts: i64,
    ) -> Result<(), AuthError> {
        let clean_nonce = validate_timestamp_and_nonce(timestamp, nonce, now_ts)?;
        let key = (canonical_node_id.to_owned(), clean_nonce.to_owned());

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&seen_at) = guard.seen.get(&key) {
            if now_ts - seen_at <= NONCE_RETENTION_SECS {
                return Err(AuthError::Unauthorized("replayed request nonce".into()));
            }
        }

        guard.ops_since_prune += 1;
        if guard.ops_since_prune >= REPLAY_PRUNE_INTERVAL
            || guard.seen.len() >= MAX_REPLAY_ENTRIES
        {
            guard.ops_since_prune = 0;
            guard
                .seen
                .retain(|_, seen_at| now_ts - *seen_at <= NONCE_RETENTION_SECS);
        }

        if guard.seen.len() >= MAX_REPLAY_ENTRIES {
            return Err(AuthError::TooManyRequests(
                "replay protection cache is temporarily full; retry shortly".into(),
            ));
        }

        guard.seen.insert(key, now_ts);
        Ok(())
    }
}

pub fn extract_bearer_token(headers: &HeaderMap) -> Option<String> {
    let val = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = val.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") && !token.trim().is_empty() {
        Some(token.trim().to_owned())
    } else {
        None
    }
}

pub async fn authenticate_session(
    store: &dyn HubStore,
    headers: &HeaderMap,
) -> Result<AccountRecord, AuthError> {
    let token = extract_bearer_token(headers)
        .ok_or_else(|| AuthError::Unauthorized("missing bearer session token".into()))?;
    let hash = sha256_hex(&token);
    store
        .get_account_by_session(&hash, Utc::now())
        .await?
        .ok_or_else(|| AuthError::Unauthorized("invalid or expired session token".into()))
}

struct ParsedSigHeaders {
    node_id: EndpointId,
    timestamp: i64,
    nonce: String,
    signature: String,
}

fn parse_sig_headers(headers: &HeaderMap) -> Result<ParsedSigHeaders, AuthError> {
    let node_id_str = headers
        .get(HEADER_NODE_ID)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AuthError::Unauthorized("missing X-Astmora-Node-Id".into()))?;
    let node_id = node_id_str
        .parse::<EndpointId>()
        .map_err(|_| AuthError::Unauthorized("invalid X-Astmora-Node-Id".into()))?;
    let ts_raw = headers
        .get(HEADER_TIMESTAMP)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| AuthError::Unauthorized("missing X-Astmora-Timestamp".into()))?;
    let timestamp = ts_raw
        .trim()
        .parse::<i64>()
        .map_err(|_| AuthError::Unauthorized("invalid X-Astmora-Timestamp".into()))?;
    let nonce = headers
        .get(HEADER_NONCE)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AuthError::Unauthorized("missing X-Astmora-Nonce".into()))?
        .to_owned();
    let signature = headers
        .get(HEADER_SIGNATURE)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AuthError::Unauthorized("missing X-Astmora-Signature".into()))?
        .to_owned();

    Ok(ParsedSigHeaders {
        node_id,
        timestamp,
        nonce,
        signature,
    })
}

/// Lightweight pre-body validation of signature headers (parses node_id, timestamp window, nonce
/// format, and presence of signature) so large-body endpoints like file upload can reject
/// unauthenticated or unauthorized callers BEFORE buffering body bytes in RAM.
pub fn precheck_device_sig_headers(headers: &HeaderMap) -> Result<EndpointId, AuthError> {
    let parsed = parse_sig_headers(headers)?;
    validate_timestamp_and_nonce(parsed.timestamp, &parsed.nonce, Utc::now().timestamp())?;
    Ok(parsed.node_id)
}

/// Verifies Ed25519 request signature and anti-replay window without requiring the device row to
/// exist yet (used during `POST /api/v1/devices/register`).
///
/// Order of checks:
/// 1. Parse headers and fail fast on expired timestamps / invalid nonce format.
/// 2. Verify the Ed25519 signature BEFORE recording anything in `NonceReplayCache` (prevents
///    unauthenticated attackers from poisoning/exhausting the replay cache).
/// 3. Record `(canonical_node_id, nonce)` in `NonceReplayCache` using canonical
///    `parsed.node_id.to_string()` to prevent case-permutation replay bypasses.
pub fn verify_unregistered_device_signature(
    replay_cache: &NonceReplayCache,
    method: &str,
    path_and_query: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<EndpointId, AuthError> {
    let parsed = parse_sig_headers(headers)?;
    let now_ts = Utc::now().timestamp();
    let clean_nonce = validate_timestamp_and_nonce(parsed.timestamp, &parsed.nonce, now_ts)?;
    verify_http_signature(
        &parsed.node_id,
        method,
        path_and_query,
        parsed.timestamp,
        clean_nonce,
        body,
        &parsed.signature,
    )
    .map_err(|e| AuthError::Unauthorized(e.to_string()))?;
    let canonical_node_id = parsed.node_id.to_string();
    replay_cache.check_and_record(&canonical_node_id, clean_nonce, parsed.timestamp, now_ts)?;
    Ok(parsed.node_id)
}

/// Verifies Ed25519 request signature, anti-replay, AND checks that the device is registered,
/// unrevoked, and its owning account is not disabled in `HubStore`.
pub async fn authenticate_device_signature(
    store: &dyn HubStore,
    replay_cache: &NonceReplayCache,
    method: &str,
    path_and_query: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<DeviceRecord, AuthError> {
    let node_id =
        verify_unregistered_device_signature(replay_cache, method, path_and_query, headers, body)?;
    let device = store
        .get_device(&node_id.to_string())
        .await?
        .ok_or_else(|| AuthError::Unauthorized("device not registered".into()))?;
    if device.revoked_at.is_some() {
        return Err(AuthError::Forbidden("device has been revoked".into()));
    }
    if store.is_account_disabled(&device.account_id).await? {
        return Err(AuthError::Forbidden("account has been disabled".into()));
    }
    Ok(device)
}

/// Offloads Ed25519 signature verification + SHA-256 body digest onto Tokio's blocking pool so
/// large uploads (up to 100 MiB) never starve async worker threads, while enforcing the exact
/// same signature-before-replay-cache, canonical node_id, revocation, and account-disabled checks.
pub async fn authenticate_device_signature_and_sha256_blocking(
    store: &dyn HubStore,
    replay_cache: &NonceReplayCache,
    method: String,
    path_and_query: String,
    headers: &HeaderMap,
    body: Bytes,
) -> Result<(DeviceRecord, String), AuthError> {
    let parsed = parse_sig_headers(headers)?;
    let now_ts = Utc::now().timestamp();
    let clean_nonce = validate_timestamp_and_nonce(parsed.timestamp, &parsed.nonce, now_ts)?.to_owned();
    let node_id = parsed.node_id;
    let timestamp = parsed.timestamp;
    let signature = parsed.signature;
    let nonce_for_verify = clean_nonce.clone();

    let digest_hex = tokio::task::spawn_blocking(move || -> Result<String, AuthError> {
        verify_http_signature(
            &node_id,
            &method,
            &path_and_query,
            timestamp,
            &nonce_for_verify,
            &body,
            &signature,
        )
        .map_err(|e| AuthError::Unauthorized(e.to_string()))?;
        Ok(hex_lower(&Sha256::digest(&body)))
    })
    .await
    .map_err(|e| AuthError::Internal(format!("signature verification task failed: {e}")))??;

    let canonical_node_id = node_id.to_string();
    replay_cache.check_and_record(&canonical_node_id, &clean_nonce, timestamp, now_ts)?;

    let device = store
        .get_device(&canonical_node_id)
        .await?
        .ok_or_else(|| AuthError::Unauthorized("device not registered".into()))?;
    if device.revoked_at.is_some() {
        return Err(AuthError::Forbidden("device has been revoked".into()));
    }
    if store.is_account_disabled(&device.account_id).await? {
        return Err(AuthError::Forbidden("account has been disabled".into()));
    }
    Ok((device, digest_hex))
}
