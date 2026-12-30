use std::{collections::BTreeMap, net::SocketAddr};

use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64_URL, Engine as _};
use curve25519_dalek::edwards::CompressedEdwardsY;
use iroh_base::{EndpointId, SecretKey, Signature};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};
use thiserror::Error;
use url::Url;

pub const HEADER_NODE_ID: &str = "x-astmora-node-id";
pub const HEADER_TIMESTAMP: &str = "x-astmora-timestamp";
pub const HEADER_NONCE: &str = "x-astmora-nonce";
pub const HEADER_SIGNATURE: &str = "x-astmora-signature";
pub const HEADER_HUB_KEY: &str = "x-astmora-hub-key";

pub const DEFAULT_OFFICIAL_HUB_URL: &str = "https://hub.astmora.ai";

/// Fixed Astmora Mesh default port triplet (`16880` / `16881` / `16882`):
/// - `16880`: Hub HTTP/WebSocket control plane (TCP) & Node direct P2P QUIC transport (UDP)
/// - `16881`: Hub / Node Relay HTTP/WS Upgrade transport (TCP)
/// - `16882`: Hub / Node QAD (QUIC Address Discovery) hole-punching probe (UDP)
pub const DEFAULT_HUB_HTTP_PORT: u16 = 16880;
pub const DEFAULT_NODE_QUIC_PORT: u16 = 16880;
pub const DEFAULT_RELAY_PORT: u16 = 16881;
pub const DEFAULT_RELAY_QUIC_PORT: u16 = 16882;
pub const HEADER_FILE_META: &str = "x-astmora-file-meta";
pub const HEADER_PACKAGE_META: &str = "x-astmora-package-meta";

/// Default private DNS suffix for Personal Mesh (same-account / same-Mesh-group devices).
pub const DEFAULT_PERSONAL_MESH_DOMAIN_SUFFIX: &str = "astmora";
/// Default private DNS suffix for HubNet (Hub-wide unified private network).
pub const DEFAULT_HUBNET_DOMAIN_SUFFIX: &str = "mora";

/// Reserved or hazardous TLDs that must not be configured as the HubNet private DNS suffix
/// (`.local` collides with mDNS/Avahi, `.astmora` is reserved for Personal Mesh, `.dev`/`.app`
/// enforce browser HSTS, and common public TLDs would hijack internet traffic).
pub const FORBIDDEN_HUBNET_SUFFIXES: &[&str] = &[
    "astmora", "local", "localhost", "dev", "app", "com", "net", "org", "io", "ai", "cn", "gov",
    "edu", "mil", "int", "arpa",
];

fn default_hubnet_domain_suffix() -> String {
    DEFAULT_HUBNET_DOMAIN_SUFFIX.to_owned()
}

fn default_hubnet_allow_self_claim() -> bool {
    true
}

/// Validates and normalizes a single-label private DNS suffix for HubNet (e.g. `"mora"`, `"mesh"`,
/// `"internal"`, `"lan"`).
pub fn validate_hubnet_domain_suffix(raw: &str) -> Result<String, String> {
    let clean = raw.trim().trim_matches('.').to_ascii_lowercase();
    if clean.len() < 2 || clean.len() > 32 {
        return Err("全局私网域名后缀长度必须为 2~32 个字符".to_owned());
    }
    if !clean
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("全局私网域名后缀只能包含小写字母、数字和连字符 '-'（不能包含 '.'）".to_owned());
    }
    if clean.starts_with('-') || clean.ends_with('-') {
        return Err("全局私网域名后缀不能以 '-' 开头或结尾".to_owned());
    }
    if clean.starts_with("xn--") {
        return Err("全局私网域名后缀不能使用 Punycode 前缀 'xn--'".to_owned());
    }
    if FORBIDDEN_HUBNET_SUFFIXES.contains(&clean.as_str()) {
        return Err(format!(
            "后缀 '.{clean}' 为保留或公网冲突后缀，请改用如 'mora'、'mesh'、'internal' 或 'lan'"
        ));
    }
    Ok(clean)
}

/// Extracts the device label from an exact or wildcard private domain query:
/// - `("las-test.mora", "mora")` -> `Some("las-test")`
/// - `("api.las-test.mora", "mora")` -> `Some("las-test")`
/// - `("a.b.las-test.mora", "mora")` -> `Some("las-test")`
/// - `("mora", "mora")` / `(".las-test.mora", "mora")` -> `None`
///
/// Both `qname_lc` and `suffix_lc` should be lowercase with no trailing dot.
pub fn extract_wildcard_device_label<'a>(qname_lc: &'a str, suffix_lc: &str) -> Option<&'a str> {
    let qname = qname_lc.trim_end_matches('.');
    let suffix = suffix_lc.trim_matches('.');
    if suffix.is_empty() || qname.len() <= suffix.len() + 1 {
        return None;
    }
    let split_at = qname.len() - suffix.len() - 1;
    if qname.as_bytes()[split_at] != b'.' || &qname[split_at + 1..] != suffix {
        return None;
    }
    let prefix = &qname[..split_at];
    if prefix.is_empty() || prefix.split('.').any(|seg| seg.is_empty()) {
        return None;
    }
    prefix.rsplit('.').next().filter(|s| !s.is_empty())
}

/// Hub-managed global private network (`HubNet`) configuration persisted in `hub_settings`.
///
/// When `enabled` is true, every unrevoked device enrolled on this Hub lives on the same L3
/// private network (`10.123.x.y`), may claim a globally unique private domain
/// (`<slug>.<domain_suffix>` + wildcard `*.<slug>.<domain_suffix>`), and communicates peer-to-peer
/// strictly at L3 (`ALPN_TUN`) without granting Personal Mesh Workbench/Control/Jump privileges.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubNetConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_hubnet_domain_suffix")]
    pub domain_suffix: String,
    #[serde(default = "default_hubnet_allow_self_claim")]
    pub allow_self_claim_domain: bool,
}

impl Default for HubNetConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            domain_suffix: default_hubnet_domain_suffix(),
            allow_self_claim_domain: default_hubnet_allow_self_claim(),
        }
    }
}

