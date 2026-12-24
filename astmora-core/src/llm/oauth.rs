use std::{
    collections::HashMap,
    sync::{Arc, Mutex as StdMutex},
    time::{Duration, Instant},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Utc};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
};

use super::{
    error::LlmError,
    store::LlmStore,
    types::{Protocol, ProviderConfig},
};

pub const OPENAI_OAUTH_VENDOR: &str = "openai";
pub const OPENAI_AUTHORIZE_ENDPOINT: &str = "https://auth.openai.com/api/accounts/authorize";
pub const OPENAI_TOKEN_ENDPOINT: &str = "https://auth.openai.com/api/accounts/oauth/token";
pub const OPENAI_REVOKE_ENDPOINT: &str = "https://auth.openai.com/api/accounts/oauth/revoke";
pub const OPENAI_API_RESOURCE: &str = "https://api.openai.com/v1";
pub const OPENAI_DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";
pub const OPENAI_DEFAULT_AGENT_NAME_HINT: &str = "Astmora";
pub const OPENAI_OAUTH_SCOPE: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
pub const OPENAI_DIRECT_USAGE_SCOPE: &str = "chatgpt.tokens.use.direct";
pub const OPENAI_CALLBACK_PATH: &str = "/auth/callback";
pub const OPENAI_PREFERRED_CALLBACK_PORT: u16 = 1455;
pub const OAUTH_FLOW_TTL_SECS: u64 = 300;
const TOKEN_REFRESH_MARGIN_SECS: i64 = 120;
const OAUTH_HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const OAUTH_REVOKE_TIMEOUT: Duration = Duration::from_secs(5);
const LOOPBACK_READ_LIMIT: usize = 16 * 1024;
const LOOPBACK_CONN_TIMEOUT: Duration = Duration::from_secs(5);
const FLOW_RETENTION_SECS: u64 = 600;

/// Endpoints and registration parameters for OpenAI "Sign in with ChatGPT" (Plan Usage).
#[derive(Clone, Debug)]
pub struct OpenAiOAuthEndpoints {
    pub authorize_url: String,
    pub token_url: String,
    pub revoke_url: String,
    pub resource: String,
    pub agent_name_hint: String,
    pub preferred_port: Option<u16>,
}

impl Default for OpenAiOAuthEndpoints {
    fn default() -> Self {
        Self::from_env()
    }
}

impl OpenAiOAuthEndpoints {
    pub fn from_env() -> Self {
        Self {
            authorize_url: env_or("ASTMORA_OPENAI_OAUTH_AUTHORIZE_URL", OPENAI_AUTHORIZE_ENDPOINT),
            token_url: env_or("ASTMORA_OPENAI_OAUTH_TOKEN_URL", OPENAI_TOKEN_ENDPOINT),
            revoke_url: env_or("ASTMORA_OPENAI_OAUTH_REVOKE_URL", OPENAI_REVOKE_ENDPOINT),
            resource: env_or("ASTMORA_OPENAI_OAUTH_RESOURCE", OPENAI_API_RESOURCE),
            agent_name_hint: env_or("ASTMORA_OPENAI_OAUTH_AGENT_NAME", OPENAI_DEFAULT_AGENT_NAME_HINT),
            preferred_port: Some(OPENAI_PREFERRED_CALLBACK_PORT),
        }
    }
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_owned())
}

/// Persisted OAuth credentials for an LLM provider (stored in SQLite `llm_provider_oauth`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderOAuthRecord {
    pub provider_id: String,
    pub vendor: String,
    pub client_id: String,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: DateTime<Utc>,
    pub scope: String,
    pub account_email: Option<String>,
    pub account_name: Option<String>,
    pub account_sub: Option<String>,
    pub updated_at: DateTime<Utc>,
}

impl ProviderOAuthRecord {
    pub fn has_direct_usage(&self) -> bool {
        scope_contains(&self.scope, OPENAI_DIRECT_USAGE_SCOPE)
    }

    pub fn is_expiring_soon(&self) -> bool {
        self.expires_at <= Utc::now() + chrono::Duration::seconds(TOKEN_REFRESH_MARGIN_SECS)
    }

    pub fn needs_reauth(&self) -> bool {
        self.refresh_token.trim().is_empty() && self.expires_at <= Utc::now()
    }

    pub fn public_summary(&self) -> PublicOAuthSummary {
        PublicOAuthSummary {
            connected: !self.access_token.trim().is_empty()
                || !self.refresh_token.trim().is_empty(),
            vendor: self.vendor.clone(),
            account_email: self.account_email.clone(),
            account_name: self.account_name.clone(),
            has_direct_usage: self.has_direct_usage(),
            expires_at: Some(self.expires_at.to_rfc3339()),
            needs_reauth: self.needs_reauth(),
        }
    }
}

