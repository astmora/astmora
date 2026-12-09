//! Router `/api/status` 额度摘要探针与低优后台任务降档节流决策（#97）。
//!
//! 严格对齐 `astmora-router/src/admin.rs`（`GET /api/status`）与
//! `astmora-router/src/quota_alert.rs` 返回结构：
//! - `alerts`: `[{ "upstream": "...", "level": "warn" | "critical" | "exhausted", ... }]`
//! - `depleted_upstreams`: `[{ "upstream": "..." }]`
//! - `recommended_tier`: `"normal" | "tight" | "restricted"`（兼容 `"warn" | "critical"`）
//! - `upstreams`: `[{ "name": "...", "models": [...], "cooldown": bool, "hold": bool, "hold_status": 429 }]`
//!
//! 设计原则：
//! 1. 短超时（默认 2s）、完全可降级：未对接 Router、非 200、网络异常或非预期 JSON 时静默返回 `None`，绝不阻塞或污染日志；
//! 2. 决策与选型均为纯函数（`evaluate_router_quota_throttling` / `select_low_priority_model`），便于完整单元测试；
//! 3. 额度恢复正常后自然返回 `Normal`，自动解冻 `strategic_explore` 与恢复原模型。

use std::{
    collections::HashSet,
    sync::mpsc,
    time::Duration,
};

use astmora_core::llm::{FallbackPolicy, ModelGroupConfig};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::autonomy::HubAutonomyMode;

/// 默认 Router `/api/status` 探测超时（2s，与 TCP 网关探针预算一致）。
pub const ROUTER_QUOTA_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// `HubControlService` 内存缓存 TTL，避免高频轮询重复探测，同时确保额度变化在单个巡检周期内及时生效。
pub const ROUTER_QUOTA_CACHE_TTL: Duration = Duration::from_secs(20);

/// 直接官方厂商域名：非 Astmora Router 网关，避免对官方 API 发起无意义的 `/api/status` 探测。
const DIRECT_VENDOR_HOST_SUFFIXES: &[&str] = &[
    "openai.com",
    "anthropic.com",
    "bigmodel.cn",
    "minimaxi.com",
    "minimax.io",
    "deepseek.com",
    "googleapis.com",
    "openrouter.ai",
    "x.ai",
    "volces.com",
    "aliyuncs.com",
    "moonshot.cn",
    "kimi.com",
    "mistral.ai",
    "cohere.com",
    "groq.com",
    "together.xyz",
];

/// 单条 Router 活跃额度预警（对齐 `astmora-router` `alerts` 数组条目）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RouterQuotaAlert {
    pub upstream: String,
    pub level: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<i64>,
}

/// Router `/api/status` 额度汇总快照。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RouterQuotaSnapshot {
    /// 命中的 Router origin（如 `http://127.0.0.1:20168`）。
    pub origin: String,
    /// Router 返回的 `recommended_tier` 原值（`normal` / `tight` / `restricted`）。
    pub recommended_tier: String,
    /// Router `alerts` 活跃预警列表。
    #[serde(default)]
    pub alerts: Vec<RouterQuotaAlert>,
    /// Router `depleted_upstreams` 已耗尽渠道名列表。
    #[serde(default)]
    pub depleted_upstreams: Vec<String>,
    /// 由 `/api/status` `upstreams` 映射出的已耗尽模型列表（不含通配符）。
    #[serde(default)]
    pub depleted_models: Vec<String>,
    /// 由 `/api/status` `upstreams` 映射出的吃紧（critical/warn）模型列表（不含通配符）。
    #[serde(default)]
    pub tight_models: Vec<String>,
}

/// 归一化后的中枢额度告警/节流级别。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouterQuotaSeverity {
    #[default]
    Normal,
    Warn,
    Restricted,
}

/// 纯决策函数输出：中枢传感器与自主调度直接消费该结构。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouterQuotaThrottlingDecision {
    pub severity: RouterQuotaSeverity,
    pub recommended_tier: String,
    /// 是否自动暂缓非紧急探索脉冲（`strategic_explore`）。
    pub defer_strategic_explore: bool,
    /// 是否对低优后台脉冲（如例行 `self_reflect`）启用轻量/非耗尽模型降档选路。
    pub downgrade_low_priority_model: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub throttle_reason: Option<String>,
    #[serde(default)]
    pub health_alerts: Vec<String>,
    #[serde(default)]
    pub depleted_upstreams: Vec<String>,
    #[serde(default)]
    pub strained_upstreams: Vec<String>,
}

impl Default for RouterQuotaThrottlingDecision {
    fn default() -> Self {
        Self {
            severity: RouterQuotaSeverity::Normal,
            recommended_tier: "normal".to_owned(),
            defer_strategic_explore: false,
            downgrade_low_priority_model: false,
            throttle_reason: None,
            health_alerts: Vec::new(),
            depleted_upstreams: Vec::new(),
            strained_upstreams: Vec::new(),
        }
    }
}

/// 低优后台脉冲模型降档选型结果。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LowPriorityModelSelection {
    pub model_id: String,
    pub downgraded: bool,
    pub reason: String,
}

fn is_direct_vendor_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    DIRECT_VENDOR_HOST_SUFFIXES
        .iter()
        .any(|suf| h == *suf || h.ends_with(&format!(".{suf}")))
}

