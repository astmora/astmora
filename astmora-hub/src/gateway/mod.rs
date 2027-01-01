//! Native embedded AI model gateway & `web_search` aggregator inside `astmora-hub`.
//!
//! Shares Hub's single SQLite database (`astmora-hub.db`) for upstream/pricing configuration
//! (`hub_settings`), provisioned per-account keys (`gateway_api_keys`), and request usage logs
//! (`gateway_usage`), and settles Credits atomically in-process via [`pricing::BillingLedgerHook`].

pub mod accounts;
pub mod catalog;
pub mod config;
pub mod format;
pub mod grok_wire;
pub mod oauth;
pub mod pricing;
pub mod proxy;
pub mod quota;
pub mod quota_alert;
pub mod responses;
pub mod router;
pub mod state;
pub mod store;
pub mod translate;
pub mod upstream_hold;
pub mod web_search;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{Extensions, HeaderMap, Method, Uri};
use axum::response::Response;

use crate::gateway::{
    config::{GatewayEngineConfig, RoutingUpdate, UpstreamInput},
    pricing::{BillingLedgerHook, CreditsPricing},
    state::{EventLevel, GatewayState},
};

pub const MAX_BODY_BYTES: usize = 100 * 1024 * 1024;

/// Build a ready-to-mount [`GatewayState`] backed by Hub's shared SQLite database.
pub fn build_gateway_state(
    cfg: GatewayEngineConfig,
    key_seal_secret: String,
    store: Arc<store::Store>,
    billing_hook: Option<Arc<dyn BillingLedgerHook>>,
) -> anyhow::Result<GatewayState> {
    let client = reqwest::Client::builder()
        .pool_idle_timeout(Duration::from_secs(60))
        .build()?;
    Ok(GatewayState {
        cfg: Arc::new(RwLock::new(cfg)),
        key_seal_secret,
        health: Arc::new(router::Health::default()),
        log: Arc::new(router::RequestLog::new(500)),
        store,
        client,
        accounts: Arc::new(accounts::AccountStore::new()),
        oauth: Arc::new(oauth::OauthLogin::new()),
        model_refresh: Arc::new(state::ModelRefreshState::default()),
        events: Arc::new(state::EventLog::new(60)),
        quotas: Arc::new(quota::QuotaCache::new()),
        quota_guard: Arc::new(quota_alert::QuotaGuard::new()),
        billing_hook,
    })
}

/// Handler wrapper for embedded client proxy routes; extracts `ConnectInfo` from extensions
/// when present (live TCP listener) and falls back to loopback in `oneshot` tests.
async fn proxy_entry(
    State(app): State<GatewayState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    extensions: Extensions,
    body: Bytes,
) -> Response {
    let addr = extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| *addr)
        .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 0)));
    proxy::handle(State(app), method, uri, headers, body, addr).await
}

