use std::{
    collections::{BTreeMap, HashSet},
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

use base64::Engine as _;
use chrono::{DateTime, Utc};
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN},
    rand::{SecureRandom, SystemRandom},
};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
    agent::AgentConfig,
    db::{open_shared_in_memory, open_shared_sqlite, SharedSqlite},
    error::DomainError,
    paths::{normalize_domain_slug, validate_id},
};

const CREDENTIAL_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS credentials (
    id                  TEXT PRIMARY KEY,
    name                TEXT NOT NULL,
    kind                TEXT NOT NULL DEFAULT 'custom',
    system              TEXT NOT NULL DEFAULT '',
    base_url            TEXT NOT NULL DEFAULT '',
    allowed_hosts_json  TEXT NOT NULL DEFAULT '[]',
    tags_json           TEXT NOT NULL DEFAULT '[]',
    description         TEXT NOT NULL DEFAULT '',
    scope               TEXT NOT NULL DEFAULT 'global',
    public_fields_json  TEXT NOT NULL DEFAULT '{}',
    field_keys_json     TEXT NOT NULL DEFAULT '[]',
    env_mapping_json    TEXT NOT NULL DEFAULT '{}',
    auth_spec_json      TEXT NOT NULL DEFAULT '{}',
    secrets_ciphertext  BLOB NOT NULL,
    secrets_nonce       BLOB NOT NULL,
    key_version         INTEGER NOT NULL DEFAULT 1,
    require_approval    INTEGER NOT NULL DEFAULT 0,
    enabled             INTEGER NOT NULL DEFAULT 1,
    expires_at          TEXT,
    last_used_at        TEXT,
    use_count           INTEGER NOT NULL DEFAULT 0,
    created_by          TEXT NOT NULL DEFAULT 'user',
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_credentials_system ON credentials (system, id);
CREATE INDEX IF NOT EXISTS idx_credentials_scope ON credentials (scope, enabled);

CREATE TABLE IF NOT EXISTS credential_audit_logs (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    credential_id   TEXT NOT NULL,
    actor           TEXT NOT NULL,
    session_id      TEXT NOT NULL DEFAULT '',
    action          TEXT NOT NULL,
    target          TEXT NOT NULL DEFAULT '',
    ok              INTEGER NOT NULL DEFAULT 1,
    detail          TEXT NOT NULL DEFAULT '',
    created_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_cred_audit_cred ON credential_audit_logs (credential_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_cred_audit_created ON credential_audit_logs (created_at DESC);

CREATE TABLE IF NOT EXISTS credential_tombstones (
    id          TEXT PRIMARY KEY,
    deleted_at  TEXT NOT NULL
);
"#;

const VAULT_AAD_PREFIX: &str = "astmora-cred-v1:";
const MASTER_KEY_ENV: &str = "ASTMORA_VAULT_MASTER_KEY";
const MASTER_KEY_LEN: usize = 32;

/// Category of external system credential stored in the encrypted vault.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialKind {
    ApiKey,
    BearerToken,
    BasicAuth,
    Oauth2,
    SshKey,
    Database,
    Cookie,
    #[default]
    Custom,
}

impl CredentialKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ApiKey => "api_key",
            Self::BearerToken => "bearer_token",
            Self::BasicAuth => "basic_auth",
            Self::Oauth2 => "oauth2",
            Self::SshKey => "ssh_key",
            Self::Database => "database",
            Self::Cookie => "cookie",
            Self::Custom => "custom",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, DomainError> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "api_key" | "apikey" | "key" => Ok(Self::ApiKey),
            "bearer_token" | "bearer" | "token" | "pat" => Ok(Self::BearerToken),
            "basic_auth" | "basic" | "username_password" | "password" | "account" => {
                Ok(Self::BasicAuth)
            }
            "oauth2" | "oauth" | "app" => Ok(Self::Oauth2),
            "ssh_key" | "ssh" | "private_key" => Ok(Self::SshKey),
            "database" | "db" | "dsn" | "sql" | "redis" => Ok(Self::Database),
            "cookie" | "cookies" | "session" => Ok(Self::Cookie),
            "custom" | "env" | "kv" | "" => Ok(Self::Custom),
            other => Err(DomainError::InvalidInput(format!(
                "invalid credential kind '{other}' (expected api_key, bearer_token, basic_auth, oauth2, ssh_key, database, cookie, or custom)"
            ))),
        }
    }
}

impl fmt::Display for CredentialKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Access control scope controlling which agents can discover and use a credential.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CredentialScope {
    /// Accessible by every agent in the system.
    #[default]
    Global,
    /// Accessible by the named specialist agent (and `intelligence-hub`).
    Agent(String),
    /// Accessible by any agent whose `owned_projects` includes this domain (and `intelligence-hub`).
    Domain(String),
}

impl CredentialScope {
    pub fn parse(raw: &str) -> Result<Self, DomainError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("global") {
            return Ok(Self::Global);
        }
        if let Some(agent_id) = trimmed.strip_prefix("agent:") {
            let id = agent_id.trim();
            validate_id(id)?;
            return Ok(Self::Agent(id.to_owned()));
        }
        if let Some(domain) = trimmed.strip_prefix("domain:") {
            let clean = domain.trim().trim_matches('/');
            normalize_domain_slug(clean)?;
            return Ok(Self::Domain(clean.to_owned()));
        }
        Err(DomainError::InvalidInput(format!(
            "invalid credential scope '{raw}' (expected 'global', 'agent:<id>', or 'domain:<project>')"
        )))
    }

    pub fn as_key(&self) -> String {
        match self {
            Self::Global => "global".to_owned(),
            Self::Agent(id) => format!("agent:{id}"),
            Self::Domain(d) => format!("domain:{d}"),
        }
    }

    pub fn is_accessible_by(&self, agent: &AgentConfig) -> bool {
        if agent.is_hub {
            return true;
        }
        match self {
            Self::Global => true,
            Self::Agent(id) => agent.id == *id,
            Self::Domain(target) => {
                let target_norm = normalize_domain_slug(target).ok();
                agent.owned_projects.iter().any(|proj| {
                    proj.trim().trim_matches('/') == target
                        || (target_norm.is_some()
                            && normalize_domain_slug(proj).ok() == target_norm)
                })
            }
        }
    }
}

impl Serialize for CredentialScope {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.as_key())
    }
}

impl<'de> Deserialize<'de> for CredentialScope {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Strategy for injecting authentication into `credential(action="http_request")`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialAuthPlacement {
    /// Auto-infer from `CredentialKind` (`bearer_token`/`oauth2` -> `Authorization: Bearer ...`,
    /// `api_key` -> `X-API-Key` or custom `header_name`, `basic_auth` -> `Authorization: Basic ...`,
    /// `cookie` -> `Cookie: ...`).
    #[default]
    Auto,
    Header,
    Query,
    Basic,
    Cookie,
    None,
}

/// Optional HTTP authentication placement rules attached to a credential.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialAuthSpec {
    #[serde(default)]
    pub placement: CredentialAuthPlacement,
    /// Header name when `placement == Header` or `ApiKey` (e.g. `Authorization`, `X-API-Key`, `PRIVATE-TOKEN`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_name: Option<String>,
    /// Optional prefix prepended to header value (e.g. `"Bearer "`, `"Token "`, `"Bot "`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_prefix: Option<String>,
    /// Query parameter name when `placement == Query` (e.g. `api_key`, `access_token`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_param: Option<String>,
    /// Primary secret field name to inject (defaults by kind: `token`, `access_token`, `api_key`, `cookie`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_field: Option<String>,
}

/// Safe public view of a credential (metadata + masked secret previews; NEVER plaintext secrets).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CredentialView {
    pub id: String,
    pub name: String,
    pub kind: CredentialKind,
    #[serde(default)]
    pub system: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub description: String,
    pub scope: CredentialScope,
    /// Non-secret connection metadata (e.g. username, host, port, region, org, database name).
    #[serde(default)]
    pub public_fields: BTreeMap<String, String>,
    /// Names of encrypted secret fields stored inside the vault.
    #[serde(default)]
    pub field_keys: Vec<String>,
    /// Masked previews for each secret field (e.g. `ghp_****9a2f`), safe for UI and LLM inspection.
    #[serde(default)]
    pub secret_previews: BTreeMap<String, String>,
    /// Mapping from secret/public field name -> environment variable name for `bash`/`pty`/`mcp` injection.
    #[serde(default)]
    pub env_mapping: BTreeMap<String, String>,
    #[serde(default)]
    pub auth_spec: CredentialAuthSpec,
    pub require_approval: bool,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    pub is_expired: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<DateTime<Utc>>,
    pub use_count: u64,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Internal resolved credential containing decrypted secret fields.
/// Deliberately does NOT implement `Serialize` so it can never accidentally serialize into API/LLM JSON.
#[derive(Clone)]
pub struct ResolvedCredential {
    pub view: CredentialView,
    secrets: BTreeMap<String, String>,
}

