use chrono::Utc;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::{
    capability::{
        connect_mcp_server, list_mcp_servers, normalize_blueprint_permission_mode, save_blueprint,
        write_plugin_ui, write_script, write_skill, AgentBlueprint, CapabilitySearchKind,
        CapabilitySearchRequest, McpServerSpec, McpTransport, WritePluginUiRequest,
        WriteScriptRequest, WriteSkillRequest,
    },
    domain::{AgentConfig, SessionEngine, MAIN_SESSION_ID},
};

use super::{opt_string_vec, parse_trigger_arg, str_arg};
use crate::runtime::{
    engine::{Runtime, RuntimeMode},
    events::RuntimeEvent,
    tools::ToolExecutionOutput,
};

impl Runtime {
    /// Meta-Tool 1: `capability_registry`
    /// Search, list, or inspect plugins, global skills, MCP servers, and expert blueprints, or save blueprints.
    pub(in crate::runtime) async fn exec_capability_registry(
        &self,
        agent: &AgentConfig,
        args: &Value,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();

        if self.runtime_mode() == RuntimeMode::ConsumerApp && action == "save_blueprint" {
            return ToolExecutionOutput::err(
                "capability_registry action 'save_blueprint' is disabled in ConsumerApp mode",
            );
        }

        match action.as_str() {
            "search" => {
                let query = str_arg(args, "query")
                    .or_else(|| str_arg(args, "q"))
                    .unwrap_or("")
                    .to_owned();
                let kind = CapabilitySearchKind::parse(str_arg(args, "kind"));
                let category = str_arg(args, "category").map(ToOwned::to_owned);
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|n| (n as usize).clamp(1, 20))
                    .unwrap_or(6);
                let disabled_plugins = self.disabled_plugins();
                let embedder = self.memory_embedder();
                let req = CapabilitySearchRequest {
                    query,
                    kind,
                    category,
                    limit,
                    disabled_plugins,
                };
                match self
                    .capability_search
                    .search(
                        &self.capabilities,
                        embedder.is_enabled().then_some(&embedder),
                        &req,
                    )
                    .await
                {
                    Ok(report) => ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "query": report.query,
                        "retrieval_mode": report.retrieval_mode,
                        "total_indexed": report.total_indexed,
                        "hits": report.hits,
                    })),
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "list" => {
                let plugins = match self.capabilities.list_plugins() {
                    Ok(v) => v,
                    Err(e) => return ToolExecutionOutput::err(e.to_string()),
                };
                let global_skills = match self.capabilities.list_global_skills() {
                    Ok(v) => v
                        .into_iter()
                        .map(|s| {
                            json!({
                                "id": s.id,
                                "name": s.name,
                                "description": s.description,
                                "source_path": s.source_path,
                                "scripts": s.scripts,
                            })
                        })
                        .collect::<Vec<_>>(),
                    Err(e) => return ToolExecutionOutput::err(e.to_string()),
                };
                let blueprints = match self.capabilities.list_blueprints() {
                    Ok(v) => v,
                    Err(e) => return ToolExecutionOutput::err(e.to_string()),
                };
                let mcp_servers = match list_mcp_servers(self.agents.paths()) {
                    Ok(v) => v,
                    Err(e) => return ToolExecutionOutput::err(e.to_string()),
                };
                ToolExecutionOutput::ok_json(json!({
                    "ok": true,
                    "capabilities_dir": self.capabilities.root().display().to_string(),
                    "plugins": plugins,
                    "global_skills": global_skills,
                    "blueprints": blueprints,
                    "mcp_servers": mcp_servers,
                }))
            }
            "inspect" => {
                if let Some(plugin_id) =
                    str_arg(args, "plugin_id").or_else(|| str_arg(args, "id"))
                {
                    match self.capabilities.load_plugin(plugin_id) {
                        Ok(Some(plugin)) => ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "kind": "plugin",
                            "plugin": plugin,
                        })),
                        Ok(None) => ToolExecutionOutput::err(format!(
                            "plugin not found: {plugin_id}"
                        )),
                        Err(e) => ToolExecutionOutput::err(e.to_string()),
                    }
                } else if let Some(skill_id) = str_arg(args, "skill_id") {
                    match self.capabilities.load_global_skill(skill_id) {
                        Ok(Some(skill)) => ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "kind": "global_skill",
                            "skill": skill,
                        })),
                        Ok(None) => ToolExecutionOutput::err(format!(
                            "global skill not found: {skill_id}"
                        )),
                        Err(e) => ToolExecutionOutput::err(e.to_string()),
                    }
                } else if let Some(bp_id) = str_arg(args, "blueprint_id") {
                    match self.capabilities.load_blueprint(bp_id) {
                        Ok(Some(bp)) => ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "kind": "blueprint",
                            "blueprint": bp,
                        })),
                        Ok(None) => ToolExecutionOutput::err(format!(
                            "blueprint not found: {bp_id}"
                        )),
                        Err(e) => ToolExecutionOutput::err(e.to_string()),
                    }
                } else {
                    ToolExecutionOutput::err(
                        "inspect requires `plugin_id`, `skill_id`, or `blueprint_id`",
                    )
                }
            }
            "save_blueprint" => {
                let Some(bp_id) = str_arg(args, "blueprint_id").or_else(|| str_arg(args, "id"))
                else {
                    return ToolExecutionOutput::err("missing required parameter: blueprint_id");
                };
                let name = str_arg(args, "name").unwrap_or(bp_id).to_owned();
                let trigger = match parse_trigger_arg(args.get("trigger")) {
                    Ok(t) => t.unwrap_or_default(),
                    Err(e) => return ToolExecutionOutput::err(e),
                };
                let default_engine = match str_arg(args, "default_engine")
                    .or_else(|| str_arg(args, "engine"))
                {
                    Some(raw) => match SessionEngine::parse(raw) {
                        Ok(eng) => eng,
                        Err(e) => return ToolExecutionOutput::err(e.to_string()),
                    },
                    None => SessionEngine::Api,
                };
                let permission_mode = match normalize_blueprint_permission_mode(
                    str_arg(args, "permission_mode"),
                ) {
                    Ok(pm) => pm,
                    Err(e) => return ToolExecutionOutput::err(e.to_string()),
                };
                let bp = AgentBlueprint {
                    id: bp_id.to_owned(),
                    name,
                    version: str_arg(args, "version").unwrap_or("1.0.0").to_owned(),
                    description: str_arg(args, "description").unwrap_or("").to_owned(),
                    category: str_arg(args, "category").unwrap_or("").to_owned(),
                    persona: str_arg(args, "persona").unwrap_or("").to_owned(),
                    workflow: str_arg(args, "workflow").unwrap_or("").to_owned(),
                    plugins: opt_string_vec(args, "plugins").unwrap_or_default(),
                    extra_skills: opt_string_vec(args, "extra_skills").unwrap_or_default(),
                    trigger,
                    default_owned_projects: opt_string_vec(args, "owned_projects")
                        .or_else(|| opt_string_vec(args, "default_owned_projects"))
                        .unwrap_or_default(),
                    model: str_arg(args, "model").map(ToOwned::to_owned),
                    reasoning_effort: str_arg(args, "reasoning_effort").map(ToOwned::to_owned),
                    default_engine,
                    permission_mode,
                    system_prompt: str_arg(args, "system_prompt").map(ToOwned::to_owned),
                    source_path: String::new(),
                };
                match save_blueprint(&self.capabilities.blueprints_dir(), bp) {
                    Ok(saved) => {
                        let _ = self.archive.record_event(
                            &agent.id,
                            MAIN_SESSION_ID,
                            "capability_mutated",
                            &json!({
                                "action": "save_blueprint",
                                "blueprint_id": saved.id,
                                "source_path": saved.source_path,
                            }),
                        );
                        self.publish_event(
                            &agent.id,
                            &events.cloned(),
                            RuntimeEvent::CapabilityMutated {
                                action: "save_blueprint".into(),
                                capability_id: saved.id.clone(),
                            },
                        );
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "blueprint": saved,
                        }))
                    }
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            other => ToolExecutionOutput::err(format!(
                "invalid capability_registry action '{other}' (expected search|list|inspect|save_blueprint)"
            )),
        }
    }

    /// Meta-Tool 2: `capability_forge`
    /// Forge standard `SKILL.md` files, executable deterministic scripts, and declarative MCP bridges.
    pub(in crate::runtime) async fn exec_capability_forge(
        &self,
        agent: &AgentConfig,
        args: &Value,
        events: Option<&mpsc::UnboundedSender<RuntimeEvent>>,
    ) -> ToolExecutionOutput {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();

        if self.runtime_mode() == RuntimeMode::ConsumerApp
            && matches!(action.as_str(), "write_skill" | "write_script" | "write_ui")
        {
            return ToolExecutionOutput::err(format!(
                "capability_forge action '{action}' is disabled in ConsumerApp mode"
            ));
        }

        match action.as_str() {
            "write_skill" => {
                let Some(skill_id) = str_arg(args, "skill_id") else {
                    return ToolExecutionOutput::err("missing required parameter: skill_id");
                };
                let Some(body) = args
                    .get("body")
                    .or_else(|| args.get("content"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return ToolExecutionOutput::err("missing required parameter: body");
                };
                let req = WriteSkillRequest {
                    plugin_id: str_arg(args, "plugin_id").map(ToOwned::to_owned),
                    skill_id: skill_id.to_owned(),
                    name: str_arg(args, "name").map(ToOwned::to_owned),
                    description: str_arg(args, "description").map(ToOwned::to_owned),
                    tools: opt_string_vec(args, "tools").unwrap_or_default(),
                    body: body.to_owned(),
                };
                match write_skill(&self.capabilities, req) {
                    Ok(doc) => {
                        let _ = self.archive.record_event(
                            &agent.id,
                            MAIN_SESSION_ID,
                            "capability_forged",
                            &json!({
                                "action": "write_skill",
                                "plugin_id": str_arg(args, "plugin_id"),
                                "skill_id": doc.id,
                                "source_path": doc.source_path,
                            }),
                        );
                        self.publish_event(
                            &agent.id,
                            &events.cloned(),
                            RuntimeEvent::CapabilityMutated {
                                action: "write_skill".into(),
                                capability_id: doc.id.clone(),
                            },
                        );
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "skill": doc,
                        }))
                    }
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "write_script" => {
                let Some(filename) = str_arg(args, "filename") else {
                    return ToolExecutionOutput::err("missing required parameter: filename");
                };
                let Some(content) = args.get("content").and_then(Value::as_str) else {
                    return ToolExecutionOutput::err("missing required parameter: content");
                };
                if content.trim().is_empty() {
                    return ToolExecutionOutput::err("script content cannot be empty");
                }
                let req = WriteScriptRequest {
                    plugin_id: str_arg(args, "plugin_id").map(ToOwned::to_owned),
                    skill_id: str_arg(args, "skill_id").map(ToOwned::to_owned),
                    filename: filename.to_owned(),
                    content: content.to_owned(),
                    executable: args
                        .get("executable")
                        .and_then(Value::as_bool)
                        .unwrap_or(true),
                };
                match write_script(&self.capabilities, req) {
                    Ok(path) => {
                        let _ = self.archive.record_event(
                            &agent.id,
                            MAIN_SESSION_ID,
                            "capability_forged",
                            &json!({
                                "action": "write_script",
                                "plugin_id": str_arg(args, "plugin_id"),
                                "skill_id": str_arg(args, "skill_id"),
                                "path": path.display().to_string(),
                            }),
                        );
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "path": path.display().to_string(),
                            "bytes": content.len(),
                        }))
                    }
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "write_ui" => {
                let Some(plugin_id) = str_arg(args, "plugin_id").or_else(|| str_arg(args, "id")) else {
                    return ToolExecutionOutput::err("missing required parameter: plugin_id");
                };
                let Some(content) = args
                    .get("content")
                    .or_else(|| args.get("html"))
                    .or_else(|| args.get("body"))
                    .and_then(Value::as_str)
                else {
                    return ToolExecutionOutput::err("missing required parameter: content");
                };
                let filename = str_arg(args, "filename").unwrap_or("index.html");
                let req = WritePluginUiRequest {
                    plugin_id: plugin_id.to_owned(),
                    filename: filename.to_owned(),
                    content: content.to_owned(),
                    title: str_arg(args, "title")
                        .or_else(|| str_arg(args, "name"))
                        .map(ToOwned::to_owned),
                    description: str_arg(args, "description").map(ToOwned::to_owned),
                    category: str_arg(args, "category").map(ToOwned::to_owned),
                    icon: str_arg(args, "icon").map(ToOwned::to_owned),
                    accent_color: str_arg(args, "accent_color").map(ToOwned::to_owned),
                    show_in_sidebar: args.get("show_in_sidebar").and_then(Value::as_bool),
                    bridge_scopes: opt_string_vec(args, "bridge_scopes"),
                };
                match write_plugin_ui(&self.capabilities, req) {
                    Ok(written) => {
                        let _ = self.archive.record_event(
                            &agent.id,
                            MAIN_SESSION_ID,
                            "capability_forged",
                            &json!({
                                "action": "write_ui",
                                "plugin_id": written.plugin_id,
                                "entry": written.entry,
                                "path": written.path,
                            }),
                        );
                        self.publish_event(
                            &agent.id,
                            &events.cloned(),
                            RuntimeEvent::CapabilityMutated {
                                action: "write_ui".into(),
                                capability_id: written.plugin_id.clone(),
                            },
                        );
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "plugin_id": written.plugin_id,
                            "path": written.path,
                            "entry": written.entry,
                            "bytes": written.bytes,
                            "bridge_scopes": written.bridge_scopes,
                        }))
                    }
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            "connect_mcp" => {
                let Some(mcp_id) = str_arg(args, "mcp_id").or_else(|| str_arg(args, "id")) else {
                    return ToolExecutionOutput::err("missing required parameter: mcp_id");
                };
                let transport_raw = str_arg(args, "transport").unwrap_or("stdio");
                let transport = match McpTransport::parse(transport_raw) {
                    Ok(t) => t,
                    Err(e) => return ToolExecutionOutput::err(e.to_string()),
                };
                if self.runtime_mode() == RuntimeMode::ConsumerApp
                    && transport == McpTransport::Stdio
                {
                    return ToolExecutionOutput::err(
                        "capability_forge(action=\"connect_mcp\") with stdio command is disabled in ConsumerApp mode; use an https MCP endpoint",
                    );
                }
                let spec = McpServerSpec {
                    id: mcp_id.to_owned(),
                    transport,
                    description: str_arg(args, "description").unwrap_or("").to_owned(),
                    command: str_arg(args, "command").map(ToOwned::to_owned),
                    args: opt_string_vec(args, "args").unwrap_or_default(),
                    url: str_arg(args, "url").map(ToOwned::to_owned),
                    env_keys: opt_string_vec(args, "env_keys").unwrap_or_default(),
                    plugin_id: str_arg(args, "plugin_id").map(ToOwned::to_owned),
                    enabled: args.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                    updated_at: Utc::now(),
                };
                match connect_mcp_server(self.agents.paths(), &self.capabilities, spec) {
                    Ok((saved, registry_path)) => {
                        self.mcp.invalidate(&saved.id).await;
                        let _ = self.archive.record_event(
                            &agent.id,
                            MAIN_SESSION_ID,
                            "capability_forged",
                            &json!({
                                "action": "connect_mcp",
                                "mcp_id": saved.id,
                                "plugin_id": saved.plugin_id,
                                "transport": saved.transport,
                            }),
                        );
                        self.publish_event(
                            &agent.id,
                            &events.cloned(),
                            RuntimeEvent::CapabilityMutated {
                                action: "connect_mcp".into(),
                                capability_id: saved.id.clone(),
                            },
                        );
                        ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "mcp_server": saved,
                            "registry_path": registry_path.display().to_string(),
                        }))
                    }
                    Err(e) => ToolExecutionOutput::err(e.to_string()),
                }
            }
            other => ToolExecutionOutput::err(format!(
                "invalid capability_forge action '{other}' (expected write_skill|write_script|write_ui|connect_mcp)"
            )),
        }
    }
}
