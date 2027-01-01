//! Unified Astmora Task & Work-Order Center (`work_tasks`):
//! - Single source of truth for multi-step agent deliveries, bugfix tickets (replacing the retired
//!   `lgrp_feedback_triage` group), and back-brain evolution tasks (closing the L2/L3 loop with
//!   isolated Git Worktrees + one-click Diff review & merge).

pub mod hooks;
pub mod http;
pub mod store;
pub mod tools;

use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, RwLock},
};

use serde_json::{json, Value};

use astmora_core::{
    domain::{SharedSqlite, BRAIN_OPS_SESSION_ID, HUB_AGENT_ID, MAIN_SESSION_ID},
    runtime::{
        DevBranchStatus, Runtime, RuntimeHook, ToolProvider, WorktreeRecord, WorktreeStatus,
        EVOLVE_DEV_BRANCH,
    },
};

use crate::{
    autonomy::{pump::DirectiveDispatcher, AutonomyKernel},
    bus::AttentionBus,
    hub_control::CreateDirectiveInput,
};

pub use store::{
    AddRetrospectiveInput, CreateWorkTaskInput, CreateWorkTaskStepInput, LegacyMigrationReport,
    ListWorkTasksFilter, UpdateWorkTaskInput, UpdateWorkTaskStepInput, WorkTaskCounts,
    WorkTaskDetail, WorkTaskEventRecord, WorkTaskListItem, WorkTaskRecord,
    WorkTaskRetrospectiveRecord, WorkTaskStepRecord, WorkTaskStepSummary, WorkTaskStore,
    WorkTaskSummaryRef,
};

struct TaskCenterInner {
    store: WorkTaskStore,
    runtime: Runtime,
    bus: AttentionBus,
    directive_dispatcher: RwLock<Option<DirectiveDispatcher>>,
    autonomy: RwLock<Option<AutonomyKernel>>,
}

#[derive(Clone)]
pub struct TaskCenterService(Arc<TaskCenterInner>);

