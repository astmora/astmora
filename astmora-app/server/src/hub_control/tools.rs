use std::collections::BTreeMap;

use async_trait::async_trait;
use serde_json::{json, Value};

use astmora_core::{
    domain::{
        is_protected_system_agent_id, parse_run_at, AgentConfig, CreateScheduleRequest, DelayUnit,
        HotSession, ScheduleDelay, ScheduleTarget, SessionKind, TriggerMode, HUB_AGENT_ID,
        MAIN_SESSION_ID,
    },
    llm::ToolDefinition,
    runtime::{
        ApprovalDecision, RiskLevel, ToolContext, ToolExecutionOutput, ToolProvider,
        ToolSafetyClass,
    },
};

use crate::{
    bus::{AttentionLevel, NewNotice, ServiceNoticeLevel},
    plugins::protocol::UpdatePluginConfigRequest,
    projects::{
        owner::{
            provision_project_owner, provision_project_reviewer, ProvisionOwnerOptions,
            ProvisionReviewerOptions,
        },
        router::{create_project_internal, CreateProjectReq},
        CreateGlobalTaskInput, GlobalTaskFilter, UpdateProjectInput, UpdateTaskInput,
    },
};

use super::{
    autonomy::HubAutonomyMode,
    gatekeeper::HubControlService,
    mind,
    store::{HubDecisionKind, HubDecisionRecord, HubDecisionStatus},
};

pub const HUB_CONTROL_TOOL_PROVIDER_ID: &str = "hub_control";

pub(super) struct HubControlToolProvider {
    pub service: HubControlService,
}

#[async_trait]
impl ToolProvider for HubControlToolProvider {
    fn id(&self) -> &str {
        HUB_CONTROL_TOOL_PROVIDER_ID
    }

    fn tools_for_session(&self, agent: &AgentConfig, kind: SessionKind) -> Vec<ToolDefinition> {
        if agent.id != HUB_AGENT_ID || matches!(kind, SessionKind::Review | SessionKind::Compact) {
            return Vec::new();
        }
        vec![
            def_hub_overview(),
            def_hub_manage_experts(),
            def_hub_manage_plugins(),
            def_hub_manage_projects(),
            def_hub_manage_tasks(),
            def_hub_trigger_evolution(),
            def_hub_strategic_mind(),
            def_hub_manage_schedules(),
            def_hub_manage_autonomy(),
            def_hub_decide_choice(),
            def_hub_decide_approval(),
            def_hub_escalate_to_user(),
            def_hub_publish_user_notice(),
        ]
    }

    fn classify_safety(&self, name: &str, _arguments: &Value) -> ToolSafetyClass {
        if name == "hub_overview" {
            ToolSafetyClass::ReadOnlySpeculative
        } else {
            ToolSafetyClass::ExclusiveSerial
        }
    }

    async fn execute(
        &self,
        ctx: &ToolContext,
        name: &str,
        arguments: &Value,
    ) -> Option<ToolExecutionOutput> {
        let handled = matches!(
            name,
            "hub_overview"
                | "hub_manage_experts"
                | "hub_manage_plugins"
                | "hub_manage_projects"
                | "hub_manage_tasks"
                | "hub_trigger_evolution"
                | "hub_strategic_mind"
                | "hub_manage_schedules"
                | "hub_manage_autonomy"
                | "hub_decide_choice"
                | "hub_decide_approval"
                | "hub_escalate_to_user"
                | "hub_publish_user_notice"
        );
        if !handled {
            return None;
        }
        if ctx.agent.id != HUB_AGENT_ID
            || matches!(ctx.session_kind, SessionKind::Review | SessionKind::Compact)
        {
            return Some(ToolExecutionOutput::err(
                "hub_control tools are restricted exclusively to intelligence-hub",
            ));
        }

        let out = match name {
            "hub_overview" => self.exec_overview(arguments).await,
            "hub_manage_experts" => self.exec_manage_experts(arguments).await,
            "hub_manage_plugins" => self.exec_manage_plugins(arguments).await,
            "hub_manage_projects" => self.exec_manage_projects(arguments).await,
            "hub_manage_tasks" => self.exec_manage_tasks(arguments).await,
            "hub_trigger_evolution" => self.exec_trigger_evolution(arguments).await,
            "hub_strategic_mind" => self.exec_strategic_mind(arguments),
            "hub_manage_schedules" => self.exec_manage_schedules(arguments),
            "hub_manage_autonomy" => self.exec_manage_autonomy(arguments).await,
            "hub_decide_choice" => self.exec_decide_choice(arguments),
            "hub_decide_approval" => self.exec_decide_approval(arguments),
            "hub_escalate_to_user" => self.exec_escalate_to_user(arguments),
            "hub_publish_user_notice" => self.exec_publish_user_notice(arguments),
            _ => unreachable!(),
        };
        Some(out)
    }
}

impl HubControlToolProvider {
    async fn exec_overview(&self, args: &Value) -> ToolExecutionOutput {
        let inner = &self.service.0;
        let agents = inner.runtime.agents().list().unwrap_or_default();
        let specialists: Vec<Value> = agents
            .iter()
            .filter(|a| !a.is_hub && !is_protected_system_agent_id(&a.id))
            .map(|a| {
                json!({
                    "id": a.id,
                    "name": a.name,
                    "nickname": a.nickname,
                    "category": a.effective_category(),
                    "model": a.model,
                    "plugins": a.plugins,
                    "review_enabled": a.review_enabled,
                    "trigger": a.trigger,
                    "owned_projects": a.owned_projects,
                })
            })
            .collect();
        let choices = inner.bus.list_choices_with_options(None, None, true, true);
        let approvals = inner.runtime.list_pending_approvals();
        let (plugin_stats, _) = inner.plugins.list_all().await;
        let active_projects = inner
            .projects
            .store
            .list_active_projects()
            .unwrap_or_default();
        let projects_brief: Vec<Value> = active_projects
            .iter()
            .take(20)
            .map(|p| {
                json!({
                    "id": p.id,
                    "name": p.name,
                    "status": p.status,
                    "owner_agent_id": p.owner_agent_id,
                    "reviewer_agent_id": p.reviewer_agent_id,
                })
            })
            .collect();
        let open_tasks = inner
            .projects
            .store
            .list_tasks_global(GlobalTaskFilter {
                workflow_status: Some("active".to_owned()),
                limit: Some(50),
                ..Default::default()
            })
            .unwrap_or_default();
        let autonomy = inner.autonomy.snapshot();
        let devices = inner.devices.list().unwrap_or_default();
        let include_offline = req_bool(args, "include_offline").unwrap_or(false);
        let verbose_triad = req_bool(args, "verbose_triad").unwrap_or(false);
        let (devices_json, devices_offline_count) =
            device_overview_slice(&devices, include_offline);
        let triad_overview_raw = inner.triad.global_overview(None).await.ok();
        let triad_overview: Option<Value> = match triad_overview_raw {
            Some(overview) if !verbose_triad => Some(compact_triad_overview(overview)),
            other => other.map(|o| serde_json::to_value(o).unwrap_or(Value::Null)),
        };
        let sensor = self.service.sense_system();
        let active_schedules = inner
            .runtime
            .schedules()
            .list(None, false, 50)
            .unwrap_or_default();
        let recent_friction = inner
            .runtime
            .archive()
            .list_friction_events(None, None, 20)
            .unwrap_or_default();
        let hub_autonomy = self.service.autonomy_status_snapshot();
        let strategic_mind_files =
            mind::list_mind_files(self.service.workspace_root()).unwrap_or_default();
        let project_autonomy = inner
            .projects
            .store
            .list_project_autonomy_map()
            .unwrap_or_default();

        json_out(json!({
            "ok": true,
            "gatekeeper_policy": self.service.policy(),
            "pending_choices_count": choices.items.len(),
            "pending_choices": choices.items,
            "pending_approvals_count": approvals.len(),
            "pending_approvals": approvals,
            "specialists_count": specialists.len(),
            "specialists": specialists,
            "plugins_summary": plugin_stats,
            "projects_count": active_projects.len(),
            "projects": projects_brief,
            "open_issues_count": open_tasks.len(),
            "autonomy": autonomy,
            "devices_count": devices.len(),
            "devices_online_count": devices.len() - devices_offline_count,
            "devices_offline_count": devices_offline_count,
            "devices": devices_json,
            "triad_overview": triad_overview,
            "llm_health": sensor.llm_health,
            "triad_circuits_open": sensor.open_triad_circuits,
            "active_schedules": active_schedules,
            "recent_friction": recent_friction,
            "hub_autonomy": hub_autonomy,
            "strategic_mind_files": strategic_mind_files,
            "project_autonomy": project_autonomy,
        }))
    }

