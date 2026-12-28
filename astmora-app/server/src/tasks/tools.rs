//! Unified `work_task` LLM tool provider enabling all agents to create, break down,
//! dispatch, link subtasks, and record retrospectives inside Astmora's Task Center.

use async_trait::async_trait;
use serde_json::{json, Value};

use astmora_core::{
    domain::{AgentConfig, SessionKind},
    llm::ToolDefinition,
    runtime::{HubToolScope, ToolContext, ToolExecutionOutput, ToolProvider, ToolSafetyClass},
};

use super::{
    store::{
        AddRetrospectiveInput, CreateWorkTaskInput, CreateWorkTaskStepInput, ListWorkTasksFilter,
        UpdateWorkTaskInput, UpdateWorkTaskStepInput,
    },
    TaskCenterService,
};

pub const TASK_TOOL_PROVIDER_ID: &str = "astmora-work-tasks";

pub struct TaskToolProvider {
    service: TaskCenterService,
}

impl TaskToolProvider {
    pub fn new(service: TaskCenterService) -> Self {
        Self { service }
    }
}

fn req_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn json_out<T: serde::Serialize>(v: T) -> ToolExecutionOutput {
    ToolExecutionOutput::ok_json(serde_json::to_value(v).unwrap_or_else(|_| json!({})))
}

