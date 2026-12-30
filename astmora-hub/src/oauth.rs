use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use astmora_mesh::proto::{AuthResponse, OAuthPollResponse, OAuthStartResponse};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64_URL, Engine as _};
use rand::RngCore;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use thiserror::Error;
use url::Url;

use crate::auth::{constant_time_eq_secret, sha256_hex};

pub const OAUTH_FLOW_TTL_SECS: u64 = 300;
const OAUTH_COMPLETED_RETENTION_SECS: u64 = 180;
const MAX_PENDING_OAUTH_FLOWS: usize = 10_000;
const OAUTH_HTTP_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Error)]
pub enum OAuthError {
    #[error("unsupported oauth provider: {0}")]
    UnsupportedProvider(String),
    #[error("oauth provider '{0}' is not configured on this hub")]
    NotConfigured(String),
    #[error("invalid or expired oauth state")]
    InvalidState,
    #[error("too many pending oauth flows; retry shortly")]
    TooManyFlows,
    #[error("oauth token exchange failed: {0}")]
    TokenExchange(String),
    #[error("oauth profile fetch failed: {0}")]
    ProfileFetch(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OAuthProvider {
    Google,
    Github,
}

impl OAuthProvider {
    pub fn parse(raw: &str) -> Result<Self, OAuthError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "google" => Ok(Self::Google),
            "github" => Ok(Self::Github),
            other => Err(OAuthError::UnsupportedProvider(other.to_owned())),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Github => "github",
        }
    }
}

#[derive(Clone, Debug)]
pub struct GoogleOAuthConfig {
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: String,
    pub auth_url: String,
    pub token_url: String,
    pub userinfo_url: String,
}

#[derive(Clone, Debug)]
pub struct GithubOAuthConfig {
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: String,
    pub auth_url: String,
    pub token_url: String,
    pub userinfo_url: String,
    pub emails_url: String,
}

#[derive(Clone, Debug, Default)]
pub struct OAuthConfig {
    pub google: Option<GoogleOAuthConfig>,
    pub github: Option<GithubOAuthConfig>,
}

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

impl OAuthConfig {
    pub fn from_env(public_hub_url: &str) -> Self {
        let base = public_hub_url.trim_end_matches('/');

        let google = match (
            env_non_empty("ASTMORA_HUB_GOOGLE_CLIENT_ID"),
            env_non_empty("ASTMORA_HUB_GOOGLE_CLIENT_SECRET"),
        ) {
            (Some(client_id), Some(client_secret)) => Some(GoogleOAuthConfig {
                client_id,
                client_secret,
                redirect_uri: env_non_empty("ASTMORA_HUB_GOOGLE_REDIRECT_URI")
                    .unwrap_or_else(|| format!("{base}/api/v1/auth/oauth/google/callback")),
                auth_url: env_non_empty("ASTMORA_HUB_GOOGLE_AUTH_URL")
                    .unwrap_or_else(|| "https://accounts.google.com/o/oauth2/v2/auth".to_owned()),
                token_url: env_non_empty("ASTMORA_HUB_GOOGLE_TOKEN_URL")
                    .unwrap_or_else(|| "https://oauth2.googleapis.com/token".to_owned()),
                userinfo_url: env_non_empty("ASTMORA_HUB_GOOGLE_USERINFO_URL")
                    .unwrap_or_else(|| "https://openidconnect.googleapis.com/v1/userinfo".to_owned()),
            }),
            _ => None,
        };

        let github = match (
            env_non_empty("ASTMORA_HUB_GITHUB_CLIENT_ID"),
            env_non_empty("ASTMORA_HUB_GITHUB_CLIENT_SECRET"),
        ) {
            (Some(client_id), Some(client_secret)) => Some(GithubOAuthConfig {
                client_id,
                client_secret,
                redirect_uri: env_non_empty("ASTMORA_HUB_GITHUB_REDIRECT_URI")
                    .unwrap_or_else(|| format!("{base}/api/v1/auth/oauth/github/callback")),
                auth_url: env_non_empty("ASTMORA_HUB_GITHUB_AUTH_URL")
                    .unwrap_or_else(|| "https://github.com/login/oauth/authorize".to_owned()),
                token_url: env_non_empty("ASTMORA_HUB_GITHUB_TOKEN_URL")
                    .unwrap_or_else(|| "https://github.com/login/oauth/access_token".to_owned()),
                userinfo_url: env_non_empty("ASTMORA_HUB_GITHUB_USERINFO_URL")
                    .unwrap_or_else(|| "https://api.github.com/user".to_owned()),
                emails_url: env_non_empty("ASTMORA_HUB_GITHUB_EMAILS_URL")
                    .unwrap_or_else(|| "https://api.github.com/user/emails".to_owned()),
            }),
            _ => None,
        };

        Self { google, github }
    }
}

