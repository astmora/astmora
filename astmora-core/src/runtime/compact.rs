use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{json, Value};

use crate::{
    domain::{HotSession, SessionEngine, SessionKind, TraceSpanKind, TraceSpanStatus},
    llm::{AcpUsage, MessageRole},
    memory::{MemoryKind, MemoryScope, MemoryTier, MemoryWriteOptions},
};

use super::{
    context::ContextBudget, engine::Runtime, tools::ToolExecutionOutput, trace::TraceCollector,
};

pub const SESSION_COMPACT_CAPABILITY_ID: &str = "session-compact";

const EMBEDDED_SESSION_COMPACT_PROMPT: &str = "## Mounted Capability: 会话压缩与记忆整理 (`session-compact`)

# 会话压缩与记忆整理总纲（Session Compact）

你是 `intelligence-hub` 派出的**临时上下文整理会话**。你的任务是对目标智能体主会话中 `<= watermark_seq` 的历史区间做一次干净、精准、非阻塞的上下文净化与记忆整理。

## 核心心智模型

1. **第三方冷静视角**：你不是陷入细节中的当事会话，你的职责是替原主会话清掉噪音与误导分支，让原主会话在未来数十轮中保持极高信噪比。
2. **绝不丢失事实真相**：所有原文都已永久保存在冷数据库 `chat_history` 中，被摘除或折叠的条目绝不会物理消失，随时可通过 `memory_recall(include_history=true)` 或 `seq` 回查。
3. **严格遵守水位线边界**：你只能处理 `seq <= watermark_seq` 的历史区间；任何 `> watermark_seq` 的热对话正在原主会话中并发进行，严禁触碰。
4. **先摘除噪音，再折叠精华，顺手整理记忆**：
   - **动态摘除（`evict_seqs`）**：已取消的方案、中途走偏的猜想、重复报错的死胡同、过期文件内容快照、纯寒暄与无信息量的过程废话 —— **直接摘除，连摘要都不要写进去**，防止污染后续注意力。
   - **精华折叠（`fold_seqs` + `summary`）**：真正推进了目标的关键决策、已验证结论、改动文件路径、命令退出码、未闭环承诺与当前上下文状态 —— 压成结构化、高密度延续摘要。
   - **记忆沉淀（`memory_ops`）**：把跨越当前会话仍有长期价值的事实/决策/规则写入对应 `agent:<id>` 或 `domain:<project>` 的热记忆或冷归档（`tier: \"hot\" | \"archive\"`），把已经完结的旧待办清出热记忆。

# 上下文整理验收底线（Quality Bar）

每次提交 `session_compact_apply` 前必须逐条自检：

1. **完整性**：
   - 目标会话当前的**核心目标、未闭环待办（Active Todos）、已敲定技术/业务决策、关键文件路径与端口/标识符**必须全部保留在 `summary` 或已落入 `memory_ops`。
2. **去噪度**：
   - 明确被用户否决/取消的分支、已走通前的中间试错死胡同必须放入 `evict_seqs`，且**不得在 `summary` 中把已废弃方案误写成当前生效方案**。
3. **精确度**：
   - `evict_seqs` 与 `fold_seqs` 必须仅来自 `session_compact_inspect` 返回的真实 `seq`（且全部 `<= watermark_seq`），二者不可重叠；
   - 延续摘要 `summary` 必须紧凑清晰（优先分点，保留关键 `seq` 指针以便回溯），避免复读冗长工具原文。
4. **记忆克制**：
   - 仅把跨会话真正有价值的稳定事实、决策、踩坑规则写入 `memory_ops`；短期细节用 `tier: \"archive\"` 沉降冷库，保持热 `memory.md` 短小精悍。
5. **必然闭环**：
   - 必须调用 `session_compact_apply` 一次性原子提交整理补丁，严禁只输出口头分析而不落盘。

### Skill: `context-compactor`
- tools: `session_compact_inspect`, `session_compact_apply`

# Skill: context-compactor（上下文整理规程）

严格按以下 **3 步标准工序** 完成整理，通常 **2 轮工具调用**即可收口：

## Step 1：取切片摸底（Inspect）
- 调用 `session_compact_inspect`，传入目标 `agent_id`、`session_id` 和本次任务的 `watermark_seq`。
- 同时审视返回的：
  - `previous_summary`（上一轮已有延续摘要，须继承其中仍然有效的要点）；
  - `entries`（待整理的 `<= watermark_seq` 历史条目列表，每条带精确 `seq`、`role`、`tool_name`、`tool_path` 与内容）；
  - `hot_memories`（目标智能体及关联领域当前热 `memory.md` 内容，避免重复写入）。

## Step 2：分类与提炼（Triage）
逐条检视 `entries` 中的每个 `seq`，将它精确划入以下两类之一（二者互斥，全部 `<= watermark_seq`）：

1. **`evict_seqs`（直接摘除，不入摘要）**：
   - 已被用户否决、取消或推翻的分支与方案；
   - 最终已修复的中间报错试错过程；
   - 被后续新版覆盖的过期文件快照与超长原始日志；
   - 无实质信息的寒暄、确认噪音。
2. **`fold_seqs`（折叠为延续摘要）**：
   - 推进当前任务的有效对话、最终生效的方案决策、实测命令结果与改动路径、未完成待办。
