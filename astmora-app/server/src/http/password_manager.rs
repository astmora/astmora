use std::{
    collections::{BTreeMap, HashSet},
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    extract::{Extension, Path, Query, Request, State},
    http::StatusCode,
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    browser::BrowserManager,
    domain::{
        host_matches_allowlist, validate_id, CredentialFilter, CredentialKind, CredentialScope,
        CredentialView, UpsertCredentialRequest,
    },
};

use super::{ApiError, AppState};

const MAX_PASSWORD_CSV_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_PASSWORD_CSV_IMPORT_COUNT: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TotpAlgo {
    Sha1,
    Sha256,
    Sha512,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TotpConfig {
    pub secret: Vec<u8>,
    pub digits: u32,
    pub period: u64,
    pub algo: TotpAlgo,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct TotpCode {
    pub code: String,
    pub remaining_secs: u64,
    pub period: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedCsvPassword {
    pub name: String,
    pub url: String,
    pub host: String,
    pub username: String,
    pub password: String,
    pub totp_secret: Option<String>,
    pub note: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct MatchesQuery {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub tab_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct FillPasswordBody {
    pub credential_id: String,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub submit: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct DetectFormBody {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub tab_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SaveCurrentPasswordBody {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub credential_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub totp_secret: Option<String>,
    #[serde(default)]
    pub allow_agent_autofill: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct FillGeneratedPasswordBody {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub length: Option<usize>,
    #[serde(default)]
    pub include_symbols: Option<bool>,
    #[serde(default)]
    pub save_to_vault: Option<bool>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub allow_agent_autofill: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ImportCsvPasswordsBody {
    pub content: String,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default = "default_true")]
    pub skip_duplicates: bool,
    #[serde(default)]
    pub allow_agent_autofill: bool,
}

fn default_true() -> bool {
    true
}

pub fn extract_http_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = reqwest::Url::parse(trimmed) {
        if matches!(parsed.scheme(), "http" | "https") {
            return parsed
                .host_str()
                .map(|h| h.to_ascii_lowercase())
                .filter(|h| !h.is_empty());
        }
        return None;
    }
    if !trimmed.contains("://") && !trimmed.contains(' ') {
        if let Ok(parsed) = reqwest::Url::parse(&format!("https://{trimmed}")) {
            return parsed
                .host_str()
                .map(|h| h.to_ascii_lowercase())
                .filter(|h| !h.is_empty());
        }
    }
    None
}

pub fn normalize_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let normalized = if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        format!("https://{}", &trimmed[8..])
    } else if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        format!("http://{}", &trimmed[7..])
    } else if !trimmed.contains("://") && trimmed.contains('.') {
        format!("https://{trimmed}")
    } else {
        return None;
    };
    let parsed = reqwest::Url::parse(&normalized).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    parsed.host_str().filter(|h| !h.is_empty())?;
    Some(normalized)
}

pub fn extract_http_origin(raw: &str) -> String {
    let Ok(parsed) = reqwest::Url::parse(raw.trim()) else {
        return String::new();
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return String::new();
    }
    let Some(host) = parsed.host_str() else {
        return String::new();
    };
    match parsed.port() {
        Some(port) => format!("{}://{}:{}", parsed.scheme(), host, port),
        None => format!("{}://{}", parsed.scheme(), host),
    }
}

fn decode_base32(raw: &str) -> Result<Vec<u8>, String> {
    let mut buffer: u32 = 0;
    let mut bits_left: u8 = 0;
    let mut out = Vec::new();
    for ch in raw.chars() {
        if ch.is_ascii_whitespace() || ch == '-' || ch == '=' {
            continue;
        }
        let val: u32 = match ch.to_ascii_uppercase() {
            'A'..='Z' => (ch.to_ascii_uppercase() as u8 - b'A') as u32,
            '2'..='7' => (ch as u8 - b'2' + 26) as u32,
            _ => return Err(format!("无效的 Base32 TOTP 密钥字符 '{ch}'")),
        };
        buffer = (buffer << 5) | val;
        bits_left += 5;
        if bits_left >= 8 {
            bits_left -= 8;
            out.push(((buffer >> bits_left) & 0xFF) as u8);
        }
    }
    if out.is_empty() {
        return Err("TOTP 密钥为空".to_owned());
    }
    Ok(out)
}

pub fn parse_totp_secret(raw: &str) -> Result<TotpConfig, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("TOTP 密钥不能为空".to_owned());
    }

    if trimmed.to_ascii_lowercase().starts_with("otpauth://") {
        let parsed =
            reqwest::Url::parse(trimmed).map_err(|e| format!("无效的 otpauth URI: {e}"))?;
        let mut secret_b32: Option<String> = None;
        let mut digits: u32 = 6;
        let mut period: u64 = 30;
        let mut algo = TotpAlgo::Sha1;
        for (k, v) in parsed.query_pairs() {
            match k.to_ascii_lowercase().as_str() {
                "secret" => secret_b32 = Some(v.into_owned()),
                "digits" => {
                    if let Ok(d) = v.parse::<u32>() {
                        digits = d.clamp(6, 8);
                    }
                }
                "period" => {
                    if let Ok(p) = v.parse::<u64>() {
                        period = p.clamp(10, 120);
                    }
                }
                "algorithm" => {
                    algo = match v.to_ascii_uppercase().as_str() {
                        "SHA256" => TotpAlgo::Sha256,
                        "SHA512" => TotpAlgo::Sha512,
                        _ => TotpAlgo::Sha1,
                    };
                }
                _ => {}
            }
        }
        let secret = decode_base32(
            secret_b32
                .as_deref()
                .ok_or_else(|| "otpauth URI 缺少 secret 参数".to_owned())?,
        )?;
        return Ok(TotpConfig {
            secret,
            digits,
            period,
            algo,
        });
    }

    let secret = decode_base32(trimmed)?;
    Ok(TotpConfig {
        secret,
        digits: 6,
        period: 30,
        algo: TotpAlgo::Sha1,
    })
}

fn sha_digest(algo: TotpAlgo, data1: &[u8], data2: Option<&[u8]>) -> Vec<u8> {
    match algo {
        TotpAlgo::Sha1 => {
            use sha1::Digest;
            let mut h = sha1::Sha1::new();
            h.update(data1);
            if let Some(d2) = data2 {
                h.update(d2);
            }
            h.finalize().to_vec()
        }
        TotpAlgo::Sha256 => {
            use sha2::Digest;
            let mut h = sha2::Sha256::new();
            h.update(data1);
            if let Some(d2) = data2 {
                h.update(d2);
            }
            h.finalize().to_vec()
        }
        TotpAlgo::Sha512 => {
            use sha2::Digest;
            let mut h = sha2::Sha512::new();
            h.update(data1);
            if let Some(d2) = data2 {
                h.update(d2);
            }
            h.finalize().to_vec()
        }
    }
}

fn hmac_digest(algo: TotpAlgo, key: &[u8], msg: &[u8]) -> Vec<u8> {
    let block_size = match algo {
        TotpAlgo::Sha1 | TotpAlgo::Sha256 => 64usize,
        TotpAlgo::Sha512 => 128usize,
    };
    let mut padded_key = vec![0u8; block_size];
    if key.len() > block_size {
        let hashed = sha_digest(algo, key, None);
        padded_key[..hashed.len()].copy_from_slice(&hashed);
    } else {
        padded_key[..key.len()].copy_from_slice(key);
    }

    let mut ipad = vec![0x36u8; block_size];
    let mut opad = vec![0x5cu8; block_size];
    for i in 0..block_size {
        ipad[i] ^= padded_key[i];
        opad[i] ^= padded_key[i];
    }

    let inner = sha_digest(algo, &ipad, Some(msg));
    sha_digest(algo, &opad, Some(&inner))
}

pub fn generate_totp_at(cfg: &TotpConfig, unix_secs: u64) -> TotpCode {
    let period = cfg.period.max(1);
    let digits = cfg.digits.clamp(6, 8);
    let counter = unix_secs / period;
    let remaining_secs = period - (unix_secs % period);

    let mac = hmac_digest(cfg.algo, &cfg.secret, &counter.to_be_bytes());
    let offset = (*mac.last().unwrap_or(&0) & 0x0f) as usize;
    let bin_code: u32 = if offset + 4 <= mac.len() {
        (((mac[offset] & 0x7f) as u32) << 24)
            | ((mac[offset + 1] as u32) << 16)
            | ((mac[offset + 2] as u32) << 8)
            | (mac[offset + 3] as u32)
    } else {
        0
    };
    let modulo = 10u32.pow(digits);
    let otp = bin_code % modulo;
    let code = format!("{otp:0width$}", width = digits as usize);

    TotpCode {
        code,
        remaining_secs,
        period,
    }
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn extract_totp_from_secrets(secrets: &BTreeMap<String, String>) -> Option<TotpCode> {
    for key in ["totp_secret", "totp", "otp_secret", "otp", "2fa_secret"] {
        if let Some(raw) = secrets.get(key) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                if let Ok(cfg) = parse_totp_secret(trimmed) {
                    return Some(generate_totp_at(&cfg, current_unix_secs()));
                }
            }
        }
    }
    None
}

