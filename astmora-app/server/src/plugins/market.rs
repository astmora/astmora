use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};

use chrono::Utc;
use futures::StreamExt;
use serde::Deserialize;

use crate::{
    capability::{
        blueprint::AgentBlueprint,
        compute_tree_sha256, static_scan_blueprint_yaml, static_scan_pack, LoadedPack,
    },
    config::{ConfigStore, UpsertConfigItem},
    domain::{atomic_write_bytes, atomic_write_json, validate_id},
    runtime::Runtime,
};

use super::{
    protocol::{
        AddMarketSourceRequest, MarketBlueprintEntry, MarketPluginEntry, MarketSopEntry,
        PluginCapability, PluginConfigField, PluginMarketResponse, PluginMarketSource,
    },
    skill_plugins::MarketInstalledMeta,
};

pub const CONFIG_KEY_PLUGIN_MARKET_SOURCES_JSON: &str = "ASTMORA_PLUGIN_REPOS_JSON";

const MAX_COPY_DEPTH: usize = 16;
const MAX_COPY_FILES: usize = 1_000;
const MAX_SINGLE_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_TOTAL_COPY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_REGISTRY_BYTES: usize = 4 * 1024 * 1024;
const MAX_BLUEPRINT_YAML_BYTES: usize = 1024 * 1024;

/// Hardened git configuration injected before every sub-command.
const GIT_SAFE_ARGS: &[&str] = &[
    "-c",
    "protocol.ext.allow=never",
    "-c",
    "protocol.file.allow=never",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.symlinks=false",
    "-c",
    "submodule.recurse=false",
];

#[derive(Clone, Debug, Deserialize)]
struct RegistryFile {
    #[serde(default = "default_schema_v2")]
    schema_version: u32,
    #[serde(default)]
    plugins: BTreeMap<String, RegistryPluginEntry>,
    #[serde(default)]
    sops: BTreeMap<String, RegistrySopEntry>,
    #[serde(default)]
    blueprints: BTreeMap<String, RegistryBlueprintEntry>,
}

fn default_schema_v2() -> u32 {
    2
}

#[derive(Clone, Debug, Deserialize)]
struct RegistryVersionEntry {
    #[allow(dead_code)]
    #[serde(default)]
    git_tag: Option<String>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    tree_sha256: Option<String>,
    #[serde(default)]
    trained_targets: Vec<serde_json::Value>,
}

#[derive(Clone, Debug, Deserialize)]
struct RegistryPluginEntry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    latest: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    capabilities: Vec<PluginCapability>,
    #[serde(default)]
    required_tools: Vec<String>,
    #[serde(default)]
    config_schema: Vec<PluginConfigField>,
    #[serde(default)]
    has_adapter: bool,
    #[serde(default)]
    versions: BTreeMap<String, RegistryVersionEntry>,
}

#[derive(Clone, Debug, Deserialize)]
struct RegistrySopEntry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    latest: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    main_plugins: Vec<String>,
    #[serde(default)]
    fork_plugins: Vec<String>,
    #[serde(default)]
    requires_plugins: Vec<String>,
    #[serde(default)]
    versions: BTreeMap<String, RegistryVersionEntry>,
}

#[derive(Clone, Debug, Deserialize)]
struct RegistryBlueprintEntry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    requires_sops: Vec<String>,
    #[serde(default)]
    requires_plugins: Vec<String>,
    #[serde(default)]
    permission_mode: Option<String>,
}

#[derive(Clone, Debug)]
struct LoadedMarketSource {
    meta: PluginMarketSource,
    local_root: Option<PathBuf>,
    registry: Option<RegistryFile>,
}

fn should_skip_tree_entry(name: &str) -> bool {
    matches!(
        name,
        ".git" | ".DS_Store" | "__pycache__" | ".pytest_cache" | ".market-meta.json"
    )
}

#[derive(Clone, Copy, Debug)]
struct CopyBudget {
    max_depth: usize,
    max_files: usize,
    max_single_file_bytes: u64,
    max_total_bytes: u64,
    files: usize,
    total_bytes: u64,
}

impl Default for CopyBudget {
    fn default() -> Self {
        Self {
            max_depth: MAX_COPY_DEPTH,
            max_files: MAX_COPY_FILES,
            max_single_file_bytes: MAX_SINGLE_FILE_BYTES,
            max_total_bytes: MAX_TOTAL_COPY_BYTES,
            files: 0,
            total_bytes: 0,
        }
    }
}

fn copy_dir_filtered(src: &Path, dst: &Path) -> Result<(), String> {
    let mut budget = CopyBudget::default();
    copy_dir_filtered_with(src, dst, &mut budget, 0)
}

fn copy_dir_filtered_with(
    src: &Path,
    dst: &Path,
    budget: &mut CopyBudget,
    depth: usize,
) -> Result<(), String> {
    if depth > budget.max_depth {
        return Err(format!(
            "目录层级超过上限 {}: {}",
            budget.max_depth,
            src.display()
        ));
    }
    if !src.is_dir() {
        return Err(format!("源目录不存在: {}", src.display()));
    }
    std::fs::create_dir_all(dst).map_err(|e| format!("创建目标目录失败 `{}`: {e}", dst.display()))?;
    for entry in std::fs::read_dir(src).map_err(|e| format!("读取目录失败 `{}`: {e}", src.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let file_name = entry.file_name();
        let name_str = file_name.to_string_lossy();
        if should_skip_tree_entry(&name_str) {
            continue;
        }
        let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            return Err(format!("安全策略禁止符号链接: {}", path.display()));
        }
        let target = dst.join(&*name_str);
        if meta.is_dir() {
            copy_dir_filtered_with(&path, &target, budget, depth + 1)?;
        } else if meta.is_file() {
            if budget.files >= budget.max_files {
                return Err(format!("文件数量超过上限 {}", budget.max_files));
            }
            if meta.len() > budget.max_single_file_bytes {
                return Err(format!(
                    "文件过大 `{}`: {} 字节 > 上限 {} 字节",
                    path.display(),
                    meta.len(),
                    budget.max_single_file_bytes
                ));
            }
            if budget.total_bytes.saturating_add(meta.len()) > budget.max_total_bytes {
                return Err(format!("复制总字节超过上限 {} 字节", budget.max_total_bytes));
            }
            budget.files += 1;
            let bytes = std::fs::read(&path)
                .map_err(|e| format!("读取文件失败 `{}`: {e}", path.display()))?;
            let len = bytes.len() as u64;
            if len > budget.max_single_file_bytes
                || budget.total_bytes.saturating_add(len) > budget.max_total_bytes
            {
                return Err(format!("复制预算超限 `{}`: {len} 字节", path.display()));
            }
            budget.total_bytes += len;
            atomic_write_bytes(&target, &bytes)
                .map_err(|e| format!("写入文件失败 `{}`: {e}", target.display()))?;
        }
    }
    Ok(())
}

