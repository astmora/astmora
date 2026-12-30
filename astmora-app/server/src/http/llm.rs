use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    path::{Path as FsPath, PathBuf},
};

use axum::{
    extract::{Extension, Path, Query, State},
    http::{
        header::{HeaderName, HeaderValue},
        StatusCode,
    },
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::watch;

use crate::{
    llm::{
        AcpTurnRequest, CompletionRequest, LlmClient, LlmMessage, ModelConfig, ModelGroupConfig,
        Protocol, ProviderConfig, PublicOAuthSummary, StartOpenAiOAuthRequest,
        OPENAI_API_RESOURCE,
    },
    mesh::{parse_mesh_node_id, MeshManager},
};

use super::{ApiError, AppState};

const MAX_EXTRA_HEADERS: usize = 32;
const MAX_HEADER_NAME_LEN: usize = 128;
const MAX_HEADER_VALUE_LEN: usize = 4096;
const REDACTED_HEADER_VALUE: &str = "***";
const MAX_COMPLETE_PROMPT_BYTES: usize = 512 * 1024;
const MAX_COMPLETE_SYSTEM_BYTES: usize = 128 * 1024;
const MAX_COMPLETE_TOKENS: u32 = 131_072;
const MAX_REASONING_EFFORT_LEN: usize = 32;
const MAX_CALLS_LIMIT: usize = 200;

const PROTECTED_HEADER_NAMES: [&str; 8] = [
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "upgrade",
    "te",
    "trailer",
    "keep-alive",
];

const CLOUD_METADATA_HOSTS: [&str; 2] = ["metadata.google.internal", "metadata.goog"];

fn bad_request(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message)
}

fn is_forbidden_ipv4(ip: std::net::Ipv4Addr) -> bool {
    ip.is_unspecified() || ip.is_link_local() || ip.is_broadcast() || ip.is_multicast()
}

fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_ipv4(v4),
        IpAddr::V6(v6) => {
            if v6.is_unspecified() || v6.is_multicast() {
                return true;
            }
            if (v6.segments()[0] & 0xffc0) == 0xfe80 {
                return true;
            }
            v6.to_ipv4_mapped().is_some_and(is_forbidden_ipv4)
        }
    }
}

/// Validate a provider `base_url`: only plain http(s) endpoints, no embedded credentials,
/// query, fragment, control characters or cloud-metadata / reserved IPs. Loopback and private
/// LAN addresses stay allowed so local Ollama / vLLM endpoints keep working.
fn validate_provider_base_url(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(bad_request("provider 'base_url' is required"));
    }
    if trimmed
        .chars()
        .any(|c| (c as u32) < 0x20 || c as u32 == 0x7f || c.is_whitespace())
    {
        return Err(bad_request(
            "provider 'base_url' must not contain control characters or whitespace",
        ));
    }
    let url = reqwest::Url::parse(trimmed)
        .map_err(|e| bad_request(format!("provider 'base_url' is not a valid URL: {e}")))?;
    let scheme = url.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(bad_request("provider 'base_url' must use http or https"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(bad_request(
            "provider 'base_url' must not embed credentials",
        ));
    }
    if url.query().is_some() {
        return Err(bad_request("provider 'base_url' must not contain a query"));
    }
    if url.fragment().is_some() {
        return Err(bad_request(
            "provider 'base_url' must not contain a fragment",
        ));
    }
    let host = url
        .host_str()
        .ok_or_else(|| bad_request("provider 'base_url' must contain a host"))?;
    let host_for_ip = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = host_for_ip.parse::<IpAddr>() {
        if is_forbidden_ip(ip) {
            return Err(bad_request(
                "provider 'base_url' must not target a reserved or link-local address",
            ));
        }
    } else {
        let normalized = host.trim_end_matches('.').to_ascii_lowercase();
        if CLOUD_METADATA_HOSTS.contains(&normalized.as_str()) {
            return Err(bad_request(
                "provider 'base_url' must not target a cloud metadata endpoint",
            ));
        }
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

fn same_origin(a: &reqwest::Url, b: &reqwest::Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn base_urls_same_origin(existing: &str, candidate: &str) -> bool {
    match (
        reqwest::Url::parse(existing.trim()),
        reqwest::Url::parse(candidate.trim()),
    ) {
        (Ok(a), Ok(b)) => same_origin(&a, &b),
        _ => false,
    }
}

fn is_sensitive_header_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "authorization" | "proxy-authorization" | "cookie" | "set-cookie"
    ) || ["api-key", "apikey", "token", "secret", "auth"]
        .iter()
        .any(|needle| lower.contains(needle))
}

fn has_redacted_sensitive_header(extra_headers: &Value) -> bool {
    extra_headers.as_object().is_some_and(|map| {
        map.iter().any(|(name, value)| {
            is_sensitive_header_name(name) && value.as_str() == Some(REDACTED_HEADER_VALUE)
        })
    })
}

fn restore_redacted_headers(new_headers: &mut Value, old_headers: &Value) {
    let (Some(new_map), Some(old_map)) = (new_headers.as_object_mut(), old_headers.as_object())
    else {
        return;
    };
    for (name, value) in new_map.iter_mut() {
        if is_sensitive_header_name(name) && value.as_str() == Some(REDACTED_HEADER_VALUE) {
            if let Some(old) = old_map.get(name) {
                *value = old.clone();
            }
        }
    }
}

fn validate_extra_headers(val: &mut Value) -> Result<(), ApiError> {
    if val.is_null() {
        *val = json!({});
    }
    let Some(map) = val.as_object() else {
        return Err(bad_request("'extra_headers' must be a JSON object"));
    };
    if map.len() > MAX_EXTRA_HEADERS {
        return Err(bad_request(format!(
            "'extra_headers' cannot exceed {MAX_EXTRA_HEADERS} entries"
        )));
    }
    for (name, value) in map.iter() {
        if name.is_empty() || name.len() > MAX_HEADER_NAME_LEN {
            return Err(bad_request("'extra_headers' names must be 1..=128 bytes"));
        }
        if HeaderName::from_bytes(name.as_bytes()).is_err() {
            return Err(bad_request(format!(
                "'extra_headers' name '{name}' is not a valid HTTP header name"
            )));
        }
        if PROTECTED_HEADER_NAMES
            .iter()
            .any(|protected| name.eq_ignore_ascii_case(protected))
        {
            return Err(bad_request(format!(
                "'extra_headers' cannot override the protected header '{name}'"
            )));
        }
        let Some(raw) = value.as_str() else {
            return Err(bad_request(format!(
                "'extra_headers' value for '{name}' must be a string"
            )));
        };
        if raw.len() > MAX_HEADER_VALUE_LEN {
            return Err(bad_request(format!(
                "'extra_headers' value for '{name}' exceeds {MAX_HEADER_VALUE_LEN} bytes"
            )));
        }
        if HeaderValue::from_str(raw).is_err() {
            return Err(bad_request(format!(
                "'extra_headers' value for '{name}' is not a valid HTTP header value"
            )));
        }
    }
    Ok(())
}

fn validate_entity_id(raw: &str, field: &str, max_len: usize) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(bad_request(format!("'{field}' cannot be empty")));
    }
    if trimmed.chars().count() > max_len {
        return Err(bad_request(format!(
            "'{field}' cannot exceed {max_len} characters"
        )));
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(bad_request(format!(
            "'{field}' must not contain whitespace or control characters"
        )));
    }
    Ok(trimmed.to_owned())
}

#[derive(Debug, Deserialize)]
pub struct RefreshQuery {
    #[serde(default)]
    pub refresh: bool,
    #[serde(default)]
    pub device_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AcpListQuery {
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Debug, Deserialize)]
pub struct CallsQuery {
    pub agent_id: Option<String>,
    pub window_id: Option<String>,
    #[serde(default = "default_limit")]
    pub limit: usize,
}

fn default_limit() -> usize {
    50
}

fn empty_json_object() -> Value {
    json!({})
}

#[derive(Debug, Deserialize)]
pub struct ProviderProbeBody {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub default_protocol: Protocol,
    #[serde(default = "empty_json_object")]
    pub extra_headers: Value,
}

