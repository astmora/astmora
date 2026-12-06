use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use argon2::{
    password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use astmora_mesh::proto::{
    hex_lower, verify_http_signature, HEADER_NODE_ID, HEADER_NONCE, HEADER_SIGNATURE,
    HEADER_TIMESTAMP,
};
use axum::http::{header::AUTHORIZATION, HeaderMap};
use chrono::Utc;
use iroh_base::EndpointId;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::store::{AccountRecord, DeviceRecord, HubStore, StoreError};

const TIMESTAMP_WINDOW_SECS: i64 = 60;
const NONCE_RETENTION_SECS: i64 = 120;

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("missing or invalid credentials: {0}")]
    Unauthorized(String),
    #[error("forbidden: {0}")]
    Forbidden(String),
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
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| AuthError::Internal(format!("password hash failed: {e}")))
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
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

#[derive(Clone, Default)]
pub struct NonceReplayCache {
    seen: Arc<Mutex<HashMap<(String, String), i64>>>,
}

impl NonceReplayCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check_and_record(
        &self,
        node_id: &str,
        nonce: &str,
        timestamp: i64,
        now_ts: i64,
    ) -> Result<(), AuthError> {
        if (now_ts - timestamp).abs() > TIMESTAMP_WINDOW_SECS {
            return Err(AuthError::Unauthorized(
                "request timestamp outside allowed ±60s window".into(),
            ));
        }
        let clean_nonce = nonce.trim();
        if clean_nonce.is_empty() || clean_nonce.len() > 128 {
            return Err(AuthError::Unauthorized("invalid nonce".into()));
        }

        let mut guard = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, seen_at| now_ts - *seen_at <= NONCE_RETENTION_SECS);
        let key = (node_id.to_owned(), clean_nonce.to_owned());
        if guard.contains_key(&key) {
            return Err(AuthError::Unauthorized("replayed request nonce".into()));
        }
        guard.insert(key, now_ts);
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
    node_id_str: String,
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
        .ok_or_else(|| AuthError::Unauthorized("missing X-Astmora-Node-Id".into()))?
        .to_owned();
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
        node_id_str,
        node_id,
        timestamp,
        nonce,
        signature,
    })
}

/// Verifies Ed25519 request signature and anti-replay window without requiring the device row to
/// exist yet (used during `POST /api/v1/devices/register`).
pub fn verify_unregistered_device_signature(
    replay_cache: &NonceReplayCache,
    method: &str,
    path_and_query: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<EndpointId, AuthError> {
    let parsed = parse_sig_headers(headers)?;
    replay_cache.check_and_record(
        &parsed.node_id_str,
        &parsed.nonce,
        parsed.timestamp,
        Utc::now().timestamp(),
    )?;
    verify_http_signature(
        &parsed.node_id,
        method,
        path_and_query,
        parsed.timestamp,
        &parsed.nonce,
        body,
        &parsed.signature,
    )
    .map_err(|e| AuthError::Unauthorized(e.to_string()))?;
    Ok(parsed.node_id)
}

/// Verifies Ed25519 request signature, anti-replay, AND checks that the device is registered and
/// unrevoked in `HubStore`.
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
    Ok(device)
}
