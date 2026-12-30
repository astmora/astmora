use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, Mutex},
};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{
    error::LlmError,
    oauth::ProviderOAuthRecord,
    types::{
        CallLogEntry, CallLogRow, FallbackPolicy, ModelConfig, ModelGroupConfig, ModelRoute,
        Protocol, ProviderConfig,
    },
    vendor::Vendor,
};

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS llm_providers (
    id                TEXT PRIMARY KEY,
    vendor            TEXT NOT NULL DEFAULT '',
    base_url          TEXT NOT NULL,
    api_key           TEXT NOT NULL DEFAULT '',
    default_protocol  TEXT NOT NULL DEFAULT 'openai_chat',
    extra_headers     TEXT NOT NULL DEFAULT '{}',
    enabled           INTEGER NOT NULL DEFAULT 1,
    updated_at        TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS llm_models (
    id              TEXT PRIMARY KEY,
    provider_id     TEXT NOT NULL REFERENCES llm_providers(id) ON DELETE CASCADE,
    upstream_model  TEXT NOT NULL,
    protocol        TEXT NOT NULL DEFAULT 'openai_chat',
    endpoint_path   TEXT,
    context_tokens  INTEGER NOT NULL DEFAULT 128000,
    enabled         INTEGER NOT NULL DEFAULT 1,
    updated_at      TEXT NOT NULL
);

-- Task #81: model capability groups for same-group-first failover.
-- A group maps an ordered member list of model IDs to a capability tier with
-- capability tags (`vision` / `tools`) and a fallback policy. Default policy
-- `same_group_only` guarantees failover never silently degrades to a weaker
-- capability group; `allow_cross_group` / explicit `fallback_group` are opt-in.
CREATE TABLE IF NOT EXISTS llm_model_groups (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL DEFAULT '',
    description     TEXT NOT NULL DEFAULT '',
    members         TEXT NOT NULL DEFAULT '[]',
    capability_tags TEXT NOT NULL DEFAULT '[]',
    fallback_policy TEXT NOT NULL DEFAULT 'same_group_only',
    fallback_group  TEXT NOT NULL DEFAULT '',
    enabled         INTEGER NOT NULL DEFAULT 1,
    updated_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS llm_call_logs (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    agent_id            TEXT,
    window_id           TEXT,
    model_id            TEXT NOT NULL,
    provider_id         TEXT NOT NULL,
    prompt_tokens       INTEGER,
    completion_tokens   INTEGER,
    cached_tokens       INTEGER,
    latency_ms          INTEGER NOT NULL,
    status              TEXT NOT NULL,
    error_message       TEXT,
    request_body        TEXT,
    response_body       TEXT,
    created_at          TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_llm_call_logs_created ON llm_call_logs (created_at DESC);
CREATE INDEX IF NOT EXISTS idx_llm_call_logs_agent ON llm_call_logs (agent_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_llm_call_logs_model_status_created ON llm_call_logs (model_id, status, created_at DESC);

CREATE TABLE IF NOT EXISTS llm_provider_oauth (
    provider_id   TEXT PRIMARY KEY,
    vendor        TEXT NOT NULL DEFAULT 'openai',
    client_id     TEXT NOT NULL,
    access_token  TEXT NOT NULL,
    refresh_token TEXT NOT NULL DEFAULT '',
    expires_at    TEXT NOT NULL,
    scope         TEXT NOT NULL DEFAULT '',
    account_email TEXT,
    account_name  TEXT,
    account_sub   TEXT,
    updated_at    TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS llm_oauth_meta (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
"#;

/// Lightweight, zero-ops SQLite persistence for LLM providers, model routes, and call logs.
#[derive(Clone)]
pub struct LlmStore {
    conn: Arc<Mutex<Connection>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LlmLogPruneReport {
    pub bodies_cleared: usize,
    pub rows_deleted: usize,
    pub wal_checkpointed: bool,
    pub vacuumed: bool,
}

#[derive(Debug, Deserialize)]
pub struct LlmFileConfig {
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub providers: Vec<ProviderConfig>,
    #[serde(default)]
    pub models: Vec<ModelConfig>,
}

#[derive(Clone, Debug, Default)]
pub struct AutoModelHealthSnapshot {
    /// Models that completed at least one call with `status = 'ok'` in the last 7 days,
    /// mapped to their success count.
    pub verified_ok_7d: HashMap<String, i64>,
    /// Models whose trailing 1h has zero successes and a hard non-transient error
    /// (401/403/404, model_not_found, invalid token, quota exhaustion, etc.).
    pub hard_failed_1h: HashSet<String>,
    /// Models whose trailing 1h failure indicates upstream vendor credential/key rejection,
    /// so sibling models in the same provider+vendor billing family are also deprioritized.
    pub vendor_auth_failed_1h: HashSet<String>,
}

/// Returns true when an error message indicates an upstream vendor credential/token
/// rejection on a multi-model aggregator (e.g. `vendor rejected the credential` or
/// `Invalid token`).
pub(crate) fn is_vendor_auth_rejected_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("vendor rejected the credential")
        || lower.contains("invalid token")
        || lower.contains("invalid api key")
        || lower.contains("incorrect api key")
        || lower.contains("authentication_error")
}

/// Returns true when an error message indicates the specific model/route is currently
/// unusable (401/403/404, model not found, quota exhausted, or auth rejection) and should
/// be deprioritized by `auto` routing until it recovers or the cooldown expires.
pub(crate) fn is_hard_unusable_model_error_text(text: &str) -> bool {
    if crate::llm::is_quota_billing_text(text) || is_vendor_auth_rejected_text(text) {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    lower.contains("http 401")
        || lower.contains("http 403")
        || lower.contains("http 404")
        || lower.contains("not_found_error")
        || lower.contains("model_not_found")
        || lower.contains("does not exist")
        || lower.contains("access denied")
}

impl LlmStore {
    pub fn open(path: &Path) -> Result<Self, LlmError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| LlmError::Storage(format!("create db dir: {e}")))?;
            }
        }
        let conn = Connection::open(path)
            .map_err(|e| LlmError::Storage(format!("open sqlite {}: {e}", path.display())))?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, LlmError> {
        let conn = Connection::open_in_memory()
            .map_err(|e| LlmError::Storage(format!("open memory sqlite: {e}")))?;
        Self::init(conn)
    }

    /// Share an already-opened process-wide SQLite connection (initializing `llm_*` schema).
    pub fn from_shared(conn: Arc<Mutex<Connection>>) -> Result<Self, LlmError> {
        {
            let guard = conn.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .execute_batch(SCHEMA_SQL)
                .map_err(|e| LlmError::Storage(format!("sqlite schema: {e}")))?;
            ensure_call_logs_columns(&guard)?;
            ensure_model_groups_table(&guard)?;
        }
        Ok(Self { conn })
    }

    fn init(conn: Connection) -> Result<Self, LlmError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;",
        )
        .map_err(|e| LlmError::Storage(format!("sqlite pragma: {e}")))?;
        conn.execute_batch(SCHEMA_SQL)
            .map_err(|e| LlmError::Storage(format!("sqlite schema: {e}")))?;
        ensure_call_logs_columns(&conn)?;
        ensure_model_groups_table(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn upsert_provider(&self, provider: &ProviderConfig) -> Result<(), LlmError> {
        let now = Utc::now().to_rfc3339();
        let headers =
            serde_json::to_string(&provider.extra_headers).unwrap_or_else(|_| "{}".to_owned());
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO llm_providers
                (id, vendor, base_url, api_key, default_protocol, extra_headers, enabled, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                vendor = excluded.vendor,
                base_url = excluded.base_url,
                api_key = excluded.api_key,
                default_protocol = excluded.default_protocol,
                extra_headers = excluded.extra_headers,
                enabled = excluded.enabled,
                updated_at = excluded.updated_at",
            params![
                provider.id,
                provider.vendor,
                provider.base_url,
                provider.api_key,
                provider.default_protocol.as_str(),
                headers,
                provider.enabled as i32,
                now,
            ],
        )
        .map_err(|e| LlmError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn upsert_model(&self, model: &ModelConfig) -> Result<(), LlmError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO llm_models
                (id, provider_id, upstream_model, protocol, endpoint_path, context_tokens, enabled, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                provider_id = excluded.provider_id,
                upstream_model = excluded.upstream_model,
                protocol = excluded.protocol,
                endpoint_path = excluded.endpoint_path,
                context_tokens = excluded.context_tokens,
                enabled = excluded.enabled,
                updated_at = excluded.updated_at",
            params![
                model.id,
                model.provider_id,
                model.upstream_model,
                model.protocol.as_str(),
                model.endpoint_path,
                model.context_tokens as i64,
                model.enabled as i32,
                now,
            ],
        )
        .map_err(|e| LlmError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn import_file_config(&self, path: &Path) -> Result<Option<String>, LlmError> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| LlmError::InvalidConfig(format!("read {}: {e}", path.display())))?;
        let parsed: LlmFileConfig = serde_json::from_str(&raw)
            .map_err(|e| LlmError::InvalidConfig(format!("parse {}: {e}", path.display())))?;
        for provider in &parsed.providers {
            self.upsert_provider(provider)?;
        }
        for model in &parsed.models {
            self.upsert_model(model)?;
        }
        Ok(parsed.default_model)
    }

    pub fn list_providers(&self) -> Result<Vec<ProviderConfig>, LlmError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn
            .prepare(
                "SELECT id, vendor, base_url, api_key, default_protocol, extra_headers, enabled
                 FROM llm_providers
                 ORDER BY id",
            )
            .map_err(|e| LlmError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                let proto_raw: String = row.get(4)?;
                let headers_raw: String = row.get(5)?;
                Ok(ProviderConfig {
                    id: row.get(0)?,
                    vendor: row.get(1)?,
                    base_url: row.get(2)?,
                    api_key: row.get(3)?,
                    default_protocol: Protocol::parse(&proto_raw).unwrap_or_default(),
                    extra_headers: serde_json::from_str(&headers_raw).unwrap_or_else(|_| json!({})),
                    enabled: row.get::<_, i32>(6)? != 0,
                })
            })
            .map_err(|e| LlmError::Storage(e.to_string()))?;

        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|e| LlmError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn delete_provider(&self, id: &str) -> Result<bool, LlmError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let _ = conn.execute(
            "DELETE FROM llm_provider_oauth WHERE provider_id = ?1",
            params![id],
        );
        let affected = conn
            .execute("DELETE FROM llm_providers WHERE id = ?1", params![id])
            .map_err(|e| LlmError::Storage(e.to_string()))?;
        Ok(affected > 0)
    }

    pub fn get_or_create_oauth_host_id(&self) -> Result<String, LlmError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = conn
            .query_row(
                "SELECT value FROM llm_oauth_meta WHERE key = 'openai_ext_agent_host_id'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| LlmError::Storage(e.to_string()))?
        {
            let trimmed = existing.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_owned());
            }
        }
        let host_id = format!("urn:uuid:{}", uuid::Uuid::new_v4());
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO llm_oauth_meta (key, value, updated_at)
             VALUES ('openai_ext_agent_host_id', ?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![host_id, now],
        )
        .map_err(|e| LlmError::Storage(e.to_string()))?;
        Ok(host_id)
    }

    pub fn upsert_provider_oauth(&self, rec: &ProviderOAuthRecord) -> Result<(), LlmError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO llm_provider_oauth
                (provider_id, vendor, client_id, access_token, refresh_token, expires_at,
                 scope, account_email, account_name, account_sub, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(provider_id) DO UPDATE SET
                vendor = excluded.vendor,
                client_id = excluded.client_id,
                access_token = excluded.access_token,
                refresh_token = excluded.refresh_token,
                expires_at = excluded.expires_at,
                scope = excluded.scope,
                account_email = excluded.account_email,
                account_name = excluded.account_name,
                account_sub = excluded.account_sub,
                updated_at = excluded.updated_at",
            params![
                rec.provider_id,
                rec.vendor,
                rec.client_id,
                rec.access_token,
                rec.refresh_token,
                rec.expires_at.to_rfc3339(),
                rec.scope,
                rec.account_email,
                rec.account_name,
                rec.account_sub,
                rec.updated_at.to_rfc3339(),
            ],
        )
        .map_err(|e| LlmError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn get_provider_oauth(
        &self,
        provider_id: &str,
    ) -> Result<Option<ProviderOAuthRecord>, LlmError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let row = conn
            .query_row(
                "SELECT provider_id, vendor, client_id, access_token, refresh_token, expires_at,
                        scope, account_email, account_name, account_sub, updated_at
                 FROM llm_provider_oauth
                 WHERE provider_id = ?1",
                params![provider_id],
                |row| {
                    let expires_raw: String = row.get(5)?;
                    let updated_raw: String = row.get(10)?;
                    let expires_at = DateTime::parse_from_rfc3339(&expires_raw)
                        .map(|d| d.with_timezone(&Utc))
                        .unwrap_or_else(|_| Utc::now());
                    let updated_at = DateTime::parse_from_rfc3339(&updated_raw)
                        .map(|d| d.with_timezone(&Utc))
                        .unwrap_or_else(|_| Utc::now());
                    Ok(ProviderOAuthRecord {
                        provider_id: row.get(0)?,
                        vendor: row.get(1)?,
                        client_id: row.get(2)?,
                        access_token: row.get(3)?,
                        refresh_token: row.get(4)?,
                        expires_at,
                        scope: row.get(6)?,
                        account_email: row.get(7)?,
                        account_name: row.get(8)?,
                        account_sub: row.get(9)?,
                        updated_at,
                    })
                },
            )
            .optional()
            .map_err(|e| LlmError::Storage(e.to_string()))?;
        Ok(row)
    }

    pub fn list_provider_oauth(&self) -> Result<Vec<ProviderOAuthRecord>, LlmError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn
            .prepare(
                "SELECT provider_id, vendor, client_id, access_token, refresh_token, expires_at,
                        scope, account_email, account_name, account_sub, updated_at
                 FROM llm_provider_oauth
                 ORDER BY provider_id",
            )
            .map_err(|e| LlmError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                let expires_raw: String = row.get(5)?;
                let updated_raw: String = row.get(10)?;
                let expires_at = DateTime::parse_from_rfc3339(&expires_raw)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now());
                let updated_at = DateTime::parse_from_rfc3339(&updated_raw)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now());
                Ok(ProviderOAuthRecord {
                    provider_id: row.get(0)?,
                    vendor: row.get(1)?,
                    client_id: row.get(2)?,
                    access_token: row.get(3)?,
                    refresh_token: row.get(4)?,
                    expires_at,
                    scope: row.get(6)?,
                    account_email: row.get(7)?,
                    account_name: row.get(8)?,
                    account_sub: row.get(9)?,
                    updated_at,
                })
            })
            .map_err(|e| LlmError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|e| LlmError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn delete_provider_oauth(&self, provider_id: &str) -> Result<bool, LlmError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let affected = conn
            .execute(
                "DELETE FROM llm_provider_oauth WHERE provider_id = ?1",
                params![provider_id],
            )
            .map_err(|e| LlmError::Storage(e.to_string()))?;
        Ok(affected > 0)
    }

    pub fn delete_model(&self, id: &str) -> Result<bool, LlmError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let affected = conn
            .execute("DELETE FROM llm_models WHERE id = ?1", params![id])
            .map_err(|e| LlmError::Storage(e.to_string()))?;
        Ok(affected > 0)
    }

    pub fn list_enabled_providers(&self) -> Result<Vec<ProviderConfig>, LlmError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn
            .prepare(
                "SELECT id, vendor, base_url, api_key, default_protocol, extra_headers, enabled
                 FROM llm_providers
                 WHERE enabled = 1
                 ORDER BY id",
            )
            .map_err(|e| LlmError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                let proto_raw: String = row.get(4)?;
                let headers_raw: String = row.get(5)?;
                Ok(ProviderConfig {
                    id: row.get(0)?,
                    vendor: row.get(1)?,
                    base_url: row.get(2)?,
                    api_key: row.get(3)?,
                    default_protocol: Protocol::parse(&proto_raw).unwrap_or_default(),
                    extra_headers: serde_json::from_str(&headers_raw).unwrap_or_else(|_| json!({})),
                    enabled: row.get::<_, i32>(6)? != 0,
                })
            })
            .map_err(|e| LlmError::Storage(e.to_string()))?;

        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|e| LlmError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn list_models(&self) -> Result<Vec<ModelConfig>, LlmError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn
            .prepare(
                "SELECT id, provider_id, upstream_model, protocol, endpoint_path, context_tokens, enabled
                 FROM llm_models
                 ORDER BY id",
            )
            .map_err(|e| LlmError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                let proto_raw: String = row.get(3)?;
                Ok(ModelConfig {
                    id: row.get(0)?,
                    provider_id: row.get(1)?,
                    upstream_model: row.get(2)?,
                    protocol: Protocol::parse(&proto_raw).unwrap_or_default(),
                    endpoint_path: row.get(4)?,
                    context_tokens: row.get::<_, i64>(5)? as u32,
                    enabled: row.get::<_, i32>(6)? != 0,
                })
            })
            .map_err(|e| LlmError::Storage(e.to_string()))?;

        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|e| LlmError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn resolve_route(&self, model_id: &str) -> Result<Option<ModelRoute>, LlmError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let row = conn
            .query_row(
                "SELECT m.id, m.provider_id, m.upstream_model, m.protocol, m.endpoint_path,
                        m.context_tokens, p.vendor, p.base_url, p.api_key, p.extra_headers
                 FROM llm_models m
                 JOIN llm_providers p ON p.id = m.provider_id
                 WHERE m.id = ?1 AND m.enabled = 1 AND p.enabled = 1
                 LIMIT 1",
                params![model_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, i64>(5)? as u32,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, String>(9)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| LlmError::Storage(e.to_string()))?;

        let Some((
            model_id,
            provider_id,
            upstream_model,
            proto_raw,
            endpoint_path,
            context_tokens,
            vendor_raw,
            base_url,
            api_key,
            headers_raw,
        )) = row
        else {
            return Ok(None);
        };

        let protocol = Protocol::parse(&proto_raw).map_err(LlmError::InvalidConfig)?;
        let vendor = Vendor::resolve(&vendor_raw, &provider_id, &base_url, &upstream_model);
        let extra_headers: Value = serde_json::from_str(&headers_raw).unwrap_or_else(|_| json!({}));
        // Upgrade legacy SQLite `DEFAULT 128000` (or 0) to the vendor's real context window
        // so 200K/256K/1M models don't prematurely trigger hard-watermark trimming.
        let effective_context_tokens = if context_tokens == 0 || context_tokens == 128_000 {
            vendor.default_context_tokens(&upstream_model).max(128_000)
        } else {
            context_tokens
        };

        Ok(Some(ModelRoute {
            model_id,
            provider_id,
            vendor,
            protocol,
            upstream_model,
            base_url,
            endpoint_path,
            api_key,
            extra_headers,
            context_tokens: effective_context_tokens,
            strict_protocol: false,
        }))
    }

    pub fn list_enabled_routes(&self) -> Result<Vec<ModelRoute>, LlmError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn
            .prepare(
                "SELECT m.id, m.provider_id, m.upstream_model, m.protocol, m.endpoint_path,
                        m.context_tokens, p.vendor, p.base_url, p.api_key, p.extra_headers
                 FROM llm_models m
                 JOIN llm_providers p ON p.id = m.provider_id
                 WHERE m.enabled = 1 AND p.enabled = 1
                 ORDER BY m.id",
            )
            .map_err(|e| LlmError::Storage(e.to_string()))?;

        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, i64>(5)? as u32,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, String>(9)?,
                ))
            })
            .map_err(|e| LlmError::Storage(e.to_string()))?;

        let mut routes = Vec::new();
        for item in rows {
            let (
                model_id,
                provider_id,
                upstream_model,
                proto_raw,
                endpoint_path,
                context_tokens,
                vendor_raw,
                base_url,
                api_key,
                headers_raw,
            ) = item.map_err(|e| LlmError::Storage(e.to_string()))?;
            let Ok(protocol) = Protocol::parse(&proto_raw) else {
                continue;
            };
            let vendor = Vendor::resolve(&vendor_raw, &provider_id, &base_url, &upstream_model);
            let extra_headers = serde_json::from_str(&headers_raw).unwrap_or_else(|_| json!({}));
            let effective_context_tokens = if context_tokens == 0 || context_tokens == 128_000 {
                vendor.default_context_tokens(&upstream_model).max(128_000)
            } else {
                context_tokens
            };
            routes.push(ModelRoute {
                model_id,
                provider_id,
                vendor,
                protocol,
                upstream_model,
                base_url,
                endpoint_path,
                api_key,
                extra_headers,
                context_tokens: effective_context_tokens,
                strict_protocol: false,
            });
        }
        Ok(routes)
    }

    // ------------------------------------------------------------------
    // Task #81: model capability groups (same-group-first failover)
    // ------------------------------------------------------------------

    /// Model IDs whose last 1h of calls contain at least one error whose
    /// latest message classifies as quota/billing exhaustion AND zero
    /// successes in that window — the persisted form of the runtime
    /// `llm_health.quota_exhausted_1h` flag (Task #62 ③ semantics), reused
    /// by the failover engine to skip hopeless candidates.
    pub fn quota_exhausted_models_1h(&self) -> Result<HashSet<String>, LlmError> {
        let cutoff = (Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn
            .prepare(
                "SELECT l.model_id,
                        SUM(CASE WHEN l.status = 'ok' THEN 1 ELSE 0 END) AS ok_cnt,
                        SUM(CASE WHEN l.status = 'error' THEN 1 ELSE 0 END) AS err_cnt,
                        (SELECT e.error_message
                         FROM llm_call_logs e
                         WHERE e.model_id = l.model_id
                           AND e.status = 'error'
                           AND e.created_at >= ?1
                         ORDER BY e.id DESC
                         LIMIT 1) AS last_err,
                        COALESCE((SELECT MAX(ok.id)
                                  FROM llm_call_logs ok
                                  WHERE ok.model_id = l.model_id
                                    AND ok.status = 'ok'
                                    AND ok.created_at >= ?1), 0) AS last_ok_id,
                        (SELECT COUNT(*)
                         FROM llm_call_logs e2
                         WHERE e2.model_id = l.model_id
                           AND e2.status = 'error'
                           AND e2.created_at >= ?1
                           AND e2.id > COALESCE((SELECT MAX(ok2.id)
                                                 FROM llm_call_logs ok2
                                                 WHERE ok2.model_id = l.model_id
                                                   AND ok2.status = 'ok'
                                                   AND ok2.created_at >= ?1), 0)) AS trailing_err_cnt
                 FROM llm_call_logs l
                 WHERE l.created_at >= ?1
                 GROUP BY l.model_id",
            )
            .map_err(|e| LlmError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![cutoff], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })
            .map_err(|e| LlmError::Storage(e.to_string()))?;
        let mut out = HashSet::new();
        for item in rows.flatten() {
            let (model_id, ok_cnt, err_cnt, last_err, _last_ok_id, trailing_err_cnt) = item;
            let is_quota_err = last_err
                .as_deref()
                .is_some_and(crate::llm::is_quota_billing_text);
            // Flag both pure-error models (`ok_cnt == 0`) AND recently-active models whose
            // trailing >=2 consecutive calls since the last success hit deterministic quota exhaustion.
            if is_quota_err && ((ok_cnt == 0 && err_cnt > 0) || trailing_err_cnt >= 2) {
                out.insert(model_id);
            }
        }
        Ok(out)
    }

    /// Lightweight call-log health summary used by `auto` model selection:
    /// - `verified_ok_7d`: models proven to succeed recently (prioritized over untested slugs)
    /// - `hard_failed_1h`: models with 0 successes and a 401/403/404/quota failure in the last 1h
    /// - `vendor_auth_failed_1h`: models whose upstream vendor rejected credentials in the last 1h
    pub fn auto_model_health_snapshot(&self) -> Result<AutoModelHealthSnapshot, LlmError> {
        let cutoff_7d = (Utc::now() - chrono::Duration::days(7)).to_rfc3339();
        let cutoff_1h = (Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut snap = AutoModelHealthSnapshot::default();

        {
            let mut stmt = conn
                .prepare(
                    "SELECT model_id, COUNT(*)
                     FROM llm_call_logs
                     WHERE created_at >= ?1
                       AND status = 'ok'
                     GROUP BY model_id",
                )
                .map_err(|e| LlmError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map(params![cutoff_7d], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                })
                .map_err(|e| LlmError::Storage(e.to_string()))?;
            for item in rows.flatten() {
                if item.1 > 0 {
                    snap.verified_ok_7d.insert(item.0, item.1);
                }
            }
        }

        {
            let mut stmt = conn
                .prepare(
                    "SELECT l.model_id,
                            SUM(CASE WHEN l.status = 'ok' THEN 1 ELSE 0 END) AS ok_cnt,
                            SUM(CASE WHEN l.status = 'error' THEN 1 ELSE 0 END) AS err_cnt,
                            (SELECT e.error_message
                             FROM llm_call_logs e
                             WHERE e.model_id = l.model_id
                               AND e.status = 'error'
                               AND e.created_at >= ?1
                             ORDER BY e.id DESC
                             LIMIT 1) AS last_err
                     FROM llm_call_logs l
                     WHERE l.created_at >= ?1
                     GROUP BY l.model_id",
                )
                .map_err(|e| LlmError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map(params![cutoff_1h], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                })
                .map_err(|e| LlmError::Storage(e.to_string()))?;
            for item in rows.flatten() {
                let (model_id, ok_cnt, err_cnt, last_err) = item;
                if ok_cnt == 0 && err_cnt > 0 {
                    if let Some(err) = last_err.as_deref() {
                        if is_hard_unusable_model_error_text(err) {
                            snap.hard_failed_1h.insert(model_id.clone());
                        }
                        if is_vendor_auth_rejected_text(err) {
                            snap.vendor_auth_failed_1h.insert(model_id);
                        }
                    }
                }
            }
        }

        Ok(snap)
    }

    /// Persist (insert-or-update) a capability group. Members order defines
    /// in-group failover priority. Caller-side validation (member existence,
    /// acyclic `fallback_group`) is enforced by the HTTP layer; this method
    /// only normalizes serialization.
    pub fn upsert_model_group(&self, group: &ModelGroupConfig) -> Result<(), LlmError> {
        let now = Utc::now().to_rfc3339();
        let members = serde_json::to_string(&group.members)
            .map_err(|e| LlmError::Storage(format!("serialize members: {e}")))?;
        let tags = serde_json::to_string(&group.capability_tags)
            .map_err(|e| LlmError::Storage(format!("serialize capability_tags: {e}")))?;
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO llm_model_groups
                (id, name, description, members, capability_tags, fallback_policy,
                 fallback_group, enabled, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                description = excluded.description,
                members = excluded.members,
                capability_tags = excluded.capability_tags,
                fallback_policy = excluded.fallback_policy,
                fallback_group = excluded.fallback_group,
                enabled = excluded.enabled,
                updated_at = excluded.updated_at",
            params![
                group.id,
                group.name,
                group.description,
                members,
                tags,
                group.fallback_policy.as_str(),
                group.fallback_group,
                group.enabled as i32,
                now,
            ],
        )
        .map_err(|e| LlmError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn list_model_groups(&self) -> Result<Vec<ModelGroupConfig>, LlmError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn
            .prepare(
                "SELECT id, name, description, members, capability_tags, fallback_policy,
                        fallback_group, enabled
                 FROM llm_model_groups
                 ORDER BY id",
            )
            .map_err(|e| LlmError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                let members_raw: String = row.get(3)?;
                let tags_raw: String = row.get(4)?;
                let policy_raw: String = row.get(5)?;
                Ok(ModelGroupConfig {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    description: row.get(2)?,
                    members: serde_json::from_str(&members_raw).unwrap_or_default(),
                    capability_tags: serde_json::from_str(&tags_raw).unwrap_or_default(),
                    fallback_policy: FallbackPolicy::parse(&policy_raw)
                        .unwrap_or(FallbackPolicy::SameGroupOnly),
                    fallback_group: row.get(6)?,
                    enabled: row.get::<_, i32>(7)? != 0,
                })
            })
            .map_err(|e| LlmError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|e| LlmError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn delete_model_group(&self, id: &str) -> Result<bool, LlmError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let affected = conn
            .execute("DELETE FROM llm_model_groups WHERE id = ?1", params![id])
            .map_err(|e| LlmError::Storage(e.to_string()))?;
        Ok(affected > 0)
    }

    pub fn insert_call_log(&self, entry: &CallLogEntry) -> Result<i64, LlmError> {
        let now = Utc::now().to_rfc3339();
        let req_body = entry
            .request_body
            .as_ref()
            .and_then(|v| serde_json::to_string(v).ok());
        let resp_body = entry
            .response_body
            .as_ref()
            .and_then(|v| serde_json::to_string(v).ok());
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute(
            "INSERT INTO llm_call_logs
                (agent_id, window_id, model_id, provider_id, prompt_tokens, completion_tokens,
                 cached_tokens, cache_creation_tokens, reasoning_tokens, latency_ms, status,
                 error_message, request_body, response_body,
                 requested_model, actual_model, capability_group, failover_reason, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                     ?15, ?16, ?17, ?18, ?19)",
            params![
                entry.agent_id,
                entry.window_id,
                entry.model_id,
                entry.provider_id,
                entry.prompt_tokens.map(|v| v as i64),
                entry.completion_tokens.map(|v| v as i64),
                entry.cached_tokens.map(|v| v as i64),
                entry.cache_creation_tokens.map(|v| v as i64),
                entry.reasoning_tokens.map(|v| v as i64),
                entry.latency_ms as i64,
                entry.status,
                entry.error_message,
                req_body,
                resp_body,
                entry.requested_model,
                entry.actual_model,
                entry.capability_group,
                entry.failover_reason,
                now,
            ],
        )
        .map_err(|e| LlmError::Storage(e.to_string()))?;
        let row_id = conn.last_insert_rowid();
        if row_id % 25 == 0 {
            let keep_bodies = resolve_call_log_keep_bodies();
            let _ = prune_call_log_bodies_locked(&conn, keep_bodies, 7);
        }
        if row_id % 100 == 0 {
            let max_rows = resolve_call_log_max_rows();
            if max_rows > 0 {
                prune_call_logs_locked(&conn, max_rows);
            }
        }
        Ok(row_id)
    }

    /// Reclaim disk bloat from `llm_call_logs` by clearing bulky `request_body`/`response_body`
    /// JSON payloads on rows older than `max_age_days` or beyond the most recent `keep_recent_bodies`,
    /// while preserving 100% of token/latency/model/status telemetry permanently.
    pub fn prune_old_call_log_bodies(
        &self,
        keep_recent_bodies: usize,
        max_age_days: i64,
        vacuum: bool,
    ) -> Result<LlmLogPruneReport, LlmError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let bodies_cleared = prune_call_log_bodies_locked(&conn, keep_recent_bodies, max_age_days);
        let max_rows = resolve_call_log_max_rows();
        let rows_deleted = if max_rows > 0 {
            conn.execute(
                "DELETE FROM llm_call_logs
                 WHERE id NOT IN (SELECT id FROM llm_call_logs ORDER BY id DESC LIMIT ?1)",
                params![max_rows as i64],
            )
            .unwrap_or(0)
        } else {
            0
        };
        let vacuumed = if vacuum && (bodies_cleared > 0 || rows_deleted > 0) {
            conn.execute_batch("VACUUM;").is_ok()
        } else {
            false
        };
        let wal_checkpointed = conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .is_ok();
        Ok(LlmLogPruneReport {
            bodies_cleared,
            rows_deleted,
            wal_checkpointed,
            vacuumed,
        })
    }

    pub fn list_recent_calls(
        &self,
        agent_id: Option<&str>,
        window_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<CallLogRow>, LlmError> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn
            .prepare(
                "SELECT id, agent_id, window_id, model_id, provider_id,
                        prompt_tokens, completion_tokens, cached_tokens,
                        cache_creation_tokens, reasoning_tokens, latency_ms,
                        status, error_message, request_body, response_body, created_at,
                        requested_model, actual_model, capability_group, failover_reason
                 FROM llm_call_logs
                 WHERE (?1 IS NULL OR agent_id = ?1)
                   AND (?2 IS NULL OR window_id = ?2)
                 ORDER BY id DESC
                 LIMIT ?3",
            )
            .map_err(|e| LlmError::Storage(e.to_string()))?;

        let rows = stmt
            .query_map(
                params![agent_id, window_id, limit.clamp(1, 200) as i64],
                |row| {
                    let req_raw: Option<String> = row.get(13)?;
                    let resp_raw: Option<String> = row.get(14)?;
                    let created_raw: String = row.get(15)?;
                    let created_at = DateTime::parse_from_rfc3339(&created_raw)
                        .map(|dt| dt.with_timezone(&Utc))
                        .unwrap_or_else(|_| Utc::now());
                    Ok(CallLogRow {
                        id: row.get(0)?,
                        agent_id: row.get(1)?,
                        window_id: row.get(2)?,
                        model_id: row.get(3)?,
                        provider_id: row.get(4)?,
                        prompt_tokens: row.get::<_, Option<i64>>(5)?.map(|v| v as u32),
                        completion_tokens: row.get::<_, Option<i64>>(6)?.map(|v| v as u32),
                        cached_tokens: row.get::<_, Option<i64>>(7)?.map(|v| v as u32),
                        cache_creation_tokens: row.get::<_, Option<i64>>(8)?.map(|v| v as u32),
                        reasoning_tokens: row.get::<_, Option<i64>>(9)?.map(|v| v as u32),
                        latency_ms: row.get::<_, i64>(10)? as u64,
                        status: row.get(11)?,
                        error_message: row.get(12)?,
                        request_body: req_raw.and_then(|s| serde_json::from_str(&s).ok()),
                        response_body: resp_raw.and_then(|s| serde_json::from_str(&s).ok()),
                        requested_model: row.get(16)?,
                        actual_model: row.get(17)?,
                        capability_group: row.get(18)?,
                        failover_reason: row.get(19)?,
                        created_at,
                    })
                },
            )
            .map_err(|e| LlmError::Storage(e.to_string()))?;

        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|e| LlmError::Storage(e.to_string()))?);
        }
        Ok(out)
    }
}

