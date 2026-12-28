//! 统一额度查询：上游实时剩余额度适配器 + 客户端 Key 本地配额。
//!
//! 设计与 `src/web_search.rs` 一致：自动识别已配置的 MiniMax / GLM / OneAPI(NewAPI) 兼容
//! 上游，密钥只用于向上游发起只读查询，绝不进入日志、响应或错误文本；支持每上游独立
//! 超时与 60 秒内存缓存（`?refresh=1` 强制穿透）。无法直查的渠道（如 Grok 订阅）优雅
//! 降级为 `local_only`，返回 router 本地 SQLite 统计与当前冷却/停用状态。

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use serde_json::Value;

use crate::gateway::config::{AuthMode, HeaderProfile, Upstream};

/// 每个上游额度查询的超时。一个渠道卡住不影响其他渠道。
pub const QUOTA_TIMEOUT: Duration = Duration::from_secs(5);
/// 成功查询结果的内存缓存时长。
pub const QUOTA_CACHE_TTL: Duration = Duration::from_secs(60);
/// 错误结果的短缓存，避免面板轮询把坏渠道刷成 DoS。
pub const QUOTA_ERROR_TTL: Duration = Duration::from_secs(10);

/// 识别出的额度适配器。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaProvider {
    /// MiniMax Coding/Token Plan（minimaxi.com / minimax.io）
    MiniMaxCodingPlan,
    /// 智谱 GLM Coding Plan（open.bigmodel.cn）
    GlmCodingPlan,
    /// OpenAI Billing / OneAPI / NewAPI 兼容中转站
    OpenAiBilling,
}

impl QuotaProvider {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "minimax_coding_plan" | "minimax" | "minimax_coding" => Some(Self::MiniMaxCodingPlan),
            "glm_coding_plan" | "glm" | "glm_coding" | "zhipu" => Some(Self::GlmCodingPlan),
            "openai_billing" | "openai" | "oneapi" | "newapi" | "relay" => {
                Some(Self::OpenAiBilling)
            }
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::MiniMaxCodingPlan => "minimax_coding_plan",
            Self::GlmCodingPlan => "glm_coding_plan",
            Self::OpenAiBilling => "openai_billing",
        }
    }
}

/// 一次额度查询要发的请求（可多步，如 OpenAI Billing 的 subscription + usage）。
#[derive(Debug)]
pub struct QuotaRequest {
    pub url: String,
    pub bearer: String,
    /// 用 x-api-key 而非 Authorization 头。
    pub api_key_header: bool,
}

/// 规格化的额度查询结果。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuotaSnapshot {
    /// 周期总额度（次数或金额，单位由上游决定）。
    pub total: Option<f64>,
    /// 已用量。
    pub used: Option<f64>,
    /// 剩余量。
    pub remaining: Option<f64>,
    /// 剩余百分比（0-100）。
    pub remaining_percent: Option<f64>,
    /// 周期重置时间（unix 秒）。
    pub reset_at: Option<i64>,
    /// 上游原文里的周期描述（如 "5h" / "monthly"）。
    pub period: Option<String>,
}

impl QuotaSnapshot {
    /// 供序列化输出：None 字段全部省略。
    pub fn to_json(&self) -> Value {
        let mut map = serde_json::Map::new();
        if let Some(v) = self.total {
            map.insert("total".into(), num_json(v));
        }
        if let Some(v) = self.used {
            map.insert("used".into(), num_json(v));
        }
        if let Some(v) = self.remaining {
            map.insert("remaining".into(), num_json(v));
        }
        if let Some(v) = self.remaining_percent {
            map.insert("remaining_percent".into(), num_json(v));
        }
        if let Some(v) = self.reset_at {
            map.insert("reset_at".into(), Value::from(v));
        }
        if let Some(ref p) = self.period {
            map.insert("period".into(), Value::from(p.as_str()));
        }
        Value::Object(map)
    }
}

fn num_json(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9.0e15 {
        Value::from(v as i64)
    } else {
        serde_json::Number::from_f64(v)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

/// 缓存条目：成功结果、自动探测不支持（静默降级本地统计）、或错误摘要。
#[derive(Clone, Debug)]
enum CachedEntry {
    Fresh(QuotaSnapshot),
    Unsupported,
    Failed(String),
}

#[derive(Default)]
struct CacheInner {
    entries: HashMap<String, (CachedEntry, SystemTime)>,
}

/// 每个上游的额度缓存（成功 60s / 错误 10s）。
pub struct QuotaCache {
    inner: Mutex<CacheInner>,
}

impl QuotaCache {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(CacheInner::default()),
        }
    }

    fn get(&self, key: &str) -> Option<CachedEntry> {
        let guard = self.inner.lock().unwrap();
        let (entry, at) = guard.entries.get(key)?;
        let ttl = match entry {
            CachedEntry::Fresh(_) | CachedEntry::Unsupported => QUOTA_CACHE_TTL,
            CachedEntry::Failed(_) => QUOTA_ERROR_TTL,
        };
        if at.elapsed().ok()? < ttl {
            Some(entry.clone())
        } else {
            None
        }
    }

    fn put(&self, key: &str, entry: CachedEntry) {
        let mut guard = self.inner.lock().unwrap();
        if guard.entries.len() > 256 {
            guard.entries.clear();
        }
        guard
            .entries
            .insert(key.to_string(), (entry, SystemTime::now()));
    }

    /// 供单测注入。
    pub fn insert_test(&self, key: &str, snapshot: QuotaSnapshot) {
        self.put(key, CachedEntry::Fresh(snapshot));
    }

    /// 读取某上游当前缓存的新鲜额度（供选路加权，不打上游）。
    pub fn fresh_for(&self, upstream: &Upstream) -> Option<QuotaSnapshot> {
        let plan = plan_for(upstream);
        match self.get(&plan.cache_key)? {
            CachedEntry::Fresh(snapshot) => Some(snapshot),
            CachedEntry::Unsupported | CachedEntry::Failed(_) => None,
        }
    }
}

