use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::domain::{
    atomic_write_bytes, infer_agent_category, validate_id, DomainError, SessionEngine, TriggerMode,
};

fn default_blueprint_version() -> String {
    "1.0.0".to_owned()
}

fn serialize_blueprint_engine<S>(engine: &SessionEngine, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(&engine.as_spec())
}

fn deserialize_blueprint_engine<'de, D>(deserializer: D) -> Result<SessionEngine, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum EngineRepr {
        Short(String),
        Tagged(SessionEngine),
    }

    match EngineRepr::deserialize(deserializer)? {
        EngineRepr::Short(raw) => SessionEngine::parse(&raw).map_err(serde::de::Error::custom),
        EngineRepr::Tagged(engine) => Ok(engine),
    }
}

/// Validate an optional blueprint/agent permission ceiling (`read_only` | `workspace_write`).
/// Blueprints are NEVER allowed to declare `danger_full_access` to prevent privilege escalation.
pub fn normalize_blueprint_permission_mode(
    raw: Option<&str>,
) -> Result<Option<String>, DomainError> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    match s.to_ascii_lowercase().replace('-', "_").as_str() {
        "read_only" | "readonly" | "ro" => Ok(Some("read_only".to_owned())),
        "workspace_write" | "workspace" | "default" | "safe" => {
            Ok(Some("workspace_write".to_owned()))
        }
        "danger_full_access" | "full_access" | "full" | "yolo" | "unrestricted" => {
            Err(DomainError::InvalidInput(
                "blueprints cannot declare `danger_full_access` (only `read_only` or `workspace_write` allowed)".into(),
            ))
        }
        other => Err(DomainError::InvalidInput(format!(
            "invalid blueprint permission_mode `{other}` (expected `read_only` or `workspace_write`)"
        ))),
    }
}

/// Reusable specialist agent recipe stored in `capabilities/blueprints/<id>.yaml`.
/// Keeps role assembly razor-thin: plugin & skill mounts, wakeup cadence, real executable
/// defaults (`default_engine`, `permission_mode`, `version`), and concise role positioning.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentBlueprint {
    pub id: String,
    pub name: String,
    #[serde(default = "default_blueprint_version")]
    pub version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category: String,
    #[serde(default)]
    pub description: String,
    /// Optional legacy persona slug (omitted when blank).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub persona: String,
    /// Optional legacy workflow slug (omitted when blank).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub workflow: String,
    /// Mounted capability plugins (`capabilities/plugins/<id>` or built-in plugin slugs).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_skills: Vec<String>,
    #[serde(default)]
    pub trigger: TriggerMode,
    /// Default execution engine for specialists spawned from this blueprint (`api` or `acp:<id>`).
    #[serde(
        default,
        serialize_with = "serialize_blueprint_engine",
        deserialize_with = "deserialize_blueprint_engine"
    )]
    pub default_engine: SessionEngine,
    /// Optional execution permission ceiling (`read_only` | `workspace_write`); can only tighten host policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub default_owned_projects: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(skip_deserializing, default, skip_serializing_if = "String::is_empty")]
    pub source_path: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct BlueprintSummary {
    pub id: String,
    pub name: String,
    pub version: String,
    pub category: String,
    pub description: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub persona: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub workflow: String,
    pub plugins: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extra_skills: Vec<String>,
    pub trigger: TriggerMode,
    pub default_engine: SessionEngine,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
}

impl AgentBlueprint {
    pub fn effective_version(&self) -> String {
        let v = self.version.trim();
        if v.is_empty() {
            default_blueprint_version()
        } else {
            v.to_owned()
        }
    }

    pub fn effective_category(&self) -> String {
        if !self.category.trim().is_empty() {
            return self.category.trim().to_ascii_lowercase();
        }
        infer_agent_category(false, &self.id, &self.plugins)
    }

    pub fn summary(&self) -> BlueprintSummary {
        BlueprintSummary {
            id: self.id.clone(),
            name: self.name.clone(),
            version: self.effective_version(),
            category: self.effective_category(),
            description: self.description.clone(),
            persona: self.persona.clone(),
            workflow: self.workflow.clone(),
            plugins: self.plugins.clone(),
            extra_skills: self.extra_skills.clone(),
            trigger: self.trigger,
            default_engine: self.default_engine.clone(),
            permission_mode: self.permission_mode.clone(),
        }
    }
}

pub fn blueprint_path(blueprints_dir: &Path, id: &str) -> Result<PathBuf, DomainError> {
    validate_id(id)?;
    Ok(blueprints_dir.join(format!("{id}.yaml")))
}

pub fn load_blueprint(
    blueprints_dir: &Path,
    id: &str,
) -> Result<Option<AgentBlueprint>, DomainError> {
    let path = blueprint_path(blueprints_dir, id)?;
    let fallback = blueprints_dir.join(format!("{id}.yml"));
    let target = if path.is_file() {
        path
    } else if fallback.is_file() {
        fallback
    } else {
        return Ok(None);
    };
    let raw = std::fs::read_to_string(&target)?;
    let mut bp: AgentBlueprint = serde_yaml_ng::from_str(&raw)
        .map_err(|e| DomainError::Storage(format!("parse {}: {e}", target.display())))?;
    if bp.id.trim().is_empty() {
        bp.id = id.to_owned();
    }
    if bp.version.trim().is_empty() {
        bp.version = default_blueprint_version();
    }
    bp.permission_mode = normalize_blueprint_permission_mode(bp.permission_mode.as_deref())?;
    bp.source_path = target.display().to_string();
    Ok(Some(bp))
}

pub fn list_blueprints(blueprints_dir: &Path) -> Result<Vec<BlueprintSummary>, DomainError> {
    if !blueprints_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(blueprints_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase());
        if !matches!(ext.as_deref(), Some("yaml") | Some("yml")) {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if stem.starts_with('_') || stem.starts_with('.') {
            continue;
        }
        match load_blueprint(blueprints_dir, stem) {
            Ok(Some(bp)) => out.push(bp.summary()),
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(%err, blueprint_id = stem, "skipping malformed blueprint");
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

pub fn save_blueprint(
    blueprints_dir: &Path,
    mut blueprint: AgentBlueprint,
) -> Result<AgentBlueprint, DomainError> {
    validate_id(&blueprint.id)?;
    if blueprint.name.trim().is_empty() {
        return Err(DomainError::InvalidInput(
            "blueprint name cannot be empty".into(),
        ));
    }
    blueprint.version = blueprint.effective_version();
    blueprint.permission_mode =
        normalize_blueprint_permission_mode(blueprint.permission_mode.as_deref())?;
    std::fs::create_dir_all(blueprints_dir)?;
    let path = blueprint_path(blueprints_dir, &blueprint.id)?;
    blueprint.source_path = String::new();
    let yaml = serde_yaml_ng::to_string(&blueprint)
        .map_err(|e| DomainError::Storage(format!("serialize blueprint yaml: {e}")))?;
    atomic_write_bytes(&path, yaml.as_bytes())?;
    blueprint.source_path = path.display().to_string();
    Ok(blueprint)
}
