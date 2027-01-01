//! Hub HTTP control-plane handlers for the native embedded AI Gateway
//! (with optional legacy `config.yaml` import and optional external Router bridge mode).

use std::sync::Arc;

use astmora_mesh::proto::{BillingGatewayDto, BillingMode, BillingPublicInfo, HubBellEvent};
use async_trait::async_trait;
use axum::{
    extract::{Path, Query, Request, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    api::{
        billing::{resolve_account_entitlement, resolve_billing_config},
        mesh_groups::verify_hub_admin_key,
    },
    auth::{
        authenticate_device_signature, authenticate_session, constant_time_eq_secret,
        extract_bearer_token,
    },
    events::EventBellHub,
    gateway::{
        self,
        config::UpstreamInput,
        pricing::{BillingLedgerHook, CreditSettleEvent, CreditsPricing},
    },
    http::{path_and_query_from_req, ApiError, AppState, ClientIp},
    store::{AccountGatewayKeyRecord, GatewayBridgeConfig, HubStore},
};

/// In-process billing ledger hook passed into Hub's native AI Gateway.
/// Checks balance before dispatching and settles Credits atomically in Hub's `billing_credit_ledger`.
pub struct HubBillingLedgerHook {
    store: Arc<dyn HubStore>,
    bell_hub: EventBellHub,
    default_billing: BillingPublicInfo,
    hub_signing_pubkey: astmora_mesh::EndpointId,
}

impl HubBillingLedgerHook {
    pub fn new(
        store: Arc<dyn HubStore>,
        bell_hub: EventBellHub,
        default_billing: BillingPublicInfo,
        hub_signing_pubkey: astmora_mesh::EndpointId,
    ) -> Self {
        Self {
            store,
            bell_hub,
            default_billing,
            hub_signing_pubkey,
        }
    }

    async fn is_subscription_billing_enforced(&self, now_unix: i64) -> bool {
        if crate::api::billing::active_verified_enterprise_license(
            self.store.as_ref(),
            self.hub_signing_pubkey,
            now_unix,
        )
        .await
        .is_some()
        {
            return false;
        }
        let billing = self
            .store
            .get_billing_config(&self.default_billing)
            .await
            .unwrap_or_else(|_| self.default_billing.clone());
        billing.billing_mode == BillingMode::Subscription
    }
}

#[async_trait]
impl BillingLedgerHook for HubBillingLedgerHook {
    async fn check_account_credits_allowed(&self, account_id: &str) -> Result<bool, String> {
        let now = Utc::now();
        if !self.is_subscription_billing_enforced(now.timestamp()).await {
            return Ok(true);
        }
        let usage = self
            .store
            .get_account_usage_summary(account_id, now)
            .await
            .map_err(|e| e.to_string())?;
        Ok(usage.credits_balance > 0)
    }

    async fn settle_account_credits(&self, event: CreditSettleEvent) -> Result<bool, String> {
        if event.account_id.trim().is_empty() || event.ref_id.trim().is_empty() || event.credits <= 0
        {
            return Ok(false);
        }
        let now = Utc::now();
        let billing_enforced = self.is_subscription_billing_enforced(now.timestamp()).await;

        // In `free_all` or Enterprise License mode, never accrue negative credit debt against
        // an account that has zero balance (otherwise future paid subscriptions would silently
        // lose credits to beta-period debt). Existing positive balances still deduct cleanly.
        let credits_to_deduct = if billing_enforced {
            event.credits
        } else {
            let usage = self
                .store
                .get_account_usage_summary(&event.account_id, now)
                .await
                .map_err(|e| e.to_string())?;
            let clamped = event.credits.min(usage.credits_balance.max(0));
            if clamped <= 0 {
                return Ok(false);
            }
            clamped
        };

        let model = if event.model.trim().is_empty() {
            "unknown"
        } else {
            event.model.trim()
        };
        let reason = if event.cached_input_tokens > 0 || event.cache_creation_tokens > 0 {
            format!(
                "gateway:{model} ({}in/{}cache/{}out)",
                event.input_tokens, event.cached_input_tokens, event.output_tokens
            )
        } else {
            format!(
                "gateway:{model} ({}in/{}out)",
                event.input_tokens, event.output_tokens
            )
        };
        let (entry, _inserted) = self
            .store
            .consume_account_credits(
                &event.account_id,
                credits_to_deduct,
                &reason,
                &event.ref_id,
                now,
            )
            .await
            .map_err(|e| e.to_string())?;

        let depleted = billing_enforced && entry.balance_after <= 0;

        if depleted {
            if let Ok(nodes) = self.store.list_account_node_ids(&event.account_id).await {
                let ev = HubBellEvent::EntitlementChanged {
                    reason: "credits_depleted".to_owned(),
                };
                for nid in nodes {
                    self.bell_hub.notify_node(&nid, ev.clone());
                }
            }
        }
        Ok(depleted)
    }
}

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

pub async fn resolve_gateway_config(state: &AppState) -> GatewayBridgeConfig {
    state
        .store
        .get_gateway_bridge_config(&state.default_gateway)
        .await
        .unwrap_or_else(|_| state.default_gateway.clone())
}

fn embedded_has_upstreams(state: &AppState) -> bool {
    state
        .gateway
        .cfg
        .read()
        .unwrap()
        .upstreams
        .iter()
        .any(|u| u.enabled)
}

fn gateway_serves_clients(state: &AppState, cfg: &GatewayBridgeConfig) -> bool {
    if !cfg.enabled {
        return false;
    }
    if cfg.is_external() {
        cfg.is_active()
    } else {
        embedded_has_upstreams(state)
    }
}

fn merge_preferred_models(preferred: &[String], discovered: Vec<String>) -> Vec<String> {
    if discovered.is_empty() {
        return preferred.to_vec();
    }
    if preferred.is_empty() {
        return discovered;
    }
    let mut ordered = Vec::new();
    for m in preferred {
        if discovered.iter().any(|d| d == m) && !ordered.contains(m) {
            ordered.push(m.clone());
        }
    }
    for d in discovered {
        if !ordered.contains(&d) {
            ordered.push(d);
        }
    }
    ordered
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

async fn provision_external_router_key(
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
        .map_err(|e| format!("external router provision request failed: {e}"))?;
    if !resp.status().is_success() {
        let st = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("external router provision returned HTTP {st}: {body}"));
    }
    let parsed: RouterProvisionResp = resp
        .json()
        .await
        .map_err(|e| format!("invalid external router provision response: {e}"))?;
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

async fn patch_external_router_key_depleted(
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
        .map_err(|e| format!("external router patch failed: {e}"))?;
    if !resp.status().is_success() {
        let st = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("external router patch returned HTTP {st}: {body}"));
    }
    Ok(())
}

async fn fetch_external_router_models(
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
    let discovered: Vec<String> = val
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
    merge_preferred_models(&cfg.models, discovered)
}

/// Sync an account's credit depletion state to the embedded (instant in-process) or external router.
pub fn spawn_sync_account_gateway_state(state: AppState, account_id: String) {
    tokio::spawn(async move {
        let cfg = resolve_gateway_config(&state).await;
        let billing = resolve_billing_config(&state).await;
        let billing_enforced = billing.billing_mode == BillingMode::Subscription;
        let balance = state
            .store
            .get_account_usage_summary(&account_id, Utc::now())
            .await
            .map(|u| u.credits_balance)
            .unwrap_or(0);
        let depleted = billing_enforced && balance <= 0;

        if !cfg.is_external() {
            let _ = state
                .gateway
                .store
                .set_account_key_depleted(&account_id, depleted);
            return;
        }

        if !cfg.is_active() {
            return;
        }
        let Ok(Some(mut rec)) = state.store.get_account_gateway_key(&account_id).await else {
            return;
        };
        if let Err(err) =
            patch_external_router_key_depleted(&state.gateway_http, &cfg, &account_id, depleted)
                .await
        {
            tracing::warn!(
                account_id = %account_id,
                error = %err,
                "failed to sync account gateway depletion state to external router"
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

/// Sync all provisioned accounts when Hub switches `free_all` <-> `subscription`.
pub fn spawn_sync_all_gateway_accounts(state: AppState) {
    tokio::spawn(async move {
        let cfg = resolve_gateway_config(&state).await;
        let account_ids = if !cfg.is_external() {
            state.gateway.store.list_provisioned_account_ids()
        } else {
            state
                .store
                .list_provisioned_gateway_account_ids()
                .await
                .unwrap_or_default()
        };
        for account_id in account_ids {
            spawn_sync_account_gateway_state(state.clone(), account_id);
        }
    });
}

/// `GET /api/v1/billing/gateway` — returns the official AI gateway URL, lazily provisioned
/// per-account gateway API key, live model list, and Credits status.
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

    if !gateway_serves_clients(&state, &gw_cfg) {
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

    let (api_key, key_prefix, updated_at, models, public_base_url) = if !gw_cfg.is_external() {
        // Native embedded mode: single source of truth in `astmora-hub.db` (`gateway_api_keys`)!
        let (meta, plaintext, created) = state
            .gateway
            .store
            .provision_account_key(
                &account_id,
                &account_label,
                &state.gateway.key_seal_secret,
                depleted,
                None,
                None,
                false,
            )
            .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if created {
            let _ = state
                .store
                .write_audit_log(
                    None,
                    "gateway.key.provisioned",
                    &account_id,
                    json!({
                        "mode": "embedded",
                        "router_key_id": meta.id,
                        "key_prefix": meta.key_prefix,
                    }),
                )
                .await;
        }
        let discovered = gateway::list_public_models(&state.gateway);
        let models = merge_preferred_models(&gw_cfg.models, discovered);
        let public_base_url = if !gw_cfg.router_public_url.trim().is_empty() {
            gw_cfg.router_public_url.clone()
        } else {
            state.public_hub_url.clone()
        };
        (
            plaintext,
            meta.key_prefix,
            Utc::now().to_rfc3339(),
            models,
            public_base_url,
        )
    } else {
        // Optional external standalone Router mode.
        let cached = state.store.get_account_gateway_key(&account_id).await?;
        let rec = match cached {
            Some(mut existing) => {
                if existing.depleted != depleted {
                    if let Err(err) = patch_external_router_key_depleted(
                        &state.gateway_http,
                        &gw_cfg,
                        &account_id,
                        depleted,
                    )
                    .await
                    {
                        tracing::warn!(account_id = %account_id, error = %err, "external router depletion sync failed");
                    } else {
                        existing.depleted = depleted;
                        existing.updated_at = Utc::now().to_rfc3339();
                        let _ = state.store.upsert_account_gateway_key(&existing).await;
                    }
                }
                existing
            }
            None => {
                let provisioned = provision_external_router_key(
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
                            "mode": "external",
                            "router_key_id": provisioned.router_key_id,
                            "key_prefix": provisioned.key_prefix,
                        }),
                    )
                    .await;
                provisioned
            }
        };
        let models = fetch_external_router_models(&state.gateway_http, &gw_cfg, &rec.api_key).await;
        let public_base_url = if gw_cfg.router_public_url.trim().is_empty() {
            gw_cfg.router_url.clone()
        } else {
            gw_cfg.router_public_url.clone()
        };
        (
            rec.api_key,
            rec.key_prefix,
            rec.updated_at,
            models,
            public_base_url,
        )
    };

    let default_model = if !gw_cfg.default_model.trim().is_empty() {
        gw_cfg.default_model.clone()
    } else {
        models.first().cloned().unwrap_or_default()
    };

    Ok(Json(BillingGatewayDto {
        enabled: true,
        public_base_url,
        api_key: Some(api_key),
        key_prefix,
        default_model,
        models,
        credits_balance: ent.usage.credits_balance,
        monthly_credits: ent.limits.monthly_credits,
        credits_used_30d: ent.usage.credits_used_30d,
        billing_enforced: ent.billing_enforced,
        depleted,
        web_search_supported: true,
        updated_at,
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

/// `POST /api/v1/internal/billing/consume` — optional HTTP callback endpoint for an external
/// standalone Router node (embedded mode settles directly in-process via `HubBillingLedgerHook`).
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
    mode: String,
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
        mode: cfg.effective_mode().to_owned(),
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

/// `GET /api/v1/admin/gateway` — Hub admin overview of native embedded (or external) gateway.
pub async fn admin_get_gateway(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let cfg = resolve_gateway_config(&state).await;
    let provisioned_accounts = if !cfg.is_external() {
        state.gateway.store.count_provisioned_accounts()
    } else {
        state.store.count_account_gateway_keys().await.unwrap_or(0) as u64
    };
    let embedded_upstreams = gateway::sanitized_upstreams_json(&state.gateway);
    let embedded_models = gateway::list_public_models(&state.gateway);
    let embedded_pricing = gateway::pricing_config(&state.gateway);
    let (embedded_catalog, embedded_routes, alert_webhook) = {
        let g = state.gateway.cfg.read().unwrap();
        (
            g.model_catalog.clone(),
            g.model_routes.clone(),
            g.quota_alerts.webhook.clone(),
        )
    };
    let embedded_events = state.gateway.events.recent(20);
    let last_scan_unix = state.gateway.model_refresh.last_scan_unix();

    let (router_reachable, router_status, router_error) = if !cfg.is_external() {
        (
            true,
            Some(gateway::status_snapshot_json(&state.gateway)),
            None,
        )
    } else if !cfg.router_url.trim().is_empty() {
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
        "mode": cfg.effective_mode(),
        "public_endpoint": if !cfg.router_public_url.trim().is_empty() {
            cfg.router_public_url.clone()
        } else if cfg.is_external() {
            cfg.router_url.clone()
        } else {
            state.public_hub_url.clone()
        },
        "config": to_admin_view(&cfg),
        "active": gateway_serves_clients(&state, &cfg),
        "provisioned_accounts": provisioned_accounts,
        "router_reachable": router_reachable,
        "router_status": router_status,
        "router_error": router_error,
        "embedded": {
            "upstreams": embedded_upstreams,
            "models": embedded_models,
            "model_catalog": embedded_catalog,
            "model_routes": embedded_routes,
            "pricing": embedded_pricing,
            "alert_webhook": alert_webhook,
            "last_scan_unix": last_scan_unix,
            "events": embedded_events,
        }
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct AdminUpdateGatewayRequest {
    #[serde(default)]
    pub mode: Option<String>,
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

/// `PUT /api/v1/admin/gateway` — runtime zero-restart update of gateway mode/settings.
pub async fn admin_update_gateway(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(body): Json<AdminUpdateGatewayRequest>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let mut cfg = resolve_gateway_config(&state).await;
    let explicit_mode = body.mode.is_some();
    if let Some(m) = body.mode {
        let m = m.trim().to_ascii_lowercase();
        if !matches!(m.as_str(), "embedded" | "external") {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "mode must be 'embedded' or 'external'",
            ));
        }
        cfg.mode = m;
    }
    if let Some(en) = body.enabled {
        cfg.enabled = en;
    }
    if let Some(u) = body.router_url {
        cfg.router_url = u.trim().trim_end_matches('/').to_owned();
        if !explicit_mode && !cfg.router_url.is_empty() {
            cfg.mode = "external".to_owned();
        }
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
                "mode": saved.effective_mode(),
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
        "mode": saved.effective_mode(),
        "config": to_admin_view(&saved),
        "active": gateway_serves_clients(&state, &saved),
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct AdminUpdateEmbeddedGatewayRequest {
    #[serde(default)]
    pub upstreams: Option<Vec<UpstreamInput>>,
    #[serde(default)]
    pub pricing: Option<CreditsPricing>,
    #[serde(default)]
    pub alert_webhook: Option<String>,
    #[serde(default)]
    pub scan_after_save: Option<bool>,
}

/// `PUT /api/v1/admin/gateway/upstreams` — updates native embedded upstreams, pricing & alert webhook in `astmora-hub.db`.
pub async fn admin_update_embedded_gateway(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(body): Json<AdminUpdateEmbeddedGatewayRequest>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let mut result = gateway::update_gateway_config(
        &state.gateway,
        body.upstreams,
        body.pricing,
        body.alert_webhook,
    )
    .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;

    if body.scan_after_save.unwrap_or(false) {
        if let Ok(scan_res) = gateway::scan_models(&state.gateway).await {
            if let Some(obj) = result.as_object_mut() {
                obj.insert("scan".to_owned(), scan_res);
                obj.insert("models".to_owned(), json!(gateway::list_public_models(&state.gateway)));
                obj.insert(
                    "upstreams".to_owned(),
                    json!(gateway::sanitized_upstreams_json(&state.gateway)),
                );
            }
        }
    }

    let now = Utc::now();
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin.gateway.embedded_updated",
            "hub",
            json!({
                "upstreams_count": state.gateway.cfg.read().unwrap().upstreams.len(),
                "models_count": gateway::list_public_models(&state.gateway).len(),
            }),
        )
        .await;
    if let Ok(online_nodes) = state.store.list_online_node_ids(now).await {
        let ev = HubBellEvent::EntitlementChanged {
            reason: "gateway_upstreams_updated".to_owned(),
        };
        for nid in online_nodes {
            state.bell_hub.notify_node(&nid, ev.clone());
        }
    }
    Ok(Json(result))
}

/// `POST /api/v1/admin/gateway/models/scan` — triggers immediate live `/v1/models` discovery.
pub async fn admin_scan_embedded_models(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let res = gateway::scan_models(&state.gateway)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(res))
}

#[derive(Debug, Deserialize)]
pub struct AdminImportGatewayYamlRequest {
    pub yaml: String,
    #[serde(default)]
    pub merge: Option<bool>,
    #[serde(default)]
    pub scan_after_import: Option<bool>,
}

/// `POST /api/v1/admin/gateway/import-yaml` — optional one-click migration tool that imports
/// upstreams, model routes, and Credits pricing from an old standalone `astmora-router` `config.yaml`
/// directly into Hub's SQLite database (`astmora-hub.db`).
pub async fn admin_import_gateway_yaml(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(body): Json<AdminImportGatewayYamlRequest>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let mut result = gateway::import_legacy_yaml(
        &state.gateway,
        &body.yaml,
        body.merge.unwrap_or(true),
    )
    .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, format!("invalid router yaml: {e}")))?;

    if body.scan_after_import.unwrap_or(false) {
        if let Ok(scan_res) = gateway::scan_models(&state.gateway).await {
            if let Some(obj) = result.as_object_mut() {
                obj.insert("scan".to_owned(), scan_res);
                obj.insert("models".to_owned(), json!(gateway::list_public_models(&state.gateway)));
                obj.insert(
                    "upstreams".to_owned(),
                    json!(gateway::sanitized_upstreams_json(&state.gateway)),
                );
            }
        }
    }

    let now = Utc::now();
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin.gateway.legacy_yaml_imported",
            "hub",
            json!({
                "merge": body.merge.unwrap_or(true),
                "upstreams_count": state.gateway.cfg.read().unwrap().upstreams.len(),
                "models_count": gateway::list_public_models(&state.gateway).len(),
            }),
        )
        .await;
    if let Ok(online_nodes) = state.store.list_online_node_ids(now).await {
        let ev = HubBellEvent::EntitlementChanged {
            reason: "gateway_upstreams_updated".to_owned(),
        };
        for nid in online_nodes {
            state.bell_hub.notify_node(&nid, ev.clone());
        }
    }
    Ok(Json(result))
}

#[derive(Debug, Default, Deserialize)]
pub struct AdminGatewayLogsQuery {
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub before_id: Option<i64>,
    #[serde(default)]
    pub hours: Option<i64>,
}

/// `GET /api/v1/admin/gateway/logs` — recent gateway request logs & aggregate token summaries
/// queried directly from `gateway_usage` in `astmora-hub.db`.
pub async fn admin_list_gateway_logs(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Query(query): Query<AdminGatewayLogsQuery>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let since = query
        .hours
        .filter(|&h| h > 0)
        .map(|h| Utc::now().timestamp().saturating_sub(h.min(24 * 365) * 3600))
        .unwrap_or(0);
    let mut payload = gateway::recent_requests_json(
        &state.gateway,
        query.limit.unwrap_or(50),
        query.before_id,
        since,
    );
    let now_unix = Utc::now().timestamp();
    let has_ent_license = crate::api::billing::active_verified_enterprise_license(
        state.store.as_ref(),
        state.signing_key.public(),
        now_unix,
    )
    .await
    .is_some();
    let billing = resolve_billing_config(&state).await;
    let billing_enforced = !has_ent_license && billing.billing_mode == BillingMode::Subscription;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("billing_mode".to_owned(), json!(billing.billing_mode));
        obj.insert("billing_enforced".to_owned(), json!(billing_enforced));
    }
    Ok(Json(payload))
}

/// `GET /api/v1/admin/gateway/logs/{id}` — detailed request/response body preview for troubleshooting.
pub async fn admin_get_gateway_log_detail(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let detail = state
        .gateway
        .store
        .request_detail(id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "gateway request record not found"))?;
    Ok(Json(json!({ "ok": true, "detail": detail })))
}

/// `POST /api/v1/admin/gateway/upstreams/probe-models` — live `/v1/models` probe for a draft upstream.
pub async fn admin_probe_upstream_models(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(input): Json<UpstreamInput>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let models = gateway::probe_draft_upstream_models(&state.gateway, input)
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "models": models })))
}

