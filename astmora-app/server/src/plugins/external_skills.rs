//! One-click SKILL.md distribution & update management for external AI coding tools
//! (Codex CLI, Claude Code, Grok CLI, Antigravity / AGY, Pi Coding Agent, Cursor,
//! OpenCode, Gemini CLI, and Universal `~/.agents/skills`).
//!
//! Works uniformly for both Astmora Workbench Apps (`ops-studio`, `astmora-studio`,
//! `mijia-home`, ...) and Skill Plugins declaring `SKILL.md`.

use std::{
    env, fs,
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use astmora_core::domain::validate_id;

use super::protocol::PluginRecord;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalSkillSyncState {
    NotInstalled,
    UpToDate,
    Outdated,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExternalSkillTargetView {
    pub id: String,
    pub name: String,
    pub short_path: String,
    pub skills_dir: String,
    pub skill_file: String,
    pub detected: bool,
    pub installed: bool,
    pub state: ExternalSkillSyncState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_updated_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExternalSkillStatusResponse {
    pub ok: bool,
    pub plugin_id: String,
    pub plugin_name: String,
    pub source_version: String,
    pub source_sha256: String,
    pub has_skill_doc: bool,
    pub detected_count: usize,
    pub installed_count: usize,
    pub outdated_count: usize,
    pub targets: Vec<ExternalSkillTargetView>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct InstallExternalSkillRequest {
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub all_detected: bool,
    #[serde(default)]
    pub update_installed: bool,
    #[serde(default)]
    pub custom_dir: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UninstallExternalSkillRequest {
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub all_installed: bool,
    #[serde(default)]
    pub custom_dir: Option<String>,
}

/// Source metadata + `SKILL.md` body for external AI tool sync, decoupled from whether the
/// plugin is installed on the local daemon or viewed via a connected remote Attach host.
#[derive(Clone, Debug)]
pub struct ExternalSkillSource<'a> {
    pub plugin_id: &'a str,
    pub plugin_name: &'a str,
    pub description: &'a str,
    pub version: &'a str,
    pub skill_body: Option<&'a str>,
}

impl<'a> ExternalSkillSource<'a> {
    pub fn from_record(record: &'a PluginRecord) -> Self {
        Self {
            plugin_id: record.manifest.id.as_str(),
            plugin_name: record.manifest.name.as_str(),
            description: record.manifest.description.as_str(),
            version: record.manifest.version.as_str(),
            skill_body: record.skill_body.as_deref(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct DirectInspectExternalSkillRequest {
    pub plugin_id: String,
    #[serde(default)]
    pub plugin_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub skill_body: Option<String>,
}

impl DirectInspectExternalSkillRequest {
    pub fn as_source(&self) -> ExternalSkillSource<'_> {
        ExternalSkillSource {
            plugin_id: self.plugin_id.as_str(),
            plugin_name: if self.plugin_name.trim().is_empty() {
                self.plugin_id.as_str()
            } else {
                self.plugin_name.as_str()
            },
            description: self.description.as_str(),
            version: self.version.as_str(),
            skill_body: self.skill_body.as_deref(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct DirectInstallExternalSkillRequest {
    pub plugin_id: String,
    #[serde(default)]
    pub plugin_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub skill_body: Option<String>,
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub all_detected: bool,
    #[serde(default)]
    pub update_installed: bool,
    #[serde(default)]
    pub custom_dir: Option<String>,
}

impl DirectInstallExternalSkillRequest {
    pub fn as_source(&self) -> ExternalSkillSource<'_> {
        ExternalSkillSource {
            plugin_id: self.plugin_id.as_str(),
            plugin_name: if self.plugin_name.trim().is_empty() {
                self.plugin_id.as_str()
            } else {
                self.plugin_name.as_str()
            },
            description: self.description.as_str(),
            version: self.version.as_str(),
            skill_body: self.skill_body.as_deref(),
        }
    }

    pub fn to_install_request(&self) -> InstallExternalSkillRequest {
        InstallExternalSkillRequest {
            targets: self.targets.clone(),
            all_detected: self.all_detected,
            update_installed: self.update_installed,
            custom_dir: self.custom_dir.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct DirectUninstallExternalSkillRequest {
    pub plugin_id: String,
    #[serde(default)]
    pub plugin_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub skill_body: Option<String>,
    #[serde(default)]
    pub targets: Vec<String>,
    #[serde(default)]
    pub all_installed: bool,
    #[serde(default)]
    pub custom_dir: Option<String>,
}

impl DirectUninstallExternalSkillRequest {
    pub fn as_source(&self) -> ExternalSkillSource<'_> {
        ExternalSkillSource {
            plugin_id: self.plugin_id.as_str(),
            plugin_name: if self.plugin_name.trim().is_empty() {
                self.plugin_id.as_str()
            } else {
                self.plugin_name.as_str()
            },
            description: self.description.as_str(),
            version: self.version.as_str(),
            skill_body: self.skill_body.as_deref(),
        }
    }

    pub fn to_uninstall_request(&self) -> UninstallExternalSkillRequest {
        UninstallExternalSkillRequest {
            targets: self.targets.clone(),
            all_installed: self.all_installed,
            custom_dir: self.custom_dir.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExternalSkillOpItem {
    pub target_id: String,
    pub target_name: String,
    pub action: String,
    pub skill_file: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExternalSkillOpResponse {
    pub ok: bool,
    pub plugin_id: String,
    pub results: Vec<ExternalSkillOpItem>,
    pub status: ExternalSkillStatusResponse,
}

#[derive(Clone, Debug)]
struct ResolvedTargetDef {
    id: &'static str,
    name: &'static str,
    short_path: String,
    detect_paths: Vec<PathBuf>,
    skills_dir: PathBuf,
}

#[derive(Clone, Debug, Default)]
pub struct ExternalSkillEnvOverrides {
    pub codex_home: Option<PathBuf>,
    pub claude_config_dir: Option<PathBuf>,
    pub grok_home: Option<PathBuf>,
}

impl ExternalSkillEnvOverrides {
    pub fn from_process_env() -> Self {
        let non_empty_path = |key: &str| {
            env::var(key)
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        };
        Self {
            codex_home: non_empty_path("CODEX_HOME"),
            claude_config_dir: non_empty_path("CLAUDE_CONFIG_DIR"),
            grok_home: non_empty_path("GROK_HOME"),
        }
    }
}

fn is_windows_service_profile_dir(path: &Path) -> bool {
    let lower = path
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace('/', "\\");
    lower.contains("\\system32\\config\\systemprofile")
        || lower.contains("\\syswow64\\config\\systemprofile")
        || lower.contains("\\serviceprofiles\\")
}

fn infer_windows_user_home_from_path(path: &Path) -> Option<PathBuf> {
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

fn usable_non_empty(p: Option<&Path>) -> Option<&Path> {
    p.filter(|v| !v.as_os_str().is_empty())
}

fn resolve_home_dir_from(
    is_windows: bool,
    astmora_user_home: Option<&Path>,
    home: Option<&Path>,
    userprofile: Option<&Path>,
    homedrive_homepath: Option<&Path>,
    hint_paths: &[&Path],
    dir_exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if let Some(explicit) = usable_non_empty(astmora_user_home) {
        return Some(explicit.to_path_buf());
    }
    if is_windows {
        if let Some(up) = usable_non_empty(userprofile) {
            if !is_windows_service_profile_dir(up) {
                return Some(up.to_path_buf());
            }
        }
        if let Some(hdhp) = usable_non_empty(homedrive_homepath) {
            if !is_windows_service_profile_dir(hdhp) {
                return Some(hdhp.to_path_buf());
            }
        }
        if let Some(h) = usable_non_empty(home) {
            let is_posix = h.to_string_lossy().starts_with('/');
            if !is_windows_service_profile_dir(h) && (!is_posix || dir_exists(h)) {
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
        return usable_non_empty(userprofile)
            .or_else(|| usable_non_empty(homedrive_homepath))
            .or_else(|| usable_non_empty(home))
            .map(Path::to_path_buf);
    }
    usable_non_empty(home)
        .or_else(|| usable_non_empty(userprofile))
        .map(Path::to_path_buf)
}

pub fn user_home_dir() -> Result<PathBuf, String> {
    let astmora_user_home = env::var_os("ASTMORA_USER_HOME").map(PathBuf::from);
    let home = env::var_os("HOME").map(PathBuf::from);
    let userprofile = env::var_os("USERPROFILE").map(PathBuf::from);
    let homedrive_homepath = match (env::var_os("HOMEDRIVE"), env::var_os("HOMEPATH")) {
        (Some(drive), Some(path)) if !drive.is_empty() && !path.is_empty() => {
            let mut combined = drive;
            combined.push(path);
            Some(PathBuf::from(combined))
        }
        _ => None,
    };
    let hint_storage: Vec<PathBuf> = [
        "ASTMORA_HOME",
        "ASTMORA_NEXT_WORKSPACE_ROOT",
        "ASTMORA_WORKSPACE_ROOT",
        "ASTMORA_NEXT_DATA_DIR",
        "ASTMORA_DATA_DIR",
    ]
    .into_iter()
    .filter_map(env::var_os)
    .filter(|v| !v.is_empty())
    .map(PathBuf::from)
    .collect();
    let hints: Vec<&Path> = hint_storage.iter().map(PathBuf::as_path).collect();

    resolve_home_dir_from(
        cfg!(windows),
        astmora_user_home.as_deref(),
        home.as_deref(),
        userprofile.as_deref(),
        homedrive_homepath.as_deref(),
        &hints,
        |p| p.is_dir(),
    )
    .ok_or_else(|| "无法定位当前用户主目录（HOME / USERPROFILE 未设置）".to_owned())
}

fn known_targets_for_home(home: &Path, env_ovr: &ExternalSkillEnvOverrides) -> Vec<ResolvedTargetDef> {
    let codex_root = env_ovr
        .codex_home
        .clone()
        .unwrap_or_else(|| home.join(".codex"));
    let codex_skills_dir = codex_root.join("skills");
    let codex_short = if env_ovr.codex_home.is_some() {
        codex_skills_dir.display().to_string()
    } else {
        "~/.codex/skills".to_owned()
    };

    let claude_root = env_ovr
        .claude_config_dir
        .clone()
        .unwrap_or_else(|| home.join(".claude"));
    let claude_skills_dir = claude_root.join("skills");
    let claude_short = if env_ovr.claude_config_dir.is_some() {
        claude_skills_dir.display().to_string()
    } else {
        "~/.claude/skills".to_owned()
    };

    let grok_root = env_ovr
        .grok_home
        .clone()
        .unwrap_or_else(|| home.join(".grok"));
    let grok_skills_dir = grok_root.join("skills");
    let grok_short = if env_ovr.grok_home.is_some() {
        grok_skills_dir.display().to_string()
    } else {
        "~/.grok/skills".to_owned()
    };

    vec![
        ResolvedTargetDef {
            id: "codex",
            name: "Codex CLI",
            short_path: codex_short,
            detect_paths: vec![codex_root],
            skills_dir: codex_skills_dir,
        },
        ResolvedTargetDef {
            id: "claude",
            name: "Claude Code",
            short_path: claude_short,
            detect_paths: vec![claude_root],
            skills_dir: claude_skills_dir,
        },
        ResolvedTargetDef {
            id: "grok",
            name: "Grok CLI",
            short_path: grok_short,
            detect_paths: vec![grok_root],
            skills_dir: grok_skills_dir,
        },
        ResolvedTargetDef {
            id: "agy",
            name: "Antigravity (AGY)",
            short_path: "~/.gemini/config/skills".to_owned(),
            detect_paths: vec![
                home.join(".gemini").join("config"),
                home.join(".gemini").join("antigravity"),
                home.join(".gemini").join("antigravity-cli"),
            ],
            skills_dir: home.join(".gemini").join("config").join("skills"),
        },
        ResolvedTargetDef {
            id: "pi",
            name: "Pi Coding Agent",
            short_path: "~/.pi/agent/skills".to_owned(),
            detect_paths: vec![home.join(".pi").join("agent"), home.join(".pi")],
            skills_dir: home.join(".pi").join("agent").join("skills"),
        },
        ResolvedTargetDef {
            id: "cursor",
            name: "Cursor",
            short_path: "~/.cursor/skills".to_owned(),
            detect_paths: vec![home.join(".cursor")],
            skills_dir: home.join(".cursor").join("skills"),
        },
        ResolvedTargetDef {
            id: "opencode",
            name: "OpenCode",
            short_path: "~/.config/opencode/skills".to_owned(),
            detect_paths: vec![
                home.join(".config").join("opencode"),
                home.join(".opencode"),
            ],
            skills_dir: home.join(".config").join("opencode").join("skills"),
        },
        ResolvedTargetDef {
            id: "gemini",
            name: "Gemini CLI",
            short_path: "~/.gemini/skills".to_owned(),
            detect_paths: vec![
                home.join(".gemini").join("skills"),
                home.join(".gemini").join("settings.json"),
            ],
            skills_dir: home.join(".gemini").join("skills"),
        },
        ResolvedTargetDef {
            id: "agents",
            name: "通用标准 (~/.agents)",
            short_path: "~/.agents/skills".to_owned(),
            detect_paths: vec![home.join(".agents")],
            skills_dir: home.join(".agents").join("skills"),
        },
    ]
}

fn normalize_target_id(raw: &str) -> &str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "codex" | "codex-cli" | "codex_cli" => "codex",
        "claude" | "claudecode" | "claude-code" | "claude_code" => "claude",
        "grok" | "grok-cli" | "grok_cli" | "gork" => "grok",
        "agy" | "antigravity" | "agy-cli" | "agy_cli" => "agy",
        "pi" | "pi-agent" | "pi_agent" | "pi-coding-agent" => "pi",
        "cursor" => "cursor",
        "opencode" | "open-code" | "open_code" => "opencode",
        "gemini" | "gemini-cli" | "gemini_cli" => "gemini",
        "agents" | "universal" => "agents",
        "all" => "all",
        "detected" => "detected",
        _ => "",
    }
}

fn normalize_markdown_for_hash(raw: &str) -> String {
    let unix = raw.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = unix.trim_end_matches('\n');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}\n")
    }
}

fn sha256_hex(content: &str) -> String {
    let digest = Sha256::digest(content.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn has_yaml_frontmatter(raw: &str) -> bool {
    let trimmed = raw.trim_start_matches('\u{feff}');
    let Some(rest) = trimmed
        .strip_prefix("---\n")
        .or_else(|| trimmed.strip_prefix("---\r\n"))
    else {
        return false;
    };
    rest.lines().any(|line| line.trim() == "---")
}

fn yaml_double_quoted(raw: &str) -> String {
    let cleaned = raw
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\r', " ")
        .replace('\n', " ");
    format!("\"{}\"", cleaned.trim())
}

/// Renders a normalized, standalone `SKILL.md` suitable for Codex / Claude Code / Grok / AGY / Pi.
/// Preserves existing YAML frontmatter when present; synthesizes clean frontmatter otherwise.
pub fn render_exportable_skill_markdown_from_source(
    source: &ExternalSkillSource<'_>,
) -> Result<String, String> {
    validate_id(source.plugin_id).map_err(|e| format!("无效应用/插件 ID: {e}"))?;
    let body = source
        .skill_body
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("`{}` 未包含可导出的 SKILL.md 文档", source.plugin_id))?;

    let rendered = if has_yaml_frontmatter(body) {
        body.to_owned()
    } else {
        let desc = if source.description.trim().is_empty() {
            if source.plugin_name.trim().is_empty() {
                source.plugin_id
            } else {
                source.plugin_name
            }
        } else {
            source.description
        };
        format!(
            "---\nname: {}\ndescription: {}\n---\n\n{}",
            source.plugin_id,
            yaml_double_quoted(desc),
            body
        )
    };
    Ok(normalize_markdown_for_hash(&rendered))
}

pub fn render_exportable_skill_markdown(record: &PluginRecord) -> Result<String, String> {
    render_exportable_skill_markdown_from_source(&ExternalSkillSource::from_record(record))
}

fn format_file_mtime(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(UNIX_EPOCH).ok()?;
    let dt: DateTime<Utc> = DateTime::from_timestamp(dur.as_secs() as i64, dur.subsec_nanos())?;
    Some(dt.to_rfc3339())
}

fn resolve_custom_skills_dir(home: &Path, raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("自定义目录不能为空".to_owned());
    }
    let candidate = if trimmed == "~" {
        home.to_path_buf()
    } else if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        home.join(rest)
    } else {
        PathBuf::from(trimmed)
    };
    if !candidate.is_absolute() {
        return Err("自定义目录必须是绝对路径或以 ~/ 开头".to_owned());
    }
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err("自定义目录不允许包含 `..` 路径跳转".to_owned());
    }
    Ok(candidate)
}

fn atomic_write_skill_file(skill_dir: &Path, file_path: &Path, content: &str) -> Result<(), String> {
    fs::create_dir_all(skill_dir)
        .map_err(|e| format!("创建目录 {} 失败: {e}", skill_dir.display()))?;
    let tmp_path = skill_dir.join(format!(".SKILL.md.tmp.{}", uuid::Uuid::new_v4().simple()));
    if let Err(err) = fs::write(&tmp_path, content) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("写入 {} 失败: {err}", file_path.display()));
    }
    if let Err(rename_err) = fs::rename(&tmp_path, file_path) {
        // Fallback for filesystems where rename over existing file may fail (e.g. Windows edge cases)
        let _ = fs::remove_file(&tmp_path);
        fs::write(file_path, content)
            .map_err(|e| format!("更新 {} 失败: {e} (rename: {rename_err})", file_path.display()))?;
    }
    Ok(())
}

pub fn inspect_external_skill_status(
    record: &PluginRecord,
) -> Result<ExternalSkillStatusResponse, String> {
    inspect_external_skill_status_for_source(&ExternalSkillSource::from_record(record))
}

pub fn inspect_external_skill_status_for_source(
    source: &ExternalSkillSource<'_>,
) -> Result<ExternalSkillStatusResponse, String> {
    let home = user_home_dir()?;
    let env_ovr = ExternalSkillEnvOverrides::from_process_env();
    inspect_external_skill_status_for_source_at_home(&home, &env_ovr, source)
}

pub fn inspect_external_skill_status_at_home(
    home: &Path,
    env_ovr: &ExternalSkillEnvOverrides,
    record: &PluginRecord,
) -> Result<ExternalSkillStatusResponse, String> {
    inspect_external_skill_status_for_source_at_home(
        home,
        env_ovr,
        &ExternalSkillSource::from_record(record),
    )
}

pub fn inspect_external_skill_status_for_source_at_home(
    home: &Path,
    env_ovr: &ExternalSkillEnvOverrides,
    source: &ExternalSkillSource<'_>,
) -> Result<ExternalSkillStatusResponse, String> {
    let id = source.plugin_id;
    validate_id(id).map_err(|e| format!("无效应用/插件 ID: {e}"))?;

    let (has_skill_doc, source_sha256) = match render_exportable_skill_markdown_from_source(source) {
        Ok(rendered) => (true, sha256_hex(&rendered)),
        Err(_) => (false, String::new()),
    };

    let defs = known_targets_for_home(home, env_ovr);
    let mut targets = Vec::with_capacity(defs.len());
    let mut detected_count = 0usize;
    let mut installed_count = 0usize;
    let mut outdated_count = 0usize;

    for def in defs {
        let detected = def.detect_paths.iter().any(|p| p.exists());
        if detected {
            detected_count += 1;
        }
        let skill_file = def.skills_dir.join(id).join("SKILL.md");
        let (installed, state, installed_sha256, installed_updated_at) = if skill_file.is_file() {
            installed_count += 1;
            let raw_disk = fs::read_to_string(&skill_file).unwrap_or_default();
            let norm_disk = normalize_markdown_for_hash(&raw_disk);
            let disk_sha = sha256_hex(&norm_disk);
            let sync_state = if has_skill_doc && disk_sha == source_sha256 {
                ExternalSkillSyncState::UpToDate
            } else {
                outdated_count += 1;
                ExternalSkillSyncState::Outdated
            };
            (true, sync_state, Some(disk_sha), format_file_mtime(&skill_file))
        } else {
            (false, ExternalSkillSyncState::NotInstalled, None, None)
        };

        targets.push(ExternalSkillTargetView {
            id: def.id.to_owned(),
            name: def.name.to_owned(),
            short_path: def.short_path,
            skills_dir: def.skills_dir.to_string_lossy().into_owned(),
            skill_file: skill_file.to_string_lossy().into_owned(),
            detected,
            installed,
            state,
            installed_sha256,
            installed_updated_at,
        });
    }

    Ok(ExternalSkillStatusResponse {
        ok: true,
        plugin_id: id.to_owned(),
        plugin_name: source.plugin_name.to_owned(),
        source_version: source.version.to_owned(),
        source_sha256,
        has_skill_doc,
        detected_count,
        installed_count,
        outdated_count,
        targets,
    })
}

pub fn install_external_skill(
    record: &PluginRecord,
    req: &InstallExternalSkillRequest,
) -> Result<ExternalSkillOpResponse, String> {
    install_external_skill_for_source(&ExternalSkillSource::from_record(record), req)
}

pub fn install_external_skill_for_source(
    source: &ExternalSkillSource<'_>,
    req: &InstallExternalSkillRequest,
) -> Result<ExternalSkillOpResponse, String> {
    let home = user_home_dir()?;
    let env_ovr = ExternalSkillEnvOverrides::from_process_env();
    install_external_skill_for_source_at_home(&home, &env_ovr, source, req)
}

pub fn install_external_skill_at_home(
    home: &Path,
    env_ovr: &ExternalSkillEnvOverrides,
    record: &PluginRecord,
    req: &InstallExternalSkillRequest,
) -> Result<ExternalSkillOpResponse, String> {
    install_external_skill_for_source_at_home(
        home,
        env_ovr,
        &ExternalSkillSource::from_record(record),
        req,
    )
}

pub fn install_external_skill_for_source_at_home(
    home: &Path,
    env_ovr: &ExternalSkillEnvOverrides,
    source: &ExternalSkillSource<'_>,
    req: &InstallExternalSkillRequest,
) -> Result<ExternalSkillOpResponse, String> {
    let id = source.plugin_id;
    let content = render_exportable_skill_markdown_from_source(source)?;
    let source_sha = sha256_hex(&content);
    let defs = known_targets_for_home(home, env_ovr);

    let mut selected: Vec<(String, String, PathBuf)> = Vec::new();
    let push_unique =
        |selected: &mut Vec<(String, String, PathBuf)>, tid: String, name: String, dir: PathBuf| {
            if !selected.iter().any(|(_, _, existing)| existing == &dir) {
                selected.push((tid, name, dir));
            }
        };

    if req.all_detected {
        for def in &defs {
            if def.detect_paths.iter().any(|p| p.exists()) {
                push_unique(
                    &mut selected,
                    def.id.to_owned(),
                    def.name.to_owned(),
                    def.skills_dir.clone(),
                );
            }
        }
    }

    if req.update_installed {
        for def in &defs {
            if def.skills_dir.join(id).join("SKILL.md").is_file() {
                push_unique(
                    &mut selected,
                    def.id.to_owned(),
                    def.name.to_owned(),
                    def.skills_dir.clone(),
                );
            }
        }
    }

    for raw in &req.targets {
        for piece in raw.split(',') {
            let trimmed = piece.trim();
            if trimmed.is_empty() {
                continue;
            }
            let norm = normalize_target_id(trimmed);
            match norm {
                "all" => {
                    for def in &defs {
                        push_unique(
                            &mut selected,
                            def.id.to_owned(),
                            def.name.to_owned(),
                            def.skills_dir.clone(),
                        );
                    }
                }
                "detected" => {
                    for def in &defs {
                        if def.detect_paths.iter().any(|p| p.exists()) {
                            push_unique(
                                &mut selected,
                                def.id.to_owned(),
                                def.name.to_owned(),
                                def.skills_dir.clone(),
                            );
                        }
                    }
                }
                "" => {
                    return Err(format!(
                        "未知目标工具 `{trimmed}`（支持：codex / claude / grok / agy / pi / cursor / opencode / gemini / agents）"
                    ));
                }
                known_id => {
                    if let Some(def) = defs.iter().find(|d| d.id == known_id) {
                        push_unique(
                            &mut selected,
                            def.id.to_owned(),
                            def.name.to_owned(),
                            def.skills_dir.clone(),
                        );
                    }
                }
            }
        }
    }

    if let Some(custom_raw) = req
        .custom_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let custom_dir = resolve_custom_skills_dir(home, custom_raw)?;
        push_unique(
            &mut selected,
            "custom".to_owned(),
            format!("自定义目录 ({})", custom_dir.display()),
            custom_dir,
        );
    }

    if selected.is_empty() {
        return Err(if req.update_installed {
            "当前没有已安装该 Skill 的外部工具需要更新".to_owned()
        } else if req.all_detected {
            "未检测到已安装的外部 AI 工具目录，请单独点击目标工具或指定自定义目录".to_owned()
        } else {
            "请至少选择一个目标工具或指定自定义目录".to_owned()
        });
    }

    let mut results = Vec::with_capacity(selected.len());
    for (target_id, target_name, skills_dir) in selected {
        let skill_dir = skills_dir.join(id);
        let skill_file = skill_dir.join("SKILL.md");
        let action = if skill_file.is_file() {
            let existing = fs::read_to_string(&skill_file).unwrap_or_default();
            let existing_sha = sha256_hex(&normalize_markdown_for_hash(&existing));
            if existing_sha == source_sha {
                "unchanged"
            } else {
                atomic_write_skill_file(&skill_dir, &skill_file, &content)?;
                "updated"
            }
        } else {
            atomic_write_skill_file(&skill_dir, &skill_file, &content)?;
            "installed"
        };
        results.push(ExternalSkillOpItem {
            target_id,
            target_name,
            action: action.to_owned(),
            skill_file: skill_file.to_string_lossy().into_owned(),
        });
    }

    let status = inspect_external_skill_status_for_source_at_home(home, env_ovr, source)?;
    Ok(ExternalSkillOpResponse {
        ok: true,
        plugin_id: id.to_owned(),
        results,
        status,
    })
}

pub fn uninstall_external_skill(
    record: &PluginRecord,
    req: &UninstallExternalSkillRequest,
) -> Result<ExternalSkillOpResponse, String> {
    uninstall_external_skill_for_source(&ExternalSkillSource::from_record(record), req)
}

pub fn uninstall_external_skill_for_source(
    source: &ExternalSkillSource<'_>,
    req: &UninstallExternalSkillRequest,
) -> Result<ExternalSkillOpResponse, String> {
    let home = user_home_dir()?;
    let env_ovr = ExternalSkillEnvOverrides::from_process_env();
    uninstall_external_skill_for_source_at_home(&home, &env_ovr, source, req)
}

pub fn uninstall_external_skill_at_home(
    home: &Path,
    env_ovr: &ExternalSkillEnvOverrides,
    record: &PluginRecord,
    req: &UninstallExternalSkillRequest,
) -> Result<ExternalSkillOpResponse, String> {
    uninstall_external_skill_for_source_at_home(
        home,
        env_ovr,
        &ExternalSkillSource::from_record(record),
        req,
    )
}

pub fn uninstall_external_skill_for_source_at_home(
    home: &Path,
    env_ovr: &ExternalSkillEnvOverrides,
    source: &ExternalSkillSource<'_>,
    req: &UninstallExternalSkillRequest,
) -> Result<ExternalSkillOpResponse, String> {
    let id = source.plugin_id;
    validate_id(id).map_err(|e| format!("无效应用/插件 ID: {e}"))?;
    let defs = known_targets_for_home(home, env_ovr);

    let mut selected: Vec<(String, String, PathBuf)> = Vec::new();
    let push_unique =
        |selected: &mut Vec<(String, String, PathBuf)>, tid: String, name: String, dir: PathBuf| {
            if !selected.iter().any(|(_, _, existing)| existing == &dir) {
                selected.push((tid, name, dir));
            }
        };

    if req.all_installed {
        for def in &defs {
            if def.skills_dir.join(id).join("SKILL.md").is_file() {
                push_unique(
                    &mut selected,
                    def.id.to_owned(),
                    def.name.to_owned(),
                    def.skills_dir.clone(),
                );
            }
        }
    }

    for raw in &req.targets {
        for piece in raw.split(',') {
            let trimmed = piece.trim();
            if trimmed.is_empty() {
                continue;
            }
            let norm = normalize_target_id(trimmed);
            match norm {
                "all" => {
                    for def in &defs {
                        push_unique(
                            &mut selected,
                            def.id.to_owned(),
                            def.name.to_owned(),
                            def.skills_dir.clone(),
                        );
                    }
                }
                "" => {
                    return Err(format!("未知目标工具 `{trimmed}`"));
                }
                known_id => {
                    if let Some(def) = defs.iter().find(|d| d.id == known_id) {
                        push_unique(
                            &mut selected,
                            def.id.to_owned(),
                            def.name.to_owned(),
                            def.skills_dir.clone(),
                        );
                    }
                }
            }
        }
    }

    if let Some(custom_raw) = req
        .custom_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let custom_dir = resolve_custom_skills_dir(home, custom_raw)?;
        push_unique(
            &mut selected,
            "custom".to_owned(),
            format!("自定义目录 ({})", custom_dir.display()),
            custom_dir,
        );
    }

    if selected.is_empty() {
        return Err("请至少选择一个要卸载的目标工具".to_owned());
    }

    let mut results = Vec::with_capacity(selected.len());
    for (target_id, target_name, skills_dir) in selected {
        let skill_dir = skills_dir.join(id);
        let skill_file = skill_dir.join("SKILL.md");
        let action = if skill_file.is_file() {
            fs::remove_file(&skill_file)
                .map_err(|e| format!("删除 {} 失败: {e}", skill_file.display()))?;
            // Only remove parent skill directory if empty so any extra user files stay intact.
            let _ = fs::remove_dir(&skill_dir);
            "uninstalled"
        } else {
            "not_found"
        };
        results.push(ExternalSkillOpItem {
            target_id,
            target_name,
            action: action.to_owned(),
            skill_file: skill_file.to_string_lossy().into_owned(),
        });
    }

    let status = inspect_external_skill_status_for_source_at_home(home, env_ovr, source)?;
    Ok(ExternalSkillOpResponse {
        ok: true,
        plugin_id: id.to_owned(),
        results,
        status,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::protocol::{
        PluginContributes, PluginKind, PluginManifest, PluginRuntimeLocation, PluginStatusSnapshot,
        PluginTone, PLUGIN_PROTOCOL_SCHEMA_VERSION,
    };
    use std::collections::BTreeMap;

    fn sample_record(id: &str, version: &str, skill_body: Option<&str>) -> PluginRecord {
        PluginRecord {
            manifest: PluginManifest {
                schema_version: PLUGIN_PROTOCOL_SCHEMA_VERSION,
                id: id.to_owned(),
                name: "运维工作台".to_owned(),
                version: version.to_owned(),
                kind: PluginKind::App,
                category: "ops".to_owned(),
                icon: "server".to_owned(),
                icon_url: None,
                description: "一体化运维工作台".to_owned(),
                capabilities: vec![],
                credential_id: None,
                removable: true,
                config_schema: vec![],
                origin: "market".to_owned(),
                tools: vec!["read".to_owned(), "bash".to_owned()],
                scripts: vec!["scripts/server.mjs".to_owned()],
                has_skill_doc: skill_body.is_some(),
                has_remote_service: false,
                has_bundled_ui: false,
                has_native_ui: true,
                has_managed_runtime: true,
                runtime_location: PluginRuntimeLocation::default(),
                has_rpc: true,
                has_cli: true,
                cli_entry: None,
                cli_command: Some(format!("astmora app call {id}")),
                declared_mcp_count: 0,
                contributes: PluginContributes::default(),
                storage_root: Some("apps".to_owned()),
                manifest_file: Some("APP.yaml".to_owned()),
            },
            status: PluginStatusSnapshot {
                enabled: true,
                configured: true,
                credential_saved: false,
                connected: true,
                detected: true,
                tone: PluginTone::Online,
                summary: "ok".to_owned(),
                subtitle: None,
                badges: vec![],
                attention_count: 0,
                quick_enable_supported: true,
                external_links: vec![],
                nav_entry: None,
                config_values: BTreeMap::new(),
                runtime: None,
                error: None,
            },
            skill_body: skill_body.map(ToOwned::to_owned),
            html_body: None,
        }
    }

    #[test]
    fn detects_tools_installs_updates_and_uninstalls_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        fs::create_dir_all(home.join(".codex")).unwrap();
        fs::create_dir_all(home.join(".grok")).unwrap();
        fs::create_dir_all(home.join(".gemini").join("config")).unwrap();
        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::create_dir_all(home.join(".pi").join("agent")).unwrap();

        let rec_v1 = sample_record(
            "ops-studio",
            "1.5.0",
            Some("---\nname: ops-studio\ndescription: \"v1\"\n---\n\n# Ops Studio v1\n"),
        );
        let env_ovr = ExternalSkillEnvOverrides::default();

        let status0 = inspect_external_skill_status_at_home(home, &env_ovr, &rec_v1).unwrap();
        assert_eq!(status0.detected_count, 5);
        assert_eq!(status0.installed_count, 0);
        assert_eq!(status0.outdated_count, 0);

        // One-click install to all detected tools
        let inst = install_external_skill_at_home(
            home,
            &env_ovr,
            &rec_v1,
            &InstallExternalSkillRequest {
                all_detected: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(inst.results.len(), 5);
        assert!(inst.results.iter().all(|r| r.action == "installed"));
        assert_eq!(inst.status.installed_count, 5);
        assert_eq!(inst.status.outdated_count, 0);
        assert!(home.join(".codex/skills/ops-studio/SKILL.md").is_file());
        assert!(home.join(".grok/skills/ops-studio/SKILL.md").is_file());
        assert!(home.join(".gemini/config/skills/ops-studio/SKILL.md").is_file());
        assert!(home.join(".claude/skills/ops-studio/SKILL.md").is_file());
        assert!(home.join(".pi/agent/skills/ops-studio/SKILL.md").is_file());
        assert!(!home.join(".cursor/skills/ops-studio/SKILL.md").exists());

        // Re-installing same content reports unchanged
        let rerun = install_external_skill_at_home(
            home,
            &env_ovr,
            &rec_v1,
            &InstallExternalSkillRequest {
                targets: vec!["codex".to_owned(), "gork".to_owned(), "claudecode".to_owned()],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(rerun.results.len(), 3);
        assert!(rerun.results.iter().all(|r| r.action == "unchanged"));

        // Source SKILL.md updates -> all 5 become outdated, then batch update brings them up to date
        let rec_v2 = sample_record(
            "ops-studio",
            "1.6.0",
            Some("---\nname: ops-studio\ndescription: \"v2\"\n---\n\n# Ops Studio v2\n"),
        );
        let status_stale = inspect_external_skill_status_at_home(home, &env_ovr, &rec_v2).unwrap();
        assert_eq!(status_stale.installed_count, 5);
        assert_eq!(status_stale.outdated_count, 5);

        let updated = install_external_skill_at_home(
            home,
            &env_ovr,
            &rec_v2,
            &InstallExternalSkillRequest {
                update_installed: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(updated.results.len(), 5);
        assert!(updated.results.iter().all(|r| r.action == "updated"));
        assert_eq!(updated.status.outdated_count, 0);
        let disk_codex =
            fs::read_to_string(home.join(".codex/skills/ops-studio/SKILL.md")).unwrap();
        assert!(disk_codex.contains("Ops Studio v2"));

        // Uninstall preserves extra user files inside skill dir if present
        fs::write(home.join(".codex/skills/ops-studio/notes.txt"), "keep me").unwrap();
        let uninst = uninstall_external_skill_at_home(
            home,
            &env_ovr,
            &rec_v2,
            &UninstallExternalSkillRequest {
                targets: vec!["codex".to_owned(), "grok".to_owned()],
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(uninst.results.len(), 2);
        assert!(uninst.results.iter().all(|r| r.action == "uninstalled"));
        assert!(!home.join(".codex/skills/ops-studio/SKILL.md").exists());
        assert!(home.join(".codex/skills/ops-studio/notes.txt").is_file());
        assert!(!home.join(".grok/skills/ops-studio").exists());
        assert_eq!(uninst.status.installed_count, 3);
    }

    #[test]
    fn synthesizes_frontmatter_when_missing_and_blocks_custom_dir_traversal() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let rec = sample_record("plain-skill", "0.1.0", Some("# Plain Skill\nRun commands."));
        let rendered = render_exportable_skill_markdown(&rec).unwrap();
        assert!(rendered.starts_with("---\nname: plain-skill\ndescription: \"一体化运维工作台\"\n---\n\n# Plain Skill"));

        let env_ovr = ExternalSkillEnvOverrides::default();
        let err = install_external_skill_at_home(
            home,
            &env_ovr,
            &rec,
            &InstallExternalSkillRequest {
                custom_dir: Some("~/../etc/skills".to_owned()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.contains(".."));

        let custom_ok = install_external_skill_at_home(
            home,
            &env_ovr,
            &rec,
            &InstallExternalSkillRequest {
                custom_dir: Some("~/project/.agents/skills".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(custom_ok.results.len(), 1);
        assert_eq!(custom_ok.results[0].action, "installed");
        assert!(home
            .join("project/.agents/skills/plain-skill/SKILL.md")
            .is_file());
    }

    #[test]
    fn resolves_windows_home_safely_and_normalizes_crlf_without_false_outdated() {
        // 1. On Windows, USERPROFILE wins over POSIX Git-Bash HOME (`/c/Users/...`)
        let resolved = resolve_home_dir_from(
            true,
            None,
            Some(Path::new("/c/Users/Alice")),
            Some(Path::new(r"C:\Users\Alice")),
            None,
            &[],
            |_| false,
        );
        assert_eq!(resolved, Some(PathBuf::from(r"C:\Users\Alice")));

        // 2. When running as Windows LocalSystem service, infer real user home from workspace hint
        let hint = Path::new(r"C:\Users\Maxen\Documents\Astmora");
        let service_resolved = resolve_home_dir_from(
            true,
            None,
            None,
            Some(Path::new(r"C:\Windows\System32\config\systemprofile")),
            None,
            &[hint],
            |p| p == Path::new(r"C:\Users\Maxen"),
        );
        assert_eq!(service_resolved, Some(PathBuf::from(r"C:\Users\Maxen")));

        // 3. CRLF vs LF on disk never triggers a false `outdated` state
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        fs::create_dir_all(home.join(".codex/skills/ops-studio")).unwrap();
        let crlf_body = "---\r\nname: ops-studio\r\ndescription: \"v1\"\r\n---\r\n\r\n# Ops\r\n";
        fs::write(home.join(".codex/skills/ops-studio/SKILL.md"), crlf_body).unwrap();
        let rec = sample_record(
            "ops-studio",
            "1.5.0",
            Some("---\nname: ops-studio\ndescription: \"v1\"\n---\n\n# Ops\n"),
        );
        let status =
            inspect_external_skill_status_at_home(home, &ExternalSkillEnvOverrides::default(), &rec)
                .unwrap();
        let codex = status.targets.iter().find(|t| t.id == "codex").unwrap();
        assert_eq!(codex.state, ExternalSkillSyncState::UpToDate);
        assert_eq!(status.outdated_count, 0);
    }
}
