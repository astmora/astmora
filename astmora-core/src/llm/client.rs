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

use super::{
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

const CIRCUIT_FAILURE_THRESHOLD: u32 = 5;
const CIRCUIT_COOLDOWN: Duration = Duration::from_secs(30);
const UPSTREAM_MODEL_SCAN_TTL: Duration = Duration::from_secs(60);
const UPSTREAM_MODEL_SCAN_TIMEOUT: Duration = Duration::from_secs(12);
const PROVIDER_PROBE_SCAN_TIMEOUT: Duration = Duration::from_secs(10);
const PROVIDER_TEST_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_TRANSIENT_HTTP_BODY_RETRIES: usize = 3;
const AUTO_MODEL_HARD_FAILURE_TTL: Duration = Duration::from_secs(3600);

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

    /// Current default API model ID configured on the client (dynamic, reflects live updates).
    fn configured_default_model(&self) -> Option<String> {
        None
    }

    /// Returns whether this client can currently resolve `model` (or the configured default model
    /// when `model` is empty) without failing with `ModelNotFound`.
    /// Defaults to `true` so lightweight mock clients in tests keep working unchanged.
    async fn can_resolve_model(&self, _model: &str) -> bool {
        true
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
        if self.consecutive_failures >= CIRCUIT_FAILURE_THRESHOLD && !self.is_open() {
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
        CIRCUIT_COOLDOWN.saturating_sub(elapsed).as_secs() as i64
    }
}

/// Reserved virtual model ID enabling automatic model selection (JEV tier decision when
/// System One is active + real-time health / quota-aware routing across enabled providers).
pub const AUTO_MODEL_ID: &str = "auto";

/// Complexity tier targeted by `model = "auto"` (either from System One / JEV or explicit
/// `auto:<tier>` shorthand).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AutoModelTier {
    Fast,
    #[default]
    Balanced,
    Strong,
}

impl AutoModelTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Balanced => "balanced",
            Self::Strong => "strong",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "fast" | "flash" | "light" | "lite" | "mini" => Some(Self::Fast),
            "balanced" | "standard" | "normal" | "default" | "medium" => Some(Self::Balanced),
            "strong" | "heavy" | "pro" | "reasoning" | "flagship" | "deep" => Some(Self::Strong),
            _ => None,
        }
    }

    fn distance(self, other: Self) -> u8 {
        let idx = |t: Self| -> i8 {
            match t {
                Self::Fast => 0,
                Self::Balanced => 1,
                Self::Strong => 2,
            }
        };
        idx(self).abs_diff(idx(other))
    }
}

/// Parsed representation of `"auto"`, `"auto:<tier>"`, or `"auto:<source>:<tier>"`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoModelSpec {
    pub tier: AutoModelTier,
    pub source: String,
    pub explicit_tier: bool,
}

pub fn is_auto_model_id(raw: &str) -> bool {
    parse_auto_model_spec(raw).is_some()
}

pub fn parse_auto_model_spec(raw: &str) -> Option<AutoModelSpec> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case(AUTO_MODEL_ID) {
        return Some(AutoModelSpec {
            tier: AutoModelTier::Balanced,
            source: "health".to_owned(),
            explicit_tier: false,
        });
    }
    let rest = trimmed
        .strip_prefix("auto:")
        .or_else(|| trimmed.strip_prefix("AUTO:"))?;
    let parts: Vec<&str> = rest
        .split(':')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    match parts.as_slice() {
        [tier_str] => {
            let tier = AutoModelTier::parse(tier_str)?;
            Some(AutoModelSpec {
                tier,
                source: "explicit".to_owned(),
                explicit_tier: true,
            })
        }
        [src, tier_str] => {
            let tier = AutoModelTier::parse(tier_str)?;
            Some(AutoModelSpec {
                tier,
                source: (*src).to_ascii_lowercase(),
                explicit_tier: true,
            })
        }
        _ => None,
    }
}

fn is_auto_chat_eligible_model(model_id: &str) -> bool {
    let lower = model_id.trim().to_ascii_lowercase();
    if lower.is_empty() || is_auto_model_id(&lower) {
        return false;
    }
    const EXCLUDED_KEYWORDS: &[&str] = &[
        "embed",
        "rerank",
        "bge-",
        "whisper",
        "-asr",
        "_asr",
        "-tts",
        "_tts",
        "speech",
        "transcri",
        "seedream",
        "seedance",
        "dall-e",
        "imagen",
        "flux",
        "midjourney",
        "stable-diffusion",
        "moderation",
        "-legal",
        "-image",
        "gui-owl",
        "ui-tars",
        "omniparser",
    ];
    !EXCLUDED_KEYWORDS.iter().any(|kw| lower.contains(kw))
}

fn is_official_provider_id(provider_id: &str) -> bool {
    let lower = provider_id.trim().to_ascii_lowercase();
    lower == "astmora-official" || lower.starts_with("astmora-official")
}

