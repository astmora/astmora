use std::{
    collections::{BTreeMap, HashSet},
    io::Read,
    path::{Path, PathBuf},
};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{
    capability::{
        connect_mcp_server, infer_capability_category, McpServerSpec, McpTransport, SkillDoc,
    },
    config::{ConfigStore, UpsertConfigItem},
    domain::{
        atomic_write_bytes, atomic_write_json, validate_id, CredentialKind, CredentialScope,
        CredentialStore, UpsertCredentialRequest,
    },
    runtime::Runtime,
};

use super::{
    protocol::{
        infer_plugin_kind, normalize_nav_open_mode, sanitize_bridge_scopes, sanitize_contributes,
        validate_html_entry_path, validate_nav_http_url, validate_nav_url_or_runtime_template,
        validate_ui_module_path, DeclarativeMcpServerSpec, PluginBadge, PluginBadgeTone,
        PluginCapability, PluginConfigField, PluginContributes, PluginExternalLink,
        PluginFieldOption, PluginFieldType, PluginKind, PluginKindInferenceInput, PluginManifest,
        PluginNavEntry, PluginPermissions, PluginRecord, PluginRuntimeSnapshot, PluginRuntimeSpec,
        PluginStatusSnapshot, PluginTone, UpdatePluginConfigRequest, UpsertSkillPluginRequest,
        PLUGIN_PROTOCOL_SCHEMA_VERSION,
    },
    supervisor::ManagedPluginLaunch,
};

pub const CONFIG_KEY_DISABLED_PLUGINS_JSON: &str = "ASTMORA_DISABLED_PLUGINS_JSON";
pub const CONFIG_KEY_SKILL_PLUGIN_VALUES_JSON: &str = "ASTMORA_SKILL_PLUGIN_VALUES_JSON";
const RESERVED_SKILL_PLUGIN_IDS: &[&str] = &[
    "all",
    "system",
    "local",
    "wecom-aibot",
    "session-compact",
];
const MAX_SKILL_BODY_BYTES: usize = 256 * 1024;
const MAX_HTML_BODY_BYTES: usize = 1024 * 1024;
const MAX_UI_ASSET_BYTES: usize = 2 * 1024 * 1024;
const MAX_BUNDLED_HTML_BYTES: usize = 4 * 1024 * 1024;
const MAX_NATIVE_MODULE_BYTES: usize = 4 * 1024 * 1024;
const MAX_NATIVE_CSS_BYTES: usize = 512 * 1024;
const MAX_METADATA_FILE_BYTES: usize = 256 * 1024;
const MAX_TOOLS: usize = 64;
const MAX_CONFIG_FIELDS: usize = 32;
const MAX_FREEFORM_VALUES: usize = 64;
const MAX_VALUE_JSON_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, Serialize)]
pub struct BundledPluginUi {
    pub plugin_id: String,
    pub entry: String,
    pub html: String,
    pub sha256: String,
    pub bridge_scopes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NativePluginModule {
    pub plugin_id: String,
    pub version: String,
    pub entry: String,
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub css: Option<String>,
    pub sha256: String,
    #[serde(default)]
    pub bridge_scopes: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SyncNativeModuleRequest {
    pub plugin_id: String,
    #[serde(default)]
    pub version: String,
    pub entry: String,
    pub code: String,
    #[serde(default)]
    pub css: Option<String>,
    pub sha256: String,
    #[serde(default)]
    pub bridge_scopes: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MarketInstalledMeta {
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub source_name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub tree_sha256: Option<String>,
    #[serde(default)]
    pub installed_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct SkillPluginYaml {
    #[serde(default = "default_plugin_yaml_schema")]
    schema_version: u32,
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<PluginKind>,
    #[serde(default)]
    category: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    capabilities: Vec<PluginCapability>,
    #[serde(default)]
    required_tools: Vec<String>,
    #[serde(default)]
    permissions: PluginPermissions,
    #[serde(default)]
    config_schema: Vec<PluginConfigField>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nav_entry: Option<PluginNavEntry>,
    #[serde(default)]
    mcp_servers: Vec<DeclarativeMcpServerSpec>,
    #[serde(default)]
    contributes: PluginContributes,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    runtime: Option<PluginRuntimeSpec>,
}

fn default_plugin_yaml_schema() -> u32 {
    2
}

#[derive(Clone, Debug)]
struct DiscoveredSkillPlugin {
    id: String,
    name: String,
    version: String,
    kind: PluginKind,
    category: String,
    icon: String,
    description: String,
    capabilities: Vec<PluginCapability>,
    config_schema: Vec<PluginConfigField>,
    origin: String,
    removable: bool,
    tools: Vec<String>,
    scripts: Vec<String>,
    body: String,
    has_skill_doc: bool,
    nav_entry: Option<PluginNavEntry>,
    has_native_ui: bool,
    has_bundled_ui: bool,
    mcp_servers: Vec<DeclarativeMcpServerSpec>,
    contributes: PluginContributes,
    runtime_spec: Option<PluginRuntimeSpec>,
    permissions: PluginPermissions,
    market_meta: Option<MarketInstalledMeta>,
    dir_path: Option<PathBuf>,
    plugin_root_dir: Option<PathBuf>,
    storage_root: String,
    manifest_file: String,
    has_icon_file: bool,
    cli_entry: Option<String>,
    cli_command: Option<String>,
}

const APP_ICON_CANDIDATES: &[&str] = &[
    "ui/icon.svg",
    "icon.svg",
    "ui/icon.png",
    "icon.png",
    "ui/icon.webp",
];

fn detect_app_icon_file(dir: &Path) -> Option<&'static str> {
    for rel in APP_ICON_CANDIDATES {
        let p = dir.join(rel);
        if let Ok(meta) = std::fs::symlink_metadata(&p) {
            if !meta.file_type().is_symlink() && meta.is_file() {
                return Some(rel);
            }
        }
    }
    None
}

fn skill_credential_id(plugin_id: &str) -> String {
    format!("plugin-{plugin_id}")
}

fn category_icon(category: &str) -> &'static str {
    match category {
        "office" => "file-text",
        "media" => "film",
        "creative" => "sparkles",
        "data" => "database",
        "engineering" => "code-2",
        "operations" => "activity",
        "life" => "compass",
        "meta" => "cpu",
        _ => "puzzle",
    }
}

fn dedup_clean(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in items {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

fn merge_tools(mut a: Vec<String>, b: &[String]) -> Vec<String> {
    for item in b {
        let t = item.trim();
        if !t.is_empty() && !a.iter().any(|existing| existing == t) {
            a.push(t.to_owned());
        }
    }
    a
}

fn is_non_empty_json_value(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(arr) => !arr.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Bool(_) | Value::Number(_) => true,
    }
}

fn sanitize_nav_entry(raw: PluginNavEntry) -> Result<PluginNavEntry, String> {
    let raw_ui_module = raw
        .ui_module
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw_html_entry = raw
        .html_entry
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let ui_module = match raw_ui_module {
        Some(m) => Some(validate_ui_module_path(m)?),
        None => None,
    };

    let (url, lan_url, html_entry, bridge_scopes, open_mode) =
        if raw_html_entry.is_some() || ui_module.is_some() {
            let clean_html = match raw_html_entry {
                Some(entry) => Some(validate_html_entry_path(entry)?),
                None => None,
            };
            let mut scopes = sanitize_bridge_scopes(&raw.bridge_scopes)?;
            if scopes.is_empty() {
                scopes.push("storage".to_owned());
            }
            let clean_url = if raw.url.trim().is_empty() {
                String::new()
            } else {
                validate_nav_http_url(&raw.url)?
            };
            (clean_url, None, clean_html, scopes, "embed".to_owned())
        } else {
            let url = validate_nav_url_or_runtime_template(&raw.url)?;
            let lan_url = match raw.lan_url.as_deref().map(str::trim) {
                Some(s) if !s.is_empty() => Some(validate_nav_url_or_runtime_template(s)?),
                _ => None,
            };
            let scopes = sanitize_bridge_scopes(&raw.bridge_scopes)?;
            (
                url,
                lan_url,
                None,
                scopes,
                normalize_nav_open_mode(&raw.open_mode),
            )
        };

    let title = raw
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(120).collect::<String>());
    let icon = raw
        .icon
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(512).collect::<String>());
    let accent_color = raw
        .accent_color
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(32).collect::<String>());
    Ok(PluginNavEntry {
        url,
        ui_module,
        html_entry,
        bridge_scopes,
        lan_url,
        title,
        icon,
        open_mode,
        show_in_sidebar: raw.show_in_sidebar,
        app_chrome: raw.app_chrome,
        accent_color,
    })
}

fn build_default_nav_config_schema(nav: &PluginNavEntry) -> Vec<PluginConfigField> {
    let mut fields = Vec::new();
    if nav.html_entry.is_none() && nav.ui_module.is_none() {
        fields.push(PluginConfigField {
            key: "nav_url".to_owned(),
            label: "外部链接地址".to_owned(),
            field_type: PluginFieldType::Url,
            required: true,
            secret: false,
            placeholder: Some("https://example.com".to_owned()),
            help: Some("点击左侧导航栏图标时加载的目标网址".to_owned()),
            default_value: Some(json!(nav.url)),
            options: Vec::new(),
        });
        fields.push(PluginConfigField {
            key: "nav_lan_url".to_owned(),
            label: "内网直连地址（可选）".to_owned(),
            field_type: PluginFieldType::Url,
            required: false,
            secret: false,
            placeholder: Some("http://192.168.1.10:8080".to_owned()),
            help: Some("局域网环境下可自动优先使用内网地址".to_owned()),
            default_value: nav.lan_url.as_ref().map(|s| json!(s)),
            options: Vec::new(),
        });
    }
    fields.push(PluginConfigField {
        key: "nav_title".to_owned(),
        label: "导航显示名称".to_owned(),
        field_type: PluginFieldType::Text,
        required: false,
        secret: false,
        placeholder: Some("留空默认使用插件名称".to_owned()),
        help: None,
        default_value: nav.title.as_ref().map(|s| json!(s)),
        options: Vec::new(),
    });
    fields.push(PluginConfigField {
        key: "nav_icon".to_owned(),
        label: "导航图标（图标名 / Emoji / 图片 URL）".to_owned(),
        field_type: PluginFieldType::Text,
        required: false,
        secret: false,
        placeholder: Some("例如 globe、code、🚀 或 https://.../icon.png".to_owned()),
        help: None,
        default_value: nav.icon.as_ref().map(|s| json!(s)),
        options: Vec::new(),
    });
    fields.push(PluginConfigField {
        key: "nav_show_in_sidebar".to_owned(),
        label: "显示在左侧导航栏".to_owned(),
        field_type: PluginFieldType::Boolean,
        required: false,
        secret: false,
        placeholder: None,
        help: None,
        default_value: Some(json!(nav.show_in_sidebar)),
        options: Vec::new(),
    });
    if nav.html_entry.is_none() {
        fields.push(PluginConfigField {
            key: "nav_open_mode".to_owned(),
            label: "打开方式".to_owned(),
            field_type: PluginFieldType::Select,
            required: false,
            secret: false,
            placeholder: None,
            help: None,
            default_value: Some(json!(normalize_nav_open_mode(&nav.open_mode))),
            options: vec![
                PluginFieldOption {
                    value: "embed".to_owned(),
                    label: "工作台内嵌应用".to_owned(),
                },
                PluginFieldOption {
                    value: "external".to_owned(),
                    label: "外部浏览器打开".to_owned(),
                },
            ],
        });
    }
    fields.push(PluginConfigField {
        key: "nav_app_chrome".to_owned(),
        label: "纯净应用模式（默认隐藏地址栏）".to_owned(),
        field_type: PluginFieldType::Boolean,
        required: false,
        secret: false,
        placeholder: None,
        help: None,
        default_value: Some(json!(nav.app_chrome)),
        options: Vec::new(),
    });
    fields
}

fn merge_nav_config_schema(
    mut existing: Vec<PluginConfigField>,
    nav: &PluginNavEntry,
) -> Vec<PluginConfigField> {
    let mut keys: HashSet<String> = existing.iter().map(|f| f.key.clone()).collect();
    for field in build_default_nav_config_schema(nav) {
        if keys.insert(field.key.clone()) {
            existing.push(field);
        }
    }
    existing
}

