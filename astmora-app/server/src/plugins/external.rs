use std::{collections::BTreeMap, net::IpAddr, time::Duration};

use async_trait::async_trait;
use chrono::Utc;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    capability::{connect_mcp_server, McpServerSpec, McpTransport},
    config::{ConfigStore, UpsertConfigItem},
    domain::{
        atomic_write_json, AgentConfig, CredentialKind, CredentialScope, CredentialStore,
        SessionKind, UpsertCredentialRequest,
    },
    runtime::{Runtime, RuntimeHook},
};

use super::protocol::{
    normalize_nav_open_mode, sanitize_contributes, validate_nav_http_url, ExternalServiceManifest,
    PluginBadge, PluginBadgeTone, PluginCapability, PluginConfigField, PluginExternalLink,
    PluginFieldOption, PluginFieldType, PluginManifest, PluginNavEntry, PluginRecord,
    PluginStatusSnapshot, PluginTone, UpdatePluginConfigRequest, PLUGIN_PROTOCOL_SCHEMA_VERSION,
};

pub const CONFIG_KEY_EXTERNAL_PLUGINS_JSON: &str = "ASTMORA_EXTERNAL_PLUGINS_JSON";
pub const EXTERNAL_PLUGINS_PROMPT_HOOK_ID: &str = "astmora_app.external_plugins_prompt";
const MAX_MANIFEST_BYTES: usize = 64 * 1024;
const MAX_HEALTH_BYTES: usize = 16 * 1024;
const MAX_HEALTH_SUMMARY_CHARS: usize = 240;
const MAX_PROMPT_HINT_CHARS: usize = 2000;
const MAX_PLUGIN_NAME_CHARS: usize = 120;
const MAX_PLUGIN_DESC_CHARS: usize = 1000;
const CLOUD_METADATA_HOSTS: &[&str] = &["metadata.google.internal", "metadata.goog"];
const RESERVED_PLUGIN_IDS: &[&str] = &[
    "all",
    "system",
    "local",
    "wecom-aibot",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredExternalPlugin {
    pub id: String,
    pub base_url: String,
    pub enabled: bool,
    pub manifest: ExternalServiceManifest,
    #[serde(default)]
    pub nav_overrides: BTreeMap<String, Value>,
}

fn validate_plugin_id(id: &str) -> Result<String, String> {
    let trimmed = id.trim().to_ascii_lowercase();
    if trimmed.len() < 2 || trimmed.len() > 63 {
        return Err("插件 ID 长度必须在 2–63 个字符之间".to_owned());
    }
    let valid_chars = trimmed
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    let starts_alnum = trimmed
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    if !valid_chars || !starts_alnum {
        return Err(
            "插件 ID 仅允许小写字母、数字、连字符和下划线，且须以字母或数字开头".to_owned(),
        );
    }
    if RESERVED_PLUGIN_IDS.contains(&trimmed.as_str()) {
        return Err(format!("插件 ID `{trimmed}` 为内置保留标识"));
    }
    Ok(trimmed)
}

fn has_forbidden_url_bytes(raw: &str) -> bool {
    raw.bytes().any(|b| b < 0x20 || b == 0x7f) || raw.chars().any(char::is_whitespace)
}

fn ip_is_forbidden(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_unspecified() || v4.is_link_local() || v4.is_broadcast() || v4.is_multicast()
        }
        IpAddr::V6(v6) => {
            if v6.is_unspecified() || v6.is_multicast() {
                return true;
            }
            if (v6.segments()[0] & 0xffc0) == 0xfe80 {
                return true;
            }
            v6.to_ipv4_mapped().is_some_and(|v4| {
                v4.is_unspecified() || v4.is_link_local() || v4.is_broadcast() || v4.is_multicast()
            })
        }
    }
}

fn validate_url_host(url: &reqwest::Url) -> Result<(), String> {
    let host = url
        .host_str()
        .map(str::to_owned)
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "外部插件服务地址缺少有效主机名".to_owned())?;
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let lowered = bare.trim_end_matches('.').to_ascii_lowercase();
    if CLOUD_METADATA_HOSTS.contains(&lowered.as_str()) {
        return Err(format!("外部插件服务地址不得指向云元数据主机 `{host}`"));
    }
    if let Ok(ip) = lowered.parse::<IpAddr>() {
        if ip_is_forbidden(ip) {
            return Err(format!("外部插件服务地址不得指向保留地址 `{host}`"));
        }
    }
    Ok(())
}

fn normalize_http_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || has_forbidden_url_bytes(trimmed) {
        return Err("外部插件服务地址为空或含非法控制字符/空白".to_owned());
    }
    let url = reqwest::Url::parse(trimmed).map_err(|e| format!("外部插件服务地址无法解析: {e}"))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err("外部插件服务地址必须使用 http:// 或 https:// 协议".to_owned());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("外部插件服务地址不得内嵌用户名或密码".to_owned());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("外部插件服务地址不得包含查询参数或片段".to_owned());
    }
    validate_url_host(&url)?;
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

fn parse_normalized_url(raw: &str) -> Result<reqwest::Url, String> {
    let normalized = normalize_http_url(raw)?;
    reqwest::Url::parse(&normalized).map_err(|e| format!("外部插件服务地址无法解析: {e}"))
}

fn same_origin(a: &reqwest::Url, b: &reqwest::Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn resolve_same_origin_endpoint(
    base_url: &str,
    path_or_url: &str,
) -> Result<Option<String>, String> {
    let trimmed = path_or_url.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.contains('#') || has_forbidden_url_bytes(trimmed) {
        return Err(format!(
            "插件端点地址 `{trimmed}` 含非法控制字符、空白或片段"
        ));
    }
    let base = parse_normalized_url(base_url)?;
    if trimmed.starts_with("//") {
        return Err(format!("插件端点地址 `{trimmed}` 不允许协议相对 URL"));
    }
    let lower = trimmed.to_ascii_lowercase();
    let target = if lower.starts_with("http://") || lower.starts_with("https://") {
        let parsed = reqwest::Url::parse(trimmed)
            .map_err(|e| format!("插件端点地址 `{trimmed}` 无法解析: {e}"))?;
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(format!("插件端点地址 `{trimmed}` 不得内嵌用户名或密码"));
        }
        parsed
    } else {
        let first_segment = trimmed.split(['/', '?']).next().unwrap_or("");
        if trimmed.contains("://") || first_segment.contains(':') {
            return Err(format!(
                "插件端点地址 `{trimmed}` 仅允许同源相对路径或同源绝对地址"
            ));
        }
        let joined = format!(
            "{}/{}",
            base.as_str().trim_end_matches('/'),
            trimmed.trim_start_matches('/')
        );
        reqwest::Url::parse(&joined)
            .map_err(|e| format!("插件端点地址 `{trimmed}` 无法解析: {e}"))?
    };
    if !target.username().is_empty() || target.password().is_some() {
        return Err(format!("插件端点地址 `{trimmed}` 不得内嵌用户名或密码"));
    }
    if !same_origin(&base, &target) {
        return Err(format!(
            "插件端点地址 `{trimmed}` 与服务地址 {} 不同源，已拒绝",
            base.as_str().trim_end_matches('/')
        ));
    }
    Ok(Some(target.as_str().to_owned()))
}

