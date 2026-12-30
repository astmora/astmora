//! Managed runtime discovery and on-demand auto-provisioning for Astmora plugins, workbench apps,
//! and ACP CLIs (`node`, `python3`, `codex`, `codex-acp`).
//!
//! Solves missing/outdated runtime environments cleanly without bloating the base desktop installer:
//!
//! 1. **Node.js (`node`)**:
//!    - Managed private runtime (`<data_dir>/runtimes/node/v22.14.0/`) or bundled sidecar.
//!    - Enhanced system discovery (`PATH` + Homebrew / nvm / fnm / volta / mise / Windows Program Files)
//!      with semver verification (`>= 22.13.0` for unflagged `node:sqlite`).
//!    - On-demand single-flight auto-download from `cdn.npmmirror.com` -> `nodejs.org`, SHA-256
//!      verified via `SHASUMS256.txt`, pure-Rust `.tar.gz` / `.zip` extraction, graceful offline
//!      degradation to legacy Node `>= 18.0.0`.
//!
//! 2. **Python 3 (`python3`)**:
//!    - Managed private runtime (`<data_dir>/runtimes/python/v3.12.16/`) via Astral's
//!      `python-build-standalone` (`install_only_stripped.tar.gz`, ~22 MB, complete stdlib with
//!      `sqlite3` & `ssl`).
//!    - Enhanced system discovery (safely skips Windows Store 0-byte `WindowsApps\python.exe` stub).
//!    - On-demand single-flight auto-download from `registry.npmmirror.com/-/binary/python-build-standalone`
//!      -> GitHub Releases, SHA-256 verified via `SHA256SUMS`, pure-Rust confined `.tar.gz` extraction.
//!
//! 3. **Codex CLI (`codex`) & `codex-acp`**:
//!    - One-click managed install of native standalone Rust binaries directly from npm platform
//!      tarballs (`@openai/codex` / `@zed-industries/codex-acp`) via `registry.npmmirror.com` ->
//!      `registry.npmjs.org` — **zero Node.js / npm required**.
//!    - Verified cryptographically via npm `dist.integrity` (`sha512`) or `dist.shasum` (`sha1`).
//!    - Installed under `<data_dir>/runtimes/acp/{codex,codex-acp}/v<ver>/`, automatically
//!      discovered by `astmora-acp` while 100% sharing standard `~/.codex` (`CODEX_HOME`) auth.

use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use base64::Engine as _;
use flate2::read::{DeflateDecoder, GzDecoder};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};
use tokio::sync::{watch, Mutex};

use super::supervisor::PluginEventBus;

/// Default pinned Node.js 22 LTS version (supports unflagged `node:sqlite`, ESM, WebCrypto, fetch).
pub const DEFAULT_MANAGED_NODE_VERSION: &str = "22.14.0";
/// Minimum Node.js version considered fully compatible (22.13.0 unflagged `node:sqlite`).
pub const MIN_NODE_VERSION: SemVer = SemVer::new(22, 13, 0);
/// Minimum legacy Node.js version accepted as an offline fallback when auto-provisioning fails.
pub const MIN_LEGACY_NODE_VERSION: SemVer = SemVer::new(18, 0, 0);

/// Default pinned Astral `python-build-standalone` CPython 3.12 version & release tag.
pub const DEFAULT_MANAGED_PYTHON_VERSION: &str = "3.12.16";
pub const DEFAULT_MANAGED_PYTHON_TAG: &str = "20261211";
/// Minimum Python 3 version required by Astmora Python apps/scripts.
pub const MIN_PYTHON_VERSION: SemVer = SemVer::new(3, 9, 0);

/// Default Node.js distribution mirrors (direct fast CN CDN first, official CDN fallback).
const DEFAULT_NODE_MIRRORS: &[&str] = &[
    "https://cdn.npmmirror.com/binaries/node",
    "https://nodejs.org/dist",
];

/// Default `python-build-standalone` mirrors (CN npmmirror first, GitHub Releases fallback).
const DEFAULT_PYTHON_MIRRORS: &[&str] = &[
    "https://registry.npmmirror.com/-/binary/python-build-standalone",
    "https://github.com/astral-sh/python-build-standalone/releases/download",
];

/// Default npm registries for native single-binary tools (`@openai/codex`, `@zed-industries/codex-acp`).
const DEFAULT_NPM_REGISTRIES: &[&str] = &[
    "https://registry.npmmirror.com",
    "https://registry.npmjs.org",
];

/// Max archive size allowed during managed runtime download (768 MiB safety cap).
const MAX_ARCHIVE_BYTES: u64 = 768 * 1024 * 1024;
/// Max single extracted binary size allowed (768 MiB safety cap — covers large standalone binaries such as `@openai/codex`).
const MAX_EXTRACTED_BINARY_BYTES: u64 = 768 * 1024 * 1024;
/// Max total unpacked directory size allowed (2 GiB safety cap).
const MAX_EXTRACTED_DIR_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Max files extracted from a single tarball (safety cap).
const MAX_EXTRACTED_FILES: usize = 20_000;
/// Throttle SSE progress broadcasts to avoid flooding UI clients.
const PROGRESS_BROADCAST_INTERVAL: Duration = Duration::from_millis(350);
/// Marker file written ONLY after extraction + atomic publish + `--version` smoke-test succeed.
const READY_MARKER_FILE: &str = ".ready";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SemVer {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl SemVer {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        // Extract the first token that looks like `[v]X.Y[.Z]` (handles `v22.14.0`, `Python 3.12.16`, `codex-cli 0.180.0`).
        for token in trimmed.split_whitespace() {
            let clean = token
                .trim_start_matches('v')
                .trim_start_matches('V')
                .split(['-', '+'])
                .next()
                .unwrap_or("");
            let mut parts = clean.split('.');
            let Some(major) = parts.next().and_then(|p| p.parse::<u32>().ok()) else {
                continue;
            };
            let Some(minor) = parts.next().and_then(|p| p.parse::<u32>().ok()) else {
                continue;
            };
            let patch = parts
                .next()
                .and_then(|p| p.parse::<u32>().ok())
                .unwrap_or(0);
            return Some(Self::new(major, minor, patch));
        }
        None
    }
}

impl std::fmt::Display for SemVer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeSource {
    Managed,
    Bundled,
    System,
    SystemLegacy,
}

