use std::{
    collections::{BTreeMap, HashSet},
    io::Write as _,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

use chrono::Utc;
use futures::StreamExt;
use serde::Deserialize;
use tokio::sync::Mutex as TokioMutex;

use crate::{
    capability::{
        blueprint::AgentBlueprint, compute_tree_sha256, static_scan_blueprint_yaml,
        static_scan_pack,
    },
    config::{ConfigStore, UpsertConfigItem},
    domain::{atomic_write_bytes, atomic_write_json, validate_id},
    runtime::Runtime,
};

use super::{
    protocol::{
        infer_plugin_kind, AddMarketSourceRequest, MarketBlueprintEntry, MarketPluginEntry,
        PluginCapability, PluginConfigField, PluginKind, PluginKindInferenceInput,
        PluginMarketResponse, PluginMarketSource, PublishMarketPluginResult,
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
/// Kernel-provided capabilities that must never be managed by the market lifecycle.
const INTERNAL_KERNEL_PLUGIN_IDS: &[&str] = &["session-compact"];

/// A git lock file (or our own sync lock) older than this is treated as abandoned.
const LOCK_STALE_SECS: u64 = 60;
/// How long we wait for another process to release the repository sync lock.
const SYNC_LOCK_WAIT: Duration = Duration::from_secs(10);
/// Max depth when scanning `.git` for abandoned `*.lock` files.
const MAX_GIT_LOCK_SCAN_DEPTH: usize = 4;

/// Machine-readable failure classes surfaced to the UI (never raw git stderr).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarketErrorCode {
    /// Never synced yet — the cache is empty and no failure occurred.
    NotSynced,
    /// Repository is locked by a stale lock file or by a concurrent sync.
    StaleLock,
    /// DNS / TCP / TLS / timeout failure while talking to the remote.
    Network,
    /// Remote rejected our credentials (or requires auth we do not have).
    Auth,
    /// `registry.json` missing, oversized or malformed.
    Parse,
    /// Market source location / branch configuration is invalid.
    Config,
    Unknown,
}

impl MarketErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotSynced => "not_synced",
            Self::StaleLock => "stale_lock",
            Self::Network => "network",
            Self::Auth => "auth",
            Self::Parse => "parse",
            Self::Config => "config",
            Self::Unknown => "unknown",
        }
    }
}

/// A sync failure split into a user-facing message (path-free, Chinese) and a
/// raw detail string that is only ever written to the server log.
#[derive(Clone, Debug)]
pub struct MarketSyncError {
    pub code: MarketErrorCode,
    pub message: String,
    pub detail: String,
}

impl MarketSyncError {
    pub fn new(
        code: MarketErrorCode,
        message: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            detail: detail.into(),
        }
    }

    /// Classifies a failed git invocation from its (raw, possibly localized) stderr.
    pub fn from_git_failure(context: &str, stderr: &str) -> Self {
        let detail = format!("{context}: {}", stderr.trim());
        let code = classify_git_stderr(stderr);
        Self::new(code, user_message_for(code), detail)
    }
}

pub(crate) fn user_message_for(code: MarketErrorCode) -> &'static str {
    match code {
        MarketErrorCode::NotSynced => "远程仓库尚未同步，请点击「同步市场索引」拉取",
        MarketErrorCode::StaleLock => {
            "市场仓库正被占用或存在残留锁文件，已尝试自动清理，请稍后重试"
        }
        MarketErrorCode::Network => "无法连接插件市场仓库，请检查网络后重试",
        MarketErrorCode::Auth => "插件市场仓库需要访问凭证，请检查市场源地址或凭证配置",
        MarketErrorCode::Parse => "市场索引文件格式不正确，请联系市场源维护者",
        MarketErrorCode::Config => "市场源地址或分支配置无效，请检查市场源设置",
        MarketErrorCode::Unknown => "同步插件市场失败，请稍后重试",
    }
}

/// Maps git stderr (English or localized) onto a stable error class.
fn classify_git_stderr(stderr: &str) -> MarketErrorCode {
    let s = stderr.to_lowercase();
    if s.contains(".lock")
        && (s.contains("file exists")
            || s.contains("already exists")
            || s.contains("unable to create")
            || s.contains("another git process")
            || s.contains("文件已存在")
            || s.contains("无法创建")
            || s.contains("另一 git 进程"))
    {
        return MarketErrorCode::StaleLock;
    }
    if s.contains("authentication failed")
        || s.contains("could not read username")
        || s.contains("could not read password")
        || s.contains("terminal prompts disabled")
        || s.contains("permission denied (publickey)")
        || s.contains("invalid username or password")
        || s.contains("repository not found")
        || s.contains("remote repository is not found")
        || s.contains("could not read from remote repository")
        || s.contains("认证失败")
        || s.contains("鉴权失败")
        || s.contains("没有权限")
        || s.contains("找不到仓库")
        || s.contains("仓库不存在")
    {
        return MarketErrorCode::Auth;
    }
    if s.contains("could not resolve host")
        || s.contains("connection refused")
        || s.contains("connection timed out")
        || s.contains("operation timed out")
        || s.contains("timed out")
        || s.contains("network is unreachable")
        || s.contains("failed to connect")
        || s.contains("unable to access")
        || s.contains("empty reply from server")
        || s.contains("无法解析主机")
        || s.contains("连接被拒绝")
        || s.contains("连接超时")
        || s.contains("网络不可达")
        || s.contains("无法访问")
    {
        return MarketErrorCode::Network;
    }
    MarketErrorCode::Unknown
}

/// Process-wide mutex serializing every market git sync (in-process互斥).
fn market_sync_mutex() -> &'static TokioMutex<()> {
    static MUTEX: OnceLock<TokioMutex<()>> = OnceLock::new();
    MUTEX.get_or_init(|| TokioMutex::new(()))
}

fn file_age_secs(path: &Path) -> Option<u64> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    modified.elapsed().ok().map(|d| d.as_secs())
}

fn is_stale_file(path: &Path, threshold_secs: u64) -> bool {
    match file_age_secs(path) {
        Some(age) => age >= threshold_secs,
        // Unreadable timestamps are treated as stale so we never deadlock forever.
        None => true,
    }
}

/// Cross-process repository lock guarding `git fetch`/`clone` on a cache dir.
/// Removed on drop; abandoned locks older than [`LOCK_STALE_SECS`] are taken over.
struct RepoSyncLock {
    path: PathBuf,
}

impl RepoSyncLock {
    async fn acquire(cache_dir: &Path) -> Result<Self, MarketSyncError> {
        Self::acquire_with_wait(cache_dir, SYNC_LOCK_WAIT).await
    }

    async fn acquire_with_wait(cache_dir: &Path, wait: Duration) -> Result<Self, MarketSyncError> {
        let lock_path = match (cache_dir.parent(), cache_dir.file_name()) {
            (Some(parent), Some(name)) => {
                parent.join(format!(".{}.astmora-sync.lock", name.to_string_lossy()))
            }
            _ => cache_dir.join(".astmora-sync.lock"),
        };
        if let Some(parent) = lock_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                MarketSyncError::new(
                    MarketErrorCode::Unknown,
                    user_message_for(MarketErrorCode::Unknown),
                    format!("创建市场缓存目录失败: {e}"),
                )
            })?;
        }
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut file) => {
                    let _ = file.write_all(
                        format!("{}\n{}\n", std::process::id(), Utc::now().to_rfc3339()).as_bytes(),
                    );
                    return Ok(Self { path: lock_path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if is_stale_file(&lock_path, LOCK_STALE_SECS) {
                        tracing::warn!(
                            path = %lock_path.display(),
                            "taking over abandoned plugin market sync lock"
                        );
                        let _ = std::fs::remove_file(&lock_path);
                        continue;
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Err(MarketSyncError::new(
                            MarketErrorCode::StaleLock,
                            "另一个同步任务正在进行，请稍后重试",
                            format!("sync lock busy: {}", lock_path.display()),
                        ));
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                Err(e) => {
                    return Err(MarketSyncError::new(
                        MarketErrorCode::Unknown,
                        user_message_for(MarketErrorCode::Unknown),
                        format!("创建同步锁失败 `{}`: {e}", lock_path.display()),
                    ))
                }
            }
        }
    }
}

