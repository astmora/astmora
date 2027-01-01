use std::collections::HashSet;

use astmora_mesh::proto::{
    sign_entitlement_snapshot, AdminAdjustCreditsRequest, AdminSetAccountSubscriptionRequest,
    AdminUpdateBillingConfigRequest, AdminUpsertPlanRequest, BillingCheckoutRequest,
    BillingCheckoutResponse, BillingMode, BillingPlanDto, BillingPlansResponse, BillingPublicInfo,
    EntitlementSnapshot, HubBellEvent, SignedEntitlementToken, PLAN_FREE,
};
use axum::{
    extract::{Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    Json,
};
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use tower_http::cors::{AllowOrigin, Any, CorsLayer};

use crate::{
    auth::{authenticate_device_signature, authenticate_session, extract_bearer_token},
    http::{path_and_query_from_req, ApiError, AppState, ClientIp},
    api::mesh_groups::verify_hub_admin_key,
};

const ENTITLEMENT_TTL_SECS: i64 = 3600;

#[derive(Clone, Copy, Debug)]
pub enum QuotaKind {
    Devices,
    Groups,
    MeshGroups,
    DomainRoutes,
}

impl QuotaKind {
    fn key(self) -> &'static str {
        match self {
            Self::Devices => "max_devices",
            Self::Groups => "max_groups",
            Self::MeshGroups => "max_mesh_groups",
            Self::DomainRoutes => "max_domain_routes",
        }
    }

    fn label_zh(self) -> &'static str {
        match self {
            Self::Devices => "设备数量",
            Self::Groups => "协作群组数量",
            Self::MeshGroups => "Mesh 组网分组数量",
            Self::DomainRoutes => "自定义公网域名路由数量",
        }
    }
}

/// Returns true when a browser `Origin` belongs to a trusted local/desktop/mobile/LAN/Mesh
/// or official `https://*.astmora.ai` surface (rejects arbitrary public sites like `https://evil.com`).
pub(crate) fn is_trusted_hub_default_origin(origin: &str) -> bool {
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

/// Builds the Hub HTTP CORS layer from `ASTMORA_HUB_CORS_ORIGINS`.
///
/// - When unset: allows trusted local, Tauri/Android WebView, LAN/Mesh, and `https://*.astmora.ai`
///   origins while blocking arbitrary public websites.
/// - When explicitly set to `*`: allows any origin (operator opt-in).
/// - When set to comma-separated origins (e.g. `https://app.astmora.ai,https://hub.astmora.ai`):
///   restricts cross-origin access strictly to the configured allowlist.
pub fn build_hub_cors_layer() -> CorsLayer {
    let raw = std::env::var("ASTMORA_HUB_CORS_ORIGINS").unwrap_or_default();
    let trimmed = raw.trim();
    if trimmed == "*" {
        return CorsLayer::permissive();
    }
    if trimmed.is_empty() {
        return CorsLayer::new()
            .allow_origin(AllowOrigin::predicate(|origin, _| {
                origin.to_str().is_ok_and(is_trusted_hub_default_origin)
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
                origin.to_str().is_ok_and(is_trusted_hub_default_origin)
            }))
            .allow_methods(Any)
            .allow_headers(Any);
    }
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_methods(Any)
        .allow_headers(Any)
}

pub async fn resolve_billing_config(state: &AppState) -> BillingPublicInfo {
    state
        .store
        .get_billing_config(&state.default_billing)
        .await
        .unwrap_or_else(|_| state.default_billing.clone())
}

pub async fn resolve_account_entitlement(
    state: &AppState,
    account_id: &str,
) -> Result<SignedEntitlementToken, ApiError> {
    let now = Utc::now();
    let cfg = resolve_billing_config(state).await;
    let sub = state
        .store
        .get_account_subscription(account_id, &cfg.default_plan_id, now)
        .await?;
    let usage = state.store.get_account_usage_summary(account_id, now).await?;

    let billing_enforced = cfg.billing_mode == BillingMode::Subscription;

    let effective_plan_id = if !billing_enforced {
        cfg.free_all_effective_plan_id.clone()
    } else if matches!(sub.status.as_str(), "active" | "trialing") {
        sub.plan_id.clone()
    } else {
        cfg.default_plan_id.clone()
    };

    let effective_plan: BillingPlanDto = match state.store.get_billing_plan(&effective_plan_id).await? {
        Some(p) => p,
        None => match state.store.get_billing_plan(&cfg.default_plan_id).await? {
            Some(p) => p,
            None => state
                .store
                .get_billing_plan(PLAN_FREE)
                .await?
                .ok_or_else(|| {
                    ApiError::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "default billing plan missing from hub store",
                    )
                })?,
        },
    };

    let issued_at = now.timestamp();
    let expires_at = (now + Duration::seconds(ENTITLEMENT_TTL_SECS)).timestamp();

    // If a valid, non-expired offline Enterprise License is installed, unlock its enterprise limits & features.
    let mut edition = cfg.edition;
    let mut limits = effective_plan.limits;
    let mut features = effective_plan.features;
    let mut plan_id = effective_plan.id.clone();
    let mut plan_name = effective_plan.name.clone();
    let mut effective_enforced = billing_enforced;

    if let Some(signed_lic) =
        active_verified_enterprise_license(state.store.as_ref(), state.signing_key.public(), issued_at)
            .await
    {
        edition = signed_lic.license.edition;
        plan_id = astmora_mesh::proto::PLAN_ENTERPRISE.to_owned();
        plan_name = format!("企业私有化版 ({})", signed_lic.license.org_name);
        effective_enforced = false;
        limits.max_devices = signed_lic.license.max_devices;
        limits.max_groups = 0;
        limits.max_mesh_groups = 0;
        limits.max_domain_routes = 0;
        if !signed_lic.license.features.is_empty() {
            features = signed_lic.license.features;
        }
    }

    let snapshot = EntitlementSnapshot {
        account_id: account_id.to_owned(),
        edition,
        billing_mode: cfg.billing_mode,
        billing_enforced: effective_enforced,
        assigned_plan_id: sub.plan_id.clone(),
        effective_plan_id: plan_id,
        effective_plan_name: plan_name,
        subscription: sub,
        limits,
        usage,
        features,
        notice: cfg.notice,
        issued_at,
        expires_at,
    };
    Ok(sign_entitlement_snapshot(&state.signing_key, snapshot))
}

