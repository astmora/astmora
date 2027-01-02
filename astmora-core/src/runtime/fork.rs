use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::{
    domain::{
        is_hub_mind_session_id, is_triad_session_id, validate_id, AgentConfig, BranchFactInput,
        BranchMergeMode, BranchMergeStatus, DomainError, HistoryRow, HotSession, HubBrainRole,
        HubForkRole, NewBranchMerge, NewHistoryEntry, NewKernelMetric, SessionEngine,
        SessionEntry, SessionKind, SessionStatus, HUB_AGENT_ID, MAIN_SESSION_ID,
        RETIRED_HUB_MIND_SESSION_IDS,
    },
    llm::{
        AcpEvent, AcpMcpServer, AcpPromptBlock, AcpTurnRequest, ImageAttachment, MessageRole,
        TokenUsage,
    },
    memory::{MemoryKind, MemoryScope, MemoryTier, MemoryWriteOptions},
};

use super::{
    context::ContextManager,
    engine::{classify_turn_error_outcome, Runtime, TurnOutcome},
    events::RuntimeEvent,
    tools::{resolve_path, ToolExecutionOutput},
};

#[derive(Clone, Debug)]
struct AcpRecordedToolCall {
    call_id: String,
    name: String,
    detail: String,
    arguments: Value,
    output: String,
    ok: bool,
    finished: bool,
    started_at: DateTime<Utc>,
    finished_at: DateTime<Utc>,
}

#[derive(Clone, Default)]
struct AcpTurnStats {
    tool_calls: usize,
    tool_errors: usize,
    edit_mismatches: usize,
    recorded_tools: Vec<AcpRecordedToolCall>,
}

const MAX_PERSISTED_ACP_TOOL_OUTPUT_CHARS: usize = 16_000;

const MAX_RETAINED_FINISHED_FORKS: usize = 128;
const DEFAULT_FORK_REUSE_MAX_ENTRIES: usize = 240;
const DEFAULT_FORK_REUSE_TTL_HOURS: i64 = 24;
const COLD_ARCHIVE_HYDRATE_TAIL_ROWS: usize = 8;
const COLD_ARCHIVE_SUMMARY_MAX_CHARS: usize = 2400;
const INHERITED_PARENT_MAX_ENTRIES: usize = 12;
const INHERITED_PARENT_MAX_TOKENS: usize = 4000;

fn fork_reuse_max_entries() -> usize {
    std::env::var("ASTMORA_FORK_REUSE_MAX_ENTRIES")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .map(|n| n.clamp(6, 500))
        .unwrap_or(DEFAULT_FORK_REUSE_MAX_ENTRIES)
}

fn fork_reuse_ttl_hours() -> i64 {
    std::env::var("ASTMORA_FORK_REUSE_TTL_HOURS")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .map(|n| n.clamp(1, 168))
        .unwrap_or(DEFAULT_FORK_REUSE_TTL_HOURS)
}

fn is_reusable_fork_sid(sid: &str) -> bool {
    let trimmed = sid.trim();
    if trimmed.is_empty()
        || trimmed == MAIN_SESSION_ID
        || is_triad_session_id(trimmed)
        || is_hub_mind_session_id(trimmed)
        || RETIRED_HUB_MIND_SESSION_IDS.contains(&trimmed)
        || trimmed.starts_with("bg-")
        || trimmed.starts_with("compact-")
        || validate_id(trimmed).is_err()
    {
        return false;
    }
    trimmed.starts_with("fork-") || trimmed.starts_with("chat-")
}

#[derive(Clone, Debug)]
pub(super) enum ReuseResolution {
    Fresh,
    #[allow(dead_code)]
    WarmReopened {
        from_sid: String,
        prior_entries: usize,
    },
    #[allow(dead_code)]
    ColdHydrated {
        from_sid: String,
        restored_entries: usize,
    },
    FreshFallback {
        from_sid: String,
        reason: String,
    },
}

impl ReuseResolution {
    fn is_reused(&self) -> bool {
        matches!(self, Self::WarmReopened { .. } | Self::ColdHydrated { .. })
    }

    fn mode_str(&self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::WarmReopened { .. } => "warm_reopened",
            Self::ColdHydrated { .. } => "cold_hydrated",
            Self::FreshFallback { .. } => "fresh_fallback",
        }
    }

    fn from_sid(&self) -> Option<&str> {
        match self {
            Self::Fresh => None,
            Self::WarmReopened { from_sid, .. }
            | Self::ColdHydrated { from_sid, .. }
            | Self::FreshFallback { from_sid, .. } => Some(from_sid.as_str()),
        }
    }

    fn rejected_reason(&self) -> Option<&str> {
        match self {
            Self::FreshFallback { reason, .. } => Some(reason.as_str()),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForkRunStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
}

/// Live & recent Fork sub-session execution record exposed via `session_status` and HTTP API.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ForkRunRecord {
    pub session_id: String,
    pub agent_id: String,
    pub parent_session_id: String,
    pub engine: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,
    pub goal: String,
    pub background: bool,
    pub callback: bool,
    pub keep_open: bool,
    pub status: ForkRunStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub started_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug)]
pub(super) struct PendingForkCallback {
    pub session_id: String,
    pub engine: String,
    pub capability: Option<String>,
    /// Set when this callback originates from a Hub cross-agent delegation rather than a self-fork.
    pub from_agent_id: Option<String>,
    pub goal: String,
    pub ok: bool,
    pub summary: String,
    pub finished_at: DateTime<Utc>,
}

#[derive(Clone, Debug)]
pub(super) struct ExplicitBranchMerge {
    pub role: HubForkRole,
    pub status: BranchMergeStatus,
    pub merge_mode: Option<BranchMergeMode>,
    pub summary: String,
    pub artifacts: Vec<String>,
    pub facts: Vec<BranchFactInput>,
    pub promote_memory: bool,
}

type ParentKey = (String, String);

#[derive(Default)]
struct ForkRegistryState {
    records: HashMap<String, ForkRunRecord>,
    pending_callbacks: HashMap<ParentKey, Vec<PendingForkCallback>>,
    active_callback_workers: HashSet<ParentKey>,
    explicit_branch_merges: HashMap<String, ExplicitBranchMerge>,
}

/// Thread-safe registry tracking active/recent Fork sub-sessions and coalescing background
/// completion callbacks per `(agent_id, parent_session_id)`.
#[derive(Clone, Default)]
pub(super) struct ForkRegistry {
    inner: Arc<Mutex<ForkRegistryState>>,
}

const DEFAULT_MAX_CONCURRENT_FORKS_SPECIALIST: usize = 4;
const DEFAULT_MAX_CONCURRENT_FORKS_HUB: usize = 8;

fn max_concurrent_forks_for_agent(is_hub: bool) -> usize {
    if let Ok(raw) = std::env::var("ASTMORA_MAX_CONCURRENT_FORKS_PER_AGENT") {
        if let Ok(n) = raw.trim().parse::<usize>() {
            return n.clamp(1, 32);
        }
    }
    if is_hub {
        DEFAULT_MAX_CONCURRENT_FORKS_HUB
    } else {
        DEFAULT_MAX_CONCURRENT_FORKS_SPECIALIST
    }
}

impl ForkRegistry {
    pub fn register_started(&self, record: ForkRunRecord) {
        let mut guard = self.inner.lock().expect("fork registry poisoned");
        guard.records.insert(record.session_id.clone(), record);
    }

    pub fn running_count_for_agent(&self, agent_id: &str) -> usize {
        let guard = self.inner.lock().expect("fork registry poisoned");
        guard
            .records
            .values()
            .filter(|r| r.agent_id == agent_id && r.status == ForkRunStatus::Running)
            .count()
    }

    pub fn record_explicit_merge(&self, session_id: &str, merge: ExplicitBranchMerge) {
        let mut guard = self.inner.lock().expect("fork registry poisoned");
        guard
            .explicit_branch_merges
            .insert(session_id.to_owned(), merge);
    }

    pub fn take_explicit_merge(&self, session_id: &str) -> Option<ExplicitBranchMerge> {
        let mut guard = self.inner.lock().expect("fork registry poisoned");
        guard.explicit_branch_merges.remove(session_id)
    }

    /// Checks whether ANY running fork shares the blackboard scope of `(agent_id, scope_parent)`
    /// (for Hub, `main` and `brain-ops` share `intelligence-hub:main`).
    pub fn has_other_running_scope_forks(
        &self,
        agent_id: &str,
        scope_parent: &str,
        exclude_branch_sid: &str,
    ) -> bool {
        let guard = self.inner.lock().expect("fork registry poisoned");
        guard.records.values().any(|r| {
            let same_scope_parent = if agent_id == HUB_AGENT_ID && scope_parent == MAIN_SESSION_ID {
                r.parent_session_id == MAIN_SESSION_ID
                    || is_hub_mind_session_id(&r.parent_session_id)
            } else {
                r.parent_session_id == scope_parent
            };
            r.agent_id == agent_id
                && same_scope_parent
                && r.session_id != exclude_branch_sid
                && r.status == ForkRunStatus::Running
        })
    }

    pub fn mark_finished(
        &self,
        session_id: &str,
        status: ForkRunStatus,
        summary: Option<String>,
        error: Option<String>,
    ) {
        let mut guard = self.inner.lock().expect("fork registry poisoned");
        if let Some(rec) = guard.records.get_mut(session_id) {
            rec.status = status;
            rec.summary = summary;
            rec.error = error;
            rec.finished_at = Some(Utc::now());
        }
        Self::prune_finished_locked(&mut guard.records);
    }

    pub fn get(&self, session_id: &str) -> Option<ForkRunRecord> {
        let guard = self.inner.lock().expect("fork registry poisoned");
        guard.records.get(session_id).cloned()
    }

    pub fn list(&self, agent_id: Option<&str>) -> Vec<ForkRunRecord> {
        let guard = self.inner.lock().expect("fork registry poisoned");
        let mut out: Vec<ForkRunRecord> = guard
            .records
            .values()
            .filter(|r| agent_id.is_none_or(|aid| r.agent_id == aid))
            .cloned()
            .collect();
        out.sort_by(|a, b| {
            let a_running = a.status == ForkRunStatus::Running;
            let b_running = b.status == ForkRunStatus::Running;
            b_running
                .cmp(&a_running)
                .then_with(|| b.started_at.cmp(&a.started_at))
        });
        out
    }

    pub fn running_count(&self) -> usize {
        let guard = self.inner.lock().expect("fork registry poisoned");
        guard
            .records
            .values()
            .filter(|r| r.status == ForkRunStatus::Running)
            .count()
            + guard.active_callback_workers.len()
    }

    /// Push a completed background fork callback onto the parent's pending queue.
    /// Returns `true` when the caller should spawn a coalesced callback delivery worker.
    pub fn enqueue_callback(
        &self,
        agent_id: &str,
        parent_session_id: &str,
        item: PendingForkCallback,
    ) -> bool {
        let mut guard = self.inner.lock().expect("fork registry poisoned");
        let key = (agent_id.to_owned(), parent_session_id.to_owned());
        guard
            .pending_callbacks
            .entry(key.clone())
            .or_default()
            .push(item);
        guard.active_callback_workers.insert(key)
    }

    /// Drain all currently pending callbacks for `(agent_id, parent_session_id)` without altering
    /// active worker tracking (used when a user turn preemptively folds queued callbacks).
    pub fn drain_pending(
        &self,
        agent_id: &str,
        parent_session_id: &str,
    ) -> Vec<PendingForkCallback> {
        let mut guard = self.inner.lock().expect("fork registry poisoned");
        let key = (agent_id.to_owned(), parent_session_id.to_owned());
        guard.pending_callbacks.remove(&key).unwrap_or_default()
    }

    /// Atomically drain pending callbacks OR release the active worker slot if none remain.
    /// Doing both under the same mutex makes lost callback wakeups impossible.
    pub fn take_callbacks_or_release_worker(
        &self,
        agent_id: &str,
        parent_session_id: &str,
    ) -> Option<Vec<PendingForkCallback>> {
        let mut guard = self.inner.lock().expect("fork registry poisoned");
        let key = (agent_id.to_owned(), parent_session_id.to_owned());
        if let Some(items) = guard.pending_callbacks.remove(&key) {
            if !items.is_empty() {
                return Some(items);
            }
        }
        guard.active_callback_workers.remove(&key);
        None
    }

    fn prune_finished_locked(records: &mut HashMap<String, ForkRunRecord>) {
        let mut finished: Vec<(String, DateTime<Utc>)> = records
            .iter()
            .filter(|(_, r)| r.status != ForkRunStatus::Running)
            .map(|(k, r)| (k.clone(), r.finished_at.unwrap_or(r.started_at)))
            .collect();
        if finished.len() <= MAX_RETAINED_FINISHED_FORKS {
            return;
        }
        finished.sort_by_key(|(_, ts)| *ts);
        let to_drop = finished.len() - MAX_RETAINED_FINISHED_FORKS;
        for (k, _) in finished.into_iter().take(to_drop) {
            records.remove(&k);
        }
    }
}

/// RAII cancel-safety guard ensuring an in-flight sync or background fork NEVER remains
/// permanently stuck in `ForkRunStatus::Running` (leaking its session, worktree, and LSP
/// server) if its future is dropped by a parent `tokio::time::timeout`, client disconnect,
/// or task abort.
struct ForkCleanupGuard {
    runtime: Runtime,
    agent_id: String,
    session_id: String,
    keep_open: bool,
    is_acp: bool,
    fork_turn_id: Option<u64>,
    armed: bool,
}

impl ForkCleanupGuard {
    fn new(
        runtime: Runtime,
        agent_id: impl Into<String>,
        session_id: impl Into<String>,
        keep_open: bool,
        is_acp: bool,
        fork_turn_id: Option<u64>,
    ) -> Self {
        Self {
            runtime,
            agent_id: agent_id.into(),
            session_id: session_id.into(),
            keep_open,
            is_acp,
            fork_turn_id,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ForkCleanupGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        let reason = "fork cancelled or dropped before completion (parent timeout or abort)".to_owned();
        self.runtime.forks.mark_finished(
            &self.session_id,
            ForkRunStatus::Cancelled,
            None,
            Some(reason.clone()),
        );
        if let Some(tid) = self.fork_turn_id {
            self.runtime
                .clear_cancel(&self.agent_id, &self.session_id, tid);
        }
        self.runtime
            .cleanup_closed_session_state(&self.agent_id, &self.session_id);
        let _ = self.runtime.archive.record_event(
            &self.agent_id,
            &self.session_id,
            "session_finished",
            &json!({
                "ok": false,
                "cancelled": true,
                "dropped": true,
                "error": reason,
            }),
        );
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let rt = self.runtime.clone();
            let agent_id = self.agent_id.clone();
            let sid = self.session_id.clone();
            let keep_open = self.keep_open;
            let is_acp = self.is_acp;
            handle.spawn(async move {
                if is_acp {
                    rt.acp.close_window(&agent_id, &sid).await;
                }
                if keep_open {
                    let _ = rt.sessions.mark_closed(&agent_id, &sid).await;
                } else {
                    let _ = rt.sessions.close_and_remove(&agent_id, &sid).await;
                }
                if let Some(wt_root) = rt.worktrees.worktree_root_for_session(&sid) {
                    rt.lsp.shutdown_workspace(&wt_root).await;
                }
                let _ = rt.worktrees.finalize_after_fork(&sid);
            });
        }
    }
}

/// Resolves the target session for async background delegation / collaboration
/// callbacks; Hub callbacks default back to the calling session (or `main`).
pub(super) fn resolve_async_callback_session(
    agent_id: &str,
    caller_session_id: &str,
    requested: Option<&str>,
) -> String {
    let caller = caller_session_id.trim();
    if is_hub_mind_session_id(caller) || crate::domain::is_live_branch_session_id(caller) {
        return crate::domain::BRAIN_OPS_SESSION_ID.to_owned();
    }
    if agent_id != HUB_AGENT_ID {
        return MAIN_SESSION_ID.to_owned();
    }
    if let Some(req) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        if req == MAIN_SESSION_ID || is_hub_mind_session_id(req) {
            return req.to_owned();
        }
    }
    MAIN_SESSION_ID.to_owned()
}

/// Exact-prefix guard for durable fact dedupe / supersede: only an existing memory record whose
/// content carries the exact `[key] ` prefix may be deduped or superseded. A fuzzy top-N recall hit
/// that merely shares semantics (or belongs to a neighbouring key) must never be touched.
fn durable_fact_prefix_hit(key: &str, existing_content: &str) -> bool {
    let expected_prefix = format!("[{key}] ");
    existing_content.trim_start().starts_with(&expected_prefix)
}

/// Determine the callback headline guidance for the session that will consume the message:
/// `main` is the decision hub itself (no `directive_report` tool), while other hub mind
/// sessions (e.g. `brain-ops`) must route structured reports through `directive_report`.
fn is_main_callback_target(target_session_id: &str) -> bool {
    target_session_id.trim() == MAIN_SESSION_ID
}

pub(super) fn format_fork_callback_message_for(
    target_session_id: &str,
    batch: &[PendingForkCallback],
) -> String {
    let all_delegations = !batch.is_empty() && batch.iter().all(|i| i.from_agent_id.is_some());
    let mut sections = Vec::with_capacity(batch.len() + 1);
    if all_delegations {
        if is_main_callback_target(target_session_id) {
            sections.push(format!(
                "[Delegation Completed] 以下 {} 个后台专家委派任务已完成交付，请直接整合结论并推进后续编排，随后向主人简洁汇报交付要点或直接推进下一步动作：",
                batch.len()
            ));
        } else {
            sections.push(format!(
                "[Delegation Completed] 以下 {} 个后台专家委派任务已完成交付，请整合结论并推进后续编排；仅在达成重要里程碑或需主人拍板时通过 `directive_report` 向主脑提交结构化汇报：",
                batch.len()
            ));
        }
    } else {
        sections.push(format!(
            "[Background Fork Completed] 以下 {} 个后台能力子会话已完成执行，请整合结论（如需下一能力串线接力可基于返回的产物路径继续 `session_open`，否则直接向用户简洁汇报）：",
            batch.len()
        ));
    }
    for item in batch {
        let status = if item.ok { "completed" } else { "failed" };
        let cap_part = item
            .capability
            .as_deref()
            .map(|c| format!("capability: {c} · "))
            .unwrap_or_default();
        if let Some(from_agent) = item.from_agent_id.as_deref() {
            sections.push(format!(
                "### `{}` (from `{}` · {}{} · {} · {})\n- 原任务：{}\n- 交付结果：\n{}",
                item.session_id,
                from_agent,
                cap_part,
                item.engine,
                status,
                item.finished_at.format("%H:%M:%S UTC"),
                item.goal,
                item.summary.trim()
            ));
        } else {
            sections.push(format!(
                "### `{}` ({}{} · {} · {})\n- 目标：{}\n- 结果：\n{}",
                item.session_id,
                cap_part,
                item.engine,
                status,
                item.finished_at.format("%H:%M:%S UTC"),
                item.goal,
                item.summary.trim()
            ));
        }
    }
    sections.join("\n\n")
}

impl Runtime {
    pub fn list_forks(&self, agent_id: Option<&str>) -> Vec<ForkRunRecord> {
        self.forks.list(agent_id)
    }

    pub fn get_fork(&self, session_id: &str) -> Option<ForkRunRecord> {
        self.forks.get(session_id)
    }