impl Drop for RepoSyncLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Linux-only best-effort probe: is any other live `git` process working inside `cache_dir`?
#[cfg(target_os = "linux")]
fn has_active_git_process(cache_dir: &Path) -> bool {
    let needle = cache_dir.to_string_lossy().to_string();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    let my_pid = std::process::id();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid_str) = name.to_str() else {
            continue;
        };
        if !pid_str.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if pid_str.parse::<u32>() == Ok(my_pid) {
            continue;
        }
        let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let cmd = String::from_utf8_lossy(&raw).replace('\0', " ");
        if cmd.contains("git") && cmd.contains(&needle) {
            return true;
        }
    }
    false
}

#[cfg(not(target_os = "linux"))]
fn has_active_git_process(_cache_dir: &Path) -> bool {
    false
}

fn collect_git_lock_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_GIT_LOCK_SCAN_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            collect_git_lock_files(&path, depth + 1, out);
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".lock"))
        {
            out.push(path);
        }
    }
}

/// Removes abandoned `*.lock` files left behind by a crashed `git fetch`.
/// A lock is only removed when no other live git process is using the repository,
/// or when it is older than [`LOCK_STALE_SECS`]. Returns the number of removed files.
fn clear_stale_git_locks(cache_dir: &Path) -> Result<usize, MarketSyncError> {
    let git_dir = cache_dir.join(".git");
    if !git_dir.is_dir() {
        return Ok(0);
    }
    let mut locks = Vec::new();
    collect_git_lock_files(&git_dir, 0, &mut locks);
    if locks.is_empty() {
        return Ok(0);
    }
    let active = has_active_git_process(cache_dir);
    let mut removed = 0usize;
    for lock in locks {
        if active && !is_stale_file(&lock, LOCK_STALE_SECS) {
            tracing::warn!(
                path = %lock.display(),
                "skipping fresh git lock owned by a live git process"
            );
            continue;
        }
        match std::fs::remove_file(&lock) {
            Ok(()) => {
                removed += 1;
                tracing::warn!(path = %lock.display(), "removed abandoned git lock file");
            }
            Err(e) => {
                return Err(MarketSyncError::new(
                    MarketErrorCode::StaleLock,
                    "市场仓库存在残留锁文件且无法自动清理，请稍后重试",
                    format!("清理锁文件失败 `{}`: {e}", lock.display()),
                ))
            }
        }
    }
    Ok(removed)
}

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
    // Disable interactive credential helpers (e.g. Windows Git Credential Manager)
    // so syncing public/missing store URLs never pops up a GitHub login dialog.
    "-c",
    "credential.helper=",
    "-c",
    "core.askPass=",
    // Preserve exact blob bytes (LF) on Windows where Git defaults to core.autocrlf=true;
    // otherwise text files get rewritten to CRLF and fail canonical tree_sha256 verification.
    "-c",
    "core.autocrlf=false",
    "-c",
    "core.eol=lf",
];

#[derive(Clone, Debug, Deserialize)]
struct RegistryFile {
    #[serde(default = "default_schema_v2")]
    schema_version: u32,
    #[serde(default)]
    plugins: BTreeMap<String, RegistryPluginEntry>,
    #[serde(default)]
    blueprints: BTreeMap<String, RegistryBlueprintEntry>,
}

fn default_schema_v2() -> u32 {
    2
}

#[derive(Clone, Debug, Deserialize)]
struct RegistryVersionEntry {
    #[serde(default)]
    git_tag: Option<String>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    tree_sha256: Option<String>,
    #[serde(default)]
    sig_ed25519: Option<String>,
    #[serde(default)]
    min_core_version: Option<String>,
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
    kind: Option<PluginKind>,
    #[serde(default)]
    icon: Option<String>,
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

pub(crate) fn is_writable_local_market_dir(location: &str) -> bool {
    let trimmed = location.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("git@")
    {
        return false;
    }
    Path::new(trimmed).is_dir()
}

pub(crate) fn validate_publish_version(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err("版本号长度必须在 1~64 字符之间".to_owned());
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'_'))
        || !trimmed.as_bytes()[0].is_ascii_alphanumeric()
    {
        return Err(format!(
            "版本号 `{trimmed}` 格式不合法（请使用类似 1.0.0 或 1.2.0-beta.1 的 SemVer）"
        ));
    }
    Ok(trimmed.to_owned())
}

