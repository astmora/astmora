//! System One pre-flight intent router powered by a local or remote `/v1/systemone` decision model
//! (e.g. Cloudflare `Clef-Flash`, TypeSafe `Jev`, or OpenRouter `/api/v1/decisions`).
//!
//! In a single ~100–200ms forward pass (`output_tokens = 0`), this router classifies every user
//! turn into one of three execution channels while simultaneously emitting calibrated guardrail and
//! deferred-tool signals:
//! - [`IntentRoute::Chat`]: pure casual chat / simple Q&A -> cloud fast Flash model, skip recall,
//!   zero heavy tool schemas.
//! - [`IntentRoute::QuickAction`]: bounded short task -> direct execution with dynamic tool-group
//!   pre-activation and optional mid-task escalation via `plan_mode(action="enter")`.
//! - [`IntentRoute::PlanMode`]: complex multi-module / long-horizon task -> read-only parallel
//!   scouting + Wave DAG submission with automatic multi-window worktree execution.
//!
//! Safety guarantees:
//! - Strictly fail-open on timeout or transport error (falls back to 0-token `guide.rs` rules).
//! - Never routes to `Chat` when an active DAG or plan session is in progress, or when images are
//!   attached, or when `P(chat)` is below the configured high-confidence threshold.
//! - Bypass HTTP proxy automatically for loopback endpoints (`127.0.0.1`, `localhost`, `::1`).

use std::{collections::HashMap, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::domain::SessionPlanPhase;

pub const DEFAULT_DECISION_ROUTER_TIMEOUT_MS: u64 = 800;
pub const DEFAULT_CHAT_CONFIDENCE_THRESHOLD: f64 = 0.85;
pub const DEFAULT_FAST_TOOL_CONFIDENCE_THRESHOLD: f64 = 0.80;
pub const DEFAULT_PLAN_CONFIDENCE_THRESHOLD: f64 = 0.80;
pub const DEFAULT_HIGH_RISK_THRESHOLD: f64 = 0.75;
pub const DEFAULT_TOOL_GROUP_THRESHOLD: f64 = 0.65;
pub const DEFAULT_PLAN_MAX_PARALLEL_WINDOWS: usize = 5;
pub const MAX_PLAN_PARALLEL_WINDOWS: usize = 12;

/// High-level execution route selected before a Main-session turn starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentRoute {
    /// Pure casual chat / direct reply without tool schemas or pre-turn memory recall.
    Chat,
    /// Scoped short task executed directly (default safe fallback).
    #[default]
    QuickAction,
    /// Long / multi-module task entering read-only parallel scouting + Wave DAG execution.
    PlanMode,
}

impl IntentRoute {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::QuickAction => "quick_action",
            Self::PlanMode => "plan_mode",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "chat" | "casual" => Some(Self::Chat),
            "quick_action" | "quick" | "action" => Some(Self::QuickAction),
            "plan_mode" | "plan" => Some(Self::PlanMode),
            _ => None,
        }
    }
}

/// Cognitive execution tier selected by the System One (JEV / Clef-Flash) decision model in a
/// single ~200ms zero-output-token forward pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineTier {
    /// Tier 1: pure casual chat / simple Q&A -> zero-tool cloud Flash model (~1.2s).
    FastChat,
    /// Tier 2: bounded light tool query or control (smart home / Workbench Apps, hub briefing,
    /// memory, schedule, weather) -> lightweight native API tool lane (~3–5s, zero ACP cold start).
    FastToolApi,
    /// Tier 3: heavy coding, debugging, refactoring, orchestration -> full ACP / main engine.
    #[default]
    HeavyAcp,
}

impl EngineTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FastChat => "fast_chat",
            Self::FastToolApi => "fast_tool_api",
            Self::HeavyAcp => "heavy_acp",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "fast_chat" | "chat" => Some(Self::FastChat),
            "fast_tool_api" | "fast_tool" | "light_tool" => Some(Self::FastToolApi),
            "heavy_acp" | "heavy" | "acp" => Some(Self::HeavyAcp),
            _ => None,
        }
    }
}

/// Complexity tier selected by System One (JEV) for automatic API model routing (`model = "auto"`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelTier {
    /// Low-latency lightweight model for greetings, simple Q&A, and trivial lookups.
    Fast,
    /// Well-rounded daily workhorse for routine chat, business queries, and standard tool use.
    #[default]
    Balanced,
    /// High-reasoning flagship model for complex coding, debugging, planning, and deep analysis.
    Strong,
}

impl ModelTier {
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
}

/// Configuration controlling the System One pre-flight decision router and Plan Mode defaults.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecisionRouterConfig {
    /// Target `/v1/systemone` HTTP endpoint (e.g. `http://127.0.0.1:8765/v1/systemone`).
    /// When `None`, remote System One inference is disabled (explicit `/plan`, `/quick`, `/chat`
    /// overrides still work at 0ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_url: Option<String>,
    /// Optional Bearer API key for hosted System One gateways (e.g. OpenRouter / TypeSafe AI).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Optional model field sent in the payload (ignored by local single-model llama-server).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Hard HTTP timeout in milliseconds before failing open to 0-token rules.
    pub timeout_ms: u64,
    /// Minimum calibrated probability `P(chat)` required to take the zero-tool fast chat path.
    pub chat_threshold: f64,
    /// Minimum calibrated probability `P(fast_tool_api)` required for Tier-2 lightweight API tool lane.
    pub fast_tool_threshold: f64,
    /// Minimum calibrated probability `P(plan_mode)` required to enter Plan Mode automatically.
    pub plan_threshold: f64,
    /// Minimum `P(high_risk)` required to tighten Zero-Trust write approvals on this turn.
    pub high_risk_threshold: f64,
    /// Minimum `noul` probability required to pre-activate a deferred tool group.
    pub tool_group_threshold: f64,
    /// Optional fast cloud Flash model used for high-confidence [`IntentRoute::Chat`] turns
    /// when the session has no explicit per-turn/per-window model override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_fast_model: Option<String>,
    /// Optional fast API model used for JEV Tier-2 [`EngineTier::FastToolApi`] turns
    /// (falls back to `chat_fast_model` when omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_tool_model: Option<String>,
    /// Reasoning effort applied to [`IntentRoute::Chat`] fast-path turns (default `"low"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_reasoning_effort: Option<String>,
    /// Whether plans submitted in Plan Mode auto-execute immediately into Wave DAG dispatch.
    pub plan_auto_execute: bool,
    /// Maximum number of concurrent execution windows spawned per Wave DAG (default `5`).
    pub plan_max_parallel_windows: usize,
    /// Optional fast model for `read_only` scouting Wave nodes when `node.target_model` is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_scout_model: Option<String>,
    /// Optional fast/reliable coding model for `worktree_write` Wave nodes when `node.target_model` is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_worker_model: Option<String>,
    /// Optional model for `qa_verify` Wave nodes when `node.target_model` is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_qa_model: Option<String>,
    /// Optional fallback/stronger model automatically used when a Wave node fails and auto-retries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_retry_model: Option<String>,
}