pub fn resolve_license_issuer_key_from_pubkey(
    hub_pubkey: astmora_mesh::EndpointId,
) -> astmora_mesh::EndpointId {
    if let Ok(raw) = std::env::var("ASTMORA_HUB_LICENSE_ISSUER_PUBKEY") {
        let trimmed = raw.trim();
        if let Ok(id) = trimmed.parse::<astmora_mesh::EndpointId>() {
            return id;
        }
    }
    hub_pubkey
}

fn resolve_license_issuer_key(state: &AppState) -> astmora_mesh::EndpointId {
    resolve_license_issuer_key_from_pubkey(state.signing_key.public())
}

/// Returns the currently installed offline Enterprise License if present, validly signed by the
/// configured issuer key, and not expired at `now_unix`.
pub async fn active_verified_enterprise_license(
    store: &dyn crate::store::HubStore,
    hub_pubkey: astmora_mesh::EndpointId,
    now_unix: i64,
) -> Option<astmora_mesh::proto::SignedEnterpriseLicense> {
    let signed_lic = store.get_active_enterprise_license().await.ok().flatten()?;
    let issuer = resolve_license_issuer_key_from_pubkey(hub_pubkey);
    astmora_mesh::proto::verify_enterprise_license(&issuer, &signed_lic, now_unix)
        .ok()
        .map(|()| signed_lic)
}