#[derive(Debug, Deserialize)]
pub struct AdminSetModelRouteHop {
    pub upstream: String,
    #[serde(default)]
    pub model: String,
}

#[derive(Debug, Deserialize)]
pub struct AdminSetModelRouteRequest {
    #[serde(default)]
    pub strategy: gateway::config::RouteStrategy,
    #[serde(default)]
    pub hops: Vec<AdminSetModelRouteHop>,
}

/// `PUT /api/v1/admin/gateway/routes/{model}` — pin or clear a model's failover/round-robin chain.
pub async fn admin_set_model_route(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Path(model): Path<String>,
    headers: HeaderMap,
    Json(body): Json<AdminSetModelRouteRequest>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let hops: Vec<(String, String)> = body
        .hops
        .into_iter()
        .filter(|h| !h.upstream.trim().is_empty())
        .map(|h| {
            let m = if h.model.trim().is_empty() {
                model.clone()
            } else {
                h.model.trim().to_owned()
            };
            (h.upstream.trim().to_owned(), m)
        })
        .collect();
    let res = gateway::set_model_route(&state.gateway, &model, hops, body.strategy)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin.gateway.route_updated",
            &model,
            json!({ "strategy": body.strategy }),
        )
        .await;
    Ok(Json(res))
}

/// `GET /api/v1/admin/gateway/keys` — list all gateway API keys (account-bound & standalone).
pub async fn admin_list_gateway_keys(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let mut keys = state
        .gateway
        .store
        .list_keys()
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let _ = state
        .gateway
        .store
        .reveal_keys(&mut keys, &state.gateway.key_seal_secret);
    Ok(Json(json!({ "keys": keys })))
}

