//! Zero-latency built-in syntax validation (JSON/YAML) plus persistent lazy stdio JSON-RPC 2.0
//! LSP diagnostics for `write` / `edit` / `apply_patch`.
//!
//! Design goals:
//! - Always runs <1ms in-process JSON/YAML validation even with zero external binaries.
//! - Lazily spawns and reuses a persistent LSP client per `(workspace_root, LspLanguage)`
//!   (`rust-analyzer`, `typescript-language-server`, `basedpyright-langserver`/`pyright-langserver`,
//!   `gopls`) when present on `PATH` (disabled cleanly via `ASTMORA_LSP=0`).
//! - Bounded per-edit wait deadline so cold background indexing never blocks the agent turn.

use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
        Arc, Mutex, Weak,
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::{mpsc, oneshot, watch, Mutex as AsyncMutex},
};

use super::tools::ToolExecutionOutput;

const MAX_LSP_FILE_BYTES: u64 = 1024 * 1024;
const MAX_REPORTED_DIAGNOSTICS: usize = 12;
const MAX_FILES_PER_EDIT_BATCH: usize = 6;
const MAX_LSP_FRAME_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_LSP_MAX_CLIENTS: usize = 4;
const DEFAULT_LSP_MAX_RUST_CLIENTS: usize = 2;
const DEFAULT_LSP_IDLE_TTL_SECS: u64 = 600;
const LSP_REAPER_INTERVAL_SECS: u64 = 60;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditDiagnostic {
    pub path: String,
    pub line: usize,
    pub col: usize,
    pub severity: String,
    pub message: String,
    pub source: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LspLanguage {
    Rust,
    TypeScript,
    JavaScript,
    Python,
    Go,
    CCpp,
    Java,
    Kotlin,
}

impl LspLanguage {
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "rs" => Some(Self::Rust),
            "ts" | "tsx" | "mts" | "cts" => Some(Self::TypeScript),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "py" | "pyi" => Some(Self::Python),
            "go" => Some(Self::Go),
            "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Some(Self::CCpp),
            "java" => Some(Self::Java),
            "kt" | "kts" => Some(Self::Kotlin),
            _ => None,
        }
    }

    pub fn document_language_id(path: &Path) -> Option<&'static str> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        Some(match ext.as_str() {
            "rs" => "rust",
            "ts" | "mts" | "cts" => "typescript",
            "tsx" => "typescriptreact",
            "js" | "mjs" | "cjs" => "javascript",
            "jsx" => "javascriptreact",
            "py" | "pyi" => "python",
            "go" => "go",
            "c" | "h" => "c",
            "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => "cpp",
            "java" => "java",
            "kt" | "kts" => "kotlin",
            _ => return None,
        })
    }

    fn server_candidates(self) -> &'static [(&'static str, &'static [&'static str])] {
        match self {
            Self::Rust => &[("rust-analyzer", &[])],
            Self::TypeScript | Self::JavaScript => &[("typescript-language-server", &["--stdio"])],
            Self::Python => &[
                ("basedpyright-langserver", &["--stdio"]),
                ("pyright-langserver", &["--stdio"]),
            ],
            Self::Go => &[("gopls", &[])],
            Self::CCpp => &[("clangd", &["--background-index=false"])],
            Self::Java => &[("jdtls", &[])],
            Self::Kotlin => &[("kotlin-language-server", &[])],
        }
    }
}

#[derive(Clone, Default)]
pub struct LspManager {
    inner: Arc<LspManagerInner>,
}

#[derive(Default)]
struct LspManagerInner {
    overrides: Mutex<HashMap<LspLanguage, (PathBuf, Vec<String>)>>,
    resolved_bins: Mutex<HashMap<LspLanguage, Option<(PathBuf, Vec<String>)>>>,
    clients: AsyncMutex<HashMap<(PathBuf, LspLanguage), Arc<LspClient>>>,
    /// Per-file pre-edit diagnostic fingerprints `(line, message)` used to tag newly introduced
    /// diagnostics (`[NEW]`) and separate them from pre-existing repository noise.
    pre_edit_baselines: Mutex<HashMap<PathBuf, HashSet<(usize, String)>>>,
    reaper_started: AtomicBool,
    max_clients_override: Mutex<Option<usize>>,
    max_rust_clients_override: Mutex<Option<usize>>,
    idle_ttl_override: Mutex<Option<Duration>>,
}

impl LspManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn max_clients(&self) -> usize {
        if let Some(v) = *self
            .inner
            .max_clients_override
            .lock()
            .expect("lsp max_clients mutex poisoned")
        {
            return v.max(1);
        }
        std::env::var("ASTMORA_LSP_MAX_CLIENTS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map(|n| n.clamp(1, 16))
            .unwrap_or(DEFAULT_LSP_MAX_CLIENTS)
    }

    pub fn max_rust_clients(&self) -> usize {
        if let Some(v) = *self
            .inner
            .max_rust_clients_override
            .lock()
            .expect("lsp max_rust_clients mutex poisoned")
        {
            return v.max(1);
        }
        std::env::var("ASTMORA_LSP_MAX_RUST_CLIENTS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map(|n| n.clamp(1, 8))
            .unwrap_or(DEFAULT_LSP_MAX_RUST_CLIENTS)
    }

    pub fn idle_ttl(&self) -> Duration {
        if let Some(v) = *self
            .inner
            .idle_ttl_override
            .lock()
            .expect("lsp idle_ttl mutex poisoned")
        {
            return v;
        }
        let secs = std::env::var("ASTMORA_LSP_IDLE_TTL_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|n| n.clamp(30, 3600))
            .unwrap_or(DEFAULT_LSP_IDLE_TTL_SECS);
        Duration::from_secs(secs)
    }

    #[cfg(test)]
    fn with_pool_limits(
        self,
        max_clients: Option<usize>,
        max_rust_clients: Option<usize>,
        idle_ttl: Option<Duration>,
    ) -> Self {
        *self
            .inner
            .max_clients_override
            .lock()
            .expect("lsp max_clients mutex poisoned") = max_clients;
        *self
            .inner
            .max_rust_clients_override
            .lock()
            .expect("lsp max_rust_clients mutex poisoned") = max_rust_clients;
        *self
            .inner
            .idle_ttl_override
            .lock()
            .expect("lsp idle_ttl mutex poisoned") = idle_ttl;
        self
    }

    fn ensure_reaper_started(&self) {
        if self
            .inner
            .reaper_started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.inner.reaper_started.store(false, Ordering::SeqCst);
            return;
        };
        let weak: Weak<LspManagerInner> = Arc::downgrade(&self.inner);
        handle.spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(LSP_REAPER_INTERVAL_SECS));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let Some(inner) = weak.upgrade() else {
                    break;
                };
                let mgr = LspManager { inner };
                let reaped = mgr.reap_idle_clients().await;
                if reaped > 0 {
                    tracing::debug!(reaped, "reaped dead or idle LSP client(s)");
                }
            }
        });
    }

    /// Reap dead or idle LSP child processes immediately and return how many were removed.
    pub async fn reap_idle_clients(&self) -> usize {
        let idle_ttl = self.idle_ttl();
        let evicted = {
            let mut guard = self.inner.clients.lock().await;
            drain_dead_or_idle_clients(&mut guard, idle_ttl)
        };
        let count = evicted.len();
        for client in evicted {
            client.shutdown();
        }
        count
    }

    /// Shut down and evict all LSP clients rooted at or inside `workspace_root` (including
    /// per-crate Rust clients spawned under a worktree) and clear stale pre-edit baselines.
    pub async fn shutdown_workspace(&self, workspace_root: &Path) -> usize {
        let raw = workspace_root.to_path_buf();
        let canon = workspace_root
            .canonicalize()
            .unwrap_or_else(|_| raw.clone());
        let evicted = {
            let mut guard = self.inner.clients.lock().await;
            let keys: Vec<(PathBuf, LspLanguage)> = guard
                .keys()
                .filter(|(ws, _)| ws.starts_with(&canon) || ws.starts_with(&raw))
                .cloned()
                .collect();
            let mut removed = Vec::with_capacity(keys.len());
            for key in keys {
                if let Some(client) = guard.remove(&key) {
                    removed.push(client);
                }
            }
            removed
        };
        {
            let mut baselines = self
                .inner
                .pre_edit_baselines
                .lock()
                .expect("lsp baselines poisoned");
            baselines.retain(|path, _| !path.starts_with(&canon) && !path.starts_with(&raw));
        }
        let count = evicted.len();
        for client in evicted {
            client.shutdown();
        }
        count
    }

    /// Fire-and-forget wrapper around [`shutdown_workspace`](Self::shutdown_workspace) for sync
    /// cleanup paths.
    pub fn shutdown_workspace_background(&self, workspace_root: PathBuf) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let mgr = self.clone();
            handle.spawn(async move {
                let _ = mgr.shutdown_workspace(&workspace_root).await;
            });
        }
    }

    /// Default per-edit LSP collection timeout, overridable via `ASTMORA_LSP_TIMEOUT_MS`.
    pub fn default_edit_timeout() -> Duration {
        std::env::var("ASTMORA_LSP_TIMEOUT_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|ms| Duration::from_millis(ms.clamp(100, 30_000)))
            .unwrap_or_else(|| Duration::from_millis(2000))
    }

    fn cold_start_grace_timeout(base_timeout: Duration) -> Duration {
        let explicit = std::env::var("ASTMORA_LSP_TIMEOUT_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(|ms| Duration::from_millis(ms.clamp(100, 30_000)));
        match explicit {
            Some(ms) => ms.max(base_timeout),
            None => base_timeout.max(Duration::from_millis(6000)),
        }
    }

    /// Test / configuration helper: override the stdio LSP binary and args for a language.
    pub fn with_command_override(
        self,
        lang: LspLanguage,
        program: impl Into<PathBuf>,
        args: Vec<String>,
    ) -> Self {
        let mut overrides = self
            .inner
            .overrides
            .lock()
            .expect("lsp override mutex poisoned");
        overrides.insert(lang, (program.into(), args));
        drop(overrides);
        let mut cache = self
            .inner
            .resolved_bins
            .lock()
            .expect("lsp bin mutex poisoned");
        cache.remove(&lang);
        drop(cache);
        self
    }

    pub fn is_enabled() -> bool {
        std::env::var("ASTMORA_LSP")
            .ok()
            .map(|v| {
                !matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "0" | "false" | "off" | "no"
                )
            })
            .unwrap_or(true)
    }

    fn resolve_server_command_for(
        &self,
        workspace_root: &Path,
        lang: LspLanguage,
    ) -> Option<(PathBuf, Vec<String>)> {
        {
            let overrides = self
                .inner
                .overrides
                .lock()
                .expect("lsp override mutex poisoned");
            if let Some(cmd) = overrides.get(&lang) {
                return Some(cmd.clone());
            }
        }
        let manifest_ok = match lang {
            LspLanguage::Rust => has_manifest_in_tree(workspace_root, "Cargo.toml"),
            LspLanguage::Go => has_manifest_in_tree(workspace_root, "go.mod"),
            LspLanguage::Java => {
                has_manifest_in_tree(workspace_root, "pom.xml")
                    || has_manifest_in_tree(workspace_root, "build.gradle")
                    || has_manifest_in_tree(workspace_root, "build.gradle.kts")
            }
            LspLanguage::TypeScript
            | LspLanguage::JavaScript
            | LspLanguage::Python
            | LspLanguage::CCpp
            | LspLanguage::Kotlin => true,
        };
        if !manifest_ok {
            return None;
        }
        // Check workspace-local `node_modules/.bin/*` before consulting/caching global PATH
        // so workspace-local TS/JS language servers work without poisoning cross-repo cache.
        if matches!(lang, LspLanguage::TypeScript | LspLanguage::JavaScript) {
            if let Some(local_cmd) = lang.server_candidates().iter().find_map(|(bin, args)| {
                find_workspace_local_bin(workspace_root, workspace_root, bin).map(|path| {
                    (
                        path,
                        args.iter()
                            .map(|s| (*s).to_owned())
                            .collect::<Vec<String>>(),
                    )
                })
            }) {
                return Some(local_cmd);
            }
        }
        {
            let cache = self
                .inner
                .resolved_bins
                .lock()
                .expect("lsp bin mutex poisoned");
            if let Some(hit) = cache.get(&lang) {
                return hit.clone();
            }
        }
        let found = lang.server_candidates().iter().find_map(|(bin, args)| {
            find_binary_in_path(bin).map(|path| {
                (
                    path,
                    args.iter()
                        .map(|s| (*s).to_owned())
                        .collect::<Vec<String>>(),
                )
            })
        });
        let mut cache = self
            .inner
            .resolved_bins
            .lock()
            .expect("lsp bin mutex poisoned");
        cache.insert(lang, found.clone());
        found
    }

    /// Snapshot fast (<1ms) pre-edit syntax/LSP baseline diagnostics before mutating `path` so
    /// post-edit collection can clearly flag newly introduced errors (`[NEW]`).
    pub fn record_pre_edit_baseline(&self, path: &Path) {
        if !Self::is_enabled() || !path.is_file() {
            return;
        }
        let Ok(meta) = std::fs::metadata(path) else {
            return;
        };
        if meta.len() > MAX_LSP_FILE_BYTES {
            return;
        }
        let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let mut baseline = HashSet::new();
        if let Ok(src) = std::fs::read_to_string(&canon) {
            if let Some(ast_diags) =
                super::ast_engine::check_ast_syntax_diagnostics(&src, &canon, "")
            {
                for d in ast_diags {
                    baseline.insert((d.line, d.message));
                }
            }
        }
        let mut guard = self
            .inner
            .pre_edit_baselines
            .lock()
            .expect("lsp baselines poisoned");
        // Keep any richer LSP baseline already cached for this file, merging in fresh AST errors.
        let entry = guard.entry(canon).or_default();
        entry.extend(baseline);
    }

    /// Collect immediate built-in syntax diagnostics and (when available) persistent stdio LSP
    /// diagnostics for files modified during a single `write` / `edit` / `apply_patch` tool call.
    pub async fn collect_edit_diagnostics(
        &self,
        workspace_root: &Path,
        edited_paths: &[PathBuf],
        timeout: Duration,
    ) -> Vec<EditDiagnostic> {
        self.collect_edit_diagnostics_with_env(workspace_root, edited_paths, timeout, &[])
            .await
    }

    /// Fire-and-forget workspace LSP pre-warming spawned at session turn start so background
    /// language-server initialization and indexing overlap with Turn-1 LLM latency.
    ///
    /// Isolated fork worktrees and multi-crate Rust monorepos without a root `Cargo.toml`
    /// intentionally skip eager prewarming and lazy-start per-crate LSP only when a source
    /// file is actually touched, avoiding multi-GB `rust-analyzer` bloat on non-Rust turns.
    pub fn prewarm_workspace(&self, workspace_root: PathBuf, extra_env: Vec<(String, String)>) {
        if !Self::is_enabled() || !workspace_root.is_dir() {
            return;
        }
        let canon_ws = workspace_root.canonicalize().unwrap_or(workspace_root);
        let is_worktree = is_isolated_worktree_path(&canon_ws);
        let lang = if !is_worktree && canon_ws.join("Cargo.toml").is_file() {
            Some(LspLanguage::Rust)
        } else if canon_ws.join("tsconfig.json").is_file()
            || canon_ws.join("package.json").is_file()
        {
            Some(LspLanguage::TypeScript)
        } else if canon_ws.join("go.mod").is_file() {
            Some(LspLanguage::Go)
        } else if canon_ws.join("pyproject.toml").is_file()
            || canon_ws.join("setup.py").is_file()
        {
            Some(LspLanguage::Python)
        } else {
            None
        };
        let Some(lang) = lang else {
            return;
        };
        let Some((program, args)) = self.resolve_server_command_for(&canon_ws, lang) else {
            return;
        };

        let mgr = self.clone();
        tokio::spawn(async move {
            let Ok((client, _)) = mgr
                .get_or_start_client(
                    &canon_ws,
                    lang,
                    &program,
                    &args,
                    Duration::from_secs(6),
                    &extra_env,
                )
                .await
            else {
                return;
            };
            if !client.is_primed() {
                if let Some(seed) = find_seed_source_file(&canon_ws, lang) {
                    client.warm_seed_file(&seed, Duration::from_secs(8)).await;
                }
            }
        });
    }

    pub async fn collect_edit_diagnostics_with_env(
        &self,
        workspace_root: &Path,
        edited_paths: &[PathBuf],
        timeout: Duration,
        extra_env: &[(String, String)],
    ) -> Vec<EditDiagnostic> {
        if !Self::is_enabled() || edited_paths.is_empty() {
            return Vec::new();
        }
        let canon_ws = workspace_root
            .canonicalize()
            .unwrap_or_else(|_| workspace_root.to_path_buf());
        let deadline = Instant::now() + timeout;

        let mut unique_paths: Vec<PathBuf> = Vec::new();
        let mut seen: HashSet<PathBuf> = HashSet::new();
        for p in edited_paths {
            let canon = p.canonicalize().unwrap_or_else(|_| p.clone());
            if canon.is_file() && seen.insert(canon.clone()) {
                unique_paths.push(canon);
            }
            if unique_paths.len() >= MAX_FILES_PER_EDIT_BATCH {
                break;
            }
        }

        let mut all_diags: Vec<EditDiagnostic> = Vec::new();
        let mut group_order: Vec<(PathBuf, LspLanguage)> = Vec::new();
        let mut by_group: HashMap<(PathBuf, LspLanguage), Vec<PathBuf>> = HashMap::new();

        for path in &unique_paths {
            let Ok(meta) = std::fs::metadata(path) else {
                continue;
            };
            if meta.len() > MAX_LSP_FILE_BYTES {
                continue;
            }
            let display_path = format_display_path(&canon_ws, path);
            if let Some(builtin) = check_builtin_syntax_diagnostics(path, &display_path) {
                all_diags.extend(builtin);
                continue;
            }
            // Instant (<1ms) in-process Tree-sitter AST syntax guard for all supported languages.
            let mut ast_had_errors = false;
            if let Ok(src) = std::fs::read_to_string(path) {
                if let Some(ast_diags) =
                    super::ast_engine::check_ast_syntax_diagnostics(&src, path, &display_path)
                {
                    if !ast_diags.is_empty() {
                        ast_had_errors = true;
                        all_diags.extend(ast_diags);
                    }
                }
            }
            if let Some(lang) = LspLanguage::from_path(path) {
                let lsp_root = resolve_lsp_root_for_file(&canon_ws, path, lang);
                // Skip slow subprocess fallbacks if Tree-sitter already found syntax errors,
                // while still querying live LSP servers if available for richer type diagnostics.
                if !ast_had_errors || self.resolve_server_command_for(&lsp_root, lang).is_some() {
                    let group_key = (lsp_root, lang);
                    by_group
                        .entry(group_key.clone())
                        .or_insert_with(|| {
                            group_order.push(group_key);
                            Vec::new()
                        })
                        .push(path.clone());
                }
            }
        }

        for (lsp_root, lang) in group_order {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(now);
            let group_key = (lsp_root.clone(), lang);
            let Some((program, args)) = self.resolve_server_command_for(&lsp_root, lang) else {
                match lang {
                    LspLanguage::Python => {
                        if let Some(paths) = by_group.get(&group_key) {
                            let py_diags = check_python_ast_diagnostics(
                                &canon_ws,
                                paths,
                                remaining.min(Duration::from_millis(600)),
                            )
                            .await;
                            all_diags.extend(py_diags);
                        }
                    }
                    LspLanguage::Go => {
                        if let Some(paths) = by_group.get(&group_key) {
                            let go_diags = check_go_fallback_diagnostics(
                                &canon_ws,
                                paths,
                                remaining.min(Duration::from_millis(1800)),
                            )
                            .await;
                            all_diags.extend(go_diags);
                        }
                    }
                    LspLanguage::TypeScript | LspLanguage::JavaScript => {
                        if let Some(paths) = by_group.get(&group_key) {
                            let ts_diags = check_ts_js_fallback_diagnostics(
                                &canon_ws,
                                paths,
                                remaining.min(Duration::from_millis(2500)),
                            )
                            .await;
                            all_diags.extend(ts_diags);
                        }
                    }
                    LspLanguage::Rust => {
                        if let Some(paths) = by_group.get(&group_key) {
                            let rs_diags = check_rust_fallback_diagnostics(
                                &canon_ws,
                                paths,
                                remaining.min(Duration::from_millis(2500)),
                            )
                            .await;
                            all_diags.extend(rs_diags);
                        }
                    }
                    LspLanguage::CCpp | LspLanguage::Java | LspLanguage::Kotlin => {}
                }
                continue;
            };
            let init_budget = Self::cold_start_grace_timeout(remaining);
            let (client, was_cold_start) = match self
                .get_or_start_client(&lsp_root, lang, &program, &args, init_budget, extra_env)
                .await
            {
                Ok(res) => res,
                Err(_) => continue,
            };
            let wait_budget = if was_cold_start || !client.is_warmed() {
                Self::cold_start_grace_timeout(timeout)
            } else {
                deadline.saturating_duration_since(Instant::now())
            };
            if wait_budget.is_zero() {
                break;
            }
            let Some(paths) = by_group.get(&group_key) else {
                continue;
            };
            let ws_ref = &canon_ws;
            let client_ref = &client;
            let batch = futures::future::join_all(paths.iter().map(|path| async move {
                let display_path = format_display_path(ws_ref, path);
                client_ref
                    .sync_file_and_collect(path, &display_path, wait_budget)
                    .await
            }))
            .await;
            for diags in batch {
                all_diags.extend(diags);
            }
        }

        // Deduplicate by (path, line, message) and apply delta tagging against pre-edit baselines.
        dedup_and_tag_delta_diagnostics(&self.inner.pre_edit_baselines, &canon_ws, &unique_paths, &mut all_diags);
        sort_and_cap_diagnostics(&mut all_diags);
        all_diags
    }

    /// Real stdio JSON-RPC LSP `textDocument/definition` query. Returns `None` when no LSP
    /// server is installed/reachable for `file_path` so callers can seamlessly fall back to AST.
    pub async fn lsp_goto_definition(
        &self,
        workspace_root: &Path,
        file_path: &Path,
        line_1idx: usize,
        col_1idx: usize,
        timeout: Duration,
    ) -> Option<Vec<Value>> {
        let (canon_ws, canon_file, client) = self
            .prepare_navigation_client(workspace_root, file_path, timeout)
            .await?;
        let uri = path_to_file_uri(&canon_file);
        let resp = client
            .send_request(
                "textDocument/definition",
                json!({
                    "textDocument": { "uri": uri },
                    "position": {
                        "line": line_1idx.saturating_sub(1),
                        "character": col_1idx.saturating_sub(1),
                    }
                }),
                timeout,
            )
            .await
            .ok()?;
        let result = resp.get("result")?;
        let locs = parse_lsp_locations(&canon_ws, result);
        if locs.is_empty() {
            None
        } else {
            Some(locs)
        }
    }

    /// Real stdio JSON-RPC LSP `textDocument/references` query.
    pub async fn lsp_find_references(
        &self,
        workspace_root: &Path,
        file_path: &Path,
        line_1idx: usize,
        col_1idx: usize,
        limit: usize,
        timeout: Duration,
    ) -> Option<Vec<Value>> {
        let (canon_ws, canon_file, client) = self
            .prepare_navigation_client(workspace_root, file_path, timeout)
            .await?;
        let uri = path_to_file_uri(&canon_file);
        let resp = client
            .send_request(
                "textDocument/references",
                json!({
                    "textDocument": { "uri": uri },
                    "position": {
                        "line": line_1idx.saturating_sub(1),
                        "character": col_1idx.saturating_sub(1),
                    },
                    "context": { "includeDeclaration": true }
                }),
                timeout,
            )
            .await
            .ok()?;
        let result = resp.get("result")?;
        let mut locs = parse_lsp_locations(&canon_ws, result);
        locs.truncate(limit);
        if locs.is_empty() {
            None
        } else {
            Some(locs)
        }
    }

    /// Real stdio JSON-RPC LSP `textDocument/hover` query.
    pub async fn lsp_hover(
        &self,
        workspace_root: &Path,
        file_path: &Path,
        line_1idx: usize,
        col_1idx: usize,
        timeout: Duration,
    ) -> Option<String> {
        let (_canon_ws, canon_file, client) = self
            .prepare_navigation_client(workspace_root, file_path, timeout)
            .await?;
        let uri = path_to_file_uri(&canon_file);
        let resp = client
            .send_request(
                "textDocument/hover",
                json!({
                    "textDocument": { "uri": uri },
                    "position": {
                        "line": line_1idx.saturating_sub(1),
                        "character": col_1idx.saturating_sub(1),
                    }
                }),
                timeout,
            )
            .await
            .ok()?;
        extract_lsp_hover_text(resp.get("result")?)
    }

    /// Real stdio JSON-RPC LSP `textDocument/codeAction` query for quick-fix discovery.
    pub async fn lsp_code_actions(
        &self,
        workspace_root: &Path,
        file_path: &Path,
        start_line_1idx: usize,
        end_line_1idx: usize,
        timeout: Duration,
    ) -> Option<Vec<Value>> {
        let (_canon_ws, canon_file, client) = self
            .prepare_navigation_client(workspace_root, file_path, timeout)
            .await?;
        let uri = path_to_file_uri(&canon_file);
        let start_l = start_line_1idx.saturating_sub(1);
        let end_l = end_line_1idx.max(start_line_1idx).saturating_sub(1);
        let resp = client
            .send_request(
                "textDocument/codeAction",
                json!({
                    "textDocument": { "uri": uri },
                    "range": {
                        "start": { "line": start_l, "character": 0 },
                        "end": { "line": end_l, "character": 1000 }
                    },
                    "context": { "diagnostics": [] }
                }),
                timeout,
            )
            .await
            .ok()?;
        let arr = resp.get("result").and_then(Value::as_array)?;
        let actions: Vec<Value> = arr
            .iter()
            .take(15)
            .filter_map(|item| {
                let title = item.get("title").and_then(Value::as_str)?.trim();
                if title.is_empty() {
                    return None;
                }
                let kind = item
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("quickfix");
                let is_preferred = item
                    .get("isPreferred")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Some(json!({
                    "title": title,
                    "kind": kind,
                    "is_preferred": is_preferred,
                }))
            })
            .collect();
        Some(actions)
    }

    async fn prepare_navigation_client(
        &self,
        workspace_root: &Path,
        file_path: &Path,
        timeout: Duration,
    ) -> Option<(PathBuf, PathBuf, Arc<LspClient>)> {
        if !Self::is_enabled() || !file_path.is_file() {
            return None;
        }
        let lang = LspLanguage::from_path(file_path)?;
        let canon_ws = workspace_root
            .canonicalize()
            .unwrap_or_else(|_| workspace_root.to_path_buf());
        let canon_file = file_path
            .canonicalize()
            .unwrap_or_else(|_| file_path.to_path_buf());
        let lsp_root = resolve_lsp_root_for_file(&canon_ws, &canon_file, lang);
        let (program, args) = self.resolve_server_command_for(&lsp_root, lang)?;
        let (client, _) = self
            .get_or_start_client(
                &lsp_root,
                lang,
                &program,
                &args,
                Self::cold_start_grace_timeout(timeout),
                &[],
            )
            .await
            .ok()?;
        client.ensure_file_synced(&canon_file);
        Some((canon_ws, canon_file, client))
    }

    async fn get_or_start_client(
        &self,
        workspace_root: &Path,
        lang: LspLanguage,
        program: &Path,
        args: &[String],
        init_budget: Duration,
        extra_env: &[(String, String)],
    ) -> Result<(Arc<LspClient>, bool), String> {
        self.ensure_reaper_started();
        let key = (workspace_root.to_path_buf(), lang);
        let idle_ttl = self.idle_ttl();
        let max_clients = self.max_clients();
        let max_rust_clients = self.max_rust_clients();

        let mut guard = self.inner.clients.lock().await;
        let mut to_shutdown = drain_dead_or_idle_clients(&mut guard, idle_ttl);

        if let Some(existing) = guard.get(&key) {
            if existing.is_alive() {
                existing.touch();
                let cloned = Arc::clone(existing);
                drop(guard);
                for client in to_shutdown {
                    client.shutdown();
                }
                return Ok((cloned, false));
            }
            if let Some(dead) = guard.remove(&key) {
                to_shutdown.push(dead);
            }
        }

        // Enforce per-language (Rust) and global pool limits via LRU eviction *before* spawning
        // the replacement server so memory/swap from idle worktrees is released first.
        if lang == LspLanguage::Rust {
            while count_clients_for_lang(&guard, LspLanguage::Rust) >= max_rust_clients {
                let Some(evict_key) = oldest_client_key(&guard, Some(LspLanguage::Rust)) else {
                    break;
                };
                if let Some(old) = guard.remove(&evict_key) {
                    to_shutdown.push(old);
                }
            }
        }
        while guard.len() >= max_clients {
            let Some(evict_key) = oldest_client_key(&guard, None) else {
                break;
            };
            if let Some(old) = guard.remove(&evict_key) {
                to_shutdown.push(old);
            }
        }

        for client in to_shutdown {
            client.shutdown();
        }

        let effective_env = augment_rust_lsp_env(workspace_root, lang, extra_env);
        let client =
            LspClient::start(workspace_root, program, args, init_budget, &effective_env).await?;
        guard.insert(key, Arc::clone(&client));
        Ok((client, true))
    }
}