/// 将网关/Provider `base_url` 归一化为 Router 根 origin（剥离 `/v1`、`/openai/v1`、`/anthropic/v1`、`/api/status` 等后缀）。
pub fn extract_router_origin(raw_url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(raw_url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    let mut path = parsed.path().trim_end_matches('/').to_owned();
    for suffix in [
        "/api/status",
        "/v1/chat/completions",
        "/v1/responses",
        "/v1/messages",
        "/anthropic/v1",
        "/anthropic",
        "/openai/v1",
        "/openai",
        "/v1",
    ] {
        if let Some(stripped) = path.strip_suffix(suffix) {
            path = stripped.trim_end_matches('/').to_owned();
            break;
        }
    }
    let port_part = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    Some(format!(
        "{}://{}{}{}",
        parsed.scheme(),
        host,
        port_part,
        path
    ))
}

/// 从显式 Router URL 与通用网关/Provider URL 列表中推导去重后的待探测 origin 列表。
///
/// - `explicit_router_urls`（如 `ASTMORA_ROUTER_URL` / `ROUTER_URL`）：保留任何合法 HTTP(S) origin；
/// - `gateway_urls`（如 `ASTMORA_LLM_BASE_URL` / `llm_providers`）：自动跳过官方直连厂商域名，只探测自建网关/Router。
pub fn collect_router_status_origins(
    explicit_router_urls: &[String],
    gateway_urls: &[String],
) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for raw in explicit_router_urls {
        if let Some(origin) = extract_router_origin(raw) {
            if seen.insert(origin.clone()) {
                out.push(origin);
            }
        }
    }

    for raw in gateway_urls {
        let Ok(parsed) = reqwest::Url::parse(raw.trim()) else {
            continue;
        };
        let Some(host) = parsed.host_str() else {
            continue;
        };
        if is_direct_vendor_host(host) {
            continue;
        }
        if let Some(origin) = extract_router_origin(raw) {
            if seen.insert(origin.clone()) {
                out.push(origin);
            }
        }
    }

    out
}

fn push_unique_ci(target: &mut Vec<String>, item: &str) {
    let trimmed = item.trim();
    if trimmed.is_empty() {
        return;
    }
    if !target.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed)) {
        target.push(trimmed.to_owned());
    }
}

fn is_exhausted_level(level: &str) -> bool {
    matches!(
        level.trim().to_ascii_lowercase().as_str(),
        "exhausted" | "depleted"
    )
}

fn is_critical_level(level: &str) -> bool {
    matches!(level.trim().to_ascii_lowercase().as_str(), "critical")
}

fn is_warn_level(level: &str) -> bool {
    matches!(level.trim().to_ascii_lowercase().as_str(), "warn" | "warning")
}

/// 严格解析 `astmora-router` `GET /api/status` JSON 响应。
///
/// 若响应不是 Router 额度摘要结构（例如非 Router 网关返回任意 JSON），静默返回 `None`。
pub fn parse_router_status_json(origin: &str, value: &Value) -> Option<RouterQuotaSnapshot> {
    let obj = value.as_object()?;

    // 必须至少包含 Router /api/status 额度摘要字段之一，且类型严格匹配，避免误把普通服务当成 Router。
    let has_recommended_tier = match obj.get("recommended_tier") {
        Some(v) if v.is_string() => true,
        Some(_) => return None,
        None => false,
    };
    let has_depleted = match obj.get("depleted_upstreams") {
        Some(v) if v.is_array() => true,
        Some(_) => return None,
        None => false,
    };
    let has_alerts = match obj.get("alerts") {
        Some(v) if v.is_array() => true,
        Some(_) => return None,
        None => false,
    };
    if !has_recommended_tier && !has_depleted && !has_alerts {
        return None;
    }

    let recommended_tier = obj
        .get("recommended_tier")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("normal")
        .to_ascii_lowercase();

    let mut alerts = Vec::new();
    if let Some(arr) = obj.get("alerts").and_then(Value::as_array) {
        for item in arr {
            let Some(item_obj) = item.as_object() else {
                continue;
            };
            let Some(upstream) = item_obj
                .get("upstream")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let level = item_obj
                .get("level")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("warn")
                .to_ascii_lowercase();
            let remaining_percent = item_obj.get("remaining_percent").and_then(Value::as_f64);
            let reset_at = item_obj.get("reset_at").and_then(Value::as_i64);
            alerts.push(RouterQuotaAlert {
                upstream: upstream.to_owned(),
                level,
                remaining_percent,
                reset_at,
            });
        }
    }

    let mut depleted_upstreams = Vec::new();
    if let Some(arr) = obj.get("depleted_upstreams").and_then(Value::as_array) {
        for item in arr {
            if let Some(name) = item.as_str() {
                push_unique_ci(&mut depleted_upstreams, name);
            } else if let Some(name) = item.get("upstream").and_then(Value::as_str) {
                push_unique_ci(&mut depleted_upstreams, name);
            }
        }
    }

    let mut strained_upstream_names = Vec::new();
    for alert in &alerts {
        if is_exhausted_level(&alert.level) {
            push_unique_ci(&mut depleted_upstreams, &alert.upstream);
        } else if is_critical_level(&alert.level) || is_warn_level(&alert.level) {
            push_unique_ci(&mut strained_upstream_names, &alert.upstream);
        }
    }

    let mut depleted_models = Vec::new();
    let mut tight_models = Vec::new();
    if let Some(upstreams) = obj.get("upstreams").and_then(Value::as_array) {
        for up in upstreams {
            let Some(up_obj) = up.as_object() else {
                continue;
            };
            let Some(name) = up_obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let is_depleted = depleted_upstreams
                .iter()
                .any(|d| d.eq_ignore_ascii_case(name))
                || (up_obj.get("hold").and_then(Value::as_bool).unwrap_or(false)
                    && up_obj.get("hold_status").and_then(Value::as_u64) == Some(429));
            let is_strained = strained_upstream_names
                .iter()
                .any(|s| s.eq_ignore_ascii_case(name));
            if !is_depleted && !is_strained {
                continue;
            }
            if let Some(models) = up_obj.get("models").and_then(Value::as_array) {
                for m in models.iter().filter_map(Value::as_str) {
                    let trimmed = m.trim();
                    if trimmed.is_empty() || trimmed.contains('*') {
                        continue;
                    }
                    if is_depleted {
                        push_unique_ci(&mut depleted_models, trimmed);
                    } else if is_strained {
                        push_unique_ci(&mut tight_models, trimmed);
                    }
                }
            }
        }
    }

    Some(RouterQuotaSnapshot {
        origin: origin.trim_end_matches('/').to_owned(),
        recommended_tier,
        alerts,
        depleted_upstreams,
        depleted_models,
        tight_models,
    })
}

