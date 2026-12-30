pub mod http;
pub mod mcp;
pub mod store;

use std::{path::PathBuf, sync::Arc};

use chrono::Utc;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;

use crate::store::PmStore;

#[derive(Debug, Clone)]
pub struct PmConfig {
    pub bind: String,
    pub db_path: PathBuf,
    pub public_url: Option<String>,
    pub token: Option<String>,
    pub astmora_url: Option<String>,
    pub event_secret: Option<String>,
    /// Shared HMAC secret injected by Astmora (`ASTMORA_APP_SSO_SECRET`) to verify signed
    /// zero-login `X-Astmora-User-*` identity headers from Desktop & Private App Gateway.
    pub sso_secret: Option<String>,
    pub default_agent_id: String,
}

impl Default for PmConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:9100".to_string(),
            db_path: PathBuf::from(".astmora-pm/data.db"),
            public_url: None,
            token: None,
            astmora_url: None,
            event_secret: None,
            sso_secret: None,
            default_agent_id: "agent-lead".to_string(),
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub store: PmStore,
    pub config: PmConfig,
    pub http_client: reqwest::Client,
    pub events_tx: broadcast::Sender<Value>,
}

impl AppState {
    pub fn new(store: PmStore, config: PmConfig) -> Arc<Self> {
        let (events_tx, _) = broadcast::channel(128);
        Arc::new(Self {
            store,
            config,
            http_client: reqwest::Client::new(),
            events_tx,
        })
    }

    /// Broadcasts a real-time collaboration event to all connected SSE clients.
    pub fn broadcast_event(&self, kind: &str, project_id: Option<&str>, actor: &str) {
        let _ = self.events_tx.send(json!({
            "type": kind,
            "project_id": project_id,
            "actor": actor,
            "ts": Utc::now().to_rfc3339(),
        }));
    }
}

/// Decodes RFC 3986 percent-encoded UTF-8 header values (used by `X-Astmora-User-Name` and
/// `X-Astmora-Device-Name`).
pub fn percent_decode_utf8(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Computes RFC 2104 HMAC-SHA256 lowercase hex digest over `payload` using `secret`.
pub fn hmac_sha256_hex(secret: &str, payload: &[u8]) -> String {
    const BLOCK_SIZE: usize = 64;
    let key_bytes = secret.as_bytes();
    let mut key_block = [0u8; BLOCK_SIZE];
    if key_bytes.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(key_bytes);
        key_block[..hashed.len()].copy_from_slice(&hashed);
    } else {
        key_block[..key_bytes.len()].copy_from_slice(key_bytes);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(payload);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let result = outer.finalize();

    let mut hex = String::with_capacity(result.len() * 2);
    for byte in result {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