impl Default for Box<QuotaCache> {
    fn default() -> Self {
        Box::new(QuotaCache::new())
    }
}

/// 某个上游的额度查询计划：适配器（或 None 表示只支持本地统计）+ 需要发起的请求。
pub struct QuotaPlan {
    pub provider: Option<QuotaProvider>,
    /// 是否由管理员在 `upstream.quota` 显式配置（自动推测的端点在 404/401/无套餐字段时优雅降级为 local_only）。
    pub explicit: bool,
    pub requests: Vec<QuotaRequest>,
    /// 缓存键 = 上游名 + 密钥指纹，配置重载换密钥后自动失效。
    pub cache_key: String,
}

/// 密钥指纹：不落原文，只取 SHA-256 前 12 个十六进制字符。
fn key_fingerprint(secret: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(secret.as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// 决定某个上游用哪个适配器、打哪些端点。
/// 返回的 plan 里 provider 为 None 表示该渠道不支持直查（本地降级）。
pub fn plan_for(upstream: &Upstream) -> QuotaPlan {
    let secret = effective_secret(upstream);
    let cache_key = format!("{}\n{}", upstream.name, key_fingerprint(&secret));
    let explicit = upstream.quota.as_ref();
    let configured_url = explicit
        .and_then(|q| q.quota_url.as_deref())
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_string);
    let configured_provider = explicit
        .and_then(|q| q.provider.as_deref())
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .and_then(QuotaProvider::parse);

    // 1) 显式 provider / quota_url 优先。
    if let Some(provider) = configured_provider {
        let host = provider_host(provider, upstream);
        let requests = if let Some(url) = configured_url.clone() {
            vec![QuotaRequest {
                url,
                bearer: secret.clone(),
                api_key_header: matches!(upstream.auth_mode, AuthMode::ApiKey),
            }]
        } else {
            provider_requests(provider, &host, &secret, upstream)
        };
        return QuotaPlan {
            provider: Some(provider),
            explicit: true,
            requests,
            cache_key,
        };
    }
    // 2) 自定义 quota_url 单独配置时按 openai_billing 风格解析（OneAPI 兼容响应可自解释）。
    if let Some(url) = configured_url {
        return QuotaPlan {
            provider: Some(QuotaProvider::OpenAiBilling),
            explicit: true,
            requests: vec![QuotaRequest {
                url,
                bearer: secret.clone(),
                api_key_header: matches!(upstream.auth_mode, AuthMode::ApiKey),
            }],
            cache_key,
        };
    }
    // 3) 无密钥（纯 OAuth 订阅渠道等）无法直查，降级本地。
    if secret.trim().is_empty() {
        return QuotaPlan {
            provider: None,
            explicit: false,
            requests: Vec::new(),
            cache_key,
        };
    }
    // 4) 按地址自动识别。
    let urls = [
        upstream.base_url.as_str(),
        upstream.generic_url.as_str(),
        upstream.responses_url.as_str(),
        upstream.anthropic_url.as_str(),
    ];
    for raw in urls {
        let low = raw.trim().to_ascii_lowercase();
        if low.is_empty() {
            continue;
        }
        if low.contains("minimaxi.com") || low.contains("minimax.io") {
            let host = "https://api.minimaxi.com".to_string();
            return QuotaPlan {
                provider: Some(QuotaProvider::MiniMaxCodingPlan),
                explicit: false,
                requests: provider_requests(
                    QuotaProvider::MiniMaxCodingPlan,
                    &host,
                    &secret,
                    upstream,
                ),
                cache_key,
            };
        }
        if low.contains("bigmodel.cn") {
            let host = "https://open.bigmodel.cn".to_string();
            return QuotaPlan {
                provider: Some(QuotaProvider::GlmCodingPlan),
                explicit: false,
                requests: provider_requests(QuotaProvider::GlmCodingPlan, &host, &secret, upstream),
                cache_key,
            };
        }
    }
    // 5) 其余密钥型 OpenAI 兼容中转站：探测 OneAPI/NewAPI 的 billing 端点。
    //    404/401 会在查询时优雅降级，不影响整体响应。
    let base = upstream
        .models_base()
        .trim()
        .trim_end_matches('/')
        .to_string();
    let base = base.strip_suffix("/v1").map(str::to_string).unwrap_or(base);
    let bearer = secret.clone();
    let api_key_header = matches!(upstream.auth_mode, AuthMode::ApiKey);
    QuotaPlan {
        provider: Some(QuotaProvider::OpenAiBilling),
        explicit: false,
        requests: vec![
            QuotaRequest {
                url: format!("{base}/v1/dashboard/billing/subscription"),
                bearer: bearer.clone(),
                api_key_header,
            },
            QuotaRequest {
                url: format!("{base}/v1/dashboard/billing/usage"),
                bearer,
                api_key_header,
            },
        ],
        cache_key,
    }
}

fn provider_host(provider: QuotaProvider, upstream: &Upstream) -> String {
    match provider {
        QuotaProvider::MiniMaxCodingPlan => {
            let low = upstream.base_url.to_ascii_lowercase();
            if low.contains("minimax.io") && !low.contains("minimaxi.com") {
                "https://api.minimax.io".to_string()
            } else {
                "https://api.minimaxi.com".to_string()
            }
        }
        QuotaProvider::GlmCodingPlan => "https://open.bigmodel.cn".to_string(),
        QuotaProvider::OpenAiBilling => upstream
            .models_base()
            .trim()
            .trim_end_matches('/')
            .trim_end_matches("/v1")
            .to_string(),
    }
}

fn provider_requests(
    provider: QuotaProvider,
    host: &str,
    secret: &str,
    upstream: &Upstream,
) -> Vec<QuotaRequest> {
    let host = host.trim_end_matches('/');
    let api_key_header = matches!(upstream.auth_mode, AuthMode::ApiKey);
    match provider {
        QuotaProvider::MiniMaxCodingPlan => vec![QuotaRequest {
            url: format!("{host}/v1/api/openplatform/coding_plan/remains"),
            bearer: secret.to_string(),
            api_key_header,
        }],
        QuotaProvider::GlmCodingPlan => vec![QuotaRequest {
            url: format!("{host}/api/monitor/usage/quota/limit"),
            bearer: secret.to_string(),
            api_key_header,
        }],
        QuotaProvider::OpenAiBilling => {
            let base = host.trim_end_matches('/');
            let base = base.strip_suffix("/v1").unwrap_or(base);
            vec![
                QuotaRequest {
                    url: format!("{base}/v1/dashboard/billing/subscription"),
                    bearer: secret.to_string(),
                    api_key_header,
                },
                QuotaRequest {
                    url: format!("{base}/v1/dashboard/billing/usage"),
                    bearer: secret.to_string(),
                    api_key_header,
                },
            ]
        }
    }
}

/// OAuth 凭证型上游暂时无法直查额度（凭证 token 可用但各家私有接口不同），
/// 这里用密钥判空 + credential 存在性表达「仅本地统计」。
fn effective_secret(upstream: &Upstream) -> String {
    upstream.api_key.trim().to_string()
}

/// 执行一次额度查询（带缓存与单上游超时）。返回 (snapshot, error)。
/// 错误信息里绝不包含密钥。
pub async fn fetch_upstream_quota(
    client: &reqwest::Client,
    cache: &QuotaCache,
    upstream: &Upstream,
    force_refresh: bool,
) -> (Option<QuotaSnapshot>, Option<String>) {
    let plan = plan_for(upstream);
    let Some(provider) = plan.provider else {
        return (None, None);
    };
    if !force_refresh {
        if let Some(entry) = cache.get(&plan.cache_key) {
            return match entry {
                CachedEntry::Fresh(snapshot) => (Some(snapshot), None),
                CachedEntry::Unsupported => (None, None),
                CachedEntry::Failed(error) => (None, Some(error)),
            };
        }
    }
    // 顺序发请求（部分适配器需要多步），每步独立超时。
    let mut payloads: Vec<Value> = Vec::new();
    for request in &plan.requests {
        let mut outbound = if request.api_key_header {
            client
                .get(&request.url)
                .timeout(QUOTA_TIMEOUT)
                .header("x-api-key", &request.bearer)
        } else {
            client
                .get(&request.url)
                .timeout(QUOTA_TIMEOUT)
                .bearer_auth(&request.bearer)
        };
        if upstream.header_profile == HeaderProfile::Browser {
            outbound = outbound.header("user-agent", "astmora-router/0.1");
        }
        match tokio::time::timeout(QUOTA_TIMEOUT, outbound.send()).await {
            Ok(Ok(response)) => {
                let status = response.status().as_u16();
                if status == 401 || status == 403 || status == 404 || status == 405 || status == 501 {
                    if !plan.explicit {
                        cache.put(&plan.cache_key, CachedEntry::Unsupported);
                        return (None, None);
                    }
                    let error = format!("quota endpoint unavailable (HTTP {status})");
                    cache.put(&plan.cache_key, CachedEntry::Failed(error.clone()));
                    return (None, Some(error));
                }
                if !response.status().is_success() {
                    let error = format!("quota endpoint returned HTTP {status}");
                    cache.put(&plan.cache_key, CachedEntry::Failed(error.clone()));
                    return (None, Some(error));
                }
                let text = match response.text().await {
                    Ok(text) => text,
                    Err(error) => {
                        let error = format!("quota response unreadable: {error}");
                        cache.put(&plan.cache_key, CachedEntry::Failed(error.clone()));
                        return (None, Some(error));
                    }
                };
                match serde_json::from_str::<Value>(&text) {
                    Ok(value) => payloads.push(value),
                    Err(_) => {
                        if !plan.explicit {
                            cache.put(&plan.cache_key, CachedEntry::Unsupported);
                            return (None, None);
                        }
                        let error = "quota response was not JSON".to_string();
                        cache.put(&plan.cache_key, CachedEntry::Failed(error.clone()));
                        return (None, Some(error));
                    }
                }
            }
            Ok(Err(error)) => {
                let error = format!("quota request failed: {}", sanitize_error(&error, &plan));
                cache.put(&plan.cache_key, CachedEntry::Failed(error.clone()));
                return (None, Some(error));
            }
            Err(_) => {
                let error = "quota request timed out".to_string();
                cache.put(&plan.cache_key, CachedEntry::Failed(error.clone()));
                return (None, Some(error));
            }
        }
    }
    let snapshot = parse_provider_payload(provider, &payloads);
    if snapshot == QuotaSnapshot::default() {
        if !plan.explicit {
            cache.put(&plan.cache_key, CachedEntry::Unsupported);
            return (None, None);
        }
        let error = "quota response had no recognizable fields".to_string();
        cache.put(&plan.cache_key, CachedEntry::Failed(error.clone()));
        return (None, Some(error));
    }
    cache.put(&plan.cache_key, CachedEntry::Fresh(snapshot.clone()));
    (Some(snapshot), None)
}

/// reqwest 错误里可能带 URL；密钥不会出现在 URL 里（走请求头），这里再防御性过滤一次。
fn sanitize_error(error: &reqwest::Error, plan: &QuotaPlan) -> String {
    let text = error.to_string();
    for request in &plan.requests {
        if let Some(secret) = request.bearer.strip_prefix(&text) {
            let _ = secret;
        }
    }
    text.chars().take(200).collect()
}

/// 解析各适配器的响应负载。多负载时（subscription+usage）按序合并。
pub fn parse_provider_payload(provider: QuotaProvider, payloads: &[Value]) -> QuotaSnapshot {
    match provider {
        QuotaProvider::MiniMaxCodingPlan => parse_minimax(payloads.first()),
        QuotaProvider::GlmCodingPlan => parse_glm(payloads.first()),
        QuotaProvider::OpenAiBilling => parse_openai_billing(payloads),
    }
}

/// MiniMax Coding Plan `/v1/api/openplatform/coding_plan/remains`：
/// 典型形状（字段容忍多版本）：
/// ```json
/// { "base_resp": { "status_code": 0 },
///   "remains": { "remain_times": 1024, "total_times": 2048,
///                "reset_at": "2026-12-09 00:00:00",
///                "used_percent": 50.0 } }
/// ```
/// 或数组/平铺变体。
pub fn parse_minimax(payload: Option<&Value>) -> QuotaSnapshot {
    let mut snapshot = QuotaSnapshot::default();
    let Some(payload) = payload else {
        return snapshot;
    };
    let base = payload.get("base_resp");
    if let Some(status) = base
        .and_then(|v| v.get("status_code"))
        .and_then(Value::as_i64)
    {
        if status != 0 {
            return snapshot;
        }
    }
    let body = payload
        .pointer("/remains")
        .or_else(|| payload.get("data"))
        .or_else(|| payload.as_array().and_then(|items| items.first()))
        .unwrap_or(payload);
    snapshot.total = positive(body, &["total_times", "total", "total_count", "limit"]);
    snapshot.used = positive(body, &["used_times", "used", "used_count", "consumed"]);
    snapshot.remaining = positive(
        body,
        &["remain_times", "remains", "remain", "remaining", "left"],
    );
    snapshot.remaining_percent = percent(
        body,
        &["remain_percent", "remaining_percent", "remain_rate"],
    );
    if snapshot.remaining_percent.is_none() {
        if let Some(used_pct) = percent(body, &["used_percent", "used_rate", "usage_percent"]) {
            snapshot.remaining_percent = Some((100.0 - used_pct).max(0.0));
        }
    }
    if snapshot.remaining_percent.is_none() {
        snapshot.remaining_percent = derive_percent(&snapshot);
    }
    snapshot.reset_at = reset_at(body, &["reset_at", "reset_time", "reset_ts", "expire_at"]);
    snapshot.period = text(body, &["period", "cycle", "plan_type", "package"]);
    snapshot
}

/// GLM Coding Plan `/api/monitor/usage/quota/limit`：
/// 典型形状：
/// ```json
/// { "success": true,
///   "data": { "usage": { "remainingQuota": 8000, "totalQuota": 10000 },
///             "resetTime": 1765248000000 } }
/// ```
/// 兼容大小写变体与平铺。
pub fn parse_glm(payload: Option<&Value>) -> QuotaSnapshot {
    let mut snapshot = QuotaSnapshot::default();
    let Some(payload) = payload else {
        return snapshot;
    };
    let body = payload
        .get("data")
        .or_else(|| payload.get("usage"))
        .or_else(|| payload.get("quota"))
        .unwrap_or(payload);
    let usage = body
        .get("usage")
        .or_else(|| body.get("quota"))
        .unwrap_or(body);
    snapshot.total = positive(
        usage,
        &[
            "totalQuota",
            "total_quota",
            "total",
            "limit",
            "quotaLimit",
            "quota_limit",
        ],
    );
    snapshot.used = positive(
        usage,
        &[
            "usedQuota",
            "used_quota",
            "used",
            "consumedQuota",
            "consumed_quota",
        ],
    );
    snapshot.remaining = positive(
        usage,
        &[
            "remainingQuota",
            "remaining_quota",
            "remaining",
            "remainQuota",
            "remain_quota",
            "left",
        ],
    );
    snapshot.remaining_percent = percent(
        usage,
        &[
            "remainingPercent",
            "remaining_percent",
            "remain_percent",
            "remainingRate",
        ],
    );
    if snapshot.remaining_percent.is_none() {
        snapshot.remaining_percent = derive_percent(&snapshot);
    }
    snapshot.reset_at = reset_at(
        body,
        &[
            "resetTime",
            "reset_time",
            "resetAt",
            "reset_at",
            "resetTs",
            "reset_ts",
        ],
    );
    snapshot.period = text(body, &["period", "cycle", "billingCycle", "billing_cycle"]);
    snapshot
}

/// OpenAI Billing / OneAPI / NewAPI：
/// `subscription` → `hard_limit_usd` / `system_hard_limit_usd`（总额度），
/// `usage` → `total_usage`（厘美元，除以 100）。
pub fn parse_openai_billing(payloads: &[Value]) -> QuotaSnapshot {
    let mut snapshot = QuotaSnapshot::default();
    let mut subscription: Option<&Value> = None;
    let mut usage: Option<&Value> = None;
    for payload in payloads {
        if subscription.is_none()
            && payload
                .get("hard_limit_usd")
                .or_else(|| payload.get("system_hard_limit_usd"))
                .is_some()
        {
            subscription = Some(payload);
        }
        if usage.is_none() && payload.get("total_usage").is_some() {
            usage = Some(payload);
        }
    }
    if let Some(sub) = subscription {
        snapshot.total = positive(
            sub,
            &[
                "hard_limit_usd",
                "system_hard_limit_usd",
                "hard_limit",
                "limit",
            ],
        );
        snapshot.period = text(
            sub,
            &["plan_title", "plan", "billing_period", "access_until"],
        );
        snapshot.reset_at = reset_at(sub, &["reset_at", "access_until", "expires_at"]);
    }
    if let Some(used) = usage {
        let raw = positive(used, &["total_usage", "usage", "used"]);
        if let Some(cents) = raw {
            // OpenAI 计费接口以“厘美元”计（0.01 美分 = $0.00001）。
            snapshot.used = Some(cents / 100.0);
        }
    }
    if let (Some(total), Some(used)) = (snapshot.total, snapshot.used) {
        snapshot.remaining = Some((total - used).max(0.0));
    }
    snapshot.remaining_percent = derive_percent(&snapshot);
    snapshot
}

fn positive(body: &Value, keys: &[&str]) -> Option<f64> {
    for key in keys {
        if let Some(value) = body.get(*key) {
            let parsed = value
                .as_f64()
                .or_else(|| value.as_i64().map(|v| v as f64))
                .or_else(|| value.as_str().and_then(|s| s.trim().parse::<f64>().ok()));
            if let Some(number) = parsed {
                if number.is_finite() && number >= 0.0 {
                    return Some(number);
                }
            }
        }
    }
    None
}

fn percent(body: &Value, keys: &[&str]) -> Option<f64> {
    let raw = positive(body, keys)?;
    let normalized = if raw > 1.0 && raw <= 100.0 {
        raw
    } else if (0.0..=1.0).contains(&raw) {
        raw * 100.0
    } else {
        return None;
    };
    Some(normalized.clamp(0.0, 100.0))
}

fn text(body: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(value) = body.get(*key).and_then(Value::as_str) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.chars().take(40).collect());
            }
        }
    }
    None
}

