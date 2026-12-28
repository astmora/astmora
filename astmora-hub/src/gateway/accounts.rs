//! OAuth 凭证文件。支持 Grok CLI 的 auth.json（对象映射，访问令牌字段是 `key`）、
//! Codex CLI 的 auth.json（`tokens` 里放 access_token），以及账号列表 JSON。
//! 刷新结果只留在内存里；只有令牌端点发了新的 refresh_token 时，才把令牌字段写回原文件。

use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) const DEFAULT_CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
pub(crate) const DEFAULT_TOKEN_ENDPOINT: &str = "https://auth.x.ai/oauth2/token";
pub(crate) const OPENAI_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub(crate) const OPENAI_TOKEN_ENDPOINT: &str = "https://auth.openai.com/oauth/token";
const EXPIRY_SKEW_SECS: i64 = 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssuedToken {
    pub access_token: String,
    pub account_id: String,
}

#[derive(Clone)]
struct CacheEntry {
    access_token: String,
    account_id: String,
    expires_at: i64,
    mtime: SystemTime,
}

#[derive(Default)]
pub struct AccountStore {
    cache: tokio::sync::Mutex<HashMap<String, CacheEntry>>,
}

impl AccountStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// 返回还能用的 access token。文件改过、或令牌快过期时重新读取，必要时刷新。
    pub async fn bearer(
        &self,
        client: &reqwest::Client,
        credential: &str,
        account: Option<&str>,
    ) -> anyhow::Result<IssuedToken> {
        let path = PathBuf::from(credential);
        let mtime = std::fs::metadata(&path)
            .map_err(|error| anyhow::anyhow!("credential file: {error}"))?
            .modified()
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let cache_key = cache_key_for(&path, account);
        {
            let cache = self.cache.lock().await;
            if let Some(hit) = cache.get(&cache_key) {
                if hit.mtime == mtime && hit.expires_at > now_secs() + EXPIRY_SKEW_SECS {
                    return Ok(IssuedToken {
                        access_token: hit.access_token.clone(),
                        account_id: hit.account_id.clone(),
                    });
                }
            }
        }

        let mut loaded = load_file(&path, account)?;
        if loaded.expires_at.unwrap_or(0) <= now_secs() + EXPIRY_SKEW_SECS {
            let refreshed = refresh_access_token(client, &loaded).await?;
            apply_refresh(&mut loaded, &refreshed)?;
        }
        let expires_at = loaded.expires_at.unwrap_or_else(|| now_secs() + 300);
        let mtime = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .unwrap_or(mtime);
        let issued = IssuedToken {
            access_token: loaded.access_token.clone(),
            account_id: loaded.account_id.clone(),
        };
        self.cache.lock().await.insert(
            cache_key,
            CacheEntry {
                access_token: issued.access_token.clone(),
                account_id: issued.account_id.clone(),
                expires_at,
                mtime,
            },
        );
        Ok(issued)
    }

    /// 不管 access token 是否还有效，都向令牌端点换一次。
    /// 只返回过期时间。文件只在 refresh_token 轮换时改写。
    pub async fn force_refresh(
        &self,
        client: &reqwest::Client,
        credential: &str,
        account: Option<&str>,
    ) -> anyhow::Result<i64> {
        let path = PathBuf::from(credential);
        let mut loaded = load_file(&path, account)?;
        let refreshed = refresh_access_token(client, &loaded).await?;
        apply_refresh(&mut loaded, &refreshed)?;
        let expires_at = loaded.expires_at.unwrap_or_else(|| now_secs() + 300);
        let mtime = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        self.cache.lock().await.insert(
            cache_key_for(&path, account),
            CacheEntry {
                access_token: loaded.access_token,
                account_id: loaded.account_id,
                expires_at,
                mtime,
            },
        );
        Ok(expires_at)
    }
}

fn cache_key_for(path: &Path, account: Option<&str>) -> String {
    format!("{}\n{}", path.display(), account.unwrap_or(""))
}

