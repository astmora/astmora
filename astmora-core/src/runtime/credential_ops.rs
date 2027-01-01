use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use base64::Engine as _;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

use crate::domain::{
    host_matches_allowlist, redact_secrets_in_text, AgentConfig, CredentialAuthPlacement,
    CredentialAuthSpec, CredentialFilter, CredentialKind, CredentialScope, CredentialStore,
    DomainError, HotSession, ResolvedCredential, TempSecretFile, UpsertCredentialRequest,
};

use super::{
    engine::Runtime,
    events::RuntimeEvent,
    meta_tools::{opt_string_vec, str_arg},
    tools::ToolExecutionOutput,
};

const DEFAULT_HTTP_TIMEOUT_SECS: u64 = 30;
const MAX_HTTP_TIMEOUT_SECS: u64 = 180;
const MAX_HTTP_RESPONSE_BYTES: usize = 24 * 1024;

/// Declarative input field specification shown in the interactive credential-fill popup modal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialFieldSpec {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub multiline: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_var: Option<String>,
}

/// Pending interactive request prompting the user to fill in (or select) an external credential.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialPromptRequest {
    pub id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub session_id: String,
    pub credential_id: String,
    pub name: String,
    pub kind: CredentialKind,
    #[serde(default)]
    pub system: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    pub scope: CredentialScope,
    pub reason: String,
    pub fields: Vec<CredentialFieldSpec>,
    #[serde(default)]
    pub env_mapping: BTreeMap<String, String>,
    #[serde(default = "default_true")]
    pub allow_choose_existing: bool,
    pub created_at: DateTime<Utc>,
}

fn default_true() -> bool {
    true
}

