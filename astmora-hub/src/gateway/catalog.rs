//! OpenAI-compatible client catalog (`/v1/models`, `/v1/quota`) and single-flight live
//! upstream model discovery scanner.
//!
//! Replaces the old standalone `astmora-router/src/admin.rs` (3,242 lines) by keeping only
//! the client data-plane catalog endpoints and upstream model discovery logic, persisting
//! discovered catalogs atomically straight into Hub's `astmora-hub.db`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;

use crate::gateway::{
    accounts::{apply_grok_cli_headers, apply_openai_codex_headers, AccountStore},
    config::{AuthMode, HeaderProfile, Upstream},
    state::{EventLevel, GatewayState},
    translate::join_upstream_url,
};

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({ "ok": false, "error": "invalid or missing api key" })),
    )
        .into_response()
}

fn client_key_from_headers(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()))
}

#[derive(Deserialize, Default)]
pub struct ModelCatalogQuery {
    #[serde(default)]
    pub refresh: Option<String>,
}

impl ModelCatalogQuery {
    fn wants_refresh(&self) -> bool {
        self.refresh.as_deref().is_some_and(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "force"
            )
        })
    }
}

/// `GET /v1/models` — OpenAI-compatible list of currently routable public models.
pub async fn model_catalog(
    State(app): State<GatewayState>,
    Query(query): Query<ModelCatalogQuery>,
    headers: HeaderMap,
) -> Response {
    if client_key_from_headers(&headers)
        .and_then(|key| app.store.verify(key))
        .is_none()
    {
        return unauthorized();
    }

    if query.wants_refresh() {
        if let Err(error) = refresh_provider_models_if_stale(&app, Duration::from_secs(5)).await {
            tracing::warn!("on-demand /v1/models refresh failed: {error}");
        }
    } else {
        let interval_secs = app.cfg.read().unwrap().model_refresh_interval_secs;
        if interval_secs > 0 {
            let stale_after = Duration::from_secs(interval_secs.min(15));
            if !app.model_refresh.is_fresh(stale_after) {
                let bg = app.clone();
                tokio::spawn(async move {
                    if let Err(error) = refresh_provider_models_if_stale(&bg, stale_after).await {
                        tracing::warn!("background /v1/models refresh failed: {error}");
                    }
                });
            }
        }
    }

    let config = app.cfg.read().unwrap().clone();
    let mut models = BTreeMap::<String, String>::new();
    for entry in &config.model_catalog {
        if entry.provider.is_empty() || entry.id.contains('*') {
            continue;
        }
        if !crate::gateway::router::has_available_upstream(&config, &app.health, &entry.id) {
            continue;
        }
        models.insert(entry.id.clone(), entry.provider.clone());
    }

    let data: Vec<_> = models
        .into_iter()
        .map(|(id, owned_by)| {
            serde_json::json!({
                "id": id,
                "object": "model",
                "owned_by": owned_by
            })
        })
        .collect();
    Json(serde_json::json!({ "object": "list", "data": data })).into_response()
}

/// `GET /v1/quota` — client-authenticated self-usage & limits summary.
pub async fn client_quota(State(app): State<GatewayState>, headers: HeaderMap) -> Response {
    let Some(key) = client_key_from_headers(&headers) else {
        return unauthorized();
    };
    let Some(auth) = app.store.verify(key) else {
        return unauthorized();
    };
    let usage = app.store.key_usage(auth.key_id).unwrap_or_default();
    let listed = app
        .store
        .list_keys()
        .unwrap_or_default()
        .into_iter()
        .find(|k| k.id == auth.key_id);
    let month_requests = listed.as_ref().map(|k| k.total_count).unwrap_or(0);
    let month_tokens = listed.as_ref().map(|k| k.month_tokens).unwrap_or(0);
    Json(serde_json::json!({
        "ok": true,
        "key_name": listed.as_ref().map(|k| k.name.clone()).unwrap_or_default(),
        "period": "daily (UTC) / rolling 30 days",
        "limits": {
            "daily_requests": auth.daily_limit,
            "monthly_requests": auth.monthly_limit,
            "daily_tokens": auth.daily_token_limit,
            "monthly_tokens": auth.monthly_token_limit,
        },
        "usage": {
            "today_requests": usage.requests,
            "month_requests": month_requests,
            "today_tokens": usage.total_tokens,
            "month_tokens": month_tokens,
        },
        "remaining": {
            "daily_requests": auth.daily_limit.map(|l| (l - usage.requests).max(0)),
            "monthly_requests": auth.monthly_limit.map(|l| (l - month_requests).max(0)),
            "daily_tokens": auth.daily_token_limit.map(|l| (l - usage.total_tokens).max(0)),
            "monthly_tokens": auth.monthly_token_limit.map(|l| (l - month_tokens).max(0)),
        },
    }))
    .into_response()
}