/// 新的 refresh_token 才写回文件。access token 始终只更新内存中的这份。
fn apply_refresh(loaded: &mut LoadedAccount, refreshed: &Refreshed) -> anyhow::Result<()> {
    if let Some(new_refresh) = refreshed.refresh_token.as_deref() {
        if !new_refresh.is_empty() && new_refresh != loaded.refresh_token {
            store_refreshed(loaded, refreshed)?;
        }
    }
    loaded.access_token = refreshed.access_token.clone();
    loaded.expires_at = refreshed.expires_at;
    if loaded.account_id.is_empty() {
        if let Some(id_token) = &refreshed.id_token {
            if let Some(account_id) = chatgpt_account_id(id_token) {
                loaded.account_id = account_id;
            }
        }
    }
    if loaded.account_id.is_empty() {
        if let Some(account_id) = chatgpt_account_id(&loaded.access_token) {
            loaded.account_id = account_id;
        }
    }
    Ok(())
}

struct LoadedAccount {
    path: PathBuf,
    root: Value,
    pointer: Pointer,
    access_token: String,
    refresh_token: String,
    expires_at: Option<i64>,
    client_id: String,
    token_endpoint: String,
    account_id: String,
    openai: bool,
}

struct Refreshed {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    expires_at: Option<i64>,
}

#[derive(Clone)]
enum Pointer {
    Root,
    Index(usize),
    Key(String),
}

/// 上传或粘贴的 JSON 只要含有令牌即可。多账号文件不要求此刻选出哪一个。
pub fn credential_document_ok(raw: &str) -> anyhow::Result<()> {
    let root: Value =
        serde_json::from_str(raw).map_err(|_| anyhow::anyhow!("credential is not JSON"))?;
    if document_has_token(&root) {
        Ok(())
    } else {
        anyhow::bail!("credential has no access token or refresh token")
    }
}

fn document_has_token(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(document_has_token),
        Value::Object(map) => token_field(map) || map.values().any(document_has_token),
        _ => false,
    }
}

fn token_field(map: &Map<String, Value>) -> bool {
    ["access_token", "refresh_token", "key"].iter().any(|key| {
        map.get(*key)
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty())
    })
}

fn load_file(path: &Path, account: Option<&str>) -> anyhow::Result<LoadedAccount> {
    let raw = std::fs::read_to_string(path)
        .map_err(|error| anyhow::anyhow!("read credential: {error}"))?;
    let root: Value = serde_json::from_str(&raw)
        .map_err(|error| anyhow::anyhow!("credential is not JSON: {error}"))?;
    let (pointer, object) = select_object(&root, account)?;
    let access_token = text(object, "access_token")
        .or_else(|| text(object, "key"))
        .unwrap_or_default();
    let refresh_token = text(object, "refresh_token").unwrap_or_default();
    anyhow::ensure!(
        !access_token.is_empty() || !refresh_token.is_empty(),
        "credential has no access token or refresh token"
    );
    let expires_at = object
        .get("expires_at")
        .and_then(parse_expiry)
        .or_else(|| jwt_exp(&access_token));
    let openai = uses_openai(&root, &pointer, object);
    let client_id = text(object, "oidc_client_id")
        .or_else(|| text(object, "client_id"))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            if openai {
                OPENAI_CLIENT_ID.to_string()
            } else {
                DEFAULT_CLIENT_ID.to_string()
            }
        });
    let token_endpoint = text(object, "token_endpoint")
        .filter(|value| value.starts_with("https://") || value.starts_with("http://"))
        .unwrap_or_else(|| {
            if openai {
                OPENAI_TOKEN_ENDPOINT.to_string()
            } else {
                DEFAULT_TOKEN_ENDPOINT.to_string()
            }
        });
    let account_id = text(object, "account_id")
        .filter(|value| !value.is_empty())
        .or_else(|| chatgpt_account_id(&access_token))
        .or_else(|| text(object, "id_token").and_then(|token| chatgpt_account_id(&token)))
        .unwrap_or_default();
    Ok(LoadedAccount {
        path: path.to_path_buf(),
        root,
        pointer,
        access_token,
        refresh_token,
        expires_at,
        client_id,
        token_endpoint,
        account_id,
        openai,
    })
}