/// Enforces `max_seats` on account registration when an active verified Enterprise License sets
/// a non-zero seat cap.
pub async fn enforce_enterprise_seat_quota(state: &AppState) -> Result<(), ApiError> {
    let now = Utc::now();
    let Some(lic) = active_verified_enterprise_license(
        state.store.as_ref(),
        state.signing_key.public(),
        now.timestamp(),
    )
    .await
    else {
        return Ok(());
    };
    let max_seats = lic.license.max_seats;
    if max_seats == 0 {
        return Ok(());
    }
    let accounts = state.store.admin_list_accounts(now).await?;
    let active_seats = accounts
        .iter()
        .filter(|a| a.disabled_at.is_none())
        .count() as u32;
    if active_seats < max_seats {
        return Ok(());
    }
    let msg = format!(
        "企业授权证书「{}」的席位上限为 {}（当前已激活 {}），请联系管理员扩容或停用闲置账号。",
        lic.license.org_name, max_seats, active_seats
    );
    Err(ApiError::with_payload(
        StatusCode::PAYMENT_REQUIRED,
        msg.clone(),
        json!({
            "error": "enterprise_seat_quota_exceeded",
            "quota": "max_seats",
            "current": active_seats,
            "limit": max_seats,
            "plan_id": astmora_mesh::proto::PLAN_ENTERPRISE,
            "message": msg,
        }),
    ))
}

/// Resolves the effective max file upload size (in bytes) for `account_id`:
/// - In `free_all` mode (or when plan sets `max_file_bytes == 0`): uses global `state.max_file_bytes`.
/// - In `subscription` mode: clamps to `min(state.max_file_bytes, plan.limits.max_file_bytes)`
///   and returns `(effective_limit, is_plan_capped, plan_name)`.
pub async fn resolve_effective_max_file_bytes(
    state: &AppState,
    account_id: &str,
) -> (usize, bool, String) {
    let global_max = state.max_file_bytes;
    let Ok(tok) = resolve_account_entitlement(state, account_id).await else {
        return (global_max, false, String::new());
    };
    if !tok.entitlement.billing_enforced {
        return (global_max, false, tok.entitlement.effective_plan_name);
    }
    let plan_max = tok.entitlement.limits.max_file_bytes as usize;
    if plan_max > 0 && plan_max < global_max {
        (plan_max, true, tok.entitlement.effective_plan_name)
    } else {
        (global_max, false, tok.entitlement.effective_plan_name)
    }
}

/// Checks whether `account_id` is allowed to create one more resource of `kind`.
///
/// - In `free_all` mode: always returns `Ok(())` (zero blocking).
/// - In `subscription` mode: enforces the active plan limit (`0` = unlimited) and returns
///   HTTP `402 Payment Required` with structured upgrade context when exceeded.
pub async fn enforce_account_quota(
    state: &AppState,
    account_id: &str,
    kind: QuotaKind,
) -> Result<(), ApiError> {
    let now = Utc::now();
    if let Some(lic) = active_verified_enterprise_license(
        state.store.as_ref(),
        state.signing_key.public(),
        now.timestamp(),
    )
    .await
    {
        if matches!(kind, QuotaKind::Devices) && lic.license.max_devices > 0 {
            let devices = state.store.admin_list_devices(now).await?;
            let active_devices = devices
                .iter()
                .filter(|d| d.revoked_at.is_none())
                .count() as u32;
            if active_devices >= lic.license.max_devices {
                let msg = format!(
                    "企业授权证书「{}」的设备总数上限为 {}（当前已注册 {}），请吊销闲置设备或升级授权。",
                    lic.license.org_name, lic.license.max_devices, active_devices
                );
                return Err(ApiError::with_payload(
                    StatusCode::PAYMENT_REQUIRED,
                    msg.clone(),
                    json!({
                        "error": "quota_exceeded",
                        "quota": kind.key(),
                        "current": active_devices,
                        "limit": lic.license.max_devices,
                        "plan_id": astmora_mesh::proto::PLAN_ENTERPRISE,
                        "plan_name": format!("企业私有化版 ({})", lic.license.org_name),
                        "billing_mode": "enterprise",
                        "message": msg,
                    }),
                ));
            }
        }
        return Ok(());
    }

    let token = resolve_account_entitlement(state, account_id).await?;
    let ent = &token.entitlement;
    if !ent.billing_enforced {
        return Ok(());
    }
    let (current, limit) = match kind {
        QuotaKind::Devices => (ent.usage.active_devices, ent.limits.max_devices),
        QuotaKind::Groups => (ent.usage.owned_groups, ent.limits.max_groups),
        QuotaKind::MeshGroups => (ent.usage.owned_mesh_groups, ent.limits.max_mesh_groups),
        QuotaKind::DomainRoutes => (ent.usage.domain_routes, ent.limits.max_domain_routes),
    };
    if limit == 0 || current < limit {
        return Ok(());
    }
    let msg = format!(
        "当前套餐「{}」的{}上限为 {}（已使用 {}），请升级订阅或清理闲置资源后重试。",
        ent.effective_plan_name,
        kind.label_zh(),
        limit,
        current
    );
    Err(ApiError::with_payload(
        StatusCode::PAYMENT_REQUIRED,
        msg.clone(),
        json!({
            "error": "quota_exceeded",
            "quota": kind.key(),
            "current": current,
            "limit": limit,
            "plan_id": ent.effective_plan_id,
            "plan_name": ent.effective_plan_name,
            "billing_mode": ent.billing_mode.as_str(),
            "message": msg,
        }),
    ))
}

