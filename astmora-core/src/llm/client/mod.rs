#![allow(unused_imports)]

mod execute;
mod helpers;
mod routing;
mod scan;
mod types;
#[cfg(test)]
mod tests;

pub use helpers::sanitize_openai_oauth_responses_payload;
pub(crate) use helpers::sanitize_log_payload;
pub use types::{
    find_group_of_model, is_auto_model_id, is_failover_eligible_error, parse_auto_model_spec,
    route_supports_request, AutoModelSpec, AutoModelTier, EventSink, FailoverLogContext,
    GroupedCandidatePlan, LlmClient, ProviderScanReport, ProviderTestReport, AUTO_MODEL_ID,
};

use helpers::*;
use types::*;

use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use arc_swap::ArcSwap;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::StreamExt;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};

use crate::llm::{
    error::{is_network_connect_text, is_quota_billing_text, is_router_error_text, transport_message, LlmError},
    oauth::{OpenAiOAuthEndpoints, OpenAiOAuthManager},
    protocol::{build_upstream_payload_with_format, SseDecoder},
    store::{is_vendor_auth_rejected_text, AutoModelHealthSnapshot, LlmStore},
    transport::{
        is_cancelled, is_retryable_http_body, llm_max_retries, llm_stream_retries, llm_timeout,
        parse_retry_after_secs, probe_gateway_reachable, retry_backoff_delay_with_jitter,
        send_for_stream_with_timeouts, sleep_with_cancel, stream_stall_timeout,
        streaming_http_client, wait_cancel, HEADER_TIMEOUT, MAX_HEADER_STALL_RETRIES,
    },
    types::{
        CallLogEntry, CompletionRequest, CompletionResponse, FallbackPolicy, LlmMessage,
        LlmStreamEvent, ModelConfig, ModelGroupConfig, ModelRoute, Protocol, ProviderConfig,
        ResponseFormat,
    },
    vendor::Vendor,
};

/// live `/v1/models` discovery, distinct-host pre-stream failover, in-memory circuit breaking,
/// cancellation, and optional async SQLite call logging.
pub struct ApiLlmClient {
    store: Option<LlmStore>,
    memory_routes: ArcSwap<HashMap<String, ModelRoute>>,
    discovered_routes: ArcSwap<HashMap<String, ModelRoute>>,
    discovered_at: std::sync::Mutex<Option<Instant>>,
    scan_lock: tokio::sync::Mutex<()>,
    scan_in_flight: Arc<AtomicBool>,
    default_model: ArcSwap<String>,
    http: reqwest::Client,
    oauth: OpenAiOAuthManager,
    health: ArcSwap<HashMap<String, ProviderHealth>>,
    auto_hard_failed: std::sync::Mutex<HashMap<String, Instant>>,
    auto_failed_families: std::sync::Mutex<HashMap<String, Instant>>,
    auto_verified_ok: std::sync::Mutex<HashSet<String>>,
    /// Per-model & per-billing-family short-term cooldowns (expires_at) populated on
    /// deterministic quota exhaustion (429/402/2056) and transient rate-limit 429s so
    /// subsequent rounds immediately fail over instead of repeatedly burning primary calls.
    model_cooldowns: std::sync::Mutex<HashMap<String, Instant>>,
    family_cooldowns: std::sync::Mutex<HashMap<String, Instant>>,
    /// Consecutive upstream 429/502/503/504 strikes per model for exponential cooldown backoff
    /// (30s -> 60s -> 120s -> 240s -> 300s cap), cleared immediately on any successful call.
    model_upstream_strikes: std::sync::Mutex<HashMap<String, u32>>,
    log_tx: Option<mpsc::Sender<CallLogEntry>>,
    stall_timeout: Duration,
}

pub(super) struct ScanInFlightGuard(pub(super) Arc<AtomicBool>);

