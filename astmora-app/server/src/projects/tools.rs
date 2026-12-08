use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

use async_trait::async_trait;
use serde_json::{json, Value};

use astmora_core::{
    domain::{AgentConfig, SessionKind},
    llm::ToolDefinition,
    runtime::{ToolContext, ToolExecutionOutput as ToolOutput, ToolProvider, ToolSafetyClass},
};

use super::{
    models::*,
    owner::derive_project_slug,
    router::{resolve_project_root_path, resolve_safe_subpath},
    testcases::*,
    ProjectEngine,
};

pub struct ProjectToolProvider {
    engine: ProjectEngine,
}

impl ProjectToolProvider {
    pub fn new(engine: ProjectEngine) -> Arc<dyn ToolProvider> {
        Arc::new(Self { engine })
    }

    /// Resolve the target project ID for a tool invocation:
    /// 1. Explicit `project_id` argument
    /// 2. Project explicitly owned by `ctx.agent.id` (`projects.owner_agent_id == ctx.agent.id`)
    /// 3. Active project matching `ctx.agent.owned_projects` or `ctx.agent.workspace`
    fn resolve_project_id(&self, ctx: &ToolContext, args: &Value) -> Result<String, String> {
        if let Some(pid) = args
            .get("project_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(pid.to_owned());
        }
        if let Some(proj) = self
            .engine
            .store
            .find_project_by_owner_agent(&ctx.agent.id)?
        {
            return Ok(proj.id);
        }
        let active = self.engine.store.list_active_projects()?;
        if let Some(agent_ws) = ctx
            .agent
            .workspace
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let norm_ws = agent_ws.trim_end_matches('/');
            if let Some(found) = active
                .iter()
                .find(|p| p.workspace_dir.trim().trim_end_matches('/') == norm_ws)
            {
                return Ok(found.id.clone());
            }
        }
        for owned in &ctx.agent.owned_projects {
            let needle = owned.trim().to_ascii_lowercase();
            if needle.is_empty() {
                continue;
            }
            if let Some(found) = active.iter().find(|p| {
                let slug = derive_project_slug(p);
                slug == needle
                    || p.name.trim().to_ascii_lowercase() == needle
                    || p.workspace_dir
                        .trim()
                        .trim_end_matches('/')
                        .to_ascii_lowercase()
                        .ends_with(&format!("/{needle}"))
            }) {
                return Ok(found.id.clone());
            }
        }
        Err("未指定 project_id，且当前智能体尚未绑定负责项目；请传入 project_id 或先调用 project_overview(action='list_projects')".to_owned())
    }

    /// Build a unified 360° summary of the project's mounted Knowledge Library docs,
    /// Project SOPs / experiences, and Core Memory hot records for `project_overview(snapshot)`.
    fn build_project_knowledge_context(&self, project: &Project) -> Value {
        let slug = derive_project_slug(project);
        let kb_collection = format!("project:{slug}");
        let kb_docs_count = self
            .engine
            .library_store
            .as_ref()
            .and_then(|s| s.list_documents(Some(&kb_collection), false).ok())
            .map(|docs| docs.len())
            .unwrap_or(0);

        let sops: Vec<Value> = if let Some(ref exp) = self.engine.experiences {
            let filter = crate::library::experiences::ExperienceFilter {
                project: Some(slug.clone()),
                ..Default::default()
            };
            exp.list(&filter)
                .unwrap_or_default()
                .into_iter()
                .take(12)
                .map(|c| {
                    json!({
                        "id": c.id,
                        "title": c.title,
                        "kind": c.kind,
                        "load": c.load,
                        "hits": c.hits,
                        "path": c.rel_path,
                    })
                })
                .collect()
        } else {
            Vec::new()
        };

        let memory_scope = format!("domain:{slug}");
        let (hot_memory_count, archive_memory_count, hot_memory_preview) =
            if let Some(ref rt) = self.engine.runtime {
                let records = rt
                    .memory()
                    .list_records(Some(&memory_scope), false, 100)
                    .unwrap_or_default();
                let mut hot = Vec::new();
                let mut archive_cnt = 0usize;
                for rec in records {
                    if rec.tier == "hot" {
                        hot.push(rec);
                    } else {
                        archive_cnt += 1;
                    }
                }
                let hot_cnt = hot.len();
                let preview: Vec<String> = hot
                    .into_iter()
                    .take(5)
                    .map(|r| {
                        let snippet: String = r.content.trim().chars().take(120).collect();
                        if r.pinned {
                            format!("[pinned] {snippet}")
                        } else {
                            snippet
                        }
                    })
                    .collect();
                (hot_cnt, archive_cnt, preview)
            } else {
                (0, 0, Vec::new())
            };

        json!({
            "project_slug": slug,
            "kb_collection": kb_collection,
            "kb_docs_count": kb_docs_count,
            "sops_count": sops.len(),
            "sops": sops,
            "memory_scope": memory_scope,
            "hot_memory_count": hot_memory_count,
            "archive_memory_count": archive_memory_count,
            "hot_memory_preview": hot_memory_preview,
        })
    }

    fn exec_overview(&self, ctx: &ToolContext, args: &Value) -> ToolOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("snapshot");

        match action {
            "list_projects" => match self.engine.store.list_active_projects() {
                Ok(projects) => {
                    let brief: Vec<Value> = projects
                        .into_iter()
                        .map(|p| {
                            json!({
                                "id": p.id,
                                "name": p.name,
                                "workspace_id": p.workspace_id,
                                "workspace_dir": p.workspace_dir,
                                "git_url": p.git_url,
                                "owner_agent_id": p.owner_agent_id,
                                "task_total": p.task_total,
                                "task_done": p.task_done,
                                "description": p.description,
                            })
                        })
                        .collect();
                    ok_json(json!({ "projects": brief }))
                }
                Err(e) => ToolOutput::err(e),
            },
            "task_detail" => {
                let Some(task_id) = args
                    .get("task_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolOutput::err("action='task_detail' requires 'task_id'");
                };
                match self.engine.store.get_task_detail(task_id) {
                    Ok(detail) => ok_json(json!(detail)),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "analytics" => {
                let pid = match self.resolve_project_id(ctx, args) {
                    Ok(id) => id,
                    Err(e) => return ToolOutput::err(e),
                };
                match self.engine.store.analytics(&pid) {
                    Ok(report) => ok_json(json!({ "project_id": pid, "analytics": report })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "activities" => {
                let pid = match self.resolve_project_id(ctx, args) {
                    Ok(id) => id,
                    Err(e) => return ToolOutput::err(e),
                };
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|n| n.clamp(1, 200) as usize)
                    .unwrap_or(30);
                match self.engine.store.list_activities(&pid, limit) {
                    Ok(items) => ok_json(json!({ "project_id": pid, "activities": items })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "snapshot" => {
                let pid = match self.resolve_project_id(ctx, args) {
                    Ok(id) => id,
                    Err(e) => return ToolOutput::err(e),
                };
                let include_inactive = args
                    .get("include_inactive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let list_filter = args
                    .get("list_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let only_open = args
                    .get("only_open")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match self.engine.store.get_snapshot(&pid, include_inactive) {
                    Ok(mut snap) => {
                        if let Some(lid) = list_filter {
                            snap.tasks.retain(|t| t.list_id == lid);
                        }
                        if only_open {
                            snap.tasks.retain(|t| !t.completed);
                        }
                        let mut val = json!(snap);
                        if let Some(obj) = val.as_object_mut() {
                            obj.insert(
                                "knowledge_context".to_owned(),
                                self.build_project_knowledge_context(&snap.project),
                            );
                            if let Ok(test_ov) = self.engine.store.get_test_overview(&pid, false) {
                                obj.insert("test_summary".to_owned(), json!(test_ov.summary));
                            }
                        }
                        ok_json(val)
                    }
                    Err(e) => ToolOutput::err(e),
                }
            }
            other => ToolOutput::err(format!("unsupported project_overview action: '{other}'")),
        }
    }

    fn exec_board(&self, ctx: &ToolContext, args: &Value) -> ToolOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let pid = match self.resolve_project_id(ctx, args) {
            Ok(id) => id,
            Err(e) => return ToolOutput::err(e),
        };

        match action {
            "update_project" => {
                let cur_snap = match self.engine.store.get_snapshot(&pid, true) {
                    Ok(s) => s,
                    Err(e) => return ToolOutput::err(e),
                };
                let mut next_meta = cur_snap.project.meta.clone();
                let mut meta_changed = false;

                if let Some(tags_val) = args.get("tags") {
                    if let Ok(tags) = serde_json::from_value::<Vec<ProjectTag>>(tags_val.clone()) {
                        next_meta.tags = tags;
                        meta_changed = true;
                    }
                }
                if let Some(fields_val) = args.get("custom_fields") {
                    if let Ok(fields) =
                        serde_json::from_value::<Vec<CustomFieldDef>>(fields_val.clone())
                    {
                        next_meta.custom_fields = fields;
                        meta_changed = true;
                    }
                }
                if let Some(statuses_val) = args.get("custom_statuses") {
                    if let Ok(statuses) =
                        serde_json::from_value::<Vec<StatusOption>>(statuses_val.clone())
                    {
                        next_meta.custom_statuses = statuses;
                        meta_changed = true;
                    }
                }
                if let Some(props_val) = args.get("custom_props") {
                    if let Ok(props) = serde_json::from_value::<Vec<CustomProp>>(props_val.clone())
                    {
                        next_meta.custom_props = props;
                        meta_changed = true;
                    }
                }
                if let Some(ft) = args
                    .get("finish_type")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    next_meta.finish_type = ft.to_owned();
                    meta_changed = true;
                }

                let git_url = match args.get("git_url").and_then(Value::as_str) {
                    Some(raw) => match super::router::validate_git_url(raw) {
                        Ok(valid) => Some(valid),
                        Err(err) => return ToolOutput::err(err.message),
                    },
                    None => None,
                };

                let input = UpdateProjectInput {
                    name: opt_str(args, "name"),
                    description: opt_str(args, "description"),
                    status: opt_str(args, "status"),
                    workspace_dir: opt_str(args, "workspace_dir"),
                    git_url,
                    cover: opt_str(args, "cover"),
                    chat_group_id: args
                        .get("chat_group_id")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_owned()),
                    meta: if meta_changed { Some(next_meta) } else { None },
                    ..Default::default()
                };
                match self.engine.store.update_project(&pid, input) {
                    Ok(proj) => ok_json(json!({ "ok": true, "project": proj })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "create_list" => {
                let Some(name) = opt_str(args, "name") else {
                    return ToolOutput::err("action='create_list' requires 'name'");
                };
                let color = opt_str(args, "color").unwrap_or_else(|| "blue".to_owned());
                match self.engine.store.create_list(
                    &pid,
                    CreateListInput {
                        name,
                        color,
                        workflow_stage: opt_str(args, "workflow_stage"),
                    },
                ) {
                    Ok(list) => ok_json(json!({ "ok": true, "list": list })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "update_list" => {
                let Some(list_id) = opt_str(args, "list_id") else {
                    return ToolOutput::err("action='update_list' requires 'list_id'");
                };
                let input = UpdateListInput {
                    name: opt_str(args, "name"),
                    color: opt_str(args, "color"),
                    workflow_stage: opt_str(args, "workflow_stage"),
                    collapsed: args.get("collapsed").and_then(Value::as_bool),
                    status: opt_str(args, "status"),
                };
                match self.engine.store.update_list(&list_id, input) {
                    Ok(list) => ok_json(json!({ "ok": true, "list": list })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "delete_list" => {
                let Some(list_id) = opt_str(args, "list_id") else {
                    return ToolOutput::err("action='delete_list' requires 'list_id'");
                };
                let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
                match self.engine.store.delete_list(&list_id, force) {
                    Ok(()) => ok_json(json!({ "ok": true, "deleted_list_id": list_id })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "reorder_lists" => {
                let list_ids = opt_str_vec(args, "list_ids");
                if list_ids.is_empty() {
                    return ToolOutput::err("action='reorder_lists' requires non-empty 'list_ids'");
                }
                match self.engine.store.reorder_lists(&pid, &list_ids) {
                    Ok(()) => ok_json(json!({ "ok": true, "list_ids": list_ids })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            other => ToolOutput::err(format!("unsupported project_board action: '{other}'")),
        }
    }

    fn exec_task(&self, ctx: &ToolContext, args: &Value) -> ToolOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let actor = ctx.agent.display_name().to_owned();

        match action {
            "list" => {
                let project_id = opt_str(args, "project_id")
                    .or_else(|| ctx.agent.owned_projects.first().cloned())
                    .filter(|_| opt_str(args, "project").is_none());
                let filter = GlobalTaskFilter {
                    project_id,
                    project_slug: opt_str(args, "project"),
                    workflow_status: opt_str(args, "workflow_status")
                        .or_else(|| opt_str(args, "status")),
                    kind: opt_str(args, "kind"),
                    handler: opt_str(args, "handler"),
                    include_subtasks: args
                        .get("include_subtasks")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    limit: args
                        .get("limit")
                        .and_then(Value::as_u64)
                        .map(|n| n as usize),
                };
                match self.engine.store.list_tasks_global(filter) {
                    Ok(tasks) => {
                        ok_json(json!({ "ok": true, "tasks": tasks, "total": tasks.len() }))
                    }
                    Err(e) => ToolOutput::err(e),
                }
            }
            "get" => {
                let Some(task_id) = opt_str(args, "task_id") else {
                    return ToolOutput::err("action='get' requires 'task_id'");
                };
                match self.engine.store.get_task_detail(&task_id) {
                    Ok(detail) => ok_json(json!({ "ok": true, "detail": detail })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "create" => {
                let pid = match self.resolve_project_id(ctx, args) {
                    Ok(id) => id,
                    Err(e) => return ToolOutput::err(e),
                };
                let Some(title) = opt_str(args, "title") else {
                    return ToolOutput::err("action='create' requires 'title'");
                };
                let list_id = match opt_str(args, "list_id") {
                    Some(lid) => lid,
                    None => {
                        // Allow matching by `list_name` or defaulting to the project's first active list
                        let snap = match self.engine.store.get_snapshot(&pid, false) {
                            Ok(s) => s,
                            Err(e) => return ToolOutput::err(e),
                        };
                        let by_name = opt_str(args, "list_name").and_then(|lname| {
                            snap.lists
                                .iter()
                                .find(|l| l.name.eq_ignore_ascii_case(&lname))
                                .map(|l| l.id.clone())
                        });
                        match by_name.or_else(|| snap.lists.first().map(|l| l.id.clone())) {
                            Some(id) => id,
                            None => return ToolOutput::err("项目暂无可用分栏，请先创建分栏"),
                        }
                    }
                };
                let custom_values = args
                    .get("custom_values")
                    .and_then(|v| serde_json::from_value::<BTreeMap<String, Value>>(v.clone()).ok())
                    .unwrap_or_default();
                let wf_status = opt_str(args, "workflow_status")
                    .or_else(|| {
                        opt_str(args, "status")
                            .filter(|s| crate::issues::normalize_status(s).is_some())
                    })
                    .unwrap_or_default();
                let handler = opt_str(args, "handler").unwrap_or_default();
                let input = CreateTaskInput {
                    list_id,
                    parent_id: opt_str(args, "parent_id").unwrap_or_default(),
                    title,
                    description: opt_str(args, "description").unwrap_or_default(),
                    priority: opt_str(args, "priority").unwrap_or_else(|| "normal".to_owned()),
                    owner: opt_str(args, "owner").unwrap_or_else(|| actor.clone()),
                    participants: opt_str_vec(args, "participants"),
                    start_date: opt_str(args, "start_date").unwrap_or_default(),
                    due_date: opt_str(args, "due_date").unwrap_or_default(),
                    plan_hours: args
                        .get("plan_hours")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0),
                    tags: opt_str_vec(args, "tags"),
                    custom_values,
                    linked_agent_id: opt_str(args, "linked_agent_id")
                        .unwrap_or_else(|| ctx.agent.id.clone()),
                    kind: opt_str(args, "kind").unwrap_or_default(),
                    workflow_status: wf_status,
                    source: opt_str(args, "source")
                        .unwrap_or_else(|| format!("agent:{}", ctx.agent.id)),
                    handler,
                    window_id: String::new(),
                    note: opt_str(args, "note").unwrap_or_default(),
                };
                match self.engine.store.create_task(&pid, input) {
                    Ok(mut task) => {
                        if let Some(sid) = opt_str(args, "linked_session_id") {
                            if let Ok(updated) = self.engine.store.update_task(
                                &task.id,
                                UpdateTaskInput {
                                    linked_session_id: Some(sid),
                                    actor: Some(actor.clone()),
                                    ..Default::default()
                                },
                            ) {
                                task = updated;
                            }
                        }
                        if !task.handler.trim().is_empty() {
                            self.engine.notify_autonomy(&task, &actor, true);
                        }
                        ok_json(json!({ "ok": true, "task": task }))
                    }
                    Err(e) => ToolOutput::err(e),
                }
            }
            "update" => {
                let Some(task_id) = opt_str(args, "task_id") else {
                    return ToolOutput::err("action='update' requires 'task_id'");
                };
                let mut list_id = opt_str(args, "list_id");
                if list_id.is_none() {
                    if let Some(lname) = opt_str(args, "list_name") {
                        if let Ok(detail) = self.engine.store.get_task_detail(&task_id) {
                            if let Ok(snap) = self
                                .engine
                                .store
                                .get_snapshot(&detail.task.project_id, false)
                            {
                                list_id = snap
                                    .lists
                                    .iter()
                                    .find(|l| l.name.eq_ignore_ascii_case(&lname))
                                    .map(|l| l.id.clone());
                            }
                        }
                    }
                }
                let raw_status = opt_str(args, "status");
                let mut status_lifecycle = None;
                let mut workflow_status = opt_str(args, "workflow_status");
                if let Some(s) = raw_status {
                    if matches!(s.as_str(), "active" | "archived" | "recycle") {
                        status_lifecycle = Some(s);
                    } else if workflow_status.is_none()
                        && crate::issues::normalize_status(&s).is_some()
                    {
                        workflow_status = Some(s);
                    } else {
                        status_lifecycle = Some(s);
                    }
                }
                let input = UpdateTaskInput {
                    project_id: None,
                    list_id,
                    parent_id: opt_str(args, "parent_id"),
                    title: opt_str(args, "title"),
                    description: opt_str(args, "description"),
                    status: status_lifecycle,
                    kind: opt_str(args, "kind"),
                    workflow_status,
                    handler: opt_str(args, "handler"),
                    note: opt_str(args, "note"),
                    completed: args.get("completed").and_then(Value::as_bool),
                    finish_status: opt_str(args, "finish_status"),
                    priority: opt_str(args, "priority"),
                    owner: opt_str(args, "owner"),
                    participants: args
                        .get("participants")
                        .map(|_| opt_str_vec(args, "participants")),
                    start_date: opt_str(args, "start_date"),
                    due_date: opt_str(args, "due_date"),
                    plan_hours: args.get("plan_hours").and_then(Value::as_f64),
                    actual_hours: args.get("actual_hours").and_then(Value::as_f64),
                    progress: args
                        .get("progress")
                        .and_then(Value::as_i64)
                        .map(|n| n.clamp(0, 100) as i32),
                    tags: args.get("tags").map(|_| opt_str_vec(args, "tags")),
                    custom_values: args.get("custom_values").and_then(|v| {
                        serde_json::from_value::<BTreeMap<String, Value>>(v.clone()).ok()
                    }),
                    cover_file: opt_str(args, "cover_file"),
                    linked_agent_id: opt_str(args, "linked_agent_id"),
                    linked_session_id: opt_str(args, "linked_session_id"),
                    actor: Some(actor.clone()),
                    board_reopen: args
                        .get("board_reopen")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    // #72 裁决⑤：智能体内部降级调用须显式传 allow_demote=true，
                    // 否则会静默撞写侧活跃态降级闸门（返回 400 + update_skipped_stale
                    // 审计留痕），且拒绝前必须先实时复核任务状态。
                    allow_demote: args
                        .get("allow_demote")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                };
                let prev_completed = self
                    .engine
                    .store
                    .get_task_detail(&task_id)
                    .map(|d| d.task.completed)
                    .unwrap_or(false);
                match self.engine.store.update_task(&task_id, input) {
                    Ok(task) => {
                        let distill_triggered = if !prev_completed && task.completed {
                            super::spawn_task_completion_distill(
                                &self.engine,
                                &task,
                                Some(&ctx.agent.id),
                                Some(&ctx.session_id),
                            )
                        } else {
                            false
                        };
                        self.engine.notify_autonomy(&task, &actor, true);
                        ok_json(json!({
                            "ok": true,
                            "task": task,
                            "distill_triggered": distill_triggered,
                        }))
                    }
                    Err(e) => ToolOutput::err(e),
                }
            }
            "relate" => {
                let Some(task_id) = opt_str(args, "task_id") else {
                    return ToolOutput::err("action='relate' requires 'task_id'");
                };
                let Some(relate_action) = opt_str(args, "relate_action") else {
                    return ToolOutput::err(
                        "action='relate' requires 'relate_action' (duplicate|block|unblock|done|reopen|comment)",
                    );
                };
                let related_seq = args.get("related_seq").and_then(Value::as_i64);
                let note = opt_str(args, "note");
                match self.engine.store.relate_task(
                    &task_id,
                    &relate_action,
                    related_seq,
                    note.as_deref(),
                    Some(&actor),
                ) {
                    Ok(Some(task)) => {
                        if task.completed {
                            let _ = super::spawn_task_completion_distill(
                                &self.engine,
                                &task,
                                Some(&ctx.agent.id),
                                Some(&ctx.session_id),
                            );
                        }
                        self.engine.notify_autonomy(&task, &actor, true);
                        ok_json(json!({ "ok": true, "task": task }))
                    }
                    Ok(None) => ToolOutput::err(format!("task '{task_id}' not found")),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "delete" => {
                let Some(task_id) = opt_str(args, "task_id") else {
                    return ToolOutput::err("action='delete' requires 'task_id'");
                };
                let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
                match self.engine.store.delete_task(&task_id, force) {
                    Ok(()) => ok_json(json!({ "ok": true, "deleted_task_id": task_id })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "batch_update" => {
                let pid = match self.resolve_project_id(ctx, args) {
                    Ok(id) => id,
                    Err(e) => return ToolOutput::err(e),
                };
                let task_ids = opt_str_vec(args, "task_ids");
                let Some(batch_action) = opt_str(args, "batch_action") else {
                    return ToolOutput::err(
                        "action='batch_update' requires 'batch_action' (move|complete|uncomplete|priority|owner|tag|archive|recycle|restore|delete)",
                    );
                };
                if task_ids.is_empty() {
                    return ToolOutput::err("action='batch_update' requires non-empty 'task_ids'");
                }
                let is_complete_batch = batch_action.eq_ignore_ascii_case("complete");
                let input = BatchTasksInput {
                    task_ids: task_ids.clone(),
                    action: batch_action,
                    target_list_id: opt_str(args, "target_list_id")
                        .or_else(|| opt_str(args, "list_id")),
                    priority: opt_str(args, "priority"),
                    owner: opt_str(args, "owner"),
                    tag_id: opt_str(args, "tag_id"),
                    actor: Some(actor.clone()),
                    // #72 裁决①：批量移动与拖拽同口径接入降级闸门，工具层透传 opt-in。
                    allow_demote: args
                        .get("allow_demote")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                };
                let should_notify = matches!(
                    input.action.trim().to_ascii_lowercase().as_str(),
                    "complete" | "uncomplete" | "move"
                );
                match self.engine.store.batch_tasks(&pid, input) {
                    Ok(affected) => {
                        let mut distill_triggered = false;
                        if is_complete_batch && affected > 0 {
                            if let Some(first_tid) = task_ids.first() {
                                if let Ok(detail) = self.engine.store.get_task_detail(first_tid) {
                                    distill_triggered = super::spawn_task_completion_distill(
                                        &self.engine,
                                        &detail.task,
                                        Some(&ctx.agent.id),
                                        Some(&ctx.session_id),
                                    );
                                }
                            }
                        }
                        if should_notify && affected > 0 {
                            for tid in &task_ids {
                                if let Ok(detail) = self.engine.store.get_task_detail(tid) {
                                    self.engine.notify_autonomy(&detail.task, &actor, false);
                                }
                            }
                        }
                        ok_json(json!({
                            "ok": true,
                            "affected": affected,
                            "distill_triggered": distill_triggered,
                        }))
                    }
                    Err(e) => ToolOutput::err(e),
                }
            }
            "reorder" => {
                let pid = match self.resolve_project_id(ctx, args) {
                    Ok(id) => id,
                    Err(e) => return ToolOutput::err(e),
                };
                let Some(list_id) = opt_str(args, "list_id") else {
                    return ToolOutput::err("action='reorder' requires 'list_id'");
                };
                let task_ids = opt_str_vec(args, "task_ids");
                let allow_demote = args
                    .get("allow_demote")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match self.engine.store.reorder_tasks(
                    &pid,
                    &list_id,
                    &task_ids,
                    &actor,
                    allow_demote,
                ) {
                    Ok(changed) => {
                        for task in &changed {
                            if task.completed {
                                let _ = super::spawn_task_completion_distill(
                                    &self.engine,
                                    task,
                                    Some(&ctx.agent.id),
                                    Some(&ctx.session_id),
                                );
                            }
                            self.engine.notify_autonomy(task, &actor, false);
                        }
                        ok_json(
                            json!({ "ok": true, "list_id": list_id, "count": task_ids.len(), "tasks": changed }),
                        )
                    }
                    Err(e) => ToolOutput::err(e),
                }
            }
            "add_comment" => {
                let Some(task_id) = opt_str(args, "task_id") else {
                    return ToolOutput::err("action='add_comment' requires 'task_id'");
                };
                let Some(content) = opt_str(args, "content") else {
                    return ToolOutput::err("action='add_comment' requires 'content'");
                };
                match self.engine.store.add_comment(&task_id, &actor, &content) {
                    Ok(comment) => ok_json(json!({ "ok": true, "comment": comment })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "add_link" => {
                let pid = match self.resolve_project_id(ctx, args) {
                    Ok(id) => id,
                    Err(e) => return ToolOutput::err(e),
                };
                let Some(src) = opt_str(args, "source_task_id") else {
                    return ToolOutput::err("action='add_link' requires 'source_task_id'");
                };
                let Some(dst) = opt_str(args, "target_task_id") else {
                    return ToolOutput::err("action='add_link' requires 'target_task_id'");
                };
                let link_type = opt_str(args, "link_type").unwrap_or_else(|| "FS".to_owned());
                match self.engine.store.add_link(&pid, &src, &dst, &link_type) {
                    Ok(link) => ok_json(json!({ "ok": true, "link": link })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "delete_link" => {
                let Some(link_id) = opt_str(args, "link_id") else {
                    return ToolOutput::err("action='delete_link' requires 'link_id'");
                };
                match self.engine.store.delete_link(&link_id) {
                    Ok(()) => ok_json(json!({ "ok": true, "deleted_link_id": link_id })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "convert_to_subtask" => {
                let Some(task_id) = opt_str(args, "task_id") else {
                    return ToolOutput::err("action='convert_to_subtask' requires 'task_id'");
                };
                let parent_id = opt_str(args, "parent_id");
                match self
                    .engine
                    .store
                    .convert_task(&task_id, parent_id.as_deref())
                {
                    Ok(task) => ok_json(json!({ "ok": true, "task": task })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            other => ToolOutput::err(format!("unsupported project_task action: '{other}'")),
        }
    }

    fn exec_workspace(&self, ctx: &ToolContext, args: &Value) -> ToolOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("list");
        let pid = match self.resolve_project_id(ctx, args) {
            Ok(id) => id,
            Err(e) => return ToolOutput::err(e),
        };
        let (root, _) = match resolve_project_root_path(&self.engine, &pid) {
            Ok(p) => p,
            Err(e) => return ToolOutput::err(e),
        };

        match action {
            "list" => {
                let rel = opt_str(args, "path").unwrap_or_default();
                let (target, _) = match resolve_safe_subpath(&root, &rel) {
                    Ok(p) => p,
                    Err(e) => return ToolOutput::err(e),
                };
                let mut entries = Vec::new();
                if let Ok(rd) = std::fs::read_dir(&target) {
                    let mut items: Vec<_> = rd.flatten().collect();
                    items.sort_by_key(|e| e.file_name());
                    for entry in items.into_iter().take(200) {
                        let name = entry.file_name().to_string_lossy().to_string();
                        if matches!(name.as_str(), ".git" | "node_modules" | "target") {
                            continue;
                        }
                        let meta = entry.metadata().ok();
                        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
                        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                        entries.push(json!({
                            "name": name,
                            "is_dir": is_dir,
                            "size": size,
                        }));
                    }
                }
                ok_json(json!({
                    "project_id": pid,
                    "root": root.display().to_string(),
                    "path": rel,
                    "entries": entries,
                }))
            }
            "git_status" => {
                let repos = inspect_git_repos(&root);
                ok_json(json!({
                    "project_id": pid,
                    "root": root.display().to_string(),
                    "repos": repos,
                }))
            }
            "mkdir" => {
                let Some(rel) = opt_str(args, "path") else {
                    return ToolOutput::err("action='mkdir' requires 'path'");
                };
                let (target, _) = match resolve_safe_subpath(&root, &rel) {
                    Ok(p) => p,
                    Err(e) => return ToolOutput::err(e),
                };
                if let Err(e) = std::fs::create_dir_all(&target) {
                    return ToolOutput::err(format!("创建目录失败: {e}"));
                }
                ok_json(json!({ "ok": true, "path": rel }))
            }
            "write_file" => {
                let Some(rel) = opt_str(args, "path") else {
                    return ToolOutput::err("action='write_file' requires 'path'");
                };
                let content = args.get("content").and_then(Value::as_str).unwrap_or("");
                let (target, _) = match resolve_safe_subpath(&root, &rel) {
                    Ok(p) => p,
                    Err(e) => return ToolOutput::err(e),
                };
                if let Some(parent) = target.parent() {
                    if let Err(e) = std::fs::create_dir_all(parent) {
                        return ToolOutput::err(format!("创建父目录失败: {e}"));
                    }
                }
                if let Err(e) = std::fs::write(&target, content) {
                    return ToolOutput::err(format!("写入文件失败: {e}"));
                }
                ok_json(json!({ "ok": true, "path": rel, "bytes": content.len() }))
            }
            other => ToolOutput::err(format!("unsupported project_workspace action: '{other}'")),
        }
    }

    async fn exec_equip(&self, ctx: &ToolContext, args: &Value) -> ToolOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("discover");

        match action {
            "discover" => {
                let Some(runtime) = self.engine.runtime.as_ref() else {
                    return ToolOutput::err("项目引擎未挂载智能体运行时");
                };
                let query = opt_str(args, "query").map(|s| s.to_ascii_lowercase());
                let matches_q = |haystack: &str| {
                    query
                        .as_deref()
                        .is_none_or(|q| haystack.to_ascii_lowercase().contains(q))
                };
                let global_skills: Vec<Value> = runtime
                    .capabilities()
                    .list_global_skills()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|s| matches_q(&format!("{} {} {}", s.id, s.name, s.description)))
                    .take(40)
                    .map(|s| {
                        json!({
                            "id": s.id,
                            "name": s.name,
                            "description": s.description,
                        })
                    })
                    .collect();
                let plugin_skills: Vec<Value> = runtime
                    .capabilities()
                    .list_plugin_skills()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|s| matches_q(&format!("{} {} {}", s.id, s.name, s.description)))
                    .take(40)
                    .map(|s| {
                        json!({
                            "id": s.id,
                            "name": s.name,
                            "description": s.description,
                        })
                    })
                    .collect();
                let current = runtime
                    .agents()
                    .get(&ctx.agent.id)
                    .unwrap_or_else(|_| ctx.agent.clone());
                ok_json(json!({
                    "agent_id": current.id,
                    "equipped": {
                        "extra_skills": current.extra_skills,
                        "plugins": current.plugins,
                    },
                    "available_global_skills": global_skills,
                    "available_plugin_skills": plugin_skills,
                }))
            }
            "equip" | "unequip" => {
                let Some(runtime) = self.engine.runtime.as_ref() else {
                    return ToolOutput::err("项目引擎未挂载智能体运行时");
                };
                let mut agent = match runtime.agents().get(&ctx.agent.id) {
                    Ok(a) => a,
                    Err(e) => return ToolOutput::err(format!("加载智能体配置失败: {e}")),
                };
                let skills = opt_str_vec(args, "extra_skills");
                let plugins = opt_str_vec(args, "plugins");
                if skills.is_empty() && plugins.is_empty() {
                    return ToolOutput::err("请至少传入 extra_skills 或 plugins 之一");
                }
                if action == "equip" {
                    for s in skills {
                        if !agent.extra_skills.contains(&s) {
                            agent.extra_skills.push(s);
                        }
                    }
                    for pl in plugins {
                        if !agent.plugins.contains(&pl) {
                            agent.plugins.push(pl);
                        }
                    }
                } else {
                    agent.extra_skills.retain(|s| !skills.contains(s));
                    agent.plugins.retain(|pl| !plugins.contains(pl));
                }
                agent.updated_at = chrono::Utc::now();
                if let Err(e) = runtime.agents().save(&agent) {
                    return ToolOutput::err(format!("保存智能体装备配置失败: {e}"));
                }
                ok_json(json!({
                    "ok": true,
                    "action": action,
                    "agent_id": agent.id,
                    "equipped": {
                        "extra_skills": agent.extra_skills,
                        "plugins": agent.plugins,
                    }
                }))
            }
            "write_sop" => {
                let pid = match self.resolve_project_id(ctx, args) {
                    Ok(id) => id,
                    Err(e) => return ToolOutput::err(e),
                };
                let snap = match self.engine.store.get_snapshot(&pid, true) {
                    Ok(s) => s,
                    Err(e) => return ToolOutput::err(e),
                };
                let slug = derive_project_slug(&snap.project);
                let Some(title) = opt_str(args, "title") else {
                    return ToolOutput::err("action='write_sop' requires 'title'");
                };
                let Some(content) = opt_str(args, "content") else {
                    return ToolOutput::err("action='write_sop' requires 'content'");
                };
                let trigger = opt_str(args, "trigger");
                let load_policy = match opt_str(args, "load").as_deref() {
                    Some("auto") => "auto",
                    Some("on_demand") | Some("manual") => "on_demand",
                    _ => "always",
                };
                let raw_id = opt_str(args, "sop_id").unwrap_or_else(|| title.clone());
                let sop_slug: String = raw_id
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() {
                            c.to_ascii_lowercase()
                        } else if c == '-' || c == '_' || c.is_whitespace() {
                            '-'
                        } else {
                            '-'
                        }
                    })
                    .collect::<String>()
                    .split('-')
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("-");
                let clean_id = if sop_slug.is_empty() {
                    format!("sop-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
                } else {
                    let base: String = sop_slug.chars().take(48).collect();
                    if base.starts_with("sop-") {
                        base
                    } else {
                        format!("sop-{base}")
                    }
                };
                let body_markdown = match trigger {
                    Some(trig) => format!(
                        "## 触发场景\n{trig}\n\n## 核心铁律 / 解决做法\n{}",
                        content.trim()
                    ),
                    None => content.trim().to_owned(),
                };

                // Prefer synchronous upsert through ExperienceService so the SOP is written atomically
                // to `_ai/experiences/projects/<slug>/<id>.md` AND immediately indexed into SQLite/FTS5/vectors.
                if let Some(ref experiences) = self.engine.experiences {
                    let req = crate::library::experiences::UpsertExperienceReq {
                        id: Some(clean_id.clone()),
                        title: title.clone(),
                        kind: Some("playbook".to_owned()),
                        status: Some("verified".to_owned()),
                        load: Some(load_policy.to_owned()),
                        projects: vec![slug.clone()],
                        skills: Vec::new(),
                        agents: Vec::new(),
                        devices: Vec::new(),
                        tags: vec!["project-sop".to_owned()],
                        priority: Some(85),
                        source_session: Some(format!("{}/{}", ctx.agent.id, ctx.session_id)),
                        body_markdown: body_markdown.clone(),
                    };
                    match experiences.upsert(req).await {
                        Ok(card) => {
                            if load_policy == "always" {
                                let _ = experiences.enforce_project_always_cap(&slug, 3);
                            }
                            return ok_json(json!({
                                "ok": true,
                                "indexed": true,
                                "sop_id": card.id,
                                "load": card.load,
                                "project_slug": slug,
                                "sop_file": card.rel_path,
                                "title": card.title,
                                "solution_brief": card.solution_brief,
                            }));
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "write_sop immediate experience upsert failed, falling back to direct markdown write");
                        }
                    }
                }

                let filename = format!("{clean_id}.md");
                let sop_dir = self
                    .engine
                    .workspace_root
                    .join("_ai")
                    .join("experiences")
                    .join("projects")
                    .join(&slug);
                if let Err(e) = std::fs::create_dir_all(&sop_dir) {
                    return ToolOutput::err(format!("创建 SOP 目录失败: {e}"));
                }
                let file_path = sop_dir.join(&filename);
                let doc = format!(
                    "---\nid: {id}\ntitle: {title}\nkind: playbook\nstatus: verified\nload: {load}\nprojects: [{slug}]\ntags: [project-sop]\npriority: 85\nauthor: {author}\nupdated_at: {now}\n---\n\n# {title}\n\n{content}\n",
                    id = clean_id,
                    slug = slug,
                    title = title,
                    load = load_policy,
                    author = ctx.agent.id,
                    now = chrono::Utc::now().to_rfc3339(),
                    content = body_markdown,
                );
                if let Err(e) = std::fs::write(&file_path, doc.as_bytes()) {
                    return ToolOutput::err(format!("写入 SOP 文件失败: {e}"));
                }
                ok_json(json!({
                    "ok": true,
                    "indexed": false,
                    "sop_id": clean_id,
                    "load": load_policy,
                    "project_slug": slug,
                    "sop_file": format!("_ai/experiences/projects/{slug}/{filename}"),
                    "title": title,
                }))
            }
            "list_sops" => {
                let pid = match self.resolve_project_id(ctx, args) {
                    Ok(id) => id,
                    Err(e) => return ToolOutput::err(e),
                };
                let snap = match self.engine.store.get_snapshot(&pid, true) {
                    Ok(s) => s,
                    Err(e) => return ToolOutput::err(e),
                };
                let slug = derive_project_slug(&snap.project);
                let sop_dir = self
                    .engine
                    .workspace_root
                    .join("_ai")
                    .join("experiences")
                    .join("projects")
                    .join(&slug);
                let mut items = Vec::new();
                if let Ok(rd) = std::fs::read_dir(&sop_dir) {
                    let mut files: Vec<_> = rd.flatten().collect();
                    files.sort_by_key(|e| e.file_name());
                    for entry in files {
                        let name = entry.file_name().to_string_lossy().to_string();
                        if !name.ends_with(".md") {
                            continue;
                        }
                        let preview = std::fs::read_to_string(entry.path())
                            .ok()
                            .map(|s| s.lines().take(12).collect::<Vec<_>>().join("\n"))
                            .unwrap_or_default();
                        items.push(json!({
                            "name": name,
                            "path": format!("_ai/experiences/projects/{slug}/{name}"),
                            "preview": preview,
                        }));
                    }
                }
                ok_json(json!({
                    "project_slug": slug,
                    "sops": items,
                }))
            }
            other => ToolOutput::err(format!("unsupported project_equip action: '{other}'")),
        }
    }

    fn exec_testcase(&self, ctx: &ToolContext, args: &Value) -> ToolOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("overview");
        let pid = match self.resolve_project_id(ctx, args) {
            Ok(id) => id,
            Err(e) => return ToolOutput::err(e),
        };
        let actor = ctx.agent.display_name().to_owned();

        match action {
            "overview" => {
                let include_archived = args
                    .get("include_archived")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match self.engine.store.get_test_overview(&pid, include_archived) {
                    Ok(ov) => ok_json(json!(ov)),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "create_case" => {
                let Some(title) = opt_str(args, "title") else {
                    return ToolOutput::err("action='create_case' requires 'title'");
                };
                let steps = args
                    .get("steps")
                    .and_then(|v| serde_json::from_value::<Vec<TestCaseStep>>(v.clone()).ok())
                    .unwrap_or_default();
                let input = CreateTestCaseInput {
                    module: opt_str(args, "module").unwrap_or_default(),
                    title,
                    priority: opt_str(args, "priority").unwrap_or_else(|| "P1".to_owned()),
                    case_type: opt_str(args, "case_type")
                        .unwrap_or_else(|| "functional".to_owned()),
                    automation: opt_str(args, "automation").unwrap_or_else(|| "manual".to_owned()),
                    automation_cmd: opt_str(args, "automation_cmd").unwrap_or_default(),
                    preconditions: opt_str(args, "preconditions").unwrap_or_default(),
                    steps,
                    tags: opt_str_vec(args, "tags"),
                    linked_task_id: opt_str(args, "linked_task_id").unwrap_or_default(),
                    created_by: actor,
                };
                match self.engine.store.create_test_case(&pid, input) {
                    Ok(tc) => ok_json(json!({ "ok": true, "case": tc })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "batch_create" => {
                let Some(arr) = args.get("cases") else {
                    return ToolOutput::err("action='batch_create' requires 'cases' array");
                };
                let parsed: Vec<CreateTestCaseInput> = match serde_json::from_value(arr.clone()) {
                    Ok(v) => v,
                    Err(e) => return ToolOutput::err(format!("invalid 'cases' array: {e}")),
                };
                match self
                    .engine
                    .store
                    .batch_create_test_cases(&pid, parsed, &actor)
                {
                    Ok(created) => ok_json(json!({
                        "ok": true,
                        "count": created.len(),
                        "cases": created,
                    })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "update_case" => {
                let Some(case_id) = opt_str(args, "case_id") else {
                    return ToolOutput::err("action='update_case' requires 'case_id'");
                };
                let steps = args
                    .get("steps")
                    .and_then(|v| serde_json::from_value::<Vec<TestCaseStep>>(v.clone()).ok());
                let tags = args.get("tags").map(|_| opt_str_vec(args, "tags"));
                let input = UpdateTestCaseInput {
                    module: opt_str(args, "module"),
                    title: opt_str(args, "title"),
                    priority: opt_str(args, "priority"),
                    case_type: opt_str(args, "case_type"),
                    automation: opt_str(args, "automation"),
                    automation_cmd: args
                        .get("automation_cmd")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    preconditions: args
                        .get("preconditions")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    steps,
                    tags,
                    linked_task_id: args
                        .get("linked_task_id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    last_status: opt_str(args, "last_status"),
                    status: opt_str(args, "status"),
                    sort_order: args.get("sort_order").and_then(Value::as_i64),
                };
                match self.engine.store.update_test_case(&pid, &case_id, input) {
                    Ok(tc) => ok_json(json!({ "ok": true, "case": tc })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "delete_case" => {
                let Some(case_id) = opt_str(args, "case_id") else {
                    return ToolOutput::err("action='delete_case' requires 'case_id'");
                };
                let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
                match self
                    .engine
                    .store
                    .delete_test_case(&pid, &case_id, force, &actor)
                {
                    Ok(()) => ok_json(json!({ "ok": true, "case_id": case_id })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "create_run" => {
                let Some(name) = opt_str(args, "name") else {
                    return ToolOutput::err("action='create_run' requires 'name'");
                };
                let input = CreateTestRunInput {
                    name,
                    description: opt_str(args, "description").unwrap_or_default(),
                    environment: opt_str(args, "environment").unwrap_or_else(|| "dev".to_owned()),
                    owner: opt_str(args, "owner").unwrap_or(actor),
                    case_ids: opt_str_vec(args, "case_ids"),
                    module: opt_str(args, "module"),
                    priorities: opt_str_vec(args, "priorities"),
                    only_failed_or_untested: args
                        .get("only_failed_or_untested")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                };
                match self.engine.store.create_test_run(&pid, input) {
                    Ok(detail) => ok_json(json!({ "ok": true, "run_detail": detail })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "run_detail" => {
                let Some(run_id) = opt_str(args, "run_id") else {
                    return ToolOutput::err("action='run_detail' requires 'run_id'");
                };
                match self.engine.store.get_test_run_detail(&pid, &run_id) {
                    Ok(detail) => ok_json(json!(detail)),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "record_result" => {
                let Some(run_id) = opt_str(args, "run_id") else {
                    return ToolOutput::err("action='record_result' requires 'run_id'");
                };
                let Some(case_id) = opt_str(args, "case_id") else {
                    return ToolOutput::err("action='record_result' requires 'case_id'");
                };
                let Some(result) = opt_str(args, "result") else {
                    return ToolOutput::err("action='record_result' requires 'result'");
                };
                let input = RecordRunItemInput {
                    result,
                    actual_result: opt_str(args, "actual_result"),
                    evidence: opt_str(args, "evidence"),
                    executed_by: Some(actor),
                    bug_task_id: opt_str(args, "bug_task_id"),
                };
                match self
                    .engine
                    .store
                    .record_test_run_item(&pid, &run_id, &case_id, input)
                {
                    Ok(item) => ok_json(json!({ "ok": true, "item": item })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "create_bug" => {
                let Some(case_id) = opt_str(args, "case_id") else {
                    return ToolOutput::err("action='create_bug' requires 'case_id'");
                };
                let run_id = opt_str(args, "run_id");
                let actual = opt_str(args, "actual_result");
                let evidence = opt_str(args, "evidence");
                match self.engine.store.create_bug_from_test_case(
                    &pid,
                    &case_id,
                    run_id.as_deref(),
                    actual.as_deref(),
                    evidence.as_deref(),
                    &actor,
                ) {
                    Ok(task) => {
                        self.engine.notify_autonomy(&task, &actor, false);
                        ok_json(json!({ "ok": true, "bug_task": task }))
                    }
                    Err(e) => ToolOutput::err(e),
                }
            }
            "complete_run" => {
                let Some(run_id) = opt_str(args, "run_id") else {
                    return ToolOutput::err("action='complete_run' requires 'run_id'");
                };
                match self.engine.store.update_test_run(
                    &pid,
                    &run_id,
                    UpdateTestRunInput {
                        status: Some("completed".to_owned()),
                        ..Default::default()
                    },
                ) {
                    Ok(run) => ok_json(json!({ "ok": true, "run": run })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            "export" => {
                let fmt = opt_str(args, "format").unwrap_or_else(|| "markdown".to_owned());
                match self.engine.store.export_test_cases(&pid, &fmt) {
                    Ok(data) => ok_json(json!({ "format": fmt, "data": data })),
                    Err(e) => ToolOutput::err(e),
                }
            }
            other => ToolOutput::err(format!("unsupported project_testcase action: '{other}'")),
        }
    }
}

#[async_trait]
impl ToolProvider for ProjectToolProvider {
    fn id(&self) -> &str {
        "astmora-project-owner"
    }

    fn tools_for_session(&self, _agent: &AgentConfig, kind: SessionKind) -> Vec<ToolDefinition> {
        if matches!(
            kind,
            SessionKind::Compact | SessionKind::Fork | SessionKind::Review
        ) {
            return Vec::new();
        }
        vec![
            ToolDefinition {
                name: "project_overview".into(),
                description: "Read project board snapshot, list projects, task detail, analytics, or activities (defaults to bound project).".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["snapshot", "list_projects", "task_detail", "analytics", "activities"], "default": "snapshot" },
                        "project_id": { "type": "string" },
                        "task_id": { "type": "string" },
                        "list_id": { "type": "string" },
                        "only_open": { "type": "boolean" },
                        "include_inactive": { "type": "boolean" },
                        "limit": { "type": "integer" }
                    }
                }),
            },
            ToolDefinition {
                name: "project_board".into(),
                description: "Update project metadata/tags/fields/statuses and manage board lists.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["update_project", "create_list", "update_list", "delete_list", "reorder_lists"] },
                        "project_id": { "type": "string" },
                        "name": { "type": "string" },
                        "description": { "type": "string" },
                        "status": { "type": "string", "enum": ["active", "archived", "recycle"] },
                        "workspace_dir": { "type": "string" },
                        "git_url": { "type": "string", "description": "Optional Git repository URL (https/http/ssh/SCP format)" },
                        "cover": { "type": "string" },
                        "finish_type": { "type": "string", "enum": ["taskCheck", "taskStatus", "taskBug", "custom"] },
                        "tags": { "type": "array", "items": { "type": "object" } },
                        "custom_fields": { "type": "array", "items": { "type": "object" } },
                        "custom_statuses": { "type": "array", "items": { "type": "object" } },
                        "custom_props": { "type": "array", "items": { "type": "object" } },
                        "list_id": { "type": "string" },
                        "color": { "type": "string" },
                        "workflow_stage": { "type": "string", "enum": ["backlog", "open", "handling", "reviewing", "done"] },
                        "collapsed": { "type": "boolean" },
                        "force": { "type": "boolean" },
                        "list_ids": { "type": "array", "items": { "type": "string" } }
                    },
                    "required": ["action"]
                }),
            },
            ToolDefinition {
                name: "project_task".into(),
                description: "List/get/create/update/relate/delete/reorder/batch tasks & subtasks, add comments, or manage dependencies.".into(),
                parameters: {
                    let mut props = serde_json::Map::new();
                    if let Value::Object(m) = json!({
                        "action": { "type": "string", "enum": ["list", "get", "create", "update", "relate", "delete", "batch_update", "reorder", "add_comment", "add_link", "delete_link", "convert_to_subtask"] },
                        "project_id": { "type": "string" },
                        "project": { "type": "string", "description": "Optional project slug or name filter" },
                        "task_id": { "type": "string", "description": "Task ID (task_xxx) or #seq / seq number" },
                        "list_id": { "type": "string" },
                        "list_name": { "type": "string" },
                        "parent_id": { "type": "string" },
                        "title": { "type": "string" },
                        "description": { "type": "string" },
                        "kind": { "type": "string", "enum": ["task", "feature", "problem", "bug", "improvement", "ux", "tech"] },
                        "workflow_status": { "type": "string", "enum": ["backlog", "open", "handling", "reviewing", "blocked", "duplicate", "done", "fixed", "dismissed", "closed"] },
                        "handler": { "type": "string" },
                        "source": { "type": "string" },
                        "note": { "type": "string" },
                        "board_reopen": { "type": "boolean" },
                        "allow_demote": { "type": "boolean", "description": "写侧降级复核闸门 opt-in（update/batch move/reorder 通用，#72 裁决①）：把 handling/review 任务降级回 open/backlog/blocked 前（含拖拽换列与批量移动）须先 project_task(get) 实时复核，确认后显式传 true" },
                        "relate_action": { "type": "string", "enum": ["duplicate", "block", "unblock", "done", "fixed", "close", "reopen", "comment"] },
                        "related_seq": { "type": "integer" }
                    }) {
                        props.extend(m);
                    }
                    if let Value::Object(m) = json!({
                        "status": { "type": "string" },
                        "completed": { "type": "boolean" },
                        "finish_status": { "type": "string" },
                        "priority": { "type": "string", "enum": ["urgent", "high", "normal", "low"] },
                        "owner": { "type": "string" },
                        "participants": { "type": "array", "items": { "type": "string" } },
                        "start_date": { "type": "string" },
                        "due_date": { "type": "string" },
                        "plan_hours": { "type": "number" },
                        "actual_hours": { "type": "number" },
                        "progress": { "type": "integer", "minimum": 0, "maximum": 100 },
                        "tags": { "type": "array", "items": { "type": "string" } },
                        "custom_values": { "type": "object" },
                        "linked_agent_id": { "type": "string" },
                        "linked_session_id": { "type": "string" },
                        "include_subtasks": { "type": "boolean" },
                        "limit": { "type": "integer" },
                        "task_ids": { "type": "array", "items": { "type": "string" } },
                        "batch_action": { "type": "string" },
                        "target_list_id": { "type": "string" },
                        "tag_id": { "type": "string" },
                        "content": { "type": "string" },
                        "source_task_id": { "type": "string" },
                        "target_task_id": { "type": "string" },
                        "link_type": { "type": "string", "enum": ["FS", "SS", "FF", "SF"] },
                        "link_id": { "type": "string" },
                        "force": { "type": "boolean" }
                    }) {
                        props.extend(m);
                    }
                    json!({
                        "type": "object",
                        "properties": Value::Object(props),
                        "required": ["action"]
                    })
                },
            },
            ToolDefinition {
                name: "project_workspace".into(),
                description: "List project dir, inspect Git repos/branches, mkdir, or write project docs.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["list", "git_status", "mkdir", "write_file"], "default": "list" },
                        "project_id": { "type": "string" },
                        "path": { "type": "string" },
                        "content": { "type": "string" }
                    },
                    "required": ["action"]
                }),
            },
            ToolDefinition {
                name: "project_equip".into(),
                description: "Discover/equip/unequip skills/plugins on yourself, or write/list project SOPs.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["discover", "equip", "unequip", "write_sop", "list_sops"], "default": "discover" },
                        "project_id": { "type": "string" },
                        "query": { "type": "string" },
                        "extra_skills": { "type": "array", "items": { "type": "string" } },
                        "plugins": { "type": "array", "items": { "type": "string" } },
                        "sop_id": { "type": "string" },
                        "title": { "type": "string" },
                        "trigger": { "type": "string", "description": "When this SOP applies (build/test/deploy/debug trigger conditions)." },
                        "load": { "type": "string", "enum": ["always", "auto", "on_demand"], "default": "always", "description": "'always' auto-injects concise iron rules into Round-0 context for this project; 'auto' recalls on semantic/error match." },
                        "content": { "type": "string" }
                    },
                    "required": ["action"]
                }),
            },
            ToolDefinition {
                name: "project_testcase".into(),
                description: "Manage project test cases and test runs: overview, create_case, batch_create, update_case, delete_case, create_run, run_detail, record_result, create_bug, complete_run, export.".into(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["overview", "create_case", "batch_create", "update_case", "delete_case", "create_run", "run_detail", "record_result", "create_bug", "complete_run", "export"],
                            "default": "overview"
                        },
                        "project_id": { "type": "string" },
                        "case_id": { "type": "string", "description": "Test case ID or code (e.g. 'TC-1')" },
                        "run_id": { "type": "string" },
                        "module": { "type": "string", "description": "Module path, e.g. '交易结算/储值'" },
                        "title": { "type": "string" },
                        "priority": { "type": "string", "enum": ["P0", "P1", "P2", "P3"] },
                        "case_type": { "type": "string", "enum": ["functional", "api", "e2e", "unit", "security", "performance"] },
                        "automation": { "type": "string", "enum": ["manual", "agent", "command"] },
                        "automation_cmd": { "type": "string" },
                        "preconditions": { "type": "string" },
                        "steps": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "step": { "type": "string" },
                                    "expected": { "type": "string" }
                                },
                                "required": ["step"]
                            }
                        },
                        "cases": { "type": "array", "items": { "type": "object" } },
                        "tags": { "type": "array", "items": { "type": "string" } },
                        "linked_task_id": { "type": "string" },
                        "name": { "type": "string", "description": "Test run name" },
                        "description": { "type": "string" },
                        "environment": { "type": "string" },
                        "case_ids": { "type": "array", "items": { "type": "string" } },
                        "priorities": { "type": "array", "items": { "type": "string" } },
                        "only_failed_or_untested": { "type": "boolean" },
                        "result": { "type": "string", "enum": ["pending", "passed", "failed", "blocked", "skipped"] },
                        "actual_result": { "type": "string" },
                        "evidence": { "type": "string" },
                        "format": { "type": "string", "enum": ["markdown", "json"] },
                        "force": { "type": "boolean" },
                        "include_archived": { "type": "boolean" }
                    },
                    "required": ["action"]
                }),
            },
        ]
    }

    fn classify_safety(&self, name: &str, arguments: &Value) -> ToolSafetyClass {
        match name {
            "project_overview" => ToolSafetyClass::ReadOnlySpeculative,
            "project_task" => {
                let action = arguments
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if matches!(action, "list" | "get") {
                    ToolSafetyClass::ReadOnlySpeculative
                } else {
                    ToolSafetyClass::ExclusiveSerial
                }
            }
            "project_workspace" => {
                let action = arguments
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("list");
                if matches!(action, "list" | "git_status") {
                    ToolSafetyClass::ReadOnlySpeculative
                } else {
                    ToolSafetyClass::ExclusiveSerial
                }
            }
            "project_equip" => {
                let action = arguments
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("discover");
                if matches!(action, "discover" | "list_sops") {
                    ToolSafetyClass::ReadOnlySpeculative
                } else {
                    ToolSafetyClass::ExclusiveSerial
                }
            }
            "project_testcase" => {
                let action = arguments
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("overview");
                if matches!(action, "overview" | "run_detail" | "export") {
                    ToolSafetyClass::ReadOnlySpeculative
                } else {
                    ToolSafetyClass::ExclusiveSerial
                }
            }
            _ => ToolSafetyClass::ExclusiveSerial,
        }
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
    ) -> Option<ToolOutput> {
        let out = match name {
            "project_overview" => self.exec_overview(ctx, arguments),
            "project_board" => self.exec_board(ctx, arguments),
            "project_task" => self.exec_task(ctx, arguments),
            "project_workspace" => self.exec_workspace(ctx, arguments),
            "project_equip" => self.exec_equip(ctx, arguments).await,
            "project_testcase" => self.exec_testcase(ctx, arguments),
            _ => return None,
        };
        Some(out)
    }
}

fn ok_json(v: Value) -> ToolOutput {
    ToolOutput::ok_json(v)
}

fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn opt_str_vec(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn inspect_git_repos(root: &Path) -> Vec<Value> {
    let mut candidates: Vec<(String, PathBuf)> = Vec::new();
    if root.join(".git").exists() {
        candidates.push((".".to_owned(), root.to_path_buf()));
    }
    if let Ok(rd) = std::fs::read_dir(root) {
        let mut children: Vec<_> = rd.flatten().collect();
        children.sort_by_key(|e| e.file_name());
        for entry in children {
            let p = entry.path();
            if p.is_dir() && p.join(".git").exists() {
                let name = entry.file_name().to_string_lossy().to_string();
                candidates.push((name, p));
            }
        }
    }

    let mut repos = Vec::new();
    for (rel, path) in candidates {
        let branch = git_cmd(&path, &["rev-parse", "--abbrev-ref", "HEAD"]);
        let head = git_cmd(&path, &["log", "-1", "--oneline"]);
        let remote = git_cmd(&path, &["remote", "get-url", "origin"]);
        let dirty_count = git_cmd(&path, &["status", "--porcelain"])
            .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
            .unwrap_or(0);
        repos.push(json!({
            "path": rel,
            "branch": branch.unwrap_or_default(),
            "head": head.unwrap_or_default(),
            "remote": remote.unwrap_or_default(),
            "dirty_files": dirty_count,
        }));
    }
    repos
}

fn git_cmd(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}