fn same_model_set(left: &[String], right: &[String]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let set: HashSet<&str> = left.iter().map(String::as_str).collect();
    set.len() == left.len() && right.iter().all(|id| set.contains(id.as_str()))
}

/// Single-flight upstream model refresh when the previous scan is older than `min_age`.
pub async fn refresh_provider_models_if_stale(
    app: &GatewayState,
    min_age: Duration,
) -> anyhow::Result<bool> {
    if app.model_refresh.is_fresh(min_age) {
        return Ok(false);
    }
    let _scan_guard = app.model_refresh.lock().await;
    if app.model_refresh.is_fresh(min_age) {
        return Ok(false);
    }
    let (_, changed) = run_provider_model_scan_locked(app).await?;
    Ok(changed)
}

/// Immediately probes `/v1/models` on every unlocked upstream and persists changes to Hub SQLite.
pub async fn refresh_provider_models(app: &GatewayState) -> anyhow::Result<serde_json::Value> {
    let _scan_guard = app.model_refresh.lock().await;
    let (body, _) = run_provider_model_scan_locked(app).await?;
    Ok(body)
}

async fn run_provider_model_scan_locked(
    app: &GatewayState,
) -> anyhow::Result<(serde_json::Value, bool)> {
    let upstreams = app.cfg.read().unwrap().upstreams.clone();
    let scans = scan_upstream_models(&app.client, Arc::clone(&app.accounts), upstreams).await;
    let mut guard = app.cfg.write().unwrap();
    let mut next = guard.clone();
    for scan in &scans {
        if scan.error.is_some() {
            continue;
        }
        if let Some(upstream) = next
            .upstreams
            .iter_mut()
            .find(|upstream| upstream.name == scan.name)
        {
            if upstream.lock_models {
                continue;
            }
            if !same_model_set(&upstream.models, &scan.models) {
                upstream.models = scan.models.clone();
            }
        }
    }
    let previous_catalog = next.model_catalog.clone();
    let previous_routes = next.model_routes.clone();
    let previous_models: Vec<Vec<String>> = guard
        .upstreams
        .iter()
        .map(|upstream| upstream.models.clone())
        .collect();
    next.publish_models();
    let models_changed = next
        .upstreams
        .iter()
        .map(|upstream| upstream.models.clone())
        .collect::<Vec<_>>()
        != previous_models;
    let changed = models_changed
        || next.model_catalog != previous_catalog
        || next.model_routes != previous_routes;
    if changed {
        let prev_ids: BTreeSet<String> = previous_catalog
            .iter()
            .map(|entry| entry.id.clone())
            .collect();
        let next_ids: BTreeSet<String> = next
            .model_catalog
            .iter()
            .map(|entry| entry.id.clone())
            .collect();
        let added: Vec<String> = next_ids.difference(&prev_ids).cloned().collect();
        let removed: Vec<String> = prev_ids.difference(&next_ids).cloned().collect();
        next.validate()?;
        app.store.save_engine_config(&next)?;
        let total = next_ids.len();
        *guard = next;
        tracing::info!(
            "gateway model catalog updated: +{} {:?}, -{} {:?}",
            added.len(),
            added,
            removed.len(),
            removed
        );
        app.events.push(
            EventLevel::Info,
            "model_catalog_updated",
            "Model catalog updated",
            format!("+{} / -{} ({} total)", added.len(), removed.len(), total),
            Some("/models"),
            Some(serde_json::json!({
                "added": added,
                "removed": removed,
                "total": total,
            })),
        );
    }
    drop(guard);
    app.model_refresh.record_scan(changed);
    let providers: Vec<serde_json::Value> = scans
        .iter()
        .map(|scan| {
            serde_json::json!({
                "name": scan.name,
                "models": scan.models,
                "error": scan.error,
            })
        })
        .collect();
    Ok((
        serde_json::json!({
            "changed": changed,
            "providers": providers,
            "models": crate::gateway::list_public_models(app),
        }),
        changed,
    ))
}

struct ProviderScan {
    name: String,
    models: Vec<String>,
    error: Option<String>,
}

