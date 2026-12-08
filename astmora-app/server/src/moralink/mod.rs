//! MoraLink (`astmora-link2`) CLI-Only Infrastructure Bridge.
//!
//! Routes all MoraLink control & data operations exclusively through the external `moralink` CLI
//! binary (`moralink repl --via control` for persistent multiplexed JSON RPC and
//! `moralink acp turn` for streaming Remote ACP turns) without pulling any Link2 crates or making
//! direct HTTP/WebSocket connections from `astmora-server`.
//!
//! When the `moralink` CLI binary is not installed on the host, every capability cleanly reports
//! `MORALINK_CLI_MISSING_MSG` (`supported: false`) so Astmora degrades gracefully to local mode.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, RwLock,
    },
    time::{Duration, Instant},
};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
};
use uuid::Uuid;

use crate::{
    config::{ConfigStore, UpsertConfigItem},
    domain::{
        CredentialFilter, CredentialKind, CredentialScope, CredentialStore, UpsertCredentialRequest,
    },
    llm::{
        AcpAgentInfo, AcpError, AcpEvent, AcpMcpServer, AcpMcpTransport, AcpTurnOutcome,
        AcpTurnRequest,
    },
    runtime::ToolExecutionOutput,
};

pub const MORALINK_DEVICE_PREFIX: &str = "ml:";
pub const CONFIG_KEY_MORALINK_ENABLED: &str = "ASTMORA_MORALINK_ENABLED";
pub const CONFIG_KEY_MORALINK_RELEASES_URL: &str = "MORALINK_RELEASES_URL";
pub const CONFIG_KEY_MORALINK_CLI: &str = "ASTMORA_MORALINK_CLI";
pub const CREDENTIAL_ID_MORALINK: &str = "moralink";
pub const MORALINK_CLI_MISSING_CODE: &str = "moralink_cli_not_installed";
pub const MORALINK_CLI_MISSING_MSG: &str =
    "未检测到 moralink CLI，当前跨端互联功能不支持（请先安装 MoraLink）";

const ASSET_CACHE_TTL: Duration = Duration::from_secs(5);
const STDERR_TAIL_LIMIT: usize = 4096;
const REPL_STDIN_CHANNEL_CAP: usize = 256;
const MAX_CLI_LINE_BYTES: usize = 16 * 1024 * 1024;
const MAX_REMOTE_FILE_BYTES: usize = 16 * 1024 * 1024;
const ACP_STDIN_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const ACP_CANCEL_WRITE_TIMEOUT: Duration = Duration::from_secs(2);

pub fn is_cli_missing_error(err: &str) -> bool {
    err.contains(MORALINK_CLI_MISSING_CODE) || err.contains("未检测到 moralink CLI")
}

pub fn parse_moralink_asset_id(device_id: &str) -> Option<&str> {
    device_id
        .trim()
        .strip_prefix(MORALINK_DEVICE_PREFIX)
        .filter(|s| !s.is_empty())
}

/// Reject asset ids that a CLI could reinterpret as an option flag or a path segment.
fn validate_moralink_asset_id<'a>(raw: &'a str) -> Result<&'a str, String> {
    let id = raw.trim();
    if id.is_empty() {
        return Err("MoraLink 资产 ID 不能为空".to_owned());
    }
    if id.chars().count() > 128 {
        return Err("MoraLink 资产 ID 过长（上限 128 字符）".to_owned());
    }
    if id.starts_with('-') {
        return Err(format!("MoraLink 资产 ID 非法（禁止以 `-` 开头）: {id}"));
    }
    if id.contains("..") || id.contains('/') || id.contains('\\') {
        return Err(format!(
            "MoraLink 资产 ID 非法（禁止路径分隔符与 `..`）: {id}"
        ));
    }
    if id.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("MoraLink 资产 ID 非法（禁止空白与控制字符）: {id}"));
    }
    Ok(id)
}

fn parse_host_ip(host: &str) -> Option<std::net::IpAddr> {
    let bare = host.trim().trim_start_matches('[').trim_end_matches(']');
    bare.parse::<std::net::IpAddr>().ok()
}

fn ip_is_unspecified(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_unspecified(),
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.is_unspecified(),
            None => v6.is_unspecified(),
        },
    }
}

fn ip_is_loopback(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_loopback(),
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.is_loopback(),
            None => v6.is_loopback(),
        },
    }
}

fn ip_is_link_local(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_link_local(),
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.is_link_local(),
            None => (v6.segments()[0] & 0xffc0) == 0xfe80,
        },
    }
}

/// Validate a MoraLink control-plane / release URL. Loopback and LAN stay allowed
/// (local self-hosted Link2 nodes), while unspecified / link-local / metadata targets are refused.
fn validate_moralink_url(raw: &str, label: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{label} 不能为空"));
    }
    if trimmed.chars().count() > 512 {
        return Err(format!("{label} 过长（上限 512 字符）"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(format!("{label} 包含控制字符"));
    }
    let parsed = reqwest::Url::parse(trimmed).map_err(|e| format!("{label} 不是合法 URL: {e}"))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(format!("{label} 必须以 http:// 或 https:// 开头"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!("{label} 不允许携带用户名或密码"));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(format!("{label} 不允许携带 query 或 fragment"));
    }
    let host = parsed
        .host_str()
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .ok_or_else(|| format!("{label} 缺少主机名"))?;
    if let Some(ip) = parse_host_ip(host) {
        if ip_is_unspecified(ip) || ip_is_link_local(ip) {
            return Err(format!(
                "{label} 不允许指向未指定地址或链路本地/云元数据地址: {host}"
            ));
        }
    }
    Ok(trimmed.trim_end_matches('/').to_owned())
}

/// Reject Base64 payloads whose encoded size cannot fit inside `MAX_REMOTE_FILE_BYTES`.
fn check_remote_b64_len(b64_len: usize) -> Result<(), String> {
    if b64_len > (MAX_REMOTE_FILE_BYTES / 3 + 2) * 4 {
        return Err(format!("远程文件超过 {MAX_REMOTE_FILE_BYTES} 字节上限"));
    }
    Ok(())
}

fn line_too_long(max_bytes: usize) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("MoraLink CLI 输出单行超过 {max_bytes} 字节上限"),
    )
}

/// Read one `\n`-terminated line with a hard byte budget (never grows unbounded).
async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<Option<String>> {
    let mut buf: Vec<u8> = Vec::new();
    let mut saw_any = false;
    loop {
        let (consumed, done) = {
            let available = reader.fill_buf().await?;
            if available.is_empty() {
                break;
            }
            saw_any = true;
            match available.iter().position(|&b| b == b'\n') {
                Some(pos) => {
                    if buf.len() + pos > max_bytes {
                        return Err(line_too_long(max_bytes));
                    }
                    buf.extend_from_slice(&available[..pos]);
                    (pos + 1, true)
                }
                None => {
                    if buf.len() + available.len() > max_bytes {
                        return Err(line_too_long(max_bytes));
                    }
                    buf.extend_from_slice(available);
                    (available.len(), false)
                }
            }
        };
        reader.consume(consumed);
        if done {
            break;
        }
    }
    if !saw_any {
        return Ok(None);
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

/// Wake every in-flight `call_repl` waiter immediately with `msg`.
fn fail_all_pending(pending: &ReplPendingMap, msg: &str) {
    let waiters: Vec<_> = {
        let mut guard = pending.lock().unwrap_or_else(|e| e.into_inner());
        guard.drain().map(|(_, tx)| tx).collect()
    };
    for tx in waiters {
        let _ = tx.send(Err(msg.to_owned()));
    }
}

/// RAII registration of an in-flight request id: removes it on timeout or future cancellation.
struct PendingGuard<'a> {
    pending: &'a ReplPendingMap,
    req_id: String,
    armed: bool,
}

impl<'a> PendingGuard<'a> {
    fn register(
        pending: &'a ReplPendingMap,
        req_id: String,
        tx: oneshot::Sender<Result<Value, String>>,
    ) -> Self {
        {
            let mut guard = pending.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(req_id.clone(), tx);
        }
        Self {
            pending,
            req_id,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&self.req_id);
        }
    }
}

fn ok_text(content: impl Into<String>) -> ToolExecutionOutput {
    ToolExecutionOutput {
        ok: true,
        content: content.into(),
        images: Vec::new(),
        tool_path: None,
        tool_paths: Vec::new(),
        fork_done_summary: None,
        compact_applied: None,
        error_code: None,
        spilled_path: None,
    }
}