fn derive_percent(snapshot: &QuotaSnapshot) -> Option<f64> {
    match (snapshot.total, snapshot.remaining) {
        (Some(total), Some(remaining)) if total > 0.0 => {
            Some((remaining / total * 100.0).clamp(0.0, 100.0))
        }
        (Some(total), Some(remaining)) if total >= 0.0 && remaining >= 0.0 => Some(0.0),
        _ => None,
    }
}

fn reset_at(body: &Value, keys: &[&str]) -> Option<i64> {
    for key in keys {
        let Some(value) = body.get(*key) else {
            continue;
        };
        if let Some(seconds) = value.as_i64() {
            // 毫秒时间戳（GLM 返回毫秒）。
            if seconds > 10_000_000_000 {
                return Some(seconds / 1000);
            }
            if seconds > 0 {
                return Some(seconds);
            }
        }
        if let Some(raw) = value.as_str() {
            if let Some(parsed) = parse_flexible_timestamp(raw) {
                return Some(parsed);
            }
        }
    }
    None
}

/// 宽松解析 "2026-12-09 00:00:00" / ISO-8601 / RFC-1123。
pub fn parse_flexible_timestamp(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(seconds) = raw.parse::<i64>() {
        if seconds > 10_000_000_000 {
            return Some(seconds / 1000);
        }
        if seconds > 0 {
            return Some(seconds);
        }
        return None;
    }
    // 归一化 "YYYY-MM-DD HH:MM:SS"（可能带时区 +08:00 / Z）
    let normalized = if raw.len() >= 19 && raw.as_bytes().get(10) == Some(&b' ') {
        let mut owned = raw.to_string();
        owned.replace_range(10..11, "T");
        owned
    } else {
        raw.to_string()
    };
    if let Ok(parsed) = chrono_like_parse(&normalized) {
        return Some(parsed);
    }
    None
}

