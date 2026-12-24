#![allow(dead_code)]

pub mod agents;
pub mod doc_extract;
pub mod doc_vault;
pub mod embedding;
pub mod evals;
pub mod experiences;
pub mod kb_ingest;
pub mod maintenance;
pub mod mcp_server;
pub mod media;
pub mod media_ai;
pub mod media_vault;
pub mod provider;
pub mod router;
pub mod schema;
pub mod session_sync;
pub mod store;
pub mod topology;
pub mod vault_layout;
pub mod watcher;

use std::{path::PathBuf, sync::Arc};

use axum::Router;

use astmora_core::{
    domain::{AgentStore, ArchiveStore, SessionStore},
    llm::LlmStore,
    memory::{MemoryEmbedder, MemoryStore},
    runtime::{KnowledgeProvider, RuntimeHook, ToolProvider},
};

pub use embedding::Embedder;
pub use experiences::ExperienceService;
pub use maintenance::{EnduranceMaintenanceReport, EnduranceService, EnduranceStatus};
pub use provider::EmbeddedLibraryProvider;
pub use router::{library_router, MemoryServerState as LibraryServerState};
pub use session_sync::SessionSyncService;
pub use store::MindStore as LibraryStore;

use agents::MindAgentTeam;
use watcher::MediaVaultWatcher;

/// Native embedded Astmora Library (Knowledge Docs MD SSOT + Multi-Dimensional Experience Engine
/// + Editable Memory Vault + Media Vault + Session Archive) running directly inside `astmora-server`.
#[derive(Clone)]
pub struct LibraryEngine {
    state: LibraryServerState,
}

impl LibraryEngine {
    pub fn open(
        data_dir: PathBuf,
        workspace_root: PathBuf,
        core_memory: MemoryStore,
        core_embedder: MemoryEmbedder,
        start_watcher: bool,
    ) -> Result<Self, String> {
        Self::open_with_llm(
            data_dir,
            workspace_root,
            core_memory,
            core_embedder,
            start_watcher,
            None,
        )
    }

    pub fn open_with_llm(
        data_dir: PathBuf,
        workspace_root: PathBuf,
        core_memory: MemoryStore,
        core_embedder: MemoryEmbedder,
        start_watcher: bool,
        shared_llm: Option<Arc<astmora_core::llm::ApiLlmClient>>,
    ) -> Result<Self, String> {
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| format!("create library data_dir '{}': {e}", data_dir.display()))?;
        astmora_core::domain::register_workspace_vault_root(&data_dir, &workspace_root);
        media::register_local_data_dir(&data_dir);
        let db_path = data_dir.join("library.db");
        let vault_root = vault_layout::resolve_vault_root(&data_dir);
        vault_layout::ensure_vault_scaffold(&vault_root)?;

        // Reuse the runtime's shared `MemoryEmbedder` whenever no explicit Mind-only override is set
        // so Core Memory, Experiences, KB, and Media share ONE HTTP pool, LRU query cache, and model_key.
        let has_mind_override = std::env::var("ASTMORA_MIND_EMBED_ENDPOINT")
            .ok()
            .is_some_and(|s| !s.trim().is_empty())
            && std::env::var("ASTMORA_MIND_EMBED_MODEL")
                .ok()
                .is_some_and(|s| !s.trim().is_empty());
        let embedder = if !has_mind_override && core_embedder.is_enabled() {
            Embedder::from_core(core_embedder.clone())
        } else {
            Embedder::from_env()
        };
        let store = LibraryStore::open(&db_path, embedder)?;
        store.attach_core_memory(core_memory.clone());
        store.init_media_vault(&vault_root)?;
        for (col_id, col_name, col_desc) in [
            ("work", "工作文档", "跨项目工作文档、方案、SOP 与制度"),
            ("default", "技术学习", "学习的技术文档与通用工程笔记"),
            ("reading", "读书与剪藏", "读书笔记、论文、课程与网页剪藏"),
            ("people", "个人关系", "家人、朋友、客户与重要人脉关系卡"),
            ("life", "生活日程", "生日、重要纪念日与生活记录"),
        ] {
            let _ = store.ensure_collection(
                col_id,
                col_name,
                col_desc,
                "user",
                &vault_root.display().to_string(),
                false,
            );
        }
        let experiences = ExperienceService::new(store.clone(), &data_dir, workspace_root.clone())?;
        // Markdown SSOT materialization (`materialize_existing_docs_to_disk` /
        // `materialize_all_sidecars`) is intentionally deferred into `EnduranceService::reconcile_on_startup`
        // so server boot binds the HTTP listener immediately without walking thousands of files first.

        let studio_dir = data_dir.join("library-studio");
        let base_team = match shared_llm {
            Some(api) => MindAgentTeam::with_shared_llm_api(store.clone(), &studio_dir, api)?,
            None => MindAgentTeam::from_env(store.clone(), &studio_dir)?,
        };
        let team = Arc::new(
            base_team
                .with_core_memory(core_memory.clone())
                .with_experiences(experiences.clone()),
        );

        let watcher = if start_watcher {
            let w = MediaVaultWatcher::new(store.clone(), team.clone(), vault_root.clone());
            w.clone().spawn();
            Some(w)
        } else {
            None
        };

        let state = LibraryServerState {
            store,
            team,
            core_memory,
            core_embedder,
            auth_token: None,
            data_dir,
            workspace_root,
            vault_root,
            watcher,
            session_sync: None,
            experiences,
            endurance: None,
        };
        Ok(Self { state })
    }

    pub fn attach_session_sync(
        &mut self,
        agents: AgentStore,
        sessions: SessionStore,
        archive: ArchiveStore,
    ) -> SessionSyncService {
        let svc = SessionSyncService::new(
            self.state.store.clone(),
            agents,
            sessions,
            archive,
            &self.state.data_dir,
        );
        self.state.session_sync = Some(svc.clone());
        svc
    }

    pub fn attach_endurance(
        &mut self,
        archive: Option<ArchiveStore>,
        llm_store: Option<LlmStore>,
    ) -> EnduranceService {
        let svc = EnduranceService::new(
            self.state.store.clone(),
            self.state.core_memory.clone(),
            self.state.core_embedder.clone(),
            self.state.experiences.clone(),
            self.state.session_sync.clone(),
            archive,
            llm_store,
            self.state.data_dir.clone(),
        );
        self.state.endurance = Some(svc.clone());
        svc
    }

    pub fn knowledge_provider(&self) -> Arc<dyn KnowledgeProvider> {
        Arc::new(EmbeddedLibraryProvider::new(
            self.state.store.clone(),
            self.state.team.clone(),
            self.state.experiences.clone(),
        ))
    }

    pub fn experience_hook(&self) -> Arc<dyn RuntimeHook> {
        self.state
            .experiences
            .runtime_hook_with_llm(self.state.team.llm_client())
    }

    pub fn experience_tool_provider(&self) -> Arc<dyn ToolProvider> {
        self.state.experiences.tool_provider()
    }

    pub fn router(&self) -> Router {
        library_router(self.state.clone())
    }

    pub fn state(&self) -> &LibraryServerState {
        &self.state
    }
}
