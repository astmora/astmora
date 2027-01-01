//! Dual-edition entitlement cache, Ed25519 offline verification, and configurable Server CORS.
//!
//! Shared foundation for both Personal SaaS (`free_all` / `subscription` switch) and future
//! Enterprise edition (`enterprise` license + policy lock).

use std::{
    str::FromStr,
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use astmora_core::llm::{ApiLlmClient, ModelConfig, Protocol, ProviderConfig};
use astmora_mesh::{
    proto::{
        verify_entitlement_token, BillingCheckoutRequest, BillingCheckoutResponse,
        BillingGatewayDto, BillingMode, BillingPlanDto, BillingPublicInfo, EntitlementSnapshot,
        HubEdition, SignedEntitlementToken,
    },
    EndpointId,
};
use axum::http::HeaderValue;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tower_http::cors::{AllowOrigin, Any, CorsLayer};

use crate::{config::ConfigStore, mesh::MeshManager};

const INTERNAL_ENTITLEMENT_CACHE_KEY: &str = "__astmora.entitlement_cache";
const INTERNAL_OFFICIAL_GATEWAY_DISABLED_KEY: &str = "__astmora.official_gateway_disabled";
pub const OFFICIAL_GATEWAY_PROVIDER_ID: &str = "astmora-official";
const CACHE_TTL: Duration = Duration::from_secs(60);
const OFFLINE_GRACE_SECS: i64 = 24 * 3600;

/// Returns true when a provider ID refers to the built-in Hub-managed official gateway.
pub fn is_official_gateway_provider_id(id: &str) -> bool {
    id.trim().eq_ignore_ascii_case(OFFICIAL_GATEWAY_PROVIDER_ID)
}

/// Reads the user's local opt-out preference for the built-in official gateway channel.
pub fn is_official_gateway_locally_disabled(config: &ConfigStore) -> bool {
    config
        .load_internal_json::<bool>(INTERNAL_OFFICIAL_GATEWAY_DISABLED_KEY)
        .ok()
        .flatten()
        .unwrap_or(false)
}

/// Persists the user's local opt-out preference for the built-in official gateway channel.
pub fn set_official_gateway_locally_disabled(
    config: &ConfigStore,
    disabled: bool,
) -> Result<(), String> {
    config
        .save_internal_json(
            INTERNAL_OFFICIAL_GATEWAY_DISABLED_KEY,
            "Local opt-out flag for built-in official Astmora gateway provider",
            &disabled,
        )
        .map_err(|e| e.to_string())
}

/// Returns true when an HTTP `Origin` header belongs to a trusted local/desktop/mobile/LAN/Mesh
/// or official Astmora surface (rejects arbitrary public websites like `https://evil.com`).
pub(crate) fn is_trusted_default_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return false;
    };
    let scheme_lower = scheme.to_ascii_lowercase();
    if matches!(scheme_lower.as_str(), "tauri" | "capacitor" | "app") {
        let host = rest.split(['/', ':']).next().unwrap_or("");
        return host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1";
    }
    if scheme_lower != "http" && scheme_lower != "https" {
        return false;
    }
    let authority = rest.split('/').next().unwrap_or("");
    let host = if let Some(after) = authority.strip_prefix('[') {
        after.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    }
    .to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    if matches!(
        host.as_str(),
        "localhost" | "127.0.0.1" | "::1" | "tauri.localhost"
    ) {
        return true;
    }
    if scheme_lower == "https" && (host == "astmora.ai" || host.ends_with(".astmora.ai")) {
        return true;
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return match ip.to_canonical() {
            std::net::IpAddr::V4(v4) => {
                let [a, b, ..] = v4.octets();
                v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    || (a == 100 && b == 88)
            }
            std::net::IpAddr::V6(v6) => {
                let seg0 = v6.segments()[0];
                v6.is_loopback()
                    || (seg0 & 0xfe00) == 0xfc00
                    || (seg0 & 0xffc0) == 0xfe80
            }
        };
    }
    false
}

/// Evaluates whether a browser `Origin` is allowed under `ASTMORA_CORS_ORIGINS` (or safe defaults).
pub(crate) fn is_origin_allowed_by_env(origin: &str) -> bool {
    let raw = std::env::var("ASTMORA_CORS_ORIGINS").unwrap_or_default();
    let trimmed = raw.trim();
    if trimmed == "*" {
        return true;
    }
    if trimmed.is_empty() {
        return is_trusted_default_origin(origin);
    }
    let candidate = origin.trim();
    trimmed
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .any(|allowed| allowed == "*" || allowed.eq_ignore_ascii_case(candidate))
}