3. **编写结构化 `summary`**（合并继承 `previous_summary` 里的有效部分 + 本次 `fold_seqs` 精华，严格控制在 `summary_budget.recommended_max_chars` 以内；需要长期留存的细节转入 `memory_ops`，不要把 `summary` 写胖）：
   ```markdown
   ### 当前目标与进展
   - ...
   ### 已定结论与关键资产（路径/端口/命令）
   - ...
   ### 未闭环待办
   - ...
   ```
4. **构造 `memory_ops`（可选，按需提炼）**：
   - 对具有长期复用价值的事实/决策/踩坑规则，产出 `{ \"op\": \"write\", \"scope\": \"agent:<id> | domain:<project>\", \"kind\": \"fact | rule | todo\", \"tier\": \"hot | archive\", \"content\": \"...\" }`；
   - 若某份热 `memory.md` 已明显冗余或包含过时待办，可产出 `{ \"op\": \"replace_hot\", \"scope\": \"...\", \"content\": \"<精炼后的完整 markdown>\" }`，并把换下来的长尾经验用 `tier: \"archive\"` 保留到冷索引。

## Step 3：原子提交补丁（Apply）
- 调用 `session_compact_apply` 一次性提交 `evict_seqs`、`fold_seqs`、`summary`、`memory_ops` 与一句简短的 `note`。
- 工具返回 `ok: true` 后，简短回复整理完成摘要并结束本压缩会话。";
pub const DEFAULT_CONTEXT_TOKENS: usize = 128_000;
const DEFAULT_SOFT_WATERMARK_RATIO: f32 = 0.65;
/// Hard ceiling for automatic background compaction on large-window models (128K / 256K / 1M)
/// so interactive `main` and Single True Brain (`brain-ops`) sessions never bloat to 80K–680K
/// tokens before compacting. Override via `ASTMORA_MAX_SOFT_THRESHOLD_TOKENS`.
pub const DEFAULT_MAX_AUTO_SOFT_THRESHOLD_TOKENS: usize = 48_000;
const DEFAULT_KEEP_RECENT_ENTRIES: usize = 4;
const DEFAULT_MIN_COMPACTABLE_ENTRIES: usize = 4;

/// Whether a session is a long-lived interactive/Single-True-Brain plane eligible for automatic
/// non-blocking host compaction (`SessionKind::Main` tabs AND every agent's `brain-ops`).
pub fn is_auto_compactable_session(kind: SessionKind, session_id: &str) -> bool {
    kind == SessionKind::Main || session_id == crate::domain::BRAIN_OPS_SESSION_ID
}