impl RuntimeSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Managed => "managed",
            Self::Bundled => "bundled",
            Self::System => "system",
            Self::SystemLegacy => "system_legacy",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ResolvedRuntimeBinary {
    pub path: PathBuf,
    pub version: Option<SemVer>,
    pub source: RuntimeSource,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RuntimeProvisionProgress {
    /// `"idle"` | `"preparing"` | `"ready"` | `"error"`
    pub state: String,
    /// `"resolving"` | `"downloading"` | `"verifying"` | `"extracting"` | `"ready"` | `"error"`
    pub phase: String,
    pub runtime: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downloaded_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ManagedRuntimeStatus {
    pub name: String,
    pub available: bool,
    /// `"ready"` | `"preparing"` | `"missing"` | `"error"`
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub auto_download_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress_percent: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downloaded_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub enum NonBlockingResolveOutcome {
    Ready(ResolvedRuntimeBinary),
    Preparing(RuntimeProvisionProgress),
}

#[derive(Clone, Debug)]
enum LocalNodeProbe {
    Satisfied(ResolvedRuntimeBinary),
    LegacyFallback(ResolvedRuntimeBinary),
    Missing,
}

#[derive(Clone, Debug)]
struct VersionCacheEntry {
    mtime: Option<SystemTime>,
    len: u64,
    version: Option<SemVer>,
}

#[derive(Clone, Debug)]
enum ProvisionTaskState {
    InProgress(RuntimeProvisionProgress),
    Succeeded(ResolvedRuntimeBinary),
    Failed(String),
}

struct ActiveProvision {
    rx: watch::Receiver<ProvisionTaskState>,
}

#[derive(Clone)]
pub struct ManagedRuntimeManager {
    runtimes_dir: PathBuf,
    events: PluginEventBus,
    http: reqwest::Client,
    version_cache: Arc<std::sync::Mutex<HashMap<PathBuf, VersionCacheEntry>>>,
    provisions: Arc<Mutex<HashMap<String, ActiveProvision>>>,
    last_errors: Arc<Mutex<HashMap<String, (Instant, String)>>>,
    /// Optional overrides (primarily for unit tests).
    managed_node_version_override: Option<String>,
    node_mirrors_override: Option<Vec<String>>,
    managed_python_version_override: Option<(String, String)>,
    python_mirrors_override: Option<Vec<String>>,
    npm_registries_override: Option<Vec<String>>,
    auto_download_override: Option<bool>,
    skip_system_probe: bool,
}

impl ManagedRuntimeManager {
    pub fn new(data_dir: PathBuf, events: PluginEventBus) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(12))
            .timeout(Duration::from_secs(360))
            .user_agent("astmora-runtime-manager/1.0")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            runtimes_dir: data_dir.join("runtimes"),
            events,
            http,
            version_cache: Arc::new(std::sync::Mutex::new(HashMap::new())),
            provisions: Arc::new(Mutex::new(HashMap::new())),
            last_errors: Arc::new(Mutex::new(HashMap::new())),
            managed_node_version_override: None,
            node_mirrors_override: None,
            managed_python_version_override: None,
            python_mirrors_override: None,
            npm_registries_override: None,
            auto_download_override: None,
            skip_system_probe: false,
        }
    }

    #[cfg(test)]
    fn new_for_test(
        data_dir: PathBuf,
        events: PluginEventBus,
        version: String,
        mirrors: Vec<String>,
        auto_download: bool,
        skip_system_probe: bool,
    ) -> Self {
        let mut mgr = Self::new(data_dir, events);
        mgr.managed_node_version_override = Some(version);
        mgr.node_mirrors_override = Some(mirrors);
        mgr.auto_download_override = Some(auto_download);
        mgr.skip_system_probe = skip_system_probe;
        mgr
    }

    pub fn runtimes_dir(&self) -> &Path {
        &self.runtimes_dir
    }

    pub fn target_node_version(&self) -> String {
        if let Some(ref v) = self.managed_node_version_override {
            return v.trim().trim_start_matches('v').to_owned();
        }
        std::env::var("ASTMORA_MANAGED_NODE_VERSION")
            .ok()
            .map(|s| s.trim().trim_start_matches('v').to_owned())
            .filter(|s| !s.is_empty() && SemVer::parse(s).is_some())
            .unwrap_or_else(|| DEFAULT_MANAGED_NODE_VERSION.to_owned())
    }

    pub fn target_python_version_and_tag(&self) -> (String, String) {
        if let Some(ref pair) = self.managed_python_version_override {
            return pair.clone();
        }
        let ver = std::env::var("ASTMORA_MANAGED_PYTHON_VERSION")
            .ok()
            .map(|s| s.trim().trim_start_matches('v').to_owned())
            .filter(|s| !s.is_empty() && SemVer::parse(s).is_some())
            .unwrap_or_else(|| DEFAULT_MANAGED_PYTHON_VERSION.to_owned());
        let tag = std::env::var("ASTMORA_MANAGED_PYTHON_TAG")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
            .unwrap_or_else(|| DEFAULT_MANAGED_PYTHON_TAG.to_owned());
        (ver, tag)
    }

    pub fn prefer_managed_runtime(&self) -> bool {
        if self.skip_system_probe {
            return true;
        }
        match std::env::var("ASTMORA_RUNTIME_PREFER_MANAGED") {
            Ok(raw) => matches!(
                raw.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            ),
            Err(_) => false,
        }
    }

    pub fn auto_download_enabled(&self) -> bool {
        if let Some(v) = self.auto_download_override {
            return v;
        }
        match std::env::var("ASTMORA_RUNTIME_AUTO_DOWNLOAD") {
            Ok(raw) => !matches!(
                raw.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "no" | "off" | "disable" | "disabled"
            ),
            Err(_) => true,
        }
    }

    fn node_mirrors(&self) -> Vec<String> {
        if let Some(ref list) = self.node_mirrors_override {
            return list.clone();
        }
        parse_mirror_env("ASTMORA_NODE_DIST_MIRRORS", DEFAULT_NODE_MIRRORS)
    }

    fn python_mirrors(&self) -> Vec<String> {
        if let Some(ref list) = self.python_mirrors_override {
            return list.clone();
        }
        parse_mirror_env("ASTMORA_PYTHON_DIST_MIRRORS", DEFAULT_PYTHON_MIRRORS)
    }

    fn npm_registries(&self) -> Vec<String> {
        if let Some(ref list) = self.npm_registries_override {
            return list.clone();
        }
        parse_mirror_env("ASTMORA_NPM_REGISTRIES", DEFAULT_NPM_REGISTRIES)
    }

    /// Returns whether `raw_cmd` refers to a managed interpreter (`node` / `python3`).
    pub fn is_node_command(raw_cmd: &str) -> bool {
        matches!(
            raw_cmd.trim().to_ascii_lowercase().as_str(),
            "node" | "node.exe"
        )
    }

    pub fn is_python_command(raw_cmd: &str) -> bool {
        matches!(
            raw_cmd.trim().to_ascii_lowercase().as_str(),
            "python3" | "python3.exe" | "python" | "python.exe"
        )
    }

    pub fn runtime_name_for_command(raw_cmd: &str) -> Option<&'static str> {
        if Self::is_node_command(raw_cmd) {
            Some("node")
        } else if Self::is_python_command(raw_cmd) {
            Some("python3")
        } else {
            None
        }
    }

    /// Current live provisioning progress for a named runtime (`"node"`, `"python3"`, `"codex"`, `"codex-acp"`).
    pub async fn current_runtime_progress(&self, name: &str) -> Option<RuntimeProvisionProgress> {
        let guard = self.provisions.lock().await;
        let state = guard.get(name)?.rx.borrow().clone();
        match state {
            ProvisionTaskState::InProgress(p) => Some(p),
            _ => None,
        }
    }

    pub async fn current_node_progress(&self) -> Option<RuntimeProvisionProgress> {
        self.current_runtime_progress("node").await
    }

    /// Resolve a bare interpreter command (`node`, `python3`, etc.) **without** blocking on
    /// network downloads. If `node` or `python3` needs auto-provisioning, kicks off a coalesced
    /// background download (calling `on_ready` once done) and immediately returns `Preparing`.
    pub async fn resolve_program_nonblocking<F>(
        &self,
        raw_cmd: &str,
        on_ready: F,
    ) -> Result<NonBlockingResolveOutcome, String>
    where
        F: FnOnce(Result<ResolvedRuntimeBinary, String>) + Send + 'static,
    {
        if Self::is_node_command(raw_cmd) {
            return self.resolve_node_nonblocking(on_ready).await;
        }
        if Self::is_python_command(raw_cmd) {
            return self.resolve_python_nonblocking(on_ready).await;
        }
        Ok(NonBlockingResolveOutcome::Ready(ResolvedRuntimeBinary {
            path: PathBuf::from(raw_cmd.trim()),
            version: None,
            source: RuntimeSource::System,
        }))
    }

    /// Resolve a bare interpreter command, awaiting managed provisioning if needed.
    /// Used by foreground RPC calls, CLI execution, and explicit runtime restarts.
    pub async fn resolve_program_blocking(
        &self,
        raw_cmd: &str,
    ) -> Result<ResolvedRuntimeBinary, String> {
        if Self::is_node_command(raw_cmd) {
            return self.ensure_node_blocking(false).await;
        }
        if Self::is_python_command(raw_cmd) {
            return self.ensure_python_blocking(false).await;
        }
        Ok(ResolvedRuntimeBinary {
            path: PathBuf::from(raw_cmd.trim()),
            version: None,
            source: RuntimeSource::System,
        })
    }

    /// Force or ensure managed runtime availability for `POST /api/plugins/runtimes/{name}/ensure`.
    pub async fn ensure_named_runtime(&self, name: &str) -> Result<ManagedRuntimeStatus, String> {
        let norm = name.trim().to_ascii_lowercase();
        match norm.as_str() {
            "node" | "nodejs" => {
                let _ = self.ensure_node_blocking(true).await?;
                Ok(self.node_status().await)
            }
            "python" | "python3" => {
                let _ = self.ensure_python_blocking(true).await?;
                Ok(self.python_status().await)
            }
            "codex" | "codex-cli" => {
                let _ = self.ensure_codex_blocking(false, true).await?;
                Ok(self.codex_status(false).await)
            }
            "codex-acp" | "codex_acp" => {
                let _ = self.ensure_codex_blocking(true, true).await?;
                Ok(self.codex_status(true).await)
            }
            other => Err(format!(
                "不支持的运行时名称 `{other}`（支持: node, python3, codex, codex-acp）"
            )),
        }
    }

    /// Inspect current status of all managed/probed runtimes (`node`, `python3`, `codex`, `codex-acp`).
    pub async fn list_runtimes_status(&self) -> Vec<ManagedRuntimeStatus> {
        vec![
            self.node_status().await,
            self.python_status().await,
            self.codex_status(false).await,
            self.codex_status(true).await,
        ]
    }

    async fn last_error_for(&self, key: &str) -> Option<(Instant, String)> {
        self.last_errors.lock().await.get(key).cloned()
    }

    async fn set_last_error(&self, key: &str, err: Option<String>) {
        let mut guard = self.last_errors.lock().await;
        match err {
            Some(msg) => {
                guard.insert(key.to_owned(), (Instant::now(), msg));
            }
            None => {
                guard.remove(key);
            }
        }
    }

    // -------------------------------------------------------------------------
    // Status introspection
    // -------------------------------------------------------------------------

    pub async fn node_status(&self) -> ManagedRuntimeStatus {
        let managed_ver = self.target_node_version();
        let auto_dl = self.auto_download_enabled();

        if let Some(progress) = self.current_runtime_progress("node").await {
            return status_from_progress(
                "node",
                Some(MIN_NODE_VERSION.to_string()),
                Some(managed_ver),
                auto_dl,
                progress,
            );
        }

        match self.probe_node_local() {
            LocalNodeProbe::Satisfied(bin) => ManagedRuntimeStatus {
                name: "node".to_owned(),
                available: true,
                state: "ready".to_owned(),
                source: Some(bin.source.as_str().to_owned()),
                version: bin.version.map(|v| v.to_string()),
                min_version: Some(MIN_NODE_VERSION.to_string()),
                managed_version: Some(managed_ver),
                path: Some(bin.path.display().to_string()),
                auto_download_enabled: auto_dl,
                progress_percent: Some(100),
                downloaded_bytes: None,
                total_bytes: None,
                message: Some(format_ready_message("Node.js", &bin)),
                error: None,
            },
            LocalNodeProbe::LegacyFallback(bin) => {
                let last_err = self.last_error_for("node").await.map(|(_, e)| e);
                let ver_str = bin.version.map(|v| v.to_string()).unwrap_or_default();
                ManagedRuntimeStatus {
                    name: "node".to_owned(),
                    available: true,
                    state: if last_err.is_some() {
                        "error".to_owned()
                    } else {
                        "missing".to_owned()
                    },
                    source: Some(bin.source.as_str().to_owned()),
                    version: Some(ver_str.clone()),
                    min_version: Some(MIN_NODE_VERSION.to_string()),
                    managed_version: Some(managed_ver.clone()),
                    path: Some(bin.path.display().to_string()),
                    auto_download_enabled: auto_dl,
                    progress_percent: None,
                    downloaded_bytes: None,
                    total_bytes: None,
                    message: Some(format!(
                        "检测到系统 Node.js v{ver_str}（低于推荐版本 v{MIN_NODE_VERSION}，首次启动 Node 类应用时将自动准备托管版 v{managed_ver}）"
                    )),
                    error: last_err,
                }
            }
            LocalNodeProbe::Missing => {
                let last_err = self.last_error_for("node").await.map(|(_, e)| e);
                ManagedRuntimeStatus {
                    name: "node".to_owned(),
                    available: false,
                    state: if last_err.is_some() {
                        "error".to_owned()
                    } else {
                        "missing".to_owned()
                    },
                    source: None,
                    version: None,
                    min_version: Some(MIN_NODE_VERSION.to_string()),
                    managed_version: Some(managed_ver.clone()),
                    path: None,
                    auto_download_enabled: auto_dl,
                    progress_percent: None,
                    downloaded_bytes: None,
                    total_bytes: None,
                    message: Some(if auto_dl {
                        format!(
                            "未检测到 Node.js，启用相关工作台应用时将自动下载托管版 v{managed_ver}"
                        )
                    } else {
                        format!(
                            "未检测到 Node.js（需要 >= v{MIN_NODE_VERSION}，且当前已禁用自动下载）"
                        )
                    }),
                    error: last_err,
                }
            }
        }
    }

    pub async fn python_status(&self) -> ManagedRuntimeStatus {
        let (managed_ver, _) = self.target_python_version_and_tag();
        let auto_dl = self.auto_download_enabled();

        if let Some(progress) = self.current_runtime_progress("python3").await {
            return status_from_progress(
                "python3",
                Some(MIN_PYTHON_VERSION.to_string()),
                Some(managed_ver),
                auto_dl,
                progress,
            );
        }

        match self.probe_python_local() {
            Some(bin) => ManagedRuntimeStatus {
                name: "python3".to_owned(),
                available: true,
                state: "ready".to_owned(),
                source: Some(bin.source.as_str().to_owned()),
                version: bin.version.map(|v| v.to_string()),
                min_version: Some(MIN_PYTHON_VERSION.to_string()),
                managed_version: Some(managed_ver),
                path: Some(bin.path.display().to_string()),
                auto_download_enabled: auto_dl,
                progress_percent: Some(100),
                downloaded_bytes: None,
                total_bytes: None,
                message: Some(format_ready_message("Python", &bin)),
                error: None,
            },
            None => {
                let last_err = self.last_error_for("python3").await.map(|(_, e)| e);
                ManagedRuntimeStatus {
                    name: "python3".to_owned(),
                    available: false,
                    state: if last_err.is_some() {
                        "error".to_owned()
                    } else {
                        "missing".to_owned()
                    },
                    source: None,
                    version: None,
                    min_version: Some(MIN_PYTHON_VERSION.to_string()),
                    managed_version: Some(managed_ver.clone()),
                    path: None,
                    auto_download_enabled: auto_dl,
                    progress_percent: None,
                    downloaded_bytes: None,
                    total_bytes: None,
                    message: Some(if auto_dl {
                        format!(
                            "未检测到 Python 3，启用相关工作台应用时将自动下载托管版 v{managed_ver}"
                        )
                    } else {
                        format!(
                            "未检测到 Python 3（需要 >= v{MIN_PYTHON_VERSION}，且当前已禁用自动下载）"
                        )
                    }),
                    error: last_err,
                }
            }
        }
    }

    pub async fn codex_status(&self, is_acp: bool) -> ManagedRuntimeStatus {
        let key = if is_acp { "codex-acp" } else { "codex" };
        let label = if is_acp { "Codex ACP" } else { "Codex CLI" };
        let auto_dl = self.auto_download_enabled();

        if let Some(progress) = self.current_runtime_progress(key).await {
            return status_from_progress(key, None, Some(progress.version.clone()), auto_dl, progress);
        }

        match self.probe_codex_local(is_acp) {
            Some(bin) => ManagedRuntimeStatus {
                name: key.to_owned(),
                available: true,
                state: "ready".to_owned(),
                source: Some(bin.source.as_str().to_owned()),
                version: bin.version.map(|v| v.to_string()),
                min_version: None,
                managed_version: bin.version.map(|v| v.to_string()),
                path: Some(bin.path.display().to_string()),
                auto_download_enabled: auto_dl,
                progress_percent: Some(100),
                downloaded_bytes: None,
                total_bytes: None,
                message: Some(format_ready_message(label, &bin)),
                error: None,
            },
            None => {
                let last_err = self.last_error_for(key).await.map(|(_, e)| e);
                ManagedRuntimeStatus {
                    name: key.to_owned(),
                    available: false,
                    state: if last_err.is_some() {
                        "error".to_owned()
                    } else {
                        "missing".to_owned()
                    },
                    source: None,
                    version: None,
                    min_version: None,
                    managed_version: None,
                    path: None,
                    auto_download_enabled: auto_dl,
                    progress_percent: None,
                    downloaded_bytes: None,
                    total_bytes: None,
                    message: Some(format!(
                        "未检测到 {label}，可在模型与引擎页一键托管安装（免 Node/npm，自动共享 ~/.codex 鉴权）"
                    )),
                    error: last_err,
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Node.js provisioning
    // -------------------------------------------------------------------------

    async fn resolve_node_nonblocking<F>(
        &self,
        on_ready: F,
    ) -> Result<NonBlockingResolveOutcome, String>
    where
        F: FnOnce(Result<ResolvedRuntimeBinary, String>) + Send + 'static,
    {
        let probe = self.probe_node_local();
        if let LocalNodeProbe::Satisfied(bin) = probe {
            return Ok(NonBlockingResolveOutcome::Ready(bin));
        }

        if !self.auto_download_enabled() {
            return match probe {
                LocalNodeProbe::LegacyFallback(bin) => {
                    tracing::warn!(
                        version = ?bin.version,
                        path = %bin.path.display(),
                        "Auto-download disabled; falling back to legacy system Node.js"
                    );
                    Ok(NonBlockingResolveOutcome::Ready(bin))
                }
                _ => Err(format!(
                    "未检测到兼容的 Node.js（需要 >= v{MIN_NODE_VERSION}），且已禁用自动下载（ASTMORA_RUNTIME_AUTO_DOWNLOAD=0）。请安装 Node.js 22 LTS 后重试。"
                )),
            };
        }

        if let Some((failed_at, err_msg)) = self.last_error_for("node").await {
            if failed_at.elapsed() < Duration::from_secs(60) {
                if let LocalNodeProbe::LegacyFallback(bin) = probe {
                    return Ok(NonBlockingResolveOutcome::Ready(bin));
                }
                return Err(err_msg);
            }
        }

        let (rx, initial_progress) = self.get_or_spawn_node_provision().await;
        let legacy_fallback = match probe {
            LocalNodeProbe::LegacyFallback(bin) => Some(bin),
            _ => None,
        };
        tokio::spawn(async move {
            let result = wait_for_provision_result(rx, legacy_fallback).await;
            on_ready(result);
        });

        Ok(NonBlockingResolveOutcome::Preparing(initial_progress))
    }

    async fn ensure_node_blocking(
        &self,
        force_retry: bool,
    ) -> Result<ResolvedRuntimeBinary, String> {
        let probe = self.probe_node_local();
        if let LocalNodeProbe::Satisfied(bin) = probe {
            return Ok(bin);
        }

        if !self.auto_download_enabled() {
            return match probe {
                LocalNodeProbe::LegacyFallback(bin) => {
                    tracing::warn!(
                        version = ?bin.version,
                        path = %bin.path.display(),
                        "Auto-download disabled; falling back to legacy system Node.js"
                    );
                    Ok(bin)
                }
                _ => Err(format!(
                    "未检测到兼容的 Node.js（需要 >= v{MIN_NODE_VERSION}），且已禁用自动下载。请安装 Node.js 22 LTS 或启用自动下载。"
                )),
            };
        }

        if force_retry {
            self.set_last_error("node", None).await;
        }

        let legacy_fallback = match probe {
            LocalNodeProbe::LegacyFallback(bin) => Some(bin),
            _ => None,
        };
        let (rx, _) = self.get_or_spawn_node_provision().await;
        wait_for_provision_result(rx, legacy_fallback).await
    }

    async fn get_or_spawn_node_provision(
        &self,
    ) -> (watch::Receiver<ProvisionTaskState>, RuntimeProvisionProgress) {
        let version = self.target_node_version();
        let initial = RuntimeProvisionProgress {
            state: "preparing".to_owned(),
            phase: "resolving".to_owned(),
            runtime: "node".to_owned(),
            version: version.clone(),
            downloaded_bytes: None,
            total_bytes: None,
            percent: Some(0),
            message: format!("正在首次准备 Node.js 运行时 (v{version})…"),
            error: None,
        };
        self.spawn_single_flight("node", initial, move |mgr, tx| async move {
            mgr.download_and_install_node(&version, &tx).await
        })
        .await
    }

    async fn download_and_install_node(
        &self,
        version: &str,
        tx: &watch::Sender<ProvisionTaskState>,
    ) -> Result<ResolvedRuntimeBinary, String> {
        let artifact = platform_node_artifact(version)?;
        let node_root = self.runtimes_dir.join("node");
        std::fs::create_dir_all(&node_root)
            .map_err(|e| format!("创建托管运行时目录失败 ({}): {e}", node_root.display()))?;

        let mirrors = self.node_mirrors();
        if mirrors.is_empty() {
            return Err("未配置有效的 Node.js 下载镜像源".to_owned());
        }

        let mut last_err = String::new();
        for (idx, mirror) in mirrors.iter().enumerate() {
            let mirror_clean = mirror.trim_end_matches('/');
            let base_url = format!("{mirror_clean}/v{version}");
            let shasums_url = format!("{base_url}/SHASUMS256.txt");
            let archive_url = format!("{base_url}/{}", artifact.filename);

            tracing::info!(
                mirror = mirror_clean,
                version = version,
                archive = artifact.filename,
                "Provisioning managed Node.js runtime"
            );

            self.publish_progress(
                tx,
                RuntimeProvisionProgress {
                    state: "preparing".to_owned(),
                    phase: "downloading".to_owned(),
                    runtime: "node".to_owned(),
                    version: version.to_owned(),
                    downloaded_bytes: Some(0),
                    total_bytes: None,
                    percent: Some(0),
                    message: format!(
                        "正在下载 Node.js v{version}（源 {}/{}）…",
                        idx + 1,
                        mirrors.len()
                    ),
                    error: None,
                },
                true,
            );

            match self
                .try_download_and_extract_node(
                    &shasums_url,
                    &archive_url,
                    &artifact,
                    &node_root,
                    version,
                    tx,
                )
                .await
            {
                Ok(bin) => return Ok(bin),
                Err(err) => {
                    tracing::warn!(
                        mirror = mirror_clean,
                        error = %err,
                        "Managed Node.js download failed on mirror; trying next if available"
                    );
                    last_err = err;
                }
            }
        }

        Err(format!(
            "自动准备 Node.js v{version} 失败：{last_err}。请检查网络后重试，或手动安装 Node.js >= v{MIN_NODE_VERSION}。"
        ))
    }

    async fn try_download_and_extract_node(
        &self,
        shasums_url: &str,
        archive_url: &str,
        artifact: &NodeArtifactSpec,
        node_root: &Path,
        version: &str,
        tx: &watch::Sender<ProvisionTaskState>,
    ) -> Result<ResolvedRuntimeBinary, String> {
        let expected_sha256 = self
            .fetch_expected_sha256(shasums_url, &artifact.filename)
            .await?;

        let tmp_archive = node_root.join(format!(".download-{}.part", uuid::Uuid::new_v4()));
        let cleanup_archive = TempPathGuard(tmp_archive.clone());
        let (downloaded, total_bytes, digest) = self
            .stream_download_with_digests(
                archive_url,
                &tmp_archive,
                "node",
                "Node.js",
                version,
                tx,
            )
            .await?;

        self.publish_progress(
            tx,
            RuntimeProvisionProgress {
                state: "preparing".to_owned(),
                phase: "verifying".to_owned(),
                runtime: "node".to_owned(),
                version: version.to_owned(),
                downloaded_bytes: Some(downloaded),
                total_bytes,
                percent: Some(92),
                message: format!("正在校验 Node.js v{version} 完整性 (SHA-256)…"),
                error: None,
            },
            true,
        );
        if !digest.sha256_hex.eq_ignore_ascii_case(&expected_sha256) {
            return Err(format!(
                "Node.js 压缩包 SHA-256 校验失败（期望 {expected_sha256}，实际 {}）",
                digest.sha256_hex
            ));
        }

        self.publish_progress(
            tx,
            RuntimeProvisionProgress {
                state: "preparing".to_owned(),
                phase: "extracting".to_owned(),
                runtime: "node".to_owned(),
                version: version.to_owned(),
                downloaded_bytes: Some(downloaded),
                total_bytes,
                percent: Some(96),
                message: format!("正在解压并校验 Node.js v{version}…"),
                error: None,
            },
            true,
        );

        let stage_dir = node_root.join(format!(".stage-v{version}-{}", uuid::Uuid::new_v4()));
        let cleanup_stage = TempPathGuard(stage_dir.clone());
        let staged_bin = if artifact.is_zip {
            stage_dir.join("node.exe")
        } else {
            stage_dir.join("bin").join("node")
        };
        if let Some(parent) = staged_bin.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建解压临时目录失败: {e}"))?;
        }

        let archive_path = tmp_archive.clone();
        let staged_bin_clone = staged_bin.clone();
        let is_zip = artifact.is_zip;
        tokio::task::spawn_blocking(move || {
            if is_zip {
                extract_node_exe_from_zip(&archive_path, &staged_bin_clone)
            } else {
                extract_node_bin_from_tar_gz(&archive_path, &staged_bin_clone)
            }
        })
        .await
        .map_err(|e| format!("解压任务异常中断: {e}"))??;

        #[cfg(unix)]
        set_executable_mode(&staged_bin)?;

        // Publish BEFORE executing `--version` so Windows Defender scanning the new `.exe` cannot
        // block `fs::rename(stage_dir, final_dir)` with `os error 5`.
        let final_dir = node_root.join(format!("v{version}"));
        let final_bin = if artifact.is_zip {
            final_dir.join("node.exe")
        } else {
            final_dir.join("bin").join("node")
        };
        let stage_dir_for_pub = stage_dir.clone();
        let final_dir_for_pub = final_dir.clone();
        let staged_bin_for_pub = staged_bin.clone();
        let final_bin_for_pub = final_bin.clone();
        let dir_moved = tokio::task::spawn_blocking(move || {
            publish_staged_runtime_dir(
                &stage_dir_for_pub,
                &final_dir_for_pub,
                Some(&staged_bin_for_pub),
                Some(&final_bin_for_pub),
            )
        })
        .await
        .map_err(|e| format!("安装任务异常中断: {e}"))??;
        if dir_moved {
            std::mem::forget(cleanup_stage);
        } else {
            drop(cleanup_stage);
        }
        drop(cleanup_archive);

        if let Ok(mut cache) = self.version_cache.lock() {
            cache.remove(&final_bin);
        }
        let probed_ver = match self.probe_binary_version(&final_bin) {
            Some(v) => v,
            None => {
                let _ = std::fs::remove_dir_all(&final_dir);
                return Err(format!(
                    "解压后的 Node.js 可执行文件无法正常运行 ({})",
                    final_bin.display()
                ));
            }
        };
        if let Some(expected_ver) = SemVer::parse(version) {
            if probed_ver.major != expected_ver.major {
                let _ = std::fs::remove_dir_all(&final_dir);
                return Err(format!(
                    "解压后的 Node.js 版本不匹配（期望 v{expected_ver}，实际 v{probed_ver}）"
                ));
            }
        }
        let _ = std::fs::write(final_dir.join(READY_MARKER_FILE), format!("{probed_ver}\n"));

        tracing::info!(
            version = %probed_ver,
            path = %final_bin.display(),
            "Managed Node.js runtime installed successfully"
        );

        Ok(ResolvedRuntimeBinary {
            path: final_bin,
            version: Some(probed_ver),
            source: RuntimeSource::Managed,
        })
    }

    // -------------------------------------------------------------------------
    // Python 3 (`python-build-standalone`) provisioning
    // -------------------------------------------------------------------------

    async fn resolve_python_nonblocking<F>(
        &self,
        on_ready: F,
    ) -> Result<NonBlockingResolveOutcome, String>
    where
        F: FnOnce(Result<ResolvedRuntimeBinary, String>) + Send + 'static,
    {
        if let Some(bin) = self.probe_python_local() {
            return Ok(NonBlockingResolveOutcome::Ready(bin));
        }

        if !self.auto_download_enabled() {
            return Err(format!(
                "未检测到 Python 3 运行时（需要 >= v{MIN_PYTHON_VERSION}），且已禁用自动下载（ASTMORA_RUNTIME_AUTO_DOWNLOAD=0）。请安装 Python 3 后重试。"
            ));
        }

        if let Some((failed_at, err_msg)) = self.last_error_for("python3").await {
            if failed_at.elapsed() < Duration::from_secs(60) {
                return Err(err_msg);
            }
        }

        let (rx, initial_progress) = self.get_or_spawn_python_provision().await;
        tokio::spawn(async move {
            let result = wait_for_provision_result(rx, None).await;
            on_ready(result);
        });

        Ok(NonBlockingResolveOutcome::Preparing(initial_progress))
    }

    async fn ensure_python_blocking(
        &self,
        force_retry: bool,
    ) -> Result<ResolvedRuntimeBinary, String> {
        if let Some(bin) = self.probe_python_local() {
            return Ok(bin);
        }

        if !self.auto_download_enabled() {
            return Err(format!(
                "未检测到 Python 3 运行时（需要 >= v{MIN_PYTHON_VERSION}），且已禁用自动下载。请安装 Python 3 或启用自动下载。"
            ));
        }

        if force_retry {
            self.set_last_error("python3", None).await;
        }

        let (rx, _) = self.get_or_spawn_python_provision().await;
        wait_for_provision_result(rx, None).await
    }

    async fn get_or_spawn_python_provision(
        &self,
    ) -> (watch::Receiver<ProvisionTaskState>, RuntimeProvisionProgress) {
        let (version, tag) = self.target_python_version_and_tag();
        let initial = RuntimeProvisionProgress {
            state: "preparing".to_owned(),
            phase: "resolving".to_owned(),
            runtime: "python3".to_owned(),
            version: version.clone(),
            downloaded_bytes: None,
            total_bytes: None,
            percent: Some(0),
            message: format!("正在首次准备 Python 运行时 (v{version})…"),
            error: None,
        };
        self.spawn_single_flight("python3", initial, move |mgr, tx| async move {
            mgr.download_and_install_python(&version, &tag, &tx).await
        })
        .await
    }

    async fn download_and_install_python(
        &self,
        version: &str,
        tag: &str,
        tx: &watch::Sender<ProvisionTaskState>,
    ) -> Result<ResolvedRuntimeBinary, String> {
        let filename = platform_python_artifact_filename(version, tag)?;
        let py_root = self.runtimes_dir.join("python");
        std::fs::create_dir_all(&py_root)
            .map_err(|e| format!("创建托管 Python 目录失败 ({}): {e}", py_root.display()))?;

        let mirrors = self.python_mirrors();
        if mirrors.is_empty() {
            return Err("未配置有效的 Python 下载镜像源".to_owned());
        }

        let mut last_err = String::new();
        for (idx, mirror) in mirrors.iter().enumerate() {
            let mirror_clean = mirror.trim_end_matches('/');
            let base_url = format!("{mirror_clean}/{tag}");
            let shasums_url = format!("{base_url}/SHA256SUMS");
            let archive_url = format!("{base_url}/{filename}");

            tracing::info!(
                mirror = mirror_clean,
                version = version,
                tag = tag,
                archive = filename,
                "Provisioning managed Python 3 runtime"
            );

            self.publish_progress(
                tx,
                RuntimeProvisionProgress {
                    state: "preparing".to_owned(),
                    phase: "downloading".to_owned(),
                    runtime: "python3".to_owned(),
                    version: version.to_owned(),
                    downloaded_bytes: Some(0),
                    total_bytes: None,
                    percent: Some(0),
                    message: format!(
                        "正在下载 Python v{version}（源 {}/{}）…",
                        idx + 1,
                        mirrors.len()
                    ),
                    error: None,
                },
                true,
            );

            match self
                .try_download_and_extract_python(
                    &shasums_url,
                    &archive_url,
                    &filename,
                    &py_root,
                    version,
                    tx,
                )
                .await
            {
                Ok(bin) => return Ok(bin),
                Err(err) => {
                    tracing::warn!(
                        mirror = mirror_clean,
                        error = %err,
                        "Managed Python download failed on mirror; trying next if available"
                    );
                    last_err = err;
                }
            }
        }

        Err(format!(
            "自动准备 Python v{version} 失败：{last_err}。请检查网络后重试，或手动安装 Python 3。"
        ))
    }

    async fn try_download_and_extract_python(
        &self,
        shasums_url: &str,
        archive_url: &str,
        filename: &str,
        py_root: &Path,
        version: &str,
        tx: &watch::Sender<ProvisionTaskState>,
    ) -> Result<ResolvedRuntimeBinary, String> {
        let expected_sha256 = self.fetch_expected_sha256(shasums_url, filename).await?;

        let tmp_archive = py_root.join(format!(".download-{}.part", uuid::Uuid::new_v4()));
        let cleanup_archive = TempPathGuard(tmp_archive.clone());
        let (downloaded, total_bytes, digest) = self
            .stream_download_with_digests(
                archive_url,
                &tmp_archive,
                "python3",
                "Python",
                version,
                tx,
            )
            .await?;

        self.publish_progress(
            tx,
            RuntimeProvisionProgress {
                state: "preparing".to_owned(),
                phase: "verifying".to_owned(),
                runtime: "python3".to_owned(),
                version: version.to_owned(),
                downloaded_bytes: Some(downloaded),
                total_bytes,
                percent: Some(92),
                message: format!("正在校验 Python v{version} 完整性 (SHA-256)…"),
                error: None,
            },
            true,
        );
        if !digest.sha256_hex.eq_ignore_ascii_case(&expected_sha256) {
            return Err(format!(
                "Python 压缩包 SHA-256 校验失败（期望 {expected_sha256}，实际 {}）",
                digest.sha256_hex
            ));
        }

        self.publish_progress(
            tx,
            RuntimeProvisionProgress {
                state: "preparing".to_owned(),
                phase: "extracting".to_owned(),
                runtime: "python3".to_owned(),
                version: version.to_owned(),
                downloaded_bytes: Some(downloaded),
                total_bytes,
                percent: Some(96),
                message: format!("正在解压并校验 Python v{version}…"),
                error: None,
            },
            true,
        );

        let stage_dir = py_root.join(format!(".stage-v{version}-{}", uuid::Uuid::new_v4()));
        let cleanup_stage = TempPathGuard(stage_dir.clone());
        std::fs::create_dir_all(&stage_dir)
            .map_err(|e| format!("创建 Python 解压临时目录失败: {e}"))?;

        let archive_path = tmp_archive.clone();
        let stage_dir_clone = stage_dir.clone();
        tokio::task::spawn_blocking(move || {
            extract_tar_gz_subtree(&archive_path, &stage_dir_clone, "python/")
        })
        .await
        .map_err(|e| format!("Python 解压任务异常中断: {e}"))??;

        let final_dir = py_root.join(format!("v{version}"));
        let stage_dir_for_pub = stage_dir.clone();
        let final_dir_for_pub = final_dir.clone();
        tokio::task::spawn_blocking(move || {
            publish_staged_runtime_dir(&stage_dir_for_pub, &final_dir_for_pub, None, None)
        })
        .await
        .map_err(|e| format!("安装 Python 任务异常中断: {e}"))??;
        std::mem::forget(cleanup_stage);
        drop(cleanup_archive);

        let final_bin = python_binary_in_dir(&final_dir);
        if let Ok(mut cache) = self.version_cache.lock() {
            cache.remove(&final_bin);
        }
        let probed_ver = match self.probe_binary_version(&final_bin) {
            Some(v) if v.major == 3 => v,
            other => {
                let _ = std::fs::remove_dir_all(&final_dir);
                return Err(format!(
                    "解压后的 Python 可执行文件无法正常运行（path={}, version={other:?}）",
                    final_bin.display()
                ));
            }
        };
        let _ = std::fs::write(final_dir.join(READY_MARKER_FILE), format!("{probed_ver}\n"));

        tracing::info!(
            version = %probed_ver,
            path = %final_bin.display(),
            "Managed Python 3 runtime installed successfully"
        );

        Ok(ResolvedRuntimeBinary {
            path: final_bin,
            version: Some(probed_ver),
            source: RuntimeSource::Managed,
        })
    }

    // -------------------------------------------------------------------------
    // Codex CLI (`@openai/codex`) & `codex-acp` (`@zed-industries/codex-acp`) provisioning
    // -------------------------------------------------------------------------

    async fn ensure_codex_blocking(
        &self,
        is_acp: bool,
        force_retry: bool,
    ) -> Result<ResolvedRuntimeBinary, String> {
        let key = if is_acp { "codex-acp" } else { "codex" };
        if let Some(bin) = self.probe_codex_local(is_acp) {
            return Ok(bin);
        }

        if !self.auto_download_enabled() {
            return Err(format!(
                "当前已禁用自动下载（ASTMORA_RUNTIME_AUTO_DOWNLOAD=0），无法托管安装 {key}"
            ));
        }

        if force_retry {
            self.set_last_error(key, None).await;
        }

        let label = if is_acp { "Codex ACP" } else { "Codex CLI" };
        let initial = RuntimeProvisionProgress {
            state: "preparing".to_owned(),
            phase: "resolving".to_owned(),
            runtime: key.to_owned(),
            version: "latest".to_owned(),
            downloaded_bytes: None,
            total_bytes: None,
            percent: Some(0),
            message: format!("正在获取 {label} 最新版本信息…"),
            error: None,
        };
        let (rx, _) = self
            .spawn_single_flight(key, initial, move |mgr, tx| async move {
                mgr.download_and_install_codex(is_acp, &tx).await
            })
            .await;
        wait_for_provision_result(rx, None).await
    }

    async fn download_and_install_codex(
        &self,
        is_acp: bool,
        tx: &watch::Sender<ProvisionTaskState>,
    ) -> Result<ResolvedRuntimeBinary, String> {
        let key = if is_acp { "codex-acp" } else { "codex" };
        let label = if is_acp { "Codex ACP" } else { "Codex CLI" };
        let plat = platform_codex_spec()?;
        let acp_root = self.runtimes_dir.join("acp").join(key);
        std::fs::create_dir_all(&acp_root)
            .map_err(|e| format!("创建托管 {label} 目录失败 ({}): {e}", acp_root.display()))?;

        let registries = self.npm_registries();
        if registries.is_empty() {
            return Err("未配置有效的 npm 镜像源".to_owned());
        }

        let pinned_ver = std::env::var(if is_acp {
            "ASTMORA_MANAGED_CODEX_ACP_VERSION"
        } else {
            "ASTMORA_MANAGED_CODEX_VERSION"
        })
        .ok()
        .map(|s| s.trim().trim_start_matches('v').to_owned())
        .filter(|s| !s.is_empty());

        let mut last_err = String::new();
        for (idx, reg) in registries.iter().enumerate() {
            let reg_clean = reg.trim_end_matches('/');
            tracing::info!(
                registry = reg_clean,
                runtime = key,
                npm_platform = plat.npm_suffix,
                "Provisioning managed Codex binary"
            );

            self.publish_progress(
                tx,
                RuntimeProvisionProgress {
                    state: "preparing".to_owned(),
                    phase: "resolving".to_owned(),
                    runtime: key.to_owned(),
                    version: pinned_ver.clone().unwrap_or_else(|| "latest".to_owned()),
                    downloaded_bytes: None,
                    total_bytes: None,
                    percent: Some(2),
                    message: format!(
                        "正在查询 {label} 安装包（源 {}/{}）…",
                        idx + 1,
                        registries.len()
                    ),
                    error: None,
                },
                true,
            );

            match self
                .try_download_and_extract_codex(
                    reg_clean,
                    is_acp,
                    &plat,
                    pinned_ver.as_deref(),
                    &acp_root,
                    tx,
                )
                .await
            {
                Ok(bin) => return Ok(bin),
                Err(err) => {
                    tracing::warn!(
                        registry = reg_clean,
                        runtime = key,
                        error = %err,
                        "Managed Codex install failed on registry; trying next if available"
                    );
                    last_err = err;
                }
            }
        }

        Err(format!(
            "托管安装 {label} 失败：{last_err}。请检查网络后重试。"
        ))
    }

    async fn try_download_and_extract_codex(
        &self,
        registry: &str,
        is_acp: bool,
        plat: &CodexPlatformSpec,
        pinned_ver: Option<&str>,
        acp_root: &Path,
        tx: &watch::Sender<ProvisionTaskState>,
    ) -> Result<ResolvedRuntimeBinary, String> {
        let key = if is_acp { "codex-acp" } else { "codex" };
        let label = if is_acp { "Codex ACP" } else { "Codex CLI" };

        // 1. Resolve tarball URL + version + integrity from lightweight registry version JSON.
        let (version, tarball_url, integrity, shasum) = if is_acp {
            let pkg = format!("@zed-industries/codex-acp-{}", plat.npm_suffix);
            let ver_tag = pinned_ver.unwrap_or("latest");
            let meta_url = format!("{registry}/{pkg}/{ver_tag}");
            let meta: Value = self.fetch_json(&meta_url).await?;
            parse_npm_dist_meta(&meta)?
        } else {
            let ver = match pinned_ver {
                Some(v) => v.to_owned(),
                None => {
                    let latest_url = format!("{registry}/@openai/codex/latest");
                    let latest_meta: Value = self.fetch_json(&latest_url).await?;
                    latest_meta
                        .get("version")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| "无法从镜像源解析 @openai/codex 最新版本号".to_owned())?
                        .to_owned()
                }
            };
            let sub_ver = format!("{ver}-{}", plat.npm_suffix);
            let meta_url = format!("{registry}/@openai/codex/{sub_ver}");
            let meta: Value = self.fetch_json(&meta_url).await?;
            let (_, tarball, integrity, shasum) = parse_npm_dist_meta(&meta)?;
            (ver, tarball, integrity, shasum)
        };

        // 2. Stream download + compute SHA-512 / SHA-1 on the fly.
        let tmp_archive = acp_root.join(format!(".download-{}.part", uuid::Uuid::new_v4()));
        let cleanup_archive = TempPathGuard(tmp_archive.clone());
        let (downloaded, total_bytes, digest) = self
            .stream_download_with_digests(&tarball_url, &tmp_archive, key, label, &version, tx)
            .await?;

        // 3. Cryptographic integrity verification (`sha512-...` preferred, fallback `shasum` SHA-1).
        self.publish_progress(
            tx,
            RuntimeProvisionProgress {
                state: "preparing".to_owned(),
                phase: "verifying".to_owned(),
                runtime: key.to_owned(),
                version: version.clone(),
                downloaded_bytes: Some(downloaded),
                total_bytes,
                percent: Some(92),
                message: format!("正在校验 {label} v{version} 完整性…"),
                error: None,
            },
            true,
        );
        verify_npm_integrity(integrity.as_deref(), shasum.as_deref(), &digest)?;

        // 4. Extract confined subtree into stage dir.
        self.publish_progress(
            tx,
            RuntimeProvisionProgress {
                state: "preparing".to_owned(),
                phase: "extracting".to_owned(),
                runtime: key.to_owned(),
                version: version.clone(),
                downloaded_bytes: Some(downloaded),
                total_bytes,
                percent: Some(96),
                message: format!("正在解压并校验 {label} v{version}…"),
                error: None,
            },
            true,
        );

        let stage_dir = acp_root.join(format!(".stage-v{version}-{}", uuid::Uuid::new_v4()));
        let cleanup_stage = TempPathGuard(stage_dir.clone());
        std::fs::create_dir_all(&stage_dir)
            .map_err(|e| format!("创建 {label} 解压临时目录失败: {e}"))?;

        let strip_prefix = if is_acp {
            "package/".to_owned()
        } else {
            format!("package/vendor/{}/", plat.codex_vendor_triple)
        };
        let archive_path = tmp_archive.clone();
        let stage_dir_clone = stage_dir.clone();
        tokio::task::spawn_blocking(move || {
            extract_tar_gz_subtree(&archive_path, &stage_dir_clone, &strip_prefix)
        })
        .await
        .map_err(|e| format!("{label} 解压任务异常中断: {e}"))??;

        let final_dir = acp_root.join(format!("v{version}"));
        let stage_dir_for_pub = stage_dir.clone();
        let final_dir_for_pub = final_dir.clone();
        tokio::task::spawn_blocking(move || {
            publish_staged_runtime_dir(&stage_dir_for_pub, &final_dir_for_pub, None, None)
        })
        .await
        .map_err(|e| format!("安装 {label} 任务异常中断: {e}"))??;
        std::mem::forget(cleanup_stage);
        drop(cleanup_archive);

        let final_bin = codex_binary_in_dir(&final_dir, is_acp);
        if !final_bin.is_file() {
            let _ = std::fs::remove_dir_all(&final_dir);
            return Err(format!(
                "解压后未找到 {label} 可执行文件 ({})",
                final_bin.display()
            ));
        }
        #[cfg(unix)]
        set_executable_mode(&final_bin)?;

        if let Ok(mut cache) = self.version_cache.lock() {
            cache.remove(&final_bin);
        }
        let probed_ver = self
            .probe_binary_version(&final_bin)
            .or_else(|| SemVer::parse(&version));
        if probed_ver.is_none() {
            let _ = std::fs::remove_dir_all(&final_dir);
            return Err(format!(
                "解压后的 {label} 无法正常运行 ({})",
                final_bin.display()
            ));
        }
        let _ = std::fs::write(
            final_dir.join(READY_MARKER_FILE),
            format!("{}\n", probed_ver.map(|v| v.to_string()).unwrap_or(version)),
        );

        tracing::info!(
            runtime = key,
            version = ?probed_ver,
            path = %final_bin.display(),
            "Managed Codex binary installed successfully"
        );

        Ok(ResolvedRuntimeBinary {
            path: final_bin,
            version: probed_ver,
            source: RuntimeSource::Managed,
        })
    }

    // -------------------------------------------------------------------------
    // Shared single-flight download + HTTP helpers
    // -------------------------------------------------------------------------

    async fn spawn_single_flight<F, Fut>(
        &self,
        key: &str,
        initial: RuntimeProvisionProgress,
        worker: F,
    ) -> (watch::Receiver<ProvisionTaskState>, RuntimeProvisionProgress)
    where
        F: FnOnce(ManagedRuntimeManager, watch::Sender<ProvisionTaskState>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<ResolvedRuntimeBinary, String>> + Send + 'static,
    {
        let mut guard = self.provisions.lock().await;
        if let Some(existing) = guard.get(key) {
            if let ProvisionTaskState::InProgress(progress) = existing.rx.borrow().clone() {
                return (existing.rx.clone(), progress);
            }
        }

        let (tx, rx) = watch::channel(ProvisionTaskState::InProgress(initial.clone()));
        guard.insert(key.to_owned(), ActiveProvision { rx: rx.clone() });
        drop(guard);

        let key_owned = key.to_owned();
        let mgr = self.clone();
        mgr.events.publish(
            "plugin.runtime_changed",
            "__runtime__",
            json!({
                "runtime": key_owned,
                "state": "preparing",
                "version": initial.version,
                "percent": 0,
                "message": initial.message,
            }),
        );
        tokio::spawn(async move {
            let outcome = worker(mgr.clone(), tx.clone()).await;
            match outcome {
                Ok(bin) => {
                    mgr.set_last_error(&key_owned, None).await;
                    let ver_str = bin
                        .version
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "ready".to_owned());
                    let _ = tx.send(ProvisionTaskState::Succeeded(bin.clone()));
                    mgr.events.publish(
                        "plugin.runtime_changed",
                        "__runtime__",
                        json!({
                            "runtime": key_owned,
                            "state": "ready",
                            "version": ver_str,
                            "path": bin.path.display().to_string(),
                            "message": format!("{key_owned} 运行时 (v{ver_str}) 准备完成"),
                        }),
                    );
                }
                Err(err) => {
                    mgr.set_last_error(&key_owned, Some(err.clone())).await;
                    let _ = tx.send(ProvisionTaskState::Failed(err.clone()));
                    mgr.events.publish(
                        "plugin.runtime_changed",
                        "__runtime__",
                        json!({
                            "runtime": key_owned,
                            "state": "error",
                            "error": err,
                        }),
                    );
                }
            }
            let mut slot = mgr.provisions.lock().await;
            slot.remove(&key_owned);
        });

        (rx, initial)
    }

    async fn fetch_json(&self, url: &str) -> Result<Value, String> {
        let resp = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| format!("请求元数据失败 ({url}): {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("请求元数据失败 (HTTP {})", resp.status().as_u16()));
        }
        resp.json::<Value>()
            .await
            .map_err(|e| format!("解析 JSON 元数据失败: {e}"))
    }

    async fn fetch_expected_sha256(&self, shasums_url: &str, filename: &str) -> Result<String, String> {
        let shasums_resp = self
            .http
            .get(shasums_url)
            .send()
            .await
            .map_err(|e| format!("获取校验清单失败: {e}"))?;
        if !shasums_resp.status().is_success() {
            return Err(format!(
                "获取校验清单失败 (HTTP {})",
                shasums_resp.status().as_u16()
            ));
        }
        let shasums_text = shasums_resp
            .text()
            .await
            .map_err(|e| format!("读取校验清单失败: {e}"))?;
        parse_shasums256(&shasums_text, filename).ok_or_else(|| {
            format!("校验清单中未找到目标包 `{filename}` 的 SHA-256")
        })
    }

    async fn stream_download_with_digests(
        &self,
        archive_url: &str,
        dest_file: &Path,
        runtime_key: &str,
        display_label: &str,
        version: &str,
        tx: &watch::Sender<ProvisionTaskState>,
    ) -> Result<(u64, Option<u64>, ArchiveDigests), String> {
        let resp = self
            .http
            .get(archive_url)
            .send()
            .await
            .map_err(|e| format!("下载 {display_label} 压缩包失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "下载 {display_label} 压缩包失败 (HTTP {})",
                resp.status().as_u16()
            ));
        }
        let total_bytes = resp.content_length();
        if let Some(len) = total_bytes {
            if len > MAX_ARCHIVE_BYTES {
                return Err(format!("{display_label} 压缩包体积异常 ({len} 字节)"));
            }
        }

        let mut out_file = File::create(dest_file)
            .map_err(|e| format!("创建临时下载文件失败: {e}"))?;
        let mut sha256 = Sha256::new();
        let mut sha512 = Sha512::new();
        let mut sha1 = Sha1::new();
        let mut downloaded: u64 = 0;
        let mut last_broadcast = Instant::now() - PROGRESS_BROADCAST_INTERVAL;

        let mut stream = resp.bytes_stream();
        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.map_err(|e| format!("读取下载流失败: {e}"))?;
            downloaded = downloaded.saturating_add(chunk.len() as u64);
            if downloaded > MAX_ARCHIVE_BYTES {
                return Err("下载内容超过体积安全上限".to_owned());
            }
            out_file
                .write_all(&chunk)
                .map_err(|e| format!("写入下载缓存失败: {e}"))?;
            sha256.update(&chunk);
            sha512.update(&chunk);
            sha1.update(&chunk);

            if last_broadcast.elapsed() >= PROGRESS_BROADCAST_INTERVAL {
                last_broadcast = Instant::now();
                let pct = total_bytes
                    .filter(|&t| t > 0)
                    .map(|t| ((downloaded.saturating_mul(90)) / t).min(90) as u8);
                let mb_done = downloaded as f64 / (1024.0 * 1024.0);
                let msg = match total_bytes {
                    Some(t) if t > 0 => {
                        let mb_total = t as f64 / (1024.0 * 1024.0);
                        format!(
                            "正在准备 {display_label} (v{version})… {mb_done:.1} / {mb_total:.1} MB"
                        )
                    }
                    _ => format!("正在准备 {display_label} (v{version})… {mb_done:.1} MB"),
                };
                self.publish_progress(
                    tx,
                    RuntimeProvisionProgress {
                        state: "preparing".to_owned(),
                        phase: "downloading".to_owned(),
                        runtime: runtime_key.to_owned(),
                        version: version.to_owned(),
                        downloaded_bytes: Some(downloaded),
                        total_bytes,
                        percent: pct,
                        message: msg,
                        error: None,
                    },
                    false,
                );
            }
        }
        out_file
            .flush()
            .map_err(|e| format!("刷新下载缓存失败: {e}"))?;
        drop(out_file);

        let digests = ArchiveDigests {
            sha256_hex: hex_lower(&sha256.finalize()),
            sha512_b64: base64::engine::general_purpose::STANDARD.encode(sha512.finalize()),
            sha1_hex: hex_lower(&sha1.finalize()),
        };
        Ok((downloaded, total_bytes, digests))
    }

    fn publish_progress(
        &self,
        tx: &watch::Sender<ProvisionTaskState>,
        progress: RuntimeProvisionProgress,
        emit_sse: bool,
    ) {
        let _ = tx.send(ProvisionTaskState::InProgress(progress.clone()));
        if emit_sse || progress.percent.is_some() {
            self.events.publish(
                "plugin.runtime_progress",
                "__runtime__",
                json!({
                    "runtime": progress.runtime,
                    "state": progress.state,
                    "phase": progress.phase,
                    "version": progress.version,
                    "percent": progress.percent,
                    "downloaded_bytes": progress.downloaded_bytes,
                    "total_bytes": progress.total_bytes,
                    "message": progress.message,
                }),
            );
        }
    }

    // -------------------------------------------------------------------------
    // Local discovery probes
    // -------------------------------------------------------------------------

    fn probe_node_local(&self) -> LocalNodeProbe {
        let mut best_legacy: Option<ResolvedRuntimeBinary> = None;

        for candidate in self.managed_node_candidates() {
            if let Some(ver) = self.probe_binary_version(&candidate) {
                let bin = ResolvedRuntimeBinary {
                    path: candidate,
                    version: Some(ver),
                    source: RuntimeSource::Managed,
                };
                if ver >= MIN_NODE_VERSION {
                    return LocalNodeProbe::Satisfied(bin);
                }
                if ver >= MIN_LEGACY_NODE_VERSION
                    && best_legacy
                        .as_ref()
                        .and_then(|b| b.version)
                        .is_none_or(|prev| ver > prev)
                {
                    best_legacy = Some(bin);
                }
            }
        }

        for candidate in self.bundled_node_candidates() {
            if let Some(ver) = self.probe_binary_version(&candidate) {
                let bin = ResolvedRuntimeBinary {
                    path: candidate,
                    version: Some(ver),
                    source: RuntimeSource::Bundled,
                };
                if ver >= MIN_NODE_VERSION {
                    return LocalNodeProbe::Satisfied(bin);
                }
                if ver >= MIN_LEGACY_NODE_VERSION
                    && best_legacy
                        .as_ref()
                        .and_then(|b| b.version)
                        .is_none_or(|prev| ver > prev)
                {
                    best_legacy = Some(bin);
                }
            }
        }

        if self.prefer_managed_runtime() {
            return match best_legacy {
                Some(bin) => LocalNodeProbe::LegacyFallback(bin),
                None => LocalNodeProbe::Missing,
            };
        }

        for candidate in collect_system_node_candidates() {
            if let Some(ver) = self.probe_binary_version(&candidate) {
                if ver >= MIN_NODE_VERSION {
                    return LocalNodeProbe::Satisfied(ResolvedRuntimeBinary {
                        path: candidate,
                        version: Some(ver),
                        source: RuntimeSource::System,
                    });
                }
                if ver >= MIN_LEGACY_NODE_VERSION
                    && best_legacy
                        .as_ref()
                        .and_then(|b| b.version)
                        .is_none_or(|prev| ver > prev)
                {
                    best_legacy = Some(ResolvedRuntimeBinary {
                        path: candidate,
                        version: Some(ver),
                        source: RuntimeSource::SystemLegacy,
                    });
                }
            }
        }

        match best_legacy {
            Some(bin) => LocalNodeProbe::LegacyFallback(bin),
            None => LocalNodeProbe::Missing,
        }
    }

    fn probe_python_local(&self) -> Option<ResolvedRuntimeBinary> {
        for cand in self.managed_python_candidates() {
            if let Some(ver) = self.probe_binary_version(&cand) {
                if ver >= MIN_PYTHON_VERSION {
                    return Some(ResolvedRuntimeBinary {
                        path: cand,
                        version: Some(ver),
                        source: RuntimeSource::Managed,
                    });
                }
            }
        }

        if self.prefer_managed_runtime() {
            return None;
        }

        for cand in collect_system_python_candidates() {
            if let Some(ver) = self.probe_binary_version(&cand) {
                if ver >= MIN_PYTHON_VERSION {
                    return Some(ResolvedRuntimeBinary {
                        path: cand,
                        version: Some(ver),
                        source: RuntimeSource::System,
                    });
                }
            }
        }

        None
    }

    fn probe_codex_local(&self, is_acp: bool) -> Option<ResolvedRuntimeBinary> {
        let managed = self.managed_codex_candidates(is_acp).into_iter().find_map(|p| {
            let ver = self.probe_binary_version(&p).or_else(|| {
                p.parent()
                    .and_then(Path::parent)
                    .and_then(Path::file_name)
                    .and_then(|n| SemVer::parse(&n.to_string_lossy()))
            });
            Some(ResolvedRuntimeBinary {
                path: p,
                version: ver,
                source: RuntimeSource::Managed,
            })
        });

        if self.prefer_managed_runtime() {
            return managed;
        }

        // System-installed Codex / codex-acp takes precedence by default so we never hijack
        // a user's own installation; fall back to Astmora-managed binary when absent.
        if let Some(sys_path) = find_system_codex_binary(is_acp) {
            let ver = self.probe_binary_version(&sys_path);
            return Some(ResolvedRuntimeBinary {
                path: sys_path,
                version: ver,
                source: RuntimeSource::System,
            });
        }

        managed
    }

    fn managed_node_candidates(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let node_root = self.runtimes_dir.join("node");
        let target_ver = self.target_node_version();
        let preferred = node_binary_in_dir(&node_root.join(format!("v{target_ver}")));
        if preferred.is_file() {
            out.push(preferred);
        }
        let mut others: Vec<(SemVer, PathBuf)> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&node_root) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let bin = node_binary_in_dir(&entry.path());
                if bin.is_file() && !out.contains(&bin) {
                    if let Some(ver) = SemVer::parse(&name) {
                        others.push((ver, bin));
                    }
                }
            }
        }
        others.sort_by(|a, b| b.0.cmp(&a.0));
        out.extend(others.into_iter().map(|(_, p)| p));
        out
    }

    fn managed_python_candidates(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let py_root = self.runtimes_dir.join("python");
        let (target_ver, _) = self.target_python_version_and_tag();
        let pref_dir = py_root.join(format!("v{target_ver}"));
        let pref_bin = python_binary_in_dir(&pref_dir);
        if pref_dir.join(READY_MARKER_FILE).is_file() && pref_bin.is_file() {
            out.push(pref_bin);
        }
        let mut others: Vec<(SemVer, PathBuf)> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&py_root) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let dir = entry.path();
                let bin = python_binary_in_dir(&dir);
                if dir.join(READY_MARKER_FILE).is_file() && bin.is_file() && !out.contains(&bin) {
                    if let Some(ver) = SemVer::parse(&name) {
                        others.push((ver, bin));
                    }
                }
            }
        }
        others.sort_by(|a, b| b.0.cmp(&a.0));
        out.extend(others.into_iter().map(|(_, p)| p));
        out
    }

    fn managed_codex_candidates(&self, is_acp: bool) -> Vec<PathBuf> {
        let key = if is_acp { "codex-acp" } else { "codex" };
        let root = self.runtimes_dir.join("acp").join(key);
        let mut found: Vec<(SemVer, PathBuf)> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&root) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                let dir = entry.path();
                let bin = codex_binary_in_dir(&dir, is_acp);
                if dir.join(READY_MARKER_FILE).is_file() && bin.is_file() {
                    let ver = SemVer::parse(&name).unwrap_or(SemVer::new(0, 0, 0));
                    found.push((ver, bin));
                }
            }
        }
        found.sort_by(|a, b| b.0.cmp(&a.0));
        found.into_iter().map(|(_, p)| p).collect()
    }

    fn bundled_node_candidates(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(exe_dir) = exe.parent() {
                for base in [
                    exe_dir.join("runtimes").join("node"),
                    exe_dir
                        .join("..")
                        .join("Resources")
                        .join("runtimes")
                        .join("node"),
                ] {
                    let direct = node_binary_in_dir(&base);
                    if direct.is_file() {
                        out.push(direct);
                    }
                    if let Ok(entries) = std::fs::read_dir(&base) {
                        for entry in entries.flatten() {
                            let bin = node_binary_in_dir(&entry.path());
                            if bin.is_file() && !out.contains(&bin) {
                                out.push(bin);
                            }
                        }
                    }
                }
            }
        }
        out
    }

    fn probe_binary_version(&self, path: &Path) -> Option<SemVer> {
        let meta = std::fs::metadata(path).ok()?;
        if !meta.is_file() {
            return None;
        }
        let mtime = meta.modified().ok();
        let len = meta.len();

        if let Ok(cache) = self.version_cache.lock() {
            if let Some(entry) = cache.get(path) {
                if entry.mtime == mtime && entry.len == len {
                    return entry.version;
                }
            }
        }

        let mut cmd = std::process::Command::new(path);
        cmd.arg("--version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let output = cmd.output().ok()?;
        let combined = format!(
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let parsed = if output.status.success() {
            SemVer::parse(&combined)
        } else {
            None
        };

        if let Ok(mut cache) = self.version_cache.lock() {
            cache.insert(
                path.to_path_buf(),
                VersionCacheEntry {
                    mtime,
                    len,
                    version: parsed,
                },
            );
        }
        parsed
    }
}

struct ArchiveDigests {
    sha256_hex: String,
    sha512_b64: String,
    sha1_hex: String,
}

fn format_ready_message(label: &str, bin: &ResolvedRuntimeBinary) -> String {
    let ver = bin
        .version
        .map(|v| format!(" v{v}"))
        .unwrap_or_default();
    match bin.source {
        RuntimeSource::Managed => format!("Astmora 托管 {label}{ver} 已就绪"),
        RuntimeSource::Bundled => format!("内置 {label}{ver} 已就绪"),
        _ => format!("系统 {label}{ver} 已就绪"),
    }
}

fn status_from_progress(
    name: &str,
    min_version: Option<String>,
    managed_version: Option<String>,
    auto_dl: bool,
    progress: RuntimeProvisionProgress,
) -> ManagedRuntimeStatus {
    ManagedRuntimeStatus {
        name: name.to_owned(),
        available: false,
        state: "preparing".to_owned(),
        source: Some("managed".to_owned()),
        version: Some(progress.version),
        min_version,
        managed_version,
        path: None,
        auto_download_enabled: auto_dl,
        progress_percent: progress.percent,
        downloaded_bytes: progress.downloaded_bytes,
        total_bytes: progress.total_bytes,
        message: Some(progress.message),
        error: progress.error,
    }
}

fn parse_mirror_env(env_key: &str, defaults: &[&str]) -> Vec<String> {
    if let Ok(raw) = std::env::var(env_key) {
        let parsed: Vec<String> = raw
            .split(',')
            .map(|s| s.trim().trim_end_matches('/').to_owned())
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            .collect();
        if !parsed.is_empty() {
            return parsed;
        }
    }
    defaults.iter().map(|s| (*s).to_owned()).collect()
}

fn parse_npm_dist_meta(meta: &Value) -> Result<(String, String, Option<String>, Option<String>), String> {
    let version = meta
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "npm 元数据缺少 version 字段".to_owned())?
        .to_owned();
    let dist = meta
        .get("dist")
        .ok_or_else(|| "npm 元数据缺少 dist 字段".to_owned())?;
    let tarball = dist
        .get("tarball")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .ok_or_else(|| "npm 元数据缺少有效 dist.tarball 下载地址".to_owned())?
        .to_owned();
    let integrity = dist
        .get("integrity")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let shasum = dist
        .get("shasum")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    Ok((version, tarball, integrity, shasum))
}

