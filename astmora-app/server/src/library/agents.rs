use std::{collections::HashSet, path::Path, sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use astmora_core::{
    llm::{ApiLlmClient, CompletionRequest, ImageAttachment, LlmClient, LlmHub, LlmMessage},
    memory::MemoryStore as CoreFallbackMemoryStore,
    runtime::{
        KnowledgeSearchRequest, KnowledgeSectionRequest, MemoryRecallRequest, MemoryScopeContext,
        RecalledMemoryItem,
    },
};

use super::{
    experiences::{ExperienceHit, ExperienceRecallQuery, ExperienceService},
    kb_ingest::extract_entities_from_text,
    store::MindStore,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryAgentRosterEntry {
    pub id: String,
    pub name: String,
    pub role: String,
    pub read_only: bool,
    pub tools: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LoopCycleReport {
    pub used_llm: bool,
    pub episodes_checked: usize,
    pub episodes_extracted: usize,
    pub memories_written: usize,
    pub distilled_docs_created: usize,
    pub core_blocks_compiled: usize,
    pub open_conflicts: usize,
    pub agent_notes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MindChatRequest {
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub scope: MemoryScopeContext,
    #[serde(default)]
    pub collection_ids: Vec<String>,
    #[serde(default)]
    pub active_note_id: Option<String>,
    #[serde(default)]
    pub active_note_type: Option<String>,
    #[serde(default = "default_chat_true")]
    pub use_llm: bool,
    #[serde(default = "default_chat_true")]
    pub save_episode: bool,
    /// When true (only from user's local workbench toggle), also retrieves private personal albums/MP4s.
    #[serde(default)]
    pub include_personal_media: bool,
}

fn default_chat_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatCitation {
    /// `memory` | `kb` | `experience` | `media`
    pub kind: String,
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_start: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_end: Option<usize>,
    pub origin_or_authority: String,
    pub snippet: String,
    #[serde(default)]
    pub memory_caveats: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MindChatResponse {
    pub reply: String,
    pub used_llm: bool,
    pub citations: Vec<ChatCitation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode_id: Option<String>,
}

/// Stateless LLM/VLM synthesis helper for the Astmora Library (`kb_deep_research`,
/// `chat_with_mind`, `deep_recall`, and VLM vision analysis).
///
/// The legacy embedded `MemoryStudio` multi-agent sub-runtime has been removed;
/// continuous agent learning is now handled by each agent's native Companion Coach window.
pub struct MindAgentTeam {
    store: MindStore,
    core_memory: Option<CoreFallbackMemoryStore>,
    experiences: Option<ExperienceService>,
    llm_client: Arc<dyn LlmClient>,
    shared_llm_api: Option<Arc<ApiLlmClient>>,
    llm_configured: bool,
    llm_model: String,
    vlm_model: String,
}

impl MindAgentTeam {
    /// Build a production helper backed directly by the main server's shared `ApiLlmClient`
    /// so UI-configured providers, API keys, and live default model changes automatically flow into
    /// `kb_deep_research`, Library chat, and VLM analysis.
    pub fn with_shared_llm_api(
        store: MindStore,
        _data_dir: &Path,
        llm_api: Arc<ApiLlmClient>,
    ) -> Result<Self, String> {
        let default_model = llm_api.default_model();
        let has_store_providers = llm_api
            .store()
            .and_then(|s| s.list_providers().ok())
            .is_some_and(|p| p.iter().any(|x| x.enabled));
        let has_env = std::env::var("ASTMORA_LLM_API_KEY")
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
            || std::env::var("ASTMORA_LLM_ENDPOINT")
                .ok()
                .is_some_and(|v| !v.trim().is_empty());
        let llm_configured = has_store_providers || !default_model.trim().is_empty() || has_env;
        let llm_client: Arc<dyn LlmClient> = llm_api.clone();
        let mut team =
            Self::with_client(store, _data_dir, llm_client, default_model, llm_configured)?;
        team.shared_llm_api = Some(llm_api);
        Ok(team)
    }

    /// Build a standalone helper loading LLM credentials from environment (`ASTMORA_LLM_*`).
    pub fn from_env(store: MindStore, data_dir: &Path) -> Result<Self, String> {
        let llm_hub = LlmHub::from_env(None).map_err(|e| format!("init LlmHub: {e}"))?;
        let llm_client: Arc<dyn LlmClient> = llm_hub.api().clone();
        let default_model = llm_hub.api().default_model();
        let llm_configured = std::env::var("ASTMORA_LLM_API_KEY")
            .ok()
            .is_some_and(|v| !v.trim().is_empty())
            || std::env::var("ASTMORA_LLM_ENDPOINT")
                .ok()
                .is_some_and(|v| !v.trim().is_empty());
        Self::with_client(store, data_dir, llm_client, default_model, llm_configured)
    }

    /// Build a helper backed by a custom or mock `LlmClient` (ideal for tests & evals).
    pub fn with_client(
        store: MindStore,
        _studio_dir: &Path,
        llm_client: Arc<dyn LlmClient>,
        default_model: impl Into<String>,
        llm_configured: bool,
    ) -> Result<Self, String> {
        let default_model = default_model.into();
        let vlm_model = std::env::var("ASTMORA_MIND_VLM_MODEL")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_model.clone());

        Ok(Self {
            store,
            core_memory: None,
            experiences: None,
            llm_client,
            shared_llm_api: None,
            llm_configured,
            llm_model: default_model,
            vlm_model,
        })
    }

    pub fn with_core_memory(mut self, core_memory: CoreFallbackMemoryStore) -> Self {
        self.core_memory = Some(core_memory);
        self
    }

    pub fn with_experiences(mut self, experiences: ExperienceService) -> Self {
        self.experiences = Some(experiences);
        self
    }

    pub fn store(&self) -> &MindStore {
        &self.store
    }

    pub fn llm_configured(&self) -> bool {
        if let Some(ref api) = self.shared_llm_api {
            let has_store_providers = api
                .store()
                .and_then(|s| s.list_providers().ok())
                .is_some_and(|p| p.iter().any(|x| x.enabled));
            if has_store_providers || !api.default_model().trim().is_empty() {
                return true;
            }
        }
        self.llm_configured
    }

    pub fn llm_client(&self) -> Option<(Arc<dyn LlmClient>, String)> {
        if !self.llm_configured() {
            return None;
        }
        let model = self.active_llm_model();
        Some((self.llm_client.clone(), model))
    }

    fn active_llm_model(&self) -> String {
        self.shared_llm_api
            .as_ref()
            .map(|api| api.default_model())
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| self.llm_model.clone())
    }

    pub fn llm_model(&self) -> &str {
        &self.llm_model
    }

    pub fn vlm_model(&self) -> &str {
        &self.vlm_model
    }

    pub fn roster(&self) -> Vec<MemoryAgentRosterEntry> {
        Vec::new()
    }

    async fn complete_text(
        &self,
        system: &str,
        user_prompt: String,
        max_output_tokens: u32,
        temperature: f32,
        timeout_secs: u64,
    ) -> Result<String, String> {
        let model = self.active_llm_model();
        let req = CompletionRequest {
            model,
            messages: vec![LlmMessage::system(system), LlmMessage::user(user_prompt)],
            max_output_tokens: Some(max_output_tokens),
            temperature: Some(temperature),
            ..Default::default()
        };
        let resp = tokio::time::timeout(
            Duration::from_secs(timeout_secs),
            self.llm_client.complete(req, None, None),
        )
        .await
        .map_err(|_| format!("LLM synthesis timed out after {timeout_secs}s"))?
        .map_err(|e| format!("LLM synthesis failed: {e}"))?;
        Ok(resp.content)
    }

    /// Invoke the configured multimodal LLM (`ImageAttachment`) for privacy-gated VLM vision analysis.
    pub async fn analyze_images_with_vlm(
        &self,
        prompt: &str,
        images: Vec<ImageAttachment>,
    ) -> Result<String, String> {
        if !self.llm_configured() {
            return Err("未配置大模型端点/密钥，无法执行云端 VLM 识图".to_owned());
        }
        let model = if !self.vlm_model.trim().is_empty() {
            self.vlm_model.clone()
        } else {
            self.active_llm_model()
        };
        let mut user_msg = LlmMessage::user(prompt);
        user_msg.images = images;
        let req = CompletionRequest {
            model,
            messages: vec![
                LlmMessage::system(
                    "你是精准的多模态图片与视频帧分析助手，请严格按用户要求的 JSON 格式回复。",
                ),
                user_msg,
            ],
            max_output_tokens: Some(900),
            temperature: Some(0.2),
            ..Default::default()
        };
        let resp = tokio::time::timeout(
            Duration::from_secs(45),
            self.llm_client.complete(req, None, None),
        )
        .await
        .map_err(|_| "VLM 请求超时 (45s)".to_owned())?
        .map_err(|e| format!("VLM 调用失败: {e}"))?;
        Ok(resp.content)
    }

    /// Deterministic 0-Token core block recompile helper kept for legacy `/api/library/loop/run` compatibility.
    pub fn recompile_core_blocks_report(&self) -> Result<LoopCycleReport, String> {
        let active_memories = self.store.list_memories(None, false, 200)?;
        let mut scopes: HashSet<String> = HashSet::new();
        scopes.insert("user".to_owned());
        for m in &active_memories {
            scopes.insert(m.scope.clone());
        }
        let mut core_blocks_compiled = 0usize;
        for scope in &scopes {
            if self.store.recompile_core_block(scope).is_ok() {
                core_blocks_compiled += 1;
            }
        }
        let stats = self.store.stats()?;
        Ok(LoopCycleReport {
            used_llm: false,
            episodes_checked: 0,
            episodes_extracted: 0,
            memories_written: 0,
            distilled_docs_created: 0,
            core_blocks_compiled,
            open_conflicts: stats.open_conflicts,
            agent_notes: vec![
                "MemoryStudio 后台循环已退役；自优化由异步 A→B→C 单令牌三方接力环（审校 / 守门 / 实作，SessionKind::Review）接管。"
                    .to_owned(),
            ],
        })
    }

    /// Deep multi-hop recall across active + historical memories + entity graph.
    pub async fn deep_recall(
        &self,
        req: &MemoryRecallRequest,
        use_llm: bool,
    ) -> Result<String, String> {
        let mut hist_req = req.clone();
        hist_req.include_historical = true;
        hist_req.limit = req.limit.max(12);
        let items = self.store.recall_memories(&hist_req).await?;
        let entities = extract_entities_from_text(&req.query);
        let mut graph_snippets = Vec::new();
        for (ent, _) in entities.iter().take(3) {
            if let Ok(g) = self.store.graph_neighbors(ent, 6) {
                graph_snippets.push(g);
            }
        }

        if use_llm && self.llm_configured() && !items.is_empty() {
            let prompt = format!(
                "请对以下查询执行深度记忆追踪（包含历史演化链与实体关联），输出精炼的中文综合回答，每条关键结论标注 `[mem_xxx]` ID。\n\
                 查询: {}\n\
                 初筛记忆（含历史）:\n{}\n\
                 实体图谱邻域:\n{}",
                req.query,
                serde_json::to_string_pretty(&items).unwrap_or_default(),
                serde_json::to_string_pretty(&graph_snippets).unwrap_or_default(),
            );
            if let Ok(answer) = self
                .complete_text(
                    "你是严谨的记忆追踪检索助手，只基于提供的记忆与图谱原文综合回答，不得编造。",
                    prompt,
                    1200,
                    0.2,
                    45,
                )
                .await
            {
                if !answer.trim().is_empty() {
                    return Ok(answer);
                }
            }
        }

        if items.is_empty() {
            return Ok(format!(
                "未在当前或历史记忆中找到与 `{}` 直接相关的记录。",
                req.query
            ));
        }
        let mut out = format!("### 深度记忆追踪：`{}`\n", req.query);
        let active: Vec<_> = items.iter().filter(|m| m.valid_to.is_none()).collect();
        let historical: Vec<_> = items.iter().filter(|m| m.valid_to.is_some()).collect();
        if !active.is_empty() {
            out.push_str("\n#### 当前有效结论\n");
            for m in active.iter().take(6) {
                out.push_str(&format!(
                    "- **[{}]** (`{}`, origin=`{}`): {}\n",
                    m.id, m.scope, m.origin, m.content
                ));
            }
        }
        if !historical.is_empty() {
            out.push_str("\n#### 历史演进与已被替代记录\n");
            for m in historical.iter().take(6) {
                out.push_str(&format!(
                    "- ~~[{}]~~ (valid_to=`{}`): {}\n",
                    m.id,
                    m.valid_to.as_deref().unwrap_or("superseded"),
                    m.content
                ));
            }
        }
        Ok(out)
    }

    /// Multi-section Knowledge Base deep research with cross-layer Memory Caveats and line citations.
    pub async fn kb_deep_research(
        &self,
        req: &KnowledgeSearchRequest,
        use_llm: bool,
    ) -> Result<String, String> {
        let hits = self.store.search_kb(req).await?;
        let mut detailed = Vec::new();
        for hit in hits.iter().take(4) {
            if let Ok(sec) = self.store.read_kb_section(&KnowledgeSectionRequest {
                doc_id: hit.doc_id.clone(),
                section_id: Some(hit.section_id.clone()),
                heading_query: None,
            }) {
                detailed.push(sec);
            }
        }

        if use_llm && self.llm_configured() && !detailed.is_empty() {
            let prompt = format!(
                "请基于以下知识库命中章节与跨层记忆补充（Memory Caveats），输出结构化、带行号引用的调研结论。\n\
                 引用格式：`[doc_id#heading_path:Lstart-Lend]`。\n\
                 若存在 `memory_caveats`，必须在结论中显式标注“最新实战记忆补充”。\n\
                 查询: {}\n\
                 初筛章节详情:\n{}",
                req.query,
                serde_json::to_string_pretty(&detailed).unwrap_or_default(),
            );
            if let Ok(answer) = self
                .complete_text(
                    "你是严谨的知识库深度调研助手，只依据提供的章节原文回答并严格附上行号引用。",
                    prompt,
                    1400,
                    0.2,
                    45,
                )
                .await
            {
                if !answer.trim().is_empty() {
                    return Ok(answer);
                }
            }
        }

        if detailed.is_empty() {
            return Ok(format!("知识库中未检索到与 `{}` 匹配的章节。", req.query));
        }
        let mut out = format!("### 知识库深度调研：`{}`\n", req.query);
        let mut all_caveats = Vec::new();
        for sec in &detailed {
            out.push_str(&format!(
                "\n#### {} — `{}` ([{}#{}:L{}-L{}], authority=`{}`)\n{}\n",
                sec.title,
                sec.heading_path,
                sec.doc_id,
                sec.heading_path,
                sec.line_start,
                sec.line_end,
                sec.authority,
                truncate_str(&sec.content, 1200)
            ));
            for c in &sec.memory_caveats {
                if !all_caveats.contains(c) {
                    all_caveats.push(c.clone());
                }
            }
        }
        if !all_caveats.is_empty() {
            out.push_str("\n#### 最新实战记忆补充 (Memory Caveats)\n");
            for c in all_caveats {
                out.push_str(&format!("- {c}\n"));
            }
        }
        Ok(out)
    }

    /// Multi-turn interactive AI Chat grounded in Core Memory + Experiences + Knowledge Base + Media.
    pub async fn chat_with_mind(&self, req: &MindChatRequest) -> Result<MindChatResponse, String> {
        let last_user = req
            .messages
            .iter()
            .rev()
            .find(|m| m.role == "user")
            .map(|m| m.content.trim().to_owned())
            .unwrap_or_default();
        if last_user.is_empty() {
            return Err("chat message cannot be empty".to_owned());
        }

        let mut core_block = self
            .store
            .render_core_block_for_context(&req.scope)
            .unwrap_or_default();
        if let Some(ref core_mem) = self.core_memory {
            if let Ok(pinned_or_hot) = core_mem.list_records(None, false, 15) {
                let extra_lines: Vec<String> = pinned_or_hot
                    .into_iter()
                    .filter(|r| r.pinned || r.tier == "hot")
                    .take(8)
                    .map(|r| format!("- [{} · {}] {}", r.scope, r.kind, r.content))
                    .collect();
                if !extra_lines.is_empty() {
                    if !core_block.trim().is_empty() {
                        core_block.push('\n');
                    }
                    core_block.push_str(&extra_lines.join("\n"));
                }
            }
        }
        let mut mem_hits = self
            .store
            .recall_memories(&MemoryRecallRequest {
                scope: req.scope.clone(),
                query: last_user.clone(),
                requested_scope: None,
                include_historical: true,
                limit: 8,
            })
            .await
            .unwrap_or_default();
        if let Some(ref core_mem) = self.core_memory {
            let core_scopes: Option<Vec<String>> =
                if req.scope.is_hub || req.scope.agent_id.trim().is_empty() {
                    None
                } else {
                    let mut sc = vec!["user".to_owned()];
                    let aid = req.scope.agent_id.trim();
                    if !aid.is_empty() {
                        sc.push(format!("agent:{aid}"));
                    }
                    for proj in &req.scope.owned_projects {
                        if let Ok(ms) =
                            astmora_core::memory::MemoryScope::parse(&format!("domain:{proj}"))
                        {
                            let k = ms.as_key();
                            if !sc.contains(&k) {
                                sc.push(k);
                            }
                        }
                    }
                    if let Some(ws) = req.scope.workspace.as_deref() {
                        let norm = ws.replace('\\', "/");
                        if let Some(slug) = norm.rsplit('/').find(|seg| !seg.is_empty()) {
                            if let Ok(ms) =
                                astmora_core::memory::MemoryScope::parse(&format!("domain:{slug}"))
                            {
                                let k = ms.as_key();
                                if !sc.contains(&k) {
                                    sc.push(k);
                                }
                            }
                        }
                    }
                    Some(sc)
                };
            let core_emb = self.store.embedder().core_embedder();
            let qvec = if core_emb.is_enabled() {
                core_emb
                    .embed_query_with_timeout(&last_user, Duration::from_millis(800))
                    .await
            } else {
                None
            };
            let qvec_ref = qvec.as_deref().map(|v| (core_emb.model_key(), v));
            if let Ok(core_recs) =
                core_mem.recall_hybrid(&last_user, qvec_ref, core_scopes.as_deref(), true, 8)
            {
                for (rank, r) in core_recs.into_iter().enumerate() {
                    if mem_hits.iter().any(|m| m.id == r.id) {
                        continue;
                    }
                    let rank_score = (0.85 / (1.0 + (rank as f32) * 0.15)).clamp(0.25, 0.85);
                    mem_hits.push(RecalledMemoryItem {
                        id: r.id,
                        kind: r.kind,
                        scope: r.scope,
                        origin: r.origin,
                        confidence: r.confidence,
                        pinned: r.pinned,
                        l0_summary: truncate_str(&r.content, 64),
                        content: r.content,
                        evidence_quote: None,
                        valid_from: Some(r.created_at.to_rfc3339()),
                        valid_to: (r.status != "active").then(|| r.updated_at.to_rfc3339()),
                        score: rank_score,
                    });
                }
            }
        }
        let exp_hits = if let Some(ref exps) = self.experiences {
            let project = super::experiences::resolve_project_from_scope(
                &req.scope.owned_projects,
                req.scope.workspace.as_deref(),
            );
            exps.recall(&ExperienceRecallQuery {
                query: last_user.clone(),
                project,
                skills: req.scope.skills.clone(),
                agent_id: if req.scope.agent_id.trim().is_empty() {
                    None
                } else {
                    Some(req.scope.agent_id.clone())
                },
                device_id: req.scope.device_id.clone(),
                limit: 3,
                embed_timeout_ms: Some(150),
                ..Default::default()
            })
            .await
            .unwrap_or_default()
        } else {
            Vec::new()
        };

        let kb_hits = if req.collection_ids.is_empty() {
            self.store
                .search_kb(&KnowledgeSearchRequest {
                    scope: req.scope.clone(),
                    query: last_user.clone(),
                    collection_id: None,
                    path_prefix: None,
                    limit: 6,
                })
                .await
                .unwrap_or_default()
        } else {
            let mut acc = Vec::new();
            for cid in &req.collection_ids {
                if let Ok(mut part) = self
                    .store
                    .search_kb(&KnowledgeSearchRequest {
                        scope: req.scope.clone(),
                        query: last_user.clone(),
                        collection_id: Some(cid.clone()),
                        path_prefix: None,
                        limit: 4,
                    })
                    .await
                {
                    acc.append(&mut part);
                }
            }
            acc.sort_by(|a, b| b.score.total_cmp(&a.score));
            acc.truncate(6);
            acc
        };

        let mut kb_sections = Vec::new();
        for h in kb_hits.iter().take(4) {
            if let Ok(sec) = self.store.read_kb_section(&KnowledgeSectionRequest {
                doc_id: h.doc_id.clone(),
                section_id: Some(h.section_id.clone()),
                heading_query: None,
            }) {
                kb_sections.push(sec);
            }
        }

        let mut active_note_block = String::new();
        if let Some(ref note_id) = req.active_note_id {
            if req.active_note_type.as_deref() == Some("memory") {
                if let Ok(Some(m)) = self.store.get_memory(note_id) {
                    active_note_block = format!(
                        "当前打开的记忆节点 `[{}]` ({}, {}):\n{}\n",
                        m.id, m.scope, m.origin, m.content
                    );
                } else if let Some(ref core_mem) = self.core_memory {
                    if let Ok(Some(r)) = core_mem.get_record(note_id) {
                        active_note_block = format!(
                            "当前打开的核心记忆 `[{}]` ({}, {}):\n{}\n",
                            r.id, r.scope, r.origin, r.content
                        );
                    }
                }
            } else if req.active_note_type.as_deref() == Some("experience")
                || note_id.starts_with("exp_")
            {
                if let Some(ref exps) = self.experiences {
                    if let Ok(Some(card)) = exps.get(note_id) {
                        active_note_block = format!(
                            "当前打开的实战经验 `[{}]` 《{}》 ({} · {}):\n{}\n",
                            card.id,
                            card.title,
                            card.kind,
                            card.status,
                            truncate_str(&card.body_markdown, 1800)
                        );
                    }
                }
            } else if let Ok(Some((doc, raw))) = self.store.get_document_raw(note_id) {
                active_note_block = format!(
                    "当前打开的知识文档 `[{}]` 《{}》 ({}):\n{}\n",
                    doc.id,
                    doc.title,
                    doc.authority,
                    truncate_str(&raw, 1800)
                );
            }
        }

        let media_hits = self
            .store
            .search_media_hybrid(&last_user, req.include_personal_media, 4)
            .await
            .unwrap_or_default();

        let mut citations: Vec<ChatCitation> = Vec::new();
        let mut seen_cites: HashSet<String> = HashSet::new();
        for h in &kb_hits {
            let key = format!("kb:{}:{}", h.doc_id, h.section_id);
            if seen_cites.insert(key) {
                citations.push(ChatCitation {
                    kind: "kb".to_owned(),
                    id: h.doc_id.clone(),
                    title: h.title.clone(),
                    section_id: Some(h.section_id.clone()),
                    heading_path: Some(h.heading_path.clone()),
                    line_start: Some(h.line_start),
                    line_end: Some(h.line_end),
                    origin_or_authority: h.authority.clone(),
                    snippet: truncate_str(&h.snippet, 220),
                    memory_caveats: h.memory_caveats.clone(),
                    thumb_url: None,
                    media_kind: None,
                    space: None,
                });
            }
        }
        for m in &mem_hits {
            let key = format!("mem:{}", m.id);
            if seen_cites.insert(key) {
                citations.push(ChatCitation {
                    kind: "memory".to_owned(),
                    id: m.id.clone(),
                    title: truncate_str(&m.l0_summary, 48),
                    section_id: None,
                    heading_path: None,
                    line_start: None,
                    line_end: None,
                    origin_or_authority: m.origin.clone(),
                    snippet: truncate_str(&m.content, 220),
                    memory_caveats: Vec::new(),
                    thumb_url: None,
                    media_kind: None,
                    space: None,
                });
            }
        }
        for eh in &exp_hits {
            let key = format!("exp:{}", eh.card.id);
            if seen_cites.insert(key) {
                citations.push(ChatCitation {
                    kind: "experience".to_owned(),
                    id: eh.card.id.clone(),
                    title: eh.card.title.clone(),
                    section_id: None,
                    heading_path: Some(eh.specificity_label.clone()),
                    line_start: None,
                    line_end: None,
                    origin_or_authority: format!("{} · {}", eh.card.kind, eh.card.status),
                    snippet: truncate_str(&eh.card.body_markdown, 220),
                    memory_caveats: Vec::new(),
                    thumb_url: None,
                    media_kind: None,
                    space: None,
                });
            }
        }
        for mh in &media_hits {
            let key = format!("media:{}", mh.asset.id);
            if seen_cites.insert(key) {
                let raw_snip = if !mh.asset.caption.trim().is_empty() {
                    mh.asset.caption.as_str()
                } else if !mh.asset.ocr_text.trim().is_empty() {
                    mh.asset.ocr_text.as_str()
                } else {
                    mh.asset.filename.as_str()
                };
                citations.push(ChatCitation {
                    kind: "media".to_owned(),
                    id: mh.asset.id.clone(),
                    title: if mh.asset.title.trim().is_empty() {
                        mh.asset.filename.clone()
                    } else {
                        mh.asset.title.clone()
                    },
                    section_id: None,
                    heading_path: Some(mh.asset.library_name.clone()),
                    line_start: None,
                    line_end: None,
                    origin_or_authority: mh.match_reason.clone(),
                    snippet: truncate_str(raw_snip, 180),
                    memory_caveats: Vec::new(),
                    thumb_url: mh
                        .asset
                        .thumb_url
                        .clone()
                        .or_else(|| mh.asset.poster_url.clone()),
                    media_kind: Some(mh.asset.media_kind.clone()),
                    space: Some(mh.asset.space.clone()),
                });
            }
        }

        let media_prompt_json: Vec<Value> = media_hits
            .iter()
            .map(|mh| {
                json!({
                    "id": mh.asset.id,
                    "filename": mh.asset.filename,
                    "title": mh.asset.title,
                    "media_kind": mh.asset.media_kind,
                    "space": mh.asset.space,
                    "library": mh.asset.library_name,
                    "taken_at": mh.asset.taken_at,
                    "caption": truncate_str(&mh.asset.caption, 280),
                    "ocr_text": truncate_str(&mh.asset.ocr_text, 400),
                    "tags": mh.asset.tags,
                    "match_reason": mh.match_reason,
                })
            })
            .collect();

        let effective_llm = req.use_llm && self.llm_configured();
        let reply = if effective_llm {
            let history_text: String = req
                .messages
                .iter()
                .rev()
                .take(8)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .map(|m| {
                    format!(
                        "{}: {}",
                        if m.role == "user" { "用户" } else { "助手" },
                        truncate_str(&m.content, 500)
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");

            let prompt = format!(
                "你是 Astmora 资料库问答与调研助手（基于 Core Memory + 实战经验卡 + 知识库 + 多模态媒体库）。\n\
                 回答规范：\n\
                 1. 严格基于检索到的记忆、实战经验、知识库与媒体素材原文回答，不得编造；如果库里没有相关记录，直接诚实说明。\n\
                 2. 每条关键事实务必使用精确行内引用：`[mem_xxx]`、`[exp_xxx]`、`[doc_xxx#章节路径:L起始-L结束]` 或 `[med_xxx]`。\n\
                 3. 若知识文档存在 `memory_caveats` 或与最新高可信实测记忆有差异，必须显式指出。\n\n\
                 ### 热核心记忆 (Core Block)\n{}\n\n\
                 {}\
                 ### 命中记忆（含历史演进）\n{}\n\n\
                 ### 命中实战经验卡\n{}\n\n\
                 ### 命中知识库章节（含 Memory Caveats）\n{}\n\n\
                 ### 命中图片/MP4/PDF 多模态素材\n{}\n\n\
                 ### 对话上下文\n{}",
                if core_block.trim().is_empty() {
                    "(暂无置顶核心记忆)"
                } else {
                    core_block.as_str()
                },
                if active_note_block.is_empty() {
                    String::new()
                } else {
                    format!("### 用户当前正在阅读的笔记\n{active_note_block}\n")
                },
                serde_json::to_string_pretty(&mem_hits).unwrap_or_default(),
                if exp_hits.is_empty() {
                    "[]".to_owned()
                } else {
                    serde_json::to_string_pretty(&exp_hits).unwrap_or_default()
                },
                serde_json::to_string_pretty(&kb_sections).unwrap_or_default(),
                if media_prompt_json.is_empty() {
                    "[]".to_owned()
                } else {
                    serde_json::to_string_pretty(&media_prompt_json).unwrap_or_default()
                },
                history_text,
            );
            match self
                .complete_text(
                    "你是 Astmora 资料库问答助手，严格依据检索证据作答并保留精确引用标记。",
                    prompt,
                    1600,
                    0.2,
                    60,
                )
                .await
            {
                Ok(ans) if !ans.trim().is_empty() => ans,
                _ => build_deterministic_chat_reply(
                    &last_user,
                    &mem_hits,
                    &exp_hits,
                    &kb_sections,
                    &media_hits,
                ),
            }
        } else {
            build_deterministic_chat_reply(
                &last_user,
                &mem_hits,
                &exp_hits,
                &kb_sections,
                &media_hits,
            )
        };

        Ok(MindChatResponse {
            reply,
            used_llm: effective_llm,
            citations,
            episode_id: None,
        })
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        let mut out: String = trimmed.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

fn build_deterministic_chat_reply(
    query: &str,
    mem_hits: &[RecalledMemoryItem],
    exp_hits: &[ExperienceHit],
    kb_sections: &[astmora_core::runtime::KnowledgeSectionContent],
    media_hits: &[super::media_ai::MediaSearchHit],
) -> String {
    if mem_hits.is_empty() && exp_hits.is_empty() && kb_sections.is_empty() && media_hits.is_empty()
    {
        return format!(
            "当前记忆库、知识库与可见媒体库中尚未找到与「{query}」直接相关的内容。你可以先在左侧导入文档、上传图片/MP4，或开启「含个人相册/视频」再检索。"
        );
    }
    let mut out = format!("围绕「**{query}**」检索到以下依据：\n\n");
    if !kb_sections.is_empty() {
        out.push_str("### 知识库依据\n");
        for s in kb_sections.iter().take(3) {
            out.push_str(&format!(
                "- **{}** [`{}#{}:L{}-L{}`] ({})：\n  {}\n",
                s.title,
                s.doc_id,
                s.heading_path,
                s.line_start,
                s.line_end,
                s.authority,
                truncate_str(&s.content, 260)
            ));
            for c in &s.memory_caveats {
                out.push_str(&format!("  > ⚠ 实战记忆补充：{c}\n"));
            }
        }
        out.push('\n');
    }
    if !mem_hits.is_empty() {
        out.push_str("### 相关记忆\n");
        for m in mem_hits.iter().take(5) {
            let status = if m.valid_to.is_some() {
                "（历史已被替代）"
            } else {
                ""
            };
            out.push_str(&format!(
                "- [`{}`] ({} · {}){}: {}\n",
                m.id, m.scope, m.origin, status, m.content
            ));
        }
        out.push('\n');
    }
    if !exp_hits.is_empty() {
        out.push_str("### 实战经验卡\n");
        for eh in exp_hits.iter().take(3) {
            out.push_str(&format!(
                "- [`{}`] **{}** ({} · {}): {}\n",
                eh.card.id,
                eh.card.title,
                eh.specificity_label,
                eh.card.kind,
                eh.card.solution_brief
            ));
        }
        out.push('\n');
    }
    if !media_hits.is_empty() {
        out.push_str("### 命中图片 / MP4 / 文档素材\n");
        for mh in media_hits.iter().take(4) {
            let detail = if !mh.asset.caption.trim().is_empty() {
                truncate_str(&mh.asset.caption, 140)
            } else if !mh.asset.ocr_text.trim().is_empty() {
                format!("OCR: {}", truncate_str(&mh.asset.ocr_text, 140))
            } else {
                mh.asset.library_name.clone()
            };
            out.push_str(&format!(
                "- [`{}`] **{}** ({} · {} · {}): {}\n",
                mh.asset.id,
                mh.asset.filename,
                mh.asset.media_kind,
                mh.asset.space,
                mh.match_reason,
                detail
            ));
        }
    }
    out
}