fn next_csprng_u32(pool: &mut Vec<u8>) -> u32 {
    if pool.len() < 4 {
        pool.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    let a = pool.pop().unwrap_or(0) as u32;
    let b = pool.pop().unwrap_or(0) as u32;
    let c = pool.pop().unwrap_or(0) as u32;
    let d = pool.pop().unwrap_or(0) as u32;
    (a << 24) | (b << 16) | (c << 8) | d
}

pub fn generate_strong_password(length: usize, include_symbols: bool) -> String {
    let len = length.clamp(12, 64);
    const UPPER: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
    const LOWER: &[u8] = b"abcdefghijkmnopqrstuvwxyz";
    const DIGITS: &[u8] = b"23456789";
    const SYMBOLS: &[u8] = b"!@#$%^&*-_=+?";

    let mut pool = Vec::with_capacity(64);
    let mut pick = |set: &[u8]| -> char {
        let idx = (next_csprng_u32(&mut pool) as usize) % set.len();
        set[idx] as char
    };

    let mut chars = Vec::with_capacity(len);
    chars.push(pick(UPPER));
    chars.push(pick(LOWER));
    chars.push(pick(DIGITS));
    if include_symbols {
        chars.push(pick(SYMBOLS));
    }

    let mut all = Vec::with_capacity(UPPER.len() + LOWER.len() + DIGITS.len() + SYMBOLS.len());
    all.extend_from_slice(UPPER);
    all.extend_from_slice(LOWER);
    all.extend_from_slice(DIGITS);
    if include_symbols {
        all.extend_from_slice(SYMBOLS);
    }

    while chars.len() < len {
        chars.push(pick(&all));
    }

    // Fisher-Yates shuffle
    for i in (1..chars.len()).rev() {
        let j = (next_csprng_u32(&mut pool) as usize) % (i + 1);
        chars.swap(i, j);
    }

    chars.into_iter().collect()
}

fn parse_csv_records(raw: &str) -> Vec<Vec<String>> {
    let clean = raw.trim_start_matches('\u{feff}');
    let mut records = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = clean.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else {
            match ch {
                '"' if field.is_empty() => in_quotes = true,
                ',' => {
                    row.push(std::mem::take(&mut field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    if row.iter().any(|c| !c.is_empty()) {
                        records.push(std::mem::take(&mut row));
                    } else {
                        row.clear();
                    }
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    if row.iter().any(|c| !c.is_empty()) {
                        records.push(std::mem::take(&mut row));
                    } else {
                        row.clear();
                    }
                }
                _ => field.push(ch),
            }
        }
    }

    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        if row.iter().any(|c| !c.is_empty()) {
            records.push(row);
        }
    }
    records
}

fn find_csv_column(headers: &[String], candidates: &[&str]) -> Option<usize> {
    for cand in candidates {
        if let Some(pos) = headers.iter().position(|h| h == cand) {
            return Some(pos);
        }
    }
    None
}

pub fn parse_password_csv(raw: &str) -> Result<Vec<ParsedCsvPassword>, String> {
    let records = parse_csv_records(raw);
    if records.len() < 2 {
        return Err("CSV 文件为空或缺少密码数据行".to_owned());
    }
    let headers: Vec<String> = records[0]
        .iter()
        .map(|h| h.trim().to_ascii_lowercase().replace([' ', '-'], "_"))
        .collect();

    let url_col = find_csv_column(
        &headers,
        &[
            "url",
            "login_uri",
            "website",
            "origin",
            "hostname",
            "signon_realm",
        ],
    );
    let user_col = find_csv_column(&headers, &["username", "login_username", "user", "email"]);
    let pass_col = find_csv_column(&headers, &["password", "login_password", "pass"]);
    let name_col = find_csv_column(&headers, &["name", "title", "service"]);
    let totp_col = find_csv_column(&headers, &["login_totp", "otpauth", "totp", "totp_secret"]);
    let note_col = find_csv_column(&headers, &["note", "notes", "comment", "comments"]);

    let Some(url_idx) = url_col else {
        return Err("未识别到 CSV 中的网址列（需要 url / login_uri / website）".to_owned());
    };
    let Some(pass_idx) = pass_col else {
        return Err("未识别到 CSV 中的密码列（需要 password / login_password）".to_owned());
    };

    let mut out = Vec::new();
    let mut seen_keys = HashSet::new();

    for row in records.into_iter().skip(1) {
        let raw_url = row.get(url_idx).map(String::as_str).unwrap_or("").trim();
        let Some(url) = normalize_http_url(raw_url) else {
            continue;
        };
        let Some(host) = extract_http_host(&url) else {
            continue;
        };
        let password = row.get(pass_idx).map(String::as_str).unwrap_or("");
        if password.is_empty() {
            continue;
        }
        let username = user_col
            .and_then(|idx| row.get(idx))
            .map(String::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();

        let dedup = (host.clone(), username.to_ascii_lowercase());
        if !seen_keys.insert(dedup) {
            continue;
        }

        let raw_name = name_col
            .and_then(|idx| row.get(idx))
            .map(String::as_str)
            .unwrap_or("")
            .trim();
        let name = if raw_name.is_empty() {
            host.clone()
        } else {
            raw_name.to_owned()
        };

        let totp_secret = totp_col
            .and_then(|idx| row.get(idx))
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && parse_totp_secret(s).is_ok())
            .map(ToOwned::to_owned);

        let note = note_col
            .and_then(|idx| row.get(idx))
            .map(String::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();

        out.push(ParsedCsvPassword {
            name,
            url,
            host,
            username,
            password: password.to_owned(),
            totp_secret,
            note,
        });
    }

    if out.is_empty() {
        return Err("未在 CSV 中找到有效的 http/https 网址及密码记录".to_owned());
    }
    Ok(out)
}

fn fnv1a_32(input: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for b in input.as_bytes() {
        hash ^= *b as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

pub fn make_password_credential_id(
    host: &str,
    username: &str,
    used_ids: &mut HashSet<String>,
) -> String {
    let mut slug = String::with_capacity(32);
    let mut last_dash = false;
    for ch in host.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 30 {
            break;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        slug.push_str("site");
    }
    let digest = fnv1a_32(&format!("{}|{}", host.to_ascii_lowercase(), username));
    let base = format!("pw-{slug}-{digest:06x}");
    let mut candidate = base.chars().take(60).collect::<String>();
    let mut counter = 2usize;
    while used_ids.contains(&candidate) || validate_id(&candidate).is_err() {
        candidate = format!("{}-{counter}", base.chars().take(52).collect::<String>());
        counter += 1;
    }
    used_ids.insert(candidate.clone());
    candidate
}

pub fn effective_view_allowed_hosts(view: &CredentialView) -> Vec<String> {
    if !view.allowed_hosts.is_empty() {
        return view.allowed_hosts.clone();
    }
    if let Some(host) = extract_http_host(&view.base_url) {
        return vec![host];
    }
    Vec::new()
}

pub fn is_web_fillable_credential(view: &CredentialView) -> bool {
    if view.kind == CredentialKind::BasicAuth {
        return true;
    }
    view.field_keys
        .iter()
        .any(|k| matches!(k.as_str(), "password" | "totp_secret" | "totp"))
        || view.public_fields.contains_key("username")
}

pub fn match_credentials_for_host<'a>(
    views: &'a [CredentialView],
    target_host: &str,
) -> Vec<&'a CredentialView> {
    let host = target_host.trim().to_ascii_lowercase();
    if host.is_empty() {
        return Vec::new();
    }
    let mut matched: Vec<&CredentialView> = views
        .iter()
        .filter(|view| {
            if !view.enabled || view.is_expired || !is_web_fillable_credential(view) {
                return false;
            }
            let allowlist = effective_view_allowed_hosts(view);
            if allowlist.is_empty() {
                return false;
            }
            host_matches_allowlist(&host, &allowlist)
        })
        .collect();

    matched.sort_by(|a, b| {
        let a_basic = a.kind == CredentialKind::BasicAuth;
        let b_basic = b.kind == CredentialKind::BasicAuth;
        b_basic
            .cmp(&a_basic)
            .then_with(|| b.use_count.cmp(&a.use_count))
            .then_with(|| a.name.cmp(&b.name))
    });
    matched
}

const DETECT_LOGIN_FIELDS_JS: &str = r#"(() => {
  const roots = [];
  const collectRoots = (root) => {
    roots.push(root);
    const all = root.querySelectorAll ? root.querySelectorAll('*') : [];
    for (const el of all) {
      if (el.shadowRoot) collectRoots(el.shadowRoot);
    }
  };
  collectRoots(document);

  const isVisible = (el) => {
    if (!el || el.disabled || el.readOnly) return false;
    const style = window.getComputedStyle(el);
    if (!style || style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') return false;
    const rect = el.getBoundingClientRect();
    return rect.width >= 12 && rect.height >= 12 && rect.bottom >= 0 && rect.right >= 0;
  };
  const centerOf = (el) => {
    if (!el) return null;
    const rect = el.getBoundingClientRect();
    if (!rect || rect.width <= 0 || rect.height <= 0) return null;
    return { x: Math.round(rect.left + rect.width / 2), y: Math.round(rect.top + rect.height / 2) };
  };
  const attrText = (el) => [
    el.getAttribute('autocomplete') || '',
    el.getAttribute('name') || '',
    el.getAttribute('id') || '',
    el.getAttribute('placeholder') || '',
    el.getAttribute('aria-label') || '',
    el.getAttribute('inputmode') || '',
  ].join(' ').toLowerCase();

  const inputs = [];
  for (const root of roots) {
    for (const el of root.querySelectorAll('input')) {
      if (isVisible(el)) inputs.push(el);
    }
  }

  const passwords = inputs.filter((el) => (el.type || '').toLowerCase() === 'password');
  const firstPwd = passwords[0] || null;

  let totpInput = inputs.find((el) => {
    const t = (el.type || '').toLowerCase();
    if (t === 'password' || t === 'hidden' || t === 'checkbox' || t === 'radio' || t === 'submit') return false;
    const meta = attrText(el);
    if (meta.includes('one-time-code') || /\b(totp|otp|2fa|mfa)\b/.test(meta) || /验证码|动态码|口令/.test(meta)) return true;
    const maxLen = parseInt(el.getAttribute('maxlength') || '0', 10);
    return (maxLen === 6 || maxLen === 8) && !firstPwd;
  }) || null;

  const userCandidates = inputs.filter((el) => {
    if (el === totpInput) return false;
    const t = (el.type || 'text').toLowerCase();
    if (!['text', 'email', 'tel', ''].includes(t)) return false;
    const meta = attrText(el);
    if (meta.includes('search') || el.getAttribute('role') === 'searchbox') return false;
    return true;
  });

  let userInput = null;
  if (firstPwd && firstPwd.form) {
    const sameForm = userCandidates.filter((el) => el.form === firstPwd.form);
    if (sameForm.length > 0) userInput = sameForm[sameForm.length - 1];
  }
  if (!userInput) {
    userInput = userCandidates.find((el) => {
      const t = (el.type || '').toLowerCase();
      const meta = attrText(el);
      return t === 'email' || meta.includes('username') || /\b(user|email|mail|login|account|phone|mobile)\b/.test(meta) || /账号|手机|邮箱|用户名|账户/.test(meta);
    }) || null;
  }
  if (!userInput && firstPwd) {
    const pwdIdx = inputs.indexOf(firstPwd);
    for (let i = pwdIdx - 1; i >= 0; i--) {
      if (userCandidates.includes(inputs[i])) {
        userInput = inputs[i];
        break;
      }
    }
  }

  let submitEl = null;
  const scope = (firstPwd && firstPwd.form) || (userInput && userInput.form) || document;
  const buttons = Array.from(scope.querySelectorAll('button, input[type="submit"]')).filter((el) => !el.disabled);
  submitEl = buttons.find((el) => (el.type || '').toLowerCase() === 'submit' && isVisible(el))
    || buttons.find((el) => {
      if (!isVisible(el)) return false;
      const txt = ((el.innerText || el.value || el.getAttribute('aria-label') || '') + '').toLowerCase();
      return /log\s*in|sign\s*in|submit|continue|next|verify|登录|登陆|继续|下一步|确认/.test(txt);
    })
    || null;

  const activeEl = document.activeElement;
  const activeEditable = activeEl && (activeEl.tagName === 'INPUT' || activeEl.tagName === 'TEXTAREA' || activeEl.isContentEditable)
    ? centerOf(activeEl)
    : null;

  return {
    url: location.href || '',
    title: document.title || '',
    username_rect: centerOf(userInput),
    password_rect: centerOf(firstPwd),
    password_rects: passwords.map(centerOf).filter(Boolean),
    totp_rect: centerOf(totpInput),
    submit_rect: centerOf(submitEl),
    active_rect: activeEditable,
    username_value: userInput && typeof userInput.value === 'string' ? userInput.value.trim() : '',
    has_password_value: Boolean(firstPwd && typeof firstPwd.value === 'string' && firstPwd.value.length > 0),
  };
})()"#;

const READ_LIVE_PASSWORD_JS: &str = r#"(() => {
  const roots = [];
  const collectRoots = (root) => {
    roots.push(root);
    const all = root.querySelectorAll ? root.querySelectorAll('*') : [];
    for (const el of all) {
      if (el.shadowRoot) collectRoots(el.shadowRoot);
    }
  };
  collectRoots(document);
  let pw = '';
  for (const root of roots) {
    for (const el of root.querySelectorAll('input[type="password"]')) {
      if (!el.disabled && typeof el.value === 'string' && el.value.length > 0) {
        pw = el.value;
        break;
      }
    }
    if (pw) break;
  }
  return pw;
})()"#;