impl Drop for ScanInFlightGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl ApiLlmClient {
    pub fn new(
        store: Option<LlmStore>,
        default_model: impl Into<String>,
    ) -> Result<Self, LlmError> {
        let http = streaming_http_client()
            .map_err(|e| LlmError::InvalidConfig(format!("build http client: {e}")))?;
        let log_tx = store.as_ref().map(|s| {
            let (tx, mut rx) = mpsc::channel::<CallLogEntry>(256);
            let store_clone = s.clone();
            tokio::spawn(async move {
                while let Some(entry) = rx.recv().await {
                    if let Err(err) = store_clone.insert_call_log(&entry) {
                        tracing::warn!(%err, "failed to persist llm_call_logs row");
                    }
                }
            });
            tx
        });

        Ok(Self {
            store,
            memory_routes: ArcSwap::from_pointee(HashMap::new()),
            discovered_routes: ArcSwap::from_pointee(HashMap::new()),
            discovered_at: std::sync::Mutex::new(None),
            scan_lock: tokio::sync::Mutex::new(()),
            scan_in_flight: Arc::new(AtomicBool::new(false)),
            default_model: ArcSwap::from_pointee(default_model.into()),
            http,
            oauth: OpenAiOAuthManager::default(),
            health: ArcSwap::from_pointee(HashMap::new()),
            auto_hard_failed: std::sync::Mutex::new(HashMap::new()),
            auto_failed_families: std::sync::Mutex::new(HashMap::new()),
            auto_verified_ok: std::sync::Mutex::new(HashSet::new()),
            model_cooldowns: std::sync::Mutex::new(HashMap::new()),
            family_cooldowns: std::sync::Mutex::new(HashMap::new()),
            model_upstream_strikes: std::sync::Mutex::new(HashMap::new()),
            log_tx,
            stall_timeout: stream_stall_timeout(),
        })
    }

    pub fn with_stall_timeout(mut self, timeout: Duration) -> Self {
        self.stall_timeout = timeout.max(Duration::from_millis(50));
        self
    }

    pub fn with_oauth_endpoints(mut self, endpoints: OpenAiOAuthEndpoints) -> Self {
        self.oauth = OpenAiOAuthManager::new(endpoints);
        self
    }

    pub fn oauth(&self) -> &OpenAiOAuthManager {
        &self.oauth
    }

    pub fn http_client(&self) -> &reqwest::Client {
        &self.http
    }

    pub fn clear_provider_discovered_models(&self, provider_id: &str) {
        self.discovered_routes.rcu(|current| {
            let mut next = HashMap::clone(current);
            next.retain(|_, route| route.provider_id != provider_id);
            next
        });
    }

    pub async fn resolve_provider_oauth_token(
        &self,
        provider_id: &str,
        base_url: &str,
        force_refresh: bool,
    ) -> Result<Option<String>, LlmError> {
        if provider_id.trim().is_empty() || !self.oauth.is_allowed_base_url(base_url) {
            return Ok(None);
        }
        let Some(ref store) = self.store else {
            return Ok(None);
        };
        self.oauth
            .resolve_access_token(&self.http, store, provider_id, force_refresh)
            .await
    }

