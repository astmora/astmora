use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::domain::{
    atomic_write_bytes, atomic_write_json, validate_id, DataPaths, DomainError,
};

use super::pack::{CapabilityRegistry, LoadedPack, PackManifest, SkillDoc};

const DEFAULT_SMOKE_TIMEOUT_SECS: u64 = 60;
const MAX_SMOKE_TIMEOUT_SECS: u64 = 180;
const MAX_SMOKE_OUTPUT_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillSlot {
    Main,
    Fork,
}

impl SkillSlot {
    pub fn parse(raw: &str) -> Result<Self, DomainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "main" | "main_skills" => Ok(Self::Main),
            "fork" | "fork_skills" => Ok(Self::Fork),
            other => Err(DomainError::InvalidInput(format!(
                "invalid skill slot '{other}' (expected 'main' or 'fork')"
            ))),
        }
    }
}

#[derive(Clone, Debug)]
pub struct UpsertPackRequest {
    pub id: String,
    pub name: Option<String>,
    pub version: Option<String>,
    pub category: Option<String>,
    pub tags: Option<Vec<String>>,
    pub description: Option<String>,
    pub main_skills: Option<Vec<String>>,
    pub fork_skills: Option<Vec<String>>,
    pub required_tools: Option<Vec<String>>,
    pub prompt_md: Option<String>,
    pub quality_bar_md: Option<String>,
}

#[derive(Clone, Debug)]
pub struct WriteSkillRequest {
    /// Target pack ID (None writes to global shared `capabilities/skills/<skill_id>/`).
    pub pack_id: Option<String>,
    pub skill_id: String,
    pub name: Option<String>,
    pub description: String,
    pub tools: Vec<String>,
    pub body: String,
    /// When targeting a pack, optionally register the skill into `main_skills` or `fork_skills`.
    pub slot: Option<SkillSlot>,
}

#[derive(Clone, Debug)]
pub struct WriteScriptRequest {
    pub pack_id: Option<String>,
    pub skill_id: Option<String>,
    pub filename: String,
    pub content: String,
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
            "http" | "sse" | "streamable_http" => Ok(Self::Http),
            other => Err(DomainError::InvalidInput(format!(
                "invalid MCP transport '{other}' (expected 'stdio' or 'http')"
            ))),
        }
    }
}

/// Declarative MCP Server bridge registration managed by `capability_forge(connect_mcp)`.
/// Never stores raw secrets: credentials are referenced strictly by environment variable names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_id: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub updated_at: DateTime<Utc>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize)]
pub struct ScriptSyntaxCheck {
    pub path: String,
    pub checker: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SmokeRunResult {
    pub command: String,
    pub cwd: String,
    pub ok: bool,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct VerifyPackReport {
    pub pack_id: String,
    pub passed: bool,
    pub pack_dir: String,
    pub manifest_valid: bool,
    pub missing_skills: Vec<String>,
    pub script_checks: Vec<ScriptSyntaxCheck>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub smoke: Option<SmokeRunResult>,
    pub issues: Vec<String>,
}

/// Register a new capability pack or atomically update an existing pack under `capabilities/packs/<id>/`.
pub fn upsert_pack(
    registry: &CapabilityRegistry,
    req: UpsertPackRequest,
    require_new: bool,
) -> Result<LoadedPack, DomainError> {
    validate_id(&req.id)?;
    let pack_dir = registry.packs_dir().join(&req.id);
    let manifest_path = pack_dir.join("PACK.yaml");
    let exists = manifest_path.is_file();

    if require_new && exists {
        return Err(DomainError::InvalidInput(format!(
            "capability pack '{}' already exists (use action='update_pack' to modify it)",
            req.id
        )));
    }
    if !require_new && !exists {
        return Err(DomainError::InvalidInput(format!(
            "capability pack '{}' does not exist (use action='register_pack' to create it)",
            req.id
        )));
    }

    let mut manifest = if exists {
        let raw = std::fs::read_to_string(&manifest_path)?;
        serde_yaml_ng::from_str::<PackManifest>(&raw).map_err(|e| {
            DomainError::Storage(format!("parse {}: {e}", manifest_path.display()))
        })?
    } else {
        PackManifest {
            id: req.id.clone(),
            name: req.name.clone().unwrap_or_else(|| req.id.clone()),
            version: "0.1.0".to_owned(),
            ..PackManifest::default()
        }
    };

    manifest.id = req.id.clone();
    if let Some(name) = req.name.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) {
        manifest.name = name;
    }
    if let Some(ver) = req.version.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) {
        manifest.version = ver;
    }
    if let Some(cat) = req
        .category
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
    {
        manifest.category = cat;
    }
    if let Some(tags) = req.tags {
        manifest.tags = dedup_clean(tags);
    }
    if let Some(desc) = req.description {
        manifest.description = desc.trim().to_owned();
    }
    if let Some(main_skills) = req.main_skills {
        manifest.main_skills = normalize_id_list(main_skills)?;
    }
    if let Some(fork_skills) = req.fork_skills {
        manifest.fork_skills = normalize_id_list(fork_skills)?;
    }
    if let Some(tools) = req.required_tools {
        manifest.required_tools = dedup_clean(tools);
    }