#[derive(Clone, Debug)]
pub struct OAuthUserProfile {
    pub provider: OAuthProvider,
    pub provider_user_id: String,
    pub email: Option<String>,
    pub email_verified: bool,
    pub preferred_handle: Option<String>,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Clone)]
enum FlowStatus {
    Pending,
    Completed(AuthResponse),
    Failed(String),
}

struct OAuthFlowRecord {
    provider: OAuthProvider,
    state: String,
    code_verifier: String,
    poll_secret_hash: String,
    status: FlowStatus,
    expires_at: Instant,
}

#[derive(Default)]
struct OAuthFlowInner {
    by_poll_id: HashMap<String, OAuthFlowRecord>,
    poll_id_by_state: HashMap<String, String>,
}

impl OAuthFlowInner {
    fn prune(&mut self, now: Instant) {
        let expired_polls: Vec<String> = self
            .by_poll_id
            .iter()
            .filter_map(|(pid, rec)| (rec.expires_at <= now).then(|| pid.clone()))
            .collect();
        for pid in expired_polls {
            if let Some(rec) = self.by_poll_id.remove(&pid) {
                self.poll_id_by_state.remove(&rec.state);
            }
        }
    }
}

#[derive(Clone)]
pub struct OAuthService {
    config: OAuthConfig,
    flows: Arc<Mutex<OAuthFlowInner>>,
    http: reqwest::Client,
}