impl fmt::Debug for ResolvedCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedCredential")
            .field("id", &self.view.id)
            .field("kind", &self.view.kind)
            .field("system", &self.view.system)
            .field("secret_keys", &self.secrets.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl ResolvedCredential {
    pub fn secrets(&self) -> &BTreeMap<String, String> {
        &self.secrets
    }

    /// Look up a field across encrypted secrets first, then non-secret `public_fields`.
    pub fn field(&self, key: &str) -> Option<&str> {
        self.secrets
            .get(key)
            .or_else(|| self.view.public_fields.get(key))
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }

    /// Look up the primary secret value for common auth flows.
    pub fn primary_secret(&self) -> Option<&str> {
        if let Some(explicit) = self.view.auth_spec.secret_field.as_deref() {
            if let Some(val) = self.secrets.get(explicit).filter(|v| !v.is_empty()) {
                return Some(val.as_str());
            }
        }
        let candidates: &[&str] = match self.view.kind {
            CredentialKind::BearerToken => &["token", "access_token", "api_key", "secret"],
            CredentialKind::Oauth2 => &["access_token", "token", "client_secret"],
            CredentialKind::ApiKey => &["api_key", "key", "token", "secret"],
            CredentialKind::Cookie => &["cookie", "cookies", "session", "token"],
            CredentialKind::BasicAuth => &["password", "token", "secret"],
            CredentialKind::SshKey => &["private_key", "passphrase", "password"],
            CredentialKind::Database => &["dsn", "url", "password"],
            CredentialKind::Custom => &["token", "api_key", "secret", "password", "value"],
        };
        for key in candidates {
            if let Some(val) = self.secrets.get(*key).filter(|v| !v.is_empty()) {
                return Some(val.as_str());
            }
        }
        self.secrets
            .values()
            .find(|v| !v.is_empty())
            .map(String::as_str)
    }

    /// Collect `(credential_id, secret_value)` pairs for output scrubbing/redaction.
    pub fn redaction_pairs(&self) -> Vec<(String, String)> {
        let mut pairs = Vec::new();
        for val in self.secrets.values() {
            if val.len() >= 4 {
                pairs.push((self.view.id.clone(), val.clone()));
            }
        }
        pairs
    }

    /// Effective host allowlist for HTTP requests and browser autofill:
    /// uses explicit `allowed_hosts` if configured, else falls back to `base_url`'s host if present.
    pub fn effective_allowed_hosts(&self) -> Vec<String> {
        if !self.view.allowed_hosts.is_empty() {
            return self.view.allowed_hosts.clone();
        }
        if let Some(host) = extract_url_host(&self.view.base_url) {
            return vec![host];
        }
        Vec::new()
    }

    /// Build child-process environment variables for `bash` / `pty` / `mcp` injection.
    /// For `ssh_key` credentials with `private_key`, materializes an ephemeral `0o600` key file
    /// returned in `temp_files` (automatically deleted when dropped!).
    pub fn build_process_env(
        &self,
        is_single_credential: bool,
        temp_files: &mut Vec<TempSecretFile>,
    ) -> Result<BTreeMap<String, String>, DomainError> {
        let mut env = BTreeMap::new();
        let id_upper = sanitize_env_ident(&self.view.id);

        if !self.view.base_url.trim().is_empty() {
            env.insert(
                format!("ASTMORA_CRED_{id_upper}_BASE_URL"),
                self.view.base_url.trim().to_owned(),
            );
        }

        // Canonical env vars for non-secret public fields
        for (k, v) in &self.view.public_fields {
            if v.is_empty() {
                continue;
            }
            let key_upper = sanitize_env_ident(k);
            env.insert(format!("ASTMORA_CRED_{id_upper}_{key_upper}"), v.clone());
        }

        // Canonical env vars for encrypted secret fields (excluding multi-line SSH private keys
        // which are materialized as 0o600 temp files as well).
        let mut ssh_key_path: Option<String> = None;
        for (k, v) in &self.secrets {
            if v.is_empty() {
                continue;
            }
            let key_upper = sanitize_env_ident(k);
            if self.view.kind == CredentialKind::SshKey
                && matches!(k.as_str(), "private_key" | "key" | "pem")
            {
                let mut content = v.clone();
                if !content.ends_with('\n') {
                    content.push('\n');
                }
                let tf = TempSecretFile::create(&self.view.id, content.as_bytes())?;
                let path_str = tf.path().display().to_string();
                env.insert(
                    format!("ASTMORA_CRED_{id_upper}_KEY_FILE"),
                    path_str.clone(),
                );
                if is_single_credential {
                    env.insert("SSH_KEY_FILE".to_owned(), path_str.clone());
                }
                ssh_key_path = Some(path_str);
                temp_files.push(tf);
            }
            env.insert(format!("ASTMORA_CRED_{id_upper}_{key_upper}"), v.clone());
        }

        // Explicit `env_mapping` overrides (field_name -> ENV_VAR_NAME).
        for (field, raw_env_name) in &self.view.env_mapping {
            let env_name = raw_env_name.trim();
            if env_name.is_empty() || !is_valid_env_name(env_name) {
                continue;
            }
            if field == "private_key_file" || field == "key_file" {
                if let Some(ref path_str) = ssh_key_path {
                    env.insert(env_name.to_owned(), path_str.clone());
                }
                continue;
            }
            if let Some(val) = self.field(field) {
                if self.view.kind == CredentialKind::SshKey
                    && matches!(field.as_str(), "private_key" | "key" | "pem")
                    && env_name.ends_with("_FILE")
                {
                    if let Some(ref path_str) = ssh_key_path {
                        env.insert(env_name.to_owned(), path_str.clone());
                        continue;
                    }
                }
                env.insert(env_name.to_owned(), val.to_owned());
            }
        }

        // Ergonomic default env vars for database DSN and SSH connection parameters when single credential.
        if is_single_credential {
            if self.view.kind == CredentialKind::Database && !env.contains_key("DATABASE_URL") {
                if let Some(dsn) = self.field("dsn").or_else(|| self.field("url")) {
                    env.insert("DATABASE_URL".to_owned(), dsn.to_owned());
                }
            }
            if self.view.kind == CredentialKind::SshKey {
                if !env.contains_key("SSH_HOST") {
                    if let Some(host) = self.field("host") {
                        env.insert("SSH_HOST".to_owned(), host.to_owned());
                    }
                }
                if !env.contains_key("SSH_PORT") {
                    if let Some(port) = self.field("port") {
                        env.insert("SSH_PORT".to_owned(), port.to_owned());
                    }
                }
                if !env.contains_key("SSH_USER") {
                    if let Some(user) = self.field("username").or_else(|| self.field("user")) {
                        env.insert("SSH_USER".to_owned(), user.to_owned());
                    }
                }
                if !env.contains_key("SSHPASS") {
                    if let Some(pass) = self.field("password") {
                        env.insert("SSHPASS".to_owned(), pass.to_owned());
                    }
                }
            }
        }

        Ok(env)
    }
}

/// RAII temporary secret file (e.g. `0o600` SSH key materialized for a single `bash`/`pty` command)
/// that overwrites & deletes itself on drop so raw key material never lingers on disk.
pub struct TempSecretFile {
    path: PathBuf,
}

impl TempSecretFile {
    pub fn create(prefix: &str, bytes: &[u8]) -> Result<Self, DomainError> {
        let dir = std::env::temp_dir().join("astmora-cred-tmp");
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        let safe_prefix = sanitize_env_ident(prefix).to_ascii_lowercase();
        let path = dir.join(format!("{safe_prefix}-{}.key", Uuid::new_v4().simple()));
        std::fs::write(&path, bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempSecretFile {
    fn drop(&mut self) {
        if let Ok(meta) = std::fs::metadata(&self.path) {
            let zeros = vec![0u8; (meta.len() as usize).min(64 * 1024)];
            let _ = std::fs::write(&self.path, &zeros);
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Request payload for creating or updating a credential.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpsertCredentialRequest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub kind: Option<CredentialKind>,
    #[serde(default)]
    pub system: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub allowed_hosts: Option<Vec<String>>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub scope: Option<CredentialScope>,
    #[serde(default)]
    pub public_fields: Option<BTreeMap<String, String>>,
    /// Plaintext secret fields to encrypt into the vault.
    #[serde(default)]
    pub secrets: Option<BTreeMap<String, String>>,
    /// When updating an existing credential, merge `secrets` into existing decrypted fields
    /// (preserving fields omitted or passed as empty string) instead of wiping them. Defaults `true`.
    #[serde(default = "default_true")]
    pub merge_secrets: bool,
    /// Optional secret field names to explicitly remove during an update.
    #[serde(default)]
    pub remove_secret_fields: Vec<String>,
    #[serde(default)]
    pub env_mapping: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub auth_spec: Option<CredentialAuthSpec>,
    #[serde(default)]
    pub require_approval: Option<bool>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub expires_at: Option<Option<DateTime<Utc>>>,
    #[serde(default)]
    pub created_by: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Default)]
pub struct CredentialFilter {
    pub system: Option<String>,
    pub kind: Option<CredentialKind>,
    pub scope: Option<String>,
    pub tag: Option<String>,
    pub query: Option<String>,
    pub include_disabled: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CredentialSummary {
    pub total: usize,
    pub enabled: usize,
    pub disabled: usize,
    pub expired: usize,
    pub require_approval: usize,
    pub total_uses: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CredentialAuditEntry {
    pub id: i64,
    pub credential_id: String,
    pub actor: String,
    pub session_id: String,
    pub action: String,
    pub target: String,
    pub ok: bool,
    pub detail: String,
    pub created_at: DateTime<Utc>,
}

struct VaultKey {
    bytes: Zeroizing<[u8; MASTER_KEY_LEN]>,
}

impl VaultKey {
    fn load_or_create(data_dir: Option<&Path>) -> Result<Self, DomainError> {
        if let Ok(raw_env) = std::env::var(MASTER_KEY_ENV) {
            let trimmed = raw_env.trim();
            if !trimmed.is_empty() {
                let mut key = Zeroizing::new([0u8; MASTER_KEY_LEN]);
                if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(trimmed) {
                    if decoded.len() == MASTER_KEY_LEN {
                        key.copy_from_slice(&decoded);
                        return Ok(Self { bytes: key });
                    }
                }
                let digest = Sha256::digest(trimmed.as_bytes());
                key.copy_from_slice(&digest);
                return Ok(Self { bytes: key });
            }
        }

        if let Some(dir) = data_dir {
            let key_path = dir.join(".vault.key");
            if key_path.exists() {
                let raw = std::fs::read_to_string(&key_path)?;
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(raw.trim())
                    .map_err(|e| {
                        DomainError::Storage(format!(
                            "corrupted vault master key {}: {e}",
                            key_path.display()
                        ))
                    })?;
                if decoded.len() != MASTER_KEY_LEN {
                    return Err(DomainError::Storage(format!(
                        "invalid vault master key length in {} (expected 32 bytes, got {})",
                        key_path.display(),
                        decoded.len()
                    )));
                }
                let mut key = Zeroizing::new([0u8; MASTER_KEY_LEN]);
                key.copy_from_slice(&decoded);
                return Ok(Self { bytes: key });
            }

            std::fs::create_dir_all(dir)?;
            let mut key = Zeroizing::new([0u8; MASTER_KEY_LEN]);
            SystemRandom::new()
                .fill(key.as_mut())
                .map_err(|_| DomainError::Storage("CSPRNG failed generating vault key".into()))?;
            let encoded = Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(*key));
            let tmp_path = dir.join(format!(".vault.key.tmp.{}", Uuid::new_v4().simple()));
            std::fs::write(&tmp_path, encoded.as_bytes())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600))?;
            }
            if let Err(err) = std::fs::rename(&tmp_path, &key_path) {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(DomainError::Io(err));
            }
            return Ok(Self { bytes: key });
        }

        // Ephemeral random key for in-memory test stores.
        let mut key = Zeroizing::new([0u8; MASTER_KEY_LEN]);
        SystemRandom::new().fill(key.as_mut()).map_err(|_| {
            DomainError::Storage("CSPRNG failed generating ephemeral vault key".into())
        })?;
        Ok(Self { bytes: key })
    }

    fn encrypt(
        &self,
        credential_id: &str,
        secrets: &BTreeMap<String, String>,
    ) -> Result<(Vec<u8>, Vec<u8>), DomainError> {
        let plaintext = Zeroizing::new(serde_json::to_vec(secrets)?);
        let mut nonce_bytes = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce_bytes)
            .map_err(|_| DomainError::Storage("CSPRNG failed generating AES-GCM nonce".into()))?;
        let unbound = UnboundKey::new(&AES_256_GCM, self.bytes.as_ref())
            .map_err(|_| DomainError::Storage("failed to construct AES-256-GCM key".into()))?;
        let key = LessSafeKey::new(unbound);
        let aad_str = format!("{VAULT_AAD_PREFIX}{credential_id}");
        let mut in_out = plaintext.to_vec();
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(aad_str.as_bytes()),
            &mut in_out,
        )
        .map_err(|_| DomainError::Storage("AES-256-GCM encryption failed".into()))?;
        Ok((in_out, nonce_bytes.to_vec()))
    }

    fn decrypt(
        &self,
        credential_id: &str,
        ciphertext: &[u8],
        nonce_bytes: &[u8],
    ) -> Result<BTreeMap<String, String>, DomainError> {
        let nonce_arr: [u8; NONCE_LEN] = nonce_bytes.try_into().map_err(|_| {
            DomainError::Storage(format!(
                "invalid AES-GCM nonce length for credential '{credential_id}'"
            ))
        })?;
        let unbound = UnboundKey::new(&AES_256_GCM, self.bytes.as_ref())
            .map_err(|_| DomainError::Storage("failed to construct AES-256-GCM key".into()))?;
        let key = LessSafeKey::new(unbound);
        let aad_str = format!("{VAULT_AAD_PREFIX}{credential_id}");
        let mut buf = Zeroizing::new(ciphertext.to_vec());
        let plain = key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce_arr),
                Aad::from(aad_str.as_bytes()),
                buf.as_mut_slice(),
            )
            .map_err(|_| {
                DomainError::Storage(format!(
                    "failed to decrypt credential '{credential_id}' (vault master key mismatch or corrupted ciphertext)"
                ))
            })?;
        let map: BTreeMap<String, String> = serde_json::from_slice(plain)?;
        Ok(map)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CredentialSyncRecord {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub system: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub public_fields: BTreeMap<String, String>,
    #[serde(default)]
    pub env_mapping: BTreeMap<String, String>,
    #[serde(default)]
    pub auth_spec: CredentialAuthSpec,
    #[serde(default)]
    pub secrets: BTreeMap<String, String>,
    #[serde(default)]
    pub require_approval: bool,
    #[serde(default = "default_enabled_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<String>,
}

fn default_enabled_true() -> bool {
    true
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialSyncMergeStats {
    pub applied: usize,
    pub skipped: usize,
    pub deleted: usize,
}

fn cmp_sync_ts(a: &str, b: &str) -> std::cmp::Ordering {
    match (DateTime::parse_from_rfc3339(a), DateTime::parse_from_rfc3339(b)) {
        (Ok(da), Ok(db)) => da.cmp(&db),
        _ => a.cmp(b),
    }
}

/// Encrypted SQLite-backed Credential Vault shared across `Runtime`, HTTP API, MCP, and CLI.
#[derive(Clone)]
pub struct CredentialStore {
    db: SharedSqlite,
    key: Arc<VaultKey>,
}

fn plugin_id_of_credential<'a>(id: &'a str, system: &'a str) -> Option<&'a str> {
    id.strip_prefix("plugin-")
        .or_else(|| system.strip_prefix("plugin:"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

impl CredentialStore {
    pub fn from_shared(data_dir: impl AsRef<Path>, db: SharedSqlite) -> Result<Self, DomainError> {
        let key = Arc::new(VaultKey::load_or_create(Some(data_dir.as_ref()))?);
        let store = Self { db, key };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open(data_dir: impl AsRef<Path>, db_path: &Path) -> Result<Self, DomainError> {
        let db = open_shared_sqlite(db_path)?;
        Self::from_shared(data_dir, db)
    }

    pub fn open_in_memory() -> Result<Self, DomainError> {
        let db = open_shared_in_memory()?;
        let key = Arc::new(VaultKey::load_or_create(None)?);
        let store = Self { db, key };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory_with_shared(db: SharedSqlite) -> Result<Self, DomainError> {
        let key = Arc::new(VaultKey::load_or_create(None)?);
        let store = Self { db, key };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<(), DomainError> {
        let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute_batch(CREDENTIAL_SCHEMA_SQL)
            .map_err(|e| DomainError::Storage(format!("init credential schema: {e}")))?;
        Ok(())
    }

    /// Create or update a credential, encrypting secret fields with AES-256-GCM.
    pub fn upsert(&self, req: UpsertCredentialRequest) -> Result<CredentialView, DomainError> {
        let id = req.id.trim().to_owned();
        validate_id(&id)?;

        let existing = self.resolve_raw(&id)?;
        let now = Utc::now();

        let mut merged_secrets: BTreeMap<String, String> = match (&existing, req.merge_secrets) {
            (Some(prev), true) => prev.secrets.clone(),
            _ => BTreeMap::new(),
        };
        if let Some(incoming) = req.secrets {
            for (raw_k, val) in incoming {
                let k = raw_k.trim().to_owned();
                if k.is_empty() {
                    continue;
                }
                if val.is_empty() && req.merge_secrets && merged_secrets.contains_key(&k) {
                    // Preserve previously stored secret when caller leaves an existing field blank.
                    continue;
                }
                if !val.is_empty() {
                    merged_secrets.insert(k, val);
                }
            }
        }
        for rm_key in &req.remove_secret_fields {
            merged_secrets.remove(rm_key.trim());
        }

        let name = req
            .name
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| existing.as_ref().map(|e| e.view.name.clone()))
            .unwrap_or_else(|| id.clone());

        let kind = req
            .kind
            .or_else(|| existing.as_ref().map(|e| e.view.kind))
            .unwrap_or(CredentialKind::Custom);

        let system = req
            .system
            .map(|s| s.trim().to_ascii_lowercase())
            .or_else(|| existing.as_ref().map(|e| e.view.system.clone()))
            .unwrap_or_default();

        let base_url = req
            .base_url
            .map(|s| s.trim().to_owned())
            .or_else(|| existing.as_ref().map(|e| e.view.base_url.clone()))
            .unwrap_or_default();

        let allowed_hosts = req
            .allowed_hosts
            .map(normalize_host_list)
            .or_else(|| existing.as_ref().map(|e| e.view.allowed_hosts.clone()))
            .unwrap_or_default();

        let tags = req
            .tags
            .map(normalize_string_list)
            .or_else(|| existing.as_ref().map(|e| e.view.tags.clone()))
            .unwrap_or_default();

        let description = req
            .description
            .map(|s| s.trim().to_owned())
            .or_else(|| existing.as_ref().map(|e| e.view.description.clone()))
            .unwrap_or_default();

        let scope = req
            .scope
            .or_else(|| existing.as_ref().map(|e| e.view.scope.clone()))
            .unwrap_or(CredentialScope::Global);

        let public_fields = req
            .public_fields
            .map(|m| {
                m.into_iter()
                    .filter_map(|(k, v)| {
                        let k = k.trim().to_owned();
                        let v = v.trim().to_owned();
                        if k.is_empty() || v.is_empty() {
                            None
                        } else {
                            Some((k, v))
                        }
                    })
                    .collect()
            })
            .or_else(|| existing.as_ref().map(|e| e.view.public_fields.clone()))
            .unwrap_or_default();

        let env_mapping = req
            .env_mapping
            .map(|m| {
                m.into_iter()
                    .filter_map(|(k, v)| {
                        let k = k.trim().to_owned();
                        let v = v.trim().to_owned();
                        if k.is_empty() || v.is_empty() {
                            None
                        } else {
                            Some((k, v))
                        }
                    })
                    .collect()
            })
            .or_else(|| existing.as_ref().map(|e| e.view.env_mapping.clone()))
            .unwrap_or_default();

        for env_var in env_mapping.values() {
            if !is_valid_env_name(env_var) {
                return Err(DomainError::InvalidInput(format!(
                    "invalid env_mapping target variable name '{env_var}' (use ASCII letters, digits, and underscores)"
                )));
            }
        }

        let auth_spec = req
            .auth_spec
            .or_else(|| existing.as_ref().map(|e| e.view.auth_spec.clone()))
            .unwrap_or_default();

        let require_approval = req
            .require_approval
            .or_else(|| existing.as_ref().map(|e| e.view.require_approval))
            .unwrap_or(false);

        let enabled = req
            .enabled
            .or_else(|| existing.as_ref().map(|e| e.view.enabled))
            .unwrap_or(true);

        let expires_at = match req.expires_at {
            Some(opt) => opt,
            None => existing.as_ref().and_then(|e| e.view.expires_at),
        };

        let created_by = existing
            .as_ref()
            .map(|e| e.view.created_by.clone())
            .or_else(|| {
                req.created_by
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "user".to_owned());

        let created_at = existing.as_ref().map(|e| e.view.created_at).unwrap_or(now);

        let field_keys: Vec<String> = merged_secrets.keys().cloned().collect();
        let (ciphertext, nonce) = self.key.encrypt(&id, &merged_secrets)?;

        let allowed_hosts_json = serde_json::to_string(&allowed_hosts)?;
        let tags_json = serde_json::to_string(&tags)?;
        let public_fields_json = serde_json::to_string(&public_fields)?;
        let field_keys_json = serde_json::to_string(&field_keys)?;
        let env_mapping_json = serde_json::to_string(&env_mapping)?;
        let auth_spec_json = serde_json::to_string(&auth_spec)?;
        let expires_str = expires_at.map(|dt| dt.to_rfc3339());

        {
            let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute(
                "INSERT INTO credentials (
                    id, name, kind, system, base_url, allowed_hosts_json, tags_json, description,
                    scope, public_fields_json, field_keys_json, env_mapping_json, auth_spec_json,
                    secrets_ciphertext, secrets_nonce, key_version, require_approval, enabled,
                    expires_at, created_by, created_at, updated_at
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                    ?9, ?10, ?11, ?12, ?13,
                    ?14, ?15, 1, ?16, ?17,
                    ?18, ?19, ?20, ?21
                 )
                 ON CONFLICT(id) DO UPDATE SET
                    name = excluded.name,
                    kind = excluded.kind,
                    system = excluded.system,
                    base_url = excluded.base_url,
                    allowed_hosts_json = excluded.allowed_hosts_json,
                    tags_json = excluded.tags_json,
                    description = excluded.description,
                    scope = excluded.scope,
                    public_fields_json = excluded.public_fields_json,
                    field_keys_json = excluded.field_keys_json,
                    env_mapping_json = excluded.env_mapping_json,
                    auth_spec_json = excluded.auth_spec_json,
                    secrets_ciphertext = excluded.secrets_ciphertext,
                    secrets_nonce = excluded.secrets_nonce,
                    key_version = excluded.key_version,
                    require_approval = excluded.require_approval,
                    enabled = excluded.enabled,
                    expires_at = excluded.expires_at,
                    updated_at = excluded.updated_at",
                params![
                    id,
                    name,
                    kind.as_str(),
                    system,
                    base_url,
                    allowed_hosts_json,
                    tags_json,
                    description,
                    scope.as_key(),
                    public_fields_json,
                    field_keys_json,
                    env_mapping_json,
                    auth_spec_json,
                    ciphertext,
                    nonce,
                    if require_approval { 1 } else { 0 },
                    if enabled { 1 } else { 0 },
                    expires_str,
                    created_by,
                    created_at.to_rfc3339(),
                    now.to_rfc3339(),
                ],
            )
            .map_err(|e| DomainError::Storage(format!("upsert credential '{id}': {e}")))?;
            conn.execute(
                "DELETE FROM credential_tombstones WHERE id = ?1",
                params![id],
            )
            .map_err(|e| DomainError::Storage(format!("clear credential tombstone '{id}': {e}")))?;
        }

        self.get_view(&id)?
            .ok_or_else(|| DomainError::CredentialNotFound(id))
    }

    pub fn get_view(&self, id: &str) -> Result<Option<CredentialView>, DomainError> {
        Ok(self.resolve_raw(id)?.map(|r| r.view))
    }

    pub fn list_views(
        &self,
        filter: &CredentialFilter,
    ) -> Result<(Vec<CredentialView>, CredentialSummary), DomainError> {
        let all = self.list_all_resolved()?;
        let mut summary = CredentialSummary::default();
        let mut views = Vec::new();
        for item in all {
            let v = item.view;
            summary.total += 1;
            if v.enabled {
                summary.enabled += 1;
            } else {
                summary.disabled += 1;
            }
            if v.is_expired {
                summary.expired += 1;
            }
            if v.require_approval {
                summary.require_approval += 1;
            }
            summary.total_uses = summary.total_uses.saturating_add(v.use_count);

            if !filter.include_disabled && !v.enabled {
                continue;
            }
            if let Some(sys) = filter
                .system
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !v.system.eq_ignore_ascii_case(sys) {
                    continue;
                }
            }
            if let Some(kind) = filter.kind {
                if v.kind != kind {
                    continue;
                }
            }
            if let Some(scope) = filter
                .scope
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if v.scope.as_key() != scope {
                    continue;
                }
            }
            if let Some(tag) = filter
                .tag
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !v.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
                    continue;
                }
            }
            if let Some(q) = filter
                .query
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let ql = q.to_ascii_lowercase();
                let hit = v.id.to_ascii_lowercase().contains(&ql)
                    || v.name.to_ascii_lowercase().contains(&ql)
                    || v.system.to_ascii_lowercase().contains(&ql)
                    || v.base_url.to_ascii_lowercase().contains(&ql)
                    || v.description.to_ascii_lowercase().contains(&ql)
                    || v.tags.iter().any(|t| t.to_ascii_lowercase().contains(&ql))
                    || v.env_mapping
                        .values()
                        .any(|ev| ev.to_ascii_lowercase().contains(&ql));
                if !hit {
                    continue;
                }
            }
            views.push(v);
        }
        Ok((views, summary))
    }

    pub fn list_for_agent(
        &self,
        agent: &AgentConfig,
        filter: &CredentialFilter,
    ) -> Result<Vec<CredentialView>, DomainError> {
        let (views, _) = self.list_views(filter)?;
        Ok(views
            .into_iter()
            .filter(|v| v.scope.is_accessible_by(agent))
            .filter(|v| {
                if let Some(plugin_id) = plugin_id_of_credential(&v.id, &v.system) {
                    return agent.has_plugin(plugin_id);
                }
                true
            })
            .collect())
    }

    /// Resolve a credential with decrypted secrets for internal runtime execution.
    /// Verifies scope access, plugin authorization, enabled state, and expiry when `enforce_active` is true.
    pub fn resolve_for_agent(
        &self,
        id: &str,
        agent: &AgentConfig,
        enforce_active: bool,
    ) -> Result<ResolvedCredential, DomainError> {
        let resolved = self
            .resolve_raw(id)?
            .ok_or_else(|| DomainError::CredentialNotFound(id.to_owned()))?;
        if !resolved.view.scope.is_accessible_by(agent) {
            return Err(DomainError::InvalidInput(format!(
                "agent '{}' is not authorized to access credential '{}' (scope={})",
                agent.id,
                resolved.view.id,
                resolved.view.scope.as_key()
            )));
        }
        if let Some(plugin_id) = plugin_id_of_credential(&resolved.view.id, &resolved.view.system) {
            if !agent.has_plugin(plugin_id) {
                return Err(DomainError::InvalidInput(format!(
                    "agent '{}' is not authorized to access plugin credential '{}' (plugin '{}')",
                    agent.id, resolved.view.id, plugin_id
                )));
            }
        }
        if enforce_active {
            if !resolved.view.enabled {
                return Err(DomainError::InvalidInput(format!(
                    "credential '{}' is disabled",
                    resolved.view.id
                )));
            }
            if resolved.view.is_expired {
                return Err(DomainError::InvalidInput(format!(
                    "credential '{}' has expired",
                    resolved.view.id
                )));
            }
        }
        Ok(resolved)
    }

    /// Resolve a credential with decrypted secrets for trusted local admin/UI/CLI actions.
    pub fn resolve_unscoped(&self, id: &str) -> Result<ResolvedCredential, DomainError> {
        self.resolve_raw(id)?
            .ok_or_else(|| DomainError::CredentialNotFound(id.to_owned()))
    }

    /// Resolve environment variables for an MCP server by matching `env_keys` against enabled
    /// credentials' `env_mapping` (or matching `credential.id == mcp_id` / `credential.system == mcp_id`).
    pub fn resolve_env_for_mcp(
        &self,
        mcp_id: &str,
        env_keys: &[String],
    ) -> Result<(BTreeMap<String, String>, Vec<(String, String)>), DomainError> {
        let mut resolved_env = BTreeMap::new();
        let mut redactions = Vec::new();
        let all = self.list_all_resolved()?;
        let wanted: HashSet<&str> = env_keys.iter().map(String::as_str).collect();

        for cred in all {
            if !cred.view.enabled || cred.view.is_expired {
                continue;
            }
            let direct_match = cred.view.id.eq_ignore_ascii_case(mcp_id)
                || (!cred.view.system.is_empty() && cred.view.system.eq_ignore_ascii_case(mcp_id));
            let mut matched_any = false;

            for (field, env_name) in &cred.view.env_mapping {
                if direct_match || wanted.contains(env_name.as_str()) {
                    if let Some(val) = cred.field(field) {
                        resolved_env
                            .entry(env_name.clone())
                            .or_insert_with(|| val.to_owned());
                        matched_any = true;
                    }
                }
            }
            // If direct match and an expected env_key wasn't explicitly mapped, fall back to primary secret.
            if direct_match {
                if let Some(primary) = cred.primary_secret() {
                    for key in env_keys {
                        if !resolved_env.contains_key(key) {
                            resolved_env.insert(key.clone(), primary.to_owned());
                            matched_any = true;
                        }
                    }
                }
            }
            if matched_any {
                redactions.extend(cred.redaction_pairs());
            }
        }
        Ok((resolved_env, redactions))
    }

    /// Update only specific secret fields inside an existing credential (e.g. OAuth token refresh
    /// or blind token extraction from `http_request`), preserving everything else atomically.
    pub fn patch_secret_fields(
        &self,
        id: &str,
        updates: BTreeMap<String, String>,
    ) -> Result<CredentialView, DomainError> {
        if updates.is_empty() {
            return self
                .get_view(id)?
                .ok_or_else(|| DomainError::CredentialNotFound(id.to_owned()));
        }
        let existing = self
            .resolve_raw(id)?
            .ok_or_else(|| DomainError::CredentialNotFound(id.to_owned()))?;
        let mut secrets = existing.secrets;
        for (k, v) in updates {
            let key = k.trim().to_owned();
            if !key.is_empty() && !v.is_empty() {
                secrets.insert(key, v);
            }
        }
        let field_keys: Vec<String> = secrets.keys().cloned().collect();
        let (ciphertext, nonce) = self.key.encrypt(&existing.view.id, &secrets)?;
        let field_keys_json = serde_json::to_string(&field_keys)?;
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.execute(
                "UPDATE credentials
                 SET field_keys_json = ?1, secrets_ciphertext = ?2, secrets_nonce = ?3, updated_at = ?4
                 WHERE id = ?5",
                params![field_keys_json, ciphertext, nonce, now, existing.view.id],
            )
            .map_err(|e| DomainError::Storage(format!("patch credential secrets '{id}': {e}")))?;
        }
        self.get_view(&existing.view.id)?
            .ok_or_else(|| DomainError::CredentialNotFound(existing.view.id))
    }

    pub fn delete(&self, id: &str) -> Result<bool, DomainError> {
        validate_id(id)?;
        let now = Utc::now().to_rfc3339();
        let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
        let affected = conn
            .execute("DELETE FROM credentials WHERE id = ?1", params![id])
            .map_err(|e| DomainError::Storage(format!("delete credential '{id}': {e}")))?;
        if affected > 0 {
            let _ = conn.execute(
                "INSERT INTO credential_tombstones (id, deleted_at) VALUES (?1, ?2)
                 ON CONFLICT(id) DO UPDATE SET deleted_at = excluded.deleted_at",
                params![id, now],
            );
        }
        Ok(affected > 0)
    }

    /// Exports encrypted-at-rest credentials (decrypted only across an authenticated E2E P2P sync boundary)
    /// plus deletion tombstones updated at or after `since` (RFC3339).
    pub fn export_sync_records(
        &self,
        since: Option<&str>,
    ) -> Result<Vec<CredentialSyncRecord>, DomainError> {
        let clean_since = since.map(str::trim).filter(|s| !s.is_empty());
        let ids: Vec<String> = {
            let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ts) = clean_since {
                let mut stmt = conn
                    .prepare("SELECT id FROM credentials WHERE updated_at >= ?1 ORDER BY updated_at ASC")
                    .map_err(|e| DomainError::Storage(format!("query credential sync ids: {e}")))?;
                let rows = stmt
                    .query_map(params![ts], |r| r.get::<_, String>(0))
                    .map_err(|e| DomainError::Storage(format!("map credential sync ids: {e}")))?;
                rows.filter_map(Result::ok).collect()
            } else {
                let mut stmt = conn
                    .prepare("SELECT id FROM credentials ORDER BY updated_at ASC")
                    .map_err(|e| DomainError::Storage(format!("query all credential sync ids: {e}")))?;
                let rows = stmt
                    .query_map([], |r| r.get::<_, String>(0))
                    .map_err(|e| DomainError::Storage(format!("map all credential sync ids: {e}")))?;
                rows.filter_map(Result::ok).collect()
            }
        };

        let mut out = Vec::new();
        for id in ids {
            if let Some(resolved) = self.resolve_raw(&id)? {
                let v = resolved.view;
                out.push(CredentialSyncRecord {
                    id: v.id,
                    name: v.name,
                    kind: v.kind.as_str().to_owned(),
                    system: v.system,
                    base_url: v.base_url,
                    allowed_hosts: v.allowed_hosts,
                    tags: v.tags,
                    description: v.description,
                    scope: v.scope.as_key(),
                    public_fields: v.public_fields,
                    env_mapping: v.env_mapping,
                    auth_spec: v.auth_spec,
                    secrets: resolved.secrets,
                    require_approval: v.require_approval,
                    enabled: v.enabled,
                    expires_at: v.expires_at.map(|dt| dt.to_rfc3339()),
                    created_by: v.created_by,
                    created_at: v.created_at.to_rfc3339(),
                    updated_at: v.updated_at.to_rfc3339(),
                    deleted_at: None,
                });
            }
        }

        let tombstones: Vec<(String, String)> = {
            let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ts) = clean_since {
                let mut stmt = conn
                    .prepare("SELECT id, deleted_at FROM credential_tombstones WHERE deleted_at >= ?1")
                    .map_err(|e| DomainError::Storage(format!("query credential tombstones: {e}")))?;
                let rows = stmt
                    .query_map(params![ts], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(|e| DomainError::Storage(format!("map credential tombstones: {e}")))?;
                rows.filter_map(Result::ok).collect()
            } else {
                let mut stmt = conn
                    .prepare("SELECT id, deleted_at FROM credential_tombstones")
                    .map_err(|e| DomainError::Storage(format!("query all credential tombstones: {e}")))?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(|e| DomainError::Storage(format!("map all credential tombstones: {e}")))?;
                rows.filter_map(Result::ok).collect()
            }
        };

        for (id, deleted_at) in tombstones {
            out.push(CredentialSyncRecord {
                id,
                name: String::new(),
                kind: "custom".to_owned(),
                system: String::new(),
                base_url: String::new(),
                allowed_hosts: Vec::new(),
                tags: Vec::new(),
                description: String::new(),
                scope: "global".to_owned(),
                public_fields: BTreeMap::new(),
                env_mapping: BTreeMap::new(),
                auth_spec: CredentialAuthSpec::default(),
                secrets: BTreeMap::new(),
                require_approval: false,
                enabled: false,
                expires_at: None,
                created_by: "sync".to_owned(),
                created_at: deleted_at.clone(),
                updated_at: deleted_at.clone(),
                deleted_at: Some(deleted_at),
            });
        }

        Ok(out)
    }

    /// Merges remote credentials & tombstones using LWW (`updated_at` / `deleted_at`),
    /// re-encrypting every secret under this node's local AES-256-GCM Vault master key.
    pub fn merge_sync_records(
        &self,
        incoming: &[CredentialSyncRecord],
    ) -> Result<CredentialSyncMergeStats, DomainError> {
        let mut stats = CredentialSyncMergeStats::default();
        if incoming.is_empty() {
            return Ok(stats);
        }

        let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
        for rec in incoming {
            if validate_id(&rec.id).is_err() {
                stats.skipped += 1;
                continue;
            }
            let incoming_ts = rec.deleted_at.as_deref().unwrap_or(&rec.updated_at);
            if incoming_ts.trim().is_empty() {
                stats.skipped += 1;
                continue;
            }

            let live_ts: Option<String> = conn
                .query_row(
                    "SELECT updated_at FROM credentials WHERE id = ?1",
                    params![rec.id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| DomainError::Storage(format!("check credential ts '{}': {e}", rec.id)))?;
            let tomb_ts: Option<String> = conn
                .query_row(
                    "SELECT deleted_at FROM credential_tombstones WHERE id = ?1",
                    params![rec.id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| DomainError::Storage(format!("check tombstone ts '{}': {e}", rec.id)))?;

            let (local_ts, local_is_deleted) = match (live_ts, tomb_ts) {
                (Some(l), Some(t)) => {
                    if cmp_sync_ts(&t, &l) != std::cmp::Ordering::Less {
                        (Some(t), true)
                    } else {
                        (Some(l), false)
                    }
                }
                (Some(l), None) => (Some(l), false),
                (None, Some(t)) => (Some(t), true),
                (None, None) => (None, false),
            };

            let should_apply = match local_ts {
                None => true,
                Some(ref lts) => match cmp_sync_ts(incoming_ts, lts) {
                    std::cmp::Ordering::Greater => true,
                    std::cmp::Ordering::Less => false,
                    std::cmp::Ordering::Equal => rec.deleted_at.is_some() && !local_is_deleted,
                },
            };

            if !should_apply {
                stats.skipped += 1;
                continue;
            }

            if let Some(ref del_ts) = rec.deleted_at {
                conn.execute("DELETE FROM credentials WHERE id = ?1", params![rec.id])
                    .map_err(|e| DomainError::Storage(format!("sync delete credential '{}': {e}", rec.id)))?;
                conn.execute(
                    "INSERT INTO credential_tombstones (id, deleted_at) VALUES (?1, ?2)
                     ON CONFLICT(id) DO UPDATE SET deleted_at = excluded.deleted_at",
                    params![rec.id, del_ts],
                )
                .map_err(|e| DomainError::Storage(format!("sync upsert tombstone '{}': {e}", rec.id)))?;
                stats.deleted += 1;
                continue;
            }

            let kind = CredentialKind::parse(&rec.kind).unwrap_or(CredentialKind::Custom);
            let scope = CredentialScope::parse(&rec.scope).unwrap_or(CredentialScope::Global);
            let field_keys: Vec<String> = rec.secrets.keys().cloned().collect();
            let (ciphertext, nonce) = self.key.encrypt(&rec.id, &rec.secrets)?;
            let allowed_hosts_json = serde_json::to_string(&normalize_host_list(rec.allowed_hosts.clone()))?;
            let tags_json = serde_json::to_string(&normalize_string_list(rec.tags.clone()))?;
            let public_fields_json = serde_json::to_string(&rec.public_fields)?;
            let field_keys_json = serde_json::to_string(&field_keys)?;
            let env_mapping_json = serde_json::to_string(&rec.env_mapping)?;
            let auth_spec_json = serde_json::to_string(&rec.auth_spec)?;
            let name = if rec.name.trim().is_empty() {
                rec.id.clone()
            } else {
                rec.name.trim().to_owned()
            };
            let created_at = if rec.created_at.trim().is_empty() {
                rec.updated_at.clone()
            } else {
                rec.created_at.clone()
            };

            conn.execute(
                "INSERT INTO credentials (
                    id, name, kind, system, base_url, allowed_hosts_json, tags_json, description,
                    scope, public_fields_json, field_keys_json, env_mapping_json, auth_spec_json,
                    secrets_ciphertext, secrets_nonce, key_version, require_approval, enabled,
                    expires_at, created_by, created_at, updated_at
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                    ?9, ?10, ?11, ?12, ?13,
                    ?14, ?15, 1, ?16, ?17,
                    ?18, ?19, ?20, ?21
                 )
                 ON CONFLICT(id) DO UPDATE SET
                    name = excluded.name,
                    kind = excluded.kind,
                    system = excluded.system,
                    base_url = excluded.base_url,
                    allowed_hosts_json = excluded.allowed_hosts_json,
                    tags_json = excluded.tags_json,
                    description = excluded.description,
                    scope = excluded.scope,
                    public_fields_json = excluded.public_fields_json,
                    field_keys_json = excluded.field_keys_json,
                    env_mapping_json = excluded.env_mapping_json,
                    auth_spec_json = excluded.auth_spec_json,
                    secrets_ciphertext = excluded.secrets_ciphertext,
                    secrets_nonce = excluded.secrets_nonce,
                    key_version = excluded.key_version,
                    require_approval = excluded.require_approval,
                    enabled = excluded.enabled,
                    expires_at = excluded.expires_at,
                    updated_at = excluded.updated_at",
                params![
                    rec.id,
                    name,
                    kind.as_str(),
                    rec.system.trim().to_ascii_lowercase(),
                    rec.base_url.trim(),
                    allowed_hosts_json,
                    tags_json,
                    rec.description.trim(),
                    scope.as_key(),
                    public_fields_json,
                    field_keys_json,
                    env_mapping_json,
                    auth_spec_json,
                    ciphertext,
                    nonce,
                    if rec.require_approval { 1 } else { 0 },
                    if rec.enabled { 1 } else { 0 },
                    rec.expires_at,
                    if rec.created_by.trim().is_empty() { "sync" } else { rec.created_by.trim() },
                    created_at,
                    rec.updated_at,
                ],
            )
            .map_err(|e| DomainError::Storage(format!("sync upsert credential '{}': {e}", rec.id)))?;
            let _ = conn.execute("DELETE FROM credential_tombstones WHERE id = ?1", params![rec.id]);
            stats.applied += 1;
        }
        Ok(stats)
    }

    /// Increment usage counter + `last_used_at` and record an audit log entry.
    pub fn record_usage(
        &self,
        credential_id: &str,
        actor: &str,
        session_id: &str,
        action: &str,
        target: &str,
        ok: bool,
        detail: &str,
        increment_use_count: bool,
    ) -> Result<(), DomainError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
        if increment_use_count {
            let _ = conn.execute(
                "UPDATE credentials
                 SET use_count = use_count + 1, last_used_at = ?1
                 WHERE id = ?2",
                params![now, credential_id],
            );
        }
        conn.execute(
            "INSERT INTO credential_audit_logs
                (credential_id, actor, session_id, action, target, ok, detail, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                credential_id,
                actor,
                session_id,
                action,
                truncate_str(target, 240),
                if ok { 1 } else { 0 },
                truncate_str(detail, 500),
                now,
            ],
        )
        .map_err(|e| DomainError::Storage(format!("insert credential audit log: {e}")))?;
        Ok(())
    }

    pub fn list_audit_logs(
        &self,
        credential_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<CredentialAuditEntry>, DomainError> {
        let cap = limit.clamp(1, 500) as i64;
        let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        if let Some(cid) = credential_id.map(str::trim).filter(|s| !s.is_empty()) {
            let mut stmt = conn
                .prepare(
                    "SELECT id, credential_id, actor, session_id, action, target, ok, detail, created_at
                     FROM credential_audit_logs
                     WHERE credential_id = ?1
                     ORDER BY id DESC
                     LIMIT ?2",
                )
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map(params![cid, cap], map_audit_row)
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            for item in rows {
                out.push(item.map_err(|e| DomainError::Storage(e.to_string()))?);
            }
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT id, credential_id, actor, session_id, action, target, ok, detail, created_at
                     FROM credential_audit_logs
                     ORDER BY id DESC
                     LIMIT ?1",
                )
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map(params![cap], map_audit_row)
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            for item in rows {
                out.push(item.map_err(|e| DomainError::Storage(e.to_string()))?);
            }
        }
        Ok(out)
    }

    fn resolve_raw(&self, id: &str) -> Result<Option<ResolvedCredential>, DomainError> {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let row_opt = {
            let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
            conn.query_row(
                "SELECT id, name, kind, system, base_url, allowed_hosts_json, tags_json, description,
                        scope, public_fields_json, field_keys_json, env_mapping_json, auth_spec_json,
                        secrets_ciphertext, secrets_nonce, require_approval, enabled, expires_at,
                        last_used_at, use_count, created_by, created_at, updated_at
                 FROM credentials
                 WHERE id = ?1",
                params![trimmed],
                read_raw_row,
            )
            .optional()
            .map_err(|e| DomainError::Storage(e.to_string()))?
        };
        match row_opt {
            Some(raw) => Ok(Some(self.hydrate_row(raw)?)),
            None => Ok(None),
        }
    }

    fn list_all_resolved(&self) -> Result<Vec<ResolvedCredential>, DomainError> {
        let raws = {
            let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, kind, system, base_url, allowed_hosts_json, tags_json, description,
                            scope, public_fields_json, field_keys_json, env_mapping_json, auth_spec_json,
                            secrets_ciphertext, secrets_nonce, require_approval, enabled, expires_at,
                            last_used_at, use_count, created_by, created_at, updated_at
                     FROM credentials
                     ORDER BY id ASC",
                )
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map([], read_raw_row)
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            let mut acc = Vec::new();
            for row in rows {
                acc.push(row.map_err(|e| DomainError::Storage(e.to_string()))?);
            }
            acc
        };
        let mut out = Vec::with_capacity(raws.len());
        for raw in raws {
            out.push(self.hydrate_row(raw)?);
        }
        Ok(out)
    }

    fn hydrate_row(&self, raw: RawCredentialRow) -> Result<ResolvedCredential, DomainError> {
        let secrets = self.key.decrypt(&raw.id, &raw.ciphertext, &raw.nonce)?;
        let secret_previews: BTreeMap<String, String> = secrets
            .iter()
            .map(|(k, v)| (k.clone(), mask_secret_value(v)))
            .collect();
        let field_keys: Vec<String> = secrets.keys().cloned().collect();
        let kind = CredentialKind::parse(&raw.kind).unwrap_or(CredentialKind::Custom);
        let scope = CredentialScope::parse(&raw.scope).unwrap_or(CredentialScope::Global);
        let allowed_hosts: Vec<String> =
            serde_json::from_str(&raw.allowed_hosts_json).unwrap_or_default();
        let tags: Vec<String> = serde_json::from_str(&raw.tags_json).unwrap_or_default();
        let public_fields: BTreeMap<String, String> =
            serde_json::from_str(&raw.public_fields_json).unwrap_or_default();
        let env_mapping: BTreeMap<String, String> =
            serde_json::from_str(&raw.env_mapping_json).unwrap_or_default();
        let auth_spec: CredentialAuthSpec =
            serde_json::from_str(&raw.auth_spec_json).unwrap_or_default();
        let expires_at = raw
            .expires_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        let is_expired = expires_at.is_some_and(|exp| exp <= Utc::now());
        let last_used_at = raw
            .last_used_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        let created_at = DateTime::parse_from_rfc3339(&raw.created_at)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let updated_at = DateTime::parse_from_rfc3339(&raw.updated_at)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or(created_at);

        let view = CredentialView {
            id: raw.id,
            name: raw.name,
            kind,
            system: raw.system,
            base_url: raw.base_url,
            allowed_hosts,
            tags,
            description: raw.description,
            scope,
            public_fields,
            field_keys,
            secret_previews,
            env_mapping,
            auth_spec,
            require_approval: raw.require_approval,
            enabled: raw.enabled,
            expires_at,
            is_expired,
            last_used_at,
            use_count: raw.use_count.max(0) as u64,
            created_by: raw.created_by,
            created_at,
            updated_at,
        };
        Ok(ResolvedCredential { view, secrets })
    }
}