impl Default for DecisionRouterConfig {
    fn default() -> Self {
        Self {
            endpoint_url: None,
            api_key: None,
            model: None,
            timeout_ms: DEFAULT_DECISION_ROUTER_TIMEOUT_MS,
            chat_threshold: DEFAULT_CHAT_CONFIDENCE_THRESHOLD,
            fast_tool_threshold: DEFAULT_FAST_TOOL_CONFIDENCE_THRESHOLD,
            plan_threshold: DEFAULT_PLAN_CONFIDENCE_THRESHOLD,
            high_risk_threshold: DEFAULT_HIGH_RISK_THRESHOLD,
            tool_group_threshold: DEFAULT_TOOL_GROUP_THRESHOLD,
            chat_fast_model: None,
            fast_tool_model: None,
            chat_reasoning_effort: Some("low".to_owned()),
            plan_auto_execute: true,
            plan_max_parallel_windows: DEFAULT_PLAN_MAX_PARALLEL_WINDOWS,
            plan_scout_model: None,
            plan_worker_model: None,
            plan_qa_model: None,
            plan_retry_model: None,
        }
    }
}

impl DecisionRouterConfig {
    pub fn disabled() -> Self {
        Self::default()
    }

    pub fn from_env() -> Self {
        let mut cfg = Self::default();
        let flag = std::env::var("ASTMORA_DECISION_ROUTER_ENABLED")
            .ok()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let explicit_disabled = flag
            .as_deref()
            .is_some_and(|v| matches!(v, "0" | "false" | "off" | "no" | "disabled"));
        let explicit_enabled = flag
            .as_deref()
            .is_some_and(|v| matches!(v, "1" | "true" | "on" | "yes" | "enabled"));
        let cloud_only = std::env::var("ASTMORA_LOCAL_MODELS_MODE")
            .ok()
            .is_some_and(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "cloud_only" | "cloud" | "off" | "none" | "disabled"
                )
            });

        if !explicit_disabled {
            if let Ok(url) = std::env::var("ASTMORA_DECISION_ROUTER_URL") {
                let trimmed = url.trim();
                if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("off") && trimmed != "0" {
                    let blocked_by_cloud_only =
                        cloud_only && !explicit_enabled && is_local_or_private_endpoint(trimmed);
                    if !blocked_by_cloud_only {
                        cfg.endpoint_url = Some(trimmed.to_owned());
                    }
                }
            }
        }
        if let Ok(key) = std::env::var("ASTMORA_DECISION_ROUTER_API_KEY") {
            let trimmed = key.trim();
            if !trimmed.is_empty() {
                cfg.api_key = Some(trimmed.to_owned());
            }
        }
        if let Ok(model) = std::env::var("ASTMORA_DECISION_ROUTER_MODEL") {
            let trimmed = model.trim();
            if !trimmed.is_empty() {
                cfg.model = Some(trimmed.to_owned());
            }
        }
        if let Ok(ms) = std::env::var("ASTMORA_DECISION_ROUTER_TIMEOUT_MS") {
            if let Ok(parsed) = ms.trim().parse::<u64>() {
                cfg.timeout_ms = parsed.clamp(50, 5_000);
            }
        }
        if let Ok(v) = std::env::var("ASTMORA_CHAT_FAST_MODEL") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                cfg.chat_fast_model = Some(trimmed.to_owned());
            }
        }
        if let Ok(v) = std::env::var("ASTMORA_FAST_TOOL_MODEL") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                cfg.fast_tool_model = Some(trimmed.to_owned());
            }
        }
        if let Ok(v) = std::env::var("ASTMORA_DECISION_FAST_TOOL_THRESHOLD") {
            if let Ok(parsed) = v.trim().parse::<f64>() {
                cfg.fast_tool_threshold = parsed.clamp(0.5, 0.99);
            }
        }
        if let Ok(v) = std::env::var("ASTMORA_CHAT_REASONING_EFFORT") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                cfg.chat_reasoning_effort = Some(trimmed.to_owned());
            }
        }
        if let Ok(v) = std::env::var("ASTMORA_PLAN_AUTO_EXECUTE") {
            let lower = v.trim().to_ascii_lowercase();
            if matches!(lower.as_str(), "0" | "false" | "no" | "off") {
                cfg.plan_auto_execute = false;
            } else if matches!(lower.as_str(), "1" | "true" | "yes" | "on") {
                cfg.plan_auto_execute = true;
            }
        }
        if let Ok(v) = std::env::var("ASTMORA_PLAN_MAX_PARALLEL_WINDOWS") {
            if let Ok(parsed) = v.trim().parse::<usize>() {
                cfg.plan_max_parallel_windows = parsed.clamp(1, MAX_PLAN_PARALLEL_WINDOWS);
            }
        }
        if let Ok(v) = std::env::var("ASTMORA_PLAN_SCOUT_MODEL") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                cfg.plan_scout_model = Some(trimmed.to_owned());
            }
        }
        if let Ok(v) = std::env::var("ASTMORA_PLAN_WORKER_MODEL") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                cfg.plan_worker_model = Some(trimmed.to_owned());
            }
        }
        if let Ok(v) = std::env::var("ASTMORA_PLAN_QA_MODEL") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                cfg.plan_qa_model = Some(trimmed.to_owned());
            }
        }
        if let Ok(v) = std::env::var("ASTMORA_PLAN_RETRY_MODEL") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                cfg.plan_retry_model = Some(trimmed.to_owned());
            }
        }
        if let Ok(v) = std::env::var("ASTMORA_DECISION_CHAT_THRESHOLD") {
            if let Ok(parsed) = v.trim().parse::<f64>() {
                cfg.chat_threshold = parsed.clamp(0.5, 0.99);
            }
        }
        if let Ok(v) = std::env::var("ASTMORA_DECISION_PLAN_THRESHOLD") {
            if let Ok(parsed) = v.trim().parse::<f64>() {
                cfg.plan_threshold = parsed.clamp(0.5, 0.99);
            }
        }
        cfg
    }

    pub fn is_endpoint_configured(&self) -> bool {
        self.endpoint_url
            .as_deref()
            .map(str::trim)
            .is_some_and(|u| !u.is_empty())
    }

    /// Resolve an optional heterogeneous default model for a Wave DAG node based on its `exec_mode`
    /// when the planner did not specify an explicit `target_model`.
    pub fn model_for_wave_mode(&self, mode: crate::domain::DagNodeExecMode) -> Option<&str> {
        let candidate = match mode {
            crate::domain::DagNodeExecMode::ReadOnly => self.plan_scout_model.as_deref(),
            crate::domain::DagNodeExecMode::WorktreeWrite => self.plan_worker_model.as_deref(),
            crate::domain::DagNodeExecMode::QaVerify => self.plan_qa_model.as_deref(),
            crate::domain::DagNodeExecMode::MainWrite => None,
        };
        candidate.map(str::trim).filter(|m| !m.is_empty())
    }
}