pub fn attach_diagnostics_to_output(out: &mut ToolExecutionOutput, diagnostics: &[EditDiagnostic]) {
    attach_diagnostics_to_output_inner(out, None, diagnostics);
}

pub fn attach_diagnostics_to_output_with_root(
    out: &mut ToolExecutionOutput,
    workspace_root: &Path,
    diagnostics: &[EditDiagnostic],
) {
    attach_diagnostics_to_output_inner(out, Some(workspace_root), diagnostics);
}

fn load_diagnostic_file_lines<'a>(
    cache: &'a mut HashMap<String, Option<Vec<String>>>,
    workspace_root: Option<&Path>,
    diag_path: &str,
) -> Option<&'a [String]> {
    if !cache.contains_key(diag_path) {
        let loaded = (|| -> Option<Vec<String>> {
            let p = Path::new(diag_path);
            let candidate = if p.is_absolute() {
                p.to_path_buf()
            } else if let Some(root) = workspace_root {
                root.join(p)
            } else {
                p.to_path_buf()
            };
            let meta = std::fs::metadata(&candidate).ok()?;
            if !meta.is_file() || meta.len() > MAX_LSP_FILE_BYTES {
                return None;
            }
            let text = std::fs::read_to_string(&candidate).ok()?;
            Some(
                text.lines()
                    .map(|l| l.strip_suffix('\r').unwrap_or(l).to_owned())
                    .collect(),
            )
        })();
        cache.insert(diag_path.to_owned(), loaded);
    }
    cache.get(diag_path).and_then(|v| v.as_deref())
}

fn truncate_utf8_max_bytes(s: &str, max_bytes: usize) -> (&str, bool) {
    if s.len() <= max_bytes {
        return (s, false);
    }
    let mut cut = max_bytes;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    (&s[..cut], true)
}

fn attach_diagnostics_to_output_inner(
    out: &mut ToolExecutionOutput,
    workspace_root: Option<&Path>,
    diagnostics: &[EditDiagnostic],
) {
    if !out.ok || diagnostics.is_empty() {
        return;
    }
    let mut line_cache: HashMap<String, Option<Vec<String>>> = HashMap::new();
    let mut summary_lines: Vec<String> = Vec::with_capacity(diagnostics.len() * 3);
    for d in diagnostics {
        summary_lines.push(format!(
            "- {}:{}:{} [{}] {} ({})",
            d.path, d.line, d.col, d.severity, d.message, d.source
        ));
        if d.line >= 1 {
            if let Some(lines) =
                load_diagnostic_file_lines(&mut line_cache, workspace_root, &d.path)
            {
                if let Some(raw_line) = lines.get(d.line - 1) {
                    let (snippet, was_trunc) = truncate_utf8_max_bytes(raw_line, 200);
                    let prefix = format!("  L{}: ", d.line);
                    if was_trunc {
                        summary_lines.push(format!("{prefix}{snippet}..."));
                    } else {
                        summary_lines.push(format!("{prefix}{snippet}"));
                    }
                    let char_cols: Vec<char> = snippet.chars().collect();
                    if d.col >= 1 && d.col <= char_cols.len() + 1 {
                        let mut caret = " ".repeat(prefix.len());
                        for &ch in &char_cols[..d.col - 1] {
                            caret.push(if ch == '\t' { '\t' } else { ' ' });
                        }
                        caret.push('^');
                        summary_lines.push(caret);
                    }
                }
            }
        }
    }
    let summary = summary_lines.join("\n");

    if let Ok(mut val) = serde_json::from_str::<Value>(&out.content) {
        if let Some(obj) = val.as_object_mut() {
            obj.insert("diagnostics".to_owned(), json!(diagnostics));
            obj.insert("diagnostics_summary".to_owned(), json!(summary));
            if let Ok(serialized) = serde_json::to_string(&val) {
                out.content = serialized;
                return;
            }
        }
    }
    out.content.push_str("\n\n[LSP 实时诊断]\n");
    out.content.push_str(&summary);
}

#[derive(Clone, Debug)]
struct PublishedDiagnostics {
    rev: u64,
    items: Vec<RawLspDiagnostic>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RawLspDiagnostic {
    line: usize,
    col: usize,
    severity: String,
    message: String,
    source: String,
}

struct LspClient {
    child: Mutex<Option<Child>>,
    write_tx: mpsc::UnboundedSender<Value>,
    pending_responses: Arc<Mutex<HashMap<i64, oneshot::Sender<Value>>>>,
    diagnostics: Arc<Mutex<HashMap<String, PublishedDiagnostics>>>,
    diag_tx: watch::Sender<u64>,
    doc_versions: Arc<Mutex<HashMap<String, i64>>>,
    next_id: AtomicI64,
    alive: Arc<AtomicBool>,
    supports_pull_diagnostics: AtomicBool,
    primed: Arc<AtomicBool>,
    started_at: Mutex<Instant>,
    last_used_at: Mutex<Instant>,
}

impl Drop for LspClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl LspClient {
    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    fn is_primed(&self) -> bool {
        self.primed.load(Ordering::Relaxed)
    }

