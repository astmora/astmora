use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Deserialize;

use super::types::{AcpAgentInfo, AcpAgentSpec, AcpOptionItem, AcpTransport};

pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Deserialize)]
struct CustomAcpConfigFile {
    #[serde(default)]
    agents: Vec<CustomAcpEntry>,
}

#[derive(Debug, Deserialize)]
struct CustomAcpEntry {
    id: String,
    #[serde(default)]
    name: Option<String>,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: HashMap<String, String>,
    #[serde(default)]
    modes: Vec<AcpOptionItem>,
    #[serde(default)]
    handshake_timeout_secs: Option<u64>,
    #[serde(default)]
    transport: AcpTransport,
}

#[derive(Clone, Debug)]
pub struct AcpCatalog {
    specs: Vec<AcpAgentSpec>,
}

impl Default for AcpCatalog {
    fn default() -> Self {
        Self::from_env()
    }
}

impl AcpCatalog {
    pub fn new(specs: Vec<AcpAgentSpec>) -> Self {
        Self { specs }
    }

    pub fn from_env() -> Self {
        let mut codex_args = env_args("ASTMORA_ACP_CODEX_ARGS");
        if !codex_args_sets(&codex_args, "model_auto_compact_token_limit")
            && !codex_config_sets("model_auto_compact_token_limit")
        {
            codex_args.push("-c".to_owned());
            codex_args.push("model_auto_compact_token_limit=160000".to_owned());
        }

        let codex_modes = vec![
            opt("read-only", "只读"),
            opt("auto", "默认"),
            opt("full-access", "完全访问"),
        ];
        let claude_modes = vec![
            opt("plan", "规划(只读)"),
            opt("default", "默认"),
            opt("acceptEdits", "自动接受编辑"),
            opt("bypassPermissions", "完全访问"),
        ];
        let antigravity_modes = vec![
            opt("plan", "规划模式(只读)"),
            opt("default", "默认"),
            opt("accept-edits", "自动接受编辑"),
            opt("auto", "自动执行"),
        ];
        let mcode_modes = vec![
            opt("plan", "规划(只读)"),
            opt("default", "默认"),
            opt("auto", "自动执行"),
            opt("bypassPermissions", "完全访问"),
        ];
        let grok_modes = vec![
            opt("plan", "规划(只读)"),
            opt("ask", "问答"),
            opt("default", "默认"),
            opt("agent", "自动执行"),
            opt("code", "代码"),
        ];

        let (claude_program, claude_transport) = match resolve_env_or_path(
            "ASTMORA_ACP_CLAUDE_BIN",
            &["claude-code-acp", "claude-agent-acp"],
        ) {
            Some(acp_bin) => (Some(acp_bin), AcpTransport::AcpStdio),
            None => (
                resolve_env_or_path("ASTMORA_CLAUDE_BIN", &["claude"]),
                AcpTransport::ClaudeStreamJson,
            ),
        };

        let (codex_program, codex_transport, codex_effective_args) = match resolve_codex_acp_bin() {
            Some(acp_bin) => (Some(acp_bin), AcpTransport::AcpStdio, codex_args),
            None => (
                resolve_codex_cli_bin(),
                AcpTransport::CodexExecJson,
                env_args("ASTMORA_ACP_CODEX_ARGS"),
            ),
        };

        let mut specs = vec![
            AcpAgentSpec {
                id: "codex".into(),
                name: "Codex".into(),
                program: codex_program,
                args: codex_effective_args,
                env: HashMap::new(),
                handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
                default_modes: codex_modes,
                transport: codex_transport,
            },
            AcpAgentSpec {
                id: "claude".into(),
                name: "Claude".into(),
                program: claude_program,
                args: env_args("ASTMORA_ACP_CLAUDE_ARGS"),
                env: HashMap::new(),
                handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
                default_modes: claude_modes,
                transport: claude_transport,
            },
            AcpAgentSpec {
                id: "antigravity".into(),
                name: "Antigravity".into(),
                program: resolve_env_or_path("ASTMORA_ACP_ANTIGRAVITY_BIN", &["agy"]),
                args: with_prefix(&["acp"], env_args("ASTMORA_ACP_ANTIGRAVITY_ARGS")),
                env: HashMap::new(),
                handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
                default_modes: antigravity_modes,
                transport: AcpTransport::AcpStdio,
            },
            AcpAgentSpec {
                id: "gemini".into(),
                name: "Gemini".into(),
                program: resolve_env_or_path("ASTMORA_ACP_GEMINI_BIN", &["gemini"]),
                args: with_prefix(&["--acp"], env_args("ASTMORA_ACP_GEMINI_ARGS")),
                env: HashMap::new(),
                handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
                default_modes: Vec::new(),
                transport: AcpTransport::AcpStdio,
            },
            AcpAgentSpec {
                id: "mcode".into(),
                name: "MiniMax Code".into(),
                program: resolve_env_or_path("ASTMORA_ACP_MCODE_BIN", &["mcode"]),
                args: with_prefix(&["acp"], env_args("ASTMORA_ACP_MCODE_ARGS")),
                env: HashMap::new(),
                handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
                default_modes: mcode_modes,
                transport: AcpTransport::AcpStdio,
            },
            AcpAgentSpec {
                id: "grok".into(),
                name: "Grok Build".into(),
                program: resolve_env_or_path("ASTMORA_ACP_GROK_BIN", &["grok"]),
                args: with_prefix_and_suffix(
                    &["agent", "--no-leader"],
                    env_args("ASTMORA_ACP_GROK_ARGS"),
                    &["stdio"],
                ),
                env: HashMap::new(),
                handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
                default_modes: grok_modes,
                transport: AcpTransport::AcpStdio,
            },
        ];

        if let Some(config_path) = resolve_custom_acp_config_path() {
            merge_custom_config(&mut specs, &config_path);
        }

        Self { specs }
    }

