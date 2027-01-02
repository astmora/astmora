use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{OnceLock, RwLock},
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::error::DomainError;

/// Subdirectory inside the unified Workspace / Vault root that holds AI-managed Markdown assets
/// (`_ai/memory/` and `_ai/sessions/`), keeping the top-level workspace uncluttered for humans.
pub const AI_VAULT_SUBDIR: &str = "_ai";

fn workspace_vault_registry() -> &'static RwLock<HashMap<PathBuf, PathBuf>> {
    static REGISTRY: OnceLock<RwLock<HashMap<PathBuf, PathBuf>>> = OnceLock::new();
    REGISTRY.get_or_init(|| RwLock::new(HashMap::new()))
}

fn normalize_registry_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Bind a local `data_dir` to its unified `workspace_root` so all Vault & Library helpers
/// resolve the same root directory by default (unless explicitly overridden by `ASTMORA_VAULT_DIR`
/// or `<data_dir>/vault-config.json`).
pub fn register_workspace_vault_root(data_dir: &Path, workspace_root: &Path) {
    let key = normalize_registry_key(data_dir);
    let raw_key = data_dir.to_path_buf();
    let val = workspace_root.to_path_buf();
    if let Ok(mut guard) = workspace_vault_registry().write() {
        guard.insert(raw_key, val.clone());
        guard.insert(key, val);
    }
}

pub fn registered_workspace_vault_root(data_dir: &Path) -> Option<PathBuf> {
    let guard = workspace_vault_registry().read().ok()?;
    if let Some(found) = guard.get(data_dir) {
        return Some(found.clone());
    }
    let canon = normalize_registry_key(data_dir);
    guard.get(&canon).cloned()
}

/// Persistent Vault directory & FUSE/network-drive polling settings stored at
/// `<data_dir>/vault-config.json` (kept strictly on local SSD alongside SQLite).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct VaultPathConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_dir: Option<String>,
    /// `None` = auto (60s when FUSE/NFS/SMB detected, off on local SSD);
    /// `Some(0)` = disabled; `Some(n)` = lightweight mtime poll every `n` seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll_interval_secs: Option<u64>,
}

pub fn vault_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("vault-config.json")
}

