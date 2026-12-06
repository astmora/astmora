pub mod models;
pub mod owner;
pub mod router;
pub mod store;
pub mod tools;

use std::{path::PathBuf, sync::Arc};

use axum::Router;

use astmora_core::runtime::{Runtime, ToolProvider};

use crate::{
    issues::WorkIssueStore,
    library::{store::MindStore, ExperienceService},
};

pub use models::*;
pub use store::ProjectStore;

#[derive(Clone)]
pub struct ProjectEngine {
    pub store: ProjectStore,
    pub workspace_root: PathBuf,
    pub issues: WorkIssueStore,
    pub runtime: Option<Runtime>,
    pub experiences: Option<ExperienceService>,
    pub library_store: Option<MindStore>,
}

impl ProjectEngine {
    pub fn open(
        data_dir: PathBuf,
        workspace_root: PathBuf,
        issues: WorkIssueStore,
    ) -> Result<Self, String> {
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| format!("create project data_dir '{}': {e}", data_dir.display()))?;
        let db_path = data_dir.join("projects.db");
        let store = ProjectStore::open(&db_path)?;
        Ok(Self {
            store,
            workspace_root,
            issues,
            runtime: None,
            experiences: None,
            library_store: None,
        })
    }

    pub fn with_runtime(mut self, runtime: Runtime) -> Self {
        self.runtime = Some(runtime);
        self
    }

    pub fn with_experiences(mut self, experiences: ExperienceService) -> Self {
        self.experiences = Some(experiences);
        self
    }

    pub fn with_library_store(mut self, library_store: MindStore) -> Self {
        self.library_store = Some(library_store);
        self
    }

    pub fn tool_provider(&self) -> Arc<dyn ToolProvider> {
        tools::ProjectToolProvider::new(self.clone())
    }

    pub fn router(&self) -> Router {
        router::project_router(self.clone())
    }
}

/// Trigger non-blocking background session memory distillation when a project task transitions
/// to `completed = true`. Respects persisted distillation watermarks so repeat calls are no-ops.
pub fn spawn_task_completion_distill(
    engine: &ProjectEngine,
    task: &ProjectTask,
    fallback_agent_id: Option<&str>,
    fallback_session_id: Option<&str>,
) -> bool {
    let Some(runtime) = engine.runtime.clone() else {
        return false;
    };
    let agent_id = if !task.linked_agent_id.trim().is_empty() {
        task.linked_agent_id.trim().to_owned()
    } else if let Some(aid) = fallback_agent_id.map(str::trim).filter(|s| !s.is_empty()) {
        aid.to_owned()
    } else {
        return false;
    };
    let session_id = if !task.linked_session_id.trim().is_empty() {
        task.linked_session_id.trim().to_owned()
    } else if let Some(sid) = fallback_session_id.map(str::trim).filter(|s| !s.is_empty()) {
        sid.to_owned()
    } else {
        return false;
    };
    if !runtime.memory_distill_config().enabled {
        return false;
    }
    let tid = task.id.clone();
    tokio::spawn(async move {
        match runtime
            .distill_session_memory(&agent_id, &session_id, true)
            .await
        {
            Ok(rep) => {
                if rep.added > 0 || rep.superseded > 0 || rep.scanned_entries > 0 {
                    tracing::info!(
                        task_id = %tid,
                        agent_id = %agent_id,
                        session_id = %session_id,
                        scanned_entries = rep.scanned_entries,
                        added = rep.added,
                        superseded = rep.superseded,
                        "task-completion memory distillation finished"
                    );
                }
            }
            Err(err) => {
                tracing::debug!(
                    task_id = %tid,
                    agent_id = %agent_id,
                    session_id = %session_id,
                    error = %err,
                    "task-completion memory distillation skipped/failed"
                );
            }
        }
    });
    true
}
