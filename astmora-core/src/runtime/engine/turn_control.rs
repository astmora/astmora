use super::*;

struct ActiveCancelDropGuard<'a> {
    runtime: &'a Runtime,
    agent_id: String,
    session_id: String,
    turn_id: u64,
}

impl Drop for ActiveCancelDropGuard<'_> {
    fn drop(&mut self) {
        self.runtime
            .clear_cancel(&self.agent_id, &self.session_id, self.turn_id);
    }
}

impl Runtime {
    /// Wait without busy-polling until every active turn, background fork, async delegation,
    /// collab worker, callback delivery, and in-flight compaction finishes.
    /// Returns `true` when idle is reached, or `false` if `timeout` elapses first.
    pub async fn wait_until_idle(&self, timeout: Option<std::time::Duration>) -> bool {
        let wait_loop = async {
            loop {
                let notified = self.idle_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.runtime_status().idle_for_upgrade {
                    return true;
                }
                notified.await;
            }
        };
        match timeout {
            Some(dur) => tokio::time::timeout(dur, wait_loop).await.unwrap_or(false),
            None => wait_loop.await,
        }
    }

    pub(super) fn clear_session_ephemeral_state(&self, agent_id: &str, session_id: &str) {
        let key = (agent_id.to_owned(), session_id.to_owned());
        {
            let mut guard = self
                .session_board_digests
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.remove(&key);
        }
        {
            let mut guard = self
                .session_hot_memory_snapshots
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.remove(&key);
        }
        {
            let mut guard = self
                .steering_queues
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.remove(&key);
        }
        {
            let mut guard = self
                .session_origin_devices
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.remove(&key);
        }
    }

    /// Lightweight teardown for `keep_open = true` forks that are closed-but-reusable:
    /// clears transient turn/approval/steering state while preserving frozen KV prefix snapshots
    /// (`prefix_anchor`, `capability_snapshot`, `session_board_digests`,
    /// `session_hot_memory_snapshots`) so `reuse_session_id` resumes with warm Round-1 KV hits.
    pub(in crate::runtime) fn cleanup_warm_keep_open_session_state(
        &self,
        agent_id: &str,
        session_id: &str,
    ) {
        let key = (agent_id.to_owned(), session_id.to_owned());
        {
            let mut guard = self
                .steering_queues
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.remove(&key);
        }
        {
            let mut guard = self
                .session_origin_devices
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.remove(&key);
        }
        self.approvals.clear_session(agent_id, session_id);
        self.distill_state.clear_session(agent_id, session_id);
        if session_id != MAIN_SESSION_ID {
            let _ = self.board.clear_attention(agent_id, session_id);
            let mut map = self
                .session_turn_locks
                .lock()
                .expect("session_turn_locks poisoned");
            if let Some(lock) = map.get(&key) {
                if Arc::strong_count(lock) == 1 {
                    map.remove(&key);
                }
            }
        }
    }

    pub(in crate::runtime) fn cleanup_closed_session_state(
        &self,
        agent_id: &str,
        session_id: &str,
    ) {
        self.store_prefix_anchor(agent_id, session_id, None);
        self.store_capability_snapshot(agent_id, session_id, None);
        self.clear_session_ephemeral_state(agent_id, session_id);
        self.approvals.clear_session(agent_id, session_id);
        self.distill_state.clear_session(agent_id, session_id);
        if session_id != MAIN_SESSION_ID {
            let _ = self.board.clear_attention(agent_id, session_id);
            let mut map = self
                .session_turn_locks
                .lock()
                .expect("session_turn_locks poisoned");
            let key = (agent_id.to_owned(), session_id.to_owned());
            if let Some(lock) = map.get(&key) {
                if Arc::strong_count(lock) == 1 {
                    map.remove(&key);
                }
            }
        }
    }

    pub fn is_session_running(&self, agent_id: &str, session_id: &str) -> bool {
        let state = self.cancel_state.lock().expect("cancel state poisoned");
        state
            .active
            .contains_key(&(agent_id.to_owned(), session_id.to_owned()))
    }