fn uses_openai(root: &Value, pointer: &Pointer, object: &Map<String, Value>) -> bool {
    if matches!(pointer, Pointer::Key(key) if key == "tokens") {
        return true;
    }
    if root.get("auth_mode").and_then(Value::as_str) == Some("chatgpt") {
        return true;
    }
    text(object, "token_endpoint").is_some_and(|endpoint| endpoint.contains("auth.openai.com"))
}

fn select_object<'a>(
    root: &'a Value,
    account: Option<&str>,
) -> anyhow::Result<(Pointer, &'a Map<String, Value>)> {
    match root {
        Value::Array(items) => {
            let objects: Vec<(usize, &Map<String, Value>)> = items
                .iter()
                .enumerate()
                .filter_map(|(index, value)| value.as_object().map(|object| (index, object)))
                .collect();
            let (index, object) = pick(objects, account, |_| None)?;
            Ok((Pointer::Index(index), object))
        }
        Value::Object(object)
            if object
                .get("tokens")
                .and_then(Value::as_object)
                .is_some_and(|tokens| {
                    tokens.contains_key("access_token") || tokens.contains_key("refresh_token")
                }) =>
        {
            Ok((
                Pointer::Key("tokens".into()),
                object.get("tokens").and_then(Value::as_object).unwrap(),
            ))
        }
        Value::Object(object)
            if object.contains_key("refresh_token")
                || object.contains_key("access_token")
                || object.contains_key("key") =>
        {
            Ok((Pointer::Root, object))
        }
        Value::Object(map) => {
            let entries: Vec<(&str, &Map<String, Value>)> = map
                .iter()
                .filter_map(|(key, value)| value.as_object().map(|object| (key.as_str(), object)))
                .collect();
            anyhow::ensure!(!entries.is_empty(), "credential file has no account");
            let selected = if let Some(selector) = account.map(str::trim).filter(|s| !s.is_empty())
            {
                entries
                    .into_iter()
                    .find(|(key, object)| entry_matches(key, object, selector))
                    .ok_or_else(|| anyhow::anyhow!("credential account was not found"))?
            } else if entries.len() == 1 {
                entries.into_iter().next().unwrap()
            } else {
                anyhow::bail!("credential file has multiple accounts; set credential_account");
            };
            Ok((Pointer::Key(selected.0.to_string()), selected.1))
        }
        _ => anyhow::bail!("credential file must be a JSON object or array"),
    }
}

fn pick<'a, T>(
    entries: Vec<(T, &'a Map<String, Value>)>,
    account: Option<&str>,
    key_of: impl Fn(&Map<String, Value>) -> Option<&str>,
) -> anyhow::Result<(T, &'a Map<String, Value>)> {
    anyhow::ensure!(!entries.is_empty(), "credential file has no account");
    if let Some(selector) = account.map(str::trim).filter(|value| !value.is_empty()) {
        return entries
            .into_iter()
            .find(|(_, object)| entry_matches(key_of(object).unwrap_or(""), object, selector))
            .ok_or_else(|| anyhow::anyhow!("credential account was not found"));
    }
    if entries.len() == 1 {
        return Ok(entries.into_iter().next().unwrap());
    }
    anyhow::bail!("credential file has multiple accounts; set credential_account");
}

fn entry_matches(key: &str, object: &Map<String, Value>, selector: &str) -> bool {
    selector == key
        || text(object, "email").as_deref() == Some(selector)
        || text(object, "id").as_deref() == Some(selector)
}

fn text(object: &Map<String, Value>, key: &str) -> Option<String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