    std::fs::create_dir_all(&pack_dir)?;
    let yaml = serde_yaml_ng::to_string(&manifest)
        .map_err(|e| DomainError::Storage(format!("serialize PACK.yaml: {e}")))?;
    atomic_write_bytes(&manifest_path, yaml.as_bytes())?;

    if let Some(prompt_md) = req.prompt_md {
        atomic_write_bytes(&pack_dir.join("PROMPT.md"), prompt_md.as_bytes())?;
    }
    if let Some(quality_bar_md) = req.quality_bar_md {
        atomic_write_bytes(&pack_dir.join("QUALITY_BAR.md"), quality_bar_md.as_bytes())?;
    }

    registry.load_pack(&req.id)?.ok_or_else(|| {
        DomainError::Storage(format!(
            "pack '{}' was written but could not be reloaded",
            req.id
        ))
    })
}

/// Write a standard `agentskills.io` `SKILL.md` file inside a capability pack or the global skill library.
/// When `pack_id` and `slot` are specified, automatically registers `skill_id` into `PACK.yaml`.
pub fn write_skill(
    registry: &CapabilityRegistry,
    req: WriteSkillRequest,
) -> Result<SkillDoc, DomainError> {
    validate_id(&req.skill_id)?;
    let skill_name = req
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&req.skill_id)
        .to_owned();
    let description = req.description.trim().to_owned();
    let tools = dedup_clean(req.tools);

    let target_dir = if let Some(pack_id) = req.pack_id.as_deref() {
        validate_id(pack_id)?;
        let pack_dir = registry.packs_dir().join(pack_id);
        if !pack_dir.join("PACK.yaml").is_file() {
            return Err(DomainError::InvalidInput(format!(
                "capability pack '{pack_id}' does not exist yet; call capability_registry(action='register_pack') first"
            )));
        }
        pack_dir.join("skills").join(&req.skill_id)
    } else {
        registry.global_skills_dir().join(&req.skill_id)
    };

    #[derive(Serialize)]
    struct FrontmatterOut<'a> {
        name: &'a str,
        description: &'a str,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        tools: &'a Vec<String>,
    }

    let fm_yaml = serde_yaml_ng::to_string(&FrontmatterOut {
        name: &skill_name,
        description: &description,
        tools: &tools,
    })
    .map_err(|e| DomainError::Storage(format!("serialize SKILL.md frontmatter: {e}")))?;

    let rendered = format!(
        "---\n{}---\n\n{}\n",
        fm_yaml,
        req.body.trim()
    );
    let skill_md_path = target_dir.join("SKILL.md");
    atomic_write_bytes(&skill_md_path, rendered.as_bytes())?;

    // Auto-register into PACK.yaml slot if requested.
    if let (Some(pack_id), Some(slot)) = (req.pack_id.as_deref(), req.slot) {
        let manifest_path = registry.packs_dir().join(pack_id).join("PACK.yaml");
        if manifest_path.is_file() {
            let raw = std::fs::read_to_string(&manifest_path)?;
            let mut manifest: PackManifest = serde_yaml_ng::from_str(&raw).map_err(|e| {
                DomainError::Storage(format!("parse {}: {e}", manifest_path.display()))
            })?;
            let list = match slot {
                SkillSlot::Main => &mut manifest.main_skills,
                SkillSlot::Fork => &mut manifest.fork_skills,
            };
            if !list.iter().any(|s| s == &req.skill_id) {
                list.push(req.skill_id.clone());
                let yaml = serde_yaml_ng::to_string(&manifest)
                    .map_err(|e| DomainError::Storage(format!("serialize PACK.yaml: {e}")))?;
                atomic_write_bytes(&manifest_path, yaml.as_bytes())?;
            }
        }
    }

    super::pack::parse_skill_file(&req.skill_id, &skill_md_path)
}

