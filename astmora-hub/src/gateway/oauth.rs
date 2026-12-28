//! 设备码登录和凭证导入。
//! 访问令牌和 device_auth_id 只留在服务端，写进 0600 文件后接口只返回路径。

use crate::gateway::accounts::{
    self, chatgpt_account_id, form_escape, DEFAULT_CLIENT_ID, DEFAULT_TOKEN_ENDPOINT,
    OPENAI_CLIENT_ID,
};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_BODY: usize = 256 * 1024;
const LOGIN_TTL: Duration = Duration::from_secs(10 * 60);
const CODEX_DEVICE_TTL: Duration = Duration::from_secs(15 * 60);
const GROK_SCOPE: &str = "openid profile email offline_access grok-cli:access api:access conversations:read conversations:write";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
pub struct OauthLogin {
    inner: tokio::sync::Mutex<Inner>,
    min_poll: Duration,
}

struct Inner {
    sessions: HashMap<String, Session>,
}

struct Session {
    created: Instant,
    deadline: Instant,
    status: Status,
}

enum Status {
    Pending,
    Ready(String),
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginProfile {
    GrokCli,
    OpenAiCodex,
}

impl LoginProfile {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "grok_cli" => Some(Self::GrokCli),
            "openai_codex" => Some(Self::OpenAiCodex),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct LoginEndpoints {
    pub device_url: String,
    pub token_url: String,
    /// ChatGPT Codex 设备码登录的发行方，例如 https://auth.openai.com。
    pub codex_issuer: String,
}

impl LoginEndpoints {
    pub fn live() -> Self {
        Self {
            device_url: "https://auth.x.ai/oauth2/device/code".into(),
            token_url: DEFAULT_TOKEN_ENDPOINT.into(),
            codex_issuer: "https://auth.openai.com".into(),
        }
    }

    fn codex_base(&self) -> String {
        self.codex_issuer.trim_end_matches('/').to_string()
    }

    fn codex_user_code_url(&self) -> String {
        format!("{}/api/accounts/deviceauth/usercode", self.codex_base())
    }

    fn codex_poll_url(&self) -> String {
        format!("{}/api/accounts/deviceauth/token", self.codex_base())
    }

    fn codex_exchange_url(&self) -> String {
        format!("{}/oauth/token", self.codex_base())
    }

    fn codex_device_redirect(&self) -> String {
        format!("{}/deviceauth/callback", self.codex_base())
    }

    fn codex_verification_url(&self) -> String {
        format!("{}/codex/device", self.codex_base())
    }
}

#[derive(Debug)]
pub struct StartedLogin {
    pub id: String,
    pub url: String,
    pub user_code: Option<String>,
}

pub enum LoginStatus {
    Missing,
    Pending,
    Ready { path: String },
    Failed { error: String },
}

struct DeviceCode {
    device_code: String,
    user_code: String,
    verification_uri_complete: Option<String>,
    interval: u64,
    expires_in: u64,
}

enum Poll {
    Pending,
    SlowDown,
    Retry,
    Tokens(Value),
    Fatal(String),
}

impl OauthLogin {
    pub fn new() -> Self {
        Self::with_min_poll(Duration::from_secs(1))
    }

    pub fn with_min_poll(min_poll: Duration) -> Self {
        Self {
            inner: tokio::sync::Mutex::new(Inner {
                sessions: HashMap::new(),
            }),
            min_poll,
        }
    }

    pub async fn start(
        self: &Arc<Self>,
        client: reqwest::Client,
        config_dir: &Path,
        profile: LoginProfile,
        endpoints: LoginEndpoints,
    ) -> anyhow::Result<StartedLogin> {
        anyhow::ensure!(
            allowed_endpoint(&endpoints.device_url)
                && allowed_endpoint(&endpoints.token_url)
                && allowed_endpoint(&endpoints.codex_issuer),
            "login endpoint rejected"
        );
        match profile {
            LoginProfile::GrokCli => self.start_grok(client, config_dir, endpoints).await,
            LoginProfile::OpenAiCodex => self.start_codex(client, config_dir, endpoints).await,
        }
    }

