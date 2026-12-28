use astmora_mesh::proto::{BillingGatewayDto, BillingMode, HubBellEvent};
use axum::{
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    auth::{
        authenticate_device_signature, authenticate_session, constant_time_eq_secret,
        extract_bearer_token,
    },
    billing_http::{resolve_account_entitlement, resolve_billing_config},
    http::{path_and_query_from_req, ApiError, AppState, ClientIp},
    mesh_groups_http::verify_hub_admin_key,
    store::{AccountGatewayKeyRecord, GatewayBridgeConfig},
};

fn mask_secret(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.len() <= 8 {
        return "***".to_owned();
    }
    format!("{}***{}", &trimmed[..4], &trimmed[trimmed.len() - 4..])
}

fn keeps_existing_secret(submitted: &str, existing: &str) -> bool {
    let s = submitted.trim();
    s.is_empty() || s == "***" || (!existing.is_empty() && s == mask_secret(existing))
}

pub fn default_gateway_config_from_env() -> GatewayBridgeConfig {
    let router_url = std::env::var("ASTMORA_HUB_ROUTER_URL")
        .unwrap_or_default()
        .trim()
        .trim_end_matches('/')
        .to_owned();
    let router_public_url = std::env::var("ASTMORA_HUB_ROUTER_PUBLIC_URL")
        .unwrap_or_default()
        .trim()
        .trim_end_matches('/')
        .to_owned();
    let router_admin_token = std::env::var("ASTMORA_HUB_ROUTER_ADMIN_TOKEN")
        .unwrap_or_default()
        .trim()
        .to_owned();
    let internal_token = std::env::var("ASTMORA_HUB_ROUTER_INTERNAL_TOKEN")
        .unwrap_or_default()
        .trim()
        .to_owned();
    let default_model = std::env::var("ASTMORA_HUB_GATEWAY_DEFAULT_MODEL")
        .unwrap_or_default()
        .trim()
        .to_owned();
    let models = std::env::var("ASTMORA_HUB_GATEWAY_MODELS")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let enabled = !router_url.is_empty() && !router_admin_token.is_empty();
    GatewayBridgeConfig {
        enabled,
        router_url: router_url.clone(),
        router_public_url: if router_public_url.is_empty() {
            router_url
        } else {
            router_public_url
        },
        router_admin_token,
        internal_token,
        default_model,
        models,
    }
}

pub async fn resolve_gateway_config(state: &AppState) -> GatewayBridgeConfig {
    state
        .store
        .get_gateway_bridge_config(&state.default_gateway)
        .await
        .unwrap_or_else(|_| state.default_gateway.clone())
}

#[derive(Debug, Deserialize)]
struct RouterProvisionResp {
    key: RouterProvisionKeyMeta,
    plaintext: String,
}

#[derive(Debug, Deserialize)]
struct RouterProvisionKeyMeta {
    id: i64,
    #[serde(default)]
    key_prefix: String,
}

async fn provision_router_key(
    http: &reqwest::Client,
    cfg: &GatewayBridgeConfig,
    account_id: &str,
    account_label: &str,
    depleted: bool,
) -> Result<AccountGatewayKeyRecord, String> {
    let url = format!(
        "{}/api/admin/keys/provision",
        cfg.router_url.trim_end_matches('/')
    );
    let resp = http
        .post(&url)
        .header("X-Admin-Token", cfg.router_admin_token.trim())
        .timeout(std::time::Duration::from_secs(10))
        .json(&json!({
            "account_id": account_id,
            "name": account_label,
            "credits_depleted": depleted,
        }))
        .send()
        .await
        .map_err(|e| format!("router provision request failed: {e}"))?;
    if !resp.status().is_success() {
        let st = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("router provision returned HTTP {st}: {body}"));
    }
    let parsed: RouterProvisionResp = resp
        .json()
        .await
        .map_err(|e| format!("invalid router provision response: {e}"))?;
    let key_prefix = if parsed.key.key_prefix.is_empty() {
        parsed.plaintext.chars().take(12).collect()
    } else {
        parsed.key.key_prefix
    };
    Ok(AccountGatewayKeyRecord {
        account_id: account_id.to_owned(),
        router_key_id: parsed.key.id,
        api_key: parsed.plaintext,
        key_prefix,
        depleted,
        updated_at: Utc::now().to_rfc3339(),
    })
}

async fn patch_router_key_depleted(
    http: &reqwest::Client,
    cfg: &GatewayBridgeConfig,
    account_id: &str,
    depleted: bool,
) -> Result<(), String> {
    if !cfg.is_active() {
        return Ok(());
    }
    let url = format!(
        "{}/api/admin/keys/by-account/{}",
        cfg.router_url.trim_end_matches('/'),
        account_id
    );
    let resp = http
        .patch(&url)
        .header("X-Admin-Token", cfg.router_admin_token.trim())
        .timeout(std::time::Duration::from_secs(8))
        .json(&json!({ "credits_depleted": depleted }))
        .send()
        .await
        .map_err(|e| format!("router patch failed: {e}"))?;
    if !resp.status().is_success() {
        let st = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("router patch returned HTTP {st}: {body}"));
    }
    Ok(())
}