fn broadcast_entitlement_changed(state: &AppState, node_ids: &[String], reason: &str) {
    let mut seen = HashSet::new();
    for nid in node_ids {
        if seen.insert(nid.as_str()) {
            state.bell_hub.notify_node(
                nid,
                HubBellEvent::EntitlementChanged {
                    reason: reason.to_owned(),
                },
            );
        }
    }
}

// ============================================================================
// Public & Account Billing Endpoints
// ============================================================================

pub async fn get_public_billing_plans(
    State(state): State<AppState>,
) -> Result<Json<BillingPlansResponse>, ApiError> {
    let billing = resolve_billing_config(&state).await;
    let plans = state.store.list_billing_plans(false).await?;
    Ok(Json(BillingPlansResponse {
        edition: billing.edition,
        billing,
        plans,
    }))
}

/// Returns the Ed25519-signed `SignedEntitlementToken` for the calling account.
/// Accepts either Account Bearer Session OR Ed25519 Device Signature.
pub async fn get_account_entitlement(
    State(state): State<AppState>,
    req: Request,
) -> Result<Json<SignedEntitlementToken>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();

    let account_id = if extract_bearer_token(&headers).is_some() {
        match authenticate_session(state.store.as_ref(), &headers).await {
            Ok(acc) => acc.id,
            Err(_) => {
                let dev = authenticate_device_signature(
                    state.store.as_ref(),
                    &state.replay_cache,
                    &method,
                    &pq,
                    &headers,
                    &[],
                )
                .await?;
                dev.account_id
            }
        }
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
        dev.account_id
    };

    let token = resolve_account_entitlement(&state, &account_id).await?;
    Ok(Json(token))
}

/// Account self-serve plan checkout / switch endpoint.
/// - In `free_all` mode: explains that full personal capabilities are currently free.
/// - In `subscription` mode with `self_serve_checkout_enabled=true` (staging / trial / free switch):
///   activates the requested public personal plan immediately and returns the refreshed signed token.
/// - In `subscription` mode with `self_serve_checkout_enabled=false`:
///   allows downgrading to `free` directly, and returns a structured `payment_required` payload
///   ready for Stripe / Alipay / WeChat Pay checkout integration on paid plans.
pub async fn billing_checkout(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<BillingCheckoutRequest>,
) -> Result<Json<BillingCheckoutResponse>, ApiError> {
    let account = authenticate_session(state.store.as_ref(), &headers).await?;
    let cfg = resolve_billing_config(&state).await;
    let plan_id = body.plan_id.trim().to_ascii_lowercase();
    let plan = state
        .store
        .get_billing_plan(&plan_id)
        .await?
        .filter(|p| p.is_public)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, format!("套餐 '{plan_id}' 不存在或不可公开订阅")))?;

    if cfg.billing_mode == BillingMode::FreeAll {
        let tok = resolve_account_entitlement(&state, &account.id).await?;
        return Ok(Json(BillingCheckoutResponse {
            ok: true,
            mode: "free_all".to_owned(),
            message: "当前处于全免费开放模式，所有个人版权益已自动解锁，无需付费订阅。".to_owned(),
            checkout_url: None,
            entitlement: Some(tok),
        }));
    }

    let cycle = body
        .billing_cycle
        .as_deref()
        .unwrap_or("monthly")
        .trim()
        .to_ascii_lowercase();
    let duration_days = if cycle == "yearly" || cycle == "annual" {
        365
    } else {
        30
    };

    let is_free_target = plan.price_monthly_cents == 0 && plan.price_yearly_cents == 0;
    if is_free_target || cfg.self_serve_checkout_enabled {
        let sub_req = AdminSetAccountSubscriptionRequest {
            plan_id: plan.id.clone(),
            status: Some("active".to_owned()),
            source: Some("self_serve".to_owned()),
            duration_days: if is_free_target {
                None
            } else {
                Some(duration_days)
            },
            cancel_at_period_end: Some(false),
            note: Some(format!("self_serve:{cycle}")),
        };
        state
            .store
            .set_account_subscription(&account.id, &sub_req, Utc::now())
            .await?;
        let _ = state
            .store
            .write_audit_log(
                None,
                "billing.self_serve_switch",
                &account.id,
                json!({ "plan_id": plan.id, "cycle": cycle }),
            )
            .await;
        if let Ok(nodes) = state.store.list_account_node_ids(&account.id).await {
            broadcast_entitlement_changed(&state, &nodes, "subscription_updated");
        }
        crate::api::gateway::spawn_sync_account_gateway_state(state.clone(), account.id.clone());
        let tok = resolve_account_entitlement(&state, &account.id).await?;
        return Ok(Json(BillingCheckoutResponse {
            ok: true,
            mode: if is_free_target {
                "switched_free".to_owned()
            } else {
                "self_serve_activated".to_owned()
            },
            message: format!("已切换至「{}」", plan.name),
            checkout_url: None,
            entitlement: Some(tok),
        }));
    }

    Ok(Json(BillingCheckoutResponse {
        ok: false,
        mode: "payment_provider_unconfigured".to_owned(),
        message: format!(
            "当前 Hub 尚未配置在线支付渠道（Stripe / 支付宝 / 微信支付），请联系管理员开通「{}」或开启自助切换。",
            plan.name
        ),
        checkout_url: None,
        entitlement: None,
    }))
}