/// Compact summary of one recent conversation turn supplied as context to the decision model.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecentTurnDigest {
    pub role: String,
    pub summary: String,
}

/// Complete context passed to [`DecisionRouter::classify`].
#[derive(Clone, Debug)]
pub struct DecisionRouteInput {
    pub user_message: String,
    pub recent_turns: Vec<RecentTurnDigest>,
    pub has_active_dag: bool,
    pub plan_phase: SessionPlanPhase,
    pub is_voice: bool,
    pub has_workspace: bool,
    pub has_images: bool,
}

/// Structured output returned by [`DecisionRouter::classify`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DecisionRouteResult {
    pub route: IntentRoute,
    pub source: String,
    pub confidence: f64,
    #[serde(default)]
    pub route_probabilities: HashMap<String, f64>,
    pub needs_clarification: f64,
    pub high_risk: f64,
    pub high_risk_flagged: bool,
    #[serde(default)]
    pub recommended_tool_groups: Vec<String>,
    #[serde(default)]
    pub engine_tier: EngineTier,
    #[serde(default)]
    pub engine_tier_confidence: f64,
    #[serde(default)]
    pub model_tier: ModelTier,
    #[serde(default)]
    pub model_tier_confidence: f64,
    #[serde(default)]
    pub need_workbench_app: f64,
    pub latency_ms: u64,
}

impl DecisionRouteResult {
    /// Render a compact ephemeral XML hint injected into `turn_board_notes` (outside static
    /// `messages[0]`, preserving LLM KV prompt cache stability).
    pub fn hint_xml(&self, plan_auto_execute: bool, max_parallel_windows: usize) -> String {
        let mut lines = vec![format!(
            "<turn-route-decision route=\"{}\" source=\"{}\" confidence=\"{:.2}\" clarify=\"{:.2}\" high_risk=\"{:.2}\" latency_ms=\"{}\">",
            self.route.as_str(),
            self.source,
            self.confidence,
            self.needs_clarification,
            self.high_risk,
            self.latency_ms,
        )];
        match self.route {
            IntentRoute::Chat => {
                lines.push(
                    "高置信闲聊/轻量问答快路径：直接自然简洁回复用户，无需挂载重工具或展开冗余计划。"
                        .to_owned(),
                );
            }
            IntentRoute::QuickAction => {
                lines.push(
                    "短任务直执路径：直接动手完成并验证；若探索后发现涉及跨模块重构或多步并发长链路，可调用 `plan_mode(action=\"enter\")` 随时升级进入规划模式。"
                        .to_owned(),
                );
            }
            IntentRoute::PlanMode => {
                let exec_note = if plan_auto_execute {
                    format!(
                        "当前已开启自动执行（`auto_execute=true`，并发上限 `{max_parallel_windows}` 窗口）：调用 `plan_mode(action=\"submit\", ...)` 提交带 `write_scope` 与 `exec_mode` 的 Wave DAG 后，内核将立即按波次自动并发派发独立 Worktree 子窗执行并自动合流。"
                    )
                } else {
                    "调用 `plan_mode(action=\"submit\", ...)` 提交 Wave DAG 蓝图后等待用户确认批准。".to_owned()
                };
                lines.push(format!(
                    "已进入规划模式（Drafting 只读态，**禁止调用 `bash`**）：\n\
                     1) 工作区文件快照与 README 已附在下方 `<workspace-snapshot>`；若是需求清晰的新项目/空仓库，**请在本轮直接调用 `plan_mode(action=\"submit\")`**，不要空转调 `bash`/`glob`/`read`！仅在大型存量代码库跨模块调研时才并行调用 `session_open(read_only=true, background=true)`；\n\
                     2) 调用 `plan_mode(action=\"submit\", title=..., nodes=[...])` 生成紧凑的 **3 波次** Wave DAG：\n\
                        - Wave 0：共享契约/数据模型节点（`exec_mode=\"worktree_write\"`，建议填轻量化 `verify_cmd` 如 `python3 -m py_compile src/models.py` 作为合流门禁，内核门禁通过才合流并把契约源码自动直注给 Wave 1）；\n\
                        - Wave 1：将 `write_scope` 互不相交的独立实现模块标为 `exec_mode=\"worktree_write\"` 并发执行——**凡消费共享契约的 Wave 1 节点必须显式声明 `depends_on: [\"<wave0-id>\"]`**（勿省略依赖把实现和契约同波发射，否则吃不到上游契约直注与门禁保护）；内核硬拦截写工具与合流前的 `bash` 越界改动；\n\
                        - Wave 2：**合并写集成测试与全链路验收**为单个 `exec_mode=\"qa_verify\"` 节点（切勿拆成两波串行）；\n\
                        - 注意：**切勿用 `glob` 探测 `.git`**，Wave 0/1 并行写节点一律保持 `worktree_write`；\n\
                     3) {exec_note}"
                ));
            }
        }
        if self.needs_clarification >= 0.65 && self.route != IntentRoute::Chat {
            lines.push(
                "注意：前置决策评估当前需求存在较高模糊度，若关键约束缺失请在落盘前先简短确认。"
                    .to_owned(),
            );
        }
        if self.high_risk_flagged {
            lines.push(
                "高危操作预警：前置风控检测到潜在破坏性/生产敏感意图，所有写文件与危险命令将触发 Zero-Trust 审批检查。"
                    .to_owned(),
            );
        }
        if !self.recommended_tool_groups.is_empty() {
            lines.push(format!(
                "已预激活建议工具组：{}",
                self.recommended_tool_groups.join(", ")
            ));
        }
        lines.push("</turn-route-decision>".to_owned());
        lines.join("\n")
    }
}