#[derive(Clone, Copy, Debug)]
struct RectPoint {
    x: f64,
    y: f64,
}

fn parse_rect_point(val: &Value) -> Option<RectPoint> {
    let x = val.get("x").and_then(Value::as_f64)?;
    let y = val.get("y").and_then(Value::as_f64)?;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    Some(RectPoint { x, y })
}

async fn ensure_tab_active(browser: &BrowserManager, tab_id: Option<&str>) {
    let Some(tid) = tab_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let snap = browser.state_snapshot();
    let current_active = snap
        .get("active")
        .and_then(|a| a.get("id"))
        .and_then(Value::as_str);
    if current_active != Some(tid) {
        let _ = browser.activate_tab(tid).await;
    }
}

async fn click_clear_and_insert_text(
    browser: &BrowserManager,
    pt: RectPoint,
    text: &str,
) -> Result<(), String> {
    let _ = browser
        .dispatch_input(&json!({
            "type": "pointerdown",
            "x": pt.x,
            "y": pt.y,
            "button": "left",
            "buttons": 1,
            "click_count": 1,
        }))
        .await?;
    let _ = browser
        .dispatch_input(&json!({
            "type": "pointerup",
            "x": pt.x,
            "y": pt.y,
            "button": "left",
            "buttons": 0,
            "click_count": 1,
        }))
        .await?;
    let _ = browser
        .dispatch_input(&json!({ "type": "key", "key": "Control+a" }))
        .await?;
    let _ = browser
        .dispatch_input(&json!({ "type": "key", "key": "backspace" }))
        .await?;
    browser
        .dispatch_input(&json!({ "type": "type", "text": text }))
        .await
}