fn infer_route_model_tier(route: &ModelRoute, groups: &[ModelGroupConfig]) -> AutoModelTier {
    if let Some(group) = find_group_of_model(groups, &route.model_id) {
        let mut hay = format!("{} {}", group.id, group.name).to_ascii_lowercase();
        for tag in &group.capability_tags {
            hay.push(' ');
            hay.push_str(&tag.to_ascii_lowercase());
        }
        if hay.contains("fast")
            || hay.contains("flash")
            || hay.contains("lite")
            || hay.contains("mini")
            || hay.contains("cheap")
        {
            return AutoModelTier::Fast;
        }
        if hay.contains("strong")
            || hay.contains("flagship")
            || hay.contains("reasoning")
            || hay.contains("coding")
            || hay.contains("heavy")
            || hay.contains("pro")
        {
            return AutoModelTier::Strong;
        }
        if hay.contains("balanced") || hay.contains("standard") || hay.contains("general") {
            return AutoModelTier::Balanced;
        }
    }

    let leaf = route
        .upstream_model
        .trim()
        .rsplit(['/', '~', ':'])
        .next()
        .unwrap_or(&route.model_id)
        .to_ascii_lowercase();

    // High-reasoning Grok build / flagship models (`grok-4.7-build-fast`, `grok-4.7`, `grok-build-*`)
    // belong to the Strong tier even when their slug carries a `-fast` latency suffix.
    if leaf.starts_with("grok-4.7")
        || leaf.starts_with("grok-4.6")
        || leaf.starts_with("grok-build")
        || (leaf.starts_with("grok-") && leaf.contains("reasoning") && !leaf.contains("non-reasoning"))
    {
        return AutoModelTier::Strong;
    }

    if leaf.contains("flash")
        || leaf.contains("turbo")
        || leaf.contains("highspeed")
        || leaf.contains("lite")
        || leaf.contains("-mini")
        || leaf.contains(".mini")
        || leaf.contains("haiku")
        || leaf.contains("nano")
        || leaf.contains("-fast")
        || leaf.contains("-small")
        || leaf.ends_with("-free")
    {
        return AutoModelTier::Fast;
    }

    if leaf.starts_with("gpt-6")
        || leaf.starts_with("gpt-5")
        || leaf == "o1"
        || leaf.starts_with("o1-")
        || leaf == "o3"
        || leaf.starts_with("o3-")
        || leaf == "o4"
        || leaf.starts_with("o4-")
        || leaf.contains("opus")
        || leaf.contains("sonnet")
        || leaf.contains("reasoner")
        || leaf.contains("deepseek-r1")
        || leaf.contains("codex")
        || leaf.contains("-pro")
        || leaf.contains("-max")
    {
        return AutoModelTier::Strong;
    }

    AutoModelTier::Balanced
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
    pub auto_route_reason: Option<String>,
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

fn is_openai_family_leaf(leaf: &str) -> bool {
    leaf.starts_with("gpt-")
        || leaf == "o1"
        || leaf.starts_with("o1-")
        || leaf == "o3"
        || leaf.starts_with("o3-")
        || leaf == "o4"
        || leaf.starts_with("o4-")
        || leaf.starts_with("codex")
        || leaf.starts_with("chatgpt")
}

/// Billing/quota family key for a route: models sharing the same upstream provider channel
/// AND the same vendor plan (e.g. `MiniMax-M4` and `MiniMax-M3.1-Flash` behind `env-default`
/// both consume the same MiniMax Token Plan) share one quota bucket. When any member hits a
/// quota/billing cap (e.g. MiniMax `2056` or HTTP `402`), sibling models in the same billing
/// family are skipped during failover instead of burning a redundant failing request.
fn route_quota_billing_family(route: &ModelRoute) -> String {
    let leaf = route
        .upstream_model
        .trim()
        .rsplit(['/', '~', ':'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let vendor_family = match route.vendor {
        Vendor::MiniMax => "minimax",
        Vendor::Glm => "glm",
        Vendor::Kimi => "kimi",
        Vendor::DeepSeek => "deepseek",
        Vendor::VolcArk => "volcark",
        Vendor::Grok => "grok",
        Vendor::Anthropic => "anthropic",
        Vendor::OpenAi => {
            if leaf.contains("minimax") {
                "minimax"
            } else if leaf.starts_with("glm-") || leaf.starts_with("chatglm") {
                "glm"
            } else if leaf.starts_with("kimi") || leaf == "k3" || leaf.starts_with("moonshot") {
                "kimi"
            } else if leaf.starts_with("deepseek") {
                "deepseek"
            } else if leaf.starts_with("doubao") || leaf.starts_with("seed") {
                "volcark"
            } else if leaf.contains("claude") {
                "anthropic"
            } else if leaf.contains("gemini") {
                "google"
            } else if leaf.starts_with("grok") {
                "grok"
            } else if leaf.starts_with("hy") || leaf.contains("hunyuan") {
                "hunyuan"
            } else if leaf.starts_with("swe-") {
                "swe"
            } else if leaf.starts_with("qwen") || leaf.starts_with("qwq") {
                "qwen"
            } else if is_openai_family_leaf(&leaf) {
                "openai"
            } else {
                // Unknown custom model behind a generic proxy: isolate by model_id so we
                // never falsely skip an unrelated model on a shared multi-model gateway.
                return format!("{}::model:{}", route.provider_id, route.model_id);
            }
        }
    };
    format!("{}::{vendor_family}", route.provider_id)
}

fn next_viable_candidate<'a>(
    rest: &'a [ModelRoute],
    quota_exhausted: &HashSet<String>,
    quota_exhausted_families: &HashSet<String>,
) -> Option<&'a ModelRoute> {
    rest.iter().find(|c| {
        !quota_exhausted.contains(&c.model_id)
            && !quota_exhausted_families.contains(&route_quota_billing_family(c))
    })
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

struct ScanInFlightGuard(Arc<AtomicBool>);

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

    pub fn is_upstream_scan_fresh(&self) -> bool {
        self.discovered_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|at| at.elapsed() < UPSTREAM_MODEL_SCAN_TTL)
    }

    pub fn is_upstream_scan_in_flight(&self) -> bool {
        self.scan_in_flight.load(Ordering::Acquire)
    }

    pub fn invalidate_upstream_scan(&self) {
        *self.discovered_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn has_scannable_upstream_endpoints(&self) -> bool {
        if let Some(ref store) = self.store {
            if store
                .list_enabled_providers()
                .ok()
                .is_some_and(|list| list.iter().any(|ep| upstream_models_url(&ep.base_url).is_some()))
            {
                return true;
            }
        }
        self.memory_routes
            .load()
            .values()
            .any(|route| upstream_models_url(&route.base_url).is_some())
    }

    /// Trigger at most one non-blocking background `/models` refresh when the cache is cold or
    /// stale. Returns `true` when a new background scan task was spawned.
    pub fn spawn_background_upstream_scan(self: &Arc<Self>) -> bool {
        if self.is_upstream_scan_fresh() {
            return false;
        }
        if !self.has_scannable_upstream_endpoints() {
            *self.discovered_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            return false;
        }
        if self
            .scan_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.scan_in_flight.store(false, Ordering::Release);
            return false;
        };
        let client = Arc::clone(self);
        let guard = ScanInFlightGuard(Arc::clone(&self.scan_in_flight));
        handle.spawn(async move {
            let _guard = guard;
            let _ = client.scan_upstream_models(false).await;
        });
        true
    }

    /// Return the merged local + discovered model catalog without blocking caller HTTP responses
    /// on slow upstream `/models` probes unless `force_refresh` is explicitly requested.
    /// When the discovered cache is cold or expired, kicks off a deduplicated background refresh.
    pub async fn catalog_models_nonblocking(
        self: &Arc<Self>,
        force_refresh: bool,
    ) -> Vec<ModelConfig> {
        if force_refresh {
            return self.catalog_models(true).await;
        }
        if !self.is_upstream_scan_fresh() {
            let _ = self.spawn_background_upstream_scan();
        }
        self.assemble_catalog_models(&self.discovered_routes.load())
    }

    fn assemble_catalog_models(
        &self,
        discovered: &HashMap<String, ModelRoute>,
    ) -> Vec<ModelConfig> {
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

        for route in discovered.values() {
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

        by_id.into_values().collect()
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
            });
        }

        let mut seen_urls = HashSet::new();
        let mut unique_endpoints = Vec::new();
        for ep in endpoints {
            // Compute-share proxy endpoints intentionally block `/v1/models` (POST-only proxy)
            // and populate their model list through the compute-share catalog; skip probing
            // `/models` so background scans do not spam `status=405` warnings every minute.
            if is_compute_share_proxy_endpoint(&ep) {
                continue;
            }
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
                let mut ep_for_http = ep.clone();
                let mut used_oauth = false;
                if ep_for_http.api_key.trim().is_empty() {
                    if let Ok(Some(token)) = self
                        .resolve_provider_oauth_token(&ep.id, &ep.base_url, false)
                        .await
                    {
                        ep_for_http.api_key = token;
                        used_oauth = true;
                    }
                }
                let mut res = fetch_upstream_model_ids(&client, &url, &ep_for_http).await;
                if matches!(res, Err(401)) && used_oauth {
                    if let Ok(Some(fresh)) = self
                        .resolve_provider_oauth_token(&ep.id, &ep.base_url, true)
                        .await
                    {
                        ep_for_http.api_key = fresh;
                        res = fetch_upstream_model_ids(&client, &url, &ep_for_http).await;
                    }
                }
                let ids = match res {
                    Ok(ids) => ids,
                    Err(code) => {
                        tracing::warn!(
                            provider_id = %ep.id,
                            url = %url,
                            status = code,
                            "upstream /models scan returned non-success status"
                        );
                        Vec::new()
                    }
                };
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
        let mut effective_provider = provider.clone();
        let mut used_oauth = false;
        if effective_provider.api_key.trim().is_empty() {
            match self
                .resolve_provider_oauth_token(&provider.id, &provider.base_url, false)
                .await
            {
                Ok(Some(token)) => {
                    effective_provider.api_key = token;
                    used_oauth = true;
                }
                Ok(None) => {}
                Err(err) => {
                    return ProviderScanReport {
                        ok: false,
                        url: models_url,
                        status_code: None,
                        latency_ms: started.elapsed().as_millis() as u64,
                        discovered_count: 0,
                        model_ids: Vec::new(),
                        error: Some(err.to_string()),
                    };
                }
            }
        }

        let mut resp = match apply_provider_auth_and_headers(
            self.http
                .get(&models_url)
                .header("Accept", "application/json")
                .timeout(PROVIDER_PROBE_SCAN_TIMEOUT),
            &effective_provider,
        )
        .send()
        .await
        {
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

        if resp.status().as_u16() == 401 && used_oauth {
            if let Ok(Some(fresh_token)) = self
                .resolve_provider_oauth_token(&provider.id, &provider.base_url, true)
                .await
            {
                effective_provider.api_key = fresh_token;
                if let Ok(retry_resp) = apply_provider_auth_and_headers(
                    self.http
                        .get(&models_url)
                        .header("Accept", "application/json")
                        .timeout(PROVIDER_PROBE_SCAN_TIMEOUT),
                    &effective_provider,
                )
                .send()
                .await
                {
                    resp = retry_resp;
                }
            }
        }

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
        let mut route = ModelRoute {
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

        let mut used_oauth = false;
        if route.api_key.trim().is_empty() {
            match self
                .resolve_provider_oauth_token(&provider.id, &provider.base_url, false)
                .await
            {
                Ok(Some(token)) => {
                    route.api_key = token;
                    used_oauth = true;
                }
                Ok(None) => {}
                Err(err) => {
                    return ProviderTestReport {
                        ok: false,
                        protocol: provider.default_protocol,
                        endpoint_url: trimmed_base.to_owned(),
                        model: Some(target_model),
                        status_code: None,
                        latency_ms: 0,
                        reply_preview: None,
                        discovered_models,
                        error: Some(err.to_string()),
                    };
                }
            }
        }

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
        let (protocol, mut payload) = build_upstream_payload_with_format(&route, &req, None);
        if used_oauth && protocol == Protocol::OpenAiResponses {
            sanitize_openai_oauth_responses_payload(&mut payload);
        }
        let url = route.url(protocol);
        let started = Instant::now();

        let mut response = match apply_route_auth_and_headers(
            self.http
                .post(&url)
                .header("Accept", "text/event-stream, application/json")
                .header("Content-Type", "application/json")
                .timeout(PROVIDER_TEST_TIMEOUT)
                .json(&payload),
            &route,
            protocol,
            None,
        )
        .send()
        .await
        {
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

        if response.status().as_u16() == 401 && used_oauth {
            if let Ok(Some(fresh_token)) = self
                .resolve_provider_oauth_token(&provider.id, &provider.base_url, true)
                .await
            {
                route.api_key = fresh_token;
                if let Ok(retry_resp) = apply_route_auth_and_headers(
                    self.http
                        .post(&url)
                        .header("Accept", "text/event-stream, application/json")
                        .header("Content-Type", "application/json")
                        .timeout(PROVIDER_TEST_TIMEOUT)
                        .json(&payload),
                    &route,
                    protocol,
                    None,
                )
                .send()
                .await
                {
                    response = retry_resp;
                }
            }
        }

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

    fn first_enabled_route_sync(&self) -> Option<ModelRoute> {
        if let Some(ref store) = self.store {
            if let Ok(routes) = store.list_enabled_routes() {
                if let Some(route) = routes.into_iter().next() {
                    return Some(route);
                }
            }
        }
        if let Some(route) = self
            .memory_routes
            .load()
            .iter()
            .min_by(|(a, _), (b, _)| a.cmp(b))
            .map(|(_, r)| r.clone())
        {
            return Some(route);
        }
        self.discovered_routes
            .load()
            .iter()
            .min_by(|(a, _), (b, _)| a.cmp(b))
            .map(|(_, r)| r.clone())
    }

    pub async fn resolve(&self, requested_model: &str) -> Result<ModelRoute, LlmError> {
        let default = self.default_model();
        let default_trimmed = default.trim();
        let req_trimmed = requested_model.trim();
        let is_default_lookup = req_trimmed.is_empty();
        let model_id = if is_default_lookup {
            default_trimmed
        } else {
            req_trimmed
        };
        if let Some(auto_spec) = parse_auto_model_spec(model_id) {
            let candidates = self
                .resolve_auto_candidates(&auto_spec, false, false)
                .await?;
            return candidates
                .into_iter()
                .next()
                .ok_or_else(|| LlmError::ModelNotFound(AUTO_MODEL_ID.into()));
        }
        if model_id.is_empty() {
            if let Some(route) = self.first_enabled_route_sync() {
                return Ok(route);
            }
            let never_scanned = self
                .discovered_at
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none();
            if never_scanned {
                let scanned = self.scan_upstream_models(false).await;
                if let Some(route) = scanned
                    .iter()
                    .min_by(|(a, _), (b, _)| a.cmp(b))
                    .map(|(_, r)| r.clone())
                {
                    return Ok(route);
                }
            }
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

        // If the caller asked for the default model (empty or equal to a stale configured default)
        // and another enabled API route exists, self-heal to the first enabled route instead of
        // failing background tasks with `model not found`.
        if is_default_lookup || (!default_trimmed.is_empty() && model_id == default_trimmed) {
            if let Some(route) = self.first_enabled_route_sync() {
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

        // Include the configured system `default_model` (e.g. `glm-5.3`) as a cross-vendor
        // fallback when an agent overrides its model (e.g. `MiniMax-M4`) whose Token Plan
        // quota can exhaust independently of the default vendor on the same local router.
        let default_model = self.default_model();
        let default_trimmed = default_model.trim();
        if !default_trimmed.is_empty() && !seen_models.iter().any(|m| m == default_trimmed) {
            if let Ok(route) = self.resolve(default_trimmed).await {
                let primary_family = route_quota_billing_family(&candidates[0]);
                if route_quota_billing_family(&route) != primary_family {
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
            for route in &pool {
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
                candidates.push(route.clone());
                added += 1;
            }

            // Second pass: if no distinct-host provider was found, still allow cross-vendor
            // models behind the same local aggregator/router (different quota billing family)
            // so a single vendor's Token Plan exhaustion does not paralyze the session.
            if added == 0 {
                let mut used_families: Vec<String> =
                    candidates.iter().map(route_quota_billing_family).collect();
                for route in pool {
                    if added >= 2 {
                        break;
                    }
                    let family = route_quota_billing_family(&route);
                    if seen_models.iter().any(|m| m == &route.model_id)
                        || used_families.iter().any(|f| f == &family)
                    {
                        continue;
                    }
                    seen_models.push(route.model_id.clone());
                    used_families.push(family);
                    candidates.push(route);
                    added += 1;
                }
            }
        }

        Ok(candidates)
    }

    /// Resolve an ordered, health-aware candidate list for `model = "auto"` (or
    /// `"auto:<source>:<tier>"`).
    ///
    /// Ranking order (lower tuple wins):
    /// 1. Live health bucket: `0` healthy, `1` provider circuit open, `2` quota-exhausted (1h)
    ///    or same exhausted billing family (last resort only).
    /// 2. Tier match distance to target `AutoModelTier` (`fast` / `balanced` / `strong`),
    ///    typically supplied by System One / JEV pre-flight classification.
    /// 3. Channel preference: `astmora-official` (`0`) ahead of custom/third-party channels (`1`).
    /// 4. Member of an enabled capability group / configured default tie-break.
    ///
    /// After ranking, distinct quota-billing families are interleaved so an unexpected 429/502
    /// immediately fails over to another vendor instead of retrying siblings on the same quota.
    async fn resolve_auto_candidates(
        &self,
        spec: &AutoModelSpec,
        requires_vision: bool,
        requires_tools: bool,
    ) -> Result<Vec<ModelRoute>, LlmError> {
        let mut pool: Vec<ModelRoute> = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();

        fn push_unique(
            pool: &mut Vec<ModelRoute>,
            seen_ids: &mut HashSet<String>,
            route: ModelRoute,
        ) {
            if is_auto_chat_eligible_model(&route.model_id)
                && seen_ids.insert(route.model_id.clone())
            {
                pool.push(route);
            }
        }

        if let Some(ref store) = self.store {
            if let Ok(routes) = store.list_enabled_routes() {
                for r in routes {
                    push_unique(&mut pool, &mut seen_ids, r);
                }
            }
        }
        for r in self.memory_routes.load().values() {
            push_unique(&mut pool, &mut seen_ids, r.clone());
        }
        for r in self.discovered_routes.load().values() {
            push_unique(&mut pool, &mut seen_ids, r.clone());
        }

        if pool.is_empty() {
            let never_scanned = self
                .discovered_at
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none();
            if never_scanned {
                let scanned = self.scan_upstream_models(false).await;
                for r in scanned.into_values() {
                    push_unique(&mut pool, &mut seen_ids, r);
                }
            }
        }

        if pool.is_empty() {
            return Err(LlmError::ModelNotFound(AUTO_MODEL_ID.into()));
        }

        let groups: Vec<ModelGroupConfig> = self
            .store
            .as_ref()
            .and_then(|s| s.list_model_groups().ok())
            .unwrap_or_default();

        // Capability filtering (fail-open only if zero routes survive vision filter).
        let capable: Vec<ModelRoute> = pool
            .iter()
            .filter(|r| {
                let gid = find_group_of_model(&groups, &r.model_id)
                    .map(|g| g.id.as_str())
                    .unwrap_or("");
                route_supports_request(&groups, gid, &r.model_id, requires_vision, requires_tools)
            })
            .cloned()
            .collect();
        let mut filtered = if capable.is_empty() { pool } else { capable };

        let quota_exhausted = self.quota_exhausted_models_1h();
        let db_health = self
            .store
            .as_ref()
            .and_then(|s| s.auto_model_health_snapshot().ok())
            .unwrap_or_else(AutoModelHealthSnapshot::default);
        let (mem_hard_failed, mem_failed_families, mem_verified_ok) = self.auto_memory_health_snapshot();
        let (cooldown_models, cooldown_families) = self.active_cooldown_snapshot();

        let mut hard_failed_models: HashSet<String> = quota_exhausted.clone();
        hard_failed_models.extend(db_health.hard_failed_1h);
        hard_failed_models.extend(mem_hard_failed);
        hard_failed_models.extend(cooldown_models);

        let mut failed_families: HashSet<String> = filtered
            .iter()
            .filter(|r| {
                hard_failed_models.contains(&r.model_id)
                    && (db_health.vendor_auth_failed_1h.contains(&r.model_id)
                        || quota_exhausted.contains(&r.model_id))
            })
            .map(route_quota_billing_family)
            .collect();
        failed_families.extend(mem_failed_families);
        failed_families.extend(cooldown_families);

        let fallback_hints: HashSet<String> = first_env(&[
            "ASTMORA_NEXT_LLM_FALLBACK_MODELS",
            "ASTMORA_LLM_FALLBACK_MODELS",
        ])
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

        let default_model = self.default_model();
        let default_trimmed = default_model.trim();
        let target_tier = if requires_vision && spec.tier == AutoModelTier::Fast {
            AutoModelTier::Balanced
        } else {
            spec.tier
        };

        filtered.sort_by(|a, b| {
            let score = |r: &ModelRoute| {
                let fam = route_quota_billing_family(r);
                let is_failed = hard_failed_models.contains(&r.model_id)
                    || failed_families.contains(&fam);
                let health_bucket: u8 = if is_failed {
                    2
                } else if self.check_circuit(&r.provider_id).is_err() {
                    1
                } else {
                    0
                };
                let tier_dist = infer_route_model_tier(r, &groups).distance(target_tier);
                let verified_ok = !is_failed
                    && (mem_verified_ok.contains(&r.model_id)
                        || db_health.verified_ok_7d.contains_key(&r.model_id));
                let verified_rank: u8 = if verified_ok { 0 } else { 1 };
                let verified_hits: i64 = if verified_ok {
                    db_health
                        .verified_ok_7d
                        .get(&r.model_id)
                        .copied()
                        .unwrap_or(1)
                } else {
                    0
                };
                let official_rank: u8 = if is_official_provider_id(&r.provider_id) {
                    0
                } else {
                    1
                };
                let group_rank: u8 = if find_group_of_model(&groups, &r.model_id).is_some() {
                    0
                } else {
                    1
                };
                let default_rank: u8 = if (!default_trimmed.is_empty()
                    && r.model_id == default_trimmed)
                    || fallback_hints.contains(&r.model_id)
                {
                    0
                } else {
                    1
                };
                (
                    health_bucket,
                    tier_dist,
                    verified_rank,
                    Reverse(verified_hits),
                    official_rank,
                    group_rank,
                    default_rank,
                    Reverse(r.model_id.to_ascii_lowercase()),
                )
            };
            score(a).cmp(&score(b))
        });

        // Interleave distinct billing families first so a 429/401/404/502 immediately jumps
        // across vendors (e.g. minimax -> deepseek -> openai -> anthropic -> google -> glm),
        // then pad with at most 2 routes per billing family so one broken vendor cannot monopolize.
        const MAX_AUTO_CANDIDATES: usize = 12;
        const MAX_PER_FAMILY: usize = 2;
        let mut ordered: Vec<ModelRoute> = Vec::with_capacity(filtered.len().min(MAX_AUTO_CANDIDATES));
        let mut used_models: HashSet<String> = HashSet::new();
        let mut family_counts: HashMap<String, usize> = HashMap::new();

        for r in &filtered {
            if ordered.len() >= MAX_AUTO_CANDIDATES {
                break;
            }
            let fam = route_quota_billing_family(r);
            if !family_counts.contains_key(&fam) && used_models.insert(r.model_id.clone()) {
                family_counts.insert(fam, 1);
                ordered.push(r.clone());
            }
        }
        for r in filtered {
            if ordered.len() >= MAX_AUTO_CANDIDATES {
                break;
            }
            let fam = route_quota_billing_family(&r);
            let cnt = family_counts.get(&fam).copied().unwrap_or(0);
            if cnt < MAX_PER_FAMILY && used_models.insert(r.model_id.clone()) {
                family_counts.insert(fam, cnt + 1);
                ordered.push(r);
            }
        }

        Ok(ordered)
    }

    fn auto_memory_health_snapshot(&self) -> (HashSet<String>, HashSet<String>, HashSet<String>) {
        let now = Instant::now();
        let failed_models = {
            let mut map = self
                .auto_hard_failed
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.retain(|_, ts| now.saturating_duration_since(*ts) < AUTO_MODEL_HARD_FAILURE_TTL);
            map.keys().cloned().collect()
        };
        let failed_families = {
            let mut map = self
                .auto_failed_families
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.retain(|_, ts| now.saturating_duration_since(*ts) < AUTO_MODEL_HARD_FAILURE_TTL);
            map.keys().cloned().collect()
        };
        let verified_ok = self
            .auto_verified_ok
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        (failed_models, failed_families, verified_ok)
    }

    fn record_auto_model_hard_failure(
        &self,
        model_id: &str,
        billing_family: &str,
        poison_family: bool,
    ) {
        let now = Instant::now();
        self.auto_hard_failed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(model_id.to_owned(), now);
        self.auto_verified_ok
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(model_id);
        if poison_family {
            self.auto_failed_families
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(billing_family.to_owned(), now);
        }
    }

    fn active_cooldown_snapshot(&self) -> (HashSet<String>, HashSet<String>) {
        let now = Instant::now();
        let models = {
            let mut map = self
                .model_cooldowns
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.retain(|_, exp| *exp > now);
            map.keys().cloned().collect()
        };
        let families = {
            let mut map = self
                .family_cooldowns
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            map.retain(|_, exp| *exp > now);
            map.keys().cloned().collect()
        };
        (models, families)
    }

    fn record_model_cooldown(
        &self,
        model_id: &str,
        billing_family: &str,
        duration: Duration,
        include_family: bool,
    ) {
        let expires_at = Instant::now() + duration;
        self.model_cooldowns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(model_id.to_owned(), expires_at);
        if include_family {
            self.family_cooldowns
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(billing_family.to_owned(), expires_at);
        }
    }

    fn record_transient_upstream_cooldown(&self, model_id: &str, billing_family: &str) -> Duration {
        let strikes = {
            let mut map = self
                .model_upstream_strikes
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let entry = map.entry(model_id.to_owned()).or_insert(0);
            *entry = entry.saturating_add(1).min(8);
            *entry
        };
        let secs = 30u64
            .saturating_mul(1u64 << strikes.saturating_sub(1).min(4))
            .min(300);
        let dur = Duration::from_secs(secs);
        self.record_model_cooldown(model_id, billing_family, dur, false);
        dur
    }

    fn record_auto_model_success(&self, model_id: &str, billing_family: &str) {
        self.auto_hard_failed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(model_id);
        self.auto_failed_families
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(billing_family);
        self.model_cooldowns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(model_id);
        self.model_upstream_strikes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(model_id);
        self.family_cooldowns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(billing_family);
        self.auto_verified_ok
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(model_id.to_owned());
    }

    /// Task #81: ordered failover plan for `requested_model` under capability
    /// groups. Returns candidate routes plus per-candidate group attribution.
    ///
    /// Ordering (same-group-first):
    /// 1. If `requested_model` is `"auto"` (or `"auto:<source>:<tier>"`), resolves
    ///    healthy candidates via [`Self::resolve_auto_candidates`].
    /// 2. Otherwise: the primary route itself, followed by remaining members of the
    ///    primary's capability group, optional chained fallback group, or legacy fallbacks.
    async fn resolve_grouped_candidates(
        &self,
        requested_model: &str,
        req: &CompletionRequest,
    ) -> Result<GroupedCandidatePlan, LlmError> {
        let requires_vision = req.messages.iter().any(|m| !m.images.is_empty());
        let requires_tools = !req.tools.is_empty();

        let effective_lookup = if requested_model.trim().is_empty() {
            self.default_model()
        } else {
            requested_model.trim().to_owned()
        };
        if let Some(auto_spec) = parse_auto_model_spec(&effective_lookup) {
            let candidates = self
                .resolve_auto_candidates(&auto_spec, requires_vision, requires_tools)
                .await?;
            let groups: Vec<ModelGroupConfig> = self
                .store
                .as_ref()
                .and_then(|s| s.list_model_groups().ok())
                .unwrap_or_default();
            let mut group_of: HashMap<String, String> = HashMap::new();
            for c in &candidates {
                if let Some(g) = find_group_of_model(&groups, &c.model_id) {
                    group_of.insert(c.model_id.clone(), g.id.clone());
                }
            }
            let primary_group_id = candidates
                .first()
                .and_then(|c| group_of.get(&c.model_id).cloned());
            let source_tag = if auto_spec.source == "systemone" {
                "jev"
            } else {
                auto_spec.source.as_str()
            };
            let reason = format!("auto:{source_tag}:{}", auto_spec.tier.as_str());
            return Ok(GroupedCandidatePlan {
                candidates,
                group_of,
                primary_group_id,
                auto_route_reason: Some(reason),
            });
        }

        let primary = self.resolve(requested_model).await?;
        let groups: Vec<ModelGroupConfig> = self
            .store
            .as_ref()
            .and_then(|s| s.list_model_groups().ok())
            .unwrap_or_default();
        let primary_group = find_group_of_model(&groups, &primary.model_id);

        // Un-grouped primary: preserve legacy ordering & zero group semantics.
        let Some(group) = primary_group else {
            let legacy = self.resolve_candidates(requested_model).await?;
            return Ok(GroupedCandidatePlan {
                candidates: legacy,
                group_of: HashMap::new(),
                primary_group_id: None,
                auto_route_reason: None,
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
            auto_route_reason: None,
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
        if is_official_provider_id(provider_id)
            && matches!(error, LlmError::UpstreamHttp(401 | 403 | 404, _))
        {
            // Multi-model router gateway (`astmora-official`): per-model 404
            // or per-upstream-vendor 401/403 must NOT trip the shared gateway
            // circuit breaker for unrelated healthy models on the same router.
            tracing::warn!(
                provider_id = provider_id,
                error = %error,
                "per-model/per-vendor HTTP 401/403/404 on official aggregator; exempting gateway circuit-breaker count"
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
        max_transport_retries_override: Option<usize>,
        cancel: &mut Option<&mut watch::Receiver<bool>>,
    ) -> Result<Result<reqwest::Response, (u16, String)>, LlmError> {
        let mut effective_route = route.clone();
        let mut used_oauth = false;
        let mut oauth_refreshed_on_401 = false;
        if effective_route.api_key.trim().is_empty() {
            if let Some(token) = self
                .resolve_provider_oauth_token(&route.provider_id, &route.base_url, false)
                .await?
            {
                effective_route.api_key = token;
                used_oauth = true;
            }
        }
        let mut effective_payload = if used_oauth && protocol == Protocol::OpenAiResponses {
            let mut cloned = payload.clone();
            sanitize_openai_oauth_responses_payload(&mut cloned);
            cloned
        } else {
            payload.clone()
        };
        let mut responses_replay_stripped = false;

        let effective_transport_retries = max_transport_retries_override
            .map(|cap| llm_max_retries().min(cap))
            .unwrap_or_else(llm_max_retries);
        let max_body_retries = llm_max_retries().min(MAX_TRANSIENT_HTTP_BODY_RETRIES);
        let grok_conv_id = if effective_route.vendor == Vendor::Grok {
            window_id.and_then(format_grok_conv_id)
        } else {
            None
        };
        let mut body_attempt = 0usize;
        loop {
            let http_req = apply_route_auth_and_headers(
                self.http
                    .post(url)
                    .header("Accept", "text/event-stream")
                    .header("Content-Type", "application/json")
                    .json(&effective_payload),
                &effective_route,
                protocol,
                grok_conv_id.as_deref(),
            );
            let response = match send_for_stream_with_timeouts(
                http_req,
                cancel.as_deref_mut(),
                effective_transport_retries,
                Duration::from_secs(1),
                header_timeout,
                MAX_HEADER_STALL_RETRIES,
            )
            .await
            {
                Ok(resp) => resp,
                Err(LlmError::UpstreamHttp(code, snippet)) => {
                    return Ok(Err((code, snippet)));
                }
                Err(err) => return Err(err),
            };
            if response.status().is_success() {
                return Ok(Ok(response));
            }
            let code = response.status().as_u16();
            if code == 401 && used_oauth && !oauth_refreshed_on_401 {
                oauth_refreshed_on_401 = true;
                if let Some(fresh_token) = self
                    .resolve_provider_oauth_token(&route.provider_id, &route.base_url, true)
                    .await?
                {
                    effective_route.api_key = fresh_token;
                    continue;
                }
            }
            let retry_after = parse_retry_after_secs(response.headers());
            let body_text = response.text().await.unwrap_or_default();
            let snippet: String = body_text.chars().take(2048).collect();
            if code == 400
                && protocol == Protocol::OpenAiResponses
                && !responses_replay_stripped
                && is_responses_replay_artifact_400(&snippet)
                && strip_responses_replay_artifacts(&mut effective_payload)
            {
                responses_replay_stripped = true;
                tracing::warn!(
                    model_id = %route.model_id,
                    error = %snippet,
                    "Responses upstream rejected replayed item ID or encrypted reasoning; retrying once with sanitized stateless input"
                );
                continue;
            }
            // Body-retry HTTP 400/429/500 here so deterministic quota/billing exhaustion
            // (e.g. 429 `upstream stopped after quota exhaustion` or 500 code `2056`) is
            // rejected by `is_retryable_http_body` and fails over immediately in 0 retries,
            // while transient rate limits still get bounded jittered backoff.
            let body_retry_eligible =
                matches!(code, 400 | 429 | 500) && is_retryable_http_body(code, &snippet);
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
                body_attempt += 1;
                sleep_with_cancel(delay, cancel.as_deref_mut()).await?;
                continue;
            }
            return Ok(Err((code, snippet)));
        }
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
        let is_auto_mode = plan.auto_route_reason.is_some();
        if let (Some(reason), Some(first)) = (plan.auto_route_reason.as_deref(), candidates.first())
        {
            tracing::info!(
                auto_reason = %reason,
                selected_model = %first.model_id,
                provider_id = %first.provider_id,
                candidate_count = candidates.len(),
                "auto model router selected healthy candidate"
            );
        }
        let mut failover_ctx = FailoverLogContext {
            requested_model: if is_auto_mode {
                AUTO_MODEL_ID.to_owned()
            } else {
                req.model.trim().to_owned()
            },
            group_of: plan.group_of,
            primary_group_id: plan.primary_group_id,
            failover_reason: plan.auto_route_reason,
        };
        let mut last_error: Option<LlmError> = None;
        let mut connected: Option<(ModelRoute, Protocol, Value, Instant, reqwest::Response)> = None;
        let mut circuit_retried = false;
        // Task #81: llm_health quota_exhausted_1h pre-check — models whose
        // trailing hour is exclusively quota/billing errors can never recover
        // by retrying; skip them (and siblings in the same provider+vendor
        // billing family, e.g. MiniMax-M4 -> MiniMax-M3.1-Flash sharing one
        // MiniMax Token Plan) as failover candidates, while still attempting
        // the *requested* model itself (`idx == 0`) so a fresh quota top-up is
        // honored.
        let mut quota_exhausted = self.quota_exhausted_models_1h();
        let (cooldown_models, cooldown_families) = self.active_cooldown_snapshot();
        quota_exhausted.extend(cooldown_models);
        let mut quota_exhausted_families: HashSet<String> = candidates
            .iter()
            .filter(|c| quota_exhausted.contains(&c.model_id))
            .map(route_quota_billing_family)
            .collect();
        quota_exhausted_families.extend(cooldown_families);

        for (idx, route) in candidates.iter().enumerate() {
            let route_family = route_quota_billing_family(route);
            let next_viable_before_call = next_viable_candidate(
                &candidates[idx + 1..],
                &quota_exhausted,
                &quota_exhausted_families,
            );
            let is_exhausted_or_cooled = quota_exhausted.contains(&route.model_id)
                || quota_exhausted_families.contains(&route_family);
            // Skip exhausted/cooled candidates — INCLUDING `idx == 0` — whenever a viable
            // backup exists, eliminating per-round wasted 429 round-trips across multi-round turns.
            // When `idx == 0` is the sole viable candidate, still attempt it to allow recovery.
            if is_exhausted_or_cooled && (idx > 0 || next_viable_before_call.is_some()) {
                let next_viable = next_viable_before_call;
                let same_family_skip = !quota_exhausted.contains(&route.model_id);
                tracing::warn!(
                    skip_model = %route.model_id,
                    billing_family = %route_family,
                    same_family_skip,
                    is_primary_cooldown_skip = idx == 0,
                    next_model = next_viable.map(|c| c.model_id.as_str()).unwrap_or_default(),
                    "LLM candidate skipped: quota/billing cooldown active (fast failover)"
                );
                if failover_ctx.primary_group_id.is_some() {
                    failover_ctx.failover_reason = Some(if same_family_skip {
                        "same_group_failover:skipped_quota_exhausted_family".to_owned()
                    } else {
                        "same_group_failover:skipped_quota_exhausted_1h".to_owned()
                    });
                }
                if last_error.is_none() {
                    last_error = Some(LlmError::CircuitOpen(format!(
                        "{}: llm_health quota_exhausted_1h; switching to a same-group backup model or topping up the plan",
                        route.model_id
                    )));
                }
                continue;
            }
            if let Err(err) = self.check_circuit(&route.provider_id) {
                if let Some(next) = next_viable_before_call {
                    if failover_ctx.primary_group_id.is_some() {
                        failover_ctx.failover_reason =
                            Some("same_group_failover:provider_circuit_open".to_owned());
                    }
                    tracing::warn!(
                        from_model = %route.model_id,
                        from_provider = %route.provider_id,
                        next_model = %next.model_id,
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
                    next_model = next_viable_before_call.map(|c| c.model_id.as_str()).unwrap_or_default(),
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
            // When a viable backup candidate exists, cap in-route transport retries to 1 (~2s)
            // so transient 429/502/503 fail over promptly instead of sleeping 63s on a sick route.
            let transport_retry_cap = next_viable_before_call.map(|_| 1usize);
            let response = match self
                .send_route_stream_request(
                    route,
                    protocol,
                    &url,
                    &payload,
                    header_timeout,
                    req.window_id.as_deref(),
                    transport_retry_cap,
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
                    let vendor_auth_rejected =
                        matches!(code, 401 | 403) && is_vendor_auth_rejected_text(&snippet);
                    if classified.is_quota_billing_class() || vendor_auth_rejected {
                        quota_exhausted_families.insert(route_family.clone());
                        self.record_auto_model_hard_failure(&route.model_id, &route_family, true);
                        self.record_model_cooldown(
                            &route.model_id,
                            &route_family,
                            Duration::from_secs(600),
                            true,
                        );
                    } else if matches!(code, 429 | 502 | 503 | 504) {
                        // Transient rate-limit 429 or upstream gateway 502/503/504 ("all upstreams
                        // failed" / router_error): apply exponential per-model cooldown
                        // (30s -> 60s -> 120s -> 240s -> 300s cap) so sustained model outages
                        // jump straight to healthy backups in 0ms without tripping provider CB.
                        let cd = self.record_transient_upstream_cooldown(&route.model_id, &route_family);
                        tracing::warn!(
                            model = %route.model_id,
                            http_status = code,
                            cooldown_secs = cd.as_secs(),
                            "per-model exponential upstream cooldown applied"
                        );
                    } else if matches!(code, 401 | 403 | 404) {
                        self.record_auto_model_hard_failure(&route.model_id, &route_family, false);
                        self.record_model_cooldown(
                            &route.model_id,
                            &route_family,
                            Duration::from_secs(300),
                            false,
                        );
                    }
                    // Task #81: quota/billing (2056/402), 429 and 5xx are
                    // transferable conditions — when the route sits in a
                    // capability group, the next in-group healthy member is
                    // tried before anything weaker. In `auto` mode, per-model
                    // 401..=404 also immediately fail over even on candidate 0.
                    let failover_eligible = is_failover_eligible_error(&classified)
                        || is_retryable_http_body(code, &snippet)
                        || (500..=599).contains(&code)
                        || ((is_auto_mode || idx > 0) && matches!(code, 401..=404));
                    let next_viable = next_viable_candidate(
                        &candidates[idx + 1..],
                        &quota_exhausted,
                        &quota_exhausted_families,
                    );
                    if let Some(next) = next_viable.filter(|_| failover_eligible) {
                        if is_auto_mode {
                            let base = failover_ctx
                                .failover_reason
                                .clone()
                                .unwrap_or_else(|| "auto".to_owned());
                            let prefix = base.split("+failover:").next().unwrap_or(&base);
                            failover_ctx.failover_reason =
                                Some(format!("{prefix}+failover:http_{code}"));
                        } else if failover_ctx.primary_group_id.is_some() {
                            failover_ctx.failover_reason = Some(format!(
                                "same_group_failover:http_{code}"
                            ));
                        }
                        tracing::warn!(
                            from_model = %route.model_id,
                            next_model = %next.model_id,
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
                    if error.is_quota_billing_class() {
                        quota_exhausted_families.insert(route_family.clone());
                        self.record_model_cooldown(
                            &route.model_id,
                            &route_family,
                            Duration::from_secs(600),
                            true,
                        );
                    } else if error.is_upstream_class() {
                        let cd = self
                            .record_transient_upstream_cooldown(&route.model_id, &route_family);
                        tracing::warn!(
                            model = %route.model_id,
                            cooldown_secs = cd.as_secs(),
                            error = %error,
                            "pre-stream upstream failure triggered per-model exponential cooldown"
                        );
                    }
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
                    let next_viable = next_viable_candidate(
                        &candidates[idx + 1..],
                        &quota_exhausted,
                        &quota_exhausted_families,
                    );
                    if let Some(next) = next_viable {
                        if failover_ctx.primary_group_id.is_some() {
                            failover_ctx.failover_reason =
                                Some("same_group_failover:pre_stream_error".to_owned());
                        }
                        tracing::warn!(
                            from_model = %route.model_id,
                            next_model = %next.model_id,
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
                            Some(1),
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
        let route_family = route_quota_billing_family(&route);
        self.record_auto_model_success(&route.model_id, &route_family);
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

/// Derive a deterministic UUID-shaped sticky conversation ID (`x-grok-conv-id`)
/// from a session window ID so xAI/Grok routes pin multi-round turns onto the same
/// KV prefix cache shard.
fn format_grok_conv_id(window_id: &str) -> Option<String> {
    let trimmed = window_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for (i, b) in trimmed.as_bytes().iter().enumerate() {
        h1 ^= (*b as u64).wrapping_add(i as u64);
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 ^= (*b as u64).wrapping_mul(31).wrapping_add((i as u64) << 3);
        h2 = h2.wrapping_mul(0x100000001b3);
    }
    // Stamp RFC-4122 v4/variant nibbles so strict UUID validators accept it.
    let bytes = [
        ((h1 >> 56) & 0xff) as u8,
        ((h1 >> 48) & 0xff) as u8,
        ((h1 >> 40) & 0xff) as u8,
        ((h1 >> 32) & 0xff) as u8,
        ((h1 >> 24) & 0xff) as u8,
        ((h1 >> 16) & 0xff) as u8,
        ((((h1 >> 8) & 0x0f) as u8) | 0x40),
        (h1 & 0xff) as u8,
        ((((h2 >> 56) & 0x3f) as u8) | 0x80),
        ((h2 >> 48) & 0xff) as u8,
        ((h2 >> 40) & 0xff) as u8,
        ((h2 >> 32) & 0xff) as u8,
        ((h2 >> 24) & 0xff) as u8,
        ((h2 >> 16) & 0xff) as u8,
        ((h2 >> 8) & 0xff) as u8,
        (h2 & 0xff) as u8,
    ];
    Some(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5],
        bytes[6], bytes[7],
        bytes[8], bytes[9],
        bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    ))
}

fn apply_route_auth_and_headers(
    mut req: reqwest::RequestBuilder,
    route: &ModelRoute,
    protocol: Protocol,
    grok_conv_id: Option<&str>,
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
    let mut has_grok_conv_id = false;
    if let Some(headers) = route.extra_headers.as_object() {
        for (k, v) in headers {
            if k.eq_ignore_ascii_case("anthropic-version") {
                has_anthropic_version = true;
            }
            if k.eq_ignore_ascii_case("x-grok-conv-id") {
                has_grok_conv_id = true;
            }
            if let Some(val) = v.as_str() {
                req = req.header(k, val);
            }
        }
    }
    if protocol == Protocol::AnthropicMessages && !has_anthropic_version {
        req = req.header("anthropic-version", "2023-06-01");
    }
    if route.vendor == Vendor::Grok && !has_grok_conv_id {
        if let Some(conv_id) = grok_conv_id {
            req = req.header("x-grok-conv-id", conv_id);
        }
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

fn is_compute_share_proxy_endpoint(ep: &ProviderConfig) -> bool {
    ep.id.trim().starts_with("share.")
        || ep
            .base_url
            .to_ascii_lowercase()
            .contains("/api/compute-share/proxy/")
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

/// Extract plain text from a Responses API message item's `content` (either string or array of
/// `{type: "input_text" | "text", text: "..."}` parts).
fn extract_responses_item_text(item: &Value) -> String {
    match item.get("content") {
        Some(Value::String(s)) => s.trim().to_owned(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| {
                p.get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// OpenAI "Sign in with ChatGPT" (`chatgpt.tokens.use.direct`) enforces a narrower
/// `/v1/responses` contract than API-key billing:
/// - `store: false` and `stream: true` are mandatory
/// - top-level `instructions` is required (system messages inside `input[]` are hoisted out)
/// - fields such as `max_output_tokens`, `temperature`, `prompt_cache_key`, etc. are rejected
///   with HTTP 400 Unsupported parameter.
pub fn sanitize_openai_oauth_responses_payload(payload: &mut Value) {
    let Some(map) = payload.as_object_mut() else {
        return;
    };
    map.insert("stream".into(), json!(true));
    map.insert("store".into(), json!(false));

    let mut instruction_parts: Vec<String> = Vec::new();
    if let Some(existing) = map
        .get("instructions")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        instruction_parts.push(existing.to_owned());
    }

    if let Some(Value::Array(items)) = map.get_mut("input") {
        let mut kept = Vec::with_capacity(items.len());
        for mut item in items.drain(..) {
            let is_system = item
                .get("role")
                .and_then(Value::as_str)
                .is_some_and(|r| r.eq_ignore_ascii_case("system"));
            if is_system {
                let text = extract_responses_item_text(&item);
                if !text.is_empty() {
                    instruction_parts.push(text);
                }
                continue;
            }
            let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
            if item_type == "reasoning" {
                let has_encrypted = item
                    .get("encrypted_content")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty());
                let valid_openai_id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| id.starts_with("rs"));
                if !has_encrypted || !valid_openai_id {
                    continue;
                }
            } else if item_type == "message" {
                if let Some(obj) = item.as_object_mut() {
                    obj.remove("id");
                }
            } else if item_type == "function_call" {
                if let Some(obj) = item.as_object_mut() {
                    let missing_call_id = obj
                        .get("call_id")
                        .and_then(Value::as_str)
                        .is_none_or(|s| s.trim().is_empty());
                    if missing_call_id {
                        if let Some(id_val) = obj.get("id").cloned() {
                            obj.insert("call_id".into(), id_val);
                        }
                    }
                    obj.remove("id");
                }
            }
            kept.push(item);
        }
        if kept.is_empty() {
            kept.push(json!({
                "type": "message",
                "role": "user",
                "content": [{ "type": "input_text", "text": "." }],
            }));
        }
        *items = kept;
    }

    let instructions = if instruction_parts.is_empty() {
        "You are a helpful assistant.".to_owned()
    } else {
        instruction_parts.join("\n\n")
    };
    map.insert("instructions".into(), json!(instructions));

    for unsupported in [
        "max_output_tokens",
        "temperature",
        "prompt_cache_key",
        "prompt_cache_retention",
        "safety_identifier",
        "user",
        "background",
        "conversation",
        "max_tool_calls",
        "metadata",
        "moderation",
        "multi_agent",
        "prompt",
        "top_logprobs",
        "top_p",
        "truncation",
        "previous_response_id",
        "service_tier",
        "stream_options",
    ] {
        map.remove(unsupported);
    }
}

/// Detects OpenAI Responses API HTTP 400 errors caused by replayed item IDs or cross-provider /
/// cross-organization `encrypted_content` in `input[]` (e.g. `Invalid 'input[0].id': '..._rs'.
/// Expected an ID that begins with 'rs'.` or unverifiable `encrypted_content`).
fn is_responses_replay_artifact_400(snippet: &str) -> bool {
    let lower = snippet.to_ascii_lowercase();
    if lower.contains("encrypted_content") {
        return true;
    }
    lower.contains("input[")
        && (lower.contains(".id")
            || lower.contains("expected an id")
            || lower.contains("not found")
            || lower.contains("invalid"))
}

/// Strips replayed `reasoning` items and item-level `id` fields (preserving `call_id` on
/// `function_call` items) from a Responses API `input[]` array so a rejected stateful replay can
/// cleanly fall back to stateless input. Returns `true` if the payload was modified.
fn strip_responses_replay_artifacts(payload: &mut Value) -> bool {
    let Some(items) = payload
        .as_object_mut()
        .and_then(|m| m.get_mut("input"))
        .and_then(Value::as_array_mut)
    else {
        return false;
    };
    let mut changed = false;
    let mut kept = Vec::with_capacity(items.len());
    for mut item in items.drain(..) {
        let is_reasoning = item.get("type").and_then(Value::as_str) == Some("reasoning");
        if is_reasoning {
            changed = true;
            continue;
        }
        let is_function_call = item.get("type").and_then(Value::as_str) == Some("function_call");
        if let Some(obj) = item.as_object_mut() {
            if is_function_call {
                let missing_call_id = obj
                    .get("call_id")
                    .and_then(Value::as_str)
                    .is_none_or(|s| s.trim().is_empty());
                if missing_call_id {
                    if let Some(id_val) = obj.get("id").cloned() {
                        obj.insert("call_id".into(), id_val);
                    }
                }
            }
            if obj.remove("id").is_some() {
                changed = true;
            }
        }
        kept.push(item);
    }
    if kept.is_empty() {
        return false;
    }
    *items = kept;
    changed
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
            if let Some(visibility) = item.get("visibility").and_then(Value::as_str) {
                if !visibility.eq_ignore_ascii_case("list") {
                    continue;
                }
            }
            let id = item
                .as_str()
                .or_else(|| item.get("id").and_then(Value::as_str))
                .or_else(|| item.get("slug").and_then(Value::as_str))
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
    if let Some(detail) = val.get("detail") {
        if let Some(msg) = detail.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(msg.to_owned());
        }
        if let Some(msg) = detail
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
) -> Result<Vec<String>, u16> {
    let req = apply_provider_auth_and_headers(
        http.get(url)
            .header("Accept", "application/json")
            .timeout(UPSTREAM_MODEL_SCAN_TIMEOUT),
        ep,
    );
    let Ok(resp) = req.send().await else {
        return Err(0);
    };
    if !resp.status().is_success() {
        return Err(resp.status().as_u16());
    }
    let Ok(body) = resp.json::<Value>().await else {
        return Ok(Vec::new());
    };
    Ok(extract_upstream_model_ids(&body))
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

    #[tokio::test]
    async fn oauth_provider_hydrates_bearer_filters_visibility_and_refreshes_on_401() {
        use axum::{
            extract::Form,
            http::{HeaderMap, StatusCode},
            routing::{get, post},
            Json, Router,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        let refresh_count = Arc::new(AtomicUsize::new(0));
        let refresh_count_srv = refresh_count.clone();

        let app = Router::new()
            .route(
                "/oauth/token",
                post(move |Form(form): Form<HashMap<String, String>>| {
                    let hits = refresh_count_srv.clone();
                    async move {
                        assert_eq!(form.get("grant_type").map(String::as_str), Some("refresh_token"));
                        assert_eq!(form.get("refresh_token").map(String::as_str), Some("rt-old"));
                        hits.fetch_add(1, Ordering::SeqCst);
                        Json(json!({
                            "access_token": "tok-fresh",
                            "refresh_token": "rt-new",
                            "expires_in": 3600,
                            "scope": crate::llm::oauth::OPENAI_OAUTH_SCOPE,
                        }))
                    }
                }),
            )
            .route(
                "/v1/models",
                get(|headers: HeaderMap| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth == "Bearer tok-stale" {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": { "message": "expired token" } })),
                        );
                    }
                    assert_eq!(auth, "Bearer tok-fresh");
                    (
                        StatusCode::OK,
                        Json(json!({
                            "models": [
                                { "slug": "gpt-5.4", "display_name": "GPT-5.4", "visibility": "list" },
                                { "slug": "gpt-5.4-hidden", "display_name": "Hidden", "visibility": "hide" }
                            ]
                        })),
                    )
                }),
            )
            .route(
                "/v1/responses",
                post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    assert_eq!(auth, "Bearer tok-fresh");
                    assert_eq!(body.get("store").and_then(Value::as_bool), Some(false));
                    assert_eq!(body.get("stream").and_then(Value::as_bool), Some(true));
                    assert!(
                        body.get("max_output_tokens").is_none(),
                        "Sign in with ChatGPT /v1/responses rejects max_output_tokens"
                    );
                    assert!(
                        body.get("temperature").is_none(),
                        "Sign in with ChatGPT /v1/responses rejects temperature"
                    );
                    assert!(
                        body.get("prompt_cache_key").is_none(),
                        "Sign in with ChatGPT /v1/responses rejects prompt_cache_key"
                    );
                    (
                        StatusCode::OK,
                        Json(json!({
                            "id": "resp_1",
                            "output_text": "OK",
                            "status": "completed"
                        })),
                    )
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let store = LlmStore::open_in_memory().unwrap();
        let base_url = format!("http://{addr}/v1");
        store
            .upsert_provider(&ProviderConfig {
                id: "openai".into(),
                vendor: "openai".into(),
                base_url: base_url.clone(),
                api_key: String::new(),
                default_protocol: Protocol::OpenAiResponses,
                extra_headers: json!({}),
                enabled: true,
            })
            .unwrap();
        store
            .upsert_provider_oauth(&crate::llm::ProviderOAuthRecord {
                provider_id: "openai".into(),
                vendor: "openai".into(),
                client_id: "oaiapp_test".into(),
                access_token: "tok-stale".into(),
                refresh_token: "rt-old".into(),
                expires_at: Utc::now() + chrono::Duration::hours(1),
                scope: crate::llm::oauth::OPENAI_OAUTH_SCOPE.into(),
                account_email: Some("dev@example.com".into()),
                account_name: Some("Dev".into()),
                account_sub: Some("sub-1".into()),
                updated_at: Utc::now(),
            })
            .unwrap();

        let client = ApiLlmClient::new(Some(store.clone()), "gpt-5.4")
            .unwrap()
            .with_oauth_endpoints(OpenAiOAuthEndpoints {
                authorize_url: format!("http://{addr}/oauth/authorize"),
                token_url: format!("http://{addr}/oauth/token"),
                revoke_url: format!("http://{addr}/oauth/revoke"),
                resource: base_url.clone(),
                agent_name_hint: "Astmora".into(),
                preferred_port: None,
            });

        let provider = store.list_providers().unwrap().pop().unwrap();
        let scan = client.scan_provider_models(&provider).await;
        assert!(scan.ok, "scan failed: {:?}", scan.error);
        assert_eq!(scan.model_ids, vec!["gpt-5.4"]);
        assert_eq!(refresh_count.load(Ordering::SeqCst), 1);

        let test_rep = client.test_provider(&provider, Some("gpt-5.4")).await;
        assert!(test_rep.ok, "test failed: {:?}", test_rep.error);
        assert_eq!(test_rep.reply_preview.as_deref(), Some("OK"));
        // Second call reused the freshly rotated token without extra refresh.
        assert_eq!(refresh_count.load(Ordering::SeqCst), 1);

        // Global scan_upstream_models also discovers `slug` models via OAuth.
        let scanned = client.scan_upstream_models(true).await;
        assert!(scanned.contains_key("gpt-5.4"));
        assert!(!scanned.contains_key("gpt-5.4-hidden"));

        // Sanitizer hoists system messages into required top-level `instructions`,
        // forces `store: false` / `stream: true`, and strips unsupported params.
        let mut raw = json!({
            "model": "gpt-5.4",
            "store": true,
            "stream": false,
            "max_output_tokens": 4096,
            "temperature": 0.2,
            "prompt_cache_key": "astmora:hub:main",
            "input": [
                { "type": "message", "role": "system", "content": [{ "type": "input_text", "text": "Be concise." }] },
                { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "Hi" }] }
            ]
        });
        sanitize_openai_oauth_responses_payload(&mut raw);
        assert_eq!(raw["store"], json!(false));
        assert_eq!(raw["stream"], json!(true));
        assert_eq!(raw["instructions"], json!("Be concise."));
        assert!(raw.get("max_output_tokens").is_none());
        assert!(raw.get("temperature").is_none());
        assert!(raw.get("prompt_cache_key").is_none());
        let input = raw["input"].as_array().unwrap();
        assert_eq!(input.len(), 1);
        assert_eq!(input[0]["role"], json!("user"));

        let mut no_sys = json!({
            "model": "gpt-5.4",
            "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "Ping" }] }]
        });
        sanitize_openai_oauth_responses_payload(&mut no_sys);
        assert!(
            no_sys["instructions"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty()),
            "OAuth responses payload must always provide non-empty top-level instructions"
        );

        // Foreign Responses item IDs (e.g. `<32hex>_rs`, `_msg`, `_fc`) are dropped/stripped
        // while genuine OpenAI `rs_...` encrypted reasoning and `function_call.call_id` stay intact.
        let mut cross_provider = json!({
            "model": "gpt-5.6-luna",
            "input": [
                {
                    "type": "reasoning",
                    "id": "076375cef9d29f45b99a31efc6fb3ea7_rs",
                    "encrypted_content": "foreign_blob",
                    "summary": []
                },
                {
                    "type": "reasoning",
                    "id": "rs_openai_valid",
                    "encrypted_content": "openai_blob",
                    "summary": []
                },
                {
                    "type": "message",
                    "id": "076375cef9d29f45b99a31efc6fb3ea7_msg",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": "hi" }]
                },
                {
                    "type": "function_call",
                    "id": "076375cef9d29f45b99a31efc6fb3ea7_fc",
                    "call_id": "call_abc",
                    "name": "read",
                    "arguments": "{}"
                },
                {
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": "next" }]
                }
            ]
        });
        sanitize_openai_oauth_responses_payload(&mut cross_provider);
        let cleaned = cross_provider["input"].as_array().unwrap();
        assert_eq!(cleaned.len(), 4);
        assert_eq!(cleaned[0]["type"], json!("reasoning"));
        assert_eq!(cleaned[0]["id"], json!("rs_openai_valid"));
        assert_eq!(cleaned[1]["type"], json!("message"));
        assert!(cleaned[1].get("id").is_none());
        assert_eq!(cleaned[2]["type"], json!("function_call"));
        assert!(cleaned[2].get("id").is_none());
        assert_eq!(cleaned[2]["call_id"], json!("call_abc"));
        assert_eq!(cleaned[3]["role"], json!("user"));

        // Fallback stripper detects OpenAI 400 replay errors and strips all reasoning/ids.
        assert!(is_responses_replay_artifact_400(
            "Invalid 'input[0].id': '076375cef9d29f45b99a31efc6fb3ea7_rs'. Expected an ID that begins with 'rs'."
        ));
        assert!(is_responses_replay_artifact_400(
            "Could not verify encrypted_content for reasoning item."
        ));
        assert!(strip_responses_replay_artifacts(&mut cross_provider));
        let stripped = cross_provider["input"].as_array().unwrap();
        assert_eq!(stripped.len(), 3);
        assert!(stripped.iter().all(|i| i["type"] != json!("reasoning")));
        assert!(stripped.iter().all(|i| i.get("id").is_none()));
        assert_eq!(stripped[1]["call_id"], json!("call_abc"));
    }

    #[tokio::test]
    async fn responses_auto_retries_once_when_upstream_rejects_replayed_encrypted_reasoning() {
        use axum::response::IntoResponse;
        use std::sync::{atomic::AtomicUsize, Mutex};

        let attempts = Arc::new(AtomicUsize::new(0));
        let seen_inputs = Arc::new(Mutex::new(Vec::<Vec<Value>>::new()));
        let attempts_c = attempts.clone();
        let seen_c = seen_inputs.clone();

        let app = Router::new().route(
            "/v1/responses",
            post(move |Json(body): Json<Value>| {
                let attempts_c = attempts_c.clone();
                let seen_c = seen_c.clone();
                async move {
                    let n = attempts_c.fetch_add(1, Ordering::SeqCst);
                    if let Some(arr) = body.get("input").and_then(Value::as_array) {
                        seen_c.lock().unwrap().push(arr.clone());
                    }
                    if n == 0 {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({
                                "error": {
                                    "message": "The encrypted_content for input[1] could not be decrypted."
                                }
                            })),
                        )
                            .into_response();
                    }
                    let sse = concat!(
                        "event: response.output_text.delta\n",
                        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"recovered\"}\n\n",
                        "event: response.completed\n",
                        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_ok\",\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"recovered\"}]}]}}\n\n",
                    );
                    (
                        StatusCode::OK,
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        sse,
                    )
                        .into_response()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let store = LlmStore::open_in_memory().unwrap();
        store
            .upsert_provider(&ProviderConfig {
                id: "openai".into(),
                vendor: "openai".into(),
                base_url: format!("http://{addr}/v1"),
                api_key: "sk-test".into(),
                default_protocol: Protocol::OpenAiResponses,
                extra_headers: json!({}),
                enabled: true,
            })
            .unwrap();
        store
            .upsert_model(&ModelConfig {
                id: "gpt-5.6-luna".into(),
                provider_id: "openai".into(),
                upstream_model: "gpt-5.6-luna".into(),
                protocol: Protocol::OpenAiResponses,
                endpoint_path: None,
                context_tokens: 256_000,
                enabled: true,
            })
            .unwrap();

        let client = ApiLlmClient::new(Some(store), "").unwrap();
        let mut assistant = LlmMessage::assistant("earlier");
        assistant.responses_output = vec![
            json!({
                "type": "reasoning",
                "id": "rs_from_other_org",
                "encrypted_content": "other_org_ciphertext",
                "summary": []
            }),
            json!({
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": "earlier" }]
            }),
        ];
        let resp = client
            .complete(
                CompletionRequest {
                    model: "gpt-5.6-luna".into(),
                    messages: vec![
                        LlmMessage::user("first"),
                        assistant,
                        LlmMessage::user("second"),
                    ],
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .expect("should recover via sanitized retry");
        assert_eq!(resp.content, "recovered");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        let recorded = seen_inputs.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        assert!(recorded[0].iter().any(|i| i["type"] == json!("reasoning")));
        assert!(recorded[1].iter().all(|i| i["type"] != json!("reasoning")));
    }

    #[tokio::test]
    async fn catalog_models_nonblocking_returns_immediately_and_populates_in_background() {
        let app = Router::new().route(
            "/v1/models",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(350)).await;
                Json(json!({
                    "data": [{ "id": "bg-fast-model" }]
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let store = LlmStore::open_in_memory().unwrap();
        store
            .upsert_provider(&ProviderConfig {
                id: "slow-upstream".into(),
                vendor: "openai".into(),
                base_url: format!("http://{addr}/v1"),
                api_key: "sk-test".into(),
                default_protocol: Protocol::OpenAiResponses,
                extra_headers: json!({}),
                enabled: true,
            })
            .unwrap();

        let client = Arc::new(ApiLlmClient::new(Some(store), "").unwrap());
        let started = Instant::now();
        let initial = client.catalog_models_nonblocking(false).await;
        assert!(
            started.elapsed() < Duration::from_millis(150),
            "nonblocking catalog should not wait for slow upstream /models (took {:?})",
            started.elapsed()
        );
        assert!(initial.is_empty());
        assert!(client.is_upstream_scan_in_flight());

        // Wait for background scan to finish and populate cache.
        let mut populated = Vec::new();
        for _ in 0..25 {
            tokio::time::sleep(Duration::from_millis(40)).await;
            populated = client.catalog_models_nonblocking(false).await;
            if populated.iter().any(|m| m.id == "bg-fast-model") {
                break;
            }
        }
        assert!(
            populated.iter().any(|m| m.id == "bg-fast-model"),
            "expected background scan to populate discovered model, got: {populated:?}"
        );
        assert!(!client.is_upstream_scan_in_flight());
    }

    #[tokio::test]
    async fn quota_exhausted_2056_skips_same_billing_family_sibling_and_fails_over_to_other_vendor() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let m4_hits = Arc::new(AtomicUsize::new(0));
        let flash_hits = Arc::new(AtomicUsize::new(0));
        let glm_hits = Arc::new(AtomicUsize::new(0));
        let m4_c = m4_hits.clone();
        let flash_c = flash_hits.clone();
        let glm_c = glm_hits.clone();

        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |Json(body): Json<Value>| {
                let m4_c = m4_c.clone();
                let flash_c = flash_c.clone();
                let glm_c = glm_c.clone();
                async move {
                    let model = body.get("model").and_then(Value::as_str).unwrap_or("");
                    match model {
                        "MiniMax-M4" => {
                            m4_c.fetch_add(1, Ordering::SeqCst);
                            Response::builder()
                                .status(StatusCode::INTERNAL_SERVER_ERROR)
                                .header("content-type", "application/json")
                                .body(Body::from(
                                    r#"{"error":{"message":"已达到 Token Plan 用量上限 (2056)","code":2056}}"#,
                                ))
                                .unwrap()
                        }
                        "MiniMax-M3.1-Flash" => {
                            flash_c.fetch_add(1, Ordering::SeqCst);
                            Response::builder()
                                .status(StatusCode::INTERNAL_SERVER_ERROR)
                                .header("content-type", "application/json")
                                .body(Body::from(
                                    r#"{"error":{"message":"已达到 Token Plan 用量上限 (2056)","code":2056}}"#,
                                ))
                                .unwrap()
                        }
                        _ => {
                            glm_c.fetch_add(1, Ordering::SeqCst);
                            let sse = concat!(
                                "data: {\"id\":\"g1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"跨厂商接管成功\"}}]}\n\n",
                                "data: {\"id\":\"g1\",\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}\n\n",
                                "data: [DONE]\n\n"
                            );
                            Response::builder()
                                .status(StatusCode::OK)
                                .header("content-type", "text/event-stream")
                                .body(Body::from(sse))
                                .unwrap()
                        }
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let store = LlmStore::open_in_memory().unwrap();
        store
            .upsert_model_group(&group_fixture(
                "fast-tier",
                &["MiniMax-M4", "MiniMax-M3.1-Flash", "glm-5.3"],
                FallbackPolicy::SameGroupOnly,
                "",
                &[],
                true,
            ))
            .unwrap();
        let client = ApiLlmClient::new(Some(store), "MiniMax-M4").unwrap();
        for (model_id, vendor) in [
            ("MiniMax-M4", Vendor::MiniMax),
            ("MiniMax-M3.1-Flash", Vendor::MiniMax),
            ("glm-5.3", Vendor::Glm),
        ] {
            client
                .register_route(ModelRoute {
                    model_id: model_id.into(),
                    provider_id: "env-default".into(),
                    vendor,
                    protocol: Protocol::OpenAiChat,
                    upstream_model: model_id.into(),
                    base_url: format!("http://{addr}/v1"),
                    endpoint_path: None,
                    api_key: "sk-local".into(),
                    extra_headers: json!({}),
                    context_tokens: 128_000,
                    strict_protocol: false,
                })
                .await;
        }

        let resp = client
            .complete(
                CompletionRequest {
                    model: "MiniMax-M4".into(),
                    messages: vec![LlmMessage::user("hello")],
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .expect("should skip same-family MiniMax sibling and succeed on glm-5.3");

        assert_eq!(resp.content, "跨厂商接管成功");
        assert_eq!(m4_hits.load(Ordering::SeqCst), 1, "primary MiniMax-M4 attempted once");
        assert_eq!(
            flash_hits.load(Ordering::SeqCst),
            0,
            "same-billing-family MiniMax-M3.1-Flash must be skipped without hitting upstream"
        );
        assert_eq!(glm_hits.load(Ordering::SeqCst), 1, "different-vendor glm-5.3 served immediately");
        server.abort();
    }

    #[tokio::test]
    async fn ungrouped_quota_exhausted_2056_fails_over_to_cross_vendor_default_model_on_same_router() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let m4_hits = Arc::new(AtomicUsize::new(0));
        let glm_hits = Arc::new(AtomicUsize::new(0));
        let m4_c = m4_hits.clone();
        let glm_c = glm_hits.clone();

        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |Json(body): Json<Value>| {
                let m4_c = m4_c.clone();
                let glm_c = glm_c.clone();
                async move {
                    let model = body
                        .get("model")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if model == "MiniMax-M4" {
                        m4_c.fetch_add(1, Ordering::SeqCst);
                        Response::builder()
                            .status(StatusCode::INTERNAL_SERVER_ERROR)
                            .header("content-type", "application/json")
                            .body(Body::from(
                                r#"{"error":{"message":"已达到 Token Plan 用量上限 (2056)","code":2056}}"#,
                            ))
                            .unwrap()
                    } else {
                        glm_c.fetch_add(1, Ordering::SeqCst);
                        let sse = concat!(
                            "data: {\"id\":\"g2\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"默认跨厂商兜底成功\"}}]}\n\n",
                            "data: {\"id\":\"g2\",\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}\n\n",
                            "data: [DONE]\n\n"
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

        // No model groups configured (matches default prod DB): agent requests MiniMax-M4 while
        // system default_model is glm-5.3 behind the same local router (`env-default`).
        let store = LlmStore::open_in_memory().unwrap();
        let client = ApiLlmClient::new(Some(store), "glm-5.3").unwrap();
        for (model_id, vendor) in [
            ("MiniMax-M4", Vendor::MiniMax),
            ("glm-5.3", Vendor::Glm),
        ] {
            client
                .register_route(ModelRoute {
                    model_id: model_id.into(),
                    provider_id: "env-default".into(),
                    vendor,
                    protocol: Protocol::OpenAiChat,
                    upstream_model: model_id.into(),
                    base_url: format!("http://{addr}/v1"),
                    endpoint_path: None,
                    api_key: "sk-local".into(),
                    extra_headers: json!({}),
                    context_tokens: 128_000,
                    strict_protocol: false,
                })
                .await;
        }

        let resp = client
            .complete(
                CompletionRequest {
                    model: "MiniMax-M4".into(),
                    messages: vec![LlmMessage::user("hello")],
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .expect("ungrouped MiniMax-M4 2056 must fail over to cross-vendor default glm-5.3");

        assert_eq!(resp.content, "默认跨厂商兜底成功");
        assert_eq!(m4_hits.load(Ordering::SeqCst), 1);
        assert_eq!(glm_hits.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[test]
    fn skips_compute_share_proxy_during_upstream_models_scan() {
        let share_by_id = ProviderConfig {
            id: "share.abc123:openai".into(),
            vendor: "openai".into(),
            base_url: "http://127.0.0.1:8000/v1".into(),
            api_key: String::new(),
            default_protocol: Protocol::OpenAiChat,
            extra_headers: json!({}),
            enabled: true,
        };
        assert!(is_compute_share_proxy_endpoint(&share_by_id));

        let share_by_url = ProviderConfig {
            id: "custom-id".into(),
            vendor: "openai".into(),
            base_url: "http://127.0.0.1:8000/api/compute-share/proxy/node1/openai".into(),
            api_key: String::new(),
            default_protocol: Protocol::OpenAiChat,
            extra_headers: json!({}),
            enabled: true,
        };
        assert!(is_compute_share_proxy_endpoint(&share_by_url));

        let normal = ProviderConfig {
            id: "env-default".into(),
            vendor: "openai".into(),
            base_url: "http://127.0.0.1:8317/v1".into(),
            api_key: "sk-local".into(),
            default_protocol: Protocol::OpenAiChat,
            extra_headers: json!({}),
            enabled: true,
        };
        assert!(!is_compute_share_proxy_endpoint(&normal));
    }

    #[tokio::test]
    async fn env_default_upstream_scan_resolves_per_model_vendor_instead_of_stamping_default_vendor() {
        let app = axum::Router::new().route(
            "/v1/models",
            axum::routing::get(|| async {
                axum::Json(json!({
                    "data": [
                        { "id": "glm-5.3" },
                        { "id": "MiniMax-M4" },
                        { "id": "kimi-k3.2-flash-free" },
                        { "id": "DeepSeek-Flash" }
                    ]
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = ApiLlmClient::new(None, "glm-5.3").unwrap();
        client
            .register_route(ModelRoute {
                model_id: "glm-5.3".into(),
                provider_id: "env-default".into(),
                vendor: Vendor::Glm,
                protocol: Protocol::OpenAiResponses,
                upstream_model: "glm-5.3".into(),
                base_url: format!("http://{addr}/v1"),
                endpoint_path: None,
                api_key: "sk-local".into(),
                extra_headers: json!({}),
                context_tokens: 200_000,
                strict_protocol: false,
            })
            .await;

        let scanned = client.scan_upstream_models(true).await;
        let mm = scanned.get("MiniMax-M4").expect("MiniMax-M4 discovered");
        assert_eq!(mm.vendor, Vendor::MiniMax);
        assert_eq!(mm.context_tokens, 200_000);
        assert_eq!(mm.effective_protocol(), Protocol::OpenAiChat);

        let kimi = scanned
            .get("kimi-k3.2-flash-free")
            .expect("kimi discovered");
        assert_eq!(kimi.vendor, Vendor::Kimi);
        assert_eq!(kimi.context_tokens, 256_000);

        let ds = scanned
            .get("DeepSeek-Flash")
            .expect("DeepSeek-Flash discovered");
        assert_eq!(ds.vendor, Vendor::DeepSeek);

        let glm = scanned.get("glm-5.3").expect("glm-5.3 discovered");
        assert_eq!(glm.vendor, Vendor::Glm);
        assert_eq!(glm.context_tokens, 200_000);

        server.abort();
    }

    #[tokio::test]
    async fn resolve_default_falls_back_to_enabled_route_and_rejects_when_empty() {
        let empty_client = ApiLlmClient::new(None, "").unwrap();
        let err = empty_client.resolve("").await.unwrap_err();
        assert!(matches!(err, LlmError::ModelNotFound(ref id) if id == "<default>"));
        assert!(!empty_client.can_resolve_model("").await);

        let store = LlmStore::open_in_memory().unwrap();
        store
            .upsert_provider(&ProviderConfig {
                id: "p1".into(),
                vendor: "openai".into(),
                base_url: "http://127.0.0.1:8317/v1".into(),
                api_key: "sk-test".into(),
                default_protocol: Protocol::OpenAiChat,
                extra_headers: json!({}),
                enabled: true,
            })
            .unwrap();
        store
            .upsert_model(&ModelConfig {
                id: "my-ui-model".into(),
                provider_id: "p1".into(),
                upstream_model: "my-ui-model".into(),
                protocol: Protocol::OpenAiChat,
                endpoint_path: None,
                context_tokens: 128_000,
                enabled: true,
            })
            .unwrap();

        // Empty default_model self-heals to the first enabled store route.
        let client_empty_default = ApiLlmClient::new(Some(store.clone()), "").unwrap();
        let route = client_empty_default.resolve("").await.unwrap();
        assert_eq!(route.model_id, "my-ui-model");
        assert!(client_empty_default.can_resolve_model("").await);

        // Stale default_model also self-heals when caller asks for default,
        // while an explicit unknown model ID still returns ModelNotFound.
        let client_stale_default =
            ApiLlmClient::new(Some(store), "deleted-old-default").unwrap();
        assert_eq!(
            client_stale_default.resolve("").await.unwrap().model_id,
            "my-ui-model"
        );
        assert_eq!(
            client_stale_default
                .resolve("deleted-old-default")
                .await
                .unwrap()
                .model_id,
            "my-ui-model"
        );
        let explicit_err = client_stale_default
            .resolve("explicitly-nonexistent")
            .await
            .unwrap_err();
        assert!(matches!(
            explicit_err,
            LlmError::ModelNotFound(ref id) if id == "explicitly-nonexistent"
        ));
    }

    #[tokio::test]
    async fn auto_model_selects_tier_skips_quota_exhausted_and_prefers_official() {
        let store = LlmStore::open_in_memory().unwrap();
        store
            .upsert_provider(&ProviderConfig {
                id: "astmora-official".into(),
                vendor: "openai".into(),
                base_url: "http://127.0.0.1:18081/v1".into(),
                api_key: "sk-official".into(),
                default_protocol: Protocol::OpenAiChat,
                extra_headers: json!({}),
                enabled: true,
            })
            .unwrap();
        store
            .upsert_provider(&ProviderConfig {
                id: "custom-third-party".into(),
                vendor: "openai".into(),
                base_url: "http://127.0.0.1:18082/v1".into(),
                api_key: "sk-custom".into(),
                default_protocol: Protocol::OpenAiChat,
                extra_headers: json!({}),
                enabled: true,
            })
            .unwrap();

        for (id, provider) in [
            ("glm-5-turbo", "astmora-official"),
            ("glm-5.4", "astmora-official"),
            ("MiniMax-M3.1-Flash", "astmora-official"),
            ("MiniMax-M4", "astmora-official"),
            ("gpt-6-sol", "astmora-official"),
            ("custom-fast-turbo", "custom-third-party"),
            ("qwen3-embedding-4b", "astmora-official"),
        ] {
            store
                .upsert_model(&ModelConfig {
                    id: id.into(),
                    provider_id: provider.into(),
                    upstream_model: id.into(),
                    protocol: Protocol::OpenAiChat,
                    endpoint_path: None,
                    context_tokens: 128_000,
                    enabled: true,
                })
                .unwrap();
        }

        // Simulate glm-5.4 hitting quota exhaustion in the last hour (marks the
        // `astmora-official::glm` billing family exhausted, including sibling `glm-5-turbo`).
        store
            .insert_call_log(&CallLogEntry {
                model_id: "glm-5.4".into(),
                provider_id: "astmora-official".into(),
                status: "error".into(),
                error_message: Some(
                    r#"HTTP 429: {"error":{"message":"upstream stopped after quota exhaustion"}}"#
                        .into(),
                ),
                ..Default::default()
            })
            .unwrap();

        let client = ApiLlmClient::new(Some(store), "glm-5.4").unwrap();
        assert!(client.can_resolve_model("auto").await);

        // Balanced auto skips exhausted glm-5.4 and picks healthy official MiniMax-M4.
        let bal = client
            .resolve_grouped_candidates(
                "auto:systemone:balanced",
                &CompletionRequest {
                    model: "auto:systemone:balanced".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(bal.candidates[0].model_id, "MiniMax-M4");
        assert_eq!(bal.auto_route_reason.as_deref(), Some("auto:jev:balanced"));

        // Fast JEV tier skips exhausted-family `glm-5-turbo`, picks healthy official
        // `MiniMax-M3.1-Flash` ahead of third-party `custom-fast-turbo`, and never picks embeddings.
        let fast = client
            .resolve_grouped_candidates(
                "auto:systemone:fast",
                &CompletionRequest {
                    model: "auto:systemone:fast".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(fast.candidates[0].model_id, "MiniMax-M3.1-Flash");
        assert!(!fast.candidates.iter().any(|c| c.model_id.contains("embedding")));

        // Strong JEV tier picks flagship gpt-6-sol.
        let strong = client
            .resolve_grouped_candidates(
                "auto:systemone:strong",
                &CompletionRequest {
                    model: "auto:systemone:strong".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(strong.candidates[0].model_id, "gpt-6-sol");
    }

    #[tokio::test]
    async fn http_429_quota_exhaustion_fails_over_immediately_without_backoff() {
        use axum::response::IntoResponse;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let glm_hits = Arc::new(AtomicUsize::new(0));
        let mm_hits = Arc::new(AtomicUsize::new(0));
        let glm_c = glm_hits.clone();
        let mm_c = mm_hits.clone();

        let app = axum::Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let glm_c = glm_c.clone();
                let mm_c = mm_c.clone();
                async move {
                    let model = body["model"].as_str().unwrap_or("");
                    if model == "glm-5.4" {
                        glm_c.fetch_add(1, Ordering::SeqCst);
                        return (
                            axum::http::StatusCode::TOO_MANY_REQUESTS,
                            r#"{"error":{"message":"upstream stopped after quota exhaustion","type":"router_error"}}"#,
                        )
                            .into_response();
                    }
                    mm_c.fetch_add(1, Ordering::SeqCst);
                    let sse = "data: {\"id\":\"cmpl-1\",\"choices\":[{\"delta\":{\"content\":\"秒切成功\"}}]}\n\ndata: [DONE]\n\n";
                    (
                        axum::http::StatusCode::OK,
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        sse,
                    )
                        .into_response()
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let store = LlmStore::open_in_memory().unwrap();
        store
            .upsert_provider(&ProviderConfig {
                id: "astmora-official".into(),
                vendor: "openai".into(),
                base_url: format!("http://{addr}/v1"),
                api_key: "sk-test".into(),
                default_protocol: Protocol::OpenAiChat,
                extra_headers: json!({}),
                enabled: true,
            })
            .unwrap();
        for m in ["glm-5.4", "MiniMax-M4"] {
            store
                .upsert_model(&ModelConfig {
                    id: m.into(),
                    provider_id: "astmora-official".into(),
                    upstream_model: m.into(),
                    protocol: Protocol::OpenAiChat,
                    endpoint_path: None,
                    context_tokens: 128_000,
                    enabled: true,
                })
                .unwrap();
        }

        let client = ApiLlmClient::new(Some(store), "glm-5.4").unwrap();
        let started = Instant::now();
        let resp = client
            .complete(
                CompletionRequest {
                    model: "glm-5.4".into(),
                    messages: vec![LlmMessage::user("hi")],
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .expect("429 quota exhaustion should immediately fail over to MiniMax-M4");

        assert_eq!(resp.content, "秒切成功");
        assert_eq!(resp.model, "MiniMax-M4");
        assert_eq!(
            glm_hits.load(Ordering::SeqCst),
            1,
            "429 quota exhaustion must NOT retry primary 6 times"
        );
        assert_eq!(mm_hits.load(Ordering::SeqCst), 1);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "failover must complete quickly without 63s backoff, took {:?}",
            started.elapsed()
        );

        server.abort();
    }

    #[tokio::test]
    async fn auto_model_prefers_verified_ok_skips_404_401_and_protects_official_circuit() {
        use axum::response::IntoResponse;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let mm4_hits = Arc::new(AtomicUsize::new(0));
        let grok_hits = Arc::new(AtomicUsize::new(0));
        let mm4_c = mm4_hits.clone();
        let grok_c = grok_hits.clone();

        let app = axum::Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let mm4_c = mm4_c.clone();
                let grok_c = grok_c.clone();
                async move {
                    let model = body
                        .get("model")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    if model.starts_with("grok-") {
                        grok_c.fetch_add(1, Ordering::SeqCst);
                        return (
                            axum::http::StatusCode::UNAUTHORIZED,
                            axum::Json(json!({
                                "error": {
                                    "message": "upstream stopped after the vendor rejected the credential",
                                    "type": "router_error"
                                }
                            })),
                        )
                            .into_response();
                    }
                    if model == "MiniMax-M2" {
                        return (
                            axum::http::StatusCode::NOT_FOUND,
                            axum::Json(json!({
                                "error": {
                                    "type": "not_found_error",
                                    "message": "The model MiniMax-M2 does not exist"
                                }
                            })),
                        )
                            .into_response();
                    }
                    mm4_c.fetch_add(1, Ordering::SeqCst);
                    let sse = format!(
                        "data: {}\n\ndata: [DONE]\n\n",
                        json!({
                            "id": "chatcmpl-auto-ok",
                            "model": model,
                            "choices": [{
                                "index": 0,
                                "delta": { "content": "OK" },
                                "finish_reason": "stop"
                            }]
                        })
                    );
                    (
                        axum::http::StatusCode::OK,
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        sse,
                    )
                        .into_response()
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let store = LlmStore::open_in_memory().unwrap();
        store
            .upsert_provider(&ProviderConfig {
                id: "astmora-official".into(),
                vendor: "openai".into(),
                base_url: format!("http://{addr}/v1"),
                api_key: "sk-test".into(),
                default_protocol: Protocol::OpenAiChat,
                extra_headers: json!({}),
                enabled: true,
            })
            .unwrap();
        for m in [
            "MiniMax-M2",
            "MiniMax-M4",
            "grok-4.20-0309-non-reasoning",
            "grok-4.20-0309-reasoning",
            "grok-4.7",
            "gui-owl-1.5-8b",
            "gemini-3-pro-image",
        ] {
            store
                .upsert_model(&ModelConfig {
                    id: m.into(),
                    provider_id: "astmora-official".into(),
                    upstream_model: m.into(),
                    protocol: Protocol::OpenAiChat,
                    endpoint_path: None,
                    context_tokens: 128_000,
                    enabled: true,
                })
                .unwrap();
        }

        // First call: zero history, reverse-version puts `grok-4.7` ahead of `MiniMax-M4` on
        // the very first try; grok returns 401 credential rejection, which must:
        // 1) poison `astmora-official::grok` family immediately (only 1 grok hit, not 3),
        // 2) NOT trip `astmora-official`'s circuit breaker,
        // 3) fail over on candidate 0 and succeed on `MiniMax-M4`.
        let client = ApiLlmClient::new(Some(store), "MiniMax-M2").unwrap();
        let first = client
            .complete(
                CompletionRequest {
                    model: "auto".into(),
                    messages: vec![LlmMessage::user("hi")],
                    ..Default::default()
                },
                None,
                None,
            )
            .await
            .expect("auto should fail over from 401/404 to healthy MiniMax-M4");
        assert_eq!(first.model, "MiniMax-M4");
        assert_eq!(first.content, "OK");
        assert!(
            grok_hits.load(Ordering::SeqCst) <= 1,
            "vendor auth rejection must poison grok family after first 401"
        );
        assert!(
            client.check_circuit("astmora-official").is_ok(),
            "per-model 401/404 on astmora-official must not open gateway circuit breaker"
        );

        // Second call: `MiniMax-M4` is now verified_ok in memory, and `grok` family is poisoned;
        // `auto` must hit `MiniMax-M4` directly on attempt #1 with zero extra grok/image/gui-owl hits.
        let plan = client
            .resolve_grouped_candidates(
                "auto",
                &CompletionRequest {
                    model: "auto".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(plan.candidates[0].model_id, "MiniMax-M4");
        assert!(!plan.candidates.iter().any(|c| c.model_id == "gui-owl-1.5-8b"));
        assert!(!plan.candidates.iter().any(|c| c.model_id == "gemini-3-pro-image"));

        server.abort();
    }

    #[test]
    fn provider_health_reopens_circuit_after_cooldown_on_continued_failure() {
        let mut h = ProviderHealth::default();
        for _ in 0..CIRCUIT_FAILURE_THRESHOLD {
            h.record_failure();
        }
        assert!(h.is_open(), "breaker must open after threshold failures");
        // Simulate cooldown expiration (half-open state).
        h.opened_at = Some(Utc::now() - chrono::Duration::seconds(60));
        assert!(!h.is_open(), "expired cooldown must enter half-open");
        // Continued failure after half-open MUST re-open the breaker instead of staying closed forever.
        h.record_failure();
        assert!(
            h.is_open(),
            "failed half-open probe must re-open circuit breaker"
        );
    }

    #[test]
    fn grok_47_build_fast_classified_as_strong_tier() {
        let r = ModelRoute {
            model_id: "grok-4.7-build-fast".into(),
            provider_id: "astmora-official".into(),
            vendor: Vendor::Grok,
            base_url: "https://hub.astmora.ai/v1".into(),
            api_key: String::new(),
            upstream_model: "grok-4.7-build-fast".into(),
            protocol: Protocol::OpenAiChat,
            endpoint_path: None,
            extra_headers: json!({}),
            context_tokens: 256_000,
            strict_protocol: false,
        };
        assert_eq!(infer_route_model_tier(&r, &[]), AutoModelTier::Strong);
    }

    #[test]
    fn format_grok_conv_id_produces_stable_uuid_per_window() {
        let a = format_grok_conv_id("chat-abc123").expect("uuid");
        let b = format_grok_conv_id("chat-abc123").expect("uuid");
        let c = format_grok_conv_id("chat-def456").expect("uuid");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.len(), 36);
        assert_eq!(a.chars().filter(|&ch| ch == '-').count(), 4);
        assert!(format_grok_conv_id("   ").is_none());
    }

    #[test]
    fn record_transient_upstream_cooldown_escalates_and_resets_on_success() {
        let router = ApiLlmClient::new(None, "MiniMax-M4").expect("client");
        let d1 = router.record_transient_upstream_cooldown("MiniMax-M4", "hub:minimax");
        let d2 = router.record_transient_upstream_cooldown("MiniMax-M4", "hub:minimax");
        let d3 = router.record_transient_upstream_cooldown("MiniMax-M4", "hub:minimax");
        let d4 = router.record_transient_upstream_cooldown("MiniMax-M4", "hub:minimax");
        let d5 = router.record_transient_upstream_cooldown("MiniMax-M4", "hub:minimax");
        assert_eq!(d1, Duration::from_secs(30));
        assert_eq!(d2, Duration::from_secs(60));
        assert_eq!(d3, Duration::from_secs(120));
        assert_eq!(d4, Duration::from_secs(240));
        assert_eq!(d5, Duration::from_secs(300));
        let (models, families) = router.active_cooldown_snapshot();
        assert!(models.contains("MiniMax-M4"));
        assert!(!families.contains("hub:minimax"), "upstream 502 cooldown must stay per-model, not family-wide");

        router.record_auto_model_success("MiniMax-M4", "hub:minimax");
        let (models_after, _) = router.active_cooldown_snapshot();
        assert!(!models_after.contains("MiniMax-M4"));
        let d_reset = router.record_transient_upstream_cooldown("MiniMax-M4", "hub:minimax");
        assert_eq!(d_reset, Duration::from_secs(30), "strike counter must reset after a successful call");
    }
}