async fn scan_upstream_models(
    client: &reqwest::Client,
    accounts: Arc<AccountStore>,
    upstreams: Vec<Upstream>,
) -> Vec<ProviderScan> {
    let mut tasks = tokio::task::JoinSet::new();
    for (index, upstream) in upstreams.into_iter().enumerate() {
        let client = client.clone();
        let accounts = Arc::clone(&accounts);
        tasks.spawn(async move {
            let name = upstream.name.clone();
            let previous = upstream.models.clone();
            if !upstream.enabled || upstream.lock_models {
                return (
                    index,
                    ProviderScan {
                        name,
                        models: previous,
                        error: None,
                    },
                );
            }
            let scan = match fetch_upstream_model_ids(
                &client,
                &accounts,
                &upstream,
                Duration::from_secs(8),
            )
            .await
            {
                Ok(models) if models.is_empty() => ProviderScan {
                    name,
                    models: previous,
                    error: Some("provider returned no models".into()),
                },
                Ok(models) => ProviderScan {
                    name,
                    models,
                    error: None,
                },
                Err(error) => ProviderScan {
                    name,
                    models: previous,
                    error: Some(error),
                },
            };
            (index, scan)
        });
    }
    let mut rows = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        if let Ok(row) = joined {
            rows.push(row);
        }
    }
    rows.sort_by_key(|(index, _)| *index);
    rows.into_iter().map(|(_, scan)| scan).collect()
}

fn upstream_models_url(upstream: &Upstream) -> String {
    let path = upstream
        .models_path
        .clone()
        .unwrap_or_else(|| "/v1/models".into());
    let path = if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    };
    join_upstream_url(upstream.models_base(), &path)
}

pub(crate) async fn fetch_upstream_model_ids(
    client: &reqwest::Client,
    accounts: &AccountStore,
    upstream: &Upstream,
    timeout: Duration,
) -> Result<Vec<String>, String> {
    let url = upstream_models_url(upstream);
    let (token, account_id) = if let Some(path) = upstream.credential_path() {
        let issued = accounts
            .bearer(client, path, upstream.credential_account.as_deref())
            .await
            .map_err(|error| error.to_string())?;
        (issued.access_token, issued.account_id)
    } else {
        (upstream.api_key.clone(), String::new())
    };
    let mut request = client.get(url);
    request = if upstream.credential_path().is_some()
        || matches!(upstream.auth_mode, AuthMode::Bearer)
    {
        request.bearer_auth(&token)
    } else {
        request.header("x-api-key", &token)
    };
    if upstream.header_profile == HeaderProfile::GrokCli {
        request = apply_grok_cli_headers(request);
    }
    if upstream.header_profile == HeaderProfile::OpenAiCodex {
        request = apply_openai_codex_headers(request, &account_id);
    }
    if upstream.header_profile == HeaderProfile::Browser {
        request = request.header("user-agent", "astmora-hub/0.1");
    }
    if !upstream.anthropic_url.trim().is_empty()
        && upstream.models_base() == upstream.anthropic_url.trim()
    {
        request = request.header("anthropic-version", "2023-06-01");
    }
    let response = match tokio::time::timeout(timeout, request.send()).await {
        Ok(Ok(response)) => response,
        Ok(Err(error)) => return Err(format!("upstream models request failed: {error}")),
        Err(_) => return Err("upstream models request timed out".into()),
    };
    if !response.status().is_success() {
        return Err(format!("upstream models returned {}", response.status()));
    }
    let payload = response
        .json::<serde_json::Value>()
        .await
        .map_err(|_| "upstream models response was not JSON".to_string())?;
    Ok(unique_ids(parse_model_ids(&payload)))
}

fn unique_ids(ids: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.into_iter()
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

pub fn parse_model_ids(payload: &serde_json::Value) -> Vec<String> {
    let entries = payload
        .get("data")
        .or_else(|| payload.get("models"))
        .and_then(serde_json::Value::as_array);
    entries
        .into_iter()
        .flatten()
        .filter_map(|item| {
            item.get("id")
                .or_else(|| item.get("model"))
                .or_else(|| item.get("name"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openai_and_provider_model_catalog_shapes() {
        let openai = serde_json::json!({ "data": [{ "id": "gpt-4o" }, { "id": "deepseek-chat" }] });
        assert_eq!(parse_model_ids(&openai), vec!["gpt-4o", "deepseek-chat"]);

        let alt = serde_json::json!({ "models": [{ "model": "claude-sonnet-4" }, { "name": "glm-4.6" }] });
        assert_eq!(parse_model_ids(&alt), vec!["claude-sonnet-4", "glm-4.6"]);
    }
}
