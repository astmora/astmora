#![allow(unused_imports)]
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

pub(super) const CIRCUIT_FAILURE_THRESHOLD: u32 = 5;
pub(super) const CIRCUIT_COOLDOWN: Duration = Duration::from_secs(30);
pub(super) const UPSTREAM_MODEL_SCAN_TTL: Duration = Duration::from_secs(60);
pub(super) const UPSTREAM_MODEL_SCAN_TIMEOUT: Duration = Duration::from_secs(12);
pub(super) const PROVIDER_PROBE_SCAN_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const PROVIDER_TEST_TIMEOUT: Duration = Duration::from_secs(20);
pub(super) const MAX_TRANSIENT_HTTP_BODY_RETRIES: usize = 3;
pub(super) const AUTO_MODEL_HARD_FAILURE_TTL: Duration = Duration::from_secs(3600);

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

pub(super) fn window_retry_jitter_ms(window_id: Option<&str>, attempt: usize) -> u64 {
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
pub(super) struct ProviderHealth {
    pub(super) consecutive_failures: u32,
    pub(super) opened_at: Option<DateTime<Utc>>,
}

impl ProviderHealth {
    pub(super) fn is_open(&self) -> bool {
        let Some(opened_at) = self.opened_at else {
            return false;
        };
        let elapsed = (Utc::now() - opened_at).to_std().unwrap_or_default();
        elapsed < CIRCUIT_COOLDOWN
    }

    pub(super) fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.opened_at = None;
    }

    pub(super) fn record_failure(&mut self) {
        self.consecutive_failures += 1;
        if self.consecutive_failures >= CIRCUIT_FAILURE_THRESHOLD && !self.is_open() {
            self.opened_at = Some(Utc::now());
        }
    }

    /// Remaining cooldown seconds while the breaker is open (0 when the
    /// half-open window has already arrived).
    pub(super) fn remaining_cooldown_secs(&self) -> i64 {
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

    pub(super) fn distance(self, other: Self) -> u8 {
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

pub(super) fn is_auto_chat_eligible_model(model_id: &str) -> bool {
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

pub(super) fn is_official_provider_id(provider_id: &str) -> bool {
    let lower = provider_id.trim().to_ascii_lowercase();
    lower == "astmora-official" || lower.starts_with("astmora-official")
}

pub(super) fn infer_route_model_tier(route: &ModelRoute, groups: &[ModelGroupConfig]) -> AutoModelTier {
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

pub(super) fn is_openai_family_leaf(leaf: &str) -> bool {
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
pub(super) fn route_quota_billing_family(route: &ModelRoute) -> String {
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

pub(super) fn next_viable_candidate<'a>(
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