    pub async fn status(&self, id: &str) -> LoginStatus {
        if !is_session_id(id) {
            return LoginStatus::Missing;
        }
        let mut inner = self.inner.lock().await;
        sweep(&mut inner);
        let Some(session) = inner.sessions.get_mut(id) else {
            return LoginStatus::Missing;
        };
        if matches!(session.status, Status::Pending) && Instant::now() >= session.deadline {
            session.status = Status::Failed("login timed out".into());
        }
        match &session.status {
            Status::Pending => LoginStatus::Pending,
            Status::Ready(path) => LoginStatus::Ready { path: path.clone() },
            Status::Failed(error) => LoginStatus::Failed {
                error: error.clone(),
            },
        }
    }

    /// 关闭未完成的登录。已经写好的凭证文件保留。
    pub async fn cancel(&self, id: &str) {
        if !is_session_id(id) {
            return;
        }
        let mut inner = self.inner.lock().await;
        if let Some(session) = inner.sessions.get_mut(id) {
            if matches!(session.status, Status::Pending) {
                session.status = Status::Failed("login was cancelled".into());
            }
        }
    }

    async fn start_grok(
        self: &Arc<Self>,
        client: reqwest::Client,
        config_dir: &Path,
        endpoints: LoginEndpoints,
    ) -> anyhow::Result<StartedLogin> {
        let device = request_device_code(&client, &endpoints.device_url).await?;
        let id = random_hex(16);
        let url = verification_url(
            &device.user_code,
            device.verification_uri_complete.as_deref(),
        );
        let wait = if device.interval == 0 {
            self.min_poll
        } else {
            Duration::from_secs(device.interval).max(self.min_poll)
        };
        let deadline =
            Instant::now() + Duration::from_secs(device.expires_in.clamp(30, LOGIN_TTL.as_secs()));
        {
            let mut inner = self.inner.lock().await;
            sweep(&mut inner);
            inner.sessions.insert(
                id.clone(),
                Session {
                    created: Instant::now(),
                    deadline,
                    status: Status::Pending,
                },
            );
        }
        let login = Arc::clone(self);
        let config_dir = config_dir.to_path_buf();
        let token_url = endpoints.token_url;
        let device_code = device.device_code;
        let session_id = id.clone();
        tokio::spawn(async move {
            poll_grok(
                PollContext {
                    login,
                    client,
                    config_dir,
                    id: session_id,
                    wait,
                    deadline,
                },
                device_code,
                token_url,
            )
            .await;
        });
        Ok(StartedLogin {
            id,
            url,
            user_code: Some(device.user_code),
        })
    }

    async fn start_codex(
        self: &Arc<Self>,
        client: reqwest::Client,
        config_dir: &Path,
        endpoints: LoginEndpoints,
    ) -> anyhow::Result<StartedLogin> {
        let device = request_codex_user_code(&client, &endpoints.codex_user_code_url()).await?;
        let id = random_hex(16);
        let url = endpoints.codex_verification_url();
        anyhow::ensure!(allowed_endpoint(&url), "login endpoint rejected");
        let wait = if device.interval == 0 {
            self.min_poll
        } else {
            Duration::from_secs(device.interval).max(self.min_poll)
        };
        let deadline = Instant::now() + CODEX_DEVICE_TTL;
        {
            let mut inner = self.inner.lock().await;
            sweep(&mut inner);
            inner.sessions.insert(
                id.clone(),
                Session {
                    created: Instant::now(),
                    deadline,
                    status: Status::Pending,
                },
            );
        }
        let login = Arc::clone(self);
        let config_dir = config_dir.to_path_buf();
        let session_id = id.clone();
        let user_code = device.user_code.clone();
        tokio::spawn(async move {
            poll_codex(
                PollContext {
                    login,
                    client,
                    config_dir,
                    id: session_id,
                    wait,
                    deadline,
                },
                device.device_auth_id,
                user_code,
                endpoints.codex_poll_url(),
                endpoints.codex_exchange_url(),
                endpoints.codex_device_redirect(),
            )
            .await;
        });
        Ok(StartedLogin {
            id,
            url,
            user_code: Some(device.user_code),
        })
    }

    async fn is_pending(&self, id: &str) -> bool {
        let inner = self.inner.lock().await;
        inner
            .sessions
            .get(id)
            .is_some_and(|session| matches!(session.status, Status::Pending))
    }