#[derive(Debug, Deserialize)]
pub struct AdminCreateGatewayKeyRequest {
    pub name: String,
    #[serde(default)]
    pub daily_limit: Option<i64>,
    #[serde(default)]
    pub monthly_limit: Option<i64>,
    #[serde(default)]
    pub daily_token_limit: Option<i64>,
    #[serde(default)]
    pub monthly_token_limit: Option<i64>,
}

/// `POST /api/v1/admin/gateway/keys` — create a standalone API key for external/CI clients.
pub async fn admin_create_gateway_key(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(body): Json<AdminCreateGatewayKeyRequest>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let name = body.name.trim();
    if name.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "key name must not be empty",
        ));
    }
    let (key, plaintext) = state
        .gateway
        .store
        .create_key_with_secret(
            gateway::store::NewKey {
                name: name.to_owned(),
                daily_limit: body.daily_limit.filter(|&v| v > 0),
                monthly_limit: body.monthly_limit.filter(|&v| v > 0),
                daily_token_limit: body.daily_token_limit.filter(|&v| v > 0),
                monthly_token_limit: body.monthly_token_limit.filter(|&v| v > 0),
            },
            &state.gateway.key_seal_secret,
        )
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin.gateway.key_created",
            &key.key_prefix,
            json!({ "id": key.id, "name": key.name }),
        )
        .await;
    Ok(Json(json!({ "ok": true, "key": key, "plaintext": plaintext })))
}