/// Resolution outcome delivered when the user submits or cancels a credential fill popup.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CredentialPromptResolution {
    Submitted {
        credential_id: String,
        created: bool,
    },
    Cancelled {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

struct PendingCredentialPrompt {
    request: CredentialPromptRequest,
    responder: oneshot::Sender<CredentialPromptResolution>,
}

/// UI-agnostic async broker for interactive missing-credential popups (Web / Desktop / Mobile / CLI).
/// Mirrors `ApprovalBroker`: pauses the tool call until the user fills in & encrypts the credential
/// directly into the Vault (zero plaintext ever enters chat history or LLM context!).
#[derive(Clone, Default)]
pub struct CredentialPromptBroker {
    pending: Arc<Mutex<HashMap<String, PendingCredentialPrompt>>>,
}

impl CredentialPromptBroker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn list_pending(&self) -> Vec<CredentialPromptRequest> {
        let guard = self
            .pending
            .lock()
            .expect("credential prompt broker poisoned");
        let mut out: Vec<_> = guard.values().map(|p| p.request.clone()).collect();
        out.sort_by_key(|r| r.created_at);
        out
    }

    pub fn get_pending(&self, request_id: &str) -> Option<CredentialPromptRequest> {
        let guard = self
            .pending
            .lock()
            .expect("credential prompt broker poisoned");
        guard.get(request_id).map(|p| p.request.clone())
    }

    pub fn create_request(
        &self,
        mut req: CredentialPromptRequest,
    ) -> (
        CredentialPromptRequest,
        oneshot::Receiver<CredentialPromptResolution>,
    ) {
        if req.id.trim().is_empty() {
            req.id = format!("creq-{}", &Uuid::new_v4().simple().to_string()[..8]);
        }
        let id = req.id.clone();
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .expect("credential prompt broker poisoned")
            .insert(
                id,
                PendingCredentialPrompt {
                    request: req.clone(),
                    responder: tx,
                },
            );
        (req, rx)
    }

    pub fn resolve(
        &self,
        request_id: &str,
        resolution: CredentialPromptResolution,
    ) -> Option<CredentialPromptRequest> {
        let entry = {
            let mut guard = self
                .pending
                .lock()
                .expect("credential prompt broker poisoned");
            guard.remove(request_id)
        }?;
        let req = entry.request.clone();
        let _ = entry.responder.send(resolution);
        Some(req)
    }

    pub async fn wait_resolution(
        &self,
        request_id: &str,
        rx: oneshot::Receiver<CredentialPromptResolution>,
        cancel_rx: &mut watch::Receiver<bool>,
        timeout: Duration,
    ) -> Result<CredentialPromptResolution, String> {
        let wait_cancel = async {
            loop {
                if *cancel_rx.borrow() {
                    break;
                }
                if cancel_rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        };

        let result = tokio::select! {
            biased;
            () = wait_cancel => Err("cancelled while waiting for user to fill credential".to_owned()),
            res = tokio::time::timeout(timeout, rx) => match res {
                Ok(Ok(resolution)) => Ok(resolution),
                Ok(Err(_)) => Err("credential prompt channel closed before submission".to_owned()),
                Err(_) => Err(format!("timed out after {}s waiting for user to fill credential", timeout.as_secs())),
            },
        };

        if result.is_err() {
            self.pending
                .lock()
                .expect("credential prompt broker poisoned")
                .remove(request_id);
        }
        result
    }
}

/// Build smart, ergonomic form fields for a given `system` / `CredentialKind`, pre-populated
/// with any known `public_fields` defaults (e.g. host/username extracted from user's prompt).
pub fn default_fields_for_system_and_kind(
    _system: &str,
    kind: CredentialKind,
    public_defaults: &BTreeMap<String, String>,
) -> (Vec<CredentialFieldSpec>, BTreeMap<String, String>) {
    default_fields_for_kind(kind, public_defaults)
}

/// Build smart, ergonomic form fields for a given `CredentialKind`, pre-populated with any known
/// `public_fields` defaults (e.g. host/username extracted from user's prompt).
pub fn default_fields_for_kind(
    kind: CredentialKind,
    public_defaults: &BTreeMap<String, String>,
) -> (Vec<CredentialFieldSpec>, BTreeMap<String, String>) {
    let mut env_mapping = BTreeMap::new();
    let mut fields = match kind {
        CredentialKind::SshKey => {
            env_mapping.insert("host".into(), "SSH_HOST".into());
            env_mapping.insert("port".into(), "SSH_PORT".into());
            env_mapping.insert("username".into(), "SSH_USER".into());
            env_mapping.insert("private_key".into(), "SSH_KEY_FILE".into());
            env_mapping.insert("password".into(), "SSHPASS".into());
            vec![
                CredentialFieldSpec {
                    key: "host".into(),
                    label: "服务器地址 / IP".into(),
                    secret: false,
                    required: true,
                    multiline: false,
                    default_value: None,
                    placeholder: Some("例如 10.0.0.5 或 prod.example.com".into()),
                    env_var: Some("SSH_HOST".into()),
                },
                CredentialFieldSpec {
                    key: "port".into(),
                    label: "SSH 端口".into(),
                    secret: false,
                    required: false,
                    multiline: false,
                    default_value: Some("22".into()),
                    placeholder: Some("22".into()),
                    env_var: Some("SSH_PORT".into()),
                },
                CredentialFieldSpec {
                    key: "username".into(),
                    label: "登录用户名".into(),
                    secret: false,
                    required: true,
                    multiline: false,
                    default_value: Some("root".into()),
                    placeholder: Some("root / ubuntu / deploy".into()),
                    env_var: Some("SSH_USER".into()),
                },
                CredentialFieldSpec {
                    key: "private_key".into(),
                    label: "SSH 私钥 (PEM / OpenSSH)".into(),
                    secret: true,
                    required: false,
                    multiline: true,
                    default_value: None,
                    placeholder: Some("-----BEGIN OPENSSH PRIVATE KEY-----".into()),
                    env_var: Some("SSH_KEY_FILE".into()),
                },
                CredentialFieldSpec {
                    key: "passphrase".into(),
                    label: "私钥口令（如无留空）".into(),
                    secret: true,
                    required: false,
                    multiline: false,
                    default_value: None,
                    placeholder: Some("私钥加密口令（可选）".into()),
                    env_var: None,
                },
                CredentialFieldSpec {
                    key: "password".into(),
                    label: "登录密码（若使用密码认证）".into(),
                    secret: true,
                    required: false,
                    multiline: false,
                    default_value: None,
                    placeholder: Some("与私钥二选一填写".into()),
                    env_var: Some("SSHPASS".into()),
                },
            ]
        }
        CredentialKind::Database => {
            env_mapping.insert("dsn".into(), "DATABASE_URL".into());
            vec![
                CredentialFieldSpec {
                    key: "dsn".into(),
                    label: "连接串 (DSN / URL)".into(),
                    secret: true,
                    required: false,
                    multiline: false,
                    default_value: None,
                    placeholder: Some("postgres://user:pass@host:5432/dbname".into()),
                    env_var: Some("DATABASE_URL".into()),
                },
                CredentialFieldSpec {
                    key: "host".into(),
                    label: "主机地址".into(),
                    secret: false,
                    required: false,
                    multiline: false,
                    default_value: None,
                    placeholder: Some("127.0.0.1".into()),
                    env_var: None,
                },
                CredentialFieldSpec {
                    key: "port".into(),
                    label: "端口".into(),
                    secret: false,
                    required: false,
                    multiline: false,
                    default_value: None,
                    placeholder: Some("5432 / 3306 / 6379".into()),
                    env_var: None,
                },
                CredentialFieldSpec {
                    key: "database".into(),
                    label: "数据库名".into(),
                    secret: false,
                    required: false,
                    multiline: false,
                    default_value: None,
                    placeholder: Some("app_db".into()),
                    env_var: None,
                },
                CredentialFieldSpec {
                    key: "username".into(),
                    label: "用户名".into(),
                    secret: false,
                    required: false,
                    multiline: false,
                    default_value: None,
                    placeholder: Some("postgres / root".into()),
                    env_var: None,
                },
                CredentialFieldSpec {
                    key: "password".into(),
                    label: "密码".into(),
                    secret: true,
                    required: false,
                    multiline: false,
                    default_value: None,
                    placeholder: Some("输入数据库密码".into()),
                    env_var: None,
                },
            ]
        }
        CredentialKind::BearerToken => vec![CredentialFieldSpec {
            key: "token".into(),
            label: "Access Token / PAT".into(),
            secret: true,
            required: true,
            multiline: false,
            default_value: None,
            placeholder: Some("粘贴 Bearer Token 或 Personal Access Token".into()),
            env_var: None,
        }],
        CredentialKind::ApiKey => vec![CredentialFieldSpec {
            key: "api_key".into(),
            label: "API Key".into(),
            secret: true,
            required: true,
            multiline: false,
            default_value: None,
            placeholder: Some("粘贴 API Key".into()),
            env_var: None,
        }],
        CredentialKind::BasicAuth => vec![
            CredentialFieldSpec {
                key: "username".into(),
                label: "用户名 / 邮箱".into(),
                secret: false,
                required: true,
                multiline: false,
                default_value: None,
                placeholder: Some("admin / user@example.com".into()),
                env_var: None,
            },
            CredentialFieldSpec {
                key: "password".into(),
                label: "登录密码".into(),
                secret: true,
                required: true,
                multiline: false,
                default_value: None,
                placeholder: Some("输入密码".into()),
                env_var: None,
            },
        ],
        CredentialKind::Oauth2 => vec![
            CredentialFieldSpec {
                key: "client_id".into(),
                label: "App ID / Client ID".into(),
                secret: false,
                required: false,
                multiline: false,
                default_value: None,
                placeholder: Some("应用 ID".into()),
                env_var: None,
            },
            CredentialFieldSpec {
                key: "client_secret".into(),
                label: "App Secret / Client Secret".into(),
                secret: true,
                required: false,
                multiline: false,
                default_value: None,
                placeholder: Some("应用密钥".into()),
                env_var: None,
            },
            CredentialFieldSpec {
                key: "access_token".into(),
                label: "Access Token（可选）".into(),
                secret: true,
                required: false,
                multiline: false,
                default_value: None,
                placeholder: Some("已有令牌可直接填写".into()),
                env_var: None,
            },
        ],
        CredentialKind::Cookie => vec![CredentialFieldSpec {
            key: "cookie".into(),
            label: "Cookie 字符串".into(),
            secret: true,
            required: true,
            multiline: true,
            default_value: None,
            placeholder: Some("sessionid=...; csrftoken=...".into()),
            env_var: None,
        }],
        CredentialKind::Custom => vec![CredentialFieldSpec {
            key: "token".into(),
            label: "密钥 / Token".into(),
            secret: true,
            required: true,
            multiline: false,
            default_value: None,
            placeholder: Some("输入外部系统密钥".into()),
            env_var: None,
        }],
    };

    // Pre-fill defaults from caller-supplied `public_fields` (e.g. host="10.0.0.5", username="ubuntu").
    for f in &mut fields {
        if let Some(val) = public_defaults.get(&f.key).filter(|v| !v.trim().is_empty()) {
            f.default_value = Some(val.trim().to_owned());
        }
    }
    for (k, v) in public_defaults {
        if !v.trim().is_empty() && !fields.iter().any(|f| f.key == *k) {
            fields.push(CredentialFieldSpec {
                key: k.clone(),
                label: k.clone(),
                secret: false,
                required: false,
                multiline: false,
                default_value: Some(v.trim().to_owned()),
                placeholder: None,
                env_var: None,
            });
        }
    }
    (fields, env_mapping)
}

fn infer_missing_credential_kind_and_system(
    cred_id: &str,
    context_hint: &str,
) -> (CredentialKind, String) {
    let combined = format!(
        "{} {}",
        cred_id.to_ascii_lowercase(),
        context_hint.to_ascii_lowercase()
    );
    if combined.contains("ssh")
        || combined.contains("scp")
        || combined.contains("rsync")
        || combined.contains("bastion")
    {
        return (CredentialKind::SshKey, "linux-ssh".to_owned());
    }
    if combined.contains("postgres") || combined.contains("psql") {
        return (CredentialKind::Database, "postgres".to_owned());
    }
    if combined.contains("mysql") || combined.contains("mariadb") {
        return (CredentialKind::Database, "mysql".to_owned());
    }
    if combined.contains("redis") {
        return (CredentialKind::Database, "redis".to_owned());
    }
    if combined.contains("mongo")
        || combined.contains("database")
        || combined.contains("-db")
        || combined.contains("_db")
    {
        return (CredentialKind::Database, "database".to_owned());
    }
    if combined.contains("github") || combined.contains("gh ") {
        return (CredentialKind::BearerToken, "github".to_owned());
    }
    if combined.contains("gitlab") {
        return (CredentialKind::BearerToken, "gitlab".to_owned());
    }
    if combined.contains("feishu") || combined.contains("lark") {
        return (CredentialKind::Oauth2, "feishu".to_owned());
    }
    if combined.contains("cookie") || combined.contains("session") {
        return (CredentialKind::Cookie, "web-session".to_owned());
    }
    if combined.contains("login")
        || combined.contains("portal")
        || combined.contains("basic")
        || combined.contains("admin")
    {
        return (CredentialKind::BasicAuth, "web-portal".to_owned());
    }
    if combined.contains("api_key") || combined.contains("apikey") {
        return (CredentialKind::ApiKey, "external-api".to_owned());
    }
    (CredentialKind::BearerToken, "external".to_owned())
}

/// Resolved credential payload prepared for injecting into a single child process (`bash` or `pty`).
pub struct PreparedProcessCredentials {
    pub env: BTreeMap<String, String>,
    pub redactions: Vec<(String, String)>,
    pub temp_files: Vec<TempSecretFile>,
    pub credential_ids: Vec<String>,
}

/// Extract credential IDs referenced by a built-in kernel tool call (`credential`, `bash`, `pty`).
/// Upper-layer `ToolProvider` tools declare their own referenced credential IDs via
/// `ToolProvider::referenced_credential_ids`.
pub fn extract_referenced_credential_ids(tool_name: &str, args: &Value) -> Vec<String> {
    let mut ids = Vec::new();
    match tool_name {
        "credential" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if matches!(
                action.as_str(),
                "http_request" | "request" | "call" | "http" | "delete" | "remove"
            ) {
                if let Some(id) = args
                    .get("id")
                    .or_else(|| args.get("credential_id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    ids.push(id.to_owned());
                }
            }
        }
        "bash" | "pty" => {
            if let Some(arr) = args.get("credentials").and_then(Value::as_array) {
                for item in arr {
                    if let Some(id) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        if !ids.iter().any(|x| x == id) {
                            ids.push(id.to_owned());
                        }
                    }
                }
            } else if let Some(single) = args
                .get("credential_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                ids.push(single.to_owned());
            }
        }
        _ => {}
    }
    ids
}

/// Render a compact, deterministic, KV-cache-safe directory of saved external credentials
/// accessible to `agent`, plus interactive missing-credential prompt guidance.
/// Deliberately omits volatile stats (`use_count`, `last_used_at`) so the compiled system prompt
/// prefix stays byte-identical across turns.
const MAX_PROMPT_CREDENTIALS: usize = 8;
const MAX_PROMPT_CRED_DESC_CHARS: usize = 60;