    async fn fail_if_pending(&self, id: &str, error: &str) -> bool {
        let mut inner = self.inner.lock().await;
        let Some(session) = inner.sessions.get_mut(id) else {
            return false;
        };
        if !matches!(session.status, Status::Pending) {
            return false;
        }
        session.status = Status::Failed(error.to_string());
        true
    }

    async fn finish_pending(&self, id: &str, result: Result<String, String>) {
        let mut inner = self.inner.lock().await;
        let Some(session) = inner.sessions.get_mut(id) else {
            return;
        };
        if !matches!(session.status, Status::Pending) {
            return;
        }
        session.status = match result {
            Ok(path) => Status::Ready(path),
            Err(error) => Status::Failed(error),
        };
    }
}

pub fn config_dir(path: &Path) -> PathBuf {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    if parent.is_absolute() {
        parent
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(parent)
    }
}

/// 把上传或粘贴的 JSON 写成新文件。不覆盖已有凭证。
pub fn store_credential_text(dir: &Path, raw: &str) -> anyhow::Result<PathBuf> {
    if raw.len() > MAX_BODY {
        anyhow::bail!("credential file is too large");
    }
    accounts::credential_document_ok(raw)?;
    let value: Value =
        serde_json::from_str(raw).map_err(|_| anyhow::anyhow!("credential is not JSON"))?;
    let bytes = serde_json::to_vec_pretty(&value)?;
    write_private_json(dir, &bytes)
}

fn write_private_json(dir: &Path, bytes: &[u8]) -> anyhow::Result<PathBuf> {
    let folder = dir.join("data").join("credentials");
    std::fs::create_dir_all(&folder).map_err(|_| anyhow::anyhow!("could not store credential"))?;
    set_mode(&folder, 0o700);
    let path = folder.join(format!("{}.json", random_hex(16)));
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(|_| anyhow::anyhow!("could not store credential"))?;
        file.write_all(bytes)
            .map_err(|_| anyhow::anyhow!("could not store credential"))?;
        file.write_all(b"\n")
            .map_err(|_| anyhow::anyhow!("could not store credential"))?;
    }
    set_mode(&path, 0o600);
    Ok(std::fs::canonicalize(&path).unwrap_or(path))
}

fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

async fn request_device_code(
    client: &reqwest::Client,
    device_url: &str,
) -> anyhow::Result<DeviceCode> {
    let body = format!(
        "client_id={}&scope={}",
        form_escape(DEFAULT_CLIENT_ID),
        form_escape(GROK_SCOPE)
    );
    let response = client
        .post(device_url)
        .header("accept", "application/json")
        .header("content-type", "application/x-www-form-urlencoded")
        .timeout(Duration::from_secs(20))
        .body(body)
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("login request failed"))?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() || text.len() > MAX_BODY {
        anyhow::bail!("login request failed");
    }
    let data: Value =
        serde_json::from_str(&text).map_err(|_| anyhow::anyhow!("login request failed"))?;
    let device_code = data
        .get("device_code")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let user_code = data
        .get("user_code")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    anyhow::ensure!(
        !device_code.is_empty() && !user_code.is_empty(),
        "login request failed"
    );
    Ok(DeviceCode {
        device_code,
        user_code,
        verification_uri_complete: data
            .get("verification_uri_complete")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        interval: data.get("interval").and_then(Value::as_u64).unwrap_or(5),
        expires_in: data
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(600),
    })
}

fn verification_url(user_code: &str, complete: Option<&str>) -> String {
    if let Some(url) = complete {
        if allowed_verification(url) {
            return url.to_string();
        }
    }
    let return_to = form_escape(&format!("/oauth2/device?user_code={user_code}"));
    format!(
        "https://accounts.x.ai/sign-in?redirect=oauth2-provider&return_to={return_to}&email=true"
    )
}

/// 后台轮询任务的共用上下文：会话句柄、HTTP 客户端、落盘目录与节奏。
struct PollContext {
    login: Arc<OauthLogin>,
    client: reqwest::Client,
    config_dir: PathBuf,
    id: String,
    wait: Duration,
    deadline: Instant,
}