    fn touch(&self) {
        *self
            .last_used_at
            .lock()
            .expect("lsp last_used_at poisoned") = Instant::now();
    }

    fn last_used(&self) -> Instant {
        *self
            .last_used_at
            .lock()
            .expect("lsp last_used_at poisoned")
    }

    fn idle_elapsed(&self) -> Duration {
        self.last_used().elapsed()
    }

    fn shutdown(&self) {
        self.alive.store(false, Ordering::Relaxed);
        let _ = self.write_tx.send(json!({
            "jsonrpc": "2.0",
            "method": "exit",
            "params": Value::Null,
        }));
        let child_opt = self
            .child
            .lock()
            .ok()
            .and_then(|mut g| g.take());
        if let Some(mut child) = child_opt {
            let _ = child.start_kill();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
                });
            } else {
                let _ = child.try_wait();
            }
        }
    }

    fn is_warmed(&self) -> bool {
        self.is_primed()
            || self
                .started_at
                .lock()
                .expect("lsp started_at poisoned")
                .elapsed()
                >= Duration::from_secs(4)
    }

    #[cfg(test)]
    fn mark_started_ago(&self, ago: Duration) {
        if let Some(backdated) = Instant::now().checked_sub(ago) {
            *self.started_at.lock().expect("lsp started_at poisoned") = backdated;
        }
    }

    #[cfg(test)]
    fn mark_last_used_ago(&self, ago: Duration) {
        if let Some(backdated) = Instant::now().checked_sub(ago) {
            *self
                .last_used_at
                .lock()
                .expect("lsp last_used_at poisoned") = backdated;
        }
    }

    async fn start(
        workspace_root: &Path,
        program: &Path,
        args: &[String],
        init_budget: Duration,
        extra_env: &[(String, String)],
    ) -> Result<Arc<Self>, String> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(workspace_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for (k, v) in extra_env {
            cmd.env(k, v);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("spawn LSP `{}`: {e}", program.display()))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "LSP child stdin unavailable".to_owned())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "LSP child stdout unavailable".to_owned())?;

        let (write_tx, mut write_rx) = mpsc::unbounded_channel::<Value>();
        let alive = Arc::new(AtomicBool::new(true));
        let pending_responses: Arc<Mutex<HashMap<i64, oneshot::Sender<Value>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let diagnostics: Arc<Mutex<HashMap<String, PublishedDiagnostics>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let doc_versions: Arc<Mutex<HashMap<String, i64>>> = Arc::new(Mutex::new(HashMap::new()));
        let (diag_tx, _diag_rx) = watch::channel(0u64);
        let next_rev = Arc::new(AtomicU64::new(1));

        // Dedicated writer task avoids deadlocks between outgoing notifications and server-request replies.
        let writer_alive = Arc::clone(&alive);
        tokio::spawn(async move {
            while let Some(msg) = write_rx.recv().await {
                if write_lsp_frame(&mut stdin, &msg).await.is_err() {
                    writer_alive.store(false, Ordering::Relaxed);
                    break;
                }
            }
        });

        // Reader task consumes Content-Length framed JSON-RPC 2.0 messages.
        let r_tx = write_tx.clone();
        let r_pending = Arc::clone(&pending_responses);
        let r_diags = Arc::clone(&diagnostics);
        let r_doc_versions = Arc::clone(&doc_versions);
        let r_diag_tx = diag_tx.clone();
        let r_alive = Arc::clone(&alive);
        let r_rev = Arc::clone(&next_rev);
        let primed = Arc::new(AtomicBool::new(false));
        let r_primed = Arc::clone(&primed);
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            while let Ok(Some(msg)) = read_lsp_frame(&mut reader).await {
                let has_id = msg.get("id").is_some() && !msg["id"].is_null();
                let method = msg.get("method").and_then(Value::as_str);

                if let (true, Some(m)) = (has_id, method) {
                    // Server -> Client request (`workspace/configuration`, `client/registerCapability`, ...).
                    let result = if m == "workspace/configuration" {
                        let count = msg
                            .get("params")
                            .and_then(|p| p.get("items"))
                            .and_then(Value::as_array)
                            .map(|items| items.len())
                            .unwrap_or(0);
                        Value::Array(vec![Value::Null; count])
                    } else {
                        Value::Null
                    };
                    let _ = r_tx.send(json!({
                        "jsonrpc": "2.0",
                        "id": msg["id"],
                        "result": result,
                    }));
                    continue;
                }

                if has_id && method.is_none() {
                    if let Some(id) = msg.get("id").and_then(Value::as_i64) {
                        if let Some(tx) =
                            r_pending.lock().expect("lsp pending poisoned").remove(&id)
                        {
                            let _ = tx.send(msg);
                        }
                    }
                    continue;
                }

                if method == Some("textDocument/publishDiagnostics") {
                    if let Some(params) = msg.get("params") {
                        if let Some(uri) = params.get("uri").and_then(Value::as_str) {
                            let key = canonical_uri_key(uri);
                            let pub_ver = params.get("version").and_then(Value::as_i64);
                            let is_stale_version = pub_ver.is_some_and(|pv| {
                                r_doc_versions
                                    .lock()
                                    .expect("lsp versions poisoned")
                                    .get(&key)
                                    .is_some_and(|&cur_v| pv < cur_v)
                            });
                            if !is_stale_version {
                                let items = parse_publish_diagnostics(params);
                                let rev = r_rev.fetch_add(1, Ordering::Relaxed);
                                let mut guard = r_diags.lock().expect("lsp diags poisoned");
                                guard.insert(key, PublishedDiagnostics { rev, items });
                                drop(guard);
                                r_primed.store(true, Ordering::Relaxed);
                                r_diag_tx.send_modify(|v| *v = v.wrapping_add(1));
                            }
                        }
                    }
                }
            }
            r_alive.store(false, Ordering::Relaxed);
            let mut guard = r_pending.lock().expect("lsp pending poisoned");
            guard.clear();
            drop(guard);
            r_diag_tx.send_modify(|v| *v = v.wrapping_add(1));
        });

        let now = Instant::now();
        let client = Arc::new(Self {
            child: Mutex::new(Some(child)),
            write_tx,
            pending_responses,
            diagnostics,
            diag_tx,
            doc_versions,
            next_id: AtomicI64::new(1),
            alive,
            supports_pull_diagnostics: AtomicBool::new(false),
            primed,
            started_at: Mutex::new(now),
            last_used_at: Mutex::new(now),
        });

        client.initialize(workspace_root, init_budget).await?;
        Ok(client)
    }

    async fn send_request(
        &self,
        method: &str,
        params: Value,
        budget: Duration,
    ) -> Result<Value, String> {
        self.touch();
        let req_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            self.pending_responses
                .lock()
                .expect("lsp pending poisoned")
                .insert(req_id, tx);
        }
        let req = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": method,
            "params": params,
        });
        if self.write_tx.send(req).is_err() {
            self.pending_responses
                .lock()
                .expect("lsp pending poisoned")
                .remove(&req_id);
            self.alive.store(false, Ordering::Relaxed);
            return Err(format!("LSP stdin closed during {method}"));
        }

        let timeout = budget.max(Duration::from_millis(100));
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_)) => Err(format!("LSP closed before replying to {method}")),
            Err(_) => {
                self.pending_responses
                    .lock()
                    .expect("lsp pending poisoned")
                    .remove(&req_id);
                Err(format!("LSP {method} timed out"))
            }
        }
    }

    async fn initialize(&self, workspace_root: &Path, budget: Duration) -> Result<(), String> {
        let root_uri = path_to_file_uri(workspace_root);
        let ws_name = workspace_root
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workspace");
        let resp = self
            .send_request(
                "initialize",
                json!({
                    "processId": std::process::id(),
                    "rootUri": root_uri,
                    "workspaceFolders": [{
                        "uri": root_uri,
                        "name": ws_name
                    }],
                    "capabilities": {
                        "workspace": {
                            "workspaceFolders": true,
                            "configuration": true
                        },
                        "textDocument": {
                            "synchronization": {
                                "dynamicRegistration": false,
                                "didSave": true,
                                "willSave": false,
                                "willSaveWaitUntil": false,
                                "openClose": true,
                                "change": 1
                            },
                            "publishDiagnostics": {
                                "relatedInformation": false
                            },
                            "diagnostic": {
                                "dynamicRegistration": false
                            }
                        }
                    },
                    "clientInfo": {
                        "name": "astmora",
                        "version": "0.1.0"
                    }
                }),
                budget.max(Duration::from_millis(500)),
            )
            .await?;

        let supports_pull = resp
            .pointer("/result/capabilities/diagnosticProvider")
            .is_some_and(|v| !v.is_null() && v != &Value::Bool(false));
        self.supports_pull_diagnostics
            .store(supports_pull, Ordering::Relaxed);

        let _ = self.write_tx.send(json!({
            "jsonrpc": "2.0",
            "method": "initialized",
            "params": {}
        }));
        Ok(())
    }

    async fn request_pull_diagnostics(
        &self,
        uri: &str,
        budget: Duration,
    ) -> Option<Vec<RawLspDiagnostic>> {
        let resp = self
            .send_request(
                "textDocument/diagnostic",
                json!({
                    "textDocument": { "uri": uri }
                }),
                budget,
            )
            .await
            .ok()?;
        if let Some(err) = resp.get("error") {
            let code = err.get("code").and_then(Value::as_i64).unwrap_or_default();
            // -32601 MethodNotFound -> server does not actually support pull diagnostics
            if code == -32601 {
                self.supports_pull_diagnostics
                    .store(false, Ordering::Relaxed);
            }
            return None;
        }
        let result = resp.get("result")?;
        if result.get("kind").and_then(Value::as_str) == Some("unchanged") {
            return None;
        }
        result
            .get("items")
            .map(|_| parse_diagnostic_array(result, "items"))
    }

    async fn sync_file_and_collect(
        &self,
        file_path: &Path,
        display_path: &str,
        wait_budget: Duration,
    ) -> Vec<EditDiagnostic> {
        if !self.is_alive() {
            return Vec::new();
        }
        let Ok(text) = std::fs::read_to_string(file_path) else {
            return Vec::new();
        };
        let Some(language_id) = LspLanguage::document_language_id(file_path) else {
            return Vec::new();
        };
        let uri = path_to_file_uri(file_path);
        let uri_key = canonical_uri_key(&uri);

        // Subscribe BEFORE checking prev_rev and BEFORE sending notifications so fast replies cannot race.
        let mut diag_rx = self.diag_tx.subscribe();
        let (prev_rev, prev_items) = {
            let guard = self.diagnostics.lock().expect("lsp diags poisoned");
            guard
                .get(&uri_key)
                .map(|d| (d.rev, d.items.clone()))
                .unwrap_or((0, Vec::new()))
        };

        let (version, already_open) = {
            let mut versions = self.doc_versions.lock().expect("lsp versions poisoned");
            match versions.get_mut(&uri_key) {
                Some(v) => {
                    *v += 1;
                    (*v, true)
                }
                None => {
                    versions.insert(uri_key.clone(), 1);
                    (1, false)
                }
            }
        };

        let notification = if already_open {
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didChange",
                "params": {
                    "textDocument": { "uri": uri, "version": version },
                    "contentChanges": [{ "text": text }]
                }
            })
        } else {
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": uri,
                        "languageId": language_id,
                        "version": version,
                        "text": text
                    }
                }
            })
        };

        if self.write_tx.send(notification).is_err() {
            self.alive.store(false, Ordering::Relaxed);
            return Vec::new();
        }
        let _ = self.write_tx.send(json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didSave",
            "params": {
                "textDocument": { "uri": uri },
                "text": text
            }
        }));

        let deadline = Instant::now() + wait_budget;
        if self.supports_pull_diagnostics.load(Ordering::Relaxed) {
            // Pull diagnostics (LSP 3.17): rust-analyzer analyzes the document and returns current items.
            let pull_budget = wait_budget.min(Duration::from_millis(2500));
            if let Some(pulled) = self.request_pull_diagnostics(&uri, pull_budget).await {
                if !pulled.is_empty() {
                    self.primed.store(true, Ordering::Relaxed);
                    return Self::format_diagnostics(display_path, &pulled);
                }
                if self.is_warmed() {
                    // Server is already warmed and pull diagnostics returned clean.
                    // If the document previously had pushed errors, wait up to `deadline` for a
                    // fresh post-edit push that differs from `prev_items` (ignoring stale overlapping
                    // pre-save flycheck pushes); otherwise exit quickly after a short 250ms grace.
                    let had_prev_errors = !prev_items.is_empty();
                    let fast_deadline = if had_prev_errors {
                        deadline
                    } else {
                        deadline.min(Instant::now() + Duration::from_millis(250))
                    };
                    loop {
                        let fresh_entry = {
                            let guard = self.diagnostics.lock().expect("lsp diags poisoned");
                            guard.get(&uri_key).and_then(|entry| {
                                (entry.rev > prev_rev
                                    && (!had_prev_errors || entry.items != prev_items))
                                    .then(|| entry.items.clone())
                            })
                        };
                        if let Some(items) = fresh_entry {
                            return Self::format_diagnostics(display_path, &items);
                        }
                        if !self.is_alive() {
                            break;
                        }
                        let rem = fast_deadline.saturating_duration_since(Instant::now());
                        if rem.is_zero() {
                            break;
                        }
                        if tokio::time::timeout(rem, diag_rx.changed()).await.is_err() {
                            break;
                        }
                    }
                    // No newer post-edit push superseded `prev_items`: trust clean `pull` result.
                    return Vec::new();
                }
            }
        }

        loop {
            let current_rev = self
                .diagnostics
                .lock()
                .expect("lsp diags poisoned")
                .get(&uri_key)
                .map(|d| d.rev)
                .unwrap_or(0);
            if current_rev > prev_rev || !self.is_alive() {
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(now);
            match tokio::time::timeout(remaining, diag_rx.changed()).await {
                Ok(Ok(())) => continue,
                _ => break,
            }
        }

        // If `publishDiagnostics` never pushed an error (or pushed an empty bootstrap snapshot) while
        // pull diagnostics are supported and budget remains, do one final pull retry.
        let mut items = self
            .diagnostics
            .lock()
            .expect("lsp diags poisoned")
            .get(&uri_key)
            .filter(|entry| entry.rev > prev_rev)
            .map(|entry| entry.items.clone())
            .unwrap_or_default();
        if !items.is_empty() {
            self.primed.store(true, Ordering::Relaxed);
        }
        if items.is_empty()
            && self.supports_pull_diagnostics.load(Ordering::Relaxed)
            && Instant::now() < deadline
        {
            let rem = deadline.saturating_duration_since(Instant::now());
            if let Some(pulled) = self.request_pull_diagnostics(&uri, rem).await {
                if !pulled.is_empty() {
                    self.primed.store(true, Ordering::Relaxed);
                }
                items = pulled;
            }
        }
        Self::format_diagnostics(display_path, &items)
    }

    async fn warm_seed_file(&self, file_path: &Path, wait_budget: Duration) {
        if !self.is_alive() || self.is_primed() {
            return;
        }
        let Ok(text) = std::fs::read_to_string(file_path) else {
            return;
        };
        let Some(language_id) = LspLanguage::document_language_id(file_path) else {
            return;
        };
        let uri = path_to_file_uri(file_path);
        let uri_key = canonical_uri_key(&uri);
        let mut diag_rx = self.diag_tx.subscribe();
        let should_open = {
            let mut versions = self.doc_versions.lock().expect("lsp versions poisoned");
            if versions.contains_key(&uri_key) {
                false
            } else {
                versions.insert(uri_key, 1);
                true
            }
        };
        if should_open
            && self
                .write_tx
                .send(json!({
                    "jsonrpc": "2.0",
                    "method": "textDocument/didOpen",
                    "params": {
                        "textDocument": {
                            "uri": uri,
                            "languageId": language_id,
                            "version": 1,
                            "text": text
                        }
                    }
                }))
                .is_err()
        {
            self.alive.store(false, Ordering::Relaxed);
            return;
        }
        let deadline = Instant::now() + wait_budget;
        while !self.is_primed() && self.is_alive() {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            if !matches!(
                tokio::time::timeout(rem, diag_rx.changed()).await,
                Ok(Ok(()))
            ) {
                break;
            }
        }
    }

    fn ensure_file_synced(&self, file_path: &Path) {
        if !self.is_alive() {
            return;
        }
        self.touch();
        let Ok(text) = std::fs::read_to_string(file_path) else {
            return;
        };
        let Some(language_id) = LspLanguage::document_language_id(file_path) else {
            return;
        };
        let uri = path_to_file_uri(file_path);
        let uri_key = canonical_uri_key(&uri);
        let (method, params) = {
            let mut versions = self.doc_versions.lock().expect("lsp versions poisoned");
            if let Some(ver) = versions.get_mut(&uri_key) {
                *ver += 1;
                (
                    "textDocument/didChange",
                    json!({
                        "textDocument": { "uri": uri, "version": *ver },
                        "contentChanges": [{ "text": text }]
                    }),
                )
            } else {
                versions.insert(uri_key, 1);
                (
                    "textDocument/didOpen",
                    json!({
                        "textDocument": {
                            "uri": uri,
                            "languageId": language_id,
                            "version": 1,
                            "text": text
                        }
                    }),
                )
            }
        };
        if self
            .write_tx
            .send(json!({
                "jsonrpc": "2.0",
                "method": method,
                "params": params
            }))
            .is_err()
        {
            self.alive.store(false, Ordering::Relaxed);
        }
    }

    fn format_diagnostics(display_path: &str, items: &[RawLspDiagnostic]) -> Vec<EditDiagnostic> {
        items
            .iter()
            .map(|raw| EditDiagnostic {
                path: display_path.to_owned(),
                line: raw.line,
                col: raw.col,
                severity: raw.severity.clone(),
                message: raw.message.clone(),
                source: raw.source.clone(),
            })
            .collect()
    }
}