fn resolve_nav_entry(
    base: Option<&PluginNavEntry>,
    has_ui_cap: bool,
    config_values: &BTreeMap<String, Value>,
    fallback_name: &str,
    fallback_icon: &str,
    runtime_base_url: Option<&str>,
    runtime_proxy_url: Option<&str>,
) -> Option<PluginNavEntry> {
    let cfg_str = |key: &str| -> Option<String> {
        config_values
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let cfg_bool = |key: &str| -> Option<bool> { config_values.get(key).and_then(Value::as_bool) };

    let ui_module = base
        .and_then(|b| b.ui_module.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| validate_ui_module_path(s).ok());
    let html_entry = base
        .and_then(|b| b.html_entry.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| validate_html_entry_path(s).ok());

    if ui_module.is_some() || html_entry.is_some() {
        let title = cfg_str("nav_title")
            .or_else(|| {
                base.and_then(|b| b.title.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| Some(fallback_name.to_owned()));
        let icon = cfg_str("nav_icon")
            .or_else(|| {
                base.and_then(|b| b.icon.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| {
                let trimmed = fallback_icon.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            });
        let show_in_sidebar = cfg_bool("nav_show_in_sidebar")
            .unwrap_or_else(|| base.map(|b| b.show_in_sidebar).unwrap_or(true));
        let app_chrome = cfg_bool("nav_app_chrome")
            .unwrap_or_else(|| base.map(|b| b.app_chrome).unwrap_or(true));
        let accent_color = base
            .and_then(|b| b.accent_color.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let bridge_scopes = base
            .map(|b| {
                let cleaned = sanitize_bridge_scopes(&b.bridge_scopes).unwrap_or_default();
                if cleaned.is_empty() {
                    vec!["storage".to_owned()]
                } else {
                    cleaned
                }
            })
            .unwrap_or_else(|| vec!["storage".to_owned()]);
        return Some(PluginNavEntry {
            url: String::new(),
            ui_module,
            html_entry,
            bridge_scopes,
            lan_url: None,
            title,
            icon,
            open_mode: "embed".to_owned(),
            show_in_sidebar,
            app_chrome,
            accent_color,
        });
    }

    if base.is_none() && !has_ui_cap && cfg_str("nav_url").is_none() {
        return None;
    }

    let raw_url = cfg_str("nav_url")
        .or_else(|| {
            base.map(|b| b.url.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| if has_ui_cap { cfg_str("url") } else { None })?;

    let expand_runtime_nav = |raw: &str| -> Option<String> {
        let mut s = raw.trim().to_owned();
        if s.contains("${runtime.proxy_url}") {
            let proxy = runtime_proxy_url?;
            s = s.replace("${runtime.proxy_url}", proxy.trim_end_matches('/'));
        }
        if s.contains("${runtime.base_url}") {
            // Prefer the host reverse-proxy prefix (`/api/plugins/<id>/app`) so stateless
            // remote/P2P clients always reach the managed service on the host instead of
            // their own `127.0.0.1` loopback.
            let target = runtime_proxy_url.or(runtime_base_url)?;
            s = s.replace("${runtime.base_url}", target.trim_end_matches('/'));
        }
        validate_nav_http_url(&s).ok()
    };

    let url = expand_runtime_nav(&raw_url)?;
    let lan_url = cfg_str("nav_lan_url")
        .or_else(|| {
            base.and_then(|b| b.lan_url.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .and_then(|u| expand_runtime_nav(&u));

    let title = cfg_str("nav_title")
        .or_else(|| {
            base.and_then(|b| b.title.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .or_else(|| Some(fallback_name.to_owned()));

    let icon = cfg_str("nav_icon")
        .or_else(|| {
            base.and_then(|b| b.icon.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .or_else(|| {
            if base.is_some() {
                None
            } else {
                let trimmed = fallback_icon.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            }
        });

    let open_mode = cfg_str("nav_open_mode")
        .map(|s| normalize_nav_open_mode(&s))
        .unwrap_or_else(|| {
            base.map(|b| normalize_nav_open_mode(&b.open_mode))
                .unwrap_or_else(|| "embed".to_owned())
        });

    let show_in_sidebar = cfg_bool("nav_show_in_sidebar")
        .unwrap_or_else(|| base.map(|b| b.show_in_sidebar).unwrap_or(true));

    let app_chrome = cfg_bool("nav_app_chrome")
        .unwrap_or_else(|| base.map(|b| b.app_chrome).unwrap_or(true));

    let accent_color = base
        .and_then(|b| b.accent_color.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Some(PluginNavEntry {
        url,
        ui_module: None,
        html_entry: None,
        bridge_scopes: Vec::new(),
        lan_url,
        title,
        icon,
        open_mode,
        show_in_sidebar,
        app_chrome,
        accent_color,
    })
}

fn validate_text_field(
    label: &str,
    value: &str,
    max_chars: usize,
    forbid_whitespace: bool,
) -> Result<(), String> {
    if value.chars().count() > max_chars {
        return Err(format!("{label}长度超过 {max_chars} 字符上限"));
    }
    if value.chars().any(char::is_control) {
        return Err(format!("{label}包含非法控制字符"));
    }
    if forbid_whitespace && value.chars().any(char::is_whitespace) {
        return Err(format!("{label}不允许包含空白字符"));
    }
    Ok(())
}

fn validate_config_schema(fields: &[PluginConfigField]) -> Result<(), String> {
    if fields.len() > MAX_CONFIG_FIELDS {
        return Err(format!("配置字段数量超过 {MAX_CONFIG_FIELDS} 上限"));
    }
    let mut seen: HashSet<String> = HashSet::new();
    for field in fields {
        let key = field.key.as_str();
        if key.is_empty() || key.chars().count() > 64 {
            return Err(format!("配置字段 key `{key}` 非法"));
        }
        let mut chars = key.chars();
        let first = chars.next().unwrap_or_default();
        if !first.is_ascii_alphanumeric() {
            return Err(format!("配置字段 key `{key}` 必须以字母或数字开头"));
        }
        if !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(format!("配置字段 key `{key}` 含非法字符"));
        }
        if !seen.insert(key.to_ascii_lowercase()) {
            return Err(format!("配置字段 key `{key}` 重复"));
        }
        if field.label.chars().count() > 128 || field.label.chars().any(char::is_control) {
            return Err(format!("配置字段 `{key}` 的标签非法"));
        }
    }
    Ok(())
}

/// 仅读取普通文件（拒绝符号链接/目录），并强制 `max_bytes` 上限。
fn read_bounded_regular_file(path: &Path, max_bytes: usize) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() > max_bytes as u64 {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(max_bytes as u64 + 1).read_to_end(&mut buf).ok()?;
    if buf.len() > max_bytes {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn read_bounded_regular_bytes(path: &Path, max_bytes: usize) -> Result<Vec<u8>, String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("无法读取文件 `{}`: {e}", path.display()))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err("插件 UI 资源不能为符号链接或目录".to_owned());
    }
    if meta.len() > max_bytes as u64 {
        return Err(format!("插件 UI 资源体积超过 {max_bytes} 字节上限"));
    }
    let file = std::fs::File::open(path).map_err(|e| format!("打开插件 UI 资源失败: {e}"))?;
    let mut buf = Vec::new();
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取插件 UI 资源失败: {e}"))?;
    if buf.len() > max_bytes {
        return Err(format!("插件 UI 资源体积超过 {max_bytes} 字节上限"));
    }
    Ok(buf)
}

fn is_regular_non_symlink_ui_subpath(plugin_dir: &Path, clean_rel_under_ui: &str, max_bytes: u64) -> bool {
    let ui_dir = plugin_dir.join("ui");
    let Ok(ui_meta) = std::fs::symlink_metadata(&ui_dir) else {
        return false;
    };
    if ui_meta.file_type().is_symlink() || !ui_meta.is_dir() {
        return false;
    }
    let Ok(canon_ui) = std::fs::canonicalize(&ui_dir) else {
        return false;
    };
    let stripped = clean_rel_under_ui.strip_prefix("ui/").unwrap_or(clean_rel_under_ui);
    let mut cur = plugin_dir.join("ui");
    let parts: Vec<&str> = stripped.split('/').collect();
    if parts.is_empty() {
        return false;
    }
    for seg in &parts[..parts.len() - 1] {
        cur = cur.join(seg);
        let Ok(m) = std::fs::symlink_metadata(&cur) else {
            return false;
        };
        if m.file_type().is_symlink() || !m.is_dir() {
            return false;
        }
    }
    let target = cur.join(parts[parts.len() - 1]);
    let Ok(meta) = std::fs::symlink_metadata(&target) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > max_bytes {
        return false;
    }
    std::fs::canonicalize(&target).is_ok_and(|c| c.starts_with(&canon_ui))
}

fn is_regular_non_symlink_ui_file(plugin_dir: &Path, rel_entry: &str) -> bool {
    let Ok(clean) = validate_html_entry_path(rel_entry) else {
        return false;
    };
    is_regular_non_symlink_ui_subpath(plugin_dir, &clean, MAX_HTML_BODY_BYTES as u64)
}

fn is_regular_non_symlink_ui_module(plugin_dir: &Path, rel_entry: &str) -> bool {
    let Ok(clean) = validate_ui_module_path(rel_entry) else {
        return false;
    };
    is_regular_non_symlink_ui_subpath(plugin_dir, &clean, MAX_NATIVE_MODULE_BYTES as u64)
}

fn detect_native_ui_module(
    plugin_dir: &Path,
    declared_nav: Option<&PluginNavEntry>,
) -> Option<String> {
    if let Some(raw) = declared_nav
        .and_then(|n| n.ui_module.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Ok(norm) = validate_ui_module_path(raw) {
            if is_regular_non_symlink_ui_module(plugin_dir, &norm) {
                return Some(norm);
            }
        }
    }
    if declared_nav.is_some_and(|n| !n.url.trim().is_empty()) {
        return None;
    }
    if is_regular_non_symlink_ui_module(plugin_dir, "ui/entry.mjs") {
        return Some("ui/entry.mjs".to_owned());
    }
    None
}

fn merge_native_module_nav_entry(
    existing: Option<PluginNavEntry>,
    module_entry: &str,
    fallback_name: &str,
    fallback_icon: &str,
) -> PluginNavEntry {
    let mut base = existing.unwrap_or(PluginNavEntry {
        url: String::new(),
        ui_module: Some(module_entry.to_owned()),
        html_entry: None,
        bridge_scopes: vec!["storage".to_owned()],
        lan_url: None,
        title: Some(fallback_name.to_owned()),
        icon: (!fallback_icon.trim().is_empty()).then(|| fallback_icon.trim().to_owned()),
        open_mode: "embed".to_owned(),
        show_in_sidebar: true,
        app_chrome: true,
        accent_color: None,
    });
    base.ui_module = Some(module_entry.to_owned());
    base.open_mode = "embed".to_owned();
    let scopes = sanitize_bridge_scopes(&base.bridge_scopes).unwrap_or_default();
    base.bridge_scopes = if scopes.is_empty() {
        vec!["storage".to_owned()]
    } else {
        scopes
    };
    if base.title.as_deref().is_none_or(|s| s.trim().is_empty()) {
        base.title = Some(fallback_name.to_owned());
    }
    base
}

fn detect_bundled_ui_entry(
    plugin_dir: &Path,
    declared_nav: Option<&PluginNavEntry>,
) -> Option<String> {
    if let Some(raw) = declared_nav
        .and_then(|n| n.html_entry.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Ok(norm) = validate_html_entry_path(raw) {
            if is_regular_non_symlink_ui_file(plugin_dir, &norm) {
                return Some(norm);
            }
        }
    }
    // If the plugin explicitly declared a `nav_entry.url` (e.g. `${runtime.proxy_url}/?embed=1`
    // served by its own managed `http_service`) without `html_entry`, respect URL mode and do
    // not hijack `ui/index.html` into a static srcdoc sandbox.
    if declared_nav.is_some_and(|n| !n.url.trim().is_empty()) {
        return None;
    }
    if is_regular_non_symlink_ui_file(plugin_dir, "ui/index.html") {
        return Some("ui/index.html".to_owned());
    }
    None
}

fn merge_bundled_nav_entry(
    existing: Option<PluginNavEntry>,
    entry: &str,
    fallback_name: &str,
    fallback_icon: &str,
) -> PluginNavEntry {
    let mut base = existing.unwrap_or(PluginNavEntry {
        url: String::new(),
        ui_module: None,
        html_entry: Some(entry.to_owned()),
        bridge_scopes: vec!["storage".to_owned()],
        lan_url: None,
        title: Some(fallback_name.to_owned()),
        icon: (!fallback_icon.trim().is_empty()).then(|| fallback_icon.trim().to_owned()),
        open_mode: "embed".to_owned(),
        show_in_sidebar: true,
        app_chrome: true,
        accent_color: None,
    });
    base.html_entry = Some(entry.to_owned());
    base.open_mode = "embed".to_owned();
    let scopes = sanitize_bridge_scopes(&base.bridge_scopes).unwrap_or_default();
    base.bridge_scopes = if scopes.is_empty() {
        vec!["storage".to_owned()]
    } else {
        scopes
    };
    if base.title.as_deref().is_none_or(|s| s.trim().is_empty()) {
        base.title = Some(fallback_name.to_owned());
    }
    base
}

fn normalize_ui_asset_rel_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return Err("UI 资源路径为空或超过长度上限".to_owned());
    }
    if trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('\\')
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("UI 资源路径包含非法字符".to_owned());
    }
    let stripped = trimmed.strip_prefix("ui/").unwrap_or(trimmed);
    if stripped.is_empty() {
        return Err("UI 资源路径不能为空".to_owned());
    }
    let mut parts = Vec::new();
    for seg in stripped.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err("UI 资源路径包含非法段".to_owned());
        }
        if !seg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            return Err(format!("UI 资源路径片段 `{seg}` 含非法字符"));
        }
        parts.push(seg);
    }
    let ext = parts
        .last()
        .and_then(|n| n.rsplit_once('.'))
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(
        ext.as_str(),
        "html"
            | "htm"
            | "css"
            | "js"
            | "mjs"
            | "json"
            | "svg"
            | "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "gif"
            | "woff2"
            | "txt"
    ) {
        return Err(format!("不支持的 UI 资源扩展名 `.{ext}`"));
    }
    Ok(parts.join("/"))
}

fn guess_ui_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("woff2") => "font/woff2",
        _ => "text/plain; charset=utf-8",
    }
}

fn resolve_local_ui_ref(entry_rel: &str, raw_ref: &str) -> Option<String> {
    let trimmed = raw_ref.trim();
    if trimmed.is_empty() {
        return None;
    }
    let no_frag = trimmed.split(['?', '#']).next().unwrap_or("").trim();
    if no_frag.is_empty() {
        return None;
    }
    let lower = no_frag.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("//")
        || lower.starts_with("data:")
        || lower.starts_with("blob:")
        || lower.starts_with("mailto:")
        || no_frag.starts_with('/')
        || no_frag.contains('\\')
    {
        return None;
    }
    let entry_under_ui = entry_rel.strip_prefix("ui/").unwrap_or(entry_rel);
    let mut stack: Vec<&str> = match entry_under_ui.rsplit_once('/') {
        Some((dir, _)) if !dir.is_empty() => dir.split('/').collect(),
        _ => Vec::new(),
    };
    for seg in no_frag.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            stack.pop()?;
            continue;
        }
        stack.push(seg);
    }
    if stack.is_empty() {
        return None;
    }
    Some(stack.join("/"))
}

fn extract_html_attr(attrs: &str, attr_name: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let mut search_from = 0;
    while let Some(idx) = lower[search_from..].find(attr_name) {
        let abs = search_from + idx;
        let prev_ok = abs == 0 || attrs.as_bytes()[abs - 1].is_ascii_whitespace();
        let after_name = abs + attr_name.len();
        if prev_ok && after_name < attrs.len() {
            let rest = attrs[after_name..].trim_start();
            if let Some(after_eq) = rest.strip_prefix('=') {
                let val_part = after_eq.trim_start();
                if let Some(q) = val_part.chars().next().filter(|c| *c == '"' || *c == '\'') {
                    if let Some(end_q) = val_part[1..].find(q) {
                        return Some(val_part[1..1 + end_q].to_owned());
                    }
                } else {
                    let end = val_part
                        .find(|c: char| c.is_ascii_whitespace() || c == '>')
                        .unwrap_or(val_part.len());
                    if end > 0 {
                        return Some(val_part[..end].to_owned());
                    }
                }
            }
        }
        search_from = abs + attr_name.len();
    }
    None
}

fn escape_closing_tag_ci(input: &str, closing_prefix: &str, replacement: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let needle = closing_prefix.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    while let Some(pos) = lower[cursor..].find(&needle) {
        let abs = cursor + pos;
        out.push_str(&input[cursor..abs]);
        out.push_str(replacement);
        cursor = abs + needle.len();
    }
    out.push_str(&input[cursor..]);
    out
}

fn inline_local_ui_assets<F>(html: &str, entry_rel: &str, read_asset: F) -> Result<String, String>
where
    F: Fn(&str) -> Result<Vec<u8>, String>,
{
    let mut pass1 = String::with_capacity(html.len());
    let lower1 = html.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(start_rel) = lower1[pos..].find("<link") {
        let start = pos + start_rel;
        let next_ch = html.as_bytes().get(start + 5).copied();
        if next_ch.is_some_and(|b| !b.is_ascii_whitespace() && b != b'>') {
            pass1.push_str(&html[pos..start + 5]);
            pos = start + 5;
            continue;
        }
        let Some(end_rel) = html[start..].find('>') else {
            break;
        };
        let end = start + end_rel + 1;
        let tag = &html[start..end];
        let attrs = &tag[5..tag.len() - 1];
        let is_stylesheet = extract_html_attr(attrs, "rel")
            .is_some_and(|r| r.split_whitespace().any(|t| t.eq_ignore_ascii_case("stylesheet")));
        let local_css = if is_stylesheet {
            extract_html_attr(attrs, "href")
                .and_then(|h| resolve_local_ui_ref(entry_rel, &h))
                .filter(|rel| rel.to_ascii_lowercase().ends_with(".css"))
        } else {
            None
        };
        if let Some(rel_path) = local_css {
            pass1.push_str(&html[pos..start]);
            if let Ok(bytes) = read_asset(&rel_path) {
                if let Ok(css_text) = String::from_utf8(bytes) {
                    let safe_css = escape_closing_tag_ci(&css_text, "</style", "<\\/style");
                    pass1.push_str("<style>\n");
                    pass1.push_str(&safe_css);
                    pass1.push_str("\n</style>");
                } else {
                    pass1.push_str(tag);
                }
            } else {
                pass1.push_str(tag);
            }
        } else {
            pass1.push_str(&html[pos..end]);
        }
        pos = end;
        if pass1.len() > MAX_BUNDLED_HTML_BYTES {
            return Err("内联打包后插件 HTML 体积超过 4 MB 上限".to_owned());
        }
    }
    pass1.push_str(&html[pos..]);

    let mut pass2 = String::with_capacity(pass1.len());
    let lower2 = pass1.to_ascii_lowercase();
    let mut cursor = 0;
    while let Some(start_rel) = lower2[cursor..].find("<script") {
        let start = cursor + start_rel;
        let next_ch = pass1.as_bytes().get(start + 7).copied();
        if next_ch.is_some_and(|b| !b.is_ascii_whitespace() && b != b'>') {
            pass2.push_str(&pass1[cursor..start + 7]);
            cursor = start + 7;
            continue;
        }
        let Some(open_end_rel) = pass1[start..].find('>') else {
            break;
        };
        let open_end = start + open_end_rel + 1;
        let attrs = &pass1[start + 7..open_end - 1];
        let Some(close_rel) = lower2[open_end..].find("</script>") else {
            pass2.push_str(&pass1[cursor..open_end]);
            cursor = open_end;
            continue;
        };
        let body_slice = &pass1[open_end..open_end + close_rel];
        let close_end = open_end + close_rel + "</script>".len();

        let local_js = if body_slice.trim().is_empty() {
            extract_html_attr(attrs, "src")
                .and_then(|s| resolve_local_ui_ref(entry_rel, &s))
                .filter(|rel| {
                    let low = rel.to_ascii_lowercase();
                    low.ends_with(".js") || low.ends_with(".mjs")
                })
        } else {
            None
        };

        if let Some(rel_path) = local_js {
            pass2.push_str(&pass1[cursor..start]);
            if let Ok(bytes) = read_asset(&rel_path) {
                if let Ok(js_text) = String::from_utf8(bytes) {
                    let safe_js = escape_closing_tag_ci(&js_text, "</script", "<\\/script");
                    let is_module = extract_html_attr(attrs, "type")
                        .is_some_and(|t| t.eq_ignore_ascii_case("module"));
                    if is_module {
                        pass2.push_str("<script type=\"module\">\n");
                    } else {
                        pass2.push_str("<script>\n");
                    }
                    pass2.push_str(&safe_js);
                    pass2.push_str("\n</script>");
                } else {
                    pass2.push_str(&pass1[start..close_end]);
                }
            } else {
                pass2.push_str(&pass1[start..close_end]);
            }
        } else {
            pass2.push_str(&pass1[cursor..close_end]);
        }
        cursor = close_end;
        if pass2.len() > MAX_BUNDLED_HTML_BYTES {
            return Err("内联打包后插件 HTML 体积超过 4 MB 上限".to_owned());
        }
    }
    pass2.push_str(&pass1[cursor..]);
    if pass2.len() > MAX_BUNDLED_HTML_BYTES {
        return Err("内联打包后插件 HTML 体积超过 4 MB 上限".to_owned());
    }
    Ok(pass2)
}

/// 校验待删除目录必须是 `plugins_dir` 的直接子目录，且自身不是符号链接。
fn validate_removable_plugin_dir(plugins_dir: &Path, dir: &Path) -> Result<PathBuf, String> {
    let meta = std::fs::symlink_metadata(dir)
        .map_err(|e| format!("无法读取插件目录 `{}`: {e}", dir.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("插件目录 `{}` 是符号链接，拒绝删除", dir.display()));
    }
    if !meta.is_dir() {
        return Err(format!("插件目录 `{}` 不是目录，拒绝删除", dir.display()));
    }
    let canon_plugins = std::fs::canonicalize(plugins_dir)
        .map_err(|e| format!("无法规范化插件根目录 `{}`: {e}", plugins_dir.display()))?;
    let canon_dir = std::fs::canonicalize(dir)
        .map_err(|e| format!("无法规范化插件目录 `{}`: {e}", dir.display()))?;
    if canon_dir == canon_plugins {
        return Err("拒绝删除插件根目录".to_owned());
    }
    if canon_dir.parent() != Some(canon_plugins.as_path()) {
        return Err(format!(
            "插件目录 `{}` 不在插件根目录的直接子级下，拒绝删除",
            dir.display()
        ));
    }
    Ok(canon_dir)
}

fn to_env_ident(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

fn pick_credential_base_url(public_fields: &BTreeMap<String, String>) -> Option<String> {
    public_fields.iter().find_map(|(key, value)| {
        if !key.to_ascii_lowercase().contains("url") {
            return None;
        }
        if value.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return None;
        }
        let lower = value.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            Some(value.clone())
        } else {
            None
        }
    })
}

#[derive(Serialize)]
struct SkillFrontmatter<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
    #[serde(rename = "allowed-tools", skip_serializing_if = "Option::is_none")]
    allowed_tools: Option<String>,
}

fn render_skill_md(name: &str, description: &str, tools: &[String], body: &str) -> String {
    let trimmed_desc = description.trim();
    let fm = SkillFrontmatter {
        name,
        description: (!trimmed_desc.is_empty()).then_some(trimmed_desc),
        allowed_tools: (!tools.is_empty()).then(|| tools.join(", ")),
    };
    let serialized = serde_yaml_ng::to_string(&fm).unwrap_or_else(|_| format!("name: {name}\n"));
    let yaml = serialized.strip_prefix("---\n").unwrap_or(&serialized);
    let mut out = String::with_capacity(yaml.len() + body.len() + 16);
    out.push_str("---\n");
    out.push_str(yaml);
    if !yaml.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("---\n\n");
    let trimmed_body = body.trim();
    if !trimmed_body.is_empty() {
        out.push_str(trimmed_body);
        out.push('\n');
    }
    out
}

#[derive(Clone)]
pub struct SkillPluginManager {
    credentials: CredentialStore,
    config: ConfigStore,
    runtime: Runtime,
}

impl SkillPluginManager {
    pub fn new(credentials: CredentialStore, config: ConfigStore, runtime: Runtime) -> Self {
        let mgr = Self {
            credentials,
            config,
            runtime,
        };
        let disabled = mgr.load_disabled_set();
        mgr.runtime.set_disabled_plugins(disabled);
        mgr
    }

    fn load_disabled_set(&self) -> HashSet<String> {
        let Ok((views, _)) = self.config.list_views(None) else {
            return HashSet::new();
        };
        let Some(item) = views
            .into_iter()
            .find(|v| v.key == CONFIG_KEY_DISABLED_PLUGINS_JSON)
        else {
            return HashSet::new();
        };
        if !item.enabled || item.value.trim().is_empty() {
            return HashSet::new();
        }
        serde_json::from_str::<Vec<String>>(&item.value)
            .map(|items| {
                items
                    .into_iter()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn save_disabled_set(&self, set: &HashSet<String>) -> Result<(), String> {
        let mut sorted: Vec<String> = set.iter().cloned().collect();
        sorted.sort();
        let json_str =
            serde_json::to_string(&sorted).map_err(|e| format!("序列化停用插件列表失败: {e}"))?;
        self.config
            .upsert_item(UpsertConfigItem {
                key: CONFIG_KEY_DISABLED_PLUGINS_JSON.to_owned(),
                value: json_str,
                category: Some("runtime".to_owned()),
                description: Some("已停用的 Skill 插件 ID 列表（不注入智能体上下文）".to_owned()),
                is_secret: Some(false),
                inject_env: Some(false),
                enabled: Some(true),
                preserve_secret_if_empty: false,
            })
            .map_err(|e| format!("保存停用插件配置失败: {e}"))?;
        self.runtime.set_disabled_plugins(set.clone());
        Ok(())
    }

    fn load_values_map(&self) -> BTreeMap<String, BTreeMap<String, Value>> {
        let Ok((views, _)) = self.config.list_views(None) else {
            return BTreeMap::new();
        };
        let Some(item) = views
            .into_iter()
            .find(|v| v.key == CONFIG_KEY_SKILL_PLUGIN_VALUES_JSON)
        else {
            return BTreeMap::new();
        };
        if !item.enabled || item.value.trim().is_empty() {
            return BTreeMap::new();
        }
        serde_json::from_str(&item.value).unwrap_or_default()
    }

    fn save_values_map(
        &self,
        map: &BTreeMap<String, BTreeMap<String, Value>>,
    ) -> Result<(), String> {
        let json_str =
            serde_json::to_string(map).map_err(|e| format!("序列化插件参数失败: {e}"))?;
        self.config
            .upsert_item(UpsertConfigItem {
                key: CONFIG_KEY_SKILL_PLUGIN_VALUES_JSON.to_owned(),
                value: json_str,
                category: Some("runtime".to_owned()),
                description: Some("Skill 插件的非敏感配置参数".to_owned()),
                is_secret: Some(false),
                inject_env: Some(false),
                enabled: Some(true),
                preserve_secret_if_empty: false,
            })
            .map_err(|e| format!("保存插件参数失败: {e}"))?;
        Ok(())
    }

    fn discover_from_skill_doc(
        &self,
        doc: SkillDoc,
        is_plugin_dir: bool,
        fallback_category: Option<&str>,
        fallback_version: Option<&str>,
    ) -> DiscoveredSkillPlugin {
        let caps = self.runtime.capabilities();
        let dir_path = Path::new(&doc.source_path).parent().map(Path::to_path_buf);
        let in_primary_root = dir_path
            .as_ref()
            .is_some_and(|p| p.starts_with(caps.root()));

        let plugin_yaml: Option<SkillPluginYaml> = dir_path.as_ref().and_then(|dir| {
            let p = dir.join("PLUGIN.yaml");
            let raw = read_bounded_regular_file(&p, MAX_METADATA_FILE_BYTES)?;
            serde_yaml_ng::from_str(&raw).ok()
        });
        let market_meta: Option<MarketInstalledMeta> = dir_path.as_ref().and_then(|dir| {
            let p = dir.join(".market-meta.json");
            let raw = read_bounded_regular_file(&p, MAX_METADATA_FILE_BYTES)?;
            serde_json::from_str(&raw).ok()
        });

        let origin = if market_meta.is_some() {
            "market".to_owned()
        } else if in_primary_root && is_plugin_dir {
            "custom".to_owned()
        } else {
            "builtin".to_owned()
        };
        let removable = origin == "market" || origin == "custom";

        let yaml_name = plugin_yaml
            .as_ref()
            .map(|y| y.name.trim().to_owned())
            .filter(|s| !s.is_empty());
        let name = yaml_name.unwrap_or_else(|| {
            if doc.name.trim().is_empty() {
                doc.id.clone()
            } else {
                doc.name.trim().to_owned()
            }
        });

        let description = plugin_yaml
            .as_ref()
            .map(|y| y.description.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| doc.description.trim().to_owned());

        let category = plugin_yaml
            .as_ref()
            .map(|y| y.category.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                fallback_category
                    .map(str::to_owned)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| infer_capability_category(&doc.id, &name, &description));

        let version = plugin_yaml
            .as_ref()
            .map(|y| y.version.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                fallback_version
                    .map(str::to_owned)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "1.0.0".to_owned());

        let icon = plugin_yaml
            .as_ref()
            .and_then(|y| y.icon.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| category_icon(&category).to_owned());

        let tools = match &plugin_yaml {
            Some(y) if !y.required_tools.is_empty() => {
                merge_tools(doc.tools.clone(), &y.required_tools)
            }
            _ => doc.tools.clone(),
        };

        let mut capabilities = plugin_yaml
            .as_ref()
            .map(|y| y.capabilities.clone())
            .unwrap_or_default();
        if capabilities.is_empty() {
            capabilities.push(PluginCapability::Prompt);
            if !tools.is_empty() || !doc.scripts.is_empty() {
                capabilities.push(PluginCapability::Tools);
            }
        } else if !capabilities.contains(&PluginCapability::Prompt) {
            capabilities.push(PluginCapability::Prompt);
        }

        let mut nav_entry = plugin_yaml.as_ref().and_then(|y| y.nav_entry.clone());
        let bundled_entry = dir_path
            .as_deref()
            .and_then(|dir| detect_bundled_ui_entry(dir, nav_entry.as_ref()));
        let native_module_entry = dir_path
            .as_deref()
            .and_then(|dir| detect_native_ui_module(dir, nav_entry.as_ref()));
        let has_bundled_ui = bundled_entry.is_some();
        let has_native_ui = native_module_entry.is_some()
            || plugin_yaml
                .as_ref()
                .is_some_and(|y| y.contributes.workbench_panels.iter().any(|p| p.ui_module.is_some()));
        if let Some(ref entry) = bundled_entry {
            nav_entry = Some(merge_bundled_nav_entry(nav_entry, entry, &name, &icon));
        }
        if let Some(ref mod_entry) = native_module_entry {
            nav_entry = Some(merge_native_module_nav_entry(nav_entry, mod_entry, &name, &icon));
        }
        let (explicit_kind, mut config_schema, mcp_servers, contributes, runtime_spec, permissions) =
            match plugin_yaml {
                Some(y) => (
                    y.kind,
                    y.config_schema,
                    y.mcp_servers,
                    y.contributes,
                    y.runtime,
                    y.permissions,
                ),
                None => (
                    None,
                    Vec::new(),
                    Vec::new(),
                    PluginContributes::default(),
                    None,
                    PluginPermissions::default(),
                ),
            };
        if let Some(ref nav) = nav_entry {
            config_schema = merge_nav_config_schema(config_schema, nav);
        }

        let has_nav_schema = config_schema.iter().any(|f| f.key == "nav_url");
        let has_runtime_ui_path = runtime_spec
            .as_ref()
            .and_then(|r| r.ui_path.as_deref())
            .is_some_and(|s| !s.trim().is_empty());
        let has_ui_contrib = !contributes.workbench_panels.is_empty()
            || !contributes.status_bar.is_empty()
            || !contributes.composer_actions.is_empty()
            || has_runtime_ui_path;
        if (nav_entry.is_some() || has_nav_schema || has_bundled_ui || has_native_ui || has_ui_contrib)
            && !capabilities.contains(&PluginCapability::Ui)
        {
            capabilities.push(PluginCapability::Ui);
        }
        if (!mcp_servers.is_empty() || runtime_spec.is_some())
            && !capabilities.contains(&PluginCapability::Tools)
        {
            capabilities.push(PluginCapability::Tools);
        }
        let declared_mcp_count = mcp_servers.len()
            + usize::from(
                runtime_spec
                    .as_ref()
                    .and_then(|r| r.mcp_path.as_deref())
                    .is_some_and(|s| !s.trim().is_empty()),
            );
        let kind = infer_plugin_kind(PluginKindInferenceInput {
            explicit: explicit_kind,
            has_ui_capability: capabilities.contains(&PluginCapability::Ui),
            has_nav_entry: nav_entry.is_some() || has_nav_schema,
            has_native_ui,
            has_bundled_ui,
            has_runtime_ui_path,
            has_guard_capability: capabilities.contains(&PluginCapability::Guard),
            has_channel_capability: capabilities.contains(&PluginCapability::Channel),
            has_remote_service: false,
            has_skill_doc: true,
            has_adapter: false,
            declared_mcp_count,
        });

        DiscoveredSkillPlugin {
            id: doc.id,
            name,
            version,
            kind,
            category,
            icon,
            description,
            capabilities,
            config_schema,
            origin,
            removable,
            tools,
            scripts: doc.scripts,
            body: doc.body,
            has_skill_doc: true,
            nav_entry,
            has_native_ui,
            has_bundled_ui,
            mcp_servers,
            contributes,
            runtime_spec,
            permissions,
            market_meta,
            dir_path: if removable { dir_path.clone() } else { None },
            has_icon_file: dir_path
                .as_deref()
                .and_then(detect_app_icon_file)
                .is_some(),
            plugin_root_dir: dir_path,
            storage_root: "plugins".to_owned(),
            manifest_file: "PLUGIN.yaml".to_owned(),
            cli_entry: None,
            cli_command: None,
        }
    }

    /// Discovers a first-class standalone Workbench App declared by `<root>/apps/<id>/APP.yaml`.
    fn discover_from_app_yaml(
        &self,
        id: &str,
        dir: &Path,
        in_primary_root: bool,
    ) -> Option<DiscoveredSkillPlugin> {
        let yaml_path = dir.join(astmora_app_spec::APP_MANIFEST_FILENAME);
        let raw = read_bounded_regular_file(&yaml_path, MAX_METADATA_FILE_BYTES)?;
        let app_spec: astmora_app_spec::AppManifestSpec = serde_yaml_ng::from_str(&raw).ok()?;

        let raw_nav: Option<PluginNavEntry> = app_spec.ui.clone().map(|u| PluginNavEntry {
            url: u.url,
            ui_module: u.ui_module,
            html_entry: u.html_entry,
            bridge_scopes: u.bridge_scopes,
            lan_url: u.lan_url,
            title: u.title,
            icon: u.icon,
            open_mode: u.open_mode,
            show_in_sidebar: u.show_in_sidebar,
            app_chrome: u.app_chrome,
            accent_color: u.accent_color,
        });

        let bundled_entry = detect_bundled_ui_entry(dir, raw_nav.as_ref());
        let native_module_entry = detect_native_ui_module(dir, raw_nav.as_ref());
        let has_bundled_ui = bundled_entry.is_some();
        let has_native_ui = native_module_entry.is_some()
            || app_spec
                .contributes
                .workbench_panels
                .iter()
                .any(|p| p.ui_module.is_some());

        let market_meta: Option<MarketInstalledMeta> = {
            let p_app = dir.join(".app-store-meta.json");
            let p_legacy = dir.join(".market-meta.json");
            read_bounded_regular_file(&p_app, MAX_METADATA_FILE_BYTES)
                .or_else(|| read_bounded_regular_file(&p_legacy, MAX_METADATA_FILE_BYTES))
                .and_then(|s| serde_json::from_str(&s).ok())
        };
        let origin = if market_meta.is_some() {
            "market".to_owned()
        } else if in_primary_root {
            "custom".to_owned()
        } else {
            "builtin".to_owned()
        };
        let removable = origin == "market" || origin == "custom";

        let name = if app_spec.name.trim().is_empty() {
            id.to_owned()
        } else {
            app_spec.name.trim().to_owned()
        };
        let description = app_spec.description.trim().to_owned();
        let category = if app_spec.category.trim().is_empty() {
            infer_capability_category(id, &name, &description)
        } else {
            app_spec.category.trim().to_ascii_lowercase()
        };
        let version = if app_spec.version.trim().is_empty() {
            "1.0.0".to_owned()
        } else {
            app_spec.version.trim().to_owned()
        };
        let icon = app_spec
            .icon
            .clone()
            .or_else(|| raw_nav.as_ref().and_then(|n| n.icon.clone()))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| category_icon(&category).to_owned());

        let guide_rel = app_spec
            .agent
            .as_ref()
            .and_then(|a| a.guide.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains("..") && !s.starts_with('/'))
            .unwrap_or("SKILL.md");
        let (has_skill_doc, body) = match read_bounded_regular_file(&dir.join(guide_rel), MAX_SKILL_BODY_BYTES) {
            Some(content) => (true, content),
            None => (false, String::new()),
        };

        let scripts: Vec<String> = std::fs::read_dir(dir.join("scripts"))
            .ok()
            .map(|entries| {
                let mut list: Vec<String> = entries
                    .flatten()
                    .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
                    .filter_map(|e| e.file_name().into_string().ok())
                    .map(|n| format!("scripts/{n}"))
                    .collect();
                list.sort();
                list
            })
            .unwrap_or_default();

        let cli_entry = app_spec
            .agent
            .as_ref()
            .and_then(|a| a.cli.as_ref())
            .and_then(|c| c.entry.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains("..") && !s.starts_with('/'))
            .map(str::to_owned);
        let cli_command = app_spec
            .agent
            .as_ref()
            .and_then(|a| a.cli.as_ref())
            .and_then(|c| c.command.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let tools = app_spec.effective_required_tools();
        let mcp_servers = app_spec.effective_mcp_servers();

        let mut capabilities = vec![PluginCapability::Ui];
        if has_skill_doc {
            capabilities.push(PluginCapability::Prompt);
        }
        if cli_entry.is_some()
            || cli_command.is_some()
            || !mcp_servers.is_empty()
            || app_spec.runtime.is_some()
            || !tools.is_empty()
        {
            capabilities.push(PluginCapability::Tools);
        }

        let mut nav_entry = raw_nav;
        if let Some(ref entry) = bundled_entry {
            nav_entry = Some(merge_bundled_nav_entry(nav_entry, entry, &name, &icon));
        }
        if let Some(ref mod_entry) = native_module_entry {
            nav_entry = Some(merge_native_module_nav_entry(nav_entry, mod_entry, &name, &icon));
        }
        let mut config_schema: Vec<PluginConfigField> = app_spec
            .config_schema
            .into_iter()
            .filter_map(|v| serde_json::from_value::<PluginConfigField>(v).ok())
            .collect();
        if let Some(ref nav) = nav_entry {
            config_schema = merge_nav_config_schema(config_schema, nav);
        }

        Some(DiscoveredSkillPlugin {
            id: id.to_owned(),
            name,
            version,
            kind: PluginKind::App,
            category,
            icon,
            description,
            capabilities,
            config_schema,
            origin,
            removable,
            tools,
            scripts,
            body,
            has_skill_doc,
            nav_entry,
            has_native_ui,
            has_bundled_ui,
            mcp_servers,
            contributes: app_spec.contributes,
            runtime_spec: app_spec.runtime,
            permissions: app_spec.permissions,
            market_meta,
            dir_path: if removable {
                Some(dir.to_path_buf())
            } else {
                None
            },
            plugin_root_dir: Some(dir.to_path_buf()),
            storage_root: "apps".to_owned(),
            manifest_file: astmora_app_spec::APP_MANIFEST_FILENAME.to_owned(),
            has_icon_file: detect_app_icon_file(dir).is_some(),
            cli_entry,
            cli_command,
        })
    }

    fn discover_from_plugin_yaml_only(
        &self,
        id: &str,
        dir: &Path,
        in_primary_root: bool,
    ) -> Option<DiscoveredSkillPlugin> {
        let yaml_path = dir.join("PLUGIN.yaml");
        let raw = read_bounded_regular_file(&yaml_path, MAX_METADATA_FILE_BYTES)?;
        let plugin_yaml: SkillPluginYaml = serde_yaml_ng::from_str(&raw).ok()?;

        let bundled_entry = detect_bundled_ui_entry(dir, plugin_yaml.nav_entry.as_ref());
        let native_module_entry = detect_native_ui_module(dir, plugin_yaml.nav_entry.as_ref());
        let has_bundled_ui = bundled_entry.is_some();
        let has_native_ui = native_module_entry.is_some()
            || plugin_yaml
                .contributes
                .workbench_panels
                .iter()
                .any(|p| p.ui_module.is_some());
        let has_ui_decl = has_bundled_ui
            || has_native_ui
            || plugin_yaml.nav_entry.is_some()
            || plugin_yaml.capabilities.contains(&PluginCapability::Ui)
            || !plugin_yaml.contributes.is_empty()
            || plugin_yaml.runtime.is_some()
            || !plugin_yaml.mcp_servers.is_empty()
            || plugin_yaml
                .config_schema
                .iter()
                .any(|f| f.key == "nav_url");
        if !has_ui_decl {
            return None;
        }

        let market_meta: Option<MarketInstalledMeta> = {
            let p = dir.join(".market-meta.json");
            read_bounded_regular_file(&p, MAX_METADATA_FILE_BYTES)
                .and_then(|s| serde_json::from_str(&s).ok())
        };
        let origin = if market_meta.is_some() {
            "market".to_owned()
        } else if in_primary_root {
            "custom".to_owned()
        } else {
            "builtin".to_owned()
        };
        let removable = origin == "market" || origin == "custom";

        let name = if plugin_yaml.name.trim().is_empty() {
            id.to_owned()
        } else {
            plugin_yaml.name.trim().to_owned()
        };
        let description = plugin_yaml.description.trim().to_owned();
        let category = if plugin_yaml.category.trim().is_empty() {
            infer_capability_category(id, &name, &description)
        } else {
            plugin_yaml.category.trim().to_ascii_lowercase()
        };
        let version = if plugin_yaml.version.trim().is_empty() {
            "1.0.0".to_owned()
        } else {
            plugin_yaml.version.trim().to_owned()
        };
        let icon = plugin_yaml
            .icon
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| category_icon(&category).to_owned());

        let mut capabilities = plugin_yaml.capabilities;
        let has_ui = has_bundled_ui
            || has_native_ui
            || plugin_yaml.nav_entry.is_some()
            || !plugin_yaml.contributes.workbench_panels.is_empty()
            || !plugin_yaml.contributes.status_bar.is_empty()
            || !plugin_yaml.contributes.composer_actions.is_empty()
            || plugin_yaml
                .runtime
                .as_ref()
                .and_then(|r| r.ui_path.as_deref())
                .is_some_and(|s| !s.trim().is_empty());
        if has_ui && !capabilities.contains(&PluginCapability::Ui) {
            capabilities.push(PluginCapability::Ui);
        }
        if (!plugin_yaml.mcp_servers.is_empty() || plugin_yaml.runtime.is_some())
            && !capabilities.contains(&PluginCapability::Tools)
        {
            capabilities.push(PluginCapability::Tools);
        }

        let mut nav_entry = plugin_yaml.nav_entry;
        if let Some(ref entry) = bundled_entry {
            nav_entry = Some(merge_bundled_nav_entry(nav_entry, entry, &name, &icon));
        }
        if let Some(ref mod_entry) = native_module_entry {
            nav_entry = Some(merge_native_module_nav_entry(nav_entry, mod_entry, &name, &icon));
        }
        let mut config_schema = plugin_yaml.config_schema;
        if let Some(ref nav) = nav_entry {
            config_schema = merge_nav_config_schema(config_schema, nav);
        }
        let has_runtime_ui_path = plugin_yaml
            .runtime
            .as_ref()
            .and_then(|r| r.ui_path.as_deref())
            .is_some_and(|s| !s.trim().is_empty());
        let declared_mcp_count = plugin_yaml.mcp_servers.len()
            + usize::from(
                plugin_yaml
                    .runtime
                    .as_ref()
                    .and_then(|r| r.mcp_path.as_deref())
                    .is_some_and(|s| !s.trim().is_empty()),
            );
        let kind = infer_plugin_kind(PluginKindInferenceInput {
            explicit: plugin_yaml.kind,
            has_ui_capability: capabilities.contains(&PluginCapability::Ui),
            has_nav_entry: nav_entry.is_some()
                || config_schema.iter().any(|f| f.key == "nav_url"),
            has_native_ui,
            has_bundled_ui,
            has_runtime_ui_path,
            has_guard_capability: capabilities.contains(&PluginCapability::Guard),
            has_channel_capability: capabilities.contains(&PluginCapability::Channel),
            has_remote_service: false,
            has_skill_doc: false,
            has_adapter: false,
            declared_mcp_count,
        });

        Some(DiscoveredSkillPlugin {
            id: id.to_owned(),
            name,
            version,
            kind,
            category,
            icon,
            description,
            capabilities,
            config_schema,
            origin,
            removable,
            tools: plugin_yaml.required_tools,
            scripts: Vec::new(),
            body: String::new(),
            has_skill_doc: false,
            nav_entry,
            has_native_ui,
            has_bundled_ui,
            mcp_servers: plugin_yaml.mcp_servers,
            contributes: plugin_yaml.contributes,
            runtime_spec: plugin_yaml.runtime,
            permissions: plugin_yaml.permissions,
            market_meta,
            dir_path: if removable {
                Some(dir.to_path_buf())
            } else {
                None
            },
            plugin_root_dir: Some(dir.to_path_buf()),
            storage_root: "plugins".to_owned(),
            manifest_file: "PLUGIN.yaml".to_owned(),
            has_icon_file: detect_app_icon_file(dir).is_some(),
            cli_entry: None,
            cli_command: None,
        })
    }

    fn discover_all(&self) -> Vec<DiscoveredSkillPlugin> {
        let caps = self.runtime.capabilities();
        let mut seen = HashSet::new();
        let mut items = Vec::new();

        // 0. First-class standalone Workbench Apps under <root>/apps/<id>/APP.yaml
        //    (takes precedence over legacy <root>/plugins/<id>/ copies)
        for root in caps.all_roots() {
            let apps_dir = root.join("apps");
            let Ok(entries) = std::fs::read_dir(&apps_dir) else {
                continue;
            };
            let in_primary_root = root == caps.root();
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    continue;
                }
                let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if validate_id(&id).is_err() || seen.contains(&id) {
                    continue;
                }
                if let Some(discovered) = self.discover_from_app_yaml(&id, &path, in_primary_root) {
                    seen.insert(id);
                    items.push(discovered);
                }
            }
        }

        // 1. Standalone plugins with SKILL.md under <root>/plugins/<id>/
        if let Ok(plugin_docs) = caps.list_plugin_skills() {
            for doc in plugin_docs {
                if !seen.insert(doc.id.clone()) {
                    continue;
                }
                items.push(self.discover_from_skill_doc(doc, true, None, None));
            }
        }

        // 2. Pure UI / navigation plugins with PLUGIN.yaml only (no SKILL.md, does not pollute agent skill pool)
        for root in caps.all_roots() {
            let plugins_dir = root.join("plugins");
            let Ok(entries) = std::fs::read_dir(&plugins_dir) else {
                continue;
            };
            let in_primary_root = root == caps.root();
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    continue;
                }
                let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if validate_id(&id).is_err() || seen.contains(&id) {
                    continue;
                }
                if let Some(discovered) =
                    self.discover_from_plugin_yaml_only(&id, &path, in_primary_root)
                {
                    seen.insert(id);
                    items.push(discovered);
                }
            }
        }

        items.sort_by(|a, b| a.id.cmp(&b.id));
        items
    }

    fn credential_saved_for(&self, item: &DiscoveredSkillPlugin) -> bool {
        if !item.config_schema.iter().any(|f| f.secret) {
            return false;
        }
        let cred_id = skill_credential_id(&item.id);
        self.credentials
            .resolve_unscoped(&cred_id)
            .ok()
            .is_some_and(|resolved| {
                resolved.view.enabled
                    && !resolved.view.is_expired
                    && item
                        .config_schema
                        .iter()
                        .filter(|f| f.secret)
                        .any(|f| resolved.field(&f.key).is_some_and(|v| !v.trim().is_empty()))
            })
    }

    fn build_record(
        &self,
        item: &DiscoveredSkillPlugin,
        disabled: &HashSet<String>,
        values_map: &BTreeMap<String, BTreeMap<String, Value>>,
        include_body: bool,
        runtime_snap: Option<PluginRuntimeSnapshot>,
    ) -> PluginRecord {
        let enabled = !disabled.contains(&item.id);
        let has_secret_field = item.config_schema.iter().any(|f| f.secret);
        let credential_id = if has_secret_field {
            Some(skill_credential_id(&item.id))
        } else {
            None
        };
        let credential_saved = self.credential_saved_for(item);

        let saved_values = values_map.get(&item.id);
        let mut config_values = BTreeMap::new();
        for field in &item.config_schema {
            if field.secret {
                continue;
            }
            if let Some(val) = saved_values.and_then(|m| m.get(&field.key)) {
                config_values.insert(field.key.clone(), val.clone());
            } else if let Some(def) = &field.default_value {
                config_values.insert(field.key.clone(), def.clone());
            }
        }

        let resolved_cred = if has_secret_field {
            self.credentials
                .resolve_unscoped(&skill_credential_id(&item.id))
                .ok()
        } else {
            None
        };
        let configured = item.config_schema.iter().all(|field| {
            if !field.required {
                return true;
            }
            if field.secret {
                resolved_cred
                    .as_ref()
                    .and_then(|r| r.field(&field.key))
                    .is_some_and(|s| !s.trim().is_empty())
            } else {
                config_values
                    .get(&field.key)
                    .is_some_and(is_non_empty_json_value)
            }
        });

        let runtime_base_url = runtime_snap
            .as_ref()
            .and_then(|r| r.base_url.as_deref());
        let runtime_proxy_url = runtime_base_url
            .map(|_| format!("/api/plugins/{}/app", item.id));
        let has_ui_cap = item.capabilities.contains(&PluginCapability::Ui);
        let mut nav_entry = resolve_nav_entry(
            item.nav_entry.as_ref(),
            has_ui_cap,
            &config_values,
            &item.name,
            &item.icon,
            runtime_base_url,
            runtime_proxy_url.as_deref(),
        );
        // If plugin declares a managed runtime with `ui_path` and no static nav_entry yet,
        // automatically route its embedded URL through the host reverse proxy (`/api/plugins/<id>/app`)
        // so both local and stateless P2P/remote clients reach the host-managed runtime seamlessly.
        if nav_entry.is_none() {
            if let (Some(base), Some(ui_path)) = (
                runtime_proxy_url.as_deref().or(runtime_base_url),
                item.runtime_spec
                    .as_ref()
                    .and_then(|r| r.ui_path.as_deref())
                    .map(str::trim)
                    .filter(|s| s.starts_with('/')),
            ) {
                let target_url = format!("{}{ui_path}", base.trim_end_matches('/'));
                if let Ok(valid_url) = validate_nav_http_url(&target_url) {
                    nav_entry = Some(PluginNavEntry {
                        url: valid_url,
                        ui_module: None,
                        html_entry: None,
                        bridge_scopes: Vec::new(),
                        lan_url: None,
                        title: Some(item.name.clone()),
                        icon: Some(item.icon.clone()),
                        open_mode: "embed".to_owned(),
                        show_in_sidebar: true,
                        app_chrome: true,
                        accent_color: None,
                    });
                }
            }
        }
        let contributes = sanitize_contributes(
            item.contributes.clone(),
            runtime_base_url,
            None,
            runtime_proxy_url.as_deref(),
        );
        let is_ui_only = !item.has_skill_doc
            && item.runtime_spec.is_none()
            && item.mcp_servers.is_empty()
            && (has_ui_cap || nav_entry.is_some());

        let runtime_err = runtime_snap
            .as_ref()
            .filter(|r| r.state == "error")
            .and_then(|r| r.error.clone());
        let runtime_running = runtime_snap
            .as_ref()
            .is_some_and(|r| r.state == "running" || r.state == "on_demand");

        let (tone, summary) = if !enabled {
            (
                PluginTone::Idle,
                if is_ui_only {
                    "已停用（不会显示在左侧导航栏）".to_owned()
                } else {
                    "已停用（不会注入智能体上下文）".to_owned()
                },
            )
        } else if let Some(ref err) = runtime_err {
            (PluginTone::Warning, format!("托管运行异常：{err}"))
        } else if !configured {
            (PluginTone::Warning, "待补充必要参数".to_owned())
        } else if let Some(ref rt) = runtime_snap {
            if rt.state == "running" {
                (
                    PluginTone::Online,
                    format!(
                        "就绪 · 托管服务运行中{}",
                        rt.port.map(|p| format!(" (:{p})")).unwrap_or_default()
                    ),
                )
            } else if rt.state == "preparing" {
                (
                    PluginTone::Detected,
                    rt.status_message
                        .clone()
                        .unwrap_or_else(|| "正在准备托管运行时…".to_owned()),
                )
            } else if rt.state == "on_demand" {
                (PluginTone::Online, "就绪 · 按需托管后端已就绪".to_owned())
            } else {
                (PluginTone::Detected, "已启用 · 托管服务待启动".to_owned())
            }
        } else if let Some(ref nav) = nav_entry {
            if nav.show_in_sidebar {
                (
                    PluginTone::Online,
                    if is_ui_only {
                        "就绪 · 已挂载至左侧导航栏".to_owned()
                    } else {
                        "就绪 · 导航应用与 Skill 能力已启用".to_owned()
                    },
                )
            } else {
                (
                    PluginTone::Online,
                    if is_ui_only {
                        "就绪 · 内嵌应用（侧边栏入口已隐藏）".to_owned()
                    } else {
                        "就绪 · 独立 Skill 插件".to_owned()
                    },
                )
            }
        } else {
            (PluginTone::Online, "就绪 · 独立 Skill 插件".to_owned())
        };

        let mut badges = Vec::new();
        if let Some(ref nav) = nav_entry {
            badges.push(PluginBadge {
                label: if nav.show_in_sidebar {
                    "侧栏导航".to_owned()
                } else {
                    "内嵌应用".to_owned()
                },
                tone: PluginBadgeTone::Info,
            });
        }
        if item.has_native_ui {
            badges.push(PluginBadge {
                label: if item.kind == PluginKind::App {
                    "原生工作台应用".to_owned()
                } else {
                    "原生 ESM 插件".to_owned()
                },
                tone: PluginBadgeTone::Success,
            });
        } else if item.has_bundled_ui {
            badges.push(PluginBadge {
                label: "HTML 沙箱应用".to_owned(),
                tone: PluginBadgeTone::Info,
            });
        }
        if let Some(meta) = &item.market_meta {
            let prefix = if item.storage_root == "apps" {
                "商店"
            } else {
                "市场"
            };
            let label = if meta.source_name.trim().is_empty() {
                format!("{prefix}安装")
            } else {
                format!("{prefix} · {}", meta.source_name.trim())
            };
            badges.push(PluginBadge {
                label,
                tone: PluginBadgeTone::Info,
            });
        }
        if !item.scripts.is_empty() {
            badges.push(PluginBadge {
                label: format!("脚本 × {}", item.scripts.len()),
                tone: PluginBadgeTone::Muted,
            });
        }
        if !item.config_schema.is_empty() {
            badges.push(PluginBadge {
                label: if credential_saved || configured {
                    "参数已配置".to_owned()
                } else {
                    "可选外部增强参数".to_owned()
                },
                tone: if credential_saved {
                    PluginBadgeTone::Success
                } else {
                    PluginBadgeTone::Muted
                },
            });
        }

        let mut external_links = Vec::new();
        if let Some(ref nav) = nav_entry {
            if !nav.url.trim().is_empty() {
                external_links.push(PluginExternalLink {
                    label: "应用地址".to_owned(),
                    url: nav.url.clone(),
                });
            }
        }

        let html_body = if include_body && item.has_bundled_ui {
            let entry_rel = nav_entry
                .as_ref()
                .and_then(|n| n.html_entry.as_deref())
                .unwrap_or("ui/index.html");
            item.plugin_root_dir
                .as_deref()
                .and_then(|root| read_bounded_regular_file(&root.join(entry_rel), MAX_HTML_BODY_BYTES))
        } else {
            None
        };

        let has_managed_runtime = item.runtime_spec.is_some();
        let has_rpc = item.runtime_spec.as_ref().is_some_and(|r| {
            r.rpc_path.as_deref().is_some_and(|s| !s.trim().is_empty())
                || r.rpc_script.as_deref().is_some_and(|s| !s.trim().is_empty())
        });
        let has_cli = has_rpc || item.cli_entry.is_some() || item.cli_command.is_some();
        // Workbench Apps interact with agents via Skill + CLI (`astmora app call`) rather than
        // auto-injecting global MCP servers into `.data/hub/mcp_servers.json`.
        let declared_mcp_count = if item.kind == PluginKind::App {
            0
        } else {
            item.mcp_servers.len()
                + usize::from(
                    item.runtime_spec
                        .as_ref()
                        .and_then(|r| r.mcp_path.as_deref())
                        .is_some_and(|s| !s.trim().is_empty()),
                )
        };
        if has_managed_runtime {
            badges.push(PluginBadge {
                label: if runtime_running {
                    "托管服务在线".to_owned()
                } else {
                    "托管后端".to_owned()
                },
                tone: if runtime_running {
                    PluginBadgeTone::Success
                } else {
                    PluginBadgeTone::Muted
                },
            });
        }
        if item.kind == PluginKind::App && has_cli && item.has_skill_doc {
            badges.push(PluginBadge {
                label: "Skill + CLI".to_owned(),
                tone: PluginBadgeTone::Info,
            });
        } else if declared_mcp_count > 0 {
            badges.push(PluginBadge {
                label: format!("MCP × {declared_mcp_count}"),
                tone: PluginBadgeTone::Info,
            });
        }
        if !contributes.is_empty() {
            badges.push(PluginBadge {
                label: "工作台扩展".to_owned(),
                tone: PluginBadgeTone::Info,
            });
        }

        PluginRecord {
            manifest: PluginManifest {
                schema_version: PLUGIN_PROTOCOL_SCHEMA_VERSION,
                id: item.id.clone(),
                name: item.name.clone(),
                version: item.version.clone(),
                kind: item.kind,
                category: item.category.clone(),
                icon: item.icon.clone(),
                icon_url: item
                    .has_icon_file
                    .then(|| format!("/api/apps/workbench/{}/icon", item.id)),
                description: item.description.clone(),
                capabilities: item.capabilities.clone(),
                credential_id,
                removable: item.removable,
                config_schema: item.config_schema.clone(),
                origin: item.origin.clone(),
                tools: item.tools.clone(),
                scripts: item.scripts.clone(),
                has_skill_doc: item.has_skill_doc,
                has_remote_service: false,
                has_native_ui: item.has_native_ui,
                has_bundled_ui: item.has_bundled_ui,
                has_managed_runtime,
                runtime_location: item
                    .runtime_spec
                    .as_ref()
                    .and_then(|r| r.runtime_location)
                    .unwrap_or_default(),
                has_rpc,
                has_cli,
                cli_entry: item.cli_entry.clone(),
                cli_command: item.cli_command.clone(),
                declared_mcp_count,
                contributes,
                storage_root: Some(item.storage_root.clone()),
                manifest_file: Some(item.manifest_file.clone()),
            },
            status: PluginStatusSnapshot {
                enabled,
                configured,
                credential_saved,
                connected: enabled && configured && runtime_err.is_none(),
                detected: true,
                tone,
                summary,
                subtitle: Some(match item.kind {
                    PluginKind::App => {
                        if has_managed_runtime {
                            "工作台应用（托管服务）".to_owned()
                        } else if item.has_native_ui {
                            "工作台应用（原生模块）".to_owned()
                        } else if item.has_bundled_ui {
                            "工作台应用（交互页面）".to_owned()
                        } else {
                            "工作台导航应用".to_owned()
                        }
                    }
                    PluginKind::Extension => "系统扩展 / 守卫".to_owned(),
                    PluginKind::Skill => {
                        if has_managed_runtime {
                            "托管能力服务".to_owned()
                        } else {
                            "智能体技能 (Skill)".to_owned()
                        }
                    }
                }),
                badges,
                attention_count: if enabled && (!configured || runtime_err.is_some()) {
                    1
                } else {
                    0
                },
                quick_enable_supported: true,
                external_links,
                nav_entry,
                config_values,
                runtime: runtime_snap,
                error: runtime_err,
            },
            skill_body: if include_body && item.has_skill_doc {
                Some(item.body.clone())
            } else {
                None
            },
            html_body,
        }
    }

    pub fn contains(&self, id: &str) -> bool {
        self.discover_all().into_iter().any(|item| item.id == id)
    }

    pub fn permissions_for(&self, id: &str) -> Option<(PluginPermissions, bool)> {
        let disabled = self.load_disabled_set();
        let item = self.discover_all().into_iter().find(|p| p.id == id)?;
        let enabled = !disabled.contains(&item.id);
        Some((item.permissions, enabled))
    }

    pub fn list_records(&self) -> Vec<PluginRecord> {
        self.list_records_with_runtimes(&BTreeMap::new())
    }

    pub fn list_records_with_runtimes(
        &self,
        runtimes: &BTreeMap<String, PluginRuntimeSnapshot>,
    ) -> Vec<PluginRecord> {
        let disabled = self.load_disabled_set();
        let values_map = self.load_values_map();
        self.discover_all()
            .into_iter()
            .map(|item| {
                let snap = runtimes.get(&item.id).cloned();
                self.build_record(&item, &disabled, &values_map, false, snap)
            })
            .collect()
    }

    pub fn get_record(&self, id: &str, include_body: bool) -> Result<PluginRecord, String> {
        self.get_record_with_runtime(id, include_body, None)
    }

    pub fn get_record_with_runtime(
        &self,
        id: &str,
        include_body: bool,
        runtime_snap: Option<PluginRuntimeSnapshot>,
    ) -> Result<PluginRecord, String> {
        validate_id(id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let disabled = self.load_disabled_set();
        let values_map = self.load_values_map();
        let item = self
            .discover_all()
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("未找到插件 `{id}`"))?;
        Ok(self.build_record(&item, &disabled, &values_map, include_body, runtime_snap))
    }

    pub fn publish_metadata_for(
        &self,
        id: &str,
    ) -> Option<super::app_gateway::PluginPublishMetadata> {
        let disabled = self.load_disabled_set();
        let item = self.discover_all().into_iter().find(|p| p.id == id)?;
        let enabled = !disabled.contains(&item.id);
        let runtime_kind = item.runtime_spec.as_ref().map(|r| r.kind.clone());
        let ui_path = item.runtime_spec.as_ref().and_then(|r| r.ui_path.clone());
        let ui_url = item
            .nav_entry
            .as_ref()
            .map(|n| n.url.trim().to_owned())
            .filter(|s| !s.is_empty());
        let bridge_scopes = item
            .nav_entry
            .as_ref()
            .map(|n| n.bridge_scopes.clone())
            .unwrap_or_default();
        Some(super::app_gateway::PluginPublishMetadata {
            plugin_id: item.id,
            name: item.name,
            description: item.description,
            category: item.category,
            icon: item.icon,
            enabled,
            runtime_kind,
            ui_path,
            ui_url,
            has_native_ui: item.has_native_ui,
            has_bundled_ui: item.has_bundled_ui,
            bridge_scopes,
        })
    }

    pub fn managed_launch_for(&self, id: &str) -> Option<(ManagedPluginLaunch, bool)> {
        let disabled = self.load_disabled_set();
        let values_map = self.load_values_map();
        let item = self.discover_all().into_iter().find(|p| p.id == id)?;
        let spec = item.runtime_spec?;
        let root = item.plugin_root_dir?;
        let enabled = !disabled.contains(&item.id);
        let config_values = values_map.get(&item.id).cloned().unwrap_or_default();
        Some((
            ManagedPluginLaunch {
                plugin_id: item.id,
                plugin_root: root,
                spec,
                config_values,
            },
            enabled,
        ))
    }

    pub fn cli_launch_for(&self, id: &str) -> Option<(ManagedPluginLaunch, String, bool)> {
        let disabled = self.load_disabled_set();
        let values_map = self.load_values_map();
        let item = self.discover_all().into_iter().find(|p| p.id == id)?;
        let entry = item.cli_entry?;
        let root = item.plugin_root_dir?;
        let enabled = !disabled.contains(&item.id);
        let config_values = values_map.get(&item.id).cloned().unwrap_or_default();
        let spec = item.runtime_spec.unwrap_or_default();
        Some((
            ManagedPluginLaunch {
                plugin_id: item.id,
                plugin_root: root,
                spec,
                config_values,
            },
            entry,
            enabled,
        ))
    }

    pub fn list_managed_launches(&self) -> Vec<(ManagedPluginLaunch, bool)> {
        let disabled = self.load_disabled_set();
        let values_map = self.load_values_map();
        self.discover_all()
            .into_iter()
            .filter_map(|item| {
                let spec = item.runtime_spec?;
                let root = item.plugin_root_dir?;
                let enabled = !disabled.contains(&item.id);
                let config_values = values_map.get(&item.id).cloned().unwrap_or_default();
                Some((
                    ManagedPluginLaunch {
                        plugin_id: item.id,
                        plugin_root: root,
                        spec,
                        config_values,
                    },
                    enabled,
                ))
            })
            .collect()
    }

    /// Synchronize declarative `mcp_servers` declared in `PLUGIN.yaml` (and live managed runtime
    /// `mcp_path` endpoints) into `.data/hub/mcp_servers.json`, preserving manually configured
    /// and external-plugin MCP bindings.
    pub fn sync_declared_mcp_servers(&self, runtime_mcp_urls: &BTreeMap<String, String>) {
        let disabled = self.load_disabled_set();
        let items = self.discover_all();
        let mut desired: BTreeMap<String, McpServerSpec> = BTreeMap::new();
        let mut owned_plugins: HashSet<String> = HashSet::new();

        for item in &items {
            // Workbench Apps expose agent capabilities via `Skill + CLI` (`astmora app call` /
            // `agent.cli`) rather than auto-registering global MCP servers. Record app IDs in
            // `owned_plugins` so any legacy `plugin-<app-id>` MCP binding is pruned cleanly.
            if item.kind == PluginKind::App {
                owned_plugins.insert(item.id.clone());
                if let Some(ref root) = item.plugin_root_dir {
                    let legacy_mcp = root.join("mcp.json");
                    if legacy_mcp.is_file() {
                        let _ = std::fs::remove_file(&legacy_mcp);
                    }
                }
                continue;
            }

            let enabled = !disabled.contains(&item.id);
            let mut has_any = false;

            // 1. Live managed `http_service` with `mcp_path`
            if let Some(mcp_url) = runtime_mcp_urls.get(&item.id) {
                has_any = true;
                let mcp_id = format!("plugin-{}", item.id);
                desired.insert(
                    mcp_id.clone(),
                    McpServerSpec {
                        id: mcp_id,
                        transport: McpTransport::Http,
                        description: format!("[Plugin: {}] {}", item.name, item.description),
                        command: None,
                        args: Vec::new(),
                        url: Some(mcp_url.clone()),
                        env_keys: Vec::new(),
                        plugin_id: Some(item.id.clone()),
                        enabled,
                        updated_at: Utc::now(),
                    },
                );
            }

            // 2. Declarative `mcp_servers` from PLUGIN.yaml
            for decl in &item.mcp_servers {
                let clean_name: String = decl
                    .name
                    .trim()
                    .to_ascii_lowercase()
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                            c
                        } else {
                            '-'
                        }
                    })
                    .collect();
                if clean_name.is_empty() {
                    continue;
                }
                let transport_raw = if decl.transport.trim().is_empty() {
                    if decl.url.as_deref().is_some_and(|u| !u.trim().is_empty()) {
                        "http"
                    } else {
                        "stdio"
                    }
                } else {
                    decl.transport.as_str()
                };
                let Ok(transport) = McpTransport::parse(transport_raw) else {
                    continue;
                };
                has_any = true;
                let mcp_id = format!("plugin-{}--{}", item.id, clean_name);
                desired.insert(
                    mcp_id.clone(),
                    McpServerSpec {
                        id: mcp_id,
                        transport,
                        description: format!(
                            "[Plugin: {} / {}] {}",
                            item.name, decl.name, item.description
                        ),
                        command: decl.command.clone(),
                        args: decl.args.clone(),
                        url: decl.url.clone(),
                        env_keys: decl.env_keys.clone(),
                        plugin_id: Some(item.id.clone()),
                        enabled,
                        updated_at: Utc::now(),
                    },
                );
            }

            if has_any || item.runtime_spec.as_ref().and_then(|r| r.mcp_path.as_deref()).is_some() {
                owned_plugins.insert(item.id.clone());
            }
        }

        let hub_mcp_path = self
            .runtime
            .agents()
            .paths()
            .data_dir()
            .join("hub")
            .join("mcp_servers.json");
        let existing: BTreeMap<String, McpServerSpec> = if hub_mcp_path.is_file() {
            std::fs::read_to_string(&hub_mcp_path)
                .ok()
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default()
        } else {
            BTreeMap::new()
        };

        // Write only added/changed specs via core `connect_mcp_server` so repeated `GET /api/plugins`
        // polls do not rewrite `mcp_servers.json` and plugin `mcp.json` on every request.
        let plugins_dir = self.runtime.capabilities().plugins_dir();
        let apps_dir = self.runtime.capabilities().apps_dir();
        let mut wrote_any = false;
        for spec in desired.values() {
            let plugin_mcp_ready = spec.plugin_id.as_deref().is_none_or(|pid| {
                let app_d = apps_dir.join(pid);
                if app_d.is_dir() {
                    return true;
                }
                let dir = plugins_dir.join(pid);
                !dir.is_dir() || dir.join("mcp.json").is_file()
            });
            let unchanged = plugin_mcp_ready
                && existing
                    .get(&spec.id)
                    .is_some_and(|cur| mcp_spec_semantically_eq(cur, spec));
            if unchanged {
                continue;
            }
            if connect_mcp_server(
                self.runtime.agents().paths(),
                self.runtime.capabilities(),
                spec.clone(),
            )
            .is_ok()
            {
                wrote_any = true;
            }
        }

        // Prune stale declarative bindings for plugins that removed/disabled them.
        let needs_prune_check = wrote_any
            || existing.iter().any(|(k, spec)| {
                let is_decl_key = k.starts_with("plugin-") && k.contains("--");
                if is_decl_key {
                    return !desired.contains_key(k);
                }
                if let Some(ref pid) = spec.plugin_id {
                    if owned_plugins.contains(pid) && k == &format!("plugin-{pid}") {
                        return !desired.contains_key(k);
                    }
                }
                false
            });
        if needs_prune_check && hub_mcp_path.is_file() {
            if let Ok(raw) = std::fs::read_to_string(&hub_mcp_path) {
                if let Ok(mut map) = serde_json::from_str::<BTreeMap<String, McpServerSpec>>(&raw) {
                    let before = map.len();
                    map.retain(|k, spec| {
                        let is_decl_key = k.starts_with("plugin-") && k.contains("--");
                        if is_decl_key {
                            return desired.contains_key(k);
                        }
                        if let Some(ref pid) = spec.plugin_id {
                            if owned_plugins.contains(pid) && k == &format!("plugin-{pid}") {
                                return desired.contains_key(k);
                            }
                        }
                        true
                    });
                    if map.len() != before {
                        let _ = atomic_write_json(&hub_mcp_path, &map);
                    }
                }
            }
        }
    }

    pub fn remove_declared_mcp_servers(&self, plugin_id: &str) {
        let hub_mcp_path = self
            .runtime
            .agents()
            .paths()
            .data_dir()
            .join("hub")
            .join("mcp_servers.json");
        if !hub_mcp_path.is_file() {
            return;
        }
        let Ok(raw) = std::fs::read_to_string(&hub_mcp_path) else {
            return;
        };
        let Ok(mut map) = serde_json::from_str::<BTreeMap<String, McpServerSpec>>(&raw) else {
            return;
        };
        let before = map.len();
        let exact = format!("plugin-{plugin_id}");
        let prefix = format!("plugin-{plugin_id}--");
        map.retain(|k, spec| {
            !(k == &exact
                || k.starts_with(&prefix)
                || spec.plugin_id.as_deref() == Some(plugin_id))
        });
        if map.len() != before {
            let _ = atomic_write_json(&hub_mcp_path, &map);
        }
    }

    pub fn update_config(
        &self,
        id: &str,
        req: UpdatePluginConfigRequest,
    ) -> Result<PluginRecord, String> {
        validate_id(id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let item = self
            .discover_all()
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("未找到插件 `{id}`"))?;

        if let Some(enabled) = req.enabled {
            let mut disabled = self.load_disabled_set();
            if enabled {
                disabled.remove(id);
            } else {
                disabled.insert(id.to_owned());
            }
            self.save_disabled_set(&disabled)?;
        }

        if !req.values.is_empty() {
            let secret_keys: HashSet<&str> = item
                .config_schema
                .iter()
                .filter(|f| f.secret)
                .map(|f| f.key.as_str())
                .collect();
            let non_secret_keys: HashSet<&str> = item
                .config_schema
                .iter()
                .filter(|f| !f.secret)
                .map(|f| f.key.as_str())
                .collect();

            let mut values_map = self.load_values_map();
            let mut entry = values_map.get(id).cloned().unwrap_or_default();
            let mut secret_updates = BTreeMap::new();

            for (key, mut val) in req.values {
                if secret_keys.contains(key.as_str()) {
                    if let Some(raw) = val.as_str() {
                        let trimmed = raw.trim();
                        if !trimmed.is_empty() {
                            secret_updates.insert(key, trimmed.to_owned());
                        }
                    }
                } else {
                    if key == "nav_url" || key == "nav_lan_url" {
                        if let Some(raw) = val.as_str() {
                            let trimmed = raw.trim();
                            if !trimmed.is_empty() {
                                let valid = validate_nav_http_url(trimmed)?;
                                val = json!(valid);
                            } else {
                                val = json!("");
                            }
                        }
                    } else if key == "nav_open_mode" {
                        if let Some(raw) = val.as_str() {
                            val = json!(normalize_nav_open_mode(raw));
                        }
                    }
                    let serialized = serde_json::to_string(&val)
                        .map_err(|e| format!("序列化配置项 `{key}` 失败: {e}"))?;
                    if serialized.len() > MAX_VALUE_JSON_BYTES {
                        return Err(format!(
                            "配置项 `{key}` 的值超过 {MAX_VALUE_JSON_BYTES} 字节上限"
                        ));
                    }
                    if item.config_schema.is_empty() {
                        if key.is_empty()
                            || key.chars().count() > 64
                            || key.chars().any(|c| c.is_whitespace() || c.is_control())
                        {
                            return Err(format!("非法配置键 `{key}`"));
                        }
                        if !entry.contains_key(&key) && entry.len() >= MAX_FREEFORM_VALUES {
                            return Err(format!("自由配置键数量超过 {MAX_FREEFORM_VALUES} 上限"));
                        }
                        entry.insert(key, val);
                    } else if non_secret_keys.contains(key.as_str()) {
                        entry.insert(key, val);
                    }
                }
            }

            if !entry.is_empty() {
                values_map.insert(id.to_owned(), entry);
                self.save_values_map(&values_map)?;
            }

            if !secret_updates.is_empty() {
                let mut public_fields = BTreeMap::new();
                if let Some(m) = values_map.get(id) {
                    for (k, v) in m {
                        if let Some(s) = v.as_str() {
                            if !s.trim().is_empty() {
                                public_fields.insert(k.clone(), s.trim().to_owned());
                            }
                        }
                    }
                }
                let mut env_mapping = BTreeMap::new();
                for key in secret_updates.keys() {
                    env_mapping.insert(
                        key.clone(),
                        format!("ASTMORA_PLUGIN_{}_{}", to_env_ident(id), to_env_ident(key)),
                    );
                }
                self.credentials
                    .upsert(UpsertCredentialRequest {
                        id: skill_credential_id(id),
                        name: Some(format!("{} 凭证", item.name)),
                        kind: Some(CredentialKind::Custom),
                        system: Some(format!("Skill 插件 ({})", item.id)),
                        base_url: pick_credential_base_url(&public_fields),
                        allowed_hosts: None,
                        tags: Some(vec!["plugin".to_owned(), item.id.clone()]),
                        description: Some(format!("由 Skill 插件 `{}` 托管的敏感凭据", item.id)),
                        scope: Some(CredentialScope::Global),
                        public_fields: Some(public_fields),
                        secrets: Some(secret_updates),
                        merge_secrets: true,
                        remove_secret_fields: Vec::new(),
                        env_mapping: Some(env_mapping),
                        auth_spec: None,
                        require_approval: None,
                        enabled: Some(true),
                        expires_at: None,
                        created_by: Some("plugin-registry".to_owned()),
                    })
                    .map_err(|e| format!("保存插件加密凭据失败: {e}"))?;
            }
        }

        self.get_record(id, true)
    }

    pub fn upsert_skill_plugin(
        &self,
        req: UpsertSkillPluginRequest,
    ) -> Result<PluginRecord, String> {
        let id = req.id.trim().to_owned();
        validate_id(&id).map_err(|e| format!("无效插件 ID: {e}"))?;
        if RESERVED_SKILL_PLUGIN_IDS
            .iter()
            .any(|reserved| reserved.eq_ignore_ascii_case(&id))
        {
            return Err(format!("插件 ID `{id}` 为系统保留，不允许覆盖"));
        }

        let name = req
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&id)
            .to_owned();
        let description = req.description.trim().to_owned();
        let version = req
            .version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("1.0.0")
            .to_owned();
        let category = req
            .category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| infer_capability_category(&id, &name, &description));
        let icon = req
            .icon
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| category_icon(&category))
            .to_owned();
        let tools = dedup_clean(req.tools);

        validate_text_field("插件名称", &name, 120, false)?;
        validate_text_field("插件版本", &version, 64, true)?;
        validate_text_field("插件分类", &category, 64, true)?;
        validate_text_field("插件图标", &icon, 64, true)?;
        validate_text_field("插件描述", &description, 1000, false)?;
        if tools.len() > MAX_TOOLS {
            return Err(format!("工具数量超过 {MAX_TOOLS} 上限"));
        }
        for tool in &tools {
            validate_text_field("工具名称", tool, 64, true)?;
        }
        if req.body.len() > MAX_SKILL_BODY_BYTES {
            return Err(format!("插件正文超过 {MAX_SKILL_BODY_BYTES} 字节上限"));
        }
        if req.body.contains('\0') {
            return Err("插件正文包含非法 NUL 字节".to_owned());
        }
        if let Some(ref html) = req.html_body {
            if html.trim().is_empty() {
                return Err("HTML 应用页面内容不能为空".to_owned());
            }
            if html.len() > MAX_HTML_BODY_BYTES {
                return Err(format!("HTML 应用页面超过 {MAX_HTML_BODY_BYTES} 字节上限"));
            }
            if html.contains('\0') {
                return Err("HTML 应用页面包含非法 NUL 字节".to_owned());
            }
        }
        let mut clean_nav_entry = match req.nav_entry {
            Some(raw) => Some(sanitize_nav_entry(raw)?),
            None => None,
        };
        if req.html_body.is_some() {
            clean_nav_entry = match clean_nav_entry {
                Some(mut nav) => {
                    if nav.html_entry.is_none() {
                        nav.html_entry = Some("ui/index.html".to_owned());
                    }
                    if nav.bridge_scopes.is_empty() {
                        nav.bridge_scopes = vec!["storage".to_owned()];
                    }
                    nav.open_mode = "embed".to_owned();
                    Some(nav)
                }
                None => Some(PluginNavEntry {
                    url: String::new(),
                    ui_module: None,
                    html_entry: Some("ui/index.html".to_owned()),
                    bridge_scopes: vec!["storage".to_owned()],
                    lan_url: None,
                    title: Some(name.clone()),
                    icon: Some(icon.clone()),
                    open_mode: "embed".to_owned(),
                    show_in_sidebar: true,
                    app_chrome: true,
                    accent_color: None,
                }),
            };
        }
        let config_schema = match clean_nav_entry.as_ref() {
            Some(nav) => merge_nav_config_schema(req.config_schema, nav),
            None => req.config_schema,
        };
        validate_config_schema(&config_schema)?;

        let plugins_dir = self.runtime.capabilities().plugins_dir();
        std::fs::create_dir_all(&plugins_dir).map_err(|e| format!("创建插件根目录失败: {e}"))?;
        let plugin_dir = plugins_dir.join(&id);
        match std::fs::symlink_metadata(&plugin_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "插件目录 `{}` 是符号链接，拒绝写入",
                        plugin_dir.display()
                    ));
                }
                if !meta.is_dir() {
                    return Err(format!(
                        "插件目录 `{}` 已存在且不是目录，拒绝写入",
                        plugin_dir.display()
                    ));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("读取插件目录状态失败: {e}")),
        }
        std::fs::create_dir_all(&plugin_dir).map_err(|e| format!("创建插件目录失败: {e}"))?;
        let canon_plugins = std::fs::canonicalize(&plugins_dir)
            .map_err(|e| format!("规范化插件根目录失败: {e}"))?;
        let canon_dir =
            std::fs::canonicalize(&plugin_dir).map_err(|e| format!("规范化插件目录失败: {e}"))?;
        if canon_dir.parent() != Some(canon_plugins.as_path()) {
            return Err(format!(
                "插件目录 `{}` 不在插件根目录的直接子级下，拒绝写入",
                plugin_dir.display()
            ));
        }

        if let Some(ref nav) = clean_nav_entry {
            if let Some(ref entry_rel) = nav.html_entry {
                if let Some(ref html) = req.html_body {
                    let ui_dir = canon_dir.join("ui");
                    if let Ok(m) = std::fs::symlink_metadata(&ui_dir) {
                        if m.file_type().is_symlink() || !m.is_dir() {
                            return Err("插件 ui 目录是符号链接或非目录，拒绝写入".to_owned());
                        }
                    }
                    std::fs::create_dir_all(&ui_dir)
                        .map_err(|e| format!("创建插件 ui 目录失败: {e}"))?;
                    let canon_ui = std::fs::canonicalize(&ui_dir)
                        .map_err(|e| format!("规范化插件 ui 目录失败: {e}"))?;
                    let stripped = entry_rel.strip_prefix("ui/").unwrap_or(entry_rel);
                    let mut cur = canon_ui.clone();
                    let parts: Vec<&str> = stripped.split('/').collect();
                    for seg in &parts[..parts.len() - 1] {
                        cur = cur.join(seg);
                        if let Ok(m) = std::fs::symlink_metadata(&cur) {
                            if m.file_type().is_symlink() || !m.is_dir() {
                                return Err("插件 ui 子目录是符号链接或非目录，拒绝写入".to_owned());
                            }
                        }
                        std::fs::create_dir_all(&cur)
                            .map_err(|e| format!("创建插件 ui 子目录失败: {e}"))?;
                    }
                    let target = cur.join(parts[parts.len() - 1]);
                    if let Ok(m) = std::fs::symlink_metadata(&target) {
                        if m.file_type().is_symlink() || !m.is_file() {
                            return Err("插件 HTML 入口目标为符号链接或目录，拒绝写入".to_owned());
                        }
                    }
                    atomic_write_bytes(&target, html.as_bytes())
                        .map_err(|e| format!("写入 HTML 应用文件失败: {e}"))?;
                } else if !is_regular_non_symlink_ui_file(&canon_dir, entry_rel) {
                    return Err(format!("插件缺少本地 HTML 文件 `{entry_rel}`"));
                }
            }
        }

        let is_ui_only =
            clean_nav_entry.is_some() && req.body.trim().is_empty() && tools.is_empty();
        let mut capabilities = Vec::new();
        if !is_ui_only {
            capabilities.push(PluginCapability::Prompt);
            if !tools.is_empty() {
                capabilities.push(PluginCapability::Tools);
            }
        }
        if clean_nav_entry.is_some() || config_schema.iter().any(|f| f.key == "nav_url") {
            capabilities.push(PluginCapability::Ui);
        }
        let resolved_kind = infer_plugin_kind(PluginKindInferenceInput {
            explicit: req.kind,
            has_ui_capability: capabilities.contains(&PluginCapability::Ui),
            has_nav_entry: clean_nav_entry.is_some()
                || config_schema.iter().any(|f| f.key == "nav_url"),
            has_native_ui: clean_nav_entry
                .as_ref()
                .and_then(|n| n.ui_module.as_ref())
                .is_some(),
            has_bundled_ui: req.html_body.is_some()
                || clean_nav_entry
                    .as_ref()
                    .and_then(|n| n.html_entry.as_ref())
                    .is_some(),
            has_runtime_ui_path: false,
            has_guard_capability: capabilities.contains(&PluginCapability::Guard),
            has_channel_capability: capabilities.contains(&PluginCapability::Channel),
            has_remote_service: false,
            has_skill_doc: !is_ui_only,
            has_adapter: false,
            declared_mcp_count: 0,
        });

        let mut yaml_doc = json!({
            "schema_version": 2,
            "id": id,
            "name": name,
            "version": version,
            "kind": resolved_kind,
            "category": category,
            "tags": [category, id],
            "icon": icon,
            "description": description,
            "capabilities": capabilities,
            "required_tools": tools,
            "config_schema": config_schema,
        });
        if let Some(ref nav) = clean_nav_entry {
            if let Some(obj) = yaml_doc.as_object_mut() {
                obj.insert("nav_entry".to_owned(), json!(nav));
            }
        }
        if let Some(raw_contributes) = req.contributes {
            let cleaned = sanitize_contributes(raw_contributes, None, None, None);
            if !cleaned.is_empty() {
                if let Some(obj) = yaml_doc.as_object_mut() {
                    obj.insert("contributes".to_owned(), json!(cleaned));
                }
            }
        }
        let yaml_str = serde_yaml_ng::to_string(&yaml_doc)
            .map_err(|e| format!("序列化 PLUGIN.yaml 失败: {e}"))?;
        atomic_write_bytes(&plugin_dir.join("PLUGIN.yaml"), yaml_str.as_bytes())
            .map_err(|e| format!("写入 PLUGIN.yaml 失败: {e}"))?;

        let skill_md_path = plugin_dir.join("SKILL.md");
        if !is_ui_only {
            let skill_md = render_skill_md(&name, &description, &tools, &req.body);
            atomic_write_bytes(&skill_md_path, skill_md.as_bytes())
                .map_err(|e| format!("写入 SKILL.md 失败: {e}"))?;
        } else if let Ok(meta) = std::fs::symlink_metadata(&skill_md_path) {
            if meta.is_file() {
                let _ = std::fs::remove_file(&skill_md_path);
            }
        }

        if clean_nav_entry.is_some() {
            let mut values_map = self.load_values_map();
            if let Some(entry) = values_map.get_mut(&id) {
                for key in [
                    "nav_url",
                    "nav_lan_url",
                    "nav_title",
                    "nav_icon",
                    "nav_show_in_sidebar",
                    "nav_open_mode",
                    "nav_app_chrome",
                ] {
                    entry.remove(key);
                }
                let _ = self.save_values_map(&values_map);
            }
        }

        self.get_record(&id, true)
    }

    /// Creates or updates a standalone Workbench App under `<caps_root>/apps/<id>/APP.yaml`.
    pub fn upsert_workbench_app(
        &self,
        req: UpsertSkillPluginRequest,
    ) -> Result<PluginRecord, String> {
        let id = req.id.trim().to_owned();
        validate_id(&id).map_err(|e| format!("无效应用 ID: {e}"))?;
        if RESERVED_SKILL_PLUGIN_IDS
            .iter()
            .any(|reserved| reserved.eq_ignore_ascii_case(&id))
        {
            return Err(format!("应用 ID `{id}` 为系统保留，不允许覆盖"));
        }

        let name = req
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&id)
            .to_owned();
        let description = req.description.trim().to_owned();
        let version = req
            .version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("1.0.0")
            .to_owned();
        let category = req
            .category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| infer_capability_category(&id, &name, &description));
        let icon = req
            .icon
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| category_icon(&category))
            .to_owned();
        let tools = dedup_clean(req.tools);

        validate_text_field("应用名称", &name, 120, false)?;
        validate_text_field("应用版本", &version, 64, true)?;
        validate_text_field("应用分类", &category, 64, true)?;
        validate_text_field("应用图标", &icon, 64, true)?;
        validate_text_field("应用描述", &description, 1000, false)?;
        if tools.len() > MAX_TOOLS {
            return Err(format!("工具数量超过 {MAX_TOOLS} 上限"));
        }
        for tool in &tools {
            validate_text_field("工具名称", tool, 64, true)?;
        }
        if req.body.len() > MAX_SKILL_BODY_BYTES {
            return Err(format!("应用指南正文超过 {MAX_SKILL_BODY_BYTES} 字节上限"));
        }
        if req.body.contains('\0') {
            return Err("应用指南正文包含非法 NUL 字节".to_owned());
        }
        if let Some(ref html) = req.html_body {
            if html.trim().is_empty() {
                return Err("HTML 应用页面内容不能为空".to_owned());
            }
            if html.len() > MAX_HTML_BODY_BYTES {
                return Err(format!("HTML 应用页面超过 {MAX_HTML_BODY_BYTES} 字节上限"));
            }
            if html.contains('\0') {
                return Err("HTML 应用页面包含非法 NUL 字节".to_owned());
            }
        }

        let mut clean_nav_entry = match req.nav_entry {
            Some(raw) => Some(sanitize_nav_entry(raw)?),
            None => None,
        };
        if req.html_body.is_some() {
            clean_nav_entry = match clean_nav_entry {
                Some(mut nav) => {
                    if nav.html_entry.is_none() {
                        nav.html_entry = Some("ui/index.html".to_owned());
                    }
                    if nav.bridge_scopes.is_empty() {
                        nav.bridge_scopes = vec!["storage".to_owned()];
                    }
                    nav.open_mode = "embed".to_owned();
                    Some(nav)
                }
                None => Some(PluginNavEntry {
                    url: String::new(),
                    ui_module: None,
                    html_entry: Some("ui/index.html".to_owned()),
                    bridge_scopes: vec!["storage".to_owned()],
                    lan_url: None,
                    title: Some(name.clone()),
                    icon: Some(icon.clone()),
                    open_mode: "embed".to_owned(),
                    show_in_sidebar: true,
                    app_chrome: true,
                    accent_color: None,
                }),
            };
        }
        let nav_entry = clean_nav_entry.ok_or_else(|| {
            "工作台应用必须声明 UI 入口（ui_module / html_entry / 网址）".to_owned()
        })?;
        let config_schema = merge_nav_config_schema(req.config_schema, &nav_entry);
        validate_config_schema(&config_schema)?;

        let apps_dir = self.runtime.capabilities().apps_dir();
        std::fs::create_dir_all(&apps_dir).map_err(|e| format!("创建应用根目录失败: {e}"))?;
        let app_dir = apps_dir.join(&id);
        match std::fs::symlink_metadata(&app_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(format!("应用目录 `{}` 无效或为符号链接，拒绝写入", app_dir.display()));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("读取应用目录状态失败: {e}")),
        }
        std::fs::create_dir_all(&app_dir).map_err(|e| format!("创建应用目录失败: {e}"))?;
        let canon_apps = std::fs::canonicalize(&apps_dir)
            .map_err(|e| format!("规范化应用根目录失败: {e}"))?;
        let canon_dir =
            std::fs::canonicalize(&app_dir).map_err(|e| format!("规范化应用目录失败: {e}"))?;
        if canon_dir.parent() != Some(canon_apps.as_path()) {
            return Err("应用目录不在应用根目录的直接子级下，拒绝写入".to_owned());
        }

        if let Some(ref entry_rel) = nav_entry.html_entry {
            if let Some(ref html) = req.html_body {
                let ui_dir = canon_dir.join("ui");
                std::fs::create_dir_all(&ui_dir)
                    .map_err(|e| format!("创建应用 ui 目录失败: {e}"))?;
                let canon_ui = std::fs::canonicalize(&ui_dir)
                    .map_err(|e| format!("规范化应用 ui 目录失败: {e}"))?;
                let stripped = entry_rel.strip_prefix("ui/").unwrap_or(entry_rel);
                let mut cur = canon_ui;
                let parts: Vec<&str> = stripped.split('/').collect();
                for seg in &parts[..parts.len() - 1] {
                    cur = cur.join(seg);
                    std::fs::create_dir_all(&cur)
                        .map_err(|e| format!("创建应用 ui 子目录失败: {e}"))?;
                }
                let target = cur.join(parts[parts.len() - 1]);
                atomic_write_bytes(&target, html.as_bytes())
                    .map_err(|e| format!("写入 HTML 应用文件失败: {e}"))?;
            } else if !is_regular_non_symlink_ui_file(&canon_dir, entry_rel) {
                return Err(format!("应用缺少本地 HTML 文件 `{entry_rel}`"));
            }
        }

        let has_agent_guide = !req.body.trim().is_empty() || !tools.is_empty();
        let mut yaml_doc = json!({
            "schema_version": astmora_app_spec::APP_MANIFEST_SCHEMA_VERSION,
            "id": id,
            "name": name,
            "version": version,
            "category": category,
            "tags": [category, id],
            "icon": icon,
            "description": description,
            "ui": nav_entry,
            "config_schema": config_schema,
            "compatibility": { "min_core_version": "0.1.0" },
        });
        if has_agent_guide {
            if let Some(obj) = yaml_doc.as_object_mut() {
                obj.insert(
                    "agent".to_owned(),
                    json!({
                        "guide": "SKILL.md",
                        "required_tools": tools,
                    }),
                );
            }
        }
        if let Some(raw_contributes) = req.contributes {
            let cleaned = sanitize_contributes(raw_contributes, None, None, None);
            if !cleaned.is_empty() {
                if let Some(obj) = yaml_doc.as_object_mut() {
                    obj.insert("contributes".to_owned(), json!(cleaned));
                }
            }
        }
        let yaml_str = serde_yaml_ng::to_string(&yaml_doc)
            .map_err(|e| format!("序列化 APP.yaml 失败: {e}"))?;
        atomic_write_bytes(
            &app_dir.join(astmora_app_spec::APP_MANIFEST_FILENAME),
            yaml_str.as_bytes(),
        )
        .map_err(|e| format!("写入 APP.yaml 失败: {e}"))?;

        let skill_md_path = app_dir.join("SKILL.md");
        if has_agent_guide {
            let skill_md = render_skill_md(&name, &description, &tools, &req.body);
            atomic_write_bytes(&skill_md_path, skill_md.as_bytes())
                .map_err(|e| format!("写入 SKILL.md 失败: {e}"))?;
        } else if let Ok(meta) = std::fs::symlink_metadata(&skill_md_path) {
            if meta.is_file() {
                let _ = std::fs::remove_file(&skill_md_path);
            }
        }

        let mut values_map = self.load_values_map();
        if let Some(entry) = values_map.get_mut(&id) {
            for key in [
                "nav_url",
                "nav_lan_url",
                "nav_title",
                "nav_icon",
                "nav_show_in_sidebar",
                "nav_open_mode",
                "nav_app_chrome",
            ] {
                entry.remove(key);
            }
            let _ = self.save_values_map(&values_map);
        }

        self.get_record(&id, true)
    }

    pub fn remove(&self, id: &str) -> Result<(), String> {
        validate_id(id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let item = self
            .discover_all()
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("未找到插件 `{id}`"))?;
        if !item.removable {
            return Err(format!("内置系统插件 `{id}` 不支持删除，可通过开关停用"));
        }

        let dir = item
            .dir_path
            .ok_or_else(|| format!("插件 `{id}` 缺少可移除目录"))?;
        let apps_dir = self.runtime.capabilities().apps_dir();
        let plugins_dir = self.runtime.capabilities().plugins_dir();
        match std::fs::symlink_metadata(&dir) {
            Ok(_) => {
                let canon_dir = validate_removable_plugin_dir(&apps_dir, &dir)
                    .or_else(|_| validate_removable_plugin_dir(&plugins_dir, &dir))?;
                std::fs::remove_dir_all(&canon_dir)
                    .map_err(|e| format!("删除目录失败 `{}`: {e}", canon_dir.display()))?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("读取目录状态失败 `{}`: {e}", dir.display())),
        }

        let _ = self.credentials.delete(&skill_credential_id(id));
        self.remove_declared_mcp_servers(id);

        let mut disabled = self.load_disabled_set();
        if disabled.remove(id) {
            let _ = self.save_disabled_set(&disabled);
        }

        let mut values_map = self.load_values_map();
        if values_map.remove(id).is_some() {
            let _ = self.save_values_map(&values_map);
        }

        if let Ok(all_agents) = self.runtime.agents().list() {
            for mut agent in all_agents {
                let prev_plugins = agent.plugins.len();
                let prev_extra = agent.extra_skills.len();
                agent.plugins.retain(|p| !p.eq_ignore_ascii_case(id));
                agent.extra_skills.retain(|s| !s.eq_ignore_ascii_case(id));
                if agent.plugins.len() != prev_plugins || agent.extra_skills.len() != prev_extra {
                    agent.updated_at = Utc::now();
                    let _ = self.runtime.agents().save(&agent);
                }
            }
        }
        Ok(())
    }

    /// Clears credential / disabled / values / agent-grant bookkeeping after a
    /// market uninstall removed the plugin directory. Mirrors the tail of
    /// [`Self::remove`] so market lifecycle and manual removal stay consistent.
    pub fn cleanup_after_uninstall(&self, id: &str) {
        if validate_id(id).is_err() {
            return;
        }
        let _ = self.credentials.delete(&skill_credential_id(id));
        self.remove_declared_mcp_servers(id);

        let mut disabled = self.load_disabled_set();
        if disabled.remove(id) {
            let _ = self.save_disabled_set(&disabled);
        }

        let mut values_map = self.load_values_map();
        if values_map.remove(id).is_some() {
            let _ = self.save_values_map(&values_map);
        }

        if let Ok(all_agents) = self.runtime.agents().list() {
            for mut agent in all_agents {
                let prev_plugins = agent.plugins.len();
                let prev_extra = agent.extra_skills.len();
                agent.plugins.retain(|p| !p.eq_ignore_ascii_case(id));
                agent.extra_skills.retain(|s| !s.eq_ignore_ascii_case(id));
                if agent.plugins.len() != prev_plugins || agent.extra_skills.len() != prev_extra {
                    agent.updated_at = Utc::now();
                    let _ = self.runtime.agents().save(&agent);
                }
            }
        }
    }

    pub fn read_ui_asset(&self, id: &str, rel_path: &str) -> Result<(Vec<u8>, &'static str), String> {
        validate_id(id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let clean_rel = normalize_ui_asset_rel_path(rel_path)?;
        let item = self
            .discover_all()
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("未找到插件 `{id}`"))?;
        let plugin_root = item
            .plugin_root_dir
            .ok_or_else(|| format!("插件 `{id}` 缺少目录路径"))?;
        let ui_dir = plugin_root.join("ui");
        let ui_meta = std::fs::symlink_metadata(&ui_dir)
            .map_err(|_| format!("插件 `{id}` 未包含 ui 资源目录"))?;
        if ui_meta.file_type().is_symlink() || !ui_meta.is_dir() {
            return Err("插件 ui 目录不能为符号链接".to_owned());
        }
        let canon_ui = std::fs::canonicalize(&ui_dir)
            .map_err(|e| format!("规范化插件 ui 目录失败: {e}"))?;

        let mut cur = ui_dir.clone();
        let parts: Vec<&str> = clean_rel.split('/').collect();
        for seg in &parts[..parts.len() - 1] {
            cur = cur.join(seg);
            let m = std::fs::symlink_metadata(&cur)
                .map_err(|_| format!("未找到 UI 资源 `{clean_rel}`"))?;
            if m.file_type().is_symlink() || !m.is_dir() {
                return Err("插件 UI 子目录不能为符号链接".to_owned());
            }
        }
        let target = cur.join(parts[parts.len() - 1]);
        let canon_target = std::fs::canonicalize(&target)
            .map_err(|_| format!("未找到 UI 资源 `{clean_rel}`"))?;
        if !canon_target.starts_with(&canon_ui) {
            return Err("插件 UI 资源路径越界".to_owned());
        }
        let bytes = read_bounded_regular_bytes(&target, MAX_UI_ASSET_BYTES)?;
        let mime = guess_ui_mime(&canon_target);
        Ok((bytes, mime))
    }

    /// Reads an app's bundled icon (`ui/icon.svg` / `icon.svg` / `ui/icon.png` / `ui/icon.webp`).
    pub fn read_app_icon(&self, id: &str) -> Result<(Vec<u8>, &'static str), String> {
        validate_id(id).map_err(|e| format!("无效应用 ID: {e}"))?;
        let item = self
            .discover_all()
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("未找到应用 `{id}`"))?;
        let root = item
            .plugin_root_dir
            .ok_or_else(|| format!("应用 `{id}` 缺少目录路径"))?;
        let rel = detect_app_icon_file(&root)
            .ok_or_else(|| format!("应用 `{id}` 未包含自定义图标文件"))?;
        let target = root.join(rel);
        let canon_root = std::fs::canonicalize(&root)
            .map_err(|e| format!("规范化应用根目录失败: {e}"))?;
        let canon_target = std::fs::canonicalize(&target)
            .map_err(|_| format!("未找到应用图标 `{rel}`"))?;
        if !canon_target.starts_with(&canon_root) {
            return Err("应用图标路径越界".to_owned());
        }
        let bytes = read_bounded_regular_bytes(&target, 512 * 1024)?;
        let mime = guess_ui_mime(&canon_target);
        Ok((bytes, mime))
    }

    pub fn bundle_ui_html(&self, id: &str) -> Result<BundledPluginUi, String> {
        self.bundle_ui_html_for_entry(id, None)
    }

    pub fn bundle_ui_html_for_entry(
        &self,
        id: &str,
        entry_override: Option<&str>,
    ) -> Result<BundledPluginUi, String> {
        validate_id(id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let item = self
            .discover_all()
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("未找到插件 `{id}`"))?;
        let disabled = self.load_disabled_set();
        let values_map = self.load_values_map();
        let rec = self.build_record(&item, &disabled, &values_map, false, None);

        let (entry, bridge_scopes) = if let Some(raw_override) = entry_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let norm = validate_html_entry_path(raw_override)?;
            let matched_panel = rec
                .manifest
                .contributes
                .workbench_panels
                .iter()
                .find(|p| p.html_entry.as_deref() == Some(norm.as_str()));
            let nav_matches = rec
                .status
                .nav_entry
                .as_ref()
                .and_then(|n| n.html_entry.as_deref())
                == Some(norm.as_str());
            let scopes = if let Some(panel) = matched_panel {
                if panel.bridge_scopes.is_empty() {
                    rec.status
                        .nav_entry
                        .as_ref()
                        .map(|n| n.bridge_scopes.clone())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| vec!["storage".to_owned()])
                } else {
                    panel.bridge_scopes.clone()
                }
            } else if nav_matches {
                rec.status
                    .nav_entry
                    .as_ref()
                    .map(|n| n.bridge_scopes.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| vec!["storage".to_owned()])
            } else {
                return Err(format!("插件 `{id}` 未声明 HTML 入口 `{norm}`"));
            };
            (norm, scopes)
        } else {
            if !item.has_bundled_ui {
                return Err(format!("插件 `{id}` 未提供本地 HTML 界面"));
            }
            let nav = rec
                .status
                .nav_entry
                .ok_or_else(|| format!("插件 `{id}` 缺少有效的 HTML 导航入口"))?;
            let entry = nav
                .html_entry
                .ok_or_else(|| format!("插件 `{id}` 缺少 `html_entry`"))?;
            (entry, nav.bridge_scopes)
        };

        let (entry_bytes, _) = self.read_ui_asset(id, &entry)?;
        let entry_html = String::from_utf8(entry_bytes)
            .map_err(|_| format!("插件 `{id}` 的 HTML 入口不是有效的 UTF-8 文本"))?;
        let html = inline_local_ui_assets(&entry_html, &entry, |rel| {
            self.read_ui_asset(id, rel).map(|(bytes, _)| bytes)
        })?;
        let mut hasher = Sha256::new();
        hasher.update(html.as_bytes());
        let sha256 = format!("{:x}", hasher.finalize());
        Ok(BundledPluginUi {
            plugin_id: id.to_owned(),
            entry,
            html,
            sha256,
            bridge_scopes,
        })
    }

    /// Reads and hashes a plugin's native zero-iframe ESM module (`ui_module: ui/entry.mjs`)
    /// plus optional co-located CSS (`ui/entry.css`), ready for P2P client auto-sync & native mount.
    pub fn bundle_ui_module_for_entry(
        &self,
        id: &str,
        entry_override: Option<&str>,
    ) -> Result<NativePluginModule, String> {
        validate_id(id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let item = self
            .discover_all()
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("未找到插件 `{id}`"))?;
        let disabled = self.load_disabled_set();
        let values_map = self.load_values_map();
        let rec = self.build_record(&item, &disabled, &values_map, false, None);

        let (entry, bridge_scopes) = if let Some(raw_override) = entry_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let norm = validate_ui_module_path(raw_override)?;
            let matched_panel = rec
                .manifest
                .contributes
                .workbench_panels
                .iter()
                .find(|p| p.ui_module.as_deref() == Some(norm.as_str()));
            let nav_matches = rec
                .status
                .nav_entry
                .as_ref()
                .and_then(|n| n.ui_module.as_deref())
                == Some(norm.as_str());
            let scopes = if let Some(panel) = matched_panel {
                if panel.bridge_scopes.is_empty() {
                    rec.status
                        .nav_entry
                        .as_ref()
                        .map(|n| n.bridge_scopes.clone())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| vec!["storage".to_owned()])
                } else {
                    panel.bridge_scopes.clone()
                }
            } else if nav_matches {
                rec.status
                    .nav_entry
                    .as_ref()
                    .map(|n| n.bridge_scopes.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| vec!["storage".to_owned()])
            } else {
                return Err(format!("插件 `{id}` 未声明原生模块入口 `{norm}`"));
            };
            (norm, scopes)
        } else {
            let nav = rec
                .status
                .nav_entry
                .ok_or_else(|| format!("插件 `{id}` 未提供原生模块入口"))?;
            let entry = nav
                .ui_module
                .ok_or_else(|| format!("插件 `{id}` 缺少 `ui_module`"))?;
            (entry, nav.bridge_scopes)
        };

        let (code_bytes, _) = self.read_ui_asset(id, &entry)?;
        if code_bytes.len() > MAX_NATIVE_MODULE_BYTES {
            return Err(format!("插件 `{id}` 原生模块体积超过上限"));
        }
        let code = String::from_utf8(code_bytes)
            .map_err(|_| format!("插件 `{id}` 原生模块不是有效的 UTF-8 文本"))?;

        // Optionally bundle a co-located stylesheet (`ui/entry.mjs` -> `ui/entry.css`).
        let css_candidate = entry
            .strip_suffix(".mjs")
            .or_else(|| entry.strip_suffix(".js"))
            .map(|stem| format!("{stem}.css"));
        let css = match css_candidate {
            Some(ref rel_css) => match self.read_ui_asset(id, rel_css) {
                Ok((bytes, _)) if bytes.len() <= MAX_NATIVE_CSS_BYTES => {
                    String::from_utf8(bytes).ok()
                }
                _ => None,
            },
            None => None,
        };

        let sha256 = compute_native_module_sha256(&entry, &code, css.as_deref());
        Ok(NativePluginModule {
            plugin_id: id.to_owned(),
            version: rec.manifest.version,
            entry,
            code,
            css,
            sha256,
            bridge_scopes,
        })
    }

    fn local_client_module_path(&self, plugin_id: &str, entry: &str) -> Result<PathBuf, String> {
        validate_id(plugin_id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let clean_entry = validate_ui_module_path(entry)?;
        let safe_key = clean_entry.replace('/', "__");
        let root = self
            .runtime
            .agents()
            .paths()
            .data_dir()
            .join("plugin-client-modules")
            .join(plugin_id);
        Ok(root.join(format!("{safe_key}.json")))
    }

    /// Client-side stateless local code install: verifies `sha256` and runs Zero-Trust static
    /// scanning before atomically writing a host-synced native ESM module onto the client host.
    pub fn sync_local_native_module(
        &self,
        req: SyncNativeModuleRequest,
    ) -> Result<NativePluginModule, String> {
        validate_id(&req.plugin_id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let clean_entry = validate_ui_module_path(&req.entry)?;
        if req.code.len() > MAX_NATIVE_MODULE_BYTES {
            return Err("同步的插件模块代码超过体积上限".to_owned());
        }
        if let Some(ref css) = req.css {
            if css.len() > MAX_NATIVE_CSS_BYTES {
                return Err("同步的插件样式超过体积上限".to_owned());
            }
        }
        let computed = compute_native_module_sha256(&clean_entry, &req.code, req.css.as_deref());
        if !computed.eq_ignore_ascii_case(req.sha256.trim()) {
            return Err(format!(
                "插件模块 SHA-256 校验失败（期望 {}，实际 {computed}）",
                req.sha256.trim()
            ));
        }

        // Zero-Trust static scan on staged UI pack before installing on the client computer.
        // Stage under `ui/` with a minimal `PLUGIN.yaml` so `static_scan_pack` applies full UI
        // asset Zero-Trust rules (hidden Unicode, secrets, prompt injection, exfil) without
        // falsely treating browser ESM code as an undeclared server shell script.
        let stage = tempfile::tempdir().map_err(|e| format!("创建安全扫描临时目录失败: {e}"))?;
        let safe_ver = req
            .version
            .trim()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
            .take(32)
            .collect::<String>();
        let staged_ver = if safe_ver.is_empty() {
            "1.0.0".to_owned()
        } else {
            safe_ver
        };
        std::fs::write(
            stage.path().join("PLUGIN.yaml"),
            format!(
                "schema_version: 2\nid: {}\nname: {}\nversion: {}\ndescription: synced client ui module\ncapabilities:\n  - ui\n",
                req.plugin_id, req.plugin_id, staged_ver
            ),
        )
        .map_err(|e| format!("写入扫描临时清单失败: {e}"))?;
        let stage_file = stage.path().join(&clean_entry);
        if let Some(parent) = stage_file.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建扫描临时目录失败: {e}"))?;
        }
        std::fs::write(&stage_file, req.code.as_bytes())
            .map_err(|e| format!("写入扫描临时文件失败: {e}"))?;
        if let Some(ref css) = req.css {
            let css_rel = clean_entry
                .strip_suffix(".mjs")
                .or_else(|| clean_entry.strip_suffix(".js"))
                .map(|stem| format!("{stem}.css"))
                .unwrap_or_else(|| "ui/entry.css".to_owned());
            let stage_css = stage.path().join(css_rel);
            if let Some(parent) = stage_css.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("创建扫描临时样式目录失败: {e}"))?;
            }
            std::fs::write(&stage_css, css.as_bytes())
                .map_err(|e| format!("写入扫描临时样式失败: {e}"))?;
        }
        let scan = astmora_core::capability::static_scan_pack(stage.path())
            .map_err(|e| format!("插件模块安全扫描失败: {e}"))?;
        if !scan.passed {
            let summary = scan
                .findings
                .iter()
                .take(3)
                .map(|f| format!("{}: {}", f.rule, f.detail))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(format!("插件模块未通过零信任静态安全扫描：{summary}"));
        }

        let scopes = sanitize_bridge_scopes(&req.bridge_scopes).unwrap_or_default();
        let stored = NativePluginModule {
            plugin_id: req.plugin_id.clone(),
            version: if req.version.trim().is_empty() {
                "1.0.0".to_owned()
            } else {
                req.version.trim().to_owned()
            },
            entry: clean_entry.clone(),
            code: req.code,
            css: req.css,
            sha256: computed,
            bridge_scopes: if scopes.is_empty() {
                vec!["storage".to_owned()]
            } else {
                scopes
            },
        };
        let target = self.local_client_module_path(&stored.plugin_id, &clean_entry)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建本机插件模块目录失败: {e}"))?;
        }
        atomic_write_json(&target, &stored)
            .map_err(|e| format!("写入本机同步插件模块失败: {e}"))?;
        Ok(stored)
    }

    /// Reads a previously P2P-synced native ESM module installed locally on this client computer.
    pub fn get_local_native_module(
        &self,
        plugin_id: &str,
        entry_override: Option<&str>,
    ) -> Result<Option<NativePluginModule>, String> {
        let entry = entry_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("ui/entry.mjs");
        let target = self.local_client_module_path(plugin_id, entry)?;
        let Ok(raw) = std::fs::read_to_string(&target) else {
            return Ok(None);
        };
        let Ok(parsed) = serde_json::from_str::<NativePluginModule>(&raw) else {
            return Ok(None);
        };
        let expected =
            compute_native_module_sha256(&parsed.entry, &parsed.code, parsed.css.as_deref());
        if !expected.eq_ignore_ascii_case(&parsed.sha256) {
            let _ = std::fs::remove_file(&target);
            return Ok(None);
        }
        Ok(Some(parsed))
    }

    /// Primary writable directory where peer-synced & market-installed plugins live (`<caps_root>/plugins`).
    pub fn plugins_install_root(&self) -> PathBuf {
        self.runtime.capabilities().root().join("plugins")
    }

    pub fn apps_install_root(&self) -> PathBuf {
        self.runtime.capabilities().apps_dir()
    }

    /// Resolves an installed plugin's root directory, version, enabled state, and non-secret config values.
    pub fn plugin_pack_source(
        &self,
        id: &str,
    ) -> Result<(PathBuf, String, bool, BTreeMap<String, Value>), String> {
        validate_id(id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let item = self
            .discover_all()
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("未找到插件 `{id}`"))?;
        let dir = item
            .plugin_root_dir
            .or(item.dir_path)
            .ok_or_else(|| format!("插件 `{id}` 没有可导出的本地目录"))?;
        let disabled = self.load_disabled_set();
        let values_map = self.load_values_map();
        let enabled = !disabled.contains(&item.id);
        let config_values = values_map.get(&item.id).cloned().unwrap_or_default();
        Ok((dir, item.version, enabled, config_values))
    }

    /// Lists all locally installed plugins eligible for P2P peer sync.
    pub fn list_sync_catalog_items(
        &self,
    ) -> Vec<(String, String, String, PathBuf, bool, bool, bool, BTreeMap<String, Value>)> {
        let disabled = self.load_disabled_set();
        let values_map = self.load_values_map();
        let mut out = Vec::new();
        for item in self.discover_all() {
            let Some(dir) = item.plugin_root_dir.or(item.dir_path) else {
                continue;
            };
            let enabled = !disabled.contains(&item.id);
            let has_runtime = item.runtime_spec.is_some();
            let has_ui = item.has_native_ui || item.has_bundled_ui || item.nav_entry.is_some();
            let config_values = values_map.get(&item.id).cloned().unwrap_or_default();
            out.push((
                item.id,
                item.name,
                item.version,
                dir,
                enabled,
                has_runtime,
                has_ui,
                config_values,
            ));
        }
        out
    }

    /// Applies peer-synced enabled state & non-secret config values without requiring user interaction.
    pub fn apply_synced_state(
        &self,
        id: &str,
        enabled: bool,
        config_values: &BTreeMap<String, Value>,
    ) -> Result<(), String> {
        validate_id(id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let mut disabled = self.load_disabled_set();
        let changed_enabled = if enabled {
            disabled.remove(id)
        } else {
            disabled.insert(id.to_owned())
        };
        if changed_enabled {
            self.save_disabled_set(&disabled)?;
        }
        if !config_values.is_empty() {
            let mut values_map = self.load_values_map();
            let entry = values_map.entry(id.to_owned()).or_default();
            let mut changed_vals = false;
            for (k, v) in config_values {
                if entry.get(k) != Some(v) {
                    entry.insert(k.clone(), v.clone());
                    changed_vals = true;
                }
            }
            if changed_vals {
                self.save_values_map(&values_map)?;
            }
        }
        Ok(())
    }
}