async fn poll_grok(ctx: PollContext, device_code: String, token_url: String) {
    let PollContext {
        login,
        client,
        config_dir,
        id,
        mut wait,
        deadline,
    } = ctx;
    loop {
        if Instant::now() >= deadline {
            login.fail_if_pending(&id, "login timed out").await;
            return;
        }
        if !login.is_pending(&id).await {
            return;
        }
        tokio::time::sleep(wait).await;
        if !login.is_pending(&id).await {
            return;
        }
        match poll_device_once(&client, &token_url, &device_code).await {
            Poll::Pending => {}
            Poll::SlowDown => wait += Duration::from_secs(5),
            Poll::Retry => {}
            Poll::Fatal(error) => {
                login.finish_pending(&id, Err(error)).await;
                return;
            }
            Poll::Tokens(value) => {
                if !login.is_pending(&id).await {
                    return;
                }
                let stored = write_grok_file(&config_dir, &token_url, &value);
                login.finish_pending(&id, stored).await;
                return;
            }
        }
    }
}

async fn poll_device_once(client: &reqwest::Client, token_url: &str, device_code: &str) -> Poll {
    let body = format!(
        "grant_type={}&device_code={}&client_id={}",
        form_escape(DEVICE_GRANT),
        form_escape(device_code),
        form_escape(DEFAULT_CLIENT_ID)
    );
    let response = match client
        .post(token_url)
        .header("accept", "application/json")
        .header("content-type", "application/x-www-form-urlencoded")
        .timeout(Duration::from_secs(20))
        .body(body)
        .send()
        .await
    {
        Ok(response) => response,
        Err(_) => return Poll::Retry,
    };
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if text.len() > MAX_BODY {
        return Poll::Fatal("login failed".into());
    }
    let data: Value = match serde_json::from_str(&text) {
        Ok(data) => data,
        Err(_) => {
            return if status.is_server_error() {
                Poll::Retry
            } else {
                Poll::Fatal("login failed".into())
            };
        }
    };
    if status.is_success() {
        let access = data
            .get("access_token")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if access.is_empty() {
            return Poll::Fatal("login failed".into());
        }
        return Poll::Tokens(data);
    }
    if status.is_server_error() {
        return Poll::Retry;
    }
    match data.get("error").and_then(Value::as_str).unwrap_or("") {
        "authorization_pending" => Poll::Pending,
        "slow_down" => Poll::SlowDown,
        other => Poll::Fatal(public_oauth_error(other)),
    }
}

fn write_grok_file(dir: &Path, token_url: &str, data: &Value) -> Result<String, String> {
    let access = text_field(data, "access_token");
    if access.is_empty() {
        return Err("login failed".into());
    }
    let mut document = Map::new();
    document.insert("access_token".into(), Value::String(access));
    let refresh = text_field(data, "refresh_token");
    if !refresh.is_empty() {
        document.insert("refresh_token".into(), Value::String(refresh));
    }
    if let Some(expires_at) = token_expiry(data) {
        document.insert("expires_at".into(), Value::from(expires_at));
    }
    document.insert(
        "token_endpoint".into(),
        Value::String(token_url.to_string()),
    );
    document.insert(
        "oidc_client_id".into(),
        Value::String(DEFAULT_CLIENT_ID.to_string()),
    );
    let bytes = serde_json::to_vec_pretty(&Value::Object(document))
        .map_err(|_| "could not store credential".to_string())?;
    write_private_json(dir, &bytes)
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(|error| error.to_string())
}

fn write_codex_file(dir: &Path, data: &Value) -> Result<String, String> {
    let access = text_field(data, "access_token");
    if access.is_empty() {
        return Err("login failed".into());
    }
    let refresh = text_field(data, "refresh_token");
    let id_token = text_field(data, "id_token");
    let account_id = chatgpt_account_id(&id_token)
        .or_else(|| chatgpt_account_id(&access))
        .unwrap_or_default();
    let mut tokens = Map::new();
    tokens.insert("access_token".into(), Value::String(access));
    if !refresh.is_empty() {
        tokens.insert("refresh_token".into(), Value::String(refresh));
    }
    if !id_token.is_empty() {
        tokens.insert("id_token".into(), Value::String(id_token));
    }
    if !account_id.is_empty() {
        tokens.insert("account_id".into(), Value::String(account_id));
    }
    if let Some(expires_at) = token_expiry(data) {
        tokens.insert("expires_at".into(), Value::from(expires_at));
    }
    let document = json!({
        "auth_mode": "chatgpt",
        "tokens": Value::Object(tokens),
        "last_refresh": accounts::format_rfc3339(accounts::now_secs()),
    });
    let bytes = serde_json::to_vec_pretty(&document)
        .map_err(|_| "could not store credential".to_string())?;
    write_private_json(dir, &bytes)
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(|error| error.to_string())
}

