//! Unified SQLite storage for the native Hub AI Gateway, sharing Hub's single `astmora-hub.db`
//! connection (`gateway_api_keys`, `gateway_usage`, `gateway_usage_body`, and
//! `hub_settings['gateway_engine_config']`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aes_gcm::{
    aead::{Aead, AeadCore, KeyInit, OsRng},
    Aes256Gcm, Key,
};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension};
use sha2::{Digest, Sha256};

use crate::gateway::config::GatewayEngineConfig;

const GATEWAY_ENGINE_CONFIG_KEY: &str = "gateway_engine_config";

/// Unified gateway SQLite store sharing `SqliteHubStore`'s connection on `astmora-hub.db`.
pub struct Store {
    conn: Arc<Mutex<Connection>>,
    last_body_prune: AtomicI64,
}

#[derive(Clone, serde::Serialize)]
pub struct ApiKey {
    pub id: i64,
    pub name: String,
    pub key_prefix: String,
    pub created_at: i64,
    pub revoked: bool,
    pub daily_limit: Option<i64>,
    pub monthly_limit: Option<i64>,
    pub daily_token_limit: Option<i64>,
    pub monthly_token_limit: Option<i64>,
    pub today_count: i64,
    pub total_count: i64,
    pub today_tokens: i64,
    pub month_tokens: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_account_id: Option<String>,
    #[serde(default)]
    pub credits_depleted: bool,
    #[serde(default)]
    pub credits_used: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plaintext: Option<String>,
}

pub struct NewKey {
    pub name: String,
    pub daily_limit: Option<i64>,
    pub monthly_limit: Option<i64>,
    pub daily_token_limit: Option<i64>,
    pub monthly_token_limit: Option<i64>,
}

pub const BODY_PREVIEW_LIMIT: usize = 256 * 1024;
const BODY_RETENTION_SECS: i64 = 24 * 60 * 60;
const MAX_STORED_BODIES: i64 = 500;
const BODY_PRUNE_INTERVAL_SECS: i64 = 5 * 60;

#[derive(Debug)]
pub struct KeyQuota {
    pub key_id: i64,
    pub daily_limit: Option<i64>,
    pub monthly_limit: Option<i64>,
    pub daily_token_limit: Option<i64>,
    pub monthly_token_limit: Option<i64>,
    pub external_account_id: Option<String>,
    pub credits_depleted: bool,
}

pub struct UsageRecord<'a> {
    pub key_id: i64,
    pub model: &'a str,
    pub upstream: &'a str,
    pub path: &'a str,
    pub status: Option<u16>,
    pub latency_ms: u64,
    pub failover_from: Option<&'a str>,
    pub error: Option<&'a str>,
}

#[derive(Debug, PartialEq)]
pub struct UsageRow {
    pub dim: String,
    pub requests: i64,
    pub latency_sum: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
}

#[derive(Debug, serde::Serialize)]
pub struct RequestRow {
    pub id: i64,
    pub ts: i64,
    pub key_name: String,
    pub model: String,
    pub upstream: String,
    pub path: String,
    pub status: Option<i64>,
    pub latency_ms: i64,
    pub failover_from: Option<String>,
    pub error: Option<String>,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
    pub credits_cost: i64,
    pub client_ip: String,
    pub user_agent: String,
}

#[derive(Debug, serde::Serialize)]
pub struct RequestDetail {
    #[serde(flatten)]
    pub row: RequestRow,
    pub request_body: Option<String>,
    pub response_body: Option<String>,
    pub request_truncated: bool,
    pub response_truncated: bool,
    pub body_stored: bool,
}

#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct UpstreamUsage {
    pub upstream: String,
    pub requests: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeyUsage {
    pub requests: i64,
    pub total_tokens: i64,
}

fn preview_text(bytes: &[u8]) -> (String, bool) {
    let limit = bytes.len().min(BODY_PREVIEW_LIMIT);
    let mut end = limit;
    while end > 0 && limit - end < 4 && std::str::from_utf8(&bytes[..end]).is_err() {
        end -= 1;
    }
    if std::str::from_utf8(&bytes[..end]).is_err() {
        end = limit;
    }
    let truncated = end < bytes.len();
    (
        String::from_utf8_lossy(&bytes[..end]).into_owned(),
        truncated,
    )
}

