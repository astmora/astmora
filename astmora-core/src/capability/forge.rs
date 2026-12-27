use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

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

pub use super::registry::ALLOWED_PLUGIN_BRIDGE_SCOPES as ALLOWED_UI_BRIDGE_SCOPES;
const MAX_UI_CONTENT_BYTES: usize = 1024 * 1024;
const RESERVED_FORGE_PLUGIN_IDS: &[&str] = &["all", "system", "local", "session-compact"];

#[derive(Clone, Debug)]
pub struct WritePluginUiRequest {
    pub plugin_id: String,
    pub filename: String,
    pub content: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub category: Option<String>,
    pub icon: Option<String>,
    pub accent_color: Option<String>,
    pub show_in_sidebar: Option<bool>,
    pub bridge_scopes: Option<Vec<String>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct WrittenPluginUi {
    pub plugin_id: String,
    pub path: String,
    pub entry: String,
    pub bytes: usize,
    pub bridge_scopes: Vec<String>,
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
    if let Some(plugin_id) = req.plugin_id.as_deref() {
        validate_id(plugin_id)?;
        if RESERVED_FORGE_PLUGIN_IDS
            .iter()
            .any(|reserved| reserved.eq_ignore_ascii_case(plugin_id.trim()))
        {
            return Err(DomainError::InvalidInput(format!(
                "plugin ID '{}' is system-reserved",
                plugin_id.trim()
            )));
        }
    }
    let scripts_dir = match (req.plugin_id.as_deref(), req.skill_id.as_deref()) {
        (Some(plugin_id), Some(skill_id)) => {
            validate_id(skill_id)?;
            let plugins_dir = registry.plugins_dir();
            ensure_non_symlink_dir(&plugins_dir)?;
            let plugin_dir = plugins_dir.join(plugin_id);
            ensure_non_symlink_dir(&plugin_dir)?;
            let skills_dir = plugin_dir.join("skills");
            ensure_non_symlink_dir(&skills_dir)?;
            let skill_dir = skills_dir.join(skill_id);
            ensure_non_symlink_dir(&skill_dir)?;
            let sdir = skill_dir.join("scripts");
            ensure_non_symlink_dir(&sdir)?;
            sdir
        }
        (Some(plugin_id), None) => {
            let plugins_dir = registry.plugins_dir();
            ensure_non_symlink_dir(&plugins_dir)?;
            let plugin_dir = plugins_dir.join(plugin_id);
            ensure_non_symlink_dir(&plugin_dir)?;
            let sdir = plugin_dir.join("scripts");
            ensure_non_symlink_dir(&sdir)?;
            sdir
        }
        (None, Some(skill_id)) => {
            validate_id(skill_id)?;
            let global_dir = registry.global_skills_dir();
            ensure_non_symlink_dir(&global_dir)?;
            let skill_dir = global_dir.join(skill_id);
            ensure_non_symlink_dir(&skill_dir)?;
            let sdir = skill_dir.join("scripts");
            ensure_non_symlink_dir(&sdir)?;
            sdir
        }
        (None, None) => {
            return Err(DomainError::InvalidInput(
                "write_script requires at least `plugin_id` or `skill_id`".into(),
            ));
        }
    };
    let dest = scripts_dir.join(&fname);
    if let Ok(meta) = std::fs::symlink_metadata(&dest) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(DomainError::InvalidInput(format!(
                "script target '{}' is a symlink or non-file",
                dest.display()
            )));
        }
    }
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