#[derive(Debug, Deserialize)]
pub struct ProviderTestBody {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub vendor: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub default_protocol: Protocol,
    #[serde(default = "empty_json_object")]
    pub extra_headers: Value,
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SetProviderEnabledBody {
    pub enabled: bool,
}

fn resolve_provider_draft(
    state: &AppState,
    id: String,
    vendor: String,
    base_url: String,
    api_key: String,
    default_protocol: Protocol,
    mut extra_headers: Value,
) -> Result<(ProviderConfig, bool), ApiError> {
    if crate::entitlement::is_official_gateway_provider_id(&id) {
        let store = state.llm.api().store().ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "LLM persistent store is not configured",
            )
        })?;
        let existing = store
            .list_providers()?
            .into_iter()
            .find(|p| crate::entitlement::is_official_gateway_provider_id(&p.id))
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::NOT_FOUND,
                    "内置官方渠道尚未同步，请先登录 Astmora Hub 或刷新同步",
                )
            })?;
        let trimmed_base = base_url.trim();
        if !trimmed_base.is_empty() && !base_urls_same_origin(&existing.base_url, trimmed_base) {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "内置官方渠道不允许重定向请求地址",
            ));
        }
        let matches_saved_enabled = existing.enabled;
        return Ok((existing, matches_saved_enabled));
    }
    let base_url = validate_provider_base_url(&base_url)?;
    validate_extra_headers(&mut extra_headers)?;
    let mut provider = ProviderConfig {
        id: id.trim().to_owned(),
        vendor: vendor.trim().to_owned(),
        base_url,
        api_key: api_key.trim().to_owned(),
        default_protocol,
        extra_headers,
        enabled: true,
    };
    let mut matches_saved_enabled = false;
    if !provider.id.is_empty() {
        if let Some(store) = state.llm.api().store() {
            if let Ok(existing_list) = store.list_providers() {
                if let Some(existing) = existing_list.into_iter().find(|p| p.id == provider.id) {
                    if base_urls_same_origin(&existing.base_url, &provider.base_url) {
                        if provider.api_key.is_empty() {
                            provider.api_key = existing.api_key.clone();
                        }
                        let extra_empty = provider
                            .extra_headers
                            .as_object()
                            .is_none_or(|m| m.is_empty());
                        if extra_empty {
                            provider.extra_headers = existing.extra_headers.clone();
                        } else {
                            restore_redacted_headers(
                                &mut provider.extra_headers,
                                &existing.extra_headers,
                            );
                        }
                    } else {
                        if provider.api_key.is_empty() && !existing.api_key.trim().is_empty() {
                            return Err(bad_request(
                                "cannot reuse the saved 'api_key' for a different base_url origin; provide it explicitly",
                            ));
                        }
                        if provider.api_key.is_empty()
                            && store
                                .get_provider_oauth(&provider.id)
                                .ok()
                                .flatten()
                                .is_some()
                        {
                            return Err(bad_request(
                                "cannot reuse OpenAI OAuth login for a different base_url origin; log out or provide an 'api_key' explicitly",
                            ));
                        }
                        if has_redacted_sensitive_header(&provider.extra_headers) {
                            return Err(bad_request(
                                "cannot reuse saved sensitive headers for a different base_url origin; provide them explicitly",
                            ));
                        }
                    }
                    matches_saved_enabled = existing.enabled
                        && existing.base_url.trim().trim_end_matches('/') == provider.base_url
                        && existing.default_protocol == provider.default_protocol;
                }
            }
        }
    }
    Ok((provider, matches_saved_enabled))
}

#[derive(Debug, Serialize)]
struct PublicProviderView {
    id: String,
    vendor: String,
    base_url: String,
    has_api_key: bool,
    auth_mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    oauth: Option<PublicOAuthSummary>,
    default_protocol: Protocol,
    extra_headers: Value,
    enabled: bool,
    builtin: bool,
}

impl PublicProviderView {
    fn with_oauth(p: ProviderConfig, oauth: Option<PublicOAuthSummary>) -> Self {
        let mut extra_headers = p.extra_headers;
        if let Some(map) = extra_headers.as_object_mut() {
            for (name, value) in map.iter_mut() {
                if is_sensitive_header_name(name) && value.as_str().is_some_and(|s| !s.is_empty()) {
                    *value = json!(REDACTED_HEADER_VALUE);
                }
            }
        }
        let has_api_key = !p.api_key.trim().is_empty();
        let oauth_connected = oauth.as_ref().is_some_and(|o| o.connected);
        let auth_mode = if has_api_key {
            "api_key".to_owned()
        } else if oauth_connected {
            "oauth".to_owned()
        } else {
            "none".to_owned()
        };
        let builtin = crate::entitlement::is_official_gateway_provider_id(&p.id);
        Self {
            id: p.id,
            vendor: p.vendor,
            base_url: p.base_url,
            has_api_key,
            auth_mode,
            oauth,
            default_protocol: p.default_protocol,
            extra_headers,
            enabled: p.enabled,
            builtin,
        }
    }
}

impl From<ProviderConfig> for PublicProviderView {
    fn from(p: ProviderConfig) -> Self {
        Self::with_oauth(p, None)
    }
}

fn load_provider_view(
    store: &crate::llm::LlmStore,
    provider_id: &str,
) -> Option<PublicProviderView> {
    let provider = store
        .list_providers()
        .ok()?
        .into_iter()
        .find(|p| p.id == provider_id)?;
    let oauth = store
        .get_provider_oauth(provider_id)
        .ok()
        .flatten()
        .map(|r| r.public_summary());
    Some(PublicProviderView::with_oauth(provider, oauth))
}

pub async fn catalog(
    State(state): State<AppState>,
    Query(query): Query<RefreshQuery>,
) -> Json<Value> {
    let snapshot = state.llm.catalog_snapshot(query.refresh).await;
    Json(serde_json::to_value(snapshot).unwrap_or_else(|_| json!({})))
}

pub async fn list_providers(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let Some(store) = state.llm.api().store() else {
        return Ok(Json(json!({ "providers": [] })));
    };
    let oauth_by_id: HashMap<String, PublicOAuthSummary> = store
        .list_provider_oauth()
        .unwrap_or_default()
        .into_iter()
        .map(|r| {
            let summary = r.public_summary();
            (r.provider_id, summary)
        })
        .collect();
    let providers: Vec<PublicProviderView> = store
        .list_providers()?
        .into_iter()
        .map(|p| {
            let oauth = oauth_by_id.get(&p.id).cloned();
            PublicProviderView::with_oauth(p, oauth)
        })
        .collect();
    Ok(Json(json!({ "providers": providers })))
}

pub async fn upsert_provider(
    State(state): State<AppState>,
    Json(mut provider): Json<ProviderConfig>,
) -> Result<Json<Value>, ApiError> {
    provider.id = validate_entity_id(&provider.id, "provider id", 128)?;
    if crate::entitlement::is_official_gateway_provider_id(&provider.id) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "内置官方渠道由系统自动托管，不支持手动添加或修改配置；如需暂停使用请直接切换启停开关",
        ));
    }
    provider.vendor = provider.vendor.trim().to_owned();
    provider.api_key = provider.api_key.trim().to_owned();
    provider.base_url = validate_provider_base_url(&provider.base_url)?;
    validate_extra_headers(&mut provider.extra_headers)?;
    let store = state.llm.api().store().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "LLM persistent store is not configured",
        )
    })?;
    let existing_oauth = store.get_provider_oauth(&provider.id).ok().flatten();
    if let Ok(existing_list) = store.list_providers() {
        if let Some(existing) = existing_list.into_iter().find(|p| p.id == provider.id) {
            if base_urls_same_origin(&existing.base_url, &provider.base_url) {
                if provider.api_key.is_empty() {
                    provider.api_key = existing.api_key.clone();
                }
                let extra_empty = provider
                    .extra_headers
                    .as_object()
                    .is_none_or(|m| m.is_empty());
                if extra_empty {
                    provider.extra_headers = existing.extra_headers.clone();
                } else {
                    restore_redacted_headers(&mut provider.extra_headers, &existing.extra_headers);
                }
            } else {
                if provider.api_key.is_empty() && !existing.api_key.trim().is_empty() {
                    return Err(bad_request(
                        "cannot reuse the saved 'api_key' for a different base_url origin; provide it explicitly",
                    ));
                }
                if provider.api_key.is_empty() && existing_oauth.is_some() {
                    return Err(bad_request(
                        "cannot reuse OpenAI OAuth login for a different base_url origin; log out or provide an 'api_key' explicitly",
                    ));
                }
                if has_redacted_sensitive_header(&provider.extra_headers) {
                    return Err(bad_request(
                        "cannot reuse saved sensitive headers for a different base_url origin; provide them explicitly",
                    ));
                }
            }
        }
    }
    store.upsert_provider(&provider)?;
    if provider.enabled {
        state.llm.api().invalidate_upstream_scan();
    } else {
        state.llm.api().clear_provider_discovered_models(&provider.id);
    }
    let oauth_summary = existing_oauth.map(|r| r.public_summary());
    Ok(Json(
        json!({ "provider": PublicProviderView::with_oauth(provider, oauth_summary) }),
    ))
}

pub async fn set_provider_enabled(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<SetProviderEnabledBody>,
) -> Result<Json<Value>, ApiError> {
    let id = validate_entity_id(&id, "provider id", 128)?;
    let store = state.llm.api().store().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "LLM persistent store is not configured",
        )
    })?;
    let mut existing = store
        .list_providers()?
        .into_iter()
        .find(|p| p.id == id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, format!("provider '{id}' not found")))?;

    let is_builtin = crate::entitlement::is_official_gateway_provider_id(&existing.id);
    if is_builtin {
        if body.enabled && (existing.api_key.trim().is_empty() || existing.base_url.trim().is_empty())
        {
            return Err(bad_request(
                "当前未同步到可用的官方渠道凭证，请先登录 Astmora Hub 或刷新同步",
            ));
        }
        crate::entitlement::set_official_gateway_locally_disabled(&state.config, !body.enabled)
            .map_err(|err| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("保存官方渠道开关状态失败：{err}"),
                )
            })?;
    }

    existing.enabled = body.enabled;
    store.upsert_provider(&existing)?;

    for mut model in store.list_models().unwrap_or_default() {
        if model.provider_id == existing.id && model.enabled != body.enabled {
            model.enabled = body.enabled;
            let _ = store.upsert_model(&model);
        }
    }

    if body.enabled {
        state.llm.api().invalidate_upstream_scan();
        let _ = state.llm.api().spawn_background_upstream_scan();
    } else {
        state.llm.api().clear_provider_discovered_models(&existing.id);
        let cur_default = state.llm.api().default_model();
        if !cur_default.trim().is_empty() && state.llm.api().resolve(&cur_default).await.is_err() {
            let replacement = store
                .list_enabled_routes()
                .ok()
                .and_then(|routes| routes.into_iter().next().map(|r| r.model_id))
                .unwrap_or_default();
            state.llm.api().set_default_model(replacement);
        }
    }

    let oauth_summary = store
        .get_provider_oauth(&existing.id)
        .ok()
        .flatten()
        .map(|r| r.public_summary());
    Ok(Json(json!({
        "provider": PublicProviderView::with_oauth(existing, oauth_summary),
    })))
}