fn column_exists(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
    let exists = rows.filter_map(Result::ok).any(|name| name == column);
    Ok(exists)
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn day_start(ts: i64) -> i64 {
    ts - ts.rem_euclid(86400)
}

fn month_start(ts: i64) -> i64 {
    ts - ts.rem_euclid(30 * 86400)
}

pub fn hash_key(key: &str) -> String {
    let mut h = Sha256::new();
    h.update(key.as_bytes());
    format!("{:x}", h.finalize())
}

pub fn generate_key() -> String {
    use rand::RngCore;
    let mut b = [0u8; 20];
    rand::thread_rng().fill_bytes(&mut b);
    format!(
        "amk-{}",
        b.iter().map(|x| format!("{x:02x}")).collect::<String>()
    )
}

fn seal_key(master_secret: &str, plaintext: &str) -> anyhow::Result<(Vec<u8>, Vec<u8>)> {
    let mut digest = Sha256::new();
    digest.update(master_secret.as_bytes());
    let material = digest.finalize();
    let key = Key::<Aes256Gcm>::from_slice(&material);
    let cipher = Aes256Gcm::new(key);
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let ciphertext = cipher
        .encrypt(&nonce, plaintext.as_bytes())
        .map_err(|_| anyhow::anyhow!("encrypt api key"))?;
    Ok((nonce.to_vec(), ciphertext))
}

fn open_key(master_secret: &str, nonce: &[u8], ciphertext: &[u8]) -> anyhow::Result<String> {
    let mut digest = Sha256::new();
    digest.update(master_secret.as_bytes());
    let material = digest.finalize();
    let key = Key::<Aes256Gcm>::from_slice(&material);
    let cipher = Aes256Gcm::new(key);
    let nonce = aes_gcm::Nonce::from_slice(nonce);
    let plaintext = cipher
        .decrypt(nonce, ciphertext)
        .map_err(|_| anyhow::anyhow!("decrypt api key"))?;
    Ok(String::from_utf8(plaintext)?)
}

fn init_gateway_schema(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS hub_settings (
            key        TEXT PRIMARY KEY,
            value_json TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS gateway_api_keys (
            id                  INTEGER PRIMARY KEY AUTOINCREMENT,
            name                TEXT NOT NULL,
            key_prefix          TEXT NOT NULL,
            key_hash            TEXT NOT NULL UNIQUE,
            created_at          INTEGER NOT NULL,
            revoked             INTEGER NOT NULL DEFAULT 0,
            daily_limit         INTEGER,
            monthly_limit       INTEGER,
            daily_token_limit   INTEGER,
            monthly_token_limit INTEGER,
            key_nonce           BLOB,
            key_secret          BLOB,
            external_account_id TEXT,
            credits_depleted    INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_gateway_api_keys_account
            ON gateway_api_keys(external_account_id) WHERE external_account_id IS NOT NULL;
        CREATE TABLE IF NOT EXISTS gateway_usage (
            id            INTEGER PRIMARY KEY AUTOINCREMENT,
            ts            INTEGER NOT NULL,
            key_id        INTEGER NOT NULL,
            model         TEXT,
            upstream      TEXT,
            path          TEXT,
            status        INTEGER,
            latency_ms    INTEGER,
            failover_from TEXT,
            error         TEXT,
            input_tokens  INTEGER NOT NULL DEFAULT 0,
            output_tokens INTEGER NOT NULL DEFAULT 0,
            total_tokens  INTEGER NOT NULL DEFAULT 0,
            credits_cost  INTEGER NOT NULL DEFAULT 0,
            client_ip     TEXT,
            user_agent    TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_gateway_usage_key_ts ON gateway_usage(key_id, ts);
        CREATE INDEX IF NOT EXISTS idx_gateway_usage_ts ON gateway_usage(ts);
        CREATE TABLE IF NOT EXISTS gateway_usage_body (
            usage_id           INTEGER PRIMARY KEY,
            request_body       TEXT,
            response_body      TEXT,
            request_truncated  INTEGER NOT NULL DEFAULT 0,
            response_truncated INTEGER NOT NULL DEFAULT 0
        );",
    )?;
    for (column, declaration) in [
        ("credits_cost", "INTEGER NOT NULL DEFAULT 0"),
        ("client_ip", "TEXT"),
        ("user_agent", "TEXT"),
    ] {
        if !column_exists(conn, "gateway_usage", column)? {
            conn.execute_batch(&format!(
                "ALTER TABLE gateway_usage ADD COLUMN {column} {declaration}"
            ))?;
        }
    }
    Ok(())
}

impl Store {
    /// Attach to Hub's shared `astmora-hub.db` SQLite connection (single database, single WAL).
    pub fn from_shared_conn(conn: Arc<Mutex<Connection>>) -> anyhow::Result<Self> {
        {
            let guard = conn.lock().unwrap_or_else(|e| e.into_inner());
            init_gateway_schema(&guard)?;
        }
        Ok(Self {
            conn,
            last_body_prune: AtomicI64::new(0),
        })
    }

    /// Standalone in-memory SQLite store for unit tests.
    pub fn open_in_memory() -> anyhow::Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::from_shared_conn(Arc::new(Mutex::new(conn)))
    }

    /// Load the persisted [`GatewayEngineConfig`] from `hub_settings` inside `astmora-hub.db`.
    pub fn load_engine_config(&self) -> anyhow::Result<Option<GatewayEngineConfig>> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let raw: Option<String> = conn
            .query_row(
                "SELECT value_json FROM hub_settings WHERE key = ?1",
                [GATEWAY_ENGINE_CONFIG_KEY],
                |r| r.get(0),
            )
            .optional()?;
        let Some(json_str) = raw else {
            return Ok(None);
        };
        let mut cfg: GatewayEngineConfig = serde_json::from_str(&json_str)?;
        for upstream in &mut cfg.upstreams {
            upstream.normalize_protocol_urls();
        }
        cfg.publish_models();
        Ok(Some(cfg))
    }

    /// Persist [`GatewayEngineConfig`] atomically into `hub_settings` inside `astmora-hub.db`.
    pub fn save_engine_config(&self, cfg: &GatewayEngineConfig) -> anyhow::Result<()> {
        let json_str = serde_json::to_string(cfg)?;
        let now_str = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO hub_settings (key, value_json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET
                 value_json = excluded.value_json,
                 updated_at = excluded.updated_at",
            rusqlite::params![GATEWAY_ENGINE_CONFIG_KEY, json_str, now_str],
        )?;
        Ok(())
    }

    pub fn verify(&self, key: &str) -> Option<KeyQuota> {
        let hash = hash_key(key);
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT id, daily_limit, monthly_limit, daily_token_limit, monthly_token_limit,
                    external_account_id, COALESCE(credits_depleted, 0)
             FROM gateway_api_keys
             WHERE key_hash = ?1 AND revoked = 0",
            [&hash],
            |r| {
                Ok(KeyQuota {
                    key_id: r.get(0)?,
                    daily_limit: r.get(1)?,
                    monthly_limit: r.get(2)?,
                    daily_token_limit: r.get(3)?,
                    monthly_token_limit: r.get(4)?,
                    external_account_id: r.get(5)?,
                    credits_depleted: r.get::<_, i64>(6)? != 0,
                })
            },
        )
        .ok()
    }

    #[cfg(test)]
    pub fn create_key(&self, nk: NewKey) -> anyhow::Result<(ApiKey, String)> {
        self.create_key_with_secret(nk, "")
    }

    pub fn create_key_with_secret(
        &self,
        nk: NewKey,
        master_secret: &str,
    ) -> anyhow::Result<(ApiKey, String)> {
        let plain = generate_key();
        let hash = hash_key(&plain);
        let prefix = plain[..12].to_string();
        let sealed = if master_secret.trim().is_empty() {
            None
        } else {
            Some(seal_key(master_secret, &plain)?)
        };
        let ts = now();
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO gateway_api_keys (name, key_prefix, key_hash, created_at, daily_limit, monthly_limit, daily_token_limit, monthly_token_limit, key_nonce, key_secret)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            rusqlite::params![
                nk.name,
                prefix,
                hash,
                ts,
                nk.daily_limit,
                nk.monthly_limit,
                nk.daily_token_limit,
                nk.monthly_token_limit,
                sealed.as_ref().map(|(nonce, _)| nonce.clone()),
                sealed.as_ref().map(|(_, ciphertext)| ciphertext.clone())
            ],
        )?;
        let id = conn.last_insert_rowid();
        Ok((
            ApiKey {
                id,
                name: nk.name,
                key_prefix: prefix,
                created_at: ts,
                revoked: false,
                daily_limit: nk.daily_limit,
                monthly_limit: nk.monthly_limit,
                daily_token_limit: nk.daily_token_limit,
                monthly_token_limit: nk.monthly_token_limit,
                today_count: 0,
                total_count: 0,
                today_tokens: 0,
                month_tokens: 0,
                external_account_id: None,
                credits_depleted: false,
                credits_used: 0,
                plaintext: Some(plain.clone()),
            },
            plain,
        ))
    }

    /// Idempotently provision or return the Hub-account-bound gateway API key.
    #[allow(clippy::too_many_arguments)]
    pub fn provision_account_key(
        &self,
        account_id: &str,
        name: &str,
        master_secret: &str,
        credits_depleted: bool,
        daily_token_limit: Option<i64>,
        monthly_token_limit: Option<i64>,
        rotate: bool,
    ) -> anyhow::Result<(ApiKey, String, bool)> {
        let account_id = account_id.trim();
        if account_id.is_empty() {
            anyhow::bail!("account_id must not be empty");
        }
        let display_name = if name.trim().is_empty() {
            format!("hub:{account_id}")
        } else {
            name.trim().to_owned()
        };
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());

        let existing: Option<(i64, String, i64, Option<Vec<u8>>, Option<Vec<u8>>)> = conn
            .query_row(
                "SELECT id, key_prefix, created_at, key_nonce, key_secret
                 FROM gateway_api_keys
                 WHERE external_account_id = ?1 AND revoked = 0
                 ORDER BY id DESC LIMIT 1",
                [account_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;

        if !rotate {
            if let Some((id, prefix, created_at, Some(nonce), Some(cipher))) = existing {
                if !master_secret.trim().is_empty() {
                    if let Ok(plain) = open_key(master_secret, &nonce, &cipher) {
                        conn.execute(
                            "UPDATE gateway_api_keys
                             SET name = ?1, credits_depleted = ?2, daily_token_limit = ?3, monthly_token_limit = ?4
                             WHERE id = ?5",
                            rusqlite::params![
                                display_name,
                                if credits_depleted { 1 } else { 0 },
                                daily_token_limit,
                                monthly_token_limit,
                                id
                            ],
                        )?;
                        let credits_used: i64 = conn
                            .query_row(
                                "SELECT COALESCE(SUM(credits_cost), 0) FROM gateway_usage WHERE key_id = ?1",
                                [id],
                                |r| r.get(0),
                            )
                            .unwrap_or(0);
                        return Ok((
                            ApiKey {
                                id,
                                name: display_name,
                                key_prefix: prefix,
                                created_at,
                                revoked: false,
                                daily_limit: None,
                                monthly_limit: None,
                                daily_token_limit,
                                monthly_token_limit,
                                today_count: 0,
                                total_count: 0,
                                today_tokens: 0,
                                month_tokens: 0,
                                external_account_id: Some(account_id.to_owned()),
                                credits_depleted,
                                credits_used,
                                plaintext: Some(plain.clone()),
                            },
                            plain,
                            false,
                        ));
                    }
                }
            }
        }

        conn.execute(
            "UPDATE gateway_api_keys SET revoked = 1 WHERE external_account_id = ?1 AND revoked = 0",
            [account_id],
        )?;
        let plain = generate_key();
        let hash = hash_key(&plain);
        let prefix = plain[..12].to_string();
        let sealed = if master_secret.trim().is_empty() {
            None
        } else {
            Some(seal_key(master_secret, &plain)?)
        };
        let ts = now();
        conn.execute(
            "INSERT INTO gateway_api_keys (
                name, key_prefix, key_hash, created_at,
                daily_token_limit, monthly_token_limit,
                key_nonce, key_secret, external_account_id, credits_depleted
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            rusqlite::params![
                display_name,
                prefix,
                hash,
                ts,
                daily_token_limit,
                monthly_token_limit,
                sealed.as_ref().map(|(n, _)| n.clone()),
                sealed.as_ref().map(|(_, c)| c.clone()),
                account_id,
                if credits_depleted { 1 } else { 0 },
            ],
        )?;
        let id = conn.last_insert_rowid();
        Ok((
            ApiKey {
                id,
                name: display_name,
                key_prefix: prefix,
                created_at: ts,
                revoked: false,
                daily_limit: None,
                monthly_limit: None,
                daily_token_limit,
                monthly_token_limit,
                today_count: 0,
                total_count: 0,
                today_tokens: 0,
                month_tokens: 0,
                external_account_id: Some(account_id.to_owned()),
                credits_depleted,
                credits_used: 0,
                plaintext: Some(plain.clone()),
            },
            plain,
            true,
        ))
    }

    pub fn count_provisioned_accounts(&self) -> u64 {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT COUNT(DISTINCT external_account_id)
             FROM gateway_api_keys
             WHERE external_account_id IS NOT NULL AND revoked = 0",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
        .max(0) as u64
    }

    pub fn list_provisioned_account_ids(&self) -> Vec<String> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(mut stmt) = conn.prepare(
            "SELECT DISTINCT external_account_id
             FROM gateway_api_keys
             WHERE external_account_id IS NOT NULL AND revoked = 0",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |r| r.get::<_, String>(0))
            .ok()
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .collect()
    }

    pub fn set_account_key_depleted(&self, account_id: &str, depleted: bool) -> anyhow::Result<usize> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let n = conn.execute(
            "UPDATE gateway_api_keys SET credits_depleted = ?1
             WHERE external_account_id = ?2 AND revoked = 0",
            rusqlite::params![if depleted { 1 } else { 0 }, account_id.trim()],
        )?;
        Ok(n)
    }

    pub fn set_credits_cost(&self, usage_id: i64, credits: i64) {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let _ = conn.execute(
            "UPDATE gateway_usage SET credits_cost = ?1 WHERE id = ?2",
            rusqlite::params![credits.max(0), usage_id],
        );
    }

    pub fn revoke_key(&self, id: i64) -> anyhow::Result<bool> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        Ok(conn.execute("UPDATE gateway_api_keys SET revoked = 1 WHERE id = ?1", [id])? > 0)
    }

    pub fn list_keys(&self) -> anyhow::Result<Vec<ApiKey>> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT k.id, k.name, k.key_prefix, k.created_at, k.revoked,
                    k.daily_limit, k.monthly_limit, k.daily_token_limit, k.monthly_token_limit,
                    (SELECT COUNT(*) FROM gateway_usage u WHERE u.key_id = k.id AND u.ts >= ?2) AS today_count,
                    (SELECT COUNT(*) FROM gateway_usage u WHERE u.key_id = k.id) AS total_count,
                    (SELECT COALESCE(SUM(u.total_tokens), 0) FROM gateway_usage u WHERE u.key_id = k.id AND u.ts >= ?2) AS today_tokens,
                    (SELECT COALESCE(SUM(u.total_tokens), 0) FROM gateway_usage u WHERE u.key_id = k.id AND u.ts >= ?3) AS month_tokens,
                    k.external_account_id,
                    COALESCE(k.credits_depleted, 0),
                    (SELECT COALESCE(SUM(u.credits_cost), 0) FROM gateway_usage u WHERE u.key_id = k.id) AS credits_used
             FROM gateway_api_keys k ORDER BY k.id",
        )?;
        let t = now();
        let rows = stmt.query_map([t, day_start(t), month_start(t)], |r| {
            Ok(ApiKey {
                id: r.get(0)?,
                name: r.get(1)?,
                key_prefix: r.get(2)?,
                created_at: r.get(3)?,
                revoked: r.get(4)?,
                daily_limit: r.get(5)?,
                monthly_limit: r.get(6)?,
                daily_token_limit: r.get(7)?,
                monthly_token_limit: r.get(8)?,
                today_count: r.get(9)?,
                total_count: r.get(10)?,
                today_tokens: r.get(11)?,
                month_tokens: r.get(12)?,
                external_account_id: r.get(13)?,
                credits_depleted: r.get::<_, i64>(14)? != 0,
                credits_used: r.get(15)?,
                plaintext: None,
            })
        })?;
        Ok(rows.filter_map(|x| x.ok()).collect())
    }

    pub fn reveal_keys(&self, keys: &mut [ApiKey], master_secret: &str) -> anyhow::Result<()> {
        if master_secret.trim().is_empty() || keys.is_empty() {
            return Ok(());
        }
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut sealed = HashMap::new();
        let mut stmt = conn.prepare("SELECT id, key_nonce, key_secret FROM gateway_api_keys")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<Vec<u8>>>(1)?,
                row.get::<_, Option<Vec<u8>>>(2)?,
            ))
        })?;
        for row in rows.filter_map(Result::ok) {
            if let (Some(nonce), Some(ciphertext)) = (row.1, row.2) {
                sealed.insert(row.0, (nonce, ciphertext));
            }
        }
        for key in keys {
            if let Some((nonce, ciphertext)) = sealed.get(&key.id) {
                key.plaintext = Some(open_key(master_secret, nonce, ciphertext)?);
            }
        }
        Ok(())
    }

    pub fn check_quota(
        &self,
        key_id: i64,
        daily: Option<i64>,
        monthly: Option<i64>,
        daily_tokens: Option<i64>,
        monthly_tokens: Option<i64>,
    ) -> bool {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let t = now();
        if let Some(d) = daily {
            let n: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM gateway_usage WHERE key_id = ?1 AND ts >= ?2",
                    [key_id, day_start(t)],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if n >= d {
                return false;
            }
        }
        if let Some(m) = monthly {
            let n: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM gateway_usage WHERE key_id = ?1 AND ts >= ?2",
                    [key_id, month_start(t)],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if n >= m {
                return false;
            }
        }
        if let Some(limit) = daily_tokens {
            let used: i64 = conn
                .query_row(
                    "SELECT COALESCE(SUM(total_tokens), 0) FROM gateway_usage WHERE key_id = ?1 AND ts >= ?2",
                    [key_id, day_start(t)],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            if used >= limit {
                return false;
            }
        }
        if let Some(limit) = monthly_tokens {
            let used: i64 = conn
                .query_row(
                    "SELECT COALESCE(SUM(total_tokens), 0) FROM gateway_usage WHERE key_id = ?1 AND ts >= ?2",
                    [key_id, month_start(t)],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            if used >= limit {
                return false;
            }
        }
        true
    }

    pub fn record_usage(&self, rec: UsageRecord<'_>) -> Option<i64> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO gateway_usage (ts, key_id, model, upstream, path, status, latency_ms, failover_from, error)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![
                now(),
                rec.key_id,
                rec.model,
                rec.upstream,
                rec.path,
                rec.status.map(|s| s as i64),
                rec.latency_ms as i64,
                rec.failover_from,
                rec.error
            ],
        )
        .ok()
        .map(|_| conn.last_insert_rowid())
    }

    pub fn set_origin(&self, usage_id: i64, client_ip: &str, user_agent: &str) {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(error) = conn.execute(
            "UPDATE gateway_usage SET client_ip = ?1, user_agent = ?2 WHERE id = ?3",
            rusqlite::params![client_ip, user_agent, usage_id],
        ) {
            tracing::warn!("gateway request origin was not stored: {error}");
        }
    }

    pub fn set_token_usage(&self, usage_id: i64, input: u64, output: u64) {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let _ = conn.execute(
            "UPDATE gateway_usage SET input_tokens = ?1, output_tokens = ?2, total_tokens = ?3 WHERE id = ?4",
            rusqlite::params![input as i64, output as i64, input.saturating_add(output) as i64, usage_id],
        );
    }

    pub fn usage_summary(&self, by: &str, since: i64) -> anyhow::Result<Vec<UsageRow>> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let (expr, extra_where) = match by {
            "model" => ("model", "AND model IS NOT NULL AND TRIM(model) != ''"),
            "upstream" => (
                "upstream",
                "AND upstream IS NOT NULL AND TRIM(upstream) != '' AND TRIM(upstream) != '-'",
            ),
            "day" => ("date(ts, 'unixepoch')", ""),
            _ => (
                "(SELECT name FROM gateway_api_keys k WHERE k.id = key_id)",
                "",
            ),
        };
        let sql = format!(
            "SELECT {expr} AS dim, COUNT(*), SUM(latency_ms),
                    SUM(input_tokens), SUM(output_tokens), SUM(total_tokens)
             FROM gateway_usage WHERE ts >= ?1 {extra_where} GROUP BY dim ORDER BY COUNT(*) DESC LIMIT 200"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([since], |r| {
            Ok(UsageRow {
                dim: r.get::<_, Option<String>>(0)?.unwrap_or("-".into()),
                requests: r.get(1)?,
                latency_sum: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                input_tokens: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                output_tokens: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                total_tokens: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
            })
        })?;
        Ok(rows.filter_map(|x| x.ok()).collect())
    }

    pub fn list_requests(
        &self,
        since: i64,
        before_id: Option<i64>,
        limit: i64,
    ) -> anyhow::Result<Vec<RequestRow>> {
        let limit = limit.clamp(1, 201);
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT u.id, u.ts,
                    COALESCE((SELECT name FROM gateway_api_keys k WHERE k.id = u.key_id), ''),
                    COALESCE(u.model, ''), COALESCE(u.upstream, ''), COALESCE(u.path, ''),
                    u.status, COALESCE(u.latency_ms, 0), u.failover_from, u.error,
                    COALESCE(u.input_tokens, 0), COALESCE(u.output_tokens, 0), COALESCE(u.total_tokens, 0),
                    COALESCE(u.credits_cost, 0),
                    COALESCE(u.client_ip, ''), COALESCE(u.user_agent, '')
             FROM gateway_usage u
             WHERE u.ts >= :since AND (:before IS NULL OR u.id < :before)
             ORDER BY u.id DESC
             LIMIT :limit",
        )?;
        let rows = stmt.query_map(
            rusqlite::named_params! { ":since": since, ":before": before_id, ":limit": limit },
            |row| {
                Ok(RequestRow {
                    id: row.get(0)?,
                    ts: row.get(1)?,
                    key_name: row.get(2)?,
                    model: row.get(3)?,
                    upstream: row.get(4)?,
                    path: row.get(5)?,
                    status: row.get(6)?,
                    latency_ms: row.get(7)?,
                    failover_from: row.get(8)?,
                    error: row.get(9)?,
                    input_tokens: row.get(10)?,
                    output_tokens: row.get(11)?,
                    total_tokens: row.get(12)?,
                    credits_cost: row.get(13)?,
                    client_ip: row.get(14)?,
                    user_agent: row.get(15)?,
                })
            },
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn set_request_body(&self, usage_id: i64, bytes: &[u8]) {
        self.maybe_prune_body(false);
        self.write_body(usage_id, true, bytes, false);
    }

    pub fn set_response_body(&self, usage_id: i64, bytes: &[u8], truncated: bool) {
        self.maybe_prune_body(false);
        self.write_body(usage_id, false, bytes, truncated);
    }

    fn maybe_prune_body(&self, force: bool) {
        let current = now();
        let last = self.last_body_prune.load(Ordering::SeqCst);
        if !force && last != 0 && current.saturating_sub(last) < BODY_PRUNE_INTERVAL_SECS {
            return;
        }
        if self
            .last_body_prune
            .compare_exchange(last, current, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }

        let cutoff = current - BODY_RETENTION_SECS;
        let result = (|| -> anyhow::Result<()> {
            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute(
                "DELETE FROM gateway_usage_body
                 WHERE usage_id IN (SELECT id FROM gateway_usage WHERE ts < ?1)",
                rusqlite::params![cutoff],
            )?;
            let boundary: Option<i64> = conn
                .query_row(
                    "SELECT usage_id FROM gateway_usage_body ORDER BY usage_id DESC LIMIT 1 OFFSET ?1",
                    rusqlite::params![MAX_STORED_BODIES - 1],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(boundary) = boundary {
                conn.execute(
                    "DELETE FROM gateway_usage_body WHERE usage_id < ?1",
                    rusqlite::params![boundary],
                )?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            tracing::warn!("gateway usage body retention cleanup failed: {error}");
        }
    }

    fn write_body(&self, usage_id: i64, request: bool, bytes: &[u8], already_truncated: bool) {
        let (text, cut) = preview_text(bytes);
        let truncated = already_truncated || cut;
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let result = if request {
            conn.execute(
                "INSERT INTO gateway_usage_body (usage_id, request_body, request_truncated)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(usage_id) DO UPDATE SET
                    request_body = excluded.request_body,
                    request_truncated = excluded.request_truncated",
                rusqlite::params![usage_id, text, truncated as i64],
            )
        } else {
            conn.execute(
                "INSERT INTO gateway_usage_body (usage_id, response_body, response_truncated)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(usage_id) DO UPDATE SET
                    response_body = excluded.response_body,
                    response_truncated = excluded.response_truncated",
                rusqlite::params![usage_id, text, truncated as i64],
            )
        };
        if let Err(error) = result {
            tracing::warn!("gateway usage body was not stored: {error}");
        }
    }

    pub fn request_detail(&self, id: i64) -> anyhow::Result<Option<RequestDetail>> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT u.id, u.ts,
                    COALESCE((SELECT name FROM gateway_api_keys k WHERE k.id = u.key_id), ''),
                    COALESCE(u.model, ''), COALESCE(u.upstream, ''), COALESCE(u.path, ''),
                    u.status, COALESCE(u.latency_ms, 0), u.failover_from, u.error,
                    COALESCE(u.input_tokens, 0), COALESCE(u.output_tokens, 0), COALESCE(u.total_tokens, 0),
                    COALESCE(u.credits_cost, 0),
                    COALESCE(u.client_ip, ''), COALESCE(u.user_agent, ''),
                    b.request_body, b.response_body,
                    COALESCE(b.request_truncated, 0), COALESCE(b.response_truncated, 0),
                    CASE WHEN b.usage_id IS NULL THEN 0 ELSE 1 END
             FROM gateway_usage u
             LEFT JOIN gateway_usage_body b ON b.usage_id = u.id
             WHERE u.id = ?1",
        )?;
        let detail = stmt.query_row([id], |row| {
            Ok(RequestDetail {
                row: RequestRow {
                    id: row.get(0)?,
                    ts: row.get(1)?,
                    key_name: row.get(2)?,
                    model: row.get(3)?,
                    upstream: row.get(4)?,
                    path: row.get(5)?,
                    status: row.get(6)?,
                    latency_ms: row.get(7)?,
                    failover_from: row.get(8)?,
                    error: row.get(9)?,
                    input_tokens: row.get(10)?,
                    output_tokens: row.get(11)?,
                    total_tokens: row.get(12)?,
                    credits_cost: row.get(13)?,
                    client_ip: row.get(14)?,
                    user_agent: row.get(15)?,
                },
                request_body: row.get(16)?,
                response_body: row.get(17)?,
                request_truncated: row.get::<_, i64>(18)? != 0,
                response_truncated: row.get::<_, i64>(19)? != 0,
                body_stored: row.get::<_, i64>(20)? != 0,
            })
        });
        match detail {
            Ok(detail) => Ok(Some(detail)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub fn usage_totals(&self, since: i64) -> anyhow::Result<(i64, i64, i64, i64)> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(input_tokens), 0),
                    COALESCE(SUM(output_tokens), 0), COALESCE(SUM(total_tokens), 0)
             FROM gateway_usage WHERE ts >= ?1",
            [since],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .map_err(Into::into)
    }

    pub fn usage_error_count(&self, since: i64) -> anyhow::Result<i64> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT COUNT(*) FROM gateway_usage WHERE ts >= ?1 AND (status IS NULL OR status >= 400)",
            [since],
            |row| row.get(0),
        )
        .map_err(Into::into)
    }

    pub fn upstream_usage_totals(&self, since: i64) -> anyhow::Result<Vec<UpstreamUsage>> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn.prepare(
            "SELECT COALESCE(upstream, ''), COUNT(*),
                    COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0),
                    COALESCE(SUM(total_tokens), 0)
             FROM gateway_usage WHERE ts >= ?1 AND upstream IS NOT NULL AND TRIM(upstream) != '' AND TRIM(upstream) != '-'
             GROUP BY upstream ORDER BY COUNT(*) DESC LIMIT 200",
        )?;
        let rows = stmt.query_map([since], |row| {
            Ok(UpstreamUsage {
                upstream: row.get(0)?,
                requests: row.get(1)?,
                input_tokens: row.get(2)?,
                output_tokens: row.get(3)?,
                total_tokens: row.get(4)?,
            })
        })?;
        Ok(rows.filter_map(|x| x.ok()).collect())
    }

    pub fn key_usage(&self, key_id: i64) -> anyhow::Result<KeyUsage> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let t = now();
        let usage = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(total_tokens), 0) FROM gateway_usage WHERE key_id = ?1 AND ts >= ?2",
                [key_id, day_start(t)],
                |row| {
                    Ok(KeyUsage {
                        requests: row.get(0)?,
                        total_tokens: row.get(1)?,
                    })
                },
            )
            .unwrap_or(KeyUsage {
                requests: 0,
                total_tokens: 0,
            });
        Ok(usage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unified_store_persists_engine_config_keys_and_usage_in_one_db() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.load_engine_config().unwrap().is_none());

        let cfg = GatewayEngineConfig::from_legacy_yaml(
            "upstreams: [{name: ds, base_url: 'https://api.deepseek.com/v1', api_key: sk-test, models: [deepseek-chat]}]",
        )
        .unwrap();
        store.save_engine_config(&cfg).unwrap();
        let loaded = store.load_engine_config().unwrap().unwrap();
        assert_eq!(loaded.upstreams.len(), 1);
        assert_eq!(loaded.model_catalog[0].id, "deepseek-chat");

        let (k1, plain1, created1) = store
            .provision_account_key("acc_1", "hub:alice", "master-secret", false, None, None, false)
            .unwrap();
        assert!(created1);
        assert_eq!(store.count_provisioned_accounts(), 1);

        let (k2, plain2, created2) = store
            .provision_account_key("acc_1", "hub:alice", "master-secret", false, None, None, false)
            .unwrap();
        assert!(!created2);
        assert_eq!(k1.id, k2.id);
        assert_eq!(plain1, plain2);

        let uid = store
            .record_usage(UsageRecord {
                key_id: k1.id,
                model: "deepseek-chat",
                upstream: "ds",
                path: "/v1/chat/completions",
                status: Some(200),
                latency_ms: 42,
                failover_from: None,
                error: None,
            })
            .unwrap();
        store.set_token_usage(uid, 120, 30);
        store.set_credits_cost(uid, 5);
        assert_eq!(store.usage_totals(0).unwrap(), (1, 120, 30, 150));
        let reqs = store.list_requests(0, None, 10).unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].credits_cost, 5);
    }
}