impl OAuthService {
    pub fn new(config: OAuthConfig) -> Self {
        let http = reqwest::Client::builder()
            .timeout(OAUTH_HTTP_TIMEOUT)
            .user_agent("astmora-hub/0.1")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            config,
            flows: Arc::new(Mutex::new(OAuthFlowInner::default())),
            http,
        }
    }

    pub fn google_enabled(&self) -> bool {
        self.config.google.is_some()
    }

    pub fn github_enabled(&self) -> bool {
        self.config.github.is_some()
    }

    pub fn start_flow(&self, provider: OAuthProvider) -> Result<OAuthStartResponse, OAuthError> {
        let state = random_url_token(24);
        let code_verifier = random_url_token(32);
        let code_challenge = B64_URL.encode(Sha256::digest(code_verifier.as_bytes()));
        let poll_id = random_url_token(18);
        let poll_secret = random_url_token(24);
        let poll_secret_hash = sha256_hex(&poll_secret);

        let auth_url = match provider {
            OAuthProvider::Google => {
                let cfg = self
                    .config
                    .google
                    .as_ref()
                    .ok_or_else(|| OAuthError::NotConfigured("google".into()))?;
                let mut u = Url::parse(&cfg.auth_url)
                    .map_err(|e| OAuthError::TokenExchange(format!("invalid google auth url: {e}")))?;
                u.query_pairs_mut()
                    .append_pair("client_id", &cfg.client_id)
                    .append_pair("redirect_uri", &cfg.redirect_uri)
                    .append_pair("response_type", "code")
                    .append_pair("scope", "openid email profile")
                    .append_pair("state", &state)
                    .append_pair("code_challenge", &code_challenge)
                    .append_pair("code_challenge_method", "S256")
                    .append_pair("prompt", "select_account");
                u.to_string()
            }
            OAuthProvider::Github => {
                let cfg = self
                    .config
                    .github
                    .as_ref()
                    .ok_or_else(|| OAuthError::NotConfigured("github".into()))?;
                let mut u = Url::parse(&cfg.auth_url)
                    .map_err(|e| OAuthError::TokenExchange(format!("invalid github auth url: {e}")))?;
                u.query_pairs_mut()
                    .append_pair("client_id", &cfg.client_id)
                    .append_pair("redirect_uri", &cfg.redirect_uri)
                    .append_pair("scope", "read:user user:email")
                    .append_pair("state", &state);
                u.to_string()
            }
        };

        let now = Instant::now();
        {
            let mut guard = self.flows.lock().unwrap_or_else(|e| e.into_inner());
            guard.prune(now);
            if guard.by_poll_id.len() >= MAX_PENDING_OAUTH_FLOWS {
                return Err(OAuthError::TooManyFlows);
            }
            guard.poll_id_by_state.insert(state.clone(), poll_id.clone());
            guard.by_poll_id.insert(
                poll_id.clone(),
                OAuthFlowRecord {
                    provider,
                    state,
                    code_verifier,
                    poll_secret_hash,
                    status: FlowStatus::Pending,
                    expires_at: now + Duration::from_secs(OAUTH_FLOW_TTL_SECS),
                },
            );
        }

        Ok(OAuthStartResponse {
            provider: provider.as_str().to_owned(),
            auth_url,
            poll_id,
            poll_secret,
            expires_in_secs: OAUTH_FLOW_TTL_SECS,
        })
    }

    /// Consumes the single-use `state` mapping and returns `(poll_id, code_verifier)` so the
    /// callback handler can exchange the authorization code with the upstream OAuth provider.
    pub fn take_state_for_callback(
        &self,
        provider: OAuthProvider,
        state: &str,
    ) -> Result<(String, String), OAuthError> {
        let now = Instant::now();
        let mut guard = self.flows.lock().unwrap_or_else(|e| e.into_inner());
        guard.prune(now);
        let Some(poll_id) = guard.poll_id_by_state.remove(state) else {
            return Err(OAuthError::InvalidState);
        };
        let Some(rec) = guard.by_poll_id.get(&poll_id) else {
            return Err(OAuthError::InvalidState);
        };
        if rec.provider != provider || rec.expires_at <= now {
            guard.by_poll_id.remove(&poll_id);
            return Err(OAuthError::InvalidState);
        }
        Ok((poll_id, rec.code_verifier.clone()))
    }

    pub fn complete_flow(&self, poll_id: &str, auth: AuthResponse) {
        let now = Instant::now();
        let mut guard = self.flows.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rec) = guard.by_poll_id.get_mut(poll_id) {
            rec.status = FlowStatus::Completed(auth);
            rec.expires_at = now + Duration::from_secs(OAUTH_COMPLETED_RETENTION_SECS);
        }
    }

    pub fn fail_flow(&self, poll_id: &str, message: String) {
        let now = Instant::now();
        let mut guard = self.flows.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rec) = guard.by_poll_id.get_mut(poll_id) {
            rec.status = FlowStatus::Failed(message);
            rec.expires_at = now + Duration::from_secs(OAUTH_COMPLETED_RETENTION_SECS);
        }
    }

    pub fn poll_flow(&self, poll_id: &str, poll_secret: &str) -> OAuthPollResponse {
        let now = Instant::now();
        let mut guard = self.flows.lock().unwrap_or_else(|e| e.into_inner());
        guard.prune(now);
        let provided_hash = sha256_hex(poll_secret);
        let Some(rec) = guard.by_poll_id.get(poll_id) else {
            return OAuthPollResponse {
                status: "expired".into(),
                auth: None,
                error: Some("OAuth 登录会话已过期或不存在，请重新发起登录".into()),
            };
        };
        if !constant_time_eq_secret(&provided_hash, &rec.poll_secret_hash) {
            return OAuthPollResponse {
                status: "expired".into(),
                auth: None,
                error: Some("invalid oauth poll credentials".into()),
            };
        }
        match &rec.status {
            FlowStatus::Pending => OAuthPollResponse {
                status: "pending".into(),
                auth: None,
                error: None,
            },
            FlowStatus::Completed(_) => {
                let removed = guard.by_poll_id.remove(poll_id);
                if let Some(r) = removed {
                    guard.poll_id_by_state.remove(&r.state);
                    if let FlowStatus::Completed(auth) = r.status {
                        return OAuthPollResponse {
                            status: "completed".into(),
                            auth: Some(auth),
                            error: None,
                        };
                    }
                }
                OAuthPollResponse {
                    status: "expired".into(),
                    auth: None,
                    error: None,
                }
            }
            FlowStatus::Failed(_) => {
                let removed = guard.by_poll_id.remove(poll_id);
                let err_msg = removed.and_then(|r| {
                    guard.poll_id_by_state.remove(&r.state);
                    match r.status {
                        FlowStatus::Failed(m) => Some(m),
                        _ => None,
                    }
                });
                OAuthPollResponse {
                    status: "failed".into(),
                    auth: None,
                    error: err_msg.or_else(|| Some("第三方登录失败".into())),
                }
            }
        }
    }

    pub async fn exchange_code_for_profile(
        &self,
        provider: OAuthProvider,
        code: &str,
        code_verifier: &str,
    ) -> Result<OAuthUserProfile, OAuthError> {
        match provider {
            OAuthProvider::Google => self.exchange_google(code, code_verifier).await,
            OAuthProvider::Github => self.exchange_github(code).await,
        }
    }

    async fn exchange_google(
        &self,
        code: &str,
        code_verifier: &str,
    ) -> Result<OAuthUserProfile, OAuthError> {
        let cfg = self
            .config
            .google
            .as_ref()
            .ok_or_else(|| OAuthError::NotConfigured("google".into()))?;
        #[derive(Deserialize)]
        struct GoogleTokenResp {
            access_token: Option<String>,
            error: Option<String>,
            error_description: Option<String>,
        }
        let token_resp = self
            .http
            .post(&cfg.token_url)
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("client_id", cfg.client_id.as_str()),
                ("client_secret", cfg.client_secret.as_str()),
                ("redirect_uri", cfg.redirect_uri.as_str()),
                ("code_verifier", code_verifier),
            ])
            .send()
            .await
            .map_err(|e| OAuthError::TokenExchange(format!("google token request failed: {e}")))?;
        let status = token_resp.status();
        let body: GoogleTokenResp = token_resp
            .json()
            .await
            .map_err(|e| OAuthError::TokenExchange(format!("parse google token response: {e}")))?;
        let Some(access_token) = body.access_token.filter(|s| !s.trim().is_empty()) else {
            let reason = body
                .error_description
                .or(body.error)
                .unwrap_or_else(|| format!("HTTP {status}"));
            return Err(OAuthError::TokenExchange(format!("google: {reason}")));
        };

        #[derive(Deserialize)]
        struct GoogleUserInfo {
            sub: String,
            email: Option<String>,
            #[serde(default)]
            email_verified: bool,
            name: Option<String>,
            picture: Option<String>,
        }
        let info_resp = self
            .http
            .get(&cfg.userinfo_url)
            .bearer_auth(&access_token)
            .send()
            .await
            .map_err(|e| OAuthError::ProfileFetch(format!("google userinfo request failed: {e}")))?;
        if !info_resp.status().is_success() {
            return Err(OAuthError::ProfileFetch(format!(
                "google userinfo returned HTTP {}",
                info_resp.status()
            )));
        }
        let info: GoogleUserInfo = info_resp
            .json()
            .await
            .map_err(|e| OAuthError::ProfileFetch(format!("parse google userinfo: {e}")))?;
        let email = info
            .email
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| !e.is_empty());
        let preferred_handle = email
            .as_deref()
            .and_then(|e| e.split('@').next())
            .map(str::to_owned)
            .or_else(|| info.name.clone());
        Ok(OAuthUserProfile {
            provider: OAuthProvider::Google,
            provider_user_id: info.sub,
            email,
            email_verified: info.email_verified,
            preferred_handle,
            display_name: info.name,
            avatar_url: info.picture,
        })
    }

    async fn exchange_github(&self, code: &str) -> Result<OAuthUserProfile, OAuthError> {
        let cfg = self
            .config
            .github
            .as_ref()
            .ok_or_else(|| OAuthError::NotConfigured("github".into()))?;
        #[derive(Deserialize)]
        struct GithubTokenResp {
            access_token: Option<String>,
            error: Option<String>,
            error_description: Option<String>,
        }
        let token_resp = self
            .http
            .post(&cfg.token_url)
            .header(reqwest::header::ACCEPT, "application/json")
            .form(&[
                ("client_id", cfg.client_id.as_str()),
                ("client_secret", cfg.client_secret.as_str()),
                ("code", code),
                ("redirect_uri", cfg.redirect_uri.as_str()),
            ])
            .send()
            .await
            .map_err(|e| OAuthError::TokenExchange(format!("github token request failed: {e}")))?;
        let status = token_resp.status();
        let body: GithubTokenResp = token_resp
            .json()
            .await
            .map_err(|e| OAuthError::TokenExchange(format!("parse github token response: {e}")))?;
        let Some(access_token) = body.access_token.filter(|s| !s.trim().is_empty()) else {
            let reason = body
                .error_description
                .or(body.error)
                .unwrap_or_else(|| format!("HTTP {status}"));
            return Err(OAuthError::TokenExchange(format!("github: {reason}")));
        };

        #[derive(Deserialize)]
        struct GithubUser {
            id: i64,
            login: String,
            name: Option<String>,
            email: Option<String>,
            avatar_url: Option<String>,
        }
        let user_resp = self
            .http
            .get(&cfg.userinfo_url)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .bearer_auth(&access_token)
            .send()
            .await
            .map_err(|e| OAuthError::ProfileFetch(format!("github user request failed: {e}")))?;
        if !user_resp.status().is_success() {
            return Err(OAuthError::ProfileFetch(format!(
                "github user returned HTTP {}",
                user_resp.status()
            )));
        }
        let user: GithubUser = user_resp
            .json()
            .await
            .map_err(|e| OAuthError::ProfileFetch(format!("parse github user: {e}")))?;

        #[derive(Deserialize)]
        struct GithubEmail {
            email: String,
            primary: bool,
            verified: bool,
        }
        let mut resolved_email: Option<String> = None;
        let mut email_verified = false;
        if let Ok(emails_resp) = self
            .http
            .get(&cfg.emails_url)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .bearer_auth(&access_token)
            .send()
            .await
        {
            if emails_resp.status().is_success() {
                if let Ok(emails) = emails_resp.json::<Vec<GithubEmail>>().await {
                    if let Some(primary) = emails.iter().find(|e| e.primary && e.verified) {
                        resolved_email = Some(primary.email.trim().to_ascii_lowercase());
                        email_verified = true;
                    } else if let Some(any_verified) = emails.iter().find(|e| e.verified) {
                        resolved_email = Some(any_verified.email.trim().to_ascii_lowercase());
                        email_verified = true;
                    }
                }
            }
        }
        if resolved_email.is_none() {
            resolved_email = user
                .email
                .map(|e| e.trim().to_ascii_lowercase())
                .filter(|e| !e.is_empty());
        }

        Ok(OAuthUserProfile {
            provider: OAuthProvider::Github,
            provider_user_id: user.id.to_string(),
            email: resolved_email,
            email_verified,
            preferred_handle: Some(user.login.clone()),
            display_name: user.name.filter(|s| !s.trim().is_empty()).or(Some(user.login)),
            avatar_url: user.avatar_url,
        })
    }
}