/// 异步探测候选 Router origin 的 `/api/status`，返回首个有效快照。
///
/// 全程带短超时且静默降级：连接失败、超时、非 200 或非 Router JSON 均返回 `None`，绝不报错或刷屏日志。
pub async fn probe_router_quota_async(
    origins: &[String],
    timeout: Duration,
) -> Option<RouterQuotaSnapshot> {
    if origins.is_empty() {
        return None;
    }
    let client = reqwest::Client::builder()
        .connect_timeout(timeout)
        .timeout(timeout)
        .build()
        .ok()?;

    for origin in origins {
        let base = origin.trim().trim_end_matches('/');
        if base.is_empty() {
            continue;
        }
        let url = format!("{base}/api/status");
        let Ok(resp) = client.get(&url).send().await else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let Ok(body) = resp.json::<Value>().await else {
            continue;
        };
        if let Some(snapshot) = parse_router_status_json(base, &body) {
            return Some(snapshot);
        }
    }
    None
}

/// 同步版本的 Router `/api/status` 探针，可在同步方法（如 `sense_system`）中安全调用。
///
/// 通过独立的短生命周期 OS 线程运行轻量单线程 Tokio runtime，彻底避免在外部多/单线程
/// Tokio runtime 中嵌套 `block_on` 触发 panic；总耗时由 `recv_timeout` 严格封顶。
pub fn probe_router_quota_sync(
    origins: &[String],
    timeout: Duration,
) -> Option<RouterQuotaSnapshot> {
    if origins.is_empty() {
        return None;
    }
    let origins_owned = origins.to_vec();
    let per_origin_timeout = timeout;
    let total_budget = timeout
        .saturating_mul(origins_owned.len().min(3) as u32)
        .saturating_add(Duration::from_millis(300));
    let (tx, rx) = mpsc::channel();
    if std::thread::Builder::new()
        .name("hub-router-quota-probe".to_owned())
        .spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()
                .and_then(|rt| {
                    rt.block_on(probe_router_quota_async(&origins_owned, per_origin_timeout))
                });
            let _ = tx.send(result);
        })
        .is_err()
    {
        return None;
    }
    rx.recv_timeout(total_budget).ok().flatten()
}

fn format_alert_item(alert: &RouterQuotaAlert) -> String {
    match alert.remaining_percent {
        Some(pct) => format!("{}({}/{:.1}%)", alert.upstream, alert.level, pct),
        None => format!("{}({})", alert.upstream, alert.level),
    }
}

