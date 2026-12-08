use std::{
    path::{Path, PathBuf},
    str::FromStr,
};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::security::{PermissionMode, SecurityPolicy};

pub const PROJECT_POLICY_DIR: &str = ".astmora";
pub const PROJECT_POLICY_CANDIDATES: &[&str] = &["policy.yaml", "policy.yml", "policy.json"];

/// Lifecycle trigger points supported by declarative `.astmora/policy.yaml` hooks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    TurnComplete,
}

impl std::fmt::Display for HookEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PreToolUse => f.write_str("pre_tool_use"),
            Self::PostToolUse => f.write_str("post_tool_use"),
            Self::TurnComplete => f.write_str("turn_complete"),
        }
    }
}

/// A deterministic shell hook rule declared in `.astmora/policy.yaml`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookRule {
    pub id: String,
    pub event: HookEvent,
    /// Tool names to match (`write`, `edit`, `apply_patch`, `bash`, `*`, or empty = all tools).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// Optional glob filters against the tool's target path (`*.rs`, `src/**/*.ts`, `Cargo.toml`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path_globs: Vec<String>,
    /// Shell command executed in `workspace_root` with JSON hook payload on stdin.
    pub command: String,
    /// Bounded execution timeout in seconds (clamped 1..=60, default 10).
    #[serde(default = "default_hook_timeout_secs")]
    pub timeout_secs: u64,
    /// When `true`, any non-zero exit code (not just exit code `2`) blocks `PreToolUse`
    /// or marks `PostToolUse` as failed.
    #[serde(default)]
    pub blocking: bool,
    /// For `PostToolUse`: only trigger when the tool succeeded (defaults to `true`).
    #[serde(default = "default_true")]
    pub only_on_ok: bool,
    /// Optional human-readable description shown in `/policy` and Web Settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

fn default_hook_timeout_secs() -> u64 {
    10
}

fn default_true() -> bool {
    true
}

/// On-disk schema for `~/.astmora/policy.yaml` and `<workspace>/.astmora/policy.yaml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyFileConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<PermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protect_runtime_data: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protect_sensitive_paths: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_os_sandbox: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_interactive_approvals: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_writable_roots: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_approval_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny_rules: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<HookRule>,
}

/// Resolved security policy, merged hook rules, and source metadata for a workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadedProjectPolicy {
    pub policy: SecurityPolicy,
    pub hooks: Vec<HookRule>,
    pub loaded_files: Vec<PathBuf>,
    pub project_policy_path: PathBuf,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Find an existing policy file inside `root/.astmora/`, or return the canonical default path.
pub fn resolve_policy_file_path(root: &Path) -> PathBuf {
    let dir = root.join(PROJECT_POLICY_DIR);
    for name in PROJECT_POLICY_CANDIDATES {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return candidate;
        }
    }
    dir.join(PROJECT_POLICY_CANDIDATES[0])
}

/// Return the global user policy file path (`~/.astmora/policy.yaml`), if `$HOME` is set.
pub fn global_policy_file_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)?;
    let dir = home.join(PROJECT_POLICY_DIR);
    for name in PROJECT_POLICY_CANDIDATES {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Parse a YAML or JSON `PolicyFileConfig` from disk.
pub fn read_policy_file(path: &Path) -> Result<PolicyFileConfig, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read policy file `{}`: {e}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok(PolicyFileConfig::default());
    }
    // YAML 1.2 is a superset of JSON, so serde_yaml_ng cleanly parses `.yaml`, `.yml`, and `.json`.
    serde_yaml_ng::from_str::<PolicyFileConfig>(&raw)
        .map_err(|e| format!("failed to parse policy file `{}`: {e}", path.display()))
}