fn find_matching_credential_id_for_save(
    views: &[CredentialView],
    host: &str,
    username: &str,
) -> Option<String> {
    let lower_user = username.trim().to_ascii_lowercase();
    let matches = match_credentials_for_host(views, host);
    if !lower_user.is_empty() {
        if let Some(exact) = matches.iter().find(|v| {
            v.public_fields
                .get("username")
                .map(|u| u.trim().to_ascii_lowercase())
                .as_deref()
                == Some(lower_user.as_str())
        }) {
            return Some(exact.id.clone());
        }
    }
    None
}

fn save_browser_password_entry(
    state: &AppState,
    existing_id: Option<&str>,
    name: &str,
    host: &str,
    origin: &str,
    username: &str,
    password: &str,
    totp_secret: Option<&str>,
    allow_agent_autofill: bool,
) -> Result<(CredentialView, bool), ApiError> {
    let store = state.runtime.credentials();
    let (all_views, _) = store.list_views(&CredentialFilter {
        include_disabled: true,
        ..Default::default()
    })?;
    let resolved_id = existing_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| find_matching_credential_id_for_save(&all_views, host, username));
    let is_update = resolved_id.is_some();

    let id = match resolved_id {
        Some(existing) => existing,
        None => {
            let mut used: HashSet<String> = all_views.iter().map(|v| v.id.clone()).collect();
            make_password_credential_id(host, username, &mut used)
        }
    };

    let mut public_fields = BTreeMap::new();
    if !username.trim().is_empty() {
        public_fields.insert("username".to_owned(), username.trim().to_owned());
    }
    let mut secrets = BTreeMap::new();
    if !password.is_empty() {
        secrets.insert("password".to_owned(), password.to_owned());
    }
    if let Some(totp) = totp_secret.map(str::trim).filter(|s| !s.is_empty()) {
        parse_totp_secret(totp).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
        secrets.insert("totp_secret".to_owned(), totp.to_owned());
    }

    if !is_update && secrets.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "请先在网页或上方输入框填写密码（或 2FA 密钥）后再保存",
        ));
    }

    let clean_name = if name.trim().is_empty() {
        if username.trim().is_empty() {
            host.to_owned()
        } else {
            format!("{host} ({})", username.trim())
        }
    } else {
        name.trim().to_owned()
    };

    let view = store.upsert(UpsertCredentialRequest {
        id: id.clone(),
        name: Some(clean_name),
        kind: Some(CredentialKind::BasicAuth),
        system: Some(host.to_owned()),
        base_url: Some(origin.to_owned()),
        allowed_hosts: Some(vec![host.to_owned()]),
        tags: if is_update {
            None
        } else {
            Some(vec!["browser-password".to_owned()])
        },
        scope: Some(CredentialScope::Global),
        public_fields: Some(public_fields),
        secrets: if secrets.is_empty() {
            None
        } else {
            Some(secrets)
        },
        merge_secrets: true,
        require_approval: Some(!allow_agent_autofill),
        enabled: Some(true),
        created_by: Some("user".to_owned()),
        ..Default::default()
    })?;

    let _ = store.record_usage(
        &view.id,
        "user",
        "browser",
        if is_update { "update" } else { "save" },
        host,
        true,
        &format!("saved browser login via password manager for '{host}'"),
        false,
    );
    Ok((view, is_update))
}

