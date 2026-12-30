use super::*;

impl Runtime {
    pub fn set_remote_acp_executor(&self, executor: Option<Arc<dyn RemoteAcpExecutor>>) {
        self.extensions.set_remote_acp_executor(executor);
    }

    /// Install or clear a pluggable external KnowledgeProvider (e.g. `astmora-library` KB or 3rd-party).
    pub fn set_knowledge_provider(&self, provider: Option<Arc<dyn KnowledgeProvider>>) {
        self.extensions.set_knowledge_provider(provider);
    }

    pub fn knowledge_provider(&self) -> Option<Arc<dyn KnowledgeProvider>> {
        self.extensions.knowledge_provider()
    }

    /// List available ACP agents on either the local server (`device_id = None`) or a specific
    /// registered remote device (`device_id = Some(id)`).
    pub fn list_acp_agents_for_device(
        &self,
        device_id: Option<&str>,
    ) -> Vec<crate::llm::AcpAgentInfo> {
        match device_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => self
                .extensions
                .remote_acp_executor()
                .map(|exec| exec.list_agents(id))
                .unwrap_or_default(),
            None => self.acp.list_agents(),
        }
    }

    /// Probe an ACP agent's modes & models on either the local server (`None`) or a remote device.
    pub async fn probe_acp_agent_for_device(
        &self,
        device_id: Option<&str>,
        acp_agent: &str,
    ) -> Option<crate::llm::AcpAgentInfo> {
        match device_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => {
                let exec = self.extensions.remote_acp_executor()?;
                exec.probe_agent(id, acp_agent).await
            }
            None => self.acp.probe_agent(acp_agent, &self.workspace_root).await,
        }
    }

    pub(in crate::runtime) async fn close_acp_window_on_host(
        &self,
        host_device: Option<&str>,
        agent_id: &str,
        window_id: &str,
    ) {
        match host_device.map(str::trim).filter(|s| !s.is_empty()) {
            Some(device_id) => {
                if let Some(exec) = self.extensions.remote_acp_executor() {
                    exec.close_window(device_id, agent_id, window_id).await;
                }
            }
            None => {
                self.acp.close_window(agent_id, window_id).await;
            }
        }
    }

    pub(super) fn classify_call_safety(&self, name: &str, arguments: &Value) -> ToolSafetyClass {
        let builtin = classify_tool_safety(name, arguments);
        if builtin != ToolSafetyClass::ExclusiveSerial {
            return builtin;
        }
        self.extensions
            .classify_external_tool_safety(name, arguments)
            .unwrap_or(ToolSafetyClass::ExclusiveSerial)
    }

    pub fn list_checkpoints(&self, agent_id: &str, session_id: &str) -> Vec<CheckpointSummary> {
        self.checkpoints.list(agent_id, session_id)
    }

    pub fn rewind_undo_summary(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Option<RewindUndoSummary> {
        self.checkpoints.rewind_undo_summary(agent_id, session_id)
    }

    pub fn undo_last_rewind(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<UndoRewindReport, DomainError> {
        self.checkpoints.undo_last_rewind(agent_id, session_id)
    }

    /// Roll back workspace files (and optionally hot conversation entries) to before `checkpoint_id`
    /// (or the most recent checkpoint when `checkpoint_id` is `None`).
    pub async fn rewind_to_checkpoint(
        &self,
        agent_id: &str,
        session_id: &str,
        checkpoint_id: Option<&str>,
        rewind_chat: bool,
    ) -> Result<RewindReport, DomainError> {
        let mut report = self
            .checkpoints
            .rewind(agent_id, session_id, checkpoint_id)?;
        if rewind_chat {
            let _ = self.tasks.cancel_inflight_compact(
                agent_id,
                session_id,
                "cancelled by checkpoint rewind",
            );
            self.acp.close_window(agent_id, session_id).await;
            self.store_prefix_anchor(agent_id, session_id, None);
            self.store_capability_snapshot(agent_id, session_id, None);
            self.clear_session_ephemeral_state(agent_id, session_id);
            let _ = self
                .sessions
                .rewind_entries_to(agent_id, session_id, report.pre_turn_max_seq)
                .await?;
            report.chat_rewound = true;
        }
        Ok(report)
    }

    /// List all non-destructive Session Tree branches (`/tree`) for `(agent_id, session_id)`.
    pub async fn list_session_tree(
        &self,
        agent_id: &str,
        session_id: &str,
    ) -> Result<Vec<crate::runtime::session_tree::BranchSummaryView>, DomainError> {
        let session = if session_id == MAIN_SESSION_ID {
            self.sessions.load_or_create_main(agent_id).await?
        } else {
            self.sessions.get(agent_id, session_id).await?
        };
        Ok(self
            .session_trees
            .list_branches(agent_id, session_id, &session))
    }

    /// Branch non-destructively from `fork_seq` (inclusive), preserving the current branch
    /// (with a Git Shadow Tree code snapshot) and optionally carrying a concise summary of the
    /// abandoned branch's touched files & tools onto the new branch.
    pub async fn branch_session_tree(
        &self,
        agent_id: &str,
        session_id: &str,
        fork_seq: i64,
        label: Option<&str>,
        carry_abandoned_summary: bool,
    ) -> Result<crate::runtime::session_tree::BranchMutationResult, DomainError> {
        let session = if session_id == MAIN_SESSION_ID {
            self.sessions.load_or_create_main(agent_id).await?
        } else {
            self.sessions.get(agent_id, session_id).await?
        };
        let ws = session
            .cwd
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| self.workspace_root.clone());
        let res = self.session_trees.branch_from(
            agent_id,
            session_id,
            &session,
            fork_seq,
            label,
            Some(&ws),
            carry_abandoned_summary,
        )?;
        let _ = self.tasks.cancel_inflight_compact(
            agent_id,
            session_id,
            "cancelled by session tree branch",
        );
        self.acp.close_window(agent_id, session_id).await;
        self.store_prefix_anchor(agent_id, session_id, None);
        self.store_capability_snapshot(agent_id, session_id, None);
        self.clear_session_ephemeral_state(agent_id, session_id);
        let _ = self
            .sessions
            .replace_entries_and_summary(
                agent_id,
                session_id,
                res.entries.clone(),
                res.summary.clone(),
            )
            .await?;
        Ok(res)
    }

    /// Switch back to any previously saved Session Tree branch, saving the active branch first
    /// and optionally restoring the target branch's Git Shadow Tree workspace snapshot.
    pub async fn switch_session_tree_branch(
        &self,
        agent_id: &str,
        session_id: &str,
        branch_id: &str,
        restore_files: bool,
    ) -> Result<crate::runtime::session_tree::BranchMutationResult, DomainError> {
        let session = if session_id == MAIN_SESSION_ID {
            self.sessions.load_or_create_main(agent_id).await?
        } else {
            self.sessions.get(agent_id, session_id).await?
        };
        let ws = session
            .cwd
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| self.workspace_root.clone());
        let res = self.session_trees.switch_branch(
            agent_id,
            session_id,
            &session,
            branch_id,
            Some(&ws),
            restore_files,
        )?;
        let _ = self.tasks.cancel_inflight_compact(
            agent_id,
            session_id,
            "cancelled by session tree switch",
        );
        self.acp.close_window(agent_id, session_id).await;
        self.store_prefix_anchor(agent_id, session_id, None);
        self.store_capability_snapshot(agent_id, session_id, None);
        self.clear_session_ephemeral_state(agent_id, session_id);
        let _ = self
            .sessions
            .replace_entries_and_summary(
                agent_id,
                session_id,
                res.entries.clone(),
                res.summary.clone(),
            )
            .await?;
        Ok(res)
    }

    /// Create a new interactive chat session (`SessionKind::Main`) for `agent_id` alongside `main`,
    /// allowing multi-thread conversations without erasing previous history.
    pub async fn create_chat_session(
        &self,
        agent_id: &str,
        title: Option<&str>,
    ) -> Result<HotSession, DomainError> {
        let (session, _) = self
            .create_chat_session_with_options(agent_id, title, false)
            .await?;
        Ok(session)
    }

    /// Create a new interactive chat session with optional isolated Git Worktree provisioning.
    pub async fn create_chat_session_with_options(
        &self,
        agent_id: &str,
        title: Option<&str>,
        worktree: bool,
    ) -> Result<(HotSession, Option<crate::runtime::worktree::WorktreeRecord>), DomainError> {
        self.create_chat_session_in_repo(agent_id, title, worktree, None)
            .await
    }

    /// Create a new interactive chat session with optional isolated Git Worktree anchored at
    /// `worktree_repo_override` (useful for multi-repo projects) or the agent's default base cwd.
    pub async fn create_chat_session_in_repo(
        &self,
        agent_id: &str,
        title: Option<&str>,
        worktree: bool,
        worktree_repo_override: Option<&std::path::Path>,
    ) -> Result<(HotSession, Option<crate::runtime::worktree::WorktreeRecord>), DomainError> {
        let agent = self.agents.get(agent_id)?;
        let main_session = self.sessions.get(&agent.id, MAIN_SESSION_ID).await.ok();
        let initial_engine = main_session
            .as_ref()
            .map(|m| m.effective_engine(&agent.engine))
            .unwrap_or_else(|| agent.engine.clone());
        let id = format!("chat-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let mut session = HotSession::new_main_with_engine(&agent.id, initial_engine);
        session.id = id.clone();
        if let Some(ref main) = main_session {
            session.acp_device = main.acp_device.clone();
            session.acp_mode = main.acp_mode.clone();
            session.acp_model = main.acp_model.clone();
        }
        let clean_title = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        session.goal = clean_title.clone();
        let worktree_rec = if worktree {
            let repo_cwd = worktree_repo_override
                .map(std::path::Path::to_path_buf)
                .unwrap_or_else(|| self.resolve_agent_base_cwd(&agent));
            let goal_str = clean_title.as_deref().unwrap_or("独立 Worktree 会话");
            let wt = self
                .worktrees
                .create(&repo_cwd, &agent.id, &id, goal_str)
                .map_err(DomainError::InvalidInput)?;
            session.cwd = Some(wt.path.display().to_string());
            Some(wt)
        } else if let Some(dir) = worktree_repo_override {
            session.cwd = Some(dir.display().to_string());
            None
        } else {
            None
        };
        if let Err(err) = self.sessions.create(&session).await {
            if let Some(ref wt) = worktree_rec {
                let _ = self.worktrees.discard(&wt.id, true);
            }
            return Err(err);
        }
        Ok((session, worktree_rec))
    }

    /// Fork an interactive chat session (`SessionKind::Main`) from an existing session,
    /// optionally truncating history at `through_seq` (inclusive), and mirroring the copied
    /// transcript into `ArchiveStore` so history queries immediately see the forked branch.
    pub async fn fork_chat_session(
        &self,
        agent_id: &str,
        source_session_id: &str,
        through_seq: Option<i64>,
        title: Option<&str>,
    ) -> Result<HotSession, DomainError> {
        let agent = self.agents.get(agent_id)?;
        let source = if source_session_id == MAIN_SESSION_ID {
            self.sessions.load_or_create_main(agent_id).await?
        } else {
            self.sessions.get(agent_id, source_session_id).await?
        };
        let mut copied_entries = Vec::new();
        for entry in &source.entries {
            if let Some(max_seq) = through_seq {
                if entry.seq > max_seq {
                    continue;
                }
            }
            copied_entries.push(entry.clone());
        }
        if let Some(max_seq) = through_seq {
            if copied_entries.is_empty() && !source.entries.is_empty() {
                return Err(DomainError::InvalidInput(format!(
                    "message seq {max_seq} not found in session `{source_session_id}`"
                )));
            }
        }

        let new_id = format!("chat-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let mut archived_entries = Vec::with_capacity(copied_entries.len());
        for mut entry in copied_entries {
            let new_seq = self.archive.append(&NewHistoryEntry {
                agent_id: &agent.id,
                session_id: &new_id,
                session_kind: SessionKind::Main,
                role: entry.role,
                content: &entry.content,
                thinking: entry.thinking.as_deref(),
                tool_calls: &entry.tool_calls,
                tool_call_id: entry.tool_call_id.as_deref(),
                tool_name: entry.tool_name.as_deref(),
                tool_path: entry.tool_path.as_deref(),
                created_at: entry.created_at,
            })?;
            entry.seq = new_seq;
            archived_entries.push(entry);
        }

        let mut session =
            HotSession::new_main_with_engine(&agent.id, source.effective_engine(&agent.engine));
        session.id = new_id;
        session.acp_device = source.acp_device.clone();
        session.acp_mode = source.acp_mode.clone();
        session.acp_model = source.acp_model.clone();
        session.parent_session_id = Some(source.id.clone());
        session.goal = title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                Some(format!(
                    "分支 · {}",
                    source.goal.as_deref().unwrap_or(&source.id)
                ))
            });
        session.summary = source.summary.clone();
        session.entries = archived_entries;
        self.sessions.create(&session).await?;
        Ok(session)
    }

    /// Switch a session's execution engine (`Api` or `Acp { agent_id }`), releasing any
    /// pooled ACP subprocess and resetting external ACP resume state cleanly.
    pub async fn set_session_engine(
        &self,
        agent_id: &str,
        session_id: &str,
        engine: crate::domain::SessionEngine,
    ) -> Result<HotSession, DomainError> {
        self.set_session_engine_with_options(agent_id, session_id, engine, None, None)
            .await
    }

    /// Switch a session's execution engine and/or update its ACP permission mode & sub-model.
    ///
    /// - When the engine actually changes (e.g. `Api` <-> `Acp` or switching ACP providers),
    ///   releases any pooled ACP subprocess, resets `acp_session_id`/`acp_usage`, and clears
    ///   previous `acp_mode`/`acp_model` unless explicitly supplied.
    /// - When staying on the same ACP engine and only changing `acp_mode`/`acp_model`,
    ///   preserves the live `acp_session_id` so the next turn applies the new option in place.
    pub async fn set_session_engine_with_options(
        &self,
        agent_id: &str,
        session_id: &str,
        engine: crate::domain::SessionEngine,
        acp_mode: Option<Option<String>>,
        acp_model: Option<Option<String>>,
    ) -> Result<HotSession, DomainError> {
        self.set_session_acp_config(agent_id, session_id, engine, acp_mode, acp_model, None)
            .await
    }

    /// Atomically configure a session's execution engine, ACP compute-sharing peer device
    /// (`acp_device: Some(None)` = Local, `Some(Some(id))` = Remote peer, `None` = unchanged),
    /// and ACP permission mode / sub-model overrides.
    pub async fn set_session_acp_config(
        &self,
        agent_id: &str,
        session_id: &str,
        engine: crate::domain::SessionEngine,
        acp_mode: Option<Option<String>>,
        acp_model: Option<Option<String>>,
        acp_device: Option<Option<String>>,
    ) -> Result<HotSession, DomainError> {
        let norm_mode =
            acp_mode.map(|inner| inner.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()));
        let norm_model = acp_model.map(|inner| {
            inner
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        });
        let mut agent = self.agents.get(agent_id)?;
        let agent_has_remote =
            crate::domain::agent::normalize_device_id(agent.device_id.as_deref()).is_some();
        let norm_device: Option<Option<String>> = acp_device.map(|inner| {
            match crate::domain::agent::normalize_acp_device_field(inner.as_deref()) {
                None => {
                    agent_has_remote.then(|| crate::domain::LOCAL_ACP_DEVICE_SENTINEL.to_owned())
                }
                Some(ref s) if s == crate::domain::LOCAL_ACP_DEVICE_SENTINEL => {
                    agent_has_remote.then(|| crate::domain::LOCAL_ACP_DEVICE_SENTINEL.to_owned())
                }
                Some(remote_id) => Some(remote_id),
            }
        });

        let current = if session_id == MAIN_SESSION_ID {
            self.sessions.load_or_create_main(agent_id).await?
        } else if crate::domain::is_hub_mind_session_id(session_id) {
            self.sessions
                .load_or_create_hub_mind(agent_id, session_id)
                .await?
        } else {
            self.sessions.get(agent_id, session_id).await?
        };
        let effective_current = current.effective_engine(&agent.engine);
        let engine_changed = effective_current != engine || current.engine != engine;
        let current_effective_host = crate::domain::agent::resolve_acp_host_device(
            agent.device_id.as_deref(),
            current.target_device.as_deref(),
            current.acp_device.as_deref(),
        );
        let acp_device_changed = norm_device.as_ref().is_some_and(|next| {
            let next_effective_host = crate::domain::agent::resolve_acp_host_device(
                agent.device_id.as_deref(),
                None,
                next.as_deref(),
            );
            next_effective_host != current_effective_host
        });
        let reset_acp = engine_changed || acp_device_changed;

        let mut updated = if reset_acp {
            self.close_acp_window_on_host(current.acp_host_device.as_deref(), agent_id, session_id)
                .await;
            self.acp.close_window(agent_id, session_id).await;
            self.store_prefix_anchor(agent_id, session_id, None);
            let s = self
                .sessions
                .set_acp_state(agent_id, session_id, Some(engine.clone()), None, Some(None))
                .await?;
            let s = self
                .sessions
                .set_acp_host_device(agent_id, session_id, None)
                .await
                .unwrap_or(s);
            if session_id == MAIN_SESSION_ID && agent.engine != engine {
                agent.engine = engine.clone();
                agent.updated_at = Utc::now();
                self.agents.save(&agent)?;
            }
            s
        } else {
            current
        };

        if let Some(next_device) = norm_device {
            updated = self
                .sessions
                .set_acp_device(agent_id, session_id, next_device)
                .await?;
        }

        let (mode_patch, model_patch) = match &engine {
            crate::domain::SessionEngine::Api => (Some(None), Some(None)),
            crate::domain::SessionEngine::Acp { .. } if reset_acp => {
                (Some(norm_mode.flatten()), Some(norm_model.clone().flatten()))
            }
            crate::domain::SessionEngine::Acp { .. } => (norm_mode, norm_model.clone()),
        };

        if mode_patch.is_some() || model_patch.is_some() {
            updated = self
                .sessions
                .set_acp_options(agent_id, session_id, mode_patch, model_patch)
                .await?;
        }
        if matches!(engine, crate::domain::SessionEngine::Api) {
            if let Some(api_model) = norm_model {
                updated = self
                    .sessions
                    .set_model(agent_id, session_id, api_model)
                    .await?;
            }
        }
        Ok(updated)
    }

    /// Bind or unbind a session's target execution device (`None` = server local).
    /// When the target changes, releases any live ACP window on the previous host and clears
    /// the stored `acp_session_id` so the next turn rehydrates cloud context seamlessly.
    pub async fn set_session_target_device(
        &self,
        agent_id: &str,
        session_id: &str,
        target_device: Option<String>,
    ) -> Result<HotSession, DomainError> {
        let _agent = self.agents.get(agent_id)?;
        let normalized = target_device
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let current = if session_id == MAIN_SESSION_ID {
            self.sessions.load_or_create_main(agent_id).await?
        } else if crate::domain::is_hub_mind_session_id(session_id) {
            self.sessions
                .load_or_create_hub_mind(agent_id, session_id)
                .await?
        } else {
            self.sessions.get(agent_id, session_id).await?
        };
        if current.target_device != normalized {
            self.close_acp_window_on_host(current.acp_host_device.as_deref(), agent_id, session_id)
                .await;
            self.acp.close_window(agent_id, session_id).await;
            self.store_prefix_anchor(agent_id, session_id, None);
        }
        self.sessions
            .set_target_device(agent_id, session_id, normalized)
            .await
    }

    /// Instantiate a new specialist agent from a blueprint in `capabilities/blueprints/`,
    /// pre-mounting all its capability packs and bootstrapping its `main` session.
    pub async fn spawn_agent_from_blueprint(
        &self,
        blueprint_id: &str,
        custom_id: Option<&str>,
        custom_name: Option<&str>,
    ) -> Result<AgentConfig, DomainError> {
        let bp = self
            .capabilities
            .load_blueprint(blueprint_id)?
            .ok_or_else(|| {
                DomainError::InvalidInput(format!("未找到智能体蓝图 `{blueprint_id}`"))
            })?;

        let target_id = if let Some(explicit) = custom_id.map(str::trim).filter(|s| !s.is_empty()) {
            explicit.to_owned()
        } else if self.agents.get(&bp.id).is_err() {
            bp.id.clone()
        } else {
            let mut n = 2usize;
            loop {
                let candidate = format!("{}-{n}", bp.id);
                if self.agents.get(&candidate).is_err() {
                    break candidate;
                }
                n += 1;
            }
        };

        let now = Utc::now();
        let cfg = AgentConfig {
            id: target_id,
            name: custom_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&bp.name)
                .to_owned(),
            nickname: None,
            description: bp.description.clone(),
            category: bp.effective_category(),
            blueprint_id: Some(bp.id.clone()),
            blueprint_version: Some(bp.effective_version()),
            permission_mode: bp.permission_mode.clone(),
            is_hub: false,
            model: bp.model.clone(),
            reasoning_effort: bp.reasoning_effort.clone(),
            engine: bp.default_engine.clone(),
            device_id: None,
            workspace: None,
            persona: bp.persona.clone(),
            workflow: bp.workflow.clone(),
            extra_skills: bp.extra_skills.clone(),
            plugins: bp.plugins.clone(),
            trigger: bp.trigger,
            owned_projects: bp.default_owned_projects.clone(),
            collab_peers: Vec::new(),
            system_prompt: bp.system_prompt.clone(),
            archived: false,
            created_at: now,
            updated_at: now,
        };
        self.agents.create(cfg.clone())?;
        self.sessions.load_or_create_main(&cfg.id).await?;
        Ok(cfg)
    }

    /// Incrementally sync an existing specialist agent with its source blueprint (or an explicit
    /// `blueprint_id_override`), adding newly declared capability packs and updating versioned
    /// role settings while preserving the agent's hot `memory.md`, `owned_projects`, `collab_peers`,
    /// custom model overrides, and any manually mounted packs.
    pub fn sync_agent_from_blueprint(
        &self,
        agent_id: &str,
        blueprint_id_override: Option<&str>,
        sync_prompt: bool,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<Value, DomainError> {
        let mut agent = self.agents.get(agent_id)?;
        if agent.is_hub || agent.id == HUB_AGENT_ID {
            return Err(DomainError::ProtectedHub(agent.id));
        }
        let bp_id = blueprint_id_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(agent.blueprint_id.as_deref())
            .unwrap_or(&agent.id)
            .to_owned();
        let bp = self
            .capabilities
            .load_blueprint(&bp_id)?
            .ok_or_else(|| DomainError::InvalidInput(format!("blueprint not found: {bp_id}")))?;

        let old_version = agent.blueprint_version.clone();
        let new_version = bp.effective_version();
        let mut added_plugins = Vec::new();
        let mut added_skills = Vec::new();
        let mut updated_fields = Vec::new();

        // Incrementally mount any plugins added in the blueprint without removing existing mounts.
        for bp_plugin in &bp.plugins {
            let bp_base =
                crate::capability::parse_capability_id(bp_plugin).unwrap_or(bp_plugin.as_str());
            let already = agent.plugins.iter().any(|existing| {
                crate::capability::parse_capability_id(existing).unwrap_or(existing.as_str())
                    == bp_base
            });
            if !already {
                agent.plugins.push(bp_plugin.clone());
                added_plugins.push(bp_plugin.clone());
            }
        }
        if !added_plugins.is_empty() {
            updated_fields.push("plugins");
        }

        // Incrementally mount any extra skills added in the blueprint without removing custom skills.
        for bp_skill in &bp.extra_skills {
            if !agent.extra_skills.iter().any(|s| s == bp_skill) {
                agent.extra_skills.push(bp_skill.clone());
                added_skills.push(bp_skill.clone());
            }
        }
        if !added_skills.is_empty() {
            updated_fields.push("extra_skills");
        }

        let bp_cat = bp.effective_category();
        if agent.category != bp_cat {
            agent.category = bp_cat;
            updated_fields.push("category");
        }
        if agent.permission_mode != bp.permission_mode {
            agent.permission_mode = bp.permission_mode.clone();
            updated_fields.push("permission_mode");
        }
        if agent.trigger != bp.trigger {
            agent.trigger = bp.trigger;
            updated_fields.push("trigger");
        }
        if bp.default_engine != crate::domain::SessionEngine::Api
            && agent.engine != bp.default_engine
        {
            agent.engine = bp.default_engine.clone();
            updated_fields.push("engine");
        }
        if !bp.description.trim().is_empty()
            && (sync_prompt || agent.description.trim().is_empty())
            && agent.description != bp.description
        {
            agent.description = bp.description.clone();
            updated_fields.push("description");
        }
        if (sync_prompt
            || agent
                .system_prompt
                .as_deref()
                .unwrap_or("")
                .trim()
                .is_empty())
            && agent.system_prompt != bp.system_prompt
        {
            agent.system_prompt = bp.system_prompt.clone();
            updated_fields.push("system_prompt");
        }

        agent.blueprint_id = Some(bp.id.clone());
        agent.blueprint_version = Some(new_version.clone());
        agent.updated_at = Utc::now();
        self.agents.save(&agent)?;

        let missing_plugins: Vec<String> = agent
            .plugins
            .iter()
            .filter(|spec| {
                crate::capability::parse_capability_id(spec)
                    .and_then(|id| self.capabilities.load_plugin(id).ok().flatten())
                    .is_none()
            })
            .cloned()
            .collect();

        let _ = self.archive.record_event(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "agent_synced_from_blueprint",
            &json!({
                "agent_id": agent.id,
                "blueprint_id": bp.id,
                "old_version": old_version,
                "new_version": new_version,
                "added_plugins": added_plugins,
                "added_skills": added_skills,
                "updated_fields": updated_fields,
            }),
        );
        self.publish_event(
            HUB_AGENT_ID,
            &events.cloned(),
            RuntimeEvent::AgentMutated {
                action: "synced_from_blueprint".into(),
                target_agent_id: agent.id.clone(),
            },
        );

        Ok(json!({
            "ok": true,
            "agent": agent,
            "blueprint_id": bp.id,
            "old_version": old_version,
            "new_version": new_version,
            "added_plugins": added_plugins,
            "added_skills": added_skills,
            "updated_fields": updated_fields,
            "missing_plugins": missing_plugins,
        }))
    }
}
