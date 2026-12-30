use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use astmora_plugin_spec::{
    infer_plugin_kind, DeclarativeMcpServerSpec, PluginActionSpec, PluginCommandContribution,
    PluginComposerActionContribution, PluginContributes, PluginKind, PluginKindInferenceInput,
    PluginPermissions, PluginRuntimeLocation, PluginRuntimeSpec, PluginSlashCommandContribution,
    PluginStatusBarContribution, PluginWorkbenchPanelContribution, ALLOWED_PLUGIN_ACTION_TYPES,
    ALLOWED_PLUGIN_BRIDGE_SCOPES as ALLOWED_BRIDGE_SCOPES,
};

pub const PLUGIN_PROTOCOL_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginCapability {
    Tools,
    Prompt,
    Guard,
    Channel,
    Ui,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginFieldType {
    Url,
    Secret,
    Text,
    Boolean,
    Select,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginFieldOption {
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginConfigField {
    pub key: String,
    pub label: String,
    pub field_type: PluginFieldType,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<PluginFieldOption>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginTone {
    Online,
    Warning,
    Detected,
    Idle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginBadgeTone {
    Muted,
    Info,
    Warning,
    Success,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginBadge {
    pub label: String,
    #[serde(default = "default_badge_tone")]
    pub tone: PluginBadgeTone,
}

fn default_badge_tone() -> PluginBadgeTone {
    PluginBadgeTone::Muted
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginExternalLink {
    pub label: String,
    pub url: String,
}

fn default_nav_open_mode() -> String {
    "embed".to_owned()
}

fn default_true() -> bool {
    true
}

pub fn normalize_nav_open_mode(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "external" => "external".to_owned(),
        _ => "embed".to_owned(),
    }
}

/// Validates a user- or manifest-supplied navigation URL.
/// Accepts `http://` / `https://` URLs with a non-empty host, as well as safe
/// server-relative managed plugin proxy paths (`/api/plugins/<id>/app...`).
pub fn validate_nav_http_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("外部链接地址不能为空".to_owned());
    }
    if trimmed.len() > 2048 {
        return Err("外部链接地址长度超过 2048 字符上限".to_owned());
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) || trimmed.chars().any(char::is_whitespace) {
        return Err("外部链接地址包含非法控制字符或空白".to_owned());
    }
    if trimmed.starts_with("/api/plugins/")
        && !trimmed.starts_with("//")
        && !trimmed.contains("..")
        && !trimmed.contains('\\')
    {
        return Ok(trimmed.to_owned());
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| format!("外部链接地址格式无效: {e}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(format!(
                "外部链接仅支持 http:// 或 https:// 协议，不支持 `{other}:`"
            ))
        }
    }
    if parsed.host_str().is_none_or(|h| h.trim().is_empty()) {
        return Err("外部链接地址缺少有效主机名".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// Validates a manifest `nav_entry.url` that may either be a concrete URL or a managed
/// runtime template (`${runtime.proxy_url}...` / `${runtime.base_url}...`).
pub fn validate_nav_url_or_runtime_template(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.contains("${runtime.proxy_url}") || trimmed.contains("${runtime.base_url}") {
        if trimmed.len() > 2048
            || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
            || trimmed.chars().any(char::is_whitespace)
            || trimmed.contains("..")
            || trimmed.contains('\\')
        {
            return Err("插件导航模板 URL 含非法字符".to_owned());
        }
        return Ok(trimmed.to_owned());
    }
    validate_nav_http_url(trimmed)
}

/// Validates a relative bundled HTML entry path under a plugin's `ui/` directory.
/// Normalizes `"index.html"` -> `"ui/index.html"` and enforces `.html` / `.htm`.
pub fn validate_html_entry_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("本地 HTML 入口路径不能为空".to_owned());
    }
    if trimmed.len() > 512 {
        return Err("本地 HTML 入口路径长度超过 512 字符上限".to_owned());
    }
    if trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('\\')
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("本地 HTML 入口路径包含非法字符、反斜杠或空白".to_owned());
    }
    let stripped = trimmed.strip_prefix("ui/").unwrap_or(trimmed);
    if stripped.is_empty() {
        return Err("本地 HTML 入口路径不能为空".to_owned());
    }
    let mut parts = Vec::new();
    for seg in stripped.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err("本地 HTML 入口路径不得包含空片段或父目录跳转 `..`".to_owned());
        }
        if !seg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            return Err(format!("本地 HTML 入口路径片段 `{seg}` 含非法字符"));
        }
        parts.push(seg);
    }
    let normalized = format!("ui/{}", parts.join("/"));
    let lower = normalized.to_ascii_lowercase();
    if !lower.ends_with(".html") && !lower.ends_with(".htm") {
        return Err("本地 HTML 入口文件必须为 .html 或 .htm".to_owned());
    }
    Ok(normalized)
}

