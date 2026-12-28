//! Gateway engine configuration stored natively in Hub's SQLite `hub_settings` table.
//!
//! Eliminates standalone `astmora-router` operational fields (`listen`, `db_path`, `admin_token`,
//! `deploy_mode`) while providing [`GatewayEngineConfig::from_legacy_yaml`] for clean one-click
//! migration from existing standalone `astmora-router` `config.yaml` files.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::gateway::pricing::CreditsPricing;

pub const DEFAULT_MODEL_REFRESH_INTERVAL_SECS: u64 = 60;
pub const DEFAULT_QUOTA_ALERT_INTERVAL_SECS: u64 = 120;
pub const DEFAULT_QUOTA_WARN_PERCENT: f64 = 20.0;
pub const DEFAULT_QUOTA_CRITICAL_PERCENT: f64 = 5.0;
pub const DEFAULT_QUOTA_DEPLETED_PERCENT: f64 = 2.0;
pub const DEFAULT_QUOTA_MAX_RESET_HOLD_SECS: u64 = 6 * 3600;

/// Validate an IP address or CIDR entry (`127.0.0.0/8`, `::1/128`, `10.0.0.1`).
pub fn is_trusted_proxy_entry(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Some((ip_part, prefix_part)) = trimmed.split_once('/') {
        let Ok(ip) = ip_part.parse::<IpAddr>() else {
            return false;
        };
        let Ok(prefix) = prefix_part.parse::<u8>() else {
            return false;
        };
        match ip {
            IpAddr::V4(_) => prefix <= 32,
            IpAddr::V6(_) => prefix <= 128,
        }
    } else {
        trimmed.parse::<IpAddr>().is_ok()
    }
}

/// Check whether `ip` matches any IP or CIDR entry in `trusted`.
pub fn ip_matches_trusted(ip: IpAddr, trusted: &[String]) -> bool {
    let ip = ip.to_canonical();
    for raw in trusted {
        let trimmed = raw.trim();
        if let Some((net_str, bits_str)) = trimmed.split_once('/') {
            let (Ok(net), Ok(bits)) = (net_str.parse::<IpAddr>(), bits_str.parse::<u32>()) else {
                continue;
            };
            match (ip, net.to_canonical()) {
                (IpAddr::V4(a), IpAddr::V4(b)) if bits <= 32 => {
                    let mask = if bits == 0 { 0u32 } else { !0u32 << (32 - bits) };
                    if (u32::from(a) & mask) == (u32::from(b) & mask) {
                        return true;
                    }
                }
                (IpAddr::V6(a), IpAddr::V6(b)) if bits <= 128 => {
                    let mask = if bits == 0 { 0u128 } else { !0u128 << (128 - bits) };
                    if (u128::from(a) & mask) == (u128::from(b) & mask) {
                        return true;
                    }
                }
                _ => {}
            }
        } else if let Ok(exact) = trimmed.parse::<IpAddr>() {
            if ip == exact.to_canonical() {
                return true;
            }
        }
    }
    false
}

/// Native Hub AI Gateway engine configuration (persisted as JSON inside `hub_settings`).
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GatewayEngineConfig {
    /// Trusted reverse-proxy IPs or CIDRs for `X-Forwarded-For` client IP logging.
    #[serde(default = "default_trusted_proxies")]
    pub trusted_proxies: Vec<String>,
    /// Automatic upstream `/v1/models` scan interval in seconds (`0` disables periodic refresh).
    #[serde(
        default = "default_model_refresh_interval_secs",
        skip_serializing_if = "is_default_model_refresh_interval"
    )]
    pub model_refresh_interval_secs: u64,
    /// Upstream quota alert thresholds & optional alert webhook.
    #[serde(default, skip_serializing_if = "is_default_quota_alerts")]
    pub quota_alerts: QuotaAlerts,
    /// Model Credits pricing rules (also accepts legacy `hub_billing` key when importing YAML).
    #[serde(
        default,
        alias = "hub_billing",
        skip_serializing_if = "CreditsPricing::is_default"
    )]
    pub pricing: CreditsPricing,
    /// Public model catalog derived from configured upstreams & routes.
    #[serde(default, deserialize_with = "deserialize_catalog")]
    pub model_catalog: Vec<CatalogModel>,
    /// Explicit multi-hop failover / round-robin routes per public model ID.
    #[serde(default)]
    pub model_routes: Vec<ModelRoute>,
    /// Configured upstream LLM & web_search channels.
    #[serde(default)]
    pub upstreams: Vec<Upstream>,
}