/// Returns `true` if the device advertises willingness to accept unsolicited cross-account HubNet
/// inbound L3 (`ALPN_TUN`) connections.
pub fn capabilities_hubnet_allow_inbound(caps: &DeviceCapabilitiesDto) -> bool {
    caps.extra
        .get("hubnet_allow_inbound")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// Virtual Mesh IPv4 CIDR managed by `astmora-hub` (`10.123.45.0/24`, RFC 1918 private).
pub const ASTMORA_MESH_VIRTUAL_NET_CIDR: &str = "10.123.45.0/24";
pub const ASTMORA_MESH_TUN_PREFIX_LEN: u8 = 24;
pub const ASTMORA_MESH_TUN_MTU: u16 = 1380;
pub const ASTMORA_MESH_DEFAULT_TUN_NAME: &str = "astmora0";

/// Returns `true` if `ip` belongs to the Astmora Mesh virtual IPv4 space (`10.123.0.0/16`,
/// primary subnet `10.123.45.1..=254` with overflow into `10.123.<0..=254>.<1..=254>`).
pub fn is_astmora_mesh_ip(ip: std::net::Ipv4Addr) -> bool {
    let [a, b, c, d] = ip.octets();
    a == 10 && b == 123 && c <= 254 && (1..=254).contains(&d)
}

pub const SCOPE_WORKBENCH: &str = "workbench";
pub const SCOPE_XFER: &str = "xfer";
pub const SCOPE_GROUP: &str = "group";
/// Remote catalog + API/ACP proxy only. Does not grant disk, shell, or workbench APIs.
pub const SCOPE_COMPUTE: &str = "compute";
/// Native remote screen streaming, input injection, and device control (`/astmora/control/1`).
pub const SCOPE_CONTROL: &str = "control";

pub const MESH_PAIR_SCHEME: &str = "astmora://mesh-pair?";

#[derive(Debug, Error)]
pub enum ProtoError {
    #[error("invalid node id: {0}")]
    InvalidNodeId(String),
    #[error("invalid signature encoding or length")]
    InvalidSignatureEncoding,
    #[error("signature verification failed")]
    SignatureVerificationFailed,
    #[error("invalid mesh pairing URI: {0}")]
    InvalidPairUri(String),
    #[error("crypto operation failed: {0}")]
    Crypto(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedRequestHeaders {
    pub node_id: String,
    pub timestamp: i64,
    pub nonce: String,
    pub signature: String,
}

/// Canonical signing payload:
/// `METHOD\nPATH_AND_QUERY\nTIMESTAMP\nNONCE\nHEX_LOWER(SHA256(BODY))`
pub fn canonical_signing_bytes(
    method: &str,
    path_and_query: &str,
    timestamp: i64,
    nonce: &str,
    body: &[u8],
) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(body);
    let body_hash = hex_lower(&hasher.finalize());
    format!(
        "{}\n{}\n{}\n{}\n{}",
        method.trim().to_ascii_uppercase(),
        path_and_query,
        timestamp,
        nonce,
        body_hash
    )
    .into_bytes()
}

pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn sign_http_request(
    secret_key: &SecretKey,
    method: &str,
    path_and_query: &str,
    timestamp: i64,
    nonce: &str,
    body: &[u8],
) -> SignedRequestHeaders {
    let payload = canonical_signing_bytes(method, path_and_query, timestamp, nonce, body);
    let sig = secret_key.sign(&payload);
    SignedRequestHeaders {
        node_id: secret_key.public().to_string(),
        timestamp,
        nonce: nonce.to_owned(),
        signature: B64_URL.encode(sig.to_bytes()),
    }
}

pub fn verify_http_signature(
    node_id: &EndpointId,
    method: &str,
    path_and_query: &str,
    timestamp: i64,
    nonce: &str,
    body: &[u8],
    signature_b64: &str,
) -> Result<(), ProtoError> {
    let raw = B64_URL
        .decode(signature_b64.trim())
        .map_err(|_| ProtoError::InvalidSignatureEncoding)?;
    let sig_bytes: [u8; 64] = raw
        .try_into()
        .map_err(|_| ProtoError::InvalidSignatureEncoding)?;
    let signature = Signature::from_bytes(&sig_bytes);
    let payload = canonical_signing_bytes(method, path_and_query, timestamp, nonce, body);
    node_id
        .verify(&payload, &signature)
        .map_err(|_| ProtoError::SignatureVerificationFailed)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshPairUri {
    pub hub_url: String,
    pub node_id: String,
    pub code: String,
    pub name: String,
}

impl MeshPairUri {
    pub fn to_uri(&self) -> Result<String, ProtoError> {
        let mut parsed =
            Url::parse(self.hub_url.trim()).map_err(|e| ProtoError::InvalidPairUri(e.to_string()))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(ProtoError::InvalidPairUri(format!(
                "unsupported hub_url scheme '{}'; expected http or https",
                parsed.scheme()
            )));
        }
        parsed.set_fragment(None);
        let node = self
            .node_id
            .trim()
            .parse::<EndpointId>()
            .map_err(|e| ProtoError::InvalidPairUri(e.to_string()))?;
        let code = self.code.trim();
        if code.is_empty() {
            return Err(ProtoError::InvalidPairUri("empty pairing code".into()));
        }
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        ser.append_pair("hub", parsed.as_str().trim_end_matches('/'));
        ser.append_pair("node", &node.to_string());
        ser.append_pair("code", code);
        if !self.name.trim().is_empty() {
            ser.append_pair("name", self.name.trim());
        }
        Ok(format!("{MESH_PAIR_SCHEME}{}", ser.finish()))
    }

    pub fn parse(raw: &str) -> Result<Self, ProtoError> {
        let trimmed = raw.trim();
        let query = trimmed
            .strip_prefix(MESH_PAIR_SCHEME)
            .ok_or_else(|| ProtoError::InvalidPairUri("must start with astmora://mesh-pair?".into()))?;
        let mut hub_url = String::new();
        let mut node_id = String::new();
        let mut code = String::new();
        let mut name = String::new();
        for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
            match k.as_ref() {
                "hub" => hub_url = v.trim().trim_end_matches('/').to_owned(),
                "node" => node_id = v.trim().to_owned(),
                "code" => code = v.trim().to_owned(),
                "name" => name = v.trim().to_owned(),
                _ => {}
            }
        }
        if hub_url.is_empty() || node_id.is_empty() || code.is_empty() {
            return Err(ProtoError::InvalidPairUri(
                "missing required parameters (hub / node / code)".into(),
            ));
        }
        let parsed_hub =
            Url::parse(&hub_url).map_err(|e| ProtoError::InvalidPairUri(e.to_string()))?;
        if !matches!(parsed_hub.scheme(), "http" | "https") {
            return Err(ProtoError::InvalidPairUri(format!(
                "unsupported hub_url scheme '{}'; expected http or https",
                parsed_hub.scheme()
            )));
        }
        node_id
            .parse::<EndpointId>()
            .map_err(|e| ProtoError::InvalidPairUri(e.to_string()))?;
        if name.is_empty() {
            name = node_id.clone();
        }
        Ok(Self {
            hub_url,
            node_id,
            code,
            name,
        })
    }
}

// ============================================================================
// Hub HTTP API DTOs
// ============================================================================

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthProvidersInfo {
    #[serde(default)]
    pub password: bool,
    #[serde(default)]
    pub email_code: bool,
    #[serde(default)]
    pub google: bool,
    #[serde(default)]
    pub github: bool,
    #[serde(default)]
    pub require_email_register: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HubInfoResponse {
    pub version: String,
    pub relay_url: String,
    /// Optional UDP port on the relay host serving QUIC Address Discovery (QAD) so nodes
    /// can learn their public reflexive IP:port and punch NAT without external VPN/TUN overlays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_quic_port: Option<u16>,
    /// Optional base64-encoded DER certificate for verifying the Hub's self-hosted QAD TLS 1.3
    /// listener (e.g. when served on a raw IP without a public domain CA certificate).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_quic_cert_der_b64: Option<String>,
    pub addr_ttl_secs: i64,
    pub allow_register: bool,
    #[serde(default)]
    pub anonymous_enroll: bool,
    #[serde(default)]
    pub requires_hub_key: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub blob_backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_file_bytes: Option<u64>,
    /// Hub Ed25519 public key used to verify Hub-issued short-lived remote control tickets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_signing_key: Option<String>,
    /// Additional active global edge relays registered on this Hub (e.g. `astmora-node --enable-relay --relay-scope global`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_relays: Vec<RelayEndpointView>,
    /// Authentication methods enabled on this Hub (password, email OTP, Google OAuth, GitHub OAuth).
    #[serde(default)]
    pub auth_providers: AuthProvidersInfo,
    /// Product edition served by this Hub (`personal_saas` or `enterprise`).
    #[serde(default)]
    pub edition: HubEdition,
    /// Commercial & billing switch status (`free_all` vs `subscription`).
    #[serde(default)]
    pub billing: BillingPublicInfo,
    /// Public Web Remote Control entry page URL served by this Hub (e.g. `https://hub.example.com/remote`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_remote_url: Option<String>,
    /// Hub-managed global private network (`HubNet`) configuration (disabled by default on SaaS).
    #[serde(default)]
    pub hubnet: HubNetConfig,
}

// ============================================================================
// Dual-Edition Architecture & Personal SaaS Billing / Entitlement Protocol
// ============================================================================

/// Product edition operated by an `astmora-hub` deployment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HubEdition {
    /// Personal SaaS & multi-device workbench edition (Free / Pro / Max tiers + Free-All switch).
    #[default]
    PersonalSaas,
    /// Self-hosted or private-cloud Enterprise edition (org RBAC, policy lock, licenses, audit).
    Enterprise,
}

impl HubEdition {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PersonalSaas => "personal_saas",
            Self::Enterprise => "enterprise",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "enterprise" | "ent" | "ee" | "team" => Self::Enterprise,
            _ => Self::PersonalSaas,
        }
    }
}

/// Global monetization switch for Personal SaaS deployments.
///
/// - `FreeAll`: Cold-start / public-beta mode. Every authenticated account receives the
///   capabilities of `free_all_effective_plan_id` (default `"max"`) with zero quota blocking,
///   while real usage and assigned plans continue to be tracked in the background.
/// - `Subscription`: Enforces each account's active subscribed plan limits (`free` / `pro` / `max`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BillingMode {
    #[default]
    FreeAll,
    Subscription,
}

impl BillingMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::FreeAll => "free_all",
            Self::Subscription => "subscription",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "subscription" | "sub" | "paid" | "enforced" | "on" | "true" | "1" => {
                Self::Subscription
            }
            _ => Self::FreeAll,
        }
    }

    pub fn is_enforced(&self) -> bool {
        matches!(self, Self::Subscription)
    }
}

pub const PLAN_FREE: &str = "free";
pub const PLAN_PRO: &str = "pro";
pub const PLAN_MAX: &str = "max";
pub const PLAN_ENTERPRISE: &str = "enterprise";

pub const FEATURE_MESH_RELAY_FAST: &str = "mesh_relay_fast";
pub const FEATURE_REMOTE_CONTROL: &str = "remote_control";
pub const FEATURE_DOMAIN_ROUTES: &str = "domain_routes";
pub const FEATURE_E2EE_SYNC: &str = "e2ee_sync";
pub const FEATURE_IM_CHANNELS: &str = "im_channels";
pub const FEATURE_COMPUTE_SHARE: &str = "compute_share";
pub const FEATURE_CLOUD_SPACE: &str = "cloud_space";
pub const FEATURE_ENTERPRISE_RBAC: &str = "enterprise_rbac";
pub const FEATURE_ENTERPRISE_POLICY_LOCK: &str = "enterprise_policy_lock";
pub const FEATURE_ENTERPRISE_AUDIT_EXPORT: &str = "enterprise_audit_export";
pub const FEATURE_ENTERPRISE_SSO: &str = "enterprise_sso";

fn default_plan_id_str() -> String {
    PLAN_FREE.to_owned()
}

fn default_free_all_plan_id_str() -> String {
    PLAN_MAX.to_owned()
}

/// Public summary of Hub billing mode & switches (exposed in `/api/v1/hub/info` & `/api/v1/billing/plans`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillingPublicInfo {
    #[serde(default)]
    pub edition: HubEdition,
    #[serde(default)]
    pub billing_mode: BillingMode,
    #[serde(default)]
    pub subscriptions_enabled: bool,
    #[serde(default = "default_plan_id_str")]
    pub default_plan_id: String,
    #[serde(default = "default_free_all_plan_id_str")]
    pub free_all_effective_plan_id: String,
    #[serde(default)]
    pub self_serve_checkout_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

impl Default for BillingPublicInfo {
    fn default() -> Self {
        Self {
            edition: HubEdition::PersonalSaas,
            billing_mode: BillingMode::FreeAll,
            subscriptions_enabled: false,
            default_plan_id: PLAN_FREE.to_owned(),
            free_all_effective_plan_id: PLAN_MAX.to_owned(),
            self_serve_checkout_enabled: false,
            notice: None,
        }
    }
}

/// Numeric resource quotas for a plan (`0` means unlimited for count fields).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanLimitsDto {
    #[serde(default)]
    pub max_devices: u32,
    #[serde(default)]
    pub max_groups: u32,
    #[serde(default)]
    pub max_mesh_groups: u32,
    #[serde(default)]
    pub max_domain_routes: u32,
    #[serde(default)]
    pub max_file_bytes: u64,
    #[serde(default)]
    pub monthly_credits: i64,
}

