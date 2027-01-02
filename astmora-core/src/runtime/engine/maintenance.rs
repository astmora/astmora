use super::*;

impl Runtime {
    /// Clone parent's frozen KV-prefix snapshots (`session_board_digests`, `session_hot_memory_snapshots`,
    /// `session_capability_snapshots`) into a concurrent `bg-live-*` multi-window branch so every
    /// inherited message (`seq <= max_inherited_seq`) and static prefix renders byte-for-byte identical
    /// to `brain-ops`, achieving near-100% Round-1 KV-cache reuse on concurrent windows.
    pub(crate) fn clone_kv_prefix_state_for_live_branch(
        &self,
        agent_id: &str,
        parent_session_id: &str,
        branch_session_id: &str,
        max_inherited_seq: i64,
    ) {
        let parent_key = (agent_id.to_owned(), parent_session_id.to_owned());
        let branch_key = (agent_id.to_owned(), branch_session_id.to_owned());
        {
            let mut guard = self
                .session_board_digests
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(parent_state) = guard.get(&parent_key).cloned() {
                let mut cloned = parent_state;
                cloned.notes.retain(|&seq, _| seq <= max_inherited_seq);
                guard.insert(branch_key.clone(), cloned);
            }
        }
        {
            let mut guard = self
                .session_hot_memory_snapshots
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(snap) = guard.get(&parent_key).cloned() {
                guard.insert(branch_key.clone(), snap);
            }
        }
        {
            let mut guard = self
                .session_capability_snapshots
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(snap) = guard.get(&parent_key).cloned() {
                guard.insert(branch_key, snap);
            }
        }
    }