    pub fn list(&self) -> Vec<AcpAgentInfo> {
        self.specs.iter().map(AcpAgentSpec::info).collect()
    }

    pub fn signature(&self) -> Vec<(String, bool)> {
        self.specs
            .iter()
            .map(|spec| {
                (
                    spec.id.clone(),
                    spec.program.as_ref().is_some_and(|path| path.is_file()),
                )
            })
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<&AcpAgentSpec> {
        let lowered = id.trim().to_ascii_lowercase();
        let needle = match lowered.as_str() {
            "agy" => "antigravity",
            "claude-code" | "claude_code" | "claudecode" => "claude",
            "codex-acp" | "codex_acp" => "codex",
            "minimax-code" | "minimax_code" | "minimaxcode" => "mcode",
            "grok-build" | "grok_build" | "grokbuild" | "grok-cli" | "grok_cli" => "grok",
            other => other,
        };
        self.specs
            .iter()
            .find(|spec| spec.id.eq_ignore_ascii_case(needle))
    }

    pub fn upsert(&mut self, spec: AcpAgentSpec) {
        if let Some(existing) = self.specs.iter_mut().find(|s| s.id == spec.id) {
            *existing = spec;
        } else {
            self.specs.push(spec);
        }
    }
}

fn opt(id: &str, name: &str) -> AcpOptionItem {
    AcpOptionItem {
        id: id.to_owned(),
        name: name.to_owned(),
    }
}

fn with_prefix(prefix: &[&str], extra: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = prefix.iter().map(|s| (*s).to_owned()).collect();
    out.extend(extra);
    out
}

fn with_prefix_and_suffix(prefix: &[&str], extra: Vec<String>, suffix: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = prefix.iter().map(|s| (*s).to_owned()).collect();
    out.extend(extra);
    out.extend(suffix.iter().map(|s| (*s).to_owned()));
    out
}

fn resolve_custom_acp_config_path() -> Option<PathBuf> {
    for var in ["ASTMORA_NEXT_ACP_CONFIG", "ASTMORA_ACP_CONFIG"] {
        if let Ok(raw) = std::env::var(var) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let path = PathBuf::from(trimmed);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
    }
    let home = home_dir()?;
    for rel in [
        ".config/astmora-next/acp-agents.json",
        ".config/astmora/acp-agents.json",
    ] {
        let candidate = home.join(rel);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    let astmora_user_home = std::env::var_os("ASTMORA_USER_HOME").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let userprofile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let hint_storage: Vec<PathBuf> = [
        "ASTMORA_HOME",
        "ASTMORA_NEXT_WORKSPACE_ROOT",
        "ASTMORA_WORKSPACE_ROOT",
        "ASTMORA_NEXT_DATA_DIR",
        "ASTMORA_DATA_DIR",
    ]
    .into_iter()
    .filter_map(|k| std::env::var_os(k))
    .filter(|v| !v.is_empty())
    .map(PathBuf::from)
    .collect();
    let hints: Vec<&Path> = hint_storage.iter().map(PathBuf::as_path).collect();
    resolve_home_dir_from(
        cfg!(windows),
        astmora_user_home.as_deref(),
        home.as_deref(),
        userprofile.as_deref(),
        &hints,
        |p| p.is_dir(),
    )
}

pub fn is_windows_service_profile_dir(path: &Path) -> bool {
    let lower = path
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace('/', "\\");
    lower.contains("\\system32\\config\\systemprofile")
        || lower.contains("\\syswow64\\config\\systemprofile")
        || lower.contains("\\serviceprofiles\\")
}

/// Extract `C:\Users\<Account>` from a Windows user/workspace/data path (e.g.
/// `C:\Users\Might\Documents\Astmora` or `C:\Users\Might\.astmora`).
pub fn infer_windows_user_home_from_path(path: &Path) -> Option<PathBuf> {
    let raw = path.to_string_lossy();
    let normalized = raw.trim().replace('/', "\\");
    let bytes = normalized.as_bytes();
    if bytes.len() < 10 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\'
    {
        return None;
    }
    let drive = &normalized[..2];
    let mut parts = normalized[3..].split('\\').filter(|s| !s.is_empty());
    let users_seg = parts.next()?;
    if !users_seg.eq_ignore_ascii_case("users") {
        return None;
    }
    let account = parts.next()?.trim();
    if account.is_empty()
        || account == "."
        || account == ".."
        || matches!(
            account.to_ascii_lowercase().as_str(),
            "public" | "default" | "default user" | "all users" | "defaultapppool"
        )
    {
        return None;
    }
    Some(PathBuf::from(format!("{drive}\\Users\\{account}")))
}

fn is_usable_non_empty(path: Option<&Path>) -> Option<&Path> {
    path.filter(|p| !p.as_os_str().is_empty())
}

fn is_posix_style_path(path: &Path) -> bool {
    path.to_string_lossy().starts_with('/')
}

fn resolve_home_dir_from(
    is_windows: bool,
    astmora_user_home: Option<&Path>,
    home: Option<&Path>,
    userprofile: Option<&Path>,
    hint_paths: &[&Path],
    dir_exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if let Some(explicit) = is_usable_non_empty(astmora_user_home) {
        return Some(explicit.to_path_buf());
    }
    if is_windows {
        if let Some(up) = is_usable_non_empty(userprofile) {
            if !is_windows_service_profile_dir(up) {
                return Some(up.to_path_buf());
            }
        }
        if let Some(h) = is_usable_non_empty(home) {
            if !is_windows_service_profile_dir(h) && (!is_posix_style_path(h) || dir_exists(h)) {
                return Some(h.to_path_buf());
            }
        }
        for hint in hint_paths {
            if let Some(inferred) = infer_windows_user_home_from_path(hint) {
                if dir_exists(&inferred) {
                    return Some(inferred);
                }
            }
        }
        return is_usable_non_empty(userprofile)
            .or_else(|| is_usable_non_empty(home))
            .map(Path::to_path_buf);
    }

    is_usable_non_empty(home)
        .or_else(|| is_usable_non_empty(userprofile))
        .map(Path::to_path_buf)
}

pub(crate) fn codex_home_dir(spec_env: Option<&HashMap<String, String>>) -> Option<PathBuf> {
    if let Some(raw) = spec_env
        .and_then(|env| env.get("CODEX_HOME"))
        .map(String::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return Some(PathBuf::from(raw));
    }
    if let Some(raw) = std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(raw));
    }
    home_dir().map(|h| h.join(".codex"))
}