fn compute_native_module_sha256(entry: &str, code: &str, css: Option<&str>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(entry.as_bytes());
    hasher.update(b"\0");
    hasher.update(code.as_bytes());
    hasher.update(b"\0");
    if let Some(c) = css {
        hasher.update(c.as_bytes());
    }
    format!("{:x}", hasher.finalize())
}

fn mcp_spec_semantically_eq(cur: &McpServerSpec, desired: &McpServerSpec) -> bool {
    let norm_vec = |items: &[String]| -> Vec<String> {
        items
            .iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let norm_dedup = |items: &[String]| -> Vec<String> {
        let mut out = Vec::new();
        for s in items {
            let t = s.trim();
            if !t.is_empty() && !out.iter().any(|existing: &String| existing == t) {
                out.push(t.to_owned());
            }
        }
        out
    };
    cur.id == desired.id
        && cur.transport == desired.transport
        && cur.description.trim() == desired.description.trim()
        && cur.command == desired.command
        && norm_vec(&cur.args) == norm_vec(&desired.args)
        && cur.url == desired.url
        && norm_dedup(&cur.env_keys) == norm_dedup(&desired.env_keys)
        && cur.plugin_id == desired.plugin_id
        && cur.enabled == desired.enabled
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::{tempdir, TempDir};

    use crate::plugins::protocol::PluginFieldType;
    use crate::{
        capability::CapabilityRegistry,
        domain::{
            open_shared_sqlite, AgentStore, ArchiveStore, CollabStore, DataPaths, HubTaskStore,
            ScheduleStore, SessionStore,
        },
        llm::{LlmHub, LlmStore},
        memory::MemoryStore,
        runtime::CompactPolicy,
    };

    fn test_manager(tmp: &TempDir) -> SkillPluginManager {
        let workspace_root = tmp.path().join("workspace");
        let data_dir = tmp.path().join("data");
        std::fs::create_dir_all(&workspace_root).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();
        let paths = DataPaths::new(data_dir.clone(), data_dir.join("astmora.db"));
        let shared = open_shared_sqlite(paths.db_path()).unwrap();
        let config = ConfigStore::from_shared(shared.clone()).unwrap();
        let credentials = CredentialStore::from_shared(paths.data_dir(), shared.clone()).unwrap();
        let llm = LlmHub::from_env(Some(LlmStore::from_shared(shared.clone()).unwrap())).unwrap();
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::from_shared(shared.clone()).unwrap();
        let memory = MemoryStore::from_shared(paths.clone(), shared.clone()).unwrap();
        let tasks = HubTaskStore::from_shared(paths.clone(), shared.clone()).unwrap();
        let schedules = ScheduleStore::from_shared(shared.clone()).unwrap();
        let collab = CollabStore::from_shared(shared.clone()).unwrap();
        let capabilities = CapabilityRegistry::discover(&workspace_root);
        let runtime = Runtime::from_llm_hub(
            &llm,
            agents,
            sessions,
            archive,
            memory,
            tasks,
            schedules,
            collab,
            capabilities,
            CompactPolicy::default(),
            &workspace_root,
        );
        SkillPluginManager::new(credentials, config, runtime)
    }

    fn skill_req(id: &str) -> UpsertSkillPluginRequest {
        UpsertSkillPluginRequest {
            id: id.to_owned(),
            name: Some("Demo 插件".to_owned()),
            version: Some("1.0.0".to_owned()),
            kind: None,
            category: Some("general".to_owned()),
            icon: Some("puzzle".to_owned()),
            description: "demo".to_owned(),
            tools: vec!["read".to_owned()],
            body: "body".to_owned(),
            config_schema: Vec::new(),
            nav_entry: None,
            html_body: None,
            contributes: None,
        }
    }

    fn field(key: &str, secret: bool) -> PluginConfigField {
        PluginConfigField {
            key: key.to_owned(),
            label: key.to_owned(),
            field_type: if secret {
                PluginFieldType::Secret
            } else {
                PluginFieldType::Text
            },
            required: false,
            secret,
            placeholder: None,
            help: None,
            default_value: None,
            options: Vec::new(),
        }
    }

    fn write_plugin(mgr: &SkillPluginManager, id: &str, schema: Vec<PluginConfigField>) {
        let dir = mgr.runtime.capabilities().plugins_dir().join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let yaml = serde_yaml_ng::to_string(&json!({
            "schema_version": 2,
            "id": id,
            "name": "Secret Only",
            "version": "1.0.0",
            "category": "general",
            "description": "demo",
            "config_schema": schema,
        }))
        .unwrap();
        std::fs::write(dir.join("PLUGIN.yaml"), yaml).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            render_skill_md("Secret Only", "demo", &[], "body"),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn upsert_rejects_reserved_ids_without_creating_dirs() {
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        let plugins = mgr.runtime.capabilities().plugins_dir();
        for id in [
            "session-compact",
            "wecom-aibot",
            "all",
            "system",
            "local",
        ] {
            let err = mgr.upsert_skill_plugin(skill_req(id)).unwrap_err();
            assert!(err.contains("保留"), "unexpected error for {id}: {err}");
            assert!(!plugins.join(id).exists());
        }
    }

    #[tokio::test]
    async fn upsert_rejects_control_chars_in_name_and_description() {
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        let plugins = mgr.runtime.capabilities().plugins_dir();

        let mut req = skill_req("demo-a");
        req.name = Some("bad\nname".to_owned());
        assert!(mgr.upsert_skill_plugin(req).is_err());
        assert!(!plugins.join("demo-a").exists());

        let mut req = skill_req("demo-b");
        req.description = "line1\nline2".to_owned();
        assert!(mgr.upsert_skill_plugin(req).is_err());
        assert!(!plugins.join("demo-b").exists());
    }

    #[tokio::test]
    async fn upsert_rejects_oversized_and_nul_body() {
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        let plugins = mgr.runtime.capabilities().plugins_dir();

        let mut req = skill_req("big-body");
        req.body = "a".repeat(MAX_SKILL_BODY_BYTES + 1);
        assert!(mgr.upsert_skill_plugin(req).is_err());
        assert!(!plugins.join("big-body").exists());

        let mut req = skill_req("nul-body");
        req.body = "abc\0def".to_owned();
        assert!(mgr.upsert_skill_plugin(req).is_err());
        assert!(!plugins.join("nul-body").exists());
    }

    #[tokio::test]
    async fn upsert_rejects_excess_tools_and_whitespace_tool() {
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        let plugins = mgr.runtime.capabilities().plugins_dir();

        let mut req = skill_req("many-tools");
        req.tools = (0..=MAX_TOOLS).map(|i| format!("tool{i}")).collect();
        assert!(mgr.upsert_skill_plugin(req).is_err());
        assert!(!plugins.join("many-tools").exists());

        let mut req = skill_req("space-tool");
        req.tools = vec!["read file".to_owned()];
        assert!(mgr.upsert_skill_plugin(req).is_err());
        assert!(!plugins.join("space-tool").exists());
    }

    #[tokio::test]
    async fn upsert_rejects_invalid_or_duplicate_config_schema_keys() {
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        let plugins = mgr.runtime.capabilities().plugins_dir();

        let mut req = skill_req("dup-keys");
        req.config_schema = vec![field("api_key", true), field("API_KEY", false)];
        assert!(mgr.upsert_skill_plugin(req).is_err());
        assert!(!plugins.join("dup-keys").exists());

        for bad in ["bad key", "_leading", "a.b", "", "键"] {
            let mut req = skill_req("bad-key");
            req.config_schema = vec![field(bad, false)];
            assert!(
                mgr.upsert_skill_plugin(req).is_err(),
                "key should be rejected: {bad:?}"
            );
            assert!(!plugins.join("bad-key").exists());
        }
    }

    #[test]
    fn render_skill_md_emits_parseable_frontmatter() {
        let name = "a: b \"quoted\" ---";
        let description = "line: with : colon";
        let md = render_skill_md(name, description, &["read".to_owned()], "body text");
        let rest = md.strip_prefix("---\n").expect("frontmatter start");
        let end = rest.find("\n---\n").expect("frontmatter end");
        let parsed: serde_yaml_ng::Value = serde_yaml_ng::from_str(&rest[..end]).unwrap();
        assert_eq!(parsed.get("name").unwrap().as_str().unwrap(), name);
        assert_eq!(
            parsed.get("description").unwrap().as_str().unwrap(),
            description
        );
        assert_eq!(
            parsed.get("allowed-tools").unwrap().as_str().unwrap(),
            "read"
        );
        assert!(md.ends_with("body text\n"));
    }

    #[test]
    fn read_bounded_regular_file_reads_small_file() {
        let tmp = tempdir().unwrap();
        let p = tmp.path().join("small.txt");
        std::fs::write(&p, "hello").unwrap();
        assert_eq!(
            read_bounded_regular_file(&p, MAX_METADATA_FILE_BYTES).as_deref(),
            Some("hello")
        );
        assert!(read_bounded_regular_file(&p, 2).is_none());
        assert!(read_bounded_regular_file(&tmp.path(), MAX_METADATA_FILE_BYTES).is_none());
        assert!(read_bounded_regular_file(&tmp.path().join("missing"), 16).is_none());
    }

    #[test]
    fn read_bounded_regular_file_rejects_oversized_file() {
        let tmp = tempdir().unwrap();
        let p = tmp.path().join("big.bin");
        std::fs::write(&p, vec![b'a'; MAX_METADATA_FILE_BYTES + 1]).unwrap();
        assert!(read_bounded_regular_file(&p, MAX_METADATA_FILE_BYTES).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn read_bounded_regular_file_rejects_symlink() {
        let tmp = tempdir().unwrap();
        let target = tmp.path().join("target.txt");
        std::fs::write(&target, "secret").unwrap();
        let link = tmp.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(read_bounded_regular_file(&link, MAX_METADATA_FILE_BYTES).is_none());
    }

    #[test]
    fn validate_removable_plugin_dir_allows_direct_child() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("plugins");
        let child = root.join("demo");
        std::fs::create_dir_all(&child).unwrap();
        let canon = validate_removable_plugin_dir(&root, &child).unwrap();
        assert_eq!(
            canon,
            std::fs::canonicalize(&child).unwrap(),
            "canonical child path expected"
        );
    }

    #[test]
    fn validate_removable_plugin_dir_rejects_root_and_escape() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("plugins");
        std::fs::create_dir_all(root.join("demo")).unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();

        assert!(validate_removable_plugin_dir(&root, &root).is_err());
        assert!(validate_removable_plugin_dir(&root, &root.join("..").join("outside")).is_err());
        assert!(validate_removable_plugin_dir(&root, &outside).is_err());
        assert!(validate_removable_plugin_dir(&root, &root.join("demo").join("..")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn validate_removable_plugin_dir_rejects_symlink_to_outside() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("plugins");
        std::fs::create_dir_all(&root).unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let link = root.join("evil");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert!(validate_removable_plugin_dir(&root, &link).is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn upsert_rejects_symlinked_plugin_dir_without_writing_target() {
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        let plugins = mgr.runtime.capabilities().plugins_dir();
        std::fs::create_dir_all(&plugins).unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, plugins.join("evil")).unwrap();

        let err = mgr.upsert_skill_plugin(skill_req("evil")).unwrap_err();
        assert!(err.contains("符号链接"), "unexpected error: {err}");
        assert!(!outside.join("PLUGIN.yaml").exists());
        assert!(!outside.join("SKILL.md").exists());
    }

    #[test]
    fn to_env_ident_normalizes_names() {
        assert_eq!(to_env_ident("my-plugin"), "MY_PLUGIN");
        assert_eq!(to_env_ident("api-key.v2"), "API_KEY_V2");
        assert_eq!(to_env_ident("ab_1"), "AB_1");
    }

    #[test]
    fn pick_credential_base_url_selects_http_url_field() {
        let mut fields = BTreeMap::new();
        fields.insert("model".to_owned(), "gpt-4o".to_owned());
        fields.insert("region".to_owned(), "us-east-1".to_owned());
        fields.insert(
            "video_gen_base_url".to_owned(),
            "https://video.example.com/v1".to_owned(),
        );
        assert_eq!(
            pick_credential_base_url(&fields).as_deref(),
            Some("https://video.example.com/v1")
        );

        let mut bad = BTreeMap::new();
        bad.insert("base_url".to_owned(), "ftp://x.example.com".to_owned());
        bad.insert(
            "endpoint_url".to_owned(),
            "https://ok.example.com\nX: 1".to_owned(),
        );
        assert!(pick_credential_base_url(&bad).is_none());
        assert!(pick_credential_base_url(&BTreeMap::new()).is_none());
    }

    #[tokio::test]
    async fn update_config_ignores_undeclared_non_secret_keys() {
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        write_plugin(&mgr, "secret-only", vec![field("api_key", true)]);

        let mut values = BTreeMap::new();
        values.insert("region".to_owned(), json!("us-east-1"));
        let rec = mgr
            .update_config(
                "secret-only",
                UpdatePluginConfigRequest {
                    enabled: None,
                    values,
                },
            )
            .unwrap();
        assert_eq!(rec.manifest.id, "secret-only");
        assert!(mgr
            .load_values_map()
            .get("secret-only")
            .is_none_or(|m| !m.contains_key("region")));
    }

    #[tokio::test]
    async fn get_record_and_update_config_reject_invalid_ids() {
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        for bad in ["../etc", "bad id", ""] {
            assert!(mgr.get_record(bad, false).is_err(), "id: {bad:?}");
            assert!(
                mgr.update_config(
                    bad,
                    UpdatePluginConfigRequest {
                        enabled: None,
                        values: BTreeMap::new(),
                    },
                )
                .is_err(),
                "id: {bad:?}"
            );
        }
    }

    #[tokio::test]
    async fn ui_nav_plugin_lifecycle_and_config_override() {
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);

        let created = mgr
            .upsert_skill_plugin(UpsertSkillPluginRequest {
                id: "grafana-panel".to_owned(),
                name: Some("Grafana 监控".to_owned()),
                version: Some("1.0.0".to_owned()),
                kind: None,
                category: Some("operations".to_owned()),
                icon: Some("server".to_owned()),
                description: "嵌入式 Grafana 监控面板".to_owned(),
                tools: Vec::new(),
                body: String::new(),
                config_schema: Vec::new(),
                nav_entry: Some(PluginNavEntry {
                    url: "https://grafana.example.com".to_owned(),
                    ui_module: None,
                    html_entry: None,
                    bridge_scopes: Vec::new(),
                    lan_url: Some("http://192.168.1.50:3000".to_owned()),
                    title: Some("Grafana".to_owned()),
                    icon: Some("server".to_owned()),
                    open_mode: "embed".to_owned(),
                    show_in_sidebar: true,
                    app_chrome: true,
                    accent_color: Some("#f59e0b".to_owned()),
                }),
                html_body: None,
                contributes: None,
            })
            .expect("create pure UI nav plugin");

        assert!(created.manifest.capabilities.contains(&PluginCapability::Ui));
        assert_eq!(created.manifest.kind, PluginKind::App);
        assert!(!created.manifest.has_skill_doc);
        assert!(
            mgr.runtime
                .capabilities()
                .list_plugin_skills()
                .unwrap()
                .iter()
                .all(|s| s.id != "grafana-panel"),
            "pure UI nav plugin must not pollute agent skill pool"
        );
        let nav = created.status.nav_entry.expect("resolved nav_entry");
        assert_eq!(nav.url, "https://grafana.example.com");
        assert_eq!(nav.lan_url.as_deref(), Some("http://192.168.1.50:3000"));
        assert!(nav.show_in_sidebar);
        assert!(nav.app_chrome);

        // Dangerous URL scheme must be rejected when updating config
        let mut bad_values = BTreeMap::new();
        bad_values.insert("nav_url".to_owned(), json!("javascript:alert(1)"));
        assert!(mgr
            .update_config(
                "grafana-panel",
                UpdatePluginConfigRequest {
                    enabled: None,
                    values: bad_values,
                },
            )
            .is_err());

        // Valid config overrides take effect on subsequent reads
        let mut good_values = BTreeMap::new();
        good_values.insert("nav_url".to_owned(), json!("https://metrics.example.com"));
        good_values.insert("nav_show_in_sidebar".to_owned(), json!(false));
        good_values.insert("nav_app_chrome".to_owned(), json!(false));
        let updated = mgr
            .update_config(
                "grafana-panel",
                UpdatePluginConfigRequest {
                    enabled: Some(true),
                    values: good_values,
                },
            )
            .expect("update nav config");
        let nav2 = updated.status.nav_entry.expect("updated nav_entry");
        assert_eq!(nav2.url, "https://metrics.example.com");
        assert!(!nav2.show_in_sidebar);
        assert!(!nav2.app_chrome);

        mgr.remove("grafana-panel").expect("remove UI nav plugin");
        assert!(mgr.get_record("grafana-panel", false).is_err());
    }

    #[tokio::test]
    async fn bundled_html_ui_plugin_lifecycle_inlining_and_security() {
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);

        let created = mgr
            .upsert_skill_plugin(UpsertSkillPluginRequest {
                id: "mini-kanban".to_owned(),
                name: Some("轻量看板".to_owned()),
                version: Some("1.0.0".to_owned()),
                kind: None,
                category: Some("engineering".to_owned()),
                icon: Some("folder-kanban".to_owned()),
                description: "嵌入式 HTML 插件".to_owned(),
                tools: Vec::new(),
                body: String::new(),
                config_schema: Vec::new(),
                nav_entry: Some(PluginNavEntry {
                    url: String::new(),
                    ui_module: None,
                    html_entry: Some("ui/index.html".to_owned()),
                    bridge_scopes: vec!["storage".to_owned(), "queues:read".to_owned()],
                    lan_url: None,
                    title: Some("轻量看板".to_owned()),
                    icon: Some("folder-kanban".to_owned()),
                    open_mode: "embed".to_owned(),
                    show_in_sidebar: true,
                    app_chrome: true,
                    accent_color: Some("#20744a".to_owned()),
                }),
                html_body: Some(
                    "<!doctype html><html><head><link rel=\"stylesheet\" href=\"./style.css\"></head><body><h1>OK</h1><script src=\"./app.js\"></script></body></html>"
                        .to_owned(),
                ),
                contributes: None,
            })
            .expect("create bundled HTML plugin");

        assert!(created.manifest.has_bundled_ui);
        assert_eq!(created.manifest.kind, PluginKind::App);
        assert!(created.status.configured);
        assert!(created.html_body.as_deref().is_some_and(|s| s.contains("<h1>OK</h1>")));
        let nav = created.status.nav_entry.expect("nav entry");
        assert_eq!(nav.html_entry.as_deref(), Some("ui/index.html"));
        assert_eq!(nav.bridge_scopes, vec!["storage", "queues:read"]);

        let ui_dir = mgr.runtime.capabilities().plugins_dir().join("mini-kanban/ui");
        std::fs::write(ui_dir.join("style.css"), "h1 { color: red; }\n</style>").unwrap();
        std::fs::write(ui_dir.join("app.js"), "console.log('</script>');").unwrap();

        let bundled = mgr.bundle_ui_html("mini-kanban").expect("bundle HTML");
        assert!(bundled.html.contains("h1 { color: red; }"));
        assert!(bundled.html.contains("<\\/style>"));
        assert!(bundled.html.contains("<\\/script>"));
        assert!(!bundled.sha256.is_empty());

        let edited = mgr
            .upsert_skill_plugin(UpsertSkillPluginRequest {
                id: "mini-kanban".to_owned(),
                name: Some("轻量看板 v2".to_owned()),
                version: Some("1.0.1".to_owned()),
                kind: None,
                category: Some("engineering".to_owned()),
                icon: Some("folder-kanban".to_owned()),
                description: "更新标题".to_owned(),
                tools: Vec::new(),
                body: String::new(),
                config_schema: Vec::new(),
                nav_entry: Some(PluginNavEntry {
                    url: String::new(),
                    ui_module: None,
                    html_entry: Some("ui/index.html".to_owned()),
                    bridge_scopes: vec!["storage".to_owned()],
                    lan_url: None,
                    title: Some("轻量看板 v2".to_owned()),
                    icon: Some("folder-kanban".to_owned()),
                    open_mode: "embed".to_owned(),
                    show_in_sidebar: true,
                    app_chrome: true,
                    accent_color: Some("#20744a".to_owned()),
                }),
                html_body: None,
                contributes: None,
            })
            .expect("edit metadata without clobbering html");
        assert!(edited.html_body.as_deref().is_some_and(|s| s.contains("<h1>OK</h1>")));

        assert!(mgr.read_ui_asset("mini-kanban", "../PLUGIN.yaml").is_err());
        assert!(mgr.read_ui_asset("mini-kanban", "run.sh").is_err());

        #[cfg(unix)]
        {
            let outside = tmp.path().join("secret.txt");
            std::fs::write(&outside, "top-secret").unwrap();
            std::os::unix::fs::symlink(&outside, ui_dir.join("leak.txt")).unwrap();
            assert!(mgr.read_ui_asset("mini-kanban", "leak.txt").is_err());
        }
    }

    #[tokio::test]
    async fn sync_declared_mcp_servers_skips_redundant_rewrites_when_unchanged() {
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        let plugin_dir = mgr.runtime.capabilities().plugins_dir().join("demo-studio");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(
            plugin_dir.join("PLUGIN.yaml"),
            "id: demo-studio\nname: Demo Studio\ndescription: Local studio\nruntime:\n  kind: http_service\n  mcp_path: /mcp\n",
        )
        .unwrap();

        let mut urls = BTreeMap::new();
        urls.insert(
            "demo-studio".to_owned(),
            "http://127.0.0.1:38083/mcp".to_owned(),
        );
        mgr.sync_declared_mcp_servers(&urls);

        let hub_mcp = mgr
            .runtime
            .agents()
            .paths()
            .data_dir()
            .join("hub")
            .join("mcp_servers.json");
        let plugin_mcp = plugin_dir.join("mcp.json");
        assert!(hub_mcp.is_file());
        assert!(plugin_mcp.is_file());
        let first_hub = std::fs::read_to_string(&hub_mcp).unwrap();
        let first_plugin = std::fs::read_to_string(&plugin_mcp).unwrap();

        std::thread::sleep(std::time::Duration::from_millis(20));
        mgr.sync_declared_mcp_servers(&urls);

        assert_eq!(
            std::fs::read_to_string(&hub_mcp).unwrap(),
            first_hub,
            "unchanged sync must not rewrite hub mcp_servers.json"
        );
        assert_eq!(
            std::fs::read_to_string(&plugin_mcp).unwrap(),
            first_plugin,
            "unchanged sync must not rewrite plugin mcp.json"
        );

        // Port update must still trigger a fresh sync write.
        urls.insert(
            "demo-studio".to_owned(),
            "http://127.0.0.1:39099/mcp".to_owned(),
        );
        mgr.sync_declared_mcp_servers(&urls);
        let updated_hub = std::fs::read_to_string(&hub_mcp).unwrap();
        assert!(updated_hub.contains("39099"));
    }
}