/// Validates a relative native ESM UI module entry path under a plugin's `ui/` directory.
/// Normalizes `"entry.mjs"` -> `"ui/entry.mjs"` and enforces `.mjs` / `.js`.
pub fn validate_ui_module_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("原生插件模块入口路径不能为空".to_owned());
    }
    if trimmed.len() > 512 {
        return Err("原生插件模块入口路径长度超过 512 字符上限".to_owned());
    }
    if trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('\\')
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("原生插件模块入口路径包含非法字符、反斜杠或空白".to_owned());
    }
    let stripped = trimmed.strip_prefix("ui/").unwrap_or(trimmed);
    if stripped.is_empty() {
        return Err("原生插件模块入口路径不能为空".to_owned());
    }
    let mut parts = Vec::new();
    for seg in stripped.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err("原生插件模块入口路径不得包含空片段或父目录跳转 `..`".to_owned());
        }
        if !seg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            return Err(format!("原生插件模块入口路径片段 `{seg}` 含非法字符"));
        }
        parts.push(seg);
    }
    let normalized = format!("ui/{}", parts.join("/"));
    let lower = normalized.to_ascii_lowercase();
    if !lower.ends_with(".mjs") && !lower.ends_with(".js") {
        return Err("原生插件模块入口文件必须为 .mjs 或 .js".to_owned());
    }
    Ok(normalized)
}

/// Sanitizes and validates declared `window.astmora` bridge permission scopes.
pub fn sanitize_bridge_scopes(raw: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in raw {
        let norm = item.trim().to_ascii_lowercase();
        if norm.is_empty() {
            continue;
        }
        if !ALLOWED_BRIDGE_SCOPES.contains(&norm.as_str()) {
            return Err(format!(
                "不支持的插件桥接权限 `{norm}`（允许：{}）",
                ALLOWED_BRIDGE_SCOPES.join(", ")
            ));
        }
        if seen.insert(norm.clone()) {
            out.push(norm);
        }
    }
    Ok(out)
}

fn clean_contrib_id(raw: &str, max_len: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return None;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn clean_contrib_label(raw: &str, max_chars: usize) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(max_chars)
        .collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

fn resolve_contrib_url(
    raw: &str,
    runtime_base_url: Option<&str>,
    external_base_url: Option<&str>,
    runtime_proxy_url: Option<&str>,
) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut replaced = trimmed.to_owned();
    if replaced.contains("${runtime.proxy_url}") {
        let proxy = runtime_proxy_url?;
        replaced = replaced.replace("${runtime.proxy_url}", proxy.trim_end_matches('/'));
    }
    if replaced.contains("${runtime.base_url}") {
        // Always prefer the host reverse-proxy prefix (`/api/plugins/<id>/app`) for client-facing
        // URLs so stateless remote/P2P clients never receive host-local `127.0.0.1:<port>` URLs.
        let target = runtime_proxy_url.or(runtime_base_url)?;
        replaced = replaced.replace("${runtime.base_url}", target.trim_end_matches('/'));
    }
    if replaced.starts_with("/api/plugins/") {
        return validate_nav_http_url(&replaced).ok();
    }
    if replaced.starts_with('/') && !replaced.starts_with("//") {
        let base = external_base_url.or(runtime_proxy_url).or(runtime_base_url)?;
        let joined = format!("{}{}", base.trim_end_matches('/'), replaced);
        return validate_nav_http_url(&joined).ok();
    }
    validate_nav_http_url(&replaced).ok()
}

