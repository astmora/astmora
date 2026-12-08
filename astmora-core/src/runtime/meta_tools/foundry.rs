use chrono::Utc;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::{
    domain::{
        infer_agent_category, is_protected_system_agent_id, AgentConfig, DomainError,
        SessionEngine, HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    memory::{MemoryKind, MemoryScope, MemoryTier},
};

use super::{opt_string_vec, parse_trigger_arg, str_arg};
use crate::runtime::{engine::Runtime, events::RuntimeEvent, tools::ToolExecutionOutput};

impl Runtime {
    /// Meta-Tool 3: `agent_foundry`
    /// Spawn specialist agents along the 4 empowerment axes or from blueprints, hot-patch
    /// capability packs/skills at runtime, update configuration, and cleanly retire agents
    /// with zero domain asset loss.
    pub(in crate::runtime) async fn exec_agent_foundry(
        &self,
        hub: &AgentConfig,
        args: &Value,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();

        match action.as_str() {
            "list" => match self.agents.list() {
                Ok(agents) => {
                    let enriched: Vec<Value> = agents
                        .into_iter()
                        .map(|a| {
                            let session_count = self
                                .sessions
                                .list(&a.id)
                                .map(|s| s.len())
                                .unwrap_or(0);
                            let active_schedules = self
                                .schedules
                                .list(Some(&a.id), false, 50)
                                .map(|s| s.len())
                                .unwrap_or(0);
                            let status = if self.is_agent_active(&a.id) {
                                "running"
                            } else {
                                "idle"
                            };
                            json!({
                                "agent": a,
                                "category": a.effective_category(),
                                "status": status,
                                "session_count": session_count,
                                "active_schedule_count": active_schedules,
                            })
                        })
                        .collect();
                    ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "agents": enriched,
                    }))
                }
                Err(e) => ToolExecutionOutput::err(e.to_string()),
            },
            "inspect" => {
                let Some(target_id) = str_arg(args, "agent_id").or_else(|| str_arg(args, "id"))
                else {
                    return ToolExecutionOutput::err("missing required parameter: agent_id");
                };
                let target = match self.agents.get(target_id) {
                    Ok(a) => a,
                    Err(e) => return ToolExecutionOutput::err(e.to_string()),
                };
                let sessions = self.sessions.list(&target.id).unwrap_or_default();
                let schedules = self
                    .schedules
                    .list(Some(&target.id), false, 50)
                    .unwrap_or_default();
                let links = self
                    .collab
                    .list_links(Some(&target.id), None, false, 50)
                    .unwrap_or_default();
                let hot_memory = self
                    .memory
                    .read_hot(&MemoryScope::Agent(target.id.clone()))
                    .unwrap_or_default();
                ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "agent": target,
                    "sessions": sessions,
                    "active_schedules": schedules,
                    "active_direct_links": links,
                    "hot_memory": hot_memory,
                }))
            }
            "create" => {
                let Some(agent_id) = str_arg(args, "agent_id").or_else(|| str_arg(args, "id"))
                else {
                    return ToolExecutionOutput::err("missing required parameter: agent_id");
                };
                if agent_id == HUB_AGENT_ID {
                    return ToolExecutionOutput::err("cannot recreate primordial intelligence-hub");
                }
                let trigger = match parse_trigger_arg(args.get("trigger")) {
                    Ok(t) => t.unwrap_or_default(),
                    Err(e) => return ToolExecutionOutput::err(e),
                };
                let engine = match str_arg(args, "engine") {
                    Some(raw) => match SessionEngine::parse(raw) {
                        Ok(eng) => eng,
                        Err(e) => return ToolExecutionOutput::err(e.to_string()),
                    },
                    None => SessionEngine::Api,
                };
                let plugins = opt_string_vec(args, "plugins").unwrap_or_default();
                let category = str_arg(args, "category")
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| infer_agent_category(false, agent_id, &plugins));
                let permission_mode = match crate::capability::normalize_blueprint_permission_mode(
                    str_arg(args, "permission_mode"),
                ) {
                    Ok(pm) => pm,
                    Err(e) => return ToolExecutionOutput::err(e.to_string()),
                };
                let now = Utc::now();
                let cfg = AgentConfig {
                    id: agent_id.to_owned(),
                    name: str_arg(args, "name").unwrap_or(agent_id).to_owned(),
                    nickname: crate::domain::agent::normalize_agent_nickname(str_arg(args, "nickname")),
                    description: str_arg(args, "description").unwrap_or("").to_owned(),
                    category,
                    blueprint_id: None,
                    blueprint_version: None,
                    permission_mode,
                    is_hub: false,
                    model: str_arg(args, "model").map(ToOwned::to_owned),
                    review_enabled: true,
                    reviewer_model: str_arg(args, "reviewer_model")
                        .or_else(|| str_arg(args, "coach_model"))
                        .map(ToOwned::to_owned),
                    guardian_model: str_arg(args, "guardian_model").map(ToOwned::to_owned),
                    builder_model: str_arg(args, "builder_model").map(ToOwned::to_owned),
                    reasoning_effort: str_arg(args, "reasoning_effort").map(ToOwned::to_owned),
                    engine,
                    device_id: crate::domain::agent::normalize_device_id(str_arg(args, "device_id")),
                    workspace: crate::domain::agent::normalize_workspace_dir(
                        str_arg(args, "workspace").or_else(|| str_arg(args, "work_dir")),
                    ),
                    persona: str_arg(args, "persona").unwrap_or("").to_owned(),
                    workflow: str_arg(args, "workflow").unwrap_or("").to_owned(),
                    extra_skills: opt_string_vec(args, "extra_skills").unwrap_or_default(),
                    plugins,
                    trigger,
                    owned_projects: opt_string_vec(args, "owned_projects").unwrap_or_default(),
                    collab_peers: opt_string_vec(args, "collab_peers").unwrap_or_default(),
                    system_prompt: str_arg(args, "system_prompt").map(ToOwned::to_owned),
                    created_at: now,
                    updated_at: now,
                };
                self.finish_spawn_agent(hub, cfg, str_arg(args, "seed_memory"), None, events)
                    .await
            }
            "create_from_blueprint" => {
                let Some(bp_id) = str_arg(args, "blueprint_id") else {
                    return ToolExecutionOutput::err("missing required parameter: blueprint_id");
                };
                let bp = match self.capabilities.load_blueprint(bp_id) {
                    Ok(Some(b)) => b,
                    Ok(None) => {
                        return ToolExecutionOutput::err(format!("blueprint not found: {bp_id}"))
                    }
                    Err(e) => return ToolExecutionOutput::err(e.to_string()),
                };
                let agent_id = str_arg(args, "agent_id")
                    .or_else(|| str_arg(args, "id"))
                    .unwrap_or(&bp.id);
                if agent_id == HUB_AGENT_ID {
                    return ToolExecutionOutput::err("cannot overwrite primordial intelligence-hub");
                }
                let trigger = match parse_trigger_arg(args.get("trigger")) {
                    Ok(Some(t)) => t,
                    Ok(None) => bp.trigger,
                    Err(e) => return ToolExecutionOutput::err(e),
                };
                let mut extra_skills = opt_string_vec(args, "extra_skills")
                    .unwrap_or_else(|| bp.extra_skills.clone());
                if let Some(add) = opt_string_vec(args, "add_skills") {
                    for s in add {
                        if !extra_skills.iter().any(|x| x == &s) {
                            extra_skills.push(s);
                        }
                    }
                }
                let mut plugins =
                    opt_string_vec(args, "plugins").unwrap_or_else(|| bp.plugins.clone());
                if let Some(add) = opt_string_vec(args, "add_plugins") {
                    for p in add {
                        if !plugins.iter().any(|x| x.eq_ignore_ascii_case(&p)) {
                            plugins.push(p);
                        }
                    }
                }
                let engine = match str_arg(args, "engine") {
                    Some(raw) => match SessionEngine::parse(raw) {
                        Ok(eng) => eng,
                        Err(e) => return ToolExecutionOutput::err(e.to_string()),
                    },
                    None => bp.default_engine.clone(),
                };
                let permission_mode = match str_arg(args, "permission_mode") {
                    Some(raw) => match crate::capability::normalize_blueprint_permission_mode(Some(raw)) {
                        Ok(pm) => pm,
                        Err(e) => return ToolExecutionOutput::err(e.to_string()),
                    },
                    None => bp.permission_mode.clone(),
                };
                let category = str_arg(args, "category")
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| bp.effective_category());
                let now = Utc::now();
                let cfg = AgentConfig {
                    id: agent_id.to_owned(),
                    name: str_arg(args, "name")
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| bp.name.clone()),
                    nickname: crate::domain::agent::normalize_agent_nickname(str_arg(args, "nickname")),
                    description: str_arg(args, "description")
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| bp.description.clone()),
                    category,
                    blueprint_id: Some(bp.id.clone()),
                    blueprint_version: Some(bp.effective_version()),
                    permission_mode,
                    is_hub: false,
                    model: str_arg(args, "model")
                        .map(ToOwned::to_owned)
                        .or_else(|| bp.model.clone()),
                    review_enabled: true,
                    reviewer_model: str_arg(args, "reviewer_model")
                        .or_else(|| str_arg(args, "coach_model"))
                        .map(ToOwned::to_owned),
                    guardian_model: str_arg(args, "guardian_model").map(ToOwned::to_owned),
                    builder_model: str_arg(args, "builder_model").map(ToOwned::to_owned),
                    reasoning_effort: str_arg(args, "reasoning_effort")
                        .map(ToOwned::to_owned)
                        .or_else(|| bp.reasoning_effort.clone()),
                    engine,
                    device_id: crate::domain::agent::normalize_device_id(str_arg(args, "device_id")),
                    workspace: crate::domain::agent::normalize_workspace_dir(
                        str_arg(args, "workspace").or_else(|| str_arg(args, "work_dir")),
                    ),
                    persona: str_arg(args, "persona")
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| bp.persona.clone()),
                    workflow: str_arg(args, "workflow")
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| bp.workflow.clone()),
                    extra_skills,
                    plugins,
                    trigger,
                    owned_projects: opt_string_vec(args, "owned_projects")
                        .unwrap_or_else(|| bp.default_owned_projects.clone()),
                    collab_peers: opt_string_vec(args, "collab_peers").unwrap_or_default(),
                    system_prompt: str_arg(args, "system_prompt")
                        .map(ToOwned::to_owned)
                        .or_else(|| bp.system_prompt.clone()),
                    created_at: now,
                    updated_at: now,
                };
                self.finish_spawn_agent(
                    hub,
                    cfg,
                    str_arg(args, "seed_memory"),
                    Some(&bp.id),
                    events,
                )
                .await
            }
            "sync_from_blueprint" => {
                let Some(target_id) = str_arg(args, "agent_id").or_else(|| str_arg(args, "id"))
                else {
                    return ToolExecutionOutput::err("missing required parameter: agent_id");
                };
                let sync_prompt = args
                    .get("sync_prompt")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                match self.sync_agent_from_blueprint(
                    target_id,
                    str_arg(args, "blueprint_id"),
                    sync_prompt,
                    events,
                ) {
                    Ok(summary) => ToolExecutionOutput::ok_json(summary),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "patch_capabilities" => {
                let Some(target_id) = str_arg(args, "agent_id").or_else(|| str_arg(args, "id"))
                else {
                    return ToolExecutionOutput::err("missing required parameter: agent_id");
                };
                let mut target = match self.agents.get(target_id) {
                    Ok(a) => a,
                    Err(e) => return ToolExecutionOutput::err(e.to_string()),
                };

                if let Some(set_skills) = opt_string_vec(args, "set_skills")
                    .or_else(|| opt_string_vec(args, "extra_skills"))
                {
                    target.extra_skills = set_skills;
                }
                if let Some(add_skills) = opt_string_vec(args, "add_skills") {
                    for s in add_skills {
                        if !target.extra_skills.iter().any(|x| x == &s) {
                            target.extra_skills.push(s);
                        }
                    }
                }
                if let Some(remove_skills) = opt_string_vec(args, "remove_skills") {
                    target
                        .extra_skills
                        .retain(|s| !remove_skills.iter().any(|r| r == s));
                }

                if let Some(set_plugins) = opt_string_vec(args, "set_plugins")
                    .or_else(|| opt_string_vec(args, "plugins"))
                {
                    target.plugins = set_plugins;
                }
                if let Some(add_plugins) = opt_string_vec(args, "add_plugins") {
                    for p in add_plugins {
                        if !target.plugins.iter().any(|x| x.eq_ignore_ascii_case(&p)) {
                            target.plugins.push(p);
                        }
                    }
                }
                if let Some(remove_plugins) = opt_string_vec(args, "remove_plugins") {
                    target
                        .plugins
                        .retain(|p| !remove_plugins.iter().any(|r| r.eq_ignore_ascii_case(p)));
                }

                target.updated_at = Utc::now();
                if let Err(e) = self.agents.save(&target) {
                    return ToolExecutionOutput::err(e.to_string());
                }
                let _ = self.archive.record_event(
                    &hub.id,
                    MAIN_SESSION_ID,
                    "agent_capabilities_patched",
                    &json!({
                        "target_agent_id": target.id,
                        "extra_skills": target.extra_skills,
                        "plugins": target.plugins,
                    }),
                );
                self.publish_event(
                    &hub.id,
                    &events.cloned(),
                    RuntimeEvent::AgentMutated {
                        action: "patched_capabilities".into(),
                        target_agent_id: target.id.clone(),
                    },
                );
                ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "agent": target,
                }))
            }
            "update" => {
                let Some(target_id) = str_arg(args, "agent_id").or_else(|| str_arg(args, "id"))
                else {
                    return ToolExecutionOutput::err("missing required parameter: agent_id");
                };
                let mut target = match self.agents.get(target_id) {
                    Ok(a) => a,
                    Err(e) => return ToolExecutionOutput::err(e.to_string()),
                };
                if let Some(name) = str_arg(args, "name") {
                    target.name = name.to_owned();
                }
                if let Some(desc) = args.get("description").and_then(Value::as_str) {
                    target.description = desc.trim().to_owned();
                }
                if let Some(category) = str_arg(args, "category") {
                    target.category = category.to_owned();
                }
                if let Some(persona) = str_arg(args, "persona") {
                    target.persona = persona.to_owned();
                }
                if let Some(workflow) = str_arg(args, "workflow") {
                    target.workflow = workflow.to_owned();
                }
                match parse_trigger_arg(args.get("trigger")) {
                    Ok(Some(t)) => target.trigger = t,
                    Ok(None) => {}
                    Err(e) => return ToolExecutionOutput::err(e),
                }
                if let Some(projects) = opt_string_vec(args, "owned_projects") {
                    target.owned_projects = projects;
                }
                if let Some(peers) = opt_string_vec(args, "collab_peers") {
                    target.collab_peers = peers;
                }
                if let Some(plugins) = opt_string_vec(args, "plugins") {
                    target.plugins = plugins;
                }
                if let Some(val) = args.get("model") {
                    target.model = val
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned);
                }
                if let Some(enabled) = args.get("review_enabled").and_then(Value::as_bool) {
                    target.review_enabled = enabled;
                }
                if let Some(val) = args.get("reviewer_model") {
                    target.reviewer_model = val
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned);
                }
                if let Some(val) = args.get("guardian_model") {
                    target.guardian_model = val
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned);
                }
                if let Some(val) = args.get("builder_model") {
                    target.builder_model = val
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned);
                }
                if let Some(val) = args.get("reasoning_effort") {
                    target.reasoning_effort = val
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned);
                }
                if let Some(val) = args.get("permission_mode") {
                    match crate::capability::normalize_blueprint_permission_mode(val.as_str()) {
                        Ok(pm) => target.permission_mode = pm,
                        Err(e) => return ToolExecutionOutput::err(e.to_string()),
                    }
                }
                if let Some(val) = args.get("engine") {
                    let raw = val.as_str().unwrap_or("");
                    match SessionEngine::parse(raw) {
                        Ok(eng) => target.engine = eng,
                        Err(e) => return ToolExecutionOutput::err(e.to_string()),
                    }
                }
                if let Some(val) = args.get("device_id") {
                    if !target.is_hub {
                        target.device_id =
                            crate::domain::agent::normalize_device_id(val.as_str());
                    }
                }
                if let Some(val) = args.get("workspace").or_else(|| args.get("work_dir")) {
                    target.workspace =
                        crate::domain::agent::normalize_workspace_dir(val.as_str());
                }
                if let Some(val) = args.get("system_prompt") {
                    target.system_prompt = val
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned);
                }
                target.updated_at = Utc::now();
                if let Err(e) = self.agents.save(&target) {
                    return ToolExecutionOutput::err(e.to_string());
                }
                self.publish_event(
                    &hub.id,
                    &events.cloned(),
                    RuntimeEvent::AgentMutated {
                        action: "updated".into(),
                        target_agent_id: target.id.clone(),
                    },
                );
                ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "agent": target,
                }))
            }
            "retire" => {
                let Some(target_id) = str_arg(args, "agent_id").or_else(|| str_arg(args, "id"))
                else {
                    return ToolExecutionOutput::err("missing required parameter: agent_id");
                };
                match self.retire_agent(target_id, events).await {
                    Ok(summary) => ToolExecutionOutput::ok_json(summary),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            other => ToolExecutionOutput::err(format!(
                "invalid agent_foundry action '{other}' (expected list|inspect|create|create_from_blueprint|sync_from_blueprint|patch_capabilities|update|retire)"
            )),
        }
    }

    /// Cleanly retire a derived agent while strictly preserving its `domains/<project>/`
    /// hot memories & skills as well as immutable SQLite `chat_history` and `memory_records`.
    pub async fn retire_agent(
        &self,
        target_id: &str,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<Value, DomainError> {
        let target = self.agents.get(target_id)?;
        if target.is_hub || is_protected_system_agent_id(&target.id) {
            return Err(DomainError::ProtectedHub(target.id));
        }

        // Stop any running sessions and release pooled ACP subprocesses for this agent first.
        let _ = self.stop(&target.id, MAIN_SESSION_ID);
        self.acp.close_window(&target.id, MAIN_SESSION_ID).await;
        for sess in self.sessions.list(&target.id).unwrap_or_default() {
            let _ = self.stop(&target.id, &sess.id);
            self.acp.close_window(&target.id, &sess.id).await;
        }

        // Cancel all active schedules owned by this agent.
        let mut cancelled_schedules = 0usize;
        for sched in self
            .schedules
            .list(Some(&target.id), false, 200)
            .unwrap_or_default()
        {
            if self.cancel_schedule(&sched.id, None, events).is_ok() {
                cancelled_schedules += 1;
            }
        }

        // Close any active direct collaboration links referencing this agent.
        let closed_links = self.collab.close_links_for_agent(&target.id).unwrap_or(0);

        // Delete `.data/agents/<id>/` ONLY; `.data/domains/*` and SQLite archive stay intact.
        self.agents.delete(&target.id)?;

        let _ = self.archive.record_event(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "agent_retired",
            &json!({
                "retired_agent_id": target.id,
                "preserved_domains": target.owned_projects,
                "cancelled_schedules": cancelled_schedules,
                "closed_direct_links": closed_links,
            }),
        );
        self.publish_event(
            HUB_AGENT_ID,
            &events.cloned(),
            RuntimeEvent::AgentMutated {
                action: "retired".into(),
                target_agent_id: target.id.clone(),
            },
        );

        Ok(json!({
            "ok": true,
            "retired_agent_id": target.id,
            "preserved_domains": target.owned_projects,
            "cancelled_schedules": cancelled_schedules,
            "closed_direct_links": closed_links,
        }))
    }

    async fn finish_spawn_agent(
        &self,
        hub: &AgentConfig,
        cfg: AgentConfig,
        seed_memory: Option<&str>,
        blueprint_id: Option<&str>,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> ToolExecutionOutput {
        let created = match self.agents.create(cfg) {
            Ok(a) => a,
            Err(e) => return ToolExecutionOutput::err(e.to_string()),
        };
        if let Err(e) = self.sessions.load_or_create_main(&created.id).await {
            return ToolExecutionOutput::err(format!("bootstrap main session failed: {e}"));
        }
        if let Some(seed) = seed_memory.map(str::trim).filter(|s| !s.is_empty()) {
            let scope = MemoryScope::Agent(created.id.clone());
            let _ = self
                .memory
                .write_memory(&scope, MemoryKind::Fact, seed, MemoryTier::Hot);
        }
        let missing_plugins: Vec<String> = created
            .plugins
            .iter()
            .filter(|spec| {
                crate::capability::parse_capability_id(spec)
                    .and_then(|id| self.capabilities.load_plugin(id).ok().flatten())
                    .is_none()
            })
            .cloned()
            .collect();

        let _ = self.archive.record_event(
            &hub.id,
            MAIN_SESSION_ID,
            "agent_created",
            &json!({
                "agent_id": created.id,
                "blueprint_id": blueprint_id,
                "plugins": created.plugins,
                "extra_skills": created.extra_skills,
                "trigger": created.trigger,
                "owned_projects": created.owned_projects,
            }),
        );
        self.publish_event(
            &hub.id,
            &events.cloned(),
            RuntimeEvent::AgentMutated {
                action: "created".into(),
                target_agent_id: created.id.clone(),
            },
        );
        ToolExecutionOutput::ok_json(json!({
            "ok": true,
            "agent": created,
            "blueprint_id": blueprint_id,
            "missing_plugins": missing_plugins,
        }))
    }
}