fn safe_rel_path(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let trimmed = rel.trim().trim_start_matches('/');
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.contains("..")
        || trimmed.contains('\\')
    {
        return Err(format!("非法相对路径: `{rel}`"));
    }
    let joined = root.join(trimmed);
    if let Ok(meta) = std::fs::symlink_metadata(&joined) {
        if meta.file_type().is_symlink() {
            return Err(format!("安全策略禁止符号链接: {}", joined.display()));
        }
    }
    let canon_root = std::fs::canonicalize(root)
        .map_err(|e| format!("解析根目录 `{}` 失败: {e}", root.display()))?;
    let canon_joined = std::fs::canonicalize(&joined)
        .map_err(|e| format!("解析路径 `{}` 失败: {e}", joined.display()))?;
    if !canon_joined.starts_with(&canon_root) {
        return Err(format!("路径越界: `{rel}`"));
    }
    Ok(joined)
}

fn validate_git_branch(raw: &str) -> Result<String, String> {
    let branch = raw.trim();
    if branch.is_empty() || branch.len() > 128 {
        return Err(format!("非法的 Git 分支名: `{raw}`"));
    }
    if branch.starts_with('-') || branch.starts_with('.') || branch.starts_with('/') {
        return Err(format!("非法的 Git 分支名: `{raw}`"));
    }
    if branch.ends_with('/') || branch.ends_with('.') || branch.ends_with(".lock") {
        return Err(format!("非法的 Git 分支名: `{raw}`"));
    }
    if branch.contains("..") || branch.contains("@{") || branch.contains("//") {
        return Err(format!("非法的 Git 分支名: `{raw}`"));
    }
    if !branch
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'))
    {
        return Err(format!("非法的 Git 分支名: `{raw}`"));
    }
    Ok(branch.to_owned())
}

fn validate_http_market_url(raw: &str) -> Result<String, String> {
    let url = raw.trim();
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("非法的市场源地址: `{raw}`"));
    }
    let lower = url.to_ascii_lowercase();
    let rest = match lower.strip_prefix("https://") {
        Some(rest) => rest,
        None => lower
            .strip_prefix("http://")
            .ok_or_else(|| format!("市场源地址仅支持 http(s): `{raw}`"))?,
    };
    if rest.is_empty() || rest.starts_with('/') || rest.starts_with('?') || rest.starts_with('#') {
        return Err(format!("非法的市场源地址: `{raw}`"));
    }
    Ok(url.to_owned())
}

fn validate_market_location(raw: &str) -> Result<String, String> {
    let location = raw.trim();
    if location.is_empty() {
        return Err("市场源地址不能为空".to_owned());
    }
    if location.chars().any(char::is_control) || location.starts_with('-') {
        return Err(format!("非法的市场源地址: `{raw}`"));
    }
    let lower = location.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return validate_http_market_url(location);
    }
    if Path::new(location).is_dir() {
        return Ok(location.to_owned());
    }
    Err(format!(
        "市场源地址必须为 http(s) URL 或已存在的本地目录: `{raw}`"
    ))
}

fn parse_registry_bytes(raw: &[u8]) -> Result<RegistryFile, String> {
    let reg: RegistryFile =
        serde_json::from_slice(raw).map_err(|e| format!("解析 registry.json 失败: {e}"))?;
    if reg.schema_version != 2 {
        return Err(format!("不支持的仓库 schema_version={}", reg.schema_version));
    }
    Ok(reg)
}

async fn read_bounded_http_bytes(resp: reqwest::Response, cap: usize) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length() {
        if len > cap as u64 {
            return Err(format!("响应体过大: {len} 字节 > 上限 {cap} 字节"));
        }
    }
    let mut stream = resp.bytes_stream();
    let mut buf: Vec<u8> = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("读取响应体失败: {e}"))?;
        if buf.len().saturating_add(chunk.len()) > cap {
            return Err(format!("响应体超过上限 {cap} 字节"));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

fn read_bounded_file_to_string(path: &Path, cap: usize) -> Result<String, String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("读取 `{}` 失败: {e}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("安全策略禁止符号链接: {}", path.display()));
    }
    if !meta.is_file() {
        return Err(format!("不是普通文件: {}", path.display()));
    }
    if meta.len() > cap as u64 {
        return Err(format!(
            "文件过大 `{}`: {} 字节 > 上限 {cap} 字节",
            path.display(),
            meta.len()
        ));
    }
    let raw =
        std::fs::read_to_string(path).map_err(|e| format!("读取 `{}` 失败: {e}", path.display()))?;
    if raw.len() > cap {
        return Err(format!(
            "文件过大 `{}`: {} 字节 > 上限 {cap} 字节",
            path.display(),
            raw.len()
        ));
    }
    Ok(raw)
}

/// Removes its path on drop unless explicitly disarmed after a successful swap.
struct ScopedDirGuard {
    path: PathBuf,
    armed: bool,
}