fn random_url_token(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    B64_URL.encode(&buf)
}

pub fn render_oauth_callback_html(success: bool, title: &str, detail: &str) -> String {
    let escaped_title = html_escape(title);
    let escaped_detail = html_escape(detail);
    let accent = if success { "#34d399" } else { "#fb7185" };
    let icon = if success { "✓" } else { "✕" };
    let auto_close = if success {
        "<script>setTimeout(function(){try{window.close();}catch(e){}}, 1800);</script>"
    } else {
        ""
    };
    format!(
        r##"<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>{escaped_title} - Astmora</title>
<style>
  body {{ margin:0; min-height:100vh; display:flex; align-items:center; justify-content:center;
    font-family:"Inter",-apple-system,BlinkMacSystemFont,"PingFang SC","Microsoft YaHei",sans-serif;
    background:radial-gradient(ellipse 64% 40% at 50% -4%, rgba(52,211,153,.09), transparent 72%), #131211;
    color:#faf9f6; padding:24px; box-sizing:border-box; -webkit-font-smoothing:antialiased; }}
  .card {{ max-width:420px; width:100%; background:#1a1918; border:1px solid rgba(255,255,255,.1);
    border-radius:20px; padding:34px 28px; text-align:center;
    box-shadow:0 28px 80px -16px rgba(0,0,0,.72); }}
  .brand {{ display:inline-flex; align-items:center; gap:8px; margin-bottom:20px;
    font-size:13px; font-weight:600; color:#a1a09a; }}
  .badge {{ width:52px; height:52px; border-radius:16px; margin:0 auto 18px;
    display:flex; align-items:center; justify-content:center; font-size:24px; font-weight:700;
    background:{accent}1a; color:{accent}; border:1px solid {accent}44; }}
  h1 {{ margin:0 0 8px; font-size:19px; font-weight:600; letter-spacing:-0.01em; }}
  p {{ margin:0; font-size:13px; line-height:1.65; color:#a1a09a; }}
</style>
</head>
<body>
  <div class="card">
    <div class="brand">
      <svg width="16" height="16" viewBox="0 0 24 24" fill="#34d399" aria-hidden="true">
        <path d="M 11.64,2.14 Q 12.00,1.93 12.36,2.14 L 19.32,6.16 Q 20.23,6.68 19.32,7.20 L 15.44,9.44 Q 15.23,9.57 15.02,9.44 L 12.21,7.82 Q 12.00,7.70 11.79,7.82 L 8.98,9.44 Q 8.77,9.57 8.56,9.44 L 4.68,7.20 Q 3.77,6.68 4.68,6.16 Z" />
        <path d="M 3.41,17.65 Q 3.04,17.44 3.04,17.02 L 3.04,8.98 Q 3.04,7.94 3.95,8.46 L 7.83,10.71 Q 8.04,10.83 8.04,11.07 L 8.04,14.31 Q 8.04,14.56 8.25,14.68 L 11.06,16.30 Q 11.27,16.42 11.27,16.66 L 11.27,21.15 Q 11.27,22.19 10.37,21.67 Z" />
        <path d="M 20.96,17.02 Q 20.96,17.44 20.59,17.65 L 13.63,21.67 Q 12.73,22.19 12.73,21.15 L 12.73,16.66 Q 12.73,16.42 12.94,16.30 L 15.75,14.68 Q 15.96,14.56 15.96,14.31 L 15.96,11.07 Q 15.96,10.83 16.17,10.71 L 20.05,8.46 Q 20.96,7.94 20.96,8.98 Z" />
        <path d="M 11.76,9.40 Q 12.00,9.26 12.24,9.40 L 14.36,10.63 Q 14.60,10.77 14.60,11.05 L 14.60,13.50 Q 14.60,13.77 14.36,13.91 L 12.24,15.14 Q 12.00,15.28 11.76,15.14 L 9.64,13.91 Q 9.40,13.77 9.40,13.50 L 9.40,11.05 Q 9.40,10.77 9.64,10.63 Z" />
      </svg>
      <span>Astmora Hub</span>
    </div>
    <div class="badge">{icon}</div>
    <h1>{escaped_title}</h1>
    <p>{escaped_detail}</p>
  </div>
  {auto_close}
</body>
</html>"##
    )
}

fn html_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