fn validate_homepage_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || has_forbidden_url_bytes(trimmed) {
        return Err("插件主页地址为空或含非法控制字符/空白".to_owned());
    }
    let url = reqwest::Url::parse(trimmed).map_err(|e| format!("插件主页地址无法解析: {e}"))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err("插件主页地址必须使用 http:// 或 https:// 协议".to_owned());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("插件主页地址不得内嵌用户名或密码".to_owned());
    }
    validate_url_host(&url)?;
    Ok(url.as_str().to_owned())
}

fn sanitize_health_summary(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_HEALTH_SUMMARY_CHARS)
        .collect()
}

async fn read_bounded_body(
    resp: reqwest::Response,
    max_bytes: usize,
    err_msg: &str,
) -> Result<Vec<u8>, String> {
    if resp.content_length().is_some_and(|n| n > max_bytes as u64) {
        return Err(err_msg.to_owned());
    }
    let mut buf: Vec<u8> = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("读取响应体失败: {e}"))?;
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(err_msg.to_owned());
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

fn external_credential_id(plugin_id: &str) -> String {
    format!("plugin-{plugin_id}")
}

fn external_mcp_id(plugin_id: &str) -> String {
    format!("plugin-{plugin_id}")
}

fn external_token_env_key(plugin_id: &str) -> String {
    let upper: String = plugin_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("ASTMORA_PLUGIN_{upper}_TOKEN")
}

#[derive(Clone)]
pub struct ExternalPluginManager {
    credentials: CredentialStore,
    config: ConfigStore,
    runtime: Runtime,
    http: reqwest::Client,
}

