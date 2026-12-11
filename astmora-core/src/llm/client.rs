use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use arc_swap::ArcSwap;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::StreamExt;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};

use super::{
    error::{is_network_connect_text, is_quota_billing_text, is_router_error_text, transport_message, LlmError},
    protocol::{build_upstream_payload_with_format, SseDecoder},
    store::LlmStore,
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

const CIRCUIT_FAILURE_THRESHOLD: u32 = 5;
const CIRCUIT_COOLDOWN: Duration = Duration::from_secs(30);
const UPSTREAM_MODEL_SCAN_TTL: Duration = Duration::from_secs(60);
const UPSTREAM_MODEL_SCAN_TIMEOUT: Duration = Duration::from_secs(5);
const PROVIDER_PROBE_SCAN_TIMEOUT: Duration = Duration::from_secs(10);
const PROVIDER_TEST_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_TRANSIENT_HTTP_BODY_RETRIES: usize = 3;

#[derive(Clone, Debug, Serialize)]
pub struct ProviderScanReport {
    pub ok: bool,
    pub url: String,
    pub status_code: Option<u16>,
    pub latency_ms: u64,
    pub discovered_count: usize,
    pub model_ids: Vec<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProviderTestReport {
    pub ok: bool,
    pub protocol: Protocol,
    pub endpoint_url: String,
    pub model: Option<String>,
    pub status_code: Option<u16>,
    pub latency_ms: u64,
    pub reply_preview: Option<String>,
    pub discovered_models: Vec<String>,
    pub error: Option<String>,
}

fn window_retry_jitter_ms(window_id: Option<&str>, attempt: usize) -> u64 {
    let mut hash: u64 =
        0x9e37_79b9_7f4a_7c15 ^ (attempt as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    for &b in window_id.unwrap_or("main").as_bytes() {
        hash = hash.wrapping_mul(1099511628211).wrapping_add(u64::from(b));
    }
    50 + (hash % 450)
}

pub type EventSink = mpsc::UnboundedSender<LlmStreamEvent>;

#[async_trait]
pub trait LlmClient: Send + Sync {
    async fn complete(
        &self,
        req: CompletionRequest,
        events: Option<EventSink>,
        cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError>;

    async fn complete_with_response_format(
        &self,
        req: CompletionRequest,
        response_format: Option<ResponseFormat>,
        events: Option<EventSink>,
        cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let _ = response_format;
        self.complete(req, events, cancel).await
    }

    /// Return the combined API model catalog (persisted routes + in-memory routes + live-scanned `/models`).
    async fn catalog_models(&self, _force_refresh: bool) -> Vec<ModelConfig> {
        Vec::new()
    }

    /// Resolve the effective context window (tokens) of `model` when known by the client.
    async fn resolve_context_tokens(&self, _model: &str) -> Option<usize> {
        None
    }

    /// Distinct gateway base URLs currently routable by this client.
    /// Consumed by hub health sensors to proactively probe TCP reachability.
    fn routable_gateway_urls(&self) -> Vec<String> {
        Vec::new()
    }
}

#[derive(Clone, Default)]
struct ProviderHealth {
    consecutive_failures: u32,
    opened_at: Option<DateTime<Utc>>,
}

impl ProviderHealth {
    fn is_open(&self) -> bool {
        let Some(opened_at) = self.opened_at else {
            return false;
        };
        let elapsed = (Utc::now() - opened_at).to_std().unwrap_or_default();
        elapsed < CIRCUIT_COOLDOWN
    }

    fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.opened_at = None;
    }

    fn record_failure(&mut self) {
        self.consecutive_failures += 1;
        if self.consecutive_failures >= CIRCUIT_FAILURE_THRESHOLD && self.opened_at.is_none() {
            self.opened_at = Some(Utc::now());
        }
    }

    /// Remaining cooldown seconds while the breaker is open (0 when the
    /// half-open window has already arrived).
    fn remaining_cooldown_secs(&self) -> i64 {
        let Some(opened_at) = self.opened_at else {
            return 0;
        };
        let elapsed = (Utc::now() - opened_at).to_std().unwrap_or_default();
        (CIRCUIT_COOLDOWN - elapsed).as_secs().max(0) as i64
    }
}

// ---------------------------------------------------------------------------
// Task #81: model capability groups & same-group-first failover (pure helpers)
// ---------------------------------------------------------------------------

/// A failover plan: ordered candidate routes plus which capability group each
/// candidate belongs to. `primary_group_id` is `None` when the requested model
/// is un-grouped (legacy behavior preserved exactly).
#[derive(Debug, Default)]
pub struct GroupedCandidatePlan {
    pub candidates: Vec<ModelRoute>,
    pub group_of: HashMap<String, String>,
    pub primary_group_id: Option<String>,
}

/// Find the first enabled group containing `model_id` as a member.
pub fn find_group_of_model<'a>(
    groups: &'a [ModelGroupConfig],
    model_id: &str,
) -> Option<&'a ModelGroupConfig> {
    groups
        .iter()
        .find(|g| g.enabled && g.members.iter().any(|m| m == model_id))
}

/// Capability-consistency guard (Task #81 ②): a candidate model may serve the
/// request only when it does not lack a required capability. Requirements:
/// - `vision` when any message carries image attachments;
/// - `tools` when the request declares tool definitions.
///
/// Capability knowledge resolution order:
/// 1. Explicit `capability_tags` on the candidate's group (member-tag map not
///    needed — tags describe every member of the tier).
/// 2. Model-name heuristics for the common vision-capable families.
/// 3. Unknown → assumed capable (fail-open) so groups never hard-brick a
///    deployment on missing metadata; the guard only *skips* candidates that
///    are *known* to lack a required capability.
pub fn route_supports_request(
    groups: &[ModelGroupConfig],
    group_id: &str,
    model_id: &str,
    requires_vision: bool,
    requires_tools: bool,
) -> bool {
    if !requires_vision && !requires_tools {
        return true;
    }
    let tags: Vec<String> = groups
        .iter()
        .find(|g| g.enabled && g.id == group_id)
        .map(|g| g.capability_tags.clone())
        .unwrap_or_default();
    let has_tag = |needle: &str| tags.iter().any(|t| t.eq_ignore_ascii_case(needle));
    let model_lower = model_id.to_ascii_lowercase();
    let model_name_implies_vision = model_lower.contains("vl")
        || model_lower.contains("vision")
        || model_lower.contains("omni")
        || model_lower.contains("4o")
        || model_lower.contains("gemini")
        || model_lower.contains("gpt-5")
        || model_lower.contains("claude");
    // vision: skip only when the group explicitly lacks `vision` AND the model
    // name has no known vision-family signal.
    if requires_vision && !has_tag("vision") && !model_name_implies_vision {
        return false;
    }
    // tools: all current major chat models support function calling; only an
    // explicit `no_tools` / `text_only` tag excludes a candidate.
    if requires_tools && (has_tag("no_tools") || has_tag("text_only")) {
        return false;
    }
    true
}

/// Classify whether an error should trigger same-group failover to the next
/// candidate: quota/billing (2056/402), 429 rate limit, 5xx server errors,
/// network unreachability/timeouts, and open circuits are all transferable
/// infra/account conditions (Task #81 spec list).
pub fn is_failover_eligible_error(err: &LlmError) -> bool {
    match err {
        LlmError::UpstreamHttp(code, body) => {
            *code == 402
                || is_quota_billing_text(body)
                || is_retryable_http_body(*code, body)
                || *code == 429
                || (500..=599).contains(code)
        }
        LlmError::StreamError(msg) => {
            is_network_connect_text(msg) || is_quota_billing_text(msg) || is_router_error_text(msg)
        }
        LlmError::Unreachable(_) => true,
        LlmError::CircuitOpen(_) => true,
        _ => false,
    }
}

/// Task #81: per-call failover observability context threaded through
/// `complete_inner` into every `llm_call_logs` row: which model was requested,
/// which one actually served, its capability group, and why a switch happened.
#[derive(Clone, Debug, Default)]
pub struct FailoverLogContext {
    pub requested_model: String,
    pub group_of: HashMap<String, String>,
    pub primary_group_id: Option<String>,
    pub failover_reason: Option<String>,
}

impl FailoverLogContext {
    /// Stamp this context onto a log entry for the route that actually
    /// served/errored. `reason` is `Some` only when the route differs from the
    /// requested model (a real failover happened).
    pub fn apply(&self, entry: &mut CallLogEntry, serving_model_id: &str) {
        entry.requested_model = Some(self.requested_model.clone());
        entry.actual_model = Some(serving_model_id.to_owned());
        entry.capability_group = Some(
            self.group_of
                .get(serving_model_id)
                .cloned()
                .unwrap_or_default(),
        );
        entry.failover_reason = self.failover_reason.clone().filter(|_| {
            !serving_model_id.is_empty() && serving_model_id != self.requested_model
        });
    }
}


/// live `/v1/models` discovery, distinct-host pre-stream failover, in-memory circuit breaking,
/// cancellation, and optional async SQLite call logging.
pub struct ApiLlmClient {
    store: Option<LlmStore>,
    memory_routes: ArcSwap<HashMap<String, ModelRoute>>,
    discovered_routes: ArcSwap<HashMap<String, ModelRoute>>,
    discovered_at: std::sync::Mutex<Option<Instant>>,
    scan_lock: tokio::sync::Mutex<()>,
    default_model: ArcSwap<String>,
    http: reqwest::Client,
    health: ArcSwap<HashMap<String, ProviderHealth>>,
    log_tx: Option<mpsc::Sender<CallLogEntry>>,
    stall_timeout: Duration,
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
            default_model: ArcSwap::from_pointee(default_model.into()),
            http,
            health: ArcSwap::from_pointee(HashMap::new()),
            log_tx,
            stall_timeout: stream_stall_timeout(),
        })
    }

    pub fn with_stall_timeout(mut self, timeout: Duration) -> Self {
        self.stall_timeout = timeout.max(Duration::from_millis(50));
        self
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
                base_url,
                endpoint_path,
                api_key,
                extra_headers: json!({}),
                context_tokens,
                strict_protocol: false,
            });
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
                vendor: route.vendor.as_str().to_owned(),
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

    /// Scan `/models` across all enabled providers (persisted + in-memory) and cache results for 60s.
    pub async fn scan_upstream_models(&self, force: bool) -> HashMap<String, ModelRoute> {
        if !force {
            let fresh = self
                .discovered_at
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some_and(|at| at.elapsed() < UPSTREAM_MODEL_SCAN_TTL);
            if fresh {
                return (**self.discovered_routes.load()).clone();
            }
        }

        let _guard = self.scan_lock.lock().await;
        if !force {
            let fresh = self
                .discovered_at
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_some_and(|at| at.elapsed() < UPSTREAM_MODEL_SCAN_TTL);
            if fresh {
                return (**self.discovered_routes.load()).clone();
            }
        }

        let mut endpoints: Vec<ProviderConfig> = Vec::new();
        if let Some(ref store) = self.store {
            match store.list_enabled_providers() {
                Ok(list) => endpoints.extend(list),
                Err(error) => {
                    tracing::debug!(%error, "failed to load providers for model scan");
                }
            }
        }
        for route in self.memory_routes.load().values() {
            endpoints.push(ProviderConfig {
                id: route.provider_id.clone(),
                vendor: route.vendor.as_str().to_owned(),
                base_url: route.base_url.clone(),
                api_key: route.api_key.clone(),
                default_protocol: route.protocol,
                extra_headers: route.extra_headers.clone(),
                enabled: true,
            });
        }

        let mut seen_urls = HashSet::new();
        let mut unique_endpoints = Vec::new();
        for ep in endpoints {
            let Some(models_url) = upstream_models_url(&ep.base_url) else {
                continue;
            };
            let dedup_key = format!("{}|{}", ep.id, models_url);
            if seen_urls.insert(dedup_key) {
                unique_endpoints.push((ep, models_url));
            }
        }

        let http = self.http.clone();
        let tasks = unique_endpoints.into_iter().map(|(ep, url)| {
            let client = http.clone();
            async move {
                let ids = fetch_upstream_model_ids(&client, &url, &ep).await;
                (ep, ids)
            }
        });
        let results = futures::future::join_all(tasks).await;

        let mut next: HashMap<String, ModelRoute> = HashMap::new();
        for (ep, ids) in results {
            for model_id in ids {
                if next.contains_key(&model_id) {
                    continue;
                }
                let vendor = Vendor::resolve(&ep.vendor, &ep.id, &ep.base_url, &model_id);
                let context_tokens = vendor.default_context_tokens(&model_id);
                next.insert(
                    model_id.clone(),
                    ModelRoute {
                        model_id: model_id.clone(),
                        provider_id: ep.id.clone(),
                        vendor,
                        protocol: ep.default_protocol,
                        upstream_model: model_id,
                        base_url: ep.base_url.clone(),
                        endpoint_path: None,
                        api_key: ep.api_key.clone(),
                        extra_headers: ep.extra_headers.clone(),
                        context_tokens,
                        strict_protocol: false,
                    },
                );
            }
        }

        let previous = self.discovered_routes.load();
        let publish = if next.is_empty() && !previous.is_empty() && !force {
            (**previous).clone()
        } else {
            next
        };
        self.discovered_routes.store(Arc::new(publish.clone()));
        *self.discovered_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        publish
    }

    /// Snapshot of distinct gateway base URLs currently routable by this
    /// client (in-memory routes + persisted providers). Used by hub health
    /// sensors to proactively probe TCP reachability so gateway outages
    /// surface as L2 alerts BEFORE they cascade into Triad 240s step
    /// timeouts and circuit breakers.
    pub fn gateway_url_snapshot(&self) -> Vec<String> {
        let mut urls: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for route in self.memory_routes.load().values() {
            let normalized = route.base_url.trim_end_matches('/').to_owned();
            if !normalized.is_empty() && seen.insert(normalized.clone()) {
                urls.push(normalized);
            }
        }
        if let Some(ref store) = self.store {
            if let Ok(providers) = store.list_enabled_providers() {
                for provider in providers {
                    let normalized = provider.base_url.trim_end_matches('/').to_owned();
                    if !normalized.is_empty() && seen.insert(normalized.clone()) {
                        urls.push(normalized);
                    }
                }
            }
        }
        urls
    }

    /// Scan `/models` for a single provider configuration (saved or unsaved draft) and return
    /// detailed diagnostic feedback including latency, HTTP status, and discovered model IDs.
    pub async fn scan_provider_models(&self, provider: &ProviderConfig) -> ProviderScanReport {
        let Some(models_url) = upstream_models_url(&provider.base_url) else {
            return ProviderScanReport {
                ok: false,
                url: provider.base_url.trim().to_owned(),
                status_code: None,
                latency_ms: 0,
                discovered_count: 0,
                model_ids: Vec::new(),
                error: Some("无效的 Base URL（需要以 http:// 或 https:// 开头）".to_owned()),
            };
        };

        let started = Instant::now();
        let req = apply_provider_auth_and_headers(
            self.http
                .get(&models_url)
                .header("Accept", "application/json")
                .timeout(PROVIDER_PROBE_SCAN_TIMEOUT),
            provider,
        );

        let resp = match req.send().await {
            Ok(resp) => resp,
            Err(err) => {
                return ProviderScanReport {
                    ok: false,
                    url: models_url,
                    status_code: None,
                    latency_ms: started.elapsed().as_millis() as u64,
                    discovered_count: 0,
                    model_ids: Vec::new(),
                    error: Some(transport_message(&err)),
                };
            }
        };

        let code = resp.status().as_u16();
        let latency_ms = started.elapsed().as_millis() as u64;
        if !resp.status().is_success() {
            let body_text = resp.text().await.unwrap_or_default();
            let detail = summarize_http_error_body(&body_text);
            return ProviderScanReport {
                ok: false,
                url: models_url,
                status_code: Some(code),
                latency_ms,
                discovered_count: 0,
                model_ids: Vec::new(),
                error: Some(if detail.is_empty() {
                    format!("HTTP {code}")
                } else {
                    format!("HTTP {code}: {detail}")
                }),
            };
        }

        let body_text = match resp.text().await {
            Ok(text) => text,
            Err(err) => {
                return ProviderScanReport {
                    ok: false,
                    url: models_url,
                    status_code: Some(code),
                    latency_ms: started.elapsed().as_millis() as u64,
                    discovered_count: 0,
                    model_ids: Vec::new(),
                    error: Some(transport_message(&err)),
                };
            }
        };

        let body: Value = match serde_json::from_str(&body_text) {
            Ok(val) => val,
            Err(err) => {
                return ProviderScanReport {
                    ok: false,
                    url: models_url,
                    status_code: Some(code),
                    latency_ms: started.elapsed().as_millis() as u64,
                    discovered_count: 0,
                    model_ids: Vec::new(),
                    error: Some(format!("上游返回的不是有效 JSON: {err}")),
                };
            }
        };

        let model_ids = extract_upstream_model_ids(&body);
        ProviderScanReport {
            ok: true,
            url: models_url,
            status_code: Some(code),
            latency_ms: started.elapsed().as_millis() as u64,
            discovered_count: model_ids.len(),
            model_ids,
            error: None,
        }
    }

    /// Merge freshly scanned models for a specific saved provider into the in-memory discovered
    /// routes cache without wiping routes belonging to other providers.
    pub fn cache_provider_discovered_models(
        &self,
        provider: &ProviderConfig,
        model_ids: &[String],
    ) {
        self.discovered_routes.rcu(|current| {
            let mut next = HashMap::clone(current);
            next.retain(|_, route| route.provider_id != provider.id);
            for model_id in model_ids {
                if next.contains_key(model_id) {
                    continue;
                }
                let vendor =
                    Vendor::resolve(&provider.vendor, &provider.id, &provider.base_url, model_id);
                let context_tokens = vendor.default_context_tokens(model_id);
                next.insert(
                    model_id.clone(),
                    ModelRoute {
                        model_id: model_id.clone(),
                        provider_id: provider.id.clone(),
                        vendor,
                        protocol: provider.default_protocol,
                        upstream_model: model_id.clone(),
                        base_url: provider.base_url.clone(),
                        endpoint_path: None,
                        api_key: provider.api_key.clone(),
                        extra_headers: provider.extra_headers.clone(),
                        context_tokens,
                        strict_protocol: false,
                    },
                );
            }
            next
        });
        *self.discovered_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }

    /// Test a provider configuration end-to-end by sending a lightweight inference request using
    /// the configured protocol (`Responses` / `Chat Completions` / `Anthropic`). When `model` is
    /// omitted, first scans `/models` to auto-select a suitable chat model.
    pub async fn test_provider(
        &self,
        provider: &ProviderConfig,
        explicit_model: Option<&str>,
    ) -> ProviderTestReport {
        let trimmed_base = provider.base_url.trim();
        if trimmed_base.is_empty()
            || (!trimmed_base.starts_with("http://") && !trimmed_base.starts_with("https://"))
        {
            return ProviderTestReport {
                ok: false,
                protocol: provider.default_protocol,
                endpoint_url: trimmed_base.to_owned(),
                model: explicit_model
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                status_code: None,
                latency_ms: 0,
                reply_preview: None,
                discovered_models: Vec::new(),
                error: Some("无效的 Base URL（需要以 http:// 或 https:// 开头）".to_owned()),
            };
        }

        let mut discovered_models = Vec::new();
        let target_model = match explicit_model.map(str::trim).filter(|s| !s.is_empty()) {
            Some(m) => m.to_owned(),
            None => {
                let scan = self.scan_provider_models(provider).await;
                if !scan.ok {
                    return ProviderTestReport {
                        ok: false,
                        protocol: provider.default_protocol,
                        endpoint_url: scan.url,
                        model: None,
                        status_code: scan.status_code,
                        latency_ms: scan.latency_ms,
                        reply_preview: None,
                        discovered_models: Vec::new(),
                        error: scan.error.map(|e| {
                            format!("自动获取测试模型失败（{e}），可手动填写测试模型后重试")
                        }),
                    };
                }
                discovered_models = scan.model_ids.clone();
                match pick_probe_model(&scan.model_ids) {
                    Some(m) => m,
                    None => {
                        return ProviderTestReport {
                            ok: false,
                            protocol: provider.default_protocol,
                            endpoint_url: scan.url,
                            model: None,
                            status_code: scan.status_code,
                            latency_ms: scan.latency_ms,
                            reply_preview: None,
                            discovered_models,
                            error: Some("上游未返回可用模型，请填写「测试模型」后重试".to_owned()),
                        };
                    }
                }
            }
        };

        let (base_url, endpoint_path) = split_endpoint_url(trimmed_base);
        let vendor = Vendor::resolve(&provider.vendor, &provider.id, &base_url, &target_model);
        let route = ModelRoute {
            model_id: target_model.clone(),
            provider_id: if provider.id.trim().is_empty() {
                "probe".to_owned()
            } else {
                provider.id.trim().to_owned()
            },
            vendor,
            protocol: provider.default_protocol,
            upstream_model: target_model.clone(),
            base_url,
            endpoint_path,
            api_key: provider.api_key.clone(),
            extra_headers: provider.extra_headers.clone(),
            context_tokens: vendor.default_context_tokens(&target_model),
            strict_protocol: true,
        };

        let req = CompletionRequest {
            model: target_model.clone(),
            messages: vec![LlmMessage::user("Reply with OK")],
            tools: Vec::new(),
            tool_choice: None,
            max_output_tokens: Some(16),
            temperature: None,
            reasoning_effort: None,
            agent_id: Some("provider-test".to_owned()),
            window_id: None,
        };
        let (protocol, payload) = build_upstream_payload_with_format(&route, &req, None);
        let url = route.url(protocol);
        let started = Instant::now();

        let http_req = apply_route_auth_and_headers(
            self.http
                .post(&url)
                .header("Accept", "text/event-stream, application/json")
                .header("Content-Type", "application/json")
                .timeout(PROVIDER_TEST_TIMEOUT)
                .json(&payload),
            &route,
            protocol,
        );

        let response = match http_req.send().await {
            Ok(resp) => resp,
            Err(err) => {
                return ProviderTestReport {
                    ok: false,
                    protocol,
                    endpoint_url: url,
                    model: Some(target_model),
                    status_code: None,
                    latency_ms: started.elapsed().as_millis() as u64,
                    reply_preview: None,
                    discovered_models,
                    error: Some(transport_message(&err)),
                };
            }
        };

        let code = response.status().as_u16();
        if !response.status().is_success() {
            let body_text = response.text().await.unwrap_or_default();
            let detail = summarize_http_error_body(&body_text);
            return ProviderTestReport {
                ok: false,
                protocol,
                endpoint_url: url,
                model: Some(target_model),
                status_code: Some(code),
                latency_ms: started.elapsed().as_millis() as u64,
                reply_preview: None,
                discovered_models,
                error: Some(if detail.is_empty() {
                    format!("HTTP {code}")
                } else {
                    format!("HTTP {code}: {detail}")
                }),
            };
        }

        let is_json_response = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("application/json"));

        if is_json_response {
            let body_text = match response.text().await {
                Ok(text) => text,
                Err(err) => {
                    return ProviderTestReport {
                        ok: false,
                        protocol,
                        endpoint_url: url,
                        model: Some(target_model),
                        status_code: Some(code),
                        latency_ms: started.elapsed().as_millis() as u64,
                        reply_preview: None,
                        discovered_models,
                        error: Some(transport_message(&err)),
                    };
                }
            };
            let latency_ms = started.elapsed().as_millis() as u64;
            if let Ok(val) = serde_json::from_str::<Value>(&body_text) {
                if let Some(err_msg) = extract_json_error_message(&val) {
                    return ProviderTestReport {
                        ok: false,
                        protocol,
                        endpoint_url: url,
                        model: Some(target_model),
                        status_code: Some(code),
                        latency_ms,
                        reply_preview: None,
                        discovered_models,
                        error: Some(err_msg),
                    };
                }
                let preview = extract_json_reply_preview(&val);
                return ProviderTestReport {
                    ok: true,
                    protocol,
                    endpoint_url: url,
                    model: Some(target_model),
                    status_code: Some(code),
                    latency_ms,
                    reply_preview: preview,
                    discovered_models,
                    error: None,
                };
            }
            return ProviderTestReport {
                ok: false,
                protocol,
                endpoint_url: url,
                model: Some(target_model),
                status_code: Some(code),
                latency_ms,
                reply_preview: None,
                discovered_models,
                error: Some("上游返回了无法解析的 JSON 响应".to_owned()),
            };
        }

        let mut stream = response.bytes_stream();
        let mut decoder = SseDecoder::new(protocol, &route.upstream_model, &route.provider_id);
        let mut raw_buf = Vec::new();
        while let Some(chunk_res) = match tokio::time::timeout(
            PROVIDER_TEST_TIMEOUT.saturating_sub(started.elapsed()),
            stream.next(),
        )
        .await
        {
            Ok(item) => item,
            Err(_) => {
                return ProviderTestReport {
                    ok: false,
                    protocol,
                    endpoint_url: url,
                    model: Some(target_model),
                    status_code: Some(code),
                    latency_ms: started.elapsed().as_millis() as u64,
                    reply_preview: None,
                    discovered_models,
                    error: Some(format!(
                        "测试请求超时（>{}s）",
                        PROVIDER_TEST_TIMEOUT.as_secs()
                    )),
                };
            }
        } {
            match chunk_res {
                Ok(bytes) => {
                    if raw_buf.len() < 16 * 1024 {
                        let take = (16 * 1024 - raw_buf.len()).min(bytes.len());
                        raw_buf.extend_from_slice(&bytes[..take]);
                    }
                    let _ = decoder.push(&bytes);
                }
                Err(err) => {
                    return ProviderTestReport {
                        ok: false,
                        protocol,
                        endpoint_url: url,
                        model: Some(target_model),
                        status_code: Some(code),
                        latency_ms: started.elapsed().as_millis() as u64,
                        reply_preview: None,
                        discovered_models,
                        error: Some(transport_message(&err)),
                    };
                }
            }
        }

        let latency_ms = started.elapsed().as_millis() as u64;
        let (_tail, completion, stream_err) = decoder.finish();
        if let Some(err) = stream_err {
            return ProviderTestReport {
                ok: false,
                protocol,
                endpoint_url: url,
                model: Some(target_model),
                status_code: Some(code),
                latency_ms,
                reply_preview: None,
                discovered_models,
                error: Some(err),
            };
        }

        let preview = truncate_preview(if !completion.content.trim().is_empty() {
            completion.content.trim()
        } else {
            completion.thinking.trim()
        })
        .or_else(|| {
            let text = String::from_utf8_lossy(&raw_buf);
            serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|val| extract_json_reply_preview(&val))
        });

        ProviderTestReport {
            ok: true,
            protocol,
            endpoint_url: url,
            model: Some(target_model),
            status_code: Some(code),
            latency_ms,
            reply_preview: preview,
            discovered_models,
            error: None,
        }
    }

    pub async fn resolve(&self, requested_model: &str) -> Result<ModelRoute, LlmError> {
        let default = self.default_model();
        let model_id = if requested_model.trim().is_empty() {
            default.as_str()
        } else {
            requested_model.trim()
        };
        if model_id.is_empty() {
            return Err(LlmError::ModelNotFound("<default>".into()));
        }

        if let Some(ref store) = self.store {
            if let Some(route) = store.resolve_route(model_id)? {
                return Ok(route);
            }
        }
        if let Some(route) = self.memory_routes.load().get(model_id).cloned() {
            return Ok(route);
        }
        if let Some(route) = self.discovered_routes.load().get(model_id).cloned() {
            return Ok(route);
        }

        let never_scanned = self
            .discovered_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none();
        if never_scanned {
            let scanned = self.scan_upstream_models(false).await;
            if let Some(route) = scanned.get(model_id).cloned() {
                return Ok(route);
            }
        }

        Err(LlmError::ModelNotFound(model_id.to_owned()))
    }

    async fn resolve_candidates(&self, requested_model: &str) -> Result<Vec<ModelRoute>, LlmError> {
        let primary = self.resolve(requested_model).await?;
        let mut candidates = vec![primary];
        let mut seen_models: Vec<String> = vec![candidates[0].model_id.clone()];

        if let Some(raw) = first_env(&[
            "ASTMORA_NEXT_LLM_FALLBACK_MODELS",
            "ASTMORA_LLM_FALLBACK_MODELS",
        ]) {
            for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if seen_models.iter().any(|m| m == part) {
                    continue;
                }
                if let Ok(route) = self.resolve(part).await {
                    seen_models.push(route.model_id.clone());
                    candidates.push(route);
                }
            }
        }

        let auto_failover = first_env(&[
            "ASTMORA_NEXT_LLM_AUTO_FAILOVER",
            "ASTMORA_LLM_AUTO_FAILOVER",
        ])
        .map(|v| {
            !matches!(
                v.to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "no" | "disabled"
            )
        })
        .unwrap_or(true);

        if auto_failover {
            let mut pool: Vec<ModelRoute> = Vec::new();
            if let Some(ref store) = self.store {
                if let Ok(routes) = store.list_enabled_routes() {
                    pool.extend(routes);
                }
            }
            pool.extend(self.memory_routes.load().values().cloned());

            let mut used_providers: Vec<String> =
                candidates.iter().map(|r| r.provider_id.clone()).collect();
            let mut used_bases: Vec<String> = candidates
                .iter()
                .map(|r| r.base_url.trim_end_matches('/').to_owned())
                .collect();

            let mut added = 0usize;
            for route in pool {
                if added >= 2 {
                    break;
                }
                let base_norm = route.base_url.trim_end_matches('/').to_owned();
                if seen_models.iter().any(|m| m == &route.model_id)
                    || used_providers.iter().any(|p| p == &route.provider_id)
                    || used_bases.iter().any(|b| b == &base_norm)
                {
                    continue;
                }
                seen_models.push(route.model_id.clone());
                used_providers.push(route.provider_id.clone());
                used_bases.push(base_norm);
                candidates.push(route);
                added += 1;
            }
        }

        Ok(candidates)
    }

    /// Task #81: ordered failover plan for `requested_model` under capability
    /// groups. Returns candidate routes plus per-candidate group attribution.
    ///
    /// Ordering (same-group-first):
    /// 1. The primary route itself.
    /// 2. Remaining members of the primary's capability group, in stored order
    ///    (in-group priority), skipping candidates that cannot satisfy the
    ///    request's required capabilities (vision / tools guard).
    /// 3. Only when the group's policy opts in: the explicitly chained
    ///    `fallback_group` members, then the legacy env
    ///    `ASTMORA_LLM_FALLBACK_MODELS` list (untouched default policy
    ///    `same_group_only` stops after step 2 — no silent cross-tier drop).
    /// 4. When the primary is NOT in any group, legacy behavior is preserved
    ///    exactly (env fallbacks + auto-discovered distinct-host routes).
    async fn resolve_grouped_candidates(
        &self,
        requested_model: &str,
        req: &CompletionRequest,
    ) -> Result<GroupedCandidatePlan, LlmError> {
        let primary = self.resolve(requested_model).await?;
        let groups: Vec<ModelGroupConfig> = self
            .store
            .as_ref()
            .and_then(|s| s.list_model_groups().ok())
            .unwrap_or_default();
        let primary_group = find_group_of_model(&groups, &primary.model_id);

        let requires_vision = req.messages.iter().any(|m| !m.images.is_empty());
        let requires_tools = !req.tools.is_empty();

        // Un-grouped primary: preserve legacy ordering & zero group semantics.
        let Some(group) = primary_group else {
            let legacy = self.resolve_candidates(requested_model).await?;
            return Ok(GroupedCandidatePlan {
                candidates: legacy,
                group_of: HashMap::new(),
                primary_group_id: None,
            });
        };

        let mut candidates: Vec<ModelRoute> = vec![primary.clone()];
        let mut group_of: HashMap<String, String> = HashMap::new();
        group_of.insert(primary.model_id.clone(), group.id.clone());
        let mut seen_models: Vec<String> = vec![primary.model_id.clone()];

        // Step 1: in-group members (same-group-first), capability-guarded.
        for member in &group.members {
            if member == &primary.model_id
                || seen_models.iter().any(|m| m == member)
                || !route_supports_request(
                    &groups,
                    &group.id,
                    member,
                    requires_vision,
                    requires_tools,
                )
            {
                continue;
            }
            if let Ok(route) = self.resolve(member).await {
                seen_models.push(route.model_id.clone());
                group_of.insert(route.model_id.clone(), group.id.clone());
                candidates.push(route);
            }
        }

        // Step 2: opted-in escalation beyond the group.
        match group.fallback_policy {
            FallbackPolicy::SameGroupOnly => {}
            FallbackPolicy::FallbackGroup => {
                if !group.fallback_group.trim().is_empty() {
                    if let Some(chained) = groups
                        .iter()
                        .find(|g| g.enabled && g.id == group.fallback_group.trim())
                    {
                        for member in &chained.members {
                            if seen_models.iter().any(|m| m == member)
                                || !route_supports_request(
                                    &groups,
                                    &chained.id,
                                    member,
                                    requires_vision,
                                    requires_tools,
                                )
                            {
                                continue;
                            }
                            if let Ok(route) = self.resolve(member).await {
                                seen_models.push(route.model_id.clone());
                                group_of.insert(route.model_id.clone(), chained.id.clone());
                                candidates.push(route);
                            }
                        }
                    }
                }
            }
            FallbackPolicy::AllowCrossGroup => {
                // Legacy env fallback models, capability-guarded, as tail.
                if let Some(raw) = first_env(&[
                    "ASTMORA_NEXT_LLM_FALLBACK_MODELS",
                    "ASTMORA_LLM_FALLBACK_MODELS",
                ]) {
                    for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        if seen_models.iter().any(|m| m == part)
                            || !route_supports_request(
                                &groups,
                                "",
                                part,
                                requires_vision,
                                requires_tools,
                            )
                        {
                            continue;
                        }
                        if let Ok(route) = self.resolve(part).await {
                            seen_models.push(route.model_id.clone());
                            candidates.push(route);
                        }
                    }
                }
            }
        }

        Ok(GroupedCandidatePlan {
            candidates,
            group_of,
            primary_group_id: Some(group.id.clone()),
        })
    }

    fn check_circuit(&self, provider_id: &str) -> Result<(), LlmError> {
        if let Some(h) = self.health.load().get(provider_id) {
            if h.is_open() {
                let remaining = h.remaining_cooldown_secs();
                let retry_at = Utc::now() + chrono::Duration::seconds(remaining.max(1));
                return Err(LlmError::CircuitOpen(format!(
                    "{provider_id} (opened_at={}, remaining_cooldown_secs={remaining}, retry_after={}; wait and retry or fail over)",
                    h.opened_at.map(|t| t.to_rfc3339()).unwrap_or_default(),
                    retry_at.to_rfc3339()
                )));
            }
        }
        Ok(())
    }

    fn mark_success(&self, provider_id: &str) {
        let id = provider_id.to_owned();
        self.health.rcu(|current| {
            let mut next = HashMap::clone(current);
            next.entry(id.clone()).or_default().record_success();
            next
        });
    }

    fn mark_failure(&self, provider_id: &str) {
        let id = provider_id.to_owned();
        self.health.rcu(|current| {
            let mut next = HashMap::clone(current);
            next.entry(id.clone()).or_default().record_failure();
            next
        });
    }

    /// Record a transport failure in the provider circuit-breaker health map,
    /// EXCEPT network-class, upstream-router-class, and quota/billing-class
    /// failures. A gateway host being powered off (network-class), its backing
    /// upstreams being momentarily down (502 router_error / 503 overloaded —
    /// task #31), or the provider account being out of budget (MiniMax 2056
    /// Token Plan cap — task #62) are all infra/account outages, not
    /// model/provider defects: counting them lets one blip trip breakers for
    /// every agent routing through that provider.
    fn mark_failure_excluding_network(&self, provider_id: &str, error: &LlmError) {
        if error.is_network_class() {
            tracing::warn!(
                provider_id = provider_id,
                error = %error,
                "network-class LLM failure; exempting provider circuit-breaker count"
            );
            return;
        }
        if error.is_upstream_class() {
            tracing::warn!(
                provider_id = provider_id,
                error = %error,
                "upstream-router-class LLM failure; exempting provider circuit-breaker count"
            );
            return;
        }
        if error.is_quota_billing_class() {
            // Task #62: quota/billing exhaustion (e.g. MiniMax 2056 Token Plan
            // cap) is an account-level condition. It MUST NOT open the
            // provider circuit breaker (③ 计费类错误不得并入网关健康统计):
            // the breaker semantics mean "this provider/gateway is unhealthy",
            // while quota exhaustion means "switch model or top up the plan".
            tracing::warn!(
                provider_id = provider_id,
                error = %error,
                "quota/billing-class LLM failure; exempting provider circuit-breaker count (switch to a backup model instead)"
            );
            return;
        }
        self.mark_failure(provider_id);
    }

    fn log_call(&self, entry: CallLogEntry) {
        if let Some(ref tx) = self.log_tx {
            let _ = tx.try_send(entry);
        }
    }

    /// Task #81: `log_call` with failover observability stamped on
    /// (`requested_model` / `actual_model` / `capability_group` /
    /// `failover_reason`).
    fn log_call_ctx(
        &self,
        mut entry: CallLogEntry,
        ctx: &FailoverLogContext,
        serving_model_id: &str,
    ) {
        ctx.apply(&mut entry, serving_model_id);
        self.log_call(entry);
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_route_stream_request(
        &self,
        route: &ModelRoute,
        protocol: Protocol,
        url: &str,
        payload: &Value,
        header_timeout: Duration,
        window_id: Option<&str>,
        cancel: &mut Option<&mut watch::Receiver<bool>>,
    ) -> Result<Result<reqwest::Response, (u16, String)>, LlmError> {
        let max_body_retries = llm_max_retries().min(MAX_TRANSIENT_HTTP_BODY_RETRIES);
        for body_attempt in 0..=max_body_retries {
            let http_req = apply_route_auth_and_headers(
                self.http
                    .post(url)
                    .header("Accept", "text/event-stream")
                    .header("Content-Type", "application/json")
                    .json(payload),
                route,
                protocol,
            );
            let response = send_for_stream_with_timeouts(
                http_req,
                cancel.as_deref_mut(),
                llm_max_retries(),
                Duration::from_secs(1),
                header_timeout,
                MAX_HEADER_STALL_RETRIES,
            )
            .await?;
            if response.status().is_success() {
                return Ok(Ok(response));
            }
            let code = response.status().as_u16();
            let retry_after = parse_retry_after_secs(response.headers());
            let body_text = response.text().await.unwrap_or_default();
            let snippet: String = body_text.chars().take(2048).collect();
            // Only body-retry HTTP 400/500 here; 408/429/502/503/504/529 already completed
            // their full transport retry budget inside `send_for_stream_with_timeouts`.
            let body_retry_eligible =
                matches!(code, 400 | 500) && is_retryable_http_body(code, &snippet);
            if body_retry_eligible && body_attempt < max_body_retries {
                let delay = retry_backoff_delay_with_jitter(
                    body_attempt,
                    Duration::from_secs(1),
                    retry_after,
                    window_retry_jitter_ms(window_id, body_attempt),
                );
                tracing::warn!(
                    model_id = %route.model_id,
                    http_status = code,
                    attempt = body_attempt + 1,
                    max_retries = max_body_retries,
                    backoff_ms = delay.as_millis() as u64,
                    error = %snippet,
                    "LLM upstream returned transient quota/overload HTTP error; backing off before retry"
                );
                sleep_with_cancel(delay, cancel.as_deref_mut()).await?;
                continue;
            }
            return Ok(Err((code, snippet)));
        }
        unreachable!("loop returns on final attempt")
    }
}