    pub(super) fn snapshot_session_board_notes(
        &self,
        agent_id: &str,
        session_id: &str,
        watermark_seq: i64,
    ) -> HashMap<i64, String> {
        let key = (agent_id.to_owned(), session_id.to_owned());
        let guard = self
            .session_board_digests
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard
            .get(&key)
            .map(|st| {
                st.notes
                    .iter()
                    .filter(|(&seq, _)| seq > watermark_seq)
                    .map(|(&k, v)| (k, v.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Record `<board-state>` tail note onto `user_seq` ONLY when the rendered board/roster digest
    /// changed since the previous injected turn in this session (0 tokens when unchanged; prior
    /// turns retain their exact pinned notes so KV prefix stays 100% byte-identical).
    pub(super) fn record_turn_board_note(
        &self,
        agent: &AgentConfig,
        session_id: &str,
        watermark_seq: i64,
        user_seq: i64,
    ) -> HashMap<i64, String> {
        let digest = self.build_turn_board_and_roster_digest(agent, session_id);
        let key = (agent.id.clone(), session_id.to_owned());
        let mut guard = self
            .session_board_digests
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let state = guard.entry(key).or_default();

        if state.watermark_seq != watermark_seq {
            state.watermark_seq = watermark_seq;
            state.notes.retain(|&seq, _| seq > watermark_seq);
            state.last_digest = None;
        }

        if let Some(new_digest) = digest {
            if state.last_digest.as_deref() != Some(new_digest.as_str()) {
                state.notes.retain(|&seq, _| seq > watermark_seq);
                state.notes.insert(user_seq, new_digest.clone());
                state.last_digest = Some(new_digest);
            }
        }

        state.notes.clone()
    }

    pub(super) fn resolve_session_hot_memory(
        &self,
        agent_id: &str,
        session_id: &str,
        watermark_seq: i64,
        kb_provider_id: Option<String>,
        live_markdown: String,
    ) -> (String, Option<String>) {
        let key = (agent_id.to_owned(), session_id.to_owned());
        let mut guard = self
            .session_hot_memory_snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(&key) {
            if entry.watermark_seq == watermark_seq && entry.kb_provider_id == kb_provider_id {
                let delta =
                    compute_hot_memory_delta(&entry.last_seen_live_markdown, &live_markdown);
                entry.last_seen_live_markdown = live_markdown;
                return (entry.markdown.clone(), delta);
            }
        }
        guard.insert(
            key,
            SessionHotMemorySnapshot {
                watermark_seq,
                kb_provider_id,
                markdown: live_markdown.clone(),
                last_seen_live_markdown: live_markdown.clone(),
            },
        );
        (live_markdown, None)
    }

    pub(super) fn append_session_turn_note(
        &self,
        agent_id: &str,
        session_id: &str,
        watermark_seq: i64,
        user_seq: i64,
        extra_note: &str,
    ) -> HashMap<i64, String> {
        let key = (agent_id.to_owned(), session_id.to_owned());
        let mut guard = self
            .session_board_digests
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let state = guard.entry(key).or_default();
        if state.watermark_seq != watermark_seq {
            state.watermark_seq = watermark_seq;
            state.notes.retain(|&seq, _| seq > watermark_seq);
            state.last_digest = None;
        }
        let clean = extra_note.trim();
        if !clean.is_empty() {
            state
                .notes
                .entry(user_seq)
                .and_modify(|existing| {
                    if !existing.trim().is_empty() {
                        existing.push_str("\n\n");
                    }
                    existing.push_str(clean);
                })
                .or_insert_with(|| clean.to_owned());
        }
        state.notes.clone()
    }

    pub fn embed_memory_record_async(&self, record_id: String, content: String) {
        self.spawn_embed_memory_record(record_id, content);
    }

    pub(in crate::runtime) fn spawn_embed_memory_record(&self, record_id: String, content: String) {
        let embedder = self.memory_embedder();
        if !embedder.is_enabled() || record_id.trim().is_empty() || content.trim().is_empty() {
            return;
        }
        let memory = self.memory.clone();
        tokio::spawn(async move {
            if let Some(vec) = embedder
                .embed_text_with_timeout(&content, Duration::from_secs(4))
                .await
            {
                let _ = memory.upsert_vector(&record_id, embedder.model_key(), &vec);
            }
        });
    }

    pub async fn backfill_memory_embeddings(&self, batch_size: usize) -> usize {
        let embedder = self.memory_embedder();
        if !embedder.is_enabled() || batch_size == 0 {
            return 0;
        }
        let model_key = embedder.model_key().to_owned();
        let Ok(pending) = self
            .memory
            .list_unembedded_active_records(&model_key, batch_size)
        else {
            return 0;
        };
        if pending.is_empty() {
            return 0;
        }
        let texts: Vec<String> = pending.iter().map(|(_, c)| c.clone()).collect();
        let Some(vecs) = embedder
            .embed_batch_with_timeout(&texts, Duration::from_secs(6))
            .await
        else {
            return 0;
        };
        let mut updated = 0usize;
        for ((id, _), vec) in pending.into_iter().zip(vecs) {
            if self.memory.upsert_vector(&id, &model_key, &vec).is_ok() {
                updated += 1;
            }
        }
        updated
    }

    pub fn sweep_stale_in_memory_state(&self) -> EnduranceSweepReport {
        let Ok(agents) = self.agents.list() else {
            return EnduranceSweepReport::default();
        };
        let live_agents: HashSet<String> = agents.into_iter().map(|a| a.id).collect();
        let active_cancel_keys: HashSet<SessionKey> = {
            let guard = self.cancel_state.lock().expect("cancel state poisoned");
            guard
                .active
                .keys()
                .chain(guard.waiting_user_turns.keys())
                .cloned()
                .collect()
        };
        let paths = self.agents.paths();
        let is_live = |key: &SessionKey| -> bool {
            if active_cancel_keys.contains(key) {
                return true;
            }
            if !live_agents.contains(&key.0) {
                return false;
            }
            if key.1 == MAIN_SESSION_ID {
                return true;
            }
            paths.session_json_path(&key.0, &key.1).exists()
        };

        let prefix_anchors_removed = prune_session_map(&self.prefix_anchors, &is_live);
        let capability_snapshots_removed =
            prune_session_map(&self.session_capability_snapshots, &is_live);
        let board_digests_removed = prune_session_map(&self.session_board_digests, &is_live);
        let hot_memory_snapshots_removed =
            prune_session_map(&self.session_hot_memory_snapshots, &is_live);
        let _ = prune_session_map(&self.last_turn_recalled_memories, &is_live);
        let _ = prune_session_map(&self.session_origin_devices, &is_live);
        let steering_queues_removed = prune_session_map(&self.steering_queues, &is_live);

        let turn_locks_removed = {
            let mut guard = self
                .session_turn_locks
                .lock()
                .expect("session_turn_locks poisoned");
            let before = guard.len();
            guard.retain(|k, lock| Arc::strong_count(lock) > 1 || is_live(k));
            before.saturating_sub(guard.len())
        };

        let session_store_locks_removed = self.sessions.sweep_unused_locks();
        let scheduler_agents_removed = self.scheduler_state.prune_missing_agents(&live_agents);
        let distill_attempts_removed = self.distill_state.prune_missing_agents(&live_agents);

        EnduranceSweepReport {
            prefix_anchors_removed,
            capability_snapshots_removed,
            board_digests_removed,
            hot_memory_snapshots_removed,
            steering_queues_removed,
            turn_locks_removed,
            session_store_locks_removed,
            scheduler_agents_removed,
            distill_attempts_removed,
        }
    }

    pub async fn run_endurance_maintenance(
        &self,
    ) -> Result<EnduranceMaintenanceReport, DomainError> {
        let sweep = self.sweep_stale_in_memory_state();
        let memory = self.memory.run_maintenance(&MemoryHotBudget::from_env())?;
        let backfilled_embeddings = self.backfill_memory_embeddings(16).await;
        let embedder = self.memory_embedder();
        if embedder.is_enabled() {
            let _ = self
                .memory
                .consolidate_near_duplicates_zero_token(embedder.model_key(), 12);
        }
        let telemetry = self
            .archive
            .prune_telemetry(&TelemetryRetentionPolicy::from_env())?;
        let ephemeral_retention_days =
            crate::domain::ArchiveStore::ephemeral_chat_retention_days_from_env();
        if let Ok(pruned_ephemeral) = self
            .archive
            .prune_ephemeral_chat_history(ephemeral_retention_days, 5_000)
        {
            if pruned_ephemeral > 0 {
                tracing::info!(
                    pruned_ephemeral,
                    retention_days = ephemeral_retention_days,
                    "endurance maintenance pruned aged ephemeral chat_history rows"
                );
            }
        }
        let tool_outputs_dir = self.memory.paths().data_dir().join("tool-outputs");
        let pruned_tool_outputs = prune_stale_tool_outputs(&tool_outputs_dir, 14, 200);
        if pruned_tool_outputs > 0 {
            tracing::info!(
                pruned_tool_outputs,
                "endurance maintenance pruned aged tool-outputs entries (>14d)"
            );
        }
        // Reap idle/dead LSP servers, reconcile & cap worktree terminal history, and prune
        // aged closed `fork-*.json` hot files (SQLite `chat_history` remains untouched).
        let reaped_lsp = self.lsp.reap_idle_clients().await;
        if reaped_lsp > 0 {
            tracing::info!(reaped_lsp, "endurance maintenance reaped idle LSP server(s)");
        }
        let _ = self.worktrees.list();
        let closed_fork_retention_hours = std::env::var("ASTMORA_CLOSED_FORK_JSON_RETENTION_HOURS")
            .ok()
            .and_then(|v| v.trim().parse::<i64>().ok())
            .map(|h| h.clamp(24, 720))
            .unwrap_or(72);
        if let Ok(agents) = self.agents.list() {
            let mut remaining = 100usize;
            let mut pruned_fork_files = 0usize;
            for agent in agents {
                if remaining == 0 {
                    break;
                }
                if let Ok(n) = self
                    .sessions
                    .prune_aged_closed_fork_sessions(&agent.id, closed_fork_retention_hours, remaining)
                    .await
                {
                    pruned_fork_files += n;
                    remaining = remaining.saturating_sub(n);
                }
            }
            if pruned_fork_files > 0 {
                tracing::info!(
                    pruned_fork_files,
                    retention_hours = closed_fork_retention_hours,
                    "endurance maintenance pruned aged closed fork hot session files"
                );
            }
        }
        let report = EnduranceMaintenanceReport {
            ran_at: Utc::now(),
            sweep,
            memory,
            backfilled_embeddings,
            telemetry,
        };
        if let Ok(mut guard) = self.last_maintenance_report.lock() {
            *guard = Some(report.clone());
        }
        Ok(report)
    }

    /// Recover stale `pending`/`running` compact tasks and orphaned `compact-*.json` /
    /// active `fork-*.json` hot files left behind after an abrupt restart.
    pub async fn recover_on_startup(&self) -> Result<(usize, usize), DomainError> {
        let cleaned_ephemeral_attentions = self.board.clear_ephemeral_attentions_on_startup()?;
        if cleaned_ephemeral_attentions > 0 {
            tracing::warn!(
                cleaned_ephemeral_attentions,
                "cleared orphaned ephemeral window_attention records on startup"
            );
        }
        let recovered_dag_nodes = self
            .board
            .recover_running_nodes_on_startup("interrupted by server restart")?;
        if recovered_dag_nodes > 0 {
            tracing::warn!(
                recovered_dag_nodes,
                "recovered stale running DAG nodes on startup"
            );
        }
        let recovered_tasks = self.tasks.recover_inflight_on_startup()?;
        let mut cleaned_sessions = self
            .sessions
            .cleanup_orphan_compact_sessions(HUB_AGENT_ID)
            .await?;

        for task in &recovered_tasks {
            if let Some(worker_sid) = task.worker_session_id.as_deref() {
                let _ = self.board.clear_attention(HUB_AGENT_ID, worker_sid);
                if self
                    .sessions
                    .close_and_remove(HUB_AGENT_ID, worker_sid)
                    .await
                    .is_ok()
                {
                    cleaned_sessions += 1;
                }
            }
            let _ = self.archive.record_event(
                &task.target_agent_id,
                &task.target_session_id,
                "hub_compact_task_recovered",
                &json!({
                    "task_id": task.id,
                    "reason": "interrupted by server restart",
                }),
            );
        }

        for agent in self.agents.list()? {
            let stale_forks = self
                .sessions
                .cleanup_orphan_fork_sessions(&agent.id)
                .await?;
            for sid in stale_forks {
                cleaned_sessions += 1;
                let _ = self.board.clear_attention(&agent.id, &sid);
                let _ = self.archive.record_event(
                    &agent.id,
                    &sid,
                    "fork_recovered_on_startup",
                    &json!({ "reason": "interrupted by server restart" }),
                );
            }
            cleaned_sessions += self
                .sessions
                .cleanup_orphan_background_sessions(&agent.id)
                .await?;

            for summary in self.sessions.list(&agent.id)? {
                let is_primary_brain = crate::domain::is_hub_mind_session_id(&summary.id);
                if summary.kind != SessionKind::Main && !is_primary_brain {
                    continue;
                }
                let Ok(mut sess) = self.sessions.get(&agent.id, &summary.id).await else {
                    continue;
                };
                let dangling = sess.dangling_tail_tool_calls();
                if !dangling.is_empty() {
                    let now = Utc::now();
                    let mut batch = Vec::with_capacity(dangling.len());
                    let repair_msg = "[System] Interrupted by server restart before tool completed; inspect state before retrying.";
                    for call in &dangling {
                        batch.push(NewHistoryEntry {
                            agent_id: &agent.id,
                            session_id: &sess.id,
                            session_kind: sess.kind,
                            role: MessageRole::Tool,
                            content: repair_msg,
                            thinking: None,
                            tool_calls: &[],
                            tool_call_id: Some(&call.id),
                            tool_name: Some(&call.name),
                            tool_path: None,
                            created_at: now,
                        });
                    }
                    let seqs = self.archive.append_batch(&batch)?;
                    let mut entries = Vec::with_capacity(dangling.len());
                    for (call, seq) in dangling.iter().zip(seqs) {
                        entries.push(SessionEntry {
                            seq,
                            role: MessageRole::Tool,
                            content: repair_msg.to_owned(),
                            thinking: None,
                            images: Vec::new(),
                            tool_calls: Vec::new(),
                            tool_call_id: Some(call.id.clone()),
                            tool_name: Some(call.name.clone()),
                            tool_path: None,
                            tool_paths: Vec::new(),
                            responses_output: Vec::new(),
                            created_at: now,
                        });
                    }
                    let _ = self
                        .sessions
                        .append_entries(&agent.id, &sess.id, entries)
                        .await?;
                    let _ = self.archive.record_event(
                        &agent.id,
                        &sess.id,
                        "dangling_tool_calls_recovered",
                        &json!({ "count": dangling.len() }),
                    );
                    tracing::warn!(
                        agent_id = %agent.id,
                        session_id = %sess.id,
                        count = dangling.len(),
                        "repaired dangling tail tool_calls on startup"
                    );
                    if let Ok(reloaded) = self.sessions.get(&agent.id, &summary.id).await {
                        sess = reloaded;
                    }
                }

                // If the session was interrupted mid-turn by a restart/crash (trailing entries
                // after the last `user` message contain no final closing `assistant` reply),
                // append a clean closing interruption notice so:
                // 1. Subsequent LLM turns (`继续`) never see an unclosed tool/user tail;
                // 2. For `brain-ops`, the interrupted user question + failure notice are mirrored
                //    into `main` so the user visibly sees what happened instead of a vanished turn.
                if let Some((last_user_msg, last_user_at, tool_steps)) =
                    detect_unclosed_tail_turn(&sess.entries)
                {
                    let notice = format_restart_interrupted_notice(tool_steps);
                    if self
                        .close_unclosed_turn_with_notice(&agent.id, &sess.id, &notice)
                        .await
                        .unwrap_or(false)
                    {
                        cleaned_sessions += 1;
                        let _ = self.archive.record_event(
                            &agent.id,
                            &sess.id,
                            "interrupted_turn_recovered_on_startup",
                            &json!({
                                "tool_steps": tool_steps,
                                "mirrored_to_main": is_primary_brain && !is_internal_non_user_prompt(&last_user_msg),
                            }),
                        );
                        tracing::warn!(
                            agent_id = %agent.id,
                            session_id = %sess.id,
                            tool_steps,
                            "closed interrupted mid-turn session on startup"
                        );
                        if is_primary_brain && !is_internal_non_user_prompt(&last_user_msg) {
                            let should_mirror = match self.sessions.get(&agent.id, MAIN_SESSION_ID).await {
                                Ok(main_sess) => !main_already_has_tail_user(&main_sess.entries, &last_user_msg),
                                Err(_) => true,
                            };
                            if should_mirror {
                                let _ = self
                                    .append_exchange_serialized_with_seqs(
                                        &agent.id,
                                        MAIN_SESSION_ID,
                                        &last_user_msg,
                                        &notice,
                                        "single_brain_restart_recovery",
                                        last_user_at,
                                    )
                                    .await;
                            }
                        }
                    }
                }
            }
        }

        Ok((recovered_tasks.len(), cleaned_sessions))
    }

    /// If `session_id` currently ends in an unclosed turn (last `user` message has no subsequent
    /// final `assistant` reply without pending `tool_calls`), repairs any dangling `tool_calls`
    /// and appends `notice` as a closing `assistant` message so follow-up turns (`继续`) stay
    /// valid across all LLM providers. Returns `Ok(true)` if an entry was appended.
    pub async fn close_unclosed_turn_with_notice(
        &self,
        agent_id: &str,
        session_id: &str,
        notice: &str,
    ) -> Result<bool, DomainError> {
        let notice = notice.trim();
        if notice.is_empty() {
            return Ok(false);
        }
        let turn_lock = self.session_turn_lock(agent_id, session_id);
        let _turn_guard = turn_lock.lock().await;

        let Ok(mut sess) = self.sessions.get(agent_id, session_id).await else {
            return Ok(false);
        };
        let dangling = sess.dangling_tail_tool_calls();
        let now = Utc::now();
        if !dangling.is_empty() {
            let repair_msg = "[System] Tool call interrupted before completion.";
            let mut batch = Vec::with_capacity(dangling.len());
            for call in &dangling {
                batch.push(NewHistoryEntry {
                    agent_id,
                    session_id: &sess.id,
                    session_kind: sess.kind,
                    role: MessageRole::Tool,
                    content: repair_msg,
                    thinking: None,
                    tool_calls: &[],
                    tool_call_id: Some(&call.id),
                    tool_name: Some(&call.name),
                    tool_path: None,
                    created_at: now,
                });
            }
            let seqs = self.archive.append_batch(&batch)?;
            let mut entries = Vec::with_capacity(dangling.len());
            for (call, seq) in dangling.iter().zip(seqs) {
                entries.push(SessionEntry {
                    seq,
                    role: MessageRole::Tool,
                    content: repair_msg.to_owned(),
                    thinking: None,
                    images: Vec::new(),
                    tool_calls: Vec::new(),
                    tool_call_id: Some(call.id.clone()),
                    tool_name: Some(call.name.clone()),
                    tool_path: None,
                    tool_paths: Vec::new(),
                    responses_output: Vec::new(),
                    created_at: now,
                });
            }
            let _ = self
                .sessions
                .append_entries(agent_id, &sess.id, entries)
                .await?;
            if let Ok(reloaded) = self.sessions.get(agent_id, session_id).await {
                sess = reloaded;
            }
        }

        if detect_unclosed_tail_turn(&sess.entries).is_none() {
            return Ok(false);
        }

        let seqs = self.archive.append_batch(&[NewHistoryEntry {
            agent_id,
            session_id: &sess.id,
            session_kind: sess.kind,
            role: MessageRole::Assistant,
            content: notice,
            thinking: None,
            tool_calls: &[],
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            created_at: now,
        }])?;
        if let Some(seq) = seqs.into_iter().next() {
            let _ = self
                .sessions
                .append_entries(
                    agent_id,
                    &sess.id,
                    vec![SessionEntry {
                        seq,
                        role: MessageRole::Assistant,
                        content: notice.to_owned(),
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
            return Ok(true);
        }
        Ok(false)
    }

    /// Assemble and inspect the live LLM context & itemized token budget for any session.
    /// Automatically uses ACP inspection view for stateful ACP sessions and full API assembly for API sessions.
    pub async fn inspect_session_context(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<AssembledContext, DomainError> {
        let agent = self.agents.get(agent_id)?;
        let session = if session_id == MAIN_SESSION_ID {
            self.sessions.load_or_create_main(&agent.id).await?
        } else {
            self.sessions.get(&agent.id, session_id).await?
        };
        match session.effective_engine(&agent.engine) {
            crate::domain::SessionEngine::Acp { agent_id: acp_id } => self
                .context
                .assemble_acp_inspection(&agent, &session, &acp_id),
            crate::domain::SessionEngine::Api => {
                let available_acp = self.available_acp_agent_ids_for_session(&agent, &session);
                let model_context_tokens =
                    self.resolve_effective_context_tokens(&agent, None).await;
                let anchor = self.load_prefix_anchor(&agent.id, &session.id, session.watermark_seq);
                let board_notes = self.snapshot_session_board_notes(
                    &agent.id,
                    &session.id,
                    session.watermark_seq,
                );
                let live_default = self.live_default_model();
                let eff_model = agent
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(live_default.as_str());
                let canonical_model = CanonicalModelTarget::from_api_model_id(eff_model);
                let snap_key =
                    self.capability_snapshot_model_key(&agent, &session, &canonical_model);
                let pinned_capability = self.load_capability_snapshot(
                    &agent.id,
                    &session.id,
                    session.watermark_seq,
                    &snap_key,
                );
                self.context.assemble(
                    &agent,
                    &session,
                    AssembleOptions {
                        available_acp_agents: &available_acp,
                        allow_fork: matches!(
                            session.kind,
                            SessionKind::Main | SessionKind::Background
                        ),
                        context_tokens_override: model_context_tokens,
                        emergency_anchor: anchor,
                        user_turn_notes: (!board_notes.is_empty()).then_some(&board_notes),
                        model_target: Some(&canonical_model),
                        pinned_capability_snapshot: pinned_capability.as_ref(),
                        ..Default::default()
                    },
                )
            }
        }
    }

    pub(in crate::runtime) async fn resolve_effective_context_tokens(
        &self,
        agent: &AgentConfig,
        model_override: Option<&str>,
    ) -> Option<usize> {
        if !self.compact_policy.uses_default_context_tokens() {
            return None;
        }
        let live_default = self.live_default_model();
        let effective_model = model_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                (agent.engine == crate::domain::SessionEngine::Api)
                    .then_some(agent.model.as_deref())
                    .flatten()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(live_default.as_str());
        self.llm_client
            .resolve_context_tokens(effective_model)
            .await
    }

    pub(super) fn load_prefix_anchor(
        &self,
        agent_id: &str,
        session_id: &str,
        watermark_seq: i64,
    ) -> Option<EmergencyPrefixAnchor> {
        let mut guard = self
            .prefix_anchors
            .lock()
            .expect("prefix_anchors mutex poisoned");
        let key = (agent_id.to_owned(), session_id.to_owned());
        if let Some(&anchor) = guard.get(&key) {
            if anchor.session_watermark_seq == watermark_seq {
                return Some(anchor);
            }
            guard.remove(&key);
        }
        None
    }

    pub(super) fn load_capability_snapshot(
        &self,
        agent_id: &str,
        session_id: &str,
        watermark_seq: i64,
        model_key: &str,
    ) -> Option<ResolvedCapabilitySnapshot> {
        let mut guard = self
            .session_capability_snapshots
            .lock()
            .expect("session_capability_snapshots mutex poisoned");
        let key = (agent_id.to_owned(), session_id.to_owned());
        if let Some(snap) = guard.get(&key) {
            if snap.session_watermark_seq == watermark_seq && snap.model_key == model_key {
                return Some(snap.clone());
            }
            guard.remove(&key);
        }
        None
    }

    pub(super) fn store_capability_snapshot(
        &self,
        agent_id: &str,
        session_id: &str,
        snap: Option<ResolvedCapabilitySnapshot>,
    ) {
        let mut guard = self
            .session_capability_snapshots
            .lock()
            .expect("session_capability_snapshots mutex poisoned");
        let key = (agent_id.to_owned(), session_id.to_owned());
        match snap {
            Some(s) => {
                guard.insert(key, s);
            }
            None => {
                guard.remove(&key);
            }
        }
    }

    pub fn invalidate_capability_snapshots_for_agent(&self, agent_id: &str) {
        let mut guard = self
            .session_capability_snapshots
            .lock()
            .expect("session_capability_snapshots mutex poisoned");
        guard.retain(|(aid, _), _| aid != agent_id);
    }

    pub(in crate::runtime) fn store_prefix_anchor(
        &self,
        agent_id: &str,
        session_id: &str,
        anchor: Option<EmergencyPrefixAnchor>,
    ) {
        let mut guard = self
            .prefix_anchors
            .lock()
            .expect("prefix_anchors mutex poisoned");
        let key = (agent_id.to_owned(), session_id.to_owned());
        match anchor {
            Some(a) => {
                guard.insert(key, a);
            }
            None => {
                guard.remove(&key);
            }
        }
    }

    pub(in crate::runtime) fn available_acp_agent_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .acp
            .list_agents()
            .into_iter()
            .filter(|a| a.available)
            .map(|a| a.id)
            .collect();
        ids.sort();
        ids
    }

    pub(in crate::runtime) fn available_acp_agent_ids_for_session(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
    ) -> Vec<String> {
        let remote_id = crate::domain::agent::resolve_acp_host_device(
            agent.device_id.as_deref(),
            session.target_device.as_deref(),
            session.acp_device.as_deref(),
        );
        match remote_id {
            Some(dev_id) => {
                let mut ids: Vec<String> = self
                    .list_acp_agents_for_device(Some(&dev_id))
                    .into_iter()
                    .filter(|a| a.available)
                    .map(|a| a.id)
                    .collect();
                ids.sort();
                ids.dedup();
                ids
            }
            None => self.available_acp_agent_ids(),
        }
    }

    pub(super) fn capability_snapshot_model_key(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        canonical_model: &CanonicalModelTarget,
    ) -> String {
        self.context
            .capability_snapshot_model_key(agent, session, Some(canonical_model))
    }
}

fn detect_unclosed_tail_turn(
    entries: &[SessionEntry],
) -> Option<(String, chrono::DateTime<Utc>, usize)> {
    let last_user_idx = entries
        .iter()
        .rposition(|e| e.role == MessageRole::User && !e.content.trim().is_empty())?;
    let tail = &entries[last_user_idx + 1..];
    let has_closing_assistant = tail.iter().any(|e| {
        e.role == MessageRole::Assistant
            && e.tool_calls.is_empty()
            && !e.content.trim().is_empty()
    });
    if has_closing_assistant {
        return None;
    }
    let tool_steps = tail
        .iter()
        .filter(|e| e.role == MessageRole::Tool)
        .count();
    let user_entry = &entries[last_user_idx];
    Some((
        user_entry.content.trim().to_owned(),
        user_entry.created_at,
        tool_steps,
    ))
}

fn format_restart_interrupted_notice(tool_steps: usize) -> String {
    if tool_steps > 0 {
        format!(
            "⚠️ 本轮执行因服务重启中断（已保留此前完成的 {tool_steps} 次工具调用结果）。直接发送「继续」即可接着往下处理，无需重查。"
        )
    } else {
        "⚠️ 本轮执行因服务重启中断。直接发送「继续」即可重试。".to_owned()
    }
}

fn is_internal_non_user_prompt(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    const PREFIXES: &[&str] = &[
        "[系统",
        "[System",
        "[system",
        "[异步",
        "[触发器",
        "[定时",
        "[主脑",
        "[后台",
        "[Delegate",
        "[delegate",
        "[Schedule",
        "[schedule",
        "[Wake",
        "[wake",
        "[Autonomy",
        "[Evolution",
        "<system",
        "<directive",
        "<soul-takeover",
    ];
    PREFIXES.iter().any(|p| trimmed.starts_with(p))
}

fn main_already_has_tail_user(entries: &[SessionEntry], user_msg: &str) -> bool {
    let needle = user_msg.trim();
    entries
        .iter()
        .rev()
        .find(|e| e.role == MessageRole::User && !e.content.trim().is_empty())
        .is_some_and(|e| e.content.trim() == needle)
}

/// Bounded best-effort GC for aged spilled tool-output directories (`data/tool-outputs/*`)
/// so long-running daemons never accumulate unbounded temporary spill files.
fn prune_stale_tool_outputs(dir: &std::path::Path, retention_days: u64, max_remove: usize) -> usize {
    if retention_days == 0 || max_remove == 0 || !dir.is_dir() {
        return 0;
    }
    let Ok(cutoff) =
        std::time::SystemTime::now().checked_sub(std::time::Duration::from_secs(retention_days * 86_400))
        .ok_or(())
    else {
        return 0;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        if removed >= max_remove {
            break;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        if mtime >= cutoff {
            continue;
        }
        let ok = if meta.is_dir() {
            std::fs::remove_dir_all(&path).is_ok()
        } else {
            std::fs::remove_file(&path).is_ok()
        };
        if ok {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    #[test]
    fn prune_stale_tool_outputs_keeps_fresh_entries_and_handles_missing_dir() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope");
        assert_eq!(prune_stale_tool_outputs(&missing, 14, 10), 0);

        let to_dir = dir.path().join("tool-outputs");
        std::fs::create_dir_all(to_dir.join("fresh-session")).unwrap();
        std::fs::write(to_dir.join("fresh-session/out.txt"), "ok").unwrap();
        assert_eq!(prune_stale_tool_outputs(&to_dir, 14, 10), 0);
        assert!(to_dir.join("fresh-session").is_dir());
    }

    fn mk_entry(role: MessageRole, content: &str, with_tool_call: bool) -> SessionEntry {
        SessionEntry {
            seq: 1,
            role,
            content: content.to_owned(),
            thinking: None,
            images: Vec::new(),
            tool_calls: if with_tool_call {
                vec![crate::llm::ToolCall {
                    id: "tc_1".to_owned(),
                    name: "bash".to_owned(),
                    arguments: json!({}),
                }]
            } else {
                Vec::new()
            },
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: Utc::now(),
        }
    }

    #[test]
    fn detects_unclosed_tail_turn_and_ignores_closed_turns() {
        let closed = vec![
            mk_entry(MessageRole::User, "hi", false),
            mk_entry(MessageRole::Assistant, "hello", false),
        ];
        assert!(detect_unclosed_tail_turn(&closed).is_none());

        let interrupted_after_tools = vec![
            mk_entry(MessageRole::User, "hi", false),
            mk_entry(MessageRole::Assistant, "hello", false),
            mk_entry(MessageRole::User, "查动态列表为何为空", false),
            mk_entry(MessageRole::Assistant, "", true),
            mk_entry(MessageRole::Tool, "result 1", false),
            mk_entry(MessageRole::Assistant, "", true),
            mk_entry(MessageRole::Tool, "result 2", false),
        ];
        let (msg, _, steps) = detect_unclosed_tail_turn(&interrupted_after_tools).unwrap();
        assert_eq!(msg, "查动态列表为何为空");
        assert_eq!(steps, 2);
        assert!(format_restart_interrupted_notice(steps).contains("2 次工具调用结果"));
        assert!(!is_internal_non_user_prompt(&msg));
        assert!(is_internal_non_user_prompt("[系统唤醒] 检查后台任务"));
    }

    #[tokio::test]
    async fn prune_aged_closed_fork_sessions_only_removes_expired_closed_forks() {
        use crate::domain::SessionStatus;
        let tmp = tempfile::tempdir().unwrap();
        let paths = crate::domain::DataPaths::from_data_dir(tmp.path().join(".data"));
        let store = crate::domain::SessionStore::new(paths.clone());

        let old_ts = Utc::now() - chrono::Duration::hours(96);
        let fresh_ts = Utc::now() - chrono::Duration::hours(6);

        let mut aged_closed_fork = HotSession::new_main(HUB_AGENT_ID);
        aged_closed_fork.id = "fork-aged01".to_owned();
        aged_closed_fork.kind = SessionKind::Fork;
        aged_closed_fork.status = SessionStatus::Closed;
        aged_closed_fork.updated_at = old_ts;
        store.create(&aged_closed_fork).await.unwrap();

        let mut fresh_closed_fork = aged_closed_fork.clone();
        fresh_closed_fork.id = "fork-fresh01".to_owned();
        fresh_closed_fork.updated_at = fresh_ts;
        store.create(&fresh_closed_fork).await.unwrap();

        let mut aged_active_fork = aged_closed_fork.clone();
        aged_active_fork.id = "fork-active01".to_owned();
        aged_active_fork.status = SessionStatus::Active;
        store.create(&aged_active_fork).await.unwrap();

        let mut aged_closed_chat = HotSession::new_main(HUB_AGENT_ID);
        aged_closed_chat.id = "chat-aged01".to_owned();
        aged_closed_chat.status = SessionStatus::Closed;
        aged_closed_chat.updated_at = old_ts;
        store.create(&aged_closed_chat).await.unwrap();

        let removed = store
            .prune_aged_closed_fork_sessions(HUB_AGENT_ID, 72, 10)
            .await
            .unwrap();
        assert_eq!(removed, 1);
        assert!(store.get(HUB_AGENT_ID, "fork-aged01").await.is_err());
        assert!(store.get(HUB_AGENT_ID, "fork-fresh01").await.is_ok());
        assert!(store.get(HUB_AGENT_ID, "fork-active01").await.is_ok());
        assert!(store.get(HUB_AGENT_ID, "chat-aged01").await.is_ok());
    }
}