impl ExternalPluginManager {
    pub fn new(credentials: CredentialStore, config: ConfigStore, runtime: Runtime) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(6))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            credentials,
            config,
            runtime,
            http,
        }
    }

    pub fn load_stored(&self) -> Vec<StoredExternalPlugin> {
        let Ok((items, _)) = self.config.list_views(None) else {
            return Vec::new();
        };
        let Some(item) = items
            .into_iter()
            .find(|i| i.key == CONFIG_KEY_EXTERNAL_PLUGINS_JSON && i.enabled)
        else {
            return Vec::new();
        };
        serde_json::from_str::<Vec<StoredExternalPlugin>>(&item.value).unwrap_or_default()
    }

    fn save_stored(&self, list: &[StoredExternalPlugin]) -> Result<(), String> {
        let serialized = serde_json::to_string(list).map_err(|e| e.to_string())?;
        self.config
            .upsert_item(UpsertConfigItem {
                key: CONFIG_KEY_EXTERNAL_PLUGINS_JSON.to_owned(),
                value: serialized,
                category: Some("plugins".to_owned()),
                description: Some("已登记的外部 Manifest + MCP 热插拔插件列表".to_owned()),
                is_secret: Some(false),
                inject_env: Some(false),
                enabled: Some(true),
                preserve_secret_if_empty: true,
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn resolve_saved_token(&self, plugin_id: &str) -> Option<String> {
        let cred_id = external_credential_id(plugin_id);
        let resolved = self.credentials.resolve_unscoped(&cred_id).ok()?;
        if !resolved.view.enabled || resolved.view.is_expired {
            return None;
        }
        resolved
            .field("access_token")
            .or_else(|| resolved.field("token"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    }

    fn save_token(&self, stored: &StoredExternalPlugin, token: &str) -> Result<(), String> {
        let cred_id = external_credential_id(&stored.id);
        let mut public_fields = BTreeMap::new();
        public_fields.insert("base_url".to_owned(), stored.base_url.clone());

        let mut secrets = BTreeMap::new();
        secrets.insert("access_token".to_owned(), token.trim().to_owned());

        let mut env_mapping = BTreeMap::new();
        env_mapping.insert(
            "access_token".to_owned(),
            external_token_env_key(&stored.id),
        );

        let req = UpsertCredentialRequest {
            id: cred_id,
            name: Some(format!("{} 凭证", stored.manifest.name)),
            kind: Some(CredentialKind::Custom),
            system: Some(format!("plugin:{}", stored.id)),
            base_url: Some(stored.base_url.clone()),
            allowed_hosts: None,
            tags: Some(vec!["plugin".to_owned(), stored.id.clone()]),
            description: Some(format!("Astmora 外部热插拔插件 `{}` 访问令牌", stored.id)),
            scope: Some(CredentialScope::Global),
            public_fields: Some(public_fields),
            secrets: Some(secrets),
            merge_secrets: true,
            remove_secret_fields: Vec::new(),
            env_mapping: Some(env_mapping),
            auth_spec: None,
            require_approval: Some(false),
            enabled: Some(true),
            expires_at: None,
            created_by: Some("user".to_owned()),
        };
        self.credentials.upsert(req).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn sync_mcp_binding(&self, stored: &StoredExternalPlugin) -> Result<(), String> {
        let Some(raw_mcp) = stored.manifest.mcp_url.as_deref() else {
            return Ok(());
        };
        let Some(mcp_url) = resolve_same_origin_endpoint(&stored.base_url, raw_mcp)? else {
            return Ok(());
        };
        let mcp_id = external_mcp_id(&stored.id);
        let env_keys = if stored
            .manifest
            .auth_type
            .as_deref()
            .is_some_and(|a| !a.eq_ignore_ascii_case("none"))
        {
            vec![external_token_env_key(&stored.id)]
        } else {
            Vec::new()
        };
        let spec = McpServerSpec {
            id: mcp_id,
            transport: McpTransport::Http,
            description: format!(
                "[Plugin: {}] {}",
                stored.manifest.name, stored.manifest.description
            ),
            command: None,
            args: Vec::new(),
            url: Some(mcp_url),
            env_keys,
            plugin_id: Some(stored.id.clone()),
            enabled: stored.enabled,
            updated_at: Utc::now(),
        };
        connect_mcp_server(
            self.runtime.agents().paths(),
            self.runtime.capabilities(),
            spec,
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn remove_mcp_binding(&self, plugin_id: &str) {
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
        if map.remove(&external_mcp_id(plugin_id)).is_some() {
            let _ = atomic_write_json(&hub_mcp_path, &map);
        }
    }

    pub async fn fetch_manifest(
        &self,
        raw_base_url: &str,
    ) -> Result<(String, ExternalServiceManifest), String> {
        let base_url = normalize_http_url(raw_base_url)?;
        let manifest_url = if base_url.ends_with(".json") {
            base_url.clone()
        } else {
            format!("{base_url}/.well-known/astmora-plugin.json")
        };
        let resp = self
            .http
            .get(&manifest_url)
            .header("accept", "application/json")
            .send()
            .await
            .map_err(|e| format!("无法访问外部插件清单 {manifest_url}: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "拉取插件清单失败（HTTP {}）: {manifest_url}",
                resp.status().as_u16()
            ));
        }
        let bytes =
            read_bounded_body(resp, MAX_MANIFEST_BYTES, "插件清单体积超过 64 KB 安全上限").await?;
        let mut parsed: ExternalServiceManifest = serde_json::from_slice(&bytes)
            .map_err(|e| format!("解析 /.well-known/astmora-plugin.json 失败: {e}"))?;
        if parsed.schema_version != PLUGIN_PROTOCOL_SCHEMA_VERSION {
            return Err(format!(
                "插件清单 schema_version 必须为 {PLUGIN_PROTOCOL_SCHEMA_VERSION}，实际为 {}",
                parsed.schema_version
            ));
        }
        parsed.id = validate_plugin_id(&parsed.id)?;
        if parsed.name.trim().is_empty() {
            parsed.name = parsed.id.clone();
        }
        if parsed.name.trim().chars().count() > MAX_PLUGIN_NAME_CHARS {
            return Err(format!("插件名称超过 {MAX_PLUGIN_NAME_CHARS} 字符安全上限"));
        }
        if parsed.description.trim().chars().count() > MAX_PLUGIN_DESC_CHARS {
            return Err(format!("插件描述超过 {MAX_PLUGIN_DESC_CHARS} 字符安全上限"));
        }
        if let Some(hint) = parsed.prompt_hint.as_deref() {
            if hint.chars().count() > MAX_PROMPT_HINT_CHARS {
                return Err(format!(
                    "插件提示段超过 {MAX_PROMPT_HINT_CHARS} 字符安全上限"
                ));
            }
        }
        if let Some(home) = parsed.homepage.as_deref() {
            if !home.trim().is_empty() {
                validate_homepage_url(home)?;
            }
        }
        if let Some(ui_url) = parsed.ui_url.as_deref() {
            if !ui_url.trim().is_empty() {
                validate_nav_http_url(ui_url)?;
            }
        }
        if let Some(ref nav) = parsed.nav_entry {
            if !nav.url.trim().is_empty() {
                validate_nav_http_url(&nav.url)?;
            }
            if let Some(lan) = nav.lan_url.as_deref() {
                if !lan.trim().is_empty() {
                    validate_nav_http_url(lan)?;
                }
            }
        }
        let canonical_base = base_url
            .strip_suffix("/.well-known/astmora-plugin.json")
            .unwrap_or(&base_url)
            .to_owned();
        if let Some(raw_health) = parsed.health_url.as_deref() {
            resolve_same_origin_endpoint(&canonical_base, raw_health)?;
        }
        if let Some(raw_mcp) = parsed.mcp_url.as_deref() {
            resolve_same_origin_endpoint(&canonical_base, raw_mcp)?;
        }
        if let Some(raw_rpc) = parsed.rpc_url.as_deref() {
            resolve_same_origin_endpoint(&canonical_base, raw_rpc)?;
        }
        Ok((canonical_base, parsed))
    }

    /// Fetch and register an external plugin manifest; defaults to `enabled = false` for safety.
    pub async fn register_from_url(&self, raw_base_url: &str) -> Result<PluginRecord, String> {
        let (base_url, manifest) = self.fetch_manifest(raw_base_url).await?;
        let mut list = self.load_stored();
        let stored = StoredExternalPlugin {
            id: manifest.id.clone(),
            base_url,
            enabled: false,
            manifest,
            nav_overrides: BTreeMap::new(),
        };
        if let Some(existing) = list.iter().find(|item| item.id == stored.id).cloned() {
            let old_origin = parse_normalized_url(&existing.base_url)?;
            let new_origin = parse_normalized_url(&stored.base_url)?;
            if !same_origin(&old_origin, &new_origin) {
                return Err(format!(
                    "插件 `{}` 已绑定至其他服务源地址，请先移除再重新接入",
                    stored.id
                ));
            }
            let mut merged = existing;
            merged.base_url = stored.base_url.clone();
            merged.manifest = stored.manifest.clone();
            if merged.enabled {
                self.sync_mcp_binding(&merged)?;
            }
            if let Some(slot) = list.iter_mut().find(|item| item.id == stored.id) {
                *slot = merged;
            }
        } else {
            list.push(stored.clone());
        }
        self.save_stored(&list)?;
        let current = list
            .into_iter()
            .find(|item| item.id == stored.id)
            .unwrap_or(stored);
        Ok(self.record_for(&current).await)
    }

    pub fn remove(&self, id: &str) -> Result<(), String> {
        let id = validate_plugin_id(id)?;
        let mut list = self.load_stored();
        let before = list.len();
        list.retain(|item| item.id != id.as_str());
        if list.len() == before {
            return Err(format!("未找到外部插件 `{id}`"));
        }
        self.save_stored(&list)?;
        self.remove_mcp_binding(&id);
        let _ = self.credentials.delete(&external_credential_id(&id));
        if let Ok(all_agents) = self.runtime.agents().list() {
            for mut agent in all_agents {
                let before = agent.plugins.len();
                agent.plugins.retain(|p| !p.eq_ignore_ascii_case(&id));
                if agent.plugins.len() != before {
                    agent.updated_at = Utc::now();
                    let _ = self.runtime.agents().save(&agent);
                }
            }
        }
        Ok(())
    }

    pub async fn refresh(&self, id: &str) -> Result<PluginRecord, String> {
        let id = validate_plugin_id(id)?;
        let mut list = self.load_stored();
        let Some(idx) = list.iter().position(|item| item.id == id.as_str()) else {
            return Err(format!("未找到外部插件 `{id}`"));
        };
        let base_url = list[idx].base_url.clone();
        let (canonical_base, manifest) = self.fetch_manifest(&base_url).await?;
        if manifest.id != id {
            return Err(format!(
                "插件 `{id}` 清单标识变更为 `{}`，请移除后重新接入",
                manifest.id
            ));
        }
        list[idx].base_url = canonical_base;
        list[idx].manifest = manifest;
        let updated = list[idx].clone();
        self.save_stored(&list)?;
        self.sync_mcp_binding(&updated)?;
        Ok(self.record_for(&updated).await)
    }

    pub fn manifest_for(&self, stored: &StoredExternalPlugin) -> PluginManifest {
        let mut capabilities = stored.manifest.capabilities.clone();
        if stored.manifest.mcp_url.is_some() && !capabilities.contains(&PluginCapability::Tools) {
            capabilities.push(PluginCapability::Tools);
        }
        if stored
            .manifest
            .prompt_hint
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            && !capabilities.contains(&PluginCapability::Prompt)
        {
            capabilities.push(PluginCapability::Prompt);
        }
        let has_ui = stored.manifest.nav_entry.is_some()
            || stored
                .manifest
                .ui_url
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            || capabilities.contains(&PluginCapability::Ui)
            || stored
                .nav_overrides
                .get("nav_url")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
        if has_ui && !capabilities.contains(&PluginCapability::Ui) {
            capabilities.push(PluginCapability::Ui);
        }

        let needs_auth = !matches!(
            stored
                .manifest
                .auth_type
                .as_deref()
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("none")
        );
        let mut config_schema = vec![PluginConfigField {
            key: "base_url".to_owned(),
            label: "外部插件服务地址".to_owned(),
            field_type: PluginFieldType::Url,
            required: true,
            secret: false,
            placeholder: Some("http://127.0.0.1:9000".to_owned()),
            help: None,
            default_value: Some(json!(stored.base_url)),
            options: Vec::new(),
        }];
        if needs_auth {
            config_schema.push(PluginConfigField {
                key: "access_token".to_owned(),
                label: "访问令牌（加密写入凭证管理）".to_owned(),
                field_type: PluginFieldType::Secret,
                required: false,
                secret: true,
                placeholder: Some("留空保持已保存令牌不变".to_owned()),
                help: None,
                default_value: None,
                options: Vec::new(),
            });
        }
        if has_ui {
            let default_nav = self.resolve_external_nav_entry(stored);
            config_schema.push(PluginConfigField {
                key: "nav_url".to_owned(),
                label: "导航应用链接".to_owned(),
                field_type: PluginFieldType::Url,
                required: false,
                secret: false,
                placeholder: Some("https://example.com/app".to_owned()),
                help: Some("留空时默认使用外部服务清单声明的界面地址".to_owned()),
                default_value: default_nav.as_ref().map(|n| json!(n.url)),
                options: Vec::new(),
            });
            config_schema.push(PluginConfigField {
                key: "nav_show_in_sidebar".to_owned(),
                label: "显示在左侧导航栏".to_owned(),
                field_type: PluginFieldType::Boolean,
                required: false,
                secret: false,
                placeholder: None,
                help: None,
                default_value: Some(json!(default_nav
                    .as_ref()
                    .map(|n| n.show_in_sidebar)
                    .unwrap_or(true))),
                options: Vec::new(),
            });
            config_schema.push(PluginConfigField {
                key: "nav_open_mode".to_owned(),
                label: "打开方式".to_owned(),
                field_type: PluginFieldType::Select,
                required: false,
                secret: false,
                placeholder: None,
                help: None,
                default_value: Some(json!(default_nav
                    .as_ref()
                    .map(|n| normalize_nav_open_mode(&n.open_mode))
                    .unwrap_or_else(|| "embed".to_owned()))),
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
            config_schema.push(PluginConfigField {
                key: "nav_app_chrome".to_owned(),
                label: "纯净应用模式（默认隐藏地址栏）".to_owned(),
                field_type: PluginFieldType::Boolean,
                required: false,
                secret: false,
                placeholder: None,
                help: None,
                default_value: Some(json!(default_nav
                    .as_ref()
                    .map(|n| n.app_chrome)
                    .unwrap_or(true))),
                options: Vec::new(),
            });
        }

        let contributes = sanitize_contributes(
            stored.manifest.contributes.clone(),
            None,
            Some(&stored.base_url),
            None,
        );
        let has_rpc = stored
            .manifest
            .rpc_url
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let declared_mcp_count = usize::from(
            stored
                .manifest
                .mcp_url
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty()),
        );
        if !contributes.workbench_panels.is_empty()
            && !capabilities.contains(&PluginCapability::Ui)
        {
            capabilities.push(PluginCapability::Ui);
        }

        let kind = super::protocol::infer_plugin_kind(super::protocol::PluginKindInferenceInput {
            explicit: stored.manifest.kind,
            has_ui_capability: capabilities.contains(&PluginCapability::Ui),
            has_nav_entry: stored.manifest.nav_entry.is_some()
                || stored
                    .manifest
                    .ui_url
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty()),
            has_native_ui: false,
            has_bundled_ui: false,
            has_runtime_ui_path: false,
            has_guard_capability: capabilities.contains(&PluginCapability::Guard),
            has_channel_capability: capabilities.contains(&PluginCapability::Channel),
            has_remote_service: true,
            has_skill_doc: false,
            has_adapter: false,
            declared_mcp_count,
        });

        PluginManifest {
            schema_version: PLUGIN_PROTOCOL_SCHEMA_VERSION,
            id: stored.id.clone(),
            name: stored.manifest.name.clone(),
            version: stored.manifest.version.clone(),
            kind,
            category: stored.manifest.category.clone(),
            icon: stored
                .manifest
                .icon
                .clone()
                .unwrap_or_else(|| "puzzle".to_owned()),
            icon_url: None,
            description: if stored.manifest.description.trim().is_empty() {
                "通过标准 Astmora 插件清单接入的外部服务插件".to_owned()
            } else {
                stored.manifest.description.clone()
            },
            capabilities,
            credential_id: Some(external_credential_id(&stored.id)),
            removable: true,
            config_schema,
            origin: "external".to_owned(),
            tools: Vec::new(),
            scripts: Vec::new(),
            has_skill_doc: false,
            has_remote_service: true,
            has_native_ui: false,
            has_bundled_ui: false,
            has_managed_runtime: false,
            runtime_location: Default::default(),
            has_rpc,
            has_cli: has_rpc,
            cli_entry: None,
            cli_command: None,
            declared_mcp_count,
            contributes,
            storage_root: None,
            manifest_file: None,
        }
    }

    fn resolve_external_nav_entry(&self, stored: &StoredExternalPlugin) -> Option<PluginNavEntry> {
        let base = stored.manifest.nav_entry.as_ref();
        let ov_str = |key: &str| -> Option<String> {
            stored
                .nav_overrides
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let ov_bool = |key: &str| -> Option<bool> {
            stored.nav_overrides.get(key).and_then(Value::as_bool)
        };
        let has_ui_cap = stored.manifest.capabilities.contains(&PluginCapability::Ui);

        let raw_url = ov_str("nav_url")
            .or_else(|| base.map(|b| b.url.trim().to_owned()).filter(|s| !s.is_empty()))
            .or_else(|| {
                stored
                    .manifest
                    .ui_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| {
                if has_ui_cap {
                    stored
                        .manifest
                        .homepage
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                } else {
                    None
                }
            })?;

        let url = validate_nav_http_url(&raw_url).ok()?;
        let lan_url = ov_str("nav_lan_url")
            .or_else(|| {
                base.and_then(|b| b.lan_url.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .and_then(|u| validate_nav_http_url(&u).ok());
        let title = ov_str("nav_title")
            .or_else(|| {
                base.and_then(|b| b.title.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| Some(stored.manifest.name.clone()));
        let icon = ov_str("nav_icon")
            .or_else(|| {
                base.and_then(|b| b.icon.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| stored.manifest.icon.clone());
        let open_mode = ov_str("nav_open_mode")
            .map(|s| normalize_nav_open_mode(&s))
            .unwrap_or_else(|| {
                base.map(|b| normalize_nav_open_mode(&b.open_mode))
                    .unwrap_or_else(|| "embed".to_owned())
            });
        let show_in_sidebar = ov_bool("nav_show_in_sidebar")
            .unwrap_or_else(|| base.map(|b| b.show_in_sidebar).unwrap_or(true));
        let app_chrome = ov_bool("nav_app_chrome")
            .unwrap_or_else(|| base.map(|b| b.app_chrome).unwrap_or(true));
        let accent_color = base.and_then(|b| b.accent_color.clone());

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

    pub async fn record_for(&self, stored: &StoredExternalPlugin) -> PluginRecord {
        let manifest = self.manifest_for(stored);
        let token = self.resolve_saved_token(&stored.id);
        let credential_saved = token.is_some();

        let health_endpoint = match stored.manifest.health_url.as_deref() {
            Some(raw) => resolve_same_origin_endpoint(&stored.base_url, raw),
            None => resolve_same_origin_endpoint(&stored.base_url, "/health"),
        };

        let (connected, error, health_summary) = match health_endpoint {
            Err(msg) => (false, Some(msg), None),
            Ok(endpoint) if !stored.enabled => {
                let _ = endpoint;
                (false, None, None)
            }
            Ok(None) => (false, Some("插件健康检查地址为空".to_owned()), None),
            Ok(Some(health_url)) => {
                let mut req = self.http.get(&health_url);
                if let Some(ref tok) = token {
                    req = req.bearer_auth(tok);
                }
                match req.send().await {
                    Ok(resp) if resp.status().is_success() => {
                        match read_bounded_body(
                            resp,
                            MAX_HEALTH_BYTES,
                            "健康检查响应体积超过 16 KB 安全上限",
                        )
                        .await
                        {
                            Ok(bytes) => {
                                let body: Option<Value> = serde_json::from_slice(&bytes).ok();
                                let note = body
                                    .as_ref()
                                    .and_then(|v| v.get("summary").and_then(Value::as_str))
                                    .map(sanitize_health_summary)
                                    .filter(|s| !s.is_empty());
                                (true, None, note)
                            }
                            Err(msg) => (false, Some(msg), None),
                        }
                    }
                    Ok(resp) => (
                        false,
                        Some(format!("健康检查返回 HTTP {}", resp.status().as_u16())),
                        None,
                    ),
                    Err(err) => (false, Some(format!("连接外部插件失败: {err}")), None),
                }
            }
        };

        let tone = if stored.enabled {
            if connected {
                PluginTone::Online
            } else {
                PluginTone::Warning
            }
        } else {
            PluginTone::Idle
        };

        let mut badges = vec![PluginBadge {
            label: "外部 Manifest 插件".to_owned(),
            tone: PluginBadgeTone::Muted,
        }];
        if stored.manifest.mcp_url.is_some() {
            badges.push(PluginBadge {
                label: "MCP 工具".to_owned(),
                tone: PluginBadgeTone::Info,
            });
        }
        if credential_saved {
            badges.push(PluginBadge {
                label: "已关联凭证库".to_owned(),
                tone: PluginBadgeTone::Muted,
            });
        }

        let summary = if stored.enabled {
            if connected {
                health_summary.unwrap_or_else(|| {
                    format!(
                        "已开启并连通{}",
                        if stored.manifest.mcp_url.is_some() {
                            " · MCP 工具已挂载"
                        } else {
                            ""
                        }
                    )
                })
            } else {
                error
                    .clone()
                    .unwrap_or_else(|| "已开启，等待连通".to_owned())
            }
        } else {
            "已登记外部服务清单，开启后将按声明挂载 MCP 工具与提示段".to_owned()
        };

        let mut config_values = BTreeMap::new();
        config_values.insert("base_url".to_owned(), json!(stored.base_url));
        let nav_entry = self.resolve_external_nav_entry(stored);
        if let Some(ref nav) = nav_entry {
            badges.push(PluginBadge {
                label: if nav.show_in_sidebar {
                    "侧栏导航".to_owned()
                } else {
                    "内嵌应用".to_owned()
                },
                tone: PluginBadgeTone::Info,
            });
            config_values.insert("nav_url".to_owned(), json!(nav.url));
            config_values.insert("nav_show_in_sidebar".to_owned(), json!(nav.show_in_sidebar));
            config_values.insert("nav_open_mode".to_owned(), json!(nav.open_mode));
            config_values.insert("nav_app_chrome".to_owned(), json!(nav.app_chrome));
        }

        let mut external_links = Vec::new();
        if let Some(ref home) = stored.manifest.homepage {
            if let Ok(url) = validate_homepage_url(home) {
                external_links.push(PluginExternalLink {
                    label: "主页".to_owned(),
                    url,
                });
            }
        }

        PluginRecord {
            manifest,
            status: PluginStatusSnapshot {
                enabled: stored.enabled,
                configured: true,
                credential_saved,
                connected,
                detected: true,
                tone,
                summary,
                subtitle: Some(format!("服务地址：{}", stored.base_url)),
                badges,
                attention_count: 0,
                quick_enable_supported: true,
                external_links,
                nav_entry,
                config_values,
                runtime: None,
                error,
            },
            skill_body: None,
            html_body: None,
        }
    }

    pub async fn update_config(
        &self,
        id: &str,
        req: UpdatePluginConfigRequest,
    ) -> Result<PluginRecord, String> {
        let id = validate_plugin_id(id)?;
        let mut list = self.load_stored();
        let Some(entry) = list.iter_mut().find(|item| item.id == id.as_str()) else {
            return Err(format!("未找到外部插件 `{id}`"));
        };
        let new_token = req
            .values
            .get("access_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(raw_url) = req
            .values
            .get("base_url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let next_base = normalize_http_url(raw_url)?;
            let old_origin = parse_normalized_url(&entry.base_url)?;
            let new_origin = parse_normalized_url(&next_base)?;
            if !same_origin(&old_origin, &new_origin)
                && self.resolve_saved_token(&id).is_some()
                && new_token.is_none()
            {
                return Err(format!(
                    "插件 `{id}` 已保存访问令牌，变更服务源地址时必须同时提供新的访问令牌"
                ));
            }
            if let Some(raw_health) = entry.manifest.health_url.as_deref() {
                resolve_same_origin_endpoint(&next_base, raw_health)?;
            }
            if let Some(raw_mcp) = entry.manifest.mcp_url.as_deref() {
                resolve_same_origin_endpoint(&next_base, raw_mcp)?;
            }
            entry.base_url = next_base;
        }
        if let Some(tok) = new_token {
            self.save_token(entry, tok)?;
        }
        for key in [
            "nav_url",
            "nav_lan_url",
            "nav_title",
            "nav_icon",
            "nav_show_in_sidebar",
            "nav_open_mode",
            "nav_app_chrome",
        ] {
            if let Some(val) = req.values.get(key) {
                match key {
                    "nav_url" | "nav_lan_url" => {
                        if let Some(raw) = val.as_str() {
                            let trimmed = raw.trim();
                            if trimmed.is_empty() {
                                entry.nav_overrides.remove(key);
                            } else {
                                let valid = validate_nav_http_url(trimmed)?;
                                entry.nav_overrides.insert(key.to_owned(), json!(valid));
                            }
                        }
                    }
                    "nav_open_mode" => {
                        if let Some(raw) = val.as_str() {
                            entry
                                .nav_overrides
                                .insert(key.to_owned(), json!(normalize_nav_open_mode(raw)));
                        }
                    }
                    "nav_show_in_sidebar" | "nav_app_chrome" => {
                        if let Some(b) = val.as_bool() {
                            entry.nav_overrides.insert(key.to_owned(), json!(b));
                        }
                    }
                    _ => {
                        if let Some(raw) = val.as_str() {
                            let trimmed = raw.trim();
                            if trimmed.is_empty() {
                                entry.nav_overrides.remove(key);
                            } else {
                                entry.nav_overrides.insert(key.to_owned(), json!(trimmed));
                            }
                        }
                    }
                }
            }
        }
        if let Some(enabled) = req.enabled {
            entry.enabled = enabled;
        }
        let updated = entry.clone();
        self.save_stored(&list)?;
        self.sync_mcp_binding(&updated)?;
        Ok(self.record_for(&updated).await)
    }

    pub fn prompt_hook(&self) -> ExternalPluginsPromptHook {
        ExternalPluginsPromptHook {
            manager: self.clone(),
        }
    }

    pub async fn call_rpc(
        &self,
        id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let id = validate_plugin_id(id)?;
        let stored = self
            .load_stored()
            .into_iter()
            .find(|item| item.id == id)
            .ok_or_else(|| format!("未找到外部插件 `{id}`"))?;
        if !stored.enabled {
            return Err(format!("外部插件 `{id}` 当前未启用"));
        }
        let raw_rpc = stored
            .manifest
            .rpc_url
            .as_deref()
            .ok_or_else(|| format!("外部插件 `{id}` 未声明 `rpc_url` 端点"))?;
        let endpoint = resolve_same_origin_endpoint(&stored.base_url, raw_rpc)?
            .ok_or_else(|| format!("外部插件 `{id}` 的 `rpc_url` 为空"))?;

        let mut req = self.http.post(&endpoint).json(&json!({
            "plugin_id": id,
            "method": method.trim(),
            "params": params,
        }));
        if let Some(tok) = self.resolve_saved_token(&id) {
            req = req.bearer_auth(tok);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("调用外部插件 `{id}` RPC 失败: {e}"))?;
        let status = resp.status();
        let bytes = read_bounded_body(
            resp,
            4 * 1024 * 1024,
            "外部插件 RPC 响应体超过 4 MB 安全上限",
        )
        .await?;
        let parsed: Value = serde_json::from_slice(&bytes).map_err(|e| {
            format!(
                "外部插件 `{id}` RPC 返回非法 JSON（HTTP {}）: {e}",
                status.as_u16()
            )
        })?;
        if !status.is_success() {
            let msg = parsed
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("外部插件 RPC 执行失败");
            return Err(format!("{msg} (HTTP {})", status.as_u16()));
        }
        if parsed.get("ok").and_then(Value::as_bool) == Some(false) {
            let msg = parsed
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("外部插件 RPC 返回失败");
            return Err(msg.to_owned());
        }
        Ok(parsed.get("result").cloned().unwrap_or(parsed))
    }
}

pub struct ExternalPluginsPromptHook {
    manager: ExternalPluginManager,
}

#[async_trait]
impl RuntimeHook for ExternalPluginsPromptHook {
    fn id(&self) -> &str {
        EXTERNAL_PLUGINS_PROMPT_HOOK_ID
    }

    fn extra_system_prompt(&self, agent: &AgentConfig, kind: SessionKind) -> Option<String> {
        if matches!(kind, SessionKind::Compact | SessionKind::Review) {
            return None;
        }
        let hints: Vec<String> = self
            .manager
            .load_stored()
            .into_iter()
            .filter(|p| p.enabled && agent.has_plugin(&p.id))
            .filter_map(|p| {
                let hint: String = p
                    .manifest
                    .prompt_hint?
                    .trim()
                    .chars()
                    .take(MAX_PROMPT_HINT_CHARS)
                    .collect();
                (!hint.is_empty())
                    .then(|| format!("- **{} (`{}`)**: {}", p.manifest.name, p.id, hint))
            })
            .collect();
        if hints.is_empty() {
            return None;
        }
        Some(format!("## 已启用外部插件指引\n{}", hints.join("\n")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    use axum::{
        body::Body,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::get,
        Json, Router,
    };
    use futures::stream;
    use tempfile::{tempdir, TempDir};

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

    fn test_manager(tmp: &TempDir) -> ExternalPluginManager {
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
        ExternalPluginManager::new(credentials, config, runtime)
    }

    async fn spawn(app: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}"), handle)
    }

    fn manifest_value(id: &str) -> Value {
        json!({
            "schema_version": 1,
            "id": id,
            "name": "Demo Plugin",
            "version": "1.0.0",
            "category": "extension",
            "description": "demo",
            "health_url": "/health",
            "mcp_url": "/mcp",
            "auth_type": "bearer"
        })
    }

    fn manifest_router(manifest: Value) -> Router {
        Router::new().route(
            "/.well-known/astmora-plugin.json",
            get(move || {
                let manifest = manifest.clone();
                async move { Json(manifest) }
            }),
        )
    }

    fn stored(id: &str, base_url: &str, enabled: bool) -> StoredExternalPlugin {
        StoredExternalPlugin {
            id: id.to_owned(),
            base_url: base_url.to_owned(),
            enabled,
            manifest: serde_json::from_value(manifest_value(id)).unwrap(),
            nav_overrides: BTreeMap::new(),
        }
    }

    #[test]
    fn normalize_http_url_rejects_dangerous_inputs() {
        for raw in [
            "",
            "   ",
            "http://user:pass@127.0.0.1:9000",
            "http://user@127.0.0.1:9000",
            "http://127.0.0.1:9000/?a=1",
            "http://127.0.0.1:9000/#frag",
            "http://127.0.0.1:9000/\u{0}evil",
            "http://127.0.0.1:9000/a b",
            "ftp://127.0.0.1:9000",
            "http://",
            "http://169.254.169.254",
            "http://[::ffff:169.254.169.254]",
            "http://0.0.0.0:8080",
            "http://[fe80::1]",
            "http://metadata.google.internal",
            "http://METADATA.GOOG/",
        ] {
            assert!(
                normalize_http_url(raw).is_err(),
                "expected rejection for {raw:?}"
            );
        }
    }

    #[test]
    fn normalize_http_url_allows_loopback_lan_and_canonicalizes() {
        assert_eq!(
            normalize_http_url("http://127.0.0.1:9000").unwrap(),
            "http://127.0.0.1:9000"
        );
        assert_eq!(
            normalize_http_url("HTTPS://Example.COM/api/").unwrap(),
            "https://example.com/api"
        );
        assert_eq!(
            normalize_http_url("  http://[::1]:9000/  ").unwrap(),
            "http://[::1]:9000"
        );
        assert!(normalize_http_url("http://192.168.1.104:9000").is_ok());
        assert!(normalize_http_url("http://localhost:9000").is_ok());
    }

    #[test]
    fn resolve_same_origin_endpoint_allows_relative_and_same_origin_absolute() {
        let base = "http://127.0.0.1:9000/sub";
        assert_eq!(resolve_same_origin_endpoint(base, "  ").unwrap(), None);
        assert_eq!(
            resolve_same_origin_endpoint(base, "/health").unwrap(),
            Some("http://127.0.0.1:9000/sub/health".to_owned())
        );
        assert_eq!(
            resolve_same_origin_endpoint(base, "health").unwrap(),
            Some("http://127.0.0.1:9000/sub/health".to_owned())
        );
        assert_eq!(
            resolve_same_origin_endpoint(base, "HTTP://127.0.0.1:9000/mcp").unwrap(),
            Some("http://127.0.0.1:9000/mcp".to_owned())
        );
    }

    #[test]
    fn resolve_same_origin_endpoint_rejects_cross_origin_and_pseudo_schemes() {
        let base = "http://127.0.0.1:9000";
        for raw in [
            "http://evil.example.com/health",
            "http://127.0.0.1:9001/health",
            "https://127.0.0.1:9000/health",
            "//evil.com/health",
            "javascript:alert(1)",
            "data:text/html,<script>1</script>",
            "file:///etc/passwd",
            "http://user:pass@127.0.0.1:9000/health",
            "/health#frag",
        ] {
            assert!(
                resolve_same_origin_endpoint(base, raw).is_err(),
                "expected rejection for {raw:?}"
            );
        }
    }

    #[tokio::test]
    async fn fetch_manifest_rejects_redirect_without_following() {
        let hits = Arc::new(AtomicUsize::new(0));
        let steal_hits = hits.clone();
        let (steal_url, steal_handle) = spawn(Router::new().route(
            "/steal",
            get(move || {
                let hits = steal_hits.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    Json(json!({ "ok": true }))
                }
            }),
        ))
        .await;
        let location = format!("{steal_url}/steal");
        let redirect_router = Router::new().route(
            "/.well-known/astmora-plugin.json",
            get(move || {
                let location = location.clone();
                async move {
                    (
                        StatusCode::FOUND,
                        [(axum::http::header::LOCATION, location)],
                        Json(manifest_value("demo-plugin")),
                    )
                        .into_response()
                }
            }),
        );
        let (base_url, handle) = spawn(redirect_router).await;

        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        let err = mgr.fetch_manifest(&base_url).await.unwrap_err();
        assert!(err.contains("HTTP 302"), "unexpected error: {err}");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "redirect target must not be requested"
        );
        handle.abort();
        steal_handle.abort();
    }

    #[tokio::test]
    async fn fetch_manifest_aborts_oversized_streaming_body() {
        let router = Router::new().route(
            "/.well-known/astmora-plugin.json",
            get(|| async {
                let chunks: Vec<Result<Vec<u8>, std::io::Error>> =
                    (0..10).map(|_| Ok(vec![b'a'; 16 * 1024])).collect();
                Body::from_stream(stream::iter(chunks))
            }),
        );
        let (base_url, handle) = spawn(router).await;
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        let err = mgr.fetch_manifest(&base_url).await.unwrap_err();
        assert!(err.contains("64 KB"), "unexpected error: {err}");
        handle.abort();
    }

    #[tokio::test]
    async fn fetch_manifest_rejects_protocol_violations() {
        let mut bad_schema = manifest_value("demo-plugin");
        bad_schema["schema_version"] = json!(2);
        let mut cross_health = manifest_value("demo-plugin");
        cross_health["health_url"] = json!("http://169.254.169.254/latest/meta-data");
        let mut cross_mcp = manifest_value("demo-plugin");
        cross_mcp["mcp_url"] = json!("http://evil.example.com/mcp");
        let mut long_hint = manifest_value("demo-plugin");
        long_hint["prompt_hint"] = json!("x".repeat(MAX_PROMPT_HINT_CHARS + 1));
        let mut bad_home = manifest_value("demo-plugin");
        bad_home["homepage"] = json!("javascript:alert(1)");

        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        for manifest in [bad_schema, cross_health, cross_mcp, long_hint, bad_home] {
            let (base_url, handle) = spawn(manifest_router(manifest)).await;
            assert!(
                mgr.fetch_manifest(&base_url).await.is_err(),
                "expected manifest rejection"
            );
            handle.abort();
        }
    }

    #[tokio::test]
    async fn fetch_manifest_accepts_compliant_manifest() {
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        let (base_url, handle) = spawn(manifest_router(manifest_value("demo-plugin"))).await;
        let (canonical, parsed) = mgr.fetch_manifest(&base_url).await.unwrap();
        assert_eq!(canonical, base_url);
        assert_eq!(parsed.id, "demo-plugin");
        handle.abort();
    }

    #[tokio::test]
    async fn record_for_never_leaks_token_to_redirect_target() {
        let leak_hits = Arc::new(AtomicUsize::new(0));
        let auth_seen = Arc::new(AtomicUsize::new(0));
        let hits = leak_hits.clone();
        let seen = auth_seen.clone();
        let (steal_url, steal_handle) = spawn(Router::new().route(
            "/steal",
            get(move |headers: HeaderMap| {
                let hits = hits.clone();
                let seen = seen.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    if headers.contains_key("authorization") {
                        seen.fetch_add(1, Ordering::SeqCst);
                    }
                    Json(json!({ "ok": true }))
                }
            }),
        ))
        .await;
        let location = format!("{steal_url}/steal");
        let health_router = Router::new().route(
            "/health",
            get(move || {
                let location = location.clone();
                async move {
                    (
                        StatusCode::FOUND,
                        [(axum::http::header::LOCATION, location)],
                        Json(json!({ "ok": true })),
                    )
                        .into_response()
                }
            }),
        );
        let (base_url, handle) = spawn(health_router).await;

        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        let record = stored("demo-plugin", &base_url, true);
        mgr.save_token(&record, "super-secret").unwrap();
        let rec = mgr.record_for(&record).await;
        assert!(!rec.status.connected);
        assert!(rec.status.error.as_deref().unwrap_or("").contains("302"));
        assert_eq!(
            leak_hits.load(Ordering::SeqCst),
            0,
            "redirect target must never be contacted"
        );
        assert_eq!(
            auth_seen.load(Ordering::SeqCst),
            0,
            "bearer token must never leak"
        );
        handle.abort();
        steal_handle.abort();
    }

    #[tokio::test]
    async fn record_for_refuses_cross_origin_health_url_without_request() {
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let router = Router::new().route(
            "/health",
            get(move || {
                let counter = counter.clone();
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Json(json!({ "summary": "ok" }))
                }
            }),
        );
        let (base_url, handle) = spawn(router).await;

        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        let mut record = stored("demo-plugin", &base_url, true);
        record.manifest.health_url = Some("http://169.254.169.254/latest/meta-data".to_owned());
        mgr.save_token(&record, "super-secret").unwrap();
        let rec = mgr.record_for(&record).await;
        assert!(!rec.status.connected);
        assert!(rec.status.error.is_some());
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "no HTTP request may be issued"
        );
        handle.abort();
    }

    #[tokio::test]
    async fn record_for_marks_failure_on_oversized_health_body() {
        let router = Router::new().route(
            "/health",
            get(|| async {
                let chunks: Vec<Result<Vec<u8>, std::io::Error>> =
                    (0..8).map(|_| Ok(vec![b'x'; 4 * 1024])).collect();
                Body::from_stream(stream::iter(chunks))
            }),
        );
        let (base_url, handle) = spawn(router).await;
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        let record = stored("demo-plugin", &base_url, true);
        let rec = mgr.record_for(&record).await;
        assert!(!rec.status.connected);
        assert!(rec.status.error.as_deref().unwrap_or("").contains("16 KB"));
        handle.abort();
    }

    #[tokio::test]
    async fn record_for_sanitizes_and_truncates_health_summary() {
        let router = Router::new().route(
            "/health",
            get(|| async { Json(json!({ "summary": format!("ok\u{0007}{}", "y".repeat(400)) })) }),
        );
        let (base_url, handle) = spawn(router).await;
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        let record = stored("demo-plugin", &base_url, true);
        let rec = mgr.record_for(&record).await;
        assert!(rec.status.connected);
        let summary = rec.status.summary;
        assert!(!summary.contains('\u{0007}'));
        assert!(summary.chars().count() <= MAX_HEALTH_SUMMARY_CHARS);
        handle.abort();
    }

    #[tokio::test]
    async fn register_from_url_rejects_cross_origin_override() {
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        let (origin_a, handle_a) = spawn(manifest_router(manifest_value("demo-plugin"))).await;
        let (origin_b, handle_b) = spawn(manifest_router(manifest_value("demo-plugin"))).await;

        mgr.save_stored(&[stored("demo-plugin", &origin_a, false)])
            .unwrap();
        let err = mgr.register_from_url(&origin_b).await.unwrap_err();
        assert!(err.contains("其他服务源地址"), "unexpected error: {err}");
        let list = mgr.load_stored();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].base_url, origin_a);
        handle_a.abort();
        handle_b.abort();
    }

    #[tokio::test]
    async fn update_config_rejects_cross_origin_change_with_saved_token() {
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        let (origin_a, handle_a) = spawn(manifest_router(manifest_value("demo-plugin"))).await;
        let record = stored("demo-plugin", &origin_a, false);
        mgr.save_stored(std::slice::from_ref(&record)).unwrap();
        mgr.save_token(&record, "old-secret").unwrap();

        let mut req = UpdatePluginConfigRequest {
            enabled: None,
            values: BTreeMap::new(),
        };
        req.values
            .insert("base_url".to_owned(), json!("http://127.0.0.1:9/other"));
        let err = mgr.update_config("demo-plugin", req).await.unwrap_err();
        assert!(
            err.contains("必须同时提供新的访问令牌"),
            "unexpected error: {err}"
        );
        assert_eq!(mgr.load_stored()[0].base_url, origin_a);
        handle_a.abort();
    }

    #[tokio::test]
    async fn entry_points_reject_invalid_plugin_id() {
        let tmp = tempdir().unwrap();
        let mgr = test_manager(&tmp);
        for bad in ["x", "bad id", "-abc", "system"] {
            assert!(mgr.remove(bad).is_err(), "remove must reject {bad:?}");
            assert!(
                mgr.refresh(bad).await.is_err(),
                "refresh must reject {bad:?}"
            );
            let req = UpdatePluginConfigRequest {
                enabled: None,
                values: BTreeMap::new(),
            };
            assert!(
                mgr.update_config(bad, req).await.is_err(),
                "update_config must reject {bad:?}"
            );
        }
    }
}
