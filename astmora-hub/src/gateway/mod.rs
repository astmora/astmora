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

/// Returns all currently routable public model IDs from the gateway config.
pub fn list_public_models(app: &GatewayState) -> Vec<String> {
    let cfg = app.cfg.read().unwrap();
    let mut out: Vec<String> = Vec::new();
    for route in &cfg.model_routes {
        if !route.public_model.trim().is_empty() && !out.contains(&route.public_model) {
            out.push(route.public_model.clone());
        }
    }
    for entry in &cfg.model_catalog {
        if !entry.id.trim().is_empty() && !out.contains(&entry.id) {
            out.push(entry.id.clone());
        }
    }
    for up in &cfg.upstreams {
        for m in &up.models {
            let trimmed = m.trim();
            if !trimmed.is_empty() && !trimmed.contains('*') && !out.iter().any(|x| x == trimmed) {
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
            let failures = health_map
                .get(&u.name)
                .map(|s| s.consecutive_failures)
                .unwrap_or(0);
            let hold = app.health.active_hold(&u.name);
            serde_json::json!({
                "name": u.name,
                "base_url": u.base_url,
                "generic_url": u.generic_url,
                "responses_url": u.responses_url,
                "anthropic_url": u.anthropic_url,
                "api_key_masked": if u.api_key.is_empty() { String::new() } else { config::redact_secret(&u.api_key) },
                "models": u.models,
                "auth_mode": u.auth_mode,
                "protocol": u.protocol,
                "priority": u.priority,
                "first_byte_timeout_ms": u.first_byte_timeout_ms,
                "cooldown_ms": u.cooldown_ms,
                "lock_models": u.lock_models,
                "exclusive": u.exclusive,
                "healthy": failures == 0 && hold.is_none(),
                "consecutive_failures": failures,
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

/// Atomically update embedded gateway upstreams and/or pricing and persist to Hub SQLite.
pub fn update_gateway_config(
    app: &GatewayState,
    upstreams: Option<Vec<UpstreamInput>>,
    pricing: Option<CreditsPricing>,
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
    next.validate()?;
    app.store.save_engine_config(&next)?;
    *app.cfg.write().unwrap() = next;
    Ok(serde_json::json!({
        "ok": true,
        "upstreams": sanitized_upstreams_json(app),
        "models": list_public_models(app),
        "pricing": pricing_config(app),
    }))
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

/// Recent persisted gateway requests & aggregate token/request totals for Hub Admin UI.
pub fn recent_requests_json(app: &GatewayState, limit: usize) -> serde_json::Value {
    let limit = limit.clamp(1, 200);
    let rows = app
        .store
        .list_requests(0, None, limit as i64)
        .unwrap_or_default();
    let (total_requests, total_input, total_output, total_tokens) =
        app.store.usage_totals(0).unwrap_or((0, 0, 0, 0));
    serde_json::json!({
        "requests": rows,
        "totals": {
            "requests": total_requests,
            "input_tokens": total_input,
            "output_tokens": total_output,
            "total_tokens": total_tokens,
        }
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
            let webhook = state.cfg.read().unwrap().quota_alerts.webhook.clone();
            if !transitions.is_empty() {
                if let Some(url) = webhook
                    .as_deref()
                    .map(str::trim)
                    .filter(|url| !url.is_empty())
                {
                    let payload = serde_json::json!({
                        "source": "astmora-hub-gateway",
                        "kind": "quota_alerts",
                        "alerts": alerts,
                    });
                    let _ = state
                        .client
                        .post(url)
                        .timeout(Duration::from_secs(5))
                        .json(&payload)
                        .send()
                        .await;
                }
            }
        }
    })
}