    async fn exec_manage_experts(&self, args: &Value) -> ToolExecutionOutput {
        let inner = &self.service.0;
        let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
        match action {
            "list" => {
                let agents = match inner.runtime.agents().list() {
                    Ok(v) => v,
                    Err(err) => return ToolExecutionOutput::err(err.to_string()),
                };
                let rows: Vec<Value> = agents
                    .into_iter()
                    .map(|a| {
                        json!({
                            "id": a.id,
                            "name": a.name,
                            "nickname": a.nickname,
                            "is_hub": a.is_hub,
                            "is_protected": is_protected_system_agent_id(&a.id),
                            "category": a.effective_category(),
                            "model": a.model,
                            "device_id": a.device_id,
                            "workspace": a.workspace,
                            "plugins": a.plugins,
                            "review_enabled": a.review_enabled,
                            "trigger": a.trigger,
                            "owned_projects": a.owned_projects,
                        })
                    })
                    .collect();
                json_out(json!({ "ok": true, "experts": rows }))
            }
            "inspect" => {
                let Some(aid) = req_str(args, "agent_id") else {
                    return ToolExecutionOutput::err("missing agent_id");
                };
                let cfg = match inner.runtime.agents().get(aid) {
                    Ok(c) => c,
                    Err(err) => return ToolExecutionOutput::err(err.to_string()),
                };
                let sessions = inner.runtime.sessions().list(aid).unwrap_or_default();
                json_out(json!({ "ok": true, "agent": cfg, "sessions": sessions }))
            }
            "update_config" => {
                let Some(aid) = req_str(args, "agent_id") else {
                    return ToolExecutionOutput::err("missing agent_id");
                };
                let mut cfg = match inner.runtime.agents().get(aid) {
                    Ok(c) => c,
                    Err(err) => return ToolExecutionOutput::err(err.to_string()),
                };
                if let Some(name) = args.get("name").and_then(Value::as_str) {
                    cfg.name = name.trim().to_owned();
                }
                if let Some(nick) = args.get("nickname").and_then(Value::as_str) {
                    cfg.nickname =
                        astmora_core::domain::agent::normalize_agent_nickname(Some(nick));
                }
                if let Some(desc) = args.get("description").and_then(Value::as_str) {
                    cfg.description = desc.trim().to_owned();
                }
                if let Some(model) = args.get("model").and_then(Value::as_str) {
                    let trimmed = model.trim();
                    cfg.model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                }
                if let Some(ws) = args.get("workspace").and_then(Value::as_str) {
                    let trimmed = ws.trim();
                    cfg.workspace = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                }
                if let Some(dev) = args.get("device_id").and_then(Value::as_str) {
                    let trimmed = dev.trim();
                    cfg.device_id = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                }
                if let Some(re) = args.get("review_enabled").and_then(Value::as_bool) {
                    cfg.review_enabled = re;
                }
                if let Some(trig_raw) = args.get("trigger").and_then(Value::as_str) {
                    cfg.trigger = match trig_raw.trim().to_ascii_lowercase().as_str() {
                        "event_only" => TriggerMode::EventOnly,
                        "condition_probe" | "patrol_probe" => TriggerMode::ConditionProbe,
                        "proactive_pulse" | "life_pulse" => TriggerMode::ProactivePulse,
                        other => {
                            return ToolExecutionOutput::err(format!(
                                "invalid trigger mode `{other}` (expected event_only|condition_probe|proactive_pulse)"
                            ));
                        }
                    };
                }
                if let Some(arr) = args.get("owned_projects").and_then(Value::as_array) {
                    let mut next = Vec::new();
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            let trimmed = s.trim();
                            if !trimmed.is_empty() && !next.iter().any(|x| x == trimmed) {
                                next.push(trimmed.to_owned());
                            }
                        }
                    }
                    cfg.owned_projects = next;
                }
                if let Some(arr) = args.get("plugins").and_then(Value::as_array) {
                    cfg.plugins = arr
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .collect();
                }
                cfg.updated_at = chrono::Utc::now();
                if let Err(err) = inner.runtime.agents().save(&cfg) {
                    return ToolExecutionOutput::err(err.to_string());
                }
                json_out(json!({ "ok": true, "agent": cfg }))
            }
            "open_session" => {
                let Some(aid) = req_str(args, "agent_id") else {
                    return ToolExecutionOutput::err("missing agent_id");
                };
                let title = args
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("中枢委派任务");
                let sid = format!("task-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
                let now = chrono::Utc::now();
                let mut sess = HotSession::new_main(aid);
                sess.id = sid.clone();
                sess.kind = SessionKind::Fork;
                sess.parent_session_id = Some(MAIN_SESSION_ID.to_owned());
                sess.goal = Some(title.to_owned());
                sess.created_at = now;
                sess.updated_at = now;
                if let Err(err) = inner.runtime.sessions().create(&sess).await {
                    return ToolExecutionOutput::err(err.to_string());
                }
                json_out(json!({ "ok": true, "agent_id": aid, "session_id": sid }))
            }
            "retire" => {
                let Some(aid) = req_str(args, "agent_id") else {
                    return ToolExecutionOutput::err("missing agent_id");
                };
                if is_protected_system_agent_id(aid) {
                    return ToolExecutionOutput::err(format!(
                        "agent `{aid}` is a protected system officer and cannot be retired"
                    ));
                }
                if let Err(err) = inner.runtime.agents().delete(aid) {
                    return ToolExecutionOutput::err(err.to_string());
                }
                json_out(json!({ "ok": true, "retired": aid }))
            }
            other => {
                ToolExecutionOutput::err(format!("unknown hub_manage_experts action `{other}`"))
            }
        }
    }

    async fn exec_manage_plugins(&self, args: &Value) -> ToolExecutionOutput {
        let plugins = &self.service.0.plugins;
        let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
        match action {
            "list" => {
                let (summary, records) = plugins.list_all().await;
                json_out(json!({ "ok": true, "summary": summary, "plugins": records }))
            }
            "enable" | "disable" | "update_config" => {
                let Some(id) = req_str(args, "plugin_id") else {
                    return ToolExecutionOutput::err("missing plugin_id");
                };
                let enabled = match action {
                    "enable" => Some(true),
                    "disable" => Some(false),
                    _ => args.get("enabled").and_then(Value::as_bool),
                };
                let values: BTreeMap<String, Value> = args
                    .get("values")
                    .and_then(Value::as_object)
                    .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                    .unwrap_or_default();
                match plugins
                    .update_config(id, UpdatePluginConfigRequest { enabled, values })
                    .await
                {
                    Ok(rec) => json_out(json!({ "ok": true, "plugin": rec })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "list_market" => json_out(json!({ "ok": true, "market": plugins.list_market().await })),
            "sync_market" => json_out(json!({ "ok": true, "market": plugins.sync_market().await })),
            "install_plugin" => {
                let Some(id) = req_str(args, "plugin_id") else {
                    return ToolExecutionOutput::err("missing plugin_id");
                };
                let src = args.get("source_id").and_then(Value::as_str);
                let ver = args.get("version").and_then(Value::as_str);
                match plugins.install_market_plugin(src, id, ver).await {
                    Ok(rec) => json_out(json!({ "ok": true, "plugin": rec })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "install_blueprint" => {
                let Some(id) = req_str(args, "plugin_id") else {
                    return ToolExecutionOutput::err("missing plugin_id");
                };
                let src = args.get("source_id").and_then(Value::as_str);
                match plugins.install_market_blueprint(src, id).await {
                    Ok((bp, installed_plugins)) => json_out(
                        json!({ "ok": true, "blueprint": bp.id, "installed_plugins": installed_plugins }),
                    ),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "uninstall" => {
                let Some(id) = req_str(args, "plugin_id") else {
                    return ToolExecutionOutput::err("missing plugin_id");
                };
                match plugins.uninstall_market_plugin(id).await {
                    Ok(()) => json_out(json!({ "ok": true, "uninstalled": id })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            other => {
                ToolExecutionOutput::err(format!("unknown hub_manage_plugins action `{other}`"))
            }
        }
    }

    async fn exec_manage_projects(&self, args: &Value) -> ToolExecutionOutput {
        let projects = &self.service.0.projects;
        let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
        match action {
            "list" => match projects.store.list_active_projects() {
                Ok(list) => json_out(json!({ "ok": true, "projects": list })),
                Err(err) => ToolExecutionOutput::err(err),
            },
            "create" => {
                let Some(name) = req_str(args, "name") else {
                    return ToolExecutionOutput::err("missing name");
                };
                let req = CreateProjectReq {
                    name: name.to_owned(),
                    description: args
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    workspace_dir: args
                        .get("workspace_dir")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    owner_agent_id: args
                        .get("owner_agent_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    reviewer_agent_id: args
                        .get("reviewer_agent_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    auto_create_owner: args
                        .get("auto_create_owner")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    auto_create_reviewer: args
                        .get("auto_create_reviewer")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    auto_create_group: args
                        .get("auto_create_group")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    init_workspace_dir: args
                        .get("init_workspace_dir")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    ..Default::default()
                };
                match create_project_internal(projects, req).await {
                    Ok(v) => json_out(json!({ "ok": true, "project": v })),
                    Err(err) => ToolExecutionOutput::err(err.message),
                }
            }
            "update" | "archive" => {
                let Some(pid) = req_str(args, "project_id") else {
                    return ToolExecutionOutput::err("missing project_id");
                };
                let input = if action == "archive" {
                    UpdateProjectInput {
                        status: Some("archived".to_owned()),
                        ..Default::default()
                    }
                } else {
                    UpdateProjectInput {
                        name: args
                            .get("name")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        description: args
                            .get("description")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        status: args
                            .get("status")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        owner_agent_id: args
                            .get("owner_agent_id")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        reviewer_agent_id: args
                            .get("reviewer_agent_id")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        ..Default::default()
                    }
                };
                match projects.store.update_project(pid, input) {
                    Ok(proj) => json_out(json!({ "ok": true, "project": proj })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "provision_owner" | "provision_reviewer" => {
                let Some(pid) = req_str(args, "project_id") else {
                    return ToolExecutionOutput::err("missing project_id");
                };
                let proj = match projects
                    .store
                    .update_project(pid, UpdateProjectInput::default())
                {
                    Ok(p) => p,
                    Err(err) => return ToolExecutionOutput::err(err),
                };
                if action == "provision_owner" {
                    let opts = ProvisionOwnerOptions {
                        existing_owner_id: args
                            .get("agent_id")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        owner_name: args
                            .get("name")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        owner_model: args
                            .get("model")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        owner_engine: None,
                    };
                    match provision_project_owner(projects, &proj, opts).await {
                        Ok(out) => json_out(
                            json!({ "ok": true, "project": out.project, "owner": out.owner_agent }),
                        ),
                        Err(err) => ToolExecutionOutput::err(err),
                    }
                } else {
                    let opts = ProvisionReviewerOptions {
                        existing_reviewer_id: args
                            .get("agent_id")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        reviewer_name: args
                            .get("name")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        reviewer_model: args
                            .get("model")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        reviewer_engine: None,
                    };
                    match provision_project_reviewer(projects, &proj, opts).await {
                        Ok(out) => json_out(
                            json!({ "ok": true, "project": out.project, "reviewer": out.reviewer_agent }),
                        ),
                        Err(err) => ToolExecutionOutput::err(err),
                    }
                }
            }
            other => {
                ToolExecutionOutput::err(format!("unknown hub_manage_projects action `{other}`"))
            }
        }
    }

    async fn exec_manage_tasks(&self, args: &Value) -> ToolExecutionOutput {
        let store = &self.service.0.projects.store;
        let autonomy = &self.service.0.autonomy;
        let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
        let resolve_ref = || -> Option<String> {
            args.get("task_id")
                .or_else(|| args.get("issue_id"))
                .and_then(|v| {
                    v.as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .or_else(|| v.as_i64().map(|n| n.to_string()))
                })
        };
        match action {
            "list" => {
                let filter = GlobalTaskFilter {
                    project_id: args
                        .get("project_id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    project_slug: args
                        .get("project")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    workflow_status: args
                        .get("workflow_status")
                        .or_else(|| args.get("status"))
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    kind: args
                        .get("kind")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    handler: args
                        .get("handler")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    include_subtasks: args
                        .get("include_subtasks")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    limit: Some(args.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize),
                };
                match store.list_tasks_global(filter) {
                    Ok(list) => json_out(
                        json!({ "ok": true, "tasks": list, "autonomy": autonomy.snapshot() }),
                    ),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "get" => {
                let Some(task_ref) = resolve_ref() else {
                    return ToolExecutionOutput::err("missing task_id");
                };
                match store.get_task_with_events(&task_ref) {
                    Ok(Some((task, events))) => {
                        json_out(json!({ "ok": true, "task": task, "events": events }))
                    }
                    Ok(None) => ToolExecutionOutput::err(format!("task '{task_ref}' not found")),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "create" => {
                let Some(title) = req_str(args, "title") else {
                    return ToolExecutionOutput::err("missing title");
                };
                let description = args
                    .get("description")
                    .or_else(|| args.get("detail"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let mut handler = args
                    .get("handler")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                let project = args
                    .get("project")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let wf_status = args
                    .get("workflow_status")
                    .or_else(|| args.get("status"))
                    .and_then(Value::as_str)
                    .unwrap_or("open")
                    .to_owned();
                if handler.is_empty()
                    && !project.trim().is_empty()
                    && crate::issues::is_active_status(&wf_status)
                {
                    handler = crate::http::issues::resolve_project_owner_agent(
                        &self.service.0.runtime,
                        &project,
                    );
                }
                let input = CreateGlobalTaskInput {
                    project_id: args
                        .get("project_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    project,
                    list_id: args
                        .get("list_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    title: title.to_owned(),
                    description,
                    priority: args
                        .get("priority")
                        .and_then(Value::as_str)
                        .unwrap_or("normal")
                        .to_owned(),
                    kind: args
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("task")
                        .to_owned(),
                    workflow_status: wf_status,
                    source: HUB_AGENT_ID.to_owned(),
                    handler,
                    owner: String::new(),
                    window_id: String::new(),
                    note: args
                        .get("note")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    tags: Vec::new(),
                };
                match store.create_task_global(input) {
                    Ok(created) => {
                        autonomy.on_task_mutated(&created, HUB_AGENT_ID, true);
                        json_out(json!({ "ok": true, "task": created }))
                    }
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "update" | "revise" => {
                let Some(task_ref) = resolve_ref() else {
                    return ToolExecutionOutput::err("missing task_id");
                };
                let description = args
                    .get("description")
                    .or_else(|| args.get("detail"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let workflow_status = args
                    .get("workflow_status")
                    .or_else(|| args.get("status"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let patch = UpdateTaskInput {
                    project_id: args
                        .get("project_id")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    title: args
                        .get("title")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    description,
                    kind: args
                        .get("kind")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    workflow_status,
                    handler: args
                        .get("handler")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    note: args
                        .get("note")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    priority: args
                        .get("priority")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    actor: Some(HUB_AGENT_ID.to_owned()),
                    board_reopen: args
                        .get("reopen_done")
                        .or_else(|| args.get("board_reopen"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    ..Default::default()
                };
                match store.update_task(&task_ref, patch) {
                    Ok(updated) => {
                        autonomy.on_task_mutated(&updated, HUB_AGENT_ID, true);
                        json_out(json!({ "ok": true, "task": updated }))
                    }
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "relate" => {
                let Some(task_ref) = resolve_ref() else {
                    return ToolExecutionOutput::err("missing task_id");
                };
                let Some(relate_action) = req_str(args, "relate_action") else {
                    return ToolExecutionOutput::err("missing relate_action");
                };
                let related_seq = args.get("related_seq").and_then(Value::as_i64);
                let note = args.get("note").and_then(Value::as_str);
                match store.relate_task(
                    &task_ref,
                    relate_action,
                    related_seq,
                    note,
                    Some(HUB_AGENT_ID),
                ) {
                    Ok(Some(updated)) => {
                        autonomy.on_task_mutated(&updated, HUB_AGENT_ID, true);
                        json_out(json!({ "ok": true, "task": updated }))
                    }
                    Ok(None) => ToolExecutionOutput::err(format!("task '{task_ref}' not found")),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "dispatch" => {
                let Some(task_ref) = resolve_ref() else {
                    return ToolExecutionOutput::err("missing task_id");
                };
                match autonomy.dispatch_issue_by_hub(&task_ref).await {
                    Ok(res) => json_out(res),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "reconcile" => {
                let force_plan = args
                    .get("force_plan")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let report = autonomy.reconcile_for_hub(force_plan).await;
                json_out(json!({ "ok": true, "report": report, "snapshot": autonomy.snapshot() }))
            }
            other => ToolExecutionOutput::err(format!("unknown hub_manage_tasks action `{other}`")),
        }
    }

    async fn exec_trigger_evolution(&self, args: &Value) -> ToolExecutionOutput {
        let triad = &self.service.0.triad;
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("overview");
        let target = args
            .get("target_agent_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match action {
            "overview" => match triad.global_overview(target).await {
                Ok(ov) => json_out(json!({ "ok": true, "overview": ov })),
                Err(err) => ToolExecutionOutput::err(err),
            },
            "trigger" => {
                let Some(aid) = target else {
                    return ToolExecutionOutput::err("missing target_agent_id");
                };
                let focus = args
                    .get("focus")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                let reason = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("hub_command")
                    .to_owned();
                let session_id = args
                    .get("session_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(MAIN_SESSION_ID);
                match triad
                    .run_cycle(aid, session_id, vec![reason], focus, false)
                    .await
                {
                    Ok(run) => json_out(json!({ "ok": true, "run": run })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "reset_circuit" => {
                let Some(aid) = target else {
                    return ToolExecutionOutput::err("missing target_agent_id (or `*`)");
                };
                let reason = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("hub_reset_circuit")
                    .to_owned();
                let mut reset_ids = Vec::new();
                if aid == "*" || aid.eq_ignore_ascii_case("all") {
                    let agents = self.service.0.runtime.agents().list().unwrap_or_default();
                    for a in agents {
                        if triad.guard_status(&a.id).circuit_open {
                            if let Err(err) = triad.reset_circuit_breaker(&a.id) {
                                return ToolExecutionOutput::err(err);
                            }
                            reset_ids.push(a.id);
                        }
                    }
                } else {
                    if let Err(err) = self.service.0.runtime.agents().get(aid) {
                        return ToolExecutionOutput::err(err.to_string());
                    }
                    if let Err(err) = triad.reset_circuit_breaker(aid) {
                        return ToolExecutionOutput::err(err);
                    }
                    reset_ids.push(aid.to_owned());
                }
                let rec = HubDecisionRecord::new(
                    HubDecisionKind::Evolution,
                    aid,
                    aid,
                    format!("中枢复位 Triad 熔断器：{}", reset_ids.join(", ")),
                    HubDecisionStatus::AutoResolved,
                    json!({ "action": "reset_circuit", "reset_agents": reset_ids }),
                    reason,
                    false,
                );
                self.service.record_decision(&rec);
                json_out(json!({ "ok": true, "reset_agents": reset_ids }))
            }
            other => {
                ToolExecutionOutput::err(format!("unknown hub_trigger_evolution action `{other}`"))
            }
        }
    }

    fn exec_strategic_mind(&self, args: &Value) -> ToolExecutionOutput {
        let ws = self.service.workspace_root();
        let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
        let max_chars = args
            .get("max_chars")
            .and_then(Value::as_u64)
            .unwrap_or(16_000) as usize;
        match action {
            "list" => match mind::list_mind_files(ws) {
                Ok(files) => json_out(json!({ "ok": true, "files": files })),
                Err(err) => ToolExecutionOutput::err(err),
            },
            "read" => {
                let Some(file) = req_str(args, "file") else {
                    return ToolExecutionOutput::err("missing file");
                };
                match mind::read_mind_file(ws, file, max_chars) {
                    Ok(doc) => json_out(json!({ "ok": true, "doc": doc })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "write" => {
                let Some(file) = req_str(args, "file") else {
                    return ToolExecutionOutput::err("missing file");
                };
                let Some(content) = args.get("content").and_then(Value::as_str) else {
                    return ToolExecutionOutput::err("missing content");
                };
                match mind::write_mind_file(ws, file, content) {
                    Ok(doc) => json_out(json!({ "ok": true, "doc": doc })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "append" => {
                let Some(file) = req_str(args, "file") else {
                    return ToolExecutionOutput::err("missing file");
                };
                let Some(section) = args
                    .get("section")
                    .or_else(|| args.get("content"))
                    .and_then(Value::as_str)
                else {
                    return ToolExecutionOutput::err("missing section");
                };
                match mind::append_mind_file(ws, file, section) {
                    Ok(doc) => json_out(json!({ "ok": true, "doc": doc })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            "read_project_doc" => {
                let Some(slug) = req_str(args, "project_slug").or_else(|| req_str(args, "project"))
                else {
                    return ToolExecutionOutput::err("missing project_slug");
                };
                let doc_file = args
                    .get("file")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("ROADMAP.md");
                match mind::read_project_doc(ws, slug, doc_file, max_chars) {
                    Ok(doc) => json_out(json!({ "ok": true, "doc": doc })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            other => {
                ToolExecutionOutput::err(format!("unknown hub_strategic_mind action `{other}`"))
            }
        }
    }

    fn exec_manage_schedules(&self, args: &Value) -> ToolExecutionOutput {
        let rt = &self.service.0.runtime;
        let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
        match action {
            "list" => {
                let agent_id = args
                    .get("agent_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let include_inactive = args
                    .get("include_inactive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
                match rt.schedules().list(agent_id, include_inactive, limit) {
                    Ok(items) => json_out(json!({ "ok": true, "schedules": items })),
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            "create" => {
                let agent_id = args
                    .get("agent_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(HUB_AGENT_ID)
                    .to_owned();
                let Some(content) = req_str(args, "content") else {
                    return ToolExecutionOutput::err("missing content");
                };
                let target_raw = args
                    .get("target")
                    .and_then(Value::as_str)
                    .unwrap_or("background");
                let target = match ScheduleTarget::parse(target_raw) {
                    Ok(t) => t,
                    Err(err) => return ToolExecutionOutput::err(err.to_string()),
                };
                let delay = match args.get("delay") {
                    Some(v) if !v.is_null() => {
                        let Some(amount) = v.get("amount").and_then(Value::as_u64) else {
                            return ToolExecutionOutput::err(
                                "delay.amount must be a positive integer",
                            );
                        };
                        let unit_raw = v.get("unit").and_then(Value::as_str).unwrap_or("");
                        let unit = match DelayUnit::parse(unit_raw) {
                            Ok(u) => u,
                            Err(err) => return ToolExecutionOutput::err(err.to_string()),
                        };
                        Some(ScheduleDelay { amount, unit })
                    }
                    _ => None,
                };
                let run_at = match args.get("run_at").and_then(Value::as_str) {
                    Some(raw) if !raw.trim().is_empty() => match parse_run_at(raw) {
                        Ok(dt) => Some(dt),
                        Err(err) => return ToolExecutionOutput::err(err.to_string()),
                    },
                    _ => None,
                };
                let cron = args
                    .get("cron")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                let capability = args
                    .get("capability")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                match rt.create_schedule(
                    CreateScheduleRequest {
                        agent_id,
                        target,
                        content: content.to_owned(),
                        capability,
                        delay,
                        run_at,
                        cron,
                        created_by: HUB_AGENT_ID.to_owned(),
                    },
                    None,
                ) {
                    Ok(sched) => json_out(json!({ "ok": true, "schedule": sched })),
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            "cancel" => {
                let Some(schedule_id) = req_str(args, "schedule_id") else {
                    return ToolExecutionOutput::err("missing schedule_id");
                };
                match rt.cancel_schedule(schedule_id, None, None) {
                    Ok(sched) => json_out(json!({ "ok": true, "schedule": sched })),
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            other => {
                ToolExecutionOutput::err(format!("unknown hub_manage_schedules action `{other}`"))
            }
        }
    }

    async fn exec_manage_autonomy(&self, args: &Value) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("status");
        match action {
            "status" => {
                let mut snap = self.service.autonomy_status_snapshot();
                if let Some(obj) = snap.as_object_mut() {
                    obj.insert("ok".to_owned(), Value::Bool(true));
                    if let Ok(pmap) = self.service.0.projects.store.list_project_autonomy_map() {
                        obj.insert(
                            "project_autonomy".to_owned(),
                            serde_json::to_value(pmap).unwrap_or(Value::Null),
                        );
                    }
                }
                json_out(snap)
            }
            "update_policy" => {
                let mut next = self.service.autonomy_policy();
                if let Some(v) = args.get("enabled").and_then(Value::as_bool) {
                    next.enabled = v;
                }
                if let Some(v) = args.get("sensor_interval_secs").and_then(Value::as_u64) {
                    next.sensor_interval_secs = v;
                }
                if let Some(v) = args.get("self_heal_cooldown_secs").and_then(Value::as_u64) {
                    next.self_heal_cooldown_secs = v;
                }
                if let Some(v) = args.get("tactical_interval_secs").and_then(Value::as_u64) {
                    next.tactical_interval_secs = v;
                }
                if let Some(v) = args.get("reflect_interval_secs").and_then(Value::as_u64) {
                    next.reflect_interval_secs = v;
                }
                if let Some(v) = args.get("explore_interval_secs").and_then(Value::as_u64) {
                    next.explore_interval_secs = v;
                }
                if let Some(v) = args.get("cycle_timeout_secs").and_then(Value::as_u64) {
                    next.cycle_timeout_secs = v;
                }
                if let Some(v) = args.get("max_daily_cycles").and_then(Value::as_u64) {
                    next.max_daily_cycles = v as usize;
                }
                if let Some(v) = args.get("allow_web_exploration").and_then(Value::as_bool) {
                    next.allow_web_exploration = v;
                }
                if let Some(v) = args.get("allow_self_evolution").and_then(Value::as_bool) {
                    next.allow_self_evolution = v;
                }
                if let Some(v) = args
                    .get("allow_auto_circuit_reset")
                    .and_then(Value::as_bool)
                {
                    next.allow_auto_circuit_reset = v;
                }
                if let Some(v) = args.get("notify_digest").and_then(Value::as_bool) {
                    next.notify_digest = v;
                }
                if let Some(v) = args.get("hub_only_orchestration").and_then(Value::as_bool) {
                    next.hub_only_orchestration = v;
                }
                if let Some(v) = args.get("fixed_brain_windows").and_then(Value::as_bool) {
                    next.fixed_brain_windows = v;
                }
                if let Some(v) = args.get("tactical_model").and_then(Value::as_str) {
                    let trimmed = v.trim();
                    next.tactical_model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                }
                if let Some(v) = args.get("ops_model").and_then(Value::as_str) {
                    let trimmed = v.trim();
                    next.ops_model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                }
                if let Some(v) = args.get("strategy_model").and_then(Value::as_str) {
                    let trimmed = v.trim();
                    next.strategy_model = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                }
                if let Some(v) = args.get("brain_max_hot_entries").and_then(Value::as_u64) {
                    next.brain_max_hot_entries = v as usize;
                }
                if let Some(v) = args
                    .get("max_dirty_files_before_freeze")
                    .and_then(Value::as_u64)
                {
                    next.max_dirty_files_before_freeze = v as usize;
                }
                match self.service.update_autonomy_policy(next) {
                    Ok(saved) => json_out(json!({ "ok": true, "policy": saved })),
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            "pulse_now" => {
                let mode = match args
                    .get("mode")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(raw) => match HubAutonomyMode::parse(raw) {
                        Some(m) => Some(m),
                        None => {
                            return ToolExecutionOutput::err(format!(
                                "invalid autonomy mode `{raw}` (expected self_heal|tactical_plan|self_reflect|strategic_explore)"
                            ));
                        }
                    },
                    None => None,
                };
                let force = args.get("force").and_then(Value::as_bool).unwrap_or(true);
                let wait = args.get("wait").and_then(Value::as_bool).unwrap_or(false);
                let reason = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("hub_tool_pulse")
                    .to_owned();
                if wait {
                    match self.service.run_autonomy_cycle(mode, force, &reason).await {
                        Ok(res) => json_out(res),
                        Err(err) => ToolExecutionOutput::err(err),
                    }
                } else {
                    let svc = self.service.clone();
                    tokio::spawn(async move {
                        if let Err(err) = svc.run_autonomy_cycle(mode, force, &reason).await {
                            tracing::warn!(%err, "background hub_manage_autonomy pulse failed");
                        }
                    });
                    json_out(json!({
                        "ok": true,
                        "accepted": true,
                        "mode": mode.map(|m| m.as_str()),
                    }))
                }
            }
            "set_project_autonomy" => {
                let Some(proj_ref) =
                    req_str(args, "project_id").or_else(|| req_str(args, "project"))
                else {
                    return ToolExecutionOutput::err("missing project_id or project");
                };
                let mut cfg = match self.service.0.projects.store.get_project_autonomy(proj_ref) {
                    Ok(c) => c,
                    Err(err) => return ToolExecutionOutput::err(err),
                };
                if let Some(v) = args.get("enabled").and_then(Value::as_bool) {
                    cfg.enabled = v;
                }
                if let Some(v) = args.get("auto_plan_deduction").and_then(Value::as_bool) {
                    cfg.auto_plan_deduction = v;
                }
                if let Some(v) = args.get("target_pipeline_depth").and_then(Value::as_u64) {
                    cfg.target_pipeline_depth = Some(v as usize);
                }
                if let Some(v) = args.get("notes").and_then(Value::as_str) {
                    let trimmed = v.trim();
                    cfg.notes = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                }
                match self
                    .service
                    .0
                    .projects
                    .store
                    .set_project_autonomy(proj_ref, &cfg)
                {
                    Ok((project_id, saved)) => json_out(json!({
                        "ok": true,
                        "project_id": project_id,
                        "project_autonomy": saved,
                    })),
                    Err(err) => ToolExecutionOutput::err(err),
                }
            }
            other => {
                ToolExecutionOutput::err(format!("unknown hub_manage_autonomy action `{other}`"))
            }
        }
    }

    fn exec_decide_choice(&self, args: &Value) -> ToolExecutionOutput {
        let Some(choice_id) = req_str(args, "choice_id") else {
            return ToolExecutionOutput::err("missing choice_id");
        };
        let selected_ids: Vec<String> = args
            .get("selected_ids")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let custom_text = args
            .get("custom_text")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let rationale = args
            .get("rationale")
            .and_then(Value::as_str)
            .unwrap_or("智能中枢根据当前上下文自动代决。")
            .trim()
            .to_owned();

        match self.service.0.bus.answer_choice_by(
            choice_id,
            selected_ids.clone(),
            custom_text.clone(),
            HUB_AGENT_ID,
        ) {
            Ok(card) => {
                let rec = HubDecisionRecord::new(
                    HubDecisionKind::Choice,
                    &card.id,
                    &card.agent_id,
                    &card.title,
                    HubDecisionStatus::AutoResolved,
                    json!({ "selected_ids": selected_ids, "custom_text": custom_text }),
                    &rationale,
                    true,
                );
                self.service.record_decision(&rec);
                if self.service.policy().notify_on_auto_decision {
                    let _ = self.service.0.bus.publish_notice(NewNotice {
                        level: ServiceNoticeLevel::Info,
                        attention_level: AttentionLevel::L1,
                        category: "hub_gatekeeper".into(),
                        title: format!("中枢代决：{}", card.title),
                        detail: rationale,
                        agent_id: card.agent_id.clone(),
                        agent_name: card.agent_name.clone().unwrap_or_default(),
                        session_id: card.session_id.clone(),
                        deduplicate: false,
                    });
                }
                json_out(json!({ "ok": true, "choice": card }))
            }
            Err(err) => ToolExecutionOutput::err(err.to_string()),
        }
    }

    fn exec_decide_approval(&self, args: &Value) -> ToolExecutionOutput {
        let Some(approval_id) = req_str(args, "approval_id") else {
            return ToolExecutionOutput::err("missing approval_id");
        };
        let Some(decision_raw) = req_str(args, "decision") else {
            return ToolExecutionOutput::err("missing decision");
        };
        let rationale = args
            .get("rationale")
            .and_then(Value::as_str)
            .unwrap_or("智能中枢预审决策")
            .trim()
            .to_owned();

        let pending = self
            .service
            .0
            .runtime
            .list_pending_approvals()
            .into_iter()
            .find(|a| a.id == approval_id);
        let Some(req) = pending else {
            return ToolExecutionOutput::err(format!("pending approval `{approval_id}` not found"));
        };

        let policy = self.service.policy();
        if req.agent_id == HUB_AGENT_ID {
            return ToolExecutionOutput::err("security red line: hub cannot self-approve");
        }
        if req
            .source
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("mesh_e2ee"))
        {
            return ToolExecutionOutput::err(
                "security red line: mesh_e2ee approvals require human decision",
            );
        }
        if req.category.as_deref().is_some_and(|c| {
            c.eq_ignore_ascii_case("credential") || c.eq_ignore_ascii_case("credentials")
        }) {
            return ToolExecutionOutput::err(
                "security red line: credential requests require human decision",
            );
        }
        if req.risk == RiskLevel::Critical || req.risk > policy.max_auto_approve_risk {
            return ToolExecutionOutput::err(format!(
                "security red line: risk level `{}` exceeds max auto-approve tier `{}`",
                req.risk, policy.max_auto_approve_risk
            ));
        }

        let decision = match decision_raw.trim().to_ascii_lowercase().as_str() {
            "allow_once" | "once" => ApprovalDecision::AllowOnce,
            "allow_session" | "session" => ApprovalDecision::AllowSession,
            "deny" | "reject" => ApprovalDecision::Deny {
                reason: Some(rationale.clone()),
            },
            "allow_project" | "always" => {
                return ToolExecutionOutput::err(
                    "security red line: hub cannot grant permanent allow_project rules",
                );
            }
            other => {
                return ToolExecutionOutput::err(format!(
                    "invalid hub approval decision `{other}` (expected allow_once, allow_session, or deny)"
                ));
            }
        };

        match self
            .service
            .0
            .runtime
            .resolve_approval_checked(approval_id, decision)
        {
            Ok(true) => {
                self.service.clear_approval_reviewing(approval_id);
                let rec = HubDecisionRecord::new(
                    HubDecisionKind::Approval,
                    &req.id,
                    &req.agent_id,
                    format!("{} ({})", req.tool_name, req.risk),
                    HubDecisionStatus::AutoResolved,
                    json!({ "decision": decision_raw }),
                    &rationale,
                    false,
                );
                self.service.record_decision(&rec);
                if policy.notify_on_auto_decision {
                    let _ = self.service.0.bus.publish_notice(NewNotice {
                        level: ServiceNoticeLevel::Info,
                        attention_level: AttentionLevel::L1,
                        category: "hub_gatekeeper".into(),
                        title: format!("中枢已预审审批：{} ({decision_raw})", req.tool_name),
                        detail: rationale,
                        agent_id: req.agent_id.clone(),
                        agent_name: req.agent_id.clone(),
                        session_id: req.session_id.clone(),
                        deduplicate: false,
                    });
                }
                json_out(
                    json!({ "ok": true, "approval_id": approval_id, "decision": decision_raw }),
                )
            }
            Ok(false) => ToolExecutionOutput::err(format!(
                "pending approval `{approval_id}` already resolved"
            )),
            Err(err) => ToolExecutionOutput::err(err),
        }
    }

    fn exec_escalate_to_user(&self, args: &Value) -> ToolExecutionOutput {
        let Some(target_type) = req_str(args, "target_type") else {
            return ToolExecutionOutput::err("missing target_type");
        };
        let Some(target_id) = req_str(args, "target_id") else {
            return ToolExecutionOutput::err("missing target_id");
        };
        let summary = args
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("需要用户人工确认")
            .trim()
            .to_owned();
        let recommendation = args
            .get("recommendation")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        match target_type {
            "choice" => {
                match self.service.0.bus.escalate_choice_to_user(
                    target_id,
                    Some(summary.clone()),
                    recommendation.clone(),
                ) {
                    Ok(card) => {
                        let rec = HubDecisionRecord::new(
                            HubDecisionKind::Choice,
                            &card.id,
                            &card.agent_id,
                            &card.title,
                            HubDecisionStatus::Escalated,
                            json!({ "action": "escalate", "recommendation": recommendation }),
                            summary,
                            false,
                        );
                        self.service.record_decision(&rec);
                        json_out(json!({ "ok": true, "choice": card }))
                    }
                    Err(err) => ToolExecutionOutput::err(err.to_string()),
                }
            }
            "approval" => {
                let pending = self
                    .service
                    .0
                    .runtime
                    .list_pending_approvals()
                    .into_iter()
                    .find(|a| a.id == target_id);
                let Some(req) = pending else {
                    return ToolExecutionOutput::err(format!(
                        "pending approval `{target_id}` not found"
                    ));
                };
                self.service.escalate_pending_approval(
                    &req,
                    &summary,
                    recommendation.as_deref(),
                    false,
                );
                json_out(json!({ "ok": true, "approval_id": target_id, "escalated": true }))
            }
            other => ToolExecutionOutput::err(format!(
                "invalid target_type `{other}` (expected `choice` or `approval`)"
            )),
        }
    }

    fn exec_publish_user_notice(&self, args: &Value) -> ToolExecutionOutput {
        let level_raw = args.get("level").and_then(Value::as_str).unwrap_or("l2");
        let attention_level = AttentionLevel::parse(level_raw).unwrap_or(AttentionLevel::L2);
        let title = req_str(args, "title").unwrap_or("智能中枢提醒").to_owned();
        let detail = args
            .get("detail")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let category = args
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("hub_digest")
            .to_owned();
        let agent_id = args
            .get("agent_id")
            .and_then(Value::as_str)
            .unwrap_or(HUB_AGENT_ID)
            .to_owned();
        let session_id = args
            .get("session_id")
            .and_then(Value::as_str)
            .unwrap_or(MAIN_SESSION_ID)
            .to_owned();

        match self.service.0.bus.publish_notice(NewNotice {
            level: attention_level.default_notice_level(),
            attention_level,
            category,
            title,
            detail,
            agent_id,
            agent_name: "智能中枢".to_owned(),
            session_id,
            deduplicate: false,
        }) {
            Ok(notice) => json_out(json!({ "ok": true, "notice": notice })),
            Err(err) => ToolExecutionOutput::err(err.to_string()),
        }
    }
}

fn req_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn req_bool(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

/// Slice the `devices` array for `hub_overview`: online devices only by default
/// (with the offline count returned alongside), or the full list when
/// `include_offline` is set.
fn device_overview_slice(
    devices: &[crate::devices::DeviceSummary],
    include_offline: bool,
) -> (Value, usize) {
    let online: Vec<Value> = devices
        .iter()
        .filter(|d| d.online)
        .map(|d| serde_json::to_value(d).unwrap_or(Value::Null))
        .collect();
    let offline_count = devices.len().saturating_sub(online.len());
    if include_offline {
        let all: Vec<Value> = devices
            .iter()
            .map(|d| serde_json::to_value(d).unwrap_or(Value::Null))
            .collect();
        (json!(all), offline_count)
    } else {
        (json!(online), offline_count)
    }
}

/// Compact the `triad_overview` payload for `hub_overview`: keep the status summary and a
/// short list of recent runs (`id / agent_id / status / proposal_title / updated_at /
/// step_count`), stripping every agent's `role_lessons` details and each run's long
/// `steps[].summary` bodies. The full view stays available through
/// `hub_trigger_evolution(action="overview")`.
fn compact_triad_overview(overview: crate::triad::TriadGlobalOverview) -> Value {
    let agents: Vec<Value> = overview
        .agents
        .iter()
        .map(|a| {
            json!({
                "agent_id": a.agent_id,
                "agent_name": a.agent_name,
                "is_hub": a.is_hub,
                "enabled": a.enabled,
                "baton": a.baton,
                "guard_status": a.guard_status,
                "role_lesson_counts": a
                    .role_lessons
                    .iter()
                    .map(|(role, lessons)| (role.clone(), lessons.len()))
                    .collect::<std::collections::BTreeMap<String, usize>>(),
            })
        })
        .collect();
    let runs: Vec<Value> = overview
        .runs
        .iter()
        .take(10)
        .map(|r| {
            json!({
                "id": r.id,
                "agent_id": r.agent_id,
                "status": r.status,
                "phase": r.phase,
                "proposal_kind": r.proposal_kind,
                "proposal_title": r.proposal_title,
                "outcome_reason": r.outcome_reason,
                "updated_at": r.updated_at,
                "step_count": r.steps.len(),
            })
        })
        .collect();
    json!({
        "target_agent_id": overview.target_agent_id,
        "device_branch": overview.device_branch,
        "max_lessons_per_role": overview.max_lessons_per_role,
        "agents": agents,
        "runs": runs,
        "runs_total": overview.runs.len(),
        "compact": true,
    })
}

fn json_out(v: Value) -> ToolExecutionOutput {
    ToolExecutionOutput::ok_json(v)
}

fn def_hub_overview() -> ToolDefinition {
    ToolDefinition {
        name: "hub_overview".into(),
        description: "获取系统全局只读态势快照（中枢守护策略、待决选择与审批、专家团、插件、项目、工单自治、在线设备与三方进化概览）。默认精简：devices 仅在线设备（附 devices_online_count/devices_offline_count/devices_count 摘要），triad_overview 剥离 role_lessons 明细与 runs[].steps 全文（最近 10 条 run 只留 id/agent_id/status/proposal_title/updated_at/step_count，完整细节用 hub_trigger_evolution(action=\"overview\")）。include_offline=true 返回全量设备；verbose_triad=true 返回完整三方进化概览。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "include_offline": { "type": "boolean", "default": false, "description": "包含离线设备（默认仅在线设备）" },
                "verbose_triad": { "type": "boolean", "default": false, "description": "返回完整 triad_overview（默认紧凑摘要）" }
            }
        }),
    }
}

fn def_hub_manage_experts() -> ToolDefinition {
    ToolDefinition {
        name: "hub_manage_experts".into(),
        description: "统管业务智能体：list / inspect / update_config（改名称、昵称、模型、工作区、设备、plugins、review_enabled、trigger、owned_projects）/ open_session / retire（自动保护治理官与中枢）。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "inspect", "update_config", "open_session", "retire"] },
                "agent_id": { "type": "string" },
                "name": { "type": "string" },
                "nickname": { "type": "string", "description": "全局昵称（传空字符串可清空恢复原名）" },
                "description": { "type": "string" },
                "model": { "type": "string" },
                "workspace": { "type": "string" },
                "device_id": { "type": "string" },
                "review_enabled": { "type": "boolean" },
                "trigger": { "type": "string", "enum": ["event_only", "condition_probe", "proactive_pulse"] },
                "owned_projects": { "type": "array", "items": { "type": "string" } },
                "plugins": { "type": "array", "items": { "type": "string" } },
                "title": { "type": "string" }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_manage_plugins() -> ToolDefinition {
    ToolDefinition {
        name: "hub_manage_plugins".into(),
        description: "统管插件与市场生态：list / enable / disable / update_config / list_market / sync_market / install_plugin / install_blueprint / uninstall。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "enable", "disable", "update_config", "list_market", "sync_market", "install_plugin", "install_blueprint", "uninstall"] },
                "plugin_id": { "type": "string" },
                "source_id": { "type": "string" },
                "version": { "type": "string" },
                "enabled": { "type": "boolean" },
                "values": { "type": "object" }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_manage_projects() -> ToolDefinition {
    ToolDefinition {
        name: "hub_manage_projects".into(),
        description: "统管项目空间与责任人：list / create / update / archive / provision_owner / provision_reviewer。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "create", "update", "archive", "provision_owner", "provision_reviewer"] },
                "project_id": { "type": "string" },
                "name": { "type": "string" },
                "description": { "type": "string" },
                "status": { "type": "string" },
                "workspace_dir": { "type": "string" },
                "owner_agent_id": { "type": "string" },
                "reviewer_agent_id": { "type": "string" },
                "agent_id": { "type": "string" },
                "model": { "type": "string" },
                "auto_create_owner": { "type": "boolean" },
                "auto_create_reviewer": { "type": "boolean" },
                "auto_create_group": { "type": "boolean" },
                "init_workspace_dir": { "type": "boolean" }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_manage_tasks() -> ToolDefinition {
    ToolDefinition {
        name: "hub_manage_tasks".into(),
        description:
            "统管统一项目看板任务与自治调度：list / get / create / update / relate / dispatch / reconcile。"
                .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "get", "create", "update", "relate", "dispatch", "reconcile"] },
                "task_id": { "type": "string", "description": "任务 ID（task_xxx）或 #seq 序号" },
                "project_id": { "type": "string" },
                "project": { "type": "string" },
                "kind": { "type": "string" },
                "workflow_status": { "type": "string" },
                "status": { "type": "string" },
                "title": { "type": "string" },
                "description": { "type": "string" },
                "priority": { "type": "string" },
                "handler": { "type": "string" },
                "note": { "type": "string" },
                "relate_action": { "type": "string" },
                "related_seq": { "type": "integer" },
                "limit": { "type": "integer" },
                "reopen_done": { "type": "boolean" },
                "force_plan": { "type": "boolean" }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_trigger_evolution() -> ToolDefinition {
    ToolDefinition {
        name: "hub_trigger_evolution".into(),
        description: "查看三方进化全局状态、手动触发业务智能体或中枢自身进入三方进化（overview / trigger），或复位已熔断的 Triad 保护器（reset_circuit，支持 `*` 批量复位）。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["overview", "trigger", "reset_circuit"] },
                "target_agent_id": { "type": "string", "description": "目标智能体 ID；reset_circuit 时可传 `*` 批量复位所有熔断中的智能体" },
                "session_id": { "type": "string", "description": "trigger 复盘来源会话 ID（默认 main）" },
                "focus": { "type": "string" },
                "reason": { "type": "string" }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_strategic_mind() -> ToolDefinition {
    ToolDefinition {
        name: "hub_strategic_mind".into(),
        description: "读写智能中枢 `_ai/hub-mind/` 战略活记忆（VISION_ROADMAP.md / EXECUTION_PLAN.md / EXPLORATION_LAB.md / REFLECTION_LOG.md 等 .md 文档）及只读查阅项目路线图文档（list / read / write / append / read_project_doc）。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "read", "write", "append", "read_project_doc"] },
                "file": { "type": "string", "description": "文件名，如 VISION_ROADMAP.md / EXECUTION_PLAN.md / EXPLORATION_LAB.md / REFLECTION_LOG.md；read_project_doc 时默认 ROADMAP.md" },
                "content": { "type": "string" },
                "section": { "type": "string" },
                "project_slug": { "type": "string", "description": "read_project_doc 目标项目 slug（如 astmora）" },
                "max_chars": { "type": "integer" }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_manage_schedules() -> ToolDefinition {
    ToolDefinition {
        name: "hub_manage_schedules".into(),
        description: "统管全局持久化定时调度任务（list / create / cancel，可为任意智能体或中枢自身编排延迟、绝对时间或 5 段 cron 定时任务）。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "create", "cancel"] },
                "schedule_id": { "type": "string" },
                "agent_id": { "type": "string", "description": "目标智能体 ID（create 默认 intelligence-hub）" },
                "target": { "type": "string", "enum": ["main", "background"] },
                "content": { "type": "string" },
                "cron": { "type": "string" },
                "run_at": { "type": "string" },
                "delay": {
                    "type": "object",
                    "properties": {
                        "amount": { "type": "integer" },
                        "unit": { "type": "string", "enum": ["second", "minute", "hour", "day"] }
                    }
                },
                "capability": { "type": "string" },
                "include_inactive": { "type": "boolean" },
                "limit": { "type": "integer" }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_manage_autonomy() -> ToolDefinition {
    ToolDefinition {
        name: "hub_manage_autonomy".into(),
        description: "管理智能中枢自主大脑策略、即时触发主动循环脉冲（self_heal / tactical_plan / self_reflect / strategic_explore）及开关项目级自治（status / update_policy / pulse_now / set_project_autonomy）。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["status", "update_policy", "pulse_now", "set_project_autonomy"] },
                "enabled": { "type": "boolean" },
                "sensor_interval_secs": { "type": "integer" },
                "self_heal_cooldown_secs": { "type": "integer" },
                "tactical_interval_secs": { "type": "integer" },
                "reflect_interval_secs": { "type": "integer" },
                "explore_interval_secs": { "type": "integer" },
                "cycle_timeout_secs": { "type": "integer" },
                "max_daily_cycles": { "type": "integer" },
                "allow_web_exploration": { "type": "boolean" },
                "allow_self_evolution": { "type": "boolean" },
                "allow_auto_circuit_reset": { "type": "boolean" },
                "notify_digest": { "type": "boolean" },
                "hub_only_orchestration": { "type": "boolean", "description": "开启「仅由智能中枢统一统筹」模式（关闭后台盲目派单与 Triad 自动复盘，全部由中枢择机调度）" },
                "fixed_brain_windows": { "type": "boolean", "description": "启用 3 个常驻固定脑窗口（mind-tactical / mind-ops / mind-strategy），替代每次新建临时窗口" },
                "tactical_model": { "type": "string", "description": "统筹调度脑 (mind-tactical) 专用模型覆盖（传空串恢复默认）" },
                "ops_model": { "type": "string", "description": "守门自愈脑 (mind-ops) 专用模型覆盖（传空串恢复默认）" },
                "strategy_model": { "type": "string", "description": "战略反思脑 (mind-strategy) 专用模型覆盖（传空串恢复默认）" },
                "brain_max_hot_entries": { "type": "integer", "description": "固定脑窗口热记忆滑窗上限条目数（默认 24，范围 8..=80）" },
                "max_dirty_files_before_freeze": { "type": "integer", "description": "项目工作树脏文件触发债务熔断（禁止新特性探索）阈值，默认 50，0 表示禁用" },
                "mode": { "type": "string", "enum": ["self_heal", "tactical_plan", "self_reflect", "strategic_explore"] },
                "force": { "type": "boolean" },
                "wait": { "type": "boolean" },
                "reason": { "type": "string" },
                "project_id": { "type": "string" },
                "project": { "type": "string" },
                "auto_plan_deduction": { "type": "boolean" },
                "target_pipeline_depth": { "type": "integer" },
                "notes": { "type": "string" }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_decide_choice() -> ToolDefinition {
    ToolDefinition {
        name: "hub_decide_choice".into(),
        description: "作为平衡守门人代用户回答业务智能体发起的低风险交互选择（ChoiceCard）。"
            .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "choice_id": { "type": "string" },
                "selected_ids": { "type": "array", "items": { "type": "string" } },
                "custom_text": { "type": "string" },
                "rationale": { "type": "string" }
            },
            "required": ["choice_id", "rationale"]
        }),
    }
}

fn def_hub_decide_approval() -> ToolDefinition {
    ToolDefinition {
        name: "hub_decide_approval".into(),
        description: "在安全红线内对拦截的低/中风险审批给出临时结论（allow_once / allow_session / deny）；严禁 allow_project、自批、凭证、Critical 与群外审批。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "approval_id": { "type": "string" },
                "decision": { "type": "string", "enum": ["allow_once", "allow_session", "deny"] },
                "rationale": { "type": "string" }
            },
            "required": ["approval_id", "decision", "rationale"]
        }),
    }
}

fn def_hub_escalate_to_user() -> ToolDefinition {
    ToolDefinition {
        name: "hub_escalate_to_user".into(),
        description:
            "将中枢守护无法或不应代决的 Choice 或 Approval 附带摘要与建议正式升级推送给用户决策。"
                .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "target_type": { "type": "string", "enum": ["choice", "approval"] },
                "target_id": { "type": "string" },
                "summary": { "type": "string" },
                "recommendation": { "type": "string" }
            },
            "required": ["target_type", "target_id", "summary"]
        }),
    }
}

fn def_hub_publish_user_notice() -> ToolDefinition {
    ToolDefinition {
        name: "hub_publish_user_notice".into(),
        description:
            "向工作台发送分级提醒（L0 静默记录 / L1 摘要通知 / L2 建议关注 / L3 紧急阻塞）。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "level": { "type": "string", "enum": ["l0", "l1", "l2", "l3"] },
                "category": { "type": "string" },
                "title": { "type": "string" },
                "detail": { "type": "string" },
                "agent_id": { "type": "string" },
                "session_id": { "type": "string" }
            },
            "required": ["title", "detail"]
        }),
    }
}

#[cfg(test)]
mod overview_payload_tests {
    use super::*;
    use crate::devices::DeviceSummary;
    use crate::triad::{
        TriadAgentSummary, TriadGlobalOverview, TriadRunRecord, TriadStepRecord,
    };
    use crate::triad::lessons::RoleLesson;
    use std::collections::HashMap;

    fn device(id: &str, online: bool) -> DeviceSummary {
        DeviceSummary {
            id: id.into(),
            client_type: "desktop".into(),
            kind: "desktop".into(),
            name: format!("device-{id}"),
            device_address: "127.0.0.1".into(),
            online,
            connections: if online { 1 } else { 0 },
            hands: false,
            full_disk: false,
            os: None,
            workspace: None,
            acp_agents: Vec::new(),
            mesh_node_id: None,
            last_seen: "2026-12-08T00:00:00Z".into(),
            created_at: "2026-12-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn overview_devices_default_online_only_with_counts() {
        let devices = vec![device("a", true), device("b", false), device("c", true)];
        let (sliced, offline_count) = device_overview_slice(&devices, false);
        let arr = sliced.as_array().unwrap();
        assert_eq!(arr.len(), 2, "default keeps only online devices");
        assert_eq!(offline_count, 1);
        assert!(arr
            .iter()
            .all(|d| d["online"] == Value::Bool(true)));
    }

    #[test]
    fn overview_devices_include_offline_returns_all() {
        let devices = vec![device("a", true), device("b", false)];
        let (sliced, offline_count) = device_overview_slice(&devices, true);
        let arr = sliced.as_array().unwrap();
        assert_eq!(arr.len(), 2, "include_offline=true returns full list");
        assert_eq!(offline_count, 1);
    }

    fn run(id: &str, steps: usize) -> TriadRunRecord {
        TriadRunRecord {
            id: id.into(),
            agent_id: "proj-astmora".into(),
            source_session_id: "main".into(),
            from_seq: 1,
            to_seq: 9,
            trigger_reasons: vec!["timer".into()],
            phase: "done".into(),
            status: "promoted".into(),
            proposal_kind: "sop".into(),
            proposal_title: format!("proposal-{id}"),
            topic_key: "topic".into(),
            proposal_summary: "long summary body that must be stripped in compact view".into(),
            base_head_sha: "abc".into(),
            worktree_path: "/tmp/wt".into(),
            worktree_branch: "triad/x".into(),
            test_command: "cargo test".into(),
            test_exit_code: Some(0),
            a_revisions: 1,
            c_reworks: 0,
            outcome_reason: "".into(),
            promoted_target_kind: "experience".into(),
            promoted_target_id: "exp1".into(),
            can_rollback: false,
            rolled_back: false,
            created_at: "2026-12-08T00:00:00Z".into(),
            updated_at: "2026-12-08T01:00:00Z".into(),
            steps: (0..steps)
                .map(|i| TriadStepRecord {
                    id: format!("s{i}"),
                    run_id: id.into(),
                    step_seq: i as i64,
                    phase: "review".into(),
                    role: "reviewer".into(),
                    decision: "ok".into(),
                    summary: "very long step summary text that must not leak".into(),
                    upstream_fault: "".into(),
                    lesson_updated: false,
                    lesson_note: "".into(),
                    created_at: "2026-12-08T00:00:01Z".into(),
                })
                .collect(),
        }
    }

    fn overview() -> TriadGlobalOverview {
        let mut role_lessons = HashMap::new();
        role_lessons.insert(
            "reviewer".to_owned(),
            vec![RoleLesson {
                id: "l1".into(),
                agent_id: "proj-astmora".into(),
                role: "reviewer".into(),
                ordinal: 1,
                text: "lesson detail text".into(),
                reason: "why".into(),
                source_run: "r1".into(),
                updated_at: "2026-12-08T00:00:00Z".into(),
            }],
        );
        let agents = vec![TriadAgentSummary {
            agent_id: "proj-astmora".into(),
            agent_name: "Astmora 项目负责人".into(),
            is_hub: false,
            enabled: true,
            reviewer_model: None,
            guardian_model: None,
            builder_model: None,
            baton: crate::triad::TriadBatonState {
                active: false,
                run_id: None,
                active_role: None,
                active_session_id: None,
                active_phase: None,
                pending_coalesced: false,
            },
            guard_status: crate::triad::TriadGuardStatus {
                auto_runs_today: 0,
                daily_budget: 4,
                consecutive_failures: 0,
                circuit_open: false,
                circuit_reason: "".into(),
            },
            role_lessons,
            max_lessons_per_role: 8,
        }];
        TriadGlobalOverview {
            target_agent_id: None,
            device_branch: "main".into(),
            max_lessons_per_role: 8,
            agents,
            runs: vec![run("r1", 4), run("r2", 2)],
        }
    }

    #[test]
    fn compact_triad_overview_strips_lessons_and_step_bodies() {
        let compact = compact_triad_overview(overview());
        let text = compact.to_string();
        assert_eq!(compact["compact"], Value::Bool(true));
        // steps[].summary 全文必须剥离
        assert!(!text.contains("very long step summary text"));
        // role_lessons 明细必须剥离，只留计数
        assert!(!text.contains("lesson detail text"));
        let counts = &compact["agents"][0]["role_lesson_counts"];
        assert_eq!(counts["reviewer"], json!(1));
        // runs 只保留紧凑字段 + step_count
        let runs = compact["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0]["step_count"], json!(4));
        assert_eq!(runs[0]["proposal_title"], json!("proposal-r1"));
        assert!(runs[0].get("steps").is_none(), "steps must be stripped");
        assert_eq!(compact["runs_total"], json!(2));
    }
}