/// Mountable OpenAI/Anthropic/Astmora client gateway routes on Hub's HTTP port.
/// Uses explicit `/v1/*` paths so it never shadows Hub's `/api/v1/*`, `/admin/*`, or `/health`.
pub fn client_gateway_routes(state: GatewayState) -> axum::Router {
    axum::Router::new()
        .route("/v1/models", axum::routing::get(catalog::model_catalog))
        .route("/v1/quota", axum::routing::get(catalog::client_quota))
        .route(
            "/v1/web_search",
            axum::routing::post(web_search::handle_search),
        )
        .route(
            "/v1/web_search/providers",
            axum::routing::get(web_search::list_providers),
        )
        .route("/v1/chat/completions", axum::routing::post(proxy_entry))
        .route("/v1/responses", axum::routing::post(proxy_entry))
        .route("/v1/messages", axum::routing::post(proxy_entry))
        .route("/v1/embeddings", axum::routing::post(proxy_entry))
        .layer(axum::extract::DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(state)
}

/// Returns all currently routable & healthy public model IDs from the gateway config.
/// Models whose candidate upstreams are all disabled, held (quota/ban), or cooling down are
/// automatically excluded so clients never see dead models.
pub fn list_public_models(app: &GatewayState) -> Vec<String> {
    let cfg = app.cfg.read().unwrap();
    let mut out: Vec<String> = Vec::new();
    for route in &cfg.model_routes {
        if !route.public_model.trim().is_empty()
            && router::has_available_upstream(&cfg, &app.health, &route.public_model)
            && !out.contains(&route.public_model)
        {
            out.push(route.public_model.clone());
        }
    }
    for entry in &cfg.model_catalog {
        if !entry.id.trim().is_empty()
            && router::has_available_upstream(&cfg, &app.health, &entry.id)
            && !out.contains(&entry.id)
        {
            out.push(entry.id.clone());
        }
    }
    for up in &cfg.upstreams {
        if !up.enabled {
            continue;
        }
        for m in &up.models {
            let trimmed = m.trim();
            if !trimmed.is_empty()
                && !trimmed.contains('*')
                && !up.is_model_excluded(trimmed)
                && router::has_available_upstream(&cfg, &app.health, trimmed)
                && !out.iter().any(|x| x == trimmed)
            {
                out.push(trimmed.to_owned());
            }
        }
    }
    out
}

/// Redacted view of configured upstreams for Hub Admin UI.
pub fn sanitized_upstreams_json(app: &GatewayState) -> Vec<serde_json::Value> {
    let cfg = app.cfg.read().unwrap();
    let health_map: HashMap<String, router::UpstreamState> =
        app.health.snapshot().into_iter().collect();
    cfg.upstreams
        .iter()
        .map(|u| {
            let st = health_map.get(&u.name);
            let failures = st.map(|s| s.consecutive_failures).unwrap_or(0);
            let last_latency_ms = st.and_then(|s| s.last_latency_ms);
            let hold = app.health.active_hold(&u.name);
            let cooling = app.health.in_cooldown(&u.name);
            serde_json::json!({
                "name": u.name,
                "base_url": u.base_url,
                "generic_url": u.generic_url,
                "responses_url": u.responses_url,
                "anthropic_url": u.anthropic_url,
                "api_key_masked": if u.api_key.is_empty() { String::new() } else { config::redact_secret(&u.api_key) },
                "models": u.models,
                "exclude_models": u.exclude_models,
                "models_path": u.models_path,
                "auth_mode": u.auth_mode,
                "protocol": u.protocol,
                "header_profile": u.header_profile,
                "priority": u.priority,
                "first_byte_timeout_ms": u.first_byte_timeout_ms,
                "cooldown_ms": u.cooldown_ms,
                "credential": u.credential,
                "credential_account": u.credential_account,
                "lock_models": u.lock_models,
                "exclusive": u.exclusive,
                "enabled": u.enabled,
                "quota": u.quota,
                "healthy": u.enabled && failures == 0 && hold.is_none() && !cooling,
                "cooling": cooling,
                "consecutive_failures": failures,
                "last_latency_ms": last_latency_ms,
                "hold": hold.is_some(),
                "hold_status": hold,
            })
        })
        .collect()
}

/// Current gateway Credits pricing configuration.
pub fn pricing_config(app: &GatewayState) -> CreditsPricing {
    app.cfg.read().unwrap().pricing.clone()
}

/// Atomically update embedded gateway upstreams, pricing, and/or alert webhook and persist to Hub SQLite.
pub fn update_gateway_config(
    app: &GatewayState,
    upstreams: Option<Vec<UpstreamInput>>,
    pricing: Option<CreditsPricing>,
    alert_webhook: Option<String>,
) -> anyhow::Result<serde_json::Value> {
    let mut next = app.cfg.read().unwrap().clone();
    if let Some(upstreams) = upstreams {
        next.apply_routing(RoutingUpdate { upstreams })?;
    }
    if let Some(pricing) = pricing {
        next.pricing.default_input_credits_per_1k = pricing.default_input_credits_per_1k;
        next.pricing.default_output_credits_per_1k = pricing.default_output_credits_per_1k;
        next.pricing.web_search_credits = pricing.web_search_credits;
        next.pricing.model_pricing = pricing.model_pricing;
    }
    if let Some(raw_hook) = alert_webhook {
        let trimmed = raw_hook.trim();
        next.quota_alerts.webhook = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        };
    }
    next.validate()?;
    app.store.save_engine_config(&next)?;
    let saved_hook = next.quota_alerts.webhook.clone();
    *app.cfg.write().unwrap() = next;
    Ok(serde_json::json!({
        "ok": true,
        "upstreams": sanitized_upstreams_json(app),
        "models": list_public_models(app),
        "pricing": pricing_config(app),
        "alert_webhook": saved_hook,
    }))
}

