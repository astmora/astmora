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
    capability::{infer_capability_category, SkillDoc},
    config::{ConfigStore, UpsertConfigItem},
    domain::{
        atomic_write_bytes, validate_id, CredentialKind, CredentialScope, CredentialStore,
        UpsertCredentialRequest,
    },
    runtime::Runtime,
};

use super::protocol::{
    normalize_nav_open_mode, sanitize_bridge_scopes, validate_html_entry_path,
    validate_nav_http_url, PluginBadge, PluginBadgeTone, PluginCapability, PluginConfigField,
    PluginExternalLink, PluginFieldOption, PluginFieldType, PluginManifest, PluginNavEntry,
    PluginRecord, PluginStatusSnapshot, PluginTone, UpdatePluginConfigRequest,
    UpsertSkillPluginRequest, PLUGIN_PROTOCOL_SCHEMA_VERSION,
};

pub const CONFIG_KEY_DISABLED_PLUGINS_JSON: &str = "ASTMORA_DISABLED_PLUGINS_JSON";
pub const CONFIG_KEY_SKILL_PLUGIN_VALUES_JSON: &str = "ASTMORA_SKILL_PLUGIN_VALUES_JSON";
const RESERVED_SKILL_PLUGIN_IDS: &[&str] = &[
    "all",
    "system",
    "local",
    "moralink-device",
    "moralink-ops",
    "wecom-aibot",
    "session-compact",
    "moralink",
];
const MAX_SKILL_BODY_BYTES: usize = 256 * 1024;
const MAX_HTML_BODY_BYTES: usize = 1024 * 1024;
const MAX_UI_ASSET_BYTES: usize = 2 * 1024 * 1024;
const MAX_BUNDLED_HTML_BYTES: usize = 4 * 1024 * 1024;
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
    config_schema: Vec<PluginConfigField>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nav_entry: Option<PluginNavEntry>,
}

fn default_plugin_yaml_schema() -> u32 {
    2
}