pub async fn delete_provider(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    if crate::entitlement::is_official_gateway_provider_id(&id) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "内置官方渠道不可删除；如需仅使用自定义渠道请将其停用",
        ));
    }
    let store = state.llm.api().store().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "LLM persistent store is not configured",
        )
    })?;
    let deleted = store.delete_provider(&id)?;
    if !deleted {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("provider '{id}' not found"),
        ));
    }
    state.llm.api().clear_provider_discovered_models(&id);
    Ok(Json(json!({ "deleted": id })))
}

// ---------------------------------------------------------------------------
// OpenAI "Sign in with ChatGPT" (Plan Usage) OAuth 2.0 + PKCE endpoints
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct StartOpenAiOAuthBody {
    #[serde(default)]
    pub provider_id: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub default_protocol: Option<Protocol>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct CompleteOpenAiOAuthBody {
    pub flow_id: String,
    pub callback_url: String,
}

pub async fn start_openai_oauth(
    State(state): State<AppState>,
    Json(body): Json<StartOpenAiOAuthBody>,
) -> Result<Json<Value>, ApiError> {
    let store = state.llm.api().store().cloned().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "LLM persistent store is not configured",
        )
    })?;
    let provider_id = if body.provider_id.trim().is_empty() {
        "openai".to_owned()
    } else {
        validate_entity_id(&body.provider_id, "provider_id", 128)?
    };
    if crate::entitlement::is_official_gateway_provider_id(&provider_id) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "内置官方渠道不支持绑定第三方 OAuth 登录",
        ));
    }
    let raw_base = if body.base_url.trim().is_empty() {
        OPENAI_API_RESOURCE.to_owned()
    } else {
        body.base_url
    };
    let base_url = validate_provider_base_url(&raw_base)?;
    let default_protocol = body.default_protocol.unwrap_or(Protocol::OpenAiResponses);
    let enabled = body.enabled.unwrap_or(true);

    let result = state
        .llm
        .api()
        .oauth()
        .start_flow(
            state.llm.api().http_client().clone(),
            store,
            StartOpenAiOAuthRequest {
                provider_id,
                base_url,
                default_protocol,
                enabled,
            },
        )
        .await?;
    Ok(Json(
        serde_json::to_value(result).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn openai_oauth_status(
    State(state): State<AppState>,
    Path(flow_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let flow_id = validate_entity_id(&flow_id, "flow_id", 128)?;
    let Some(snap) = state.llm.api().oauth().flow_status(&flow_id) else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("oauth flow '{flow_id}' not found"),
        ));
    };
    let provider = state
        .llm
        .api()
        .store()
        .and_then(|store| load_provider_view(store, &snap.provider_id));
    Ok(Json(json!({
        "flow_id": snap.flow_id,
        "provider_id": snap.provider_id,
        "status": snap.status,
        "error": snap.error,
        "oauth": snap.oauth,
        "provider": provider,
    })))
}

pub async fn complete_openai_oauth(
    State(state): State<AppState>,
    Json(body): Json<CompleteOpenAiOAuthBody>,
) -> Result<Json<Value>, ApiError> {
    let store = state.llm.api().store().cloned().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "LLM persistent store is not configured",
        )
    })?;
    let flow_id = validate_entity_id(&body.flow_id, "flow_id", 128)?;
    let snap = state
        .llm
        .api()
        .oauth()
        .complete_flow_from_callback_url(
            state.llm.api().http_client(),
            &store,
            &flow_id,
            &body.callback_url,
        )
        .await?;
    let provider = load_provider_view(&store, &snap.provider_id);
    if provider.as_ref().is_some_and(|p| p.enabled) {
        state.llm.api().invalidate_upstream_scan();
    }
    Ok(Json(json!({
        "flow_id": snap.flow_id,
        "provider_id": snap.provider_id,
        "status": snap.status,
        "error": snap.error,
        "oauth": snap.oauth,
        "provider": provider,
    })))
}

pub async fn cancel_openai_oauth(
    State(state): State<AppState>,
    Path(flow_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let flow_id = validate_entity_id(&flow_id, "flow_id", 128)?;
    let cancelled = state.llm.api().oauth().cancel_flow(&flow_id);
    Ok(Json(json!({ "flow_id": flow_id, "cancelled": cancelled })))
}

pub async fn logout_provider_oauth(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let id = validate_entity_id(&id, "provider id", 128)?;
    if crate::entitlement::is_official_gateway_provider_id(&id) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "内置官方渠道由 Astmora Hub 登录态托管",
        ));
    }
    let store = state.llm.api().store().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "LLM persistent store is not configured",
        )
    })?;
    let logged_out = state
        .llm
        .api()
        .oauth()
        .logout(state.llm.api().http_client(), store, &id)
        .await?;
    state.llm.api().clear_provider_discovered_models(&id);
    let provider = load_provider_view(store, &id);
    Ok(Json(json!({
        "provider_id": id,
        "logged_out": logged_out,
        "provider": provider,
    })))
}

pub async fn scan_providers(State(state): State<AppState>) -> Json<Value> {
    let discovered = state.llm.api().scan_upstream_models(true).await;
    let mut ids: Vec<String> = discovered.into_keys().collect();
    ids.sort();
    Json(json!({ "discovered_count": ids.len(), "model_ids": ids }))
}

pub async fn probe_provider(
    State(state): State<AppState>,
    Json(body): Json<ProviderProbeBody>,
) -> Result<Json<Value>, ApiError> {
    if body.base_url.trim().is_empty()
        && !crate::entitlement::is_official_gateway_provider_id(&body.id)
    {
        return Err(bad_request("provider 'base_url' is required"));
    }
    let (provider, matches_saved_enabled) = resolve_provider_draft(
        &state,
        body.id,
        body.vendor,
        body.base_url,
        body.api_key,
        body.default_protocol,
        body.extra_headers,
    )?;
    let report = state.llm.api().scan_provider_models(&provider).await;
    if report.ok && matches_saved_enabled {
        state
            .llm
            .api()
            .cache_provider_discovered_models(&provider, &report.model_ids);
    }
    Ok(Json(
        serde_json::to_value(report).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn test_provider(
    State(state): State<AppState>,
    Json(body): Json<ProviderTestBody>,
) -> Result<Json<Value>, ApiError> {
    if body.base_url.trim().is_empty()
        && !crate::entitlement::is_official_gateway_provider_id(&body.id)
    {
        return Err(bad_request("provider 'base_url' is required"));
    }
    let (provider, matches_saved_enabled) = resolve_provider_draft(
        &state,
        body.id,
        body.vendor,
        body.base_url,
        body.api_key,
        body.default_protocol,
        body.extra_headers,
    )?;
    let report = state
        .llm
        .api()
        .test_provider(&provider, body.model.as_deref())
        .await;
    if report.ok && matches_saved_enabled && !report.discovered_models.is_empty() {
        state
            .llm
            .api()
            .cache_provider_discovered_models(&provider, &report.discovered_models);
    }
    Ok(Json(
        serde_json::to_value(report).unwrap_or_else(|_| json!({})),
    ))
}

pub async fn list_models(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let dr_cfg = state.runtime.decision_router_config();
    let auto_routing = json!({
        "model_id": astmora_core::llm::AUTO_MODEL_ID,
        "enabled": true,
        "jev_enabled": dr_cfg.is_endpoint_configured(),
        "tiers": ["fast", "balanced", "strong"],
    });
    let Some(store) = state.llm.api().store() else {
        return Ok(Json(json!({
            "models": [],
            "auto_routing": auto_routing,
        })));
    };
    let models = store.list_models()?;
    Ok(Json(json!({
        "default_model": state.llm.api().default_model(),
        "models": models,
        "auto_routing": auto_routing,
    })))
}

pub async fn upsert_model(
    State(state): State<AppState>,
    Json(mut model): Json<ModelConfig>,
) -> Result<Json<Value>, ApiError> {
    model.id = validate_entity_id(&model.id, "model id", 160)?;
    model.provider_id = validate_entity_id(&model.provider_id, "model provider_id", 128)?;
    if crate::entitlement::is_official_gateway_provider_id(&model.provider_id) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "内置官方渠道的模型列表由系统自动同步，不支持手动添加模型路由",
        ));
    }
    let store = state.llm.api().store().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "LLM persistent store is not configured",
        )
    })?;
    store.upsert_model(&model)?;
    if model.enabled {
        let cur_default = state.llm.api().default_model();
        let cur_default_valid = !cur_default.trim().is_empty()
            && state.llm.api().resolve(&cur_default).await.is_ok();
        if !cur_default_valid && store.resolve_route(&model.id).ok().flatten().is_some() {
            state.llm.api().set_default_model(model.id.clone());
        }
    }
    Ok(Json(json!({ "model": model })))
}