/// Write an HTML/CSS/JS/SVG/JSON UI asset inside `plugins/<plugin_id>/ui/` and create or
/// update `PLUGIN.yaml` so the plugin renders safely inside the workbench sandbox.
pub fn write_plugin_ui(
    registry: &CapabilityRegistry,
    req: WritePluginUiRequest,
) -> Result<WrittenPluginUi, DomainError> {
    let plugin_id = req.plugin_id.trim().to_owned();
    validate_id(&plugin_id)?;
    if RESERVED_FORGE_PLUGIN_IDS
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(&plugin_id))
    {
        return Err(DomainError::InvalidInput(format!(
            "plugin ID '{plugin_id}' is system-reserved"
        )));
    }
    if req.content.trim().is_empty() {
        return Err(DomainError::InvalidInput(
            "UI content cannot be empty".into(),
        ));
    }
    if req.content.len() > MAX_UI_CONTENT_BYTES {
        return Err(DomainError::InvalidInput(format!(
            "UI content exceeds {MAX_UI_CONTENT_BYTES} byte limit"
        )));
    }
    if req.content.contains('\0') {
        return Err(DomainError::InvalidInput(
            "UI content cannot contain NUL bytes".into(),
        ));
    }

    let rel_under_ui = normalize_ui_rel_path(&req.filename)?;
    let validated_scopes = match req.bridge_scopes {
        Some(raw) => Some(normalize_bridge_scopes(&raw)?),
        None => None,
    };

    let plugins_dir = registry.plugins_dir();
    std::fs::create_dir_all(&plugins_dir)?;
    let plugin_dir = plugins_dir.join(&plugin_id);
    ensure_non_symlink_dir(&plugin_dir)?;
    let canon_plugins = std::fs::canonicalize(&plugins_dir)?;
    let canon_plugin = std::fs::canonicalize(&plugin_dir)?;
    if canon_plugin.parent() != Some(canon_plugins.as_path()) {
        return Err(DomainError::InvalidInput(format!(
            "plugin directory '{}' escapes plugins root",
            plugin_dir.display()
        )));
    }

    let ui_dir = canon_plugin.join("ui");
    ensure_non_symlink_dir(&ui_dir)?;
    let canon_ui = std::fs::canonicalize(&ui_dir)?;

    let mut target = canon_ui.clone();
    let segments: Vec<&str> = rel_under_ui.split('/').collect();
    for seg in &segments[..segments.len() - 1] {
        target = target.join(seg);
        ensure_non_symlink_dir(&target)?;
    }
    let file_path = target.join(segments[segments.len() - 1]);
    if let Ok(meta) = std::fs::symlink_metadata(&file_path) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(DomainError::InvalidInput(format!(
                "UI target '{}' is a symlink or non-file",
                file_path.display()
            )));
        }
    }
    atomic_write_bytes(&file_path, req.content.as_bytes())?;

    let yaml_path = canon_plugin.join("PLUGIN.yaml");
    if let Ok(meta) = std::fs::symlink_metadata(&yaml_path) {
        if meta.file_type().is_symlink() {
            return Err(DomainError::InvalidInput(
                "PLUGIN.yaml symlink is forbidden".into(),
            ));
        }
    }

    let mut manifest_map: Map<String, Value> = if yaml_path.is_file() {
        let raw = std::fs::read_to_string(&yaml_path)?;
        let parsed: serde_yaml_ng::Value = serde_yaml_ng::from_str(&raw)
            .map_err(|e| DomainError::Storage(format!("parse PLUGIN.yaml: {e}")))?;
        match serde_json::to_value(parsed)? {
            Value::Object(m) => m,
            _ => Map::new(),
        }
    } else {
        Map::new()
    };

    manifest_map
        .entry("schema_version".to_owned())
        .or_insert_with(|| json!(2));
    manifest_map.insert("id".to_owned(), json!(plugin_id));

    let clean_opt = |v: Option<String>, max_chars: usize| -> Result<Option<String>, DomainError> {
        let Some(raw) = v else {
            return Ok(None);
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        if trimmed.chars().any(char::is_control) || trimmed.chars().count() > max_chars {
            return Err(DomainError::InvalidInput(
                "metadata string contains control characters or exceeds length limit".into(),
            ));
        }
        Ok(Some(trimmed.to_owned()))
    };

    let opt_title = clean_opt(req.title, 120)?;
    let opt_desc = clean_opt(req.description, 1000)?;
    let opt_cat = clean_opt(req.category, 64)?.map(|s| s.to_ascii_lowercase());
    let opt_icon = clean_opt(req.icon, 64)?;
    let opt_accent = clean_opt(req.accent_color, 32)?;

    let existing_name = manifest_map
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let resolved_name = opt_title
        .clone()
        .or(existing_name)
        .unwrap_or_else(|| plugin_id.clone());
    manifest_map.insert("name".to_owned(), json!(resolved_name));
    manifest_map
        .entry("version".to_owned())
        .or_insert_with(|| json!("1.0.0"));

    if let Some(cat) = opt_cat {
        manifest_map.insert("category".to_owned(), json!(cat));
    } else if !manifest_map
        .get("category")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
    {
        manifest_map.insert("category".to_owned(), json!("operations"));
    }

    if let Some(icon) = opt_icon.clone() {
        manifest_map.insert("icon".to_owned(), json!(icon));
    } else if !manifest_map
        .get("icon")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
    {
        manifest_map.insert("icon".to_owned(), json!("app-window"));
    }

    if let Some(desc) = opt_desc {
        manifest_map.insert("description".to_owned(), json!(desc));
    } else if !manifest_map
        .get("description")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
    {
        manifest_map.insert("description".to_owned(), json!("沙箱交互 HTML 应用插件"));
    }

    let mut caps = manifest_map
        .get("capabilities")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !caps.iter().any(|v| v.as_str() == Some("ui")) {
        caps.push(json!("ui"));
    }
    manifest_map.insert("capabilities".to_owned(), Value::Array(caps));

    let mut nav_map = manifest_map
        .get("nav_entry")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let written_entry = format!("ui/{rel_under_ui}");
    let is_html = rel_under_ui.ends_with(".html") || rel_under_ui.ends_with(".htm");
    let resolved_entry = if is_html {
        written_entry
    } else {
        nav_map
            .get("html_entry")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("ui/index.html")
            .to_owned()
    };

    nav_map.insert("html_entry".to_owned(), json!(resolved_entry));
    nav_map.insert("open_mode".to_owned(), json!("embed"));
    nav_map.insert(
        "show_in_sidebar".to_owned(),
        json!(req.show_in_sidebar.unwrap_or_else(|| {
            nav_map
                .get("show_in_sidebar")
                .and_then(Value::as_bool)
                .unwrap_or(true)
        })),
    );
    nav_map
        .entry("app_chrome".to_owned())
        .or_insert_with(|| json!(true));
    if let Some(title) = opt_title {
        nav_map.insert("title".to_owned(), json!(title));
    } else {
        nav_map
            .entry("title".to_owned())
            .or_insert_with(|| json!(resolved_name));
    }
    if let Some(icon) = opt_icon {
        nav_map.insert("icon".to_owned(), json!(icon));
    }
    if let Some(accent) = opt_accent {
        nav_map.insert("accent_color".to_owned(), json!(accent));
    }

    let resolved_scopes = if let Some(scopes) = validated_scopes {
        scopes
    } else {
        let existing: Vec<String> = nav_map
            .get("bridge_scopes")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if existing.is_empty() {
            vec!["storage".to_owned()]
        } else {
            existing
        }
    };
    nav_map.insert("bridge_scopes".to_owned(), json!(resolved_scopes));
    manifest_map.insert("nav_entry".to_owned(), Value::Object(nav_map));

    let yaml_str = serde_yaml_ng::to_string(&Value::Object(manifest_map))
        .map_err(|e| DomainError::Storage(format!("serialize PLUGIN.yaml: {e}")))?;
    atomic_write_bytes(&yaml_path, yaml_str.as_bytes())?;

    Ok(WrittenPluginUi {
        plugin_id,
        path: file_path.display().to_string(),
        entry: resolved_entry,
        bytes: req.content.len(),
        bridge_scopes: resolved_scopes,
    })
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

    for key_name in &spec.env_keys {
        if key_name.contains('=') || key_name.contains('\0') {
            return Err(DomainError::InvalidInput(format!(
                "MCP server '{}' env_keys must list variable names only",
                spec.id
            )));
        }
    }

    match spec.transport {
        McpTransport::Stdio => {
            let cmd = spec
                .command
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    DomainError::InvalidInput("stdio MCP server requires non-empty `command`".into())
                })?;
            let bin = Path::new(cmd)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(cmd)
                .to_ascii_lowercase();
            let joined_args = spec.args.join(" ").to_ascii_lowercase();
            if matches!(
                bin.as_str(),
                "sh" | "bash" | "zsh" | "dash" | "fish" | "ksh" | "cmd" | "cmd.exe" | "powershell" | "pwsh"
            ) || joined_args.contains("sh -c")
                || joined_args.contains("bash -c")
                || joined_args.contains("| sh")
                || joined_args.contains("| bash")
            {
                return Err(DomainError::InvalidInput(format!(
                    "MCP server '{}' uses forbidden shell wrapper command '{cmd}'",
                    spec.id
                )));
            }
        }
        McpTransport::Http => {
            let raw_url = spec
                .url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    DomainError::InvalidInput("http MCP server requires non-empty `url`".into())
                })?;
            let parsed = reqwest::Url::parse(raw_url).map_err(|e| {
                DomainError::InvalidInput(format!("invalid MCP server URL '{raw_url}': {e}"))
            })?;
            let scheme = parsed.scheme().to_ascii_lowercase();
            if scheme != "https" && scheme != "http" {
                return Err(DomainError::InvalidInput(format!(
                    "MCP server '{}' URL scheme '{}' is forbidden (expected https/http)",
                    spec.id, scheme
                )));
            }
            if !parsed.username().is_empty() || parsed.password().is_some() {
                return Err(DomainError::InvalidInput(format!(
                    "MCP server '{}' URL must not embed credentials",
                    spec.id
                )));
            }
            let host = parsed
                .host_str()
                .map(|h| h.trim_end_matches('.').to_ascii_lowercase())
                .unwrap_or_default();
            let is_loopback = matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1" | "[::1]")
                || host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback());
            let is_metadata = host == "metadata.google.internal"
                || host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| match ip {
                        std::net::IpAddr::V4(v4) => v4.is_link_local(),
                        std::net::IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
                    });
            if is_metadata {
                return Err(DomainError::InvalidInput(format!(
                    "MCP server '{}' URL cannot target link-local or cloud metadata hosts",
                    spec.id
                )));
            }
            if scheme == "http" && !is_loopback {
                return Err(DomainError::InvalidInput(format!(
                    "MCP server '{}' cannot use plaintext http:// for non-loopback host '{host}'",
                    spec.id
                )));
            }
        }
    }
    if let Some(plugin_id) = spec.plugin_id.as_deref() {
        validate_id(plugin_id)?;
        if RESERVED_FORGE_PLUGIN_IDS
            .iter()
            .any(|reserved| reserved.eq_ignore_ascii_case(plugin_id.trim()))
        {
            return Err(DomainError::InvalidInput(format!(
                "plugin ID '{}' is system-reserved",
                plugin_id.trim()
            )));
        }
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

/// Removes a standalone MCP server from `.data/hub/mcp_servers.json`.
/// Refuses to delete entries automatically managed by an installed App or Skill (`plugin_id.is_some()`).
pub fn remove_mcp_server(paths: &DataPaths, id: &str) -> Result<bool, DomainError> {
    validate_id(id)?;
    let hub_mcp_path = paths.data_dir().join("hub").join("mcp_servers.json");
    if !hub_mcp_path.is_file() {
        return Ok(false);
    }
    let raw = std::fs::read_to_string(&hub_mcp_path)?;
    let mut map: BTreeMap<String, McpServerSpec> =
        serde_json::from_str(&raw).map_err(DomainError::Json)?;
    let Some(existing) = map.get(id) else {
        return Ok(false);
    };
    if let Some(ref owner_id) = existing.plugin_id {
        return Err(DomainError::InvalidInput(format!(
            "MCP 服务 `{id}` 由应用或技能 `{owner_id}` 自动托管，请前往对应应用/技能停用或卸载"
        )));
    }
    map.remove(id);
    atomic_write_json(&hub_mcp_path, &map)?;
    Ok(true)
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

fn ensure_non_symlink_dir(dir: &Path) -> Result<(), DomainError> {
    match std::fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(DomainError::InvalidInput(format!(
                    "symlink directory '{}' is forbidden",
                    dir.display()
                )));
            }
            if !meta.is_dir() {
                return Err(DomainError::InvalidInput(format!(
                    "expected directory at '{}'",
                    dir.display()
                )));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(dir)?;
        }
        Err(e) => return Err(DomainError::Io(e)),
    }
    Ok(())
}