/// Configurable subscription tier definition stored in Hub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillingPlanDto {
    pub id: String,
    #[serde(default)]
    pub edition: HubEdition,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub price_monthly_cents: i64,
    #[serde(default)]
    pub price_yearly_cents: i64,
    #[serde(default)]
    pub currency: String,
    #[serde(default)]
    pub limits: PlanLimitsDto,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub sort_order: i32,
    #[serde(default)]
    pub is_public: bool,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSubscriptionDto {
    pub account_id: String,
    pub plan_id: String,
    #[serde(default)]
    pub plan_name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_period_start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_period_end: Option<String>,
    #[serde(default)]
    pub cancel_at_period_end: bool,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountUsageSummaryDto {
    #[serde(default)]
    pub active_devices: u32,
    #[serde(default)]
    pub owned_groups: u32,
    #[serde(default)]
    pub owned_mesh_groups: u32,
    #[serde(default)]
    pub domain_routes: u32,
    #[serde(default)]
    pub credits_balance: i64,
    #[serde(default)]
    pub credits_used_30d: i64,
}

/// Resolved account entitlements issued by `astmora-hub` and verifiable offline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntitlementSnapshot {
    pub account_id: String,
    #[serde(default)]
    pub edition: HubEdition,
    #[serde(default)]
    pub billing_mode: BillingMode,
    #[serde(default)]
    pub billing_enforced: bool,
    pub assigned_plan_id: String,
    pub effective_plan_id: String,
    #[serde(default)]
    pub effective_plan_name: String,
    #[serde(default)]
    pub subscription: AccountSubscriptionDto,
    #[serde(default)]
    pub limits: PlanLimitsDto,
    #[serde(default)]
    pub usage: AccountUsageSummaryDto,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
    pub issued_at: i64,
    pub expires_at: i64,
}