#[async_trait]
impl LlmClient for ApiLlmClient {
    fn routable_gateway_urls(&self) -> Vec<String> {
        self.gateway_url_snapshot()
    }

    async fn catalog_models(&self, force_refresh: bool) -> Vec<ModelConfig> {
        let mut by_id: BTreeMap<String, ModelConfig> = BTreeMap::new();

        if let Some(ref store) = self.store {
            if let Ok(db_models) = store.list_models() {
                for model in db_models.into_iter().filter(|m| m.enabled) {
                    by_id.entry(model.id.clone()).or_insert(model);
                }
            }
        }

        for route in self.memory_routes.load().values() {
            by_id
                .entry(route.model_id.clone())
                .or_insert_with(|| ModelConfig {
                    id: route.model_id.clone(),
                    provider_id: route.provider_id.clone(),
                    upstream_model: route.upstream_model.clone(),
                    protocol: route.protocol,
                    endpoint_path: route.endpoint_path.clone(),
                    context_tokens: route.context_tokens,
                    enabled: true,
                });
        }

        let scanned = self.scan_upstream_models(force_refresh).await;
        for route in scanned.into_values() {
            by_id
                .entry(route.model_id.clone())
                .or_insert_with(|| ModelConfig {
                    id: route.model_id,
                    provider_id: route.provider_id,
                    upstream_model: route.upstream_model,
                    protocol: route.protocol,
                    endpoint_path: route.endpoint_path,
                    context_tokens: route.context_tokens,
                    enabled: true,
                });
        }

        by_id.into_values().collect()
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

impl ApiLlmClient {
    async fn complete_inner(
        &self,
        req: CompletionRequest,
        response_format: Option<ResponseFormat>,
        events: Option<EventSink>,
        mut cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        if is_cancelled(cancel.as_deref()) {
            return Err(LlmError::Cancelled);
        }

        // Task #81: same-group-first failover plan. When the requested model
        // belongs to a capability group, candidates are ordered by in-group
        // priority and cross-tier degradation is policy-gated; un-grouped
        // models keep the exact legacy ordering.
        let plan = self.resolve_grouped_candidates(&req.model, &req).await?;
        let candidates = plan.candidates;
        let mut failover_ctx = FailoverLogContext {
            requested_model: req.model.trim().to_owned(),
            group_of: plan.group_of,
            primary_group_id: plan.primary_group_id,
            failover_reason: None,
        };
        let mut last_error: Option<LlmError> = None;
        let mut connected: Option<(ModelRoute, Protocol, Value, Instant, reqwest::Response)> = None;
        let mut circuit_retried = false;
        // Task #81: llm_health quota_exhausted_1h pre-check — models whose
        // trailing hour is exclusively quota/billing errors can never recover
        // by retrying; skip them as failover candidates (but still attempt the
        // *requested* model itself so a fresh quota top-up is honored).
        let quota_exhausted = self.quota_exhausted_models_1h();

        for (idx, route) in candidates.iter().enumerate() {
            let has_backup = idx + 1 < candidates.len();
            if idx > 0
                && !quota_exhausted.is_empty()
                && quota_exhausted.contains(&route.model_id)
            {
                tracing::warn!(
                    skip_model = %route.model_id,
                    next_model = candidates.get(idx + 1).map(|c| c.model_id.as_str()).unwrap_or_default(),
                    "LLM candidate skipped: llm_health quota_exhausted_1h (same-group failover)"
                );
                if failover_ctx.primary_group_id.is_some() {
                    failover_ctx.failover_reason =
                        Some("same_group_failover:skipped_quota_exhausted_1h".to_owned());
                }
                last_error = Some(LlmError::CircuitOpen(format!(
                    "{}: llm_health quota_exhausted_1h; switching to a same-group backup model or topping up the plan",
                    route.model_id
                )));
                continue;
            }
            if let Err(err) = self.check_circuit(&route.provider_id) {
                if has_backup {
                    if failover_ctx.primary_group_id.is_some() {
                        failover_ctx.failover_reason =
                            Some("same_group_failover:provider_circuit_open".to_owned());
                    }
                    tracing::warn!(
                        from_model = %route.model_id,
                        from_provider = %route.provider_id,
                        next_model = %candidates[idx + 1].model_id,
                        "LLM provider circuit open; failing over to backup route"
                    );
                    last_error = Some(err);
                    continue;
                }
                // Task #31: sole-candidate route with an open breaker — one
                // jittered backoff retry bounded by the remaining cooldown
                // window, so in-flight lanes survive transient upstream blips
                // instead of recording an immediate hard failure.
                let remaining = {
                    self.health
                        .load()
                        .get(&route.provider_id)
                        .map(|h| h.remaining_cooldown_secs())
                        .unwrap_or(0)
                };
                if !circuit_retried && remaining > 0 {
                    circuit_retried = true;
                    let jitter = window_retry_jitter_ms(req.window_id.as_deref(), 1);
                    let backoff = retry_backoff_delay_with_jitter(
                        1,
                        Duration::from_secs(1.min(remaining.max(1) as u64)),
                        None,
                        jitter,
                    )
                    .min(Duration::from_secs(remaining.max(1) as u64));
                    tracing::warn!(
                        provider_id = %route.provider_id,
                        remaining_cooldown_secs = remaining,
                        backoff_ms = backoff.as_millis() as u64,
                        "sole-route circuit open; backing off within cooldown before one retry"
                    );
                    if let Err(cancel_err) = sleep_with_cancel(backoff, cancel.as_deref_mut()).await
                    {
                        return Err(cancel_err);
                    }
                    self.check_circuit(&route.provider_id)?;
                } else {
                    return Err(err);
                }
            }

            let (protocol, payload) =
                build_upstream_payload_with_format(route, &req, response_format.as_ref());
            let url = route.url(protocol);
            let started = Instant::now();
            let logged_req = sanitize_log_payload(&payload);
            // Health gate: one-shot TCP reachability pre-probe (sub-second on
            // hard-fail signatures like `No route to host` / `Connection
            // refused`). When the primary LAN gateway host is offline, skip
            // the minutes-long retry ladder and fail over to the next route
            // immediately; the probe failure is network-class
            // (`LlmError::Unreachable`) so upstream consumers exempt circuit
            // breakers instead of amplifying a transient infra outage into a
            // model-attributed failure.
            if let Err(probe_err) = probe_gateway_reachable(&url).await {
                let probe_msg = probe_err.to_string();
                tracing::warn!(
                    from_model = %route.model_id,
                    from_provider = %route.provider_id,
                    next_model = candidates.get(idx + 1).map(|c| c.model_id.as_str()).unwrap_or_default(),
                    error = %probe_msg,
                    "LLM gateway unreachable (TCP pre-probe); failing over without retry ladder"
                );
                self.log_call_ctx(CallLogEntry {
                    agent_id: req.agent_id.clone(),
                    window_id: req.window_id.clone(),
                    model_id: route.model_id.clone(),
                    provider_id: route.provider_id.clone(),
                    latency_ms: started.elapsed().as_millis() as u64,
                    status: "unreachable".into(),
                    error_message: Some(probe_msg.clone()),
                    request_body: None,
                    response_body: None,
                    ..Default::default()
                }, &failover_ctx, &route.model_id);
                // Network-class failure: do NOT mark_failure (circuit breaker
                // exemption); always allow failover to the next candidate.
                if failover_ctx.primary_group_id.is_some() {
                    failover_ctx.failover_reason =
                        Some("same_group_failover:gateway_unreachable".to_owned());
                }
                last_error = Some(probe_err);
                continue;
            }

            let header_timeout = self.stall_timeout.min(HEADER_TIMEOUT);
            let response = match self
                .send_route_stream_request(
                    route,
                    protocol,
                    &url,
                    &payload,
                    header_timeout,
                    req.window_id.as_deref(),
                    &mut cancel,
                )
                .await
            {
                Ok(Ok(resp)) => resp,
                Ok(Err((code, snippet))) => {
                    let classified = LlmError::UpstreamHttp(code, snippet.clone());
                    self.mark_failure_excluding_network(&route.provider_id, &classified);
                    self.log_call_ctx(CallLogEntry {
                        agent_id: req.agent_id.clone(),
                        window_id: req.window_id.clone(),
                        model_id: route.model_id.clone(),
                        provider_id: route.provider_id.clone(),
                        latency_ms: started.elapsed().as_millis() as u64,
                        status: "error".into(),
                        error_message: Some(format!("HTTP {code}: {snippet}")),
                        request_body: Some(logged_req.clone()),
                        response_body: Some(json!({ "raw": snippet })),
                        ..Default::default()
                    }, &failover_ctx, &route.model_id);
                    let classified = LlmError::UpstreamHttp(code, snippet.clone());
                    // Task #81: quota/billing (2056/402), 429 and 5xx are
                    // transferable conditions — when the route sits in a
                    // capability group, the next in-group healthy member is
                    // tried before anything weaker.
                    let failover_eligible = is_failover_eligible_error(&classified)
                        || is_retryable_http_body(code, &snippet)
                        || (500..=599).contains(&code)
                        || (idx > 0 && matches!(code, 401..=404));
                    if has_backup && failover_eligible {
                        if failover_ctx.primary_group_id.is_some() {
                            failover_ctx.failover_reason = Some(format!(
                                "same_group_failover:http_{code}"
                            ));
                        }
                        tracing::warn!(
                            from_model = %route.model_id,
                            next_model = %candidates[idx + 1].model_id,
                            http_status = code,
                            "LLM route returned retryable HTTP error; failing over"
                        );
                        last_error = Some(classified);
                        continue;
                    }
                    return Err(classified);
                }
                Err(LlmError::Cancelled) => return Err(LlmError::Cancelled),
                Err(error) => {
                    self.mark_failure_excluding_network(&route.provider_id, &error);
                    let msg = error.to_string();
                    self.log_call_ctx(CallLogEntry {
                        agent_id: req.agent_id.clone(),
                        window_id: req.window_id.clone(),
                        model_id: route.model_id.clone(),
                        provider_id: route.provider_id.clone(),
                        latency_ms: started.elapsed().as_millis() as u64,
                        status: "error".into(),
                        error_message: Some(msg.clone()),
                        request_body: Some(logged_req.clone()),
                        ..Default::default()
                    }, &failover_ctx, &route.model_id);
                    if has_backup {
                        if failover_ctx.primary_group_id.is_some() {
                            failover_ctx.failover_reason =
                                Some("same_group_failover:pre_stream_error".to_owned());
                        }
                        tracing::warn!(
                            from_model = %route.model_id,
                            next_model = %candidates[idx + 1].model_id,
                            error = %msg,
                            "LLM primary route failed before stream; failing over"
                        );
                        last_error = Some(LlmError::StreamError(msg));
                        continue;
                    }
                    return Err(LlmError::StreamError(msg));
                }
            };

            connected = Some((route.clone(), protocol, payload, started, response));
            break;
        }

        let Some((route, protocol, payload, started, mut response)) = connected else {
            return Err(last_error.unwrap_or_else(|| LlmError::ModelNotFound(req.model.clone())));
        };
        let logged_req = sanitize_log_payload(&payload);

        let budget = llm_timeout();
        let max_stream_retries = llm_stream_retries();
        let header_timeout = self.stall_timeout.min(HEADER_TIMEOUT);
        let url = route.url(protocol);
        let mut stream_attempt = 0usize;

        let (completion, stream_error) = loop {
            let mut stream = response.bytes_stream();
            let mut decoder = SseDecoder::new(protocol, &route.upstream_model, &route.provider_id);
            let mut emitted_content = false;
            let mut mid_stream_failure: Option<(&'static str, String)> = None;
            let mut last_progress = Instant::now();
            let mut prev_progress_ticks = 0u64;

            loop {
                if is_cancelled(cancel.as_deref()) {
                    self.log_call_ctx(CallLogEntry {
                        agent_id: req.agent_id.clone(),
                        window_id: req.window_id.clone(),
                        model_id: route.model_id.clone(),
                        provider_id: route.provider_id.clone(),
                        latency_ms: started.elapsed().as_millis() as u64,
                        status: "cancelled".into(),
                        error_message: Some("cancelled by caller".into()),
                        request_body: Some(logged_req.clone()),
                        ..Default::default()
                    }, &failover_ctx, &route.model_id);
                    return Err(LlmError::Cancelled);
                }

                let budget_rem = budget.saturating_sub(started.elapsed());
                if budget_rem.is_zero() {
                    let msg = format!("model stream exceeded {}s", budget.as_secs());
                    self.mark_failure(&route.provider_id);
                    self.log_call_ctx(CallLogEntry {
                        agent_id: req.agent_id.clone(),
                        window_id: req.window_id.clone(),
                        model_id: route.model_id.clone(),
                        provider_id: route.provider_id.clone(),
                        latency_ms: started.elapsed().as_millis() as u64,
                        status: "timeout".into(),
                        error_message: Some(msg.clone()),
                        request_body: Some(logged_req.clone()),
                        ..Default::default()
                    }, &failover_ctx, &route.model_id);
                    return Err(LlmError::StreamError(msg));
                }
                let idle_rem = self.stall_timeout.saturating_sub(last_progress.elapsed());
                if idle_rem.is_zero() {
                    mid_stream_failure = Some((
                        "timeout",
                        "stream stalled (no semantic progress)".to_owned(),
                    ));
                    break;
                }
                let wait = budget_rem.min(idle_rem);

                let next_chunk = match cancel.as_deref_mut() {
                    Some(rx) => {
                        tokio::select! {
                            biased;
                            () = wait_cancel(rx) => {
                                self.log_call_ctx(CallLogEntry {
                                    agent_id: req.agent_id.clone(),
                                    window_id: req.window_id.clone(),
                                    model_id: route.model_id.clone(),
                                    provider_id: route.provider_id.clone(),
                                    latency_ms: started.elapsed().as_millis() as u64,
                                    status: "cancelled".into(),
                                    error_message: Some("cancelled mid-stream".into()),
                                    request_body: Some(logged_req.clone()),
                                    ..Default::default()
                                }, &failover_ctx, &route.model_id);
                                return Err(LlmError::Cancelled);
                            }
                            res = tokio::time::timeout(wait, stream.next()) => res,
                        }
                    }
                    None => tokio::time::timeout(wait, stream.next()).await,
                };

                let chunk = match next_chunk {
                    Ok(Some(Ok(bytes))) => bytes,
                    Ok(Some(Err(err))) => {
                        mid_stream_failure = Some(("error", transport_message(&err)));
                        break;
                    }
                    Ok(None) => break,
                    Err(_) => {
                        let msg = if started.elapsed() >= budget || budget_rem < idle_rem {
                            format!("model stream exceeded {}s", budget.as_secs())
                        } else {
                            "stream stalled (no semantic progress)".to_owned()
                        };
                        mid_stream_failure = Some(("timeout", msg));
                        break;
                    }
                };

                let decoded = decoder.push(&chunk);
                let ticks = decoder.progress_ticks();
                if ticks > prev_progress_ticks {
                    prev_progress_ticks = ticks;
                    last_progress = Instant::now();
                }
                for ev in decoded {
                    if matches!(ev, LlmStreamEvent::ContentDelta(ref s) if !s.is_empty()) {
                        emitted_content = true;
                    }
                    if let Some(ref sink) = events {
                        let _ = sink.send(ev);
                    }
                }
            }

            // A ceiling-terminated truncation (vendor hit `max_output_tokens`, emitted its normal
            // terminal marker, and cut the tool-call JSON) must NOT be retried here: resending the
            // identical capped payload just burns the retry budget before `turn_loop` can escalate
            // `max_output_tokens`. Only genuine network EOF disconnects (no terminal marker) retry.
            let mut terminal_tool_truncation = false;
            if mid_stream_failure.is_none() {
                if let Some(reason) = decoder.incomplete_stream_reason() {
                    terminal_tool_truncation = decoder.saw_terminal_event()
                        && reason.contains("truncated tool call arguments JSON");
                    mid_stream_failure = Some(("error", reason.to_owned()));
                }
            }

            if let Some((status_label, msg)) = mid_stream_failure {
                let has_streamed_visible_text = emitted_content && events.is_some();
                let can_retry_stream = !has_streamed_visible_text
                    && !terminal_tool_truncation
                    && stream_attempt < max_stream_retries
                    && started.elapsed() < budget;
                if can_retry_stream {
                    let delay = retry_backoff_delay_with_jitter(
                        stream_attempt,
                        Duration::from_secs(1),
                        None,
                        window_retry_jitter_ms(req.window_id.as_deref(), stream_attempt),
                    );
                    tracing::warn!(
                        model_id = %route.model_id,
                        stream_attempt = stream_attempt + 1,
                        max_stream_retries,
                        backoff_ms = delay.as_millis() as u64,
                        error = %msg,
                        "LLM stream interrupted before tool execution; reconnecting cleanly"
                    );
                    sleep_with_cancel(delay, cancel.as_deref_mut()).await?;

                    let retry_resp = match self
                        .send_route_stream_request(
                            &route,
                            protocol,
                            &url,
                            &payload,
                            header_timeout,
                            req.window_id.as_deref(),
                            &mut cancel,
                        )
                        .await
                    {
                        Ok(Ok(r)) => r,
                        Ok(Err((code, snippet))) => {
                            let classified = LlmError::UpstreamHttp(code, snippet.clone());
                            self.mark_failure_excluding_network(&route.provider_id, &classified);
                            self.log_call_ctx(CallLogEntry {
                                agent_id: req.agent_id.clone(),
                                window_id: req.window_id.clone(),
                                model_id: route.model_id.clone(),
                                provider_id: route.provider_id.clone(),
                                latency_ms: started.elapsed().as_millis() as u64,
                                status: "error".into(),
                                error_message: Some(format!("HTTP {code}: {snippet}")),
                                request_body: Some(logged_req.clone()),
                                response_body: Some(json!({ "raw": snippet })),
                                ..Default::default()
                            }, &failover_ctx, &route.model_id);
                            return Err(LlmError::UpstreamHttp(code, snippet));
                        }
                        Err(LlmError::Cancelled) => return Err(LlmError::Cancelled),
                        Err(err) => {
                            let err_msg = err.to_string();
                            self.mark_failure_excluding_network(&route.provider_id, &err);
                            self.log_call_ctx(CallLogEntry {
                                agent_id: req.agent_id.clone(),
                                window_id: req.window_id.clone(),
                                model_id: route.model_id.clone(),
                                provider_id: route.provider_id.clone(),
                                latency_ms: started.elapsed().as_millis() as u64,
                                status: "error".into(),
                                error_message: Some(err_msg.clone()),
                                request_body: Some(logged_req.clone()),
                                ..Default::default()
                            }, &failover_ctx, &route.model_id);
                            return Err(LlmError::StreamError(err_msg));
                        }
                    };
                    stream_attempt += 1;
                    response = retry_resp;
                    continue;
                }

                let classified = LlmError::StreamError(msg.clone());
                self.mark_failure_excluding_network(&route.provider_id, &classified);
                self.log_call_ctx(CallLogEntry {
                    agent_id: req.agent_id.clone(),
                    window_id: req.window_id.clone(),
                    model_id: route.model_id.clone(),
                    provider_id: route.provider_id.clone(),
                    latency_ms: started.elapsed().as_millis() as u64,
                    status: status_label.into(),
                    error_message: Some(msg.clone()),
                    request_body: Some(logged_req.clone()),
                    ..Default::default()
                }, &failover_ctx, &route.model_id);
                return Err(LlmError::StreamError(msg));
            }

            let (tail_events, completion, error) = decoder.finish();
            if let Some(ref sink) = events {
                for ev in tail_events {
                    let _ = sink.send(ev);
                }
            }
            break (completion, error);
        };
        let error = stream_error;
        if let Some(error) = error {
            let classified = LlmError::StreamError(error.clone());
            self.mark_failure_excluding_network(&route.provider_id, &classified);
            self.log_call_ctx(CallLogEntry {
                agent_id: req.agent_id.clone(),
                window_id: req.window_id.clone(),
                model_id: route.model_id.clone(),
                provider_id: route.provider_id.clone(),
                prompt_tokens: completion.usage.as_ref().map(|u| u.prompt_tokens),
                completion_tokens: completion.usage.as_ref().map(|u| u.completion_tokens),
                cached_tokens: completion.usage.as_ref().and_then(|u| u.cached_tokens),
                cache_creation_tokens: completion.cache_creation_tokens,
                reasoning_tokens: completion.usage.as_ref().and_then(|u| u.reasoning_tokens),
                latency_ms: started.elapsed().as_millis() as u64,
                status: "error".into(),
                error_message: Some(error.clone()),
                request_body: Some(logged_req),
                response_body: None,
                ..Default::default()
            }, &failover_ctx, &route.model_id);
            return Err(LlmError::StreamError(error));
        }

        self.mark_success(&route.provider_id);
        let logged_resp = serde_json::to_value(&completion)
            .ok()
            .map(|v| sanitize_log_payload(&v));
        let serving_model_id = route.model_id.clone();
        self.log_call_ctx(CallLogEntry {
            agent_id: req.agent_id,
            window_id: req.window_id,
            model_id: route.model_id,
            provider_id: route.provider_id,
            prompt_tokens: completion.usage.as_ref().map(|u| u.prompt_tokens),
            completion_tokens: completion.usage.as_ref().map(|u| u.completion_tokens),
            cached_tokens: completion.usage.as_ref().and_then(|u| u.cached_tokens),
            cache_creation_tokens: completion.cache_creation_tokens,
            reasoning_tokens: completion.usage.as_ref().and_then(|u| u.reasoning_tokens),
            latency_ms: started.elapsed().as_millis() as u64,
            status: "ok".into(),
            error_message: None,
            request_body: Some(logged_req),
            response_body: logged_resp,
            ..Default::default()
        }, &failover_ctx, &serving_model_id);

        Ok(completion)
    }
}

fn apply_route_auth_and_headers(
    mut req: reqwest::RequestBuilder,
    route: &ModelRoute,
    protocol: Protocol,
) -> reqwest::RequestBuilder {
    let key = route.api_key.trim();
    if !key.is_empty() {
        if protocol == Protocol::AnthropicMessages {
            req = req.header("x-api-key", key);
        } else {
            req = req.bearer_auth(key);
        }
    }
    let mut has_anthropic_version = false;
    if let Some(headers) = route.extra_headers.as_object() {
        for (k, v) in headers {
            if k.eq_ignore_ascii_case("anthropic-version") {
                has_anthropic_version = true;
            }
            if let Some(val) = v.as_str() {
                req = req.header(k, val);
            }
        }
    }
    if protocol == Protocol::AnthropicMessages && !has_anthropic_version {
        req = req.header("anthropic-version", "2023-06-01");
    }
    req
}

const MAX_LOG_BODY_BYTES: usize = 64 * 1024;

pub(crate) fn sanitize_log_payload(val: &Value) -> Value {
    let scrubbed = scrub_base64_in_value(val);
    let serialized = serde_json::to_string(&scrubbed).unwrap_or_default();
    if serialized.len() <= MAX_LOG_BODY_BYTES {
        return scrubbed;
    }
    let preview: String = serialized.chars().take(2048).collect();
    json!({
        "_truncated": true,
        "original_bytes": serialized.len(),
        "preview": preview,
    })
}

fn scrub_base64_in_value(val: &Value) -> Value {
    match val {
        Value::String(s) => {
            if s.starts_with("data:image/") && s.contains(";base64,") {
                Value::String(format!("[base64_image_omitted:{}B]", s.len()))
            } else {
                Value::String(s.clone())
            }
        }
        Value::Array(arr) => Value::Array(arr.iter().map(scrub_base64_in_value).collect()),
        Value::Object(map) => {
            let is_base64_source = map.get("type").and_then(Value::as_str) == Some("base64")
                && map.contains_key("data");
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                if is_base64_source && k == "data" {
                    if let Some(s) = v.as_str() {
                        out.insert(
                            k.clone(),
                            Value::String(format!("[base64_image_omitted:{}B]", s.len())),
                        );
                        continue;
                    }
                }
                out.insert(k.clone(), scrub_base64_in_value(v));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn first_env(keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn infer_protocol_from_url(endpoint: &str) -> Protocol {
    let trimmed = endpoint.trim_end_matches('/');
    if trimmed.ends_with("/responses") {
        Protocol::OpenAiResponses
    } else if trimmed.ends_with("/messages") {
        Protocol::AnthropicMessages
    } else {
        Protocol::OpenAiChat
    }
}

fn split_endpoint_url(endpoint: &str) -> (String, Option<String>) {
    let trimmed = endpoint.trim().trim_end_matches('/');
    for suffix in ["/v1/chat/completions", "/v1/responses", "/v1/messages"] {
        if let Some(base) = trimmed.strip_suffix(suffix) {
            return (
                base.trim_end_matches('/').to_owned(),
                Some(suffix.to_owned()),
            );
        }
    }
    for suffix in ["/chat/completions", "/responses", "/messages"] {
        if let Some(base) = trimmed.strip_suffix(suffix) {
            return (
                base.trim_end_matches('/').to_owned(),
                Some(suffix.to_owned()),
            );
        }
    }
    (trimmed.to_owned(), None)
}

fn upstream_models_url(base_url: &str) -> Option<String> {
    let trimmed = base_url
        .trim()
        .trim_end_matches('/')
        .trim_end_matches("/chat/completions")
        .trim_end_matches("/responses")
        .trim_end_matches("/messages")
        .trim_end_matches('/');
    if trimmed.is_empty() || (!trimmed.starts_with("http://") && !trimmed.starts_with("https://")) {
        return None;
    }
    if trimmed.ends_with("/models") {
        return Some(trimmed.to_owned());
    }
    let last_segment = trimmed.rsplit('/').next().unwrap_or("");
    if last_segment.starts_with('v')
        && last_segment.len() >= 2
        && last_segment[1..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
    {
        Some(format!("{trimmed}/models"))
    } else {
        Some(format!("{trimmed}/v1/models"))
    }
}

fn apply_provider_auth_and_headers(
    mut req: reqwest::RequestBuilder,
    ep: &ProviderConfig,
) -> reqwest::RequestBuilder {
    let key = ep.api_key.trim();
    if !key.is_empty() {
        if ep.default_protocol == Protocol::AnthropicMessages {
            req = req.header("x-api-key", key);
        } else {
            req = req.bearer_auth(key);
        }
    }
    let mut has_anthropic_version = false;
    if let Some(headers) = ep.extra_headers.as_object() {
        for (k, v) in headers {
            if k.eq_ignore_ascii_case("anthropic-version") {
                has_anthropic_version = true;
            }
            if let Some(val) = v.as_str() {
                req = req.header(k, val);
            }
        }
    }
    if ep.default_protocol == Protocol::AnthropicMessages && !has_anthropic_version {
        req = req.header("anthropic-version", "2023-06-01");
    }
    req
}

fn extract_upstream_model_ids(body: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let list = body
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| body.get("models").and_then(Value::as_array));
    if let Some(items) = list {
        for item in items {
            let id = item
                .as_str()
                .or_else(|| item.get("id").and_then(Value::as_str))
                .or_else(|| item.get("name").and_then(Value::as_str))
                .map(str::trim)
                .unwrap_or("");
            if !id.is_empty() && !id.contains('*') && seen.insert(id.to_owned()) {
                out.push(id.to_owned());
            }
        }
    }
    out.sort();
    out
}

fn pick_probe_model(model_ids: &[String]) -> Option<String> {
    const NON_CHAT_TOKENS: &[&str] = &[
        "embedding",
        "embed-",
        "whisper",
        "tts",
        "dall-e",
        "moderation",
        "rerank",
        "babbage",
        "davinci",
        "transcribe",
        "realtime",
        "sora",
        "image-",
        "audio-",
        "video-",
        "speech",
    ];
    model_ids
        .iter()
        .find(|id| {
            let lower = id.to_ascii_lowercase();
            !NON_CHAT_TOKENS.iter().any(|tok| lower.contains(tok))
        })
        .or_else(|| model_ids.first())
        .cloned()
}

fn summarize_http_error_body(body_text: &str) -> String {
    let trimmed = body_text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if let Some(msg) = extract_json_error_message(&val) {
            return truncate_preview(&msg).unwrap_or(msg);
        }
    }
    truncate_preview(trimmed).unwrap_or_default()
}

fn extract_json_error_message(val: &Value) -> Option<String> {
    if let Some(err) = val.get("error") {
        if let Some(msg) = err.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(msg.to_owned());
        }
        if let Some(msg) = err
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(msg.to_owned());
        }
    }
    val.get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn extract_json_reply_preview(val: &Value) -> Option<String> {
    if let Some(text) = val
        .get("output_text")
        .and_then(Value::as_str)
        .and_then(truncate_preview)
    {
        return Some(text);
    }
    if let Some(choices) = val.get("choices").and_then(Value::as_array) {
        for choice in choices {
            if let Some(content) = choice
                .pointer("/message/content")
                .and_then(Value::as_str)
                .and_then(truncate_preview)
            {
                return Some(content);
            }
        }
    }
    if let Some(outputs) = val.get("output").and_then(Value::as_array) {
        for item in outputs {
            if let Some(blocks) = item.get("content").and_then(Value::as_array) {
                for block in blocks {
                    if let Some(text) = block
                        .get("text")
                        .and_then(Value::as_str)
                        .and_then(truncate_preview)
                    {
                        return Some(text);
                    }
                }
            }
        }
    }
    if let Some(blocks) = val.get("content").and_then(Value::as_array) {
        for block in blocks {
            if let Some(text) = block
                .get("text")
                .and_then(Value::as_str)
                .and_then(truncate_preview)
            {
                return Some(text);
            }
        }
    }
    None
}

fn truncate_preview(raw: &str) -> Option<String> {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(160).collect();
    if chars.next().is_some() {
        Some(format!("{head}…"))
    } else {
        Some(head)
    }
}

async fn fetch_upstream_model_ids(
    http: &reqwest::Client,
    url: &str,
    ep: &ProviderConfig,
) -> Vec<String> {
    let req = apply_provider_auth_and_headers(
        http.get(url)
            .header("Accept", "application/json")
            .timeout(UPSTREAM_MODEL_SCAN_TIMEOUT),
        ep,
    );
    let Ok(resp) = req.send().await else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(body) = resp.json::<Value>().await else {
        return Vec::new();
    };
    extract_upstream_model_ids(&body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::error::is_router_error_text;
    use crate::llm::types::ModelGroupConfig;
    use crate::llm::types::LlmMessage;
    use axum::{
        body::Body,
        http::{HeaderMap, StatusCode},
        response::Response,
        routing::{get, post},
        Json, Router,
    };

    fn group_fixture(
        id: &str,
        members: &[&str],
        policy: FallbackPolicy,
        fallback_group: &str,
        tags: &[&str],
        enabled: bool,
    ) -> ModelGroupConfig {
        ModelGroupConfig {
            id: id.to_owned(),
            name: id.to_owned(),
            description: String::new(),
            members: members.iter().map(|m| m.to_string()).collect(),
            capability_tags: tags.iter().map(|t| t.to_string()).collect(),
            fallback_policy: policy,
            fallback_group: fallback_group.to_owned(),
            enabled,
        }
    }

    #[test]
    fn find_group_of_model_matches_enabled_membership_only() {
        // Task #81: same-group lookup — enabled membership wins, disabled and
        // non-member lookups return None (no cross-tier degradation by mistake).
        let groups = vec![
            group_fixture(
                "coding-strong",
                &["glm-4.7", "kimi-k2"],
                FallbackPolicy::SameGroupOnly,
                "",
                &[],
                true,
            ),
            group_fixture(
                "flagship-disabled",
                &["gpt-5.2"],
                FallbackPolicy::SameGroupOnly,
                "",
                &[],
                false,
            ),
        ];
        assert_eq!(
            find_group_of_model(&groups, "glm-4.7").map(|g| g.id.as_str()),
            Some("coding-strong")
        );
        assert!(find_group_of_model(&groups, "kimi-k2").is_some());
        assert!(find_group_of_model(&groups, "gpt-5.2").is_none());
        assert!(find_group_of_model(&groups, "unknown-model").is_none());
    }

    #[test]
    fn capability_guard_skips_known_lacking_models_and_fails_open_on_unknown() {
        // Task #81 ②: capability-consistency guard.
        let vision_group = group_fixture(
            "vision-tier",
            &["glm-4.6v"],
            FallbackPolicy::SameGroupOnly,
            "",
            &["vision", "tools"],
            true,
        );
        let text_group = group_fixture(
            "text-tier",
            &["glm-4.7"],
            FallbackPolicy::SameGroupOnly,
            "",
            &[],
            true,
        );
        let groups = vec![vision_group, text_group.clone()];
        // Vision request: text-tier candidate without a vision-family name is
        // skipped; the vision-tier member passes.
        assert!(!route_supports_request(&groups, "text-tier", "glm-4.7", true, false));
        assert!(route_supports_request(&groups, "vision-tier", "glm-4.6v", true, false));
        // Tools request: only explicit no_tools/text_only tags exclude.
        let no_tools_group = group_fixture(
            "legacy-tier",
            &["old-mini"],
            FallbackPolicy::SameGroupOnly,
            "",
            &["no_tools"],
            true,
        );
        let with_no_tools = vec![no_tools_group, text_group];
        assert!(!route_supports_request(&with_no_tools, "legacy-tier", "old-mini", false, true));
        assert!(route_supports_request(&with_no_tools, "text-tier", "glm-4.7", false, true));
        // Unknown model in an untagged group → fail-open on tools (never hard-brick):
        // only an explicit no_tools/text_only tag excludes; missing metadata never does.
        assert!(route_supports_request(&groups, "text-tier", "totally-unknown", false, true));
        // Vision-capable family signal in the model name rescues an untagged group.
        assert!(route_supports_request(&groups, "text-tier", "qwen-vl-max", true, false));
        // No requirements → always allowed.
        assert!(route_supports_request(&groups, "text-tier", "glm-4.7", false, false));
    }

    #[test]
    fn is_failover_eligible_error_classifies_transferable_conditions_only() {
        // Task #81 spec list: quota/billing 402 & 2056 text, 429, 5xx,
        // network unreachable, open circuit → eligible; config/model errors
        // and cancellations must NOT transfer (they would repeat everywhere).
        assert!(is_failover_eligible_error(&LlmError::UpstreamHttp(
            402,
            "insufficient balance".into()
        )));
        assert!(is_failover_eligible_error(&LlmError::UpstreamHttp(
            429,
            "rate limited".into()
        )));
        assert!(is_failover_eligible_error(&LlmError::UpstreamHttp(
            500,
            "internal".into()
        )));
        assert!(is_failover_eligible_error(&LlmError::UpstreamHttp(
            200,
            "上游返回 400: {\"error\":{\"code\":2056\"}} ... 已达到 Token Plan 用量上限".into()
        )));
        assert!(is_failover_eligible_error(&LlmError::StreamError(
            "stream stalled or failed: upstream http 402: insufficient_quota".into()
        )));
        assert!(is_failover_eligible_error(&LlmError::StreamError(
            "stream stalled or failed: client error (Connect): tcp connect error: Connection refused".into()
        )));
        assert!(is_failover_eligible_error(&LlmError::Unreachable(
            "gateway tcp connect refused".into()
        )));
        assert!(is_failover_eligible_error(&LlmError::CircuitOpen(
            "zhipu open 120s".into()
        )));
        assert!(!is_failover_eligible_error(&LlmError::ModelNotFound(
            "glm-4.7".into()
        )));
        assert!(!is_failover_eligible_error(&LlmError::InvalidConfig(
            "missing api key".into()
        )));
        assert!(!is_failover_eligible_error(&LlmError::Cancelled));
    }

    #[tokio::test]
    async fn streams_chat_discovers_models_and_omits_empty_auth_header() {
        let saw_auth = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let saw_auth_clone = saw_auth.clone();

        let app = Router::new()
            .route(
                "/v1/models",
                get(|| async {
                    Json(json!({
                        "data": [{ "id": "discovered-1" }, { "id": "bad-*" }]
                    }))
                }),
            )
            .route(
                "/v1/chat/completions",
                post(move |headers: HeaderMap| {
                    let saw = saw_auth_clone.clone();
                    async move {
                        if headers.contains_key("authorization") {
                            saw.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                        let sse = concat!(
                            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"思考\",\"content\":\"你好\"}}]}\n\n",
                            "data: {\"id\":\"c1\",\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}\n\n",
                            "data: [DONE]\n\n"
                        );
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(Body::from(sse))
                            .unwrap()
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let store = LlmStore::open_in_memory().unwrap();
        let client = ApiLlmClient::new(Some(store), "local-model").unwrap();
        client
            .register_route(ModelRoute {
                model_id: "local-model".into(),
                provider_id: "local".into(),
                vendor: Vendor::OpenAi,
                protocol: Protocol::OpenAiChat,
                upstream_model: "local-model".into(),
                base_url: format!("http://{addr}/v1"),
                endpoint_path: None,
                api_key: String::new(),
                extra_headers: json!({}),
                context_tokens: 64_000,
                strict_protocol: false,
            })
            .await;

        let catalog = client.catalog_models(true).await;
        let ids: Vec<&str> = catalog.iter().map(|m| m.id.as_str()).collect();
        assert!(ids.contains(&"local-model"));
        assert!(ids.contains(&"discovered-1"));
        assert!(!ids.contains(&"bad-*"));

        let (tx, mut rx) = mpsc::unbounded_channel();
        let resp = client
            .complete(
                CompletionRequest {
                    model: "discovered-1".into(),
                    messages: vec![LlmMessage::user("hi")],
                    ..Default::default()
                },
                Some(tx),
                None,
            )
            .await
            .unwrap();

        assert!(!saw_auth.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(resp.content, "你好");
        assert_eq!(resp.thinking, "思考");
        assert_eq!(resp.usage.unwrap().total_tokens, 8);
        assert!(rx.try_recv().is_ok());

        server.abort();
    }

    #[tokio::test]
    async fn cancels_live_sse_stream_immediately() {
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                let stream = futures::stream::unfold(0u8, |step| async move {
                    if step == 0 {
                        Some((
                            Ok::<_, std::io::Error>(axum::body::Bytes::from(
                                "data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
                            )),
                            1,
                        ))
                    } else {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        None
                    }
                });
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Body::from_stream(stream))
                    .unwrap()
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = ApiLlmClient::new(None, "m").unwrap();
        client
            .register_route(ModelRoute {
                model_id: "m".into(),
                provider_id: "p".into(),
                vendor: Vendor::OpenAi,
                protocol: Protocol::OpenAiChat,
                upstream_model: "m".into(),
                base_url: format!("http://{addr}/v1"),
                endpoint_path: None,
                api_key: "k".into(),
                extra_headers: json!({}),
                context_tokens: 128_000,
                strict_protocol: false,
            })
            .await;

        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            let _ = cancel_tx.send(true);
        });

        let err = client
            .complete(
                CompletionRequest {
                    model: "m".into(),
                    messages: vec![LlmMessage::user("hi")],
                    ..Default::default()
                },
                None,
                Some(&mut cancel_rx),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, LlmError::Cancelled));

        server.abort();
    }

    #[tokio::test]
    async fn retries_mid_stream_disconnect_cleanly_before_tool_calls() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_for_route = hits.clone();

        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let hits = hits_for_route.clone();
                async move {
                    let n = hits.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        // First attempt: send partial thinking delta then abruptly abort stream.
                        let stream = futures::stream::iter(vec![
                            Ok::<_, std::io::Error>(axum::body::Bytes::from(
                                "data: {\"id\":\"1\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"thinking...\"}}]}\n\n",
                            )),
                            Err(std::io::Error::new(
                                std::io::ErrorKind::ConnectionReset,
                                "simulated mid-stream disconnect",
                            )),
                        ]);
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(Body::from_stream(stream))
                            .unwrap()
                    } else {
                        // Second attempt: complete response cleanly.
                        let body = concat!(
                            "data: {\"id\":\"2\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"RECOVERED_OK\"}}]}\n\n",
                            "data: {\"id\":\"2\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":4,\"total_tokens\":14}}\n\n",
                            "data: [DONE]\n\n"
                        );
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(Body::from(body))
                            .unwrap()
                    }
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = ApiLlmClient::new(None, "m").unwrap();
        client
            .register_route(ModelRoute {
                model_id: "m".into(),
                provider_id: "p".into(),
                vendor: Vendor::OpenAi,
                protocol: Protocol::OpenAiChat,
                upstream_model: "m".into(),
                base_url: format!("http://{addr}/v1"),
                endpoint_path: None,
                api_key: "k".into(),
                extra_headers: json!({}),
                context_tokens: 128_000,
                strict_protocol: false,
            })
            .await;

        let resp = client
            .complete(
                CompletionRequest {
                    model: "m".into(),
                    messages: vec![LlmMessage::user("recover please")],
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .unwrap();

        assert_eq!(resp.content, "RECOVERED_OK");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        server.abort();
    }

    #[tokio::test]
    async fn network_class_failure_exempts_circuit_breaker_counting() {
        // The 2026-12-08 incident: gateway host offline → `No route to host`
        // for EVERY request → every provider trip's its breaker after 5
        // consecutive failures → multi-agent cascade. Network-class failures
        // (Unreachable / connect-phase stream errors) must NOT count.
        let store = LlmStore::open_in_memory().unwrap();
        let client = ApiLlmClient::new(Some(store), "m").unwrap();

        // Simulate the exact production error text seen in llm_call_logs.
        let prod_err = LlmError::StreamError(
            "stream stalled or failed: error sending request for url \
             (http://192.168.31.216:8317/v1/responses): client error (Connect): \
             tcp connect error: No route to host (os error 113)"
                .into(),
        );
        assert!(prod_err.is_network_class());
        for _ in 0..(CIRCUIT_FAILURE_THRESHOLD * 3) {
            client.mark_failure_excluding_network("dead-gateway", &prod_err);
        }
        // Exempted: breaker must still be closed despite 15 "failures".
        assert!(
            client.check_circuit("dead-gateway").is_ok(),
            "network-class failures must not open the provider circuit breaker"
        );

        // Control: a genuine model failure DOES count toward the breaker.
        let genuine = LlmError::UpstreamHttp(400, "invalid_request_error".into());
        assert!(!genuine.is_network_class());
        for _ in 0..CIRCUIT_FAILURE_THRESHOLD {
            client.mark_failure_excluding_network("live-gateway", &genuine);
        }
        assert!(
            matches!(
                client.check_circuit("live-gateway"),
                Err(LlmError::CircuitOpen(_))
            ),
            "genuine failures must still open the circuit breaker"
        );
    }

    #[tokio::test]
    async fn quota_billing_failure_exempts_circuit_breaker_and_is_classified() {
        // Task #62 (2026-12-08 MiniMax 2056 incident): Token Plan usage cap
        // wrapped in HTTP 500. It must (a) classify as quota/billing across
        // every wrapper layer that reaches us (UpstreamHttp / StreamError /
        // DomainError-flattened Storage), and (b) NOT open the provider
        // circuit breaker — the gateway is healthy; the account is out of
        // budget. Remediation is switching models, not tripping breakers.
        let store = LlmStore::open_in_memory().unwrap();
        let client = ApiLlmClient::new(Some(store), "m").unwrap();

        let prod_body = r#"{"error":{"message":"已达到 Token Plan 用量上限：请升级 Token Plan 套餐或购买积分补充用量。 (2056)","code":"server_error"}}"#;
        let variants = [
            LlmError::UpstreamHttp(500, prod_body.into()),
            LlmError::StreamError(format!("stream stalled or failed: upstream http 500: {prod_body}")),
            // DomainError::Storage flattening path (turn_loop map_err): what
            // role turns actually bubble up to the Triad classifier.
            LlmError::Storage(format!("storage error: upstream http 500: {prod_body}")),
            LlmError::UpstreamHttp(
                400,
                "You exceeded your current quota, please check your plan and billing details.".into(),
            ),
        ];
        for err in &variants {
            assert!(err.is_quota_billing_class(), "must classify: {err}");
            assert!(!err.is_network_class());
            assert!(!err.is_upstream_class());
        }
        for _ in 0..(CIRCUIT_FAILURE_THRESHOLD * 3) {
            for err in &variants {
                client.mark_failure_excluding_network("minimax-plan", err);
            }
        }
        assert!(
            client.check_circuit("minimax-plan").is_ok(),
            "quota/billing-class failures must not open the provider circuit breaker"
        );
    }

    #[tokio::test]
    async fn dead_primary_route_fails_over_within_seconds_without_circuit_break() {
        // Acceptance shape from task #3: with the primary gateway dead, one
        // failed round must (a) take seconds, not 240s, and (b) leave the
        // provider breaker closed.
        let app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                let sse = concat!(
                    "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"备份\"}}]}\n\n",
                    "data: {\"id\":\"c1\",\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}\n\n",
                    "data: [DONE]\n\n"
                );
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(Body::from(sse))
                    .unwrap()
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let store = LlmStore::open_in_memory().unwrap();
        let client = ApiLlmClient::new(Some(store), "backup-model").unwrap();
        // Primary route points at a guaranteed-dead port (nothing bound on
        // TEST-NET unroutable address is unnecessary — a closed local port
        // reproduces connect refused deterministically).
        let dead_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_port = dead_listener.local_addr().unwrap().port();
        drop(dead_listener); // now the port is closed
        client
            .register_route(ModelRoute {
                model_id: "primary-dead".into(),
                provider_id: "primary-dead".into(),
                vendor: Vendor::OpenAi,
                protocol: Protocol::OpenAiChat,
                upstream_model: "primary-dead".into(),
                base_url: format!("http://127.0.0.1:{dead_port}/v1"),
                endpoint_path: None,
                api_key: String::new(),
                extra_headers: json!({}),
                context_tokens: 64_000,
                strict_protocol: false,
            })
            .await;
        client
            .register_route(ModelRoute {
                model_id: "backup-model".into(),
                provider_id: "backup-live".into(),
                vendor: Vendor::OpenAi,
                protocol: Protocol::OpenAiChat,
                upstream_model: "backup-model".into(),
                base_url: format!("http://{addr}/v1"),
                endpoint_path: None,
                api_key: String::new(),
                extra_headers: json!({}),
                context_tokens: 64_000,
                strict_protocol: false,
            })
            .await;

        let req = CompletionRequest {
            model: "primary-dead".into(),
            messages: vec![LlmMessage::user("你好")],
            ..Default::default()
        };
        let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();
        let started = std::time::Instant::now();
        let response = client
            .complete(req, Some(event_tx), None)
            .await
            .expect("must fail over to backup route");
        assert!(
            response.content.contains("备份"),
            "backup route must serve the completion, got: {:?}",
            response.content
        );
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "dead-primary round must finish in seconds, took {:?}",
            started.elapsed()
        );
        // Primary provider breaker must remain CLOSED (network-class exemption).
        assert!(
            client.check_circuit("primary-dead").is_ok(),
            "dead-primary provider must not trip its circuit breaker"
        );
        server.abort();
    }

    #[tokio::test]
    async fn same_group_failover_skips_quota_exhausted_primary_and_serves_from_group() {
        // Task #81 ①: primary hits a quota-exhausted upstream (402), the
        // in-group backup serves the reply; a cross-tier model must NOT be
        // consulted (same_group_only), and the call log records the switch.
        let quota_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let quota_hits_c = quota_hits.clone();
        let app = Router::new()
            .route(
                "/v1/chat/completions",
                post(move |headers: HeaderMap| {
                    let quota_hits = quota_hits_c.clone();
                    async move {
                        // Distinquish the two models by the upstream model name.
                        let _ = headers;
                        quota_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let sse = concat!(
                            "data: {\"id\":\"g1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"组内备援\"}}]}\n\n",
                            "data: {\"id\":\"g1\",\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}\n\n",
                            "data: [DONE]\n\n"
                        );
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(Body::from(sse))
                            .unwrap()
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // Quota-exhausted primary: a local listener that always returns 402.
        let quota_app = Router::new().route(
            "/v1/chat/completions",
            post(|| async {
                Response::builder()
                    .status(StatusCode::PAYMENT_REQUIRED)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        "{\"error\":{\"code\":\"insufficient_quota\",\"message\":\"insufficient balance, check your plan and billing\"}}",
                    ))
                    .unwrap()
            }),
        );
        let quota_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let quota_addr = quota_listener.local_addr().unwrap();
        let quota_server = tokio::spawn(async move {
            let _ = axum::serve(quota_listener, quota_app).await;
        });

        let store = LlmStore::open_in_memory().unwrap();
        store
            .upsert_model_group(&group_fixture(
                "coding-strong",
                &["quota-primary", "group-backup", "cross-tier-model"],
                FallbackPolicy::SameGroupOnly,
                "",
                &[],
                true,
            ))
            .unwrap();
        let client = ApiLlmClient::new(Some(store), "quota-primary").unwrap();
        for (model_id, base) in [
            ("quota-primary", format!("http://{quota_addr}/v1")),
            ("group-backup", format!("http://{addr}/v1")),
            ("cross-tier-model", format!("http://{addr}/v1")),
        ] {
            client
                .register_route(ModelRoute {
                    model_id: model_id.into(),
                    provider_id: format!("{model_id}-prov"),
                    vendor: Vendor::OpenAi,
                    protocol: Protocol::OpenAiChat,
                    upstream_model: model_id.into(),
                    base_url: base,
                    endpoint_path: None,
                    api_key: String::new(),
                    extra_headers: json!({}),
                    context_tokens: 64_000,
                    strict_protocol: false,
                })
                .await;
        }

        let req = CompletionRequest {
            model: "quota-primary".into(),
            messages: vec![LlmMessage::user("继续实现")],
            ..Default::default()
        };
        let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();
        let response = client
            .complete(req, Some(event_tx), None)
            .await
            .expect("same-group backup must serve after quota failure");
        assert!(
            response.content.contains("组内备援"),
            "backup in-group model must serve, got {:?}",
            response.content
        );
        // The success mock served exactly one reply: the in-group backup.
        // (The 402 primary was attempted on its own quota upstream and is
        // counted separately by the quota server, not by this success mock.)
        assert_eq!(
            quota_hits.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "exactly one in-group backup reply must be served"
        );
        // Observability: the call log records requested vs actual model + group.
        // Logging is async (mpsc → SQLite writer task), so poll briefly.
        let mut rows = Vec::new();
        for _ in 0..40 {
            rows = client
                .store
                .as_ref()
                .unwrap()
               .list_recent_calls(None, None, 10)
               .unwrap();
            if rows.iter().any(|r| r.status == "ok") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            rows.iter().any(|r| r.status == "ok"),
            "expected an ok row, got: {rows:?}"
        );
        let ok_row = rows.iter().find(|r| r.status == "ok").unwrap();
        assert_eq!(ok_row.requested_model.as_deref(), Some("quota-primary"));
        assert_eq!(ok_row.actual_model.as_deref(), Some("group-backup"));
        assert_eq!(ok_row.capability_group.as_deref(), Some("coding-strong"));
        assert!(ok_row.failover_reason.is_some());
        server.abort();
        quota_server.abort();
    }

    #[test]
    fn sanitize_log_payload_scrubs_base64_and_truncates_oversized_bodies() {
        let big_b64 = "A".repeat(400);
        let with_images = json!({
            "messages": [
                {
                    "role": "user",
                    "content": [
                        { "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{big_b64}") } },
                        { "type": "image", "source": { "type": "base64", "data": big_b64 } }
                    ]
                }
            ]
        });
        let scrubbed = sanitize_log_payload(&with_images);
        let scrubbed_str = scrubbed.to_string();
        assert!(!scrubbed_str.contains(&"A".repeat(50)));
        assert!(scrubbed_str.contains("base64_image_omitted"));

        let oversized = json!({
            "huge": "x".repeat(90_000)
        });
        let truncated = sanitize_log_payload(&oversized);
        assert_eq!(truncated["_truncated"], true);
    }

    #[tokio::test]
    async fn retries_stream_when_upstream_only_sends_keepalive_comments() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_for_route = hits.clone();

        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let hits = hits_for_route.clone();
                async move {
                    let n = hits.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        let stream = futures::stream::unfold(0u8, |step| async move {
                            if step < 15 {
                                tokio::time::sleep(Duration::from_millis(40)).await;
                                Some((
                                    Ok::<_, std::io::Error>(axum::body::Bytes::from(": keepalive\n\n")),
                                    step + 1,
                                ))
                            } else {
                                None
                            }
                        });
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(Body::from_stream(stream))
                            .unwrap()
                    } else {
                        let body = concat!(
                            "data: {\"id\":\"k2\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"OK\"}}]}\n\n",
                            "data: {\"id\":\"k2\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":6,\"completion_tokens\":2,\"total_tokens\":8}}\n\n",
                            "data: [DONE]\n\n"
                        );
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(Body::from(body))
                            .unwrap()
                    }
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = ApiLlmClient::new(None, "m")
            .unwrap()
            .with_stall_timeout(Duration::from_millis(200));
        client
            .register_route(ModelRoute {
                model_id: "m".into(),
                provider_id: "p".into(),
                vendor: Vendor::OpenAi,
                protocol: Protocol::OpenAiChat,
                upstream_model: "m".into(),
                base_url: format!("http://{addr}/v1"),
                endpoint_path: None,
                api_key: "k".into(),
                extra_headers: json!({}),
                context_tokens: 128_000,
                strict_protocol: false,
            })
            .await;

        let started = Instant::now();
        let resp = client
            .complete(
                CompletionRequest {
                    model: "m".into(),
                    messages: vec![LlmMessage::user("hello")],
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .unwrap();

        assert_eq!(resp.content, "OK");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert!(started.elapsed() < Duration::from_secs(3));
        server.abort();
    }

    #[tokio::test]
    async fn retries_stream_on_truncated_tool_call_json_eof() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_for_route = hits.clone();

        let app = Router::new().route(
            "/v1/responses",
            post(move || {
                let hits = hits_for_route.clone();
                async move {
                    let n = hits.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        let partial = concat!(
                            "event: response.output_item.added\n",
                            r#"data: {"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"tc-trunc","name":"write","arguments":""}}"#,
                            "\n\n",
                            "event: response.function_call_arguments.delta\n",
                            r#"data: {"type":"response.function_call_arguments.delta","output_index":0,"delta":"{\"path\":\"src/config.rs\",\"content\":\"unterminated"}"#,
                            "\n\n"
                        );
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(Body::from(partial))
                            .unwrap()
                    } else {
                        let complete = concat!(
                            "event: response.completed\n",
                            r#"data: {"type":"response.completed","response":{"id":"r-ok","status":"completed","usage":{"input_tokens":10,"output_tokens":8},"output":[{"type":"function_call","call_id":"tc-ok","name":"write","arguments":"{\"path\":\"src/config.rs\",\"content\":\"fn ok() {}\"}"}]}}"#,
                            "\n\n"
                        );
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(Body::from(complete))
                            .unwrap()
                    }
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = ApiLlmClient::new(None, "m").unwrap();
        client
            .register_route(ModelRoute {
                model_id: "m".into(),
                provider_id: "p".into(),
                vendor: Vendor::OpenAi,
                protocol: Protocol::OpenAiResponses,
                upstream_model: "m".into(),
                base_url: format!("http://{addr}/v1"),
                endpoint_path: None,
                api_key: "k".into(),
                extra_headers: json!({}),
                context_tokens: 128_000,
                strict_protocol: false,
            })
            .await;

        let resp = client
            .complete(
                CompletionRequest {
                    model: "m".into(),
                    messages: vec![LlmMessage::user("write config")],
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .unwrap();

        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].id, "tc-ok");
        assert_eq!(resp.tool_calls[0].arguments["path"], "src/config.rs");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        server.abort();
    }

    /// 工单 #6: when the vendor *normally terminates* the stream right after hitting
    /// `max_output_tokens` mid tool-call JSON (`finish_reason: "length"` + `[DONE]`, or
    /// `response.incomplete`), the client must NOT reconnect with the same capped payload
    /// (that burns ~120-150s before `turn_loop` can escalate). It must surface the error at
    /// once so the engine escalates `max_output_tokens` immediately.
    #[tokio::test]
    async fn skips_same_cap_stream_retry_on_terminal_truncated_tool_call_json() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        // --- Chat Completions: finish_reason "length" + [DONE], tool args JSON cut mid-string.
        let chat_hits = Arc::new(AtomicUsize::new(0));
        let chat_hits_route = chat_hits.clone();
        let chat_app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let hits = chat_hits_route.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let body = concat!(
                        r#"data: {"id":"c1","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"tc-cut","type":"function","function":{"name":"write","arguments":"{\"path\":\"src/lib.rs\",\"content\":\"fn unfinished() {"}}]}}]}"#,
                        "\n\n",
                        r#"data: {"id":"c1","choices":[{"index":0,"delta":{},"finish_reason":"length"}],"usage":{"prompt_tokens":20,"completion_tokens":6144,"total_tokens":6164}}"#,
                        "\n\n",
                        "data: [DONE]\n\n"
                    );
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(body))
                        .unwrap()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let chat_addr = listener.local_addr().unwrap();
        let chat_server = tokio::spawn(async move {
            let _ = axum::serve(listener, chat_app).await;
        });

        let client = ApiLlmClient::new(None, "m").unwrap();
        client
            .register_route(ModelRoute {
                model_id: "m".into(),
                provider_id: "p".into(),
                vendor: Vendor::OpenAi,
                protocol: Protocol::OpenAiChat,
                upstream_model: "m".into(),
                base_url: format!("http://{chat_addr}/v1"),
                endpoint_path: None,
                api_key: "k".into(),
                extra_headers: json!({}),
                context_tokens: 128_000,
                strict_protocol: false,
            })
            .await;

        let err = client
            .complete(
                CompletionRequest {
                    model: "m".into(),
                    messages: vec![LlmMessage::user("write lib")],
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .expect_err("terminal length-cut must surface as StreamError, not reconnect");
        let msg = err.to_string();
        assert!(
            msg.contains("truncated tool call arguments JSON"),
            "unexpected error: {msg}"
        );
        assert_eq!(
            chat_hits.load(Ordering::SeqCst),
            1,
            "terminal truncation must not trigger same-cap stream retries"
        );
        chat_server.abort();

        // --- Responses: response.incomplete with tool args JSON cut mid-string.
        let resp_hits = Arc::new(AtomicUsize::new(0));
        let resp_hits_route = resp_hits.clone();
        let resp_app = Router::new().route(
            "/v1/responses",
            post(move || {
                let hits = resp_hits_route.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let body = concat!(
                        "event: response.output_item.added\n",
                        r#"data: {"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"tc-inc","name":"edit","arguments":""}}"#,
                        "\n\n",
                        "event: response.function_call_arguments.delta\n",
                        r#"data: {"type":"response.function_call_arguments.delta","output_index":0,"delta":"{\"path\":\"a.rs\",\"old_text\":\"x\",\"new_text\":\"unterminated"}"#,
                        "\n\n",
                        "event: response.incomplete\n",
                        r#"data: {"type":"response.incomplete","response":{"id":"r-inc","status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"usage":{"input_tokens":12,"output_tokens":6144}}}"#,
                        "\n\n"
                    );
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(body))
                        .unwrap()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let resp_addr = listener.local_addr().unwrap();
        let resp_server = tokio::spawn(async move {
            let _ = axum::serve(listener, resp_app).await;
        });

        let client = ApiLlmClient::new(None, "m").unwrap();
        client
            .register_route(ModelRoute {
                model_id: "m".into(),
                provider_id: "p".into(),
                vendor: Vendor::OpenAi,
                protocol: Protocol::OpenAiResponses,
                upstream_model: "m".into(),
                base_url: format!("http://{resp_addr}/v1"),
                endpoint_path: None,
                api_key: "k".into(),
                extra_headers: json!({}),
                context_tokens: 128_000,
                strict_protocol: false,
            })
            .await;

        let err = client
            .complete(
                CompletionRequest {
                    model: "m".into(),
                    messages: vec![LlmMessage::user("edit a")],
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .expect_err("terminal incomplete must surface as StreamError, not reconnect");
        let msg = err.to_string();
        assert!(
            msg.contains("truncated tool call arguments JSON"),
            "unexpected error: {msg}"
        );
        assert_eq!(
            resp_hits.load(Ordering::SeqCst),
            1,
            "terminal truncation must not trigger same-cap stream retries"
        );
        resp_server.abort();
    }

    #[tokio::test]
    async fn complete_retries_transient_instant_inference_http_400_and_recovers() {
        use axum::{body::Body, http::StatusCode, response::Response, routing::post, Router};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let transient_hits = Arc::new(AtomicUsize::new(0));
        let transient_hits_route = transient_hits.clone();
        let invalid_hits = Arc::new(AtomicUsize::new(0));
        let invalid_hits_route = invalid_hits.clone();

        let app = Router::new()
            .route(
                "/transient/v1/responses",
                post(move || {
                    let hits = transient_hits_route.clone();
                    async move {
                        let n = hits.fetch_add(1, Ordering::SeqCst);
                        if n < 2 {
                            Response::builder()
                                .status(StatusCode::BAD_REQUEST)
                                .header("retry-after", "0")
                                .body(Body::from(
                                    r#"{"error":{"message":"Provider API error: Insufficient quota available for instant inference."}}"#,
                                ))
                                .unwrap()
                        } else {
                            let sse = concat!(
                                "event: response.completed\n",
                                r#"data: {"type":"response.completed","response":{"id":"r-rec","status":"completed","output_text":"RECOVERED_400","usage":{"input_tokens":10,"output_tokens":4},"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"RECOVERED_400"}]}]}}"#,
                                "\n\n"
                            );
                            Response::builder()
                                .status(StatusCode::OK)
                                .header("content-type", "text/event-stream")
                                .body(Body::from(sse))
                                .unwrap()
                        }
                    }
                }),
            )
            .route(
                "/invalid/v1/responses",
                post(move || {
                    let hits = invalid_hits_route.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        Response::builder()
                            .status(StatusCode::BAD_REQUEST)
                            .header("retry-after", "0")
                            .body(Body::from(
                                r#"{"error":{"type":"invalid_request_error","message":"context_length_exceeded"}}"#,
                            ))
                            .unwrap()
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = ApiLlmClient::new(None, "m-transient").unwrap();
        client
            .register_route(ModelRoute {
                model_id: "m-transient".into(),
                provider_id: "p-transient".into(),
                vendor: Vendor::OpenAi,
                protocol: Protocol::OpenAiResponses,
                upstream_model: "m".into(),
                base_url: format!("http://{addr}/transient/v1"),
                endpoint_path: None,
                api_key: "k".into(),
                extra_headers: json!({}),
                context_tokens: 128_000,
                strict_protocol: false,
            })
            .await;
        client
            .register_route(ModelRoute {
                model_id: "m-invalid".into(),
                provider_id: "p-invalid".into(),
                vendor: Vendor::OpenAi,
                protocol: Protocol::OpenAiResponses,
                upstream_model: "m".into(),
                base_url: format!("http://{addr}/invalid/v1"),
                endpoint_path: None,
                api_key: "k".into(),
                extra_headers: json!({}),
                context_tokens: 128_000,
                strict_protocol: false,
            })
            .await;

        let ok = client
            .complete(
                CompletionRequest {
                    model: "m-transient".into(),
                    window_id: Some("fork-aaaabbbb".into()),
                    messages: vec![LlmMessage::user("hi")],
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .expect("transient quota HTTP 400 should recover on 3rd attempt");
        assert_eq!(ok.content, "RECOVERED_400");
        assert_eq!(transient_hits.load(Ordering::SeqCst), 3);

        let err = client
            .complete(
                CompletionRequest {
                    model: "m-invalid".into(),
                    messages: vec![LlmMessage::user("hi")],
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, LlmError::UpstreamHttp(400, _)));
        assert_eq!(invalid_hits.load(Ordering::SeqCst), 1);

        server.abort();
    }

    #[tokio::test]
    async fn retries_mid_stream_disconnect_after_speculative_tool_call_on_responses() {
        use axum::{body::Body, http::StatusCode, response::Response, routing::post, Router};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_for_route = hits.clone();

        let app = Router::new().route(
            "/v1/responses",
            post(move || {
                let hits = hits_for_route.clone();
                async move {
                    let n = hits.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        let stream = futures::stream::iter(vec![
                            Ok::<_, std::io::Error>(axum::body::Bytes::from(concat!(
                                "event: response.output_item.done\n",
                                r#"data: {"type":"response.output_item.done","output_index":0,"item":{"type":"function_call","call_id":"tc-spec-1","name":"grep","arguments":"{\"pattern\":\"foo\"}"}}"#,
                                "\n\n"
                            ))),
                            Err(std::io::Error::new(
                                std::io::ErrorKind::ConnectionReset,
                                "simulated mid-stream reset after speculative tool call",
                            )),
                        ]);
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(Body::from_stream(stream))
                            .unwrap()
                    } else {
                        let sse = concat!(
                            "event: response.completed\n",
                            r#"data: {"type":"response.completed","response":{"id":"r-spec-ok","status":"completed","usage":{"input_tokens":10,"output_tokens":5},"output":[{"type":"function_call","call_id":"tc-spec-1","name":"grep","arguments":"{\"pattern\":\"foo\"}"}]}}"#,
                            "\n\n"
                        );
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(Body::from(sse))
                            .unwrap()
                    }
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = ApiLlmClient::new(None, "m").unwrap();
        client
            .register_route(ModelRoute {
                model_id: "m".into(),
                provider_id: "p".into(),
                vendor: Vendor::OpenAi,
                protocol: Protocol::OpenAiResponses,
                upstream_model: "m".into(),
                base_url: format!("http://{addr}/v1"),
                endpoint_path: None,
                api_key: "k".into(),
                extra_headers: json!({}),
                context_tokens: 128_000,
                strict_protocol: false,
            })
            .await;

        let (ev_tx, _ev_rx) = mpsc::unbounded_channel();
        let resp = client
            .complete(
                CompletionRequest {
                    model: "m".into(),
                    window_id: Some("fork-spec1234".into()),
                    messages: vec![LlmMessage::user("search foo")],
                    ..Default::default()
                },
                Some(ev_tx),
                None,
            )
            .await
            .expect("should reconnect cleanly after speculative read-only tool call");

        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].name, "grep");
        server.abort();
    }

    #[tokio::test]
    async fn scan_and_test_provider_auto_picks_chat_model_and_reports_reply() {
        let app = Router::new()
            .route(
                "/v1/models",
                get(|headers: HeaderMap| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth != "Bearer sk-probe-ok" {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": { "message": "invalid api key" } })),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "data": [
                                { "id": "text-embedding-3-small" },
                                { "id": "gpt-4o-mini" },
                                { "id": "gpt-4o-mini" },
                                { "id": "bad-*" }
                            ]
                        })),
                    )
                }),
            )
            .route(
                "/v1/chat/completions",
                post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth != "Bearer sk-probe-ok" {
                        return Response::builder()
                            .status(StatusCode::UNAUTHORIZED)
                            .header("content-type", "application/json")
                            .body(Body::from(r#"{"error":{"message":"invalid api key"}}"#))
                            .unwrap();
                    }
                    let model = body
                        .get("model")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    let sse = format!(
                        "data: {{\"id\":\"t1\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"OK ({model})\"}}}}]}}\n\ndata: [DONE]\n\n"
                    );
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from(sse))
                        .unwrap()
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = ApiLlmClient::new(None, "").unwrap();
        let provider = ProviderConfig {
            id: "demo".into(),
            vendor: "openai".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: "sk-probe-ok".into(),
            default_protocol: Protocol::OpenAiChat,
            extra_headers: json!({}),
            enabled: true,
        };

        let scan = client.scan_provider_models(&provider).await;
        assert!(scan.ok, "scan error: {:?}", scan.error);
        assert_eq!(scan.discovered_count, 2);
        assert_eq!(
            scan.model_ids,
            vec![
                "gpt-4o-mini".to_owned(),
                "text-embedding-3-small".to_owned()
            ]
        );

        let test = client.test_provider(&provider, None).await;
        assert!(test.ok, "test error: {:?}", test.error);
        assert_eq!(test.model.as_deref(), Some("gpt-4o-mini"));
        assert_eq!(test.reply_preview.as_deref(), Some("OK (gpt-4o-mini)"));

        let bad_key = ProviderConfig {
            api_key: "sk-wrong".into(),
            ..provider
        };
        let failed = client.scan_provider_models(&bad_key).await;
        assert!(!failed.ok);
        assert_eq!(failed.status_code, Some(401));
        assert!(
            failed
                .error
                .as_deref()
                .is_some_and(|e| e.contains("invalid api key")),
            "unexpected error: {:?}",
            failed.error
        );

        server.abort();
    }

    #[tokio::test]
    async fn scan_provider_sends_anthropic_headers() {
        let app = Router::new().route(
            "/v1/models",
            get(|headers: HeaderMap| async move {
                let key = headers
                    .get("x-api-key")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                let ver = headers
                    .get("anthropic-version")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if key == "sk-ant-123" && ver == "2023-06-01" {
                    (
                        StatusCode::OK,
                        Json(json!({ "data": [{ "id": "claude-sonnet-4-5" }] })),
                    )
                } else {
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "error": { "message": "missing anthropic headers" } })),
                    )
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = ApiLlmClient::new(None, "").unwrap();
        let provider = ProviderConfig {
            id: "anthropic".into(),
            vendor: "anthropic".into(),
            base_url: format!("http://{addr}"),
            api_key: "sk-ant-123".into(),
            default_protocol: Protocol::AnthropicMessages,
            extra_headers: json!({}),
            enabled: true,
        };
        let scan = client.scan_provider_models(&provider).await;
        assert!(scan.ok, "scan error: {:?}", scan.error);
        assert_eq!(scan.model_ids, vec!["claude-sonnet-4-5".to_owned()]);
        server.abort();
    }

    #[tokio::test]
    async fn upstream_router_502s_do_not_open_the_provider_circuit_breaker() {
        // Task #31: 2026-12-08 05:02-05:08, five 502 router_error responses
        // ({"error":{"message":"all upstreams failed","type":"router_error"}})
        // from five different agents tripped the GLOBAL env-default breaker
        // in 13 seconds. Router-side failures are upstream-class: the gateway
        // is alive, its backing upstreams are down; they must not count.
        let store = LlmStore::open_in_memory().unwrap();
        let client = ApiLlmClient::new(Some(store), "m").unwrap();

        let prod_err = LlmError::UpstreamHttp(
            502,
            "{\"error\":{\"message\":\"all upstreams failed\",\"type\":\"router_error\"}}".into(),
        );
        assert!(
            prod_err.is_upstream_class(),
            "502 router_error must be upstream-class"
        );
        assert!(
            !prod_err.is_network_class(),
            "TCP layer was fine — not network-class"
        );
        for _ in 0..(CIRCUIT_FAILURE_THRESHOLD * 3) {
            client.mark_failure_excluding_network("env-default", &prod_err);
        }
        assert!(
            client.check_circuit("env-default").is_ok(),
            "upstream-router-class 502s must not open the provider circuit breaker"
        );

        // 503 overloaded / plain 502 exhaustion wording are upstream-class too.
        assert!(LlmError::UpstreamHttp(503, "overloaded".into()).is_upstream_class());
        assert!(
            LlmError::UpstreamHttp(502, "no available upstream for model".into())
                .is_upstream_class()
        );
        // Non-5xx upstream mentions (e.g. 404 model not found) stay genuine.
        assert!(
            !LlmError::UpstreamHttp(404, "upstream model not found".into()).is_upstream_class()
        );
        // Genuine model errors keep counting (control, mirrors legacy test).
        let genuine = LlmError::UpstreamHttp(400, "invalid_request_error".into());
        assert!(!genuine.is_upstream_class());
        for _ in 0..CIRCUIT_FAILURE_THRESHOLD {
            client.mark_failure_excluding_network("genuine-lane", &genuine);
        }
        assert!(matches!(
            client.check_circuit("genuine-lane"),
            Err(LlmError::CircuitOpen(_))
        ));
    }

    #[tokio::test]
    async fn circuit_open_error_carries_actionable_cooldown_context() {
        // Task #31 requirement 3: the CircuitOpen error must tell in-flight
        // lanes the provider, remaining cooldown and retry hint so they can
        // distinguish "wait 30s" from a real hard failure.
        let store = LlmStore::open_in_memory().unwrap();
        let client = ApiLlmClient::new(Some(store), "m").unwrap();
        let genuine = LlmError::UpstreamHttp(400, "invalid_request_error".into());
        for _ in 0..CIRCUIT_FAILURE_THRESHOLD {
            client.mark_failure_excluding_network("env-default", &genuine);
        }
        let Err(err) = client.check_circuit("env-default") else {
            panic!("breaker should be open after 5 genuine failures");
        };
        let msg = err.to_string();
        assert!(msg.contains("env-default"), "{msg}");
        assert!(msg.contains("remaining_cooldown_secs="), "{msg}");
        assert!(msg.contains("retry_after="), "{msg}");
        assert!(msg.contains("opened_at="), "{msg}");
    }

    #[test]
    fn router_error_text_classification_boundaries() {
        // Real production bodies from llm_call_logs id 20875-20880.
        assert!(is_router_error_text(
            "HTTP 502: {\"error\":{\"message\":\"all upstreams failed\",\"type\":\"router_error\"}}"
        ));
        assert!(is_router_error_text("gateway upstream unavailable"));
        assert!(is_router_error_text("router_error"));
        // Model-level wording must NOT be upstream-class.
        assert!(!is_router_error_text("invalid_request_error"));
        assert!(!is_router_error_text("model not found"));
        assert!(!is_router_error_text("context length exceeded"));
    }

    #[tokio::test]
    async fn local_providers_includes_env_memory_routes_and_excludes_compute_share_proxies() {
        let store = LlmStore::open_in_memory().unwrap();
        let client = ApiLlmClient::new(Some(store), "glm-5.3").unwrap();
        client.register_route_sync(ModelRoute {
            model_id: "glm-5.3".into(),
            provider_id: "env-default".into(),
            vendor: Vendor::OpenAi,
            protocol: Protocol::OpenAiResponses,
            upstream_model: "glm-5.3".into(),
            base_url: "http://192.168.31.104:8317".into(),
            endpoint_path: None,
            api_key: "sk-local".into(),
            extra_headers: json!({}),
            context_tokens: 128_000,
            strict_protocol: false,
        });
        client.register_route_sync(ModelRoute {
            model_id: "share~node1~prov1~gpt-5".into(),
            provider_id: "share.node1%3Aprov1".into(),
            vendor: Vendor::OpenAi,
            protocol: Protocol::OpenAiResponses,
            upstream_model: "gpt-5".into(),
            base_url: "http://127.0.0.1:8000/api/compute-share/proxy/node1/prov1".into(),
            endpoint_path: None,
            api_key: String::new(),
            extra_headers: json!({}),
            context_tokens: 128_000,
            strict_protocol: true,
        });

        let providers = client.local_providers();
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].id, "env-default");
        assert_eq!(providers[0].base_url, "http://192.168.31.104:8317");
        assert!(providers[0].enabled);
    }
}