fn verify_npm_integrity(
    integrity: Option<&str>,
    shasum: Option<&str>,
    digest: &ArchiveDigests,
) -> Result<(), String> {
    if let Some(raw) = integrity {
        if let Some(expected_b64) = raw.strip_prefix("sha512-") {
            if digest.sha512_b64 == expected_b64.trim() {
                return Ok(());
            }
            return Err("压缩包 SHA-512 完整性校验失败".to_owned());
        }
    }
    if let Some(expected_sha1) = shasum {
        if digest.sha1_hex.eq_ignore_ascii_case(expected_sha1.trim()) {
            return Ok(());
        }
        return Err(format!(
            "压缩包 SHA-1 校验失败（期望 {expected_sha1}，实际 {}）",
            digest.sha1_hex
        ));
    }
    Err("镜像源元数据缺少 integrity/shasum 校验字段，已拒绝安装".to_owned())
}

#[cfg(unix)]
fn set_executable_mode(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(path)
        .map_err(|e| format!("读取文件权限失败 ({}): {e}", path.display()))?
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms)
        .map_err(|e| format!("设置可执行权限失败 ({}): {e}", path.display()))
}

async fn wait_for_provision_result(
    mut rx: watch::Receiver<ProvisionTaskState>,
    legacy_fallback: Option<ResolvedRuntimeBinary>,
) -> Result<ResolvedRuntimeBinary, String> {
    loop {
        let state = rx.borrow().clone();
        match state {
            ProvisionTaskState::Succeeded(bin) => return Ok(bin),
            ProvisionTaskState::Failed(err) => {
                if let Some(fallback) = legacy_fallback {
                    tracing::warn!(
                        error = %err,
                        fallback_path = %fallback.path.display(),
                        fallback_version = ?fallback.version,
                        "Managed runtime provisioning failed; falling back to legacy system binary"
                    );
                    return Ok(fallback);
                }
                return Err(err);
            }
            ProvisionTaskState::InProgress(_) => {
                if rx.changed().await.is_err() {
                    if let Some(fallback) = legacy_fallback {
                        return Ok(fallback);
                    }
                    return Err("托管运行时下载任务意外终止".to_owned());
                }
            }
        }
    }
}