impl Drop for ScopedDirGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

/// Transactional directory swap: stage into a sibling temp dir, back up the
/// previous install, then rename into place; roll back on failure.
fn replace_dir_atomically(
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
    atomic_write_json(&tmp_dir.join(".market-meta.json"), meta)
        .map_err(|e| format!("写入市场安装元数据失败: {e}"))?;

    let had_dest = dest_dir.exists();
    if had_dest {
        std::fs::rename(dest_dir, &bak_dir)
            .map_err(|e| format!("备份旧版本目录失败 `{}`: {e}", dest_dir.display()))?;
    }
    if let Err(e) = std::fs::rename(&tmp_dir, dest_dir) {
        if had_dest {
            let _ = std::fs::rename(&bak_dir, dest_dir);
        }
        return Err(format!("替换目标目录失败 `{}`: {e}", dest_dir.display()));
    }
    guard.armed = false;
    if had_dest {
        let _ = std::fs::remove_dir_all(&bak_dir);
    }
    Ok(())
}

fn detect_default_official_location(cap_root: &Path) -> String {
    if let Ok(env_url) = std::env::var("ASTMORA_PLUGINS_REPO_URL") {
        let trimmed = env_url.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    let candidates = [
        cap_root.join("../astmora-plugins"),
        cap_root.join("../../astmora-plugins"),
        PathBuf::from("astmora-plugins"),
        PathBuf::from("../astmora-plugins"),
        PathBuf::from("../../astmora-plugins"),
    ];
    for candidate in candidates {
        if candidate.join("registry.json").is_file() {
            if let Ok(canon) = std::fs::canonicalize(&candidate) {
                return canon.to_string_lossy().to_string();
            }
            return candidate.to_string_lossy().to_string();
        }
    }
    "https://github.com/astmora/astmora-plugins".to_owned()
}

async fn run_git_command(args: &[String]) -> Result<std::process::Output, String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(45), cmd.output())
        .await
        .map_err(|_| "git 命令执行超时（45s）".to_owned())?
        .map_err(|e| format!("执行 git 失败: {e}"))
}

fn git_base_args() -> Vec<String> {
    GIT_SAFE_ARGS.iter().map(|s| (*s).to_owned()).collect()
}

async fn run_git_sync(location: &str, branch: &str, cache_dir: &Path) -> Result<(), String> {
    let location = validate_http_market_url(location)?;
    let branch = validate_git_branch(branch)?;
    if let Some(parent) = cache_dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建市场缓存目录失败: {e}"))?;
    }
    let git_dir = cache_dir.join(".git");
    let cache_str = cache_dir.to_string_lossy().to_string();
    let status = if git_dir.is_dir() {
        let mut args = git_base_args();
        for s in ["-C", &cache_str, "fetch", "--depth", "1", "origin", "--", &branch] {
            args.push(s.to_owned());
        }
        let fetch = run_git_command(&args).await?;
        if !fetch.status.success() {
            return Err(format!(
                "git fetch 失败: {}",
                String::from_utf8_lossy(&fetch.stderr).trim()
            ));
        }
        let mut args = git_base_args();
        for s in ["-C", &cache_str, "checkout", "-B", &branch, "FETCH_HEAD", "--"] {
            args.push(s.to_owned());
        }
        run_git_command(&args).await?
    } else {
        if cache_dir.exists() {
            let _ = std::fs::remove_dir_all(cache_dir);
        }
        let mut args = git_base_args();
        for s in ["clone", "--depth", "1", "--branch", &branch, "--", &location, &cache_str] {
            args.push(s.to_owned());
        }
        run_git_command(&args).await?
    };

    if !status.status.success() {
        return Err(format!(
            "同步仓库失败 `{location}`: {}",
            String::from_utf8_lossy(&status.stderr).trim()
        ));
    }
    Ok(())
}

#[derive(Clone)]
pub struct PluginMarketManager {
    config: ConfigStore,
    runtime: Runtime,
    http: reqwest::Client,
}

