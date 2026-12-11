pub mod http;
pub mod mcp;
pub mod store;

use std::{path::PathBuf, sync::Arc};

use sha2::{Digest, Sha256};

use crate::store::PmStore;

#[derive(Debug, Clone)]
pub struct PmConfig {
    pub bind: String,
    pub db_path: PathBuf,
    pub public_url: Option<String>,
    pub token: Option<String>,
    pub astmora_url: Option<String>,
    pub event_secret: Option<String>,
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
            default_agent_id: "agent-lead".to_string(),
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub store: PmStore,
    pub config: PmConfig,
    pub http_client: reqwest::Client,
}

impl AppState {
    pub fn new(store: PmStore, config: PmConfig) -> Arc<Self> {
        Arc::new(Self {
            store,
            config,
            http_client: reqwest::Client::new(),
        })
    }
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