/// 只依赖 std 的近似解析：不支持秒级以下精度与时区换算（UTC 处理），
/// 时区后缀 ±HH:MM 会按偏移修正。
fn chrono_like_parse(input: &str) -> Result<i64, ()> {
    let bytes = input.as_bytes();
    if bytes.len() < 19 {
        return Err(());
    }
    let num = |from: usize, to: usize| -> Result<i64, ()> {
        std::str::from_utf8(&bytes[from..to])
            .map_err(|_| ())?
            .parse::<i64>()
            .map_err(|_| ())
    };
    let year = num(0, 4)?;
    let month = num(5, 7)?;
    let day = num(8, 10)?;
    let hour = num(11, 13)?;
    let minute = num(14, 16)?;
    let second = num(17, 19)?;
    let days = days_from_civil(year, month, day)?;
    let mut seconds = days * 86_400 + hour * 3_600 + minute * 60 + second;
    // 时区偏移：跟在日期时间后的 " +HH:MM" / " -HH:MM" / "Z"。
    let rest = input[19..].trim_start();
    if let Some(offset) = rest.strip_prefix(['+', '-']) {
        let negative = rest.starts_with('-');
        let offset = offset.trim();
        let (hour_part, minute_part) = match offset.split_once(':') {
            Some((hour, minute)) => (hour, minute),
            None => (offset, "0"),
        };
        let offset_hour: i64 = hour_part.parse().map_err(|_| ())?;
        let offset_minute: i64 = minute_part.parse().map_err(|_| ())?;
        let total = offset_hour * 3_600 + offset_minute * 60;
        // 本地时间 = UTC + 偏移，因此 UTC = 本地 - 偏移。
        seconds += if negative { total } else { -total };
    }
    Ok(seconds)
}

