//! Centralized configuration for `astmora-hub`.
//!
//! Consolidates startup flags and environment variables into typed structs so `main.rs`
//! never mutates process-wide env vars and `server.rs` stays purely declarative.

use std::{net::SocketAddr, path::PathBuf};

use astmora_mesh::proto::{
    validate_hubnet_domain_suffix, BillingMode, BillingPublicInfo, HubEdition, HubNetConfig,
    DEFAULT_HUBNET_DOMAIN_SUFFIX, DEFAULT_PUBLIC_DOMAIN_BASE, PLAN_FREE, PLAN_MAX,
};
use url::Url;

use crate::{blob_store::DEFAULT_MAX_FILE_BYTES, store::GatewayBridgeConfig};

/// Core network, storage, and registration settings for [`crate::HubServer`].
#[derive(Clone, Debug)]
pub struct HubConfig {
    pub http_bind: SocketAddr,
    pub relay_bind: SocketAddr,
    /// Optional explicit UDP bind address for QUIC Address Discovery (QAD).
    /// When `None`, automatically derives `(relay_bind.ip(), relay_bind.port() + 1)`
    /// (or port `0` when `relay_bind.port() == 0`) so QAD is enabled out of the box.
    pub relay_quic_bind: Option<SocketAddr>,
    /// Disable the embedded QAD UDP listener (defaults to `false`, i.e. QAD enabled).
    pub disable_relay_quic: bool,
    pub public_hub_url: Option<Url>,
    pub public_relay_url: Option<Url>,
    pub db_path: Option<PathBuf>,
    pub allow_register: bool,
    pub allow_anonymous_enroll: bool,
    pub access_key: Option<String>,
    pub addr_ttl_secs: i64,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            http_bind: "127.0.0.1:16880".parse().unwrap(),
            relay_bind: "127.0.0.1:16881".parse().unwrap(),
            relay_quic_bind: None,
            disable_relay_quic: false,
            public_hub_url: None,
            public_relay_url: None,
            db_path: Some(PathBuf::from("astmora-hub.db")),
            allow_register: true,
            allow_anonymous_enroll: true,
            access_key: None,
            addr_ttl_secs: 300,
        }
    }
}

/// Typed runtime defaults resolved once at boot (CLI flags override environment variables).
#[derive(Clone, Debug)]
pub struct HubRuntimeOptions {
    pub max_file_bytes: usize,
    pub admin_key: Option<String>,
    pub public_domain_base: String,
    pub require_email_register: bool,
    pub default_billing: BillingPublicInfo,
    pub default_hubnet: HubNetConfig,
    pub default_gateway: GatewayBridgeConfig,
    /// Optional legacy standalone `astmora-router` `config.yaml` path for one-time auto-import
    /// when `hub_settings['gateway_engine_config']` has not been initialized yet.
    pub legacy_router_config_path: Option<PathBuf>,
    pub default_admin_user: String,
    pub default_admin_password: String,
}

impl HubRuntimeOptions {
    pub fn from_env() -> Self {
        let edition = std::env::var("ASTMORA_HUB_EDITION")
            .ok()
            .map(|s| HubEdition::from_str_lossy(&s))
            .unwrap_or(HubEdition::PersonalSaas);
        let billing_mode = std::env::var("ASTMORA_HUB_BILLING_MODE")
            .ok()
            .map(|s| BillingMode::from_str_lossy(&s))
            .unwrap_or(BillingMode::FreeAll);
        let free_all_effective_plan_id = std::env::var("ASTMORA_HUB_FREE_ALL_PLAN")
            .ok()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| PLAN_MAX.to_owned());
        let self_serve_checkout_enabled = env_bool("ASTMORA_HUB_SELF_SERVE_CHECKOUT");
        let billing_notice = env_non_empty("ASTMORA_HUB_BILLING_NOTICE");
        let default_billing = BillingPublicInfo {
            edition,
            billing_mode,
            subscriptions_enabled: billing_mode == BillingMode::Subscription,
            default_plan_id: PLAN_FREE.to_owned(),
            free_all_effective_plan_id,
            self_serve_checkout_enabled,
            notice: billing_notice,
        };

        let default_hubnet = HubNetConfig {
            enabled: env_bool("ASTMORA_HUB_HUBNET_ENABLED"),
            domain_suffix: env_non_empty("ASTMORA_HUB_HUBNET_SUFFIX")
                .and_then(|s| validate_hubnet_domain_suffix(&s).ok())
                .unwrap_or_else(|| DEFAULT_HUBNET_DOMAIN_SUFFIX.to_owned()),
            allow_self_claim_domain: std::env::var("ASTMORA_HUB_HUBNET_ALLOW_SELF_CLAIM")
                .ok()
                .map(|s| {
                    !matches!(
                        s.trim().to_ascii_lowercase().as_str(),
                        "0" | "false" | "no" | "off"
                    )
                })
                .unwrap_or(true),
        };

        let public_domain_base = env_non_empty("ASTMORA_HUB_PUBLIC_DOMAIN")
            .map(|s| s.trim_matches('.').to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_PUBLIC_DOMAIN_BASE.to_owned());

        let legacy_router_config_path = env_non_empty("ASTMORA_HUB_ROUTER_CONFIG").map(PathBuf::from);
        let default_admin_user =
            env_non_empty("ASTMORA_HUB_ADMIN_USER").unwrap_or_else(|| "admin".to_owned());
        let default_admin_password =
            env_non_empty("ASTMORA_HUB_ADMIN_PASSWORD").unwrap_or_else(|| "admin123".to_owned());

        Self {
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            admin_key: env_non_empty("ASTMORA_HUB_ADMIN_KEY"),
            public_domain_base,
            require_email_register: env_bool("ASTMORA_HUB_REQUIRE_EMAIL_REGISTER"),
            default_billing,
            default_hubnet,
            default_gateway: default_gateway_config_from_env(),
            legacy_router_config_path,
            default_admin_user,
            default_admin_password,
        }
    }
}

pub fn default_gateway_config_from_env() -> GatewayBridgeConfig {
    let router_url = env_non_empty("ASTMORA_HUB_ROUTER_URL")
        .map(|s| s.trim_end_matches('/').to_owned())
        .unwrap_or_default();
    let router_public_url = env_non_empty("ASTMORA_HUB_ROUTER_PUBLIC_URL")
        .map(|s| s.trim_end_matches('/').to_owned())
        .unwrap_or_default();
    let router_admin_token = env_non_empty("ASTMORA_HUB_ROUTER_ADMIN_TOKEN").unwrap_or_default();
    let internal_token = env_non_empty("ASTMORA_HUB_ROUTER_INTERNAL_TOKEN").unwrap_or_default();
    let default_model = env_non_empty("ASTMORA_HUB_GATEWAY_DEFAULT_MODEL").unwrap_or_default();
    let models = std::env::var("ASTMORA_HUB_GATEWAY_MODELS")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let external_configured = !router_url.is_empty() && !router_admin_token.is_empty();
    let mode = env_non_empty("ASTMORA_HUB_GATEWAY_MODE")
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| matches!(s.as_str(), "embedded" | "external"))
        .unwrap_or_else(|| {
            if external_configured {
                "external".to_owned()
            } else {
                "embedded".to_owned()
            }
        });
    GatewayBridgeConfig {
        mode,
        enabled: true,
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

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn env_bool(key: &str) -> bool {
    std::env::var(key)
        .ok()
        .is_some_and(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}