/// Safe public OAuth status returned to Web/Desktop clients (never contains tokens).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicOAuthSummary {
    pub connected: bool,
    pub vendor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_name: Option<String>,
    pub has_direct_usage: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    pub needs_reauth: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthFlowStatus {
    Pending,
    Succeeded,
    Failed,
    Expired,
    Cancelled,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OAuthFlowSnapshot {
    pub flow_id: String,
    pub provider_id: String,
    pub status: OAuthFlowStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oauth: Option<PublicOAuthSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_protocol: Option<Protocol>,
}

#[derive(Clone, Debug)]
pub struct StartOpenAiOAuthRequest {
    pub provider_id: String,
    pub base_url: String,
    pub default_protocol: Protocol,
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StartOpenAiOAuthResult {
    pub flow_id: String,
    pub provider_id: String,
    pub authorize_url: String,
    pub redirect_uri: String,
    pub expires_in_secs: u64,
}

#[derive(Clone, Debug)]
struct PendingOAuthFlow {
    flow_id: String,
    provider_id: String,
    base_url: String,
    default_protocol: Protocol,
    enabled: bool,
    state: String,
    nonce: String,
    code_verifier: String,
    redirect_uri: String,
    requested_client_id: String,
    status: OAuthFlowStatus,
    error: Option<String>,
    oauth: Option<PublicOAuthSummary>,
    created_at: Instant,
    expires_at: Instant,
    shutdown_tx: watch::Sender<bool>,
}

impl PendingOAuthFlow {
    fn snapshot(&self) -> OAuthFlowSnapshot {
        OAuthFlowSnapshot {
            flow_id: self.flow_id.clone(),
            provider_id: self.provider_id.clone(),
            status: self.status,
            error: self.error.clone(),
            oauth: self.oauth.clone(),
            base_url: Some(self.base_url.clone()),
            default_protocol: Some(self.default_protocol),
        }
    }
}

/// Manages OpenAI "Sign in with ChatGPT" PKCE flows, loopback callback listeners, and
/// singleflight token refresh per provider.
#[derive(Clone)]
pub struct OpenAiOAuthManager {
    endpoints: OpenAiOAuthEndpoints,
    flows: Arc<StdMutex<HashMap<String, PendingOAuthFlow>>>,
    refresh_locks: Arc<StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
}

impl Default for OpenAiOAuthManager {
    fn default() -> Self {
        Self::new(OpenAiOAuthEndpoints::from_env())
    }
}

impl OpenAiOAuthManager {
    pub fn new(endpoints: OpenAiOAuthEndpoints) -> Self {
        Self {
            endpoints,
            flows: Arc::new(StdMutex::new(HashMap::new())),
            refresh_locks: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    pub fn endpoints(&self) -> &OpenAiOAuthEndpoints {
        &self.endpoints
    }

    /// True if `base_url` shares the exact scheme/host/port of the configured OpenAI resource
    /// origin (by default `https://api.openai.com`), preventing OAuth Bearer tokens from ever
    /// being forwarded to an unrelated third-party domain.
    pub fn is_allowed_base_url(&self, base_url: &str) -> bool {
        urls_same_origin(&self.endpoints.resource, base_url)
    }

    /// Start a PKCE OAuth 2.0 flow with an ephemeral local loopback callback listener.
    pub async fn start_flow(
        &self,
        http: reqwest::Client,
        store: LlmStore,
        req: StartOpenAiOAuthRequest,
    ) -> Result<StartOpenAiOAuthResult, LlmError> {
        let provider_id = req.provider_id.trim().to_owned();
        if provider_id.is_empty() {
            return Err(LlmError::InvalidConfig("provider_id cannot be empty".into()));
        }
        let base_url = req.base_url.trim().trim_end_matches('/').to_owned();
        if !self.is_allowed_base_url(&base_url) {
            return Err(LlmError::InvalidConfig(format!(
                "OpenAI 账号登录仅支持官方地址（当前允许的源为 {}），请先将 Base URL 设为 https://api.openai.com/v1",
                self.endpoints.resource
            )));
        }

        // Cancel any previous pending flow for the same provider so preferred port 1455 frees up.
        {
            let mut flows = self.flows.lock().unwrap_or_else(|e| e.into_inner());
            prune_stale_flows_locked(&mut flows);
            for existing in flows.values_mut() {
                if existing.provider_id == provider_id && existing.status == OAuthFlowStatus::Pending
                {
                    existing.status = OAuthFlowStatus::Cancelled;
                    let _ = existing.shutdown_tx.send(true);
                }
            }
        }

        let listener = bind_loopback_listener(self.endpoints.preferred_port).await?;
        let port = listener
            .local_addr()
            .map_err(|e| LlmError::StreamError(format!("read loopback listener addr: {e}")))?
            .port();
        let redirect_uri = format!("http://127.0.0.1:{port}{OPENAI_CALLBACK_PATH}");

        let host_id = store.get_or_create_oauth_host_id()?;
        let existing_client_id = store
            .get_provider_oauth(&provider_id)?
            .map(|r| r.client_id)
            .filter(|cid| !cid.trim().is_empty() && cid != OPENAI_DYNAMIC_CLIENT_ID);

        let requested_client_id = existing_client_id
            .clone()
            .unwrap_or_else(|| OPENAI_DYNAMIC_CLIENT_ID.to_owned());

        let (code_verifier, code_challenge) = generate_pkce_pair()?;
        let state = generate_random_token(24)?;
        let nonce = generate_random_token(24)?;
        let flow_id = uuid::Uuid::new_v4().to_string();

        let authorize_url = build_authorize_url(
            &self.endpoints,
            &requested_client_id,
            existing_client_id.is_none(),
            &host_id,
            &redirect_uri,
            &code_challenge,
            &state,
            &nonce,
        );

        let now = Instant::now();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let flow = PendingOAuthFlow {
            flow_id: flow_id.clone(),
            provider_id: provider_id.clone(),
            base_url,
            default_protocol: req.default_protocol,
            enabled: req.enabled,
            state,
            nonce,
            code_verifier,
            redirect_uri: redirect_uri.clone(),
            requested_client_id,
            status: OAuthFlowStatus::Pending,
            error: None,
            oauth: None,
            created_at: now,
            expires_at: now + Duration::from_secs(OAUTH_FLOW_TTL_SECS),
            shutdown_tx,
        };

        {
            let mut flows = self.flows.lock().unwrap_or_else(|e| e.into_inner());
            flows.insert(flow_id.clone(), flow);
        }

        let manager = self.clone();
        let task_flow_id = flow_id.clone();
        tokio::spawn(async move {
            run_loopback_callback_server(manager, http, store, task_flow_id, listener, shutdown_rx)
                .await;
        });

        Ok(StartOpenAiOAuthResult {
            flow_id,
            provider_id,
            authorize_url,
            redirect_uri,
            expires_in_secs: OAUTH_FLOW_TTL_SECS,
        })
    }

    /// Inspect current status of an OAuth login flow.
    pub fn flow_status(&self, flow_id: &str) -> Option<OAuthFlowSnapshot> {
        let mut flows = self.flows.lock().unwrap_or_else(|e| e.into_inner());
        prune_stale_flows_locked(&mut flows);
        let flow = flows.get_mut(flow_id)?;
        if flow.status == OAuthFlowStatus::Pending && Instant::now() >= flow.expires_at {
            flow.status = OAuthFlowStatus::Expired;
            flow.error = Some("登录超时，请重新点击登录。".to_owned());
            let _ = flow.shutdown_tx.send(true);
        }
        Some(flow.snapshot())
    }

    /// Cancel an active pending OAuth flow and close its loopback listener.
    pub fn cancel_flow(&self, flow_id: &str) -> bool {
        let mut flows = self.flows.lock().unwrap_or_else(|e| e.into_inner());
        let Some(flow) = flows.get_mut(flow_id) else {
            return false;
        };
        if flow.status == OAuthFlowStatus::Pending {
            flow.status = OAuthFlowStatus::Cancelled;
            flow.error = Some("已取消登录。".to_owned());
            let _ = flow.shutdown_tx.send(true);
            return true;
        }
        false
    }

    /// Complete a pending OAuth flow manually from a pasted callback URL or query string
    /// (supports remote / headless deployments where `127.0.0.1` callback cannot reach the server).
    pub async fn complete_flow_from_callback_url(
        &self,
        http: &reqwest::Client,
        store: &LlmStore,
        flow_id: &str,
        raw_callback: &str,
    ) -> Result<OAuthFlowSnapshot, LlmError> {
        let params = parse_callback_input(raw_callback)?;
        self.finish_flow_with_params(http, store, flow_id, &params)
            .await
    }

    /// Resolve a fresh Bearer access token for `provider_id`, automatically refreshing via
    /// singleflight lock if near expiry or when `force_refresh` is true.
    pub async fn resolve_access_token(
        &self,
        http: &reqwest::Client,
        store: &LlmStore,
        provider_id: &str,
        force_refresh: bool,
    ) -> Result<Option<String>, LlmError> {
        let Some(record) = store.get_provider_oauth(provider_id)? else {
            return Ok(None);
        };
        if !record.has_direct_usage() {
            return Err(LlmError::InvalidConfig(
                "当前 OpenAI 账号未授予 ChatGPT 订阅额度使用权限（chatgpt.tokens.use.direct），请重新登录并勾选额度授权。"
                    .to_owned(),
            ));
        }
        if !force_refresh && !record.is_expiring_soon() && !record.access_token.trim().is_empty() {
            return Ok(Some(record.access_token));
        }

        let initial_updated_at = record.updated_at;
        let lock = self.provider_refresh_lock(provider_id);
        let _guard = lock.lock().await;

        // Re-read after acquiring singleflight lock: another concurrent request may have rotated it.
        let Some(current) = store.get_provider_oauth(provider_id)? else {
            return Ok(None);
        };
        if current.updated_at > initial_updated_at
            && !current.is_expiring_soon()
            && !current.access_token.trim().is_empty()
        {
            return Ok(Some(current.access_token));
        }

        if current.refresh_token.trim().is_empty() {
            return Err(LlmError::UpstreamHttp(
                401,
                "OpenAI 登录态已过期且缺少 refresh_token，请前往「设置 → 模型与引擎」重新登录 OpenAI 账号。"
                    .to_owned(),
            ));
        }

        let refreshed = self.refresh_token_request(http, &current).await?;
        store.upsert_provider_oauth(&refreshed)?;
        Ok(Some(refreshed.access_token))
    }

    /// Disconnect OAuth for `provider_id`, deleting local tokens and best-effort revoking upstream.
    pub async fn logout(
        &self,
        http: &reqwest::Client,
        store: &LlmStore,
        provider_id: &str,
    ) -> Result<bool, LlmError> {
        // Cancel any pending login flow for this provider as well.
        {
            let mut flows = self.flows.lock().unwrap_or_else(|e| e.into_inner());
            for flow in flows.values_mut() {
                if flow.provider_id == provider_id && flow.status == OAuthFlowStatus::Pending {
                    flow.status = OAuthFlowStatus::Cancelled;
                    let _ = flow.shutdown_tx.send(true);
                }
            }
        }

        let existing = store.get_provider_oauth(provider_id)?;
        let deleted = store.delete_provider_oauth(provider_id)?;

        if let Some(rec) = existing {
            let token_to_revoke = if !rec.refresh_token.trim().is_empty() {
                rec.refresh_token
            } else {
                rec.access_token
            };
            if !token_to_revoke.trim().is_empty() && !rec.client_id.trim().is_empty() {
                let form = [
                    ("token", token_to_revoke.as_str()),
                    ("client_id", rec.client_id.as_str()),
                ];
                let _ = http
                    .post(&self.endpoints.revoke_url)
                    .timeout(OAUTH_REVOKE_TIMEOUT)
                    .form(&form)
                    .send()
                    .await;
            }
        }
        Ok(deleted)
    }

    fn provider_refresh_lock(&self, provider_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.refresh_locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(provider_id.to_owned())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    async fn finish_flow_with_params(
        &self,
        http: &reqwest::Client,
        store: &LlmStore,
        flow_id: &str,
        params: &HashMap<String, String>,
    ) -> Result<OAuthFlowSnapshot, LlmError> {
        let snapshot_flow = {
            let mut flows = self.flows.lock().unwrap_or_else(|e| e.into_inner());
            let Some(flow) = flows.get_mut(flow_id) else {
                return Err(LlmError::InvalidConfig(
                    "找不到该登录会话，可能已过期，请重新点击登录。".to_owned(),
                ));
            };
            if flow.status != OAuthFlowStatus::Pending {
                return Ok(flow.snapshot());
            }
            if Instant::now() >= flow.expires_at {
                flow.status = OAuthFlowStatus::Expired;
                flow.error = Some("登录已超时，请重新点击登录。".to_owned());
                let _ = flow.shutdown_tx.send(true);
                return Ok(flow.snapshot());
            }
            flow.clone()
        };

        // Check CSRF state first.
        let returned_state = params.get("state").map(String::as_str).unwrap_or("");
        if returned_state != snapshot_flow.state {
            return Err(LlmError::InvalidConfig(
                "回调 state 校验失败，请确认粘贴的是本次登录生成的回调链接。".to_owned(),
            ));
        }

        // Check OAuth error response from authorization page.
        if let Some(err_code) = params.get("error").filter(|s| !s.trim().is_empty()) {
            let desc = params
                .get("error_description")
                .map(String::as_str)
                .unwrap_or("")
                .trim();
            let message = if desc.is_empty() {
                format!("OpenAI 授权未完成：{err_code}")
            } else {
                format!("OpenAI 授权未完成：{err_code}（{desc}）")
            };
            let snap = self.mark_flow_failed(flow_id, message);
            return Ok(snap);
        }

        let code = params
            .get("code")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                LlmError::InvalidConfig("回调链接缺少 code 参数，请复制完整回调 URL。".to_owned())
            })?;

        let callback_client_id = params
            .get("client_id")
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let callback_scope = params
            .get("scope")
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        let exchange_client_id = callback_client_id
            .clone()
            .unwrap_or_else(|| snapshot_flow.requested_client_id.clone());

        if exchange_client_id == OPENAI_DYNAMIC_CLIENT_ID {
            let msg = "OpenAI 回调未返回动态签发的 client_id，请重试登录。".to_owned();
            return Ok(self.mark_flow_failed(flow_id, msg));
        }

        match self
            .exchange_code_request(
                http,
                &snapshot_flow,
                code,
                &exchange_client_id,
                callback_scope.as_deref(),
            )
            .await
        {
            Ok(record) => {
                if !record.has_direct_usage() {
                    let msg = "已登录 OpenAI 账号，但未获得 ChatGPT 订阅额度使用权限（缺少 chatgpt.tokens.use.direct）。请确认账号拥有 Plus / Pro / Team / Enterprise 订阅，并在授权页面勾选允许使用 ChatGPT 额度后重试。".to_owned();
                    return Ok(self.mark_flow_failed(flow_id, msg));
                }

                // Persist OAuth credentials and auto-upsert the OpenAI provider row so it is
                // immediately ready for model scan, connection test, and chat.
                store.upsert_provider_oauth(&record)?;
                upsert_oauth_provider_row(store, &snapshot_flow)?;

                let summary = record.public_summary();
                let mut flows = self.flows.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(flow) = flows.get_mut(flow_id) {
                    flow.status = OAuthFlowStatus::Succeeded;
                    flow.error = None;
                    flow.oauth = Some(summary);
                    let _ = flow.shutdown_tx.send(true);
                    Ok(flow.snapshot())
                } else {
                    Ok(OAuthFlowSnapshot {
                        flow_id: flow_id.to_owned(),
                        provider_id: snapshot_flow.provider_id,
                        status: OAuthFlowStatus::Succeeded,
                        error: None,
                        oauth: Some(summary),
                        base_url: Some(snapshot_flow.base_url),
                        default_protocol: Some(snapshot_flow.default_protocol),
                    })
                }
            }
            Err(err) => {
                let snap = self.mark_flow_failed(flow_id, err.to_string());
                Ok(snap)
            }
        }
    }

    fn mark_flow_failed(&self, flow_id: &str, message: String) -> OAuthFlowSnapshot {
        let mut flows = self.flows.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(flow) = flows.get_mut(flow_id) {
            flow.status = OAuthFlowStatus::Failed;
            flow.error = Some(message);
            let _ = flow.shutdown_tx.send(true);
            flow.snapshot()
        } else {
            OAuthFlowSnapshot {
                flow_id: flow_id.to_owned(),
                provider_id: String::new(),
                status: OAuthFlowStatus::Failed,
                error: Some(message),
                oauth: None,
                base_url: None,
                default_protocol: None,
            }
        }
    }

    async fn exchange_code_request(
        &self,
        http: &reqwest::Client,
        flow: &PendingOAuthFlow,
        code: &str,
        client_id: &str,
        callback_scope: Option<&str>,
    ) -> Result<ProviderOAuthRecord, LlmError> {
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", flow.redirect_uri.as_str()),
            ("client_id", client_id),
            ("code_verifier", flow.code_verifier.as_str()),
            ("resource", self.endpoints.resource.as_str()),
        ];

        let resp = http
            .post(&self.endpoints.token_url)
            .header("Accept", "application/json")
            .timeout(OAUTH_HTTP_TIMEOUT)
            .form(&form)
            .send()
            .await
            .map_err(|e| LlmError::StreamError(format!("请求 OpenAI Token 端点失败：{e}")))?;

        let status = resp.status();
        let body_text = resp
            .text()
            .await
            .map_err(|e| LlmError::StreamError(format!("读取 OpenAI Token 响应失败：{e}")))?;

        if !status.is_success() {
            let detail = summarize_oauth_error(&body_text);
            return Err(LlmError::UpstreamHttp(
                status.as_u16(),
                format!("OpenAI 授权换取 Token 失败（HTTP {}）：{detail}", status.as_u16()),
            ));
        }

        let payload: TokenEndpointResponse = serde_json::from_str(&body_text).map_err(|e| {
            LlmError::StreamError(format!("解析 OpenAI Token JSON 失败：{e}"))
        })?;

        let access_token = payload.access_token.trim().to_owned();
        if access_token.is_empty() {
            return Err(LlmError::StreamError(
                "OpenAI Token 响应缺少 access_token".to_owned(),
            ));
        }

        let effective_client_id = payload
            .client_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(client_id)
            .to_owned();

        let effective_scope = payload
            .scope
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(callback_scope)
            .unwrap_or("")
            .to_owned();

        let (account_email, account_name, account_sub, id_nonce) = payload
            .id_token
            .as_deref()
            .map(parse_id_token_claims)
            .unwrap_or_default();

        if let Some(ref returned_nonce) = id_nonce {
            if returned_nonce != &flow.nonce {
                return Err(LlmError::InvalidConfig(
                    "OpenAI ID Token nonce 校验失败，已拒绝本次登录。".to_owned(),
                ));
            }
        }

        let expires_in = payload.expires_in.unwrap_or(3600).clamp(60, 86400 * 30);
        let now = Utc::now();
        Ok(ProviderOAuthRecord {
            provider_id: flow.provider_id.clone(),
            vendor: OPENAI_OAUTH_VENDOR.to_owned(),
            client_id: effective_client_id,
            access_token,
            refresh_token: payload.refresh_token.unwrap_or_default().trim().to_owned(),
            expires_at: now + chrono::Duration::seconds(expires_in as i64),
            scope: effective_scope,
            account_email,
            account_name,
            account_sub,
            updated_at: now,
        })
    }

    async fn refresh_token_request(
        &self,
        http: &reqwest::Client,
        current: &ProviderOAuthRecord,
    ) -> Result<ProviderOAuthRecord, LlmError> {
        let form = [
            ("grant_type", "refresh_token"),
            ("refresh_token", current.refresh_token.as_str()),
            ("client_id", current.client_id.as_str()),
            ("resource", self.endpoints.resource.as_str()),
        ];

        let resp = http
            .post(&self.endpoints.token_url)
            .header("Accept", "application/json")
            .timeout(OAUTH_HTTP_TIMEOUT)
            .form(&form)
            .send()
            .await
            .map_err(|e| LlmError::StreamError(format!("刷新 OpenAI Token 网络失败：{e}")))?;

        let status = resp.status();
        let body_text = resp
            .text()
            .await
            .map_err(|e| LlmError::StreamError(format!("读取 OpenAI 刷新响应失败：{e}")))?;

        if !status.is_success() {
            let detail = summarize_oauth_error(&body_text);
            let lower = detail.to_ascii_lowercase();
            let auth_expired = status.as_u16() == 400
                || status.as_u16() == 401
                || lower.contains("invalid_grant")
                || lower.contains("refresh_token_invalidated")
                || lower.contains("revoked");
            if auth_expired {
                return Err(LlmError::UpstreamHttp(
                    401,
                    format!(
                        "OpenAI 登录已过期或被撤销（{detail}），请前往「设置 → 模型与引擎」重新登录 OpenAI 账号。"
                    ),
                ));
            }
            return Err(LlmError::UpstreamHttp(
                status.as_u16(),
                format!("刷新 OpenAI Token 失败（HTTP {}）：{detail}", status.as_u16()),
            ));
        }

        let payload: TokenEndpointResponse = serde_json::from_str(&body_text).map_err(|e| {
            LlmError::StreamError(format!("解析 OpenAI 刷新 Token JSON 失败：{e}"))
        })?;
        let access_token = payload.access_token.trim().to_owned();
        if access_token.is_empty() {
            return Err(LlmError::StreamError(
                "OpenAI 刷新响应缺少 access_token".to_owned(),
            ));
        }

        let new_refresh = payload
            .refresh_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| current.refresh_token.clone());

        let new_scope = payload
            .scope
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| current.scope.clone());

        let (email, name, sub, _) = payload
            .id_token
            .as_deref()
            .map(parse_id_token_claims)
            .unwrap_or_default();

        let expires_in = payload.expires_in.unwrap_or(3600).clamp(60, 86400 * 30);
        let now = Utc::now();
        Ok(ProviderOAuthRecord {
            provider_id: current.provider_id.clone(),
            vendor: current.vendor.clone(),
            client_id: payload
                .client_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| current.client_id.clone()),
            access_token,
            refresh_token: new_refresh,
            expires_at: now + chrono::Duration::seconds(expires_in as i64),
            scope: new_scope,
            account_email: email.or_else(|| current.account_email.clone()),
            account_name: name.or_else(|| current.account_name.clone()),
            account_sub: sub.or_else(|| current.account_sub.clone()),
            updated_at: now,
        })
    }
}

