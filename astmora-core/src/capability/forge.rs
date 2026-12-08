use std::{
    collections::BTreeMap,
    path::PathBuf,
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::{atomic_write_bytes, atomic_write_json, validate_id, DataPaths, DomainError};

use super::registry::{parse_skill_file, CapabilityRegistry, SkillDoc};

#[derive(Clone, Debug)]
pub struct WriteSkillRequest {
    /// Target plugin ID (None writes to global shared `capabilities/skills/<skill_id>/`).
    pub plugin_id: Option<String>,
    pub skill_id: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub tools: Vec<String>,
    pub body: String,
}

#[derive(Clone, Debug)]
pub struct WriteScriptRequest {
    pub plugin_id: Option<String>,
    pub skill_id: Option<String>,
    pub filename: String,
    pub content: String,
    pub executable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTransport {
    Stdio,
    Http,
}

impl McpTransport {
    pub fn parse(raw: &str) -> Result<Self, DomainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stdio" => Ok(Self::Stdio),
            "http" | "streamable_http" | "sse" => Ok(Self::Http),
            other => Err(DomainError::InvalidInput(format!(
                "unsupported mcp transport '{other}' (expected stdio|http)"
            ))),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct McpServerSpec {
    pub id: String,
    pub transport: McpTransport,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_keys: Vec<String>,
    /// Optional capability/plugin binding (None = global hub/all agents; Some(id) = scoped to plugin/session).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub updated_at: DateTime<Utc>,
}

fn default_true() -> bool {
    true
}

/// Write a standard `SKILL.md` file inside a plugin or the global skill library.
pub fn write_skill(
    registry: &CapabilityRegistry,
    req: WriteSkillRequest,
) -> Result<SkillDoc, DomainError> {
    validate_id(&req.skill_id)?;
    let body = req.body.trim();
    if body.is_empty() {
        return Err(DomainError::InvalidInput(
            "skill body cannot be empty".into(),
        ));
    }

    let target_dir = if let Some(plugin_id) = req.plugin_id.as_deref() {
        validate_id(plugin_id)?;
        let plugin_dir = registry.plugins_dir().join(plugin_id);
        if !plugin_dir.is_dir() {
            return Err(DomainError::InvalidInput(format!(
                "plugin '{plugin_id}' does not exist under {}",
                registry.plugins_dir().display()
            )));
        }
        plugin_dir.join("skills").join(&req.skill_id)
    } else {
        registry.global_skills_dir().join(&req.skill_id)
    };
    std::fs::create_dir_all(&target_dir)?;

    let name = req
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&req.skill_id);
    let description = req.description.as_deref().map(str::trim).unwrap_or("");
    let tools = normalize_id_list(req.tools)?;

    let mut md = String::from("---\n");
    md.push_str(&format!("name: {}\n", yaml_scalar(name)));
    if !description.is_empty() {
        md.push_str(&format!("description: {}\n", yaml_scalar(description)));
    }
    if !tools.is_empty() {
        md.push_str("tools:\n");
        for t in &tools {
            md.push_str(&format!("  - {t}\n"));
        }
    }
    md.push_str("---\n\n");
    md.push_str(body);
    md.push('\n');

    let skill_md_path = target_dir.join("SKILL.md");
    atomic_write_bytes(&skill_md_path, md.as_bytes())?;
    parse_skill_file(&req.skill_id, &skill_md_path)
}

/// Write a deterministic executable script inside a plugin or skill `scripts/` directory.
pub fn write_script(
    registry: &CapabilityRegistry,
    req: WriteScriptRequest,
) -> Result<PathBuf, DomainError> {
    let fname = validate_script_filename(&req.filename)?;
    let scripts_dir = match (req.plugin_id.as_deref(), req.skill_id.as_deref()) {
        (Some(plugin_id), Some(skill_id)) => {
            validate_id(plugin_id)?;
            validate_id(skill_id)?;
            registry
                .plugins_dir()
                .join(plugin_id)
                .join("skills")
                .join(skill_id)
                .join("scripts")
        }
        (Some(plugin_id), None) => {
            validate_id(plugin_id)?;
            registry.plugins_dir().join(plugin_id).join("scripts")
        }
        (None, Some(skill_id)) => {
            validate_id(skill_id)?;
            registry.global_skills_dir().join(skill_id).join("scripts")
        }
        (None, None) => {
            return Err(DomainError::InvalidInput(
                "write_script requires at least `plugin_id` or `skill_id`".into(),
            ));
        }
    };
    std::fs::create_dir_all(&scripts_dir)?;
    let dest = scripts_dir.join(&fname);
    atomic_write_bytes(&dest, req.content.as_bytes())?;
    if req.executable {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&dest)?.permissions();
            perms.set_mode(0o755);
            let _ = std::fs::set_permissions(&dest, perms);
        }
    }
    Ok(dest)
}