struct TempPathGuard(PathBuf);

impl Drop for TempPathGuard {
    fn drop(&mut self) {
        if self.0.is_dir() {
            let _ = std::fs::remove_dir_all(&self.0);
        } else if self.0.exists() {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

/// Publishes a staged managed runtime directory into `final_dir` with retry backoff for Windows
/// antivirus (`os error 5` / `32`). When `staged_bin`/`final_bin` are provided (single-binary
/// installs like Node.js), also supports a clean file-level copy fallback if directory rename is
/// blocked.
fn publish_staged_runtime_dir(
    stage_dir: &Path,
    final_dir: &Path,
    staged_bin: Option<&Path>,
    final_bin: Option<&Path>,
) -> Result<bool, String> {
    let delays_ms: &[u64] = &[0, 150, 300, 500, 750, 1000, 1250];
    let mut last_err: Option<io::Error> = None;

    for &delay in delays_ms {
        if delay > 0 {
            std::thread::sleep(Duration::from_millis(delay));
        }
        if final_dir.exists() {
            let _ = std::fs::remove_dir_all(final_dir);
        }
        match std::fs::rename(stage_dir, final_dir) {
            Ok(()) => return Ok(true),
            Err(e) => {
                let retryable = e.kind() == io::ErrorKind::PermissionDenied
                    || matches!(e.raw_os_error(), Some(5) | Some(32));
                last_err = Some(e);
                if !retryable {
                    break;
                }
            }
        }
    }

    if let (Some(src_bin), Some(dst_bin)) = (staged_bin, final_bin) {
        if let Some(parent) = dst_bin.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建目标运行时目录失败: {e}"))?;
        }
        let tmp_final_bin = dst_bin.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
        if let Err(copy_err) = std::fs::copy(src_bin, &tmp_final_bin) {
            let _ = std::fs::remove_file(&tmp_final_bin);
            let orig = last_err
                .map(|e| e.to_string())
                .unwrap_or_else(|| copy_err.to_string());
            return Err(format!("安装托管运行时到目标目录失败: {orig}"));
        }
        #[cfg(unix)]
        let _ = set_executable_mode(&tmp_final_bin);
        if dst_bin.exists() {
            let _ = std::fs::remove_file(dst_bin);
        }
        std::fs::rename(&tmp_final_bin, dst_bin).map_err(|e| {
            let _ = std::fs::remove_file(&tmp_final_bin);
            format!("落盘托管运行时可执行文件失败: {e}")
        })?;
        return Ok(false);
    }

    let orig = last_err
        .map(|e| e.to_string())
        .unwrap_or_else(|| "未知 IO 错误".to_owned());
    Err(format!("安装托管运行时到目标目录失败: {orig}"))
}

// -----------------------------------------------------------------------------
// Platform artifact specs
// -----------------------------------------------------------------------------

struct NodeArtifactSpec {
    filename: String,
    is_zip: bool,
}

fn platform_node_artifact(version: &str) -> Result<NodeArtifactSpec, String> {
    let (node_os, is_zip) = match std::env::consts::OS {
        "linux" => ("linux", false),
        "macos" => ("darwin", false),
        "windows" => ("win", true),
        other => {
            return Err(format!(
                "当前操作系统 `{other}` 暂不支持自动下载托管 Node.js，请手动安装 Node.js >= v{MIN_NODE_VERSION}"
            ))
        }
    };
    let node_arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => {
            return Err(format!(
                "当前 CPU 架构 `{other}` 暂不支持自动下载托管 Node.js，请手动安装 Node.js >= v{MIN_NODE_VERSION}"
            ))
        }
    };
    let ext = if is_zip { "zip" } else { "tar.gz" };
    Ok(NodeArtifactSpec {
        filename: format!("node-v{version}-{node_os}-{node_arch}.{ext}"),
        is_zip,
    })
}

fn platform_python_artifact_filename(version: &str, tag: &str) -> Result<String, String> {
    let triple = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        (os, arch) => {
            return Err(format!(
                "当前平台 `{os}/{arch}` 暂不支持自动下载托管 Python，请手动安装 Python 3"
            ))
        }
    };
    Ok(format!(
        "cpython-{version}+{tag}-{triple}-install_only_stripped.tar.gz"
    ))
}