#[derive(Debug, Deserialize)]
struct TokenEndpointResponse {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    id_token: Option<String>,
    #[serde(default)]
    client_id: Option<String>,
}

fn upsert_oauth_provider_row(store: &LlmStore, flow: &PendingOAuthFlow) -> Result<(), LlmError> {
    let existing = store
        .list_providers()?
        .into_iter()
        .find(|p| p.id == flow.provider_id);

    let (api_key, extra_headers) = match existing {
        Some(prev) if urls_same_origin(&prev.base_url, &flow.base_url) => {
            // Clear any stale static API key? Keep empty so OAuth takes precedence cleanly,
            // while preserving user's non-auth extra_headers.
            (String::new(), prev.extra_headers)
        }
        _ => (String::new(), json!({})),
    };

    store.upsert_provider(&ProviderConfig {
        id: flow.provider_id.clone(),
        vendor: OPENAI_OAUTH_VENDOR.to_owned(),
        base_url: flow.base_url.clone(),
        api_key,
        default_protocol: flow.default_protocol,
        extra_headers,
        enabled: flow.enabled,
    })
}

async fn bind_loopback_listener(preferred_port: Option<u16>) -> Result<TcpListener, LlmError> {
    if let Some(port) = preferred_port {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)).await {
            return Ok(listener);
        }
    }
    TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| LlmError::StreamError(format!("绑定本地 OAuth 回调端口失败：{e}")))
}