async fn refresh_access_token(
    client: &reqwest::Client,
    loaded: &LoadedAccount,
) -> anyhow::Result<Refreshed> {
    anyhow::ensure!(
        !loaded.refresh_token.is_empty(),
        "access token expired and no refresh token"
    );
    let request = client
        .post(&loaded.token_endpoint)
        .header("accept", "application/json")
        .timeout(std::time::Duration::from_secs(20));
    let request = if loaded.openai {
        request.json(&serde_json::json!({
            "client_id": loaded.client_id,
            "grant_type": "refresh_token",
            "refresh_token": loaded.refresh_token,
        }))
    } else {
        let body = format!(
            "grant_type=refresh_token&client_id={}&refresh_token={}",
            form_escape(&loaded.client_id),
            form_escape(&loaded.refresh_token)
        );
        request
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
    };
    let response = request
        .send()
        .await
        .map_err(|error| anyhow::anyhow!("token refresh request failed: {error}"))?;
    let status = response.status();
    let payload = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let detail = sanitize(&payload, &[&loaded.refresh_token, &loaded.access_token]);
        anyhow::bail!("token refresh failed: HTTP {status} {detail}");
    }
    let data: Value = serde_json::from_str(&payload)
        .map_err(|_| anyhow::anyhow!("token refresh returned non-JSON"))?;
    let access_token = data
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    anyhow::ensure!(
        !access_token.is_empty(),
        "token refresh returned no access token"
    );
    let refresh_token = data
        .get("refresh_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let id_token = data
        .get("id_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let expires_in = data.get("expires_in").and_then(Value::as_i64).unwrap_or(0);
    let expires_at = if expires_in > 0 {
        Some(now_secs() + expires_in)
    } else {
        jwt_exp(&access_token)
    };
    Ok(Refreshed {
        access_token,
        refresh_token,
        id_token,
        expires_at,
    })
}

fn store_refreshed(loaded: &mut LoadedAccount, refreshed: &Refreshed) -> anyhow::Result<()> {
    {
        let object = object_mut(&mut loaded.root, &loaded.pointer)
            .ok_or_else(|| anyhow::anyhow!("credential entry disappeared"))?;
        if object.contains_key("key") && !object.contains_key("access_token") {
            object.insert("key".into(), Value::String(refreshed.access_token.clone()));
        } else {
            object.insert(
                "access_token".into(),
                Value::String(refreshed.access_token.clone()),
            );
        }
        if let Some(refresh) = &refreshed.refresh_token {
            object.insert("refresh_token".into(), Value::String(refresh.clone()));
        }
        if let Some(id_token) = &refreshed.id_token {
            object.insert("id_token".into(), Value::String(id_token.clone()));
        }
        if let Some(expires_at) = refreshed.expires_at {
            let replacement = match object.get("expires_at") {
                Some(Value::String(_)) => Value::String(format_rfc3339(expires_at)),
                _ => Value::from(expires_at),
            };
            object.insert("expires_at".into(), replacement);
        }
    }
    if loaded.openai {
        if let Some(root) = loaded.root.as_object_mut() {
            root.insert(
                "last_refresh".into(),
                Value::String(format_rfc3339(now_secs())),
            );
        }
    }
    let text = serde_json::to_vec_pretty(&loaded.root)?;
    let mode = std::fs::metadata(&loaded.path)
        .ok()
        .map(|meta| {
            use std::os::unix::fs::PermissionsExt;
            meta.permissions().mode() & 0o777
        })
        .unwrap_or(0o600);
    let tmp = loaded.path.with_extension("json.tmp");
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(&tmp)?;
        file.write_all(&text)?;
        file.write_all(b"\n")?;
    }
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
    }
    std::fs::rename(&tmp, &loaded.path)?;
    Ok(())
}

fn object_mut<'a>(root: &'a mut Value, pointer: &Pointer) -> Option<&'a mut Map<String, Value>> {
    match pointer {
        Pointer::Root => root.as_object_mut(),
        Pointer::Index(index) => root.as_array_mut()?.get_mut(*index)?.as_object_mut(),
        Pointer::Key(key) => root.as_object_mut()?.get_mut(key)?.as_object_mut(),
    }
}

pub fn apply_openai_codex_headers(
    request: reqwest::RequestBuilder,
    account_id: &str,
) -> reqwest::RequestBuilder {
    let request = request.header("originator", "codex_cli_rs");
    if account_id.is_empty() {
        request
    } else {
        request.header("chatgpt-account-id", account_id)
    }
}

pub fn apply_grok_cli_headers(request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    let version = grok_cli_version();
    request
        .header("user-agent", format!("grok-cli/{version}"))
        .header("x-grok-client-version", version.clone())
        .header("x-grok-cli-version", version)
        .header("x-grok-client-surface", "grok-cli")
        .header("x-xai-token-auth", "xai-grok-cli")
}

