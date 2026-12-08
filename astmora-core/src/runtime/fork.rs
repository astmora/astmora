use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, Mutex},
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::{
    domain::{
        is_hub_mind_session_id, is_triad_session_id, validate_id, AgentConfig, DomainError,
        HistoryRow, HotSession, NewHistoryEntry, NewKernelMetric, SessionEngine, SessionEntry,
        SessionKind, SessionStatus, HUB_AGENT_ID, MAIN_SESSION_ID, MIND_TACTICAL_SESSION_ID,
    },
    llm::{
        AcpEvent, AcpMcpServer, AcpPromptBlock, AcpTurnRequest, ImageAttachment, MessageRole,
        TokenUsage,
    },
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
const DEFAULT_FORK_REUSE_MAX_ENTRIES: usize = 40;
const DEFAULT_FORK_REUSE_TTL_HOURS: i64 = 24;
const COLD_ARCHIVE_HYDRATE_TAIL_ROWS: usize = 8;
const COLD_ARCHIVE_SUMMARY_MAX_CHARS: usize = 2400;

fn fork_reuse_max_entries() -> usize {
    std::env::var("ASTMORA_FORK_REUSE_MAX_ENTRIES")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .map(|n| n.clamp(6, 200))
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
        || trimmed.starts_with("bg-")
        || trimmed.starts_with("compact-")
        || validate_id(trimmed).is_err()
    {
        return false;
    }
    trimmed.starts_with("fork-") || trimmed.starts_with("chat-")
}

#[derive(Clone, Debug)]
enum ReuseResolution {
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

type ParentKey = (String, String);

#[derive(Default)]
struct ForkRegistryState {
    records: HashMap<String, ForkRunRecord>,
    pending_callbacks: HashMap<ParentKey, Vec<PendingForkCallback>>,
    active_callback_workers: HashSet<ParentKey>,
}

/// Thread-safe registry tracking active/recent Fork sub-sessions and coalescing background
/// completion callbacks per `(agent_id, parent_session_id)`.
#[derive(Clone, Default)]
pub(super) struct ForkRegistry {
    inner: Arc<Mutex<ForkRegistryState>>,
}

impl ForkRegistry {
    pub fn register_started(&self, record: ForkRunRecord) {
        let mut guard = self.inner.lock().expect("fork registry poisoned");
        guard.records.insert(record.session_id.clone(), record);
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

/// Resolves the target session for async background delegation / collaboration
/// callbacks so `intelligence-hub/main` stays dedicated to human dialogue.
pub(super) fn resolve_async_callback_session(
    agent_id: &str,
    caller_session_id: &str,
    requested: Option<&str>,
) -> String {
    if agent_id != HUB_AGENT_ID {
        return MAIN_SESSION_ID.to_owned();
    }
    if let Some(req) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        if req == MAIN_SESSION_ID || is_hub_mind_session_id(req) {
            return req.to_owned();
        }
    }
    let caller = caller_session_id.trim();
    if is_hub_mind_session_id(caller) {
        caller.to_owned()
    } else {
        MIND_TACTICAL_SESSION_ID.to_owned()
    }
}

pub(super) fn format_fork_callback_message(batch: &[PendingForkCallback]) -> String {
    let all_delegations = !batch.is_empty() && batch.iter().all(|i| i.from_agent_id.is_some());
    let mut sections = Vec::with_capacity(batch.len() + 1);
    if all_delegations {
        sections.push(format!(
            "[Delegation Completed] 以下 {} 个后台专家委派任务已完成交付，请整合结论并推进后续编排；仅在达成重要里程碑或需主人拍板时通过 `hub_publish_user_notice`（L1/L2）简明汇报：",
            batch.len()
        ));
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
        let engine_raw = args
            .get("engine")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("api");
        let engine = match SessionEngine::parse(engine_raw) {
            Ok(eng) => eng,
            Err(err) => return ToolExecutionOutput::err(err.to_string()),
        };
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
        let keep_open = args
            .get("keep_open")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let isolate_worktree = args
            .get("worktree")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let background = args
            .get("background")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let callback = args
            .get("callback")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let capability = args
            .get("capability")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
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
                match self.worktrees.create(target_cwd, &agent.id, &sid, goal) {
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

        // Initialize the Fork window's attention focus with a concise 1-line title
        // (and auto-bind/start linked DAG node if provided).
        let focus_title = super::board_ops::compact_one_line(goal, 80);
        let _ = self.set_window_focus(
            &agent.id,
            &sid,
            &focus_title,
            None,
            dag_id.as_deref(),
            dag_node_id.as_deref(),
            events.as_ref(),
        );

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
                    )
                    .await;
            });

            return ToolExecutionOutput::ok_json(json!({
                "ok": true,
                "session_id": sid_owned,
                "engine": engine_raw,
                "capability": capability,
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
                    "Launch any remaining independent parallel forks in this batch, then end your turn cleanly without polling `session_status` or editing overlapping files. Auto-callback will resume you as soon as each fork finishes."
                } else {
                    "Use `session_status` later to inspect this fork's progress."
                },
                "message": if callback {
                    "Capability sub-session started in background; you can reply to the user now or open parallel capability windows, and its summary will automatically flow back when finished."
                } else {
                    "Capability sub-session started in background without auto-callback; use `session_status` to check progress."
                },
            }));
        }

        // Synchronous inline fork execution (blocks current main turn until finished).
        let is_acp = matches!(engine, SessionEngine::Acp { .. });
        let outcome: Result<String, String> = match engine {
            SessionEngine::Api => self
                .run_session_loop(
                    agent,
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
                    agent,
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
        };

        if keep_open {
            let _ = self.sessions.mark_closed(&agent.id, &sid).await;
        } else {
            if is_acp {
                self.acp.close_window(&agent.id, &sid).await;
            }
            let _ = self.sessions.close_and_remove(&agent.id, &sid).await;
        }
        self.cleanup_closed_session_state(&agent.id, &sid);

        let _ = self.clear_window_attention(&agent.id, &sid, events.as_ref());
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
                let _ = self.archive.record_event(
                    &agent.id,
                    &sid,
                    "session_finished",
                    &json!({ "ok": true, "background": false, "capability": capability, "summary": summary }),
                );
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
                ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "session_id": sid,
                    "engine": engine_raw,
                    "capability": capability,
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
                }))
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
                let _ = self.archive.record_event(
                    &agent.id,
                    &sid,
                    "session_finished",
                    &json!({ "ok": false, "background": false, "error": err }),
                );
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
    async fn prepare_fork_session(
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
        reuse_session_id: Option<&str>,
    ) -> Result<(HotSession, ReuseResolution, String), String> {
        let create_fresh = |resolution: ReuseResolution| async {
            let sid = format!("fork-{}", &Uuid::new_v4().simple().to_string()[..8]);
            let now = Utc::now();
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
                summary: None,
                watermark_seq: 0,
                activated_tool_groups: Vec::new(),
                entries: Vec::new(),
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
    async fn run_background_fork(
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
    ) {
        let sid = child.id.clone();
        let is_acp = matches!(engine, SessionEngine::Acp { .. });
        let outcome: Result<String, String> = match engine {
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
        };

        self.clear_cancel(&agent.id, &sid, fork_turn_id);
        let was_cancelled = *fork_cancel_rx.borrow();

        if keep_open {
            let _ = self.sessions.mark_closed(&agent.id, &sid).await;
        } else {
            if is_acp {
                self.acp.close_window(&agent.id, &sid).await;
            }
            let _ = self.sessions.close_and_remove(&agent.id, &sid).await;
        }
        self.cleanup_closed_session_state(&agent.id, &sid);

        let _ = self.clear_window_attention(&agent.id, &sid, None);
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
        let finished_at = Utc::now();
        let (ok, summary_text) = match outcome {
            Ok(mut summary) if !was_cancelled => {
                if let Some(note) = wt_note {
                    summary.push_str(&note);
                }
                if let (Some(did), Some(nid)) = (dag_id.as_deref(), dag_node_id.as_deref()) {
                    let _ = self.finish_dag_node(
                        did,
                        nid,
                        crate::domain::DagNodeStatus::Completed,
                        Some(&super::board_ops::compact_one_line(&summary, 240)),
                        None,
                    );
                }
                self.forks.mark_finished(
                    &sid,
                    ForkRunStatus::Completed,
                    Some(summary.clone()),
                    None,
                );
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
                let _ = self.archive.record_event(
                    &agent.id,
                    &sid,
                    "session_finished",
                    &json!({ "ok": false, "background": true, "cancelled": true }),
                );
                (false, msg)
            }
            Err(err) => {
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
                let status = if was_cancelled {
                    ForkRunStatus::Cancelled
                } else {
                    ForkRunStatus::Failed
                };
                self.forks
                    .mark_finished(&sid, status, None, Some(err.clone()));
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

        // Skip waking parent when the fork was explicitly cancelled or auto-callback is disabled.
        if !callback || was_cancelled {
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
            .inject_callback_batch_entry(agent_id, parent_session_id, &batch, events)
            .await?;
        Ok(Some(formatted))
    }

    async fn inject_callback_batch_entry(
        &self,
        agent_id: &str,
        parent_session_id: &str,
        batch: &[PendingForkCallback],
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<String, DomainError> {
        let session = if parent_session_id == MAIN_SESSION_ID {
            self.sessions.load_or_create_main(agent_id).await?
        } else if agent_id == HUB_AGENT_ID && is_hub_mind_session_id(parent_session_id) {
            self.sessions
                .load_or_create_hub_mind(agent_id, parent_session_id)
                .await?
        } else {
            self.sessions.get(agent_id, parent_session_id).await?
        };
        let message = format_fork_callback_message(batch);
        let now = Utc::now();
        let seq = self.archive.append(&NewHistoryEntry {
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
        })?;
        self.sessions
            .append_entries(
                agent_id,
                &session.id,
                vec![SessionEntry {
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
                }],
            )
            .await?;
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
                    .inject_callback_batch_entry(&agent.id, &parent_session_id, &batch, None)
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
            } else if agent.id == HUB_AGENT_ID && is_hub_mind_session_id(&parent_session_id) {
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
            let callback_prompt = format_fork_callback_message(&batch);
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

            let outcome = match session.effective_engine(&agent.engine) {
                SessionEngine::Acp { agent_id: acp_id } => {
                    self.run_acp_session_turn(
                        &agent,
                        session,
                        &acp_id,
                        &callback_prompt,
                        Vec::new(),
                        None,
                        None,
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
                        None,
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
                    } else if agent.id == HUB_AGENT_ID && is_hub_mind_session_id(&parent_session_id)
                    {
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
        let mcp_servers = self.resolve_acp_mcp_servers_for_turn(
            &agent.id,
            session_id,
            capability,
            is_split_hands,
            hands_device.as_deref(),
            read_only,
        );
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
            remote_hands_only: is_split_hands,
            acp_mode: acp_mode.map(ToOwned::to_owned),
            acp_model: model_override.map(ToOwned::to_owned),
            mcp_servers,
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
        let outcome = outcome?;

        let fork_stats_snapshot = fork_acp_stats.lock().map(|g| g.clone()).unwrap_or_default();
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
        let turn_started_at = std::time::Instant::now();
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

        let mut incremental_prompt =
            ContextManager::build_acp_incremental_prompt(user_message, flushed_callbacks);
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
        let mut mind_recall_ms: u64 = 0;
        let mut mind_hits: usize = 0;
        if matches!(session.kind, SessionKind::Main | SessionKind::Background)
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
        let effective_model = model_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                (session.effective_engine(&agent.engine) == target_engine)
                    .then_some(session.acp_model.as_deref())
                    .flatten()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                (agent.engine == target_engine)
                    .then_some(agent.model.as_deref())
                    .flatten()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .map(ToOwned::to_owned);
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
            || effective_mode
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case("read-only"));
        let mcp_servers = self.resolve_acp_mcp_servers_for_turn(
            &agent.id,
            &session.id,
            session.capability.as_deref(),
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
            remote_hands_only: is_split_hands,
            acp_mode: effective_mode,
            acp_model: effective_model,
            mcp_servers,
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
                let _ = self.archive.record_kernel_metric(&NewKernelMetric {
                    agent_id: &agent.id,
                    session_id: &session.id,
                    session_kind: session.kind,
                    engine: &engine_label,
                    model: &acp_model_fallback,
                    prompt_tokens: 0,
                    completion_tokens: 0,
                    cached_tokens: 0,
                    total_ms: turn_started_at.elapsed().as_millis() as u64,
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
            .set_acp_host_device(&agent.id, &session.id, target_device)
            .await;

        let recorded_model = outcome
            .current_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&acp_model_fallback);
        let _ = self.archive.record_kernel_metric(&NewKernelMetric {
            agent_id: &agent.id,
            session_id: &session.id,
            session_kind: session.kind,
            engine: &engine_label,
            model: recorded_model,
            prompt_tokens: used_prompt_tokens,
            completion_tokens: 0,
            cached_tokens: 0,
            total_ms: turn_started_at.elapsed().as_millis() as u64,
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

#[cfg(test)]
mod tests {
    use super::resolve_async_callback_session;
    use crate::domain::{HUB_AGENT_ID, MAIN_SESSION_ID, MIND_OPS_SESSION_ID, MIND_STRATEGY_SESSION_ID, MIND_TACTICAL_SESSION_ID};

    #[test]
    fn resolve_async_callback_session_routes_hub_away_from_main_by_default() {
        assert_eq!(
            resolve_async_callback_session(HUB_AGENT_ID, MAIN_SESSION_ID, None),
            MIND_TACTICAL_SESSION_ID
        );
        assert_eq!(
            resolve_async_callback_session(HUB_AGENT_ID, MIND_OPS_SESSION_ID, None),
            MIND_OPS_SESSION_ID
        );
        assert_eq!(
            resolve_async_callback_session(HUB_AGENT_ID, "bg-123", None),
            MIND_TACTICAL_SESSION_ID
        );
        assert_eq!(
            resolve_async_callback_session(HUB_AGENT_ID, MAIN_SESSION_ID, Some("main")),
            MAIN_SESSION_ID
        );
        assert_eq!(
            resolve_async_callback_session(
                HUB_AGENT_ID,
                MAIN_SESSION_ID,
                Some(MIND_STRATEGY_SESSION_ID),
            ),
            MIND_STRATEGY_SESSION_ID
        );
        assert_eq!(
            resolve_async_callback_session("proj-myo", "chat-1", None),
            MAIN_SESSION_ID
        );
    }
}