/// Optional absolute cap on automatic soft-watermark tokens for large model windows (>= 64K).
pub fn max_auto_soft_threshold_tokens() -> usize {
    std::env::var("ASTMORA_MAX_SOFT_THRESHOLD_TOKENS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n >= 4_000)
        .unwrap_or(DEFAULT_MAX_AUTO_SOFT_THRESHOLD_TOKENS)
}
const INSPECT_MAX_TOOL_CHARS: usize = 1600;
const INSPECT_MAX_TEXT_CHARS: usize = 2400;
const INSPECT_MAX_ENTRIES: usize = 80;
const INSPECT_MAX_TOTAL_BYTES: usize = 48 * 1024;
const SUMMARY_MIN_RECOMMENDED_CHARS: usize = 2000;
const SUMMARY_MAX_RECOMMENDED_CHARS: usize = 6000;

/// Configurable threshold policy controlling when the host (or hub patrol) automatically
/// spawns a non-blocking `session_compact` task.
#[derive(Clone, Copy, Debug)]
pub struct CompactPolicy {
    pub context_tokens: usize,
    pub soft_watermark_ratio: f32,
    pub keep_recent_entries: usize,
    pub min_compactable_entries: usize,
}

impl Default for CompactPolicy {
    fn default() -> Self {
        Self {
            context_tokens: DEFAULT_CONTEXT_TOKENS,
            soft_watermark_ratio: DEFAULT_SOFT_WATERMARK_RATIO,
            keep_recent_entries: DEFAULT_KEEP_RECENT_ENTRIES,
            min_compactable_entries: DEFAULT_MIN_COMPACTABLE_ENTRIES,
        }
    }
}

impl CompactPolicy {
    pub fn from_env() -> Self {
        let context_tokens = std::env::var("ASTMORA_NEXT_CONTEXT_TOKENS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n >= 200)
            .unwrap_or(DEFAULT_CONTEXT_TOKENS);
        let soft_watermark_ratio = std::env::var("ASTMORA_NEXT_SOFT_WATERMARK")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .map(|r| r.clamp(0.10, 0.95))
            .unwrap_or(DEFAULT_SOFT_WATERMARK_RATIO);
        let keep_recent_entries = std::env::var("ASTMORA_NEXT_KEEP_RECENT_ENTRIES")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(DEFAULT_KEEP_RECENT_ENTRIES);
        Self {
            context_tokens,
            soft_watermark_ratio,
            keep_recent_entries,
            min_compactable_entries: DEFAULT_MIN_COMPACTABLE_ENTRIES,
        }
    }

    pub fn soft_threshold_tokens(&self) -> usize {
        self.soft_threshold_for(self.context_tokens)
    }

    pub fn soft_threshold_for(&self, context_tokens: usize) -> usize {
        let ratio_threshold = ((context_tokens as f32) * self.soft_watermark_ratio).max(1.0) as usize;
        if self.uses_default_context_tokens() && context_tokens >= 64_000 {
            ratio_threshold.min(max_auto_soft_threshold_tokens())
        } else {
            ratio_threshold
        }
    }

    /// True when `context_tokens` is still the stock default (not explicitly overridden via
    /// `ASTMORA_NEXT_CONTEXT_TOKENS` or a custom test/caller policy), so `Runtime` may adopt
    /// the active model route's real context window (e.g. 200K for MiniMax-M3 / GLM-5 / Claude).
    pub fn uses_default_context_tokens(&self) -> bool {
        self.context_tokens == DEFAULT_CONTEXT_TOKENS
            && std::env::var("ASTMORA_NEXT_CONTEXT_TOKENS")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|&n| n >= 200)
                .is_none()
    }

    /// Recommended upper bound (in chars) for rolling `summary` (~5% of context window, clamped).
    pub fn recommended_summary_max_chars(&self) -> usize {
        let approx_chars = ((self.context_tokens as f32) * 0.05 * 3.0) as usize;
        approx_chars.clamp(SUMMARY_MIN_RECOMMENDED_CHARS, SUMMARY_MAX_RECOMMENDED_CHARS)
    }

    /// Hard rejection ceiling (1.5x recommended) in `session_compact_apply` to prevent runaway summary bloat.
    pub fn hard_summary_max_chars(&self) -> usize {
        self.recommended_summary_max_chars() * 3 / 2
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct SessionHealthReport {
    pub agent_id: String,
    pub session_id: String,
    pub kind: SessionKind,
    pub engine: SessionEngine,
    /// `"host_managed"` for stateless API sessions; `"acp_native_with_rollover"` for stateful ACP sessions.
    pub compaction_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_usage: Option<AcpUsage>,
    pub entry_count: usize,
    pub estimated_tokens: usize,
    pub context_tokens: usize,
    pub soft_threshold_tokens: usize,
    pub usage_ratio: f32,
    pub watermark_seq: i64,
    pub candidate_watermark_seq: Option<i64>,
    pub has_inflight_compact: bool,
    pub needs_compact: bool,
    pub has_summary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<ContextBudget>,
    pub updated_at: DateTime<Utc>,
}

/// Scoped context bound to a single temporary `SessionKind::Compact` worker session,
/// guaranteeing it only inspects and patches `seq <= watermark_seq` on its assigned target.
#[derive(Clone, Debug)]
pub struct CompactTaskContext {
    pub task_id: String,
    pub target_agent_id: String,
    pub target_session_id: String,
    pub watermark_seq: i64,
    pub before_tokens: usize,
    pub before_entries: usize,
}

pub fn build_session_health(
    session: &HotSession,
    policy: CompactPolicy,
    has_inflight_compact: bool,
) -> SessionHealthReport {
    build_session_health_for_engine(session, &session.engine, policy, has_inflight_compact)
}

pub fn build_session_health_for_engine(
    session: &HotSession,
    effective_engine: &SessionEngine,
    policy: CompactPolicy,
    has_inflight_compact: bool,
) -> SessionHealthReport {
    let is_acp = matches!(effective_engine, SessionEngine::Acp { .. });
    let context_tokens = if is_acp {
        session
            .acp_usage
            .as_ref()
            .and_then(|u| u.context_size)
            .map(|n| n as usize)
            .filter(|&n| n > 0)
            .unwrap_or(policy.context_tokens)
    } else {
        policy.context_tokens
    };
    let estimated_tokens = if is_acp {
        session
            .acp_usage
            .as_ref()
            .and_then(|u| u.used_tokens)
            .map(|n| n as usize)
            .unwrap_or_else(|| session.estimated_tokens())
    } else {
        session.estimated_tokens()
    };
    let soft_threshold = policy.soft_threshold_for(context_tokens);
    let usage_ratio = if context_tokens == 0 {
        0.0
    } else {
        (estimated_tokens as f32) / (context_tokens as f32)
    };
    let candidate_watermark_seq = session
        .compute_compact_watermark(policy.keep_recent_entries, policy.min_compactable_entries);
    // ACP sessions rely on their external engine's native auto-compaction during normal turns;
    // host patrol never double-compacts them automatically (explicit rollover compaction stays available).
    let needs_compact = !is_acp
        && is_auto_compactable_session(session.kind, &session.id)
        && !has_inflight_compact
        && estimated_tokens >= soft_threshold
        && candidate_watermark_seq.is_some();

    SessionHealthReport {
        agent_id: session.agent_id.clone(),
        session_id: session.id.clone(),
        kind: session.kind,
        engine: effective_engine.clone(),
        compaction_mode: if is_acp {
            "acp_native_with_rollover".to_owned()
        } else {
            "host_managed".to_owned()
        },
        acp_session_id: session.acp_session_id.clone(),
        acp_usage: session.acp_usage.clone(),
        entry_count: session.entries.len(),
        estimated_tokens,
        context_tokens,
        soft_threshold_tokens: soft_threshold,
        usage_ratio,
        watermark_seq: session.watermark_seq,
        candidate_watermark_seq,
        has_inflight_compact,
        needs_compact,
        has_summary: session
            .summary
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty()),
        budget: None,
        updated_at: session.updated_at,
    }
}

pub fn build_session_health_with_budget_for_engine(
    session: &HotSession,
    effective_engine: &SessionEngine,
    policy: CompactPolicy,
    has_inflight_compact: bool,
    budget: ContextBudget,
) -> SessionHealthReport {
    let is_acp = matches!(effective_engine, SessionEngine::Acp { .. });
    let estimated_tokens = if is_acp {
        session
            .acp_usage
            .as_ref()
            .and_then(|u| u.used_tokens)
            .map(|n| n as usize)
            .unwrap_or_else(|| budget.effective_watermark_tokens())
    } else {
        budget.effective_watermark_tokens()
    };
    let context_tokens = if is_acp {
        session
            .acp_usage
            .as_ref()
            .and_then(|u| u.context_size)
            .map(|n| n as usize)
            .filter(|&n| n > 0)
            .unwrap_or(budget.context_tokens)
    } else {
        budget.context_tokens
    };
    let soft_threshold = if is_acp {
        policy.soft_threshold_for(context_tokens)
    } else {
        budget.soft_threshold_tokens
    };
    let usage_ratio = if context_tokens == 0 {
        0.0
    } else {
        (estimated_tokens as f32) / (context_tokens as f32)
    };
    let candidate_watermark_seq = session
        .compute_compact_watermark(policy.keep_recent_entries, policy.min_compactable_entries);
    let needs_compact = !is_acp
        && is_auto_compactable_session(session.kind, &session.id)
        && !has_inflight_compact
        && (budget.soft_exceeded || budget.emergency_trimmed)
        && candidate_watermark_seq.is_some();

    SessionHealthReport {
        agent_id: session.agent_id.clone(),
        session_id: session.id.clone(),
        kind: session.kind,
        engine: effective_engine.clone(),
        compaction_mode: if is_acp {
            "acp_native_with_rollover".to_owned()
        } else {
            "host_managed".to_owned()
        },
        acp_session_id: session.acp_session_id.clone(),
        acp_usage: session.acp_usage.clone(),
        entry_count: session.entries.len(),
        estimated_tokens,
        context_tokens,
        soft_threshold_tokens: soft_threshold,
        usage_ratio,
        watermark_seq: session.watermark_seq,
        candidate_watermark_seq,
        has_inflight_compact,
        needs_compact,
        has_summary: session
            .summary
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty()),
        budget: Some(budget),
        updated_at: session.updated_at,
    }
}

pub async fn execute_compact_inspect(
    runtime: &Runtime,
    ctx: &CompactTaskContext,
    args: &Value,
) -> ToolExecutionOutput {
    let after_seq = args.get("after_seq").and_then(Value::as_i64).unwrap_or(0);
    let upto_seq = args
        .get("upto_seq")
        .and_then(Value::as_i64)
        .map(|n| n.min(ctx.watermark_seq))
        .unwrap_or(ctx.watermark_seq);

    let session = match runtime
        .sessions()
        .get(&ctx.target_agent_id, &ctx.target_session_id)
        .await
    {
        Ok(s) => s,
        Err(e) => return ToolExecutionOutput::err(e.to_string()),
    };

    let mut entries: Vec<Value> = Vec::new();
    let mut cumulative_bytes = 0usize;
    let mut has_more = false;
    let mut last_included_seq: Option<i64> = None;

    for e in session
        .entries
        .iter()
        .filter(|e| e.seq > after_seq && e.seq <= upto_seq)
    {
        let max_chars = if e.role == MessageRole::Tool {
            INSPECT_MAX_TOOL_CHARS
        } else {
            INSPECT_MAX_TEXT_CHARS
        };
        let (content, truncated) = truncate_chars(&e.content, max_chars);
        let item_bytes = content.len() + 128;
        if !entries.is_empty()
            && (entries.len() >= INSPECT_MAX_ENTRIES
                || cumulative_bytes.saturating_add(item_bytes) > INSPECT_MAX_TOTAL_BYTES)
        {
            has_more = true;
            break;
        }
        cumulative_bytes = cumulative_bytes.saturating_add(item_bytes);
        last_included_seq = Some(e.seq);
        entries.push(json!({
            "seq": e.seq,
            "role": e.role.as_str(),
            "tool_name": e.tool_name,
            "tool_path": e.tool_path,
            "content": content,
            "total_bytes": e.content.len(),
            "truncated": truncated,
            "tool_calls": e.tool_calls,
            "created_at": e.created_at,
        }));
    }

    let hot_memories = match runtime.agents().get(&ctx.target_agent_id) {
        Ok(target_agent) => runtime
            .memory()
            .render_agent_hot_context(&target_agent)
            .unwrap_or_default(),
        Err(_) => String::new(),
    };

    let policy = runtime.compact_policy();
    let prev_summary_chars = session
        .summary
        .as_deref()
        .map(|s| s.chars().count())
        .unwrap_or(0);

    ToolExecutionOutput::ok_json(json!({
        "ok": true,
        "task_id": ctx.task_id,
        "target_agent_id": ctx.target_agent_id,
        "target_session_id": ctx.target_session_id,
        "watermark_seq": ctx.watermark_seq,
        "previous_summary": session.summary,
        "summary_budget": {
            "recommended_max_chars": policy.recommended_summary_max_chars(),
            "hard_max_chars": policy.hard_summary_max_chars(),
            "previous_summary_chars": prev_summary_chars,
        },
        "slice_count": entries.len(),
        "has_more": has_more,
        "next_after_seq": if has_more { last_included_seq } else { None },
        "entries": entries,
        "hot_memories": hot_memories,
    }))
}

pub async fn execute_compact_apply(
    runtime: &Runtime,
    ctx: &CompactTaskContext,
    args: &Value,
) -> ToolExecutionOutput {
    let compact_started_ms = TraceCollector::now_ms();
    let compact_started = std::time::Instant::now();
    let Some(summary) = args
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return ToolExecutionOutput::err("missing required non-empty parameter: summary");
    };

    let policy = runtime.compact_policy();
    let summary_chars = summary.chars().count();
    let hard_max = policy.hard_summary_max_chars();
    if summary_chars > hard_max {
        return ToolExecutionOutput::err(format!(
            "summary too long ({summary_chars} chars > hard limit {hard_max} chars; recommended <= {} chars). Condense further and offload durable details into memory_ops.",
            policy.recommended_summary_max_chars()
        ));
    }

    let raw_evict = parse_seq_array(args.get("evict_seqs"));
    let raw_fold = parse_seq_array(args.get("fold_seqs"));

    // Enforce watermark boundary strictly and keep evict/fold disjoint (evict takes precedence).
    let mut evict_set = HashSet::new();
    let mut evict_seqs = Vec::new();
    for seq in raw_evict {
        if seq <= ctx.watermark_seq && evict_set.insert(seq) {
            evict_seqs.push(seq);
        }
    }
    let mut fold_set = HashSet::new();
    let mut fold_seqs = Vec::new();
    for seq in raw_fold {
        if seq <= ctx.watermark_seq && !evict_set.contains(&seq) && fold_set.insert(seq) {
            fold_seqs.push(seq);
        }
    }

    if evict_seqs.is_empty() && fold_seqs.is_empty() {
        return ToolExecutionOutput::err(
            "evict_seqs and fold_seqs cannot both be empty (must include valid seqs <= watermark_seq)",
        );
    }

    let previous_session = runtime
        .sessions()
        .get(&ctx.target_agent_id, &ctx.target_session_id)
        .await
        .ok();
    let previous_summary = previous_session.as_ref().and_then(|s| s.summary.clone());
    let final_summary = ensure_structured_task_ledger(
        summary,
        previous_session.as_ref(),
        ctx.watermark_seq,
        hard_max,
    );

    let patched = match runtime
        .sessions()
        .apply_compact_patch(
            &ctx.target_agent_id,
            &ctx.target_session_id,
            ctx.watermark_seq,
            &evict_seqs,
            &fold_seqs,
            Some(final_summary.clone()),
        )
        .await
    {
        Ok(s) => s,
        Err(e) => return ToolExecutionOutput::err(format!("apply_compact_patch failed: {e}")),
    };

    // Execute optional memory_ops directly on local Core MemoryStore (single source of truth).
    let mut memory_ops_applied = 0usize;
    let mut memory_warnings = Vec::new();
    if let Some(ops) = args.get("memory_ops").and_then(Value::as_array) {
        for op in ops {
            match apply_single_memory_op(runtime, ctx, op).await {
                Ok(()) => memory_ops_applied += 1,
                Err(msg) => memory_warnings.push(msg),
            }
        }
    }

    let after_tokens = patched.estimated_tokens();
    let after_entries = patched.entries.len();
    let note = args
        .get("note")
        .and_then(Value::as_str)
        .unwrap_or("compaction completed");

    let result_payload = json!({
        "ok": true,
        "task_id": ctx.task_id,
        "target_agent_id": ctx.target_agent_id,
        "target_session_id": ctx.target_session_id,
        "watermark_seq": ctx.watermark_seq,
        "evicted_seqs": evict_seqs,
        "folded_seqs": fold_seqs,
        "evicted_count": evict_seqs.len(),
        "folded_count": fold_seqs.len(),
        "before_tokens": ctx.before_tokens,
        "after_tokens": after_tokens,
        "before_entries": ctx.before_entries,
        "after_entries": after_entries,
        "summary_chars": summary_chars,
        "memory_ops_applied": memory_ops_applied,
        "memory_warnings": memory_warnings,
        "note": note,
    });

    let mut audit_payload = result_payload.clone();
    if let Some(prev) = previous_summary {
        audit_payload["previous_summary"] = json!(prev);
    }
    let _ = runtime.archive().record_event(
        &ctx.target_agent_id,
        &ctx.target_session_id,
        "session_compact_applied",
        &audit_payload,
    );
    let compact_tracer = TraceCollector::new(
        runtime.archive().clone(),
        runtime.events_bus(),
        ctx.target_agent_id.clone(),
        ctx.target_session_id.clone(),
        format!("compact-{}", ctx.task_id),
    );
    compact_tracer.record_span(
        None,
        None,
        None,
        0,
        TraceSpanKind::Compact,
        "session_compact_apply",
        TraceSpanStatus::Ok,
        compact_started_ms,
        TraceCollector::elapsed_ms(compact_started),
        "",
        json!({
            "task_id": ctx.task_id,
            "watermark_seq": ctx.watermark_seq,
            "before_tokens": ctx.before_tokens,
        }),
        json!({
            "after_tokens": after_tokens,
            "evicted_count": evict_seqs.len(),
            "folded_count": fold_seqs.len(),
        }),
        json!({
            "before_tokens": ctx.before_tokens,
            "after_tokens": after_tokens,
            "evicted_count": evict_seqs.len(),
            "folded_count": fold_seqs.len(),
            "memory_ops_applied": memory_ops_applied,
        }),
    );

    ToolExecutionOutput {
        ok: true,
        content: result_payload.to_string(),
        images: Vec::new(),
        tool_path: None,
        tool_paths: Vec::new(),
        fork_done_summary: None,
        compact_applied: Some(result_payload),
        error_code: None,
        spilled_path: None,
    }
}