// ============================================================================
// Admin Billing & Switch Endpoints (`X-Astmora-Hub-Key`)
// ============================================================================

pub async fn admin_get_billing_config(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let billing = resolve_billing_config(&state).await;
    let plans = state.store.list_billing_plans(true).await?;
    Ok(Json(json!({
        "billing": billing,
        "plans": plans,
    })))
}

pub async fn admin_update_billing_config(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(body): Json<AdminUpdateBillingConfigRequest>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let now = Utc::now();
    let updated = state
        .store
        .update_billing_config(&state.default_billing, &body, now)
        .await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin.billing_config.update",
            updated.billing_mode.as_str(),
            json!({
                "edition": updated.edition.as_str(),
                "billing_mode": updated.billing_mode.as_str(),
                "subscriptions_enabled": updated.subscriptions_enabled,
                "default_plan_id": updated.default_plan_id,
                "free_all_effective_plan_id": updated.free_all_effective_plan_id,
                "self_serve_checkout_enabled": updated.self_serve_checkout_enabled,
                "notice": updated.notice,
            }),
        )
        .await;
    if let Ok(online_nodes) = state.store.list_online_node_ids(now).await {
        broadcast_entitlement_changed(&state, &online_nodes, "billing_mode_changed");
    }
    crate::api::gateway::spawn_sync_all_gateway_accounts(state.clone());
    Ok(Json(json!({
        "ok": true,
        "billing": updated,
    })))
}

pub async fn admin_list_billing_plans(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let plans = state.store.list_billing_plans(true).await?;
    Ok(Json(json!({ "plans": plans })))
}

pub async fn admin_upsert_billing_plan(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Path(plan_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<AdminUpsertPlanRequest>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let now = Utc::now();
    let plan = state.store.upsert_billing_plan(&plan_id, &body, now).await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin.billing_plan.upsert",
            &plan.id,
            json!({
                "name": plan.name,
                "price_monthly_cents": plan.price_monthly_cents,
                "price_yearly_cents": plan.price_yearly_cents,
                "limits": plan.limits,
                "is_public": plan.is_public,
            }),
        )
        .await;
    if let Ok(online_nodes) = state.store.list_online_node_ids(now).await {
        broadcast_entitlement_changed(&state, &online_nodes, "billing_plan_updated");
    }
    Ok(Json(json!({ "ok": true, "plan": plan })))
}