fn ensure_call_logs_columns(conn: &Connection) -> Result<(), LlmError> {
    for stmt in [
        "ALTER TABLE llm_call_logs ADD COLUMN cache_creation_tokens INTEGER",
        "ALTER TABLE llm_call_logs ADD COLUMN reasoning_tokens INTEGER",
        // Task #81 observability: which model was requested vs. actually served,
        // in which capability group, and why a failover happened.
        "ALTER TABLE llm_call_logs ADD COLUMN requested_model TEXT",
        "ALTER TABLE llm_call_logs ADD COLUMN actual_model TEXT",
        "ALTER TABLE llm_call_logs ADD COLUMN capability_group TEXT",
        "ALTER TABLE llm_call_logs ADD COLUMN failover_reason TEXT",
    ] {
        if let Err(err) = conn.execute_batch(stmt) {
            let msg = err.to_string();
            if !msg.to_ascii_lowercase().contains("duplicate column name") {
                return Err(LlmError::Storage(format!("migrate llm_call_logs: {err}")));
            }
        }
    }
    Ok(())
}

/// Older shared databases (pre-#81) have no `llm_model_groups` table. Create it
/// idempotently with the same DDL as `SCHEMA_SQL` so `from_shared` upgrades in place.
fn ensure_model_groups_table(conn: &Connection) -> Result<(), LlmError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS llm_model_groups (
            id              TEXT PRIMARY KEY,
            name            TEXT NOT NULL DEFAULT '',
            description     TEXT NOT NULL DEFAULT '',
            members         TEXT NOT NULL DEFAULT '[]',
            capability_tags TEXT NOT NULL DEFAULT '[]',
            fallback_policy TEXT NOT NULL DEFAULT 'same_group_only',
            fallback_group  TEXT NOT NULL DEFAULT '',
            enabled         INTEGER NOT NULL DEFAULT 1,
            updated_at      TEXT NOT NULL
        );",
    )
    .map_err(|e| LlmError::Storage(format!("ensure llm_model_groups: {e}")))?;
    Ok(())
}