const PY_AST_CHECK_SCRIPT: &str = r#"import ast, json, sys
out = []
for p in sys.argv[1:]:
    try:
        with open(p, 'r', encoding='utf-8', errors='replace') as f:
            src = f.read()
        ast.parse(src, filename=p)
    except SyntaxError as e:
        out.append({'path': p, 'line': int(e.lineno or 1), 'col': int(e.offset or 1), 'msg': str(e.msg or e)})
    except OSError:
        pass
print(json.dumps(out))
"#;

async fn check_python_ast_diagnostics(
    workspace_root: &Path,
    paths: &[PathBuf],
    budget: Duration,
) -> Vec<EditDiagnostic> {
    if paths.is_empty() || budget.is_zero() {
        return Vec::new();
    }
    let Some(python_bin) = find_binary_in_path("python3").or_else(|| find_binary_in_path("python"))
    else {
        return Vec::new();
    };
    let mut cmd = Command::new(python_bin);
    cmd.arg("-B")
        .arg("-c")
        .arg(PY_AST_CHECK_SCRIPT)
        .args(paths)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let Ok(Ok(out)) = tokio::time::timeout(budget, cmd.output()).await else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let Ok(items) = serde_json::from_slice::<Vec<Value>>(&out.stdout) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|item| {
            let raw_path = item.get("path")?.as_str()?;
            let line = item.get("line").and_then(Value::as_u64).unwrap_or(1).max(1) as usize;
            let col = item.get("col").and_then(Value::as_u64).unwrap_or(1).max(1) as usize;
            let message = item
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or("SyntaxError")
                .to_owned();
            Some(EditDiagnostic {
                path: format_display_path(workspace_root, Path::new(raw_path)),
                line,
                col,
                severity: "error".to_owned(),
                message,
                source: "python-ast".to_owned(),
            })
        })
        .collect()
}

fn parse_go_diagnostic_line(
    workspace_root: &Path,
    line: &str,
    source: &str,
) -> Option<EditDiagnostic> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let trimmed = trimmed
        .strip_prefix("vet: ")
        .unwrap_or(trimmed)
        .trim_start();
    let go_marker = trimmed.find(".go:")?;
    let raw_file_part = &trimmed[..go_marker + 3];
    let file_part = raw_file_part
        .strip_prefix("./")
        .or_else(|| raw_file_part.strip_prefix(".\\"))
        .unwrap_or(raw_file_part);
    let rest = &trimmed[go_marker + 4..];

    let mut parts = rest.splitn(3, ':');
    let line_num = parts.next()?.trim().parse::<usize>().ok()?.max(1);
    let second = parts.next()?.trim();
    let (col_num, message) = match second.parse::<usize>() {
        Ok(col) => {
            let msg = parts.next()?.trim();
            (col.max(1), msg)
        }
        Err(_) => {
            let msg = match parts.next() {
                Some(tail) => format!("{second}:{tail}").trim().to_owned(),
                None => second.to_owned(),
            };
            let resolved = {
                let p = Path::new(file_part);
                if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    workspace_root.join(p)
                }
            };
            if msg.is_empty() {
                return None;
            }
            return Some(EditDiagnostic {
                path: format_display_path(workspace_root, &resolved),
                line: line_num,
                col: 1,
                severity: "error".to_owned(),
                message: msg,
                source: source.to_owned(),
            });
        }
    };
    if message.is_empty() {
        return None;
    }
    let resolved = {
        let p = Path::new(file_part);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            workspace_root.join(p)
        }
    };
    Some(EditDiagnostic {
        path: format_display_path(workspace_root, &resolved),
        line: line_num,
        col: col_num,
        severity: "error".to_owned(),
        message: message.to_owned(),
        source: source.to_owned(),
    })
}

async fn check_go_fallback_diagnostics(
    workspace_root: &Path,
    paths: &[PathBuf],
    budget: Duration,
) -> Vec<EditDiagnostic> {
    if paths.is_empty() || budget.is_zero() {
        return Vec::new();
    }

    let started = Instant::now();
    if let Some(gofmt_bin) = find_binary_in_path("gofmt") {
        let mut cmd = Command::new(gofmt_bin);
        cmd.arg("-e")
            .args(paths)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Ok(Ok(out)) =
            tokio::time::timeout(budget.min(Duration::from_millis(400)), cmd.output()).await
        {
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let mut diags = Vec::new();
                for line in stderr.lines() {
                    if let Some(d) = parse_go_diagnostic_line(workspace_root, line, "gofmt") {
                        diags.push(d);
                    }
                }
                if !diags.is_empty() {
                    return diags;
                }
            }
        }
    }

    let remaining = budget.saturating_sub(started.elapsed());
    if remaining.is_zero() || !workspace_root.join("go.mod").is_file() {
        return Vec::new();
    }
    let Some(go_bin) = find_binary_in_path("go") else {
        return Vec::new();
    };

    let mut pkg_targets: Vec<String> = Vec::new();
    for path in paths {
        let rel = path.strip_prefix(workspace_root).unwrap_or(path);
        let target = match rel.parent().and_then(|p| p.to_str()) {
            Some("") | None => ".".to_owned(),
            Some(dir) => format!("./{}", dir.replace('\\', "/")),
        };
        if !pkg_targets.contains(&target) {
            pkg_targets.push(target);
            if pkg_targets.len() >= 4 {
                break;
            }
        }
    }
    if pkg_targets.is_empty() {
        return Vec::new();
    }

    let mut cmd = Command::new(go_bin);
    cmd.arg("vet")
        .args(&pkg_targets)
        .current_dir(workspace_root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let Ok(Ok(out)) = tokio::time::timeout(remaining, cmd.output()).await else {
        return Vec::new();
    };
    if out.status.success() {
        return Vec::new();
    }

    let stderr = String::from_utf8_lossy(&out.stderr);
    let mut diags = Vec::new();
    for line in stderr.lines() {
        if let Some(d) = parse_go_diagnostic_line(workspace_root, line, "go-vet") {
            if !diags.contains(&d) {
                diags.push(d);
            }
        }
    }
    diags
}

const JS_TS_SYNTAX_CHECK_SCRIPT: &str = r#"
const fs = require('node:fs');
const path = require('node:path');
const mod = require('node:module');
const vm = require('node:vm');
const { spawnSync } = require('node:child_process');
const wsRoot = path.resolve(process.argv[1] || process.cwd());
const tsCache = new Map();
function findTs(filePath) {
  let dir = path.dirname(path.resolve(filePath));
  const visited = [];
  while (true) {
    if (tsCache.has(dir)) {
      const hit = tsCache.get(dir);
      for (const v of visited) tsCache.set(v, hit);
      return hit;
    }
    visited.push(dir);
    try {
      const pkg = path.join(dir, 'node_modules', 'typescript', 'package.json');
      if (fs.existsSync(pkg)) {
        const req = mod.createRequire(pkg);
        const ts = req('typescript');
        for (const v of visited) tsCache.set(v, ts);
        return ts;
      }
    } catch {}
    const parent = path.dirname(dir);
    if (dir === wsRoot || parent === dir) break;
    dir = parent;
  }
  for (const v of visited) tsCache.set(v, null);
  return null;
}
function parseNodeErrorLoc(text, fallbackMsg) {
  const lines = String(text || '').split(/\r?\n/);
  let line = 1;
  let col = 1;
  let msg = fallbackMsg || 'SyntaxError';
  const hdr = lines[0] && lines[0].match(/:(\d+)$/);
  if (hdr) line = Math.max(1, parseInt(hdr[1], 10) || 1);
  for (let i = 1; i < Math.min(lines.length, 8); i++) {
    if (/^[ \t]*\^+[ \t]*$/.test(lines[i])) {
      col = lines[i].indexOf('^') + 1;
      break;
    }
  }
  for (const l of lines) {
    const m = l.match(/^(?:SyntaxError(?:\s*\[[^\]]+\])?|Error):\s*(.+)$/);
    if (m && m[1]) {
      msg = m[1].trim();
      break;
    }
  }
  return { line, col, msg };
}
function stripShebang(src) {
  return src.startsWith('#!') ? '//' + src.slice(2) : src;
}
function nodeCheckSpawn(p) {
  const res = spawnSync(process.execPath, ['--check', p], { encoding: 'utf8', timeout: 400 });
  if (res.status !== 0 && !res.error) {
    return parseNodeErrorLoc(res.stderr || res.stdout, 'SyntaxError');
  }
  return null;
}
function tryScriptParse(clean, p) {
  try {
    new vm.Script(clean, { filename: p });
    return null;
  } catch (e) {
    if (e && /Illegal return statement/.test(e.message || '')) {
      const wrapped = '(function(exports,require,module,__filename,__dirname){' + clean + '\n});';
      try {
        new vm.Script(wrapped, { filename: p });
        return null;
      } catch (e2) {
        return e2;
      }
    }
    return e;
  }
}
function tryEsmParse(clean, p) {
  try {
    new vm.SourceTextModule(clean, { identifier: p });
    return null;
  } catch (e) {
    return e;
  }
}
function resolveEsmFailure(clean, p, modErr) {
  if (typeof mod.stripTypeScriptTypes === 'function') {
    try {
      mod.stripTypeScriptTypes(clean, { mode: 'strip', sourceUrl: p });
    } catch (e) {
      if (e && e.code === 'ERR_INVALID_TYPESCRIPT_SYNTAX') {
        return parseNodeErrorLoc(e.stack, e.message);
      }
    }
  }
  const sp = nodeCheckSpawn(p);
  if (sp) return sp;
  return { line: 1, col: 1, msg: (modErr && modErr.message) || 'SyntaxError' };
}
const ESM_HINT_RE = /Cannot use import statement|Unexpected token 'export'|Unexpected token 'import'|await is only valid/;
const out = [];
for (const p of process.argv.slice(2)) {
  let src;
  try {
    src = fs.readFileSync(p, 'utf8');
  } catch {
    continue;
  }
  const ext = path.extname(p).toLowerCase();
  const ts = findTs(p);
  if (ts && typeof ts.createSourceFile === 'function') {
    const sk = ts.ScriptKind || {};
    const kind = ext === '.tsx' ? sk.TSX
      : ext === '.jsx' ? sk.JSX
      : (ext === '.js' || ext === '.mjs' || ext === '.cjs') ? sk.JS
      : sk.TS;
    try {
      const sf = ts.createSourceFile(p, src, ts.ScriptTarget ? ts.ScriptTarget.Latest : 99, false, kind);
      const pd = Array.isArray(sf && sf.parseDiagnostics) ? sf.parseDiagnostics : [];
      for (const d of pd.slice(0, 6)) {
        const pos = typeof d.start === 'number' ? d.start : 0;
        const lc = typeof sf.getLineAndCharacterOfPosition === 'function'
          ? sf.getLineAndCharacterOfPosition(pos)
          : { line: 0, character: 0 };
        const msg = typeof ts.flattenDiagnosticMessageText === 'function'
          ? ts.flattenDiagnosticMessageText(d.messageText, ' ')
          : String((d.messageText && d.messageText.messageText) || d.messageText || 'Syntax error');
        out.push({ path: p, line: (lc.line || 0) + 1, col: (lc.character || 0) + 1, msg, source: 'ts-parse' });
      }
      continue;
    } catch {}
  }
  if (ext === '.js' || ext === '.mjs' || ext === '.cjs') {
    const clean = stripShebang(src);
    if (typeof vm.SourceTextModule !== 'function') {
      const sp = nodeCheckSpawn(p);
      if (sp) out.push({ path: p, line: sp.line, col: sp.col, msg: sp.msg, source: 'node-check' });
    } else if (ext === '.cjs') {
      const scriptErr = tryScriptParse(clean, p);
      if (scriptErr) {
        const loc = parseNodeErrorLoc(scriptErr.stack, scriptErr.message);
        out.push({ path: p, line: loc.line, col: loc.col, msg: loc.msg, source: 'node-check' });
      }
    } else if (ext === '.mjs') {
      const modErr = tryEsmParse(clean, p);
      if (modErr) {
        const loc = resolveEsmFailure(clean, p, modErr);
        out.push({ path: p, line: loc.line, col: loc.col, msg: loc.msg, source: 'node-check' });
      }
    } else {
      const scriptErr = tryScriptParse(clean, p);
      if (scriptErr) {
        const modErr = tryEsmParse(clean, p);
        if (modErr) {
          const loc = ESM_HINT_RE.test(scriptErr.message || '')
            ? resolveEsmFailure(clean, p, modErr)
            : parseNodeErrorLoc(scriptErr.stack, scriptErr.message);
          out.push({ path: p, line: loc.line, col: loc.col, msg: loc.msg, source: 'node-check' });
        }
      }
    }
  } else if ((ext === '.ts' || ext === '.mts' || ext === '.cts') && typeof mod.stripTypeScriptTypes === 'function') {
    try {
      mod.stripTypeScriptTypes(src, { mode: 'strip', sourceUrl: p });
    } catch (e) {
      if (e && e.code === 'ERR_INVALID_TYPESCRIPT_SYNTAX') {
        const loc = parseNodeErrorLoc(e.stack, e.message);
        out.push({ path: p, line: loc.line, col: loc.col, msg: loc.msg, source: 'node-ts' });
      }
    }
  }
}
process.stdout.write(JSON.stringify(out));
"#;

fn find_nearest_manifest_dir(
    start_dir: &Path,
    workspace_root: &Path,
    manifest: &str,
) -> Option<PathBuf> {
    let ws = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    let mut cur = start_dir
        .canonicalize()
        .unwrap_or_else(|_| start_dir.to_path_buf());
    loop {
        if cur.join(manifest).is_file() {
            return Some(cur);
        }
        if cur == ws {
            break;
        }
        let Some(parent) = cur.parent() else {
            break;
        };
        cur = parent.to_path_buf();
    }
    if ws.join(manifest).is_file() {
        Some(ws)
    } else {
        None
    }
}

fn prioritize_edited_file_diagnostics(
    diags: &mut Vec<EditDiagnostic>,
    edited_display_paths: &HashSet<String>,
) {
    diags.sort_by(|a, b| {
        let a_hit = usize::from(!edited_display_paths.contains(&a.path));
        let b_hit = usize::from(!edited_display_paths.contains(&b.path));
        let a_sev = usize::from(a.severity != "error");
        let b_sev = usize::from(b.severity != "error");
        a_hit
            .cmp(&b_hit)
            .then_with(|| a_sev.cmp(&b_sev))
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.col.cmp(&b.col))
    });
}

fn diagnostic_entry_to_edit_diag(
    entry: super::symbols::DiagnosticEntry,
    source: &str,
) -> EditDiagnostic {
    let message = match entry.code {
        Some(code) if !code.is_empty() => format!("{code}: {}", entry.message),
        _ => entry.message,
    };
    EditDiagnostic {
        path: entry.file,
        line: entry.line.max(1),
        col: entry.column.max(1),
        severity: entry.severity,
        message,
        source: source.to_owned(),
    }
}

fn is_ts_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "ts" | "tsx" | "mts" | "cts"
            )
        })
}

