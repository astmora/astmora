use std::{
    collections::BTreeMap,
    net::TcpListener,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, OnceLock, Weak},
    time::Duration,
};

use chrono::Utc;
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    sync::{broadcast, Mutex},
};

use crate::domain::{validate_id, CredentialStore};

use super::protocol::{PluginRuntimeSnapshot, PluginRuntimeSpec};
use super::runtime_manager::{
    ManagedRuntimeManager, NonBlockingResolveOutcome, ResolvedRuntimeBinary,
};

const MAX_RPC_BODY_BYTES: usize = 4 * 1024 * 1024;
const DEFAULT_RPC_TIMEOUT_SECS: u64 = 15;
const MAX_RPC_TIMEOUT_SECS: u64 = 60;
const HEALTH_POLL_INTERVAL_MS: u64 = 120;
const DEFAULT_STARTUP_WAIT_SECS: u64 = 8;
/// Cooldown after a managed `http_service` plugin fails to start with the same fingerprint.
/// Prevents `GET /api/plugins` + `plugin.runtime_changed` SSE from creating an infinite
/// respawn storm that saturates WebView HTTP/1.1 connection pools.
const FAILED_START_COOLDOWN: Duration = Duration::from_secs(60);

/// Realtime event pushed over `GET /api/plugins/events` (SSE) to workbench hosts & sandboxes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginRealtimeEvent {
    pub event_type: String,
    pub plugin_id: String,
    pub payload: Value,
    pub timestamp: String,
}

#[derive(Clone)]
pub struct PluginEventBus {
    tx: broadcast::Sender<PluginRealtimeEvent>,
}

impl Default for PluginEventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginEventBus {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self { tx }
    }

    pub fn publish(
        &self,
        event_type: impl Into<String>,
        plugin_id: impl Into<String>,
        payload: Value,
    ) {
        let _ = self.tx.send(PluginRealtimeEvent {
            event_type: event_type.into(),
            plugin_id: plugin_id.into(),
            payload,
            timestamp: Utc::now().to_rfc3339(),
        });
    }

    pub fn subscribe(&self) -> broadcast::Receiver<PluginRealtimeEvent> {
        self.tx.subscribe()
    }
}

/// Resolved launch descriptor for a plugin declaring a managed `runtime`.
#[derive(Clone, Debug)]
pub struct ManagedPluginLaunch {
    pub plugin_id: String,
    pub plugin_root: PathBuf,
    pub spec: PluginRuntimeSpec,
    pub config_values: BTreeMap<String, Value>,
}

struct ManagedProcessEntry {
    child: Child,
    pid: Option<u32>,
    port: u16,
    base_url: String,
    spec: PluginRuntimeSpec,
    state: String,
    error: Option<String>,
    restarts: u32,
    started_at: String,
    fingerprint: String,
    host_token: String,
    runtime_source: Option<String>,
    runtime_version: Option<String>,
}

type SharedProcMap = Arc<Mutex<BTreeMap<String, ManagedProcessEntry>>>;
type FailedStartMap = Arc<Mutex<BTreeMap<String, (String, std::time::Instant, String)>>>;
type PendingLaunchMap = Arc<Mutex<BTreeMap<String, ManagedPluginLaunch>>>;

static ACTIVE_SUPERVISORS: OnceLock<std::sync::Mutex<Vec<Weak<Mutex<BTreeMap<String, ManagedProcessEntry>>>>>> =
    OnceLock::new();

fn register_supervisor(procs: &SharedProcMap) {
    let list = ACTIVE_SUPERVISORS.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    if let Ok(mut guard) = list.lock() {
        guard.retain(|w| w.strong_count() > 0);
        guard.push(Arc::downgrade(procs));
    }
}

/// Gracefully terminate every managed plugin runtime across all active supervisors.
/// Called during server shutdown so no managed child processes outlive the host.
pub async fn shutdown_all_managed_runtimes() {
    let maps: Vec<SharedProcMap> = {
        let Some(list) = ACTIVE_SUPERVISORS.get() else {
            return;
        };
        let Ok(mut guard) = list.lock() else {
            return;
        };
        guard.retain(|w| w.strong_count() > 0);
        guard.iter().filter_map(Weak::upgrade).collect()
    };
    for procs in maps {
        let mut guard = procs.lock().await;
        for (_, mut entry) in std::mem::take(&mut *guard) {
            let _ = entry.child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), entry.child.wait()).await;
        }
    }
}

/// On Linux, spawn long-lived managed plugin processes from a dedicated immortal spawner thread
/// with `PR_SET_PDEATHSIG(SIGTERM)` so even an abrupt `SIGKILL` or crash of `astmora-server`
/// causes the kernel to automatically terminate every managed child (zero orphan processes,
/// and never falsely triggered by tokio worker thread churn).
#[cfg(target_os = "linux")]
fn spawn_managed_child(std_cmd: std::process::Command) -> Result<Child, String> {
    use std::os::unix::process::CommandExt;
    use std::sync::mpsc;

    extern "C" {
        fn prctl(option: i32, arg2: usize, arg3: usize, arg4: usize, arg5: usize) -> i32;
        fn getppid() -> i32;
    }
    const PR_SET_PDEATHSIG: i32 = 1;
    const SIGTERM: usize = 15;

    type SpawnJob = (
        tokio::runtime::Handle,
        std::process::Command,
        mpsc::SyncSender<Result<Child, String>>,
    );

    static SPAWNER_TX: OnceLock<std::sync::Mutex<mpsc::Sender<SpawnJob>>> = OnceLock::new();
    let tx_lock = SPAWNER_TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<SpawnJob>();
        std::thread::Builder::new()
            .name("astmora-plugin-spawner".to_owned())
            .spawn(move || {
                let parent_pid = std::process::id() as i32;
                while let Ok((handle, mut cmd, reply)) = rx.recv() {
                    // SAFETY: `prctl` and `getppid` are async-signal-safe syscalls.
                    unsafe {
                        cmd.pre_exec(move || {
                            let _ = prctl(PR_SET_PDEATHSIG, SIGTERM, 0, 0, 0);
                            if getppid() != parent_pid {
                                std::process::exit(0);
                            }
                            Ok(())
                        });
                    }
                    let _enter = handle.enter();
                    let mut tcmd = Command::from(cmd);
                    tcmd.kill_on_drop(true);
                    let res = tcmd.spawn().map_err(|e| e.to_string());
                    let _ = reply.send(res);
                }
            })
            .expect("spawn astmora-plugin-spawner thread");
        std::sync::Mutex::new(tx)
    });

    let handle = tokio::runtime::Handle::current();
    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    {
        let tx = tx_lock
            .lock()
            .map_err(|_| "plugin spawner channel poisoned".to_owned())?;
        tx.send((handle, std_cmd, reply_tx))
            .map_err(|_| "plugin spawner thread stopped".to_owned())?;
    }
    reply_rx
        .recv()
        .map_err(|_| "plugin spawner did not respond".to_owned())?
}