async fn fetch_router_models(
    http: &reqwest::Client,
    cfg: &GatewayBridgeConfig,
    client_api_key: &str,
) -> Vec<String> {
    let url = format!("{}/v1/models", cfg.router_url.trim_end_matches('/'));
    let Ok(resp) = http
        .get(&url)
        .bearer_auth(client_api_key)
        .timeout(std::time::Duration::from_secs(4))
        .send()
        .await
    else {
        return cfg.models.clone();
    };
    if !resp.status().is_success() {
        return cfg.models.clone();
    }
    let Ok(val) = resp.json::<Value>().await else {
        return cfg.models.clone();
    };
    let mut discovered: Vec<String> = val
        .get("data")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.get("id").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if discovered.is_empty() {
        return cfg.models.clone();
    }
    if !cfg.models.is_empty() {
        // Keep admin-configured preferred models in front while preserving live discovery.
        let mut ordered = Vec::new();
        for m in &cfg.models {
            if discovered.iter().any(|d| d == m) && !ordered.contains(m) {
                ordered.push(m.clone());
            }
        }
        for d in discovered.drain(..) {
            if !ordered.contains(&d) {
                ordered.push(d);
            }
        }
        return ordered;
    }
    discovered
}

/// Best-effort async sync of an account's credit depletion state to `astmora-router`.
pub fn spawn_sync_account_gateway_state(state: AppState, account_id: String) {
    tokio::spawn(async move {
        let cfg = resolve_gateway_config(&state).await;
        if !cfg.is_active() {
            return;
        }
        let Ok(Some(mut rec)) = state.store.get_account_gateway_key(&account_id).await else {
            return;
        };
        let billing = resolve_billing_config(&state).await;
        let billing_enforced = billing.billing_mode == BillingMode::Subscription;
        let balance = state
            .store
            .get_account_usage_summary(&account_id, Utc::now())
            .await
            .map(|u| u.credits_balance)
            .unwrap_or(0);
        let depleted = billing_enforced && balance <= 0;
        if let Err(err) =
            patch_router_key_depleted(&state.gateway_http, &cfg, &account_id, depleted).await
        {
            tracing::warn!(
                account_id = %account_id,
                error = %err,
                "failed to sync account gateway depletion state to router"
            );
            return;
        }
        if rec.depleted != depleted {
            rec.depleted = depleted;
            rec.updated_at = Utc::now().to_rfc3339();
            let _ = state.store.upsert_account_gateway_key(&rec).await;
        }
    });
}

/// Best-effort async sync for all provisioned accounts when Hub switches `free_all` <-> `subscription`.
pub fn spawn_sync_all_gateway_accounts(state: AppState) {
    tokio::spawn(async move {
        let cfg = resolve_gateway_config(&state).await;
        if !cfg.is_active() {
            return;
        }
        let Ok(account_ids) = state.store.list_provisioned_gateway_account_ids().await else {
            return;
        };
        for account_id in account_ids {
            spawn_sync_account_gateway_state(state.clone(), account_id);
        }
    });
}