async fn run_loopback_callback_server(
    manager: OpenAiOAuthManager,
    http: reqwest::Client,
    store: LlmStore,
    flow_id: String,
    listener: TcpListener,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(OAUTH_FLOW_TTL_SECS);
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        let accept_res = tokio::select! {
            biased;
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            _ = tokio::time::sleep_until(deadline) => {
                let mut flows = manager.flows.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(flow) = flows.get_mut(&flow_id) {
                    if flow.status == OAuthFlowStatus::Pending {
                        flow.status = OAuthFlowStatus::Expired;
                        flow.error = Some("登录超时，请重新点击登录。".to_owned());
                    }
                }
                break;
            }
            res = listener.accept() => res,
        };

        let Ok((stream, _peer)) = accept_res else {
            break;
        };

        let handled = handle_loopback_connection(
            stream,
            &manager,
            &http,
            &store,
            &flow_id,
        )
        .await;
        if handled {
            break;
        }
    }
}

async fn handle_loopback_connection(
    mut stream: TcpStream,
    manager: &OpenAiOAuthManager,
    http: &reqwest::Client,
    store: &LlmStore,
    flow_id: &str,
) -> bool {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 1024];
    let read_result = tokio::time::timeout(LOOPBACK_CONN_TIMEOUT, async {
        loop {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            let remaining = LOOPBACK_READ_LIMIT.saturating_sub(buf.len());
            buf.extend_from_slice(&chunk[..n.min(remaining)]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= LOOPBACK_READ_LIMIT {
                break;
            }
        }
        Ok::<(), std::io::Error>(())
    })
    .await;

    if read_result.is_err() || buf.is_empty() {
        return false;
    }

    let request_text = String::from_utf8_lossy(&buf);
    let first_line = request_text.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");

    if !method.eq_ignore_ascii_case("GET") {
        let _ = write_http_response(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            "Method Not Allowed",
        )
        .await;
        return false;
    }

    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != OPENAI_CALLBACK_PATH {
        let _ = write_http_response(
            &mut stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            "Not Found",
        )
        .await;
        return false;
    }

    let params = parse_query_pairs(query);
    let expected_state = {
        let flows = manager.flows.lock().unwrap_or_else(|e| e.into_inner());
        flows.get(flow_id).map(|f| f.state.clone())
    };
    if expected_state.as_deref() != params.get("state").map(String::as_str) {
        let html = render_callback_html(
            false,
            "授权校验失败",
            "回调 state 与当前登录会话不匹配，请回到 Astmora 重新发起登录。",
        );
        let _ = write_http_response(
            &mut stream,
            "400 Bad Request",
            "text/html; charset=utf-8",
            &html,
        )
        .await;
        return false;
    }

    match manager
        .finish_flow_with_params(http, store, flow_id, &params)
        .await
    {
        Ok(snap) if snap.status == OAuthFlowStatus::Succeeded => {
            let account = snap
                .oauth
                .as_ref()
                .and_then(|o| o.account_email.as_deref().or(o.account_name.as_deref()))
                .unwrap_or("OpenAI 账号");
            let html = render_callback_html(
                true,
                "OpenAI 账号授权成功",
                &format!("已成功连接 {account}（ChatGPT 订阅额度）。你现在可以关闭此页面并返回 Astmora。"),
            );
            let _ = write_http_response(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                &html,
            )
            .await;
            true
        }
        Ok(snap) => {
            let reason = snap
                .error
                .as_deref()
                .unwrap_or("授权未完成，请返回 Astmora 查看详情。");
            let html = render_callback_html(false, "OpenAI 授权未完成", reason);
            let _ = write_http_response(
                &mut stream,
                "400 Bad Request",
                "text/html; charset=utf-8",
                &html,
            )
            .await;
            true
        }
        Err(err) => {
            let html = render_callback_html(false, "OpenAI 授权失败", &err.to_string());
            let _ = write_http_response(
                &mut stream,
                "500 Internal Server Error",
                "text/html; charset=utf-8",
                &html,
            )
            .await;
            true
        }
    }
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await
}