struct RawCredentialRow {
    id: String,
    name: String,
    kind: String,
    system: String,
    base_url: String,
    allowed_hosts_json: String,
    tags_json: String,
    description: String,
    scope: String,
    public_fields_json: String,
    _field_keys_json: String,
    env_mapping_json: String,
    auth_spec_json: String,
    ciphertext: Vec<u8>,
    nonce: Vec<u8>,
    require_approval: bool,
    enabled: bool,
    expires_at: Option<String>,
    last_used_at: Option<String>,
    use_count: i64,
    created_by: String,
    created_at: String,
    updated_at: String,
}

fn read_raw_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawCredentialRow> {
    Ok(RawCredentialRow {
        id: row.get(0)?,
        name: row.get(1)?,
        kind: row.get(2)?,
        system: row.get(3)?,
        base_url: row.get(4)?,
        allowed_hosts_json: row.get(5)?,
        tags_json: row.get(6)?,
        description: row.get(7)?,
        scope: row.get(8)?,
        public_fields_json: row.get(9)?,
        _field_keys_json: row.get(10)?,
        env_mapping_json: row.get(11)?,
        auth_spec_json: row.get(12)?,
        ciphertext: row.get(13)?,
        nonce: row.get(14)?,
        require_approval: row.get::<_, i32>(15)? != 0,
        enabled: row.get::<_, i32>(16)? != 0,
        expires_at: row.get(17)?,
        last_used_at: row.get(18)?,
        use_count: row.get(19)?,
        created_by: row.get(20)?,
        created_at: row.get(21)?,
        updated_at: row.get(22)?,
    })
}