/// Load layered security policy + hooks:
/// `defaults` -> optional `~/.astmora/policy.yaml` -> `<workspace>/.astmora/policy.yaml` -> optional env overrides.
pub fn load_layered_project_policy(
    workspace_root: &Path,
    include_global: bool,
    apply_env_overrides: bool,
) -> LoadedProjectPolicy {
    let mut policy = SecurityPolicy::workspace_write();
    let mut hooks: Vec<HookRule> = Vec::new();
    let mut loaded_files = Vec::new();
    let mut warnings = Vec::new();
    let project_policy_path = resolve_policy_file_path(workspace_root);

    if include_global {
        if let Some(global_path) = global_policy_file_path() {
            if global_path != project_policy_path {
                match read_policy_file(&global_path) {
                    Ok(cfg) => {
                        let base_dir = global_path
                            .parent()
                            .and_then(Path::parent)
                            .unwrap_or(workspace_root);
                        merge_policy_file(&mut policy, &mut hooks, cfg, base_dir);
                        loaded_files.push(global_path);
                    }
                    Err(err) => warnings.push(err),
                }
            }
        }
    }

    if project_policy_path.is_file() {
        match read_policy_file(&project_policy_path) {
            Ok(cfg) => {
                merge_policy_file(&mut policy, &mut hooks, cfg, workspace_root);
                loaded_files.push(project_policy_path.clone());
            }
            Err(err) => warnings.push(err),
        }
    }

    if apply_env_overrides {
        apply_env_policy_overrides(&mut policy);
    }

    LoadedProjectPolicy {
        policy,
        hooks,
        loaded_files,
        project_policy_path,
        warnings,
    }
}

fn merge_policy_file(
    policy: &mut SecurityPolicy,
    hooks: &mut Vec<HookRule>,
    cfg: PolicyFileConfig,
    relative_base: &Path,
) {
    if let Some(mode) = cfg.mode {
        if mode == PermissionMode::DangerFullAccess {
            let keep_interactive = policy.allow_interactive_approvals;
            let keep_timeout = policy.approval_timeout_secs;
            let keep_roots = policy.extra_writable_roots.clone();
            let keep_allows = policy.allow_approval_keys.clone();
            let keep_denies = policy.deny_rules.clone();
            *policy = SecurityPolicy::danger_full_access();
            policy.allow_interactive_approvals = keep_interactive;
            policy.approval_timeout_secs = keep_timeout;
            policy.extra_writable_roots = keep_roots;
            policy.allow_approval_keys = keep_allows;
            policy.deny_rules = keep_denies;
        } else {
            policy.mode = mode;
        }
    }
    if let Some(v) = cfg.protect_runtime_data {
        policy.protect_runtime_data = v;
    }
    if let Some(v) = cfg.protect_sensitive_paths {
        policy.protect_sensitive_paths = v;
    }
    if let Some(v) = cfg.enable_os_sandbox {
        policy.enable_os_sandbox = v;
    }
    if let Some(v) = cfg.allow_interactive_approvals {
        policy.allow_interactive_approvals = v;
    }
    if let Some(secs) = cfg.approval_timeout_secs {
        policy.approval_timeout_secs = secs.clamp(5, 3600);
    }

    for root in cfg.extra_writable_roots {
        if root.as_os_str().is_empty() {
            continue;
        }
        let resolved = if root.is_absolute() {
            root
        } else {
            relative_base.join(root)
        };
        if !policy.extra_writable_roots.iter().any(|p| p == &resolved) {
            policy.extra_writable_roots.push(resolved);
        }
    }

    for key in cfg.allow_approval_keys {
        let trimmed = key.trim();
        if !trimmed.is_empty() && !policy.allow_approval_keys.iter().any(|k| k == trimmed) {
            policy.allow_approval_keys.push(trimmed.to_owned());
        }
    }

    for rule in cfg.deny_rules {
        let trimmed = rule.trim();
        if !trimmed.is_empty() && !policy.deny_rules.iter().any(|r| r == trimmed) {
            policy.deny_rules.push(trimmed.to_owned());
        }
    }

    for mut hook in cfg.hooks {
        hook.id = hook.id.trim().to_owned();
        hook.command = hook.command.trim().to_owned();
        if hook.id.is_empty() || hook.command.is_empty() {
            continue;
        }
        hook.timeout_secs = hook.timeout_secs.clamp(1, 60);
        if let Some(existing) = hooks.iter_mut().find(|h| h.id == hook.id) {
            *existing = hook;
        } else {
            hooks.push(hook);
        }
    }
}

