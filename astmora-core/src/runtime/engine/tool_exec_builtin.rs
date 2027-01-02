use super::*;

impl Runtime {
    pub(in crate::runtime) fn build_memory_scope_context(
        agent: &AgentConfig,
        session_id: &str,
    ) -> MemoryScopeContext {
        let mut skills = Vec::new();
        for s in agent
            .plugins
            .iter()
            .chain(agent.extra_skills.iter())
        {
            let trimmed = s.trim();
            if !trimmed.is_empty() && !skills.iter().any(|existing| existing == trimmed) {
                skills.push(trimmed.to_owned());
            }
        }
        MemoryScopeContext {
            agent_id: agent.id.clone(),
            is_hub: agent.is_hub,
            workspace: agent.workspace.clone(),
            owned_projects: agent.owned_projects.clone(),
            device_id: agent.device_id.clone(),
            session_id: session_id.to_owned(),
            skills,
        }
    }

    pub(in crate::runtime) async fn load_turn_core_memory(
        &self,
        agent: &AgentConfig,
        scope: &MemoryScopeContext,
    ) -> Result<String, DomainError> {
        let mut parts: Vec<String> = Vec::new();
        // Boundary: `astmora-core` owns Agent Memory natively (zero remote RPC);
        // `astmora-mind` operates strictly as a pluggable KnowledgeProvider (KB & vault).
        let mem_block = self.context.load_hot_memory(agent)?;
        if !mem_block.trim().is_empty() {
            parts.push(mem_block.trim().to_owned());
        }
        if let Some(kb) = self.extensions.knowledge_provider() {
            if let Ok(Ok(kb_summary)) = tokio::time::timeout(
                Duration::from_millis(250),
                kb.mounted_collections_summary(scope),
            )
            .await
            {
                if !kb_summary.trim().is_empty() {
                    parts.push(kb_summary.trim().to_owned());
                }
            }
        }
        Ok(parts.join("\n\n"))
    }

    #[allow(dead_code)]
    async fn load_pre_turn_recall_note(
        &self,
        agent: &AgentConfig,
        scope: &MemoryScopeContext,
        user_message: &str,
    ) -> Option<String> {
        self.load_pre_turn_recall_with_stats(agent, scope, user_message)
            .await
            .0
    }

    pub(in crate::runtime) async fn load_pre_turn_recall_with_stats(
        &self,
        agent: &AgentConfig,
        scope: &MemoryScopeContext,
        user_message: &str,
    ) -> (Option<String>, u64, usize) {
        let (note, ms, hits, _) = self
            .load_pre_turn_recall_with_history(agent, scope, user_message, &[])
            .await;
        (note, ms, hits)
    }