/// Resolve the configured gateway alert webhook URL (`quota_alerts.webhook` or env fallback).
pub fn resolve_alert_webhook_url(app: &GatewayState) -> Option<String> {
    let configured = app
        .cfg
        .read()
        .unwrap()
        .quota_alerts
        .webhook
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(ToOwned::to_owned);
    if configured.is_some() {
        return configured;
    }
    std::env::var("ASTMORA_HUB_ALERT_WEBHOOK_URL")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
}

/// Format an alert payload compatible with Feishu/Lark, Slack, Discord, and generic JSON webhooks.
pub fn build_webhook_payload(
    url: &str,
    kind: &str,
    level: &str,
    title: &str,
    detail: &str,
    meta: serde_json::Value,
) -> serde_json::Value {
    let line = format!("[Astmora Hub][{}] {} — {}", level.to_uppercase(), title, detail);
    let url_l = url.to_ascii_lowercase();
    if url_l.contains("feishu.cn") || url_l.contains("larksuite.com") {
        return serde_json::json!({
            "msg_type": "text",
            "content": { "text": line },
        });
    }
    serde_json::json!({
        "source": "astmora-hub-gateway",
        "kind": kind,
        "level": level,
        "title": title,
        "detail": detail,
        "text": line,
        "content": line,
        "meta": meta,
    })
}

/// Fire-and-forget operational webhook alert for upstream hold/cooldown/recovery/quota transitions.
pub fn dispatch_alert_webhook(
    app: &GatewayState,
    kind: &str,
    level: &str,
    title: &str,
    detail: &str,
    meta: serde_json::Value,
) {
    let Some(url) = resolve_alert_webhook_url(app) else {
        return;
    };
    let payload = build_webhook_payload(&url, kind, level, title, detail, meta);
    let client = app.client.clone();
    let kind_owned = kind.to_owned();
    tokio::spawn(async move {
        match client
            .post(&url)
            .timeout(Duration::from_secs(5))
            .json(&payload)
            .send()
            .await
        {
            Ok(resp) if !resp.status().is_success() => {
                tracing::warn!(kind = %kind_owned, status = %resp.status(), "gateway alert webhook returned non-2xx");
            }
            Err(err) => {
                tracing::warn!(kind = %kind_owned, error = %err, "gateway alert webhook post failed");
            }
            _ => {}
        }
    });
}

/// Send a synchronous test alert webhook so Hub admins can verify delivery immediately.
pub async fn send_test_alert_webhook(
    app: &GatewayState,
    url_override: Option<&str>,
) -> anyhow::Result<u16> {
    let url = url_override
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| resolve_alert_webhook_url(app))
        .ok_or_else(|| anyhow::anyhow!("未配置告警 Webhook URL"))?;
    anyhow::ensure!(
        url.starts_with("http://") || url.starts_with("https://"),
        "Webhook URL 必须以 http:// 或 https:// 开头"
    );
    let payload = build_webhook_payload(
        &url,
        "alert_test",
        "info",
        "Astmora Hub 网关告警通道测试",
        "这是一条测试告警通知，表示熔断/冷却/额度告警推送通道连通正常。",
        serde_json::json!({ "test": true }),
    );
    let resp = app
        .client
        .post(&url)
        .timeout(Duration::from_secs(8))
        .json(&payload)
        .send()
        .await?;
    let status = resp.status().as_u16();
    if !resp.status().is_success() {
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!("Webhook 返回 HTTP {status}: {}", body.chars().take(200).collect::<String>());
    }
    Ok(status)
}