fn credential_prompt_priority(c: &crate::domain::CredentialView, agent: &AgentConfig) -> u8 {
    match &c.scope {
        CredentialScope::Agent(id) if id == &agent.id => return 0,
        CredentialScope::Domain(dom)
            if agent
                .owned_projects
                .iter()
                .any(|p| p.trim_start_matches("projects/").eq_ignore_ascii_case(dom)) =>
        {
            return 0;
        }
        _ => {}
    }
    if !agent.owned_projects.is_empty() {
        let hay = format!(
            "{} {} {} {}",
            c.id,
            c.name,
            c.system,
            c.tags.join(" ")
        )
        .to_ascii_lowercase();
        if agent.owned_projects.iter().any(|p| {
            let slug = p.trim_start_matches("projects/").to_ascii_lowercase();
            slug.len() >= 2 && hay.contains(&slug)
        }) {
            return 1;
        }
    }
    if c.kind != CredentialKind::SshKey && c.use_count > 0 {
        return 2;
    }
    if c.kind != CredentialKind::SshKey {
        return 3;
    }
    4
}

pub fn render_credentials_prompt_section(store: &CredentialStore, agent: &AgentConfig) -> String {
    let filter = CredentialFilter {
        include_disabled: false,
        ..Default::default()
    };
    let mut active: Vec<_> = store
        .list_for_agent(agent, &filter)
        .unwrap_or_default()
        .into_iter()
        .filter(|c| !c.is_expired)
        .filter(|c| {
            if let Some(plugin_id) =
                c.id.strip_prefix("plugin-")
                    .or_else(|| c.system.strip_prefix("plugin:"))
            {
                return agent.has_plugin(plugin_id);
            }
            true
        })
        .collect();

    let total_active = active.len();
    let overflowed = total_active > MAX_PROMPT_CREDENTIALS;
    if overflowed {
        active.sort_by(|a, b| {
            credential_prompt_priority(a, agent)
                .cmp(&credential_prompt_priority(b, agent))
                .then_with(|| b.use_count.cmp(&a.use_count))
                .then_with(|| a.id.cmp(&b.id))
        });
    }

    let shown = &active[..total_active.min(MAX_PROMPT_CREDENTIALS)];
    let mut lines = Vec::with_capacity(shown.len() + 5);
    lines.push("## Saved External Credentials (`credential` tool)".to_owned());
    if shown.is_empty() {
        lines.push("- (no external credentials saved yet)".to_owned());
    } else {
        for c in shown {
            let mut meta = vec![c.kind.as_str().to_owned()];
            if !c.system.is_empty() {
                meta.push(c.system.clone());
            }
            if !c.base_url.is_empty() {
                meta.push(c.base_url.clone());
            }
            let mut extras = Vec::new();
            if !overflowed && !c.field_keys.is_empty() {
                extras.push(format!("fields:[{}]", c.field_keys.join(",")));
            }
            if !c.env_mapping.is_empty() {
                let env_names: Vec<&str> = c.env_mapping.values().map(String::as_str).collect();
                extras.push(format!("env:[{}]", env_names.join(",")));
            }
            if c.require_approval {
                extras.push("approval_required".to_owned());
            }
            let extra_str = if extras.is_empty() {
                String::new()
            } else {
                format!(" · {}", extras.join(" · "))
            };
            let desc = if c.description.is_empty() {
                String::new()
            } else {
                let mut d: String = c
                    .description
                    .chars()
                    .take(MAX_PROMPT_CRED_DESC_CHARS)
                    .collect();
                if c.description.chars().count() > MAX_PROMPT_CRED_DESC_CHARS {
                    d.push('…');
                }
                format!(" — {d}")
            };
            lines.push(format!(
                "- `{}` ({}){}{}",
                c.id,
                meta.join(" · "),
                extra_str,
                desc
            ));
        }
        if overflowed {
            lines.push(format!(
                "- (+{} more saved credentials in vault; call `credential(action=\"list\", kind=...)` on demand)",
                total_active - shown.len()
            ));
        }
    }
    lines.push(
        "- Missing credential? NEVER ask for plaintext secrets in chat — call `credential(action=\"request_input\", id, kind, reason)` for an encrypted popup."
            .to_owned(),
    );
    lines.push(
        "- Usage: `credential(action=\"http_request\", id, ...)`, `bash/pty(..., credentials=[\"<id>\"])`, or `browser_control(action=\"fill_credential\", credential_id)`."
            .to_owned(),
    );
    lines.join("\n")
}

impl Runtime {
    pub fn list_pending_credential_requests(&self) -> Vec<CredentialPromptRequest> {
        self.credential_prompts.list_pending()
    }

    pub fn get_pending_credential_request(
        &self,
        request_id: &str,
    ) -> Option<CredentialPromptRequest> {
        self.credential_prompts.get_pending(request_id)
    }

    /// Resolve a pending interactive credential prompt by either saving a new/updated credential
    /// directly into the encrypted vault OR binding an already-saved credential ID.
    pub fn submit_credential_request(
        &self,
        request_id: &str,
        use_existing_id: Option<&str>,
        upsert_req: Option<UpsertCredentialRequest>,
    ) -> Result<(CredentialPromptRequest, crate::domain::CredentialView), DomainError> {
        let Some(pending) = self.credential_prompts.get_pending(request_id) else {
            return Err(DomainError::InvalidInput(format!(
                "pending credential request '{request_id}' not found or already resolved"
            )));
        };

        let (view, created) = if let Some(existing_id) =
            use_existing_id.map(str::trim).filter(|s| !s.is_empty())
        {
            let v = self
                .credentials
                .get_view(existing_id)?
                .ok_or_else(|| DomainError::CredentialNotFound(existing_id.to_owned()))?;
            let _ = self.credentials.record_usage(
                &v.id,
                "user",
                &pending.session_id,
                "prompt_select",
                &pending.agent_id,
                true,
                &format!("selected existing credential for request {}", pending.id),
                false,
            );
            (v, false)
        } else {
            let mut req = upsert_req.ok_or_else(|| {
                DomainError::InvalidInput(
                    "submit_credential_request requires either `use_existing_id` or credential payload"
                        .to_owned(),
                )
            })?;
            if req.id.trim().is_empty() {
                req.id = pending.credential_id.clone();
            }
            if req.kind.is_none() {
                req.kind = Some(pending.kind);
            }
            if req
                .system
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
                && !pending.system.is_empty()
            {
                req.system = Some(pending.system.clone());
            }
            if req.scope.is_none() {
                req.scope = Some(pending.scope.clone());
            }
            if req
                .created_by
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
            {
                req.created_by = Some("user".to_owned());
            }
            let v = self.credentials.upsert(req)?;
            let _ = self.credentials.record_usage(
                &v.id,
                "user",
                &pending.session_id,
                "prompt_save",
                &pending.agent_id,
                true,
                &format!(
                    "filled via interactive popup for request {} ({} secret fields)",
                    pending.id,
                    v.field_keys.len()
                ),
                false,
            );
            (v, true)
        };

        let Some(resolved_req) = self.credential_prompts.resolve(
            request_id,
            CredentialPromptResolution::Submitted {
                credential_id: view.id.clone(),
                created,
            },
        ) else {
            return Err(DomainError::InvalidInput(format!(
                "pending credential request '{request_id}' was already resolved"
            )));
        };

        Ok((resolved_req, view))
    }

    pub fn cancel_credential_request(
        &self,
        request_id: &str,
        reason: Option<String>,
    ) -> Result<CredentialPromptRequest, DomainError> {
        let cleaned = reason
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let Some(resolved_req) = self.credential_prompts.resolve(
            request_id,
            CredentialPromptResolution::Cancelled { reason: cleaned },
        ) else {
            return Err(DomainError::InvalidInput(format!(
                "pending credential request '{request_id}' not found or already resolved"
            )));
        };
        Ok(resolved_req)
    }