/// 纯决策函数：根据 Router `/api/status` 额度快照判定是否告警、暂缓探索与降档低优任务。
///
/// 规则：
/// - `None`（未对接或不可达）：静默返回 `Normal`，不告警、不节流；
/// - 正常态（`recommended_tier == "normal"` 且无预警/无耗尽渠道）：返回 `Normal`，自动解冻；
/// - `warn` 预警态（仅存在 `warn` 预警或 `recommended_tier == "warn"`）：写入清晰中文预警，不阻塞任务；
/// - `restricted` / `critical` / `tight` / 存在耗尽渠道态：写入清晰中文预警，自动暂缓 `strategic_explore`
///   并对低优后台脉冲（如 `self_reflect`）启用模型降档节流。
pub fn evaluate_router_quota_throttling(
    snapshot: Option<&RouterQuotaSnapshot>,
) -> RouterQuotaThrottlingDecision {
    let Some(snap) = snapshot else {
        return RouterQuotaThrottlingDecision::default();
    };

    let tier = snap.recommended_tier.trim().to_ascii_lowercase();
    let tier_display = if tier.is_empty() {
        "normal".to_owned()
    } else {
        tier.clone()
    };

    let mut depleted_upstreams = Vec::new();
    for name in &snap.depleted_upstreams {
        push_unique_ci(&mut depleted_upstreams, name);
    }
    let mut critical_upstreams = Vec::new();
    let mut warn_upstreams = Vec::new();
    for alert in &snap.alerts {
        if is_exhausted_level(&alert.level) {
            push_unique_ci(&mut depleted_upstreams, &alert.upstream);
        } else if is_critical_level(&alert.level) {
            push_unique_ci(&mut critical_upstreams, &alert.upstream);
        } else if is_warn_level(&alert.level) {
            push_unique_ci(&mut warn_upstreams, &alert.upstream);
        }
    }

    let mut strained_upstreams = Vec::new();
    for name in critical_upstreams.iter().chain(warn_upstreams.iter()) {
        if !depleted_upstreams
            .iter()
            .any(|d| d.eq_ignore_ascii_case(name))
        {
            push_unique_ci(&mut strained_upstreams, name);
        }
    }

    let is_restricted_tier = matches!(
        tier.as_str(),
        "restricted" | "critical" | "tight" | "exhausted" | "depleted"
    );
    let is_warn_tier = matches!(tier.as_str(), "warn" | "warning");

    if is_restricted_tier || !depleted_upstreams.is_empty() || !critical_upstreams.is_empty() {
        let mut details = Vec::new();
        if !depleted_upstreams.is_empty() {
            details.push(format!("耗尽渠道：{}", depleted_upstreams.join("、")));
        }
        if !strained_upstreams.is_empty() {
            details.push(format!("吃紧渠道：{}", strained_upstreams.join("、")));
        }
        if details.is_empty() && !snap.alerts.is_empty() {
            let items: Vec<String> = snap.alerts.iter().map(format_alert_item).collect();
            details.push(format!("预警明细：{}", items.join("、")));
        }
        let detail_suffix = if details.is_empty() {
            String::new()
        } else {
            format!("；{}", details.join("；"))
        };
        let reason = format!(
            "Router 额度受限（recommended_tier={tier_display}{detail_suffix}），已自动暂缓非紧急探索脉冲（strategic_explore）并对低优后台任务降档节流，优先保留高阶额度给主对话与高优研发"
        );
        return RouterQuotaThrottlingDecision {
            severity: RouterQuotaSeverity::Restricted,
            recommended_tier: tier_display,
            defer_strategic_explore: true,
            downgrade_low_priority_model: true,
            throttle_reason: Some(reason.clone()),
            health_alerts: vec![reason],
            depleted_upstreams,
            strained_upstreams,
        };
    }

    if is_warn_tier || !warn_upstreams.is_empty() {
        let items: Vec<String> = if !snap.alerts.is_empty() {
            snap.alerts.iter().map(format_alert_item).collect()
        } else {
            warn_upstreams.clone()
        };
        let detail_suffix = if items.is_empty() {
            String::new()
        } else {
            format!("，吃紧渠道：{}", items.join("、"))
        };
        let alert_msg = format!(
            "Router 额度预警（级别=warn，recommended_tier={tier_display}{detail_suffix}），请关注主模型余量"
        );
        return RouterQuotaThrottlingDecision {
            severity: RouterQuotaSeverity::Warn,
            recommended_tier: tier_display,
            defer_strategic_explore: false,
            downgrade_low_priority_model: false,
            throttle_reason: None,
            health_alerts: vec![alert_msg],
            depleted_upstreams,
            strained_upstreams,
        };
    }

    RouterQuotaThrottlingDecision {
        severity: RouterQuotaSeverity::Normal,
        recommended_tier: tier_display,
        defer_strategic_explore: false,
        downgrade_low_priority_model: false,
        throttle_reason: None,
        health_alerts: Vec::new(),
        depleted_upstreams,
        strained_upstreams,
    }
}

/// 判定某自主大脑脉冲模式是否属于可降档节流的低优后台脉冲。
pub fn is_low_priority_autonomy_mode(mode: HubAutonomyMode) -> bool {
    matches!(
        mode,
        HubAutonomyMode::SelfReflect | HubAutonomyMode::StrategicExplore
    )
}

fn contains_ci(list: &[String], candidate: &str) -> bool {
    list.iter()
        .any(|item| item.eq_ignore_ascii_case(candidate.trim()))
}

fn model_matches_upstream_hint(model_id: &str, upstream_name: &str) -> bool {
    let model_low = model_id.trim().to_ascii_lowercase();
    let up_low = upstream_name.trim().to_ascii_lowercase();
    if model_low.is_empty() || up_low.is_empty() {
        return false;
    }
    let token = up_low
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|seg| seg.len() >= 3)
        .unwrap_or(up_low.as_str());
    token.len() >= 3 && model_low.contains(token)
}

fn looks_like_lightweight_model(model_id: &str) -> bool {
    let low = model_id.trim().to_ascii_lowercase();
    [
        "mini", "flash", "lite", "haiku", "nano", "small", "fast", "air", "turbo", "8b", "7b",
    ]
    .iter()
    .any(|kw| low.contains(kw))
}

fn looks_like_lightweight_group(group: &ModelGroupConfig) -> bool {
    let id_low = group.id.to_ascii_lowercase();
    let name_low = group.name.to_ascii_lowercase();
    let tags_match = group.capability_tags.iter().any(|t| {
        let low = t.to_ascii_lowercase();
        matches!(
            low.as_str(),
            "light" | "lightweight" | "fast" | "economy" | "cheap" | "background" | "low_cost"
        )
    });
    tags_match
        || [
            "light",
            "fast",
            "mini",
            "flash",
            "economy",
            "cheap",
            "background",
            "low-cost",
            "low_cost",
        ]
        .iter()
        .any(|kw| id_low.contains(kw) || name_low.contains(kw))
}

