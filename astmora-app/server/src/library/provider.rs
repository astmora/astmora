use std::{collections::HashSet, sync::Arc, time::Duration};

use async_trait::async_trait;

use astmora_core::runtime::{
    KnowledgeCapabilities, KnowledgeHit, KnowledgeProvider, KnowledgeSearchRequest,
    KnowledgeSectionContent, KnowledgeSectionRequest, KnowledgeTreeRequest, MemoryScopeContext,
    PreTurnRecallRequest,
};

use super::{
    agents::MindAgentTeam,
    experiences::{
        resolve_project_from_scope, ExperienceRecallQuery, ExperienceService,
        EXPERIENCES_COLLECTION_ID,
    },
    store::MindStore,
};

/// Zero-overhead in-process `KnowledgeProvider` directly backed by Astmora's native Library engine
/// (Knowledge Docs + Multi-Dimensional Experience Recall + Session Markdown Archive).
pub struct EmbeddedLibraryProvider {
    store: MindStore,
    team: Arc<MindAgentTeam>,
    experiences: ExperienceService,
}

impl EmbeddedLibraryProvider {
    pub fn new(store: MindStore, team: Arc<MindAgentTeam>, experiences: ExperienceService) -> Self {
        Self {
            store,
            team,
            experiences,
        }
    }
}

#[async_trait]
impl KnowledgeProvider for EmbeddedLibraryProvider {
    fn id(&self) -> &str {
        "astmora-library"
    }

    fn capabilities(&self) -> KnowledgeCapabilities {
        KnowledgeCapabilities {
            supports_vector: true,
            supports_toc: true,
            supports_deep_research: true,
            supports_sync_dir: true,
            supports_memory_loop: true,
        }
    }

    async fn mounted_collections_summary(
        &self,
        scope: &MemoryScopeContext,
    ) -> Result<String, String> {
        self.store.mounted_collections_summary(scope)
    }