impl PluginMarketManager {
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
        self.runtime.capabilities().root().join(".plugin-market-cache")
    }

    fn official_source(&self) -> PluginMarketSource {
        PluginMarketSource {
            id: "official".to_owned(),
            name: "Astmora 官方插件市场".to_owned(),
            location: detect_default_official_location(self.runtime.capabilities().root()),
            branch: "main".to_owned(),
            builtin: true,
            last_synced_at: None,
            last_error: None,
        }
    }

    pub fn load_sources(&self) -> Vec<PluginMarketSource> {
        let mut sources = vec![self.official_source()];
        let Ok((views, _)) = self.config.list_views(None) else {
            return sources;
        };
        let Some(item) = views
            .into_iter()
            .find(|v| v.key == CONFIG_KEY_PLUGIN_MARKET_SOURCES_JSON)
        else {
            return sources;
        };
        if !item.enabled || item.value.trim().is_empty() {
            return sources;
        }
        if let Ok(saved) = serde_json::from_str::<Vec<PluginMarketSource>>(&item.value) {
            for s in saved {
                if s.id == "official" {
                    sources[0].last_synced_at = s.last_synced_at.or(sources[0].last_synced_at.clone());
                    sources[0].last_error = s.last_error;
                } else {
                    sources.push(s);
                }
            }
        }
        sources
    }

    fn save_sources(&self, sources: &[PluginMarketSource]) -> Result<(), String> {
        let json_str = serde_json::to_string(sources)
            .map_err(|e| format!("序列化插件市场源失败: {e}"))?;
        self.config
            .upsert_item(UpsertConfigItem {
                key: CONFIG_KEY_PLUGIN_MARKET_SOURCES_JSON.to_owned(),
                value: json_str,
                category: Some("runtime".to_owned()),
                description: Some("Astmora 插件市场软件源清单".to_owned()),
                is_secret: Some(false),
                inject_env: Some(false),
                enabled: Some(true),
                preserve_secret_if_empty: false,
            })
            .map_err(|e| format!("保存插件市场源失败: {e}"))?;
        Ok(())
    }

    pub fn add_source(&self, req: AddMarketSourceRequest) -> Result<Vec<PluginMarketSource>, String> {
        let id = req.id.trim().to_owned();
        validate_id(&id).map_err(|e| format!("无效市场源 ID: {e}"))?;
        if id == "official" {
            return Err("`official` 为系统内置官方源，请直接通过其他 ID 添加第三方源".to_owned());
        }
        let location = req.location.trim().to_owned();
        if location.is_empty() {
            return Err("市场源地址不能为空".to_owned());
        }
        let location = validate_market_location(&location)?;
        let name = req
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&id)
            .to_owned();
        let branch = req
            .branch
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("main")
            .to_owned();
        let branch = validate_git_branch(&branch)?;

        let mut sources = self.load_sources();
        if let Some(existing) = sources.iter_mut().find(|s| s.id == id) {
            existing.name = name;
            existing.location = location;
            existing.branch = branch;
            existing.last_error = None;
        } else {
            sources.push(PluginMarketSource {
                id,
                name,
                location,
                branch,
                builtin: false,
                last_synced_at: None,
                last_error: None,
            });
        }
        self.save_sources(&sources)?;
        Ok(sources)
    }

    pub fn remove_source(&self, id: &str) -> Result<Vec<PluginMarketSource>, String> {
        validate_id(id).map_err(|e| format!("无效市场源 ID: {e}"))?;
        if id == "official" {
            return Err("官方默认插件市场源不可移除".to_owned());
        }
        let mut sources = self.load_sources();
        let before = sources.len();
        sources.retain(|s| s.id != id);
        if sources.len() == before {
            return Err(format!("未找到市场源 `{id}`"));
        }
        let cache_dir = self.cache_root().join(id);
        if cache_dir.is_dir() {
            let _ = std::fs::remove_dir_all(&cache_dir);
        }
        self.save_sources(&sources)?;
        Ok(sources)
    }

    async fn read_source_registry(&self, mut src: PluginMarketSource, force_sync: bool) -> LoadedMarketSource {
        let local_path = PathBuf::from(&src.location);
        if local_path.is_dir() {
            let reg_path = local_path.join("registry.json");
            match read_bounded_file_to_string(&reg_path, MAX_REGISTRY_BYTES)
                .and_then(|raw| parse_registry_bytes(raw.as_bytes()))
            {
                Ok(reg) => {
                    src.last_error = None;
                    if src.last_synced_at.is_none() || force_sync {
                        src.last_synced_at = Some(Utc::now().to_rfc3339());
                    }
                    return LoadedMarketSource {
                        meta: src,
                        local_root: Some(local_path),
                        registry: Some(reg),
                    };
                }
                Err(e) => {
                    src.last_error = Some(e);
                    return LoadedMarketSource {
                        meta: src,
                        local_root: Some(local_path),
                        registry: None,
                    };
                }
            }
        }

        // Check static HTTP registry endpoint if URL is not `.git`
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
                        .and_then(|raw| parse_registry_bytes(&raw))
                    {
                        Ok(reg) => {
                            src.last_error = None;
                            src.last_synced_at = Some(Utc::now().to_rfc3339());
                            return LoadedMarketSource {
                                meta: src,
                                local_root: None,
                                registry: Some(reg),
                            };
                        }
                        Err(e) => {
                            src.last_error = Some(e);
                        }
                    }
                }
            }
        }

        // Remote git repository cached locally
        let cache_dir = self.cache_root().join(&src.id);
        if force_sync {
            if let Err(e) = run_git_sync(&src.location, &src.branch, &cache_dir).await {
                src.last_error = Some(e);
                return LoadedMarketSource {
                    meta: src,
                    local_root: None,
                    registry: None,
                };
            }
        }

        if cache_dir.join("registry.json").is_file() {
            let reg_path = cache_dir.join("registry.json");
            match read_bounded_file_to_string(&reg_path, MAX_REGISTRY_BYTES)
                .and_then(|raw| parse_registry_bytes(raw.as_bytes()))
            {
                Ok(reg) => {
                    src.last_error = None;
                    if src.last_synced_at.is_none() || force_sync {
                        src.last_synced_at = Some(Utc::now().to_rfc3339());
                    }
                    return LoadedMarketSource {
                        meta: src,
                        local_root: Some(cache_dir),
                        registry: Some(reg),
                    };
                }
                Err(e) => {
                    src.last_error = Some(format!("解析缓存索引失败: {e}"));
                }
            }
        } else if src.last_error.is_none() {
            src.last_error = Some("远程仓库尚未同步，请点击「同步市场索引」拉取".to_owned());
        }

        LoadedMarketSource {
            meta: src,
            local_root: None,
            registry: None,
        }
    }

    pub async fn sync_sources(&self) -> PluginMarketResponse {
        let sources = self.load_sources();
        let mut loaded = Vec::with_capacity(sources.len());
        let mut updated_meta = Vec::with_capacity(sources.len());
        for src in sources {
            let item = self.read_source_registry(src, true).await;
            updated_meta.push(item.meta.clone());
            loaded.push(item);
        }
        let _ = self.save_sources(&updated_meta);
        self.build_market_response(loaded)
    }

    pub async fn list_market(&self) -> PluginMarketResponse {
        let sources = self.load_sources();
        let mut loaded = Vec::with_capacity(sources.len());
        for src in sources {
            loaded.push(self.read_source_registry(src, false).await);
        }
        self.build_market_response(loaded)
    }

    fn build_market_response(&self, loaded: Vec<LoadedMarketSource>) -> PluginMarketResponse {
        let caps = self.runtime.capabilities();
        let mut installed_versions: BTreeMap<String, Option<String>> = BTreeMap::new();
        if let Ok(plugin_docs) = caps.list_plugin_skills() {
            for doc in plugin_docs {
                let ver = Path::new(&doc.source_path)
                    .parent()
                    .and_then(|d| std::fs::read_to_string(d.join("PLUGIN.yaml")).ok())
                    .and_then(|raw| serde_yaml_ng::from_str::<serde_json::Value>(&raw).ok())
                    .and_then(|v| v.get("version").and_then(|x| x.as_str()).map(str::to_owned));
                installed_versions.insert(doc.id, ver);
            }
        }
        let installed_packs: HashSet<String> = caps
            .list_packs()
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.id)
            .collect();
        let installed_blueprints: HashSet<String> = caps
            .list_blueprints()
            .unwrap_or_default()
            .into_iter()
            .map(|b| b.id)
            .collect();

        let mut sources = Vec::with_capacity(loaded.len());
        let mut plugins = Vec::new();
        let mut sops = Vec::new();
        let mut blueprints = Vec::new();

        for src in loaded {
            let source_id = src.meta.id.clone();
            let source_name = src.meta.name.clone();
            sources.push(src.meta);
            let Some(reg) = src.registry else {
                continue;
            };

            for (id, entry) in reg.plugins {
                let ver = entry.versions.get(&entry.latest);
                let installed_version = installed_versions.get(&id).and_then(|v| v.clone());
                let installed = caps.find_skill_anywhere(&id).ok().flatten().is_some();
                plugins.push(MarketPluginEntry {
                    id: id.clone(),
                    source_id: source_id.clone(),
                    source_name: source_name.clone(),
                    name: if entry.name.trim().is_empty() { id } else { entry.name },
                    version: entry.latest,
                    category: entry.category,
                    tags: entry.tags,
                    description: entry.description,
                    capabilities: entry.capabilities,
                    required_tools: entry.required_tools,
                    has_config_schema: !entry.config_schema.is_empty(),
                    has_adapter: entry.has_adapter,
                    tree_sha256: ver.and_then(|v| v.tree_sha256.clone()),
                    trained_target_count: ver.map(|v| v.trained_targets.len()).unwrap_or(0),
                    installed,
                    installed_version,
                });
            }

            for (id, entry) in reg.sops {
                let mut missing = Vec::new();
                for req_pid in &entry.requires_plugins {
                    if caps.find_skill_anywhere(req_pid).ok().flatten().is_none()
                        && !missing.iter().any(|m| m == req_pid)
                    {
                        missing.push(req_pid.clone());
                    }
                }
                sops.push(MarketSopEntry {
                    id: id.clone(),
                    source_id: source_id.clone(),
                    source_name: source_name.clone(),
                    name: if entry.name.trim().is_empty() { id.clone() } else { entry.name },
                    version: entry.latest,
                    category: entry.category,
                    tags: entry.tags,
                    description: entry.description,
                    main_plugins: entry.main_plugins,
                    fork_plugins: entry.fork_plugins,
                    requires_plugins: entry.requires_plugins,
                    missing_plugins: missing,
                    installed: installed_packs.contains(&id),
                });
            }

            for (id, entry) in reg.blueprints {
                blueprints.push(MarketBlueprintEntry {
                    id: id.clone(),
                    source_id: source_id.clone(),
                    source_name: source_name.clone(),
                    name: if entry.name.trim().is_empty() { id.clone() } else { entry.name },
                    version: entry.version,
                    category: entry.category,
                    description: entry.description,
                    requires_sops: entry.requires_sops,
                    requires_plugins: entry.requires_plugins,
                    permission_mode: entry.permission_mode,
                    installed: installed_blueprints.contains(&id),
                });
            }
        }

        plugins.sort_by(|a, b| a.id.cmp(&b.id));
        sops.sort_by(|a, b| a.id.cmp(&b.id));
        blueprints.sort_by(|a, b| a.id.cmp(&b.id));

        PluginMarketResponse {
            sources,
            plugins,
            sops,
            blueprints,
        }
    }

    async fn resolve_local_source_for_install(&self, source_id: Option<&str>) -> Result<(PluginMarketSource, PathBuf, RegistryFile), String> {
        let sources = self.load_sources();
        let target_id = source_id.map(str::trim).filter(|s| !s.is_empty());
        let chosen = match target_id {
            Some(id) => sources
                .into_iter()
                .find(|s| s.id == id)
                .ok_or_else(|| format!("未找到市场源 `{id}`"))?,
            None => sources
                .into_iter()
                .next()
                .ok_or_else(|| "未配置任何插件市场源".to_owned())?,
        };
        let mut loaded = self.read_source_registry(chosen.clone(), false).await;
        if loaded.local_root.is_none() || loaded.registry.is_none() {
            loaded = self.read_source_registry(chosen, true).await;
        }
        let local_root = loaded
            .local_root
            .ok_or_else(|| loaded.meta.last_error.clone().unwrap_or_else(|| "市场源本地文件未就绪".to_owned()))?;
        let registry = loaded
            .registry
            .ok_or_else(|| loaded.meta.last_error.clone().unwrap_or_else(|| "无法读取 registry.json".to_owned()))?;
        Ok((loaded.meta, local_root, registry))
    }

    pub async fn install_plugin(&self, source_id: Option<&str>, plugin_id: &str) -> Result<String, String> {
        validate_id(plugin_id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let (source_meta, repo_root, registry) = self.resolve_local_source_for_install(source_id).await?;
        let entry = registry
            .plugins
            .get(plugin_id)
            .ok_or_else(|| format!("市场源 `{}` 中未找到插件 `{plugin_id}`", source_meta.id))?;
        let ver_entry = entry
            .versions
            .get(&entry.latest)
            .ok_or_else(|| format!("插件 `{plugin_id}` 缺少版本 `{}` 元数据", entry.latest))?;

        let src_dir = safe_rel_path(&repo_root, &ver_entry.path)?;
        let stage = tempfile::tempdir().map_err(|e| format!("创建临时校验目录失败: {e}"))?;
        copy_dir_filtered(&src_dir, stage.path())?;

        if let Some(expected_sha) = ver_entry.tree_sha256.as_deref() {
            let actual_sha = compute_tree_sha256(stage.path())
                .map_err(|e| format!("计算插件 SHA-256 失败: {e}"))?;
            if actual_sha != expected_sha {
                return Err(format!(
                    "插件 `{plugin_id}` SHA-256 校验失败: 期望 {expected_sha}, 实际 {actual_sha}"
                ));
            }
        }

        let scan = static_scan_pack(stage.path())
            .map_err(|e| format!("执行插件安全扫描失败: {e}"))?;
        if scan.blocked || !scan.passed {
            let reasons: Vec<String> = scan
                .findings
                .into_iter()
                .map(|f| format!("[{}] {}", f.rule, f.detail))
                .collect();
            return Err(format!(
                "插件 `{plugin_id}` 未通过零信任安全检查: {}",
                reasons.join("; ")
            ));
        }

        let dest_dir = self.runtime.capabilities().plugins_dir().join(plugin_id);
        let meta = MarketInstalledMeta {
            source_id: source_meta.id,
            source_name: source_meta.name,
            version: entry.latest.clone(),
            tree_sha256: ver_entry.tree_sha256.clone(),
            installed_at: Utc::now().to_rfc3339(),
        };
        replace_dir_atomically(stage.path(), &dest_dir, &meta)?;

        Ok(entry.latest.clone())
    }

    pub async fn install_sop(
        &self,
        source_id: Option<&str>,
        sop_id: &str,
    ) -> Result<(LoadedPack, Vec<String>), String> {
        validate_id(sop_id).map_err(|e| format!("无效技能包 ID: {e}"))?;
        if sop_id == "session-compact" {
            return Err(format!("`{sop_id}` 为系统保留内核能力包，不能覆盖"));
        }

        let (source_meta, repo_root, registry) = self.resolve_local_source_for_install(source_id).await?;
        let entry = registry
            .sops
            .get(sop_id)
            .ok_or_else(|| format!("市场源 `{}` 中未找到 SOP `{sop_id}`", source_meta.id))?;
        let ver_entry = entry
            .versions
            .get(&entry.latest)
            .ok_or_else(|| format!("SOP `{sop_id}` 缺少版本 `{}` 元数据", entry.latest))?;

        // Auto-install any missing required atomic plugins first.
        let mut deps = Vec::new();
        for pid in entry
            .requires_plugins
            .iter()
            .chain(entry.main_plugins.iter())
            .chain(entry.fork_plugins.iter())
        {
            if !deps.iter().any(|existing| existing == pid) {
                deps.push(pid.clone());
            }
        }
        let mut installed_deps = Vec::new();
        let caps = self.runtime.capabilities();
        for pid in deps {
            if caps.find_skill_anywhere(&pid).ok().flatten().is_none() {
                Box::pin(self.install_plugin(Some(&source_meta.id), &pid)).await?;
                installed_deps.push(pid);
            }
        }

        let src_dir = safe_rel_path(&repo_root, &ver_entry.path)?;
        let stage = tempfile::tempdir().map_err(|e| format!("创建 SOP 临时校验目录失败: {e}"))?;
        copy_dir_filtered(&src_dir, stage.path())?;

        if let Some(expected_sha) = ver_entry.tree_sha256.as_deref() {
            let actual_sha = compute_tree_sha256(stage.path())
                .map_err(|e| format!("计算 SOP SHA-256 失败: {e}"))?;
            if actual_sha != expected_sha {
                return Err(format!(
                    "SOP `{sop_id}` SHA-256 校验失败: 期望 {expected_sha}, 实际 {actual_sha}"
                ));
            }
        }

        let scan = static_scan_pack(stage.path())
            .map_err(|e| format!("执行 SOP 安全扫描失败: {e}"))?;
        if scan.blocked || !scan.passed {
            let reasons: Vec<String> = scan
                .findings
                .into_iter()
                .map(|f| format!("[{}] {}", f.rule, f.detail))
                .collect();
            return Err(format!(
                "SOP `{sop_id}` 未通过零信任安全检查: {}",
                reasons.join("; ")
            ));
        }

        let dest_dir = caps.packs_dir().join(sop_id);
        let meta = MarketInstalledMeta {
            source_id: source_meta.id,
            source_name: source_meta.name,
            version: entry.latest.clone(),
            tree_sha256: ver_entry.tree_sha256.clone(),
            installed_at: Utc::now().to_rfc3339(),
        };
        replace_dir_atomically(stage.path(), &dest_dir, &meta)?;

        let pack = caps
            .load_pack(sop_id)
            .map_err(|e| format!("重载已安装 SOP 失败: {e}"))?
            .ok_or_else(|| format!("SOP `{sop_id}` 已写入但未能加载"))?;

        Ok((pack, installed_deps))
    }

    pub async fn install_blueprint(
        &self,
        source_id: Option<&str>,
        blueprint_id: &str,
    ) -> Result<(AgentBlueprint, Vec<String>, Vec<String>), String> {
        validate_id(blueprint_id).map_err(|e| format!("无效角色模板 ID: {e}"))?;
        let (source_meta, repo_root, registry) = self.resolve_local_source_for_install(source_id).await?;
        let entry = registry
            .blueprints
            .get(blueprint_id)
            .ok_or_else(|| format!("市场源 `{}` 中未找到角色模板 `{blueprint_id}`", source_meta.id))?;

        let src_file = safe_rel_path(&repo_root, &entry.path)?;
        let raw_yaml = read_bounded_file_to_string(&src_file, MAX_BLUEPRINT_YAML_BYTES)?;
        let scan = static_scan_blueprint_yaml(&entry.path, &raw_yaml);
        if scan.blocked || !scan.passed {
            let reasons: Vec<String> = scan
                .findings
                .into_iter()
                .map(|f| format!("[{}] {}", f.rule, f.detail))
                .collect();
            return Err(format!(
                "角色模板 `{blueprint_id}` 未通过零信任安全检查: {}",
                reasons.join("; ")
            ));
        }

        let caps = self.runtime.capabilities();
        let mut installed_sops = Vec::new();
        let mut installed_plugins = Vec::new();

        for sid in &entry.requires_sops {
            if caps.load_pack(sid).ok().flatten().is_none() {
                let (_, sop_deps) = Box::pin(self.install_sop(Some(&source_meta.id), sid)).await?;
                installed_sops.push(sid.clone());
                for dep in sop_deps {
                    if !installed_plugins.contains(&dep) {
                        installed_plugins.push(dep);
                    }
                }
            }
        }
        for pid in &entry.requires_plugins {
            if caps.find_skill_anywhere(pid).ok().flatten().is_none() {
                Box::pin(self.install_plugin(Some(&source_meta.id), pid)).await?;
                if !installed_plugins.contains(pid) {
                    installed_plugins.push(pid.clone());
                }
            }
        }

        let dest_dir = caps.blueprints_dir();
        std::fs::create_dir_all(&dest_dir)
            .map_err(|e| format!("创建 blueprints 目录失败: {e}"))?;
        atomic_write_bytes(&dest_dir.join(format!("{blueprint_id}.yaml")), raw_yaml.as_bytes())
            .map_err(|e| format!("写入角色模板文件失败: {e}"))?;

        let bp = caps
            .load_blueprint(blueprint_id)
            .map_err(|e| format!("重载角色模板失败: {e}"))?
            .ok_or_else(|| format!("角色模板 `{blueprint_id}` 已写入但未能加载"))?;

        Ok((bp, installed_sops, installed_plugins))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn validate_git_branch_rejects_injection_and_traversal() {
        for bad in [
            "--upload-pack=touch /tmp/pwn",
            "-x",
            "../x",
            "a/../b",
            ".lock",
            "main.lock",
            "a//b",
            "x@{1}",
            "main branch",
            "main\tbranch",
            "main\nrm -rf /",
            "/main",
            "main/",
            "main.",
            "",
            "   ",
        ] {
            assert!(
                validate_git_branch(bad).is_err(),
                "branch should be rejected: {bad:?}"
            );
        }
        assert_eq!(validate_git_branch("main").unwrap(), "main");
        assert_eq!(validate_git_branch("  release/v1.2  ").unwrap(), "release/v1.2");
        assert_eq!(validate_git_branch("feat_x-1").unwrap(), "feat_x-1");
    }

    #[test]
    fn validate_market_location_rejects_transport_helpers() {
        for bad in [
            "--upload-pack=touch /tmp/pwn",
            "ext::sh -c id",
            "fd::7",
            "file:///etc",
            "ssh://host/repo.git",
            "http://",
            "https://",
            "https:///etc",
            "https://?x=1",
            "",
            "   ",
            "/definitely/not/here/at/all",
        ] {
            assert!(
                validate_market_location(bad).is_err(),
                "location should be rejected: {bad:?}"
            );
        }
        assert_eq!(
            validate_market_location("https://github.com/astmora/astmora-plugins.git").unwrap(),
            "https://github.com/astmora/astmora-plugins.git"
        );
    }

    #[test]
    fn validate_market_location_accepts_existing_local_dirs() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("a/b")).unwrap();
        std::fs::create_dir_all(root.path().join("c")).unwrap();
        let plain = root.path().join("c").to_string_lossy().to_string();
        assert_eq!(validate_market_location(&plain).unwrap(), plain);
        let with_dotdot = format!("{}/a/b/../../c", root.path().display());
        assert_eq!(validate_market_location(&with_dotdot).unwrap(), with_dotdot);
    }

    #[test]
    fn safe_rel_path_rejects_traversal_and_control_bytes() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("real")).unwrap();
        std::fs::write(root.path().join("real/ok.txt"), b"ok").unwrap();
        for bad in ["", "   ", "..", "a/../../b", "a\\b", "a\0b"] {
            assert!(safe_rel_path(root.path(), bad).is_err(), "rel should be rejected: {bad:?}");
        }
        assert!(safe_rel_path(root.path(), "real/ok.txt").is_ok());
        assert!(safe_rel_path(root.path(), "/real/ok.txt").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn safe_rel_path_blocks_symlink_escape() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), b"secret").unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(repo.join("real")).unwrap();
        std::fs::write(repo.join("real/ok.txt"), b"ok").unwrap();
        symlink(outside.path().join("secret.txt"), repo.join("link.txt")).unwrap();
        symlink(outside.path(), repo.join("dirlink")).unwrap();

        assert!(safe_rel_path(&repo, "link.txt").is_err());
        assert!(safe_rel_path(&repo, "dirlink").is_err());
        assert!(safe_rel_path(&repo, "dirlink/secret.txt").is_err());
        assert!(safe_rel_path(&repo, "real/ok.txt").is_ok());
    }

    #[test]
    fn copy_dir_filtered_enforces_budget() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("src");
        std::fs::create_dir_all(src.join("d1/d2/d3")).unwrap();
        std::fs::write(src.join("a.txt"), b"hello").unwrap();
        std::fs::write(src.join("big.bin"), vec![0u8; 64]).unwrap();
        std::fs::write(src.join("d1/d2/d3/x.txt"), b"x").unwrap();

        let dst = root.path().join("dst");
        let mut deep = CopyBudget {
            max_depth: 1,
            ..CopyBudget::default()
        };
        assert!(copy_dir_filtered_with(&src, &dst, &mut deep, 0).is_err());

        let mut few = CopyBudget {
            max_files: 1,
            ..CopyBudget::default()
        };
        assert!(copy_dir_filtered_with(&src, &dst, &mut few, 0).is_err());

        let mut single = CopyBudget {
            max_single_file_bytes: 32,
            ..CopyBudget::default()
        };
        assert!(copy_dir_filtered_with(&src, &dst, &mut single, 0).is_err());

        let mut total = CopyBudget {
            max_total_bytes: 40,
            ..CopyBudget::default()
        };
        assert!(copy_dir_filtered_with(&src, &dst, &mut total, 0).is_err());

        let dst2 = root.path().join("dst2");
        copy_dir_filtered(&src, &dst2).unwrap();
        assert!(dst2.join("a.txt").is_file());
        assert!(dst2.join("d1/d2/d3/x.txt").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn copy_dir_filtered_rejects_symlink() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), b"secret").unwrap();
        let src = root.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        symlink(outside.path().join("secret.txt"), src.join("link.txt")).unwrap();
        let dst = root.path().join("dst");
        assert!(copy_dir_filtered(&src, &dst).is_err());
    }

    async fn spawn_mock_http(response: Vec<u8>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = tokio::time::timeout(Duration::from_secs(2), sock.read(&mut buf)).await;
                let _ = sock.write_all(&response).await;
                let _ = sock.flush().await;
                let _ = sock.shutdown().await;
            }
        });
        format!("http://{addr}/registry.json")
    }

    #[tokio::test]
    async fn read_bounded_http_bytes_rejects_declared_oversize() {
        let mut resp = b"HTTP/1.1 200 OK\r\nContent-Length: 100000\r\n\r\n".to_vec();
        resp.extend_from_slice(b"{\"schema_version\":2}");
        let url = spawn_mock_http(resp).await;
        let http_resp = reqwest::Client::new().get(&url).send().await.unwrap();
        let err = read_bounded_http_bytes(http_resp, 64).await.unwrap_err();
        assert!(err.contains("过大"), "unexpected err: {err}");
    }

    #[tokio::test]
    async fn read_bounded_http_bytes_rejects_chunked_oversize() {
        let body = vec![b'a'; 100];
        let mut resp = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        for _ in 0..2 {
            resp.extend_from_slice(b"64\r\n");
            resp.extend_from_slice(&body);
            resp.extend_from_slice(b"\r\n");
        }
        resp.extend_from_slice(b"0\r\n\r\n");
        let url = spawn_mock_http(resp).await;
        let http_resp = reqwest::Client::new().get(&url).send().await.unwrap();
        let err = read_bounded_http_bytes(http_resp, 64).await.unwrap_err();
        assert!(err.contains("上限"), "unexpected err: {err}");
    }

    #[tokio::test]
    async fn read_bounded_http_bytes_accepts_within_cap() {
        let payload = b"{\"schema_version\":2}";
        let mut resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            payload.len()
        )
        .into_bytes();
        resp.extend_from_slice(payload);
        let url = spawn_mock_http(resp).await;
        let http_resp = reqwest::Client::new().get(&url).send().await.unwrap();
        let bytes = read_bounded_http_bytes(http_resp, 1024).await.unwrap();
        assert_eq!(bytes.as_slice(), payload);
        let reg = parse_registry_bytes(&bytes).unwrap();
        assert_eq!(reg.schema_version, 2);
    }

    #[test]
    fn read_bounded_file_to_string_rejects_oversize_and_symlink() {
        let root = tempfile::tempdir().unwrap();
        let ok = root.path().join("ok.json");
        std::fs::write(&ok, b"{\"schema_version\":2}").unwrap();
        assert_eq!(
            read_bounded_file_to_string(&ok, 1024).unwrap(),
            "{\"schema_version\":2}"
        );
        assert!(read_bounded_file_to_string(&ok, 4).is_err());

        let dir = root.path().join("dir");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(read_bounded_file_to_string(&dir, 1024).is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let link = root.path().join("link.json");
            symlink(&ok, &link).unwrap();
            assert!(read_bounded_file_to_string(&link, 1024).is_err());
        }
    }

    #[test]
    fn replace_dir_atomically_first_install_and_upgrade() {
        let root = tempfile::tempdir().unwrap();
        let dest_parent = root.path().join("plugins");
        let dest = dest_parent.join("demo");

        let stage1 = root.path().join("stage1");
        std::fs::create_dir_all(&stage1).unwrap();
        std::fs::write(stage1.join("a.txt"), b"v1").unwrap();
        let meta1 = MarketInstalledMeta {
            source_id: "s1".to_owned(),
            source_name: "S1".to_owned(),
            version: "1.0.0".to_owned(),
            tree_sha256: None,
            installed_at: "t1".to_owned(),
        };
        replace_dir_atomically(&stage1, &dest, &meta1).unwrap();
        assert_eq!(std::fs::read_to_string(dest.join("a.txt")).unwrap(), "v1");
        assert!(dest.join(".market-meta.json").is_file());

        let stage2 = root.path().join("stage2");
        std::fs::create_dir_all(&stage2).unwrap();
        std::fs::write(stage2.join("a.txt"), b"v2").unwrap();
        std::fs::write(stage2.join("b.txt"), b"new").unwrap();
        let meta2 = MarketInstalledMeta {
            version: "2.0.0".to_owned(),
            installed_at: "t2".to_owned(),
            ..meta1.clone()
        };
        replace_dir_atomically(&stage2, &dest, &meta2).unwrap();
        assert_eq!(std::fs::read_to_string(dest.join("a.txt")).unwrap(), "v2");
        assert!(dest.join("b.txt").is_file());
        let saved: MarketInstalledMeta =
            serde_json::from_str(&std::fs::read_to_string(dest.join(".market-meta.json")).unwrap())
                .unwrap();
        assert_eq!(saved.version, "2.0.0");

        let leftovers: Vec<String> = std::fs::read_dir(&dest_parent)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with(".tmp-") || n.starts_with(".bak-"))
            .collect();
        assert!(leftovers.is_empty(), "leftovers: {leftovers:?}");
    }
}