    /// Pause execution and pop up an interactive encrypted credential fill-in modal for the user.
    /// Returns the saved (or user-selected existing) `credential_id` on success.
    pub(super) async fn request_credential_interactively(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        prompt_spec: CredentialPromptRequest,
        events: &Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> Result<String, String> {
        let policy = self.security_policy();
        if !policy.allow_interactive_approvals {
            return Err(format!(
                "credential '{}' ({}) is not configured and interactive popups are disabled in headless mode; save it via `astmora-core cred set {} ...` or the Web UI /credentials page",
                prompt_spec.credential_id, prompt_spec.kind, prompt_spec.credential_id
            ));
        }

        let (req, rx) = self.credential_prompts.create_request(prompt_spec);
        let _ = self.archive.record_event(
            &agent.id,
            &session.id,
            "credential_prompt_requested",
            &json!({
                "request_id": req.id,
                "credential_id": req.credential_id,
                "kind": req.kind,
                "system": req.system,
                "reason": req.reason,
            }),
        );
        self.publish_event(
            &agent.id,
            events,
            RuntimeEvent::CredentialRequired {
                session_id: session.id.clone(),
                request_id: req.id.clone(),
                credential_id: req.credential_id.clone(),
                name: req.name.clone(),
                kind: req.kind.as_str().to_owned(),
                system: req.system.clone(),
                reason: req.reason.clone(),
            },
        );

        let timeout = Duration::from_secs(policy.approval_timeout_secs.max(30));
        match self
            .credential_prompts
            .wait_resolution(&req.id, rx, cancel_rx, timeout)
            .await
        {
            Ok(CredentialPromptResolution::Submitted {
                credential_id,
                created,
            }) => {
                let _ = self.archive.record_event(
                    &agent.id,
                    &session.id,
                    "credential_prompt_resolved",
                    &json!({
                        "request_id": req.id,
                        "credential_id": credential_id,
                        "submitted": true,
                        "created": created,
                    }),
                );
                self.publish_event(
                    &agent.id,
                    events,
                    RuntimeEvent::CredentialResolved {
                        session_id: session.id.clone(),
                        request_id: req.id,
                        credential_id: credential_id.clone(),
                        submitted: true,
                        reason: None,
                    },
                );
                Ok(credential_id)
            }
            Ok(CredentialPromptResolution::Cancelled { reason }) => {
                let msg = reason.unwrap_or_else(|| "user cancelled credential input".to_owned());
                let _ = self.archive.record_event(
                    &agent.id,
                    &session.id,
                    "credential_prompt_resolved",
                    &json!({
                        "request_id": req.id,
                        "credential_id": req.credential_id,
                        "submitted": false,
                        "reason": msg,
                    }),
                );
                self.publish_event(
                    &agent.id,
                    events,
                    RuntimeEvent::CredentialResolved {
                        session_id: session.id.clone(),
                        request_id: req.id,
                        credential_id: req.credential_id.clone(),
                        submitted: false,
                        reason: Some(msg.clone()),
                    },
                );
                Err(format!(
                    "credential request '{}' was cancelled: {msg}",
                    req.credential_id
                ))
            }
            Err(err_msg) => {
                self.publish_event(
                    &agent.id,
                    events,
                    RuntimeEvent::CredentialResolved {
                        session_id: session.id.clone(),
                        request_id: req.id,
                        credential_id: req.credential_id.clone(),
                        submitted: false,
                        reason: Some(err_msg.clone()),
                    },
                );
                Err(err_msg)
            }
        }
    }

    /// Prepare process-isolated env vars, ephemeral key files, and output redaction pairs
    /// for a `bash` or `pty` call that declares `credentials: [...]`.
    /// When a requested credential does not exist yet and interactive popups are enabled,
    /// automatically pops up the encrypted credential form and seamlessly resumes!
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn prepare_process_credentials(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        args: &Value,
        action_label: &str,
        target_label: &str,
        events: &Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> Result<Option<PreparedProcessCredentials>, String> {
        let ids = extract_referenced_credential_ids("bash", args);
        if ids.is_empty() {
            return Ok(None);
        }
        let is_single = ids.len() == 1;
        let mut env = BTreeMap::new();
        let mut redactions = Vec::new();
        let mut temp_files = Vec::new();
        let mut effective_ids = Vec::with_capacity(ids.len());
        let actor = format!("agent:{}", agent.id);

        for id in &ids {
            let resolved = match self.credentials.resolve_for_agent(id, agent, true) {
                Ok(r) => r,
                Err(DomainError::CredentialNotFound(_))
                    if self.security_policy().allow_interactive_approvals =>
                {
                    let (kind, system) = infer_missing_credential_kind_and_system(id, target_label);
                    let empty_pub = BTreeMap::new();
                    let (fields, env_mapping) =
                        default_fields_for_system_and_kind(&system, kind, &empty_pub);
                    let prompt_req = CredentialPromptRequest {
                        id: String::new(),
                        agent_id: agent.id.clone(),
                        agent_name: agent.display_name().to_owned(),
                        session_id: session.id.clone(),
                        credential_id: id.clone(),
                        name: format!("配置凭证：{id}"),
                        kind,
                        system,
                        base_url: String::new(),
                        allowed_hosts: Vec::new(),
                        scope: CredentialScope::Global,
                        reason: format!(
                            "智能体准备执行 `{}`，需要凭证 `{id}` 但尚未配置，请填写后自动继续执行。",
                            truncate_utf8(target_label, 120)
                        ),
                        fields,
                        env_mapping,
                        allow_choose_existing: true,
                        created_at: Utc::now(),
                    };
                    let chosen_id = self
                        .request_credential_interactively(
                            agent, session, prompt_req, events, cancel_rx,
                        )
                        .await?;
                    self.credentials
                        .resolve_for_agent(&chosen_id, agent, true)
                        .map_err(|e| e.to_string())?
                }
                Err(err) => {
                    let _ = self.credentials.record_usage(
                        id,
                        &actor,
                        &session.id,
                        action_label,
                        target_label,
                        false,
                        &err.to_string(),
                        false,
                    );
                    return Err(err.to_string());
                }
            };
            let built = resolved
                .build_process_env(is_single, &mut temp_files)
                .map_err(|e| {
                    format!(
                        "failed preparing credential '{}' env: {e}",
                        resolved.view.id
                    )
                })?;
            env.extend(built);
            redactions.extend(resolved.redaction_pairs());
            effective_ids.push(resolved.view.id.clone());
            let _ = self.credentials.record_usage(
                &resolved.view.id,
                &actor,
                &session.id,
                action_label,
                target_label,
                true,
                "injected into child process environment",
                true,
            );
        }

        Ok(Some(PreparedProcessCredentials {
            env,
            redactions,
            temp_files,
            credential_ids: effective_ids,
        }))
    }

    /// Execute the built-in `credential` tool (`list` | `inspect` | `request_input` | `save` | `delete` | `http_request` | `audit`).
    pub(super) async fn exec_credential(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        args: &Value,
        events: &Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> ToolExecutionOutput {
        let action = str_arg(args, "action")
            .unwrap_or("list")
            .to_ascii_lowercase();
        let actor = format!("agent:{}", agent.id);

        match action.as_str() {
            "list" => {
                let kind = match str_arg(args, "kind") {
                    Some(raw) => match CredentialKind::parse(raw) {
                        Ok(k) => Some(k),
                        Err(e) => return ToolExecutionOutput::err(e.to_string()),
                    },
                    None => None,
                };
                let filter = CredentialFilter {
                    system: str_arg(args, "system").map(ToOwned::to_owned),
                    kind,
                    scope: str_arg(args, "scope").map(ToOwned::to_owned),
                    tag: str_arg(args, "tag").map(ToOwned::to_owned),
                    query: str_arg(args, "query")
                        .or_else(|| str_arg(args, "q"))
                        .map(ToOwned::to_owned),
                    include_disabled: args
                        .get("include_disabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                };
                match self.credentials.list_for_agent(agent, &filter) {
                    Ok(items) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "count": items.len(),
                        "credentials": items,
                    })),
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            "inspect" | "get" => {
                let Some(id) = str_arg(args, "id").or_else(|| str_arg(args, "credential_id")) else {
                    return ToolExecutionOutput::err("missing required parameter: id");
                };
                match self.credentials.resolve_for_agent(id, agent, false) {
                    Ok(resolved) => {
                        let v = &resolved.view;
                        let env_vars: Vec<String> = v.env_mapping.values().cloned().collect();
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "credential": v,
                            "usage_hints": build_usage_hints(v, env_vars),
                        }))
                    }
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            "request_input" | "prompt" | "ask" => {
                self.exec_credential_request_input(agent, session, args, events, cancel_rx)
                    .await
            }
            "save" | "set" | "upsert" | "create" | "update" => {
                let Some(id) = str_arg(args, "id").or_else(|| str_arg(args, "credential_id")) else {
                    return ToolExecutionOutput::err("missing required parameter: id");
                };

                // If credential already exists, verify this agent is authorized to modify it.
                if let Ok(Some(existing)) = self.credentials.get_view(id) {
                    if !existing.scope.is_accessible_by(agent) {
                        return ToolExecutionOutput::err(format!(
                            "agent '{}' cannot modify credential '{}' owned by scope '{}'",
                            agent.id,
                            existing.id,
                            existing.scope.as_key()
                        ));
                    }
                }

                let kind = match str_arg(args, "kind") {
                    Some(raw) => match CredentialKind::parse(raw) {
                        Ok(k) => Some(k),
                        Err(e) => return ToolExecutionOutput::err(e.to_string()),
                    },
                    None => None,
                };
                let scope = match str_arg(args, "scope") {
                    Some(raw) => match CredentialScope::parse(raw) {
                        Ok(s) => {
                            if !agent.is_hub && !s.is_accessible_by(agent) {
                                return ToolExecutionOutput::err(format!(
                                    "agent '{}' cannot assign scope '{}' outside its own authorization",
                                    agent.id,
                                    s.as_key()
                                ));
                            }
                            Some(s)
                        }
                        Err(e) => return ToolExecutionOutput::err(e.to_string()),
                    },
                    None => None,
                };

                let public_fields = opt_string_map(args, "public_fields");
                let secrets = opt_string_map(args, "secrets");
                let env_mapping = opt_string_map(args, "env_mapping");
                let auth_spec = match args.get("auth_spec") {
                    None | Some(Value::Null) => None,
                    Some(v) => match serde_json::from_value::<CredentialAuthSpec>(v.clone()) {
                        Ok(spec) => Some(spec),
                        Err(e) => {
                            return ToolExecutionOutput::err(format!("invalid auth_spec: {e}"))
                        }
                    },
                };
                let expires_at = match args.get("expires_at") {
                    None => None,
                    Some(Value::Null) => Some(None),
                    Some(Value::String(raw)) if raw.trim().is_empty() => Some(None),
                    Some(Value::String(raw)) => match DateTime::parse_from_rfc3339(raw.trim()) {
                        Ok(dt) => Some(Some(dt.with_timezone(&Utc))),
                        Err(e) => {
                            return ToolExecutionOutput::err(format!(
                                "invalid expires_at RFC3339 timestamp '{raw}': {e}"
                            ))
                        }
                    },
                    Some(_) => {
                        return ToolExecutionOutput::err(
                            "expires_at must be an RFC3339 string or null",
                        )
                    }
                };

                let req = UpsertCredentialRequest {
                    id: id.to_owned(),
                    name: str_arg(args, "name").map(ToOwned::to_owned),
                    kind,
                    system: str_arg(args, "system").map(ToOwned::to_owned),
                    base_url: str_arg(args, "base_url").map(ToOwned::to_owned),
                    allowed_hosts: opt_string_vec(args, "allowed_hosts"),
                    tags: opt_string_vec(args, "tags"),
                    description: str_arg(args, "description").map(ToOwned::to_owned),
                    scope,
                    public_fields,
                    secrets,
                    merge_secrets: args
                        .get("merge_secrets")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                    remove_secret_fields: opt_string_vec(args, "remove_secret_fields")
                        .unwrap_or_default(),
                    env_mapping,
                    auth_spec,
                    require_approval: args.get("require_approval").and_then(Value::as_bool),
                    enabled: args.get("enabled").and_then(Value::as_bool),
                    expires_at,
                    created_by: Some(actor.clone()),
                };

                match self.credentials.upsert(req) {
                    Ok(view) => {
                        let _ = self.credentials.record_usage(
                            &view.id,
                            &actor,
                            &session.id,
                            "save",
                            &view.system,
                            true,
                            &format!("saved {} secret field(s)", view.field_keys.len()),
                            false,
                        );
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "saved": true,
                            "credential": view,
                        }))
                    }
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            "delete" | "remove" => {
                let Some(id) = str_arg(args, "id").or_else(|| str_arg(args, "credential_id")) else {
                    return ToolExecutionOutput::err("missing required parameter: id");
                };
                if let Err(err) = self.credentials.resolve_for_agent(id, agent, false) {
                    return ToolExecutionOutput::err(err.to_string());
                }
                match self.credentials.delete(id) {
                    Ok(true) => {
                        let _ = self.credentials.record_usage(
                            id,
                            &actor,
                            &session.id,
                            "delete",
                            id,
                            true,
                            "deleted credential",
                            false,
                        );
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "deleted": id,
                        }))
                    }
                    Ok(false) => ToolExecutionOutput::err(format!("credential not found: {id}")),
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            "http_request" | "request" | "call" | "http" => {
                self.exec_credential_http(agent, session, args, events, cancel_rx)
                    .await
            }
            "audit" => {
                let target_id = str_arg(args, "id").or_else(|| str_arg(args, "credential_id"));
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|n| (n as usize).clamp(1, 200))
                    .unwrap_or(30);
                if let Some(cid) = target_id {
                    if let Err(err) = self.credentials.resolve_for_agent(cid, agent, false) {
                        return ToolExecutionOutput::err(err.to_string());
                    }
                }
                let accessible: HashSet<String> = self
                    .credentials
                    .list_for_agent(
                        agent,
                        &CredentialFilter {
                            include_disabled: true,
                            ..Default::default()
                        },
                    )
                    .unwrap_or_default()
                    .into_iter()
                    .map(|c| c.id)
                    .collect();
                match self.credentials.list_audit_logs(target_id, limit) {
                    Ok(logs) => {
                        let filtered: Vec<_> = if agent.is_hub {
                            logs
                        } else {
                            logs.into_iter()
                                .filter(|entry| accessible.contains(&entry.credential_id))
                                .collect()
                        };
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "count": filtered.len(),
                            "logs": filtered,
                        }))
                    }
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            other => ToolExecutionOutput::err(format!(
                "invalid credential action '{other}' (expected 'list', 'inspect', 'request_input', 'save', 'delete', 'http_request', or 'audit')"
            )),
        }
    }

    async fn exec_credential_request_input(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        args: &Value,
        events: &Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> ToolExecutionOutput {
        let kind = match str_arg(args, "kind") {
            Some(raw) => match CredentialKind::parse(raw) {
                Ok(k) => k,
                Err(e) => return ToolExecutionOutput::err(e.to_string()),
            },
            None => {
                let hint_id = str_arg(args, "id")
                    .or_else(|| str_arg(args, "credential_id"))
                    .unwrap_or("");
                let hint_sys = str_arg(args, "system").unwrap_or("");
                let hint_reason = str_arg(args, "reason").unwrap_or("");
                infer_missing_credential_kind_and_system(
                    hint_id,
                    &format!("{hint_sys} {hint_reason}"),
                )
                .0
            }
        };

        let suggested_id = str_arg(args, "id")
            .or_else(|| str_arg(args, "credential_id"))
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| match kind {
                CredentialKind::SshKey => "ssh-server".to_owned(),
                CredentialKind::Database => "database-main".to_owned(),
                CredentialKind::BearerToken => "api-token".to_owned(),
                CredentialKind::ApiKey => "service-api-key".to_owned(),
                CredentialKind::BasicAuth => "web-account".to_owned(),
                CredentialKind::Oauth2 => "oauth-app".to_owned(),
                CredentialKind::Cookie => "web-cookie".to_owned(),
                CredentialKind::Custom => "external-cred".to_owned(),
            });
        let system = str_arg(args, "system")
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_else(|| {
                infer_missing_credential_kind_and_system(&suggested_id, kind.as_str()).1
            });
        let name = str_arg(args, "name")
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("配置凭证：{suggested_id}"));
        let reason = str_arg(args, "reason")
            .or_else(|| str_arg(args, "description"))
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("智能体需要「{name}」凭证以继续操作外部系统"));

        let scope = match str_arg(args, "scope") {
            Some(raw) => match CredentialScope::parse(raw) {
                Ok(s) => s,
                Err(e) => return ToolExecutionOutput::err(e.to_string()),
            },
            None => CredentialScope::Global,
        };

        let public_defaults = opt_string_map(args, "public_fields").unwrap_or_default();
        let (default_fields, mut env_mapping) =
            default_fields_for_system_and_kind(&system, kind, &public_defaults);
        if let Some(custom_env) = opt_string_map(args, "env_mapping") {
            env_mapping.extend(custom_env);
        }

        let fields: Vec<CredentialFieldSpec> = match args.get("fields").and_then(Value::as_array) {
            Some(arr) if !arr.is_empty() => {
                let mut parsed = Vec::new();
                for item in arr {
                    if let Some(key) = item
                        .get("key")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let secret =
                            item.get("secret")
                                .and_then(Value::as_bool)
                                .unwrap_or_else(|| {
                                    let kl = key.to_ascii_lowercase();
                                    kl.contains("secret")
                                        || kl.contains("token")
                                        || kl.contains("pass")
                                        || kl.contains("key")
                                        || kl.contains("cookie")
                                        || kl.contains("dsn")
                                });
                        let multiline = item
                            .get("multiline")
                            .and_then(Value::as_bool)
                            .unwrap_or_else(|| {
                                let kl = key.to_ascii_lowercase();
                                kl.contains("private_key")
                                    || kl.contains("pem")
                                    || kl.contains("cookie")
                            });
                        let env_var = item
                            .get("env_var")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned);
                        if let Some(ref ev) = env_var {
                            env_mapping
                                .entry(key.to_owned())
                                .or_insert_with(|| ev.clone());
                        }
                        parsed.push(CredentialFieldSpec {
                            key: key.to_owned(),
                            label: item
                                .get("label")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or(key)
                                .to_owned(),
                            secret,
                            required: item
                                .get("required")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            multiline,
                            default_value: item
                                .get("default_value")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned)
                                .or_else(|| public_defaults.get(key).cloned()),
                            placeholder: item
                                .get("placeholder")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned),
                            env_var,
                        });
                    }
                }
                if parsed.is_empty() {
                    default_fields
                } else {
                    parsed
                }
            }
            _ => default_fields,
        };

        let prompt_req = CredentialPromptRequest {
            id: String::new(),
            agent_id: agent.id.clone(),
            agent_name: agent.display_name().to_owned(),
            session_id: session.id.clone(),
            credential_id: suggested_id,
            name,
            kind,
            system,
            base_url: str_arg(args, "base_url").unwrap_or("").to_owned(),
            allowed_hosts: opt_string_vec(args, "allowed_hosts").unwrap_or_default(),
            scope,
            reason,
            fields,
            env_mapping,
            allow_choose_existing: true,
            created_at: Utc::now(),
        };

        match self
            .request_credential_interactively(agent, session, prompt_req, events, cancel_rx)
            .await
        {
            Ok(saved_id) => match self.credentials.get_view(&saved_id) {
                Ok(Some(view)) => {
                    let env_vars: Vec<String> = view.env_mapping.values().cloned().collect();
                    ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "submitted": true,
                        "credential": view,
                        "usage_hints": build_usage_hints(&view, env_vars),
                    }))
                }
                Ok(None) => ToolExecutionOutput::err(format!(
                    "credential '{saved_id}' was submitted but could not be reloaded"
                )),
                Err(e) => ToolExecutionOutput::err(e.to_string()),
            },
            Err(err) => ToolExecutionOutput::err(err),
        }
    }

    /// Test an HTTP-capable credential from the REST API or CLI without leaking secrets.
    pub async fn test_credential_http(
        &self,
        id: &str,
        method: Option<&str>,
        url_or_path: Option<&str>,
        timeout_secs: u64,
    ) -> Result<Value, DomainError> {
        let resolved = self.credentials.resolve_unscoped(id)?;
        if resolved.view.base_url.trim().is_empty()
            && url_or_path.map(str::trim).unwrap_or("").is_empty()
        {
            return Err(DomainError::InvalidInput(format!(
                "credential '{}' has no base_url; supply a test url to run connectivity test",
                resolved.view.id
            )));
        }
        let args = json!({
            "id": resolved.view.id,
            "method": method.unwrap_or("GET"),
            "url": url_or_path.unwrap_or(""),
            "timeout_sec": timeout_secs.clamp(2, 60),
        });
        let started = Instant::now();
        let (_tx, mut cancel_rx) = watch::channel(false);
        let outcome = execute_authenticated_http(
            &self.credentials,
            &resolved,
            &args,
            "user",
            "api-test",
            "test",
            &mut cancel_rx,
        )
        .await;
        let latency_ms = started.elapsed().as_millis() as u64;
        match outcome {
            Ok(mut payload) => {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("latency_ms".to_owned(), json!(latency_ms));
                }
                Ok(payload)
            }
            Err(err) => Ok(json!({
                "ok": false,
                "error": err,
                "latency_ms": latency_ms,
            })),
        }
    }

    async fn exec_credential_http(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        args: &Value,
        events: &Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> ToolExecutionOutput {
        let Some(id) = str_arg(args, "id").or_else(|| str_arg(args, "credential_id")) else {
            return ToolExecutionOutput::err("missing required parameter: id");
        };
        let actor = format!("agent:{}", agent.id);
        let resolved = match self.credentials.resolve_for_agent(id, agent, true) {
            Ok(r) => r,
            Err(DomainError::CredentialNotFound(_))
                if self.security_policy().allow_interactive_approvals =>
            {
                let target_url = str_arg(args, "url")
                    .or_else(|| str_arg(args, "path"))
                    .unwrap_or("");
                let (kind, system) = infer_missing_credential_kind_and_system(id, target_url);
                let empty_pub = BTreeMap::new();
                let (fields, env_mapping) = default_fields_for_kind(kind, &empty_pub);
                let base_url =
                    if target_url.starts_with("http://") || target_url.starts_with("https://") {
                        reqwest::Url::parse(target_url)
                            .ok()
                            .map(|u| format!("{}://{}", u.scheme(), u.host_str().unwrap_or("")))
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                let prompt_req =
                    CredentialPromptRequest {
                        id: String::new(),
                        agent_id: agent.id.clone(),
                        agent_name: agent.display_name().to_owned(),
                        session_id: session.id.clone(),
                        credential_id: id.to_owned(),
                        name: format!("配置凭证：{id}"),
                        kind,
                        system,
                        base_url,
                        allowed_hosts: Vec::new(),
                        scope: CredentialScope::Global,
                        reason: format!(
                        "智能体需要调用外部接口 `{}`，但凭证 `{id}` 尚未配置，请填写后自动继续。",
                        if target_url.is_empty() { id } else { target_url }
                    ),
                        fields,
                        env_mapping,
                        allow_choose_existing: true,
                        created_at: Utc::now(),
                    };
                let chosen_id = match self
                    .request_credential_interactively(agent, session, prompt_req, events, cancel_rx)
                    .await
                {
                    Ok(cid) => cid,
                    Err(e) => return ToolExecutionOutput::err(e),
                };
                match self.credentials.resolve_for_agent(&chosen_id, agent, true) {
                    Ok(r) => r,
                    Err(e) => return ToolExecutionOutput::err(e.to_string()),
                }
            }
            Err(err) => {
                let _ = self.credentials.record_usage(
                    id,
                    &actor,
                    &session.id,
                    "http_request",
                    str_arg(args, "url").unwrap_or(""),
                    false,
                    &err.to_string(),
                    false,
                );
                return ToolExecutionOutput::err(err.to_string());
            }
        };

        match execute_authenticated_http(
            &self.credentials,
            &resolved,
            args,
            &actor,
            &session.id,
            "http_request",
            cancel_rx,
        )
        .await
        {
            Ok(payload) => {
                let ok = payload.get("ok").and_then(Value::as_bool).unwrap_or(false);
                ToolExecutionOutput {
                    ok,
                    content: payload.to_string(),
                    images: Vec::new(),
                    tool_path: None,
                    tool_paths: Vec::new(),
                    fork_done_summary: None,
                    compact_applied: None,
                    error_code: None,
                    spilled_path: None,
                }
            }
            Err(err) => ToolExecutionOutput::err(err),
        }
    }
}

fn build_usage_hints(v: &crate::domain::CredentialView, env_vars: Vec<String>) -> Value {
    let bash_hint = if v.kind == CredentialKind::SshKey {
        if v.field_keys.iter().any(|k| k == "private_key") {
            format!(
                "bash(command=\"ssh -i \\\"$SSH_KEY_FILE\\\" -p \\\"${{SSH_PORT:-22}}\\\" -o StrictHostKeyChecking=accept-new \\\"$SSH_USER@$SSH_HOST\\\" '<cmd>'\", credentials=[\"{}\"])",
                v.id
            )
        } else {
            format!(
                "bash(command=\"sshpass -e ssh -p \\\"${{SSH_PORT:-22}}\\\" -o StrictHostKeyChecking=accept-new \\\"$SSH_USER@$SSH_HOST\\\" '<cmd>'\", credentials=[\"{}\"])",
                v.id
            )
        }
    } else {
        format!("bash(command=\"...\", credentials=[\"{}\"])", v.id)
    };
    json!({
        "http_request": format!("credential(action=\"http_request\", id=\"{}\", method=\"GET\", url=\"/...\")", v.id),
        "bash": bash_hint,
        "pty": format!("pty(action=\"start\", command=\"...\", credentials=[\"{}\"])", v.id),
        "browser_control": format!("browser_control(action=\"fill_credential\", credential_id=\"{}\", username_selector=\"...\", password_selector=\"...\")", v.id),
        "mapped_env_vars": env_vars,
    })
}

async fn execute_authenticated_http(
    store: &CredentialStore,
    resolved: &ResolvedCredential,
    args: &Value,
    actor: &str,
    session_id: &str,
    audit_action: &str,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<Value, String> {
    if *cancel_rx.borrow() {
        return Err("credential http_request cancelled".to_owned());
    }

    let method_str = str_arg(args, "method")
        .unwrap_or("GET")
        .to_ascii_uppercase();
    let method = reqwest::Method::from_bytes(method_str.as_bytes())
        .map_err(|_| format!("invalid HTTP method '{method_str}'"))?;

    let raw_url = str_arg(args, "url")
        .or_else(|| str_arg(args, "path"))
        .unwrap_or("");
    let interpolated_url = interpolate_cred_templates(raw_url, resolved);
    let mut parsed_url = resolve_target_url(&resolved.view.base_url, &interpolated_url)?;

    if !matches!(parsed_url.scheme(), "http" | "https") {
        return Err(format!(
            "unsupported URL scheme '{}' (only http and https are allowed)",
            parsed_url.scheme()
        ));
    }

    let target_host = parsed_url
        .host_str()
        .ok_or_else(|| "target URL is missing a valid host".to_owned())?
        .to_ascii_lowercase();

    let allowed_hosts = resolved.effective_allowed_hosts();
    if !allowed_hosts.is_empty() && !host_matches_allowlist(&target_host, &allowed_hosts) {
        let msg = format!(
            "blocked sending credential '{}' to host '{}' outside allowed_hosts {:?}",
            resolved.view.id, target_host, allowed_hosts
        );
        let _ = store.record_usage(
            &resolved.view.id,
            actor,
            session_id,
            audit_action,
            &format!("{method_str} {target_host}"),
            false,
            &msg,
            false,
        );
        return Err(msg);
    }

    // Apply explicit query parameters (supporting {{cred.<field>}} interpolation).
    if let Some(qobj) = args.get("query").and_then(Value::as_object) {
        let mut pairs = parsed_url.query_pairs_mut();
        for (k, v) in qobj {
            let val_str = match v {
                Value::String(s) => interpolate_cred_templates(s, resolved),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => continue,
            };
            pairs.append_pair(k, &val_str);
        }
    }

    // Build headers (supporting {{cred.<field>}} interpolation).
    let mut req_headers: Vec<(String, String)> = Vec::new();
    let mut has_explicit_auth = false;
    let mut has_explicit_cookie = false;
    let mut explicit_header_names: HashSet<String> = HashSet::new();
    if let Some(hobj) = args.get("headers").and_then(Value::as_object) {
        for (k, v) in hobj {
            if let Some(val_raw) = v.as_str() {
                let val = interpolate_cred_templates(val_raw, resolved);
                let kl = k.to_ascii_lowercase();
                if kl == "authorization" {
                    has_explicit_auth = true;
                } else if kl == "cookie" {
                    has_explicit_cookie = true;
                }
                explicit_header_names.insert(kl);
                req_headers.push((k.clone(), val));
            }
        }
    }

    let skip_default_auth = args
        .get("skip_default_auth")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !skip_default_auth {
        apply_default_auth(
            resolved,
            &mut parsed_url,
            &mut req_headers,
            has_explicit_auth,
            has_explicit_cookie,
            &explicit_header_names,
        );
    }

    let timeout_secs = args
        .get("timeout_sec")
        .or_else(|| args.get("timeout"))
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_HTTP_TIMEOUT_SECS)
        .clamp(1, MAX_HTTP_TIMEOUT_SECS);

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("failed building HTTP client: {e}"))?;

    let mut req = client.request(method.clone(), parsed_url.clone());
    for (k, v) in &req_headers {
        req = req.header(k.as_str(), v.as_str());
    }

    if let Some(body_text) = args.get("body_text").and_then(Value::as_str) {
        let rendered = interpolate_cred_templates(body_text, resolved);
        req = req.body(rendered);
    } else if let Some(body_val) = args.get("body").filter(|v| !v.is_null()) {
        match body_val {
            Value::String(s) => {
                let rendered = interpolate_cred_templates(s, resolved);
                req = req.body(rendered);
            }
            other => {
                let rendered = interpolate_json_value(other, resolved);
                req = req.json(&rendered);
            }
        }
    }

    let mut redactions = resolved.redaction_pairs();
    let audit_target = format!("{method_str} {}{}", target_host, parsed_url.path());

    let fut = async move {
        let resp = req
            .send()
            .await
            .map_err(|e| format!("HTTP request failed: {e}"))?;
        let status = resp.status();
        let resp_headers: BTreeMap<String, String> = resp
            .headers()
            .iter()
            .filter_map(|(k, v)| {
                v.to_str()
                    .ok()
                    .map(|val| (k.as_str().to_owned(), val.to_owned()))
            })
            .collect();
        let body_bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("failed reading HTTP response body: {e}"))?;
        Ok::<_, String>((status, resp_headers, body_bytes))
    };

    let wait_cancel = async {
        loop {
            if *cancel_rx.borrow() {
                break;
            }
            if cancel_rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    };

    let outcome = tokio::select! {
        biased;
        () = wait_cancel => Err("credential http_request cancelled".to_owned()),
        res = tokio::time::timeout(Duration::from_secs(timeout_secs), fut) => match res {
            Ok(inner) => inner,
            Err(_) => Err(format!("HTTP request timed out after {timeout_secs}s")),
        },
    };

    let (status, raw_headers, body_bytes) = match outcome {
        Ok(v) => v,
        Err(err) => {
            let safe_err = redact_secrets_in_text(&err, &redactions);
            let _ = store.record_usage(
                &resolved.view.id,
                actor,
                session_id,
                audit_action,
                &audit_target,
                false,
                &safe_err,
                true,
            );
            return Err(safe_err);
        }
    };

    let raw_body = String::from_utf8_lossy(&body_bytes).into_owned();
    let mut saved_fields: Vec<String> = Vec::new();

    if status.is_success() {
        if let Some(extract_map) = args.get("save_response_fields").and_then(Value::as_object) {
            if let Ok(parsed_json) = serde_json::from_str::<Value>(&raw_body) {
                let mut secret_updates = BTreeMap::new();
                for (field_name, pointer_val) in extract_map {
                    let Some(pointer) = pointer_val
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let normalized_ptr = if pointer.starts_with('/') {
                        pointer.to_owned()
                    } else {
                        format!("/{pointer}")
                    };
                    if let Some(found) = parsed_json.pointer(&normalized_ptr) {
                        let extracted = match found {
                            Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
                            Value::Number(n) => Some(n.to_string()),
                            _ => None,
                        };
                        if let Some(secret_val) = extracted {
                            redactions.push((resolved.view.id.clone(), secret_val.clone()));
                            secret_updates.insert(field_name.trim().to_owned(), secret_val);
                            saved_fields.push(field_name.trim().to_owned());
                        }
                    }
                }
                if !secret_updates.is_empty() {
                    store
                        .patch_secret_fields(&resolved.view.id, secret_updates)
                        .map_err(|e| {
                            format!("failed persisting extracted response secrets: {e}")
                        })?;
                }
            }
        }
    }

    let safe_headers: BTreeMap<String, String> = raw_headers
        .into_iter()
        .map(|(k, v)| (k, redact_secrets_in_text(&v, &redactions)))
        .collect();
    let safe_body = redact_secrets_in_text(&raw_body, &redactions);
    let truncated = safe_body.len() > MAX_HTTP_RESPONSE_BYTES;
    let body_view = if truncated {
        truncate_utf8(&safe_body, MAX_HTTP_RESPONSE_BYTES)
    } else {
        safe_body.clone()
    };
    let parsed_json_view = if !truncated {
        serde_json::from_str::<Value>(&safe_body).ok()
    } else {
        None
    };

    let safe_url = redact_secrets_in_text(parsed_url.as_str(), &redactions);
    let detail = format!(
        "status={}{}",
        status.as_u16(),
        if saved_fields.is_empty() {
            String::new()
        } else {
            format!(" saved_fields={}", saved_fields.join(","))
        }
    );
    let _ = store.record_usage(
        &resolved.view.id,
        actor,
        session_id,
        audit_action,
        &audit_target,
        status.is_success(),
        &detail,
        true,
    );

    let mut payload = json!({
        "ok": status.is_success(),
        "credential_id": resolved.view.id,
        "method": method_str,
        "url": safe_url,
        "status": status.as_u16(),
        "headers": safe_headers,
        "body": body_view,
        "truncated": truncated,
    });
    if let Some(j) = parsed_json_view {
        payload["json"] = j;
    }
    if !saved_fields.is_empty() {
        payload["saved_fields"] = json!(saved_fields);
    }
    Ok(payload)
}