fn render_callback_html(ok: bool, title: &str, detail: &str) -> String {
    let accent = if ok { "#16a34a" } else { "#dc2626" };
    let icon = if ok { "✓" } else { "!" };
    let safe_title = escape_html(title);
    let safe_detail = escape_html(detail);
    let auto_close = if ok {
        "<script>setTimeout(function(){try{window.close();}catch(e){}}, 1200);</script>"
    } else {
        ""
    };
    format!(
        r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{safe_title} · Astmora</title>
<style>
  body {{ margin:0; font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif; background:#0b0d10; color:#e5e7eb; display:flex; align-items:center; justify-content:center; min-height:100vh; padding:24px; box-sizing:border-box; }}
  .card {{ max-width:440px; width:100%; background:#14181f; border:1px solid #262c36; border-radius:14px; padding:28px 24px; text-align:center; box-shadow:0 12px 36px rgba(0,0,0,.45); }}
  .badge {{ width:44px; height:44px; border-radius:999px; background:{accent}22; color:{accent}; border:1px solid {accent}55; display:inline-flex; align-items:center; justify-content:center; font-size:22px; font-weight:700; margin-bottom:14px; }}
  h1 {{ margin:0 0 10px; font-size:18px; font-weight:600; color:#f9fafb; }}
  p {{ margin:0; font-size:13.5px; line-height:1.6; color:#9ca3af; word-break:break-word; }}
</style>
</head>
<body>
  <div class="card">
    <div class="badge">{icon}</div>
    <h1>{safe_title}</h1>
    <p>{safe_detail}</p>
  </div>
  {auto_close}
</body>
</html>"#
    )
}

fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn prune_stale_flows_locked(flows: &mut HashMap<String, PendingOAuthFlow>) {
    let now = Instant::now();
    flows.retain(|_, flow| {
        if flow.status == OAuthFlowStatus::Pending && now >= flow.expires_at {
            flow.status = OAuthFlowStatus::Expired;
            let _ = flow.shutdown_tx.send(true);
        }
        now.saturating_duration_since(flow.created_at) < Duration::from_secs(FLOW_RETENTION_SECS)
    });
}

#[allow(clippy::too_many_arguments)]
pub fn build_authorize_url(
    endpoints: &OpenAiOAuthEndpoints,
    client_id: &str,
    include_agent_name_hint: bool,
    ext_agent_host_id: &str,
    redirect_uri: &str,
    code_challenge: &str,
    state: &str,
    nonce: &str,
) -> String {
    let mut url = reqwest::Url::parse(&endpoints.authorize_url)
        .unwrap_or_else(|_| reqwest::Url::parse(OPENAI_AUTHORIZE_ENDPOINT).expect("valid url"));
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("client_id", client_id);
        if include_agent_name_hint && !endpoints.agent_name_hint.trim().is_empty() {
            pairs.append_pair("agent_name_hint", endpoints.agent_name_hint.trim());
        }
        pairs.append_pair("ext_agent_host_id", ext_agent_host_id);
        pairs.append_pair("response_type", "code");
        pairs.append_pair("redirect_uri", redirect_uri);
        pairs.append_pair("scope", OPENAI_OAUTH_SCOPE);
        pairs.append_pair("resource", &endpoints.resource);
        pairs.append_pair("code_challenge", code_challenge);
        pairs.append_pair("code_challenge_method", "S256");
        pairs.append_pair("state", state);
        pairs.append_pair("nonce", nonce);
    }
    url.into()
}

pub fn generate_pkce_pair() -> Result<(String, String), LlmError> {
    let verifier = generate_random_token(32)?;
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(digest);
    Ok((verifier, challenge))
}

pub fn generate_random_token(bytes_len: usize) -> Result<String, LlmError> {
    let rng = SystemRandom::new();
    let mut bytes = vec![0u8; bytes_len];
    rng.fill(&mut bytes)
        .map_err(|_| LlmError::StreamError("failed to generate secure random bytes".into()))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub fn scope_contains(scope: &str, needle: &str) -> bool {
    scope
        .split(|c: char| c.is_whitespace() || c == ',' || c == '+')
        .any(|part| part.eq_ignore_ascii_case(needle))
}

pub fn urls_same_origin(a: &str, b: &str) -> bool {
    match (reqwest::Url::parse(a.trim()), reqwest::Url::parse(b.trim())) {
        (Ok(ua), Ok(ub)) => {
            ua.scheme() == ub.scheme()
                && ua.host_str() == ub.host_str()
                && ua.port_or_known_default() == ub.port_or_known_default()
        }
        _ => false,
    }
}

pub fn parse_callback_input(raw: &str) -> Result<HashMap<String, String>, LlmError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(LlmError::InvalidConfig("回调链接不能为空。".to_owned()));
    }
    if let Ok(url) = reqwest::Url::parse(trimmed) {
        let mut map = HashMap::new();
        for (k, v) in url.query_pairs() {
            map.insert(k.into_owned(), v.into_owned());
        }
        return Ok(map);
    }
    let query = trimmed
        .split_once('?')
        .map(|(_, q)| q)
        .unwrap_or(trimmed)
        .split('#')
        .next()
        .unwrap_or("");
    let map = parse_query_pairs(query);
    if map.is_empty() {
        return Err(LlmError::InvalidConfig(
            "无法解析回调链接，请粘贴浏览器地址栏中完整的回调 URL。".to_owned(),
        ));
    }
    Ok(map)
}

fn parse_query_pairs(query: &str) -> HashMap<String, String> {
    let synthetic = format!("http://127.0.0.1/?{query}");
    let mut map = HashMap::new();
    if let Ok(url) = reqwest::Url::parse(&synthetic) {
        for (k, v) in url.query_pairs() {
            map.insert(k.into_owned(), v.into_owned());
        }
    }
    map
}

/// Extract display claims (`email`, `name`, `sub`, `nonce`) from the JWT payload of an OIDC
/// `id_token` returned directly over TLS from OpenAI's token endpoint.
pub fn parse_id_token_claims(
    id_token: &str,
) -> (Option<String>, Option<String>, Option<String>, Option<String>) {
    let Some(payload_b64) = id_token.split('.').nth(1) else {
        return (None, None, None, None);
    };
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(payload_b64.trim_end_matches('=')) else {
        return (None, None, None, None);
    };
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
        return (None, None, None, None);
    };
    let get_str = |key: &str| {
        val.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    };
    (get_str("email"), get_str("name"), get_str("sub"), get_str("nonce"))
}

fn summarize_oauth_error(body: &str) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        let code = val
            .get("error")
            .and_then(|e| e.as_str().or_else(|| e.get("code").and_then(Value::as_str)))
            .unwrap_or("");
        let desc = val
            .get("error_description")
            .and_then(Value::as_str)
            .or_else(|| {
                val.get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
            })
            .or_else(|| val.get("message").and_then(Value::as_str))
            .unwrap_or("");
        if !code.is_empty() && !desc.is_empty() {
            return format!("{code}: {desc}");
        }
        if !desc.is_empty() {
            return desc.to_owned();
        }
        if !code.is_empty() {
            return code.to_owned();
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        "empty response".to_owned()
    } else {
        trimmed.chars().take(240).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::Form, routing::post, Json, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn fake_id_token(claims: &Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).unwrap());
        format!("{header}.{payload}.sig")
    }

    #[test]
    fn pkce_pair_uses_s256_url_safe_no_pad() {
        let (verifier, challenge) = generate_pkce_pair().unwrap();
        assert!(verifier.len() >= 43);
        let expected = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        assert_eq!(challenge, expected);
        assert!(!challenge.contains('='));
    }

    #[test]
    fn authorize_url_switches_between_dynamic_registration_and_reauth() {
        let endpoints = OpenAiOAuthEndpoints {
            authorize_url: OPENAI_AUTHORIZE_ENDPOINT.into(),
            token_url: OPENAI_TOKEN_ENDPOINT.into(),
            revoke_url: OPENAI_REVOKE_ENDPOINT.into(),
            resource: OPENAI_API_RESOURCE.into(),
            agent_name_hint: "Astmora".into(),
            preferred_port: None,
        };
        let initial = build_authorize_url(
            &endpoints,
            OPENAI_DYNAMIC_CLIENT_ID,
            true,
            "urn:uuid:11111111-2222-3333-4444-555555555555",
            "http://127.0.0.1:1455/auth/callback",
            "chal123",
            "st123",
            "nn123",
        );
        let parsed = reqwest::Url::parse(&initial).unwrap();
        let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
        assert_eq!(params.get("client_id").map(String::as_str), Some("dynamic_agent_client"));
        assert_eq!(params.get("agent_name_hint").map(String::as_str), Some("Astmora"));
        assert_eq!(
            params.get("ext_agent_host_id").map(String::as_str),
            Some("urn:uuid:11111111-2222-3333-4444-555555555555")
        );
        assert_eq!(params.get("resource").map(String::as_str), Some(OPENAI_API_RESOURCE));
        assert!(scope_contains(params.get("scope").unwrap(), OPENAI_DIRECT_USAGE_SCOPE));

        let reauth = build_authorize_url(
            &endpoints,
            "oaiapp_existing",
            false,
            "urn:uuid:11111111-2222-3333-4444-555555555555",
            "http://127.0.0.1:1455/auth/callback",
            "chal123",
            "st123",
            "nn123",
        );
        let parsed_reauth = reqwest::Url::parse(&reauth).unwrap();
        let reauth_params: HashMap<String, String> = parsed_reauth.query_pairs().into_owned().collect();
        assert_eq!(reauth_params.get("client_id").map(String::as_str), Some("oaiapp_existing"));
        assert!(!reauth_params.contains_key("agent_name_hint"));
    }

    #[tokio::test]
    async fn full_loopback_pkce_flow_token_exchange_and_refresh_rotation() {
        let refresh_hits = Arc::new(AtomicUsize::new(0));
        let refresh_hits_srv = refresh_hits.clone();
        let last_nonce = Arc::new(StdMutex::new(String::new()));
        let last_nonce_srv = last_nonce.clone();

        let app = Router::new()
            .route(
                "/oauth/token",
                post(move |Form(form): Form<HashMap<String, String>>| {
                    let hits = refresh_hits_srv.clone();
                    let nonce_holder = last_nonce_srv.clone();
                    async move {
                        let grant = form.get("grant_type").cloned().unwrap_or_default();
                        if grant == "authorization_code" {
                            assert_eq!(form.get("client_id").map(String::as_str), Some("oaiapp_dyn_1"));
                            assert_eq!(form.get("code").map(String::as_str), Some("code-xyz"));
                            assert!(!form.get("code_verifier").unwrap().is_empty());
                            let nonce = nonce_holder.lock().unwrap().clone();
                            let id_tok = fake_id_token(&json!({
                                "email": "alice@example.com",
                                "name": "Alice",
                                "sub": "user-1",
                                "nonce": nonce,
                            }));
                            return Json(json!({
                                "access_token": "tok-access-1",
                                "refresh_token": "tok-refresh-1",
                                "expires_in": 3600,
                                "scope": OPENAI_OAUTH_SCOPE,
                                "id_token": id_tok,
                            }));
                        }
                        if grant == "refresh_token" {
                            hits.fetch_add(1, Ordering::SeqCst);
                            assert_eq!(form.get("refresh_token").map(String::as_str), Some("tok-refresh-1"));
                            assert_eq!(form.get("client_id").map(String::as_str), Some("oaiapp_dyn_1"));
                            return Json(json!({
                                "access_token": "tok-access-2",
                                "refresh_token": "tok-refresh-2",
                                "expires_in": 3600,
                                "scope": OPENAI_OAUTH_SCOPE,
                            }));
                        }
                        panic!("unexpected grant_type: {grant}");
                    }
                }),
            )
            .route("/oauth/revoke", post(|| async { Json(json!({ "ok": true })) }));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let endpoints = OpenAiOAuthEndpoints {
            authorize_url: format!("http://{addr}/oauth/authorize"),
            token_url: format!("http://{addr}/oauth/token"),
            revoke_url: format!("http://{addr}/oauth/revoke"),
            resource: format!("http://{addr}/v1"),
            agent_name_hint: "Astmora".into(),
            preferred_port: None,
        };
        let mgr = OpenAiOAuthManager::new(endpoints);
        let store = LlmStore::open_in_memory().unwrap();
        let http = reqwest::Client::new();

        let started = mgr
            .start_flow(
                http.clone(),
                store.clone(),
                StartOpenAiOAuthRequest {
                    provider_id: "openai".into(),
                    base_url: format!("http://{addr}/v1"),
                    default_protocol: Protocol::OpenAiResponses,
                    enabled: true,
                },
            )
            .await
            .unwrap();

        let auth_url = reqwest::Url::parse(&started.authorize_url).unwrap();
        let auth_params: HashMap<String, String> = auth_url.query_pairs().into_owned().collect();
        let state = auth_params.get("state").unwrap().clone();
        *last_nonce.lock().unwrap() = auth_params.get("nonce").unwrap().clone();

        // Simulate browser hitting the loopback callback URL.
        let callback_url = format!(
            "{}?code=code-xyz&state={state}&client_id=oaiapp_dyn_1&scope={}",
            started.redirect_uri,
            OPENAI_OAUTH_SCOPE.replace(' ', "+")
        );
        let cb_resp = http.get(&callback_url).send().await.unwrap();
        assert_eq!(cb_resp.status().as_u16(), 200);
        assert!(cb_resp.text().await.unwrap().contains("alice@example.com"));

        let snap = mgr.flow_status(&started.flow_id).unwrap();
        assert_eq!(snap.status, OAuthFlowStatus::Succeeded);
        assert_eq!(
            snap.oauth.as_ref().and_then(|o| o.account_email.as_deref()),
            Some("alice@example.com")
        );

        // Provider row was auto-upserted and token resolves without refreshing.
        let providers = store.list_providers().unwrap();
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].id, "openai");
        assert_eq!(providers[0].default_protocol, Protocol::OpenAiResponses);

        let tok1 = mgr
            .resolve_access_token(&http, &store, "openai", false)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(tok1, "tok-access-1");
        assert_eq!(refresh_hits.load(Ordering::SeqCst), 0);

        // Force refresh rotates access_token and refresh_token.
        let tok2 = mgr
            .resolve_access_token(&http, &store, "openai", true)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(tok2, "tok-access-2");
        assert_eq!(refresh_hits.load(Ordering::SeqCst), 1);
        let persisted = store.get_provider_oauth("openai").unwrap().unwrap();
        assert_eq!(persisted.refresh_token, "tok-refresh-2");
        assert_eq!(persisted.account_email.as_deref(), Some("alice@example.com"));

        // Logout clears local credentials cleanly.
        assert!(mgr.logout(&http, &store, "openai").await.unwrap());
        assert!(store.get_provider_oauth("openai").unwrap().is_none());
    }

    #[tokio::test]
    async fn rejects_login_missing_direct_plan_usage_scope() {
        let app = Router::new().route(
            "/oauth/token",
            post(|| async {
                Json(json!({
                    "access_token": "tok-identity-only",
                    "refresh_token": "tok-ref",
                    "expires_in": 3600,
                    "scope": "openid profile email offline_access",
                }))
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mgr = OpenAiOAuthManager::new(OpenAiOAuthEndpoints {
            authorize_url: format!("http://{addr}/oauth/authorize"),
            token_url: format!("http://{addr}/oauth/token"),
            revoke_url: format!("http://{addr}/oauth/revoke"),
            resource: format!("http://{addr}/v1"),
            agent_name_hint: "Astmora".into(),
            preferred_port: None,
        });
        let store = LlmStore::open_in_memory().unwrap();
        let http = reqwest::Client::new();

        let started = mgr
            .start_flow(
                http.clone(),
                store.clone(),
                StartOpenAiOAuthRequest {
                    provider_id: "openai".into(),
                    base_url: format!("http://{addr}/v1"),
                    default_protocol: Protocol::OpenAiResponses,
                    enabled: true,
                },
            )
            .await
            .unwrap();
        let state = reqwest::Url::parse(&started.authorize_url)
            .unwrap()
            .query_pairs()
            .find(|(k, _)| k == "state")
            .unwrap()
            .1
            .into_owned();
        let manual_url = format!(
            "{}?code=c1&state={state}&client_id=oaiapp_free&scope=openid+profile+email",
            started.redirect_uri
        );
        let snap = mgr
            .complete_flow_from_callback_url(&http, &store, &started.flow_id, &manual_url)
            .await
            .unwrap();
        assert_eq!(snap.status, OAuthFlowStatus::Failed);
        assert!(snap
            .error
            .unwrap_or_default()
            .contains("chatgpt.tokens.use.direct"));
        assert!(store.get_provider_oauth("openai").unwrap().is_none());
    }
}