pub fn grok_cli_version() -> String {
    if let Ok(version) = std::env::var("GROK_CLI_VERSION") {
        let version = version.trim();
        if !version.is_empty() {
            return version.to_string();
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let path = Path::new(&home).join(".grok/version.json");
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(value) = serde_json::from_str::<Value>(&raw) {
                if let Some(version) = value.get("version").and_then(Value::as_str) {
                    let version = version.trim();
                    if !version.is_empty() {
                        return version.to_string();
                    }
                }
            }
        }
    }
    "1.0.77".into()
}

pub(crate) fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn parse_expiry(value: &Value) -> Option<i64> {
    if let Some(number) = value.as_i64() {
        return Some(normalize_epoch(number));
    }
    if let Some(number) = value.as_u64() {
        return Some(normalize_epoch(number as i64));
    }
    let text = value.as_str()?.trim();
    if let Ok(number) = text.parse::<i64>() {
        return Some(normalize_epoch(number));
    }
    parse_rfc3339(text)
}

fn normalize_epoch(number: i64) -> i64 {
    if number > 10_000_000_000 {
        number / 1000
    } else {
        number
    }
}

fn parse_rfc3339(value: &str) -> Option<i64> {
    let value = value.trim().trim_end_matches('Z');
    let (date, time) = value.split_once('T')?;
    let mut date_parts = date.split('-');
    let year: i32 = date_parts.next()?.parse().ok()?;
    let month: u32 = date_parts.next()?.parse().ok()?;
    let day: u32 = date_parts.next()?.parse().ok()?;
    let time = time.split(['+', '-']).next().unwrap_or(time);
    let time = time.split('.').next().unwrap_or(time);
    let mut time_parts = time.split(':');
    let hour: u32 = time_parts.next()?.parse().ok()?;
    let minute: u32 = time_parts.next()?.parse().ok()?;
    let second: u32 = time_parts.next()?.parse().ok()?;
    let days = days_from_civil(year, month, day)?;
    Some(days * 86400 + hour as i64 * 3600 + minute as i64 * 60 + second as i64)
}

/// Howard Hinnant 的 civil-from-days 逆运算。1970-01-01 为 0。
fn days_from_civil(year: i32, month: u32, day: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || day == 0 || day > 31 {
        return None;
    }
    let year = year as i64;
    let month = month as i64;
    let day = day as i64;
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146097 + doe - 719468)
}

pub(crate) fn format_rfc3339(epoch: i64) -> String {
    let days = epoch.div_euclid(86400);
    let tod = epoch.rem_euclid(86400);
    let (year, month, day) = civil_from_days(days);
    let hour = tod / 3600;
    let minute = (tod % 3600) / 60;
    let second = tod % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m as u32, d as u32)
}

fn jwt_exp(token: &str) -> Option<i64> {
    jwt_object(token)?.get("exp").and_then(Value::as_i64)
}

