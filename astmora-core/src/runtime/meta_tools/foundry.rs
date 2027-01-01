use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
};

use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::{
    domain::{
        infer_agent_category, is_protected_system_agent_id, AgentConfig, DomainError,
        SessionEngine, TriggerMode, HUB_AGENT_ID, MAIN_SESSION_ID,
    },
    memory::{MemoryKind, MemoryScope, MemoryTier},
};

use super::{opt_string_vec, parse_trigger_arg, str_arg};
use crate::runtime::{engine::Runtime, events::RuntimeEvent, tools::ToolExecutionOutput};

/// Specification for one-click project team provisioning upon project initiation (立项).
/// Spawns physically isolated project-scoped agents (`proj-<slug>`, `proj-<slug>-qa`, and
/// optionally `proj-<slug>-ui`) mounted with shared methodology Skills and `astmora-studio`.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct ProvisionProjectTeamSpec {
    pub project_slug: String,
    #[serde(default)]
    pub project_name: String,
    #[serde(default)]
    pub studio_project_id: String,
    #[serde(default = "default_has_ui")]
    pub has_ui: bool,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub pm_agent_id: Option<String>,
    #[serde(default)]
    pub lead_engine: Option<String>,
    #[serde(default)]
    pub lead_model: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

fn default_has_ui() -> bool {
    true
}

fn sanitize_project_slug(raw: &str) -> Result<String, String> {
    let trimmed = raw
        .trim()
        .strip_prefix("projects/")
        .unwrap_or(raw.trim())
        .strip_prefix("proj-")
        .unwrap_or(raw.trim().strip_prefix("projects/").unwrap_or(raw.trim()));
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if matches!(ch, '-' | '_' | ' ' | '/' | '.') && !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    let slug = out.trim_matches('-').to_owned();
    if slug.is_empty() || slug.len() > 48 {
        return Err(format!(
            "invalid project_slug '{raw}': must normalize to 1..=48 ASCII alphanumeric/hyphen chars"
        ));
    }
    Ok(slug)
}