#[cfg(not(target_os = "linux"))]
fn spawn_managed_child(mut std_cmd: std::process::Command) -> Result<Child, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std_cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut cmd = Command::from(std_cmd);
    cmd.kill_on_drop(true);
    cmd.spawn().map_err(|e| e.to_string())
}

#[derive(Clone)]
pub struct PluginRuntimeSupervisor {
    data_dir: PathBuf,
    credentials: CredentialStore,
    http: reqwest::Client,
    procs: SharedProcMap,
    failed_starts: FailedStartMap,
    pending_launches: PendingLaunchMap,
    runtime_manager: ManagedRuntimeManager,
    events: PluginEventBus,
    sso_secret: String,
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

fn is_safe_http_subpath(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && trimmed.starts_with('/')
        && !trimmed.starts_with("//")
        && !trimmed.contains("..")
        && !trimmed.contains("://")
        && !trimmed.contains('\\')
        && !trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn allocate_loopback_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("无法为托管插件分配空闲端口: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("获取分配端口失败: {e}"))?
        .port();
    drop(listener);
    Ok(port)
}

fn resolve_confined_script(plugin_root: &Path, rel_script: &str) -> Result<(PathBuf, PathBuf), String> {
    let trimmed = rel_script.trim();
    let norm = trimmed.replace('\\', "/").to_ascii_lowercase();
    let rel_check = norm.trim_start_matches("./");
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.starts_with('~')
        || !rel_check.starts_with("scripts/")
    {
        return Err(format!(
            "插件脚本路径 `{trimmed}` 必须为 scripts/ 下的安全相对路径"
        ));
    }
    let canon_root = std::fs::canonicalize(plugin_root)
        .map_err(|e| format!("解析插件根目录失败 `{}`: {e}", plugin_root.display()))?;
    let candidate = canon_root.join(trimmed);
    let meta = std::fs::symlink_metadata(&candidate)
        .map_err(|e| format!("找不到插件脚本 `{trimmed}`: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!("插件脚本 `{trimmed}` 不能为符号链接或目录"));
    }
    let canon_script = std::fs::canonicalize(&candidate)
        .map_err(|e| format!("规范化插件脚本失败 `{trimmed}`: {e}"))?;
    if !canon_script.starts_with(&canon_root) {
        return Err(format!("插件脚本 `{trimmed}` 越界，已拒绝执行"));
    }
    Ok((canon_root, canon_script))
}

enum ResolvedCommandTarget {
    LocalBinary(PathBuf),
    BareProgram(String),
}

fn resolve_runtime_command(plugin_root: &Path, raw_cmd: &str) -> Result<ResolvedCommandTarget, String> {
    let trimmed = raw_cmd.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.starts_with('~')
        || trimmed.chars().any(char::is_control)
    {
        return Err(format!("非法的插件运行时命令 `{trimmed}`"));
    }
    if trimmed.starts_with("./") || trimmed.contains('/') || trimmed.contains('\\') {
        if trimmed.starts_with('/') {
            return Err("插件运行时命令不允许使用绝对路径，请使用插件目录内相对路径或标准解释器名".to_owned());
        }
        let canon_root = std::fs::canonicalize(plugin_root)
            .map_err(|e| format!("解析插件目录失败: {e}"))?;
        let candidate = canon_root.join(trimmed);
        let meta = std::fs::symlink_metadata(&candidate)
            .map_err(|e| format!("插件运行时可执行文件 `{trimmed}` 不存在: {e}"))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(format!("插件运行时文件 `{trimmed}` 不能为符号链接或目录"));
        }
        let canon_bin = std::fs::canonicalize(&candidate)
            .map_err(|e| format!("规范化运行时文件失败: {e}"))?;
        if !canon_bin.starts_with(&canon_root) {
            return Err(format!("插件运行时路径 `{trimmed}` 越界"));
        }
        return Ok(ResolvedCommandTarget::LocalBinary(canon_bin));
    }
    // Bare program name: disallow raw shells (prevents `sh -c` arbitrary injection).
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "sh" | "bash" | "zsh" | "fish" | "cmd" | "cmd.exe" | "powershell" | "pwsh"
    ) {
        return Err(format!(
            "安全策略禁止托管运行时直接调用 shell `{trimmed}`，请使用具体解释器或插件内程序"
        ));
    }
    Ok(ResolvedCommandTarget::BareProgram(trimmed.to_owned()))
}

fn expand_template(
    raw: &str,
    port: u16,
    data_dir: &Path,
    plugin_dir: &Path,
    server_url: &str,
) -> String {
    raw.replace("${PORT}", &port.to_string())
        .replace("${DATA_DIR}", &data_dir.display().to_string())
        .replace("${PLUGIN_DIR}", &plugin_dir.display().to_string())
        .replace("${ASTMORA_SERVER_URL}", server_url)
}

fn launch_fingerprint(launch: &ManagedPluginLaunch) -> String {
    serde_json::to_string(&json!({
        "root": launch.plugin_root.display().to_string(),
        "spec": launch.spec,
        "cfg": launch.config_values,
    }))
    .unwrap_or_default()
}

fn default_server_url() -> String {
    if let Ok(url) = std::env::var("ASTMORA_SERVER_URL") {
        let t = url.trim();
        if !t.is_empty() {
            return t.trim_end_matches('/').to_owned();
        }
    }
    let bind = std::env::var("ASTMORA_NEXT_BIND").unwrap_or_else(|_| "127.0.0.1:8000".to_owned());
    let normalized = bind.trim().replace("0.0.0.0", "127.0.0.1");
    format!("http://{normalized}")
}

async fn read_bounded_response(resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>, String> {
    if resp.content_length().is_some_and(|n| n > max_bytes as u64) {
        return Err(format!("插件 RPC 响应体超过 {max_bytes} 字节上限"));
    }
    let mut buf = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("读取插件响应失败: {e}"))?;
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("插件 RPC 响应体超过 {max_bytes} 字节上限"));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

impl PluginRuntimeSupervisor {
    pub fn new(data_dir: PathBuf, credentials: CredentialStore, events: PluginEventBus) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let procs: SharedProcMap = Arc::new(Mutex::new(BTreeMap::new()));
        register_supervisor(&procs);
        let runtime_manager = ManagedRuntimeManager::new(data_dir.clone(), events.clone());
        let sso_secret = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        Self {
            data_dir,
            credentials,
            http,
            procs,
            failed_starts: Arc::new(Mutex::new(BTreeMap::new())),
            pending_launches: Arc::new(Mutex::new(BTreeMap::new())),
            runtime_manager,
            events,
            sso_secret,
        }
    }