    /// Channel 3 (Pre-Turn Precision Recall):
    /// Concurrently runs problem-side Experience Recall (specificity-boosted & abstention-gated)
    /// alongside Knowledge Base section search, returning concise L0/L1 hints without mutating System Prompt.
    async fn pre_turn_hints(
        &self,
        req: &PreTurnRecallRequest,
    ) -> Result<Vec<KnowledgeHit>, String> {
        if req.kb_limit == 0 || req.query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let max_total = req.kb_limit.clamp(1, 5);
        let project =
            resolve_project_from_scope(&req.scope.owned_projects, req.scope.workspace.as_deref());
        let agent_id_opt = if req.scope.agent_id.trim().is_empty() {
            None
        } else {
            Some(req.scope.agent_id.clone())
        };
        let exp_req = ExperienceRecallQuery {
            query: req.query.clone(),
            project: project.clone(),
            skills: req.scope.skills.clone(),
            agent_id: agent_id_opt.clone(),
            device_id: req.scope.device_id.clone(),
            limit: max_total,
            record_hits: true,
            embed_timeout_ms: Some(180),
            ..Default::default()
        };
        let kb_req = KnowledgeSearchRequest {
            scope: req.scope.clone(),
            query: req.query.clone(),
            collection_id: None,
            path_prefix: None,
            limit: max_total,
        };

        // Deterministic Project-Entry SOP Guardrails (<1ms SQLite, zero embedder latency):
        // Automatically surface up to 2 project-bound `load: always` SOPs/playbooks for the
        // active project without mutating System Prompt (KV-cache invariant) and with zero
        // cross-project leakage.
        let always_fut = async {
            if project.is_none() {
                return Vec::new();
            }
            let always_req = ExperienceRecallQuery {
                query: String::new(),
                project: project.clone(),
                skills: req.scope.skills.clone(),
                agent_id: agent_id_opt.clone(),
                device_id: req.scope.device_id.clone(),
                load_mode: Some("always".to_owned()),
                limit: 2,
                record_hits: true,
                embed_timeout_ms: None,
                ..Default::default()
            };
            self.experiences
                .recall(&always_req)
                .await
                .unwrap_or_default()
                .into_iter()
                .filter(|eh| !eh.card.projects.is_empty())
                .collect::<Vec<_>>()
        };

        let (always_res, exp_res, kb_res) = tokio::join!(
            always_fut,
            self.experiences.recall(&exp_req),
            self.store.search_kb_with_options(
                &kb_req,
                None,
                Some(Duration::from_millis(180)),
                &[
                    super::session_sync::AGENT_SESSIONS_COLLECTION_ID,
                    EXPERIENCES_COLLECTION_ID,
                ],
            ),
        );

        let to_knowledge_hit = |eh: super::experiences::ExperienceHit| KnowledgeHit {
            doc_id: eh.card.id.clone(),
            collection_id: EXPERIENCES_COLLECTION_ID.to_owned(),
            collection_name: format!("实战经验 · {}", eh.specificity_label),
            title: eh.card.title.clone(),
            authority: eh.card.status.clone(),
            section_id: eh.card.id.clone(),
            heading_path: format!(
                "[{} · {}] {} ({})",
                eh.specificity_label, eh.card.kind, eh.card.title, eh.card.rel_path
            ),
            line_start: 1,
            line_end: 1,
            l0_summary: eh.card.solution_brief.clone(),
            snippet: eh.card.solution_brief.clone(),
            score: eh.score,
            memory_caveats: Vec::new(),
        };

        let mut seen_exp_ids: HashSet<String> = HashSet::new();
        let always_items: Vec<KnowledgeHit> = always_res
            .into_iter()
            .filter(|eh| seen_exp_ids.insert(eh.card.id.clone()))
            .map(to_knowledge_hit)
            .collect();
        let exp_items: Vec<KnowledgeHit> = exp_res
            .unwrap_or_default()
            .into_iter()
            .filter(|eh| seen_exp_ids.insert(eh.card.id.clone()))
            .map(to_knowledge_hit)
            .collect();

        let exp_titles: HashSet<String> = always_items
            .iter()
            .chain(exp_items.iter())
            .map(|item| item.title.trim().to_lowercase())
            .collect();
        let kb_items: Vec<KnowledgeHit> = kb_res
            .unwrap_or_default()
            .into_iter()
            .filter(|hit| {
                !(hit.collection_id == EXPERIENCES_COLLECTION_ID
                    && exp_titles.contains(&hit.title.trim().to_lowercase()))
            })
            .collect();

        let effective_cap = max_total.max(always_items.len() + 1).min(5);
        let mut out: Vec<KnowledgeHit> = Vec::with_capacity(effective_cap);
        for ah in always_items {
            if out.len() >= effective_cap {
                break;
            }
            out.push(ah);
        }
        if !exp_items.is_empty()
            && !kb_items.is_empty()
            && effective_cap.saturating_sub(out.len()) >= 2
        {
            let rem = effective_cap.saturating_sub(out.len());
            let exp_cap = if rem >= 3 { 2 } else { 1 };
            let mut exp_iter = exp_items.into_iter();
            for eh in exp_iter.by_ref().take(exp_cap) {
                out.push(eh);
            }
            for kh in kb_items {
                if out.len() >= effective_cap {
                    break;
                }
                out.push(kh);
            }
            for eh in exp_iter {
                if out.len() >= effective_cap {
                    break;
                }
                out.push(eh);
            }
        } else {
            for eh in exp_items {
                if out.len() >= effective_cap {
                    break;
                }
                out.push(eh);
            }
            for kh in kb_items {
                if out.len() >= effective_cap {
                    break;
                }
                out.push(kh);
            }
        }
        Ok(out)
    }

    async fn search(&self, req: &KnowledgeSearchRequest) -> Result<Vec<KnowledgeHit>, String> {
        self.store.search_kb(req).await
    }

    async fn browse_tree(&self, req: &KnowledgeTreeRequest) -> Result<serde_json::Value, String> {
        self.store.browse_kb_tree(req)
    }