fn parse_steps_arg(args: &Value) -> Vec<CreateWorkTaskStepInput> {
    args.get("steps")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| {
                    let title = v.get("title").and_then(Value::as_str)?.trim().to_owned();
                    if title.is_empty() {
                        return None;
                    }
                    Some(CreateWorkTaskStepInput {
                        title,
                        detail: v.get("detail").and_then(Value::as_str).map(ToOwned::to_owned),
                        executor_kind: v
                            .get("executor_kind")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        target_agent_id: v
                            .get("target_agent_id")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        executor_role: v
                            .get("executor_role")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        use_worktree: v.get("use_worktree").and_then(Value::as_bool),
                        depends_on: v.get("depends_on").and_then(Value::as_array).map(|d| {
                            d.iter()
                                .filter_map(Value::as_str)
                                .map(ToOwned::to_owned)
                                .collect()
                        }),
                        status: v.get("status").and_then(Value::as_str).map(ToOwned::to_owned),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

#[async_trait]
impl ToolProvider for TaskToolProvider {
    fn id(&self) -> &str {
        TASK_TOOL_PROVIDER_ID
    }

    fn tools_for_session(&self, _agent: &AgentConfig, kind: SessionKind) -> Vec<ToolDefinition> {
        if matches!(kind, SessionKind::Review | SessionKind::Compact) {
            return Vec::new();
        }
        vec![def_work_task()]
    }

    fn hub_tool_scope(&self, name: &str) -> Option<HubToolScope> {
        if name == "work_task" {
            Some(
                HubToolScope::MAIN_DECISION
                    | HubToolScope::OPS_BRAIN
                    | HubToolScope::FORK_RESEARCH
                    | HubToolScope::FORK_ACTION
                    | HubToolScope::FORK_FORGE
                    | HubToolScope::FORK_GENERAL,
            )
        } else {
            None
        }
    }

    fn classify_safety(&self, name: &str, arguments: &Value) -> ToolSafetyClass {
        if name == "work_task" {
            let act = arguments.get("action").and_then(Value::as_str).unwrap_or("");
            if matches!(act, "list" | "get") {
                return ToolSafetyClass::ReadOnlySpeculative;
            }
        }
        ToolSafetyClass::ExclusiveSerial
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
    ) -> Option<ToolExecutionOutput> {
        if name != "work_task" {
            return None;
        }
        let action = arguments
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("list")
            .trim()
            .to_ascii_lowercase();
        let actor_id = ctx.agent.id.clone();
        let actor_label = ctx.agent.display_name().to_owned();

        let out = match action.as_str() {
            "create" => {
                let Some(title) = req_str(arguments, "title") else {
                    return Some(ToolExecutionOutput::err("work_task(create) requires `title`"));
                };
                let steps = parse_steps_arg(arguments);
                let input = CreateWorkTaskInput {
                    title: title.to_owned(),
                    goal: req_str(arguments, "goal").map(ToOwned::to_owned),
                    acceptance_criteria: req_str(arguments, "acceptance_criteria")
                        .map(ToOwned::to_owned),
                    kind: req_str(arguments, "kind").map(ToOwned::to_owned),
                    source: Some("chat".to_owned()),
                    priority: req_str(arguments, "priority").map(ToOwned::to_owned),
                    risk_level: req_str(arguments, "risk_level").map(ToOwned::to_owned),
                    owner_agent_id: req_str(arguments, "owner_agent_id")
                        .map(ToOwned::to_owned)
                        .or_else(|| Some(ctx.agent.id.clone())),
                    origin_agent_id: Some(ctx.agent.id.clone()),
                    origin_session_id: Some(ctx.session_id.clone()),
                    work_dir: req_str(arguments, "work_dir").map(ToOwned::to_owned),
                    parent_task_id: req_str(arguments, "parent_task_id").map(ToOwned::to_owned),
                    parent_step_id: req_str(arguments, "parent_step_id").map(ToOwned::to_owned),
                    blocks_parent: arguments.get("blocks_parent").and_then(Value::as_bool),
                    steps,
                    actor_kind: Some("agent".to_owned()),
                    actor_id: Some(actor_id),
                    actor_label: Some(actor_label),
                    ..Default::default()
                };
                match self.service.create_task(input) {
                    Ok(detail) => json_out(json!({
                        "ok": true,
                        "task": detail.task,
                        "steps": detail.steps,
                    })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "get" => {
                let Some(task_id) = req_str(arguments, "task_id") else {
                    return Some(ToolExecutionOutput::err("work_task(get) requires `task_id`"));
                };
                match self.service.store().get_task_detail(task_id) {
                    Ok(Some(detail)) => {
                        let wts = self.service.worktrees_for_task(&detail);
                        json_out(json!({ "ok": true, "detail": detail, "worktrees": wts }))
                    }
                    Ok(None) => ToolExecutionOutput::err(format!("task not found: {task_id}")),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "list" => {
                let filter = ListWorkTasksFilter {
                    status: req_str(arguments, "status").map(ToOwned::to_owned),
                    kind: req_str(arguments, "kind").map(ToOwned::to_owned),
                    owner_agent_id: req_str(arguments, "owner_agent_id").map(ToOwned::to_owned),
                    origin_session_id: req_str(arguments, "session_id").map(ToOwned::to_owned),
                    parent_task_id: req_str(arguments, "parent_task_id").map(ToOwned::to_owned),
                    attention_only: arguments
                        .get("attention_only")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    q: req_str(arguments, "q").map(ToOwned::to_owned),
                    limit: arguments
                        .get("limit")
                        .and_then(Value::as_u64)
                        .unwrap_or(20) as usize,
                };
                match (self.service.store().list_tasks(&filter), self.service.store().counts()) {
                    (Ok(items), Ok(counts)) => json_out(json!({
                        "ok": true,
                        "counts": counts,
                        "items": items,
                    })),
                    (Err(e), _) | (_, Err(e)) => ToolExecutionOutput::err(e),
                }
            }
            "plan_steps" => {
                let Some(task_id) = req_str(arguments, "task_id") else {
                    return Some(ToolExecutionOutput::err(
                        "work_task(plan_steps) requires `task_id`",
                    ));
                };
                let steps = parse_steps_arg(arguments);
                let replace = arguments
                    .get("replace_pending")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match self.service.store().plan_steps(
                    task_id,
                    steps,
                    replace,
                    "agent",
                    &actor_id,
                    &actor_label,
                ) {
                    Ok(list) => {
                        self.service.emit_updated("steps_planned", Some(task_id));
                        json_out(json!({ "ok": true, "steps": list }))
                    }
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "update_step" => {
                let Some(step_id) = req_str(arguments, "step_id") else {
                    return Some(ToolExecutionOutput::err(
                        "work_task(update_step) requires `step_id`",
                    ));
                };
                let patch = UpdateWorkTaskStepInput {
                    title: req_str(arguments, "title").map(ToOwned::to_owned),
                    detail: req_str(arguments, "detail").map(ToOwned::to_owned),
                    executor_kind: req_str(arguments, "executor_kind").map(ToOwned::to_owned),
                    target_agent_id: req_str(arguments, "target_agent_id").map(ToOwned::to_owned),
                    executor_role: req_str(arguments, "executor_role").map(ToOwned::to_owned),
                    use_worktree: arguments.get("use_worktree").and_then(Value::as_bool),
                    status: req_str(arguments, "status").map(ToOwned::to_owned),
                    bound_session_id: req_str(arguments, "bound_session_id").map(ToOwned::to_owned),
                    bound_worktree_id: req_str(arguments, "bound_worktree_id").map(ToOwned::to_owned),
                    output_summary: req_str(arguments, "output_summary").map(ToOwned::to_owned),
                    verification_summary: req_str(arguments, "verification_summary")
                        .map(ToOwned::to_owned),
                    error_message: req_str(arguments, "error_message").map(ToOwned::to_owned),
                    ..Default::default()
                };
                let ready_wt = self.service.ready_worktree_ids();
                match self.service.store().update_step(
                    step_id,
                    patch,
                    &ready_wt,
                    "agent",
                    &actor_id,
                    &actor_label,
                    req_str(arguments, "note"),
                ) {
                    Ok((step, task)) => {
                        self.service.emit_updated("step_updated", Some(&task.id));
                        json_out(json!({ "ok": true, "step": step, "task": task }))
                    }
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "dispatch_step" => {
                let Some(task_id) = req_str(arguments, "task_id") else {
                    return Some(ToolExecutionOutput::err(
                        "work_task(dispatch_step) requires `task_id`",
                    ));
                };
                let Some(step_id) = req_str(arguments, "step_id") else {
                    return Some(ToolExecutionOutput::err(
                        "work_task(dispatch_step) requires `step_id`",
                    ));
                };
                match self
                    .service
                    .dispatch_step(
                        task_id,
                        step_id,
                        Some(&ctx.session_id),
                        "agent",
                        &actor_id,
                        &actor_label,
                    )
                    .await
                {
                    Ok(v) => json_out(v),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "spawn_subtask" => {
                let Some(parent_task_id) = req_str(arguments, "parent_task_id")
                    .or_else(|| req_str(arguments, "task_id"))
                else {
                    return Some(ToolExecutionOutput::err(
                        "work_task(spawn_subtask) requires `parent_task_id`",
                    ));
                };
                let Some(title) = req_str(arguments, "title") else {
                    return Some(ToolExecutionOutput::err(
                        "work_task(spawn_subtask) requires `title`",
                    ));
                };
                let input = CreateWorkTaskInput {
                    title: title.to_owned(),
                    goal: req_str(arguments, "goal").map(ToOwned::to_owned),
                    kind: req_str(arguments, "kind").map(ToOwned::to_owned),
                    source: Some("chat".to_owned()),
                    priority: req_str(arguments, "priority").map(ToOwned::to_owned),
                    risk_level: req_str(arguments, "risk_level").map(ToOwned::to_owned),
                    owner_agent_id: req_str(arguments, "owner_agent_id")
                        .map(ToOwned::to_owned)
                        .or_else(|| Some(ctx.agent.id.clone())),
                    origin_agent_id: Some(ctx.agent.id.clone()),
                    origin_session_id: Some(ctx.session_id.clone()),
                    parent_task_id: Some(parent_task_id.to_owned()),
                    parent_step_id: req_str(arguments, "parent_step_id").map(ToOwned::to_owned),
                    blocks_parent: arguments.get("blocks_parent").and_then(Value::as_bool),
                    steps: parse_steps_arg(arguments),
                    actor_kind: Some("agent".to_owned()),
                    actor_id: Some(actor_id),
                    actor_label: Some(actor_label),
                    ..Default::default()
                };
                match self.service.create_task(input) {
                    Ok(detail) => json_out(json!({
                        "ok": true,
                        "subtask": detail.task,
                        "steps": detail.steps,
                    })),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "add_retrospective" => {
                let Some(task_id) = req_str(arguments, "task_id") else {
                    return Some(ToolExecutionOutput::err(
                        "work_task(add_retrospective) requires `task_id`",
                    ));
                };
                let Some(title) = req_str(arguments, "title") else {
                    return Some(ToolExecutionOutput::err(
                        "work_task(add_retrospective) requires `title`",
                    ));
                };
                let input = AddRetrospectiveInput {
                    step_id: req_str(arguments, "step_id").map(ToOwned::to_owned),
                    kind: req_str(arguments, "retro_kind")
                        .or_else(|| req_str(arguments, "kind"))
                        .map(ToOwned::to_owned),
                    severity: req_str(arguments, "severity").map(ToOwned::to_owned),
                    title: title.to_owned(),
                    detail: req_str(arguments, "detail").map(ToOwned::to_owned),
                    evidence: arguments.get("evidence").cloned(),
                    auto_captured: false,
                };
                match self.service.store().add_retrospective(
                    task_id,
                    input,
                    "agent",
                    &actor_id,
                    &actor_label,
                ) {
                    Ok(rec) => {
                        self.service.emit_updated("retrospective_added", Some(task_id));
                        json_out(json!({ "ok": true, "retrospective": rec }))
                    }
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "merge_to_dev" => {
                if !ctx.agent.is_hub && ctx.agent.id != astmora_core::domain::HUB_AGENT_ID {
                    return Some(ToolExecutionOutput::err(
                        "仅智能中枢（intelligence-hub）有权拍板执行 work_task(merge_to_dev)",
                    ));
                }
                let Some(task_id) = req_str(arguments, "task_id") else {
                    return Some(ToolExecutionOutput::err(
                        "work_task(merge_to_dev) requires `task_id`",
                    ));
                };
                let Some(wt_id) = req_str(arguments, "worktree_id")
                    .or_else(|| req_str(arguments, "bound_worktree_id"))
                else {
                    return Some(ToolExecutionOutput::err(
                        "work_task(merge_to_dev) requires `worktree_id`",
                    ));
                };
                let note = req_str(arguments, "summary").or_else(|| req_str(arguments, "note"));
                match self.service.merge_task_worktree_to_dev(
                    task_id,
                    wt_id,
                    "agent",
                    &actor_id,
                    &actor_label,
                    note,
                ) {
                    Ok(res) => json_out(res),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "discard_worktree" => {
                if !ctx.agent.is_hub && ctx.agent.id != astmora_core::domain::HUB_AGENT_ID {
                    return Some(ToolExecutionOutput::err(
                        "仅智能中枢（intelligence-hub）有权执行 work_task(discard_worktree)",
                    ));
                }
                let Some(task_id) = req_str(arguments, "task_id") else {
                    return Some(ToolExecutionOutput::err(
                        "work_task(discard_worktree) requires `task_id`",
                    ));
                };
                let Some(wt_id) = req_str(arguments, "worktree_id")
                    .or_else(|| req_str(arguments, "bound_worktree_id"))
                else {
                    return Some(ToolExecutionOutput::err(
                        "work_task(discard_worktree) requires `worktree_id`",
                    ));
                };
                let note = req_str(arguments, "rework_note")
                    .or_else(|| req_str(arguments, "note"))
                    .or_else(|| req_str(arguments, "summary"));
                match self.service.discard_task_worktree(task_id, wt_id, true, note) {
                    Ok(res) => json_out(res),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "complete" | "cancel" => {
                let Some(task_id) = req_str(arguments, "task_id") else {
                    return Some(ToolExecutionOutput::err(
                        "work_task(complete|cancel) requires `task_id`",
                    ));
                };
                let status = if action == "cancel" { "cancelled" } else { "done" };
                let patch = UpdateWorkTaskInput {
                    status: Some(status.to_owned()),
                    summary: req_str(arguments, "summary").map(ToOwned::to_owned),
                    ..Default::default()
                };
                match self
                    .service
                    .store()
                    .update_task(task_id, patch, "agent", &actor_id, &actor_label)
                {
                    Ok(task) => {
                        self.service.emit_updated(&action, Some(&task.id));
                        json_out(json!({ "ok": true, "task": task }))
                    }
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            other => ToolExecutionOutput::err(format!(
                "unknown work_task action `{other}` (expected create|get|list|plan_steps|update_step|dispatch_step|spawn_subtask|add_retrospective|merge_to_dev|discard_worktree|complete|cancel)"
            )),
        };
        Some(out)
    }
}

fn def_work_task() -> ToolDefinition {
    ToolDefinition {
        name: "work_task".into(),
        description: "统一任务与工单中心工具：将多步业务交付、故障修复或系统改进封装为结构化任务卡（含任务标题、拆解步骤、每步执行对象 current_window/ephemeral_window/delegate_agent、关联子任务、流转链路与问题总结复盘）。单轮简单问答不要建卡；凡需多步推进、开临时窗口/隔离 worktree、委派其他智能体或产出可验收交付物时，先 create 建卡再 dispatch_step 推进。在研发机模式下，智能中枢审阅隔离 worktree 后可调用 merge_to_dev 拍板合入本地开发分支 astmora/evolve-dev 完成本地闭环（严禁触碰 main 与 git push，main 合并与发版由主人拍板）。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": [
                        "create",
                        "get",
                        "list",
                        "plan_steps",
                        "update_step",
                        "dispatch_step",
                        "spawn_subtask",
                        "add_retrospective",
                        "merge_to_dev",
                        "discard_worktree",
                        "complete",
                        "cancel"
                    ]
                },
                "task_id": { "type": "string", "description": "任务卡 ID（tsk_...）或短号（T-12）" },
                "parent_task_id": { "type": "string", "description": "关联父任务 ID（用于派生子任务）" },
                "parent_step_id": { "type": "string", "description": "关联父步骤 ID" },
                "blocks_parent": { "type": "boolean", "description": "该子任务未完成前是否阻塞父步骤" },
                "step_id": { "type": "string", "description": "步骤 ID（stp_...）" },
                "title": { "type": "string", "description": "任务、步骤或复盘条目简短标题" },
                "goal": { "type": "string", "description": "任务完整目标描述" },
                "acceptance_criteria": { "type": "string", "description": "明确验收标准" },
                "kind": { "type": "string", "enum": ["delivery", "bugfix", "evolution", "ops"] },
                "priority": { "type": "string", "enum": ["p0", "p1", "p2", "p3"] },
                "risk_level": { "type": "string", "enum": ["low", "medium", "high"] },
                "owner_agent_id": { "type": "string", "description": "负责该任务的智能体 ID" },
                "work_dir": { "type": "string" },
                "steps": {
                    "type": "array",
                    "description": "拆解的执行步骤列表",
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": { "type": "string" },
                            "detail": { "type": "string" },
                            "executor_kind": { "type": "string", "enum": ["current_window", "ephemeral_window", "delegate_agent"] },
                            "target_agent_id": { "type": "string" },
                            "executor_role": { "type": "string", "enum": ["research", "action", "forge", "general", "brain_ops"] },
                            "use_worktree": { "type": "boolean", "description": "需要隔离改代码并进入一键 Diff 验收时设 true" },
                            "depends_on": { "type": "array", "items": { "type": "string" } }
                        },
                        "required": ["title"]
                    }
                },
                "replace_pending": { "type": "boolean" },
                "executor_kind": { "type": "string", "enum": ["current_window", "ephemeral_window", "delegate_agent"] },
                "target_agent_id": { "type": "string" },
                "executor_role": { "type": "string" },
                "use_worktree": { "type": "boolean" },
                "status": { "type": "string" },
                "bound_session_id": { "type": "string" },
                "bound_worktree_id": { "type": "string" },
                "worktree_id": { "type": "string", "description": "隔离 worktree ID（用于 merge_to_dev / discard_worktree）" },
                "rework_note": { "type": "string", "description": "打回重修意见（用于 discard_worktree）" },
                "output_summary": { "type": "string" },
                "verification_summary": { "type": "string" },
                "error_message": { "type": "string" },
                "retro_kind": { "type": "string", "enum": ["error", "friction", "optimization", "lesson"] },
                "severity": { "type": "string", "enum": ["low", "medium", "high"] },
                "detail": { "type": "string" },
                "evidence": { "type": "object" },
                "summary": { "type": "string" },
                "note": { "type": "string" },
                "session_id": { "type": "string" },
                "attention_only": { "type": "boolean" },
                "q": { "type": "string" },
                "limit": { "type": "integer" }
            },
            "required": ["action"]
        }),
    }
}