fn map_audit_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<CredentialAuditEntry> {
    let created_raw: String = row.get(8)?;
    let created_at = DateTime::parse_from_rfc3339(&created_raw)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    Ok(CredentialAuditEntry {
        id: row.get(0)?,
        credential_id: row.get(1)?,
        actor: row.get(2)?,
        session_id: row.get(3)?,
        action: row.get(4)?,
        target: row.get(5)?,
        ok: row.get::<_, i32>(6)? != 0,
        detail: row.get(7)?,
        created_at,
    })
}

/// Produce a human-recognizable masked preview without revealing sensitive entropy.
pub fn mask_secret_value(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    if raw.contains('\n') || raw.contains("BEGIN ") {
        let lines = raw.lines().count();
        return format!("[multiline secret, {lines} lines, {} bytes]", raw.len());
    }
    let chars: Vec<char> = raw.chars().collect();
    if chars.len() <= 6 {
        return "••••••".to_owned();
    }
    if chars.len() <= 12 {
        let prefix: String = chars.iter().take(2).collect();
        let suffix: String = chars
            .iter()
            .rev()
            .take(2)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        return format!("{prefix}••••{suffix}");
    }
    let prefix: String = chars.iter().take(4).collect();
    let suffix: String = chars
        .iter()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{prefix}••••{suffix}")
}