/// `GET /api/browser/passwords/matches`
pub async fn get_browser_password_matches(
    State(state): State<AppState>,
    Extension(browser): Extension<BrowserManager>,
    Query(query): Query<MatchesQuery>,
) -> Result<Json<Value>, ApiError> {
    let browser = browser.for_agent(query.agent_id.as_deref());
    let mut url = query.url.unwrap_or_default().trim().to_owned();
    if url.is_empty() || url == "about:blank" {
        if let Ok(val) = browser
            .evaluate_js("location.href", query.tab_id.as_deref())
            .await
        {
            if let Some(live) = val.as_str() {
                url = live.trim().to_owned();
            }
        }
    }

    let Some(host) = extract_http_host(&url) else {
        return Ok(Json(json!({
            "ok": true,
            "host": "",
            "url": url,
            "matches": [],
        })));
    };

    let store = state.runtime.credentials();
    let (views, _) = store.list_views(&CredentialFilter {
        include_disabled: false,
        ..Default::default()
    })?;
    let matched = match_credentials_for_host(&views, &host);
    let mut items = Vec::with_capacity(matched.len());
    for view in matched {
        let totp = store
            .resolve_unscoped(&view.id)
            .ok()
            .and_then(|res| extract_totp_from_secrets(res.secrets()));
        items.push(json!({
            "id": view.id,
            "name": view.name,
            "kind": view.kind,
            "system": view.system,
            "base_url": view.base_url,
            "allowed_hosts": view.allowed_hosts,
            "username": view.public_fields.get("username").cloned().unwrap_or_default(),
            "has_password": view.field_keys.iter().any(|k| k == "password"),
            "has_totp": totp.is_some(),
            "totp": totp,
            "require_approval": view.require_approval,
            "use_count": view.use_count,
            "last_used_at": view.last_used_at,
        }));
    }

    Ok(Json(json!({
        "ok": true,
        "host": host,
        "url": url,
        "matches": items,
    })))
}

/// `POST /api/browser/passwords/detect-form`
pub async fn detect_browser_login_form(
    Extension(browser): Extension<BrowserManager>,
    Json(body): Json<DetectFormBody>,
) -> Result<Json<Value>, ApiError> {
    let browser = browser.for_agent(body.agent_id.as_deref());
    let tab_id = body.tab_id.as_deref();
    let info = browser
        .evaluate_js(DETECT_LOGIN_FIELDS_JS, tab_id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("检测页面表单失败: {e}")))?;

    let url = info
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let host = extract_http_host(&url).unwrap_or_default();
    let title = info
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let username = info
        .get("username_value")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();

    Ok(Json(json!({
        "ok": true,
        "url": url,
        "host": host,
        "title": title,
        "username": username,
        "has_username_input": info.get("username_rect").is_some_and(|v| !v.is_null()),
        "has_password_input": info.get("password_rect").is_some_and(|v| !v.is_null()),
        "has_password_value": info.get("has_password_value").and_then(Value::as_bool).unwrap_or(false),
        "has_totp_input": info.get("totp_rect").is_some_and(|v| !v.is_null()),
    })))
}