fn sanitize_action_spec(
    raw: PluginActionSpec,
    runtime_base_url: Option<&str>,
    external_base_url: Option<&str>,
    runtime_proxy_url: Option<&str>,
) -> Option<PluginActionSpec> {
    let action_type = raw.action_type.trim().to_ascii_lowercase();
    if !ALLOWED_PLUGIN_ACTION_TYPES.contains(&action_type.as_str()) {
        return None;
    }
    let url = raw
        .url
        .as_deref()
        .and_then(|u| resolve_contrib_url(u, runtime_base_url, external_base_url, runtime_proxy_url));
    if action_type == "open_url" && url.is_none() {
        return None;
    }
    let method = raw
        .method
        .as_deref()
        .and_then(|m| clean_contrib_id(m, 96));
    if action_type == "rpc" && method.is_none() {
        return None;
    }
    let prompt = raw.prompt.as_deref().and_then(|p| {
        let s = p.trim();
        (!s.is_empty() && s.len() <= 8192 && !s.contains('\0')).then(|| s.to_owned())
    });
    if action_type == "run_prompt" && prompt.is_none() {
        return None;
    }
    let event_type = raw
        .event_type
        .as_deref()
        .and_then(|e| clean_contrib_id(e, 96));
    let target = raw
        .target
        .as_deref()
        .and_then(|t| clean_contrib_id(t, 96));
    Some(PluginActionSpec {
        action_type,
        target,
        prompt,
        submit: raw.submit,
        event_type,
        method,
        params: raw.params,
        url,
    })
}