/// Write a deterministic executable script inside a capability pack or skill `scripts/` directory.
pub fn write_script(
    registry: &CapabilityRegistry,
    req: WriteScriptRequest,
) -> Result<PathBuf, DomainError> {
    let filename = validate_script_filename(&req.filename)?;
    let scripts_dir = match (req.pack_id.as_deref(), req.skill_id.as_deref()) {
        (Some(pack_id), Some(skill_id)) => {
            validate_id(pack_id)?;
            validate_id(skill_id)?;
            registry
                .packs_dir()
                .join(pack_id)
                .join("skills")
                .join(skill_id)
                .join("scripts")
        }
        (Some(pack_id), None) => {
            validate_id(pack_id)?;
            registry.packs_dir().join(pack_id).join("scripts")
        }
        (None, Some(skill_id)) => {
            validate_id(skill_id)?;
            registry
                .global_skills_dir()
                .join(skill_id)
                .join("scripts")
        }
        (None, None) => {
            return Err(DomainError::InvalidInput(
                "write_script requires at least `pack_id` or `skill_id`".into(),
            ));
        }
    };

    let target = scripts_dir.join(&filename);
    atomic_write_bytes(&target, req.content.as_bytes())?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(&target) {
            let mut perms = meta.permissions();
            perms.set_mode(0o755);
            let _ = std::fs::set_permissions(&target, perms);
        }
    }

    Ok(target)
}