fn strip_jsonc_comments_and_trailing_commas(raw: &str) -> String {
    let mut no_comments = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut in_string = false;
    let mut escape = false;

    while let Some(ch) = chars.next() {
        if in_string {
            no_comments.push(ch);
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            no_comments.push(ch);
            continue;
        }
        if ch == '/' {
            if matches!(chars.peek(), Some('/')) {
                chars.next();
                while let Some(next_ch) = chars.next() {
                    if next_ch == '\n' {
                        no_comments.push('\n');
                        break;
                    }
                }
                continue;
            }
            if matches!(chars.peek(), Some('*')) {
                chars.next();
                let mut prev_star = false;
                for next_ch in chars.by_ref() {
                    if next_ch == '\n' {
                        no_comments.push('\n');
                    }
                    if prev_star && next_ch == '/' {
                        break;
                    }
                    prev_star = next_ch == '*';
                }
                continue;
            }
        }
        no_comments.push(ch);
    }

    let mut clean = String::with_capacity(no_comments.len());
    let mut in_str = false;
    let mut esc = false;
    let bytes = no_comments.as_bytes();
    let mut idx = 0usize;
    while idx < no_comments.len() {
        let ch = no_comments[idx..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        if in_str {
            clean.push(ch);
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
            idx += ch_len;
            continue;
        }
        if ch == '"' {
            in_str = true;
            clean.push(ch);
            idx += ch_len;
            continue;
        }
        if ch == ',' {
            let mut look = idx + ch_len;
            while look < bytes.len() && bytes[look].is_ascii_whitespace() {
                look += 1;
            }
            if look < bytes.len() && matches!(bytes[look], b'}' | b']') {
                idx += ch_len;
                continue;
            }
        }
        clean.push(ch);
        idx += ch_len;
    }
    clean
}

fn is_ts_test_path(path: &Path) -> bool {
    let norm = path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    norm.contains(".test.")
        || norm.contains(".spec.")
        || norm.contains("/tests/")
        || norm.contains("/__tests__/")
}

/// Resolve solution-style root `tsconfig.json` (`"files": []` + `"references": [...]`)
/// to the most relevant concrete child tsconfig matching `edited_paths`.
pub(crate) fn resolve_effective_tsconfig(tsconfig_dir: &Path, edited_paths: &[PathBuf]) -> PathBuf {
    let root_cfg = tsconfig_dir.join("tsconfig.json");
    let Ok(raw) = std::fs::read_to_string(&root_cfg) else {
        return root_cfg;
    };
    let clean = strip_jsonc_comments_and_trailing_commas(&raw);
    let Ok(val) = serde_json::from_str::<Value>(&clean) else {
        return root_cfg;
    };

    let files_empty = val
        .get("files")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.is_empty());
    let Some(refs) = val.get("references").and_then(Value::as_array) else {
        return root_cfg;
    };
    if !files_empty || refs.is_empty() {
        return root_cfg;
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    for item in refs {
        let Some(ref_path) = item
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let joined = tsconfig_dir.join(ref_path);
        let resolved = if joined.is_dir() {
            let child = joined.join("tsconfig.json");
            child.is_file().then_some(child)
        } else if joined.is_file() {
            Some(joined)
        } else if joined.extension().is_none() {
            let with_json = joined.with_extension("json");
            with_json.is_file().then_some(with_json)
        } else {
            None
        };
        if let Some(p) = resolved {
            if !candidates.contains(&p) {
                candidates.push(p);
            }
        }
    }
    if candidates.is_empty() {
        return root_cfg;
    }

    let canon_root_dir = tsconfig_dir
        .canonicalize()
        .unwrap_or_else(|_| tsconfig_dir.to_path_buf());
    let root_depth = canon_root_dir.components().count();
    let edited_canon: Vec<PathBuf> = edited_paths
        .iter()
        .map(|p| p.canonicalize().unwrap_or_else(|_| p.clone()))
        .collect();
    let any_test = edited_paths.iter().any(|p| is_ts_test_path(p));

    let mut best_idx = 0usize;
    let mut best_score = i64::MIN;
    for (idx, cand) in candidates.iter().enumerate() {
        let cand_dir = cand
            .parent()
            .map(|p| p.canonicalize().unwrap_or_else(|_| p.to_path_buf()))
            .unwrap_or_else(|| canon_root_dir.clone());
        let cand_depth = cand_dir.components().count();
        let ancestor_depth = edited_canon
            .iter()
            .filter(|ep| ep.starts_with(&cand_dir))
            .map(|_| cand_depth)
            .max();
        let dir_score = match ancestor_depth {
            Some(d) if d > root_depth => 10_000 + (d as i64) * 100,
            Some(_) => 2_000,
            None => 0,
        };

        let fname = cand
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_spec = fname.contains("spec") || fname.contains("test");
        let is_build = fname.contains("build")
            || fname.contains("app")
            || fname.contains("src")
            || fname.contains("lib");
        let role_score = if any_test {
            if is_spec {
                500
            } else if is_build {
                100
            } else {
                250
            }
        } else if is_build {
            500
        } else if !is_spec {
            350
        } else {
            100
        };

        let total = dir_score + role_score;
        if total > best_score {
            best_score = total;
            best_idx = idx;
        }
    }

    candidates.swap_remove(best_idx)
}

async fn check_ts_js_fallback_diagnostics(
    workspace_root: &Path,
    paths: &[PathBuf],
    budget: Duration,
) -> Vec<EditDiagnostic> {
    if paths.is_empty() || budget.is_zero() {
        return Vec::new();
    }
    let started = Instant::now();

    // Tier 1: Fast syntax parse (<100ms typical) via workspace `typescript` or Node built-ins.
    if let Some(node_bin) = find_binary_in_path("node") {
        let mut cmd = Command::new(&node_bin);
        cmd.arg("--no-warnings")
            .arg("--experimental-vm-modules")
            .arg("-e")
            .arg(JS_TS_SYNTAX_CHECK_SCRIPT)
            .arg(workspace_root)
            .args(paths)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let has_tsconfig =
            find_nearest_manifest_dir(workspace_root, workspace_root, "tsconfig.json").is_some()
                || paths.iter().any(|p| {
                    let start_dir = p.parent().unwrap_or(workspace_root);
                    find_nearest_manifest_dir(start_dir, workspace_root, "tsconfig.json").is_some()
                });
        let tier1_budget = if has_tsconfig {
            budget.min(Duration::from_millis(1200))
        } else {
            budget
        };
        if let Ok(Ok(out)) = tokio::time::timeout(tier1_budget, cmd.output()).await {
            if out.status.success() {
                if let Ok(items) = serde_json::from_slice::<Vec<Value>>(&out.stdout) {
                    let syntax_diags: Vec<EditDiagnostic> = items
                        .into_iter()
                        .filter_map(|item| {
                            let raw_path = item.get("path")?.as_str()?;
                            let line = item.get("line").and_then(Value::as_u64).unwrap_or(1).max(1)
                                as usize;
                            let col = item.get("col").and_then(Value::as_u64).unwrap_or(1).max(1)
                                as usize;
                            let message = item
                                .get("msg")
                                .and_then(Value::as_str)
                                .unwrap_or("SyntaxError")
                                .to_owned();
                            let source = item
                                .get("source")
                                .and_then(Value::as_str)
                                .unwrap_or("node-check")
                                .to_owned();
                            Some(EditDiagnostic {
                                path: format_display_path(workspace_root, Path::new(raw_path)),
                                line,
                                col,
                                severity: "error".to_owned(),
                                message,
                                source,
                            })
                        })
                        .collect();
                    if !syntax_diags.is_empty() {
                        return syntax_diags;
                    }
                }
            }
        }
    }

    // Tier 2: Semantic `tsc --noEmit` check when syntax is clean and `tsconfig.json` + `tsc` exist.
    let remaining = budget.saturating_sub(started.elapsed());
    if remaining < Duration::from_millis(150) {
        return Vec::new();
    }
    let Some(ts_path) = paths.iter().find(|p| is_ts_extension(p)) else {
        return Vec::new();
    };
    let start_dir = ts_path.parent().unwrap_or(workspace_root);
    let Some(tsconfig_dir) = find_nearest_manifest_dir(start_dir, workspace_root, "tsconfig.json")
    else {
        return Vec::new();
    };
    let effective_tsconfig = resolve_effective_tsconfig(&tsconfig_dir, paths);
    let tsc_cwd = effective_tsconfig.parent().unwrap_or(&tsconfig_dir);
    let Some(tsc_bin) = find_workspace_local_bin(tsc_cwd, workspace_root, "tsc")
        .or_else(|| find_workspace_local_bin(&tsconfig_dir, workspace_root, "tsc"))
        .or_else(|| find_binary_in_path("tsc"))
    else {
        return Vec::new();
    };

    let mut cmd = Command::new(&tsc_bin);
    cmd.args([
        "--noEmit",
        "--pretty",
        "false",
        "--incremental",
        "false",
        "-p",
    ])
    .arg(&effective_tsconfig)
    .current_dir(tsc_cwd)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    let Ok(Ok(out)) = tokio::time::timeout(remaining, cmd.output()).await else {
        return Vec::new();
    };
    if out.status.success() {
        return Vec::new();
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let parsed = super::symbols::parse_tsc_diagnostics(&stdout, &stderr, tsc_cwd, workspace_root);
    let edited_display_paths: HashSet<String> = paths
        .iter()
        .map(|p| format_display_path(workspace_root, p))
        .collect();
    let mut diags: Vec<EditDiagnostic> = parsed
        .into_iter()
        .filter(|d| d.severity == "error")
        .map(|d| diagnostic_entry_to_edit_diag(d, "tsc"))
        .collect();
    prioritize_edited_file_diagnostics(&mut diags, &edited_display_paths);
    diags
}

async fn check_rust_fallback_diagnostics(
    workspace_root: &Path,
    paths: &[PathBuf],
    budget: Duration,
) -> Vec<EditDiagnostic> {
    if paths.is_empty() || budget.is_zero() {
        return Vec::new();
    }
    let Some(rs_path) = paths.iter().find(|p| {
        p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("rs"))
    }) else {
        return Vec::new();
    };
    let start_dir = rs_path.parent().unwrap_or(workspace_root);
    let Some(cargo_dir) = find_nearest_manifest_dir(start_dir, workspace_root, "Cargo.toml") else {
        return Vec::new();
    };
    let Some(cargo_bin) = find_binary_in_path("cargo") else {
        return Vec::new();
    };

    let mut cmd = Command::new(&cargo_bin);
    cmd.args(["check", "--message-format=json", "--quiet"])
        .current_dir(&cargo_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let Ok(Ok(out)) = tokio::time::timeout(budget, cmd.output()).await else {
        return Vec::new();
    };
    if out.status.success() {
        return Vec::new();
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    let parsed = super::symbols::parse_cargo_json_diagnostics(&stdout, &cargo_dir, workspace_root);
    let edited_display_paths: HashSet<String> = paths
        .iter()
        .map(|p| format_display_path(workspace_root, p))
        .collect();
    let mut diags: Vec<EditDiagnostic> = parsed
        .into_iter()
        .filter(|d| d.severity == "error")
        .map(|d| diagnostic_entry_to_edit_diag(d, "cargo-check"))
        .collect();
    prioritize_edited_file_diagnostics(&mut diags, &edited_display_paths);
    diags
}

fn check_builtin_syntax_diagnostics(
    path: &Path,
    display_path: &str,
) -> Option<Vec<EditDiagnostic>> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "json" => {
            let Ok(text) = std::fs::read_to_string(path) else {
                return Some(Vec::new());
            };
            match serde_json::from_str::<Value>(&text) {
                Ok(_) => Some(Vec::new()),
                Err(err) => Some(vec![EditDiagnostic {
                    path: display_path.to_owned(),
                    line: err.line().max(1),
                    col: err.column().max(1),
                    severity: "error".to_owned(),
                    message: err.to_string(),
                    source: "json".to_owned(),
                }]),
            }
        }
        "yaml" | "yml" => {
            let Ok(text) = std::fs::read_to_string(path) else {
                return Some(Vec::new());
            };
            match serde_yaml_ng::from_str::<serde_yaml_ng::Value>(&text) {
                Ok(_) => Some(Vec::new()),
                Err(err) => {
                    let (line, col) = err
                        .location()
                        .map(|loc| (loc.line().max(1), loc.column().max(1)))
                        .unwrap_or((1, 1));
                    Some(vec![EditDiagnostic {
                        path: display_path.to_owned(),
                        line,
                        col,
                        severity: "error".to_owned(),
                        message: err.to_string(),
                        source: "yaml".to_owned(),
                    }])
                }
            }
        }
        _ => None,
    }
}

async fn write_lsp_frame<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    msg: &Value,
) -> std::io::Result<()> {
    let body = serde_json::to_vec(msg).map_err(std::io::Error::other)?;
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    writer.write_all(header.as_bytes()).await?;
    writer.write_all(&body).await?;
    writer.flush().await
}

async fn read_lsp_frame<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
) -> std::io::Result<Option<Value>> {
    let mut content_length: Option<usize> = None;
    let mut header_lines = 0usize;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        header_lines += 1;
        if header_lines > 32 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "too many LSP header lines",
            ));
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                if let Ok(len) = val.trim().parse::<usize>() {
                    content_length = Some(len);
                }
            }
        }
    }

    let Some(len) = content_length else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "missing Content-Length header",
        ));
    };
    if len == 0 || len > MAX_LSP_FRAME_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("invalid LSP Content-Length: {len}"),
        ));
    }

    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).await?;
    let parsed = serde_json::from_slice::<Value>(&body).map_err(std::io::Error::other)?;
    Ok(Some(parsed))
}

fn parse_publish_diagnostics(params: &Value) -> Vec<RawLspDiagnostic> {
    parse_diagnostic_array(params, "diagnostics")
}

fn parse_diagnostic_array(container: &Value, field: &str) -> Vec<RawLspDiagnostic> {
    let Some(arr) = container.get(field).and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let sev_code = item.get("severity").and_then(Value::as_u64).unwrap_or(1);
        let severity = match sev_code {
            1 => "error",
            2 => "warning",
            _ => continue,
        };
        let message = item
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .lines()
            .next()
            .unwrap_or("")
            .to_owned();
        if message.is_empty() {
            continue;
        }
        let start = &item["range"]["start"];
        let line = start.get("line").and_then(Value::as_u64).unwrap_or(0) as usize + 1;
        let col = start.get("character").and_then(Value::as_u64).unwrap_or(0) as usize + 1;
        let source = item
            .get("source")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("lsp")
            .to_owned();
        out.push(RawLspDiagnostic {
            line,
            col,
            severity: severity.to_owned(),
            message,
            source,
        });
    }
    out
}

fn dedup_and_tag_delta_diagnostics(
    baselines: &Mutex<HashMap<PathBuf, HashSet<(usize, String)>>>,
    workspace_root: &Path,
    edited_paths: &[PathBuf],
    diags: &mut Vec<EditDiagnostic>,
) {
    // 1. Deduplicate identical (path, line, message) entries and suppress fallback syntax
    //    duplicates when an AST diagnostic already reported the exact same line.
    let mut seen: HashSet<(String, usize, String)> = HashSet::new();
    diags.retain(|d| seen.insert((d.path.clone(), d.line, d.message.clone())));

    // 2. Compare against pre-edit baselines per edited file so newly introduced errors get
    //    highlighted (`[NEW] `) when pre-existing noise is also present, then refresh cache.
    let mut path_by_display: HashMap<String, PathBuf> = HashMap::new();
    for p in edited_paths {
        path_by_display.insert(format_display_path(workspace_root, p), p.clone());
    }

    let mut guard = baselines.lock().expect("lsp baselines poisoned");
    let mut new_sets: HashMap<PathBuf, HashSet<(usize, String)>> = HashMap::new();
    let mut file_has_preexisting: HashSet<String> = HashSet::new();

    for d in diags.iter() {
        if let Some(canon) = path_by_display.get(&d.path) {
            if let Some(base) = guard.get(canon) {
                if base.contains(&(d.line, d.message.clone())) {
                    file_has_preexisting.insert(d.path.clone());
                }
            }
            new_sets
                .entry(canon.clone())
                .or_default()
                .insert((d.line, d.message.clone()));
        }
    }

    for d in diags.iter_mut() {
        if file_has_preexisting.contains(&d.path) {
            if let Some(canon) = path_by_display.get(&d.path) {
                let was_preexisting = guard
                    .get(canon)
                    .is_some_and(|b| b.contains(&(d.line, d.message.clone())));
                if !was_preexisting && !d.message.starts_with("[NEW] ") {
                    d.message = format!("[NEW] {}", d.message);
                }
            }
        }
    }

    for p in edited_paths {
        let updated = new_sets.remove(p).unwrap_or_default();
        guard.insert(p.clone(), updated);
    }
}

fn parse_lsp_locations(workspace_root: &Path, result: &Value) -> Vec<Value> {
    let items: Vec<&Value> = if let Some(arr) = result.as_array() {
        arr.iter().collect()
    } else if result.is_object() {
        vec![result]
    } else {
        Vec::new()
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let (uri, range) = if let Some(target_uri) = item.get("targetUri").and_then(Value::as_str)
        {
            (
                target_uri,
                item.get("targetSelectionRange")
                    .or_else(|| item.get("targetRange")),
            )
        } else if let Some(u) = item.get("uri").and_then(Value::as_str) {
            (u, item.get("range"))
        } else {
            continue;
        };
        let Some(range) = range else {
            continue;
        };
        let line = range["start"]["line"].as_u64().unwrap_or(0) as usize + 1;
        let col = range["start"]["character"].as_u64().unwrap_or(0) as usize + 1;
        let end_line = range["end"]["line"].as_u64().unwrap_or(0) as usize + 1;
        let path_str = file_uri_to_display_path(workspace_root, uri);
        if seen.insert((path_str.clone(), line, col)) {
            out.push(json!({
                "path": path_str,
                "line": line,
                "end_line": end_line.max(line),
                "column": col,
                "source": "lsp",
            }));
        }
    }
    out
}

fn file_uri_to_display_path(workspace_root: &Path, uri: &str) -> String {
    if let Some(raw) = uri.strip_prefix("file://") {
        let decoded = raw.replace("%20", " ");
        let p = PathBuf::from(decoded);
        return format_display_path(workspace_root, &p);
    }
    uri.to_owned()
}

fn extract_lsp_hover_text(result: &Value) -> Option<String> {
    let contents = result.get("contents")?;
    let raw = match contents {
        Value::String(s) => s.clone(),
        Value::Object(map) => map
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        Value::Array(arr) => arr
            .iter()
            .filter_map(|v| match v {
                Value::String(s) => Some(s.as_str()),
                Value::Object(m) => m.get("value").and_then(Value::as_str),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.chars().take(1200).collect())
    }
}

fn sort_and_cap_diagnostics(diags: &mut Vec<EditDiagnostic>) {
    diags.sort_by(|a, b| {
        let a_new = usize::from(!a.message.starts_with("[NEW] "));
        let b_new = usize::from(!b.message.starts_with("[NEW] "));
        let a_rank = usize::from(a.severity != "error");
        let b_rank = usize::from(b.severity != "error");
        a_new
            .cmp(&b_new)
            .then_with(|| a_rank.cmp(&b_rank))
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.col.cmp(&b.col))
    });
    diags.truncate(MAX_REPORTED_DIAGNOSTICS);
}