fn should_skip_tree_entry(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".DS_Store"
            | "__pycache__"
            | ".pytest_cache"
            | ".market-meta.json"
            | ".app-store-meta.json"
            | "node_modules"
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

pub(crate) fn copy_dir_filtered(src: &Path, dst: &Path) -> Result<(), String> {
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
    std::fs::create_dir_all(dst)
        .map_err(|e| format!("创建目标目录失败 `{}`: {e}", dst.display()))?;
    for entry in
        std::fs::read_dir(src).map_err(|e| format!("读取目录失败 `{}`: {e}", src.display()))?
    {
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
                return Err(format!(
                    "复制总字节超过上限 {} 字节",
                    budget.max_total_bytes
                ));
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

pub(crate) fn safe_rel_path(root: &Path, rel: &str) -> Result<PathBuf, String> {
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

pub(crate) fn validate_git_branch(raw: &str) -> Result<String, String> {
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

pub(crate) fn validate_market_location(raw: &str) -> Result<String, String> {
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
        return Err(format!(
            "不支持的仓库 schema_version={}",
            reg.schema_version
        ));
    }
    Ok(reg)
}

/// Collects the version keys of a registry entry sorted ascending with a
/// semver-ish comparison (numeric segments first, then pre-release/other).
fn sorted_version_keys(versions: &BTreeMap<String, RegistryVersionEntry>) -> Vec<String> {
    let mut keys: Vec<String> = versions.keys().cloned().collect();
    keys.sort_by(|a, b| compare_version_keys(a, b));
    keys
}

fn version_core_segments(v: &str) -> Vec<u64> {
    v.split('.')
        .map(|seg| {
            seg.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u64>()
                .unwrap_or(0)
        })
        .collect()
}

/// Lenient version comparison: compares numeric dot segments, then falls back
/// to plain string comparison for the tail (covers `1.0.2` vs `1.0.2-beta`).
pub(crate) fn compare_version_keys(a: &str, b: &str) -> std::cmp::Ordering {
    let (sa, sb) = (version_core_segments(a), version_core_segments(b));
    for i in 0..sa.len().max(sb.len()) {
        let na = sa.get(i).copied().unwrap_or(0);
        let nb = sb.get(i).copied().unwrap_or(0);
        if na != nb {
            return na.cmp(&nb);
        }
    }
    a.cmp(b)
}

/// Resolves the concrete `RegistryVersionEntry` for a requested version:
/// `None` (or empty) maps to `entry.latest`, otherwise the key must exist.
fn resolve_version_entry<'a>(
    item_kind: &str,
    item_id: &str,
    latest: &str,
    versions: &'a BTreeMap<String, RegistryVersionEntry>,
    requested: Option<&str>,
) -> Result<(&'a RegistryVersionEntry, String), String> {
    let wanted = requested.map(str::trim).filter(|s| !s.is_empty());
    let version = match wanted {
        Some(v) => v.to_owned(),
        None => latest.to_owned(),
    };
    let ver_entry = versions.get(&version).ok_or_else(|| {
        let known = sorted_version_keys(versions).join(", ");
        format!("{item_kind} `{item_id}` 不存在版本 `{version}`（可用版本: {known}）")
    })?;
    Ok((ver_entry, version))
}

pub(crate) async fn read_bounded_http_bytes(resp: reqwest::Response, cap: usize) -> Result<Vec<u8>, String> {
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

pub(crate) fn read_bounded_file_to_string(path: &Path, cap: usize) -> Result<String, String> {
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
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("读取 `{}` 失败: {e}", path.display()))?;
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
pub(crate) struct ScopedDirGuard {
    pub(crate) path: PathBuf,
    pub(crate) armed: bool,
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

/// Transactional directory removal: move the target aside to a sibling
/// `.rm-<name>-<uid>` directory first, then delete; if anything fails after
/// the move, restore the original directory so the install stays usable.
pub(crate) fn remove_dir_transactionally(dest_dir: &Path) -> Result<(), String> {
    let parent = dest_dir
        .parent()
        .ok_or_else(|| format!("无法解析目录父路径: {}", dest_dir.display()))?;
    let name = dest_dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("非法目录名: {}", dest_dir.display()))?
        .to_owned();
    let uid = uuid::Uuid::new_v4().simple().to_string();
    let aside = parent.join(format!(".rm-{name}-{uid}"));

    std::fs::rename(dest_dir, &aside)
        .map_err(|e| format!("移除插件目录失败 `{}`: {e}", dest_dir.display()))?;
    if let Err(e) = std::fs::remove_dir_all(&aside) {
        // Restore so the previous install remains usable.
        let restored = std::fs::rename(&aside, dest_dir).is_ok();
        if !restored {
            return Err(format!(
                "清理插件目录失败且无法恢复原目录 `{}`: {e}",
                aside.display()
            ));
        }
        return Err(format!("清理插件目录失败 `{}`: {e}", aside.display()));
    }
    Ok(())
}

const DEFAULT_OFFICIAL_PLUGINS_URL: &str = "https://hub.astmora.ai/store/astmora-plugins.git";
const FALLBACK_OFFICIAL_PLUGINS_URL: &str = "https://github.com/astmora/astmora-plugins";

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
    DEFAULT_OFFICIAL_PLUGINS_URL.to_owned()
}

async fn run_git_command(args: &[String]) -> Result<std::process::Output, String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS", "")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(120), cmd.output())
        .await
        .map_err(|_| "git 命令执行超时（120s）".to_owned())?
        .map_err(|e| format!("执行 git 失败: {e}"))
}

fn git_base_args() -> Vec<String> {
    GIT_SAFE_ARGS.iter().map(|s| (*s).to_owned()).collect()
}

async fn git_output_to_result(
    context: &str,
    output: Result<std::process::Output, String>,
) -> Result<std::process::Output, MarketSyncError> {
    let output = output.map_err(|e| {
        // Timeouts / spawn failures are connectivity-class problems for the user.
        let code = if e.contains("超时") || e.contains("timed out") {
            MarketErrorCode::Network
        } else {
            MarketErrorCode::Unknown
        };
        MarketSyncError::new(code, user_message_for(code), format!("{context}: {e}"))
    })?;
    if !output.status.success() {
        return Err(MarketSyncError::from_git_failure(
            context,
            &String::from_utf8_lossy(&output.stderr),
        ));
    }
    Ok(output)
}

async fn cache_needs_lf_normalization(cache_dir: &Path) -> bool {
    let cache_str = cache_dir.to_string_lossy().to_string();
    let args = vec![
        "-C".to_owned(),
        cache_str,
        "config".to_owned(),
        "--local".to_owned(),
        "--get".to_owned(),
        "core.autocrlf".to_owned(),
    ];
    match run_git_command(&args).await {
        Ok(out) if out.status.success() => {
            String::from_utf8_lossy(&out.stdout).trim() != "false"
        }
        _ => true,
    }
}

async fn persist_repo_lf_config(cache_dir: &Path) {
    let cache_str = cache_dir.to_string_lossy().to_string();
    for (key, val) in [("core.autocrlf", "false"), ("core.eol", "lf")] {
        let mut args = git_base_args();
        for s in ["-C", &cache_str, "config", "--local", key, val] {
            args.push(s.to_owned());
        }
        if let Err(e) = run_git_command(&args).await {
            tracing::warn!(key, detail = %e, "failed to persist local git lf config");
        }
    }
}

/// Self-heals an existing remote market cache whose working tree was checked out under
/// Windows `core.autocrlf=true` (CRLF), rewriting tracked files with exact LF blob bytes.
pub(crate) async fn ensure_cached_repo_lf(cache_dir: &Path) {
    if !cache_dir.join(".git").is_dir() || !cache_needs_lf_normalization(cache_dir).await {
        return;
    }
    persist_repo_lf_config(cache_dir).await;
    let cache_str = cache_dir.to_string_lossy().to_string();
    let mut rt_args = git_base_args();
    for s in ["-C", &cache_str, "read-tree", "--empty"] {
        rt_args.push(s.to_owned());
    }
    if run_git_command(&rt_args).await.is_ok() {
        let mut co_args = git_base_args();
        for s in ["-C", &cache_str, "checkout", "-f", "HEAD", "--"] {
            co_args.push(s.to_owned());
        }
        if let Err(e) = run_git_command(&co_args).await {
            tracing::warn!(detail = %e, "failed to rewrite cached market working tree to LF");
        }
    }
}

async fn git_fetch_and_checkout(
    location: &str,
    branch: &str,
    cache_dir: &Path,
) -> Result<(), MarketSyncError> {
    let cache_str = cache_dir.to_string_lossy().to_string();
    let needs_lf_rewrite = cache_needs_lf_normalization(cache_dir).await;
    // Self-heal a stale cached remote (e.g. an old ssh URL after the source moved).
    let mut args = git_base_args();
    for s in ["-C", &cache_str, "remote", "set-url", "origin", location] {
        args.push(s.to_owned());
    }
    if let Err(e) = run_git_command(&args).await {
        tracing::warn!(detail = %e, "failed to align cached market remote url");
    }
    if needs_lf_rewrite {
        persist_repo_lf_config(cache_dir).await;
    }

    let mut args = git_base_args();
    for s in [
        "-C", &cache_str, "fetch", "--depth", "1", "origin", "--", &branch,
    ] {
        args.push(s.to_owned());
    }
    git_output_to_result("git fetch", run_git_command(&args).await).await?;

    if needs_lf_rewrite {
        let mut rt_args = git_base_args();
        for s in ["-C", &cache_str, "read-tree", "--empty"] {
            rt_args.push(s.to_owned());
        }
        let _ = run_git_command(&rt_args).await;
    }

    let mut args = git_base_args();
    for s in [
        "-C",
        &cache_str,
        "checkout",
        "-f",
        "-B",
        &branch,
        "FETCH_HEAD",
        "--",
    ] {
        args.push(s.to_owned());
    }
    git_output_to_result("git checkout", run_git_command(&args).await).await?;
    Ok(())
}

async fn git_clone_fresh(
    location: &str,
    branch: &str,
    cache_dir: &Path,
) -> Result<(), MarketSyncError> {
    if cache_dir.exists() {
        let _ = std::fs::remove_dir_all(cache_dir);
    }
    let cache_str = cache_dir.to_string_lossy().to_string();
    let mut args = git_base_args();
    for s in [
        "clone",
        "--config",
        "core.autocrlf=false",
        "--config",
        "core.eol=lf",
        "--depth",
        "1",
        "--branch",
        &branch,
        "--",
        &location,
        &cache_str,
    ] {
        args.push(s.to_owned());
    }
    git_output_to_result("git clone", run_git_command(&args).await).await?;
    Ok(())
}

/// Syncs the cached market repository, self-healing abandoned git locks:
/// process-wide mutex + cross-process file lock, stale `*.lock` cleanup,
/// one retry, then a disposable-cache fresh clone as last resort.
pub(crate) async fn run_git_sync(
    location: &str,
    branch: &str,
    cache_dir: &Path,
) -> Result<(), MarketSyncError> {
    let location = validate_http_market_url(location).map_err(|e| {
        MarketSyncError::new(
            MarketErrorCode::Config,
            user_message_for(MarketErrorCode::Config),
            e,
        )
    })?;
    let branch = validate_git_branch(branch).map_err(|e| {
        MarketSyncError::new(
            MarketErrorCode::Config,
            user_message_for(MarketErrorCode::Config),
            e,
        )
    })?;
    if let Some(parent) = cache_dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            MarketSyncError::new(
                MarketErrorCode::Unknown,
                user_message_for(MarketErrorCode::Unknown),
                format!("创建市场缓存目录失败: {e}"),
            )
        })?;
    }

    let _process_guard = market_sync_mutex().lock().await;
    let _file_guard = RepoSyncLock::acquire(cache_dir).await?;

    if !cache_dir.join(".git").is_dir() {
        return git_clone_fresh(&location, &branch, cache_dir).await;
    }

    // Proactively drop locks abandoned by a crashed git process.
    if let Err(err) = clear_stale_git_locks(cache_dir) {
        tracing::warn!(detail = %err.detail, "pre-flight stale git lock cleanup failed");
    }

    match git_fetch_and_checkout(&location, &branch, cache_dir).await {
        Ok(()) => Ok(()),
        Err(err) if err.code == MarketErrorCode::StaleLock => {
            tracing::warn!(detail = %err.detail, "git sync hit a lock; cleaning and retrying once");
            clear_stale_git_locks(cache_dir)?;
            match git_fetch_and_checkout(&location, &branch, cache_dir).await {
                Ok(()) => Ok(()),
                Err(retry_err) if retry_err.code == MarketErrorCode::StaleLock => {
                    // The cache is disposable: rebuild it from scratch instead of
                    // leaving the market permanently broken.
                    tracing::warn!(
                        detail = %retry_err.detail,
                        "git sync still locked after cleanup; re-cloning market cache"
                    );
                    git_clone_fresh(&location, &branch, cache_dir).await
                }
                Err(retry_err) => Err(retry_err),
            }
        }
        Err(err) => Err(err),
    }
}