/// Import a legacy standalone `astmora-router` `config.yaml` into Hub's SQLite gateway engine.
/// When `merge` is true, upstreams with new names are appended and matching names are updated;
/// when `merge` is false, the imported upstreams & routes replace the current config.
pub fn import_legacy_yaml(
    app: &GatewayState,
    raw_yaml: &str,
    merge: bool,
) -> anyhow::Result<serde_json::Value> {
    let imported = GatewayEngineConfig::from_legacy_yaml(raw_yaml)?;
    let mut next = if merge {
        let mut current = app.cfg.read().unwrap().clone();
        for up in imported.upstreams {
            if let Some(existing) = current.upstreams.iter_mut().find(|u| u.name == up.name) {
                *existing = up;
            } else {
                current.upstreams.push(up);
            }
        }
        for route in imported.model_routes {
            current
                .model_routes
                .retain(|r| r.public_model != route.public_model);
            current.model_routes.push(route);
        }
        if !imported.pricing.is_default() {
            current.pricing = imported.pricing;
        }
        current
    } else {
        imported
    };
    next.publish_models();
    next.validate()?;
    app.store.save_engine_config(&next)?;
    let imported_upstreams = next.upstreams.len();
    let imported_routes = next.model_routes.len();
    *app.cfg.write().unwrap() = next;
    Ok(serde_json::json!({
        "ok": true,
        "imported_upstreams": imported_upstreams,
        "imported_routes": imported_routes,
        "upstreams": sanitized_upstreams_json(app),
        "models": list_public_models(app),
        "pricing": pricing_config(app),
    }))
}

/// Trigger an immediate upstream model discovery scan.
pub async fn scan_models(app: &GatewayState) -> anyhow::Result<serde_json::Value> {
    let report = catalog::refresh_provider_models(app).await?;
    Ok(serde_json::json!({
        "ok": true,
        "report": report,
        "upstreams": sanitized_upstreams_json(app),
        "models": list_public_models(app),
    }))
}

/// Probe `/v1/models` for a draft upstream form before saving.
pub async fn probe_draft_upstream_models(
    app: &GatewayState,
    input: UpstreamInput,
) -> anyhow::Result<Vec<String>> {
    let preview = app.cfg.read().unwrap().preview_upstream(input)?;
    catalog::fetch_upstream_model_ids(&app.client, &app.accounts, &preview, Duration::from_secs(10))
        .await
        .map_err(|e| anyhow::anyhow!(e))
}

/// Pin, update, or clear an explicit multi-hop failover/round-robin route for `public_model`.
pub fn set_model_route(
    app: &GatewayState,
    public_model: &str,
    hops: Vec<(String, String)>,
    strategy: config::RouteStrategy,
) -> anyhow::Result<serde_json::Value> {
    let model = public_model.trim();
    anyhow::ensure!(!model.is_empty(), "model name must not be empty");
    let mut next = app.cfg.read().unwrap().clone();
    next.model_routes.retain(|r| r.public_model != model);
    if !hops.is_empty() {
        let refs: Vec<(&str, &str)> = hops
            .iter()
            .map(|(up, m)| (up.as_str(), m.as_str()))
            .collect();
        next.model_routes
            .push(config::ModelRoute::chain(model, &refs, strategy));
    }
    next.publish_models();
    next.validate()?;
    app.store.save_engine_config(&next)?;
    let routes = next.model_routes.clone();
    let catalog = next.model_catalog.clone();
    *app.cfg.write().unwrap() = next;
    Ok(serde_json::json!({
        "ok": true,
        "model_routes": routes,
        "model_catalog": catalog,
        "models": list_public_models(app),
    }))
}

/// Toggle an upstream's `enabled` flag without deleting its configuration or routes.
/// Re-enabling clears any previous hold/cooldown immediately.
pub fn toggle_upstream_enabled(
    app: &GatewayState,
    name: &str,
    enabled: bool,
) -> anyhow::Result<serde_json::Value> {
    let target = name.trim();
    let mut next = app.cfg.read().unwrap().clone();
    let upstream = next
        .upstreams
        .iter_mut()
        .find(|u| u.name == target)
        .ok_or_else(|| anyhow::anyhow!("upstream '{target}' not found"))?;
    upstream.enabled = enabled;
    next.publish_models();
    next.validate()?;
    app.store.save_engine_config(&next)?;
    let catalog = next.model_catalog.clone();
    *app.cfg.write().unwrap() = next;
    if enabled {
        app.health.clear_health(target);
    }
    Ok(serde_json::json!({
        "ok": true,
        "name": target,
        "enabled": enabled,
        "upstreams": sanitized_upstreams_json(app),
        "models": list_public_models(app),
        "model_catalog": catalog,
    }))
}