fn apply_default_auth(
    resolved: &ResolvedCredential,
    url: &mut reqwest::Url,
    headers: &mut Vec<(String, String)>,
    has_explicit_auth: bool,
    has_explicit_cookie: bool,
    explicit_header_names: &HashSet<String>,
) {
    let spec = &resolved.view.auth_spec;
    let effective_placement = match spec.placement {
        CredentialAuthPlacement::None => return,
        CredentialAuthPlacement::Auto => match resolved.view.kind {
            CredentialKind::BearerToken | CredentialKind::Oauth2 => CredentialAuthPlacement::Header,
            CredentialKind::ApiKey => {
                if spec
                    .query_param
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    CredentialAuthPlacement::Query
                } else {
                    CredentialAuthPlacement::Header
                }
            }
            CredentialKind::BasicAuth => CredentialAuthPlacement::Basic,
            CredentialKind::Cookie => CredentialAuthPlacement::Cookie,
            CredentialKind::Custom | CredentialKind::Database | CredentialKind::SshKey => {
                if spec
                    .header_name
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    CredentialAuthPlacement::Header
                } else if spec
                    .query_param
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    CredentialAuthPlacement::Query
                } else {
                    CredentialAuthPlacement::None
                }
            }
        },
        other => other,
    };

    match effective_placement {
        CredentialAuthPlacement::None | CredentialAuthPlacement::Auto => {}
        CredentialAuthPlacement::Header => {
            let Some(secret) = resolved.primary_secret() else {
                return;
            };
            let header_name = spec
                .header_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(match resolved.view.kind {
                    CredentialKind::ApiKey => "X-API-Key",
                    _ => "Authorization",
                });
            if explicit_header_names.contains(&header_name.to_ascii_lowercase())
                || (header_name.eq_ignore_ascii_case("authorization") && has_explicit_auth)
            {
                return;
            }
            let prefix = match spec.header_prefix.as_deref() {
                Some(p) => p,
                None => {
                    if header_name.eq_ignore_ascii_case("authorization") {
                        "Bearer "
                    } else {
                        ""
                    }
                }
            };
            headers.push((header_name.to_owned(), format!("{prefix}{secret}")));
        }
        CredentialAuthPlacement::Query => {
            let Some(secret) = resolved.primary_secret() else {
                return;
            };
            let param_name = spec
                .query_param
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("api_key");
            url.query_pairs_mut().append_pair(param_name, secret);
        }
        CredentialAuthPlacement::Basic => {
            if has_explicit_auth {
                return;
            }
            let user = resolved
                .field("username")
                .or_else(|| resolved.field("user"))
                .or_else(|| resolved.field("email"))
                .unwrap_or("");
            let pass = resolved
                .field("password")
                .or_else(|| resolved.field("pass"))
                .or_else(|| resolved.primary_secret())
                .unwrap_or("");
            if user.is_empty() && pass.is_empty() {
                return;
            }
            let encoded = base64::engine::general_purpose::STANDARD
                .encode(format!("{user}:{pass}").as_bytes());
            headers.push(("Authorization".to_owned(), format!("Basic {encoded}")));
        }
        CredentialAuthPlacement::Cookie => {
            if has_explicit_cookie {
                return;
            }
            if let Some(cookie) = resolved
                .field("cookie")
                .or_else(|| resolved.field("cookies"))
                .or_else(|| resolved.primary_secret())
            {
                headers.push(("Cookie".to_owned(), cookie.to_owned()));
            }
        }
    }
}