impl Default for GatewayEngineConfig {
    fn default() -> Self {
        Self {
            trusted_proxies: default_trusted_proxies(),
            model_refresh_interval_secs: DEFAULT_MODEL_REFRESH_INTERVAL_SECS,
            quota_alerts: QuotaAlerts::default(),
            pricing: CreditsPricing::default(),
            model_catalog: Vec::new(),
            model_routes: Vec::new(),
            upstreams: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CatalogModel {
    pub id: String,
    pub provider: String,
}

fn default_trusted_proxies() -> Vec<String> {
    vec!["127.0.0.0/8".into(), "::1/128".into()]
}

fn default_model_refresh_interval_secs() -> u64 {
    DEFAULT_MODEL_REFRESH_INTERVAL_SECS
}

fn is_default_quota_alerts(value: &QuotaAlerts) -> bool {
    *value == QuotaAlerts::default()
}

fn is_default_model_refresh_interval(value: &u64) -> bool {
    *value == DEFAULT_MODEL_REFRESH_INTERVAL_SECS
}

fn deserialize_catalog<'de, D>(deserializer: D) -> Result<Vec<CatalogModel>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Entry {
        Id(String),
        Owned {
            id: String,
            #[serde(default)]
            provider: String,
        },
    }
    let entries = Vec::<Entry>::deserialize(deserializer)?;
    Ok(entries
        .into_iter()
        .map(|entry| match entry {
            Entry::Id(id) => CatalogModel {
                id,
                provider: String::new(),
            },
            Entry::Owned { id, provider } => CatalogModel { id, provider },
        })
        .collect())
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RouteStrategy {
    #[default]
    Failover,
    RoundRobin,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct RouteHop {
    pub upstream: String,
    pub model: String,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct ModelRoute {
    pub public_model: String,
    pub upstream: String,
    pub upstream_model: String,
    #[serde(default)]
    pub strategy: RouteStrategy,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hops: Vec<RouteHop>,
}

impl ModelRoute {
    pub fn chain(model: &str, hops: &[(&str, &str)], strategy: RouteStrategy) -> Self {
        let hops: Vec<RouteHop> = hops
            .iter()
            .map(|(upstream, upstream_model)| RouteHop {
                upstream: (*upstream).to_string(),
                model: (*upstream_model).to_string(),
            })
            .collect();
        Self {
            public_model: model.to_string(),
            upstream: hops
                .first()
                .map(|hop| hop.upstream.clone())
                .unwrap_or_default(),
            upstream_model: hops
                .first()
                .map(|hop| hop.model.clone())
                .unwrap_or_else(|| model.to_string()),
            strategy,
            hops,
        }
    }

    pub fn hop_list(&self) -> Vec<RouteHop> {
        let source = if self.hops.is_empty() {
            if self.upstream.trim().is_empty() {
                Vec::new()
            } else {
                vec![RouteHop {
                    upstream: self.upstream.clone(),
                    model: if self.upstream_model.trim().is_empty() {
                        self.public_model.clone()
                    } else {
                        self.upstream_model.clone()
                    },
                }]
            }
        } else {
            self.hops.clone()
        };
        let mut seen = HashSet::new();
        source
            .into_iter()
            .filter_map(|hop| {
                let upstream = hop.upstream.trim().to_string();
                let model = hop.model.trim().to_string();
                if upstream.is_empty() || model.is_empty() {
                    return None;
                }
                let key = format!("{upstream}\n{model}");
                if !seen.insert(key) {
                    return None;
                }
                Some(RouteHop { upstream, model })
            })
            .collect()
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Upstream {
    pub name: String,
    pub base_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub generic_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub responses_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub anthropic_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub auth_mode: AuthMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<Protocol>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models_path: Option<String>,
    #[serde(default = "d_priority")]
    pub priority: u32,
    #[serde(default = "d_first_byte_ms")]
    pub first_byte_timeout_ms: u64,
    #[serde(default = "d_cooldown_ms")]
    pub cooldown_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_account: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub lock_models: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub exclusive: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_models: Vec<String>,
    #[serde(default, skip_serializing_if = "is_default_header")]
    pub header_profile: HeaderProfile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota: Option<QuotaSource>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct QuotaSource {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct QuotaAlerts {
    #[serde(default = "default_quota_alert_interval_secs")]
    pub interval_secs: u64,
    #[serde(default = "default_quota_warn_percent")]
    pub warn_percent: f64,
    #[serde(default = "default_quota_critical_percent")]
    pub critical_percent: f64,
    #[serde(default = "default_quota_depleted_percent")]
    pub depleted_percent: f64,
    #[serde(default = "default_quota_max_reset_hold_secs")]
    pub max_reset_hold_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook: Option<String>,
}

impl Default for QuotaAlerts {
    fn default() -> Self {
        Self {
            interval_secs: DEFAULT_QUOTA_ALERT_INTERVAL_SECS,
            warn_percent: DEFAULT_QUOTA_WARN_PERCENT,
            critical_percent: DEFAULT_QUOTA_CRITICAL_PERCENT,
            depleted_percent: DEFAULT_QUOTA_DEPLETED_PERCENT,
            max_reset_hold_secs: DEFAULT_QUOTA_MAX_RESET_HOLD_SECS,
            webhook: None,
        }
    }
}

fn default_quota_alert_interval_secs() -> u64 {
    DEFAULT_QUOTA_ALERT_INTERVAL_SECS
}
fn default_quota_warn_percent() -> f64 {
    DEFAULT_QUOTA_WARN_PERCENT
}
fn default_quota_critical_percent() -> f64 {
    DEFAULT_QUOTA_CRITICAL_PERCENT
}
fn default_quota_depleted_percent() -> f64 {
    DEFAULT_QUOTA_DEPLETED_PERCENT
}
fn default_quota_max_reset_hold_secs() -> u64 {
    DEFAULT_QUOTA_MAX_RESET_HOLD_SECS
}
fn is_false(value: &bool) -> bool {
    !*value
}
fn default_true() -> bool {
    true
}
fn is_true(value: &bool) -> bool {
    *value
}
fn is_default_header(value: &HeaderProfile) -> bool {
    *value == HeaderProfile::None
}

/// Case-insensitive wildcard glob matcher (`*` matches any sequence of characters).
pub fn model_glob_matches(pattern: &str, value: &str) -> bool {
    let p = pattern.trim().to_ascii_lowercase();
    if p.is_empty() {
        return false;
    }
    let v = value.trim().to_ascii_lowercase();
    if !p.contains('*') {
        return p == v;
    }
    let parts: Vec<&str> = p.split('*').collect();
    let mut pos = 0usize;
    let starts_wild = p.starts_with('*');
    let ends_wild = p.ends_with('*');
    for (idx, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if idx == 0 && !starts_wild {
            if !v.starts_with(part) {
                return false;
            }
            pos = part.len();
        } else if idx + 1 == parts.len() && !ends_wild {
            return v[pos..].ends_with(part);
        } else if let Some(found) = v[pos..].find(part) {
            pos += found + part.len();
        } else {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HeaderProfile {
    #[default]
    None,
    GrokCli,
    #[serde(rename = "openai_codex", alias = "open_ai_codex")]
    OpenAiCodex,
    Browser,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    #[default]
    Bearer,
    ApiKey,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    #[serde(rename = "openai", alias = "open_ai")]
    OpenAi,
    Anthropic,
    #[serde(rename = "responses", alias = "openai_responses")]
    Responses,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointKind {
    Generic,
    Responses,
    Anthropic,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dispatch {
    pub protocol: Protocol,
    pub base_url: String,
    pub translate: bool,
}

impl Upstream {
    pub fn is_model_excluded(&self, model: &str) -> bool {
        let model = model.trim();
        if model.is_empty() || self.exclude_models.is_empty() {
            return false;
        }
        self.exclude_models
            .iter()
            .any(|pattern| model_glob_matches(pattern, model))
    }

    pub fn effective_protocol(&self) -> Protocol {
        self.protocol
            .unwrap_or_else(|| infer_protocol(&self.base_url))
    }

    pub fn credential_path(&self) -> Option<&str> {
        self.credential
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
    }

    pub fn absolutize_credential(&mut self, base: Option<&Path>) {
        let Some(path) = self.credential_path().map(str::to_string) else {
            self.credential = None;
            return;
        };
        let absolute = match Path::new(&path) {
            candidate if candidate.is_absolute() => candidate.to_path_buf(),
            candidate => base.unwrap_or_else(|| Path::new(".")).join(candidate),
        };
        self.credential = Some(absolute.to_string_lossy().into_owned());
        if let Some(account) = self.credential_account.clone() {
            let account = account.trim();
            self.credential_account = if account.is_empty() {
                None
            } else {
                Some(account.to_string())
            };
        }
    }

    pub fn normalize_protocol_urls(&mut self) {
        let any = !self.generic_url.trim().is_empty()
            || !self.responses_url.trim().is_empty()
            || !self.anthropic_url.trim().is_empty();
        if !any {
            if self.effective_protocol() == Protocol::Anthropic {
                self.anthropic_url = self.base_url.trim().to_string();
            } else {
                self.generic_url = self.base_url.trim().to_string();
            }
        }
        self.generic_url = self.generic_url.trim().to_string();
        self.responses_url = self.responses_url.trim().to_string();
        self.anthropic_url = self.anthropic_url.trim().to_string();
        if self.base_url.trim().is_empty() {
            self.base_url = [&self.generic_url, &self.anthropic_url, &self.responses_url]
                .into_iter()
                .find(|url| !url.is_empty())
                .cloned()
                .unwrap_or_default();
        }
    }

    pub fn models_base(&self) -> &str {
        let generic = self.generic_url.trim();
        if !generic.is_empty() {
            return generic;
        }
        let base = self.base_url.trim();
        if !base.is_empty() {
            return base;
        }
        let anthropic = self.anthropic_url.trim();
        if !anthropic.is_empty() {
            return anthropic;
        }
        self.responses_url.trim()
    }

    pub fn dispatch(&self, kind: EndpointKind) -> Option<Dispatch> {
        let configured = !self.generic_url.trim().is_empty()
            || !self.responses_url.trim().is_empty()
            || !self.anthropic_url.trim().is_empty();
        let generic = filled(&self.generic_url).or_else(|| {
            if configured || self.effective_protocol() == Protocol::Anthropic {
                None
            } else {
                filled(&self.base_url)
            }
        });
        let anthropic = filled(&self.anthropic_url).or_else(|| {
            if configured || self.effective_protocol() != Protocol::Anthropic {
                None
            } else {
                filled(&self.base_url)
            }
        });
        let responses = filled(&self.responses_url);
        match kind {
            EndpointKind::Generic => pick(
                Protocol::OpenAi,
                [
                    (generic, Protocol::OpenAi),
                    (anthropic, Protocol::Anthropic),
                    (responses, Protocol::Responses),
                ],
            ),
            EndpointKind::Anthropic => pick(
                Protocol::Anthropic,
                [
                    (anthropic, Protocol::Anthropic),
                    (generic, Protocol::OpenAi),
                    (responses, Protocol::Responses),
                ],
            ),
            EndpointKind::Responses => pick(
                Protocol::Responses,
                [
                    (responses, Protocol::Responses),
                    (generic, Protocol::OpenAi),
                    (anthropic, Protocol::Anthropic),
                ],
            ),
            EndpointKind::Other => {
                let base_url = generic
                    .clone()
                    .or(anthropic)
                    .or(responses)
                    .or_else(|| filled(&self.base_url))?;
                let protocol = if generic.is_some() {
                    Protocol::OpenAi
                } else {
                    self.effective_protocol()
                };
                Some(Dispatch {
                    protocol,
                    base_url,
                    translate: false,
                })
            }
        }
    }
}

fn filled(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn pick(client: Protocol, ranked: [(Option<String>, Protocol); 3]) -> Option<Dispatch> {
    let (base_url, protocol) = ranked
        .into_iter()
        .find_map(|(url, protocol)| url.map(|base_url| (base_url, protocol)))?;
    Some(Dispatch {
        protocol,
        base_url,
        translate: protocol != client,
    })
}

pub fn infer_protocol(base_url: &str) -> Protocol {
    let lower = base_url.to_ascii_lowercase();
    if lower.contains("/anthropic") || lower.contains("://api.anthropic.com") {
        Protocol::Anthropic
    } else {
        Protocol::OpenAi
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RoutingUpdate {
    pub upstreams: Vec<UpstreamInput>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpstreamInput {
    pub name: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub generic_url: Option<String>,
    #[serde(default)]
    pub responses_url: Option<String>,
    #[serde(default)]
    pub anthropic_url: Option<String>,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub auth_mode: Option<AuthMode>,
    #[serde(default)]
    pub protocol: Option<Protocol>,
    #[serde(default)]
    pub models_path: Option<String>,
    #[serde(default)]
    pub priority: Option<u32>,
    #[serde(default)]
    pub first_byte_timeout_ms: Option<u64>,
    #[serde(default)]
    pub cooldown_ms: Option<u64>,
    #[serde(default)]
    pub credential: Option<String>,
    #[serde(default)]
    pub credential_account: Option<String>,
    #[serde(default)]
    pub lock_models: Option<bool>,
    #[serde(default)]
    pub exclusive: Option<bool>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub exclude_models: Option<Vec<String>>,
    #[serde(default)]
    pub header_profile: Option<HeaderProfile>,
    #[serde(default)]
    pub previous_name: Option<String>,
    #[serde(default)]
    pub quota: Option<QuotaSource>,
}

fn d_priority() -> u32 {
    100
}
fn d_first_byte_ms() -> u64 {
    15_000
}
fn d_cooldown_ms() -> u64 {
    30_000
}

pub fn redact_secret(secret: &str) -> String {
    if secret.len() <= 10 {
        "***".into()
    } else {
        format!("{}...{}", &secret[..6], &secret[secret.len() - 4..])
    }
}

fn keeps_existing_secret(submitted: &str, existing: &str) -> bool {
    let submitted = submitted.trim();
    submitted.is_empty() || submitted == "***" || submitted == redact_secret(existing)
}

impl GatewayEngineConfig {
    /// Parse a legacy standalone `astmora-router` `config.yaml` (silently ignoring obsolete
    /// standalone fields like `listen`, `db_path`, `admin_token`, `deploy_mode`) and normalize
    /// all upstreams, routes, and pricing rules for storage in Hub's SQLite database.
    pub fn from_legacy_yaml(raw: &str) -> anyhow::Result<Self> {
        let mut cfg: Self = serde_yaml::from_str(raw)?;
        for upstream in &mut cfg.upstreams {
            upstream.normalize_protocol_urls();
            upstream.absolutize_credential(None);
        }
        cfg.publish_models();
        cfg.validate()?;
        Ok(cfg)
    }

    /// Load a legacy standalone `astmora-router` `config.yaml` file from disk (absolutizing
    /// any relative OAuth credential paths against the YAML file's parent directory).
    pub fn load_legacy_yaml_file(path: &Path) -> anyhow::Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        let mut cfg: Self = serde_yaml::from_str(&raw)?;
        let base = path.parent().filter(|dir| !dir.as_os_str().is_empty());
        for upstream in &mut cfg.upstreams {
            upstream.normalize_protocol_urls();
            upstream.absolutize_credential(base);
        }
        cfg.publish_models();
        cfg.validate()?;
        Ok(cfg)
    }

    /// Build a temporary normalized `Upstream` from an admin form draft to probe `/v1/models`
    /// before saving, transparently reusing the stored API key when left blank/masked.
    pub fn preview_upstream(&self, input: UpstreamInput) -> anyhow::Result<Upstream> {
        let name = input.name.trim().to_string();
        let lookup = input
            .previous_name
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or(name.as_str());
        let previous = if lookup.is_empty() {
            None
        } else {
            self.upstreams.iter().find(|u| u.name == lookup)
        };
        let submitted = input.api_key.trim();
        let has_credential = input
            .credential
            .as_deref()
            .map(str::trim)
            .is_some_and(|p| !p.is_empty())
            || previous.and_then(|u| u.credential_path()).is_some();
        let api_key = if let Some(prev) = previous {
            if keeps_existing_secret(submitted, &prev.api_key) {
                prev.api_key.clone()
            } else {
                submitted.to_string()
            }
        } else if submitted.is_empty() || submitted == "***" {
            if has_credential {
                String::new()
            } else {
                anyhow::bail!("api_key or OAuth credential is required to probe models");
            }
        } else {
            submitted.to_string()
        };
        let models_path = input
            .models_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_string);
        if let Some(ref path) = models_path {
            anyhow::ensure!(path.starts_with('/'), "models_path must start with /");
        }
        let mut upstream = Upstream {
            name: if name.is_empty() { "preview".into() } else { name },
            base_url: input.base_url.trim().to_string(),
            generic_url: input.generic_url.unwrap_or_default(),
            responses_url: input.responses_url.unwrap_or_default(),
            anthropic_url: input.anthropic_url.unwrap_or_default(),
            api_key,
            models: Vec::new(),
            auth_mode: input
                .auth_mode
                .unwrap_or_else(|| previous.map(|u| u.auth_mode).unwrap_or_default()),
            protocol: input
                .protocol
                .or_else(|| previous.and_then(|u| u.protocol)),
            models_path,
            priority: input.priority.unwrap_or_else(d_priority),
            first_byte_timeout_ms: input.first_byte_timeout_ms.unwrap_or_else(d_first_byte_ms),
            cooldown_ms: input.cooldown_ms.unwrap_or_else(d_cooldown_ms),
            credential: match input.credential.as_deref().map(str::trim) {
                None => previous.and_then(|u| u.credential.clone()),
                Some("") => None,
                Some(path) => Some(path.to_string()),
            },
            credential_account: match input.credential_account.as_deref().map(str::trim) {
                None => previous.and_then(|u| u.credential_account.clone()),
                Some("") => None,
                Some(acc) => Some(acc.to_string()),
            },
            lock_models: false,
            exclusive: false,
            enabled: input
                .enabled
                .unwrap_or_else(|| previous.map(|u| u.enabled).unwrap_or(true)),
            exclude_models: input
                .exclude_models
                .unwrap_or_else(|| previous.map(|u| u.exclude_models.clone()).unwrap_or_default())
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            header_profile: input
                .header_profile
                .unwrap_or_else(|| previous.map(|u| u.header_profile).unwrap_or_default()),
            quota: input.quota.or_else(|| previous.and_then(|u| u.quota.clone())),
        };
        upstream.normalize_protocol_urls();
        upstream.absolutize_credential(None);
        anyhow::ensure!(
            upstream.base_url.starts_with("http://") || upstream.base_url.starts_with("https://"),
            "upstream address must use http:// or https://"
        );
        Ok(upstream)
    }

    pub fn apply_routing(&mut self, update: RoutingUpdate) -> anyhow::Result<()> {
        let existing: HashMap<String, Upstream> = self
            .upstreams
            .iter()
            .cloned()
            .map(|upstream| (upstream.name.clone(), upstream))
            .collect();
        let mut upstreams = Vec::with_capacity(update.upstreams.len());
        for input in update.upstreams {
            let name = input.name.trim().to_string();
            anyhow::ensure!(!name.is_empty(), "upstream name must not be empty");
            let lookup = input
                .previous_name
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(name.as_str());
            let previous = existing.get(lookup);
            let submitted = input.api_key.trim();
            let api_key = if let Some(previous) = previous {
                if keeps_existing_secret(submitted, &previous.api_key) {
                    previous.api_key.clone()
                } else {
                    submitted.to_string()
                }
            } else if submitted.is_empty() || submitted == "***" {
                let has_credential = input
                    .credential
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|path| !path.is_empty());
                if has_credential {
                    String::new()
                } else {
                    anyhow::bail!("upstream {name} requires a new api_key");
                }
            } else {
                submitted.to_string()
            };
            let models: Vec<String> = input
                .models
                .into_iter()
                .map(|model| model.trim().to_string())
                .filter(|model| !model.is_empty())
                .collect();
            let models_path = input
                .models_path
                .as_deref()
                .map(str::trim)
                .filter(|path| !path.is_empty())
                .map(str::to_string);
            if let Some(path) = &models_path {
                anyhow::ensure!(
                    path.starts_with('/'),
                    "upstream {name} models_path must start with /"
                );
            }
            let mut upstream = Upstream {
                name,
                base_url: input.base_url.trim().to_string(),
                generic_url: input.generic_url.unwrap_or_default(),
                responses_url: input.responses_url.unwrap_or_default(),
                anthropic_url: input.anthropic_url.unwrap_or_default(),
                api_key,
                models,
                auth_mode: input
                    .auth_mode
                    .unwrap_or_else(|| previous.map(|item| item.auth_mode).unwrap_or_default()),
                protocol: input
                    .protocol
                    .or_else(|| previous.and_then(|item| item.protocol)),
                models_path,
                priority: input.priority.unwrap_or_else(|| {
                    previous
                        .map(|item| item.priority)
                        .unwrap_or_else(d_priority)
                }),
                first_byte_timeout_ms: input.first_byte_timeout_ms.unwrap_or_else(|| {
                    previous
                        .map(|item| item.first_byte_timeout_ms)
                        .unwrap_or_else(d_first_byte_ms)
                }),
                cooldown_ms: input.cooldown_ms.unwrap_or_else(|| {
                    previous
                        .map(|item| item.cooldown_ms)
                        .unwrap_or_else(d_cooldown_ms)
                }),
                credential: match input.credential.as_deref().map(str::trim) {
                    None => previous.and_then(|item| item.credential.clone()),
                    Some("") => None,
                    Some(path) => Some(path.to_string()),
                },
                credential_account: match input.credential_account.as_deref().map(str::trim) {
                    None => previous.and_then(|item| item.credential_account.clone()),
                    Some("") => None,
                    Some(account) => Some(account.to_string()),
                },
                lock_models: input
                    .lock_models
                    .unwrap_or_else(|| previous.map(|item| item.lock_models).unwrap_or(false)),
                exclusive: input
                    .exclusive
                    .unwrap_or_else(|| previous.map(|item| item.exclusive).unwrap_or(false)),
                enabled: input
                    .enabled
                    .unwrap_or_else(|| previous.map(|item| item.enabled).unwrap_or(true)),
                exclude_models: {
                    let raw = input.exclude_models.unwrap_or_else(|| {
                        previous
                            .map(|item| item.exclude_models.clone())
                            .unwrap_or_default()
                    });
                    let mut deduped = Vec::new();
                    for item in raw {
                        let pat = item.trim().to_string();
                        if !pat.is_empty() && !deduped.contains(&pat) {
                            deduped.push(pat);
                        }
                    }
                    deduped
                },
                header_profile: input.header_profile.unwrap_or_else(|| {
                    previous
                        .map(|item| item.header_profile)
                        .unwrap_or_default()
                }),
                quota: input
                    .quota
                    .or_else(|| previous.and_then(|item| item.quota.clone())),
            };
            upstream.normalize_protocol_urls();
            upstream.absolutize_credential(None);
            upstreams.push(upstream);
        }

        self.upstreams = upstreams;
        self.publish_models();
        self.validate()
    }

    pub fn claim_exclusive_models(&mut self) {
        let claimed: HashSet<String> = self
            .upstreams
            .iter()
            .filter(|upstream| upstream.enabled && upstream.exclusive)
            .flat_map(|upstream| {
                upstream
                    .models
                    .iter()
                    .filter(|id| !upstream.is_model_excluded(id))
                    .cloned()
            })
            .filter(|id| !id.is_empty() && !id.contains('*'))
            .collect();
        if claimed.is_empty() {
            return;
        }
        for upstream in &mut self.upstreams {
            if upstream.exclusive {
                continue;
            }
            upstream.models.retain(|id| !claimed.contains(id));
        }
    }

    pub fn publish_models(&mut self) {
        self.claim_exclusive_models();
        let mut catalog = Vec::new();
        let mut seen = HashSet::new();
        for upstream in &self.upstreams {
            if !upstream.enabled {
                continue;
            }
            for id in &upstream.models {
                let id = id.trim();
                if id.is_empty()
                    || id.contains('*')
                    || upstream.is_model_excluded(id)
                    || !seen.insert(id.to_string())
                {
                    continue;
                }
                catalog.push(CatalogModel {
                    id: id.to_string(),
                    provider: upstream.name.clone(),
                });
            }
        }
        let known: HashSet<&str> = self
            .upstreams
            .iter()
            .map(|upstream| upstream.name.as_str())
            .collect();
        let enabled_names: HashSet<&str> = self
            .upstreams
            .iter()
            .filter(|upstream| upstream.enabled)
            .map(|upstream| upstream.name.as_str())
            .collect();
        for route in &self.model_routes {
            if route.public_model.is_empty()
                || route.public_model.contains('*')
                || catalog.iter().any(|model| model.id == route.public_model)
            {
                continue;
            }
            let active_hops: Vec<_> = route
                .hop_list()
                .into_iter()
                .filter(|hop| enabled_names.contains(hop.upstream.as_str()))
                .collect();
            if let Some(first) = active_hops.first() {
                if first.model == route.public_model {
                    catalog.push(CatalogModel {
                        id: route.public_model.clone(),
                        provider: first.upstream.clone(),
                    });
                }
            }
        }
        let mut pins = Vec::new();
        let mut pinned = HashSet::new();
        for route in &self.model_routes {
            if route.public_model.is_empty()
                || route.public_model.contains('*')
                || !pinned.insert(route.public_model.clone())
            {
                continue;
            }
            let hops: Vec<RouteHop> = route
                .hop_list()
                .into_iter()
                .filter(|hop| known.contains(hop.upstream.as_str()))
                .collect();
            let Some(first) = hops.first().cloned() else {
                continue;
            };
            let active_first = hops
                .iter()
                .find(|hop| enabled_names.contains(hop.upstream.as_str()))
                .cloned();
            if let Some(entry) = catalog
                .iter_mut()
                .find(|model| model.id == route.public_model)
            {
                if let Some(ref af) = active_first {
                    entry.provider = af.upstream.clone();
                }
            }
            // Keep routes referencing known upstreams even when temporarily disabled so re-enabling
            // restores the full failover chain without data loss.
            if active_first.is_some()
                || hops.iter().any(|hop| known.contains(hop.upstream.as_str()))
            {
                pins.push(ModelRoute {
                    public_model: route.public_model.clone(),
                    upstream: first.upstream,
                    upstream_model: first.model,
                    strategy: route.strategy,
                    hops,
                });
            }
        }
        self.model_catalog = catalog;
        self.model_routes = pins;
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        for entry in &self.trusted_proxies {
            anyhow::ensure!(
                is_trusted_proxy_entry(entry),
                "trusted_proxies entry '{entry}' is not an IP or CIDR"
            );
        }
        let alerts = &self.quota_alerts;
        anyhow::ensure!(
            alerts.warn_percent >= alerts.critical_percent,
            "quota_alerts warn_percent must be >= critical_percent"
        );
        anyhow::ensure!(
            alerts.critical_percent >= alerts.depleted_percent,
            "quota_alerts critical_percent must be >= depleted_percent"
        );
        anyhow::ensure!(
            alerts.depleted_percent >= 0.0 && alerts.warn_percent <= 100.0,
            "quota_alerts thresholds must stay within 0-100"
        );
        if let Some(webhook) = alerts
            .webhook
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
        {
            anyhow::ensure!(
                webhook.starts_with("http://") || webhook.starts_with("https://"),
                "quota_alerts webhook must use http:// or https://"
            );
        }

        let mut upstream_names = HashSet::new();
        for upstream in &self.upstreams {
            anyhow::ensure!(
                !upstream.name.trim().is_empty(),
                "upstream name must not be empty"
            );
            anyhow::ensure!(
                upstream_names.insert(upstream.name.as_str()),
                "duplicate upstream name: {}",
                upstream.name
            );
            anyhow::ensure!(
                upstream.base_url.starts_with("http://")
                    || upstream.base_url.starts_with("https://"),
                "upstream {} base_url must use http:// or https://",
                upstream.name
            );
            for (label, url) in [
                ("generic_url", upstream.generic_url.as_str()),
                ("responses_url", upstream.responses_url.as_str()),
                ("anthropic_url", upstream.anthropic_url.as_str()),
            ] {
                if url.is_empty() {
                    continue;
                }
                anyhow::ensure!(
                    url.starts_with("http://") || url.starts_with("https://"),
                    "upstream {} {label} must use http:// or https://",
                    upstream.name
                );
            }
            anyhow::ensure!(
                !upstream.api_key.is_empty() || upstream.credential_path().is_some(),
                "upstream {} needs an api_key or a credential file",
                upstream.name
            );
            if let Some(path) = upstream.credential_path() {
                anyhow::ensure!(
                    Path::new(path).is_file(),
                    "upstream {} credential file does not exist",
                    upstream.name
                );
            }
            anyhow::ensure!(
                upstream.first_byte_timeout_ms > 0,
                "upstream {} first_byte_timeout_ms must be positive",
                upstream.name
            );
            anyhow::ensure!(
                upstream.cooldown_ms > 0,
                "upstream {} cooldown_ms must be positive",
                upstream.name
            );
            if let Some(path) = &upstream.models_path {
                anyhow::ensure!(
                    path.starts_with('/'),
                    "upstream {} models_path must start with /",
                    upstream.name
                );
            }
            if let Some(source) = &upstream.quota {
                if let Some(url) = source
                    .quota_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|url| !url.is_empty())
                {
                    anyhow::ensure!(
                        url.starts_with("http://") || url.starts_with("https://"),
                        "upstream {} quota_url must use http:// or https://",
                        upstream.name
                    );
                }
                if let Some(provider) = source
                    .provider
                    .as_deref()
                    .map(str::trim)
                    .filter(|provider| !provider.is_empty())
                {
                    anyhow::ensure!(
                        crate::gateway::quota::QuotaProvider::parse(provider).is_some(),
                        "upstream {} quota provider '{}' is unknown (expected minimax_coding_plan | glm_coding_plan | openai_billing)",
                        upstream.name,
                        provider
                    );
                }
            }
        }

        let mut public_models = HashSet::new();
        for route in &self.model_routes {
            anyhow::ensure!(
                !route.public_model.trim().is_empty(),
                "model route public_model must not be empty"
            );
            anyhow::ensure!(
                !route.upstream_model.trim().is_empty(),
                "model route {} upstream_model must not be empty",
                route.public_model
            );
            anyhow::ensure!(
                public_models.insert(route.public_model.as_str()),
                "duplicate public model route: {}",
                route.public_model
            );
            for hop in route.hop_list() {
                anyhow::ensure!(
                    upstream_names.contains(hop.upstream.as_str()),
                    "model route {} references unknown upstream {}",
                    route.public_model,
                    hop.upstream
                );
                anyhow::ensure!(
                    !hop.model.is_empty(),
                    "model route {} needs a provider model",
                    route.public_model
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> GatewayEngineConfig {
        GatewayEngineConfig::from_legacy_yaml(
            "listen: 127.0.0.1:20168\ndb_path: ./data/router.db\nadmin_token: legacy-ignored\nmodel_catalog: [listed]\nupstreams: [{name: primary, base_url: 'https://provider.example/v1', api_key: super-secret-key-value, models: ['*'], priority: 1}]",
        )
        .unwrap()
    }

    #[test]
    fn legacy_yaml_import_preserves_upstreams_routes_and_hub_billing_pricing() {
        let yaml = r#"
listen: 127.0.0.1:20168
db_path: ./data/router.db
admin_token: old-token
hub_billing:
  default_input_credits_per_1k: 2.5
  default_output_credits_per_1k: 5.0
  web_search_credits: 150
  model_pricing:
    - model: "claude-*"
      input_credits_per_1k: 4.0
      output_credits_per_1k: 16.0
      cache_read_credits_per_1k: 0.4
upstreams:
  - name: deepseek
    base_url: https://api.deepseek.com/v1
    api_key: sk-deepseek-test
    models: [deepseek-chat]
"#;
        let cfg = GatewayEngineConfig::from_legacy_yaml(yaml).unwrap();
        assert_eq!(cfg.upstreams.len(), 1);
        assert_eq!(cfg.upstreams[0].name, "deepseek");
        assert_eq!(cfg.pricing.default_input_credits_per_1k, 2.5);
        assert_eq!(cfg.pricing.web_search_credits, 150);
        assert_eq!(cfg.pricing.model_pricing.len(), 1);
        assert_eq!(cfg.model_catalog[0].id, "deepseek-chat");
    }

    #[test]
    fn routing_update_keeps_redacted_key_and_validates_empty_upstreams() {
        let mut config = sample();
        let update = serde_json::from_str::<RoutingUpdate>(&format!(
            r#"{{"upstreams":[{{"name":"primary","base_url":"https://provider.example/v1","api_key":"{}","models":["glm-4.6"],"priority":2}}]}}"#,
            redact_secret("super-secret-key-value")
        ))
        .unwrap();
        config.apply_routing(update).unwrap();
        assert_eq!(config.upstreams[0].api_key, "super-secret-key-value");
        assert_eq!(config.model_catalog[0].id, "glm-4.6");

        // Empty upstreams is valid in Hub (gateway idles until operator adds channels).
        config
            .apply_routing(RoutingUpdate { upstreams: vec![] })
            .unwrap();
        assert!(config.upstreams.is_empty());
    }

    #[test]
    fn trusted_proxy_validation_and_cidr_matching() {
        assert!(is_trusted_proxy_entry("127.0.0.0/8"));
        assert!(is_trusted_proxy_entry("::1/128"));
        assert!(is_trusted_proxy_entry("10.0.0.1"));
        assert!(!is_trusted_proxy_entry("not-an-ip"));
        assert!(!is_trusted_proxy_entry("127.0.0.1/99"));

        let trusted = vec!["127.0.0.0/8".into(), "10.0.0.0/8".into()];
        assert!(ip_matches_trusted("127.0.0.1".parse().unwrap(), &trusted));
        assert!(ip_matches_trusted("10.23.4.5".parse().unwrap(), &trusted));
        assert!(!ip_matches_trusted("198.51.100.9".parse().unwrap(), &trusted));
    }
}