/// Send a minimal live inference probe (`max_tokens: 1`) against a single configured upstream.
/// - On 2xx: marks upstream healthy & records latency (clearing any previous hold/cooldown).
/// - On 401/402/403/quota-exhausted: holds upstream so dead models are auto-excluded from `/v1/models`.
/// - On other errors: records failure and returns structured diagnostic details.
pub async fn test_upstream_health(
    app: &GatewayState,
    name: &str,
    model_override: Option<&str>,
) -> anyhow::Result<serde_json::Value> {
    let cfg = app.cfg.read().unwrap().clone();
    let upstream = cfg
        .upstreams
        .iter()
        .find(|u| u.name == name.trim())
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("upstream '{}' not found", name.trim()))?;

    let probe_model = model_override
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_string)
        .or_else(|| {
            upstream
                .models
                .iter()
                .find(|m| !m.trim().is_empty() && !m.contains('*') && !upstream.is_model_excluded(m))
                .cloned()
        })
        .or_else(|| {
            cfg.model_routes
                .iter()
                .flat_map(|r| r.hop_list())
                .find(|h| h.upstream == upstream.name)
                .map(|h| h.model)
        })
        .unwrap_or_else(|| "gpt-4o-mini".to_string());

    let dispatch = upstream
        .dispatch(config::EndpointKind::Generic)
        .ok_or_else(|| anyhow::anyhow!("upstream '{}' has no usable endpoint URL", upstream.name))?;

    let started = std::time::Instant::now();
    let (token, account_id) = if let Some(path) = upstream.credential_path() {
        match app
            .accounts
            .bearer(&app.client, path, upstream.credential_account.as_deref())
            .await
        {
            Ok(issued) => (issued.access_token, issued.account_id),
            Err(err) => {
                let latency_ms = started.elapsed().as_millis() as u64;
                app.health
                    .hold(&upstream.name, upstream_hold::BAN_HOLD, 401);
                return Ok(serde_json::json!({
                    "ok": false,
                    "upstream": upstream.name,
                    "model": probe_model,
                    "status": 401,
                    "latency_ms": latency_ms,
                    "held": true,
                    "error": format!("OAuth 凭证刷新失败: {err}"),
                }));
            }
        }
    } else {
        (upstream.api_key.clone(), String::new())
    };

    let (path, payload, is_anthropic) = match dispatch.protocol {
        config::Protocol::Anthropic => (
            "/v1/messages",
            serde_json::json!({
                "model": probe_model,
                "max_tokens": 1,
                "messages": [{"role": "user", "content": "hi"}]
            }),
            true,
        ),
        config::Protocol::Responses => (
            "/v1/responses",
            serde_json::json!({
                "model": probe_model,
                "input": "hi",
                "max_output_tokens": 16
            }),
            false,
        ),
        config::Protocol::OpenAi => (
            "/v1/chat/completions",
            serde_json::json!({
                "model": probe_model,
                "max_tokens": 1,
                "messages": [{"role": "user", "content": "hi"}]
            }),
            false,
        ),
    };

    let url = translate::join_upstream_url(&dispatch.base_url, path);
    let mut req = app.client.post(&url).json(&payload);
    req = if upstream.credential_path().is_some()
        || matches!(upstream.auth_mode, config::AuthMode::Bearer)
    {
        req.bearer_auth(&token)
    } else {
        req.header("x-api-key", &token)
    };
    if is_anthropic {
        req = req.header("anthropic-version", "2023-06-01");
    }
    match upstream.header_profile {
        config::HeaderProfile::GrokCli => {
            req = accounts::apply_grok_cli_headers(req);
        }
        config::HeaderProfile::OpenAiCodex => {
            req = accounts::apply_openai_codex_headers(req, &account_id);
        }
        config::HeaderProfile::Browser => {
            req = req.header("user-agent", "astmora-hub/0.1");
        }
        config::HeaderProfile::None => {}
    }

    let timeout = Duration::from_secs(12);
    match tokio::time::timeout(timeout, req.send()).await {
        Ok(Ok(resp)) => {
            let status = resp.status().as_u16();
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(upstream_hold::parse_retry_after);
            let body = resp.bytes().await.unwrap_or_default();
            let latency_ms = started.elapsed().as_millis() as u64;
            if (200..300).contains(&status) {
                app.health.record_success(&upstream.name, latency_ms);
                Ok(serde_json::json!({
                    "ok": true,
                    "upstream": upstream.name,
                    "model": probe_model,
                    "status": status,
                    "latency_ms": latency_ms,
                    "held": false,
                }))
            } else {
                let snippet: String = String::from_utf8_lossy(&body)
                    .replace('\n', " ")
                    .chars()
                    .take(200)
                    .collect();
                let held = if let Some(decision) =
                    upstream_hold::classify(status, retry_after, &body)
                {
                    app.health.hold(&upstream.name, decision.duration, status);
                    true
                } else if status == 401 {
                    app.health
                        .hold(&upstream.name, upstream_hold::BAN_HOLD, 401);
                    true
                } else {
                    app.health.record_failure(
                        &upstream.name,
                        Duration::from_millis(upstream.cooldown_ms),
                    );
                    false
                };
                Ok(serde_json::json!({
                    "ok": false,
                    "upstream": upstream.name,
                    "model": probe_model,
                    "status": status,
                    "latency_ms": latency_ms,
                    "held": held,
                    "error": if snippet.is_empty() { format!("HTTP {status}") } else { format!("HTTP {status}: {snippet}") },
                }))
            }
        }
        Ok(Err(err)) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            app.health.record_failure(
                &upstream.name,
                Duration::from_millis(upstream.cooldown_ms),
            );
            Ok(serde_json::json!({
                "ok": false,
                "upstream": upstream.name,
                "model": probe_model,
                "status": null,
                "latency_ms": latency_ms,
                "held": false,
                "error": format!("连接失败: {err}"),
            }))
        }
        Err(_) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            app.health.record_failure(
                &upstream.name,
                Duration::from_millis(upstream.cooldown_ms),
            );
            Ok(serde_json::json!({
                "ok": false,
                "upstream": upstream.name,
                "model": probe_model,
                "status": null,
                "latency_ms": latency_ms,
                "held": false,
                "error": "探活超时（>12s）",
            }))
        }
    }
}