fn token_expiry(data: &Value) -> Option<i64> {
    let expires_in = data.get("expires_in").and_then(Value::as_i64).unwrap_or(0);
    if expires_in > 0 {
        Some(accounts::now_secs() + expires_in)
    } else {
        None
    }
}

fn text_field(data: &Value, key: &str) -> String {
    data.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

struct CodexUserCode {
    device_auth_id: String,
    user_code: String,
    interval: u64,
}

async fn request_codex_user_code(
    client: &reqwest::Client,
    url: &str,
) -> anyhow::Result<CodexUserCode> {
    let (status, text) = post_json(client, url, &json!({ "client_id": OPENAI_CLIENT_ID }))
        .await
        .map_err(|_| anyhow::anyhow!("login request failed"))?;
    if !status.is_success() {
        anyhow::bail!("login request failed");
    }
    let data: Value =
        serde_json::from_str(&text).map_err(|_| anyhow::anyhow!("login request failed"))?;
    let device_auth_id = text_field(&data, "device_auth_id");
    let user_code = text_field(&data, "user_code");
    anyhow::ensure!(
        !device_auth_id.is_empty() && !user_code.is_empty(),
        "login request failed"
    );
    Ok(CodexUserCode {
        device_auth_id,
        user_code,
        interval: json_u64(data.get("interval")).unwrap_or(5),
    })
}

async fn poll_codex(
    ctx: PollContext,
    device_auth_id: String,
    user_code: String,
    poll_url: String,
    exchange_url: String,
    redirect: String,
) {
    let PollContext {
        login,
        client,
        config_dir,
        id,
        wait,
        deadline,
    } = ctx;
    loop {
        if Instant::now() >= deadline {
            login.fail_if_pending(&id, "login timed out").await;
            return;
        }
        if !login.is_pending(&id).await {
            return;
        }
        tokio::time::sleep(wait).await;
        if !login.is_pending(&id).await {
            return;
        }
        match poll_codex_once(&client, &poll_url, &device_auth_id, &user_code).await {
            Poll::Pending | Poll::SlowDown | Poll::Retry => {}
            Poll::Fatal(error) => {
                login.finish_pending(&id, Err(error)).await;
                return;
            }
            Poll::Tokens(value) => {
                if !login.is_pending(&id).await {
                    return;
                }
                let code = text_field(&value, "authorization_code");
                let verifier = text_field(&value, "code_verifier");
                let challenge = text_field(&value, "code_challenge");
                if code.is_empty() || !code_challenge_matches(&verifier, &challenge) {
                    login.finish_pending(&id, Err("login failed".into())).await;
                    return;
                }
                let exchanged =
                    exchange_codex(&client, &exchange_url, &redirect, &verifier, &code).await;
                let stored = match exchanged {
                    Ok(tokens) => write_codex_file(&config_dir, &tokens),
                    Err(error) => Err(error),
                };
                login.finish_pending(&id, stored).await;
                return;
            }
        }
    }
}

async fn poll_codex_once(
    client: &reqwest::Client,
    url: &str,
    device_auth_id: &str,
    user_code: &str,
) -> Poll {
    let posted = post_json(
        client,
        url,
        &json!({
            "device_auth_id": device_auth_id,
            "user_code": user_code,
        }),
    )
    .await;
    let (status, text) = match posted {
        Ok(response) => response,
        Err(_) => return Poll::Retry,
    };
    if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::NOT_FOUND {
        return Poll::Pending;
    }
    if status.is_server_error() {
        return Poll::Retry;
    }
    if !status.is_success() {
        return Poll::Fatal("login failed".into());
    }
    match serde_json::from_str(&text) {
        Ok(data) => Poll::Tokens(data),
        Err(_) => Poll::Fatal("login failed".into()),
    }
}

async fn post_json(
    client: &reqwest::Client,
    url: &str,
    body: &Value,
) -> Result<(reqwest::StatusCode, String), ()> {
    let body = serde_json::to_string(body).map_err(|_| ())?;
    let response = client
        .post(url)
        .header("accept", "application/json")
        .header("content-type", "application/json")
        .timeout(Duration::from_secs(20))
        .body(body)
        .send()
        .await
        .map_err(|_| ())?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if text.len() > MAX_BODY {
        return Err(());
    }
    Ok((status, text))
}

fn json_u64(value: Option<&Value>) -> Option<u64> {
    let value = value?;
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
}

fn code_challenge_matches(verifier: &str, challenge: &str) -> bool {
    use sha2::{Digest, Sha256};
    !verifier.is_empty()
        && !challenge.is_empty()
        && b64url(&Sha256::digest(verifier.as_bytes())) == challenge
}

async fn exchange_codex(
    client: &reqwest::Client,
    token_url: &str,
    redirect: &str,
    verifier: &str,
    code: &str,
) -> Result<Value, String> {
    let body = format!(
        "grant_type=authorization_code&client_id={}&code={}&redirect_uri={}&code_verifier={}",
        form_escape(OPENAI_CLIENT_ID),
        form_escape(code),
        form_escape(redirect),
        form_escape(verifier)
    );
    let response = client
        .post(token_url)
        .header("accept", "application/json")
        .header("content-type", "application/x-www-form-urlencoded")
        .timeout(Duration::from_secs(20))
        .body(body)
        .send()
        .await
        .map_err(|_| "login request failed".to_string())?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() || text.len() > MAX_BODY {
        return Err("login failed".into());
    }
    let data: Value = serde_json::from_str(&text).map_err(|_| "login failed".to_string())?;
    if text_field(&data, "access_token").is_empty() {
        return Err("login failed".into());
    }
    Ok(data)
}

fn public_oauth_error(code: &str) -> String {
    if code.len() <= 40
        && code
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        match code {
            "access_denied" => "login was denied".into(),
            "expired_token" => "login code expired".into(),
            "" => "login failed".into(),
            other => format!("login failed: {other}"),
        }
    } else {
        "login failed".into()
    }
}