/// Applies a failure to a source: only the curated Chinese message reaches the
/// API payload, while the raw detail (paths, git stderr) stays in the server log.
pub(crate) fn apply_source_error(src: &mut PluginMarketSource, err: MarketSyncError) {
    tracing::warn!(
        source = %src.id,
        code = err.code.as_str(),
        detail = %err.detail,
        "plugin market source unavailable"
    );
    src.last_error = Some(err.message);
    src.last_error_code = Some(err.code.as_str().to_owned());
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
        self.runtime
            .capabilities()
            .root()
            .join(".plugin-market-cache")
    }

    fn official_source(&self) -> PluginMarketSource {
        let location = detect_default_official_location(self.runtime.capabilities().root());
        let writable = is_writable_local_market_dir(&location);
        PluginMarketSource {
            id: "official".to_owned(),
            name: "Astmora 官方插件市场".to_owned(),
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
            .find(|v| v.key == CONFIG_KEY_PLUGIN_MARKET_SOURCES_JSON)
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
            serde_json::to_string(sources).map_err(|e| format!("序列化插件市场源失败: {e}"))?;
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

    pub fn add_source(
        &self,
        req: AddMarketSourceRequest,
    ) -> Result<Vec<PluginMarketSource>, String> {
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

    async fn read_source_registry(
        &self,
        mut src: PluginMarketSource,
        force_sync: bool,
    ) -> LoadedMarketSource {
        let local_path = PathBuf::from(&src.location);
        if local_path.is_dir() {
            let reg_path = local_path.join("registry.json");
            match read_bounded_file_to_string(&reg_path, MAX_REGISTRY_BYTES)
                .and_then(|raw| parse_registry_bytes(raw.as_bytes()))
            {
                Ok(reg) => {
                    src.last_error = None;
                    src.last_error_code = None;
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
                    apply_source_error(
                        &mut src,
                        MarketSyncError::new(
                            MarketErrorCode::Parse,
                            user_message_for(MarketErrorCode::Parse),
                            e,
                        ),
                    );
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
                            src.last_error_code = None;
                            src.last_synced_at = Some(Utc::now().to_rfc3339());
                            return LoadedMarketSource {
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
                                    user_message_for(MarketErrorCode::Parse),
                                    e,
                                ),
                            );
                        }
                    }
                }
            }
        }

        // Remote git repository cached locally
        let cache_dir = self.cache_root().join(&src.id);
        if force_sync {
            let sync_res = match run_git_sync(&src.location, &src.branch, &cache_dir).await {
                Ok(()) => Ok(()),
                Err(primary_err) if src.id == "official" => {
                    let alt_url = if src.location.contains("hub.astmora.ai") {
                        Some(FALLBACK_OFFICIAL_PLUGINS_URL)
                    } else if src.location.contains("github.com/astmora/astmora-plugins") {
                        Some(DEFAULT_OFFICIAL_PLUGINS_URL)
                    } else {
                        None
                    };
                    if let Some(alt) = alt_url {
                        tracing::warn!(
                            primary = %src.location,
                            fallback = %alt,
                            detail = %primary_err.detail,
                            "primary official plugin market sync failed; retrying mirror"
                        );
                        run_git_sync(alt, &src.branch, &cache_dir).await
                    } else {
                        Err(primary_err)
                    }
                }
                Err(err) => Err(err),
            };
            if let Err(err) = sync_res {
                apply_source_error(&mut src, err);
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
                    src.last_error_code = None;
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
                    apply_source_error(
                        &mut src,
                        MarketSyncError::new(
                            MarketErrorCode::Parse,
                            user_message_for(MarketErrorCode::Parse),
                            format!("解析缓存索引失败: {e}"),
                        ),
                    );
                }
            }
        } else if src.last_error.is_none() {
            src.last_error = Some(user_message_for(MarketErrorCode::NotSynced).to_owned());
            src.last_error_code = Some(MarketErrorCode::NotSynced.as_str().to_owned());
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
        let installed_blueprints: HashSet<String> = caps
            .list_blueprints()
            .unwrap_or_default()
            .into_iter()
            .map(|b| b.id)
            .collect();

        let mut sources = Vec::with_capacity(loaded.len());
        let mut plugins = Vec::new();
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
                let available_versions = sorted_version_keys(&entry.versions);
                let kind = infer_plugin_kind(PluginKindInferenceInput {
                    explicit: entry.kind,
                    has_ui_capability: entry.capabilities.contains(&PluginCapability::Ui),
                    has_nav_entry: false,
                    has_native_ui: false,
                    has_bundled_ui: false,
                    has_runtime_ui_path: false,
                    has_guard_capability: entry.capabilities.contains(&PluginCapability::Guard),
                    has_channel_capability: entry.capabilities.contains(&PluginCapability::Channel),
                    has_remote_service: false,
                    has_skill_doc: entry.capabilities.contains(&PluginCapability::Prompt)
                        || entry.capabilities.is_empty(),
                    has_adapter: entry.has_adapter,
                    declared_mcp_count: 0,
                });
                plugins.push(MarketPluginEntry {
                    id: id.clone(),
                    source_id: source_id.clone(),
                    source_name: source_name.clone(),
                    name: if entry.name.trim().is_empty() {
                        id
                    } else {
                        entry.name
                    },
                    version: entry.latest,
                    kind,
                    icon: entry.icon.filter(|s| !s.trim().is_empty()),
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
                    available_versions,
                });
            }

            for (id, entry) in reg.blueprints {
                blueprints.push(MarketBlueprintEntry {
                    id: id.clone(),
                    source_id: source_id.clone(),
                    source_name: source_name.clone(),
                    name: if entry.name.trim().is_empty() {
                        id.clone()
                    } else {
                        entry.name
                    },
                    version: entry.version,
                    category: entry.category,
                    description: entry.description,
                    requires_plugins: entry.requires_plugins,
                    permission_mode: entry.permission_mode,
                    installed: installed_blueprints.contains(&id),
                });
            }
        }

        plugins.sort_by(|a, b| a.id.cmp(&b.id));
        blueprints.sort_by(|a, b| a.id.cmp(&b.id));

        PluginMarketResponse {
            sources,
            plugins,
            blueprints,
        }
    }

    async fn resolve_local_source_for_install(
        &self,
        source_id: Option<&str>,
    ) -> Result<(PluginMarketSource, PathBuf, RegistryFile), String> {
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
        let local_root = loaded.local_root.ok_or_else(|| {
            loaded
                .meta
                .last_error
                .clone()
                .unwrap_or_else(|| "市场源本地文件未就绪".to_owned())
        })?;
        let registry = loaded.registry.ok_or_else(|| {
            loaded
                .meta
                .last_error
                .clone()
                .unwrap_or_else(|| "无法读取 registry.json".to_owned())
        })?;
        Ok((loaded.meta, local_root, registry))
    }

    pub async fn install_plugin(
        &self,
        source_id: Option<&str>,
        plugin_id: &str,
        version: Option<&str>,
    ) -> Result<String, String> {
        validate_id(plugin_id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let (source_meta, repo_root, registry) =
            self.resolve_local_source_for_install(source_id).await?;
        let entry = registry
            .plugins
            .get(plugin_id)
            .ok_or_else(|| format!("市场源 `{}` 中未找到插件 `{plugin_id}`", source_meta.id))?;
        let (ver_entry, version) =
            resolve_version_entry("插件", plugin_id, &entry.latest, &entry.versions, version)?;

        if let Some(min_core) = ver_entry
            .min_core_version
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let current_core = env!("CARGO_PKG_VERSION");
            if !crate::apps::store_market::semver_satisfies_min(current_core, min_core) {
                return Err(format!(
                    "插件 `{plugin_id}@{version}` 需要核心版本 >= {min_core}，当前版本为 {current_core}"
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
                && crate::apps::store_market::try_stage_from_git_tag(
                    &repo_root,
                    tag,
                    &ver_entry.path,
                    stage.path(),
                )?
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
            .map_err(|e| format!("计算插件 SHA-256 失败: {e}"))?;
        if let Some(expected_sha) = ver_entry.tree_sha256.as_deref() {
            if actual_sha != expected_sha {
                return Err(format!(
                    "插件 `{plugin_id}` SHA-256 校验失败: 期望 {expected_sha}, 实际 {actual_sha}"
                ));
            }
        }
        crate::apps::store_market::verify_store_package_signature_if_configured(
            "astmora-plugin-market",
            plugin_id,
            &version,
            &actual_sha,
            ver_entry.sig_ed25519.as_deref(),
        )?;

        let scan =
            static_scan_pack(stage.path()).map_err(|e| format!("执行插件安全扫描失败: {e}"))?;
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
            version: version.clone(),
            tree_sha256: ver_entry.tree_sha256.clone(),
            installed_at: Utc::now().to_rfc3339(),
        };
        replace_dir_atomically(stage.path(), &dest_dir, &meta)?;

        Ok(version)
    }

    pub async fn install_blueprint(
        &self,
        source_id: Option<&str>,
        blueprint_id: &str,
    ) -> Result<(AgentBlueprint, Vec<String>), String> {
        validate_id(blueprint_id).map_err(|e| format!("无效角色模板 ID: {e}"))?;
        let (source_meta, repo_root, registry) =
            self.resolve_local_source_for_install(source_id).await?;
        let entry = registry.blueprints.get(blueprint_id).ok_or_else(|| {
            format!(
                "市场源 `{}` 中未找到角色模板 `{blueprint_id}`",
                source_meta.id
            )
        })?;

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
        let mut installed_plugins = Vec::new();

        for pid in &entry.requires_plugins {
            if caps.find_skill_anywhere(pid).ok().flatten().is_none() {
                Box::pin(self.install_plugin(Some(&source_meta.id), pid, None)).await?;
                if !installed_plugins.contains(pid) {
                    installed_plugins.push(pid.clone());
                }
            }
        }

        let dest_dir = caps.blueprints_dir();
        std::fs::create_dir_all(&dest_dir).map_err(|e| format!("创建 blueprints 目录失败: {e}"))?;
        atomic_write_bytes(
            &dest_dir.join(format!("{blueprint_id}.yaml")),
            raw_yaml.as_bytes(),
        )
        .map_err(|e| format!("写入角色模板文件失败: {e}"))?;

        let bp = caps
            .load_blueprint(blueprint_id)
            .map_err(|e| format!("重载角色模板失败: {e}"))?
            .ok_or_else(|| format!("角色模板 `{blueprint_id}` 已写入但未能加载"))?;

        Ok((bp, installed_plugins))
    }

    /// Uninstalls a market-installed plugin through the same transactional pattern used by installs.
    pub async fn uninstall_plugin(&self, plugin_id: &str) -> Result<(), String> {
        validate_id(plugin_id).map_err(|e| format!("无效插件 ID: {e}"))?;
        if INTERNAL_KERNEL_PLUGIN_IDS.contains(&plugin_id) {
            return Err(format!("插件 `{plugin_id}` 为内核能力，不能通过市场卸载"));
        }

        let caps = self.runtime.capabilities();
        let dest_dir = caps.plugins_dir().join(plugin_id);
        if !dest_dir.is_dir() {
            return Err(format!("未找到市场安装的插件 `{plugin_id}`"));
        }
        let meta_path = dest_dir.join(".market-meta.json");
        let market_installed = meta_path.is_file();
        if !market_installed {
            return Err(format!(
                "插件 `{plugin_id}` 不是从市场安装的，请使用删除自定义插件能力"
            ));
        }

        remove_dir_transactionally(&dest_dir)?;
        Ok(())
    }

    /// Publishes an installed local app/skill/extension directory into a writable local
    /// market source: stages safely, runs Zero-Trust `static_scan_pack`, computes canonical
    /// `tree_sha256`, atomically swaps `<market>/plugins/<id>/`, and updates `registry.json`
    /// while preserving existing version history.
    pub async fn publish_plugin(
        &self,
        src_dir: &Path,
        plugin_id: &str,
        source_id: Option<&str>,
        version_override: Option<&str>,
    ) -> Result<PublishMarketPluginResult, String> {
        validate_id(plugin_id).map_err(|e| format!("无效包 ID: {e}"))?;
        if INTERNAL_KERNEL_PLUGIN_IDS.contains(&plugin_id) {
            return Err(format!("`{plugin_id}` 为内核内置能力，不可发布到外部商店"));
        }
        if !src_dir.is_dir() {
            return Err(format!("源目录不存在: {}", src_dir.display()));
        }

        let sources = self.load_sources();
        let target_source = if let Some(wanted) = source_id.map(str::trim).filter(|s| !s.is_empty())
        {
            let found = sources
                .iter()
                .find(|s| s.id == wanted)
                .ok_or_else(|| format!("未找到市场源 `{wanted}`"))?;
            if !is_writable_local_market_dir(&found.location) {
                return Err(format!(
                    "市场源 `{}` 是远程只读源，仅支持发布到本机目录市场源；可先通过「添加源」绑定一个本机目录",
                    found.name
                ));
            }
            found.clone()
        } else {
            sources
                .iter()
                .find(|s| s.id != "examples" && is_writable_local_market_dir(&s.location))
                .or_else(|| sources.iter().find(|s| is_writable_local_market_dir(&s.location)))
                .cloned()
                .ok_or_else(|| {
                    "当前没有可写入的本机市场源，请先在商店点击「添加源」添加一个本机目录后再发布"
                        .to_owned()
                })?
        };

        let market_root = PathBuf::from(&target_source.location);
        let plugins_root = market_root.join("plugins");
        std::fs::create_dir_all(&plugins_root)
            .map_err(|e| format!("创建市场 plugins 目录失败: {e}"))?;

        let uid = uuid::Uuid::new_v4().simple().to_string();
        let stage_dir = plugins_root.join(format!(".tmp-pub-{plugin_id}-{uid}"));
        let mut stage_guard = ScopedDirGuard {
            path: stage_dir.clone(),
            armed: true,
        };
        copy_dir_filtered(src_dir, &stage_dir)?;

        let yaml_path = stage_dir.join("PLUGIN.yaml");
        if !yaml_path.is_file() {
            return Err(format!("`{plugin_id}` 缺少必需的 PLUGIN.yaml 清单，无法发布"));
        }
        let raw_yaml = read_bounded_file_to_string(&yaml_path, 512 * 1024)?;
        let mut yaml_val: serde_json::Value = serde_yaml_ng::from_str(&raw_yaml)
            .map_err(|e| format!("解析 PLUGIN.yaml 失败: {e}"))?;
        let Some(yaml_obj) = yaml_val.as_object_mut() else {
            return Err("PLUGIN.yaml 顶层必须是 YAML 映射对象".to_owned());
        };

        let manifest_version = if let Some(ov) =
            version_override.map(str::trim).filter(|s| !s.is_empty())
        {
            let clean = validate_publish_version(ov)?;
            yaml_obj.insert("version".to_owned(), serde_json::json!(clean.clone()));
            let updated_yaml = serde_yaml_ng::to_string(&yaml_obj)
                .map_err(|e| format!("序列化更新后的 PLUGIN.yaml 失败: {e}"))?;
            atomic_write_bytes(&yaml_path, updated_yaml.as_bytes())
                .map_err(|e| format!("写入暂存 PLUGIN.yaml 失败: {e}"))?;
            clean
        } else {
            let cur = yaml_obj
                .get("version")
                .and_then(|v| v.as_str())
                .unwrap_or("1.0.0");
            validate_publish_version(cur)?
        };

        // Zero-Trust static security scan before publishing into market tree.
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
            .unwrap_or(plugin_id)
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
        let required_tools: Vec<String> = yaml_obj
            .get("required_tools")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(str::trim))
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let mut capabilities: Vec<String> = yaml_obj
            .get("capabilities")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(str::trim))
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_ascii_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let has_skill_md = stage_dir.join("SKILL.md").is_file();
        if capabilities.is_empty() && has_skill_md {
            capabilities.push("prompt".to_owned());
        }
        let explicit_kind = yaml_obj
            .get("kind")
            .and_then(|v| v.as_str())
            .and_then(PluginKind::parse);
        let has_nav_entry = yaml_obj.get("nav_entry").is_some_and(|v| !v.is_null());
        let has_runtime_ui_path = yaml_obj
            .get("runtime")
            .and_then(|v| v.get("ui_path"))
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty());
        let has_adapter = yaml_obj.get("adapter").is_some_and(|v| !v.is_null())
            || yaml_obj.get("runtime").is_some_and(|v| !v.is_null());
        let kind = infer_plugin_kind(PluginKindInferenceInput {
            explicit: explicit_kind,
            has_ui_capability: capabilities.iter().any(|c| c == "ui"),
            has_nav_entry,
            has_native_ui: stage_dir.join("ui/entry.mjs").is_file(),
            has_bundled_ui: stage_dir.join("ui/index.html").is_file(),
            has_runtime_ui_path,
            has_guard_capability: capabilities.iter().any(|c| c == "guard"),
            has_channel_capability: capabilities.iter().any(|c| c == "channel"),
            has_remote_service: false,
            has_skill_doc: has_skill_md,
            has_adapter,
            declared_mcp_count: yaml_obj
                .get("mcp_servers")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0),
        });
        let config_schema = yaml_obj
            .get("config_schema")
            .cloned()
            .filter(|v| v.is_array())
            .unwrap_or_else(|| serde_json::json!([]));
        let min_core_version = yaml_obj
            .get("compatibility")
            .and_then(|v| v.get("min_core_version"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("0.1.0")
            .to_owned();

        // Atomically swap staged directory into `<market_root>/plugins/<plugin_id>`.
        let dest_dir = plugins_root.join(plugin_id);
        let bak_dir = plugins_root.join(format!(".bak-pub-{plugin_id}-{uid}"));
        let had_dest = dest_dir.exists();
        if had_dest {
            std::fs::rename(&dest_dir, &bak_dir)
                .map_err(|e| format!("备份市场旧版本目录失败: {e}"))?;
        }
        if let Err(e) = std::fs::rename(&stage_dir, &dest_dir) {
            if had_dest {
                let _ = std::fs::rename(&bak_dir, &dest_dir);
            }
            return Err(format!("写入市场目标目录失败: {e}"));
        }
        stage_guard.armed = false;
        if had_dest {
            let _ = std::fs::remove_dir_all(&bak_dir);
        }

        // Update or initialize `<market_root>/registry.json` preserving existing history.
        let reg_path = market_root.join("registry.json");
        let mut reg_json: serde_json::Value = if reg_path.is_file() {
            let raw = read_bounded_file_to_string(&reg_path, MAX_REGISTRY_BYTES)?;
            serde_json::from_str(&raw).map_err(|e| format!("解析现有 registry.json 失败: {e}"))?
        } else {
            serde_json::json!({
                "schema_version": 2,
                "repo_name": target_source.id,
                "tap_name": target_source.id,
                "generated_at": Utc::now().to_rfc3339(),
                "plugins": {},
                "sops": {},
                "blueprints": {}
            })
        };

        let Some(reg_obj) = reg_json.as_object_mut() else {
            return Err("registry.json 顶层必须是 JSON 对象".to_owned());
        };
        reg_obj.insert(
            "generated_at".to_owned(),
            serde_json::json!(Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()),
        );
        if !reg_obj.get("plugins").is_some_and(|v| v.is_object()) {
            reg_obj.insert("plugins".to_owned(), serde_json::json!({}));
        }
        let plugins_map = reg_obj
            .get_mut("plugins")
            .and_then(|v| v.as_object_mut())
            .ok_or_else(|| "registry.json 缺少 plugins 对象".to_owned())?;

        let mut versions_obj = plugins_map
            .get(plugin_id)
            .and_then(|e| e.get("versions"))
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        versions_obj.insert(
            manifest_version.clone(),
            serde_json::json!({
                "git_tag": format!("plugins/{plugin_id}/v{manifest_version}"),
                "path": format!("plugins/{plugin_id}"),
                "tree_sha256": tree_sha256,
                "min_core_version": min_core_version,
                "trained_targets": []
            }),
        );

        let mut entry_obj = serde_json::Map::new();
        entry_obj.insert("name".to_owned(), serde_json::json!(name));
        entry_obj.insert("latest".to_owned(), serde_json::json!(manifest_version));
        entry_obj.insert("kind".to_owned(), serde_json::json!(kind));
        if let Some(ref ic) = icon {
            entry_obj.insert("icon".to_owned(), serde_json::json!(ic));
        }
        entry_obj.insert("category".to_owned(), serde_json::json!(category));
        entry_obj.insert("tags".to_owned(), serde_json::json!(tags));
        entry_obj.insert("description".to_owned(), serde_json::json!(description));
        entry_obj.insert("license".to_owned(), serde_json::json!(license));
        entry_obj.insert("capabilities".to_owned(), serde_json::json!(capabilities));
        entry_obj.insert("required_tools".to_owned(), serde_json::json!(required_tools));
        entry_obj.insert("config_schema".to_owned(), config_schema);
        entry_obj.insert("has_adapter".to_owned(), serde_json::json!(has_adapter));
        entry_obj.insert("versions".to_owned(), serde_json::Value::Object(versions_obj));

        plugins_map.insert(plugin_id.to_owned(), serde_json::Value::Object(entry_obj));
        atomic_write_json(&reg_path, &reg_json)
            .map_err(|e| format!("写入 registry.json 失败: {e}"))?;

        Ok(PublishMarketPluginResult {
            id: plugin_id.to_owned(),
            name,
            version: manifest_version,
            kind,
            source_id: target_source.id,
            source_name: target_source.name,
            tree_sha256,
            market_path: dest_dir.to_string_lossy().to_string(),
        })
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
        assert_eq!(
            validate_git_branch("  release/v1.2  ").unwrap(),
            "release/v1.2"
        );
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
            assert!(
                safe_rel_path(root.path(), bad).is_err(),
                "rel should be rejected: {bad:?}"
            );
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

    #[test]
    fn classify_git_stderr_detects_stale_lock_in_english_and_chinese() {
        let en = "fatal: Unable to create '/tmp/repo/.git/shallow.lock': File exists.\n\
                  Another git process seems to be running in this repository";
        let zh = "致命错误：无法创建 '/home/maxen/ai-workbench/workspace/_ai/.plugin-market-cache/official/.git/shallow.lock'：文件已存在。 另一 git 进程似乎正在此仓库中运行";
        assert_eq!(classify_git_stderr(en), MarketErrorCode::StaleLock);
        assert_eq!(classify_git_stderr(zh), MarketErrorCode::StaleLock);
    }

    #[test]
    fn classify_git_stderr_detects_network_auth_and_unknown() {
        assert_eq!(
            classify_git_stderr(
                "fatal: unable to access 'https://x/': Could not resolve host: github.com"
            ),
            MarketErrorCode::Network
        );
        assert_eq!(
            classify_git_stderr("fatal: Authentication failed for 'https://github.com/x'"),
            MarketErrorCode::Auth
        );
        assert_eq!(
            classify_git_stderr("fatal: could not read Username for 'https://github.com'"),
            MarketErrorCode::Auth
        );
        assert_eq!(
            classify_git_stderr("remote: Repository not found.\nfatal: repository 'https://github.com/astmora/astmora-apps/' not found"),
            MarketErrorCode::Auth
        );
        assert!(GIT_SAFE_ARGS.contains(&"credential.helper="));
        assert!(GIT_SAFE_ARGS.contains(&"core.askPass="));
        assert_eq!(
            classify_git_stderr("致命错误：无法解析主机 github.com"),
            MarketErrorCode::Network
        );
        assert_eq!(
            classify_git_stderr("something totally unexpected happened"),
            MarketErrorCode::Unknown
        );
    }

    #[test]
    fn user_facing_messages_never_leak_paths_or_raw_git_output() {
        for code in [
            MarketErrorCode::NotSynced,
            MarketErrorCode::StaleLock,
            MarketErrorCode::Network,
            MarketErrorCode::Auth,
            MarketErrorCode::Parse,
            MarketErrorCode::Config,
            MarketErrorCode::Unknown,
        ] {
            let msg = user_message_for(code);
            assert!(!msg.is_empty());
            assert!(!msg.contains('/'), "message must not leak a path: {msg}");
            assert!(
                !msg.contains("git "),
                "message must not leak raw git output: {msg}"
            );
            assert!(
                !msg.contains(".lock"),
                "message must not leak lock file names: {msg}"
            );
        }
        let err = MarketSyncError::from_git_failure(
            "git fetch",
            "致命错误：无法创建 '/home/maxen/ai-workbench/workspace/_ai/.plugin-market-cache/official/.git/shallow.lock'：文件已存在。",
        );
        assert_eq!(err.code, MarketErrorCode::StaleLock);
        assert!(!err.message.contains("/home/maxen"));
        assert!(
            err.detail.contains("shallow.lock"),
            "raw detail kept for server logs"
        );
    }

    #[test]
    fn clear_stale_git_locks_removes_abandoned_locks_recursively() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("official");
        std::fs::create_dir_all(cache.join(".git/refs/heads")).unwrap();
        std::fs::write(cache.join(".git/shallow.lock"), b"lock").unwrap();
        std::fs::write(cache.join(".git/index.lock"), b"lock").unwrap();
        std::fs::write(cache.join(".git/refs/heads/main.lock"), b"lock").unwrap();
        std::fs::write(cache.join(".git/config"), b"[core]").unwrap();

        // No live git process is bound to this temp cache dir, so all locks are removable.
        let removed = clear_stale_git_locks(&cache).unwrap();
        assert_eq!(removed, 3);
        assert!(!cache.join(".git/shallow.lock").exists());
        assert!(!cache.join(".git/index.lock").exists());
        assert!(!cache.join(".git/refs/heads/main.lock").exists());
        assert!(
            cache.join(".git/config").is_file(),
            "non-lock files untouched"
        );
    }

    #[test]
    fn clear_stale_git_locks_is_noop_without_git_dir() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(clear_stale_git_locks(root.path()).unwrap(), 0);
    }

    #[test]
    fn is_stale_file_honors_threshold() {
        let root = tempfile::tempdir().unwrap();
        let lock = root.path().join("a.lock");
        std::fs::write(&lock, b"x").unwrap();
        assert!(!is_stale_file(&lock, LOCK_STALE_SECS));
        let old = std::fs::OpenOptions::new().write(true).open(&lock).unwrap();
        let past = std::time::SystemTime::now() - Duration::from_secs(LOCK_STALE_SECS + 5);
        old.set_modified(past).unwrap();
        drop(old);
        assert!(is_stale_file(&lock, LOCK_STALE_SECS));
        assert!(is_stale_file(
            &root.path().join("missing.lock"),
            LOCK_STALE_SECS
        ));
    }

    #[tokio::test]
    async fn repo_sync_lock_takes_over_abandoned_lock_and_releases_on_drop() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("official");
        let lock_path = root.path().join(".official.astmora-sync.lock");
        std::fs::write(&lock_path, b"999999\n").unwrap();
        let old = std::fs::OpenOptions::new()
            .write(true)
            .open(&lock_path)
            .unwrap();
        old.set_modified(std::time::SystemTime::now() - Duration::from_secs(LOCK_STALE_SECS + 5))
            .unwrap();
        drop(old);

        let guard = RepoSyncLock::acquire(&cache).await.unwrap();
        assert!(lock_path.is_file(), "lock file recreated after takeover");
        drop(guard);
        assert!(!lock_path.exists(), "lock released on drop");
    }

    #[tokio::test]
    async fn repo_sync_lock_reports_stale_lock_when_busy() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("official");
        let lock_path = root.path().join(".official.astmora-sync.lock");
        let guard = RepoSyncLock::acquire(&cache).await.unwrap();
        // Second acquisition of the same fresh lock must fail fast with a lock-class error.
        let busy = RepoSyncLock::acquire_with_wait(&cache, Duration::from_millis(300))
            .await
            .err()
            .expect("second acquire must fail while lock is held");
        assert_eq!(busy.code, MarketErrorCode::StaleLock);
        assert!(!busy.message.contains('/'));
        drop(guard);
        assert!(!lock_path.exists());
    }

    fn test_registry_entry(
        versions: &[(&str, &str)],
        latest: &str,
    ) -> (RegistryPluginEntry, BTreeMap<String, RegistryVersionEntry>) {
        let mut map = BTreeMap::new();
        for (v, path) in versions {
            map.insert(
                v.to_string(),
                RegistryVersionEntry {
                    git_tag: None,
                    path: path.to_string(),
                    tree_sha256: None,
                    min_core_version: None,
                    sig_ed25519: None,
                    trained_targets: Vec::new(),
                },
            );
        }
        (
            RegistryPluginEntry {
                name: "测试插件".to_owned(),
                latest: latest.to_owned(),
                kind: None,
                icon: None,
                category: "engineering".to_owned(),
                tags: Vec::new(),
                description: String::new(),
                capabilities: Vec::new(),
                required_tools: Vec::new(),
                config_schema: Vec::new(),
                has_adapter: false,
                versions: map.clone(),
            },
            map,
        )
    }

    #[test]
    fn sorted_version_keys_orders_semver_ascending() {
        let (_, map) = test_registry_entry(
            &[
                ("1.10.0", "p"),
                ("1.2.0", "p"),
                ("1.9.0", "p"),
                ("0.9.0", "p"),
                ("2.0.0-beta", "p"),
                ("2.0.0", "p"),
            ],
            "2.0.0",
        );
        let keys = sorted_version_keys(&map);
        assert_eq!(
            keys,
            // Pre-release suffix is larger than the bare core in this lenient
            // comparison, which is sufficient for "newer/older" UI decisions.
            vec!["0.9.0", "1.2.0", "1.9.0", "1.10.0", "2.0.0", "2.0.0-beta"]
        );
    }

    #[test]
    fn resolve_version_entry_defaults_to_latest_and_rejects_unknown() {
        let (entry, map) = test_registry_entry(&[("1.0.0", "a"), ("1.1.0", "b")], "1.1.0");
        // Defaults to latest.
        let (ver, version) =
            resolve_version_entry("插件", "demo", &entry.latest, &map, None).unwrap();
        assert_eq!(version, "1.1.0");
        assert_eq!(ver.path, "b");
        // Explicit older version.
        let (_, version) =
            resolve_version_entry("插件", "demo", &entry.latest, &map, Some("1.0.0")).unwrap();
        assert_eq!(version, "1.0.0");
        // Unknown version must be rejected with Chinese message listing known versions.
        let err =
            resolve_version_entry("插件", "demo", &entry.latest, &map, Some("9.9.9")).unwrap_err();
        assert!(err.contains("不存在版本 `9.9.9`"));
        assert!(err.contains("1.0.0"));
        // Blank version string falls back to latest.
        let (_, version) =
            resolve_version_entry("插件", "demo", &entry.latest, &map, Some("  ")).unwrap();
        assert_eq!(version, "1.1.0");
    }

    #[test]
    fn remove_dir_transactionally_removes_and_restores_on_failure() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("plugins");
        let dest = parent.join("demo");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("SKILL.md"), b"keep").unwrap();

        remove_dir_transactionally(&dest).unwrap();
        assert!(!dest.exists());
        let leftovers: Vec<String> = std::fs::read_dir(&parent)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with(".rm-"))
            .collect();
        assert!(leftovers.is_empty(), "no .rm- residue: {leftovers:?}");

        // Failure path with a plain file: rename succeeds but cleanup fails,
        // and the original must be restored (file is back in place).
        let file_path = parent.join("plain.txt");
        std::fs::write(&file_path, b"x").unwrap();
        let err = remove_dir_transactionally(&file_path).unwrap_err();
        assert!(err.contains("清理插件目录失败"), "unexpected: {err}");
        assert!(file_path.is_file(), "original file must be restored");
        assert_eq!(std::fs::read_to_string(&file_path).unwrap(), "x");
    }

    #[tokio::test]
    async fn publish_plugin_to_local_market_stages_scans_updates_registry_and_preserves_versions() {
        let root = tempfile::tempdir().unwrap();
        let data_dir = root.path().join("data");
        let cap_root = root.path().join("caps");
        let ws_root = root.path().join("ws");
        let market_dir = root.path().join("my-store");
        let src_app = root.path().join("src-app");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&cap_root).unwrap();
        std::fs::create_dir_all(&ws_root).unwrap();
        std::fs::create_dir_all(&market_dir).unwrap();
        std::fs::create_dir_all(src_app.join("ui")).unwrap();

        std::fs::write(
            src_app.join("PLUGIN.yaml"),
            r#"schema_version: 2
id: team-notes
name: 团队便签
version: 1.0.0
kind: app
category: product
icon: file-text
description: 团队轻量协作便签应用
capabilities:
  - ui
nav_entry:
  url: ""
  ui_module: ui/entry.mjs
  title: 团队便签
  open_mode: embed
  show_in_sidebar: true
  app_chrome: true
"#,
        )
        .unwrap();
        std::fs::write(
            src_app.join("ui/entry.mjs"),
            "export function mount(el) { el.textContent = 'hi'; return () => {}; }\n",
        )
        .unwrap();

        let paths = crate::domain::DataPaths::new(data_dir.clone(), data_dir.join("astmora.db"));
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
        let capabilities = crate::capability::CapabilityRegistry::discover(&ws_root);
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
            &ws_root,
        );
        let mgr = PluginMarketManager::new(config, runtime);
        let sources = mgr
            .add_source(AddMarketSourceRequest {
                id: "team-store".to_owned(),
                name: Some("团队应用商店".to_owned()),
                location: market_dir.to_string_lossy().to_string(),
                branch: None,
            })
            .unwrap();
        assert!(sources.iter().any(|s| s.id == "team-store" && s.writable));

        // Publish v1.0.0
        let pub1 = mgr
            .publish_plugin(&src_app, "team-notes", Some("team-store"), None)
            .await
            .expect("publish v1.0.0");
        assert_eq!(pub1.id, "team-notes");
        assert_eq!(pub1.version, "1.0.0");
        assert_eq!(pub1.kind, PluginKind::App);
        assert!(pub1.tree_sha256.starts_with("sha256:"));
        assert!(market_dir.join("plugins/team-notes/ui/entry.mjs").is_file());

        // Publish v1.1.0 and confirm both versions are kept in registry.json
        let pub2 = mgr
            .publish_plugin(&src_app, "team-notes", Some("team-store"), Some("1.1.0"))
            .await
            .expect("publish v1.1.0");
        assert_eq!(pub2.version, "1.1.0");
        let reg_raw = std::fs::read_to_string(market_dir.join("registry.json")).unwrap();
        let reg_val: serde_json::Value = serde_json::from_str(&reg_raw).unwrap();
        let entry = &reg_val["plugins"]["team-notes"];
        assert_eq!(entry["latest"], "1.1.0");
        assert_eq!(entry["kind"], "app");
        assert_eq!(entry["icon"], "file-text");
        assert!(entry["versions"]["1.0.0"].is_object());
        assert!(entry["versions"]["1.1.0"].is_object());

        // Zero-Trust scan must block secret leaks before publishing
        std::fs::write(
            src_app.join("ui/entry.mjs"),
            "const leak = 'sk-1234567890abcdefghijklmnop'; export function mount() {}\n",
        )
        .unwrap();
        let err = mgr
            .publish_plugin(&src_app, "team-notes", Some("team-store"), Some("1.2.0"))
            .await
            .unwrap_err();
        assert!(err.contains("零信任安全扫描未通过"), "unexpected err: {err}");
    }

    #[tokio::test]
    async fn ensure_cached_repo_lf_heals_crlf_working_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("cache");
        let app_dir = repo.join("apps/demo-app");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::write(
            app_dir.join("APP.yaml"),
            "schema_version: 1\nid: demo-app\nname: Demo\nversion: 1.0.0\n",
        )
        .unwrap();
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
        run(&["commit", "-q", "-m", "init"]);

        // Simulate a Windows cache previously checked out with core.autocrlf=true (CRLF bytes on disk).
        run(&["config", "core.autocrlf", "true"]);
        run(&["rm", "--cached", "-r", "-q", "."]);
        run(&["checkout", "-f", "HEAD", "--"]);
        let crlf_bytes = std::fs::read(app_dir.join("APP.yaml")).unwrap();
        assert!(
            crlf_bytes.windows(2).any(|w| w == b"\r\n"),
            "precondition: simulated Windows checkout should contain CRLF"
        );
        assert_ne!(compute_tree_sha256(&app_dir).unwrap(), expected_sha);

        // Self-heal must flip local config to LF and rewrite working tree to canonical LF bytes.
        ensure_cached_repo_lf(&repo).await;
        let healed_bytes = std::fs::read(app_dir.join("APP.yaml")).unwrap();
        assert!(
            !healed_bytes.windows(2).any(|w| w == b"\r\n"),
            "healed APP.yaml must not contain CRLF"
        );
        assert_eq!(compute_tree_sha256(&app_dir).unwrap(), expected_sha);
    }
}