    /// Queue a non-interrupting mid-turn steering message delivered at the next LLM round
    /// boundary (or before the turn exits with empty tool calls). Returns pending queue length.
    pub fn steer(
        &self,
        agent_id: &str,
        session_id: &str,
        message: impl Into<String>,
        images: Vec<ImageAttachment>,
    ) -> usize {
        let msg = message.into();
        if msg.trim().is_empty() && images.is_empty() {
            return 0;
        }
        let preview = msg.trim().to_owned();
        let key = (agent_id.to_owned(), session_id.to_owned());
        let pending_count = {
            let mut guard = self
                .steering_queues
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let q = guard.entry(key).or_default();
            q.push_back(SteeringMessage {
                content: msg,
                images,
            });
            q.len()
        };
        self.publish_event(
            agent_id,
            &None,
            RuntimeEvent::SteerQueued {
                session_id: session_id.to_owned(),
                message: preview,
                pending_count,
            },
        );
        pending_count
    }

    pub(super) async fn drain_and_persist_steering(
        &self,
        agent: &AgentConfig,
        session: &mut HotSession,
        events: &Option<mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<bool, DomainError> {
        let items: Vec<SteeringMessage> = {
            let key = (agent.id.clone(), session.id.clone());
            let mut guard = self
                .steering_queues
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard
                .get_mut(&key)
                .map(|q| q.drain(..).collect())
                .unwrap_or_default()
        };
        if items.is_empty() {
            return Ok(false);
        }
        let now = Utc::now();
        let mut entries = Vec::with_capacity(items.len());
        let mut applied_events = Vec::with_capacity(items.len());
        for item in items {
            let seq = self.archive.append(&NewHistoryEntry {
                agent_id: &agent.id,
                session_id: &session.id,
                session_kind: session.kind,
                role: MessageRole::User,
                content: &item.content,
                thinking: None,
                tool_calls: &[],
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                created_at: now,
            })?;
            applied_events.push((seq, item.content.clone()));
            entries.push(SessionEntry {
                seq,
                role: MessageRole::User,
                content: item.content,
                thinking: None,
                images: item.images,
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                tool_paths: Vec::new(),
                responses_output: Vec::new(),
                created_at: now,
            });
        }
        *session = self
            .sessions
            .append_entries(&agent.id, &session.id, entries)
            .await?;
        for (user_seq, message) in applied_events {
            self.publish_event(
                &agent.id,
                events,
                RuntimeEvent::SteerApplied {
                    session_id: session.id.clone(),
                    user_seq,
                    message,
                },
            );
        }
        Ok(true)
    }

    /// Close a non-main session, cancelling any running background worker and releasing any
    /// pooled ACP subprocess for that window first.
    pub async fn close_session(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<bool, DomainError> {
        let was_stopped = self.stop(agent_id, session_id);
        if let Ok(existing) = self.sessions.get(agent_id, session_id).await {
            self.close_acp_window_on_host(
                existing.acp_host_device.as_deref(),
                agent_id,
                session_id,
            )
            .await;
        }
        self.acp.close_window(agent_id, session_id).await;
        self.ptys.close_for_session(agent_id, session_id);
        if let Some(wt_root) = self.worktrees.worktree_root_for_session(session_id) {
            self.lsp.shutdown_workspace(&wt_root).await;
        }
        let _ = self.worktrees.finalize_after_fork(session_id);
        let res = match self.sessions.close_and_remove(agent_id, session_id).await {
            Ok(()) => Ok(was_stopped),
            Err(DomainError::SessionNotFound { .. }) if was_stopped => Ok(true),
            Err(err) => Err(err),
        };
        self.cleanup_closed_session_state(agent_id, session_id);
        res
    }

    /// Archive an idle non-main, non-Triad session by marking it `SessionStatus::Closed` and
    /// releasing any pooled ACP subprocess/PTY while preserving the full transcript JSON and
    /// SQLite `chat_history` for inspection or related-task window reuse.
    /// Returns `Ok(true)` if the session transitioned from `Active` to `Closed`.
    pub async fn archive_session(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<bool, DomainError> {
        if session_id == crate::domain::MAIN_SESSION_ID
            || crate::domain::is_triad_session_id(session_id)
            || crate::domain::is_hub_mind_session_id(session_id)
        {
            return Ok(false);
        }
        if self.is_session_active(agent_id, session_id) {
            return Ok(false);
        }
        let existing = match self.sessions.get(agent_id, session_id).await {
            Ok(s) => s,
            Err(DomainError::SessionNotFound { .. }) => return Ok(false),
            Err(err) => return Err(err),
        };
        if existing.status == crate::domain::SessionStatus::Closed {
            return Ok(false);
        }
        self.close_acp_window_on_host(existing.acp_host_device.as_deref(), agent_id, session_id)
            .await;
        self.acp.close_window(agent_id, session_id).await;
        self.ptys.close_for_session(agent_id, session_id);
        if let Some(wt_root) = self.worktrees.worktree_root_for_session(session_id) {
            self.lsp.shutdown_workspace(&wt_root).await;
        }
        let _ = self.worktrees.finalize_after_fork(session_id);
        self.sessions.mark_closed(agent_id, session_id).await?;
        self.cleanup_closed_session_state(agent_id, session_id);
        Ok(true)
    }

    pub(in crate::runtime) fn register_cancel(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> (u64, watch::Receiver<bool>) {
        let turn_id = self.next_turn_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = watch::channel(false);
        let mut state = self.cancel_state.lock().expect("cancel state poisoned");
        if let Some((_, prev)) = state
            .active
            .insert((agent_id.to_owned(), session_id.to_owned()), (turn_id, tx))
        {
            let _ = prev.send(true);
        }
        (turn_id, rx)
    }

    fn register_user_cancel(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> (u64, watch::Receiver<bool>, UserWaitGuard) {
        let turn_id = self.next_turn_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = watch::channel(false);
        let key = (agent_id.to_owned(), session_id.to_owned());
        let mut state = self.cancel_state.lock().expect("cancel state poisoned");
        *state.waiting_user_turns.entry(key.clone()).or_insert(0) += 1;
        if let Some((_, prev)) = state.active.insert(key.clone(), (turn_id, tx)) {
            let _ = prev.send(true);
        }
        let guard = UserWaitGuard {
            state: self.cancel_state.clone(),
            idle_notify: self.idle_notify.clone(),
            key,
            released: false,
        };
        (turn_id, rx, guard)
    }

    /// Atomically install a preemptible cancel handle for a background callback turn ONLY if no
    /// user-initiated turn is already waiting on `session_turn_lock`.
    pub(in crate::runtime) fn try_register_callback_cancel(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Option<(u64, watch::Receiver<bool>)> {
        let key = (agent_id.to_owned(), session_id.to_owned());
        let mut state = self.cancel_state.lock().expect("cancel state poisoned");
        if state.waiting_user_turns.get(&key).copied().unwrap_or(0) > 0 {
            return None;
        }
        let turn_id = self.next_turn_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = watch::channel(false);
        state.active.insert(key, (turn_id, tx));
        Some((turn_id, rx))
    }

    /// Remove the active cancel sender ONLY if it still belongs to `turn_id`, preventing a
    /// finishing/cancelled earlier turn from deleting a newer concurrent turn's cancel handle.
    pub(in crate::runtime) fn clear_cancel(&self, agent_id: &str, session_id: &str, turn_id: u64) {
        {
            let mut state = self.cancel_state.lock().expect("cancel state poisoned");
            let key = (agent_id.to_owned(), session_id.to_owned());
            if let Some((current_id, _)) = state.active.get(&key) {
                if *current_id == turn_id {
                    state.active.remove(&key);
                }
            }
        }
        self.notify_idle_change();
    }

    pub(in crate::runtime) fn session_turn_lock(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Arc<AsyncMutex<()>> {
        let mut map = self
            .session_turn_locks
            .lock()
            .expect("session_turn_locks poisoned");
        map.entry((agent_id.to_owned(), session_id.to_owned()))
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    /// Atomically appends a clean `(user_message, assistant_reply)` exchange to `(agent_id,
    /// session_id)` while holding that session's `session_turn_lock`.
    ///
    /// Used by Single-Brain v5.2 to:
    /// 1. Mirror P0 responses back into caller tabs (`main` / `chat-*`),
    /// 2. Squash-Merge concurrent `bg-live-*` multi-window forks back into `brain-ops` without
    ///    ever colliding with an in-flight turn's `sessions.save(&session)`, and
    /// 3. Mirror `FrontDeskFast` exchanges into `brain-ops` for 100% zero-gap continuity.
    pub async fn append_exchange_serialized(
        &self,
        agent_id: &str,
        session_id: &str,
        user_message: &str,
        assistant_reply: &str,
        origin: &str,
        started_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<usize, DomainError> {
        let (user_seq, assistant_seq) = self
            .append_exchange_serialized_with_seqs(
                agent_id,
                session_id,
                user_message,
                assistant_reply,
                origin,
                started_at,
            )
            .await?;
        Ok(usize::from(user_seq.is_some()) + usize::from(assistant_seq.is_some()))
    }

    /// Same as [`Self::append_exchange_serialized`], returning the persisted
    /// `(user_seq, assistant_seq)` in the target session so callers forwarding
    /// `RuntimeEvent::Done` across Single-Brain tabs can rewrite `assistant_seq`
    /// to match the mirrored tab entry (preventing duplicate streaming bubbles).
    pub async fn append_exchange_serialized_with_seqs(
        &self,
        agent_id: &str,
        session_id: &str,
        user_message: &str,
        assistant_reply: &str,
        origin: &str,
        started_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<(Option<i64>, Option<i64>), DomainError> {
        let sid = session_id.trim();
        if sid.is_empty() || (user_message.trim().is_empty() && assistant_reply.trim().is_empty()) {
            return Ok((None, None));
        }
        let turn_lock = self.session_turn_lock(agent_id, sid);
        let _turn_guard = turn_lock.lock().await;

        let session = if sid == MAIN_SESSION_ID {
            self.sessions.load_or_create_main(agent_id).await?
        } else if crate::domain::is_hub_mind_session_id(sid) {
            self.sessions.load_or_create_hub_mind(agent_id, sid).await?
        } else {
            match self.sessions.get(agent_id, sid).await {
                Ok(s) => s,
                Err(_) => {
                    let mut fresh = HotSession::new_main(agent_id);
                    fresh.id = sid.to_owned();
                    self.sessions.create(&fresh).await?;
                    fresh
                }
            }
        };

        let finished_at = chrono::Utc::now().max(started_at);
        let mut new_entries = Vec::with_capacity(2);
        let mut user_seq: Option<i64> = None;
        let mut assistant_seq: Option<i64> = None;
        if !user_message.trim().is_empty() {
            let seq = self.archive.append_with_origin(
                &crate::domain::NewHistoryEntry {
                    agent_id,
                    session_id: &session.id,
                    session_kind: session.kind,
                    role: crate::llm::MessageRole::User,
                    content: user_message,
                    thinking: None,
                    tool_calls: &[],
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    created_at: started_at,
                },
                Some(origin),
            )?;
            user_seq = Some(seq);
            new_entries.push(crate::domain::SessionEntry {
                seq,
                role: crate::llm::MessageRole::User,
                content: user_message.to_owned(),
                thinking: None,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                tool_paths: Vec::new(),
                responses_output: Vec::new(),
                created_at: started_at,
            });
        }
        if !assistant_reply.trim().is_empty() {
            let seq = self.archive.append_with_origin(
                &crate::domain::NewHistoryEntry {
                    agent_id,
                    session_id: &session.id,
                    session_kind: session.kind,
                    role: crate::llm::MessageRole::Assistant,
                    content: assistant_reply,
                    thinking: None,
                    tool_calls: &[],
                    tool_call_id: None,
                    tool_name: None,
                    tool_path: None,
                    created_at: finished_at,
                },
                Some(origin),
            )?;
            assistant_seq = Some(seq);
            new_entries.push(crate::domain::SessionEntry {
                seq,
                role: crate::llm::MessageRole::Assistant,
                content: assistant_reply.to_owned(),
                thinking: None,
                images: Vec::new(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                tool_name: None,
                tool_path: None,
                tool_paths: Vec::new(),
                responses_output: Vec::new(),
                created_at: finished_at,
            });
        }
        if !new_entries.is_empty() {
            self.sessions
                .append_entries(agent_id, &session.id, new_entries)
                .await?;
        }
        drop(_turn_guard);

        if sid == crate::domain::BRAIN_OPS_SESSION_ID {
            let _ = self.maybe_trigger_host_compact(agent_id, sid, None).await;
        }
        Ok((user_seq, assistant_seq))
    }

    pub(in crate::runtime) fn cleanup_turn_lock_if_idle(
        &self,
        agent_id: &str,
        session_id: &str,
        lock: &Arc<AsyncMutex<()>>,
    ) {
        if session_id == MAIN_SESSION_ID {
            return;
        }
        let mut map = self
            .session_turn_locks
            .lock()
            .expect("session_turn_locks poisoned");
        let key = (agent_id.to_owned(), session_id.to_owned());
        if let Some(existing) = map.get(&key) {
            if Arc::ptr_eq(existing, lock) && Arc::strong_count(lock) == 2 {
                map.remove(&key);
            }
        }
    }

    /// Execute one full conversational turn on a session (main or forked), streaming `RuntimeEvent`s.
    /// Concurrent turns on the same `(agent_id, session_id)` cancel the prior turn and wait for
    /// it to unwind cleanly before mutating hot session state.
    pub async fn run_turn(
        &self,
        req: TurnRequest,
        events: Option<mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<TurnOutcome, DomainError> {
        let agent = self.agents.get(&req.agent_id)?;
        let session_id = if req.session_id.trim().is_empty() {
            MAIN_SESSION_ID.to_owned()
        } else {
            req.session_id.trim().to_owned()
        };

        let (turn_id, mut cancel_rx, mut wait_guard) =
            self.register_user_cancel(&agent.id, &session_id);
        let _cancel_drop_guard = ActiveCancelDropGuard {
            runtime: self,
            agent_id: agent.id.clone(),
            session_id: session_id.clone(),
            turn_id,
        };
        let turn_lock = self.session_turn_lock(&agent.id, &session_id);
        let result = {
            let _turn_guard = turn_lock.lock().await;
            wait_guard.release();
            if *cancel_rx.borrow() {
                Err(DomainError::Storage("turn cancelled".into()))
            } else {
                // Fold any already-completed background fork callbacks directly into hot history
                // before this user message so the model sees them immediately in this turn.
                let flushed_callbacks = self
                    .flush_pending_callbacks_into_session(&agent.id, &session_id, events.as_ref())
                    .await
                    .ok()
                    .flatten();
                let mut session = if session_id == MAIN_SESSION_ID {
                    self.sessions.load_or_create_main(&agent.id).await?
                } else if crate::domain::is_hub_mind_session_id(&session_id) {
                    self.sessions
                        .load_or_create_hub_mind(&agent.id, &session_id)
                        .await?
                } else if crate::domain::is_mesh_ask_session_id(&session_id) {
                    // One-shot cross-device Q&A sessions are materialized on first turn
                    // instead of 500-ing with SessionNotFound.
                    self.sessions
                        .get_or_create_mesh_ask(&agent.id, &session_id)
                        .await?
                } else {
                    self.sessions.get(&agent.id, &session_id).await?
                };
                if session.id.starts_with("chat-")
                    && session
                        .goal
                        .as_deref()
                        .map(str::trim)
                        .unwrap_or("")
                        .is_empty()
                {
                    if let Some(auto_title) =
                        crate::domain::derive_session_title_from_text(&req.message)
                    {
                        if let Ok(updated) = self
                            .sessions
                            .set_goal_if_empty(&agent.id, &session.id, &auto_title)
                            .await
                        {
                            session = updated;
                        }
                    }
                }
                let (effective_engine, effective_model_override) = self
                    .resolve_effective_turn_engine(&agent, &session, req.model_override.as_deref())
                    .await;
                let pre_turn_max_seq = session.entries.last().map(|e| e.seq).unwrap_or(0);
                let (engine_label, is_acp) = match &effective_engine {
                    crate::domain::SessionEngine::Acp { agent_id } => {
                        (format!("acp:{agent_id}"), true)
                    }
                    crate::domain::SessionEngine::Api => ("api".to_owned(), false),
                };
                self.checkpoints.begin_turn(
                    &agent.id,
                    &session_id,
                    &engine_label,
                    &req.message,
                    pre_turn_max_seq,
                    &self.workspace_root,
                    is_acp,
                );

                let turn_res = match effective_engine {
                    crate::domain::SessionEngine::Acp { agent_id: acp_id } => {
                        self.run_acp_session_turn(
                            &agent,
                            session,
                            &acp_id,
                            &req.message,
                            req.images,
                            flushed_callbacks.as_deref(),
                            effective_model_override,
                            events.clone(),
                            &mut cancel_rx,
                        )
                        .await
                    }
                    crate::domain::SessionEngine::Api => {
                        self.run_session_loop(
                            &agent,
                            session,
                            &req.message,
                            req.images,
                            effective_model_override,
                            events.clone(),
                            &mut cancel_rx,
                            0,
                            CollabTrace::default(),
                        )
                        .await
                    }
                };
                // Always finalize checkpoint so even partial edits before an error/cancel can be rewound!
                let _ = self.checkpoints.finish_turn(&agent.id, &session_id);
                turn_res
            }
        };
        self.clear_cancel(&agent.id, &session_id, turn_id);
        self.cleanup_turn_lock_if_idle(&agent.id, &session_id, &turn_lock);

        match &result {
            Ok(outcome) => {
                // Auto-clear leftover non-DAG window attention once a turn completes cleanly
                // (covers both API turns after nudges/non-strict mode and ACP turns that have no
                // `window_attention` tool), so completed goals never linger indefinitely in UI.
                if let Ok(att) = self.board.get_attention(&agent.id, &session_id) {
                    let linked_to_dag = att
                        .current_focus
                        .as_ref()
                        .and_then(|f| f.dag_id.as_ref())
                        .is_some();
                    if !att.is_idle() && !linked_to_dag {
                        let _ =
                            self.clear_window_attention(&agent.id, &session_id, events.as_ref());
                    }
                }
                // Hard anti-recursion guard: Triad governance, hub fixed brains, ephemeral
                // background workers (`bg-*`), and Compact sessions NEVER fire turn-complete hooks.
                let is_internal_session = crate::domain::is_triad_session_id(&session_id)
                    || crate::domain::is_hub_mind_session_id(&session_id)
                    || session_id.starts_with("bg-")
                    || session_id.starts_with("compact-");
                if !is_internal_session {
                    self.extensions.notify_turn_complete(&agent, outcome).await;
                }
                // Non-blocking host threshold check: compact interactive tabs (`main`/`chat-*`)
                // AND every agent's Single True Brain (`brain-ops`) when above soft watermark.
                let compactable = session_id == MAIN_SESSION_ID
                    || session_id.starts_with("chat-")
                    || session_id == crate::domain::BRAIN_OPS_SESSION_ID;
                if compactable {
                    let _ = self
                        .maybe_trigger_host_compact(&agent.id, &session_id, events.clone())
                        .await;
                }
            }
            Err(err) => {
                self.publish_event(
                    &agent.id,
                    &events,
                    RuntimeEvent::Error {
                        session_id,
                        message: err.to_string(),
                    },
                );
            }
        }
        result
    }
}
