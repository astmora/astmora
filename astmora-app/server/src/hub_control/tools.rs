use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use astmora_core::{
    domain::{
        is_protected_system_agent_id, parse_run_at, AgentConfig, CreateScheduleRequest, DelayUnit,
        FrictionEventRow, HotSession, ScheduleDelay, ScheduleTarget, SessionKind, TriggerMode,
        HUB_AGENT_ID, MAIN_SESSION_ID,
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
        let friction_limit = parse_friction_limit(args);
        let verbose_friction = req_bool(args, "verbose_friction").unwrap_or(false);
        let (devices_json, devices_offline_count) =
            device_overview_slice(&devices, include_offline);
        let triad_overview_raw = inner.triad.global_overview(None).await.ok();
        let triad_overview = triad_overview_payload(triad_overview_raw, verbose_triad);
        let sensor = self.service.sense_system();
        let active_schedules = inner
            .runtime
            .schedules()
            .list(None, false, 50)
            .unwrap_or_default();
        let recent_friction_raw = inner
            .runtime
            .archive()
            .list_friction_events(None, None, MAX_FRICTION_LIMIT)
            .unwrap_or_default();
        let (recent_friction, recent_friction_total) =
            compact_recent_friction(&recent_friction_raw, friction_limit, verbose_friction);
        let hub_autonomy = self.service.compact_autonomy_status_snapshot(&sensor);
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
            "recent_friction_total": recent_friction_total,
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
                    Ok(mut doc) => {
                        maybe_rotate_reflection_log_after_mutation(ws, file, &mut doc);
                        json_out(json!({ "ok": true, "doc": doc }))
                    }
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
                    Ok(mut doc) => {
                        maybe_rotate_reflection_log_after_mutation(ws, file, &mut doc);
                        json_out(json!({ "ok": true, "doc": doc }))
                    }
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

pub const REFLECTION_LOG_FILE: &str = "REFLECTION_LOG.md";
pub const REFLECTION_LOG_MAX_BYTES: usize = 32 * 1024;
pub const REFLECTION_LOG_KEEP_TAIL_BYTES: usize = 12 * 1024;
const ARCHIVE_POINTER_PREFIX: &str = "> 归档索引：";

const COMPACT_TRIAD_RUNS_LIMIT: usize = 6;
const COMPACT_TRIAD_TEXT_MAX_CHARS: usize = 180;
const DEFAULT_FRICTION_LIMIT: usize = 8;
const MAX_FRICTION_LIMIT: usize = 50;
const COMPACT_FRICTION_SAMPLES_LIMIT: usize = 2;
const COMPACT_FRICTION_SAMPLE_MAX_CHARS: usize = 120;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReflectionLogRotationReport {
    pub before_bytes: usize,
    pub after_bytes: usize,
    pub archived_bytes: usize,
    pub archive_path: PathBuf,
    pub archive_rel: String,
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

fn parse_friction_limit(args: &Value) -> usize {
    args.get("friction_limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).min(MAX_FRICTION_LIMIT))
        .unwrap_or(DEFAULT_FRICTION_LIMIT)
}

/// UTF-8 character-safe truncation: returns the string unchanged when it has at most
/// `max_chars` Unicode scalar values; otherwise keeps the leading `max_chars - 1`
/// characters plus `"…"` so the result is guaranteed `<= max_chars` chars.
fn truncate_utf8_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if s.char_indices().nth(max_chars).is_none() {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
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
/// short list of recent runs (default 6 runs with `id / agent_id / status / proposal_title /
/// outcome_reason / updated_at / step_count`), UTF-8 safe truncating long text fields to at
/// most 180 chars, stripping every agent's `role_lessons` details and each run's long
/// `steps[].summary` bodies. The full view stays available via `verbose_triad=true` or
/// `hub_trigger_evolution(action="overview")`.
fn compact_triad_overview(overview: crate::triad::TriadGlobalOverview) -> Value {
    let agents: Vec<Value> = overview
        .agents
        .iter()
        .map(|a| {
            let mut guard_status = a.guard_status.clone();
            guard_status.circuit_reason =
                truncate_utf8_chars(&guard_status.circuit_reason, COMPACT_TRIAD_TEXT_MAX_CHARS);
            json!({
                "agent_id": a.agent_id,
                "agent_name": a.agent_name,
                "is_hub": a.is_hub,
                "enabled": a.enabled,
                "baton": a.baton,
                "guard_status": guard_status,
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
        .take(COMPACT_TRIAD_RUNS_LIMIT)
        .map(|r| {
            json!({
                "id": r.id,
                "agent_id": r.agent_id,
                "status": r.status,
                "phase": r.phase,
                "proposal_kind": r.proposal_kind,
                "proposal_title": truncate_utf8_chars(&r.proposal_title, COMPACT_TRIAD_TEXT_MAX_CHARS),
                "outcome_reason": truncate_utf8_chars(&r.outcome_reason, COMPACT_TRIAD_TEXT_MAX_CHARS),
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

fn triad_overview_payload(
    overview: Option<crate::triad::TriadGlobalOverview>,
    verbose_triad: bool,
) -> Option<Value> {
    match overview {
        Some(ov) if !verbose_triad => Some(compact_triad_overview(ov)),
        other => other.map(|o| serde_json::to_value(o).unwrap_or(Value::Null)),
    }
}

/// Compact `recent_friction` rows for `hub_overview`: returns `(items, total_count)`.
/// When `verbose_friction` is false, caps `detail.samples` arrays to at most 2 entries
/// and truncates each sample safely by UTF-8 characters to at most 120 chars.
fn compact_recent_friction(
    rows: &[FrictionEventRow],
    limit: usize,
    verbose_friction: bool,
) -> (Vec<Value>, usize) {
    let total = rows.len();
    let capped_limit = limit.min(MAX_FRICTION_LIMIT);
    let items = rows
        .iter()
        .take(capped_limit)
        .map(|row| {
            let mut val = serde_json::to_value(row).unwrap_or(Value::Null);
            if !verbose_friction {
                if let Some(samples) = val
                    .get_mut("detail")
                    .and_then(Value::as_object_mut)
                    .and_then(|d| d.get_mut("samples"))
                    .and_then(Value::as_array_mut)
                {
                    samples.truncate(COMPACT_FRICTION_SAMPLES_LIMIT);
                    for sample in samples.iter_mut() {
                        match sample {
                            Value::String(s) => {
                                *s = truncate_utf8_chars(s, COMPACT_FRICTION_SAMPLE_MAX_CHARS);
                            }
                            other => {
                                let serialized = other.to_string();
                                if serialized.char_indices().nth(COMPACT_FRICTION_SAMPLE_MAX_CHARS).is_some() {
                                    *other = Value::String(truncate_utf8_chars(
                                        &serialized,
                                        COMPACT_FRICTION_SAMPLE_MAX_CHARS,
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            val
        })
        .collect();
    (items, total)
}

fn strip_archive_pointer_lines(raw: &str) -> String {
    let mut kept_lines: Vec<&str> = Vec::new();
    for line in raw.lines() {
        if line.trim_start().starts_with(ARCHIVE_POINTER_PREFIX) {
            continue;
        }
        kept_lines.push(line);
    }
    while kept_lines.last().is_some_and(|l| l.trim().is_empty()) {
        kept_lines.pop();
    }
    kept_lines.join("\n")
}

fn split_reflection_header_and_body(raw: &str) -> (String, &str) {
    for (pos, _) in raw.match_indices("\n## ") {
        let heading_start = pos + 1;
        let line_end = raw[heading_start..]
            .find('\n')
            .map(|off| heading_start + off)
            .unwrap_or(raw.len());
        let heading_line = raw[heading_start..line_end].trim();
        if heading_line.starts_with("## 复盘准则") {
            continue;
        }
        let header = strip_archive_pointer_lines(&raw[..heading_start]);
        return (header, &raw[heading_start..]);
    }
    if raw.starts_with("# ") {
        if let Some(pos) = raw.find("\n### ") {
            let start = pos + 1;
            let header = strip_archive_pointer_lines(&raw[..start]);
            return (header, &raw[start..]);
        }
        if let Some(pos) = raw.find("\n\n") {
            let start = pos + 2;
            let header = strip_archive_pointer_lines(&raw[..start]);
            return (header, &raw[start..]);
        }
        if let Some(pos) = raw.find('\n') {
            let start = pos + 1;
            let header = strip_archive_pointer_lines(&raw[..start]);
            return (header, &raw[start..]);
        }
    }
    (String::new(), raw)
}

fn pick_best_boundary(
    candidates: &[usize],
    body_len: usize,
    target: usize,
    max_tail_bytes: usize,
) -> Option<usize> {
    candidates
        .iter()
        .copied()
        .filter(|&idx| idx > 0 && idx < body_len && body_len - idx <= max_tail_bytes)
        .min_by_key(|&idx| (idx.abs_diff(target), std::cmp::Reverse(idx)))
}

fn find_reflection_split_index(
    body: &str,
    keep_tail_bytes: usize,
    max_tail_bytes: usize,
) -> Option<usize> {
    let body_len = body.len();
    if body_len <= 1 {
        return None;
    }
    let target = body_len.saturating_sub(keep_tail_bytes);
    let safe_max_tail = max_tail_bytes.max(1);

    let h2_bounds: Vec<usize> = body.match_indices("\n## ").map(|(pos, _)| pos + 1).collect();
    if let Some(idx) = pick_best_boundary(&h2_bounds, body_len, target, safe_max_tail) {
        return Some(idx);
    }

    let h3_bounds: Vec<usize> = body
        .match_indices("\n### ")
        .map(|(pos, _)| pos + 1)
        .collect();
    if let Some(idx) = pick_best_boundary(&h3_bounds, body_len, target, safe_max_tail) {
        return Some(idx);
    }

    let line_bounds: Vec<usize> = body.match_indices('\n').map(|(pos, _)| pos + 1).collect();
    if let Some(idx) = pick_best_boundary(&line_bounds, body_len, target, safe_max_tail) {
        return Some(idx);
    }

    // Fallback for a single unbroken line: split cleanly on a valid UTF-8 char boundary.
    let min_idx = body_len.saturating_sub(safe_max_tail).max(1);
    let mut idx = target.max(min_idx).min(body_len.saturating_sub(1));
    while idx < body_len && !body.is_char_boundary(idx) {
        idx += 1;
    }
    if idx == 0 || idx >= body_len {
        idx = target.max(1).min(body_len.saturating_sub(1));
        while idx > 0 && !body.is_char_boundary(idx) {
            idx -= 1;
        }
    }
    (idx > 0 && idx < body_len && body.is_char_boundary(idx)).then_some(idx)
}

/// Losslessly rotates `REFLECTION_LOG.md` when its size exceeds `max_bytes`:
/// appends older Markdown sections to sibling `archive/REFLECTION_LOG-YYYY-MM.md` first,
/// then atomically rewrites the hot file with the preserved header, an archive pointer,
/// and approximately the latest `keep_tail_bytes` of content.
pub fn rotate_reflection_log_if_needed(
    path: &Path,
    max_bytes: usize,
    keep_tail_bytes: usize,
) -> Result<Option<ReflectionLogRotationReport>, String> {
    rotate_reflection_log_if_needed_at(path, max_bytes, keep_tail_bytes, Utc::now())
}

pub(super) fn rotate_reflection_log_if_needed_at(
    path: &Path,
    max_bytes: usize,
    keep_tail_bytes: usize,
    now: DateTime<Utc>,
) -> Result<Option<ReflectionLogRotationReport>, String> {
    if max_bytes == 0 || !path.is_file() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("read reflection log '{}': {e}", path.display()))?;
    let before_bytes = raw.len();
    if before_bytes <= max_bytes {
        return Ok(None);
    }

    let (clean_header, raw_body) = split_reflection_header_and_body(&raw);
    let body = if clean_header.is_empty() {
        raw_body
            .strip_prefix(ARCHIVE_POINTER_PREFIX)
            .and_then(|rest| rest.find('\n').map(|pos| &rest[pos + 1..]))
            .unwrap_or(raw_body)
            .trim_start_matches('\n')
    } else {
        raw_body.trim_start_matches('\n')
    };

    let archive_name = format!("REFLECTION_LOG-{}.md", now.format("%Y-%m"));
    let archive_rel = format!("archive/{archive_name}");
    let pointer_sample = format!(
        "{ARCHIVE_POINTER_PREFIX}较早复盘记录已无损归档至 `{archive_rel}`（最近轮转：{}；本次归档 {} bytes）。",
        now.to_rfc3339(),
        body.len(),
    );
    let prefix_overhead = if clean_header.is_empty() {
        pointer_sample.len() + 4
    } else {
        clean_header.len() + pointer_sample.len() + 6
    };
    let effective_keep = keep_tail_bytes.min(max_bytes);
    let max_tail_bytes = if max_bytes > prefix_overhead {
        max_bytes - prefix_overhead
    } else {
        effective_keep.max(1)
    };

    let Some(split_idx) = find_reflection_split_index(body, effective_keep, max_tail_bytes) else {
        return Ok(None);
    };
    let archived_part = &body[..split_idx];
    let kept_tail = &body[split_idx..];
    let archived_trimmed = archived_part.trim_end_matches('\n');
    if archived_trimmed.is_empty() {
        return Ok(None);
    }
    let archived_bytes = archived_part.len();

    let archive_dir = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("archive");
    std::fs::create_dir_all(&archive_dir)
        .map_err(|e| format!("create reflection archive dir '{}': {e}", archive_dir.display()))?;
    let archive_path = archive_dir.join(&archive_name);

    let archive_exists_nonempty = archive_path
        .metadata()
        .map(|m| m.len() > 0)
        .unwrap_or(false);
    {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&archive_path)
            .map_err(|e| format!("open reflection archive '{}': {e}", archive_path.display()))?;
        if !archive_exists_nonempty {
            writeln!(
                f,
                "# 智能中枢 · 反思自省归档（REFLECTION_LOG-{}）\n",
                now.format("%Y-%m")
            )
            .map_err(|e| {
                format!(
                    "write reflection archive header '{}': {e}",
                    archive_path.display()
                )
            })?;
        } else {
            writeln!(f).map_err(|e| {
                format!(
                    "write reflection archive separator '{}': {e}",
                    archive_path.display()
                )
            })?;
        }
        writeln!(f, "{archived_trimmed}").map_err(|e| {
            format!(
                "append reflection archive '{}': {e}",
                archive_path.display()
            )
        })?;
        f.sync_all()
            .map_err(|e| format!("sync reflection archive '{}': {e}", archive_path.display()))?;
    }

    let pointer_line = format!(
        "{ARCHIVE_POINTER_PREFIX}较早复盘记录已无损归档至 `{archive_rel}`（最近轮转：{}；本次归档 {} bytes）。",
        now.to_rfc3339(),
        archived_bytes,
    );
    let kept_clean = kept_tail.trim_start_matches('\n').trim_end_matches('\n');
    let mut hot_content = String::with_capacity(prefix_overhead + kept_clean.len() + 8);
    if !clean_header.is_empty() {
        hot_content.push_str(&clean_header);
        hot_content.push_str("\n\n");
    }
    hot_content.push_str(&pointer_line);
    if !kept_clean.is_empty() {
        hot_content.push_str("\n\n");
        hot_content.push_str(kept_clean);
    }
    hot_content.push('\n');

    let tmp_path = path.with_extension("md.rotate.tmp");
    std::fs::write(&tmp_path, &hot_content)
        .map_err(|e| format!("write rotated temp file '{}': {e}", tmp_path.display()))?;
    std::fs::rename(&tmp_path, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        format!("replace rotated reflection log '{}': {e}", path.display())
    })?;

    Ok(Some(ReflectionLogRotationReport {
        before_bytes,
        after_bytes: hot_content.len(),
        archived_bytes,
        archive_path,
        archive_rel,
    }))
}

fn maybe_rotate_reflection_log_after_mutation(workspace_root: &Path, file: &str, doc: &mut Value) {
    if file.trim() != REFLECTION_LOG_FILE {
        return;
    }
    let path = mind::mind_dir(workspace_root).join(REFLECTION_LOG_FILE);
    match rotate_reflection_log_if_needed(
        &path,
        REFLECTION_LOG_MAX_BYTES,
        REFLECTION_LOG_KEEP_TAIL_BYTES,
    ) {
        Ok(Some(report)) => {
            tracing::info!(
                before_bytes = report.before_bytes,
                after_bytes = report.after_bytes,
                archived_bytes = report.archived_bytes,
                archive = %report.archive_rel,
                "auto-rotated REFLECTION_LOG.md into archive"
            );
            if let Some(obj) = doc.as_object_mut() {
                obj.insert("size_bytes".to_owned(), json!(report.after_bytes));
                if let Ok(text) = std::fs::read_to_string(&path) {
                    obj.insert("total_lines".to_owned(), json!(text.lines().count()));
                }
                obj.insert("rotated".to_owned(), json!(true));
                obj.insert("archive_file".to_owned(), json!(report.archive_rel));
                obj.insert("archived_bytes".to_owned(), json!(report.archived_bytes));
            }
        }
        Ok(None) => {}
        Err(err) => {
            tracing::warn!(%err, "failed auto-rotating REFLECTION_LOG.md");
        }
    }
}

fn json_out(v: Value) -> ToolExecutionOutput {
    ToolExecutionOutput::ok_json(v)
}

fn def_hub_overview() -> ToolDefinition {
    ToolDefinition {
        name: "hub_overview".into(),
        description: "获取系统全局只读态势快照（中枢守护策略、待决选择与审批、专家团、插件、项目、工单自治、在线设备与三方进化概览）。默认精简：devices 仅在线设备（附 devices_online_count/devices_offline_count/devices_count 摘要），triad_overview 剥离 role_lessons 明细与 runs[].steps 全文（最近 6 条 run 截断长文本至 180 字符，附 runs_total，完整细节用 verbose_triad=true 或 hub_trigger_evolution(action=\"overview\")），recent_friction 默认返回最近 8 条且 detail.samples 限 2 条×120 字符（附 recent_friction_total）。include_offline=true 返回全量设备；verbose_triad=true 返回完整三方进化概览；friction_limit(默认8，最大50)/verbose_friction=true 控制摩擦事件详情。".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "include_offline": { "type": "boolean", "default": false, "description": "包含离线设备（默认仅在线设备）" },
                "verbose_triad": { "type": "boolean", "default": false, "description": "返回完整 triad_overview（默认紧凑摘要，最近 6 条 run）" },
                "friction_limit": { "type": "integer", "default": 8, "minimum": 0, "maximum": 50, "description": "返回 recent_friction 条数上限（默认 8，最大 50）" },
                "verbose_friction": { "type": "boolean", "default": false, "description": "返回完整 recent_friction detail.samples（默认每条最多 2 条样本、单条 120 字符）" }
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

    #[test]
    fn compact_triad_overview_caps_runs_at_6_and_truncates_utf8_long_fields() {
        let mut ov = overview();
        let long_cn_reason = "中文故障根因说明".repeat(40); // 320 chars > 180
        let long_cn_title = "三方进化长标题提案".repeat(30); // 270 chars > 180
        ov.agents[0].guard_status.circuit_reason = long_cn_reason.clone();
        ov.runs = (0..10)
            .map(|i| {
                let mut r = run(&format!("r{i}"), 3);
                r.outcome_reason = format!("第{i}轮：{long_cn_reason}");
                r.proposal_title = format!("提案{i}：{long_cn_title}");
                r
            })
            .collect();

        let compact = triad_overview_payload(Some(ov.clone()), false).unwrap();
        assert_eq!(compact["compact"], Value::Bool(true));
        assert_eq!(compact["runs_total"], json!(10));
        let runs = compact["runs"].as_array().unwrap();
        assert_eq!(runs.len(), COMPACT_TRIAD_RUNS_LIMIT);
        for r in runs {
            let reason = r["outcome_reason"].as_str().unwrap();
            assert!(
                reason.chars().count() <= COMPACT_TRIAD_TEXT_MAX_CHARS,
                "outcome_reason exceeded 180 chars: {}",
                reason.chars().count()
            );
            assert!(reason.ends_with('…'));

            let title = r["proposal_title"].as_str().unwrap();
            assert!(
                title.chars().count() <= COMPACT_TRIAD_TEXT_MAX_CHARS,
                "proposal_title exceeded 180 chars: {}",
                title.chars().count()
            );
            assert!(title.ends_with('…'));
        }
        let circuit_reason = compact["agents"][0]["guard_status"]["circuit_reason"]
            .as_str()
            .unwrap();
        assert!(circuit_reason.chars().count() <= COMPACT_TRIAD_TEXT_MAX_CHARS);
        assert!(circuit_reason.ends_with('…'));

        // verbose_triad=true keeps full runs, untruncated text, steps, and role_lessons
        let verbose = triad_overview_payload(Some(ov), true).unwrap();
        assert!(verbose.get("compact").is_none());
        let verbose_runs = verbose["runs"].as_array().unwrap();
        assert_eq!(verbose_runs.len(), 10);
        assert_eq!(
            verbose_runs[0]["outcome_reason"].as_str().unwrap(),
            format!("第0轮：{long_cn_reason}")
        );
        assert_eq!(verbose_runs[0]["steps"].as_array().unwrap().len(), 3);
        assert!(verbose["agents"][0]["role_lessons"].is_object());
    }

    fn friction_row(id: i64, sample_count: usize, sample_body: &str) -> FrictionEventRow {
        let samples: Vec<String> = (0..sample_count)
            .map(|i| format!("样本{i}：{sample_body}"))
            .collect();
        FrictionEventRow {
            id,
            agent_id: "intelligence-hub".into(),
            session_id: "mind-ops".into(),
            turn_span_id: format!("span-{id}"),
            kind: "cold_discovery_tax".into(),
            severity: "medium".into(),
            count: sample_count as i64,
            detail: json!({
                "discovery_bash_calls": sample_count,
                "samples": samples,
            }),
            created_at: "2026-12-09T01:00:00Z".into(),
        }
    }

    #[test]
    fn compact_recent_friction_applies_limits_and_utf8_sample_truncation() {
        assert_eq!(parse_friction_limit(&json!({})), DEFAULT_FRICTION_LIMIT);
        assert_eq!(parse_friction_limit(&json!({ "friction_limit": 3 })), 3);
        assert_eq!(
            parse_friction_limit(&json!({ "friction_limit": 200 })),
            MAX_FRICTION_LIMIT
        );
        assert_eq!(parse_friction_limit(&json!({ "friction_limit": 0 })), 0);

        let long_sample = "反复探查数据库表结构与日志路径".repeat(15); // 210 chars > 120
        let rows: Vec<FrictionEventRow> = (1..=15)
            .map(|i| friction_row(i, 4, &long_sample))
            .collect();

        // Default compact mode: 8 items, max 2 samples, each <= 120 UTF-8 chars
        let (compact_items, total) =
            compact_recent_friction(&rows, DEFAULT_FRICTION_LIMIT, false);
        assert_eq!(total, 15);
        assert_eq!(compact_items.len(), 8);
        for item in &compact_items {
            let samples = item["detail"]["samples"].as_array().unwrap();
            assert_eq!(samples.len(), COMPACT_FRICTION_SAMPLES_LIMIT);
            for s in samples {
                let text = s.as_str().unwrap();
                assert!(
                    text.chars().count() <= COMPACT_FRICTION_SAMPLE_MAX_CHARS,
                    "sample exceeded 120 chars: {}",
                    text.chars().count()
                );
                assert!(text.ends_with('…'));
            }
        }

        // verbose_friction=true with custom friction_limit keeps full samples
        let (verbose_items, verbose_total) = compact_recent_friction(&rows, 12, true);
        assert_eq!(verbose_total, 15);
        assert_eq!(verbose_items.len(), 12);
        let first_samples = verbose_items[0]["detail"]["samples"].as_array().unwrap();
        assert_eq!(first_samples.len(), 4);
        assert_eq!(
            first_samples[0].as_str().unwrap(),
            format!("样本0：{long_sample}")
        );
    }

    #[test]
    fn def_hub_overview_schema_includes_new_compaction_parameters() {
        let def = def_hub_overview();
        let props = def.parameters["properties"].as_object().unwrap();
        assert!(props.contains_key("include_offline"));
        assert!(props.contains_key("verbose_triad"));
        assert!(props.contains_key("friction_limit"));
        assert!(props.contains_key("verbose_friction"));
    }
}

#[cfg(test)]
mod reflection_log_rotation_tests {
    use super::*;
    use chrono::TimeZone;
    use tempfile::tempdir;

    fn sample_reflection_header() -> String {
        "# 智能中枢 · 反思自省与自我迭代账本（REFLECTION_LOG）\n\n\
         > 定位：中枢对自身代决准确率、超时归因、工具摩擦、Triad 进化效果与自我改进动作的持续复盘。\n\n\
         ## 复盘准则\n\
         1. 每次后台分诊超时、误判或升级延迟，必须追查根因并提出具体改进措施；\n\
         2. 发现系统级缺陷时立即向对应项目提报结构化 Bug 任务或调整策略参数；\n\
         3. 提炼可复用的判断偏好写入热记忆，并将需要内核自进化的洞见同步喂给 Triad。\n"
            .to_owned()
    }

    #[test]
    fn rotate_reflection_log_auto_archives_losslessly_and_is_idempotent() {
        let dir = tempdir().unwrap();
        let mind_root = mind::mind_dir(dir.path());
        std::fs::create_dir_all(&mind_root).unwrap();
        let log_path = mind_root.join(REFLECTION_LOG_FILE);

        let mut content = sample_reflection_header();
        let mut markers = Vec::new();
        for i in 1..=24 {
            let marker = format!("UNIQUE_ENTRY_MARKER_{i:02}_中文复盘摘要");
            markers.push(marker.clone());
            content.push_str(&format!(
                "\n## 2026-12-08 {:02}:00Z · self_heal（第 {i} 轮）\n\
                 - 唯一标记：{marker}\n\
                 - 详细内容：{}\n",
                i % 24,
                "排查熔断、摩擦事件与泳道状态的完整中文取证记录。".repeat(35),
            ));
        }
        assert!(
            content.len() > REFLECTION_LOG_MAX_BYTES,
            "fixture must exceed 32 KB threshold, got {}",
            content.len()
        );
        std::fs::write(&log_path, &content).unwrap();

        let fixed_now = Utc.with_ymd_and_hms(2026, 12, 9, 1, 45, 0).unwrap();
        let report = rotate_reflection_log_if_needed_at(
            &log_path,
            REFLECTION_LOG_MAX_BYTES,
            REFLECTION_LOG_KEEP_TAIL_BYTES,
            fixed_now,
        )
        .unwrap()
        .expect("oversized REFLECTION_LOG.md must rotate");

        assert!(report.before_bytes > REFLECTION_LOG_MAX_BYTES);
        assert!(
            report.after_bytes <= REFLECTION_LOG_MAX_BYTES,
            "hot file after rotation must be <= max_bytes, got {}",
            report.after_bytes
        );
        assert_eq!(report.archive_rel, "archive/REFLECTION_LOG-2026-12.md");
        assert!(report.archive_path.is_file());

        let hot = std::fs::read_to_string(&log_path).unwrap();
        let archived = std::fs::read_to_string(&report.archive_path).unwrap();

        // Top header and archive pointer preserved
        assert!(hot.contains("# 智能中枢 · 反思自省与自我迭代账本"));
        assert!(hot.contains("## 复盘准则"));
        assert!(hot.contains("archive/REFLECTION_LOG-2026-12.md"));
        assert_eq!(hot.matches(ARCHIVE_POINTER_PREFIX).count(), 1);

        // Zero data loss: every single section marker exists in archive or hot (partitioned)
        let mut in_archive = 0usize;
        let mut in_hot = 0usize;
        for marker in &markers {
            let a = archived.contains(marker);
            let h = hot.contains(marker);
            assert!(
                a ^ h,
                "marker {marker} must appear in exactly one of archive({a}) or hot({h})"
            );
            if a {
                in_archive += 1;
            } else {
                in_hot += 1;
            }
        }
        assert!(in_archive > 0 && in_hot > 0);
        // Latest entry stays in hot file; oldest entry moved to archive
        assert!(archived.contains(&markers[0]));
        assert!(hot.contains(markers.last().unwrap()));

        // Idempotency: immediate second rotation is a no-op
        let second = rotate_reflection_log_if_needed_at(
            &log_path,
            REFLECTION_LOG_MAX_BYTES,
            REFLECTION_LOG_KEEP_TAIL_BYTES,
            fixed_now,
        )
        .unwrap();
        assert!(second.is_none(), "second rotation under threshold must be no-op");

        // Growing past threshold again appends to archive without duplicating pointer or losing prior archive
        let mut grown = hot;
        let mut extra_markers = Vec::new();
        for i in 25..=44 {
            let marker = format!("SECOND_WAVE_MARKER_{i:02}_二轮中文记录");
            extra_markers.push(marker.clone());
            grown.push_str(&format!(
                "\n## 2026-12-09 {:02}:10Z · self_reflect（第 {i} 轮）\n\
                 - 唯一标记：{marker}\n\
                 - 详细内容：{}\n",
                i % 24,
                "二轮复盘记录验证多次滚动归档的幂等与零丢失。".repeat(35),
            ));
        }
        std::fs::write(&log_path, &grown).unwrap();
        let third = rotate_reflection_log_if_needed_at(
            &log_path,
            REFLECTION_LOG_MAX_BYTES,
            REFLECTION_LOG_KEEP_TAIL_BYTES,
            fixed_now,
        )
        .unwrap()
        .expect("second overflow must rotate");
        assert!(third.after_bytes <= REFLECTION_LOG_MAX_BYTES);

        let hot2 = std::fs::read_to_string(&log_path).unwrap();
        let archived2 = std::fs::read_to_string(&third.archive_path).unwrap();
        assert_eq!(
            hot2.matches(ARCHIVE_POINTER_PREFIX).count(),
            1,
            "pointer line must not duplicate across rotations"
        );
        assert!(
            !archived2.contains(ARCHIVE_POINTER_PREFIX),
            "archive pointer must not leak into archive file"
        );
        for marker in markers.iter().chain(extra_markers.iter()) {
            assert!(
                archived2.contains(marker) ^ hot2.contains(marker),
                "marker {marker} lost or duplicated after second rotation"
            );
        }
    }

    #[test]
    fn rotate_reflection_log_handles_utf8_h3_and_single_line_fallbacks() {
        let dir = tempdir().unwrap();
        let fixed_now = Utc.with_ymd_and_hms(2026, 12, 9, 2, 0, 0).unwrap();

        // 1. Only ### subsections, no ## headings
        let h3_path = dir.path().join("REFLECTION_LOG.md");
        let mut h3_content = "# 日志标题\n".to_owned();
        for i in 1..=10 {
            h3_content.push_str(&format!(
                "\n### 小节 {i}（中文子标题）\n{}\n",
                "子节正文内容".repeat(40)
            ));
        }
        std::fs::write(&h3_path, &h3_content).unwrap();
        let rep = rotate_reflection_log_if_needed_at(&h3_path, 2048, 800, fixed_now)
            .unwrap()
            .expect("h3-only log must rotate");
        let h3_hot = std::fs::read_to_string(&h3_path).unwrap();
        let h3_arch = std::fs::read_to_string(&rep.archive_path).unwrap();
        assert!(h3_hot.len() <= 2048);
        assert!(h3_arch.contains("### 小节 1（中文子标题）"));
        assert!(h3_hot.contains("### 小节 10（中文子标题）"));

        // 2. Single unbroken multi-byte UTF-8 line (no newlines at all)
        let dir2 = tempdir().unwrap();
        let single_path = dir2.path().join("REFLECTION_LOG.md");
        let single_line = "中枢自愈稳态验证中文字符".repeat(200); // 7200 bytes, 0 newlines
        std::fs::write(&single_path, &single_line).unwrap();
        let rep2 = rotate_reflection_log_if_needed_at(&single_path, 2048, 600, fixed_now)
            .unwrap()
            .expect("single-line utf8 log must rotate safely without panicking");
        assert!(rep2.after_bytes <= 2048);
        let hot_line = std::fs::read_to_string(&single_path).unwrap();
        let arch_line = std::fs::read_to_string(&rep2.archive_path).unwrap();
        let kept_payload = hot_line.lines().last().unwrap();
        let arch_payload = arch_line.lines().last().unwrap();
        assert_eq!(
            format!("{arch_payload}{kept_payload}"),
            single_line,
            "single-line UTF-8 split must be byte-exact and lossless"
        );
    }

    #[test]
    fn mutation_hook_rotates_reflection_log_and_leaves_other_mind_files_untouched() {
        let dir = tempdir().unwrap();
        let _ = mind::ensure_mind_bootstrapped(dir.path()).unwrap();

        let huge_section = format!(
            "## 2026-12-09 01:50Z · self_heal\n- {}\n\n## 2026-12-09 01:55Z · self_heal\n- 尾段保留内容\n",
            "长反思记录正文".repeat(2500)
        );
        let mut refl_doc = mind::append_mind_file(dir.path(), REFLECTION_LOG_FILE, &huge_section).unwrap();
        maybe_rotate_reflection_log_after_mutation(dir.path(), REFLECTION_LOG_FILE, &mut refl_doc);
        assert_eq!(refl_doc["rotated"], Value::Bool(true));
        assert!(refl_doc["size_bytes"].as_u64().unwrap() as usize <= REFLECTION_LOG_MAX_BYTES);

        let mut plan_doc = mind::append_mind_file(dir.path(), "EXECUTION_PLAN.md", &huge_section).unwrap();
        maybe_rotate_reflection_log_after_mutation(dir.path(), "EXECUTION_PLAN.md", &mut plan_doc);
        assert!(plan_doc.get("rotated").is_none());
    }
}