/// `DELETE /api/v1/admin/gateway/keys/{id}` — revoke a gateway API key.
pub async fn admin_revoke_gateway_key(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let revoked = state
        .gateway
        .store
        .revoke_key(id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if !revoked {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "gateway key not found"));
    }
    let _ = state
        .store
        .write_audit_log(None, "admin.gateway.key_revoked", &id.to_string(), json!({}))
        .await;
    Ok(Json(json!({ "ok": true, "revoked": true })))
}

#[derive(Debug, Default, Deserialize)]
pub struct AdminToggleUpstreamRequest {
    pub enabled: bool,
}

/// `POST /api/v1/admin/gateway/upstreams/{name}/toggle` — enable or pause a single upstream.
pub async fn admin_toggle_gateway_upstream(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Path(name): Path<String>,
    headers: HeaderMap,
    Json(body): Json<AdminToggleUpstreamRequest>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let res = gateway::toggle_upstream_enabled(&state.gateway, &name, body.enabled)
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e.to_string()))?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin.gateway.upstream_toggled",
            &name,
            json!({ "enabled": body.enabled }),
        )
        .await;
    Ok(Json(res))
}

#[derive(Debug, Default, Deserialize)]
pub struct AdminTestUpstreamRequest {
    #[serde(default)]
    pub model: Option<String>,
}