/// `POST /api/browser/passwords/fill`
pub async fn fill_browser_password(
    State(state): State<AppState>,
    Extension(browser): Extension<BrowserManager>,
    Json(body): Json<FillPasswordBody>,
) -> Result<Json<Value>, ApiError> {
    let cred_id = body.credential_id.trim();
    if cred_id.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "缺少 credential_id"));
    }

    let store = state.runtime.credentials();
    let resolved = store.resolve_unscoped(cred_id)?;
    if !resolved.view.enabled || resolved.view.is_expired {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "该凭证已被禁用或已过期",
        ));
    }

    let browser = browser.for_agent(body.agent_id.as_deref());
    ensure_tab_active(&browser, body.tab_id.as_deref()).await;

    let info = browser
        .evaluate_js(DETECT_LOGIN_FIELDS_JS, body.tab_id.as_deref())
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("读取页面表单失败: {e}")))?;

    let live_url = info.get("url").and_then(Value::as_str).unwrap_or("");
    let Some(live_host) = extract_http_host(live_url) else {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "当前页面不是受信任的 http/https 网址，已阻止自动填充",
        ));
    };

    let allowed_hosts = resolved.effective_allowed_hosts();
    if allowed_hosts.is_empty() || !host_matches_allowlist(&live_host, &allowed_hosts) {
        let msg = format!(
            "防钓鱼拦截：凭证 '{}' 仅允许用于 {:?}，当前域名为 '{}'",
            resolved.view.name, allowed_hosts, live_host
        );
        let _ = store.record_usage(
            &resolved.view.id,
            "user",
            "browser",
            "browser_autofill",
            &live_host,
            false,
            &msg,
            false,
        );
        return Err(ApiError::new(StatusCode::FORBIDDEN, msg));
    }

    let mode = body
        .mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("login")
        .to_ascii_lowercase();

    let username = resolved
        .view
        .public_fields
        .get("username")
        .map(String::as_str)
        .or_else(|| resolved.field("username"))
        .unwrap_or("")
        .trim()
        .to_owned();
    let password = resolved
        .field("password")
        .map(ToOwned::to_owned)
        .unwrap_or_default();

    let user_pt = info.get("username_rect").and_then(parse_rect_point);
    let pass_pt = info.get("password_rect").and_then(parse_rect_point);
    let totp_pt = info
        .get("totp_rect")
        .and_then(parse_rect_point)
        .or_else(|| info.get("active_rect").and_then(parse_rect_point));
    let submit_pt = info.get("submit_rect").and_then(parse_rect_point);

    let mut filled_fields = Vec::new();
    match mode.as_str() {
        "username" => {
            if username.is_empty() {
                return Err(ApiError::new(StatusCode::BAD_REQUEST, "该凭证未保存用户名"));
            }
            let Some(pt) = user_pt.or_else(|| info.get("active_rect").and_then(parse_rect_point))
            else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "当前页面未检测到用户名/邮箱输入框，请先点击对应输入框",
                ));
            };
            click_clear_and_insert_text(&browser, pt, &username)
                .await
                .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
            filled_fields.push("username");
        }
        "password" => {
            if password.is_empty() {
                return Err(ApiError::new(StatusCode::BAD_REQUEST, "该凭证未保存密码"));
            }
            let Some(pt) = pass_pt.or_else(|| info.get("active_rect").and_then(parse_rect_point))
            else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "当前页面未检测到密码输入框，请先点击密码框",
                ));
            };
            click_clear_and_insert_text(&browser, pt, &password)
                .await
                .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
            filled_fields.push("password");
        }
        "totp" => {
            let Some(totp) = extract_totp_from_secrets(resolved.secrets()) else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "该凭证未配置 2FA TOTP 密钥",
                ));
            };
            let Some(pt) = totp_pt else {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "未检测到 2FA 验证码输入框，请先点击验证码输入框再填充",
                ));
            };
            click_clear_and_insert_text(&browser, pt, &totp.code)
                .await
                .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
            filled_fields.push("totp");
        }
        _ => {
            if user_pt.is_none() && pass_pt.is_none() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "当前页面未检测到可见的登录输入框，请先切到登录页面或点击输入框",
                ));
            }
            if let (Some(pt), false) = (user_pt, username.is_empty()) {
                click_clear_and_insert_text(&browser, pt, &username)
                    .await
                    .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
                filled_fields.push("username");
            }
            if let (Some(pt), false) = (pass_pt, password.is_empty()) {
                click_clear_and_insert_text(&browser, pt, &password)
                    .await
                    .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
                filled_fields.push("password");
            }
            if filled_fields.is_empty() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "页面输入框与当前凭证已保存字段不匹配（请检查是否缺少用户名或密码）",
                ));
            }
        }
    }

    if body.submit {
        if let Some(sub) = submit_pt {
            let _ = browser
                .dispatch_input(&json!({
                    "type": "pointerdown", "x": sub.x, "y": sub.y,
                    "button": "left", "buttons": 1, "click_count": 1,
                }))
                .await;
            let _ = browser
                .dispatch_input(&json!({
                    "type": "pointerup", "x": sub.x, "y": sub.y,
                    "button": "left", "buttons": 0, "click_count": 1,
                }))
                .await;
        } else {
            let _ = browser
                .dispatch_input(&json!({ "type": "key", "key": "enter" }))
                .await;
        }
    }

    let _ = store.record_usage(
        &resolved.view.id,
        "user",
        "browser",
        "browser_autofill",
        &live_host,
        true,
        &format!("filled [{}] on '{}'", filled_fields.join(", "), live_host),
        true,
    );

    Ok(Json(json!({
        "ok": true,
        "credential_id": resolved.view.id,
        "host": live_host,
        "filled_fields": filled_fields,
    })))
}

/// `POST /api/browser/passwords/save-current`
pub async fn save_browser_current_password(
    State(state): State<AppState>,
    Extension(browser): Extension<BrowserManager>,
    Json(body): Json<SaveCurrentPasswordBody>,
) -> Result<Json<Value>, ApiError> {
    let browser = browser.for_agent(body.agent_id.as_deref());
    let tab_id = body.tab_id.as_deref();
    let info = browser
        .evaluate_js(DETECT_LOGIN_FIELDS_JS, tab_id)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("读取当前页面失败: {e}")))?;

    let live_url = info.get("url").and_then(Value::as_str).unwrap_or("");
    let Some(host) = extract_http_host(live_url) else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "请先打开有效的 http/https 网页再保存账号密码",
        ));
    };
    let origin = extract_http_origin(live_url);

    let username = body
        .username
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            info.get("username_value")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned()
        });

    // If caller left password blank, read typed value directly over CDP without echoing back to frontend.
    let password = if let Some(explicit) = body.password.as_deref().filter(|s| !s.is_empty()) {
        explicit.to_owned()
    } else {
        browser
            .evaluate_js(READ_LIVE_PASSWORD_JS, tab_id)
            .await
            .ok()
            .and_then(|v| v.as_str().map(ToOwned::to_owned))
            .unwrap_or_default()
    };

    let (view, updated) = save_browser_password_entry(
        &state,
        body.credential_id.as_deref(),
        body.name.as_deref().unwrap_or(""),
        &host,
        &origin,
        &username,
        &password,
        body.totp_secret.as_deref(),
        body.allow_agent_autofill.unwrap_or(false),
    )?;

    Ok(Json(json!({
        "ok": true,
        "updated": updated,
        "credential": view,
    })))
}