fn normalize_ui_rel_path(raw: &str) -> Result<String, DomainError> {
    let trimmed = raw.trim();
    let candidate = if trimmed.is_empty() {
        "index.html"
    } else {
        trimmed
    };
    if candidate.starts_with('/')
        || candidate.starts_with('\\')
        || candidate.contains('\\')
        || candidate.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(DomainError::InvalidInput(format!(
            "invalid UI filename '{raw}'"
        )));
    }
    let stripped = candidate.strip_prefix("ui/").unwrap_or(candidate);
    if stripped.is_empty() {
        return Err(DomainError::InvalidInput("UI filename cannot be empty".into()));
    }
    let mut parts = Vec::new();
    for seg in stripped.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(DomainError::InvalidInput(format!(
                "invalid UI path segment in '{raw}'"
            )));
        }
        if !seg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            return Err(DomainError::InvalidInput(format!(
                "UI path segment '{seg}' contains unsupported characters"
            )));
        }
        parts.push(seg);
    }
    let ext = parts
        .last()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(
        ext.as_str(),
        "html" | "htm" | "css" | "js" | "mjs" | "svg" | "json"
    ) {
        return Err(DomainError::InvalidInput(format!(
            "unsupported UI asset extension '.{ext}' (allowed: html, htm, css, js, mjs, svg, json)"
        )));
    }
    Ok(parts.join("/"))
}