/// Sanitizes and resolves declarative `contributes` from any plugin (local or external),
/// enforcing strict URL/path/scope allowlists without any plugin-specific hardcoding.
pub fn sanitize_contributes(
    raw: PluginContributes,
    runtime_base_url: Option<&str>,
    external_base_url: Option<&str>,
    runtime_proxy_url: Option<&str>,
) -> PluginContributes {
    let mut commands = Vec::new();
    let mut seen_cmd = HashSet::new();
    for cmd in raw.commands.into_iter().take(32) {
        let Some(id) = clean_contrib_id(&cmd.id, 64) else {
            continue;
        };
        let Some(title) = clean_contrib_label(&cmd.title, 120) else {
            continue;
        };
        let Some(action) = sanitize_action_spec(
            cmd.action,
            runtime_base_url,
            external_base_url,
            runtime_proxy_url,
        ) else {
            continue;
        };
        if seen_cmd.insert(id.clone()) {
            commands.push(PluginCommandContribution {
                id,
                title,
                category: cmd.category.as_deref().and_then(|s| clean_contrib_label(s, 64)),
                description: cmd
                    .description
                    .as_deref()
                    .and_then(|s| clean_contrib_label(s, 200)),
                icon: cmd.icon.as_deref().and_then(|s| clean_contrib_label(s, 64)),
                shortcut: cmd.shortcut.as_deref().and_then(|s| clean_contrib_label(s, 32)),
                action,
            });
        }
    }

    let mut slash_commands = Vec::new();
    let mut seen_slash = HashSet::new();
    for sc in raw.slash_commands.into_iter().take(16) {
        let name_norm = sc.name.trim().trim_start_matches('/').to_ascii_lowercase();
        if name_norm.is_empty()
            || name_norm.len() > 32
            || !name_norm
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            continue;
        }
        let Some(title) = clean_contrib_label(&sc.title, 120) else {
            continue;
        };
        let Some(action) = sanitize_action_spec(
            sc.action,
            runtime_base_url,
            external_base_url,
            runtime_proxy_url,
        ) else {
            continue;
        };
        if seen_slash.insert(name_norm.clone()) {
            slash_commands.push(PluginSlashCommandContribution {
                name: name_norm,
                title,
                description: clean_contrib_label(&sc.description, 200).unwrap_or_default(),
                arg_hint: sc.arg_hint.as_deref().and_then(|s| clean_contrib_label(s, 64)),
                action,
            });
        }
    }

    let mut workbench_panels = Vec::new();
    let mut seen_panels = HashSet::new();
    for panel in raw.workbench_panels.into_iter().take(8) {
        let Some(id) = clean_contrib_id(&panel.id, 64) else {
            continue;
        };
        let Some(title) = clean_contrib_label(&panel.title, 64) else {
            continue;
        };
        let ui_module = panel
            .ui_module
            .as_deref()
            .and_then(|e| validate_ui_module_path(e).ok());
        let html_entry = panel
            .html_entry
            .as_deref()
            .and_then(|e| validate_html_entry_path(e).ok());
        let url = if ui_module.is_none() && html_entry.is_none() {
            panel.url.as_deref().and_then(|u| {
                resolve_contrib_url(u, runtime_base_url, external_base_url, runtime_proxy_url)
            })
        } else {
            None
        };
        if ui_module.is_none() && html_entry.is_none() && url.is_none() {
            continue;
        }
        let mut scopes = sanitize_bridge_scopes(&panel.bridge_scopes).unwrap_or_default();
        if (ui_module.is_some() || html_entry.is_some()) && scopes.is_empty() {
            scopes.push("storage".to_owned());
        }
        if seen_panels.insert(id.clone()) {
            workbench_panels.push(PluginWorkbenchPanelContribution {
                id,
                title,
                icon: panel
                    .icon
                    .as_deref()
                    .and_then(|s| clean_contrib_label(s, 64)),
                ui_module,
                html_entry,
                url,
                bridge_scopes: scopes,
                default_width: panel.default_width.map(|w| w.clamp(300, 960)),
            });
        }
    }

    let mut status_bar = Vec::new();
    let mut seen_sb = HashSet::new();
    for sb in raw.status_bar.into_iter().take(6) {
        let Some(id) = clean_contrib_id(&sb.id, 64) else {
            continue;
        };
        let Some(label) = clean_contrib_label(&sb.label, 48) else {
            continue;
        };
        let side = match sb.side.trim().to_ascii_lowercase().as_str() {
            "left" => "left".to_owned(),
            _ => "right".to_owned(),
        };
        let tone = sb.tone.as_deref().and_then(|t| {
            let low = t.trim().to_ascii_lowercase();
            matches!(low.as_str(), "default" | "brand" | "ok" | "warn" | "danger").then_some(low)
        });
        if seen_sb.insert(id.clone()) {
            status_bar.push(PluginStatusBarContribution {
                id,
                side,
                priority: sb.priority,
                label,
                title: sb.title.as_deref().and_then(|s| clean_contrib_label(s, 160)),
                badge: sb.badge.as_deref().and_then(|s| clean_contrib_label(s, 24)),
                tone,
                command: sb.command.as_deref().and_then(|c| clean_contrib_id(c, 64)),
            });
        }
    }

    let mut composer_actions = Vec::new();
    let mut seen_ca = HashSet::new();
    for ca in raw.composer_actions.into_iter().take(6) {
        let Some(id) = clean_contrib_id(&ca.id, 64) else {
            continue;
        };
        let Some(label) = clean_contrib_label(&ca.label, 32) else {
            continue;
        };
        let command = ca.command.as_deref().and_then(|c| clean_contrib_id(c, 64));
        let action = ca
            .action
            .and_then(|a| {
                sanitize_action_spec(a, runtime_base_url, external_base_url, runtime_proxy_url)
            });
        if command.is_none() && action.is_none() {
            continue;
        }
        if seen_ca.insert(id.clone()) {
            composer_actions.push(PluginComposerActionContribution {
                id,
                label,
                title: ca.title.as_deref().and_then(|s| clean_contrib_label(s, 160)),
                icon: ca.icon.as_deref().and_then(|s| clean_contrib_label(s, 64)),
                command,
                action,
            });
        }
    }

    PluginContributes {
        commands,
        slash_commands,
        workbench_panels,
        status_bar,
        composer_actions,
    }
}