struct CodexPlatformSpec {
    npm_suffix: &'static str,
    codex_vendor_triple: &'static str,
}

fn platform_codex_spec() -> Result<CodexPlatformSpec, String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Ok(CodexPlatformSpec {
            npm_suffix: "linux-x64",
            codex_vendor_triple: "x86_64-unknown-linux-musl",
        }),
        ("linux", "aarch64") => Ok(CodexPlatformSpec {
            npm_suffix: "linux-arm64",
            codex_vendor_triple: "aarch64-unknown-linux-musl",
        }),
        ("macos", "aarch64") => Ok(CodexPlatformSpec {
            npm_suffix: "darwin-arm64",
            codex_vendor_triple: "aarch64-apple-darwin",
        }),
        ("macos", "x86_64") => Ok(CodexPlatformSpec {
            npm_suffix: "darwin-x64",
            codex_vendor_triple: "x86_64-apple-darwin",
        }),
        ("windows", "x86_64") => Ok(CodexPlatformSpec {
            npm_suffix: "win32-x64",
            codex_vendor_triple: "x86_64-pc-windows-msvc",
        }),
        ("windows", "aarch64") => Ok(CodexPlatformSpec {
            npm_suffix: "win32-arm64",
            codex_vendor_triple: "aarch64-pc-windows-msvc",
        }),
        (os, arch) => Err(format!("当前平台 `{os}/{arch}` 暂不支持托管安装 Codex")),
    }
}