/// 纯函数：在 Router 额度吃紧/受限时，为低优后台脉冲（如例行 `self_reflect`）选择轻量或同组非耗尽备选模型。
///
/// 选型优先级（均过滤已知耗尽/降级模型，且不选与原模型相同的条目）：
/// 1. 显式配置的轻量模型（`configured_lightweight_model`）；
/// 2. `#81` 能力分组显式 `fallback_group`（`FallbackPolicy::FallbackGroup`）中的健康非耗尽成员；
/// 3. `#81` 能力分组同组（`current_group.members`）中的其他健康非耗尽成员（优先非吃紧且轻量）；
/// 4. `#81` 中显式标记为轻量/快速的能力分组（如 `fast` / `lightweight` / `economy`）的健康成员；
/// 5. 近 1h 健康模型列表（`healthy_models`）中的非耗尽备选（优先轻量模型名）。
///
/// 当无需降档（`!decision.downgrade_low_priority_model`）或无可用备选时返回 `None`（保持原配置）。
pub fn select_low_priority_model(
    current_model: &str,
    decision: &RouterQuotaThrottlingDecision,
    snapshot: Option<&RouterQuotaSnapshot>,
    model_groups: &[ModelGroupConfig],
    healthy_models: &[String],
    degraded_models: &[String],
    quota_exhausted_models: &[String],
    configured_lightweight_model: Option<&str>,
) -> Option<LowPriorityModelSelection> {
    if !decision.downgrade_low_priority_model {
        return None;
    }

    let current_trimmed = current_model.trim();
    let depleted_models: &[String] = snapshot
        .map(|s| s.depleted_models.as_slice())
        .unwrap_or(&[]);
    let tight_models: &[String] = snapshot.map(|s| s.tight_models.as_slice()).unwrap_or(&[]);
    let depleted_upstreams = decision.depleted_upstreams.as_slice();
    let strained_upstreams = decision.strained_upstreams.as_slice();

    let is_depleted = |candidate: &str| -> bool {
        let c = candidate.trim();
        if c.is_empty() {
            return true;
        }
        if contains_ci(quota_exhausted_models, c)
            || contains_ci(degraded_models, c)
            || contains_ci(depleted_models, c)
        {
            return true;
        }
        // 当 Router 未附带 `upstreams.models` 映射时，按耗尽渠道名前缀做兜底识别。
        if depleted_models.is_empty()
            && depleted_upstreams
                .iter()
                .any(|u| model_matches_upstream_hint(c, u))
        {
            return true;
        }
        false
    };

    let is_strained = |candidate: &str| -> bool {
        let c = candidate.trim();
        contains_ci(tight_models, c)
            || (tight_models.is_empty()
                && strained_upstreams
                    .iter()
                    .any(|u| model_matches_upstream_hint(c, u)))
    };

    let is_distinct_available = |candidate: &str| -> bool {
        let c = candidate.trim();
        !c.is_empty()
            && (current_trimmed.is_empty() || !c.eq_ignore_ascii_case(current_trimmed))
            && !is_depleted(c)
    };

    let pick_best = |candidates: &[String]| -> Option<String> {
        let viable: Vec<&str> = candidates
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|c| is_distinct_available(c))
            .collect();
        if viable.is_empty() {
            return None;
        }
        // 优先：非吃紧 + 轻量名 > 非吃紧 > 轻量名 > 其余可用备选
        viable
            .iter()
            .copied()
            .find(|c| !is_strained(c) && looks_like_lightweight_model(c))
            .or_else(|| viable.iter().copied().find(|c| !is_strained(c)))
            .or_else(|| viable.iter().copied().find(|c| looks_like_lightweight_model(c)))
            .or_else(|| viable.first().copied())
            .map(ToOwned::to_owned)
    };

    // 1. 显式配置的轻量降档模型
    if let Some(cfg_model) = configured_lightweight_model
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if is_distinct_available(cfg_model) {
            return Some(LowPriorityModelSelection {
                model_id: cfg_model.to_owned(),
                downgraded: true,
                reason: "configured_lightweight_model".to_owned(),
            });
        }
    }

    // 2 & 3. 联动 #81 能力分组（先 fallback_group，再同组其他健康成员）
    let enabled_groups: Vec<&ModelGroupConfig> =
        model_groups.iter().filter(|g| g.enabled).collect();
    if !current_trimmed.is_empty() {
        if let Some(current_group) = enabled_groups.iter().copied().find(|g| {
            g.members
                .iter()
                .any(|m| m.eq_ignore_ascii_case(current_trimmed))
        }) {
            if current_group.fallback_policy == FallbackPolicy::FallbackGroup {
                let fb_id = current_group.fallback_group.trim();
                if !fb_id.is_empty() {
                    if let Some(fb_group) = enabled_groups
                        .iter()
                        .copied()
                        .find(|g| g.id.eq_ignore_ascii_case(fb_id))
                    {
                        if let Some(chosen) = pick_best(&fb_group.members) {
                            return Some(LowPriorityModelSelection {
                                model_id: chosen,
                                downgraded: true,
                                reason: format!("capability_fallback_group:{}", fb_group.id),
                            });
                        }
                    }
                }
            }
            if let Some(chosen) = pick_best(&current_group.members) {
                return Some(LowPriorityModelSelection {
                    model_id: chosen,
                    downgraded: true,
                    reason: format!("capability_same_group:{}", current_group.id),
                });
            }
        }
    }

    // 4. 独立配置的轻量/快速能力分组
    for group in enabled_groups
        .iter()
        .copied()
        .filter(|g| looks_like_lightweight_group(g))
    {
        if let Some(chosen) = pick_best(&group.members) {
            return Some(LowPriorityModelSelection {
                model_id: chosen,
                downgraded: true,
                reason: format!("capability_lightweight_group:{}", group.id),
            });
        }
    }

    // 5. 健康模型列表中的轻量/非耗尽备选
    if let Some(chosen) = pick_best(healthy_models) {
        let reason = if looks_like_lightweight_model(&chosen) {
            "healthy_lightweight_fallback"
        } else {
            "healthy_non_depleted_fallback"
        };
        return Some(LowPriorityModelSelection {
            model_id: chosen,
            downgraded: true,
            reason: reason.to_owned(),
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, RwLock};
    use std::time::Duration;

    use astmora_core::llm::{FallbackPolicy, ModelGroupConfig};
    use axum::{extract::State, http::StatusCode, routing::get, Json, Router};
    use serde_json::{json, Value};

    use super::{
        collect_router_status_origins, evaluate_router_quota_throttling, extract_router_origin,
        parse_router_status_json, probe_router_quota_async, probe_router_quota_sync,
        select_low_priority_model, RouterQuotaSeverity,
    };

    async fn spawn_mock_router(payload: Arc<RwLock<(StatusCode, Value)>>) -> String {
        let app = Router::new()
            .route(
                "/api/status",
                get(|State(st): State<Arc<RwLock<(StatusCode, Value)>>>| async move {
                    let (code, body) = st.read().unwrap().clone();
                    (code, Json(body))
                }),
            )
            .with_state(payload);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    fn make_group(
        id: &str,
        members: &[&str],
        policy: FallbackPolicy,
        fallback_group: &str,
        tags: &[&str],
    ) -> ModelGroupConfig {
        ModelGroupConfig {
            id: id.to_owned(),
            name: id.to_owned(),
            description: String::new(),
            members: members.iter().map(|s| (*s).to_owned()).collect(),
            capability_tags: tags.iter().map(|s| (*s).to_owned()).collect(),
            fallback_policy: policy,
            fallback_group: fallback_group.to_owned(),
            enabled: true,
        }
    }

    #[test]
    fn origin_extraction_and_vendor_filtering() {
        assert_eq!(
            extract_router_origin("http://192.168.1.5:20168/v1").as_deref(),
            Some("http://192.168.1.5:20168")
        );
        assert_eq!(
            extract_router_origin("https://gw.example.com/proxy/openai/v1/").as_deref(),
            Some("https://gw.example.com/proxy")
        );
        assert_eq!(
            extract_router_origin("http://127.0.0.1:20168/api/status").as_deref(),
            Some("http://127.0.0.1:20168")
        );
        assert_eq!(extract_router_origin("not-a-url"), None);

        let origins = collect_router_status_origins(
            &["http://127.0.0.1:20168/v1".to_owned()],
            &[
                "https://api.openai.com/v1".to_owned(),
                "https://api.minimaxi.com/v1".to_owned(),
                "http://127.0.0.1:20168/anthropic/v1".to_owned(),
                "http://10.0.0.2:8317/v1".to_owned(),
            ],
        );
        assert_eq!(
            origins,
            vec![
                "http://127.0.0.1:20168".to_owned(),
                "http://10.0.0.2:8317".to_owned(),
            ]
        );
    }

    #[tokio::test]
    async fn mock_router_normal_warn_restricted_and_recovery_lifecycle() {
        let state = Arc::new(RwLock::new((
            StatusCode::OK,
            json!({
                "deploy_mode": "standalone",
                "upstreams": [
                    { "name": "minimax-main", "models": ["MiniMax-M2.7"], "cooldown": false, "hold": false }
                ],
                "alerts": [],
                "depleted_upstreams": [],
                "recommended_tier": "normal"
            }),
        )));
        let origin = spawn_mock_router(Arc::clone(&state)).await;

        // 1. 正常态：不告警、不节流
        let snap_normal = probe_router_quota_async(&[origin.clone()], Duration::from_secs(2))
            .await
            .expect("normal snapshot should parse");
        let dec_normal = evaluate_router_quota_throttling(Some(&snap_normal));
        assert_eq!(dec_normal.severity, RouterQuotaSeverity::Normal);
        assert_eq!(dec_normal.recommended_tier, "normal");
        assert!(!dec_normal.defer_strategic_explore);
        assert!(!dec_normal.downgrade_low_priority_model);
        assert!(dec_normal.health_alerts.is_empty());
        assert!(dec_normal.throttle_reason.is_none());

        // 2. warn 预警态：输出中文预警，但不阻断探索与降档
        *state.write().unwrap() = (
            StatusCode::OK,
            json!({
                "upstreams": [
                    { "name": "minimax-main", "models": ["MiniMax-M2.7"], "cooldown": false, "hold": false }
                ],
                "alerts": [
                    { "upstream": "minimax-main", "level": "warn", "remaining_percent": 14.5 }
                ],
                "depleted_upstreams": [],
                "recommended_tier": "normal"
            }),
        );
        let snap_warn = probe_router_quota_async(&[origin.clone()], Duration::from_secs(2))
            .await
            .expect("warn snapshot should parse");
        let dec_warn = evaluate_router_quota_throttling(Some(&snap_warn));
        assert_eq!(dec_warn.severity, RouterQuotaSeverity::Warn);
        assert!(!dec_warn.defer_strategic_explore);
        assert!(!dec_warn.downgrade_low_priority_model);
        assert_eq!(dec_warn.health_alerts.len(), 1);
        assert!(dec_warn.health_alerts[0].contains("warn"));
        assert!(dec_warn.health_alerts[0].contains("minimax-main"));

        // 3. tight/critical 态（Router 对 Critical 返回 recommended_tier="tight"）：触发告警与节流
        *state.write().unwrap() = (
            StatusCode::OK,
            json!({
                "upstreams": [
                    { "name": "glm-pro", "models": ["glm-5"], "cooldown": false, "hold": false }
                ],
                "alerts": [
                    { "upstream": "glm-pro", "level": "critical" }
                ],
                "depleted_upstreams": [],
                "recommended_tier": "tight"
            }),
        );
        let snap_tight = probe_router_quota_async(&[origin.clone()], Duration::from_secs(2))
            .await
            .expect("tight snapshot should parse");
        let dec_tight = evaluate_router_quota_throttling(Some(&snap_tight));
        assert_eq!(dec_tight.severity, RouterQuotaSeverity::Restricted);
        assert_eq!(dec_tight.recommended_tier, "tight");
        assert!(dec_tight.defer_strategic_explore);
        assert!(dec_tight.downgrade_low_priority_model);
        assert!(dec_tight.health_alerts[0].contains("glm-pro"));

        // 4. restricted / 耗尽渠道态：输出含耗尽渠道名与降档状态的预警，暂缓探索并降档低优任务
        *state.write().unwrap() = (
            StatusCode::OK,
            json!({
                "upstreams": [
                    {
                        "name": "minimax-main",
                        "models": ["MiniMax-M2.7", "MiniMax-M2.5"],
                        "cooldown": true,
                        "hold": true,
                        "hold_status": 429
                    },
                    {
                        "name": "glm-backup",
                        "models": ["glm-4.5-air"],
                        "cooldown": false,
                        "hold": false
                    }
                ],
                "alerts": [
                    { "upstream": "minimax-main", "level": "exhausted" }
                ],
                "depleted_upstreams": [
                    { "upstream": "minimax-main" }
                ],
                "recommended_tier": "restricted"
            }),
        );
        let snap_restricted = probe_router_quota_async(&[origin.clone()], Duration::from_secs(2))
            .await
            .expect("restricted snapshot should parse");
        assert_eq!(snap_restricted.depleted_upstreams, vec!["minimax-main"]);
        assert_eq!(
            snap_restricted.depleted_models,
            vec!["MiniMax-M2.7", "MiniMax-M2.5"]
        );
        let dec_restricted = evaluate_router_quota_throttling(Some(&snap_restricted));
        assert_eq!(dec_restricted.severity, RouterQuotaSeverity::Restricted);
        assert_eq!(dec_restricted.recommended_tier, "restricted");
        assert!(dec_restricted.defer_strategic_explore);
        assert!(dec_restricted.downgrade_low_priority_model);
        assert!(dec_restricted.throttle_reason.is_some());
        assert!(dec_restricted.health_alerts[0].contains("restricted"));
        assert!(dec_restricted.health_alerts[0].contains("minimax-main"));

        // 5. 额度恢复正常态：自动解除节流与清空预警
        *state.write().unwrap() = (
            StatusCode::OK,
            json!({
                "upstreams": [
                    { "name": "minimax-main", "models": ["MiniMax-M2.7"], "cooldown": false, "hold": false }
                ],
                "alerts": [],
                "depleted_upstreams": [],
                "recommended_tier": "normal"
            }),
        );
        let snap_recovered = probe_router_quota_async(&[origin], Duration::from_secs(2))
            .await
            .expect("recovered snapshot should parse");
        let dec_recovered = evaluate_router_quota_throttling(Some(&snap_recovered));
        assert_eq!(dec_recovered.severity, RouterQuotaSeverity::Normal);
        assert!(!dec_recovered.defer_strategic_explore);
        assert!(!dec_recovered.downgrade_low_priority_model);
        assert!(dec_recovered.health_alerts.is_empty());
        assert!(dec_recovered.throttle_reason.is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sync_probe_works_inside_multithread_tokio_runtime_without_panic() {
        let state = Arc::new(RwLock::new((
            StatusCode::OK,
            json!({
                "alerts": [{ "upstream": "minimax-main", "level": "exhausted" }],
                "depleted_upstreams": [{ "upstream": "minimax-main" }],
                "recommended_tier": "restricted"
            }),
        )));
        let origin = spawn_mock_router(state).await;
        let snap = probe_router_quota_sync(&[origin], Duration::from_secs(2))
            .expect("sync probe inside multi-thread tokio runtime must succeed");
        assert_eq!(snap.recommended_tier, "restricted");
        assert_eq!(snap.depleted_upstreams, vec!["minimax-main"]);
    }

    #[tokio::test]
    async fn unreachable_non_200_and_unexpected_json_degrade_gracefully() {
        // 1. 不可达端口：迅速静默返回 None，评估为 Normal
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = listener.local_addr().unwrap().port();
        drop(listener);
        let dead_origin = format!("http://127.0.0.1:{closed_port}");
        let snap_dead =
            probe_router_quota_async(&[dead_origin], Duration::from_secs(2)).await;
        assert!(snap_dead.is_none());
        let dec_none = evaluate_router_quota_throttling(None);
        assert_eq!(dec_none.severity, RouterQuotaSeverity::Normal);
        assert!(!dec_none.defer_strategic_explore);
        assert!(!dec_none.downgrade_low_priority_model);
        assert!(dec_none.health_alerts.is_empty());

        // 2. 非 200 状态码：静默返回 None
        let state = Arc::new(RwLock::new((
            StatusCode::NOT_FOUND,
            json!({ "error": "not found" }),
        )));
        let origin = spawn_mock_router(Arc::clone(&state)).await;
        assert!(
            probe_router_quota_async(&[origin.clone()], Duration::from_secs(2))
                .await
                .is_none()
        );

        // 3. 200 但非 Router 额度结构 JSON：静默返回 None
        *state.write().unwrap() = (StatusCode::OK, json!({ "status": "ok", "version": 1 }));
        assert!(
            probe_router_quota_async(&[origin], Duration::from_secs(2))
                .await
                .is_none()
        );
    }

    #[test]
    fn low_priority_model_selection_uses_capability_groups_and_unfreezes_on_recovery() {
        let restricted_snap = parse_router_status_json(
            "http://127.0.0.1:20168",
            &json!({
                "upstreams": [
                    { "name": "minimax-main", "models": ["MiniMax-M2.7"], "hold": true, "hold_status": 429 },
                    { "name": "glm-backup", "models": ["glm-5", "glm-4.5-air"], "hold": false }
                ],
                "alerts": [{ "upstream": "minimax-main", "level": "exhausted" }],
                "depleted_upstreams": [{ "upstream": "minimax-main" }],
                "recommended_tier": "restricted"
            }),
        )
        .unwrap();
        let restricted_dec = evaluate_router_quota_throttling(Some(&restricted_snap));

        // 场景 A：#81 FallbackGroup 优先降档到 fallback_group 中的轻量健康模型
        let groups_with_fallback = vec![
            make_group(
                "coding-strong",
                &["MiniMax-M2.7", "glm-5"],
                FallbackPolicy::FallbackGroup,
                "fast-economy",
                &["tools"],
            ),
            make_group(
                "fast-economy",
                &["glm-4.5-air", "gpt-4o-mini"],
                FallbackPolicy::SameGroupOnly,
                "",
                &["fast"],
            ),
        ];
        let picked = select_low_priority_model(
            "MiniMax-M2.7",
            &restricted_dec,
            Some(&restricted_snap),
            &groups_with_fallback,
            &["glm-5".to_owned(), "glm-4.5-air".to_owned()],
            &[],
            &["MiniMax-M2.7".to_owned()],
            None,
        )
        .expect("should pick fallback_group lightweight model");
        assert_eq!(picked.model_id, "glm-4.5-air");
        assert!(picked.downgraded);
        assert_eq!(picked.reason, "capability_fallback_group:fast-economy");

        // 场景 B：#81 SameGroupOnly 优先选同组内未耗尽的健康成员
        let same_group_only = vec![make_group(
            "coding-strong",
            &["MiniMax-M2.7", "glm-5"],
            FallbackPolicy::SameGroupOnly,
            "",
            &["tools"],
        )];
        let picked_same = select_low_priority_model(
            "MiniMax-M2.7",
            &restricted_dec,
            Some(&restricted_snap),
            &same_group_only,
            &["glm-5".to_owned()],
            &[],
            &[],
            None,
        )
        .expect("should pick non-depleted same-group sibling");
        assert_eq!(picked_same.model_id, "glm-5");
        assert_eq!(picked_same.reason, "capability_same_group:coding-strong");

        // 场景 C：显式配置轻量模型优先于默认分组
        let picked_cfg = select_low_priority_model(
            "MiniMax-M2.7",
            &restricted_dec,
            Some(&restricted_snap),
            &same_group_only,
            &["glm-5".to_owned()],
            &[],
            &[],
            Some("deepseek-chat-mini"),
        )
        .expect("should honor configured lightweight model");
        assert_eq!(picked_cfg.model_id, "deepseek-chat-mini");
        assert_eq!(picked_cfg.reason, "configured_lightweight_model");

        // 场景 D：无能力分组时从 healthy_models 优先选轻量健康模型
        let picked_healthy = select_low_priority_model(
            "MiniMax-M2.7",
            &restricted_dec,
            Some(&restricted_snap),
            &[],
            &["claude-sonnet-4".to_owned(), "gpt-4o-mini".to_owned()],
            &[],
            &[],
            None,
        )
        .expect("should fall back to healthy lightweight model");
        assert_eq!(picked_healthy.model_id, "gpt-4o-mini");
        assert_eq!(picked_healthy.reason, "healthy_lightweight_fallback");

        // 场景 E：额度恢复正常态后不降档（返回 None，自动恢复原主模型）
        let normal_snap = parse_router_status_json(
            "http://127.0.0.1:20168",
            &json!({
                "alerts": [],
                "depleted_upstreams": [],
                "recommended_tier": "normal"
            }),
        )
        .unwrap();
        let normal_dec = evaluate_router_quota_throttling(Some(&normal_snap));
        assert!(select_low_priority_model(
            "MiniMax-M2.7",
            &normal_dec,
            Some(&normal_snap),
            &groups_with_fallback,
            &["glm-5".to_owned(), "glm-4.5-air".to_owned()],
            &[],
            &[],
            Some("deepseek-chat-mini"),
        )
        .is_none());
    }
}