impl EntitlementSnapshot {
    pub fn has_feature(&self, feature: &str) -> bool {
        if !self.billing_enforced {
            return true;
        }
        self.features.iter().any(|f| f == feature)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedEntitlementToken {
    pub entitlement: EntitlementSnapshot,
    pub hub_signing_key: String,
    pub signature: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BillingPlansResponse {
    pub edition: HubEdition,
    pub billing: BillingPublicInfo,
    pub plans: Vec<BillingPlanDto>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BillingCheckoutRequest {
    pub plan_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_cycle: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BillingCheckoutResponse {
    pub ok: bool,
    pub mode: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entitlement: Option<SignedEntitlementToken>,
}

/// Official managed AI gateway credentials & credit status issued by Hub (`GET /api/v1/billing/gateway`).
///
/// The actual LLM traffic goes directly from the user's `astmora-server` to `public_base_url`
/// (an `astmora-router` instance), while Hub remains the billing ledger & key-provisioning control plane.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillingGatewayDto {
    pub enabled: bool,
    #[serde(default)]
    pub public_base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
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
    pub billing_enforced: bool,
    #[serde(default)]
    pub depleted: bool,
    #[serde(default)]
    pub web_search_supported: bool,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AdminUpdateBillingConfigRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edition: Option<HubEdition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_mode: Option<BillingMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_plan_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_all_effective_plan_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_serve_checkout_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AdminUpsertPlanRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_monthly_cents: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_yearly_cents: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<PlanLimitsDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub features: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_public: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdminSetAccountSubscriptionRequest {
    pub plan_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_days: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_at_period_end: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdminAdjustCreditsRequest {
    pub delta: i64,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditLedgerEntryDto {
    pub id: String,
    pub account_id: String,
    pub delta: i64,
    pub balance_after: i64,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_id: Option<String>,
    pub created_at: String,
}

/// Visibility & access scope for a peer-contributed `astmora-node` Relay + QAD server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayScope {
    /// Only devices in the same account or sharing an active Mesh group can discover & use this relay.
    #[default]
    Group,
    /// Hub-wide edge relay usable by all registered devices on the Hub (requires `X-Astmora-Hub-Key` to register).
    Global,
}

impl RelayScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Group => "group",
            Self::Global => "global",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "global" => Self::Global,
            _ => Self::Group,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RelayEndpointView {
    /// `"hub"` for the Hub's built-in relay, or the server node's Ed25519 `node_id`.
    pub node_id: String,
    #[serde(default)]
    pub name: String,
    pub relay_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quic_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quic_cert_der_b64: Option<String>,
    #[serde(default)]
    pub scope: RelayScope,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub region: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub expires_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PublishRelayRequest {
    pub relay_url: String,
    #[serde(default)]
    pub quic_port: Option<u16>,
    #[serde(default)]
    pub quic_cert_der_b64: Option<String>,
    #[serde(default)]
    pub scope: RelayScope,
    #[serde(default)]
    pub region: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RelayListResponse {
    pub relays: Vec<RelayEndpointView>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RelayPeerAuthorizeResponse {
    pub active: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthRequest {
    pub handle: String,
    pub password: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RegisterAccountRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub password: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SendEmailCodeRequest {
    pub email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SendEmailCodeResponse {
    pub ok: bool,
    pub expires_in_secs: u64,
    pub cooldown_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug_code: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EmailCodeLoginRequest {
    pub email: String,
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct OAuthStartRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_kind: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OAuthStartResponse {
    pub provider: String,
    pub auth_url: String,
    pub poll_id: String,
    pub poll_secret: String,
    pub expires_in_secs: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OAuthPollRequest {
    pub poll_id: String,
    pub poll_secret: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OAuthPollResponse {
    /// `"pending"`, `"completed"`, `"failed"`, or `"expired"`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<AuthResponse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthResponse {
    pub account_id: String,
    pub handle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    pub session_token: String,
    pub expires_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCapabilitiesDto {
    #[serde(default)]
    pub hands: bool,
    #[serde(default)]
    pub full_disk: bool,
    #[serde(default)]
    pub acp_agents: Vec<String>,
    #[serde(default)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RegisterDeviceRequest {
    pub name: String,
    #[serde(default)]
    pub legacy_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub capabilities: DeviceCapabilitiesDto,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceView {
    pub node_id: String,
    pub account_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_auth_kind: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_ip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_domain: Option<String>,
    #[serde(default)]
    pub legacy_device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    pub os: String,
    pub arch: String,
    pub app_version: String,
    pub capabilities: DeviceCapabilitiesDto,
    #[serde(default)]
    pub revoked_at: Option<String>,
    pub created_at: String,
    pub last_seen_at: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerRelation {
    #[serde(rename = "self")]
    SelfAccount,
    #[serde(rename = "mesh_group")]
    MeshGroup,
    #[serde(rename = "peer")]
    PeerGrant,
    #[serde(rename = "group_peer")]
    GroupPeer,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeSummary {
    pub node_id: String,
    pub account_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_avatar_url: Option<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_ip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_domain: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub direct_addrs: Vec<SocketAddr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub online: bool,
    pub last_seen_at: String,
    #[serde(default)]
    pub capabilities: DeviceCapabilitiesDto,
    pub relation: PeerRelation,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mesh_group_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeListResponse {
    pub nodes: Vec<NodeSummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateEndpointAddrRequest {
    pub relay_url: String,
    #[serde(default)]
    pub direct_addrs: Vec<SocketAddr>,
    #[serde(default)]
    pub capabilities: Option<DeviceCapabilitiesDto>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NodeAddrResponse {
    pub node_id: String,
    pub relay_url: String,
    pub direct_addrs: Vec<SocketAddr>,
    pub updated_at: String,
    pub expires_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PatchDeviceRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub capabilities: Option<DeviceCapabilitiesDto>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RevokeDeviceResponse {
    pub node_id: String,
    pub revoked_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SetDeviceMeshIpRequest {
    pub mesh_ip: String,
    #[serde(default)]
    pub swap: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SetDeviceMeshDomainRequest {
    /// Desired globally unique private domain slug (e.g. `"las-test"` -> `las-test.mora` &
    /// `*.las-test.mora`). Pass `None` or empty string to release the current domain.
    #[serde(default)]
    pub mesh_domain: Option<String>,
}

/// On-demand HubNet peer resolution response returned by `GET /api/v1/hubnet/resolve`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HubNetResolveResponse {
    pub node_id: String,
    pub name: String,
    pub mesh_ip: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_avatar_url: Option<String>,
    pub online: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub direct_addrs: Vec<SocketAddr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    #[serde(default)]
    pub hubnet_allow_inbound: bool,
}

/// Online app listing hosted on a member's own device and published to the HubNet Market
/// (subject to Hub admin review before appearing publicly to all HubNet users).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HubMarketAppView {
    pub id: String,
    pub plugin_id: String,
    pub owner_account_id: String,
    pub owner_handle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_avatar_url: Option<String>,
    pub host_node_id: String,
    pub host_device_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_mesh_domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_mesh_ip: Option<String>,
    #[serde(default)]
    pub host_online: bool,
    #[serde(default)]
    pub host_hubnet_allow_inbound: bool,
    pub subdomain: String,
    #[serde(default = "default_hub_market_port")]
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_url: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// `"open"` | `"passcode"` | `"allowlist"`
    #[serde(default)]
    pub access_mode: String,
    /// `"member"` | `"viewer"`
    #[serde(default)]
    pub default_role: String,
    /// Admin-only review test account / passcode (stripped for non-admin non-owner viewers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_account: Option<String>,
    /// Admin-only review instructions / testing notes (stripped for non-admin non-owner viewers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_instructions: Option<String>,
    /// `"pending"` | `"approved"` | `"rejected"` | `"suspended"`
    pub review_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

fn default_hub_market_port() -> u16 {
    80
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubmitHubMarketAppRequest {
    pub plugin_id: String,
    pub subdomain: String,
    #[serde(default = "default_hub_market_port")]
    pub port: u16,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub access_mode: String,
    #[serde(default)]
    pub default_role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_instructions: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewHubMarketAppRequest {
    /// `"approved"` | `"rejected"` | `"suspended"`
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_note: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HubMarketAppsResponse {
    pub apps: Vec<HubMarketAppView>,
    #[serde(default)]
    pub hubnet: HubNetConfig,
}

/// Authoritative permission summary extracted server-side from a local app package's `APP.yaml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubStorePackagePermissions {
    #[serde(default)]
    pub network_domains: Vec<String>,
    #[serde(default)]
    pub filesystem_write: bool,
    #[serde(default)]
    pub exec_scripts: bool,
    #[serde(default)]
    pub credential_kinds: Vec<String>,
    #[serde(default)]
    pub bridge_scopes: Vec<String>,
}

/// Optional upload metadata encoded in `HEADER_PACKAGE_META` when uploading a `.tar.gz` app bundle.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UploadHubStorePackageMeta {
    #[serde(default)]
    pub changelog: String,
}

/// Local installable app package submitted to Hub App Store (`.tar.gz` bundle with `APP.yaml`),
/// reviewed by Hub administrators, and downloadable by users to run locally on their own machine.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HubStorePackageView {
    pub id: String,
    pub app_id: String,
    pub version: String,
    pub owner_account_id: String,
    pub owner_handle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_node_id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub runtime_kind: String,
    #[serde(default)]
    pub has_native_ui: bool,
    #[serde(default)]
    pub permissions: HubStorePackagePermissions,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_core_version: Option<String>,
    pub package_sha256: String,
    pub package_size_bytes: i64,
    #[serde(default)]
    pub changelog: String,
    /// `"pending"` | `"approved"` | `"rejected"` | `"suspended"`
    pub review_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HubStorePackagesResponse {
    pub packages: Vec<HubStorePackageView>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewHubStorePackageRequest {
    /// `"approved"` | `"rejected"` | `"suspended"`
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_note: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SetDeviceMeshIpResponse {
    pub device: DeviceView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swapped_device: Option<DeviceView>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompactMeshIpChange {
    pub node_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_ip: Option<String>,
    pub new_ip: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompactMeshIpsResponse {
    pub updated_count: usize,
    #[serde(default)]
    pub changes: Vec<CompactMeshIpChange>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairInviteMode {
    #[default]
    PeerGrant,
    SameOwner,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreatePairInviteRequest {
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub ttl_secs: Option<u64>,
    #[serde(default)]
    pub mode: PairInviteMode,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatePairInviteResponse {
    pub code: String,
    pub expires_at: String,
    pub scopes: Vec<String>,
    pub pair_uri: String,
    #[serde(default)]
    pub mode: PairInviteMode,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RedeemPairInviteRequest {
    pub code: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PeerGrantView {
    pub id: String,
    pub owner_node_id: String,
    pub owner_account_id: String,
    pub peer_node_id: String,
    pub peer_account_id: String,
    pub scopes: Vec<String>,
    #[serde(default)]
    pub mode: PairInviteMode,
    pub created_at: String,
    #[serde(default)]
    pub revoked_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PeerGrantsResponse {
    pub grants: Vec<PeerGrantView>,
}

// ============================================================================
// Phase 2: Agent Collaboration Groups DTOs & Lightweight Bell Protocol
// ============================================================================

pub const EVENT_MESSAGE: &str = "message";
pub const EVENT_TASK_CREATE: &str = "task.create";
pub const EVENT_TASK_CLAIM: &str = "task.claim";
pub const EVENT_RESULT_SUBMIT: &str = "result.submit";
pub const EVENT_TASK_ACCEPT: &str = "task.accept";
pub const EVENT_TASK_REJECT: &str = "task.reject";
pub const EVENT_TASK_RECLAIM: &str = "task.reclaim";
pub const EVENT_ARTIFACT_PUSH: &str = "artifact.push";
pub const EVENT_APPROVAL_REQUEST: &str = "approval.request";
pub const EVENT_SUMMARY_CHECKPOINT: &str = "summary.checkpoint";
pub const EVENT_MEMBER_JOINED: &str = "member.joined";
pub const EVENT_MEMBER_REMOVED: &str = "member.removed";

fn default_true() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupKind {
    #[default]
    MeshE2ee,
    LocalChat,
    StateMachine,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupVisibility {
    Public,
    #[default]
    InviteOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupMemberRole {
    Owner,
    Admin,
    #[default]
    Member,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupSpeakPolicy {
    Free,
    #[default]
    MentionOnly,
    ReadOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JoinRequestStatus {
    #[default]
    Pending,
    Approved,
    Rejected,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupTaskStatus {
    #[default]
    Open,
    Claimed,
    Submitted,
    Accepted,
    Rejected,
    Expired,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMention {
    pub node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRef {
    pub transfer_id: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub holder_node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateGroupRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub visibility: GroupVisibility,
    #[serde(default = "default_true")]
    pub require_approval: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateGroupRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<GroupVisibility>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_approval: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupView {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub group_kind: GroupKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_machine_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_agent_id: Option<String>,
    pub visibility: GroupVisibility,
    pub require_approval: bool,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub is_account_mesh_all: bool,
    pub owner_node_id: String,
    pub owner_account_id: String,
    pub member_count: u64,
    pub latest_seq: i64,
    pub last_summary_seq: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupListResponse {
    pub groups: Vec<GroupView>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupMemberView {
    pub group_id: String,
    pub node_id: String,
    pub account_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_handle: Option<String>,
    pub device_name: String,
    pub role: GroupMemberRole,
    pub speak_policy: GroupSpeakPolicy,
    #[serde(default)]
    pub capabilities: DeviceCapabilitiesDto,
    #[serde(default)]
    pub online: bool,
    pub joined_at: String,
    pub last_seen_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupMembersResponse {
    pub members: Vec<GroupMemberView>,
}

/// An Agent belonging to a joined host (`(group_id, node_id, agent_id)` primary key).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupAgentView {
    pub group_id: String,
    pub node_id: String,
    pub agent_id: String,
    pub agent_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(default)]
    pub role: String,
    pub device_name: String,
    #[serde(default)]
    pub online: bool,
    pub added_by_node_id: String,
    pub created_at: String,
}

impl GroupAgentView {
    pub fn display_name(&self) -> &str {
        if let Some(nick) = self.nickname.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return nick;
        }
        let name = self.agent_name.trim();
        if !name.is_empty() {
            return name;
        }
        &self.agent_id
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AddGroupAgentRequest {
    pub agent_id: String,
    #[serde(default)]
    pub agent_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(default)]
    pub role: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateGroupAgentRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupAgentsResponse {
    pub agents: Vec<GroupAgentView>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct JoinGroupRequestBody {
    #[serde(default)]
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JoinRequestView {
    pub id: String,
    pub group_id: String,
    pub node_id: String,
    pub account_id: String,
    pub device_name: String,
    #[serde(default)]
    pub message: String,
    pub status: JoinRequestStatus,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_by_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JoinRequestListResponse {
    pub requests: Vec<JoinRequestView>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewJoinRequestBody {
    pub approve: bool,
    #[serde(default)]
    pub role: Option<GroupMemberRole>,
    #[serde(default)]
    pub speak_policy: Option<GroupSpeakPolicy>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateGroupMemberBody {
    #[serde(default)]
    pub role: Option<GroupMemberRole>,
    #[serde(default)]
    pub speak_policy: Option<GroupSpeakPolicy>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PostGroupEventRequest {
    pub kind: String,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub payload: serde_json::Value,
    #[serde(default)]
    pub mentions: Vec<GroupMention>,
    #[serde(default)]
    pub artifact: Option<ArtifactRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupEventView {
    pub group_id: String,
    pub seq: i64,
    pub kind: String,
    pub sender_node_id: String,
    pub sender_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub payload: serde_json::Value,
    #[serde(default)]
    pub mentions: Vec<GroupMention>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<ArtifactRef>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupSummaryView {
    pub group_id: String,
    pub from_seq: i64,
    pub to_seq: i64,
    pub summary_text: String,
    pub author_node_id: String,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PostGroupSummaryRequest {
    pub from_seq: i64,
    pub to_seq: i64,
    pub summary_text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostGroupTypingRequest {
    pub agent_id: String,
    #[serde(default)]
    pub agent_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
    pub typing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupTypingState {
    pub group_id: String,
    pub node_id: String,
    pub agent_id: String,
    #[serde(default)]
    pub agent_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
    pub updated_at: String,
    pub expires_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupCatchupResponse {
    pub group_id: String,
    pub watermark_w: i64,
    pub summary_seq_s: i64,
    pub latest_seq_l: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<GroupSummaryView>,
    #[serde(default)]
    pub rule_digest: String,
    #[serde(default)]
    pub events: Vec<GroupEventView>,
    #[serde(default)]
    pub mention_events: Vec<GroupEventView>,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub typing_agents: Vec<GroupTypingState>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateGroupTaskRequest {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required_capability: Option<String>,
    #[serde(default)]
    pub target_node_id: Option<String>,
    #[serde(default)]
    pub claim_ttl_secs: Option<i64>,
    #[serde(default)]
    pub mentions: Vec<GroupMention>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ClaimGroupTaskRequest {
    #[serde(default)]
    pub lease_secs: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubmitGroupTaskResultRequest {
    pub summary: String,
    #[serde(default)]
    pub output: serde_json::Value,
    #[serde(default)]
    pub artifact: Option<ArtifactRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReviewGroupTaskRequest {
    pub accept: bool,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupTaskView {
    pub id: String,
    pub group_id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_capability: Option<String>,
    pub creator_node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee_node_id: Option<String>,
    pub status: GroupTaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_summary: Option<String>,
    #[serde(default)]
    pub result_output: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<ArtifactRef>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupTaskListResponse {
    pub tasks: Vec<GroupTaskView>,
}

/// Lightweight real-time bell frame sent over Hub `WS /api/v1/events`.
/// Intentionally carries ZERO message/task body text to avoid chat flood amplification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HubBellEvent {
    MentionBell {
        group_id: String,
        seq: i64,
        mentioned_node_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mentioned_agent: Option<String>,
    },
    GroupActivity {
        group_id: String,
        seq: i64,
        kind: String,
    },
    AgentTyping {
        group_id: String,
        node_id: String,
        agent_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        agent_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<i64>,
        typing: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        search_count: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_count: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        active_tool: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        started_at: Option<String>,
    },
    DeviceRevoked {
        node_id: String,
    },
    MeshGroupChanged {
        group_id: String,
        reason: String,
    },
    ControlInviteRotated {
        kind: ControlInviteKind,
        version: i64,
        reason: String,
    },
    ControlSessionRevoked {
        session_id: String,
        reason: String,
    },
    /// WebRTC P2P signaling frame pushed from Hub to the controlled host for browser remote control.
    WebRtcSignal {
        session_id: String,
        signal_id: String,
        /// `"offer"`, `"candidate"`, or `"close"`.
        kind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sdp: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        candidate: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ticket: Option<SignedControlTicket>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ice_servers: Vec<String>,
    },
    RelaysChanged {
        reason: String,
    },
    EntitlementChanged {
        reason: String,
    },
    Ping,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UploadGroupFileMeta {
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub meta: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_seq: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupFileView {
    pub id: String,
    pub group_id: String,
    pub uploader_node_id: String,
    #[serde(default)]
    pub uploader_name: String,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub mime_type: String,
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(default)]
    pub meta: serde_json::Value,
    #[serde(default)]
    pub storage_backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_seq: Option<i64>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupFilesResponse {
    pub group_id: String,
    #[serde(default)]
    pub storage_backend: String,
    pub files: Vec<GroupFileView>,
}

// ============================================================================
// Device Mesh Groups (Multi-Group Zero-Auth Networking) & Standalone Remote Control
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeshGroupRole {
    Owner,
    Admin,
    #[default]
    Member,
}

impl MeshGroupRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Admin => "admin",
            Self::Member => "member",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "owner" => Self::Owner,
            "admin" => Self::Admin,
            _ => Self::Member,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeshGroupMemberView {
    pub group_id: String,
    pub node_id: String,
    pub account_id: String,
    pub device_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_ip: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub direct_addrs: Vec<SocketAddr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub arch: String,
    pub role: MeshGroupRole,
    #[serde(default)]
    pub online: bool,
    pub joined_at: String,
    pub last_seen_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeshGroupInviteView {
    pub id: String,
    pub group_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_sealed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_uses: Option<i64>,
    #[serde(default)]
    pub used_count: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeshGroupView {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub is_account_default: bool,
    pub owner_node_id: String,
    pub owner_account_id: String,
    #[serde(default)]
    pub my_role: MeshGroupRole,
    #[serde(default)]
    pub member_count: u64,
    #[serde(default)]
    pub online_count: u64,
    #[serde(default)]
    pub members: Vec<MeshGroupMemberView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_invite: Option<MeshGroupInviteView>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeshGroupListResponse {
    pub groups: Vec<MeshGroupView>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CreateMeshGroupRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_true")]
    pub create_invite: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateMeshGroupRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateMeshGroupInviteRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_uses: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_secs: Option<u64>,
    #[serde(default = "default_true")]
    pub revoke_existing: bool,
    /// Optional operator-chosen fixed invite code (must start with `MG-`, 8..=64 `[A-Z0-9-]`).
    /// When omitted, the Hub generates a random reusable `MG-XXXX-XXXX-XXXX` invite code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_code: Option<String>,
}

impl Default for CreateMeshGroupInviteRequest {
    fn default() -> Self {
        Self {
            max_uses: None,
            ttl_secs: None,
            revoke_existing: true,
            custom_code: None,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AdminCreateMeshGroupRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Optional fixed invite code to bind immediately (must start with `MG-`, 8..=64 `[A-Z0-9-]`).
    /// When omitted, the Hub generates a random permanent `MG-XXXX-XXXX-XXXX` invite code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_code: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JoinMeshGroupRequest {
    pub code: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateMeshGroupMemberRequest {
    pub role: MeshGroupRole,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdminAddMeshGroupMemberRequest {
    pub node_id: String,
    #[serde(default)]
    pub role: Option<MeshGroupRole>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlInviteKind {
    OneTime,
    Permanent,
}

impl ControlInviteKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::OneTime => "one_time",
            Self::Permanent => "permanent",
        }
    }

    pub fn from_str_strict(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "one_time" | "onetime" | "once" => Some(Self::OneTime),
            "permanent" | "perm" => Some(Self::Permanent),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ControlInviteView {
    pub id: String,
    pub host_node_id: String,
    pub kind: ControlInviteKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_sealed: Option<String>,
    pub version: i64,
    pub enabled: bool,
    #[serde(default)]
    pub used_count: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ControlInvitesResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub one_time: Option<ControlInviteView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permanent: Option<ControlInviteView>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RefreshControlInviteRequest {
    pub kind: ControlInviteKind,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateControlInviteRequest {
    pub kind: ControlInviteKind,
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RedeemControlInviteRequest {
    pub code: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlTicketPayload {
    pub session_id: String,
    pub host_node_id: String,
    pub controller_node_id: String,
    #[serde(default)]
    pub controller_name: String,
    pub invite_id: String,
    pub invite_kind: ControlInviteKind,
    pub invite_version: i64,
    pub issued_at: i64,
    pub expires_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedControlTicket {
    pub payload: ControlTicketPayload,
    pub signature: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RedeemControlInviteResponse {
    pub session_id: String,
    pub host_node_id: String,
    pub host_name: String,
    #[serde(default)]
    pub host_os: String,
    #[serde(default)]
    pub host_arch: String,
    #[serde(default)]
    pub capabilities: DeviceCapabilitiesDto,
    pub host_addr: NodeAddrResponse,
    pub invite_kind: ControlInviteKind,
    pub ticket: SignedControlTicket,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ControlSessionView {
    pub session_id: String,
    pub host_node_id: String,
    pub controller_node_id: String,
    #[serde(default)]
    pub controller_name: String,
    pub invite_kind: ControlInviteKind,
    pub invite_version: i64,
    pub status: String,
    pub created_at: String,
    pub expires_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ControlSessionsResponse {
    pub sessions: Vec<ControlSessionView>,
}

/// Host -> Hub signed signaling frame for WebRTC P2P browser remote control.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlWebRtcSignalRequest {
    pub session_id: String,
    pub signal_id: String,
    /// `"answer"`, `"candidate"`, `"error"`, or `"close"`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sdp: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn ed25519_x25519_ecdh(seed: &[u8; 32], peer: &EndpointId) -> Result<[u8; 32], ProtoError> {
    let peer_ed = CompressedEdwardsY(*peer.as_bytes())
        .decompress()
        .ok_or_else(|| ProtoError::Crypto("invalid Ed25519 public key point".into()))?;
    let peer_mont = peer_ed.to_montgomery();
    let digest = Sha512::digest(seed);
    let mut scalar = [0u8; 32];
    scalar.copy_from_slice(&digest[..32]);
    let shared = peer_mont.mul_clamped(scalar).to_bytes();
    if shared.iter().all(|&b| b == 0) {
        return Err(ProtoError::Crypto("degenerate ECDH shared secret".into()));
    }
    Ok(shared)
}

fn derive_seal_key(
    shared: &[u8; 32],
    eph_pub: &[u8; 32],
    recipient_pub: &[u8; 32],
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"astmora-seal-v1:");
    hasher.update(shared);
    hasher.update(eph_pub);
    hasher.update(recipient_pub);
    hasher.finalize().into()
}

/// Encrypts `plaintext` to a target device's Ed25519 `EndpointId` (ephemeral X25519 ECDH +
/// AES-256-GCM). Only the holder of the target's `SecretKey` can decrypt it.
pub fn seal_for_node(
    recipient: &EndpointId,
    aad: &[u8],
    plaintext: &[u8],
) -> Result<String, ProtoError> {
    let eph = SecretKey::generate();
    let eph_pub = *eph.public().as_bytes();
    let shared = ed25519_x25519_ecdh(&eph.to_bytes(), recipient)?;
    let key = derive_seal_key(&shared, &eph_pub, recipient.as_bytes());
    let nonce_seed = SecretKey::generate().to_bytes();
    let nonce_bytes = &nonce_seed[..12];

    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|e| ProtoError::Crypto(format!("init cipher: {e}")))?;
    let ct = cipher
        .encrypt(
            Nonce::from_slice(nonce_bytes),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| ProtoError::Crypto("seal encryption failed".into()))?;

    let mut blob = Vec::with_capacity(32 + 12 + ct.len());
    blob.extend_from_slice(&eph_pub);
    blob.extend_from_slice(nonce_bytes);
    blob.extend_from_slice(&ct);
    Ok(format!("v1.{}", B64_URL.encode(&blob)))
}

/// Decrypts a `v1.<b64>` sealed envelope produced by [`seal_for_node`] using the recipient's
/// local Ed25519 `SecretKey`.
pub fn unseal_for_node(
    recipient_sk: &SecretKey,
    aad: &[u8],
    sealed: &str,
) -> Result<Vec<u8>, ProtoError> {
    let raw_b64 = sealed
        .trim()
        .strip_prefix("v1.")
        .ok_or_else(|| ProtoError::Crypto("unsupported sealed envelope version".into()))?;
    let blob = B64_URL
        .decode(raw_b64)
        .map_err(|_| ProtoError::Crypto("invalid base64url sealed envelope".into()))?;
    if blob.len() < 32 + 12 + 16 {
        return Err(ProtoError::Crypto("sealed envelope truncated".into()));
    }
    let eph_pub: [u8; 32] = blob[..32]
        .try_into()
        .map_err(|_| ProtoError::Crypto("invalid ephemeral pubkey slice".into()))?;
    let eph_ep = EndpointId::from_bytes(&eph_pub)
        .map_err(|e| ProtoError::Crypto(format!("invalid ephemeral pubkey: {e}")))?;
    let nonce_bytes = &blob[32..44];
    let ct = &blob[44..];

    let shared = ed25519_x25519_ecdh(&recipient_sk.to_bytes(), &eph_ep)?;
    let key = derive_seal_key(&shared, &eph_pub, recipient_sk.public().as_bytes());
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|e| ProtoError::Crypto(format!("init cipher: {e}")))?;
    cipher
        .decrypt(Nonce::from_slice(nonce_bytes), Payload { msg: ct, aad })
        .map_err(|_| ProtoError::Crypto("failed to decrypt sealed envelope".into()))
}

pub fn canonical_control_ticket_bytes(payload: &ControlTicketPayload) -> Vec<u8> {
    let sanitized_controller_name: String = payload
        .controller_name
        .chars()
        .filter(|&c| c != '\r' && c != '\n')
        .collect();
    format!(
        "astmora-control-ticket-v1\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
        payload.session_id,
        payload.host_node_id,
        payload.controller_node_id,
        sanitized_controller_name,
        payload.invite_id,
        payload.invite_kind.as_str(),
        payload.invite_version,
        payload.issued_at,
        payload.expires_at,
    )
    .into_bytes()
}

pub fn sign_control_ticket(
    hub_signing_key: &SecretKey,
    payload: ControlTicketPayload,
) -> SignedControlTicket {
    let bytes = canonical_control_ticket_bytes(&payload);
    let sig = hub_signing_key.sign(&bytes);
    SignedControlTicket {
        payload,
        signature: B64_URL.encode(sig.to_bytes()),
    }
}

pub fn verify_control_ticket(
    hub_verifying_key: &EndpointId,
    ticket: &SignedControlTicket,
) -> Result<(), ProtoError> {
    let raw = B64_URL
        .decode(ticket.signature.trim())
        .map_err(|_| ProtoError::InvalidSignatureEncoding)?;
    let sig_bytes: [u8; 64] = raw
        .try_into()
        .map_err(|_| ProtoError::InvalidSignatureEncoding)?;
    let sig = Signature::from_bytes(&sig_bytes);
    let bytes = canonical_control_ticket_bytes(&ticket.payload);
    hub_verifying_key
        .verify(&bytes, &sig)
        .map_err(|_| ProtoError::SignatureVerificationFailed)
}

/// Deterministic canonical signing payload for an `EntitlementSnapshot`.
/// Length-prefixes string fields and sorts features so the Ed25519 signature cannot be
/// bypassed via delimiter injection or JSON field-order ambiguity.
pub fn canonical_entitlement_bytes(snapshot: &EntitlementSnapshot) -> Vec<u8> {
    let mut sorted_features = snapshot.features.clone();
    sorted_features.sort();
    sorted_features.dedup();
    let features_joined = sorted_features
        .iter()
        .map(|f| format!("{}:{f}", f.len()))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "astmora-entitlement-v1\n{}:{}\n{}\n{}\n{}\n{}:{}\n{}:{}\n{},{},{},{},{},{}\n{}\n{}\n{}",
        snapshot.account_id.len(),
        snapshot.account_id,
        snapshot.edition.as_str(),
        snapshot.billing_mode.as_str(),
        if snapshot.billing_enforced { "1" } else { "0" },
        snapshot.assigned_plan_id.len(),
        snapshot.assigned_plan_id,
        snapshot.effective_plan_id.len(),
        snapshot.effective_plan_id,
        snapshot.limits.max_devices,
        snapshot.limits.max_groups,
        snapshot.limits.max_mesh_groups,
        snapshot.limits.max_domain_routes,
        snapshot.limits.max_file_bytes,
        snapshot.limits.monthly_credits,
        features_joined,
        snapshot.issued_at,
        snapshot.expires_at,
    )
    .into_bytes()
}

pub fn sign_entitlement_snapshot(
    hub_signing_key: &SecretKey,
    entitlement: EntitlementSnapshot,
) -> SignedEntitlementToken {
    let bytes = canonical_entitlement_bytes(&entitlement);
    let sig = hub_signing_key.sign(&bytes);
    SignedEntitlementToken {
        entitlement,
        hub_signing_key: hub_signing_key.public().to_string(),
        signature: B64_URL.encode(sig.to_bytes()),
    }
}

pub fn verify_entitlement_token(
    hub_verifying_key: &EndpointId,
    token: &SignedEntitlementToken,
) -> Result<(), ProtoError> {
    if token.hub_signing_key.trim() != hub_verifying_key.to_string() {
        return Err(ProtoError::SignatureVerificationFailed);
    }
    let raw = B64_URL
        .decode(token.signature.trim())
        .map_err(|_| ProtoError::InvalidSignatureEncoding)?;
    let sig_bytes: [u8; 64] = raw
        .try_into()
        .map_err(|_| ProtoError::InvalidSignatureEncoding)?;
    let sig = Signature::from_bytes(&sig_bytes);
    let bytes = canonical_entitlement_bytes(&token.entitlement);
    hub_verifying_key
        .verify(&bytes, &sig)
        .map_err(|_| ProtoError::SignatureVerificationFailed)
}

// ============================================================================
// Offline Ed25519 Enterprise License & Artifact Supply-Chain Verification
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnterpriseLicensePayload {
    pub id: String,
    pub org_name: String,
    #[serde(default)]
    pub edition: HubEdition,
    /// `0` = unlimited seats.
    #[serde(default)]
    pub max_seats: u32,
    /// `0` = unlimited devices.
    #[serde(default)]
    pub max_devices: u32,
    #[serde(default)]
    pub features: Vec<String>,
    /// Unix timestamp (seconds).
    pub issued_at: i64,
    /// Unix timestamp (seconds).
    pub expires_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedEnterpriseLicense {
    pub license: EnterpriseLicensePayload,
    /// Ed25519 public key (`EndpointId` string) of the license issuer.
    pub issuer_key: String,
    /// Base64URL-no-pad Ed25519 signature over canonical license payload bytes.
    pub signature: String,
}

pub fn canonical_enterprise_license_bytes(lic: &EnterpriseLicensePayload) -> Vec<u8> {
    let mut feats = lic.features.clone();
    feats.sort();
    feats.dedup();
    let feats_joined = feats
        .iter()
        .map(|f| format!("{}:{}", f.len(), f))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "astmora-enterprise-license-v1\n{}:{}\n{}:{}\n{}\n{},{}\n{}\n{}\n{}",
        lic.id.len(),
        lic.id,
        lic.org_name.len(),
        lic.org_name,
        lic.edition.as_str(),
        lic.max_seats,
        lic.max_devices,
        feats_joined,
        lic.issued_at,
        lic.expires_at,
    )
    .into_bytes()
}

pub fn sign_enterprise_license(
    issuer_key: &SecretKey,
    license: EnterpriseLicensePayload,
) -> SignedEnterpriseLicense {
    let bytes = canonical_enterprise_license_bytes(&license);
    let sig = issuer_key.sign(&bytes);
    SignedEnterpriseLicense {
        license,
        issuer_key: issuer_key.public().to_string(),
        signature: B64_URL.encode(sig.to_bytes()),
    }
}

pub fn verify_enterprise_license(
    expected_issuer: &EndpointId,
    signed: &SignedEnterpriseLicense,
    now_unix: i64,
) -> Result<(), ProtoError> {
    if signed.issuer_key.trim() != expected_issuer.to_string() {
        return Err(ProtoError::SignatureVerificationFailed);
    }
    if signed.license.expires_at < now_unix {
        return Err(ProtoError::SignatureVerificationFailed);
    }
    let raw = B64_URL
        .decode(signed.signature.trim())
        .map_err(|_| ProtoError::InvalidSignatureEncoding)?;
    let sig_bytes: [u8; 64] = raw
        .try_into()
        .map_err(|_| ProtoError::InvalidSignatureEncoding)?;
    let sig = Signature::from_bytes(&sig_bytes);
    let bytes = canonical_enterprise_license_bytes(&signed.license);
    expected_issuer
        .verify(&bytes, &sig)
        .map_err(|_| ProtoError::SignatureVerificationFailed)
}

/// Canonical domain-separated Ed25519 digest bytes for supply-chain verification
/// (self-updater binaries, App Store packages, and Plugin Market bundles).
fn canonical_artifact_digest_bytes(domain: &str, subject: &str, sha256_hex: &str) -> Vec<u8> {
    let dom = domain.trim();
    let sub = subject.trim();
    let digest = sha256_hex.trim().to_ascii_lowercase();
    format!(
        "astmora-artifact-sig-v1\n{}:{}\n{}:{}\n{}:{}",
        dom.len(),
        dom,
        sub.len(),
        sub,
        digest.len(),
        digest,
    )
    .into_bytes()
}

pub fn sign_artifact_digest(
    signing_key: &SecretKey,
    domain: &str,
    subject: &str,
    sha256_hex: &str,
) -> String {
    let bytes = canonical_artifact_digest_bytes(domain, subject, sha256_hex);
    let sig = signing_key.sign(&bytes);
    B64_URL.encode(sig.to_bytes())
}

pub fn verify_artifact_digest(
    verifying_key: &EndpointId,
    domain: &str,
    subject: &str,
    sha256_hex: &str,
    sig_b64: &str,
) -> Result<(), ProtoError> {
    let trimmed = sig_b64.trim();
    let raw = B64_URL
        .decode(trimmed)
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(trimmed))
        .map_err(|_| ProtoError::InvalidSignatureEncoding)?;
    let sig_bytes: [u8; 64] = raw
        .try_into()
        .map_err(|_| ProtoError::InvalidSignatureEncoding)?;
    let sig = Signature::from_bytes(&sig_bytes);
    let bytes = canonical_artifact_digest_bytes(domain, subject, sha256_hex);
    verifying_key
        .verify(&bytes, &sig)
        .map_err(|_| ProtoError::SignatureVerificationFailed)
}

// ============================================================================
// Wildcard Public Domain Ingress Routes (`<slug>.astmora.ai`)
// ============================================================================

/// Default wildcard base domain for public Mesh Ingress routes.
pub const DEFAULT_PUBLIC_DOMAIN_BASE: &str = "astmora.ai";

/// Reserved subdomains that cannot be claimed by normal device routes.
pub const RESERVED_DOMAIN_SLUGS: &[&str] = &[
    "www",
    "api",
    "hub",
    "admin",
    "root",
    "mail",
    "smtp",
    "imap",
    "pop",
    "dns",
    "ns",
    "ns1",
    "ns2",
    "ftp",
    "ssh",
    "vpn",
    "relay",
    "edge",
    "ingress",
    "gateway",
    "auth",
    "login",
    "oauth",
    "sso",
    "account",
    "accounts",
    "app",
    "dl",
    "download",
    "releases",
    "release",
    "cdn",
    "static",
    "assets",
    "docs",
    "blog",
    "status",
    "health",
    "metrics",
    "dashboard",
    "console",
    "portal",
    "billing",
    "pay",
    "shop",
    "store",
    "support",
    "help",
    "security",
    "abuse",
    "postmaster",
    "hostmaster",
    "webmaster",
    "localhost",
    "astmora",
    "mesh",
    "router",
    "m",
    "node",
    "nodes",
];

fn default_loopback_target_host() -> String {
    "127.0.0.1".to_owned()
}

/// Validates and normalizes a single-label DNS slug (RFC 1123, lowercase `[a-z0-9-]`, 2..=63 chars,
/// rejects punycode `xn--` homographs and system reserved names unless `allow_reserved` is true).
pub fn validate_domain_slug(raw: &str, allow_reserved: bool) -> Result<String, String> {
    let clean = raw.trim().to_ascii_lowercase();
    if clean.len() < 2 || clean.len() > 63 {
        return Err("子域名长度必须为 2~63 个字符".to_owned());
    }
    if !clean
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("子域名只能包含小写字母、数字和连字符 '-'（单层子域，不能含 '.'）".to_owned());
    }
    if clean.starts_with('-') || clean.ends_with('-') {
        return Err("子域名不能以连字符 '-' 开头或结尾".to_owned());
    }
    if clean.starts_with("xn--") {
        return Err("禁止使用 Punycode 前缀 'xn--' 作为子域名".to_owned());
    }
    if !allow_reserved && RESERVED_DOMAIN_SLUGS.contains(&clean.as_str()) {
        return Err(format!("子域名 '{clean}' 为系统保留名称，请换一个名称"));
    }
    Ok(clean)
}

/// Normalizes a target host for an `http_port` domain route (`127.0.0.1`, `localhost`, or LAN IP/hostname).
pub fn validate_domain_target_host(raw: &str) -> Result<String, String> {
    let clean = raw.trim();
    if clean.is_empty() {
        return Ok(default_loopback_target_host());
    }
    if clean.len() > 253
        || clean
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || b == b'/' || b == b'\\')
    {
        return Err("目标主机地址包含非法字符".to_owned());
    }
    Ok(clean.to_owned())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainRouteTargetKind {
    /// Target node's protected Astmora Web UI (`ServerWebAccess`, requires token protection).
    #[default]
    WebUi,
    /// Arbitrary local or LAN HTTP/WebSocket port on the target node (e.g. NAS / fnOS / panel).
    HttpPort,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DomainRouteView {
    pub id: String,
    pub slug: String,
    pub fqdn: String,
    pub node_id: String,
    #[serde(default)]
    pub node_name: String,
    #[serde(default)]
    pub node_online: bool,
    pub target_kind: DomainRouteTargetKind,
    #[serde(default = "default_loopback_target_host")]
    pub target_host: String,
    pub target_port: u16,
    #[serde(default)]
    pub target_tls: bool,
    pub enabled: bool,
    pub owner_account_id: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreateDomainRouteRequest {
    pub slug: String,
    pub node_id: String,
    #[serde(default)]
    pub target_kind: DomainRouteTargetKind,
    #[serde(default)]
    pub target_host: Option<String>,
    #[serde(default)]
    pub target_port: Option<u16>,
    #[serde(default)]
    pub target_tls: bool,
    /// Defaults to `false` (fail-closed) unless explicitly opted in.
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UpdateDomainRouteRequest {
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub target_kind: Option<DomainRouteTargetKind>,
    #[serde(default)]
    pub target_host: Option<String>,
    #[serde(default)]
    pub target_port: Option<u16>,
    #[serde(default)]
    pub target_tls: Option<bool>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DomainRouteListResponse {
    pub public_domain_base: String,
    pub routes: Vec<DomainRouteView>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DomainRouteResolveResponse {
    pub found: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<DomainRouteView>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify_detects_tampering() {
        let sk = SecretKey::generate();
        let node_id = sk.public();
        let body = br#"{"hello":"world"}"#;
        let signed = sign_http_request(&sk, "POST", "/api/v1/nodes/self/addr?v=1", 1700000000, "nonce-1", body);

        assert_eq!(signed.node_id, node_id.to_string());
        verify_http_signature(
            &node_id,
            "POST",
            "/api/v1/nodes/self/addr?v=1",
            1700000000,
            "nonce-1",
            body,
            &signed.signature,
        )
        .unwrap();

        assert!(verify_http_signature(
            &node_id,
            "POST",
            "/api/v1/nodes/self/addr?v=1",
            1700000000,
            "nonce-1",
            br#"{"hello":"tampered"}"#,
            &signed.signature,
        )
        .is_err());

        assert!(verify_http_signature(
            &node_id,
            "PUT",
            "/api/v1/nodes/self/addr?v=1",
            1700000000,
            "nonce-1",
            body,
            &signed.signature,
        )
        .is_err());
    }

    #[test]
    fn mesh_pair_uri_roundtrip() {
        let sk = SecretKey::generate();
        let uri_obj = MeshPairUri {
            hub_url: "https://hub.astmora.example:8443/".into(),
            node_id: sk.public().to_string(),
            code: "abc-123".into(),
            name: "Studio Mac".into(),
        };
        let encoded = uri_obj.to_uri().unwrap();
        assert!(encoded.starts_with(MESH_PAIR_SCHEME));
        let parsed = MeshPairUri::parse(&encoded).unwrap();
        assert_eq!(parsed.hub_url, "https://hub.astmora.example:8443");
        assert_eq!(parsed.node_id, sk.public().to_string());
        assert_eq!(parsed.code, "abc-123");
        assert_eq!(parsed.name, "Studio Mac");

        assert!(MeshPairUri::parse("astmora://pair?id=1").is_err());

        let node = sk.public().to_string();
        assert!(MeshPairUri::parse(&format!(
            "astmora://mesh-pair?hub=javascript:alert(1)&node={node}&code=abc"
        ))
        .is_err());
        assert!(MeshPairUri::parse(&format!(
            "astmora://mesh-pair?hub=file:///etc/passwd&node={node}&code=abc"
        ))
        .is_err());
        assert!(MeshPairUri::parse(&format!(
            "astmora://mesh-pair?hub=ftp://hub.example&node={node}&code=abc"
        ))
        .is_err());
    }

    #[test]
    fn group_typing_proto_roundtrip_and_backcompat() {
        let req = PostGroupTypingRequest {
            agent_id: "nabe-analyst".into(),
            agent_name: "纳贝数据查询专家".into(),
            seq: Some(49),
            typing: true,
            ttl_secs: Some(60),
            search_count: Some(3),
            tool_count: Some(5),
            active_tool: Some("read_file".into()),
            started_at: Some("2026-12-07T08:59:00Z".into()),
        };
        let req_json = serde_json::to_string(&req).unwrap();
        let decoded_req: PostGroupTypingRequest = serde_json::from_str(&req_json).unwrap();
        assert_eq!(decoded_req, req);

        let bell = HubBellEvent::AgentTyping {
            group_id: "grp_123".into(),
            node_id: "node_b".into(),
            agent_id: "nabe-analyst".into(),
            agent_name: "纳贝数据查询专家".into(),
            seq: Some(49),
            typing: true,
            expires_at: Some("2026-12-07T09:00:00Z".into()),
            search_count: Some(3),
            tool_count: Some(5),
            active_tool: Some("read_file".into()),
            started_at: Some("2026-12-07T08:59:00Z".into()),
        };
        let bell_json = serde_json::to_string(&bell).unwrap();
        let decoded_bell: HubBellEvent = serde_json::from_str(&bell_json).unwrap();
        assert_eq!(decoded_bell, bell);

        // Older peers/Hubs omit live activity fields.
        let legacy_bell = r#"{
            "type": "agent_typing",
            "group_id": "grp_123",
            "node_id": "node_b",
            "agent_id": "nabe-analyst",
            "typing": true
        }"#;
        let parsed_bell: HubBellEvent = serde_json::from_str(legacy_bell).unwrap();
        assert!(matches!(
            parsed_bell,
            HubBellEvent::AgentTyping {
                search_count: None,
                tool_count: None,
                active_tool: None,
                started_at: None,
                ..
            }
        ));

        // Older Hubs omit `typing_agents` in catchup responses.
        let legacy_catchup = r#"{
            "group_id": "grp_123",
            "watermark_w": 0,
            "summary_seq_s": 0,
            "latest_seq_l": 10,
            "events": [],
            "mention_events": [],
            "has_more": false
        }"#;
        let parsed: GroupCatchupResponse = serde_json::from_str(legacy_catchup).unwrap();
        assert!(parsed.typing_agents.is_empty());
    }

    #[test]
    fn seal_and_unseal_for_node_roundtrip_and_isolation() {
        let alice = SecretKey::generate();
        let bob = SecretKey::generate();
        let aad = b"control_invite:permanent";
        let secret = b"RCP-ABCD-EFGH-JKLM";

        let sealed = seal_for_node(&alice.public(), aad, secret).unwrap();
        assert!(sealed.starts_with("v1."));
        let opened = unseal_for_node(&alice, aad, &sealed).unwrap();
        assert_eq!(opened, secret);

        // Wrong recipient cannot decrypt.
        assert!(unseal_for_node(&bob, aad, &sealed).is_err());
        // Wrong AAD cannot decrypt.
        assert!(unseal_for_node(&alice, b"wrong-aad", &sealed).is_err());
    }

    #[test]
    fn control_ticket_sign_and_verify_detects_tampering() {
        let hub_sk = SecretKey::generate();
        let other_sk = SecretKey::generate();
        let payload = ControlTicketPayload {
            session_id: "cs_123456".into(),
            host_node_id: SecretKey::generate().public().to_string(),
            controller_node_id: SecretKey::generate().public().to_string(),
            controller_name: "Laptop B".into(),
            invite_id: "ci_1".into(),
            invite_kind: ControlInviteKind::OneTime,
            invite_version: 3,
            issued_at: 1700000000,
            expires_at: 1700000120,
        };
        let ticket = sign_control_ticket(&hub_sk, payload);
        verify_control_ticket(&hub_sk.public(), &ticket).unwrap();
        assert!(verify_control_ticket(&other_sk.public(), &ticket).is_err());

        let mut tampered = ticket.clone();
        tampered.payload.invite_version = 4;
        assert!(verify_control_ticket(&hub_sk.public(), &tampered).is_err());

        let mut tampered_name = ticket.clone();
        tampered_name.payload.controller_name = "Spoofed Admin\nHost".into();
        assert!(verify_control_ticket(&hub_sk.public(), &tampered_name).is_err());
    }

    #[test]
    fn domain_slug_validation_enforces_rfc1123_and_reserved_words() {
        assert_eq!(validate_domain_slug(" Home-01 ", false).unwrap(), "home-01");
        assert_eq!(validate_domain_slug("nas-home", false).unwrap(), "nas-home");
        assert!(validate_domain_slug("a", false).is_err());
        assert!(validate_domain_slug("-bad", false).is_err());
        assert!(validate_domain_slug("bad-", false).is_err());
        assert!(validate_domain_slug("a.b", false).is_err());
        assert!(validate_domain_slug("xn--puny", false).is_err());
        assert!(validate_domain_slug("admin", false).is_err());
        assert!(validate_domain_slug("hub", false).is_err());
        assert_eq!(validate_domain_slug("hub", true).unwrap(), "hub");
    }

    #[test]
    fn entitlement_token_sign_verify_and_tamper_detection() {
        let hub_sk = SecretKey::generate();
        let other_sk = SecretKey::generate();
        let snap = EntitlementSnapshot {
            account_id: "acc_test_1".into(),
            edition: HubEdition::PersonalSaas,
            billing_mode: BillingMode::Subscription,
            billing_enforced: true,
            assigned_plan_id: PLAN_PRO.into(),
            effective_plan_id: PLAN_PRO.into(),
            effective_plan_name: "个人专业版".into(),
            subscription: AccountSubscriptionDto {
                account_id: "acc_test_1".into(),
                plan_id: PLAN_PRO.into(),
                plan_name: "个人专业版".into(),
                status: "active".into(),
                source: "admin_grant".into(),
                current_period_start: None,
                current_period_end: None,
                cancel_at_period_end: false,
                updated_at: "2026-12-25T00:00:00Z".into(),
            },
            limits: PlanLimitsDto {
                max_devices: 10,
                max_groups: 10,
                max_mesh_groups: 10,
                max_domain_routes: 5,
                max_file_bytes: 100 * 1024 * 1024,
                monthly_credits: 500_000,
            },
            usage: AccountUsageSummaryDto::default(),
            features: vec![
                FEATURE_MESH_RELAY_FAST.into(),
                FEATURE_REMOTE_CONTROL.into(),
            ],
            notice: None,
            issued_at: 1_798_160_000,
            expires_at: 1_798_163_600,
        };
        let token = sign_entitlement_snapshot(&hub_sk, snap);
        verify_entitlement_token(&hub_sk.public(), &token).unwrap();
        assert!(verify_entitlement_token(&other_sk.public(), &token).is_err());

        let mut tampered_plan = token.clone();
        tampered_plan.entitlement.effective_plan_id = PLAN_MAX.into();
        assert!(verify_entitlement_token(&hub_sk.public(), &tampered_plan).is_err());

        let mut tampered_mode = token.clone();
        tampered_mode.entitlement.billing_enforced = false;
        assert!(verify_entitlement_token(&hub_sk.public(), &tampered_mode).is_err());

        let mut tampered_limit = token.clone();
        tampered_limit.entitlement.limits.max_devices = 999;
        assert!(verify_entitlement_token(&hub_sk.public(), &tampered_limit).is_err());

        // Legacy HubInfoResponse JSON without edition/billing still deserializes to FreeAll PersonalSaas.
        let legacy_info = r#"{
            "version": "0.1.0",
            "relay_url": "https://relay.example.com",
            "addr_ttl_secs": 300,
            "allow_register": true
        }"#;
        let parsed: HubInfoResponse = serde_json::from_str(legacy_info).unwrap();
        assert_eq!(parsed.edition, HubEdition::PersonalSaas);
        assert_eq!(parsed.billing.billing_mode, BillingMode::FreeAll);
        assert!(!parsed.billing.subscriptions_enabled);
    }

    #[test]
    fn enterprise_license_and_artifact_digest_sign_verify_and_reject_tamper() {
        let issuer_sk = SecretKey::generate();
        let other_sk = SecretKey::generate();
        let now = 1_798_200_000i64;
        let lic = EnterpriseLicensePayload {
            id: "lic_acme_01".into(),
            org_name: "Acme Corp".into(),
            edition: HubEdition::Enterprise,
            max_seats: 200,
            max_devices: 1000,
            features: vec![FEATURE_ENTERPRISE_SSO.into(), FEATURE_ENTERPRISE_RBAC.into()],
            issued_at: now - 60,
            expires_at: now + 3600,
        };
        let signed = sign_enterprise_license(&issuer_sk, lic);
        verify_enterprise_license(&issuer_sk.public(), &signed, now).unwrap();
        assert!(verify_enterprise_license(&other_sk.public(), &signed, now).is_err());
        assert!(verify_enterprise_license(&issuer_sk.public(), &signed, now + 7200).is_err());

        let mut tampered = signed.clone();
        tampered.license.max_seats = 9999;
        assert!(verify_enterprise_license(&issuer_sk.public(), &tampered, now).is_err());

        let sig = sign_artifact_digest(&issuer_sk, "astmora-app-store", "astmora-pm@1.0.0", "deadbeef");
        verify_artifact_digest(&issuer_sk.public(), "astmora-app-store", "astmora-pm@1.0.0", "DEADBEEF", &sig).unwrap();
        assert!(verify_artifact_digest(&issuer_sk.public(), "astmora-app-store", "astmora-pm@1.0.1", "deadbeef", &sig).is_err());
        assert!(verify_artifact_digest(&other_sk.public(), "astmora-app-store", "astmora-pm@1.0.0", "deadbeef", &sig).is_err());
    }

    #[test]
    fn hubnet_suffix_validation_and_wildcard_label_extraction() {
        assert_eq!(validate_hubnet_domain_suffix("mora").unwrap(), "mora");
        assert_eq!(validate_hubnet_domain_suffix(" .Mesh. ").unwrap(), "mesh");
        assert_eq!(validate_hubnet_domain_suffix("internal").unwrap(), "internal");
        assert!(validate_hubnet_domain_suffix("astmora").is_err());
        assert!(validate_hubnet_domain_suffix("local").is_err());
        assert!(validate_hubnet_domain_suffix("dev").is_err());
        assert!(validate_hubnet_domain_suffix("app").is_err());
        assert!(validate_hubnet_domain_suffix("com").is_err());
        assert!(validate_hubnet_domain_suffix("a.b").is_err());
        assert!(validate_hubnet_domain_suffix("xn--test").is_err());
        assert!(validate_hubnet_domain_suffix("a").is_err());

        assert_eq!(
            extract_wildcard_device_label("las-test.mora", "mora"),
            Some("las-test")
        );
        assert_eq!(
            extract_wildcard_device_label("api.las-test.mora", "mora"),
            Some("las-test")
        );
        assert_eq!(
            extract_wildcard_device_label("a.b.las-test.mora.", "mora"),
            Some("las-test")
        );
        assert_eq!(extract_wildcard_device_label("mora", "mora"), None);
        assert_eq!(extract_wildcard_device_label(".las-test.mora", "mora"), None);
        assert_eq!(extract_wildcard_device_label("api..las-test.mora", "mora"), None);
        assert_eq!(extract_wildcard_device_label("las-test.astmora", "mora"), None);
        assert_eq!(
            extract_wildcard_device_label("grafana.home-server.astmora", "astmora"),
            Some("home-server")
        );
    }
}