    async fn read_section(
        &self,
        req: &KnowledgeSectionRequest,
    ) -> Result<KnowledgeSectionContent, String> {
        let resolve_experience = |doc_id: &str| -> Option<KnowledgeSectionContent> {
            self.experiences.get(doc_id).ok().flatten().map(|card| {
                let line_end = card.body_markdown.lines().count().max(1);
                KnowledgeSectionContent {
                    doc_id: card.id,
                    title: card.title,
                    authority: format!("experience:{}", card.kind),
                    section_id: "full".to_owned(),
                    heading_path: format!("{} · {}", card.kind, card.status),
                    line_start: 1,
                    line_end,
                    content: card.body_markdown,
                    toc: Vec::new(),
                    memory_caveats: Vec::new(),
                }
            })
        };

        if req.doc_id.starts_with("exp_")
            || req.doc_id.starts_with("sop-")
            || req.doc_id.starts_with("sop_")
        {
            if let Some(sec) = resolve_experience(&req.doc_id) {
                return Ok(sec);
            }
        }
        match self.store.read_kb_section(req) {
            Ok(sec) => Ok(sec),
            Err(err) => resolve_experience(&req.doc_id).ok_or(err),
        }
    }

    async fn deep_research(&self, req: &KnowledgeSearchRequest) -> Result<String, String> {
        self.team.kb_deep_research(req, true).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use astmora_core::{
        domain::DataPaths,
        memory::{MemoryEmbedder, MemoryStore},
    };
    use serde_json::json;

    #[tokio::test]
    async fn project_sop_write_immediately_indexed_and_deterministically_recalled_with_scope_isolation(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join(".data");
        let ws_root = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws_root).unwrap();

        let paths = DataPaths::new(&data_dir, data_dir.join("astmora-test.db"));
        let core_mem = MemoryStore::open(paths).unwrap();
        let core_emb = MemoryEmbedder::disabled();
        let lib = crate::library::LibraryEngine::open(
            data_dir.clone(),
            ws_root.clone(),
            core_mem,
            core_emb,
            false,
        )
        .unwrap();

        let upserted = lib
            .state()
            .experiences
            .upsert(crate::library::experiences::UpsertExperienceReq {
                id: Some("acme-build-rules".to_owned()),
                title: "Acme Maven 构建与测试铁律".to_owned(),
                kind: Some("playbook".to_owned()),
                status: Some("verified".to_owned()),
                load: Some("always".to_owned()),
                projects: vec!["acme-demo".to_owned()],
                body_markdown: "## 触发场景\n在 Acme 后端执行 mvn 编译、单测或 Mockito 测试时\n\n## 解决做法\n1. 必须设置 `JAVA_HOME=/usr/lib/jvm/java-17-openjdk`（JDK 21 会导致 Mockito inline mock 失败）。\n2. 离线测试必须带 `-o -pl yudao-module-system,<target-module> -Dsurefire.failIfNoSpecifiedTests=false`。\n".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        let sop_id = upserted.id;

        // 1) Immediately present in ExperienceService without watcher or restart!
        let card = lib
            .state()
            .experiences
            .get(&sop_id)
            .unwrap()
            .expect("SOP must be indexed synchronously on write_sop");
        assert_eq!(card.kind, "playbook");
        assert_eq!(card.load, "always");
        assert!(
            !card.trigger_text.is_empty(),
            "trigger_text must be populated"
        );
        assert!(
            card.solution_brief
                .contains("JAVA_HOME=/usr/lib/jvm/java-17-openjdk"),
            "solution_brief should retain exact build command: {}",
            card.solution_brief
        );

        // 2) Deterministic Round-0 pre_turn_hints surfaces it EVEN for a query with zero keyword overlap!
        let kb = lib.knowledge_provider();
        let hits = kb
            .pre_turn_hints(&PreTurnRecallRequest {
                scope: MemoryScopeContext {
                    agent_id: "proj-acme-demo".to_owned(),
                    is_hub: false,
                    workspace: Some("projects/acme-demo".to_owned()),
                    owned_projects: vec!["acme-demo".to_owned()],
                    skills: Vec::new(),
                    device_id: None,
                    session_id: "chat-new-session".to_owned(),
                },
                query: "请排查会员钱包扣款逻辑并提交修复".to_owned(),
                memory_limit: 0,
                kb_limit: 3,
            })
            .await
            .unwrap();
        assert!(
            hits.iter().any(|h| h.doc_id == sop_id
                && h.l0_summary
                    .contains("JAVA_HOME=/usr/lib/jvm/java-17-openjdk")
                && h.heading_path
                    .contains("_ai/experiences/projects/acme-demo/")),
            "expected deterministic project SOP in Round-0 hints, got: {hits:#?}"
        );

        // 3) Hard scope isolation: another project must NOT receive acme-demo's SOP!
        let other_hits = kb
            .pre_turn_hints(&PreTurnRecallRequest {
                scope: MemoryScopeContext {
                    agent_id: "proj-other".to_owned(),
                    is_hub: false,
                    workspace: Some("projects/other-proj".to_owned()),
                    owned_projects: vec!["other-proj".to_owned()],
                    skills: Vec::new(),
                    device_id: None,
                    session_id: "chat-other".to_owned(),
                },
                query: "请排查构建与测试问题".to_owned(),
                memory_limit: 0,
                kb_limit: 3,
            })
            .await
            .unwrap();
        assert!(
            !other_hits.iter().any(|h| h.doc_id == sop_id),
            "project SOP leaked into unrelated project: {other_hits:#?}"
        );

        // 4) kb_read_section resolves sop-* directly!
        let sec = kb
            .read_section(&KnowledgeSectionRequest {
                doc_id: sop_id.clone(),
                section_id: None,
                heading_query: None,
            })
            .await
            .unwrap();
        assert!(sec
            .content
            .contains("-Dsurefire.failIfNoSpecifiedTests=false"));
    }

    #[tokio::test]
    async fn closed_loop_seams_shared_llm_overview_context_and_project_delete_cleanup() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join(".data");
        let ws_root = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws_root).unwrap();

        let paths = DataPaths::new(&data_dir, data_dir.join("astmora-seams.db"));
        let core_mem = MemoryStore::open(paths).unwrap();
        let core_emb = MemoryEmbedder::disabled();

        // Seam 1: Shared ApiLlmClient with UI-persisted provider (independent of env vars)
        let llm_store = astmora_core::llm::LlmStore::open_in_memory().unwrap();
        llm_store
            .upsert_provider(&astmora_core::llm::ProviderConfig {
                id: "ui-provider".to_owned(),
                vendor: "openai".to_owned(),
                base_url: "http://127.0.0.1:19999/v1".to_owned(),
                api_key: "sk-ui-test".to_owned(),
                default_protocol: astmora_core::llm::Protocol::OpenAiResponses,
                extra_headers: json!({}),
                enabled: true,
            })
            .unwrap();
        let llm_hub = astmora_core::llm::LlmHub::from_env(Some(llm_store)).unwrap();
        llm_hub.api().set_default_model("ui-custom-model");

        let lib = crate::library::LibraryEngine::open_with_llm(
            data_dir.clone(),
            ws_root.clone(),
            core_mem.clone(),
            core_emb,
            false,
            Some(llm_hub.api().clone()),
        )
        .unwrap();
        assert!(
            lib.state().team.llm_configured(),
            "shared UI LLM provider must mark team configured"
        );
        let (_, model) = lib
            .state()
            .team
            .llm_client()
            .expect("shared LLM client must be active");
        assert_eq!(model, "ui-custom-model");

        // Mount a KB doc under project:closed-loop-demo + write a project SOP + write domain memory
        let col_id = "project:closed-loop-demo";
        lib.state()
            .store
            .ensure_collection(
                col_id,
                "Closed Loop Docs",
                "",
                "workspace:closed-loop-demo",
                "",
                false,
            )
            .unwrap();
        lib.state()
            .store
            .ingest_document(
                col_id,
                "Architecture",
                "# Architecture\nCore design doc.\n",
                "projects/closed-loop-demo/ARCH.md",
                "imported",
                &[],
            )
            .await
            .unwrap();

        let _ = lib
            .state()
            .experiences
            .upsert(crate::library::experiences::UpsertExperienceReq {
                id: Some("sop-closed-loop".to_owned()),
                title: "Closed Loop Build SOP".to_owned(),
                kind: Some("playbook".to_owned()),
                status: Some("verified".to_owned()),
                load: Some("always".to_owned()),
                projects: vec!["closed-loop-demo".to_owned()],
                body_markdown: "## 解决做法\nRun cargo test.\n".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();

        core_mem
            .write_memory(
                &astmora_core::memory::MemoryScope::Domain("closed-loop-demo".to_owned()),
                astmora_core::memory::MemoryKind::Fact,
                "Always run closed-loop checks",
                astmora_core::memory::MemoryTier::Hot,
            )
            .unwrap();
        core_mem
            .write_memory(
                &astmora_core::memory::MemoryScope::User,
                astmora_core::memory::MemoryKind::Fact,
                "Keep user scope untouched",
                astmora_core::memory::MemoryTier::Hot,
            )
            .unwrap();

        // Verify cascade delete removes project KB collection & domain memory without touching user scope
        let removed_docs = lib.state().store.delete_collection_cascade(col_id).unwrap();
        assert_eq!(removed_docs, 1);
        assert!(lib
            .state()
            .store
            .list_documents(Some(col_id), true)
            .unwrap()
            .is_empty());

        let purged = core_mem
            .purge_scope_records("domain:closed-loop-demo")
            .unwrap();
        assert_eq!(purged, 1);
        assert!(core_mem
            .list_records(Some("domain:closed-loop-demo"), true, 10)
            .unwrap()
            .is_empty());
        assert_eq!(
            core_mem
                .list_records(Some("user"), false, 10)
                .unwrap()
                .len(),
            1,
            "user scope must remain untouched"
        );
    }

    #[tokio::test]
    async fn kb_scope_isolation_session_exclusion_and_core_memory_closed_loop() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join(".data");
        let ws_root = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws_root).unwrap();

        let paths = DataPaths::new(&data_dir, data_dir.join("astmora-iso.db"));
        let core_mem = MemoryStore::open(paths).unwrap();
        let core_emb = MemoryEmbedder::disabled();
        let lib = crate::library::LibraryEngine::open(
            data_dir.clone(),
            ws_root.clone(),
            core_mem.clone(),
            core_emb,
            false,
        )
        .unwrap();
        let store = &lib.state().store;

        // 1. Project A vs Project B scope isolation in KB search & pre-turn hints
        store
            .ensure_collection(
                "project:alpha",
                "Project Alpha",
                "",
                "workspace:alpha",
                "",
                false,
            )
            .unwrap();
        store
            .ensure_collection(
                "project:beta",
                "Project Beta",
                "",
                "workspace:beta",
                "",
                false,
            )
            .unwrap();
        let doc_a = store
            .ingest_document(
                "project:alpha",
                "Alpha Secret Spec",
                "# Alpha Secret Spec\n`AlphaGateway` listens on port 9101 for billing callbacks.\n",
                "projects/alpha/docs/spec.md",
                "imported",
                &[],
            )
            .await
            .unwrap();
        let doc_b = store
            .ingest_document(
                "project:beta",
                "Beta Secret Spec",
                "# Beta Secret Spec\n`BetaVault` rotates billing tokens on port 9202 every night.\n",
                "projects/beta/docs/spec.md",
                "imported",
                &[],
            )
            .await
            .unwrap();

        // Also ingest a hub agent session doc with authority="session"
        store
            .ensure_collection("agent-sessions", "智能体会话", "", "user", "", false)
            .unwrap();
        store
            .ingest_document(
                "agent-sessions",
                "Hub Private Chat",
                "# Hub Private Chat\n`AlphaGateway` private hub discussion on billing callbacks.\n",
                "sessions/intelligence-hub/main.md",
                "session",
                &[],
            )
            .await
            .unwrap();

        let agent_a_scope = MemoryScopeContext {
            agent_id: "proj-alpha".to_owned(),
            is_hub: false,
            workspace: Some("projects/alpha".to_owned()),
            owned_projects: vec!["alpha".to_owned()],
            skills: Vec::new(),
            device_id: None,
            session_id: "main".to_owned(),
        };

        // Agent A searching Beta's secret must get zero hits!
        let cross_hits = store
            .search_kb(&KnowledgeSearchRequest {
                scope: agent_a_scope.clone(),
                query: "BetaVault billing tokens 9202".to_owned(),
                collection_id: None,
                path_prefix: None,
                limit: 5,
            })
            .await
            .unwrap();
        assert!(
            !cross_hits.iter().any(|h| h.doc_id == doc_b.document.id),
            "project:beta doc leaked into agent alpha search: {cross_hits:?}"
        );

        // Agent A searching Alpha hits Alpha, and must NOT receive hub's private session!
        let alpha_hits = store
            .search_kb(&KnowledgeSearchRequest {
                scope: agent_a_scope.clone(),
                query: "AlphaGateway billing callbacks".to_owned(),
                collection_id: None,
                path_prefix: None,
                limit: 5,
            })
            .await
            .unwrap();
        assert!(alpha_hits.iter().any(|h| h.doc_id == doc_a.document.id));
        assert!(
            !alpha_hits.iter().any(|h| h.collection_id == "agent-sessions"),
            "hub session leaked into non-hub agent KB search: {alpha_hits:?}"
        );

        // Pre-turn hints must never return `agent-sessions` even for Hub!
        let kp = lib.knowledge_provider();
        let hub_hints = kp
            .pre_turn_hints(&PreTurnRecallRequest {
                scope: MemoryScopeContext {
                    agent_id: "intelligence-hub".to_owned(),
                    is_hub: true,
                    ..Default::default()
                },
                query: "Hub Private Chat AlphaGateway".to_owned(),
                memory_limit: 0,
                kb_limit: 5,
            })
            .await
            .unwrap();
        assert!(
            !hub_hints.iter().any(|h| h.collection_id == "agent-sessions"),
            "agent-sessions must be excluded from pre_turn_hints: {hub_hints:?}"
        );

        // 2. Real Core Memory <-> KB Reverse Loop & Memory Caveats bridge
        let (core_rec, _, _) = core_mem
            .write_memory_with_options(
                &astmora_core::memory::MemoryScope::Domain("alpha".to_owned()),
                astmora_core::memory::MemoryKind::Rule,
                "`AlphaGateway` production service listens on port 3000",
                astmora_core::memory::MemoryTier::Hot,
                astmora_core::memory::MemoryWriteOptions {
                    pinned: Some(true),
                    ..Default::default()
                },
            )
            .unwrap();

        // Update Alpha spec to port 8443 -> must detect conflict against Core Memory AND clean up old v1 vectors/sections
        let doc_a_v2 = store
            .ingest_document(
                "project:alpha",
                "Alpha Secret Spec",
                "# Alpha Secret Spec\n`AlphaGateway` production service migrated to port 8443.\n",
                "projects/alpha/docs/spec.md",
                "imported",
                &[],
            )
            .await
            .unwrap();
        assert!(
            doc_a_v2.conflicts_opened >= 1,
            "expected reverse-loop conflict against Core Memory: {doc_a_v2:?}"
        );

        // Old superseded v1 doc must have ZERO leftover vectors or sections in library.db
        let (v1_vecs, v1_secs): (i64, i64) = {
            let conn = store.conn().lock().unwrap();
            let v: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM kb_vectors WHERE doc_id = ?1",
                    rusqlite::params![doc_a.document.id],
                    |r| r.get(0),
                )
                .unwrap();
            let s: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM kb_sections WHERE doc_id = ?1",
                    rusqlite::params![doc_a.document.id],
                    |r| r.get(0),
                )
                .unwrap();
            (v, s)
        };
        assert_eq!(v1_vecs, 0, "superseded doc must purge stale kb_vectors");
        assert_eq!(v1_secs, 0, "superseded doc must purge stale kb_sections");

        // Reading v2 section surfaces Core Memory caveats automatically!
        let sec = store
            .read_kb_section(&KnowledgeSectionRequest {
                doc_id: doc_a_v2.document.id.clone(),
                section_id: None,
                heading_query: None,
            })
            .unwrap();
        assert!(
            sec.memory_caveats.iter().any(|c| c.contains("3000")),
            "read_kb_section should surface pinned Core Memory caveats: {:?}",
            sec.memory_caveats
        );

        // Resolving the conflict with `supersede_memory` forgets the real Core Memory record!
        let conflicts = store.list_conflicts(Some("open")).unwrap();
        let conf = conflicts
            .iter()
            .find(|c| c.memory_id == core_rec.id && c.kind == "kb_vs_core_memory")
            .expect("expected kb_vs_core_memory conflict");
        store
            .resolve_conflict(&conf.id, "supersede_memory", "user")
            .unwrap();
        let after = core_mem.get_record(&core_rec.id).unwrap().unwrap();
        assert_eq!(after.status, "obsolete");
    }

    #[tokio::test]
    async fn disk_deletion_removes_ghost_docs_and_remote_embed_failure_never_poisons_256d() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join(".data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let vault_root = crate::library::vault_layout::resolve_vault_root(&data_dir);
        crate::library::vault_layout::ensure_vault_scaffold(&vault_root).unwrap();

        // Point remote embedder at an unreachable port: must fail open (empty vec), NEVER write 256d hash!
        let remote_down = crate::library::embedding::Embedder::with_endpoint(
            "http://127.0.0.1:1/v1",
            "qwen3-embedding-4b",
            None,
        );
        assert!(remote_down.is_remote_enabled());
        assert_eq!(remote_down.model_key(), "embed::qwen3-embedding-4b");

        let store =
            MindStore::open(&data_dir.join("library.db"), remote_down).unwrap();
        let note_path = vault_root.join("work/docs/ephemeral-note.md");
        std::fs::write(
            &note_path,
            "# Ephemeral Work Note\n\n## Details\nUniqueTokenZeta999 for ghost deletion check.\n",
        )
        .unwrap();

        let rep1 = crate::library::doc_vault::rebuild_docs_from_disk(&store, &data_dir).await;
        assert!(
            rep1.added_or_updated >= 1,
            "expected ephemeral-note.md to be indexed: {rep1:?}"
        );
        assert_eq!(rep1.removed, 0);

        // Verify ZERO degraded 256d vectors were written during remote outage while FTS5 still finds it!
        let vec_count: i64 = {
            let conn = store.conn().lock().unwrap();
            conn.query_row("SELECT COUNT(*) FROM kb_vectors", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(
            vec_count, 0,
            "remote embedder failure must NOT poison kb_vectors with 256d local hash"
        );
        let hits = store
            .search_kb(&KnowledgeSearchRequest {
                scope: MemoryScopeContext::default(),
                query: "UniqueTokenZeta999".to_owned(),
                collection_id: None,
                path_prefix: None,
                limit: 5,
            })
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);

        // Delete the file on disk and rebuild -> ghost document must be removed!
        std::fs::remove_file(&note_path).unwrap();
        let rep2 = crate::library::doc_vault::rebuild_docs_from_disk(&store, &data_dir).await;
        assert_eq!(rep2.removed, 1, "deleted vault file must be purged: {rep2:?}");
        let hits_after = store
            .search_kb(&KnowledgeSearchRequest {
                scope: MemoryScopeContext::default(),
                query: "UniqueTokenZeta999".to_owned(),
                collection_id: None,
                path_prefix: None,
                limit: 5,
            })
            .await
            .unwrap();
        assert!(
            hits_after.is_empty(),
            "deleted vault file must no longer appear in KB search: {hits_after:?}"
        );
    }
}