#[derive(Clone, Debug)]
struct DiscoveredSkillPlugin {
    id: String,
    name: String,
    version: String,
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
    has_bundled_ui: bool,
    market_meta: Option<MarketInstalledMeta>,
    dir_path: Option<PathBuf>,
    plugin_root_dir: Option<PathBuf>,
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
    let raw_html_entry = raw
        .html_entry
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (url, lan_url, html_entry, bridge_scopes, open_mode) = if let Some(entry) = raw_html_entry
    {
        let clean_entry = validate_html_entry_path(entry)?;
        let mut scopes = sanitize_bridge_scopes(&raw.bridge_scopes)?;
        if scopes.is_empty() {
            scopes.push("storage".to_owned());
        }
        let clean_url = if raw.url.trim().is_empty() {
            String::new()
        } else {
            validate_nav_http_url(&raw.url)?
        };
        (clean_url, None, Some(clean_entry), scopes, "embed".to_owned())
    } else {
        let url = validate_nav_http_url(&raw.url)?;
        let lan_url = match raw.lan_url.as_deref().map(str::trim) {
            Some(s) if !s.is_empty() => Some(validate_nav_http_url(s)?),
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
    if nav.html_entry.is_none() {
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

    if let Some(html_entry) = base
        .and_then(|b| b.html_entry.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| validate_html_entry_path(s).ok())
    {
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
            html_entry: Some(html_entry),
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

    let url = validate_nav_http_url(&raw_url).ok()?;
    let lan_url = cfg_str("nav_lan_url")
        .or_else(|| {
            base.and_then(|b| b.lan_url.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .and_then(|u| validate_nav_http_url(&u).ok());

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

fn is_regular_non_symlink_ui_file(plugin_dir: &Path, rel_entry: &str) -> bool {
    let Ok(clean) = validate_html_entry_path(rel_entry) else {
        return false;
    };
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
    let stripped = clean.strip_prefix("ui/").unwrap_or(&clean);
    let mut cur = plugin_dir.join("ui");
    let parts: Vec<&str> = stripped.split('/').collect();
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
    if meta.file_type().is_symlink()
        || !meta.is_file()
        || meta.len() > MAX_HTML_BODY_BYTES as u64
    {
        return false;
    }
    std::fs::canonicalize(&target).is_ok_and(|c| c.starts_with(&canon_ui))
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
        let has_bundled_ui = bundled_entry.is_some();
        if let Some(ref entry) = bundled_entry {
            nav_entry = Some(merge_bundled_nav_entry(nav_entry, entry, &name, &icon));
        }
        let mut config_schema = plugin_yaml
            .map(|y| y.config_schema)
            .unwrap_or_default();
        if let Some(ref nav) = nav_entry {
            config_schema = merge_nav_config_schema(config_schema, nav);
        }

        let has_nav_schema = config_schema.iter().any(|f| f.key == "nav_url");
        if (nav_entry.is_some() || has_nav_schema || has_bundled_ui)
            && !capabilities.contains(&PluginCapability::Ui)
        {
            capabilities.push(PluginCapability::Ui);
        }

        DiscoveredSkillPlugin {
            id: doc.id,
            name,
            version,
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
            has_bundled_ui,
            market_meta,
            dir_path: if removable { dir_path.clone() } else { None },
            plugin_root_dir: dir_path,
        }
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
        let has_bundled_ui = bundled_entry.is_some();
        let has_ui_decl = has_bundled_ui
            || plugin_yaml.nav_entry.is_some()
            || plugin_yaml.capabilities.contains(&PluginCapability::Ui)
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
        if !capabilities.contains(&PluginCapability::Ui) {
            capabilities.push(PluginCapability::Ui);
        }

        let mut nav_entry = plugin_yaml.nav_entry;
        if let Some(ref entry) = bundled_entry {
            nav_entry = Some(merge_bundled_nav_entry(nav_entry, entry, &name, &icon));
        }
        let mut config_schema = plugin_yaml.config_schema;
        if let Some(ref nav) = nav_entry {
            config_schema = merge_nav_config_schema(config_schema, nav);
        }

        Some(DiscoveredSkillPlugin {
            id: id.to_owned(),
            name,
            version,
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
            has_bundled_ui,
            market_meta,
            dir_path: if removable {
                Some(dir.to_path_buf())
            } else {
                None
            },
            plugin_root_dir: Some(dir.to_path_buf()),
        })
    }

    fn discover_all(&self) -> Vec<DiscoveredSkillPlugin> {
        let caps = self.runtime.capabilities();
        let mut seen = HashSet::new();
        let mut items = Vec::new();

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

        let has_ui_cap = item.capabilities.contains(&PluginCapability::Ui);
        let nav_entry = resolve_nav_entry(
            item.nav_entry.as_ref(),
            has_ui_cap,
            &config_values,
            &item.name,
            &item.icon,
        );
        let is_ui_only = !item.has_skill_doc && (has_ui_cap || nav_entry.is_some());

        let (tone, summary) = if !enabled {
            (
                PluginTone::Idle,
                if is_ui_only {
                    "已停用（不会显示在左侧导航栏）".to_owned()
                } else {
                    "已停用（不会注入智能体上下文）".to_owned()
                },
            )
        } else if !configured {
            (PluginTone::Warning, "待补充必要参数".to_owned())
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
        if item.has_bundled_ui {
            badges.push(PluginBadge {
                label: "HTML 沙箱应用".to_owned(),
                tone: PluginBadgeTone::Info,
            });
        }
        if let Some(meta) = &item.market_meta {
            let label = if meta.source_name.trim().is_empty() {
                "市场安装".to_owned()
            } else {
                format!("市场 · {}", meta.source_name.trim())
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

        PluginRecord {
            manifest: PluginManifest {
                schema_version: PLUGIN_PROTOCOL_SCHEMA_VERSION,
                id: item.id.clone(),
                name: item.name.clone(),
                version: item.version.clone(),
                category: item.category.clone(),
                icon: item.icon.clone(),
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
                has_bundled_ui: item.has_bundled_ui,
            },
            status: PluginStatusSnapshot {
                enabled,
                configured,
                credential_saved,
                connected: enabled && configured,
                detected: true,
                tone,
                summary,
                subtitle: Some(if item.has_bundled_ui {
                    "HTML 交互插件".to_owned()
                } else if is_ui_only {
                    "导航应用插件".to_owned()
                } else {
                    "原子 Skill 插件".to_owned()
                }),
                badges,
                attention_count: if enabled && !configured { 1 } else { 0 },
                quick_enable_supported: true,
                external_links,
                nav_entry,
                config_values,
                error: None,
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

    pub fn list_records(&self) -> Vec<PluginRecord> {
        let disabled = self.load_disabled_set();
        let values_map = self.load_values_map();
        self.discover_all()
            .into_iter()
            .map(|item| self.build_record(&item, &disabled, &values_map, false))
            .collect()
    }

    pub fn get_record(&self, id: &str, include_body: bool) -> Result<PluginRecord, String> {
        validate_id(id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let disabled = self.load_disabled_set();
        let values_map = self.load_values_map();
        let item = self
            .discover_all()
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("未找到插件 `{id}`"))?;
        Ok(self.build_record(&item, &disabled, &values_map, include_body))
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

        let mut yaml_doc = json!({
            "schema_version": 2,
            "id": id,
            "name": name,
            "version": version,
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
        let plugins_dir = self.runtime.capabilities().plugins_dir();
        match std::fs::symlink_metadata(&dir) {
            Ok(_) => {
                let canon_dir = validate_removable_plugin_dir(&plugins_dir, &dir)?;
                std::fs::remove_dir_all(&canon_dir)
                    .map_err(|e| format!("删除插件目录失败 `{}`: {e}", canon_dir.display()))?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("读取插件目录状态失败 `{}`: {e}", dir.display())),
        }

        let _ = self.credentials.delete(&skill_credential_id(id));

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

    pub fn bundle_ui_html(&self, id: &str) -> Result<BundledPluginUi, String> {
        validate_id(id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let item = self
            .discover_all()
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("未找到插件 `{id}`"))?;
        if !item.has_bundled_ui {
            return Err(format!("插件 `{id}` 未提供本地 HTML 界面"));
        }
        let disabled = self.load_disabled_set();
        let values_map = self.load_values_map();
        let rec = self.build_record(&item, &disabled, &values_map, false);
        let nav = rec
            .status
            .nav_entry
            .ok_or_else(|| format!("插件 `{id}` 缺少有效的 HTML 导航入口"))?;
        let entry = nav
            .html_entry
            .ok_or_else(|| format!("插件 `{id}` 缺少 `html_entry`"))?;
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
            bridge_scopes: nav.bridge_scopes,
        })
    }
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
            category: Some("general".to_owned()),
            icon: Some("puzzle".to_owned()),
            description: "demo".to_owned(),
            tools: vec!["read".to_owned()],
            body: "body".to_owned(),
            config_schema: Vec::new(),
            nav_entry: None,
            html_body: None,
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
            "moralink",
            "all",
            "system",
            "moralink-device",
            "MoraLink-Ops",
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
                category: Some("operations".to_owned()),
                icon: Some("server".to_owned()),
                description: "嵌入式 Grafana 监控面板".to_owned(),
                tools: Vec::new(),
                body: String::new(),
                config_schema: Vec::new(),
                nav_entry: Some(PluginNavEntry {
                    url: "https://grafana.example.com".to_owned(),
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
            })
            .expect("create pure UI nav plugin");

        assert!(created.manifest.capabilities.contains(&PluginCapability::Ui));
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
                category: Some("engineering".to_owned()),
                icon: Some("folder-kanban".to_owned()),
                description: "嵌入式 HTML 插件".to_owned(),
                tools: Vec::new(),
                body: String::new(),
                config_schema: Vec::new(),
                nav_entry: Some(PluginNavEntry {
                    url: String::new(),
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
            })
            .expect("create bundled HTML plugin");

        assert!(created.manifest.has_bundled_ui);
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
                category: Some("engineering".to_owned()),
                icon: Some("folder-kanban".to_owned()),
                description: "更新标题".to_owned(),
                tools: Vec::new(),
                body: String::new(),
                config_schema: Vec::new(),
                nav_entry: Some(PluginNavEntry {
                    url: String::new(),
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
}