    /// Host-level helper to spawn a managed background Fork (optionally in an isolated Git
    /// worktree) reusing the exact same `exec_session_open` pipeline as the LLM `session_open` tool.
    pub async fn spawn_managed_fork(
        &self,
        agent_id: &str,
        parent_session_id: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let agent = self
            .agents
            .get(agent_id)
            .map_err(|e| format!("load agent `{agent_id}`: {e}"))?;
        let parent = if parent_session_id.trim().is_empty()
            || parent_session_id == crate::domain::MAIN_SESSION_ID
        {
            self.sessions
                .load_or_create_main(agent_id)
                .await
                .map_err(|e| format!("load parent main session: {e}"))?
        } else {
            match self.sessions.get(agent_id, parent_session_id).await {
                Ok(s) => s,
                Err(_) => self
                    .sessions
                    .load_or_create_main(agent_id)
                    .await
                    .map_err(|e| format!("fallback main session: {e}"))?,
            }
        };
        let base_cwd = agent
            .workspace
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| self.workspace_root.clone());
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);
        let collab_trace = super::engine::CollabTrace::default();
        let out = self
            .exec_session_open(
                &agent,
                &parent,
                args,
                &base_cwd,
                None,
                &mut cancel_rx,
                &collab_trace,
            )
            .await;
        if !out.ok {
            return Err(out.content);
        }
        serde_json::from_str::<Value>(&out.content)
            .map_err(|e| format!("parse fork spawn response: {e}"))
    }

    /// Sanitize `brain-ops` entries for a concurrent `bg-live-*` auto-fork:
    /// drops any incomplete trailing in-flight turn (orphan tool_calls / pending tool outputs /
    /// unanswered user turn currently being served by another window) so the branch ALWAYS ends
    /// cleanly on a finished Assistant reply and never triggers upstream 400 schema errors.
    pub fn sanitize_entries_for_live_branch(entries: &[SessionEntry]) -> Vec<SessionEntry> {
        let mut clean = entries.to_vec();
        while let Some(last) = clean.last() {
            if last.role == MessageRole::Assistant && last.tool_calls.is_empty() {
                break;
            }
            clean.pop();
        }
        // Preserve the full completed prefix up to 160 entries (normal `brain-ops` sessions now
        // auto-compact at 48K tokens) so concurrent `bg-live-*` branches stay byte-for-byte prefix
        // aligned with `brain-ops` for immediate Round-1 KV-cache hits.
        const MAX_INHERITED_LIVE_BRANCH_ENTRIES: usize = 160;
        if clean.len() > MAX_INHERITED_LIVE_BRANCH_ENTRIES {
            let start = clean.len() - MAX_INHERITED_LIVE_BRANCH_ENTRIES;
            let user_start = clean[start..]
                .iter()
                .position(|e| e.role == MessageRole::User && e.tool_call_id.is_none())
                .map(|off| start + off)
                .unwrap_or(start);
            clean = clean.split_off(user_start);
        }
        clean
    }

    /// Creates an isolated ephemeral concurrent live branch (`bg-live-<8hex>`) cloned from ANY
    /// agent's Single True Brain (`brain-ops`) so multiple windows/devices can converse with that
    /// agent in true lock-free parallelism before auto-Squash-Merging back.
    pub async fn create_live_branch_session(
        &self,
        agent_id: &str,
        branch_session_id: &str,
    ) -> Result<HotSession, DomainError> {
        let aid = agent_id.trim();
        let parent = self
            .sessions
            .load_or_create_hub_mind(aid, crate::domain::BRAIN_OPS_SESSION_ID)
            .await?;
        let inherited_entries = Self::sanitize_entries_for_live_branch(&parent.entries);
        let now = Utc::now();
        let max_inherited_seq = inherited_entries.last().map(|e| e.seq).unwrap_or(0);
        let branch = HotSession {
            id: branch_session_id.trim().to_owned(),
            agent_id: aid.to_owned(),
            kind: SessionKind::Background,
            engine: parent.engine,
            model: parent.model,
            target_device: parent.target_device,
            acp_device: parent.acp_device,
            acp_host_device: None,
            acp_session_id: None,
            acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: Some(crate::domain::BRAIN_OPS_SESSION_ID.to_owned()),
            goal: Some("并发多窗口自动分支（完结自动合并回主会话）".to_owned()),
            cwd: parent.cwd,
            capability: Some("live_branch".to_owned()),
            background: false,
            keep_open: false,
            status: SessionStatus::Active,
            summary: parent.summary,
            watermark_seq: parent.watermark_seq,
            activated_tool_groups: parent.activated_tool_groups,
            entries: inherited_entries,
            created_at: now,
            updated_at: now,
        };
        self.sessions.create(&branch).await?;
        self.clone_kv_prefix_state_for_live_branch(
            aid,
            crate::domain::BRAIN_OPS_SESSION_ID,
            &branch.id,
            max_inherited_seq,
        );
        Ok(branch)
    }

    /// Host `ToolProvider` bridge (used by Hub's unified `dispatch_work` tool) that invokes the
    /// exact same `exec_session_open` pipeline (Context Fork + Git worktree + `verified_evidence`
    /// + Independent Diff Critic) with the caller's session and working directory.
    pub async fn run_session_open_from_provider(
        &self,
        ctx: &super::extensions::ToolContext,
        args: &Value,
    ) -> ToolExecutionOutput {
        let parent = match self.sessions.get(&ctx.agent.id, &ctx.session_id).await {
            Ok(s) => s,
            Err(_) => match self.sessions.load_or_create_main(&ctx.agent.id).await {
                Ok(s) => s,
                Err(e) => return ToolExecutionOutput::err(format!("load parent session: {e}")),
            },
        };
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);
        let collab_trace = super::engine::CollabTrace::default();
        self.exec_session_open(
            &ctx.agent,
            &parent,
            args,
            &ctx.base_cwd,
            None,
            &mut cancel_rx,
            &collab_trace,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn exec_session_open(
        &self,
        agent: &AgentConfig,
        parent: &HotSession,
        args: &Value,
        base_cwd: &Path,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
        collab_trace: &super::engine::CollabTrace,
    ) -> ToolExecutionOutput {
        let Some(goal) = args
            .get("goal")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return ToolExecutionOutput::err("missing required parameter: goal");
        };
        let explicit_engine = args
            .get("engine")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let engine = match explicit_engine {
            Some(raw) => match SessionEngine::parse(raw) {
                Ok(eng) => eng,
                Err(err) => return ToolExecutionOutput::err(err.to_string()),
            },
            None => {
                let parent_engine = parent.effective_engine(&agent.engine);
                if let SessionEngine::Acp { ref agent_id } = parent_engine {
                    let requested_model = args
                        .get("model")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let candidate_api_model =
                        self.candidate_api_model_for_session(agent, parent, requested_model);
                    if !self.llm_client.can_resolve_model(&candidate_api_model).await
                        && self.is_acp_engine_available_for_session(agent, parent, agent_id)
                    {
                        parent_engine
                    } else {
                        SessionEngine::Api
                    }
                } else {
                    SessionEngine::Api
                }
            }
        };
        let engine_raw = engine.as_spec();
        if let SessionEngine::Acp { ref agent_id } = engine {
            let is_local_acp = crate::domain::agent::resolve_acp_host_device(
                agent.device_id.as_deref(),
                parent.target_device.as_deref(),
                parent.acp_device.as_deref(),
            )
            .is_none();
            if is_local_acp {
                let acp_info = self.acp.get_agent(agent_id);
                if !acp_info.as_ref().is_some_and(|i| i.available) {
                    return ToolExecutionOutput::err(format!(
                        "ACP engine 'acp:{agent_id}' is not installed or available on this host; keep engine='api' for this Fork."
                    ));
                }
                if parent.kind == SessionKind::Main
                    && matches!(parent.effective_engine(&agent.engine), SessionEngine::Api)
                    && std::env::var("ASTMORA_ALLOW_UNPROMPTED_ACP_FORK")
                        .ok()
                        .as_deref()
                        != Some("1")
                    && !user_explicitly_requested_acp(
                        parent,
                        agent_id,
                        acp_info.as_ref().map(|i| i.id.as_str()),
                    )
                {
                    return ToolExecutionOutput::err(format!(
                        "blocked unrequested engine switch to 'acp:{agent_id}': this session runs on engine 'api' and the user did not request an external ACP CLI agent. Keep engine='api' (omit `engine` or set `engine: \"api\"`) when retrying or opening parallel Fork windows."
                    ));
                }
            }
        }
        let read_only = args
            .get("read_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let acp_mode = args
            .get("acp_mode")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let explicit_cwd_arg = args
            .get("cwd")
            .and_then(Value::as_str)
            .map(|raw| resolve_path(raw, base_cwd));
        let base_fork_cwd = explicit_cwd_arg
            .clone()
            .unwrap_or_else(|| base_cwd.to_path_buf());
        let model_override = args
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let isolate_worktree = args
            .get("worktree")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let explicit_critic = args.get("critic").and_then(Value::as_bool);
        let default_bg = self.runtime_policy().split_front_back_planes
            && parent.kind == SessionKind::Main
            && parent.id == MAIN_SESSION_ID;
        let background = args
            .get("background")
            .and_then(Value::as_bool)
            .unwrap_or(default_bg);
        if background {
            let running_now = self.forks.running_count_for_agent(&agent.id);
            let limit = max_concurrent_forks_for_agent(agent.is_hub);
            if running_now >= limit {
                return ToolExecutionOutput::err(format!(
                    "concurrent fork limit reached: agent `{}` already has {running_now}/{limit} running background forks. Wait for existing forks to finish/merge (or check `session_status`) before spawning more parallel branches.",
                    agent.id
                ));
            }
        }
        let callback = args
            .get("callback")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let raw_capability = args
            .get("capability")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let explicit_role = args
            .get("role")
            .and_then(Value::as_str)
            .and_then(HubForkRole::parse);
        let capability = match (explicit_role, raw_capability.as_deref()) {
            (Some(role), cap) => Some(role.encode_capability(cap)),
            (None, Some(cap)) => Some(cap.to_owned()),
            (None, None) => None,
        };
        let resolved_role = explicit_role
            .or_else(|| HubForkRole::from_capability(capability.as_deref()));
        let keep_open = args
            .get("keep_open")
            .and_then(Value::as_bool)
            .unwrap_or(
                agent.is_hub
                    && resolved_role.is_some()
                    && (background
                        || (!matches!(engine, SessionEngine::Acp { .. })
                            && matches!(resolved_role, Some(HubForkRole::Action)))),
            );
        let inherit_context = args
            .get("inherit_context")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let explicit_merge_mode = args
            .get("merge_mode")
            .and_then(Value::as_str)
            .map(BranchMergeMode::parse);
        let default_merge_mode = explicit_merge_mode.unwrap_or_else(|| {
            if agent.is_hub && background && resolved_role.is_some() {
                BranchMergeMode::Silent
            } else {
                BranchMergeMode::Report
            }
        });
        let timeout_secs = args
            .get("timeout_secs")
            .and_then(Value::as_u64)
            .map(|s| s.clamp(30, 600))
            .or_else(|| {
                if agent.is_hub {
                    Some(
                        resolved_role
                            .unwrap_or(HubForkRole::General)
                            .default_timeout_secs(),
                    )
                } else {
                    None
                }
            });
        let dag_id = args
            .get("dag_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let dag_node_id = args
            .get("dag_node_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let reuse_session_id = args
            .get("reuse_session_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let persisted_acp_mode = if read_only && acp_mode.is_none() {
            Some("read-only".to_owned())
        } else {
            acp_mode.clone()
        };
        let (mut child, reuse_resolution, effective_goal) = match self
            .prepare_fork_session(
                agent,
                parent,
                goal,
                &engine,
                persisted_acp_mode.as_deref(),
                model_override.as_deref(),
                explicit_cwd_arg.as_deref(),
                &base_fork_cwd,
                capability.as_deref(),
                background,
                keep_open,
                inherit_context,
                dag_id.as_deref(),
                reuse_session_id,
            )
            .await
        {
            Ok(prepared) => prepared,
            Err(err) => return ToolExecutionOutput::err(err),
        };
        let sid = child.id.clone();

        let existing_cwd_path = child.cwd.as_deref().map(Path::new).map(Path::to_path_buf);
        let worktree_record = if isolate_worktree {
            if reuse_resolution.is_reused()
                && existing_cwd_path.as_ref().is_some_and(|p| p.exists())
            {
                None
            } else {
                let target_cwd = existing_cwd_path.as_deref().unwrap_or(&base_fork_cwd);
                let base_ref = args
                    .get("base_ref")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                match self
                    .worktrees
                    .create_from_ref(target_cwd, &agent.id, &sid, goal, base_ref)
                {
                    Ok(rec) => Some(rec),
                    Err(err) => return ToolExecutionOutput::err(err),
                }
            }
        } else {
            None
        };
        let cwd = worktree_record
            .as_ref()
            .map(|w| w.path.clone())
            .or(existing_cwd_path)
            .unwrap_or(base_fork_cwd);
        let now = Utc::now();
        let cwd_str = cwd.display().to_string();
        if child.cwd.as_deref() != Some(cwd_str.as_str()) {
            child.cwd = Some(cwd_str);
            if let Err(err) = self.sessions.create(&child).await {
                return ToolExecutionOutput::err(format!("update fork cwd failed: {err}"));
            }
        }

        self.forks.register_started(ForkRunRecord {
            session_id: sid.clone(),
            agent_id: agent.id.clone(),
            parent_session_id: parent.id.clone(),
            engine: engine_raw.to_owned(),
            capability: capability.clone(),
            goal: goal.to_owned(),
            background,
            callback: background && callback,
            keep_open,
            status: ForkRunStatus::Running,
            summary: None,
            error: None,
            started_at: now,
            finished_at: None,
        });

        // Auto-bind/start linked Wave DAG node when spawned by `plan_mode`.
        if let (Some(did), Some(nid)) = (dag_id.as_deref(), dag_node_id.as_deref()) {
            let _ = self.start_dag_node(did, nid, &agent.id, &sid, events.as_ref());
        }

        let _ = self.archive.record_event(
            &agent.id,
            &sid,
            "session_forked",
            &json!({
                "parent": parent.id,
                "engine": engine_raw,
                "capability": capability,
                "goal": goal,
                "background": background,
                "callback": background && callback,
            }),
        );
        self.publish_event(
            &agent.id,
            &events,
            RuntimeEvent::SessionForked {
                parent_session_id: parent.id.clone(),
                session_id: sid.clone(),
                engine: engine_raw.to_owned(),
                goal: goal.to_owned(),
                capability: capability.clone(),
                background,
            },
        );

        if background {
            let runtime = self.clone();
            let agent_owned = agent.clone();
            let parent_sid = parent.id.clone();
            let sid_owned = sid.clone();
            let engine_label = engine_raw.to_owned();
            let capability_owned = capability.clone();
            let goal_owned = effective_goal.clone();
            let dag_id_owned = dag_id.clone();
            let dag_node_id_owned = dag_node_id.clone();
            let (fork_turn_id, fork_cancel_rx) = self.register_cancel(&agent.id, &sid);
            let trace_owned = collab_trace.clone();

            // Spawn detached background worker — intentionally does NOT hold foreground SSE `events`
            // so the parent HTTP chat turn completes immediately while progress streams via `GET /api/events`.
            let bg_guard = self.begin_background_job();
            tokio::spawn(async move {
                let _bg_guard = bg_guard;
                runtime
                    .run_background_fork(
                        agent_owned,
                        parent_sid,
                        child,
                        engine,
                        engine_label,
                        capability_owned,
                        cwd,
                        goal_owned,
                        model_override,
                        read_only,
                        acp_mode,
                        keep_open,
                        callback,
                        fork_turn_id,
                        fork_cancel_rx,
                        trace_owned,
                        dag_id_owned,
                        dag_node_id_owned,
                        resolved_role,
                        default_merge_mode,
                        timeout_secs,
                    )
                    .await;
            });

            return ToolExecutionOutput::ok_json(json!({
                "ok": true,
                "session_id": sid_owned,
                "engine": engine_raw,
                "role": resolved_role.map(HubForkRole::as_str),
                "capability": capability,
                "inherit_context": inherit_context,
                "merge_mode": default_merge_mode.as_str(),
                "timeout_secs": timeout_secs,
                "dag_id": dag_id,
                "dag_node_id": dag_node_id,
                "worktree_id": worktree_record.as_ref().map(|w| &w.id),
                "worktree_branch": worktree_record.as_ref().map(|w| &w.branch),
                "worktree_path": worktree_record.as_ref().map(|w| w.path.display().to_string()),
                "status": "running",
                "background": true,
                "callback": callback,
                "kept_open": keep_open,
                "reused": reuse_resolution.is_reused(),
                "reuse_mode": reuse_resolution.mode_str(),
                "reused_from_session_id": reuse_resolution.from_sid(),
                "reuse_rejected_reason": reuse_resolution.rejected_reason(),
                "next_step": if callback {
                    "Launch any remaining independent parallel forks in this batch, then end your turn cleanly without polling `session_status` or editing overlapping files. Completed forks auto-merge/callback cleanly."
                } else {
                    "Use `session_status` later to inspect this fork's progress."
                },
                "message": if callback {
                    "Context Fork started in background; you can reply to the user now or open parallel forks, and its merged takeaway will return automatically."
                } else {
                    "Context Fork started in background without auto-callback; use `session_status` to check progress."
                },
            }));
        }

        // Synchronous inline fork execution (blocks current main turn until finished).
        let pre_run_max_seq = child.entries.last().map(|e| e.seq).unwrap_or(0);
        // Re-read agent.json so a plugin mounted after the parent session was created
        // authorizes the child; a disk read failure keeps the parent snapshot.
        let agent = self.fresh_agent(agent);
        let is_acp = matches!(engine, SessionEngine::Acp { .. });
        let mut sync_cleanup_guard = ForkCleanupGuard::new(
            self.clone(),
            agent.id.clone(),
            sid.clone(),
            keep_open,
            is_acp,
            None,
        );
        let sync_exec = async {
            match engine {
                SessionEngine::Api => self
                    .run_session_loop(
                        &agent,
                        child,
                        &effective_goal,
                        Vec::new(),
                        model_override.as_deref(),
                        events.clone(),
                        cancel_rx,
                        1,
                        collab_trace.clone(),
                    )
                    .await
                    .map(|o| o.content)
                    .map_err(|e| e.to_string()),
                SessionEngine::Acp { agent_id: acp_id } => {
                    self.run_acp_fork(
                        &agent,
                        &child,
                        &acp_id,
                        capability.as_deref(),
                        &cwd,
                        &effective_goal,
                        model_override.as_deref(),
                        read_only,
                        acp_mode.as_deref(),
                        keep_open,
                        events.clone(),
                        cancel_rx,
                    )
                    .await
                }
            }
        };
        let (mut outcome, timed_out): (Result<String, String>, bool) = if let Some(secs) = timeout_secs
        {
            match tokio::time::timeout(Duration::from_secs(secs), sync_exec).await {
                Ok(res) => (res, false),
                Err(_) => (Err(format!("fork timed out after {secs}s")), true),
            }
        } else {
            (sync_exec.await, false)
        };
        // Timeout teardown: the dropped future never sent a cancel signal and the ACP child
        // process may still be alive. `cancel_rx` here belongs to the PARENT turn, so we must
        // NOT call `stop` (that would kill the parent session); instead force-close the
        // residual ACP child window below even when `keep_open == true`.

        // Capture kernel-verified execution evidence (modified files & bash command tails)
        // directly from the child session BEFORE closing/removing it, so parent Hub main can
        // verify truth in 0 extra tool rounds instead of re-reading every modified file.
        let mut verified_evidence = self
            .sessions
            .get(&agent.id, &sid)
            .await
            .ok()
            .and_then(|finished| collect_fork_verified_evidence(&finished.entries, pre_run_max_seq));

        // Independent Write-Review Critic gate: for isolated coding worktrees or explicit
        // `critic=true` sync API forks, run a 1-shot stateless zero-tool diff review and at most
        // 1 targeted repair cycle before closing the child window.
        let critic_enabled = explicit_critic.unwrap_or(worktree_record.is_some())
            && !is_acp
            && !timed_out
            && outcome.is_ok()
            && std::env::var("ASTMORA_DIFF_CRITIC_ENABLED").ok().as_deref() != Some("0");
        if critic_enabled {
            self.maybe_run_independent_diff_critic(
                &agent,
                &sid,
                goal,
                &cwd,
                model_override.as_deref(),
                pre_run_max_seq,
                &mut verified_evidence,
                &mut outcome,
                events.clone(),
                cancel_rx,
                collab_trace,
            )
            .await;
        }

        if keep_open {
            if is_acp && timed_out {
                // Residual ACP child process guard: even keep-open sessions are torn down on timeout.
                self.acp.close_window(&agent.id, &sid).await;
                let _ = self.sessions.close_and_remove(&agent.id, &sid).await;
                self.cleanup_closed_session_state(&agent.id, &sid);
            } else {
                let _ = self.sessions.mark_closed(&agent.id, &sid).await;
                // Keep frozen KV prefix snapshots (`hot_memory_snapshot`, `board_digest`,
                // `capability_snapshot`, `prefix_anchor`) intact so `reuse_session_id` resumes
                // with a byte-identical Round-1 KV prefix instead of cold-starting!
                self.cleanup_warm_keep_open_session_state(&agent.id, &sid);
            }
        } else {
            if is_acp {
                self.acp.close_window(&agent.id, &sid).await;
            }
            let _ = self.sessions.close_and_remove(&agent.id, &sid).await;
            self.cleanup_closed_session_state(&agent.id, &sid);
        }

        if let Some(wt_root) = self.worktrees.worktree_root_for_session(&sid) {
            self.lsp.shutdown_workspace(&wt_root).await;
        }
        let wt_note = match self.worktrees.finalize_after_fork(&sid) {
            Some(super::worktree::WorktreeFinalizeOutcome::PreservedForReview(wt)) => Some(format!(
                "\n[Worktree `{}` (`{}`) 已保留供审阅：{} 个文件 +{} -{}；可用 `/diff` 切 Worktree 审阅或 `/worktree merge {}` 合并]",
                wt.id,
                wt.branch,
                wt.changed_files.len(),
                wt.additions,
                wt.deletions,
                wt.id
            )),
            _ => None,
        };

        match outcome {
            Ok(mut summary) => {
                if let Some(note) = wt_note {
                    summary.push_str(&note);
                }
                if let (Some(did), Some(nid)) = (dag_id.as_deref(), dag_node_id.as_deref()) {
                    let _ = self.finish_dag_node(
                        did,
                        nid,
                        crate::domain::DagNodeStatus::Completed,
                        Some(&super::board_ops::compact_one_line(&summary, 240)),
                        events.as_ref(),
                    );
                }
                self.forks.mark_finished(
                    &sid,
                    ForkRunStatus::Completed,
                    Some(summary.clone()),
                    None,
                );
                sync_cleanup_guard.disarm();
                let _ = self.archive.record_event(
                    &agent.id,
                    &sid,
                    "session_finished",
                    &json!({ "ok": true, "background": false, "capability": capability, "summary": summary }),
                );
                let _ = self
                    .finalize_fork_merge(
                        &agent,
                        &parent.id,
                        &sid,
                        resolved_role.unwrap_or(HubForkRole::General),
                        true,
                        &summary,
                        default_merge_mode,
                        dag_id.as_deref(),
                        events.as_ref(),
                    )
                    .await;
                self.publish_event(
                    &agent.id,
                    &events,
                    RuntimeEvent::SessionFinished {
                        parent_session_id: parent.id.clone(),
                        session_id: sid.clone(),
                        ok: true,
                        summary: summary.clone(),
                        background: false,
                    },
                );
                let mut out_obj = json!({
                    "ok": true,
                    "session_id": sid,
                    "engine": engine_raw,
                    "role": resolved_role.map(HubForkRole::as_str),
                    "capability": capability,
                    "inherit_context": inherit_context,
                    "merge_mode": default_merge_mode.as_str(),
                    "dag_id": dag_id,
                    "dag_node_id": dag_node_id,
                    "worktree_id": worktree_record.as_ref().map(|w| &w.id),
                    "worktree_branch": worktree_record.as_ref().map(|w| &w.branch),
                    "worktree_path": worktree_record.as_ref().map(|w| w.path.display().to_string()),
                    "background": false,
                    "summary": summary,
                    "kept_open": keep_open,
                    "reused": reuse_resolution.is_reused(),
                    "reuse_mode": reuse_resolution.mode_str(),
                    "reused_from_session_id": reuse_resolution.from_sid(),
                    "reuse_rejected_reason": reuse_resolution.rejected_reason(),
                });
                if let Some(ev) = verified_evidence {
                    out_obj["verified_evidence"] = ev;
                }
                ToolExecutionOutput::ok_json(out_obj)
            }
            Err(err) => {
                let was_cancelled = *cancel_rx.borrow();
                if let (Some(did), Some(nid)) = (dag_id.as_deref(), dag_node_id.as_deref()) {
                    let _ = self.finish_dag_node(
                        did,
                        nid,
                        if was_cancelled {
                            crate::domain::DagNodeStatus::Cancelled
                        } else {
                            crate::domain::DagNodeStatus::Failed
                        },
                        Some(&super::board_ops::compact_one_line(&err, 240)),
                        events.as_ref(),
                    );
                }
                let status = if was_cancelled {
                    ForkRunStatus::Cancelled
                } else {
                    ForkRunStatus::Failed
                };
                self.forks
                    .mark_finished(&sid, status, None, Some(err.clone()));
                sync_cleanup_guard.disarm();
                let _ = self.archive.record_event(
                    &agent.id,
                    &sid,
                    "session_finished",
                    &json!({ "ok": false, "background": false, "error": err }),
                );
                let _ = self
                    .finalize_fork_merge(
                        &agent,
                        &parent.id,
                        &sid,
                        resolved_role.unwrap_or(HubForkRole::General),
                        false,
                        &err,
                        default_merge_mode,
                        dag_id.as_deref(),
                        events.as_ref(),
                    )
                    .await;
                self.publish_event(
                    &agent.id,
                    &events,
                    RuntimeEvent::SessionFinished {
                        parent_session_id: parent.id.clone(),
                        session_id: sid.clone(),
                        ok: false,
                        summary: err.clone(),
                        background: false,
                    },
                );
                ToolExecutionOutput::err(format!("fork session {sid} failed: {err}"))
            }
        }
    }

    pub(super) async fn list_reusable_archived_forks(
        &self,
        agent_id: &str,
        limit: usize,
    ) -> Vec<Value> {
        let cap = limit.clamp(1, 30);
        let max_entries = fork_reuse_max_entries();
        let ttl_hours = fork_reuse_ttl_hours();
        let cutoff = Utc::now() - chrono::Duration::hours(ttl_hours);

        let mut seen = HashSet::new();
        let mut entries: Vec<(DateTime<Utc>, Value)> = Vec::new();

        if let Ok(hot_sessions) = self.sessions.list(agent_id) {
            for s in hot_sessions {
                if s.kind != SessionKind::Fork
                    || s.status != SessionStatus::Closed
                    || !is_reusable_fork_sid(&s.id)
                    || self.is_session_running(agent_id, &s.id)
                    || s.entry_count > max_entries
                    || s.updated_at < cutoff
                {
                    continue;
                }
                seen.insert(s.id.clone());
                let rec = self.get_fork(&s.id);
                let summary_text = rec
                    .as_ref()
                    .and_then(|r| r.summary.as_deref())
                    .map(|t| super::board_ops::compact_one_line(t, 160));
                entries.push((
                    s.updated_at,
                    json!({
                        "session_id": s.id,
                        "goal": s.goal,
                        "summary": summary_text,
                        "capability": s.capability,
                        "reuse_source": "warm_hot",
                        "entry_count": s.entry_count,
                        "updated_at": s.updated_at.to_rfc3339(),
                        "reusable": true,
                    }),
                ));
            }
        }

        if let Ok(archived) = self.archive.list_archived_sessions(200) {
            for row in archived {
                if row.agent_id != agent_id
                    || row.session_kind != "fork"
                    || !is_reusable_fork_sid(&row.session_id)
                    || seen.contains(&row.session_id)
                    || self.is_session_running(agent_id, &row.session_id)
                    || row.message_count > max_entries
                {
                    continue;
                }
                let Ok(last_dt) =
                    DateTime::parse_from_rfc3339(&row.last_at).map(|dt| dt.with_timezone(&Utc))
                else {
                    continue;
                };
                if last_dt < cutoff {
                    continue;
                }
                seen.insert(row.session_id.clone());
                let rec = self.get_fork(&row.session_id);
                let goal = rec.as_ref().map(|r| r.goal.clone()).or_else(|| {
                    self.archive
                        .list_session_history(agent_id, Some(&row.session_id), 20, None)
                        .ok()
                        .and_then(|mut rows| {
                            rows.reverse();
                            rows.into_iter()
                                .find(|h| h.role == "user" && !h.content.trim().is_empty())
                                .map(|h| super::board_ops::compact_one_line(&h.content, 120))
                        })
                });
                let summary_text = rec
                    .as_ref()
                    .and_then(|r| r.summary.as_deref())
                    .map(|t| super::board_ops::compact_one_line(t, 160));
                entries.push((
                    last_dt,
                    json!({
                        "session_id": row.session_id,
                        "goal": goal,
                        "summary": summary_text,
                        "capability": rec.and_then(|r| r.capability),
                        "reuse_source": "cold_archive",
                        "entry_count": row.message_count,
                        "updated_at": last_dt.to_rfc3339(),
                        "reusable": true,
                    }),
                ));
            }
        }

        entries.sort_by(|a, b| b.0.cmp(&a.0));
        entries.into_iter().take(cap).map(|(_, v)| v).collect()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn prepare_fork_session(
        &self,
        agent: &AgentConfig,
        parent: &HotSession,
        goal: &str,
        engine: &SessionEngine,
        acp_mode: Option<&str>,
        model_override: Option<&str>,
        explicit_cwd: Option<&Path>,
        default_cwd: &Path,
        capability: Option<&str>,
        background: bool,
        keep_open: bool,
        inherit_context: bool,
        dag_id: Option<&str>,
        reuse_session_id: Option<&str>,
    ) -> Result<(HotSession, ReuseResolution, String), String> {
        let create_fresh = |resolution: ReuseResolution| async {
            let sid = format!("fork-{}", &Uuid::new_v4().simple().to_string()[..8]);
            let now = Utc::now();
            let (inherited_summary, inherited_entries) = if inherit_context {
                self.build_inherited_context_snapshot(parent, dag_id)
            } else {
                (None, Vec::new())
            };
            let child = HotSession {
                id: sid,
                agent_id: agent.id.clone(),
                kind: SessionKind::Fork,
                engine: engine.clone(),
                model: None,
                target_device: parent.target_device.clone(),
                acp_device: parent.acp_device.clone(),
                acp_host_device: None,
                acp_session_id: None,
                acp_pending_sync_seqs: Vec::new(),
                acp_synced_guide_hash: None,
                acp_mode: acp_mode.map(ToOwned::to_owned),
                acp_model: model_override.map(ToOwned::to_owned),
                acp_usage: None,
                parent_session_id: Some(parent.id.clone()),
                goal: Some(goal.to_owned()),
                cwd: Some(default_cwd.display().to_string()),
                capability: capability.map(ToOwned::to_owned),
                background,
                keep_open,
                status: SessionStatus::Active,
                summary: inherited_summary,
                watermark_seq: 0,
                activated_tool_groups: Vec::new(),
                entries: inherited_entries,
                created_at: now,
                updated_at: now,
            };
            self.sessions
                .create(&child)
                .await
                .map_err(|err| format!("create fork session failed: {err}"))?;
            Ok((child, resolution, goal.to_owned()))
        };

        let Some(reuse_sid) = reuse_session_id.filter(|s| !s.is_empty()) else {
            return create_fresh(ReuseResolution::Fresh).await;
        };

        let fallback = |reason: &str| ReuseResolution::FreshFallback {
            from_sid: reuse_sid.to_owned(),
            reason: reason.to_owned(),
        };

        if !is_reusable_fork_sid(reuse_sid) {
            return create_fresh(fallback(
                "ineligible session_id (only fork-* / chat-* windows can be reused)",
            ))
            .await;
        }
        if self.is_session_running(&agent.id, reuse_sid)
            || self
                .get_fork(reuse_sid)
                .is_some_and(|r| r.status == ForkRunStatus::Running)
        {
            return create_fresh(fallback("target fork session is currently running")).await;
        }

        let max_entries = fork_reuse_max_entries();
        let cutoff = Utc::now() - chrono::Duration::hours(fork_reuse_ttl_hours());

        // Tier 1: Warm hot session file reuse (`SessionStatus::Closed` or idle Fork on disk)
        if let Ok(existing) = self.sessions.get(&agent.id, reuse_sid).await {
            if existing.kind != SessionKind::Fork {
                return create_fresh(fallback("target session is not a Fork sub-session")).await;
            }
            if existing.entries.len() > max_entries {
                return create_fresh(fallback("target warm fork exceeded reuse entry limit")).await;
            }
            if existing.updated_at < cutoff {
                return create_fresh(fallback("target warm fork exceeded reuse TTL")).await;
            }
            let engine_compatible = match (&existing.engine, engine) {
                (SessionEngine::Api, SessionEngine::Api) => true,
                (
                    SessionEngine::Acp { agent_id: old_acp },
                    SessionEngine::Acp { agent_id: new_acp },
                ) => old_acp == new_acp,
                _ => false,
            };
            if !engine_compatible {
                return create_fresh(fallback("target warm fork uses a different engine")).await;
            }

            let prior_entries = existing.entries.len();
            let mut reopened = self
                .sessions
                .reopen_and_update_goal(&agent.id, reuse_sid, Some(goal))
                .await
                .map_err(|err| format!("reopen fork session failed: {err}"))?;
            reopened.background = background;
            reopened.keep_open = keep_open;
            if let Some(cap) = capability {
                reopened.capability = Some(cap.to_owned());
            }
            if let Some(cwd_override) = explicit_cwd {
                reopened.cwd = Some(cwd_override.display().to_string());
            } else if reopened.cwd.is_none() {
                reopened.cwd = Some(default_cwd.display().to_string());
            }
            if let Some(m) = model_override {
                reopened.acp_model = Some(m.to_owned());
            }
            if let Some(mode) = acp_mode {
                reopened.acp_mode = Some(mode.to_owned());
            }
            self.sessions
                .create(&reopened)
                .await
                .map_err(|err| format!("save reopened fork failed: {err}"))?;

            let prompt = format!("[复用已归档子窗口 `{reuse_sid}` · 延续先前上下文]\n\n{goal}");
            return Ok((
                reopened,
                ReuseResolution::WarmReopened {
                    from_sid: reuse_sid.to_owned(),
                    prior_entries,
                },
                prompt,
            ));
        }

        // Tier 2: Cold archive hydration (one-shot `keep_open=false` fork whose hot JSON was cleaned)
        if !matches!(engine, SessionEngine::Api) {
            return create_fresh(fallback(
                "cold archive hydration supports API engine forks only",
            ))
            .await;
        }
        let desc_rows = match self.archive.list_session_history(
            &agent.id,
            Some(reuse_sid),
            max_entries + 1,
            None,
        ) {
            Ok(rows) => rows,
            Err(err) => {
                return create_fresh(fallback(&format!("archive lookup failed: {err}"))).await
            }
        };
        if desc_rows.is_empty() {
            return create_fresh(fallback("no archived history found for target fork")).await;
        }
        if desc_rows.len() > max_entries {
            return create_fresh(fallback("cold archived fork exceeded reuse entry limit")).await;
        }
        if !desc_rows.iter().all(|r| r.session_kind == "fork") {
            return create_fresh(fallback("cold archived history is not a Fork session")).await;
        }
        let latest_ok = desc_rows[0].created_at >= cutoff;
        if !latest_ok {
            return create_fresh(fallback("cold archived fork exceeded reuse TTL")).await;
        }

        let mut rows = desc_rows;
        rows.reverse();
        let (summary_opt, tail_entries) = build_cold_hydrated_context(
            &rows,
            self.get_fork(reuse_sid).and_then(|f| f.summary).as_deref(),
        );
        let restored_entries = tail_entries.len();
        let now = Utc::now();
        let hydrated = HotSession {
            id: reuse_sid.to_owned(),
            agent_id: agent.id.clone(),
            kind: SessionKind::Fork,
            engine: engine.clone(),
            model: None,
            target_device: parent.target_device.clone(),
            acp_device: parent.acp_device.clone(),
            acp_host_device: None,
            acp_session_id: None,
            acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
            acp_mode: acp_mode.map(ToOwned::to_owned),
            acp_model: model_override.map(ToOwned::to_owned),
            acp_usage: None,
            parent_session_id: Some(parent.id.clone()),
            goal: Some(goal.to_owned()),
            cwd: Some(default_cwd.display().to_string()),
            capability: capability
                .map(ToOwned::to_owned)
                .or_else(|| self.get_fork(reuse_sid).and_then(|f| f.capability)),
            background,
            keep_open,
            status: SessionStatus::Active,
            summary: summary_opt,
            watermark_seq: 0,
            activated_tool_groups: Vec::new(),
            entries: tail_entries,
            created_at: now,
            updated_at: now,
        };
        self.sessions
            .create(&hydrated)
            .await
            .map_err(|err| format!("hydrate cold fork session failed: {err}"))?;

        let prompt = format!("[从冷存归档恢复子窗口 `{reuse_sid}` · 延续先前上下文]\n\n{goal}");
        Ok((
            hydrated,
            ReuseResolution::ColdHydrated {
                from_sid: reuse_sid.to_owned(),
                restored_entries,
            },
            prompt,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_background_fork(
        &self,
        agent: AgentConfig,
        parent_session_id: String,
        child: HotSession,
        engine: SessionEngine,
        engine_label: String,
        capability: Option<String>,
        cwd: std::path::PathBuf,
        goal: String,
        model_override: Option<String>,
        read_only: bool,
        acp_mode: Option<String>,
        keep_open: bool,
        callback: bool,
        fork_turn_id: u64,
        mut fork_cancel_rx: watch::Receiver<bool>,
        collab_trace: super::engine::CollabTrace,
        dag_id: Option<String>,
        dag_node_id: Option<String>,
        resolved_role: Option<HubForkRole>,
        default_merge_mode: BranchMergeMode,
        timeout_secs: Option<u64>,
    ) {
        // Re-read agent.json at execution time: the snapshot was taken when the parent
        // session opened, so a plugin appended afterwards would otherwise stay unauthorized
        // for the whole child session. A failed disk read falls back to that snapshot.
        let agent = self.fresh_agent(&agent);
        let sid = child.id.clone();
        let is_acp = matches!(engine, SessionEngine::Acp { .. });
        let mut bg_cleanup_guard = ForkCleanupGuard::new(
            self.clone(),
            agent.id.clone(),
            sid.clone(),
            keep_open,
            is_acp,
            Some(fork_turn_id),
        );
        let bg_exec = async {
            match engine {
                SessionEngine::Api => self
                    .run_session_loop(
                        &agent,
                        child,
                        &goal,
                        Vec::new(),
                        model_override.as_deref(),
                        None,
                        &mut fork_cancel_rx,
                        1,
                        collab_trace,
                    )
                    .await
                    .map(|o| o.content)
                    .map_err(|e| e.to_string()),
                SessionEngine::Acp { agent_id: acp_id } => {
                    self.run_acp_fork(
                        &agent,
                        &child,
                        &acp_id,
                        capability.as_deref(),
                        &cwd,
                        &goal,
                        model_override.as_deref(),
                        read_only,
                        acp_mode.as_deref(),
                        keep_open,
                        None,
                        &mut fork_cancel_rx,
                    )
                    .await
                }
            }
        };
        let (outcome, timed_out): (Result<String, String>, bool) = if let Some(secs) = timeout_secs
        {
            match tokio::time::timeout(Duration::from_secs(secs), bg_exec).await {
                Ok(res) => (res, false),
                Err(_) => (
                    Err(format!("background fork timed out after {secs}s")),
                    true,
                ),
            }
        } else {
            (bg_exec.await, false)
        };
        // Timeout teardown: signal cancellation to the (possibly still-running) fork turn,
        // then force-close any residual ACP child process below even when `keep_open == true`.

        // Snapshot external cancellation BEFORE timeout teardown calls `self.stop(...)`;
        // otherwise timeout-induced stop flips `fork_cancel_rx` to `true`, misclassifying the
        // timeout as `Cancelled` and suppressing the parent failure callback.
        let was_cancelled = !timed_out && *fork_cancel_rx.borrow();
        if timed_out {
            // The dropped future never observed the deadline; ask the engine to stop now.
            self.stop(&agent.id, &sid);
        }
        self.clear_cancel(&agent.id, &sid, fork_turn_id);

        if keep_open {
            if is_acp && timed_out {
                // Residual ACP child process guard: even keep-open sessions are torn down on timeout.
                self.acp.close_window(&agent.id, &sid).await;
                let _ = self.sessions.close_and_remove(&agent.id, &sid).await;
                self.cleanup_closed_session_state(&agent.id, &sid);
            } else {
                let _ = self.sessions.mark_closed(&agent.id, &sid).await;
                // Keep frozen KV prefix snapshots (`hot_memory_snapshot`, `board_digest`,
                // `capability_snapshot`, `prefix_anchor`) intact so `reuse_session_id` resumes
                // with a byte-identical Round-1 KV prefix instead of cold-starting!
                self.cleanup_warm_keep_open_session_state(&agent.id, &sid);
            }
        } else {
            if is_acp {
                self.acp.close_window(&agent.id, &sid).await;
            }
            let _ = self.sessions.close_and_remove(&agent.id, &sid).await;
            self.cleanup_closed_session_state(&agent.id, &sid);
        }

        let mut gate_note: Option<String> = None;
        let outcome = if outcome.is_ok() && !was_cancelled {
            match self
                .run_plan_wave_verify_gate(
                    &sid,
                    dag_id.as_deref(),
                    dag_node_id.as_deref(),
                    &cwd,
                )
                .await
            {
                Ok(note) => {
                    gate_note = note;
                    outcome
                }
                Err(gate_err) => Err(gate_err),
            }
        } else {
            outcome
        };
        let auto_merge_note = if outcome.is_ok() && !was_cancelled {
            self.maybe_auto_merge_plan_worktree(&sid, dag_id.as_deref(), dag_node_id.as_deref())
        } else {
            None
        };
        let mut auto_retried = false;
        let wt_note = if auto_merge_note.is_some() {
            auto_merge_note
        } else if outcome.is_err() && !was_cancelled {
            if let (Some(did), Some(nid)) = (dag_id.as_deref(), dag_node_id.as_deref()) {
                if let Err(ref err_msg) = outcome {
                    auto_retried = self.maybe_auto_retry_failed_wave_node(
                        agent.clone(),
                        parent_session_id.clone(),
                        &sid,
                        did,
                        nid,
                        err_msg,
                    );
                }
            }
            if auto_retried {
                None
            } else {
                if let Some(wt_root) = self.worktrees.worktree_root_for_session(&sid) {
                    self.lsp.shutdown_workspace(&wt_root).await;
                }
                match self.worktrees.finalize_after_fork(&sid) {
                    Some(super::worktree::WorktreeFinalizeOutcome::PreservedForReview(wt)) => Some(format!(
                        "\n[Worktree `{}` (`{}`) 已保留供审阅：{} 个文件 +{} -{}；可用 `/diff` 切 Worktree 审阅或 `/worktree merge {}` 合并]",
                        wt.id,
                        wt.branch,
                        wt.changed_files.len(),
                        wt.additions,
                        wt.deletions,
                        wt.id
                    )),
                    _ => None,
                }
            }
        } else {
            if let Some(wt_root) = self.worktrees.worktree_root_for_session(&sid) {
                self.lsp.shutdown_workspace(&wt_root).await;
            }
            match self.worktrees.finalize_after_fork(&sid) {
                Some(super::worktree::WorktreeFinalizeOutcome::PreservedForReview(wt)) => Some(format!(
                    "\n[Worktree `{}` (`{}`) 已保留供审阅：{} 个文件 +{} -{}；可用 `/diff` 切 Worktree 审阅或 `/worktree merge {}` 合并]",
                    wt.id,
                    wt.branch,
                    wt.changed_files.len(),
                    wt.additions,
                    wt.deletions,
                    wt.id
                )),
                _ => None,
            }
        };
        let finished_at = Utc::now();
        let (ok, summary_text) = match outcome {
            Ok(mut summary) if !was_cancelled => {
                if let Some(note) = gate_note {
                    summary.push_str(&note);
                }
                if let Some(note) = wt_note {
                    summary.push_str(&note);
                }
                if let (Some(did), Some(nid)) = (dag_id.as_deref(), dag_node_id.as_deref()) {
                    if let Ok(Some(mutation)) = self.finish_dag_node(
                        did,
                        nid,
                        crate::domain::DagNodeStatus::Completed,
                        Some(&super::board_ops::compact_one_line(&summary, 240)),
                        None,
                    ) {
                        self.schedule_next_wave_after_dag_finish(
                            agent.clone(),
                            parent_session_id.clone(),
                            did,
                            mutation.dag_auto_archived,
                        );
                    }
                }
                self.forks.mark_finished(
                    &sid,
                    ForkRunStatus::Completed,
                    Some(summary.clone()),
                    None,
                );
                bg_cleanup_guard.disarm();
                let _ = self.archive.record_event(
                    &agent.id,
                    &sid,
                    "session_finished",
                    &json!({ "ok": true, "background": true, "summary": summary }),
                );
                (true, summary)
            }
            Ok(_) => {
                let msg = "background fork cancelled".to_owned();
                if let (Some(did), Some(nid)) = (dag_id.as_deref(), dag_node_id.as_deref()) {
                    let _ = self.finish_dag_node(
                        did,
                        nid,
                        crate::domain::DagNodeStatus::Cancelled,
                        Some(&msg),
                        None,
                    );
                }
                self.forks
                    .mark_finished(&sid, ForkRunStatus::Cancelled, None, Some(msg.clone()));
                bg_cleanup_guard.disarm();
                let _ = self.archive.record_event(
                    &agent.id,
                    &sid,
                    "session_finished",
                    &json!({ "ok": false, "background": true, "cancelled": true }),
                );
                (false, msg)
            }
            Err(err) => {
                if !auto_retried {
                    if let (Some(did), Some(nid)) = (dag_id.as_deref(), dag_node_id.as_deref()) {
                        let _ = self.finish_dag_node(
                            did,
                            nid,
                            if was_cancelled {
                                crate::domain::DagNodeStatus::Cancelled
                            } else {
                                crate::domain::DagNodeStatus::Failed
                            },
                            Some(&super::board_ops::compact_one_line(&err, 240)),
                            None,
                        );
                    }
                }
                let status = if was_cancelled {
                    ForkRunStatus::Cancelled
                } else {
                    ForkRunStatus::Failed
                };
                self.forks
                    .mark_finished(&sid, status, None, Some(err.clone()));
                bg_cleanup_guard.disarm();
                let _ = self.archive.record_event(
                    &agent.id,
                    &sid,
                    "session_finished",
                    &json!({
                        "ok": false,
                        "background": true,
                        "cancelled": was_cancelled,
                        "error": err,
                    }),
                );
                (false, err)
            }
        };

        // read_only degradation handoff: persist a zero-diagnosis replay spec to shared memory
        // so the next writable window can apply the fork's reconnaissance without re-dispatch.
        let mut summary_text = summary_text;
        if read_only {
            let worktree_path = self.worktrees.worktree_root_for_session(&sid);
            let scope = Self::shared_memory_scope(&agent.id, &parent_session_id, None);
            let note = format_read_only_handoff_note(
                &sid,
                &goal,
                worktree_path.as_deref(),
                &cwd,
                &summary_text,
            );
            let handoff_key = format!("read_only_handoff:{sid}");
            match self.shared_memory.upsert_fact(
                &scope,
                &handoff_key,
                &note,
                &sid,
                false,
            ) {
                Ok(_) => {
                    summary_text.push_str(&format!(
                        "\n[read_only 接力单已写入 shared_memory key={handoff_key}；下一读写窗口可直接读取施工]"
                    ));
                }
                Err(err) => {
                    tracing::warn!(%err, agent_id = %agent.id, %parent_session_id, "failed to persist read_only handoff note");
                }
            }
        }
        // Sibling worktree reconciliation: an honest caveat that this session's conclusions do
        // not cover other in-flight/dirty worktrees on the same repo root.
        if read_only || self.worktrees.worktree_root_for_session(&sid).is_some() {
            let drafts = self.worktrees.scan_sibling_worktree_drafts(&sid);
            if !drafts.is_empty() {
                summary_text.push_str(&format!(
                    "\n[对账] 同仓另有 {} 个 worktree 残留/在途：{}（本会话『零命中』结论不覆盖这些树，接手前请核对）",
                    drafts.len(),
                    drafts.join("; ")
                ));
            }
        }

        let effective_merge_mode = self
            .finalize_fork_merge(
                &agent,
                &parent_session_id,
                &sid,
                resolved_role.unwrap_or(HubForkRole::General),
                ok && !was_cancelled,
                &summary_text,
                default_merge_mode,
                dag_id.as_deref(),
                None,
            )
            .await;

        self.publish_event(
            &agent.id,
            &None,
            RuntimeEvent::SessionFinished {
                parent_session_id: parent_session_id.clone(),
                session_id: sid.clone(),
                ok,
                summary: summary_text.clone(),
                background: true,
            },
        );

        // Skip waking parent when the fork was explicitly cancelled, auto-retried, or auto-callback is disabled.
        if !callback || was_cancelled || auto_retried {
            return;
        }

        let item = PendingForkCallback {
            session_id: sid,
            engine: engine_label,
            capability,
            from_agent_id: None,
            goal,
            ok,
            summary: summary_text,
            finished_at,
        };
        if effective_merge_mode == BranchMergeMode::Silent && ok {
            // Serialize with the parent's active turn lock so a fast silent fork never interleaves
            // a `[Background Fork Completed]` user entry into the middle of an in-flight `tool -> assistant` turn.
            let turn_lock = self.session_turn_lock(&agent.id, &parent_session_id);
            {
                let _turn_guard = turn_lock.lock().await;
                if let Err(err) = self
                    .inject_callback_batch_entry(&agent.id, &parent_session_id, &[item], None, true)
                    .await
                {
                    tracing::warn!(%err, agent_id = %agent.id, %parent_session_id, "failed silent branch merge fold");
                }
            }
            self.cleanup_turn_lock_if_idle(&agent.id, &parent_session_id, &turn_lock);
            return;
        }
        self.enqueue_parent_callback(&agent.id, &parent_session_id, item);
    }

    /// Enqueue a background completion callback (fork or delegated specialist deliverable) into the
    /// parent session's coalescing delivery queue, spawning the delivery worker if not already active.
    pub(super) fn enqueue_parent_callback(
        &self,
        agent_id: &str,
        parent_session_id: &str,
        item: PendingForkCallback,
    ) {
        if self
            .forks
            .enqueue_callback(agent_id, parent_session_id, item)
        {
            let runtime = self.clone();
            let agent_id_owned = agent_id.to_owned();
            let parent_sid_owned = parent_session_id.to_owned();
            tokio::spawn(async move {
                runtime
                    .run_fork_callback_loop(agent_id_owned, parent_sid_owned)
                    .await;
            });
        }
    }

    pub(super) fn shared_memory_scope(
        agent_id: &str,
        parent_session_id: &str,
        task_id: Option<&str>,
    ) -> String {
        if let Some(tid) = task_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("global"))
        {
            let own_prefix = format!("{agent_id}:");
            if tid.starts_with(&own_prefix) {
                tid.to_owned()
            } else {
                format!("{agent_id}:{tid}")
            }
        } else {
            format!("{agent_id}:{parent_session_id}")
        }
    }

    pub(super) fn resolve_shared_scope_parent(_agent: &AgentConfig, session: &HotSession) -> String {
        if session.kind == SessionKind::Fork {
            match session.parent_session_id.as_deref() {
                Some(p)
                    if is_hub_mind_session_id(p)
                        || crate::domain::is_live_branch_session_id(p) =>
                {
                    MAIN_SESSION_ID.to_owned()
                }
                Some(p) => p.to_owned(),
                None => MAIN_SESSION_ID.to_owned(),
            }
        } else if is_hub_mind_session_id(&session.id)
            || crate::domain::is_live_branch_session_id(&session.id)
        {
            MAIN_SESSION_ID.to_owned()
        } else {
            session
                .parent_session_id
                .as_deref()
                .unwrap_or(&session.id)
                .to_owned()
        }
    }

    pub(super) fn build_inherited_context_snapshot(
        &self,
        parent: &HotSession,
        task_id: Option<&str>,
    ) -> (Option<String>, Vec<SessionEntry>) {
        // Parent-only operational triggers (scheduled wakes, back-brain digests, background fork
        // callbacks) belong exclusively to the parent turn. If left dangling at the tail of the
        // inherited history (because the parent is mid-turn and its tool-call-only stubs were
        // stripped), the child fork mistakes them for an unanswered user task and re-executes
        // side effects such as `report_feedback` or `schedule`.
        fn is_parent_operational_trigger(content: &str) -> bool {
            let trimmed = content.trim_start();
            [
                "[Scheduled ",
                "[定时任务]",
                "[事件 ·",
                "[Background Fork Completed]",
                "[Delegation Completed]",
                "[System ",
                "[系统",
            ]
            .iter()
            .any(|prefix| trimmed.starts_with(prefix))
        }

        // Check whether the parent's current in-flight turn (entries after the last non-empty
        // Assistant reply) has already executed side-effect tools (anything beyond read-only
        // inspection / fork dispatch). If so, the trailing User turn is already being acted on
        // by the parent and must NOT be re-exposed as an unanswered prompt to the child fork.
        let last_asst_reply_idx = parent
            .entries
            .iter()
            .rposition(|e| e.role == MessageRole::Assistant && !e.content.trim().is_empty());
        let inflight_slice = match last_asst_reply_idx {
            Some(idx) => &parent.entries[idx + 1..],
            None => parent.entries.as_slice(),
        };
        let inflight_has_side_effect_tools = inflight_slice.iter().any(|e| {
            e.role == MessageRole::Assistant
                && e.tool_calls.iter().any(|tc| {
                    !matches!(
                        tc.name.as_str(),
                        "session_open"
                            | "session_status"
                            | "read"
                            | "glob"
                            | "grep"
                            | "symbols"
                            | "memory_recall"
                            | "memory_deep_recall"
                            | "hub_briefing"
                            | "hub_overview"
                            | "shared_memory"
                    )
                })
        });

        // Keep clean conversational turns only: drops raw Tool outputs and tool-call-only
        // Assistant stubs (including parent-only tools or in-flight `session_open`).
        let mut conversational: Vec<SessionEntry> = parent
            .entries
            .iter()
            .filter(|e| {
                (e.role == MessageRole::User
                    && e.tool_call_id.is_none()
                    && !e.content.trim().is_empty())
                    || (e.role == MessageRole::Assistant && !e.content.trim().is_empty())
            })
            .cloned()
            .map(|mut cloned| {
                cloned.tool_calls.clear();
                cloned.responses_output.clear();
                cloned
            })
            .collect();

        // Strip trailing unanswered User messages when they are parent operational triggers or
        // when the parent already ran side-effect tools in the in-flight turn.
        while conversational.last().is_some_and(|e| {
            e.role == MessageRole::User
                && (inflight_has_side_effect_tools || is_parent_operational_trigger(&e.content))
        }) {
            conversational.pop();
        }

        let tail_offset = conversational.len().saturating_sub(INHERITED_PARENT_MAX_ENTRIES);
        let tail = &conversational[tail_offset..];
        let aligned_start = tail
            .iter()
            .position(|e| e.role == MessageRole::User && e.tool_call_id.is_none())
            .unwrap_or(0);

        let mut inherited_entries: Vec<SessionEntry> = tail[aligned_start..].to_vec();

        let estimate_entry_tokens = |e: &SessionEntry| -> usize { e.content.len() / 4 + 8 };

        while inherited_entries
            .iter()
            .map(estimate_entry_tokens)
            .sum::<usize>()
            > INHERITED_PARENT_MAX_TOKENS
            && inherited_entries.len() > 1
        {
            if let Some(next_user) = inherited_entries
                .iter()
                .enumerate()
                .skip(1)
                .find(|(_, e)| e.role == MessageRole::User && e.tool_call_id.is_none())
                .map(|(idx, _)| idx)
            {
                inherited_entries.drain(..next_user);
            } else {
                break;
            }
        }
        while inherited_entries
            .iter()
            .map(estimate_entry_tokens)
            .sum::<usize>()
            > INHERITED_PARENT_MAX_TOKENS
            && !inherited_entries.is_empty()
        {
            inherited_entries.remove(0);
        }

        let mut summary_parts: Vec<String> = Vec::new();
        if let Some(ps) = parent
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            summary_parts.push(truncate_cold_summary(ps, COLD_ARCHIVE_SUMMARY_MAX_CHARS));
        }

        let scope_parent = if is_hub_mind_session_id(&parent.id) {
            MAIN_SESSION_ID
        } else {
            parent.id.as_str()
        };
        let base_scope = Self::shared_memory_scope(&parent.agent_id, scope_parent, None);
        let mut fact_lines: Vec<String> = Vec::new();
        let mut seen_keys: HashSet<String> = HashSet::new();
        if let Some(tid) = task_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("global"))
        {
            let task_scope = Self::shared_memory_scope(&parent.agent_id, scope_parent, Some(tid));
            if let Ok(task_facts) = self.shared_memory.list_facts(&task_scope, 20) {
                for f in task_facts {
                    if seen_keys.insert(f.fact_key.clone()) {
                        let tag = if f.durable { " [durable]" } else { "" };
                        fact_lines.push(format!("- `{}`{}: {}", f.fact_key, tag, f.value));
                    }
                }
            }
        }
        if let Ok(global_facts) = self.shared_memory.list_facts(&base_scope, 15) {
            for f in global_facts {
                if seen_keys.insert(f.fact_key.clone()) {
                    let tag = if f.durable { " [durable]" } else { "" };
                    fact_lines.push(format!("- `{}`{}: {}", f.fact_key, tag, f.value));
                }
            }
        }
        if !fact_lines.is_empty() {
            summary_parts.push(format!(
                "<shared_memory>\n{}\n</shared_memory>",
                fact_lines.join("\n")
            ));
        }

        let inherited_summary = if summary_parts.is_empty() {
            None
        } else {
            Some(truncate_cold_summary(
                &summary_parts.join("\n\n"),
                COLD_ARCHIVE_SUMMARY_MAX_CHARS + 1200,
            ))
        };
        (inherited_summary, inherited_entries)
    }

    pub(super) async fn exec_shared_memory(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        args: &Value,
    ) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("list")
            .trim()
            .to_ascii_lowercase();
        let parent_sid = Self::resolve_shared_scope_parent(agent, session);
        let task_id = args.get("task_id").and_then(Value::as_str);
        let scope = Self::shared_memory_scope(&agent.id, &parent_sid, task_id);

        match action.as_str() {
            "put" => {
                let Some(key) = args
                    .get("key")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("missing required parameter: key");
                };
                let Some(value) = args
                    .get("value")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("missing required parameter: value");
                };
                let durable = args
                    .get("durable")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match self
                    .shared_memory
                    .upsert_fact(&scope, key, value, &session.id, durable)
                {
                    Ok(rec) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "action": "put",
                        "fact": rec,
                    })),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "get" => {
                let Some(key) = args
                    .get("key")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("missing required parameter: key");
                };
                match self.shared_memory.get_fact(&scope, key) {
                    Ok(rec) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "action": "get",
                        "scope": scope,
                        "fact": rec,
                    })),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "list" => {
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|n| n.clamp(1, 100) as usize)
                    .unwrap_or(30);
                match self.shared_memory.list_facts(&scope, limit) {
                    Ok(facts) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "action": "list",
                        "scope": scope,
                        "count": facts.len(),
                        "facts": facts,
                    })),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "delete" => {
                let Some(key) = args
                    .get("key")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("missing required parameter: key");
                };
                match self.shared_memory.delete_fact(&scope, key) {
                    Ok(deleted) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "action": "delete",
                        "scope": scope,
                        "key": key,
                        "deleted": deleted,
                    })),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            other => ToolExecutionOutput::err(format!(
                "invalid shared_memory action '{other}' (expected put|get|list|delete)"
            )),
        }
    }

    pub(super) async fn exec_branch_merge(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        args: &Value,
        _events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> ToolExecutionOutput {
        let Some(summary) = args
            .get("summary")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
        else {
            return ToolExecutionOutput::err("missing required parameter: summary");
        };
        let fork_role = HubForkRole::from_capability(session.capability.as_deref())
            .unwrap_or(HubForkRole::General);
        let status = args
            .get("status")
            .and_then(Value::as_str)
            .map(BranchMergeStatus::parse)
            .unwrap_or(BranchMergeStatus::Done);
        let merge_mode = args
            .get("merge_mode")
            .and_then(Value::as_str)
            .map(BranchMergeMode::parse);
        let artifacts: Vec<String> = args
            .get("artifacts")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let promote_memory = args
            .get("promote_memory")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let parent_sid = Self::resolve_shared_scope_parent(agent, session);
        let mut facts: Vec<BranchFactInput> = Vec::new();
        if let Some(arr) = args.get("facts").and_then(Value::as_array) {
            for item in arr {
                let Some(key) = item
                    .get("key")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let Some(value) = item
                    .get("value")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let durable = item
                    .get("durable")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let fact_task_id = item.get("task_id").and_then(Value::as_str);
                let scope = Self::shared_memory_scope(&agent.id, &parent_sid, fact_task_id);
                let _ = self
                    .shared_memory
                    .upsert_fact(&scope, key, value, &session.id, durable);
                facts.push(BranchFactInput {
                    key: key.to_owned(),
                    value: value.to_owned(),
                    durable,
                });
            }
        }

        self.forks.record_explicit_merge(
            &session.id,
            ExplicitBranchMerge {
                role: fork_role,
                status,
                merge_mode,
                summary: summary.clone(),
                artifacts: artifacts.clone(),
                facts: facts.clone(),
                promote_memory,
            },
        );

        ToolExecutionOutput {
            ok: true,
            content: json!({
                "ok": true,
                "merged": true,
                "role": fork_role.as_str(),
                "status": status.as_str(),
                "facts_merged": facts.len(),
                "artifacts": artifacts,
                "summary": summary,
            })
            .to_string(),
            images: Vec::new(),
            tool_path: None,
            tool_paths: Vec::new(),
            fork_done_summary: Some(summary),
            compact_applied: None,
            error_code: None,
            spilled_path: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn finalize_fork_merge(
        &self,
        agent: &AgentConfig,
        parent_session_id: &str,
        branch_session_id: &str,
        default_role: HubForkRole,
        ok: bool,
        outcome_summary: &str,
        default_merge_mode: BranchMergeMode,
        dag_id: Option<&str>,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> BranchMergeMode {
        let explicit = self.forks.take_explicit_merge(branch_session_id);
        let role = explicit.as_ref().map(|e| e.role).unwrap_or(default_role);
        let status = match explicit.as_ref() {
            Some(_e) if !ok => BranchMergeStatus::Failed,
            Some(e) => e.status,
            None if ok => BranchMergeStatus::Done,
            None => BranchMergeStatus::Failed,
        };
        let summary = explicit
            .as_ref()
            .map(|e| e.summary.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| outcome_summary.trim().to_owned());
        let artifacts = explicit
            .as_ref()
            .map(|e| e.artifacts.clone())
            .unwrap_or_default();
        let facts = explicit
            .as_ref()
            .map(|e| e.facts.clone())
            .unwrap_or_default();
        let promote_memory = explicit.as_ref().is_some_and(|e| e.promote_memory);

        // A child fork may escalate a silent fork to `report`, and failure / waiting_decision
        // always force `report`, but a child must NEVER downgrade a parent-requested `report`
        // fork back to `silent` (which would swallow the completion callback the user is waiting on).
        let effective_merge_mode = if matches!(
            status,
            BranchMergeStatus::Failed | BranchMergeStatus::WaitingDecision
        ) || default_merge_mode == BranchMergeMode::Report
        {
            BranchMergeMode::Report
        } else {
            explicit
                .as_ref()
                .and_then(|e| e.merge_mode)
                .unwrap_or(default_merge_mode)
        };

        let (consolidation_triggered, consolidation_reason) = self
            .evaluate_and_run_memory_consolidation(
                agent,
                parent_session_id,
                branch_session_id,
                role,
                status,
                effective_merge_mode,
                &summary,
                &artifacts,
                &facts,
                promote_memory,
                dag_id,
            )
            .await;

        let _ = self.archive.record_event(
            &agent.id,
            branch_session_id,
            "branch_merged",
            &json!({
                "parent_session_id": parent_session_id,
                "role": role.as_str(),
                "status": status.as_str(),
                "merge_mode": effective_merge_mode.as_str(),
                "facts_count": facts.len(),
                "artifacts_count": artifacts.len(),
                "consolidation_triggered": consolidation_triggered,
                "consolidation_reason": consolidation_reason,
            }),
        );
        self.publish_event(
            &agent.id,
            &events.cloned(),
            RuntimeEvent::BranchMerged {
                parent_session_id: parent_session_id.to_owned(),
                branch_session_id: branch_session_id.to_owned(),
                role: Some(role.as_str().to_owned()),
                status: status.as_str().to_owned(),
                merge_mode: effective_merge_mode.as_str().to_owned(),
                summary,
                artifacts,
                consolidation_triggered,
                consolidation_reason,
            },
        );

        effective_merge_mode
    }

    #[allow(clippy::too_many_arguments)]
    async fn evaluate_and_run_memory_consolidation(
        &self,
        agent: &AgentConfig,
        parent_session_id: &str,
        branch_session_id: &str,
        role: HubForkRole,
        status: BranchMergeStatus,
        merge_mode: BranchMergeMode,
        summary: &str,
        artifacts: &[String],
        facts: &[BranchFactInput],
        promote_memory: bool,
        dag_id: Option<&str>,
    ) -> (bool, Option<String>) {
        // Condition B (0-token durable fact sync + conflict supersede).
        let durable_candidates: Vec<&BranchFactInput> = if promote_memory {
            facts.iter().take(8).collect()
        } else {
            facts.iter().filter(|f| f.durable).take(8).collect()
        };
        if !durable_candidates.is_empty() {
            let mem_scope = MemoryScope::Agent(agent.id.clone());
            let allowed_scopes = [mem_scope.as_key()];
            for fact in durable_candidates {
                let key = fact.key.trim();
                let val = fact.value.trim();
                if key.is_empty() || val.is_empty() {
                    continue;
                }
                // Precision prefix guard: a fuzzy top-1 recall hit that merely shares semantics
                // (or the value of a different fact) must NEVER be superseded. Only an existing
                // record whose content carries the exact `[key] ` prefix may be deduped/superseded.
                let prefixed_hit = self
                    .memory
                    .recall(key, Some(&allowed_scopes), 5)
                    .ok()
                    .and_then(|hits| {
                        hits.into_iter()
                            .find(|existing| durable_fact_prefix_hit(key, &existing.content))
                    });
                let content = format!("[{key}] {val}");
                let (skip_write, existing_id) = match prefixed_hit {
                    Some(existing) if existing.content.trim() == content.trim() => (true, None),
                    Some(existing) => (false, Some(existing.id)),
                    None => (false, None),
                };
                if skip_write {
                    continue;
                }
                let opts = MemoryWriteOptions {
                    pinned: Some(false),
                    supersede_id: existing_id,
                    origin: Some("branch_merge".to_owned()),
                    ..Default::default()
                };
                let _ = self.memory.write_memory_with_options(
                    &mem_scope,
                    MemoryKind::Fact,
                    &content,
                    MemoryTier::Hot,
                    opts,
                );
            }
        }

        let prior_unconsolidated = self
            .shared_memory
            .count_unconsolidated_merges(&agent.id, parent_session_id);
        let next_unconsolidated = prior_unconsolidated + 1;

        let _ = self.shared_memory.record_merge(NewBranchMerge {
            agent_id: agent.id.clone(),
            parent_session_id: parent_session_id.to_owned(),
            branch_session_id: branch_session_id.to_owned(),
            role: role.as_str().to_owned(),
            status,
            merge_mode,
            summary: summary.to_owned(),
            facts: facts.to_vec(),
            artifacts: artifacts.to_vec(),
        });

        // Condition A (0-token threshold check before spawning heavy compaction).
        let parent_tokens = if parent_session_id == MAIN_SESSION_ID {
            self.sessions
                .load_or_create_main(&agent.id)
                .await
                .map(|s| s.estimated_tokens())
                .unwrap_or(0)
        } else if is_hub_mind_session_id(parent_session_id) {
            self.sessions
                .load_or_create_hub_mind(&agent.id, parent_session_id)
                .await
                .map(|s| s.estimated_tokens())
                .unwrap_or(0)
        } else {
            self.sessions
                .get(&agent.id, parent_session_id)
                .await
                .map(|s| s.estimated_tokens())
                .unwrap_or(0)
        };
        let soft_threshold = self.compact_policy.soft_threshold_tokens().max(1);
        let context_pressure =
            parent_tokens.saturating_mul(100) >= soft_threshold.saturating_mul(75);
        let merge_backlog = next_unconsolidated >= 5;

        let reason = match (context_pressure, merge_backlog) {
            (true, true) => Some(format!(
                "context_75pct({parent_tokens}/{soft_threshold})+merges({next_unconsolidated})"
            )),
            (true, false) => Some(format!("context_75pct({parent_tokens}/{soft_threshold})")),
            (false, true) => Some(format!("unconsolidated_merges({next_unconsolidated})")),
            (false, false) => None,
        };

        let Some(reason) = reason else {
            return (false, None);
        };

        let marked = self
            .shared_memory
            .mark_merges_consolidated(&agent.id, parent_session_id, &reason)
            .unwrap_or(0);
        if marked == 0 {
            return (false, None);
        }

        let scope_parent = if is_hub_mind_session_id(parent_session_id) {
            MAIN_SESSION_ID
        } else {
            parent_session_id
        };
        if !self.forks.has_other_running_scope_forks(
            &agent.id,
            scope_parent,
            branch_session_id,
        ) {
            let base_scope = Self::shared_memory_scope(&agent.id, scope_parent, None);
            let _ = self.shared_memory.prune_ephemeral_facts(&base_scope);
            if let Some(tid) = dag_id
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("global"))
            {
                let task_scope = Self::shared_memory_scope(&agent.id, scope_parent, Some(tid));
                let _ = self.shared_memory.prune_ephemeral_facts(&task_scope);
            }
        }

        let rt = self.clone();
        let aid = agent.id.clone();
        let psid = parent_session_id.to_owned();
        let reason_owned = reason.clone();
        tokio::spawn(async move {
            let _ = rt
                .schedule_compact_task(
                    &aid,
                    &psid,
                    "branch_merge",
                    None,
                    Some(&reason_owned),
                    None,
                )
                .await;
        });

        (true, Some(reason))
    }

    /// Persist any queued background fork completions straight into the parent session (hot JSON +
    /// SQLite archive) without starting a separate LLM turn. Returns the formatted callback text
    /// when callbacks were flushed so stateful ACP sessions can prepend it to the incremental turn.
    pub(super) async fn flush_pending_callbacks_into_session(
        &self,
        agent_id: &str,
        parent_session_id: &str,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<Option<String>, DomainError> {
        let batch = self.forks.drain_pending(agent_id, parent_session_id);
        if batch.is_empty() {
            return Ok(None);
        }
        let formatted = self
            .inject_callback_batch_entry(agent_id, parent_session_id, &batch, events, false)
            .await?;
        Ok(Some(formatted))
    }

    async fn inject_callback_batch_entry(
        &self,
        agent_id: &str,
        parent_session_id: &str,
        batch: &[PendingForkCallback],
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
        mark_acp_pending: bool,
    ) -> Result<String, DomainError> {
        let session = if parent_session_id == MAIN_SESSION_ID {
            self.sessions.load_or_create_main(agent_id).await?
        } else if is_hub_mind_session_id(parent_session_id) {
            self.sessions
                .load_or_create_hub_mind(agent_id, parent_session_id)
                .await?
        } else {
            self.sessions.get(agent_id, parent_session_id).await?
        };
        let message = format_fork_callback_message_for(parent_session_id, batch);
        let now = Utc::now();
        let seq = self.archive.append_with_origin(
            &NewHistoryEntry {
                agent_id,
                session_id: &session.id,
                session_kind: session.kind,
                role: MessageRole::User,
                content: &message,
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: now,
            },
            Some("fork_callback"),
        )?;
        let callback_entries = vec![SessionEntry {
            seq,
            role: MessageRole::User,
            content: message.clone(),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: now,
        }];
        if mark_acp_pending {
            self.sessions
                .append_out_of_band_entries(agent_id, &session.id, callback_entries)
                .await?;
        } else {
            self.sessions
                .append_entries(agent_id, &session.id, callback_entries)
                .await?;
        }
        let fork_ids: Vec<String> = batch.iter().map(|b| b.session_id.clone()).collect();
        let _ = self.archive.record_event(
            agent_id,
            parent_session_id,
            "fork_callback_delivered",
            &json!({
                "fork_session_ids": fork_ids,
                "triggered_turn": false,
            }),
        );
        self.publish_event(
            agent_id,
            &events.cloned(),
            RuntimeEvent::ForkCallbackDelivered {
                parent_session_id: parent_session_id.to_owned(),
                fork_session_ids: fork_ids,
                triggered_turn: false,
            },
        );
        Ok(message)
    }

    /// Coalesced background callback delivery loop for a single `(agent_id, parent_session_id)`:
    /// - Acquires `session_turn_lock` cooperatively (NEVER cancels an active user turn).
    /// - Batches all concurrently completed forks into one callback delivery.
    /// - If a user turn is already waiting on `turn_lock`, injects the callback entry directly
    ///   without running an extra LLM turn so the waiting user turn handles it immediately.
    /// - Otherwise registers a preemptible callback turn and wakes the parent session to synthesize
    ///   & stream its summary over the live event bus (`GET /api/events`).
    async fn run_fork_callback_loop(&self, agent_id: String, parent_session_id: String) {
        loop {
            let turn_lock = self.session_turn_lock(&agent_id, &parent_session_id);
            let _turn_guard = turn_lock.lock().await;

            let Some(batch) = self
                .forks
                .take_callbacks_or_release_worker(&agent_id, &parent_session_id)
            else {
                drop(_turn_guard);
                self.cleanup_turn_lock_if_idle(&agent_id, &parent_session_id, &turn_lock);
                self.notify_idle_change();
                return;
            };

            let Ok(agent) = self.agents.get(&agent_id) else {
                drop(_turn_guard);
                self.cleanup_turn_lock_if_idle(&agent_id, &parent_session_id, &turn_lock);
                continue;
            };

            // Atomically verify no user turn is already waiting for `turn_lock` before registering
            // a preemptible cancel handle for this callback turn.
            let Some((turn_id, mut cancel_rx)) =
                self.try_register_callback_cancel(&agent.id, &parent_session_id)
            else {
                // A user turn is already queued behind us: fold the callback into hot session
                // history directly and hand control straight to the waiting user turn!
                if let Err(err) = self
                    .inject_callback_batch_entry(&agent.id, &parent_session_id, &batch, None, true)
                    .await
                {
                    tracing::warn!(%err, %agent_id, %parent_session_id, "failed injecting queued fork callback");
                }
                drop(_turn_guard);
                self.cleanup_turn_lock_if_idle(&agent_id, &parent_session_id, &turn_lock);
                continue;
            };

            let session = if parent_session_id == MAIN_SESSION_ID {
                self.sessions.load_or_create_main(&agent.id).await
            } else if is_hub_mind_session_id(&parent_session_id) {
                self.sessions
                    .load_or_create_hub_mind(&agent.id, &parent_session_id)
                    .await
            } else {
                self.sessions.get(&agent.id, &parent_session_id).await
            };
            let session = match session {
                Ok(s) => s,
                Err(err) => {
                    tracing::warn!(%err, %agent_id, %parent_session_id, "callback parent session missing");
                    self.clear_cancel(&agent.id, &parent_session_id, turn_id);
                    drop(_turn_guard);
                    self.cleanup_turn_lock_if_idle(&agent_id, &parent_session_id, &turn_lock);
                    continue;
                }
            };

            let fork_ids: Vec<String> = batch.iter().map(|b| b.session_id.clone()).collect();
            let callback_prompt = format_fork_callback_message_for(&parent_session_id, &batch);
            let _ = self.archive.record_event(
                &agent.id,
                &parent_session_id,
                "fork_callback_delivered",
                &json!({
                    "fork_session_ids": fork_ids,
                    "triggered_turn": true,
                }),
            );
            self.publish_event(
                &agent.id,
                &None,
                RuntimeEvent::ForkCallbackDelivered {
                    parent_session_id: parent_session_id.clone(),
                    fork_session_ids: fork_ids,
                    triggered_turn: true,
                },
            );

            let (callback_engine, callback_model_override) =
                self.resolve_effective_turn_engine(&agent, &session, None).await;
            let outcome = match callback_engine {
                SessionEngine::Acp { agent_id: acp_id } => {
                    self.run_acp_session_turn(
                        &agent,
                        session,
                        &acp_id,
                        &callback_prompt,
                        Vec::new(),
                        None,
                        callback_model_override,
                        None,
                        &mut cancel_rx,
                    )
                    .await
                }
                SessionEngine::Api => {
                    self.run_session_loop(
                        &agent,
                        session,
                        &callback_prompt,
                        Vec::new(),
                        callback_model_override,
                        None,
                        &mut cancel_rx,
                        0,
                        super::engine::CollabTrace::default(),
                    )
                    .await
                }
            };

            self.clear_cancel(&agent.id, &parent_session_id, turn_id);
            drop(_turn_guard);
            self.cleanup_turn_lock_if_idle(&agent_id, &parent_session_id, &turn_lock);

            match outcome {
                Ok(_) => {
                    if parent_session_id == MAIN_SESSION_ID {
                        let _ = self
                            .maybe_trigger_host_compact(&agent.id, &parent_session_id, None)
                            .await;
                    } else if is_hub_mind_session_id(&parent_session_id) {
                        let _ = self
                            .sessions
                            .trim_entries_on_user_boundary(&agent.id, &parent_session_id, 24)
                            .await;
                    }
                }
                Err(err) => {
                    if !*cancel_rx.borrow() {
                        tracing::warn!(%err, %agent_id, %parent_session_id, "fork callback delivery turn failed");
                        self.publish_event(
                            &agent.id,
                            &None,
                            RuntimeEvent::Error {
                                session_id: parent_session_id.clone(),
                                message: err.to_string(),
                            },
                        );
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_acp_fork(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        acp_agent: &str,
        capability: Option<&str>,
        cwd: &Path,
        goal: &str,
        model_override: Option<&str>,
        read_only: bool,
        acp_mode: Option<&str>,
        keep_open: bool,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> Result<String, String> {
        let fork_started_at = std::time::Instant::now();
        let fork_started_ms = crate::runtime::trace::TraceCollector::now_ms();
        let session_id = session.id.as_str();
        let user_time = Utc::now();
        let user_seq = self
            .archive
            .append(&NewHistoryEntry {
                agent_id: &agent.id,
                session_id,
                session_kind: SessionKind::Fork,
                role: MessageRole::User,
                content: goal,
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: user_time,
            })
            .ok();

        let fork_acp_stats = Arc::new(Mutex::new(AcpTurnStats::default()));
        let (acp_tx, fwd) = self.spawn_acp_event_bridge(
            &agent.id,
            session_id,
            events.clone(),
            fork_acp_stats.clone(),
        );

        let hands_device = crate::domain::agent::resolve_hands_device(
            agent.device_id.as_deref(),
            session.target_device.as_deref(),
        );
        let target_device = crate::domain::agent::resolve_acp_host_device(
            agent.device_id.as_deref(),
            session.target_device.as_deref(),
            session.acp_device.as_deref(),
        );
        let is_split_hands = target_device != hands_device;
        let effective_cwd = if is_split_hands {
            if target_device.is_none() {
                self.acp_remote_scratch_dir()
            } else {
                std::path::PathBuf::new()
            }
        } else if target_device.is_some() {
            agent
                .workspace
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(std::path::PathBuf::from)
                .unwrap_or_default()
        } else {
            cwd.to_path_buf()
        };

        let acp_prompt = self
            .context
            .build_acp_fork_prompt_for_session(agent, session, goal, capability)
            .unwrap_or_else(|_| goal.to_owned());
        let hub_fork_read_only = agent.is_hub
            && HubForkRole::from_capability(capability.or(session.capability.as_deref()))
                .is_some_and(HubForkRole::denies_workspace_fs_write);
        let effective_cap_for_mcp =
            HubForkRole::plugin_capability(capability).or_else(|| HubForkRole::plugin_capability(session.capability.as_deref()));
        let mcp_servers = self.resolve_acp_mcp_servers_for_turn(
            &agent.id,
            session_id,
            effective_cap_for_mcp,
            is_split_hands,
            hands_device.as_deref(),
            read_only,
        );
        let extra_writable_roots =
            if target_device.is_none() && !is_split_hands && !read_only && !hub_fork_read_only {
                self.security_policy().extra_writable_roots
            } else {
                Vec::new()
            };
        let acp_request = AcpTurnRequest {
            agent_id: agent.id.clone(),
            window_id: session_id.to_owned(),
            acp_agent: acp_agent.to_owned(),
            cwd: effective_cwd,
            prompt: acp_prompt,
            bootstrap_prompt: None,
            images: Vec::<AcpPromptBlock>::new(),
            existing_session_id: None,
            read_only,
            workspace_read_only: hub_fork_read_only,
            remote_hands_only: is_split_hands,
            acp_mode: acp_mode.map(ToOwned::to_owned),
            acp_model: model_override.map(ToOwned::to_owned),
            mcp_servers,
            extra_writable_roots,
        };

        let outcome = match target_device.as_deref() {
            Some(device_id) => match self.extensions.remote_acp_executor() {
                Some(remote_acp) => remote_acp
                    .run_turn(device_id, acp_request, Some(acp_tx), Some(cancel_rx))
                    .await
                    .map_err(|e| format!("remote acp turn failed: {e}")),
                None => {
                    drop(acp_tx);
                    Err(format!(
                        "session is bound to device '{device_id}', but no remote ACP executor is configured"
                    ))
                }
            },
            None => self
                .acp
                .run_turn(acp_request, Some(acp_tx), Some(cancel_rx))
                .await
                .map_err(|e| e.to_string()),
        };
        let _ = fwd.await;
        let fork_stats_snapshot = fork_acp_stats.lock().map(|g| g.clone()).unwrap_or_default();
        let outcome = match outcome {
            Ok(o) => {
                self.record_acp_turn_traces(
                    &agent.id,
                    session_id,
                    acp_agent,
                    is_split_hands,
                    target_device.as_deref(),
                    hands_device.as_deref(),
                    fork_started_ms,
                    fork_started_at.elapsed().as_millis() as u64,
                    &fork_stats_snapshot,
                    o.usage.as_ref().and_then(|u| u.used_tokens).map(u64::from).unwrap_or(0),
                    None,
                    events.as_ref(),
                );
                o
            }
            Err(err) => {
                self.record_acp_turn_traces(
                    &agent.id,
                    session_id,
                    acp_agent,
                    is_split_hands,
                    target_device.as_deref(),
                    hands_device.as_deref(),
                    fork_started_ms,
                    fork_started_at.elapsed().as_millis() as u64,
                    &fork_stats_snapshot,
                    0,
                    Some(&err),
                    events.as_ref(),
                );
                return Err(err);
            }
        };

        let assistant_time = Utc::now();
        let thinking = (!outcome.thinking.is_empty()).then_some(outcome.thinking.as_str());
        let persisted = self
            .persist_acp_turn_entries(
                &agent.id,
                session_id,
                SessionKind::Fork,
                &fork_stats_snapshot.recorded_tools,
                &outcome.content,
                thinking,
                assistant_time,
                false,
            )
            .await
            .ok();

        if keep_open {
            let mut entries = Vec::new();
            if let Some(seq) = user_seq {
                entries.push(SessionEntry {
                    seq,
                    role: MessageRole::User,
                    content: goal.to_owned(),
                    thinking: None,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    tool_paths: Vec::new(),
                    responses_output: Vec::new(),
                    created_at: user_time,
                });
            }
            if let Some((_, hot_entries)) = persisted {
                entries.extend(hot_entries);
            }
            if !entries.is_empty() {
                let _ = self
                    .sessions
                    .append_entries(&agent.id, session_id, entries)
                    .await;
            }
            if !outcome.session_id.trim().is_empty() {
                let _ = self
                    .sessions
                    .set_acp_state(
                        &agent.id,
                        session_id,
                        None,
                        Some(outcome.session_id),
                        Some(outcome.usage.clone()),
                    )
                    .await;
            }
        }

        Ok(outcome.content)
    }

    /// Execute one conversational turn on a multi-turn ACP session (`main` session for an
    /// ACP-configured agent, or a kept-open ACP `fork-*` session):
    /// - Resumed live sessions receive ONLY the lean incremental prompt (+ any flushed callbacks).
    /// Ultra-low-latency direct API chat fast-lane for ACP interactive `Main` sessions when
    /// SystemOne (`Clef-Flash`) confirms the utterance is pure conversational chat requiring no
    /// tools, images, or active DAG/Plan orchestration.
    ///
    /// Keeps the pooled ACP subprocess warm and queues both `(user, assistant)` entries into
    /// `acp_pending_sync_seqs` via `append_out_of_band_entries` so the next tool-bearing ACP turn
    /// stays 100% context-continuous. Returns `Ok(Some(outcome))` when handled, or `Ok(None)` to
    /// fall through transparently to the full ACP turn.
    #[allow(clippy::too_many_arguments)]
    async fn try_run_acp_chat_fast_lane(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        user_message: &str,
        user_images: &[ImageAttachment],
        flushed_callbacks: Option<&str>,
        model_override: Option<&str>,
        events: &Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> Result<Option<TurnOutcome>, DomainError> {
        let trimmed = user_message.trim();
        if session.kind != SessionKind::Main
            || crate::domain::is_internal_background_session_id(&session.id)
            || model_override.is_some()
            || !user_images.is_empty()
            || flushed_callbacks.is_some()
            || trimmed.is_empty()
            || trimmed.starts_with('/')
            || trimmed.chars().count() > 200
        {
            return Ok(None);
        }

        let router = self.decision_router();
        let router_cfg = router.config().clone();
        if !router_cfg.is_endpoint_configured() {
            return Ok(None);
        }
        let Some(fast_model) = router_cfg
            .chat_fast_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
        else {
            return Ok(None);
        };

        let has_active_dag = self
            .board
            .list_dags(Some(&agent.id), Some(crate::domain::DagStatus::Active), 4)
            .map(|v| !v.is_empty())
            .unwrap_or(false);
        let plan_state = self
            .board
            .get_plan_state(&agent.id, &session.id)
            .unwrap_or_else(|_| crate::domain::SessionPlanState::inactive(&agent.id, &session.id));
        if has_active_dag || plan_state.phase.is_active() {
            return Ok(None);
        }

        let recent_turns: Vec<crate::runtime::decision_router::RecentTurnDigest> = session
            .entries
            .iter()
            .rev()
            .filter(|e| {
                matches!(e.role, MessageRole::User | MessageRole::Assistant)
                    && !e.content.trim().is_empty()
            })
            .take(3)
            .map(|e| crate::runtime::decision_router::RecentTurnDigest {
                role: match e.role {
                    MessageRole::User => "user".to_owned(),
                    MessageRole::Assistant => "assistant".to_owned(),
                    _ => "other".to_owned(),
                },
                summary: e.content.chars().take(240).collect(),
            })
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();

        let is_voice_turn = trimmed.starts_with("[语音]");
        let input = crate::runtime::decision_router::DecisionRouteInput {
            user_message: user_message.to_owned(),
            recent_turns,
            has_active_dag,
            plan_phase: plan_state.phase,
            is_voice: is_voice_turn,
            has_workspace: self.workspace_root.is_dir(),
            has_images: false,
        };
        let Some(decision) = router.classify(&input).await else {
            return Ok(None);
        };
        if decision.high_risk_flagged {
            return Ok(None);
        }

        // JEV Tier 2 (`fast_tool_api`): bounded single/light tool queries & controls
        // (e.g. mijia-home smart home fan/lights, hub briefing, memory, schedule, weather)
        // execute directly on a fast native API tool lane (~3-5s) without cold-starting ACP,
        // while keeping the pooled ACP subprocess warm & context-synced via out-of-band entries.
        if decision.engine_tier == crate::runtime::decision_router::EngineTier::FastToolApi {
            return self
                .try_run_acp_jev_fast_tool_lane(
                    agent,
                    session,
                    user_message,
                    is_voice_turn,
                    &router_cfg,
                    &decision,
                    events,
                    cancel_rx,
                )
                .await;
        }

        if decision.route != crate::runtime::decision_router::IntentRoute::Chat
            || !decision.recommended_tool_groups.is_empty()
        {
            return Ok(None);
        }
        let p_chat = decision
            .route_probabilities
            .get("chat")
            .copied()
            .unwrap_or(decision.confidence);
        if p_chat < router_cfg.chat_threshold {
            return Ok(None);
        }

        // Guard: keep explicit session/window/workspace/tool requests off Tier-1 zero-tool chat
        // even if a short utterance happens to score as chat.
        let lower = trimmed.to_ascii_lowercase();
        const ACP_TOOL_GUARD: &[&str] = &[
            "会话", "窗口", "整理", "清理", "归档", "压缩", "项目", "代码", "源码", "文件",
            "日志", "报错", "错误", "bug", "git", "编译", "部署", "发布", "测试", "重启",
            "天气", "新闻", "搜索", "查一下", "帮我查", "巡检", "简报", "状态", "配额", "账单",
            "任务", "队列", "日程", "提醒", "定时", "派给", "派单", "专家", "授权", "插件",
            "记住", "记一下", "打开", "关闭", "点击", "截图", "屏幕", "设备", "手机", "电脑",
            "风扇", "空调", "开灯", "关灯", "米家", "喂食", "喂猫",
        ];
        if ACP_TOOL_GUARD.iter().any(|kw| lower.contains(kw)) {
            return Ok(None);
        }

        let turn_started_at = std::time::Instant::now();
        let display_name = agent.display_name();
        let now_local = chrono::Local::now();
        let guide_excerpt =
            crate::runtime::guide::load_agent_guide(&self.workspace_root, &agent.id, false)
                .map(|g| g.content.chars().take(1200).collect::<String>())
                .unwrap_or_default();
        let mut system_prompt = format!(
            "你是 {display_name}（Astmora 智能中枢）。当前本地时间：{}。\n\
             当前为日常轻聊快通道，请自然、温暖、有温度地直接回复用户：\n\
             1. 保持你一贯的人格与称呼习惯（不端官腔、不堆工程噪音）；\n\
             2. 简洁自然，{}；\n\
             3. 不要编造未核实的实时数据、代码状态或工具结果；如果对方问到需要查证或操作的问题，简短告知需要我切进工具去查。",
            now_local.format("%Y-%m-%d %H:%M"),
            if is_voice_turn {
                "正在语音回复，控制在 1~3 句、70 字以内，严禁 Markdown 符号"
            } else {
                "1~4 句直击要点"
            }
        );
        if !guide_excerpt.trim().is_empty() {
            system_prompt.push_str("\n\n## 角色风格参考\n");
            system_prompt.push_str(guide_excerpt.trim());
        }

        let mut messages = Vec::with_capacity(12);
        messages.push(crate::llm::LlmMessage::system(system_prompt));
        let mut history_tail: Vec<(MessageRole, String)> = session
            .entries
            .iter()
            .rev()
            .filter(|e| {
                matches!(e.role, MessageRole::User | MessageRole::Assistant)
                    && !e.content.trim().is_empty()
            })
            .take(8)
            .map(|e| (e.role, e.content.trim().chars().take(320).collect()))
            .collect();
        history_tail.reverse();
        for (role, text) in history_tail {
            match role {
                MessageRole::User => messages.push(crate::llm::LlmMessage::user(text)),
                MessageRole::Assistant => messages.push(crate::llm::LlmMessage::assistant(text)),
                _ => {}
            }
        }
        messages.push(crate::llm::LlmMessage::user(user_message.to_owned()));

        let effort = if is_voice_turn {
            let voice_effort = std::env::var("ASTMORA_VOICE_REASONING_EFFORT")
                .ok()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "low".to_owned());
            if matches!(voice_effort.as_str(), "inherit" | "default" | "auto") {
                router_cfg
                    .chat_reasoning_effort
                    .clone()
                    .or_else(|| Some("low".to_owned()))
            } else {
                Some(voice_effort)
            }
        } else {
            router_cfg
                .chat_reasoning_effort
                .clone()
                .or_else(|| Some("low".to_owned()))
        };
        let req = crate::llm::CompletionRequest {
            model: fast_model.clone(),
            messages,
            tools: Vec::new(),
            tool_choice: None,
            max_output_tokens: Some(if is_voice_turn { 360 } else { 420 }),
            temperature: Some(0.65),
            reasoning_effort: effort,
            agent_id: Some(agent.id.clone()),
            window_id: Some(format!("{}:acp-chat-fast", session.id)),
        };

        let (stream_tx, mut stream_rx) = mpsc::unbounded_channel::<crate::llm::LlmStreamEvent>();
        let mut emitted_start = false;
        let mut user_seq_opt: Option<i64> = None;
        let user_time = Utc::now();
        let mut full_content = String::new();
        let llm_fut = self
            .llm_client
            .complete(req, Some(stream_tx), Some(cancel_rx));
        tokio::pin!(llm_fut);

        let llm_result: Result<crate::llm::CompletionResponse, crate::llm::LlmError> = loop {
            tokio::select! {
                biased;
                maybe_ev = stream_rx.recv() => {
                    if let Some(crate::llm::LlmStreamEvent::ContentDelta(delta)) = maybe_ev {
                        if delta.is_empty() {
                            continue;
                        }
                        if !emitted_start {
                            emitted_start = true;
                            let user_seq = self.archive.append(&NewHistoryEntry {
                                agent_id: &agent.id,
                                session_id: &session.id,
                                session_kind: session.kind,
                                role: MessageRole::User,
                                content: user_message,
                                thinking: None,
                                tool_calls: &[],
                                tool_call_id: None,
                                tool_name: None,
                                tool_path: None,
                                created_at: user_time,
                            })?;
                            user_seq_opt = Some(user_seq);
                            self.publish_event(
                                &agent.id,
                                events,
                                RuntimeEvent::TurnStart {
                                    agent_id: agent.id.clone(),
                                    session_id: session.id.clone(),
                                    user_seq,
                                },
                            );
                        }
                        full_content.push_str(&delta);
                        self.publish_event(
                            &agent.id,
                            events,
                            RuntimeEvent::ContentDelta {
                                session_id: session.id.clone(),
                                delta,
                            },
                        );
                    }
                }
                res = &mut llm_fut => {
                    break res;
                }
            }
        };
        // Drain any trailing deltas sent right before `complete` resolved.
        while let Ok(ev) = stream_rx.try_recv() {
            if let crate::llm::LlmStreamEvent::ContentDelta(delta) = ev {
                if !delta.is_empty() {
                    if !emitted_start {
                        emitted_start = true;
                        let user_seq = self.archive.append(&NewHistoryEntry {
                            agent_id: &agent.id,
                            session_id: &session.id,
                            session_kind: session.kind,
                            role: MessageRole::User,
                            content: user_message,
                            thinking: None,
                            tool_calls: &[],
                            tool_call_id: None,
                            tool_name: None,
                            tool_path: None,
                            created_at: user_time,
                        })?;
                        user_seq_opt = Some(user_seq);
                        self.publish_event(
                            &agent.id,
                            events,
                            RuntimeEvent::TurnStart {
                                agent_id: agent.id.clone(),
                                session_id: session.id.clone(),
                                user_seq,
                            },
                        );
                    }
                    full_content.push_str(&delta);
                    self.publish_event(
                        &agent.id,
                        events,
                        RuntimeEvent::ContentDelta {
                            session_id: session.id.clone(),
                            delta,
                        },
                    );
                }
            }
        }

        let resp = match llm_result {
            Ok(r) => r,
            Err(err) => {
                if !emitted_start {
                    tracing::warn!(
                        agent_id = %agent.id,
                        session_id = %session.id,
                        model = %fast_model,
                        %err,
                        "acp chat fast-lane failed before output; falling back to full ACP turn"
                    );
                    return Ok(None);
                }
                return Err(DomainError::Storage(format!(
                    "acp chat fast-lane llm error: {err}"
                )));
            }
        };

        if full_content.trim().is_empty() && !resp.content.trim().is_empty() {
            full_content = resp.content.clone();
            if !emitted_start {
                let user_seq = self.archive.append(&NewHistoryEntry {
                    agent_id: &agent.id,
                    session_id: &session.id,
                    session_kind: session.kind,
                    role: MessageRole::User,
                    content: user_message,
                    thinking: None,
                    tool_calls: &[],
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    created_at: user_time,
                })?;
                user_seq_opt = Some(user_seq);
                self.publish_event(
                    &agent.id,
                    events,
                    RuntimeEvent::TurnStart {
                        agent_id: agent.id.clone(),
                        session_id: session.id.clone(),
                        user_seq,
                    },
                );
            }
            self.publish_event(
                &agent.id,
                events,
                RuntimeEvent::ContentDelta {
                    session_id: session.id.clone(),
                    delta: full_content.clone(),
                },
            );
        }

        if full_content.trim().is_empty() {
            if !emitted_start {
                return Ok(None);
            }
            full_content = "在呢，你说~".to_owned();
        }

        let user_seq = match user_seq_opt {
            Some(s) => s,
            None => self.archive.append(&NewHistoryEntry {
                agent_id: &agent.id,
                session_id: &session.id,
                session_kind: session.kind,
                role: MessageRole::User,
                content: user_message,
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: user_time,
            })?,
        };
        let assistant_time = Utc::now();
        let assistant_seq = self.archive.append(&NewHistoryEntry {
            agent_id: &agent.id,
            session_id: &session.id,
            session_kind: session.kind,
            role: MessageRole::Assistant,
            content: &full_content,
            thinking: None,
            tool_calls: &[],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            created_at: assistant_time,
        })?;

        let oob_entries = vec![
            SessionEntry {
                seq: user_seq,
                role: MessageRole::User,
                content: user_message.to_owned(),
                thinking: None,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                tool_paths: Vec::new(),
                responses_output: Vec::new(),
                created_at: user_time,
            },
            SessionEntry {
                seq: assistant_seq,
                role: MessageRole::Assistant,
                content: full_content.clone(),
                thinking: None,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                tool_paths: Vec::new(),
                responses_output: Vec::new(),
                created_at: assistant_time,
            },
        ];
        let _ = self
            .sessions
            .append_out_of_band_entries(&agent.id, &session.id, oob_entries)
            .await;

        let _ = self.archive.record_event(
            &agent.id,
            &session.id,
            "intent_routed",
            &json!({
                "route": "chat",
                "source": "acp_chat_fast_lane",
                "confidence": decision.confidence,
                "model": fast_model,
                "latency_ms": turn_started_at.elapsed().as_millis() as u64,
            }),
        );
        let _ = self.archive.record_kernel_metric(&NewKernelMetric {
            agent_id: &agent.id,
            session_id: &session.id,
            session_kind: session.kind,
            engine: "api:acp-chat-fast",
            model: &fast_model,
            prompt_tokens: resp.usage.as_ref().map(|u| u.prompt_tokens as u64).unwrap_or(0),
            completion_tokens: resp
                .usage
                .as_ref()
                .map(|u| u.completion_tokens as u64)
                .unwrap_or(0),
            cached_tokens: resp
                .usage
                .as_ref()
                .and_then(|u| u.cached_tokens)
                .unwrap_or(0) as u64,
            total_ms: turn_started_at.elapsed().as_millis() as u64,
            tool_calls: 0,
            tool_errors: 0,
            edit_mismatches: 0,
            doom_loop_hits: 0,
            retries: 0,
            mind_recall_ms: 0,
            mind_hits: 0,
            outcome: "ok",
            error_summary: "",
        });

        self.publish_event(
            &agent.id,
            events,
            RuntimeEvent::Done {
                agent_id: agent.id.clone(),
                session_id: session.id.clone(),
                assistant_seq: Some(assistant_seq),
                content: full_content.clone(),
            },
        );

        Ok(Some(TurnOutcome {
            agent_id: agent.id.clone(),
            session_id: session.id.clone(),
            assistant_seq: Some(assistant_seq),
            content: full_content,
        }))
    }

    /// JEV Tier-2 lightweight native API tool lane for ACP interactive `Main` sessions when
    /// System One (`Clef-Flash`) classifies the turn as `engine_tier = fast_tool_api` with high
    /// confidence (e.g. smart home fan/lights via `app_call`, hub briefing, memory, schedule).
    #[allow(clippy::too_many_arguments)]
    fn try_run_acp_jev_fast_tool_lane<'a>(
        &'a self,
        agent: &'a AgentConfig,
        session: &'a HotSession,
        user_message: &'a str,
        is_voice_turn: bool,
        router_cfg: &'a crate::runtime::decision_router::DecisionRouterConfig,
        decision: &'a crate::runtime::decision_router::DecisionRouteResult,
        events: &'a Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &'a mut watch::Receiver<bool>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Option<TurnOutcome>, DomainError>> + Send + 'a>,
    > {
        Box::pin(async move {
        let lower = user_message.trim().to_ascii_lowercase();
        // Always route heavy engineering, repo/code edits, session cleanup, GUI desktop control,
        // and multi-agent delegation to Tier-3 full ACP.
        const HEAVY_ENGINEERING_GUARD: &[&str] = &[
            "重构", "源码", "代码", "git", "分支", "提交", "编译", "构建", "部署", "发布",
            "单测", "回归", "排查", "定位", "修复", "修bug", "改一下", "写一个", "删除",
            "窗口", "会话", "整理", "清理", "归档", "压缩", "派单", "委派", "专家",
            "截图", "点击", "屏幕", "隔离屏", "打开微信", "浏览器",
        ];
        if HEAVY_ENGINEERING_GUARD.iter().any(|kw| lower.contains(kw)) {
            return Ok(None);
        }

        let Some(fast_tool_model) = router_cfg
            .fast_tool_model
            .as_deref()
            .or(router_cfg.chat_fast_model.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
        else {
            return Ok(None);
        };

        // Collect only compact, safe fast-lane host tools authorized for this agent/session.
        const FAST_TOOL_ALLOWLIST: &[&str] = &[
            "app_call",
            "hub_briefing",
            "hub_companion",
            "memory_recall",
            "memory_write",
            "schedule",
            "web_search",
        ];
        let mut fast_tools: Vec<crate::llm::ToolDefinition> = Vec::new();
        let mut seen_names: HashSet<String> = HashSet::new();
        for def in crate::runtime::tool_defs::bridge_tool_definitions()
            .into_iter()
            .chain(self.bridge_parity_tool_definitions(agent, session))
        {
            if FAST_TOOL_ALLOWLIST.contains(&def.name.as_str())
                && seen_names.insert(def.name.clone())
            {
                fast_tools.push(def);
            }
        }
        if fast_tools.is_empty() {
            return Ok(None);
        }

        let turn_started_at = std::time::Instant::now();
        let base_cwd = session
            .cwd
            .as_deref()
            .map(Path::new)
            .filter(|p| p.is_dir())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.workspace_root.clone());

        // Zero-round-trip in-process Workbench App catalog preload (~1-5ms) so Tier-2 can jump
        // directly to `app_call(action="call", ...)` on Round 1 instead of spending extra LLM
        // round-trips on discovery.
        let mut preload_notes = String::new();
        let smart_home_cue = [
            "米家", "风扇", "电扇", "循环扇", "灯", "空调", "喂食", "喂猫", "喂狗", "设备",
            "家居", "家电", "温度", "湿度", "插座", "窗帘", "开关", "在线", "音箱", "路由器",
        ]
        .iter()
        .any(|kw| lower.contains(kw));
        if seen_names.contains("app_call") && (decision.need_workbench_app >= 0.30 || smart_home_cue)
        {
            let list_call = crate::llm::ToolCall {
                id: "jev-preload-apps".to_owned(),
                name: "app_call".to_owned(),
                arguments: json!({ "action": "list" }),
            };
            let list_out = self
                .dispatch_tool(
                    agent,
                    session,
                    &list_call,
                    &base_cwd,
                    None,
                    cancel_rx,
                    0,
                    &crate::runtime::engine::CollabTrace::default(),
                )
                .await;
            if list_out.ok {
                if let Ok(parsed) = serde_json::from_str::<Value>(&list_out.content) {
                    if let Some(apps) = parsed.get("apps").and_then(Value::as_array) {
                        let mut lines = Vec::new();
                        let mut has_mijia = false;
                        for a in apps {
                            let id = a.get("id").and_then(Value::as_str).unwrap_or("");
                            let name = a.get("name").and_then(Value::as_str).unwrap_or("");
                            let has_rpc = a.get("has_rpc").and_then(Value::as_bool).unwrap_or(false);
                            if id == "mijia-home" && has_rpc {
                                has_mijia = true;
                            }
                            if !id.is_empty() && has_rpc {
                                lines.push(format!("- `{id}` ({name})"));
                            }
                        }
                        if !lines.is_empty() {
                            preload_notes.push_str("\n\n## 已就绪的工作台应用（可直接用 `app_call` 调用）\n");
                            preload_notes.push_str(&lines.join("\n"));
                        }
                        if has_mijia && smart_home_cue {
                            let methods_call = crate::llm::ToolCall {
                                id: "jev-preload-mijia-methods".to_owned(),
                                name: "app_call".to_owned(),
                                arguments: json!({ "action": "methods", "app_id": "mijia-home" }),
                            };
                            let m_out = self
                                .dispatch_tool(
                                    agent,
                                    session,
                                    &methods_call,
                                    &base_cwd,
                                    None,
                                    cancel_rx,
                                    0,
                                    &crate::runtime::engine::CollabTrace::default(),
                                )
                                .await;
                            if m_out.ok {
                                if let Ok(mp) = serde_json::from_str::<Value>(&m_out.content) {
                                    if let Some(methods) =
                                        mp.get("methods").and_then(Value::as_array)
                                    {
                                        let compact_methods: Vec<String> = methods
                                            .iter()
                                            .filter_map(|m| {
                                                let mn = m.get("name").and_then(Value::as_str)?;
                                                let desc = m
                                                    .get("description")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("");
                                                let props = m
                                                    .pointer("/inputSchema/properties")
                                                    .and_then(Value::as_object)
                                                    .map(|o| {
                                                        o.keys()
                                                            .cloned()
                                                            .collect::<Vec<_>>()
                                                            .join(",")
                                                    })
                                                    .unwrap_or_default();
                                                Some(format!("- `{mn}`({props}): {desc}"))
                                            })
                                            .collect();
                                        if !compact_methods.is_empty() {
                                            preload_notes.push_str("\n\n## `mijia-home` 常用 RPC 方法（直接 `app_call(action='call', app_id='mijia-home', method=..., params={...})`）\n");
                                            preload_notes.push_str(&compact_methods.join("\n"));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let display_name = agent.display_name();
        let now_local = chrono::Local::now();
        let guide_excerpt =
            crate::runtime::guide::load_agent_guide(&self.workspace_root, &agent.id, false)
                .map(|g| g.content.chars().take(1200).collect::<String>())
                .unwrap_or_default();
        let mut system_prompt = format!(
            "你是 {display_name}（Astmora 智能中枢）。当前本地时间：{}。\n\
             当前处于 JEV 极速轻量工具通道，请直接调用最合适的工具拿真实数据并温暖、利落地回复用户：\n\
             1. 保持你一贯的人格与称呼习惯（不端官腔、不堆内部单号或工程噪音）；\n\
             2. 只查不改：除非用户明确要求开关/调节/写入，否则只执行只读查询方法；\n\
             3. 查米家设备时，先用 `devices.list` 获取 `did`（若上文已有 `did` 可直接调 `devices.state_slim`），严禁凭记忆猜实时状态；\n\
             4. 简洁清晰，{}。",
            now_local.format("%Y-%m-%d %H:%M"),
            if is_voice_turn {
                "正在语音播报，控制在 1~3 句、75 字以内，严禁 Markdown 符号"
            } else {
                "先给直接结论，再补充关键细节"
            }
        );
        if !preload_notes.is_empty() {
            system_prompt.push_str(&preload_notes);
        }
        if !guide_excerpt.trim().is_empty() {
            system_prompt.push_str("\n\n## 角色风格参考\n");
            system_prompt.push_str(guide_excerpt.trim());
        }

        let mut messages = Vec::with_capacity(16);
        messages.push(crate::llm::LlmMessage::system(system_prompt));
        let mut history_tail: Vec<(MessageRole, String)> = session
            .entries
            .iter()
            .rev()
            .filter(|e| {
                matches!(e.role, MessageRole::User | MessageRole::Assistant)
                    && !e.content.trim().is_empty()
            })
            .take(6)
            .map(|e| (e.role, e.content.trim().chars().take(320).collect()))
            .collect();
        history_tail.reverse();
        for (role, text) in history_tail {
            match role {
                MessageRole::User => messages.push(crate::llm::LlmMessage::user(text)),
                MessageRole::Assistant => messages.push(crate::llm::LlmMessage::assistant(text)),
                _ => {}
            }
        }
        messages.push(crate::llm::LlmMessage::user(user_message.to_owned()));

        let user_time = Utc::now();
        let mut emitted_start = false;
        let mut user_seq_opt: Option<i64> = None;
        let mut oob_entries: Vec<SessionEntry> = Vec::new();
        let mut total_prompt_tokens: u64 = 0;
        let mut total_completion_tokens: u64 = 0;
        let mut total_cached_tokens: u64 = 0;
        let mut total_tool_calls: usize = 0;
        let mut total_tool_errors: usize = 0;
        let mut final_content = String::new();

        const MAX_FAST_TOOL_ROUNDS: usize = 5;
        for round in 0..MAX_FAST_TOOL_ROUNDS {
            let req = crate::llm::CompletionRequest {
                model: fast_tool_model.clone(),
                messages: messages.clone(),
                tools: fast_tools.clone(),
                tool_choice: Some(crate::llm::ToolChoice::Auto),
                max_output_tokens: Some(if is_voice_turn { 260 } else { 700 }),
                temperature: Some(0.35),
                reasoning_effort: Some("low".to_owned()),
                agent_id: Some(agent.id.clone()),
                window_id: Some(format!("{}:jev-fast-tool", session.id)),
            };

            let (stream_tx, mut stream_rx) = mpsc::unbounded_channel::<crate::llm::LlmStreamEvent>();
            let mut round_content = String::new();
            let llm_res: Result<crate::llm::CompletionResponse, crate::llm::LlmError> = {
                let llm_fut = self
                    .llm_client
                    .complete(req, Some(stream_tx), Some(cancel_rx));
                tokio::pin!(llm_fut);

                loop {
                    tokio::select! {
                        biased;
                        maybe_ev = stream_rx.recv() => {
                            if let Some(crate::llm::LlmStreamEvent::ContentDelta(delta)) = maybe_ev {
                                if delta.is_empty() {
                                    continue;
                                }
                                if !emitted_start {
                                    emitted_start = true;
                                    let user_seq = self.archive.append(&NewHistoryEntry {
                                        agent_id: &agent.id,
                                        session_id: &session.id,
                                        session_kind: session.kind,
                                        role: MessageRole::User,
                                        content: user_message,
                                        thinking: None,
                                        tool_calls: &[],
                                        tool_call_id: None,
                                        tool_name: None,
                                        tool_path: None,
                                        created_at: user_time,
                                    })?;
                                    user_seq_opt = Some(user_seq);
                                    oob_entries.push(SessionEntry {
                                        seq: user_seq,
                                        role: MessageRole::User,
                                        content: user_message.to_owned(),
                                        thinking: None,
                                        images: Vec::new(),
                                        tool_calls: Vec::new(),
                                        tool_call_id: None,
                                        tool_name: None,
                                        tool_path: None,
                                        tool_paths: Vec::new(),
                                        responses_output: Vec::new(),
                                        created_at: user_time,
                                    });
                                    self.publish_event(
                                        &agent.id,
                                        events,
                                        RuntimeEvent::TurnStart {
                                            agent_id: agent.id.clone(),
                                            session_id: session.id.clone(),
                                            user_seq,
                                        },
                                    );
                                }
                                round_content.push_str(&delta);
                                self.publish_event(
                                    &agent.id,
                                    events,
                                    RuntimeEvent::ContentDelta {
                                        session_id: session.id.clone(),
                                        delta,
                                    },
                                );
                            }
                        }
                        res = &mut llm_fut => {
                            break res;
                        }
                    }
                }
            };
            while let Ok(ev) = stream_rx.try_recv() {
                if let crate::llm::LlmStreamEvent::ContentDelta(delta) = ev {
                    if !delta.is_empty() {
                        if !emitted_start {
                            emitted_start = true;
                            let user_seq = self.archive.append(&NewHistoryEntry {
                                agent_id: &agent.id,
                                session_id: &session.id,
                                session_kind: session.kind,
                                role: MessageRole::User,
                                content: user_message,
                                thinking: None,
                                tool_calls: &[],
                                tool_call_id: None,
                                tool_name: None,
                                tool_path: None,
                                created_at: user_time,
                            })?;
                            user_seq_opt = Some(user_seq);
                            oob_entries.push(SessionEntry {
                                seq: user_seq,
                                role: MessageRole::User,
                                content: user_message.to_owned(),
                                thinking: None,
                                images: Vec::new(),
                                tool_calls: Vec::new(),
                                tool_call_id: None,
                                tool_name: None,
                                tool_path: None,
                                tool_paths: Vec::new(),
                                responses_output: Vec::new(),
                                created_at: user_time,
                            });
                            self.publish_event(
                                &agent.id,
                                events,
                                RuntimeEvent::TurnStart {
                                    agent_id: agent.id.clone(),
                                    session_id: session.id.clone(),
                                    user_seq,
                                },
                            );
                        }
                        round_content.push_str(&delta);
                        self.publish_event(
                            &agent.id,
                            events,
                            RuntimeEvent::ContentDelta {
                                session_id: session.id.clone(),
                                delta,
                            },
                        );
                    }
                }
            }

            let resp = match llm_res {
                Ok(r) => r,
                Err(err) => {
                    if !emitted_start && round == 0 {
                        tracing::warn!(
                            agent_id = %agent.id,
                            session_id = %session.id,
                            model = %fast_tool_model,
                            %err,
                            "jev fast_tool_api failed on round 0 before output; falling back to Tier-3 ACP"
                        );
                        return Ok(None);
                    }
                    return Err(DomainError::Storage(format!(
                        "jev fast_tool_api llm error: {err}"
                    )));
                }
            };

            if let Some(ref u) = resp.usage {
                total_prompt_tokens += u.prompt_tokens as u64;
                total_completion_tokens += u.completion_tokens as u64;
                total_cached_tokens += u.cached_tokens.unwrap_or(0) as u64;
            }

            if !resp.tool_calls.is_empty() {
                if !emitted_start {
                    emitted_start = true;
                    let user_seq = self.archive.append(&NewHistoryEntry {
                        agent_id: &agent.id,
                        session_id: &session.id,
                        session_kind: session.kind,
                        role: MessageRole::User,
                        content: user_message,
                        thinking: None,
                        tool_calls: &[],
                        tool_call_id: None,
                        tool_name: None,
                        tool_path: None,
                        created_at: user_time,
                    })?;
                    user_seq_opt = Some(user_seq);
                    oob_entries.push(SessionEntry {
                        seq: user_seq,
                        role: MessageRole::User,
                        content: user_message.to_owned(),
                        thinking: None,
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                        tool_name: None,
                        tool_path: None,
                        tool_paths: Vec::new(),
                        responses_output: Vec::new(),
                        created_at: user_time,
                    });
                    self.publish_event(
                        &agent.id,
                        events,
                        RuntimeEvent::TurnStart {
                            agent_id: agent.id.clone(),
                            session_id: session.id.clone(),
                            user_seq,
                        },
                    );
                }

                let tc_time = Utc::now();
                let tc_seq = self.archive.append(&NewHistoryEntry {
                    agent_id: &agent.id,
                    session_id: &session.id,
                    session_kind: session.kind,
                    role: MessageRole::Assistant,
                    content: &round_content,
                    thinking: None,
                    tool_calls: &resp.tool_calls,
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    created_at: tc_time,
                })?;
                oob_entries.push(SessionEntry {
                    seq: tc_seq,
                    role: MessageRole::Assistant,
                    content: round_content.clone(),
                    thinking: None,
                    images: Vec::new(),
                    tool_calls: resp.tool_calls.clone(),
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    tool_paths: Vec::new(),
                    responses_output: resp.responses_output.clone(),
                    created_at: tc_time,
                });

                let mut asst_msg = crate::llm::LlmMessage::assistant(round_content);
                asst_msg.tool_calls = resp.tool_calls.clone();
                asst_msg.responses_output = resp.responses_output.clone();
                messages.push(asst_msg);

                for call in &resp.tool_calls {
                    total_tool_calls += 1;
                    self.publish_event(
                        &agent.id,
                        events,
                        RuntimeEvent::ToolStart {
                            session_id: session.id.clone(),
                            call_id: call.id.clone(),
                            name: call.name.clone(),
                            arguments: call.arguments.clone(),
                        },
                    );
                    let out = if seen_names.contains(&call.name) {
                        self.dispatch_tool(
                            agent,
                            session,
                            call,
                            &base_cwd,
                            events.clone(),
                            cancel_rx,
                            0,
                            &crate::runtime::engine::CollabTrace::default(),
                        )
                        .await
                    } else {
                        ToolExecutionOutput::err(format!(
                            "工具 `{}` 不在轻量快通道允许范围内",
                            call.name
                        ))
                    };
                    if !out.ok {
                        total_tool_errors += 1;
                    }
                    self.publish_event(
                        &agent.id,
                        events,
                        RuntimeEvent::ToolResult {
                            session_id: session.id.clone(),
                            call_id: call.id.clone(),
                            name: call.name.clone(),
                            ok: out.ok,
                            output: out.content.clone(),
                            tool_path: out.tool_path.clone(),
                        },
                    );
                    let tr_time = Utc::now();
                    let tr_seq = self.archive.append(&NewHistoryEntry {
                        agent_id: &agent.id,
                        session_id: &session.id,
                        session_kind: session.kind,
                        role: MessageRole::Tool,
                        content: &out.content,
                        thinking: None,
                        tool_calls: &[],
                        tool_call_id: Some(&call.id),
                        tool_name: Some(&call.name),
                        tool_path: out.tool_path.as_deref(),
                        created_at: tr_time,
                    })?;
                    oob_entries.push(SessionEntry {
                        seq: tr_seq,
                        role: MessageRole::Tool,
                        content: out.content.clone(),
                        thinking: None,
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: Some(call.id.clone()),
                        tool_name: Some(call.name.clone()),
                        tool_path: out.tool_path.clone(),
                        tool_paths: Vec::new(),
                        responses_output: Vec::new(),
                        created_at: tr_time,
                    });
                    messages.push(crate::llm::LlmMessage::tool_result(
                        call.id.clone(),
                        out.content,
                    ));
                }
                continue;
            }

            if round_content.trim().is_empty() && !resp.content.trim().is_empty() {
                round_content = resp.content.clone();
                if !emitted_start {
                    emitted_start = true;
                    let user_seq = self.archive.append(&NewHistoryEntry {
                        agent_id: &agent.id,
                        session_id: &session.id,
                        session_kind: session.kind,
                        role: MessageRole::User,
                        content: user_message,
                        thinking: None,
                        tool_calls: &[],
                        tool_call_id: None,
                        tool_name: None,
                        tool_path: None,
                        created_at: user_time,
                    })?;
                    user_seq_opt = Some(user_seq);
                    oob_entries.push(SessionEntry {
                        seq: user_seq,
                        role: MessageRole::User,
                        content: user_message.to_owned(),
                        thinking: None,
                        images: Vec::new(),
                        tool_calls: Vec::new(),
                        tool_call_id: None,
                        tool_name: None,
                        tool_path: None,
                        tool_paths: Vec::new(),
                        responses_output: Vec::new(),
                        created_at: user_time,
                    });
                    self.publish_event(
                        &agent.id,
                        events,
                        RuntimeEvent::TurnStart {
                            agent_id: agent.id.clone(),
                            session_id: session.id.clone(),
                            user_seq,
                        },
                    );
                }
                self.publish_event(
                    &agent.id,
                    events,
                    RuntimeEvent::ContentDelta {
                        session_id: session.id.clone(),
                        delta: round_content.clone(),
                    },
                );
            }
            final_content = round_content;
            break;
        }

        if final_content.trim().is_empty() {
            if !emitted_start {
                return Ok(None);
            }
            final_content = "已查询完毕，如需进一步操作随时说~".to_owned();
        }

        if user_seq_opt.is_none() {
            let user_seq = self.archive.append(&NewHistoryEntry {
                agent_id: &agent.id,
                session_id: &session.id,
                session_kind: session.kind,
                role: MessageRole::User,
                content: user_message,
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: user_time,
            })?;
            oob_entries.push(SessionEntry {
                seq: user_seq,
                role: MessageRole::User,
                content: user_message.to_owned(),
                thinking: None,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                tool_paths: Vec::new(),
                responses_output: Vec::new(),
                created_at: user_time,
            });
        }

        let assistant_time = Utc::now();
        let assistant_seq = self.archive.append(&NewHistoryEntry {
            agent_id: &agent.id,
            session_id: &session.id,
            session_kind: session.kind,
            role: MessageRole::Assistant,
            content: &final_content,
            thinking: None,
            tool_calls: &[],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            created_at: assistant_time,
        })?;
        oob_entries.push(SessionEntry {
            seq: assistant_seq,
            role: MessageRole::Assistant,
            content: final_content.clone(),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: assistant_time,
        });
        let _ = self
            .sessions
            .append_out_of_band_entries(&agent.id, &session.id, oob_entries)
            .await;

        let _ = self.archive.record_event(
            &agent.id,
            &session.id,
            "intent_routed",
            &json!({
                "route": decision.route.as_str(),
                "engine_tier": decision.engine_tier.as_str(),
                "source": "jev_fast_tool_api",
                "confidence": decision.engine_tier_confidence,
                "model": fast_tool_model,
                "tool_calls": total_tool_calls,
                "latency_ms": turn_started_at.elapsed().as_millis() as u64,
            }),
        );
        let _ = self.archive.record_kernel_metric(&NewKernelMetric {
            agent_id: &agent.id,
            session_id: &session.id,
            session_kind: session.kind,
            engine: "api:jev-fast-tool",
            model: &fast_tool_model,
            prompt_tokens: total_prompt_tokens,
            completion_tokens: total_completion_tokens,
            cached_tokens: total_cached_tokens,
            total_ms: turn_started_at.elapsed().as_millis() as u64,
            tool_calls: total_tool_calls,
            tool_errors: total_tool_errors,
            edit_mismatches: 0,
            doom_loop_hits: 0,
            retries: 0,
            mind_recall_ms: 0,
            mind_hits: 0,
            outcome: "ok",
            error_summary: "",
        });

        self.publish_event(
            &agent.id,
            events,
            RuntimeEvent::Done {
                agent_id: agent.id.clone(),
                session_id: session.id.clone(),
                assistant_seq: Some(assistant_seq),
                content: final_content.clone(),
            },
        );

        Ok(Some(TurnOutcome {
            agent_id: agent.id.clone(),
            session_id: session.id.clone(),
            assistant_seq: Some(assistant_seq),
            content: final_content,
        }))
        })
    }

    /// - Fresh / post-rollover / expired-fallback sessions automatically receive the full
    ///   rehydration `bootstrap_prompt` (`identity + capability + scoped skills + hot memory + summary + tail`).
    /// - Real `AcpUsage` reported by the external engine is persisted on `HotSession` and emitted as `RuntimeEvent::Usage`.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_acp_session_turn(
        &self,
        agent: &AgentConfig,
        session: HotSession,
        acp_agent: &str,
        user_message: &str,
        user_images: Vec<ImageAttachment>,
        flushed_callbacks: Option<&str>,
        model_override: Option<&str>,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> Result<TurnOutcome, DomainError> {
        if let Some(outcome) = self
            .try_run_acp_chat_fast_lane(
                agent,
                &session,
                user_message,
                &user_images,
                flushed_callbacks,
                model_override,
                &events,
                cancel_rx,
            )
            .await?
        {
            return Ok(outcome);
        }
        let turn_started_at = std::time::Instant::now();
        let turn_started_ms = crate::runtime::trace::TraceCollector::now_ms();
        let user_time = Utc::now();
        let user_seq = self.archive.append(&NewHistoryEntry {
            agent_id: &agent.id,
            session_id: &session.id,
            session_kind: session.kind,
            role: MessageRole::User,
            content: user_message,
            thinking: None,
            tool_calls: &[],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            created_at: user_time,
        })?;
        let user_entry = SessionEntry {
            seq: user_seq,
            role: MessageRole::User,
            content: user_message.to_owned(),
            thinking: None,
            images: user_images.clone(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: user_time,
        };
        let session = self
            .sessions
            .append_entries(&agent.id, &session.id, vec![user_entry])
            .await?;

        self.publish_event(
            &agent.id,
            &events,
            RuntimeEvent::TurnStart {
                agent_id: agent.id.clone(),
                session_id: session.id.clone(),
                user_seq,
            },
        );

        // Parity with API `run_session_loop`: auto-manage focus on lean / `chat-*` main windows
        let target_engine = SessionEngine::Acp {
            agent_id: acp_agent.to_owned(),
        };
        let hands_device = crate::domain::agent::resolve_hands_device(
            agent.device_id.as_deref(),
            session.target_device.as_deref(),
        );
        let target_device = crate::domain::agent::resolve_acp_host_device(
            agent.device_id.as_deref(),
            session.target_device.as_deref(),
            session.acp_device.as_deref(),
        );
        let is_split_hands = target_device != hands_device;
        let engine_changed = session.engine != target_engine;
        let host_changed = session.acp_host_device != target_device;
        if engine_changed || host_changed {
            // Switching from API, another ACP engine, or another execution host:
            // release any old pooled ACP subprocess on the previous host so the new ACP
            // session starts clean and rehydrates from full cloud history + summary.
            self.close_acp_window_on_host(
                session.acp_host_device.as_deref(),
                &agent.id,
                &session.id,
            )
            .await;
            if session.acp_host_device.is_none() && target_device.is_none() {
                // Already closed local above; keep behavior identical.
            } else if target_device.is_none() {
                self.acp.close_window(&agent.id, &session.id).await;
            }
        }
        let existing_session_id = if engine_changed || host_changed {
            None
        } else {
            session.acp_session_id.clone()
        };
        let delivered_pending_seqs = session.acp_pending_sync_seqs.clone();
        let mut pending_entries: Vec<&SessionEntry> =
            if existing_session_id.is_some() && !delivered_pending_seqs.is_empty() {
                session
                    .entries
                    .iter()
                    .filter(|e| e.seq != user_seq && delivered_pending_seqs.contains(&e.seq))
                    .collect()
            } else {
                Vec::new()
            };
        pending_entries.sort_by_key(|e| e.seq);

        let mut incremental_prompt = ContextManager::build_acp_incremental_prompt_with_out_of_band(
            user_message,
            flushed_callbacks,
            &pending_entries,
        );
        // API <-> ACP live parity: hot-sync updated `GUIDE.md`, agent display name, and any
        // host-supplied constitution (`RuntimeHook::session_constitution`) into already-open
        // ACP sessions once per hash change (zero extra tokens on subsequent unchanged turns).
        let session_constitution = self.extensions.resolve_session_constitution(
            agent,
            &session.id,
            session.kind,
            &self.workspace_root,
        );
        let live_guide_bundle =
            crate::runtime::guide::build_live_guide_sync_bundle_with_constitution(
                agent,
                &self.workspace_root,
                session_constitution.as_ref(),
            );
        let live_guide_hash = live_guide_bundle.as_ref().map(|(h, _)| h.clone());
        if let Some((ref hash, ref bundle_md)) = live_guide_bundle {
            if existing_session_id.is_some()
                && session.acp_synced_guide_hash.as_deref() != Some(hash.as_str())
            {
                incremental_prompt = format!(
                    "<system-guide-sync hash=\"{hash}\">\n\
                     以下为最新生效的智能体身份、工作指南（GUIDE.md）与宪章/陪伴记忆，从本轮起立即生效并覆盖此前旧设定：\n\n\
                     {bundle_md}\n\
                     </system-guide-sync>\n\n\
                     {incremental_prompt}"
                );
            }
        }
        let mut bootstrap_prompt = self.context.build_acp_bootstrap_prompt(
            agent,
            &session,
            acp_agent,
            user_message,
            Some(user_seq),
        )?;
        let scope_ctx = Self::build_memory_scope_context(agent, &session.id);
        {
            if let Some(kb) = self.extensions.knowledge_provider() {
                if let Ok(Ok(kb_summary)) = tokio::time::timeout(
                    std::time::Duration::from_millis(250),
                    kb.mounted_collections_summary(&scope_ctx),
                )
                .await
                {
                    let trimmed = kb_summary.trim();
                    if !trimmed.is_empty() && !bootstrap_prompt.contains(trimmed) {
                        let section = format!("## Mounted Knowledge Bases\n{trimmed}");
                        if let Some(pos) = bootstrap_prompt.rfind("\n\n## User Message\n") {
                            bootstrap_prompt.insert_str(pos, &format!("\n\n{section}"));
                        } else {
                            bootstrap_prompt.push_str(&format!("\n\n{section}"));
                        }
                    }
                }
            }
        }
        // API <-> ACP 0-Token Conditional Reasoning Chain parity (`<context-route-hint>` + fast-path recall skip)
        let route_decision = if live_guide_bundle.is_some() {
            crate::runtime::guide::classify_context_route(&session, user_message)
        } else {
            None
        };
        let skip_recall_for_fast_path = route_decision
            .as_ref()
            .map(|d| d.skip_pre_turn_recall)
            .unwrap_or(false);
        if let Some(ref decision) = route_decision {
            incremental_prompt.push_str(&format!("\n\n{}", decision.hint_xml));
            bootstrap_prompt.push_str(&format!("\n\n{}", decision.hint_xml));
        }
        let mut mind_recall_ms: u64 = 0;
        let mut mind_hits: usize = 0;
        if !skip_recall_for_fast_path
            && matches!(session.kind, SessionKind::Main | SessionKind::Background)
            && !user_message.trim().is_empty()
        {
            let (recall_opt, elapsed_ms, hits) = self
                .load_pre_turn_recall_with_stats(agent, &scope_ctx, user_message)
                .await;
            mind_recall_ms = elapsed_ms;
            mind_hits = hits;
            if let Some(ref recall_tail) = recall_opt {
                incremental_prompt.push_str(&format!("\n\n{recall_tail}"));
                bootstrap_prompt.push_str(&format!("\n\n{recall_tail}"));
            }
        }
        let hub_brain = if agent.is_hub {
            HubBrainRole::from_session_id(&session.id)
        } else {
            None
        };
        let hub_fork_role = if agent.is_hub && session.kind == SessionKind::Fork {
            HubForkRole::from_capability(session.capability.as_deref())
        } else {
            None
        };
        let is_hub_main_session = agent.is_hub && session.kind == SessionKind::Main;
        let workspace_read_only = is_hub_main_session
            || matches!(hub_brain, Some(HubBrainRole::Ops))
            || hub_fork_role.is_some_and(HubForkRole::denies_workspace_fs_write);
        if is_hub_main_session {
            incremental_prompt.push_str(
                "\n\n<hub-main-guard>\n\
                 You are running in intelligence-hub main session (local workspace write/shell disabled). \
                 Read-only inspection and Astmora MCP orchestration are allowed. \
                 For installed Workbench Apps (such as `mijia-home` smart home, `ops-studio`, `astmora-studio`), call them DIRECTLY via \
                 `mcp_call(action=\"call_host\", tool_name=\"app_call\", arguments={\"action\":\"list\"|\"methods\"|\"call\", ...})` without spawning a fork or bash! \
                 For code/shell/multi-step work, launch quick work via `session_open` or delegate specialist tasks via `mcp_call(action=\"call_host\", tool_name=\"hub_orchestrate\"|\"hub_queue\")`.\n\
                 </hub-main-guard>",
            );
        }
        let acp_images: Vec<AcpPromptBlock> = user_images
            .into_iter()
            .map(|img| AcpPromptBlock::Image {
                mime_type: img.mime_type,
                data_base64: img.data_base64,
            })
            .collect();
        let cwd = if is_split_hands {
            if target_device.is_none() {
                self.acp_remote_scratch_dir()
            } else {
                std::path::PathBuf::new()
            }
        } else if target_device.is_some() {
            // For remote ACP, pass the agent's bound remote working directory verbatim (do not
            // check `is_dir()` on the local host), or empty so the remote node uses its own default.
            agent
                .workspace
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(std::path::PathBuf::from)
                .unwrap_or_default()
        } else {
            session
                .cwd
                .as_deref()
                .map(Path::new)
                .filter(|p| p.is_dir())
                .map(Path::to_path_buf)
                .or_else(|| {
                    agent
                        .workspace
                        .as_deref()
                        .map(|ws| {
                            let p = Path::new(ws);
                            if p.is_absolute() {
                                p.to_path_buf()
                            } else {
                                self.workspace_root.join(p)
                            }
                        })
                        .filter(|p| p.is_dir())
                })
                .or_else(|| {
                    agent
                        .owned_projects
                        .first()
                        .map(|proj| {
                            let p = Path::new(proj);
                            if p.is_absolute() {
                                p.to_path_buf()
                            } else {
                                self.workspace_root.join(p)
                            }
                        })
                        .filter(|p| p.is_dir())
                })
                .unwrap_or_else(|| self.workspace_root.clone())
        };
        let acp_env_default_model = std::env::var(format!(
            "ASTMORA_ACP_{}_MODEL",
            acp_agent.to_ascii_uppercase().replace('-', "_")
        ))
        .ok()
        .or_else(|| std::env::var("ASTMORA_ACP_DEFAULT_MODEL").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
        let effective_model = model_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                (session.effective_engine(&agent.engine) == target_engine)
                    .then_some(session.acp_model.as_deref())
                    .flatten()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
            })
            .or(acp_env_default_model)
            .or_else(|| {
                (agent.engine == target_engine)
                    .then_some(agent.model.as_deref())
                    .flatten()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
            });
        let effective_mode = (session.effective_engine(&agent.engine) == target_engine)
            .then_some(session.acp_mode.as_deref())
            .flatten()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let session_read_only = agent
            .permission_mode
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case("read_only"))
            || effective_mode.as_deref().is_some_and(|m| {
                matches!(
                    m.trim().to_ascii_lowercase().as_str(),
                    "read-only" | "read_only" | "readonly" | "plan"
                )
            });
        let mcp_servers = self.resolve_acp_mcp_servers_for_turn(
            &agent.id,
            &session.id,
            HubForkRole::plugin_capability(session.capability.as_deref()),
            is_split_hands,
            hands_device.as_deref(),
            session_read_only,
        );

        let acp_stats = Arc::new(Mutex::new(AcpTurnStats::default()));
        let acp_model_fallback = effective_model
            .clone()
            .unwrap_or_else(|| acp_agent.to_owned());
        let engine_label = format!("acp:{acp_agent}");
        let (acp_tx, fwd) =
            self.spawn_acp_event_bridge(&agent.id, &session.id, events.clone(), acp_stats.clone());
        let extra_writable_roots = if target_device.is_none()
            && !is_split_hands
            && !session_read_only
            && !workspace_read_only
        {
            self.security_policy().extra_writable_roots
        } else {
            Vec::new()
        };
        let acp_request = AcpTurnRequest {
            agent_id: agent.id.clone(),
            window_id: session.id.clone(),
            acp_agent: acp_agent.to_owned(),
            cwd,
            prompt: incremental_prompt,
            bootstrap_prompt: Some(bootstrap_prompt),
            images: acp_images,
            existing_session_id,
            read_only: session_read_only,
            workspace_read_only,
            remote_hands_only: is_split_hands,
            acp_mode: effective_mode,
            acp_model: effective_model,
            mcp_servers,
            extra_writable_roots,
        };
        let outcome = match target_device.as_deref() {
            Some(device_id) => match self.extensions.remote_acp_executor() {
                Some(remote_acp) => remote_acp
                    .run_turn(device_id, acp_request, Some(acp_tx), Some(cancel_rx))
                    .await
                    .map_err(|e| DomainError::Storage(format!("remote acp turn failed: {e}"))),
                None => {
                    drop(acp_tx);
                    Err(DomainError::Storage(format!(
                        "session is bound to device '{device_id}', but no remote ACP executor is configured"
                    )))
                }
            },
            None => self
                .acp
                .run_turn(acp_request, Some(acp_tx), Some(cancel_rx))
                .await
                .map_err(|e| DomainError::Storage(format!("acp turn failed: {e}"))),
        };
        let _ = fwd.await;
        let outcome = match outcome {
            Ok(o) => o,
            Err(err) => {
                let stats_snapshot = acp_stats.lock().map(|g| g.clone()).unwrap_or_default();
                let err_msg = err.to_string();
                let total_ms = turn_started_at.elapsed().as_millis() as u64;
                self.record_acp_turn_traces(
                    &agent.id,
                    &session.id,
                    acp_agent,
                    is_split_hands,
                    target_device.as_deref(),
                    hands_device.as_deref(),
                    turn_started_ms,
                    total_ms,
                    &stats_snapshot,
                    0,
                    Some(&err_msg),
                    events.as_ref(),
                );
                let _ = self.archive.record_kernel_metric(&NewKernelMetric {
                    agent_id: &agent.id,
                    session_id: &session.id,
                    session_kind: session.kind,
                    engine: &engine_label,
                    model: &acp_model_fallback,
                    prompt_tokens: 0,
                    completion_tokens: 0,
                    cached_tokens: 0,
                    total_ms,
                    tool_calls: stats_snapshot.tool_calls,
                    tool_errors: stats_snapshot.tool_errors,
                    edit_mismatches: stats_snapshot.edit_mismatches,
                    doom_loop_hits: 0,
                    retries: 0,
                    mind_recall_ms,
                    mind_hits,
                    outcome: classify_turn_error_outcome(&err_msg),
                    error_summary: &err_msg,
                });
                return Err(err);
            }
        };

        if let Some(ref acp_usage) = outcome.usage {
            let used = acp_usage.used_tokens.unwrap_or(0);
            self.publish_event(
                &agent.id,
                &events,
                RuntimeEvent::Usage {
                    session_id: session.id.clone(),
                    usage: TokenUsage {
                        prompt_tokens: used,
                        completion_tokens: 0,
                        total_tokens: used,
                        cached_tokens: None,
                        reasoning_tokens: None,
                    },
                },
            );
        }

        let stats_snapshot = acp_stats.lock().map(|g| g.clone()).unwrap_or_default();
        let assistant_time = Utc::now();
        let thinking = (!outcome.thinking.is_empty()).then_some(outcome.thinking.as_str());
        let (assistant_seq, _) = self
            .persist_acp_turn_entries(
                &agent.id,
                &session.id,
                session.kind,
                &stats_snapshot.recorded_tools,
                &outcome.content,
                thinking,
                assistant_time,
                true,
            )
            .await?;

        let new_acp_sid = (!outcome.session_id.trim().is_empty()).then_some(outcome.session_id);
        let used_prompt_tokens = outcome
            .usage
            .as_ref()
            .and_then(|u| u.used_tokens)
            .unwrap_or(0) as u64;
        let _ = self
            .sessions
            .set_acp_state(
                &agent.id,
                &session.id,
                Some(target_engine),
                new_acp_sid,
                outcome.usage.map(Some),
            )
            .await;
        let _ = self
            .sessions
            .set_acp_host_device(&agent.id, &session.id, target_device.clone())
            .await;
        if !delivered_pending_seqs.is_empty() {
            let _ = self
                .sessions
                .clear_acp_pending_sync_seqs(&agent.id, &session.id, &delivered_pending_seqs)
                .await;
        }
        if live_guide_hash.is_some() {
            let _ = self
                .sessions
                .set_acp_synced_guide_hash(&agent.id, &session.id, live_guide_hash)
                .await;
        }

        let recorded_model = outcome
            .current_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&acp_model_fallback);
        let total_ms = turn_started_at.elapsed().as_millis() as u64;
        self.record_acp_turn_traces(
            &agent.id,
            &session.id,
            acp_agent,
            is_split_hands,
            target_device.as_deref(),
            hands_device.as_deref(),
            turn_started_ms,
            total_ms,
            &stats_snapshot,
            used_prompt_tokens,
            None,
            events.as_ref(),
        );
        let _ = self.archive.record_kernel_metric(&NewKernelMetric {
            agent_id: &agent.id,
            session_id: &session.id,
            session_kind: session.kind,
            engine: &engine_label,
            model: recorded_model,
            prompt_tokens: used_prompt_tokens,
            completion_tokens: 0,
            cached_tokens: 0,
            total_ms,
            tool_calls: stats_snapshot.tool_calls,
            tool_errors: stats_snapshot.tool_errors,
            edit_mismatches: stats_snapshot.edit_mismatches,
            doom_loop_hits: 0,
            retries: 0,
            mind_recall_ms,
            mind_hits,
            outcome: "ok",
            error_summary: "",
        });

        self.publish_event(
            &agent.id,
            &events,
            RuntimeEvent::Done {
                agent_id: agent.id.clone(),
                session_id: session.id.clone(),
                assistant_seq: Some(assistant_seq),
                content: outcome.content.clone(),
            },
        );

        Ok(TurnOutcome {
            agent_id: agent.id.clone(),
            session_id: session.id,
            assistant_seq: Some(assistant_seq),
            content: outcome.content,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn persist_acp_turn_entries(
        &self,
        agent_id: &str,
        session_id: &str,
        session_kind: SessionKind,
        recorded_tools: &[AcpRecordedToolCall],
        content: &str,
        thinking: Option<&str>,
        assistant_time: DateTime<Utc>,
        write_hot_session: bool,
    ) -> Result<(i64, Vec<SessionEntry>), DomainError> {
        let mut used_ids: HashSet<String> = HashSet::with_capacity(recorded_tools.len());
        let mut tool_calls: Vec<crate::llm::ToolCall> = Vec::with_capacity(recorded_tools.len());
        let mut prepared_tools: Vec<(String, Option<String>, DateTime<Utc>)> =
            Vec::with_capacity(recorded_tools.len());

        for (idx, rec) in recorded_tools.iter().enumerate() {
            let trimmed_id = rec.call_id.trim();
            let mut unique_id = if trimmed_id.is_empty() || used_ids.contains(trimmed_id) {
                format!("acp-tool-{}", idx + 1)
            } else {
                trimmed_id.to_owned()
            };
            while used_ids.contains(&unique_id) {
                unique_id.push('_');
            }
            used_ids.insert(unique_id.clone());

            let clean_name = if rec.name.trim().is_empty() {
                "acp_tool".to_owned()
            } else {
                rec.name.trim().to_owned()
            };
            let tool_path = extract_acp_tool_file_path(&rec.arguments);
            let formatted_output = format_acp_tool_content(&rec.output, rec.ok);

            tool_calls.push(crate::llm::ToolCall {
                id: unique_id,
                name: clean_name,
                arguments: rec.arguments.clone(),
            });
            prepared_tools.push((formatted_output, tool_path, rec.finished_at));
        }

        let mut batch: Vec<NewHistoryEntry<'_>> = Vec::with_capacity(if tool_calls.is_empty() {
            1
        } else {
            tool_calls.len() + 2
        });
        let first_started_at = recorded_tools
            .first()
            .map(|rec| rec.started_at)
            .unwrap_or(assistant_time);

        if !tool_calls.is_empty() {
            batch.push(NewHistoryEntry {
                agent_id,
                session_id,
                session_kind,
                role: MessageRole::Assistant,
                content: "",
                thinking: None,
                tool_calls: &tool_calls,
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: first_started_at,
            });
            for (call, (out_content, tool_path, finished_at)) in
                tool_calls.iter().zip(prepared_tools.iter())
            {
                batch.push(NewHistoryEntry {
                    agent_id,
                    session_id,
                    session_kind,
                    role: MessageRole::Tool,
                    content: out_content,
                    thinking: None,
                    tool_calls: &[],
                    tool_call_id: Some(&call.id),
                    tool_name: Some(&call.name),
                    tool_path: tool_path.as_deref(),
                    created_at: *finished_at,
                });
            }
        }
        batch.push(NewHistoryEntry {
            agent_id,
            session_id,
            session_kind,
            role: MessageRole::Assistant,
            content,
            thinking,
            tool_calls: &[],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            created_at: assistant_time,
        });

        let seqs = self.archive.append_batch(&batch)?;
        let assistant_seq = *seqs.last().unwrap_or(&0);
        let mut seq_iter = seqs.into_iter();
        let mut hot_entries = Vec::with_capacity(batch.len());

        if !tool_calls.is_empty() {
            let calls_seq = seq_iter.next().unwrap_or(0);
            hot_entries.push(SessionEntry {
                seq: calls_seq,
                role: MessageRole::Assistant,
                content: String::new(),
                thinking: None,
                images: Vec::new(),
                tool_calls: tool_calls.clone(),
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                tool_paths: Vec::new(),
                responses_output: Vec::new(),
                created_at: first_started_at,
            });
            for (call, (out_content, tool_path, finished_at)) in
                tool_calls.into_iter().zip(prepared_tools.into_iter())
            {
                let tool_seq = seq_iter.next().unwrap_or(0);
                let tool_paths = tool_path.iter().cloned().collect();
                hot_entries.push(SessionEntry {
                    seq: tool_seq,
                    role: MessageRole::Tool,
                    content: out_content,
                    thinking: None,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: Some(call.id),
                    tool_name: Some(call.name),
                    tool_path,
                    tool_paths,
                    responses_output: Vec::new(),
                    created_at: finished_at,
                });
            }
        }
        let final_seq = seq_iter.next().unwrap_or(assistant_seq);
        hot_entries.push(SessionEntry {
            seq: final_seq,
            role: MessageRole::Assistant,
            content: content.to_owned(),
            thinking: thinking.map(ToOwned::to_owned),
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: assistant_time,
        });

        if write_hot_session {
            self.sessions
                .append_entries(agent_id, session_id, hot_entries.clone())
                .await?;
        }

        Ok((assistant_seq, hot_entries))
    }

    fn spawn_acp_event_bridge(
        &self,
        agent_id: &str,
        session_id: &str,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
        stats: Arc<Mutex<AcpTurnStats>>,
    ) -> (mpsc::UnboundedSender<AcpEvent>, tokio::task::JoinHandle<()>) {
        let (acp_tx, mut acp_rx) = mpsc::unbounded_channel::<AcpEvent>();
        let fwd_bus = self.events_bus();
        let fwd_agent_id = agent_id.to_owned();
        let fwd_sid = session_id.to_owned();
        let fwd = tokio::spawn(async move {
            while let Some(ev) = acp_rx.recv().await {
                let runtime_ev = match ev {
                    AcpEvent::ThinkingDelta(delta) => RuntimeEvent::ThinkingDelta {
                        session_id: fwd_sid.clone(),
                        delta,
                    },
                    AcpEvent::AnswerDelta(delta) => RuntimeEvent::ContentDelta {
                        session_id: fwd_sid.clone(),
                        delta,
                    },
                    AcpEvent::ToolStarted {
                        call_id,
                        name,
                        detail,
                        arguments,
                    } => {
                        if let Ok(mut guard) = stats.lock() {
                            let now = Utc::now();
                            let trimmed_id = call_id.trim();
                            if !trimmed_id.is_empty() {
                                if let Some(existing) = guard
                                    .recorded_tools
                                    .iter_mut()
                                    .rev()
                                    .find(|t| t.call_id == trimmed_id)
                                {
                                    if !name.trim().is_empty()
                                        && (existing.name.trim().is_empty()
                                            || existing.name == "acp_tool")
                                    {
                                        existing.name = name.clone();
                                    }
                                    if existing.detail.trim().is_empty()
                                        && !detail.trim().is_empty()
                                    {
                                        existing.detail = detail.clone();
                                    }
                                    if existing.arguments == Value::Null
                                        || existing.arguments == json!({})
                                    {
                                        if !arguments.is_null() {
                                            existing.arguments = arguments.clone();
                                        }
                                    }
                                } else {
                                    guard.recorded_tools.push(AcpRecordedToolCall {
                                        call_id: trimmed_id.to_owned(),
                                        name: name.clone(),
                                        detail,
                                        arguments: arguments.clone(),
                                        output: String::new(),
                                        ok: true,
                                        finished: false,
                                        started_at: now,
                                        finished_at: now,
                                    });
                                }
                            } else {
                                let fallback_id =
                                    format!("acp-tool-{}", guard.recorded_tools.len() + 1);
                                guard.recorded_tools.push(AcpRecordedToolCall {
                                    call_id: fallback_id,
                                    name: name.clone(),
                                    detail,
                                    arguments: arguments.clone(),
                                    output: String::new(),
                                    ok: true,
                                    finished: false,
                                    started_at: now,
                                    finished_at: now,
                                });
                            }
                        }
                        RuntimeEvent::ToolStart {
                            session_id: fwd_sid.clone(),
                            call_id,
                            name,
                            arguments,
                        }
                    }
                    AcpEvent::ToolFinished {
                        call_id,
                        name,
                        detail,
                        output,
                        ok,
                    } => {
                        if let Ok(mut guard) = stats.lock() {
                            guard.tool_calls += 1;
                            if !ok {
                                guard.tool_errors += 1;
                                let lower_name = name.to_ascii_lowercase();
                                if matches!(
                                    lower_name.as_str(),
                                    "edit" | "apply_patch" | "multiedit" | "str_replace_editor"
                                ) {
                                    guard.edit_mismatches += 1;
                                }
                            }
                            let now = Utc::now();
                            let trimmed_id = call_id.trim();
                            let matched_idx = if !trimmed_id.is_empty() {
                                guard
                                    .recorded_tools
                                    .iter()
                                    .rposition(|t| t.call_id == trimmed_id)
                            } else {
                                guard
                                    .recorded_tools
                                    .iter()
                                    .rposition(|t| !t.finished && t.name == name)
                            };
                            if let Some(idx) = matched_idx {
                                let rec = &mut guard.recorded_tools[idx];
                                if !name.trim().is_empty()
                                    && (rec.name.trim().is_empty() || rec.name == "acp_tool")
                                {
                                    rec.name = name.clone();
                                }
                                if rec.detail.trim().is_empty() && !detail.trim().is_empty() {
                                    rec.detail = detail.clone();
                                }
                                rec.output = output.clone();
                                rec.ok = ok;
                                rec.finished = true;
                                rec.finished_at = now;
                            } else {
                                let effective_id = if trimmed_id.is_empty() {
                                    format!("acp-tool-{}", guard.recorded_tools.len() + 1)
                                } else {
                                    trimmed_id.to_owned()
                                };
                                guard.recorded_tools.push(AcpRecordedToolCall {
                                    call_id: effective_id,
                                    name: name.clone(),
                                    detail,
                                    arguments: json!({}),
                                    output: output.clone(),
                                    ok,
                                    finished: true,
                                    started_at: now,
                                    finished_at: now,
                                });
                            }
                        }
                        RuntimeEvent::ToolResult {
                            session_id: fwd_sid.clone(),
                            call_id,
                            name,
                            ok,
                            output,
                            tool_path: None,
                        }
                    }
                };
                super::engine::emit_with_bus(&fwd_bus, &fwd_agent_id, &events, runtime_ev);
            }
        });
        (acp_tx, fwd)
    }

    /// Resolve enabled MCP servers (both `HTTP` and `Stdio`) registered via
    /// `capability_forge(connect_mcp)` that apply either globally (`plugin_id = None`) or
    /// specifically to the single mounted capability window, plus the built-in `astmora-core`
    /// loopback HTTP MCP bridge when configured.
    /// Record `Turn` and per-tool `ToolExec` trace spans for ACP turns (both together and
    /// Brain/Hands split modes) so `GET /api/runtime/session-traces` has full parity with API turns.
    #[allow(clippy::too_many_arguments)]
    fn record_acp_turn_traces(
        &self,
        agent_id: &str,
        session_id: &str,
        acp_agent: &str,
        is_split_hands: bool,
        acp_host_device: Option<&str>,
        hands_device: Option<&str>,
        turn_started_ms: i64,
        turn_duration_ms: u64,
        stats: &AcpTurnStats,
        used_tokens: u64,
        error: Option<&str>,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) {
        use crate::domain::{TraceSpanKind, TraceSpanStatus};
        use crate::runtime::trace::{
            classify_raw_tool_error_code, summarize_tool_args_json, summarize_tool_output_json,
            TraceCollector,
        };

        let trace_id = format!("tr_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let tracer = TraceCollector::new(
            self.archive.clone(),
            self.events_bus(),
            agent_id,
            session_id,
            trace_id,
        );
        let turn_span_id = TraceCollector::new_span_id();
        for (idx, tool) in stats.recorded_tools.iter().enumerate() {
            let started_ms = tool.started_at.timestamp_millis();
            let dur_ms = (tool.finished_at - tool.started_at)
                .num_milliseconds()
                .max(0) as u64;
            let span_name = format_acp_trace_tool_name(&tool.name, &tool.arguments);
            let err_code = classify_raw_tool_error_code(&span_name, tool.ok, &tool.output);
            let tool_path = extract_acp_tool_file_path(&tool.arguments);
            let status = if tool.ok {
                TraceSpanStatus::Ok
            } else {
                TraceSpanStatus::Error
            };
            tracer.record_span(
                events,
                None,
                Some(&turn_span_id),
                idx + 1,
                TraceSpanKind::ToolExec,
                &span_name,
                status,
                started_ms,
                dur_ms,
                err_code,
                summarize_tool_args_json(&tool.arguments),
                summarize_tool_output_json(tool.ok, &tool.output, tool_path.as_deref(), err_code),
                json!({
                    "engine": format!("acp:{acp_agent}"),
                    "is_split_hands": is_split_hands,
                    "acp_host": acp_host_device.unwrap_or("local"),
                    "hands_device": hands_device.unwrap_or("local"),
                }),
            );
        }
        let turn_status = if error.is_some() {
            TraceSpanStatus::Error
        } else {
            TraceSpanStatus::Ok
        };
        let err_code = error.map(classify_turn_error_outcome).unwrap_or("");
        tracer.record_span(
            events,
            Some(&turn_span_id),
            None,
            0,
            TraceSpanKind::Turn,
            &format!("acp:{acp_agent}"),
            turn_status,
            turn_started_ms,
            turn_duration_ms,
            err_code,
            json!({
                "acp_agent": acp_agent,
                "is_split_hands": is_split_hands,
            }),
            json!({
                "ok": error.is_none(),
                "error": error.map(|s| s.chars().take(240).collect::<String>()),
            }),
            json!({
                "engine": format!("acp:{acp_agent}"),
                "is_split_hands": is_split_hands,
                "acp_host": acp_host_device.unwrap_or("local"),
                "hands_device": hands_device.unwrap_or("local"),
                "tool_calls": stats.tool_calls,
                "tool_errors": stats.tool_errors,
                "used_tokens": used_tokens,
            }),
        );
    }

    /// Latest on-disk `AgentConfig` for `snapshot.id`, falling back to the session snapshot
        /// when the file is missing or unreadable. Fork execution must not run against the
        /// config captured when the parent session was created: `has_plugin` (and therefore
        /// plugin credential authorization) reads only the in-memory `plugins` list.
    fn fresh_agent(&self, snapshot: &AgentConfig) -> AgentConfig {
        self.agents.get(&snapshot.id).unwrap_or_else(|_| snapshot.clone())
    }

    fn acp_remote_scratch_dir(&self) -> std::path::PathBuf {
        let dir = self.agents.paths().data_dir().join("acp-remote-scratch");
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn resolve_acp_mcp_servers(
        &self,
        agent_id: &str,
        capability: Option<&str>,
    ) -> Vec<AcpMcpServer> {
        self.resolve_acp_mcp_servers_for_turn(
            agent_id,
            MAIN_SESSION_ID,
            capability,
            false,
            None,
            false,
        )
    }

    pub(super) fn resolve_acp_mcp_servers_for_turn(
        &self,
        agent_id: &str,
        session_id: &str,
        _capability: Option<&str>,
        is_split_hands: bool,
        hands_device: Option<&str>,
        read_only: bool,
    ) -> Vec<AcpMcpServer> {
        // One server: the hands host. Plugin processes start there on the first
        // `mcp_call` list_tools/call_tool, scoped by the session capability.
        let Some((base_url, token)) = self.mcp_bridge_config() else {
            return Vec::new();
        };
        let session_q = pct_encode_query(session_id);
        let mut url = if is_split_hands {
            let hands_param = hands_device.unwrap_or(crate::domain::LOCAL_ACP_DEVICE_SENTINEL);
            format!(
                "{base_url}/api/mcp/{agent_id}?session={session_q}&hands={}",
                pct_encode_query(&hands_param)
            )
        } else {
            format!("{base_url}/api/mcp/{agent_id}?session={session_q}")
        };
        if read_only {
            url.push_str("&ro=1");
        }
        vec![AcpMcpServer::http("astmora-core", url, Some(token))]
    }
}

fn cap_acp_tool_output(raw: &str, max_chars: usize) -> String {
    if raw.chars().count() <= max_chars {
        return raw.to_owned();
    }
    let mut out: String = raw.chars().take(max_chars).collect();
    out.push('…');
    out
}

fn format_acp_tool_content(raw_output: &str, ok: bool) -> String {
    let capped = cap_acp_tool_output(raw_output, MAX_PERSISTED_ACP_TOOL_OUTPUT_CHARS);
    if ok {
        return capped;
    }
    if let Ok(parsed) = serde_json::from_str::<Value>(&capped) {
        if parsed.get("ok").and_then(Value::as_bool) == Some(false) {
            return capped;
        }
    }
    json!({ "ok": false, "error": capped }).to_string()
}

fn format_acp_trace_tool_name(raw_name: &str, arguments: &Value) -> String {
    let trimmed = raw_name.trim();
    if trimmed.is_empty() {
        return "acp_tool".to_owned();
    }
    if trimmed.ends_with("mcp_call") {
        let action = arguments
            .get("action")
            .or_else(|| arguments.get("arguments").and_then(|a| a.get("action")))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(act) = action {
            return format!("mcp_call:{act}");
        }
    }
    trimmed.to_owned()
}

fn extract_acp_tool_file_path(arguments: &Value) -> Option<String> {
    arguments
        .get("path")
        .or_else(|| arguments.get("file_path"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn pct_encode_query(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{:02X}", byte)),
        }
    }
    out
}

fn contains_ascii_token(haystack_lower: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return false;
    }
    let bytes = haystack_lower.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = haystack_lower[start..].find(needle_lower) {
        let pos = start + rel;
        let before_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
        let after = pos + needle_lower.len();
        let after_ok = after >= bytes.len() || !bytes[after].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = pos + needle_lower.len().max(1);
    }
    false
}

fn user_explicitly_requested_acp(
    parent: &HotSession,
    requested_id: &str,
    canonical_id: Option<&str>,
) -> bool {
    let Some(last_user) = parent
        .entries
        .iter()
        .rev()
        .find(|entry| entry.role == MessageRole::User)
    else {
        return false;
    };
    let lower = last_user.content.to_ascii_lowercase();
    if lower.contains("acp:") || contains_ascii_token(&lower, "acp") {
        return true;
    }
    let req_lower = requested_id.to_ascii_lowercase();
    if contains_ascii_token(&lower, &req_lower) {
        return true;
    }
    if let Some((prefix, _)) = req_lower.split_once('-') {
        if contains_ascii_token(&lower, prefix) {
            return true;
        }
    }
    canonical_id.is_some_and(|cid| contains_ascii_token(&lower, &cid.to_ascii_lowercase()))
}

fn truncate_cold_summary(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_owned();
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = trimmed.chars().take(keep).collect();
    out.push_str("...");
    out
}

fn build_cold_hydrated_context(
    rows: &[HistoryRow],
    recorded_summary: Option<&str>,
) -> (Option<String>, Vec<SessionEntry>) {
    const SNIPPET_MAX_CHARS: usize = 180;

    let clean: Vec<&HistoryRow> = rows
        .iter()
        .filter(|r| {
            !r.content.trim().is_empty()
                && (r.role == "user" || (r.role == "assistant" && r.tool_calls.is_empty()))
        })
        .collect();

    let tail_start = clean.len().saturating_sub(COLD_ARCHIVE_HYDRATE_TAIL_ROWS);
    let tail_entries: Vec<SessionEntry> = clean[tail_start..]
        .iter()
        .map(|r| SessionEntry {
            seq: r.seq,
            role: if r.role == "user" {
                MessageRole::User
            } else {
                MessageRole::Assistant
            },
            content: r.content.clone(),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: r.created_at,
        })
        .collect();

    let mut summary_parts: Vec<String> = Vec::new();
    if let Some(rec) = recorded_summary.map(str::trim).filter(|s| !s.is_empty()) {
        summary_parts.push(rec.to_owned());
    }
    if tail_start > 0 {
        let mut digest_lines = Vec::new();
        for r in &clean[..tail_start] {
            let single_line = r.content.split_whitespace().collect::<Vec<_>>().join(" ");
            let snippet = truncate_cold_summary(&single_line, SNIPPET_MAX_CHARS);
            digest_lines.push(format!("[{}]: {}", r.role, snippet));
        }
        if !digest_lines.is_empty() {
            summary_parts.push(format!("早期对话摘要:\n{}", digest_lines.join("\n")));
        }
    }

    let summary_opt = if summary_parts.is_empty() {
        None
    } else {
        Some(truncate_cold_summary(
            &summary_parts.join("\n\n"),
            COLD_ARCHIVE_SUMMARY_MAX_CHARS,
        ))
    };

    (summary_opt, tail_entries)
}

/// Build a zero-diagnosis handoff note for a read_only-degraded fork, so the next writable
/// window can replay the patch spec directly instead of re-running the whole recon round.
pub(super) fn format_read_only_handoff_note(
    fork_sid: &str,
    goal: &str,
    worktree_path: Option<&std::path::Path>,
    cwd_fallback: &std::path::Path,
    summary_anchors: &str,
) -> String {
    let mut note = String::new();
    note.push_str(&format!("# [read_only 降级接力单 {fork_sid}]\n"));
    note.push_str(
        "## 状态：本 fork 写侧通道被 read_only 闸门拦截（write/edit/apply_patch/bash 写命令全拒），零源码落盘。\n",
    );
    note.push_str(&format!(
        "## 施工路径（零诊断成本，可直放补丁）\n{}\n",
        worktree_path
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| cwd_fallback.display().to_string())
    ));
    note.push_str("## 补丁规格（goal 原文，勿重侦察）\n");
    note.push_str(goal.trim());
    note.push('\n');
    if !summary_anchors.trim().is_empty() {
        note.push_str("## 已核验锚点（本轮只读侦察提炼）\n");
        note.push_str(summary_anchors.trim());
        note.push('\n');
    }
    note.push_str(
        "## 指引：下一读写窗口直接在上述路径重放本规格施工（勿整轮重派重诊断），完成后回写本接力单状态。\n",
    );
    note
}

/// Extract kernel-verified execution facts (modified file paths + bash commands with
/// ok/exit status and output tails) from a completed Fork's own session entries
/// (`seq > pre_run_max_seq`). Attached to synchronous `session_open` results so the
/// parent Hub main session can verify ground truth without spending extra tool rounds
/// re-reading every edited file.
fn collect_fork_verified_evidence(
    entries: &[crate::domain::SessionEntry],
    pre_run_max_seq: i64,
) -> Option<Value> {
    let mut call_meta: HashMap<String, (String, String)> = HashMap::new();
    let mut modified_files: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut commands: Vec<Value> = Vec::new();
    let mut tool_calls_count: usize = 0;
    let mut tool_errors_count: usize = 0;

    for e in entries.iter().filter(|e| e.seq > pre_run_max_seq) {
        if e.role == MessageRole::Assistant {
            for tc in &e.tool_calls {
                let preview = if tc.name == "bash" {
                    tc.arguments
                        .get("command")
                        .and_then(Value::as_str)
                        .map(|c| {
                            let one = c.replace('\n', " ");
                            let mut it = one.chars();
                            let head: String = it.by_ref().take(140).collect();
                            if it.next().is_some() {
                                format!("{head}…")
                            } else {
                                head
                            }
                        })
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                call_meta.insert(tc.id.clone(), (tc.name.clone(), preview));
            }
            continue;
        }
        if e.role != MessageRole::Tool {
            continue;
        }
        tool_calls_count += 1;
        let meta = e.tool_call_id.as_deref().and_then(|id| call_meta.get(id));
        let tname = e
            .tool_name
            .as_deref()
            .or_else(|| meta.map(|(n, _)| n.as_str()))
            .unwrap_or("");
        let trimmed = e.content.trim();
        let is_err = trimmed.starts_with("error:")
            || trimmed.starts_with("Error:")
            || trimmed.contains("\"ok\":false")
            || trimmed.contains("\"ok\": false")
            || (tname == "bash"
                && trimmed.contains("exit_code=")
                && !trimmed.contains("exit_code=0")
                && !trimmed.contains("exit_code: 0"));
        if is_err {
            tool_errors_count += 1;
        }
        if matches!(tname, "write" | "edit" | "apply_patch") && !is_err {
            if let Some(p) = e.tool_path.as_deref().filter(|s| !s.trim().is_empty()) {
                modified_files.insert(p.to_owned());
            }
            for p in &e.tool_paths {
                if !p.trim().is_empty() {
                    modified_files.insert(p.clone());
                }
            }
        } else if tname == "bash" {
            let cmd_preview = meta.map(|(_, p)| p.as_str()).unwrap_or("");
            let chars: Vec<char> = trimmed.chars().collect();
            let tail: String = if chars.len() > 320 {
                format!("…{}", chars[chars.len() - 320..].iter().collect::<String>())
            } else {
                trimmed.to_owned()
            };
            commands.push(json!({
                "command": cmd_preview,
                "ok": !is_err,
                "output_tail": tail,
            }));
        }
    }

    if tool_calls_count == 0 {
        return None;
    }
    if commands.len() > 4 {
        commands = commands.split_off(commands.len() - 4);
    }
    Some(json!({
        "modified_files": modified_files.into_iter().collect::<Vec<_>>(),
        "commands": commands,
        "tool_calls": tool_calls_count,
        "tool_errors": tool_errors_count,
    }))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DiffCriticVerdict {
    needs_fix: bool,
    critical_issues: Vec<String>,
    summary: String,
}

fn parse_diff_critic_verdict(raw: &str) -> Option<DiffCriticVerdict> {
    let trimmed = raw.trim();
    let candidate = if let Some(start) = trimmed.find('{') {
        if let Some(end) = trimmed.rfind('}') {
            &trimmed[start..=end]
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    let val: Value = serde_json::from_str(candidate).ok()?;
    let verdict = val
        .get("verdict")
        .and_then(Value::as_str)
        .unwrap_or("PASS")
        .trim()
        .to_ascii_uppercase();
    let critical_issues: Vec<String> = val
        .get("critical_issues")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let summary = val
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let needs_fix = verdict == "NEEDS_FIX" && !critical_issues.is_empty();
    Some(DiffCriticVerdict {
        needs_fix,
        critical_issues,
        summary,
    })
}

fn collect_diff_excerpt_for_critic(cwd: &Path, modified_files: &[String]) -> Option<String> {
    // 1. Prefer `git diff` (staged + unstaged) when running inside a Git repo/worktree.
    if let Ok(out) = std::process::Command::new("git")
        .current_dir(cwd)
        .args(["diff", "HEAD"])
        .output()
    {
        if out.status.success() {
            let txt = String::from_utf8_lossy(&out.stdout).into_owned();
            if txt.lines().count() >= 6 {
                let capped: String = txt.chars().take(12_000).collect();
                return Some(capped);
            }
        }
    }
    // 2. Fallback for non-git isolated workspaces: read up to 3 modified source files.
    let mut parts = Vec::new();
    let mut total_lines = 0usize;
    for path in modified_files.iter().take(3) {
        if let Ok(body) = std::fs::read_to_string(path) {
            total_lines += body.lines().count();
            let capped: String = body.chars().take(4_000).collect();
            parts.push(format!("=== FILE: {path} ===\n{capped}"));
        }
    }
    if total_lines >= 6 && !parts.is_empty() {
        Some(parts.join("\n\n"))
    } else {
        None
    }
}

impl Runtime {
    #[allow(clippy::too_many_arguments)]
    async fn maybe_run_independent_diff_critic(
        &self,
        agent: &AgentConfig,
        sid: &str,
        goal: &str,
        cwd: &Path,
        model_override: Option<&str>,
        pre_run_max_seq: i64,
        verified_evidence: &mut Option<Value>,
        outcome: &mut Result<String, String>,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
        collab_trace: &super::engine::CollabTrace,
    ) {
        let modified_files: Vec<String> = verified_evidence
            .as_ref()
            .and_then(|v| v.get("modified_files"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if modified_files.is_empty() {
            return;
        }
        let Some(diff_excerpt) = collect_diff_excerpt_for_critic(cwd, &modified_files) else {
            return;
        };
        let cmds_summary = verified_evidence
            .as_ref()
            .and_then(|v| v.get("commands"))
            .map(|c| c.to_string())
            .unwrap_or_else(|| "[]".to_owned());
        let model = model_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| agent.model.as_deref().map(str::trim).filter(|s| !s.is_empty()))
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| self.default_model.clone());

        let critic_system = "You are an independent, ruthless Senior Principal Code Reviewer.\n\
            Inspect ONLY the original goal, the actual code diff/files, and executed test outputs.\n\
            Return STRICT JSON only (no markdown outside JSON):\n\
            {\"verdict\":\"PASS\"|\"NEEDS_FIX\",\"critical_issues\":[\"<file:line concrete defect>\"],\"summary\":\"<1 concise sentence>\"}\n\
            Rules:\n\
            - Return NEEDS_FIX ONLY for objective correctness bugs, edge-case regressions, violated requirements, or missing critical error handling.\n\
            - NEVER return NEEDS_FIX for style, comments, naming, or subjective refactors.";
        let critic_user = format!(
            "## Goal\n{}\n\n## Modified Files & Diff\n{}\n\n## Executed Verification Commands\n{}",
            goal.trim(),
            diff_excerpt,
            cmds_summary
        );
        let req = crate::llm::CompletionRequest {
            model,
            agent_id: Some(agent.id.clone()),
            window_id: Some(format!("{sid}:critic")),
            messages: vec![
                crate::llm::LlmMessage::system(critic_system),
                crate::llm::LlmMessage::user(critic_user),
            ],
            tools: Vec::new(),
            tool_choice: None,
            reasoning_effort: Some("medium".to_owned()),
            max_output_tokens: Some(1024),
            temperature: Some(0.0),
        };
        let t0 = std::time::Instant::now();
        let critic_res = tokio::time::timeout(
            Duration::from_secs(30),
            self.llm_client.complete(req, None, Some(cancel_rx)),
        )
        .await;
        let latency_ms = t0.elapsed().as_millis() as u64;
        let Ok(Ok(resp)) = critic_res else {
            return;
        };
        let Some(verdict) = parse_diff_critic_verdict(&resp.content) else {
            return;
        };
        let mut repaired = false;
        let issues_found = verdict.critical_issues.len();
        if verdict.needs_fix {
            if let Ok(child_sess) = self.sessions.get(&agent.id, sid).await {
                let repair_prompt = format!(
                    "[Independent Diff Critic — NEEDS_FIX]\nAn independent reviewer inspected your diff and found objective defects:\n- {}\n\nFix ONLY these concrete defects now, re-run verification tests, and return your concise final summary.",
                    verdict.critical_issues.join("\n- ")
                );
                if let Ok(Ok(repaired_out)) = tokio::time::timeout(
                    Duration::from_secs(90),
                    self.run_session_loop(
                        agent,
                        child_sess,
                        &repair_prompt,
                        Vec::new(),
                        model_override,
                        events,
                        cancel_rx,
                        1,
                        collab_trace.clone(),
                    ),
                )
                .await
                {
                    repaired = true;
                    *outcome = Ok(repaired_out.content);
                    if let Ok(updated) = self.sessions.get(&agent.id, sid).await {
                        *verified_evidence =
                            collect_fork_verified_evidence(&updated.entries, pre_run_max_seq);
                    }
                }
            }
        }
        if let Some(ev) = verified_evidence.as_mut().and_then(Value::as_object_mut) {
            ev.insert(
                "diff_critic".to_owned(),
                json!({
                    "verdict": if verdict.needs_fix { "NEEDS_FIX" } else { "PASS" },
                    "repaired": repaired,
                    "issues_found": issues_found,
                    "summary": verdict.summary,
                    "latency_ms": latency_ms,
                }),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        durable_fact_prefix_hit, format_fork_callback_message_for, format_read_only_handoff_note,
        resolve_async_callback_session, ForkCleanupGuard, ForkRunRecord, ForkRunStatus,
        PendingForkCallback,
    };
    use crate::domain::{
        HotSession, SessionKind, SessionStatus, BRAIN_OPS_SESSION_ID, HUB_AGENT_ID,
        MAIN_SESSION_ID,
    };
    use chrono::Utc;

    #[tokio::test]
    async fn fork_cleanup_guard_marks_cancelled_and_closes_session_when_dropped_mid_flight() {
        let tmp = tempfile::tempdir().unwrap();
        let (runtime, _) = crate::runtime::tests::build_custom_runtime_for_test(
            &tmp,
            std::sync::Arc::new(crate::runtime::tests::ScriptedLlm::new(vec![])),
            crate::runtime::CompactPolicy::default(),
        );
        let sid = "fork-dropped01".to_owned();
        let mut child = HotSession::new_main(HUB_AGENT_ID);
        child.id = sid.clone();
        child.kind = SessionKind::Fork;
        child.parent_session_id = Some(MAIN_SESSION_ID.to_owned());
        child.status = SessionStatus::Active;
        runtime.sessions().create(&child).await.unwrap();

        runtime.forks.register_started(ForkRunRecord {
            session_id: sid.clone(),
            agent_id: HUB_AGENT_ID.to_owned(),
            parent_session_id: MAIN_SESSION_ID.to_owned(),
            engine: "api".to_owned(),
            capability: None,
            goal: "simulate parent timeout".to_owned(),
            background: false,
            keep_open: true,
            callback: false,
            status: ForkRunStatus::Running,
            started_at: Utc::now(),
            finished_at: None,
            summary: None,
            error: None,
        });

        // Drop the armed guard inside a timed-out future (simulating parent 420s timeout).
        let _ = tokio::time::timeout(std::time::Duration::from_millis(15), async {
            let _guard = ForkCleanupGuard::new(
                runtime.clone(),
                HUB_AGENT_ID,
                sid.clone(),
                true,
                false,
                None,
            );
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        })
        .await;

        let rec = runtime.forks.get(&sid).expect("fork record must exist");
        assert_eq!(rec.status, ForkRunStatus::Cancelled);
        assert!(rec.finished_at.is_some());

        // Detached async session close runs immediately on the tokio runtime.
        for _ in 0..30 {
            if let Ok(sess) = runtime.sessions().get(HUB_AGENT_ID, &sid).await {
                if sess.status == SessionStatus::Closed {
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let sess = runtime.sessions().get(HUB_AGENT_ID, &sid).await.unwrap();
        assert_eq!(sess.status, SessionStatus::Closed);
    }

    #[test]
    fn format_read_only_handoff_note_embeds_worktree_goal_and_fallback() {
        let goal = "在 worktree 中实现 fb_7a1399ac9297 三项改进：security.rs 豁免、fork.rs 接力单、worktree.rs 对账。";
        let wt = std::path::Path::new("/repo/.astmora/worktrees/fork-398580fa");
        let note = format_read_only_handoff_note("fork-398580fa", goal, Some(wt), std::path::Path::new("/fallback/cwd"), "锚点A L919-931");
        assert!(note.contains("fork-398580fa"));
        assert!(note.contains("接力单"));
        assert!(note.contains("worktrees/fork-398580fa"));
        assert!(note.contains(goal));
        assert!(note.contains("锚点A L919-931"));
        assert!(!note.contains("/fallback/cwd"));

        let note_fallback = format_read_only_handoff_note(
            "fork-x",
            goal,
            None,
            std::path::Path::new("/fallback/cwd"),
            "",
        );
        assert!(note_fallback.contains("/fallback/cwd"));
        assert!(note_fallback.contains(goal));
        assert!(!note_fallback.contains("已核验锚点"));
    }

    fn delegation_callback() -> PendingForkCallback {
        PendingForkCallback {
            session_id: "bg-test".to_owned(),
            engine: "internal".to_owned(),
            capability: None,
            from_agent_id: Some("proj-astmora".to_owned()),
            goal: "收口 Core 层".to_owned(),
            ok: true,
            summary: "已完成".to_owned(),
            finished_at: Utc::now(),
        }
    }

    #[test]
    fn resolve_async_callback_session_routes_hub_to_caller_or_main() {
        assert_eq!(
            resolve_async_callback_session(HUB_AGENT_ID, MAIN_SESSION_ID, None),
            MAIN_SESSION_ID
        );
        assert_eq!(
            resolve_async_callback_session(HUB_AGENT_ID, BRAIN_OPS_SESSION_ID, None),
            BRAIN_OPS_SESSION_ID
        );
        assert_eq!(
            resolve_async_callback_session(HUB_AGENT_ID, "bg-123", None),
            MAIN_SESSION_ID
        );
        assert_eq!(
            resolve_async_callback_session(HUB_AGENT_ID, "bg-live-a1b2c3d4", None),
            BRAIN_OPS_SESSION_ID
        );
        assert_eq!(
            resolve_async_callback_session(HUB_AGENT_ID, MAIN_SESSION_ID, Some("main")),
            MAIN_SESSION_ID
        );
        assert_eq!(
            resolve_async_callback_session(
                HUB_AGENT_ID,
                MAIN_SESSION_ID,
                Some(BRAIN_OPS_SESSION_ID),
            ),
            BRAIN_OPS_SESSION_ID
        );
        assert_eq!(
            resolve_async_callback_session(HUB_AGENT_ID, MAIN_SESSION_ID, Some("brain-dispatch")),
            MAIN_SESSION_ID
        );
        assert_eq!(
            resolve_async_callback_session("proj-myo", "chat-1", None),
            MAIN_SESSION_ID
        );
        assert_eq!(
            resolve_async_callback_session("proj-myo", BRAIN_OPS_SESSION_ID, None),
            BRAIN_OPS_SESSION_ID
        );
        assert_eq!(
            resolve_async_callback_session("proj-myo", "bg-live-deadbeef", None),
            BRAIN_OPS_SESSION_ID
        );
    }

    #[test]
    fn durable_fact_prefix_guard_rejects_semantic_lookalikes() {
        let key = "hub_queue_verify_spec";
        // Exact `[key] ` prefix -> eligible for dedupe / supersede.
        assert!(durable_fact_prefix_hit(
            key,
            "[hub_queue_verify_spec] verify_spec 必须用 tagged-enum"
        ));
        // Leading whitespace tolerated.
        assert!(durable_fact_prefix_hit(key, "  [hub_queue_verify_spec] 旧值"));
        // A different key that merely shares semantics must NEVER be superseded.
        assert!(!durable_fact_prefix_hit(
            key,
            "[hub_queue_verify_spec_schema] 另一个 key 的旧记忆"
        ));
        // Fuzzy recall hits without the prefix must never be touched.
        assert!(!durable_fact_prefix_hit(
            key,
            "hub_queue verify_spec 的 tagged-enum 契约要点（无前缀）"
        ));
        // Prefix without the trailing space separator is not the same key.
        assert!(!durable_fact_prefix_hit(key, "[hub_queue_verify_specX] 相近 key"));
        // Empty content / unrelated content.
        assert!(!durable_fact_prefix_hit(key, ""));
        assert!(!durable_fact_prefix_hit(key, "完全无关的记忆"));
    }

    #[test]
    fn fork_callback_message_main_target_omits_directive_report() {
        let batch = vec![delegation_callback()];
        let main_msg = format_fork_callback_message_for(MAIN_SESSION_ID, &batch);
        assert!(
            !main_msg.contains("directive_report"),
            "main 回调文案不得再指引 directive_report（主脑无该工具）: {main_msg}"
        );
        assert!(main_msg.contains("向主人"));

        let ops_msg = format_fork_callback_message_for(BRAIN_OPS_SESSION_ID, &batch);
        assert!(
            ops_msg.contains("directive_report"),
            "非 main（如 brain-ops）必须保留 directive_report 指引: {ops_msg}"
        );
    }

    #[test]
    fn collect_fork_verified_evidence_extracts_modified_files_and_bash_tails() {
        use super::{collect_fork_verified_evidence, MessageRole};
        use crate::domain::SessionEntry;
        use crate::llm::ToolCall;
        use serde_json::json;

        let mk_entry = |seq: i64, role: MessageRole, content: &str| SessionEntry {
            seq,
            role,
            content: content.into(),
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: Utc::now(),
        };
        let entries = vec![
            // Inherited parent entry (seq <= pre_run_max_seq = 5) must be ignored.
            SessionEntry {
                tool_name: Some("write".into()),
                tool_path: Some("/old/ignored.py".into()),
                ..mk_entry(5, MessageRole::Tool, "ok")
            },
            SessionEntry {
                tool_calls: vec![
                    ToolCall {
                        id: "c1".into(),
                        name: "edit".into(),
                        arguments: json!({"path": "/tmp/a.py"}),
                    },
                    ToolCall {
                        id: "c2".into(),
                        name: "bash".into(),
                        arguments: json!({"command": "python3 -m unittest test_suite.py"}),
                    },
                ],
                ..mk_entry(6, MessageRole::Assistant, "")
            },
            SessionEntry {
                tool_call_id: Some("c1".into()),
                tool_name: Some("edit".into()),
                tool_path: Some("/tmp/a.py".into()),
                ..mk_entry(7, MessageRole::Tool, "{\"ok\":true}")
            },
            SessionEntry {
                tool_call_id: Some("c2".into()),
                tool_name: Some("bash".into()),
                ..mk_entry(8, MessageRole::Tool, "Ran 3 tests in 0.001s\nOK")
            },
        ];
        let ev = collect_fork_verified_evidence(&entries, 5).expect("evidence");
        assert_eq!(ev["modified_files"], json!(["/tmp/a.py"]));
        assert_eq!(ev["tool_calls"], 2);
        assert_eq!(ev["tool_errors"], 0);
        assert_eq!(ev["commands"][0]["ok"], true);
        assert!(ev["commands"][0]["output_tail"]
            .as_str()
            .unwrap()
            .contains("Ran 3 tests"));
    }

    #[test]
    fn parse_diff_critic_verdict_handles_json_and_fenced_blocks() {
        use super::parse_diff_critic_verdict;

        let pass = parse_diff_critic_verdict(
            r#"{"verdict":"PASS","critical_issues":[],"summary":"All boundary checks handled."}"#,
        )
        .expect("pass verdict");
        assert!(!pass.needs_fix);
        assert!(pass.critical_issues.is_empty());

        let fix = parse_diff_critic_verdict(
            "```json\n{\"verdict\":\"NEEDS_FIX\",\"critical_issues\":[\"src/lib.rs:42 off-by-one\"],\"summary\":\"Off-by-one in cutoff\"}\n```",
        )
        .expect("fix verdict");
        assert!(fix.needs_fix);
        assert_eq!(fix.critical_issues, vec!["src/lib.rs:42 off-by-one"]);

        // NEEDS_FIX with empty issues degrades safely to no-op.
        let empty_fix = parse_diff_critic_verdict(
            r#"{"verdict":"NEEDS_FIX","critical_issues":[],"summary":"minor style"}"#,
        )
        .expect("empty fix");
        assert!(!empty_fix.needs_fix);
    }

    #[test]
    fn fork_registry_counts_only_running_forks_per_agent() {
        use super::{ForkRegistry, ForkRunRecord, ForkRunStatus};

        let reg = ForkRegistry::default();
        let now = Utc::now();
        for (sid, aid, st) in [
            ("fork-1", "proj-a", ForkRunStatus::Running),
            ("fork-2", "proj-a", ForkRunStatus::Running),
            ("fork-3", "proj-a", ForkRunStatus::Completed),
            ("fork-4", "proj-a", ForkRunStatus::Failed),
            ("fork-5", "proj-b", ForkRunStatus::Running),
        ] {
            reg.register_started(ForkRunRecord {
                session_id: sid.to_owned(),
                agent_id: aid.to_owned(),
                parent_session_id: "main".to_owned(),
                engine: "api".to_owned(),
                capability: None,
                goal: "test".to_owned(),
                background: true,
                callback: true,
                keep_open: false,
                status: st,
                summary: None,
                error: None,
                started_at: now,
                finished_at: None,
            });
        }
        assert_eq!(reg.running_count_for_agent("proj-a"), 2);
        assert_eq!(reg.running_count_for_agent("proj-b"), 1);
        assert_eq!(reg.running_count_for_agent("proj-c"), 0);
    }
}