pub fn format_moralink_device_id(asset_id: &str) -> String {
    format!("{MORALINK_DEVICE_PREFIX}{}", asset_id.trim())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MoraLinkActionSpec {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub dangerous: bool,
    #[serde(default)]
    pub required_cap: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MoraLinkAsset {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub host_node_id: Option<String>,
    #[serde(default)]
    pub host_node_code: Option<String>,
    #[serde(default)]
    pub host_platform: Option<String>,
    #[serde(default)]
    pub is_primary_node: bool,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub virtual_ip: Option<String>,
    #[serde(default)]
    pub target_host: Option<String>,
    #[serde(default)]
    pub target_port: Option<u16>,
    #[serde(default)]
    pub target_proto: String,
    #[serde(default)]
    pub actions: Vec<MoraLinkActionSpec>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub groups: Vec<String>,
    #[serde(default)]
    pub advertise_exit: bool,
    #[serde(default)]
    pub acp_agents: Vec<AcpAgentInfo>,
}

impl MoraLinkAsset {
    pub fn display_name(&self) -> String {
        let name = self.name.trim();
        if !name.is_empty() {
            return name.to_owned();
        }
        let alias = self.alias.trim();
        if !alias.is_empty() {
            return alias.to_owned();
        }
        self.id.clone()
    }

    pub fn platform_str(&self) -> &str {
        self.host_platform.as_deref().unwrap_or("").trim()
    }

    pub fn is_phone_or_tablet(&self) -> bool {
        matches!(self.kind.as_str(), "phone" | "tablet")
            || matches!(self.platform_str(), "android" | "harmonyos")
    }

    pub fn is_compute_node(&self) -> bool {
        if self.is_phone_or_tablet() {
            return false;
        }
        matches!(
            self.kind.as_str(),
            "desktop" | "server" | "nas" | "router" | "edge"
        ) || matches!(self.platform_str(), "windows" | "linux" | "macos")
    }

    pub fn has_action(&self, name: &str) -> bool {
        self.actions.iter().any(|a| a.name == name)
    }

    pub fn supports_fs_hands(&self) -> bool {
        self.has_action("fs.list") || self.has_action("fs.read")
    }

    pub fn supports_shell_hands(&self) -> bool {
        self.has_action("sys.shell") || self.has_action("sys.exec")
    }

    pub fn supports_workspace_hands(&self) -> bool {
        self.is_compute_node() && (self.supports_fs_hands() || self.supports_shell_hands())
    }

    pub fn normalized_os(&self) -> &str {
        match self.platform_str().to_ascii_lowercase().as_str() {
            "windows" => "windows",
            "linux" => "linux",
            "macos" => "macos",
            "android" => "android",
            "harmonyos" => "harmonyos",
            _ => "",
        }
    }
}

#[derive(Clone, Debug)]
struct ResolvedConnection {
    server_url: String,
    access_key: String,
    releases_url: Option<String>,
    source: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct MoraLinkStatus {
    pub enabled: bool,
    pub installed: bool,
    pub supported: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cli_path: Option<String>,
    pub local_node_running: bool,
    pub local_profile_detected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_device_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_device_name: Option<String>,
    pub configured: bool,
    pub credential_saved: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub releases_url: Option<String>,
    pub connected: bool,
    pub total_assets: usize,
    pub online_assets: usize,
    pub hands_assets: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

struct CachedAssets {
    fetched_at: Instant,
    server_url: String,
    assets: Vec<MoraLinkAsset>,
}

type ReplPendingMap =
    Arc<std::sync::Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>>;

struct ReplSession {
    fingerprint: String,
    generation: u64,
    alive: Arc<AtomicBool>,
    tx: mpsc::Sender<String>,
    pending: ReplPendingMap,
    stderr_tail: Arc<std::sync::Mutex<String>>,
    _child: Child,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for ReplSession {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        fail_all_pending(&self.pending, "MoraLink CLI 会话已关闭");
        for task in self.tasks.drain(..) {
            task.abort();
        }
    }
}

impl ReplSession {
    fn spawn(
        cli_path: &Path,
        conn: &ResolvedConnection,
        fingerprint: String,
        generation: u64,
    ) -> Result<Self, String> {
        let mut cmd = Command::new(cli_path);
        cmd.args(["repl", "--via", "control"])
            .env("ASTMORA_SERVER", &conn.server_url)
            .env("ASTMORA_KEY", &conn.access_key)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动 moralink CLI 会话失败 ({}): {e}", cli_path.display()))?;
        let mut child_stdin = child
            .stdin
            .take()
            .ok_or_else(|| "moralink CLI 缺少 stdin 管道".to_owned())?;
        let child_stdout = child
            .stdout
            .take()
            .ok_or_else(|| "moralink CLI 缺少 stdout 管道".to_owned())?;
        let child_stderr = child.stderr.take();

        let alive = Arc::new(AtomicBool::new(true));
        let pending: ReplPendingMap = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let stderr_tail = Arc::new(std::sync::Mutex::new(String::new()));
        let (in_tx, mut in_rx) = mpsc::channel::<String>(REPL_STDIN_CHANNEL_CAP);
        let mut tasks = Vec::with_capacity(3);

        if let Some(stderr) = child_stderr {
            let tail_ref = Arc::clone(&stderr_tail);
            tasks.push(tokio::spawn(async move {
                capture_stderr_tail(stderr, tail_ref).await;
            }));
        }

        let alive_writer = Arc::clone(&alive);
        let pending_writer = Arc::clone(&pending);
        tasks.push(tokio::spawn(async move {
            while let Some(mut line) = in_rx.recv().await {
                line.push('\n');
                if child_stdin.write_all(line.as_bytes()).await.is_err()
                    || child_stdin.flush().await.is_err()
                {
                    alive_writer.store(false, Ordering::Release);
                    fail_all_pending(&pending_writer, "MoraLink CLI 写入通道已关闭");
                    break;
                }
            }
        }));

        let alive_reader = Arc::clone(&alive);
        let pending_reader = Arc::clone(&pending);
        let tail_reader = Arc::clone(&stderr_tail);
        tasks.push(tokio::spawn(async move {
            let mut reader = BufReader::new(child_stdout);
            let mut read_failure: Option<String> = None;
            loop {
                match read_bounded_line(&mut reader, MAX_CLI_LINE_BYTES).await {
                    Ok(Some(line)) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                            continue;
                        };
                        let Some(id) = val.get("id").and_then(Value::as_str).map(str::to_owned)
                        else {
                            continue;
                        };
                        let tx = {
                            let mut guard =
                                pending_reader.lock().unwrap_or_else(|e| e.into_inner());
                            guard.remove(&id)
                        };
                        if let Some(tx) = tx {
                            let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
                            if ok {
                                let result = val.get("result").cloned().unwrap_or(Value::Null);
                                let _ = tx.send(Ok(result));
                            } else {
                                let err = val
                                    .get("error")
                                    .and_then(Value::as_str)
                                    .unwrap_or("MoraLink CLI request failed")
                                    .to_owned();
                                let _ = tx.send(Err(err));
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        read_failure = Some(format!("MoraLink CLI 输出异常: {e}"));
                        break;
                    }
                }
            }

            alive_reader.store(false, Ordering::Release);
            let tail = read_stderr_tail(&tail_reader);
            let msg = match read_failure {
                Some(failure) => failure,
                None if tail.is_empty() => "MoraLink CLI 会话已退出".to_owned(),
                None => format!("MoraLink CLI 会话已退出: {tail}"),
            };
            fail_all_pending(&pending_reader, &msg);
        }));

        Ok(Self {
            fingerprint,
            generation,
            alive,
            tx: in_tx,
            pending,
            stderr_tail,
            _child: child,
            tasks,
        })
    }
}

async fn capture_stderr_tail(
    mut stderr: tokio::process::ChildStderr,
    tail: Arc<std::sync::Mutex<String>>,
) {
    let mut buf = [0u8; 1024];
    loop {
        match stderr.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let chunk = String::from_utf8_lossy(&buf[..n]);
                let mut guard = tail.lock().unwrap_or_else(|e| e.into_inner());
                guard.push_str(&chunk);
                if guard.len() > STDERR_TAIL_LIMIT {
                    let excess = guard.len() - STDERR_TAIL_LIMIT;
                    let drain_to = guard
                        .char_indices()
                        .map(|(idx, _)| idx)
                        .find(|&idx| idx >= excess)
                        .unwrap_or(guard.len());
                    guard.drain(..drain_to);
                }
            }
        }
    }
}

fn read_stderr_tail(tail: &Arc<std::sync::Mutex<String>>) -> String {
    tail.lock()
        .unwrap_or_else(|e| e.into_inner())
        .trim()
        .to_owned()
}

#[derive(Clone)]
pub struct MoraLinkBridge {
    credentials: CredentialStore,
    config: ConfigStore,
    cache: Arc<RwLock<Option<CachedAssets>>>,
    acp_cache: Arc<RwLock<HashMap<String, Vec<AcpAgentInfo>>>>,
    repl: Arc<tokio::sync::Mutex<Option<ReplSession>>>,
    repl_generation: Arc<AtomicU64>,
    allow_local_discovery: bool,
    cli_override: Option<PathBuf>,
}

impl MoraLinkBridge {
    pub fn new(credentials: CredentialStore, config: ConfigStore) -> Self {
        Self {
            credentials,
            config,
            cache: Arc::new(RwLock::new(None)),
            acp_cache: Arc::new(RwLock::new(HashMap::new())),
            repl: Arc::new(tokio::sync::Mutex::new(None)),
            repl_generation: Arc::new(AtomicU64::new(0)),
            allow_local_discovery: true,
            cli_override: None,
        }
    }

    /// Test-friendly constructor that disables probing host `~/.astmora-ctl`, `PATH`, or
    /// `127.0.0.1:16889`, reading strictly from the supplied `CredentialStore` and `ConfigStore`.
    pub fn new_isolated(credentials: CredentialStore, config: ConfigStore) -> Self {
        let mut bridge = Self::new(credentials, config);
        bridge.allow_local_discovery = false;
        bridge
    }

    /// Isolated constructor pinned to an explicit `moralink` CLI executable path (used by tests).
    pub fn new_isolated_with_cli(
        credentials: CredentialStore,
        config: ConfigStore,
        cli_path: impl Into<PathBuf>,
    ) -> Self {
        let mut bridge = Self::new_isolated(credentials, config);
        bridge.cli_override = Some(cli_path.into());
        bridge
    }

    pub fn invalidate_cache(&self) {
        {
            let mut guard = self.cache.write().unwrap_or_else(|e| e.into_inner());
            *guard = None;
        }
        {
            let mut guard = self.acp_cache.write().unwrap_or_else(|e| e.into_inner());
            guard.clear();
        }
        self.repl_generation.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut guard) = self.repl.try_lock() {
            *guard = None;
        }
    }

    fn config_flag(&self, key: &str) -> Option<String> {
        if let Ok((items, _)) = self.config.list_views(None) {
            if let Some(item) = items.into_iter().find(|i| i.key == key && i.enabled) {
                let v = item.value.trim().to_owned();
                if !v.is_empty() {
                    return Some(v);
                }
            }
        }
        std::env::var(key)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }

    pub fn resolve_cli_binary(&self) -> Result<PathBuf, String> {
        if let Some(ref explicit) = self.cli_override {
            return if explicit.is_file() {
                Ok(explicit.clone())
            } else {
                Err(MORALINK_CLI_MISSING_MSG.to_owned())
            };
        }
        if let Some(configured) = self.config_flag(CONFIG_KEY_MORALINK_CLI) {
            let p = PathBuf::from(&configured);
            return if p.is_file() {
                Ok(p)
            } else {
                Err(MORALINK_CLI_MISSING_MSG.to_owned())
            };
        }
        if !self.allow_local_discovery {
            return Err(MORALINK_CLI_MISSING_MSG.to_owned());
        }
        detect_local_cli_binary()
            .map(PathBuf::from)
            .ok_or_else(|| MORALINK_CLI_MISSING_MSG.to_owned())
    }

    pub fn is_cli_available(&self) -> bool {
        self.resolve_cli_binary().is_ok()
    }

    fn resolve_vault_connection(&self) -> Option<ResolvedConnection> {
        // 1. Direct lookup by canonical id `moralink`
        let direct = self
            .credentials
            .resolve_unscoped(CREDENTIAL_ID_MORALINK)
            .ok();
        let resolved = direct.or_else(|| {
            let filter = CredentialFilter {
                system: Some("moralink".to_owned()),
                include_disabled: false,
                ..Default::default()
            };
            let (views, _) = self.credentials.list_views(&filter).ok()?;
            let first = views.into_iter().find(|v| !v.is_expired)?;
            self.credentials.resolve_unscoped(&first.id).ok()
        })?;
        if !resolved.view.enabled || resolved.view.is_expired {
            return None;
        }
        let server = resolved
            .field("server")
            .or_else(|| resolved.field("server_url"))
            .or_else(|| resolved.field("base_url"))
            .or_else(|| resolved.field("url"))
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .trim_end_matches('/')
            .to_owned();
        let key = resolved
            .field("access_key")
            .or_else(|| resolved.field("key"))
            .or_else(|| resolved.field("token"))
            .or_else(|| resolved.field("api_key"))
            .map(str::trim)
            .filter(|s| !s.is_empty())?
            .to_owned();
        let releases_url = resolved
            .field("releases_url")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.trim_end_matches('/').to_owned())
            .or_else(|| self.config_flag(CONFIG_KEY_MORALINK_RELEASES_URL));

        Some(ResolvedConnection {
            server_url: server,
            access_key: key,
            releases_url,
            source: "credential_vault",
        })
    }

    fn resolve_env_connection(&self) -> Option<ResolvedConnection> {
        let server = std::env::var("ASTMORA_SERVER")
            .ok()
            .and_then(|s| validate_moralink_url(&s, "ASTMORA_SERVER").ok())?;
        let key = std::env::var("ASTMORA_KEY")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())?;
        let releases_url = self.config_flag(CONFIG_KEY_MORALINK_RELEASES_URL);
        Some(ResolvedConnection {
            server_url: server,
            access_key: key,
            releases_url,
            source: "env",
        })
    }

    fn resolve_local_profile_connection(&self) -> Option<ResolvedConnection> {
        if !self.allow_local_discovery {
            return None;
        }
        for path in candidate_local_profile_paths() {
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(val) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let server = val
                .get("server_url")
                .and_then(Value::as_str)
                .and_then(|s| validate_moralink_url(s, "本地 profile server_url").ok());
            let key = val
                .get("access_key")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            if let (Some(server_url), Some(access_key)) = (server, key) {
                return Some(ResolvedConnection {
                    server_url,
                    access_key,
                    releases_url: self.config_flag(CONFIG_KEY_MORALINK_RELEASES_URL),
                    source: "local_profile",
                });
            }
        }
        None
    }

    /// Returns whether MoraLink integration is currently enabled for this server instance.
    pub fn is_enabled(&self) -> bool {
        if let Some(flag) = self.config_flag(CONFIG_KEY_MORALINK_ENABLED) {
            match flag.to_ascii_lowercase().as_str() {
                "0" | "false" | "off" | "no" => return false,
                "1" | "true" | "on" | "yes" => return true,
                _ => {}
            }
        }
        self.resolve_vault_connection().is_some()
    }

    fn resolve_connection(&self) -> Option<ResolvedConnection> {
        self.resolve_vault_connection()
            .or_else(|| self.resolve_env_connection())
            .or_else(|| self.resolve_local_profile_connection())
    }

    pub fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        self.config
            .upsert_item(UpsertConfigItem {
                key: CONFIG_KEY_MORALINK_ENABLED.to_owned(),
                value: if enabled { "true" } else { "false" }.to_owned(),
                category: Some("plugins".to_owned()),
                description: Some("启用 MoraLink 外置跨端设备管理与远程手脚插件".to_owned()),
                is_secret: Some(false),
                inject_env: Some(false),
                enabled: Some(true),
                preserve_secret_if_empty: true,
            })
            .map_err(|e| e.to_string())?;
        self.invalidate_cache();
        Ok(())
    }

    /// Save (or update) MoraLink connection settings directly into Astmora's encrypted
    /// `CredentialStore` (`id = "moralink"`) and activate the integration.
    pub fn save_credential(
        &self,
        server_url: &str,
        access_key: Option<&str>,
        releases_url: Option<&str>,
    ) -> Result<(), String> {
        let server = validate_moralink_url(server_url, "MoraLink 服务端地址")?;
        let mut public_fields = BTreeMap::new();
        public_fields.insert("server".to_owned(), server.clone());
        if let Some(rel) = releases_url.map(str::trim).filter(|s| !s.is_empty()) {
            public_fields.insert(
                "releases_url".to_owned(),
                validate_moralink_url(rel, "MoraLink 发布源地址")?,
            );
        }
        let mut secrets = BTreeMap::new();
        if let Some(key) = access_key.map(str::trim).filter(|s| !s.is_empty()) {
            secrets.insert("access_key".to_owned(), key.to_owned());
        }
        let mut env_mapping = BTreeMap::new();
        env_mapping.insert("server".to_owned(), "ASTMORA_SERVER".to_owned());
        env_mapping.insert("access_key".to_owned(), "ASTMORA_KEY".to_owned());
        env_mapping.insert(
            "releases_url".to_owned(),
            "MORALINK_RELEASES_URL".to_owned(),
        );

        let req = UpsertCredentialRequest {
            id: CREDENTIAL_ID_MORALINK.to_owned(),
            name: Some("MoraLink 零信任设备连接".to_owned()),
            kind: Some(CredentialKind::Custom),
            system: Some("moralink".to_owned()),
            base_url: Some(server),
            allowed_hosts: None,
            tags: Some(vec!["moralink".to_owned(), "devices".to_owned()]),
            description: Some("Astmora 外置核心插件 MoraLink 服务端地址与个人访问码".to_owned()),
            scope: Some(CredentialScope::Global),
            public_fields: Some(public_fields),
            secrets: if secrets.is_empty() {
                None
            } else {
                Some(secrets)
            },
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
        self.set_enabled(true)?;
        Ok(())
    }

    pub async fn status(&self) -> MoraLinkStatus {
        let enabled = self.is_enabled();
        let cli_path = self
            .resolve_cli_binary()
            .ok()
            .map(|p| p.display().to_string());
        let supported = cli_path.is_some();
        let installed = supported;
        let local_node_running = if self.allow_local_discovery {
            self.probe_local_node_console().await
        } else {
            false
        };
        let local_profile_detected = self.resolve_local_profile_connection().is_some();
        let local_identity = self.detect_local_node_identity();
        let local_device_id = local_identity
            .as_ref()
            .map(|(asset_id, _)| format_moralink_device_id(asset_id));
        let local_device_name = local_identity.and_then(|(_, name)| name);
        let credential_saved = self.resolve_vault_connection().is_some();

        let conn = self.resolve_connection();
        let configured = conn.is_some();
        let source = conn.as_ref().map(|c| c.source.to_owned());
        let server_url = conn.as_ref().map(|c| c.server_url.clone());
        let releases_url = conn
            .as_ref()
            .and_then(|c| c.releases_url.clone())
            .or_else(|| self.config_flag(CONFIG_KEY_MORALINK_RELEASES_URL));

        if !supported {
            return MoraLinkStatus {
                enabled,
                installed: false,
                supported: false,
                cli_path: None,
                local_node_running,
                local_profile_detected,
                local_device_id,
                local_device_name,
                configured,
                credential_saved,
                source,
                server_url,
                releases_url,
                connected: false,
                total_assets: 0,
                online_assets: 0,
                hands_assets: 0,
                error: Some(MORALINK_CLI_MISSING_MSG.to_owned()),
            };
        }

        if !enabled {
            return MoraLinkStatus {
                enabled,
                installed,
                supported,
                cli_path,
                local_node_running,
                local_profile_detected,
                local_device_id,
                local_device_name,
                configured,
                credential_saved,
                source,
                server_url,
                releases_url,
                connected: false,
                total_assets: 0,
                online_assets: 0,
                hands_assets: 0,
                error: None,
            };
        }

        match self.list_assets(true).await {
            Ok(assets) => {
                let total_assets = assets.len();
                let online_assets = assets.iter().filter(|a| a.online).count();
                let hands_assets = assets
                    .iter()
                    .filter(|a| a.online && a.supports_workspace_hands())
                    .count();
                MoraLinkStatus {
                    enabled,
                    installed,
                    supported,
                    cli_path,
                    local_node_running,
                    local_profile_detected,
                    local_device_id,
                    local_device_name,
                    configured,
                    credential_saved,
                    source,
                    server_url,
                    releases_url,
                    connected: true,
                    total_assets,
                    online_assets,
                    hands_assets,
                    error: None,
                }
            }
            Err(err) => MoraLinkStatus {
                enabled,
                installed,
                supported,
                cli_path,
                local_node_running,
                local_profile_detected,
                local_device_id,
                local_device_name,
                configured,
                credential_saved,
                source,
                server_url,
                releases_url,
                connected: false,
                total_assets: 0,
                online_assets: 0,
                hands_assets: 0,
                error: Some(err),
            },
        }
    }

    async fn call_repl(
        &self,
        cli_path: &Path,
        conn: &ResolvedConnection,
        op: &str,
        payload: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let fingerprint = format!(
            "{}\0{}\0{:x}",
            cli_path.display(),
            conn.server_url,
            Sha256::digest(conn.access_key.as_bytes())
        );

        for attempt in 0..2 {
            let gen = self.repl_generation.load(Ordering::Acquire);
            let (tx, pending, alive, stderr_tail, reused) = {
                let mut guard = self.repl.lock().await;
                let can_reuse = guard.as_ref().is_some_and(|s| {
                    s.alive.load(Ordering::Acquire)
                        && s.generation == gen
                        && s.fingerprint == fingerprint
                });
                if !can_reuse {
                    *guard = Some(ReplSession::spawn(
                        cli_path,
                        conn,
                        fingerprint.clone(),
                        gen,
                    )?);
                }
                let s = guard.as_ref().expect("repl session just initialized");
                (
                    s.tx.clone(),
                    Arc::clone(&s.pending),
                    Arc::clone(&s.alive),
                    Arc::clone(&s.stderr_tail),
                    can_reuse,
                )
            };

            let req_id = Uuid::new_v4().simple().to_string();
            let mut req_obj = match payload.clone() {
                Value::Object(map) => map,
                _ => serde_json::Map::new(),
            };
            req_obj.insert("id".to_owned(), Value::String(req_id.clone()));
            req_obj.insert("op".to_owned(), Value::String(op.to_owned()));
            let serialized = Value::Object(req_obj).to_string();

            let (resp_tx, resp_rx) = oneshot::channel();
            let mut pending_guard = PendingGuard::register(&pending, req_id.clone(), resp_tx);

            match tokio::time::timeout(timeout, tx.send(serialized)).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) | Err(_) => {
                    alive.store(false, Ordering::Release);
                    if reused && attempt == 0 {
                        continue;
                    }
                    let tail = read_stderr_tail(&stderr_tail);
                    return Err(if tail.is_empty() {
                        "MoraLink CLI 写入通道已关闭".to_owned()
                    } else {
                        format!("MoraLink CLI 写入通道已关闭: {tail}")
                    });
                }
            }

            match tokio::time::timeout(timeout, resp_rx).await {
                Ok(Ok(res)) => {
                    pending_guard.disarm();
                    return res;
                }
                Ok(Err(_)) => {
                    alive.store(false, Ordering::Release);
                    if reused && attempt == 0 {
                        continue;
                    }
                    let tail = read_stderr_tail(&stderr_tail);
                    return Err(if tail.is_empty() {
                        "MoraLink CLI 进程意外退出".to_owned()
                    } else {
                        format!("MoraLink CLI 进程意外退出: {tail}")
                    });
                }
                Err(_) => {
                    return Err(format!("MoraLink CLI `{op}` 请求超时"));
                }
            }
        }
        Err("MoraLink CLI 会话不可用".to_owned())
    }

    /// Detect the local Link node's primary asset ID and human-friendly node name (if joined)
    /// so P2P device lists can deduplicate this machine from remote peer lists.
    pub fn detect_local_node_identity(&self) -> Option<(String, Option<String>)> {
        if !self.allow_local_discovery {
            return None;
        }
        for path in candidate_local_node_state_paths() {
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(val) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let asset_id = val
                .get("primary_asset_id")
                .or_else(|| val.get("asset_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            if let Some(asset_id) = asset_id {
                let node_name = val
                    .get("node_name")
                    .or_else(|| val.get("device_name"))
                    .or_else(|| val.get("name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                return Some((asset_id, node_name));
            }
        }
        None
    }

    pub fn local_asset_id(&self) -> Option<String> {
        self.detect_local_node_identity().map(|(id, _)| id)
    }

    async fn probe_local_node_console(&self) -> bool {
        tokio::time::timeout(
            Duration::from_millis(200),
            tokio::net::TcpStream::connect("127.0.0.1:16889"),
        )
        .await
        .is_ok_and(|res| res.is_ok())
    }

    /// List MoraLink assets if CLI is available and enabled; returns empty vec otherwise.
    pub async fn list_assets_if_enabled(&self) -> Vec<MoraLinkAsset> {
        if !self.is_cli_available() || !self.is_enabled() {
            return Vec::new();
        }
        self.list_assets(false).await.unwrap_or_default()
    }

    pub async fn list_assets(&self, force_refresh: bool) -> Result<Vec<MoraLinkAsset>, String> {
        let cli_path = self.resolve_cli_binary()?;
        if !self.is_enabled() {
            return Err("MoraLink 插件尚未开启".to_owned());
        }
        let conn = self
            .resolve_connection()
            .ok_or_else(|| "尚未配置 MoraLink 凭证（请在凭证管理保存 moralink 凭证）".to_owned())?;

        if !force_refresh {
            let guard = self.cache.read().unwrap_or_else(|e| e.into_inner());
            if let Some(cached) = guard.as_ref() {
                if cached.server_url == conn.server_url
                    && cached.fetched_at.elapsed() < ASSET_CACHE_TTL
                {
                    return Ok(cached.assets.clone());
                }
            }
        }

        let raw = self
            .call_repl(
                &cli_path,
                &conn,
                "assets",
                json!({}),
                Duration::from_secs(10),
            )
            .await?;
        let assets: Vec<MoraLinkAsset> = if raw.is_array() {
            serde_json::from_value(raw).map_err(|e| format!("资产结构解析失败: {e}"))?
        } else if let Some(arr) = raw.get("assets").cloned() {
            serde_json::from_value(arr).map_err(|e| format!("资产结构解析失败: {e}"))?
        } else {
            return Err("MoraLink 返回了未知格式的资产响应".to_owned());
        };

        {
            let mut guard = self.cache.write().unwrap_or_else(|e| e.into_inner());
            *guard = Some(CachedAssets {
                fetched_at: Instant::now(),
                server_url: conn.server_url,
                assets: assets.clone(),
            });
        }
        {
            let mut acp_guard = self.acp_cache.write().unwrap_or_else(|e| e.into_inner());
            let live: std::collections::HashSet<&str> =
                assets.iter().map(|a| a.id.as_str()).collect();
            acp_guard.retain(|id, _| live.contains(id.as_str()));
            for asset in &assets {
                if asset.online {
                    acp_guard.insert(asset.id.clone(), asset.acp_agents.clone());
                } else {
                    acp_guard.remove(&asset.id);
                }
            }
        }
        Ok(assets)
    }

    /// Synchronously read the latest cached metadata for a MoraLink asset (without spawning CLI).
    pub fn cached_asset(&self, asset_id: &str) -> Option<MoraLinkAsset> {
        let guard = self.cache.read().unwrap_or_else(|e| e.into_inner());
        let cached = guard.as_ref()?;
        cached.assets.iter().find(|a| a.id == asset_id).cloned()
    }

    /// Synchronously read the latest cached ACP agent list for a MoraLink asset.
    pub fn cached_acp_agents(&self, asset_id: &str) -> Vec<AcpAgentInfo> {
        if !self.is_cli_available() || !self.is_enabled() {
            return Vec::new();
        }
        self.acp_cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(asset_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Fetch (and optionally rescan on the remote node) the live ACP agent list via `moralink` CLI.
    pub async fn list_acp_agents(
        &self,
        asset_id: &str,
        refresh: bool,
    ) -> Result<Vec<AcpAgentInfo>, String> {
        let safe_asset_id = validate_moralink_asset_id(asset_id)?;
        let cli_path = self.resolve_cli_binary()?;
        if !self.is_enabled() {
            return Err("MoraLink 插件尚未开启".to_owned());
        }
        let conn = self
            .resolve_connection()
            .ok_or_else(|| "尚未配置 MoraLink 凭证".to_owned())?;
        let timeout = if refresh {
            Duration::from_secs(18)
        } else {
            Duration::from_secs(10)
        };
        let parsed = self
            .call_repl(
                &cli_path,
                &conn,
                "acp_list",
                json!({
                    "asset": safe_asset_id,
                    "refresh": refresh,
                    "ai": true,
                }),
                timeout,
            )
            .await?;
        let online = parsed
            .get("online")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let agents: Vec<AcpAgentInfo> = if online {
            parsed
                .get("agents")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        {
            let mut acp_guard = self.acp_cache.write().unwrap_or_else(|e| e.into_inner());
            if online {
                acp_guard.insert(safe_asset_id.to_owned(), agents.clone());
            } else {
                acp_guard.remove(safe_asset_id);
            }
        }
        Ok(agents)
    }

    /// Probe one of a MoraLink node's local ACP agents via `moralink` CLI.
    pub async fn probe_acp_agent(
        &self,
        asset_id: &str,
        acp_agent: &str,
        refresh: bool,
    ) -> Result<Option<AcpAgentInfo>, String> {
        let safe_asset_id = validate_moralink_asset_id(asset_id)?;
        let cli_path = self.resolve_cli_binary()?;
        if !self.is_enabled() {
            return Err("MoraLink 插件尚未开启".to_owned());
        }
        let conn = self
            .resolve_connection()
            .ok_or_else(|| "尚未配置 MoraLink 凭证".to_owned())?;
        let parsed = self
            .call_repl(
                &cli_path,
                &conn,
                "acp_probe",
                json!({
                    "asset": safe_asset_id,
                    "acp_agent": acp_agent,
                    "refresh": refresh,
                    "ai": true,
                }),
                Duration::from_secs(30),
            )
            .await?;
        if parsed.get("ok").and_then(Value::as_bool) == Some(false) {
            let err = parsed
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("remote ACP probe failed")
                .to_owned();
            return Err(err);
        }
        let probed: Option<AcpAgentInfo> = parsed
            .get("agent")
            .cloned()
            .filter(|v| !v.is_null())
            .and_then(|v| serde_json::from_value(v).ok());
        let all_agents: Vec<AcpAgentInfo> = parsed
            .get("agents")
            .cloned()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        {
            let mut acp_guard = self.acp_cache.write().unwrap_or_else(|e| e.into_inner());
            if !all_agents.is_empty() {
                acp_guard.insert(safe_asset_id.to_owned(), all_agents);
            } else if let Some(ref updated) = probed {
                let list = acp_guard.entry(safe_asset_id.to_owned()).or_default();
                if let Some(slot) = list.iter_mut().find(|a| a.id == updated.id) {
                    *slot = updated.clone();
                } else {
                    list.push(updated.clone());
                }
            }
        }
        Ok(probed)
    }

    /// Close pooled ACP subprocesses for `(agent_id, window_id)` on a remote MoraLink node.
    pub async fn close_acp_window(
        &self,
        asset_id: &str,
        agent_id: &str,
        window_id: &str,
    ) -> Result<(), String> {
        let safe_asset_id = validate_moralink_asset_id(asset_id)?;
        let cli_path = self.resolve_cli_binary()?;
        if !self.is_enabled() {
            return Ok(());
        }
        let Some(conn) = self.resolve_connection() else {
            return Ok(());
        };
        let _ = self
            .call_repl(
                &cli_path,
                &conn,
                "acp_close",
                json!({
                    "asset": safe_asset_id,
                    "agent_id": agent_id,
                    "window_id": window_id,
                }),
                Duration::from_secs(8),
            )
            .await?;
        Ok(())
    }

    /// Execute a full streaming Remote ACP turn via `moralink acp turn <asset_id> --ai`.
    pub async fn run_acp_turn(
        &self,
        asset_id: &str,
        mut request: AcpTurnRequest,
        events: Option<mpsc::UnboundedSender<AcpEvent>>,
        mut cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<AcpTurnOutcome, AcpError> {
        let safe_asset_id = validate_moralink_asset_id(asset_id).map_err(AcpError::Unavailable)?;
        let cli_path = self.resolve_cli_binary().map_err(AcpError::Unavailable)?;
        if !self.is_enabled() {
            return Err(AcpError::Unavailable(
                "MoraLink 插件尚未开启，无法执行远程 ACP".into(),
            ));
        }
        let conn = self.resolve_connection().ok_or_else(|| {
            AcpError::Unavailable("尚未配置 MoraLink 凭证，无法执行远程 ACP".into())
        })?;
        if cancel.as_deref().is_some_and(|rx| *rx.borrow()) {
            return Err(AcpError::Stopped);
        }

        // Drop stdio and loopback HTTP MCP servers that a remote MoraLink node cannot reach,
        // while preserving explicit non-loopback LAN/VPN HTTP MCP bridge endpoints.
        request.mcp_servers.retain(is_remote_reachable_mcp_server);

        let turn_id = format!("ml-acp-{}", Uuid::new_v4().simple());
        let mut cmd = Command::new(&cli_path);
        cmd.args(["acp", "turn", safe_asset_id, "--ai"])
            .env("ASTMORA_SERVER", &conn.server_url)
            .env("ASTMORA_KEY", &conn.access_key)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);

        let mut child = cmd.spawn().map_err(|e| {
            AcpError::Unavailable(format!(
                "启动 moralink acp turn 失败 ({}): {e}",
                cli_path.display()
            ))
        })?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| AcpError::Process("moralink acp turn 缺少 stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AcpError::Process("moralink acp turn 缺少 stdout".into()))?;
        let stderr = child.stderr.take();

        let stderr_tail = Arc::new(std::sync::Mutex::new(String::new()));
        let stderr_task = stderr.map(|err_pipe| {
            let tail_ref = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                capture_stderr_tail(err_pipe, tail_ref).await;
            })
        });

        let mut start_line = json!({
            "type": "acp_turn_start",
            "turnId": turn_id,
            "request": request,
        })
        .to_string();
        start_line.push('\n');
        match tokio::time::timeout(ACP_STDIN_WRITE_TIMEOUT, async {
            stdin.write_all(start_line.as_bytes()).await?;
            stdin.flush().await
        })
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                if let Some(task) = stderr_task {
                    task.abort();
                }
                drop(stdin);
                let _ = child.kill().await;
                return Err(AcpError::Unavailable(format!("发送远程 ACP 请求失败: {e}")));
            }
            Err(_) => {
                if let Some(task) = stderr_task {
                    task.abort();
                }
                drop(stdin);
                let _ = child.kill().await;
                return Err(AcpError::Unavailable(format!(
                    "发送远程 ACP 请求超时（{}s）",
                    ACP_STDIN_WRITE_TIMEOUT.as_secs()
                )));
            }
        }

        let mut reader = BufReader::new(stdout);

        let outcome = loop {
            let next_line = if let Some(rx) = cancel.as_deref_mut() {
                if *rx.borrow() {
                    send_acp_cancel(&mut stdin, &turn_id).await;
                    break Err(AcpError::Stopped);
                }
                tokio::select! {
                    biased;
                    changed = rx.changed() => {
                        if changed.is_ok() && *rx.borrow() {
                            send_acp_cancel(&mut stdin, &turn_id).await;
                            break Err(AcpError::Stopped);
                        }
                        continue;
                    }
                    line = read_bounded_line(&mut reader, MAX_CLI_LINE_BYTES) => line,
                }
            } else {
                read_bounded_line(&mut reader, MAX_CLI_LINE_BYTES).await
            };

            let line = match next_line {
                Ok(Some(l)) => l,
                Ok(None) => {
                    if let Some(ref task) = stderr_task {
                        let _ = tokio::time::timeout(Duration::from_millis(50), async {
                            while !task.is_finished() {
                                tokio::time::sleep(Duration::from_millis(10)).await;
                            }
                        })
                        .await;
                    }
                    let tail = read_stderr_tail(&stderr_tail);
                    let msg = if tail.is_empty() {
                        format!("MoraLink 节点 '{asset_id}' 在 ACP 轮次完成前断开了连接")
                    } else {
                        format!("MoraLink 节点 '{asset_id}' ACP CLI 异常退出: {tail}")
                    };
                    break Err(AcpError::Unavailable(msg));
                }
                Err(e) => {
                    break Err(AcpError::Process(format!(
                        "读取 MoraLink 远程 ACP 流失败: {e}"
                    )));
                }
            };

            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            let kind = val.get("type").and_then(Value::as_str).unwrap_or("");
            let frame_tid = val
                .get("turnId")
                .or_else(|| val.get("turn_id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if frame_tid != turn_id {
                continue;
            }
            match kind {
                "acp_event" => {
                    if let Some(ev) = val
                        .get("event")
                        .cloned()
                        .and_then(|v| serde_json::from_value::<AcpEvent>(v).ok())
                    {
                        if let Some(ref tx) = events {
                            let _ = tx.send(ev);
                        }
                    }
                }
                "acp_turn_done" => {
                    let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
                    if ok {
                        let parsed_outcome = val
                            .get("outcome")
                            .cloned()
                            .and_then(|v| serde_json::from_value::<AcpTurnOutcome>(v).ok())
                            .ok_or_else(|| {
                                AcpError::Protocol(
                                    "MoraLink remote ACP returned ok without outcome".into(),
                                )
                            });
                        break parsed_outcome;
                    }
                    let err_msg = val
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("MoraLink remote ACP turn failed")
                        .to_owned();
                    let lower = err_msg.to_ascii_lowercase();
                    if lower.contains("stopped") || lower.contains("cancelled") {
                        break Err(AcpError::Stopped);
                    }
                    break Err(AcpError::Process(err_msg));
                }
                _ => {}
            }
        };

        if let Some(task) = stderr_task {
            task.abort();
        }
        drop(stdin);
        if outcome.is_ok() {
            if tokio::time::timeout(Duration::from_millis(500), child.wait())
                .await
                .is_err()
            {
                let _ = child.kill().await;
            }
        } else if tokio::time::timeout(Duration::from_millis(200), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
        }
        outcome
    }

    pub async fn get_asset(&self, asset_id: &str) -> Result<Option<MoraLinkAsset>, String> {
        let list = self.list_assets(false).await?;
        if let Some(found) = list.iter().find(|a| a.id == asset_id) {
            return Ok(Some(found.clone()));
        }
        let fresh = self.list_assets(true).await?;
        Ok(fresh.into_iter().find(|a| a.id == asset_id))
    }

    pub async fn invoke_action(
        &self,
        asset_id: &str,
        action: &str,
        params: Value,
        ai: bool,
        timeout: Duration,
    ) -> Result<Value, String> {
        let safe_asset_id = validate_moralink_asset_id(asset_id)?;
        let cli_path = self.resolve_cli_binary()?;
        if !self.is_enabled() {
            return Err("MoraLink 插件尚未开启".to_owned());
        }
        let conn = self
            .resolve_connection()
            .ok_or_else(|| "尚未配置 MoraLink 凭证".to_owned())?;
        let timeout_ms = (timeout.as_millis() as u64).clamp(1_000, 120_000);
        self.call_repl(
            &cli_path,
            &conn,
            "invoke",
            json!({
                "asset": safe_asset_id,
                "action": action,
                "params": params,
                "timeout_ms": timeout_ms,
                "ai": ai,
            }),
            Duration::from_millis(timeout_ms + 5_000),
        )
        .await
    }

    /// Execute one of `astmora-core`'s 6 built-in workspace Hands tools (`read`, `glob`, `grep`,
    /// `write`, `edit`, `bash`) on a MoraLink node over the `moralink` CLI (`ai=true`).
    pub async fn execute_workspace_tool(
        &self,
        asset_id: &str,
        tool_name: &str,
        arguments: &Value,
    ) -> ToolExecutionOutput {
        if let Err(err) = self.resolve_cli_binary() {
            return ToolExecutionOutput::err(err);
        }
        let timeout = Duration::from_secs(125);
        match tool_name {
            "read" => {
                let path = arguments
                    .get("path")
                    .or_else(|| arguments.get("file_path"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let mut params = json!({ "path": path });
                if let Some(off) = arguments
                    .get("offset")
                    .or_else(|| arguments.get("start_line"))
                    .or_else(|| arguments.get("offset_line"))
                    .and_then(Value::as_u64)
                {
                    params["offset_line"] = json!(off);
                }
                if let Some(lim) = arguments
                    .get("limit")
                    .or_else(|| arguments.get("limit_lines"))
                    .and_then(Value::as_u64)
                {
                    params["limit_lines"] = json!(lim);
                }
                match self
                    .invoke_action(asset_id, "fs.read", params, true, timeout)
                    .await
                {
                    Ok(res) => {
                        let kind = res.get("kind").and_then(Value::as_str).unwrap_or("text");
                        let text = if kind == "text" {
                            let content = res.get("content").and_then(Value::as_str).unwrap_or("");
                            let truncated = res
                                .get("truncated")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            if truncated {
                                format!(
                                    "[truncated, size={} bytes]\n{content}",
                                    res.get("size").and_then(Value::as_u64).unwrap_or(0)
                                )
                            } else {
                                content.to_owned()
                            }
                        } else {
                            format!(
                                "{} is {} ({} bytes, mime={})",
                                res.get("path").and_then(Value::as_str).unwrap_or(path),
                                kind,
                                res.get("size").and_then(Value::as_u64).unwrap_or(0),
                                res.get("mime").and_then(Value::as_str).unwrap_or("binary")
                            )
                        };
                        ToolExecutionOutput {
                            ok: true,
                            content: text,
                            images: Vec::new(),
                            tool_path: Some(format!("moralink:{asset_id}:{path}")),
                            tool_paths: Vec::new(),
                            fork_done_summary: None,
                            compact_applied: None,
                            error_code: None,
                            spilled_path: None,
                        }
                    }
                    Err(err) => ToolExecutionOutput::err(format!(
                        "MoraLink 节点 `{asset_id}` read 失败: {err}"
                    )),
                }
            }
            "glob" => {
                let params = json!({
                    "path": arguments.get("path").and_then(Value::as_str).unwrap_or(""),
                    "pattern": arguments.get("pattern").and_then(Value::as_str).unwrap_or("**/*"),
                    "limit": arguments.get("limit").and_then(Value::as_u64).unwrap_or(500).clamp(1, 5000),
                });
                match self
                    .invoke_action(asset_id, "fs.glob", params, true, timeout)
                    .await
                {
                    Ok(res) => {
                        let matches = res
                            .get("matches")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        if matches.is_empty() {
                            return ok_text("(no matches)");
                        }
                        let mut lines: Vec<String> = matches
                            .iter()
                            .filter_map(|m| {
                                m.get("path").and_then(Value::as_str).map(ToOwned::to_owned)
                            })
                            .collect();
                        if res
                            .get("truncated")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                        {
                            lines.push("[truncated]".to_owned());
                        }
                        ok_text(lines.join("\n"))
                    }
                    Err(err) => ToolExecutionOutput::err(format!(
                        "MoraLink 节点 `{asset_id}` glob 失败: {err}"
                    )),
                }
            }
            "grep" => {
                let mut params = json!({
                    "pattern": arguments.get("pattern").and_then(Value::as_str).unwrap_or(""),
                    "path": arguments.get("path").and_then(Value::as_str).unwrap_or(""),
                    "case_insensitive": arguments.get("case_insensitive").or_else(|| arguments.get("ignore_case")).and_then(Value::as_bool).unwrap_or(false),
                    "max_matches": arguments.get("max_matches").or_else(|| arguments.get("limit")).and_then(Value::as_u64).unwrap_or(80).clamp(1, 2000),
                });
                if let Some(g) = arguments.get("glob").and_then(Value::as_str) {
                    params["glob"] = json!(g);
                }
                match self
                    .invoke_action(asset_id, "fs.grep", params, true, timeout)
                    .await
                {
                    Ok(res) => {
                        let matches = res
                            .get("matches")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        if matches.is_empty() {
                            return ok_text("(no matches)");
                        }
                        let mut lines: Vec<String> = matches
                            .iter()
                            .map(|m| {
                                format!(
                                    "{}:{}: {}",
                                    m.get("path").and_then(Value::as_str).unwrap_or(""),
                                    m.get("line").and_then(Value::as_u64).unwrap_or(0),
                                    m.get("text").and_then(Value::as_str).unwrap_or(""),
                                )
                            })
                            .collect();
                        if res
                            .get("truncated")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                        {
                            lines.push("[truncated]".to_owned());
                        }
                        ok_text(lines.join("\n"))
                    }
                    Err(err) => ToolExecutionOutput::err(format!(
                        "MoraLink 节点 `{asset_id}` grep 失败: {err}"
                    )),
                }
            }
            "write" => {
                let path = arguments
                    .get("path")
                    .or_else(|| arguments.get("file_path"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let content = arguments
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let params = json!({ "path": path, "content": content });
                match self
                    .invoke_action(asset_id, "fs.write", params, true, timeout)
                    .await
                {
                    Ok(res) => ok_text(format!(
                        "wrote {} ({} bytes)",
                        res.get("path").and_then(Value::as_str).unwrap_or(path),
                        res.get("size")
                            .and_then(Value::as_u64)
                            .unwrap_or(content.len() as u64)
                    )),
                    Err(err) => ToolExecutionOutput::err(format!(
                        "MoraLink 节点 `{asset_id}` write 失败: {err}"
                    )),
                }
            }
            "edit" => {
                let path = arguments
                    .get("path")
                    .or_else(|| arguments.get("file_path"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let params = json!({
                    "path": path,
                    "old_string": arguments
                        .get("old_string")
                        .or_else(|| arguments.get("old_text"))
                        .or_else(|| arguments.get("oldText"))
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                    "new_string": arguments
                        .get("new_string")
                        .or_else(|| arguments.get("new_text"))
                        .or_else(|| arguments.get("newText"))
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                    "replace_all": arguments.get("replace_all").and_then(Value::as_bool).unwrap_or(false),
                });
                match self
                    .invoke_action(asset_id, "fs.edit", params, true, timeout)
                    .await
                {
                    Ok(res) => ok_text(format!(
                        "updated {} ({} replacement(s), {} bytes)",
                        res.get("path").and_then(Value::as_str).unwrap_or(path),
                        res.get("replacements").and_then(Value::as_u64).unwrap_or(1),
                        res.get("size").and_then(Value::as_u64).unwrap_or(0),
                    )),
                    Err(err) => ToolExecutionOutput::err(format!(
                        "MoraLink 节点 `{asset_id}` edit 失败: {err}"
                    )),
                }
            }
            "bash" => {
                let command = arguments
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let cwd = arguments.get("cwd").and_then(Value::as_str).unwrap_or("");
                let timeout_secs = arguments
                    .get("timeout_secs")
                    .or_else(|| arguments.get("timeout"))
                    .and_then(Value::as_u64)
                    .unwrap_or(30)
                    .clamp(1, 120);
                let shell_params = json!({
                    "command": command,
                    "cwd": cwd,
                    "timeout_secs": timeout_secs,
                });
                let res = match self
                    .invoke_action(
                        asset_id,
                        "sys.shell",
                        shell_params,
                        true,
                        Duration::from_secs(timeout_secs + 10),
                    )
                    .await
                {
                    Ok(v) => Ok(v),
                    Err(err) if err.contains("unknown action") => {
                        let fallback_params = json!({
                            "program": "sh",
                            "args": ["-c", command],
                        });
                        self.invoke_action(
                            asset_id,
                            "sys.exec",
                            fallback_params,
                            true,
                            Duration::from_secs(timeout_secs + 10),
                        )
                        .await
                    }
                    Err(err) => Err(err),
                };
                match res {
                    Ok(val) => {
                        let exit_code = val.get("exit_code").and_then(Value::as_i64).unwrap_or(0);
                        let stdout = val.get("stdout").and_then(Value::as_str).unwrap_or("");
                        let stderr = val.get("stderr").and_then(Value::as_str).unwrap_or("");
                        let timed_out = val
                            .get("timed_out")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let mut text = String::new();
                        if !stdout.is_empty() {
                            text.push_str(stdout);
                        }
                        if !stderr.is_empty() {
                            if !text.is_empty() && !text.ends_with('\n') {
                                text.push('\n');
                            }
                            text.push_str("[stderr]\n");
                            text.push_str(stderr);
                        }
                        if timed_out {
                            text.push_str(&format!("\n[timed out after {timeout_secs}s]"));
                        } else if exit_code != 0 {
                            text.push_str(&format!("\n[exit_code={exit_code}]"));
                        } else if text.is_empty() {
                            text.push_str("(exit 0)");
                        }
                        ToolExecutionOutput {
                            ok: exit_code == 0 && !timed_out,
                            content: text,
                            images: Vec::new(),
                            tool_path: None,
                            tool_paths: Vec::new(),
                            fork_done_summary: None,
                            compact_applied: None,
                            error_code: None,
                            spilled_path: None,
                        }
                    }
                    Err(err) => ToolExecutionOutput::err(format!(
                        "MoraLink 节点 `{asset_id}` shell 失败: {err}"
                    )),
                }
            }
            other => {
                ToolExecutionOutput::err(format!("unsupported remote workspace tool: {other}"))
            }
        }
    }

    /// Fetch raw file bytes from a MoraLink node (`fs.read_bytes`).
    pub async fn read_file_bytes(
        &self,
        asset_id: &str,
        path: &str,
    ) -> Result<(Vec<u8>, String, String), String> {
        let safe_asset_id = validate_moralink_asset_id(asset_id)?;
        let res = self
            .invoke_action(
                safe_asset_id,
                "fs.read_bytes",
                json!({ "path": path }),
                false,
                Duration::from_secs(30),
            )
            .await?;
        let b64 = res
            .get("content_base64")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing content_base64".to_owned())?;
        check_remote_b64_len(b64.len())?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| format!("decode file bytes failed: {e}"))?;
        if bytes.len() > MAX_REMOTE_FILE_BYTES {
            return Err(format!("远程文件超过 {MAX_REMOTE_FILE_BYTES} 字节上限"));
        }
        let mime = res
            .get("mime")
            .and_then(Value::as_str)
            .unwrap_or("application/octet-stream")
            .to_owned();
        let rel = res
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or(path)
            .to_owned();
        Ok((bytes, mime, rel))
    }

    pub fn asset_to_device_json(asset: &MoraLinkAsset) -> Value {
        let client_type = if asset.is_phone_or_tablet() {
            "mobile"
        } else if asset.is_compute_node() {
            "desktop"
        } else {
            "service"
        };
        let kind = if asset.is_phone_or_tablet() {
            "android"
        } else if asset.is_compute_node() {
            "cli"
        } else {
            asset.kind.as_str()
        };
        let address = asset
            .virtual_ip
            .clone()
            .or_else(|| asset.target_host.clone())
            .unwrap_or_default();
        let action_names: Vec<&str> = asset.actions.iter().map(|a| a.name.as_str()).collect();
        json!({
            "id": format_moralink_device_id(&asset.id),
            "client_type": client_type,
            "kind": kind,
            "name": asset.display_name(),
            "device_address": address,
            "online": asset.online,
            "connections": if asset.online { 1 } else { 0 },
            "hands": asset.supports_workspace_hands(),
            "fs_hands": asset.supports_fs_hands(),
            "shell_hands": asset.supports_shell_hands(),
            "workspace": Value::Null,
            "acp_agents": if asset.online { asset.acp_agents.clone() } else { Vec::new() },
            "last_seen": "",
            "created_at": "",
            "source": "moralink",
            "moralink_asset_id": asset.id,
            "moralink_kind": asset.kind,
            "platform": asset.normalized_os(),
            "virtual_ip": asset.virtual_ip,
            "actions": action_names,
            "tags": asset.tags,
        })
    }

    pub fn asset_to_work_client_json(asset: &MoraLinkAsset, is_work: bool) -> Value {
        Self::asset_to_work_client_json_with_local(asset, is_work, false)
    }

    pub fn asset_to_work_client_json_with_local(
        asset: &MoraLinkAsset,
        is_work: bool,
        is_local: bool,
    ) -> Value {
        let address = asset
            .virtual_ip
            .clone()
            .or_else(|| asset.target_host.clone())
            .unwrap_or_default();
        json!({
            "id": format_moralink_device_id(&asset.id),
            "kind": asset.kind,
            "role": "moralink",
            "name": asset.display_name(),
            "workspace": "",
            "address": address,
            "os": asset.normalized_os(),
            "online": asset.online,
            "connections": if asset.online { 1 } else { 0 },
            "hands": asset.supports_workspace_hands(),
            "fs_hands": asset.supports_fs_hands(),
            "shell_hands": asset.supports_shell_hands(),
            "acp_agents": if asset.online { asset.acp_agents.clone() } else { Vec::new() },
            "last_seen": "",
            "created_at": "",
            "work": is_work,
            "is_local": is_local,
            "source": "moralink",
            "moralink_asset_id": asset.id,
        })
    }
}

async fn send_acp_cancel(stdin: &mut tokio::process::ChildStdin, turn_id: &str) {
    let mut cancel_line = json!({
        "type": "acp_turn_cancel",
        "turnId": turn_id,
    })
    .to_string();
    cancel_line.push('\n');
    let _ = tokio::time::timeout(ACP_CANCEL_WRITE_TIMEOUT, async {
        stdin.write_all(cancel_line.as_bytes()).await?;
        stdin.flush().await
    })
    .await;
    tokio::time::sleep(Duration::from_millis(80)).await;
}

fn candidate_local_node_state_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let h = PathBuf::from(home);
        for dir in ["astmora-link", "astmora-link2"] {
            out.push(
                h.join(".local")
                    .join("share")
                    .join(dir)
                    .join("node")
                    .join("node.json"),
            );
            out.push(h.join(".local").join("share").join(dir).join("node.json"));
            out.push(
                h.join("Library")
                    .join("Application Support")
                    .join(dir)
                    .join("node")
                    .join("node.json"),
            );
        }
    }
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        out.push(
            PathBuf::from(local_app_data)
                .join("MoraLink")
                .join("node.json"),
        );
    }
    out
}

fn candidate_local_profile_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let h = PathBuf::from(home);
        for dir in ["astmora-link", "astmora-link2"] {
            let share = h.join(".local").join("share").join(dir);
            out.push(share.join("node").join("profile.json"));
            out.push(share.join("profile.json"));
            out.push(share.join("desktop.json"));
            out.push(share.join("node").join("desktop.json"));
            out.push(share.join("node").join("config.json"));
            out.push(h.join(".config").join(dir).join("profile.json"));
            out.push(
                h.join("Library")
                    .join("Application Support")
                    .join(dir)
                    .join("node")
                    .join("profile.json"),
            );
        }
        out.push(h.join(".moralink").join("profile.json"));
        out.push(h.join(".astmora-ctl").join("profile.json"));
    }
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(local_app_data).join("MoraLink");
        out.push(base.join("profile.json"));
        out.push(base.join("desktop.json"));
        out.push(base.join("config.json"));
    }
    out
}

fn detect_local_cli_binary() -> Option<String> {
    let sibling_names: &[&str] = if cfg!(windows) {
        &["moralink.exe", "MoraLink.exe"]
    } else {
        &["moralink"]
    };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in sibling_names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate.display().to_string());
                }
            }
        }
    }

    let names: &[&str] = if cfg!(windows) {
        &[
            "moralink.exe",
            "MoraLink.exe",
            "astmora-node.exe",
            "astmora-ctl.exe",
        ]
    } else {
        &["moralink", "astmora-node", "astmora-ctl"]
    };

    let mut search_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|pv| std::env::split_paths(&pv).collect())
        .unwrap_or_default();
    if let Some(home) = std::env::var_os("HOME") {
        search_dirs.push(Path::new(&home).join(".local").join("bin"));
    }
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        search_dirs.push(PathBuf::from(local_app_data).join("MoraLink"));
    }

    for name in names {
        for dir in &search_dirs {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate.display().to_string());
            }
        }
    }
    None
}