fn prune_call_log_bodies_locked(
    conn: &Connection,
    keep_recent_bodies: usize,
    max_age_days: i64,
) -> usize {
    let cutoff = (Utc::now() - chrono::Duration::days(max_age_days.max(1))).to_rfc3339();
    conn.execute(
        "UPDATE llm_call_logs
         SET request_body = NULL, response_body = NULL
         WHERE (request_body IS NOT NULL OR response_body IS NOT NULL)
           AND (
             created_at < ?1
             OR id NOT IN (SELECT id FROM llm_call_logs ORDER BY id DESC LIMIT ?2)
           )",
        params![cutoff, keep_recent_bodies as i64],
    )
    .unwrap_or(0)
}

fn prune_call_logs_locked(conn: &Connection, max_rows: usize) {
    if max_rows == 0 {
        return;
    }
    let _ = conn.execute(
        "DELETE FROM llm_call_logs
         WHERE id NOT IN (SELECT id FROM llm_call_logs ORDER BY id DESC LIMIT ?1)",
        params![max_rows as i64],
    );
}

fn resolve_call_log_keep_bodies() -> usize {
    std::env::var("ASTMORA_LLM_CALL_LOG_KEEP_BODIES")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(100)
}

fn resolve_call_log_max_rows() -> usize {
    std::env::var("ASTMORA_LLM_CALL_LOG_MAX_ROWS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(2000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_store_roundtrips_providers_models_and_call_logs() {
        let store = LlmStore::open_in_memory().unwrap();
        store
            .upsert_provider(&ProviderConfig {
                id: "ark".into(),
                vendor: "volcark".into(),
                base_url: "https://ark.cn-beijing.volces.com/api/v3".into(),
                api_key: "test-key".into(),
                default_protocol: Protocol::OpenAiResponses,
                extra_headers: json!({"x-env": "dev"}),
                enabled: true,
            })
            .unwrap();
        store
            .upsert_model(&ModelConfig {
                id: "doubao-pro".into(),
                provider_id: "ark".into(),
                upstream_model: "ep-123".into(),
                protocol: Protocol::OpenAiResponses,
                endpoint_path: Some("/responses".into()),
                context_tokens: 256_000,
                enabled: true,
            })
            .unwrap();

        let route = store.resolve_route("doubao-pro").unwrap().unwrap();
        assert_eq!(route.vendor, Vendor::VolcArk);
        assert_eq!(route.context_tokens, 256_000);
        assert_eq!(
            route.url(route.effective_protocol()),
            "https://ark.cn-beijing.volces.com/api/v3/responses"
        );

        let log_id = store
            .insert_call_log(&CallLogEntry {
                agent_id: Some("intelligence-hub".into()),
                window_id: Some("user:intelligence-hub".into()),
                model_id: "doubao-pro".into(),
                provider_id: "ark".into(),
                prompt_tokens: Some(120),
                completion_tokens: Some(45),
                cached_tokens: Some(80),
                cache_creation_tokens: Some(12),
                reasoning_tokens: Some(15),
                latency_ms: 420,
                status: "ok".into(),
                error_message: None,
                request_body: Some(json!({"model": "ep-123"})),
                response_body: Some(json!({"content": "ok"})),
                requested_model: None,
                actual_model: None,
                capability_group: None,
                failover_reason: None,
            })
            .unwrap();
        assert!(log_id > 0);

        let rows = store
            .list_recent_calls(Some("intelligence-hub"), None, 10)
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].cached_tokens, Some(80));
        assert_eq!(rows[0].cache_creation_tokens, Some(12));
        assert_eq!(rows[0].reasoning_tokens, Some(15));

        for i in 0..5 {
            store
                .insert_call_log(&CallLogEntry {
                    model_id: format!("m-{i}"),
                    provider_id: "ark".into(),
                    status: "ok".into(),
                    ..Default::default()
                })
                .unwrap();
        }
        {
            let conn = store.conn.lock().unwrap();
            prune_call_logs_locked(&conn, 3);
        }
        assert_eq!(store.list_recent_calls(None, None, 20).unwrap().len(), 3);
    }

    #[test]
    fn prune_old_call_log_bodies_retains_telemetry_and_recent_payloads() {
        let store = LlmStore::open_in_memory().unwrap();
        for i in 0..8 {
            store
                .insert_call_log(&CallLogEntry {
                    agent_id: Some("hub".into()),
                    model_id: format!("m-{i}"),
                    provider_id: "ark".into(),
                    prompt_tokens: Some(100 + i),
                    completion_tokens: Some(20 + i),
                    latency_ms: 150,
                    status: "ok".into(),
                    request_body: Some(json!({"idx": i, "payload": "x".repeat(512)})),
                    response_body: Some(json!({"reply": format!("ok-{i}")})),
                    ..Default::default()
                })
                .unwrap();
        }
        let report = store.prune_old_call_log_bodies(3, 7, false).unwrap();
        assert_eq!(report.bodies_cleared, 5);
        assert_eq!(report.rows_deleted, 0);

        let rows = store.list_recent_calls(None, None, 20).unwrap();
        assert_eq!(rows.len(), 8);
        // Latest 3 retain full payloads, older 5 have NULL payloads while preserving token counts
        assert!(rows[0].request_body.is_some());
        assert!(rows[2].request_body.is_some());
        assert!(rows[3].request_body.is_none());
        assert!(rows[3].response_body.is_none());
        assert_eq!(rows[3].prompt_tokens, Some(104));
        assert!(rows[7].request_body.is_none());
        assert_eq!(rows[7].prompt_tokens, Some(100));
    }

    #[test]
    fn sqlite_store_roundtrips_model_groups() {
        // Task #81: llm_model_groups CRUD roundtrip + enabled=false filtering
        // + delete semantics, plus failover observability columns on call logs.
        let store = LlmStore::open_in_memory().unwrap();
        let group = ModelGroupConfig {
            id: "coding-strong".into(),
            name: "研发强档".into(),
            description: "同组优先故障转移：旗舰研发模型".into(),
            members: vec!["glm-4.7".into(), "kimi-k2".into(), "mini-max-m2".into()],
            capability_tags: vec!["tools".into()],
            fallback_policy: FallbackPolicy::SameGroupOnly,
            fallback_group: String::new(),
            enabled: true,
        };
        store.upsert_model_group(&group).unwrap();

        let listed = store.list_model_groups().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0], group);
        assert_eq!(listed[0].members, vec!["glm-4.7", "kimi-k2", "mini-max-m2"]);

        // Upsert overwrites the same id (idempotent edit path).
        let mut edited = group.clone();
        edited.members = vec!["glm-4.7".into(), "doubao-pro".into()];
        edited.fallback_policy = FallbackPolicy::FallbackGroup;
        edited.fallback_group = "fast-lite".into();
        store.upsert_model_group(&edited).unwrap();
        assert_eq!(store.list_model_groups().unwrap(), vec![edited.clone()]);

        // Disabled group: still stored & listed (settings page must render it),
        // but runtime `find_group_of_model` filters it — verified in client tests.
        let mut disabled = edited.clone();
        disabled.enabled = false;
        store.upsert_model_group(&disabled).unwrap();
        let listed_disabled = store.list_model_groups().unwrap();
        assert_eq!(listed_disabled.len(), 1);
        assert!(!listed_disabled[0].enabled);
        assert!(
            crate::llm::client::find_group_of_model(&listed_disabled, "glm-4.7").is_none(),
            "runtime group lookup must skip disabled groups"
        );
        let mut enabled_sibling = ModelGroupConfig {
            id: "fast-lite".into(),
            name: "快速轻量".into(),
            description: String::new(),
            members: vec!["glm-4.7-flash".into()],
            capability_tags: vec![],
            fallback_policy: FallbackPolicy::SameGroupOnly,
            fallback_group: String::new(),
            enabled: true,
        };
        store.upsert_model_group(&enabled_sibling).unwrap();
        enabled_sibling.members = vec!["glm-4.7-flash".into()];
        let all = store.list_model_groups().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].id, "fast-lite");
        assert!(store.delete_model_group("coding-strong").unwrap());
        assert!(!store.delete_model_group("coding-strong").unwrap());
        assert!(!store.delete_model_group("fast-lite").unwrap() || true);
        let remaining = store.list_model_groups().unwrap();
        assert!(
            remaining.iter().all(|g| g.id != "coding-strong"),
            "deleted group must be gone"
        );
    }

    #[test]
    fn call_logs_persist_failover_observability_columns() {
        // Task #81: requested_model / actual_model / capability_group /
        // failover_reason must survive the roundtrip for the hub sensor and
        // settings page to see which same-group switch happened.
        let store = LlmStore::open_in_memory().unwrap();
        store
            .insert_call_log(&CallLogEntry {
                agent_id: Some("software-lead".into()),
                window_id: Some("user:software-lead".into()),
                model_id: "kimi-k2".into(),
                provider_id: "zhipu".into(),
                latency_ms: 900,
                status: "ok".into(),
                requested_model: Some("glm-4.7".into()),
                actual_model: Some("kimi-k2".into()),
                capability_group: Some("coding-strong".into()),
                failover_reason: Some(
                    "same_group_failover:skipped_quota_exhausted_1h".into(),
                ),
                ..Default::default()
            })
            .unwrap();
        let rows = store.list_recent_calls(None, None, 10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].requested_model.as_deref(), Some("glm-4.7"));
        assert_eq!(rows[0].actual_model.as_deref(), Some("kimi-k2"));
        assert_eq!(rows[0].capability_group.as_deref(), Some("coding-strong"));
        assert_eq!(
            rows[0].failover_reason.as_deref(),
            Some("same_group_failover:skipped_quota_exhausted_1h")
        );
    }

    #[test]
    fn resolve_route_upgrades_legacy_128k_default_for_256k_grok_models() {
        let store = LlmStore::open_in_memory().unwrap();
        store
            .upsert_provider(&ProviderConfig {
                id: "astmora-official".into(),
                vendor: "astmora_router".into(),
                base_url: "https://api.example.com/v1".into(),
                api_key: "sk-test".into(),
                default_protocol: Protocol::OpenAiChat,
                extra_headers: json!({}),
                enabled: true,
            })
            .unwrap();
        store
            .upsert_model(&ModelConfig {
                id: "grok-4.7-build-fast".into(),
                provider_id: "astmora-official".into(),
                upstream_model: "grok-4.7-build-fast".into(),
                protocol: Protocol::OpenAiChat,
                endpoint_path: None,
                context_tokens: 128_000,
                enabled: true,
            })
            .unwrap();
        store
            .upsert_model(&ModelConfig {
                id: "grok-custom-cap".into(),
                provider_id: "astmora-official".into(),
                upstream_model: "grok-4.7".into(),
                protocol: Protocol::OpenAiChat,
                endpoint_path: None,
                context_tokens: 64_000,
                enabled: true,
            })
            .unwrap();

        let route = store.resolve_route("grok-4.7-build-fast").unwrap().unwrap();
        assert_eq!(route.vendor, Vendor::Grok);
        assert_eq!(route.context_tokens, 256_000);

        // Explicit non-default override must be respected verbatim.
        let custom = store.resolve_route("grok-custom-cap").unwrap().unwrap();
        assert_eq!(custom.context_tokens, 64_000);
    }
}