pub async fn delete_model(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let store = state.llm.api().store().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "LLM persistent store is not configured",
        )
    })?;
    if store
        .list_models()?
        .into_iter()
        .any(|m| m.id == id && crate::entitlement::is_official_gateway_provider_id(&m.provider_id))
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "内置官方渠道的模型路由由系统托管，不可单独删除",
        ));
    }
    let deleted = store.delete_model(&id)?;
    if !deleted {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("model '{id}' not found"),
        ));
    }
    if state.llm.api().default_model().trim() == id.trim() {
        let replacement = store
            .list_enabled_routes()
            .ok()
            .and_then(|routes| routes.into_iter().next().map(|r| r.model_id))
            .unwrap_or_default();
        state.llm.api().set_default_model(replacement);
    }
    Ok(Json(json!({ "deleted": id })))
}

// ---------------------------------------------------------------------------
// Task #81: model capability groups — CRUD with member/acyclicity validation
// ---------------------------------------------------------------------------

const MAX_GROUP_MEMBERS: usize = 24;
const MAX_GROUP_TAGS: usize = 8;
const ALLOWED_CAPABILITY_TAGS: [&str; 4] = ["vision", "tools", "no_tools", "text_only"];
const ALLOWED_FALLBACK_POLICIES: [&str; 3] =
    ["same_group_only", "allow_cross_group", "fallback_group"];

/// Validate a group upsert body against the persisted model catalog and the
/// other groups: member IDs must resolve (DB model or env-default/discovered
/// route), `fallback_group` must point at another enabled group, and the
/// resulting fallback graph must stay acyclic.
async fn validate_model_group(
    store: &crate::llm::LlmStore,
    client: &crate::llm::ApiLlmClient,
    group: &mut ModelGroupConfig,
    editing_id: &str,
) -> Result<(), ApiError> {
    // Known model universe: DB-configured models + env-default/discovered IDs.
    let known: HashSet<String> = store
        .list_models()?
        .into_iter()
        .map(|m| m.id)
        .chain(client.catalog_models(false).await.into_iter().map(|m| m.id))
        .collect();
    for member in &group.members {
        if !known.contains(member) {
            return Err(bad_request(format!(
                "group member '{member}' 不存在：请先在模型路由中添加该模型（或确认已扫描/配置）"
            )));
        }
    }
    for tag in &group.capability_tags {
        if !ALLOWED_CAPABILITY_TAGS.contains(&tag.to_ascii_lowercase().as_str()) {
            return Err(bad_request(format!(
                "capability tag '{tag}' 不合法，允许值：vision / tools / no_tools / text_only"
            )));
        }
    }
    let policy = group.fallback_policy.as_str();
    if !ALLOWED_FALLBACK_POLICIES.contains(&policy) {
        return Err(bad_request(format!(
            "fallback_policy '{policy}' 不合法，允许值：same_group_only / allow_cross_group / fallback_group"
        )));
    }
    // Task #88: fallback_group is only meaningful under the FallbackGroup
    // policy. Stale values from other policies would bypass every check below
    // and land in the DB as dormant cycles / dangling references, so trim them
    // to empty here instead of rejecting the save (self-heal, not a dead end).
    if group.fallback_policy != crate::llm::FallbackPolicy::FallbackGroup {
        group.fallback_group = String::new();
    }
    if group.fallback_policy == crate::llm::FallbackPolicy::FallbackGroup {
        let target = group.fallback_group.trim();
        if target.is_empty() {
            return Err(bad_request(
                "fallback_group 不能为空：显式 fallback_group 策略必须指定兜底分组",
            ));
        }
        if target == group.id {
            return Err(bad_request("fallback_group 不能指向分组自身"));
        }
        let others: Vec<ModelGroupConfig> = store
            .list_model_groups()?
            .into_iter()
            .filter(|g| g.id != editing_id)
            .collect();
        if !others.iter().any(|g| g.id == target) {
            return Err(bad_request(format!(
                "fallback_group '{target}' 不存在：请先创建该分组"
            )));
        }
        // Acyclicity: walk the fallback_group chain from this group.
        let mut seen: HashSet<String> = HashSet::new();
        seen.insert(group.id.clone());
        let mut cursor = target.to_owned();
        let all = {
            let mut v = others.clone();
            v.push(group.clone());
            v
        };
        loop {
            if !seen.insert(cursor.clone()) {
                return Err(bad_request(
                    "fallback_group 配置成环：分组兜底链不能回到已访问的分组",
                ));
            }
            let Some(next) = all
                .iter()
                .find(|g| g.id == cursor && g.fallback_policy == crate::llm::FallbackPolicy::FallbackGroup)
            else {
                break;
            };
            let next_target = next.fallback_group.trim().to_owned();
            if next_target.is_empty() {
                break;
            }
            cursor = next_target;
        }
    }
    Ok(())
}

pub async fn list_model_groups(
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let Some(store) = state.llm.api().store() else {
        return Ok(Json(json!({ "groups": [] })));
    };
    let groups = store.list_model_groups()?;
    Ok(Json(json!({ "groups": groups })))
}

pub async fn upsert_model_group(
    State(state): State<AppState>,
    Json(mut group): Json<ModelGroupConfig>,
) -> Result<Json<Value>, ApiError> {
    group.id = validate_entity_id(&group.id, "group id", 128)?;
    group.name = group.name.trim().to_owned();
    group.description = group.description.trim().to_owned();
    group.members = group
        .members
        .iter()
        .map(|m| m.trim().to_owned())
        .filter(|m| !m.is_empty())
        .collect();
    // Deduplicate while preserving priority order.
    let mut dedup: Vec<String> = Vec::with_capacity(group.members.len());
    for m in group.members {
        if !dedup.contains(&m) {
            dedup.push(m);
        }
    }
    group.members = dedup;
    group.capability_tags = group
        .capability_tags
        .iter()
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    group.fallback_group = group.fallback_group.trim().to_owned();
    if group.members.len() > MAX_GROUP_MEMBERS {
        return Err(bad_request(format!(
            "分组成员数不能超过 {MAX_GROUP_MEMBERS}"
        )));
    }
    if group.members.is_empty() {
        return Err(bad_request("分组至少需要 1 个成员模型"));
    }
    if group.capability_tags.len() > MAX_GROUP_TAGS {
        return Err(bad_request(format!(
            "capability tag 数量不能超过 {MAX_GROUP_TAGS}"
        )));
    }
    let store = state.llm.api().store().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "LLM persistent store is not configured",
        )
    })?;
    let editing_id = group.id.clone();
    validate_model_group(store, state.llm.api(), &mut group, &editing_id).await?;
    store.upsert_model_group(&group)?;
    Ok(Json(json!({ "group": group })))
}

pub async fn delete_model_group(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let store = state.llm.api().store().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "LLM persistent store is not configured",
        )
    })?;
    // Refuse deleting a group still referenced as another group's fallback.
    let referenced: Vec<String> = store
        .list_model_groups()?
        .into_iter()
        .filter(|g| {
            // Task #88: reference protection must not depend on the policy —
            // a stale (non-FallbackGroup) fallback_group is still a persisted
            // reference and must block deletion the same way.
            g.fallback_group.trim() == id.trim() && g.id != id.trim()
        })
        .map(|g| g.id)
        .collect();
    if !referenced.is_empty() {
        return Err(bad_request(format!(
            "分组 '{id}' 仍被 {} 引用为兜底分组，请先修改引用它的分组（{}）",
            referenced.len(),
            referenced.join(", ")
        )));
    }
    let deleted = store.delete_model_group(&id)?;
    if !deleted {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("group '{id}' not found"),
        ));
    }
    Ok(Json(json!({ "deleted": id })))
}

pub async fn list_acp_agents(
    State(state): State<AppState>,
    Extension(mesh): Extension<MeshManager>,
    Query(query): Query<AcpListQuery>,
) -> Json<Value> {
    let device_id = query
        .device_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(node_id) = device_id.and_then(parse_mesh_node_id) {
        let agents = match mesh.fetch_remote_acp_agents(node_id, query.refresh).await {
            Ok(list) => list,
            Err(_) => mesh.cached_acp_agents(node_id),
        };
        return Json(json!({
            "device_id": device_id,
            "agents": agents,
        }));
    }
    if device_id.is_none() {
        state.llm.acp().refresh_catalog();
    }
    let agents = state.runtime.list_acp_agents_for_device(device_id);
    Json(json!({
        "device_id": device_id,
        "agents": agents,
    }))
}

pub async fn probe_acp_agent(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<RefreshQuery>,
) -> Result<Json<Value>, ApiError> {
    let device_id = query
        .device_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if device_id.is_none() && query.refresh {
        state.llm.acp().clear_probe_cooldown();
    }
    match state
        .runtime
        .probe_acp_agent_for_device(device_id, &id)
        .await
    {
        Some(info) => Ok(Json(
            serde_json::to_value(info).unwrap_or_else(|_| json!({})),
        )),
        None => Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("acp agent '{id}' not found"),
        )),
    }
}

pub async fn list_calls(
    State(state): State<AppState>,
    Query(query): Query<CallsQuery>,
) -> Result<Json<Value>, ApiError> {
    let Some(store) = state.llm.api().store() else {
        return Ok(Json(json!({ "calls": [] })));
    };
    let rows = store.list_recent_calls(
        query.agent_id.as_deref(),
        query.window_id.as_deref(),
        query.limit.clamp(1, MAX_CALLS_LIMIT),
    )?;
    Ok(Json(json!({ "calls": rows })))
}

#[derive(Debug, Deserialize)]
pub struct CompleteBody {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub system: Option<String>,
    pub prompt: String,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
}

