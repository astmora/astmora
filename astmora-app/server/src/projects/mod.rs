pub mod models;
pub mod owner;
pub mod roadmap;
pub mod router;
pub mod store;
pub mod testcases;
pub mod tools;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use axum::Router;

use astmora_core::runtime::{Runtime, ToolProvider};

use crate::{
    issues::autonomy::IssueAutonomyCoordinator,
    library::{store::MindStore, ExperienceService},
};

pub use models::*;
pub use store::ProjectStore;
pub use testcases::*;

#[derive(Clone)]
pub struct ProjectEngine {
    pub store: ProjectStore,
    pub workspace_root: PathBuf,
    pub runtime: Option<Runtime>,
    pub experiences: Option<ExperienceService>,
    pub library_store: Option<MindStore>,
    pub groups: Option<crate::groups::GroupManager>,
    pub autonomy: Arc<Mutex<Option<IssueAutonomyCoordinator>>>,
}

impl ProjectEngine {
    pub fn open_with_store(
        data_dir: PathBuf,
        workspace_root: PathBuf,
        store: ProjectStore,
    ) -> Result<Self, String> {
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| format!("create project data_dir '{}': {e}", data_dir.display()))?;
        Ok(Self {
            store,
            workspace_root,
            runtime: None,
            experiences: None,
            library_store: None,
            groups: None,
            autonomy: Arc::new(Mutex::new(None)),
        })
    }

    pub fn open(data_dir: PathBuf, workspace_root: PathBuf) -> Result<Self, String> {
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| format!("create project data_dir '{}': {e}", data_dir.display()))?;
        let store = ProjectStore::open(&data_dir.join("projects.db"))?;
        Self::open_with_store(data_dir, workspace_root, store)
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

    pub fn with_groups(mut self, groups: crate::groups::GroupManager) -> Self {
        self.groups = Some(groups);
        self
    }

    pub fn attach_autonomy(&self, coordinator: IssueAutonomyCoordinator) {
        if let Ok(mut slot) = self.autonomy.lock() {
            *slot = Some(coordinator);
        }
    }

    pub fn notify_autonomy(&self, task: &ProjectTask, actor: &str, trigger_direct: bool) {
        let coord = self.autonomy.lock().ok().and_then(|slot| slot.clone());
        if let Some(coord) = coord {
            coord.on_task_mutated(task, actor, trigger_direct);
        }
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

#[cfg(test)]
mod unified_task_tests {
    use super::*;

    fn test_engine() -> (tempfile::TempDir, ProjectEngine) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let store = ProjectStore::in_memory().expect("in-memory project store");
        let engine = ProjectEngine::open_with_store(
            tmp.path().join("data"),
            tmp.path().to_path_buf(),
            store,
        )
        .expect("open unified project engine");
        (tmp, engine)
    }

    #[test]
    fn legacy_work_issues_and_old_tasks_are_cleaned_preserving_projects() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let db_path = tmp.path().join("astmora.db");
        {
            let shared =
                astmora_core::domain::open_shared_sqlite(&db_path).expect("open raw sqlite");
            let conn = shared.lock().expect("lock");
            conn.execute_batch(
                "CREATE TABLE projects (
                     id TEXT PRIMARY KEY,
                     workspace_id TEXT NOT NULL DEFAULT 'ws_personal',
                     name TEXT NOT NULL,
                     description TEXT NOT NULL DEFAULT '',
                     group_id TEXT NOT NULL DEFAULT '',
                     status TEXT NOT NULL DEFAULT 'active',
                     is_todo INTEGER NOT NULL DEFAULT 0,
                     is_template INTEGER NOT NULL DEFAULT 0,
                     template_category TEXT NOT NULL DEFAULT '',
                     starred INTEGER NOT NULL DEFAULT 0,
                     workspace_dir TEXT NOT NULL DEFAULT '',
                     git_url TEXT NOT NULL DEFAULT '',
                     owner_agent_id TEXT NOT NULL DEFAULT '',
                     reviewer_agent_id TEXT NOT NULL DEFAULT '',
                     slug TEXT NOT NULL DEFAULT '',
                     chat_group_id TEXT NOT NULL DEFAULT '',
                     cover TEXT NOT NULL DEFAULT '',
                     meta_json TEXT NOT NULL DEFAULT '{}',
                     background TEXT NOT NULL DEFAULT '',
                     created_at TEXT NOT NULL,
                     updated_at TEXT NOT NULL
                 );
                 CREATE TABLE project_lists (
                     id TEXT PRIMARY KEY,
                     project_id TEXT NOT NULL,
                     name TEXT NOT NULL,
                     color TEXT NOT NULL DEFAULT '',
                     sort_order INTEGER NOT NULL DEFAULT 0,
                     collapsed INTEGER NOT NULL DEFAULT 0,
                     status TEXT NOT NULL DEFAULT 'active',
                     created_at TEXT NOT NULL,
                     updated_at TEXT NOT NULL
                 );
                 CREATE TABLE project_tasks (
                     id TEXT PRIMARY KEY,
                     project_id TEXT NOT NULL,
                     list_id TEXT NOT NULL,
                     title TEXT NOT NULL
                 );
                 CREATE TABLE work_issues (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     title TEXT NOT NULL
                 );
                 CREATE TABLE work_issue_events (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     issue_id INTEGER NOT NULL
                 );
                 INSERT INTO projects (id, name, workspace_dir, slug, created_at, updated_at)
                 VALUES ('proj_keep', 'Kept Project', 'projects/kept', 'kept', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
                 INSERT INTO project_lists (id, project_id, name, created_at, updated_at)
                 VALUES ('old_list', 'proj_keep', '旧列', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
                 INSERT INTO project_tasks (id, project_id, list_id, title)
                 VALUES ('old_task', 'proj_keep', 'old_list', '旧任务');
                 INSERT INTO work_issues (title) VALUES ('旧工单');",
            )
            .expect("seed legacy tables");
        }

        let shared = astmora_core::domain::open_shared_sqlite(&db_path).expect("reopen");
        let store = ProjectStore::from_shared(shared.clone(), None).expect("init unified store");

        let conn = shared.lock().expect("lock");
        let work_issues_exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='work_issues')",
                [],
                |r| r.get(0),
            )
            .expect("check work_issues");
        assert!(
            !work_issues_exists,
            "legacy work_issues table must be dropped"
        );
        let events_exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='work_issue_events')",
                [],
                |r| r.get(0),
            )
            .expect("check work_issue_events");
        assert!(
            !events_exists,
            "legacy work_issue_events table must be dropped"
        );
        drop(conn);

        let snap = store
            .get_snapshot("proj_keep", false)
            .expect("kept project");
        assert_eq!(snap.project.name, "Kept Project");
        assert_eq!(snap.lists.len(), 5, "default workflow lists rebuilt");
        assert_eq!(snap.lists[0].workflow_stage, "backlog");
        assert_eq!(snap.lists[4].workflow_stage, "done");
        assert!(snap.tasks.is_empty(), "legacy project_tasks cleaned");
    }

    #[test]
    fn drag_list_and_workflow_status_stay_atomic_and_consistent() {
        let (_tmp, engine) = test_engine();
        let proj = engine
            .store
            .create_project(CreateProjectInput {
                name: "Unified Board".into(),
                workspace_id: String::new(),
                description: String::new(),
                group_id: String::new(),
                workspace_dir: "projects/unified".into(),
                git_url: String::new(),
                owner_agent_id: "proj-unified".into(),
                skip_template_tasks: true,
                cover: String::new(),
                from_template_id: String::new(),
                is_template: false,
                template_category: String::new(),
                meta: None,
            })
            .expect("create project");
        let snap = engine.store.get_snapshot(&proj.id, false).expect("snap");
        let open_list = snap
            .lists
            .iter()
            .find(|l| l.workflow_stage == "open")
            .expect("open list")
            .id
            .clone();
        let handling_list = snap
            .lists
            .iter()
            .find(|l| l.workflow_stage == "handling")
            .expect("handling list")
            .id
            .clone();
        let done_list = snap
            .lists
            .iter()
            .find(|l| l.workflow_stage == "done")
            .expect("done list")
            .id
            .clone();

        let task = engine
            .store
            .create_task(
                &proj.id,
                CreateTaskInput {
                    list_id: open_list.clone(),
                    title: "拖拽联动测试".into(),
                    kind: "problem".into(),
                    handler: "proj-unified".into(),
                    ..Default::default()
                },
            )
            .expect("create task");
        assert!(task.seq >= 1);
        assert_eq!(task.workflow_status, "open");
        assert!(!task.completed);

        // Drag to done list via reorder_tasks
        let changed = engine
            .store
            .reorder_tasks(&proj.id, &done_list, &[task.id.clone()], "user", false)
            .expect("reorder into done");
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].workflow_status, "done");
        assert!(changed[0].completed);

        // Update workflow_status with board_reopen moves back to handling list
        let reopened = engine
            .store
            .update_task(
                &format!("#{}", task.seq),
                UpdateTaskInput {
                    workflow_status: Some("handling".into()),
                    board_reopen: true,
                    actor: Some("proj-unified".into()),
                    ..Default::default()
                },
            )
            .expect("reopen via workflow_status");
        assert_eq!(reopened.list_id, handling_list);
        assert_eq!(reopened.workflow_status, "handling");
        assert!(!reopened.completed);

        let detail = engine
            .store
            .get_task_detail(&format!("#{}", task.seq))
            .expect("detail by seq");
        assert!(detail.events.len() >= 3);
    }

    #[test]
    fn relate_actions_guard_terminal_states_and_support_unassigned_tasks() {
        let (_tmp, engine) = test_engine();
        let blocker = engine
            .store
            .create_task_global(CreateGlobalTaskInput {
                title: "阻塞前置任务".into(),
                kind: "problem".into(),
                ..Default::default()
            })
            .expect("blocker");
        assert!(blocker.project_id.is_empty());

        let item = engine
            .store
            .create_task_global(CreateGlobalTaskInput {
                title: "收件箱全局任务".into(),
                kind: "优化".into(),
                handler: "proj-a".into(),
                ..Default::default()
            })
            .expect("global task");
        assert_eq!(item.kind, "optimization");

        let blocked = engine
            .store
            .relate_task(
                &format!("#{}", item.seq),
                "block",
                Some(blocker.seq),
                Some("等待前置"),
                Some("agent-x"),
            )
            .expect("block")
            .expect("present");
        assert_eq!(blocked.workflow_status, "blocked");
        assert_eq!(blocked.blocked_by, Some(blocker.seq));

        let unblocked = engine
            .store
            .relate_task(&item.id, "unblock", None, Some("已解除"), Some("user"))
            .expect("unblock")
            .expect("present");
        assert_eq!(unblocked.workflow_status, "open");
        assert_eq!(unblocked.blocked_by, None);

        let closed = engine
            .store
            .relate_task(&item.id, "done", None, Some("完成"), Some("qa"))
            .expect("close")
            .expect("present");
        assert_eq!(closed.workflow_status, "done");
        assert!(closed.completed);

        // Dismissed/duplicate terminal status cannot be resurrected via update_task
        engine
            .store
            .update_task(
                &item.id,
                UpdateTaskInput {
                    workflow_status: Some("dismissed".into()),
                    ..Default::default()
                },
            )
            .expect("set dismissed");
        let err = engine
            .store
            .update_task(
                &item.id,
                UpdateTaskInput {
                    workflow_status: Some("handling".into()),
                    board_reopen: true,
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(err.contains("已收口或归档"));

        let reopened = engine
            .store
            .relate_task(&item.id, "reopen", None, Some("人工重开"), Some("user"))
            .expect("reopen")
            .expect("present");
        assert_eq!(reopened.workflow_status, "open");
        assert!(!reopened.completed);

        engine
            .store
            .add_comment(&format!("#{}", item.seq), "user", "无归属评论测试")
            .expect("comment by seq");
        let detail = engine.store.get_task_detail(&item.id).expect("detail");
        assert_eq!(detail.comments.len(), 1);
    }
}