fn allowed_endpoint(value: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(value) else {
        return false;
    };
    match url.scheme() {
        "https" => url.host_str().is_some(),
        "http" => matches!(url.host_str(), Some("127.0.0.1") | Some("localhost")),
        _ => false,
    }
}

fn allowed_verification(value: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(value) else {
        return false;
    };
    match url.scheme() {
        "https" => matches!(url.host_str(), Some("auth.x.ai") | Some("accounts.x.ai")),
        "http" => matches!(url.host_str(), Some("127.0.0.1") | Some("localhost")),
        _ => false,
    }
}

fn random_bytes(len: usize) -> Vec<u8> {
    use rand::RngCore;
    let mut bytes = vec![0u8; len];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes
}

fn random_hex(len: usize) -> String {
    random_bytes(len)
        .into_iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn is_session_id(id: &str) -> bool {
    id.len() == 32 && id.chars().all(|ch| ch.is_ascii_hexdigit())
}

fn b64url(bytes: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    let mut index = 0;
    while index + 3 <= bytes.len() {
        let n = ((bytes[index] as u32) << 16)
            | ((bytes[index + 1] as u32) << 8)
            | bytes[index + 2] as u32;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
        index += 3;
    }
    let rest = bytes.len() - index;
    if rest == 1 {
        let n = (bytes[index] as u32) << 16;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
    } else if rest == 2 {
        let n = ((bytes[index] as u32) << 16) | ((bytes[index + 1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
    }
    out
}

fn sweep(inner: &mut Inner) {
    inner.sessions.retain(|_, session| {
        session.created.elapsed() < Duration::from_secs(30 * 60)
            || matches!(session.status, Status::Pending)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_dir(name: &str) -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "astmora-oauth-{}-{}-{}",
            name,
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn relative_config_path_uses_the_current_directory() {
        let dir = config_dir(Path::new("config.yaml"));
        assert!(dir.is_absolute());
        assert_eq!(dir, std::env::current_dir().unwrap());
    }

    #[test]
    fn live_endpoints_stay_on_the_vendors() {
        let live = LoginEndpoints::live();
        assert_eq!(live.device_url, "https://auth.x.ai/oauth2/device/code");
        assert_eq!(live.token_url, "https://auth.x.ai/oauth2/token");
        assert_eq!(live.codex_issuer, "https://auth.openai.com");
        assert_eq!(
            live.codex_verification_url(),
            "https://auth.openai.com/codex/device"
        );
        assert_eq!(
            live.codex_device_redirect(),
            "https://auth.openai.com/deviceauth/callback"
        );
    }

    #[test]
    fn import_rejects_json_without_a_token_and_writes_a_private_file() {
        let dir = temp_dir("import");
        let err = store_credential_text(&dir, r#"{"email":"a@b.c"}"#).unwrap_err();
        assert_eq!(
            err.to_string(),
            "credential has no access token or refresh token"
        );
        assert!(store_credential_text(&dir, "not-json").is_err());
        let huge = format!("{{\"access_token\":\"{}\"}}", "x".repeat(MAX_BODY));
        assert_eq!(
            store_credential_text(&dir, &huge).unwrap_err().to_string(),
            "credential file is too large"
        );
        let path = store_credential_text(
            &dir,
            r#"[{"access_token":"access-secret-value","refresh_token":"refresh-secret-value"}]"#,
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let folder = std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(folder, 0o700);
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("access-secret-value"));
        assert!(path.is_absolute());
        assert!(!path.to_string_lossy().contains("access-secret-value"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn grok_device_flow_writes_a_loadable_file_without_returning_tokens() {
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let app = axum::Router::new()
            .route(
                "/device/code",
                axum::routing::post(|| async {
                    axum::Json(json!({
                        "device_code": "device-secret-value",
                        "user_code": "USER-CODE",
                        "verification_uri_complete": "http://127.0.0.1/verify?user_code=USER-CODE",
                        "interval": 0,
                        "expires_in": 60
                    }))
                }),
            )
            .route(
                "/oauth/token",
                axum::routing::post(move |body: String| {
                    let n = counter.fetch_add(1, Ordering::SeqCst);
                    async move {
                        assert!(body.contains("device_code=device-secret-value"));
                        assert!(!body.contains("USER-CODE"));
                        if n == 0 {
                            (
                                axum::http::StatusCode::BAD_REQUEST,
                                axum::Json(json!({"error": "authorization_pending"})),
                            )
                        } else {
                            (
                                axum::http::StatusCode::OK,
                                axum::Json(json!({
                                    "access_token": "access-secret-value",
                                    "refresh_token": "refresh-secret-value",
                                    "expires_in": 3600
                                })),
                            )
                        }
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = temp_dir("grok");
        let login = Arc::new(OauthLogin::with_min_poll(Duration::from_millis(20)));
        let started = login
            .start(
                reqwest::Client::new(),
                &dir,
                LoginProfile::GrokCli,
                LoginEndpoints {
                    device_url: format!("http://{addr}/device/code"),
                    token_url: format!("http://{addr}/oauth/token"),
                    codex_issuer: "https://auth.openai.com".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(started.user_code.as_deref(), Some("USER-CODE"));
        assert!(started.url.contains("127.0.0.1/verify"));
        assert!(!started.url.contains("device-secret-value"));
        let mut ready = None;
        for _ in 0..50 {
            if let LoginStatus::Ready { path } = login.status(&started.id).await {
                ready = Some(path);
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        let path = ready.expect("device flow did not finish");
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("access-secret-value"));
        assert!(saved.contains("refresh-secret-value"));
        assert!(!saved.contains("device-secret-value"));
        assert!(saved.contains(&format!("http://{addr}/oauth/token")));
        let issued = crate::gateway::accounts::AccountStore::new()
            .bearer(&reqwest::Client::new(), &path, None)
            .await
            .unwrap();
        assert_eq!(issued.access_token, "access-secret-value");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn codex_device_login_returns_a_code_and_writes_a_file() {
        let polls = Arc::new(AtomicUsize::new(0));
        let poll_count = polls.clone();
        let seen = Arc::new(std::sync::Mutex::new(String::new()));
        let seen_body = seen.clone();
        let verifier = "verifier-value";
        let challenge = {
            use sha2::{Digest, Sha256};
            b64url(&Sha256::digest(verifier.as_bytes()))
        };
        assert!(code_challenge_matches(verifier, &challenge));
        let payload =
            b64url(br#"{"https://api.openai.com/auth":{"chatgpt_account_id":"acct_test"}}"#);
        let id_token = format!("e30.{payload}.e30");
        let app = axum::Router::new()
            .route(
                "/api/accounts/deviceauth/usercode",
                axum::routing::post(|body: String| async move {
                    assert!(body.contains(OPENAI_CLIENT_ID));
                    assert!(!body.contains("device-auth-secret"));
                    axum::Json(json!({
                        "device_auth_id": "device-auth-secret",
                        "user_code": "CODE-1234",
                        "interval": "0"
                    }))
                }),
            )
            .route(
                "/api/accounts/deviceauth/token",
                axum::routing::post(move |body: String| {
                    let n = poll_count.fetch_add(1, Ordering::SeqCst);
                    let challenge = challenge.clone();
                    async move {
                        assert!(body.contains("device-auth-secret"));
                        assert!(body.contains("CODE-1234"));
                        if n == 0 {
                            (axum::http::StatusCode::FORBIDDEN, axum::Json(json!({})))
                        } else {
                            (
                                axum::http::StatusCode::OK,
                                axum::Json(json!({
                                    "authorization_code": "auth-code",
                                    "code_verifier": verifier,
                                    "code_challenge": challenge,
                                })),
                            )
                        }
                    }
                }),
            )
            .route(
                "/oauth/token",
                axum::routing::post(move |body: String| {
                    let seen_body = seen_body.clone();
                    let id_token = id_token.clone();
                    async move {
                        *seen_body.lock().unwrap() = body.clone();
                        axum::Json(json!({
                            "access_token": "codex-access-secret",
                            "refresh_token": "codex-refresh-secret",
                            "id_token": id_token,
                            "expires_in": 3600
                        }))
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir = temp_dir("codex");
        let login = Arc::new(OauthLogin::with_min_poll(Duration::from_millis(20)));
        let started = login
            .start(
                reqwest::Client::new(),
                &dir,
                LoginProfile::OpenAiCodex,
                LoginEndpoints {
                    device_url: "https://auth.x.ai/oauth2/device/code".into(),
                    token_url: "https://auth.x.ai/oauth2/token".into(),
                    codex_issuer: format!("http://{addr}"),
                },
            )
            .await
            .unwrap();
        assert_eq!(started.user_code.as_deref(), Some("CODE-1234"));
        assert_eq!(started.url, format!("http://{addr}/codex/device"));
        assert!(!started.url.contains("device-auth-secret"));
        assert!(!started.url.contains("auth-code"));
        let mut ready = None;
        for _ in 0..50 {
            match login.status(&started.id).await {
                LoginStatus::Ready { path } => {
                    ready = Some(path);
                    break;
                }
                LoginStatus::Failed { error } => panic!("codex login failed: {error}"),
                LoginStatus::Pending | LoginStatus::Missing => {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
            }
        }
        let path = ready.expect("codex device login did not finish");
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("\"auth_mode\": \"chatgpt\""));
        assert!(saved.contains("acct_test"));
        assert!(saved.contains("codex-access-secret"));
        assert!(!saved.contains("device-auth-secret"));
        assert!(!saved.contains("auth-code"));
        let sent = seen.lock().unwrap().clone();
        assert!(sent.contains("grant_type=authorization_code"));
        assert!(sent.contains("code=auth-code"));
        assert!(sent.contains("code_verifier=verifier-value"));
        let redirect = crate::gateway::accounts::form_escape(&format!("http://{addr}/deviceauth/callback"));
        assert!(sent.contains(&format!("redirect_uri={redirect}")));
        assert_eq!(sent.matches("code=auth-code").count(), 1);
        let issued = crate::gateway::accounts::AccountStore::new()
            .bearer(&reqwest::Client::new(), &path, None)
            .await
            .unwrap();
        assert_eq!(issued.access_token, "codex-access-secret");
        assert_eq!(issued.account_id, "acct_test");
        assert_eq!(polls.load(Ordering::SeqCst), 2);
        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