/// `POST /api/browser/passwords/fill-generated`
pub async fn fill_generated_browser_password(
    State(state): State<AppState>,
    Extension(browser): Extension<BrowserManager>,
    Json(body): Json<FillGeneratedPasswordBody>,
) -> Result<Json<Value>, ApiError> {
    let browser = browser.for_agent(body.agent_id.as_deref());
    ensure_tab_active(&browser, body.tab_id.as_deref()).await;

    let info = browser
        .evaluate_js(DETECT_LOGIN_FIELDS_JS, body.tab_id.as_deref())
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, format!("读取页面密码框失败: {e}")))?;

    let live_url = info.get("url").and_then(Value::as_str).unwrap_or("");
    let Some(host) = extract_http_host(live_url) else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "请先打开有效的 http/https 网页后再生成并填入密码",
        ));
    };

    let rects: Vec<RectPoint> = info
        .get("password_rects")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_rect_point).collect())
        .unwrap_or_default();
    if rects.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "当前页面未检测到可填写的密码输入框（请先打开注册或修改密码页面）",
        ));
    }

    let generated = generate_strong_password(
        body.length.unwrap_or(20),
        body.include_symbols.unwrap_or(true),
    );
    for pt in &rects {
        click_clear_and_insert_text(&browser, *pt, &generated)
            .await
            .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
    }

    let saved_credential = if body.save_to_vault.unwrap_or(true) {
        let origin = extract_http_origin(live_url);
        let username = body
            .username
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                info.get("username_value")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned()
            });
        let (view, _) = save_browser_password_entry(
            &state,
            None,
            body.name.as_deref().unwrap_or(""),
            &host,
            &origin,
            &username,
            &generated,
            None,
            body.allow_agent_autofill.unwrap_or(false),
        )?;
        Some(view)
    } else {
        None
    };

    Ok(Json(json!({
        "ok": true,
        "filled_count": rects.len(),
        "host": host,
        "saved_credential": saved_credential,
    })))
}

/// `GET /api/credentials/{id}/totp`
pub async fn get_credential_totp(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let resolved = state.runtime.credentials().resolve_unscoped(&id)?;
    let Some(totp) = extract_totp_from_secrets(resolved.secrets()) else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "该凭证未配置 2FA TOTP 密钥",
        ));
    };
    Ok(Json(json!({
        "ok": true,
        "id": resolved.view.id,
        "code": totp.code,
        "remaining_secs": totp.remaining_secs,
        "period": totp.period,
    })))
}