pub(crate) fn chatgpt_account_id(token: &str) -> Option<String> {
    jwt_object(token)?
        .get("https://api.openai.com/auth")
        .and_then(|claim| claim.get("chatgpt_account_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn jwt_object(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let bytes = b64_decode(payload)?;
    serde_json::from_slice(&bytes).ok()
}

fn b64_decode(input: &str) -> Option<Vec<u8>> {
    fn val(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0;
    for byte in input.bytes() {
        if byte == b'=' {
            break;
        }
        acc = (acc << 6) | u32::from(val(byte)?);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

pub(crate) fn form_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub(crate) fn sanitize(body: &str, secrets: &[&str]) -> String {
    let mut text: String = body
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(180)
        .collect();
    for secret in secrets {
        if secret.len() >= 8 {
            text = text.replace(secret, "***");
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn write_cred(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn reads_cli_map_and_credential_list() {
        let dir = std::env::temp_dir().join(format!("astmora-accounts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let future = now_secs() + 3600;
        let cli = write_cred(
            &dir,
            "auth.json",
            &format!(
                r#"{{"https://auth.x.ai::client":{{"key":"access-one","refresh_token":"refresh-one","expires_at":"{}"}}}}"#,
                format_rfc3339(future)
            ),
        );
        let list = write_cred(
            &dir,
            "list.json",
            &format!(
                r#"[{{"email":"a@example.com","access_token":"access-two","refresh_token":"refresh-two","expires_at":{future},"oidc_client_id":"client-2"}}]"#
            ),
        );
        let loaded = load_file(&cli, None).unwrap();
        assert_eq!(loaded.access_token, "access-one");
        assert_eq!(loaded.client_id, DEFAULT_CLIENT_ID);
        let loaded = load_file(&list, Some("a@example.com")).unwrap();
        assert_eq!(loaded.access_token, "access-two");
        assert_eq!(loaded.client_id, "client-2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rfc3339_round_trip_uses_unix_epoch() {
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(format_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(parse_rfc3339("2026-11-06T00:00:00Z"), Some(1793923200));
    }

    #[tokio::test]
    async fn refresh_uses_form_post_and_hides_the_token() {
        let hits = Arc::new(AtomicUsize::new(0));
        let captured = Arc::new(std::sync::Mutex::new(String::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits2 = hits.clone();
        let captured2 = captured.clone();
        let app = axum::Router::new().route(
            "/token",
            axum::routing::post(move |body: axum::body::Bytes| {
                let hits2 = hits2.clone();
                let captured2 = captured2.clone();
                async move {
                    hits2.fetch_add(1, Ordering::SeqCst);
                    *captured2.lock().unwrap() = String::from_utf8_lossy(&body).to_string();
                    (
                        axum::http::StatusCode::BAD_REQUEST,
                        r#"{"error":"invalid_grant","refresh_token":"refresh-secret-value"}"#,
                    )
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir =
            std::env::temp_dir().join(format!("astmora-accounts-refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_cred(
            &dir,
            "cred.json",
            &format!(
                r#"{{"access_token":"expired-access","refresh_token":"refresh-secret-value","expires_at":1,"token_endpoint":"http://{addr}/token","email":"keep"}}"#
            ),
        );
        let error = AccountStore::new()
            .bearer(&reqwest::Client::new(), path.to_str().unwrap(), None)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("HTTP 400"));
        assert!(!error.contains("refresh-secret-value"));
        let sent = captured.lock().unwrap().clone();
        assert!(sent.contains("grant_type=refresh_token"));
        assert!(sent.contains("client_id=b1a00492-073a-47ea-816f-4c329264a828"));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("keep"));
        assert!(saved.contains("refresh-secret-value"));
        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn rotated_refresh_token_is_written_back() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new().route(
            "/token",
            axum::routing::post(|| async {
                axum::Json(serde_json::json!({
                    "access_token": "new-access",
                    "refresh_token": "new-refresh",
                    "expires_in": 3600,
                    "token_type": "Bearer"
                }))
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir =
            std::env::temp_dir().join(format!("astmora-accounts-rotate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_cred(
            &dir,
            "cred.json",
            &format!(
                r#"{{"email":"keep-me","access_token":"old-access","refresh_token":"old-refresh","expires_at":1,"token_endpoint":"http://{addr}/token"}}"#
            ),
        );
        let store = AccountStore::new();
        let token = store
            .bearer(&reqwest::Client::new(), path.to_str().unwrap(), None)
            .await
            .unwrap();
        assert_eq!(token.access_token, "new-access");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["email"], "keep-me");
        assert_eq!(saved["access_token"], "new-access");
        assert_eq!(saved["refresh_token"], "new-refresh");
        let again = store
            .bearer(&reqwest::Client::new(), path.to_str().unwrap(), None)
            .await
            .unwrap();
        assert_eq!(again.access_token, "new-access");
        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn force_refresh_hits_the_endpoint_even_when_the_access_token_is_valid() {
        let hits = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits2 = hits.clone();
        let app = axum::Router::new().route(
            "/token",
            axum::routing::post(move |body: axum::body::Bytes| {
                let hits2 = hits2.clone();
                async move {
                    hits2.fetch_add(1, Ordering::SeqCst);
                    let sent = String::from_utf8_lossy(&body);
                    assert!(sent.contains("refresh_token=old-refresh"));
                    assert!(!sent.contains("still-valid-access"));
                    axum::Json(serde_json::json!({
                        "access_token": "rotated-access",
                        "refresh_token": "old-refresh",
                        "expires_in": 1800
                    }))
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir =
            std::env::temp_dir().join(format!("astmora-accounts-force-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let original = format!(
            r#"{{"email":"keep-me","access_token":"still-valid-access","refresh_token":"old-refresh","expires_at":{},"token_endpoint":"http://{addr}/token"}}"#,
            now_secs() + 3600
        );
        let path = write_cred(&dir, "cred.json", &original);
        let store = AccountStore::new();
        let expires_at = store
            .force_refresh(&reqwest::Client::new(), path.to_str().unwrap(), None)
            .await
            .unwrap();
        assert!(expires_at > now_secs());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let saved = std::fs::read_to_string(&path).unwrap();
        assert_eq!(saved, original);
        assert!(!saved.contains("rotated-access"));
        let cached = store
            .bearer(&reqwest::Client::new(), path.to_str().unwrap(), None)
            .await
            .unwrap();
        assert_eq!(cached.access_token, "rotated-access");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn codex_refresh_posts_json_and_keeps_the_account() {
        let captured = Arc::new(std::sync::Mutex::new(String::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured2 = captured.clone();
        let app = axum::Router::new().route(
            "/token",
            axum::routing::post(move |body: axum::body::Bytes| {
                let captured2 = captured2.clone();
                async move {
                    *captured2.lock().unwrap() = String::from_utf8_lossy(&body).to_string();
                    axum::Json(serde_json::json!({
                        "access_token": "new-access",
                        "refresh_token": "new-refresh",
                        "id_token": "id-token-value",
                        "expires_in": 3600,
                        "token_type": "Bearer"
                    }))
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dir =
            std::env::temp_dir().join(format!("astmora-accounts-codex-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = write_cred(
            &dir,
            "auth.json",
            &format!(
                r#"{{"auth_mode":"chatgpt","tokens":{{"access_token":"old-access","refresh_token":"old-refresh","account_id":"acct_123","expires_at":1,"token_endpoint":"http://{addr}/token"}}}}"#
            ),
        );
        let issued = AccountStore::new()
            .bearer(&reqwest::Client::new(), path.to_str().unwrap(), None)
            .await
            .unwrap();
        assert_eq!(issued.access_token, "new-access");
        assert_eq!(issued.account_id, "acct_123");
        let sent: Value = serde_json::from_str(&captured.lock().unwrap()).unwrap();
        assert_eq!(sent["grant_type"], "refresh_token");
        assert_eq!(sent["client_id"], OPENAI_CLIENT_ID);
        assert_eq!(sent["refresh_token"], "old-refresh");
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["tokens"]["access_token"], "new-access");
        assert_eq!(saved["tokens"]["refresh_token"], "new-refresh");
        assert_eq!(saved["tokens"]["id_token"], "id-token-value");
        assert_eq!(saved["tokens"]["account_id"], "acct_123");
        assert!(saved["last_refresh"].as_str().unwrap().ends_with('Z'));
        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn codex_account_id_comes_from_the_access_token() {
        let dir =
            std::env::temp_dir().join(format!("astmora-accounts-codex-jwt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let access = "e30.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9hY2NvdW50X2lkIjoiYWNjdF9mcm9tX2p3dCJ9LCJleHAiOjQxMDI0NDQ4MDB9.e30";
        let path = write_cred(
            &dir,
            "auth.json",
            &format!(
                r#"{{"auth_mode":"chatgpt","tokens":{{"access_token":"{access}","refresh_token":"unused-refresh"}}}}"#
            ),
        );
        let issued = AccountStore::new()
            .bearer(&reqwest::Client::new(), path.to_str().unwrap(), None)
            .await
            .unwrap();
        assert_eq!(issued.access_token, access);
        assert_eq!(issued.account_id, "acct_from_jwt");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