/// Returns true only for HTTP MCP servers with a non-loopback host reachable from remote MoraLink nodes.
fn is_remote_reachable_mcp_server(srv: &AcpMcpServer) -> bool {
    let AcpMcpTransport::Http { url, .. } = &srv.transport else {
        return false;
    };
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return false;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str().map(str::trim).filter(|h| !h.is_empty()) else {
        return false;
    };
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return false;
    }
    match parse_host_ip(host) {
        Some(ip) => !(ip_is_loopback(ip) || ip_is_unspecified(ip) || ip_is_link_local(ip)),
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http_mcp(name: &str, url: &str) -> AcpMcpServer {
        AcpMcpServer::http(name, url, None)
    }

    #[test]
    fn retains_only_non_loopback_http_mcp_servers_for_remote_acp() {
        let stdio = AcpMcpServer::stdio("local-stdio", "python3", vec![], vec![]);
        let loopback = AcpMcpServer::http("loopback", "http://127.0.0.1:8000/api/mcp/a", None);
        let localhost = AcpMcpServer::http("localhost", "http://localhost:8000/api/mcp/a", None);
        let ipv6_loopback = AcpMcpServer::http("v6", "http://[::1]:8000/api/mcp/a", None);
        let remote_lan = AcpMcpServer::http(
            "astmora-core",
            "http://10.0.0.6:8000/api/mcp/demo-agent",
            Some("tok".into()),
        );

        assert!(!is_remote_reachable_mcp_server(&stdio));
        assert!(!is_remote_reachable_mcp_server(&loopback));
        assert!(!is_remote_reachable_mcp_server(&localhost));
        assert!(!is_remote_reachable_mcp_server(&ipv6_loopback));
        assert!(is_remote_reachable_mcp_server(&remote_lan));
    }

    #[test]
    fn mcp_server_rejects_non_http_userinfo_and_empty_host() {
        assert!(!is_remote_reachable_mcp_server(&http_mcp(
            "ftp",
            "ftp://10.0.0.5/api"
        )));
        assert!(!is_remote_reachable_mcp_server(&http_mcp(
            "userinfo",
            "http://user:pw@10.0.0.5:8000/api"
        )));
        assert!(!is_remote_reachable_mcp_server(&http_mcp(
            "nohost", "http://"
        )));
        assert!(!is_remote_reachable_mcp_server(&http_mcp(
            "bad",
            "not a url"
        )));
    }

    #[test]
    fn mcp_server_blocks_localhost_suffix_link_local_and_metadata() {
        assert!(!is_remote_reachable_mcp_server(&http_mcp(
            "trailing-dot",
            "http://localhost.:8000/api"
        )));
        assert!(!is_remote_reachable_mcp_server(&http_mcp(
            "suffix",
            "http://foo.localhost:8000/api"
        )));
        assert!(!is_remote_reachable_mcp_server(&http_mcp(
            "metadata",
            "http://169.254.169.254/latest/meta-data"
        )));
        assert!(!is_remote_reachable_mcp_server(&http_mcp(
            "v6-link-local",
            "http://[fe80::1]:8000/api"
        )));
        assert!(!is_remote_reachable_mcp_server(&http_mcp(
            "unspecified",
            "http://0.0.0.0:8000/api"
        )));
        assert!(!is_remote_reachable_mcp_server(&http_mcp(
            "mapped-loopback",
            "http://[::ffff:127.0.0.1]:8000/api"
        )));
    }

    #[test]
    fn mcp_server_allows_lan_and_public_hosts() {
        assert!(is_remote_reachable_mcp_server(&http_mcp(
            "lan",
            "http://192.168.1.104:8000/api"
        )));
        assert!(is_remote_reachable_mcp_server(&http_mcp(
            "v6-lan",
            "http://[fd00::1]:8000/api"
        )));
        assert!(is_remote_reachable_mcp_server(&http_mcp(
            "public",
            "https://mcp.example.com/api"
        )));
    }

    #[test]
    fn asset_id_rejects_flag_and_path_injection() {
        for bad in [
            "--ai",
            "-flag",
            "../etc/passwd",
            "a/b",
            "a\\b",
            "a b",
            "a\u{0}b",
            "   ",
        ] {
            assert!(
                validate_moralink_asset_id(bad).is_err(),
                "should reject {bad:?}"
            );
        }
        assert!(validate_moralink_asset_id(&"x".repeat(129)).is_err());
    }

    #[test]
    fn asset_id_accepts_real_ids() {
        assert_eq!(
            validate_moralink_asset_id(" asset-pc-1 ").unwrap(),
            "asset-pc-1"
        );
        assert_eq!(
            validate_moralink_asset_id("ml:ast_01a2").unwrap(),
            "ml:ast_01a2"
        );
    }

    #[test]
    fn moralink_url_rejects_dangerous_targets() {
        for bad in [
            "",
            "   ",
            "ftp://10.0.0.5",
            "http://user:pw@10.0.0.5:8000",
            "http://10.0.0.5:8000/?x=1",
            "http://10.0.0.5:8000/#frag",
            "http://0.0.0.0:8000",
            "http://[::]:8000",
            "http://169.254.169.254",
            "http://[fe80::1]:8000",
            "http://[::ffff:169.254.169.254]:8000",
            "http://10.0.0.5/\u{7}",
        ] {
            assert!(
                validate_moralink_url(bad, "test").is_err(),
                "should reject {bad:?}"
            );
        }
        let too_long = format!("http://10.0.0.5/{}", "a".repeat(600));
        assert!(validate_moralink_url(&too_long, "test").is_err());
    }

    #[test]
    fn moralink_url_keeps_loopback_and_lan() {
        assert_eq!(
            validate_moralink_url("http://127.0.0.1:16880/", "s").unwrap(),
            "http://127.0.0.1:16880"
        );
        assert_eq!(
            validate_moralink_url("http://[::1]:8000", "s").unwrap(),
            "http://[::1]:8000"
        );
        assert_eq!(
            validate_moralink_url(" http://localhost:8000/ ", "s").unwrap(),
            "http://localhost:8000"
        );
        assert_eq!(
            validate_moralink_url("http://10.0.0.6:8000", "s").unwrap(),
            "http://10.0.0.6:8000"
        );
    }

    #[test]
    fn remote_base64_budget_matches_limit() {
        assert!(check_remote_b64_len(16).is_ok());
        assert!(check_remote_b64_len((MAX_REMOTE_FILE_BYTES / 3 + 2) * 4 + 4).is_err());
    }

    #[tokio::test]
    async fn bounded_line_reads_normal_lines() {
        let data = b"{\"a\":1}\n{\"b\":2}\n".to_vec();
        let mut reader = &data[..];
        assert_eq!(
            read_bounded_line(&mut reader, 1024).await.unwrap().unwrap(),
            "{\"a\":1}"
        );
        assert_eq!(
            read_bounded_line(&mut reader, 1024).await.unwrap().unwrap(),
            "{\"b\":2}"
        );
        assert!(read_bounded_line(&mut reader, 1024)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn bounded_line_handles_crlf_and_partial_tail() {
        let data = b"first\r\ntail".to_vec();
        let mut reader = &data[..];
        assert_eq!(
            read_bounded_line(&mut reader, 1024).await.unwrap().unwrap(),
            "first"
        );
        assert_eq!(
            read_bounded_line(&mut reader, 1024).await.unwrap().unwrap(),
            "tail"
        );
        assert!(read_bounded_line(&mut reader, 1024)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn bounded_line_rejects_overlong_line() {
        let mut data = vec![b'x'; 4096];
        data.push(b'\n');
        let mut reader = &data[..];
        let err = read_bounded_line(&mut reader, 1024).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn bounded_line_accepts_line_at_exact_limit() {
        let mut data = vec![b'y'; 512];
        data.push(b'\n');
        let mut reader = &data[..];
        assert_eq!(
            read_bounded_line(&mut reader, 512)
                .await
                .unwrap()
                .unwrap()
                .len(),
            512
        );
    }

    #[tokio::test]
    async fn fail_all_pending_wakes_every_waiter() {
        let pending: ReplPendingMap = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let (tx1, rx1) = oneshot::channel();
        let (tx2, rx2) = oneshot::channel();
        pending.lock().unwrap().insert("a".to_owned(), tx1);
        pending.lock().unwrap().insert("b".to_owned(), tx2);
        fail_all_pending(&pending, "boom");
        assert!(pending.lock().unwrap().is_empty());
        let r1 = tokio::time::timeout(Duration::from_secs(1), rx1)
            .await
            .expect("waiter 1 must wake")
            .unwrap();
        let r2 = tokio::time::timeout(Duration::from_secs(1), rx2)
            .await
            .expect("waiter 2 must wake")
            .unwrap();
        assert_eq!(r1.unwrap_err(), "boom");
        assert_eq!(r2.unwrap_err(), "boom");
    }

    #[test]
    fn pending_guard_cleans_up_on_drop_and_respects_disarm() {
        let pending: ReplPendingMap = Arc::new(std::sync::Mutex::new(HashMap::new()));
        {
            let (tx, _rx) = oneshot::channel();
            let _guard = PendingGuard::register(&pending, "req-1".to_owned(), tx);
            assert_eq!(pending.lock().unwrap().len(), 1);
        }
        assert!(pending.lock().unwrap().is_empty());
        {
            let (tx, _rx) = oneshot::channel();
            let mut guard = PendingGuard::register(&pending, "req-2".to_owned(), tx);
            guard.disarm();
        }
        assert_eq!(pending.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn repl_stdin_channel_is_bounded() {
        let (tx, _rx) = mpsc::channel::<String>(REPL_STDIN_CHANNEL_CAP);
        for i in 0..REPL_STDIN_CHANNEL_CAP {
            tx.try_send(format!("{i}")).unwrap();
        }
        assert!(tx.try_send("overflow".to_owned()).is_err());
        let blocked =
            tokio::time::timeout(Duration::from_millis(50), tx.send("blocked".to_owned())).await;
        assert!(blocked.is_err());
    }

    #[tokio::test]
    async fn repl_session_drop_wakes_pending_waiters() {
        let conn = ResolvedConnection {
            server_url: "http://127.0.0.1:16880".to_owned(),
            access_key: "k".to_owned(),
            releases_url: None,
            source: "test",
        };
        let session = ReplSession::spawn(Path::new("sleep"), &conn, "fp".to_owned(), 1).unwrap();
        let (tx, rx) = oneshot::channel();
        session.pending.lock().unwrap().insert("req".to_owned(), tx);
        drop(session);
        let res = tokio::time::timeout(Duration::from_secs(1), rx)
            .await
            .expect("drop must wake waiters")
            .unwrap();
        assert!(res.is_err());
    }

    #[tokio::test]
    async fn send_acp_cancel_times_out_instead_of_hanging() {
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let payload = vec![b'x'; 8 * 1024 * 1024];
        let _ = tokio::time::timeout(Duration::from_millis(300), stdin.write_all(&payload)).await;
        let started = Instant::now();
        send_acp_cancel(&mut stdin, "turn-1").await;
        let elapsed = started.elapsed();
        let _ = child.kill().await;
        assert!(
            elapsed < Duration::from_secs(4),
            "cancel must not hang, took {elapsed:?}"
        );
        assert!(
            elapsed >= Duration::from_millis(1500),
            "cancel should hit write timeout, took {elapsed:?}"
        );
    }

    #[test]
    fn invalidate_cache_clears_acp_cache() {
        let credentials = CredentialStore::open_in_memory().unwrap();
        let config = ConfigStore::in_memory().unwrap();
        let bridge = MoraLinkBridge::new_isolated(credentials, config);
        bridge
            .acp_cache
            .write()
            .unwrap()
            .insert("asset-pc-1".to_owned(), Vec::new());
        assert_eq!(bridge.acp_cache.read().unwrap().len(), 1);
        bridge.invalidate_cache();
        assert!(bridge.acp_cache.read().unwrap().is_empty());
    }
}