/// Synthetic kernel-generated turn prefixes (fork callbacks, delegations, cron wakes, etc.)
/// that represent system events rather than fresh user intents and must never be re-routed.
const SYSTEM_SYNTHETIC_TURN_PREFIXES: &[&str] = &[
    "[Background Fork Completed]",
    "[Delegation Completed]",
    "[Scheduled ",
    "[定时任务]",
    "[System ",
    "[Soul Takeover ",
    "[Attention Gate]",
    "[Triad ",
];

pub fn is_system_synthetic_turn_message(user_message: &str) -> bool {
    let trimmed = user_message.trim_start();
    SYSTEM_SYNTHETIC_TURN_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

/// Explicit slash-command override parsed at 0ms before any network call.
pub fn parse_explicit_route_command(user_message: &str) -> Option<IntentRoute> {
    let trimmed = user_message.trim_start();
    let token = trimmed.split_whitespace().next()?;
    match token.to_ascii_lowercase().as_str() {
        "/plan" => Some(IntentRoute::PlanMode),
        "/quick" | "/act" => Some(IntentRoute::QuickAction),
        "/chat" => Some(IntentRoute::Chat),
        _ => None,
    }
}

fn is_loopback_endpoint(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://127.0.0.1")
        || lower.starts_with("http://localhost")
        || lower.starts_with("http://[::1]")
        || lower.starts_with("https://127.0.0.1")
        || lower.starts_with("https://localhost")
}

fn is_local_or_private_endpoint(url: &str) -> bool {
    if is_loopback_endpoint(url) {
        return true;
    }
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let lower = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".local") || lower.ends_with(".lan") {
        return true;
    }
    if let Ok(ip) = lower.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
            std::net::IpAddr::V6(v6) => v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00,
        };
    }
    false
}

/// Lightweight HTTP client wrapping a `/v1/systemone` decision model endpoint.
#[derive(Clone, Debug)]
pub struct DecisionRouter {
    config: DecisionRouterConfig,
    client: reqwest::Client,
}

impl DecisionRouter {
    pub fn new(config: DecisionRouterConfig) -> Self {
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_millis(config.timeout_ms.min(250).max(50)))
            .timeout(Duration::from_millis(config.timeout_ms.max(50)));
        if config
            .endpoint_url
            .as_deref()
            .is_some_and(is_loopback_endpoint)
        {
            builder = builder.no_proxy();
        }
        let client = builder.build().unwrap_or_else(|_| reqwest::Client::new());
        Self { config, client }
    }

    pub fn from_env() -> Self {
        Self::new(DecisionRouterConfig::from_env())
    }

    pub fn config(&self) -> &DecisionRouterConfig {
        &self.config
    }

    /// Classify one user turn. Returns `None` if neither an explicit command nor a live System One
    /// endpoint produces a decision (fail-open so the runtime smoothly falls back to 0-token rules).
    pub async fn classify(&self, input: &DecisionRouteInput) -> Option<DecisionRouteResult> {
        if is_system_synthetic_turn_message(&input.user_message) {
            return None;
        }
        if let Some(explicit) = parse_explicit_route_command(&input.user_message) {
            let mut recommended_tool_groups = Vec::new();
            if explicit == IntentRoute::PlanMode {
                recommended_tool_groups.push("parallel".to_owned());
                recommended_tool_groups.push("orchestration".to_owned());
            }
            let mut probs = HashMap::new();
            probs.insert(explicit.as_str().to_owned(), 1.0);
            return Some(DecisionRouteResult {
                route: explicit,
                source: "explicit_command".to_owned(),
                confidence: 1.0,
                route_probabilities: probs,
                needs_clarification: 0.0,
                high_risk: 0.0,
                high_risk_flagged: false,
                recommended_tool_groups,
                engine_tier: match explicit {
                    IntentRoute::Chat => EngineTier::FastChat,
                    IntentRoute::QuickAction | IntentRoute::PlanMode => EngineTier::HeavyAcp,
                },
                engine_tier_confidence: 1.0,
                model_tier: match explicit {
                    IntentRoute::Chat => ModelTier::Fast,
                    IntentRoute::QuickAction => ModelTier::Balanced,
                    IntentRoute::PlanMode => ModelTier::Strong,
                },
                model_tier_confidence: 1.0,
                need_workbench_app: 0.0,
                latency_ms: 0,
            });
        }

        let endpoint = self
            .config
            .endpoint_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())?;
        if input.user_message.trim().is_empty() {
            return None;
        }

        let started = std::time::Instant::now();
        let payload = build_systemone_payload(&self.config, input);
        let mut req = self.client.post(endpoint).json(&payload);
        if let Some(key) = self
            .config
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
        {
            req = req.bearer_auth(key);
        }

        let resp = match req.send().await {
            Ok(r) => r,
            Err(err) => {
                tracing::debug!(
                    endpoint = %endpoint,
                    error = %err,
                    "decision router request failed (fail-open to 0-token rules)"
                );
                return None;
            }
        };
        if !resp.status().is_success() {
            tracing::debug!(
                endpoint = %endpoint,
                status = %resp.status(),
                "decision router returned non-2xx status (fail-open)"
            );
            return None;
        }
        let body: Value = match resp.json().await {
            Ok(v) => v,
            Err(err) => {
                tracing::debug!(
                    endpoint = %endpoint,
                    error = %err,
                    "decision router JSON parse failed (fail-open)"
                );
                return None;
            }
        };
        let latency_ms = started.elapsed().as_millis() as u64;
        interpret_systemone_response(&self.config, input, &body, latency_ms)
    }
}