/// `GET /api/v1/billing/gateway` — returns the official AI gateway URL, lazily provisioned
/// per-account `astmora-router` API key, live model list, and Credits status.
pub async fn get_account_gateway(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<BillingGatewayDto>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();

    let (account_id, account_label) = if extract_bearer_token(&headers).is_some() {
        let acc = authenticate_session(state.store.as_ref(), &headers).await?;
        let label = if let Some(em) = acc
            .email
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            format!("hub:{em}")
        } else {
            format!("hub:{}", acc.id)
        };
        (acc.id, label)
    } else {
        let dev = authenticate_device_signature(
            state.store.as_ref(),
            &state.replay_cache,
            &method,
            &pq,
            &headers,
            &[],
        )
        .await?;
        (dev.account_id.clone(), format!("hub:{}", dev.account_id))
    };

    let gw_cfg = resolve_gateway_config(&state).await;
    let tok = resolve_account_entitlement(&state, &account_id).await?;
    let ent = tok.entitlement;
    let depleted = ent.billing_enforced && ent.usage.credits_balance <= 0;

    if !gw_cfg.is_active() {
        return Ok(Json(BillingGatewayDto {
            enabled: false,
            public_base_url: String::new(),
            api_key: None,
            key_prefix: String::new(),
            default_model: String::new(),
            models: Vec::new(),
            credits_balance: ent.usage.credits_balance,
            monthly_credits: ent.limits.monthly_credits,
            credits_used_30d: ent.usage.credits_used_30d,
            billing_enforced: ent.billing_enforced,
            depleted,
            web_search_supported: false,
            updated_at: Utc::now().to_rfc3339(),
        }));
    }

    let cached = state.store.get_account_gateway_key(&account_id).await?;
    let rec = match cached {
        Some(mut existing) => {
            if existing.depleted != depleted {
                if let Err(err) = patch_router_key_depleted(
                    &state.gateway_http,
                    &gw_cfg,
                    &account_id,
                    depleted,
                )
                .await
                {
                    tracing::warn!(account_id = %account_id, error = %err, "router depletion sync failed");
                } else {
                    existing.depleted = depleted;
                    existing.updated_at = Utc::now().to_rfc3339();
                    let _ = state.store.upsert_account_gateway_key(&existing).await;
                }
            }
            existing
        }
        None => {
            let provisioned = provision_router_key(
                &state.gateway_http,
                &gw_cfg,
                &account_id,
                &account_label,
                depleted,
            )
            .await
            .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e))?;
            state.store.upsert_account_gateway_key(&provisioned).await?;
            let _ = state
                .store
                .write_audit_log(
                    None,
                    "gateway.key.provisioned",
                    &account_id,
                    json!({
                        "router_key_id": provisioned.router_key_id,
                        "key_prefix": provisioned.key_prefix,
                    }),
                )
                .await;
            provisioned
        }
    };

    let models = fetch_router_models(&state.gateway_http, &gw_cfg, &rec.api_key).await;
    let default_model = if !gw_cfg.default_model.trim().is_empty() {
        gw_cfg.default_model.clone()
    } else {
        models.first().cloned().unwrap_or_default()
    };
    let public_base_url = if gw_cfg.router_public_url.trim().is_empty() {
        gw_cfg.router_url.clone()
    } else {
        gw_cfg.router_public_url.clone()
    };

    Ok(Json(BillingGatewayDto {
        enabled: true,
        public_base_url,
        api_key: Some(rec.api_key),
        key_prefix: rec.key_prefix,
        default_model,
        models,
        credits_balance: ent.usage.credits_balance,
        monthly_credits: ent.limits.monthly_credits,
        credits_used_30d: ent.usage.credits_used_30d,
        billing_enforced: ent.billing_enforced,
        depleted,
        web_search_supported: true,
        updated_at: rec.updated_at,
    }))
}

#[derive(Debug, Deserialize)]
pub struct InternalConsumeCreditsRequest {
    pub account_id: String,
    pub ref_id: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    pub credits: i64,
}

/// `POST /api/v1/internal/billing/consume` — called by `astmora-router` after streaming/completion
/// to idempotently deduct Credits from `billing_credit_ledger`.
pub async fn internal_consume_credits(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<InternalConsumeCreditsRequest>,
) -> Result<Json<Value>, ApiError> {
    let gw_cfg = resolve_gateway_config(&state).await;
    let expected = gw_cfg.internal_token.trim();
    if expected.is_empty() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "gateway internal_token is not configured on Hub",
        ));
    }
    let presented = headers
        .get("x-astmora-internal-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim();
    if !constant_time_eq_secret(presented, expected) {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "invalid internal gateway token",
        ));
    }
    if body.account_id.trim().is_empty() || body.ref_id.trim().is_empty() || body.credits <= 0 {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "account_id, ref_id must be non-empty and credits must be > 0",
        ));
    }

    let reason = format!(
        "gateway:{} ({}in/{}out)",
        if body.model.trim().is_empty() {
            "unknown"
        } else {
            body.model.trim()
        },
        body.input_tokens,
        body.output_tokens
    );
    let now = Utc::now();
    let (entry, inserted) = state
        .store
        .consume_account_credits(
            &body.account_id,
            body.credits,
            &reason,
            &body.ref_id,
            now,
        )
        .await?;

    let billing = resolve_billing_config(&state).await;
    let billing_enforced = billing.billing_mode == BillingMode::Subscription;
    let depleted = billing_enforced && entry.balance_after <= 0;

    if let Ok(Some(mut rec)) = state.store.get_account_gateway_key(&body.account_id).await {
        if rec.depleted != depleted {
            rec.depleted = depleted;
            rec.updated_at = now.to_rfc3339();
            let _ = state.store.upsert_account_gateway_key(&rec).await;
            if depleted {
                if let Ok(nodes) = state.store.list_account_node_ids(&body.account_id).await {
                    let ev = HubBellEvent::EntitlementChanged {
                        reason: "credits_depleted".to_owned(),
                    };
                    for nid in nodes {
                        state.bell_hub.notify_node(&nid, ev.clone());
                    }
                }
            }
        }
    }

    Ok(Json(json!({
        "ok": true,
        "account_id": body.account_id,
        "credits_charged": if inserted { body.credits } else { 0 },
        "duplicate": !inserted,
        "balance_after": entry.balance_after,
        "billing_enforced": billing_enforced,
        "depleted": depleted,
    })))
}