pub(crate) fn claude_config_dir(spec_env: Option<&HashMap<String, String>>) -> Option<PathBuf> {
    if let Some(raw) = spec_env
        .and_then(|env| env.get("CLAUDE_CONFIG_DIR"))
        .map(String::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        return Some(PathBuf::from(raw));
    }
    if let Some(raw) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(raw));
    }
    home_dir().map(|h| h.join(".claude"))
}

fn should_inject_cli_config_dir_for_spawn(
    is_windows: bool,
    resolved_home: &Path,
    astmora_user_home: Option<&Path>,
    home_env: Option<&Path>,
    userprofile_env: Option<&Path>,
) -> bool {
    if is_usable_non_empty(astmora_user_home).is_some() {
        return true;
    }
    if is_windows {
        if let Some(up) = is_usable_non_empty(userprofile_env) {
            if is_windows_service_profile_dir(up) && up != resolved_home {
                return true;
            }
        }
        if let Some(h) = is_usable_non_empty(home_env) {
            if h != resolved_home {
                return true;
            }
        }
    }
    false
}

fn effective_cli_config_dir_for_spawn(
    env_key: &str,
    subdir: &str,
    spec_env: &HashMap<String, String>,
) -> Option<PathBuf> {
    if spec_env
        .get(env_key)
        .map(String::as_str)
        .map(str::trim)
        .is_some_and(|v| !v.is_empty())
    {
        return None;
    }
    if std::env::var_os(env_key).is_some_and(|v| !v.is_empty()) {
        return None;
    }
    let resolved_home = home_dir()?;
    let astmora_user_home = std::env::var_os("ASTMORA_USER_HOME").map(PathBuf::from);
    let home_env = std::env::var_os("HOME").map(PathBuf::from);
    let userprofile_env = std::env::var_os("USERPROFILE").map(PathBuf::from);
    if !should_inject_cli_config_dir_for_spawn(
        cfg!(windows),
        &resolved_home,
        astmora_user_home.as_deref(),
        home_env.as_deref(),
        userprofile_env.as_deref(),
    ) {
        return None;
    }
    let candidate = resolved_home.join(subdir);
    candidate.is_dir().then_some(candidate)
}

pub(crate) fn effective_agent_env(spec: &AcpAgentSpec) -> HashMap<String, String> {
    let mut env = spec.env.clone();
    if spec.id.eq_ignore_ascii_case("codex") {
        if let Some(dir) = effective_cli_config_dir_for_spawn("CODEX_HOME", ".codex", &env) {
            env.insert("CODEX_HOME".to_owned(), dir.to_string_lossy().into_owned());
        }
    } else if spec.id.eq_ignore_ascii_case("claude") {
        if let Some(dir) = effective_cli_config_dir_for_spawn("CLAUDE_CONFIG_DIR", ".claude", &env)
        {
            env.insert(
                "CLAUDE_CONFIG_DIR".to_owned(),
                dir.to_string_lossy().into_owned(),
            );
        }
    }
    env
}

/// Unset user/CLI config directory env vars bridged when running under a Windows Session-0
/// (`SYSTEM`) service profile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowsServiceEnvBridge {
    pub user_home: Option<PathBuf>,
    pub codex_home: Option<PathBuf>,
    pub claude_config_dir: Option<PathBuf>,
}

/// Compute which unset user/CLI directory env vars should be bridged when running under a Windows
/// Session-0 service profile (`systemprofile` / `ServiceProfiles`). Never overrides explicit vars.
pub fn plan_windows_service_user_env_bridge(
    is_windows: bool,
    userprofile: Option<&Path>,
    existing_astmora_user_home: Option<&Path>,
    existing_codex_home: Option<&Path>,
    existing_claude_config_dir: Option<&Path>,
    hint_paths: &[&Path],
    dir_exists: impl Fn(&Path) -> bool,
) -> WindowsServiceEnvBridge {
    if !is_windows {
        return WindowsServiceEnvBridge::default();
    }
    let Some(up) = is_usable_non_empty(userprofile) else {
        return WindowsServiceEnvBridge::default();
    };
    if !is_windows_service_profile_dir(up) {
        return WindowsServiceEnvBridge::default();
    }
    let inferred_home = is_usable_non_empty(existing_astmora_user_home)
        .map(Path::to_path_buf)
        .or_else(|| {
            hint_paths
                .iter()
                .find_map(|p| infer_windows_user_home_from_path(p).filter(|h| dir_exists(h)))
        });
    let Some(home) = inferred_home else {
        return WindowsServiceEnvBridge::default();
    };
    let user_home = if is_usable_non_empty(existing_astmora_user_home).is_none() {
        Some(home.clone())
    } else {
        None
    };
    let codex_home = if is_usable_non_empty(existing_codex_home).is_none() {
        let candidate = home.join(".codex");
        dir_exists(&candidate).then_some(candidate)
    } else {
        None
    };
    let claude_config_dir = if is_usable_non_empty(existing_claude_config_dir).is_none() {
        let candidate = home.join(".claude");
        dir_exists(&candidate).then_some(candidate)
    } else {
        None
    };
    WindowsServiceEnvBridge {
        user_home,
        codex_home,
        claude_config_dir,
    }
}

