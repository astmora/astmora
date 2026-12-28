use super::*;

impl Runtime {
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
                if summary.kind != SessionKind::Main {
                    continue;
                }
                let Ok(sess) = self.sessions.get(&agent.id, &summary.id).await else {
                    continue;
                };
                let dangling = sess.dangling_tail_tool_calls();
                if dangling.is_empty() {
                    continue;
                }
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
            }
        }

        Ok((recovered_tasks.len(), cleaned_sessions))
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