fn resolve_target_url(base_url: &str, url_or_path: &str) -> Result<reqwest::Url, String> {
    let raw = url_or_path.trim();
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return reqwest::Url::parse(raw).map_err(|e| format!("invalid url '{raw}': {e}"));
    }
    let base_trimmed = base_url.trim();
    if base_trimmed.is_empty() {
        return Err(
            "missing target url (pass full https://... url or configure base_url on the credential)"
                .to_owned(),
        );
    }
    let base = reqwest::Url::parse(base_trimmed)
        .map_err(|e| format!("invalid credential base_url '{base_trimmed}': {e}"))?;
    if raw.is_empty() {
        return Ok(base);
    }
    if raw.starts_with('/') && base.path() != "/" && !base.path().is_empty() {
        let mut combined = base.clone();
        let base_path = base.path().trim_end_matches('/');
        if let Some((path_part, query_part)) = raw.split_once('?') {
            combined.set_path(&format!("{base_path}{path_part}"));
            combined.set_query(Some(query_part));
        } else {
            combined.set_path(&format!("{base_path}{raw}"));
        }
        return Ok(combined);
    }
    base.join(raw)
        .map_err(|e| format!("failed resolving url '{raw}' against '{base_trimmed}': {e}"))
}

fn interpolate_cred_templates(input: &str, resolved: &ResolvedCredential) -> String {
    if !input.contains("{{") {
        return input.to_owned();
    }
    let mut out = input.to_owned();
    for (k, v) in resolved.secrets() {
        out = out.replace(&format!("{{{{cred.{k}}}}}"), v);
        out = out.replace(&format!("{{{{secret.{k}}}}}"), v);
    }
    for (k, v) in &resolved.view.public_fields {
        out = out.replace(&format!("{{{{cred.{k}}}}}"), v);
        out = out.replace(&format!("{{{{public.{k}}}}}"), v);
    }
    if let Some(primary) = resolved.primary_secret() {
        out = out.replace("{{cred}}", primary);
        out = out.replace("{{secret}}", primary);
    }
    out
}