/// On Windows Session-0 (`AstmoraServer-System`), bridge unset `ASTMORA_USER_HOME`, `CODEX_HOME`,
/// and `CLAUDE_CONFIG_DIR` from `hint_paths` (`workspace_root`, `home`, `data_dir`) so external
/// ACP CLIs discover the desktop user's configuration.
pub fn bridge_windows_service_user_env(hint_paths: &[&Path]) -> WindowsServiceEnvBridge {
    let userprofile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let existing_user_home = std::env::var_os("ASTMORA_USER_HOME").map(PathBuf::from);
    let existing_codex = std::env::var_os("CODEX_HOME").map(PathBuf::from);
    let existing_claude = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from);
    let plan = plan_windows_service_user_env_bridge(
        cfg!(windows),
        userprofile.as_deref(),
        existing_user_home.as_deref(),
        existing_codex.as_deref(),
        existing_claude.as_deref(),
        hint_paths,
        |p| p.is_dir(),
    );
    if let Some(ref home) = plan.user_home {
        std::env::set_var("ASTMORA_USER_HOME", home);
    }
    if let Some(ref codex) = plan.codex_home {
        std::env::set_var("CODEX_HOME", codex);
    }
    if let Some(ref claude) = plan.claude_config_dir {
        std::env::set_var("CLAUDE_CONFIG_DIR", claude);
    }
    plan
}

fn merge_custom_config(specs: &mut Vec<AcpAgentSpec>, path: &Path) {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return;
    };
    let entries: Vec<CustomAcpEntry> =
        if let Ok(list) = serde_json::from_str::<Vec<CustomAcpEntry>>(&raw) {
            list
        } else if let Ok(wrapper) = serde_json::from_str::<CustomAcpConfigFile>(&raw) {
            wrapper.agents
        } else {
            tracing::warn!(path = %path.display(), "invalid custom ACP config JSON");
            return;
        };

    for entry in entries {
        let id = entry.id.trim().to_ascii_lowercase();
        if id.is_empty() {
            continue;
        }
        let command = entry.command.trim();
        let program = if command.is_empty() {
            None
        } else {
            let as_path = PathBuf::from(command);
            if as_path.is_file() {
                Some(as_path)
            } else {
                find_on_path(command)
            }
        };
        let spec = AcpAgentSpec {
            name: entry
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_owned(),
            id: id.clone(),
            program,
            args: entry.args,
            env: entry.env,
            handshake_timeout: Duration::from_secs(
                entry
                    .handshake_timeout_secs
                    .unwrap_or(DEFAULT_HANDSHAKE_TIMEOUT.as_secs())
                    .clamp(5, 300),
            ),
            default_modes: entry.modes,
            transport: entry.transport,
        };
        if let Some(existing) = specs.iter_mut().find(|s| s.id == id) {
            *existing = spec;
        } else {
            specs.push(spec);
        }
    }
}