async fn apply_single_memory_op(
    runtime: &Runtime,
    ctx: &CompactTaskContext,
    op: &Value,
) -> Result<(), String> {
    let target_agent = runtime
        .agents()
        .get(&ctx.target_agent_id)
        .map_err(|e| e.to_string())?;
    let action = op
        .get("op")
        .and_then(Value::as_str)
        .unwrap_or("write")
        .trim()
        .to_ascii_lowercase();
    if action == "forget" {
        let mem_id = op
            .get("memory_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "memory_op forget missing memory_id".to_owned())?;
        let allowed = super::tools::allowed_memory_scopes(&target_agent, None)?;
        runtime
            .memory()
            .forget_memory(mem_id, allowed.as_deref())
            .map_err(|e| e.to_string())?;
        return Ok(());
    }

    let scope_raw = op
        .get("scope")
        .and_then(Value::as_str)
        .ok_or_else(|| "memory_op missing scope".to_owned())?;
    let content = op
        .get("content")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "memory_op missing content".to_owned())?;
    let scope = MemoryScope::parse(scope_raw).map_err(|e| e.to_string())?;
    if !super::tools::is_scope_allowed_for_agent(&target_agent, &scope) {
        return Err(format!(
            "permission denied: agent '{}' cannot modify memory scope '{}'",
            target_agent.id,
            scope.as_key()
        ));
    }

    match action.as_str() {
        "replace_hot" => {
            runtime
                .memory()
                .replace_hot_markdown(&scope, content)
                .map_err(|e| e.to_string())?;
            Ok(())
        }
        "write" => {
            let raw_kind = op.get("kind").and_then(Value::as_str).unwrap_or("fact");
            let raw_tier = op.get("tier").and_then(Value::as_str).unwrap_or("hot");
            let kind = MemoryKind::parse(raw_kind);
            let tier = MemoryTier::parse(raw_tier);
            let opts = MemoryWriteOptions {
                pinned: op.get("pinned").and_then(Value::as_bool),
                supersede_id: op
                    .get("supersede_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned),
                origin: Some("compact".to_owned()),
                ..Default::default()
            };
            let (rec, op_tag, _) = runtime
                .memory()
                .write_memory_with_options(&scope, kind, content, tier, opts)
                .map_err(|e| e.to_string())?;
            if op_tag != "NOOP" {
                runtime.spawn_embed_memory_record(rec.id, rec.content);
            }
            Ok(())
        }
        other => Err(format!("unsupported memory_op: {other}")),
    }
}

fn parse_seq_array(val: Option<&Value>) -> Vec<i64> {
    val.and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default()
}

fn truncate_chars(raw: &str, max_chars: usize) -> (String, bool) {
    let mut iter = raw.char_indices();
    if let Some((byte_idx, _)) = iter.nth(max_chars) {
        let mut out = raw[..byte_idx].to_owned();
        out.push_str("\n...[truncated for compact inspect; full text preserved in chat_history]");
        (out, true)
    } else {
        (raw.to_owned(), false)
    }
}

/// Render the built-in kernel `session-compact` instructions for compact sessions.
pub fn render_compact_prompt() -> &'static str {
    EMBEDDED_SESSION_COMPACT_PROMPT
}