/// Scrub secret values (plus URL-encoded & Base64-encoded forms for tokens >= 6 bytes) from any text
/// returned to the LLM, persisted in chat history, or written to spill logs.
pub fn redact_secrets_in_text(input: &str, secrets: &[(String, String)]) -> String {
    if input.is_empty() || secrets.is_empty() {
        return input.to_owned();
    }
    let mut sorted: Vec<(&str, &str)> = secrets
        .iter()
        .filter(|(_, s)| s.len() >= 4)
        .map(|(id, s)| (id.as_str(), s.as_str()))
        .collect();
    // Replace longest secrets first to avoid partial prefix redaction leaving a tail behind.
    sorted.sort_by(|a, b| b.1.len().cmp(&a.1.len()));

    let mut out = input.to_owned();
    for (cred_id, secret) in sorted {
        let marker = format!("[REDACTED:{cred_id}]");
        if out.contains(secret) {
            out = out.replace(secret, &marker);
        }
        if secret.len() >= 6 {
            let trimmed = secret.trim();
            if trimmed.len() >= 6 && trimmed != secret && out.contains(trimmed) {
                out = out.replace(trimmed, &marker);
            }
            let b64 = base64::engine::general_purpose::STANDARD.encode(secret.as_bytes());
            if b64.len() >= 8 && out.contains(&b64) {
                out = out.replace(&b64, &marker);
            }
            let url_enc = simple_percent_encode(secret);
            if url_enc != secret && out.contains(&url_enc) {
                out = out.replace(&url_enc, &marker);
            }
        }
    }
    out
}

