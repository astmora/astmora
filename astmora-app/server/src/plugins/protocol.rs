use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PLUGIN_PROTOCOL_SCHEMA_VERSION: u32 = 1;
pub const ALLOWED_BRIDGE_SCOPES: &[&str] = &[
    "storage",
    "agents:read",
    "queues:read",
    "queues:write",
    "board:read",
    "events:emit",
];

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
/// Only `http://` and `https://` URLs with a non-empty host are accepted.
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

/// Declarative or resolved sidebar navigation entry for a UI-capable plugin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginNavEntry {
    #[serde(default)]
    pub url: String,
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
    pub category: String,
    pub icon: String,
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
    pub has_bundled_ui: bool,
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
    pub nav_entry: Option<PluginNavEntry>,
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