fn env_args(var: &str) -> Vec<String> {
    std::env::var(var)
        .ok()
        .map(|raw| raw.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default()
}

fn codex_args_sets(args: &[String], key: &str) -> bool {
    args.iter()
        .any(|arg| arg.trim_start().starts_with(key) && arg.contains('='))
}

fn codex_config_sets(key: &str) -> bool {
    let Some(codex_dir) = codex_home_dir(None) else {
        return false;
    };
    let Ok(raw) = std::fs::read_to_string(codex_dir.join("config.toml")) else {
        return false;
    };
    raw.lines().any(|line| {
        let trimmed = line.trim();
        !trimmed.starts_with('#') && trimmed.starts_with(key) && trimmed.contains('=')
    })
}

fn resolve_env_or_path(env_var: &str, binaries: &[&str]) -> Option<PathBuf> {
    if let Ok(raw) = std::env::var(env_var) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    for bin in binaries {
        if let Some(path) = find_on_path(bin) {
            return Some(path);
        }
    }
    None
}

fn prefer_managed_acp_runtime() -> bool {
    matches!(
        std::env::var("ASTMORA_RUNTIME_PREFER_MANAGED")
            .ok()
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

fn parse_simple_semver(raw: &str) -> (u32, u32, u32) {
    let clean = raw
        .trim()
        .trim_start_matches('v')
        .trim_start_matches('V')
        .split(['-', '+'])
        .next()
        .unwrap_or("");
    let mut parts = clean.split('.');
    let major = parts.next().and_then(|p| p.parse::<u32>().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|p| p.parse::<u32>().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|p| p.parse::<u32>().ok()).unwrap_or(0);
    (major, minor, patch)
}

fn managed_runtime_data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for env_key in ["ASTMORA_DATA_DIR", "ASTMORA_NEXT_DATA_DIR"] {
        if let Some(raw) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
            let p = PathBuf::from(raw);
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    if let Some(raw) = std::env::var_os("ASTMORA_HOME").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(raw).join("data");
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    }
    if let Some(home) = home_dir() {
        let dot = home.join(".astmora").join("data");
        if !dirs.contains(&dot) {
            dirs.push(dot);
        }
        #[cfg(windows)]
        {
            let local = home
                .join("AppData")
                .join("Local")
                .join("astmora")
                .join("data");
            if !dirs.contains(&local) {
                dirs.push(local);
            }
        }
    }
    #[cfg(windows)]
    {
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            let p = PathBuf::from(local_app).join("astmora").join("data");
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    dirs
}

/// Resolves the newest `.ready` managed ACP binary installed by Astmora under
/// `<data_dir>/runtimes/acp/<tool_name>/v*/bin/<binary_name>(.exe)`.
pub fn resolve_managed_acp_binary_in(
    data_dir: &Path,
    tool_name: &str,
    binary_name: &str,
) -> Option<PathBuf> {
    let root = data_dir.join("runtimes").join("acp").join(tool_name);
    let entries = std::fs::read_dir(&root).ok()?;
    let mut candidates: Vec<((u32, u32, u32), PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let dir = entry.path();
        if !dir.join(".ready").is_file() {
            continue;
        }
        if let Some(bin) = find_in_dir(&dir.join("bin"), binary_name)
            .or_else(|| find_in_dir(&dir, binary_name))
        {
            candidates.push((parse_simple_semver(&name), bin));
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates.into_iter().next().map(|(_, p)| p)
}

fn resolve_managed_acp_binary(tool_name: &str, binary_name: &str) -> Option<PathBuf> {
    for data_dir in managed_runtime_data_dirs() {
        if let Some(bin) = resolve_managed_acp_binary_in(&data_dir, tool_name, binary_name) {
            return Some(bin);
        }
    }
    None
}

pub fn resolve_codex_cli_bin() -> Option<PathBuf> {
    if prefer_managed_acp_runtime() {
        if let Some(bin) = resolve_managed_acp_binary("codex", "codex") {
            return Some(bin);
        }
    }
    if let Some(path) = resolve_env_or_path("ASTMORA_CODEX_BIN", &["codex"]) {
        return Some(path);
    }
    resolve_managed_acp_binary("codex", "codex")
}

pub fn resolve_codex_acp_bin() -> Option<PathBuf> {
    if prefer_managed_acp_runtime() {
        if let Some(bin) = resolve_managed_acp_binary("codex-acp", "codex-acp") {
            return Some(bin);
        }
    }
    if let Some(path) = resolve_env_or_path("ASTMORA_ACP_CODEX_BIN", &["codex-acp"]) {
        return Some(path);
    }
    for dir in zed_registry_dirs("codex-acp") {
        if let Some(bin) = latest_zed_registry_binary(&dir, "codex-acp") {
            return Some(bin);
        }
    }
    resolve_managed_acp_binary("codex-acp", "codex-acp")
}

fn zed_registry_dirs(agent_name: &str) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = home_dir() {
        dirs.push(
            home.join(".local/share/zed/external_agents/registry")
                .join(agent_name),
        );
        #[cfg(windows)]
        {
            dirs.push(
                home.join("AppData")
                    .join("Local")
                    .join("Zed")
                    .join("external_agents")
                    .join("registry")
                    .join(agent_name),
            );
        }
    }
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        dirs.push(
            PathBuf::from(local_app_data)
                .join("Zed")
                .join("external_agents")
                .join("registry")
                .join(agent_name),
        );
    }
    dirs
}

fn candidate_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(path_var) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path_var));
    }
    if let Some(home) = home_dir() {
        dirs.push(home.join(".local").join("bin"));
        dirs.push(home.join(".cargo").join("bin"));
        dirs.push(home.join(".grok").join("bin"));
        #[cfg(windows)]
        {
            dirs.push(home.join("scoop").join("shims"));
            dirs.push(home.join(".volta").join("bin"));
            dirs.push(home.join(".bun").join("bin"));
            dirs.push(home.join(".claude").join("local"));
            dirs.push(home.join(".kimi-code").join("bin"));
            // Under Windows Session-0 (`AstmoraServer-System`), `APPDATA` / `LOCALAPPDATA`
            // point at `systemprofile\AppData\...`; also search the resolved desktop user's
            // AppData locations so user-installed npm/pnpm/WinGet CLIs are discovered.
            dirs.push(home.join("AppData").join("Roaming").join("npm"));
            dirs.push(home.join("AppData").join("Local").join("pnpm"));
            dirs.push(
                home.join("AppData")
                    .join("Local")
                    .join("Microsoft")
                    .join("WinGet")
                    .join("Links"),
            );
            dirs.push(
                home.join("AppData")
                    .join("Local")
                    .join("Programs")
                    .join("Antigravity")
                    .join("bin"),
            );
        }
    }
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            dirs.push(PathBuf::from(&appdata).join("npm"));
        }
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            dirs.push(PathBuf::from(&local_app).join("pnpm"));
            dirs.push(PathBuf::from(&local_app).join("Microsoft").join("WinGet").join("Links"));
            dirs.push(PathBuf::from(&local_app).join("Programs").join("Antigravity").join("bin"));
        }
        dirs.push(PathBuf::from(r"C:\Program Files\nodejs"));
    }
    dirs
}