    /// Build from environment variables (`ASTMORA_NEXT_LLM_*` or `ASTMORA_LLM_*`) and optional
    /// JSON config file (`ASTMORA_NEXT_LLM_CONFIG`), plus optional dedicated Responses route.
    pub fn from_env(store: Option<LlmStore>) -> Result<Self, LlmError> {
        let mut default_model =
            first_env(&["ASTMORA_NEXT_LLM_MODEL", "ASTMORA_LLM_MODEL"]).unwrap_or_default();

        if let (Some(ref store), Some(cfg_path)) = (
            &store,
            first_env(&["ASTMORA_NEXT_LLM_CONFIG", "ASTMORA_LLM_CONFIG"]),
        ) {
            let path = std::path::PathBuf::from(cfg_path);
            if path.is_file() {
                if let Some(file_default) = store.import_file_config(&path)? {
                    if default_model.is_empty() {
                        default_model = file_default;
                    }
                }
            }
        }

        let client = Self::new(store, default_model.clone())?;

        if let Some(endpoint) = first_env(&["ASTMORA_NEXT_LLM_ENDPOINT", "ASTMORA_LLM_ENDPOINT"]) {
            let model = if default_model.is_empty() {
                "default".to_owned()
            } else {
                default_model.clone()
            };
            let api_key =
                first_env(&["ASTMORA_NEXT_LLM_API_KEY", "ASTMORA_LLM_API_KEY"]).unwrap_or_default();
            let protocol = first_env(&["ASTMORA_NEXT_LLM_PROTOCOL", "ASTMORA_LLM_PROTOCOL"])
                .as_deref()
                .map(Protocol::parse)
                .transpose()
                .map_err(LlmError::InvalidConfig)?
                .unwrap_or_else(|| infer_protocol_from_url(&endpoint));
            let (base_url, endpoint_path) = split_endpoint_url(&endpoint);
            let vendor = Vendor::resolve("", "env-default", &base_url, &model);
            let context_tokens = first_env(&[
                "ASTMORA_NEXT_LLM_CONTEXT_TOKENS",
                "ASTMORA_LLM_CONTEXT_TOKENS",
            ])
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or_else(|| vendor.default_context_tokens(&model));
            client.register_route_sync(ModelRoute {
                model_id: model.clone(),
                provider_id: "env-default".into(),
                vendor,
                protocol,
                upstream_model: model.clone(),
                base_url: base_url.clone(),
                endpoint_path: endpoint_path.clone(),
                api_key: api_key.clone(),
                extra_headers: json!({}),
                context_tokens,
                strict_protocol: false,
            });
            // Also register any extra standalone env models (fallback / tournament Candidate B)
            // on the same aggregator endpoint with per-model vendor adaptation.
            let mut extra_models: Vec<String> = Vec::new();
            if let Some(fb) = first_env(&["ASTMORA_NEXT_LLM_FALLBACK_MODELS", "ASTMORA_LLM_FALLBACK_MODELS"]) {
                extra_models.extend(fb.split(',').map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned));
            }
            if let Some(tb) = first_env(&["ASTMORA_TOURNAMENT_B_MODEL"]) {
                extra_models.push(tb);
            }
            for extra in extra_models {
                if extra == model {
                    continue;
                }
                let extra_vendor = Vendor::resolve("", "env-default", &base_url, &extra);
                let extra_ctx = extra_vendor.default_context_tokens(&extra);
                client.register_route_sync(ModelRoute {
                    model_id: extra.clone(),
                    provider_id: "env-default".into(),
                    vendor: extra_vendor,
                    protocol,
                    upstream_model: extra,
                    base_url: base_url.clone(),
                    endpoint_path: endpoint_path.clone(),
                    api_key: api_key.clone(),
                    extra_headers: json!({}),
                    context_tokens: extra_ctx,
                    strict_protocol: false,
                });
            }
            client.set_default_model(model);
        }

        if let Some(endpoint) = first_env(&[
            "ASTMORA_NEXT_RESPONSES_LLM_ENDPOINT",
            "ASTMORA_RESPONSES_LLM_ENDPOINT",
        ]) {
            let model = first_env(&[
                "ASTMORA_NEXT_RESPONSES_LLM_MODEL",
                "ASTMORA_RESPONSES_LLM_MODEL",
            ])
            .ok_or_else(|| {
                LlmError::InvalidConfig(
                    "RESPONSES_LLM_MODEL is required when endpoint is set".into(),
                )
            })?;
            let api_key = first_env(&[
                "ASTMORA_NEXT_RESPONSES_LLM_API_KEY",
                "ASTMORA_RESPONSES_LLM_API_KEY",
            ])
            .unwrap_or_default();
            let explicit_path = first_env(&[
                "ASTMORA_NEXT_RESPONSES_LLM_PATH",
                "ASTMORA_RESPONSES_LLM_PATH",
            ]);
            let (base_url, parsed_path) = split_endpoint_url(&endpoint);
            let vendor = Vendor::resolve("", "responses-direct", &base_url, &model);
            let context_tokens = vendor.default_context_tokens(&model);
            client.register_route_sync(ModelRoute {
                model_id: model.clone(),
                provider_id: "responses-direct".into(),
                vendor: Vendor::OpenAi,
                protocol: Protocol::OpenAiResponses,
                upstream_model: model.clone(),
                base_url,
                endpoint_path: explicit_path.or(parsed_path),
                api_key,
                extra_headers: json!({}),
                context_tokens,
                strict_protocol: true,
            });
            if client.default_model().is_empty() {
                client.set_default_model(model);
            }
        }