fn format_display_path(workspace_root: &Path, path: &Path) -> String {
    path.strip_prefix(workspace_root)
        .unwrap_or(path)
        .display()
        .to_string()
}

pub(crate) fn find_binary_in_path(name: &str) -> Option<PathBuf> {
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    // Check standard developer toolchain directories often omitted from non-interactive daemon PATHs.
    let mut fallback_dirs: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        let home_path = PathBuf::from(home);
        fallback_dirs.push(home_path.join(".cargo").join("bin"));
        fallback_dirs.push(home_path.join("go").join("bin"));
        fallback_dirs.push(home_path.join(".local").join("bin"));
    }
    fallback_dirs.push(PathBuf::from("/usr/local/go/bin"));
    fallback_dirs.push(PathBuf::from("/opt/homebrew/bin"));
    for dir in fallback_dirs {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub(crate) fn find_workspace_local_bin(
    start_dir: &Path,
    workspace_root: &Path,
    bin_name: &str,
) -> Option<PathBuf> {
    let ws = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    let mut cur = start_dir
        .canonicalize()
        .unwrap_or_else(|_| start_dir.to_path_buf());
    loop {
        let bin_dir = cur.join("node_modules").join(".bin");
        let candidate = bin_dir.join(bin_name);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let cmd_candidate = bin_dir.join(format!("{bin_name}.cmd"));
            if cmd_candidate.is_file() {
                return Some(cmd_candidate);
            }
        }
        if cur == ws {
            break;
        }
        let Some(parent) = cur.parent() else {
            break;
        };
        cur = parent.to_path_buf();
    }
    let root_bin = ws.join("node_modules").join(".bin").join(bin_name);
    if root_bin.is_file() {
        Some(root_bin)
    } else {
        None
    }
}

fn path_to_file_uri(path: &Path) -> String {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let raw = canon.to_string_lossy();
    let mut encoded = String::with_capacity(raw.len() + 16);
    for b in raw.as_bytes() {
        match *b {
            b' ' => encoded.push_str("%20"),
            b'%' => encoded.push_str("%25"),
            b'#' => encoded.push_str("%23"),
            b'?' => encoded.push_str("%3F"),
            _ => encoded.push(*b as char),
        }
    }
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

fn canonical_uri_key(uri: &str) -> String {
    if let Some(rest) = uri.strip_prefix("file://") {
        let decoded = rest
            .replace("%20", " ")
            .replace("%23", "#")
            .replace("%3F", "?")
            .replace("%25", "%");
        let p = PathBuf::from(&decoded);
        if let Ok(canon) = p.canonicalize() {
            return canon.display().to_string();
        }
        return decoded;
    }
    uri.to_owned()
}

/// Returns true when `root` itself or a direct/2-level nested crate directory contains a
/// `Cargo.toml` manifest (covers multi-crate monorepos without a root `Cargo.toml`, e.g.
/// `astmora-core/Cargo.toml` or `astmora-app/server/Cargo.toml`).
pub fn has_cargo_manifest_in_tree(root: &Path) -> bool {
    if root.join("Cargo.toml").is_file() {
        return true;
    }
    let skip_dir = |name: &str| {
        name.starts_with('.')
            || matches!(
                name,
                "target" | "node_modules" | "dist" | "build" | "__pycache__" | "vendor"
            )
    };
    let Ok(entries) = std::fs::read_dir(root) else {
        return false;
    };
    for entry in entries.flatten().take(64) {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name();
        if name.to_str().is_some_and(skip_dir) {
            continue;
        }
        if path.join("Cargo.toml").is_file() {
            return true;
        }
        if let Ok(sub_entries) = std::fs::read_dir(&path) {
            for sub in sub_entries.flatten().take(24) {
                let sub_path = sub.path();
                if !sub_path.is_dir() {
                    continue;
                }
                if sub.file_name().to_str().is_some_and(skip_dir) {
                    continue;
                }
                if sub_path.join("Cargo.toml").is_file() {
                    return true;
                }
            }
        }
    }
    false
}

fn is_isolated_worktree_path(path: &Path) -> bool {
    let comps: Vec<&std::ffi::OsStr> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s),
            _ => None,
        })
        .collect();
    comps
        .windows(2)
        .any(|w| w[0] == ".astmora" && w[1] == "worktrees")
}

fn infer_worktree_repo_root(path: &Path) -> Option<PathBuf> {
    let mut cur = Some(path);
    while let Some(dir) = cur {
        if dir.file_name().and_then(|s| s.to_str()) == Some("worktrees") {
            let parent = dir.parent()?;
            if parent.file_name().and_then(|s| s.to_str()) == Some(".astmora") {
                return parent.parent().map(Path::to_path_buf);
            }
        }
        cur = dir.parent();
    }
    None
}

fn cargo_toml_defines_workspace(manifest_path: &Path) -> bool {
    std::fs::read_to_string(manifest_path)
        .ok()
        .is_some_and(|raw| {
            raw.lines()
                .any(|line| line.trim_start().starts_with("[workspace]"))
        })
}

/// Anchor Rust LSP servers to the narrowest owning Cargo workspace or standalone sub-crate
/// within `workspace_root`, preventing a single edit in a multi-crate monorepo from spawning
/// `rust-analyzer` across dozens of unrelated crates.
fn resolve_lsp_root_for_file(workspace_root: &Path, file_path: &Path, lang: LspLanguage) -> PathBuf {
    if lang != LspLanguage::Rust {
        return workspace_root.to_path_buf();
    }
    let mut nearest_crate: Option<PathBuf> = None;
    let mut workspace_crate: Option<PathBuf> = None;
    let mut cur = file_path.parent();
    while let Some(dir) = cur {
        if !dir.starts_with(workspace_root) {
            break;
        }
        let manifest = dir.join("Cargo.toml");
        if manifest.is_file() {
            if nearest_crate.is_none() {
                nearest_crate = Some(dir.to_path_buf());
            }
            if cargo_toml_defines_workspace(&manifest) {
                workspace_crate = Some(dir.to_path_buf());
            }
        }
        if dir == workspace_root {
            break;
        }
        cur = dir.parent();
    }
    workspace_crate
        .or(nearest_crate)
        .unwrap_or_else(|| workspace_root.to_path_buf())
}

fn augment_rust_lsp_env(
    workspace_root: &Path,
    lang: LspLanguage,
    extra_env: &[(String, String)],
) -> Vec<(String, String)> {
    let mut out = extra_env.to_vec();
    if lang != LspLanguage::Rust {
        return out;
    }
    let has_target_env = out.iter().any(|(k, _)| k == "CARGO_TARGET_DIR")
        || std::env::var_os("CARGO_TARGET_DIR").is_some();
    if !has_target_env {
        if let Some(repo_root) = infer_worktree_repo_root(workspace_root) {
            out.push((
                "CARGO_TARGET_DIR".to_owned(),
                repo_root.join("target").display().to_string(),
            ));
        }
    }
    out
}

fn drain_dead_or_idle_clients(
    clients: &mut HashMap<(PathBuf, LspLanguage), Arc<LspClient>>,
    idle_ttl: Duration,
) -> Vec<Arc<LspClient>> {
    let stale_keys: Vec<(PathBuf, LspLanguage)> = clients
        .iter()
        .filter(|(_, c)| !c.is_alive() || c.idle_elapsed() >= idle_ttl)
        .map(|(k, _)| k.clone())
        .collect();
    let mut removed = Vec::with_capacity(stale_keys.len());
    for key in stale_keys {
        if let Some(client) = clients.remove(&key) {
            removed.push(client);
        }
    }
    removed
}

fn count_clients_for_lang(
    clients: &HashMap<(PathBuf, LspLanguage), Arc<LspClient>>,
    lang: LspLanguage,
) -> usize {
    clients.keys().filter(|(_, l)| *l == lang).count()
}

fn oldest_client_key(
    clients: &HashMap<(PathBuf, LspLanguage), Arc<LspClient>>,
    lang_filter: Option<LspLanguage>,
) -> Option<(PathBuf, LspLanguage)> {
    clients
        .iter()
        .filter(|((_, l), _)| lang_filter.is_none_or(|want| *l == want))
        .min_by_key(|(_, c)| c.last_used())
        .map(|(k, _)| k.clone())
}

fn has_manifest_in_tree(workspace_root: &Path, manifest_name: &str) -> bool {
    if manifest_name == "Cargo.toml" {
        return has_cargo_manifest_in_tree(workspace_root);
    }
    if workspace_root.join(manifest_name).is_file() {
        return true;
    }
    if let Ok(entries) = std::fs::read_dir(workspace_root) {
        for entry in entries.flatten().take(32) {
            if entry.path().is_dir() && entry.path().join(manifest_name).is_file() {
                return true;
            }
        }
    }
    false
}

