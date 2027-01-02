use chrono::Utc;
use futures::stream::{self, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::{
    domain::{
        AgentConfig, CreateCompactTaskRequest, DomainError, EnqueueTaskOutcome, HotSession,
        HubTask, HubTaskKind, HubTaskStatus, NewHistoryEntry, SessionEngine, SessionEntry,
        SessionKind, SessionStatus, HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    llm::{CompletionRequest, MessageRole},
};

use super::{
    compact::{
        build_session_health_for_engine, build_session_health_with_budget_for_engine,
        execute_compact_apply, execute_compact_inspect, render_compact_prompt,
        CompactTaskContext, SessionHealthReport, SESSION_COMPACT_CAPABILITY_ID,
    },
    context::AssembleOptions,
    engine::Runtime,
    events::RuntimeEvent,
    tools::ToolExecutionOutput,
};

const MAX_COMPACT_ROUNDS: usize = 12;
const COMPACT_CONTINUATION_NUDGE: &str = "[System continuation] Your previous compaction step hit the output limit before completing `session_compact_apply`. Keep internal reasoning under 100 words and immediately emit ONE concise `session_compact_apply` tool call (or inspect call if still needed) now.";
/// Consecutive compaction failures required to trip the per-target circuit breaker.
const COMPACT_FAILURE_THRESHOLD: i64 = 2;
/// Cooldown window while a tripped target is excluded from auto-compaction (host + patrol).
const COMPACT_COOLDOWN_HOURS: i64 = 24;

impl Runtime {
    /// Inspect active sessions and live token watermarks across all agents (or one specific agent).
    ///
    /// Closed and retired sessions are skipped (they never need live watermark tracking or
    /// auto-compaction). Active non-`Main` sessions use lightweight token estimation instead of
    /// full prompt assembly, and `Main` budget assembly runs on blocking threads with bounded
    /// concurrency so `/api/hub/sessions` stays responsive under hundreds of historical forks.
    pub async fn inspect_sessions(
        &self,
        agent_filter: Option<&str>,
    ) -> Result<Vec<SessionHealthReport>, DomainError> {
        let agent_ids: Vec<String> = match agent_filter.map(str::trim).filter(|s| !s.is_empty()) {
            Some(aid) => {
                let _ = self.agents.get(aid)?;
                vec![aid.to_owned()]
            }
            None => self
                .agents
                .list()?
                .into_iter()
                .filter(|a| !a.is_archived())
                .map(|a| a.id)
                .collect(),
        };

        let mut results: Vec<Result<Vec<SessionHealthReport>, DomainError>> =
            stream::iter(agent_ids)
                .map(|aid| {
                    let rt = self.clone();
                    async move { rt.inspect_agent_active_sessions(&aid).await }
                })
                .buffer_unordered(4)
                .collect()
                .await;

        let mut reports = Vec::new();
        for res in results.drain(..) {
            reports.extend(res?);
        }
        Ok(reports)
    }

    async fn inspect_agent_active_sessions(
        &self,
        agent_id: &str,
    ) -> Result<Vec<SessionHealthReport>, DomainError> {
        let agent = self.agents.get(agent_id)?;
        let model_context_tokens = self.resolve_effective_context_tokens(&agent, None).await;
        let summaries = self.sessions.list(agent_id)?;
        let mut reports = Vec::new();
        for summary in summaries {
            if summary.status != SessionStatus::Active {
                // Closed and retired sessions never re-enter live inspection or auto-compaction.
                continue;
            }
            if let Ok(hot) = self.sessions.get(agent_id, &summary.id).await {
                let report = self
                    .build_inspected_session_report(&agent, hot, model_context_tokens)
                    .await?;
                reports.push(report);
            }
        }
        Ok(reports)
    }

    /// Inspect a single active session (used by targeted scheduler probes so `condition_probe`
    /// only touches `main` instead of scanning every session under an agent).
    pub async fn inspect_single_session(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<Option<SessionHealthReport>, DomainError> {
        let agent = self.agents.get(agent_id)?;
        let hot = match self.sessions.get(agent_id, session_id).await {
            Ok(s) => s,
            Err(DomainError::SessionNotFound { .. }) => return Ok(None),
            Err(err) => return Err(err),
        };
        if hot.status != SessionStatus::Active {
            return Ok(None);
        }
        let model_context_tokens = self.resolve_effective_context_tokens(&agent, None).await;
        let report = self
            .build_inspected_session_report(&agent, hot, model_context_tokens)
            .await?;
        Ok(Some(report))
    }

    async fn build_inspected_session_report(
        &self,
        agent: &AgentConfig,
        hot: HotSession,
        model_context_tokens: Option<usize>,
    ) -> Result<SessionHealthReport, DomainError> {
        let inflight = self.tasks.has_inflight_compact(&agent.id, &hot.id)?;
        let eff_engine = hot.effective_engine(&agent.engine);
        let mut fallback_policy = self.compact_policy;
        if let Some(ctx_tokens) = model_context_tokens.filter(|&n| n > 0) {
            fallback_policy.context_tokens = ctx_tokens;
        }
        if hot.kind != SessionKind::Main {
            return Ok(build_session_health_for_engine(
                &hot,
                &eff_engine,
                fallback_policy,
                inflight,
            ));
        }
        let available_acp = self.available_acp_agent_ids_for_session(agent, &hot);
        let context = self.context.clone();
        let agent_cloned = agent.clone();
        let policy = self.compact_policy;
        let report = tokio::task::spawn_blocking(move || {
            match context.inspect_budget_with_context_tokens(
                &agent_cloned,
                &hot,
                &available_acp,
                model_context_tokens,
            ) {
                Ok(budget) => build_session_health_with_budget_for_engine(
                    &hot,
                    &eff_engine,
                    policy,
                    inflight,
                    budget,
                ),
                Err(_) => {
                    build_session_health_for_engine(&hot, &eff_engine, fallback_policy, inflight)
                }
            }
        })
        .await
        .map_err(|err| DomainError::Storage(format!("session health inspection failed: {err}")))?;
        Ok(report)
    }

    async fn inspect_compact_candidate_sessions(
        &self,
    ) -> Result<Vec<SessionHealthReport>, DomainError> {
        let min_entries = self
            .compact_policy
            .keep_recent_entries
            .saturating_add(self.compact_policy.min_compactable_entries);
        let agent_ids: Vec<String> = self
            .agents
            .list()?
            .into_iter()
            .filter(|a| !a.is_archived())
            .map(|a| a.id)
            .collect();

        let results: Vec<Result<Vec<SessionHealthReport>, DomainError>> = stream::iter(agent_ids)
            .map(|aid| {
                let rt = self.clone();
                async move {
                    let agent = rt.agents.get(&aid)?;
                    let summaries = rt.sessions.list(&aid)?;
                    let candidates: Vec<_> = summaries
                        .into_iter()
                        .filter(|s| {
                            s.status == SessionStatus::Active
                                && crate::runtime::compact::is_auto_compactable_session(s.kind, &s.id)
                                && s.entry_count >= min_entries
                        })
                        .collect();
                    if candidates.is_empty() {
                        return Ok(Vec::new());
                    }
                    let model_context_tokens =
                        rt.resolve_effective_context_tokens(&agent, None).await;
                    let mut out = Vec::new();
                    for summary in candidates {
                        if rt.tasks.has_inflight_compact(&aid, &summary.id)? {
                            continue;
                        }
                        if let Ok(hot) = rt.sessions.get(&aid, &summary.id).await {
                            if matches!(hot.effective_engine(&agent.engine), SessionEngine::Acp { .. })
                            {
                                continue;
                            }
                            let report = rt
                                .build_inspected_session_report(&agent, hot, model_context_tokens)
                                .await?;
                            out.push(report);
                        }
                    }
                    Ok(out)
                }
            })
            .buffer_unordered(4)
            .collect()
            .await;

        let mut reports = Vec::new();
        for res in results {
            reports.extend(res?);
        }
        Ok(reports)
    }

    /// Create (deduplicated) and asynchronously dispatch a `SessionCompact` Hub task.
    /// Does NOT block the target session while compaction executes in the Hub's temporary compact window.
    pub async fn schedule_compact_task(
        &self,
        target_agent_id: &str,
        target_session_id: &str,
        created_by: &str,
        keep_recent_override: Option<usize>,
        reason: Option<&str>,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<(HubTask, bool), DomainError> {
        if let Some(reason) = self
            .compact_circuit_opened_for(target_agent_id, target_session_id)
            .await
        {
            return Err(DomainError::InvalidInput(reason));
        }
        let agent = self.agents.get(target_agent_id)?;
        let session = self
            .sessions
            .get(target_agent_id, target_session_id)
            .await?;
        let keep_recent = keep_recent_override.unwrap_or(self.compact_policy.keep_recent_entries);
        let min_entries = if keep_recent_override.is_some() {
            1
        } else {
            self.compact_policy.min_compactable_entries
        };
        let Some(watermark_seq) = session.compute_compact_watermark(keep_recent, min_entries)
        else {
            return Err(DomainError::Storage(format!(
                "session {target_agent_id}/{target_session_id} has not enough entries beyond recent tail ({}) to compact",
                keep_recent
            )));
        };

        let estimated_tokens = session.estimated_tokens();
        let effective_context_tokens = self
            .resolve_effective_context_tokens(&agent, None)
            .await
            .unwrap_or(self.compact_policy.context_tokens);
        let usage_ratio = if effective_context_tokens == 0 {
            0.0
        } else {
            (estimated_tokens as f32) / (effective_context_tokens as f32)
        };

        let outcome = self.tasks.enqueue_compact(CreateCompactTaskRequest {
            created_by: created_by.to_owned(),
            target_agent_id: target_agent_id.to_owned(),
            target_session_id: target_session_id.to_owned(),
            watermark_seq,
            skill_pack: SESSION_COMPACT_CAPABILITY_ID.to_owned(),
            payload: json!({
                "reason": reason.unwrap_or("threshold_reached"),
                "keep_recent_entries": keep_recent,
                "estimated_tokens": estimated_tokens,
                "context_tokens": effective_context_tokens,
                "usage_ratio": usage_ratio,
            }),
        })?;

        match outcome {
            EnqueueTaskOutcome::AlreadyInflight(existing) => Ok((existing, false)),
            EnqueueTaskOutcome::Created(task) => {
                let _ = self.archive.record_event(
                    target_agent_id,
                    target_session_id,
                    "hub_compact_task_created",
                    &json!({
                        "task_id": task.id,
                        "created_by": created_by,
                        "watermark_seq": watermark_seq,
                        "estimated_tokens": estimated_tokens,
                    }),
                );
                self.publish_event(
                    target_agent_id,
                    &events,
                    RuntimeEvent::CompactScheduled {
                        task_id: task.id.clone(),
                        created_by: created_by.to_owned(),
                        target_agent_id: target_agent_id.to_owned(),
                        target_session_id: target_session_id.to_owned(),
                        watermark_seq,
                    },
                );
                self.spawn_compact_worker(task.clone(), events);
                Ok((task, true))
            }
        }
    }

    /// Host check invoked automatically after every Main or Single True Brain (`brain-ops`) turn:
    /// if the session exceeded the soft watermark threshold (or hit emergency trimming), enqueue
    /// and asynchronously dispatch a `SessionCompact` task without blocking the foreground session.
    pub async fn maybe_trigger_host_compact(
        &self,
        agent_id: &str,
        session_id: &str,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Option<HubTask> {
        let agent = self.agents.get(agent_id).ok()?;
        let session = self.sessions.get(agent_id, session_id).await.ok()?;
        if !crate::runtime::compact::is_auto_compactable_session(session.kind, &session.id) {
            return None;
        }
        let eff_engine = session.effective_engine(&agent.engine);
        if matches!(eff_engine, SessionEngine::Acp { .. }) {
            // Stateful ACP sessions rely on their external engine's native auto-compaction during
            // regular turns; host does not auto-compact them (explicit rollover compaction remains available).
            return None;
        }
        let inflight = self
            .tasks
            .has_inflight_compact(agent_id, session_id)
            .unwrap_or(true);
        let available_acp = self.available_acp_agent_ids_for_session(&agent, &session);
        let model_context_tokens = self.resolve_effective_context_tokens(&agent, None).await;
        let health = match self.context.inspect_budget_with_context_tokens(
            &agent,
            &session,
            &available_acp,
            model_context_tokens,
        ) {
            Ok(budget) => build_session_health_with_budget_for_engine(
                &session,
                &eff_engine,
                self.compact_policy,
                inflight,
                budget,
            ),
            Err(_) => build_session_health_for_engine(
                &session,
                &eff_engine,
                self.compact_policy,
                inflight,
            ),
        };
        if !health.needs_compact {
            return None;
        }
        match self
            .schedule_compact_task(
                agent_id,
                session_id,
                "host_threshold",
                None,
                Some("host detected soft watermark threshold exceeded"),
                events,
            )
            .await
        {
            Ok((task, true)) => {
                tracing::info!(
                    task_id = %task.id,
                    target = %format!("{agent_id}/{session_id}"),
                    watermark_seq = task.watermark_seq,
                    estimated_tokens = health.estimated_tokens,
                    soft_threshold = health.soft_threshold_tokens,
                    "host auto-scheduled non-blocking hub compact task"
                );
                Some(task)
            }
            Ok((_, false)) => None,
            Err(err) => {
                tracing::warn!(%err, agent_id, session_id, "failed to schedule host compact task");
                None
            }
        }
    }

    /// Patrol every active main session across all agents and auto-create & dispatch
    /// `SessionCompact` tasks for every session exceeding the soft watermark.
    pub async fn patrol_and_schedule_compacts(
        &self,
        created_by: &str,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<Vec<HubTask>, DomainError> {
        let reports = self.inspect_compact_candidate_sessions().await?;
        let mut created = Vec::new();
        for report in reports {
            if !report.needs_compact {
                continue;
            }
            if let Ok((task, is_new)) = self
                .schedule_compact_task(
                    &report.agent_id,
                    &report.session_id,
                    created_by,
                    None,
                    Some("patrol detected session above soft watermark"),
                    events.clone(),
                )
                .await
            {
                if is_new {
                    created.push(task);
                }
            }
        }
        Ok(created)
    }

    fn spawn_compact_worker(
        &self,
        task: HubTask,
        _events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
    ) {
        let runtime = self.clone();
        // Do NOT hold the foreground SSE sender inside the detached background worker,
        // otherwise HTTP SSE streams would stay open waiting for compaction to complete.
        tokio::spawn(async move {
            let _ = runtime.execute_compact_task(task, None).await;
        });
    }

    /// Retire a non-main session: terminal state for scheduling (patrol/auto-compact/issue
    /// window reuse all skip it). Cancels any in-flight turn, cancels in-flight compaction
    /// tasks for the target, and records a `session_retired` archive event for auditing.
    pub async fn retire_session(
        &self,
        agent_id: &str,
        session_id: &str,
        note: Option<&str>,
    ) -> Result<HotSession, DomainError> {
        if session_id == MAIN_SESSION_ID
            || crate::domain::is_triad_session_id(session_id)
            || crate::domain::is_hub_mind_session_id(session_id)
        {
            return Err(DomainError::ProtectedMainSession);
        }
        self.stop(agent_id, session_id);
        let cancelled = self.tasks.cancel_inflight_compact(
            agent_id,
            session_id,
            "retired: business migrated to successor session",
        )?;
        let session = self
            .sessions
            .mark_retired(agent_id, session_id, note)
            .await?;
        let _ = self.archive.record_event(
            agent_id,
            session_id,
            "session_retired",
            &json!({
                "note": note.unwrap_or(""),
                "cancelled_inflight_compact": cancelled.len(),
            }),
        );
        self.cleanup_closed_session_state(agent_id, session_id);
        Ok(session)
    }

    /// Circuit-breaker gate: `Some(reason)` when the target's compaction cooldown is active
    /// (consecutive failures >= threshold within the cooldown window). Auto-scheduling
    /// (`host_threshold` / `hub_patrol` / `condition_probe`) must back off; manual calls get
    /// a structured reason explaining the cooldown. Retired sessions are always blocked.
    async fn compact_circuit_opened_for(
        &self,
        target_agent_id: &str,
        target_session_id: &str,
    ) -> Option<String> {
        if let Ok(hot) = self.sessions.get(target_agent_id, target_session_id).await {
            if hot.status == SessionStatus::Retired {
                return Some(format!(
                    "session {target_agent_id}/{target_session_id} is retired; compaction is disabled (business has migrated elsewhere)"
                ));
            }
        }
        let streak = self
            .tasks
            .compact_failure_streak(target_agent_id, target_session_id)
            .ok()?;
        if streak.consecutive_failures < COMPACT_FAILURE_THRESHOLD {
            return None;
        }
        // Cooldown anchored to the newest failed task's finish time (server clock).
        let last_failed_at = self
            .tasks
            .list(Some(HubTaskStatus::Failed), Some(HubTaskKind::SessionCompact), Some(target_agent_id), 5)
            .ok()
            .and_then(|ts| {
                ts.into_iter()
                    .find(|t| t.target_session_id == target_session_id)
                    .and_then(|t| t.finished_at)
            });
        let Some(anchor) = last_failed_at else {
            return None;
        };
        let cooldown_until = anchor + chrono::Duration::hours(COMPACT_COOLDOWN_HOURS);
        if Utc::now() >= cooldown_until {
            return None;
        }
        Some(format!(
            "compact circuit breaker open for {target_agent_id}/{target_session_id}: {consec} consecutive failure(s); cooldown until {until} (switch session or retry after cooldown)",
            consec = streak.consecutive_failures,
            until = cooldown_until.to_rfc3339()
        ))
    }

    /// Execute a `SessionCompact` Hub task end-to-end:
    /// 1. Open temporary `compact-<short>` session inside `intelligence-hub` mounting `session-compact`;
    /// 2. Mark task `Running` with `worker_session_id`;
    /// 3. Run focused compaction LLM loop (`session_compact_inspect` + `session_compact_apply`);
    /// 4. Mark task `Completed` (or `Failed` on ANY early error so `has_inflight_compact` never wedges);
    /// 5. Always close and clean up the temporary compact session hot JSON file.
    pub async fn execute_compact_task(
        &self,
        task: HubTask,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<HubTask, DomainError> {
        let worker_sid = format!("compact-{}", &Uuid::new_v4().simple().to_string()[..8]);
        let inner_res = self.execute_compact_task_inner(&task, &worker_sid).await;

        // Always close & remove the temporary compact hot session file (transcript stays in SQLite).
        let _ = self
            .sessions
            .close_and_remove(HUB_AGENT_ID, &worker_sid)
            .await;
        self.cleanup_closed_session_state(HUB_AGENT_ID, &worker_sid);

        let updated_task = match inner_res {
            Ok((mut result_json, target_is_acp)) => {
                let _ = self.archive.record_event(
                    HUB_AGENT_ID,
                    &worker_sid,
                    "compact_session_closed",
                    &json!({ "task_id": task.id }),
                );
                if target_is_acp {
                    // Explicit compaction on a stateful ACP session must perform a Rollover:
                    // close the old external ACP subprocess and clear `acp_session_id`/`acp_usage`
                    // so the very next turn opens a fresh lightweight ACP session seeded with the
                    // newly compacted `summary` + recent tail via Rehydration.
                    self.acp
                        .close_window(&task.target_agent_id, &task.target_session_id)
                        .await;
                    let _ = self
                        .sessions
                        .set_acp_state(
                            &task.target_agent_id,
                            &task.target_session_id,
                            None,
                            None,
                            Some(None),
                        )
                        .await;
                    if let Some(obj) = result_json.as_object_mut() {
                        obj.insert("acp_rollover".into(), json!(true));
                    }
                    let _ = self.archive.record_event(
                        &task.target_agent_id,
                        &task.target_session_id,
                        "acp_session_rolled_over",
                        &json!({
                            "task_id": task.id,
                            "watermark_seq": task.watermark_seq,
                        }),
                    );
                }
                let done = self.tasks.mark_completed(&task.id, result_json)?;
                self.notify_idle_change();
                self.publish_event(
                    &task.target_agent_id,
                    &events,
                    RuntimeEvent::CompactCompleted {
                        task_id: task.id.clone(),
                        target_agent_id: task.target_agent_id.clone(),
                        target_session_id: task.target_session_id.clone(),
                        worker_session_id: worker_sid,
                        ok: true,
                    },
                );
                done
            }
            Err(err_msg) => {
                let failed = self.tasks.mark_failed(&task.id, err_msg)?;
                self.notify_idle_change();
                self.publish_event(
                    &task.target_agent_id,
                    &events,
                    RuntimeEvent::CompactCompleted {
                        task_id: task.id.clone(),
                        target_agent_id: task.target_agent_id.clone(),
                        target_session_id: task.target_session_id.clone(),
                        worker_session_id: worker_sid,
                        ok: false,
                    },
                );
                // Circuit-breaker bookkeeping: emit a cooldown event when consecutive
                // failures just tripped the threshold, so the server can surface a
                // human-actionable "switch session" notice instead of silently retrying.
                if let Ok(streak) = self
                    .tasks
                    .compact_failure_streak(&task.target_agent_id, &task.target_session_id)
                {
                    if streak.consecutive_failures >= COMPACT_FAILURE_THRESHOLD {
                        let cooldown_until = failed
                            .finished_at
                            .unwrap_or_else(Utc::now)
                            + chrono::Duration::hours(COMPACT_COOLDOWN_HOURS);
                        self.publish_event(
                            &task.target_agent_id,
                            &events,
                            RuntimeEvent::CompactCooldown {
                                target_agent_id: task.target_agent_id.clone(),
                                target_session_id: task.target_session_id.clone(),
                                consecutive_failures: streak.consecutive_failures,
                                cooldown_until: cooldown_until.to_rfc3339(),
                                last_error: failed
                                    .error
                                    .clone()
                                    .unwrap_or_default()
                                    .chars()
                                    .take(240)
                                    .collect(),
                            },
                        );
                    }
                }
                failed
            }
        };

        Ok(updated_task)
    }

    async fn execute_compact_task_inner(
        &self,
        task: &HubTask,
        worker_sid: &str,
    ) -> Result<(Value, bool), String> {
        let hub = self
            .agents
            .ensure_hub_bootstrapped()
            .map_err(|e| e.to_string())?;
        let pack_id = task
            .skill_pack
            .clone()
            .unwrap_or_else(|| SESSION_COMPACT_CAPABILITY_ID.to_owned());

        let target_session = self
            .sessions
            .get(&task.target_agent_id, &task.target_session_id)
            .await
            .map_err(|e| e.to_string())?;
        let target_is_acp = self
            .agents
            .get(&task.target_agent_id)
            .ok()
            .is_some_and(|a| {
                matches!(
                    target_session.effective_engine(&a.engine),
                    SessionEngine::Acp { .. }
                )
            });
        let compact_ctx = CompactTaskContext {
            task_id: task.id.clone(),
            target_agent_id: task.target_agent_id.clone(),
            target_session_id: task.target_session_id.clone(),
            watermark_seq: task.watermark_seq,
            before_tokens: target_session.estimated_tokens(),
            before_entries: target_session.entries.len(),
        };

        let now = Utc::now();
        let worker_session = HotSession {
            id: worker_sid.to_owned(),
            agent_id: HUB_AGENT_ID.to_owned(),
            kind: SessionKind::Compact,
            engine: SessionEngine::Api,
            model: None,
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
            acp_pending_sync_seqs: Vec::new(),
            acp_synced_guide_hash: None,
            acp_mode: None,
            acp_model: None,
            acp_usage: None,
            parent_session_id: Some(MAIN_SESSION_ID.to_owned()),
            goal: Some(format!(
                "Compact {}/{} up to watermark_seq={} (task {})",
                task.target_agent_id, task.target_session_id, task.watermark_seq, task.id
            )),
            cwd: Some(self.workspace_root.display().to_string()),
            capability: Some(pack_id.clone()),
            background: true,
            keep_open: false,
            status: SessionStatus::Active,
            summary: None,
            watermark_seq: 0,
            activated_tool_groups: Vec::new(),
            entries: Vec::new(),
            created_at: now,
            updated_at: now,
        };
        self.sessions
            .create(&worker_session)
            .await
            .map_err(|e| e.to_string())?;
        let _ = self
            .tasks
            .mark_running(&task.id, worker_sid)
            .map_err(|e| e.to_string())?;
        let _ = self.archive.record_event(
            HUB_AGENT_ID,
            worker_sid,
            "compact_session_opened",
            &json!({
                "task_id": task.id,
                "target_agent_id": task.target_agent_id,
                "target_session_id": task.target_session_id,
                "watermark_seq": task.watermark_seq,
                "skill_pack": pack_id,
            }),
        );

        let capability_prompt = render_compact_prompt();
        let brief = format!(
            "请执行中枢上下文整理任务 `{}`：\n\
             - 目标智能体：`{}`\n\
             - 目标会话 ID：`{}`\n\
             - 水位线右边界 `watermark_seq`：`{}`（严禁触碰大于此 seq 的热消息）\n\
             请先调用 `session_compact_inspect` 查看 `<= {}` 切片与热记忆，再调用 `session_compact_apply` 一次性完成废分支摘除、精华摘要与记忆整理。",
            task.id,
            task.target_agent_id,
            task.target_session_id,
            task.watermark_seq,
            task.watermark_seq
        );

        let (turn_id, mut cancel_rx) = self.register_cancel(HUB_AGENT_ID, worker_sid);
        let compact_res = self
            .run_compact_loop(
                &hub,
                worker_session,
                &brief,
                capability_prompt,
                &compact_ctx,
                &mut cancel_rx,
            )
            .await;
        self.clear_cancel(HUB_AGENT_ID, worker_sid, turn_id);

        compact_res.map(|res| (res, target_is_acp))
    }

    async fn append_compact_user_message(
        &self,
        hub_id: &str,
        session: &mut HotSession,
        text: &str,
    ) -> Result<(), String> {
        let now = Utc::now();
        let seq = self
            .archive
            .append(&NewHistoryEntry {
                agent_id: hub_id,
                session_id: &session.id,
                session_kind: SessionKind::Compact,
                role: MessageRole::User,
                content: text,
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: now,
            })
            .map_err(|e| e.to_string())?;
        *session = self
            .sessions
            .append_entries(
                hub_id,
                &session.id,
                vec![SessionEntry {
                    seq,
                    role: MessageRole::User,
                    content: text.to_owned(),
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
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn run_compact_loop(
        &self,
        hub: &AgentConfig,
        mut session: HotSession,
        brief: &str,
        capability_prompt: &str,
        ctx: &CompactTaskContext,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> Result<Value, String> {
        self.append_compact_user_message(&hub.id, &mut session, brief)
            .await?;

        let live_default = self.live_default_model();
        let model = hub
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(live_default.as_str())
            .to_owned();

        let mut max_output_tokens = super::engine::resolve_max_output_tokens_for_model(
            &model,
            hub.reasoning_effort.as_deref(),
        );
        let mut truncation_retries: u8 = 0;

        for _round in 0..MAX_COMPACT_ROUNDS {
            if *cancel_rx.borrow() {
                return Err("compaction cancelled".into());
            }
            let assembled = self
                .context
                .assemble(
                    hub,
                    &session,
                    AssembleOptions {
                        available_acp_agents: &[],
                        allow_fork: false,
                        explicit_capability_prompt: Some(capability_prompt),
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())?;

            let req = CompletionRequest {
                model: model.clone(),
                agent_id: Some(hub.id.clone()),
                window_id: Some(session.id.clone()),
                messages: assembled.messages,
                tools: assembled.tools,
                tool_choice: None,
                reasoning_effort: hub.reasoning_effort.clone(),
                max_output_tokens: Some(max_output_tokens),
                temperature: None,
            };

            let resp = match self.llm_client.complete(req, None, Some(cancel_rx)).await {
                Ok(resp) => resp,
                Err(err) => {
                    let err_msg = err.to_string();
                    if super::engine::is_truncated_tool_call_error(&err_msg)
                        && truncation_retries < 2
                    {
                        truncation_retries += 1;
                        let prev_max_output = max_output_tokens;
                        if let Some(next_cap) =
                            super::engine::escalate_output_ceiling_tokens(max_output_tokens)
                        {
                            max_output_tokens = next_cap;
                        }
                        tracing::warn!(
                            agent_id = %hub.id,
                            session_id = %session.id,
                            retry = truncation_retries,
                            prev_max_output,
                            next_max_output = max_output_tokens,
                            error = %err_msg,
                            "compact session truncated tool call JSON; escalating max_output_tokens and nudging continuation"
                        );
                        self.append_compact_user_message(
                            &hub.id,
                            &mut session,
                            COMPACT_CONTINUATION_NUDGE,
                        )
                        .await?;
                        continue;
                    }
                    return Err(err_msg);
                }
            };

            let assistant_time = Utc::now();
            let thinking_opt = (!resp.thinking.is_empty()).then_some(resp.thinking.clone());
            let assistant_seq = self
                .archive
                .append(&NewHistoryEntry {
                    agent_id: &hub.id,
                    session_id: &session.id,
                    session_kind: SessionKind::Compact,
                    role: MessageRole::Assistant,
                    content: &resp.content,
                    thinking: thinking_opt.as_deref(),
                    tool_calls: &resp.tool_calls,
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    created_at: assistant_time,
                })
                .map_err(|e| e.to_string())?;

            session = self
                .sessions
                .append_entries(
                    &hub.id,
                    &session.id,
                    vec![SessionEntry {
                        seq: assistant_seq,
                        role: MessageRole::Assistant,
                        content: resp.content.clone(),
                        thinking: thinking_opt,
                        images: Vec::new(),
                        tool_calls: resp.tool_calls.clone(),
                        tool_call_id: None,
                        tool_name: None,
                        tool_path: None,
                        tool_paths: Vec::new(),
                        responses_output: resp.responses_output.clone(),
                        created_at: assistant_time,
                    }],
                )
                .await
                .map_err(|e| e.to_string())?;

            if resp.tool_calls.is_empty() {
                let hit_output_ceiling = resp
                    .usage
                    .as_ref()
                    .is_some_and(|u| u.completion_tokens >= max_output_tokens.saturating_sub(16));
                let thinking_only_stub =
                    resp.content.trim().is_empty() && !resp.thinking.trim().is_empty();
                if (hit_output_ceiling || thinking_only_stub) && truncation_retries < 2 {
                    truncation_retries += 1;
                    let prev_max_output = max_output_tokens;
                    if hit_output_ceiling || resp.thinking.len() >= 8_192 {
                        if let Some(next_cap) =
                            super::engine::escalate_output_ceiling_tokens(max_output_tokens)
                        {
                            max_output_tokens = next_cap;
                        }
                    }
                    tracing::warn!(
                        agent_id = %hub.id,
                        session_id = %session.id,
                        retry = truncation_retries,
                        thinking_len = resp.thinking.len(),
                        content_len = resp.content.len(),
                        hit_output_ceiling,
                        prev_max_output,
                        next_max_output = max_output_tokens,
                        "compact session hit output ceiling or emitted thinking-only stub without tool_calls; nudging continuation"
                    );
                    self.append_compact_user_message(
                        &hub.id,
                        &mut session,
                        COMPACT_CONTINUATION_NUDGE,
                    )
                    .await?;
                    continue;
                }
                return Err("compact session ended without calling session_compact_apply".into());
            }

            let mut tool_entries = Vec::new();
            let mut applied_result: Option<Value> = None;

            for call in &resp.tool_calls {
                let out = match call.name.as_str() {
                    "session_compact_inspect" => {
                        execute_compact_inspect(self, ctx, &call.arguments).await
                    }
                    "session_compact_apply" => {
                        execute_compact_apply(self, ctx, &call.arguments).await
                    }
                    other => ToolExecutionOutput::err(format!(
                        "tool '{other}' is not permitted inside a compact session"
                    )),
                };
                if let Some(res) = out.compact_applied {
                    applied_result = Some(res);
                }

                let tool_time = Utc::now();
                let tool_seq = self
                    .archive
                    .append(&NewHistoryEntry {
                        agent_id: &hub.id,
                        session_id: &session.id,
                        session_kind: SessionKind::Compact,
                        role: MessageRole::Tool,
                        content: &out.content,
                        thinking: None,
                        tool_calls: &[],
                        tool_call_id: Some(&call.id),
                        tool_name: Some(&call.name),
                        tool_path: None,
                        created_at: tool_time,
                    })
                    .map_err(|e| e.to_string())?;
                tool_entries.push(SessionEntry {
                    seq: tool_seq,
                    role: MessageRole::Tool,
                    content: out.content,
                    thinking: None,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: Some(call.id.clone()),
                    tool_name: Some(call.name.clone()),
                    tool_path: None,
                    tool_paths: Vec::new(),
                    responses_output: Vec::new(),
                    created_at: tool_time,
                });
            }

            session = self
                .sessions
                .append_entries(&hub.id, &session.id, tool_entries)
                .await
                .map_err(|e| e.to_string())?;

            if let Some(result_json) = applied_result {
                return Ok(result_json);
            }
        }

        Err(format!(
            "compact session exceeded max rounds ({MAX_COMPACT_ROUNDS}) without applying patch"
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::Utc;
    use tempfile::tempdir;

    use crate::{
        domain::{HotSession, SessionEntry, SessionKind, SessionStatus, HUB_AGENT_ID, MAIN_SESSION_ID},
        llm::MessageRole,
        runtime::{
            tests::{build_custom_runtime_for_test, ScriptedLlm},
            CompactPolicy,
        },
    };

    #[tokio::test]
    async fn inspect_sessions_skips_closed_and_retired_and_supports_single_session_probe() {
        let tmp = tempdir().unwrap();
        let (runtime, _) = build_custom_runtime_for_test(
            &tmp,
            Arc::new(ScriptedLlm::new(vec![])),
            CompactPolicy {
                context_tokens: 8_000,
                soft_watermark_ratio: 0.65,
                keep_recent_entries: 4,
                min_compactable_entries: 2,
            },
        );

        let main = runtime.sessions().load_or_create_main(HUB_AGENT_ID).await.unwrap();
        assert_eq!(main.id, MAIN_SESSION_ID);

        // Active background window stays visible (fast lightweight path).
        let mut bg = HotSession::new_hub_mind(HUB_AGENT_ID, "brain-ops");
        bg.status = SessionStatus::Active;
        runtime.sessions().create(&bg).await.unwrap();

        // Closed historical fork must be skipped during live inspection.
        let mut closed_fork = HotSession::new_main(HUB_AGENT_ID);
        closed_fork.id = "fork-closed01".to_owned();
        closed_fork.kind = SessionKind::Fork;
        closed_fork.parent_session_id = Some(MAIN_SESSION_ID.to_owned());
        closed_fork.status = SessionStatus::Closed;
        runtime.sessions().create(&closed_fork).await.unwrap();

        // Retired session must also be skipped.
        let mut retired = HotSession::new_main(HUB_AGENT_ID);
        retired.id = "chat-retired01".to_owned();
        retired.status = SessionStatus::Retired;
        runtime.sessions().create(&retired).await.unwrap();

        let reports = runtime.inspect_sessions(Some(HUB_AGENT_ID)).await.unwrap();
        let ids: Vec<&str> = reports.iter().map(|r| r.session_id.as_str()).collect();
        assert!(ids.contains(&MAIN_SESSION_ID), "missing main: {ids:?}");
        assert!(ids.contains(&"brain-ops"), "missing active background: {ids:?}");
        assert!(!ids.contains(&"fork-closed01"), "closed fork should be skipped: {ids:?}");
        assert!(!ids.contains(&"chat-retired01"), "retired session should be skipped: {ids:?}");

        let main_rep = reports.iter().find(|r| r.session_id == MAIN_SESSION_ID).unwrap();
        assert!(main_rep.budget.is_some(), "active main must include full context budget");
        let bg_rep = reports.iter().find(|r| r.session_id == "brain-ops").unwrap();
        assert_eq!(bg_rep.kind, SessionKind::Background);
        assert!(!bg_rep.needs_compact);

        // Targeted single-session probe returns active main and ignores closed/retired sessions.
        let single_main = runtime
            .inspect_single_session(HUB_AGENT_ID, MAIN_SESSION_ID)
            .await
            .unwrap();
        assert!(single_main.is_some());
        assert!(
            runtime
                .inspect_single_session(HUB_AGENT_ID, "fork-closed01")
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            runtime
                .inspect_single_session(HUB_AGENT_ID, "chat-retired01")
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn compact_candidate_prefilter_finds_heavy_active_main_and_skips_closed_or_small() {
        let tmp = tempdir().unwrap();
        let (runtime, _) = build_custom_runtime_for_test(
            &tmp,
            Arc::new(ScriptedLlm::new(vec![])),
            CompactPolicy {
                context_tokens: 20_000,
                soft_watermark_ratio: 0.40,
                keep_recent_entries: 2,
                min_compactable_entries: 2,
            },
        );

        let now = Utc::now();
        let mut heavy_main = HotSession::new_main(HUB_AGENT_ID);
        heavy_main.id = "chat-heavy01".to_owned();
        for seq in 1..=8 {
            heavy_main.entries.push(SessionEntry {
                seq,
                role: if seq % 2 == 1 { MessageRole::User } else { MessageRole::Assistant },
                content: format!("heavy turn {seq} {}", "payload ".repeat(600)),
                thinking: None,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                tool_paths: Vec::new(),
                responses_output: Vec::new(),
                created_at: now,
            });
        }
        runtime.sessions().create(&heavy_main).await.unwrap();

        let mut tiny_main = HotSession::new_main(HUB_AGENT_ID);
        tiny_main.id = "chat-tiny01".to_owned();
        runtime.sessions().create(&tiny_main).await.unwrap();

        let mut closed_heavy = heavy_main.clone();
        closed_heavy.id = "chat-closed01".to_owned();
        closed_heavy.status = SessionStatus::Closed;
        runtime.sessions().create(&closed_heavy).await.unwrap();

        let candidates = runtime.inspect_compact_candidate_sessions().await.unwrap();
        let ids: Vec<&str> = candidates.iter().map(|r| r.session_id.as_str()).collect();
        assert_eq!(ids, vec!["chat-heavy01"]);
        assert!(candidates[0].needs_compact);
    }
}