/// Declarative or resolved sidebar navigation entry for a UI-capable plugin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginNavEntry {
    #[serde(default)]
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_module: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html_entry: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bridge_scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// `"embed"` (workbench inline app view) | `"external"` (system browser).
    #[serde(default = "default_nav_open_mode")]
    pub open_mode: String,
    #[serde(default = "default_true")]
    pub show_in_sidebar: bool,
    /// When true, hides the browser address bar by default for a native app feel.
    #[serde(default = "default_true")]
    pub app_chrome: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub kind: PluginKind,
    pub category: String,
    pub icon: String,
    /// Optional URL to the app's bundled full-color icon asset (`ui/icon.svg` / `ui/icon.png`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    pub description: String,
    pub capabilities: Vec<PluginCapability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    #[serde(default)]
    pub removable: bool,
    #[serde(default)]
    pub config_schema: Vec<PluginConfigField>,
    /// `"builtin"` | `"custom"` | `"market"` | `"external"`
    #[serde(default = "default_origin")]
    pub origin: String,
    /// Declared tools (`allowed-tools` / `required_tools`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// Deterministic helper scripts under `scripts/`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scripts: Vec<String>,
    #[serde(default)]
    pub has_skill_doc: bool,
    #[serde(default)]
    pub has_remote_service: bool,
    #[serde(default)]
    pub has_native_ui: bool,
    #[serde(default)]
    pub has_bundled_ui: bool,
    #[serde(default)]
    pub has_managed_runtime: bool,
    #[serde(default)]
    pub runtime_location: PluginRuntimeLocation,
    #[serde(default)]
    pub has_rpc: bool,
    /// True if operable via `Skill + CLI` (`astmora app call <id> <method>` or `agent.cli`).
    #[serde(default)]
    pub has_cli: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_entry: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_command: Option<String>,
    #[serde(default)]
    pub declared_mcp_count: usize,
    #[serde(default, skip_serializing_if = "PluginContributes::is_empty")]
    pub contributes: PluginContributes,
    /// `"apps"` (`_ai/apps/<id>/`) or `"plugins"` (`_ai/plugins/<id>/`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_root: Option<String>,
    /// `"APP.yaml"` or `"PLUGIN.yaml"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_file: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PluginRuntimeSnapshot {
    pub kind: String,
    /// `"running"` | `"starting"` | `"preparing"` | `"stopped"` | `"error"` | `"on_demand"`
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default)]
    pub rpc_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub restarts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// `"managed"` | `"bundled"` | `"system"` | `"system_legacy"`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_source: Option<String>,
    /// Detected interpreter version (e.g. `"22.14.0"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_version: Option<String>,
    /// Live human-readable status message (e.g. while downloading managed Node.js).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_message: Option<String>,
    /// 0..=100 progress percentage while `state == "preparing"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress_percent: Option<u8>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PluginRpcRequest {
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PluginNetFetchRequest {
    pub url: String,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Option<Value>,
    #[serde(default)]
    pub credential_id: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PluginNetFetchResponse {
    pub status: u16,
    pub ok: bool,
    pub headers: BTreeMap<String, String>,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json: Option<Value>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PluginUpsertCredentialRequest {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub system: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub allowed_hosts: Option<Vec<String>>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub public_fields: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub secrets: Option<BTreeMap<String, String>>,
    #[serde(default = "default_true")]
    pub merge_secrets: bool,
    #[serde(default)]
    pub remove_secret_fields: Vec<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginStatusSnapshot {
    pub enabled: bool,
    pub configured: bool,
    pub credential_saved: bool,
    pub connected: bool,
    pub detected: bool,
    pub tone: PluginTone,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub badges: Vec<PluginBadge>,
    #[serde(default)]
    pub attention_count: usize,
    #[serde(default)]
    pub quick_enable_supported: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_links: Vec<PluginExternalLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nav_entry: Option<PluginNavEntry>,
    /// Non-secret configuration values for form hydration; secrets MUST NEVER appear here.
    #[serde(default)]
    pub config_values: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<PluginRuntimeSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginRecord {
    pub manifest: PluginManifest,
    pub status: PluginStatusSnapshot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html_body: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PluginSummaryStats {
    pub total: usize,
    pub enabled: usize,
    pub online: usize,
    pub attention_total: usize,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UpdatePluginConfigRequest {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub values: BTreeMap<String, Value>,
}

/// Wire manifest format served by Layer-2 external plugin services at
/// `GET /.well-known/astmora-plugin.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExternalServiceManifest {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default = "default_ext_version")]
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<PluginKind>,
    #[serde(default = "default_ext_category")]
    pub category: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub health_url: Option<String>,
    #[serde(default)]
    pub mcp_url: Option<String>,
    #[serde(default)]
    pub auth_type: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<PluginCapability>,
    #[serde(default)]
    pub prompt_hint: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rpc_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nav_entry: Option<PluginNavEntry>,
    #[serde(default, skip_serializing_if = "PluginContributes::is_empty")]
    pub contributes: PluginContributes,
}

fn default_schema_version() -> u32 {
    PLUGIN_PROTOCOL_SCHEMA_VERSION
}

fn default_ext_version() -> String {
    "1.0.0".to_owned()
}

fn default_ext_category() -> String {
    "extension".to_owned()
}

fn default_origin() -> String {
    "external".to_owned()
}

fn default_branch() -> String {
    "main".to_owned()
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpsertSkillPluginRequest {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub kind: Option<PluginKind>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub config_schema: Vec<PluginConfigField>,
    #[serde(default)]
    pub nav_entry: Option<PluginNavEntry>,
    #[serde(default)]
    pub html_body: Option<String>,
    #[serde(default)]
    pub contributes: Option<PluginContributes>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginMarketSource {
    pub id: String,
    pub name: String,
    pub location: String,
    #[serde(default = "default_branch")]
    pub branch: String,
    #[serde(default)]
    pub builtin: bool,
    /// True when `location` is an existing local directory that supports direct publishing.
    #[serde(default)]
    pub writable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<String>,
    /// User-facing, path-free Chinese message (raw git stderr never reaches the UI).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Stable failure class: `not_synced` / `stale_lock` / `network` / `auth` /
    /// `parse` / `config` / `unknown`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_code: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MarketPluginEntry {
    pub id: String,
    pub source_id: String,
    pub source_name: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub kind: PluginKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub category: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub capabilities: Vec<PluginCapability>,
    #[serde(default)]
    pub required_tools: Vec<String>,
    #[serde(default)]
    pub has_config_schema: bool,
    #[serde(default)]
    pub has_adapter: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_sha256: Option<String>,
    #[serde(default)]
    pub trained_target_count: usize,
    #[serde(default)]
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    /// All published versions for this entry, sorted ascending (semver-ish).
    /// Absent when the source registry has no version map (backwards compatible).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_versions: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MarketBlueprintEntry {
    pub id: String,
    pub source_id: String,
    pub source_name: String,
    pub name: String,
    pub version: String,
    pub category: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub requires_plugins: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub installed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginMarketResponse {
    pub sources: Vec<PluginMarketSource>,
    pub plugins: Vec<MarketPluginEntry>,
    pub blueprints: Vec<MarketBlueprintEntry>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct InstallMarketItemRequest {
    #[serde(default)]
    pub source_id: Option<String>,
    pub id: String,
    /// Optional pin to a specific published version (defaults to `latest`).
    /// Used by upgrade / rollback which simply re-install with another version.
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AddMarketSourceRequest {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub location: String,
    #[serde(default)]
    pub branch: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct PublishMarketPluginRequest {
    pub id: String,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PublishMarketPluginResult {
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: PluginKind,
    pub source_id: String,
    pub source_name: String,
    pub tree_sha256: String,
    pub market_path: String,
}
