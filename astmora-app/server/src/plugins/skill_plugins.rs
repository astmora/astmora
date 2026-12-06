use std::{
    collections::{BTreeMap, HashSet},
    io::Read,
    path::{Path, PathBuf},
};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    capability::{pack::infer_pack_category, LoadedPack, SkillDoc},
    config::{ConfigStore, UpsertConfigItem},
    domain::{
        atomic_write_bytes, validate_id, CredentialKind, CredentialScope, CredentialStore,
        UpsertCredentialRequest,
    },
    runtime::Runtime,
};

use super::protocol::{
    PluginBadge, PluginBadgeTone, PluginCapability, PluginConfigField, PluginManifest,
    PluginRecord, PluginStatusSnapshot, PluginTone, UpdatePluginConfigRequest,
    UpsertSkillPluginRequest, PLUGIN_PROTOCOL_SCHEMA_VERSION,
};

pub const CONFIG_KEY_DISABLED_PLUGINS_JSON: &str = "ASTMORA_DISABLED_PLUGINS_JSON";
pub const CONFIG_KEY_SKILL_PLUGIN_VALUES_JSON: &str = "ASTMORA_SKILL_PLUGIN_VALUES_JSON";
const INTERNAL_KERNEL_PACKS: &[&str] = &["session-compact", "moralink"];
const RESERVED_SKILL_PLUGIN_IDS: &[&str] = &[
    "all",
    "system",
    "local",
    "moralink-device",
    "moralink-ops",
    "session-compact",
    "moralink",
];
const MAX_SKILL_BODY_BYTES: usize = 256 * 1024;
const MAX_METADATA_FILE_BYTES: usize = 256 * 1024;
const MAX_TOOLS: usize = 64;
const MAX_CONFIG_FIELDS: usize = 32;
const MAX_FREEFORM_VALUES: usize = 64;
const MAX_VALUE_JSON_BYTES: usize = 16 * 1024;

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
    sops: Vec<String>,
    tools: Vec<String>,
    scripts: Vec<String>,
    body: String,
    market_meta: Option<MarketInstalledMeta>,
    dir_path: Option<PathBuf>,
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
    let serialized = serde_yaml_ng::to_string(&fm)
        .unwrap_or_else(|_| format!("name: {name}\n"));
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
        let Some(item) = views.into_iter().find(|v| v.key == CONFIG_KEY_DISABLED_PLUGINS_JSON) else {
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
        let json_str = serde_json::to_string(&sorted)
            .map_err(|e| format!("序列化停用插件列表失败: {e}"))?;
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
        let Some(item) = views.into_iter().find(|v| v.key == CONFIG_KEY_SKILL_PLUGIN_VALUES_JSON) else {
            return BTreeMap::new();
        };
        if !item.enabled || item.value.trim().is_empty() {
            return BTreeMap::new();
        }
        serde_json::from_str(&item.value).unwrap_or_default()
    }

    fn save_values_map(&self, map: &BTreeMap<String, BTreeMap<String, Value>>) -> Result<(), String> {
        let json_str = serde_json::to_string(map)
            .map_err(|e| format!("序列化插件参数失败: {e}"))?;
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

    fn build_sop_index(&self) -> (BTreeMap<String, Vec<String>>, BTreeMap<String, String>, Vec<LoadedPack>) {
        let mut sop_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut cat_map: BTreeMap<String, String> = BTreeMap::new();
        let mut loaded_packs = Vec::new();
        let caps = self.runtime.capabilities();

        let Ok(summaries) = caps.list_packs() else {
            return (sop_map, cat_map, loaded_packs);
        };
        for summary in summaries {
            if INTERNAL_KERNEL_PACKS.contains(&summary.id.as_str()) {
                continue;
            }
            let Ok(Some(pack)) = caps.load_pack(&summary.id) else {
                continue;
            };
            let pack_id = pack.manifest.id.clone();
            let category = pack.manifest.category.clone();
            for sid in pack
                .manifest
                .main_skills
                .iter()
                .chain(pack.manifest.fork_skills.iter())
                .chain(pack.skills.iter().map(|s| &s.id))
            {
                let entry = sop_map.entry(sid.clone()).or_default();
                if !entry.iter().any(|existing| existing == &pack_id) {
                    entry.push(pack_id.clone());
                }
                cat_map.entry(sid.clone()).or_insert_with(|| category.clone());
            }
            loaded_packs.push(pack);
        }
        for sops in sop_map.values_mut() {
            sops.sort();
        }
        (sop_map, cat_map, loaded_packs)
    }

    fn discover_from_skill_doc(
        &self,
        doc: SkillDoc,
        is_plugin_dir: bool,
        fallback_category: Option<&str>,
        fallback_version: Option<&str>,
        sops: Vec<String>,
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
            .or_else(|| fallback_category.map(str::to_owned).filter(|s| !s.is_empty()))
            .unwrap_or_else(|| infer_pack_category(&doc.id, &name, &description));

        let version = plugin_yaml
            .as_ref()
            .map(|y| y.version.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| fallback_version.map(str::to_owned).filter(|s| !s.is_empty()))
            .unwrap_or_else(|| "1.0.0".to_owned());

        let icon = plugin_yaml
            .as_ref()
            .and_then(|y| y.icon.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| category_icon(&category).to_owned());

        let tools = match &plugin_yaml {
            Some(y) if !y.required_tools.is_empty() => merge_tools(doc.tools.clone(), &y.required_tools),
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

        let config_schema = plugin_yaml
            .map(|y| y.config_schema)
            .unwrap_or_default();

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
            sops,
            tools,
            scripts: doc.scripts,
            body: doc.body,
            market_meta,
            dir_path: if removable { dir_path } else { None },
        }
    }

    fn discover_all(&self) -> Vec<DiscoveredSkillPlugin> {
        let caps = self.runtime.capabilities();
        let (mut sop_map, cat_map, loaded_packs) = self.build_sop_index();
        let mut seen = HashSet::new();
        let mut items = Vec::new();

        // 1. Standalone plugins under <root>/plugins/<id>/ (highest priority)
        if let Ok(plugin_docs) = caps.list_plugin_skills() {
            for doc in plugin_docs {
                if !seen.insert(doc.id.clone()) {
                    continue;
                }
                let sops = sop_map.remove(&doc.id).unwrap_or_default();
                let fallback_cat = cat_map.get(&doc.id).map(String::as_str);
                items.push(self.discover_from_skill_doc(doc, true, fallback_cat, None, sops));
            }
        }

        // 2. Existing pack-local skills under non-internal packs/*/skills/<id>/
        for pack in loaded_packs {
            if INTERNAL_KERNEL_PACKS.contains(&pack.manifest.id.as_str()) {
                continue;
            }
            let pack_cat = pack.manifest.category.as_str();
            let pack_ver = pack.manifest.version.as_str();
            for doc in pack.skills {
                if !seen.insert(doc.id.clone()) {
                    continue;
                }
                let sops = sop_map.remove(&doc.id).unwrap_or_else(|| vec![pack.manifest.id.clone()]);
                items.push(self.discover_from_skill_doc(
                    doc,
                    false,
                    Some(pack_cat),
                    Some(pack_ver),
                    sops,
                ));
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
            self.credentials.resolve_unscoped(&skill_credential_id(&item.id)).ok()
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

        let (tone, summary) = if !enabled {
            (PluginTone::Idle, "已停用（不会注入智能体上下文）".to_owned())
        } else if !configured {
            (PluginTone::Warning, "待补充必要参数".to_owned())
        } else if item.sops.is_empty() {
            (PluginTone::Online, "就绪 · 独立 Skill 插件".to_owned())
        } else {
            (
                PluginTone::Online,
                format!("就绪 · 所属 SOP: {}", item.sops.join(", ")),
            )
        };

        let mut badges = Vec::new();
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
                sops: item.sops.clone(),
                tools: item.tools.clone(),
                scripts: item.scripts.clone(),
                has_skill_doc: true,
                has_remote_service: false,
            },
            status: PluginStatusSnapshot {
                enabled,
                configured,
                credential_saved,
                connected: enabled && configured,
                detected: true,
                tone,
                summary,
                subtitle: if item.sops.is_empty() {
                    Some("原子 Skill 插件".to_owned())
                } else {
                    Some(format!("参与 {} 个 SOP 技能包", item.sops.len()))
                },
                badges,
                attention_count: if enabled && !configured { 1 } else { 0 },
                quick_enable_supported: true,
                external_links: Vec::new(),
                config_values,
                error: None,
            },
            skill_body: if include_body {
                Some(item.body.clone())
            } else {
                None
            },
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

    pub fn update_config(&self, id: &str, req: UpdatePluginConfigRequest) -> Result<PluginRecord, String> {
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

            for (key, val) in req.values {
                if secret_keys.contains(key.as_str()) {
                    if let Some(raw) = val.as_str() {
                        let trimmed = raw.trim();
                        if !trimmed.is_empty() {
                            secret_updates.insert(key, trimmed.to_owned());
                        }
                    }
                } else {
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
                            return Err(format!(
                                "自由配置键数量超过 {MAX_FREEFORM_VALUES} 上限"
                            ));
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
                        format!(
                            "ASTMORA_PLUGIN_{}_{}",
                            to_env_ident(id),
                            to_env_ident(key)
                        ),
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

    pub fn upsert_skill_plugin(&self, req: UpsertSkillPluginRequest) -> Result<PluginRecord, String> {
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
            .unwrap_or_else(|| infer_pack_category(&id, &name, &description));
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
        validate_config_schema(&req.config_schema)?;

        let plugins_dir = self.runtime.capabilities().plugins_dir();
        std::fs::create_dir_all(&plugins_dir)
            .map_err(|e| format!("创建插件根目录失败: {e}"))?;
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
        std::fs::create_dir_all(&plugin_dir)
            .map_err(|e| format!("创建插件目录失败: {e}"))?;
        let canon_plugins = std::fs::canonicalize(&plugins_dir)
            .map_err(|e| format!("规范化插件根目录失败: {e}"))?;
        let canon_dir = std::fs::canonicalize(&plugin_dir)
            .map_err(|e| format!("规范化插件目录失败: {e}"))?;
        if canon_dir.parent() != Some(canon_plugins.as_path()) {
            return Err(format!(
                "插件目录 `{}` 不在插件根目录的直接子级下，拒绝写入",
                plugin_dir.display()
            ));
        }

        let mut capabilities = vec![PluginCapability::Prompt];
        if !tools.is_empty() {
            capabilities.push(PluginCapability::Tools);
        }

        let yaml_doc = json!({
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
            "config_schema": req.config_schema,
        });
        let yaml_str = serde_yaml_ng::to_string(&yaml_doc)
            .map_err(|e| format!("序列化 PLUGIN.yaml 失败: {e}"))?;
        atomic_write_bytes(&plugin_dir.join("PLUGIN.yaml"), yaml_str.as_bytes())
            .map_err(|e| format!("写入 PLUGIN.yaml 失败: {e}"))?;

        let skill_md = render_skill_md(&name, &description, &tools, &req.body);
        atomic_write_bytes(&plugin_dir.join("SKILL.md"), skill_md.as_bytes())
            .map_err(|e| format!("写入 SKILL.md 失败: {e}"))?;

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
                std::fs::remove_dir_all(&canon_dir).map_err(|e| {
                    format!("删除插件目录失败 `{}`: {e}", canon_dir.display())
                })?;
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
}