impl TaskCenterService {
    pub fn open(
        db: SharedSqlite,
        runtime: Runtime,
        bus: AttentionBus,
    ) -> Result<Self, String> {
        let store = WorkTaskStore::open(db)?;
        let svc = Self(Arc::new(TaskCenterInner {
            store,
            runtime,
            bus,
            directive_dispatcher: RwLock::new(None),
            autonomy: RwLock::new(None),
        }));
        match svc.0.store.migrate_legacy_and_cleanup_feedback_group() {
            Ok(rep) => {
                if rep.migrated_feedback > 0
                    || rep.migrated_proposals > 0
                    || rep.feedback_group_cleaned
                {
                    tracing::info!(
                        migrated_feedback = rep.migrated_feedback,
                        migrated_proposals = rep.migrated_proposals,
                        feedback_group_cleaned = rep.feedback_group_cleaned,
                        "task center completed legacy migration & feedback group cleanup"
                    );
                }
            }
            Err(err) => {
                tracing::warn!(%err, "task center legacy migration encountered error");
            }
        }
        let ready_wt = svc.ready_worktree_ids();
        match svc.0.store.recover_stale_running_tasks(15, &ready_wt) {
            Ok(count) if count > 0 => {
                tracing::info!(
                    recovered = count,
                    "task center recovered stale running tasks/steps on startup"
                );
            }
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(%err, "task center stale running task recovery failed");
            }
        }
        Ok(svc)
    }

    pub fn store(&self) -> &WorkTaskStore {
        &self.0.store
    }

    pub fn runtime(&self) -> &Runtime {
        &self.0.runtime
    }

    pub fn attach_directive_dispatcher(&self, dispatcher: DirectiveDispatcher) {
        if let Ok(mut guard) = self.0.directive_dispatcher.write() {
            *guard = Some(dispatcher);
        }
    }

    pub fn attach_autonomy(&self, autonomy: AutonomyKernel) {
        if let Ok(mut guard) = self.0.autonomy.write() {
            *guard = Some(autonomy);
        }
    }

    pub fn is_maintainer_mode(&self) -> bool {
        if let Some(autonomy) = self.0.autonomy.read().ok().and_then(|g| g.clone()) {
            return autonomy.evolution_mode().is_maintainer();
        }
        crate::autonomy::EvolutionMode::resolve_from_env().is_maintainer()
    }

    /// Resolve the repository root used for the `astmora/evolve-dev` development branch.
    pub fn resolve_dev_branch_repo_dir(&self, explicit: Option<&str>) -> Option<PathBuf> {
        if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
            let p = PathBuf::from(raw);
            if p.exists() {
                return Some(p);
            }
        }
        if let Ok(agent) = self.0.runtime.agents().get("proj-astmora") {
            if let Some(ws) = agent
                .workspace
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let p = PathBuf::from(ws);
                if p.join(".git").exists() {
                    return Some(p);
                }
            }
        }
        if let Some(wt) = self
            .0
            .runtime
            .worktrees()
            .list()
            .into_iter()
            .find(|w| w.repo_root.join(".git").exists())
        {
            return Some(wt.repo_root);
        }
        let ws_root = self.0.runtime.workspace_root();
        let nested = ws_root.join("workspace/projects/astmora");
        if nested.join(".git").exists() {
            return Some(nested);
        }
        if ws_root.join(".git").exists() {
            return Some(ws_root.to_path_buf());
        }
        None
    }

    pub fn router(&self) -> axum::Router {
        http::router(self.clone())
    }

    pub fn tool_provider(&self) -> Arc<dyn ToolProvider> {
        Arc::new(tools::TaskToolProvider::new(self.clone()))
    }

    pub fn runtime_hook(&self) -> Arc<dyn RuntimeHook> {
        Arc::new(hooks::TaskRuntimeHook::new(self.clone()))
    }

    pub fn ready_worktree_ids(&self) -> HashSet<String> {
        self.0
            .runtime
            .worktrees()
            .list()
            .into_iter()
            .filter(|w| w.status == WorktreeStatus::ReadyForReview)
            .map(|w| w.id)
            .collect()
    }

    pub fn worktrees_for_task(&self, detail: &WorkTaskDetail) -> Vec<WorktreeRecord> {
        let wt_ids: HashSet<&str> = detail
            .steps
            .iter()
            .filter_map(|s| s.bound_worktree_id.as_deref())
            .collect();
        let sess_ids: HashSet<&str> = detail
            .steps
            .iter()
            .filter_map(|s| s.bound_session_id.as_deref())
            .collect();
        if wt_ids.is_empty() && sess_ids.is_empty() {
            return Vec::new();
        }
        self.0
            .runtime
            .worktrees()
            .list()
            .into_iter()
            .filter(|w| wt_ids.contains(w.id.as_str()) || sess_ids.contains(w.session_id.as_str()))
            .collect()
    }

    fn sync_legacy_proposal_from_task(&self, task_id: &str, event: &str) {
        let Some(autonomy) = self.0.autonomy.read().ok().and_then(|g| g.clone()) else {
            return;
        };
        let Ok(Some(task)) = self.0.store.get_task(task_id) else {
            return;
        };
        let Some(prop_id) = task
            .legacy_ref
            .as_deref()
            .and_then(|r| r.strip_prefix("prop:"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let note = if !task.summary.trim().is_empty() {
            task.summary.clone()
        } else {
            format!("synced from work_task {} ({})", task.id, event)
        };
        if let Err(err) = autonomy.proposals().sync_from_work_task(
            prop_id,
            &task.id,
            &task.status,
            &task.approval_state,
            &note,
        ) {
            tracing::warn!(task_id = %task.id, proposal_id = %prop_id, %err, "failed to reverse-sync work_task state to evolution_proposals");
        }
    }

    pub fn emit_updated(&self, event: &str, task_id: Option<&str>) {
        if let Some(tid) = task_id {
            self.sync_legacy_proposal_from_task(tid, event);
        }
        let counts = self.0.store.counts().unwrap_or_default();
        self.0.bus.emit_work_tasks_updated(json!({
            "event": event,
            "task_id": task_id,
            "counts": counts,
        }));
    }

    pub fn create_task(&self, input: CreateWorkTaskInput) -> Result<WorkTaskDetail, String> {
        let detail = self.0.store.create_task(input)?;
        self.emit_updated("created", Some(&detail.task.id));
        Ok(detail)
    }

    /// Dispatches a step according to its declared `executor_kind`:
    /// - `current_window`: binds the caller/origin session and transitions to `running`.
    /// - `ephemeral_window`: spawns a managed background Fork (optionally in an isolated Git
    ///   Worktree) via `Runtime::spawn_managed_fork` and binds `session_id` + `worktree_id`.
    /// - `delegate_agent`: dispatches a directive directly to the target specialist's `brain-ops`
    ///   and binds `directive_id` + `session_id`.
    pub async fn dispatch_step(
        &self,
        task_id: &str,
        step_id: &str,
        caller_session_id: Option<&str>,
        actor_kind: &str,
        actor_id: &str,
        actor_label: &str,
    ) -> Result<Value, String> {
        let detail = self
            .0
            .store
            .get_task_detail(task_id)?
            .ok_or_else(|| format!("task not found: {task_id}"))?;
        if detail.task.approval_state == "pending" {
            return Err("任务正在等待主人批准开工，请先批准后再派发执行".to_owned());
        }
        let step = detail
            .steps
            .iter()
            .find(|s| s.id == step_id)
            .cloned()
            .ok_or_else(|| format!("step `{step_id}` not found in task `{task_id}`"))?;

        // Check unfinished dependencies (warning-free strict gate unless manually overridden).
        for dep_id in &step.depends_on {
            if let Some(dep) = detail.steps.iter().find(|s| &s.id == dep_id) {
                if !matches!(dep.status.as_str(), "done" | "skipped") {
                    return Err(format!(
                        "前置步骤 #{}「{}」尚未完成（当前状态：{}）",
                        dep.seq, dep.title, dep.status
                    ));
                }
            }
        }

        let target_agent = if step.target_agent_id.trim().is_empty() {
            detail.task.owner_agent_id.clone()
        } else {
            step.target_agent_id.clone()
        };
        let step_goal = format!(
            "[任务卡 {} · 步骤 #{}] {}\n\n## 总任务目标\n{}\n\n## 当前步骤要求\n{}\n\n{}",
            detail.task.code,
            step.seq,
            step.title,
            detail.task.goal,
            if step.detail.trim().is_empty() {
                step.title.as_str()
            } else {
                step.detail.as_str()
            },
            if step.use_worktree {
                "【隔离分支要求】请在托管 worktree 隔离分支内修改代码并运行聚焦单测，严禁未经确认 `git push` 或重启生产服务；完成后简要汇报改文件清单与实测命令结果，进入待验收。"
            } else {
                "完成后请简要汇报实测产物与验证结果；若遇到可复用的坑或优化建议，可用 `work_task(action=\"add_retrospective\")` 记录复盘。"
            }
        );

        let ready_wt = self.ready_worktree_ids();

        match step.executor_kind.as_str() {
            "ephemeral_window" => {
                let parent_sid = caller_session_id
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        (!detail.task.origin_session_id.trim().is_empty())
                            .then_some(detail.task.origin_session_id.as_str())
                    })
                    .unwrap_or(MAIN_SESSION_ID);
                let role = match step.executor_role.as_str() {
                    "research" | "action" | "forge" | "general" => step.executor_role.as_str(),
                    _ if step.use_worktree => "forge",
                    _ => "action",
                };
                let mut spawn_args = json!({
                    "goal": step_goal,
                    "role": role,
                    "background": true,
                    "worktree": step.use_worktree,
                    "inherit_context": true,
                });
                if step.use_worktree
                    && self.is_maintainer_mode()
                    && matches!(detail.task.kind.as_str(), "evolution" | "bugfix")
                {
                    spawn_args["base_ref"] = Value::String(EVOLVE_DEV_BRANCH.to_owned());
                }
                let spawned = self
                    .0
                    .runtime
                    .spawn_managed_fork(&target_agent, parent_sid, &spawn_args)
                    .await?;
                let bound_sid = spawned
                    .get("session_id")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let bound_wt = spawned
                    .get("worktree_id")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let note = format!(
                    "已派发至临时任务窗口 `{}`{}",
                    bound_sid.as_deref().unwrap_or("fork"),
                    bound_wt
                        .as_deref()
                        .map(|w| format!("（隔离 worktree `{w}`）"))
                        .unwrap_or_default()
                );
                let (updated_step, updated_task) = self.0.store.update_step(
                    &step.id,
                    UpdateWorkTaskStepInput {
                        status: Some("running".to_owned()),
                        bound_session_id: bound_sid.clone(),
                        bound_worktree_id: bound_wt.clone(),
                        error_message: Some(String::new()),
                        ..Default::default()
                    },
                    &ready_wt,
                    actor_kind,
                    actor_id,
                    actor_label,
                    Some(&note),
                )?;
                self.emit_updated("step_dispatched", Some(&updated_task.id));
                Ok(json!({
                    "ok": true,
                    "executor_kind": "ephemeral_window",
                    "step": updated_step,
                    "task": updated_task,
                    "fork": spawned,
                }))
            }
            "delegate_agent" => {
                let dispatcher = self
                    .0
                    .directive_dispatcher
                    .read()
                    .ok()
                    .and_then(|g| g.clone())
                    .ok_or_else(|| "directive dispatcher not attached".to_owned())?;
                let priority = match detail.task.priority.as_str() {
                    "p0" => 95,
                    "p1" => 80,
                    "p3" => 40,
                    _ => 65,
                };
                let dispatch_res = dispatcher(CreateDirectiveInput {
                    agent_id: Some(target_agent.clone()),
                    target_brain: BRAIN_OPS_SESSION_ID.to_owned(),
                    title: format!("[{} · 步骤#{}] {}", detail.task.code, step.seq, step.title),
                    goal: step_goal,
                    context: Some(json!({
                        "work_task_id": detail.task.id,
                        "work_task_code": detail.task.code,
                        "work_step_id": step.id,
                        "use_worktree": step.use_worktree,
                    })),
                    priority: Some(priority),
                    source: Some("work_task_step".to_owned()),
                })?;
                let bound_dir_id = dispatch_res.as_ref().map(|d| d.id.clone());
                let note = format!(
                    "已委派给智能体 `{target_agent}` 后脑执行{}",
                    bound_dir_id
                        .as_deref()
                        .map(|d| format!("（指令 `{d}`）"))
                        .unwrap_or_default()
                );
                let (updated_step, updated_task) = self.0.store.update_step(
                    &step.id,
                    UpdateWorkTaskStepInput {
                        status: Some("running".to_owned()),
                        bound_session_id: Some(BRAIN_OPS_SESSION_ID.to_owned()),
                        bound_directive_id: bound_dir_id.clone(),
                        error_message: Some(String::new()),
                        ..Default::default()
                    },
                    &ready_wt,
                    actor_kind,
                    actor_id,
                    actor_label,
                    Some(&note),
                )?;
                self.emit_updated("step_dispatched", Some(&updated_task.id));
                Ok(json!({
                    "ok": true,
                    "executor_kind": "delegate_agent",
                    "step": updated_step,
                    "task": updated_task,
                    "directive": dispatch_res,
                }))
            }
            _ => {
                let sid = caller_session_id
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        (!detail.task.origin_session_id.trim().is_empty())
                            .then_some(detail.task.origin_session_id.as_str())
                    })
                    .unwrap_or(MAIN_SESSION_ID)
                    .to_owned();
                let note = format!("在当前窗口 `{sid}` 开始执行步骤 #{}", step.seq);
                let (updated_step, updated_task) = self.0.store.update_step(
                    &step.id,
                    UpdateWorkTaskStepInput {
                        status: Some("running".to_owned()),
                        bound_session_id: Some(sid),
                        error_message: Some(String::new()),
                        ..Default::default()
                    },
                    &ready_wt,
                    actor_kind,
                    actor_id,
                    actor_label,
                    Some(&note),
                )?;
                self.emit_updated("step_dispatched", Some(&updated_task.id));
                Ok(json!({
                    "ok": true,
                    "executor_kind": "current_window",
                    "step": updated_step,
                    "task": updated_task,
                }))
            }
        }
    }

    /// Dispatches the first pending step whose dependencies are all satisfied (used on task
    /// approval or low-risk automatic evolution execution).
    pub async fn dispatch_next_runnable_step(
        &self,
        task_id: &str,
        actor_kind: &str,
        actor_id: &str,
        actor_label: &str,
    ) -> Result<Option<Value>, String> {
        let Some(detail) = self.0.store.get_task_detail(task_id)? else {
            return Ok(None);
        };
        if detail.task.approval_state == "pending"
            || matches!(detail.task.status.as_str(), "done" | "cancelled")
        {
            return Ok(None);
        }
        let runnable = detail.steps.iter().find(|s| {
            s.status == "pending"
                && s.depends_on.iter().all(|dep_id| {
                    detail
                        .steps
                        .iter()
                        .find(|d| &d.id == dep_id)
                        .is_none_or(|d| matches!(d.status.as_str(), "done" | "skipped"))
                })
        });
        let Some(step) = runnable else {
            return Ok(None);
        };
        let res = self
            .dispatch_step(&detail.task.id, &step.id, None, actor_kind, actor_id, actor_label)
            .await?;
        Ok(Some(res))
    }

    /// Merges a bound isolated Git Worktree, advances the linked step to `done`, recalculates the
    /// parent task status, and automatically retires `supersedes_gene_id` once closed.
    pub fn merge_task_worktree(
        &self,
        task_id: &str,
        worktree_id: &str,
        squash: bool,
    ) -> Result<Value, String> {
        let detail = self
            .0
            .store
            .get_task_detail(task_id)?
            .ok_or_else(|| format!("task not found: {task_id}"))?;
        let merge_res = self
            .0
            .runtime
            .worktrees()
            .merge_into_main(worktree_id, squash)?;
        let ready_wt = self.ready_worktree_ids();

        let matched_step = detail
            .steps
            .iter()
            .find(|s| s.bound_worktree_id.as_deref() == Some(worktree_id))
            .or_else(|| {
                detail
                    .steps
                    .iter()
                    .rev()
                    .find(|s| s.use_worktree && !matches!(s.status.as_str(), "done" | "skipped"))
            })
            .cloned();
        let updated_task = if let Some(step) = matched_step {
            let _ = self
                .0
                .store
                .complete_preceding_triage_steps(&detail.task.id, step.seq, None);
            let note = format!(
                "已一键合入隔离分支 `{}`（{} 个文件）",
                merge_res.branch,
                merge_res.changed_files.len()
            );
            let (_, t) = self.0.store.update_step(
                &step.id,
                UpdateWorkTaskStepInput {
                    status: Some("done".to_owned()),
                    bound_worktree_id: Some(worktree_id.to_owned()),
                    output_summary: Some(if step.output_summary.is_empty() {
                        merge_res.summary.clone()
                    } else {
                        format!("{}\n{}", step.output_summary, merge_res.summary)
                    }),
                    ..Default::default()
                },
                &ready_wt,
                "user",
                "owner",
                "主人",
                Some(&note),
            )?;
            t
        } else {
            let _ = self.0.store.append_event(
                &detail.task.id,
                None,
                "merged",
                "user",
                "owner",
                "主人",
                &format!("已合入隔离分支 `{}`", merge_res.branch),
                json!({ "worktree_id": worktree_id, "branch": merge_res.branch }),
            );
            self.0
                .store
                .get_task(&detail.task.id)?
                .unwrap_or(detail.task.clone())
        };

        // If task finished and supersedes a temporary L1 gene, retire it automatically (subtraction).
        let mut retired_gene_id: Option<String> = None;
        if updated_task.status == "done" {
            if let Some(ref gene_id) = updated_task.supersedes_gene_id {
                if let Some(autonomy) = self.0.autonomy.read().ok().and_then(|g| g.clone()) {
                    if autonomy
                        .fitness()
                        .rollback_gene(gene_id, autonomy.runtime(), autonomy.experiences())
                        .is_ok()
                    {
                        retired_gene_id = Some(gene_id.clone());
                        let _ = self.0.store.append_event(
                            &updated_task.id,
                            None,
                            "gene_retired",
                            "system",
                            "",
                            "自进化减法",
                            &format!("代码根治合入完成，已自动退役旧临时规则基因 `{gene_id}`"),
                            json!({ "gene_id": gene_id }),
                        );
                    }
                }
            }
        }

        self.emit_updated("worktree_merged", Some(&updated_task.id));
        Ok(json!({
            "ok": true,
            "merge": merge_res,
            "task": updated_task,
            "retired_gene_id": retired_gene_id,
        }))
    }

    /// Hub-approved (or manual) merge of a task's isolated worktree into the local development
    /// branch (`dev`), closing the local self-evolution loop WITHOUT touching `main` and WITHOUT
    /// running `git push`.
    pub fn merge_task_worktree_to_dev(
        &self,
        task_id: &str,
        worktree_id: &str,
        actor_kind: &str,
        actor_id: &str,
        actor_label: &str,
        review_note: Option<&str>,
    ) -> Result<Value, String> {
        if !self.is_maintainer_mode() {
            return Err(
                "仅官方研发机（maintainer 模式）允许合入本地开发分支 `dev`"
                    .to_owned(),
            );
        }
        let detail = self
            .0
            .store
            .get_task_detail(task_id)?
            .ok_or_else(|| format!("task not found: {task_id}"))?;
        let merge_res = self.0.runtime.worktrees().merge_into_dev_branch(
            worktree_id,
            EVOLVE_DEV_BRANCH,
            review_note,
        )?;
        let ready_wt = self.ready_worktree_ids();

        let matched_step = detail
            .steps
            .iter()
            .find(|s| s.bound_worktree_id.as_deref() == Some(worktree_id))
            .or_else(|| {
                detail
                    .steps
                    .iter()
                    .rev()
                    .find(|s| s.use_worktree && !matches!(s.status.as_str(), "done" | "skipped"))
            })
            .cloned();
        let review_suffix = review_note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|n| format!("（审查意见：{n}）"))
            .unwrap_or_default();
        let note = format!(
            "已拍板合入本地开发分支 `{}`（{} 个文件；未改动 main，待主人统一拍板）{}",
            EVOLVE_DEV_BRANCH,
            merge_res.changed_files.len(),
            review_suffix
        );
        let updated_task = if let Some(step) = matched_step {
            let _ = self
                .0
                .store
                .complete_preceding_triage_steps(&detail.task.id, step.seq, None);
            let (_, t) = self.0.store.update_step(
                &step.id,
                UpdateWorkTaskStepInput {
                    status: Some("done".to_owned()),
                    bound_worktree_id: Some(worktree_id.to_owned()),
                    output_summary: Some(if step.output_summary.is_empty() {
                        merge_res.summary.clone()
                    } else {
                        format!("{}\n{}", step.output_summary, merge_res.summary)
                    }),
                    verification_summary: review_note
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned),
                    ..Default::default()
                },
                &ready_wt,
                actor_kind,
                actor_id,
                actor_label,
                Some(&note),
            )?;
            t
        } else {
            let _ = self.0.store.append_event(
                &detail.task.id,
                None,
                "merged_to_dev",
                actor_kind,
                actor_id,
                actor_label,
                &note,
                json!({ "worktree_id": worktree_id, "dev_branch": EVOLVE_DEV_BRANCH }),
            );
            self.0
                .store
                .get_task(&detail.task.id)?
                .unwrap_or(detail.task.clone())
        };

        let mut retired_gene_id: Option<String> = None;
        if updated_task.status == "done" {
            if let Some(ref gene_id) = updated_task.supersedes_gene_id {
                if let Some(autonomy) = self.0.autonomy.read().ok().and_then(|g| g.clone()) {
                    if autonomy
                        .fitness()
                        .rollback_gene(gene_id, autonomy.runtime(), autonomy.experiences())
                        .is_ok()
                    {
                        retired_gene_id = Some(gene_id.clone());
                        let _ = self.0.store.append_event(
                            &updated_task.id,
                            None,
                            "gene_retired",
                            "system",
                            "",
                            "自进化减法",
                            &format!(
                                "改动已合入 `{}` 完成本地闭环，自动退役旧临时规则基因 `{gene_id}`",
                                EVOLVE_DEV_BRANCH
                            ),
                            json!({ "gene_id": gene_id, "dev_branch": EVOLVE_DEV_BRANCH }),
                        );
                    }
                }
            }
        }

        self.emit_updated("worktree_merged_to_dev", Some(&updated_task.id));
        Ok(json!({
            "ok": true,
            "dev_branch": EVOLVE_DEV_BRANCH,
            "merge": merge_res,
            "task": updated_task,
            "retired_gene_id": retired_gene_id,
        }))
    }

    /// Automatically (in `Maintainer` mode) or manually dispatches a Guardian Review directive to
    /// `intelligence-hub/brain-ops` so the Hub inspects the isolated worktree diff and decides
    /// whether to call `work_task(action="merge_to_dev")` (closing the local loop on
    /// `astmora/evolve-dev`) or `work_task(action="discard_worktree")` to request rework.
    pub fn trigger_hub_dev_review(
        &self,
        task_id: &str,
        step_id: Option<&str>,
        worktree_id: &str,
    ) -> Result<Value, String> {
        if !self.is_maintainer_mode() {
            return Err("仅官方研发机（maintainer 模式）支持智能中枢审查拍板合入开发分支".to_owned());
        }
        let dispatcher = self
            .0
            .directive_dispatcher
            .read()
            .ok()
            .and_then(|g| g.clone())
            .ok_or_else(|| "directive dispatcher not attached".to_owned())?;
        let detail = self
            .0
            .store
            .get_task_detail(task_id)?
            .ok_or_else(|| format!("task not found: {task_id}"))?;
        let wt = self
            .0
            .runtime
            .worktrees()
            .get(worktree_id)
            .ok_or_else(|| format!("worktree not found: {worktree_id}"))?;
        let files = self
            .0
            .runtime
            .worktrees()
            .diff_worktree(worktree_id)
            .map(|(_, files)| files)
            .unwrap_or_default();
        let file_summary: Vec<String> = files
            .iter()
            .map(|f| format!("- `{}` (+{}/-{})", f.path, f.additions, f.deletions))
            .collect();
        let diff_excerpt = astmora_core::runtime::git::render_diff_files_excerpt(&files, 6_000);
        let goal = format!(
            "【智能中枢拍板审查 · 本地开发分支 `{}` 闭环】\n\
             任务卡：`{}` (`{}`) — {}\n\
             类型：`{}` | 风险：`{}` | 隔离分支：`{}` (`{}`)\n\
             总目标：{}\n\n\
             ### 改动文件清单（共 {} 个，+{}/-{}）\n{}\n\n\
             ### Diff 摘要\n```diff\n{}\n```\n\n\
             ### 审查与拍板规程（严格禁止修改/推送 `main`、禁止打包发布正式版）\n\
             1. 审查改动是否紧扣任务目标、未触碰无关 WIP、无密钥泄露、无安全红线松动、且已有验证依据；\n\
             2. **审查通过**：调用 `work_task(action=\"merge_to_dev\", task_id=\"{}\", worktree_id=\"{}\", summary=\"<简洁审查结论>\")` —— 将自动合入本地开发分支 `{}` 并同步推送 `origin/{}`（绝不碰 `main`，`main` 合并与发版由主人统一拍板）；\n\
             3. **审查不通过**：调用 `work_task(action=\"discard_worktree\", task_id=\"{}\", worktree_id=\"{}\", rework_note=\"<具体问题与修改要求>\")` 打回重修；\n\
             4. 完成后调用 `directive_report(status=\"done\", summary=...)` 收口。",
            EVOLVE_DEV_BRANCH,
            detail.task.code,
            detail.task.id,
            detail.task.title,
            detail.task.kind,
            detail.task.risk_level,
            wt.branch,
            wt.id,
            detail.task.goal,
            files.len(),
            wt.additions,
            wt.deletions,
            if file_summary.is_empty() {
                "（无文件改动）".to_owned()
            } else {
                file_summary.join("\n")
            },
            diff_excerpt,
            detail.task.id,
            wt.id,
            EVOLVE_DEV_BRANCH,
            EVOLVE_DEV_BRANCH,
            detail.task.id,
            wt.id,
        );
        let dir = dispatcher(CreateDirectiveInput {
            agent_id: Some(HUB_AGENT_ID.to_owned()),
            target_brain: BRAIN_OPS_SESSION_ID.to_owned(),
            title: format!(
                "中枢拍板审查 {} → {}",
                detail.task.code, EVOLVE_DEV_BRANCH
            ),
            goal,
            context: Some(json!({
                "work_task_id": detail.task.id,
                "work_step_id": step_id,
                "worktree_id": wt.id,
                "dev_branch": EVOLVE_DEV_BRANCH,
            })),
            priority: Some(72),
            source: Some("evolve_dev_review".to_owned()),
        })?;
        let _ = self.0.store.append_event(
            &detail.task.id,
            step_id,
            "hub_review_requested",
            "system",
            HUB_AGENT_ID,
            "智能中枢审查",
            &format!(
                "隔离分支 `{}` 已就绪，已派发智能中枢审阅并拍板是否合入 `{}`",
                wt.branch, EVOLVE_DEV_BRANCH
            ),
            json!({
                "worktree_id": wt.id,
                "directive_id": dir.as_ref().map(|d| &d.id),
                "dev_branch": EVOLVE_DEV_BRANCH,
            }),
        );
        self.emit_updated("hub_review_requested", Some(&detail.task.id));
        Ok(json!({
            "ok": true,
            "task_id": detail.task.id,
            "worktree_id": wt.id,
            "dev_branch": EVOLVE_DEV_BRANCH,
            "directive": dir,
        }))
    }

    pub(crate) fn maybe_trigger_hub_dev_review(
        &self,
        task: &WorkTaskRecord,
        step_id: &str,
        worktree_id: &str,
    ) {
        if !self.is_maintainer_mode() {
            return;
        }
        if !matches!(task.kind.as_str(), "evolution" | "bugfix") {
            return;
        }
        // Deduplicate automatic triggers when both `branch_merge` and `on_turn_complete` fire.
        if let Ok(Some(detail)) = self.0.store.get_task_detail(&task.id) {
            let already_requested = detail.events.iter().any(|ev| {
                ev.event_type == "hub_review_requested"
                    && ev.payload.get("worktree_id").and_then(Value::as_str) == Some(worktree_id)
            });
            if already_requested {
                return;
            }
        }
        if let Err(err) = self.trigger_hub_dev_review(&task.id, Some(step_id), worktree_id) {
            tracing::warn!(
                task_id = %task.id,
                worktree_id = %worktree_id,
                %err,
                "failed to dispatch automatic hub evolve-dev review"
            );
        }
    }

    pub fn dev_branch_status(&self, repo_dir: Option<&str>) -> Result<DevBranchStatus, String> {
        let Some(root) = self.resolve_dev_branch_repo_dir(repo_dir) else {
            return Err("未找到可用的本地 Git 仓库".to_owned());
        };
        self.0
            .runtime
            .worktrees()
            .dev_branch_status(&root, EVOLVE_DEV_BRANCH)
    }

    pub fn dev_branch_diff(&self, repo_dir: Option<&str>) -> Result<Value, String> {
        let Some(root) = self.resolve_dev_branch_repo_dir(repo_dir) else {
            return Err("未找到可用的本地 Git 仓库".to_owned());
        };
        let status = self
            .0
            .runtime
            .worktrees()
            .dev_branch_status(&root, EVOLVE_DEV_BRANCH)?;
        let files = self
            .0
            .runtime
            .worktrees()
            .dev_branch_diff(&root, EVOLVE_DEV_BRANCH)?;
        Ok(json!({
            "ok": true,
            "status": status,
            "files": files,
        }))
    }

    /// Human-only gate: promotes `astmora/evolve-dev` into `main` (never exposed as an LLM tool!).
    pub fn merge_dev_branch_to_main(
        &self,
        repo_dir: Option<&str>,
        squash: bool,
    ) -> Result<Value, String> {
        if !self.is_maintainer_mode() {
            return Err("仅官方研发机（maintainer 模式）允许执行开发分支合入 main".to_owned());
        }
        let Some(root) = self.resolve_dev_branch_repo_dir(repo_dir) else {
            return Err("未找到可用的本地 Git 仓库".to_owned());
        };
        let merge_res = self
            .0
            .runtime
            .worktrees()
            .merge_dev_branch_to_main(&root, EVOLVE_DEV_BRANCH, squash)?;
        self.emit_updated("dev_branch_merged_to_main", None);
        Ok(json!({
            "ok": true,
            "merge": merge_res,
        }))
    }

    /// Discards a bound worktree. Only an explicit `rework_note` reopens the step;
    /// a cleanup `note`/`summary` is audit text and must not change step or task status.
    pub fn discard_task_worktree(
        &self,
        task_id: &str,
        worktree_id: &str,
        force: bool,
        rework_note: Option<&str>,
        cleanup_note: Option<&str>,
    ) -> Result<Value, String> {
        let detail = self
            .0
            .store
            .get_task_detail(task_id)?
            .ok_or_else(|| format!("task not found: {task_id}"))?;
        let discard_res = self.0.runtime.worktrees().discard(worktree_id, force)?;
        let ready_wt = self.ready_worktree_ids();

        let matched_step = detail
            .steps
            .iter()
            .find(|s| s.bound_worktree_id.as_deref() == Some(worktree_id))
            .cloned();
        let rework = rework_note.map(str::trim).filter(|s| !s.is_empty());
        let cleanup = cleanup_note.map(str::trim).filter(|s| !s.is_empty());
        let updated_task = if let Some(fb) = rework {
            if let Some(step) = matched_step {
                let note = format!("已丢弃分支 `{worktree_id}` 并打回重修：{fb}");
                let (_, t) = self.0.store.update_step(
                    &step.id,
                    UpdateWorkTaskStepInput {
                        status: Some("pending".to_owned()),
                        error_message: Some(fb.to_owned()),
                        ..Default::default()
                    },
                    &ready_wt,
                    "user",
                    "owner",
                    "主人",
                    Some(&note),
                )?;
                t
            } else {
                detail.task
            }
        } else if let Some(cleanup) = cleanup {
            let _ = self.0.store.append_event(
                &detail.task.id,
                matched_step.as_ref().map(|s| s.id.as_str()),
                "worktree_discarded",
                "user",
                "owner",
                "主人",
                &format!("已丢弃隔离分支 `{worktree_id}`：{cleanup}"),
                json!({ "worktree_id": worktree_id, "intent": "cleanup" }),
            );
            detail.task
        } else if let Some(step) = matched_step {
            let note = format!("已丢弃隔离分支 `{worktree_id}`");
            let (_, t) = self.0.store.update_step(
                &step.id,
                UpdateWorkTaskStepInput {
                    status: Some("blocked".to_owned()),
                    error_message: None,
                    ..Default::default()
                },
                &ready_wt,
                "user",
                "owner",
                "主人",
                Some(&note),
            )?;
            t
        } else {
            detail.task
        };

        self.emit_updated("worktree_discarded", Some(&updated_task.id));
        Ok(json!({
            "ok": true,
            "discard": discard_res,
            "task": updated_task,
        }))
    }

    /// Records a directive completion/failure from HubControlService back onto any bound step.
    pub fn on_directive_settled(
        &self,
        directive_id: &str,
        succeeded: bool,
        summary: &str,
    ) {
        let Ok(Some(step)) = self.0.store.find_step_by_directive(directive_id) else {
            return;
        };
        let ready_wt = self.ready_worktree_ids();
        // Check if this directive spawned a ReadyForReview or still-Active worktree in its agent's
        // recent forks (or explicitly referenced a `fork-...` worktree id in its report summary).
        let mut discovered_wt = step.bound_worktree_id.clone();
        let mut active_fork_session: Option<String> = None;
        let all_wts = self.0.runtime.worktrees().list();
        if discovered_wt.is_none() {
            let target_agent = step.target_agent_id.clone();
            // 1) Prefer an explicit worktree/session id mentioned in summary (e.g. `fork-a1639fda`).
            let matched_from_summary = all_wts.iter().find(|w| {
                matches!(
                    w.status,
                    WorktreeStatus::ReadyForReview | WorktreeStatus::Active
                ) && (summary.contains(&w.id) || summary.contains(&w.session_id))
            });
            let matched = matched_from_summary.cloned().or_else(|| {
                all_wts
                    .iter()
                    .filter(|w| {
                        matches!(
                            w.status,
                            WorktreeStatus::ReadyForReview | WorktreeStatus::Active
                        ) && w.agent_id == target_agent
                            && step
                                .started_at
                                .as_deref()
                                .is_none_or(|st| w.created_at.to_rfc3339().as_str() >= st)
                    })
                    .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
                    .cloned()
            });
            if let Some(wt) = matched {
                if wt.status == WorktreeStatus::Active {
                    active_fork_session = Some(wt.session_id.clone());
                }
                discovered_wt = Some(wt.id);
            }
        } else if let Some(ref wid) = discovered_wt {
            if let Some(wt) = all_wts.iter().find(|w| &w.id == wid) {
                if wt.status == WorktreeStatus::Active {
                    active_fork_session = Some(wt.session_id.clone());
                }
            }
        }
        let next_status = if !succeeded {
            "failed"
        } else if discovered_wt
            .as_deref()
            .is_some_and(|wid| ready_wt.contains(wid))
        {
            "review"
        } else if active_fork_session.is_some() {
            // Background fork worktree is still running; keep step running and bind its session/worktree
            // so `TaskRuntimeHook::on_turn_complete` automatically hands it to Hub review -> `dev`.
            "running"
        } else {
            "done"
        };
        let discovered_wt_for_review = discovered_wt.clone();
        let updated = self.0.store.update_step(
            &step.id,
            UpdateWorkTaskStepInput {
                status: Some(next_status.to_owned()),
                bound_session_id: active_fork_session.clone(),
                bound_worktree_id: discovered_wt,
                output_summary: succeeded.then(|| summary.trim().to_owned()),
                error_message: (!succeeded).then(|| summary.trim().to_owned()),
                ..Default::default()
            },
            &ready_wt,
            "system",
            &step.target_agent_id,
            &step.target_agent_id,
            Some(&if next_status == "running" {
                format!(
                    "检测到专家已拉起隔离分支 `{}` 后台施工，等待分支完成后自动进入中枢审查：{}",
                    active_fork_session.as_deref().unwrap_or_default(),
                    summary.trim().chars().take(160).collect::<String>()
                )
            } else {
                format!(
                    "委派执行{}：{}",
                    if succeeded { "完成" } else { "失败" },
                    summary.trim().chars().take(180).collect::<String>()
                )
            }),
        );
        if next_status == "review" {
            if let (Ok((_, task)), Some(wt_id)) = (updated, discovered_wt_for_review) {
                self.maybe_trigger_hub_dev_review(&task, &step.id, &wt_id);
            }
        }
        if !succeeded {
            let _ = self.0.store.add_retrospective(
                &step.task_id,
                AddRetrospectiveInput {
                    step_id: Some(step.id.clone()),
                    kind: Some("error".to_owned()),
                    severity: Some("medium".to_owned()),
                    title: format!("步骤 #{} 执行失败：{}", step.seq, step.title),
                    detail: Some(summary.trim().to_owned()),
                    evidence: Some(json!({ "directive_id": directive_id })),
                    auto_captured: true,
                },
                "system",
                "",
                "系统自动捕获",
            );
        }
        self.emit_updated("directive_settled", Some(&step.task_id));
    }

    /// Creates a task card from a back-brain evolution proposal. Low-risk tasks with
    /// `auto_execute_low_risk = true` automatically dispatch into an isolated worktree so the
    /// owner only reviews & merges the tested diff.
    pub async fn create_from_evolution_proposal(
        &self,
        title: &str,
        summary: &str,
        evidence_markdown: &str,
        action_plan: &str,
        category: &str,
        target_agent_id: &str,
        work_dir: &str,
        expected_benefit: &str,
        risk_level: &str,
        supersedes_gene_id: Option<&str>,
        legacy_proposal_id: Option<&str>,
        auto_execute_low_risk: bool,
    ) -> Result<WorkTaskDetail, String> {
        let norm_risk = store::normalize_risk(Some(risk_level));
        let is_low = norm_risk == "low";
        let approval_state = if is_low && auto_execute_low_risk {
            "approved"
        } else {
            "pending"
        };
        let is_code_like = matches!(
            category,
            "code_refactor" | "architecture" | "workflow_automation" | "improvement" | "new_plugin"
        );
        let goal = if action_plan.trim().is_empty() {
            summary.trim().to_owned()
        } else {
            format!("{}\n\n## 建议行动方案\n{}", summary.trim(), action_plan.trim())
        };
        let detail = self.create_task(CreateWorkTaskInput {
            title: title.to_owned(),
            goal: Some(goal),
            acceptance_criteria: Some(expected_benefit.trim().to_owned()),
            kind: Some("evolution".to_owned()),
            source: Some("backbrain_evolution".to_owned()),
            priority: Some(if is_low { "p2".to_owned() } else { "p1".to_owned() }),
            risk_level: Some(norm_risk),
            approval_state: Some(approval_state.to_owned()),
            owner_agent_id: Some(target_agent_id.to_owned()),
            origin_agent_id: Some(HUB_AGENT_ID.to_owned()),
            origin_session_id: Some(BRAIN_OPS_SESSION_ID.to_owned()),
            work_dir: Some(work_dir.to_owned()),
            supersedes_gene_id: supersedes_gene_id.map(ToOwned::to_owned),
            legacy_ref: legacy_proposal_id.map(|id| format!("prop:{id}")),
            metadata: Some(json!({
                "proposal_category": category,
                "expected_benefit": expected_benefit,
                "evidence_markdown": evidence_markdown,
            })),
            steps: vec![CreateWorkTaskStepInput {
                title: if is_code_like {
                    "在隔离分支实现优化并跑聚焦单测".to_owned()
                } else {
                    "落实能力/规则优化并验证".to_owned()
                },
                detail: Some(action_plan.trim().to_owned()),
                executor_kind: Some("delegate_agent".to_owned()),
                target_agent_id: Some(target_agent_id.to_owned()),
                executor_role: Some(if is_code_like { "forge" } else { "action" }.to_owned()),
                use_worktree: Some(is_code_like),
                ..Default::default()
            }],
            actor_kind: Some("agent".to_owned()),
            actor_id: Some(HUB_AGENT_ID.to_owned()),
            actor_label: Some("后脑自进化".to_owned()),
            ..Default::default()
        })?;

        if !evidence_markdown.trim().is_empty() {
            let _ = self.0.store.add_retrospective(
                &detail.task.id,
                AddRetrospectiveInput {
                    step_id: detail.steps.first().map(|s| s.id.clone()),
                    kind: Some("optimization".to_owned()),
                    severity: Some(detail.task.risk_level.clone()),
                    title: "后脑巡检事实依据".to_owned(),
                    detail: Some(evidence_markdown.trim().to_owned()),
                    evidence: Some(json!({ "category": category })),
                    auto_captured: true,
                },
                "agent",
                HUB_AGENT_ID,
                "后脑自进化",
            );
        }

        if is_low && auto_execute_low_risk {
            let svc = self.clone();
            let tid = detail.task.id.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    if let Err(err) = svc
                        .dispatch_next_runnable_step(&tid, "system", HUB_AGENT_ID, "低风险自动闭环")
                        .await
                    {
                        tracing::warn!(task_id = %tid, %err, "auto-dispatch low-risk evolution task failed");
                    }
                });
            }
        }

        self.0
            .store
            .get_task_detail(&detail.task.id)?
            .ok_or_else(|| "evolution task missing".to_owned())
    }
}
