//! RuntimeHook bridging Astmora's live execution plane (`session_open`, `branch_merge`,
//! `directive_report`, `WorktreeManager`, and turn completion) directly to `WorkTaskStore`
//! so step statuses, execution trails, worktree reviews, and failure retrospectives stay accurate
//! without relying on the LLM to manually remember status updates.

use async_trait::async_trait;
use serde_json::{json, Value};

use astmora_core::{
    domain::{AgentConfig, SessionKind},
    runtime::{ForkRunStatus, RuntimeHook, ToolContext, ToolExecutionOutput, TurnOutcome, WorktreeStatus},
};

use super::{
    store::{AddRetrospectiveInput, UpdateWorkTaskStepInput},
    TaskCenterService,
};

pub struct TaskRuntimeHook {
    service: TaskCenterService,
}

impl TaskRuntimeHook {
    pub fn new(service: TaskCenterService) -> Self {
        Self { service }
    }
}

#[async_trait]
impl RuntimeHook for TaskRuntimeHook {
    fn id(&self) -> &str {
        "astmora-work-task-hook"
    }

    fn extra_system_prompt_for_session(
        &self,
        agent: &AgentConfig,
        kind: SessionKind,
        session_id: &str,
    ) -> Option<String> {
        if matches!(kind, SessionKind::Compact | SessionKind::Review) {
            return None;
        }
        if let Ok(Some(step)) = self
            .service
            .store()
            .find_step_by_agent_and_session(&agent.id, session_id)
        {
            if let Ok(Some(task)) = self.service.store().get_task(&step.task_id) {
                if !matches!(task.status.as_str(), "done" | "cancelled") {
                    return Some(format!(
                        "## Active Task Step Binding (当前窗口已绑定任务卡)\n\
                         - 任务卡：`{}` (`{}`) — {}\n\
                         - 当前步骤：#{} `{}` (`{}` · 载体：`{}`)\n\
                         - 完成后状态将由内核自动同步；若产生隔离 worktree 修改会自动进入待验收；执行中发现可复用问题或优化建议请调 `work_task(action=\"add_retrospective\", task_id=\"{}\", step_id=\"{}\", ...)` 记录。",
                        task.code,
                        task.id,
                        task.title,
                        step.seq,
                        step.title,
                        step.id,
                        step.executor_kind,
                        task.id,
                        step.id
                    ));
                }
            }
        }
        if kind == SessionKind::Main {
            return Some(
                "## Unified Task Center Discipline (统一任务卡闭环)\n\
                 - 单轮简单问答/查数**不要**建卡；当主人下达明确的多步交付目标（如做功能/修系统/多窗口拆解/委派其他专家）时，优先调用 `work_task(action=\"create\", title=..., goal=..., steps=[...])` 创建结构化任务卡（每步声明 `executor_kind`: `current_window` / `ephemeral_window` / `delegate_agent`），再用 `work_task(action=\"dispatch_step\", ...)` 派发推进，让主人实时看见步骤进度、流转链路与代码 Diff 验收。"
                    .to_owned(),
            );
        }
        None
    }

    async fn after_tool_call(
        &self,
        ctx: &ToolContext,
        name: &str,
        _arguments: &Value,
        output: ToolExecutionOutput,
    ) -> ToolExecutionOutput {
        if name == "branch_merge" && output.ok {
            if let Ok(Some(step)) = self
                .service
                .store()
                .find_step_by_agent_and_session(&ctx.agent.id, &ctx.session_id)
            {
                let parsed = serde_json::from_str::<Value>(&output.content).ok();
                let summary = parsed
                    .as_ref()
                    .and_then(|v| v.get("summary").and_then(Value::as_str))
                    .unwrap_or("分支执行已完成")
                    .trim()
                    .to_owned();
                let wt = self.service.runtime().worktrees().get(&ctx.session_id);
                let ready_wt = self.service.ready_worktree_ids();
                let wt_id = wt.as_ref().map(|w| w.id.clone()).or(step.bound_worktree_id.clone());
                let next_status = if wt
                    .as_ref()
                    .is_some_and(|w| w.status == WorktreeStatus::ReadyForReview)
                    || wt_id.as_deref().is_some_and(|id| ready_wt.contains(id))
                {
                    "review"
                } else {
                    "done"
                };
                let wt_id_for_review = wt_id.clone();
                if let Ok((_, task)) = self.service.store().update_step(
                    &step.id,
                    UpdateWorkTaskStepInput {
                        status: Some(next_status.to_owned()),
                        bound_worktree_id: wt_id,
                        output_summary: Some(summary),
                        ..Default::default()
                    },
                    &ready_wt,
                    "agent",
                    &ctx.agent.id,
                    ctx.agent.display_name(),
                    Some(if next_status == "review" {
                        "临时分支已完成代码修改，进入待验收（可查看 Diff 一键合入）"
                    } else {
                        "临时分支已完成并合并回父会话"
                    }),
                ) {
                    self.service.emit_updated("branch_merged", Some(&task.id));
                    if next_status == "review" {
                        if let Some(wid) = wt_id_for_review {
                            self.service.maybe_trigger_hub_dev_review(&task, &step.id, &wid);
                        }
                    }
                }
            }
        }
        output
    }