pub(crate) fn build_systemone_payload(
    config: &DecisionRouterConfig,
    input: &DecisionRouteInput,
) -> Value {
    let mut body = json!({
        "state": {
            "user_message": input.user_message.chars().take(2400).collect::<String>(),
            "recent_turns": input.recent_turns,
            "session_context": {
                "has_active_dag": input.has_active_dag,
                "plan_phase": input.plan_phase.as_str(),
                "is_voice": input.is_voice,
                "has_workspace": input.has_workspace,
                "has_images": input.has_images,
            }
        },
        "questions": {
            "route": {
                "type": "choice",
                "instructions": "根据用户请求的复杂度、是否需要操作文件/工具以及多轮上下文，判断应进入哪种执行模式",
                "criteria": {
                    "chat": "纯闲聊、问候、简单概念问答或仅总结上文对话，无需读写工作区文件或执行工具",
                    "quick_action": "范围明确、步骤少（1~3步）的短任务，如查状态、读代码、改少量代码、修单个明确报错，直接执行",
                    "plan_mode": "跨模块改造、架构设计、从零开发完整功能、大规模重构或需要多步调研与并发协作的长任务，应先进入规划模式"
                }
            },
            "needs_clarification": {
                "type": "noul",
                "instructions": "用户需求是否过于模糊或缺失关键约束，动手修改前需要先追问澄清？"
            },
            "high_risk": {
                "type": "noul",
                "instructions": "该请求是否涉及删库、修改生产环境、破坏性 Git/文件删除、凭证变更或资金等高危操作？"
            },
            "need_web_or_browser": {
                "type": "noul",
                "instructions": "完成该请求是否大概率需要联网搜索、抓取网页或操作浏览器？"
            },
            "need_device_control": {
                "type": "noul",
                "instructions": "完成该请求是否需要操控桌面 GUI、手机屏幕或远程设备？"
            },
            "need_parallel_windows": {
                "type": "noul",
                "instructions": "该任务是否包含多个可独立并行调研或并行实现的子模块？"
            },
            "engine_tier": {
                "type": "choice",
                "instructions": "根据任务复杂度与工具需求，判断最合适的执行引擎层级",
                "criteria": {
                    "fast_chat": "无需任何工具的纯闲聊、问候或简单问答，走 1 秒极速对话模型",
                    "fast_tool_api": "范围明确的单步或轻量工具查询/控制（如米家智能家居查风扇/开关灯/设备列表、查中枢简报与状态、查/写记忆、定时提醒、查天气），走 3 秒轻量 API 工具通道直达，无需启动重型工程代理",
                    "heavy_acp": "涉及读改源码、架构重构、复杂排障、测试构建、会话窗口治理、跨项目委派或长时间多步执行的重任务，交给重型 ACP 工程代理"
                }
            },
            "need_workbench_app": {
                "type": "noul",
                "instructions": "该请求是否涉及已安装的工作台应用（如米家智能家居风扇/灯/空调/喂食器、运维工作台、项目管理台）的查询或控制？"
            },
            "model_tier": {
                "type": "choice",
                "instructions": "根据本轮任务的推理复杂度与工具使用难度，为自动路由选择最合适的模型档位",
                "criteria": {
                    "fast": "寒暄问候、简单常识问答、轻量状态查询或极短指令，用低延迟轻量模型即可",
                    "balanced": "常规多轮对话、业务数据查询、普通工具调用、文档整理与日常办公任务，用综合均衡主力模型",
                    "strong": "复杂代码编写与重构、深度排障、跨模块架构设计、严谨数学/财务精算或长链路多步规划，需要高推理强模型"
                }
            }
        }
    });
    if let Some(model) = config
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        body["model"] = Value::String(model.to_owned());
    }
    body
}