fn node_binary_in_dir(dir: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let win = dir.join("node.exe");
        if win.is_file() {
            return win;
        }
        dir.join("bin").join("node.exe")
    }
    #[cfg(not(windows))]
    {
        let unix = dir.join("bin").join("node");
        if unix.is_file() {
            return unix;
        }
        dir.join("node")
    }
}

fn python_binary_in_dir(dir: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let win = dir.join("python.exe");
        if win.is_file() {
            return win;
        }
        dir.join("bin").join("python.exe")
    }
    #[cfg(not(windows))]
    {
        let unix = dir.join("bin").join("python3");
        if unix.is_file() {
            return unix;
        }
        dir.join("python3")
    }
}

fn codex_binary_in_dir(dir: &Path, is_acp: bool) -> PathBuf {
    let base = if is_acp { "codex-acp" } else { "codex" };
    #[cfg(windows)]
    {
        let exe = format!("{base}.exe");
        let in_bin = dir.join("bin").join(&exe);
        if in_bin.is_file() {
            return in_bin;
        }
        dir.join(exe)
    }
    #[cfg(not(windows))]
    {
        let in_bin = dir.join("bin").join(base);
        if in_bin.is_file() {
            return in_bin;
        }
        dir.join(base)
    }
}

fn find_system_codex_binary(is_acp: bool) -> Option<PathBuf> {
    let env_key = if is_acp {
        "ASTMORA_ACP_CODEX_BIN"
    } else {
        "ASTMORA_CODEX_BIN"
    };
    if let Ok(raw) = std::env::var(env_key) {
        let p = PathBuf::from(raw.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    let bin_name = if is_acp { "codex-acp" } else { "codex" };
    let mut dirs = Vec::new();
    if let Some(path_var) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path_var));
    }
    if let Some(home) = home_dir() {
        dirs.push(home.join(".local").join("bin"));
        dirs.push(home.join(".cargo").join("bin"));
        #[cfg(windows)]
        {
            dirs.push(home.join("AppData").join("Roaming").join("npm"));
            dirs.push(home.join("AppData").join("Local").join("pnpm"));
            dirs.push(home.join("scoop").join("shims"));
            dirs.push(home.join(".volta").join("bin"));
            dirs.push(home.join(".bun").join("bin"));
        }
    }
    #[cfg(unix)]
    {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.push(PathBuf::from("/usr/bin"));
    }

    for dir in dirs {
        #[cfg(windows)]
        {
            for ext in [".exe", ".cmd", ".bat"] {
                let c = dir.join(format!("{bin_name}{ext}"));
                if c.is_file() {
                    return Some(c);
                }
            }
        }
        #[cfg(not(windows))]
        {
            let c = dir.join(bin_name);
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
}

fn push_unique_file(out: &mut Vec<PathBuf>, path: PathBuf) {
    if path.is_file() && !out.contains(&path) {
        out.push(path);
    }
}

fn collect_system_node_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let exe_name = if cfg!(windows) { "node.exe" } else { "node" };

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            push_unique_file(&mut out, dir.join(exe_name));
        }
    }

    #[cfg(unix)]
    {
        for dir in [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/usr/bin",
            "/opt/local/bin",
        ] {
            push_unique_file(&mut out, PathBuf::from(dir).join("node"));
        }
        if let Some(home) = home_dir() {
            for rel in [
                ".volta/bin/node",
                ".fnm/current/bin/node",
                ".fnm/aliases/default/bin/node",
                ".local/share/fnm/aliases/default/bin/node",
                ".asdf/shims/node",
                ".mise/shims/node",
                ".local/share/mise/shims/node",
                ".local/bin/node",
            ] {
                push_unique_file(&mut out, home.join(rel));
            }
            let nvm_root = home.join(".nvm").join("versions").join("node");
            if let Ok(entries) = std::fs::read_dir(&nvm_root) {
                let mut nvm_bins: Vec<(SemVer, PathBuf)> = entries
                    .flatten()
                    .filter_map(|e| {
                        let ver = SemVer::parse(&e.file_name().to_string_lossy())?;
                        let bin = e.path().join("bin").join("node");
                        bin.is_file().then_some((ver, bin))
                    })
                    .collect();
                nvm_bins.sort_by(|a, b| b.0.cmp(&a.0));
                for (_, bin) in nvm_bins {
                    push_unique_file(&mut out, bin);
                }
            }
        }
    }

    #[cfg(windows)]
    {
        for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(base) = std::env::var_os(env_key) {
                push_unique_file(&mut out, PathBuf::from(base).join("nodejs").join("node.exe"));
            }
        }
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            let base = PathBuf::from(local_app_data);
            push_unique_file(
                &mut out,
                base.join("Programs").join("nodejs").join("node.exe"),
            );
        }
        if let Some(app_data) = std::env::var_os("APPDATA") {
            let nvm_dir = PathBuf::from(app_data).join("nvm");
            if let Ok(entries) = std::fs::read_dir(&nvm_dir) {
                let mut nvm_bins: Vec<(SemVer, PathBuf)> = entries
                    .flatten()
                    .filter_map(|e| {
                        let ver = SemVer::parse(&e.file_name().to_string_lossy())?;
                        let bin = e.path().join("node.exe");
                        bin.is_file().then_some((ver, bin))
                    })
                    .collect();
                nvm_bins.sort_by(|a, b| b.0.cmp(&a.0));
                for (_, bin) in nvm_bins {
                    push_unique_file(&mut out, bin);
                }
            }
        }
        if let Some(home) = home_dir() {
            push_unique_file(&mut out, home.join(".volta").join("bin").join("node.exe"));
            push_unique_file(&mut out, home.join("scoop").join("shims").join("node.exe"));
        }
    }

    out
}

fn collect_system_python_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let names: &[&str] = if cfg!(windows) {
        &["python3.exe", "python.exe"]
    } else {
        &["python3", "python"]
    };

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in names {
                push_unique_file(&mut out, dir.join(name));
            }
        }
    }

    #[cfg(unix)]
    {
        for dir in [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/usr/bin",
            "/opt/local/bin",
        ] {
            push_unique_file(&mut out, PathBuf::from(dir).join("python3"));
        }
        if let Some(home) = home_dir() {
            for rel in [".pyenv/shims/python3", ".local/bin/python3"] {
                push_unique_file(&mut out, home.join(rel));
            }
        }
    }

    #[cfg(windows)]
    {
        let mut bases = Vec::new();
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            bases.push(PathBuf::from(local_app_data).join("Programs").join("Python"));
        }
        for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(base) = std::env::var_os(env_key) {
                bases.push(PathBuf::from(base));
            }
        }
        for base in bases {
            if let Ok(entries) = std::fs::read_dir(&base) {
                let mut py_dirs: Vec<PathBuf> = entries
                    .flatten()
                    .filter(|e| {
                        e.file_name()
                            .to_string_lossy()
                            .to_ascii_lowercase()
                            .starts_with("python3")
                    })
                    .map(|e| e.path().join("python.exe"))
                    .filter(|p| p.is_file())
                    .collect();
                py_dirs.sort();
                py_dirs.reverse();
                for bin in py_dirs {
                    push_unique_file(&mut out, bin);
                }
            }
        }
    }

    out
}

// -----------------------------------------------------------------------------
// Checksums & Pure-Rust archive extractors (`.tar.gz` & `.zip`)
// -----------------------------------------------------------------------------

/// Parses an official `SHASUMS256.txt` or `SHA256SUMS` file and returns the 64-char hex digest for `filename`.
pub fn parse_shasums256(content: &str, filename: &str) -> Option<String> {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if name == filename
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn is_target_tar_node_path(raw_path: &str) -> bool {
    let norm = raw_path
        .trim()
        .trim_start_matches("./")
        .trim_start_matches('/');
    if norm.contains("..") || norm.contains('\\') {
        return false;
    }
    let parts: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    parts.len() == 3 && parts[1] == "bin" && parts[2] == "node"
}

fn is_target_zip_node_path(raw_path: &str) -> bool {
    let norm = raw_path
        .trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_owned();
    if norm.contains("..") {
        return false;
    }
    let parts: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    parts.len() == 2 && parts[1].eq_ignore_ascii_case("node.exe")
}

/// Validates and normalizes a tar relative entry path after stripping `strip_prefix`.
/// Rejects path traversal (`..`), absolute roots, backslashes, Windows drive prefixes, and control chars.
fn sanitize_tar_rel_path(raw_path: &str, strip_prefix: &str) -> Result<Option<PathBuf>, String> {
    let cleaned = raw_path.trim_start_matches("./");
    if cleaned.is_empty() || cleaned.contains('\0') || cleaned.contains('\\') {
        return Err(format!("tar 条目路径非法: `{raw_path}`"));
    }
    if cleaned.starts_with('/') {
        return Err(format!("tar 条目不允许绝对路径: `{raw_path}`"));
    }
    // Check raw components before stripping to catch `../python/...` escapes.
    for seg in cleaned.split('/') {
        if seg == ".." || (seg.len() >= 2 && seg.as_bytes()[1] == b':') {
            return Err(format!("tar 条目包含越界路径片段: `{raw_path}`"));
        }
    }
    let Some(rest) = cleaned.strip_prefix(strip_prefix) else {
        return Ok(None);
    };
    let rest = rest.trim_matches('/');
    if rest.is_empty() {
        return Ok(None);
    }
    let mut out = PathBuf::new();
    for seg in rest.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." || seg.chars().any(char::is_control) {
            return Err(format!("tar 条目包含非法片段: `{raw_path}`"));
        }
        out.push(seg);
    }
    if out.as_os_str().is_empty() {
        Ok(None)
    } else {
        Ok(Some(out))
    }
}

/// Checks whether a relative symlink target from `entry_rel` stays strictly within `dest_dir`.
fn is_confined_relative_symlink(entry_rel: &Path, target: &str) -> bool {
    if target.is_empty() || target.starts_with('/') || target.contains('\\') || target.contains('\0')
    {
        return false;
    }
    let mut stack: Vec<String> = Vec::new();
    if let Some(parent) = entry_rel.parent() {
        for comp in parent.components() {
            if let Component::Normal(s) = comp {
                stack.push(s.to_string_lossy().into_owned());
            }
        }
    }
    for seg in target.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if stack.pop().is_none() {
                return false;
            }
        } else {
            stack.push(seg.to_owned());
        }
    }
    !stack.is_empty()
}