pub async fn complete(
    State(state): State<AppState>,
    Json(body): Json<CompleteBody>,
) -> Result<Json<Value>, ApiError> {
    if body.prompt.trim().is_empty() {
        return Err(bad_request("'prompt' cannot be empty"));
    }
    if body.prompt.len() > MAX_COMPLETE_PROMPT_BYTES {
        return Err(bad_request(format!(
            "'prompt' cannot exceed {MAX_COMPLETE_PROMPT_BYTES} bytes"
        )));
    }
    if let Some(sys) = body.system.as_deref() {
        if sys.len() > MAX_COMPLETE_SYSTEM_BYTES {
            return Err(bad_request(format!(
                "'system' cannot exceed {MAX_COMPLETE_SYSTEM_BYTES} bytes"
            )));
        }
    }
    if let Some(t) = body.temperature {
        if !(t.is_finite() && (0.0..=2.0).contains(&t)) {
            return Err(bad_request("'temperature' must be between 0.0 and 2.0"));
        }
    }
    if let Some(n) = body.max_tokens {
        if !(1..=MAX_COMPLETE_TOKENS).contains(&n) {
            return Err(bad_request(format!(
                "'max_tokens' must be between 1 and {MAX_COMPLETE_TOKENS}"
            )));
        }
    }
    if let Some(effort) = body
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if effort.len() > MAX_REASONING_EFFORT_LEN
            || effort.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(bad_request(
                "'reasoning_effort' must be at most 32 characters without whitespace or control characters",
            ));
        }
    }
    let mut messages = Vec::new();
    if let Some(sys) = body
        .system
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        messages.push(LlmMessage::system(sys));
    }
    messages.push(LlmMessage::user(body.prompt));

    let req = CompletionRequest {
        model: body.model,
        messages,
        tools: Vec::new(),
        tool_choice: None,
        max_output_tokens: body.max_tokens,
        temperature: body.temperature,
        reasoning_effort: body.reasoning_effort,
        agent_id: Some("llm-smoke".to_owned()),
        window_id: Some("http-complete".to_owned()),
    };

    let (_cancel_tx, mut cancel_rx) = watch::channel(false);
    let resp = state
        .llm
        .api()
        .complete(req, None, Some(&mut cancel_rx))
        .await?;
    Ok(Json(json!({
        "id": resp.id,
        "model": resp.model,
        "provider_id": resp.provider_id,
        "content": resp.content,
        "thinking": resp.thinking,
        "tool_calls": resp.tool_calls,
        "usage": resp.usage,
    })))
}

#[derive(Debug, Deserialize)]
pub struct AcpTurnBody {
    pub prompt: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default = "default_read_only")]
    pub read_only: bool,
}

fn default_read_only() -> bool {
    true
}

pub async fn acp_turn(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<AcpTurnBody>,
) -> Result<Json<Value>, ApiError> {
    let id = validate_entity_id(&id, "acp agent id", 128)?;
    if body.prompt.trim().is_empty() {
        return Err(bad_request("'prompt' cannot be empty"));
    }
    if body.prompt.len() > MAX_COMPLETE_PROMPT_BYTES {
        return Err(bad_request(format!(
            "'prompt' cannot exceed {MAX_COMPLETE_PROMPT_BYTES} bytes"
        )));
    }
    let cwd = match body.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            if raw.chars().any(|c| c.is_control()) {
                return Err(bad_request(
                    "'cwd' must not contain NUL or control characters",
                ));
            }
            let path = PathBuf::from(raw);
            if !FsPath::new(&path).is_dir() {
                return Err(bad_request("'cwd' must be an existing directory"));
            }
            path
        }
        None => state.workspace_root.clone(),
    };
    let (_cancel_tx, mut cancel_rx) = watch::channel(false);
    let outcome = state
        .llm
        .acp()
        .run_turn(
            AcpTurnRequest {
                agent_id: "llm-smoke".to_owned(),
                window_id: format!("http-acp-{id}"),
                acp_agent: id,
                cwd,
                prompt: body.prompt,
                bootstrap_prompt: None,
                images: Vec::new(),
                existing_session_id: body.session_id,
                read_only: body.read_only,
                workspace_read_only: false,
                remote_hands_only: false,
                acp_mode: body.mode,
                acp_model: body.model,
                mcp_servers: Vec::new(),
                extra_writable_roots: if body.read_only {
                    Vec::new()
                } else {
                    state.runtime.security_policy().extra_writable_roots
                },
            },
            None,
            Some(&mut cancel_rx),
        )
        .await
        .map_err(|e| ApiError::new(StatusCode::BAD_GATEWAY, e.to_string()))?;

    Ok(Json(json!({
        "session_id": outcome.session_id,
        "content": outcome.content,
        "thinking": outcome.thinking,
        "stop_reason": outcome.stop_reason,
        "reused_session": outcome.reused_session,
        "usage": outcome.usage,
        "current_mode": outcome.current_mode,
        "current_model": outcome.current_model,
    })))
}