fn interpolate_json_value(val: &Value, resolved: &ResolvedCredential) -> Value {
    match val {
        Value::String(s) => Value::String(interpolate_cred_templates(s, resolved)),
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|v| interpolate_json_value(v, resolved))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), interpolate_json_value(v, resolved)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn opt_string_map(args: &Value, key: &str) -> Option<BTreeMap<String, String>> {
    args.get(key).and_then(Value::as_object).map(|obj| {
        obj.iter()
            .filter_map(|(k, v)| {
                let s = match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    _ => return None,
                };
                Some((k.clone(), s))
            })
            .collect()
    })
}

fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n... [truncated {} bytes]",
        &input[..end],
        input.len().saturating_sub(end)
    )
}

#[cfg(test)]
mod credential_prompt_cap_tests {
    use super::*;

    #[test]
    fn render_credentials_prompt_section_caps_large_vaults_and_prioritizes_project_matches() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let store = CredentialStore::open(&data_dir, &data_dir.join("astmora.db")).unwrap();

        for i in 0..20 {
            store
                .upsert(UpsertCredentialRequest {
                    id: format!("ssh-node-{i:02}"),
                    name: Some(format!("SSH Node {i:02}")),
                    kind: Some(CredentialKind::SshKey),
                    system: Some("linux-ssh".into()),
                    description: Some("Generic host".into()),
                    scope: Some(CredentialScope::Global),
                    secrets: Some(BTreeMap::from([("password".into(), "dummy".into())])),
                    ..Default::default()
                })
                .unwrap();
        }
        store
            .upsert(UpsertCredentialRequest {
                id: "mysql-myo-test".into(),
                name: Some("Myo Test DB".into()),
                kind: Some(CredentialKind::Database),
                system: Some("mysql".into()),
                tags: Some(vec!["myo".into()]),
                description: Some("Myo local test database".into()),
                scope: Some(CredentialScope::Global),
                secrets: Some(BTreeMap::from([("password".into(), "dummy".into())])),
                ..Default::default()
            })
            .unwrap();

        let mut agent = AgentConfig::default_hub();
        agent.id = "proj-myo".into();
        agent.is_hub = false;
        agent.owned_projects = vec!["myo".into()];
        let section = render_credentials_prompt_section(&store, &agent);
        assert!(
            section.contains("`mysql-myo-test`"),
            "project-matching credential must be prioritized into top-8: {section}"
        );
        assert!(
            section.contains("(+13 more saved credentials in vault"),
            "overflow summary line must report omitted credentials: {section}"
        );
        assert!(
            section.len() < 1500,
            "capped credential section must stay compact, got {} bytes",
            section.len()
        );
    }
}