fn find_in_dir(dir: &Path, binary: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        // Prefer native .exe before .cmd/.bat shims on Windows.
        let has_ext = Path::new(binary).extension().is_some();
        if has_ext {
            let direct = dir.join(binary);
            if direct.is_file() {
                return Some(direct);
            }
        }
        for ext in [".exe", ".cmd", ".bat", ".com"] {
            let candidate = dir.join(format!("{binary}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        let bare = dir.join(binary);
        if bare.is_file() {
            return Some(bare);
        }
        None
    }
    #[cfg(not(windows))]
    {
        let candidate = dir.join(binary);
        candidate.is_file().then_some(candidate)
    }
}

pub(crate) fn resolve_mcp_stdio_bridge_bin() -> Option<PathBuf> {
    if let Ok(raw) = std::env::var("ASTMORA_BIN") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(name) = exe.file_name().and_then(|s| s.to_str()) {
            let lower = name.to_ascii_lowercase();
            if lower == "astmora" || lower == "astmora.exe" {
                return Some(exe);
            }
        }
        if let Some(parent) = exe.parent() {
            if let Some(sibling) = find_in_dir(parent, "astmora") {
                return Some(sibling);
            }
        }
    }
    find_on_path("astmora")
}

/// Unwrap an npm-generated `.cmd` wrapper (`"%dp0%\...\claude.exe"` or
/// `"%dp0%\...\codex.js"`) into a direct `(program, prefix_args)` tuple so Windows spawns do not
/// go through `cmd.exe /C`, avoiding JSON/`&` shell-quoting mangling.
/// For `@openai/codex/bin/codex.js`, resolves one step further directly to the vendored native
/// `codex.exe` when present, eliminating Node.js wrapper startup latency and orphan child leaks
/// on Windows cancellation.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn unwrap_windows_npm_cmd_shim(
    shim_path: &Path,
    content: &str,
) -> Option<(PathBuf, Vec<String>)> {
    let parent = shim_path.parent()?;
    for quoted in content.split('"').skip(1).step_by(2) {
        let token = quoted.trim();
        let Some(rest) = strip_dp0_prefix(token) else {
            continue;
        };
        if rest.eq_ignore_ascii_case("node.exe") {
            continue;
        }
        let mut target = parent.to_path_buf();
        let mut valid_rel = true;
        for seg in rest.split(['\\', '/']) {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                valid_rel = false;
                break;
            }
            target.push(seg);
        }
        if !valid_rel || !target.is_file() {
            continue;
        }
        let ext = target
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if ext == "exe" {
            return Some((target, Vec::new()));
        }
        if matches!(ext.as_str(), "js" | "mjs" | "cjs") {
            if let Some(native_exe) = unwrap_windows_codex_js_to_native_exe(&target) {
                return Some((native_exe, Vec::new()));
            }
            let node_bin = [parent.join("node.exe"), parent.join("node")]
                .into_iter()
                .find(|p| p.is_file())
                .or_else(|| find_on_path("node"))
                .or_else(|| {
                    let std_node = Path::new(r"C:\Program Files\nodejs\node.exe");
                    std_node.is_file().then(|| std_node.to_path_buf())
                })?;
            return Some((node_bin, vec![target.to_string_lossy().into_owned()]));
        }
    }
    None
}

/// Resolve `@openai/codex/bin/codex.js` directly to its vendored Windows native `codex.exe`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn unwrap_windows_codex_js_to_native_exe(script_path: &Path) -> Option<PathBuf> {
    let file_name = script_path.file_name()?.to_str()?;
    if !file_name.eq_ignore_ascii_case("codex.js") {
        return None;
    }
    let bin_dir = script_path.parent()?;
    if !bin_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
    {
        return None;
    }
    let pkg_root = bin_dir.parent()?;
    let candidates: &[(&str, &str)] = if cfg!(target_arch = "aarch64") {
        &[
            ("codex-win32-arm64", "aarch64-pc-windows-msvc"),
            ("codex-win32-x64", "x86_64-pc-windows-msvc"),
        ]
    } else {
        &[
            ("codex-win32-x64", "x86_64-pc-windows-msvc"),
            ("codex-win32-arm64", "aarch64-pc-windows-msvc"),
        ]
    };
    for (pkg_leaf, triple) in candidates {
        // 1. Nested optional dependency: `<pkg_root>/node_modules/@openai/codex-win32-*/vendor/<triple>/bin/codex.exe`
        let nested = pkg_root
            .join("node_modules")
            .join("@openai")
            .join(pkg_leaf)
            .join("vendor")
            .join(triple)
            .join("bin")
            .join("codex.exe");
        if nested.is_file() {
            return Some(nested);
        }
        // 2. Hoisted sibling optional dependency: `<pkg_root>/../codex-win32-*/vendor/<triple>/bin/codex.exe`
        if let Some(scope_dir) = pkg_root.parent() {
            let hoisted = scope_dir
                .join(pkg_leaf)
                .join("vendor")
                .join(triple)
                .join("bin")
                .join("codex.exe");
            if hoisted.is_file() {
                return Some(hoisted);
            }
        }
        // 3. Direct bundled vendor directory: `<pkg_root>/vendor/<triple>/bin/codex.exe`
        let bundled = pkg_root
            .join("vendor")
            .join(triple)
            .join("bin")
            .join("codex.exe");
        if bundled.is_file() {
            return Some(bundled);
        }
    }
    None
}

#[cfg_attr(not(windows), allow(dead_code))]
fn strip_dp0_prefix(token: &str) -> Option<&str> {
    let bytes = token.as_bytes();
    for (prefix, len) in [
        (b"%dp0%\\".as_slice(), 6usize),
        (b"%dp0%/".as_slice(), 6usize),
        (b"%~dp0\\".as_slice(), 7usize),
        (b"%~dp0/".as_slice(), 7usize),
    ] {
        if bytes.len() > len && bytes[..len].eq_ignore_ascii_case(prefix) {
            return Some(&token[len..]);
        }
    }
    None
}

pub(crate) fn find_on_path(binary: &str) -> Option<PathBuf> {
    for dir in candidate_search_dirs() {
        if let Some(found) = find_in_dir(&dir, binary) {
            return Some(found);
        }
    }
    None
}