/// Builds the Axum CORS layer for `astmora-server` from `ASTMORA_CORS_ORIGINS`.
///
/// - When unset: allows trusted local, Tauri/Android WebView, LAN/Mesh, and `*.astmora.ai`
///   origins while blocking arbitrary public websites (`https://evil.com`).
/// - When explicitly set to `*`: allows any origin (operator opt-in).
/// - When set to comma-separated origins (e.g. `https://app.astmora.ai,http://127.0.0.1:3000`):
///   enforces an explicit origin allowlist.
pub fn build_server_cors_layer() -> CorsLayer {
    let raw = std::env::var("ASTMORA_CORS_ORIGINS").unwrap_or_default();
    build_cors_layer_from_str(&raw)
}

pub(crate) fn build_cors_layer_from_str(raw: &str) -> CorsLayer {
    let trimmed = raw.trim();
    if trimmed == "*" {
        return CorsLayer::permissive();
    }
    if trimmed.is_empty() {
        return CorsLayer::new()
            .allow_origin(AllowOrigin::predicate(|origin, _| {
                origin.to_str().is_ok_and(is_trusted_default_origin)
            }))
            .allow_methods(Any)
            .allow_headers(Any);
    }
    let origins: Vec<HeaderValue> = trimmed
        .split(',')
        .filter_map(|part| {
            let s = part.trim();
            if s.is_empty() {
                None
            } else {
                HeaderValue::from_str(s).ok()
            }
        })
        .collect();
    if origins.is_empty() {
        return CorsLayer::new()
            .allow_origin(AllowOrigin::predicate(|origin, _| {
                origin.to_str().is_ok_and(is_trusted_default_origin)
            }))
            .allow_methods(Any)
            .allow_headers(Any);
    }
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_methods(Any)
        .allow_headers(Any)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BillingGatewaySummary {
    pub enabled: bool,
    #[serde(default)]
    pub provider_id: String,
    #[serde(default)]
    pub public_base_url: String,
    #[serde(default)]
    pub key_prefix: String,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub credits_balance: i64,
    #[serde(default)]
    pub monthly_credits: i64,
    #[serde(default)]
    pub credits_used_30d: i64,
    #[serde(default)]
    pub depleted: bool,
    #[serde(default)]
    pub web_search_supported: bool,
    #[serde(default)]
    pub updated_at: String,
}

impl From<&BillingGatewayDto> for BillingGatewaySummary {
    fn from(gw: &BillingGatewayDto) -> Self {
        Self {
            enabled: gw.enabled,
            provider_id: OFFICIAL_GATEWAY_PROVIDER_ID.to_owned(),
            public_base_url: gw.public_base_url.clone(),
            key_prefix: gw.key_prefix.clone(),
            default_model: gw.default_model.clone(),
            models: gw.models.clone(),
            credits_balance: gw.credits_balance,
            monthly_credits: gw.monthly_credits,
            credits_used_30d: gw.credits_used_30d,
            depleted: gw.depleted,
            web_search_supported: gw.web_search_supported,
            updated_at: gw.updated_at.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PersistedEntitlementCache {
    #[serde(default)]
    hub_url: String,
    #[serde(default)]
    hub_signing_key: Option<String>,
    #[serde(default)]
    edition: HubEdition,
    #[serde(default)]
    billing: BillingPublicInfo,
    #[serde(default)]
    plans: Vec<BillingPlanDto>,
    #[serde(default)]
    token: Option<SignedEntitlementToken>,
    #[serde(default)]
    gateway: Option<BillingGatewaySummary>,
    #[serde(default)]
    signature_verified: bool,
    #[serde(default)]
    cached_at_unix: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BillingStatusView {
    pub hub_url: String,
    pub hub_reachable: bool,
    pub edition: HubEdition,
    pub billing: BillingPublicInfo,
    pub plans: Vec<BillingPlanDto>,
    pub entitlement: Option<EntitlementSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<BillingGatewaySummary>,
    pub signature_verified: bool,
    pub offline_grace_active: bool,
    pub cached_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

struct CachedRuntimeState {
    fetched_at: Option<Instant>,
    generation: u64,
    persisted: PersistedEntitlementCache,
    last_reachable: bool,
    last_error: Option<String>,
}

#[derive(Clone)]
pub struct EntitlementManager {
    mesh: MeshManager,
    config: ConfigStore,
    llm: Option<Arc<ApiLlmClient>>,
    cache: Arc<RwLock<CachedRuntimeState>>,
}

impl EntitlementManager {
    pub fn new(mesh: MeshManager, config: ConfigStore) -> Self {
        let persisted = config
            .load_internal_json::<PersistedEntitlementCache>(INTERNAL_ENTITLEMENT_CACHE_KEY)
            .ok()
            .flatten()
            .unwrap_or_default();
        let gen = mesh.entitlement_generation();
        Self {
            mesh,
            config,
            llm: None,
            cache: Arc::new(RwLock::new(CachedRuntimeState {
                fetched_at: None,
                generation: gen,
                persisted,
                last_reachable: false,
                last_error: None,
            })),
        }
    }

    pub fn with_llm(mut self, llm: Arc<ApiLlmClient>) -> Self {
        self.llm = Some(llm);
        self
    }

    pub fn invalidate_cache(&self) {
        let mut guard = self.cache.write().unwrap_or_else(|e| e.into_inner());
        guard.fetched_at = None;
    }

    /// Spawns background entitlement & official AI gateway sync:
    /// 1. Warms state on startup (and retries briefly once Mesh finishes boot reconnect).
    /// 2. Reacts immediately whenever Hub pushes `HubBellEvent::EntitlementChanged`.
    pub fn spawn_background_sync(&self) {
        let this = self.clone();
        tokio::spawn(async move {
            let initial = this.status(true).await;
            if initial.gateway.is_none() || !initial.hub_reachable {
                tokio::time::sleep(Duration::from_secs(4)).await;
                let _ = this.status(true).await;
            }
            let notify = this.mesh.entitlement_notify();
            let mut last_seen_gen = this.mesh.entitlement_generation();
            loop {
                notify.notified().await;
                let current_gen = this.mesh.entitlement_generation();
                if current_gen != last_seen_gen {
                    last_seen_gen = current_gen;
                    let _ = this.status(true).await;
                }
            }
        });
    }

    /// Returns the verified billing/entitlement state, refreshing from Hub when TTL expires,
    /// `force_refresh` is set, or Hub pushed an `EntitlementChanged` bell event.
    pub async fn status(&self, force_refresh: bool) -> BillingStatusView {
        let current_gen = self.mesh.entitlement_generation();
        if !force_refresh {
            let guard = self.cache.read().unwrap_or_else(|e| e.into_inner());
            if let Some(at) = guard.fetched_at {
                if at.elapsed() < CACHE_TTL && guard.generation == current_gen {
                    return Self::project_view(&guard.persisted, guard.last_reachable, guard.last_error.clone());
                }
            }
        }
        self.refresh(current_gen).await
    }

    /// Reusable feature gate check:
    /// - Standalone/unpaired local nodes (when no subscription enforcement has been cached):
    ///   fast-path `Ok(())` without making an outbound network probe.
    /// - In `free_all` mode (or before Hub subscription enforcement is enabled): always allows.
    /// - In `subscription` mode: verifies the signed entitlement grants `feature`.
    pub async fn check_feature(&self, feature: &str) -> Result<(), String> {
        if self.mesh.active_hub_client().await.is_err() {
            let guard = self.cache.read().unwrap_or_else(|e| e.into_inner());
            if guard.persisted.billing.billing_mode == BillingMode::FreeAll
                || !guard.persisted.billing.subscriptions_enabled
            {
                return Ok(());
            }
        }
        let status = self.status(false).await;
        Self::check_feature_against_view(&status, feature)
    }

    pub(crate) fn check_feature_against_view(
        status: &BillingStatusView,
        feature: &str,
    ) -> Result<(), String> {
        if status.billing.billing_mode == BillingMode::FreeAll
            || !status.billing.subscriptions_enabled
        {
            return Ok(());
        }
        let Some(ent) = status.entitlement.as_ref() else {
            return Err("无法获取已签名的账号订阅权益，请先登录 Astmora Hub".to_owned());
        };
        if !ent.billing_enforced || ent.has_feature(feature) {
            return Ok(());
        }
        Err(format!(
            "当前套餐「{}」未包含「{}」能力，请升级订阅后使用。",
            ent.effective_plan_name, feature
        ))
    }

    pub async fn checkout(
        &self,
        req: &BillingCheckoutRequest,
    ) -> Result<BillingCheckoutResponse, String> {
        let hub = self.mesh.active_hub_client().await?;
        let resp = hub
            .billing_checkout(req)
            .await
            .map_err(|e| format!("订阅变更请求失败：{e}"))?;
        self.invalidate_cache();
        let _ = self.status(true).await;
        Ok(resp)
    }

    async fn refresh(&self, generation: u64) -> BillingStatusView {
        let hub_url_fallback = {
            let view = self.mesh.status_view().await;
            if view.hub_url.trim().is_empty() {
                crate::mesh::resolve_default_hub_url()
            } else {
                view.hub_url
            }
        };

        // 1. Prefer the active authenticated Mesh HubClient; otherwise probe default Hub info.
        let hub_client = self.mesh.active_hub_client().await.ok();
        let mut hub_url = hub_client
            .as_ref()
            .map(|c| c.hub_url().as_str().trim_end_matches('/').to_owned())
            .unwrap_or_else(|| hub_url_fallback.clone());

        let info_res = if let Some(ref client) = hub_client {
            client.hub_info().await.map_err(|e| e.to_string())
        } else {
            self.mesh
                .hub_auth_providers(Some(hub_url.clone()))
                .await
                .map(|(resolved, info)| {
                    hub_url = resolved;
                    info
                })
        };

        let Ok(info) = info_res else {
            let err_msg = info_res.err().unwrap_or_else(|| "Hub 不可达".to_owned());
            let mut guard = self.cache.write().unwrap_or_else(|e| e.into_inner());
            guard.fetched_at = Some(Instant::now());
            guard.generation = generation;
            guard.last_reachable = false;
            guard.last_error = Some(err_msg.clone());
            if guard.persisted.hub_url.is_empty() {
                guard.persisted.hub_url = hub_url;
            }
            return Self::project_view(&guard.persisted, false, Some(err_msg));
        };

        let plans = if let Some(ref client) = hub_client {
            client
                .billing_plans()
                .await
                .map(|r| r.plans)
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let mut token_opt: Option<SignedEntitlementToken> = None;
        let mut verified = false;
        let mut ent_err: Option<String> = None;

        if let Some(ref client) = hub_client {
            match client.billing_entitlement().await {
                Ok(tok) => {
                    if let Some(raw_pk) = info.hub_signing_key.as_deref() {
                        match EndpointId::from_str(raw_pk)
                            .ok()
                            .map(|vk| verify_entitlement_token(&vk, &tok))
                        {
                            Some(Ok(())) => {
                                verified = true;
                                token_opt = Some(tok);
                            }
                            _ => {
                                ent_err = Some("Hub 权益签名校验失败，已拒绝不可信令牌".to_owned());
                            }
                        }
                    } else {
                        ent_err = Some("Hub 未提供公钥，无法校验权益签名".to_owned());
                    }
                }
                Err(err) => {
                    ent_err = Some(format!("获取账号权益失败：{err}"));
                }
            }
        }

        let mut gateway_summary: Option<BillingGatewaySummary> = None;
        if let Some(ref client) = hub_client {
            if let Ok(gw) = client.billing_gateway().await {
                if let Some(ref llm) = self.llm {
                    let locally_disabled = is_official_gateway_locally_disabled(&self.config);
                    sync_official_gateway_to_llm_with_pref(llm, &gw, locally_disabled);
                }
                gateway_summary = Some(BillingGatewaySummary::from(&gw));
            }
        }

        let now_unix = Utc::now().timestamp();
        let next_persisted = PersistedEntitlementCache {
            hub_url,
            hub_signing_key: info.hub_signing_key.clone(),
            edition: info.edition,
            billing: info.billing,
            plans,
            token: token_opt,
            gateway: gateway_summary,
            signature_verified: verified,
            cached_at_unix: now_unix,
        };

        let _ = self.config.save_internal_json(
            INTERNAL_ENTITLEMENT_CACHE_KEY,
            "Cached Hub Ed25519-signed entitlement snapshot",
            &next_persisted,
        );

        let mut guard = self.cache.write().unwrap_or_else(|e| e.into_inner());
        guard.fetched_at = Some(Instant::now());
        guard.generation = generation;
        guard.persisted = next_persisted.clone();
        guard.last_reachable = true;
        guard.last_error = ent_err.clone();
        Self::project_view(&next_persisted, true, ent_err)
    }

    fn project_view(
        persisted: &PersistedEntitlementCache,
        hub_reachable: bool,
        error: Option<String>,
    ) -> BillingStatusView {
        let now_unix = Utc::now().timestamp();
        // Always re-verify the Ed25519 signature cryptographically against the persisted Hub
        // public key instead of blindly trusting a mutable `signature_verified: true` flag on disk.
        let crypto_ok = persisted
            .token
            .as_ref()
            .zip(persisted.hub_signing_key.as_deref())
            .and_then(|(tok, raw_pk)| {
                EndpointId::from_str(raw_pk)
                    .ok()
                    .map(|vk| verify_entitlement_token(&vk, tok).is_ok())
            })
            .unwrap_or(false);
        let (entitlement, verified, offline_grace_active) = match persisted.token.as_ref() {
            Some(tok) if persisted.signature_verified && crypto_ok => {
                let not_expired = tok.entitlement.expires_at >= now_unix;
                let within_grace =
                    !hub_reachable && (now_unix - persisted.cached_at_unix) <= OFFLINE_GRACE_SECS;
                if not_expired || within_grace {
                    (Some(tok.entitlement.clone()), true, !hub_reachable && within_grace)
                } else {
                    (None, false, false)
                }
            }
            _ => (None, false, false),
        };

        let cached_at = if persisted.cached_at_unix > 0 {
            chrono::DateTime::<Utc>::from_timestamp(persisted.cached_at_unix, 0)
                .map(|dt| dt.to_rfc3339())
        } else {
            None
        };

        BillingStatusView {
            hub_url: persisted.hub_url.clone(),
            hub_reachable,
            edition: persisted.edition,
            billing: persisted.billing.clone(),
            plans: persisted.plans.clone(),
            entitlement,
            gateway: persisted.gateway.clone(),
            signature_verified: verified,
            offline_grace_active,
            cached_at,
            error,
        }
    }
}

/// Synchronizes the Hub-provisioned official `astmora-router` gateway into local `LlmStore`
/// under managed provider ID `astmora-official`.
///
/// Guarantees:
/// - Never modifies, disables, or deletes any user BYOK provider or BYOK model route.
/// - Only sets `default_model` when no working BYOK provider/default model is configured yet.
/// - Disables `astmora-official` cleanly when the gateway is disabled, credits are depleted,
///   or the user has locally opted out via the built-in provider toggle.
pub fn sync_official_gateway_to_llm(llm: &Arc<ApiLlmClient>, gw: &BillingGatewayDto) {
    sync_official_gateway_to_llm_with_pref(llm, gw, false);
}

pub fn sync_official_gateway_to_llm_with_pref(
    llm: &Arc<ApiLlmClient>,
    gw: &BillingGatewayDto,
    locally_disabled: bool,
) {
    let Some(store) = llm.store() else {
        return;
    };
    let existing_providers = store.list_providers().unwrap_or_default();
    let prev_managed = existing_providers
        .iter()
        .find(|p| p.id == OFFICIAL_GATEWAY_PROVIDER_ID)
        .cloned();
    let has_user_byok = existing_providers
        .iter()
        .any(|p| p.id != OFFICIAL_GATEWAY_PROVIDER_ID && p.enabled && !p.api_key.trim().is_empty());

    let api_key = gw
        .api_key
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let raw_base = gw.public_base_url.trim().trim_end_matches('/');

    if !gw.enabled || api_key.is_empty() || raw_base.is_empty() {
        if let Some(mut managed) = prev_managed {
            if managed.enabled {
                managed.enabled = false;
                let _ = store.upsert_provider(&managed);
            }
        }
        for mut m in store.list_models().unwrap_or_default() {
            if m.provider_id == OFFICIAL_GATEWAY_PROVIDER_ID && m.enabled {
                m.enabled = false;
                let _ = store.upsert_model(&m);
            }
        }
        llm.clear_provider_discovered_models(OFFICIAL_GATEWAY_PROVIDER_ID);
        return;
    }

    let base_url = if raw_base.ends_with("/v1") {
        raw_base.to_owned()
    } else {
        format!("{raw_base}/v1")
    };
    let should_enable = !gw.depleted && !locally_disabled;
    let changed = prev_managed
        .as_ref()
        .map(|p| p.base_url != base_url || p.api_key != api_key || p.enabled != should_enable)
        .unwrap_or(true);

    let provider = ProviderConfig {
        id: OFFICIAL_GATEWAY_PROVIDER_ID.to_owned(),
        vendor: "astmora_router".to_owned(),
        base_url,
        api_key,
        default_protocol: Protocol::OpenAiChat,
        extra_headers: serde_json::json!({}),
        enabled: should_enable,
    };
    if let Err(err) = store.upsert_provider(&provider) {
        tracing::warn!(error = %err, "failed to upsert Hub official gateway provider");
        return;
    }

    let existing_models = store.list_models().unwrap_or_default();
    let mut synced_ids = std::collections::HashSet::new();
    for model_id in gw.models.iter().take(512) {
        let mid = model_id.trim();
        if mid.is_empty() {
            continue;
        }
        synced_ids.insert(mid.to_owned());
        // Never overwrite a model ID owned by a user BYOK provider.
        let claimed_by_user = existing_models
            .iter()
            .any(|m| m.id == mid && m.provider_id != OFFICIAL_GATEWAY_PROVIDER_ID);
        if claimed_by_user {
            continue;
        }
        let _ = store.upsert_model(&ModelConfig {
            id: mid.to_owned(),
            provider_id: OFFICIAL_GATEWAY_PROVIDER_ID.to_owned(),
            upstream_model: mid.to_owned(),
            protocol: Protocol::OpenAiChat,
            endpoint_path: None,
            context_tokens: 128_000,
            enabled: should_enable,
        });
    }
    // Disable stale official models that Hub excluded (via channel disable, health hold, or exclude_models).
    let mut pruned_stale = false;
    if !synced_ids.is_empty() {
        for mut m in existing_models {
            if m.provider_id == OFFICIAL_GATEWAY_PROVIDER_ID
                && m.enabled
                && !synced_ids.contains(&m.id)
            {
                m.enabled = false;
                let _ = store.upsert_model(&m);
                pruned_stale = true;
            }
        }
    }

    // Only auto-select a default model when the user has not configured any BYOK provider yet.
    let preferred_default = if !gw.default_model.trim().is_empty() {
        gw.default_model.trim().to_owned()
    } else {
        gw.models.first().cloned().unwrap_or_default()
    };
    if should_enable && !preferred_default.is_empty() && !has_user_byok {
        let current_default = llm.default_model();
        let current_is_valid = !current_default.trim().is_empty()
            && store
                .resolve_route(&current_default)
                .ok()
                .flatten()
                .is_some();
        if !current_is_valid {
            llm.set_default_model(preferred_default);
        }
    }

    if changed || pruned_stale {
        if should_enable {
            llm.invalidate_upstream_scan();
            let _ = llm.spawn_background_upstream_scan();
        } else {
            llm.clear_provider_discovered_models(OFFICIAL_GATEWAY_PROVIDER_ID);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use astmora_mesh::{
        identity::DeviceKeypair,
        proto::{
            sign_entitlement_snapshot, AccountSubscriptionDto, AccountUsageSummaryDto,
            PlanLimitsDto, FEATURE_REMOTE_CONTROL, PLAN_FREE, PLAN_MAX,
        },
    };

    #[test]
    fn cors_builder_handles_empty_wildcard_and_allowlist() {
        let _safe_default = build_cors_layer_from_str("");
        let _open = build_cors_layer_from_str("*");
        let _strict = build_cors_layer_from_str("https://app.astmora.ai, http://127.0.0.1:3000");

        assert!(is_trusted_default_origin("http://127.0.0.1:3000"));
        assert!(is_trusted_default_origin("http://localhost:8000"));
        assert!(is_trusted_default_origin("tauri://localhost"));
        assert!(is_trusted_default_origin("https://tauri.localhost"));
        assert!(is_trusted_default_origin("https://app.astmora.ai"));
        assert!(is_trusted_default_origin("http://192.168.31.10:3000"));
        assert!(is_trusted_default_origin("http://10.123.45.4:3000"));
        assert!(!is_trusted_default_origin("https://evil.example.com"));
        assert!(!is_trusted_default_origin("http://evil.astmora.ai.attacker.com"));
        assert!(!is_trusted_default_origin("http://astmora.ai"));
        assert!(!is_trusted_default_origin("null"));
    }

    #[test]
    fn offline_projection_preserves_verified_token_within_grace_and_expires_after() {
        let sk = DeviceKeypair::generate("test-hub").secret_key;
        let now = Utc::now().timestamp();
        let snap = EntitlementSnapshot {
            account_id: "acc_1".into(),
            edition: HubEdition::PersonalSaas,
            billing_mode: BillingMode::FreeAll,
            billing_enforced: false,
            assigned_plan_id: PLAN_FREE.into(),
            effective_plan_id: PLAN_MAX.into(),
            effective_plan_name: "个人旗舰版".into(),
            subscription: AccountSubscriptionDto::default(),
            limits: PlanLimitsDto::default(),
            usage: AccountUsageSummaryDto::default(),
            features: vec![FEATURE_REMOTE_CONTROL.into()],
            notice: None,
            issued_at: now - 10,
            expires_at: now + 3600,
        };
        let tok = sign_entitlement_snapshot(&sk, snap);
        let cache = PersistedEntitlementCache {
            hub_url: "https://hub.astmora.ai".into(),
            hub_signing_key: Some(sk.public().to_string()),
            edition: HubEdition::PersonalSaas,
            billing: BillingPublicInfo::default(),
            plans: vec![],
            token: Some(tok),
            gateway: None,
            signature_verified: true,
            cached_at_unix: now - 100,
        };
        let view = EntitlementManager::project_view(&cache, false, Some("offline".into()));
        assert!(view.signature_verified);
        assert!(view.offline_grace_active);
        assert!(view.entitlement.is_some());

        let stale = PersistedEntitlementCache {
            cached_at_unix: now - OFFLINE_GRACE_SECS - 100,
            token: cache.token.map(|mut t| {
                t.entitlement.expires_at = now - 50;
                t
            }),
            ..cache
        };
        let stale_view = EntitlementManager::project_view(&stale, false, Some("offline".into()));
        assert!(!stale_view.signature_verified);
        assert!(stale_view.entitlement.is_none());
    }

    #[test]
    fn check_feature_allows_free_all_and_enforces_subscription_feature_list() {
        use astmora_mesh::proto::FEATURE_IM_CHANNELS;

        let now = Utc::now().timestamp();
        let sk = DeviceKeypair::generate("test-hub").secret_key;

        // FreeAll mode: always allowed even if feature list is empty
        let free_all_view = BillingStatusView {
            hub_url: "https://hub.astmora.ai".into(),
            hub_reachable: true,
            edition: HubEdition::PersonalSaas,
            billing: BillingPublicInfo {
                billing_mode: BillingMode::FreeAll,
                subscriptions_enabled: false,
                ..BillingPublicInfo::default()
            },
            plans: vec![],
            entitlement: None,
            gateway: None,
            signature_verified: false,
            offline_grace_active: false,
            cached_at: None,
            error: None,
        };
        assert!(
            EntitlementManager::check_feature_against_view(&free_all_view, FEATURE_IM_CHANNELS)
                .is_ok()
        );

        // Subscription mode without feature -> blocked
        let snap_free = EntitlementSnapshot {
            account_id: "acc_free".into(),
            edition: HubEdition::PersonalSaas,
            billing_mode: BillingMode::Subscription,
            billing_enforced: true,
            assigned_plan_id: PLAN_FREE.into(),
            effective_plan_id: PLAN_FREE.into(),
            effective_plan_name: "免费版".into(),
            subscription: AccountSubscriptionDto::default(),
            limits: PlanLimitsDto::default(),
            usage: AccountUsageSummaryDto::default(),
            features: vec![FEATURE_REMOTE_CONTROL.into()],
            notice: None,
            issued_at: now - 10,
            expires_at: now + 3600,
        };
        let _tok = sign_entitlement_snapshot(&sk, snap_free.clone());
        let mut sub_view = free_all_view.clone();
        sub_view.billing.billing_mode = BillingMode::Subscription;
        sub_view.billing.subscriptions_enabled = true;
        sub_view.entitlement = Some(snap_free);
        sub_view.signature_verified = true;

        assert!(
            EntitlementManager::check_feature_against_view(&sub_view, FEATURE_REMOTE_CONTROL)
                .is_ok()
        );
        let err =
            EntitlementManager::check_feature_against_view(&sub_view, FEATURE_IM_CHANNELS)
                .expect_err("free plan without im_channels must be denied in subscription mode");
        assert!(err.contains(FEATURE_IM_CHANNELS));
    }

    #[tokio::test]
    async fn official_gateway_sync_injects_without_clobbering_byok() {
        use astmora_core::llm::{ApiLlmClient, LlmStore};

        let store = LlmStore::open_in_memory().expect("in-memory llm store");
        let llm = Arc::new(
            ApiLlmClient::new(Some(store.clone()), "").expect("create api llm client"),
        );

        let gw = BillingGatewayDto {
            enabled: true,
            public_base_url: "https://router.astmora.example".into(),
            api_key: Some("amk-official-secret-123".into()),
            key_prefix: "amk-official".into(),
            default_model: "deepseek-chat".into(),
            models: vec!["deepseek-chat".into(), "claude-sonnet-4".into()],
            credits_balance: 500_000,
            monthly_credits: 500_000,
            credits_used_30d: 0,
            billing_enforced: true,
            depleted: false,
            web_search_supported: true,
            updated_at: Utc::now().to_rfc3339(),
        };

        // 1. Fresh workspace -> auto-injects `astmora-official`, models, and default model.
        sync_official_gateway_to_llm(&llm, &gw);
        let providers = store.list_providers().unwrap();
        let official = providers
            .iter()
            .find(|p| p.id == OFFICIAL_GATEWAY_PROVIDER_ID)
            .expect("official provider injected");
        assert_eq!(official.base_url, "https://router.astmora.example/v1");
        assert_eq!(official.api_key, "amk-official-secret-123");
        assert!(official.enabled);
        assert_eq!(llm.default_model(), "deepseek-chat");

        // 2. User configures BYOK provider + own default -> subsequent sync must NOT clobber BYOK.
        store
            .upsert_provider(&ProviderConfig {
                id: "my-byok".into(),
                vendor: "openai".into(),
                base_url: "https://api.openai.com/v1".into(),
                api_key: "sk-user-byok".into(),
                default_protocol: Protocol::OpenAiResponses,
                extra_headers: serde_json::json!({}),
                enabled: true,
            })
            .unwrap();
        store
            .upsert_model(&ModelConfig {
                id: "gpt-5".into(),
                provider_id: "my-byok".into(),
                upstream_model: "gpt-5".into(),
                protocol: Protocol::OpenAiResponses,
                endpoint_path: None,
                context_tokens: 128_000,
                enabled: true,
            })
            .unwrap();
        llm.set_default_model("gpt-5");

        let mut depleted_gw = gw.clone();
        depleted_gw.depleted = true;
        sync_official_gateway_to_llm(&llm, &depleted_gw);
        assert_eq!(llm.default_model(), "gpt-5");
        let after = store.list_providers().unwrap();
        assert!(!after
            .iter()
            .find(|p| p.id == OFFICIAL_GATEWAY_PROVIDER_ID)
            .unwrap()
            .enabled);
        assert!(after.iter().find(|p| p.id == "my-byok").unwrap().enabled);

        // 3. Respects local opt-out preference even when Hub reports healthy credits.
        sync_official_gateway_to_llm_with_pref(&llm, &gw, true);
        let opted_out = store.list_providers().unwrap();
        assert!(!opted_out
            .iter()
            .find(|p| p.id == OFFICIAL_GATEWAY_PROVIDER_ID)
            .unwrap()
            .enabled);
        let opted_out_models = store.list_models().unwrap();
        assert!(opted_out_models
            .iter()
            .filter(|m| m.provider_id == OFFICIAL_GATEWAY_PROVIDER_ID)
            .all(|m| !m.enabled));
    }

    #[test]
    fn offline_cache_re_verifies_ed25519_signature_and_rejects_tampering() {
        let sk = DeviceKeypair::generate("entitlement-test").secret_key;
        let now = Utc::now().timestamp();
        let snap = EntitlementSnapshot {
            account_id: "acc_test".into(),
            edition: HubEdition::PersonalSaas,
            billing_mode: BillingMode::Subscription,
            billing_enforced: true,
            assigned_plan_id: "free".into(),
            effective_plan_id: "free".into(),
            effective_plan_name: "Free".into(),
            subscription: AccountSubscriptionDto::default(),
            limits: PlanLimitsDto::default(),
            usage: AccountUsageSummaryDto::default(),
            features: vec![],
            notice: None,
            issued_at: now - 5,
            expires_at: now + 3600,
        };
        let mut tok = sign_entitlement_snapshot(&sk, snap);
        let valid_cache = PersistedEntitlementCache {
            hub_url: "https://hub.example".into(),
            hub_signing_key: Some(sk.public().to_string()),
            edition: HubEdition::PersonalSaas,
            billing: BillingPublicInfo::default(),
            plans: vec![],
            token: Some(tok.clone()),
            gateway: None,
            signature_verified: true,
            cached_at_unix: now,
        };
        let ok_view = EntitlementManager::project_view(&valid_cache, false, None);
        assert!(ok_view.signature_verified);
        assert!(ok_view.entitlement.is_some());

        // Tamper payload on disk while keeping `signature_verified: true` -> MUST be rejected!
        tok.entitlement.effective_plan_id = "max".into();
        let tampered_cache = PersistedEntitlementCache {
            token: Some(tok),
            ..valid_cache
        };
        let bad_view = EntitlementManager::project_view(&tampered_cache, false, None);
        assert!(!bad_view.signature_verified);
        assert!(bad_view.entitlement.is_none());
    }
}