pub fn read_vault_path_config(data_dir: &Path) -> VaultPathConfig {
    let path = vault_config_path(data_dir);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return VaultPathConfig::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn write_vault_path_config(data_dir: &Path, cfg: &VaultPathConfig) -> Result<(), DomainError> {
    let path = vault_config_path(data_dir);
    atomic_write_json(&path, cfg)
}

pub fn default_vault_dir(data_dir: &Path) -> PathBuf {
    if let Some(ws) = registered_workspace_vault_root(data_dir) {
        return ws;
    }
    if data_dir.file_name().and_then(|n| n.to_str()) == Some(".data") {
        if let Some(parent) = data_dir.parent() {
            if !parent.as_os_str().is_empty() {
                return parent.join("vault");
            }
        }
    }
    data_dir.join("vault")
}

/// Resolve the unified human-owned Workspace & Vault root directory:
/// 1. `ASTMORA_VAULT_DIR` env override (if set & non-empty)
/// 2. `<data_dir>/vault-config.json` `vault_dir` (if configured in Settings)
/// 3. Explicit `workspace_root` (when provided or registered for `data_dir`)
/// 4. Fallback `default_vault_dir(data_dir)` (keeps isolated unit test tempdirs self-contained).
pub fn resolve_vault_dir_with_workspace(data_dir: &Path, workspace_root: Option<&Path>) -> PathBuf {
    if let Ok(raw) = std::env::var("ASTMORA_VAULT_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let cfg = read_vault_path_config(data_dir);
    if let Some(raw) = cfg.vault_dir {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(ws) = workspace_root {
        if !ws.as_os_str().is_empty() {
            return ws.to_path_buf();
        }
    }
    default_vault_dir(data_dir)
}

/// Canonical filesystem layout for hot runtime data and cold SQLite archive.
///
/// ```text
/// <data_dir>/
/// ├── astmora.db                   # Unified SQLite DB (history, issues, projects, traces, triad, LLM logs)
/// ├── domains/
/// │   └── <slug>/
/// │       ├── memory.md            # Domain hot memory
/// │       └── skills/              # Domain skills
/// └── agents/
///     └── <agent_id>/
///         ├── agent.json           # Declarative 4-axis agent config
///         ├── memory.md            # Agent hot memory
///         ├── skills/              # Agent private skills
///         └── sessions/
///             ├── main.json        # Main session hot working set
///             └── <sid>.json       # Active forked sub-session working set
/// ```
#[derive(Clone, Debug)]
pub struct DataPaths {
    data_dir: PathBuf,
    db_path: PathBuf,
    workspace_root: Option<PathBuf>,
    /// Explicit Vault root pin (used by hermetic benchmarks/tests). When set, `vault_dir()`
    /// returns it verbatim and completely bypasses env `ASTMORA_VAULT_DIR`, the per-data-dir
    /// `vault-config.json` override and the workspace registry lookup.
    vault_dir_pin: Option<PathBuf>,
}

impl DataPaths {
    pub fn new(data_dir: impl Into<PathBuf>, db_path: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            db_path: db_path.into(),
            workspace_root: None,
            vault_dir_pin: None,
        }
    }

    pub fn with_workspace(
        data_dir: impl Into<PathBuf>,
        db_path: impl Into<PathBuf>,
        workspace_root: impl Into<PathBuf>,
    ) -> Self {
        let data_dir = data_dir.into();
        let workspace_root = workspace_root.into();
        register_workspace_vault_root(&data_dir, &workspace_root);
        Self {
            data_dir,
            db_path: db_path.into(),
            workspace_root: Some(workspace_root),
            vault_dir_pin: None,
        }
    }

    pub fn from_data_dir(data_dir: impl Into<PathBuf>) -> Self {
        let dir = data_dir.into();
        let db_path = dir.join("astmora.db");
        Self {
            data_dir: dir,
            db_path,
            workspace_root: None,
            vault_dir_pin: None,
        }
    }

    /// Like [`Self::from_data_dir`] but pins the Vault root to `vault_dir` so every Vault/Markdown
    /// resolution stays inside the caller-provided directory regardless of process env
    /// (`ASTMORA_VAULT_DIR`), `<data_dir>/vault-config.json` or any registered global workspace.
    /// Does NOT register any global mapping.
    pub fn with_pinned_vault(
        data_dir: impl AsRef<Path>,
        vault_dir: impl AsRef<Path>,
    ) -> Self {
        let mut paths = Self::from_data_dir(data_dir.as_ref().to_path_buf());
        paths.vault_dir_pin = Some(vault_dir.as_ref().to_path_buf());
        paths
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn workspace_root(&self) -> Option<&Path> {
        self.workspace_root.as_deref()
    }

    /// Unified human-owned Workspace & Vault root:
    /// 1. `ASTMORA_VAULT_DIR` env override (if set & non-empty)
    /// 2. `<data_dir>/vault-config.json` `vault_dir` (if configured)
    /// 3. Unified `workspace_root` (when attached or registered for `data_dir`)
    /// 4. `<workspace>/vault` or `<data_dir>/vault` fallback for isolated tests.
    pub fn vault_dir(&self) -> PathBuf {
        if let Some(pinned) = self.vault_dir_pin.as_ref() {
            return pinned.clone();
        }
        resolve_vault_dir_with_workspace(&self.data_dir, self.workspace_root.as_deref())
    }

    pub fn ai_dir(&self) -> PathBuf {
        self.vault_dir().join(AI_VAULT_SUBDIR)
    }

    pub fn memory_dir(&self) -> PathBuf {
        self.ai_dir().join("memory")
    }

    pub fn experiences_dir(&self) -> PathBuf {
        self.ai_dir().join("experiences")
    }

    pub fn sessions_dir(&self) -> PathBuf {
        self.ai_dir().join("sessions")
    }

    pub fn agents_dir(&self) -> PathBuf {
        self.data_dir.join("agents")
    }

    pub fn agent_dir(&self, agent_id: &str) -> PathBuf {
        self.agents_dir().join(agent_id)
    }

    pub fn agent_json_path(&self, agent_id: &str) -> PathBuf {
        self.agent_dir(agent_id).join("agent.json")
    }

    pub fn agent_memory_path(&self, agent_id: &str) -> PathBuf {
        self.memory_dir()
            .join("agents")
            .join(format!("{agent_id}.md"))
    }

    pub fn agent_skills_dir(&self, agent_id: &str) -> PathBuf {
        self.agent_dir(agent_id).join("skills")
    }

    pub fn agent_sessions_dir(&self, agent_id: &str) -> PathBuf {
        self.agent_dir(agent_id).join("sessions")
    }

    pub fn session_json_path(&self, agent_id: &str, session_id: &str) -> PathBuf {
        self.agent_sessions_dir(agent_id)
            .join(format!("{session_id}.json"))
    }

    pub fn user_memory_path(&self) -> PathBuf {
        self.memory_dir().join("user.md")
    }

    pub fn domains_dir(&self) -> PathBuf {
        self.data_dir.join("domains")
    }

    pub fn domain_dir(&self, domain_key: &str) -> Result<PathBuf, DomainError> {
        let slug = normalize_domain_slug(domain_key)?;
        Ok(self.domains_dir().join(slug))
    }

    pub fn domain_memory_path(&self, domain_key: &str) -> Result<PathBuf, DomainError> {
        let slug = normalize_domain_slug(domain_key)?;
        let project_dir = self.vault_dir().join("projects").join(&slug);
        if !slug.is_empty()
            && !slug.starts_with('.')
            && !slug.starts_with('_')
            && project_dir.is_dir()
        {
            return Ok(project_dir.join(".astmora").join("memory.md"));
        }
        Ok(self
            .memory_dir()
            .join("projects")
            .join(format!("{slug}.md")))
    }

    pub fn domain_skills_dir(&self, domain_key: &str) -> Result<PathBuf, DomainError> {
        Ok(self.domain_dir(domain_key)?.join("skills"))
    }

    pub fn hub_tasks_dir(&self) -> PathBuf {
        self.data_dir.join("hub").join("tasks")
    }

    pub fn hub_task_path(&self, task_id: &str) -> PathBuf {
        self.hub_tasks_dir().join(format!("{task_id}.json"))
    }

    pub fn vault_key_path(&self) -> PathBuf {
        self.data_dir.join(".vault.key")
    }
}

/// Validate a safe ASCII slug for agent or session IDs (`[a-z0-9][a-z0-9_-]{0,63}`).
pub fn validate_id(id: &str) -> Result<(), DomainError> {
    let trimmed = id.trim();
    if trimmed.is_empty() || trimmed.len() > 64 || trimmed != id {
        return Err(DomainError::InvalidId(id.to_owned()));
    }
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return Err(DomainError::InvalidId(id.to_owned()));
    };
    if !first.is_ascii_alphanumeric() {
        return Err(DomainError::InvalidId(id.to_owned()));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(DomainError::InvalidId(id.to_owned()));
    }
    Ok(())
}

/// Normalize a domain key (e.g. `projects/mijia-hub` -> `projects__mijia-hub`) into a safe directory name.
pub fn normalize_domain_slug(raw: &str) -> Result<String, DomainError> {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() || trimmed.contains("..") || trimmed.contains('\\') {
        return Err(DomainError::InvalidId(raw.to_owned()));
    }
    let mut slug = String::with_capacity(trimmed.len());
    for part in trimmed.split('/').filter(|p| !p.is_empty()) {
        if !slug.is_empty() {
            slug.push_str("__");
        }
        for ch in part.chars() {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
                slug.push(ch);
            } else {
                return Err(DomainError::InvalidId(raw.to_owned()));
            }
        }
    }
    if slug.is_empty() || slug.len() > 128 {
        return Err(DomainError::InvalidId(raw.to_owned()));
    }
    Ok(slug)
}

/// Atomically write bytes to `path` via a sibling temporary file + rename,
/// preserving existing file permissions (e.g. executable `+x` mode bits on scripts).
pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<(), DomainError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let existing_perms = std::fs::metadata(path).ok().map(|m| m.permissions());
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp_path = path.with_file_name(format!(".{file_name}.tmp.{}", Uuid::new_v4().simple()));
    std::fs::write(&tmp_path, bytes)?;
    if let Some(perms) = existing_perms {
        if let Err(err) = std::fs::set_permissions(&tmp_path, perms) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(DomainError::Io(err));
        }
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(DomainError::Io(err));
    }
    Ok(())
}

pub fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), DomainError> {
    let bytes = serde_json::to_vec_pretty(value)?;
    atomic_write_bytes(path, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_ids_and_normalizes_domain_slugs() {
        assert!(validate_id("intelligence-hub").is_ok());
        assert!(validate_id("main").is_ok());
        assert!(validate_id("fork_123").is_ok());
        assert!(validate_id("../escape").is_err());
        assert!(validate_id("").is_err());

        assert_eq!(
            normalize_domain_slug("projects/mijia-hub").unwrap(),
            "projects__mijia-hub"
        );
        assert!(normalize_domain_slug("../secret").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_bytes_preserves_executable_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("init-nginx.sh");
        std::fs::write(&script, "#!/bin/sh\necho v1\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        atomic_write_bytes(&script, b"#!/bin/sh\necho v2\n").unwrap();

        let mode = std::fs::metadata(&script).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755, "atomic_write_bytes must preserve +x mode bits");
        assert_eq!(
            std::fs::read_to_string(&script).unwrap(),
            "#!/bin/sh\necho v2\n"
        );
    }
}