    pub fn sso_secret(&self) -> &str {
        &self.sso_secret
    }

    pub fn runtime_manager(&self) -> &ManagedRuntimeManager {
        &self.runtime_manager
    }

    pub async fn clear_failed_starts(&self) {
        self.failed_starts.lock().await.clear();
    }

    pub fn plugin_data_dir(&self, plugin_id: &str) -> PathBuf {
        self.data_dir.join("plugin-data").join(plugin_id)
    }

    fn collect_plugin_env(
        &self,
        plugin_id: &str,
        plugin_root: &Path,
        data_dir: &Path,
        port: Option<u16>,
        spec: &PluginRuntimeSpec,
        config_values: &BTreeMap<String, Value>,
    ) -> BTreeMap<String, String> {
        let server_url = default_server_url();
        let mut env = BTreeMap::new();
        env.insert("ASTMORA_PLUGIN_ID".to_owned(), plugin_id.to_owned());
        env.insert("ASTMORA_APP_ID".to_owned(), plugin_id.to_owned());
        env.insert(
            "ASTMORA_PLUGIN_DIR".to_owned(),
            plugin_root.display().to_string(),
        );
        env.insert(
            "ASTMORA_APP_DIR".to_owned(),
            plugin_root.display().to_string(),
        );
        env.insert(
            "ASTMORA_PLUGIN_DATA_DIR".to_owned(),
            data_dir.display().to_string(),
        );
        env.insert(
            "ASTMORA_APP_DATA_DIR".to_owned(),
            data_dir.display().to_string(),
        );
        env.insert("ASTMORA_SERVER_URL".to_owned(), server_url.clone());
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                env.insert("ASTMORA_BIN_DIR".to_owned(), dir.display().to_string());
            }
        }
        if let Some(p) = port {
            env.insert("ASTMORA_PLUGIN_PORT".to_owned(), p.to_string());
            env.insert("ASTMORA_APP_PORT".to_owned(), p.to_string());
        }
        for (k, v) in &spec.env {
            if !k.trim().is_empty() {
                let expanded = if let Some(p) = port {
                    expand_template(v, p, data_dir, plugin_root, &server_url)
                } else {
                    expand_template(v, 0, data_dir, plugin_root, &server_url)
                };
                env.insert(k.trim().to_owned(), expanded);
            }
        }
        for (k, v) in config_values {
            let env_key = format!("ASTMORA_PLUGIN_CFG_{}", to_env_ident(k));
            let text = match v {
                Value::String(s) => s.clone(),
                Value::Bool(b) => b.to_string(),
                Value::Number(n) => n.to_string(),
                other => other.to_string(),
            };
            env.insert(env_key, text);
        }
        // Inject Vault secrets securely via environment variables (never persisted to config).
        let cred_id = format!("plugin-{plugin_id}");
        if let Ok(resolved) = self.credentials.resolve_unscoped(&cred_id) {
            if resolved.view.enabled && !resolved.view.is_expired {
                for (field, env_name) in &resolved.view.env_mapping {
                    if let Some(val) = resolved.field(field) {
                        if !val.trim().is_empty() {
                            env.insert(env_name.clone(), val.to_owned());
                        }
                    }
                }
                for (k, v) in resolved.secrets() {
                    if !v.trim().is_empty() {
                        let fallback_key = format!(
                            "ASTMORA_PLUGIN_{}_{}",
                            to_env_ident(plugin_id),
                            to_env_ident(k)
                        );
                        env.entry(fallback_key).or_insert_with(|| v.clone());
                    }
                }
            }
        }
        env
    }

    pub async fn status_for(
        &self,
        plugin_id: &str,
        spec: Option<&PluginRuntimeSpec>,
        enabled: bool,
    ) -> Option<PluginRuntimeSnapshot> {
        let spec = spec?;
        let kind = spec.kind.trim().to_ascii_lowercase();
        if kind == "script_rpc" {
            let has_script = spec
                .rpc_script
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
            return Some(PluginRuntimeSnapshot {
                kind,
                state: if enabled { "on_demand" } else { "stopped" }.to_owned(),
                rpc_available: enabled && has_script,
                ..Default::default()
            });
        }
        if kind == "stdio_mcp" {
            return Some(PluginRuntimeSnapshot {
                kind,
                state: if enabled { "on_demand" } else { "stopped" }.to_owned(),
                ..Default::default()
            });
        }

        let mut guard = self.procs.lock().await;
        if let Some(entry) = guard.get_mut(plugin_id) {
            if let Ok(Some(exit_status)) = entry.child.try_wait() {
                entry.state = "error".to_owned();
                entry.pid = None;
                entry.error = Some(format!("托管进程已退出（{exit_status}）"));
            }
            let mcp_url = entry
                .spec
                .mcp_path
                .as_deref()
                .filter(|p| is_safe_http_subpath(p))
                .map(|p| format!("{}{p}", entry.base_url));
            let rpc_available = entry.state == "running"
                && (entry
                    .spec
                    .rpc_path
                    .as_deref()
                    .is_some_and(is_safe_http_subpath)
                    || entry
                        .spec
                        .rpc_script
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty()));
            return Some(PluginRuntimeSnapshot {
                kind,
                state: entry.state.clone(),
                pid: entry.pid,
                port: Some(entry.port),
                base_url: Some(entry.base_url.clone()),
                rpc_available,
                mcp_url,
                error: entry.error.clone(),
                restarts: entry.restarts,
                started_at: Some(entry.started_at.clone()),
                runtime_source: entry.runtime_source.clone(),
                runtime_version: entry.runtime_version.clone(),
                status_message: None,
                progress_percent: None,
            });
        }
        drop(guard);

        // If this plugin is currently waiting on managed Node.js / Python provisioning, surface live progress.
        let is_pending = self.pending_launches.lock().await.contains_key(plugin_id);
        let managed_rt_name = spec
            .command
            .as_deref()
            .and_then(ManagedRuntimeManager::runtime_name_for_command);
        if enabled && (is_pending || managed_rt_name.is_some()) {
            let progress = if let Some(rt_name) = managed_rt_name {
                self.runtime_manager.current_runtime_progress(rt_name).await
            } else {
                match self.runtime_manager.current_runtime_progress("node").await {
                    Some(p) => Some(p),
                    None => self.runtime_manager.current_runtime_progress("python3").await,
                }
            };
            if let Some(progress) = progress {
                return Some(PluginRuntimeSnapshot {
                    kind,
                    state: "preparing".to_owned(),
                    runtime_source: Some("managed".to_owned()),
                    runtime_version: Some(progress.version),
                    status_message: Some(progress.message),
                    progress_percent: progress.percent,
                    ..Default::default()
                });
            }
        }

        // Surface cached recent startup error if present.
        if enabled {
            if let Some((_, failed_at, err_msg)) = self.failed_starts.lock().await.get(plugin_id) {
                if failed_at.elapsed() < FAILED_START_COOLDOWN {
                    return Some(PluginRuntimeSnapshot {
                        kind,
                        state: "error".to_owned(),
                        error: Some(err_msg.clone()),
                        ..Default::default()
                    });
                }
            }
        }

        Some(PluginRuntimeSnapshot {
            kind,
            state: "stopped".to_owned(),
            ..Default::default()
        })
    }

    /// Non-blocking startup used by `GET /api/plugins` reconciliation: if Node.js needs to be
    /// downloaded for the first time, kicks off background provisioning and immediately returns
    /// `state = "preparing"` so UI/API stays responsive.
    pub async fn ensure_started_nonblocking(
        &self,
        launch: &ManagedPluginLaunch,
    ) -> Result<PluginRuntimeSnapshot, String> {
        validate_id(&launch.plugin_id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let kind = launch.spec.kind.trim().to_ascii_lowercase();
        if kind != "http_service" {
            return self
                .status_for(&launch.plugin_id, Some(&launch.spec), true)
                .await
                .ok_or_else(|| "无效插件运行时配置".to_owned());
        }

        let fp = launch_fingerprint(launch);
        if let Some(snap) = self.existing_running_snapshot(&launch.plugin_id, &kind, &fp).await {
            return Ok(snap);
        }
        if let Some(cached_err) = self.cached_failed_start_error(&launch.plugin_id, &fp).await {
            return Err(cached_err);
        }

        let raw_cmd = launch
            .spec
            .command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("插件 `{}` 的 http_service 运行时缺少 `command`", launch.plugin_id))?;

        let (resolved_cmd, runtime_source, runtime_version) =
            match resolve_runtime_command(&launch.plugin_root, raw_cmd)? {
                ResolvedCommandTarget::LocalBinary(bin) => {
                    (bin, Some("plugin_local".to_owned()), None)
                }
                ResolvedCommandTarget::BareProgram(prog) => {
                    let sup = self.clone();
                    let plugin_id_for_cb = launch.plugin_id.clone();
                    let fp_for_cb = fp.clone();
                    match self
                        .runtime_manager
                        .resolve_program_nonblocking(&prog, move |res| {
                            tokio::spawn(async move {
                                let pending =
                                    sup.pending_launches.lock().await.remove(&plugin_id_for_cb);
                                match res {
                                    Ok(_) => {
                                        if let Some(pending_launch) = pending {
                                            let _ = sup.ensure_started(&pending_launch).await;
                                        }
                                    }
                                    Err(err) => {
                                        sup.failed_starts.lock().await.insert(
                                            plugin_id_for_cb.clone(),
                                            (fp_for_cb, std::time::Instant::now(), err.clone()),
                                        );
                                        sup.events.publish(
                                            "plugin.runtime_changed",
                                            &plugin_id_for_cb,
                                            json!({ "state": "error", "error": err }),
                                        );
                                    }
                                }
                            });
                        })
                        .await?
                    {
                        NonBlockingResolveOutcome::Ready(bin) => (
                            bin.path,
                            Some(bin.source.as_str().to_owned()),
                            bin.version.map(|v| v.to_string()),
                        ),
                        NonBlockingResolveOutcome::Preparing(progress) => {
                            self.pending_launches
                                .lock()
                                .await
                                .insert(launch.plugin_id.clone(), launch.clone());
                            return Ok(PluginRuntimeSnapshot {
                                kind,
                                state: "preparing".to_owned(),
                                runtime_source: Some("managed".to_owned()),
                                runtime_version: Some(progress.version),
                                status_message: Some(progress.message),
                                progress_percent: progress.percent,
                                ..Default::default()
                            });
                        }
                    }
                }
            };

        self.spawn_http_service_with_command(
            launch,
            kind,
            fp,
            resolved_cmd,
            runtime_source,
            runtime_version,
        )
        .await
    }

    pub async fn ensure_started(
        &self,
        launch: &ManagedPluginLaunch,
    ) -> Result<PluginRuntimeSnapshot, String> {
        validate_id(&launch.plugin_id).map_err(|e| format!("无效插件 ID: {e}"))?;
        let kind = launch.spec.kind.trim().to_ascii_lowercase();
        if kind != "http_service" {
            return self
                .status_for(&launch.plugin_id, Some(&launch.spec), true)
                .await
                .ok_or_else(|| "无效插件运行时配置".to_owned());
        }

        let fp = launch_fingerprint(launch);
        if let Some(snap) = self.existing_running_snapshot(&launch.plugin_id, &kind, &fp).await {
            return Ok(snap);
        }
        if let Some(cached_err) = self.cached_failed_start_error(&launch.plugin_id, &fp).await {
            return Err(cached_err);
        }

        let raw_cmd = launch
            .spec
            .command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("插件 `{}` 的 http_service 运行时缺少 `command`", launch.plugin_id))?;

        let (resolved_cmd, runtime_source, runtime_version) =
            match resolve_runtime_command(&launch.plugin_root, raw_cmd)? {
                ResolvedCommandTarget::LocalBinary(bin) => {
                    (bin, Some("plugin_local".to_owned()), None)
                }
                ResolvedCommandTarget::BareProgram(prog) => {
                    let bin: ResolvedRuntimeBinary =
                        self.runtime_manager.resolve_program_blocking(&prog).await?;
                    (
                        bin.path,
                        Some(bin.source.as_str().to_owned()),
                        bin.version.map(|v| v.to_string()),
                    )
                }
            };

        self.spawn_http_service_with_command(
            launch,
            kind,
            fp,
            resolved_cmd,
            runtime_source,
            runtime_version,
        )
        .await
    }

    async fn existing_running_snapshot(
        &self,
        plugin_id: &str,
        kind: &str,
        fp: &str,
    ) -> Option<PluginRuntimeSnapshot> {
        let mut guard = self.procs.lock().await;
        let existing = guard.get_mut(plugin_id)?;
        let alive = existing.child.try_wait().ok().flatten().is_none();
        if alive && existing.fingerprint == fp && existing.state == "running" {
            return Some(PluginRuntimeSnapshot {
                kind: kind.to_owned(),
                state: existing.state.clone(),
                pid: existing.pid,
                port: Some(existing.port),
                base_url: Some(existing.base_url.clone()),
                rpc_available: existing
                    .spec
                    .rpc_path
                    .as_deref()
                    .is_some_and(is_safe_http_subpath)
                    || existing
                        .spec
                        .rpc_script
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty()),
                mcp_url: existing
                    .spec
                    .mcp_path
                    .as_deref()
                    .filter(|p| is_safe_http_subpath(p))
                    .map(|p| format!("{}{p}", existing.base_url)),
                error: existing.error.clone(),
                restarts: existing.restarts,
                started_at: Some(existing.started_at.clone()),
                runtime_source: existing.runtime_source.clone(),
                runtime_version: existing.runtime_version.clone(),
                status_message: None,
                progress_percent: None,
            });
        }
        None
    }

    async fn cached_failed_start_error(&self, plugin_id: &str, fp: &str) -> Option<String> {
        let failed = self.failed_starts.lock().await;
        if let Some((cached_fp, failed_at, cached_err)) = failed.get(plugin_id) {
            if cached_fp == fp && failed_at.elapsed() < FAILED_START_COOLDOWN {
                return Some(cached_err.clone());
            }
        }
        None
    }

    async fn spawn_http_service_with_command(
        &self,
        launch: &ManagedPluginLaunch,
        kind: String,
        fp: String,
        resolved_cmd: PathBuf,
        runtime_source: Option<String>,
        runtime_version: Option<String>,
    ) -> Result<PluginRuntimeSnapshot, String> {
        let mut prev_restarts = 0u32;
        {
            let mut guard = self.procs.lock().await;
            if let Some(existing) = guard.get_mut(&launch.plugin_id) {
                let alive = existing.child.try_wait().ok().flatten().is_none();
                if alive && existing.fingerprint == fp && existing.state == "running" {
                    return Ok(PluginRuntimeSnapshot {
                        kind,
                        state: existing.state.clone(),
                        pid: existing.pid,
                        port: Some(existing.port),
                        base_url: Some(existing.base_url.clone()),
                        rpc_available: existing
                            .spec
                            .rpc_path
                            .as_deref()
                            .is_some_and(is_safe_http_subpath)
                            || existing
                                .spec
                                .rpc_script
                                .as_deref()
                                .is_some_and(|s| !s.trim().is_empty()),
                        mcp_url: existing
                            .spec
                            .mcp_path
                            .as_deref()
                            .filter(|p| is_safe_http_subpath(p))
                            .map(|p| format!("{}{p}", existing.base_url)),
                        error: existing.error.clone(),
                        restarts: existing.restarts,
                        started_at: Some(existing.started_at.clone()),
                        runtime_source: existing.runtime_source.clone(),
                        runtime_version: existing.runtime_version.clone(),
                        status_message: None,
                        progress_percent: None,
                    });
                }
                prev_restarts = existing.restarts.saturating_add(1);
                let _ = existing.child.start_kill();
                guard.remove(&launch.plugin_id);
            }
        }
        self.pending_launches.lock().await.remove(&launch.plugin_id);
        let port = allocate_loopback_port()?;
        let base_url = format!("http://127.0.0.1:{port}");
        let plugin_data_dir = self.plugin_data_dir(&launch.plugin_id);
        std::fs::create_dir_all(&plugin_data_dir)
            .map_err(|e| format!("创建插件数据目录失败: {e}"))?;

        let server_url = default_server_url();
        let expanded_args: Vec<String> = launch
            .spec
            .args
            .iter()
            .map(|a| expand_template(a, port, &plugin_data_dir, &launch.plugin_root, &server_url))
            .collect();

        let env_map = self.collect_plugin_env(
            &launch.plugin_id,
            &launch.plugin_root,
            &plugin_data_dir,
            Some(port),
            &launch.spec,
            &launch.config_values,
        );
        let host_token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let plugin_api_base = format!("{server_url}/api/plugins/{}", launch.plugin_id);

        let mut std_cmd = std::process::Command::new(&resolved_cmd);
        scrub_sensitive_host_env_std(&mut std_cmd);
        std_cmd
            .args(&expanded_args)
            .current_dir(&launch.plugin_root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .env("ASTMORA_PLUGIN_HOST_TOKEN", &host_token)
            .env("ASTMORA_APP_HOST_TOKEN", &host_token)
            .env("ASTMORA_APP_SSO_SECRET", &self.sso_secret)
            .env("ASTMORA_PLUGIN_API_BASE", &plugin_api_base)
            .env("ASTMORA_APP_API_BASE", &plugin_api_base);
        for (k, v) in env_map {
            std_cmd.env(k, v);
        }

        let mut child = match spawn_managed_child(std_cmd) {
            Ok(c) => c,
            Err(e) => {
                let err_text = format!(
                    "启动托管插件 `{}` 失败（命令 {}）: {e}",
                    launch.plugin_id,
                    resolved_cmd.display()
                );
                let mut failed = self.failed_starts.lock().await;
                failed.insert(
                    launch.plugin_id.clone(),
                    (fp, std::time::Instant::now(), err_text.clone()),
                );
                return Err(err_text);
            }
        };
        let pid = child.id();
        let started_at = Utc::now().to_rfc3339();

        // Wait for health probe (or process exit)
        let health_path = launch
            .spec
            .health_path
            .as_deref()
            .filter(|p| is_safe_http_subpath(p))
            .unwrap_or("/health");
        let health_url = format!("{base_url}{health_path}");
        let wait_secs = launch
            .spec
            .timeout_secs
            .unwrap_or(DEFAULT_STARTUP_WAIT_SECS)
            .clamp(2, 30);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_secs);

        let mut ready = false;
        let mut err_msg: Option<String> = None;
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(exit)) = child.try_wait() {
                let mut stderr_tail = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    let mut buf = vec![0u8; 1024];
                    if let Ok(Ok(n)) =
                        tokio::time::timeout(Duration::from_millis(200), stderr.read(&mut buf)).await
                    {
                        stderr_tail = String::from_utf8_lossy(&buf[..n]).trim().to_owned();
                    }
                }
                err_msg = Some(if stderr_tail.is_empty() {
                    format!("托管进程启动后立即退出（{exit}）")
                } else {
                    format!("托管进程启动后立即退出（{exit}）：{stderr_tail}")
                });
                break;
            }
            if let Ok(resp) = self.http.get(&health_url).send().await {
                if resp.status().is_success() {
                    ready = true;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(HEALTH_POLL_INTERVAL_MS)).await;
        }

        let state = if ready {
            "running".to_owned()
        } else {
            if err_msg.is_none() {
                err_msg = Some(format!(
                    "托管服务未在 {wait_secs}s 内通过健康检查 ({health_path})"
                ));
            }
            "error".to_owned()
        };

        let mcp_url = launch
            .spec
            .mcp_path
            .as_deref()
            .filter(|p| is_safe_http_subpath(p))
            .map(|p| format!("{base_url}{p}"));
        let rpc_available = ready
            && (launch
                .spec
                .rpc_path
                .as_deref()
                .is_some_and(is_safe_http_subpath)
                || launch
                    .spec
                    .rpc_script
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty()));

        let snap = PluginRuntimeSnapshot {
            kind,
            state: state.clone(),
            pid: if ready { pid } else { None },
            port: Some(port),
            base_url: Some(base_url.clone()),
            rpc_available,
            mcp_url,
            error: err_msg.clone(),
            restarts: prev_restarts,
            started_at: Some(started_at.clone()),
            runtime_source: runtime_source.clone(),
            runtime_version: runtime_version.clone(),
            status_message: None,
            progress_percent: None,
        };

        if ready {
            self.failed_starts.lock().await.remove(&launch.plugin_id);
            let mut guard = self.procs.lock().await;
            guard.insert(
                launch.plugin_id.clone(),
                ManagedProcessEntry {
                    child,
                    pid,
                    port,
                    base_url,
                    spec: launch.spec.clone(),
                    state,
                    error: err_msg,
                    restarts: prev_restarts,
                    started_at,
                    fingerprint: fp,
                    host_token,
                    runtime_source: runtime_source.clone(),
                    runtime_version: runtime_version.clone(),
                },
            );
            self.events.publish(
                "plugin.runtime_changed",
                &launch.plugin_id,
                json!({
                    "state": "running",
                    "port": port,
                    "runtime_source": runtime_source,
                    "runtime_version": runtime_version,
                }),
            );
            Ok(snap)
        } else {
            let _ = child.start_kill();
            let err_text = err_msg.unwrap_or_else(|| "托管服务启动失败".to_owned());
            let should_publish = {
                let mut failed = self.failed_starts.lock().await;
                let unchanged = failed
                    .get(&launch.plugin_id)
                    .is_some_and(|(old_fp, _, old_err)| *old_fp == fp && *old_err == err_text);
                failed.insert(
                    launch.plugin_id.clone(),
                    (fp, std::time::Instant::now(), err_text.clone()),
                );
                !unchanged
            };
            if should_publish {
                self.events.publish(
                    "plugin.runtime_changed",
                    &launch.plugin_id,
                    json!({ "state": "error", "error": err_text }),
                );
            }
            Err(err_text)
        }
    }

    pub async fn stop(&self, plugin_id: &str) {
        self.failed_starts.lock().await.remove(plugin_id);
        self.pending_launches.lock().await.remove(plugin_id);
        let mut guard = self.procs.lock().await;
        if let Some(mut entry) = guard.remove(plugin_id) {
            let _ = entry.child.start_kill();
            let _ = entry.child.wait().await;
            self.events.publish(
                "plugin.runtime_changed",
                plugin_id,
                json!({ "state": "stopped" }),
            );
        }
    }

    pub async fn restart(
        &self,
        launch: &ManagedPluginLaunch,
    ) -> Result<PluginRuntimeSnapshot, String> {
        self.stop(&launch.plugin_id).await;
        self.ensure_started(launch).await
    }

    pub async fn running_base_url(&self, plugin_id: &str) -> Option<String> {
        let mut guard = self.procs.lock().await;
        let entry = guard.get_mut(plugin_id)?;
        if entry.child.try_wait().ok().flatten().is_some() {
            entry.state = "error".to_owned();
            entry.pid = None;
            return None;
        }
        (entry.state == "running").then(|| entry.base_url.clone())
    }

    pub async fn verify_host_token(&self, plugin_id: &str, supplied: &str) -> bool {
        let supplied = supplied.trim();
        if supplied.is_empty() {
            return false;
        }
        let mut guard = self.procs.lock().await;
        let Some(entry) = guard.get_mut(plugin_id) else {
            return false;
        };
        if entry.child.try_wait().ok().flatten().is_some() {
            entry.state = "error".to_owned();
            entry.pid = None;
            return false;
        }
        let expected = entry.host_token.as_bytes();
        let got = supplied.as_bytes();
        if expected.len() != got.len() {
            return false;
        }
        let mut diff = 0u8;
        for (a, b) in expected.iter().zip(got.iter()) {
            diff |= a ^ b;
        }
        diff == 0
    }

    pub async fn all_running_mcp_urls(&self) -> BTreeMap<String, String> {
        let mut guard = self.procs.lock().await;
        let mut out = BTreeMap::new();
        for (pid, entry) in guard.iter_mut() {
            if entry.child.try_wait().ok().flatten().is_some() {
                entry.state = "error".to_owned();
                entry.pid = None;
                continue;
            }
            if entry.state == "running" {
                if let Some(p) = entry
                    .spec
                    .mcp_path
                    .as_deref()
                    .filter(|s| is_safe_http_subpath(s))
                {
                    out.insert(pid.clone(), format!("{}{p}", entry.base_url));
                }
            }
        }
        out
    }

    /// Execute a generic plugin RPC call against a managed HTTP service or on-demand `rpc_script`.
    pub async fn call_managed_rpc(
        &self,
        launch: &ManagedPluginLaunch,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let method_clean = method.trim();
        if method_clean.is_empty()
            || method_clean.len() > 128
            || method_clean.chars().any(char::is_control)
        {
            return Err("非法的 RPC 方法名".to_owned());
        }

        let kind = launch.spec.kind.trim().to_ascii_lowercase();
        if kind == "http_service" {
            if let Some(rpc_path) = launch
                .spec
                .rpc_path
                .as_deref()
                .filter(|p| is_safe_http_subpath(p))
            {
                let snap = self.ensure_started(launch).await?;
                let base = snap
                    .base_url
                    .ok_or_else(|| format!("插件 `{}` 托管服务地址不可用", launch.plugin_id))?;
                let url = format!("{base}{rpc_path}");
                let resp = self
                    .http
                    .post(&url)
                    .json(&json!({
                        "plugin_id": launch.plugin_id,
                        "method": method_clean,
                        "params": params,
                    }))
                    .send()
                    .await
                    .map_err(|e| format!("调用托管插件 `{}` RPC 失败: {e}", launch.plugin_id))?;
                let status = resp.status();
                let bytes = read_bounded_response(resp, MAX_RPC_BODY_BYTES).await?;
                let parsed: Value = serde_json::from_slice(&bytes).map_err(|e| {
                    format!("插件 `{}` RPC 返回非法 JSON（HTTP {}）: {e}", launch.plugin_id, status.as_u16())
                })?;
                if !status.is_success() {
                    let msg = parsed
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("插件 RPC 执行失败");
                    return Err(format!("{msg} (HTTP {})", status.as_u16()));
                }
                if parsed.get("ok").and_then(Value::as_bool) == Some(false) {
                    let msg = parsed
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("插件 RPC 返回失败");
                    return Err(msg.to_owned());
                }
                return Ok(parsed.get("result").cloned().unwrap_or(parsed));
            }
        }

        if let Some(ref rel_script) = launch.spec.rpc_script {
            return self
                .run_script_rpc(launch, rel_script, method_clean, params)
                .await;
        }

        Err(format!("插件 `{}` 未声明可用的 RPC 后端", launch.plugin_id))
    }

    async fn run_script_rpc(
        &self,
        launch: &ManagedPluginLaunch,
        rel_script: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let (canon_root, canon_script) = resolve_confined_script(&launch.plugin_root, rel_script)?;
        let plugin_data_dir = self.plugin_data_dir(&launch.plugin_id);
        std::fs::create_dir_all(&plugin_data_dir)
            .map_err(|e| format!("创建插件数据目录失败: {e}"))?;

        let ext = canon_script
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();

        let mut cmd = match ext.as_str() {
            "py" => {
                let bin = self.runtime_manager.resolve_program_blocking("python3").await?;
                let mut c = Command::new(bin.path);
                c.arg(&canon_script);
                c
            }
            "sh" => {
                let mut c = Command::new("/bin/sh");
                c.arg(&canon_script);
                c
            }
            "js" | "mjs" | "cjs" => {
                let bin = self.runtime_manager.resolve_program_blocking("node").await?;
                let mut c = Command::new(bin.path);
                c.arg(&canon_script);
                c
            }
            _ => Command::new(&canon_script),
        };

        let env_map = self.collect_plugin_env(
            &launch.plugin_id,
            &canon_root,
            &plugin_data_dir,
            None,
            &launch.spec,
            &launch.config_values,
        );
        scrub_sensitive_host_env_tokio(&mut cmd);
        cmd.current_dir(&canon_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (k, v) in env_map {
            cmd.env(k, v);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动插件 RPC 脚本 `{rel_script}` 失败: {e}"))?;

        let req_payload = json!({
            "plugin_id": launch.plugin_id,
            "method": method,
            "params": params,
            "config": launch.config_values,
            "data_dir": plugin_data_dir.display().to_string(),
        });
        if let Some(mut stdin) = child.stdin.take() {
            let bytes = serde_json::to_vec(&req_payload).unwrap_or_default();
            let _ = stdin.write_all(&bytes).await;
            let _ = stdin.shutdown().await;
        }

        let timeout = Duration::from_secs(
            launch
                .spec
                .timeout_secs
                .unwrap_or(DEFAULT_RPC_TIMEOUT_SECS)
                .clamp(1, MAX_RPC_TIMEOUT_SECS),
        );
        let output = tokio::time::timeout(timeout, child.wait_with_output())
            .await
            .map_err(|_| {
                format!(
                    "插件 RPC 脚本 `{rel_script}` 执行超时（{}s）",
                    timeout.as_secs()
                )
            })?
            .map_err(|e| format!("插件 RPC 脚本 `{rel_script}` 执行失败: {e}"))?;

        if output.stdout.len() > MAX_RPC_BODY_BYTES {
            return Err("插件 RPC 脚本输出超过 4 MB 上限".to_owned());
        }
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();

        if !output.status.success() {
            let detail = if !stderr.is_empty() {
                stderr
            } else if !stdout.is_empty() {
                stdout
            } else {
                format!("exit status {:?}", output.status.code())
            };
            return Err(format!("插件 RPC 脚本执行失败: {detail}"));
        }

        let parsed: Value = serde_json::from_str(&stdout)
            .map_err(|e| format!("插件 RPC 脚本返回非法 JSON: {e}"))?;
        if parsed.get("ok").and_then(Value::as_bool) == Some(false) {
            let msg = parsed
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("插件 RPC 脚本返回错误");
            return Err(msg.to_owned());
        }
        Ok(parsed.get("result").cloned().unwrap_or(parsed))
    }

    /// Execute an app-declared CLI script (`agent.cli.entry`) confined inside the app root
    /// with isolated `DATA_DIR` / `ASTMORA_APP_*` / config environment variables injected.
    pub async fn run_cli_script(
        &self,
        launch: &ManagedPluginLaunch,
        rel_script: &str,
        args: &[String],
    ) -> Result<Value, String> {
        if args.len() > 64 {
            return Err("CLI 参数过多（最多 64 个）".to_owned());
        }
        let (canon_root, canon_script) = resolve_confined_script(&launch.plugin_root, rel_script)?;
        let plugin_data_dir = self.plugin_data_dir(&launch.plugin_id);
        std::fs::create_dir_all(&plugin_data_dir)
            .map_err(|e| format!("创建应用数据目录失败: {e}"))?;

        let ext = canon_script
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();

        let mut cmd = match ext.as_str() {
            "py" => {
                let bin = self.runtime_manager.resolve_program_blocking("python3").await?;
                let mut c = Command::new(bin.path);
                c.arg(&canon_script);
                c
            }
            "sh" => {
                let mut c = Command::new("/bin/sh");
                c.arg(&canon_script);
                c
            }
            "js" | "mjs" | "cjs" => {
                let bin = self.runtime_manager.resolve_program_blocking("node").await?;
                let mut c = Command::new(bin.path);
                c.arg(&canon_script);
                c
            }
            _ => Command::new(&canon_script),
        };
        cmd.args(args);

        let env_map = self.collect_plugin_env(
            &launch.plugin_id,
            &canon_root,
            &plugin_data_dir,
            None,
            &launch.spec,
            &launch.config_values,
        );
        scrub_sensitive_host_env_tokio(&mut cmd);
        cmd.current_dir(&canon_root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (k, v) in env_map {
            cmd.env(k, v);
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("启动应用 CLI 脚本 `{rel_script}` 失败: {e}"))?;

        let timeout = Duration::from_secs(
            launch
                .spec
                .timeout_secs
                .unwrap_or(DEFAULT_RPC_TIMEOUT_SECS)
                .clamp(1, MAX_RPC_TIMEOUT_SECS),
        );
        let output = tokio::time::timeout(timeout, child.wait_with_output())
            .await
            .map_err(|_| {
                format!(
                    "应用 CLI 脚本 `{rel_script}` 执行超时（{}s）",
                    timeout.as_secs()
                )
            })?
            .map_err(|e| format!("应用 CLI 脚本 `{rel_script}` 执行失败: {e}"))?;

        if output.stdout.len() > MAX_RPC_BODY_BYTES || output.stderr.len() > MAX_RPC_BODY_BYTES {
            return Err("应用 CLI 脚本输出超过 4 MB 上限".to_owned());
        }
        let exit_code = output.status.code().unwrap_or(if output.status.success() { 0 } else { 1 });
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        Ok(json!({
            "ok": output.status.success(),
            "exit_code": exit_code,
            "stdout": stdout,
            "stderr": stderr,
        }))
    }
}

/// Returns true when an environment variable name likely holds a host/server secret that must
/// never leak into managed plugin or app child processes unless explicitly re-injected via
/// `collect_plugin_env()`.
pub(crate) fn is_sensitive_host_env_key(key: &str) -> bool {
    let upper = key.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return false;
    }
    if matches!(
        upper.as_str(),
        "ASTMORA_TOKEN"
            | "ASTMORA_LLM_API_KEY"
            | "ASTMORA_VAULT_MASTER_KEY"
            | "ASTMORA_HUB_ADMIN_KEY"
            | "ASTMORA_HUB_ACCESS_KEY"
            | "ASTMORA_DATABASE_URL"
            | "ASTMORA_AGENT_DATABASE_URL"
            | "DATABASE_URL"
            | "REDIS_URL"
            | "OPENAI_API_KEY"
            | "ANTHROPIC_API_KEY"
            | "DEEPSEEK_API_KEY"
            | "GEMINI_API_KEY"
            | "GOOGLE_API_KEY"
            | "AWS_SECRET_ACCESS_KEY"
            | "AWS_SESSION_TOKEN"
            | "GITHUB_TOKEN"
            | "GH_TOKEN"
    ) {
        return true;
    }
    if upper.starts_with("ASTMORA_")
        && (upper.contains("KEY")
            || upper.contains("SECRET")
            || upper.contains("TOKEN")
            || upper.contains("PASS"))
    {
        return true;
    }
    upper.ends_with("_API_KEY")
        || upper.ends_with("_SECRET")
        || upper.ends_with("_SECRET_KEY")
        || upper.ends_with("_ACCESS_TOKEN")
        || upper.ends_with("_REFRESH_TOKEN")
        || upper.ends_with("_PRIVATE_KEY")
        || upper.ends_with("_PASSWORD")
        || upper.ends_with("_PASSWD")
        || upper.ends_with("_AUTH_TOKEN")
}

fn scrub_sensitive_host_env_std(cmd: &mut std::process::Command) {
    for (k, _) in std::env::vars() {
        if is_sensitive_host_env_key(&k) {
            cmd.env_remove(&k);
        }
    }
}

fn scrub_sensitive_host_env_tokio(cmd: &mut Command) {
    for (k, _) in std::env::vars() {
        if is_sensitive_host_env_key(&k) {
            cmd.env_remove(&k);
        }
    }
}

#[cfg(test)]
mod env_scrub_tests {
    use super::is_sensitive_host_env_key;

    #[test]
    fn strips_host_secrets_while_preserving_standard_runtime_vars() {
        assert!(is_sensitive_host_env_key("ASTMORA_LLM_API_KEY"));
        assert!(is_sensitive_host_env_key("ASTMORA_TOKEN"));
        assert!(is_sensitive_host_env_key("ASTMORA_DATABASE_URL"));
        assert!(is_sensitive_host_env_key("OPENAI_API_KEY"));
        assert!(is_sensitive_host_env_key("STRIPE_SECRET"));
        assert!(is_sensitive_host_env_key("DB_PASSWORD"));
        assert!(!is_sensitive_host_env_key("PATH"));
        assert!(!is_sensitive_host_env_key("HOME"));
        assert!(!is_sensitive_host_env_key("LANG"));
        assert!(!is_sensitive_host_env_key("ASTMORA_ROOT"));
    }
}