/// Query live upstream quota snapshots + local token usage + active alerts.
pub async fn upstream_quotas_json(app: &GatewayState, force_refresh: bool) -> serde_json::Value {
    let cfg = app.cfg.read().unwrap().clone();
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let since_30d = now_unix.saturating_sub(30 * 86400);
    let local_usage: HashMap<String, store::UpstreamUsage> = app
        .store
        .upstream_usage_totals(since_30d)
        .unwrap_or_default()
        .into_iter()
        .map(|u| (u.upstream.clone(), u))
        .collect();

    let health_map: HashMap<String, router::UpstreamState> =
        app.health.snapshot().into_iter().collect();
    let now_inst = std::time::Instant::now();
    let fetched = futures_util::future::join_all(cfg.upstreams.iter().map(|u| async move {
        if !u.enabled {
            return (u, None, None, None);
        }
        let plan = quota::plan_for(u);
        let (snapshot, error) =
            quota::fetch_upstream_quota(&app.client, &app.quotas, u, force_refresh).await;
        (u, plan.provider, snapshot, error)
    }))
    .await;

    let mut rows = Vec::with_capacity(fetched.len());
    for (u, provider, snapshot, error) in fetched {
        let level = quota_alert::classify(snapshot.as_ref(), &cfg.quota_alerts);
        let hold_status = app.health.active_hold(&u.name);
        let cooling = health_map
            .get(&u.name)
            .and_then(|s| s.cooldown_until)
            .is_some_and(|until| now_inst < until);
        let label = if !u.enabled {
            "disabled"
        } else {
            quota::status_label(
                provider.is_some(),
                snapshot.as_ref(),
                hold_status.is_some(),
                cooling,
                error.as_deref(),
            )
        };
        let local = local_usage.get(&u.name);
        rows.push(serde_json::json!({
            "upstream": u.name,
            "base_url": u.base_url,
            "priority": u.priority,
            "enabled": u.enabled,
            "provider": provider.map(|p| p.as_str()),
            "status": label,
            "alert_level": level.as_str(),
            "hold": hold_status.is_some(),
            "hold_status": hold_status,
            "snapshot": snapshot.as_ref().map(|s| s.to_json()),
            "error": error,
            "local_30d": local,
        }));
    }
    let (alerts, depleted_upstreams, recommended_tier) = quota_alert::alerts_summary(app);
    serde_json::json!({
        "upstreams": rows,
        "alerts": alerts,
        "depleted_upstreams": depleted_upstreams,
        "recommended_tier": recommended_tier,
    })
}