    pub(in crate::runtime) async fn load_pre_turn_recall_with_history(
        &self,
        agent: &AgentConfig,
        scope: &MemoryScopeContext,
        user_message: &str,
        recent_turn_texts: &[String],
    ) -> (Option<String>, u64, usize, Vec<(String, String)>) {
        let started = std::time::Instant::now();
        let allowed = allowed_memory_scopes(agent, None).ok().flatten();
        let embedder = self.memory_embedder();
        let reranker = self.memory_reranker();
        let model_key = embedder.model_key().to_owned();
        // Zero-token coreference expansion for terse / pronoun follow-ups ("上次那个", "按之前的改")
        // used ONLY for retrieval so the user message sent to the LLM stays verbatim.
        let recall_query = contextualize_recall_query(user_message, recent_turn_texts);

        let embed_fut = async {
            if embedder.is_enabled() && !recall_query.trim().is_empty() {
                embedder
                    .embed_query_with_timeout(&recall_query, Duration::from_millis(220))
                    .await
            } else {
                None
            }
        };

        let kb_fut = async {
            if let Some(kb) = self.extensions.knowledge_provider() {
                let req = PreTurnRecallRequest {
                    scope: scope.clone(),
                    query: recall_query.chars().take(600).collect(),
                    memory_limit: 0,
                    kb_limit: 3,
                };
                tokio::time::timeout(Duration::from_millis(320), kb.pre_turn_hints(&req))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default()
            } else {
                Vec::new()
            }
        };

        let (qvec, kb_hits) = tokio::join!(embed_fut, kb_fut);
        let fetch_cap = if reranker.is_enabled() { 10 } else { 3 };
        let memory_store = self.memory.clone();
        let rq_owned = recall_query.clone();
        let qvec_owned = qvec.map(|v| (model_key.clone(), v));
        let allowed_owned = allowed.clone();
        let mut mem_hits = tokio::time::timeout(
            Duration::from_millis(250),
            tokio::task::spawn_blocking(move || {
                let qref = qvec_owned
                    .as_ref()
                    .map(|(mk, v)| (mk.as_str(), v.as_slice()));
                memory_store
                    .recall_archived_hints_hybrid(&rq_owned, qref, allowed_owned.as_deref(), fetch_cap)
                    .unwrap_or_default()
            }),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();

        if reranker.is_enabled() && mem_hits.len() > 1 {
            let docs: Vec<String> = mem_hits.iter().map(|m| m.content.clone()).collect();
            if let Some(scores) = reranker
                .rerank_with_timeout(&recall_query, &docs, 3, Duration::from_millis(120))
                .await
            {
                mem_hits = apply_rerank_scores(mem_hits, &scores, 0.005, 3);
            } else {
                mem_hits.truncate(3);
            }
        } else {
            mem_hits.truncate(3);
        }

        let recalled_pairs: Vec<(String, String)> = mem_hits
            .iter()
            .map(|m| (m.id.clone(), m.content.clone()))
            .collect();
        let hit_count = mem_hits.len() + kb_hits.len();
        let mut blocks = Vec::new();
        if !mem_hits.is_empty() {
            let mut lines = Vec::with_capacity(mem_hits.len() + 2);
            lines.push("<memory-recall>".to_owned());
            for item in mem_hits {
                lines.push(format!(
                    "- [{} | {}] {}",
                    item.kind,
                    item.scope,
                    item.content.trim()
                ));
            }
            lines.push("</memory-recall>".to_owned());
            blocks.push(lines.join("\n"));
        }
        if !kb_hits.is_empty() {
            let mut lines = Vec::with_capacity(kb_hits.len() + 2);
            lines.push("<kb-hints>".to_owned());
            for hit in kb_hits {
                let summary = if !hit.l0_summary.trim().is_empty() {
                    hit.l0_summary.trim()
                } else {
                    hit.snippet.trim()
                };
                let mut line = format!(
                    "- [{} | doc:{} | {} L{}-{}] {}",
                    hit.authority,
                    hit.doc_id,
                    hit.heading_path,
                    hit.line_start,
                    hit.line_end,
                    summary
                );
                if !hit.memory_caveats.is_empty() {
                    line.push_str(&format!(
                        " (⚠ memory caveat: {})",
                        hit.memory_caveats.join("; ")
                    ));
                }
                lines.push(line);
            }
            lines.push("</kb-hints>".to_owned());
            blocks.push(lines.join("\n"));
        }
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let note = if blocks.is_empty() {
            None
        } else {
            Some(blocks.join("\n\n"))
        };
        (note, elapsed_ms, hit_count, recalled_pairs)
    }

    pub(super) async fn exec_memory_recall(
        &self,
        agent: &AgentConfig,
        _session_id: &str,
        args: &Value,
    ) -> ToolExecutionOutput {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let scope = args.get("scope").and_then(Value::as_str);
        let include_historical = args
            .get("include_historical")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let include_history = args
            .get("include_history")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(8)
            .clamp(1, 30) as usize;

        let allowed = match allowed_memory_scopes(agent, scope) {
            Ok(v) => v,
            Err(e) => return ToolExecutionOutput::err(e),
        };

        let history = if include_history {
            let agent_filter = if agent.is_hub {
                None
            } else {
                Some(agent.id.as_str())
            };
            match self
                .archive
                .search_history(query, agent_filter, None, limit)
            {
                Ok(rows) => rows,
                Err(e) => return ToolExecutionOutput::err(e.to_string()),
            }
        } else {
            Vec::new()
        };

        let embedder = self.memory_embedder();
        let reranker = self.memory_reranker();
        let model_key = embedder.model_key().to_owned();
        let qvec = if embedder.is_enabled() && !query.is_empty() {
            embedder
                .embed_query_with_timeout(query, Duration::from_millis(1_200))
                .await
        } else {
            None
        };
        let qvec_ref = qvec.as_deref().map(|v| (model_key.as_str(), v));
        let fetch_limit = if reranker.is_enabled() && !query.is_empty() {
            (limit * 3).min(30)
        } else {
            limit
        };
        let mut memories = match self.memory.recall_hybrid(
            query,
            qvec_ref,
            allowed.as_deref(),
            include_historical,
            fetch_limit,
        ) {
            Ok(rows) => rows,
            Err(e) => return ToolExecutionOutput::err(e.to_string()),
        };
        let mut reranked = false;
        if reranker.is_enabled() && !query.is_empty() && memories.len() > 1 {
            let docs: Vec<String> = memories.iter().map(|m| m.content.clone()).collect();
            if let Some(scores) = reranker
                .rerank_with_timeout(query, &docs, limit, Duration::from_millis(600))
                .await
            {
                memories = apply_rerank_scores(memories, &scores, 0.002, limit);
                reranked = true;
            } else {
                memories.truncate(limit);
            }
        } else {
            memories.truncate(limit);
        }
        let retrieval_mode = match (qvec_ref.is_some(), reranked) {
            (true, true) => "hybrid_rrf+rerank",
            (true, false) => "hybrid_rrf",
            (false, true) => "fts5+rerank",
            (false, false) => "fts5",
        };

        ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "provider": "core",
            "retrieval_mode": retrieval_mode,
            "query": query,
            "memories": memories,
            "history": history,
        }))
    }

    pub(super) async fn exec_memory_write(
        &self,
        agent: &AgentConfig,
        session_id: &str,
        args: &Value,
    ) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("write")
            .trim()
            .to_ascii_lowercase();
        if action == "forget" {
            let Some(mem_id) = args
                .get("memory_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return ToolExecutionOutput::err("missing required parameter: memory_id");
            };
            let allowed = match allowed_memory_scopes(agent, None) {
                Ok(v) => v,
                Err(e) => return ToolExecutionOutput::err(e),
            };
            return match self.memory.forget_memory(mem_id, allowed.as_deref()) {
                Ok(Some(rec)) => ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "provider": "core",
                    "action": "FORGET",
                    "record": rec,
                })),
                Ok(None) => ToolExecutionOutput::err(format!("memory record '{mem_id}' not found")),
                Err(e) => ToolExecutionOutput::err(e.to_string()),
            };
        }
        if action != "write" {
            return ToolExecutionOutput::err(format!(
                "unsupported memory action '{action}' (expected write|forget)"
            ));
        }

        let (scope, kind, content, tier) = match parse_write_memory_args(agent, args) {
            Ok(v) => v,
            Err(e) => return ToolExecutionOutput::err(e),
        };
        let opts = MemoryWriteOptions {
            pinned: args.get("pinned").and_then(Value::as_bool),
            supersede_id: args
                .get("supersede_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            origin: Some("agent".to_owned()),
            source_session_id: (!session_id.trim().is_empty()).then(|| session_id.to_owned()),
            ..Default::default()
        };
        let had_no_supersede = opts.supersede_id.is_none();
        match self
            .memory
            .write_memory_with_options(&scope, kind, &content, tier, opts)
        {
            Ok((record, verdict, superseded_id)) => {
                let mut similar_existing = Vec::new();
                if verdict == "ADD" && had_no_supersede {
                    let embedder = self.memory_embedder();
                    let model_key = embedder.model_key().to_owned();
                    let qvec = if embedder.is_enabled() {
                        embedder
                            .embed_text_with_timeout(&content, Duration::from_millis(350))
                            .await
                    } else {
                        None
                    };
                    let qvec_ref = qvec.as_deref().map(|v| (model_key.as_str(), v));
                    similar_existing = self
                        .memory
                        .find_similar_active(&scope, &content, qvec_ref, Some(&record.id), 3)
                        .unwrap_or_default();
                    if let Some(vec) = qvec {
                        let _ = self.memory.upsert_vector(&record.id, &model_key, &vec);
                    } else {
                        self.spawn_embed_memory_record(record.id.clone(), record.content.clone());
                    }
                } else if verdict == "ADD" || verdict == "SUPERSEDE" {
                    self.spawn_embed_memory_record(record.id.clone(), record.content.clone());
                }

                let mut resp = json!({
                    "ok": true,
                    "mode": "core",
                    "provider": "core",
                    "action": verdict,
                    "record": record,
                    "superseded_id": superseded_id,
                    "similar_existing": similar_existing,
                });
                if !similar_existing.is_empty() {
                    resp["hint"] = json!(
                        "Similar active memories already exist in this scope; if the new entry updates or replaces one of them, consider calling memory_write with supersede_id to keep memory concise."
                    );
                }
                ToolExecutionOutput::ok_json(resp)
            }
            Err(e) => ToolExecutionOutput::err(e.to_string()),
        }
    }

    pub(super) async fn exec_memory_deep_recall(
        &self,
        _agent: &AgentConfig,
        _session_id: &str,
        _args: &Value,
    ) -> ToolExecutionOutput {
        ToolExecutionOutput::err(
            "memory_deep_recall is disabled: Astmora Core manages native memory via memory_recall",
        )
    }

    pub(super) async fn exec_kb_tree(
        &self,
        agent: &AgentConfig,
        session_id: &str,
        args: &Value,
    ) -> ToolExecutionOutput {
        let Some(kb) = self.extensions.knowledge_provider() else {
            return ToolExecutionOutput::err("no knowledge base provider is enabled");
        };
        let req = crate::runtime::KnowledgeTreeRequest {
            scope: Self::build_memory_scope_context(agent, session_id),
            collection_id: args
                .get("collection_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            path_prefix: args
                .get("path_prefix")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            depth: args
                .get("depth")
                .and_then(Value::as_u64)
                .unwrap_or(2)
                .clamp(1, 6) as usize,
            include_docs: args
                .get("include_docs")
                .and_then(Value::as_bool)
                .unwrap_or(true),
        };
        match kb.browse_tree(&req).await {
            Ok(tree) => ToolExecutionOutput::ok_json(json!({
                "ok": true,
                "provider": kb.id(),
                "tree": tree,
            })),
            Err(err) => ToolExecutionOutput::err(err),
        }
    }

    pub(super) async fn exec_kb_search(
        &self,
        agent: &AgentConfig,
        session_id: &str,
        args: &Value,
    ) -> ToolExecutionOutput {
        let Some(kb) = self.extensions.knowledge_provider() else {
            return ToolExecutionOutput::err("no knowledge base provider is enabled");
        };
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if query.is_empty() {
            return ToolExecutionOutput::err("missing required parameter: query");
        }
        let req = KnowledgeSearchRequest {
            scope: Self::build_memory_scope_context(agent, session_id),
            query: query.clone(),
            collection_id: args
                .get("collection_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            path_prefix: args
                .get("path_prefix")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            limit: args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(6)
                .clamp(1, 20) as usize,
        };
        match kb.search(&req).await {
            Ok(hits) => ToolExecutionOutput::ok_json(json!({
                "ok": true,
                "provider": kb.id(),
                "query": query,
                "hits": hits,
            })),
            Err(err) => ToolExecutionOutput::err(err),
        }
    }

    pub(super) async fn exec_kb_read_section(&self, args: &Value) -> ToolExecutionOutput {
        let Some(kb) = self.extensions.knowledge_provider() else {
            return ToolExecutionOutput::err("no knowledge base provider is enabled");
        };
        let doc_id = args
            .get("doc_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if doc_id.is_empty() {
            return ToolExecutionOutput::err("missing required parameter: doc_id");
        }
        let req = KnowledgeSectionRequest {
            doc_id,
            section_id: args
                .get("section_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            heading_query: args
                .get("heading_query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
        };
        match kb.read_section(&req).await {
            Ok(section) => ToolExecutionOutput::ok_json(json!({
                "ok": true,
                "provider": kb.id(),
                "section": section,
            })),
            Err(err) => ToolExecutionOutput::err(err),
        }
    }

    pub(super) async fn exec_kb_deep_research(
        &self,
        agent: &AgentConfig,
        session_id: &str,
        args: &Value,
    ) -> ToolExecutionOutput {
        let Some(kb) = self.extensions.knowledge_provider() else {
            return ToolExecutionOutput::err("no knowledge base provider is enabled");
        };
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if query.is_empty() {
            return ToolExecutionOutput::err("missing required parameter: query");
        }
        let req = KnowledgeSearchRequest {
            scope: Self::build_memory_scope_context(agent, session_id),
            query,
            collection_id: args
                .get("collection_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            path_prefix: args
                .get("path_prefix")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            limit: args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(10)
                .clamp(1, 20) as usize,
        };
        match kb.deep_research(&req).await {
            Ok(report) => ToolExecutionOutput::ok_json(json!({
                "ok": true,
                "provider": kb.id(),
                "report": report,
            })),
            Err(err) => ToolExecutionOutput::err(err),
        }
    }

    pub(super) fn resolve_lsp_workspace_and_env(
        &self,
        session_id: &str,
    ) -> (PathBuf, Vec<(String, String)>) {
        let effective_ws = self
            .worktrees
            .worktree_root_for_session(session_id)
            .unwrap_or_else(|| self.workspace_root.clone());
        let mut lsp_env: Vec<(String, String)> = Vec::new();
        if std::env::var_os("CARGO_TARGET_DIR").is_none() {
            if let Some(repo_root) = self.worktrees.repo_root_for_session(session_id) {
                if crate::runtime::lsp::has_cargo_manifest_in_tree(&repo_root) {
                    lsp_env.push((
                        "CARGO_TARGET_DIR".to_owned(),
                        repo_root.join("target").display().to_string(),
                    ));
                }
            }
        }
        (effective_ws, lsp_env)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn execute_local_workspace_tool(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        call_id: Option<&str>,
        tool_name: &str,
        args: &Value,
        base_cwd: &Path,
        bash_sandbox: Option<SandboxConfig>,
        events: &Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> Option<ToolExecutionOutput> {
        self.execute_local_workspace_tool_with_lsp(
            agent,
            session,
            call_id,
            tool_name,
            args,
            base_cwd,
            bash_sandbox,
            events,
            cancel_rx,
            false,
            &[],
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn execute_local_workspace_tool_with_lsp(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        call_id: Option<&str>,
        tool_name: &str,
        args: &Value,
        base_cwd: &Path,
        bash_sandbox: Option<SandboxConfig>,
        events: &Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
        defer_lsp: bool,
        extra_lsp_paths: &[PathBuf],
    ) -> Option<ToolExecutionOutput> {
        let mut out = match tool_name {
            "read" => {
                let args = args.clone();
                let cwd = base_cwd.to_path_buf();
                let ws_root = self.workspace_root.clone();
                let home_dir = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("/"));
                let raw_mode = args.get("raw").and_then(Value::as_bool).unwrap_or(false);
                let attach_tests = !raw_mode
                    && session.kind != SessionKind::Compact
                    && args.get("offset").and_then(Value::as_u64).unwrap_or(0) <= 1;
                run_blocking_tool(move || {
                    let mut res = execute_read(&args, &cwd);
                    if !raw_mode && res.ok {
                        if let Some(p) = res.tool_path.clone() {
                            res = attach_path_ambiguity_warning_public(
                                res,
                                std::path::Path::new(&p),
                                &ws_root,
                                &home_dir,
                            );
                        }
                    }
                    if attach_tests && res.ok {
                        if let Some(ref p) = res.tool_path {
                            if let Some(hint) =
                                crate::runtime::related_tests::find_related_tests_hint(
                                    std::path::Path::new(p),
                                    &cwd,
                                )
                            {
                                res.content.push_str(&hint);
                            }
                        }
                    }
                    res
                })
                .await
            }
            "glob" => {
                let args = args.clone();
                let cwd = base_cwd.to_path_buf();
                let ws_root = self.workspace_root.clone();
                let home_dir = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("/"));
                run_blocking_tool(move || {
                    let raw_target = args
                        .get("path")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|p| resolve_path(p, &cwd))
                        .unwrap_or_else(|| cwd.clone());
                    attach_path_ambiguity_warning_public(
                        execute_glob(&args, &cwd),
                        &raw_target,
                        &ws_root,
                        &home_dir,
                    )
                })
                .await
            }
            "grep" => {
                let args = args.clone();
                let cwd = base_cwd.to_path_buf();
                let ws_root = self.workspace_root.clone();
                let home_dir = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("/"));
                run_blocking_tool(move || {
                    let raw_target = args
                        .get("path")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|p| resolve_path(p, &cwd))
                        .unwrap_or_else(|| cwd.clone());
                    attach_path_ambiguity_warning_public(
                        execute_grep(&args, &cwd),
                        &raw_target,
                        &ws_root,
                        &home_dir,
                    )
                })
                .await
            }
            "write" => {
                if let Some(raw_path) = args
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let resolved = resolve_path(raw_path, base_cwd);
                    self.lsp.record_pre_edit_baseline(&resolved);
                    self.checkpoints.record_before_write(
                        &agent.id,
                        &session.id,
                        session.parent_session_id.as_deref(),
                        &resolved,
                    );
                }
                let args = args.clone();
                let cwd = base_cwd.to_path_buf();
                run_blocking_tool(move || execute_write(&args, &cwd)).await
            }
            "edit" => {
                if let Some(raw_path) = args
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let resolved = resolve_path(raw_path, base_cwd);
                    self.lsp.record_pre_edit_baseline(&resolved);
                    self.checkpoints.record_before_write(
                        &agent.id,
                        &session.id,
                        session.parent_session_id.as_deref(),
                        &resolved,
                    );
                }
                let args = args.clone();
                let cwd = base_cwd.to_path_buf();
                run_blocking_tool(move || execute_edit(&args, &cwd)).await
            }
            "apply_patch" => {
                let prep_args = args.clone();
                let prep_cwd = base_cwd.to_path_buf();
                let prepared =
                    tokio::task::spawn_blocking(move || prepare_apply_patch(&prep_args, &prep_cwd))
                        .await;
                match prepared {
                    Ok(Ok(plan)) => {
                        for path in plan.touched_paths() {
                            self.lsp.record_pre_edit_baseline(path);
                            self.checkpoints.record_before_write(
                                &agent.id,
                                &session.id,
                                session.parent_session_id.as_deref(),
                                path,
                            );
                        }
                        run_blocking_tool(move || commit_apply_patch(plan)).await
                    }
                    Ok(Err(err)) => ToolExecutionOutput::err(err),
                    Err(err) => {
                        ToolExecutionOutput::err(format!("apply_patch prepare task failed: {err}"))
                    }
                }
            }
            "bash" => {
                let cmd_preview = args
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                match self
                    .prepare_process_credentials(
                        agent,
                        session,
                        args,
                        "bash_inject",
                        cmd_preview,
                        events,
                        cancel_rx,
                    )
                    .await
                {
                    Ok(Some(prepared)) => {
                        let out = self
                            .run_bash_with_streaming(
                                &agent.id,
                                &session.id,
                                call_id,
                                args,
                                base_cwd,
                                cancel_rx,
                                bash_sandbox.as_ref(),
                                &prepared.env,
                                &prepared.redactions,
                                events,
                            )
                            .await;
                        drop(prepared);
                        out
                    }
                    Ok(None) => {
                        let empty_env = std::collections::BTreeMap::new();
                        self.run_bash_with_streaming(
                            &agent.id,
                            &session.id,
                            call_id,
                            args,
                            base_cwd,
                            cancel_rx,
                            bash_sandbox.as_ref(),
                            &empty_env,
                            &[],
                            events,
                        )
                        .await
                    }
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            _ => return None,
        };
        if out.ok && !defer_lsp && matches!(tool_name, "write" | "edit" | "apply_patch") {
            let mut edited_paths: Vec<PathBuf> = Vec::new();
            for p in extra_lsp_paths {
                if p.is_file() && !edited_paths.contains(p) {
                    edited_paths.push(p.clone());
                }
            }
            collect_edited_paths_from_output(&out, &mut edited_paths);
            if !edited_paths.is_empty() {
                let (effective_ws, lsp_env) = self.resolve_lsp_workspace_and_env(&session.id);
                let diags = self
                    .lsp
                    .collect_edit_diagnostics_with_env(
                        &effective_ws,
                        &edited_paths,
                        crate::runtime::lsp::LspManager::default_edit_timeout(),
                        &lsp_env,
                    )
                    .await;
                crate::runtime::lsp::attach_diagnostics_to_output_with_root(
                    &mut out,
                    &effective_ws,
                    &diags,
                );
            }
        }
        Some(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_bash_with_streaming(
        &self,
        agent_id: &str,
        session_id: &str,
        call_id: Option<&str>,
        args: &Value,
        base_cwd: &Path,
        cancel_rx: &mut watch::Receiver<bool>,
        bash_sandbox: Option<&SandboxConfig>,
        extra_env: &std::collections::BTreeMap<String, String>,
        redact_secrets: &[(String, String)],
        events: &Option<mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> ToolExecutionOutput {
        let mut env_map = extra_env.clone();
        if !env_map.contains_key("CARGO_TARGET_DIR")
            && std::env::var_os("CARGO_TARGET_DIR").is_none()
        {
            if let Some(repo_root) = self.worktrees.repo_root_for_session(session_id) {
                if crate::runtime::lsp::has_cargo_manifest_in_tree(&repo_root) {
                    env_map.insert(
                        "CARGO_TARGET_DIR".to_owned(),
                        repo_root.join("target").display().to_string(),
                    );
                }
            }
        }
        let mut fwd_handle = None;
        let delta_tx = call_id.map(|cid| {
            let (tx, mut rx) = mpsc::unbounded_channel::<(String, String)>();
            let bus = self.events_tx.clone();
            let ev_tx = events.clone();
            let ag = agent_id.to_owned();
            let sid = session_id.to_owned();
            let cid_owned = cid.to_owned();
            fwd_handle = Some(tokio::spawn(async move {
                while let Some((stream, delta)) = rx.recv().await {
                    emit_with_bus(
                        &bus,
                        &ag,
                        &ev_tx,
                        RuntimeEvent::ToolOutputDelta {
                            session_id: sid.clone(),
                            call_id: cid_owned.clone(),
                            name: "bash".to_owned(),
                            stream,
                            delta,
                        },
                    );
                }
            }));
            tx
        });
        let out = execute_bash_streaming(
            args,
            base_cwd,
            Some(cancel_rx),
            bash_sandbox,
            &env_map,
            redact_secrets,
            delta_tx,
        )
        .await;
        if let Some(handle) = fwd_handle {
            let _ = tokio::time::timeout(Duration::from_millis(150), handle).await;
        }
        out
    }

    pub(in crate::runtime) fn resolve_agent_base_cwd(&self, agent: &AgentConfig) -> PathBuf {
        if let Some(ws) = agent.workspace.as_deref() {
            let p = resolve_path(ws, &self.workspace_root);
            if p.is_dir() {
                return p;
            }
        }
        if let Some(first_project) = agent.owned_projects.first() {
            let p = resolve_path(first_project, &self.workspace_root);
            if p.is_dir() {
                return p;
            }
        }
        self.workspace_root.clone()
    }

    pub(in crate::runtime) fn resolve_session_cwd(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
    ) -> PathBuf {
        if let Some(cwd) = session.cwd.as_deref() {
            let p = PathBuf::from(cwd);
            if p.is_dir() {
                return p;
            }
        }
        if let Some(wt_root) = self.worktrees.worktree_root_for_session(&session.id) {
            return wt_root;
        }
        self.resolve_agent_base_cwd(agent)
    }
}