fn latest_zed_registry_binary(dir: &Path, binary_name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut candidates: Vec<((u64, u64, u64), String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let Some(bin) = find_in_dir(&path, binary_name) else {
            continue;
        };
        let version = parse_zed_version(&name);
        candidates.push((version, name, bin));
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    candidates.pop().map(|(_, _, path)| path)
}

fn parse_zed_version(dir_name: &str) -> (u64, u64, u64) {
    let trimmed = dir_name
        .strip_prefix("v_")
        .or_else(|| dir_name.strip_prefix('v'))
        .unwrap_or(dir_name);
    let version_part = trimmed.split('_').next().unwrap_or(trimmed);
    let mut parts = version_part
        .split('.')
        .map(|part| part.parse::<u64>().unwrap_or(0));
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwraps_windows_npm_cmd_shims_for_exe_and_js_targets() {
        let dir = tempfile::tempdir().unwrap();
        let npm_dir = dir.path();

        let claude_exe = npm_dir
            .join("node_modules")
            .join("@anthropic-ai")
            .join("claude-code")
            .join("bin")
            .join("claude.exe");
        std::fs::create_dir_all(claude_exe.parent().unwrap()).unwrap();
        std::fs::write(&claude_exe, b"exe").unwrap();
        let claude_cmd = npm_dir.join("claude.cmd");
        let claude_shim = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\"%dp0%\\node_modules\\@anthropic-ai\\claude-code\\bin\\claude.exe\"   %*\r\n";
        let (prog, args) = unwrap_windows_npm_cmd_shim(&claude_cmd, claude_shim).unwrap();
        assert_eq!(prog, claude_exe);
        assert!(args.is_empty());

        let codex_js = npm_dir
            .join("node_modules")
            .join("@openai")
            .join("codex")
            .join("bin")
            .join("codex.js");
        std::fs::create_dir_all(codex_js.parent().unwrap()).unwrap();
        std::fs::write(&codex_js, b"#!/usr/bin/env node\n").unwrap();
        let local_node = npm_dir.join("node.exe");
        std::fs::write(&local_node, b"node").unwrap();
        let codex_cmd = npm_dir.join("codex.cmd");
        let codex_shim = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n)\r\n\r\nendLocal & \"%_prog%\"  \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n";
        let (prog, args) = unwrap_windows_npm_cmd_shim(&codex_cmd, codex_shim).unwrap();
        assert_eq!(prog, local_node);
        assert_eq!(args, vec![codex_js.to_string_lossy().into_owned()]);

        let mcode_js = npm_dir
            .join("node_modules")
            .join("@minimax-ai")
            .join("code")
            .join("cli.js");
        std::fs::create_dir_all(mcode_js.parent().unwrap()).unwrap();
        std::fs::write(&mcode_js, b"#!/usr/bin/env node\n").unwrap();
        let mcode_cmd = npm_dir.join("mcode.cmd");
        let mcode_shim = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\"%dp0%\\node.exe\"  \"%dp0%\\node_modules\\@minimax-ai\\code\\cli.js\" %*\r\n";
        let (prog, args) = unwrap_windows_npm_cmd_shim(&mcode_cmd, mcode_shim).unwrap();
        assert_eq!(prog, local_node);
        assert_eq!(args, vec![mcode_js.to_string_lossy().into_owned()]);
    }

    #[test]
    fn windows_home_dir_prefers_userprofile_and_recovers_from_systemprofile() {
        let user_home = Path::new(r"C:\Users\Might");
        let sys_profile = Path::new(r"C:\Windows\System32\config\systemprofile");
        let git_bash_home = Path::new("/c/Users/Might");
        let ws_hint = Path::new(r"C:\Users\Might\Documents\Astmora");

        // Normal Windows session: USERPROFILE beats Git-Bash POSIX HOME.
        assert_eq!(
            resolve_home_dir_from(
                true,
                None,
                Some(git_bash_home),
                Some(user_home),
                &[],
                |_| false,
            ),
            Some(user_home.to_path_buf())
        );

        // Windows Session-0 SYSTEM service: USERPROFILE is systemprofile, infer from workspace/data hint.
        assert_eq!(
            resolve_home_dir_from(
                true,
                None,
                None,
                Some(sys_profile),
                &[ws_hint],
                |p| p == user_home,
            ),
            Some(user_home.to_path_buf())
        );

        // Explicit ASTMORA_USER_HOME wins on any platform.
        assert_eq!(
            resolve_home_dir_from(
                true,
                Some(user_home),
                Some(git_bash_home),
                Some(sys_profile),
                &[],
                |_| false,
            ),
            Some(user_home.to_path_buf())
        );

        // Unix keeps HOME > USERPROFILE priority.
        assert_eq!(
            resolve_home_dir_from(
                false,
                None,
                Some(Path::new("/home/maxen")),
                Some(Path::new("/other")),
                &[],
                |_| false,
            ),
            Some(PathBuf::from("/home/maxen"))
        );
    }

    #[test]
    fn infers_windows_user_home_only_for_real_user_accounts() {
        assert_eq!(
            infer_windows_user_home_from_path(Path::new(r"C:\Users\Might")),
            Some(PathBuf::from(r"C:\Users\Might"))
        );
        assert_eq!(
            infer_windows_user_home_from_path(Path::new(r"D:/Users/Alice/.astmora/data")),
            Some(PathBuf::from(r"D:\Users\Alice"))
        );
        assert_eq!(
            infer_windows_user_home_from_path(Path::new(r"C:\Users\Public\Documents")),
            None
        );
        assert_eq!(
            infer_windows_user_home_from_path(Path::new(r"C:\Windows\System32\config\systemprofile")),
            None
        );
    }

    #[test]
    fn injects_cli_config_dir_when_windows_service_profile_or_home_mismatch() {
        let user_home = Path::new(r"C:\Users\Might");
        let sys_profile = Path::new(r"C:\Windows\System32\config\systemprofile");

        assert!(should_inject_cli_config_dir_for_spawn(
            true,
            user_home,
            None,
            None,
            Some(sys_profile),
        ));
        assert!(should_inject_cli_config_dir_for_spawn(
            true,
            user_home,
            None,
            Some(Path::new("/c/Users/Might")),
            Some(user_home),
        ));
        assert!(!should_inject_cli_config_dir_for_spawn(
            true,
            user_home,
            None,
            None,
            Some(user_home),
        ));
        assert!(should_inject_cli_config_dir_for_spawn(
            false,
            Path::new("/home/maxen"),
            Some(Path::new("/home/maxen")),
            Some(Path::new("/root")),
            None,
        ));
    }

    #[test]
    fn windows_service_env_bridge_fills_missing_cli_dirs_without_overriding_explicit_env() {
        let sys_profile = Path::new(r"C:\Windows\System32\config\systemprofile");
        let ws = Path::new(r"C:\Users\Might");
        let codex_dir = ws.join(".codex");
        let claude_dir = ws.join(".claude");

        let plan = plan_windows_service_user_env_bridge(
            true,
            Some(sys_profile),
            None,
            None,
            None,
            &[ws],
            |p| p == ws || p == codex_dir || p == claude_dir,
        );
        assert_eq!(plan.user_home, Some(ws.to_path_buf()));
        assert_eq!(plan.codex_home, Some(codex_dir.clone()));
        assert_eq!(plan.claude_config_dir, Some(claude_dir.clone()));

        // Existing CODEX_HOME is preserved (never overwritten).
        let plan_keep = plan_windows_service_user_env_bridge(
            true,
            Some(sys_profile),
            None,
            Some(Path::new(r"D:\custom-codex")),
            None,
            &[ws],
            |p| p == ws || p == codex_dir,
        );
        assert_eq!(plan_keep.user_home, Some(ws.to_path_buf()));
        assert_eq!(plan_keep.codex_home, None);
        assert_eq!(plan_keep.claude_config_dir, None);

        // Normal user session is untouched.
        let plan_normal = plan_windows_service_user_env_bridge(
            true,
            Some(ws),
            None,
            None,
            None,
            &[ws],
            |_| true,
        );
        assert_eq!(plan_normal, WindowsServiceEnvBridge::default());
    }

    #[test]
    fn unwrap_windows_codex_cmd_shim_resolves_directly_to_native_codex_exe() {
        let tmp = tempfile::tempdir().unwrap();
        let npm_dir = tmp.path();
        let shim = npm_dir.join("codex.cmd");
        let codex_js = npm_dir
            .join("node_modules")
            .join("@openai")
            .join("codex")
            .join("bin")
            .join("codex.js");
        let native_exe = npm_dir
            .join("node_modules")
            .join("@openai")
            .join("codex")
            .join("node_modules")
            .join("@openai")
            .join("codex-win32-x64")
            .join("vendor")
            .join("x86_64-pc-windows-msvc")
            .join("bin")
            .join("codex.exe");
        std::fs::create_dir_all(codex_js.parent().unwrap()).unwrap();
        std::fs::create_dir_all(native_exe.parent().unwrap()).unwrap();
        std::fs::write(&codex_js, "// codex launcher").unwrap();
        std::fs::write(&native_exe, "MZ").unwrap();

        let cmd_content =
            "@ECHO off\r\n\"%dp0%\\node.exe\" \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n";
        let (exe, prefix) = unwrap_windows_npm_cmd_shim(&shim, cmd_content)
            .expect("should unwrap codex.cmd directly to native codex.exe");
        assert_eq!(exe, native_exe);
        assert!(prefix.is_empty(), "native codex.exe needs no node prefix args");

        // Also supports hoisted `@openai/codex-win32-x64` sibling layout.
        std::fs::remove_file(&native_exe).unwrap();
        let hoisted_exe = npm_dir
            .join("node_modules")
            .join("@openai")
            .join("codex-win32-x64")
            .join("vendor")
            .join("x86_64-pc-windows-msvc")
            .join("bin")
            .join("codex.exe");
        std::fs::create_dir_all(hoisted_exe.parent().unwrap()).unwrap();
        std::fs::write(&hoisted_exe, "MZ").unwrap();
        let (exe2, prefix2) = unwrap_windows_npm_cmd_shim(&shim, cmd_content)
            .expect("should unwrap hoisted native codex.exe");
        assert_eq!(exe2, hoisted_exe);
        assert!(prefix2.is_empty());
    }

    #[test]
    fn resolve_managed_acp_binary_prefers_highest_ready_semver() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let bin_name = if cfg!(windows) { "codex.exe" } else { "codex" };

        let v1 = data_dir.join("runtimes/acp/codex/v0.170.0");
        let v2 = data_dir.join("runtimes/acp/codex/v0.180.0");
        let v3_unready = data_dir.join("runtimes/acp/codex/v0.190.0");
        for d in [&v1, &v2, &v3_unready] {
            std::fs::create_dir_all(d.join("bin")).unwrap();
            std::fs::write(d.join("bin").join(bin_name), b"bin").unwrap();
        }
        std::fs::write(v1.join(".ready"), "0.170.0\n").unwrap();
        std::fs::write(v2.join(".ready"), "0.180.0\n").unwrap();
        // v3_unready intentionally lacks `.ready` marker and must be ignored.

        let resolved = resolve_managed_acp_binary_in(data_dir, "codex", "codex")
            .expect("should resolve v0.180.0");
        assert_eq!(resolved, v2.join("bin").join(bin_name));
    }
}