#[derive(Debug, Serialize)]
struct AdminGatewayConfigView {
    enabled: bool,
    router_url: String,
    router_public_url: String,
    router_admin_token_masked: String,
    router_admin_token_configured: bool,
    internal_token_masked: String,
    internal_token_configured: bool,
    default_model: String,
    models: Vec<String>,
}

fn to_admin_view(cfg: &GatewayBridgeConfig) -> AdminGatewayConfigView {
    AdminGatewayConfigView {
        enabled: cfg.enabled,
        router_url: cfg.router_url.clone(),
        router_public_url: cfg.router_public_url.clone(),
        router_admin_token_masked: mask_secret(&cfg.router_admin_token),
        router_admin_token_configured: !cfg.router_admin_token.trim().is_empty(),
        internal_token_masked: mask_secret(&cfg.internal_token),
        internal_token_configured: !cfg.internal_token.trim().is_empty(),
        default_model: cfg.default_model.clone(),
        models: cfg.models.clone(),
    }
}

/// `GET /api/v1/admin/gateway` — Hub admin view of Router bridge config + live health probe.
pub async fn admin_get_gateway(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let cfg = resolve_gateway_config(&state).await;
    let provisioned_accounts = state.store.count_account_gateway_keys().await.unwrap_or(0);

    let (router_reachable, router_status, router_error) = if !cfg.router_url.trim().is_empty() {
        let status_url = format!("{}/api/status", cfg.router_url.trim_end_matches('/'));
        match state
            .gateway_http
            .get(&status_url)
            .timeout(std::time::Duration::from_secs(4))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                Ok(v) => (true, Some(v), None),
                Err(e) => (false, None, Some(format!("invalid status json: {e}"))),
            },
            Ok(resp) => (
                false,
                None,
                Some(format!("router returned HTTP {}", resp.status())),
            ),
            Err(e) => (false, None, Some(e.to_string())),
        }
    } else {
        (false, None, None)
    };

    Ok(Json(json!({
        "config": to_admin_view(&cfg),
        "active": cfg.is_active(),
        "provisioned_accounts": provisioned_accounts,
        "router_reachable": router_reachable,
        "router_status": router_status,
        "router_error": router_error,
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct AdminUpdateGatewayRequest {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub router_url: Option<String>,
    #[serde(default)]
    pub router_public_url: Option<String>,
    #[serde(default)]
    pub router_admin_token: Option<String>,
    #[serde(default)]
    pub internal_token: Option<String>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub models: Option<Vec<String>>,
}

/// `PUT /api/v1/admin/gateway` — runtime zero-restart update of Router bridge config.
pub async fn admin_update_gateway(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(body): Json<AdminUpdateGatewayRequest>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let mut cfg = resolve_gateway_config(&state).await;
    if let Some(en) = body.enabled {
        cfg.enabled = en;
    }
    if let Some(u) = body.router_url {
        cfg.router_url = u.trim().trim_end_matches('/').to_owned();
    }
    if let Some(u) = body.router_public_url {
        cfg.router_public_url = u.trim().trim_end_matches('/').to_owned();
    }
    if let Some(tok) = body.router_admin_token {
        if !keeps_existing_secret(&tok, &cfg.router_admin_token) {
            cfg.router_admin_token = tok.trim().to_owned();
        }
    }
    if let Some(tok) = body.internal_token {
        if !keeps_existing_secret(&tok, &cfg.internal_token) {
            cfg.internal_token = tok.trim().to_owned();
        }
    }
    if let Some(dm) = body.default_model {
        cfg.default_model = dm.trim().to_owned();
    }
    if let Some(ms) = body.models {
        cfg.models = ms
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
    }
    let now = Utc::now();
    let saved = state.store.save_gateway_bridge_config(&cfg, now).await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin.gateway.config_updated",
            "hub",
            json!({
                "enabled": saved.enabled,
                "router_url": saved.router_url,
                "router_public_url": saved.router_public_url,
                "default_model": saved.default_model,
            }),
        )
        .await;
    if let Ok(online_nodes) = state.store.list_online_node_ids(now).await {
        let ev = HubBellEvent::EntitlementChanged {
            reason: "gateway_config_updated".to_owned(),
        };
        for nid in online_nodes {
            state.bell_hub.notify_node(&nid, ev.clone());
        }
    }
    Ok(Json(json!({
        "ok": true,
        "config": to_admin_view(&saved),
        "active": saved.is_active(),
    })))
}