/// Pure-Rust POSIX ustar / PAX / GNU-longname `.tar.gz` extractor that safely unpacks all files
/// under `strip_prefix` (e.g. `"python/"`, `"package/vendor/x86_64-pc-windows-msvc/"`, `"package/"`)
/// into `dest_dir` with strict path-traversal, symlink confinement, file-count, and size limits.
pub fn extract_tar_gz_subtree(
    archive_path: &Path,
    dest_dir: &Path,
    strip_prefix: &str,
) -> Result<usize, String> {
    let file = File::open(archive_path)
        .map_err(|e| format!("打开 tar.gz 压缩包失败: {e}"))?;
    let mut reader = GzDecoder::new(file);

    let mut header = [0u8; 512];
    let mut pending_pax_path: Option<String> = None;
    let mut pending_pax_link: Option<String> = None;
    let mut pending_gnu_longname: Option<String> = None;
    let mut pending_gnu_longlink: Option<String> = None;
    let mut extracted_files: usize = 0;
    let mut total_bytes: u64 = 0;

    loop {
        if !read_exact_or_eof(&mut reader, &mut header)? {
            break;
        }
        if header.iter().all(|&b| b == 0) {
            break;
        }

        let size = parse_tar_size(&header[124..136])
            .ok_or_else(|| "tar 头部文件大小字段非法".to_owned())?;
        let typeflag = header[156];
        #[cfg_attr(not(unix), allow(unused_variables))]
        let mode = parse_tar_size(&header[100..108]).unwrap_or(0o644) as u32;
        let padded_size = ((size + 511) / 512) * 512;

        if matches!(typeflag, b'x' | b'g' | b'L' | b'K') {
            if size > 1024 * 1024 {
                return Err("tar 扩展头部体积异常".to_owned());
            }
            let mut data = vec![0u8; size as usize];
            reader
                .read_exact(&mut data)
                .map_err(|e| format!("读取 tar 扩展头部失败: {e}"))?;
            skip_bytes(&mut reader, padded_size - size)?;
            match typeflag {
                b'x' => {
                    let (p, l) = parse_pax_headers(&data);
                    if p.is_some() {
                        pending_pax_path = p;
                    }
                    if l.is_some() {
                        pending_pax_link = l;
                    }
                }
                b'L' => {
                    let name = String::from_utf8_lossy(&data)
                        .trim_end_matches('\0')
                        .to_owned();
                    if !name.is_empty() {
                        pending_gnu_longname = Some(name);
                    }
                }
                b'K' => {
                    let link = String::from_utf8_lossy(&data)
                        .trim_end_matches('\0')
                        .to_owned();
                    if !link.is_empty() {
                        pending_gnu_longlink = Some(link);
                    }
                }
                _ => {}
            }
            continue;
        }

        let entry_path = if let Some(p) = pending_pax_path.take() {
            pending_gnu_longname = None;
            p
        } else if let Some(p) = pending_gnu_longname.take() {
            p
        } else {
            let name = cstr_from_slice(&header[0..100]);
            let prefix = cstr_from_slice(&header[345..500]);
            if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            }
        };

        let link_name = if let Some(l) = pending_pax_link.take() {
            pending_gnu_longlink = None;
            l
        } else if let Some(l) = pending_gnu_longlink.take() {
            l
        } else {
            cstr_from_slice(&header[157..257])
        };

        let Some(rel_path) = sanitize_tar_rel_path(&entry_path, strip_prefix)? else {
            skip_bytes(&mut reader, padded_size)?;
            continue;
        };

        let out_path = dest_dir.join(&rel_path);
        match typeflag {
            b'5' => {
                // Directory
                std::fs::create_dir_all(&out_path)
                    .map_err(|e| format!("创建目录失败 ({}): {e}", out_path.display()))?;
                skip_bytes(&mut reader, padded_size)?;
            }
            0 | b'0' => {
                // Regular file
                extracted_files += 1;
                if extracted_files > MAX_EXTRACTED_FILES {
                    return Err("压缩包文件数量超过安全上限".to_owned());
                }
                total_bytes = total_bytes.saturating_add(size);
                if size > MAX_EXTRACTED_BINARY_BYTES || total_bytes > MAX_EXTRACTED_DIR_BYTES {
                    return Err(format!(
                        "压缩包解压体积超过安全上限（单文件 {size} bytes / 累计 {total_bytes} bytes）"
                    ));
                }
                if let Some(parent) = out_path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("创建父目录失败 ({}): {e}", parent.display()))?;
                }
                if out_path.exists() {
                    let _ = std::fs::remove_file(&out_path);
                }
                let mut out = File::create(&out_path)
                    .map_err(|e| format!("创建文件失败 ({}): {e}", out_path.display()))?;
                let mut limited = (&mut reader).take(size);
                let copied = io::copy(&mut limited, &mut out)
                    .map_err(|e| format!("解压文件失败 ({}): {e}", out_path.display()))?;
                if copied != size {
                    return Err(format!("解压文件不完整: {}", out_path.display()));
                }
                out.flush()
                    .map_err(|e| format!("刷新文件失败 ({}): {e}", out_path.display()))?;
                drop(out);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let perm_bits = if mode & 0o111 != 0 { 0o755 } else { 0o644 };
                    let _ = std::fs::set_permissions(
                        &out_path,
                        std::fs::Permissions::from_mode(perm_bits),
                    );
                }
                skip_bytes(&mut reader, padded_size - size)?;
            }
            b'2' => {
                // Symlink (strictly confined inside `dest_dir`)
                skip_bytes(&mut reader, padded_size)?;
                if !is_confined_relative_symlink(&rel_path, &link_name) {
                    return Err(format!(
                        "tar 符号链接越界，已拒绝: `{entry_path}` -> `{link_name}`"
                    ));
                }
                if let Some(parent) = out_path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("创建父目录失败 ({}): {e}", parent.display()))?;
                }
                #[cfg(unix)]
                {
                    if out_path.symlink_metadata().is_ok() {
                        let _ = std::fs::remove_file(&out_path);
                    }
                    std::os::unix::fs::symlink(&link_name, &out_path).map_err(|e| {
                        format!("创建符号链接失败 ({}): {e}", out_path.display())
                    })?;
                }
            }
            b'1' => {
                // Hardlink (confined inside `dest_dir`)
                skip_bytes(&mut reader, padded_size)?;
                if let Some(target_rel) = sanitize_tar_rel_path(&link_name, strip_prefix)? {
                    let target_abs = dest_dir.join(target_rel);
                    if target_abs.is_file() {
                        if let Some(parent) = out_path.parent() {
                            std::fs::create_dir_all(parent).ok();
                        }
                        if out_path.exists() {
                            let _ = std::fs::remove_file(&out_path);
                        }
                        if std::fs::hard_link(&target_abs, &out_path).is_err() {
                            std::fs::copy(&target_abs, &out_path).map_err(|e| {
                                format!("复制硬链接目标失败 ({}): {e}", out_path.display())
                            })?;
                        }
                    }
                }
            }
            _ => {
                skip_bytes(&mut reader, padded_size)?;
            }
        }
    }

    if extracted_files == 0 {
        return Err(format!("压缩包中未找到 `{strip_prefix}` 下的任何文件"));
    }
    Ok(extracted_files)
}

/// Pure-Rust POSIX ustar / PAX / GNU-longname `.tar.gz` extractor that pulls ONLY `<root>/bin/node`.
pub fn extract_node_bin_from_tar_gz(archive_path: &Path, dest_bin: &Path) -> Result<(), String> {
    let file = File::open(archive_path)
        .map_err(|e| format!("打开 tar.gz 压缩包失败: {e}"))?;
    let mut reader = GzDecoder::new(file);

    let mut header = [0u8; 512];
    let mut pending_pax_path: Option<String> = None;
    let mut pending_gnu_longname: Option<String> = None;

    loop {
        if !read_exact_or_eof(&mut reader, &mut header)? {
            break;
        }
        if header.iter().all(|&b| b == 0) {
            break;
        }

        let size = parse_tar_size(&header[124..136])
            .ok_or_else(|| "tar 头部文件大小字段非法".to_owned())?;
        let typeflag = header[156];
        let padded_size = ((size + 511) / 512) * 512;

        if typeflag == b'x' || typeflag == b'L' {
            if size > 1024 * 1024 {
                return Err("tar 扩展头部体积异常".to_owned());
            }
            let mut data = vec![0u8; size as usize];
            reader
                .read_exact(&mut data)
                .map_err(|e| format!("读取 tar 扩展头部失败: {e}"))?;
            skip_bytes(&mut reader, padded_size - size)?;
            if typeflag == b'x' {
                let (p, _) = parse_pax_headers(&data);
                if p.is_some() {
                    pending_pax_path = p;
                }
            } else {
                let name = String::from_utf8_lossy(&data)
                    .trim_end_matches('\0')
                    .to_owned();
                if !name.is_empty() {
                    pending_gnu_longname = Some(name);
                }
            }
            continue;
        }

        let entry_path = if let Some(p) = pending_pax_path.take() {
            pending_gnu_longname = None;
            p
        } else if let Some(p) = pending_gnu_longname.take() {
            p
        } else {
            let name = cstr_from_slice(&header[0..100]);
            let prefix = cstr_from_slice(&header[345..500]);
            if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            }
        };

        let is_regular = typeflag == 0 || typeflag == b'0';
        if is_regular && is_target_tar_node_path(&entry_path) {
            if size == 0 || size > MAX_EXTRACTED_BINARY_BYTES {
                return Err(format!("压缩包内 node 二进制大小异常 ({size} 字节)"));
            }
            let mut out = File::create(dest_bin)
                .map_err(|e| format!("创建 node 目标文件失败: {e}"))?;
            let mut limited = (&mut reader).take(size);
            let copied = io::copy(&mut limited, &mut out)
                .map_err(|e| format!("解压 node 二进制失败: {e}"))?;
            if copied != size {
                return Err(format!(
                    "解压 node 二进制不完整（期望 {size} 字节，实际 {copied} 字节）"
                ));
            }
            out.flush()
                .map_err(|e| format!("写入 node 目标文件失败: {e}"))?;
            return Ok(());
        }

        skip_bytes(&mut reader, padded_size)?;
    }

    Err("压缩包中未找到 `bin/node` 可执行文件".to_owned())
}

fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<bool, String> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => {
                if filled == 0 {
                    return Ok(false);
                }
                return Err("tar 压缩包提前截断 (EOF)".to_owned());
            }
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("读取 tar 流失败: {e}")),
        }
    }
    Ok(true)
}

fn skip_bytes<R: Read>(reader: &mut R, mut remaining: u64) -> Result<(), String> {
    let mut scratch = [0u8; 8192];
    while remaining > 0 {
        let to_read = (remaining as usize).min(scratch.len());
        let n = reader
            .read(&mut scratch[..to_read])
            .map_err(|e| format!("跳过 tar 条目失败: {e}"))?;
        if n == 0 {
            return Err("tar 压缩包提前截断".to_owned());
        }
        remaining -= n as u64;
    }
    Ok(())
}