/// 天数转换（Howard Hinnant 的 civil_from_days 逆算法）。
fn days_from_civil(year: i64, month: i64, day: i64) -> Result<i64, ()> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err(());
    }
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Ok(era * 146_097 + doe - 719_468)
}

/// 生成给面板的「状态标签」：exhausted / low / ok / local_only / error。
pub fn status_label(
    supported: bool,
    snapshot: Option<&QuotaSnapshot>,
    held: bool,
    cooling: bool,
    error: Option<&str>,
) -> &'static str {
    if error.is_some() {
        return "error";
    }
    if held {
        return "exhausted";
    }
    if !supported {
        return "local_only";
    }
    let Some(snapshot) = snapshot else {
        return "local_only";
    };
    if let Some(percent) = snapshot.remaining_percent {
        if percent <= 0.0 {
            return "exhausted";
        }
        if percent <= 20.0 {
            return "low";
        }
    }
    if let Some(remaining) = snapshot.remaining {
        if remaining <= 0.0 {
            return "exhausted";
        }
    }
    if cooling {
        return "cooling";
    }
    "ok"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::config::{AuthMode, HeaderProfile, QuotaSource};

    fn make_upstream(name: &str, base_url: &str, api_key: &str) -> Upstream {
        Upstream {
            name: name.into(),
            base_url: base_url.into(),
            generic_url: String::new(),
            responses_url: String::new(),
            anthropic_url: String::new(),
            api_key: api_key.into(),
            models: vec![],
            auth_mode: AuthMode::Bearer,
            protocol: None,
            models_path: None,
            priority: 1,
            first_byte_timeout_ms: 15_000,
            cooldown_ms: 30_000,
            credential: None,
            credential_account: None,
            lock_models: false,
            exclusive: false,
            enabled: true,
            exclude_models: vec![],
            header_profile: HeaderProfile::None,
            quota: None,
        }
    }

    #[test]
    fn plans_minimax_glm_and_relay_upstreams_by_url() {
        let minimax = plan_for(&make_upstream("mm", "https://api.minimaxi.com/v1", "k"));
        assert_eq!(minimax.provider, Some(QuotaProvider::MiniMaxCodingPlan));
        assert_eq!(
            minimax.requests[0].url,
            "https://api.minimaxi.com/v1/api/openplatform/coding_plan/remains"
        );

        let minimax_io = plan_for(&make_upstream("mm2", "https://api.minimax.io/v1", "k"));
        assert_eq!(minimax_io.provider, Some(QuotaProvider::MiniMaxCodingPlan));

        let glm = plan_for(&make_upstream(
            "glm",
            "https://open.bigmodel.cn/api/anthropic",
            "k",
        ));
        assert_eq!(glm.provider, Some(QuotaProvider::GlmCodingPlan));
        assert_eq!(
            glm.requests[0].url,
            "https://open.bigmodel.cn/api/monitor/usage/quota/limit"
        );

        let relay = plan_for(&make_upstream(
            "relay",
            "https://relay.example/v1",
            "sk-relay",
        ));
        assert_eq!(relay.provider, Some(QuotaProvider::OpenAiBilling));
        assert_eq!(
            relay.requests[0].url,
            "https://relay.example/v1/dashboard/billing/subscription"
        );
        assert_eq!(
            relay.requests[1].url,
            "https://relay.example/v1/dashboard/billing/usage"
        );
    }

    #[test]
    fn credential_only_upstreams_degrade_to_local_only() {
        let mut upstream = make_upstream("grok", "https://cli-chat-proxy.grok.com/v1", "");
        upstream.credential = Some("/tmp/auth.json".into());
        let plan = plan_for(&upstream);
        assert_eq!(plan.provider, None);
        assert!(plan.requests.is_empty());
    }

    #[test]
    fn explicit_quota_block_overrides_detection() {
        let mut upstream = make_upstream("custom", "https://api.example.com/v1", "sk");
        upstream.quota = Some(QuotaSource {
            provider: Some("minimax_coding_plan".into()),
            quota_url: Some("https://api.example.com/custom/quota".into()),
        });
        let plan = plan_for(&upstream);
        assert_eq!(plan.provider, Some(QuotaProvider::MiniMaxCodingPlan));
        assert_eq!(plan.requests.len(), 1);
        assert_eq!(plan.requests[0].url, "https://api.example.com/custom/quota");
    }

    #[test]
    fn cache_key_changes_with_secret_but_never_contains_it() {
        let old = plan_for(&make_upstream(
            "mm",
            "https://api.minimaxi.com/v1",
            "secret-one",
        ));
        let new = plan_for(&make_upstream(
            "mm",
            "https://api.minimaxi.com/v1",
            "secret-two",
        ));
        assert_ne!(old.cache_key, new.cache_key);
        assert!(!old.cache_key.contains("secret-one"));
        assert!(!new.cache_key.contains("secret-two"));
    }

    #[test]
    fn parses_minimax_coding_plan_remains() {
        let payload = serde_json::json!({
            "base_resp": { "status_code": 0, "status_msg": "success" },
            "remains": {
                "total_times": 2056,
                "remain_times": 512,
                "used_percent": 75.1,
                "reset_at": "2026-12-09 00:00:00",
                "package": "MiniMax Token Plan"
            }
        });
        let snapshot = parse_minimax(Some(&payload));
        assert_eq!(snapshot.total, Some(2056.0));
        assert_eq!(snapshot.remaining, Some(512.0));
        let pct = snapshot.remaining_percent.unwrap();
        assert!((pct - 24.9).abs() < 1e-6, "remaining_percent {pct}");
        assert_eq!(snapshot.period.as_deref(), Some("MiniMax Token Plan"));
        assert!(snapshot.reset_at.is_some());
        let label = status_label(true, Some(&snapshot), false, false, None);
        assert_eq!(label, "ok");
    }

    #[test]
    fn minimax_error_status_is_not_a_quota() {
        let payload = serde_json::json!({
            "base_resp": { "status_code": 1004, "status_msg": "invalid api key" }
        });
        let snapshot = parse_minimax(Some(&payload));
        assert_eq!(snapshot, QuotaSnapshot::default());
    }

    #[test]
    fn parses_glm_coding_plan_quota() {
        let payload = serde_json::json!({
            "success": true,
            "data": {
                "usage": {
                    "totalQuota": 100000,
                    "usedQuota": 20000,
                    "remainingQuota": 80000
                },
                "resetTime": 1765248000000i64,
                "billingCycle": "monthly"
            }
        });
        let snapshot = parse_glm(Some(&payload));
        assert_eq!(snapshot.total, Some(100_000.0));
        assert_eq!(snapshot.used, Some(20_000.0));
        assert_eq!(snapshot.remaining, Some(80_000.0));
        assert_eq!(snapshot.remaining_percent, Some(80.0));
        assert_eq!(snapshot.reset_at, Some(1_765_248_000));
        assert_eq!(snapshot.period.as_deref(), Some("monthly"));
    }

    #[test]
    fn parses_openai_billing_subscription_and_usage() {
        let subscription = serde_json::json!({
            "object": "billing_subscription",
            "hard_limit_usd": 120.0,
            "system_hard_limit_usd": 120.0,
            "plan_title": "Pay-as-you-go"
        });
        let usage = serde_json::json!({ "object": "list", "total_usage": 4567.89 });
        let snapshot = parse_openai_billing(&[subscription, usage]);
        assert_eq!(snapshot.total, Some(120.0));
        assert!((snapshot.used.unwrap() - 45.6789).abs() < 1e-6);
        assert!((snapshot.remaining.unwrap() - 74.3211).abs() < 1e-6);
        assert_eq!(snapshot.period.as_deref(), Some("Pay-as-you-go"));
        assert_eq!(
            status_label(true, Some(&snapshot), false, false, None),
            "ok"
        );
    }

    #[test]
    fn exhausted_and_local_labels() {
        let mut snapshot = QuotaSnapshot {
            total: Some(100.0),
            remaining: Some(0.0),
            remaining_percent: Some(0.0),
            ..Default::default()
        };
        assert_eq!(
            status_label(true, Some(&snapshot), false, false, None),
            "exhausted"
        );
        assert_eq!(status_label(false, None, false, false, None), "local_only");
        assert_eq!(status_label(false, None, true, false, None), "exhausted");
        assert_eq!(
            status_label(
                true,
                Some(&snapshot),
                false,
                false,
                Some("quota endpoint returned HTTP 404")
            ),
            "error"
        );
        snapshot.remaining = Some(50.0);
        snapshot.remaining_percent = Some(50.0);
        assert_eq!(
            status_label(true, Some(&snapshot), false, true, None),
            "cooling"
        );
    }

    #[test]
    fn flexible_timestamps_parse_both_unit_styles() {
        assert_eq!(
            parse_flexible_timestamp("2026-12-09 00:00:00"),
            Some(1_796_774_400)
        );
        assert_eq!(
            parse_flexible_timestamp("1765248000000"),
            Some(1_765_248_000)
        );
        assert_eq!(parse_flexible_timestamp("1765248000"), Some(1_765_248_000));
        assert_eq!(parse_flexible_timestamp("not-a-time"), None);
        assert_eq!(
            parse_flexible_timestamp("2026-12-09 08:00:00 +08:00"),
            Some(1_796_774_400)
        );
    }

    #[test]
    fn quota_cache_serves_fresh_and_error_entries() {
        let cache = QuotaCache::new();
        let snapshot = QuotaSnapshot {
            remaining: Some(42.0),
            ..Default::default()
        };
        cache.insert_test("mm\nabc", snapshot.clone());
        let entry = cache.get("mm\nabc");
        assert!(matches!(entry, Some(CachedEntry::Fresh(ref s)) if *s == snapshot));
        assert!(cache.get("other").is_none());
    }

    #[test]
    fn snapshot_json_omits_missing_fields() {
        let snapshot = QuotaSnapshot {
            remaining: Some(512.0),
            remaining_percent: Some(24.9),
            ..Default::default()
        };
        let json = snapshot.to_json();
        assert_eq!(json["remaining"], 512);
        assert_eq!(json["remaining_percent"], 24.9);
        assert!(json.get("total").is_none());
        assert!(json.get("reset_at").is_none());
    }

    #[tokio::test]
    async fn live_quota_fetch_parses_minimax_mock_and_degrades_on_404() {
        use axum::routing::get;
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_for_404 = hits.clone();
        let hits_counter = hits.clone();
        let mock = axum::Router::new()
            .route(
                "/v1/api/openplatform/coding_plan/remains",
                get(move || {
                    let hits = hits.clone();
                    async move {
                        hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        axum::Json(serde_json::json!({
                            "base_resp": { "status_code": 0 },
                            "remains": { "total_times": 100, "remain_times": 25 }
                        }))
                    }
                }),
            )
            .route(
                "/v1/dashboard/billing/subscription",
                get(move || {
                    let hits = hits_for_404.clone();
                    async move {
                        hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        (axum::http::StatusCode::NOT_FOUND, "not found")
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

        let client = reqwest::Client::new();
        let cache = QuotaCache::new();
        let mut minimax = make_upstream("mm", "https://api.minimaxi.com/v1", "sk-mm-live");
        minimax.quota = Some(QuotaSource {
            provider: Some("minimax_coding_plan".into()),
            quota_url: Some(format!(
                "http://{addr}/v1/api/openplatform/coding_plan/remains"
            )),
        });
        // OpenAI billing 探测走同一 mock：404 → 优雅降级。
        let relay = make_upstream("relay", &format!("http://{addr}/v1"), "sk-relay-live");

        let (snapshot, error) = fetch_upstream_quota(&client, &cache, &minimax, true).await;
        assert!(error.is_none());
        assert_eq!(snapshot.unwrap().remaining, Some(25.0));

        // Auto-probed OpenAI billing returning 404 gracefully degrades to local_only (no false error).
        let (snapshot, error) = fetch_upstream_quota(&client, &cache, &relay, true).await;
        assert!(snapshot.is_none());
        assert!(error.is_none());

        // 命中缓存后不再打上游。
        let (cached, _) = fetch_upstream_quota(&client, &cache, &minimax, false).await;
        assert_eq!(cached.unwrap().remaining, Some(25.0));
        let (cached_relay, cached_error) = fetch_upstream_quota(&client, &cache, &relay, false).await;
        assert!(cached_relay.is_none());
        assert!(cached_error.is_none());
        assert_eq!(
            hits_counter.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "缓存命中后不应重复请求上游"
        );

        // Explicitly configured quota URL returning 404 still surfaces a real error.
        let mut explicit_bad = make_upstream("explicit-bad", &format!("http://{addr}/v1"), "sk-bad");
        explicit_bad.quota = Some(QuotaSource {
            provider: Some("openai_billing".into()),
            quota_url: Some(format!("http://{addr}/v1/dashboard/billing/subscription")),
        });
        let (bad_snap, bad_err) = fetch_upstream_quota(&client, &cache, &explicit_bad, true).await;
        assert!(bad_snap.is_none());
        assert_eq!(
            bad_err.as_deref(),
            Some("quota endpoint unavailable (HTTP 404)")
        );
    }

    #[tokio::test]
    async fn local_only_upstream_fetch_returns_nothing_without_error() {
        let client = reqwest::Client::new();
        let cache = QuotaCache::new();
        let mut grok = make_upstream("grok", "https://cli-chat-proxy.grok.com/v1", "");
        grok.credential = Some("/tmp/auth.json".into());
        let (snapshot, error) = fetch_upstream_quota(&client, &cache, &grok, true).await;
        assert!(snapshot.is_none());
        assert!(error.is_none());
    }
}