/// Live upstream health / alerts / recommended_tier status snapshot.
pub fn status_snapshot_json(app: &GatewayState) -> serde_json::Value {
    let cfg = app.cfg.read().unwrap().clone();
    let health_map: HashMap<String, router::UpstreamState> =
        app.health.snapshot().into_iter().collect();
    let upstreams: Vec<serde_json::Value> = cfg
        .upstreams
        .iter()
        .map(|u| {
            let failures = health_map
                .get(&u.name)
                .map(|s| s.consecutive_failures)
                .unwrap_or(0);
            let hold = app.health.active_hold(&u.name);
            serde_json::json!({
                "name": u.name,
                "base_url": u.base_url,
                "priority": u.priority,
                "models_count": u.models.len(),
                "healthy": failures == 0 && hold.is_none(),
                "consecutive_failures": failures,
                "hold": hold.is_some(),
                "hold_status": hold,
            })
        })
        .collect();
    let active = app.quota_guard.active();
    let alerts: Vec<serde_json::Value> = active
        .iter()
        .map(|(upstream, level)| {
            serde_json::json!({
                "upstream": upstream,
                "level": level.as_str(),
            })
        })
        .collect();
    let depleted_upstreams: Vec<String> = active
        .iter()
        .filter(|(_, level)| *level == quota_alert::AlertLevel::Exhausted)
        .map(|(upstream, _)| upstream.clone())
        .collect();
    let recommended_tier = if active.iter().any(|(_, level)| {
        matches!(
            level,
            quota_alert::AlertLevel::Exhausted | quota_alert::AlertLevel::Critical
        )
    }) {
        "restricted"
    } else if !active.is_empty() {
        "tight"
    } else {
        "normal"
    };
    serde_json::json!({
        "upstreams": upstreams,
        "models_count": list_public_models(app).len(),
        "alerts": alerts,
        "depleted_upstreams": depleted_upstreams,
        "recommended_tier": recommended_tier,
    })
}

/// Recent persisted gateway requests & aggregate token/request summaries for Hub Admin UI.
pub fn recent_requests_json(
    app: &GatewayState,
    limit: usize,
    before_id: Option<i64>,
    since: i64,
) -> serde_json::Value {
    let limit = limit.clamp(1, 200);
    let mut rows = app
        .store
        .list_requests(since, before_id, (limit + 1) as i64)
        .unwrap_or_default();
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    for row in &mut rows {
        if row.failover_from.as_deref() == Some(row.upstream.as_str()) {
            row.failover_from = None;
        }
    }
    let (total_requests, total_input, total_output, total_tokens) =
        app.store.usage_totals(since).unwrap_or((0, 0, 0, 0));
    let failed_requests = app.store.usage_error_count(since).unwrap_or(0);
    let fmt_usage = |by: &str| -> Vec<serde_json::Value> {
        app.store
            .usage_summary(by, since)
            .unwrap_or_default()
            .into_iter()
            .map(|r| {
                serde_json::json!({
                    "dim": r.dim,
                    "requests": r.requests,
                    "avg_latency_ms": if r.requests > 0 { r.latency_sum / r.requests } else { 0 },
                    "input_tokens": r.input_tokens,
                    "output_tokens": r.output_tokens,
                    "total_tokens": r.total_tokens,
                })
            })
            .collect()
    };
    serde_json::json!({
        "requests": rows,
        "has_more": has_more,
        "totals": {
            "requests": total_requests,
            "failed_requests": failed_requests,
            "input_tokens": total_input,
            "output_tokens": total_output,
            "total_tokens": total_tokens,
        },
        "by_model": fmt_usage("model"),
        "by_upstream": fmt_usage("upstream"),
        "by_key": fmt_usage("key"),
    })
}