/// Check if a target URL host (e.g. `api.github.com`) matches an allowlist entry
/// (supports exact match `api.github.com`, wildcard `*.github.com`, or global `*`).
pub fn host_matches_allowlist(target_host: &str, allowed_hosts: &[String]) -> bool {
    let target = target_host.trim().to_ascii_lowercase();
    if target.is_empty() {
        return false;
    }
    for entry in allowed_hosts {
        let pat = entry.trim().to_ascii_lowercase();
        if pat.is_empty() {
            continue;
        }
        if pat == "*" || pat == target {
            return true;
        }
        if let Some(suffix) = pat.strip_prefix("*.") {
            if target == suffix || target.ends_with(&format!(".{suffix}")) {
                return true;
            }
        }
    }
    false
}

pub fn extract_url_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = reqwest::Url::parse(trimmed) {
        return parsed.host_str().map(|h| h.to_ascii_lowercase());
    }
    if !trimmed.contains("://") {
        if let Ok(parsed) = reqwest::Url::parse(&format!("https://{trimmed}")) {
            return parsed.host_str().map(|h| h.to_ascii_lowercase());
        }
    }
    None
}

fn normalize_host_list(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for raw in items {
        let cleaned = raw.trim().to_ascii_lowercase();
        let host = if cleaned.contains("://") {
            extract_url_host(&cleaned).unwrap_or(cleaned)
        } else {
            cleaned
                .split('/')
                .next()
                .unwrap_or("")
                .split(':')
                .next()
                .unwrap_or("")
                .to_owned()
        };
        if !host.is_empty() && !out.contains(&host) {
            out.push(host);
        }
    }
    out
}