/// Register or update a declarative MCP server bridge in `.data/hub/mcp_servers.json`
/// (and optionally mirror it into `<pack_dir>/mcp.json` when bound to a pack).
pub fn connect_mcp_server(
    paths: &DataPaths,
    registry: &CapabilityRegistry,
    spec: McpServerSpec,
) -> Result<(McpServerSpec, PathBuf), DomainError> {
    validate_id(&spec.id)?;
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
    if let Some(pack_id) = spec.pack_id.as_deref() {
        validate_id(pack_id)?;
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

    if let Some(pack_id) = spec.pack_id.as_deref() {
        let pack_dir = registry.packs_dir().join(pack_id);
        if pack_dir.is_dir() {
            let pack_mcp_path = pack_dir.join("mcp.json");
            let mut pack_map: BTreeMap<String, McpServerSpec> = if pack_mcp_path.is_file() {
                let raw = std::fs::read_to_string(&pack_mcp_path)?;
                serde_json::from_str(&raw).unwrap_or_default()
            } else {
                BTreeMap::new()
            };
            pack_map.insert(spec.id.clone(), spec.clone());
            atomic_write_json(&pack_mcp_path, &pack_map)?;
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

/// Structurally validate a capability pack, syntax-check its `.py`/`.sh` scripts, and optionally
/// execute a real smoke test command (`smoke_command`) to enforce "never ship untested capabilities".
pub async fn verify_pack(
    registry: &CapabilityRegistry,
    pack_id: &str,
    smoke_command: Option<&str>,
    smoke_cwd: Option<&Path>,
    timeout_secs: Option<u64>,
    cancel_rx: Option<&mut watch::Receiver<bool>>,
) -> Result<VerifyPackReport, DomainError> {
    validate_id(pack_id)?;
    let mut issues = Vec::new();

    let Some(loaded) = registry.load_pack(pack_id)? else {
        let missing_dir = registry.packs_dir().join(pack_id);
        return Ok(VerifyPackReport {
            pack_id: pack_id.to_owned(),
            passed: false,
            pack_dir: missing_dir.display().to_string(),
            manifest_valid: false,
            missing_skills: Vec::new(),
            script_checks: Vec::new(),
            smoke: None,
            issues: vec![format!(
                "PACK.yaml not found at {}",
                missing_dir.join("PACK.yaml").display()
            )],
        });
    };
    let pack_dir = PathBuf::from(&loaded.root_dir);

    if loaded.manifest.name.trim().is_empty() {
        issues.push("manifest `name` is empty".into());
    }
    if loaded.manifest.description.trim().is_empty() {
        issues.push("manifest `description` is empty".into());
    }
    if loaded.prompt_md.trim().is_empty() {
        issues.push("PROMPT.md is missing or empty".into());
    }

    let mut missing_skills = Vec::new();
    for sid in loaded
        .manifest
        .main_skills
        .iter()
        .chain(loaded.manifest.fork_skills.iter())
    {
        if !loaded.skills.iter().any(|doc| doc.id == *sid) {
            missing_skills.push(sid.clone());
        }
    }
    if !missing_skills.is_empty() {
        issues.push(format!(
            "declared skills missing SKILL.md: {}",
            missing_skills.join(", ")
        ));
    }

    let mut all_scripts = loaded.scripts.clone();
    for skill in &loaded.skills {
        all_scripts.extend(skill.scripts.clone());
    }
    all_scripts.sort();
    all_scripts.dedup();

    let mut script_checks = Vec::new();
    for script_path in all_scripts {
        if let Some(check) = syntax_check_script(Path::new(&script_path)).await {
            if !check.ok {
                issues.push(format!(
                    "script syntax check failed for {}: {}",
                    check.path,
                    check.error.as_deref().unwrap_or("unknown error")
                ));
            }
            script_checks.push(check);
        }
    }

    let smoke = if let Some(cmd) = smoke_command.map(str::trim).filter(|s| !s.is_empty()) {
        let cwd = smoke_cwd
            .filter(|p| p.is_dir())
            .unwrap_or(pack_dir.as_path());
        let timeout = timeout_secs
            .unwrap_or(DEFAULT_SMOKE_TIMEOUT_SECS)
            .clamp(1, MAX_SMOKE_TIMEOUT_SECS);
        let res = run_smoke_command(cmd, cwd, timeout, cancel_rx).await;
        if !res.ok {
            issues.push(format!(
                "smoke command failed (exit_code={}): {}",
                res.exit_code,
                res.stderr.trim()
            ));
        }
        Some(res)
    } else {
        None
    };

    let passed = issues.is_empty();
    Ok(VerifyPackReport {
        pack_id: pack_id.to_owned(),
        passed,
        pack_dir: pack_dir.display().to_string(),
        manifest_valid: true,
        missing_skills,
        script_checks,
        smoke,
        issues,
    })
}

async fn syntax_check_script(path: &Path) -> Option<ScriptSyntaxCheck> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let (checker, program, args): (&str, &str, Vec<String>) = match ext.as_str() {
        "py" => (
            "python3 -B compile()",
            "python3",
            vec![
                "-B".into(),
                "-c".into(),
                "import sys; compile(open(sys.argv[1], encoding='utf-8').read(), sys.argv[1], 'exec')"
                    .into(),
                path.display().to_string(),
            ],
        ),
        "sh" | "bash" => (
            "bash -n",
            "bash",
            vec!["-n".into(), path.display().to_string()],
        ),
        _ => return None,
    };

    let out = tokio::time::timeout(
        Duration::from_secs(15),
        tokio::process::Command::new(program)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output(),
    )
    .await;

    match out {
        Ok(Ok(output)) if output.status.success() => Some(ScriptSyntaxCheck {
            path: path.display().to_string(),
            checker: checker.into(),
            ok: true,
            error: None,
        }),
        Ok(Ok(output)) => Some(ScriptSyntaxCheck {
            path: path.display().to_string(),
            checker: checker.into(),
            ok: false,
            error: Some(String::from_utf8_lossy(&output.stderr).trim().to_owned()),
        }),
        Ok(Err(err)) => Some(ScriptSyntaxCheck {
            path: path.display().to_string(),
            checker: checker.into(),
            ok: false,
            error: Some(err.to_string()),
        }),
        Err(_) => Some(ScriptSyntaxCheck {
            path: path.display().to_string(),
            checker: checker.into(),
            ok: false,
            error: Some("syntax check timed out".into()),
        }),
    }
}

async fn run_smoke_command(
    command: &str,
    cwd: &Path,
    timeout_secs: u64,
    mut cancel_rx: Option<&mut watch::Receiver<bool>>,
) -> SmokeRunResult {
    let fut = async {
        tokio::process::Command::new("bash")
            .arg("-lc")
            .arg(command)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .output()
            .await
    };

    let wait_cancel = async {
        match cancel_rx.as_mut() {
            Some(rx) => loop {
                if *rx.borrow() {
                    break;
                }
                if rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            },
            None => std::future::pending::<()>().await,
        }
    };

    let result = tokio::select! {
        biased;
        () = wait_cancel => {
            return SmokeRunResult {
                command: command.to_owned(),
                cwd: cwd.display().to_string(),
                ok: false,
                exit_code: -1,
                stdout: String::new(),
                stderr: "smoke command cancelled".into(),
            };
        }
        res = tokio::time::timeout(Duration::from_secs(timeout_secs), fut) => res,
    };

    match result {
        Ok(Ok(output)) => SmokeRunResult {
            command: command.to_owned(),
            cwd: cwd.display().to_string(),
            ok: output.status.success(),
            exit_code: output.status.code().unwrap_or(-1),
            stdout: truncate_utf8(&String::from_utf8_lossy(&output.stdout), MAX_SMOKE_OUTPUT_BYTES),
            stderr: truncate_utf8(&String::from_utf8_lossy(&output.stderr), MAX_SMOKE_OUTPUT_BYTES),
        },
        Ok(Err(err)) => SmokeRunResult {
            command: command.to_owned(),
            cwd: cwd.display().to_string(),
            ok: false,
            exit_code: -1,
            stdout: String::new(),
            stderr: format!("spawn smoke command failed: {err}"),
        },
        Err(_) => SmokeRunResult {
            command: command.to_owned(),
            cwd: cwd.display().to_string(),
            ok: false,
            exit_code: -1,
            stdout: String::new(),
            stderr: format!("smoke command timed out after {timeout_secs}s"),
        },
    }
}

fn validate_script_filename(raw: &str) -> Result<String, DomainError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.starts_with('.')
    {
        return Err(DomainError::InvalidInput(format!(
            "invalid script filename '{raw}' (must be a plain filename without path separators)"
        )));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(DomainError::InvalidInput(format!(
            "invalid characters in script filename '{raw}'"
        )));
    }
    Ok(trimmed.to_owned())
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
        if trimmed.is_empty() {
            continue;
        }
        if !out.iter().any(|x| x == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n... [truncated {} bytes]",
        &input[..end],
        input.len().saturating_sub(end)
    )
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[tokio::test]
    async fn verify_pack_checks_python_syntax_without_creating_pycache() {
        let dir = tempdir().unwrap();
        let registry = CapabilityRegistry::new(dir.path().to_path_buf());

        upsert_pack(
            &registry,
            UpsertPackRequest {
                id: "demo-pack".into(),
                name: Some("Demo Pack".into()),
                version: Some("0.1.0".into()),
                category: Some("engineering".into()),
                tags: None,
                description: Some("Test pack".into()),
                main_skills: Some(vec![]),
                fork_skills: Some(vec!["demo-skill".into()]),
                required_tools: Some(vec!["bash".into()]),
                prompt_md: Some("# Demo".into()),
                quality_bar_md: None,
            },
            true,
        )
        .unwrap();

        write_skill(
            &registry,
            WriteSkillRequest {
                pack_id: Some("demo-pack".into()),
                skill_id: "demo-skill".into(),
                name: Some("Demo Skill".into()),
                description: "Demo skill".into(),
                tools: vec!["bash".into()],
                body: "## Steps\nRun helper.py".into(),
                slot: Some(SkillSlot::Fork),
            },
        )
        .unwrap();

        let script_path = write_script(
            &registry,
            WriteScriptRequest {
                pack_id: Some("demo-pack".into()),
                skill_id: None,
                filename: "helper.py".into(),
                content: "def add(a: int, b: int) -> int:\n    return a + b\n".into(),
            },
        )
        .unwrap();

        let report = verify_pack(&registry, "demo-pack", None, None, None, None)
            .await
            .unwrap();
        assert!(report.passed, "expected pass, issues: {:?}", report.issues);
        assert_eq!(report.script_checks.len(), 1);
        assert!(report.script_checks[0].ok);
        assert!(
            !script_path.parent().unwrap().join("__pycache__").exists(),
            "verify_pack must not emit __pycache__ bytecode"
        );

        // Broken syntax must be caught cleanly, still with zero __pycache__.
        write_script(
            &registry,
            WriteScriptRequest {
                pack_id: Some("demo-pack".into()),
                skill_id: None,
                filename: "broken.py".into(),
                content: "def broken(:\n    pass\n".into(),
            },
        )
        .unwrap();

        let bad_report = verify_pack(&registry, "demo-pack", None, None, None, None)
            .await
            .unwrap();
        assert!(!bad_report.passed);
        assert!(
            !script_path.parent().unwrap().join("__pycache__").exists(),
            "failed python check must not emit __pycache__ bytecode"
        );
    }
}