/// `POST /api/v1/admin/gateway/upstreams/{name}/test` — send a minimal live health probe.
pub async fn admin_test_gateway_upstream(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: Option<Json<AdminTestUpstreamRequest>>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let model = body.and_then(|Json(b)| b.model);
    let res = gateway::test_upstream_health(&state.gateway, &name, model.as_deref())
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(res))
}

#[derive(Debug, Default, Deserialize)]
pub struct AdminGatewayQuotasQuery {
    #[serde(default)]
    pub refresh: Option<String>,
}

/// `GET /api/v1/admin/gateway/quotas` — live upstream quota snapshots & alerts.
pub async fn admin_list_gateway_quotas(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Query(query): Query<AdminGatewayQuotasQuery>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let force = query.refresh.as_deref().is_some_and(|v| {
        matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "force")
    });
    Ok(Json(
        gateway::upstream_quotas_json(&state.gateway, force).await,
    ))
}

#[derive(Debug, Default, Deserialize)]
pub struct AdminTestAlertWebhookRequest {
    #[serde(default)]
    pub webhook: Option<String>,
}

/// `POST /api/v1/admin/gateway/alerts/test` — send a live test alert to the configured or draft webhook URL.
pub async fn admin_test_gateway_alert_webhook(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    body: Option<Json<AdminTestAlertWebhookRequest>>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let override_url = body.and_then(|Json(b)| b.webhook);
    let status = gateway::send_test_alert_webhook(&state.gateway, override_url.as_deref())
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "status": status })))
}