fn find_seed_source_file(workspace_root: &Path, lang: LspLanguage) -> Option<PathBuf> {
    let candidates: &[&str] = match lang {
        LspLanguage::Rust => &["src/lib.rs", "src/main.rs"],
        LspLanguage::TypeScript => &["src/index.ts", "src/main.ts", "index.ts", "src/app.ts"],
        LspLanguage::JavaScript => &["src/index.js", "index.js"],
        LspLanguage::Python => &["main.py", "app.py", "src/main.py"],
        LspLanguage::Go => &["main.go", "cmd/main.go"],
        LspLanguage::CCpp => &["src/main.cpp", "src/main.c", "main.cpp", "main.c"],
        LspLanguage::Java => &["src/main/java/Main.java", "Main.java"],
        LspLanguage::Kotlin => &["src/main/kotlin/Main.kt", "Main.kt"],
    };
    for rel in candidates {
        let p = workspace_root.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    let src_dir = workspace_root.join("src");
    let scan_root = if src_dir.is_dir() {
        src_dir
    } else {
        workspace_root.to_path_buf()
    };
    let Ok(entries) = std::fs::read_dir(scan_root) else {
        return None;
    };
    for entry in entries.flatten().take(48) {
        let p = entry.path();
        if p.is_file() && LspLanguage::from_path(&p) == Some(lang) {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn builtin_json_and_yaml_validators_report_line_and_column() {
        let dir = tempdir().unwrap();
        let bad_json = dir.path().join("broken.json");
        let good_json = dir.path().join("valid.json");
        let bad_yaml = dir.path().join("broken.yaml");

        std::fs::write(&bad_json, "{\n  \"a\": 1,\n}\n").unwrap();
        std::fs::write(&good_json, "{\"ok\": true}\n").unwrap();
        std::fs::write(&bad_yaml, "a: [1, 2\nb: 3\n").unwrap();

        let mgr = LspManager::new();
        let diags = mgr
            .collect_edit_diagnostics(
                dir.path(),
                &[bad_json, good_json, bad_yaml],
                Duration::from_millis(500),
            )
            .await;

        assert_eq!(diags.len(), 2, "expected 2 builtin errors, got {diags:?}");
        assert!(diags
            .iter()
            .any(|d| d.path == "broken.json" && d.source == "json" && d.line >= 2));
        assert!(diags
            .iter()
            .any(|d| d.path == "broken.yaml" && d.source == "yaml"));

        let mut out = ToolExecutionOutput::ok_json(json!({ "ok": true, "path": "broken.json" }));
        attach_diagnostics_to_output(&mut out, &diags);
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        assert_eq!(parsed["diagnostics"].as_array().unwrap().len(), 2);
        assert!(parsed["diagnostics_summary"]
            .as_str()
            .unwrap()
            .contains("broken.json"));
    }

    #[tokio::test]
    async fn stdio_json_rpc_lsp_client_collects_publish_diagnostics_on_open_and_change() {
        let node = find_binary_in_path("node").expect("node binary required for LSP stdio test");
        let dir = tempdir().unwrap();
        let server_js = dir.path().join("mock-lsp.mjs");
        let target_ts = dir.path().join("app.ts");

        // Minimal compliant Content-Length framed JSON-RPC 2.0 LSP server for TypeScript.
        std::fs::write(
            &server_js,
            r#"
let buf = Buffer.alloc(0);
function send(obj) {
  const body = Buffer.from(JSON.stringify(obj), 'utf8');
  process.stdout.write(`Content-Length: ${body.length}\r\n\r\n`);
  process.stdout.write(body);
}
function checkAndPublish(uri, text) {
  const diags = [];
  const idx = text.indexOf('TYPE_ERROR');
  if (idx !== -1) {
    const line = text.slice(0, idx).split('\n').length - 1;
    diags.push({
      range: { start: { line, character: 2 }, end: { line, character: 12 } },
      severity: 1,
      source: 'mock-ts',
      message: "Type 'string' is not assignable to type 'number'."
    });
  }
  send({
    jsonrpc: '2.0',
    method: 'textDocument/publishDiagnostics',
    params: { uri, diagnostics: diags }
  });
}
process.stdin.on('data', chunk => {
  buf = Buffer.concat([buf, chunk]);
  while (true) {
    const sep = buf.indexOf('\r\n\r\n');
    if (sep === -1) break;
    const hdr = buf.slice(0, sep).toString('utf8');
    const m = hdr.match(/Content-Length:\s*(\d+)/i);
    if (!m) break;
    const len = parseInt(m[1], 10);
    const end = sep + 4 + len;
    if (buf.length < end) break;
    const msg = JSON.parse(buf.slice(sep + 4, end).toString('utf8'));
    buf = buf.slice(end);
    if (msg.method === 'initialize') {
      send({ jsonrpc: '2.0', id: msg.id, result: { capabilities: { textDocumentSync: 1 } } });
    } else if (msg.method === 'textDocument/didOpen') {
      checkAndPublish(msg.params.textDocument.uri, msg.params.textDocument.text);
    } else if (msg.method === 'textDocument/didChange') {
      checkAndPublish(msg.params.textDocument.uri, msg.params.contentChanges[0].text);
    }
  }
});
process.stdin.on('end', () => process.exit(0));
"#,
        )
        .unwrap();

        let mgr = LspManager::new().with_command_override(
            LspLanguage::TypeScript,
            node,
            vec![server_js.display().to_string()],
        );

        // 1. didOpen reports error at line 2
        std::fs::write(&target_ts, "const a = 1;\n  TYPE_ERROR\n").unwrap();
        let diags1 = mgr
            .collect_edit_diagnostics(
                dir.path(),
                std::slice::from_ref(&target_ts),
                Duration::from_secs(3),
            )
            .await;
        assert_eq!(diags1.len(), 1, "expected 1 TS diagnostic: {diags1:?}");
        assert_eq!(diags1[0].path, "app.ts");
        assert_eq!(diags1[0].line, 2);
        assert_eq!(diags1[0].col, 3);
        assert_eq!(diags1[0].source, "mock-ts");
        assert!(diags1[0].message.contains("assignable"));

        // 2. didChange fixes the error and clears diagnostics cleanly
        std::fs::write(&target_ts, "const a: number = 1;\n").unwrap();
        let diags2 = mgr
            .collect_edit_diagnostics(
                dir.path(),
                std::slice::from_ref(&target_ts),
                Duration::from_secs(3),
            )
            .await;
        assert!(
            diags2.is_empty(),
            "expected cleared diagnostics after fix: {diags2:?}"
        );
    }

    #[tokio::test]
    async fn pull_diagnostic_protocol_and_workspace_configuration_handshake() {
        let node = find_binary_in_path("node").expect("node binary required for LSP pull test");
        let dir = tempdir().unwrap();
        let server_js = dir.path().join("pull-lsp.mjs");
        let target_ts = dir.path().join("pull.ts");

        std::fs::write(
            &server_js,
            r#"
let buf = Buffer.alloc(0);
let sawDidSave = false;
let configOk = false;
let latestText = '';
let pendingDiag = null;
function send(obj) {
  const body = Buffer.from(JSON.stringify(obj), 'utf8');
  process.stdout.write(`Content-Length: ${body.length}\r\n\r\n`);
  process.stdout.write(body);
}
function flushDiag() {
  if (!pendingDiag) return;
  const reqId = pendingDiag.id;
  clearTimeout(pendingDiag.timer);
  pendingDiag = null;
  const items = [];
  if (!sawDidSave || !configOk) {
    items.push({ range: { start: { line: 0, character: 0 }, end: { line: 0, character: 1 } }, severity: 1, source: 'protocol-check', message: `sawDidSave=${sawDidSave} configOk=${configOk}` });
  }
  if (latestText.includes('PULL_ERR')) {
    items.push({ range: { start: { line: 0, character: 6 }, end: { line: 0, character: 14 } }, severity: 1, source: 'mock-pull', message: 'Pull diagnostic detected error' });
  }
  send({ jsonrpc: '2.0', id: reqId, result: { kind: 'full', items } });
}
process.stdin.on('data', chunk => {
  buf = Buffer.concat([buf, chunk]);
  while (true) {
    const sep = buf.indexOf('\r\n\r\n');
    if (sep === -1) break;
    const hdr = buf.slice(0, sep).toString('utf8');
    const m = hdr.match(/Content-Length:\s*(\d+)/i);
    if (!m) break;
    const len = parseInt(m[1], 10);
    const end = sep + 4 + len;
    if (buf.length < end) break;
    const msg = JSON.parse(buf.slice(sep + 4, end).toString('utf8'));
    buf = buf.slice(end);
    if (msg.method === 'initialize') {
      send({
        jsonrpc: '2.0',
        id: msg.id,
        result: { capabilities: { textDocumentSync: 1, diagnosticProvider: { interFileDependencies: false, workspaceDiagnostics: false } } }
      });
      send({ jsonrpc: '2.0', id: 901, method: 'workspace/configuration', params: { items: [{ section: 'ts' }, { section: 'js' }] } });
    } else if (msg.id === 901) {
      configOk = Array.isArray(msg.result) && msg.result.length === 2;
      if (pendingDiag) flushDiag();
    } else if (msg.method === 'textDocument/didOpen') {
      latestText = msg.params.textDocument.text;
    } else if (msg.method === 'textDocument/didChange') {
      latestText = msg.params.contentChanges[0].text;
    } else if (msg.method === 'textDocument/didSave') {
      sawDidSave = true;
    } else if (msg.method === 'textDocument/diagnostic') {
      pendingDiag = { id: msg.id, timer: setTimeout(flushDiag, 500) };
      if (configOk) flushDiag();
    }
  }
});
process.stdin.on('end', () => process.exit(0));
"#,
        )
        .unwrap();

        let mgr = LspManager::new().with_command_override(
            LspLanguage::TypeScript,
            node,
            vec![server_js.display().to_string()],
        );
        std::fs::write(&target_ts, "const PULL_ERR = 1;\n").unwrap();
        let diags = mgr
            .collect_edit_diagnostics(
                dir.path(),
                std::slice::from_ref(&target_ts),
                Duration::from_secs(3),
            )
            .await;
        assert_eq!(diags.len(), 1, "expected 1 pull diagnostic: {diags:?}");
        assert_eq!(diags[0].source, "mock-pull");
    }

    #[tokio::test]
    async fn real_rust_analyzer_reports_type_or_syntax_error_when_installed() {
        let Some(ra_bin) = find_binary_in_path("rust-analyzer") else {
            eprintln!("skipping real_rust_analyzer test: rust-analyzer not on PATH");
            return;
        };
        if !std::process::Command::new(&ra_bin)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            eprintln!(
                "skipping real_rust_analyzer test: {} is a rustup shim without rust-analyzer component",
                ra_bin.display()
            );
            return;
        }
        let dir = tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"ra_probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        let lib_rs = dir.path().join("src/lib.rs");
        std::fs::write(&lib_rs, "pub fn add(a: i32) -> i32 {\n    a + \"bad\"\n}\n").unwrap();

        let mgr = LspManager::new();
        let t0 = Instant::now();
        let diags_cold = mgr
            .collect_edit_diagnostics(
                dir.path(),
                std::slice::from_ref(&lib_rs),
                LspManager::default_edit_timeout(),
            )
            .await;
        let cold_ms = t0.elapsed().as_millis();
        eprintln!("[real rust-analyzer] cold_ms={cold_ms} diags={diags_cold:?}");
        assert!(
            !diags_cold.is_empty(),
            "expected real rust-analyzer to report type error within cold_ms={cold_ms}, got empty"
        );

        std::fs::write(&lib_rs, "pub fn add(a: i32) -> i32 {\n    a + 1\n}\n").unwrap();
        let t1 = Instant::now();
        let diags_warm = mgr
            .collect_edit_diagnostics(
                dir.path(),
                std::slice::from_ref(&lib_rs),
                LspManager::default_edit_timeout(),
            )
            .await;
        let warm_ms = t1.elapsed().as_millis();
        eprintln!("[real rust-analyzer] warm_fix_ms={warm_ms} diags={diags_warm:?}");
        assert!(
            diags_warm.is_empty(),
            "expected real rust-analyzer diagnostics to clear after fix, got {diags_warm:?}"
        );

        std::fs::write(
            &lib_rs,
            "pub fn add(a: i32) -> i32 {\n    let x: i32 = true;\n    a + x\n}\n",
        )
        .unwrap();
        let t2 = Instant::now();
        let diags_rebreak = mgr
            .collect_edit_diagnostics(
                dir.path(),
                std::slice::from_ref(&lib_rs),
                LspManager::default_edit_timeout(),
            )
            .await;
        let rebreak_ms = t2.elapsed().as_millis();
        eprintln!("[real rust-analyzer] warm_rebreak_ms={rebreak_ms} diags={diags_rebreak:?}");
        assert!(
            !diags_rebreak.is_empty(),
            "expected warm rust-analyzer to report mismatched types within warm_rebreak_ms={rebreak_ms}"
        );
    }

    #[tokio::test]
    async fn prewarm_and_clean_pull_diagnostics_returns_fast() {
        let node = find_binary_in_path("node").expect("node binary required for LSP test");
        let dir = tempdir().unwrap();
        let server_js = dir.path().join("fast-pull-lsp.mjs");
        let seed_ts = dir.path().join("src").join("index.ts");
        let other_ts = dir.path().join("src").join("other.ts");
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("tsconfig.json"), "{}\n").unwrap();
        std::fs::write(&seed_ts, "export const seed = 1;\n").unwrap();
        std::fs::write(&other_ts, "export const ok = 2;\n").unwrap();

        std::fs::write(
            &server_js,
            r#"
let buf = Buffer.alloc(0);
function send(obj) {
  const body = Buffer.from(JSON.stringify(obj), 'utf8');
  process.stdout.write(`Content-Length: ${body.length}\r\n\r\n`);
  process.stdout.write(body);
}
process.stdin.on('data', chunk => {
  buf = Buffer.concat([buf, chunk]);
  while (true) {
    const sep = buf.indexOf('\r\n\r\n');
    if (sep === -1) break;
    const hdr = buf.slice(0, sep).toString('utf8');
    const m = hdr.match(/Content-Length:\s*(\d+)/i);
    if (!m) break;
    const len = parseInt(m[1], 10);
    const end = sep + 4 + len;
    if (buf.length < end) break;
    const msg = JSON.parse(buf.slice(sep + 4, end).toString('utf8'));
    buf = buf.slice(end);
    if (msg.method === 'initialize') {
      send({
        jsonrpc: '2.0',
        id: msg.id,
        result: { capabilities: { textDocumentSync: 1, diagnosticProvider: { interFileDependencies: false, workspaceDiagnostics: false } } }
      });
    } else if (msg.method === 'textDocument/didOpen') {
      // Simulate initial publishDiagnostics priming on seed open; omit push on subsequent edits
      // to verify primed clean pull diagnostics exits rapidly without waiting full timeout.
      if (msg.params.textDocument.uri.endsWith('index.ts')) {
        send({ jsonrpc: '2.0', method: 'textDocument/publishDiagnostics', params: { uri: msg.params.textDocument.uri, diagnostics: [] } });
      }
    } else if (msg.method === 'textDocument/diagnostic') {
      send({ jsonrpc: '2.0', id: msg.id, result: { kind: 'full', items: [] } });
    }
  }
});
process.stdin.on('end', () => process.exit(0));
"#,
        )
        .unwrap();

        let mgr = LspManager::new().with_command_override(
            LspLanguage::TypeScript,
            node,
            vec![server_js.display().to_string()],
        );
        mgr.prewarm_workspace(dir.path().to_path_buf(), Vec::new());

        // Give prewarm a short window to finish initialize + seed didOpen.
        let canon_ws = dir.path().canonicalize().unwrap();
        for _ in 0..40 {
            let primed = {
                let guard = mgr.inner.clients.lock().await;
                guard
                    .get(&(canon_ws.clone(), LspLanguage::TypeScript))
                    .is_some_and(|c| c.is_primed())
            };
            if primed {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        let started = Instant::now();
        let diags = mgr
            .collect_edit_diagnostics(
                dir.path(),
                std::slice::from_ref(&other_ts),
                Duration::from_millis(2000),
            )
            .await;
        let elapsed = started.elapsed();
        assert!(diags.is_empty());
        assert!(
            elapsed < Duration::from_millis(500),
            "primed clean pull diagnostics took {elapsed:?}, expected < 500ms"
        );
    }

    #[test]
    fn attach_diagnostics_with_root_includes_inline_source_line_and_caret() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("src/eval.rs"),
            "fn demo() {\n    let mut pos = 0usize;\n        *pos += 1;\n}\n",
        )
        .unwrap();

        let diags = vec![EditDiagnostic {
            path: "src/eval.rs".to_owned(),
            line: 3,
            col: 9,
            severity: "error".to_owned(),
            message: "type `usize` cannot be dereferenced".to_owned(),
            source: "rust-analyzer".to_owned(),
        }];

        let mut out = ToolExecutionOutput::ok_json(json!({ "ok": true }));
        attach_diagnostics_to_output_with_root(&mut out, dir.path(), &diags);
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        let summary = parsed["diagnostics_summary"].as_str().unwrap();
        assert!(
            summary.contains(
                "- src/eval.rs:3:9 [error] type `usize` cannot be dereferenced (rust-analyzer)"
            ),
            "missing header:\n{summary}"
        );
        assert!(
            summary.contains("  L3:         *pos += 1;\n              ^"),
            "missing aligned source line and caret:\n{summary}"
        );
    }

    #[tokio::test]
    async fn python_ast_fallback_catches_syntax_errors_quickly() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        let bad_py = dir.path().join("src/broken.py");
        let good_py = dir.path().join("src/valid.py");
        std::fs::write(&bad_py, "def ok():\n    if True\n        return 1\n").unwrap();
        std::fs::write(&good_py, "def ok():\n    return 1\n").unwrap();

        let diags = check_python_ast_diagnostics(
            dir.path(),
            &[bad_py, good_py],
            Duration::from_millis(600),
        )
        .await;
        assert_eq!(diags.len(), 1, "expected 1 python-ast error: {diags:?}");
        assert_eq!(diags[0].path, "src/broken.py");
        assert_eq!(diags[0].line, 2);
        assert_eq!(diags[0].source, "python-ast");
        assert_eq!(diags[0].severity, "error");
    }

    #[tokio::test]
    async fn go_fallback_diagnostics_reports_syntax_and_type_errors() {
        let dir = tempdir().unwrap();
        let pkg_dir = dir.path().join("pkg");
        std::fs::create_dir_all(&pkg_dir).unwrap();
        std::fs::write(
            dir.path().join("go.mod"),
            "module example.com/demo\n\ngo 1.21\n",
        )
        .unwrap();
        let go_file = pkg_dir.join("main.go");

        // 1. Syntax error caught quickly via `gofmt -e`
        std::fs::write(&go_file, "package pkg\nfunc Broken() {\n    x := (\n}\n").unwrap();
        let syntax_diags = check_go_fallback_diagnostics(
            dir.path(),
            std::slice::from_ref(&go_file),
            Duration::from_millis(1800),
        )
        .await;
        assert!(
            !syntax_diags.is_empty(),
            "expected gofmt syntax diagnostic: {syntax_diags:?}"
        );
        assert_eq!(syntax_diags[0].path, "pkg/main.go");
        assert_eq!(syntax_diags[0].source, "gofmt");
        assert_eq!(syntax_diags[0].severity, "error");

        // 2. Undefined symbol caught via package-scoped `go vet`
        std::fs::write(
            &go_file,
            "package pkg\nfunc Demo() int {\n    return missingIdent\n}\n",
        )
        .unwrap();
        let vet_diags = check_go_fallback_diagnostics(
            dir.path(),
            std::slice::from_ref(&go_file),
            Duration::from_millis(5000),
        )
        .await;
        assert!(
            vet_diags.iter().any(|d| d.message.contains("missingIdent")),
            "expected go-vet undefined symbol diagnostic: {vet_diags:?}"
        );
        assert_eq!(vet_diags[0].path, "pkg/main.go");
        assert_eq!(vet_diags[0].source, "go-vet");

        // 3. Valid Go code returns empty diagnostics
        std::fs::write(
            &go_file,
            "package pkg\nfunc Demo() int {\n    return 42\n}\n",
        )
        .unwrap();
        let clean_diags = check_go_fallback_diagnostics(
            dir.path(),
            std::slice::from_ref(&go_file),
            Duration::from_millis(5000),
        )
        .await;
        assert!(
            clean_diags.is_empty(),
            "expected clean diagnostics: {clean_diags:?}"
        );
    }

    #[tokio::test]
    async fn ts_js_fallback_catches_syntax_errors_without_node_modules() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        let bad_js = dir.path().join("src/broken.js");
        let good_js = dir.path().join("src/valid.js");
        let bad_ts = dir.path().join("src/broken.ts");
        let enum_ts = dir.path().join("src/enum_ok.ts");

        std::fs::write(&bad_js, "export function f(a, b) {\n  return a + ;\n}\n").unwrap();
        std::fs::write(&good_js, "export function f(a, b) { return a + b; }\n").unwrap();
        std::fs::write(
            &bad_ts,
            "export function f(a: number): number {\n  return a + ;\n}\n",
        )
        .unwrap();
        std::fs::write(
            &enum_ts,
            "export enum Color { Red = 1, Blue = 2 }\nexport interface User { id: string }\n",
        )
        .unwrap();

        let diags = check_ts_js_fallback_diagnostics(
            dir.path(),
            &[bad_js, good_js, bad_ts, enum_ts],
            Duration::from_millis(2000),
        )
        .await;

        assert!(
            diags
                .iter()
                .any(|d| d.path == "src/broken.js" && d.source == "node-check" && d.line == 2),
            "expected node-check diagnostic on src/broken.js line 2: {diags:?}"
        );
        assert!(
            diags
                .iter()
                .any(|d| d.path == "src/broken.ts" && d.source == "node-ts" && d.line == 2),
            "expected node-ts diagnostic on src/broken.ts line 2: {diags:?}"
        );
        assert!(
            !diags
                .iter()
                .any(|d| d.path == "src/valid.js" || d.path == "src/enum_ok.ts"),
            "valid JS and TS enum/interface must produce zero false positives: {diags:?}"
        );
    }

    #[tokio::test]
    async fn ts_js_fallback_batch_of_twelve_files_is_fully_covered_within_budget() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        let src = dir.path().join("src");
        let cases: Vec<(&str, &str)> = vec![
            ("a_ok.js", "const a = 1;\nmodule.exports = a;\n"),
            ("b_bad.js", "export function f(a, b) {\n  return a + ;\n}\n"),
            ("c_ok.mjs", "export const a = 1;\n"),
            ("d_bad.mjs", "export const a = ;\n"),
            (
                "e_ok.cjs",
                "const a = 1;\nif (!a) {\n  return;\n}\nmodule.exports = a;\n",
            ),
            (
                "f_bad.cjs",
                "const a = 1;\nmodule.exports = a;\nexport default a;\n",
            ),
            (
                "g_shebang.js",
                "#!/usr/bin/env node\nconst a = 1;\nmodule.exports = a;\n",
            ),
            ("h_shebang_bad.js", "#!/usr/bin/env node\nconst a = ;\n"),
            (
                "i_ts_ok.ts",
                "export enum Color { Red = 1 }\nexport interface U { id: string }\n",
            ),
            (
                "j_ts_bad.ts",
                "export function f(a: number): number {\n  return a + ;\n}\n",
            ),
            ("k_ts_in_js.js", "function f(a: number) { return a; }\n"),
            ("l_ts_plain.ts", "export const n: number = 1;\n"),
        ];
        let paths: Vec<PathBuf> = cases
            .iter()
            .map(|(name, body)| {
                let p = src.join(name);
                std::fs::write(&p, body).unwrap();
                p
            })
            .collect();

        let started = Instant::now();
        let diags =
            check_ts_js_fallback_diagnostics(dir.path(), &paths, Duration::from_millis(3000)).await;
        let elapsed = started.elapsed();

        for (name, line) in [
            ("src/b_bad.js", 2usize),
            ("src/d_bad.mjs", 1),
            ("src/f_bad.cjs", 3),
            ("src/h_shebang_bad.js", 2),
            ("src/j_ts_bad.ts", 2),
            ("src/k_ts_in_js.js", 1),
        ] {
            assert!(
                diags.iter().any(|d| d.path == name && d.line == line),
                "expected syntax diagnostic on {name} line {line}: {diags:?}"
            );
        }
        for name in [
            "src/a_ok.js",
            "src/c_ok.mjs",
            "src/e_ok.cjs",
            "src/g_shebang.js",
            "src/i_ts_ok.ts",
            "src/l_ts_plain.ts",
        ] {
            assert!(
                !diags.iter().any(|d| d.path == name),
                "clean file {name} must produce zero false positives: {diags:?}"
            );
        }
        assert!(
            elapsed < Duration::from_millis(2500),
            "batch of 12 files must stay inside the Tier-1 budget without process storm: {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn ts_js_fallback_keeps_exact_lines_for_cjs_esm_shebang_and_ts_in_js() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        let src = dir.path().join("src");

        let cjs_export = src.join("esm_in_cjs.cjs");
        std::fs::write(
            &cjs_export,
            "const a = 1;\nmodule.exports = a;\nexport default a;\n",
        )
        .unwrap();
        let shebang_ok = src.join("shebang_ok.js");
        std::fs::write(
            &shebang_ok,
            "#!/usr/bin/env node\nconst a = 1;\nmodule.exports = a;\n",
        )
        .unwrap();
        let shebang_bad = src.join("shebang_bad.js");
        std::fs::write(
            &shebang_bad,
            "#!/usr/bin/env node\nconst a = 1;\nconst b = ;\n",
        )
        .unwrap();
        let ts_in_js = src.join("ts_in_js.js");
        std::fs::write(
            &ts_in_js,
            "const a = 1;\nfunction f(x: number) { return x; }\n",
        )
        .unwrap();

        let diags = check_ts_js_fallback_diagnostics(
            dir.path(),
            &[cjs_export, shebang_ok.clone(), shebang_bad, ts_in_js],
            Duration::from_millis(3000),
        )
        .await;

        let cjs = diags
            .iter()
            .find(|d| d.path == "src/esm_in_cjs.cjs")
            .unwrap_or_else(|| panic!("expected .cjs ESM rejection: {diags:?}"));
        assert_eq!(cjs.source, "node-check");
        assert_eq!(cjs.line, 3, "cjs export must keep exact line: {diags:?}");
        assert!(cjs.col >= 1);

        assert!(
            !diags.iter().any(|d| d.path == "src/shebang_ok.js"),
            "shebang file must stay clean: {diags:?}"
        );
        let shebang = diags
            .iter()
            .find(|d| d.path == "src/shebang_bad.js")
            .unwrap_or_else(|| panic!("expected shebang syntax error: {diags:?}"));
        assert_eq!(shebang.source, "node-check");
        assert_eq!(
            shebang.line, 3,
            "shebang must not shift line numbers: {diags:?}"
        );

        let ts_in_js_diag = diags
            .iter()
            .find(|d| d.path == "src/ts_in_js.js")
            .unwrap_or_else(|| panic!("expected TS-syntax-in-JS diagnostic: {diags:?}"));
        assert_eq!(ts_in_js_diag.source, "node-check");
        assert_eq!(
            ts_in_js_diag.line, 2,
            "TS-in-JS must report node-check line: {diags:?}"
        );
    }

    #[tokio::test]
    async fn ts_js_fallback_parses_tsc_type_errors_from_workspace_local_tsc() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("node_modules/.bin")).unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("tsconfig.json"), "{}\n").unwrap();
        let app_ts = dir.path().join("src/app.ts");
        std::fs::write(
            &app_ts,
            "export function demo(x: number): number {\n  return x;\n}\n",
        )
        .unwrap();

        let mock_tsc = dir.path().join("node_modules/.bin/tsc");
        std::fs::write(
            &mock_tsc,
            "#!/bin/sh\necho \"src/app.ts(3,7): error TS2322: Type 'string' is not assignable to type 'number'.\"\nexit 2\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&mock_tsc).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&mock_tsc, perms).unwrap();
        }

        let diags = check_ts_js_fallback_diagnostics(
            dir.path(),
            std::slice::from_ref(&app_ts),
            Duration::from_millis(2000),
        )
        .await;

        assert_eq!(diags.len(), 1, "expected 1 tsc diagnostic: {diags:?}");
        assert_eq!(diags[0].path, "src/app.ts");
        assert_eq!(diags[0].line, 3);
        assert_eq!(diags[0].col, 7);
        assert_eq!(diags[0].source, "tsc");
        assert_eq!(diags[0].severity, "error");
        assert!(diags[0].message.contains("TS2322"), "{}", diags[0].message);
    }

    #[tokio::test]
    async fn rust_cargo_check_fallback_reports_compile_error_and_clears_after_fix() {
        let dir = tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"rs_fallback_probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        let lib_rs = dir.path().join("src/lib.rs");
        std::fs::write(
            &lib_rs,
            "pub fn bad() -> i32 {\n    let x: i32 = \"bad\";\n    x\n}\n",
        )
        .unwrap();

        let err_diags = check_rust_fallback_diagnostics(
            dir.path(),
            std::slice::from_ref(&lib_rs),
            Duration::from_millis(10_000),
        )
        .await;
        assert!(
            err_diags
                .iter()
                .any(|d| d.path == "src/lib.rs" && d.source == "cargo-check" && d.line == 2),
            "expected cargo-check diagnostic on src/lib.rs line 2: {err_diags:?}"
        );

        std::fs::write(
            &lib_rs,
            "pub fn ok() -> i32 {\n    let x: i32 = 42;\n    x\n}\n",
        )
        .unwrap();
        let clean_diags = check_rust_fallback_diagnostics(
            dir.path(),
            std::slice::from_ref(&lib_rs),
            Duration::from_millis(10_000),
        )
        .await;
        assert!(
            clean_diags.is_empty(),
            "expected clean cargo-check after fix: {clean_diags:?}"
        );
    }

    #[test]
    fn resolve_effective_tsconfig_handles_solution_style_jsonc_references() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("packages/web/src")).unwrap();
        std::fs::write(root.join("tsconfig.build.json"), "{}\n").unwrap();
        std::fs::write(root.join("tsconfig.spec.json"), "{}\n").unwrap();
        std::fs::write(root.join("packages/web/tsconfig.json"), "{}\n").unwrap();
        std::fs::write(
            root.join("tsconfig.json"),
            "{\n  // Solution-style tsconfig with trailing commas\n  \"files\": [],\n  /* Block comment */\n  \"references\": [\n    { \"path\": \"./tsconfig.build.json\" },\n    { \"path\": \"./tsconfig.spec.json\" },\n    { \"path\": \"./packages/web\" },\n  ],\n}\n",
        )
        .unwrap();

        let src_ts = root.join("src/index.ts");
        let spec_ts = root.join("src/index.test.ts");
        let web_ts = root.join("packages/web/src/app.ts");
        std::fs::write(&src_ts, "").unwrap();
        std::fs::write(&spec_ts, "").unwrap();
        std::fs::write(&web_ts, "").unwrap();

        assert_eq!(
            resolve_effective_tsconfig(root, std::slice::from_ref(&src_ts)),
            root.join("tsconfig.build.json")
        );
        assert_eq!(
            resolve_effective_tsconfig(root, std::slice::from_ref(&spec_ts)),
            root.join("tsconfig.spec.json")
        );
        assert_eq!(
            resolve_effective_tsconfig(root, std::slice::from_ref(&web_ts)),
            root.join("packages/web/tsconfig.json")
        );

        // Normal non-solution tsconfig (without empty `files: []`) returns root tsconfig.json untouched.
        std::fs::write(root.join("tsconfig.json"), "{ \"include\": [\"src\"] }\n").unwrap();
        assert_eq!(
            resolve_effective_tsconfig(root, std::slice::from_ref(&src_ts)),
            root.join("tsconfig.json")
        );
    }

    #[tokio::test]
    async fn warmed_clean_pull_diagnostics_without_push_exits_under_600ms() {
        let Some(node) = find_binary_in_path("node") else {
            return;
        };
        let dir = tempdir().unwrap();
        std::fs::write(
            dir.path().join("package.json"),
            r#"{"name":"pull-cap-test"}"#,
        )
        .unwrap();
        let src = dir.path().join("app.ts");
        std::fs::write(&src, "export const x = 1;\n").unwrap();
        let server_js = dir.path().join("mock_lsp.js");
        std::fs::write(
            &server_js,
            r#"
let buf = Buffer.alloc(0);
function send(obj) {
  const s = JSON.stringify(obj);
  process.stdout.write(`Content-Length: ${Buffer.byteLength(s)}\r\n\r\n${s}`);
}
process.stdin.on('data', (chunk) => {
  buf = Buffer.concat([buf, chunk]);
  while (true) {
    const idx = buf.indexOf('\r\n\r\n');
    if (idx === -1) break;
    const hdr = buf.slice(0, idx).toString('utf8');
    const m = /Content-Length:\s*(\d+)/i.exec(hdr);
    if (!m) break;
    const len = parseInt(m[1], 10);
    if (buf.length < idx + 4 + len) break;
    const msg = JSON.parse(buf.slice(idx + 4, idx + 4 + len).toString('utf8'));
    buf = buf.slice(idx + 4 + len);
    if (msg.method === 'initialize') {
      send({ jsonrpc: '2.0', id: msg.id, result: { capabilities: { textDocumentSync: 1, diagnosticProvider: { interFileDependencies: false, workspaceDiagnostics: false } } } });
    } else if (msg.method === 'textDocument/diagnostic') {
      send({ jsonrpc: '2.0', id: msg.id, result: { kind: 'full', items: [] } });
    }
  }
});
process.stdin.on('end', () => process.exit(0));
"#,
        )
        .unwrap();

        let mgr = LspManager::new().with_command_override(
            LspLanguage::TypeScript,
            node.clone(),
            vec![server_js.display().to_string()],
        );
        let canon_ws = dir.path().canonicalize().unwrap();
        let (client, _) = mgr
            .get_or_start_client(
                &canon_ws,
                LspLanguage::TypeScript,
                &node,
                &[server_js.display().to_string()],
                Duration::from_secs(2),
                &[],
            )
            .await
            .unwrap();
        client.mark_started_ago(Duration::from_secs(5));

        let started = Instant::now();
        let diags = mgr
            .collect_edit_diagnostics(
                dir.path(),
                std::slice::from_ref(&src),
                Duration::from_millis(2000),
            )
            .await;
        let elapsed = started.elapsed();
        assert!(diags.is_empty());
        assert!(
            elapsed < Duration::from_millis(600),
            "warmed clean pull diagnostics took {elapsed:?}, expected < 600ms"
        );
    }

    #[test]
    fn has_cargo_manifest_in_tree_detects_nested_monorepo_crates() {
        let dir = tempdir().unwrap();
        assert!(!has_cargo_manifest_in_tree(dir.path()));

        // Hidden / build directories must be ignored.
        std::fs::create_dir_all(dir.path().join(".astmora/worktrees/fork-1")).unwrap();
        std::fs::write(
            dir.path().join(".astmora/worktrees/fork-1/Cargo.toml"),
            "[package]\nname = \"ignored\"\n",
        )
        .unwrap();
        assert!(!has_cargo_manifest_in_tree(dir.path()));

        // 2-level nested crate (e.g. astmora-app/server/Cargo.toml) is detected.
        std::fs::create_dir_all(dir.path().join("astmora-app/server")).unwrap();
        std::fs::write(
            dir.path().join("astmora-app/server/Cargo.toml"),
            "[package]\nname = \"server\"\n",
        )
        .unwrap();
        assert!(has_cargo_manifest_in_tree(dir.path()));
    }

    #[test]
    fn resolve_lsp_root_anchors_single_subcrate_and_respects_cargo_workspace() {
        let mono = tempdir().unwrap();
        let crate_a = mono.path().join("astmora-app/server");
        let src_a = crate_a.join("src/autonomy");
        std::fs::create_dir_all(&src_a).unwrap();
        std::fs::write(
            crate_a.join("Cargo.toml"),
            "[package]\nname = \"astmora-server\"\n",
        )
        .unwrap();
        let file_a = src_a.join("evolution.rs");
        std::fs::write(&file_a, "pub fn ok() {}\n").unwrap();

        // Multi-crate monorepo with no root Cargo.toml anchors to the owning sub-crate.
        let anchored = resolve_lsp_root_for_file(mono.path(), &file_a, LspLanguage::Rust);
        assert_eq!(anchored, crate_a);

        // When an ancestor within workspace_root defines `[workspace]`, prefer that workspace root.
        let ws_root = mono.path().join("astmora-app");
        std::fs::write(
            ws_root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"server\"]\n",
        )
        .unwrap();
        let anchored_ws = resolve_lsp_root_for_file(mono.path(), &file_a, LspLanguage::Rust);
        assert_eq!(anchored_ws, ws_root);
    }

    #[test]
    fn augment_rust_lsp_env_infers_shared_target_dir_for_worktree_subcrate() {
        let repo = Path::new("/tmp/demo-repo");
        let subcrate = repo.join(".astmora/worktrees/fork-1234abcd/astmora-app/server");
        let env = augment_rust_lsp_env(&subcrate, LspLanguage::Rust, &[]);
        if std::env::var_os("CARGO_TARGET_DIR").is_none() {
            assert_eq!(
                env,
                vec![(
                    "CARGO_TARGET_DIR".to_owned(),
                    repo.join("target").display().to_string()
                )]
            );
        }
        assert!(is_isolated_worktree_path(&subcrate));
        assert!(!is_isolated_worktree_path(repo));
    }

    #[tokio::test]
    async fn lsp_pool_enforces_rust_lru_cap_idle_reaper_and_workspace_shutdown() {
        let Some(node) = find_binary_in_path("node") else {
            eprintln!("skipping lsp pool governance test: node not on PATH");
            return;
        };
        let root = tempdir().unwrap();
        let server_js = root.path().join("mock_rust_lsp.js");
        std::fs::write(
            &server_js,
            r#"
let buf = Buffer.alloc(0);
function send(obj) {
  const s = JSON.stringify(obj);
  process.stdout.write(`Content-Length: ${Buffer.byteLength(s)}\r\n\r\n${s}`);
}
process.stdin.on('data', (chunk) => {
  buf = Buffer.concat([buf, chunk]);
  while (true) {
    const idx = buf.indexOf('\r\n\r\n');
    if (idx === -1) break;
    const hdr = buf.slice(0, idx).toString('utf8');
    const m = /Content-Length:\s*(\d+)/i.exec(hdr);
    if (!m) break;
    const len = parseInt(m[1], 10);
    if (buf.length < idx + 4 + len) break;
    const msg = JSON.parse(buf.slice(idx + 4, idx + 4 + len).toString('utf8'));
    buf = buf.slice(idx + 4 + len);
    if (msg.method === 'initialize') {
      send({ jsonrpc: '2.0', id: msg.id, result: { capabilities: { textDocumentSync: 1 } } });
    } else if (msg.method === 'exit') {
      process.exit(0);
    }
  }
});
process.stdin.on('end', () => process.exit(0));
"#,
        )
        .unwrap();

        let ws1 = root.path().join(".astmora/worktrees/fork-1/crate-a");
        let ws2 = root.path().join(".astmora/worktrees/fork-2/crate-a");
        let ws3 = root.path().join(".astmora/worktrees/fork-3/crate-a");
        for ws in [&ws1, &ws2, &ws3] {
            std::fs::create_dir_all(ws).unwrap();
            std::fs::write(ws.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
        }
        let c1 = ws1.canonicalize().unwrap();
        let c2 = ws2.canonicalize().unwrap();
        let c3 = ws3.canonicalize().unwrap();

        let mgr = LspManager::new()
            .with_command_override(
                LspLanguage::Rust,
                node.clone(),
                vec![server_js.display().to_string()],
            )
            .with_pool_limits(Some(4), Some(2), Some(Duration::from_secs(60)));

        // Isolated worktree prewarm must NOT eagerly spawn rust-analyzer.
        let wt1_root = root.path().join(".astmora/worktrees/fork-1");
        mgr.prewarm_workspace(wt1_root.clone(), Vec::new());
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(mgr.inner.clients.lock().await.len(), 0);

        // Start 2 Rust clients (reaches max_rust_clients=2).
        let (client1, _) = mgr
            .get_or_start_client(
                &c1,
                LspLanguage::Rust,
                &node,
                &[server_js.display().to_string()],
                Duration::from_secs(2),
                &[],
            )
            .await
            .unwrap();
        client1.mark_last_used_ago(Duration::from_secs(20));
        let (client2, _) = mgr
            .get_or_start_client(
                &c2,
                LspLanguage::Rust,
                &node,
                &[server_js.display().to_string()],
                Duration::from_secs(2),
                &[],
            )
            .await
            .unwrap();
        client2.mark_last_used_ago(Duration::from_secs(5));
        assert_eq!(mgr.inner.clients.lock().await.len(), 2);

        // Starting a 3rd Rust client must LRU-evict client1 (oldest) and mark it dead.
        let (_client3, _) = mgr
            .get_or_start_client(
                &c3,
                LspLanguage::Rust,
                &node,
                &[server_js.display().to_string()],
                Duration::from_secs(2),
                &[],
            )
            .await
            .unwrap();
        {
            let guard = mgr.inner.clients.lock().await;
            assert_eq!(guard.len(), 2);
            assert!(!guard.contains_key(&(c1.clone(), LspLanguage::Rust)));
            assert!(guard.contains_key(&(c2.clone(), LspLanguage::Rust)));
            assert!(guard.contains_key(&(c3.clone(), LspLanguage::Rust)));
        }
        assert!(!client1.is_alive());

        // Shutting down fork-2's parent worktree root evicts the sub-crate client rooted inside it.
        let wt2_root = root.path().join(".astmora/worktrees/fork-2");
        assert_eq!(mgr.shutdown_workspace(&wt2_root).await, 1);
        assert!(!client2.is_alive());
        assert_eq!(mgr.inner.clients.lock().await.len(), 1);

        // Backdating remaining client past idle_ttl triggers reap_idle_clients.
        {
            let guard = mgr.inner.clients.lock().await;
            let rem = guard.get(&(c3.clone(), LspLanguage::Rust)).unwrap();
            rem.mark_last_used_ago(Duration::from_secs(120));
        }
        assert_eq!(mgr.reap_idle_clients().await, 1);
        assert_eq!(mgr.inner.clients.lock().await.len(), 0);
    }
}
