//! Unified `work_task` LLM tool provider enabling all agents to create, break down,
//! dispatch, link subtasks, and record retrospectives inside Astmora's Task Center.

use async_trait::async_trait;
use serde_json::{json, Value};

use astmora_core::{
    domain::{AgentConfig, HotSession, SessionKind},
    llm::ToolDefinition,
    runtime::{
        HubToolScope, ToolActivationPolicy, ToolContext, ToolExecutionOutput, ToolProvider,
        ToolSafetyClass,
    },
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

/// Explicit rework vs a cleanup-only discard note. Only `rework_note` reopens a step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiscardIntent {
    pub rework_note: Option<String>,
    pub cleanup_note: Option<String>,
}

/// `rework_note` is the only rework signal. `note`/`summary` are audit text and
/// are ignored when an explicit rework note is present.
pub(crate) fn classify_discard_args(args: &Value) -> DiscardIntent {
    let rework_note = req_str(args, "rework_note").map(ToOwned::to_owned);
    let cleanup_note = if rework_note.is_some() {
        None
    } else {
        req_str(args, "note")
            .or_else(|| req_str(args, "summary"))
            .map(ToOwned::to_owned)
    };
    DiscardIntent {
        rework_note,
        cleanup_note,
    }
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
                HubToolScope::OPS_BRAIN
                    | HubToolScope::FORK_RESEARCH
                    | HubToolScope::FORK_ACTION
                    | HubToolScope::FORK_FORGE
                    | HubToolScope::FORK_GENERAL,
            )
        } else {
            None
        }
    }

    fn tool_activation_policy(
        &self,
        name: &str,
        agent: &AgentConfig,
        _session: &HotSession,
    ) -> Option<ToolActivationPolicy> {
        if name != "work_task" {
            return None;
        }
        if agent.is_hub {
            Some(ToolActivationPolicy::DeferredGroup {
                group: "hub_admin",
                network_gated: false,
            })
        } else {
            Some(ToolActivationPolicy::DeferredGroup {
                group: "orchestration",
                network_gated: false,
            })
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
                let Some(title) = resolve_task_title(arguments, &["title", "name", "summary", "goal"]) else {
                    return Some(ToolExecutionOutput::err("work_task(create) requires `title` (or `goal`)"));
                };
                let steps = parse_steps_arg(arguments);
                let input = CreateWorkTaskInput {
                    title,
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
                let Some(title) = resolve_task_title(arguments, &["title", "name", "summary", "goal"]) else {
                    return Some(ToolExecutionOutput::err(
                        "work_task(spawn_subtask) requires `title` (or `goal`)",
                    ));
                };
                let input = CreateWorkTaskInput {
                    title,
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
                let Some(title) = resolve_task_title(arguments, &["title", "summary", "detail"]) else {
                    return Some(ToolExecutionOutput::err(
                        "work_task(add_retrospective) requires `title` (or `detail`)",
                    ));
                };
                let input = AddRetrospectiveInput {
                    step_id: req_str(arguments, "step_id").map(ToOwned::to_owned),
                    kind: req_str(arguments, "retro_kind")
                        .or_else(|| req_str(arguments, "kind"))
                        .map(ToOwned::to_owned),
                    severity: req_str(arguments, "severity").map(ToOwned::to_owned),
                    title,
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
                let intent = classify_discard_args(arguments);
                match self.service.discard_task_worktree(
                    task_id,
                    wt_id,
                    true,
                    intent.rework_note.as_deref(),
                    intent.cleanup_note.as_deref(),
                ) {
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

fn resolve_task_title(args: &Value, keys: &[&str]) -> Option<String> {
    for &key in keys {
        if let Some(raw) = req_str(args, key) {
            let first_line = raw
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or(raw);
            let compact: String = first_line.chars().take(80).collect();
            if !compact.trim().is_empty() {
                return Some(compact);
            }
        }
    }
    None
}

fn def_work_task() -> ToolDefinition {
    ToolDefinition {
        name: "work_task".into(),
        description: "统一任务中心：封装多步交付/修复/改进为结构化任务卡（建卡 `create`、拆步 `plan_steps`、派步 `dispatch_step`、子任务、复盘、`merge_to_dev` 本地合入 dev 禁碰 main/push、`discard_worktree`、结案）。单轮简单问答不要建卡。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": [
                        "create", "get", "list", "plan_steps", "update_step",
                        "dispatch_step", "spawn_subtask", "add_retrospective",
                        "merge_to_dev", "discard_worktree", "complete", "cancel"
                    ]
                },
                "task_id": { "type": "string", "description": "任务卡 ID（tsk_.../T-12）" },
                "parent_task_id": { "type": "string" },
                "parent_step_id": { "type": "string" },
                "blocks_parent": { "type": "boolean" },
                "step_id": { "type": "string" },
                "title": { "type": "string" },
                "goal": { "type": "string" },
                "acceptance_criteria": { "type": "string" },
                "kind": { "type": "string", "enum": ["delivery", "bugfix", "evolution", "ops"] },
                "priority": { "type": "string", "enum": ["p0", "p1", "p2", "p3"] },
                "risk_level": { "type": "string", "enum": ["low", "medium", "high"] },
                "owner_agent_id": { "type": "string" },
                "work_dir": { "type": "string" },
                "steps": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": { "type": "string" },
                            "detail": { "type": "string" },
                            "executor_kind": { "type": "string", "enum": ["current_window", "ephemeral_window", "delegate_agent"] },
                            "target_agent_id": { "type": "string" },
                            "executor_role": { "type": "string", "enum": ["research", "action", "forge", "general", "brain_ops"] },
                            "use_worktree": { "type": "boolean" },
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
                "worktree_id": { "type": "string" },
                "rework_note": { "type": "string" },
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_task_title_falls_back_from_title_to_name_summary_and_goal() {
        assert_eq!(
            resolve_task_title(&json!({"title": "Fix bug", "goal": "Longer goal"}), &["title", "name", "summary", "goal"]),
            Some("Fix bug".to_owned())
        );
        assert_eq!(
            resolve_task_title(&json!({"goal": "Add clamp function\nDetails..."}), &["title", "name", "summary", "goal"]),
            Some("Add clamp function".to_owned())
        );
        assert_eq!(
            resolve_task_title(&json!({"name": "Refactor CLI"}), &["title", "name", "summary", "goal"]),
            Some("Refactor CLI".to_owned())
        );
        assert_eq!(
            resolve_task_title(&json!({"summary": "  "}), &["title", "name", "summary", "goal"]),
            None
        );
    }

    #[test]
    fn classify_discard_args_keeps_cleanup_notes_out_of_rework() {
        let cleanup = classify_discard_args(&json!({"note": "清理已合入分支"}));
        assert_eq!(cleanup.rework_note, None);
        assert_eq!(cleanup.cleanup_note.as_deref(), Some("清理已合入分支"));

        let summary = classify_discard_args(&json!({"summary": "说明"}));
        assert_eq!(summary.rework_note, None);
        assert_eq!(summary.cleanup_note.as_deref(), Some("说明"));

        let rework = classify_discard_args(&json!({
            "rework_note": "审查不通过，补测试",
            "note": "这条说明不能当成返工"
        }));
        assert_eq!(rework.rework_note.as_deref(), Some("审查不通过，补测试"));
        assert_eq!(rework.cleanup_note, None);

        let empty = classify_discard_args(&json!({}));
        assert_eq!(empty.rework_note, None);
        assert_eq!(empty.cleanup_note, None);
    }
}