fn cstr_from_slice(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn parse_tar_size(field: &[u8]) -> Option<u64> {
    if field.is_empty() {
        return None;
    }
    if field[0] & 0x80 != 0 {
        let mut val: u64 = (field[0] & 0x7f) as u64;
        for &b in &field[1..] {
            val = val.checked_shl(8)?.checked_add(b as u64)?;
        }
        return Some(val);
    }
    let text = cstr_from_slice(field);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(trimmed, 8).ok()
}

fn parse_pax_headers(data: &[u8]) -> (Option<String>, Option<String>) {
    let Ok(text) = std::str::from_utf8(data) else {
        return (None, None);
    };
    let mut path = None;
    let mut linkpath = None;
    let mut rest = text;
    while !rest.is_empty() {
        let Some(sp) = rest.find(' ') else {
            break;
        };
        let Ok(len) = rest[..sp].parse::<usize>() else {
            break;
        };
        if len == 0 || len > rest.len() {
            break;
        }
        let record = rest[sp + 1..len].trim_end_matches('\n');
        if let Some(val) = record.strip_prefix("path=") {
            path = Some(val.to_owned());
        } else if let Some(val) = record.strip_prefix("linkpath=") {
            linkpath = Some(val.to_owned());
        }
        rest = &rest[len..];
    }
    (path, linkpath)
}

/// Pure-Rust ZIP extractor (stored + DEFLATE via `flate2`) that pulls ONLY `<root>/node.exe`
/// and verifies CRC-32 + uncompressed size.
pub fn extract_node_exe_from_zip(archive_path: &Path, dest_bin: &Path) -> Result<(), String> {
    let mut file = File::open(archive_path)
        .map_err(|e| format!("打开 ZIP 压缩包失败: {e}"))?;
    let file_len = file
        .metadata()
        .map_err(|e| format!("读取 ZIP 文件大小失败: {e}"))?
        .len();
    if file_len < 22 {
        return Err("无效的 ZIP 文件（文件过小）".to_owned());
    }

    let tail_len = file_len.min(65_557) as usize;
    let tail_start = file_len - tail_len as u64;
    file.seek(SeekFrom::Start(tail_start))
        .map_err(|e| format!("定位 ZIP 尾部失败: {e}"))?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail)
        .map_err(|e| format!("读取 ZIP 尾部失败: {e}"))?;

    let eocd_rel = (0..=tail_len - 22)
        .rev()
        .find(|&i| tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])
        .ok_or_else(|| "无效的 ZIP 文件（未找到 EOCD 记录）".to_owned())?;

    let eocd = &tail[eocd_rel..];
    let cd_entries = u16::from_le_bytes([eocd[10], eocd[11]]) as usize;
    let cd_size = u32::from_le_bytes([eocd[12], eocd[13], eocd[14], eocd[15]]) as u64;
    let cd_offset = u32::from_le_bytes([eocd[16], eocd[17], eocd[18], eocd[19]]) as u64;
    if cd_offset.saturating_add(cd_size) > file_len || cd_size > 32 * 1024 * 1024 {
        return Err("ZIP 中央目录偏移非法".to_owned());
    }

    file.seek(SeekFrom::Start(cd_offset))
        .map_err(|e| format!("定位 ZIP 中央目录失败: {e}"))?;
    let mut cd_buf = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd_buf)
        .map_err(|e| format!("读取 ZIP 中央目录失败: {e}"))?;

    let mut pos = 0usize;
    for _ in 0..cd_entries {
        if pos + 46 > cd_buf.len() {
            return Err("ZIP 中央目录条目截断".to_owned());
        }
        if cd_buf[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] {
            return Err("ZIP 中央目录签名无效".to_owned());
        }
        let method = u16::from_le_bytes([cd_buf[pos + 10], cd_buf[pos + 11]]);
        let expected_crc = u32::from_le_bytes([
            cd_buf[pos + 16],
            cd_buf[pos + 17],
            cd_buf[pos + 18],
            cd_buf[pos + 19],
        ]);
        let comp_size = u32::from_le_bytes([
            cd_buf[pos + 20],
            cd_buf[pos + 21],
            cd_buf[pos + 22],
            cd_buf[pos + 23],
        ]) as u64;
        let uncomp_size = u32::from_le_bytes([
            cd_buf[pos + 24],
            cd_buf[pos + 25],
            cd_buf[pos + 26],
            cd_buf[pos + 27],
        ]) as u64;
        let name_len = u16::from_le_bytes([cd_buf[pos + 28], cd_buf[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([cd_buf[pos + 30], cd_buf[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([cd_buf[pos + 32], cd_buf[pos + 33]]) as usize;
        let local_offset = u32::from_le_bytes([
            cd_buf[pos + 42],
            cd_buf[pos + 43],
            cd_buf[pos + 44],
            cd_buf[pos + 45],
        ]) as u64;

        let name_start = pos + 46;
        let name_end = name_start + name_len;
        if name_end + extra_len + comment_len > cd_buf.len() {
            return Err("ZIP 中央目录文件名越界".to_owned());
        }
        let entry_name = String::from_utf8_lossy(&cd_buf[name_start..name_end]).into_owned();
        pos = name_end + extra_len + comment_len;

        if !is_target_zip_node_path(&entry_name) {
            continue;
        }
        if uncomp_size == 0 || uncomp_size > MAX_EXTRACTED_BINARY_BYTES {
            return Err(format!("ZIP 内 node.exe 大小异常 ({uncomp_size} 字节)"));
        }

        file.seek(SeekFrom::Start(local_offset))
            .map_err(|e| format!("定位 ZIP 本地文件头失败: {e}"))?;
        let mut lfh = [0u8; 30];
        file.read_exact(&mut lfh)
            .map_err(|e| format!("读取 ZIP 本地文件头失败: {e}"))?;
        if lfh[0..4] != [0x50, 0x4b, 0x03, 0x04] {
            return Err("ZIP 本地文件头签名无效".to_owned());
        }
        let lfh_name_len = u16::from_le_bytes([lfh[26], lfh[27]]) as u64;
        let lfh_extra_len = u16::from_le_bytes([lfh[28], lfh[29]]) as u64;
        let data_offset = local_offset
            .saturating_add(30)
            .saturating_add(lfh_name_len)
            .saturating_add(lfh_extra_len);
        if data_offset.saturating_add(comp_size) > file_len {
            return Err("ZIP 条目数据范围越界".to_owned());
        }
        file.seek(SeekFrom::Start(data_offset))
            .map_err(|e| format!("定位 ZIP 数据流失败: {e}"))?;

        let limited = (&mut file).take(comp_size);
        let mut out = File::create(dest_bin)
            .map_err(|e| format!("创建 node.exe 目标文件失败: {e}"))?;

        let (written, actual_crc) = match method {
            0 => copy_with_crc32(limited, &mut out, MAX_EXTRACTED_BINARY_BYTES)?,
            8 => {
                let decoder = DeflateDecoder::new(limited);
                copy_with_crc32(decoder, &mut out, MAX_EXTRACTED_BINARY_BYTES)?
            }
            other => {
                return Err(format!("ZIP 使用了不支持的压缩方法 ({other})"));
            }
        };
        out.flush()
            .map_err(|e| format!("写入 node.exe 目标文件失败: {e}"))?;

        if written != uncomp_size {
            return Err(format!(
                "ZIP 解压大小不匹配（期望 {uncomp_size}，实际 {written}）"
            ));
        }
        if actual_crc != expected_crc {
            return Err(format!(
                "ZIP 解压 CRC-32 校验失败（期望 {expected_crc:#010x}，实际 {actual_crc:#010x}）"
            ));
        }
        return Ok(());
    }

    Err("ZIP 压缩包中未找到 `node.exe` 可执行文件".to_owned())
}

fn copy_with_crc32<R: Read, W: Write>(
    mut reader: R,
    writer: &mut W,
    max_bytes: u64,
) -> Result<(u64, u32), String> {
    let mut crc = flate2::Crc::new();
    let mut buf = [0u8; 32 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("解压 ZIP 数据失败: {e}"))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err("ZIP 解压体积超过安全上限".to_owned());
        }
        crc.update(&buf[..n]);
        writer
            .write_all(&buf[..n])
            .map_err(|e| format!("写入解压文件失败: {e}"))?;
    }
    Ok((total, crc.sum()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::StatusCode, routing::get, Json, Router};
    use flate2::{write::DeflateEncoder, write::GzEncoder, Compression};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::tempdir;

    fn make_tar_header(name: &str, size: u64, typeflag: u8, linkname: &str) -> [u8; 512] {
        let mut hdr = [0u8; 512];
        let name_bytes = name.as_bytes();
        hdr[..name_bytes.len().min(100)]
            .copy_from_slice(&name_bytes[..name_bytes.len().min(100)]);
        hdr[100..107].copy_from_slice(b"0000755");
        let size_oct = format!("{size:011o}");
        hdr[124..135].copy_from_slice(size_oct.as_bytes());
        hdr[156] = typeflag;
        let link_bytes = linkname.as_bytes();
        hdr[157..157 + link_bytes.len().min(100)]
            .copy_from_slice(&link_bytes[..link_bytes.len().min(100)]);
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        hdr[148..156].fill(b' ');
        let sum: u32 = hdr.iter().map(|&b| b as u32).sum();
        let chk = format!("{sum:06o}\0 ");
        hdr[148..156].copy_from_slice(chk.as_bytes());
        hdr
    }

    fn build_tar_gz_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar = Vec::new();
        for (name, data) in entries {
            tar.extend_from_slice(&make_tar_header(name, data.len() as u64, b'0', ""));
            tar.extend_from_slice(data);
            let pad = (512 - (data.len() % 512)) % 512;
            tar.extend(std::iter::repeat(0u8).take(pad));
        }
        tar.extend(std::iter::repeat(0u8).take(1024));
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&tar).unwrap();
        enc.finish().unwrap()
    }

    fn build_zip_bytes(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for (name, data, deflate) in entries {
            let local_offset = out.len() as u32;
            let mut crc = flate2::Crc::new();
            crc.update(data);
            let crc_sum = crc.sum();
            let (method, comp): (u16, Vec<u8>) = if *deflate {
                let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
                enc.write_all(data).unwrap();
                (8, enc.finish().unwrap())
            } else {
                (0, data.to_vec())
            };
            let name_bytes = name.as_bytes();
            out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc_sum.to_le_bytes());
            out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(&comp);

            cd.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc_sum.to_le_bytes());
            cd.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }
        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn parses_semver_and_shasums() {
        assert_eq!(SemVer::parse("v22.14.0"), Some(SemVer::new(22, 14, 0)));
        assert_eq!(SemVer::parse("Python 3.12.16\n"), Some(SemVer::new(3, 12, 16)));
        assert_eq!(SemVer::parse("codex-cli 0.180.0\n"), Some(SemVer::new(0, 180, 0)));
        assert_eq!(SemVer::parse("v26.13.1-rc.1"), Some(SemVer::new(26, 13, 1)));
        assert!(SemVer::new(22, 14, 0) >= MIN_NODE_VERSION);
        assert!(SemVer::new(22, 12, 0) < MIN_NODE_VERSION);

        let sums = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  node-v22.14.0-linux-x64.tar.gz\n";
        assert_eq!(
            parse_shasums256(sums, "node-v22.14.0-linux-x64.tar.gz").as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(parse_shasums256(sums, "other.tar.gz"), None);
    }

    #[test]
    fn extracts_node_from_tar_gz_and_rejects_traversal() {
        let dir = tempdir().unwrap();
        let archive = dir.path().join("node.tar.gz");
        let bytes = build_tar_gz_bytes(&[
            ("node-v22.14.0-linux-x64/README.md", b"hello"),
            ("../evil/bin/node", b"bad"),
            ("node-v22.14.0-linux-x64/bin/node", b"FAKE_NODE_ELF"),
        ]);
        std::fs::write(&archive, bytes).unwrap();
        let out = dir.path().join("node");
        extract_node_bin_from_tar_gz(&archive, &out).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"FAKE_NODE_ELF");
    }

    #[test]
    fn extracts_tar_gz_subtree_and_blocks_escaping_symlinks() {
        let dir = tempdir().unwrap();
        let archive = dir.path().join("py.tar.gz");
        let bytes = build_tar_gz_bytes(&[
            ("python/bin/python3", b"PY_BIN"),
            ("python/lib/os.py", b"import sys"),
            ("other/ignored.txt", b"nope"),
        ]);
        std::fs::write(&archive, bytes).unwrap();
        let dest = dir.path().join("unpacked");
        std::fs::create_dir_all(&dest).unwrap();
        let count = extract_tar_gz_subtree(&archive, &dest, "python/").unwrap();
        assert_eq!(count, 2);
        assert_eq!(std::fs::read(dest.join("bin/python3")).unwrap(), b"PY_BIN");
        assert_eq!(std::fs::read(dest.join("lib/os.py")).unwrap(), b"import sys");
        assert!(!dest.join("ignored.txt").exists());

        // Symlink escaping dest_dir must be rejected.
        assert!(is_confined_relative_symlink(
            Path::new("bin/python3"),
            "python3.12"
        ));
        assert!(is_confined_relative_symlink(
            Path::new("bin/python3"),
            "../lib/python3"
        ));
        assert!(!is_confined_relative_symlink(
            Path::new("bin/python3"),
            "../../etc/passwd"
        ));
        assert!(!is_confined_relative_symlink(
            Path::new("bin/python3"),
            "/etc/passwd"
        ));

        // Archive containing escaping symlink must error cleanly.
        let bad_archive = dir.path().join("evil-sym.tar.gz");
        let mut tar = Vec::new();
        tar.extend_from_slice(&make_tar_header("python/bin/escape", 0, b'2', "../../../etc/passwd"));
        tar.extend(std::iter::repeat(0u8).take(1024));
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&tar).unwrap();
        std::fs::write(&bad_archive, enc.finish().unwrap()).unwrap();
        let err = extract_tar_gz_subtree(&bad_archive, &dest, "python/").unwrap_err();
        assert!(err.contains("越界"), "unexpected error: {err}");
    }

    #[test]
    fn extracts_node_exe_from_deflated_zip_with_crc() {
        let dir = tempdir().unwrap();
        let archive = dir.path().join("node.zip");
        let bytes = build_zip_bytes(&[
            ("node-v22.14.0-win-x64/README.md", b"readme", false),
            ("../evil/node.exe", b"bad", true),
            ("node-v22.14.0-win-x64/node.exe", b"MZ_FAKE_NODE_PE_BINARY", true),
        ]);
        std::fs::write(&archive, bytes).unwrap();
        let out = dir.path().join("node.exe");
        extract_node_exe_from_zip(&archive, &out).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"MZ_FAKE_NODE_PE_BINARY");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn provisions_node_with_mirror_failover_sha256_and_single_flight() {
        let version = "22.14.0";
        let artifact = platform_node_artifact(version).unwrap();
        let fake_node_script = b"#!/bin/sh\necho v22.14.0\n";
        let entry_path = format!(
            "{}/bin/node",
            artifact.filename.trim_end_matches(".tar.gz")
        );
        let archive_bytes = Arc::new(build_tar_gz_bytes(&[(&entry_path, fake_node_script)]));
        let sha = hex_lower(&Sha256::digest(&*archive_bytes));
        let shasums_body = Arc::new(format!("{sha}  {}\n", artifact.filename));

        let mirror1_hits = Arc::new(AtomicUsize::new(0));
        let mirror2_archive_hits = Arc::new(AtomicUsize::new(0));

        let m1_hits = mirror1_hits.clone();
        let app1 = Router::new().fallback(move || {
            let hits = m1_hits.clone();
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                StatusCode::SERVICE_UNAVAILABLE
            }
        });
        let listener1 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr1 = listener1.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener1, app1).await.unwrap() });

        let m2_shasums = shasums_body.clone();
        let m2_archive = archive_bytes.clone();
        let m2_hits = mirror2_archive_hits.clone();
        let app2 = Router::new()
            .route(
                &format!("/v{version}/SHASUMS256.txt"),
                get(move || {
                    let body = m2_shasums.clone();
                    async move { (*body).clone() }
                }),
            )
            .route(
                &format!("/v{version}/{}", artifact.filename),
                get(move || {
                    let data = m2_archive.clone();
                    let hits = m2_hits.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(80)).await;
                        (*data).clone()
                    }
                }),
            );
        let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener2, app2).await.unwrap() });

        let dir = tempdir().unwrap();
        let mgr = ManagedRuntimeManager::new_for_test(
            dir.path().to_path_buf(),
            PluginEventBus::new(),
            version.to_owned(),
            vec![format!("http://{addr1}"), format!("http://{addr2}")],
            true,
            true,
        );

        let (r1, r2, r3, r4) = tokio::join!(
            mgr.resolve_program_blocking("node"),
            mgr.resolve_program_blocking("node"),
            mgr.resolve_program_blocking("node"),
            mgr.resolve_program_blocking("node"),
        );
        let b1 = r1.unwrap();
        assert_eq!(b1.source, RuntimeSource::Managed);
        assert_eq!(b1.version, Some(SemVer::new(22, 14, 0)));
        assert_eq!(r2.unwrap().path, b1.path);
        assert_eq!(r3.unwrap().path, b1.path);
        assert_eq!(r4.unwrap().path, b1.path);

        assert!(mirror1_hits.load(Ordering::SeqCst) >= 1);
        assert_eq!(mirror2_archive_hits.load(Ordering::SeqCst), 1);

        let b5 = mgr.resolve_program_blocking("node").await.unwrap();
        assert_eq!(b5.path, b1.path);
        assert_eq!(mirror2_archive_hits.load(Ordering::SeqCst), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn provisions_python_and_codex_from_mock_mirrors() {
        // 1. Mock python-build-standalone server
        let py_ver = "3.12.16";
        let py_tag = "20261211";
        let py_file = platform_python_artifact_filename(py_ver, py_tag).unwrap();
        let fake_py = b"#!/bin/sh\necho Python 3.12.16\n";
        let py_archive = Arc::new(build_tar_gz_bytes(&[
            ("python/bin/python3", fake_py),
            ("python/lib/hello.py", b"x = 1\n"),
        ]));
        let py_sha = hex_lower(&Sha256::digest(&*py_archive));
        let py_sums = Arc::new(format!("{py_sha}  {py_file}\n"));

        // 2. Mock npm registry for @openai/codex & @zed-industries/codex-acp
        let plat = platform_codex_spec().unwrap();
        let fake_codex = b"#!/bin/sh\necho codex-cli 0.180.0\n";
        let codex_entry = format!("package/vendor/{}/bin/codex", plat.codex_vendor_triple);
        let codex_archive = Arc::new(build_tar_gz_bytes(&[(&codex_entry, fake_codex)]));
        let codex_sha512 =
            base64::engine::general_purpose::STANDARD.encode(Sha512::digest(&*codex_archive));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let codex_tarball_url = format!("{base_url}/tarballs/codex.tgz");

        let app = Router::new()
            .route(
                &format!("/{py_tag}/SHA256SUMS"),
                get({
                    let s = py_sums.clone();
                    move || async move { (*s).clone() }
                }),
            )
            .route(
                &format!("/{py_tag}/{py_file}"),
                get({
                    let d = py_archive.clone();
                    move || async move { (*d).clone() }
                }),
            )
            .route(
                "/@openai/codex/latest",
                get(|| async { Json(json!({ "version": "0.180.0" })) }),
            )
            .route(
                &format!("/@openai/codex/0.180.0-{}", plat.npm_suffix),
                get({
                    let tb = codex_tarball_url.clone();
                    let integrity = format!("sha512-{codex_sha512}");
                    move || async move {
                        Json(json!({
                            "version": "0.180.0",
                            "dist": {
                                "tarball": tb,
                                "integrity": integrity,
                            }
                        }))
                    }
                }),
            )
            .route(
                "/tarballs/codex.tgz",
                get({
                    let d = codex_archive.clone();
                    move || async move { (*d).clone() }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let dir = tempdir().unwrap();
        let mut mgr = ManagedRuntimeManager::new(dir.path().to_path_buf(), PluginEventBus::new());
        mgr.managed_python_version_override = Some((py_ver.to_owned(), py_tag.to_owned()));
        mgr.python_mirrors_override = Some(vec![base_url.clone()]);
        mgr.npm_registries_override = Some(vec![base_url]);
        mgr.auto_download_override = Some(true);
        mgr.skip_system_probe = true;

        // Provision Python 3
        let py_bin = mgr.resolve_program_blocking("python3").await.unwrap();
        assert_eq!(py_bin.source, RuntimeSource::Managed);
        assert_eq!(py_bin.version, Some(SemVer::new(3, 12, 16)));
        assert!(py_bin.path.is_file());

        // Provision Codex CLI
        let codex_st = mgr.ensure_named_runtime("codex").await.unwrap();
        assert!(codex_st.available);
        assert_eq!(codex_st.state, "ready");
        assert_eq!(codex_st.source.as_deref(), Some("managed"));
        assert_eq!(codex_st.version.as_deref(), Some("0.180.0"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_sha256_mismatch() {
        let version = "22.14.0";
        let artifact = platform_node_artifact(version).unwrap();
        let archive_bytes =
            Arc::new(build_tar_gz_bytes(&[("node-v22.14.0/bin/node", b"tampered")]));
        let wrong_shasums = Arc::new(format!(
            "0000000000000000000000000000000000000000000000000000000000000000  {}\n",
            artifact.filename
        ));
        let app = Router::new()
            .route(
                &format!("/v{version}/SHASUMS256.txt"),
                get(move || {
                    let s = wrong_shasums.clone();
                    async move { (*s).clone() }
                }),
            )
            .route(
                &format!("/v{version}/{}", artifact.filename),
                get(move || {
                    let d = archive_bytes.clone();
                    async move { (*d).clone() }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let dir = tempdir().unwrap();
        let mgr = ManagedRuntimeManager::new_for_test(
            dir.path().to_path_buf(),
            PluginEventBus::new(),
            version.to_owned(),
            vec![format!("http://{addr}")],
            true,
            true,
        );
        let err = mgr.resolve_program_blocking("node").await.unwrap_err();
        assert!(err.contains("SHA-256"), "unexpected error: {err}");
    }
}