    async fn on_turn_complete(&self, agent: &AgentConfig, outcome: &TurnOutcome) {
        let wt = self.service.runtime().worktrees().get(&outcome.session_id);
        let ready_wt = self.service.ready_worktree_ids();
        let has_ready_wt = wt
            .as_ref()
            .is_some_and(|w| w.status == WorktreeStatus::ReadyForReview);

        let step = self
            .service
            .store()
            .find_step_by_agent_and_session(&agent.id, &outcome.session_id)
            .ok()
            .flatten()
            .or_else(|| {
                wt.as_ref().and_then(|w| {
                    self.service
                        .store()
                        .find_step_by_worktree(&w.id)
                        .ok()
                        .flatten()
                })
            })
            .or_else(|| {
                if has_ready_wt {
                    self.service
                        .store()
                        .find_recent_unbound_delegate_step_for_agent(&agent.id)
                        .ok()
                        .flatten()
                } else {
                    None
                }
            });
        let Some(step) = step else {
            return;
        };
        // If a ReadyForReview worktree just landed for an unbound delegate step (even if the
        // agent prematurely sent `directive_report(done)` right after spawning the background
        // fork), still re-open it into `review` and dispatch Hub review -> `dev`.
        if has_ready_wt {
            if matches!(step.status.as_str(), "review" | "skipped") {
                return;
            }
            if step.status == "done" && step.bound_worktree_id.is_some() {
                return;
            }
            let wt_id = wt.map(|w| w.id);
            let wt_id_for_review = wt_id.clone();
            let preview: String = outcome.content.trim().chars().take(280).collect();
            if let Ok((_, task)) = self.service.store().update_step(
                &step.id,
                UpdateWorkTaskStepInput {
                    status: Some("review".to_owned()),
                    bound_session_id: Some(outcome.session_id.clone()),
                    bound_worktree_id: wt_id,
                    output_summary: (!preview.is_empty()).then_some(preview),
                    ..Default::default()
                },
                &ready_wt,
                "system",
                &agent.id,
                agent.display_name(),
                Some("隔离分支改动已就绪，自动流转至待验收并触发中枢审查"),
            ) {
                self.service.emit_updated("worktree_ready", Some(&task.id));
                if let Some(wid) = wt_id_for_review {
                    self.service.maybe_trigger_hub_dev_review(&task, &step.id, &wid);
                }
            }
            return;
        }
        if !matches!(step.status.as_str(), "running" | "pending") {
            return;
        }

        if step.executor_kind == "ephemeral_window" {
            let fork_rec = self.service.runtime().get_fork(&outcome.session_id);
            if let Some(rec) = fork_rec {
                if matches!(rec.status, ForkRunStatus::Failed | ForkRunStatus::Cancelled)
                    || rec.error.is_some()
                {
                    let err_msg = rec
                        .error
                        .unwrap_or_else(|| "临时窗口执行异常终止".to_owned());
                    let _ = self.service.store().update_step(
                        &step.id,
                        UpdateWorkTaskStepInput {
                            status: Some("failed".to_owned()),
                            error_message: Some(err_msg.clone()),
                            ..Default::default()
                        },
                        &ready_wt,
                        "system",
                        &agent.id,
                        agent.display_name(),
                        Some(&format!("临时窗口执行失败：{err_msg}")),
                    );
                    let _ = self.service.store().add_retrospective(
                        &step.task_id,
                        AddRetrospectiveInput {
                            step_id: Some(step.id.clone()),
                            kind: Some("error".to_owned()),
                            severity: Some("medium".to_owned()),
                            title: format!("步骤 #{} 临时窗口失败", step.seq),
                            detail: Some(err_msg),
                            evidence: Some(json!({ "session_id": outcome.session_id })),
                            auto_captured: true,
                        },
                        "system",
                        "",
                        "系统自动捕获",
                    );
                    self.service.emit_updated("step_failed", Some(&step.task_id));
                }
            }
        }
    }
}