pub async fn admin_set_account_subscription(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Path(account_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<AdminSetAccountSubscriptionRequest>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let now = Utc::now();
    let sub = state
        .store
        .set_account_subscription(&account_id, &body, now)
        .await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin.account_subscription.set",
            &account_id,
            json!({
                "plan_id": sub.plan_id,
                "status": sub.status,
                "source": sub.source,
                "current_period_end": sub.current_period_end,
            }),
        )
        .await;
    if let Ok(nodes) = state.store.list_account_node_ids(&account_id).await {
        broadcast_entitlement_changed(&state, &nodes, "account_subscription_changed");
    }
    crate::api::gateway::spawn_sync_account_gateway_state(state.clone(), account_id.clone());
    let entitlement = resolve_account_entitlement(&state, &account_id).await?;
    Ok(Json(json!({
        "ok": true,
        "subscription": sub,
        "entitlement": entitlement,
    })))
}

#[derive(Debug, Default, Deserialize)]
pub struct LedgerQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

pub async fn admin_adjust_account_credits(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Path(account_id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<AdminAdjustCreditsRequest>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let now = Utc::now();
    let entry = state
        .store
        .adjust_account_credits(&account_id, &body, now)
        .await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin.account_credits.adjust",
            &account_id,
            json!({
                "delta": entry.delta,
                "balance_after": entry.balance_after,
                "reason": entry.reason,
                "ref_id": entry.ref_id,
            }),
        )
        .await;
    if let Ok(nodes) = state.store.list_account_node_ids(&account_id).await {
        broadcast_entitlement_changed(&state, &nodes, "account_credits_adjusted");
    }
    crate::api::gateway::spawn_sync_account_gateway_state(state.clone(), account_id.clone());
    Ok(Json(json!({ "ok": true, "entry": entry })))
}

pub async fn admin_list_account_credits(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    Path(account_id): Path<String>,
    Query(query): Query<LedgerQuery>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let entries = state
        .store
        .list_account_credit_ledger(&account_id, query.limit.unwrap_or(50))
        .await?;
    Ok(Json(json!({ "entries": entries })))
}

pub async fn admin_get_enterprise_license(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let now = Utc::now().timestamp();
    let issuer = resolve_license_issuer_key(&state);
    let stored = state.store.get_active_enterprise_license().await?;
    let valid = stored
        .as_ref()
        .is_some_and(|s| astmora_mesh::proto::verify_enterprise_license(&issuer, s, now).is_ok());
    Ok(Json(json!({
        "installed": stored.is_some(),
        "valid": valid,
        "expected_issuer_key": issuer.to_string(),
        "license": stored,
    })))
}

pub async fn admin_install_enterprise_license(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Json(signed): Json<astmora_mesh::proto::SignedEnterpriseLicense>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let now = Utc::now();
    let issuer = resolve_license_issuer_key(&state);
    astmora_mesh::proto::verify_enterprise_license(&issuer, &signed, now.timestamp()).map_err(
        |_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "企业授权证书验签失败或已过期（请检查签发公钥与有效期）",
            )
        },
    )?;
    state
        .store
        .install_enterprise_license(&signed, now)
        .await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin.enterprise_license.install",
            &signed.license.id,
            json!({
                "org_name": signed.license.org_name,
                "max_seats": signed.license.max_seats,
                "max_devices": signed.license.max_devices,
                "expires_at": signed.license.expires_at,
            }),
        )
        .await;
    if let Ok(nodes) = state.store.list_online_node_ids(now).await {
        broadcast_entitlement_changed(&state, &nodes, "enterprise_license_installed");
    }
    Ok(Json(json!({
        "ok": true,
        "valid": true,
        "license": signed,
    })))
}

pub async fn admin_delete_enterprise_license(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_key(&state, &headers, &client_ip)?;
    let removed = state.store.delete_enterprise_license().await?;
    if removed {
        let now = Utc::now();
        let _ = state
            .store
            .write_audit_log(None, "admin.enterprise_license.delete", "active", json!({}))
            .await;
        if let Ok(nodes) = state.store.list_online_node_ids(now).await {
            broadcast_entitlement_changed(&state, &nodes, "enterprise_license_removed");
        }
    }
    Ok(Json(json!({ "ok": true, "removed": removed })))
}