/// `POST /api/credentials/import-csv`
pub async fn import_credentials_csv(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let bytes = axum::body::to_bytes(req.into_body(), MAX_PASSWORD_CSV_BODY_BYTES)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("读取 CSV 文件失败: {e}")))?;
    let body: ImportCsvPasswordsBody = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("解析导入请求失败: {e}")))?;

    let parsed = parse_password_csv(&body.content)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    let total_parsed = parsed.len();
    if total_parsed > MAX_PASSWORD_CSV_IMPORT_COUNT {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("单次最多导入 {MAX_PASSWORD_CSV_IMPORT_COUNT} 条密码记录（当前文件共 {total_parsed} 条）"),
        ));
    }

    let store = state.runtime.credentials();
    let (existing_views, _) = store.list_views(&CredentialFilter {
        include_disabled: true,
        ..Default::default()
    })?;
    let mut used_ids: HashSet<String> = existing_views.iter().map(|v| v.id.clone()).collect();
    let mut existing_pairs: HashSet<(String, String)> = HashSet::new();
    for view in &existing_views {
        if !is_web_fillable_credential(view) {
            continue;
        }
        let user_low = view
            .public_fields
            .get("username")
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        for host in effective_view_allowed_hosts(view) {
            existing_pairs.insert((host.to_ascii_lowercase(), user_low.clone()));
        }
    }

    let mut imported_count = 0usize;
    let mut skipped_count = 0usize;
    let require_approval = !body.allow_agent_autofill;

    for entry in parsed {
        let pair = (entry.host.clone(), entry.username.to_ascii_lowercase());
        if body.skip_duplicates && existing_pairs.contains(&pair) {
            skipped_count += 1;
            continue;
        }

        let id = make_password_credential_id(&entry.host, &entry.username, &mut used_ids);
        let origin = extract_http_origin(&entry.url);
        let mut public_fields = BTreeMap::new();
        if !entry.username.is_empty() {
            public_fields.insert("username".to_owned(), entry.username.clone());
        }
        let mut secrets = BTreeMap::new();
        secrets.insert("password".to_owned(), entry.password);
        if let Some(totp) = entry.totp_secret {
            secrets.insert("totp_secret".to_owned(), totp);
        }
        let display_name = if entry.name == entry.host && !entry.username.is_empty() {
            format!("{} ({})", entry.host, entry.username)
        } else {
            entry.name
        };

        let view = store.upsert(UpsertCredentialRequest {
            id,
            name: Some(display_name),
            kind: Some(CredentialKind::BasicAuth),
            system: Some(entry.host.clone()),
            base_url: Some(if origin.is_empty() { entry.url } else { origin }),
            allowed_hosts: Some(vec![entry.host.clone()]),
            tags: Some(vec!["browser-password".to_owned(), "imported".to_owned()]),
            description: if entry.note.is_empty() {
                None
            } else {
                Some(entry.note)
            },
            scope: Some(CredentialScope::Global),
            public_fields: Some(public_fields),
            secrets: Some(secrets),
            merge_secrets: false,
            require_approval: Some(require_approval),
            enabled: Some(true),
            created_by: Some("user".to_owned()),
            ..Default::default()
        })?;
        let _ = store.record_usage(
            &view.id,
            "user",
            "web",
            "import_csv",
            &entry.host,
            true,
            &format!(
                "imported via CSV ({})",
                body.filename.as_deref().unwrap_or("passwords.csv")
            ),
            false,
        );
        existing_pairs.insert(pair);
        imported_count += 1;
    }

    Ok(Json(json!({
        "ok": true,
        "imported_count": imported_count,
        "skipped_count": skipped_count,
        "total_parsed": total_parsed,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::CredentialStore;

    #[test]
    fn totp_matches_rfc6238_and_rfc4226_vectors_and_parses_otpauth_uri() {
        // RFC 4226 Appendix D / RFC 6238 SHA-1 secret = "12345678901234567890"
        let cfg1 =
            parse_totp_secret("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ").expect("base32 sha1");
        assert_eq!(generate_totp_at(&cfg1, 59).code, "287082");

        let uri_sha256 = "otpauth://totp/GitHub:maxen?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQGEZA====&issuer=GitHub&algorithm=SHA256&digits=8&period=30";
        let cfg256 = parse_totp_secret(uri_sha256).expect("otpauth sha256");
        assert_eq!(cfg256.digits, 8);
        assert_eq!(cfg256.period, 30);
        assert_eq!(cfg256.algo, TotpAlgo::Sha256);
        // Secret above is 32 bytes "12345678901234567890123456789012"; RFC 6238 T=59 -> 46119246
        let totp256 = generate_totp_at(&cfg256, 59);
        assert_eq!(totp256.code, "46119246");
        assert_eq!(totp256.remaining_secs, 1);

        assert!(parse_totp_secret("!!!invalid!!!").is_err());
    }

    #[test]
    fn parse_password_csv_handles_chrome_bitwarden_quotes_and_dedup() {
        let chrome_csv = "\u{feff}name,url,username,password,note\n\
GitHub,https://github.com/login,alice,\"p@ss\"\",word\",main\n\
GitHub Dup,https://github.com/settings,ALICE,other,\n\
DeepSeek,https://chat.deepseek.com/,maxen@example.com,SecRet#1,\"line1\nline2\"\n\
Bookmarklet,javascript:alert(1),bad,123,\n";

        let parsed = parse_password_csv(chrome_csv).expect("parse chrome csv");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].host, "github.com");
        assert_eq!(parsed[0].username, "alice");
        assert_eq!(parsed[0].password, "p@ss\",word");
        assert_eq!(parsed[1].host, "chat.deepseek.com");
        assert_eq!(parsed[1].note, "line1\nline2");

        let bitwarden_csv = "folder,favorite,type,name,notes,fields,reprompt,login_uri,login_username,login_password,login_totp\n\
Work,,login,Cloudflare,cf,,0,https://dash.cloudflare.com/,ops@co.com,CfPass!99,JBSWY3DPEHPK3PXP\n";
        let bw = parse_password_csv(bitwarden_csv).expect("parse bitwarden csv");
        assert_eq!(bw.len(), 1);
        assert_eq!(bw[0].host, "dash.cloudflare.com");
        assert_eq!(bw[0].totp_secret.as_deref(), Some("JBSWY3DPEHPK3PXP"));
    }

    #[test]
    fn generate_strong_password_respects_length_and_character_classes() {
        let p1 = generate_strong_password(24, true);
        assert_eq!(p1.len(), 24);
        assert!(p1.chars().any(|c| c.is_ascii_uppercase()));
        assert!(p1.chars().any(|c| c.is_ascii_lowercase()));
        assert!(p1.chars().any(|c| c.is_ascii_digit()));
        assert!(p1.chars().any(|c| "!@#$%^&*-_=+?".contains(c)));

        let p2 = generate_strong_password(6, false);
        assert_eq!(p2.len(), 12);
        assert!(p2.chars().all(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn match_credentials_for_host_enforces_allowlist_and_blocks_phishing() {
        let store = CredentialStore::open_in_memory().expect("in-memory creds");

        // Exact host BasicAuth
        store
            .upsert(UpsertCredentialRequest {
                id: "gh-user".into(),
                name: Some("GitHub 主号".into()),
                kind: Some(CredentialKind::BasicAuth),
                system: Some("github.com".into()),
                base_url: Some("https://github.com".into()),
                allowed_hosts: Some(vec!["github.com".into()]),
                public_fields: Some(BTreeMap::from([("username".into(), "maxen".into())])),
                secrets: Some(BTreeMap::from([("password".into(), "secret123".into())])),
                ..Default::default()
            })
            .unwrap();

        // Wildcard subdomain allowed host
        store
            .upsert(UpsertCredentialRequest {
                id: "corp-sso".into(),
                name: Some("公司内网 SSO".into()),
                kind: Some(CredentialKind::BasicAuth),
                allowed_hosts: Some(vec!["*.corp.local".into()]),
                secrets: Some(BTreeMap::from([("password".into(), "sso-pass".into())])),
                ..Default::default()
            })
            .unwrap();

        // Unbound API key with empty hosts must NEVER match websites
        store
            .upsert(UpsertCredentialRequest {
                id: "openai-key".into(),
                name: Some("OpenAI API Key".into()),
                kind: Some(CredentialKind::ApiKey),
                secrets: Some(BTreeMap::from([("api_key".into(), "sk-123".into())])),
                ..Default::default()
            })
            .unwrap();

        let (views, _) = store
            .list_views(&CredentialFilter {
                include_disabled: false,
                ..Default::default()
            })
            .unwrap();

        let gh = match_credentials_for_host(&views, "github.com");
        assert_eq!(gh.len(), 1);
        assert_eq!(gh[0].id, "gh-user");

        // Phishing lookalike domain must NOT match!
        assert!(match_credentials_for_host(&views, "github.com.evil.site").is_empty());
        assert!(match_credentials_for_host(&views, "evil-github.com").is_empty());

        // Subdomain wildcard matches target
        let sso = match_credentials_for_host(&views, "gitlab.corp.local");
        assert_eq!(sso.len(), 1);
        assert_eq!(sso[0].id, "corp-sso");
    }
}