fn apply_env_policy_overrides(policy: &mut SecurityPolicy) {
    if let Ok(raw) = std::env::var("ASTMORA_PERMISSION_MODE") {
        if let Ok(mode) = PermissionMode::from_str(&raw) {
            policy.mode = mode;
            if mode == PermissionMode::DangerFullAccess {
                policy.protect_runtime_data = false;
                policy.protect_sensitive_paths = false;
                policy.enable_os_sandbox = false;
            }
        }
    }
    if let Ok(raw_dirs) = std::env::var("ASTMORA_EXTRA_WRITABLE_DIRS") {
        for part in std::env::split_paths(&raw_dirs) {
            if !part.as_os_str().is_empty()
                && !policy.extra_writable_roots.iter().any(|p| p == &part)
            {
                policy.extra_writable_roots.push(part);
            }
        }
    }
    if let Ok(raw_sb) = std::env::var("ASTMORA_SANDBOX_ENABLED") {
        let lowered = raw_sb.trim().to_ascii_lowercase();
        if matches!(lowered.as_str(), "0" | "false" | "no" | "off") {
            policy.enable_os_sandbox = false;
        } else if matches!(lowered.as_str(), "1" | "true" | "yes" | "on") {
            policy.enable_os_sandbox = true;
        }
    }
    if let Ok(raw_to) = std::env::var("ASTMORA_APPROVAL_TIMEOUT_SECS") {
        if let Ok(secs) = raw_to.trim().parse::<u64>() {
            policy.approval_timeout_secs = secs.clamp(5, 3600);
        }
    }
}

/// Atomically add an approved `approval_key` into `<workspace>/.astmora/policy.yaml`
/// so future sessions automatically remember the user's project-level grant.
pub fn persist_project_approval_key(
    workspace_root: &Path,
    approval_key: &str,
) -> Result<PathBuf, String> {
    let key = approval_key.trim();
    if key.is_empty() {
        return Err("approval key cannot be empty".to_owned());
    }
    let path = resolve_policy_file_path(workspace_root);
    let mut cfg = if path.is_file() {
        read_policy_file(&path)?
    } else {
        PolicyFileConfig::default()
    };
    if !cfg.allow_approval_keys.iter().any(|k| k == key) {
        cfg.allow_approval_keys.push(key.to_owned());
    }
    write_policy_file_atomic(&path, &cfg)?;
    Ok(path)
}

/// Atomically persist explicit security policy fields into `<workspace>/.astmora/policy.yaml`
/// while preserving any existing `hooks` declared in the file.
pub fn persist_project_policy_snapshot(
    workspace_root: &Path,
    policy: &SecurityPolicy,
) -> Result<PathBuf, String> {
    let path = resolve_policy_file_path(workspace_root);
    let mut cfg = if path.is_file() {
        read_policy_file(&path)?
    } else {
        PolicyFileConfig::default()
    };
    cfg.mode = Some(policy.mode);
    cfg.protect_runtime_data = Some(policy.protect_runtime_data);
    cfg.protect_sensitive_paths = Some(policy.protect_sensitive_paths);
    cfg.enable_os_sandbox = Some(policy.enable_os_sandbox);
    cfg.allow_interactive_approvals = Some(policy.allow_interactive_approvals);
    cfg.approval_timeout_secs = Some(policy.approval_timeout_secs);
    cfg.extra_writable_roots = policy.extra_writable_roots.clone();
    cfg.allow_approval_keys = policy.allow_approval_keys.clone();
    cfg.deny_rules = policy.deny_rules.clone();
    write_policy_file_atomic(&path, &cfg)?;
    Ok(path)
}