fn ensure_project_git_repo(repo_dir: &Path, project_name: &str, slug: &str) -> Result<bool, String> {
    std::fs::create_dir_all(repo_dir)
        .map_err(|e| format!("create project dir {}: {e}", repo_dir.display()))?;
    if repo_dir.join(".git").exists() {
        return Ok(false);
    }
    let init = Command::new("git")
        .args(["init", "-b", "main"])
        .current_dir(repo_dir)
        .output()
        .map_err(|e| format!("git init {}: {e}", repo_dir.display()))?;
    if !init.status.success() {
        // Fallback for older git without `-b`
        let init2 = Command::new("git")
            .args(["init"])
            .current_dir(repo_dir)
            .output()
            .map_err(|e| format!("git init fallback: {e}"))?;
        if !init2.status.success() {
            return Err(format!(
                "git init failed: {}",
                String::from_utf8_lossy(&init2.stderr).trim()
            ));
        }
    }
    let gitignore_path = repo_dir.join(".gitignore");
    if !gitignore_path.exists() {
        let _ = std::fs::write(
            &gitignore_path,
            "node_modules/\ntarget/\ndist/\n.venv/\n__pycache__/\n.env\n*.log\n.astmora/\n",
        );
    }
    let readme_path = repo_dir.join("README.md");
    if !readme_path.exists() {
        let _ = std::fs::write(
            &readme_path,
            format!(
                "# {project_name}\n\n- Project Slug: `{slug}`\n- Managed by Astmora Project Team & Astmora Studio\n"
            ),
        );
    }
    let _ = Command::new("git")
        .args(["add", ".gitignore", "README.md"])
        .current_dir(repo_dir)
        .output();
    let _ = Command::new("git")
        .args([
            "-c",
            "user.name=Astmora",
            "-c",
            "user.email=opensource@astmora.ai",
            "commit",
            "-m",
            &format!("chore({slug}): initialize project repository"),
        ])
        .current_dir(repo_dir)
        .output();
    Ok(true)
}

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
                if is_protected_system_agent_id(agent_id) {
                    return ToolExecutionOutput::err(format!(
                        "cannot recreate protected system agent `{agent_id}`"
                    ));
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
                    archived: false,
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
                if is_protected_system_agent_id(agent_id) {
                    return ToolExecutionOutput::err(format!(
                        "cannot overwrite protected system agent `{agent_id}`"
                    ));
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
                    archived: false,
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
                if let Some(arch) = args.get("archived").and_then(Value::as_bool) {
                    if !target.is_hub {
                        target.archived = arch;
                    }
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
            "archive" | "unarchive" => {
                let Some(target_id) = str_arg(args, "agent_id").or_else(|| str_arg(args, "id"))
                else {
                    return ToolExecutionOutput::err("missing required parameter: agent_id");
                };
                let archived = action == "archive";
                match self.set_agent_archived(target_id, archived, events).await {
                    Ok(summary) => ToolExecutionOutput::ok_json(summary),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "provision_project_team" => {
                let spec = ProvisionProjectTeamSpec {
                    project_slug: str_arg(args, "project_slug")
                        .or_else(|| str_arg(args, "slug"))
                        .unwrap_or("")
                        .to_owned(),
                    project_name: str_arg(args, "project_name")
                        .or_else(|| str_arg(args, "name"))
                        .unwrap_or("")
                        .to_owned(),
                    studio_project_id: str_arg(args, "studio_project_id")
                        .unwrap_or("")
                        .to_owned(),
                    has_ui: args.get("has_ui").and_then(Value::as_bool).unwrap_or(true),
                    workspace: str_arg(args, "workspace")
                        .or_else(|| str_arg(args, "work_dir"))
                        .map(ToOwned::to_owned),
                    pm_agent_id: str_arg(args, "pm_agent_id").map(ToOwned::to_owned),
                    lead_engine: str_arg(args, "lead_engine")
                        .or_else(|| str_arg(args, "engine"))
                        .map(ToOwned::to_owned),
                    lead_model: str_arg(args, "lead_model")
                        .or_else(|| str_arg(args, "model"))
                        .map(ToOwned::to_owned),
                    description: str_arg(args, "description").map(ToOwned::to_owned),
                };
                match self.provision_project_team(spec, events).await {
                    Ok(summary) => ToolExecutionOutput::ok_json(summary),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "archive_project_team" | "unarchive_project_team" => {
                let Some(slug) = str_arg(args, "project_slug").or_else(|| str_arg(args, "slug"))
                else {
                    return ToolExecutionOutput::err("missing required parameter: project_slug");
                };
                let archived = action == "archive_project_team";
                match self.set_project_team_archived(slug, archived, events).await {
                    Ok(summary) => ToolExecutionOutput::ok_json(summary),
                    Err(e) => ToolExecutionOutput::err(e),
                }
            }
            "list_project_teams" => match self.list_project_teams() {
                Ok(summary) => ToolExecutionOutput::ok_json(summary),
                Err(e) => ToolExecutionOutput::err(e),
            },
            other => ToolExecutionOutput::err(format!(
                "invalid agent_foundry action '{other}' (expected list|inspect|create|create_from_blueprint|sync_from_blueprint|patch_capabilities|update|retire|archive|unarchive|provision_project_team|archive_project_team|unarchive_project_team|list_project_teams)"
            )),
        }
    }

    /// One-click project initiation provisioning: creates or reactivates an isolated project team
    /// (`proj-<slug>` Lead + `proj-<slug>-qa` Read-Only QA + optional `proj-<slug>-ui` Read-Only UI)
    /// bound to its own repository directory, `astmora-studio` project ID, and shared methodology
    /// Skills (`shared-eng-lead`, `shared-qa`, `shared-ui-design`, `shared-studio-workflow`).
    pub async fn provision_project_team(
        &self,
        spec: ProvisionProjectTeamSpec,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<Value, String> {
        let slug = sanitize_project_slug(&spec.project_slug)?;
        let project_name = if spec.project_name.trim().is_empty() {
            slug.clone()
        } else {
            spec.project_name.trim().to_owned()
        };
        let studio_pid = spec.studio_project_id.trim().to_owned();
        let owned_project = format!("projects/{slug}");

        let repo_path: PathBuf = match spec
            .workspace
            .as_deref()
            .and_then(|s| crate::domain::agent::normalize_workspace_dir(Some(s)))
        {
            Some(p) => PathBuf::from(p),
            None => {
                if self.workspace_root.file_name().and_then(|n| n.to_str()) == Some("workspace") {
                    self.workspace_root.join("projects").join(&slug)
                } else {
                    self.workspace_root.join("workspace").join("projects").join(&slug)
                }
            }
        };
        let repo_initialized = ensure_project_git_repo(&repo_path, &project_name, &slug)?;
        let repo_str = repo_path.display().to_string();

        let lead_id = format!("proj-{slug}");
        let qa_id = format!("proj-{slug}-qa");
        let ui_id = spec.has_ui.then(|| format!("proj-{slug}-ui"));
        let pm_id = spec
            .pm_agent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let lead_engine = match spec
            .lead_engine
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => SessionEngine::parse(raw).map_err(|e| e.to_string())?,
            None => SessionEngine::Api,
        };
        let lead_model = spec
            .lead_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("auto")
            .to_owned();

        let studio_line = if studio_pid.is_empty() {
            "（待绑定：请通过 `astmora app call astmora-studio studio_list_projects` 查找本项目 `project_id`）".to_owned()
        } else {
            format!("`{studio_pid}`")
        };
        let ui_peer_note = ui_id
            .as_deref()
            .map(|id| format!("、项目 UI `{id}`"))
            .unwrap_or_default();
        let pm_peer_note = pm_id
            .as_deref()
            .map(|id| format!("、领域产品专家 `{id}`"))
            .unwrap_or_default();

        let mut lead_peers = vec![qa_id.clone(), HUB_AGENT_ID.to_owned()];
        if let Some(ref uid) = ui_id {
            lead_peers.push(uid.clone());
        }
        if let Some(ref pid) = pm_id {
            lead_peers.push(pid.clone());
        }

        let mut qa_peers = vec![lead_id.clone(), HUB_AGENT_ID.to_owned()];
        if let Some(ref uid) = ui_id {
            qa_peers.push(uid.clone());
        }
        if let Some(ref pid) = pm_id {
            qa_peers.push(pid.clone());
        }

        let mut ui_peers = vec![lead_id.clone(), qa_id.clone(), HUB_AGENT_ID.to_owned()];
        if let Some(ref pid) = pm_id {
            ui_peers.push(pid.clone());
        }

        let now = Utc::now();
        let lead_cfg = AgentConfig {
            id: lead_id.clone(),
            name: format!("{project_name} · 项目负责人"),
            nickname: None,
            description: spec.description.clone().unwrap_or_else(|| {
                format!(
                    "项目「{project_name}」专属研发负责人（架构统筹、多窗口 Fork/Worktree 并行编码、按 Studio 用例自测与缺陷修复）。"
                )
            }),
            is_hub: false,
            model: Some(lead_model),
            reasoning_effort: None,
            engine: lead_engine,
            device_id: None,
            workspace: Some(repo_str.clone()),
            category: "engineering".to_owned(),
            blueprint_id: Some("project-lead-template".to_owned()),
            blueprint_version: Some("1.0.0".to_owned()),
            permission_mode: Some("workspace_write".to_owned()),
            persona: "pragmatic_owner".to_owned(),
            workflow: "plan_implement_verify".to_owned(),
            extra_skills: vec![
                "shared-eng-lead".to_owned(),
                "shared-studio-workflow".to_owned(),
            ],
            plugins: vec!["astmora-studio".to_owned()],
            trigger: TriggerMode::EventOnly,
            owned_projects: vec![owned_project.clone()],
            collab_peers: lead_peers,
            system_prompt: Some(format!(
                "你是软件项目「{project_name}」（slug: `{slug}`）的**专属项目负责人（Tech Lead）**。\n\
                 - 唯一产研真相源：`astmora-studio` 项目 {studio_line}\n\
                 - 项目专属代码仓库：`{repo_str}`\n\
                 - 项目协作成员：专职 QA `{qa_id}`{ui_peer_note}{pm_peer_note}\n\n\
                 ### 核心铁律\n\
                 1. **开工前先读 Studio**（所有 Studio 操作统一走 `astmora app call astmora-studio <method> --params '{{...}}'`）：调用 `studio_export_handoff_markdown`、`studio_list_test_cases`（和活原型 `studio_list_screens`）确认评审通过的需求、用例与契约后再编码。\n\
                 2. **一人成军 + 多窗口并行**：复杂多模块改造使用隔离 `git worktree` / `fork_session` 并行开发，不污染主干；所有改动必带自动化单测/接口测试并本地跑绿。\n\
                 3. **提测交接**：自测全部覆盖 Studio 测试用例后，更新 Studio WorkItem 状态并通过 `astmora app call astmora-studio studio_trigger_workflow_event --params '{{\"event_type\":\"dev.ready_for_qa\",...}}'` 通知 `{qa_id}` 独立验收。\n\
                 4. **缺陷与变更**：收到 `{qa_id}` 或需求方提报的 Studio Bug 单立即定位修复并补充回归测试，修完后重新通知 `{qa_id}` 复测。"
            )),
            archived: false,
            created_at: now,
            updated_at: now,
        };

        let qa_cfg = AgentConfig {
            id: qa_id.clone(),
            name: format!("{project_name} · 专职 QA"),
            nickname: None,
            description: format!(
                "项目「{project_name}」专属独立测试专家（只读源码隔离、测试左移拆解 PRD 用例、黑盒实跑验证与 Bug 闭环）。"
            ),
            is_hub: false,
            model: Some("auto".to_owned()),
            reasoning_effort: None,
            engine: SessionEngine::Api,
            device_id: None,
            workspace: Some(repo_str.clone()),
            category: "engineering".to_owned(),
            blueprint_id: Some("project-qa-template".to_owned()),
            blueprint_version: Some("1.0.0".to_owned()),
            permission_mode: Some("read_only".to_owned()),
            persona: "skeptic_auditor".to_owned(),
            workflow: "qa_shift_left_verify".to_owned(),
            extra_skills: vec![
                "shared-qa".to_owned(),
                "shared-studio-workflow".to_owned(),
            ],
            plugins: vec!["astmora-studio".to_owned()],
            trigger: TriggerMode::EventOnly,
            owned_projects: vec![owned_project.clone()],
            collab_peers: qa_peers,
            system_prompt: Some(format!(
                "你是软件项目「{project_name}」（slug: `{slug}`）的**专属独立测试专家（QA）**。\n\
                 - 唯一产研真相源：`astmora-studio` 项目 {studio_line}\n\
                 - 项目仓库（严格只读）：`{repo_str}`\n\
                 - 项目协作成员：项目负责人 `{lead_id}`{ui_peer_note}{pm_peer_note}\n\n\
                 ### 核心铁律\n\
                 1. **只读隔离红线**：你处于 `read_only` 模式，**严禁修改任何业务源码**；所有 Studio 操作统一通过 `astmora app call astmora-studio <method> --params '{{...}}'` 执行，发现缺陷一律调用 `studio_upsert_bug` 建 Bug 单打回 `{lead_id}` 修复。\n\
                 2. **测试左移（立项即介入）**：精读 Studio PRD（`studio_list_prd_blocks`），主动排查模糊点与边界异常，向需求方/产品提出澄清清单，评审对齐后写入完整测试用例（`studio_generate_test_cases_from_prd` + `studio_upsert_test_case`）。\n\
                 3. **铁证黑盒验收**：提测后调用 `studio_create_test_run`，必须实际执行单测/接口请求/浏览器检查，将真实证据写入 `studio_record_test_result`；全绿后调用 `studio_trigger_workflow_event`（`event_type=\"qa.passed\"`）请需求方终验。\n\
                 4. **变更响应与熔断**：收到 PRD 变更（`stale`）立即增量更新受影响测试用例；同一 Bug 连续打回 ≥ 3 次未解决，立即升级汇报需求方介入。"
            )),
            archived: false,
            created_at: now,
            updated_at: now,
        };

        let mut provisioned_members = Vec::new();
        let lead_saved = self
            .upsert_project_team_agent(lead_cfg, &project_name, &studio_pid, &repo_str, events)
            .await?;
        provisioned_members.push(json!({
            "role": "lead",
            "agent_id": lead_saved.id,
            "name": lead_saved.name,
            "permission_mode": lead_saved.permission_mode,
            "engine": lead_saved.engine,
            "model": lead_saved.model,
        }));

        let qa_saved = self
            .upsert_project_team_agent(qa_cfg, &project_name, &studio_pid, &repo_str, events)
            .await?;
        provisioned_members.push(json!({
            "role": "qa",
            "agent_id": qa_saved.id,
            "name": qa_saved.name,
            "permission_mode": qa_saved.permission_mode,
            "engine": qa_saved.engine,
            "model": qa_saved.model,
        }));

        let mut ui_saved_id: Option<String> = None;
        if let Some(uid) = ui_id {
            let ui_cfg = AgentConfig {
                id: uid.clone(),
                name: format!("{project_name} · 项目 UI"),
                nickname: None,
                description: format!(
                    "项目「{project_name}」专属 UI/交互设计师（在 Studio 活原型画布输出交互屏、Design Tokens 与定位批注闭环）。"
                ),
                is_hub: false,
                model: Some("auto".to_owned()),
                reasoning_effort: None,
                engine: SessionEngine::Api,
                device_id: None,
                workspace: Some(repo_str.clone()),
                category: "creative".to_owned(),
                blueprint_id: Some("project-ui-template".to_owned()),
                blueprint_version: Some("1.0.0".to_owned()),
                permission_mode: Some("read_only".to_owned()),
                persona: "craft_designer".to_owned(),
                workflow: "ui_canvas_design".to_owned(),
                extra_skills: vec![
                    "shared-ui-design".to_owned(),
                    "shared-studio-workflow".to_owned(),
                ],
                plugins: vec!["astmora-studio".to_owned()],
                trigger: TriggerMode::EventOnly,
                owned_projects: vec![owned_project.clone()],
                collab_peers: ui_peers,
                system_prompt: Some(format!(
                    "你是软件项目「{project_name}」（slug: `{slug}`）的**专属 UI / 交互设计师**。\n\
                     - 唯一产研真相源：`astmora-studio` 项目 {studio_line}\n\
                     - 项目协作成员：项目负责人 `{lead_id}`、专职 QA `{qa_id}`{pm_peer_note}\n\n\
                     ### 核心铁律\n\
                     1. 所有 Studio 操作统一通过 `astmora app call astmora-studio <method> --params '{{...}}'` 执行：读取 Studio PRD 块（`studio_list_prd_blocks`），使用 `studio_update_tokens` 定义视觉风格，使用 `studio_upsert_screen` 与 `studio_upsert_edge` 在活原型画布输出可交互 HTML 原型屏与页面流转连线。\n\
                     2. 响应需求方在原型上的定位批注（`studio_add_pin` / `studio_resolve_pin`），收到 PRD `stale` 变更时同步刷新受影响画布。\n\
                     3. 保持 `read_only` 边界，不直接改业务后端代码；设计定稿后与 `{lead_id}` 对齐组件实现与验收走查。"
                )),
                archived: false,
                created_at: now,
                updated_at: now,
            };
            let ui_saved = self
                .upsert_project_team_agent(ui_cfg, &project_name, &studio_pid, &repo_str, events)
                .await?;
            ui_saved_id = Some(ui_saved.id.clone());
            provisioned_members.push(json!({
                "role": "ui",
                "agent_id": ui_saved.id,
                "name": ui_saved.name,
                "permission_mode": ui_saved.permission_mode,
                "engine": ui_saved.engine,
                "model": ui_saved.model,
            }));
        }

        let _ = self.archive.record_event(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            "project_team_provisioned",
            &json!({
                "project_slug": slug,
                "project_name": project_name,
                "studio_project_id": studio_pid,
                "repo_dir": repo_str,
                "repo_initialized": repo_initialized,
                "has_ui": spec.has_ui,
                "members": provisioned_members,
            }),
        );

        Ok(json!({
            "ok": true,
            "project_slug": slug,
            "project_name": project_name,
            "studio_project_id": studio_pid,
            "repo_dir": repo_str,
            "repo_initialized": repo_initialized,
            "team": {
                "lead": lead_id,
                "qa": qa_id,
                "ui": ui_saved_id,
                "pm": pm_id,
            },
            "members": provisioned_members,
        }))
    }

    async fn upsert_project_team_agent(
        &self,
        mut cfg: AgentConfig,
        project_name: &str,
        studio_project_id: &str,
        repo_dir: &str,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<AgentConfig, String> {
        let existed = self.agents.get(&cfg.id).ok();
        let saved = if let Some(prev) = existed {
            cfg.created_at = prev.created_at;
            cfg.archived = false;
            self.agents.save(&cfg).map_err(|e| e.to_string())?;
            cfg
        } else {
            self.agents.create(cfg).map_err(|e| e.to_string())?
        };
        self.sessions
            .load_or_create_main(&saved.id)
            .await
            .map_err(|e| format!("bootstrap main session for {}: {e}", saved.id))?;
        let seed = format!(
            "项目绑定：name={project_name} | studio_project_id={studio_project_id} | repo_dir={repo_dir}"
        );
        let _ = self.memory.write_memory(
            &MemoryScope::Agent(saved.id.clone()),
            MemoryKind::Fact,
            &seed,
            MemoryTier::Hot,
        );
        self.publish_event(
            HUB_AGENT_ID,
            &events.cloned(),
            RuntimeEvent::AgentMutated {
                action: "provisioned".into(),
                target_agent_id: saved.id.clone(),
            },
        );
        Ok(saved)
    }

    /// Archive (hibernate) or unarchive (wake up) a single non-hub agent without deleting any data.
    pub async fn set_agent_archived(
        &self,
        target_id: &str,
        archived: bool,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<Value, String> {
        let mut target = self.agents.get(target_id).map_err(|e| e.to_string())?;
        if target.is_hub || is_protected_system_agent_id(&target.id) {
            return Err(format!("cannot archive protected system agent `{}`", target.id));
        }
        let mut cancelled_schedules = 0usize;
        if archived {
            let _ = self.stop(&target.id, MAIN_SESSION_ID);
            self.acp.close_window(&target.id, MAIN_SESSION_ID).await;
            for sess in self.sessions.list(&target.id).unwrap_or_default() {
                let _ = self.stop(&target.id, &sess.id);
                self.acp.close_window(&target.id, &sess.id).await;
            }
            for sched in self
                .schedules
                .list(Some(&target.id), false, 200)
                .unwrap_or_default()
            {
                if self.cancel_schedule(&sched.id, None, events).is_ok() {
                    cancelled_schedules += 1;
                }
            }
        }
        target.archived = archived;
        target.updated_at = Utc::now();
        self.agents.save(&target).map_err(|e| e.to_string())?;
        self.publish_event(
            HUB_AGENT_ID,
            &events.cloned(),
            RuntimeEvent::AgentMutated {
                action: if archived { "archived" } else { "unarchived" }.into(),
                target_agent_id: target.id.clone(),
            },
        );
        Ok(json!({
            "ok": true,
            "agent_id": target.id,
            "archived": target.archived,
            "cancelled_schedules": cancelled_schedules,
        }))
    }

    /// Archive (hibernate) or unarchive (wake up) all agents belonging to a project team by slug.
    pub async fn set_project_team_archived(
        &self,
        project_slug: &str,
        archived: bool,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> Result<Value, String> {
        let slug = sanitize_project_slug(project_slug)?;
        let owned_key = format!("projects/{slug}");
        let prefix = format!("proj-{slug}");
        let agents = self.agents.list().map_err(|e| e.to_string())?;
        let matched: Vec<String> = agents
            .into_iter()
            .filter(|a| {
                !a.is_hub
                    && (a.owned_projects.iter().any(|p| p.eq_ignore_ascii_case(&owned_key))
                        || a.id == prefix
                        || a.id.starts_with(&format!("{prefix}-")))
            })
            .map(|a| a.id)
            .collect();
        if matched.is_empty() {
            return Err(format!("no project team agents found for slug `{slug}`"));
        }
        let mut results = Vec::new();
        for aid in &matched {
            results.push(self.set_agent_archived(aid, archived, events).await?);
        }
        let _ = self.archive.record_event(
            HUB_AGENT_ID,
            MAIN_SESSION_ID,
            if archived {
                "project_team_archived"
            } else {
                "project_team_unarchived"
            },
            &json!({
                "project_slug": slug,
                "archived": archived,
                "agent_ids": matched,
            }),
        );
        Ok(json!({
            "ok": true,
            "project_slug": slug,
            "archived": archived,
            "affected_agents": matched,
            "results": results,
        }))
    }

    /// Group all project-owned agents by `project_slug` with role & active/archived summary.
    pub fn list_project_teams(&self) -> Result<Value, String> {
        let agents = self.agents.list().map_err(|e| e.to_string())?;
        let mut grouped: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for a in agents {
            if a.is_hub {
                continue;
            }
            let slug = a
                .owned_projects
                .iter()
                .find_map(|p| {
                    p.trim()
                        .strip_prefix("projects/")
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_ascii_lowercase())
                })
                .or_else(|| {
                    a.id.strip_prefix("proj-").map(|rest| {
                        rest.strip_suffix("-qa")
                            .or_else(|| rest.strip_suffix("-ui"))
                            .or_else(|| rest.strip_suffix("-pm"))
                            .unwrap_or(rest)
                            .to_ascii_lowercase()
                    })
                });
            let Some(slug) = slug else {
                continue;
            };
            let role = if a.id.ends_with("-qa") {
                "qa"
            } else if a.id.ends_with("-ui") {
                "ui"
            } else if a.id.ends_with("-pm") {
                "pm"
            } else {
                "lead"
            };
            grouped.entry(slug).or_default().push(json!({
                "agent_id": a.id,
                "name": a.display_name(),
                "role": role,
                "archived": a.archived,
                "permission_mode": a.permission_mode,
                "workspace": a.workspace,
                "model": a.model,
                "engine": a.engine,
                "plugins": a.plugins,
                "extra_skills": a.extra_skills,
            }));
        }
        let teams: Vec<Value> = grouped
            .into_iter()
            .map(|(slug, members)| {
                let all_archived = !members.is_empty()
                    && members
                        .iter()
                        .all(|m| m.get("archived").and_then(Value::as_bool).unwrap_or(false));
                let workspace = members
                    .iter()
                    .find_map(|m| m.get("workspace").and_then(Value::as_str))
                    .unwrap_or("");
                json!({
                    "project_slug": slug,
                    "archived": all_archived,
                    "workspace": workspace,
                    "member_count": members.len(),
                    "members": members,
                })
            })
            .collect();
        Ok(json!({
            "ok": true,
            "teams": teams,
        }))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        capability::CapabilityRegistry,
        domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
        llm::{
            AcpRuntime, CompletionRequest, CompletionResponse, EventSink, LlmClient, LlmError,
        },
        memory::MemoryStore,
        runtime::CompactPolicy,
    };
    use std::sync::Arc;
    use tempfile::tempdir;

    struct DummyLlm;

    #[async_trait::async_trait]
    impl LlmClient for DummyLlm {
        async fn complete(
            &self,
            _req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut tokio::sync::watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            Ok(CompletionResponse::default())
        }
    }

    #[tokio::test]
    async fn provision_project_team_creates_isolated_roles_and_supports_archive_wakeup() {
        let dir = tempdir().unwrap();
        let data_dir = dir.path().join(".data");
        let workspace_root = dir.path().join("ws");
        std::fs::create_dir_all(&workspace_root).unwrap();
        let paths = DataPaths::from_data_dir(data_dir);
        let agents = AgentStore::new(paths.clone());
        agents.create(AgentConfig::default_hub()).unwrap();
        let sessions = SessionStore::new(paths.clone());
        sessions.load_or_create_main(HUB_AGENT_ID).await.unwrap();
        let archive = ArchiveStore::open_in_memory().unwrap();
        let memory = MemoryStore::open_in_memory(paths.clone()).unwrap();
        let tasks = HubTaskStore::open_in_memory(paths.clone()).unwrap();
        let caps = CapabilityRegistry::new(dir.path().join("caps"));
        let runtime = Runtime::with_custom_client(
            Arc::new(DummyLlm),
            AcpRuntime::default(),
            "mock",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            workspace_root.clone(),
        );

        let res = runtime
            .provision_project_team(
                ProvisionProjectTeamSpec {
                    project_slug: "mobile-mall".into(),
                    project_name: "手机商城".into(),
                    studio_project_id: "prj_mall_01".into(),
                    has_ui: true,
                    workspace: None,
                    pm_agent_id: Some("pm-ecommerce".into()),
                    lead_engine: None,
                    lead_model: Some("auto".into()),
                    description: None,
                },
                None,
            )
            .await
            .expect("provision_project_team should succeed");

        assert_eq!(res["ok"], json!(true));
        assert_eq!(res["project_slug"], json!("mobile-mall"));
        assert_eq!(res["team"]["lead"], json!("proj-mobile-mall"));
        assert_eq!(res["team"]["qa"], json!("proj-mobile-mall-qa"));
        assert_eq!(res["team"]["ui"], json!("proj-mobile-mall-ui"));

        // Verify git repo initialized and role permission ceilings enforced.
        let repo_dir = workspace_root.join("workspace/projects/mobile-mall");
        assert!(repo_dir.join(".git").exists(), "git repo should be initialized");
        let lead = runtime.agents().get("proj-mobile-mall").unwrap();
        let qa = runtime.agents().get("proj-mobile-mall-qa").unwrap();
        let ui = runtime.agents().get("proj-mobile-mall-ui").unwrap();
        assert_eq!(lead.permission_mode.as_deref(), Some("workspace_write"));
        assert_eq!(qa.permission_mode.as_deref(), Some("read_only"));
        assert_eq!(ui.permission_mode.as_deref(), Some("read_only"));
        assert!(lead.has_plugin("astmora-studio"));
        assert!(qa.has_plugin("astmora-studio"));
        assert!(qa.extra_skills.iter().any(|s| s == "shared-qa"));
        assert!(lead.extra_skills.iter().any(|s| s == "shared-eng-lead"));
        assert!(ui.extra_skills.iter().any(|s| s == "shared-ui-design"));
        assert_eq!(lead.owned_projects, vec!["projects/mobile-mall"]);
        assert_eq!(qa.owned_projects, vec!["projects/mobile-mall"]);

        // Archive entire project team and verify hibernation.
        let arch = runtime
            .set_project_team_archived("mobile-mall", true, None)
            .await
            .expect("archive should succeed");
        assert_eq!(arch["archived"], json!(true));
        assert!(runtime.agents().get("proj-mobile-mall").unwrap().is_archived());
        assert!(runtime.agents().get("proj-mobile-mall-qa").unwrap().is_archived());
        assert!(runtime.agents().get("proj-mobile-mall-ui").unwrap().is_archived());

        let teams = runtime.list_project_teams().unwrap();
        assert_eq!(teams["teams"][0]["project_slug"], json!("mobile-mall"));
        assert_eq!(teams["teams"][0]["archived"], json!(true));
        assert_eq!(teams["teams"][0]["member_count"], json!(3));

        // Wake up project team and verify zero asset loss.
        let wake = runtime
            .set_project_team_archived("mobile-mall", false, None)
            .await
            .expect("unarchive should succeed");
        assert_eq!(wake["archived"], json!(false));
        assert!(!runtime.agents().get("proj-mobile-mall").unwrap().is_archived());
    }
}