/// Spawn background model refresher and quota patroller tasks (returned handles aborted on Hub shutdown).
pub fn spawn_background_tasks(
    state: GatewayState,
) -> (tokio::task::JoinHandle<()>, tokio::task::JoinHandle<()>) {
    (
        spawn_model_refresher(state.clone()),
        spawn_quota_patroller(state),
    )
}

fn spawn_model_refresher(state: GatewayState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if !state.cfg.read().unwrap().upstreams.is_empty() {
            match catalog::refresh_provider_models(&state).await {
                Ok(report) => {
                    let count = report
                        .get("providers")
                        .and_then(|value| value.as_array())
                        .map(|providers| providers.len())
                        .unwrap_or(0);
                    tracing::info!("hub gateway scanned models from {count} providers");
                }
                Err(error) => tracing::warn!("gateway provider model scan failed: {error}"),
            }
        }
        loop {
            let interval_secs = state.cfg.read().unwrap().model_refresh_interval_secs;
            if interval_secs == 0 {
                tokio::time::sleep(Duration::from_secs(30)).await;
                continue;
            }
            let sleep_secs = interval_secs.clamp(5, 3600);
            tokio::time::sleep(Duration::from_secs(sleep_secs)).await;
            if state.cfg.read().unwrap().upstreams.is_empty() {
                continue;
            }
            let current_interval = state.cfg.read().unwrap().model_refresh_interval_secs;
            if current_interval == 0 {
                continue;
            }
            let min_age = Duration::from_secs(current_interval.clamp(5, 3600).saturating_sub(1));
            if let Err(error) = catalog::refresh_provider_models_if_stale(&state, min_age).await {
                tracing::warn!("periodic gateway provider model refresh failed: {error}");
            }
        }
    })
}

fn spawn_quota_patroller(state: GatewayState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let interval_secs = state.cfg.read().unwrap().quota_alerts.interval_secs;
            if interval_secs == 0 {
                tokio::time::sleep(Duration::from_secs(30)).await;
                continue;
            }
            let sleep_secs = interval_secs.clamp(30, 3600);
            tokio::time::sleep(Duration::from_secs(sleep_secs)).await;
            if state.cfg.read().unwrap().upstreams.is_empty() {
                continue;
            }
            let (alerts, transitions) = quota_alert::patrol(&state).await;
            for transition in &transitions {
                let level = match transition.to {
                    quota_alert::AlertLevel::Exhausted | quota_alert::AlertLevel::Critical => {
                        EventLevel::Error
                    }
                    _ => EventLevel::Warning,
                };
                state.events.push(
                    level,
                    transition.kind,
                    format!("Quota alert: {}", transition.upstream),
                    format!("{} -> {}", transition.from.as_str(), transition.to.as_str()),
                    Some("/quotas"),
                    Some(serde_json::json!({
                        "upstream": transition.upstream,
                        "from": transition.from.as_str(),
                        "to": transition.to.as_str(),
                    })),
                );
            }
            if !transitions.is_empty() {
                if let Some(url) = resolve_alert_webhook_url(&state) {
                    let summary = transitions
                        .iter()
                        .map(|t| format!("{}: {} -> {}", t.upstream, t.from.as_str(), t.to.as_str()))
                        .collect::<Vec<_>>()
                        .join("; ");
                    let payload = build_webhook_payload(
                        &url,
                        "quota_alerts",
                        "warning",
                        "上游额度预警状态变化",
                        &summary,
                        serde_json::json!({ "alerts": alerts }),
                    );
                    let _ = state
                        .client
                        .post(&url)
                        .timeout(Duration::from_secs(5))
                        .json(&payload)
                        .send()
                        .await;
                }
            }
        }
    })
}