fn write_policy_file_atomic(path: &Path, cfg: &PolicyFileConfig) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("policy path `{}` has no parent directory", path.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;

    let body = if path.extension().and_then(|e| e.to_str()) == Some("json") {
        serde_json::to_string_pretty(cfg)
            .map_err(|e| format!("failed to serialize policy json: {e}"))?
    } else {
        let yaml = serde_yaml_ng::to_string(cfg)
            .map_err(|e| format!("failed to serialize policy yaml: {e}"))?;
        format!(
            "# Astmora project security policy & deterministic tool hooks\n# Docs: /policy init | /policy reload | /mode\n{yaml}"
        )
    };

    let tmp_name = format!(".policy-{}.tmp", &Uuid::new_v4().simple().to_string()[..8]);
    let tmp_path = parent.join(tmp_name);
    std::fs::write(&tmp_path, body).map_err(|e| {
        format!(
            "failed to write temp policy file `{}`: {e}",
            tmp_path.display()
        )
    })?;
    std::fs::rename(&tmp_path, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        format!("failed to replace policy file `{}`: {e}", path.display())
    })?;
    Ok(())
}

/// Create a starter commented `.astmora/policy.yaml` if one does not already exist.
/// Returns `Ok((path, created))` where `created == false` if a policy file already existed.
pub fn scaffold_project_policy_template(workspace_root: &Path) -> Result<(PathBuf, bool), String> {
    let path = resolve_policy_file_path(workspace_root);
    if path.is_file() {
        return Ok((path, false));
    }
    let parent = path
        .parent()
        .ok_or_else(|| format!("policy path `{}` has no parent directory", path.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;

    const TEMPLATE: &str = r#"# Astmora project security policy & deterministic tool hooks
# Automatically loaded at startup; reload anytime with `/policy reload`.
# Note: `.astmora/policy.*` is protected against direct LLM writes to prevent self-escalation.

mode: workspace_write          # read_only | workspace_write | danger_full_access
enable_os_sandbox: true        # Linux Landlock / macOS Seatbelt / Windows Job Object
protect_runtime_data: true
protect_sensitive_paths: true
approval_timeout_secs: 300

# Additional writable roots beyond this workspace:
# extra_writable_roots:
#   - /tmp/shared-build-cache

# Persistent project-level approval keys (populated automatically when choosing "Always Allow (Project)"):
allow_approval_keys: []

# Explicit deterministic deny rules (checked before tool execution):
# Supported forms:
#   - "tool:pty"               # disable a tool completely
#   - "bash:npm publish"       # block matching shell command pattern (* wildcards supported)
#   - "path:.env*"             # block write/edit/patch/read on matching paths
#   - "key:bash_cmd:git:push"  # hard-deny a specific approval key
deny_rules: []

# Deterministic lifecycle hooks (stdin receives JSON payload; exit code 2 = hard block):
# hooks:
#   - id: protect-lockfile
#     event: pre_tool_use      # pre_tool_use | post_tool_use | turn_complete
#     tools: [write, edit, apply_patch]
#     path_globs: ["Cargo.lock", "package-lock.json"]
#     command: "echo 'Do not hand-edit lockfiles; use cargo/npm instead' >&2; exit 2"
#     timeout_secs: 5
#     blocking: true
#
#   - id: rustfmt-check
#     event: post_tool_use
#     tools: [write, edit, apply_patch]
#     path_globs: ["*.rs"]
#     command: "rustfmt --check \"$ASTMORA_TOOL_PATH\" 2>&1 || true"
#     timeout_secs: 10
#     blocking: false
hooks: []
"#;
    std::fs::write(&path, TEMPLATE)
        .map_err(|e| format!("failed to write template `{}`: {e}", path.display()))?;
    Ok((path, true))
}

/// Pure-Rust glob matcher supporting `*`, `**`, and `?` (case-sensitive on Unix, path-normalized).
/// If `pattern` contains no `/`, matches against BOTH the full relative path AND its file name
/// (so `"*.rs"` matches `"src/runtime/hooks.rs"` as well as `"main.rs"`).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let pat = pattern.trim().replace('\\', "/");
    if pat.is_empty() || pat == "*" || pat == "**" {
        return true;
    }
    let norm = text.trim().replace('\\', "/");
    let norm = norm.strip_prefix("./").unwrap_or(&norm);
    if !pat.contains('/') {
        if wildcard_match(&pat, norm) {
            return true;
        }
        if let Some(base) = Path::new(norm).file_name().and_then(|s| s.to_str()) {
            return wildcard_match(&pat, base);
        }
        return false;
    }
    let pat_clean = pat.strip_prefix("./").unwrap_or(&pat);
    glob_path_match(pat_clean, norm)
}

fn glob_path_match(pattern: &str, path: &str) -> bool {
    let p_segs: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let t_segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    glob_segs_match(&p_segs, &t_segs)
}

fn glob_segs_match(p: &[&str], t: &[&str]) -> bool {
    if p.is_empty() {
        return t.is_empty();
    }
    if p[0] == "**" {
        if glob_segs_match(&p[1..], t) {
            return true;
        }
        if !t.is_empty() {
            return glob_segs_match(p, &t[1..]);
        }
        return false;
    }
    if t.is_empty() {
        return false;
    }
    wildcard_match(p[0], t[0]) && glob_segs_match(&p[1..], &t[1..])
}

/// Match simple `*` and `?` wildcards against a single string.
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn glob_match_handles_basenames_double_star_and_wildcards() {
        assert!(glob_match("*.rs", "src/runtime/hooks.rs"));
        assert!(glob_match("*.rs", "main.rs"));
        assert!(!glob_match("*.rs", "src/runtime/hooks.ts"));
        assert!(glob_match("src/**/*.rs", "src/runtime/hooks.rs"));
        assert!(glob_match("src/**/*.rs", "src/lib.rs"));
        assert!(!glob_match("src/**/*.rs", "tests/lib.rs"));
        assert!(glob_match(".env*", ".env.local"));
        assert!(glob_match(".env*", "config/.env.production"));
        assert!(wildcard_match(
            "npm publish*",
            "npm publish --access public"
        ));
        assert!(!wildcard_match("npm publish*", "npm test"));
    }

    #[test]
    fn layered_policy_loads_merges_and_persists_project_approvals_atomically() {
        let tmp = tempdir().unwrap();
        let ws = tmp.path();
        let (path, created) = scaffold_project_policy_template(ws).unwrap();
        assert!(created);
        assert!(path.is_file());
        // Second scaffold does not clobber existing file.
        let (_, created_again) = scaffold_project_policy_template(ws).unwrap();
        assert!(!created_again);

        persist_project_approval_key(ws, "bash_cmd:git:push").unwrap();
        persist_project_approval_key(ws, "bash_cmd:git:push").unwrap(); // dedup
        persist_project_approval_key(ws, "write_outside:/tmp/build").unwrap();

        let loaded = load_layered_project_policy(ws, false, false);
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        assert_eq!(loaded.policy.mode, PermissionMode::WorkspaceWrite);
        assert_eq!(
            loaded.policy.allow_approval_keys,
            vec![
                "bash_cmd:git:push".to_owned(),
                "write_outside:/tmp/build".to_owned()
            ]
        );
    }

    #[test]
    fn policy_yaml_parses_hooks_deny_rules_and_relative_writable_roots() {
        let tmp = tempdir().unwrap();
        let ws = tmp.path();
        let dir = ws.join(".astmora");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("policy.yaml"),
            r#"
mode: workspace_write
extra_writable_roots:
  - ../shared-cache
deny_rules:
  - "bash:npm publish*"
  - "path:.env*"
hooks:
  - id: check-rs
    event: post_tool_use
    tools: [write, edit]
    path_globs: ["*.rs"]
    command: "echo formatted"
    timeout_secs: 15
    blocking: true
"#,
        )
        .unwrap();

        let loaded = load_layered_project_policy(ws, false, false);
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        assert_eq!(loaded.policy.deny_rules.len(), 2);
        assert_eq!(
            loaded.policy.extra_writable_roots,
            vec![ws.join("../shared-cache")]
        );
        assert_eq!(loaded.hooks.len(), 1);
        assert_eq!(loaded.hooks[0].id, "check-rs");
        assert_eq!(loaded.hooks[0].event, HookEvent::PostToolUse);
        assert!(loaded.hooks[0].blocking);
        assert!(loaded.hooks[0].only_on_ok);
    }
}