/// Persist a validated MCP server endpoint/stdio definition into `.data/hub/mcp_servers.json`
/// (and optionally mirror it into `<plugin_dir>/mcp.json` when bound to a plugin).
pub fn connect_mcp_server(
    paths: &DataPaths,
    registry: &CapabilityRegistry,
    mut spec: McpServerSpec,
) -> Result<(McpServerSpec, PathBuf), DomainError> {
    validate_id(&spec.id)?;
    spec.description = spec.description.trim().to_owned();
    spec.env_keys = dedup_clean(spec.env_keys);
    spec.args = spec
        .args
        .into_iter()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();

    match spec.transport {
        McpTransport::Stdio => {
            if spec
                .command
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none()
            {
                return Err(DomainError::InvalidInput(
                    "stdio MCP server requires non-empty `command`".into(),
                ));
            }
        }
        McpTransport::Http => {
            if spec
                .url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none()
            {
                return Err(DomainError::InvalidInput(
                    "http MCP server requires non-empty `url`".into(),
                ));
            }
        }
    }
    if let Some(plugin_id) = spec.plugin_id.as_deref() {
        validate_id(plugin_id)?;
    }

    let hub_mcp_path = paths.data_dir().join("hub").join("mcp_servers.json");
    let mut map: BTreeMap<String, McpServerSpec> = if hub_mcp_path.is_file() {
        let raw = std::fs::read_to_string(&hub_mcp_path)?;
        serde_json::from_str(&raw).unwrap_or_default()
    } else {
        BTreeMap::new()
    };
    map.insert(spec.id.clone(), spec.clone());
    atomic_write_json(&hub_mcp_path, &map)?;

    if let Some(plugin_id) = spec.plugin_id.as_deref() {
        let plugin_dir = registry.plugins_dir().join(plugin_id);
        if plugin_dir.is_dir() {
            let plugin_mcp_path = plugin_dir.join("mcp.json");
            let mut plugin_map: BTreeMap<String, McpServerSpec> = if plugin_mcp_path.is_file() {
                let raw = std::fs::read_to_string(&plugin_mcp_path)?;
                serde_json::from_str(&raw).unwrap_or_default()
            } else {
                BTreeMap::new()
            };
            plugin_map.insert(spec.id.clone(), spec.clone());
            atomic_write_json(&plugin_mcp_path, &plugin_map)?;
        }
    }

    Ok((spec, hub_mcp_path))
}

pub fn list_mcp_servers(paths: &DataPaths) -> Result<Vec<McpServerSpec>, DomainError> {
    let hub_mcp_path = paths.data_dir().join("hub").join("mcp_servers.json");
    if !hub_mcp_path.is_file() {
        return Ok(Vec::new());
    }
    let raw = std::fs::read_to_string(&hub_mcp_path)?;
    let map: BTreeMap<String, McpServerSpec> =
        serde_json::from_str(&raw).map_err(DomainError::Json)?;
    Ok(map.into_values().collect())
}

fn validate_script_filename(raw: &str) -> Result<String, DomainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return Err(DomainError::InvalidInput(format!(
            "invalid script filename '{raw}' (must be a flat relative filename)"
        )));
    }
    Ok(trimmed.to_owned())
}

fn yaml_scalar(raw: &str) -> String {
    if raw.contains(':')
        || raw.contains('#')
        || raw.contains('\n')
        || raw.contains('"')
        || raw.starts_with('-')
    {
        serde_json::to_string(raw).unwrap_or_else(|_| format!("\"{raw}\""))
    } else {
        raw.to_owned()
    }
}

fn normalize_id_list(items: Vec<String>) -> Result<Vec<String>, DomainError> {
    let mut out = Vec::new();
    for raw in items {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        validate_id(trimmed)?;
        if !out.iter().any(|x| x == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    Ok(out)
}

fn dedup_clean(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for raw in items {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !out.iter().any(|x| x == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn write_skill_and_script_to_global_library() {
        let dir = tempdir().unwrap();
        let registry = CapabilityRegistry::new(dir.path().join("caps"));

        let doc = write_skill(
            &registry,
            WriteSkillRequest {
                plugin_id: None,
                skill_id: "hello-skill".into(),
                name: Some("Hello Skill".into()),
                description: Some("Demo global skill".into()),
                tools: vec!["bash".into()],
                body: "Run `${SKILL_DIR}/scripts/ok.py`.".into(),
            },
        )
        .unwrap();
        assert_eq!(doc.id, "hello-skill");
        assert!(std::path::Path::new(&doc.source_path).is_file());

        let script = write_script(
            &registry,
            WriteScriptRequest {
                plugin_id: None,
                skill_id: Some("hello-skill".into()),
                filename: "ok.py".into(),
                content: "print('ok')\n".into(),
                executable: true,
            },
        )
        .unwrap();
        assert!(script.is_file());
    }
}