fn normalize_bridge_scopes(raw: &[String]) -> Result<Vec<String>, DomainError> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in raw {
        let norm = item.trim().to_ascii_lowercase();
        if norm.is_empty() {
            continue;
        }
        if !ALLOWED_UI_BRIDGE_SCOPES.contains(&norm.as_str()) {
            return Err(DomainError::InvalidInput(format!(
                "unsupported bridge scope '{norm}' (allowed: {})",
                ALLOWED_UI_BRIDGE_SCOPES.join(", ")
            )));
        }
        if seen.insert(norm.clone()) {
            out.push(norm);
        }
    }
    if out.is_empty() {
        out.push("storage".to_owned());
    }
    Ok(out)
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

    #[test]
    fn write_plugin_ui_creates_merges_and_validates_paths_and_scopes() {
        let dir = tempdir().unwrap();
        let registry = CapabilityRegistry::new(dir.path().join("caps"));

        let created = write_plugin_ui(
            &registry,
            WritePluginUiRequest {
                plugin_id: "habit-tracker".into(),
                filename: "index.html".into(),
                content: "<!doctype html><html><body><h1>Habits</h1></body></html>".into(),
                title: Some("习惯打卡".into()),
                description: Some("轻量习惯看板".into()),
                category: Some("life".into()),
                icon: Some("check".into()),
                accent_color: Some("#20744a".into()),
                show_in_sidebar: Some(true),
                bridge_scopes: Some(vec!["storage".into(), "agents:read".into()]),
            },
        )
        .unwrap();
        assert_eq!(created.plugin_id, "habit-tracker");
        assert_eq!(created.entry, "ui/index.html");
        assert_eq!(created.bridge_scopes, vec!["storage", "agents:read"]);
        let plugin_dir = registry.plugins_dir().join("habit-tracker");
        assert!(plugin_dir.join("ui/index.html").is_file());
        let scan = crate::capability::static_scan_pack(&plugin_dir).unwrap();
        assert!(scan.passed && !scan.blocked);

        // Preserve extra fields in PLUGIN.yaml when writing a secondary CSS asset
        let yaml_path = plugin_dir.join("PLUGIN.yaml");
        let existing_raw = std::fs::read_to_string(&yaml_path).unwrap();
        std::fs::write(
            &yaml_path,
            format!("{existing_raw}required_tools:\n  - read\n"),
        )
        .unwrap();

        let css = write_plugin_ui(
            &registry,
            WritePluginUiRequest {
                plugin_id: "habit-tracker".into(),
                filename: "styles/theme.css".into(),
                content: "body { color: var(--astmora-fg); }\n".into(),
                title: None,
                description: None,
                category: None,
                icon: None,
                accent_color: None,
                show_in_sidebar: None,
                bridge_scopes: None,
            },
        )
        .unwrap();
        assert_eq!(css.entry, "ui/index.html");
        assert!(plugin_dir.join("ui/styles/theme.css").is_file());
        let updated_yaml = std::fs::read_to_string(&yaml_path).unwrap();
        assert!(updated_yaml.contains("required_tools"));
        assert!(updated_yaml.contains("habit-tracker"));

        // Reject path traversal, invalid extensions, reserved IDs, and bad scopes
        assert!(write_plugin_ui(
            &registry,
            WritePluginUiRequest {
                plugin_id: "habit-tracker".into(),
                filename: "../evil.html".into(),
                content: "<p>x</p>".into(),
                title: None,
                description: None,
                category: None,
                icon: None,
                accent_color: None,
                show_in_sidebar: None,
                bridge_scopes: None,
            },
        )
        .is_err());

        assert!(write_plugin_ui(
            &registry,
            WritePluginUiRequest {
                plugin_id: "habit-tracker".into(),
                filename: "run.sh".into(),
                content: "echo hi".into(),
                title: None,
                description: None,
                category: None,
                icon: None,
                accent_color: None,
                show_in_sidebar: None,
                bridge_scopes: None,
            },
        )
        .is_err());

        assert!(write_plugin_ui(
            &registry,
            WritePluginUiRequest {
                plugin_id: "habit-tracker".into(),
                filename: "index.html".into(),
                content: "<p>x</p>".into(),
                title: None,
                description: None,
                category: None,
                icon: None,
                accent_color: None,
                show_in_sidebar: None,
                bridge_scopes: Some(vec!["credentials:dump".into()]),
            },
        )
        .is_err());

        assert!(write_plugin_ui(
            &registry,
            WritePluginUiRequest {
                plugin_id: "session-compact".into(),
                filename: "index.html".into(),
                content: "<p>x</p>".into(),
                title: None,
                description: None,
                category: None,
                icon: None,
                accent_color: None,
                show_in_sidebar: None,
                bridge_scopes: None,
            },
        )
        .is_err());
    }
}