/// Apply calibrated threshold guardrails to a raw `/v1/systemone` JSON payload.
pub fn interpret_systemone_response(
    config: &DecisionRouterConfig,
    input: &DecisionRouteInput,
    body: &Value,
    latency_ms: u64,
) -> Option<DecisionRouteResult> {
    let answers = body.get("answers")?.as_object()?;
    let route_obj = answers.get("route")?.as_object()?;

    let mut probs: HashMap<String, f64> = HashMap::new();
    if let Some(prob_map) = route_obj.get("probabilities").and_then(Value::as_object) {
        for (k, v) in prob_map {
            if let Some(p) = v.as_f64() {
                probs.insert(k.to_ascii_lowercase(), p.clamp(0.0, 1.0));
            }
        }
    }

    let p_chat = probs.get("chat").copied().unwrap_or(0.0);
    let p_plan = probs.get("plan_mode").copied().unwrap_or(0.0);
    let p_quick = probs.get("quick_action").copied().unwrap_or(0.0);

    // Threshold-gated routing:
    // - Chat requires high confidence AND no active DAG / active plan / image attachments.
    // - PlanMode requires high confidence (when not already executing a plan).
    // - Everything ambiguous defaults safely to QuickAction (which can still escalate mid-turn).
    let chat_allowed =
        !input.has_active_dag && input.plan_phase == SessionPlanPhase::None && !input.has_images;

    let (route, confidence) = if chat_allowed && p_chat >= config.chat_threshold {
        (IntentRoute::Chat, p_chat)
    } else if input.plan_phase == SessionPlanPhase::None && p_plan >= config.plan_threshold {
        (IntentRoute::PlanMode, p_plan)
    } else if probs.is_empty() {
        let raw_choice = route_obj
            .get("choice")
            .and_then(Value::as_str)
            .and_then(IntentRoute::parse)
            .unwrap_or(IntentRoute::QuickAction);
        let conf = route_obj
            .get("confidence")
            .and_then(Value::as_f64)
            .unwrap_or(0.5);
        let guarded = match raw_choice {
            IntentRoute::Chat if chat_allowed && conf >= config.chat_threshold => IntentRoute::Chat,
            IntentRoute::PlanMode
                if input.plan_phase == SessionPlanPhase::None && conf >= config.plan_threshold =>
            {
                IntentRoute::PlanMode
            }
            _ => IntentRoute::QuickAction,
        };
        (guarded, conf)
    } else {
        let conf = p_quick.max(
            route_obj
                .get("confidence")
                .and_then(Value::as_f64)
                .unwrap_or(p_quick),
        );
        (IntentRoute::QuickAction, conf)
    };

    let noul_prob = |key: &str| -> f64 {
        answers
            .get(key)
            .and_then(Value::as_object)
            .and_then(|o| o.get("noul").or_else(|| o.get("probability")))
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .clamp(0.0, 1.0)
    };

    let needs_clarification = noul_prob("needs_clarification");
    let high_risk = noul_prob("high_risk");
    let high_risk_flagged = high_risk >= config.high_risk_threshold;

    let mut recommended_tool_groups: Vec<String> = Vec::new();
    if route != IntentRoute::Chat {
        if route == IntentRoute::PlanMode {
            recommended_tool_groups.push("parallel".to_owned());
            recommended_tool_groups.push("orchestration".to_owned());
        } else if noul_prob("need_parallel_windows") >= config.tool_group_threshold {
            recommended_tool_groups.push("parallel".to_owned());
        }
        if noul_prob("need_web_or_browser") >= config.tool_group_threshold {
            recommended_tool_groups.push("web".to_owned());
        }
        if noul_prob("need_device_control") >= config.tool_group_threshold {
            recommended_tool_groups.push("device".to_owned());
        }
    }

    let need_workbench_app = noul_prob("need_workbench_app");
    let (engine_tier, engine_tier_confidence) = if route == IntentRoute::Chat {
        (EngineTier::FastChat, confidence)
    } else if route == IntentRoute::QuickAction
        && !input.has_active_dag
        && input.plan_phase == SessionPlanPhase::None
        && !input.has_images
        && !high_risk_flagged
    {
        if let Some(et_obj) = answers.get("engine_tier").and_then(Value::as_object) {
            let mut p_fast_tool = 0.0f64;
            let mut p_heavy = 0.0f64;
            if let Some(pmap) = et_obj.get("probabilities").and_then(Value::as_object) {
                p_fast_tool = pmap
                    .get("fast_tool_api")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0);
                p_heavy = pmap
                    .get("heavy_acp")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0);
            } else if et_obj
                .get("choice")
                .and_then(Value::as_str)
                .and_then(EngineTier::parse)
                == Some(EngineTier::FastToolApi)
            {
                p_fast_tool = et_obj
                    .get("confidence")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0);
            }
            if p_fast_tool >= config.fast_tool_threshold && p_fast_tool > p_heavy {
                (EngineTier::FastToolApi, p_fast_tool)
            } else {
                (EngineTier::HeavyAcp, p_heavy.max(confidence))
            }
        } else {
            (EngineTier::HeavyAcp, confidence)
        }
    } else {
        (EngineTier::HeavyAcp, confidence)
    };

    let (model_tier, model_tier_confidence) =
        if let Some(mt_obj) = answers.get("model_tier").and_then(Value::as_object) {
            let mut best_tier = ModelTier::Balanced;
            let mut best_prob = -1.0f64;
            if let Some(pmap) = mt_obj.get("probabilities").and_then(Value::as_object) {
                for (k, v) in pmap {
                    if let (Some(tier), Some(p)) = (ModelTier::parse(k), v.as_f64()) {
                        let clamped = p.clamp(0.0, 1.0);
                        if clamped > best_prob {
                            best_prob = clamped;
                            best_tier = tier;
                        }
                    }
                }
            }
            if best_prob < 0.0 {
                best_tier = mt_obj
                    .get("choice")
                    .and_then(Value::as_str)
                    .and_then(ModelTier::parse)
                    .unwrap_or(ModelTier::Balanced);
                best_prob = mt_obj
                    .get("confidence")
                    .and_then(Value::as_f64)
                    .unwrap_or(confidence)
                    .clamp(0.0, 1.0);
            }
            // Guardrail: never downgrade high-risk, PlanMode, or vision turns to `fast`.
            let guarded = if route == IntentRoute::PlanMode {
                ModelTier::Strong
            } else if (input.has_images || high_risk_flagged) && best_tier == ModelTier::Fast {
                ModelTier::Balanced
            } else {
                best_tier
            };
            (guarded, best_prob)
        } else {
            let derived = match route {
                IntentRoute::Chat if !input.has_images && !high_risk_flagged => ModelTier::Fast,
                IntentRoute::PlanMode => ModelTier::Strong,
                _ if high_risk_flagged => ModelTier::Strong,
                _ => ModelTier::Balanced,
            };
            (derived, confidence)
        };

    Some(DecisionRouteResult {
        route,
        source: "systemone".to_owned(),
        confidence,
        route_probabilities: probs,
        needs_clarification,
        high_risk,
        high_risk_flagged,
        recommended_tool_groups,
        engine_tier,
        engine_tier_confidence,
        model_tier,
        model_tier_confidence,
        need_workbench_app,
        latency_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::post, Json, Router};

    fn sample_input(msg: &str) -> DecisionRouteInput {
        DecisionRouteInput {
            user_message: msg.to_owned(),
            recent_turns: vec![],
            has_active_dag: false,
            plan_phase: SessionPlanPhase::None,
            is_voice: false,
            has_workspace: true,
            has_images: false,
        }
    }

    #[test]
    fn explicit_commands_override_at_zero_latency() {
        assert_eq!(
            parse_explicit_route_command("/plan 重构认证系统"),
            Some(IntentRoute::PlanMode)
        );
        assert_eq!(
            parse_explicit_route_command("  /quick 改一下端口"),
            Some(IntentRoute::QuickAction)
        );
        assert_eq!(
            parse_explicit_route_command("/chat 你好"),
            Some(IntentRoute::Chat)
        );
        assert_eq!(parse_explicit_route_command("普通消息"), None);
        assert!(is_system_synthetic_turn_message(
            "[Background Fork Completed] fork-123 finished"
        ));
        assert!(!is_system_synthetic_turn_message("帮我看看日志"));
    }

    #[test]
    fn threshold_guardrails_block_chat_when_dag_or_low_confidence() {
        let cfg = DecisionRouterConfig::default();
        let body = json!({
            "answers": {
                "route": {
                    "type": "choice",
                    "choice": "chat",
                    "probabilities": { "chat": 0.91, "quick_action": 0.07, "plan_mode": 0.02 },
                    "confidence": 0.89
                },
                "needs_clarification": { "type": "noul", "noul": 0.05 },
                "high_risk": { "type": "noul", "noul": 0.01 },
                "need_web_or_browser": { "type": "noul", "noul": 0.02 },
                "need_device_control": { "type": "noul", "noul": 0.01 },
                "need_parallel_windows": { "type": "noul", "noul": 0.01 }
            }
        });

        // Clean state -> Chat
        let res = interpret_systemone_response(&cfg, &sample_input("你好"), &body, 120)
            .expect("decision");
        assert_eq!(res.route, IntentRoute::Chat);
        assert!(res.recommended_tool_groups.is_empty());

        // Active DAG -> blocked from Chat, falls back to QuickAction
        let mut with_dag = sample_input("继续");
        with_dag.has_active_dag = true;
        let res_dag = interpret_systemone_response(&cfg, &with_dag, &body, 120).expect("decision");
        assert_eq!(res_dag.route, IntentRoute::QuickAction);

        // Below chat threshold (0.80 < 0.85) -> QuickAction
        let border_body = json!({
            "answers": {
                "route": {
                    "type": "choice",
                    "choice": "chat",
                    "probabilities": { "chat": 0.80, "quick_action": 0.18, "plan_mode": 0.02 },
                    "confidence": 0.72
                }
            }
        });
        let res_border = interpret_systemone_response(&cfg, &sample_input("嗯"), &border_body, 90)
            .expect("decision");
        assert_eq!(res_border.route, IntentRoute::QuickAction);
    }

    #[test]
    fn plan_mode_auto_recommends_parallel_and_orchestration_and_flags_high_risk() {
        let cfg = DecisionRouterConfig::default();
        let body = json!({
            "answers": {
                "route": {
                    "type": "choice",
                    "choice": "plan_mode",
                    "probabilities": { "chat": 0.01, "quick_action": 0.05, "plan_mode": 0.94 },
                    "confidence": 0.92
                },
                "needs_clarification": { "type": "noul", "noul": 0.42 },
                "high_risk": { "type": "noul", "noul": 0.88 },
                "need_web_or_browser": { "type": "noul", "noul": 0.78 },
                "need_device_control": { "type": "noul", "noul": 0.12 },
                "need_parallel_windows": { "type": "noul", "noul": 0.91 }
            }
        });
        let res = interpret_systemone_response(
            &cfg,
            &sample_input("重构生产库分表与鉴权系统"),
            &body,
            145,
        )
        .expect("decision");
        assert_eq!(res.route, IntentRoute::PlanMode);
        assert!(res.high_risk_flagged);
        assert!(res.recommended_tool_groups.contains(&"parallel".to_owned()));
        assert!(res
            .recommended_tool_groups
            .contains(&"orchestration".to_owned()));
        assert!(res.recommended_tool_groups.contains(&"web".to_owned()));
        let xml = res.hint_xml(true, 5);
        assert!(xml.contains("auto_execute=true"));
        assert!(xml.contains("`5` 窗口"));
        assert!(xml.contains("高危操作预警"));
    }

    #[tokio::test]
    async fn live_mock_http_roundtrip_and_timeout_fail_open() {
        let app = Router::new()
            .route(
                "/v1/systemone",
                post(|Json(_body): Json<Value>| async {
                    Json(json!({
                        "answers": {
                            "route": {
                                "type": "choice",
                                "choice": "plan_mode",
                                "probabilities": { "chat": 0.02, "quick_action": 0.06, "plan_mode": 0.92 },
                                "confidence": 0.90
                            },
                            "needs_clarification": { "type": "noul", "noul": 0.2 },
                            "high_risk": { "type": "noul", "noul": 0.1 },
                            "need_web_or_browser": { "type": "noul", "noul": 0.1 },
                            "need_device_control": { "type": "noul", "noul": 0.05 },
                            "need_parallel_windows": { "type": "noul", "noul": 0.88 }
                        }
                    }))
                }),
            )
            .route(
                "/v1/slow",
                post(|| async {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    Json(json!({}))
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let router = DecisionRouter::new(DecisionRouterConfig {
            endpoint_url: Some(format!("http://{addr}/v1/systemone")),
            timeout_ms: 1000,
            ..DecisionRouterConfig::default()
        });
        let decision = router
            .classify(&sample_input("从零设计多窗口并发插件系统"))
            .await
            .expect("mock decision");
        assert_eq!(decision.route, IntentRoute::PlanMode);
        assert_eq!(decision.source, "systemone");

        // Timeout must fail-open (`None`), never panic or hang.
        let slow_router = DecisionRouter::new(DecisionRouterConfig {
            endpoint_url: Some(format!("http://{addr}/v1/slow")),
            timeout_ms: 80,
            ..DecisionRouterConfig::default()
        });
        let slow_res = slow_router.classify(&sample_input("普通请求")).await;
        assert!(slow_res.is_none(), "timeout must fail-open to None");

        server.abort();
    }

    #[test]
    fn jev_three_tier_engine_routing_gates_fast_chat_fast_tool_and_heavy_acp() {
        let cfg = DecisionRouterConfig::default();

        // 1. High-confidence fast_tool_api (smart home fan query) -> EngineTier::FastToolApi
        let fan_body = json!({
            "answers": {
                "route": {
                    "choice": "quick_action",
                    "probabilities": { "chat": 0.04, "quick_action": 0.92, "plan_mode": 0.04 },
                    "confidence": 0.92
                },
                "engine_tier": {
                    "choice": "fast_tool_api",
                    "probabilities": { "fast_chat": 0.02, "fast_tool_api": 0.96, "heavy_acp": 0.02 },
                    "confidence": 0.96
                },
                "need_workbench_app": { "noul": 0.72 },
                "needs_clarification": { "noul": 0.05 },
                "high_risk": { "noul": 0.02 }
            }
        });
        let fan_res = interpret_systemone_response(&cfg, &sample_input("我风扇开着吗"), &fan_body, 180)
            .expect("fan decision");
        assert_eq!(fan_res.route, IntentRoute::QuickAction);
        assert_eq!(fan_res.engine_tier, EngineTier::FastToolApi);
        assert!(fan_res.need_workbench_app >= 0.70);

        // 2. Low-confidence quick_action (e.g. "整理下窗口会话") -> fail-safe to EngineTier::HeavyAcp
        let low_body = json!({
            "answers": {
                "route": {
                    "choice": "quick_action",
                    "probabilities": { "chat": 0.10, "quick_action": 0.55, "plan_mode": 0.35 },
                    "confidence": 0.55
                },
                "engine_tier": {
                    "choice": "fast_tool_api",
                    "probabilities": { "fast_chat": 0.05, "fast_tool_api": 0.45, "heavy_acp": 0.50 },
                    "confidence": 0.45
                },
                "high_risk": { "noul": 0.10 }
            }
        });
        let low_res = interpret_systemone_response(&cfg, &sample_input("整理下窗口会话"), &low_body, 190)
            .expect("low conf decision");
        assert_eq!(low_res.engine_tier, EngineTier::HeavyAcp);

        // 3. High-risk quick_action MUST NOT take FastToolApi -> escalates to HeavyAcp
        let risky_body = json!({
            "answers": {
                "route": {
                    "choice": "quick_action",
                    "probabilities": { "chat": 0.01, "quick_action": 0.95, "plan_mode": 0.04 },
                    "confidence": 0.95
                },
                "engine_tier": {
                    "choice": "fast_tool_api",
                    "probabilities": { "fast_chat": 0.01, "fast_tool_api": 0.95, "heavy_acp": 0.04 },
                    "confidence": 0.95
                },
                "high_risk": { "noul": 0.90 }
            }
        });
        let risky_res = interpret_systemone_response(&cfg, &sample_input("删掉生产库"), &risky_body, 150)
            .expect("risky decision");
        assert!(risky_res.high_risk_flagged);
        assert_eq!(risky_res.engine_tier, EngineTier::HeavyAcp);
        assert_eq!(risky_res.model_tier, ModelTier::Strong);
    }

    #[test]
    fn model_tier_question_and_guardrails_drive_auto_routing() {
        let cfg = DecisionRouterConfig::default();
        let payload = build_systemone_payload(&cfg, &sample_input("帮我重构路由模块并写测试"));
        assert!(payload["questions"]["model_tier"]["criteria"]["fast"].is_string());
        assert!(payload["questions"]["model_tier"]["criteria"]["balanced"].is_string());
        assert!(payload["questions"]["model_tier"]["criteria"]["strong"].is_string());

        // Strong coding task
        let strong_body = json!({
            "answers": {
                "route": { "choice": "quick_action", "probabilities": { "chat": 0.05, "quick_action": 0.80, "plan_mode": 0.15 }, "confidence": 0.80 },
                "model_tier": { "choice": "strong", "probabilities": { "fast": 0.05, "balanced": 0.15, "strong": 0.80 }, "confidence": 0.80 }
            }
        });
        let strong_res = interpret_systemone_response(&cfg, &sample_input("重构路由并写单测"), &strong_body, 110).unwrap();
        assert_eq!(strong_res.model_tier, ModelTier::Strong);

        // Simple greeting -> fast
        let fast_body = json!({
            "answers": {
                "route": { "choice": "chat", "probabilities": { "chat": 0.96, "quick_action": 0.03, "plan_mode": 0.01 }, "confidence": 0.96 },
                "model_tier": { "choice": "fast", "probabilities": { "fast": 0.92, "balanced": 0.06, "strong": 0.02 }, "confidence": 0.92 }
            }
        });
        let fast_res = interpret_systemone_response(&cfg, &sample_input("你好"), &fast_body, 90).unwrap();
        assert_eq!(fast_res.model_tier, ModelTier::Fast);

        // Vision turn refuses downgrade to fast -> upgraded to balanced
        let mut with_img = sample_input("看看这张图");
        with_img.has_images = true;
        let img_res = interpret_systemone_response(&cfg, &with_img, &fast_body, 95).unwrap();
        assert_eq!(img_res.model_tier, ModelTier::Balanced);
    }
}