        Ok(client)
    }

    pub fn default_model(&self) -> String {
        (**self.default_model.load()).clone()
    }

    pub fn set_default_model(&self, model: impl Into<String>) {
        self.default_model.store(Arc::new(model.into()));
    }

    pub fn store(&self) -> Option<&LlmStore> {
        self.store.as_ref()
    }

    /// Return all local configured API providers — persisted SQLite providers plus local in-memory
    /// providers registered from environment variables (such as `env-default` / `responses-direct`).
    /// Compute-share proxy routes (`share.*`) are excluded so remote shared channels are never
    /// treated as local providers or re-shared.
    /// Task #81: model IDs whose trailing 1h call-log window is exclusively
    /// quota/billing failures (llm_health `quota_exhausted_1h` semantics).
    /// `complete_inner` skips these as failover candidates — retrying a model
    /// whose account is out of budget can never recover.
    pub fn quota_exhausted_models_1h(&self) -> HashSet<String> {
        let Some(ref store) = self.store else {
            return HashSet::new();
        };
        store.quota_exhausted_models_1h().unwrap_or_default()
    }

    pub fn local_providers(&self) -> Vec<ProviderConfig> {
        let mut providers = Vec::new();
        let mut seen = HashSet::new();
        if let Some(ref store) = self.store {
            if let Ok(list) = store.list_providers() {
                for p in list {
                    let id = p.id.trim();
                    if !id.is_empty() && !id.starts_with("share.") && seen.insert(p.id.clone()) {
                        providers.push(p);
                    }
                }
            }
        }
        let mut mem: Vec<ProviderConfig> = self
            .memory_routes
            .load()
            .values()
            .filter(|r| {
                let id = r.provider_id.trim();
                !id.is_empty() && !id.starts_with("share.") && !r.base_url.trim().is_empty()
            })
            .map(|route| ProviderConfig {
                id: route.provider_id.clone(),
                vendor: if matches!(route.provider_id.as_str(), "env-default" | "responses-direct")
                {
                    String::new()
                } else {
                    route.vendor.as_str().to_owned()
                },
                base_url: route.base_url.clone(),
                api_key: route.api_key.clone(),
                default_protocol: route.protocol,
                extra_headers: route.extra_headers.clone(),
                enabled: true,
            })
            .collect();
        mem.sort_by(|a, b| a.id.cmp(&b.id));
        for p in mem {
            if seen.insert(p.id.clone()) {
                providers.push(p);
            }
        }
        providers
    }

    /// Register or replace an in-memory model route.
    pub fn register_route_sync(&self, route: ModelRoute) {
        self.memory_routes.rcu(|current| {
            let mut next = HashMap::clone(current);
            next.insert(route.model_id.clone(), route.clone());
            next
        });
    }

    pub async fn register_route(&self, route: ModelRoute) {
        self.register_route_sync(route);
    }

}

#[async_trait]
impl LlmClient for ApiLlmClient {
    fn routable_gateway_urls(&self) -> Vec<String> {
        self.gateway_url_snapshot()
    }

    fn configured_default_model(&self) -> Option<String> {
        Some(self.default_model())
    }

    async fn can_resolve_model(&self, model: &str) -> bool {
        self.resolve(model).await.is_ok()
    }

    async fn catalog_models(&self, force_refresh: bool) -> Vec<ModelConfig> {
        let scanned = self.scan_upstream_models(force_refresh).await;
        self.assemble_catalog_models(&scanned)
    }

    async fn resolve_context_tokens(&self, model: &str) -> Option<usize> {
        self.resolve(model)
            .await
            .ok()
            .map(|r| r.context_tokens as usize)
            .filter(|&n| n > 0)
    }

    async fn complete(
        &self,
        req: CompletionRequest,
        events: Option<EventSink>,
        cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        self.complete_inner(req, None, events, cancel).await
    }

    async fn complete_with_response_format(
        &self,
        req: CompletionRequest,
        response_format: Option<ResponseFormat>,
        events: Option<EventSink>,
        cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        self.complete_inner(req, response_format, events, cancel)
            .await
    }
}

