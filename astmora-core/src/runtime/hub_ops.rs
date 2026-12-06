use chrono::Utc;
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::{
    domain::{
        AgentConfig, CreateCompactTaskRequest, DomainError, EnqueueTaskOutcome, HotSession,
        HubTask, NewHistoryEntry, SessionEngine, SessionEntry, SessionKind, SessionStatus,
        HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    llm::{CompletionRequest, MessageRole},
};

use super::{
    compact::{
        build_session_health_for_engine, build_session_health_with_budget_for_engine,
        execute_compact_apply, execute_compact_inspect, render_compact_pack_prompt,
        CompactTaskContext, SessionHealthReport, SESSION_COMPACT_PACK_ID,
    },
    context::AssembleOptions,
    engine::Runtime,
    events::RuntimeEvent,
    tools::ToolExecutionOutput,
};

const MAX_COMPACT_ROUNDS: usize = 6;

impl Runtime {
    /// Inspect active sessions and live token watermarks across all agents (or one specific agent).
    pub async fn inspect_sessions(
        &self,
        agent_filter: Option<&str>,
    ) -> Result<Vec<SessionHealthReport>, DomainError> {
        let agent_ids: Vec<String> = match agent_filter.map(str::trim).filter(|s| !s.is_empty()) {
            Some(aid) => {
                let _ = self.agents.get(aid)?;
                vec![aid.to_owned()]
            }
            None => self.agents.list()?.into_iter().map(|a| a.id).collect(),
        };

        let mut reports = Vec::new();
        for aid in agent_ids {
            let agent = self.agents.get(&aid)?;
            let model_context_tokens = self.resolve_effective_context_tokens(&agent, None).await;
            let summaries = self.sessions.list(&aid)?;
            for summary in summaries {
                if let Ok(hot) = self.sessions.get(&aid, &summary.id).await {
                    let available_acp = self.available_acp_agent_ids_for_session(&agent, &hot);
                    let inflight = self.tasks.has_inflight_compact(&aid, &hot.id)?;
                    let eff_engine = hot.effective_engine(&agent.engine);
                    let report = match self.context.inspect_budget_with_context_tokens(
                        &agent,
                        &hot,
                        &available_acp,
                        model_context_tokens,
                    ) {
                        Ok(budget) => build_session_health_with_budget_for_engine(
                            &hot,
                            &eff_engine,
                            self.compact_policy,
                            inflight,
                            budget,
                        ),
                        Err(_) => build_session_health_for_engine(
                            &hot,
                            &eff_engine,
                            self.compact_policy,
                            inflight,
                        ),
                    };
                    reports.push(report);
                }
            }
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
        let agent = self.agents.get(target_agent_id)?;
        let session = self.sessions.get(target_agent_id, target_session_id).await?;
        let keep_recent = keep_recent_override.unwrap_or(self.compact_policy.keep_recent_entries);
        let min_entries = if keep_recent_override.is_some() {
            1
        } else {
            self.compact_policy.min_compactable_entries
        };
        let Some(watermark_seq) = session.compute_compact_watermark(keep_recent, min_entries) else {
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
            skill_pack: SESSION_COMPACT_PACK_ID.to_owned(),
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

    /// Host check invoked automatically after every Main session turn:
    /// if the session exceeded the soft watermark threshold, enqueue and asynchronously dispatch
    /// a `SessionCompact` task without blocking the foreground session.
    pub async fn maybe_trigger_host_compact(
        &self,
        agent_id: &str,
        session_id: &str,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Option<HubTask> {
        let agent = self.agents.get(agent_id).ok()?;
        let session = self.sessions.get(agent_id, session_id).await.ok()?;
        if session.kind != SessionKind::Main {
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
            Err(_) => {
                build_session_health_for_engine(&session, &eff_engine, self.compact_policy, inflight)
            }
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
        let reports = self.inspect_sessions(None).await?;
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

    /// Execute a `SessionCompact` Hub task end-to-end:
    /// 1. Open temporary `compact-<short>` session inside `intelligence-hub` mounting `session-compact` pack;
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
        let inner_res = self
            .execute_compact_task_inner(&task, &worker_sid)
            .await;

        // Always close & remove the temporary compact hot session file (transcript stays in SQLite).
        let _ = self.sessions.close_and_remove(HUB_AGENT_ID, &worker_sid).await;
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
            .unwrap_or_else(|| SESSION_COMPACT_PACK_ID.to_owned());

        let target_session = self
            .sessions
            .get(&task.target_agent_id, &task.target_session_id)
            .await
            .map_err(|e| e.to_string())?;
        let target_is_acp = self.agents.get(&task.target_agent_id).ok().is_some_and(|a| {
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
            target_device: None,
            acp_device: None,
            acp_host_device: None,
            acp_session_id: None,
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

        let pack_prompt = render_compact_pack_prompt(self, &pack_id).map_err(|e| e.to_string())?;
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
                &pack_prompt,
                &compact_ctx,
                &mut cancel_rx,
            )
            .await;
        self.clear_cancel(HUB_AGENT_ID, worker_sid, turn_id);

        compact_res.map(|res| (res, target_is_acp))
    }

    async fn run_compact_loop(
        &self,
        hub: &AgentConfig,
        mut session: HotSession,
        brief: &str,
        pack_prompt: &str,
        ctx: &CompactTaskContext,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> Result<Value, String> {
        let now = Utc::now();
        let brief_seq = self
            .archive
            .append(&NewHistoryEntry {
                agent_id: &hub.id,
                session_id: &session.id,
                session_kind: SessionKind::Compact,
                role: MessageRole::User,
                content: brief,
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: now,
            })
            .map_err(|e| e.to_string())?;
        session = self
            .sessions
            .append_entries(
                &hub.id,
                &session.id,
                vec![SessionEntry {
                    seq: brief_seq,
                    role: MessageRole::User,
                    content: brief.to_owned(),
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

        let model = hub
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.default_model)
            .to_owned();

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
                        explicit_pack_prompt: Some(pack_prompt),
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
                max_output_tokens: None,
                temperature: None,
            };

            let resp = self
                .llm_client
                .complete(req, None, Some(cancel_rx))
                .await
                .map_err(|e| e.to_string())?;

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