fn normalize_string_list(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        let s = item.trim().to_owned();
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

fn sanitize_env_ident(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "CRED".to_owned()
    } else {
        out
    }
}

fn is_valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn simple_percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            other => {
                use std::fmt::Write;
                let _ = write!(&mut out, "%{other:02X}");
            }
        }
    }
    out
}

fn truncate_str(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use tempfile::tempdir;

    #[test]
    fn encrypted_vault_roundtrips_merges_and_masks_secrets() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("astmora.db");
        let store = CredentialStore::open(dir.path(), &db_path).unwrap();

        assert!(dir.path().join(".vault.key").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(".vault.key"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let created = store
            .upsert(UpsertCredentialRequest {
                id: "github-main".into(),
                name: Some("GitHub Main PAT".into()),
                kind: Some(CredentialKind::BearerToken),
                system: Some("github".into()),
                base_url: Some("https://api.github.com".into()),
                tags: Some(vec!["git".into(), "ci".into()]),
                secrets: Some(BTreeMap::from([(
                    "token".into(),
                    "ghp_superSecretToken9988".into(),
                )])),
                env_mapping: Some(BTreeMap::from([("token".into(), "GITHUB_TOKEN".into())])),
                ..Default::default()
            })
            .unwrap();

        assert_eq!(created.id, "github-main");
        assert_eq!(created.field_keys, vec!["token"]);
        assert_eq!(
            created.secret_previews.get("token").map(String::as_str),
            Some("ghp_••••9988")
        );

        // Verify raw SQLite ciphertext does NOT contain plaintext secret.
        {
            let conn = store.db.lock().unwrap();
            let blob: Vec<u8> = conn
                .query_row(
                    "SELECT secrets_ciphertext FROM credentials WHERE id = 'github-main'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let as_lossy = String::from_utf8_lossy(&blob);
            assert!(!as_lossy.contains("ghp_superSecretToken9988"));
        }

        // Reopen store from disk using persisted `.vault.key` and verify decryption + merge update.
        let store2 = CredentialStore::open(dir.path(), &db_path).unwrap();
        let updated = store2
            .upsert(UpsertCredentialRequest {
                id: "github-main".into(),
                description: Some("Updated description".into()),
                secrets: Some(BTreeMap::from([("token".into(), "".into())])),
                merge_secrets: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(updated.description, "Updated description");

        let resolved = store2.resolve_unscoped("github-main").unwrap();
        assert_eq!(resolved.primary_secret(), Some("ghp_superSecretToken9988"));

        // Verify AAD prevents ciphertext transplantation to another ID.
        let (ct, nonce) = store2.key.encrypt("cred-a", resolved.secrets()).unwrap();
        assert!(store2.key.decrypt("cred-b", &ct, &nonce).is_err());
    }

    #[test]
    fn scope_expiry_redaction_and_ssh_temp_key_work() {
        let store = CredentialStore::open_in_memory().unwrap();
        let mut specialist = AgentConfig::default_hub();
        specialist.id = "ops-bot".into();
        specialist.is_hub = false;
        specialist.owned_projects = vec!["projects/infra".into()];

        let mut other = specialist.clone();
        other.id = "writer-bot".into();
        other.owned_projects = vec!["projects/docs".into()];

        store
            .upsert(UpsertCredentialRequest {
                id: "infra-ssh".into(),
                kind: Some(CredentialKind::SshKey),
                system: Some("linux-prod".into()),
                scope: Some(CredentialScope::Domain("projects/infra".into())),
                public_fields: Some(BTreeMap::from([
                    ("host".into(), "10.0.0.5".into()),
                    ("username".into(), "deploy".into()),
                ])),
                secrets: Some(BTreeMap::from([(
                    "private_key".into(),
                    "-----BEGIN OPENSSH PRIVATE KEY-----\nSECRETKEYDATA123456\n-----END OPENSSH PRIVATE KEY-----".into(),
                )])),
                ..Default::default()
            })
            .unwrap();

        assert!(store
            .resolve_for_agent("infra-ssh", &specialist, true)
            .is_ok());
        assert!(store.resolve_for_agent("infra-ssh", &other, true).is_err());
        assert!(store
            .resolve_for_agent("infra-ssh", &AgentConfig::default_hub(), true)
            .is_ok());

        // SSH temp file creation and RAII deletion on drop
        let resolved = store
            .resolve_for_agent("infra-ssh", &specialist, true)
            .unwrap();
        let key_path;
        {
            let mut temp_files = Vec::new();
            let env = resolved.build_process_env(true, &mut temp_files).unwrap();
            let p = env.get("SSH_KEY_FILE").unwrap().clone();
            key_path = PathBuf::from(&p);
            assert!(key_path.exists());
            assert_eq!(
                env.get("ASTMORA_CRED_INFRA_SSH_HOST").map(String::as_str),
                Some("10.0.0.5")
            );
        }
        assert!(
            !key_path.exists(),
            "temp SSH key file must be wiped on drop"
        );

        // Expired credential rejected when enforce_active=true
        store
            .upsert(UpsertCredentialRequest {
                id: "expired-tok".into(),
                kind: Some(CredentialKind::BearerToken),
                secrets: Some(BTreeMap::from([(
                    "token".into(),
                    "tok_expired_1234".into(),
                )])),
                expires_at: Some(Some(Utc::now() - Duration::hours(1))),
                ..Default::default()
            })
            .unwrap();
        assert!(store
            .resolve_for_agent("expired-tok", &specialist, true)
            .is_err());

        // Redaction catches raw, base64, and URL-encoded secrets
        let secret = "sk-live/abc+12345";
        let b64 = base64::engine::general_purpose::STANDARD.encode(secret.as_bytes());
        let text = format!("raw={secret} b64={b64} url=sk-live%2Fabc%2B12345");
        let scrubbed = redact_secrets_in_text(&text, &[("stripe".into(), secret.into())]);
        assert!(!scrubbed.contains(secret));
        assert!(!scrubbed.contains(&b64));
        assert!(!scrubbed.contains("sk-live%2Fabc%2B12345"));
        assert!(scrubbed.contains("[REDACTED:stripe]"));

        // Host allowlist matching
        let hosts = vec!["api.github.com".into(), "*.internal.corp".into()];
        assert!(host_matches_allowlist("api.github.com", &hosts));
        assert!(host_matches_allowlist("db.internal.corp", &hosts));
        assert!(!host_matches_allowlist("evil-github.com", &hosts));
    }

    #[test]
    fn plugin_credentials_require_explicit_agent_plugin_mount() {
        let store = CredentialStore::open_in_memory().unwrap();
        store
            .upsert(UpsertCredentialRequest {
                id: "plugin-demo".into(),
                kind: Some(CredentialKind::Custom),
                system: Some("plugin:demo".into()),
                scope: Some(CredentialScope::Global),
                secrets: Some(BTreeMap::from([(
                    "access_token".into(),
                    "tok_plugin_demo_999".into(),
                )])),
                ..Default::default()
            })
            .unwrap();

        let unmounted = AgentConfig::default_hub();
        assert!(!unmounted.has_plugin("demo"));
        let list_unmounted = store
            .list_for_agent(&unmounted, &CredentialFilter::default())
            .unwrap();
        assert!(
            !list_unmounted.iter().any(|c| c.id == "plugin-demo"),
            "plugin credential must be hidden from unmounted agent list"
        );
        assert!(
            store
                .resolve_for_agent("plugin-demo", &unmounted, true)
                .is_err(),
            "plugin credential must be rejected for unmounted agent even with Global scope"
        );

        let mut mounted = unmounted.clone();
        mounted.plugins = vec!["demo".into()];
        let list_mounted = store
            .list_for_agent(&mounted, &CredentialFilter::default())
            .unwrap();
        assert!(list_mounted.iter().any(|c| c.id == "plugin-demo"));
        let resolved = store
            .resolve_for_agent("plugin-demo", &mounted, true)
            .unwrap();
        assert_eq!(resolved.field("access_token"), Some("tok_plugin_demo_999"));
    }

    #[test]
    fn bidirectional_vault_sync_reencrypts_and_propagates_tombstones() {
        let host_a = CredentialStore::open_in_memory().unwrap();
        let client_b = CredentialStore::open_in_memory().unwrap();

        host_a
            .upsert(UpsertCredentialRequest {
                id: "es-xmy-es".into(),
                name: Some("xmy-es".into()),
                kind: Some(CredentialKind::BasicAuth),
                system: Some("elasticsearch".into()),
                base_url: Some("http://es.example.com:9200".into()),
                public_fields: Some(BTreeMap::from([("username".into(), "n-test-78s".into())])),
                secrets: Some(BTreeMap::from([("password".into(), "es-secret-1".into())])),
                ..Default::default()
            })
            .unwrap();

        // Sync A -> B (different local Vault master keys!)
        let exported_a = host_a.export_sync_records(None).unwrap();
        let merged_on_b = client_b.merge_sync_records(&exported_a).unwrap();
        assert_eq!(merged_on_b.applied, 1);
        let b_resolved = client_b.resolve_raw("es-xmy-es").unwrap().unwrap();
        assert_eq!(b_resolved.secrets.get("password").map(String::as_str), Some("es-secret-1"));

        // Edit on B, sync B -> A
        std::thread::sleep(std::time::Duration::from_millis(5));
        client_b
            .upsert(UpsertCredentialRequest {
                id: "es-xmy-es".into(),
                secrets: Some(BTreeMap::from([("password".into(), "es-secret-2".into())])),
                ..Default::default()
            })
            .unwrap();
        let exported_b = client_b.export_sync_records(None).unwrap();
        let merged_on_a = host_a.merge_sync_records(&exported_b).unwrap();
        assert_eq!(merged_on_a.applied, 1);
        let a_resolved = host_a.resolve_raw("es-xmy-es").unwrap().unwrap();
        assert_eq!(a_resolved.secrets.get("password").map(String::as_str), Some("es-secret-2"));

        // Delete on A -> tombstone propagates to B
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(host_a.delete("es-xmy-es").unwrap());
        let exported_a_del = host_a.export_sync_records(None).unwrap();
        let merged_del_b = client_b.merge_sync_records(&exported_a_del).unwrap();
        assert_eq!(merged_del_b.deleted, 1);
        assert!(client_b.get_view("es-xmy-es").unwrap().is_none());
    }
}