/// Guarantee compacted rolling summaries preserve structured working memory (objective, modified
/// file paths, and failed attempts not to repeat) without exceeding `hard_max` chars.
pub fn ensure_structured_task_ledger(
    raw_summary: &str,
    session: Option<&HotSession>,
    watermark_seq: i64,
    hard_max: usize,
) -> String {
    let trimmed = raw_summary.trim();
    let lower = trimmed.to_ascii_lowercase();
    let has_modified = lower.contains("## modified files");
    let has_failed = lower.contains("## failed attempts");
    if has_modified && has_failed {
        return trimmed.chars().take(hard_max).collect();
    }

    let Some(sess) = session else {
        return trimmed.chars().take(hard_max).collect();
    };

    let mut objective: Option<String> = sess
        .goal
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(160).collect());
    let mut modified_files: Vec<String> = Vec::new();
    let mut failed_attempts: Vec<String> = Vec::new();

    for entry in sess.entries.iter().filter(|e| e.seq <= watermark_seq) {
        if entry.role == MessageRole::User && objective.is_none() {
            let line = entry
                .content
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("");
            if !line.is_empty() {
                objective = Some(line.chars().take(160).collect());
            }
        }
        if entry.role == MessageRole::Tool {
            let tname = entry.tool_name.as_deref().unwrap_or("");
            if matches!(tname, "write" | "edit" | "apply_patch") {
                if let Some(p) = entry.tool_path.as_deref().filter(|s| !s.trim().is_empty()) {
                    if !modified_files.iter().any(|x| x == p) {
                        modified_files.push(p.to_owned());
                    }
                }
                for p in &entry.tool_paths {
                    if !p.trim().is_empty() && !modified_files.iter().any(|x| x == p) {
                        modified_files.push(p.to_owned());
                    }
                }
            }
            if let Ok(val) = serde_json::from_str::<Value>(&entry.content) {
                if val.get("ok").and_then(Value::as_bool) == Some(false) {
                    let code = val
                        .get("error_code")
                        .and_then(Value::as_str)
                        .unwrap_or("tool_error");
                    let err = val
                        .get("error")
                        .or_else(|| val.get("stderr"))
                        .and_then(Value::as_str)
                        .unwrap_or(&entry.content);
                    let snippet: String = err
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(120)
                        .collect();
                    let line = format!("- `{tname}` ({code}): {snippet}");
                    if !failed_attempts.iter().any(|x| x == &line) {
                        failed_attempts.push(line);
                    }
                }
            }
        }
    }

    if modified_files.is_empty() && failed_attempts.is_empty() {
        return trimmed.chars().take(hard_max).collect();
    }

    let mut ledger = Vec::new();
    ledger.push("### Auto-Preserved Task Ledger".to_owned());
    if !lower.contains("## objective") {
        if let Some(obj) = objective {
            ledger.push(format!("## Objective\n{obj}"));
        }
    }
    if !has_modified && !modified_files.is_empty() {
        ledger.push(format!(
            "## Modified Files\n{}",
            modified_files
                .iter()
                .take(12)
                .map(|p| format!("- `{p}`"))
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    if !has_failed && !failed_attempts.is_empty() {
        ledger.push(format!(
            "## Failed Attempts (Do Not Repeat)\n{}",
            failed_attempts
                .into_iter()
                .take(8)
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }

    let suffix = ledger.join("\n");
    let combined = format!("{trimmed}\n\n{suffix}");
    if combined.chars().count() <= hard_max {
        combined
    } else {
        // Prefer preserving suffix (exact modified files & failed attempts) when compacting near cap.
        let suffix_chars = suffix.chars().count();
        let head_budget = hard_max.saturating_sub(suffix_chars + 16);
        let head: String = trimmed.chars().take(head_budget).collect();
        format!("{head}\n...\n{suffix}")
            .chars()
            .take(hard_max)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use async_trait::async_trait;
    use rusqlite::Connection;
    use tempfile::tempdir;
    use tokio::sync::watch;

    use crate::{
        capability::CapabilityRegistry,
        domain::{
            AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionEntry, SessionStore,
            HUB_AGENT_ID, MAIN_SESSION_ID,
        },
        llm::{AcpRuntime, CompletionRequest, CompletionResponse, EventSink, LlmClient, LlmError},
        memory::MemoryStore,
    };

    use super::*;

    struct NoopLlm;

    #[async_trait]
    impl LlmClient for NoopLlm {
        async fn complete(
            &self,
            req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            Ok(CompletionResponse {
                id: "noop".into(),
                model: req.model,
                provider_id: "mock".into(),
                content: "ok".into(),
                ..Default::default()
            })
        }
    }

    #[tokio::test]
    async fn inspect_truncates_large_tool_outputs_and_apply_enforces_summary_limit_with_snapshot() {
        let dir = tempdir().unwrap();
        let paths = DataPaths::from_data_dir(dir.path().join(".data"));
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps = CapabilityRegistry::new(dir.path().join("caps"));

        let runtime = Runtime::with_custom_client(
            Arc::new(NoopLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions.clone(),
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            dir.path(),
        );

        sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
        // Seed an initial summary + one giant 20 KiB tool entry.
        sessions
            .append_entries(
                HUB_AGENT_ID,
                MAIN_SESSION_ID,
                vec![
                    SessionEntry {
                        seq: 1,
                        role: MessageRole::User,
                        content: "run log dump".into(),
                        thinking: None,
                        images: vec![],
                        tool_calls: vec![],
                        tool_call_id: None,
                        tool_name: None,
                        tool_path: None,
                        tool_paths: vec![],
                        responses_output: vec![],
                        created_at: Utc::now(),
                    },
                    SessionEntry {
                        seq: 2,
                        role: MessageRole::Tool,
                        content: "L".repeat(20_000),
                        thinking: None,
                        images: vec![],
                        tool_calls: vec![],
                        tool_call_id: Some("c1".into()),
                        tool_name: Some("bash".into()),
                        tool_path: None,
                        tool_paths: vec![],
                        responses_output: vec![],
                        created_at: Utc::now(),
                    },
                ],
            )
            .await
            .unwrap();
        sessions
            .apply_compact_patch(
                HUB_AGENT_ID,
                MAIN_SESSION_ID,
                0,
                &[],
                &[],
                Some("OLD_SUMMARY_V1".into()),
            )
            .await
            .unwrap();

        let ctx = CompactTaskContext {
            task_id: "task_test".into(),
            target_agent_id: HUB_AGENT_ID.into(),
            target_session_id: MAIN_SESSION_ID.into(),
            watermark_seq: 2,
            before_tokens: 7000,
            before_entries: 2,
        };

        // 1. Inspect truncates the 20 KiB tool entry and includes summary_budget.
        let inspected = execute_compact_inspect(&runtime, &ctx, &json!({})).await;
        assert!(inspected.ok);
        let iv: Value = serde_json::from_str(&inspected.content).unwrap();
        assert_eq!(iv["entries"][1]["truncated"], true);
        assert_eq!(iv["entries"][1]["total_bytes"], 20_000);
        assert!(iv["entries"][1]["content"].as_str().unwrap().len() < 2000);
        let hard_max = iv["summary_budget"]["hard_max_chars"].as_u64().unwrap() as usize;
        assert!(hard_max >= 3000);

        // 2. Oversized summary is rejected cleanly so the model can condense and retry.
        let too_big = "字".repeat(hard_max + 50);
        let rejected = execute_compact_apply(
            &runtime,
            &ctx,
            &json!({
                "evict_seqs": [2],
                "fold_seqs": [1],
                "summary": too_big,
            }),
        )
        .await;
        assert!(!rejected.ok);
        assert!(rejected.content.contains("summary too long"));

        // 3. Valid compact summary succeeds AND archives `previous_summary` into `run_events`.
        let applied = execute_compact_apply(
            &runtime,
            &ctx,
            &json!({
                "evict_seqs": [2],
                "fold_seqs": [1],
                "summary": "NEW_SUMMARY_V2",
            }),
        )
        .await;
        assert!(applied.ok);

        let conn = Connection::open(paths.db_path()).unwrap();
        let payload_json: String = conn
            .query_row(
                "SELECT payload_json FROM run_events WHERE kind = 'session_compact_applied' ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let audit: Value = serde_json::from_str(&payload_json).unwrap();
        assert_eq!(audit["previous_summary"], "OLD_SUMMARY_V1");
    }

    #[test]
    fn structured_task_ledger_preserves_modified_files_and_failed_attempts() {
        let mut sess = HotSession::new_main("coder");
        sess.goal = Some("Fix UTF-8 boundary panic in parser.rs".into());
        sess.entries = vec![
            SessionEntry {
                seq: 1,
                role: MessageRole::User,
                content: "Fix parser panic".into(),
                thinking: None,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                tool_paths: Vec::new(),
                responses_output: Vec::new(),
                created_at: Utc::now(),
            },
            SessionEntry {
                seq: 2,
                role: MessageRole::Tool,
                content: "{\"ok\":true,\"path\":\"/ws/src/parser.rs\"}".into(),
                thinking: None,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: Some("c1".into()),
                tool_name: Some("edit".into()),
                tool_path: Some("/ws/src/parser.rs".into()),
                tool_paths: Vec::new(),
                responses_output: Vec::new(),
                created_at: Utc::now(),
            },
            SessionEntry {
                seq: 3,
                role: MessageRole::Tool,
                content: "{\"ok\":false,\"error_code\":\"edit_not_found\",\"error\":\"old_text not found in src/cache.rs\"}".into(),
                thinking: None,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: Some("c2".into()),
                tool_name: Some("edit".into()),
                tool_path: None,
                tool_paths: Vec::new(),
                responses_output: Vec::new(),
                created_at: Utc::now(),
            },
        ];

        let ensured = ensure_structured_task_ledger("Worked on parser.", Some(&sess), 3, 2500);
        assert!(ensured.contains("## Modified Files"));
        assert!(ensured.contains("/ws/src/parser.rs"));
        assert!(ensured.contains("## Failed Attempts (Do Not Repeat)"));
        assert!(ensured.contains("edit_not_found"));
    }

    #[test]
    fn large_model_soft_threshold_caps_at_interactive_ceiling_and_brain_ops_auto_compacts() {
        let policy = CompactPolicy::default();
        // Large windows (128K / 256K / 1M) cap default soft watermark at 48K instead of 83K–681K.
        assert_eq!(
            policy.soft_threshold_for(1_048_576),
            DEFAULT_MAX_AUTO_SOFT_THRESHOLD_TOKENS
        );
        assert_eq!(
            policy.soft_threshold_for(256_000),
            DEFAULT_MAX_AUTO_SOFT_THRESHOLD_TOKENS
        );
        // Synthetic small windows stay strictly ratio-scaled.
        assert_eq!(policy.soft_threshold_for(4_000), 2_600);

        // Specialist Single True Brain (`brain-ops`, SessionKind::Background) MUST be eligible
        // for automatic compaction whenever above soft watermark or after emergency trimming.
        let mut brain = HotSession::new_hub_mind("proj-demo", crate::domain::BRAIN_OPS_SESSION_ID);
        for seq in 1..=10 {
            brain.entries.push(SessionEntry {
                seq,
                role: if seq % 2 == 1 {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                },
                content: "x".repeat(400),
                thinking: None,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                tool_paths: Vec::new(),
                responses_output: Vec::new(),
                created_at: Utc::now(),
            });
        }
        let budget = ContextBudget {
            context_tokens: 128_000,
            soft_threshold_tokens: DEFAULT_MAX_AUTO_SOFT_THRESHOLD_TOKENS,
            total_tokens: 40_000,
            soft_exceeded: false,
            emergency_trimmed: true,
            ..Default::default()
        };
        let health = build_session_health_with_budget_for_engine(
            &brain,
            &SessionEngine::Api,
            policy,
            false,
            budget,
        );
        assert!(
            health.needs_compact,
            "brain-ops with emergency_trimmed=true must trigger auto-compaction"
        );
        assert!(health.candidate_watermark_seq.is_some());
    }
}