#[cfg(test)]
mod tests {
    use std::{
        net::SocketAddr,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc, Mutex,
        },
    };

    use async_trait::async_trait;
    use tempfile::tempdir;
    use tokio::sync::watch;

    use crate::{
        bus::AttentionBus,
        capability::CapabilityRegistry,
        config::ConfigStore,
        devices::DeviceHub,
        domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
        llm::{
            AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink, LlmClient,
            LlmError, LlmHub, LlmStore,
        },
        memory::MemoryStore,
        runtime::{CompactPolicy, Runtime},
    };

    use super::*;
    use crate::llm::FallbackPolicy;

    trait ResultExt<T> {
        fn unwrap_ok(self) -> T;
    }

    impl<T> ResultExt<T> for Result<T, ApiError> {
        fn unwrap_ok(self) -> T {
            match self {
                Ok(value) => value,
                Err(e) => panic!("unexpected error {}: {}", e.status, e.message),
            }
        }
    }

    struct EchoLlm;

    #[async_trait]
    impl LlmClient for EchoLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            Ok(CompletionResponse {
                id: "echo".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    fn test_state(dir: &tempfile::TempDir) -> AppState {
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps =
            CapabilityRegistry::discover(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".."));
        let llm = LlmHub::new(
            Arc::new(ApiLlmClient::new(Some(LlmStore::open_in_memory().unwrap()), "mock").unwrap()),
            AcpRuntime::default(),
        );
        let runtime = Runtime::with_custom_client(
            Arc::new(EchoLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        );
        AppState {
            llm,
            runtime,
            workspace_root: dir.path().to_path_buf(),
            bus: AttentionBus::in_memory().unwrap(),
            devices: DeviceHub::in_memory().unwrap(),
            shared_db: std::sync::Arc::new(std::sync::Mutex::new(rusqlite::Connection::open_in_memory().unwrap())),
            config: ConfigStore::in_memory().unwrap(),
        }
    }

    async fn spawn_mock_upstream(
        hits: Arc<AtomicUsize>,
        auths: Arc<Mutex<Vec<String>>>,
    ) -> SocketAddr {
        let models_hits = hits.clone();
        let models_auths = auths.clone();
        let chat_hits = hits.clone();
        let chat_auths = auths.clone();
        let app = axum::Router::new()
            .route(
                "/v1/models",
                axum::routing::get(move |headers: axum::http::HeaderMap| {
                    let hits = models_hits.clone();
                    let auths = models_auths.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        auths.lock().unwrap().push(
                            headers
                                .get("authorization")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or_default()
                                .to_owned(),
                        );
                        (
                            StatusCode::OK,
                            Json(json!({ "data": [{ "id": "local-test-model" }] })),
                        )
                    }
                }),
            )
            .route(
                "/v1/chat/completions",
                axum::routing::post(move |headers: axum::http::HeaderMap| {
                    let hits = chat_hits.clone();
                    let auths = chat_auths.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        auths.lock().unwrap().push(
                            headers
                                .get("authorization")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or_default()
                                .to_owned(),
                        );
                        axum::response::Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(axum::body::Body::from(
                                "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"OK\"}}]}\n\ndata: [DONE]\n\n",
                            ))
                            .unwrap()
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        addr
    }

    fn provider(id: &str, base_url: &str, api_key: &str, extra_headers: Value) -> ProviderConfig {
        ProviderConfig {
            id: id.to_owned(),
            vendor: "openai".to_owned(),
            base_url: base_url.to_owned(),
            api_key: api_key.to_owned(),
            default_protocol: Protocol::OpenAiChat,
            extra_headers,
            enabled: true,
        }
    }

    #[test]
    fn validate_provider_base_url_rejects_dangerous_and_allows_loopback_lan() {
        for bad in [
            "",
            "   ",
            "http://user:pass@api.openai.com/v1",
            "http://api.openai.com/v1?x=1",
            "http://api.openai.com/v1#frag",
            "http://api.openai.com/v1\nX-Injected: 1",
            "http://api.openai.com/ v1",
            "ftp://api.openai.com/v1",
            "http://169.254.169.254/latest/meta-data",
            "http://[::ffff:169.254.169.254]/latest",
            "http://0.0.0.0:8000/v1",
            "http://[fe80::1]/v1",
            "http://metadata.google.internal/computeMetadata/v1/",
            "http://Metadata.Google.Internal./computeMetadata/v1/",
        ] {
            assert!(
                validate_provider_base_url(bad).is_err(),
                "must reject base_url: {bad:?}"
            );
        }
        assert_eq!(
            validate_provider_base_url("http://127.0.0.1:11434/v1").unwrap_ok(),
            "http://127.0.0.1:11434/v1"
        );
        assert_eq!(
            validate_provider_base_url("http://10.0.0.6:8317/v1").unwrap_ok(),
            "http://10.0.0.6:8317/v1"
        );
        assert_eq!(
            validate_provider_base_url("https://api.openai.com/v1/").unwrap_ok(),
            "https://api.openai.com/v1"
        );
        assert!(validate_provider_base_url("http://localhost:11434/v1").is_ok());
        assert!(validate_provider_base_url("http://[::1]:11434/v1").is_ok());
    }

    #[test]
    fn validate_extra_headers_rejects_invalid_and_normalizes_null() {
        let mut null = Value::Null;
        validate_extra_headers(&mut null).unwrap_ok();
        assert_eq!(null, json!({}));

        let mut not_object = json!(["a"]);
        assert!(validate_extra_headers(&mut not_object).is_err());

        let mut too_many = serde_json::Map::new();
        for i in 0..=MAX_EXTRA_HEADERS {
            too_many.insert(format!("X-H{i}"), json!("v"));
        }
        let mut too_many = Value::Object(too_many);
        assert!(validate_extra_headers(&mut too_many).is_err());

        let mut bad_name = json!({ "Bad Header": "v" });
        assert!(validate_extra_headers(&mut bad_name).is_err());

        let mut crlf = json!({ "X-Auth-Token": "v\r\nX-Injected: 1" });
        assert!(validate_extra_headers(&mut crlf).is_err());

        for protected in ["Host", "Content-Length", "Transfer-Encoding"] {
            let mut val = json!({ protected: "v" });
            assert!(
                validate_extra_headers(&mut val).is_err(),
                "must reject protected header {protected}"
            );
        }

        let mut non_string = json!({ "X-Title": 42 });
        assert!(validate_extra_headers(&mut non_string).is_err());

        let mut ok = json!({ "X-Title": "astmora", "Authorization": "Bearer sk-1" });
        validate_extra_headers(&mut ok).unwrap_ok();
    }

    #[test]
    fn public_provider_view_redacts_sensitive_headers() {
        let view = PublicProviderView::from(provider(
            "p1",
            "http://127.0.0.1:11434/v1",
            "sk-1",
            json!({
                "Authorization": "Bearer sk-1",
                "X-API-Key": "sk-2",
                "X-Auth-Token": "tok",
                "Cookie": "a=b",
                "X-Title": "astmora",
                "HTTP-Referer": "https://example.com",
            }),
        ));
        let headers = view.extra_headers.as_object().unwrap();
        assert_eq!(headers["Authorization"], json!("***"));
        assert_eq!(headers["X-API-Key"], json!("***"));
        assert_eq!(headers["X-Auth-Token"], json!("***"));
        assert_eq!(headers["Cookie"], json!("***"));
        assert_eq!(headers["X-Title"], json!("astmora"));
        assert_eq!(headers["HTTP-Referer"], json!("https://example.com"));
        assert!(view.has_api_key);
    }

    #[tokio::test]
    async fn upsert_provider_blocks_cross_origin_key_reuse_and_keeps_saved_row() {
        let dir = tempdir().unwrap();
        let state = test_state(&dir);

        let _ = upsert_provider(
            State(state.clone()),
            Json(provider(
                "victim",
                "https://api.openai.com/v1",
                "sk-secret",
                json!({ "Authorization": "Bearer sk-secret" }),
            )),
        )
        .await
        .unwrap_ok();

        let err = upsert_provider(
            State(state.clone()),
            Json(provider(
                "victim",
                "http://127.0.0.1:9/v1",
                "",
                json!({ "Authorization": "***" }),
            )),
        )
        .await
        .err()
        .expect("cross-origin reuse must be rejected");
        assert_eq!(err.status, StatusCode::BAD_REQUEST);

        let saved = state
            .llm
            .api()
            .store()
            .unwrap()
            .list_providers()
            .unwrap()
            .into_iter()
            .find(|p| p.id == "victim")
            .unwrap();
        assert_eq!(saved.base_url, "https://api.openai.com/v1");
        assert_eq!(saved.api_key, "sk-secret");
        assert_eq!(
            saved.extra_headers["Authorization"],
            json!("Bearer sk-secret")
        );
    }

    #[tokio::test]
    async fn upsert_provider_same_origin_preserves_key_and_redacted_headers() {
        let dir = tempdir().unwrap();
        let state = test_state(&dir);

        let _ = upsert_provider(
            State(state.clone()),
            Json(provider(
                "same",
                "https://api.openai.com/v1/",
                "sk-keep",
                json!({ "Authorization": "Bearer sk-keep", "X-Title": "astmora" }),
            )),
        )
        .await
        .unwrap_ok();

        let resp = upsert_provider(
            State(state.clone()),
            Json(provider(
                "same",
                "https://api.openai.com/v1",
                "",
                json!({ "Authorization": "***", "X-Title": "astmora-2" }),
            )),
        )
        .await
        .unwrap_ok();
        assert_eq!(resp.0["provider"]["has_api_key"], json!(true));

        let saved = state
            .llm
            .api()
            .store()
            .unwrap()
            .list_providers()
            .unwrap()
            .into_iter()
            .find(|p| p.id == "same")
            .unwrap();
        assert_eq!(saved.api_key, "sk-keep");
        assert_eq!(
            saved.extra_headers["Authorization"],
            json!("Bearer sk-keep")
        );
        assert_eq!(saved.extra_headers["X-Title"], json!("astmora-2"));
    }

    #[tokio::test]
    async fn probe_and_test_block_cross_origin_and_leak_zero_requests() {
        let dir = tempdir().unwrap();
        let state = test_state(&dir);

        let honest_hits = Arc::new(AtomicUsize::new(0));
        let honest_auths = Arc::new(Mutex::new(Vec::new()));
        let honest = spawn_mock_upstream(honest_hits.clone(), honest_auths.clone()).await;

        let attacker_hits = Arc::new(AtomicUsize::new(0));
        let attacker_auths = Arc::new(Mutex::new(Vec::new()));
        let attacker = spawn_mock_upstream(attacker_hits.clone(), attacker_auths.clone()).await;

        let _ = upsert_provider(
            State(state.clone()),
            Json(provider(
                "saved",
                &format!("http://{honest}/v1"),
                "sk-saved",
                json!({}),
            )),
        )
        .await
        .unwrap_ok();

        let probe_err = probe_provider(
            State(state.clone()),
            Json(ProviderProbeBody {
                id: "saved".to_owned(),
                vendor: "openai".to_owned(),
                base_url: format!("http://{attacker}/v1"),
                api_key: String::new(),
                default_protocol: Protocol::OpenAiChat,
                extra_headers: json!({}),
            }),
        )
        .await
        .err()
        .expect("cross-origin probe must be rejected");
        assert_eq!(probe_err.status, StatusCode::BAD_REQUEST);

        let test_err = test_provider(
            State(state.clone()),
            Json(ProviderTestBody {
                id: "saved".to_owned(),
                vendor: "openai".to_owned(),
                base_url: format!("http://{attacker}/v1"),
                api_key: String::new(),
                default_protocol: Protocol::OpenAiChat,
                extra_headers: json!({}),
                model: None,
            }),
        )
        .await
        .err()
        .expect("cross-origin test must be rejected");
        assert_eq!(test_err.status, StatusCode::BAD_REQUEST);

        assert_eq!(attacker_hits.load(Ordering::SeqCst), 0);
        assert!(attacker_auths.lock().unwrap().is_empty());
        assert_eq!(honest_hits.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn probe_same_origin_sends_saved_api_key() {
        let dir = tempdir().unwrap();
        let state = test_state(&dir);

        let hits = Arc::new(AtomicUsize::new(0));
        let auths = Arc::new(Mutex::new(Vec::new()));
        let addr = spawn_mock_upstream(hits.clone(), auths.clone()).await;

        let _ = upsert_provider(
            State(state.clone()),
            Json(provider(
                "local",
                &format!("http://{addr}/v1"),
                "sk-saved-for-probe",
                json!({}),
            )),
        )
        .await
        .unwrap_ok();

        let resp = probe_provider(
            State(state.clone()),
            Json(ProviderProbeBody {
                id: "local".to_owned(),
                vendor: "openai".to_owned(),
                base_url: format!("http://{addr}/v1"),
                api_key: String::new(),
                default_protocol: Protocol::OpenAiChat,
                extra_headers: json!({}),
            }),
        )
        .await
        .unwrap_ok();
        assert_eq!(resp.0["ok"], json!(true));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            auths.lock().unwrap()[0],
            "Bearer sk-saved-for-probe".to_owned()
        );
    }

    #[tokio::test]
    async fn complete_rejects_out_of_range_parameters() {
        let dir = tempdir().unwrap();
        let state = test_state(&dir);

        let body =
            |prompt: String, temperature: Option<f32>, max_tokens: Option<u32>| CompleteBody {
                model: "mock".to_owned(),
                system: None,
                prompt,
                max_tokens,
                temperature,
                reasoning_effort: None,
            };

        for bad in [f32::NAN, -0.1, 2.1] {
            let err = complete(
                State(state.clone()),
                Json(body("hi".to_owned(), Some(bad), None)),
            )
            .await
            .err()
            .expect("temperature must be validated");
            assert_eq!(err.status, StatusCode::BAD_REQUEST);
        }
        for bad in [0u32, 200_000u32] {
            let err = complete(
                State(state.clone()),
                Json(body("hi".to_owned(), None, Some(bad))),
            )
            .await
            .err()
            .expect("max_tokens must be validated");
            assert_eq!(err.status, StatusCode::BAD_REQUEST);
        }
        let long_prompt = "a".repeat(MAX_COMPLETE_PROMPT_BYTES + 1);
        let err = complete(State(state.clone()), Json(body(long_prompt, None, None)))
            .await
            .err()
            .expect("prompt size must be bounded");
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn acp_turn_rejects_bad_cwd_and_id() {
        let dir = tempdir().unwrap();
        let state = test_state(&dir);

        let turn_body = |cwd: Option<String>| AcpTurnBody {
            prompt: "hi".to_owned(),
            cwd,
            session_id: None,
            mode: None,
            model: None,
            read_only: true,
        };

        let err = acp_turn(
            State(state.clone()),
            Path("agent-1".to_owned()),
            Json(turn_body(Some("/tmp/bad\0dir".to_owned()))),
        )
        .await
        .err()
        .expect("NUL cwd must be rejected");
        assert_eq!(err.status, StatusCode::BAD_REQUEST);

        let err = acp_turn(
            State(state.clone()),
            Path("agent-1".to_owned()),
            Json(turn_body(Some(
                "/tmp/astmora-issue-28-missing-dir".to_owned(),
            ))),
        )
        .await
        .err()
        .expect("missing cwd must be rejected");
        assert_eq!(err.status, StatusCode::BAD_REQUEST);

        let err = acp_turn(
            State(state.clone()),
            Path("bad agent".to_owned()),
            Json(turn_body(None)),
        )
        .await
        .err()
        .expect("invalid agent id must be rejected");
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn upsert_model_rejects_whitespace_ids_and_trims() {
        let dir = tempdir().unwrap();
        let state = test_state(&dir);

        state
            .llm
            .api()
            .store()
            .unwrap()
            .upsert_provider(&provider(
                "p1",
                "http://127.0.0.1:11434/v1",
                "sk-1",
                json!({}),
            ))
            .unwrap();

        let model = |id: &str, provider_id: &str| ModelConfig {
            id: id.to_owned(),
            provider_id: provider_id.to_owned(),
            upstream_model: "gpt-x".to_owned(),
            protocol: Protocol::OpenAiChat,
            endpoint_path: None,
            context_tokens: 8192,
            enabled: true,
        };

        for (id, provider_id) in [("bad id", "p1"), ("m1", "bad\tprovider"), ("m1", "")] {
            let err = upsert_model(State(state.clone()), Json(model(id, provider_id)))
                .await
                .err()
                .expect("invalid model identifiers must be rejected");
            assert_eq!(err.status, StatusCode::BAD_REQUEST);
        }

        let resp = upsert_model(State(state.clone()), Json(model("  m1  ", "  p1  ")))
            .await
            .unwrap_ok();
        assert_eq!(resp.0["model"]["id"], json!("m1"));
        assert_eq!(resp.0["model"]["provider_id"], json!("p1"));
    }

    /// Seed a provider + model so group members resolve in the known-model
    /// universe (validate_model_group checks DB models + discovered routes).
    async fn seed_member_model(state: &AppState) {
        let _ = upsert_provider(
            State(state.clone()),
            Json(provider(
                "p1",
                "http://127.0.0.1:11434/v1",
                "sk-1",
                json!({}),
            )),
        )
        .await
        .unwrap_ok();
        let model = ModelConfig {
            id: "local-test-model".to_owned(),
            provider_id: "p1".to_owned(),
            upstream_model: "gpt-x".to_owned(),
            protocol: Protocol::OpenAiChat,
            endpoint_path: None,
            context_tokens: 8192,
            enabled: true,
        };
        let _ = upsert_model(State(state.clone()), Json(model)).await.unwrap_ok();
    }

    fn group(
        id: &str,
        policy: FallbackPolicy,
        fallback_group: &str,
    ) -> ModelGroupConfig {
        ModelGroupConfig {
            id: id.to_owned(),
            name: id.to_owned(),
            description: String::new(),
            members: vec!["local-test-model".to_owned()],
            capability_tags: vec![],
            fallback_policy: policy,
            fallback_group: fallback_group.to_owned(),
            enabled: true,
        }
    }

    /// Task #88 regression: a stale `fallback_group` under a non-FallbackGroup
    /// policy must be sanitized (emptied) on save — probes A/B/C from the card
    /// (dangling / two-node cycle / self-reference) can no longer land in the DB.
    #[tokio::test]
    async fn upsert_model_group_sanitizes_stale_fallback_group_for_non_fallback_policy() {
        let dir = tempdir().unwrap();
        let state = test_state(&dir);
        seed_member_model(&state).await;

        // Probe A: dangling target under default policy (card case: no
        // fallback_policy + fallback_group=nonexistent group) -> 200, and the
        // persisted row must carry an empty fallback_group.
        let resp = upsert_model_group(
            State(state.clone()),
            Json(group("e2e-pxo-a", FallbackPolicy::SameGroupOnly, "coding-strong")),
        )
        .await
        .unwrap_ok();
        assert_eq!(resp.0["group"]["fallback_group"], json!(""));
        let saved = state
            .llm
            .api()
            .store()
            .unwrap()
            .list_model_groups()
            .unwrap()
            .into_iter()
            .find(|g| g.id == "e2e-pxo-a")
            .unwrap();
        assert_eq!(saved.fallback_group, "");
        assert_eq!(saved.fallback_policy, FallbackPolicy::SameGroupOnly);

        // Probe C: self-reference under default policy must also be sanitized.
        let _ = upsert_model_group(
            State(state.clone()),
            Json(group("e2e-pxo-c", FallbackPolicy::SameGroupOnly, "e2e-pxo-c")),
        )
        .await
        .unwrap_ok();
        let saved_c = state
            .llm
            .api()
            .store()
            .unwrap()
            .list_model_groups()
            .unwrap()
            .into_iter()
            .find(|g| g.id == "e2e-pxo-c")
            .unwrap();
        assert_eq!(saved_c.fallback_group, "");

        // Control 1: the correct posture (policy=FallbackGroup) with an empty
        // target must stay rejected.
        upsert_model_group(
            State(state.clone()),
            Json(group("coding-strong", FallbackPolicy::FallbackGroup, "")),
        )
        .await
        .err()
        .expect("FallbackGroup policy with empty target must stay rejected");

        // Control 2: dangling target under the FallbackGroup policy must stay
        // rejected (the pre-#88 validation keeps working).
        let err = upsert_model_group(
            State(state.clone()),
            Json(group("e2e-pxo-b", FallbackPolicy::FallbackGroup, "nonexistent-group")),
        )
        .await
        .err()
        .expect("dangling fallback target must stay rejected under FallbackGroup policy");
        assert_eq!(err.status, StatusCode::BAD_REQUEST);

        // Control 3: a real two-node cycle must stay rejected. First create a
        // valid chain e2e-pxo-a -> coding-strong, then point coding-strong
        // back at e2e-pxo-a.
        let _ = upsert_model_group(
            State(state.clone()),
            Json(group("coding-strong", FallbackPolicy::FallbackGroup, "e2e-pxo-a")),
        )
        .await
        .unwrap_ok();
        let err = upsert_model_group(
            State(state.clone()),
            Json(group("e2e-pxo-a", FallbackPolicy::FallbackGroup, "coding-strong")),
        )
        .await
        .err()
        .expect("real cycle must stay rejected");
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
    }

    /// Task #88 regression: cycles must stay impossible even when smuggled in
    /// via a stale (lazy) fallback_group field.
    #[tokio::test]
    async fn upsert_model_group_rejects_cycle_smuggled_via_stale_fallback_group() {
        let dir = tempdir().unwrap();
        let state = test_state(&dir);
        seed_member_model(&state).await;

        // Probe B (card case): try to smuggle a two-node cycle by pointing a
        // default-policy group at a live group with a stale fallback field —
        // the stale field must be sanitized, so the persisted row cannot
        // participate in any cycle.
        let _ = upsert_model_group(
            State(state.clone()),
            Json(group("e2e-pxo-b", FallbackPolicy::SameGroupOnly, "e2e-pxo-a")),
        )
        .await
        .unwrap_ok();
        // coding-strong -> e2e-pxo-b is a valid one-hop chain.
        let _ = upsert_model_group(
            State(state.clone()),
            Json(group("coding-strong", FallbackPolicy::FallbackGroup, "e2e-pxo-b")),
        )
        .await
        .unwrap_ok();
        let groups = state.llm.api().store().unwrap().list_model_groups().unwrap();
        let b = groups.iter().find(|g| g.id == "e2e-pxo-b").unwrap();
        assert_eq!(b.fallback_group, "");

        // Flipping e2e-pxo-b to the FallbackGroup policy while pointing back
        // at coding-strong would close the ring (B -> strong -> B) and must
        // stay rejected.
        let err = upsert_model_group(
            State(state.clone()),
            Json(group("e2e-pxo-b", FallbackPolicy::FallbackGroup, "coding-strong")),
        )
        .await
        .err()
        .expect("real cycle must stay rejected");
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
    }

    /// Task #88 regression: delete reference protection must fire regardless
    /// of the referencing group's policy (stale references block deletion too).
    #[tokio::test]
    async fn delete_model_group_blocks_stale_references_across_policies() {
        let dir = tempdir().unwrap();
        let state = test_state(&dir);
        seed_member_model(&state).await;

        // Create the "victim" group first (deletion needs an existing row).
        let _ = upsert_model_group(
            State(state.clone()),
            Json(group("victim", FallbackPolicy::SameGroupOnly, "")),
        )
        .await
        .unwrap_ok();
        // Simulate a legacy row (pre-#88 DB) whose stale fallback_group points
        // at "victim" — written via the store directly, bypassing the API
        // sanitizer, exactly like data persisted before this fix.
        let store = state.llm.api().store().unwrap();
        let legacy = group("legacy-holder", FallbackPolicy::SameGroupOnly, "victim");
        store.upsert_model_group(&legacy).unwrap();

        let err = delete_model_group(State(state.clone()), Path("victim".to_owned()))
            .await
            .err()
            .expect("legacy stale reference must block deletion");
        assert_eq!(err.status, StatusCode::BAD_REQUEST);

        // Once the stale reference is cleared (holder updated through the API
        // sanitizes it; legacy-holder cleaned manually), deletion succeeds.
        let mut cleaned = group("legacy-holder", FallbackPolicy::SameGroupOnly, "");
        store.upsert_model_group(&cleaned).unwrap();
        cleaned.fallback_group = String::new();
        let _ = delete_model_group(State(state.clone()), Path("victim".to_owned()))
            .await
            .unwrap_ok();
        let remaining = store.list_model_groups().unwrap();
        assert!(remaining.iter().all(|g| g.id != "victim"));
    }

    #[test]
    fn same_origin_and_sensitive_header_name_helpers() {
        let a = reqwest::Url::parse("http://127.0.0.1:8000/v1").unwrap();
        let b = reqwest::Url::parse("http://127.0.0.1:8000/v2").unwrap();
        let c = reqwest::Url::parse("http://127.0.0.1:8001/v1").unwrap();
        let d = reqwest::Url::parse("https://127.0.0.1:8000/v1").unwrap();
        assert!(same_origin(&a, &b));
        assert!(!same_origin(&a, &c));
        assert!(!same_origin(&a, &d));
        assert!(!base_urls_same_origin("not-a-url", "http://127.0.0.1/v1"));

        assert!(is_sensitive_header_name("Authorization"));
        assert!(is_sensitive_header_name("x-api-key"));
        assert!(is_sensitive_header_name("X-Auth-Token"));
        assert!(is_sensitive_header_name("Cookie"));
        assert!(!is_sensitive_header_name("X-Title"));
        assert!(!is_sensitive_header_name("HTTP-Referer"));
    }

    #[tokio::test]
    async fn oauth_provider_view_redacts_tokens_and_blocks_cross_origin_reuse() {
        let dir = tempdir().unwrap();
        let state = test_state(&dir);
        let store = state.llm.api().store().unwrap();

        store
            .upsert_provider(&provider(
                "openai",
                "https://api.openai.com/v1",
                "",
                json!({}),
            ))
            .unwrap();
        store
            .upsert_provider_oauth(&crate::llm::ProviderOAuthRecord {
                provider_id: "openai".into(),
                vendor: "openai".into(),
                client_id: "oaiapp_secret_client".into(),
                access_token: "secret-access-token".into(),
                refresh_token: "secret-refresh-token".into(),
                expires_at: chrono::Utc::now() + chrono::Duration::hours(1),
                scope: "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct"
                    .into(),
                account_email: Some("owner@example.com".into()),
                account_name: Some("Owner".into()),
                account_sub: Some("sub-9".into()),
                updated_at: chrono::Utc::now(),
            })
            .unwrap();

        let Json(listed) = list_providers(State(state.clone())).await.unwrap_ok();
        let serialized = serde_json::to_string(&listed).unwrap();
        assert!(!serialized.contains("secret-access-token"));
        assert!(!serialized.contains("secret-refresh-token"));
        assert!(!serialized.contains("oaiapp_secret_client"));
        let item = &listed["providers"][0];
        assert_eq!(item["auth_mode"], "oauth");
        assert_eq!(item["has_api_key"], false);
        assert_eq!(item["oauth"]["connected"], true);
        assert_eq!(item["oauth"]["account_email"], "owner@example.com");
        assert_eq!(item["oauth"]["has_direct_usage"], true);

        // Changing base_url to a different origin without providing api_key must be rejected.
        let err = upsert_provider(
            State(state.clone()),
            Json(provider(
                "openai",
                "https://evil.example.invalid/v1",
                "",
                json!({}),
            )),
        )
        .await
        .err()
        .expect("cross-origin OAuth reuse must be rejected");
        assert_eq!(err.status, StatusCode::BAD_REQUEST);

        // Logout clears OAuth state and returns updated view.
        let Json(out) = logout_provider_oauth(State(state.clone()), Path("openai".to_owned()))
            .await
            .unwrap_ok();
        assert_eq!(out["logged_out"], true);
        assert_eq!(out["provider"]["auth_mode"], "none");
        assert!(store.get_provider_oauth("openai").unwrap().is_none());
    }

    #[tokio::test]
    async fn builtin_official_provider_blocks_manual_crud_and_supports_enabled_toggle() {
        let dir = tempdir().unwrap();
        let state = test_state(&dir);
        let store = state.llm.api().store().unwrap();

        // 1. Manual creation of astmora-official via API must be forbidden.
        let err = upsert_provider(
            State(state.clone()),
            Json(provider(
                crate::entitlement::OFFICIAL_GATEWAY_PROVIDER_ID,
                "https://hub.astmora.ai/v1",
                "sk-fake",
                json!({}),
            )),
        )
        .await
        .err()
        .expect("manual upsert of official provider must be rejected");
        assert_eq!(err.status, StatusCode::FORBIDDEN);

        // 2. Seed official provider + model via internal store (simulating Hub sync).
        store
            .upsert_provider(&provider(
                crate::entitlement::OFFICIAL_GATEWAY_PROVIDER_ID,
                "https://hub.astmora.ai/v1",
                "amk-official-secret",
                json!({}),
            ))
            .unwrap();
        store
            .upsert_model(&ModelConfig {
                id: "official-claude".to_owned(),
                provider_id: crate::entitlement::OFFICIAL_GATEWAY_PROVIDER_ID.to_owned(),
                upstream_model: "official-claude".to_owned(),
                protocol: Protocol::OpenAiChat,
                endpoint_path: None,
                context_tokens: 200_000,
                enabled: true,
            })
            .unwrap();

        // 3. list_providers marks it builtin=true.
        let Json(listed) = list_providers(State(state.clone())).await.unwrap_ok();
        let official_item = &listed["providers"][0];
        assert_eq!(official_item["id"], crate::entitlement::OFFICIAL_GATEWAY_PROVIDER_ID);
        assert_eq!(official_item["builtin"], true);

        // 4. Editing, deleting provider, adding/deleting official model routes must be forbidden.
        let edit_err = upsert_provider(
            State(state.clone()),
            Json(provider(
                crate::entitlement::OFFICIAL_GATEWAY_PROVIDER_ID,
                "https://evil.example/v1",
                "sk-tamper",
                json!({}),
            )),
        )
        .await
        .err()
        .expect("editing official provider must be rejected");
        assert_eq!(edit_err.status, StatusCode::FORBIDDEN);

        let del_err = delete_provider(
            State(state.clone()),
            Path(crate::entitlement::OFFICIAL_GATEWAY_PROVIDER_ID.to_owned()),
        )
        .await
        .err()
        .expect("deleting official provider must be rejected");
        assert_eq!(del_err.status, StatusCode::FORBIDDEN);

        let add_model_err = upsert_model(
            State(state.clone()),
            Json(ModelConfig {
                id: "manual-official".to_owned(),
                provider_id: crate::entitlement::OFFICIAL_GATEWAY_PROVIDER_ID.to_owned(),
                upstream_model: "manual-official".to_owned(),
                protocol: Protocol::OpenAiChat,
                endpoint_path: None,
                context_tokens: 128_000,
                enabled: true,
            }),
        )
        .await
        .err()
        .expect("adding manual model to official provider must be rejected");
        assert_eq!(add_model_err.status, StatusCode::FORBIDDEN);

        let del_model_err = delete_model(State(state.clone()), Path("official-claude".to_owned()))
            .await
            .err()
            .expect("deleting official model route must be rejected");
        assert_eq!(del_model_err.status, StatusCode::FORBIDDEN);

        // 5. Toggle enabled=false persists local opt-out preference & disables official models.
        let Json(disabled_resp) = set_provider_enabled(
            State(state.clone()),
            Path(crate::entitlement::OFFICIAL_GATEWAY_PROVIDER_ID.to_owned()),
            Json(SetProviderEnabledBody { enabled: false }),
        )
        .await
        .unwrap_ok();
        assert_eq!(disabled_resp["provider"]["enabled"], false);
        assert_eq!(disabled_resp["provider"]["builtin"], true);
        assert!(crate::entitlement::is_official_gateway_locally_disabled(
            &state.config
        ));
        assert!(store
            .list_models()
            .unwrap()
            .into_iter()
            .find(|m| m.id == "official-claude")
            .is_some_and(|m| !m.enabled));

        // 6. Toggle enabled=true clears local opt-out & re-enables official models.
        let Json(enabled_resp) = set_provider_enabled(
            State(state.clone()),
            Path(crate::entitlement::OFFICIAL_GATEWAY_PROVIDER_ID.to_owned()),
            Json(SetProviderEnabledBody { enabled: true }),
        )
        .await
        .unwrap_ok();
        assert_eq!(enabled_resp["provider"]["enabled"], true);
        assert!(!crate::entitlement::is_official_gateway_locally_disabled(
            &state.config
        ));
        assert!(store
            .list_models()
            .unwrap()
            .into_iter()
            .find(|m| m.id == "official-claude")
            .is_some_and(|m| m.enabled));
    }
}
